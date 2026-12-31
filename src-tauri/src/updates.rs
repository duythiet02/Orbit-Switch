use super::*;
use semver::Version;
use std::{io::Write, time::Duration};

const LATEST: &str = "https://api.github.com/repos/duythiet02/Orbit-Switch/releases/latest";
const RELEASES: &str = "https://github.com/duythiet02/Orbit-Switch/releases/download";
const NETWORK: &str = "Không thể kết nối GitHub. Hãy thử lại sau.";
const INVALID: &str = "Không xác minh được bản cập nhật. Orbit chưa thay đổi.";
const WRITE: &str = "Không thể thay tệp Orbit. Kiểm tra quyền ghi và đóng các bản Orbit khác.";
const LIMIT: u64 = 128 * 1024 * 1024;
const REQUIRE_SIGNED: bool =
    matches!(option_env!("ORBIT_REQUIRE_SIGNED_UPDATES"), Some(v) if matches!(v.as_bytes(), b"1"));
pub(crate) static APP_CHANGE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) fn verify_authenticode(path: &Path) -> R<()> {
    use std::ffi::c_void;
    use std::os::windows::ffi::OsStrExt;
    #[repr(C)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }
    #[repr(C)]
    struct WintrustFileInfo {
        cb_struct: u32,
        pcwsz_file_path: *const u16,
        h_file: *mut c_void,
        pg_known_subject: *const Guid,
    }
    #[repr(C)]
    struct WintrustData {
        cb_struct: u32,
        p_policy_callback_data: *mut c_void,
        p_sip_client_data: *mut c_void,
        dw_ui_choice: u32,
        fdw_revocation_checks: u32,
        dw_union_choice: u32,
        p_file: *mut WintrustFileInfo,
        dw_state_action: u32,
        h_wvt_state_data: *mut c_void,
        pwsz_url_reference: *const u16,
        dw_prov_flags: u32,
        dw_ui_context: u32,
        p_signature_settings: *mut c_void,
    }
    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut c_void;
        fn FreeLibrary(h_lib_module: *mut c_void) -> i32;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }
    type FnWinVerifyTrust =
        unsafe extern "system" fn(*mut c_void, *const Guid, *mut WintrustData) -> i32;
    const WINTRUST_ACTION_GENERIC_VERIFY_V2: Guid = Guid {
        data1: 0x00AA_C56B,
        data2: 0xCD44,
        data3: 0x11D0,
        data4: [0x8C, 0xC2, 0x00, 0xC0, 0x4F, 0xC2, 0x95, 0xEE],
    };
    const WTD_UI_NONE: u32 = 2;
    const WTD_REVOKE_WHOLECHAIN: u32 = 1;
    const WTD_CHOICE_FILE: u32 = 1;
    const WTD_STATEACTION_VERIFY: u32 = 1;
    const WTD_STATEACTION_CLOSE: u32 = 2;
    const WTD_SAFER_FLAG: u32 = 0x100;

    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut file_info = WintrustFileInfo {
        cb_struct: std::mem::size_of::<WintrustFileInfo>() as u32,
        pcwsz_file_path: wide.as_ptr(),
        h_file: std::ptr::null_mut(),
        pg_known_subject: std::ptr::null(),
    };
    let mut data = WintrustData {
        cb_struct: std::mem::size_of::<WintrustData>() as u32,
        p_policy_callback_data: std::ptr::null_mut(),
        p_sip_client_data: std::ptr::null_mut(),
        dw_ui_choice: WTD_UI_NONE,
        fdw_revocation_checks: WTD_REVOKE_WHOLECHAIN,
        dw_union_choice: WTD_CHOICE_FILE,
        p_file: &mut file_info,
        dw_state_action: WTD_STATEACTION_VERIFY,
        h_wvt_state_data: std::ptr::null_mut(),
        pwsz_url_reference: std::ptr::null(),
        dw_prov_flags: WTD_SAFER_FLAG,
        dw_ui_context: 0,
        p_signature_settings: std::ptr::null_mut(),
    };
    // SAFETY: wintrust.dll is loaded for the duration of the verify and close calls,
    // and all pointers remain valid until WinVerifyTrust returns.
    unsafe {
        let lib = LoadLibraryW(windows_sys::w!("wintrust.dll"));
        if lib.is_null() {
            return Err(INVALID.into());
        }
        let proc = GetProcAddress(lib, c"WinVerifyTrust".as_ptr().cast());
        if proc.is_null() {
            FreeLibrary(lib);
            return Err(INVALID.into());
        }
        let verify: FnWinVerifyTrust = std::mem::transmute(proc);
        let status = verify(
            (-1isize) as *mut c_void,
            &WINTRUST_ACTION_GENERIC_VERIFY_V2,
            &mut data,
        );
        data.dw_state_action = WTD_STATEACTION_CLOSE;
        let _ = verify(
            (-1isize) as *mut c_void,
            &WINTRUST_ACTION_GENERIC_VERIFY_V2,
            &mut data,
        );
        FreeLibrary(lib);
        if status == 0 {
            Ok(())
        } else {
            Err(INVALID.into())
        }
    }
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}
#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

fn candidate(release: Release, current: &str) -> R<Option<(String, Asset)>> {
    let tag = release.tag_name;
    let version = Version::parse(tag.strip_prefix('v').ok_or(INVALID)?).map_err(|_| INVALID)?;
    let current = Version::parse(current).map_err(|_| INVALID)?;
    if release.draft
        || release.prerelease
        || !version.pre.is_empty()
        || !version.build.is_empty()
        || version <= current
    {
        return Ok(None);
    }
    let asset = release
        .assets
        .into_iter()
        .find(|a| a.name == "Orbit.exe")
        .ok_or(INVALID)?;
    if asset.browser_download_url != format!("{RELEASES}/{tag}/Orbit.exe")
        || !(1..=LIMIT).contains(&asset.size)
        || !asset
            .digest
            .as_deref()
            .and_then(|s| s.strip_prefix("sha256:"))
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        return Err(INVALID.into());
    }
    Ok(Some((tag, asset)))
}

fn client() -> R<reqwest::Client> {
    reqwest::Client::builder()
        .https_only(true)
        .user_agent(concat!("Orbit-Switch/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(10))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() < 5
                && matches!(
                    attempt.url().host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                attempt.follow()
            } else {
                attempt.stop()
            }
        }))
        .build()
        .map_err(|_| NETWORK.into())
}

async fn latest(client: &reqwest::Client) -> R<Option<(String, Asset)>> {
    let response = client
        .get(LATEST)
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|_| NETWORK)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(NETWORK.into());
    }
    candidate(
        response.json().await.map_err(|_| INVALID)?,
        env!("CARGO_PKG_VERSION"),
    )
}

#[tauri::command]
pub async fn check_update() -> R<Option<String>> {
    if cfg!(feature = "microsoft-store") {
        return Ok(None);
    }
    Ok(latest(&client()?).await?.map(|(tag, _)| tag))
}

fn validate(asset: &Asset, bytes: &[u8]) -> R<()> {
    let digest = format!("sha256:{:x}", Sha256::digest(bytes));
    if bytes.len() as u64 != asset.size
        || !bytes.starts_with(b"MZ")
        || !asset
            .digest
            .as_deref()
            .is_some_and(|d| d.eq_ignore_ascii_case(&digest))
    {
        return Err(INVALID.into());
    }
    Ok(())
}

fn replace(path: &Path, asset: &Asset, bytes: &[u8]) -> R<()> {
    validate(asset, bytes)?;
    let parent = path.parent().ok_or(WRITE)?;
    let mut staged = tempfile::NamedTempFile::new_in(parent).map_err(|_| WRITE)?;
    staged
        .write_all(bytes)
        .and_then(|_| staged.as_file().sync_all())
        .map_err(|_| WRITE)?;
    if REQUIRE_SIGNED {
        verify_authenticode(staged.path())?;
    }
    let backup = path.with_extension(format!("exe.v{}.previous", env!("CARGO_PKG_VERSION")));
    if backup.exists() || backup.is_symlink() {
        return Err("Tệp dự phòng đã tồn tại. Hãy di chuyển bản sao cũ rồi thử lại.".into());
    }
    fs::rename(path, &backup).map_err(|_| WRITE)?;
    if staged.persist_noclobber(path).is_err() {
        fs::rename(&backup, path).map_err(|_| {
            "Không khôi phục được Orbit. Hãy đổi tên bản sao .previous về tên tệp thực thi ban đầu."
        })?;
        return Err(WRITE.into());
    }
    Ok(())
}

#[tauri::command]
pub async fn install_update(app: tauri::AppHandle, tag: String) -> R<()> {
    if cfg!(feature = "microsoft-store") {
        return Err("Microsoft Store quản lý cập nhật cho phiên bản này.".into());
    }
    let _guard = APP_CHANGE
        .try_lock()
        .map_err(|_| "Đang xử lý tài khoản. Hãy đợi thao tác trước hoàn tất.")?;
    let client = client()?;
    let (latest_tag, asset) = latest(&client).await?.ok_or(INVALID)?;
    if tag != latest_tag {
        return Err("Phiên bản đã thay đổi. Hãy kiểm tra lại.".into());
    }
    let mut response = client
        .get(&asset.browser_download_url)
        .timeout(Duration::from_secs(180))
        .send()
        .await
        .map_err(|_| NETWORK)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(NETWORK.into());
    }
    let mut bytes = Vec::with_capacity(asset.size as usize);
    while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
        if bytes.len() + chunk.len() > asset.size as usize {
            return Err(INVALID.into());
        }
        bytes.extend_from_slice(&chunk);
    }
    tauri::async_runtime::spawn_blocking(move || {
        let path = env::current_exe().map_err(|_| WRITE)?;
        replace_and_launch(&path, &asset, &bytes)
    })
    .await
    .map_err(|_| WRITE)??;
    if let Some(router) = app.try_state::<router::RouterManager>() {
        router.stop_sync();
    }
    app.exit(0);
    Ok(())
}

fn replace_and_launch(path: &Path, asset: &Asset, bytes: &[u8]) -> R<()> {
    let old = fs::read(path).map_err(|_| WRITE)?;
    if old.len() > LIMIT as usize {
        return Err(WRITE.into());
    }
    let digest = format!("{:x}", Sha256::digest(&old));
    let version = env!("CARGO_PKG_VERSION");
    let backup = path.with_extension(format!("exe.v{version}.previous"));
    replace(path, asset, bytes)?;
    let started = std::process::Command::new(path)
        .arg("--orbit-updated")
        .arg(std::process::id().to_string())
        .arg(version)
        .arg(digest)
        .spawn();
    if started.is_err() {
        let mut restored = false;
        for attempt in 0..5 {
            if fs::rename(&backup, path).is_ok() {
                restored = true;
                break;
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(150));
            }
        }
        if !restored {
            return Err("Không khôi phục được Orbit. Hãy đổi tên bản sao .previous về tên tệp thực thi ban đầu.".into());
        }
        return Err(WRITE.into());
    }
    Ok(())
}

// Only a freshly launched, newer build may clean up the exact outgoing executable.
static PREVIOUS: std::sync::Mutex<Option<(PathBuf, String)>> = std::sync::Mutex::new(None);
const CLEANUP: &str =
    "Orbit đã cập nhật nhưng chưa xóa được tệp .previous. Hãy kiểm tra thư mục ứng dụng.";

pub fn wait_for_previous() {
    if cfg!(feature = "microsoft-store") {
        return;
    }
    use windows_sys::Win32::{
        Foundation::{CloseHandle, GetLastError, ERROR_INVALID_PARAMETER, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("--orbit-updated") {
        return;
    }
    let Some(pid) = args.next().and_then(|s| s.parse::<u32>().ok()) else {
        return;
    };
    let Some(version) = args.next().and_then(|s| Version::parse(&s).ok()) else {
        return;
    };
    let Some(hash) = args.next() else { return };
    if pid == 0
        || pid == std::process::id()
        || hash.len() != 64
        || !hash.bytes().all(|b| b.is_ascii_hexdigit())
        || version >= Version::parse(env!("CARGO_PKG_VERSION")).unwrap()
    {
        return;
    }
    let Ok(path) = env::current_exe() else { return };
    unsafe {
        let handle = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        let exited = if handle.is_null() {
            // A process that already exited no longer has a valid PID.
            GetLastError() == ERROR_INVALID_PARAMETER
        } else {
            let result = WaitForSingleObject(handle, 30000);
            CloseHandle(handle);
            result == WAIT_OBJECT_0
        };
        if !exited {
            use windows_sys::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING};
            MessageBoxW(std::ptr::null_mut(),windows_sys::w!("The previous Orbit process is still running or could not be checked. Close it and reopen Orbit."),windows_sys::w!("Orbit Switch"),MB_ICONWARNING);
            std::process::exit(1);
        }
    }
    *PREVIOUS.lock().unwrap() = Some((
        path.with_extension(format!("exe.v{version}.previous")),
        hash,
    ));
}

fn cleanup(path: &Path, digest: &str) -> R<()> {
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, SetFileInformationByHandle, DELETE, FILE_DISPOSITION_INFO,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_SHARE_READ,
    };
    // Hash and mark for deletion through the same open handle. Never follow
    // a replacement link or delete a different file at the same path.
    let mut file = match fs::OpenOptions::new()
        .read(true)
        .access_mode(FILE_GENERIC_READ | DELETE)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(CLEANUP.into()),
    };
    let meta = file.metadata().map_err(|_| CLEANUP)?;
    if !meta.is_file() || meta.file_attributes() & 0x400 != 0 || meta.len() > LIMIT {
        return Err(CLEANUP.into());
    }
    let mut hash = Sha256::new();
    let mut header = [0; 2];
    std::io::Read::read_exact(&mut file, &mut header).map_err(|_| CLEANUP)?;
    if &header != b"MZ" {
        return Err(CLEANUP.into());
    }
    hash.update(header);
    std::io::copy(&mut file, &mut hash).map_err(|_| CLEANUP)?;
    if !format!("{:x}", hash.finalize()).eq_ignore_ascii_case(digest) {
        return Err(CLEANUP.into());
    }
    let disposition = FILE_DISPOSITION_INFO { DeleteFile: true };
    let ok = unsafe {
        SetFileInformationByHandle(
            file.as_raw_handle(),
            FileDispositionInfo,
            (&disposition as *const FILE_DISPOSITION_INFO).cast(),
            std::mem::size_of_val(&disposition) as u32,
        )
    };
    if ok == 0 {
        return Err(CLEANUP.into());
    }
    Ok(())
}

#[tauri::command]
// Tell the UI which update channel owns this installation.
pub async fn finish_update() -> R<bool> {
    if cfg!(feature = "microsoft-store") {
        return Ok(true);
    }
    let previous = PREVIOUS.lock().map_err(|_| CLEANUP)?.take();
    if let Some((path, digest)) = previous {
        for attempt in 0..5 {
            let p = path.clone();
            let d = digest.clone();
            match tokio::task::spawn_blocking(move || cleanup(&p, &d))
                .await
                .map_err(|_| CLEANUP.to_owned())
                .and_then(|r| r)
            {
                Ok(()) => break,
                Err(error) if attempt == 4 => {
                    *PREVIOUS.lock().unwrap_or_else(|e| e.into_inner()) = Some((path, digest));
                    return Err(error);
                }
                Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "microsoft-store")]
    #[tokio::test]
    async fn store_build_uses_store_updates_only() {
        assert!(finish_update().await.unwrap());
        assert!(check_update().await.unwrap().is_none());
    }
    #[test]
    fn cleanup_checks_old_digest() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Orbit.exe.v0.6.5.previous");
        fs::write(&path, b"MZold").unwrap();
        assert!(cleanup(&path, "wrong").is_err());
        assert!(path.exists());
        cleanup(&path, &format!("{:x}", Sha256::digest(b"MZold"))).unwrap();
        assert!(!path.exists());
    }

    #[test]
    fn cleanup_never_deletes_a_locked_or_non_executable_file() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Orbit.exe.v0.6.5.previous");
        fs::write(&path, b"MZold").unwrap();
        let digest = format!("{:x}", Sha256::digest(b"MZold"));
        let locked = fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(&path)
            .unwrap();
        assert!(cleanup(&path, &digest).is_err());
        drop(locked);
        assert_eq!(fs::read(&path).unwrap(), b"MZold");
        fs::write(&path, b"data").unwrap();
        assert!(cleanup(&path, &format!("{:x}", Sha256::digest(b"data"))).is_err());
        assert!(path.exists());
    }

    #[test]
    fn failed_launch_restores_old_binary() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Orbit.exe");
        fs::write(&path, b"previous").unwrap();
        assert!(replace_and_launch(&path, &fixture().assets[0], b"MZok").is_err());
        assert_eq!(fs::read(path).unwrap(), b"previous");
    }

    fn fixture() -> Release {
        Release {
            tag_name: "v0.7.0".into(),
            draft: false,
            prerelease: false,
            assets: vec![Asset {
                name: "Orbit.exe".into(),
                size: 4,
                digest: Some(format!("sha256:{:x}", Sha256::digest(b"MZok"))),
                browser_download_url: format!("{RELEASES}/v0.7.0/Orbit.exe"),
            }],
        }
    }
    #[test]
    fn only_newer_stable_official_assets() {
        assert!(candidate(fixture(), "0.6.9").unwrap().is_some());
        assert!(candidate(fixture(), "0.7.0").unwrap().is_none());
        assert!(candidate(fixture(), "0.10.0").unwrap().is_none());
        let mut r = fixture();
        r.prerelease = true;
        assert!(candidate(r, "0.6.1").unwrap().is_none());
        let mut r = fixture();
        r.assets[0].browser_download_url = "https://example.org/Orbit.exe".into();
        assert!(candidate(r, "0.6.1").is_err());
        let mut r = fixture();
        r.assets[0].digest = None;
        assert!(candidate(r, "0.6.1").is_err());
    }
    #[test]
    fn replace_only_verified_bytes_and_preserve_previous() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Orbit.exe");
        fs::write(&path, b"previous").unwrap();
        let a = &fixture().assets[0];
        assert!(replace(&path, a, b"MZno").is_err());
        assert!(replace(&path, a, b"MZ").is_err());
        assert_eq!(fs::read(&path).unwrap(), b"previous");
        replace(&path, a, b"MZok").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"MZok");
        assert_eq!(
            fs::read(path.with_extension(format!("exe.v{}.previous", env!("CARGO_PKG_VERSION"))))
                .unwrap(),
            b"previous"
        );
        assert!(replace(&path, a, b"MZok").is_err());
    }
    #[test]
    fn verify_authenticode_rejects_unsigned_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unsigned.exe");
        fs::write(&path, b"MZnot-signed").unwrap();
        assert!(verify_authenticode(&path).is_err());
    }

    #[tokio::test]
    #[ignore = "reads public GitHub metadata only"]
    async fn live_github_metadata() {
        let client = client().unwrap();
        let release: Release = client
            .get(LATEST)
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(candidate(release, "0.0.0").unwrap().is_some());
    }
}
