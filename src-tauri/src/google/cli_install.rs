use super::*;
use reqwest::{header, Client, StatusCode};
use sha2::{Digest, Sha512};
use std::io::{Seek, SeekFrom};
use std::sync::atomic::AtomicU64;

// Google windows_amd64 manifest, CLI 1.6.4. Update URL, size and digest together.
const URL: &str = "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.6.4-4620199824064512/windows-x64/cli_windows_x64.exe";
const SIZE: u64 = 335365632;
const HASH: &str = "23a63ac81eac53b55b62f41638b684a38c80a961a875999e71a14279e6e338582264a270c1fa09871006522839c3af8dd1e22a980f14e6e6728c90fced14bb2c";
const NETWORK: &str = "Không tải được Antigravity CLI từ Google. Kiểm tra kết nối rồi thử lại.";
const INVALID: &str = "Không xác minh được Antigravity CLI. Orbit đã dừng cài đặt.";
const DISK: &str =
    "Không lưu được Antigravity CLI. Kiểm tra quyền ghi và dung lượng trống rồi thử lại.";

// Downloads are independent of the account lock. Concurrent callers reuse
// the verified executable once it has been atomically published.
static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
pub(super) async fn ensure(progress: Option<&LoginChannel>) -> R<PathBuf> {
    if let Ok(path) = cli() {
        return Ok(path);
    }
    let _install = INSTALL.lock().await;
    if let Ok(path) = cli() {
        return Ok(path);
    }
    install(&data_dir()?, progress).await
}

fn validate(size: u64, hash: Sha512) -> R<()> {
    if size != SIZE || format!("{:x}", hash.finalize()) != HASH {
        return Err(INVALID.into());
    }
    Ok(())
}

const PARTS: u64 = 4;

async fn fetch(
    client: &Client,
    tmp: &tempfile::NamedTempFile,
    part: Option<u64>,
    downloaded: &AtomicU64,
    progress: Option<&LoginChannel>,
) -> R<()> {
    let mut request = client.get(URL);
    let mut file = tmp.reopen().map_err(|_| DISK)?;
    let mut length = SIZE;
    let mut expected = None;
    if let Some(i) = part {
        let start = SIZE * i / PARTS;
        let end = SIZE * (i + 1) / PARTS - 1;
        length = end - start + 1;
        file.seek(SeekFrom::Start(start)).map_err(|_| DISK)?;
        request = request.header(header::RANGE, format!("bytes={start}-{end}"));
        expected = Some(format!("bytes {start}-{end}/{SIZE}"));
    }
    let mut response = request.send().await.map_err(|_| NETWORK)?;
    if let Some(range) = expected {
        if response.status() != StatusCode::PARTIAL_CONTENT
            || response
                .headers()
                .get(header::CONTENT_RANGE)
                .and_then(|v| v.to_str().ok())
                != Some(range.as_str())
        {
            return Err(NETWORK.into());
        }
    } else if response.status() != StatusCode::OK {
        return Err(NETWORK.into());
    }
    if response.content_length().is_some_and(|n| n != length) {
        return Err(INVALID.into());
    }
    let mut remaining = length;
    while let Some(chunk) = response.chunk().await.map_err(|_| NETWORK)? {
        remaining = remaining.checked_sub(chunk.len() as u64).ok_or(INVALID)?;
        file.write_all(&chunk).map_err(|_| DISK)?;
        let n = chunk.len() as u64;
        let before = downloaded.fetch_add(n, Ordering::Relaxed);
        let percent = (before + n) * 100 / SIZE;
        if percent > before * 100 / SIZE {
            report(progress, "download", Some(percent));
        }
    }
    if remaining != 0 {
        return Err(NETWORK.into());
    }
    Ok(())
}

async fn install(dir: &Path, progress: Option<&LoginChannel>) -> R<PathBuf> {
    let bin = dir.join("bin");
    let dest = bin.join("agy.exe");
    fs::create_dir_all(&bin).map_err(|_| DISK)?;
    let tmp = tempfile::NamedTempFile::new_in(&bin).map_err(|_| DISK)?;
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .timeout(Duration::from_secs(900))
        .build()
        .map_err(|_| NETWORK)?;
    // Separate handles keep each write cursor independent. Drop them before retrying.
    let downloaded = AtomicU64::new(0);
    report(progress, "download", Some(0));
    let parts = (0..PARTS).map(|i| fetch(&client, &tmp, Some(i), &downloaded, progress));
    if let Err(error) = futures_util::future::try_join_all(parts).await {
        if error != NETWORK {
            return Err(error);
        }
        // Proxies may ignore Range. Start over with a single ordinary GET.
        tmp.as_file().set_len(0).map_err(|_| DISK)?;
        downloaded.store(0, Ordering::Relaxed);
        report(progress, "download", Some(0));
        fetch(&client, &tmp, None, &downloaded, progress).await?;
    }
    report(progress, "verify", None);
    tokio::task::spawn_blocking(move || {
        let mut hash = Sha512::new();
        let mut input = tmp.reopen().map_err(|_| DISK)?;
        let size = std::io::copy(&mut input, &mut hash).map_err(|_| DISK)?;
        drop(input);
        validate(size, hash)?;
        tmp.as_file().sync_all().map_err(|_| DISK)?;
        if let Err(err) = tmp.persist_noclobber(&dest) {
            let mut h = Sha512::new();
            let mut f = fs::File::open(&dest).map_err(|_| DISK)?;
            let sz = std::io::copy(&mut f, &mut h).map_err(|_| DISK)?;
            drop(f);
            if validate(sz, h).is_err() {
                err.file.persist(&dest).map_err(|_| DISK)?;
            }
        }
        Ok(dest)
    })
    .await
    .map_err(|_| DISK)?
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
    let exe = install(dir.path(), None).await.unwrap();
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
