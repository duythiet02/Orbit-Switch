//! Keep an existing Codex card current without changing the account owned by Desktop.
use super::*;

pub(crate) const INCOMPLETE: &str = "Phiên Codex chưa đủ dữ liệu. Orbit đã giữ nguyên bản đã lưu.";
pub(crate) const RETRY: &str = "Tạm thời chưa thể gia hạn phiên Codex. Hãy thử làm mới sau.";
pub(crate) const MANAGED: &str =
    "Codex đang quản lý phiên này. Hãy thử lại sau khi Codex cập nhật phiên.";
pub(crate) const REJECTED: &str =
    "OpenAI đã từ chối gia hạn phiên Codex. Hãy đăng nhập lại tài khoản này.";
pub(crate) const CHANGED: &str = "Phiên Codex đã thay đổi. Hãy làm mới danh sách tài khoản.";
pub(crate) const NOT_SAVED: &str =
    "Không lưu được phiên Codex mới. Kiểm tra dung lượng và quyền ghi của Orbit.";

pub(crate) fn requires_sign_in(reason: &str) -> bool {
    matches!(reason, REJECTED | INCOMPLETE)
}

pub(crate) fn parse(raw: &str) -> R<Value> {
    serde_json::from_str(raw.trim_start_matches('\u{feff}')).map_err(|_| INCOMPLETE.into())
}

pub(crate) fn snapshot(card: &AppAccount) -> R<Value> {
    parse(
        card.files
            .get("auth.json")
            .and_then(Option::as_deref)
            .ok_or(INCOMPLETE)?,
    )
}

// Only an explicit account switch should leave API mode. The session lock is
// already held. Serialize the provider change with previews, apply and undo.
pub(super) fn activate(
    home: &Path,
    dir: &Path,
    book: &AppAccountBook,
    previous: &Option<String>,
    chosen: &Option<String>,
    notice: &str,
    persist: impl FnOnce() -> R<()>,
) -> R<Value> {
    let _config = config_guard(dir)?;
    let root = home.join(".codex");
    let path = root.join("auth.json");
    let paths = [root.join("config.toml")];
    let old = store::read(&paths)?;
    let auth = parse(chosen.as_deref().ok_or(INCOMPLETE)?)?;
    let reset = !config::codex_official(&old[0])?;
    let new = if reset {
        if !codex_auth_valid(&auth)
            || auth["OPENAI_API_KEY"]
                .as_str()
                .is_some_and(|k| !k.trim().is_empty())
            || classify_codex_identity(&auth) == CodexIdentity::Conflict
        {
            return Err(INCOMPLETE.into());
        }
        Some(config::project("codex", &old, None)?)
    } else {
        None
    };
    if read_opt(&path)? != *previous {
        return Err(CHANGED.into());
    }
    if previous != chosen {
        write_opt(&path, chosen)?;
    }
    let result = persist().and_then(|_| {
        if read_opt(&path)? != *chosen {
            return Err(CHANGED.into());
        }
        // Never put auth.json in the general configuration undo history.
        if let Some(new) = new {
            store::commit(&dir.join("codex.undo"), &paths, &old, &new)?;
        } else if store::read(&paths)? != old {
            return Err("Cấu hình đã thay đổi. Hãy tải lại trước khi tiếp tục.".into());
        }
        Ok(())
    });
    if let Err(error) = result {
        // A refresh from Desktop belongs to Desktop, even on a failed switch.
        if previous != chosen && read_opt(&path)? == *chosen {
            write_opt(&path, previous).map_err(|_| {
                "Không khôi phục được phiên cũ. Hãy kiểm tra tài khoản đã lưu trước khi tiếp tục."
            })?;
        }
        return Err(error);
    }
    let mut response = sanitize_response("codex", home, book, notice);
    if reset {
        response["provider_reset"] = json!(true);
        response["notice"] = json!("Đã chuyển Codex về ChatGPT. Nếu Codex vẫn hiện API, hãy mở lại sau khi hoàn tất công việc.");
    }
    Ok(response)
}

pub(crate) fn expires_soon(auth: &Value) -> bool {
    auth["tokens"]["access_token"]
        .as_str()
        .and_then(jwt_exp_secs)
        .is_some_and(|exp| exp <= unix_secs().saturating_add(120))
}

// Do not switch away from a working account until the destination is usable.
// The caller rechecks this card after acquiring the account-change lock.
pub(super) async fn prepare_switch(dir: &Path, id: &str) -> R<Value> {
    let book = read_book(dir)?;
    let saved = snapshot(switch_target(&book, "codex", id)?)?;
    if classify_codex_identity(&saved) == CodexIdentity::Conflict {
        return Err(CHANGED.into());
    }
    if !expires_soon(&saved) {
        return Ok(saved);
    }
    let http = codex_quota::refresh_http()?;
    let (access, _) = router::oauth_pool::ensure_fresh_codex_token(http, dir, id, &saved).await?;
    let book = read_book(dir)?;
    let current = snapshot(switch_target(&book, "codex", id)?)?;
    if current["tokens"]["access_token"] != access {
        // A newer login can already exist on disk while the mirror is pending.
        let home = folder("USERPROFILE")?;
        mirror(&home, dir)?;
        let book = read_book(dir)?;
        let latest = snapshot(switch_target(&book, "codex", id)?)?;
        if latest["tokens"]["access_token"] != access {
            return Err(CHANGED.into());
        }
        return Ok(latest);
    }
    Ok(current)
}

// Never auto-enrol a new account or restore a file that Codex has removed.
// A concurrent login/switch holds sessions.lock. Leave the timestamp unacknowledged
// so the next pass retries after that operation finishes.
pub(super) fn mirror(home: &Path, dir: &Path) -> R<()> {
    if !dir.join("sessions.dat").is_file() || home.join(".codex").is_symlink() {
        return Ok(());
    }
    let _guard = session_guard(dir)?;
    let path = home.join(".codex/auth.json");
    let Some(raw) = read_opt(&path)? else {
        return Ok(());
    };
    let live = parse(&raw)?;
    if !codex_auth_valid(&live) || !codex_renewable(&live) {
        return Ok(());
    }
    let mut book = read_book(dir)?;
    let Some(cards) = book.apps.get_mut("codex") else {
        return Ok(());
    };
    let mut changed = false;
    for card in cards {
        let Ok(saved) = snapshot(card) else { continue };
        if codex_same_identity(&saved, &live) && codex_auth_is_newer(&live, &saved) {
            card.files.insert("auth.json".into(), Some(raw.clone()));
            card.captured_at = unix_secs();
            card.sync_pending = false;
            changed = true;
        }
    }
    if changed {
        if read_opt(&path)?.as_ref() != Some(&raw) {
            return Err(CHANGED.into());
        }
        save_book(dir, &book)?;
    }
    Ok(())
}

pub(crate) fn watch_saved_sessions() {
    let (Ok(home), Ok(local)) = (folder("USERPROFILE"), folder("LOCALAPPDATA")) else {
        return;
    };
    let root = home.join(".codex");
    if env::var_os("CODEX_HOME").is_some_and(|v| {
        !v.to_string_lossy()
            .eq_ignore_ascii_case(&root.to_string_lossy())
    }) {
        return;
    }
    let path = root.join("auth.json");
    let dir = local.join("OrbitDirect");
    tauri::async_runtime::spawn(async move {
        let mut last = None;
        let mut warned = false;
        loop {
            let file = path.clone();
            let home = home.clone();
            let dir = dir.clone();
            let result = tokio::task::spawn_blocking(move || -> R<_> {
                let stamp = match fs::metadata(file) {
                    Ok(m) => Some((m.modified().map_err(|_| RETRY)?, m.len())),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
                    Err(_) => return Err(RETRY.into()),
                };
                if stamp.is_some() && stamp != last {
                    mirror(&home, &dir)?;
                }
                Ok(stamp)
            })
            .await;
            match result {
                Ok(Ok(stamp)) => {
                    last = stamp;
                    warned = false;
                }
                Ok(Err(e)) if is_lock_busy_error(&e) => {}
                _ if !warned => {
                    eprintln!("Codex session backup deferred. Orbit will retry.");
                    warned = true;
                }
                _ => {}
            }
            tokio::time::sleep(Duration::from_secs(15)).await;
        }
    });
}
