//! Local bridge for Antigravity's documented native Stop hook.
//! Only the callback that owns a stopped turn can request its continuation.
use super::*;
use std::{
    collections::{BTreeSet, HashSet},
    io::Read,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::Mutex,
    time::Instant,
};
use tauri::Emitter;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{ClientOptions, NamedPipeServer, ServerOptions},
    time::timeout,
};
use windows_sys::Win32::System::{
    Pipes::{GetNamedPipeClientProcessId, GetNamedPipeServerProcessId},
    Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
};

const KEY: &str = "orbit-switch-desktop";
const FLAG: &str = "--orbit-agy-stop";
const CONFIG: &str =
    "Không thể cập nhật hooks.json của Antigravity. Kiểm tra quyền ghi và cấu hình hiện có.";
const BLOCKED: &str = "Chưa đủ điều kiện để tiếp tục tác vụ Antigravity an toàn.";
const BACKUP: &str = "Không có phiên dự phòng cùng nhóm đủ hạn mức cho tác vụ này.";
const STOP_TIMEOUT: u64 = 90;
const CLAIM_DEADLINE: Duration = Duration::from_secs(36);
const MAX_CHAIN: u8 = 4;

#[derive(Clone, PartialEq, Eq)]
struct Policy {
    account: String,
    threshold: u8,
    model: String,
    welcome: bool,
}
static POLICY: Mutex<Option<Policy>> = Mutex::new(None);
static LISTENING: AtomicBool = AtomicBool::new(false);

fn policy() -> R<Policy> {
    POLICY
        .lock()
        .map_err(|_| BLOCKED)?
        .clone()
        .ok_or(BLOCKED.into())
}

pub(super) fn welcome_active_for(source: &str, target: &str) -> bool {
    policy().is_ok_and(|p| p.welcome && (p.account == source || p.account == target))
}

#[allow(dead_code)]
pub(super) fn welcome_enabled(source: &str) -> bool {
    welcome_active_for(source, source)
}

pub(super) fn sync_policy_account(next_account: &str) {
    let next = next_account.trim().to_ascii_lowercase();
    if !email_ok(&next) {
        return;
    }
    if let Ok(mut state) = POLICY.lock() {
        if let Some(p) = state.as_mut() {
            p.account = next;
        }
    }
}

fn definition(exe: &Path) -> R<Value> {
    let path = exe.to_str().ok_or(CONFIG)?;
    if !exe.is_absolute()
        || !matches!(exe.components().next(),Some(std::path::Component::Prefix(p))
        if matches!(p.kind(),std::path::Prefix::Disk(_)))
        || path.contains(['"', '%', '!', '\r', '\n', '^', '&', '|', '<', '>'])
    {
        return Err(CONFIG.into());
    }
    // The leading @ keeps cmd /c from stripping the quotes around a spaced path.
    Ok(
        json!({"Stop":[{"type":"command","command":format!("@\"{path}\" {FLAG}"),"timeout":STOP_TIMEOUT}]}),
    )
}

fn is_orbit_stop_hook_entry(existing: &Value) -> bool {
    let Some(arr) = existing["Stop"].as_array() else {
        return false;
    };
    arr.len() == 1
        && arr[0]["type"].as_str() == Some("command")
        && arr[0]["command"]
            .as_str()
            .is_some_and(|cmd| cmd.contains(FLAG) && cmd.to_ascii_lowercase().contains("orbit"))
}

fn configure_with_relink(
    home: &Path,
    exe: &Path,
    change: Option<bool>,
    relink: bool,
) -> R<(bool, bool)> {
    let parent = home.join(".gemini");
    let root = parent.join("config");
    let path = root.join("hooks.json");
    if [parent, root, path.clone()].iter().any(|p| p.is_symlink()) {
        return Err(CONFIG.into());
    }
    let raw = match fs::read(&path) {
        Ok(bytes) if bytes.len() <= 1024 * 1024 => Some(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        _ => return Err(CONFIG.into()),
    };
    let mut config: Value = match &raw {
        None => json!({}),
        Some(bytes) => serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes))
            .map_err(|_| CONFIG)?,
    };
    let hooks = config.as_object_mut().ok_or(CONFIG)?;
    let entry = definition(exe)?;
    let mut mismatch = false;
    if let Some(existing) = hooks.get(KEY) {
        // Windows keeps the same executable when a shortcut changes path casing.
        let mut canonical = existing.clone();
        if existing["Stop"][0]["command"]
            .as_str()
            .is_some_and(|command| {
                entry["Stop"][0]["command"]
                    .as_str()
                    .is_some_and(|expected| command.eq_ignore_ascii_case(expected))
            })
        {
            canonical["Stop"][0]["command"] = entry["Stop"][0]["command"].clone();
        }
        if canonical != entry {
            if is_orbit_stop_hook_entry(existing) {
                mismatch = true;
            }
            if relink && mismatch {
                // Allowed to update our own entry to the running executable.
            } else if change.is_none() && mismatch {
                return Ok((false, true));
            } else if change == Some(false) && mismatch {
                // Allow removing a mismatched Orbit hook cleanly.
            } else {
                return Err(CONFIG.into());
            }
        }
    }
    let installed = hooks.contains_key(KEY);
    let needs_write = match change {
        Some(true) => !installed || (relink && mismatch),
        Some(false) => installed,
        None => false,
    };
    if !needs_write {
        return Ok((installed && !mismatch, mismatch));
    }
    let enable = change.unwrap_or(false);
    if enable {
        hooks.insert(KEY.to_owned(), entry);
    } else {
        hooks.remove(KEY);
    }
    let mut bytes = serde_json::to_vec_pretty(&config).map_err(|_| CONFIG)?;
    bytes.push(b'\n');
    if match fs::read(&path) {
        Ok(current) => raw.as_ref() != Some(&current),
        Err(e) => raw.is_some() || e.kind() != std::io::ErrorKind::NotFound,
    } {
        return Err(CONFIG.into());
    }
    write_atomic_bytes(&path, &bytes).map_err(|_| CONFIG)?;
    Ok((enable, false))
}

#[cfg(test)]
fn configure(home: &Path, exe: &Path, change: Option<bool>) -> R<bool> {
    configure_with_relink(home, exe, change, false).map(|(enabled, _)| enabled)
}

#[tauri::command]
pub async fn agy_resume_config(
    app: tauri::AppHandle,
    change: Option<bool>,
    welcome: Option<bool>,
    relink: Option<bool>,
    account: String,
    threshold: u8,
    model: String,
) -> R<Value> {
    // Perform file I/O BEFORE updating POLICY so passive refreshes never leave a gap.
    let (enabled, hook_mismatch) = configure_with_relink(
        &folder("USERPROFILE")?,
        &env::current_exe().map_err(|_| CONFIG)?,
        change,
        relink.unwrap_or(false),
    )?;
    let dir = data_dir()?;
    let (consent, uncovered) = if !enabled && change == Some(false) {
        welcome::configure(&dir, Some(false))?;
        (false, 0)
    } else if enabled {
        let _lock = welcome.map(|_| guard()).transpose()?;
        let _ = welcome::configure(&dir, welcome)?;
        welcome::consent_status(&dir)?
    } else {
        welcome::consent_status(&dir)?
    };
    let next_policy = if enabled
        && !hook_mismatch
        && matches!(threshold, 5 | 10 | 15 | 20 | 25)
        && email_ok(&account)
        && model.len() <= 128
        && !model.chars().any(char::is_control)
    {
        if !LISTENING.load(Ordering::Acquire) {
            let server = ServerOptions::new()
                .reject_remote_clients(true)
                .first_pipe_instance(true)
                .max_instances(1)
                .create(pipe_name()?)
                .map_err(|_| CONFIG)?;
            LISTENING.store(true, Ordering::Release);
            tokio::spawn(serve(server, app.clone()));
        }
        Some(Policy {
            account,
            threshold,
            model,
            welcome: consent,
        })
    } else {
        None
    };
    let ready = next_policy.is_some();
    let mut state = POLICY.lock().map_err(|_| CONFIG)?;
    *state = next_policy;
    welcome::follow_switch(
        app,
        dir,
        state
            .as_ref()
            .filter(|p| p.welcome)
            .map(|p| p.account.clone()),
    );
    Ok(json!({
        "installed": enabled,
        "hook_mismatch": hook_mismatch,
        "welcome": consent,
        "welcome_uncovered": uncovered,
        "ready": ready
    }))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Stop {
    hook_event_name: String,
    conversation_id: String,
    termination_reason: String,
    error: String,
    execution_num: u64,
    fully_idle: bool,
    continuation_active: bool,
    artifact_directory_path: PathBuf,
    model_name: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Family {
    Gemini,
    ThirdParty,
}

fn family(text: &str) -> Option<Family> {
    let t = text.to_ascii_lowercase();
    let is_gemini = ["gemini", "neon", "carbon", "helium", "hydrogen", "gemma"]
        .iter()
        .any(|k| t.contains(k));
    let is_third = t.starts_with("3p-")
        || ["claude", "gpt", "sonnet", "opus", "haiku"]
            .iter()
            .any(|k| t.contains(k));
    match (is_gemini, is_third) {
        (true, false) => Some(Family::Gemini),
        (false, true) => Some(Family::ThirdParty),
        _ => None,
    }
}

impl Stop {
    fn message(self, home: &Path) -> Option<[u8; 38]> {
        let id = self.conversation_id;
        let err = self.error.to_ascii_lowercase();
        let chain_ok = self.execution_num < u64::from(MAX_CHAIN)
            && self.continuation_active == (self.execution_num > 0);
        if self.hook_event_name != "Stop"
            || self.termination_reason != "ERROR"
            || !chain_ok
            || !self.fully_idle
            || ![
                "individual quota reached",
                "baseline model quota reached",
                "quota limit reached",
                "model quota exceeded",
                "quota exhausted",
                "quota has been exhausted",
                "quota exceeded for this model",
                "exhausted your quota",
                "model quota limit exceeded",
                "exhausted the quota for this model",
                "you have reached your quota",
                "quota has been reached",
                "out of quota",
                "usage limit reached",
                "usage limit exceeded",
                "resource_exhausted",
            ]
            .iter()
            .any(|pattern| err.contains(pattern))
            || [
                "rate limit",
                "per minute",
                "per second",
                "rpm",
                "tpm",
                "user canceled",
                "user cancelled",
                "capacity",
                "overloaded",
            ]
            .iter()
            .any(|pattern| err.contains(pattern))
            || uuid::Uuid::parse_str(&id).ok()?.to_string() != id
        {
            return None;
        }
        let expected = Path::new(".gemini")
            .join("antigravity")
            .join("brain")
            .join(&id);
        let rel_expected = Path::new("~").join(&expected);
        if !desktop::same_windows_file(&self.artifact_directory_path, &home.join(&expected))
            && self.artifact_directory_path != rel_expected
        {
            return None;
        }
        let mut msg = [0; 38];
        msg[..36].copy_from_slice(id.as_bytes());
        msg[36] = match family(&self.model_name)? {
            Family::Gemini => 1,
            Family::ThirdParty => 2,
        };
        msg[37] = self.execution_num as u8;
        Some(msg)
    }
}

fn pipe_name() -> R<String> {
    let id = store::hash(&(
        folder("USERPROFILE")?
            .to_string_lossy()
            .to_ascii_lowercase(),
        env::current_exe()
            .map_err(|_| BLOCKED)?
            .to_string_lossy()
            .to_ascii_lowercase(),
    ));
    Ok(format!(r"\\.\pipe\OrbitSwitch-Stop-{id}"))
}

fn peer(handle: std::os::windows::io::RawHandle, server: bool) -> Option<u32> {
    let mut pid = 0;
    // SAFETY: the connected endpoint is borrowed from its live owner, and pid
    // points to a writable DWORD. The queried process handle is closed by RAII.
    unsafe {
        let ok = if server {
            GetNamedPipeClientProcessId(handle, &mut pid)
        } else {
            GetNamedPipeServerProcessId(handle, &mut pid)
        };
        if ok == 0
            || pid == 0
            || desktop::process_session_id(pid)? != desktop::process_session_id(std::process::id())?
        {
            return None;
        }
        let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if raw.is_null() {
            return None;
        }
        let owned = OwnedHandle::from_raw_handle(raw);
        let file = desktop::query_image_path(owned.as_raw_handle())?;
        file.as_os_str()
            .eq_ignore_ascii_case(env::current_exe().ok()?.as_os_str())
            .then_some(pid)
    }
}

async fn request(msg: [u8; 38]) -> Option<()> {
    let mut client = ClientOptions::new().open(pipe_name().ok()?).ok()?;
    peer(client.as_raw_handle(), false)?;
    client.write_all(&msg).await.ok()?;
    let result = client.read_u8().await.ok()?;
    client.write_u8(result).await.ok()?;
    (result == 1).then_some(())
}

fn decision(confirmed: bool) -> Value {
    if confirmed {
        json!({"decision":"continue","reason":"Continue the interrupted task in this conversation. Check the current state first and do not repeat completed actions."})
    } else {
        json!({})
    }
}

fn relay() -> Option<()> {
    let mut data = Vec::new();
    std::io::stdin()
        .lock()
        .take(65537)
        .read_to_end(&mut data)
        .ok()?;
    if data.len() > 65536 {
        return None;
    }
    let event: Stop = serde_json::from_slice(&data).ok()?;
    let msg = event.message(&folder("USERPROFILE").ok()?)?;
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    rt.block_on(async {
        timeout(Duration::from_secs(STOP_TIMEOUT - 5), request(msg))
            .await
            .ok()?
    })
}

pub fn report() {
    let answer = decision(relay().is_some());
    let _ = writeln!(std::io::stdout().lock(), "{answer}");
}

async fn serve(mut server: NamedPipeServer, app: tauri::AppHandle) {
    while server.connect().await.is_ok() {
        let mut msg = [0u8; 38];
        let pid = peer(server.as_raw_handle(), true);
        if let Some(pid) = pid {
            if matches!(
                timeout(Duration::from_secs(2), server.read_exact(&mut msg)).await,
                Ok(Ok(_))
            ) {
                let outcome = handle(pid, msg).await;
                let delivered = timeout(Duration::from_secs(2), async {
                    server.write_u8(u8::from(outcome.is_ok())).await?;
                    server.read_u8().await
                })
                .await;
                let state = match outcome {
                    Ok(()) if matches!(delivered, Ok(Ok(1))) => "requested",
                    Err(ref e) if e == BACKUP => "backup",
                    Err(ref e) if e == BLOCKED => "blocked",
                    Err(ref e) if e == welcome::REVIEW => "welcome",
                    Err(ref e) if e == accounts::AGY_TASKS_BUSY => "busy",
                    _ => "check",
                };
                let _ = app.emit("agy-stop-result", state);
            }
        }
        if server.disconnect().is_err() {
            break;
        }
    }
    LISTENING.store(false, Ordering::Release);
    let _ = app.emit("agy-stop-result", "offline");
}

async fn handle(pid: u32, msg: [u8; 38]) -> R<()> {
    let id = std::str::from_utf8(&msg[..36])
        .map_err(|_| BLOCKED)?
        .to_owned();
    if uuid::Uuid::parse_str(&id).map_err(|_| BLOCKED)?.to_string() != id {
        return Err(BLOCKED.into());
    }
    let kind = match msg[36] {
        1 => Family::Gemini,
        2 => Family::ThirdParty,
        _ => return Err(BLOCKED.into()),
    };
    let execution_num = msg[37];
    if execution_num >= MAX_CHAIN {
        return Err(BLOCKED.into());
    }
    let policy = policy()?;
    if !policy.model.is_empty() && family(&policy.model) != Some(kind) {
        return Err(BLOCKED.into());
    }
    let began = Instant::now();
    let home = folder("USERPROFILE")?;
    let owner = desktop::agy_stop_owner(pid).await?;
    let turn = accounts::agy_task_check(&home, Some(&id))?.ok_or(BLOCKED)?;
    // The periodic idle check can hold APP_CHANGE just as the task stops.
    // Wait briefly, then revalidate the original turn before any switch.
    let _lock = timeout(Duration::from_secs(3), updates::APP_CHANGE.lock())
        .await
        .map_err(|_| BLOCKED)?;
    let expected = policy.account.clone();
    let attempt = Attempt {
        policy,
        kind,
        execution_num,
        pid,
        id,
        owner,
        turn,
        began,
    };
    accounts_action(
        "stop".into(),
        String::new(),
        String::new(),
        None,
        Some(expected),
        Some(AgySwitch::AutomaticHot),
        SwitchCheck::Stop(Box::new(attempt)),
    )
    .await?;
    Ok(())
}

pub(super) struct Attempt {
    policy: Policy,
    kind: Family,
    execution_num: u8,
    pid: u32,
    id: String,
    owner: desktop::AgyHotReload,
    turn: String,
    began: Instant,
}

#[derive(PartialEq, Debug)]
struct Quota {
    keys: BTreeSet<(String, String, String)>,
    remaining: f64,
    reset: u64,
}

fn quota(rows: &[Value], kind: Family, model: &str, now: u64) -> Option<Quota> {
    let mut q = Quota {
        keys: BTreeSet::new(),
        remaining: 1.,
        reset: u64::MAX,
    };
    for row in rows {
        let group = row["group"].as_str()?;
        if (!model.is_empty() && group != model) || family(group) != Some(kind) {
            continue;
        }
        let key = row["id"].as_str().or_else(|| row["name"].as_str())?;
        let window = row["window"].as_str().unwrap_or("");
        if key.is_empty()
            || !q
                .keys
                .insert((group.to_owned(), key.to_owned(), window.to_owned()))
        {
            return None;
        }
        let n = row["fraction"].as_f64()?;
        if !(0.0..=1.0).contains(&n) {
            return None;
        }
        if !row["time"].is_null() || n != 1. {
            let reset = router::oauth_pool::parse_rfc3339_unix_secs(row["time"].as_str()?)?;
            if reset <= now {
                return None;
            }
            q.reset = q.reset.min(reset);
        }
        q.remaining = q.remaining.min(n);
    }
    (!q.keys.is_empty()).then_some(q)
}

fn can_resume(source: &Quota, candidate: &Quota) -> bool {
    // Allow up to 5% quota cache lag when Desktop already confirmed a hard quota Stop error.
    // Never pick an account that has less/equal remaining quota or < 1% left.
    source.remaining <= 0.05
        && candidate.remaining > source.remaining
        && candidate.remaining >= 0.01
        && source.keys.is_subset(&candidate.keys)
}

fn pick<'a>(source: &Quota, choices: impl Iterator<Item = (&'a Card, Quota)>) -> Option<&'a Card> {
    let rank = |c: &Card| match c.plan.as_str() {
        "ultra" => 4,
        "pro" | "pro_trial" | "paid" => 3,
        "plus" => 2,
        "free" => 1,
        _ => 0,
    };
    choices
        .filter(|(_, q)| can_resume(source, q))
        .max_by(|(a, x), (b, y)| {
            x.remaining
                .total_cmp(&y.remaining)
                .then_with(|| rank(a).cmp(&rank(b)))
                .then_with(|| y.reset.cmp(&x.reset))
                .then_with(|| a.at.cmp(&b.at))
        })
        .map(|(c, _)| c)
}

#[derive(Serialize, Deserialize, Default)]
struct StopReceipts {
    #[serde(default)]
    attempts: Vec<String>,
    #[serde(default)]
    chains: BTreeMap<String, Vec<String>>,
}

fn load_receipts(dir: &Path) -> R<StopReceipts> {
    let file = dir.join("agy-stop-receipts.dat");
    if let Ok(Some(receipts)) = load::<StopReceipts>(&file) {
        return Ok(receipts);
    }
    if let Some(legacy) = load::<Vec<String>>(&file)? {
        return Ok(StopReceipts {
            attempts: legacy,
            chains: BTreeMap::new(),
        });
    }
    Ok(StopReceipts::default())
}

fn tried_accounts(dir: &Path, turn: &str) -> HashSet<String> {
    load_receipts(dir)
        .ok()
        .and_then(|r| r.chains.get(turn).cloned())
        .unwrap_or_default()
        .into_iter()
        .map(|e| e.to_ascii_lowercase())
        .collect()
}

fn record_attempt(dir: &Path, turn: &str, execution_num: u8, source: &str, target: &str) -> R<()> {
    // Called only under google.lock. Keep bounded, encrypted attempt hashes and per-turn chains.
    let file = dir.join("agy-stop-receipts.dat");
    let mut receipts = load_receipts(dir)?;
    let key = store::hash(&(turn, execution_num));
    if receipts
        .attempts
        .iter()
        .any(|t| t == &key || t == turn && execution_num == 0)
    {
        return Err(BLOCKED.into());
    }
    receipts.attempts.insert(0, key);
    receipts.attempts.truncate(256);
    let chain = receipts.chains.entry(turn.to_owned()).or_default();
    for acct in [source, target] {
        let lower = acct.trim().to_ascii_lowercase();
        if !lower.is_empty() && !chain.iter().any(|e| e == &lower) {
            chain.push(lower);
        }
    }
    while receipts.chains.len() > 64 {
        if let Some(first) = receipts.chains.keys().next().cloned() {
            receipts.chains.remove(&first);
        }
    }
    save(&file, &receipts)
}

#[cfg(test)]
fn record_once(dir: &Path, turn: &str) -> R<()> {
    record_attempt(dir, turn, 0, "", "")
}

impl Attempt {
    async fn validate(&self, home: &Path) -> R<()> {
        if self.policy != policy()?
            || desktop::login_in_progress()
            || !configure_with_relink(home, &env::current_exe().map_err(|_| CONFIG)?, None, false)?
                .0
            || desktop::agy_stop_owner(self.pid).await? != self.owner
            || accounts::agy_task_check(home, Some(&self.id))?.as_ref() != Some(&self.turn)
        {
            return Err(BLOCKED.into());
        }
        Ok(())
    }

    pub(super) async fn choose(
        &self,
        book: &mut Book,
        active: &str,
        dir: &Path,
        home: &Path,
    ) -> R<String> {
        let mut identities = HashSet::new();
        let now_s = unix_secs();
        if self.policy.account != active
            || book
                .list
                .iter()
                .any(|c| !identities.insert(c.email.trim().to_ascii_lowercase()))
            || switch_cooling_down(&book.history, now_s, true)
            || env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1")
        {
            return Err(BLOCKED.into());
        }
        let vault = read_agy_vault(dir)?;
        switch_target(&vault, active)?;
        let exe = cli()?;
        refresh_usage(&mut book.list, &exe, home, active).await?;
        let source = book
            .list
            .iter()
            .find(|c| c.email == active)
            .ok_or(BLOCKED)?;
        let q = quota(&source.rows, self.kind, &self.policy.model, unix_secs()).ok_or(BLOCKED)?;
        if q.remaining > 0.05 {
            return Err(BLOCKED.into());
        }
        let group = source.group.clone();
        let tried = tried_accounts(dir, &self.turn);
        let targets: Vec<_> = book
            .list
            .iter()
            .filter(|c| {
                let lower = c.email.trim().to_ascii_lowercase();
                c.email != active && c.group == group && !tried.contains(&lower)
            })
            .filter_map(|c| Some((c.email.clone(), switch_target(&vault, &c.email).ok()?)))
            .collect();
        let mut fresh = HashSet::new();
        for chunk in targets.chunks(2) {
            let Some(left) = CLAIM_DEADLINE.checked_sub(self.began.elapsed()) else {
                return Err(BLOCKED.into());
            };
            let jobs = chunk
                .iter()
                .map(|(email, snap)| refresh_inactive_card(&exe, dir, email, snap));
            let results = timeout(left, futures_util::future::join_all(jobs))
                .await
                .map_err(|_| BLOCKED)?;
            for ((email, _), result) in chunk.iter().zip(results) {
                if let Ok(rows) = result {
                    update_quota(&mut book.list, email, email, rows, None)?;
                    fresh.insert(email.as_str());
                }
            }
        }
        let now = unix_secs();
        let options = book
            .list
            .iter()
            .filter(|c| fresh.contains(c.email.as_str()))
            .filter_map(|c| Some((c, quota(&c.rows, self.kind, &self.policy.model, now)?)));
        let target = pick(&q, options).ok_or(BACKUP)?.email.clone();
        if status(&exe).await? != active || q.reset <= unix_secs() {
            return Err(BLOCKED.into());
        }
        Ok(target)
    }

    pub(super) async fn claim(&self, home: &Path, dir: &Path, target: &str) -> R<()> {
        self.validate(home).await?;
        if self.began.elapsed() > CLAIM_DEADLINE {
            return Err(BLOCKED.into());
        }
        record_attempt(
            dir,
            &self.turn,
            self.execution_num,
            &self.policy.account,
            target,
        )
    }

    pub(super) async fn confirm(
        &self,
        home: &Path,
        dir: &Path,
        book: &Book,
        target: &str,
    ) -> R<usize> {
        let read = |email: &str| {
            let card = book.list.iter().find(|c| c.email == email)?;
            quota(&card.rows, self.kind, &self.policy.model, unix_secs())
        };
        let source = read(&self.policy.account).ok_or(BACKUP)?;
        let q = read(target).ok_or(BACKUP)?;
        if !can_resume(&source, &q) || self.began.elapsed() > Duration::from_secs(STOP_TIMEOUT - 24)
        {
            return Err(BLOCKED.into());
        }
        self.validate(home).await?;
        let remaining = Duration::from_secs(STOP_TIMEOUT - 10).saturating_sub(self.began.elapsed());
        let dismissed = welcome::after_switch(
            dir,
            &self.owner,
            &self.policy.account,
            target,
            Some((&self.id, remaining)),
        )
        .await?;
        if timeout(Duration::from_secs(4), status(&cli()?))
            .await
            .map_err(|_| BLOCKED)??
            != target
            || q.reset <= unix_secs()
            || self.began.elapsed() > Duration::from_secs(STOP_TIMEOUT - 8)
        {
            return Err(BLOCKED.into());
        }
        self.validate(home).await?;
        Ok(dismissed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "79b7e02f-7f9a-4abc-8248-5ce31c263f2a";
    const HOME: &str = r"C:\Isolated Profile";
    fn event() -> Value {
        json!({"hookEventName":"Stop","terminationReason":"ERROR",
            "executionNum":0,"error":"Individual quota reached. Resets in 1h.",
            "fullyIdle":true,"continuationActive":false,
            "conversationId":ID,"modelName":"Orchestrator Gemini Neon Extra High",
            "artifactDirectoryPath":format!("{HOME}/.gemini/antigravity/brain/{ID}")})
    }

    fn parse(v: Value) -> Option<[u8; 38]> {
        serde_json::from_value::<Stop>(v)
            .ok()?
            .message(Path::new(HOME))
    }

    #[test]
    fn stop_only_carries_local_id_and_model_family() {
        let msg = parse(event()).unwrap();
        assert_eq!(&msg[..36], ID.as_bytes());
        assert_eq!(msg[36], 1);
        assert_eq!(msg[37], 0);
        let mut third = event();
        third["modelName"] = json!("claude-4");
        third["artifactDirectoryPath"] = json!(format!("~/.gemini/antigravity/brain/{ID}"));
        assert_eq!(parse(third).unwrap()[36], 2);
        // Model alias & continuation chaining up to MAX_CHAIN - 1
        let mut chained = event();
        chained["modelName"] = json!("Orchestrator (Neon)");
        chained["error"] = json!("You have reached your quota for this window.");
        chained["executionNum"] = json!(1);
        chained["continuationActive"] = json!(true);
        chained["artifactDirectoryPath"] = json!(format!(
            "c:/isolated profile/.gemini/antigravity/brain/{ID}"
        ));
        let cmsg = parse(chained).unwrap();
        assert_eq!(cmsg[36], 1);
        assert_eq!(cmsg[37], 1);
        let mut sonnet = event();
        sonnet["modelName"] = json!("Sonnet 4");
        sonnet["executionNum"] = json!(3);
        sonnet["continuationActive"] = json!(true);
        assert_eq!(parse(sonnet).unwrap()[36], 2);
        // Mismatched executionNum/continuationActive and MAX_CHAIN overflow are rejected
        for (exec_n, cont) in [(0, true), (1, false), (4, true)] {
            let mut ev = event();
            ev["executionNum"] = json!(exec_n);
            ev["continuationActive"] = json!(cont);
            assert!(parse(ev).is_none());
        }
        for (k, v) in [
            ("hookEventName", json!("PreInvocation")),
            ("terminationReason", json!("USER_CANCELED")),
            ("terminationReason", json!("NO_TOOL_CALL")),
            ("terminationReason", json!("MAX_TOKEN_BUDGET_EXCEEDED")),
            ("executionNum", json!(1)),
            ("fullyIdle", json!(false)),
            ("continuationActive", json!(true)),
            ("fullyIdle", Value::Null),
            ("conversationId", json!("../unsafe")),
            ("modelName", json!("unknown")),
            ("error", json!("429 rate limit exceeded")),
            ("error", json!("quota exhausted per minute")),
            ("error", json!("API timeout")),
            ("error", json!("Subscription expired")),
            ("error", json!("Model overloaded, try again")),
            (
                "artifactDirectoryPath",
                json!(format!("{HOME}/.gemini/antigravity-cli/brain/{ID}")),
            ),
            (
                "artifactDirectoryPath",
                json!(format!("{HOME}/.gemini/antigravity/brain/other")),
            ),
        ] {
            let mut ev = event();
            ev[k] = v;
            assert!(parse(ev).is_none(), "accepted {k}");
        }
        assert_eq!(decision(false), json!({}));
        assert_eq!(decision(true)["decision"], "continue");
    }

    #[test]
    fn configure_relink_updates_moved_orbit_hook_only_when_requested() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let old_exe = Path::new(r"C:\Downloads\Orbit.exe");
        let new_exe = Path::new(r"D:\Apps\Orbit.exe");
        assert!(configure(home, old_exe, Some(true)).unwrap());
        // Passive read reports mismatch cleanly without overwriting or erroring.
        assert_eq!(
            configure_with_relink(home, new_exe, None, false).unwrap(),
            (false, true)
        );
        // Explicit enable without relink refuses to overwrite.
        assert!(configure_with_relink(home, new_exe, Some(true), false).is_err());
        // Explicit relink updates to new executable path.
        assert_eq!(
            configure_with_relink(home, new_exe, Some(true), true).unwrap(),
            (true, false)
        );
        assert_eq!(
            configure_with_relink(home, new_exe, None, false).unwrap(),
            (true, false)
        );
        // Non-Orbit entry with the same key is never overwritten even with relink=true.
        let path = home.join(".gemini/config/hooks.json");
        fs::write(
            &path,
            json!({KEY:{"Stop":[{"type":"command","command":"other.exe"}]}}).to_string(),
        )
        .unwrap();
        assert!(configure_with_relink(home, new_exe, Some(true), true).is_err());
    }

    #[test]
    fn stop_receipts_chain_prevents_ping_pong_and_loads_legacy() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        // Legacy Vec<String> receipt remains readable and blocks duplicate execution_num=0.
        save(
            &dir.join("agy-stop-receipts.dat"),
            &vec!["legacy-turn".to_owned()],
        )
        .unwrap();
        assert!(record_attempt(dir, "legacy-turn", 0, "a@example.com", "b@example.com").is_err());
        // Fresh multi-account chain A -> B -> C records tried accounts and blocks duplicates.
        record_attempt(dir, "turn-1", 0, "a@example.com", "b@example.com").unwrap();
        assert!(record_attempt(dir, "turn-1", 0, "a@example.com", "c@example.com").is_err());
        let tried = tried_accounts(dir, "turn-1");
        assert!(tried.contains("a@example.com") && tried.contains("b@example.com"));
        assert!(!tried.contains("c@example.com"));
        record_attempt(dir, "turn-1", 1, "b@example.com", "c@example.com").unwrap();
        assert!(tried_accounts(dir, "turn-1").contains("c@example.com"));
    }

    #[test]
    fn existing_hooks_survive_opt_in_and_removal() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let root = home.join(".gemini/config");
        let path = root.join("hooks.json");
        let exe = Path::new(r"C:\Orbit Switch\Orbit.exe");
        assert!(!configure(home, exe, None).unwrap());
        assert!(!path.exists());
        fs::create_dir_all(root).unwrap();
        let original = json!({"keep":{"Stop":[{"type":"command","command":"existing.exe"}]}});
        fs::write(&path, original.to_string()).unwrap();
        assert!(configure(home, exe, Some(true)).unwrap());
        assert!(configure(home, exe, None).unwrap());
        assert!(configure(home, Path::new(r"c:\Orbit Switch\orbit.exe"), None).unwrap());
        let first = fs::read(&path).unwrap();
        assert!(configure(home, exe, Some(true)).unwrap());
        assert_eq!(first, fs::read(&path).unwrap());
        let obj: Value = serde_json::from_slice(&first).unwrap();
        assert_eq!(obj[KEY], definition(exe).unwrap());
        assert_eq!(obj["keep"], original["keep"]);
        assert!(configure(home, Path::new(r"C:\Elsewhere\Orbit.exe"), Some(true)).is_err());
        assert!(!configure(home, exe, Some(false)).unwrap());
        assert_eq!(
            serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap(),
            original
        );
        for raw in ["[", "[]", r#"{"orbit-switch-desktop":{"Stop":[]}}"#] {
            fs::write(&path, raw).unwrap();
            assert!(configure(home, exe, Some(true)).is_err());
            assert_eq!(fs::read_to_string(&path).unwrap(), raw);
        }
        assert!(definition(Path::new(r"C:\%bad%\Orbit.exe")).is_err());
        assert!(definition(Path::new(r"relative\Orbit.exe")).is_err());
    }

    #[test]
    fn callback_turn_is_stable_and_exclusive() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let folder = home.join(".gemini/antigravity");
        fs::create_dir_all(&folder).unwrap();
        let db = rusqlite::Connection::open(folder.join("conversation_summaries.db")).unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL;
        CREATE TABLE conversation_summaries(
            conversation_id TEXT PRIMARY KEY, status TEXT DEFAULT 'CASCADE_RUN_STATUS_RUNNING',
            not_fully_idle INTEGER DEFAULT 1,killed INTEGER DEFAULT 0,has_waiting_steps INTEGER DEFAULT 0,
            parent_conversation_id TEXT DEFAULT '',app_data_dir TEXT DEFAULT 'antigravity',nesting_depth INTEGER DEFAULT 0,
            last_user_input_time TEXT DEFAULT '2026-01-01T00:00:00Z',last_user_input_step_index INTEGER DEFAULT 42
        );").unwrap();
        let current = || accounts::agy_task_check(home, Some(ID));
        assert!(current().is_err());
        db.execute(
            "INSERT INTO conversation_summaries(conversation_id) VALUES(?1)",
            [ID],
        )
        .unwrap();
        let key = current().unwrap().unwrap();
        assert!(accounts::require_agy_idle_tasks(home).is_err());
        record_once(home, &key).unwrap();
        assert!(record_once(home, &key).is_err());
        db.execute("INSERT INTO conversation_summaries(conversation_id,parent_conversation_id) VALUES('child',?1)",[ID]).unwrap();
        assert!(current().is_err());
        db.execute_batch(
            "UPDATE conversation_summaries SET killed=1 WHERE conversation_id='child';
          UPDATE conversation_summaries SET status='CASCADE_RUN_STATUS_IDLE',not_fully_idle=0;",
        )
        .unwrap();
        assert_eq!(key, current().unwrap().unwrap());
        db.execute("UPDATE conversation_summaries SET has_waiting_steps=1", [])
            .unwrap();
        assert!(current().is_err());
        db.execute(
            "UPDATE conversation_summaries SET has_waiting_steps=0,last_user_input_step_index=51",
            [],
        )
        .unwrap();
        let next = current().unwrap().unwrap();
        assert_ne!(key, next);
        record_once(home, &next).unwrap();
        db.execute(
            "UPDATE conversation_summaries SET parent_conversation_id='parent'",
            [],
        )
        .unwrap();
        assert!(current().is_err());
    }

    fn windows(n: f64) -> Vec<Value> {
        vec![
            json!({"id":"5h","fraction":n,"group":"Gemini Models","time":"2026-02-02T12:00:00Z"}),
            json!({"id":"weekly","fraction":0.83,"group":"Gemini Models","time":"2026-02-03T12:00:00Z"}),
            json!({"id":"3p","fraction":1.0,"group":"Claude and GPT models","time":null}),
        ]
    }
    #[test]
    fn confirmation_needs_same_windows_and_exhaustion_in_the_failed_family() {
        let now = router::oauth_pool::parse_rfc3339_unix_secs("2026-02-01T00:00:00Z").unwrap();
        let read = |n| quota(&windows(n), Family::Gemini, "", now).unwrap();
        let a = Card {
            email: "a@example.com".into(),
            ..Default::default()
        };
        let b = Card {
            email: "b@example.com".into(),
            ..Default::default()
        };
        assert_eq!(
            pick(&read(0.), [(&a, read(0.4)), (&b, read(0.8))].into_iter())
                .unwrap()
                .email,
            b.email
        );
        // 1% cache lag is tolerated on confirmed Stop error; 10% is rejected.
        assert_eq!(
            pick(&read(0.01), [(&a, read(0.8))].into_iter())
                .unwrap()
                .email,
            a.email
        );
        assert!(pick(&read(0.10), [(&a, read(0.8))].into_iter()).is_none());
        assert!(pick(&read(0.), [(&b, read(0.))].into_iter()).is_none());
        let mut incomplete = read(0.9);
        incomplete.keys.pop_first();
        assert!(pick(&read(0.), [(&a, incomplete)].into_iter()).is_none());
        assert_eq!(
            quota(&windows(0.), Family::ThirdParty, "", now)
                .unwrap()
                .remaining,
            1.
        );
        assert!(quota(&windows(0.), Family::Gemini, "Claude and GPT models", now).is_none());
        assert!(quota(&windows(0.), Family::Gemini, "", now + 86400 * 3).is_none());
        let mut dup = windows(0.);
        dup.push(dup[0].clone());
        assert!(quota(&dup, Family::Gemini, "", now).is_none());
    }

    #[test]
    fn recovery_can_use_last_two_percent_only_on_a_confirmed_stop() {
        let now = router::oauth_pool::parse_rfc3339_unix_secs("2026-02-01T00:00:00Z").unwrap();
        let read = |n| quota(&windows(n), Family::Gemini, "", now).unwrap();
        let low = Card {
            email: "low@example.com".into(),
            ..Default::default()
        };
        let other = Card {
            email: "other@example.com".into(),
            ..Default::default()
        };
        for (remaining, expected) in [(0., &low), (0.01, &low), (0.07, &other)] {
            let best = pick(
                &read(0.),
                [(&low, read(0.02)), (&other, read(remaining))].into_iter(),
            )
            .unwrap();
            assert_eq!(best.email, expected.email);
        }
        let mut weekly = windows(0.02);
        weekly[1]["fraction"] = json!(0.);
        assert!(!can_resume(
            &read(0.),
            &quota(&weekly, Family::Gemini, "", now).unwrap()
        ));
        assert!(can_resume(&read(0.01), &read(0.02)));
        assert!(!can_resume(&read(0.02), &read(0.02)));
        assert!(!can_resume(&read(0.06), &read(0.8)));
    }

    #[tokio::test]
    async fn local_callback_transport_handles_repeated_accept_and_decline() {
        let msg = parse(event()).unwrap();
        let mut server = ServerOptions::new()
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .create(pipe_name().unwrap())
            .unwrap();
        for answer in [0, 1, 0] {
            let client = tokio::spawn(request(msg));
            timeout(Duration::from_secs(3), server.connect())
                .await
                .unwrap()
                .unwrap();
            let pid = peer(server.as_raw_handle(), true).unwrap();
            assert_eq!(pid, std::process::id());
            let mut buf = [0; 38];
            server.read_exact(&mut buf).await.unwrap();
            assert_eq!(buf, msg);
            server.write_u8(answer).await.unwrap();
            assert_eq!(server.read_u8().await.unwrap(), answer);
            assert_eq!(client.await.unwrap().is_some(), answer == 1);
            server.disconnect().unwrap();
        }
    }
}
