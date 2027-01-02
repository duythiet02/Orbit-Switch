use super::*;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Write},
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::io::{AsyncBufReadExt, BufReader as AsyncBufReader};

#[derive(Serialize, Deserialize, Clone, Default)]
struct Card {
    #[serde(default)]
    group: String,
    #[serde(default)]
    previous: Option<(u64, Vec<Value>)>,
    email: String,
    #[serde(default)]
    manual_plan: String,
    #[serde(default)]
    plan: String,
    #[serde(default)]
    plan_locked: bool,
    #[serde(default)]
    plan_samples: Vec<f64>,
    #[serde(default)]
    anchor: Option<google_plan::QuotaAnchor>,
    #[serde(default)]
    detected_plan: String,
    #[serde(default)]
    plan_tier: String,
    #[serde(default)]
    plan_checked_at: u64,
    #[serde(default)]
    profile: String,
    #[serde(default)]
    rows: Vec<Value>,
    #[serde(default)]
    at: u64,
}
#[derive(Serialize, Deserialize, Clone, Default)]
struct Book {
    #[serde(default)]
    trash: BTreeMap<String, (u64, Card, Option<AgySnapshot>)>,
    #[serde(default)]
    history: Vec<Value>,
    #[serde(default)]
    active: String,
    #[serde(default)]
    list: Vec<Card>,
}
impl Book {
    fn record(&mut self, event: &str, email: &str) {
        self.history
            .insert(0, json!({"event":event,"email":email,"at":unix_secs()}));
        self.history.truncate(50);
    }

    fn expire(&mut self, now: u64) {
        self.trash
            .retain(|_, (at, _, _)| now.saturating_sub(*at) < 7 * 86400);
    }
}
#[derive(Serialize, Deserialize, Clone, Default, PartialEq)]
struct AgySnapshot {
    captured_at: u64,
    #[serde(default)]
    creds: Vec<wincred::CredBlob>,
    #[serde(default)]
    unified_session: Option<Vec<u8>>,
}
#[derive(Serialize, Deserialize, Clone, Default)]
struct AgySessionVault {
    #[serde(default)]
    entries: BTreeMap<String, AgySnapshot>,
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn unified_session_path(home: &Path) -> PathBuf {
    home.join(".gemini/antigravity-unified-session")
}

fn read_agy_vault(dir: &Path) -> R<AgySessionVault> {
    Ok(load::<AgySessionVault>(&dir.join("agy_sessions.dat"))?.unwrap_or_default())
}

fn save_agy_vault(dir: &Path, vault: &AgySessionVault) -> R<()> {
    save(&dir.join("agy_sessions.dat"), vault)
}

fn snapshot_has_data(snap: &AgySnapshot) -> bool {
    !snap.creds.is_empty() || snap.unified_session.as_ref().is_some_and(|b| !b.is_empty())
}

fn capture_live_snapshot(home: &Path) -> Option<AgySnapshot> {
    let creds = wincred::capture_agy_creds();
    let unified_session = if std::env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1") {
        None
    } else {
        let p = unified_session_path(home);
        if p.is_symlink() || p.parent().is_some_and(|d| d.is_symlink()) {
            None
        } else {
            fs::read(p).ok()
        }
    };
    let snap = AgySnapshot {
        captured_at: unix_secs(),
        creds,
        unified_session,
    };
    snapshot_has_data(&snap).then_some(snap)
}

fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> R<()> {
    let parent = path.parent().ok_or("Đường dẫn phiên không hợp lệ")?;
    if path.is_symlink() || parent.is_symlink() {
        return Err("Không ghi qua liên kết tượng trưng.".into());
    }
    fs::create_dir_all(parent).map_err(|_| "Không tạo được thư mục .gemini")?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| "Không tạo được tệp tạm")?;
    tmp.write_all(bytes)
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| "Không ghi được phiên thống nhất")?;
    tmp.persist(path)
        .map_err(|_| "Không cập nhật được tệp phiên thống nhất")?;
    Ok(())
}

fn restore_live_snapshot(home: &Path, snap: &AgySnapshot) -> R<()> {
    wincred::delete_agy_creds();
    if !snap.creds.is_empty() {
        wincred::restore_agy_creds(&snap.creds)?;
    }
    let path = unified_session_path(home);
    if std::env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1") {
        return Ok(());
    }
    if path.is_symlink() || path.parent().is_some_and(|d| d.is_symlink()) {
        return Err("Không ghi qua liên kết tượng trưng.".into());
    }
    if let Some(bytes) = &snap.unified_session {
        write_atomic_bytes(&path, bytes)?;
    } else if path.exists() {
        fs::remove_file(&path).map_err(|_| "Không xóa được tệp phiên thống nhất cũ.")?;
    }
    Ok(())
}

fn clear_local_slot(home: &Path) {
    wincred::delete_agy_creds();
    if std::env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1") {
        return;
    }
    let path = unified_session_path(home);
    if path.exists() {
        let _ = fs::remove_file(&path);
    }
}

/// Returns `Ok(true)` only after verifying the written snapshot can be read back from the vault (BUG-37).
fn auto_capture_with_snapshot(dir: &Path, active: &str, snap: Option<AgySnapshot>) -> R<bool> {
    if active.is_empty() {
        return Ok(false);
    }
    let Some(snap) = snap.filter(snapshot_has_data) else {
        return Ok(false);
    };
    let key = active.to_ascii_lowercase();
    let mut vault = read_agy_vault(dir)?;
    vault.entries.insert(key.clone(), snap.clone());
    save_agy_vault(dir, &vault)?;
    let verified = read_agy_vault(dir)?;
    Ok(verified.entries.get(&key) == Some(&snap))
}

fn auto_capture_live(dir: &Path, home: &Path, active: &str) -> R<bool> {
    if active.is_empty() {
        return Ok(false);
    }
    auto_capture_with_snapshot(dir, active, capture_live_snapshot(home))
}

fn known_plan(card: &Card) -> Option<&'static str> {
    google_plan::normalize(&card.plan_tier)
        .or_else(|| google_plan::normalize(&card.detected_plan))
        .or_else(|| {
            card.rows.iter().find_map(|row| {
                row["subscription"]
                    .as_str()
                    .and_then(google_plan::normalize)
            })
        })
}

fn enriched_list(book: &Book, vault: &AgySessionVault) -> Vec<Value> {
    let dir = user_data().ok();
    let info = dir.as_deref().map(identities).unwrap_or_default();
    book.list
        .iter()
        .map(|card| {
            let entry = matching(&info, card);
            let snap = vault.entries.get(&card.email.to_ascii_lowercase());
            json!({
                "email": card.email,
                "group": card.group,
                "previous": card.previous,
                "profile_ok": !card.profile.is_empty() && check_profile(&card.profile).is_ok(),
                "profile": card.profile,
                "display_name":entry.map(|e|&e.gaia_name),
                "profile_name":entry.map(|e|&e.name),
                "avatar":entry.and_then(|e|picture(dir.as_deref()?,&card.profile,e)),
                "manual_plan": card.manual_plan,
                "plan":card.plan,"plan_locked":card.plan_locked,
                "detected_plan": known_plan(card),
                "plan_checked_at": card.plan_checked_at,
                "rows": card.rows,
                "at": card.at,
                "has_snapshot": snap.is_some_and(snapshot_has_data),
                "captured_at": snap.map(|s| s.captured_at).unwrap_or(0),
            })
        })
        .collect()
}

mod cli_install;
pub(crate) mod desktop_login;
pub(crate) mod resume;
mod welcome;

pub fn cli() -> R<PathBuf> {
    let local = folder("LOCALAPPDATA")?;
    let home = folder("USERPROFILE")?;
    [
        local.join("agy/bin/agy.exe"),
        local.join("OrbitDirect/bin/agy.exe"),
        home.join(".gemini/bin/agy.exe"),
        home.join(".local/bin/agy.exe"),
        home.join(".gemini/antigravity/bin/agy.exe"),
        local.join("Programs/Antigravity/resources/bin/agy.exe"),
        local.join("Programs/Antigravity CLI/agy.exe"),
    ]
    .into_iter()
    .find(|p| p.is_file())
    .ok_or("Orbit sẽ tự cài Antigravity CLI khi đăng nhập hoặc chuyển phiên (~320 MB).".into())
}

pub fn chrome() -> R<PathBuf> {
    ["ProgramFiles", "LOCALAPPDATA", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|k| folder(k).ok())
        .map(|d| d.join("Google/Chrome/Application/chrome.exe"))
        .find(|p| p.is_file())
        .ok_or("Không tìm thấy Google Chrome".into())
}

pub fn valid_profile(s: &str) -> bool {
    s == "Default"
        || s.strip_prefix("Profile ")
            .is_some_and(|n| !n.is_empty() && n.len() < 8 && n.bytes().all(|x| x.is_ascii_digit()))
}

fn user_data() -> R<PathBuf> {
    Ok(folder("LOCALAPPDATA")?.join("Google/Chrome/User Data"))
}

pub fn check_profile(s: &str) -> R<()> {
    if !valid_profile(s) || !user_data()?.join(s).is_dir() {
        return Err("Hồ sơ Chrome không còn tồn tại. Chọn hồ sơ khác.".into());
    }
    Ok(())
}

#[path = "google_plan.rs"]
mod google_plan;
pub(crate) mod plan_tier;
#[derive(Deserialize, Default)]
#[serde(default)]
struct Entry {
    name: String,
    user_name: String,
    gaia_name: String,
    gaia_picture_file_name: String,
}
fn identities(dir: &Path) -> BTreeMap<String, Entry> {
    #[derive(Deserialize)]
    struct State {
        profile: Info,
    }
    #[derive(Deserialize)]
    struct Info {
        info_cache: std::collections::BTreeMap<String, Entry>,
    }
    fs::File::open(dir.join("Local State"))
        .ok()
        .and_then(|file| serde_json::from_reader::<_, State>(BufReader::new(file)).ok())
        .map(|s| s.profile.info_cache)
        .unwrap_or_default()
}
fn matching<'a>(info: &'a BTreeMap<String, Entry>, card: &Card) -> Option<&'a Entry> {
    info.get(&card.profile).filter(|e| {
        valid_profile(&card.profile)
            && !card.email.is_empty()
            && e.user_name.eq_ignore_ascii_case(&card.email)
    })
}
fn picture(dir: &Path, id: &str, e: &Entry) -> Option<String> {
    use base64::Engine;
    use std::{io::Read, os::windows::fs::MetadataExt};
    const FILE: &str = "Google Profile Picture.png";
    if !valid_profile(id) || e.gaia_picture_file_name != FILE {
        return None;
    }
    let folder = dir.join(id);
    let path = folder.join(FILE);
    for part in [dir, folder.as_path(), path.as_path()] {
        if fs::symlink_metadata(part).ok()?.file_attributes() & 0x400 != 0 {
            return None;
        }
    }
    let mut bytes = Vec::new();
    fs::File::open(path)
        .ok()?
        .take(524289)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() > 524288 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR") {
        return None;
    }
    for offset in [16, 20] {
        if !(1..=2048).contains(&u32::from_be_bytes(
            bytes.get(offset..offset + 4)?.try_into().ok()?,
        )) {
            return None;
        }
    }
    Some(format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    ))
}
#[tauri::command]
pub fn chrome_profiles() -> R<Vec<Value>> {
    let dir = user_data()?;
    let info = identities(&dir);
    let mut rows = vec![];
    for e in fs::read_dir(&dir)
        .map_err(|_| "Chưa có dữ liệu Chrome")?
        .flatten()
    {
        let id = e.file_name().to_string_lossy().into_owned();
        if valid_profile(&id) && e.path().is_dir() {
            let item = info.get(&id);
            rows.push(
                json!({"id":id,"name":item.map(|e|&e.name),"email":item.map(|e|&e.user_name)}),
            );
        }
    }
    rows.sort_by_key(|r| r["id"].to_string());
    Ok(rows)
}

fn profile_command(exe: &Path, root: &Path, profile: &str) -> R<Command> {
    if !valid_profile(profile) || !root.join(profile).is_dir() {
        return Err("Hồ sơ Chrome không còn tồn tại. Chọn hồ sơ khác.".into());
    }
    let mut command = Command::new(exe);
    let mut data = std::ffi::OsString::from("--user-data-dir=");
    data.push(root);
    command
        .arg(data)
        .arg(format!("--profile-directory={profile}"))
        .arg("--new-window");
    Ok(command)
}

pub fn browse(profile: &str, url: &str) -> R<()> {
    profile_command(&chrome()?, &user_data()?, profile)?
        .arg(url)
        .spawn()
        .map_err(|_| "Không mở được Chrome")?;
    Ok(())
}

#[test]
fn chrome_profile_is_explicit_and_never_falls_back() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("User Data");
    let exe = Path::new("chrome.exe");
    for profile in ["Default", "Profile 7"] {
        fs::create_dir_all(root.join(profile)).unwrap();
        let command = profile_command(exe, &root, profile).unwrap();
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(
            args[0],
            std::ffi::OsStr::new(&format!("--user-data-dir={}", root.display()))
        );
        assert_eq!(
            args[1],
            std::ffi::OsStr::new(&format!("--profile-directory={profile}"))
        );
    }
    for invalid in ["", "Profile 8", "../Default", "Default --guest"] {
        assert!(profile_command(exe, &root, invalid).is_err());
    }
}

#[tauri::command]
pub fn open_chrome(profile: String) -> R<()> {
    browse(&profile, "https://accounts.google.com/AccountChooser")
}

fn email_ok(s: &str) -> bool {
    s.len() <= 200
        && s.is_ascii()
        && !s.contains(char::is_whitespace)
        && s.split_once('@').is_some_and(|(a, b)| {
            !a.is_empty()
                && !b.contains('@')
                && !b.starts_with('.')
                && !b.ends_with('.')
                && b.split('.').count() >= 2
                && b.split('.').all(|part| !part.is_empty())
        })
}

fn signed_email(text: &str) -> Option<String> {
    text.split_whitespace()
        .map(|s| {
            s.trim_matches(|c: char| !c.is_ascii_alphanumeric() && !"._+-@".contains(c))
                .trim_matches('.')
        })
        .find(|s| email_ok(s))
        .map(str::to_ascii_lowercase)
}

pub(crate) async fn command(exe: &Path, args: &[&str]) -> R<std::process::Output> {
    let mut cmd = tokio::process::Command::new(exe);
    cmd.args(args)
        .current_dir(folder("USERPROFILE")?)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    let child = cmd.spawn().map_err(|_| "Không chạy được agy")?;
    let _probe = child.id().map(desktop::ProbeGuard::register);
    tokio::time::timeout(Duration::from_secs(15), child.wait_with_output())
        .await
        .map_err(|_| "Hết thời gian chờ agy")?
        .map_err(|_| "Không chạy được agy".into())
}

pub(super) async fn status(exe: &Path) -> R<String> {
    let out = command(exe, &["login", "--status"]).await?;
    if out.status.code() == Some(1) {
        return Ok(String::new());
    }
    if !out.status.success() {
        return Err("Không xác định được phiên Google".into());
    }
    signed_email(&format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    ))
    .ok_or("CLI không trả email. Không thể gán hạn mức.".into())
}

fn card<'a>(list: &'a mut Vec<Card>, email: &str) -> &'a mut Card {
    let i = list
        .iter()
        .position(|x| x.email.eq_ignore_ascii_case(email))
        .unwrap_or_else(|| {
            list.push(Card {
                email: email.into(),
                ..Default::default()
            });
            list.len() - 1
        });
    &mut list[i]
}

fn set_manual_plan(book: &mut Book, email: &str, choice: Option<&str>) -> R<()> {
    let target = book
        .list
        .iter_mut()
        .find(|c| c.email.eq_ignore_ascii_case(email))
        .ok_or("Tài khoản không còn tồn tại.")?;
    let choice = choice
        .ok_or("Gói đăng ký không hợp lệ.")?
        .to_ascii_lowercase();
    if !matches!(choice.as_str(), "" | "free" | "pro" | "ultra") {
        return Err("Gói đăng ký không hợp lệ.".into());
    }
    target.plan_locked = !choice.is_empty();
    target.manual_plan = google_plan::normalize(&choice).unwrap_or_default().into();
    target.plan = choice;
    target.anchor = None;
    if !target.plan_locked {
        target.plan = known_plan(target).unwrap_or_default().to_ascii_lowercase();
        if google_plan::normalize(&target.plan_tier).is_none() {
            google_plan::infer(target, None);
        }
    }
    Ok(())
}

fn update_quota(
    list: &mut Vec<Card>,
    before: &str,
    after: &str,
    rows: Vec<Value>,
    cost: Option<f64>,
) -> R<()> {
    if before.is_empty() || before != after {
        return Err("Tài khoản vừa thay đổi. Đã bỏ kết quả để tránh gán nhầm.".into());
    }
    if rows.is_empty() {
        return Err("Không có hạn mức dạng phần trăm trong phản hồi CLI.".into());
    }
    let verified = rows
        .iter()
        .find_map(|row| google_plan::normalize(row["verified_tier"].as_str()?));
    for other in list
        .iter_mut()
        .filter(|c| !c.email.eq_ignore_ascii_case(before))
    {
        other.anchor = None
    }
    let x = card(list, before);
    if x.at > 0
        && unix_secs().saturating_sub(x.at) >= 60
        && !x.rows.is_empty()
        && x.rows
            .iter()
            .zip(&rows)
            .any(|(a, b)| a["fraction"] != b["fraction"] || a["time"] != b["time"])
    {
        x.previous = Some((x.at, x.rows.clone()));
    }
    x.at = unix_secs();
    x.rows = rows;
    if let Some(tier) = verified {
        x.plan_tier = tier.into();
        x.plan_checked_at = x.at;
        if !x.plan_locked {
            x.plan = tier.to_ascii_lowercase();
        }
    }
    if !x.plan_locked && google_plan::normalize(&x.plan_tier).is_none() {
        google_plan::infer(x, cost);
        if let Some(tier) = x
            .rows
            .iter()
            .find_map(|r| google_plan::normalize(r["subscription"].as_str()?))
        {
            x.detected_plan = tier.into();
            x.plan = tier.to_ascii_lowercase();
            x.plan_checked_at = x.at;
        }
    }
    Ok(())
}

async fn refresh_usage(list: &mut Vec<Card>, exe: &Path, home: &Path, email: &str) -> R<()> {
    let rows = tools::quota(exe, home).await?;
    let needs_estimate = !rows.iter().any(|r| r["subscription"].is_string())
        && !list.iter().any(|c| {
            c.email.eq_ignore_ascii_case(email) && (c.plan_locked || !c.plan_tier.is_empty())
        });
    let cost = if needs_estimate {
        let home = home.to_owned();
        Some(
            tokio::task::spawn_blocking(move || google_plan::estimate_local_gemini_cost(&home))
                .await
                .map_err(|_| "Không đọc được bộ đếm token.")?,
        )
    } else {
        None
    };
    let after = status(exe).await?;
    update_quota(list, email, &after, rows, cost)
}

fn decode_agy_cred_json(blob: &[u8]) -> Option<String> {
    use base64::Engine;
    let raw = std::str::from_utf8(blob).ok()?.trim();
    let json_text = if let Some(encoded) = raw.strip_prefix("go-keyring-base64:") {
        let decoded = base64::engine::general_purpose::STANDARD
            .decode(encoded.trim())
            .ok()?;
        String::from_utf8(decoded).ok()?
    } else {
        raw.to_owned()
    };
    let parsed: Value = serde_json::from_str(&json_text).ok()?;
    parsed.is_object().then_some(json_text)
}

fn cred_matches_email(json_str: &str, email: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(json_str) else {
        return false;
    };
    if let Some(jwt_mail) = v["id_token"].as_str().and_then(accounts::jwt_email) {
        return jwt_mail.eq_ignore_ascii_case(email);
    }
    if let Some(meta_mail) = v["id_token_email"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return meta_mail.eq_ignore_ascii_case(email);
    }
    true
}

fn verify_isolated_log_email(profile_dir: &Path, expected_email: &str) -> bool {
    use std::io::Read;
    let mut bytes = Vec::new();
    let mut found = false;
    let direct = profile_dir.join("cli.log");
    if let Ok(f) = fs::File::open(&direct) {
        let _ = f.take(256 * 1024).read_to_end(&mut bytes);
        if !bytes.trim_ascii().is_empty() {
            found = true;
        }
    }
    if !found {
        bytes.clear();
        if let Ok(entries) = fs::read_dir(profile_dir.join("log")) {
            let newest = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|s| s.starts_with("cli-") && s.ends_with(".log"))
                })
                .max();
            if let Some(path) = newest {
                if let Ok(f) = fs::File::open(path) {
                    let _ = f.take(256 * 1024).read_to_end(&mut bytes);
                }
            }
        }
    }
    let text = String::from_utf8_lossy(&bytes);
    for line in text.lines().rev() {
        if let Some((_, tail)) = line.split_once("applyAuthResult: email=") {
            if let Some(actual) = signed_email(tail) {
                return actual.eq_ignore_ascii_case(expected_email);
            }
        }
    }
    true
}

async fn refresh_inactive_card(
    exe: &Path,
    dir: &Path,
    email: &str,
    snap: &AgySnapshot,
) -> R<Vec<Value>> {
    let (cred, unified) = if let Some(c) = snap
        .creds
        .iter()
        .find(|c| c.target == "gemini:antigravity-unified")
    {
        (c, true)
    } else if let Some(c) = snap.creds.iter().find(|c| c.target == "gemini:antigravity") {
        (c, false)
    } else {
        return Err("Không tìm thấy thông tin đăng nhập đã lưu.".into());
    };
    let json_text =
        decode_agy_cred_json(&cred.blob).ok_or("Dữ liệu phiên không phải JSON hợp lệ.")?;
    if !cred_matches_email(&json_text, email) {
        return Err("Phiên đã lưu không khớp với email của thẻ.".into());
    }
    fs::create_dir_all(dir).map_err(|_| "Không tạo được thư mục tạm Orbit.")?;
    let temp = tempfile::Builder::new()
        .prefix("orbit-agy-quota-")
        .tempdir_in(dir)
        .map_err(|_| "Không tạo được thư mục tạm kiểm tra hạn mức.")?;
    let profile_dir = temp.path().join(".gemini/antigravity-cli");
    fs::create_dir_all(&profile_dir).map_err(|_| "Không tạo được hồ sơ kiểm tra tạm.")?;
    if unified {
        write_atomic_bytes(
            &profile_dir.join("antigravity-oauth-token-unified"),
            json_text.as_bytes(),
        )?;
        write_atomic_bytes(
            &profile_dir.join("antigravity-oauth-token-unified-session"),
            b"",
        )?;
    } else {
        write_atomic_bytes(
            &profile_dir.join("antigravity-oauth-token"),
            json_text.as_bytes(),
        )?;
    }
    let rows = tools::quota_isolated(exe, temp.path(), unified).await?;
    if !verify_isolated_log_email(&profile_dir, email) {
        return Err("Danh tính phiên không khớp email thẻ.".into());
    }
    Ok(rows)
}

async fn refresh_inactive_cards(
    list: &mut Vec<Card>,
    vault: &AgySessionVault,
    exe: &Path,
    dir: &Path,
    active: &str,
    skip_recent_secs: u64,
) {
    if std::env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1") {
        return;
    }
    let now = unix_secs();
    let targets: Vec<(String, AgySnapshot)> = list
        .iter()
        .filter(|c| !c.email.eq_ignore_ascii_case(active))
        .filter(|c| {
            skip_recent_secs == 0
                || c.rows.is_empty()
                || now.saturating_sub(c.at) >= skip_recent_secs
        })
        .filter_map(|c| {
            let snap = vault.entries.get(&c.email.to_ascii_lowercase())?;
            (!snap.creds.is_empty()).then(|| (c.email.clone(), snap.clone()))
        })
        .collect();
    if targets.is_empty() {
        return;
    }
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let futs = targets.into_iter().map(|(email, snap)| {
        let sem = sem.clone();
        let exe = exe.to_path_buf();
        let dir = dir.to_path_buf();
        async move {
            let Ok(_permit) = sem.acquire().await else {
                return (email, Err("cancelled".to_owned()));
            };
            let res = refresh_inactive_card(&exe, &dir, &email, &snap).await;
            (email, res)
        }
    });
    let results = futures_util::future::join_all(futs).await;
    for (email, res) in results {
        if let Ok(rows) = res {
            let _ = update_quota(list, &email, &email, rows, None);
        }
    }
}

// The status line authenticates its own email. Recheck the CLI after the
// probe as well, in case an external login changed the active account.
async fn capture_plan_tier(list: &mut [Card], exe: &Path, email: &str) {
    if !email_ok(email) {
        return;
    }
    let Some(plan) = plan_tier::detect(exe, email).await else {
        return;
    };
    if let Ok(after) = status(exe).await {
        apply_plan_tier(list, email, &after, plan);
    }
}

async fn refresh_plan_if_stale(list: &mut [Card], exe: &Path, active: &str) {
    if active.is_empty() || std::env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1") {
        return;
    }
    let stale = list
        .iter()
        .find(|c| c.email.eq_ignore_ascii_case(active))
        .is_some_and(|c| {
            !c.plan_locked
                && (google_plan::normalize(&c.plan_tier).is_none()
                    || unix_secs().saturating_sub(c.plan_checked_at) >= 1800)
        });
    if stale {
        capture_plan_tier(list, exe, active).await;
    }
}

fn apply_plan_tier(list: &mut [Card], email: &str, after: &str, tier: &str) {
    if !email_ok(email) || !email.eq_ignore_ascii_case(after) {
        return;
    }
    let Some(plan) = google_plan::normalize(tier) else {
        return;
    };
    let Some(c) = list
        .iter_mut()
        .find(|c| c.email.eq_ignore_ascii_case(email))
    else {
        return;
    };
    c.plan_tier = plan.into();
    c.plan_checked_at = unix_secs();
    if !c.plan_locked {
        c.plan = plan.to_ascii_lowercase();
    }
}

fn activate(book: &mut Book, email: &str) {
    if book.active != email {
        for c in &mut book.list {
            c.anchor = None
        }
        book.active = email.into();
    }
}

fn data_dir() -> R<PathBuf> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    fs::create_dir_all(&dir).map_err(|_| "Không tạo được thư mục Orbit")?;
    Ok(dir)
}

fn read_book(dir: &Path) -> R<Book> {
    let mut book = load_book(dir)?;
    book.expire(unix_secs());
    for c in &mut book.list {
        c.email = c.email.trim().to_ascii_lowercase();
        if c.plan.is_empty() {
            if let Some(manual) = google_plan::normalize(&c.manual_plan) {
                c.plan = manual.to_ascii_lowercase();
                c.plan_locked = true
            } else {
                c.plan = known_plan(c).unwrap_or_default().to_ascii_lowercase();
                if c.plan.is_empty() {
                    google_plan::infer(c, None)
                }
            }
        }
    }
    Ok(book)
}
fn load_book(dir: &Path) -> R<Book> {
    let db = dir.join("google.dat");
    if !db.exists() {
        let mut book = Book::default();
        for label in load::<Vec<String>>(&dir.join("accounts.dat"))?.unwrap_or_default() {
            if email_ok(&label) {
                card(&mut book.list, &label.to_ascii_lowercase());
            }
        }
        return Ok(book);
    }
    let raw = load::<Value>(&db)?.ok_or("Không đọc được kho Google")?;
    if raw.is_array() {
        let list: Vec<Card> =
            serde_json::from_value(raw).map_err(|_| "Dữ liệu tài khoản Google không hợp lệ")?;
        return Ok(Book {
            list,
            ..Default::default()
        });
    }
    serde_json::from_value(raw).map_err(|_| "Dữ liệu tài khoản Google không hợp lệ".into())
}

fn save_book(dir: &Path, book: &Book) -> R<()> {
    save(&dir.join("google.dat"), book)?;
    // Keep a separate encrypted index. Never duplicate recycled session secrets.
    let mut index = book.clone();
    index.trash.clear();
    save(&dir.join("google-index.backup"), &index)
        .map_err(|_| "Account changes saved, but the recovery index could not be updated.".into())
}

const RECOVERY_AVAILABLE: &str = "Không đọc được danh sách Google. Có bản sao mã hóa.";

fn open_index(dir: &Path, repair: bool) -> R<Book> {
    match read_book(dir) {
        Ok(book) => Ok(book),
        Err(error) => {
            let Some(mut backup) = load::<Book>(&dir.join("google-index.backup"))
                .ok()
                .flatten()
            else {
                return Err(error);
            };
            let path = dir.join("google.dat");
            if !path.is_file() {
                return Err(error);
            }
            if !repair {
                return Err(RECOVERY_AVAILABLE.into());
            }
            let original = fs::read(&path).map_err(|_| error)?;
            let mut file = tempfile::Builder::new()
                .prefix("google-damaged-")
                .suffix(".dat")
                .tempfile_in(dir)
                .map_err(|_| "Cannot preserve the original index.")?;
            file.write_all(&original)
                .and_then(|_| file.as_file().sync_all())
                .map_err(|_| "Cannot preserve the original index.")?;
            file.keep()
                .map_err(|_| "Cannot preserve the original index.")?;
            backup.trash.clear();
            save(&path, &backup)?;
            read_book(dir)
        }
    }
}

fn order_book(book: &mut Book) {
    let active = book.active.clone();
    book.list.sort_by_key(|x| x.email != active);
}

fn guard() -> R<fs::File> {
    let dir = data_dir()?;
    let file = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("google.lock"))
        .map_err(|_| "Không mở được kho Google")?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(|_| GOOGLE_BUSY.to_string())?;
    Ok(file)
}

const GOOGLE_BUSY: &str = "Đang xử lý tài khoản. Hãy đợi thao tác trước hoàn tất.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgySwitch {
    Manual,
    Automatic,
    AutomaticHot,
}

impl AgySwitch {
    fn for_op(op: &str, hot: bool) -> Option<Self> {
        match op {
            "quick_switch" => Some(Self::Manual),
            "auto_switch" | "background_switch" if hot => Some(Self::AutomaticHot),
            "auto_switch" | "background_switch" => Some(Self::Automatic),
            _ => None,
        }
    }
}

#[test]
fn manual_switch_never_inherits_automatic_process_controls() {
    for hot in [false, true] {
        assert_eq!(
            AgySwitch::for_op("quick_switch", hot),
            Some(AgySwitch::Manual)
        );
        assert_eq!(AgySwitch::for_op("refresh_auto", hot), None);
        for op in ["auto_switch", "background_switch"] {
            assert_eq!(
                AgySwitch::for_op(op, hot),
                Some(if hot {
                    AgySwitch::AutomaticHot
                } else {
                    AgySwitch::Automatic
                })
            );
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum RollbackOutcome {
    Verified,
    CliOnlyVerified,
    Unverified,
    Failed,
}

#[derive(Debug, PartialEq, Eq)]
enum SwitchVerify {
    Matched(String),
    Empty,
    Mismatch(String),
    CliError(String),
}

async fn verify_switched_status(exe: &Path, expected_email: &str) -> SwitchVerify {
    let mut last = SwitchVerify::Empty;
    for attempt in 0..3 {
        match status(exe).await {
            Ok(cur) if cur.eq_ignore_ascii_case(expected_email) => {
                return SwitchVerify::Matched(cur);
            }
            Ok(cur) if cur.is_empty() => last = SwitchVerify::Empty,
            Ok(cur) => last = SwitchVerify::Mismatch(cur),
            Err(err) => last = SwitchVerify::CliError(err),
        }
        if attempt < 2 {
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }
    last
}

fn format_rollback_message(outcome: &RollbackOutcome) -> String {
    match outcome {
        RollbackOutcome::Verified => "Đã khôi phục phiên cũ và xác minh qua CLI.".into(),
        RollbackOutcome::CliOnlyVerified => {
            "Đã khôi phục và xác minh phiên CLI cũ, nhưng chưa xác minh lại dịch vụ nền Desktop."
                .into()
        }
        RollbackOutcome::Unverified => {
            "Chưa xác minh được trạng thái tài khoản sau khi khôi phục. Hãy kiểm tra lại đăng nhập trước khi tiếp tục.".into()
        }
        RollbackOutcome::Failed => {
            "Khôi phục phiên cũ thất bại. Hãy đóng Antigravity và đăng nhập lại qua Chrome.".into()
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
enum ServerRestartOutcome {
    Restarted,
    NotRunning,
    SkippedManualOpen,
    FailedOrUnknown,
}

fn classify_server_status_output(exit_code: Option<i32>, text: &str, idle: bool) -> bool {
    let low = text.trim().trim_end_matches('.').to_ascii_lowercase();
    exit_code == Some(1)
        && (matches!(
            low.as_str(),
            "server is not running"
                | "server not running"
                | "server stopped"
                | "server is stopped"
                | "server is inactive"
                | "server not started"
                | "no server running"
                | "server is not started"
        ) || (idle && low.is_empty()))
}

async fn rollback_agy_snapshot(
    home: &Path,
    exe: &Path,
    prev_snap: Option<&AgySnapshot>,
    prev_email: &str,
    mode: Option<AgySwitch>,
) -> String {
    let outcome = match prev_snap {
        Some(ps) => {
            if restore_live_snapshot(home, ps).is_err() {
                RollbackOutcome::Failed
            } else {
                let reload_state =
                    restart_agy_server_best_effort(exe, mode.unwrap_or(AgySwitch::Manual)).await;
                let desktop_confirmed = desktop::agy_idle();
                let reload_ok = matches!(
                    reload_state,
                    ServerRestartOutcome::Restarted | ServerRestartOutcome::NotRunning
                );
                match status(exe).await {
                    Ok(cur) if !prev_email.is_empty() && cur.eq_ignore_ascii_case(prev_email) => {
                        if reload_ok && desktop_confirmed {
                            RollbackOutcome::Verified
                        } else {
                            RollbackOutcome::CliOnlyVerified
                        }
                    }
                    _ => RollbackOutcome::Unverified,
                }
            }
        }
        None => {
            clear_local_slot(home);
            let reload_state =
                restart_agy_server_best_effort(exe, mode.unwrap_or(AgySwitch::Manual)).await;
            let reload_ok = matches!(
                reload_state,
                ServerRestartOutcome::Restarted | ServerRestartOutcome::NotRunning
            );
            match status(exe).await {
                Ok(cur) if cur.is_empty() && reload_ok && desktop::agy_idle() => {
                    RollbackOutcome::Verified
                }
                Ok(cur) if cur.is_empty() => RollbackOutcome::CliOnlyVerified,
                _ => RollbackOutcome::Unverified,
            }
        }
    };
    format_rollback_message(&outcome)
}

#[test]
fn rollback_message_distinguishes_all_outcomes() {
    assert!(format_rollback_message(&RollbackOutcome::Verified).contains("xác minh qua CLI"));
    assert!(format_rollback_message(&RollbackOutcome::CliOnlyVerified)
        .contains("chưa xác minh lại dịch vụ nền Desktop"));
    assert!(format_rollback_message(&RollbackOutcome::Unverified).contains("Chưa xác minh"));
    assert!(format_rollback_message(&RollbackOutcome::Failed).contains("thất bại"));

    // BUG-04: non-zero server status is NotRunning only when output confirms stopped
    assert!(classify_server_status_output(
        Some(1),
        "Server is not running",
        false
    ));
    assert!(!classify_server_status_output(
        Some(1),
        "permission denied",
        true
    ));
    for msg in [
        "Network offline",
        "Could not tell if the server stopped",
        "offline",
        "Server stopped unexpectedly",
    ] {
        assert!(!classify_server_status_output(Some(1), msg, true));
    }
    assert!(!classify_server_status_output(
        Some(2),
        "server not running",
        true
    ));
    assert!(!classify_server_status_output(Some(2), "", true));
    assert!(classify_server_status_output(Some(1), "", true));
    assert!(!classify_server_status_output(Some(1), "", false));
}

async fn restart_agy_server_best_effort(exe: &Path, _mode: AgySwitch) -> ServerRestartOutcome {
    // A manual change must not restart a server that may be handling a task.
    if !desktop::agy_idle() {
        return ServerRestartOutcome::SkippedManualOpen;
    }
    let mut check = tokio::process::Command::new(exe);
    check
        .args(["server", "status"])
        .stdin(Stdio::null())
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    let Ok(Ok(out)) = tokio::time::timeout(Duration::from_secs(4), check.output()).await else {
        return ServerRestartOutcome::FailedOrUnknown;
    };
    if !out.status.success() {
        let text = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        return if classify_server_status_output(out.status.code(), &text, desktop::agy_idle()) {
            ServerRestartOutcome::NotRunning
        } else {
            ServerRestartOutcome::FailedOrUnknown
        };
    }
    if !desktop::agy_idle() {
        return ServerRestartOutcome::SkippedManualOpen;
    }
    let mut restart = tokio::process::Command::new(exe);
    restart
        .args(["server", "restart"])
        .stdin(Stdio::null())
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    if tokio::time::timeout(Duration::from_secs(5), restart.output())
        .await
        .is_ok_and(|r| r.is_ok_and(|o| o.status.success()))
    {
        ServerRestartOutcome::Restarted
    } else {
        ServerRestartOutcome::FailedOrUnknown
    }
}

fn switch_target<'a>(vault: &'a AgySessionVault, email: &str) -> R<&'a AgySnapshot> {
    if !email_ok(email) {
        return Err("Email không hợp lệ.".into());
    }
    let target_snap = vault
        .entries
        .get(email)
        .filter(|snap| snapshot_has_data(snap))
        .ok_or(
            "Tài khoản này chưa lưu phiên. Hãy bấm Chuyển để đăng nhập tự động qua Chrome lần đầu."
                .to_string(),
        )?;
    Ok(target_snap)
}

#[tauri::command]
pub async fn google_accounts(
    expected: Option<String>,
    op: String,
    email: String,
    profile: String,
    subscription: Option<String>,
    hot_switch: Option<bool>,
) -> R<Value> {
    let mode = AgySwitch::for_op(&op, hot_switch.unwrap_or(false));
    if mode.is_some() {
        switch_target(
            &read_agy_vault(&data_dir()?)?,
            &email.trim().to_ascii_lowercase(),
        )?;
        cli_install::ensure(None).await?;
    }
    let _lock = mode.map(|_| desktop::lock_change()).transpose()?;
    let reloader = match mode {
        Some(AgySwitch::AutomaticHot) => {
            if !expected.as_deref().is_some_and(email_ok) {
                return Err("Trạng thái đăng nhập đã thay đổi. Hãy tải lại.".into());
            }
            let snapshot = desktop::inspect_agy_hot_reload(&folder("USERPROFILE")?).await?;
            if snapshot.is_some() {
                tokio::time::sleep(Duration::from_millis(400)).await;
            }
            snapshot
        }
        Some(AgySwitch::Automatic) if op == "background_switch" => {
            if !expected.as_ref().is_some_and(|e| email_ok(e)) || !desktop::agy_idle() {
                return Err("Đã hoãn chuyển nền vì Antigravity hoặc CLI đang chạy.".into());
            }
            None
        }
        Some(AgySwitch::Automatic) => {
            desktop::check("agy").await?;
            tokio::time::sleep(Duration::from_millis(400)).await;
            desktop::check("agy").await?;
            None
        }
        Some(AgySwitch::Manual) | None => None,
    };
    accounts_action(
        op,
        email,
        profile,
        subscription,
        expected,
        mode,
        SwitchCheck::Regular(reloader),
    )
    .await
}

// Stop attempts originate exclusively from the verified Desktop hook.
enum SwitchCheck {
    Regular(Option<desktop::AgyHotReload>),
    Stop(Box<resume::Attempt>),
}

fn switch_cooling_down(history: &[Value], now: u64, native_stop: bool) -> bool {
    history.iter().any(|event| {
        let age = now.saturating_sub(event["at"].as_u64().unwrap_or_default());
        match event["event"].as_str() {
            // A confirmed Stop is also guarded by its turn and execution number.
            Some("switch") if native_stop => age < 10,
            Some("switch" | "pending" | "failed" | "expired") => age < 60,
            Some("unverified" | "login") if native_stop => age < 60,
            _ => false,
        }
    })
}

#[test]
fn native_stop_and_idle_poll_use_consistent_cooldowns() {
    let history = [json!({"event":"switch", "at":100})];
    assert!(switch_cooling_down(&history, 109, true));
    assert!(!switch_cooling_down(&history, 110, true));
    assert!(switch_cooling_down(&history, 110, false));
    assert!(!switch_cooling_down(&history, 160, false));
    for event in ["pending", "failed", "expired", "unverified", "login"] {
        let history = [json!({"event":event, "at":100})];
        assert!(switch_cooling_down(&history, 159, true));
        assert!(!switch_cooling_down(&history, 160, true));
    }
}

async fn accounts_action(
    op: String,
    email: String,
    profile: String,
    subscription: Option<String>,
    expected: Option<String>,
    mode: Option<AgySwitch>,
    check: SwitchCheck,
) -> R<Value> {
    let _guard = if matches!(check, SwitchCheck::Stop(_)) {
        // A scheduled quota read can already own google.lock at the exact
        // moment the Desktop signals exhaustion. Give that read time to end.
        tokio::time::timeout(Duration::from_secs(12), async {
            loop {
                match guard() {
                    Err(e) if e == GOOGLE_BUSY => {
                        tokio::time::sleep(Duration::from_millis(200)).await
                    }
                    result => break result,
                }
            }
        })
        .await
        .map_err(|_| GOOGLE_BUSY)??
    } else {
        guard()?
    };
    let dir = data_dir()?;
    let home = folder("USERPROFILE")?;
    let mut book = open_index(&dir, op == "repair")?;
    let email = email.trim().to_ascii_lowercase();
    if !email.is_empty()
        && (mode.is_some() || matches!(op.as_str(), "remove" | "group"))
        && book
            .list
            .iter()
            .filter(|c| c.email.trim().eq_ignore_ascii_case(&email))
            .count()
            > 1
    {
        return Err("Tài khoản bị trùng lặp. Hãy kiểm tra danh sách trước khi thay đổi.".into());
    }
    let mut notice = String::new();
    let executable = cli();
    let desktop_found = desktop_login::executable().is_some();
    let cli_found = executable.is_ok();
    let live = match executable {
        Ok(p) => match status(&p).await {
            Ok(active) => Some(active),
            Err(e) => {
                notice = e;
                None
            }
        },
        Err(_) => None,
    };
    if let Some(active) = &live {
        activate(&mut book, active);
        if !active.is_empty() {
            card(&mut book.list, active);
            if matches!(op.as_str(), "read" | "refresh" | "refresh_auto") {
                auto_capture_live(&dir, &home, active)?;
            }
        }
    }
    let mut active = live.clone().unwrap_or_default();
    let email = match &check {
        SwitchCheck::Regular(_) => email,
        SwitchCheck::Stop(attempt) => {
            if mode != Some(AgySwitch::AutomaticHot) || active.is_empty() {
                return Err(accounts::AGY_TASKS_UNKNOWN.into());
            }
            attempt.choose(&mut book, &active, &dir, &home).await?
        }
    };
    match (op.as_str(), mode) {
        ("read" | "repair", _) => {}
        ("overview", _) => {
            // A dashboard query may update quota readings, never capture or replace a session.
            if let Ok(exe) = cli() {
                if !active.is_empty() {
                    if let Err(reason) = refresh_usage(&mut book.list, &exe, &home, &active).await {
                        notice = reason;
                    } else {
                        refresh_plan_if_stale(&mut book.list, &exe, &active).await;
                    }
                }
                if let Ok(vault) = read_agy_vault(&dir) {
                    refresh_inactive_cards(&mut book.list, &vault, &exe, &dir, &active, 60).await;
                }
            }
        }
        ("group", _) => {
            let group = profile.trim();
            if group.chars().count() > 32 || group.chars().any(char::is_control) {
                return Err("Tên nhóm không hợp lệ.".into());
            }
            book.list
                .iter_mut()
                .find(|c| c.email.eq_ignore_ascii_case(&email))
                .ok_or("Không tìm thấy tài khoản.")?
                .group = group.into();
        }
        ("restore", _) => {
            if book
                .list
                .iter()
                .any(|c| c.email.eq_ignore_ascii_case(&email))
            {
                return Err("Tài khoản đã tồn tại. Khôi phục sẽ ghi đè bản hiện có.".into());
            }
            let trash_key = book
                .trash
                .keys()
                .find(|k| k.eq_ignore_ascii_case(&email))
                .cloned()
                .ok_or("Bản sao lưu đã hết hạn.")?;
            let (_, saved, snap) = book
                .trash
                .remove(&trash_key)
                .ok_or("Bản sao lưu đã hết hạn.")?;
            if let Some(snap) = snap {
                let mut vault = read_agy_vault(&dir)?;
                vault.entries.entry(email.clone()).or_insert(snap);
                save_agy_vault(&dir, &vault)?;
            }
            book.list.push(saved);
            book.record("restore", &email);
        }
        ("set_plan", _) => {
            set_manual_plan(
                &mut book,
                &email,
                subscription.as_deref().or(Some(&profile)),
            )?;
        }
        ("link", _) => {
            if !email_ok(&email) {
                return Err("Nhập email Google hợp lệ".into());
            }
            check_profile(&profile)?;
            card(&mut book.list, &email).profile = profile;
        }
        ("capture", _) => {
            if active.is_empty() {
                return Err("Chưa có tài khoản agy nào đang đăng nhập để lưu phiên.".into());
            }
            let Some(snap) = capture_live_snapshot(&home) else {
                return Err(
                    "Không tìm thấy phiên agy trong Windows Credential Manager hoặc tệp phiên thống nhất."
                        .into(),
                );
            };
            let mut vault = read_agy_vault(&dir)?;
            vault.entries.insert(active.clone(), snap);
            save_agy_vault(&dir, &vault)?;
        }
        (_, Some(mode)) => {
            if live.is_none() || expected.as_ref().is_some_and(|value| value != &active) {
                return Err("Trạng thái đăng nhập đã thay đổi. Hãy tải lại.".into());
            }
            if !email_ok(&email) {
                return Err("Email không hợp lệ.".into());
            }
            let exe = cli()?;
            let mut vault = read_agy_vault(&dir)?;
            if !book
                .list
                .iter()
                .any(|c| c.email.eq_ignore_ascii_case(&email))
            {
                return Err("Không tìm thấy tài khoản.".into());
            }
            let target_snap = switch_target(&vault, &email)?.clone();
            if op == "background_switch" || mode == AgySwitch::AutomaticHot {
                let source = book
                    .list
                    .iter()
                    .find(|c| c.email.eq_ignore_ascii_case(&active))
                    .ok_or("Không tìm thấy tài khoản.")?;
                let target = book
                    .list
                    .iter()
                    .find(|c| c.email.eq_ignore_ascii_case(&email))
                    .ok_or("Không tìm thấy tài khoản.")?;
                let now = unix_secs();
                if active == email
                    || source.group != target.group
                    || source.rows.is_empty()
                    || target.rows.is_empty()
                    || !(source.at <= now
                        && now - source.at <= 60
                        && target.at <= now
                        && now - target.at <= 3600)
                    || switch_cooling_down(
                        &book.history,
                        now,
                        matches!(check, SwitchCheck::Stop(_)),
                    )
                {
                    return Err("Trạng thái đăng nhập đã thay đổi. Hãy tải lại.".into());
                }
                if mode == AgySwitch::Automatic && !desktop::agy_idle() {
                    return Err("Đã hoãn chuyển nền vì Antigravity hoặc CLI đang chạy.".into());
                }
            } else if mode == AgySwitch::Automatic && !desktop::agy_idle() {
                return Err(desktop::DEFERRED.into());
            }
            // Re-read the task flags after the CLI status probe. A new task or
            // a restarted hub invalidates the earlier decision to switch.
            let cli_only = match &check {
                SwitchCheck::Stop(attempt) => {
                    attempt.claim(&home, &dir, &email).await?;
                    true
                }
                SwitchCheck::Regular(reloader) if mode == AgySwitch::AutomaticHot => {
                    if desktop::inspect_agy_hot_reload(&home).await? != *reloader {
                        return Err(accounts::AGY_TASKS_UNKNOWN.into());
                    }
                    reloader.is_some()
                }
                _ => false,
            };
            // Save the outgoing account before changing the credential slot.
            let prev_snap = capture_live_snapshot(&home);
            if !active.is_empty() {
                let ps = prev_snap.as_ref().ok_or("Không lưu được phiên hiện tại.")?;
                vault.entries.insert(active.clone(), ps.clone());
                save_agy_vault(&dir, &vault)?;
            }
            book.record("pending", &email);
            save_book(&dir, &book)?;
            if let Err(error) = restore_live_snapshot(&home, &target_snap) {
                book.history[0]["event"] = json!("failed");
                if let Some(previous) = &prev_snap {
                    restore_live_snapshot(&home, previous)?;
                } else {
                    clear_local_slot(&home);
                }
                save_book(&dir, &book)?;
                return Err(error);
            }
            let reloaded = !cli_only
                && matches!(
                    restart_agy_server_best_effort(&exe, mode).await,
                    ServerRestartOutcome::Restarted | ServerRestartOutcome::NotRunning
                );
            if mode != AgySwitch::Manual && !cli_only && !reloaded {
                let rollback_msg =
                    rollback_agy_snapshot(&home, &exe, prev_snap.as_ref(), &active, Some(mode))
                        .await;
                book.history[0]["event"] = json!("failed");
                save_book(&dir, &book)?;
                return Err(format!(
                    "Không xác minh được dịch vụ Antigravity khởi động lại sau khi đổi tài khoản. {rollback_msg}"
                ));
            }
            let verified = match verify_switched_status(&exe, &email).await {
                SwitchVerify::Matched(cur) => cur,
                SwitchVerify::CliError(err) => {
                    let rollback_msg =
                        rollback_agy_snapshot(&home, &exe, prev_snap.as_ref(), &active, Some(mode))
                            .await;
                    book.history[0]["event"] = json!("unverified");
                    save_book(&dir, &book)?;
                    return Err(format!(
                        "Không xác minh được phiên qua CLI sau khi chuyển ({err}). {rollback_msg}"
                    ));
                }
                SwitchVerify::Mismatch(_) => {
                    let rollback_msg =
                        rollback_agy_snapshot(&home, &exe, prev_snap.as_ref(), &active, Some(mode))
                            .await;
                    book.history[0]["event"] = json!("unverified");
                    save_book(&dir, &book)?;
                    return Err(format!(
                        "Dịch vụ Antigravity chưa đồng bộ sang tài khoản mới. {rollback_msg}"
                    ));
                }
                SwitchVerify::Empty => {
                    let rollback_msg =
                        rollback_agy_snapshot(&home, &exe, prev_snap.as_ref(), &active, Some(mode))
                            .await;
                    book.history[0]["event"] = json!("expired");
                    save_book(&dir, &book)?;
                    return Err(format!(
                        "Phiên đã lưu của tài khoản này đã hết hạn hoặc bị đăng xuất trên CLI. {rollback_msg}"
                    ));
                }
            };
            active = verified.clone();
            book.history[0]["event"] = json!("switch");
            if mode == AgySwitch::AutomaticHot && cli_only {
                if let Some(source) = live
                    .as_deref()
                    .filter(|s| resume::welcome_active_for(s, &verified))
                {
                    book.history[0]["auto_hot"] = json!(true);
                    book.history[0]["welcome_from"] = json!(source);
                }
            }
            activate(&mut book, &verified);
            card(&mut book.list, &verified);
            let quota = refresh_usage(&mut book.list, &exe, &home, &verified).await;
            if matches!(check, SwitchCheck::Regular(_))
                && (quota.is_err()
                    || !card(&mut book.list, &verified).rows.iter().any(|r| {
                        r["verified_tier"]
                            .as_str()
                            .and_then(google_plan::normalize)
                            .is_some()
                    }))
            {
                capture_plan_tier(&mut book.list, &exe, &verified).await;
            }
            if let SwitchCheck::Stop(attempt) = &check {
                save_book(&dir, &book)?;
                quota?;
                let dismissed = attempt.confirm(&home, &dir, &book, &verified).await?;
                book.history[0]["welcome_dismissals"] = json!(dismissed);
                save_book(&dir, &book)?;
                resume::sync_policy_account(&verified);
                return Ok(Value::Null);
            }
            if quota.is_err() {
                notice = format!(
                    "Đã chuyển sang {verified} (giữ nguyên phiên cũ). Chưa đọc được hạn mức mới."
                );
            } else if (mode == AgySwitch::Manual || cli_only) && !reloaded {
                notice = format!(
                    "Đã chuyển phiên CLI sang {verified}. Cửa sổ Antigravity đang mở được giữ nguyên — hãy kiểm tra tài khoản trong ứng dụng trước khi tiếp tục."
                );
            }
            // The welcome screen can block Desktop even when quota refresh
            // fails. In that case independently recheck the target identity.
            if mode == AgySwitch::AutomaticHot && cli_only {
                resume::sync_policy_account(&verified);
                if let (SwitchCheck::Regular(Some(owner)), Some(source)) = (&check, &live) {
                    if resume::welcome_active_for(source, &verified)
                        && quota.is_err()
                        && !status(&exe).await.is_ok_and(|email| email == verified)
                    {
                        notice = welcome::REVIEW.into();
                    } else {
                        match welcome::after_switch(&dir, owner, source, &verified, None).await {
                            Ok(count) => book.history[0]["welcome_dismissals"] = json!(count),
                            Err(e) => notice = e,
                        }
                    }
                }
            }
        }
        ("remove", _) => {
            if email.eq_ignore_ascii_case(&active) || email.eq_ignore_ascii_case(&book.active) {
                return Err("Không thể gỡ tài khoản CLI hiện tại".into());
            }
            if book.trash.keys().any(|k| k.eq_ignore_ascii_case(&email)) {
                return Err("Một bản sao trước đó vẫn còn trong thùng rác.".into());
            }
            let mut vault = read_agy_vault(&dir)?;
            let index = book
                .list
                .iter()
                .position(|x| x.email.eq_ignore_ascii_case(&email))
                .ok_or("Không tìm thấy tài khoản.")?;
            let removed = book.list.remove(index);
            book.trash.insert(
                email.clone(),
                (unix_secs(), removed, vault.entries.remove(&email)),
            );
            book.record("remove", &email);
            save_book(&dir, &book)?;
            save_agy_vault(&dir, &vault)?;
        }
        ("refresh", _) => {
            if !email.eq_ignore_ascii_case(&active) || email.is_empty() {
                return Err(
                    "Chỉ có thể cập nhật tài khoản đang đăng nhập CLI. Hãy đọc lại trạng thái."
                        .into(),
                );
            }
            let exe = cli()?;
            if let Err(error) = refresh_usage(&mut book.list, &exe, &home, &active).await {
                save_book(&dir, &book)?;
                return Err(error);
            }
            refresh_plan_if_stale(&mut book.list, &exe, &active).await;
            if let Ok(vault) = read_agy_vault(&dir) {
                refresh_inactive_cards(&mut book.list, &vault, &exe, &dir, &active, 0).await;
            }
        }
        ("refresh_auto", _) => {
            if !email.eq_ignore_ascii_case(&active) || email.is_empty() {
                return Err(
                    "Chỉ có thể cập nhật tài khoản đang đăng nhập CLI. Hãy đọc lại trạng thái."
                        .into(),
                );
            }
            let exe = cli()?;
            if let Err(error) = refresh_usage(&mut book.list, &exe, &home, &active).await {
                save_book(&dir, &book)?;
                return Err(error);
            }
            refresh_plan_if_stale(&mut book.list, &exe, &active).await;
            if let Ok(vault) = read_agy_vault(&dir) {
                refresh_inactive_cards(&mut book.list, &vault, &exe, &dir, &active, 240).await;
            }
        }
        ("refresh_all", _) => {
            let exe = cli()?;
            if !active.is_empty() {
                if let Err(reason) = refresh_usage(&mut book.list, &exe, &home, &active).await {
                    notice = reason;
                } else {
                    refresh_plan_if_stale(&mut book.list, &exe, &active).await;
                }
            }
            if let Ok(vault) = read_agy_vault(&dir) {
                refresh_inactive_cards(&mut book.list, &vault, &exe, &dir, &active, 0).await;
            }
        }
        _ => return Err("Thao tác không hợp lệ".into()),
    }
    order_book(&mut book);
    save_book(&dir, &book)?;
    let vault = read_agy_vault(&dir)?;
    Ok(json!({
        "list": enriched_list(&book, &vault),
        "history": book.history,
        "trash": book.trash.iter().map(|(email,(at,_,_))| json!({"email":email,"until":at+7*86400})).collect::<Vec<_>>(),
        "active": active,
        "notice": notice,
        "cli_found": cli_found,
        "desktop_found": desktop_found,
        "desktop_hint": if desktop_found && active.is_empty() { desktop_login::hint() } else { None },
    }))
}

fn google_url(line: &str) -> Option<String> {
    let clean = line.replace('\x1b', " ");
    let candidate = clean
        .split_whitespace()
        .map(|s| {
            s.trim_start_matches(|c: char| matches!(c, '[' | ';' | 'm' | ']' | '0'..='9'))
                .trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ','))
        })
        .find(|s| s.starts_with("https://accounts.google.com/"))?;
    let url = reqwest::Url::parse(candidate).ok()?;
    (url.host_str() == Some("accounts.google.com")
        && url.scheme() == "https"
        && url.port().is_none())
    .then(|| url.to_string())
}

fn output<Rd: std::io::Read>(source: Rd, profile: &str, opened: Arc<AtomicBool>) {
    let mut buffer = Vec::new();
    let mut reader = BufReader::new(source);
    loop {
        buffer.clear();
        if !matches!(reader.read_until(b'\n', &mut buffer), Ok(n) if n > 0) {
            break;
        }
        let _ = std::io::stdout().write_all(&buffer);
        if let Some(url) = google_url(&String::from_utf8_lossy(&buffer)) {
            if !opened.swap(true, Ordering::SeqCst) {
                let _ = browse(profile, &url);
            }
        }
    }
}

// agy 1.6.4 searches PATH for rundll32 to launch the default browser.
// Keep its loopback callback (unlike --no-browser), but let Orbit alone
// open the sign-in URL in the linked Chrome profile. Only this child
// gets an empty PATH. Both agy and Chrome are resolved by absolute path.
fn login_command(exe: &Path) -> Command {
    let mut cmd = Command::new(exe);
    cmd.arg("login")
        .env("PATH", "")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}

pub fn terminal(profile: &str) {
    use windows_sys::Win32::System::Console::AllocConsole;
    if check_profile(profile).is_err() || unsafe { AllocConsole() } == 0 {
        return;
    }
    let Ok(exe) = cli() else { return };
    let Ok(mut child) = login_command(&exe).spawn() else {
        return;
    };
    let opened = Arc::new(AtomicBool::new(false));
    let other = opened.clone();
    let err = child.stderr.take().unwrap();
    let out = child.stdout.take().unwrap();
    std::thread::scope(|s| {
        s.spawn(move || output(err, profile, other));
        output(out, profile, opened);
    });
    let _ = child.wait();
}

type LoginChannel = tauri::ipc::Channel<Value>;

fn report(channel: Option<&LoginChannel>, stage: &str, percent: Option<u64>) {
    if let Some(channel) = channel {
        // Closing the view must not interrupt session restoration.
        let _ = channel.send(json!({"stage": stage, "percent": percent}));
    }
}

async fn run_agy_auto_callback(
    exe: &Path,
    home: &Path,
    profile: &str,
    progress: Option<&LoginChannel>,
) -> R<()> {
    // Isolate temporary login files while retaining the CLI's official callback and session store.
    let workspace = tempfile::Builder::new()
        .prefix("orbit-login-")
        .tempdir()
        .map_err(|_| "Không tạo được thư mục tạm để đăng nhập.")?;
    let mut child = tokio::process::Command::from(login_command(exe))
        .current_dir(home)
        .env("TEMP", workspace.path())
        .env("TMP", workspace.path())
        .creation_flags(0x08000000)
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| "Không khởi chạy được agy login.")?;
    let _job = child.id().and_then(desktop::KillJob::attach_pid);
    let login_scope = desktop::begin_login();
    let gen = login_scope.gen();

    let failed = "Quá trình đăng nhập gặp lỗi.";
    let mut stdout = AsyncBufReader::new(child.stdout.take().ok_or(failed)?).lines();
    let mut stderr = AsyncBufReader::new(child.stderr.take().ok_or(failed)?).lines();
    let mut out_done = false;
    let mut err_done = false;
    let mut opened = false;
    let deadline = tokio::time::sleep(Duration::from_secs(180));
    tokio::pin!(deadline);
    loop {
        let line = tokio::select! {
            result = child.wait() => {
                return if result.is_ok_and(|exit| exit.success()) { Ok(()) } else { Err(failed.into()) };
            }
            _ = desktop::wait_login_cancelled(gen) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err("Đã hủy đăng nhập.".into());
            }
            _ = &mut deadline => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                return Err("Hết thời gian chờ xác nhận trên Chrome (180s).".into());
            }
            line = stdout.next_line(), if !out_done => {
                out_done = !matches!(line, Ok(Some(_)));
                line
            }
            line = stderr.next_line(), if !err_done => {
                err_done = !matches!(line, Ok(Some(_)));
                line
            }
        };
        if !opened {
            if let Ok(Some(line)) = line {
                if let Some(url) = google_url(&line) {
                    report(progress, "opening", None);
                    if let Err(error) = browse(profile, &url) {
                        let _ = child.kill().await;
                        return Err(error);
                    }
                    opened = true;
                    report(progress, "confirm", None);
                }
            }
        }
    }
}

#[tauri::command]
pub async fn google_login(
    profile: String,
    expected: String,
    confirmed: bool,
    progress: LoginChannel,
    include_snapshot: Option<bool>,
) -> R<Value> {
    check_profile(&profile)?;
    chrome()?;
    if !confirmed {
        return Err("Trạng thái đăng nhập đã thay đổi. Hãy tải lại.".into());
    }
    cli_install::ensure(Some(&progress)).await?;
    check_profile(&profile)?;
    let _lock = desktop::lock_change()?;
    let (email, saved) = login(profile, expected, progress).await?;
    Ok(if include_snapshot == Some(true) {
        json!({"email":email,"saved":saved})
    } else {
        json!(email)
    })
}

async fn login(profile: String, expected: String, progress: LoginChannel) -> R<(String, bool)> {
    let _guard = guard()?;
    check_profile(&profile)?;
    let progress = Some(&progress);
    let exe = cli()?;
    report(progress, "checking", None);
    let home = folder("USERPROFILE")?;
    let active = status(&exe).await?;
    if active != expected {
        return Err("Trạng thái đăng nhập đã thay đổi. Hãy tải lại.".into());
    }
    let dir = data_dir()?;
    // Verify both stores before changing the active session.
    let mut book = read_book(&dir)?;
    let mut vault = read_agy_vault(&dir)?;
    let prev_snap = capture_live_snapshot(&home);
    if !active.is_empty() {
        if let Some(ps) = &prev_snap {
            vault.entries.insert(active.clone(), ps.clone());
            save_agy_vault(&dir, &vault)?;
            clear_local_slot(&home);
        } else {
            return Err("Không lưu được phiên hiện tại.".into());
        }
    } else {
        clear_local_slot(&home);
    }

    report(progress, "link", None);
    let login_res = run_agy_auto_callback(&exe, &home, &profile, progress).await;
    report(progress, "checking", None);
    let _ = restart_agy_server_best_effort(&exe, AgySwitch::Manual).await;
    let status_res = status(&exe).await;
    let account = match &status_res {
        Ok(email) => email.clone(),
        Err(_) => String::new(),
    };

    if login_res.is_err() || account.is_empty() {
        // Roll back previous session so user NEVER loses an already signed-in account
        clear_local_slot(&home);
        if let Some(ps) = &prev_snap {
            restore_live_snapshot(&home, ps)?;
            let _ = restart_agy_server_best_effort(&exe, AgySwitch::Manual).await;
        }
        return Err(login_res.err().unwrap_or_else(|| match status_res {
            Err(err) => {
                format!("Chưa xác minh được phiên qua CLI sau đăng nhập ({err}). Đã giữ lại phiên trước đó.")
            }
            Ok(_) => "Chưa hoàn tất đăng nhập (đã giữ lại phiên trước đó).".into(),
        }));
    }

    activate(&mut book, &account);
    book.record("login", &account);
    card(&mut book.list, &account).profile = profile;
    order_book(&mut book);
    save_book(&dir, &book)?;
    let saved = auto_capture_live(&dir, &home, &account)?;
    capture_plan_tier(&mut book.list, &exe, &account).await;
    save_book(&dir, &book)?;
    Ok((account, saved))
}

#[test]
fn recovery_requires_consent_and_preserves_damaged_data() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::default();
    card(&mut book.list, "sample@example.com");
    save_book(dir.path(), &book).unwrap();
    let path = dir.path().join("google.dat");
    fs::write(&path, b"damaged").unwrap();
    assert_eq!(
        open_index(dir.path(), false).err().as_deref(),
        Some(RECOVERY_AVAILABLE)
    );
    assert_eq!(fs::read(&path).unwrap(), b"damaged");
    assert_eq!(
        open_index(dir.path(), true).unwrap().list[0].email,
        "sample@example.com"
    );
    assert!(fs::read_dir(dir.path()).unwrap().flatten().any(|e| e
        .file_name()
        .to_string_lossy()
        .starts_with("google-damaged-")
        && fs::read(e.path()).unwrap() == b"damaged"));
}

#[test]
fn recycle_history_and_expiry_are_private_and_bounded() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::default();
    let email = "removed@example.com";
    let now = unix_secs();
    let mut row = card(&mut book.list, email).clone();
    row.group = "project".into();
    book.list.clear();
    book.trash.insert(
        email.into(),
        (
            now,
            row,
            Some(AgySnapshot {
                unified_session: Some(b"private-test-data".to_vec()),
                ..Default::default()
            }),
        ),
    );
    for _ in 0..55 {
        book.record("remove", email);
    }
    save_book(dir.path(), &book).unwrap();
    let raw = fs::read(dir.path().join("google.dat")).unwrap();
    assert!(!raw.windows(email.len()).any(|w| w == email.as_bytes()));
    let mut loaded = read_book(dir.path()).unwrap();
    assert_eq!(loaded.history.len(), 50);
    assert_eq!(loaded.trash[email].1.group, "project");
    assert_eq!(
        loaded.trash[email]
            .2
            .as_ref()
            .unwrap()
            .unified_session
            .as_deref(),
        Some(b"private-test-data".as_slice())
    );
    loaded.expire(now + 7 * 86400);
    assert!(loaded.trash.is_empty());
}

#[test]
fn verified_usage_is_bound_to_the_account_and_survives_failed_refresh() {
    let mut list = Vec::new();
    let email = "test@example.com";
    let rows = tools::buckets(&json!({
        "paidTier": {"name":"Google AI Ultra"}, "currentTier":"Free",
        "groups":[{"buckets":[{"remaining_fraction":0.37}]}]
    }));
    update_quota(&mut list, email, email, rows, None).unwrap();
    assert_eq!(known_plan(&list[0]), Some("Ultra"));
    let bad = tools::buckets(&json!({"groups":[{"buckets":[{"remaining_fraction":-1}]}]}));
    assert!(update_quota(&mut list, email, email, bad, None).is_err());
    assert_eq!(list[0].rows[0]["left"], 37.0);
    let rows = tools::buckets(
        &json!({"plan_tier":"Pro","groups":[{"buckets":[{"remaining_fraction":1}]}]}),
    );
    assert!(update_quota(&mut list, email, "other@example.com", rows.clone(), None).is_err());
    assert_eq!(known_plan(&list[0]), Some("Ultra"));
    update_quota(&mut list, email, email, rows, None).unwrap();
    assert_eq!(known_plan(&list[0]), Some("Pro"));
}

#[test]
#[ignore = "Live read-only test; requires a signed-in official CLI"]
fn live_quota_read_only() {
    tauri::async_runtime::block_on(async {
        let path = cli().unwrap();
        let current = status(&path).await.unwrap();
        assert!(email_ok(&current));
        let rows = tools::quota(&path, &folder("USERPROFILE").unwrap())
            .await
            .unwrap();
        assert!(!rows.is_empty());
        assert!(rows.iter().all(|r| r["left"]
            .as_f64()
            .is_some_and(|v| (0.0..=100.0).contains(&v))));
        let mut list = vec![];
        update_quota(
            &mut list,
            &current,
            &status(&path).await.unwrap(),
            rows,
            None,
        )
        .unwrap();
        assert_eq!(list.len(), 1);
    })
}

#[test]
fn unified_snapshot_roundtrip() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().join("home");
    let vault_dir = dir.path().join("vault");
    fs::create_dir_all(home.join(".gemini")).unwrap();
    fs::create_dir_all(&vault_dir).unwrap();

    let path = unified_session_path(&home);
    fs::write(&path, b"session-a-bytes").unwrap();
    let snap = AgySnapshot {
        captured_at: 123,
        creds: vec![wincred::CredBlob {
            target: "gemini:antigravity-unified".into(),
            user_name: String::new(),
            persist: 2,
            blob: b"opaque-blob".to_vec(),
        }],
        unified_session: fs::read(&path).ok(),
    };
    let mut vault = AgySessionVault::default();
    vault.entries.insert("a@example.com".into(), snap.clone());
    save_agy_vault(&vault_dir, &vault).unwrap();

    let loaded = read_agy_vault(&vault_dir).unwrap();
    let got = loaded.entries.get("a@example.com").unwrap();
    assert!(snapshot_has_data(got));
    assert_eq!(
        got.unified_session.as_deref(),
        Some(b"session-a-bytes".as_slice())
    );
    assert_eq!(got.creds[0].target, "gemini:antigravity-unified");
}

#[test]
fn book_migration() {
    let dir = tempfile::tempdir().unwrap();
    let old = vec![Card {
        email: "old@example.com".into(),
        profile: "Default".into(),
        rows: vec![json!({"left":50})],
        at: 7,
        ..Default::default()
    }];
    save(&dir.path().join("google.dat"), &old).unwrap();
    let migrated = read_book(dir.path()).unwrap();
    assert!(migrated.active.is_empty());
    assert_eq!(migrated.list[0].email, "old@example.com");
    let mut book = Book {
        active: "new@example.com".into(),
        list: migrated.list.clone(),
        ..Default::default()
    };
    card(&mut book.list, "new@example.com");
    book.list.push(Card {
        email: "stale@example.com".into(),
        profile: "Profile 1".into(),
        rows: vec![],
        at: 0,
        ..Default::default()
    });
    order_book(&mut book);
    save_book(dir.path(), &book).unwrap();
    let loaded = read_book(dir.path()).unwrap();
    assert_eq!(loaded.active, "new@example.com");
    assert_eq!(loaded.list[0].email, "new@example.com");
    let legacy = json!({"active":"legacy@example.com","list":[],"quick_hidden":true});
    save(&dir.path().join("google.dat"), &legacy).unwrap();
    let parsed = read_book(dir.path()).unwrap();
    assert_eq!(parsed.active, "legacy@example.com");
    assert!(parsed.list.is_empty());
}

#[test]
fn email_validation_and_trailing_dot_trimming() {
    assert_eq!(
        signed_email("Signed in as user@example.com."),
        Some("user@example.com".into())
    );
    assert!(!email_ok("a@."));
    assert!(!email_ok("a@b..com"));
    assert!(!email_ok("user@example.com."));
    assert!(email_ok("user@example.com"));
}

#[test]
fn identity_checks() {
    assert_eq!(
        signed_email("Signed in as User+1@example.com (Google OAuth).").as_deref(),
        Some("user+1@example.com")
    );
    assert!(!valid_profile("Profile 1/../../"));
    assert!(valid_profile("Default"));
    assert!(google_url("https://accounts.google.com.evil.example/").is_none());
    assert!(google_url("Go to https://accounts.google.com/o/oauth2/auth?test=1").is_some());
    let mut list = vec![];
    assert!(update_quota(&mut list, "a", "b", vec![], None).is_err());
    assert!(list.is_empty());
    update_quota(&mut list, "a", "a", vec![json!(1)], None).unwrap();
    update_quota(&mut list, "b", "b", vec![json!(2)], None).unwrap();
    assert_eq!(list[0].rows[0], 1);
    assert_eq!(list[1].rows[0], 2)
}

#[test]
fn plan_selection_survives_quota_refresh() {
    let dir = tempfile::tempdir().unwrap();
    let mut book: Book = serde_json::from_value(json!({
        "list": [{"email":"first@example.com"}, {"email":"second@example.com"}]
    }))
    .unwrap();
    let email = "first@example.com";
    assert!(set_manual_plan(&mut book, email, None).is_err());
    assert!(set_manual_plan(&mut book, "missing@example.com", Some("Pro")).is_err());
    set_manual_plan(&mut book, email, Some("Ultra")).unwrap();
    update_quota(
        &mut book.list,
        email,
        email,
        vec![json!({"left": 50})],
        None,
    )
    .unwrap();
    save_book(dir.path(), &book).unwrap();
    let mut loaded = read_book(dir.path()).unwrap();
    let list = enriched_list(&loaded, &AgySessionVault::default());
    assert_eq!(list[0]["manual_plan"], "Ultra");
    assert!(list[0]["detected_plan"].is_null());
    assert_eq!(list[1]["manual_plan"], "");
    set_manual_plan(&mut loaded, email, Some("")).unwrap();
    assert!(loaded.list[0].manual_plan.is_empty());
}

#[test]
fn automatic_plan_is_bound_to_verified_account() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::default();
    let a = "one@example.com";
    let b = "two@example.com";
    card(&mut book.list, a);
    card(&mut book.list, b);
    set_manual_plan(&mut book, a, Some("Free")).unwrap();
    let rows = vec![json!({"subscription":"Pro"})];
    assert!(update_quota(&mut book.list, a, b, rows.clone(), None).is_err());
    assert!(known_plan(&book.list[1]).is_none());
    update_quota(&mut book.list, a, a, rows, None).unwrap();
    assert_eq!(book.list[0].plan, "free");
    assert!(book.list[0].plan_locked);
    set_manual_plan(&mut book, a, Some("")).unwrap();
    assert_eq!(book.list[0].plan, "pro");
    assert!(!book.list[0].plan_locked);
    save_book(dir.path(), &book).unwrap();
    let loaded = read_book(dir.path()).unwrap();
    assert_eq!(known_plan(&loaded.list[0]), Some("Pro"));
    assert!(known_plan(&loaded.list[1]).is_none());
}
#[test]
fn quota_plan_layers() {
    let mut list = Vec::new();
    let email = "quota@example.com";
    let mut rows = tools::buckets(&json!({"groups":[{"name":"Gemini","buckets":[
 {"id":"gemini-weekly","remaining_fraction":0.9123456789123456,"reset_time":"week"},
 {"id":"gemini-5h","remaining_fraction":0.92,"reset_time":"hour"}]},
 {"name":"Claude","buckets":[{"id":"3p-5h","remaining_fraction":0.85}]}]}));
    assert_eq!(rows[0]["fraction"], 0.9123456789123456);
    assert_eq!(rows[0]["id"], "gemini-weekly");
    for (len, tier) in [(1, "free"), (2, "pro_trial"), (3, "paid")] {
        update_quota(&mut list, email, email, rows[..len].to_vec(), Some(10.)).unwrap();
        assert_eq!(list[0].plan, tier);
    }
    let base = list.clone();
    rows[0]["fraction"] = json!(0.9023456789123456);
    for (change, tier) in [(1.5, "pro"), (9., "ultra")] {
        let mut sample = base.clone();
        update_quota(&mut sample, email, email, rows.clone(), Some(10. + change)).unwrap();
        assert_eq!(sample[0].plan, tier);
        assert_eq!(sample[0].plan_samples.len(), 1);
    }
    rows[1]["fraction"] = json!(0.70);
    update_quota(&mut list, email, email, rows.clone(), Some(10.)).unwrap();
    assert_eq!(list[0].plan, "ultra");
    rows[0]["time"] = json!("next");
    let before_samples = list[0].plan_samples.len();
    update_quota(&mut list, email, email, rows.clone(), Some(11.5)).unwrap();
    assert_eq!(list[0].plan_samples.len(), before_samples);
    list[0].plan_locked = true;
    update_quota(&mut list, email, email, rows[..1].to_vec(), Some(13.)).unwrap();
    assert_eq!(list[0].plan, "ultra");
}

#[test]
#[ignore = "Read-only comparison of local quota history and the signed-in CLI account"]
fn live_unlabelled_quota() {
    tauri::async_runtime::block_on(async {
        let dir = data_dir().unwrap();
        let mut book = load_book(&dir).unwrap();
        let exe = cli().unwrap();
        let home = folder("USERPROFILE").unwrap();
        let email = status(&exe).await.unwrap();
        assert!(!email.is_empty());
        for c in &mut book.list {
            c.plan.clear();
            c.plan_tier.clear();
            c.manual_plan.clear();
            c.detected_plan.clear();
            c.plan_locked = false;
            for row in &mut c.rows {
                if let Some(obj) = row.as_object_mut() {
                    obj.remove("subscription");
                }
            }
        }
        let rows = tools::quota(&exe, &home).await.unwrap();
        let cost = google_plan::estimate_local_gemini_cost(&home);
        let after = status(&exe).await.unwrap();
        assert!(email == after && email == book.active);
        update_quota(&mut book.list, &email, &after, rows, Some(cost)).unwrap();
        let current = book.list.iter().find(|c| c.email == email).unwrap();
        assert!(!current.plan.is_empty());
        assert!(current.plan_samples.len() <= 8);
    });
}

#[test]
fn verified_tier_survives_quota_manual_lock_and_reload() {
    let dir = tempfile::tempdir().unwrap();
    let mut book = Book::default();
    let a = "a@example.com";
    let b = "b@example.com";
    card(&mut book.list, a).plan_samples.push(900.);
    card(&mut book.list, b);
    apply_plan_tier(&mut book.list, a, b, "Ultra");
    assert!(book.list.iter().all(|c| c.plan_tier.is_empty()));
    apply_plan_tier(&mut book.list, a, a, "Google AI Pro");
    apply_plan_tier(&mut book.list, a, a, "unknown");
    update_quota(
        &mut book.list,
        a,
        a,
        vec![json!({"id":"gemini-weekly","subscription":"Free"})],
        Some(12.),
    )
    .unwrap();
    assert_eq!(book.list[0].plan, "pro");
    set_manual_plan(&mut book, a, Some("free")).unwrap();
    apply_plan_tier(&mut book.list, a, a, "Google AI Ultra");
    assert_eq!(book.list[0].plan, "free");
    save_book(dir.path(), &book).unwrap();
    let mut loaded = read_book(dir.path()).unwrap();
    set_manual_plan(&mut loaded, a, Some("")).unwrap();
    assert_eq!(loaded.list[0].plan, "ultra");
    assert_eq!(known_plan(&loaded.list[0]), Some("Ultra"));
    assert!(loaded.list[1].plan_tier.is_empty());
}

#[test]
#[ignore = "Read-only, requires signed-in CLI and release Orbit helper"]
fn live_verified_tier() {
    tauri::async_runtime::block_on(async {
        let exe = cli().unwrap();
        let before = status(&exe).await.unwrap();
        assert!(email_ok(&before));
        let mut book = Book::default();
        card(&mut book.list, &before);
        capture_plan_tier(&mut book.list, &exe, &before).await;
        assert!(status(&exe).await.unwrap() == before);
        let temp = tempfile::tempdir().unwrap();
        save_book(temp.path(), &book).unwrap();
        let saved = read_book(temp.path()).unwrap();
        assert!(!saved.list[0].plan_tier.is_empty());
        assert_eq!(saved.list[0].plan_tier, book.list[0].plan_tier);
    });
}

#[test]
fn login_uses_loopback_without_default_browser_launcher() {
    let original = std::env::var_os("PATH");
    let cmd = login_command(Path::new(r"C:\Orbit\agy.exe"));
    assert_eq!(cmd.get_args().collect::<Vec<_>>(), ["login"]);
    assert!(cmd
        .get_envs()
        .any(|(key, value)| key == "PATH" && value.is_some_and(|v| v.is_empty())));
    assert_eq!(std::env::var_os("PATH"), original);
}

#[test]
fn agy_isolated_cred_decoding_and_log_verification() {
    use base64::Engine;
    let payload = json!({
        "token": {"access_token": "tok", "refresh_token": "rt"},
        "id_token_email": "alice@example.com"
    })
    .to_string();
    assert_eq!(
        decode_agy_cred_json(payload.as_bytes()).as_deref(),
        Some(payload.as_str())
    );
    let b64 = format!(
        "go-keyring-base64:{}",
        base64::engine::general_purpose::STANDARD.encode(payload.as_bytes())
    );
    assert_eq!(
        decode_agy_cred_json(b64.as_bytes()).as_deref(),
        Some(payload.as_str())
    );
    assert!(decode_agy_cred_json(b"not-json").is_none());
    assert!(cred_matches_email(&payload, "ALICE@example.com"));
    assert!(!cred_matches_email(&payload, "bob@example.com"));

    let dir = tempfile::tempdir().unwrap();
    let log_dir = dir.path().join("log");
    fs::create_dir_all(&log_dir).unwrap();
    fs::write(
        log_dir.join("cli-20261230.log"),
        "info server_oauth.go:42 applyAuthResult: email=alice@example.com\n",
    )
    .unwrap();
    assert!(verify_isolated_log_email(dir.path(), "alice@example.com"));
    assert!(!verify_isolated_log_email(dir.path(), "bob@example.com"));
}

#[test]
fn damaged_google_session_store_is_not_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert!(read_agy_vault(dir.path()).unwrap().entries.is_empty());
    let path = dir.path().join("agy_sessions.dat");
    fs::write(&path, b"invalid").unwrap();
    assert!(read_agy_vault(dir.path()).is_err());
    assert_eq!(fs::read(path).unwrap(), b"invalid");
}

#[test]
fn auto_capture_live_returns_false_without_overwriting_existing_vault_entry() {
    let dir = tempfile::tempdir().unwrap();
    let mut vault = AgySessionVault::default();
    vault.entries.insert(
        "alice@example.com".into(),
        AgySnapshot {
            captured_at: 123,
            creds: Vec::new(),
            unified_session: Some(b"saved-session-bytes".to_vec()),
        },
    );
    save_agy_vault(dir.path(), &vault).unwrap();

    // No live credentials -> returns Ok(false) and preserves existing vault entry (BUG-37).
    assert!(!auto_capture_with_snapshot(dir.path(), "alice@example.com", None).unwrap());
    assert!(!auto_capture_with_snapshot(dir.path(), "", None).unwrap());
    assert!(!auto_capture_with_snapshot(
        dir.path(),
        "alice@example.com",
        Some(AgySnapshot {
            captured_at: 456,
            creds: Vec::new(),
            unified_session: None,
        })
    )
    .unwrap());
    let after = read_agy_vault(dir.path()).unwrap();
    assert_eq!(
        after
            .entries
            .get("alice@example.com")
            .and_then(|s| s.unified_session.as_deref()),
        Some(b"saved-session-bytes".as_slice())
    );
}
