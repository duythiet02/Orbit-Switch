//! Read the official agy status line in an isolated, non-prompting session.
//! The CLI may publish several incomplete frames before it knows the plan.
use super::{google_plan::normalize, *};
use std::{
    io::{self, Read, Write},
    os::windows::{
        ffi::OsStrExt,
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle, OwnedHandle},
    },
    ptr::null,
    time::Duration,
};
use tokio::{io::AsyncReadExt, net::windows::named_pipe::ServerOptions};
use windows_sys::Win32::System::{JobObjects::*, Threading::*};

fn pipe_name(id: &str) -> String {
    format!(r"\\.\pipe\orbit-google-plan-{id}")
}

#[derive(Deserialize)]
struct Line {
    email: String,
    plan_tier: String,
}

fn account_key(email: &str) -> String {
    format!("{:x}", Sha256::digest(email.trim().to_ascii_lowercase()))
}

// Called only by agy's session-local statusLine command. Do not persist stdin.
pub(crate) fn report(id: &str) {
    if id.len() != 24 || !id.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return;
    }
    let Ok(line) = serde_json::from_reader::<_, Line>(io::stdin().lock().take(256 * 1024)) else {
        return;
    };
    let Some(plan) = normalize(&line.plan_tier) else {
        return;
    };
    if let Ok(mut pipe) = fs::OpenOptions::new()
        .write(true)
        .security_qos_flags(windows_sys::Win32::Storage::FileSystem::SECURITY_IDENTIFICATION)
        .open(pipe_name(id))
    {
        let _ = writeln!(pipe, "{}:{plan}", account_key(&line.email));
    }
}

fn verified(message: &str, email: &str) -> Option<&'static str> {
    let (key, plan) = message.trim().split_once(':')?;
    if email.is_empty() || key != account_key(email) {
        return None;
    }
    normalize(plan)
}

// agy needs a real console, not redirected stdin/stdout. Give it a private
// invisible console and bind only this probe's process tree to a kill-on-close job.
fn launch(exe: &Path, cwd: &Path) -> io::Result<(OwnedHandle, OwnedHandle)> {
    let wide = |path: &Path| {
        path.as_os_str()
            .encode_wide()
            .chain([0])
            .collect::<Vec<_>>()
    };
    let exe = wide(exe);
    let cwd = wide(cwd);
    let mut args = "agy.exe --no-server --settings orbit.json\0"
        .encode_utf16()
        .collect::<Vec<_>>();
    let startup = STARTUPINFOW {
        cb: size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut info = PROCESS_INFORMATION::default();
    let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
    limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
    // SAFETY: all UTF-16 buffers are terminated and live through CreateProcessW.
    // Each successful handle is wrapped exactly once. Resume only after assignment.
    unsafe {
        let job = CreateJobObjectW(null(), null());
        if job.is_null() {
            return Err(io::Error::last_os_error());
        }
        let job = OwnedHandle::from_raw_handle(job);
        if SetInformationJobObject(
            job.as_raw_handle(),
            JobObjectExtendedLimitInformation,
            (&raw const limits).cast(),
            size_of_val(&limits) as u32,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        if CreateProcessW(
            exe.as_ptr(),
            args.as_mut_ptr(),
            null(),
            null(),
            0,
            CREATE_NO_WINDOW | CREATE_SUSPENDED,
            null(),
            cwd.as_ptr(),
            &startup,
            &mut info,
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let process = OwnedHandle::from_raw_handle(info.hProcess);
        let thread = OwnedHandle::from_raw_handle(info.hThread);
        if AssignProcessToJobObject(job.as_raw_handle(), process.as_raw_handle()) == 0 {
            let error = io::Error::last_os_error();
            TerminateProcess(process.as_raw_handle(), 1);
            return Err(error);
        }
        if ResumeThread(thread.as_raw_handle()) == u32::MAX {
            return Err(io::Error::last_os_error());
        }
        Ok((job, process))
    }
}

async fn probe(exe: &Path, helper: &Path, email: &str) -> io::Result<Option<&'static str>> {
    let dir = tempfile::Builder::new()
        .prefix("")
        .rand_bytes(24)
        .tempdir()?;
    let id = dir
        .path()
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or(io::ErrorKind::InvalidData)?;
    let helper = helper
        .to_str()
        .filter(|s| !s.contains(['%', '!', '"', '$', '`', '\r', '\n']))
        .ok_or(io::ErrorKind::InvalidInput)?;
    let settings = json!({"statusLine":{"type":"command",
        "command":format!(r#""{helper}" --orbit-plan-report={id}"#)}});
    fs::write(dir.path().join("orbit.json"), settings.to_string())?;
    let pipe = ServerOptions::new()
        .first_pipe_instance(true)
        .reject_remote_clients(true)
        .access_outbound(false)
        .create(pipe_name(id))?;
    let (job, process) = launch(exe, dir.path())?;
    struct Cleanup {
        job: Option<OwnedHandle>,
        process: Option<OwnedHandle>,
    }
    impl Drop for Cleanup {
        fn drop(&mut self) {
            drop(self.job.take());
            if let Some(p) = self.process.take() {
                unsafe {
                    WaitForSingleObject(p.as_raw_handle(), 2000);
                }
            }
        }
    }
    let _cleanup = Cleanup {
        job: Some(job),
        process: Some(process),
    };
    pipe.connect().await?;
    let mut message = String::new();
    pipe.take(128).read_to_string(&mut message).await?;
    Ok(verified(&message, email))
}

pub(super) async fn detect(exe: &Path, email: &str) -> Option<&'static str> {
    #[cfg(not(test))]
    let helper = env::current_exe().ok()?;
    #[cfg(test)]
    let helper = Path::new(env!("CARGO_MANIFEST_DIR")).join("target/release/orbit.exe");
    match tokio::time::timeout(Duration::from_secs(9), probe(exe, &helper, email)).await {
        Ok(Ok(plan)) => plan,
        Ok(Err(err)) => {
            eprintln!("Google plan probe: {:?}", err.kind());
            None
        }
        Err(_) => {
            eprintln!("Google plan probe timed out");
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn account_and_plan_must_match() {
        let key = account_key("Me@example.org");
        assert_eq!(
            verified(&format!("{key}:Google AI Pro"), "me@example.org"),
            Some("Pro")
        );
        assert_eq!(verified(&format!("{key}:Ultra"), "other@example.org"), None);
        assert_eq!(normalize("Antigravity Starter Quota"), Some("Free"));
        assert_eq!(normalize("Google AI Ultra"), Some("Ultra"));
        assert_eq!(normalize("free-tier"), None);
        assert_eq!(normalize(""), None);
    }
}
