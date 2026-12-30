//! Windows Credential Manager helper strictly scoped to official Antigravity CLI targets.
//! Only captures, restores, and deletes opaque credential blobs without inspecting or logging secrets.
use super::R;
use serde::{Deserialize, Serialize};
use std::ptr::null_mut;
use windows_sys::Win32::Security::Credentials::{
    CredDeleteW, CredFree, CredReadW, CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE,
    CRED_TYPE_GENERIC,
};

const AGY_TARGETS: &[&str] = &[
    "gemini:antigravity-unified",
    "gemini:antigravity",
    "antigravity-auth",
];

#[derive(Serialize, Deserialize, Clone, PartialEq)]
pub struct CredBlob {
    pub target: String,
    #[serde(default)]
    pub user_name: String,
    #[serde(default = "default_persist")]
    pub persist: u32,
    pub blob: Vec<u8>,
}

fn default_persist() -> u32 {
    CRED_PERSIST_LOCAL_MACHINE
}

fn wincred_disabled() -> bool {
    std::env::var("ORBIT_NO_WINCRED").is_ok_and(|v| v == "1")
}

pub fn target_allowed(target: &str) -> bool {
    AGY_TARGETS.contains(&target)
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

unsafe fn from_wide_ptr(ptr: *const u16) -> String {
    if ptr.is_null() {
        return String::new();
    }
    let mut len = 0usize;
    while *ptr.add(len) != 0 {
        len += 1;
    }
    let slice = std::slice::from_raw_parts(ptr, len);
    String::from_utf16_lossy(slice)
}

/// Capture live opaque generic credentials for allowlisted Antigravity CLI targets.
pub fn capture_agy_creds() -> Vec<CredBlob> {
    if wincred_disabled() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for target in AGY_TARGETS {
        let wide = to_wide(target);
        let mut cred_ptr: *mut CREDENTIALW = null_mut();
        let ok = unsafe { CredReadW(wide.as_ptr(), CRED_TYPE_GENERIC, 0, &mut cred_ptr) };
        if ok != 0 && !cred_ptr.is_null() {
            unsafe {
                let cred = &*cred_ptr;
                if cred.CredentialBlobSize > 0 && !cred.CredentialBlob.is_null() {
                    let blob = std::slice::from_raw_parts(
                        cred.CredentialBlob,
                        cred.CredentialBlobSize as usize,
                    )
                    .to_vec();
                    let user_name = from_wide_ptr(cred.UserName);
                    out.push(CredBlob {
                        target: (*target).to_owned(),
                        user_name,
                        persist: cred.Persist,
                        blob,
                    });
                }
                CredFree(cred_ptr.cast());
            }
        }
    }
    out
}

/// Restore opaque generic credentials for allowlisted Antigravity CLI targets.
pub fn restore_agy_creds(entries: &[CredBlob]) -> R<()> {
    if wincred_disabled() {
        return Ok(());
    }
    if entries.is_empty() {
        return Err("Bản lưu phiên trống.".into());
    }
    for entry in entries {
        if !target_allowed(&entry.target) {
            return Err(
                "Mục Windows Credential Manager không nằm trong danh sách cho phép.".into(),
            );
        }
        if entry.blob.is_empty() {
            return Err("Dữ liệu phiên trống.".into());
        }
        if entry.blob.len() > 2560 {
            return Err("Kích thước phiên vượt giới hạn.".into());
        }
        let mut target_w = to_wide(&entry.target);
        let mut user_w = to_wide(&entry.user_name);
        let mut blob_buf = entry.blob.clone();
        let blob_len: u32 = blob_buf
            .len()
            .try_into()
            .map_err(|_| "Kích thước phiên vượt giới hạn.")?;
        let persist = match entry.persist {
            0 => CRED_PERSIST_LOCAL_MACHINE,
            1..=3 => entry.persist,
            _ => return Err("Chế độ lưu Windows Credential Manager không hợp lệ.".into()),
        };
        let cred = CREDENTIALW {
            Flags: 0,
            Type: CRED_TYPE_GENERIC,
            TargetName: target_w.as_mut_ptr(),
            Comment: null_mut(),
            LastWritten: windows_sys::Win32::Foundation::FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            },
            CredentialBlobSize: blob_len,
            CredentialBlob: blob_buf.as_mut_ptr(),
            Persist: persist,
            AttributeCount: 0,
            Attributes: null_mut(),
            TargetAlias: null_mut(),
            UserName: if entry.user_name.is_empty() {
                null_mut()
            } else {
                user_w.as_mut_ptr()
            },
        };
        let ok = unsafe { CredWriteW(&cred, 0) };
        for b in &mut blob_buf {
            unsafe { std::ptr::write_volatile(b, 0) };
        }
        if ok == 0 {
            return Err("Không ghi được phiên vào Windows Credential Manager.".into());
        }
    }
    Ok(())
}

/// Remove only the local allowlisted Antigravity credential slots WITHOUT revoking the OAuth token remotely.
pub fn delete_agy_creds() {
    if wincred_disabled() {
        return;
    }
    for target in AGY_TARGETS {
        let wide = to_wide(target);
        unsafe {
            let _ = CredDeleteW(wide.as_ptr(), CRED_TYPE_GENERIC, 0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_allowlist_test() {
        assert!(target_allowed("gemini:antigravity-unified"));
        assert!(target_allowed("gemini:antigravity"));
        assert!(target_allowed("antigravity-auth"));
        assert!(!target_allowed("WindowsLive:target"));
        assert!(!target_allowed("gemini:other"));
        assert!(!target_allowed(""));
    }
}
