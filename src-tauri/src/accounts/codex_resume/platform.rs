use super::*;
use std::os::windows::ffi::OsStrExt;
use windows_sys::Win32::System::RestartManager::*;

fn writer_lock(home: &Path, id: &str) -> R<PathBuf> {
    if !history::valid(id) {
        return Err(HISTORY.into());
    }
    let locks_dir = home.join("thread-writer-locks");
    if locks_dir.is_symlink() {
        return Err(HISTORY.into());
    }
    let path = locks_dir.join(format!("{id}.lock"));
    if path.is_symlink() {
        return Err(HISTORY.into());
    }
    Ok(path)
}
pub(crate) fn held(home: &Path, id: &str) -> R<bool> {
    let file = match fs::File::open(writer_lock(home, id)?) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(e) if e.raw_os_error() == Some(32) => return Ok(true),
        Err(_) => return Err(HISTORY.into()),
    };
    match fs2::FileExt::try_lock_shared(&file) {
        Ok(()) => Ok(false),
        Err(e) if matches!(e.raw_os_error(), Some(32 | 33)) => Ok(true),
        Err(_) => Err(HISTORY.into()),
    }
}

// Restart Manager is used for discovery only. No shutdown or termination calls.
pub(super) fn writer(home: &Path, id: &str) -> R<u32> {
    let wide: Vec<u16> = writer_lock(home, id)?
        .as_os_str()
        .encode_wide()
        .chain(Some(0))
        .collect();
    let mut handle = 0;
    let mut key = [0u16; 33];
    let mut entries = vec![RM_PROCESS_INFO::default(); 8];
    let (mut need, mut count, mut reason) = (0u32, entries.len() as u32, 0u32);
    // SAFETY: All buffers own their backing memory for the entire synchronous call.
    unsafe {
        if RmStartSession(&mut handle, 0, key.as_mut_ptr()) != 0 {
            return Err(DESKTOP.into());
        }
        let mut ok = RmRegisterResources(
            handle,
            1,
            &wide.as_ptr(),
            0,
            std::ptr::null(),
            0,
            std::ptr::null(),
        ) == 0;
        let mut status = if ok {
            RmGetList(
                handle,
                &mut need,
                &mut count,
                entries.as_mut_ptr(),
                &mut reason,
            )
        } else {
            1
        };
        if ok && status == 234 && need > 0 && need <= 64 {
            entries.resize(need as usize, RM_PROCESS_INFO::default());
            count = need;
            status = RmGetList(
                handle,
                &mut need,
                &mut count,
                entries.as_mut_ptr(),
                &mut reason,
            );
        }
        ok = ok && status == 0;
        RmEndSession(handle);
        if !ok {
            return Err(DESKTOP.into());
        }
    }
    let self_pid = std::process::id();
    let active: Vec<&RM_PROCESS_INFO> = entries
        .iter()
        .take(count as usize)
        .filter(|e| e.Process.dwProcessId != 0 && e.Process.dwProcessId != self_pid)
        .collect();
    if active.len() == 1 {
        return Ok(active[0].Process.dwProcessId);
    }
    let codex: Vec<&RM_PROCESS_INFO> = active
        .into_iter()
        .filter(|e| {
            let len = e
                .strAppName
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(e.strAppName.len());
            String::from_utf16_lossy(&e.strAppName[..len])
                .to_ascii_lowercase()
                .contains("codex")
        })
        .collect();
    if codex.len() != 1 {
        return Err(DESKTOP.into());
    }
    Ok(codex[0].Process.dwProcessId)
}

#[derive(PartialEq, Clone, Debug)]
pub(super) struct Desktop {
    pub server: u32,
    pub server_start: u64,
    pub root: u32,
    pub exe: PathBuf,
}
#[cfg(not(test))]
mod native {
    use super::*;
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, GetLastError, ERROR_NO_MORE_FILES, HWND, INVALID_HANDLE_VALUE, LPARAM,
            WAIT_OBJECT_0,
        },
        System::{
            Diagnostics::ToolHelp::{
                CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
                TH32CS_SNAPPROCESS,
            },
            Threading::{
                OpenProcess, WaitForSingleObject, PROCESS_QUERY_LIMITED_INFORMATION,
                PROCESS_SYNCHRONIZE,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GetWindow, GetWindowLongW, GetWindowThreadProcessId, IsWindowVisible,
            PostMessageW, GWL_STYLE, GW_OWNER, WM_CLOSE, WS_DISABLED,
        },
    };

    const PACKAGE_FAMILY: &str = "OpenAI.Codex_2p2nqsd0c76g0";

    fn snapshot_parents() -> R<HashMap<u32, (u32, String)>> {
        let mut map = HashMap::new();
        // SAFETY: snapshot handle is owned until enumeration completes and dwSize is initialized.
        unsafe {
            let raw = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if raw == INVALID_HANDLE_VALUE {
                return Err(DESKTOP.into());
            }
            let _snapshot = OwnedHandle::from_raw_handle(raw);
            let mut entry: PROCESSENTRY32W = std::mem::zeroed();
            entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
            if Process32FirstW(raw, &mut entry) == 0 {
                return Err(DESKTOP.into());
            }
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|v| *v == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                map.insert(entry.th32ProcessID, (entry.th32ParentProcessID, name));
                if Process32NextW(raw, &mut entry) == 0 {
                    return if GetLastError() == ERROR_NO_MORE_FILES {
                        Ok(map)
                    } else {
                        Err(DESKTOP.into())
                    };
                }
            }
        }
    }

    fn open_query(pid: u32) -> R<OwnedHandle> {
        let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if h.is_null() {
            return Err(DESKTOP.into());
        }
        Ok(unsafe { OwnedHandle::from_raw_handle(h) })
    }

    fn has_arg(cmd: &str, token: &str) -> bool {
        let lower = cmd.to_ascii_lowercase();
        let needle = format!(" {token}");
        let mut start = 0;
        while let Some(pos) = lower[start..].find(&needle) {
            let rest = &lower[start + pos + needle.len()..];
            if token.ends_with('=')
                || rest.is_empty()
                || rest.starts_with(|c: char| c.is_whitespace())
            {
                return true;
            }
            start += pos + needle.len();
        }
        false
    }

    fn starts_with_ignore_case(path: &Path, prefix: &Path) -> bool {
        let p = path.to_string_lossy().to_ascii_lowercase();
        let mut pre = prefix.to_string_lossy().to_ascii_lowercase();
        if !pre.ends_with('\\') {
            pre.push('\\');
        }
        p.starts_with(&pre)
    }

    struct EnumCtx {
        pid: u32,
        hwnd: isize,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        let ctx = &mut *(lparam as *mut EnumCtx);
        let mut wpid = 0u32;
        if GetWindowThreadProcessId(hwnd, &mut wpid) != 0
            && wpid == ctx.pid
            && IsWindowVisible(hwnd) != 0
            && GetWindow(hwnd, GW_OWNER).is_null()
            && (GetWindowLongW(hwnd, GWL_STYLE) as u32 & WS_DISABLED) == 0
        {
            ctx.hwnd = hwnd as isize;
            return 0;
        }
        1
    }

    fn find_main_window(pid: u32) -> isize {
        let mut ctx = EnumCtx { pid, hwnd: 0 };
        unsafe {
            EnumWindows(Some(enum_proc), (&mut ctx as *mut EnumCtx) as LPARAM);
        }
        ctx.hwnd
    }

    // Restrict closing to the package that owns the exact writer. Never target by image name alone.
    fn inspect_sync(server: u32) -> R<(Desktop, isize)> {
        let my_sid = desktop::process_session_id(std::process::id()).ok_or(DESKTOP)?;
        let tree = snapshot_parents()?;
        let &(parent_pid, ref server_name) = tree.get(&server).ok_or(DESKTOP)?;
        if !server_name.eq_ignore_ascii_case("codex.exe") {
            return Err(DESKTOP.into());
        }
        let server_h = open_query(server)?;
        let server_cmd = desktop::query_command_line(server_h.as_raw_handle()).ok_or(DESKTOP)?;
        if desktop::codex_subcommand(&server_cmd) != Some("app-server") {
            return Err(DESKTOP.into());
        }
        let server_exe = desktop::query_image_path(server_h.as_raw_handle()).ok_or(DESKTOP)?;
        let server_start_ft =
            desktop::query_creation_time(server_h.as_raw_handle()).ok_or(DESKTOP)?;

        let mut root_pid = parent_pid;
        let mut root_h = open_query(root_pid)?;
        if desktop::process_session_id(root_pid) != Some(my_sid) {
            return Err(DESKTOP.into());
        }
        let mut root_start_ft =
            desktop::query_creation_time(root_h.as_raw_handle()).ok_or(DESKTOP)?;
        if root_start_ft > server_start_ft {
            return Err(DESKTOP.into());
        }
        let mut root_path = desktop::query_image_path(root_h.as_raw_handle()).ok_or(DESKTOP)?;
        let root_lower = root_path.to_string_lossy().to_ascii_lowercase();
        if !root_lower.ends_with(r"\app\chatgpt.exe") && !root_lower.ends_with(r"\app\codex.exe") {
            return Err(DESKTOP.into());
        }
        let family = desktop::query_package_family_name(root_h.as_raw_handle()).ok_or(DESKTOP)?;
        if !family.eq_ignore_ascii_case(PACKAGE_FAMILY) {
            return Err(DESKTOP.into());
        }

        for _ in 0..4 {
            let cmd = desktop::query_command_line(root_h.as_raw_handle()).ok_or(DESKTOP)?;
            if !has_arg(&cmd, "--type=") {
                break;
            }
            let &(next_pid, _) = tree.get(&root_pid).ok_or(DESKTOP)?;
            let next_h = open_query(next_pid)?;
            let next_path = desktop::query_image_path(next_h.as_raw_handle()).ok_or(DESKTOP)?;
            let next_start_ft =
                desktop::query_creation_time(next_h.as_raw_handle()).ok_or(DESKTOP)?;
            if !next_path
                .to_string_lossy()
                .eq_ignore_ascii_case(&root_path.to_string_lossy())
                || desktop::process_session_id(next_pid) != Some(my_sid)
                || next_start_ft > root_start_ft
            {
                return Err(DESKTOP.into());
            }
            root_pid = next_pid;
            root_h = next_h;
            root_path = next_path;
            root_start_ft = next_start_ft;
        }
        let final_cmd = desktop::query_command_line(root_h.as_raw_handle()).ok_or(DESKTOP)?;
        if has_arg(&final_cmd, "--type=") {
            return Err(DESKTOP.into());
        }
        let local = folder("LOCALAPPDATA")?;
        let prefix = local.join(r"OpenAI\Codex\bin");
        let prefix_prog = local.join(r"Programs\OpenAI\Codex\bin");
        let pkg_root = root_path.parent().and_then(Path::parent).ok_or(DESKTOP)?;
        if !starts_with_ignore_case(&server_exe, &prefix)
            && !starts_with_ignore_case(&server_exe, &prefix_prog)
            && !starts_with_ignore_case(&server_exe, pkg_root)
        {
            return Err(DESKTOP.into());
        }
        if !server_exe.is_absolute() || !server_exe.is_file() {
            return Err(DESKTOP.into());
        }
        let hwnd = find_main_window(root_pid);
        let server_start = desktop::filetime_to_unix_ms(server_start_ft);
        Ok((
            Desktop {
                server,
                server_start,
                root: root_pid,
                exe: server_exe,
            },
            hwnd,
        ))
    }

    async fn inspect(server: u32) -> R<(Desktop, isize)> {
        tokio::task::spawn_blocking(move || inspect_sync(server))
            .await
            .map_err(|_| DESKTOP)?
    }

    pub(super) async fn identify(server: u32) -> R<Desktop> {
        inspect(server).await.map(|(desktop, _)| desktop)
    }
    pub(super) async fn close(d: &Desktop, check: impl FnOnce() -> R<()>) -> R<()> {
        let mut handles = Vec::new();
        struct Guard(isize);
        impl Drop for Guard {
            fn drop(&mut self) {
                unsafe {
                    CloseHandle(self.0 as _);
                }
            }
        }
        for pid in [d.root, d.server] {
            let h = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
            if h.is_null() {
                return Err(DESKTOP.into());
            }
            handles.push(Guard(h as isize));
        }
        let (verified, hwnd) = inspect(d.server).await?;
        if &verified != d || hwnd == 0 {
            return Err(CLOSE.into());
        }
        check()?;
        let mut pid = 0u32;
        // Ask only this package's still-enabled main window to close normally.
        // A dialog, a changed process, or a refusal to exit cancels the switch.
        unsafe {
            let window = hwnd as *mut c_void;
            if GetWindowThreadProcessId(window, &mut pid) == 0
                || pid != d.root
                || GetWindowLongW(window, GWL_STYLE) as u32 & WS_DISABLED != 0
                || PostMessageW(window, WM_CLOSE, 0, 0) == 0
            {
                return Err(CLOSE.into());
            }
        }
        for _ in 0..80 {
            if handles
                .iter()
                .all(|h| unsafe { WaitForSingleObject(h.0 as _, 0) == WAIT_OBJECT_0 })
            {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Err(CLOSE.into())
    }
    pub(super) fn open(id: &str) -> R<()> {
        use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
        if !history::valid(id) {
            return Err(HISTORY.into());
        }
        let link: Vec<u16> = format!("codex://threads/{id}")
            .encode_utf16()
            .chain(Some(0))
            .collect();
        let r = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                windows_sys::w!("open"),
                link.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        };
        if r as isize <= 32 {
            return Err(OPEN.into());
        }
        Ok(())
    }
}
#[cfg(test)]
#[path = "test_desktop.rs"]
mod native;
pub(super) async fn identify(server: u32) -> R<Desktop> {
    native::identify(server).await
}
pub(super) async fn close(d: &Desktop, check: impl FnOnce() -> R<()>) -> R<()> {
    native::close(d, check).await
}
pub(super) fn open(id: &str) -> R<()> {
    native::open(id)
}
