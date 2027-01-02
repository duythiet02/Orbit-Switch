use super::*;
use std::time::Duration;
use std::{
    collections::HashSet,
    ffi::c_void,
    os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Mutex,
    },
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub static ENGLISH: AtomicBool = AtomicBool::new(true);
static OWNED_PROBES: Mutex<Option<HashSet<u32>>> = Mutex::new(None);
static LOGIN_GEN: AtomicU64 = AtomicU64::new(0);
static LOGIN_ACTIVE: AtomicBool = AtomicBool::new(false);
static LOGIN_CANCELLED_GEN: AtomicU64 = AtomicU64::new(0);
static LOGIN_CANCEL: tokio::sync::Notify = tokio::sync::Notify::const_new();

pub struct LoginScope(u64);
impl LoginScope {
    pub fn gen(&self) -> u64 {
        self.0
    }
}
impl Drop for LoginScope {
    fn drop(&mut self) {
        if LOGIN_GEN.load(Ordering::Acquire) == self.0 {
            LOGIN_ACTIVE.store(false, Ordering::Release);
        }
    }
}
pub fn begin_login() -> LoginScope {
    let gen = LOGIN_GEN.fetch_add(1, Ordering::AcqRel) + 1;
    LOGIN_ACTIVE.store(true, Ordering::Release);
    LoginScope(gen)
}
pub fn login_in_progress() -> bool {
    LOGIN_ACTIVE.load(Ordering::Acquire)
}
pub fn cancel_login_signal() {
    if LOGIN_ACTIVE.load(Ordering::Acquire) {
        let gen = LOGIN_GEN.load(Ordering::Acquire);
        LOGIN_CANCELLED_GEN.store(gen, Ordering::Release);
        LOGIN_CANCEL.notify_waiters();
    }
}
pub async fn wait_login_cancelled(gen: u64) {
    loop {
        if LOGIN_CANCELLED_GEN.load(Ordering::Acquire) >= gen {
            return;
        }
        let notified = LOGIN_CANCEL.notified();
        if LOGIN_CANCELLED_GEN.load(Ordering::Acquire) >= gen {
            return;
        }
        notified.await;
    }
}

pub struct KillJob(#[allow(dead_code)] OwnedHandle);
impl KillJob {
    pub fn attach_pid(pid: u32) -> Option<Self> {
        use windows_sys::Win32::{
            Foundation::CloseHandle,
            System::{
                JobObjects::{
                    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
                    SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
                    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                },
                Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE},
            },
        };
        // SAFETY: job and process handles are valid for the duration of their respective calls.
        unsafe {
            let raw_job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if raw_job.is_null() {
                return None;
            }
            let job = OwnedHandle::from_raw_handle(raw_job);
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            if SetInformationJobObject(
                job.as_raw_handle(),
                JobObjectExtendedLimitInformation,
                (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            ) == 0
            {
                return None;
            }
            let proc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if proc.is_null() {
                return None;
            }
            let assigned = AssignProcessToJobObject(job.as_raw_handle(), proc);
            CloseHandle(proc);
            if assigned == 0 {
                return None;
            }
            Some(Self(job))
        }
    }
}

#[repr(C)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    buffer: *mut u16,
}

#[link(name = "ntdll")]
extern "system" {
    fn NtQueryInformationProcess(
        process_handle: *mut c_void,
        process_information_class: u32,
        process_information: *mut c_void,
        process_information_length: u32,
        return_length: *mut u32,
    ) -> i32;
}

#[link(name = "kernel32")]
extern "system" {
    fn ProcessIdToSessionId(dw_process_id: u32, p_session_id: *mut u32) -> i32;
    fn GetModuleHandleW(lp_module_name: *const u16) -> *mut c_void;
    fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
}

pub(crate) fn query_command_line(handle: *mut c_void) -> Option<String> {
    const PROCESS_COMMAND_LINE_INFORMATION: u32 = 60;
    const STATUS_INFO_LENGTH_MISMATCH: i32 = 0xC000_0004u32 as i32;
    const STATUS_BUFFER_TOO_SMALL: i32 = 0xC000_0023u32 as i32;
    let mut size = 4096usize;
    for _ in 0..3 {
        let mut buf = vec![0u64; size.div_ceil(8)];
        let byte_len = buf.len() * 8;
        let mut ret_len = 0u32;
        // SAFETY: buf is 8-byte aligned and lives for the entire call.
        let status = unsafe {
            NtQueryInformationProcess(
                handle,
                PROCESS_COMMAND_LINE_INFORMATION,
                buf.as_mut_ptr().cast(),
                byte_len as u32,
                &mut ret_len,
            )
        };
        if status == STATUS_INFO_LENGTH_MISMATCH || status == STATUS_BUFFER_TOO_SMALL {
            let needed = ret_len as usize;
            if needed == 0 || needed > 65536 {
                return None;
            }
            size = needed.max(size.saturating_mul(2)).min(65536);
            continue;
        }
        if status < 0 || byte_len < std::mem::size_of::<UnicodeString>() {
            return None;
        }
        // SAFETY: status >= 0 guarantees buf begins with a valid UNICODE_STRING pointing inside buf.
        unsafe {
            let us = &*(buf.as_ptr().cast::<UnicodeString>());
            if us.buffer.is_null() || us.length == 0 || us.length % 2 != 0 {
                return Some(String::new());
            }
            let base = buf.as_ptr().cast::<u8>() as usize;
            let ptr = us.buffer as usize;
            let len_bytes = us.length as usize;
            if ptr < base || ptr.saturating_add(len_bytes) > base.saturating_add(byte_len) {
                return None;
            }
            let slice = std::slice::from_raw_parts(us.buffer, len_bytes / 2);
            return Some(String::from_utf16_lossy(slice));
        }
    }
    None
}

pub(crate) fn query_image_path(handle: *mut c_void) -> Option<PathBuf> {
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER},
        System::Threading::QueryFullProcessImageNameW,
    };
    let mut cap = 512usize;
    while cap <= 32768 {
        let mut buf = vec![0u16; cap];
        let mut len = buf.len() as u32;
        // SAFETY: buf owns len UTF-16 code units.
        let ok = unsafe { QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut len) };
        if ok != 0 {
            return Some(PathBuf::from(String::from_utf16_lossy(
                &buf[..len as usize],
            )));
        }
        if unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER {
            cap *= 2;
        } else {
            return None;
        }
    }
    None
}

pub(crate) fn query_creation_time(handle: *mut c_void) -> Option<u64> {
    use windows_sys::Win32::{Foundation::FILETIME, System::Threading::GetProcessTimes};
    let mut create: FILETIME = unsafe { std::mem::zeroed() };
    let mut exit: FILETIME = unsafe { std::mem::zeroed() };
    let mut kernel: FILETIME = unsafe { std::mem::zeroed() };
    let mut user: FILETIME = unsafe { std::mem::zeroed() };
    // SAFETY: all out parameters point to valid FILETIME structs.
    let ok = unsafe { GetProcessTimes(handle, &mut create, &mut exit, &mut kernel, &mut user) };
    if ok == 0 {
        return None;
    }
    Some(((create.dwHighDateTime as u64) << 32) | (create.dwLowDateTime as u64))
}

pub(crate) fn filetime_to_unix_ms(ft: u64) -> u64 {
    ft.saturating_sub(116_444_736_000_000_000) / 10_000
}

pub(crate) fn process_session_id(pid: u32) -> Option<u32> {
    let mut sid = 0u32;
    if unsafe { ProcessIdToSessionId(pid, &mut sid) } != 0 {
        Some(sid)
    } else {
        None
    }
}

pub(crate) const CODEX_PACKAGE_FAMILY: &str = "OpenAI.Codex_2p2nqsd0c76g0";

pub(crate) fn query_package_family_name(handle: *mut c_void) -> Option<String> {
    type FnGetPackageFamilyName = unsafe extern "system" fn(*mut c_void, *mut u32, *mut u16) -> u32;
    // SAFETY: GetPackageFamilyName lives in kernel32.dll on Windows 8+.
    unsafe {
        let module = GetModuleHandleW(windows_sys::w!("kernel32.dll"));
        if module.is_null() {
            return None;
        }
        let proc = GetProcAddress(module, c"GetPackageFamilyName".as_ptr().cast());
        if proc.is_null() {
            return None;
        }
        let func: FnGetPackageFamilyName = std::mem::transmute(proc);
        let mut buf = [0u16; 128];
        let mut len = buf.len() as u32;
        if func(handle, &mut len, buf.as_mut_ptr()) != 0 || len == 0 {
            return None;
        }
        let trimmed = (len as usize).min(buf.len());
        let actual = buf[..trimmed]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(trimmed);
        Some(String::from_utf16_lossy(&buf[..actual]))
    }
}

fn has_js_entry(cmd: &str, stem: &str) -> bool {
    let needle = format!("/{stem}.");
    let mut start = 0;
    while let Some(pos) = cmd[start..].find(&needle) {
        let rest = &cmd[start + pos + needle.len()..];
        for ext in ["js", "cjs", "mjs"] {
            if let Some(after) = rest.strip_prefix(ext) {
                let boundary = after
                    .chars()
                    .next()
                    .is_none_or(|c| !c.is_ascii_alphanumeric() && c != '_');
                if boundary {
                    return true;
                }
            }
        }
        start += pos + needle.len();
    }
    false
}

fn script_matches(app: &str, raw_cmd: &str) -> bool {
    let cmd = raw_cmd.replace('\\', "/").to_ascii_lowercase();
    match app {
        "codex" => cmd.contains("@openai/codex") || has_js_entry(&cmd, "codex"),
        "claude_code" | "claude" => {
            cmd.contains("@anthropic-ai/claude-code") || has_js_entry(&cmd, "claude")
        }
        "gemini_cli" => cmd.contains("gemini-cli") || has_js_entry(&cmd, "gemini"),
        "open" => {
            cmd.contains("@opencode-ai")
                || cmd.contains("opencode-ai")
                || cmd.contains("/opencode/bin/")
                || has_js_entry(&cmd, "opencode")
        }
        _ => false,
    }
}

pub struct ProbeGuard(u32);
impl ProbeGuard {
    pub fn register(pid: u32) -> Self {
        let mut g = OWNED_PROBES.lock().unwrap_or_else(|e| e.into_inner());
        g.get_or_insert_with(HashSet::new).insert(pid);
        Self(pid)
    }
}
impl Drop for ProbeGuard {
    fn drop(&mut self) {
        let mut g = OWNED_PROBES.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(set) = g.as_mut() {
            set.remove(&self.0);
        }
    }
}
fn is_owned_probe(pid: u32) -> bool {
    OWNED_PROBES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .is_some_and(|set| set.contains(&pid))
}
pub const DEFERRED:&str="Smart Safe Switch · Hãy hoàn tất công việc và thoát ứng dụng cùng CLI rồi thử lại. Phiên hiện tại được giữ nguyên.";
const UNKNOWN: &str = "Không kiểm tra được ứng dụng đang chạy. Đã giữ nguyên phiên, hãy thử lại.";

fn native(app: &str, name: &str) -> bool {
    let names: &[&str] = match app {
        "agy" => &[
            "Antigravity.exe",
            "Antigravity IDE.exe",
            "agy.exe",
            "language_server_windows_x64.exe",
            "language_server_windows_arm64.exe",
        ],
        "codex" => &[
            "codex.exe",
            "codex-cli.exe",
            "Codex Desktop.exe",
            "codex-x86_64-pc-windows-msvc.exe",
            "codex-aarch64-pc-windows-msvc.exe",
        ],
        "open" => &[
            "OpenCode.exe",
            "OpenCode Desktop.exe",
            "opencode-cli.exe",
            "opencode-server.exe",
        ],
        "claude_code" | "claude" => &[
            "claude.exe",
            "Claude Code.exe",
            "Claude Desktop.exe",
            "claude-code.exe",
        ],
        "gemini_cli" => &["gemini.exe", "gemini-cli.exe"],
        _ => return true,
    };
    names.iter().any(|n| name.eq_ignore_ascii_case(n))
}

pub fn agy_idle() -> bool {
    scan("agy").is_ok()
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProcId {
    pub pid: u32,
    pub started: u64,
    pub exe: PathBuf,
}

fn has_cmd_flag(cmd: &str, flag: &str) -> bool {
    let target = flag.to_ascii_lowercase();
    cmd.split_whitespace().any(|tok| {
        let cleaned = tok.trim_matches('"').to_ascii_lowercase();
        cleaned == target
    })
}

fn cmd_option<'a>(cmd: &'a str, opt: &str) -> Option<&'a str> {
    let target = opt.to_ascii_lowercase();
    let mut parts = cmd.split_whitespace();
    while let Some(raw) = parts.next() {
        let tok = raw.trim_matches('"');
        let lower = tok.to_ascii_lowercase();
        if lower == target {
            return parts.next().map(|v| v.trim_matches('"'));
        }
        if let Some(rest) = lower.strip_prefix(&target) {
            if rest.starts_with('=') {
                return Some(tok[target.len() + 1..].trim_matches('"'));
            }
        }
    }
    None
}

fn is_antigravity_root(name: &str, cmd: &str) -> bool {
    (name.eq_ignore_ascii_case("Antigravity.exe")
        || name.eq_ignore_ascii_case("Antigravity IDE.exe"))
        && cmd_option(cmd, "--type").is_none()
        && !cmd.to_ascii_lowercase().contains("--type=")
}

fn is_agy_service_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower == "agy.exe" || lower.starts_with("language_server")
}

// Desktop also runs its own executable as a Node sidecar. An Electron
// --type flag is absent in this mode, so verify the loader and ancestry.
fn is_agy_sidecar(cmd: &str, home: &Path) -> bool {
    let Some(args) = windows_arguments(cmd) else {
        return false;
    };
    let [_, import, main] = args.as_slice() else {
        return false;
    };
    let loader = home.join(".gemini/antigravity/lib/node_modules/sidecar_sdk/register_loader.js");
    main == "main.mjs"
        && reqwest::Url::from_file_path(loader)
            .is_ok_and(|url| import == &format!("--import={url}"))
}

fn is_agy_daemon(cmd: &str, home: &Path) -> bool {
    let Some(args) = windows_arguments(cmd) else {
        return false;
    };
    let [_, log, server, run] = args.as_slice() else {
        return false;
    };
    server == "server"
        && run == "run"
        && log.strip_prefix("--log-file=").is_some_and(|path| {
            same_windows_file(
                Path::new(path),
                &home.join(".gemini/antigravity-cli/daemon/cli-server.log"),
            )
        })
}

fn daemon_is_idle(output: &str, pid: u32) -> bool {
    let unique = |key: &str| {
        let mut fields = output
            .lines()
            .filter_map(|l| l.trim().strip_prefix(key).map(str::trim));
        let first = fields.next()?;
        fields.next().is_none().then_some(first)
    };
    pid != 0
        && unique("Status:") == Some("running")
        && unique("PID:").and_then(|v| v.parse::<u32>().ok()) == Some(pid)
        && unique("Active turns:") == Some("0")
}

fn is_supervised_agy_service(name: &str, cmd: &str) -> bool {
    if !cmd_option(cmd, "--app_data_dir").is_some_and(|v| v.eq_ignore_ascii_case("antigravity")) {
        return false;
    }
    let lower = name.to_ascii_lowercase();
    if lower.starts_with("language_server") {
        has_cmd_flag(cmd, "--standalone")
            && cmd_option(cmd, "--subclient_type").is_some_and(|v| v.eq_ignore_ascii_case("hub"))
            && !has_cmd_flag(cmd, "--persistent_mode")
            && !has_cmd_flag(cmd, "--headless")
    } else if lower == "agy.exe" {
        has_cmd_flag(cmd, "--hub")
            && cmd_option(cmd, "--hub-port").is_some_and(|p| p.parse::<u16>().is_ok())
    } else {
        false
    }
}

fn is_shell_or_terminal(name: &str) -> bool {
    [
        "cmd.exe",
        "powershell.exe",
        "pwsh.exe",
        "bash.exe",
        "wt.exe",
        "windowsterminal.exe",
        "conhost.exe",
    ]
    .iter()
    .any(|s| name.eq_ignore_ascii_case(s))
}

// Desktop's supervised hub stays open between tasks. It must never be killed
// or restarted to refresh the CLI credentials.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyHotReload {
    roots: Vec<ProcId>,
    services: Vec<ProcId>,
    daemon: Option<ProcId>,
}
impl AgyHotReload {
    pub(crate) fn trusted_hub(&self) -> Option<(u32, u32)> {
        let ([app], [server]) = (self.roots.as_slice(), self.services.as_slice()) else {
            return None;
        };
        let installed = google::desktop_login::executable()?;
        let service = installed
            .parent()?
            .join("resources/bin/language_server.exe");
        if !same_windows_file(&app.exe, &installed) || !same_windows_file(&server.exe, &service) {
            return None;
        }
        for p in [app, server].into_iter().chain(&self.daemon) {
            use windows_sys::Win32::System::Threading::{
                OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
            };
            // SAFETY: each successful OpenProcess is closed by OwnedHandle.
            unsafe {
                let raw = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, p.pid);
                if raw.is_null() {
                    return None;
                }
                let owned = OwnedHandle::from_raw_handle(raw);
                if query_creation_time(owned.as_raw_handle())? != p.started {
                    return None;
                }
            }
        }
        Some((app.pid, server.pid))
    }

    fn require_idle(&self, home: &Path) -> R<()> {
        if self.roots.is_empty() {
            return Err(accounts::AGY_TASKS_UNKNOWN.into());
        }
        if !self.services.is_empty() {
            accounts::require_agy_idle_tasks(home)?;
        }
        Ok(())
    }
}

async fn snapshot_agy_processes(hook_pid: Option<u32>) -> R<Option<AgyHotReload>> {
    let state = tokio::task::spawn_blocking(move || agy_processes(hook_pid))
        .await
        .map_err(|_| UNKNOWN)??;
    if let Some(desktop) = &state {
        if let Some(daemon) = &desktop.daemon {
            // The CLI daemon survives its terminals. Its presence alone cannot
            // prove idleness. Require a fresh report from this exact process.
            let report = tokio::time::timeout(
                Duration::from_secs(3),
                google::command(&daemon.exe, &["server", "status"]),
            )
            .await
            .map_err(|_| DEFERRED)?
            .map_err(|_| DEFERRED)?;
            if !report.status.success()
                || desktop.trusted_hub().is_none()
                || !daemon_is_idle(
                    std::str::from_utf8(&report.stdout).map_err(|_| DEFERRED)?,
                    daemon.pid,
                )
            {
                return Err(DEFERRED.into());
            }
        }
    }
    Ok(state)
}

pub(crate) fn same_windows_file(a: &Path, b: &Path) -> bool {
    a.components()
        .map(|c| c.as_os_str().to_ascii_lowercase())
        .eq(b.components().map(|c| c.as_os_str().to_ascii_lowercase()))
}

#[test]
fn desktop_hook_identity_accepts_only_the_expected_installation() {
    let target = Path::new(r"C:\Apps\Antigravity/Antigravity.exe");
    assert!(same_windows_file(
        target,
        Path::new(r"c:\apps\antigravity\Antigravity.exe")
    ));
    assert!(!same_windows_file(
        target,
        Path::new(r"C:\Other\Antigravity\Antigravity.exe")
    ));
    assert!(!same_windows_file(
        target,
        Path::new(r"C:\Apps\Antigravity\Antigravity IDE.exe")
    ));
}

pub(crate) async fn agy_stop_owner(pid: u32) -> R<AgyHotReload> {
    snapshot_agy_processes(Some(pid))
        .await?
        .ok_or(DEFERRED.into())
}

fn agy_processes(hook_pid: Option<u32>) -> R<Option<AgyHotReload>> {
    use std::collections::HashMap;
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    let my_sid = process_session_id(std::process::id());
    let mut tree: HashMap<u32, (u32, String)> = HashMap::new();
    let mut has_wsl_vm = false;
    // SAFETY: snapshot is owned until enumeration completes.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(UNKNOWN.into());
        }
        let _snapshot = OwnedHandle::from_raw_handle(raw);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(raw, &mut entry) == 0 {
            return Err(UNKNOWN.into());
        }
        loop {
            let pid = entry.th32ProcessID;
            let len = entry
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            let lower = name.to_ascii_lowercase();
            if lower == "vmmem" || lower == "vmmemwsl" {
                has_wsl_vm = true;
            }
            tree.insert(pid, (entry.th32ParentProcessID, name));
            if Process32NextW(raw, &mut entry) == 0 {
                if GetLastError() != ERROR_NO_MORE_FILES {
                    return Err(UNKNOWN.into());
                }
                break;
            }
        }
    }

    let open_info = |pid: u32| -> Option<(String, ProcId)> {
        if my_sid.is_some_and(|sid| process_session_id(pid) != Some(sid)) {
            return None;
        }
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return None;
        }
        // SAFETY: h is a non-null owned process handle returned by OpenProcess.
        let owned = unsafe { OwnedHandle::from_raw_handle(h) };
        let cmd = query_command_line(owned.as_raw_handle())?;
        let exe = query_image_path(owned.as_raw_handle())?;
        let started = query_creation_time(owned.as_raw_handle())?;
        Some((cmd, ProcId { pid, started, exe }))
    };

    let home = folder("USERPROFILE")?;
    let mut roots = Vec::new();
    let mut sidecars = Vec::new();
    let mut agy_candidates = Vec::new();
    for (&pid, (_, name)) in &tree {
        if is_owned_probe(pid) {
            continue;
        }
        if name.eq_ignore_ascii_case("Antigravity.exe")
            || name.eq_ignore_ascii_case("Antigravity IDE.exe")
        {
            let (cmd, info) = open_info(pid).ok_or(DEFERRED)?;
            if is_antigravity_root(name, &cmd) {
                if is_agy_sidecar(&cmd, &home) {
                    sidecars.push(info);
                } else {
                    roots.push(info);
                }
            }
        } else if is_agy_service_name(name) {
            agy_candidates.push((pid, name.clone()));
        }
    }

    if roots.is_empty() && agy_candidates.is_empty() && sidecars.is_empty() {
        return Ok(None);
    }
    if roots.is_empty() {
        return Err(DEFERRED.into());
    }

    let mut services = Vec::new();
    let mut daemon = None;
    for (pid, name) in agy_candidates {
        let Some((cmd, svc_info)) = open_info(pid) else {
            return Err(DEFERRED.into());
        };
        if name.eq_ignore_ascii_case("agy.exe") && is_agy_daemon(&cmd, &home) {
            if daemon.is_some() || !same_windows_file(&svc_info.exe, &google::cli()?) {
                return Err(DEFERRED.into());
            }
            daemon = Some(svc_info);
            continue;
        }
        if !is_supervised_agy_service(&name, &cmd) {
            return Err(DEFERRED.into());
        }
        // Verify ancestry climbs strictly through same-exe or Electron --type= helpers to a root.
        let mut cur_pid = pid;
        let mut cur_started = svc_info.started;
        let mut matched_root: Option<&ProcId> = None;
        for _ in 0..12 {
            let Some(&(parent_pid, ref parent_name)) = tree.get(&cur_pid) else {
                break;
            };
            if is_shell_or_terminal(parent_name) {
                break;
            }
            if let Some(root) = roots.iter().find(|r| r.pid == parent_pid) {
                if root.started <= cur_started {
                    matched_root = Some(root);
                }
                break;
            }
            let Some((parent_cmd, parent_info)) = open_info(parent_pid) else {
                break;
            };
            if parent_info.started > cur_started {
                break;
            }
            let helper_ok = parent_cmd.to_ascii_lowercase().contains("--type=")
                && (roots.iter().any(|r| r.exe == parent_info.exe)
                    || parent_name
                        .to_ascii_lowercase()
                        .starts_with("antigravity ide helper"));
            if !helper_ok {
                break;
            }
            cur_pid = parent_pid;
            cur_started = parent_info.started;
        }
        if matched_root.is_none() {
            return Err(DEFERRED.into());
        }
        services.push(svc_info);
    }

    for child in sidecars {
        let shell_pid = tree.get(&child.pid).ok_or(DEFERRED)?.0;
        let hub_pid = tree.get(&shell_pid).ok_or(DEFERRED)?.0;
        let (args, shell) = open_info(shell_pid).ok_or(DEFERRED)?;
        let launcher = folder("APPDATA")?
            .join("Antigravity")
            .join("bin")
            .join("agy-node.cmd");
        let ([root], [hub]) = (roots.as_slice(), services.as_slice()) else {
            return Err(DEFERRED.into());
        };
        if !same_windows_file(&child.exe, &root.exe)
            || !same_windows_file(&shell.exe, &folder("SystemRoot")?.join("System32/cmd.exe"))
            || !args
                .to_ascii_lowercase()
                .contains(&format!("\"{}\"", launcher.display()).to_ascii_lowercase())
            || hub.pid != hub_pid
            || hub.started > shell.started
            || shell.started > child.started
        {
            return Err(DEFERRED.into());
        }
    }

    if let Some(pid) = hook_pid {
        // Windows runs Antigravity command hooks under cmd.exe. A CLI,
        // unrelated terminal, or replaced process cannot authorize a switch.
        let (args, hook) = open_info(pid).ok_or(DEFERRED)?;
        let shell_pid = tree.get(&pid).ok_or(DEFERRED)?.0;
        let (shell_args, shell) = open_info(shell_pid).ok_or(DEFERRED)?;
        let owner = tree.get(&shell_pid).ok_or(DEFERRED)?.0;
        let desktop = google::desktop_login::executable().ok_or(DEFERRED)?;
        let bin = desktop
            .parent()
            .ok_or(DEFERRED)?
            .join("resources")
            .join("bin")
            .join("language_server.exe");
        if !same_windows_file(&hook.exe, &env::current_exe().map_err(|_| DEFERRED)?)
            || !same_windows_file(
                &shell.exe,
                &folder("SystemRoot")?.join("System32").join("cmd.exe"),
            )
            || !has_cmd_flag(&args, "--orbit-agy-stop")
            || !shell_args.contains("--orbit-agy-stop")
            || shell.started > hook.started
            || roots.len() != 1
            || !same_windows_file(&roots[0].exe, &desktop)
            || services.len() != 1
            || services[0].pid != owner
            || services[0].started > shell.started
            || !same_windows_file(&services[0].exe, &bin)
        {
            return Err(DEFERRED.into());
        }
    }

    if has_wsl_vm {
        use std::os::windows::process::CommandExt;
        let mut wsl = std::process::Command::new("wsl.exe");
        wsl.args(["-l", "-q", "--running"])
            .creation_flags(0x08000000);
        if let Ok(out) = wsl.output() {
            if out.status.success() {
                let text = String::from_utf8_lossy(&out.stdout).replace('\0', "");
                let running_distros: Vec<&str> = text
                    .lines()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("docker-desktop-data"))
                    .collect();
                if !running_distros.is_empty() {
                    let script = "for p in /proc/[0-9]*; do c=$(cat \"$p/comm\" 2>/dev/null) || continue; [ \"$c\" = \"agy\" ] && exit 0; done; exit 1";
                    for distro in running_distros {
                        let check = std::process::Command::new("wsl.exe")
                            .args(["-d", distro, "-e", "sh", "-c", script])
                            .creation_flags(0x08000000)
                            .status();
                        if check.is_ok_and(|s| s.success()) {
                            return Err(DEFERRED.into());
                        }
                    }
                }
            }
        }
    }

    // Process enumeration order is not stable between the two checks.
    roots.sort_unstable_by_key(|p| p.pid);
    services.sort_unstable_by_key(|p| p.pid);
    Ok(Some(AgyHotReload {
        roots,
        services,
        daemon,
    }))
}

// A delayed onboarding dialog may cover a running conversation. Identifying
// its window does not grant permission to switch or restart the service.
pub(crate) fn agy_welcome_owner() -> Option<AgyHotReload> {
    let owner = agy_processes(None).ok()??;
    owner.trusted_hub()?;
    Some(owner)
}

pub async fn inspect_agy_hot_reload(home: &Path) -> R<Option<AgyHotReload>> {
    let Some(desktop) = snapshot_agy_processes(None).await.map_err(|_| {
        "Đã hoãn chuyển nhanh vì có CLI riêng hoặc chưa xác minh được dịch vụ Antigravity. Orbit sẽ tự kiểm tra lại."
    })? else {
        return Ok(None);
    };
    let home = home.to_owned();
    tokio::task::spawn_blocking(move || {
        desktop.require_idle(&home)?;
        Ok(Some(desktop))
    })
    .await
    .map_err(|_| accounts::AGY_TASKS_UNKNOWN)?
}

// Check both native executables and script-hosted CLIs using pure Win32 inspection.
fn scan(app: &str) -> R<()> {
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    let my_sid = process_session_id(std::process::id());
    // SAFETY: the snapshot is owned until enumeration completes and dwSize describes the buffer.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(UNKNOWN.into());
        }
        let _snapshot = OwnedHandle::from_raw_handle(raw);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(raw, &mut entry) == 0 {
            return Err(UNKNOWN.into());
        }
        loop {
            let pid = entry.th32ProcessID;
            let len = entry
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if !is_owned_probe(pid) {
                if native(app, &name) {
                    return Err(DEFERRED.into());
                }
                if app != "agy"
                    && ["node.exe", "bun.exe", "node64.exe", "deno.exe"]
                        .iter()
                        .any(|n| name.eq_ignore_ascii_case(n))
                    && my_sid.is_none_or(|sid| process_session_id(pid) == Some(sid))
                {
                    let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                    if !proc.is_null() {
                        let owned = OwnedHandle::from_raw_handle(proc);
                        if let Some(cmd) = query_command_line(owned.as_raw_handle()) {
                            if script_matches(app, &cmd) {
                                return Err(DEFERRED.into());
                            }
                        }
                    }
                }
            }
            if Process32NextW(raw, &mut entry) == 0 {
                return if GetLastError() == ERROR_NO_MORE_FILES {
                    Ok(())
                } else {
                    Err(UNKNOWN.into())
                };
            }
        }
    }
}

pub(crate) fn current_process_start_ms() -> u64 {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: GetCurrentProcess returns a pseudo-handle that must not be closed.
    unsafe {
        query_creation_time(GetCurrentProcess())
            .map(filetime_to_unix_ms)
            .unwrap_or(0)
    }
}

pub(crate) fn is_pid_alive_with_start(pid: u32, expected_start_ms: u64) -> bool {
    if pid == 0 {
        return false;
    }
    use windows_sys::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    // SAFETY: handle is owned and closed via OwnedHandle.
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let owned = OwnedHandle::from_raw_handle(h);
        let mut exit_code: u32 = 0;
        if GetExitCodeProcess(owned.as_raw_handle(), &mut exit_code) == 0 || exit_code != 259 {
            return false;
        }
        if expected_start_ms > 0 {
            if let Some(actual_ft) = query_creation_time(owned.as_raw_handle()) {
                let actual_ms = filetime_to_unix_ms(actual_ft);
                return actual_ms.abs_diff(expected_start_ms) <= 2_000;
            }
        }
        true
    }
}

fn windows_arguments(cmd: &str) -> Option<Vec<String>> {
    use windows_sys::Win32::{Foundation::LocalFree, UI::Shell::CommandLineToArgvW};
    let cmd = cmd.trim_start();
    if cmd.is_empty() || cmd.contains('\0') {
        return None;
    }
    let wide: Vec<_> = cmd.encode_utf16().chain(Some(0)).collect();
    let mut count = 0;
    // SAFETY: Windows returns a single allocation containing count terminated strings.
    // Copy each argument before releasing that allocation.
    unsafe {
        let raw = CommandLineToArgvW(wide.as_ptr(), &mut count);
        if raw.is_null() {
            return None;
        }
        let args = (0..count)
            .map(|i| {
                let arg = *raw.add(i as usize);
                let mut len = 0;
                while *arg.add(len) != 0 {
                    len += 1;
                }
                String::from_utf16(std::slice::from_raw_parts(arg, len)).ok()
            })
            .collect();
        LocalFree(raw.cast());
        args
    }
}

// Desktop may set configuration and feature flags before the command. Never
// search prompt text or config values for a name that looks like a server.
fn codex_command(args: &[String]) -> Option<(&str, &[String])> {
    let mut rest = args.get(1..)?;
    loop {
        let (arg, tail) = rest.split_first()?;
        let (key, inline) = arg
            .split_once('=')
            .map_or((arg.as_str(), None), |(k, v)| (k, Some(v)));
        let config = match key {
            "-c" | "--config" => true,
            "--enable" | "--disable" => false,
            _ if arg.starts_with('-') || arg.is_empty() => return None,
            _ => return Some((arg, tail)),
        };
        let value = match inline {
            Some(value) => {
                rest = tail;
                value
            }
            None => {
                let (value, next) = tail.split_first()?;
                rest = next;
                value
            }
        };
        if value.is_empty()
            || value.starts_with('-')
            || (config
                && !value
                    .split_once('=')
                    .is_some_and(|(name, _)| !name.trim().is_empty()))
        {
            return None;
        }
    }
}

pub(crate) fn is_codex_app_server(cmd: &str) -> bool {
    windows_arguments(cmd)
        .is_some_and(|args| matches!(codex_command(&args), Some(("app-server", _))))
}

fn is_codex_desktop_helper(cmd: &str) -> bool {
    let Some(args) = windows_arguments(cmd) else {
        return false;
    };
    let options = match codex_command(&args) {
        Some(("app-server" | "mcp-server", _)) => return true,
        Some(("exec-server", options)) => options,
        _ => return false,
    };
    let mut seen = HashSet::new();
    let mut rest = options;
    while let Some((arg, tail)) = rest.split_first() {
        let (key, value) = if let Some(pair) = arg.split_once('=') {
            rest = tail;
            pair
        } else if let Some((value, next)) = tail.split_first() {
            rest = next;
            (arg.as_str(), value.as_str())
        } else {
            return false;
        };
        if value.is_empty() || value.starts_with('-') || !seen.insert(key) {
            return false;
        }
        match key {
            "--remote" | "--environment-id" => {}
            "--concurrent-requests" if value.parse::<u32>().is_ok_and(|n| n > 0) => {}
            _ => return false,
        }
    }
    seen.contains("--remote") && seen.contains("--environment-id")
}

#[test]
fn codex_commands_do_not_match_prompt_text() {
    assert!(is_codex_app_server(
        r#""C:\Program Files\Codex.exe" app-server --flag"#
    ));
    for cmd in [
        "codex.exe exec app-server",
        r#""C:\app-server\codex.exe" "#,
        "codex.exe app-server-other",
        "codex.exe -c app-server",
        "codex.exe --config x=app-server exec invalid",
        "codex.exe --unknown app-server",
        "codex.exe -- app-server",
        "codex.exe --enable app-server",
        r#"codex.exe -c "foo=some text app-server" exec other"#,
        "codex.exe --config=key=value -c --enable app-server",
        "codex.exe exec-server",
        "codex.exe exec-server --remote x",
        "codex.exe exec-server --remote x --environment-id y --remote z",
        "codex.exe exec-server --environment-id x --remote --enable",
        "codex.exe exec-server --environment-id x --remote y exec app-server",
    ] {
        assert!(
            !is_codex_app_server(cmd) && !is_codex_desktop_helper(cmd),
            "{cmd}"
        );
    }
}

#[test]
fn codex_desktop_global_options_and_remote_helper() {
    assert!(is_codex_app_server(
        r#""C:\Program Files\Codex.exe" -c "cwd=\"C:\Some Folder\"" app-server --analytics-default-enabled"#
    ));
    assert!(is_codex_app_server(
        "codex.exe --config=key=true --enable feature --disable=other app-server"
    ));
    assert!(is_codex_desktop_helper("codex.exe -c x=1 --enable f -c y=2 exec-server --concurrent-requests 24 --remote local --environment-id workspace"));
    assert!(is_codex_desktop_helper(
        "codex.exe exec-server --remote=local --environment-id=workspace"
    ));
    assert!(!is_codex_app_server(
        "codex.exe exec-server --remote=local --environment-id=workspace"
    ));
    assert!(is_codex_desktop_helper("codex.exe -c x=1 mcp-server"));
}

/// Check for any Codex desktop or CLI process outside the allowed target Desktop process tree.
pub(crate) fn check_codex_excluding(
    allowed_roots: &[u32],
    allowed_pids: &[u32],
    server_exe: &Path,
) -> R<()> {
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::{
            Diagnostics::ToolHelp::*,
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION},
        },
    };
    let my_sid = process_session_id(std::process::id());
    let mut rows: Vec<(u32, u32, String)> = Vec::new();
    // SAFETY: snapshot is owned until enumeration completes.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return Err(UNKNOWN.into());
        }
        let _snapshot = OwnedHandle::from_raw_handle(raw);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(raw, &mut entry) == 0 {
            return Err(UNKNOWN.into());
        }
        loop {
            let pid = entry.th32ProcessID;
            let ppid = entry.th32ParentProcessID;
            let len = entry
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            rows.push((pid, ppid, name));
            if Process32NextW(raw, &mut entry) == 0 {
                if GetLastError() != ERROR_NO_MORE_FILES {
                    return Err(UNKNOWN.into());
                }
                break;
            }
        }
    }
    let query = |pid| {
        // SAFETY: only non-null handles are owned, and dropped after the comparison.
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            (!handle.is_null()).then(|| OwnedHandle::from_raw_handle(handle))
        }
    };
    for (pid, ppid, name) in &rows {
        let pid = *pid;
        if is_owned_probe(pid) || allowed_roots.contains(&pid) || allowed_pids.contains(&pid) {
            continue;
        }
        if native("codex", name) {
            // A terminal launched from Desktop may run another Codex task. Only
            // accept a known direct helper of the verified, still-live package.
            if !allowed_roots.contains(ppid)
                || my_sid.is_none()
                || process_session_id(pid) != my_sid
                || process_session_id(*ppid) != my_sid
            {
                return Err(DEFERRED.into());
            }
            let root = query(*ppid).ok_or(DEFERRED)?;
            let child = query(pid).ok_or(DEFERRED)?;
            let (root, child) = (root.as_raw_handle(), child.as_raw_handle());
            if query_package_family_name(root).as_deref() != Some(CODEX_PACKAGE_FAMILY)
                || query_creation_time(root).ok_or(DEFERRED)?
                    > query_creation_time(child).ok_or(DEFERRED)?
                || query_image_path(child).as_deref() != Some(server_exe)
                || !query_command_line(child).is_some_and(|cmd| is_codex_desktop_helper(&cmd))
            {
                return Err(DEFERRED.into());
            }
            continue;
        }
        if ["node.exe", "bun.exe", "node64.exe", "deno.exe"]
            .iter()
            .any(|n| name.eq_ignore_ascii_case(n))
            && my_sid.is_none_or(|sid| process_session_id(pid) == Some(sid))
        {
            // SAFETY: handle is owned and closed via OwnedHandle.
            unsafe {
                let proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
                if !proc.is_null() {
                    let owned = OwnedHandle::from_raw_handle(proc);
                    if let Some(cmd) = query_command_line(owned.as_raw_handle()) {
                        if script_matches("codex", &cmd) {
                            return Err(DEFERRED.into());
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

pub(crate) async fn check(app: &str) -> R<()> {
    scan(app)
}

const BUSY: &str = "Đang xử lý tài khoản. Hãy đợi thao tác trước hoàn tất.";
pub fn notify_busy() {
    let message = if ENGLISH.load(Ordering::Relaxed) {
        "Orbit is updating or changing accounts. Wait for it to finish before quitting."
    } else {
        "Orbit đang cập nhật hoặc đổi tài khoản. Hãy chờ thao tác hoàn tất rồi thoát."
    };
    let text: Vec<_> = message.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            text.as_ptr(),
            windows_sys::w!("Orbit Switch"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

// Serialize writes and updates even when the user switches with the app open.
pub fn lock_change() -> R<tokio::sync::MutexGuard<'static, ()>> {
    updates::APP_CHANGE.try_lock().map_err(|_| BUSY.into())
}

#[test]
fn blocks_only_related_processes() {
    for (app, name) in [
        ("agy", "AGY.EXE"),
        ("agy", "Antigravity IDE.exe"),
        ("codex", "codex.exe"),
        ("open", "opencode-cli.exe"),
        ("claude_code", "Claude.exe"),
        ("claude", "claude.exe"),
        ("gemini_cli", "gemini.exe"),
    ] {
        assert!(native(app, name));
        assert!(!native(app, "Orbit.exe"));
        assert!(!native(app, "node.exe"));
    }
    assert!(!native("open", "codex.exe"));
    assert!(native("unknown", "anything.exe"));
}

#[test]
fn script_host_matching_and_win32_queries() {
    assert!(script_matches(
        "codex",
        r"node C:\npm\@openai\codex\bin\codex.js"
    ));
    assert!(script_matches("codex", "bun /tmp/codex.mjs --version"));
    assert!(!script_matches("codex", "node /tmp/codex.json"));
    assert!(script_matches(
        "claude_code",
        r"node C:\x\@anthropic-ai\claude-code\cli.js"
    ));
    assert!(script_matches("claude", "node /app/claude.cjs"));
    assert!(script_matches(
        "gemini_cli",
        "node /app/gemini-cli/index.js"
    ));
    assert!(script_matches("open", "node /app/@opencode-ai/bin/run.js"));
    assert!(script_matches("open", "node /app/opencode/bin/cli"));
    assert!(!script_matches("open", "node /app/other.js"));

    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    let me = unsafe { GetCurrentProcess() };
    let cmd = query_command_line(me).expect("current cmdline");
    assert!(!cmd.is_empty());
    let img = query_image_path(me).expect("current image path");
    assert!(img.is_absolute() && img.is_file());
    assert!(query_creation_time(me).unwrap_or(0) > 0);
    assert_eq!(filetime_to_unix_ms(116_444_736_000_000_000), 0);
    let _ = query_package_family_name(me);
    assert!(process_session_id(std::process::id()).is_some());

    // Verify KillJob can attach to a valid child or current handle safely without closing self.
    let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, std::process::id()) };
    assert!(!proc.is_null());
    unsafe {
        windows_sys::Win32::Foundation::CloseHandle(proc);
    }
}

#[tokio::test]
async fn login_cancellation_signal_wakes_waiter_and_clears_active() {
    let scope = begin_login();
    let gen = scope.gen();
    assert!(login_in_progress());
    let waiter = tokio::spawn(async move {
        wait_login_cancelled(gen).await;
    });
    tokio::task::yield_now().await;
    cancel_login_signal();
    tokio::time::timeout(Duration::from_secs(2), waiter)
        .await
        .expect("cancel woke waiter")
        .unwrap();
    drop(scope);
    assert!(!login_in_progress());
}

#[test]
fn kill_job_attaches_and_terminates_child() {
    let mut child = std::process::Command::new(
        std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .unwrap()
            .join(r"System32\cmd.exe"),
    )
    .args(["/C", "ping -n 30 127.0.0.1 >nul"])
    .spawn()
    .expect("spawn child");
    let pid = child.id();
    let job = KillJob::attach_pid(pid).expect("attach KillJob");
    assert!(child.try_wait().unwrap().is_none());
    drop(job);
    let mut exited = false;
    for _ in 0..40 {
        if child.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
    assert!(exited, "KillJob should terminate child when dropped");
}

#[test]
fn agy_sidecar_requires_the_exact_installed_loader_and_entrypoint() {
    let home = Path::new(r"C:\Users\Local Tester");
    let cmd = r#""C:\Programs\Antigravity.exe"  --import=file:///C:/Users/Local%20Tester/.gemini/antigravity/lib/node_modules/sidecar_sdk/register_loader.js main.mjs"#;
    assert!(is_agy_sidecar(cmd, home));
    for other in [
        cmd.replace("main.mjs", "project.mjs"),
        cmd.replace("register_loader.js", "other.js"),
        cmd.replace("Local%20Tester", "Other"),
        format!("{cmd} --other"),
        r"Antigravity.exe".into(),
    ] {
        assert!(!is_agy_sidecar(&other, home));
    }
}

#[test]
fn agy_daemon_requires_the_default_server_and_a_unique_matching_idle_report() {
    let home = Path::new(r"C:\Users\Local Tester");
    let cmd = r#""C:\Programs\agy.exe" "--log-file=C:\Users\Local Tester\.gemini\antigravity-cli\daemon\cli-server.log" server run"#;
    assert!(is_agy_daemon(cmd, home));
    for other in [
        cmd.replace("server run", "server restart"),
        cmd.replace("Local Tester", "Other"),
        format!("{cmd} -p hello"),
        "agy.exe login".into(),
        "agy.exe server run".into(),
    ] {
        assert!(!is_agy_daemon(&other, home));
    }
    let idle = "Status: running\r\nPID: 42\r\nVersion: 1.6.6\r\nActive turns: 0\r\n";
    assert!(daemon_is_idle(idle, 42));
    assert!(!daemon_is_idle(idle, 43));
    for out in [
        idle.replace("running", "stopped"),
        idle.replace("turns: 0", "turns: 1"),
        idle.replace("turns: 0", "turns: unknown"),
        idle.replace("Active turns: 0", ""),
        format!("{idle}Active turns: 1"),
        format!("{idle}PID: 42"),
        String::new(),
    ] {
        assert!(!daemon_is_idle(&out, 42));
    }
}

#[test]
fn agy_switch_recognizes_only_supervised_services() {
    assert!(is_antigravity_root(
        "Antigravity.exe",
        r#""C:\Antigravity.exe""#
    ));
    assert!(!is_antigravity_root(
        "Antigravity.exe",
        r#""C:\Antigravity.exe" --type=renderer"#
    ));
    assert!(is_supervised_agy_service(
        "language_server_windows_x64.exe",
        r"language_server_windows_x64.exe --standalone --subclient_type hub --app_data_dir antigravity"
    ));
    assert!(!is_supervised_agy_service(
        "language_server_windows_x64.exe",
        r"language_server_windows_x64.exe --standalone --subclient_type=hub --app_data_dir antigravity --headless"
    ));
    assert!(is_supervised_agy_service(
        "agy.exe",
        r"agy.exe --hub --hub-port=54321 --app_data_dir=antigravity"
    ));
    assert!(!is_supervised_agy_service("agy.exe", "agy.exe login"));
    assert!(!is_supervised_agy_service(
        "agy.exe",
        "agy.exe --hub --hub-port=54321 --app_data_dir=antigravity-cli"
    ));
    assert!(is_supervised_agy_service(
        "language_server.exe",
        "language_server.exe --standalone --subclient_type hub --app_data_dir antigravity"
    ));
}

#[test]
fn agy_switch_requires_verified_hub_and_idle_tasks() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let mut app = AgyHotReload {
        daemon: None,
        roots: vec![ProcId {
            pid: 1,
            started: 1,
            exe: "Antigravity.exe".into(),
        }],
        services: Vec::new(),
    };
    app.require_idle(home).unwrap();
    app.services.push(ProcId {
        pid: 2,
        started: 2,
        exe: "agy.exe".into(),
    });
    assert_eq!(
        app.require_idle(home).unwrap_err(),
        accounts::AGY_TASKS_UNKNOWN
    );
    let folder = home.join(".gemini/antigravity");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("conversation_summaries.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    assert!(app.require_idle(home).is_err());
    db.execute_batch(
        "PRAGMA journal_mode=WAL;
         CREATE TABLE conversation_summaries (
             status TEXT, not_fully_idle INTEGER, killed INTEGER,
             parent_conversation_id TEXT
         );
         INSERT INTO conversation_summaries VALUES ('CASCADE_RUN_STATUS_RUNNING',1,0,'');",
    )
    .unwrap();
    assert!(app.require_idle(home).is_err());
    // A quota stop can leave Desktop and its hub running with no active turn.
    db.execute_batch(
        "UPDATE conversation_summaries SET status='CASCADE_RUN_STATUS_IDLE', not_fully_idle=0;",
    )
    .unwrap();
    app.require_idle(home).unwrap();
    // A child can start between the two probes, even if the parent is idle.
    db.execute_batch(
        "INSERT INTO conversation_summaries VALUES ('CASCADE_RUN_STATUS_RUNNING',0,0,'parent');",
    )
    .unwrap();
    assert!(app.require_idle(home).is_err());
    db.execute_batch(
        "UPDATE conversation_summaries SET killed=1 WHERE parent_conversation_id='parent';",
    )
    .unwrap();
    app.require_idle(home).unwrap();
    db.execute_batch("UPDATE conversation_summaries SET not_fully_idle=1;")
        .unwrap();
    assert!(app.require_idle(home).is_err());
    db.execute_batch("UPDATE conversation_summaries SET not_fully_idle=0;
                      ALTER TABLE conversation_summaries ADD COLUMN has_waiting_steps INTEGER DEFAULT 1;").unwrap();
    assert!(app.require_idle(home).is_err());
    db.execute_batch("UPDATE conversation_summaries SET has_waiting_steps=0;")
        .unwrap();
    app.require_idle(home).unwrap();
    db.execute_batch("UPDATE conversation_summaries SET status='UNKNOWN';")
        .unwrap();
    assert_eq!(
        app.require_idle(home).unwrap_err(),
        accounts::AGY_TASKS_UNKNOWN
    );
    db.execute_batch("UPDATE conversation_summaries SET status=NULL;")
        .unwrap();
    assert!(app.require_idle(home).is_err());
    drop(db);
    fs::write(&path, b"damaged database").unwrap();
    assert!(app.require_idle(home).is_err());
}

#[tokio::test]
#[ignore = "Read-only check with Antigravity Desktop and its managed hub running"]
async fn installed_agy_hub_preflight() {
    let home = folder("USERPROFILE").unwrap();
    let state = snapshot_agy_processes(None)
        .await
        .unwrap()
        .expect("Open Antigravity Desktop");
    assert!(state.trusted_hub().is_some());
    let live = state.require_idle(&home);
    assert_ne!(
        live.as_ref().err().map(String::as_str),
        Some(accounts::AGY_TASKS_UNKNOWN)
    );
    println!(
        "Desktop task check: {}",
        if live.is_ok() { "idle" } else { "busy" }
    );

    // Use real Windows process identities with an isolated activity database.
    // This test never calls login, reads a credential or switches accounts.
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path().join(".gemini/antigravity");
    fs::create_dir_all(&base).unwrap();
    let db = rusqlite::Connection::open(base.join("conversation_summaries.db")).unwrap();
    db.execute_batch(
        "CREATE TABLE conversation_summaries(status TEXT, not_fully_idle INTEGER, killed INTEGER);
         INSERT INTO conversation_summaries VALUES ('CASCADE_RUN_STATUS_RUNNING',1,0);",
    )
    .unwrap();
    assert!(inspect_agy_hot_reload(dir.path()).await.is_err());
    db.execute_batch(
        "UPDATE conversation_summaries SET status='CASCADE_RUN_STATUS_IDLE', not_fully_idle=0;",
    )
    .unwrap();
    let first = inspect_agy_hot_reload(dir.path()).await.unwrap().unwrap();
    let second = inspect_agy_hot_reload(dir.path()).await.unwrap().unwrap();
    assert!(first == second && second == state);
}
