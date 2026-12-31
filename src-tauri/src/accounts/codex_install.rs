use super::*;
use sha2::{Digest, Sha256};

// Pin the standalone OpenAI Windows x64 release used by the login protocol.
const URL: &str = "https://github.com/openai/codex/releases/download/rust-v0.180.0/codex-x86_64-pc-windows-msvc.exe";
const HASH: &str = "1ced3037c27ab68bd7e53e7ef5801293fea743ec7474b6318d2788c8d0bbf9a2";
const SIZE: u64 = 412357936;
const NETWORK: &str = "Không tải được Codex CLI từ GitHub. Kiểm tra kết nối rồi đăng nhập lại.";
const DISK: &str = "Không thể lưu Codex CLI. Kiểm tra quyền ghi và dung lượng trống rồi thử lại.";
const INVALID: &str = "Codex CLI không khớp mã SHA-256. Orbit đã dừng cài đặt.";

pub(super) fn path(dir: &Path) -> PathBuf {
    dir.join("tools").join(HASH).join("codex.exe")
}

pub(super) fn verified(file: &Path) -> R<bool> {
    if file.is_symlink() {
        return Err(INVALID.into());
    }
    let mut input = match fs::File::open(file) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(_) => return Err(DISK.into()),
    };
    if input.metadata().map_err(|_| DISK)?.len() != SIZE {
        return Ok(false);
    }
    let mut hash = Sha256::new();
    std::io::copy(&mut input, &mut hash).map_err(|_| DISK)?;
    Ok(format!("{:x}", hash.finalize()) == HASH)
}

pub(super) async fn install(dir: &Path) -> R<PathBuf> {
    static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let _install = INSTALL.lock().await;
    let dest = path(dir);
    let cached = dest.clone();
    if tokio::task::spawn_blocking(move || verified(&cached))
        .await
        .map_err(|_| DISK)??
    {
        return Ok(dest);
    }
    let parent = dest.parent().ok_or(DISK)?;
    fs::create_dir_all(parent).map_err(|_| DISK)?;
    let mut temp = tempfile::NamedTempFile::new_in(parent).map_err(|_| DISK)?;
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(900))
        .redirect(reqwest::redirect::Policy::custom(|a| {
            if a.previous().len() < 4
                && matches!(
                    a.url().host_str(),
                    Some("release-assets.githubusercontent.com" | "objects.githubusercontent.com")
                )
            {
                a.follow()
            } else {
                a.stop()
            }
        }))
        .build()
        .map_err(|_| NETWORK)?
        .get(URL)
        .send()
        .await
        .map_err(|_| NETWORK)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(NETWORK.into());
    }
    let mut written = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
        written += chunk.len() as u64;
        if written > SIZE {
            return Err(INVALID.into());
        }
        temp.write_all(&chunk).map_err(|_| DISK)?;
    }
    if written != SIZE {
        return Err(NETWORK.into());
    }
    tokio::task::spawn_blocking(move || {
        temp.as_file().sync_all().map_err(|_| DISK)?;
        if !verified(temp.path())? {
            return Err(INVALID.into());
        }
        temp.persist(&dest).map_err(|_| DISK)?;
        Ok(dest)
    })
    .await
    .map_err(|_| DISK)?
}

#[cfg(test)]
#[tokio::test]
#[ignore = "Downloads the official Windows CLI into a temporary profile"]
async fn isolated_install_login() {
    const CHILD: &str = "ORBIT_TEST_CODEX_INSTALL_CHILD";
    if env::var_os(CHILD).is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let mut child = Command::new(env::current_exe().unwrap());
        for key in [
            "USERPROFILE",
            "LOCALAPPDATA",
            "APPDATA",
            "ProgramFiles",
            "ProgramFiles(x86)",
            "HOME",
            "PATH",
            CHILD,
        ] {
            child.env(key, tmp.path());
        }
        assert!(child
            .current_dir(tmp.path())
            .args([
                "--exact",
                "accounts::codex_install::isolated_install_login",
                "--ignored"
            ])
            .status()
            .unwrap()
            .success());
        return;
    }
    let root = folder(CHILD).unwrap();
    assert_eq!(root, folder("LOCALAPPDATA").unwrap());
    assert_eq!(root, folder("USERPROFILE").unwrap());
    assert!(find_cli("codex").is_none());
    let chrome = root.join("Google/Chrome/Application/chrome.exe");
    fs::create_dir_all(chrome.parent().unwrap()).unwrap();
    fs::write(&chrome, b"not executable").unwrap();
    // Windows may reset ProgramFiles when spawning a child process.
    env::set_var("ProgramFiles", &root);
    assert_eq!(google::chrome().unwrap(), chrome);
    fs::create_dir_all(root.join("Google/Chrome/User Data/Profile 7")).unwrap();
    let session = root.join(".codex/auth.json");
    fs::create_dir_all(session.parent().unwrap()).unwrap();
    fs::write(&session, b"{}").unwrap();
    let dir = root.join("OrbitDirect");
    let dest = path(&dir);
    let login =
        |profile: &str| login_account("codex".into(), profile.into(), String::new(), None, None);
    assert!(login("Profile 8").await.is_err());
    assert!(!dest.exists());
    fs::create_dir_all(dest.parent().unwrap()).unwrap();
    fs::write(&dest, b"incomplete").unwrap();
    assert!(!verified(&dest).unwrap());
    assert_eq!(
        login("Profile 7").await.unwrap_err(),
        "Không mở được Chrome"
    );
    assert!(verified(&dest).unwrap());
    let modified = fs::metadata(&dest).unwrap().modified().unwrap();
    assert_eq!(
        login("Profile 7").await.unwrap_err(),
        "Không mở được Chrome"
    );
    assert_eq!(fs::metadata(&dest).unwrap().modified().unwrap(), modified);
    assert_eq!(fs::read(&session).unwrap(), b"{}");
}
