//! Optional, per-account handling of the reviewed Antigravity welcome form.
//! Only called under the Google switch lock, after verifying the new identity.
use super::*;
use std::{collections::BTreeSet, time::Instant};
use windows::Win32::{
    Foundation::HWND,
    System::{Com::*, Variant::VARIANT},
    UI::Accessibility::*,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub(super) const REVIEW: &str =
    "Hãy kiểm tra màn hình chào trong Antigravity. Orbit chưa thể xác nhận để tiếp tục.";
const FILE: &str = "agy-welcome.dat";
const TITLE: &str = "Before you get started";
const BODY: &str = concat!(
    "Before you get started A few things to know and two settings to review. ",
    "Customize your setup Adjust preferences and agent behavior in Settings and add plugins from the Marketplace. ",
    "Antigravity doesn't show ads, and advertisers don't influence responses. ",
    "Know the security risks Automated safeguards help protect your conversations from unsafe or insecure content, ",
    "but agents still carry risks, including data exfiltration or unintended data exposure. ",
    "Verify agent actions Agents in Antigravity can act and make changes on your behalf. ",
    "Review and verify their actions before relying on the results."
);
const DATA: &str = "Help us improve Antigravity. Allow Google to collect and use your Interactions data, subject to the Google Antigravity Terms of Service and Google Privacy Policy. You can change this in Settings at any time.";
const NEWS: &str =
    "Stay up to date. Get emails with newsletters, tips, and other updates about Antigravity.";
const LINKS: [(&str, &str); 2] = [
    (
        "Google Antigravity Terms of Service",
        "https://antigravity.google/terms",
    ),
    (
        "Google Privacy Policy",
        "https://policies.google.com/privacy",
    ),
];

fn consent_id(email: &str) -> String {
    store::hash(&(email.to_ascii_lowercase(), BODY, DATA, NEWS, LINKS))
}

fn approved(dir: &Path) -> R<BTreeSet<String>> {
    Ok(load(&dir.join(FILE))?.unwrap_or_default())
}

pub(super) fn configure(dir: &Path, change: Option<bool>) -> R<bool> {
    let Some(enable) = change else {
        return Ok(!approved(dir)?.is_empty());
    };
    let mut saved = BTreeSet::new();
    if enable {
        let vault = read_agy_vault(dir)?;
        for card in read_book(dir)?.list {
            if switch_target(&vault, &card.email).is_ok() {
                saved.insert(consent_id(&card.email));
            }
        }
        if saved.len() < 2 {
            return Err(REVIEW.into());
        }
    }
    save(&dir.join(FILE), &saved)?;
    if saved != approved(dir)? {
        return Err(REVIEW.into());
    }
    Ok(enable)
}

fn normalize(text: &str) -> String {
    text.replace('’', "'")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Default)]
struct Form {
    checks: Vec<(String, bool)>,
    links: Vec<(String, String)>,
    buttons: Vec<String>,
}

impl Form {
    fn matches(&self, text: &str) -> bool {
        let full = format!("{BODY} {DATA} {NEWS} Continue");
        normalize(text) == full
            && self.buttons == ["Continue"]
            && self.checks.len() == 2
            && self.checks[0].0 == DATA
            && self.checks[0].1
            && self.checks[1].0 == NEWS
            && self.checks[1].1
            && self
                .links
                .iter()
                .map(|(name, url)| (name.as_str(), url.as_str()))
                .eq(LINKS)
    }
}

// An Electron window may contain embedded pages. Only the supervised hub's
// IPv4 loopback origin can host this form. No requests are made to the port.
fn owns_origin(url: &str, server: u32) -> bool {
    use windows_sys::Win32::NetworkManagement::IpHelper::*;
    let Some((port, _)) = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once('/'))
    else {
        return false;
    };
    let Ok(port) = port.parse::<u16>() else {
        return false;
    };
    if port == 0 || server == 0 {
        return false;
    }
    let mut bytes = 0;
    // SAFETY: the second call uses an aligned DWORD array large enough for
    // the entire response. MIB_TCPROW_OWNER_PID consists solely of DWORDs.
    unsafe {
        GetExtendedTcpTable(
            std::ptr::null_mut(),
            &mut bytes,
            0,
            2,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        );
        if !(4..=4 * 1024 * 1024).contains(&bytes) {
            return false;
        }
        let mut buf = vec![0u32; (bytes as usize).div_ceil(4)];
        if GetExtendedTcpTable(
            buf.as_mut_ptr().cast(),
            &mut bytes,
            0,
            2,
            TCP_TABLE_OWNER_PID_LISTENER,
            0,
        ) != 0
        {
            return false;
        }
        let count = buf[0] as usize;
        if count > (buf.len() - 1) * 4 / std::mem::size_of::<MIB_TCPROW_OWNER_PID>() {
            return false;
        }
        let rows =
            std::slice::from_raw_parts(buf[1..].as_ptr().cast::<MIB_TCPROW_OWNER_PID>(), count);
        rows.iter().any(|row| {
            row.dwOwningPid == server
                && row.dwLocalAddr.to_ne_bytes() == [127, 0, 0, 1]
                && u16::from_be(row.dwLocalPort as u16) == port
        })
    }
}

struct Search {
    pid: u32,
    windows: Vec<HWND>,
}

unsafe extern "system" fn enumerate(hwnd: *mut std::ffi::c_void, param: isize) -> i32 {
    // SAFETY: EnumWindows runs this synchronously with the Search below.
    let context = &mut *(param as *mut Search);
    let mut pid = 0;
    if GetWindowThreadProcessId(hwnd, &mut pid) != 0
        && pid == context.pid
        && IsWindowVisible(hwnd) != 0
        && GetWindow(hwnd, GW_OWNER).is_null()
    {
        context.windows.push(HWND(hwnd));
    }
    1
}

unsafe fn value(element: &IUIAutomationElement) -> Option<String> {
    let direct = element
        .GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId)
        .and_then(|p| p.CurrentValue())
        .ok()
        .filter(|v| !v.is_empty());
    direct
        .or_else(|| {
            element
                .GetCurrentPatternAs::<IUIAutomationLegacyIAccessiblePattern>(
                    UIA_LegacyIAccessiblePatternId,
                )
                .ok()?
                .CurrentValue()
                .ok()
        })
        .map(|s| s.to_string())
}

unsafe fn checked(e: &IUIAutomationElement) -> Option<bool> {
    Some(
        e.GetCurrentPatternAs::<IUIAutomationTogglePattern>(UIA_TogglePatternId)
            .ok()?
            .CurrentToggleState()
            .ok()?
            == ToggleState_On,
    )
}

unsafe fn visible(e: &IUIAutomationElement) -> Option<()> {
    (e.CurrentIsEnabled().ok()?.as_bool() && !e.CurrentIsOffscreen().ok()?.as_bool()).then_some(())
}

struct Modal {
    group: IUIAutomationElement,
    document: IUIAutomationElement,
    hwnd: HWND,
}

// Some Electron accessibility providers name the whole dialog, others
// expose only the title on the group and the body as static text.
unsafe fn locate(ui: &IUIAutomation2, pid: u32) -> Option<Option<Modal>> {
    let mut search = Search {
        pid,
        windows: Vec::new(),
    };
    if EnumWindows(Some(enumerate), (&mut search as *mut Search) as isize) == 0
        || search.windows.is_empty()
    {
        return None;
    }
    let title = ui
        .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(TITLE))
        .ok()?;
    let walker = ui.ControlViewWalker().ok()?;
    let mut found = None;
    for hwnd in search.windows {
        let root = ui.ElementFromHandle(hwnd).ok()?;
        let items = root.FindAll(TreeScope_Descendants, &title).ok()?;
        match items.Length().ok()? {
            0 => continue,
            1 if found.is_none() => (),
            _ => return None,
        }
        let mut node = items.GetElement(0).ok()?;
        let mut group = None;
        for _ in 0..24 {
            node = walker.GetParentElement(&node).ok()?;
            let ty = node.CurrentControlType().ok()?;
            if ty == UIA_DocumentControlTypeId {
                found = Some(Modal {
                    group: group.take()?,
                    document: node,
                    hwnd,
                });
                break;
            }
            if ty == UIA_GroupControlTypeId
                || ty == UIA_PaneControlTypeId
                || ty == UIA_WindowControlTypeId
            {
                let label = node.CurrentName().ok()?.to_string();
                if label.starts_with(TITLE) && group.is_none() {
                    group = Some(node.clone());
                }
            }
        }
        found.as_ref()?;
    }
    Some(found)
}

impl Modal {
    unsafe fn accept(
        &self,
        ui: &IUIAutomation2,
        owner: &desktop::AgyHotReload,
        source: &str,
        deadline: Instant,
    ) -> Option<()> {
        let (pid, server) = owner.trusted_hub()?;
        if !owns_origin(&value(&self.document)?, server) {
            return None;
        }
        visible(&self.group)?;
        let items = self
            .group
            .FindAll(TreeScope_Descendants, &ui.CreateTrueCondition().ok()?)
            .ok()?;
        let len = items.Length().ok()?;
        if !(5..=64).contains(&len) {
            return None;
        }
        let mut form = Form::default();
        let mut text = Vec::new();
        let mut button = None;
        let mut boxes = Vec::new();
        for i in 0..len {
            let item = items.GetElement(i).ok()?;
            let ty = item.CurrentControlType().ok()?;
            let name = normalize(&item.CurrentName().ok()?.to_string());
            if ty == UIA_CheckBoxControlTypeId {
                visible(&item)?;
                form.checks.push((name, checked(&item)?));
                boxes.push(item);
            } else if ty == UIA_ButtonControlTypeId {
                visible(&item)?;
                form.buttons.push(name);
                button = Some(item);
            } else if ty == UIA_HyperlinkControlTypeId {
                form.links.push((name, value(&item)?));
            } else if ty == UIA_TextControlTypeId {
                text.push(name);
            } else if item.CurrentIsKeyboardFocusable().ok()?.as_bool()
                || ty == UIA_DocumentControlTypeId
            {
                return None;
            }
        }
        let label = self.group.CurrentName().ok()?.to_string();
        let rendered = normalize(&text.join(" ")).replace(" .", ".");
        if !form.matches(&label)
            && !form.matches(&rendered)
            && !form.matches(&format!("{rendered} Continue"))
        {
            return None;
        }
        let button = button?;
        let invoke = button
            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
            .ok()?;
        let mut current = 0;
        if GetWindowThreadProcessId(self.hwnd.0, &mut current) == 0
            || current != pid
            || owner.trusted_hub()? != (pid, server)
            || !owns_origin(&value(&self.document)?, server)
            || button.CurrentName().ok()? != "Continue"
            || !checked(&boxes[0])?
            || !checked(&boxes[1])?
        {
            return None;
        }
        visible(&button)?;
        if Instant::now() >= deadline || !resume::welcome_enabled(source) {
            return None;
        }
        invoke.Invoke().ok()
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed after successful CoInitializeEx on this worker.
        unsafe { CoUninitialize() }
    }
}

fn monitor(owner: desktop::AgyHotReload, source: String, deadline: Instant) -> Option<()> {
    let (pid, _) = owner.trusted_hub()?;
    // SAFETY: all COM interfaces live and are dropped in the same MTA before
    // Apartment. UIA invocation never uses foreground focus or input injection.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apt = Apartment;
        let ui: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        ui.SetConnectionTimeout(800).ok()?;
        ui.SetTransactionTimeout(1100).ok()?;
        let observe_until = Instant::now() + Duration::from_secs(4);
        let mut sent = false;
        while Instant::now() < deadline {
            match locate(&ui, pid)? {
                Some(dialog) if !sent => {
                    dialog.accept(&ui, &owner, &source, deadline)?;
                    sent = true;
                }
                None if sent || Instant::now() >= observe_until => {
                    owner.trusted_hub()?;
                    return Some(());
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(450));
        }
        None
    }
}

pub(super) async fn after_switch(
    dir: &Path,
    owner: &desktop::AgyHotReload,
    source: &str,
    target: &str,
) -> R<()> {
    if !resume::welcome_enabled(source) {
        return Ok(());
    }
    let allowed = approved(dir)?;
    if !allowed.contains(&consent_id(source)) || !allowed.contains(&consent_id(target)) {
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let desktop = owner.clone();
    let source = source.to_owned();
    tokio::time::timeout(
        Duration::from_secs(12),
        tokio::task::spawn_blocking(move || monitor(desktop, source, deadline)),
    )
    .await
    .map_err(|_| REVIEW)?
    .map_err(|_| REVIEW)?
    .ok_or_else(|| REVIEW.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_form_requires_unchanged_options_copy_urls_and_action() {
        let mut form = Form {
            checks: vec![(DATA.into(), true), (NEWS.into(), true)],
            links: LINKS
                .iter()
                .map(|(label, url)| (label.to_string(), url.to_string()))
                .collect(),
            buttons: vec!["Continue".into()],
        };
        let label = format!("{BODY} {DATA} {NEWS} Continue");
        assert!(form.matches(&label.replace('\'', "’").replace("setup ", "setup\n")));
        assert!(!form.matches(&label.replace("Interactions", "other")));
        assert!(!form.matches("Before you get started Continue"));
        for i in 0..2 {
            form.checks[i].1 = false;
            assert!(!form.matches(&label));
            form.checks[i].1 = true;
            let url = std::mem::replace(&mut form.links[i].1, "https://example.org/".into());
            assert!(!form.matches(&label));
            form.links[i].1 = url;
        }
        form.checks.push(("new option".into(), true));
        assert!(!form.matches(&label));
        form.checks.pop();
        form.buttons.push("Allow".into());
        assert!(!form.matches(&label));
    }

    #[test]
    fn origin_matches_local_listener_and_exact_process() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/c/test", listener.local_addr().unwrap());
        let pid = std::process::id();
        assert!(owns_origin(&url, pid));
        assert!(!owns_origin(&url, pid + 1));
        assert!(!owns_origin(&url.replace("127.0.0.1", "example.com"), pid));
        assert!(!owns_origin(&url.replace("/c/", "@example.com/c/"), pid));
    }

    #[test]
    fn opt_in_is_bound_to_saved_sessions_and_can_be_revoked() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        assert!(!configure(dir, None).unwrap());
        assert!(configure(dir, Some(true)).is_err());
        let mut book = Book::default();
        let mut vault = AgySessionVault::default();
        for email in ["a@example.com", "b@example.com", "unsaved@example.com"] {
            card(&mut book.list, email);
            if !email.starts_with("unsaved") {
                vault.entries.insert(
                    email.into(),
                    AgySnapshot {
                        unified_session: Some(vec![1]),
                        ..Default::default()
                    },
                );
            }
        }
        save_book(dir, &book).unwrap();
        save_agy_vault(dir, &vault).unwrap();
        assert!(configure(dir, Some(true)).unwrap());
        let ids = approved(dir).unwrap();
        assert!(ids.contains(&consent_id("A@example.com")));
        assert!(!ids.contains(&consent_id("unsaved@example.com")));
        assert!(!ids.contains(&consent_id("future@example.com")));
        assert!(!configure(dir, Some(false)).unwrap());
        assert!(approved(dir).unwrap().is_empty());
    }
}
