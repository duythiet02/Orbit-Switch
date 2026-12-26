use super::*;
use sha2::{Digest, Sha512};

// Google windows_amd64 manifest, CLI 1.6.4. Update URL, size and digest together.
const URL: &str = "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.4-4620199824064512/windows-x64/cli_windows_x64.exe";
const SIZE: u64 = 335365632;
const HASH: &str = "23a63ac81eac53b55b62f41638b684a38c80a961a875999e71a14279e6e338582264a270c1fa09871006522839c3af8dd1e22a980f14e6e6728c90fced14bb2c";
const NETWORK: &str = "Không tải được Antigravity CLI từ Google. Kiểm tra kết nối rồi thử lại.";
const INVALID: &str = "Không xác minh được Antigravity CLI. Orbit đã dừng cài đặt.";
const DISK: &str =
    "Không lưu được Antigravity CLI. Kiểm tra quyền ghi và dung lượng trống rồi thử lại.";

// Called with the account lock held, before any session changes.
pub(super) async fn ensure() -> R<PathBuf> {
    if let Ok(path) = cli() {
        return Ok(path);
    }
    install(&data_dir()?).await
}

fn validate(size: u64, hash: Sha512) -> R<()> {
    if size != SIZE || format!("{:x}", hash.finalize()) != HASH {
        return Err(INVALID.into());
    }
    Ok(())
}

async fn install(dir: &Path) -> R<PathBuf> {
    let bin = dir.join("bin");
    let dest = bin.join("agy.exe");
    fs::create_dir_all(&bin).map_err(|_| DISK)?;
    let mut tmp = tempfile::NamedTempFile::new_in(&bin).map_err(|_| DISK)?;
    let mut response = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(900))
        .build()
        .map_err(|_| NETWORK)?
        .get(URL)
        .send()
        .await
        .map_err(|_| NETWORK)?;
    if response.status() != reqwest::StatusCode::OK {
        return Err(NETWORK.into());
    }
    if response.content_length().is_some_and(|n| n != SIZE) {
        return Err(INVALID.into());
    }
    let mut hash = Sha512::new();
    let mut size = 0;
    while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
        size += chunk.len() as u64;
        if size > SIZE {
            return Err(INVALID.into());
        }
        tmp.write_all(&chunk).map_err(|_| DISK)?;
        hash.update(&chunk);
    }
    validate(size, hash)?;
    tmp.as_file().sync_all().map_err(|_| DISK)?;
    tmp.persist_noclobber(&dest).map_err(|_| DISK)?;
    Ok(dest)
}

#[test]
fn rejects_truncated_or_corrupt_cli() {
    assert!(validate(0, Sha512::new()).is_err());
    assert!(validate(SIZE, Sha512::new()).is_err());
}

#[tokio::test]
#[ignore = "Downloads the official Windows CLI into a temporary folder"]
async fn isolated_download() {
    let dir = tempfile::tempdir().unwrap();
    let exe = install(dir.path()).await.unwrap();
    let out = Command::new(exe)
        .arg("--version")
        .current_dir(dir.path())
        .env("USERPROFILE", dir.path())
        .env("LOCALAPPDATA", dir.path())
        .env("HOME", dir.path())
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "1.6.4");
}
