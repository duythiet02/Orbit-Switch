//! Only compiled into the Rust test executable. The isolated test driver owns
//! the two disposable app-server processes, never a user's Desktop.
use super::*;
fn root() -> R<PathBuf> {
    let temp = folder("USERPROFILE")?;
    if env::var("ORBIT_RESUME_TEST").ok().as_deref() != Some("1")
        || temp != folder("LOCALAPPDATA")?
        || !temp.join("fixture").is_file()
    {
        return Err(DESKTOP.into());
    }
    Ok(temp)
}
pub(super) async fn identify(server: u32) -> R<Desktop> {
    let dir = root()?;
    if fs::read_to_string(dir.join("writer"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        != Some(server)
    {
        return Err(DESKTOP.into());
    }
    Ok(Desktop {
        server,
        server_start: 0,
        root: server,
        exe: folder("ORBIT_TEST_BINARY")?,
    })
}
pub(super) async fn close(d: &Desktop, check: impl FnOnce() -> R<()>) -> R<()> {
    check()?;
    let dir = root()?;
    fs::write(dir.join("close"), d.server.to_string()).map_err(|_| CLOSE)?;
    for _ in 0..100 {
        if dir.join("closed").exists() {
            return Ok(());
        }
        sleep(Duration::from_millis(120)).await
    }
    Err(CLOSE.into())
}
pub(super) fn open(id: &str) -> R<()> {
    fs::write(root()?.join("open"), id).map_err(|_| OPEN.into())
}
#[test]
#[ignore = "Launched in a temporary Windows profile by the UI smoke test"]
fn isolated_resume_window() {
    root().unwrap();
    crate::main();
}
#[test]
fn duplicate_blocked() {
    let tmp = tempfile::tempdir().unwrap();
    claim(tmp.path(), "one", "turn").unwrap();
    assert_eq!(claim(tmp.path(), "one", "turn").unwrap_err(), DUPLICATE);
    claim(tmp.path(), "two", "turn").unwrap();
    assert!(!available(&json!({"windows":[{"used":20},{"used":100}]})));
    assert!(!available(&json!({"windows":[]})));
    assert!(available(&json!({"windows":[{"used":0}]})));
}
