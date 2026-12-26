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
            if data["type"] != "chatgpt"
                || !url.starts_with("https://auth.openai.com/oauth/authorize?")
                || extract_allowed_url("codex", url).as_deref() != Some(url)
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
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| FAILED)?;
    let result = tokio::time::timeout(Duration::from_secs(180), authorize(&mut child, open)).await;
    drop(child.stdin.take());
    if tokio::time::timeout(Duration::from_secs(2), child.wait())
        .await
        .is_err()
    {
        child.kill().await.map_err(|_| FAILED)?;
    }
    result.map_err(|_| TIMEOUT)?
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
    let mut book = read_book(dir)?;
    if read_opt(&path)? != previous {
        return Err(CHANGED.into());
    }
    preserve_live(home, dir, "codex", &mut book, None)?;
    if read_opt(&path)? != previous {
        return Err(CHANGED.into());
    }
    write_opt(&path, &fresh)?;
    let display = if label.trim().is_empty() || label.contains('@') {
        email.as_str()
    } else {
        label.trim()
    };
    match app_accounts_at(
        home,
        dir,
        "codex",
        "capture",
        &slug_id(display),
        display,
        profile,
    ) {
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
    let exe = find_cli("codex").unwrap();
    let result = authenticate(&exe, temp.path(), |_| Err("stop before browser".into())).await;
    assert_eq!(result.unwrap_err(), "stop before browser");
    assert!(!temp.path().join("auth.json").exists());
}
