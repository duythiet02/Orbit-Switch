use super::*;
use std::{
    io::Write,
    ptr::{null, null_mut},
};
use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};

// User-scoped DPAPI: both the profile vault and undo snapshots contain secrets.
fn protect(data: &[u8], seal: bool) -> R<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: data.len().try_into().map_err(|_| "Dữ liệu quá lớn")?,
        pbData: data.as_ptr() as _,
    };
    let mut out = CRYPT_INTEGER_BLOB::default();
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &input,
                null(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &input,
                null_mut(),
                null(),
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        if ok == 0 {
            return Err("Windows không mở được kho dữ liệu của người dùng.".into());
        }
        let bytes = if out.cbData == 0 || out.pbData.is_null() {
            Vec::new()
        } else {
            std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec()
        };
        if !out.pbData.is_null() {
            LocalFree(out.pbData.cast());
        }
        Ok(bytes)
    }
}
pub fn load<T: serde::de::DeserializeOwned>(p: &Path) -> R<Option<T>> {
    match fs::read(p) {
        Ok(raw) => serde_json::from_slice(&protect(&raw, false)?)
            .map(Some)
            .map_err(|_| "Dữ liệu sao lưu không hợp lệ".into()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err("Không đọc được kho Orbit".into()),
    }
}
pub fn save(p: &Path, v: &impl Serialize) -> R<()> {
    let b = serde_json::to_vec(v).map_err(|_| "Lỗi đóng gói")?;
    write(p, Some(&protect(&b, true)?))
}
fn write(p: &Path, b: Option<&[u8]>) -> R<()> {
    let dir = p.parent().ok_or("Đường dẫn không hợp lệ")?;
    if let Some(data) = b {
        fs::create_dir_all(dir).map_err(|_| "Không tạo được thư mục")?;
        let mut f = tempfile::NamedTempFile::new_in(dir).map_err(|_| "Không tạo được file tạm")?;
        f.write_all(data)
            .and_then(|_| f.as_file().sync_all())
            .map_err(|_| "Không ghi được dữ liệu")?;
        f.persist(p)
            .map_err(|_| "Không thay được file. Hãy đóng ứng dụng liên quan.")?;
    } else if p.exists() {
        fs::remove_file(p).map_err(|_| "Không xóa được file")?;
    }
    Ok(())
}
pub type Files = Vec<Option<String>>;
pub fn read(paths: &[PathBuf]) -> R<Files> {
    paths
        .iter()
        .map(|p| {
            if p.is_symlink() {
                return Err("Orbit không ghi qua liên kết tượng trưng.".into());
            }
            match fs::read_to_string(p) {
                Ok(t) => Ok(Some(t)),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(_) => Err(format!("Không đọc được {}", p.display())),
            }
        })
        .collect()
}
pub fn hash(v: &(impl Serialize + ?Sized)) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).unwrap_or_default())
    )
}
#[derive(Serialize, Deserialize)]
pub struct Undo {
    paths: Vec<PathBuf>,
    before: Files,
    after: Vec<String>,
    #[serde(default)]
    at: u64,
    #[serde(default)]
    previous: Vec<Snapshot>,
}
#[derive(Serialize, Deserialize)]
struct Snapshot {
    at: u64,
    files: Files,
}
impl Undo {
    pub fn history(&self, app: &str) -> Vec<Value> {
        std::iter::once((self.at, &self.before))
            .chain(self.previous.iter().map(|s| (s.at, &s.files)))
            .map(|(at, f)| json!({"at":at,"state":config::status(app,f).ok()}))
            .collect()
    }
    pub fn version(&self, paths: &[PathBuf], now: &Files, index: usize) -> R<Files> {
        let first = self.restore(paths, now)?;
        if index == 0 {
            return Ok(first);
        }
        self.previous
            .get(index - 1)
            .filter(|s| s.files.len() == paths.len())
            .map(|s| s.files.clone())
            .ok_or("Không có phiên bản này".into())
    }
    pub fn restore(&self, paths: &[PathBuf], now: &Files) -> R<Files> {
        if paths != self.paths
            || now.len() != self.before.len()
            || now.len() != self.after.len()
            || now
                .iter()
                .enumerate()
                .any(|(i, v)| v != &self.before[i] && hash(v) != self.after[i])
        {
            return Err(
                "File đã được sửa bên ngoài Orbit. Đã chặn khôi phục để tránh mất dữ liệu.".into(),
            );
        }
        Ok(self.before.clone())
    }
}
pub fn commit(backup: &Path, paths: &[PathBuf], old: &Files, new: &Files) -> R<()> {
    if old == new {
        return Err("Cấu hình đã trùng với lựa chọn này.".into());
    }
    if &read(paths)? != old {
        return Err("File vừa thay đổi. Hãy tải lại.".into());
    }
    let mut previous = vec![];
    if let Some(last) = load::<Undo>(backup)? {
        if last.paths == paths {
            previous.push(Snapshot {
                at: last.at,
                files: last.before,
            });
            previous.extend(last.previous.into_iter().take(8));
        }
    }
    let prev_backup = fs::read(backup).ok();
    save(
        backup,
        &Undo {
            paths: paths.to_vec(),
            before: old.clone(),
            after: new.iter().map(hash).collect(),
            at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64,
            previous,
        },
    )?;
    for (i, p) in paths.iter().enumerate() {
        if old[i] == new[i] {
            continue;
        }
        let result = read(std::slice::from_ref(p)).and_then(|live| {
            if live[0] != old[i] {
                return Err("File vừa thay đổi. Kiểm tra lại bản sao lưu.".into());
            }
            write(p, new[i].as_deref().map(str::as_bytes))
        });
        if let Err(e) = result {
            let mut rollback_ok = true;
            for j in (0..i).rev() {
                if old[j] != new[j] {
                    match read(&paths[j..=j]) {
                        Ok(live) if live[0] == new[j] => {
                            if write(&paths[j], old[j].as_deref().map(str::as_bytes)).is_err() {
                                rollback_ok = false;
                            }
                        }
                        Ok(_) => {}
                        Err(_) => rollback_ok = false,
                    }
                }
            }
            if rollback_ok {
                let _ = write(backup, prev_backup.as_deref());
            }
            return Err(e);
        }
    }
    Ok(())
}
