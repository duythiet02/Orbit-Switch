use super::*;
use semver::Version;
use std::{io::Write, time::Duration};

const LATEST: &str = "https://api.github.com/repos/duythiet02/Orbit-Switch/releases/latest";
const RELEASES: &str = "https://github.com/duythiet02/Orbit-Switch/releases/download";
const NETWORK: &str = "Không thể kết nối GitHub. Hãy thử lại sau.";
const INVALID: &str = "Không xác minh được bản cập nhật. Orbit chưa thay đổi.";
const WRITE: &str = "Không thể thay tệp Orbit. Kiểm tra quyền ghi và đóng các bản Orbit khác.";
const LIMIT: u64 = 128 * 1024 * 1024;
static INSTALL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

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
    Ok(latest(&client()?).await?.map(|(tag, _)| tag))
}

fn validate(asset: &Asset, bytes: &[u8]) -> R<()> {
    let digest = format!("sha256:{:x}", Sha256::digest(bytes));
    if bytes.len() as u64 != asset.size
        || !bytes.starts_with(b"MZ")
        || asset.digest.as_deref() != Some(&digest)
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
pub async fn install_update(tag: String) -> R<()> {
    let _guard = INSTALL.try_lock().map_err(|_| "Đang cập nhật Orbit…")?;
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
        replace(&path, &asset, &bytes)
    })
    .await
    .map_err(|_| WRITE)?
}

#[cfg(test)]
mod tests {
    use super::*;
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
