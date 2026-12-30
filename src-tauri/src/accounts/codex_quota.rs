use super::*;
use tokio::io::{AsyncWriteExt, Lines};
use tokio::process::{ChildStdin, ChildStdout};

const FAILED: &str = "Không đọc được hạn mức Codex. Kiểm tra mạng và thử làm mới.";
const EXPIRED: &str = "Phiên Codex không hợp lệ hoặc đã hết hạn. Hãy đăng nhập lại.";
const API: &str = "Khóa API không có hạn mức ChatGPT.";
const CLI: &str = "Chưa có Codex CLI. Đăng nhập qua Chrome để Orbit tự cài.";
static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn parse_limits(result: &Value) -> Value {
    let mut groups = BTreeMap::new();
    let by_id = result["rateLimitsByLimitId"].as_object();
    if let Some(all) = by_id.filter(|m| !m.is_empty()) {
        for (id, group) in all {
            if group.is_object() {
                groups.insert(id.as_str(), group);
            }
        }
    }
    let default = &result["rateLimits"];
    if default.is_object() {
        let default_id = default["limitId"].as_str().unwrap_or("codex");
        groups.entry(default_id).or_insert(default);
    }
    let mut blocked = result["ordinaryUsageAllowed"] == false;
    let plan = default["planType"]
        .as_str()
        .and_then(plan_name)
        .or_else(|| {
            groups
                .values()
                .find_map(|g| g["planType"].as_str().and_then(plan_name))
        });
    let now = unix_secs();
    let mut windows = Vec::new();
    for (id, group) in groups {
        if group["spendControlReached"] == true
            || group["rateLimitReachedType"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
        {
            blocked = true;
        }
        for key in ["primary", "secondary"] {
            let row = &group[key];
            let Some(used) = row["usedPercent"]
                .as_f64()
                .filter(|p| p.is_finite() && (0.0..=100.0).contains(p))
            else {
                continue;
            };
            let reset = row["resetsAt"]
                .as_u64()
                .or_else(|| row["resetAt"].as_u64())
                .or_else(|| {
                    row["resetAfterSeconds"]
                        .as_u64()
                        .map(|s| now.saturating_add(s))
                })
                .filter(|v| *v > 0 && *v < 253_402_300_800);
            windows.push(json!({
                "group": group["limitName"].as_str().filter(|s| !s.is_empty()).unwrap_or(id),
                "kind": key,
                "used": used,
                "minutes": row["windowDurationMins"].as_u64().filter(|v| *v > 0),
                "reset": reset,
            }));
        }
    }
    let credits = &default["credits"];
    let mut out = json!({
        "windows": windows,
        "credits": if credits["hasCredits"] == true
            || credits["unlimited"] == true
            || credits["balance"].is_string()
        {
            Some(json!({
                "unlimited": credits["unlimited"] == true,
                "balance": credits["balance"].as_str().and_then(|s| s.parse::<f64>().ok()).filter(|v| v.is_finite()),
            }))
        } else {
            None
        }
    });
    if let Some(plan) = plan {
        out["plan"] = json!(plan);
    }
    if blocked {
        out["blocked"] = json!(true);
    }
    out
}

fn external_auth(auth: &Value) -> R<Value> {
    let tokens = &auth["tokens"];
    let Some(access) = tokens["access_token"].as_str().filter(|s| !s.is_empty()) else {
        return Err(if codex_plan(auth) == Some("api_key") {
            API
        } else {
            EXPIRED
        }
        .into());
    };
    let claims = jwt_claims(access).unwrap_or_default();
    if claims["exp"].as_u64().is_some_and(|t| t <= unix_secs()) {
        return Err(EXPIRED.into());
    }
    let info = &claims["https://api.openai.com/auth"];
    let account = tokens["account_id"]
        .as_str()
        .or_else(|| info["chatgpt_account_id"].as_str())
        .filter(|s| !s.is_empty())
        .ok_or(EXPIRED)?;
    Ok(
        json!({"type":"chatgptAuthTokens","accessToken":access,"chatgptAccountId":account,"chatgptPlanType":info["chatgpt_plan_type"].as_str()}),
    )
}

pub(super) async fn rpc(
    input: &mut ChildStdin,
    lines: &mut Lines<AsyncBufReader<ChildStdout>>,
    id: u8,
    method: &str,
    params: Value,
) -> R<Value> {
    let request = json!({"method":method,"id":id,"params":params});
    input
        .write_all(format!("{request}\n").as_bytes())
        .await
        .map_err(|_| FAILED)?;
    while let Some(line) = lines.next_line().await.map_err(|_| FAILED)? {
        let msg: Value = serde_json::from_str(&line).map_err(|_| FAILED)?;
        if msg["method"] == "account/chatgptAuthTokens/refresh" {
            return Err(EXPIRED.into());
        }
        if msg.get("method").is_none() && msg["id"] == id {
            if let Some(error) = msg.get("error") {
                return Err(if error["message"]
                    .as_str()
                    .is_some_and(|s| s.contains("401") || s.contains("invalid ID token"))
                {
                    EXPIRED
                } else {
                    FAILED
                }
                .into());
            }
            return msg.get("result").cloned().ok_or_else(|| FAILED.into());
        }
    }
    Err(FAILED.into())
}

async fn query(
    exe: &Path,
    dir: &Path,
    auth: Value,
    #[cfg(test)] endpoint: Option<String>,
) -> R<Value> {
    // Never give a background reader the saved refresh token or the live Codex home.
    let temp = tempfile::tempdir_in(dir).map_err(|_| FAILED)?;
    let mut cmd = tokio::process::Command::new(exe);
    #[cfg(test)]
    if let Some(endpoint) = endpoint {
        cmd.arg("-c").arg(format!("chatgpt_base_url={endpoint:?}"));
    }
    let mut child = cmd
        .args([
            "app-server",
            "-c",
            "cli_auth_credentials_store=\"ephemeral\"",
        ])
        .env("CODEX_HOME", temp.path())
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("CODEX_ACCESS_TOKEN")
        .current_dir(temp.path())
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| CLI)?;
    let _job = child.id().and_then(desktop::KillJob::attach_pid);
    let _probe = child.id().map(desktop::ProbeGuard::register);
    let mut input = child.stdin.take().ok_or(FAILED)?;
    let mut lines = AsyncBufReader::new(child.stdout.take().ok_or(FAILED)?).lines();
    let result=tokio::time::timeout(Duration::from_secs(25),async {
        rpc(&mut input,&mut lines,1,"initialize",json!({"clientInfo":{"name":"orbit","title":"Orbit Switch","version":env!("CARGO_PKG_VERSION")},"capabilities":{"experimentalApi":true}})).await?;
        input.write_all(b"{\"method\":\"initialized\"}\n").await.map_err(|_|FAILED)?;
        let login=rpc(&mut input,&mut lines,2,"account/login/start",auth).await?;
        if login["type"]!="chatgptAuthTokens" {return Err(FAILED.into());}
        let raw=rpc(&mut input,&mut lines,3,"account/rateLimits/read",Value::Null).await?;
        Ok(parse_limits(&raw))
    }).await;
    drop(input);
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result.map_err(|_| FAILED)?
}

pub(super) fn refresh_http() -> R<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(10))
                .timeout(Duration::from_secs(20))
                .build()
                .map_err(|_| FAILED.to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)
}

#[tauri::command]
pub async fn codex_quota(id: String) -> R<Value> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let home = folder("USERPROFILE").ok();
    let read_dir = dir.clone();
    let read_id = id.clone();
    let mut auth = tokio::task::spawn_blocking(move || -> R<Value> {
        let book = read_book(&read_dir)?;
        let raw = book
            .apps
            .get("codex")
            .and_then(|items| items.iter().find(|a| a.id == read_id))
            .and_then(|a| a.files.get("auth.json"))
            .and_then(Option::as_deref)
            .ok_or(EXPIRED)?;
        let saved: Value = serde_json::from_str(raw).map_err(|_| EXPIRED)?;
        Ok(match home {
            Some(ref h) => router::oauth_pool::merge_codex_live(h, &saved),
            None => saved,
        })
    })
    .await
    .map_err(|_| FAILED)??;
    if auth["tokens"]["access_token"]
        .as_str()
        .and_then(jwt_claims)
        .and_then(|c| c["exp"].as_u64())
        .is_some_and(|exp| exp <= unix_secs().saturating_add(120))
        && auth["tokens"]["refresh_token"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    {
        if let Ok(http) = refresh_http() {
            if let Ok((new_access, new_acct)) =
                router::oauth_pool::ensure_fresh_codex_token(http, &dir, &id, &auth).await
            {
                if let Some(tokens) = auth.get_mut("tokens").and_then(Value::as_object_mut) {
                    tokens.insert("access_token".into(), json!(new_access));
                    tokens.insert("account_id".into(), json!(new_acct));
                }
            }
        }
    }
    let res = read_limits(&dir, &auth).await?;
    if let Some(plan) = res["plan"].as_str().map(str::to_owned) {
        let save_dir = dir.clone();
        let save_id = id.clone();
        let _ = tokio::task::spawn_blocking(move || {
            update_live_plan(&save_dir, "codex", &save_id, &plan);
        })
        .await;
    }
    if res["blocked"] == true {
        router::oauth_pool::record_oauth_quota("codex", &id, 0.0);
    } else if let Some(min_left) = res["windows"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|w| w["used"].as_f64().map(|u| (100.0 - u).clamp(0.0, 100.0)))
        .reduce(f64::min)
    {
        router::oauth_pool::record_oauth_quota("codex", &id, min_left);
    }
    Ok(res)
}

// A Desktop writer already gives us its matching Codex executable. Do not
// require another CLI on PATH or send a backup token to a different binary.
pub(super) async fn desktop_limits(exe: &Path, dir: &Path, saved: &Value) -> R<Value> {
    let _permit = SLOTS.acquire().await.map_err(|_| FAILED)?;
    #[cfg(test)]
    let port = env::var("ORBIT_TEST_PORT")
        .ok()
        .and_then(|v| v.parse::<u16>().ok())
        .ok_or(FAILED)?;
    query(
        exe,
        dir,
        external_auth(saved)?,
        #[cfg(test)]
        Some(format!("http://127.0.0.1:{port}/backend-api")),
    )
    .await
}

pub(super) async fn read_limits(dir: &Path, saved: &Value) -> R<Value> {
    let _permit = SLOTS.acquire().await.map_err(|_| FAILED)?;
    let auth = external_auth(saved)?;
    let exe = match find_codex_exe() {
        Some(p) => p,
        None => {
            let p = codex_install::path(dir);
            if !tokio::task::spawn_blocking(move || codex_install::verified(&p))
                .await
                .map_err(|_| CLI)??
            {
                return Err(CLI.into());
            }
            codex_install::path(dir)
        }
    };
    query(
        &exe,
        dir,
        auth,
        #[cfg(test)]
        None,
    )
    .await
}

#[test]
fn windows_and_credits_are_filtered() {
    let row = json!({"limitId":"codex","planType":"team","primary":{"usedPercent":35,"windowDurationMins":300,"resetsAt":1900000000},"secondary":{"usedPercent":100,"windowDurationMins":10080},"credits":{"hasCredits":true,"balance":"12.4"}});
    let result = parse_limits(
        &json!({"rateLimits":row,"rateLimitsByLimitId":{"codex":row,"extra":{"primary":{"usedPercent":0},"secondary":{"usedPercent":-1}}}}),
    );
    assert_eq!(result["plan"], "Team");
    assert_eq!(result["windows"].as_array().unwrap().len(), 3);
    assert_eq!(result["windows"][1]["used"], 100.);
    assert_eq!(result["credits"]["balance"], 12.4);
    assert_eq!(parse_limits(&json!({}))["windows"], json!([]));
    assert_eq!(
        parse_limits(
            &json!({"rateLimitsByLimitId":{"extra":{"planType":"plus","primary":{"usedPercent":10}}}})
        )["plan"],
        "Plus"
    );
    assert_eq!(
        external_auth(&json!({"OPENAI_API_KEY":"test"})).unwrap_err(),
        API
    );
    assert!(external_auth(
        &json!({"tokens":{"access_token":"test","account_id":"a","refresh_token":"secret"}})
    )
    .unwrap()
    .get("refresh_token")
    .is_none());

    // ordinaryUsageAllowed: false, spendControlReached: true, rateLimitReachedType -> blocked
    let blocked_res = parse_limits(&json!({
        "ordinaryUsageAllowed": false,
        "rateLimits": {"limitId": null, "primary": {"usedPercent": 40, "windowDurationMins": 300, "resetAfterSeconds": 120}, "secondary": {"usedPercent": 105}},
        "rateLimitsByLimitId": {"codex": {"limitId": "codex", "primary": {"usedPercent": 40, "windowDurationMins": 300}}}
    }));
    assert_eq!(blocked_res["blocked"], true);
    assert!(blocked_res["windows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|w| w["used"].as_f64().unwrap() <= 100.0));
}

#[cfg(test)]
#[tokio::test]
#[ignore = "Uses installed Codex CLI and a local HTTP fixture"]
async fn isolated_codex_quota() {
    use tokio::io::AsyncReadExt;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/backend-api", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        loop {
            let (mut conn, _) = listener.accept().await.unwrap();
            let mut buf = [0; 8192];
            let n = conn.read(&mut buf).await.unwrap();
            let usage = String::from_utf8_lossy(&buf[..n])
                .lines()
                .next()
                .is_some_and(|l| l.contains("/usage"));
            let body = if usage {
                r#"{"plan_type":"plus","rate_limit":{"allowed":true,"limit_reached":false,"primary_window":{"used_percent":19,"limit_window_seconds":18000,"reset_after_seconds":100,"reset_at":1900000000},"secondary_window":{"used_percent":42,"limit_window_seconds":604800,"reset_after_seconds":100,"reset_at":1900000000}}}"#
            } else {
                "{}"
            };
            let response=format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len());
            conn.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let tmp = tempfile::tempdir().unwrap();
    let auth = json!({"type":"chatgptAuthTokens","accessToken":"test.eyJlbWFpbCI6Im5ld0BleGFtcGxlLmNvbSJ9.test","chatgptAccountId":"test","chatgptPlanType":"plus"});
    let result = query(
        &find_cli("codex").unwrap(),
        tmp.path(),
        auth,
        Some(endpoint),
    )
    .await
    .unwrap();
    server.abort();
    assert_eq!(result["windows"][0]["used"], 19.);
    assert_eq!(result["windows"][1]["minutes"], 10080);
}
