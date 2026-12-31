use super::*;
use tokio::io::AsyncWriteExt;

const FAILED: &str = "Không thể đăng nhập Codex. Hãy cập nhật Codex CLI và thử lại.";
const CHANGED: &str = "Phiên Codex đã thay đổi trong khi đăng nhập. Hãy thử lại.";
const BACKUP_SAVED: &str = "Đã lưu tài khoản Codex dự phòng. Tài khoản đang dùng vẫn giữ nguyên.";
const SWITCH_MISMATCH: &str =
    "Tài khoản đăng nhập không khớp với thẻ đã chọn. Orbit chưa chuyển tài khoản.";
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
    switch_id: Option<&str>,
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
    commit_session(home, dir, profile, label, previous, fresh, switch_id)
}

fn commit_session(
    home: &Path,
    dir: &Path,
    profile: &str,
    label: &str,
    previous: Option<String>,
    fresh: Option<String>,
    switch_id: Option<&str>,
) -> R<Value> {
    let path = home.join(".codex/auth.json");
    let auth = codex_session::parse(fresh.as_deref().ok_or(FAILED)?)?;
    let email = auth["tokens"]["id_token"]
        .as_str()
        .and_then(jwt_email)
        .ok_or(FAILED)?;
    if !auth["tokens"]["access_token"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
        || auth["OPENAI_API_KEY"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
    {
        return Err(FAILED.into());
    }
    if classify_codex_identity(&auth) == CodexIdentity::Conflict {
        return Err(FAILED.into());
    }
    let mut book = read_book(dir)?;
    let observed = read_opt(&path)?;
    let active = observed.as_deref().map(codex_session::parse).transpose()?;
    // Desktop may renew the same account while Chrome is open. Never replace
    // such a renewal, or proceed across a concurrent sign-out or account change.
    let is_backup = switch_id.is_none()
        && active
            .as_ref()
            .is_some_and(|live| codex_has_credentials(live) && !codex_same_identity(live, &auth));
    if observed != previous {
        let same_account = previous
            .as_deref()
            .and_then(|raw| codex_session::parse(raw).ok())
            .zip(active.as_ref())
            .is_some_and(|(before, current)| codex_same_identity(&before, current));
        if !is_backup || !same_account {
            return Err(CHANGED.into());
        }
    }
    if is_backup && (!codex_auth_valid(&auth) || !codex_renewable(&auth)) {
        return Err(codex_session::INCOMPLETE.into());
    }
    preserve_live_opts(home, dir, "codex", &mut book, None, false)?;
    let display = if label.trim().is_empty() || label.contains('@') {
        email.as_str()
    } else {
        label.trim()
    };
    let capture_id = codex_account_id(&book, &auth, display);
    validate_codex_capture(&book, &capture_id, &auth)?;
    if let Some(requested) = switch_id {
        let matches = book.apps.get("codex").is_some_and(|cards| {
            cards.iter().any(|card| {
                card.id == requested
                    && card.id == capture_id
                    && (!card.label.contains('@') || card.label.eq_ignore_ascii_case(&email))
            })
        });
        if !matches {
            return Err(SWITCH_MISMATCH.into());
        }
    }
    upsert_capture(
        &mut book,
        "codex",
        AppAccount {
            id: capture_id,
            label: display.to_owned(),
            profile: profile.to_owned(),
            plan: codex_plan(&auth).unwrap_or_default().to_ascii_lowercase(),
            captured_at: unix_secs(),
            files: SessionFiles::from([("auth.json".into(), fresh.clone())]),
            ..Default::default()
        },
    );
    if read_opt(&path)? != observed {
        return Err(CHANGED.into());
    }
    // Do not even briefly install a backup in the live Codex profile.
    if is_backup {
        save_book(dir, &book)?;
        return Ok(sanitize_response("codex", home, &book, BACKUP_SAVED));
    }
    let notice = "Đã lưu phiên mã hóa Windows DPAPI. Lần sau chỉ cần bấm Chuyển.";
    if switch_id.is_some() {
        return codex_session::activate(home, dir, &book, &previous, &fresh, notice, || {
            save_book(dir, &book)
        });
    }
    write_opt(&path, &fresh)?;
    if let Err(error) = save_book(dir, &book) {
        if read_opt(&path)? == fresh {
            write_opt(&path, &previous)?;
        }
        return Err(error);
    }
    Ok(sanitize_response("codex", home, &book, notice))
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
        Some(old_live.clone()),
        Some(new_login),
        None,
    )
    .unwrap();
    let saved = read_book(&dir).unwrap();
    assert_eq!(
        read_opt(&home.join(".codex/auth.json")).unwrap(),
        Some(old_live)
    );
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
    let commit = |auth| commit_session(home, home, "Default", "", original.clone(), auth, None);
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
mod session_tests {
    use super::*;
    use base64::Engine;

    const DIRECT: &str = r#"model_provider = "orbit_direct"
model = "gateway-model"
review_model = "gateway-model"
web_search = "live"
[model_providers.orbit_direct]
name = "Orbit Direct"
base_url = "http://127.0.0.1:1/v1"
experimental_bearer_token = "fixture-only"
[model_providers.keep]
name = "Unrelated"
"#;

    fn session(user: &str, issued: u64) -> String {
        let claims = json!({
            "email": format!("{user}@example.com"),
            "iat": issued,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "shared",
                "chatgpt_user_id": user,
                "chatgpt_plan_type": "team"
            }
        });
        let encoded = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        let jwt = format!("test.{encoded}.fixture");
        json!({"tokens":{"account_id":"shared","id_token":jwt,"access_token":jwt,
            "refresh_token":format!("fixture-{user}-{issued}")}})
        .to_string()
    }

    #[test]
    fn same_card_exits_direct_without_rewriting_live_auth_and_undo_only_contains_config() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let cfg = home.join(".codex/config.toml");
        let original = Some(session("a", 1));
        commit_session(home, &dir, "Default", "", None, original, None).unwrap();
        let renewed = Some(session("a", 2));
        write_opt(&path, &renewed).unwrap();
        let _guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        fs::write(&cfg, DIRECT).unwrap();
        let switch = || app_accounts_at(home, &dir, "codex", "switch", "a@example.com", "", "");
        let result = switch().unwrap();
        assert_eq!(result["provider_reset"], true);
        assert_eq!(result["active_id"], "a@example.com");
        assert!(!result.to_string().contains("fixture-"));
        assert_eq!(read_opt(&path).unwrap(), renewed);
        let now = read_opt(&cfg).unwrap();
        let doc = config::toml(&now).unwrap();
        assert!(config::codex_official(&now).unwrap());
        assert!(!doc.contains_key("model") && !doc.contains_key("review_model"));
        assert!(!doc["model_providers"]
            .as_table()
            .unwrap()
            .contains_key("orbit_direct"));
        assert_eq!(
            doc["model_providers"]["keep"]["name"].as_str(),
            Some("Unrelated")
        );
        assert_eq!(doc["web_search"].as_str(), Some("live"));
        let undo = dir.join("codex.undo");
        let backup = load::<Undo>(&undo).unwrap().unwrap();
        assert_eq!(
            backup.restore(&[cfg], &vec![now]).unwrap(),
            vec![Some(DIRECT.into())]
        );
        let saved = fs::read(&undo).unwrap();
        assert!(!String::from_utf8_lossy(&saved).contains("fixture-only"));
        assert!(switch().unwrap()["provider_reset"].is_null());
        assert_eq!(fs::read(undo).unwrap(), saved);
    }

    #[test]
    fn backup_login_preserves_api_and_only_explicit_switch_changes_both_files() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let cfg = home.join(".codex/config.toml");
        let current = Some(session("a", 1));
        let target = Some(session("b", 2));
        write_opt(&path, &current).unwrap();
        fs::write(&cfg, DIRECT).unwrap();
        commit_session(
            home,
            &dir,
            "Default",
            "",
            current.clone(),
            target.clone(),
            None,
        )
        .unwrap();
        app_accounts_at(home, &dir, "codex", "read", "", "", "").unwrap();
        assert_eq!(fs::read_to_string(&cfg).unwrap(), DIRECT);
        assert_eq!(read_opt(&path).unwrap(), current);
        let switch = || app_accounts_at(home, &dir, "codex", "switch", "b@example.com", "", "");
        fs::write(&cfg, "model_provider = [").unwrap();
        assert!(switch().is_err());
        assert_eq!(read_opt(&path).unwrap(), current);
        fs::write(&cfg, DIRECT).unwrap();
        let lock = config_guard(&dir).unwrap();
        assert!(switch().is_err());
        drop(lock);
        // Simulate an unwritable undo destination after the auth write.
        let undo = dir.join("codex.undo");
        fs::create_dir(&undo).unwrap();
        assert!(switch().is_err());
        assert_eq!(read_opt(&path).unwrap(), current);
        assert_eq!(fs::read_to_string(&cfg).unwrap(), DIRECT);
        fs::remove_dir(undo).unwrap();
        assert_eq!(switch().unwrap()["provider_reset"], true);
        assert_eq!(read_opt(&path).unwrap(), target);
        assert!(config::codex_official(&read_opt(&cfg).unwrap()).unwrap());
    }

    #[test]
    fn explicit_chrome_switch_preserves_custom_provider_and_rejects_wrong_login() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let cfg = home.join(".codex/config.toml");
        let current = Some(session("a", 1));
        write_opt(&path, &current).unwrap();
        let custom = DIRECT.replace("orbit_direct", "OpenAI");
        fs::write(&cfg, &custom).unwrap();
        let id = "b@example.com";
        app_accounts_at(home, &dir, "codex", "save_card", "", id, "Default").unwrap();
        let login = |user| {
            commit_session(
                home,
                &dir,
                "Default",
                id,
                current.clone(),
                Some(session(user, 2)),
                Some(id),
            )
        };
        assert_eq!(login("c").unwrap_err(), SWITCH_MISMATCH);
        assert_eq!(fs::read_to_string(&cfg).unwrap(), custom);
        assert_eq!(read_opt(&path).unwrap(), current);
        let result = login("b").unwrap();
        assert_eq!(result["provider_reset"], true);
        assert_eq!(result["active_id"], id);
        let after = read_opt(&cfg).unwrap();
        assert!(config::codex_official(&after).unwrap());
        assert!(after.unwrap().contains("[model_providers.OpenAI]"));
    }

    #[test]
    fn concurrent_desktop_refresh_or_provider_change_is_never_overwritten() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let cfg = home.join(".codex/config.toml");
        let current = Some(session("a", 1));
        let book = AppAccountBook::default();
        let next = Some(session("b", 2));
        write_opt(&path, &current).unwrap();
        fs::write(&cfg, DIRECT).unwrap();
        let external = Some("model_provider = 'other'".into());
        assert!(
            codex_session::activate(home, &dir, &book, &current, &next, "", || write_opt(
                &cfg, &external
            ))
            .is_err()
        );
        assert_eq!(read_opt(&cfg).unwrap(), external);
        assert_eq!(read_opt(&path).unwrap(), current);
        let newer = Some(session("c", 3));
        assert!(
            codex_session::activate(home, &dir, &book, &current, &next, "", || write_opt(
                &path, &newer
            ))
            .is_err()
        );
        assert_eq!(read_opt(&path).unwrap(), newer);
        assert_eq!(read_opt(&cfg).unwrap(), external);
        assert!(!dir.join("codex.undo").exists());
    }

    #[test]
    fn first_login_activates_but_adding_and_renewing_a_backup_never_writes_live() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let original = Some(session("a", 1));
        let first =
            commit_session(home, &dir, "Default", "", None, original.clone(), None).unwrap();
        assert_eq!(first["active_id"], "a@example.com");
        assert_eq!(read_opt(&path).unwrap(), original);
        // Deny write and rename access so temporarily swapping and restoring also fails.
        let guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        for issued in [2, 3] {
            let backup = Some(session("b", issued));
            let result = commit_session(
                home,
                &dir,
                "Profile 2",
                "",
                original.clone(),
                backup.clone(),
                None,
            )
            .unwrap();
            assert_eq!(result["active_id"], first["active_id"]);
            assert_eq!(result["notice"], BACKUP_SAVED);
            assert_eq!(result["list"].as_array().unwrap().len(), 2);
            assert!(!result.to_string().contains("fixture-"));
            let book = read_book(&dir).unwrap();
            let saved = switch_target(&book, "codex", "b@example.com").unwrap();
            assert_eq!(saved.profile, "Profile 2");
            assert_eq!(saved.files["auth.json"], backup);
            assert_eq!(saved.plan, "team");
            assert_eq!(read_opt(&path).unwrap(), original);
        }
        let read = app_accounts_at(home, &dir, "codex", "read", "", "", "").unwrap();
        assert_eq!(read["active_id"], first["active_id"]);
        drop(guard);
        let switched =
            app_accounts_at(home, &dir, "codex", "switch", "b@example.com", "", "").unwrap();
        assert_eq!(switched["active_id"], "b@example.com");
        assert_eq!(read_opt(&path).unwrap(), Some(session("b", 3)));
    }

    #[test]
    fn login_cannot_switch_to_a_different_card_than_the_one_requested() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let active = Some(session("a", 1));
        write_opt(&path, &active).unwrap();
        let id = "b@example.com";
        app_accounts_at(home, &dir, "codex", "save_card", "", id, "Default").unwrap();
        let switch = |who| {
            commit_session(
                home,
                &dir,
                "Default",
                id,
                active.clone(),
                Some(session(who, 2)),
                Some(id),
            )
        };
        assert_eq!(switch("c").unwrap_err(), SWITCH_MISMATCH);
        assert_eq!(read_opt(&path).unwrap(), active);
        assert_eq!(switch("b").unwrap()["active_id"], id);
        assert_eq!(read_opt(&path).unwrap(), Some(session("b", 2)));
        let book = read_book(&dir).unwrap();
        assert_eq!(
            switch_target(&book, "codex", "a@example.com")
                .unwrap()
                .files["auth.json"],
            active
        );
    }

    #[test]
    fn background_renewal_survives_login_but_an_external_switch_or_logout_aborts_it() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let renewed = Some(session("a", 2));
        write_opt(&path, &renewed).unwrap();
        let login = || {
            commit_session(
                home,
                &dir,
                "Default",
                "",
                Some(session("a", 1)),
                Some(session("b", 3)),
                None,
            )
        };
        assert_eq!(login().unwrap()["notice"], BACKUP_SAVED);
        assert_eq!(read_opt(&path).unwrap(), renewed);
        let book = read_book(&dir).unwrap();
        assert_eq!(
            switch_target(&book, "codex", "a@example.com")
                .unwrap()
                .files["auth.json"],
            renewed
        );
        for current in [Some(session("c", 4)), None] {
            write_opt(&path, &current).unwrap();
            assert_eq!(login().unwrap_err(), CHANGED);
            assert_eq!(read_opt(&path).unwrap(), current);
        }
    }

    #[test]
    fn same_account_reauthentication_updates_one_card_and_rejects_rollback() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let active = Some(session("a", 1));
        let fresh = Some(session("a", 2));
        write_opt(&path, &active).unwrap();
        let result = commit_session(
            home,
            &dir,
            "Default",
            "",
            active.clone(),
            fresh.clone(),
            None,
        )
        .unwrap();
        assert_eq!(result["list"].as_array().unwrap().len(), 1);
        assert_eq!(read_opt(&path).unwrap(), fresh);
        assert_eq!(
            commit_session(home, &dir, "Default", "", fresh.clone(), active, None).unwrap_err(),
            codex_session::CHANGED
        );
        assert_eq!(read_opt(&path).unwrap(), fresh);
    }

    #[test]
    fn live_api_key_is_untouched_when_adding_a_codex_account() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let path = home.join(".codex/auth.json");
        let api = Some(json!({"OPENAI_API_KEY":"fixture-key"}).to_string());
        write_opt(&path, &api).unwrap();
        let result = commit_session(
            home,
            home,
            "Default",
            "",
            api.clone(),
            Some(session("b", 1)),
            None,
        )
        .unwrap();
        assert_eq!(result["notice"], BACKUP_SAVED);
        assert!(!result.to_string().contains("fixture-key"));
        assert_eq!(read_opt(&path).unwrap(), api);
    }

    #[test]
    fn incomplete_backup_or_locked_store_keeps_both_previous_sessions() {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let dir = home.join("store");
        let path = home.join(".codex/auth.json");
        let active = Some(session("a", 1));
        let backup = Some(session("b", 2));
        write_opt(&path, &active).unwrap();
        let add = |fresh| commit_session(home, &dir, "Default", "", active.clone(), fresh, None);
        add(backup.clone()).unwrap();
        let mut partial = codex_session::parse(&session("b", 3)).unwrap();
        partial["tokens"]["refresh_token"] = Value::Null;
        assert_eq!(
            add(Some(partial.to_string())).unwrap_err(),
            codex_session::INCOMPLETE
        );
        let guard = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(dir.join("sessions.dat"))
            .unwrap();
        assert!(add(Some(session("b", 4))).is_err());
        drop(guard);
        assert_eq!(read_opt(&path).unwrap(), active);
        let book = read_book(&dir).unwrap();
        assert_eq!(
            switch_target(&book, "codex", "b@example.com")
                .unwrap()
                .files["auth.json"],
            backup
        );
    }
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
