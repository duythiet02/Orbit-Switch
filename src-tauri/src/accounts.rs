//! Unified multi-app Chrome login & 1-click DPAPI session snapshot vault.
//! Covers Codex, Claude Code, Gemini CLI, OpenCode, and Claude Desktop (Chrome link).
//! Never exports snapshots, never exposes raw tokens to the UI, never touches Electron DBs.
use super::*;
pub mod claude_desktop;
pub mod claude_meter;
mod codex_install;
mod codex_login;
pub mod codex_quota;
pub mod codex_resume;
pub(crate) mod codex_session;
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
    pub live_plan: String,
    #[serde(default)]
    pub manual_plan: String,
    #[serde(default)]
    pub captured_at: u64,
    #[serde(default)]
    pub sync_pending: bool,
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
    let trimmed = input.trim();
    let has_non_ascii = !trimmed.is_ascii();
    let clean: String = trimmed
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
    let base = clean.trim_matches('-');
    if !has_non_ascii && !base.is_empty() {
        return base.chars().take(120).collect();
    }
    let digest = format!("{:x}", Sha256::digest(trimmed.to_lowercase().as_bytes()));
    let suffix = &digest[..6];
    if base.is_empty() {
        suffix.to_owned()
    } else {
        let prefix: String = base.chars().take(113).collect();
        format!("{prefix}-{suffix}")
    }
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
    // CLI color sequences, OSC-8 hyperlinks and terminal tree borders can touch the URL.
    let line = line.replace('\x1b', " ");
    for token in line.split_whitespace() {
        let cleaned = token
            .trim_start_matches(|c: char| matches!(c, '[' | ';' | 'm' | ']' | '0'..='9'))
            .trim_start_matches(['│', '└', '├', '─', '>']);
        let cleaned = cleaned.split_once("]8;;").map_or(cleaned, |(_, u)| u);
        let trimmed = cleaned.trim_matches(|c: char| {
            matches!(c, '"' | '\'' | '<' | '>' | '(' | ')' | ',' | '│' | '.')
        });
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
        if app == "open" {
            let path = url.path().to_ascii_lowercase();
            let looks_auth = path.contains("oauth")
                || path.contains("authorize")
                || path.contains("auth")
                || path.contains("login")
                || path.contains("device")
                || host.starts_with("auth.");
            if !looks_auth {
                continue;
            }
            return Some(url.to_string());
        }
        if allowed_hosts.contains(&host) {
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

pub(crate) fn jwt_claims(token: &str) -> Option<Value> {
    let part = token.split('.').nth(1)?;
    let bytes = decode_base64url(part)?;
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn jwt_email(token: &str) -> Option<String> {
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
        "free"
        | "free-tier"
        | "google ai free"
        | "antigravity starter quota"
        | "antigravity free" => Some("Free"),
        "go" => Some("Go"),
        "plus" | "google ai plus" => Some("Plus"),
        "pro" | "standard-tier" | "gemini code assist standard" | "google ai pro" => Some("Pro"),
        "ultra" | "google ai ultra" => Some("Ultra"),
        "max" => Some("Max"),
        "team" => Some("Team"),
        "business" => Some("Business"),
        "enterprise"
        | "enterprise-tier"
        | "gemini code assist enterprise"
        | "google ai enterprise" => Some("Enterprise"),
        "edu" => Some("Edu"),
        _ => None,
    }
}

pub(crate) fn update_live_plan(dir: &Path, app: &str, id: &str, plan: &str) {
    let Some(canonical) = plan_name(plan) else {
        return;
    };
    let lower = canonical.to_ascii_lowercase();
    let Ok(_guard) = session_guard(dir) else {
        return;
    };
    let Ok(mut book) = read_book(dir) else {
        return;
    };
    let Some(card) = book
        .apps
        .get_mut(app)
        .and_then(|items| items.iter_mut().find(|a| a.id == id))
    else {
        return;
    };
    if card.live_plan != lower || card.plan != lower {
        card.live_plan = lower.clone();
        card.plan = lower;
        let _ = save_book(dir, &book);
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

pub(crate) fn read_opt(p: &Path) -> R<Option<String>> {
    if p.is_symlink() {
        return Err("Không đọc tệp liên kết tượng trưng.".into());
    }
    match fs::read_to_string(p) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(format!("Không đọc được {}", p.display())),
    }
}

pub(crate) fn write_opt(p: &Path, content: &Option<String>) -> R<()> {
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

pub(crate) fn codex_auth_valid(auth: &Value) -> bool {
    let tokens = &auth["tokens"];
    tokens["access_token"]
        .as_str()
        .is_some_and(|s| !s.is_empty())
        && tokens["account_id"].as_str().is_some_and(|s| !s.is_empty())
}

pub(crate) fn jwt_exp_secs(token: &str) -> Option<u64> {
    jwt_claims(token)?["exp"].as_u64()
}

pub(crate) fn gemini_expiry_secs(auth: &Value) -> u64 {
    auth["expiry_date"]
        .as_u64()
        .or_else(|| {
            auth["expiry_date"]
                .as_f64()
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| v as u64)
        })
        .map(|v| if v > 10_000_000_000 { v / 1000 } else { v })
        .unwrap_or(0)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum CodexIdentity {
    Valid {
        workspace: String,
        user_id: Option<String>,
        email: Option<String>,
    },
    Missing,
    Conflict,
}

pub(crate) fn classify_codex_identity(auth: &Value) -> CodexIdentity {
    let tokens = &auth["tokens"];
    let Some(acct) = tokens["account_id"]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
    else {
        // A partial workspace login cannot be treated as a legacy email-only card.
        for token in ["id_token", "access_token"] {
            if let Some(c) = tokens[token].as_str().and_then(jwt_claims) {
                let info = &c["https://api.openai.com/auth"];
                if ["chatgpt_account_id", "chatgpt_user_id", "user_id"]
                    .iter()
                    .any(|k| !info[*k].is_null())
                {
                    return CodexIdentity::Conflict;
                }
            }
        }
        return CodexIdentity::Missing;
    };
    let id_claims = tokens["id_token"].as_str().and_then(jwt_claims);
    let access_claims = tokens["access_token"].as_str().and_then(jwt_claims);
    for claims in [id_claims.as_ref(), access_claims.as_ref()]
        .into_iter()
        .flatten()
    {
        if let Some(jwt_acct) = claims["https://api.openai.com/auth"]["chatgpt_account_id"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if jwt_acct != acct {
                return CodexIdentity::Conflict;
            }
        }
    }
    let id_uid = id_claims.as_ref().and_then(|c| {
        let info = &c["https://api.openai.com/auth"];
        info["chatgpt_user_id"]
            .as_str()
            .or_else(|| info["user_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    let access_uid = access_claims.as_ref().and_then(|c| {
        let info = &c["https://api.openai.com/auth"];
        info["chatgpt_user_id"]
            .as_str()
            .or_else(|| info["user_id"].as_str())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
    });
    if let (Some(a), Some(b)) = (&id_uid, &access_uid) {
        if a != b {
            return CodexIdentity::Conflict;
        }
    }
    let user_id = id_uid.or(access_uid);
    let email = tokens["id_token"].as_str().and_then(jwt_email).or_else(|| {
        auth["email"]
            .as_str()
            .map(str::trim)
            .filter(|s| s.contains('@'))
            .map(str::to_ascii_lowercase)
    });
    CodexIdentity::Valid {
        workspace: acct,
        user_id,
        email,
    }
}

pub(crate) fn codex_identity_parts(
    auth: &Value,
) -> Option<(String, Option<String>, Option<String>)> {
    match classify_codex_identity(auth) {
        CodexIdentity::Valid {
            workspace,
            user_id,
            email,
        } => Some((workspace, user_id, email)),
        CodexIdentity::Missing | CodexIdentity::Conflict => None,
    }
}

pub(crate) fn codex_same_identity(a: &Value, b: &Value) -> bool {
    let (Some((a_acct, a_uid, a_email)), Some((b_acct, b_uid, b_email))) =
        (codex_identity_parts(a), codex_identity_parts(b))
    else {
        return false;
    };
    if a_acct != b_acct {
        return false;
    }
    match (a_uid.as_deref(), b_uid.as_deref()) {
        (Some(au), Some(bu)) => {
            if au != bu {
                return false;
            }
            if let (Some(ae), Some(be)) = (a_email.as_deref(), b_email.as_deref()) {
                return ae.eq_ignore_ascii_case(be);
            }
            true
        }
        _ => match (a_email.as_deref(), b_email.as_deref()) {
            (Some(ae), Some(be)) => ae.eq_ignore_ascii_case(be),
            _ => false,
        },
    }
}

fn codex_last_refresh_secs(auth: &Value) -> u64 {
    auth["last_refresh"]
        .as_str()
        .and_then(router::oauth_pool::parse_rfc3339_unix_secs)
        .unwrap_or(0)
}

pub(crate) fn codex_renewable(auth: &Value) -> bool {
    auth["tokens"]["refresh_token"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty())
}

// Rotation order and lifetime are independent. A shorter-lived token may have
// been issued later. Never replace a renewable session with a partial snapshot.
pub(crate) fn codex_auth_is_newer(candidate: &Value, existing: &Value) -> bool {
    let cand_rt = codex_renewable(candidate);
    let exist_rt = codex_renewable(existing);
    if exist_rt && (!cand_rt || !codex_auth_valid(candidate)) {
        return false;
    }
    let issued = |auth: &Value| {
        auth["tokens"]["access_token"]
            .as_str()
            .and_then(jwt_claims)
            .and_then(|claims| claims["iat"].as_u64())
            .unwrap_or_default()
    };
    for (a, b) in [
        (issued(candidate), issued(existing)),
        (
            codex_last_refresh_secs(candidate),
            codex_last_refresh_secs(existing),
        ),
    ] {
        if a > 0 && b > 0 && a != b {
            return a > b;
        }
    }
    let expiry = |auth: &Value| {
        auth["tokens"]["access_token"]
            .as_str()
            .and_then(jwt_exp_secs)
            .unwrap_or_default()
    };
    (
        expiry(candidate),
        codex_last_refresh_secs(candidate),
        cand_rt,
    ) > (
        expiry(existing),
        codex_last_refresh_secs(existing),
        exist_rt,
    )
}

pub(crate) fn gemini_auth_is_newer(candidate: &Value, existing: &Value) -> bool {
    let cand_exp = gemini_expiry_secs(candidate);
    let exist_exp = gemini_expiry_secs(existing);
    if cand_exp != exist_exp {
        return cand_exp > exist_exp;
    }
    let cand_rt = candidate["refresh_token"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    let exist_rt = existing["refresh_token"]
        .as_str()
        .is_some_and(|s| !s.is_empty());
    cand_rt && !exist_rt
}

const MAX_ACCOUNT_ID_LEN: usize = 120;

fn join_bounded_id(prefix: &str, suffix: &str) -> String {
    let max_prefix = MAX_ACCOUNT_ID_LEN.saturating_sub(suffix.len() + 1);
    let trimmed: String = prefix.chars().take(max_prefix).collect();
    let trimmed = trimmed.trim_matches('-');
    if trimmed.is_empty() {
        suffix.chars().take(MAX_ACCOUNT_ID_LEN).collect()
    } else {
        format!("{trimmed}-{suffix}")
    }
}

fn codex_workspace_slug(
    label: &str,
    ws: &str,
    uid: Option<&str>,
    existing: &[AppAccount],
) -> String {
    let base = slug_id(label);
    if !existing.iter().any(|card| card.id == base) {
        return base;
    }
    let digest = sha2::Sha256::digest(format!("{ws}\0{}", uid.unwrap_or("")).as_bytes());
    let hex = format!("{digest:x}");
    for len in [8usize, 12usize, 16usize] {
        let candidate = join_bounded_id(&base, &hex[..len]);
        if !existing.iter().any(|card| card.id == candidate) {
            return candidate;
        }
    }
    for n in 2..=1024usize {
        let suffix = format!("{}-{n}", &hex[..8]);
        let candidate = join_bounded_id(&base, &suffix);
        if !existing.iter().any(|card| card.id == candidate) {
            return candidate;
        }
    }
    join_bounded_id(&base, &hex[..24])
}

const CODEX_MISMATCH: &str =
    "Phiên Codex thiếu hoặc mâu thuẫn thông tin workspace. Hãy đăng nhập lại trước khi lưu.";

fn compatible_codex_snapshot(old: &Value, new: &Value) -> bool {
    match (classify_codex_identity(old), classify_codex_identity(new)) {
        (CodexIdentity::Valid { .. }, CodexIdentity::Valid { .. }) => codex_same_identity(old, new),
        (CodexIdentity::Missing, CodexIdentity::Missing) => {
            if old == new {
                return true;
            }
            let email = |v: &Value| {
                v["tokens"]["id_token"]
                    .as_str()
                    .and_then(jwt_email)
                    .or_else(|| {
                        v["email"]
                            .as_str()
                            .filter(|e| e.contains('@'))
                            .map(str::to_ascii_lowercase)
                    })
            };
            // Legacy metadata-only changes are safe only with the same credentials.
            email(old).is_some()
                && email(old) == email(new)
                && old["OPENAI_API_KEY"] == new["OPENAI_API_KEY"]
                && ["refresh_token", "access_token"]
                    .iter()
                    .all(|k| old["tokens"][*k] == new["tokens"][*k])
        }
        _ => false,
    }
}

fn codex_card_matches(card: &AppAccount, live: &Value) -> bool {
    match card.files.get("auth.json").and_then(Option::as_deref) {
        None => true,
        Some(raw) => serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
            .is_ok_and(|old| compatible_codex_snapshot(&old, live)),
    }
}

fn codex_account_id(book: &AppAccountBook, auth: &Value, label: &str) -> String {
    let items = book.apps.get("codex").map(Vec::as_slice).unwrap_or(&[]);
    match classify_codex_identity(auth) {
        CodexIdentity::Conflict => String::new(),
        CodexIdentity::Valid {
            workspace, user_id, ..
        } => {
            // Only unused cards can be matched by label alone.
            if let Some(found) = items.iter().find(|card| {
                codex_session::snapshot(card).is_ok_and(|saved| codex_same_identity(&saved, auth))
            }) {
                return found.id.clone();
            }
            if let Some(found) = items.iter().find(|card| {
                !card.files.values().any(Option::is_some) && card.label.eq_ignore_ascii_case(label)
            }) {
                return found.id.clone();
            }
            codex_workspace_slug(label, &workspace, user_id.as_deref(), items)
        }
        CodexIdentity::Missing => {
            let key = account_id(book, "codex", label);
            if items
                .iter()
                .any(|c| c.id == key && !codex_card_matches(c, auth))
            {
                return String::new();
            }
            key
        }
    }
}

fn account_id_for_live(home: &Path, book: &AppAccountBook, app: &str, label: &str) -> String {
    if app == "codex" {
        return read_opt(&home.join(".codex/auth.json"))
            .ok()
            .flatten()
            .and_then(|raw| codex_session::parse(&raw).ok())
            .map(|live| codex_account_id(book, &live, label))
            .unwrap_or_default();
    }
    account_id(book, app, label)
}

fn account_id(book: &AppAccountBook, app: &str, label: &str) -> String {
    if let Some(items) = book.apps.get(app) {
        let found = match app {
            "open" => items.iter().find(|card| {
                card.files
                    .get("auth.json")
                    .and_then(Option::as_deref)
                    .and_then(open_identity)
                    .as_deref()
                    == Some(label)
            }),
            "codex" => items.iter().find(|card| {
                card.files
                    .get("auth.json")
                    .and_then(Option::as_deref)
                    .and_then(|s| {
                        serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok()
                    })
                    .and_then(|v| {
                        v["tokens"]["id_token"]
                            .as_str()
                            .and_then(jwt_email)
                            .or_else(|| v["email"].as_str().map(str::to_owned))
                    })
                    .is_some_and(|e| e.eq_ignore_ascii_case(label))
            }),
            "claude_code" => items.iter().find(|card| {
                card.claude_oauth_account
                    .as_ref()
                    .and_then(|oa| {
                        oa["emailAddress"]
                            .as_str()
                            .or_else(|| oa["displayName"].as_str())
                    })
                    .is_some_and(|e| e.eq_ignore_ascii_case(label))
            }),
            "gemini_cli" => items.iter().find(|card| {
                card.files
                    .get("google_accounts.json")
                    .and_then(Option::as_deref)
                    .and_then(|s| {
                        serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok()
                    })
                    .and_then(|v| v["active"].as_str().map(str::to_owned))
                    .is_some_and(|e| e.eq_ignore_ascii_case(label))
            }),
            _ => None,
        };
        if let Some(card) = found {
            return card.id.clone();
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
fn codex_has_credentials(v: &Value) -> bool {
    let has_api = v["OPENAI_API_KEY"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty());
    let has_tokens = ["access_token", "id_token", "refresh_token"]
        .iter()
        .any(|k| v["tokens"][*k].as_str().is_some_and(|s| !s.is_empty()));
    has_api || has_tokens
}

/// Detect non-secret live account display label and plan without exposing tokens.
pub fn detect_live(home: &Path, app: &str) -> (bool, String, String) {
    match app {
        "codex" => {
            let Ok(Some(raw)) = read_opt(&home.join(".codex/auth.json")) else {
                return (false, String::new(), String::new());
            };
            let Ok(v) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
                return (false, String::new(), String::new());
            };
            let email = v["tokens"]["id_token"]
                .as_str()
                .and_then(jwt_email)
                .or_else(|| {
                    v["email"]
                        .as_str()
                        .filter(|s| !s.trim().is_empty())
                        .map(str::to_ascii_lowercase)
                });
            if !codex_has_credentials(&v) && email.is_none() {
                return (false, String::new(), String::new());
            }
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
            if !has_creds {
                return (false, String::new(), String::new());
            }
            let claude_json = read_opt(&home.join(".claude.json"))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok());
            let credentials = read_opt(&home.join(".claude/.credentials.json"))
                .ok()
                .flatten()
                .and_then(|s| serde_json::from_str(s.trim_start_matches('\u{feff}')).ok())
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
            (true, "Claude Code đã đăng nhập".into(), plan)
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
            .map(|s| s.trim_start_matches('\u{feff}').to_owned())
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
        let content = files.get(key).unwrap_or(&None);
        write_opt(&path, content)?;
    }
    if app == "claude_code" {
        let cfg_path = home.join(".claude.json");
        let existing = read_opt(&cfg_path)?;
        let mut obj: Value = existing
            .as_deref()
            .map(|s| s.trim_start_matches('\u{feff}'))
            .filter(|s| !s.trim().is_empty())
            .map(serde_json::from_str)
            .transpose()
            .map_err(|_| "Tệp ~/.claude.json không hợp lệ")?
            .unwrap_or_else(|| json!({}));
        let map = obj
            .as_object_mut()
            .ok_or("Tệp ~/.claude.json không hợp lệ")?;
        if let Some(oa) = claude_oauth {
            map.insert("oauthAccount".into(), oa.clone());
        } else {
            map.remove("oauthAccount");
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
    if app == "claude_code" {
        let cfg_path = home.join(".claude.json");
        if let Ok(Some(raw)) = read_opt(&cfg_path) {
            if let Ok(mut obj) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                if let Some(map) = obj.as_object_mut() {
                    if map.remove("oauthAccount").is_some() {
                        let _ = write_opt(
                            &cfg_path,
                            &Some(serde_json::to_string_pretty(&obj).unwrap() + "\n"),
                        );
                    }
                }
            }
        }
    }
}

pub(crate) fn read_book(dir: &Path) -> R<AppAccountBook> {
    let mut book = load::<AppAccountBook>(&dir.join("sessions.dat"))?.unwrap_or_default();
    let now = unix_secs();
    for items in book.trash.values_mut() {
        items.retain(|(until, _)| *until > now);
    }
    Ok(book)
}

pub(crate) const SESSION_LOCK_BUSY: &str = "Đang xử lý tài khoản. Hãy đợi thao tác trước hoàn tất.";

pub(crate) fn is_lock_busy_error(err: &str) -> bool {
    err == SESSION_LOCK_BUSY
}

fn session_lock_error(e: std::io::Error) -> &'static str {
    if e.kind() == std::io::ErrorKind::WouldBlock || matches!(e.raw_os_error(), Some(32 | 33)) {
        SESSION_LOCK_BUSY
    } else {
        "Cannot open session lock."
    }
}
pub(crate) fn session_guard(dir: &Path) -> R<fs::File> {
    fs::create_dir_all(dir).map_err(|_| "Cannot open session directory.")?;
    let file = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("sessions.lock"))
        .map_err(session_lock_error)?;
    fs2::FileExt::try_lock_exclusive(&file).map_err(session_lock_error)?;
    Ok(file)
}

pub(crate) fn save_book(dir: &Path, book: &AppAccountBook) -> R<()> {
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
        account_id_for_live(home, book, app, &active_label)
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
                    let has_snap = a.files.values().any(Option::is_some);
                    let detected = plan_name(&a.live_plan).or_else(|| {
                        if matches!(app, "codex" | "claude_code")
                            && a.id == active_id
                            && !live_plan.is_empty()
                        {
                            plan_name(&live_plan)
                                .or_else(|| (live_plan == "api_key").then_some("api_key"))
                        } else {
                            detected_plan(app, a)
                        }
                    });
                    let plan = if matches!(app, "codex" | "claude_code" | "gemini_cli") {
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

#[test]
fn live_plan_overrides_stale_jwt_without_touching_manual_plan() {
    use base64::Engine;
    let tmp = tempfile::tempdir().unwrap();
    let claims = json!({
        "email": "user@example.com",
        "https://api.openai.com/auth": {
            "chatgpt_plan_type": "plus"
        }
    });
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
    let jwt = format!("hdr.{b64}.sig");
    let auth = json!({"tokens":{"id_token":jwt}});
    let mut book = AppAccountBook::default();
    book.apps.insert(
        "codex".into(),
        vec![AppAccount {
            id: "u".into(),
            label: "user@example.com".into(),
            plan: "plus".into(),
            manual_plan: "Pro".into(),
            files: SessionFiles::from([("auth.json".into(), Some(auth.to_string()))]),
            ..Default::default()
        }],
    );
    save_book(tmp.path(), &book).unwrap();
    update_live_plan(tmp.path(), "codex", "u", "team");
    let updated = read_book(tmp.path()).unwrap();
    let res = sanitize_response("codex", tmp.path(), &updated, "");
    assert_eq!(res["list"][0]["detected_plan"], "Team");
    assert_eq!(res["list"][0]["plan"], "team");
    assert_eq!(res["list"][0]["manual_plan"], "Pro");
    assert_eq!(plan_name("standard-tier"), Some("Pro"));
    assert_eq!(plan_name("free-tier"), Some("Free"));
    assert_eq!(plan_name("enterprise-tier"), Some("Enterprise"));
}

#[test]
fn codex_workspace_isolation_and_preserve_live_freshness() {
    use base64::Engine;
    let make_auth = |ws: &str, uid: &str, email: &str, exp: u64, lr: &str, rt: &str| {
        let claims = json!({
            "email": email,
            "exp": exp,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": ws,
                "chatgpt_user_id": uid
            }
        });
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        let jwt = format!("hdr.{b64}.sig");
        json!({
            "last_refresh": lr,
            "tokens": {
                "account_id": ws,
                "access_token": jwt,
                "id_token": jwt,
                "refresh_token": rt
            }
        })
    };
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let dir = tmp.path().join("OrbitDirect");
    fs::create_dir_all(home.join(".codex")).unwrap();

    // Same email across two workspaces must create two distinct cards
    let ws1 = make_auth(
        "ws-personal",
        "u-1",
        "me@example.com",
        200,
        "2026-01-01T00:00:00Z",
        "rt-1",
    );
    let ws2 = make_auth(
        "ws-team999",
        "u-1",
        "me@example.com",
        200,
        "2026-01-01T00:00:00Z",
        "rt-2",
    );
    let mut book = AppAccountBook::default();
    fs::write(home.join(".codex/auth.json"), ws1.to_string()).unwrap();
    preserve_live(&home, &dir, "codex", &mut book, None).unwrap();
    fs::write(home.join(".codex/auth.json"), ws2.to_string()).unwrap();
    preserve_live(&home, &dir, "codex", &mut book, None).unwrap();
    assert_eq!(book.apps["codex"].len(), 2);
    assert_ne!(book.apps["codex"][0].id, book.apps["codex"][1].id);

    // Same exp with newer last_refresh in vault (rotated refresh token) must NOT be downgraded and heals live file
    let ws1_rotated = make_auth(
        "ws-personal",
        "u-1",
        "me@example.com",
        200,
        "2026-01-02T00:00:00Z",
        "rt-new",
    );
    assert!(codex_auth_is_newer(&ws1_rotated, &ws1));
    assert!(!codex_auth_is_newer(&ws1, &ws1_rotated));
    book.apps.get_mut("codex").unwrap()[0]
        .files
        .insert("auth.json".into(), Some(ws1_rotated.to_string()));
    save_book(&dir, &book).unwrap();
    fs::write(home.join(".codex/auth.json"), ws1.to_string()).unwrap();
    preserve_live(&home, &dir, "codex", &mut book, None).unwrap();
    let healed: Value =
        serde_json::from_str(&fs::read_to_string(home.join(".codex/auth.json")).unwrap()).unwrap();
    assert_eq!(healed["tokens"]["refresh_token"], "rt-new");
    let vault_val: Value =
        serde_json::from_str(book.apps["codex"][0].files["auth.json"].as_deref().unwrap()).unwrap();
    assert_eq!(vault_val["tokens"]["refresh_token"], "rt-new");

    // BUG-05: custom card ID ("work") with same email & user_id MUST NOT capture a different workspace
    let tmp2 = tempfile::tempdir().unwrap();
    let home2 = tmp2.path().join("home");
    let dir2 = tmp2.path().join("OrbitDirect");
    fs::create_dir_all(home2.join(".codex")).unwrap();
    let ws_work = make_auth(
        "ws-personal",
        "u-same",
        "shared@example.com",
        300,
        "2026-01-01T00:00:00Z",
        "rt-work",
    );
    let ws_shared_team = make_auth(
        "ws-shared1234-team",
        "u-same",
        "shared@example.com",
        300,
        "2026-01-01T00:00:00Z",
        "rt-team",
    );
    let ws_shared_ent = make_auth(
        "ws-shared1234-ent",
        "u-same",
        "shared@example.com",
        300,
        "2026-01-01T00:00:00Z",
        "rt-ent",
    );
    let mut book2 = AppAccountBook::default();
    book2.apps.insert(
        "codex".into(),
        vec![AppAccount {
            id: "work".into(),
            label: "Work".into(),
            files: SessionFiles::from([("auth.json".into(), Some(ws_work.to_string()))]),
            ..Default::default()
        }],
    );
    save_book(&dir2, &book2).unwrap();

    fs::write(home2.join(".codex/auth.json"), ws_work.to_string()).unwrap();
    assert_eq!(
        account_id_for_live(&home2, &book2, "codex", "shared@example.com"),
        "work"
    );

    // Different workspace with same email & user_id must NOT resolve to "work"
    fs::write(home2.join(".codex/auth.json"), ws_shared_team.to_string()).unwrap();
    let team_id = account_id_for_live(&home2, &book2, "codex", "shared@example.com");
    assert_ne!(team_id, "work");
    // Explicit capture onto "work" with another workspace MUST be rejected
    assert!(app_accounts_at(&home2, &dir2, "codex", "capture", "work", "Work", "").is_err());
    // Implicit capture allocates a separate card for ws_shared_team
    app_accounts_at(&home2, &dir2, "codex", "capture", "", "", "").unwrap();
    // Third workspace sharing the first 10 chars MUST also get its own distinct card
    fs::write(home2.join(".codex/auth.json"), ws_shared_ent.to_string()).unwrap();
    app_accounts_at(&home2, &dir2, "codex", "capture", "", "", "").unwrap();
    let final_book = read_book(&dir2).unwrap();
    assert_eq!(final_book.apps["codex"].len(), 3);
    let ids: std::collections::HashSet<_> = final_book.apps["codex"]
        .iter()
        .map(|c| c.id.as_str())
        .collect();
    assert_eq!(ids.len(), 3);
    assert!(ids.contains("work"));

    // BUG-05: conflicting account_id vs JWT chatgpt_account_id MUST NOT match any existing card
    let conflicting_claims = json!({
        "email": "shared@example.com",
        "exp": 500,
        "https://api.openai.com/auth": {
            "chatgpt_account_id": "ws-jwt-other",
            "chatgpt_user_id": "u-same"
        }
    });
    let conf_b64 =
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(conflicting_claims.to_string());
    let conf_jwt = format!("hdr.{conf_b64}.sig");
    let conflicting = json!({"tokens":{"account_id":"ws-personal","access_token":conf_jwt,"id_token":conf_jwt,"refresh_token":"rt-c"}});
    assert_eq!(
        classify_codex_identity(&conflicting),
        CodexIdentity::Conflict
    );
    fs::write(home2.join(".codex/auth.json"), conflicting.to_string()).unwrap();
    assert!(account_id_for_live(&home2, &final_book, "codex", "shared@example.com").is_empty());
    assert!(app_accounts_at(&home2, &dir2, "codex", "capture", "", "", "").is_err());

    // Neither passive reads nor explicit captures may reassign the old card
    // if an incoming session has lost workspace metadata.
    let unchanged = fs::read(dir2.join("sessions.dat")).unwrap();
    let mut partial = ws_shared_team.clone();
    partial["tokens"]
        .as_object_mut()
        .unwrap()
        .remove("account_id");
    for incoming in [
        partial,
        json!({"email":"shared@example.com","tokens":{"access_token":"different"}}),
    ] {
        fs::write(home2.join(".codex/auth.json"), incoming.to_string()).unwrap();
        assert!(app_accounts_at(&home2, &dir2, "codex", "capture", "work", "Work", "").is_err());
        assert!(app_accounts_at(&home2, &dir2, "codex", "capture", "", "", "").is_err());
        app_accounts_at(&home2, &dir2, "codex", "read", "", "", "").unwrap();
        assert_eq!(fs::read(dir2.join("sessions.dat")).unwrap(), unchanged);
    }

    // BUG-34: long labels >= 120 chars & colliding workspaces never loop and stay <= 120 chars
    for len in [119usize, 120, 121, 500, 1000] {
        let long_label = "a".repeat(len);
        let mut list = vec![AppAccount {
            id: slug_id(&long_label),
            label: long_label.clone(),
            ..Default::default()
        }];
        let id1 = codex_workspace_slug(&long_label, "ws-long-1", Some("u-1"), &list);
        assert!(id1.len() <= MAX_ACCOUNT_ID_LEN && id1 != list[0].id);
        list.push(AppAccount {
            id: id1.clone(),
            label: long_label.clone(),
            ..Default::default()
        });
        let id2 = codex_workspace_slug(&long_label, "ws-long-1", Some("u-1"), &list);
        assert!(id2.len() <= MAX_ACCOUNT_ID_LEN && id2 != list[0].id && id2 != id1);
    }
    let vn = "Tài khoản công ty siêu dài ".repeat(12);
    let vn_list = vec![AppAccount {
        id: slug_id(&vn),
        label: vn.clone(),
        ..Default::default()
    }];
    let vn_next = codex_workspace_slug(&vn, "ws-vn-2", Some("u-vn"), &vn_list);
    assert!(vn_next.len() <= MAX_ACCOUNT_ID_LEN && vn_next != vn_list[0].id);
}

// Persist the outgoing account before replacing its local files.
// Never overwrites a newer vault token with an older live token; heals stale live files from vault when `heal_live` is true.
fn valid_gemini_snapshot(files: &SessionFiles) -> bool {
    files
        .get("oauth_creds.json")
        .and_then(Option::as_deref)
        .and_then(|raw| serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')).ok())
        .is_some_and(|v| {
            ["access_token", "refresh_token", "token"]
                .iter()
                .any(|key| v[*key].as_str().is_some_and(|t| !t.trim().is_empty()))
        })
}

fn preserve_live(
    home: &Path,
    dir: &Path,
    app: &str,
    book: &mut AppAccountBook,
    target: Option<&str>,
) -> R<()> {
    preserve_live_opts(home, dir, app, book, target, true)
}

pub(super) fn preserve_live_opts(
    home: &Path,
    dir: &Path,
    app: &str,
    book: &mut AppAccountBook,
    target: Option<&str>,
    heal_live: bool,
) -> R<()> {
    let observed = if app == "codex" {
        read_opt(&home.join(".codex/auth.json"))?
    } else {
        None
    };
    let (active, label, plan) = detect_live(home, app);
    if !active {
        return Ok(());
    }
    let id = account_id_for_live(home, book, app, &label);
    if app == "codex" && id.is_empty() {
        return if target.is_some() {
            Err("Phiên Codex có thông tin workspace mâu thuẫn.".into())
        } else {
            Ok(())
        };
    }
    if target == Some(id.as_str()) {
        return Ok(());
    }
    let (files, oauth) = capture_files(home, app)?;
    if app == "gemini_cli" && !valid_gemini_snapshot(&files) {
        return if target.is_some() {
            Err("Không lưu được phiên hiện tại.".into())
        } else {
            Ok(())
        };
    }
    if app == "codex" && files.get("auth.json") != Some(&observed) {
        return Err(CODEX_MISMATCH.into());
    }
    if !files.values().any(Option::is_some) {
        return if target.is_some() {
            Err("Không lưu được phiên hiện tại.".into())
        } else {
            Ok(())
        };
    }
    let mut changed = false;
    let items = book.apps.entry(app.to_owned()).or_default();
    let index = if let Some(pos) = items.iter().position(|a| a.id == id) {
        pos
    } else {
        changed = true;
        items.push(AppAccount {
            id,
            label,
            ..Default::default()
        });
        items.len() - 1
    };
    let current = &mut items[index];
    if app == "codex" {
        let auth = files
            .get("auth.json")
            .and_then(Option::as_ref)
            .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
            .ok_or(CODEX_MISMATCH)?;
        if classify_codex_identity(&auth) == CodexIdentity::Conflict
            || !codex_card_matches(current, &auth)
        {
            return Err(CODEX_MISMATCH.into());
        }
    }
    if !changed {
        let existing_raw = match app {
            "codex" => current.files.get("auth.json").and_then(Option::as_deref),
            "gemini_cli" => current
                .files
                .get("oauth_creds.json")
                .and_then(Option::as_deref),
            _ => None,
        };
        let live_raw = match app {
            "codex" => files.get("auth.json").and_then(Option::as_deref),
            "gemini_cli" => files.get("oauth_creds.json").and_then(Option::as_deref),
            _ => None,
        };
        if let (Some(er), Some(lr)) = (existing_raw, live_raw) {
            if let (Ok(exist_v), Ok(live_v)) = (
                serde_json::from_str::<Value>(er.trim_start_matches('\u{feff}')),
                serde_json::from_str::<Value>(lr.trim_start_matches('\u{feff}')),
            ) {
                if app == "codex" {
                    if classify_codex_identity(&live_v) == CodexIdentity::Conflict {
                        return if target.is_some() {
                            Err("Phiên Codex có thông tin workspace mâu thuẫn.".into())
                        } else {
                            Ok(())
                        };
                    }
                    if codex_auth_valid(&exist_v)
                        && codex_identity_parts(&exist_v).is_some()
                        && codex_identity_parts(&live_v).is_some()
                        && !codex_same_identity(&exist_v, &live_v)
                    {
                        return Ok(());
                    }
                    if !codex_auth_is_newer(&live_v, &exist_v) {
                        if heal_live && codex_auth_is_newer(&exist_v, &live_v) {
                            // Vault has a strictly fresher token (e.g. live sync failed after router refresh).
                            if read_opt(&home.join(".codex/auth.json"))? != observed {
                                return Err(CODEX_MISMATCH.into());
                            }
                            write_opt(&home.join(".codex/auth.json"), &Some(er.to_owned()))?;
                            if current.sync_pending {
                                current.sync_pending = false;
                                save_book(dir, book)?;
                            }
                        }
                        return Ok(());
                    }
                } else if app == "gemini_cli" && !gemini_auth_is_newer(&live_v, &exist_v) {
                    if heal_live && gemini_auth_is_newer(&exist_v, &live_v) {
                        write_opt(&home.join(".gemini/oauth_creds.json"), &Some(er.to_owned()))?;
                        if current.sync_pending {
                            current.sync_pending = false;
                            save_book(dir, book)?;
                        }
                    }
                    return Ok(());
                }
            }
        }
        if current.files == files && current.claude_oauth_account == oauth {
            if !plan.is_empty() && current.plan != plan {
                current.plan = plan;
                return save_book(dir, book);
            }
            return Ok(());
        }
    }
    current.sync_pending = false;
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
    let has_snap = target.files.values().any(Option::is_some);
    if !has_snap {
        return Err(
            "Tài khoản này chưa lưu phiên. Hãy bấm Chuyển để đăng nhập tự động qua Chrome lần đầu."
                .into(),
        );
    }
    Ok(target)
}

fn validate_codex_capture(book: &AppAccountBook, key: &str, auth: &Value) -> R<()> {
    if key.is_empty() || classify_codex_identity(auth) == CodexIdentity::Conflict {
        return Err(CODEX_MISMATCH.into());
    }
    let Some(card) = book
        .apps
        .get("codex")
        .and_then(|cards| cards.iter().find(|c| c.id == key))
    else {
        return Ok(());
    };
    if !codex_card_matches(card, auth) {
        return Err(CODEX_MISMATCH.into());
    }
    if let Ok(saved) = codex_session::snapshot(card) {
        if codex_same_identity(&saved, auth)
            && codex_auth_is_newer(&saved, auth)
            && codex_renewable(auth)
        {
            return Err(codex_session::CHANGED.into());
        }
        if codex_renewable(&saved) && (!codex_renewable(auth) || !codex_auth_valid(auth)) {
            return Err(codex_session::INCOMPLETE.into());
        }
    }
    Ok(())
}

fn upsert_capture(book: &mut AppAccountBook, app: &str, snapshot: AppAccount) {
    let items = book.apps.entry(app.to_owned()).or_default();
    if let Some(existing) = items.iter_mut().find(|a| a.id == snapshot.id) {
        existing.label = snapshot.label;
        if !snapshot.profile.is_empty() {
            existing.profile = snapshot.profile;
        }
        if !snapshot.plan.is_empty() {
            existing.plan = snapshot.plan;
        }
        existing.sync_pending = false;
        existing.files = snapshot.files;
        existing.claude_oauth_account = snapshot.claude_oauth_account;
        existing.captured_at = snapshot.captured_at;
    } else {
        items.push(snapshot);
    }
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
            if router::oauth_pool::retry_pending_sync(home, dir, app, &mut book)? {
                notice = "Đã lưu phiên mới. Orbit sẽ thử đồng bộ lại khi đọc danh sách tài khoản."
                    .into();
            } else if supports_snapshot(app) {
                // Codex owns its live auth file. Reading the list can update the
                // vault, but must not roll back a newer Desktop sign-in.
                preserve_live_opts(home, dir, app, &mut book, None, app != "codex")?;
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
            let observed = if app == "codex" {
                read_opt(&home.join(".codex/auth.json"))?
            } else {
                None
            };
            let (has_live, detected_label, plan) = detect_live(home, app);
            if !has_live {
                return Err("Chưa có phiên đăng nhập nào trên máy để lưu.".into());
            }
            let (files, claude_oauth) = capture_files(home, app)?;
            if files.values().all(Option::is_none)
                || (app == "gemini_cli" && !valid_gemini_snapshot(&files))
            {
                return Err("Không tìm thấy tệp phiên để lưu.".into());
            }
            let display = if label.trim().is_empty() {
                detected_label
            } else {
                label.trim().to_owned()
            };
            let key = if id.trim().is_empty() {
                account_id_for_live(home, &book, app, &display)
            } else {
                slug_id(id)
            };
            if app == "codex" {
                let raw = files
                    .get("auth.json")
                    .and_then(Option::as_ref)
                    .ok_or(CODEX_MISMATCH)?;
                let live = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
                    .map_err(|_| CODEX_MISMATCH)?;
                validate_codex_capture(&book, &key, &live)?;
                if Some(raw) != observed.as_ref()
                    || read_opt(&home.join(".codex/auth.json"))? != observed
                {
                    return Err(CODEX_MISMATCH.into());
                }
            }
            if key.is_empty() {
                return Err("Nhãn tài khoản không hợp lệ.".into());
            }
            upsert_capture(
                &mut book,
                app,
                AppAccount {
                    id: key,
                    label: display,
                    profile: profile.to_owned(),
                    plan,
                    captured_at: unix_secs(),
                    files,
                    claude_oauth_account: claude_oauth,
                    ..Default::default()
                },
            );
            save_book(dir, &book)?;
            notice = "Đã lưu phiên mã hóa Windows DPAPI. Lần sau chỉ cần bấm Chuyển.".into();
        }
        "switch" => {
            let target = switch_target(&book, app, id)?.clone();
            let (previous, oauth) = capture_files(home, app)?;
            notice = format!(
                "Đã chuyển sang {} (đã tự động giữ lại phiên tài khoản cũ).",
                target.label
            );
            if app == "codex" {
                let live = previous.get("auth.json").ok_or(codex_session::INCOMPLETE)?;
                let mut chosen = target
                    .files
                    .get("auth.json")
                    .ok_or(codex_session::INCOMPLETE)?;
                let mut switching_to = Some(target.id.as_str());
                if let Some(raw) = live {
                    let active = codex_session::parse(raw)?;
                    if codex_card_matches(&target, &active)
                        && codex_auth_valid(&active)
                        && account_id_for_live(home, &book, app, &target.label) == target.id
                    {
                        let saved = codex_session::snapshot(&target)?;
                        if !codex_auth_is_newer(&saved, &active) {
                            chosen = live;
                            switching_to = None;
                            notice.clear();
                        }
                    }
                }
                preserve_live_opts(home, dir, app, &mut book, switching_to, false)?;
                return codex_session::activate(home, dir, &book, live, chosen, &notice, || Ok(()));
            }
            preserve_live(home, dir, app, &mut book, Some(&target.id))?;
            if let Err(error) =
                restore_files(home, app, &target.files, &target.claude_oauth_account)
            {
                restore_files(home, app, &previous, &oauth).map_err(|_| {
                    "Không khôi phục được phiên cũ. Hãy kiểm tra tài khoản đã lưu trước khi tiếp tục."
                })?;
                return Err(error);
            }
            // Another client can refresh its own credentials while Orbit is open.
            // Report a conflict instead of overwriting that newer write or claiming success.
            let (written, written_oauth) = capture_files(home, app)?;
            if written.iter().any(|(key, value)| {
                value.as_ref() != target.files.get(key).and_then(Option::as_ref)
            }) || written_oauth != target.claude_oauth_account
            {
                return Err("Phiên đã thay đổi trong lúc chuyển. Hãy làm mới để kiểm tra tài khoản đang dùng.".into());
            }
        }
        "remove" => {
            let key = slug_id(id);
            let (live, label, _) = detect_live(home, app);
            if live && account_id_for_live(home, &book, app, &label) == key {
                return Err("Không thể gỡ tài khoản đang dùng.".into());
            }
            let items = book.apps.get_mut(app).ok_or("Không tìm thấy tài khoản.")?;
            let index = items
                .iter()
                .position(|a| a.id == key)
                .ok_or("Không tìm thấy tài khoản.")?;
            let removed = items.remove(index);
            let bin = book.trash.entry(app.to_owned()).or_default();
            if bin.iter().any(|(_, a)| a.id == key) {
                return Err("Một bản sao trước đó vẫn còn trong thùng rác.".into());
            }
            bin.push((unix_secs() + 7 * 86400, removed));
            save_book(dir, &book)?;
        }
        "restore" => {
            let items = book.apps.entry(app.to_owned()).or_default();
            if items.iter().any(|a| a.id == id) {
                return Err("Tài khoản đã tồn tại. Khôi phục sẽ ghi đè bản hiện có.".into());
            }
            let bin = book.trash.get_mut(app).ok_or("Bản sao lưu đã hết hạn.")?;
            let index = bin
                .iter()
                .position(|(_, a)| a.id == id)
                .ok_or("Bản sao lưu đã hết hạn.")?;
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
        return Err("Hãy chọn thư mục dự án cục bộ có đường dẫn tuyệt đối.".into());
    }
    let project = fs::canonicalize(&path).map_err(|_| "Không tìm thấy thư mục dự án.")?;
    if !project.is_dir()
        || !matches!(project.components().next(), Some(std::path::Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::VerbatimDisk(_)))
    {
        return Err("Hãy chọn một thư mục cục bộ.".into());
    }
    let text = project.to_string_lossy();
    if let Some(stripped) = text.strip_prefix(r"\\?\") {
        if stripped.len() < 260 {
            return Ok(PathBuf::from(stripped));
        }
    }
    Ok(project)
}
pub(super) fn find_codex_exe() -> Option<PathBuf> {
    find_cli("codex").filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("exe")))
}
async fn codex_binary(dir: &Path) -> R<PathBuf> {
    let exe = match find_codex_exe() {
        Some(exe) => exe,
        None => {
            let file = codex_install::path(dir);
            if !tokio::task::spawn_blocking(move || codex_install::verified(&file))
                .await
                .map_err(|_| "Xác minh CLI thất bại.")??
            {
                return Err("Hãy cài đặt tệp thực thi Codex chính thức trước.".into());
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
        "codex" => {
            if id.is_empty() {
                Ok(vec!["resume".into()])
            } else if codex_resume::history::valid(id) {
                Ok(vec!["resume".into(), id.into()])
            } else {
                Err("Invalid app or conversation ID.".into())
            }
        }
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

#[derive(Serialize, Clone, Debug, PartialEq, Eq)]
pub struct ResumeCandidate {
    pub id: String,
    pub title: String,
    pub path: String,
    pub active: bool,
    pub updated_at: String,
}

fn truncate_chars(raw: &str, max: usize) -> String {
    let cleaned = raw
        .chars()
        .map(|c| {
            if matches!(c, '\r' | '\n' | '\t') {
                ' '
            } else {
                c
            }
        })
        .collect::<String>();
    let mut out = String::new();
    let mut last_space = false;
    for ch in cleaned.trim().chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    if out.chars().count() <= max {
        out
    } else {
        let mut s = out.chars().take(max.saturating_sub(1)).collect::<String>();
        s.push('…');
        s
    }
}

fn parse_workspace_uri(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let first = if trimmed.starts_with('[') {
        serde_json::from_str::<Vec<String>>(trimmed)
            .ok()
            .and_then(|mut v| v.drain(..).find(|s| !s.trim().is_empty()))
    } else {
        Some(trimmed.to_owned())
    };
    let Some(uri) = first else {
        return String::new();
    };
    if uri.len() < 8 || !uri[..8].eq_ignore_ascii_case("file:///") {
        return String::new();
    }
    let rest = &uri[8..];
    let normalized = if rest.len() >= 4
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest[1..4].eq_ignore_ascii_case("%3a")
    {
        format!(
            "file:///{}:{}",
            (rest.as_bytes()[0] as char).to_ascii_uppercase(),
            &rest[4..]
        )
    } else if rest.len() >= 2
        && rest.as_bytes()[0].is_ascii_alphabetic()
        && rest.as_bytes()[1] == b':'
    {
        format!(
            "file:///{}{}",
            (rest.as_bytes()[0] as char).to_ascii_uppercase(),
            &rest[1..]
        )
    } else {
        uri
    };
    let Ok(parsed) = reqwest::Url::parse(&normalized) else {
        return String::new();
    };
    if parsed.scheme() != "file" {
        return String::new();
    }
    let Ok(pb) = parsed.to_file_path() else {
        return String::new();
    };
    let mut s = pb.to_string_lossy().into_owned();
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0].is_ascii_lowercase() && bytes[1] == b':' {
        s.replace_range(0..1, &(bytes[0] as char).to_ascii_uppercase().to_string());
    }
    s
}

fn open_ro_sqlite(path: &Path) -> R<Option<rusqlite::Connection>> {
    if !path.is_file() || path.is_symlink() {
        return Ok(None);
    }
    let conn =
        rusqlite::Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| "Không đọc được dữ liệu lịch sử cục bộ.".to_owned())?;
    let _ = conn.busy_timeout(Duration::from_millis(900));
    Ok(Some(conn))
}

fn fallback_title(title: &str, path: &str, id: &str) -> String {
    let t = truncate_chars(title, 80);
    if !t.is_empty() {
        return t;
    }
    if !path.is_empty() {
        if let Some(name) = Path::new(path).file_name().and_then(|n| n.to_str()) {
            let trimmed = name.trim();
            if !trimmed.is_empty() {
                return truncate_chars(trimmed, 60);
            }
        }
    }
    id.chars().take(8).collect()
}

fn agy_summaries(home: &Path) -> R<Option<rusqlite::Connection>> {
    open_ro_sqlite(&home.join(".gemini/antigravity/conversation_summaries.db"))
}

pub(crate) const AGY_TASKS_UNKNOWN: &str =
    "Đã hoãn chuyển nhanh vì chưa xác minh được trạng thái tác vụ Antigravity. Orbit sẽ tự kiểm tra lại.";
pub(crate) const AGY_TASKS_BUSY: &str =
    "Đã hoãn chuyển nhanh vì Antigravity vẫn ghi nhận tác vụ đang chạy hoặc đang chờ. Orbit sẽ tự kiểm tra lại.";

/// A Desktop hub outlives individual turns. Read only activity flags, including
/// child agents and older conversations omitted from the resume picker.
pub(crate) fn require_agy_idle_tasks(home: &Path) -> R<()> {
    agy_task_check(home, None).map(|_| ())
}

// A native Stop callback still owns its turn until it answers. Only that
// verified top-level turn can be in RUNNING state during the callback.
pub(crate) fn agy_task_check(home: &Path, stopping: Option<&str>) -> R<Option<String>> {
    let mut conn = agy_summaries(home)
        .map_err(|_| AGY_TASKS_UNKNOWN)?
        .ok_or(AGY_TASKS_UNKNOWN)?;
    let conn = conn.transaction().map_err(|_| AGY_TASKS_UNKNOWN)?;
    let waiting = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM pragma_table_info('conversation_summaries')
                           WHERE name = 'has_waiting_steps')",
            [],
            |r| r.get::<_, bool>(0),
        )
        .map_err(|_| AGY_TASKS_UNKNOWN)?;
    let waiting_flag = if waiting { "has_waiting_steps" } else { "0" };
    let mut turn = None;
    if let Some(id) = stopping {
        let sql = format!(
            "SELECT last_user_input_time,last_user_input_step_index FROM conversation_summaries
             WHERE conversation_id=?1 AND coalesce(parent_conversation_id,'')=''
             AND nesting_depth=0 AND app_data_dir='antigravity' AND killed=0 AND {waiting_flag}=0
             AND status IN ('CASCADE_RUN_STATUS_RUNNING','CASCADE_RUN_STATUS_IDLE')
             AND not_fully_idle IN (0,1) AND length(last_user_input_time)>0 AND last_user_input_step_index>=0"
        );
        let (time, step): (String, i64) = conn
            .query_row(&sql, [id], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|_| AGY_TASKS_UNKNOWN)?;
        turn = Some(crate::store::hash(&(id, time, step)));
    }
    let filter = if stopping.is_some() {
        " AND conversation_id IS NOT ?1"
    } else {
        ""
    };
    let sql = format!(
        "SELECT status, not_fully_idle, killed, {waiting_flag}
         FROM conversation_summaries WHERE killed IS NOT 1{filter}"
    );
    let mut stmt = conn.prepare(&sql).map_err(|_| AGY_TASKS_UNKNOWN)?;
    let mut rows = stmt
        .query(rusqlite::params_from_iter(stopping))
        .map_err(|_| AGY_TASKS_UNKNOWN)?;
    while let Some(row) = rows.next().map_err(|_| AGY_TASKS_UNKNOWN)? {
        let status = row
            .get_ref(0)
            .map_err(|_| AGY_TASKS_UNKNOWN)?
            .as_str()
            .map_err(|_| AGY_TASKS_UNKNOWN)?;
        let flag = |index: usize| row.get::<_, i64>(index).map_err(|_| AGY_TASKS_UNKNOWN);
        match (status, flag(1)?, flag(2)?, flag(3)?) {
            ("CASCADE_RUN_STATUS_IDLE", 0, 0, 0) => {}
            ("CASCADE_RUN_STATUS_RUNNING", ..) | (_, 1, _, _) | (_, _, _, 1) => {
                return Err(AGY_TASKS_BUSY.into());
            }
            _ => return Err(AGY_TASKS_UNKNOWN.into()),
        }
    }
    Ok(turn)
}

fn scan_agy_candidates(home: &Path) -> R<Vec<ResumeCandidate>> {
    let Some(conn) = agy_summaries(home)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT conversation_id,
                    coalesce(nullif(trim(title),''), nullif(trim(preview),''), ''),
                    coalesce(workspace_uris,''),
                    coalesce(status,''),
                    coalesce(not_fully_idle,0),
                    coalesce(last_modified_time,'')
             FROM conversation_summaries
             WHERE coalesce(parent_conversation_id,'') = ''
               AND coalesce(killed,0) = 0
             ORDER BY (status = 'CASCADE_RUN_STATUS_RUNNING' OR not_fully_idle != 0) DESC,
                      last_modified_time DESC
             LIMIT 30",
        )
        .map_err(|_| "Không đọc được danh sách cuộc trò chuyện Antigravity.".to_owned())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, String>(5)?,
            ))
        })
        .map_err(|_| "Không đọc được danh sách cuộc trò chuyện Antigravity.".to_owned())?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, raw_title, ws_uris, status, nfi, updated_at) = row;
        if resume_args("agy", &id).is_err() {
            continue;
        }
        let path = parse_workspace_uri(&ws_uris);
        let active = status == "CASCADE_RUN_STATUS_RUNNING" || nfi != 0;
        let title = fallback_title(&raw_title, &path, &id);
        out.push(ResumeCandidate {
            id,
            title,
            path,
            active,
            updated_at,
        });
    }
    Ok(out)
}

fn scan_codex_candidates(home: &Path) -> R<Vec<ResumeCandidate>> {
    let codex_home = home.join(".codex");
    let db_path = codex_home.join("state_5.sqlite");
    let Some(conn) = open_ro_sqlite(&db_path)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT id,
                    coalesce(nullif(trim(name),''), nullif(trim(title),''), nullif(trim(preview),''), ''),
                    coalesce(cwd,''),
                    coalesce(updated_at,0)
             FROM threads
             WHERE coalesce(archived,0) = 0
             ORDER BY updated_at DESC
             LIMIT 40",
        )
        .map_err(|_| "Không đọc được danh sách cuộc trò chuyện Codex.".to_owned())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
            ))
        })
        .map_err(|_| "Không đọc được danh sách cuộc trò chuyện Codex.".to_owned())?;
    let mut items: Vec<(bool, i64, ResumeCandidate)> = Vec::new();
    for row in rows.flatten() {
        let (id, raw_title, cwd, updated) = row;
        if !codex_resume::history::valid(&id) {
            continue;
        }
        let active = matches!(codex_resume::platform::held(&codex_home, &id), Ok(true));
        let path = cwd.trim().to_owned();
        let title = fallback_title(&raw_title, &path, &id);
        items.push((
            active,
            updated,
            ResumeCandidate {
                id,
                title,
                path,
                active,
                updated_at: updated.to_string(),
            },
        ));
    }
    items.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    Ok(items.into_iter().take(30).map(|(_, _, c)| c).collect())
}

fn scan_opencode_candidates(home: &Path) -> R<Vec<ResumeCandidate>> {
    let db_path = home
        .join(".local")
        .join("share")
        .join("opencode")
        .join("opencode.db");
    let Some(conn) = open_ro_sqlite(&db_path)? else {
        return Ok(Vec::new());
    };
    let mut stmt = conn
        .prepare(
            "SELECT id,
                    coalesce(nullif(trim(title),''), coalesce(slug,''), ''),
                    coalesce(nullif(trim(directory),''), nullif(trim(path),''), ''),
                    coalesce(time_busy,0),
                    coalesce(time_idle,0),
                    coalesce(time_updated,0)
             FROM session_v2
             WHERE coalesce(parent_id,'') = ''
               AND time_archived IS NULL
             ORDER BY (coalesce(time_busy,0) > coalesce(time_idle,0) AND coalesce(time_busy,0) > 0) DESC,
                      time_updated DESC
             LIMIT 25",
        )
        .map_err(|_| "Không đọc được danh sách phiên OpenCode.".to_owned())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, i64>(5)?,
            ))
        })
        .map_err(|_| "Không đọc được danh sách phiên OpenCode.".to_owned())?;
    let mut out = Vec::new();
    for row in rows.flatten() {
        let (id, raw_title, raw_path, busy, idle, updated) = row;
        if id.trim().is_empty() {
            continue;
        }
        let active = busy > idle && busy > 0;
        let path = raw_path.trim().to_owned();
        let title = fallback_title(&raw_title, &path, &id);
        out.push(ResumeCandidate {
            id,
            title,
            path,
            active,
            updated_at: updated.to_string(),
        });
    }
    Ok(out)
}

fn scan_claude_candidates(home: &Path) -> R<Vec<ResumeCandidate>> {
    use std::io::{Read, Seek, SeekFrom};
    let hist = home.join(".claude").join("history.jsonl");
    if !hist.is_file() || hist.is_symlink() {
        return Ok(Vec::new());
    }
    let Ok(mut file) = fs::File::open(&hist) else {
        return Ok(Vec::new());
    };
    let len = file.metadata().map(|m| m.len()).unwrap_or(0);
    let start = len.saturating_sub(256 * 1024);
    let _ = file.seek(SeekFrom::Start(start));
    let mut buf = Vec::new();
    if file.read_to_end(&mut buf).is_err() {
        return Ok(Vec::new());
    }
    let text = String::from_utf8_lossy(&buf);
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for line in text.lines().rev() {
        let Ok(v) = serde_json::from_str::<Value>(line) else {
            continue;
        };
        let sid = v["sessionId"].as_str().unwrap_or("").trim();
        let project = v["project"].as_str().unwrap_or("").trim();
        if sid.is_empty() || !seen.insert(sid.to_owned()) {
            continue;
        }
        let display = v["display"].as_str().unwrap_or("");
        let title = fallback_title(display, project, sid);
        let updated_at = v["timestamp"]
            .as_u64()
            .map(|n| n.to_string())
            .unwrap_or_default();
        out.push(ResumeCandidate {
            id: sid.to_owned(),
            title,
            path: project.to_owned(),
            active: false,
            updated_at,
        });
        if out.len() >= 20 {
            break;
        }
    }
    Ok(out)
}

#[tauri::command]
pub async fn resume_candidates(app: String) -> R<Vec<ResumeCandidate>> {
    let home = folder("USERPROFILE")?;
    tokio::task::spawn_blocking(move || match app.as_str() {
        "agy" => scan_agy_candidates(&home),
        "codex" => scan_codex_candidates(&home),
        "open" => scan_opencode_candidates(&home),
        "claude_code" => scan_claude_candidates(&home),
        _ => Ok(Vec::new()),
    })
    .await
    .map_err(|_| "Không quét được cuộc trò chuyện cục bộ.".to_owned())?
}

#[cfg(windows)]
mod win_folder_dialog {
    use super::*;
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    const CLSID_FILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xDC1C_5A9C,
        data2: 0xE88A,
        data3: 0x4DDE,
        data4: [0xA5, 0xA1, 0x60, 0xF8, 0x2A, 0x20, 0xAE, 0xF7],
    };
    const IID_IFILE_OPEN_DIALOG: Guid = Guid {
        data1: 0xD57C_7288,
        data2: 0xD4AD,
        data3: 0x4768,
        data4: [0xBE, 0x02, 0x9D, 0x96, 0x95, 0x32, 0xD9, 0x60],
    };
    const IID_ISHELL_ITEM: Guid = Guid {
        data1: 0x4382_6D1E,
        data2: 0xE718,
        data3: 0x42EE,
        data4: [0xBC, 0x55, 0xA1, 0xE2, 0x61, 0xC3, 0x7B, 0xFE],
    };

    const COINIT_APARTMENTTHREADED: u32 = 0x2;
    const COINIT_DISABLE_OLE1DDE: u32 = 0x4;
    const CLSCTX_INPROC_SERVER: u32 = 0x1;
    const FOS_NOCHANGEDIR: u32 = 0x8;
    const FOS_PICKFOLDERS: u32 = 0x20;
    const FOS_FORCEFILESYSTEM: u32 = 0x40;
    const FOS_PATHMUSTEXIST: u32 = 0x800;
    const SIGDN_FILESYSPATH: u32 = 0x8005_8000;
    const HRESULT_CANCELLED: i32 = 0x8007_04C7u32 as i32;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(reserved: *mut c_void, co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CoTaskMemFree(pv: *mut c_void);
    }

    #[link(name = "shell32")]
    extern "system" {
        fn SHCreateItemFromParsingName(
            psz_path: *const u16,
            pbc: *mut c_void,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
    }

    struct ComInit(bool);
    impl Drop for ComInit {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ComPtr(*mut c_void);
    impl ComPtr {
        unsafe fn vtable_fn(&self, index: usize) -> *const c_void {
            let vtbl = *(self.0 as *const *const *const c_void);
            *vtbl.add(index)
        }
    }
    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let release: extern "system" fn(*mut c_void) -> u32 =
                        std::mem::transmute(self.vtable_fn(2));
                    release(self.0);
                }
            }
        }
    }

    struct CoTaskStr(*mut u16);
    impl Drop for CoTaskStr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CoTaskMemFree(self.0 as *mut c_void) };
            }
        }
    }

    pub fn open_folder(hwnd: isize, initial: Option<String>) -> R<Option<String>> {
        unsafe {
            let hr_init = CoInitializeEx(
                std::ptr::null_mut(),
                COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE,
            );
            let _com = if hr_init >= 0 {
                ComInit(true)
            } else if hr_init == RPC_E_CHANGED_MODE {
                ComInit(false)
            } else {
                return Err("Không khởi tạo được hộp thoại chọn thư mục.".into());
            };

            let mut raw_dialog: *mut c_void = std::ptr::null_mut();
            let hr_create = CoCreateInstance(
                &CLSID_FILE_OPEN_DIALOG,
                std::ptr::null_mut(),
                CLSCTX_INPROC_SERVER,
                &IID_IFILE_OPEN_DIALOG,
                &mut raw_dialog,
            );
            if hr_create < 0 || raw_dialog.is_null() {
                return Err("Không mở được hộp thoại chọn thư mục.".into());
            }
            let dialog = ComPtr(raw_dialog);

            let get_options: extern "system" fn(*mut c_void, *mut u32) -> i32 =
                std::mem::transmute(dialog.vtable_fn(10));
            let set_options: extern "system" fn(*mut c_void, u32) -> i32 =
                std::mem::transmute(dialog.vtable_fn(9));
            let mut opts: u32 = 0;
            let _ = get_options(dialog.0, &mut opts);
            let wanted =
                opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST | FOS_NOCHANGEDIR;
            if set_options(dialog.0, wanted) < 0 {
                return Err("Không cấu hình được hộp thoại chọn thư mục.".into());
            }

            if let Some(init) = initial.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let p = Path::new(init);
                if p.is_dir() {
                    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
                    let mut raw_init: *mut c_void = std::ptr::null_mut();
                    let hr_item = SHCreateItemFromParsingName(
                        wide.as_ptr(),
                        std::ptr::null_mut(),
                        &IID_ISHELL_ITEM,
                        &mut raw_init,
                    );
                    if hr_item >= 0 && !raw_init.is_null() {
                        let init_item = ComPtr(raw_init);
                        let set_folder: extern "system" fn(*mut c_void, *mut c_void) -> i32 =
                            std::mem::transmute(dialog.vtable_fn(12));
                        let _ = set_folder(dialog.0, init_item.0);
                    }
                }
            }

            let show: extern "system" fn(*mut c_void, isize) -> i32 =
                std::mem::transmute(dialog.vtable_fn(3));
            let hr_show = show(dialog.0, hwnd);
            if hr_show == HRESULT_CANCELLED {
                return Ok(None);
            }
            if hr_show < 0 {
                return Err("Không thể hiển thị hộp thoại chọn thư mục.".into());
            }

            let get_result: extern "system" fn(*mut c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(dialog.vtable_fn(20));
            let mut raw_item: *mut c_void = std::ptr::null_mut();
            if get_result(dialog.0, &mut raw_item) < 0 || raw_item.is_null() {
                return Ok(None);
            }
            let item = ComPtr(raw_item);

            let get_display_name: extern "system" fn(*mut c_void, u32, *mut *mut u16) -> i32 =
                std::mem::transmute(item.vtable_fn(5));
            let mut raw_path: *mut u16 = std::ptr::null_mut();
            if get_display_name(item.0, SIGDN_FILESYSPATH, &mut raw_path) < 0 || raw_path.is_null()
            {
                return Ok(None);
            }
            let owned_str = CoTaskStr(raw_path);
            let mut len = 0usize;
            while *owned_str.0.add(len) != 0 {
                len += 1;
            }
            let slice = std::slice::from_raw_parts(owned_str.0, len);
            Ok(Some(String::from_utf16_lossy(slice)))
        }
    }
}

#[tauri::command]
pub async fn pick_folder(window: tauri::Window, initial: Option<String>) -> R<Option<String>> {
    let hwnd = window.hwnd().ok().map(|h| h.0 as isize).unwrap_or(0);
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        #[cfg(windows)]
        let res = win_folder_dialog::open_folder(hwnd, initial);
        #[cfg(not(windows))]
        let res: R<Option<String>> = {
            let _ = (hwnd, initial);
            Ok(None)
        };
        let _ = tx.send(res);
    });
    rx.await
        .map_err(|_| "Hộp thoại chọn thư mục đã đóng bất ngờ.".to_owned())?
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
    let tid = "11111111-1111-4111-8111-111111111111";
    assert_eq!(resume_args("codex", tid).unwrap(), ["resume", tid]);
    assert!(resume_args("codex", "--continue").is_err());
    assert!(resume_args("codex", "../secret").is_err());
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
        "gemini_cli" => find_in_path(&["gemini.exe", "gemini.cmd"]).or_else(|| {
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
        let cmd_exe = folder("SystemRoot")
            .map(|r| r.join(r"System32\cmd.exe"))
            .unwrap_or_else(|_| PathBuf::from("cmd.exe"));
        let mut c = Command::new(cmd_exe);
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
        let cmd_exe = folder("SystemRoot")
            .map(|r| r.join(r"System32\cmd.exe"))
            .unwrap_or_else(|_| PathBuf::from("cmd.exe"));
        let mut c = tokio::process::Command::new(cmd_exe);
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
    let _job = child.id().and_then(desktop::KillJob::attach_pid);
    let login_scope = desktop::begin_login();
    let gen = login_scope.gen();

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

    let deadline = tokio::time::sleep(Duration::from_secs(180));
    tokio::pin!(deadline);
    tokio::select! {
        res = child.wait() => match res {
            Ok(status) if status.success() => Ok(()),
            _ => Err("Quá trình đăng nhập gặp lỗi.".into()),
        },
        _ = desktop::wait_login_cancelled(gen) => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err("Đã hủy đăng nhập.".into())
        }
        _ = &mut deadline => {
            let _ = child.kill().await;
            let _ = child.wait().await;
            Err("Hết thời gian chờ xác nhận trên Chrome (180s).".into())
        }
    }
}

#[tauri::command]
pub async fn prepare_codex() -> R<()> {
    if find_codex_exe().is_some() {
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
    let prepared = if app == "codex" && op == "switch" {
        Some(codex_session::prepare_switch(&dir, &id).await?)
    } else {
        None
    };
    // Auto Resume owns its separate idle checks, countdown and Desktop lifecycle.
    let lock = desktop::lock_change()?;
    tauri::async_runtime::spawn_blocking(move || {
        let _lock = lock;
        let _guard = session_guard(&dir)?;
        if let Some(auth) = prepared {
            let book = read_book(&dir)?;
            if codex_session::snapshot(switch_target(&book, "codex", &id)?)? != auth {
                return Err(codex_session::CHANGED.into());
            }
        }
        app_accounts_at(&home, &dir, &app, &op, &id, &label, &profile)
    })
    .await
    .map_err(|_| "Cannot update account.")?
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
    app: String,
    profile: String,
    label: String,
    switch_id: Option<String>,
) -> R<Value> {
    google::check_profile(&profile)?;
    google::chrome()?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let codex = if app == "codex" && find_codex_exe().is_none() {
        Some(codex_install::install(&dir).await?)
    } else {
        None
    };
    let _lock = desktop::lock_change()?;
    let _guard = session_guard(&dir)?;
    login_account(app, profile, label, codex, switch_id.as_deref()).await
}

async fn login_account(
    app: String,
    profile: String,
    label: String,
    prepared: Option<PathBuf>,
    switch_id: Option<&str>,
) -> R<Value> {
    if !supports_snapshot(&app) && app != "claude" {
        return Err("Ứng dụng không hợp lệ.".into());
    }
    google::check_profile(&profile)?;
    google::chrome()?;
    let home = folder("USERPROFILE")?;
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");

    // Other providers keep their existing browser fallback.
    let cli = prepared.or_else(|| {
        if app == "codex" {
            find_codex_exe()
        } else {
            find_cli(&app)
        }
    });
    if app == "codex" {
        let exe = match cli {
            Some(path) => path,
            None => codex_install::install(&dir).await?,
        };
        return codex_login::login(&exe, &home, &dir, &profile, &label, switch_id).await;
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
        if key.is_empty() {
            return Err("Nhãn tài khoản không hợp lệ.".into());
        }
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
            .kill_on_drop(true)
            .spawn()
            .map_err(|_| "Không mở được cửa sổ đăng nhập CLI.")?;
        let _job = child.id().and_then(desktop::KillJob::attach_pid);
        let login_scope = desktop::begin_login();
        let gen = login_scope.gen();
        let deadline = tokio::time::sleep(Duration::from_secs(180));
        tokio::pin!(deadline);
        tokio::select! {
            res = child.wait() => match res {
                Ok(exit) if exit.success() => Ok(()),
                Ok(_) => Err("Quá trình đăng nhập gặp lỗi.".to_owned()),
                Err(_) => Err("Không nhận được trạng thái đăng nhập CLI.".to_owned()),
            },
            _ = desktop::wait_login_cancelled(gen) => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err("Đã hủy đăng nhập.".to_owned())
            }
            _ = &mut deadline => {
                let _ = child.kill().await;
                let _ = child.wait().await;
                Err("Hết thời gian chờ xác nhận trên Chrome (180s).".to_owned())
            }
        }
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

#[test]
fn claude_code_missing_creds_preserves_saved_snapshot() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let dir = tmp.path().join("orbit");
    fs::create_dir_all(home.join(".claude")).unwrap();
    fs::create_dir_all(&dir).unwrap();
    let oa = json!({"emailAddress":"dev@example.com"});
    fs::write(
        home.join(".claude.json"),
        json!({"oauthAccount": oa}).to_string(),
    )
    .unwrap();
    // Without .credentials.json, Claude Code must NOT be detected as live.
    assert!(!detect_live(&home, "claude_code").0);
    let mut book = AppAccountBook::default();
    book.apps.insert(
        "claude_code".into(),
        vec![AppAccount {
            id: "dev@example.com".into(),
            label: "dev@example.com".into(),
            files: SessionFiles::from([(
                "credentials.json".into(),
                Some(r#"{"claudeAiOauth":{"accessToken":"keep-me"}}"#.into()),
            )]),
            claude_oauth_account: Some(oa),
            ..Default::default()
        }],
    );
    save_book(&dir, &book).unwrap();
    preserve_live(&home, &dir, "claude_code", &mut book, Some("other")).unwrap();
    let loaded = read_book(&dir).unwrap();
    assert!(loaded.apps["claude_code"][0].files["credentials.json"]
        .as_deref()
        .is_some_and(|s| s.contains("keep-me")));
}

#[test]
fn slug_id_prevents_vietnamese_collisions_and_empty_ids() {
    assert_eq!(slug_id("user@example.com"), "user@example.com");
    assert_ne!(slug_id("Tài"), slug_id("Tôi"));
    assert!(!slug_id("Ý").is_empty());
    assert!(!slug_id("!!!").is_empty());
}

#[test]
fn account_id_matches_custom_labeled_codex_card() {
    let mut book = AppAccountBook::default();
    book.apps.insert(
        "codex".into(),
        vec![AppAccount {
            id: "work".into(),
            label: "Work".into(),
            files: SessionFiles::from([(
                "auth.json".into(),
                Some(r#"{"email":"work@example.com"}"#.into()),
            )]),
            ..Default::default()
        }],
    );
    assert_eq!(account_id(&book, "codex", "work@example.com"), "work");
}

#[test]
fn parse_workspace_uri_handles_encoded_windows_and_rejects_invalid() {
    assert_eq!(
        parse_workspace_uri(r#"["file:///d%3A/Example%20Workspace/Orbit"]"#),
        r"D:\Example Workspace\Orbit"
    );
    assert_eq!(
        parse_workspace_uri(r#"["file:///C:/Users/Test/D%E1%BB%B1%20%C3%A1n"]"#),
        r"C:\Users\Test\Dự án"
    );
    assert_eq!(parse_workspace_uri("https://example.com/repo"), "");
    assert_eq!(parse_workspace_uri(""), "");
    assert_eq!(parse_workspace_uri("not-a-uri"), "");
}

#[test]
fn resume_scanners_prioritize_active_and_filter_noise() {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();

    // Antigravity scanner
    let agy_dir = home.join(".gemini").join("antigravity");
    fs::create_dir_all(&agy_dir).unwrap();
    let adb = rusqlite::Connection::open(agy_dir.join("conversation_summaries.db")).unwrap();
    adb.execute_batch(
        "CREATE TABLE conversation_summaries (
            conversation_id TEXT PRIMARY KEY,
            title TEXT NOT NULL DEFAULT '',
            preview TEXT NOT NULL DEFAULT '',
            workspace_uris TEXT NOT NULL DEFAULT '',
            status TEXT NOT NULL DEFAULT '',
            parent_conversation_id TEXT NOT NULL DEFAULT '',
            not_fully_idle INTEGER NOT NULL DEFAULT 0,
            killed INTEGER NOT NULL DEFAULT 0,
            last_modified_time TEXT NOT NULL DEFAULT ''
        );",
    )
    .unwrap();
    adb.execute(
        "INSERT INTO conversation_summaries VALUES ('11111111-1111-4111-8111-111111111111','Idle newer','','[\"file:///d%3A/ProjA\"]','CASCADE_RUN_STATUS_IDLE','',0,0,'2026-12-30 15:00:00+00:00')",
        [],
    )
    .unwrap();
    adb.execute(
        "INSERT INTO conversation_summaries VALUES ('22222222-2222-4222-8222-222222222222','Active task','','[\"file:///d%3A/My%20App\"]','CASCADE_RUN_STATUS_RUNNING','',1,0,'2026-12-30 14:00:00+00:00')",
        [],
    )
    .unwrap();
    adb.execute(
        "INSERT INTO conversation_summaries VALUES ('33333333-3333-4333-8333-333333333333','Subagent','','','CASCADE_RUN_STATUS_RUNNING','22222222-2222-4222-8222-222222222222',1,0,'2026-12-30 16:00:00+00:00')",
        [],
    )
    .unwrap();
    adb.execute(
        "INSERT INTO conversation_summaries VALUES ('44444444-4444-4444-8444-444444444444','Killed','','','CASCADE_RUN_STATUS_IDLE','',0,1,'2026-12-30 17:00:00+00:00')",
        [],
    )
    .unwrap();
    drop(adb);
    let agy_items = scan_agy_candidates(home).unwrap();
    assert_eq!(agy_items.len(), 2);
    assert_eq!(agy_items[0].title, "Active task");
    assert!(agy_items[0].active);
    assert_eq!(agy_items[0].path, r"D:\My App");
    assert_eq!(agy_items[1].title, "Idle newer");
    assert!(!agy_items[1].active);

    // Codex scanner
    let codex_dir = home.join(".codex");
    fs::create_dir_all(&codex_dir).unwrap();
    let cdb = rusqlite::Connection::open(codex_dir.join("state_5.sqlite")).unwrap();
    cdb.execute_batch(
        "CREATE TABLE threads (
            id TEXT PRIMARY KEY,
            name TEXT,
            title TEXT,
            preview TEXT,
            cwd TEXT,
            archived INTEGER,
            updated_at INTEGER
        );",
    )
    .unwrap();
    cdb.execute(
        "INSERT INTO threads VALUES ('aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa','','Fallback title','','D:\\Code\\App',0,200)",
        [],
    )
    .unwrap();
    cdb.execute(
        "INSERT INTO threads VALUES ('bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb','Archived','Old','','D:\\Code\\Old',1,300)",
        [],
    )
    .unwrap();
    drop(cdb);
    let codex_items = scan_codex_candidates(home).unwrap();
    assert_eq!(codex_items.len(), 1);
    assert_eq!(codex_items[0].title, "Fallback title");
    assert_eq!(codex_items[0].path, r"D:\Code\App");

    // OpenCode scanner
    let oc_dir = home.join(".local").join("share").join("opencode");
    fs::create_dir_all(&oc_dir).unwrap();
    let odb = rusqlite::Connection::open(oc_dir.join("opencode.db")).unwrap();
    odb.execute_batch(
        "CREATE TABLE session_v2 (
            id TEXT PRIMARY KEY,
            parent_id TEXT,
            title TEXT,
            slug TEXT,
            directory TEXT,
            path TEXT,
            time_busy INTEGER,
            time_idle INTEGER,
            time_updated INTEGER,
            time_archived INTEGER
        );",
    )
    .unwrap();
    odb.execute(
        "INSERT INTO session_v2 VALUES ('ses-idle','','Idle session','s1','D:\\OC\\A','',10,20,500,NULL)",
        [],
    )
    .unwrap();
    odb.execute(
        "INSERT INTO session_v2 VALUES ('ses-busy','','Busy session','s2','D:\\OC\\B','',100,20,400,NULL)",
        [],
    )
    .unwrap();
    drop(odb);
    let oc_items = scan_opencode_candidates(home).unwrap();
    assert_eq!(oc_items.len(), 2);
    assert_eq!(oc_items[0].id, "ses-busy");
    assert!(oc_items[0].active);
    assert_eq!(oc_items[0].path, r"D:\OC\B");
}

#[cfg(test)]
pub(crate) mod session_continuity {
    use super::*;
    use base64::Engine;
    pub(crate) fn sample(exp: u64, updated: &str, refresh: &str) -> Value {
        let info = json!({"email":"example@example.com","exp":exp,"https://api.openai.com/auth":{"chatgpt_user_id":"u1","chatgpt_account_id":"w1"}});
        let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(info.to_string());
        let jwt = format!("test.{payload}.fixture");
        json!({"last_refresh":updated,"tokens":{"id_token":jwt,"access_token":jwt,"account_id":"w1","refresh_token":refresh}})
    }
    pub(crate) fn setup(
        saved: &Value,
        live: &Value,
    ) -> (tempfile::TempDir, PathBuf, PathBuf, String) {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let dir = temp.path().join("OrbitDirect");
        fs::create_dir_all(home.join(".codex")).unwrap();
        let path = home.join(".codex/auth.json");
        fs::write(&path, saved.to_string()).unwrap();
        let mut book = AppAccountBook::default();
        preserve_live(&home, &dir, "codex", &mut book, None).unwrap();
        let id = book.apps["codex"][0].id.clone();
        fs::write(path, live.to_string()).unwrap();
        (temp, home, dir, id)
    }
    pub(crate) fn check_vault(dir: &Path, expected: &Value) {
        let b = read_book(dir).unwrap();
        let v: Value =
            serde_json::from_str(b.apps["codex"][0].files["auth.json"].as_deref().unwrap())
                .unwrap();
        assert!(
            v == *expected,
            "Saved credentials were replaced or not updated"
        );
    }
    #[test]
    fn reading_cards_keeps_newer_rotation_with_shorter_lifetime() {
        let old = sample(2_000_000_000, "2026-01-01T00:00:00Z", "old");
        let live = sample(1_999_999_000, "2026-01-02T00:00:00Z", "new");
        let (_tmp, home, dir, _) = setup(&old, &live);
        app_accounts_at(&home, &dir, "codex", "read", "", "", "").unwrap();
        assert!(
            codex_session::parse(&fs::read_to_string(home.join(".codex/auth.json")).unwrap())
                .unwrap()
                == live,
            "Reading cards rolled the desktop session back"
        );
        check_vault(&dir, &live);
    }
    #[test]
    fn refreshing_same_selected_card_cannot_downgrade_desktop() {
        let old = sample(100, "2026-01-01T00:00:00Z", "old");
        let live = sample(500, "2026-01-02T00:00:00Z", "new");
        let (_tmp, home, dir, id) = setup(&old, &live);
        app_accounts_at(&home, &dir, "codex", "switch", &id, "", "").unwrap();
        assert!(
            codex_session::parse(&fs::read_to_string(home.join(".codex/auth.json")).unwrap())
                .unwrap()
                == live,
            "Switch replaced the fresh desktop session"
        );
        check_vault(&dir, &live);
    }
    #[test]
    fn temporary_access_only_state_does_not_destroy_renewable_session() {
        let saved = sample(100, "2026-01-01T00:00:00Z", "original");
        let live = sample(500, "2026-01-02T00:00:00Z", "");
        let (_tmp, home, dir, _) = setup(&saved, &live);
        app_accounts_at(&home, &dir, "codex", "read", "", "", "").unwrap();
        check_vault(&dir, &saved);
        assert!(
            codex_session::parse(&fs::read_to_string(home.join(".codex/auth.json")).unwrap())
                .unwrap()
                == live
        );
    }

    #[test]
    fn mirror_only_follows_existing_account_and_preserves_logouts() {
        let saved = sample(100, "2026-01-01T00:00:00Z", "old");
        let live = sample(500, "2026-01-02T00:00:00Z", "new");
        let (_tmp, home, dir, _) = setup(&saved, &live);
        let path = home.join(".codex/auth.json");
        let lock = session_guard(&dir).unwrap();
        assert!(codex_session::mirror(&home, &dir).is_err());
        check_vault(&dir, &saved);
        drop(lock);
        codex_session::mirror(&home, &dir).unwrap();
        check_vault(&dir, &live);
        let ciphertext = fs::read(dir.join("sessions.dat")).unwrap();
        let mut other = sample(600, "2026-01-03T00:00:00Z", "other");
        other["tokens"]["account_id"] = json!("unrelated");
        fs::write(&path, other.to_string()).unwrap();
        codex_session::mirror(&home, &dir).unwrap();
        fs::remove_file(&path).unwrap();
        codex_session::mirror(&home, &dir).unwrap();
        assert!(!path.exists());
        assert_eq!(fs::read(dir.join("sessions.dat")).unwrap(), ciphertext);
        check_vault(&dir, &live);
    }

    #[test]
    fn explicit_capture_refuses_to_erase_renewable_credentials() {
        let saved = sample(100, "2026-01-01T00:00:00Z", "old");
        let partial = sample(500, "2026-01-02T00:00:00Z", "");
        let (_tmp, home, dir, id) = setup(&saved, &partial);
        assert!(app_accounts_at(&home, &dir, "codex", "capture", &id, "", "").is_err());
        check_vault(&dir, &saved);
    }
}
