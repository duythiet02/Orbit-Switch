//! Monitor selected or active local Codex threads and resume after confirmed quota failures.
//! Only recovery chains and per-turn receipts persist across watcher restarts.
use super::*;
use std::sync::Mutex;
use tokio::{
    io::AsyncWriteExt,
    time::{sleep, timeout},
};
pub(crate) mod history;
pub(super) mod platform;

const HISTORY: &str = "resumeHistory";
const DESKTOP: &str = "resumeDesktop";
const OTHER: &str = "resumeOther";
const CHANGED: &str = "resumeChanged";
const ACCOUNT: &str = "resumeAccount";
const API_MODE: &str = "resumeProvider";
const CONFIG_ERROR: &str = "resumeConfig";
const OPEN: &str = "resumeOpen";
const CLOSE: &str = "resumeClose";
const DUPLICATE: &str = "resumeDuplicate";
const UNKNOWN: &str = "resumeUnknown";
const NO_LIMITS: &str = "resumeQuota";
const USER_CANCELED: &str = "resumeCanceled";
#[cfg(not(test))]
const PROVIDER: &str = "openai";
#[cfg(test)]
const PROVIDER: &str = "localtest";

fn require_chatgpt(home: &Path) -> R<()> {
    match read_opt(&home.join("config.toml")).and_then(|file| config::codex_official(&file)) {
        Ok(true) => Ok(()),
        Ok(false) => Err(API_MODE.into()),
        Err(_) => Err(CONFIG_ERROR.into()),
    }
}

#[derive(Clone, PartialEq)]
struct Identity {
    workspace: String,
    user: String,
    email: String,
}
fn identity(auth: &Value) -> R<Identity> {
    if classify_codex_identity(auth) == CodexIdentity::Conflict {
        return Err(ACCOUNT.into());
    }
    let tokens = &auth["tokens"];
    let id = tokens["id_token"].as_str().ok_or(ACCOUNT)?;
    let claims = jwt_claims(id).ok_or(ACCOUNT)?;
    let info = &claims["https://api.openai.com/auth"];
    let val = |v: &Value| {
        v.as_str()
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .ok_or(ACCOUNT)
    };
    let workspace = val(&tokens["account_id"])?;
    let access = val(&tokens["access_token"])?;
    if let Some(access_claims) = jwt_claims(&access) {
        let access_info = &access_claims["https://api.openai.com/auth"];
        if access_info["chatgpt_account_id"]
            .as_str()
            .is_some_and(|v| v != workspace)
            || access_info["chatgpt_user_id"]
                .as_str()
                .zip(info["chatgpt_user_id"].as_str())
                .is_some_and(|(a, b)| a != b)
        {
            return Err(ACCOUNT.into());
        }
    }
    if workspace != val(&info["chatgpt_account_id"])?
        || auth["OPENAI_API_KEY"]
            .as_str()
            .is_some_and(|v| !v.is_empty())
    {
        return Err(ACCOUNT.into());
    }
    let email = jwt_email(id).filter(|s| s.contains('@')).ok_or(ACCOUNT)?;
    Ok(Identity {
        workspace,
        user: val(&info["chatgpt_user_id"]).or_else(|_| val(&info["user_id"]))?,
        email,
    })
}
fn live(home: &Path) -> R<Identity> {
    let text = read_opt(&home.join("auth.json"))?.ok_or(ACCOUNT)?;
    identity(&serde_json::from_str(&text).map_err(|_| ACCOUNT)?)
}
fn target(dir: &Path, id: &str) -> R<(AppAccount, Value, Identity)> {
    let book = read_book(dir)?;
    let item = switch_target(&book, "codex", id)?;
    if item.id != id {
        return Err(ACCOUNT.into());
    }
    let auth = serde_json::from_str(
        item.files
            .get("auth.json")
            .and_then(Option::as_deref)
            .ok_or(ACCOUNT)?,
    )
    .map_err(|_| ACCOUNT)?;
    let who = identity(&auth)?;
    if item.label.contains('@') && !item.label.eq_ignore_ascii_case(&who.email) {
        return Err(ACCOUNT.into());
    }
    Ok((item.clone(), auth, who))
}
fn paths() -> R<(PathBuf, PathBuf)> {
    let home = folder("USERPROFILE")?.join(".codex");
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    if home.is_symlink()
        || env::var_os("CODEX_HOME").is_some_and(|v| {
            !v.to_string_lossy()
                .eq_ignore_ascii_case(&home.to_string_lossy())
        })
    {
        return Err(HISTORY.into());
    }
    Ok((home, dir))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CountdownDecision {
    Now,
    WaitForIdle,
    Cancel,
}

static COUNTDOWN_NOTIFY: tokio::sync::Notify = tokio::sync::Notify::const_new();
static COUNTDOWN_DECISION: Mutex<Option<(String, CountdownDecision)>> = Mutex::new(None);

#[derive(Clone, Serialize)]
struct Status {
    #[serde(skip)]
    generation: uuid::Uuid,
    generation_id: String,
    phase: String,
    thread: String,
    target: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    countdown_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    countdown_until: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    next_retry_at: Option<u64>,
    #[serde(default)]
    auto_pool: bool,
    #[serde(default)]
    continuous: bool,
    #[serde(default)]
    switches: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    switch_event_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_switched_to: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_switched_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    last_outcome: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rollback_state: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    active_account: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    wait_reason: Option<String>,
    #[serde(skip)]
    active_dir: Option<PathBuf>,
    #[serde(skip)]
    active_turn: Option<(String, String)>,
}
static STATE: Mutex<Option<Status>> = Mutex::new(None);
fn current() -> std::sync::MutexGuard<'static, Option<Status>> {
    STATE.lock().unwrap_or_else(|e| e.into_inner())
}
fn active(s: &Status) -> bool {
    matches!(
        s.phase.as_str(),
        "watching" | "checking" | "countdown" | "restarting" | "submitting"
    )
}
fn set_phase(generation: uuid::Uuid, name: &str) {
    if let Some(s) = current().as_mut() {
        if s.generation == generation {
            s.phase = name.into();
            if name != "countdown" {
                s.countdown_id = None;
                s.countdown_until = None;
            }
        }
    }
}
fn update_status(generation: uuid::Uuid, f: impl FnOnce(&mut Status)) {
    if let Some(s) = current().as_mut() {
        if s.generation == generation {
            f(s);
        }
    }
}
struct PanicGuard(uuid::Uuid);
impl Drop for PanicGuard {
    fn drop(&mut self) {
        if let Some(s) = current().as_mut() {
            if s.generation == self.0 && active(s) {
                s.phase = UNKNOWN.into();
            }
        }
    }
}
#[tauri::command]
pub fn codex_resume_status() -> Value {
    json!(current().as_ref())
}
#[tauri::command]
pub fn codex_resume_defer(countdown_id: String, mode: String) -> R<bool> {
    let decision = match mode.as_str() {
        "now" => CountdownDecision::Now,
        "wait_for_idle" => CountdownDecision::WaitForIdle,
        "cancel" => CountdownDecision::Cancel,
        _ => return Err("resumeChanged".into()),
    };
    let state = current();
    let Some(s) = state
        .as_ref()
        .filter(|s| s.phase == "countdown" && s.countdown_id.as_deref() == Some(&countdown_id))
    else {
        return Ok(false);
    };
    let cancel_target = s.active_dir.clone().zip(s.active_turn.clone());
    let mut slot = COUNTDOWN_DECISION.lock().unwrap_or_else(|e| e.into_inner());
    if slot.as_ref().is_some_and(|(id, _)| id == &countdown_id) {
        return Ok(false);
    }
    *slot = Some((countdown_id, decision));
    drop(slot);
    drop(state);
    COUNTDOWN_NOTIFY.notify_waiters();
    if decision == CountdownDecision::Cancel {
        if let Some((dir, (tid, turn))) = cancel_target {
            persist_user_cancel(&dir, &tid, &turn)?;
        }
    }
    Ok(true)
}
#[tauri::command]
pub fn codex_resume_cancel() -> R<()> {
    let (cid_opt, cancel_target) = {
        let mut state = current();
        if state
            .as_ref()
            .is_some_and(|s| active(s) && !matches!(s.phase.as_str(), "watching" | "countdown"))
        {
            return Err("resumeBusy".into());
        }
        let cid = state.as_ref().and_then(|s| s.countdown_id.clone());
        let target = state
            .as_ref()
            .filter(|s| s.phase == "countdown")
            .and_then(|s| s.active_dir.clone().zip(s.active_turn.clone()));
        if let Some(ref c) = cid {
            *COUNTDOWN_DECISION.lock().unwrap_or_else(|e| e.into_inner()) =
                Some((c.clone(), CountdownDecision::Cancel));
            COUNTDOWN_NOTIFY.notify_waiters();
        }
        *state = None;
        (cid, target)
    };
    if cid_opt.is_some() {
        if let Some((dir, (tid, turn))) = cancel_target {
            persist_user_cancel(&dir, &tid, &turn)?;
        }
    }
    Ok(())
}
#[tauri::command]
pub async fn codex_resume_choices() -> R<Value> {
    let (home, dir) = paths()?;
    tokio::task::spawn_blocking(move || {
        let who = live(&home)?;
        let chains = load_chains(&dir)?;
        let resumed = resumed_threads_from_chains(&chains, &who);
        Ok(json!(history::choices(&home, &who, &resumed)?))
    })
    .await
    .map_err(|_| HISTORY.to_owned())?
}

/// Returns the latest blocking window reset timestamp inside `(now, now + 86400]`.
/// Returns `None` if any blocking window has an unknown or out-of-range reset time.
pub(crate) fn recovery_reset(blocked: impl Iterator<Item = Option<u64>>, now: u64) -> Option<u64> {
    let mut latest = None;
    for reset in blocked {
        let at = reset?;
        latest = Some(at.max(latest.unwrap_or(at)));
    }
    latest.filter(|at| *at > now && *at <= now.saturating_add(86_400))
}

fn min_remaining_pct(limits: &Value) -> Option<f64> {
    let rows = limits["windows"].as_array()?;
    if rows.is_empty() {
        return None;
    }
    rows.iter()
        .map(|r| r["used"].as_f64().map(|u| (100.0 - u).clamp(0.0, 100.0)))
        .collect::<Option<Vec<f64>>>()?
        .into_iter()
        .reduce(f64::min)
}

// Known future resets take precedence over missing or stale timestamps.
fn next_reset(limits: &Value, now: u64) -> Option<u64> {
    limits["windows"]
        .as_array()?
        .iter()
        .filter_map(|window| window["reset"].as_u64())
        .filter(|&ts| ts > now)
        .min()
}

enum BackupScanResult {
    Selected(Box<AppAccount>, Value, Identity),
    AllExhausted {
        earliest_reset: Option<u64>,
    },
    Mixed,
    NoBackupAccounts,
    ReadFailed {
        auth_errors: usize,
        io_errors: usize,
    },
}

fn is_auth_error_msg(msg: &str) -> bool {
    let low = msg.to_ascii_lowercase();
    [
        "401",
        "403",
        "unauthorized",
        "forbidden",
        "invalid_grant",
        "expired",
        "revoked",
        "token",
        "auth",
        "credential",
        "sign in",
        "login",
    ]
    .iter()
    .any(|k| low.contains(k))
}

fn classify_backup_scan(
    best: Option<(Option<u64>, Box<AppAccount>, Value, Identity)>,
    earliest_reset: Option<u64>,
    exhausted_count: usize,
    auth_errors: usize,
    io_errors: usize,
) -> BackupScanResult {
    if let Some((_, card, auth, who)) = best {
        BackupScanResult::Selected(card, auth, who)
    } else if exhausted_count > 0 && io_errors == 0 && auth_errors == 0 {
        BackupScanResult::AllExhausted { earliest_reset }
    } else if exhausted_count > 0 && (io_errors > 0 || auth_errors > 0) {
        BackupScanResult::Mixed
    } else if io_errors > 0 || auth_errors > 0 {
        BackupScanResult::ReadFailed {
            auth_errors,
            io_errors,
        }
    } else {
        BackupScanResult::NoBackupAccounts
    }
}

enum BackupProbeOutcome {
    Checked(Box<AppAccount>, Value, Identity, Box<Value>),
    AuthError,
    IoError,
}

async fn choose_best_backup(
    dir: &Path,
    exe: &Path,
    from: &Identity,
    excluded_identities: &std::collections::HashSet<(String, String)>,
) -> BackupScanResult {
    let Ok(book) = read_book(dir) else {
        return BackupScanResult::ReadFailed {
            auth_errors: 0,
            io_errors: 1,
        };
    };
    let mut invalid_backups = 0usize;
    let candidates: Vec<_> = book
        .apps
        .get("codex")
        .into_iter()
        .flatten()
        .filter(|card| {
            let Some(raw) = card.files.get("auth.json").and_then(Option::as_deref) else {
                return false;
            };
            let Some(who) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
                .ok()
                .and_then(|auth| identity(&auth).ok())
            else {
                invalid_backups += 1;
                return false;
            };
            if (who.workspace == from.workspace && who.user == from.user)
                || excluded_identities.contains(&(who.workspace.clone(), who.user.clone()))
                || excluded_identities.contains(&(String::new(), who.user.clone()))
            {
                return false;
            }
            if card.label.contains('@') && !card.label.eq_ignore_ascii_case(&who.email) {
                invalid_backups += 1;
                return false;
            }
            true
        })
        .cloned()
        .collect();

    if candidates.is_empty() {
        return classify_backup_scan(None, None, 0, invalid_backups, 0);
    }

    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(2));
    let futs = candidates.into_iter().map(|mut card| {
        let sem = sem.clone();
        let dir = dir.to_path_buf();
        let exe = exe.to_path_buf();
        async move {
            let Ok(_permit) = sem.acquire().await else {
                return BackupProbeOutcome::IoError;
            };
            let Some(raw) = card.files.get("auth.json").and_then(Option::as_deref) else {
                return BackupProbeOutcome::AuthError;
            };
            let Ok(mut auth) = serde_json::from_str::<Value>(raw.trim_start_matches('\u{feff}'))
            else {
                return BackupProbeOutcome::AuthError;
            };
            if codex_session::expires_soon(&auth) {
                let Ok(http) = codex_quota::refresh_http() else {
                    return BackupProbeOutcome::IoError;
                };
                if let Err(reason) =
                    router::oauth_pool::ensure_fresh_codex_token(http, &dir, &card.id, &auth).await
                {
                    return if codex_session::requires_sign_in(&reason) {
                        BackupProbeOutcome::AuthError
                    } else {
                        BackupProbeOutcome::IoError
                    };
                }
                let Ok((fresh_card, fresh_auth, _)) = target(&dir, &card.id) else {
                    return BackupProbeOutcome::IoError;
                };
                card = fresh_card;
                auth = fresh_auth;
            }
            let Ok(who) = identity(&auth) else {
                return BackupProbeOutcome::AuthError;
            };
            let quota = match codex_quota::desktop_limits(&exe, &dir, &auth).await {
                Ok(q) => q,
                Err(e) if is_auth_error_msg(&e) => return BackupProbeOutcome::AuthError,
                Err(_) => return BackupProbeOutcome::IoError,
            };
            if let Some(plan) = quota["plan"].as_str() {
                update_live_plan(&dir, "codex", &card.id, plan);
            }
            if quota["blocked"] == true {
                router::oauth_pool::record_oauth_quota("codex", &card.id, 0.0);
            } else if let Some(rem) = min_remaining_pct(&quota) {
                router::oauth_pool::record_oauth_quota("codex", &card.id, rem);
            }
            BackupProbeOutcome::Checked(Box::new(card), auth, who, Box::new(quota))
        }
    });

    let results = futures_util::future::join_all(futs).await;
    // Compare all readings at one instant after the final probe returns.
    select_backup(results, invalid_backups, unix_secs())
}

fn select_backup(
    results: Vec<BackupProbeOutcome>,
    invalid_backups: usize,
    now: u64,
) -> BackupScanResult {
    let mut best: Option<(Option<u64>, Box<AppAccount>, Value, Identity)> = None;
    let mut earliest_reset: Option<u64> = None;
    let mut exhausted_count = 0usize;
    let mut auth_errors = invalid_backups;
    let mut io_errors = 0usize;

    for outcome in results {
        match outcome {
            BackupProbeOutcome::AuthError => auth_errors += 1,
            BackupProbeOutcome::IoError => io_errors += 1,
            BackupProbeOutcome::Checked(card, auth, who, quota) => {
                if available(&quota) {
                    // join_all preserves the saved order. Keep the first match on ties,
                    // including when no eligible account reports a future reset.
                    let reset = next_reset(&quota, now);
                    if best.as_ref().is_none_or(|(current, ..)| {
                        reset.is_some_and(|at| current.is_none_or(|old| at < old))
                    }) {
                        best = Some((reset, card, auth, who));
                    }
                    continue;
                }
                exhausted_count += 1;
                // A depleted account must wait for *all* blocking windows.
                let blocked_resets = quota["windows"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter(|w| w["used"].as_f64().is_some_and(|u| u >= 100.0))
                    .map(|w| w["reset"].as_u64());
                if let Some(ts) = recovery_reset(blocked_resets, now) {
                    earliest_reset = Some(earliest_reset.map_or(ts, |cur| cur.min(ts)));
                }
            }
        }
    }
    classify_backup_scan(
        best,
        earliest_reset,
        exhausted_count,
        auth_errors,
        io_errors,
    )
}

const MAX_CHAIN_SWITCHES: u32 = 16;

#[derive(Debug, Serialize, Deserialize, Clone, Default)]
struct ThreadChain {
    #[serde(default)]
    root_turn_id: Option<String>,
    #[serde(default)]
    last_target_workspace: String,
    #[serde(default)]
    last_target_user: String,
    #[serde(default)]
    used_identities: Vec<(String, String)>,
    #[serde(default)]
    used_users: Vec<String>,
    #[serde(default)]
    switches: u32,
    #[serde(default)]
    updated_at: u64,
}

#[derive(Clone)]
struct PendingRecovery {
    reason: &'static str,
    turn: String,
    from: Identity,
    retry_at: u64,
    transient_errors: u32,
}

fn chains_path(dir: &Path) -> PathBuf {
    dir.join("codex-resume").join("chains.json")
}

fn load_chains(dir: &Path) -> R<BTreeMap<String, ThreadChain>> {
    let path = chains_path(dir);
    let raw = match fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(_) => return Err(HISTORY.into()),
    };
    if raw.trim().is_empty() {
        return Err(HISTORY.into());
    }
    serde_json::from_str(&raw).map_err(|_| HISTORY.into())
}

fn save_chains(dir: &Path, chains: &BTreeMap<String, ThreadChain>) -> R<()> {
    let mut trimmed = chains.clone();
    if trimmed.len() > 64 {
        let mut keys: Vec<(u64, String)> = trimmed
            .iter()
            .map(|(k, v)| (v.updated_at, k.clone()))
            .collect();
        keys.sort_by_key(|(t, _)| *t);
        for (_, k) in keys.into_iter().take(trimmed.len().saturating_sub(64)) {
            trimmed.remove(&k);
        }
    }
    write_atomic_receipt(
        &chains_path(dir),
        &serde_json::to_value(trimmed).map_err(|_| UNKNOWN)?,
    )
}

struct Plan {
    generation: uuid::Uuid,
    home: PathBuf,
    dir: PathBuf,
    thread: String,
    id: String,
    auto_thread: bool,
    auto_pool: bool,
    continuous: bool,
    countdown_secs: u64,
    from: Option<Identity>,
    to: Option<Identity>,
    desktop: Option<platform::Desktop>,
    dismissed_turns: std::collections::HashSet<(String, String)>,
    pending_recoveries: BTreeMap<String, PendingRecovery>,
    blocked_turns: std::collections::HashMap<(String, String), (u32, u64)>,
    chains: BTreeMap<String, ThreadChain>,
    last_book_sig: Option<[u8; 32]>,
}

fn resumed_threads_from_chains(
    chains: &BTreeMap<String, ThreadChain>,
    who: &Identity,
) -> std::collections::HashSet<String> {
    chains
        .iter()
        .filter(|(_, c)| {
            !c.last_target_workspace.is_empty()
                && c.last_target_workspace == who.workspace
                && c.last_target_user == who.user
        })
        .map(|(k, _)| k.clone())
        .collect()
}

fn apply_pending_history_error(
    pending: &mut BTreeMap<String, PendingRecovery>,
    ptid: &str,
    transient_errors: u32,
    now: u64,
) {
    // BUG-38: keep pending recovery across transient SQLite/IO read errors with exponential backoff.
    let next_err = transient_errors.saturating_add(1);
    if let Some(entry) = pending.get_mut(ptid) {
        entry.transient_errors = next_err;
        let delay = 15u64.saturating_mul(1u64 << (next_err.saturating_sub(1)).min(3));
        entry.retry_at = entry.retry_at.max(now.saturating_add(delay));
    }
}

impl Plan {
    fn resumed_threads_for(&self, who: &Identity) -> std::collections::HashSet<String> {
        resumed_threads_from_chains(&self.chains, who)
    }

    fn excluded_identities_for_turn(
        &mut self,
        thread_id: &str,
        current_root: Option<String>,
    ) -> (std::collections::HashSet<(String, String)>, bool) {
        if let Some(chain) = self.chains.get_mut(thread_id) {
            // Reset recovery chain when user starts a new turn in the same thread (BUG-11).
            if current_root.is_some() && chain.root_turn_id != current_root {
                chain.root_turn_id = current_root;
                chain.used_identities.clear();
                chain.used_users.clear();
                chain.switches = 0;
            }
            let capped = chain.switches >= MAX_CHAIN_SWITCHES;
            let mut set: std::collections::HashSet<(String, String)> =
                chain.used_identities.iter().cloned().collect();
            if set.is_empty() {
                for u in &chain.used_users {
                    set.insert((String::new(), u.clone()));
                }
            }
            return (set, capped);
        }
        (std::collections::HashSet::new(), false)
    }
}

fn book_signature(dir: &Path) -> Option<[u8; 32]> {
    let bytes = fs::read(dir.join("sessions.dat")).ok()?;
    let digest = sha2::Sha256::digest(&bytes);
    Some(digest.into())
}
#[tauri::command]
pub async fn codex_resume_arm(
    thread: String,
    id: String,
    wait_secs: Option<u64>,
    continuous: Option<bool>,
) -> R<()> {
    let (home, dir) = paths()?;
    let auto_thread = thread == "auto";
    let auto_pool = id == "auto";
    let continuous = continuous.unwrap_or(false) && auto_thread && auto_pool;
    if continuous
        && current()
            .as_ref()
            .is_some_and(|s| active(s) && s.continuous && s.auto_pool)
    {
        return Ok(());
    }
    let from = if continuous {
        live(&home).ok()
    } else {
        Some(live(&home)?)
    };
    let to = if auto_pool {
        None
    } else {
        let from_id = from.as_ref().ok_or(ACCOUNT)?;
        let (_, _, who) = target(&dir, &id)?;
        if from_id.workspace == who.workspace && from_id.user == who.user {
            return Err(ACCOUNT.into());
        }
        Some(who)
    };
    let chains = load_chains(&dir)?;
    let resolved_desktop = if auto_thread {
        let list = match from.as_ref() {
            Some(who) => {
                let resumed = resumed_threads_from_chains(&chains, who);
                match history::choices(&home, who, &resumed) {
                    Ok(v) => v,
                    Err(_) if continuous => Vec::new(),
                    Err(e) => return Err(e),
                }
            }
            None => Vec::new(),
        };
        if let Some(first) = list.first() {
            if let Ok(writer) = platform::writer(&home, &first.id) {
                platform::identify(writer).await.ok()
            } else {
                None
            }
        } else {
            None
        }
    } else {
        let from_id = from.as_ref().ok_or(ACCOUNT)?;
        let resumed = resumed_threads_from_chains(&chains, from_id);
        if !history::choices(&home, from_id, &resumed)?
            .iter()
            .any(|c| c.id == thread)
        {
            return Err(CHANGED.into());
        }
        Some(platform::identify(platform::writer(&home, &thread)?).await?)
    };
    let countdown_secs = wait_secs.unwrap_or(if continuous || auto_pool || auto_thread {
        12
    } else {
        0
    });
    let generation = uuid::Uuid::new_v4();
    let generation_id = generation.to_string();
    let last_book_sig = book_signature(&dir);
    let plan = Plan {
        generation,
        home,
        dir,
        thread: thread.clone(),
        id: id.clone(),
        auto_thread,
        auto_pool,
        continuous,
        countdown_secs,
        from,
        to,
        desktop: resolved_desktop,
        dismissed_turns: std::collections::HashSet::new(),
        pending_recoveries: BTreeMap::new(),
        blocked_turns: std::collections::HashMap::new(),
        chains,
        last_book_sig,
    };
    {
        let mut state = current();
        if state.as_ref().is_some_and(active) {
            if continuous && state.as_ref().is_some_and(|s| s.continuous && s.auto_pool) {
                return Ok(());
            }
            return Err("resumeBusy".into());
        }
        *state = Some(Status {
            generation,
            generation_id,
            phase: "watching".into(),
            thread,
            target: id,
            countdown_id: None,
            countdown_until: None,
            target_label: None,
            next_retry_at: None,
            auto_pool,
            continuous,
            switches: 0,
            switch_event_id: None,
            last_switched_to: None,
            last_switched_at: None,
            last_outcome: None,
            rollback_state: None,
            active_account: None,
            wait_reason: None,
            active_dir: None,
            active_turn: None,
        });
    }
    tauri::async_runtime::spawn(async move {
        let gen = plan.generation;
        let guard = PanicGuard(gen);
        let result = plan.watch().await;
        if let Some(outcome) = result {
            set_phase(gen, &outcome);
        }
        std::mem::forget(guard);
    });
    Ok(())
}

fn receipt_path(dir: &Path, thread: &str, turn: &str) -> PathBuf {
    dir.join("codex-resume").join(hash(&(thread, turn)))
}

fn write_atomic_receipt(path: &Path, value: &Value) -> R<()> {
    let parent = path.parent().ok_or(UNKNOWN)?;
    fs::create_dir_all(parent).map_err(|_| UNKNOWN)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| UNKNOWN)?;
    tmp.write_all(value.to_string().as_bytes())
        .and_then(|_| tmp.as_file().sync_all())
        .map_err(|_| UNKNOWN)?;
    tmp.persist(path).map_err(|_| UNKNOWN)?;
    Ok(())
}

enum ReceiptRead {
    Missing,
    Empty,
    Valid(Value),
    Corrupt,
}

fn read_receipt_checked(path: &Path) -> ReceiptRead {
    let raw = match fs::read_to_string(path) {
        Ok(s) => s,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return ReceiptRead::Missing,
        Err(_) => return ReceiptRead::Corrupt,
    };
    if raw.trim().is_empty() {
        return ReceiptRead::Empty;
    }
    match serde_json::from_str::<Value>(&raw) {
        Ok(v) => ReceiptRead::Valid(v),
        Err(_) => ReceiptRead::Corrupt,
    }
}

fn read_receipt(path: &Path) -> Option<Value> {
    match read_receipt_checked(path) {
        ReceiptRead::Valid(v) => Some(v),
        _ => None,
    }
}

fn is_canceled_receipt(dir: &Path, thread: &str, turn: &str) -> bool {
    let path = receipt_path(dir, thread, turn);
    read_receipt(&path)
        .and_then(|v| v["state"].as_str().map(|s| s == "canceled"))
        .unwrap_or(false)
}

fn persist_user_cancel(dir: &Path, thread: &str, turn: &str) -> R<()> {
    let path = receipt_path(dir, thread, turn);
    if let Some(existing) = read_receipt(&path) {
        if matches!(
            existing["state"].as_str(),
            Some("submitting" | "committed" | "ambiguous")
        ) {
            return Ok(());
        }
    }
    write_atomic_receipt(
        &path,
        &json!({
            "state": "canceled",
            "at": unix_secs(),
        }),
    )
}

fn persist_blocked_other(dir: &Path, thread: &str, turn: &str) -> R<()> {
    let path = receipt_path(dir, thread, turn);
    if let Some(existing) = read_receipt(&path) {
        if matches!(
            existing["state"].as_str(),
            Some("submitting" | "committed" | "ambiguous" | "canceled")
        ) {
            return Ok(());
        }
    }
    write_atomic_receipt(
        &path,
        &json!({
            "state": "blocked_other",
            "at": unix_secs(),
        }),
    )
}

// Multi-process atomic claim acquired strictly BEFORE closing Codex or swapping accounts.
// Writes full JSON to a temp file and uses `persist_noclobber` so crashes never leave 0-byte claims.
// Supports crash recovery for stale `pre_close` receipts whose owner PID is confirmed dead.
// Once `stage` is `swapping`/`swapped` or `state` is `submitting`, receipts are never auto-cleared.
#[derive(Debug)]
struct ClaimGuard {
    path: PathBuf,
    committed: bool,
}

impl ClaimGuard {
    fn acquire(
        dir: &Path,
        home: &Path,
        thread: &str,
        turn: &str,
        manual_override: bool,
    ) -> R<Self> {
        let folder = dir.join("codex-resume");
        fs::create_dir_all(&folder).map_err(|_| UNKNOWN)?;
        let path = receipt_path(dir, thread, turn);
        let my_pid = std::process::id();
        let my_start = desktop::current_process_start_ms();
        let body = json!({
            "state": "in_progress",
            "stage": "pre_close",
            "pid": my_pid,
            "pid_start_ms": my_start,
            "at": unix_secs(),
        });
        let mut tmp = tempfile::NamedTempFile::new_in(&folder).map_err(|_| UNKNOWN)?;
        tmp.write_all(body.to_string().as_bytes())
            .and_then(|_| tmp.as_file().sync_all())
            .map_err(|_| UNKNOWN)?;
        match tmp.persist_noclobber(&path) {
            Ok(_) => Ok(Self {
                path,
                committed: false,
            }),
            Err(pe) if pe.error.kind() == std::io::ErrorKind::AlreadyExists => {
                let existing = match read_receipt_checked(&path) {
                    ReceiptRead::Empty => {
                        // An empty legacy marker is not proof of submission. Only explicit manual
                        // recovery may reclaim it after verifying the original failed turn and queue.
                        if !manual_override {
                            return Err("resumeLegacyReceipt".into());
                        }
                        if !history::latest(home, thread)?
                            .is_some_and(|t| t.id == turn && t.quota_failed())
                            || history::has_queued_items(home)?
                            || history::has_orbit_resume_after(home, thread, turn)?
                        {
                            return Err(DUPLICATE.into());
                        }
                        write_atomic_receipt(&path, &body)?;
                        return Ok(Self {
                            path,
                            committed: false,
                        });
                    }
                    ReceiptRead::Corrupt => {
                        // Distinct from DUPLICATE so corrupted receipts are never silently treated as already sent (BUG-07).
                        return Err(UNKNOWN.into());
                    }
                    ReceiptRead::Missing => {
                        let mut retry_tmp =
                            tempfile::NamedTempFile::new_in(&folder).map_err(|_| UNKNOWN)?;
                        retry_tmp
                            .write_all(body.to_string().as_bytes())
                            .and_then(|_| retry_tmp.as_file().sync_all())
                            .map_err(|_| UNKNOWN)?;
                        retry_tmp.persist_noclobber(&path).map_err(|_| DUPLICATE)?;
                        return Ok(Self {
                            path,
                            committed: false,
                        });
                    }
                    ReceiptRead::Valid(v) => v,
                };
                match existing["state"].as_str().unwrap_or("") {
                    "submitting" | "committed" | "ambiguous" => Err(DUPLICATE.into()),
                    "canceled" if manual_override => {
                        write_atomic_receipt(&path, &body)?;
                        Ok(Self {
                            path,
                            committed: false,
                        })
                    }
                    "canceled" => Err(USER_CANCELED.into()),
                    "blocked_other" if manual_override => {
                        write_atomic_receipt(&path, &body)?;
                        Ok(Self {
                            path,
                            committed: false,
                        })
                    }
                    "blocked_other" => Err(OTHER.into()),
                    "failed_before_submit" => {
                        write_atomic_receipt(&path, &body)?;
                        Ok(Self {
                            path,
                            committed: false,
                        })
                    }
                    "in_progress" => {
                        let pid = existing["pid"].as_u64().unwrap_or(0) as u32;
                        let start_ms = existing["pid_start_ms"].as_u64().unwrap_or(0);
                        if pid > 0 && desktop::is_pid_alive_with_start(pid, start_ms) {
                            return Err(DUPLICATE.into());
                        }
                        let stage = existing["stage"].as_str().unwrap_or("swapped");
                        let safe_to_recover = stage == "pre_close"
                            && !history::has_queued_items(home).unwrap_or(true)
                            && !history::has_orbit_resume_after(home, thread, turn).unwrap_or(true);
                        if safe_to_recover {
                            write_atomic_receipt(&path, &body)?;
                            Ok(Self {
                                path,
                                committed: false,
                            })
                        } else {
                            write_atomic_receipt(
                                &path,
                                &json!({"state": "ambiguous", "recovered_from": stage, "at": unix_secs()}),
                            )?;
                            Err(DUPLICATE.into())
                        }
                    }
                    _ => Err(DUPLICATE.into()),
                }
            }
            Err(_) => Err(UNKNOWN.into()),
        }
    }

    fn write_state(&self, value: &Value) -> R<()> {
        write_atomic_receipt(&self.path, value)
    }

    fn mark_stage_swapping(&mut self) -> R<()> {
        self.committed = true;
        self.write_state(&json!({
            "state": "in_progress",
            "stage": "swapping",
            "pid": std::process::id(),
            "pid_start_ms": desktop::current_process_start_ms(),
            "at": unix_secs(),
        }))
    }

    fn mark_stage_swapped(&mut self) -> R<()> {
        self.committed = true;
        self.write_state(&json!({
            "state": "in_progress",
            "stage": "swapped",
            "pid": std::process::id(),
            "pid_start_ms": desktop::current_process_start_ms(),
            "at": unix_secs(),
        }))
    }

    fn mark_failed_before_submit(&mut self) -> R<()> {
        self.committed = true;
        self.write_state(&json!({
            "state": "failed_before_submit",
            "at": unix_secs(),
        }))
    }

    fn mark_submitting(&mut self) -> R<()> {
        self.committed = true;
        self.write_state(&json!({
            "state": "submitting",
            "pid": std::process::id(),
            "at": unix_secs(),
        }))
    }

    fn mark_committed(&mut self, outcome: &str) -> R<()> {
        self.committed = true;
        self.write_state(&json!({
            "state": "committed",
            "outcome": outcome,
            "at": unix_secs(),
        }))
    }

    fn mark_ambiguous(&mut self) -> R<()> {
        self.committed = true;
        self.write_state(&json!({
            "state": "ambiguous",
            "at": unix_secs(),
        }))
    }
}

impl Drop for ClaimGuard {
    fn drop(&mut self) {
        if !self.committed {
            let _ = fs::remove_file(&self.path);
        }
    }
}

#[cfg(test)]
fn claim(dir: &Path, thread: &str, turn: &str) -> R<()> {
    let tmp_home = dir.join("__claim_home");
    let mut guard = ClaimGuard::acquire(dir, &tmp_home, thread, turn, false)?;
    guard.mark_committed("committed")?;
    Ok(())
}

impl Plan {
    fn is_canceled(&self, countdown_id: Option<&str>) -> bool {
        let active_matches = current()
            .as_ref()
            .is_some_and(|s| s.generation == self.generation && active(s));
        if !active_matches {
            return true;
        }
        if let Some(cid) = countdown_id {
            if COUNTDOWN_DECISION
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .is_some_and(|(dcid, dec)| dcid == cid && *dec == CountdownDecision::Cancel)
            {
                return true;
            }
        }
        false
    }

    async fn run_countdown(
        &self,
        thread_id: &str,
        turn: &str,
        target_label: &str,
    ) -> (CountdownDecision, Option<String>) {
        if self.countdown_secs == 0 {
            return (CountdownDecision::Now, None);
        }
        let cid = uuid::Uuid::new_v4().to_string();
        let until = unix_secs().saturating_add(self.countdown_secs);
        *COUNTDOWN_DECISION.lock().unwrap_or_else(|e| e.into_inner()) = None;
        update_status(self.generation, |s| {
            s.phase = "countdown".into();
            s.countdown_id = Some(cid.clone());
            s.countdown_until = Some(until);
            s.target_label = Some(target_label.to_owned());
            s.next_retry_at = None;
            s.wait_reason = None;
            s.active_dir = Some(self.dir.clone());
            s.active_turn = Some((thread_id.to_owned(), turn.to_owned()));
        });
        let deadline = tokio::time::Instant::now() + Duration::from_secs(self.countdown_secs);
        let result = loop {
            let notified = COUNTDOWN_NOTIFY.notified();
            if let Some((dcid, dec)) = COUNTDOWN_DECISION
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
                .cloned()
            {
                if dcid == cid {
                    break (dec, Some(cid));
                }
            }
            if !current()
                .as_ref()
                .is_some_and(|s| s.generation == self.generation && s.phase == "countdown")
            {
                break (CountdownDecision::Cancel, Some(cid));
            }
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() || timeout(remaining, notified).await.is_err() {
                if let Some((dcid, dec)) = COUNTDOWN_DECISION
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .as_ref()
                    .cloned()
                {
                    if dcid == cid {
                        break (dec, Some(cid));
                    }
                }
                break (CountdownDecision::Now, Some(cid));
            }
        };
        let mut result = result;
        update_status(self.generation, |s| {
            if let Some((id, choice)) = COUNTDOWN_DECISION
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .as_ref()
            {
                if s.countdown_id.as_ref() == Some(id) {
                    result.0 = *choice;
                }
            }
            s.active_dir = None;
            s.active_turn = None;
            s.countdown_id = None;
            s.countdown_until = None;
            s.phase = "checking".into();
        });
        result
    }
    fn next_earliest_retry(&self) -> Option<u64> {
        let now = unix_secs();
        self.pending_recoveries
            .values()
            .map(|p| p.retry_at)
            .filter(|at| *at > now)
            .min()
    }

    fn pending_reason(&self) -> Option<&'static str> {
        self.pending_recoveries
            .values()
            .min_by_key(|p| p.retry_at)
            .map(|p| {
                if p.transient_errors > 0 {
                    "history_busy"
                } else {
                    p.reason
                }
            })
    }

    fn record_block_backoff(&mut self, thread_id: &str, turn: &str, max_attempts: u32) -> bool {
        let key = (thread_id.to_owned(), turn.to_owned());
        let entry = self.blocked_turns.entry(key.clone()).or_insert((0, 0));
        entry.0 = entry.0.saturating_add(1);
        if entry.0 >= max_attempts {
            self.dismissed_turns.insert(key);
            self.pending_recoveries.remove(thread_id);
            false
        } else {
            let delay = 30u64.saturating_mul(1u64 << (entry.0 - 1).min(2));
            entry.1 = unix_secs().saturating_add(delay);
            true
        }
    }

    async fn watch(mut self) -> Option<String> {
        let start = std::time::Instant::now();
        loop {
            // Wake all pending recoveries immediately if sessions.dat changed (SHA-256 immune to 1s mtime ties).
            let cur_sig = book_signature(&self.dir);
            if cur_sig != self.last_book_sig {
                self.last_book_sig = cur_sig;
                for p in self.pending_recoveries.values_mut() {
                    if p.transient_errors == 0 {
                        p.retry_at = 0;
                    }
                }
            }
            let result = self.trigger_any();
            let earliest_retry = self.next_earliest_retry();
            {
                let mut state = current();
                let s = state.as_mut()?;
                if s.generation != self.generation || s.phase != "watching" {
                    return None;
                }
                s.next_retry_at = earliest_retry;
                s.wait_reason = self.pending_reason().map(str::to_owned);
                match &result {
                    Ok(None)
                        if self.continuous || start.elapsed() < Duration::from_secs(8 * 3600) => {}
                    Ok(None) => {
                        s.phase = "expired".into();
                        return None;
                    }
                    Err(err)
                        if self.continuous
                            && matches!(
                                err.as_str(),
                                ACCOUNT | HISTORY | API_MODE | CONFIG_ERROR
                            ) =>
                    {
                        let reason = match err.as_str() {
                            ACCOUNT => "live_account",
                            API_MODE => "api_mode",
                            CONFIG_ERROR => "config_error",
                            _ => "history_busy",
                        };
                        s.wait_reason = Some(reason.into());
                        s.next_retry_at = Some(unix_secs().saturating_add(4));
                    }
                    Err(err) => {
                        s.phase = err.clone();
                        return None;
                    }
                    Ok(Some((tid, _, _, _))) => {
                        s.thread = tid.clone();
                        s.phase = "checking".into();
                    }
                }
            }
            if let Ok(Some((thread_id, turn, from_who, allow_stale))) = result {
                // Bind the chain to the user turn before touching the session, never after sending.
                let root = if self.continuous {
                    history::latest_user_turn_id(&self.home, &thread_id)
                        .and_then(|r| r.map(Some).ok_or_else(|| HISTORY.to_owned()))
                } else {
                    Ok(None)
                };
                let (root_turn_id, result) = match root {
                    Ok(root) => {
                        let result = self
                            .execute(
                                &thread_id,
                                &turn,
                                start,
                                &from_who,
                                allow_stale,
                                root.clone(),
                            )
                            .await;
                        (root, result)
                    }
                    Err(e) => (None, Err(e)),
                };
                match result {
                    Ok((outcome, switched_label, next_who, next_desktop)) => {
                        self.pending_recoveries.remove(&thread_id);
                        self.blocked_turns
                            .remove(&(thread_id.clone(), turn.clone()));
                        if !self.continuous {
                            update_status(self.generation, |s| {
                                s.switch_event_id = Some(uuid::Uuid::new_v4().to_string());
                                s.last_switched_to = Some(switched_label);
                                s.last_switched_at = Some(unix_secs());
                                s.last_outcome = Some(outcome.clone());
                            });
                            return Some(outcome);
                        }
                        let chain = self.chains.entry(thread_id.clone()).or_default();
                        if root_turn_id.is_some() && chain.root_turn_id != root_turn_id {
                            chain.root_turn_id = root_turn_id;
                            chain.used_identities.clear();
                            chain.used_users.clear();
                            chain.switches = 0;
                        }
                        let from_pair = (from_who.workspace.clone(), from_who.user.clone());
                        if !chain.used_identities.contains(&from_pair) {
                            chain.used_identities.push(from_pair);
                        }
                        let next_pair = (next_who.workspace.clone(), next_who.user.clone());
                        if !chain.used_identities.contains(&next_pair) {
                            chain.used_identities.push(next_pair);
                        }
                        if !chain.used_users.contains(&from_who.user) {
                            chain.used_users.push(from_who.user.clone());
                        }
                        if !chain.used_users.contains(&next_who.user) {
                            chain.used_users.push(next_who.user.clone());
                        }
                        chain.last_target_workspace = next_who.workspace.clone();
                        chain.last_target_user = next_who.user.clone();
                        chain.switches = chain.switches.saturating_add(1);
                        chain.updated_at = unix_secs();
                        if let Err(err) = save_chains(&self.dir, &self.chains) {
                            return Some(err);
                        }
                        self.from = Some(next_who);
                        self.desktop = Some(next_desktop);
                        if outcome == "quota_failed" {
                            // BUG-35: account B also hit quota on continuation; immediately continue chain to C
                            // without emitting a false success notification or incrementing `switches`.
                            update_status(self.generation, |s| {
                                s.phase = "watching".into();
                                s.thread = "auto".into();
                                s.target = "auto".into();
                                s.countdown_id = None;
                                s.countdown_until = None;
                                s.next_retry_at = self.next_earliest_retry();
                                s.last_outcome = Some("quota_failed".into());
                                s.target_label = None;
                                s.rollback_state = None;
                                s.active_account = None;
                                s.wait_reason = Some("quota_exhausted".into());
                            });
                            sleep(Duration::from_secs(1)).await;
                            continue;
                        }
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.thread = "auto".into();
                            s.target = "auto".into();
                            s.countdown_id = None;
                            s.countdown_until = None;
                            s.next_retry_at = self.next_earliest_retry();
                            s.switches = s.switches.saturating_add(1);
                            s.switch_event_id = Some(uuid::Uuid::new_v4().to_string());
                            s.last_switched_to = Some(switched_label.clone());
                            s.last_switched_at = Some(unix_secs());
                            s.last_outcome = Some(outcome);
                            s.target_label = Some(switched_label);
                            s.rollback_state = None;
                            s.active_account = None;
                            s.wait_reason = None;
                        });
                        sleep(Duration::from_secs(6)).await;
                        continue;
                    }
                    Err(code) if code == USER_CANCELED => {
                        if let Err(err) = persist_user_cancel(&self.dir, &thread_id, &turn) {
                            return Some(err);
                        }
                        self.dismissed_turns.insert((thread_id.clone(), turn));
                        self.pending_recoveries.remove(&thread_id);
                        if !self.continuous {
                            return Some(USER_CANCELED.into());
                        }
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.thread = "auto".into();
                            s.target = "auto".into();
                            s.target_label = None;
                            s.countdown_id = None;
                            s.countdown_until = None;
                            s.next_retry_at = self.next_earliest_retry();
                            s.wait_reason = None;
                        });
                        sleep(Duration::from_secs(2)).await;
                        continue;
                    }
                    Err(code)
                        if self.continuous
                            && matches!(code.as_str(), OTHER | DESKTOP | "defer_idle") =>
                    {
                        // No close was requested. Keep the exact turn pending until the
                        // obstruction clears, without a countdown or a quota probe on each poll.
                        let reason = if code == DESKTOP {
                            "desktop_unverified"
                        } else {
                            "client_busy"
                        };
                        self.desktop = None;
                        self.pending_recoveries.insert(
                            thread_id,
                            PendingRecovery {
                                reason,
                                turn,
                                from: from_who,
                                retry_at: unix_secs().saturating_add(15),
                                transient_errors: 0,
                            },
                        );
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.thread = "auto".into();
                            s.target = "auto".into();
                            s.target_label = None;
                            s.countdown_id = None;
                            s.countdown_until = None;
                            s.next_retry_at = self.next_earliest_retry();
                            s.wait_reason = self.pending_reason().map(str::to_owned);
                        });
                        sleep(Duration::from_secs(4)).await;
                        continue;
                    }
                    Err(code) if code == "defer_idle" => {
                        self.record_block_backoff(&thread_id, &turn, 5);
                        set_phase(self.generation, "watching");
                        sleep(Duration::from_secs(4)).await;
                        continue;
                    }
                    Err(code) if code.starts_with("wait_reset:") => {
                        let retry_at = code["wait_reset:".len()..]
                            .parse::<u64>()
                            .map(|ts| ts.saturating_add(5))
                            .unwrap_or_else(|_| unix_secs().saturating_add(60));
                        self.pending_recoveries.insert(
                            thread_id,
                            PendingRecovery {
                                reason: "quota_exhausted",
                                turn,
                                from: from_who,
                                retry_at,
                                transient_errors: 0,
                            },
                        );
                        let earliest = self.next_earliest_retry();
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.next_retry_at = earliest;
                            s.wait_reason = Some("quota_exhausted".into());
                        });
                        sleep(Duration::from_secs(4)).await;
                        continue;
                    }
                    Err(code)
                        if self.continuous
                            && matches!(
                                code.as_str(),
                                NO_LIMITS
                                    | "wait_read_error"
                                    | "wait_auth_error"
                                    | "wait_no_backups"
                                    | "wait_mixed"
                            ) =>
                    {
                        let reason = match code.as_str() {
                            "wait_read_error" => "quota_read_error",
                            "wait_auth_error" => "backup_auth_error",
                            "wait_no_backups" => "no_backups",
                            "wait_mixed" => "mixed_quota_and_errors",
                            _ => "quota_exhausted",
                        };
                        self.pending_recoveries.insert(
                            thread_id,
                            PendingRecovery {
                                reason,
                                turn,
                                from: from_who,
                                retry_at: unix_secs().saturating_add(60),
                                transient_errors: 0,
                            },
                        );
                        let earliest = self.next_earliest_retry();
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.next_retry_at = earliest;
                            s.wait_reason = Some(reason.into());
                        });
                        sleep(Duration::from_secs(4)).await;
                        continue;
                    }
                    Err(code)
                        if self.continuous
                            && (matches!(code.as_str(), "resumeBusy" | "lock_busy" | HISTORY)
                                || is_lock_busy_error(&code)) =>
                    {
                        let history_busy = code == HISTORY;
                        let count = self
                            .pending_recoveries
                            .get(&thread_id)
                            .map_or(0, |p| p.transient_errors);
                        self.pending_recoveries.insert(
                            thread_id.clone(),
                            PendingRecovery {
                                reason: if history_busy {
                                    "history_busy"
                                } else {
                                    "lock_busy"
                                },
                                turn,
                                from: from_who,
                                retry_at: unix_secs().saturating_add(10),
                                transient_errors: 0,
                            },
                        );
                        if history_busy {
                            apply_pending_history_error(
                                &mut self.pending_recoveries,
                                &thread_id,
                                count,
                                unix_secs(),
                            );
                        }
                        let earliest = self.next_earliest_retry();
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.thread = "auto".into();
                            s.target = "auto".into();
                            s.countdown_id = None;
                            s.countdown_until = None;
                            s.next_retry_at = earliest;
                            s.wait_reason = Some(
                                if history_busy {
                                    "history_busy"
                                } else {
                                    "lock_busy"
                                }
                                .into(),
                            );
                        });
                        sleep(Duration::from_secs(4)).await;
                        continue;
                    }
                    Err(code)
                        if self.continuous
                            && matches!(
                                code.as_str(),
                                "other_post_close" | DUPLICATE | CHANGED | API_MODE | CONFIG_ERROR
                            ) =>
                    {
                        if code == DUPLICATE {
                            self.dismissed_turns.insert((thread_id.clone(), turn));
                            self.pending_recoveries.remove(&thread_id);
                        } else if code == "other_post_close" {
                            // Never enter a close-reopen loop for the same turn across restarts (BUG-01).
                            if let Err(err) = persist_blocked_other(&self.dir, &thread_id, &turn) {
                                return Some(err);
                            }
                            self.record_block_backoff(&thread_id, &turn, 1);
                        } else if code == CHANGED {
                            self.desktop = None;
                        }
                        update_status(self.generation, |s| {
                            s.phase = "watching".into();
                            s.thread = "auto".into();
                            s.target = "auto".into();
                            s.countdown_id = None;
                            s.countdown_until = None;
                            s.next_retry_at = self.next_earliest_retry();
                        });
                        sleep(Duration::from_secs(4)).await;
                        continue;
                    }
                    Err(code) if code == "other_post_close" => {
                        if let Err(err) = persist_blocked_other(&self.dir, &thread_id, &turn) {
                            return Some(err);
                        }
                        return Some(OTHER.into());
                    }
                    Err(code)
                        if matches!(
                            code.as_str(),
                            "wait_read_error"
                                | "wait_auth_error"
                                | "wait_no_backups"
                                | "wait_mixed"
                        ) =>
                    {
                        update_status(self.generation, |s| {
                            s.wait_reason = Some(
                                match code.as_str() {
                                    "wait_read_error" => "quota_read_error",
                                    "wait_auth_error" => "backup_auth_error",
                                    "wait_mixed" => "mixed_quota_and_errors",
                                    _ => "no_backups",
                                }
                                .into(),
                            );
                        });
                        return Some(NO_LIMITS.into());
                    }
                    Err(code) => return Some(code),
                }
            }
            sleep(Duration::from_secs(4)).await;
        }
    }
    fn turn_allowed_for_auto(&self, thread_id: &str, turn_id: &str) -> bool {
        let key = (thread_id.to_owned(), turn_id.to_owned());
        if self.dismissed_turns.contains(&key) {
            return false;
        }
        if is_canceled_receipt(&self.dir, thread_id, turn_id) {
            return false;
        }
        if read_receipt(&receipt_path(&self.dir, thread_id, turn_id))
            .and_then(|v| v["state"].as_str().map(|s| s == "blocked_other"))
            .unwrap_or(false)
        {
            return false;
        }
        if let Some((_, next_at)) = self.blocked_turns.get(&key) {
            if unix_secs() < *next_at {
                return false;
            }
        }
        true
    }
    fn trigger_any(&mut self) -> R<Option<(String, String, Identity, bool)>> {
        require_chatgpt(&self.home)?;
        let cur = if self.continuous {
            let id = live(&self.home).map_err(|_| ACCOUNT)?;
            if self.from.as_ref() != Some(&id) {
                self.from = Some(id.clone());
                self.desktop = None;
                // Account changed manually -> wake only matching-identity pending recoveries; prune unrelated ones (BUG-09).
                let resumed = self.resumed_threads_for(&id);
                self.pending_recoveries
                    .retain(|tid, p| p.from == id || resumed.contains(tid));
                for p in self.pending_recoveries.values_mut() {
                    if p.transient_errors == 0 {
                        p.retry_at = 0;
                    }
                }
            }
            id
        } else {
            let expected = self.from.as_ref().ok_or(ACCOUNT)?;
            if live(&self.home)? != *expected {
                return Err(CHANGED.into());
            }
            expected.clone()
        };
        let now = unix_secs();
        // Prune stale/dismissed pending recoveries and pick any due one first.
        let pending_keys: Vec<(String, PendingRecovery)> = self
            .pending_recoveries
            .iter()
            .map(|(tid, p)| (tid.clone(), p.clone()))
            .collect();
        for (ptid, prec) in pending_keys {
            if !self.turn_allowed_for_auto(&ptid, &prec.turn) {
                self.pending_recoveries.remove(&ptid);
                continue;
            }
            if prec.from != cur {
                self.pending_recoveries.remove(&ptid);
                continue;
            }
            if now < prec.retry_at {
                continue;
            }
            match self.trigger_with_mode(&ptid, &cur, Some(&prec.turn)) {
                Ok(Some(found)) if found == prec.turn => {
                    if let Some(entry) = self.pending_recoveries.get_mut(&ptid) {
                        entry.transient_errors = 0;
                    }
                    if now >= prec.retry_at {
                        return Ok(Some((ptid, prec.turn, cur, true)));
                    }
                }
                Err(e) if e == HISTORY || e == ACCOUNT => {
                    apply_pending_history_error(
                        &mut self.pending_recoveries,
                        &ptid,
                        prec.transient_errors,
                        now,
                    );
                }
                Ok(_) | Err(_) => {
                    self.pending_recoveries.remove(&ptid);
                }
            }
        }
        if !self.auto_thread {
            return self.trigger_with_mode(&self.thread, &cur, None).map(|opt| {
                opt.filter(|turn| {
                    self.continuous
                        || !self
                            .dismissed_turns
                            .contains(&(self.thread.clone(), turn.clone()))
                })
                .map(|turn| (self.thread.clone(), turn, cur, false))
            });
        }
        let resumed = self.resumed_threads_for(&cur);
        let list = history::choices(&self.home, &cur, &resumed)?;
        for c in list {
            if !c.failed {
                continue;
            }
            if self.pending_recoveries.contains_key(&c.id) {
                continue;
            }
            if let Ok(Some(turn)) = self.trigger_with_mode(&c.id, &cur, None) {
                if !self.turn_allowed_for_auto(&c.id, &turn) {
                    continue;
                }
                return Ok(Some((c.id, turn, cur, false)));
            }
        }
        Ok(None)
    }
    fn trigger_with_mode(
        &self,
        thread_id: &str,
        from: &Identity,
        expected_stale_turn: Option<&str>,
    ) -> R<Option<String>> {
        require_chatgpt(&self.home)?;
        if !history::valid(thread_id) || !platform::held(&self.home, thread_id)? {
            return Err(CHANGED.into());
        }
        if live(&self.home)? != *from {
            return Err(CHANGED.into());
        }
        let turn = history::latest(&self.home, thread_id)?.ok_or(HISTORY)?;
        let matches = match expected_stale_turn {
            Some(want) => turn.id == want && turn.quota_failed(),
            None => turn.exhausted(unix_secs()),
        };
        if matches {
            // In one-shot mode, never re-trigger an orbit-resume turn.
            // In continuous mode, allow chaining to a fresh account (bounded by chain_counts + receipts).
            if !self.continuous
                && turn
                    .client
                    .as_deref()
                    .is_some_and(|v| v.starts_with("orbit-resume-"))
            {
                return Err(DUPLICATE.into());
            }
            return Ok(Some(turn.id));
        }
        Ok(None)
    }
    async fn execute(
        &mut self,
        thread_id: &str,
        turn: &str,
        started_at: std::time::Instant,
        from: &Identity,
        allow_stale: bool,
        root_turn_id: Option<String>,
    ) -> R<(String, String, Identity, platform::Desktop)> {
        let stale_turn = allow_stale.then_some(turn);
        let cur_desktop = match &self.desktop {
            Some(d) => {
                if platform::writer(&self.home, thread_id)? != d.server
                    || platform::identify(d.server).await? != *d
                {
                    return Err(CHANGED.into());
                }
                d.clone()
            }
            None => platform::identify(platform::writer(&self.home, thread_id)?).await?,
        };
        if self.continuous {
            history::clear_to_exit(&self.home, thread_id, turn, allow_stale)?;
            #[cfg(not(test))]
            desktop::check_codex_excluding(
                &[cur_desktop.root],
                &[cur_desktop.server],
                &cur_desktop.exe,
            )
            .map_err(|_| OTHER)?;
        }
        let (card, auth, to_who) = if self.auto_pool {
            let excluded_identities = if self.continuous {
                let (set, capped) = self.excluded_identities_for_turn(thread_id, root_turn_id);
                if capped {
                    return Err(NO_LIMITS.into());
                }
                set
            } else {
                std::collections::HashSet::new()
            };
            match choose_best_backup(&self.dir, &cur_desktop.exe, from, &excluded_identities).await
            {
                BackupScanResult::Selected(c, a, w) => (*c, a, w),
                BackupScanResult::AllExhausted { earliest_reset } => {
                    if let Some(reset_ts) = earliest_reset {
                        let within_window = if self.continuous {
                            reset_ts > unix_secs()
                        } else {
                            let remaining_secs = Duration::from_secs(8 * 3600)
                                .saturating_sub(started_at.elapsed())
                                .as_secs();
                            reset_ts > unix_secs()
                                && reset_ts.saturating_sub(unix_secs()) <= remaining_secs
                        };
                        if within_window {
                            return Err(format!("wait_reset:{reset_ts}"));
                        }
                    }
                    return Err(NO_LIMITS.into());
                }
                BackupScanResult::Mixed => return Err("wait_mixed".into()),
                BackupScanResult::NoBackupAccounts => return Err("wait_no_backups".into()),
                BackupScanResult::ReadFailed {
                    auth_errors,
                    io_errors,
                } => {
                    if io_errors == 0 && auth_errors > 0 {
                        return Err("wait_auth_error".into());
                    }
                    return Err("wait_read_error".into());
                }
            }
        } else {
            let prepared = codex_session::prepare_switch(&self.dir, &self.id).await?;
            let (card, auth, who) = target(&self.dir, &self.id)?;
            if prepared != auth || self.to.as_ref().is_some_and(|expected| expected != &who) {
                return Err(CHANGED.into());
            }
            let quota = codex_quota::desktop_limits(&cur_desktop.exe, &self.dir, &auth).await?;
            if !available(&quota) {
                return Err(NO_LIMITS.into());
            }
            (card, auth, who)
        };
        update_status(self.generation, |s| {
            s.target = card.id.clone();
            s.target_label = Some(card.label.clone());
            s.wait_reason = None;
        });
        let (decision, countdown_id) = self.run_countdown(thread_id, turn, &card.label).await;
        match decision {
            CountdownDecision::Cancel => return Err(USER_CANCELED.into()),
            CountdownDecision::WaitForIdle => {
                if history::clear_to_exit(&self.home, thread_id, turn, allow_stale).is_err() {
                    return Err("defer_idle".into());
                }
            }
            CountdownDecision::Now => {}
        }
        // BUG-41: retry acquiring APP_CHANGE and session_guard with bounded backoff when quota refresh holds lock.
        let mut _lock = None;
        let mut _guard = None;
        for attempt in 0..8 {
            if self.is_canceled(countdown_id.as_deref()) {
                return Err(USER_CANCELED.into());
            }
            match updates::APP_CHANGE.try_lock() {
                Ok(l) => match session_guard(&self.dir) {
                    Ok(g) => {
                        _lock = Some(l);
                        _guard = Some(g);
                        break;
                    }
                    Err(e) if is_lock_busy_error(&e) && attempt < 7 => {
                        drop(l);
                        sleep(Duration::from_millis(600)).await;
                    }
                    Err(e) if is_lock_busy_error(&e) => return Err("resumeBusy".into()),
                    Err(e) => return Err(e),
                },
                Err(_) if attempt < 7 => {
                    sleep(Duration::from_millis(600)).await;
                }
                Err(_) => return Err("resumeBusy".into()),
            }
        }
        let (_lock, _guard) = match (_lock, _guard) {
            (Some(l), Some(g)) => (l, g),
            _ => return Err("resumeBusy".into()),
        };
        if self.is_canceled(countdown_id.as_deref()) {
            return Err(USER_CANCELED.into());
        }
        let (card, now, who) = target(&self.dir, &card.id)?;
        if now != auth
            || who != to_who
            || self
                .trigger_with_mode(thread_id, from, stale_turn)?
                .as_deref()
                != Some(turn)
        {
            return Err(CHANGED.into());
        }
        if platform::writer(&self.home, thread_id)? != cur_desktop.server {
            return Err(CHANGED.into());
        }
        history::clear_to_exit(&self.home, thread_id, turn, allow_stale)?;
        // Check for other Codex CLI processes BEFORE acquiring claim or closing Desktop (BUG-01).
        #[cfg(not(test))]
        if desktop::check_codex_excluding(
            &[cur_desktop.root],
            &[cur_desktop.server],
            &cur_desktop.exe,
        )
        .is_err()
        {
            return Err(OTHER.into());
        }
        // Acquire atomic receipt BEFORE preserving/closing/swapping so duplicates never close Codex.
        let manual_override = !self.continuous;
        let mut claim_guard =
            ClaimGuard::acquire(&self.dir, &self.home, thread_id, turn, manual_override)?;
        let parent = self.home.parent().ok_or(HISTORY)?;
        let pre_close_auth = read_opt(&self.home.join("auth.json")).ok().flatten();
        preserve_live_opts(
            parent,
            &self.dir,
            "codex",
            &mut read_book(&self.dir)?,
            Some(&card.id),
            false,
        )?;
        set_phase(self.generation, "restarting");
        platform::close(&cur_desktop, || {
            if self.is_canceled(countdown_id.as_deref()) {
                return Err(USER_CANCELED.into());
            }
            #[cfg(not(test))]
            if desktop::check_codex_excluding(
                &[cur_desktop.root],
                &[cur_desktop.server],
                &cur_desktop.exe,
            )
            .is_err()
            {
                return Err(OTHER.into());
            }
            if self
                .trigger_with_mode(thread_id, from, stale_turn)?
                .as_deref()
                != Some(turn)
                || platform::writer(&self.home, thread_id)? != cur_desktop.server
            {
                return Err(CHANGED.into());
            }
            history::clear_to_exit(&self.home, thread_id, turn, allow_stale)
        })
        .await?;
        #[cfg(not(test))]
        {
            let idle = platform::wait_for_idle().await;
            if !idle {
                claim_guard.mark_failed_before_submit()?;
                if platform::open(thread_id).is_err() {
                    update_status(self.generation, |s| {
                        s.rollback_state = Some("unverified".into());
                        s.active_account = live(&self.home).ok().map(|i| i.email);
                    });
                }
                return Err("other_post_close".into());
            }
        }
        // Ensure the old process released the writer and did not refresh to a different user on exit.
        let previous_auth = read_opt(&self.home.join("auth.json"))
            .ok()
            .flatten()
            .or(pre_close_auth);
        let swap = (|| -> R<()> {
            require_chatgpt(&self.home)?;
            if platform::held(&self.home, thread_id)? || live(&self.home)? != *from {
                return Err(CHANGED.into());
            }
            history::clear_to_exit(&self.home, thread_id, turn, allow_stale)?;
            let mut book = read_book(&self.dir)?;
            preserve_live_opts(parent, &self.dir, "codex", &mut book, Some(&card.id), false)?;
            if read_opt(&self.home.join("auth.json"))? != previous_auth {
                return Err(CHANGED.into());
            }
            // Mark `swapping` before modifying disk, and `swapped` strictly AFTER `restore_files` succeeds (BUG-07).
            claim_guard.mark_stage_swapping()?;
            if let Err(err) = restore_files(parent, "codex", &card.files, &None) {
                let current_id = live(&self.home).ok();
                let rollback_ok =
                    if current_id.as_ref() == Some(from) || current_id.as_ref() == Some(&to_who) {
                        write_opt(&self.home.join("auth.json"), &previous_auth).is_ok()
                            && live(&self.home).ok().as_ref() == Some(from)
                    } else {
                        false
                    };
                if rollback_ok {
                    claim_guard.mark_failed_before_submit()?;
                } else {
                    claim_guard.mark_ambiguous()?;
                }
                let actual = live(&self.home).ok();
                update_status(self.generation, |s| {
                    s.rollback_state = Some(if rollback_ok {
                        "restored".into()
                    } else if actual.is_some() {
                        "rollback_failed".into()
                    } else {
                        "unverified".into()
                    });
                    s.active_account = actual.map(|i| i.email);
                });
                return Err(err);
            }
            claim_guard.mark_stage_swapped()?;
            if live(&self.home).ok() != Some(to_who.clone()) || platform::open(thread_id).is_err() {
                let cur_id = live(&self.home).ok();
                // Do not overwrite if an external app changed the session to an unrelated identity (BUG-10).
                let can_restore = cur_id.as_ref() == Some(&to_who) || cur_id.as_ref() == Some(from);
                if can_restore
                    && write_opt(&self.home.join("auth.json"), &previous_auth).is_ok()
                    && live(&self.home).ok().as_ref() == Some(from)
                {
                    claim_guard.mark_failed_before_submit()?;
                    let reopened = platform::open(thread_id).is_ok();
                    update_status(self.generation, |s| {
                        s.rollback_state = Some(if reopened {
                            "restored".into()
                        } else {
                            "unverified".into()
                        });
                        s.active_account = Some(from.email.clone());
                    });
                    return Err(OPEN.into());
                }
                claim_guard.mark_ambiguous()?;
                let actual = live(&self.home).ok();
                let state = match actual.as_ref() {
                    Some(id) if id == from => "restored",
                    Some(id) if id == &to_who => "rollback_failed",
                    _ => "unverified",
                };
                update_status(self.generation, |s| {
                    s.rollback_state = Some(state.into());
                    s.active_account = actual.map(|i| i.email);
                });
                return Err("resumeOpenKeptNew".into());
            }
            Ok(())
        })();
        if let Err(e) = swap {
            if e == OTHER {
                claim_guard.mark_failed_before_submit()?;
                if !platform::held(&self.home, thread_id).unwrap_or(true) {
                    platform::open(thread_id)?;
                }
                return Err("other_post_close".into());
            }
            if e != OPEN && e != "resumeOpenKeptNew" {
                let actual = live(&self.home).ok();
                let state = verify_post_close_state(actual.as_ref(), from, &to_who);
                update_status(self.generation, |s| {
                    s.rollback_state = Some(state.into());
                    s.active_account = actual.map(|i| i.email);
                });
                if !platform::held(&self.home, thread_id).unwrap_or(false)
                    && platform::open(thread_id).is_err()
                {
                    update_status(self.generation, |s| {
                        s.rollback_state = Some("unverified".into());
                    });
                }
            }
            return Err(e);
        }
        let deadline = std::time::Instant::now() + Duration::from_secs(45);
        let mut new = None;
        while std::time::Instant::now() < deadline {
            sleep(Duration::from_millis(750)).await;
            let Ok(true) = platform::held(&self.home, thread_id) else {
                continue;
            };
            let Ok(owner) = platform::writer(&self.home, thread_id) else {
                continue;
            };
            let Ok(next) = platform::identify(owner).await else {
                continue;
            };
            let different_server = next.server != cur_desktop.server
                || (cur_desktop.server_start > 0 && next.server_start != cur_desktop.server_start);
            if next.root != cur_desktop.root && different_server {
                new = Some(next);
                break;
            }
        }
        let Some(next) = new else {
            // BUG-10: only rollback auth.json if Desktop is not holding thread, Codex is idle,
            // live identity is still `to_who`, and no new turn was started by the user.
            let not_held = !platform::held(&self.home, thread_id).unwrap_or(true);
            #[cfg(not(test))]
            let codex_idle = desktop::check("codex").await.is_ok();
            #[cfg(test)]
            let codex_idle = true;
            let same_user = live(&self.home).ok().as_ref() == Some(&to_who);
            let same_turn = history::latest(&self.home, thread_id)
                .ok()
                .flatten()
                .is_some_and(|t| t.id == turn);
            if not_held && codex_idle && same_user && same_turn {
                if write_opt(&self.home.join("auth.json"), &previous_auth).is_ok()
                    && live(&self.home).ok().as_ref() == Some(from)
                {
                    claim_guard.mark_failed_before_submit()?;
                    let reopened = platform::open(thread_id).is_ok();
                    update_status(self.generation, |s| {
                        s.rollback_state = Some(if reopened {
                            "restored".into()
                        } else {
                            "unverified".into()
                        });
                        s.active_account = Some(from.email.clone());
                    });
                    return Err(OPEN.into());
                }
                claim_guard.mark_ambiguous()?;
                let actual = live(&self.home).ok();
                let state = match actual.as_ref() {
                    Some(id) if id == from => "restored",
                    Some(id) if id == &to_who => "rollback_failed",
                    _ => "unverified",
                };
                update_status(self.generation, |s| {
                    s.rollback_state = Some(state.into());
                    s.active_account = actual.map(|i| i.email);
                });
                return Err("resumeOpenKeptNew".into());
            }
            claim_guard.mark_failed_before_submit()?;
            let actual = live(&self.home).ok();
            let state = verify_post_close_state(actual.as_ref(), from, &to_who);
            update_status(self.generation, |s| {
                s.rollback_state = Some(state.into());
                s.active_account = actual.map(|i| i.email);
            });
            return Err("resumeOpenKeptNew".into());
        };
        if let Err(err) = (|| -> R<()> {
            if live(&self.home)? != to_who
                || platform::writer(&self.home, thread_id)? != next.server
            {
                let actual = live(&self.home).ok();
                update_status(self.generation, |s| {
                    s.rollback_state = Some("unverified".into());
                    s.active_account = actual.map(|i| i.email);
                });
                return Err(CHANGED.into());
            }
            history::clear_to_exit(&self.home, thread_id, turn, allow_stale)
        })() {
            claim_guard.mark_failed_before_submit()?;
            return Err(if err == OTHER {
                "other_post_close".into()
            } else {
                err
            });
        }
        // `submit()` calls `claim_guard.mark_submitting()` ONLY immediately before `thread/queue/add` (BUG-28).
        let client = format!("orbit-resume-{}", uuid::Uuid::new_v4());
        match self
            .submit(
                &next,
                thread_id,
                &to_who,
                turn,
                &client,
                allow_stale,
                &mut claim_guard,
            )
            .await
        {
            Ok(()) => {}
            Err(SubmitErr::BeforeSend(code)) => {
                claim_guard.mark_failed_before_submit()?;
                return Err(if code == OTHER {
                    "other_post_close".into()
                } else {
                    code
                });
            }
            Err(SubmitErr::Uncertain(code)) => {
                claim_guard.mark_ambiguous()?;
                return Err(code);
            }
        }
        for _ in 0..45 {
            sleep(Duration::from_secs(1)).await;
            let Ok(Some(next_turn)) = history::latest(&self.home, thread_id) else {
                continue;
            };
            if next_turn.id != turn && next_turn.client.as_deref() == Some(&client) {
                let outcome = match next_turn.status.as_str() {
                    "failed" | "interrupted" => {
                        if self.continuous && next_turn.quota_failed() {
                            claim_guard.mark_committed("quota_failed")?;
                            return Ok(("quota_failed".into(), card.label, to_who, next));
                        }
                        claim_guard.mark_committed("failed")?;
                        return Err("resumeFailed".into());
                    }
                    "completed" => "completed".to_owned(),
                    _ => "started".to_owned(),
                };
                claim_guard.mark_committed(&outcome)?;
                return Ok((outcome, card.label, to_who, next));
            }
        }
        claim_guard.mark_ambiguous()?;
        Err(UNKNOWN.into())
    }
    #[allow(clippy::too_many_arguments)]
    async fn submit(
        &self,
        next: &platform::Desktop,
        thread_id: &str,
        to_who: &Identity,
        turn: &str,
        client: &str,
        allow_stale: bool,
        claim_guard: &mut ClaimGuard,
    ) -> Result<(), SubmitErr> {
        let mut child = tokio::process::Command::new(&next.exe)
            .args([
                "app-server",
                "-c",
                "cli_auth_credentials_store=\"ephemeral\"",
            ])
            .env("CODEX_HOME", &self.home)
            .current_dir(&self.dir)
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
            .map_err(|_| SubmitErr::BeforeSend(UNKNOWN.into()))?;
        let _job = child.id().and_then(desktop::KillJob::attach_pid);
        let _probe = child.id().map(desktop::ProbeGuard::register);
        let mut input = child
            .stdin
            .take()
            .ok_or_else(|| SubmitErr::BeforeSend(UNKNOWN.into()))?;
        let mut lines = AsyncBufReader::new(
            child
                .stdout
                .take()
                .ok_or_else(|| SubmitErr::BeforeSend(UNKNOWN.into()))?,
        )
        .lines();
        let mut send_started = false;
        let exchange = async {
            use codex_quota::rpc;
            let init = json!({
                "clientInfo":{"name":"orbit","version":env!("CARGO_PKG_VERSION")},
                "capabilities":{"experimentalApi":true},
            });
            rpc(&mut input, &mut lines, 1, "initialize", init)
                .await
                .map_err(|_| SubmitErr::BeforeSend(UNKNOWN.into()))?;
            input
                .write_all(b"{\"method\":\"initialized\"}\n")
                .await
                .map_err(|_| SubmitErr::BeforeSend(UNKNOWN.into()))?;
            let list = rpc(
                &mut input,
                &mut lines,
                2,
                "thread/queue/list",
                json!({"threadId":thread_id}),
            )
            .await
            .map_err(|_| SubmitErr::BeforeSend(UNKNOWN.into()))?;
            if list["data"] != json!([]) || !list["nextCursor"].is_null() {
                return Err(SubmitErr::BeforeSend(OTHER.to_owned()));
            }
            if live(&self.home).ok().as_ref() != Some(to_who)
                || platform::writer(&self.home, thread_id).ok() != Some(next.server)
            {
                return Err(SubmitErr::BeforeSend(CHANGED.into()));
            }
            history::clear_to_exit(&self.home, thread_id, turn, allow_stale)
                .map_err(SubmitErr::BeforeSend)?;
            let message = "Continue the original task from the last verified progress before the usage limit. \
                Check existing changes and results first. Do not repeat completed actions or external side effects. \
                If any prior action is uncertain, ask before repeating it.";
            let params = json!({
                "threadId": thread_id,
                "clientUserMessageId": client,
                "input":[{"type":"text","text":message}],
            });
            // Persist `submitting` strictly right before the side-effecting RPC call (BUG-28).
            claim_guard
                .mark_submitting()
                .map_err(SubmitErr::BeforeSend)?;
            set_phase(self.generation, "submitting");
            send_started = true;
            let reply = rpc(&mut input, &mut lines, 3, "thread/queue/add", params)
                .await
                .map_err(|_| SubmitErr::Uncertain(UNKNOWN.into()))?;
            if reply["queuedSubmission"]["clientUserMessageId"] != client {
                return Err(SubmitErr::Uncertain(UNKNOWN.into()));
            }
            Ok(())
        };
        let result = timeout(Duration::from_secs(20), exchange).await;
        drop(input);
        if timeout(Duration::from_secs(2), child.wait()).await.is_err() {
            let _ = child.kill().await;
            let _ = child.wait().await;
        }
        match result {
            Ok(inner) => inner,
            Err(_) => {
                if send_started {
                    Err(SubmitErr::Uncertain(UNKNOWN.into()))
                } else {
                    Err(SubmitErr::BeforeSend(UNKNOWN.into()))
                }
            }
        }
    }
}

enum SubmitErr {
    BeforeSend(String),
    Uncertain(String),
}
fn verify_post_close_state(
    actual: Option<&Identity>,
    from: &Identity,
    to: &Identity,
) -> &'static str {
    match actual {
        Some(id) if id == from => "restored",
        Some(id) if id == to => "kept_new",
        _ => "unverified",
    }
}
fn available(limits: &Value) -> bool {
    limits["blocked"] != true
        && limits["windows"].as_array().is_some_and(|rows| {
            !rows.is_empty()
                && rows.iter().all(|r| {
                    r["used"]
                        .as_f64()
                        .is_some_and(|p| (0.0..100.0).contains(&p))
                })
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    #[test]
    fn resume_waits_for_chatgpt_and_fails_closed_on_invalid_config() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let cfg = home.join("config.toml");
        require_chatgpt(home).unwrap();
        for provider in ["orbit_direct", "OpenAI", "gateway"] {
            fs::write(&cfg, format!("model_provider = '{provider}'")).unwrap();
            assert_eq!(require_chatgpt(home).unwrap_err(), API_MODE);
        }
        for invalid in ["model_provider = 1", "model_provider = ["] {
            fs::write(&cfg, invalid).unwrap();
            assert_eq!(require_chatgpt(home).unwrap_err(), CONFIG_ERROR);
        }
        fs::write(cfg, "model_provider = 'openai'").unwrap();
        require_chatgpt(home).unwrap();
    }

    #[test]
    fn target_accepts_custom_non_email_label() {
        let tmp = tempfile::tempdir().unwrap();
        let claims = json!({
            "email": "work@example.com",
            "https://api.openai.com/auth": {
                "chatgpt_account_id": "acct-1",
                "chatgpt_user_id": "user-1"
            }
        });
        let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(claims.to_string());
        let jwt = format!("hdr.{b64}.sig");
        let auth =
            json!({"tokens": {"account_id": "acct-1", "access_token": jwt, "id_token": jwt}});
        let mut book = AppAccountBook::default();
        book.apps.insert(
            "codex".into(),
            vec![AppAccount {
                id: "work".into(),
                label: "Work".into(),
                files: SessionFiles::from([("auth.json".into(), Some(auth.to_string()))]),
                ..Default::default()
            }],
        );
        save_book(tmp.path(), &book).unwrap();
        let (_, _, who) = target(tmp.path(), "work").unwrap();
        assert_eq!(who.email, "work@example.com");
    }

    #[test]
    fn recovery_reset_and_countdown_scoping() {
        let plan = |times: &[Option<u64>]| recovery_reset(times.iter().copied(), 100);
        assert_eq!(plan(&[Some(130), Some(120)]), Some(130));
        assert_eq!(plan(&[Some(110), None]), None);
        assert_eq!(plan(&[Some(100)]), None);
        assert_eq!(plan(&[Some(86_501)]), None);
        assert_eq!(plan(&[]), None);

        let cid = uuid::Uuid::new_v4().to_string();
        let gen = uuid::Uuid::new_v4();
        *current() = Some(Status {
            generation: gen,
            generation_id: gen.to_string(),
            phase: "countdown".into(),
            thread: "auto".into(),
            target: "work".into(),
            countdown_id: Some(cid.clone()),
            countdown_until: Some(unix_secs() + 10),
            target_label: Some("Work".into()),
            next_retry_at: None,
            auto_pool: true,
            continuous: true,
            switches: 0,
            switch_event_id: None,
            last_switched_to: None,
            last_switched_at: None,
            last_outcome: None,
            rollback_state: None,
            active_account: None,
            wait_reason: None,
            active_dir: None,
            active_turn: None,
        });
        assert!(!codex_resume_defer("wrong-id".into(), "cancel".into()).unwrap());
        assert!(codex_resume_defer(cid.clone(), "wait_for_idle".into()).unwrap());
        assert!(!codex_resume_defer(cid, "now".into()).unwrap());
        *current() = None;
    }

    #[test]
    fn available_checks_blocked_and_used_limits() {
        assert!(available(&json!({"windows":[{"used":0},{"used":99.5}]})));
        assert!(!available(&json!({"blocked":true,"windows":[{"used":10}]})));
        assert!(!available(&json!({"windows":[{"used":100}]})));
        assert!(!available(&json!({"windows":[]})));
    }

    fn checked_backup(id: &str, plan: &str, quota: Value) -> BackupProbeOutcome {
        let card = AppAccount {
            id: id.into(),
            plan: plan.into(),
            ..Default::default()
        };
        let who = Identity {
            workspace: id.into(),
            user: id.into(),
            email: format!("{id}@example.invalid"),
        };
        BackupProbeOutcome::Checked(Box::new(card), json!({"id":id}), who, Box::new(quota))
    }

    fn assert_selected(results: Vec<BackupProbeOutcome>, expected: &str) {
        let BackupScanResult::Selected(card, auth, who) = select_backup(results, 0, 100) else {
            panic!("expected a usable backup");
        };
        assert_eq!(card.id, expected);
        assert_eq!(who.user, expected);
        assert_eq!(auth["id"], expected);
    }

    #[test]
    fn backup_uses_nearest_future_reset_before_remaining_quota_or_plan() {
        // The weekly limit on the second account resets before either five-hour limit.
        let later = || {
            checked_backup(
                "later",
                "team",
                json!({"windows":[
                    {"used":1,"reset":500}, {"used":2,"reset":1500}
                ]}),
            )
        };
        let soon = || {
            checked_backup(
                "soon",
                "free",
                json!({"windows":[
                    {"used":99.5,"reset":600}, {"used":91,"reset":120}
                ]}),
            )
        };
        assert_selected(vec![later(), soon()], "soon");
        assert_selected(vec![soon(), later()], "soon");
    }

    #[test]
    fn backup_ignores_past_or_missing_resets_when_a_future_reset_exists() {
        assert_selected(
            vec![
                checked_backup("unknown", "team", json!({"windows":[{"used":0}]})),
                checked_backup(
                    "stale",
                    "team",
                    json!({"windows":[
                        {"used":0,"reset":99}, {"used":0,"reset":100}, {"used":0,"reset":400}
                    ]}),
                ),
                checked_backup(
                    "valid",
                    "plus",
                    json!({"windows":[
                        {"used":20,"reset":null}, {"used":30,"reset":300}
                    ]}),
                ),
            ],
            "valid",
        );
    }

    #[test]
    fn backup_ties_keep_saved_order_regardless_of_quota_or_plan() {
        for reset in [None, Some(150)] {
            let first = checked_backup(
                "first",
                "free",
                json!({"windows":[{"used":99,"reset":reset}]}),
            );
            let second = checked_backup(
                "second",
                "team",
                json!({"windows":[{"used":0,"reset":reset}]}),
            );
            assert_selected(vec![first, second], "first");
        }
    }

    #[test]
    fn backup_never_selects_blocked_empty_or_depleted_accounts() {
        assert_selected(
            vec![
                checked_backup(
                    "blocked",
                    "team",
                    json!({"blocked":true,"windows":[{"used":0,"reset":101}]}),
                ),
                checked_backup("empty", "team", json!({"windows":[]})),
                checked_backup(
                    "depleted",
                    "team",
                    json!({"windows":[
                        {"used":2,"reset":103}, {"used":100,"reset":104}
                    ]}),
                ),
                BackupProbeOutcome::AuthError,
                BackupProbeOutcome::IoError,
                checked_backup(
                    "usable",
                    "free",
                    json!({"windows":[{"used":40,"reset":null}]}),
                ),
            ],
            "usable",
        );
    }

    #[test]
    fn exhausted_backups_wait_until_one_account_has_all_windows_available() {
        let result = select_backup(
            vec![
                checked_backup(
                    "one",
                    "team",
                    json!({"windows":[
                        {"used":100,"reset":110}, {"used":100,"reset":400}
                    ]}),
                ),
                checked_backup("two", "team", json!({"windows":[{"used":100,"reset":300}]})),
            ],
            0,
            100,
        );
        assert!(matches!(
            result,
            BackupScanResult::AllExhausted {
                earliest_reset: Some(300)
            }
        ));
    }

    #[test]
    fn claim_guard_releases_uncommitted_and_blocks_after_submitting() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        {
            let g = ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-1", false).unwrap();
            assert_eq!(
                ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-1", false).unwrap_err(),
                DUPLICATE
            );
            drop(g);
        }
        let mut g2 = ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-1", false).unwrap();
        g2.mark_submitting().unwrap();
        drop(g2);
        assert_eq!(
            ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-1", false).unwrap_err(),
            DUPLICATE
        );

        let mut g3 = ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-2", false).unwrap();
        g3.mark_ambiguous().unwrap();
        drop(g3);
        assert_eq!(
            ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-2", false).unwrap_err(),
            DUPLICATE
        );

        // BUG-07: blocked_other persists across restart for auto, allows manual override
        persist_blocked_other(tmp.path(), "thr-1", "turn-3").unwrap();
        assert_eq!(
            ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-3", false).unwrap_err(),
            OTHER
        );
        let manual_other = ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-3", true).unwrap();
        drop(manual_other);

        // BUG-07: dead `swapping` receipt converts to ambiguous / DUPLICATE (never auto-retried)
        let p_swap = receipt_path(tmp.path(), "thr-1", "turn-swap");
        write_atomic_receipt(
            &p_swap,
            &json!({"state":"in_progress","stage":"swapping","pid":999999,"pid_start_ms":1,"at":100}),
        )
        .unwrap();
        assert_eq!(
            ClaimGuard::acquire(tmp.path(), &home, "thr-1", "turn-swap", false).unwrap_err(),
            DUPLICATE
        );
        assert_eq!(read_receipt(&p_swap).unwrap()["state"], "ambiguous");
    }

    #[test]
    fn durable_cancel_writes_receipt_synchronously() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        let cid = uuid::Uuid::new_v4().to_string();
        let gen = uuid::Uuid::new_v4();
        *current() = Some(Status {
            generation: gen,
            generation_id: gen.to_string(),
            phase: "countdown".into(),
            thread: "t-sync".into(),
            target: "work".into(),
            countdown_id: Some(cid.clone()),
            countdown_until: Some(unix_secs() + 10),
            target_label: Some("Work".into()),
            next_retry_at: None,
            auto_pool: true,
            continuous: true,
            switches: 0,
            switch_event_id: None,
            last_switched_to: None,
            last_switched_at: None,
            last_outcome: None,
            rollback_state: None,
            active_account: None,
            wait_reason: None,
            active_dir: Some(dir.clone()),
            active_turn: Some(("t-sync".into(), "turn-cancel".into())),
        });
        assert!(codex_resume_defer(cid, "cancel".into()).unwrap());
        assert!(is_canceled_receipt(&dir, "t-sync", "turn-cancel"));
        *current() = None;
    }

    #[tokio::test]
    async fn choose_best_backup_reports_no_backups_separately_from_exhausted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        fs::create_dir_all(&dir).unwrap();
        save_book(&dir, &AppAccountBook::default()).unwrap();
        let from = Identity {
            workspace: "ws-a".into(),
            user: "u-a".into(),
            email: "a@example.com".into(),
        };
        let res = choose_best_backup(
            &dir,
            Path::new("codex.exe"),
            &from,
            &std::collections::HashSet::new(),
        )
        .await;
        assert!(matches!(res, BackupScanResult::NoBackupAccounts));
    }

    #[test]
    fn thread_chains_persist_and_reset_on_new_user_turn() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let hdb = rusqlite::Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        hdb.execute_batch(
            "CREATE TABLE thread_turns (thread_id TEXT, turn_id TEXT, status TEXT, error_json TEXT, completed_at INTEGER, rollout_ordinal INTEGER);
             CREATE TABLE thread_items (thread_id TEXT, turn_id TEXT, item_type TEXT, item_json TEXT, rollout_ordinal INTEGER);",
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_turns VALUES ('t-chain', 'u2', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', 200, 2)",
            [],
        )
        .unwrap();
        hdb.execute(
            "INSERT INTO thread_items VALUES ('t-chain', 'u2', 'userMessage', '{\"clientId\":\"user-new\"}', 2)",
            [],
        )
        .unwrap();
        drop(hdb);

        let mut chains = BTreeMap::new();
        chains.insert(
            "t-chain".into(),
            ThreadChain {
                root_turn_id: Some("u1".into()),
                last_target_workspace: "ws-b".into(),
                last_target_user: "u-b".into(),
                used_identities: vec![("ws-a".into(), "u-a".into()), ("ws-b".into(), "u-b".into())],
                used_users: vec!["u-a".into(), "u-b".into()],
                switches: 2,
                updated_at: 100,
            },
        );
        save_chains(&dir, &chains).unwrap();
        let loaded = load_chains(&dir).unwrap();
        assert_eq!(loaded["t-chain"].used_users, vec!["u-a", "u-b"]);
        assert_eq!(loaded["t-chain"].last_target_workspace, "ws-b");
        assert_eq!(loaded["t-chain"].last_target_user, "u-b");
        assert_eq!(loaded["t-chain"].switches, 2);

        // New user turn `u2` resets the recovery chain's used_users and switches
        let mut plan = Plan {
            generation: uuid::Uuid::new_v4(),
            home: home.clone(),
            dir: dir.clone(),
            thread: "auto".into(),
            id: "auto".into(),
            auto_thread: true,
            auto_pool: true,
            continuous: true,
            countdown_secs: 0,
            from: None,
            to: None,
            desktop: None,
            dismissed_turns: std::collections::HashSet::new(),
            pending_recoveries: BTreeMap::new(),
            blocked_turns: std::collections::HashMap::new(),
            chains: loaded,
            last_book_sig: None,
        };
        let root = history::latest_user_turn_id(&plan.home, "t-chain").unwrap();
        assert!(plan
            .excluded_identities_for_turn("t-chain", root)
            .0
            .is_empty());
        assert_eq!(plan.chains["t-chain"].root_turn_id.as_deref(), Some("u2"));
        assert_eq!(plan.chains["t-chain"].switches, 0);
        let receipt = receipt_path(&dir, "t-chain", "u2");
        fs::write(&receipt, []).unwrap();
        assert_eq!(
            ClaimGuard::acquire(&dir, &home, "t-chain", "u2", false).unwrap_err(),
            "resumeLegacyReceipt"
        );
        let manual = ClaimGuard::acquire(&dir, &home, "t-chain", "u2", true).unwrap();
        drop(manual);

        // BUG-11: corrupt chains.json returns Err(HISTORY) instead of silently emptying history
        fs::write(chains_path(&dir), b"{not-json").unwrap();
        assert_eq!(load_chains(&dir).unwrap_err(), HISTORY);

        // book_signature detects same-size byte changes immediately (BUG-09)
        fs::write(dir.join("sessions.dat"), b"aaaa").unwrap();
        let sig1 = book_signature(&dir).unwrap();
        fs::write(dir.join("sessions.dat"), b"aaab").unwrap();
        let sig2 = book_signature(&dir).unwrap();
        assert_ne!(sig1, sig2);
    }

    #[test]
    fn round4_regression_mixed_scan_corrupt_receipt_and_identity_verify() {
        // BUG-30: mixed exhausted + read/auth errors must NOT return AllExhausted
        let mixed = classify_backup_scan(None, Some(999_999), 2, 1, 0);
        assert!(matches!(mixed, BackupScanResult::Mixed));
        let all = classify_backup_scan(None, Some(999_999), 2, 0, 0);
        assert!(matches!(all, BackupScanResult::AllExhausted { .. }));
        assert!(is_auth_error_msg("401 unauthorized token expired"));
        assert!(!is_auth_error_msg("connection timed out"));

        // BUG-07: corrupt receipt JSON returns UNKNOWN, not DUPLICATE
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(dir.join("codex-resume")).unwrap();
        fs::write(receipt_path(&dir, "t-corrupt", "u1"), b"{broken").unwrap();
        assert_eq!(
            ClaimGuard::acquire(&dir, &home, "t-corrupt", "u1", false).unwrap_err(),
            UNKNOWN
        );

        // BUG-10: strict identity comparison for post-close verification
        let a = Identity {
            workspace: "ws-a".into(),
            user: "u-a".into(),
            email: "a@example.com".into(),
        };
        let b = Identity {
            workspace: "ws-b".into(),
            user: "u-b".into(),
            email: "b@example.com".into(),
        };
        let c = Identity {
            workspace: "ws-c".into(),
            user: "u-a".into(),
            email: "a@example.com".into(),
        };
        assert_eq!(verify_post_close_state(Some(&a), &a, &b), "restored");
        assert_eq!(verify_post_close_state(Some(&b), &a, &b), "kept_new");
        assert_eq!(verify_post_close_state(Some(&c), &a, &b), "unverified");
        assert_eq!(verify_post_close_state(None, &a, &b), "unverified");

        // BUG-11: populated used_identities must NOT add legacy ("", user) wildcard
        let mut chains = BTreeMap::new();
        chains.insert(
            "t-ws".into(),
            ThreadChain {
                root_turn_id: Some("u1".into()),
                last_target_workspace: "ws-a".into(),
                last_target_user: "u-a".into(),
                used_identities: vec![("ws-a".into(), "u-a".into())],
                used_users: vec!["u-a".into()],
                switches: 1,
                updated_at: 100,
            },
        );
        let mut plan = Plan {
            generation: uuid::Uuid::new_v4(),
            home: home.clone(),
            dir: dir.clone(),
            thread: "auto".into(),
            id: "auto".into(),
            auto_thread: true,
            auto_pool: true,
            continuous: true,
            countdown_secs: 0,
            from: None,
            to: None,
            desktop: None,
            dismissed_turns: std::collections::HashSet::new(),
            pending_recoveries: BTreeMap::new(),
            blocked_turns: std::collections::HashMap::new(),
            chains,
            last_book_sig: None,
        };
        let (excluded, capped) = plan.excluded_identities_for_turn("t-ws", Some("u1".into()));
        assert!(!capped);
        assert!(excluded.contains(&("ws-a".into(), "u-a".into())));
        assert!(!excluded.contains(&(String::new(), "u-a".into())));
        assert!(!excluded.contains(&("ws-b".into(), "u-a".into())));
        assert!(plan.resumed_threads_for(&a).contains("t-ws"));
        assert!(!plan.resumed_threads_for(&c).contains("t-ws"));

        // BUG-38: transient HISTORY errors retain PendingRecovery with capped exponential backoff
        let mut pending = BTreeMap::new();
        pending.insert(
            "t-err".into(),
            PendingRecovery {
                reason: "history_busy",
                turn: "turn-1".into(),
                from: a.clone(),
                retry_at: 0,
                transient_errors: 0,
            },
        );
        apply_pending_history_error(&mut pending, "t-err", 0, 1000);
        assert_eq!(pending["t-err"].transient_errors, 1);
        assert_eq!(pending["t-err"].retry_at, 1015);
        apply_pending_history_error(&mut pending, "t-err", 7, 1000);
        assert_eq!(pending["t-err"].transient_errors, 8);
        assert_eq!(pending["t-err"].retry_at, 1120);
        apply_pending_history_error(&mut pending, "t-err", 8, 1000);
        assert_eq!(pending["t-err"].retry_at, 1120);
        apply_pending_history_error(&mut pending, "t-err", 9, 1120);
        assert_eq!(pending["t-err"].retry_at, 1240);
        plan.chains
            .get_mut("t-ws")
            .unwrap()
            .last_target_workspace
            .clear();
        assert!(!plan.resumed_threads_for(&a).contains("t-ws"));
    }

    #[test]
    fn claim_guard_crash_recovery_and_persistent_cancel() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("dir");
        let home = tmp.path().join("home");
        fs::create_dir_all(&home).unwrap();
        let db = rusqlite::Connection::open(home.join("thread_history_1.sqlite")).unwrap();
        db.execute_batch(
            "CREATE TABLE thread_turns (thread_id TEXT, turn_id TEXT, status TEXT, error_json TEXT, completed_at INTEGER, rollout_ordinal INTEGER);
             CREATE TABLE thread_items (thread_id TEXT, turn_id TEXT, item_type TEXT, item_json TEXT, rollout_ordinal INTEGER);",
        )
        .unwrap();
        db.execute(
            "INSERT INTO thread_turns VALUES ('t-rec', 'u1', 'failed', '{\"codexErrorInfo\":\"usageLimitExceeded\"}', 100, 1)",
            [],
        )
        .unwrap();
        drop(db);

        // Stale dead pre_close receipt with clean history/queue recovers safely
        let p = receipt_path(&dir, "t-rec", "u1");
        write_atomic_receipt(
            &p,
            &json!({"state":"in_progress","stage":"pre_close","pid":999999,"pid_start_ms":1,"at":100}),
        )
        .unwrap();
        let mut recovered = ClaimGuard::acquire(&dir, &home, "t-rec", "u1", false).unwrap();
        recovered.mark_stage_swapped().unwrap();
        drop(recovered);

        // Dead `swapped` receipt must NOT auto-recover; becomes ambiguous / DUPLICATE
        assert_eq!(
            ClaimGuard::acquire(&dir, &home, "t-rec", "u1", false).unwrap_err(),
            DUPLICATE
        );

        // Persistent cancel blocks automatic retry across Plan restarts, allows manual override
        persist_user_cancel(&dir, "t-can", "u2").unwrap();
        assert!(is_canceled_receipt(&dir, "t-can", "u2"));
        assert_eq!(
            ClaimGuard::acquire(&dir, &home, "t-can", "u2", false).unwrap_err(),
            USER_CANCELED
        );
        let manual = ClaimGuard::acquire(&dir, &home, "t-can", "u2", true).unwrap();
        drop(manual);
    }
}
