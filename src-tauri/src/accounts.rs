//! Unified multi-app Chrome login & 1-click DPAPI session snapshot vault.
//! Covers Codex, Claude Code, Gemini CLI, OpenCode, and Claude Desktop (Chrome link).
//! Never exports snapshots, never exposes raw tokens to the UI, never touches Electron DBs.
use super::*;
pub mod claude_desktop;
pub mod claude_meter;
mod codex_install;
mod codex_login;
pub mod codex_quota;
pub mod provider_quota;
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
pub struct AppAccount {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub profile: String,
    #[serde(default)]
    pub plan: String,
    #[serde(default)]
    pub manual_plan: String,
    #[serde(default)]
    pub captured_at: u64,
    #[serde(default)]
    pub files: SessionFiles,
    #[serde(default)]
    pub claude_oauth_account: Option<Value>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct AppAccountBook {
    #[serde(default)]
    pub apps: BTreeMap<String, Vec<AppAccount>>,
    #[serde(default)]
    trash: BTreeMap<String, Vec<(u64, AppAccount)>>,
}

fn unix_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn slug_id(input: &str) -> String {
    let clean: String = input
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-' | '+') {
                c
            } else {
                '-'
            }
        })
        .collect();
    clean.trim_matches('-').chars().take(120).collect()
}

pub fn supports_snapshot(app: &str) -> bool {
    matches!(app, "codex" | "claude_code" | "gemini_cli" | "open")
}

pub fn login_web_url(app: &str) -> &'static str {
    match app {
        "codex" => "https://chatgpt.com/auth/login",
        "claude_code" | "claude" => "https://claude.ai/login",
        "gemini_cli" => "https://accounts.google.com/AccountChooser",
        "open" => "https://opencode.ai",
        _ => "https://accounts.google.com/AccountChooser",
    }
}

pub fn extract_allowed_url(app: &str, line: &str) -> Option<String> {
    let allowed_hosts: &[&str] = match app {
        "codex" => &["auth.openai.com", "chatgpt.com", "login.openai.com"],
        "claude_code" | "claude" => &["claude.ai", "console.anthropic.com", "platform.claude.com"],
        "gemini_cli" => &["accounts.google.com"],
        "open" => &[],
        _ => return None,
    };
    // CLI color sequences and terminal tree borders can touch the URL.
    let line = line.replace('\x1b', " ");
    for token in line.split_whitespace() {
        let trimmed = token
            .trim_start_matches(|c: char| matches!(c, '[' | ';' | 'm' | '0'..='9'))
            .trim_start_matches(['│', '└', '├', '─', '>'])
            .trim_matches(|c: char| matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ','));
        if !trimmed.starts_with("https://") {
            continue;
        }
        let Ok(url) = reqwest::Url::parse(trimmed) else {
            continue;
        };
        if url.scheme() != "https"
            || !url.username().is_empty()
            || url.password().is_some()
            || url.port().is_some()
        {
            continue;
        }
        let host = url.host_str().unwrap_or("");
        if app == "claude_code" && !url.path().contains("oauth") && !url.path().contains("login") {
            continue;
        }
        if allowed_hosts.is_empty() || allowed_hosts.contains(&host) {
            return Some(url.to_string());
        }
    }
    None
}

fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let s = input.replace('-', "+").replace('_', "/");
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buf = 0u32;
    let mut bits = 0u32;
    for b in s.bytes() {
        if b == b'=' {
            break;
        }
        let val = TABLE.iter().position(|x| *x == b)? as u32;
        buf = (buf << 6) | val;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xff) as u8);
        }
    }
    Some(out)
}

fn jwt_claims(token: &str) -> Option<Value> {
    let part = token.split('.').nth(1)?;
    let bytes = decode_base64url(part)?;
    serde_json::from_slice(&bytes).ok()
}

fn jwt_email(token: &str) -> Option<String> {
    let v = jwt_claims(token)?;
    v["email"]
        .as_str()
        .or_else(|| v["https://api.openai.com/profile"]["email"].as_str())
        .or_else(|| v["sub"].as_str().filter(|s| s.contains('@')))
        .map(|s| s.to_ascii_lowercase())
}

// Display metadata only. Never use a local plan claim to grant access.
pub(crate) fn plan_name(value: &str) -> Option<&'static str> {
    match value.trim().to_ascii_lowercase().as_str() {
        "free" | "google ai free" => Some("Free"),
        "go" => Some("Go"),
        "plus" | "google ai plus" => Some("Plus"),
        "pro" | "google ai pro" => Some("Pro"),
        "ultra" | "google ai ultra" => Some("Ultra"),
        "max" => Some("Max"),
        "team" => Some("Team"),
        "business" => Some("Business"),
        "enterprise" => Some("Enterprise"),
        "edu" => Some("Edu"),
        _ => None,
    }
}

pub(crate) fn validate_plan(value: &str) -> R<String> {
    if value.is_empty() {
        return Ok(String::new());
    }
    plan_name(value)
        .map(str::to_owned)
        .ok_or_else(|| "Gói đăng ký không hợp lệ.".into())
}

fn codex_plan(auth: &Value) -> Option<&'static str> {
    if let Some(v) = auth["tokens"]["id_token"].as_str().and_then(jwt_claims) {
        for key in [
            &v["https://api.openai.com/auth"]["chatgpt_plan_type"],
            &v["chatgpt_plan_type"],
        ] {
            if let Some(plan) = key.as_str().and_then(plan_name) {
                return Some(plan);
            }
        }
    }
    auth["OPENAI_API_KEY"]
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .map(|_| "api_key")
}

fn claude_plan(auth: &Value, account: &Value) -> Option<&'static str> {
    // Extra usage can be enabled on multiple plans and does not identify a tier.
    for field in [
        &auth["claudeAiOauth"]["subscriptionType"],
        &auth["subscriptionType"],
        &account["billingType"],
        &account["organizationType"],
    ] {
        let Some(raw) = field.as_str() else { continue };
        let label = raw.to_ascii_lowercase();
        for tier in ["max", "pro", "team", "enterprise", "free"] {
            if label
                .split(|c: char| !c.is_ascii_alphabetic())
                .any(|s| s == tier)
            {
                return plan_name(tier);
            }
        }
    }
    None
}

fn detected_plan(app: &str, account: &AppAccount) -> Option<&'static str> {
    let file = match app {
        "codex" => "auth.json",
        "claude_code" => "credentials.json",
        _ => return None,
    };
    let auth = account
        .files
        .get(file)
        .and_then(Option::as_deref)
        .and_then(|s| serde_json::from_str(s).ok())
        .unwrap_or(Value::Null);
    if app == "claude_code" {
        claude_plan(
            &auth,
            account
                .claude_oauth_account
                .as_ref()
                .unwrap_or(&Value::Null),
        )
    } else {
        codex_plan(&auth)
    }
}

fn auth_files_for(home: &Path, app: &str) -> Vec<(&'static str, PathBuf)> {
    match app {
        "codex" => vec![("auth.json", home.join(".codex/auth.json"))],
        "claude_code" => vec![("credentials.json", home.join(".claude/.credentials.json"))],
        "gemini_cli" => vec![
            ("oauth_creds.json", home.join(".gemini/oauth_creds.json")),
            (
                "google_accounts.json",
                home.join(".gemini/google_accounts.json"),
            ),
        ],
        "open" => vec![("auth.json", home.join(".local/share/opencode/auth.json"))],
        _ => vec![],
    }
}

fn read_opt(p: &Path) -> R<Option<String>> {
    if p.is_symlink() {
        return Err("Không đọc tệp liên kết tượng trưng.".into());
    }
    match fs::read_to_string(p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(format!("Không đọc được {}", p.display())),
    }
}

fn write_opt(p: &Path, content: &Option<String>) -> R<()> {
    if p.is_symlink() {
        return Err("Không ghi tệp liên kết tượng trưng.".into());
    }
    if let Some(data) = content {
        let parent = p.parent().ok_or("Đường dẫn không hợp lệ")?;
        fs::create_dir_all(parent).map_err(|_| "Không tạo được thư mục cấu hình")?;
        let mut tmp =
            tempfile::NamedTempFile::new_in(parent).map_err(|_| "Không tạo được tệp tạm")?;
        tmp.write_all(data.as_bytes())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| "Không ghi được dữ liệu phiên")?;
        tmp.persist(p)
            .map_err(|_| "Không thay thế được tệp phiên. Hãy đóng ứng dụng liên quan.")?;
    } else if p.exists() {
        fs::remove_file(p).map_err(|_| "Không xóa được tệp phiên cũ")?;
    }
    Ok(())
}

fn open_identity(raw: &str) -> Option<String> {
    let auth: Value = serde_json::from_str(raw).ok()?;
    let providers = auth.as_object()?;
    if providers.is_empty() {
        return None;
    }
    let mut ids = BTreeMap::new();
    for (name, value) in providers {
        // Access tokens rotate. Prefer the stable OAuth account ID where available.
        let key = if value["type"] == "oauth" {
            value["accountId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(|s| json!({"account":s}))
        } else {
            None
        };
        ids.insert(name, key.unwrap_or_else(|| value.clone()));
    }
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&ids).ok()?));
    Some(format!("OpenCode ({}) · {}", ids.len(), &digest[..16]))
}

fn account_id(book: &AppAccountBook, app: &str, label: &str) -> String {
    if app == "open" {
        if let Some(match_card) = book.apps.get(app).into_iter().flatten().find(|card| {
            card.files
                .get("auth.json")
                .and_then(Option::as_deref)
                .and_then(open_identity)
                .as_deref()
                == Some(label)
        }) {
            return match_card.id.clone();
        }
    }
    slug_id(label)
}

#[test]
fn opencode_distinct_accounts_and_refresh() {
    let id = |account: &str, access: &str| {
        open_identity(
            &json!({"openai":{"type":"oauth","accountId":account,"access":access}}).to_string(),
        )
    };
    assert_eq!(id("one", "first"), id("one", "new"));
    assert_ne!(id("one", "first"), id("two", "first"));
    assert_ne!(
        open_identity(r#"{"opencode-go":{"key":"one"}}"#),
        open_identity(r#"{"opencode-go":{"key":"two"}}"#)
    );
}
/// Detect non-secret live account display label and plan without exposing tokens.
pub fn detect_live(home: &Path, app: &str) -> (bool, String, String) {
    match app {
        "codex" => {
            let Ok(Some(raw)) = read_opt(&home.join(".codex/auth.json")) else {
                return (false, String::new(), String::new());
            };
            let Ok(v) = serde_json::from_str::<Value>(&raw) else {
                return (true, "Codex đã đăng nhập".into(), String::new());
            };
            let email = v["tokens"]["id_token"]
                .as_str()
                .and_then(jwt_email)
                .or_else(|| v["email"].as_str().map(str::to_ascii_lowercase));
            let plan = codex_plan(&v).unwrap_or_default().to_ascii_lowercase();
            if let Some(e) = email {
                (true, e, plan)
            } else if plan == "api_key" {
                (true, "Codex (API Key)".into(), "api_key".into())
            } else {
                (true, "Codex đã đăng nhập".into(), plan)
            }
        }
        "claude_code" => {
            let has_creds = home.join(".claude/.credentials.json").is_file();
            let claude_json = read_opt(&home.join(".claude.json"))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok());
            let credentials = read_opt(&home.join(".claude/.credentials.json"))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or(Value::Null);
            let plan = claude_plan(
                &credentials,
                &claude_json.as_ref().unwrap_or(&Value::Null)["oauthAccount"],
            )
            .unwrap_or_default()
            .to_ascii_lowercase();
            if let Some(oa) = claude_json.as_ref().and_then(|j| j.get("oauthAccount")) {
                let email = oa["emailAddress"]
                    .as_str()
                    .or_else(|| oa["displayName"].as_str())
                    .unwrap_or("")
                    .to_owned();
                if !email.is_empty() {
                    return (true, email, plan);
                }
            }
            if has_creds {
                (true, "Claude Code đã đăng nhập".into(), plan)
            } else {
                (false, String::new(), String::new())
            }
        }
        "gemini_cli" => {
            let has_creds = home.join(".gemini/oauth_creds.json").is_file();
            if !has_creds {
                return (false, String::new(), String::new());
            }
            let active = read_opt(&home.join(".gemini/google_accounts.json"))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                .and_then(|v| v["active"].as_str().map(str::to_owned))
                .unwrap_or_default();
            if !active.is_empty() {
                (true, active, "google".into())
            } else {
                (true, "Gemini CLI đã đăng nhập".into(), "google".into())
            }
        }
        "open" => {
            let Ok(Some(raw)) = read_opt(&home.join(".local/share/opencode/auth.json")) else {
                return (false, String::new(), String::new());
            };
            if let Some(label) = open_identity(&raw) {
                (true, label, String::new())
            } else {
                (false, String::new(), String::new())
            }
        }
        _ => (false, String::new(), String::new()),
    }
}

type SessionFiles = BTreeMap<String, Option<String>>;

fn capture_files(home: &Path, app: &str) -> R<(SessionFiles, Option<Value>)> {
    let mut files = BTreeMap::new();
    for (key, path) in auth_files_for(home, app) {
        files.insert(key.to_owned(), read_opt(&path)?);
    }
    let claude_oauth = if app == "claude_code" {
        let config = read_opt(&home.join(".claude.json"))?
            .filter(|s| !s.trim().is_empty())
            .map(|s| serde_json::from_str::<serde_json::Map<String, Value>>(&s))
            .transpose()
            .map_err(|_| "Tệp ~/.claude.json không hợp lệ")?;
        config.and_then(|v| v.get("oauthAccount").cloned())
    } else {
        None
    };
    Ok((files, claude_oauth))
}

fn restore_files(
    home: &Path,
    app: &str,
    files: &SessionFiles,
    claude_oauth: &Option<Value>,
) -> R<()> {
    for (key, path) in auth_files_for(home, app) {
        if let Some(content) = files.get(key) {
            write_opt(&path, content)?;
        }
    }
    if app == "claude_code" {
        let cfg_path = home.join(".claude.json");
        let existing = read_opt(&cfg_path)?;
        let mut obj: Value = existing
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| "Tệp ~/.claude.json không hợp lệ")?
            .unwrap_or_else(|| json!({}));
        if let Some(map) = obj.as_object_mut() {
            if let Some(oa) = claude_oauth {
                map.insert("oauthAccount".into(), oa.clone());
            } else {
                map.remove("oauthAccount");
            }
        }
        write_opt(
            &cfg_path,
            &Some(serde_json::to_string_pretty(&obj).unwrap() + "\n"),
        )?;
    }
    Ok(())
}

fn clear_local_auth_files(home: &Path, app: &str) {
    for (_, path) in auth_files_for(home, app) {
        if path.exists() {
            let _ = fs::remove_file(&path);
        }
    }
}

fn read_book(dir: &Path) -> R<AppAccountBook> {
    let mut book = load::<AppAccountBook>(&dir.join("sessions.dat"))?.unwrap_or_default();
    let now = unix_secs();
    for items in book.trash.values_mut() {
        items.retain(|(until, _)| *until > now);
    }
    Ok(book)
}

fn session_guard(dir: &Path) -> R<fs::File> {
    fs::create_dir_all(dir).map_err(|_| "Cannot open session directory.")?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("sessions.lock"))
        .map_err(|_| "Cannot open session lock.")?;
    fs2::FileExt::try_lock_exclusive(&file)
        .map_err(|_| "Đang xử lý tài khoản. Hãy đợi thao tác trước hoàn tất.")?;
    Ok(file)
}

fn save_book(dir: &Path, book: &AppAccountBook) -> R<()> {
    fs::create_dir_all(dir).map_err(|_| "Không tạo được thư mục Orbit")?;
    save(&dir.join("sessions.dat"), book)
}

#[test]
fn session_lock_and_bin_are_isolated() {
    let temp = tempfile::tempdir().unwrap();
    let dir = temp.path();
    let guard = session_guard(dir).unwrap();
    assert!(session_guard(dir).is_err());
    drop(guard);
    let _guard = session_guard(dir).unwrap();
    let mut book = AppAccountBook::default();
    book.trash.insert(
        "open".into(),
        vec![(unix_secs() - 1, AppAccount::default())],
    );
    save_book(dir, &book).unwrap();
    assert!(read_book(dir).unwrap().trash["open"].is_empty());
}

fn sanitize_response(app: &str, home: &Path, book: &AppAccountBook, notice: &str) -> Value {
    let (has_live, active_label, live_plan) = detect_live(home, app);
    let active_id = if has_live {
        account_id(book, app, &active_label)
    } else {
        String::new()
    };
    let list: Vec<Value> = book
        .apps
        .get(app)
        .map(|items| {
            items
                .iter()
                .map(|a| {
                    let has_snap =
                        a.files.values().any(Option::is_some) || a.claude_oauth_account.is_some();
                    let detected = if matches!(app, "codex" | "claude_code")
                        && a.id == active_id
                        && !live_plan.is_empty()
                    {
                        plan_name(&live_plan)
                            .or_else(|| (live_plan == "api_key").then_some("api_key"))
                    } else {
                        detected_plan(app, a)
                    };
                    let plan = if matches!(app, "codex" | "claude_code") {
                        detected
                            .or_else(|| plan_name(&a.plan))
                            .unwrap_or_default()
                            .to_ascii_lowercase()
                    } else {
                        a.plan.clone()
                    };
                    json!({
                        "id": a.id,
                        "label": a.label,
                        "profile": a.profile,
                        "plan": plan,
                        "detected_plan": detected,
                        "manual_plan": a.manual_plan,
                        "has_snapshot": has_snap,
                        "captured_at": a.captured_at,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    json!({
        "app": app,
        "supports_snapshot": supports_snapshot(app),
        "cli_found": find_cli(app).is_some() || (app == "codex" && folder("LOCALAPPDATA").is_ok_and(|d| codex_install::path(&d.join("OrbitDirect")).is_file())),
        "has_live": has_live,
        "active_id": active_id,
        "active_label": active_label,
        "list": list,
        "trash": book.trash.get(app).into_iter().flatten()
            .map(|(until,a)|json!({"id":a.id,"label":a.label,"until":until}))
            .collect::<Vec<_>>(),
        "notice": notice,
    })
}

// Persist the outgoing account before replacing its local files.
fn preserve_live(
    home: &Path,
    dir: &Path,
    app: &str,
    book: &mut AppAccountBook,
    target: Option<&str>,
) -> R<()> {
    let (active, label, plan) = detect_live(home, app);
    if !active {
        return Ok(());
    }
    let id = account_id(book, app, &label);
    if target == Some(id.as_str()) {
        return Ok(());
    }
    let (files, oauth) = capture_files(home, app)?;
    if !files.values().any(Option::is_some) && oauth.is_none() {
        return if target.is_some() {
            Err("Không lưu được phiên hiện tại.".into())
        } else {
            Ok(())
        };
    }
    let items = book.apps.entry(app.to_owned()).or_default();
    let index = items.iter().position(|a| a.id == id).unwrap_or_else(|| {
        items.push(AppAccount {
            id,
            label,
            ..Default::default()
        });
        items.len() - 1
    });
    let current = &mut items[index];
    current.files = files;
    current.claude_oauth_account = oauth;
    current.captured_at = unix_secs();
    if !plan.is_empty() {
        current.plan = plan;
    }
    save_book(dir, book)
}

fn switch_target<'a>(book: &'a AppAccountBook, app: &str, id: &str) -> R<&'a AppAccount> {
    if !supports_snapshot(app) {
        return Err("Ứng dụng Desktop này quản lý phiên bên trong. Hãy dùng nút Mở Chrome.".into());
    }
    let key = slug_id(id);
    let target = book
        .apps
        .get(app)
        .and_then(|items| items.iter().find(|a| a.id == key))
        .ok_or("Không tìm thấy thẻ tài khoản.")?;
    let has_snap =
        target.files.values().any(Option::is_some) || target.claude_oauth_account.is_some();
    if !has_snap {
        return Err(
            "Tài khoản này chưa lưu phiên. Hãy bấm Chuyển để đăng nhập tự động qua Chrome lần đầu."
                .into(),
        );
    }
    Ok(target)
}

pub fn app_accounts_at(
    home: &Path,
    dir: &Path,
    app: &str,
    op: &str,
    id: &str,
    label: &str,
    profile: &str,
) -> R<Value> {
    if !matches!(
        app,
        "codex" | "claude_code" | "gemini_cli" | "open" | "claude"
    ) {
        return Err("Ứng dụng không hợp lệ.".into());
    }
    let mut book = read_book(dir)?;
    let mut notice = String::new();
    match op {
        "read" => {
            if supports_snapshot(app) {
                preserve_live(home, dir, app, &mut book, None)?;
            }
        }
        "set_plan" => {
            let account = book
                .apps
                .get_mut(app)
                .and_then(|list| list.iter_mut().find(|a| a.id == id))
                .ok_or("Tài khoản không còn tồn tại.")?;
            account.manual_plan = validate_plan(label)?;
            save_book(dir, &book)?;
        }
        "save_card" => {
            let display = label.trim();
            if display.is_empty() {
                return Err("Hãy nhập tên hoặc email gợi nhớ.".into());
            }
            let key = if id.trim().is_empty() {
                slug_id(display)
            } else {
                slug_id(id)
            };
            if key.is_empty() {
                return Err("Tên tài khoản không hợp lệ.".into());
            }
            let items = book.apps.entry(app.to_owned()).or_default();
            if let Some(existing) = items.iter_mut().find(|a| a.id == key) {
                existing.label = display.to_owned();
                if !profile.is_empty() {
                    existing.profile = profile.to_owned();
                }
            } else {
                items.push(AppAccount {
                    id: key,
                    label: display.to_owned(),
                    profile: profile.to_owned(),
                    ..Default::default()
                });
            }
            save_book(dir, &book)?;
        }
        "capture" => {
            if !supports_snapshot(app) {
                return Err("Ứng dụng này không hỗ trợ lưu phiên tệp cục bộ.".into());
            }
            let (has_live, detected_label, plan) = detect_live(home, app);
            if !has_live {
                return Err("Chưa có phiên đăng nhập nào trên máy để lưu.".into());
            }
            let (files, claude_oauth) = capture_files(home, app)?;
            if files.values().all(Option::is_none) && claude_oauth.is_none() {
                return Err("Không tìm thấy tệp phiên để lưu.".into());
            }
            let display = if label.trim().is_empty() {
                detected_label
            } else {
                label.trim().to_owned()
            };
            let key = if id.trim().is_empty() {
                slug_id(&display)
            } else {
                slug_id(id)
            };
            let items = book.apps.entry(app.to_owned()).or_default();
            if let Some(existing) = items.iter_mut().find(|a| a.id == key) {
                existing.label = display;
                if !profile.is_empty() {
                    existing.profile = profile.to_owned();
                }
                if !plan.is_empty() {
                    existing.plan = plan;
                }
                existing.files = files;
                existing.claude_oauth_account = claude_oauth;
                existing.captured_at = unix_secs();
            } else {
                items.push(AppAccount {
                    id: key,
                    label: display,
                    profile: profile.to_owned(),
                    plan,
                    captured_at: unix_secs(),
                    files,
                    claude_oauth_account: claude_oauth,
                    ..Default::default()
                });
            }
            save_book(dir, &book)?;
            notice = "Đã lưu phiên mã hóa Windows DPAPI. Lần sau chỉ cần bấm Chuyển.".into();
        }
        "switch" => {
            let target = switch_target(&book, app, id)?.clone();
            let (previous, oauth) = capture_files(home, app)?;
            preserve_live(home, dir, app, &mut book, Some(&target.id))?;
            if let Err(error) =
                restore_files(home, app, &target.files, &target.claude_oauth_account)
            {
                restore_files(home, app, &previous, &oauth).map_err(|_| {
                    "Session rollback failed. Check your saved account before continuing."
                })?;
                return Err(error);
            }
            notice = format!(
                "Đã chuyển sang {} (đã tự động giữ lại phiên tài khoản cũ).",
                target.label
            );
        }
        "remove" => {
            let key = slug_id(id);
            let (live, label, _) = detect_live(home, app);
            if live && account_id(&book, app, &label) == key {
                return Err("Cannot remove the active account.".into());
            }
            let items = book.apps.get_mut(app).ok_or("Account not found.")?;
            let index = items
                .iter()
                .position(|a| a.id == key)
                .ok_or("Account not found.")?;
            let removed = items.remove(index);
            let bin = book.trash.entry(app.to_owned()).or_default();
            if bin.iter().any(|(_, a)| a.id == key) {
                return Err("A previous copy is still in the recycle bin.".into());
            }
            bin.push((unix_secs() + 7 * 86400, removed));
            save_book(dir, &book)?;
        }
        "restore" => {
            let items = book.apps.entry(app.to_owned()).or_default();
            if items.iter().any(|a| a.id == id) {
                return Err("Account already exists. Restore would overwrite it.".into());
            }
            let bin = book.trash.get_mut(app).ok_or("Backup expired.")?;
            let index = bin
                .iter()
                .position(|(_, a)| a.id == id)
                .ok_or("Backup expired.")?;
            items.push(bin.remove(index).1);
            save_book(dir, &book)?;
        }
        _ => return Err("Thao tác tài khoản không hợp lệ.".into()),
    }
    Ok(sanitize_response(app, home, &book, &notice))
}

fn find_in_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = env::var_os("PATH")?;
    for dir in env::split_paths(&path_var) {
        for name in names {
            let p = dir.join(name);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

fn project_dir(path: String) -> R<PathBuf> {
    if !matches!(Path::new(&path).components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_)))
        || !Path::new(&path).is_absolute()
    {
        return Err("Choose an absolute local project folder.".into());
    }
    let project = fs::canonicalize(&path).map_err(|_| "Project folder not found.")?;
    if !project.is_dir()
        || !matches!(project.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_)))
    {
        return Err("Choose a local folder.".into());
    }
    Ok(project)
}
async fn codex_binary(dir: &Path) -> R<PathBuf> {
    let exe = match find_cli("codex")
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
    {
        Some(exe) => exe,
        None => {
            let file = codex_install::path(dir);
            if !tokio::task::spawn_blocking(move || codex_install::verified(&file))
                .await
                .map_err(|_| "CLI verification failed.")??
            {
                return Err("Install the official Codex executable first.".into());
            }
            codex_install::path(dir)
        }
    };
    Ok(exe)
}

fn resume_args(app: &str, id: &str) -> R<Vec<String>> {
    match app {
        "agy"
            if (1..=128).contains(&id.len())
                && id.as_bytes()[0].is_ascii_alphanumeric()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')) =>
        {
            Ok(vec!["--conversation".into(), id.into()])
        }
        "codex" => Ok(vec!["resume".into()]),
        "claude_code" | "gemini_cli" => Ok(vec!["--resume".into()]),
        "open" => Ok(vec![]),
        _ => Err("Invalid app or conversation ID.".into()),
    }
}

#[tauri::command]
pub async fn resume_task(app: String, path: String, id: String) -> R<()> {
    use std::os::windows::process::CommandExt;
    let args = resume_args(&app, &id)?;
    let project = project_dir(path)?;
    let _guard = updates::APP_CHANGE
        .try_lock()
        .map_err(|_| "Account change in progress.")?;
    let exe = match app.as_str() {
        "agy" => google::cli()?,
        "codex" => codex_binary(&folder("LOCALAPPDATA")?.join("OrbitDirect")).await?,
        _ => find_cli(&app).ok_or("CLI unavailable. Use the command in your terminal.")?,
    };
    if !exe.is_absolute()
        || !exe
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
    {
        return Err("Use the command in your terminal for script-based installations.".into());
    }
    std::process::Command::new(exe)
        .current_dir(project)
        .args(args)
        .creation_flags(0x10)
        .spawn()
        .map_err(|_| "Cannot open CLI. Use your terminal.")?;
    Ok(())
}

#[test]
fn only_resume_explicit_conversations() {
    for bad in ["", "--continue", "a b", "a&b", "../secret"] {
        assert!(resume_args("agy", bad).is_err())
    }
    assert_eq!(
        resume_args("agy", "abc-123").unwrap(),
        ["--conversation", "abc-123"]
    );
    assert_eq!(resume_args("codex", "").unwrap(), ["resume"]);
    for app in ["claude_code", "gemini_cli"] {
        assert_eq!(resume_args(app, "").unwrap(), ["--resume"])
    }
    assert!(resume_args("open", "").unwrap().is_empty());
    assert!(resume_args("claude", "").is_err());
}

#[tauri::command]
pub async fn launch_project(path: String) -> R<()> {
    use sha2::{Digest, Sha256};
    use std::os::windows::process::CommandExt;
    let project = project_dir(path)?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let exe = codex_binary(&dir).await?;
    let id = Sha256::digest(project.as_os_str().as_encoded_bytes());
    let home = dir.join("projects").join(format!("{id:x}"));
    fs::create_dir_all(&home).map_err(|_| "Cannot create project profile.")?;
    let mut cmd = std::process::Command::new(exe);
    for key in [
        "OPENAI_API_KEY",
        "CODEX_API_KEY",
        "OPENAI_BASE_URL",
        "CODEX_ACCESS_TOKEN",
    ] {
        cmd.env_remove(key);
    }
    cmd.current_dir(project)
        .env("CODEX_HOME", home)
        .args(["-c", "cli_auth_credentials_store=\"file\""])
        .creation_flags(0x10)
        .spawn()
        .map_err(|_| "Unable to start Codex.")?;
    Ok(())
}

pub fn find_cli(app: &str) -> Option<PathBuf> {
    let local = folder("LOCALAPPDATA").ok();
    let roaming = folder("APPDATA").ok();
    let home = folder("USERPROFILE").ok();
    match app {
        "codex" => local
            .as_ref()
            .map(|d| d.join("Programs/OpenAI/Codex/bin/codex.exe"))
            .filter(|p| p.is_file())
            .or_else(|| {
                local
                    .as_ref()
                    .map(|d| d.join("OpenAI/Codex/bin/codex.exe"))
                    .filter(|p| p.is_file())
            })
            .or_else(|| find_in_path(&["codex.exe", "codex.cmd"]))
            .or_else(|| {
                roaming
                    .as_ref()
                    .map(|d| d.join("npm/codex.cmd"))
                    .filter(|p| p.is_file())
            }),
        "claude_code" => find_in_path(&["claude.exe", "claude.cmd"])
            .or_else(|| {
                home.as_ref()
                    .map(|d| d.join(".local/bin/claude.exe"))
                    .filter(|p| p.is_file())
            })
            .or_else(|| {
                roaming
                    .as_ref()
                    .map(|d| d.join("npm/claude.cmd"))
                    .filter(|p| p.is_file())
            }),
        "gemini_cli" => find_in_path(&["gemini.cmd", "gemini.exe"]).or_else(|| {
            roaming
                .as_ref()
                .map(|d| d.join("npm/gemini.cmd"))
                .filter(|p| p.is_file())
        }),
        "open" => find_in_path(&["opencode.exe", "opencode.cmd"]).or_else(|| {
            roaming
                .as_ref()
                .map(|d| d.join("npm/opencode.cmd"))
                .filter(|p| p.is_file())
        }),
        _ => None,
    }
}

fn cli_login_args(app: &str) -> &'static [&'static str] {
    match app {
        "codex" => &["login"], // Automatic localhost callback — zero manual code!
        "claude_code" => &["auth", "login"],
        "gemini_cli" => &[],
        "open" => &["auth", "login"],
        _ => &[],
    }
}

fn pump_output<Rd: std::io::Read>(source: Rd, app: &str, profile: &str, opened: Arc<AtomicBool>) {
    let mut buffer = Vec::new();
    let mut reader = BufReader::new(source);
    loop {
        buffer.clear();
        if !matches!(reader.read_until(b'\n', &mut buffer), Ok(n) if n > 0) {
            break;
        }
        let _ = std::io::stdout().write_all(&buffer);
        if let Some(url) = extract_allowed_url(app, &String::from_utf8_lossy(&buffer)) {
            if !opened.swap(true, Ordering::SeqCst) {
                let _ = google::browse(profile, &url);
            }
        }
    }
}

pub fn terminal_login(app: &str, profile: &str) -> bool {
    use windows_sys::Win32::System::Console::AllocConsole;
    if !matches!(app, "codex" | "claude_code" | "gemini_cli" | "open") {
        return false;
    }
    if google::check_profile(profile).is_err() || unsafe { AllocConsole() } == 0 {
        return false;
    }
    let Some(exe) = find_cli(app) else {
        println!("Orbit: Chua cai dat CLI chinh thuc cho {app}. Dang mo trang dang nhap Chrome...");
        let _ = google::browse(profile, login_web_url(app));
        return false;
    };
    let Ok(input) = fs::File::open("CONIN$") else {
        return false;
    };
    println!(
        "Orbit | Dang nhap {app} qua Chrome ({profile})\nHoan tat xac thuc tren trinh duyet Chrome vua mo.\n"
    );
    let args = cli_login_args(app);
    let is_cmd = exe
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let mut cmd = if is_cmd {
        let mut c = Command::new("cmd.exe");
        c.arg("/C").arg(&exe).args(args);
        c
    } else {
        let mut c = Command::new(&exe);
        c.args(args);
        c
    };
    let Ok(mut child) = cmd
        .stdin(input)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
    else {
        return false;
    };
    let opened = Arc::new(AtomicBool::new(false));
    let other = opened.clone();
    let app_owned = app.to_owned();
    let app_owned2 = app.to_owned();
    let profile_owned = profile.to_owned();
    let profile_owned2 = profile.to_owned();
    let err = child.stderr.take().unwrap();
    let out = child.stdout.take().unwrap();
    std::thread::scope(|s| {
        s.spawn(move || pump_output(err, &app_owned, &profile_owned, other));
        pump_output(out, &app_owned2, &profile_owned2, opened);
    });
    child.wait().is_ok_and(|exit| exit.success())
}

async fn run_auto_callback_cli(exe: &Path, home: &Path, app: &str, profile: &str) -> R<()> {
    let args = cli_login_args(app);
    let is_cmd = exe
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("cmd") || e.eq_ignore_ascii_case("bat"));
    let mut cmd = if is_cmd {
        let mut c = tokio::process::Command::new("cmd.exe");
        c.arg("/C").arg(exe).args(args);
        c
    } else {
        let mut c = tokio::process::Command::new(exe);
        c.args(args);
        c
    };
    cmd.current_dir(home)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(0x08000000)
        .kill_on_drop(true);
    let mut child = cmd
        .spawn()
        .map_err(|_| "Không khởi chạy được CLI đăng nhập tự động.")?;

    let opened = Arc::new(AtomicBool::new(false));
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();

    fn spawn_pump<S: tokio::io::AsyncRead + Unpin + Send + 'static>(
        stream: S,
        opened: Arc<AtomicBool>,
        app_id: String,
        prof: String,
    ) {
        tokio::spawn(async move {
            let mut lines = AsyncBufReader::new(stream).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(url) = extract_allowed_url(&app_id, &line) {
                    if !opened.swap(true, Ordering::SeqCst) {
                        let _ = google::browse(&prof, &url);
                    }
                }
            }
        });
    }

    if let Some(out) = stdout {
        spawn_pump(out, opened.clone(), app.to_owned(), profile.to_owned());
    }
    if let Some(err) = stderr {
        spawn_pump(err, opened.clone(), app.to_owned(), profile.to_owned());
    }

    match tokio::time::timeout(Duration::from_secs(180), child.wait()).await {
        Ok(Ok(status)) if status.success() => Ok(()),
        Ok(_) => Err("Quá trình đăng nhập gặp lỗi.".into()),
        Err(_) => {
            let _ = child.kill().await;
            Err("Hết thời gian chờ xác nhận trên Chrome (180s).".into())
        }
    }
}

#[tauri::command]
pub async fn prepare_codex() -> R<()> {
    if find_cli("codex").is_some() {
        return Ok(());
    }
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    codex_install::install(&dir).await.map(|_| ())
}

#[tauri::command]
pub async fn account_overview() -> R<Value> {
    let home = folder("USERPROFILE")?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    tauri::async_runtime::spawn_blocking(move || {
        let book = read_book(&dir)?;
        let mut response = json!({});
        for app in ["codex", "claude_code", "claude", "gemini_cli", "open"] {
            response[app] = sanitize_response(app, &home, &book, "");
        }
        Ok(response)
    })
    .await
    .map_err(|_| "Cannot load dashboard.")?
}

#[tauri::command]
pub async fn app_accounts(
    window: tauri::Window,
    app: String,
    op: String,
    id: String,
    label: String,
    profile: String,
) -> R<Value> {
    let home = folder("USERPROFILE")?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    if !profile.is_empty() && matches!(op.as_str(), "save_card" | "capture") {
        google::check_profile(&profile)?;
    }
    let _guard = session_guard(&dir)?;
    let action = async { app_accounts_at(&home, &dir, &app, &op, &id, &label, &profile) };
    if op == "switch" {
        switch_target(&read_book(&dir)?, &app, &id)?;
        desktop::change(window, &app, action).await
    } else {
        action.await
    }
}

#[tauri::command]
pub fn open_app_chrome(app: String, profile: String) -> R<()> {
    if !matches!(
        app.as_str(),
        "codex" | "claude" | "claude_code" | "gemini_cli" | "open" | "agy"
    ) {
        return Err("Ứng dụng không hợp lệ.".into());
    }
    google::browse(&profile, login_web_url(&app))
}

fn fresh_login(app: &str, files: &SessionFiles, previous: Option<&SessionFiles>) -> bool {
    let key = match app {
        "claude_code" => "credentials.json",
        "gemini_cli" => "oauth_creds.json",
        "open" => "auth.json",
        _ => return false,
    };
    let Some(Some(raw)) = files.get(key) else {
        return false;
    };
    if previous.and_then(|old| old.get(key)) == files.get(key) {
        return false;
    }
    let Ok(auth) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    match app {
        "claude_code" => auth["claudeAiOauth"]["accessToken"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "gemini_cli" => ["access_token", "refresh_token"]
            .iter()
            .any(|k| auth[*k].as_str().is_some_and(|s| !s.is_empty())),
        "open" => auth
            .as_object()
            .is_some_and(|providers| !providers.is_empty()),
        _ => false,
    }
}

#[tauri::command]
pub async fn app_account_login(
    window: tauri::Window,
    app: String,
    profile: String,
    label: String,
) -> R<Value> {
    google::check_profile(&profile)?;
    google::chrome()?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let codex = if app == "codex" && find_cli(&app).is_none() {
        Some(codex_install::install(&dir).await?)
    } else {
        None
    };
    let _guard = session_guard(&dir)?;
    if app == "claude" {
        return login_account(app, profile, label, codex).await;
    }
    let provider = app.clone();
    desktop::change(window, &provider, login_account(app, profile, label, codex)).await
}

async fn login_account(
    app: String,
    profile: String,
    label: String,
    prepared: Option<PathBuf>,
) -> R<Value> {
    if !supports_snapshot(&app) && app != "claude" {
        return Err("Ứng dụng không hợp lệ.".into());
    }
    google::check_profile(&profile)?;
    google::chrome()?;
    let home = folder("USERPROFILE")?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");

    // Other providers keep their existing browser fallback.
    let cli = prepared.or_else(|| find_cli(&app));
    if app == "codex" {
        let exe = match cli {
            Some(path) => path,
            None => codex_install::install(&dir).await?,
        };
        return codex_login::login(&exe, &home, &dir, &profile, &label).await;
    }
    let Some(exe) = cli else {
        google::browse(&profile, login_web_url(&app))?;
        let mut book = read_book(&dir)?;
        let display = if label.trim().is_empty() {
            format!("{app} ({profile})")
        } else {
            label.trim().to_owned()
        };
        let key = slug_id(&display);
        let items = book.apps.entry(app.clone()).or_default();
        if let Some(ex) = items.iter_mut().find(|a| a.id == key) {
            ex.profile = profile.clone();
        } else {
            items.push(AppAccount {
                id: key,
                label: display,
                profile: profile.clone(),
                ..Default::default()
            });
        }
        save_book(&dir, &book)?;
        let msg = if app == "claude" {
            "Đã mở trang đăng nhập Claude trong đúng hồ sơ Chrome đã chọn."
        } else {
            "Máy chưa cài CLI chính thức của ứng dụng này. Orbit đã mở trang đăng nhập Chrome để bạn chuẩn bị tài khoản; sau khi cài CLI, bấm Chuyển để lưu phiên."
        };
        return Ok(sanitize_response(&app, &home, &book, msg));
    };

    if app == "claude" {
        google::browse(&profile, login_web_url(&app))?;
        let book = read_book(&dir)?;
        return Ok(sanitize_response(
            &app,
            &home,
            &book,
            "Đã mở trang đăng nhập Claude trong đúng hồ sơ Chrome đã chọn.",
        ));
    }

    // Confirm the session store is readable before launching authentication.
    let before_login = read_book(&dir)?;
    let (had_live, live_label, _) = detect_live(&home, &app);
    let prev_snapshot = if had_live {
        let key = account_id(&before_login, &app, &live_label);
        let display = before_login
            .apps
            .get(&app)
            .and_then(|items| items.iter().find(|c| c.id == key))
            .map(|c| c.label.as_str())
            .unwrap_or(&live_label);
        app_accounts_at(&home, &dir, &app, "capture", &key, display, "")?;
        Some(capture_files(&home, &app)?)
    } else {
        None
    };

    let auto_callback = app == "claude_code";
    let login_res = if auto_callback {
        // Clear local slot so CLI triggers fresh OAuth WITHOUT calling logout
        if prev_snapshot.is_some() {
            clear_local_auth_files(&home, &app);
        }
        run_auto_callback_cli(&exe, &home, &app, &profile).await
    } else {
        let helper = env::current_exe().map_err(|_| "Không mở được Orbit")?;
        let mut child = tokio::process::Command::new(helper)
            .arg(format!("--orbit-app-login={app}:{profile}"))
            .current_dir(&home)
            .spawn()
            .map_err(|_| "Không mở được cửa sổ đăng nhập CLI.")?;
        child
            .wait()
            .await
            .map_err(|_| "Không nhận được trạng thái đăng nhập CLI.".to_owned())
            .and_then(|exit| {
                exit.success()
                    .then_some(())
                    .ok_or_else(|| "Quá trình đăng nhập gặp lỗi.".to_owned())
            })
    };

    let (now_live, detected_label, _) = detect_live(&home, &app);
    let login_res = login_res.and_then(|_| {
        let (files, _) = capture_files(&home, &app)?;
        if !now_live || !fresh_login(&app, &files, prev_snapshot.as_ref().map(|s| &s.0)) {
            return Err("Chưa hoàn tất đăng nhập (đã giữ lại phiên trước đó).".into());
        }
        Ok(())
    });
    if let Err(error) = login_res {
        // Roll back previous session so user NEVER loses an active login
        if let Some((prev_files, prev_oauth)) = prev_snapshot {
            restore_files(&home, &app, &prev_files, &prev_oauth)?;
        }
        return Err(error);
    }

    let destination = if app == "open" {
        Some(account_id(&before_login, &app, &detected_label))
    } else {
        None
    };
    let final_label =
        if label.trim().is_empty() || (label.contains('@') && detected_label.contains('@')) {
            detected_label
        } else {
            label.trim().to_owned()
        };
    app_accounts_at(
        &home,
        &dir,
        &app,
        "capture",
        &destination.unwrap_or_else(|| slug_id(&final_label)),
        &final_label,
        &profile,
    )
}

#[test]
fn display_only_subscription_claims() {
    let mut account = AppAccount::default();
    account.files.insert("auth.json".into(), Some(json!({
        "tokens": { "id_token": "header.eyJodHRwczovL2FwaS5vcGVuYWkuY29tL2F1dGgiOnsiY2hhdGdwdF9wbGFuX3R5cGUiOiJwbHVzIn19.signature" }
    }).to_string()));
    assert_eq!(detected_plan("codex", &account), Some("Plus"));
    account.files.insert(
        "credentials.json".into(),
        Some(
            json!({
                "claudeAiOauth": { "subscriptionType": "max" }
            })
            .to_string(),
        ),
    );
    assert_eq!(detected_plan("claude_code", &account), Some("Max"));
    account.files.insert(
        "auth.json".into(),
        Some(r#"{"auth_mode":"chatgpt"}"#.into()),
    );
    assert_eq!(detected_plan("codex", &account), None);
    assert_eq!(detected_plan("open", &account), None);
}

#[test]
fn damaged_session_store_blocks_writes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.dat");
    fs::write(&path, b"invalid").unwrap();
    assert!(app_accounts_at(dir.path(), dir.path(), "codex", "save_card", "", "test", "").is_err());
    assert_eq!(fs::read(path).unwrap(), b"invalid");
}

#[test]
fn switch_keeps_previously_unlisted_account() {
    let d = tempfile::tempdir().unwrap();
    let home = d.path().join("home");
    let path = home.join(".codex/auth.json");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    let call = |op, id| app_accounts_at(&home, d.path(), "codex", op, id, "", "");
    fs::write(&path, r#"{"email":"a@example.com"}"#).unwrap();
    call("capture", "").unwrap();
    fs::write(&path, r#"{"email":"b@example.com"}"#).unwrap();
    call("switch", "a@example.com").unwrap();
    assert_eq!(
        call("switch", "b@example.com").unwrap()["active_label"],
        "b@example.com"
    );
}

#[test]
fn login_requires_new_session_data() {
    for (app, key, raw) in [
        (
            "claude_code",
            "credentials.json",
            r#"{"claudeAiOauth":{"accessToken":"test"}}"#,
        ),
        (
            "gemini_cli",
            "oauth_creds.json",
            r#"{"refresh_token":"test"}"#,
        ),
        (
            "open",
            "auth.json",
            r#"{"provider":{"type":"api","key":"test"}}"#,
        ),
    ] {
        let files = SessionFiles::from([(key.into(), Some(raw.into()))]);
        assert!(fresh_login(app, &files, None));
        assert!(!fresh_login(app, &files, Some(&files)));
        assert!(!fresh_login("claude", &files, None));
        for invalid in ["{}", "null", "broken"] {
            let empty = SessionFiles::from([(key.into(), Some(invalid.into()))]);
            assert!(!fresh_login(app, &empty, None));
        }
    }
}
