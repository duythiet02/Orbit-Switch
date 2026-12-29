use super::*;
use std::io::Read;

pub(crate) fn executable() -> Option<PathBuf> {
    ["LOCALAPPDATA", "ProgramFiles", "ProgramFiles(x86)"]
        .iter()
        .filter_map(|key| {
            folder(key).ok().map(|root| {
                if *key == "LOCALAPPDATA" {
                    root.join("Programs")
                } else {
                    root
                }
            })
        })
        .map(|root| root.join("Antigravity/Antigravity.exe"))
        .find(|path| path.is_file())
}

// Desktop keeps the last username after logout. It is only a display hint.
// Never use it as a session identifier or as the owner of a quota reading.
#[derive(Deserialize)]
struct DesktopHint {
    #[serde(rename = "agy.onboarding.lastLoginUsername")]
    email: String,
}

fn read_hint(file: &Path) -> Option<String> {
    let input = fs::File::open(file).ok()?.take(8 * 1024 * 1024);
    let hint: DesktopHint = serde_json::from_reader(BufReader::new(input)).ok()?;
    let email = hint.email.trim().to_ascii_lowercase();
    (email_ok(&email)
        && email
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"@._+-".contains(&b)))
    .then_some(email)
}

pub(super) fn hint() -> Option<String> {
    read_hint(&folder("APPDATA").ok()?.join("Antigravity/app_storage.json"))
}

#[tauri::command]
pub async fn prepare_agy(progress: LoginChannel) -> R<()> {
    cli_install::ensure(Some(&progress)).await.map(|_| ())
}

#[tauri::command]
pub async fn desktop_status() -> R<Value> {
    let active = match cli() {
        Ok(path) => Some(status(&path).await?),
        Err(_) => None,
    };
    let last = if active.as_deref().is_some_and(|email| !email.is_empty()) {
        None
    } else {
        hint()
    };
    Ok(json!({"active":active, "hint":last}))
}

#[test]
fn desktop_hint_is_optional_and_only_reads_a_valid_address() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("app_storage.json");
    assert!(read_hint(&file).is_none());
    for raw in [
        "{",
        "{}",
        r#"{"agy.onboarding.lastLoginUsername":"invalid"}"#,
        r#"{"agy.onboarding.lastLoginUsername":"a@b.com<script>"}"#,
    ] {
        fs::write(&file, raw).unwrap();
        assert!(read_hint(&file).is_none());
    }
    fs::write(&file,r#"{"ignored":"wrong@example.com","agy.onboarding.lastLoginUsername":" Demo+Work@Example.com "}"#).unwrap();
    assert_eq!(read_hint(&file).as_deref(), Some("demo+work@example.com"));
}
