use super::*;
use std::{
    os::windows::io::{FromRawHandle, OwnedHandle},
    sync::atomic::{AtomicBool, Ordering},
    time::Duration,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub static ENGLISH: AtomicBool = AtomicBool::new(true);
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

// Return whether a script host needs a separate check, including headless CLIs.
fn scan(app: &str) -> R<bool> {
    let mut scripts = false;
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::*,
    };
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
            let len = entry
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if native(app, &name) {
                return Err(DEFERRED.into());
            }
            scripts |= ["node.exe", "bun.exe", "node64.exe", "deno.exe"]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n));
            if Process32NextW(raw, &mut entry) == 0 {
                return if GetLastError() == ERROR_NO_MORE_FILES {
                    Ok(scripts)
                } else {
                    Err(UNKNOWN.into())
                };
            }
        }
    }
}

// Keep command lines in the child. Only provider identifiers cross the pipe.
const HOSTS: &str = r#"
$ErrorActionPreference='Stop'
Get-CimInstance Win32_Process -Filter "Name='node.exe' OR Name='bun.exe' OR Name='node64.exe' OR Name='deno.exe'" | ForEach-Object {
 $cmd=$_.CommandLine -replace '\\','/'
 if (!$cmd) {exit 2}
 if ($cmd -match '(@openai/codex|/codex\.[cm]?js\b)') {'codex'}
 if ($cmd -match '(@anthropic-ai/claude-code|/claude\.[cm]?js\b)') {'claude_code'}
 if ($cmd -match '(gemini-cli|/gemini\.[cm]?js\b)') {'gemini_cli'}
 if ($cmd -match '(opencode-ai|/opencode(\.[cm]?js)?\b)') {'open'}
}
"#;

async fn check(app: &str) -> R<()> {
    if scan(app)? && app != "agy" {
        let exe = std::env::var_os("SystemRoot")
            .map(PathBuf::from)
            .ok_or(UNKNOWN)?
            .join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
        let output = tokio::time::timeout(
            Duration::from_secs(6),
            tokio::process::Command::new(exe)
                .args(["-NoProfile", "-NonInteractive", "-Command", HOSTS])
                .creation_flags(0x08000000)
                .kill_on_drop(true)
                .output(),
        )
        .await
        .map_err(|_| UNKNOWN)?
        .map_err(|_| UNKNOWN)?;
        if !output.status.success() {
            return Err(UNKNOWN.into());
        }
        if String::from_utf8_lossy(&output.stdout)
            .lines()
            .any(|v| v.trim() == app || (app == "claude" && v.trim() == "claude_code"))
        {
            return Err(DEFERRED.into());
        }
    }
    scan(app)?;
    Ok(())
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

pub async fn change<T>(
    _window: tauri::Window,
    app: &str,
    action: impl std::future::Future<Output = R<T>>,
) -> R<T> {
    let _lock = updates::APP_CHANGE.try_lock().map_err(|_| BUSY)?;

    check(app).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    check(app).await?;
    action.await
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
