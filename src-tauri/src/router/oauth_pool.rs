//! OAuth Account Pool, smart 429/error classification, single-flight token refresh,
//! upstream protocol builders (Codex ChatGPT & Gemini Cloud Code Assist), and
//! pre-commit SSE stream peeking for zero-interruption failover in Local Router.
use super::*;
use crate::accounts::codex_session as session;
use bytes::BytesMut;
use futures_util::stream::BoxStream;
use std::pin::Pin;
use std::sync::LazyLock;

const CODEX_CLIENT_ID: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
#[cfg(not(test))]
const CODEX_TOKEN_URL: &str = "https://auth.openai.com/oauth/token";
const CODEX_RESPONSES_URL: &str = "https://chatgpt.com/backend-api/codex/responses";
const CODEX_COMPACT_URL: &str = "https://chatgpt.com/backend-api/codex/responses/compact";
const GOOGLE_TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
const GEMINI_LOAD_ASSIST_URL: &str =
    "https://cloudcode-pa.googleapis.com/v1internal:loadCodeAssist";
const GEMINI_BASE_URL: &str = "https://cloudcode-pa.googleapis.com/v1internal";
const MAX_PEEK_BYTES: usize = 512 * 1024;
const QUOTA_FRESH_SECS: u64 = 3600;
const PROJECT_POS_TTL_SECS: u64 = 1800;
const MAX_SSE_EVENT_BYTES: usize = 2 * 1024 * 1024;

#[derive(Serialize, Deserialize, Clone, Copy, Default, Debug, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitKind {
    #[default]
    None,
    QuotaExhausted,
    RateLimitExceeded,
    ModelCapacity,
    AuthFailed,
    VerificationRequired,
    ServerError,
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
pub struct OAuthPoolConfig {
    #[serde(default)]
    pub codex_enabled: bool,
    #[serde(default)]
    pub gemini_enabled: bool,
    #[serde(default)]
    pub preferred_codex_ids: Vec<String>,
    #[serde(default)]
    pub preferred_gemini_ids: Vec<String>,
}

#[derive(Clone)]
pub struct OAuthCandidate {
    pub pool_id: String,
    pub app: String,
    pub account_id: String,
    pub label: String,
    pub model: String,
    pub protocol: String,
    pub auth_json: Value,
    pub remaining_pct: Option<f64>,
    pub plan_rank: u8,
}

static OAUTH_QUOTA_CACHE: LazyLock<Mutex<BTreeMap<String, (u64, f64)>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
static REFRESH_LOCKS: LazyLock<Mutex<BTreeMap<String, Arc<tokio::sync::Mutex<()>>>>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));
type ProjectCache = BTreeMap<String, (u64, String)>;
type SseError = (u16, RateLimitKind, Option<u64>, String);

static GEMINI_PROJECT_CACHE: LazyLock<Mutex<ProjectCache>> =
    LazyLock::new(|| Mutex::new(BTreeMap::new()));

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn record_oauth_quota(app: &str, id: &str, min_remaining_pct: f64) {
    if !min_remaining_pct.is_finite() {
        return;
    }
    let clamped = min_remaining_pct.clamp(0.0, 100.0);
    let key = format!("oauth:{app}:{id}");
    OAUTH_QUOTA_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, (unix_secs(), clamped));
}

pub fn fresh_remaining_pct(pool_id: &str, now_secs: u64) -> Option<f64> {
    let map = OAUTH_QUOTA_CACHE.lock().unwrap_or_else(|e| e.into_inner());
    let &(updated, pct) = map.get(pool_id)?;
    if now_secs >= updated && now_secs - updated <= QUOTA_FRESH_SECS {
        Some(pct)
    } else {
        None
    }
}

fn account_refresh_lock(pool_id: &str) -> Arc<tokio::sync::Mutex<()>> {
    let mut map = REFRESH_LOCKS.lock().unwrap_or_else(|e| e.into_inner());
    map.entry(pool_id.to_owned())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

/// Convert civil date (proleptic Gregorian) to days since Unix epoch (1970-01-01).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = y - if m <= 2 { 1 } else { 0 };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = m as i64 + if m > 2 { -3 } else { 9 };
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Convert Unix timestamp (seconds) to RFC3339 UTC string `YYYY-MM-DDTHH:MM:SSZ`.
pub fn format_rfc3339_utc(secs: u64) -> String {
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = mp + if mp < 10 { 3 } else { -9 };
    let y = y + if mo <= 2 { 1 } else { 0 };
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Pure-Rust RFC3339 parser supporting `YYYY-MM-DDTHH:MM:SS(.frac)?(Z|±HH:MM)`.
pub fn parse_rfc3339_unix_secs(s: &str) -> Option<u64> {
    let s = s.trim();
    if s.len() < 20 || !s.is_ascii() {
        return None;
    }
    let b = s.as_bytes();
    if b[4] != b'-'
        || b[7] != b'-'
        || (b[10] != b'T' && b[10] != b' ')
        || b[13] != b':'
        || b[16] != b':'
    {
        return None;
    }
    let year: i64 = s[0..4].parse().ok()?;
    let month: u32 = s[5..7].parse().ok()?;
    let day: u32 = s[8..10].parse().ok()?;
    let hour: i64 = s[11..13].parse().ok()?;
    let min: i64 = s[14..16].parse().ok()?;
    let sec: i64 = s[17..19].parse().ok()?;
    if !(1..=12).contains(&month)
        || !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&min)
        || !(0..=60).contains(&sec)
    {
        return None;
    }
    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let end = after_dot
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(after_dot.len());
        rest = &after_dot[end..];
    }
    let offset_secs: i64 = if rest == "Z" || rest == "z" {
        0
    } else {
        let tz = rest.strip_prefix('+').or_else(|| rest.strip_prefix('-'))?;
        let sign = if rest.starts_with('-') { -1 } else { 1 };
        let (hh, mm) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (tz[0..2].parse::<i64>().ok()?, tz[3..5].parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<i64>().ok()?, tz[2..4].parse::<i64>().ok()?)
        } else {
            return None;
        };
        if !(0..=23).contains(&hh) || !(0..=59).contains(&mm) {
            return None;
        }
        sign * (hh * 3600 + mm * 60)
    };
    let days = days_from_civil(year, month, day);
    let total = days.checked_mul(86_400)? + hour * 3600 + min * 60 + sec - offset_secs;
    u64::try_from(total).ok()
}

/// Parse durations like `"120s"`, `"2m30s"`, `"1h5m"`, `"1.5s"`, or plain seconds `"90"`.
pub fn parse_delay_secs(s: &str) -> Option<u64> {
    let trimmed = s.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(v) = trimmed.parse::<f64>() {
        return (v.is_finite() && v > 0.0).then_some(v.ceil() as u64);
    }
    let mut total = 0.0f64;
    let mut num_buf = String::new();
    let mut saw_unit = false;
    for ch in trimmed.chars() {
        if ch.is_ascii_digit() || ch == '.' {
            num_buf.push(ch);
        } else if matches!(ch, 'h' | 'm' | 's') {
            if num_buf.is_empty() {
                return None;
            }
            let val: f64 = num_buf.parse().ok()?;
            num_buf.clear();
            let mult = match ch {
                'h' => 3600.0,
                'm' => 60.0,
                _ => 1.0,
            };
            total += val * mult;
            saw_unit = true;
        } else if !ch.is_whitespace() {
            return None;
        }
    }
    if !saw_unit || !num_buf.is_empty() || !total.is_finite() || total <= 0.0 {
        return None;
    }
    Some(total.ceil() as u64)
}

fn find_json_field<'a>(value: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    match value {
        Value::Object(map) => {
            for k in keys {
                if let Some(v) = map.get(*k) {
                    if !v.is_null() {
                        return Some(v);
                    }
                }
            }
            map.values().find_map(|v| find_json_field(v, keys))
        }
        Value::Array(items) => items.iter().find_map(|v| find_json_field(v, keys)),
        _ => None,
    }
}

fn extract_reset_secs(body: &str, now_secs: u64) -> Option<u64> {
    let parsed: Value = serde_json::from_str(body).ok()?;
    if let Some(ts) = find_json_field(&parsed, &["quotaResetTimeStamp", "resets_at", "resetAt"]) {
        if let Some(raw) = ts.as_str() {
            if let Some(target) = parse_rfc3339_unix_secs(raw) {
                if target > now_secs {
                    return Some((target - now_secs).clamp(15, 86_400));
                }
            }
        } else if let Some(target) = ts.as_u64() {
            if target > now_secs {
                return Some((target - now_secs).clamp(15, 86_400));
            }
        }
    }
    if let Some(delay) = find_json_field(
        &parsed,
        &["quotaResetDelay", "reset_after_seconds", "retryDelay"],
    ) {
        if let Some(raw) = delay.as_str() {
            if let Some(secs) = parse_delay_secs(raw) {
                return Some(secs.clamp(15, 86_400));
            }
        } else if let Some(secs) = delay
            .as_u64()
            .or_else(|| delay.as_f64().filter(|v| *v > 0.0).map(|v| v.ceil() as u64))
        {
            return Some(secs.clamp(15, 86_400));
        }
    }
    None
}

/// Classify an upstream failure into a structured kind and optional authoritative cooldown (seconds).
pub fn classify_error(
    status: u16,
    body: &str,
    retry_after_hdr: Option<u64>,
) -> (RateLimitKind, Option<u64>) {
    let lower = body.to_ascii_lowercase();
    let hdr = retry_after_hdr.map(|s| s.clamp(1, 86_400));

    if matches!(status, 401 | 403) {
        let needs_verify = [
            "verification_required",
            "validation_required",
            "captcha",
            "suspended",
            "revoked",
            "appeal",
        ]
        .iter()
        .any(|m| lower.contains(m));
        return if needs_verify {
            (RateLimitKind::VerificationRequired, Some(3600))
        } else {
            (RateLimitKind::AuthFailed, None)
        };
    }

    let explicit_quota = [
        "\"quota_exhausted\"",
        "quota_exhausted",
        "quotaresettimestamp",
        "quotaresetdelay",
        "individual quota reached",
        "check quota",
        "insufficient_quota",
        "exceeded your current quota",
        "usage_limit_reached",
        "usagelimitexceeded",
        "insufficient_credits",
        "insufficient_g1_credits",
        "credits_balance",
    ]
    .iter()
    .any(|m| lower.contains(m));

    if lower.contains("model_capacity") {
        return (RateLimitKind::ModelCapacity, hdr);
    }

    if status == 429 {
        if explicit_quota {
            let reset = extract_reset_secs(body, unix_secs()).or(hdr).or(Some(300));
            return (RateLimitKind::QuotaExhausted, reset);
        }
        // Bare "resource has been exhausted" / "resource_exhausted" without an explicit
        // quota marker is transient rate limiting (TPM/RPM burst), not hard pool depletion.
        return (RateLimitKind::RateLimitExceeded, hdr);
    }

    if matches!(status, 503 | 529) {
        return (RateLimitKind::ModelCapacity, hdr);
    }
    if status == 408 || (500..=599).contains(&status) {
        return (RateLimitKind::ServerError, hdr);
    }
    (RateLimitKind::Unknown, hdr)
}

fn plan_rank(plan: &str) -> u8 {
    match plan.trim().to_ascii_lowercase().as_str() {
        "enterprise" => 6,
        "team" | "business" => 5,
        "ultra" => 4,
        "max" | "pro" => 3,
        "plus" | "go" => 2,
        "free" => 1,
        _ => 0,
    }
}

fn gemini_auth_valid(auth: &Value) -> bool {
    auth["access_token"].as_str().is_some_and(|s| !s.is_empty())
}

pub(crate) fn merge_codex_live(home: &Path, saved: &Value) -> Value {
    let Ok(Some(raw)) = accounts::read_opt(&home.join(".codex/auth.json")) else {
        return saved.clone();
    };
    let Ok(live) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
        return saved.clone();
    };
    if !accounts::codex_auth_valid(&live) {
        return saved.clone();
    }
    if !accounts::codex_same_identity(saved, &live) {
        return saved.clone();
    }
    if accounts::codex_auth_is_newer(&live, saved) {
        live
    } else {
        saved.clone()
    }
}

fn merge_gemini_live(
    home: &Path,
    book: &accounts::AppAccountBook,
    card_id: &str,
    saved: &Value,
) -> Value {
    let (is_live, active_label, _) = accounts::detect_live(home, "gemini_cli");
    if !is_live {
        return saved.clone();
    }
    let matches_active = book
        .apps
        .get("gemini_cli")
        .and_then(|items| items.iter().find(|a| a.id == card_id))
        .and_then(|a| a.files.get("google_accounts.json"))
        .and_then(Option::as_deref)
        .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok())
        .and_then(|v| v["active"].as_str().map(str::to_owned))
        .is_some_and(|e| e.eq_ignore_ascii_case(&active_label));
    if !matches_active {
        return saved.clone();
    }
    let Ok(Some(raw)) = accounts::read_opt(&home.join(".gemini/oauth_creds.json")) else {
        return saved.clone();
    };
    let Ok(live) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
        return saved.clone();
    };
    if gemini_auth_valid(&live) && accounts::gemini_auth_is_newer(&live, saved) {
        live
    } else {
        saved.clone()
    }
}

/// Non-secret metadata for saved OAuth accounts shown in RouterView.
pub fn list_oauth_accounts(dir: &Path) -> Vec<Value> {
    let Ok(book) = accounts::read_book(dir) else {
        return vec![];
    };
    let now = unix_secs();
    let mut out = Vec::new();
    for (app, file_key, validator) in [
        (
            "codex",
            "auth.json",
            accounts::codex_auth_valid as fn(&Value) -> bool,
        ),
        (
            "gemini_cli",
            "oauth_creds.json",
            gemini_auth_valid as fn(&Value) -> bool,
        ),
    ] {
        for card in book.apps.get(app).into_iter().flatten() {
            let Some(raw) = card.files.get(file_key).and_then(Option::as_deref) else {
                continue;
            };
            let Ok(auth) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
                continue;
            };
            if !validator(&auth) {
                continue;
            }
            let pool_id = format!("oauth:{app}:{}", card.id);
            let plan = if !card.manual_plan.is_empty() {
                card.manual_plan.as_str()
            } else {
                card.plan.as_str()
            };
            out.push(json!({
                "pool_id": pool_id,
                "app": app,
                "id": card.id,
                "label": card.label,
                "plan": plan,
                "remaining_pct": fresh_remaining_pct(&pool_id, now),
            }));
        }
    }
    out
}

pub fn expand_oauth_candidates(
    dir: &Path,
    home: &Path,
    spec: &str,
    requested_model: &str,
    reserve_pct: u8,
) -> Vec<OAuthCandidate> {
    let (app, specific_id) = if spec == "oauth:codex" {
        ("codex", None)
    } else if let Some(id) = spec.strip_prefix("oauth:codex:") {
        ("codex", Some(id))
    } else if spec == "oauth:gemini_cli" {
        ("gemini_cli", None)
    } else if let Some(id) = spec.strip_prefix("oauth:gemini_cli:") {
        ("gemini_cli", Some(id))
    } else {
        return vec![];
    };
    let Ok(book) = accounts::read_book(dir) else {
        return vec![];
    };
    let now = unix_secs();
    let file_key = if app == "codex" {
        "auth.json"
    } else {
        "oauth_creds.json"
    };
    let protocol = if app == "codex" { "responses" } else { "genai" };
    let default_model = if !requested_model.is_empty() && !requested_model.starts_with("orbit/") {
        requested_model.to_owned()
    } else if app == "codex" {
        "gpt-5-codex".to_owned()
    } else {
        "gemini-2.5-pro".to_owned()
    };

    let mut list = Vec::new();
    for card in book.apps.get(app).into_iter().flatten() {
        if specific_id.is_some_and(|want| want != card.id) {
            continue;
        }
        let Some(raw) = card.files.get(file_key).and_then(Option::as_deref) else {
            continue;
        };
        let Ok(saved) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) else {
            continue;
        };
        let auth = if app == "codex" {
            let merged = merge_codex_live(home, &saved);
            if !accounts::codex_auth_valid(&merged)
                || accounts::codex_identity_parts(&merged).is_none()
            {
                continue;
            }
            merged
        } else {
            let merged = merge_gemini_live(home, &book, &card.id, &saved);
            if !gemini_auth_valid(&merged) {
                continue;
            }
            merged
        };
        let pool_id = format!("oauth:{app}:{}", card.id);
        let plan = if !card.manual_plan.is_empty() {
            card.manual_plan.as_str()
        } else {
            card.plan.as_str()
        };
        list.push(OAuthCandidate {
            remaining_pct: fresh_remaining_pct(&pool_id, now),
            pool_id,
            app: app.to_owned(),
            account_id: card.id.clone(),
            label: card.label.clone(),
            model: default_model.clone(),
            protocol: protocol.to_owned(),
            auth_json: auth,
            plan_rank: plan_rank(plan),
        });
    }

    if list.is_empty() {
        return list;
    }

    // Apply quota reserve: prefer accounts strictly above reserve (or unknown).
    // If every candidate is below reserve, fall back sorted by highest remaining %.
    if reserve_pct > 0 {
        let thresh = reserve_pct as f64;
        let healthy: Vec<OAuthCandidate> = list
            .iter()
            .filter(|c| c.remaining_pct.is_none_or(|p| p > thresh))
            .cloned()
            .collect();
        if !healthy.is_empty() {
            list = healthy;
        }
    }

    list.sort_by(|a, b| {
        let pa = a.remaining_pct.unwrap_or(50.0);
        let pb = b.remaining_pct.unwrap_or(50.0);
        pb.partial_cmp(&pa)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| b.plan_rank.cmp(&a.plan_rank))
    });
    list
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PersistOutcome {
    SavedAndSynced,
    SavedLiveDeferred,
}

#[derive(Debug, PartialEq, Eq)]
enum LiveSyncOutcome {
    Synced,
    SkippedOtherOrNewer,
    Deferred,
}

fn sync_live_auth_with_retry(
    home: &Path,
    app: &str,
    new_auth: &Value,
    serialized: &str,
    expected_gemini_email: Option<&str>,
) -> LiveSyncOutcome {
    let content = Some(serialized.to_owned());
    for attempt in 0..3u64 {
        let outcome = if app == "codex" {
            let live_path = home.join(".codex/auth.json");
            match accounts::read_opt(&live_path) {
                Ok(None) => return LiveSyncOutcome::SkippedOtherOrNewer,
                Ok(Some(raw)) => {
                    match serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                        Ok(live) => {
                            if !accounts::codex_auth_valid(&live)
                                || accounts::codex_identity_parts(&live).is_none()
                            {
                                return LiveSyncOutcome::Deferred;
                            }
                            // Re-verify exact identity and freshness before every attempt so concurrent switches/refreshes are never overwritten.
                            if !accounts::codex_same_identity(&live, new_auth)
                                || !accounts::codex_auth_is_newer(new_auth, &live)
                            {
                                return LiveSyncOutcome::SkippedOtherOrNewer;
                            }
                            if accounts::read_opt(&live_path).ok().flatten().as_ref() == Some(&raw)
                                && accounts::write_opt(&live_path, &content).is_ok()
                                && accounts::read_opt(&live_path).ok().flatten().as_deref()
                                    == Some(serialized)
                            {
                                LiveSyncOutcome::Synced
                            } else {
                                LiveSyncOutcome::Deferred
                            }
                        }
                        // Corrupt/invalid live JSON MUST NOT be reported as synced (BUG-02).
                        Err(_) => LiveSyncOutcome::Deferred,
                    }
                }
                Err(_) => LiveSyncOutcome::Deferred,
            }
        } else if app == "gemini_cli" {
            let (is_live, active_label, _) = accounts::detect_live(home, "gemini_cli");
            if is_live && (expected_gemini_email.is_none() || !active_label.contains('@')) {
                return LiveSyncOutcome::Deferred;
            }
            if !is_live
                || !expected_gemini_email.is_some_and(|e| e.eq_ignore_ascii_case(&active_label))
            {
                return LiveSyncOutcome::SkippedOtherOrNewer;
            }
            let live_path = home.join(".gemini/oauth_creds.json");
            match accounts::read_opt(&live_path) {
                Ok(None) => return LiveSyncOutcome::SkippedOtherOrNewer,
                Ok(Some(raw)) => {
                    match serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                        Ok(live) => {
                            if !gemini_auth_valid(&live) {
                                return LiveSyncOutcome::Deferred;
                            }
                            if !accounts::gemini_auth_is_newer(new_auth, &live) {
                                return LiveSyncOutcome::SkippedOtherOrNewer;
                            }
                            if accounts::read_opt(&live_path).ok().flatten().as_ref() == Some(&raw)
                                && accounts::write_opt(&live_path, &content).is_ok()
                                && accounts::read_opt(&live_path).ok().flatten().as_deref()
                                    == Some(serialized)
                            {
                                LiveSyncOutcome::Synced
                            } else {
                                LiveSyncOutcome::Deferred
                            }
                        }
                        Err(_) => LiveSyncOutcome::Deferred,
                    }
                }
                Err(_) => LiveSyncOutcome::Deferred,
            }
        } else {
            return LiveSyncOutcome::SkippedOtherOrNewer;
        };
        if matches!(
            outcome,
            LiveSyncOutcome::Synced | LiveSyncOutcome::SkippedOtherOrNewer
        ) {
            return outcome;
        }
        if attempt < 2 {
            std::thread::sleep(Duration::from_millis(50 * (attempt + 1)));
        }
    }
    // Vault copy is already saved and authoritative; preserve_live() will heal the live file later.
    eprintln!("Orbit live auth sync deferred: {app}");
    LiveSyncOutcome::Deferred
}

// Caller holds session_guard. The marker is stored alongside the encrypted
// snapshot, so an app restart or another account's refresh cannot lose it.
pub(crate) fn retry_pending_sync(
    home: &Path,
    dir: &Path,
    app: &str,
    book: &mut accounts::AppAccountBook,
) -> R<bool> {
    let key = match app {
        "codex" => "auth.json",
        "gemini_cli" => "oauth_creds.json",
        _ => return Ok(false),
    };
    let mut changed = false;
    let mut pending = false;
    for card in book
        .apps
        .get_mut(app)
        .into_iter()
        .flatten()
        .filter(|c| c.sync_pending)
    {
        let Some(raw) = card.files.get(key).and_then(Option::as_deref) else {
            pending = true;
            continue;
        };
        let Ok(auth) = serde_json::from_str::<Value>(raw) else {
            pending = true;
            continue;
        };
        let google = card
            .files
            .get("google_accounts.json")
            .and_then(Option::as_deref)
            .and_then(|s| serde_json::from_str::<Value>(s.trim_start_matches('\u{feff}')).ok());
        let email = google.as_ref().and_then(|v| v["active"].as_str());
        if sync_live_auth_with_retry(home, app, &auth, raw, email) == LiveSyncOutcome::Deferred {
            pending = true;
        } else {
            card.sync_pending = false;
            changed = true;
        }
    }
    if changed {
        accounts::save_book(dir, book)?;
    }
    Ok(pending)
}

fn persist_refreshed_auth(
    dir: &Path,
    home: Option<&Path>,
    app: &str,
    account_id: &str,
    file_key: &str,
    new_auth: &Value,
) -> R<PersistOutcome> {
    let mut guard = None;
    for attempt in 0..10u64 {
        match accounts::session_guard(dir) {
            Ok(g) => {
                guard = Some(g);
                break;
            }
            Err(_) if attempt < 9 => {
                std::thread::sleep(Duration::from_millis(50 * (attempt + 1)));
            }
            Err(_) => {
                return Err("Không thể khóa kho phiên để lưu token mới.".into());
            }
        }
    }
    let _guard = guard.ok_or("Không thể khóa kho phiên để lưu token mới.")?;
    persist_locked(dir, home, app, account_id, file_key, new_auth)
}

// The caller must hold sessions.lock through the entire read/modify/write.
fn persist_locked(
    dir: &Path,
    home: Option<&Path>,
    app: &str,
    account_id: &str,
    file_key: &str,
    new_auth: &Value,
) -> R<PersistOutcome> {
    let mut book = accounts::read_book(dir)?;
    let card = book
        .apps
        .get_mut(app)
        .and_then(|items| items.iter_mut().find(|a| a.id == account_id))
        .ok_or("Không tìm thấy thẻ tài khoản để lưu token mới.")?;

    if let Some(raw_existing) = card.files.get(file_key).and_then(Option::as_deref) {
        if let Ok(existing) =
            serde_json::from_str::<Value>(raw_existing.trim_start_matches('\u{feff}'))
        {
            if app == "codex" {
                if accounts::codex_auth_valid(&existing)
                    && accounts::codex_identity_parts(&existing).is_some()
                    && !accounts::codex_same_identity(&existing, new_auth)
                {
                    return Err("Danh tính phiên Codex thay đổi trong khi làm mới token.".into());
                }
                if accounts::codex_auth_is_newer(&existing, new_auth) {
                    return Ok(PersistOutcome::SavedAndSynced);
                }
            } else if app == "gemini_cli" && accounts::gemini_auth_is_newer(&existing, new_auth) {
                return Ok(PersistOutcome::SavedAndSynced);
            }
        }
    }

    let serialized = serde_json::to_string_pretty(new_auth)
        .map_err(|_| "Không thể tuần tự hóa dữ liệu phiên mới.")?;
    card.files.insert(file_key.to_owned(), Some(serialized));
    card.sync_pending = app != "codex" || home.is_some();
    accounts::save_book(dir, &book)?;
    if let Some(home) = home {
        retry_pending_sync(home, dir, app, &mut book)?;
    }
    if book.apps[app]
        .iter()
        .any(|c| c.id == account_id && c.sync_pending)
    {
        return Ok(PersistOutcome::SavedLiveDeferred);
    }
    Ok(PersistOutcome::SavedAndSynced)
}

fn latest_codex_auth(home: &Path, dir: &Path, id: &str, original: &Value) -> R<(Value, bool)> {
    let book = accounts::read_book(dir).map_err(|_| session::RETRY)?;
    let card = book
        .apps
        .get("codex")
        .and_then(|cards| cards.iter().find(|c| c.id == id))
        .ok_or(session::CHANGED)?;
    let saved = session::snapshot(card)?;
    if !accounts::codex_auth_valid(&saved) {
        return Err(session::INCOMPLETE.into());
    }
    if saved != *original && !accounts::codex_same_identity(&saved, original) {
        return Err(session::CHANGED.into());
    }
    let Some(text) =
        accounts::read_opt(&home.join(".codex/auth.json")).map_err(|_| session::RETRY)?
    else {
        return Ok((saved, false));
    };
    let live = session::parse(&text)?;
    if live == saved || accounts::codex_same_identity(&saved, &live) {
        if !accounts::codex_auth_valid(&live) {
            return Err(session::INCOMPLETE.into());
        }
        return Ok((
            if accounts::codex_auth_is_newer(&live, &saved) {
                live
            } else {
                saved
            },
            true,
        ));
    }
    // Two members of one workspace may use different accounts. Require
    // distinct user IDs before treating them as separate token owners.
    if live["tokens"].is_object() {
        let (workspace, live_user, _) =
            accounts::codex_identity_parts(&live).ok_or(session::CHANGED)?;
        let (saved_workspace, saved_user, _) =
            accounts::codex_identity_parts(&saved).ok_or(session::CHANGED)?;
        let distinct = matches!((live_user, saved_user), (Some(a), Some(b)) if a != b);
        if (workspace == saved_workspace && !distinct)
            || (accounts::codex_renewable(&saved)
                && live["tokens"]["refresh_token"] == saved["tokens"]["refresh_token"])
        {
            return Err(session::CHANGED.into());
        }
    }
    Ok((saved, false))
}

fn codex_pair(auth: &Value) -> R<(String, String)> {
    if !accounts::codex_auth_valid(auth)
        || accounts::classify_codex_identity(auth) == accounts::CodexIdentity::Conflict
    {
        return Err(session::INCOMPLETE.into());
    }
    let t = &auth["tokens"];
    Ok((
        t["access_token"]
            .as_str()
            .ok_or(session::INCOMPLETE)?
            .to_owned(),
        t["account_id"]
            .as_str()
            .ok_or(session::INCOMPLETE)?
            .to_owned(),
    ))
}

fn refresh_failure(status: u16, body: &Value) -> &'static str {
    let code = body["error"]["code"]
        .as_str()
        .or_else(|| body["error"].as_str())
        .or_else(|| body["code"].as_str());
    if status == 401
        || (status == 400
            && matches!(
                code,
                Some(
                    "invalid_grant"
                        | "refresh_token_expired"
                        | "refresh_token_revoked"
                        | "refresh_token_reused"
                )
            ))
    {
        session::REJECTED
    } else {
        session::RETRY
    }
}

fn refresh_owned_by_codex(active: bool, running: bool, auth: &Value) -> R<bool> {
    if !active || !running {
        return Ok(false);
    }
    let (access, _) = codex_pair(auth)?;
    if accounts::jwt_exp_secs(&access).is_some_and(|exp| exp <= unix_secs()) {
        return Err(session::MANAGED.into());
    }
    Ok(true)
}

// Once an exchange starts, a cancelled quota view or disconnected router client
// must not drop its result. Keep both the app and vault locks until DPAPI commit.
pub async fn ensure_fresh_codex_token(
    client: &reqwest::Client,
    dir: &Path,
    account_id: &str,
    current_auth: &Value,
) -> R<(String, String)> {
    if !session::expires_soon(current_auth) {
        return codex_pair(current_auth);
    }
    let home = folder("USERPROFILE").map_err(|_| session::RETRY)?;
    refresh_codex_at(
        client,
        dir,
        account_id,
        current_auth,
        home,
        #[cfg(test)]
        None,
    )
    .await
}

async fn refresh_codex_at(
    client: &reqwest::Client,
    dir: &Path,
    account_id: &str,
    current_auth: &Value,
    home: PathBuf,
    #[cfg(test)] local_test: Option<(u16, bool)>,
) -> R<(String, String)> {
    let dir = dir.to_owned();
    let id = account_id.to_owned();
    let original = current_auth.clone();
    let client = client.clone();
    tokio::spawn(async move {
        let lock = account_refresh_lock(&format!("oauth:codex:{id}"));
        let _single = lock.lock().await;
        let _change = tokio::time::timeout(Duration::from_secs(4), updates::APP_CHANGE.lock())
            .await
            .map_err(|_| session::RETRY)?;
        let _guard = accounts::session_guard(&dir).map_err(|_| session::RETRY)?;
        let (mut auth, active) = latest_codex_auth(&home, &dir, &id, &original)?;
        let pair = codex_pair(&auth)?;
        if !session::expires_soon(&auth) {
            return Ok(pair);
        }
        #[cfg(not(test))]
        let (endpoint, running) = (
            CODEX_TOKEN_URL,
            active && desktop::check("codex").await.is_err(),
        );
        #[cfg(test)]
        let (endpoint, running) = match local_test {
            Some((port, running)) => (format!("http://127.0.0.1:{port}/token"), running),
            None => return Err(session::RETRY.into()),
        };
        if refresh_owned_by_codex(active, running, &auth)? {
            return Ok(pair);
        }
        let Some(refresh) = auth["tokens"]["refresh_token"]
            .as_str()
            .filter(|s| !s.trim().is_empty())
        else {
            return if accounts::jwt_exp_secs(&pair.0).is_some_and(|exp| exp <= unix_secs()) {
                Err(session::INCOMPLETE.into())
            } else {
                Ok(pair)
            };
        };
        let resp = client
            .post(endpoint)
            .timeout(Duration::from_secs(20))
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", refresh),
                ("client_id", CODEX_CLIENT_ID),
            ])
            .send()
            .await
            .map_err(|_| session::RETRY)?;
        let status = resp.status();
        let body = resp.json::<Value>().await;
        if !status.is_success() {
            // A client may have renewed the same account independently while
            // this request was in flight. Re-read it before prompting for login.
            let (latest, _) = latest_codex_auth(&home, &dir, &id, &original)?;
            if accounts::codex_auth_is_newer(&latest, &auth) && !session::expires_soon(&latest) {
                return codex_pair(&latest);
            }
            return Err(refresh_failure(status.as_u16(), &body.unwrap_or(Value::Null)).into());
        }
        let body = body.map_err(|_| session::RETRY)?;
        let old = auth.clone();
        let tokens = auth["tokens"].as_object_mut().ok_or(session::INCOMPLETE)?;
        if !body["access_token"]
            .as_str()
            .is_some_and(|s| !s.trim().is_empty())
        {
            return Err(session::RETRY.into());
        }
        for key in ["access_token", "refresh_token", "id_token"] {
            if let Some(value) = body[key].as_str().filter(|s| !s.trim().is_empty()) {
                tokens.insert(key.into(), json!(value));
            }
        }
        auth["last_refresh"] = json!(format_rfc3339_utc(unix_secs()));
        if !accounts::codex_same_identity(&old, &auth) {
            return Err(session::CHANGED.into());
        }
        let fresh = codex_pair(&auth)?;
        // Never copy a backup into a different session or update a Desktop file
        // that changed since the exchange started.
        let sync_home = if active
            && accounts::read_opt(&home.join(".codex/auth.json"))
                .ok()
                .flatten()
                .as_deref()
                .and_then(|v| session::parse(v).ok())
                .as_ref()
                == Some(&old)
        {
            Some(home.as_path())
        } else {
            None
        };
        persist_locked(&dir, sync_home, "codex", &id, "auth.json", &auth)
            .map_err(|_| session::NOT_SAVED)?;
        Ok(fresh)
    })
    .await
    .map_err(|_| session::RETRY.to_owned())?
}

fn gemini_expired(auth: &Value) -> bool {
    let exp = accounts::gemini_expiry_secs(auth);
    exp > 0 && exp <= unix_secs().saturating_add(120)
}

pub async fn ensure_fresh_gemini_token(
    client: &reqwest::Client,
    dir: &Path,
    account_id: &str,
    current_auth: &Value,
) -> R<String> {
    let pool_id = format!("oauth:gemini_cli:{account_id}");
    let lock = account_refresh_lock(&pool_id);
    let _guard = lock.lock().await;

    let mut auth = current_auth.clone();
    if let Ok(book) = accounts::read_book(dir) {
        if let Some(raw) = book
            .apps
            .get("gemini_cli")
            .and_then(|items| items.iter().find(|a| a.id == account_id))
            .and_then(|a| a.files.get("oauth_creds.json"))
            .and_then(Option::as_deref)
        {
            if let Ok(disk) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}')) {
                if gemini_auth_valid(&disk) && accounts::gemini_auth_is_newer(&disk, &auth) {
                    auth = disk;
                }
            }
        }
    }
    let access = auth["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Phiên Gemini CLI thiếu access_token.")?
        .to_owned();
    if !gemini_expired(&auth) {
        return Ok(access);
    }
    let Some(refresh) = auth["refresh_token"].as_str().filter(|s| !s.is_empty()) else {
        return Err("Phiên Gemini CLI đã hết hạn và thiếu refresh_token.".into());
    };
    let (Some(client_id), Some(client_secret)) = (
        auth["client_id"].as_str().filter(|s| !s.is_empty()),
        auth["client_secret"].as_str().filter(|s| !s.is_empty()),
    ) else {
        return Err("Phiên Gemini CLI đã hết hạn và thiếu thông tin OAuth.".into());
    };
    let resp = client
        .post(GOOGLE_TOKEN_URL)
        .timeout(Duration::from_secs(20))
        .form(&[
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh),
            ("client_id", client_id),
            ("client_secret", client_secret),
        ])
        .send()
        .await
        .map_err(|_| "Không làm mới được token Gemini CLI.")?;
    if !resp.status().is_success() {
        return Err("Phiên Gemini CLI hết hạn và không làm mới được token.".into());
    }
    let body: Value = resp
        .json()
        .await
        .map_err(|_| "Phản hồi token Gemini CLI không hợp lệ.")?;
    let new_access = body["access_token"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or("Phản hồi làm mới token Gemini CLI thiếu access_token.")?
        .to_owned();
    if let Some(obj) = auth.as_object_mut() {
        obj.insert("access_token".into(), json!(new_access));
        if let Some(rt) = body["refresh_token"].as_str().filter(|s| !s.is_empty()) {
            obj.insert("refresh_token".into(), json!(rt));
        }
        if let Some(expires_in) = body["expires_in"].as_u64() {
            obj.insert(
                "expiry_date".into(),
                json!((unix_secs().saturating_add(expires_in)) * 1000),
            );
        }
    }
    let persist_dir = dir.to_owned();
    let persist_home = folder("USERPROFILE").ok();
    let persist_id = account_id.to_owned();
    let persist_val = auth.clone();
    tokio::task::spawn_blocking(move || {
        persist_refreshed_auth(
            &persist_dir,
            persist_home.as_deref(),
            "gemini_cli",
            &persist_id,
            "oauth_creds.json",
            &persist_val,
        )
    })
    .await
    .map_err(|_| "Không thể hoàn tất lưu token Gemini CLI mới.".to_owned())??;
    Ok(new_access)
}

fn project_failure(code: u16) -> (u16, RateLimitKind, &'static str) {
    match code {
        401 => (
            401,
            RateLimitKind::AuthFailed,
            "Gemini authentication failed.",
        ),
        403 => (
            403,
            RateLimitKind::VerificationRequired,
            "Gemini project access was denied.",
        ),
        429 => (
            429,
            RateLimitKind::RateLimitExceeded,
            "Gemini project lookup rate limited.",
        ),
        408 | 504 => (
            504,
            RateLimitKind::ServerError,
            "Gemini project lookup timed out.",
        ),
        _ => (
            502,
            RateLimitKind::ServerError,
            "Could not read the Gemini project. Try again.",
        ),
    }
}

fn gemini_project_id(v: &Value) -> Option<&str> {
    let p = &v["cloudaicompanionProject"];
    p.as_str()
        .or_else(|| p["id"].as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

pub async fn resolve_gemini_project(
    client: &reqwest::Client,
    pool_id: &str,
    access_token: &str,
) -> Result<String, (u16, RateLimitKind, &'static str)> {
    let now = unix_secs();
    {
        let cache = GEMINI_PROJECT_CACHE
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Some((exp, project)) = cache.get(pool_id) {
            if now < *exp {
                return Ok(project.clone());
            }
        }
    }
    let resp = client
        .post(GEMINI_LOAD_ASSIST_URL)
        .timeout(Duration::from_secs(15))
        .bearer_auth(access_token)
        .json(&json!({
            "metadata": {
                "ideType": "IDE_UNSPECIFIED",
                "platform": "PLATFORM_UNSPECIFIED",
                "pluginType": "GEMINI"
            }
        }))
        .send()
        .await;
    let response = resp.map_err(|e| project_failure(if e.is_timeout() { 504 } else { 502 }))?;
    if !response.status().is_success() {
        return Err(project_failure(response.status().as_u16()));
    }
    let body = response
        .json::<Value>()
        .await
        .map_err(|e| project_failure(if e.is_timeout() { 504 } else { 502 }))?;
    let project = gemini_project_id(&body)
        .ok_or_else(|| project_failure(502))?
        .to_owned();
    let mut cache = GEMINI_PROJECT_CACHE
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    cache.retain(|_, (expiry, _)| *expiry > now);
    cache.insert(
        pool_id.to_owned(),
        (now + PROJECT_POS_TTL_SECS, project.clone()),
    );
    Ok(project)
}

pub fn build_codex_oauth_request(
    client: &reqwest::Client,
    access_token: &str,
    chatgpt_account_id: &str,
    payload: &Value,
    timeout: Option<Duration>,
) -> reqwest::RequestBuilder {
    let mut body = payload.clone();
    if let Some(obj) = body.as_object_mut() {
        obj.insert("store".into(), json!(false));
        obj.insert("stream".into(), json!(true));
        let has_instructions = obj
            .get("instructions")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_instructions {
            obj.insert(
                "instructions".into(),
                json!("You are a helpful coding assistant."),
            );
        }
    }
    let mut req = client
        .post(CODEX_RESPONSES_URL)
        .bearer_auth(access_token)
        .header("chatgpt-account-id", chatgpt_account_id)
        .header("originator", "codex_cli_rs")
        .header("OpenAI-Beta", "responses=experimental")
        .header("Accept", "text/event-stream")
        .json(&body);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    req
}

pub fn build_codex_oauth_compact_request(
    client: &reqwest::Client,
    access_token: &str,
    chatgpt_account_id: &str,
    payload: &Value,
    timeout: Option<Duration>,
) -> reqwest::RequestBuilder {
    let mut req = client
        .post(CODEX_COMPACT_URL)
        .bearer_auth(access_token)
        .header("chatgpt-account-id", chatgpt_account_id)
        .header("originator", "codex_cli_rs")
        .header("OpenAI-Beta", "responses=experimental")
        .header("Accept", "application/json")
        .json(payload);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    req
}

pub fn build_gemini_oauth_request(
    client: &reqwest::Client,
    access_token: &str,
    project: &str,
    model: &str,
    stream: bool,
    payload: &Value,
    timeout: Option<Duration>,
) -> R<reqwest::RequestBuilder> {
    let clean_model = sanitize_genai_model(model)?;
    let mut inner = payload.clone();
    if let Some(obj) = inner.as_object_mut() {
        obj.remove("model");
    }
    let method = if stream {
        "streamGenerateContent?alt=sse"
    } else {
        "generateContent"
    };
    let wrapped = json!({
        "project": project,
        "model": clean_model,
        "request": inner,
    });
    let mut req = client
        .post(format!("{GEMINI_BASE_URL}:{method}"))
        .bearer_auth(access_token)
        .json(&wrapped);
    if let Some(t) = timeout {
        req = req.timeout(t);
    }
    Ok(req)
}

pub(super) fn find_sse_boundary(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i + 1 < buf.len() {
        if buf[i] == b'\n' && buf[i + 1] == b'\n' {
            return Some((i, i + 2));
        }
        if i + 3 < buf.len()
            && buf[i] == b'\r'
            && buf[i + 1] == b'\n'
            && buf[i + 2] == b'\r'
            && buf[i + 3] == b'\n'
        {
            return Some((i, i + 4));
        }
        i += 1;
    }
    None
}

fn format_gemini_sse_event(raw_event: &str, allow_incomplete_eof: bool) -> Option<String> {
    let mut data_lines = Vec::new();
    let mut other_lines = Vec::new();
    for raw_line in raw_event.split('\n') {
        let line = raw_line.strip_suffix('\r').unwrap_or(raw_line);
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("data:") {
            data_lines.push(rest.strip_prefix(' ').unwrap_or(rest));
        } else {
            other_lines.push(line);
        }
    }
    if data_lines.is_empty() {
        if allow_incomplete_eof || other_lines.is_empty() {
            return None;
        }
        return Some(format!("{}\n\n", other_lines.join("\n")));
    }
    let joined = data_lines.join("\n");
    let trimmed = joined.trim();
    let emitted = if trimmed == "[DONE]" {
        "[DONE]".to_owned()
    } else if let Ok(mut parsed) = serde_json::from_str::<Value>(trimmed) {
        if let Some(inner) = parsed.as_object_mut().and_then(|m| m.remove("response")) {
            serde_json::to_string(&inner).ok()?
        } else {
            serde_json::to_string(&parsed).ok()?
        }
    } else if allow_incomplete_eof {
        return None;
    } else {
        joined
    };
    let mut out = String::new();
    for line in other_lines {
        out.push_str(line);
        out.push('\n');
    }
    for line in emitted.split('\n') {
        out.push_str("data: ");
        out.push_str(line);
        out.push('\n');
    }
    out.push('\n');
    Some(out)
}

/// Stateful SSE unwrapper buffering raw bytes across TCP chunk boundaries so split
/// multibyte UTF-8 characters, CRLF separators, and multiline `data:` JSON frames
/// are decoded only once a complete SSE event arrives.
pub struct GeminiSseUnwrapper {
    buf: Vec<u8>,
}

impl Default for GeminiSseUnwrapper {
    fn default() -> Self {
        Self::new()
    }
}

impl GeminiSseUnwrapper {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn push(&mut self, chunk: &[u8]) -> Result<Option<Bytes>, &'static str> {
        if self.buf.len().saturating_add(chunk.len()) > MAX_SSE_EVENT_BYTES {
            let mut probe =
                Vec::with_capacity(self.buf.len().min(MAX_SSE_EVENT_BYTES) + chunk.len().min(64));
            probe.extend_from_slice(&self.buf);
            let room = MAX_SSE_EVENT_BYTES.saturating_sub(probe.len());
            if room < chunk.len() {
                // Only allow exceeding if chunk completes an existing event below the cap.
                let mut combined = self.buf.clone();
                combined.extend_from_slice(chunk);
                if find_sse_boundary(&combined).is_none_or(|(end, _)| end > MAX_SSE_EVENT_BYTES) {
                    self.buf.clear();
                    return Err("SSE event exceeded maximum buffer size");
                }
            }
        }
        self.buf.extend_from_slice(chunk);
        let mut out = String::new();
        while let Some((end, next_start)) = find_sse_boundary(&self.buf) {
            if end > MAX_SSE_EVENT_BYTES {
                self.buf.clear();
                return Err("SSE event exceeded maximum buffer size");
            }
            let event_bytes: Vec<u8> = self.buf.drain(..next_start).collect();
            let event_slice = &event_bytes[..end];
            if let Ok(event_text) = std::str::from_utf8(event_slice) {
                if let Some(formatted) = format_gemini_sse_event(event_text, false) {
                    out.push_str(&formatted);
                }
            }
        }
        if self.buf.len() > MAX_SSE_EVENT_BYTES {
            self.buf.clear();
            return Err("SSE event exceeded maximum buffer size");
        }
        Ok((!out.is_empty()).then(|| Bytes::from(out)))
    }

    pub fn finish(&mut self) -> Option<Bytes> {
        if self.buf.is_empty() {
            return None;
        }
        let tail = std::mem::take(&mut self.buf);
        let text = std::str::from_utf8(&tail).ok()?;
        format_gemini_sse_event(text, true).map(Bytes::from)
    }
}

#[cfg(test)]
pub fn unwrap_gemini_v1internal_sse_chunk(chunk: &[u8]) -> Bytes {
    let mut u = GeminiSseUnwrapper::new();
    let mut out = Vec::new();
    if let Ok(Some(b)) = u.push(chunk) {
        out.extend_from_slice(&b);
    }
    if let Some(b) = u.finish() {
        out.extend_from_slice(&b);
    }
    Bytes::from(out)
}

/// Extract terminal `response.completed` JSON payload from Codex OAuth SSE bytes (BUG-36).
fn response_problem(v: &Value) -> Option<SseError> {
    let kind = v["type"].as_str().unwrap_or("");
    let nested = v.pointer("/response/status").and_then(Value::as_str);
    let status = v["status"].as_str();
    if matches!(kind, "error" | "response.failed")
        || nested == Some("failed")
        || status == Some("failed")
        || non_empty_error(v.get("error")).is_some()
        || non_empty_error(v.pointer("/response/error")).is_some()
    {
        return Some(classify_sse_error(v, kind));
    }
    if matches!(
        kind,
        "response.incomplete" | "response.cancelled" | "response.canceled"
    ) || [status, nested]
        .into_iter()
        .flatten()
        .any(|s| matches!(s, "incomplete" | "cancelled" | "canceled"))
        || (kind == "response.completed"
            && [status, nested]
                .into_iter()
                .flatten()
                .any(|s| s != "completed"))
    {
        return Some(incomplete_response());
    }
    None
}

fn incomplete_response() -> SseError {
    (
        502,
        RateLimitKind::ServerError,
        None,
        "Phản hồi SSE chưa hoàn chỉnh.".into(),
    )
}

pub(super) fn validate_codex_json(bytes: &[u8]) -> Result<Value, SseError> {
    let v: Value = serde_json::from_slice(bytes).map_err(|_| incomplete_response())?;
    if let Some(err) = response_problem(&v) {
        return Err(err);
    }
    if !v["output"].is_array() || v.get("status").is_some_and(|s| s != "completed") {
        return Err(incomplete_response());
    }
    Ok(v)
}

/// Parses complete SSE events (CRLF, multiline `data:`, UTF-8), rejects `response.failed` /
/// `response.incomplete` / `error` events, and fails closed if no valid completed response exists.
pub fn collect_responses_sse_to_json(bytes: &[u8]) -> Result<Value, SseError> {
    let mut normalized = bytes.to_vec();
    if !normalized.is_empty() {
        let ends_with_lf = normalized.ends_with(b"\n\n") || normalized.ends_with(b"\r\n\r\n");
        if !ends_with_lf {
            normalized.extend_from_slice(b"\n\n");
        }
    }
    let mut cursor = normalized.as_slice();
    let mut last_completed: Option<Value> = None;
    while let Some((end, next_start)) = find_sse_boundary(cursor) {
        let event_bytes = &cursor[..end];
        cursor = &cursor[next_start..];
        let Ok(event_text) = std::str::from_utf8(event_bytes) else {
            return Err((
                502,
                RateLimitKind::ServerError,
                None,
                "Phản hồi SSE chứa UTF-8 không hợp lệ".into(),
            ));
        };
        let mut data_lines = Vec::new();
        for raw_line in event_text.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line).trim();
            if line.is_empty() || line.starts_with(':') || line.starts_with("event:") {
                continue;
            }
            if let Some(data) = line.strip_prefix("data:") {
                let payload = data.trim();
                if !payload.is_empty() {
                    data_lines.push(payload);
                }
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        let payload = data_lines.join("\n");
        if payload == "[DONE]" {
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&payload) else {
            return Err((
                502,
                RateLimitKind::ServerError,
                None,
                "Phản hồi SSE không phải JSON hợp lệ".into(),
            ));
        };
        let kind_str = v["type"].as_str().unwrap_or("");
        if let Some(err) = response_problem(&v) {
            return Err(err);
        }
        if kind_str == "response.completed" && v["response"].is_object() {
            last_completed = Some(v["response"].clone());
        } else if v["object"] == "response" && v["status"] == "completed" && v["output"].is_array()
        {
            last_completed = Some(v);
        }
    }
    last_completed.ok_or_else(|| {
        (
            502,
            RateLimitKind::ServerError,
            None,
            "Phản hồi SSE thiếu sự kiện hoàn tất hợp lệ.".into(),
        )
    })
}

pub fn adaptive_ttft_secs(body_len: usize, is_thinking: bool, base_peek_secs: u64) -> u64 {
    let mut secs = base_peek_secs.clamp(10, 180);
    if is_thinking {
        secs = secs.max(60);
    }
    if body_len >= 300_000 {
        secs = secs.max(120);
    } else if body_len >= 120_000 {
        secs = secs.max(90);
    }
    secs
}

pub fn request_looks_thinking(payload: &Value) -> bool {
    let model = payload["model"].as_str().unwrap_or("").to_ascii_lowercase();
    model.contains("thinking")
        || model.contains("reasoner")
        || model.starts_with("o1")
        || model.starts_with("o3")
        || payload["reasoning"].is_object()
        || payload["generationConfig"]["thinkingConfig"].is_object()
}

pub struct SyncBoxStream<T>(Mutex<Pin<Box<dyn futures_util::Stream<Item = T> + Send>>>);

impl<T> SyncBoxStream<T> {
    pub fn new(stream: Pin<Box<dyn futures_util::Stream<Item = T> + Send>>) -> Self {
        Self(Mutex::new(stream))
    }
}

impl<T> futures_util::Stream for SyncBoxStream<T> {
    type Item = T;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Self::Item>> {
        let inner = self
            .get_mut()
            .0
            .get_mut()
            .unwrap_or_else(|e| e.into_inner());
        inner.as_mut().poll_next(cx)
    }
}

pub enum PeekResult {
    Commit {
        prefix: Vec<Bytes>,
        stream: SyncBoxStream<Result<Bytes, reqwest::Error>>,
        unwrapper: Option<GeminiSseUnwrapper>,
    },
    Failover {
        code: u16,
        kind: RateLimitKind,
        reset_secs: Option<u64>,
        message: String,
    },
}

fn non_empty_error(val: Option<&Value>) -> Option<&Value> {
    let v = val?;
    match v {
        Value::Null | Value::Bool(false) => None,
        Value::String(s) if s.trim().is_empty() => None,
        Value::Array(a) if a.is_empty() => None,
        Value::Object(m) if m.is_empty() => None,
        _ => Some(v),
    }
}

fn classify_sse_error(v: &Value, kind_str: &str) -> SseError {
    let err_obj = non_empty_error(v.get("error"))
        .or_else(|| non_empty_error(v.pointer("/response/error")))
        .unwrap_or(v);
    let err_text = err_obj.to_string();
    let lower = err_text.to_ascii_lowercase();
    let err_type = err_obj["type"]
        .as_str()
        .or_else(|| err_obj["status"].as_str())
        .or_else(|| err_obj["code"].as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let numeric_code = err_obj["code"]
        .as_u64()
        .or_else(|| err_obj["status"].as_u64())
        .or_else(|| v["code"].as_u64())
        .or_else(|| v["status"].as_u64())
        .and_then(|n| u16::try_from(n).ok());

    let msg = format!("SSE error ({kind_str})");

    // Client / request errors — non-retryable, never mark account exhausted
    if matches!(numeric_code, Some(400 | 404 | 422))
        || [
            "invalid_request",
            "invalid_argument",
            "context_length_exceeded",
            "model_not_found",
            "not_found",
            "unprocessable",
        ]
        .iter()
        .any(|m| err_type.contains(m))
    {
        return (
            numeric_code.unwrap_or(400),
            RateLimitKind::Unknown,
            None,
            msg,
        );
    }

    // Auth failures
    if numeric_code == Some(401)
        || [
            "authentication_error",
            "invalid_api_key",
            "unauthenticated",
            "unauthorized",
        ]
        .iter()
        .any(|m| err_type.contains(m))
    {
        return (401, RateLimitKind::AuthFailed, None, msg);
    }

    // Permission / verification required
    if numeric_code == Some(403)
        || [
            "permission_denied",
            "verification_required",
            "validation_required",
            "captcha",
        ]
        .iter()
        .any(|m| err_type.contains(m) || lower.contains(m))
    {
        return (403, RateLimitKind::VerificationRequired, Some(3600), msg);
    }

    // Capacity / overloaded
    if matches!(numeric_code, Some(503 | 529))
        || ["overloaded", "model_capacity", "service_unavailable"]
            .iter()
            .any(|m| err_type.contains(m) || lower.contains(m))
    {
        let reset = extract_reset_secs(&err_text, unix_secs());
        return (503, RateLimitKind::ModelCapacity, reset, msg);
    }

    // Explicit quota or rate limit
    let is_quota_or_rate = numeric_code == Some(429)
        || [
            "rate_limit",
            "quota_exhausted",
            "insufficient_quota",
            "usage_limit_reached",
            "usagelimitexceeded",
            "resource_exhausted",
            "insufficient_credits",
            "quotaresetdelay",
            "quotaresettimestamp",
        ]
        .iter()
        .any(|m| err_type.contains(m) || lower.contains(m));
    if is_quota_or_rate {
        let (kind, reset) = classify_error(429, &err_text, None);
        return (429, kind, reset, msg);
    }

    (502, RateLimitKind::ServerError, None, msg)
}

fn inspect_sse_buffer(buf: &[u8]) -> (bool, Option<SseError>) {
    let mut cursor = buf;
    let mut substantive = false;
    while let Some((end, next_start)) = find_sse_boundary(cursor) {
        let event_bytes = &cursor[..end];
        cursor = &cursor[next_start..];
        let Ok(event_text) = std::str::from_utf8(event_bytes) else {
            return (
                false,
                Some((
                    502,
                    RateLimitKind::ServerError,
                    None,
                    "Phản hồi SSE chứa UTF-8 không hợp lệ".into(),
                )),
            );
        };
        let mut data_lines = Vec::new();
        for raw_line in event_text.split('\n') {
            let line = raw_line.strip_suffix('\r').unwrap_or(raw_line).trim();
            if line.is_empty() || line.starts_with(':') || line.starts_with("event:") {
                continue;
            }
            if let Some(data) = line.strip_prefix("data:") {
                let payload = data.trim();
                if !payload.is_empty() {
                    data_lines.push(payload);
                }
            }
        }
        if data_lines.is_empty() {
            continue;
        }
        let payload = data_lines.join("\n");
        if payload == "[DONE]" {
            // A terminator alone cannot turn a provisional stream into a success.
            continue;
        }
        let Ok(v) = serde_json::from_str::<Value>(&payload) else {
            return (
                false,
                Some((
                    502,
                    RateLimitKind::ServerError,
                    None,
                    "Phản hồi SSE không phải JSON hợp lệ".into(),
                )),
            );
        };
        let kind_str = v["type"].as_str().unwrap_or("");
        if let Some(err) = response_problem(&v) {
            return (false, Some(err));
        }
        if matches!(
            kind_str,
            "response.created" | "response.in_progress" | "response.queued" | "ping"
        ) || (v["object"] == "response" && v["status"] != "completed")
        {
            continue;
        }
        substantive = true;
    }
    (substantive, None)
}

/// Peek SSE chunks before committing response headers to the client so quota/error
/// frames or stalled provisional handshakes can transparently fail over.
pub async fn peek_sse_stream(
    resp: reqwest::Response,
    first_byte_timeout: Duration,
    unwrap_gemini_v1internal: bool,
) -> PeekResult {
    let mut stream: BoxStream<'static, Result<Bytes, reqwest::Error>> =
        Box::pin(resp.bytes_stream());
    let mut prefix = Vec::new();
    let mut raw_acc = BytesMut::new();
    let mut unwrapper = unwrap_gemini_v1internal.then(GeminiSseUnwrapper::new);
    let deadline = tokio::time::Instant::now() + first_byte_timeout;

    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            return PeekResult::Failover {
                code: 504,
                kind: RateLimitKind::ServerError,
                reset_secs: None,
                message: "Hết thời gian chờ byte dữ liệu đầu tiên".into(),
            };
        }
        match tokio::time::timeout(remaining, stream.next()).await {
            Err(_) => {
                return PeekResult::Failover {
                    code: 504,
                    kind: RateLimitKind::ServerError,
                    reset_secs: None,
                    message: "Hết thời gian chờ byte dữ liệu đầu tiên".into(),
                };
            }
            Ok(None) => {
                if let Some(ref mut u) = unwrapper {
                    if let Some(flushed) = u.finish() {
                        prefix.push(flushed);
                    }
                }
                let mut final_buf = raw_acc.to_vec();
                if !final_buf.is_empty()
                    && !final_buf.ends_with(b"\n\n")
                    && !final_buf.ends_with(b"\r\n\r\n")
                {
                    final_buf.extend_from_slice(b"\n\n");
                }
                let (substantive, err) = inspect_sse_buffer(&final_buf);
                if let Some((code, kind, reset_secs, message)) = err {
                    return PeekResult::Failover {
                        code,
                        kind,
                        reset_secs,
                        message,
                    };
                }
                return if prefix.is_empty() || !substantive {
                    PeekResult::Failover {
                        code: 502,
                        kind: RateLimitKind::ServerError,
                        reset_secs: None,
                        message: "Luồng phản hồi rỗng hoặc chưa hoàn tất".into(),
                    }
                } else {
                    PeekResult::Commit {
                        prefix,
                        stream: SyncBoxStream(Mutex::new(stream)),
                        unwrapper,
                    }
                };
            }
            Ok(Some(Err(_))) => {
                return PeekResult::Failover {
                    code: 502,
                    kind: RateLimitKind::ServerError,
                    reset_secs: None,
                    message: "Lỗi đọc luồng dữ liệu đầu tiên".into(),
                };
            }
            Ok(Some(Ok(chunk))) => {
                raw_acc.extend_from_slice(&chunk);
                if let Some(ref mut u) = unwrapper {
                    match u.push(&chunk) {
                        Ok(Some(out_chunk)) => prefix.push(out_chunk),
                        Ok(None) => {}
                        Err(_) => {
                            return PeekResult::Failover {
                                code: 502,
                                kind: RateLimitKind::ServerError,
                                reset_secs: None,
                                message: "Sự kiện SSE vượt quá giới hạn bộ đệm.".into(),
                            };
                        }
                    }
                } else {
                    prefix.push(chunk);
                }

                let (substantive, err) = inspect_sse_buffer(&raw_acc);
                if let Some((code, kind, reset_secs, message)) = err {
                    return PeekResult::Failover {
                        code,
                        kind,
                        reset_secs,
                        message,
                    };
                }
                if !substantive && raw_acc.len() >= MAX_PEEK_BYTES {
                    return PeekResult::Failover {
                        code: 502,
                        kind: RateLimitKind::ServerError,
                        reset_secs: None,
                        message: "Luồng phản hồi rỗng hoặc chưa hoàn tất".into(),
                    };
                }
                if substantive {
                    return PeekResult::Commit {
                        prefix,
                        stream: SyncBoxStream(Mutex::new(stream)),
                        unwrapper,
                    };
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc3339_and_delay_parsers() {
        assert_eq!(parse_rfc3339_unix_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(
            parse_rfc3339_unix_secs("2026-01-01T00:00:00Z"),
            Some(1_767_225_600)
        );
        assert_eq!(
            parse_rfc3339_unix_secs("2026-01-01T02:00:00+02:00"),
            Some(1_767_225_600)
        );
        assert!(parse_rfc3339_unix_secs("not-a-date").is_none());
        assert_eq!(parse_delay_secs("120s"), Some(120));
        assert_eq!(parse_delay_secs("2m30s"), Some(150));
        assert_eq!(parse_delay_secs("1h5m"), Some(3900));
        assert_eq!(parse_delay_secs("1.2s"), Some(2));
        assert_eq!(parse_delay_secs("45"), Some(45));
        assert!(parse_delay_secs("abc").is_none());
    }

    #[test]
    fn error_classification_distinguishes_quota_vs_rate_limit() {
        let (k, secs) = classify_error(
            429,
            r#"{"error":{"details":[{"metadata":{"quotaResetDelay":"180s"}}],"message":"QUOTA_EXHAUSTED"}}"#,
            None,
        );
        assert_eq!(k, RateLimitKind::QuotaExhausted);
        assert_eq!(secs, Some(180));

        // Bare "resource has been exhausted" must NOT be hard quota exhaustion
        let (k2, _) = classify_error(
            429,
            r#"{"error":{"message":"Resource has been exhausted (e.g. check rate limit)."}}"#,
            Some(10),
        );
        assert_eq!(k2, RateLimitKind::RateLimitExceeded);

        let (k3, _) = classify_error(403, r#"{"error":"CAPTCHA verification_required"}"#, None);
        assert_eq!(k3, RateLimitKind::VerificationRequired);

        let (k4, _) = classify_error(503, "MODEL_CAPACITY_EXHAUSTED", Some(5));
        assert_eq!(k4, RateLimitKind::ModelCapacity);

        let (k5, _) = classify_error(401, "invalid api key", None);
        assert_eq!(k5, RateLimitKind::AuthFailed);
    }

    #[test]
    fn project_errors_and_unfinished_responses_are_not_successes() {
        assert_eq!(project_failure(503).0, 502);
        assert_eq!(project_failure(403).1, RateLimitKind::VerificationRequired);
        assert_eq!(project_failure(429).1, RateLimitKind::RateLimitExceeded);
        assert_eq!(project_failure(408).0, 504);
        assert_eq!(
            gemini_project_id(&json!({"cloudaicompanionProject":{"id":" p "}})),
            Some("p")
        );
        assert!(gemini_project_id(&json!({})).is_none());
        for status in ["failed", "in_progress", "cancelled", "incomplete"] {
            let value = json!({"object":"response", "status":status, "output":[]});
            let frame = format!("data: {value}\n\n");
            assert!(collect_responses_sse_to_json(frame.as_bytes()).is_err());
            assert!(!inspect_sse_buffer(frame.as_bytes()).0);
            assert!(validate_codex_json(value.to_string().as_bytes()).is_err());
        }
        assert!(inspect_sse_buffer(
            b"data: {\"type\":\"response.created\",\"error\":{\"code\":401}}\n\n"
        )
        .1
        .is_some());
        assert!(validate_codex_json(br#"{"object":"response.compaction","output":[]}"#).is_ok());
    }

    #[test]
    fn gemini_sse_unwrap_and_responses_sse_collect() {
        let raw = b"data: {\"response\":{\"candidates\":[{\"content\":{\"parts\":[{\"text\":\"hi\"}]}}]}}\n\n";
        let unwrapped = unwrap_gemini_v1internal_sse_chunk(raw);
        let s = String::from_utf8_lossy(&unwrapped);
        assert!(s.contains("\"candidates\""));
        assert!(!s.contains("\"response\""));

        let codex_sse = b"event: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\nevent: response.completed\ndata: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"output\":[{\"type\":\"message\"}]}}\n\n";
        let collected = collect_responses_sse_to_json(codex_sse).unwrap();
        assert_eq!(collected["id"], "r1");

        // BUG-36: multiline CRLF completed succeeds; failed/incomplete return Err
        let multi = b"data: {\"type\":\"response.completed\",\r\ndata: \"response\":{\"id\":\"r-multi\",\"output\":[]}}\r\n\r\n";
        assert_eq!(
            collect_responses_sse_to_json(multi).unwrap()["id"],
            "r-multi"
        );
        let failed = b"data: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"usage_limit_reached\"}}}\n\n";
        assert_eq!(
            collect_responses_sse_to_json(failed).unwrap_err().1,
            RateLimitKind::QuotaExhausted
        );
        let incomplete = b"data: {\"type\":\"response.created\",\"response\":{\"id\":\"r2\"}}\n\n";
        assert!(collect_responses_sse_to_json(incomplete).is_err());
    }

    #[test]
    fn sse_buffer_inspection_buffers_provisional_and_flags_errors() {
        let prov = b": keepalive\n\nevent: response.created\ndata: {\"type\":\"response.created\",\"response\":{\"id\":\"r1\"}}\n\n";
        let (sub, err) = inspect_sse_buffer(prov);
        assert!(!sub && err.is_none());
        let only_provisional = [prov.as_slice(), b"data: [DONE]\n\n"].concat();
        assert_eq!(inspect_sse_buffer(&only_provisional), (false, None));

        let quota_err = b"data: {\"type\":\"error\",\"error\":{\"code\":\"usage_limit_reached\",\"message\":\"QUOTA_EXHAUSTED\"}}\n\n";
        let (_, err2) = inspect_sse_buffer(quota_err);
        assert_eq!(err2.unwrap().1, RateLimitKind::QuotaExhausted);

        let real = b"data: {\"type\":\"response.output_text.delta\",\"delta\":\"hi\"}\n\n";
        let (sub3, err3) = inspect_sse_buffer(real);
        assert!(sub3 && err3.is_none());
    }

    #[test]
    fn adaptive_ttft_scales_with_size_and_thinking() {
        assert_eq!(adaptive_ttft_secs(1000, false, 45), 45);
        assert_eq!(adaptive_ttft_secs(1000, true, 30), 60);
        assert_eq!(adaptive_ttft_secs(150_000, false, 30), 90);
        assert_eq!(adaptive_ttft_secs(400_000, true, 30), 120);
    }

    #[test]
    fn strict_codex_identity_prevents_cross_workspace_or_user_merge() {
        use base64::Engine;
        let make_auth = |acct: &str, user: &str, email: &str, exp: u64| {
            let claims = json!({
                "email": email,
                "exp": exp,
                "https://api.openai.com/auth": {
                    "chatgpt_account_id": acct,
                    "chatgpt_user_id": user
                }
            });
            let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
            let jwt = format!("hdr.{b64}.sig");
            json!({"tokens":{"account_id":acct,"access_token":jwt,"id_token":jwt,"refresh_token":"r"}})
        };
        let a = make_auth("ws-1", "u-1", "me@example.com", 200);
        let same = make_auth("ws-1", "u-1", "me@example.com", 500);
        let diff_ws = make_auth("ws-2", "u-1", "me@example.com", 500);
        let diff_user = make_auth("ws-1", "u-2", "other@example.com", 500);
        assert!(accounts::codex_same_identity(&a, &same));
        assert!(!accounts::codex_same_identity(&a, &diff_ws));
        assert!(!accounts::codex_same_identity(&a, &diff_user));

        // merge_codex_live must NOT adopt live auth from a different workspace with same email
        let tmp = tempfile::tempdir().unwrap();
        let codex_dir = tmp.path().join(".codex");
        fs::create_dir_all(&codex_dir).unwrap();
        fs::write(codex_dir.join("auth.json"), diff_ws.to_string()).unwrap();
        assert_eq!(merge_codex_live(tmp.path(), &a), a);

        fs::write(codex_dir.join("auth.json"), same.to_string()).unwrap();
        assert_eq!(merge_codex_live(tmp.path(), &a), same);
    }

    #[test]
    fn persist_refreshed_auth_propagates_lock_error_and_prevents_downgrade() {
        use base64::Engine;
        let make_auth = |exp: u64| {
            let claims = json!({
                "email": "me@example.com",
                "exp": exp,
                "https://api.openai.com/auth": {
                    "chatgpt_account_id": "ws-1",
                    "chatgpt_user_id": "u-1"
                }
            });
            let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
            let jwt = format!("hdr.{b64}.sig");
            json!({"tokens":{"account_id":"ws-1","access_token":jwt,"id_token":jwt,"refresh_token":"rt"}})
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("OrbitDirect");
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".codex")).unwrap();
        let old_auth = make_auth(100);
        let new_auth = make_auth(500);
        fs::write(home.join(".codex/auth.json"), old_auth.to_string()).unwrap();
        let mut book = accounts::AppAccountBook::default();
        book.apps.insert(
            "codex".into(),
            vec![accounts::AppAccount {
                id: "c1".into(),
                label: "me@example.com".into(),
                files: std::collections::BTreeMap::from([(
                    "auth.json".into(),
                    Some(old_auth.to_string()),
                )]),
                ..Default::default()
            }],
        );
        accounts::save_book(&dir, &book).unwrap();

        // Update succeeds and syncs live file for same identity
        assert_eq!(
            persist_refreshed_auth(&dir, Some(&home), "codex", "c1", "auth.json", &new_auth)
                .unwrap(),
            PersistOutcome::SavedAndSynced
        );
        let live: Value =
            serde_json::from_str(&fs::read_to_string(home.join(".codex/auth.json")).unwrap())
                .unwrap();
        assert_eq!(live, new_auth);

        // Stale token MUST NOT downgrade newer stored token
        assert_eq!(
            persist_refreshed_auth(&dir, Some(&home), "codex", "c1", "auth.json", &old_auth)
                .unwrap(),
            PersistOutcome::SavedAndSynced
        );
        let stored_book = accounts::read_book(&dir).unwrap();
        let stored: Value = serde_json::from_str(
            stored_book.apps["codex"][0].files["auth.json"]
                .as_deref()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(stored, new_auth);

        // Live file switched to a different workspace MUST NOT be overwritten during sync
        let diff_ws_claims = json!({
            "email": "me@example.com",
            "exp": 999,
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "ws-other",
                "chatgpt_user_id": "u-1"
            }
        });
        let diff_b64 =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(diff_ws_claims.to_string());
        let diff_jwt = format!("hdr.{diff_b64}.sig");
        let diff_ws_auth = json!({"tokens":{"account_id":"ws-other","access_token":diff_jwt,"id_token":diff_jwt,"refresh_token":"rt-other"}});
        fs::write(home.join(".codex/auth.json"), diff_ws_auth.to_string()).unwrap();
        assert_eq!(
            persist_refreshed_auth(&dir, Some(&home), "codex", "c1", "auth.json", &new_auth)
                .unwrap(),
            PersistOutcome::SavedAndSynced
        );
        let kept_live: Value =
            serde_json::from_str(&fs::read_to_string(home.join(".codex/auth.json")).unwrap())
                .unwrap();
        assert_eq!(kept_live, diff_ws_auth);

        // Contended lock returns Err instead of silently dropping rotated token
        let lock = accounts::session_guard(&dir).unwrap();
        assert!(persist_refreshed_auth(&dir, None, "codex", "c1", "auth.json", &new_auth).is_err());
        drop(lock);

        // BUG-02: corrupt live JSON MUST return SavedLiveDeferred and mark deferred flag
        fs::write(home.join(".codex/auth.json"), "{corrupt-json").unwrap();
        assert_eq!(
            persist_refreshed_auth(&dir, Some(&home), "codex", "c1", "auth.json", &new_auth)
                .unwrap(),
            PersistOutcome::SavedLiveDeferred
        );
        assert!(accounts::read_book(&dir).unwrap().apps["codex"][0].sync_pending);
        let response = accounts::app_accounts_at(&home, &dir, "codex", "read", "", "", "").unwrap();
        assert_ne!(response["notice"], "");
        assert_eq!(
            fs::read_to_string(home.join(".codex/auth.json")).unwrap(),
            "{corrupt-json"
        );
        fs::write(home.join(".codex/auth.json"), old_auth.to_string()).unwrap();
        accounts::app_accounts_at(&home, &dir, "codex", "read", "", "", "").unwrap();
        assert!(!accounts::read_book(&dir).unwrap().apps["codex"][0].sync_pending);
        assert_eq!(
            serde_json::from_str::<Value>(
                &fs::read_to_string(home.join(".codex/auth.json")).unwrap()
            )
            .unwrap(),
            new_auth
        );
    }

    #[test]
    fn gemini_sse_unwrapper_handles_split_utf8_crlf_multiline_and_truncation() {
        let mut u = GeminiSseUnwrapper::new();
        let raw = "data: {\"response\":\r\ndata: {\"text\":\"Xin chào 🚀\"}}\r\n\r\n";
        let mut out = Vec::new();
        // Feed byte-by-byte to split both UTF-8 sequences and JSON across chunk boundaries.
        for b in raw.as_bytes() {
            if let Some(emitted) = u.push(std::slice::from_ref(b)).unwrap() {
                out.extend_from_slice(&emitted);
            }
        }
        assert!(u.finish().is_none());
        let text = String::from_utf8(out).unwrap();
        assert_eq!(text, "data: {\"text\":\"Xin chào 🚀\"}\n\n");

        // Truncated incomplete JSON at EOF must be dropped safely.
        let mut u2 = GeminiSseUnwrapper::new();
        assert!(u2.push(b"data: {\"response\":{\"cut").unwrap().is_none());
        assert!(u2.finish().is_none());

        // Oversized unterminated event must return Err and clear the buffer (BUG-20).
        let mut u3 = GeminiSseUnwrapper::new();
        let big = vec![b'x'; MAX_SSE_EVENT_BYTES + 16];
        assert!(u3.push(&big).is_err());
        assert!(u3.buf.is_empty());
    }

    #[test]
    fn sse_error_classification_respects_structured_codes() {
        let (_, e400) = inspect_sse_buffer(
            b"data: {\"type\":\"error\",\"error\":{\"code\":400,\"type\":\"invalid_request_error\",\"message\":\"bad\"}}\n\n",
        );
        let (c400, k400, _, _) = e400.unwrap();
        assert_eq!(c400, 400);
        assert_eq!(k400, RateLimitKind::Unknown);

        let (_, e401) = inspect_sse_buffer(
            b"data: {\"type\":\"error\",\"error\":{\"type\":\"authentication_error\",\"message\":\"bad key\"}}\n\n",
        );
        assert_eq!(e401.unwrap().1, RateLimitKind::AuthFailed);

        let (_, e403) = inspect_sse_buffer(
            b"data: {\"type\":\"error\",\"error\":{\"code\":403,\"status\":\"PERMISSION_DENIED\"}}\n\n",
        );
        assert_eq!(e403.unwrap().1, RateLimitKind::VerificationRequired);

        let (_, e503) = inspect_sse_buffer(
            b"data: {\"type\":\"error\",\"error\":{\"type\":\"overloaded_error\"}}\n\n",
        );
        assert_eq!(e503.unwrap().1, RateLimitKind::ModelCapacity);

        let (_, e429_rate) = inspect_sse_buffer(
            b"data: {\"type\":\"error\",\"error\":{\"code\":429,\"message\":\"rate limit exceeded\"}}\n\n",
        );
        assert_eq!(e429_rate.unwrap().1, RateLimitKind::RateLimitExceeded);

        let (_, e500) = inspect_sse_buffer(
            b"data: {\"type\":\"error\",\"error\":{\"message\":\"internal failure\"}}\n\n",
        );
        let (c500, k500, _, _) = e500.unwrap();
        assert_eq!(c500, 502);
        assert_eq!(k500, RateLimitKind::ServerError);
        assert_eq!(format_rfc3339_utc(1_767_225_600), "2026-01-01T00:00:00Z");

        // BUG-21: null/empty error fields MUST NOT trigger 502 errors; malformed JSON MUST fail closed
        let (sub_null1, err_null1) =
            inspect_sse_buffer(b"data: {\"type\":\"response.completed\",\"error\":null}\n\n");
        assert!(sub_null1 && err_null1.is_none());

        let (sub_null2, err_null2) = inspect_sse_buffer(
            b"data: {\"type\":\"response.completed\",\"response\":{\"id\":\"r1\",\"error\":null}}\n\n",
        );
        assert!(sub_null2 && err_null2.is_none());

        let (sub_empty_obj, err_empty_obj) =
            inspect_sse_buffer(b"data: {\"type\":\"response.output_text.delta\",\"error\":{}}\n\n");
        assert!(sub_empty_obj && err_empty_obj.is_none());

        let (sub_bad_json, err_bad_json) = inspect_sse_buffer(b"data: {not-valid-json\n\n");
        assert!(!sub_bad_json);
        let (cb, kb, _, _) = err_bad_json.unwrap();
        assert_eq!(cb, 502);
        assert_eq!(kb, RateLimitKind::ServerError);

        let (sub_failed_status, err_failed_status) = inspect_sse_buffer(
            b"data: {\"type\":\"response.completed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"usage_limit_reached\"}}}\n\n",
        );
        assert!(!sub_failed_status);
        assert_eq!(err_failed_status.unwrap().1, RateLimitKind::QuotaExhausted);

        let (sub_ping, err_ping) = inspect_sse_buffer(b"data: {\"type\":\"ping\"}\n\n");
        assert!(!sub_ping && err_ping.is_none());
    }
}

#[cfg(test)]
mod codex_renewal_tests {
    use super::*;
    use crate::accounts::session_continuity::{check_vault, sample, setup};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn running_codex_owns_the_live_session_even_at_expiry() {
        let expired = sample(unix_secs() - 1, "2026-01-01T00:00:00Z", "last");
        let (_tmp, home, dir, id) = setup(&expired, &expired);
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let reason = refresh_codex_at(
            &client(),
            &dir,
            &id,
            &expired,
            home.clone(),
            Some((port, true)),
        )
        .await
        .unwrap_err();
        assert_eq!(reason, session::MANAGED);
        let fresh = sample(unix_secs() + 7200, "2026-01-02T00:00:00Z", "new");
        fs::write(home.join(".codex/auth.json"), fresh.to_string()).unwrap();
        let got = refresh_codex_at(&client(), &dir, &id, &expired, home, Some((port, true)))
            .await
            .unwrap();
        assert!(got == codex_pair(&fresh).unwrap());
        assert!(
            tokio::time::timeout(Duration::from_millis(60), server.accept())
                .await
                .is_err()
        );
    }

    #[tokio::test]
    async fn cancelled_reader_and_parallel_check_commit_one_renewal() {
        let expired = sample(unix_secs() - 3600, "2026-01-01T00:00:00Z", "before");
        let (_tmp, home, dir, id) = setup(&expired, &expired);
        let path = home.join(".codex/auth.json");
        fs::remove_file(&path).unwrap();
        let fresh = sample(unix_secs() + 7200, "2026-01-02T00:00:00Z", "after");
        let payload = fresh["tokens"].to_string();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let refresh = || {
            let (d, h, i, copy) = (dir.clone(), home.clone(), id.clone(), expired.clone());
            tokio::spawn(async move {
                refresh_codex_at(&client(), &d, &i, &copy, h, Some((port, false))).await
            })
        };
        let reader = refresh();
        let (mut conn, _) = tokio::time::timeout(Duration::from_secs(8), server.accept())
            .await
            .unwrap()
            .unwrap();
        let mut buf = [0; 4096];
        assert!(conn.read(&mut buf).await.unwrap() > 0);
        assert!(accounts::session_guard(&dir).is_err());
        let second = refresh();
        reader.abort();
        conn.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",payload.len(),payload).as_bytes()).await.unwrap();
        let got = tokio::time::timeout(Duration::from_secs(5), second)
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        assert!(got == codex_pair(&fresh).unwrap());
        assert!(
            tokio::time::timeout(Duration::from_millis(50), server.accept())
                .await
                .is_err()
        );
        let b = accounts::read_book(&dir).unwrap();
        assert!(session::snapshot(&b.apps["codex"][0]).unwrap()["tokens"] == fresh["tokens"]);
        assert!(
            !path.exists(),
            "Refreshing a saved card re-created a signed-out desktop"
        );
    }

    #[tokio::test]
    async fn busy_store_never_consumes_refresh_token() {
        let expired = sample(unix_secs() - 1, "2026-01-01T00:00:00Z", "saved");
        let (_tmp, home, dir, id) = setup(&expired, &expired);
        let lock = accounts::session_guard(&dir).unwrap();
        let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = server.local_addr().unwrap().port();
        let res = tokio::time::timeout(
            Duration::from_secs(6),
            refresh_codex_at(&client(), &dir, &id, &expired, home, Some((port, false))),
        )
        .await
        .unwrap();
        assert_eq!(res.unwrap_err(), session::RETRY);
        assert!(
            tokio::time::timeout(Duration::from_millis(60), server.accept())
                .await
                .is_err()
        );
        drop(lock);
        check_vault(&dir, &expired);
    }

    #[test]
    fn transient_provider_errors_are_not_revocations() {
        for code in [400, 403, 408, 429, 500, 502, 503, 504] {
            assert_eq!(refresh_failure(code, &Value::Null), session::RETRY);
        }
        assert_eq!(
            refresh_failure(400, &json!({"error":"invalid_grant"})),
            session::REJECTED
        );
        assert_eq!(refresh_failure(401, &Value::Null), session::REJECTED);
    }
}
