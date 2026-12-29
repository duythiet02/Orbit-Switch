use super::*;
use std::{
    ffi::OsString,
    os::windows::{
        ffi::OsStringExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    process::Command,
    sync::atomic::{AtomicBool, Ordering},
};
use windows_sys::Win32::{
    Foundation::{HWND, LPARAM, WAIT_OBJECT_0},
    System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
        PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    },
    UI::WindowsAndMessaging::*,
};

pub static ENGLISH: AtomicBool = AtomicBool::new(true);

pub fn agy_idle() -> bool {
    use windows_sys::Win32::{
        Foundation::{GetLastError, ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE},
        System::Diagnostics::ToolHelp::*,
    };
    // SAFETY: the snapshot is owned until enumeration completes and dwSize describes the buffer.
    unsafe {
        let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if raw == INVALID_HANDLE_VALUE {
            return false;
        }
        let _snapshot = OwnedHandle::from_raw_handle(raw);
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(raw, &mut entry) == 0 {
            return false;
        }
        loop {
            let len = entry
                .szExeFile
                .iter()
                .position(|v| *v == 0)
                .unwrap_or(entry.szExeFile.len());
            let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
            if ["Antigravity.exe", "Antigravity IDE.exe", "agy.exe"]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n))
            {
                return false;
            }
            if Process32NextW(raw, &mut entry) == 0 {
                return GetLastError() == ERROR_NO_MORE_FILES;
            }
        }
    }
}
const BUSY: &str = "Đang xử lý tài khoản. Hãy đợi thao tác trước hoàn tất.";
const NOT_CLOSED: &str =
    "Ứng dụng vẫn đang chạy. Hãy lưu công việc, thoát hẳn ứng dụng rồi thử lại. Chưa chuyển tài khoản.";
const REOPEN: &str =
    "Không mở lại được ứng dụng. Hãy mở lại thủ công và kiểm tra tài khoản đang dùng.";
const CANCEL: &str = "Đã hủy chuyển tài khoản.";

fn desktop_name(app: &str) -> Option<&'static str> {
    match app {
        "agy" => Some("Antigravity"),
        "codex" => Some("Codex"),
        "open" => Some("OpenCode"),
        _ => None,
    }
}

fn matches_app(name: &str, path: &Path) -> bool {
    let Some(filename) = path.file_name().and_then(|s| s.to_str()) else {
        return false;
    };
    filename.eq_ignore_ascii_case(&format!("{name}.exe"))
        || (name == "OpenCode" && filename.eq_ignore_ascii_case("OpenCode Desktop.exe"))
}

struct Desktop {
    pid: u32,
    process: OwnedHandle,
    path: PathBuf,
    windows: Vec<isize>,
}

#[derive(Default)]
struct Search<'a> {
    name: &'a str,
    found: Option<Desktop>,
    multiple: bool,
}

unsafe extern "system" fn visit(hwnd: HWND, param: LPARAM) -> i32 {
    let search = &mut *(param as *mut Search<'_>);
    if !GetWindow(hwnd, GW_OWNER).is_null() {
        return 1;
    }
    // A desktop app minimized to the tray may still hold its session open.
    // Ignore hidden utility windows, console hosts and CLI subprocesses.
    let mut class = [0u16; 64];
    let length = GetClassNameW(hwnd, class.as_mut_ptr(), class.len() as i32);
    let class = String::from_utf16_lossy(&class[..length as usize]);
    if matches!(
        class.as_str(),
        "ConsoleWindowClass" | "CASCADIA_HOSTING_WINDOW_CLASS"
    ) || ((IsWindowVisible(hwnd) == 0 || GetWindowTextLengthW(hwnd) == 0)
        && !matches!(class.as_str(), "Chrome_WidgetWin_1" | "Tauri Window"))
    {
        return 1;
    }
    let mut pid = 0;
    GetWindowThreadProcessId(hwnd, &mut pid);
    if pid == 0 || pid == std::process::id() {
        return 1;
    }
    if let Some(current) = search.found.as_mut().filter(|p| p.pid == pid) {
        current.windows.push(hwnd as isize);
        return 1;
    }
    let raw = OpenProcess(
        PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
        0,
        pid,
    );
    if raw.is_null() {
        return 1;
    }
    let process = OwnedHandle::from_raw_handle(raw);
    let mut buf = vec![0u16; 32768];
    let mut len = buf.len() as u32;
    if QueryFullProcessImageNameW(raw, 0, buf.as_mut_ptr(), &mut len) == 0 {
        return 1;
    }
    let path = PathBuf::from(OsString::from_wide(&buf[..len as usize]));
    if !matches_app(search.name, &path) {
        return 1;
    }
    if search.found.is_some() {
        search.multiple = true;
        return 1;
    }
    search.found = Some(Desktop {
        pid,
        process,
        path,
        windows: vec![hwnd as isize],
    });
    1
}

fn find(name: &str) -> R<Option<Desktop>> {
    let mut search = Search {
        name,
        ..Default::default()
    };
    if unsafe { EnumWindows(Some(visit), &mut search as *mut _ as isize) } == 0 || search.multiple {
        return Err(NOT_CLOSED.into());
    }
    Ok(search.found)
}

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

fn confirm(owner: isize, name: &str) -> bool {
    let question = if ENGLISH.load(Ordering::Relaxed) {
        format!("{name} is open. Close it and switch accounts?\n\nSave your work first. Orbit will reopen {name} afterwards.")
    } else {
        format!("{name} đang mở. Bạn muốn đóng ứng dụng và chuyển tài khoản không?\n\nHãy lưu công việc trước. Orbit sẽ mở lại {name} sau đó.")
    };
    let text: Vec<_> = question.encode_utf16().chain(Some(0)).collect();
    unsafe {
        MessageBoxW(
            owner as HWND,
            text.as_ptr(),
            windows_sys::w!("Orbit Switch"),
            MB_YESNO | MB_ICONQUESTION | MB_DEFBUTTON2,
        ) == IDYES
    }
}

fn close(desktop: Desktop) -> R<PathBuf> {
    unsafe {
        for raw in desktop.windows {
            let hwnd = raw as HWND;
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, &mut pid);
            if pid == desktop.pid && PostMessageW(hwnd, WM_CLOSE, 0, 0) == 0 {
                return Err(NOT_CLOSED.into());
            }
        }
        if WaitForSingleObject(desktop.process.as_raw_handle(), 15000) != WAIT_OBJECT_0 {
            return Err(NOT_CLOSED.into());
        }
    }
    Ok(desktop.path)
}

async fn with_restart<T>(
    name: &str,
    ask: impl FnOnce(&str) -> bool + Send + 'static,
    action: impl std::future::Future<Output = R<T>>,
) -> R<T> {
    let Some(desktop) = find(name)? else {
        return action.await;
    };
    // Keep the selected binary pinned until relaunch. A different file must
    // not be able to take its place while the user is authorizing the switch.
    let _image = fs::OpenOptions::new()
        .read(true)
        .share_mode(windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ)
        .open(&desktop.path)
        .map_err(|_| NOT_CLOSED)?;
    let label = name.to_owned();
    let path = tauri::async_runtime::spawn_blocking(move || {
        if !ask(&label) {
            return Err(CANCEL.to_string());
        }
        close(desktop)
    })
    .await
    .map_err(|_| NOT_CLOSED)??;
    if find(name)?.is_some() {
        return Err(NOT_CLOSED.into());
    }
    let result = action.await;
    // A failed post-switch inspection must not report that the account was unchanged.
    let reopened = match find(name) {
        Ok(Some(_)) => true,
        Ok(None) => Command::new(path).spawn().is_ok(),
        Err(_) => false,
    };
    if !reopened {
        return match result {
            Ok(_) => Err(REOPEN.into()),
            Err(error) => Err(format!("{error} {REOPEN}")),
        };
    }
    result
}

pub async fn change<T>(
    window: tauri::Window,
    app: &str,
    action: impl std::future::Future<Output = R<T>>,
) -> R<T> {
    let _lock = updates::APP_CHANGE.try_lock().map_err(|_| BUSY)?;
    let Some(name) = desktop_name(app) else {
        return action.await;
    };
    let owner = window.hwnd().map_err(|_| NOT_CLOSED)?.0 as isize;
    with_restart(name, move |label| confirm(owner, label), action).await
}

#[test]
fn desktop_selection_is_specific() {
    assert!(matches_app("Antigravity", Path::new("antigravity.exe")));
    assert!(!matches_app("Antigravity", Path::new("agy.exe")));
    assert!(!matches_app("Codex", Path::new("codex-helper.exe")));
    assert_eq!(desktop_name("gemini_cli"), None);
    assert_eq!(desktop_name("claude_code"), None);
}
