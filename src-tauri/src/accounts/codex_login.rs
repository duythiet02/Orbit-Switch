use super::*;
use tokio::io::AsyncWriteExt;

const FAILED: &str = "Không thể đăng nhập Codex. Hãy cập nhật Codex CLI và thử lại.";
const CHANGED: &str = "Phiên Codex đã thay đổi trong khi đăng nhập. Hãy thử lại.";
const TIMEOUT: &str = "Hết thời gian chờ xác nhận trên Chrome (180s).";

async fn authorize(child: &mut tokio::process::Child, open: impl FnOnce(&str) -> R<()>) -> R<()> {
    let input = child.stdin.as_mut().ok_or(FAILED)?;
    let mut lines = AsyncBufReader::new(child.stdout.take().ok_or(FAILED)?).lines();
    let init = json!({"id":1,"method":"initialize","params":{"clientInfo":{
        "name":"orbit","title":"Orbit Switch","version":env!("CARGO_PKG_VERSION")
    }}});
    input
        .write_all(format!("{init}\n").as_bytes())
        .await
        .map_err(|_| FAILED)?;
    let mut opener = Some(open);
    let mut login_id = None;
    let mut initialized = false;
    while let Some(line) = lines.next_line().await.map_err(|_| FAILED)? {
        let msg: Value = serde_json::from_str(&line).map_err(|_| FAILED)?;
        if msg.get("error").is_some() {
            return Err(FAILED.into());
        }
        if msg["id"] == 1 && !initialized && msg["result"].is_object() {
            initialized = true;
            input
                .write_all(
                    concat!(
                "{\"method\":\"initialized\"}\n",
                "{\"id\":2,\"method\":\"account/login/start\",\"params\":{\"type\":\"chatgpt\"}}\n"
            )
                    .as_bytes(),
                )
                .await
                .map_err(|_| FAILED)?;
        } else if msg["id"] == 2 && initialized {
            let data = &msg["result"];
            let url = data["authUrl"].as_str().ok_or(FAILED)?;
            let parsed = reqwest::Url::parse(url).map_err(|_| FAILED)?;
            if data["type"] != "chatgpt"
                || parsed.scheme() != "https"
                || parsed.host_str() != Some("auth.openai.com")
                || !parsed.path().starts_with("/oauth/authorize")
                || !parsed.username().is_empty()
                || parsed.password().is_some()
                || parsed.port().is_some()
            {
                return Err(FAILED.into());
            }
            login_id = Some(data["loginId"].as_str().ok_or(FAILED)?.to_owned());
            opener.take().ok_or(FAILED)?(url)?;
        } else if msg["method"] == "account/login/completed"
            && login_id.is_some()
            && msg["params"]["loginId"].as_str() == login_id.as_deref()
        {
            return if msg["params"]["success"] == true {
                Ok(())
            } else {
                Err(FAILED.into())
            };
        }
    }
    Err(FAILED.into())
}

async fn authenticate(exe: &Path, scratch: &Path, open: impl FnOnce(&str) -> R<()>) -> R<()> {
    let mut cmd = tokio::process::Command::new(exe);
    let mut child = cmd
        .args(["app-server", "-c", "cli_auth_credentials_store=\"file\""])
        .current_dir(scratch)
        .env("CODEX_HOME", scratch)
        .env_remove("OPENAI_API_KEY")
        .env_remove("CODEX_API_KEY")
        .env_remove("OPENAI_BASE_URL")
        .env_remove("CODEX_ACCESS_TOKEN")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let _job = child.id().and_then(desktop::KillJob::attach_pid);
    let login_scope = desktop::begin_login();
    let gen = login_scope.gen();
    let result = tokio::select! {
        res = tokio::time::timeout(Duration::from_secs(180), authorize(&mut child, open)) => {
            res.map_err(|_| TIMEOUT.to_owned())
        }
        _ = desktop::wait_login_cancelled(gen) => {
            Err("Đã hủy đăng nhập.".to_owned())
        }
    };
    drop(child.stdin.take());
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        let _ = child.kill().await;
        let _ = child.wait().await;
    }
    result?
}

pub(super) async fn login(
    exe: &Path,
    home: &Path,
    dir: &Path,
    profile: &str,
    label: &str,
) -> R<Value> {
    let path = home.join(".codex/auth.json");
    let previous = read_opt(&path)?;
    read_book(dir)?;
    fs::create_dir_all(dir).map_err(|_| FAILED)?;
    let temp = tempfile::tempdir_in(dir).map_err(|_| FAILED)?;
    authenticate(exe, temp.path(), |url| google::browse(profile, url)).await?;
    let staged = temp.path().join("auth.json");
    let fresh = read_opt(&staged)?;
    fs::remove_file(staged).map_err(|_| FAILED)?;
    commit_session(home, dir, profile, label, previous, fresh)
}

fn commit_session(
    home: &Path,
    dir: &Path,
    profile: &str,
    label: &str,
    previous: Option<String>,
    fresh: Option<String>,
) -> R<Value> {
    let path = home.join(".codex/auth.json");
    let auth: Value = serde_json::from_str(fresh.as_deref().ok_or(FAILED)?).map_err(|_| FAILED)?;
    let email = auth["tokens"]["id_token"]
        .as_str()
        .and_then(jwt_email)
        .ok_or(FAILED)?;
    if !auth["tokens"]["access_token"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
    {
        return Err(FAILED.into());
    }
    if classify_codex_identity(&auth) == CodexIdentity::Conflict {
        return Err(FAILED.into());
    }
    let mut book = read_book(dir)?;
    if read_opt(&path)? != previous {
        return Err(CHANGED.into());
    }
    // Preserve outgoing account without healing/mutating live auth.json during login commit (BUG-40).
    preserve_live_opts(home, dir, "codex", &mut book, None, false)?;
    if read_opt(&path)? != previous {
        return Err(CHANGED.into());
    }
    write_opt(&path, &fresh)?;
    let display = if label.trim().is_empty() || label.contains('@') {
        email.as_str()
    } else {
        label.trim()
    };
    let capture_id = account_id_for_live(home, &book, "codex", display);
    if capture_id.is_empty() {
        if read_opt(&path)? == fresh {
            write_opt(&path, &previous)?;
        }
        return Err(FAILED.into());
    }
    match app_accounts_at(home, dir, "codex", "capture", &capture_id, display, profile) {
        Ok(value) => Ok(value),
        Err(error) => {
            if read_opt(&path)? == fresh {
                write_opt(&path, &previous)?;
            }
            Err(error)
        }
    }
}

#[test]
fn codex_login_commit_does_not_self_conflict_with_newer_vault_token() {
    use base64::Engine;
    let make_auth = |ws: &str, lr: &str, rt: &str| {
        let claims = json!({
            "email": "a@example.com",
            "exp": 500,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": ws,
                "chatgpt_user_id": "u-1"
            }
        });
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        let jwt = format!("hdr.{b64}.sig");
        json!({"last_refresh":lr,"tokens":{"account_id":ws,"access_token":jwt,"id_token":jwt,"refresh_token":rt}})
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let dir = tmp.path().join("store");
    fs::create_dir_all(home.join(".codex")).unwrap();
    let old_live = make_auth("ws-a", "2026-01-01T00:00:00Z", "rt-old").to_string();
    let newer_vault = make_auth("ws-a", "2026-01-02T00:00:00Z", "rt-vault").to_string();
    let new_login = make_auth("ws-b", "2026-01-03T00:00:00Z", "rt-new").to_string();
    fs::write(home.join(".codex/auth.json"), &old_live).unwrap();
    let mut book = AppAccountBook::default();
    book.apps.insert(
        "codex".into(),
        vec![AppAccount {
            id: "a@example.com".into(),
            label: "a@example.com".into(),
            files: SessionFiles::from([("auth.json".into(), Some(newer_vault.clone()))]),
            ..Default::default()
        }],
    );
    save_book(&dir, &book).unwrap();
    // Must succeed without Err(CHANGED), keep newer vault token intact, and save new workspace separately.
    commit_session(
        home,
        &dir,
        "Default",
        "a@example.com",
        Some(old_live),
        Some(new_login),
    )
    .unwrap();
    let saved = read_book(&dir).unwrap();
    assert_eq!(saved.apps["codex"].len(), 2);
    assert_eq!(
        saved.apps["codex"][0].files["auth.json"].as_deref(),
        Some(newer_vault.as_str())
    );
}

#[test]
fn codex_session_commit_preserves_previous_and_rejects_stale_results() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let path = home.join(".codex/auth.json");
    let original = Some(r#"{"email":"first@example.com"}"#.to_string());
    write_opt(&path, &original).unwrap();
    let commit = |auth| commit_session(home, home, "Default", "", original.clone(), auth);
    assert!(commit(Some("{}".into())).is_err());
    assert_eq!(read_opt(&path).unwrap(), original);
    let fresh = Some(
        json!({"tokens":{
            "id_token":"test.eyJlbWFpbCI6Im5ld0BleGFtcGxlLmNvbSJ9.test",
            "access_token":"fixture-only"
        }})
        .to_string(),
    );
    let result = commit(fresh.clone()).unwrap();
    assert_eq!(result["active_label"], "new@example.com");
    assert!(!result.to_string().contains("fixture-only"));
    assert_eq!(commit(fresh).unwrap_err(), CHANGED);
    app_accounts_at(home, home, "codex", "switch", "first@example.com", "", "").unwrap();
    assert_eq!(read_opt(&path).unwrap(), original);
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires installed Codex CLI"]
async fn codex_login_url_without_browser() {
    let temp = tempfile::tempdir().unwrap();
    let exe = find_codex_exe().unwrap();
    let result = authenticate(&exe, temp.path(), |_| Err("stop before browser".into())).await;
    assert_eq!(result.unwrap_err(), "stop before browser");
    assert!(!temp.path().join("auth.json").exists());
}
