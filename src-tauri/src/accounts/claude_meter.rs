use super::*;
use std::io::Read;

const CONFIG: &str = "Không thể cập nhật thanh trạng thái Claude Code. Kiểm tra settings.json.";
const EXISTS: &str = "Claude Code đã có thanh trạng thái riêng. Orbit không ghi đè cấu hình này.";
const WAIT: &str = "Chưa có dữ liệu. Bật đồng bộ rồi dùng Claude Code với tài khoản này.";
const MATCH: &str = "Đặt tên thẻ bằng email Claude Code tương ứng hoặc xem trực tiếp trên Claude.";
fn identity(oa: &Value) -> Option<String> {
    let email = oa["emailAddress"].as_str()?.trim().to_ascii_lowercase();
    if !email.contains('@') {
        return None;
    }
    let org = oa["organizationUuid"].as_str().unwrap_or("");
    Some(format!("{:x}", Sha256::digest(format!("{email}:{org}"))))
}

fn rows(input: &Value) -> Vec<Value> {
    let limits = &input["rate_limits"];
    [("five_hour", 300), ("seven_day", 10080), ("spend_limit", 0)]
        .into_iter()
        .filter_map(|(kind, minutes)| {
            let item = &limits[kind];
            let used = item["used_percentage"]
                .as_f64()
                .filter(|n| (0.0..=100.0).contains(n))?;
            let reset = item["resets_at"]
                .as_u64()
                .or_else(|| {
                    item["resets_at"]
                        .as_f64()
                        .filter(|v| v.is_finite() && *v > 0.0)
                        .map(|v| v as u64)
                })
                .filter(|v| *v > 0 && *v < 253402300800);
            Some(json!({"kind":kind,"group":"Claude","used":used,"minutes":minutes,"reset":reset}))
        })
        .collect()
}

fn record(home: &Path, dir: &Path, input: &Value) -> R<()> {
    let windows = rows(input);
    if windows.is_empty() {
        return Ok(());
    }
    let config: Value = serde_json::from_str(&read_opt(&home.join(".claude.json"))?.ok_or(WAIT)?)
        .map_err(|_| WAIT)?;
    let key = identity(&config["oauthAccount"]).ok_or(WAIT)?;
    // Bind a running session to its original identity. Never move old limits after a switch.
    let session = input["session_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or(WAIT)?;
    let binding = dir.join(format!("session-{:x}.dat", Sha256::digest(session)));
    match load::<String>(&binding)? {
        Some(previous) if previous != key => return Err(WAIT.into()),
        None => save(&binding, &key)?,
        _ => {}
    }
    let value = json!({"windows":windows,"observed":unix_secs()});
    save(&dir.join(format!("{key}.dat")), &value)?;
    // Prune stale session binding files older than 14 days.
    let cutoff = unix_secs().saturating_sub(14 * 86400);
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let s = name.to_string_lossy();
            if s.starts_with("session-") && s.ends_with(".dat") {
                let stale = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .ok()
                    .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                    .is_some_and(|d| d.as_secs() < cutoff);
                if stale {
                    let _ = fs::remove_file(entry.path());
                }
            }
        }
    }
    Ok(())
}

pub fn report() -> R<()> {
    let input: Value =
        serde_json::from_reader(std::io::stdin().lock().take(256 * 1024)).map_err(|_| WAIT)?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect/claude-quota");
    record(&folder("USERPROFILE")?, &dir, &input)?;
    let summary = rows(&input)
        .iter()
        .map(|row| {
            let name = match row["minutes"].as_u64() {
                Some(300) => "5h",
                Some(10080) => "7d",
                _ => "Spend",
            };
            format!(
                "{} {:.1}% left",
                name,
                100. - row["used"].as_f64().unwrap_or_default()
            )
        })
        .collect::<Vec<_>>()
        .join(" | ");
    println!("{summary}");
    Ok(())
}

pub(super) fn limits(dir: &Path, book: &AppAccountBook, card: &AppAccount, app: &str) -> R<Value> {
    let key = if app == "claude_code" {
        card.claude_oauth_account
            .as_ref()
            .and_then(identity)
            .ok_or(WAIT)?
    } else {
        let mut ids = book
            .apps
            .get("claude_code")
            .into_iter()
            .flatten()
            .filter_map(|a| a.claude_oauth_account.as_ref())
            .filter(|oa| {
                oa["emailAddress"]
                    .as_str()
                    .is_some_and(|e| e.eq_ignore_ascii_case(card.label.trim()))
            })
            .filter_map(identity);
        let first = ids.next().ok_or(MATCH)?;
        if ids.any(|other| other != first) {
            return Err(MATCH.into());
        }
        first
    };
    let mut value =
        load::<Value>(&dir.join("claude-quota").join(format!("{key}.dat")))?.ok_or(WAIT)?;
    let timestamp = value["observed"].as_u64().ok_or(WAIT)?;
    let now = unix_secs();
    let windows = value["windows"].as_array_mut().ok_or(WAIT)?;
    windows.retain(|row| {
        row["reset"]
            .as_u64()
            .map_or(now.saturating_sub(timestamp) < 300, |r| r > now)
    });
    if windows.is_empty() {
        return Err(WAIT.into());
    }
    Ok(value)
}

#[tauri::command]
pub fn open_claude_usage(app: String, id: String) -> R<()> {
    if !matches!(app.as_str(), "claude" | "claude_code") {
        return Err(MATCH.into());
    }
    let book = read_book(&folder("LOCALAPPDATA")?.join("OrbitDirect"))?;
    let card = book
        .apps
        .get(&app)
        .and_then(|items| items.iter().find(|a| a.id == id))
        .ok_or(MATCH)?;
    google::check_profile(&card.profile)?;
    google::browse(&card.profile, "https://claude.ai/settings/usage")
}

fn is_orbit_status_line(value: Option<&Value>) -> bool {
    value
        .and_then(|v| v["command"].as_str())
        .is_some_and(|cmd| cmd.trim_end().ends_with(" --orbit-claude-quota"))
}

fn configure(home: &Path, exe: &Path, enabled: Option<bool>) -> R<bool> {
    let path = home.join(".claude/settings.json");
    let raw = read_opt(&path)?;
    let stripped = raw
        .as_deref()
        .unwrap_or("{}")
        .trim_start_matches('\u{feff}');
    let trimmed = if stripped.trim().is_empty() {
        "{}"
    } else {
        stripped
    };
    let mut settings: Value = serde_json::from_str(trimmed).map_err(|_| CONFIG)?;
    let obj = settings.as_object_mut().ok_or(CONFIG)?;
    let exe = exe.to_str().ok_or(CONFIG)?.replace('\\', "/");
    if exe.contains(['"', '`', '$', '%', '!', '\n', '\r']) {
        return Err(CONFIG.into());
    }
    let entry = json!({"type":"command","command":format!("\"{exe}\" --orbit-claude-quota")});
    let ours = is_orbit_status_line(obj.get("statusLine"));
    let Some(enable) = enabled else {
        return Ok(ours);
    };
    if enable == ours {
        return Ok(ours);
    }
    if enable {
        if obj.contains_key("statusLine") {
            return Err(EXISTS.into());
        }
        obj.insert("statusLine".into(), entry);
    } else {
        obj.remove("statusLine");
    }
    if read_opt(&path)? != raw {
        return Err(CONFIG.into());
    }
    write_opt(
        &path,
        &Some(serde_json::to_string_pretty(&settings).map_err(|_| CONFIG)?),
    )?;
    Ok(enable)
}

#[tauri::command]
pub fn claude_meter_setting(enabled: Option<bool>) -> R<bool> {
    configure(
        &folder("USERPROFILE")?,
        &env::current_exe().map_err(|_| CONFIG)?,
        enabled,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn statusline_opt_in_preserves_settings() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let exe = home.join("Orbit.exe");
        let path = home.join(".claude/settings.json");
        write_opt(&path, &Some(r#"{"language":"en"}"#.into())).unwrap();
        assert!(configure(home, &exe, Some(true)).unwrap());
        assert!(configure(home, &exe, None).unwrap());
        assert!(!configure(home, &exe, Some(false)).unwrap());
        assert_eq!(
            serde_json::from_str::<Value>(&read_opt(&path).unwrap().unwrap()).unwrap(),
            json!({"language":"en"})
        );
        write_opt(&path, &Some(r#"{"statusLine":{"command":"other"}}"#.into())).unwrap();
        assert_eq!(configure(home, &exe, Some(true)).unwrap_err(), EXISTS);
        // Relocated executable still recognizes and removes Orbit's own statusLine.
        write_opt(
            &path,
            &Some("\u{feff}{\"statusLine\":{\"type\":\"command\",\"command\":\"\\\"C:/Old/Orbit.exe\\\" --orbit-claude-quota\"}}".into()),
        )
        .unwrap();
        assert!(configure(home, &exe, None).unwrap());
        assert!(!configure(home, &exe, Some(false)).unwrap());
        // Empty settings.json is treated as {}.
        write_opt(&path, &Some("   ".into())).unwrap();
        assert!(configure(home, &exe, Some(true)).unwrap());
    }
    #[test]
    fn meters_match_only_same_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let home = dir.join("home");
        let oa = json!({"emailAddress":"a@example.com","organizationUuid":"first"});
        let set = |v: Value| {
            write_opt(
                &home.join(".claude.json"),
                &Some(json!({"oauthAccount":v}).to_string()),
            )
            .unwrap()
        };
        set(oa.clone());
        let input = json!({"session_id":"one","secret":"private","rate_limits":{"five_hour":{"used_percentage":27,"resets_at":unix_secs()+100},"seven_day":{"used_percentage":0}}});
        let cache = dir.join("claude-quota");
        record(&home, &cache, &input).unwrap();
        let mut book = AppAccountBook::default();
        let card = AppAccount {
            label: "a@example.com".into(),
            claude_oauth_account: Some(oa),
            ..Default::default()
        };
        book.apps.insert("claude_code".into(), vec![card.clone()]);
        let result = limits(dir, &book, &card, "claude").unwrap();
        assert_eq!(result["windows"].as_array().unwrap().len(), 2);
        assert!(!result.to_string().contains("private"));
        let other = AppAccount {
            label: "b@example.com".into(),
            ..Default::default()
        };
        assert!(limits(dir, &book, &other, "claude").is_err());
        set(json!({"emailAddress":"b@example.com"}));
        assert!(record(&home, &cache, &input).is_err());
    }
}
