//! Optional, per-account handling of the reviewed Antigravity welcome form.
//! Only called under the Google switch lock, after verifying the new identity.
use super::*;
use std::sync::atomic::AtomicU64;
use std::{collections::BTreeSet, time::Instant};
use tauri::Emitter;
use windows::Win32::{
    Foundation::HWND,
    System::{Com::*, Ole::SafeArrayDestroy, Variant::VARIANT},
    UI::Accessibility::*,
};
use windows_sys::Win32::UI::WindowsAndMessaging::*;

pub(super) const REVIEW: &str =
    "Hãy kiểm tra màn hình chào trong Antigravity. Orbit chưa thể xác nhận để tiếp tục.";
const FILE: &str = "agy-welcome.dat";
const TITLE: &str = "Before you get started";
const OBSERVE_FOR: Duration = Duration::from_secs(8);
const OBSERVE_AFTER_CLICK: Duration = Duration::from_secs(4);
const WATCH_LIMIT: Duration = Duration::from_secs(22);
// The supervised hub can take a full credentials refresh cycle to render
// the incoming account, even after the CLI already reports the new one.
const STOP_OBSERVE_FOR: Duration = Duration::from_secs(40);
const STOP_WATCH_LIMIT: Duration = Duration::from_secs(60);
const ACTIVATE_FOR: Duration = Duration::from_secs(4);
const POLL: Duration = Duration::from_millis(450);
const SETTLE_FOR: Duration = Duration::from_secs(2);
// The outgoing page and the newly loaded account may each have their own form.
const MAX_FORMS: usize = 2;
const FOLLOW_FOR: Duration = Duration::from_secs(15 * 60);
static FOLLOW_GENERATION: AtomicU64 = AtomicU64::new(0);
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

pub(super) fn consent_status(dir: &Path) -> R<(bool, usize)> {
    let allowed = approved(dir)?;
    let enabled = !allowed.is_empty();
    if !enabled {
        return Ok((false, 0));
    }
    let vault = read_agy_vault(dir)?;
    let uncovered = read_book(dir)?
        .list
        .into_iter()
        .filter(|card| switch_target(&vault, &card.email).is_ok())
        .filter(|card| !allowed.contains(&consent_id(&card.email)))
        .count();
    Ok((true, uncovered))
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

#[derive(Clone, Default)]
struct Form {
    checks: Vec<(String, bool)>,
    links: Vec<(String, String)>,
    buttons: Vec<String>,
}

fn checkbox_label_ok(label: &str, expected: &str) -> bool {
    if label.is_empty() || label == expected {
        return true;
    }
    if let Some((head, _)) = expected.split_once('.') {
        let head = head.trim();
        if label == head || label == format!("{head}.") {
            return true;
        }
    }
    false
}

fn norm_url(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

impl Form {
    fn matches(&self, text: &str) -> bool {
        let full = format!("{BODY} {DATA} {NEWS} Continue");
        normalize(text) == full
            && self.buttons == ["Continue"]
            && self.checks.len() == 2
            && checkbox_label_ok(&self.checks[0].0, DATA)
            && self.checks[0].1
            && checkbox_label_ok(&self.checks[1].0, NEWS)
            && self.checks[1].1
            && self
                .links
                .iter()
                .map(|(name, url)| (name.as_str(), norm_url(url)))
                .eq(LINKS.iter().map(|(name, url)| (*name, norm_url(url))))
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
    if owned_window(HWND(hwnd), context.pid) {
        context.windows.push(HWND(hwnd));
    }
    1
}

unsafe fn windows_for(pid: u32) -> Option<Vec<HWND>> {
    let mut search = Search {
        pid,
        windows: Vec::new(),
    };
    (EnumWindows(Some(enumerate), (&mut search as *mut Search) as isize) != 0
        && !search.windows.is_empty())
    .then_some(search.windows)
}

unsafe fn owned_window(hwnd: HWND, pid: u32) -> bool {
    let mut actual = 0;
    GetWindowThreadProcessId(hwnd.0, &mut actual) != 0
        && actual == pid
        && IsWindowVisible(hwnd.0) != 0
        && GetWindow(hwnd.0, GW_OWNER).is_null()
}

unsafe fn in_front(hwnd: HWND, pid: u32) -> bool {
    owned_window(hwnd, pid) && IsIconic(hwnd.0) == 0 && GetForegroundWindow() == hwnd.0
}

// Request foreground once per switch. Never emulate keyboard or mouse input,
// attach input queues or keep taking focus back from the user.
unsafe fn activate(
    ui: &IUIAutomation2,
    hwnd: HWND,
    pid: u32,
    deadline: Instant,
    valid: impl Fn() -> bool,
) -> bool {
    let end = deadline.min(Instant::now() + ACTIVATE_FOR);
    let mut restored = false;
    let mut requested = None;
    let mut focused = false;
    while Instant::now() < end && valid() && owned_window(hwnd, pid) {
        if in_front(hwnd, pid) {
            return true;
        }
        if IsIconic(hwnd.0) != 0 {
            if !restored {
                if ShowWindowAsync(hwnd.0, SW_RESTORE) == 0 {
                    return false;
                }
                restored = true;
            }
        } else if let Some(at) = requested {
            if !focused && Instant::now() >= at + POLL {
                // A foreground request may have been declined. Ask only the
                // verified top-level window for focus, never a text field.
                if let Ok(root) = ui.ElementFromHandle(hwnd) {
                    if Instant::now() < end && valid() && owned_window(hwnd, pid) {
                        let _ = root.SetFocus();
                    }
                }
                focused = true;
            }
        } else {
            requested = Some(Instant::now());
            SetForegroundWindow(hwnd.0);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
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

unsafe fn visible(e: &IUIAutomationElement, minimized: bool) -> Option<()> {
    let enabled = e.CurrentIsEnabled().ok()?.as_bool();
    let on_screen = minimized || !e.CurrentIsOffscreen().ok()?.as_bool();
    (enabled && on_screen).then_some(())
}

unsafe fn is_ancestor(
    ui: &IUIAutomation2,
    walker: &IUIAutomationTreeWalker,
    ancestor: &IUIAutomationElement,
    candidate: &IUIAutomationElement,
) -> Option<bool> {
    let anc_id = FormId::read(ancestor)?;
    let mut cur = candidate.clone();
    for _ in 0..24 {
        let Ok(parent) = walker.GetParentElement(&cur) else {
            return Some(false);
        };
        let pid = FormId::read(&parent)?;
        if anc_id.matches(ui, &pid)? {
            return Some(true);
        }
        cur = parent;
    }
    Some(false)
}

unsafe fn looks_like_welcome_wrapper(
    ui: &IUIAutomation2,
    node: &IUIAutomationElement,
    minimized: bool,
) -> bool {
    let Ok(doc_cond) = ui.CreatePropertyCondition(
        UIA_ControlTypePropertyId,
        &VARIANT::from(UIA_DocumentControlTypeId.0),
    ) else {
        return false;
    };
    if node
        .FindFirst(TreeScope_Descendants, &doc_cond)
        .ok()
        .is_some()
    {
        return false;
    }
    let Ok(btn_cond) = ui.CreatePropertyCondition(
        UIA_ControlTypePropertyId,
        &VARIANT::from(UIA_ButtonControlTypeId.0),
    ) else {
        return false;
    };
    let Ok(chk_cond) = ui.CreatePropertyCondition(
        UIA_ControlTypePropertyId,
        &VARIANT::from(UIA_CheckBoxControlTypeId.0),
    ) else {
        return false;
    };
    let Ok(chks) = node.FindAll(TreeScope_Descendants, &chk_cond) else {
        return false;
    };
    if chks.Length().unwrap_or(0) != 2 {
        return false;
    }
    let Ok(btns) = node.FindAll(TreeScope_Descendants, &btn_cond) else {
        return false;
    };
    if btns.Length().unwrap_or(0) != 1 {
        return false;
    }
    btns.GetElement(0).ok().is_some_and(|b| {
        b.CurrentName().ok().is_some_and(|n| n == "Continue") && visible(&b, minimized).is_some()
    })
}

#[allow(non_upper_case_globals)]
fn unexpected_interactive_control(ty: UIA_CONTROLTYPE_ID, focusable: bool) -> bool {
    // Chromium exposes the three static setup and safety notices as a list.
    // Do not accept a selectable list, a focusable row or a nested action.
    if matches!(ty, UIA_ListControlTypeId | UIA_ListItemControlTypeId) {
        return focusable;
    }
    matches!(
        ty,
        UIA_DocumentControlTypeId
            | UIA_EditControlTypeId
            | UIA_ComboBoxControlTypeId
            | UIA_MenuItemControlTypeId
            | UIA_RadioButtonControlTypeId
            | UIA_SliderControlTypeId
            | UIA_SpinnerControlTypeId
            | UIA_TabControlTypeId
            | UIA_TabItemControlTypeId
            | UIA_TreeControlTypeId
            | UIA_TreeItemControlTypeId
            | UIA_DataGridControlTypeId
            | UIA_SplitButtonControlTypeId
    )
}

struct Modal {
    group: IUIAutomationElement,
    document: IUIAutomationElement,
    hwnd: HWND,
}

fn task_route(url: &str) -> Option<&str> {
    let (_, path) = url.strip_prefix("http://127.0.0.1:")?.split_once('/')?;
    let id = path.split(['?', '#']).next()?.strip_prefix("c/")?;
    (uuid::Uuid::parse_str(id).ok()?.to_string() == id).then_some(id)
}

fn matches_page(url: &str, server: u32, task: Option<&str>) -> bool {
    owns_origin(url, server) && task.is_none_or(|id| task_route(url) == Some(id))
}

// Desktop can present onboarding at the hub root before routing to /c/<id>.
// This exception is for the reviewed form only, never for declaring the task ready.
fn matches_welcome_page(url: &str, server: u32, task: Option<&str>) -> bool {
    let at_root = url
        .strip_prefix("http://127.0.0.1:")
        .and_then(|s| s.split_once('/'))
        .is_some_and(|(_, path)| path.split(['?', '#']).next() == Some(""));
    matches_page(url, server, if at_root { None } else { task })
}

unsafe fn composer_visible(ui: &IUIAutomation2, doc: &IUIAutomationElement) -> Option<()> {
    let name = ui
        .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from("Message input"))
        .ok()?;
    let edit = doc.FindFirst(TreeScope_Descendants, &name).ok()?;
    // The paused task can temporarily disable input while Stop runs.
    // Never read a draft or attempt to send text through the composer.
    let kind = edit.CurrentControlType().ok()?;
    ((kind == UIA_ComboBoxControlTypeId || kind == UIA_EditControlTypeId)
        && !edit.CurrentIsOffscreen().ok()?.as_bool())
    .then_some(())
}

unsafe fn hub_document(
    ui: &IUIAutomation2,
    root: &IUIAutomationElement,
    server: u32,
    task: Option<&str>,
) -> Option<IUIAutomationElement> {
    let documents = ui
        .CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_DocumentControlTypeId.0),
        )
        .ok()?;
    let docs = root.FindAll(TreeScope_Descendants, &documents).ok()?;
    let mut found = None;
    for i in 0..docs.Length().ok()? {
        let doc = docs.GetElement(i).ok()?;
        if value(&doc).is_some_and(|url| matches_page(&url, server, task)) {
            if found.is_some() {
                return None;
            }
            found = Some(doc);
        }
    }
    found
}

// A minimized Electron window may have no accessible document until restored.
// With multiple windows never guess which one holds the stopped conversation.
unsafe fn switch_window(
    ui: &IUIAutomation2,
    pid: u32,
    server: u32,
    task: Option<&str>,
) -> Option<HWND> {
    let windows = windows_for(pid)?;
    if let [only] = windows.as_slice() {
        return Some(*only);
    }
    let mut matched = None;
    for hwnd in windows {
        let root = ui.ElementFromHandle(hwnd).ok()?;
        if hub_document(ui, &root, server, task).is_some() {
            if matched.is_some() {
                return None;
            }
            matched = Some(hwnd);
        }
    }
    matched
}

// Some Electron accessibility providers name the whole dialog, others
// expose only the title on the group and the body as static text.
unsafe fn locate(
    ui: &IUIAutomation2,
    hwnd: HWND,
    server: u32,
    task: Option<&str>,
) -> Option<Option<Modal>> {
    let title = ui
        .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(TITLE))
        .ok()?;
    let walker = ui.ControlViewWalker().ok()?;
    let minimized = IsIconic(hwnd.0) != 0;
    let root = ui.ElementFromHandle(hwnd).ok()?;
    let items = root.FindAll(TreeScope_Descendants, &title).ok()?;
    let start = match items.Length().ok()? {
        0 => {
            // A blank shell, stale tab or other task is not a ready conversation.
            let doc = hub_document(ui, &root, server, task)?;
            visible(&doc, minimized)?;
            if task.is_some() {
                composer_visible(ui, &doc)?;
            }
            return Some(None);
        }
        1 => items.GetElement(0).ok()?,
        2 => {
            // React/Electron dialogs can expose TITLE on both role=dialog and its <h2>.
            // Accept only when one is a strict ancestor of the other, selecting the inner node.
            let first = items.GetElement(0).ok()?;
            let second = items.GetElement(1).ok()?;
            if is_ancestor(ui, &walker, &first, &second)? {
                second
            } else if is_ancestor(ui, &walker, &second, &first)? {
                first
            } else {
                return None;
            }
        }
        _ => return None,
    };
    let mut node = start;
    let mut named_group = None;
    let mut fallback_group = None;
    for _ in 0..24 {
        node = walker.GetParentElement(&node).ok()?;
        let ty = node.CurrentControlType().ok()?;
        if ty == UIA_DocumentControlTypeId {
            let chosen = named_group.take().or_else(|| fallback_group.take())?;
            return Some(Some(Modal {
                group: chosen,
                document: node,
                hwnd,
            }));
        }
        if ty == UIA_GroupControlTypeId
            || ty == UIA_PaneControlTypeId
            || ty == UIA_WindowControlTypeId
            || ty == UIA_CustomControlTypeId
        {
            let label = node.CurrentName().ok()?.to_string();
            if label.starts_with(TITLE) && named_group.is_none() {
                named_group = Some(node.clone());
            } else if fallback_group.is_none() && looks_like_welcome_wrapper(ui, &node, minimized) {
                fallback_group = Some(node.clone());
            }
        }
    }
    None
}

impl Modal {
    unsafe fn verified_button(
        &self,
        ui: &IUIAutomation2,
        owner: &desktop::AgyHotReload,
        task: Option<&str>,
    ) -> Option<IUIAutomationInvokePattern> {
        let (pid, server) = owner.trusted_hub()?;
        if !matches_welcome_page(&value(&self.document)?, server, task) {
            return None;
        }
        let minimized = IsIconic(self.hwnd.0) != 0;
        visible(&self.group, minimized)?;
        let items = self
            .group
            .FindAll(TreeScope_Descendants, &ui.CreateTrueCondition().ok()?)
            .ok()?;
        let len = items.Length().ok()?;
        if !(5..=160).contains(&len) {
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
                visible(&item, minimized)?;
                form.checks.push((name, checked(&item)?));
                boxes.push(item);
            } else if ty == UIA_ButtonControlTypeId {
                visible(&item, minimized)?;
                form.buttons.push(name);
                button = Some(item);
            } else if ty == UIA_HyperlinkControlTypeId {
                form.links.push((name, value(&item)?));
            } else if ty == UIA_TextControlTypeId {
                text.push(name);
            } else if unexpected_interactive_control(
                ty,
                item.CurrentIsKeyboardFocusable().ok()?.as_bool(),
            ) {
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
            || !matches_welcome_page(&value(&self.document)?, server, task)
            || button.CurrentName().ok()? != "Continue"
            || !checked(&boxes[0])?
            || !checked(&boxes[1])?
        {
            return None;
        }
        visible(&button, minimized)?;
        Some(invoke)
    }
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        // SAFETY: constructed after successful CoInitializeEx on this worker.
        unsafe { CoUninitialize() }
    }
}

struct FormId(*mut SAFEARRAY);

impl FormId {
    unsafe fn read(group: &IUIAutomationElement) -> Option<Self> {
        let raw = group.GetRuntimeId().ok()?;
        (!raw.is_null()).then(|| Self(raw))
    }

    unsafe fn matches(&self, ui: &IUIAutomation2, other: &Self) -> Option<bool> {
        Some(ui.CompareRuntimeIds(self.0, other.0).ok()?.as_bool())
    }
}

impl Drop for FormId {
    fn drop(&mut self) {
        // SAFETY: GetRuntimeId transfers one SAFEARRAY to its caller. FormId
        // is never cloned and is dropped before the COM apartment closes.
        unsafe {
            let _ = SafeArrayDestroy(self.0);
        }
    }
}

#[derive(Default)]
struct Watch {
    pending: bool,
    clear_since: Option<Instant>,
    last_click: Option<Instant>,
}

impl Watch {
    fn needs_verification(&mut self, already_handled: bool, presses: usize) -> bool {
        self.clear_since = None;
        if already_handled {
            return false;
        }
        self.pending = true;
        presses < MAX_FORMS
    }

    fn clicked(&mut self, now: Instant) {
        self.pending = false;
        self.clear_since = None;
        self.last_click = Some(now);
    }

    fn cleared(&mut self, now: Instant, observe_until: Instant) -> bool {
        // Closing the outgoing form can briefly expose the old page before
        // Desktop reloads. After a click, require both OBSERVE_AFTER_CLICK
        // since the last click and SETTLE_FOR of continuous absence starting
        // no earlier than that floor (or observe_until if nothing was clicked).
        let floor = match self.last_click {
            Some(at) => at + OBSERVE_AFTER_CLICK,
            None => observe_until,
        };
        if self.pending || now < floor {
            self.clear_since = None;
            return false;
        }
        let since = *self.clear_since.get_or_insert(now);
        now.duration_since(since) >= SETTLE_FOR
    }
}

fn monitor(
    owner: desktop::AgyHotReload,
    source: String,
    target: String,
    deadline: Instant,
    previous_presses: usize,
    task: Option<String>,
) -> Option<usize> {
    let (pid, server) = owner.trusted_hub()?;
    let valid = || {
        owner.trusted_hub() == Some((pid, server))
            && resume::welcome_active_for(&source, &target)
            && !desktop::login_in_progress()
    };
    // SAFETY: all COM interfaces live and are dropped in the same MTA before
    // Apartment. Only the verified Desktop window can receive focus.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apt = Apartment;
        let ui: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        ui.SetConnectionTimeout(800).ok()?;
        ui.SetTransactionTimeout(1100).ok()?;
        let hwnd = switch_window(&ui, pid, server, task.as_deref())?;
        if !activate(&ui, hwnd, pid, deadline, valid) {
            return None;
        }
        let observe_until = Instant::now()
            + if task.is_some() {
                STOP_OBSERVE_FOR
            } else {
                OBSERVE_FOR
            };
        let mut watch = Watch::default();
        let mut handled: Vec<FormId> = Vec::new();
        let mut verified_at: Option<Instant> = None;
        while Instant::now() < deadline {
            if !valid() || !owned_window(hwnd, pid) {
                return None;
            }
            if !in_front(hwnd, pid) {
                watch.clear_since = None;
                std::thread::sleep(POLL);
                continue;
            }
            match locate(&ui, hwnd, server, task.as_deref()) {
                Some(Some(dialog)) => {
                    let id = FormId::read(&dialog.group)?;
                    let mut seen = false;
                    for previous in &handled {
                        seen |= previous.matches(&ui, &id)?;
                    }
                    if watch.needs_verification(seen, previous_presses + handled.len()) {
                        // Recheck the CLI before accepting even the first page:
                        // the renderer may have been suspended in the background.
                        // This probe does not start a login or change accounts.
                        if verified_at.is_none_or(|at| at.elapsed() >= Duration::from_secs(3)) {
                            let exe = cli().ok()?;
                            let current = tokio::runtime::Handle::current()
                                .block_on(async {
                                    tokio::time::timeout(Duration::from_secs(3), status(&exe)).await
                                })
                                .ok()?
                                .ok()?;
                            if current != target {
                                return None;
                            }
                            verified_at = Some(Instant::now());
                        }
                        if let Some(button) = dialog.verified_button(&ui, &owner, task.as_deref()) {
                            if !valid() || Instant::now() >= deadline || !in_front(hwnd, pid) {
                                return None;
                            }
                            // Never retry an ambiguous Invoke or press the same
                            // runtime control twice, even across a blank frame.
                            button.Invoke().ok()?;
                            verified_at = None;
                            handled.push(id);
                            watch.clicked(Instant::now());
                        }
                    }
                }
                Some(None) => {
                    let now = Instant::now();
                    if now < deadline
                        && watch.cleared(now, observe_until)
                        && valid()
                        && in_front(hwnd, pid)
                    {
                        return Some(handled.len());
                    }
                }
                None => watch.clear_since = None,
            }
            std::thread::sleep(POLL);
        }
        None
    }
}

pub(super) async fn after_switch(
    dir: &Path,
    owner: &desktop::AgyHotReload,
    source: &str,
    target: &str,
    stop: Option<(&str, Duration)>,
) -> R<usize> {
    if !resume::welcome_active_for(source, target) {
        return Ok(0);
    }
    let allowed = approved(dir)?;
    if !allowed.contains(&consent_id(source)) || !allowed.contains(&consent_id(target)) {
        return Err(REVIEW.into());
    }
    let wait = stop.map_or(WATCH_LIMIT, |(_, m)| m.min(STOP_WATCH_LIMIT));
    let task = stop.map(|(id, _)| id.to_owned());
    if wait < Duration::from_secs(2) {
        return Err(REVIEW.into());
    }
    let deadline = Instant::now() + wait;
    let desktop = owner.clone();
    let source = source.to_owned();
    let target = target.to_owned();
    tokio::time::timeout(
        wait + Duration::from_secs(1),
        tokio::task::spawn_blocking(move || monitor(desktop, source, target, deadline, 0, task)),
    )
    .await
    .map_err(|_| REVIEW)?
    .map_err(|_| REVIEW)?
    .ok_or_else(|| REVIEW.into())
}

// A form can still arrive after the bounded observation window. A delayed
// check may dismiss the reviewed form only, never replay a completed Stop.
#[derive(Debug, PartialEq, Eq)]
struct FollowUp {
    at: u64,
    source: String,
    target: String,
    previous: usize,
}

impl FollowUp {
    fn from_book(book: &Book, target: &str, now: u64) -> Option<Self> {
        let event = book.history.first()?;
        let at = event["at"].as_u64()?;
        let previous = usize::try_from(event["welcome_dismissals"].as_u64()?).ok()?;
        if book.active != target
            || event["event"] != "switch"
            || event["email"] != target
            || !email_ok(target)
            || now.checked_sub(at)? > FOLLOW_FOR.as_secs()
            || event["auto_hot"] != true
            || previous >= MAX_FORMS
            || event.get("welcome_claimed").is_some()
        {
            return None;
        }
        let source = event["welcome_from"].as_str()?;
        let find = |name: &str| {
            let mut cards = book
                .list
                .iter()
                .filter(|c| c.email.eq_ignore_ascii_case(name));
            let card = cards.next()?;
            cards.next().is_none().then_some(card)
        };
        if source.eq_ignore_ascii_case(target)
            || !email_ok(source)
            || find(source)?.group != find(target)?.group
        {
            return None;
        }
        Some(Self {
            at,
            source: source.into(),
            target: target.into(),
            previous,
        })
    }

    fn valid(&self, generation: u64) -> bool {
        FOLLOW_GENERATION.load(Ordering::Acquire) == generation
            && resume::welcome_active_for(&self.target, &self.target)
            && unix_secs()
                .checked_sub(self.at)
                .is_some_and(|age| age <= FOLLOW_FOR.as_secs())
            && !desktop::login_in_progress()
    }
}

fn has_form(owner: &desktop::AgyHotReload) -> Option<bool> {
    let (pid, _) = owner.trusted_hub()?;
    // SAFETY: the UIA objects are scoped to this worker's COM apartment.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED).ok().ok()?;
        let _apt = Apartment;
        let ui: IUIAutomation2 =
            CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).ok()?;
        ui.SetConnectionTimeout(800).ok()?;
        ui.SetTransactionTimeout(1100).ok()?;
        // Avoid reading the conversation or enumerating documents while idle.
        // The full origin and form checks still run in monitor before Invoke.
        let title = ui
            .CreatePropertyCondition(UIA_NamePropertyId, &VARIANT::from(TITLE))
            .ok()?;
        for window in windows_for(pid)? {
            let root = ui.ElementFromHandle(window).ok()?;
            if root
                .FindAll(TreeScope_Descendants, &title)
                .ok()?
                .Length()
                .ok()?
                > 0
            {
                return Some(true);
            }
        }
        Some(false)
    }
}

async fn observe_late(dir: PathBuf, target: String, generation: u64) -> R<()> {
    let Some(watch) = FollowUp::from_book(&read_book(&dir)?, &target, unix_secs()) else {
        return Ok(());
    };
    let Some(owner) = tokio::task::spawn_blocking(desktop::agy_welcome_owner)
        .await
        .map_err(|_| REVIEW)?
    else {
        return Ok(());
    };
    while watch.valid(generation) && owner.trusted_hub().is_some() {
        let desktop = owner.clone();
        let observed = tokio::task::spawn_blocking(move || has_form(&desktop))
            .await
            .map_err(|_| REVIEW)?;
        if observed == Some(true) {
            if let Ok(_lock) = desktop::lock_change() {
                if let Ok(_guard) = guard() {
                    let mut book = load_book(&dir)?;
                    if FollowUp::from_book(&book, &target, unix_secs()).as_ref() != Some(&watch)
                        || !watch.valid(generation)
                    {
                        return Ok(());
                    }
                    let allowed = approved(&dir)?;
                    let vault = read_agy_vault(&dir)?;
                    for email in [&watch.source, &target] {
                        if !allowed.contains(&consent_id(email))
                            || switch_target(&vault, email).is_err()
                        {
                            return Err(REVIEW.into());
                        }
                    }
                    let current = tokio::time::timeout(Duration::from_secs(3), status(&cli()?))
                        .await
                        .map_err(|_| REVIEW)??;
                    if current != target
                        || !watch.valid(generation)
                        || owner.trusted_hub().is_none()
                    {
                        return Err(REVIEW.into());
                    }
                    // Commit the claim before invoking. A lost response, crash
                    // or policy refresh must never click the same form twice.
                    book.history[0]["welcome_claimed"] = json!(true);
                    save_book(&dir, &book)?;
                    let deadline = Instant::now() + WATCH_LIMIT;
                    let previous = watch.previous;
                    let worker = tokio::task::spawn_blocking(move || {
                        if !watch.valid(generation) {
                            return None;
                        }
                        monitor(owner, target.clone(), target, deadline, previous, None)
                    });
                    let count = tokio::time::timeout(WATCH_LIMIT + Duration::from_secs(1), worker)
                        .await
                        .map_err(|_| REVIEW)?
                        .map_err(|_| REVIEW)?
                        .ok_or(REVIEW)?;
                    if count > 0 {
                        book.history[0]["welcome_dismissals"] = json!(previous + count);
                        save_book(&dir, &book)?;
                    }
                    return Ok(());
                }
            }
        }
        let interval = if unix_secs().saturating_sub(watch.at) < 180 {
            4
        } else {
            12
        };
        tokio::time::sleep(Duration::from_secs(interval)).await;
    }
    Ok(())
}

pub(super) fn follow_switch(app: tauri::AppHandle, dir: PathBuf, target: Option<String>) {
    let generation = FOLLOW_GENERATION
        .fetch_add(1, Ordering::AcqRel)
        .wrapping_add(1);
    if let Some(target) = target {
        tokio::spawn(async move {
            if observe_late(dir, target, generation).await.is_err()
                && FOLLOW_GENERATION.load(Ordering::Acquire) == generation
            {
                let _ = app.emit("agy-stop-result", "welcome");
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "Requires a Windows session that supports a private test desktop"]
    fn private_desktop_restores_but_does_not_claim_foreground() {
        test_window_activation(false);
    }

    #[test]
    #[ignore = "Only run inside a disposable interactive Windows Sandbox"]
    fn sandbox_minimized_window_activation() {
        assert_eq!(std::env::var("USERNAME").unwrap(), "WDAGUtilityAccount");
        test_window_activation(true);
    }

    fn test_window_activation(interactive: bool) {
        use std::{ptr::null, ptr::null_mut, thread};
        use windows_sys::Win32::System::StationsAndDesktops::*;
        // SAFETY: both threads use the same test desktop and their own
        // windows. Never switch desktops. Close the handle after both exit.
        unsafe {
            let name: Vec<_> = format!("Orbit-Test-{}\0", uuid::Uuid::new_v4())
                .encode_utf16()
                .collect();
            let desktop = if interactive {
                OpenInputDesktop(
                    0,
                    0,
                    DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                )
            } else {
                CreateDesktopW(
                    name.as_ptr(),
                    null(),
                    null(),
                    0,
                    DESKTOP_CREATEWINDOW | DESKTOP_READOBJECTS | DESKTOP_WRITEOBJECTS,
                    null(),
                )
            };
            assert!(!desktop.is_null(), "Cannot create isolated desktop");
            let desk = desktop as usize;
            let result = thread::spawn(move || {
                assert_ne!(SetThreadDesktop(desk as HDESK), 0);
                let mut receives_input = 0i32;
                assert_ne!(
                    GetUserObjectInformationW(
                        desk as HDESK,
                        UOI_IO,
                        (&mut receives_input as *mut i32).cast(),
                        4,
                        null_mut()
                    ),
                    0
                );
                assert_eq!(receives_input != 0, interactive);
                let raw = CreateWindowExW(
                    0,
                    windows_sys::w!("STATIC"),
                    windows_sys::w!("Orbit activation test"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE | WS_MINIMIZE,
                    0,
                    0,
                    320,
                    180,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!raw.is_null());
                assert_ne!(IsIconic(raw), 0);
                let other = CreateWindowExW(
                    0,
                    windows_sys::w!("STATIC"),
                    windows_sys::w!("Orbit second window"),
                    WS_OVERLAPPEDWINDOW | WS_VISIBLE,
                    0,
                    0,
                    320,
                    180,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!other.is_null());
                let button = CreateWindowExW(
                    0,
                    windows_sys::w!("BUTTON"),
                    windows_sys::w!("Continue"),
                    WS_CHILD | WS_VISIBLE,
                    16,
                    16,
                    120,
                    34,
                    raw,
                    null_mut(),
                    null_mut(),
                    null(),
                );
                assert!(!button.is_null());
                let control = button as usize;
                let other_address = other as usize;
                let address = raw as usize;
                let worker = thread::spawn(move || {
                    assert_ne!(SetThreadDesktop(desk as HDESK), 0);
                    CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
                    let _apt = Apartment;
                    let ui: IUIAutomation2 =
                        CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
                    let hwnd = HWND(address as _);
                    let pid = std::process::id();
                    let deadline = Instant::now() + ACTIVATE_FOR;
                    assert!(!activate(&ui, hwnd, 0, deadline, || true));
                    assert!(!activate(&ui, hwnd, pid, deadline, || false));
                    assert_ne!(IsIconic(hwnd.0), 0);
                    let activated = activate(&ui, hwnd, pid, deadline, || true);
                    assert_eq!(IsIconic(hwnd.0), 0, "Window was not restored");
                    // Minimized windows can be restored on a non-input desktop,
                    // but Windows grants foreground only on the interactive one.
                    assert_eq!(
                        in_front(hwnd, pid),
                        interactive,
                        "Unexpected Windows foreground state"
                    );
                    assert_eq!(
                        activated, interactive,
                        "Activation result disagrees with the desktop"
                    );
                    if interactive {
                        let second = HWND(other_address as _);
                        assert!(activate(&ui, second, pid, deadline, || true));
                        assert!(!in_front(hwnd, pid));
                        assert_eq!(IsIconic(hwnd.0), 0);
                        assert!(activate(&ui, hwnd, pid, deadline, || true));
                        let button = ui.ElementFromHandle(HWND(control as _)).unwrap();
                        assert_eq!(button.CurrentName().unwrap(), "Continue");
                        let invoke = button
                            .GetCurrentPatternAs::<IUIAutomationInvokePattern>(UIA_InvokePatternId)
                            .unwrap();
                        assert!(in_front(hwnd, pid));
                        invoke.Invoke().unwrap();
                    }
                });
                let mut message = MSG::default();
                while !worker.is_finished() {
                    while PeekMessageW(&mut message, null_mut(), 0, 0, PM_REMOVE) != 0 {
                        TranslateMessage(&message);
                        DispatchMessageW(&message);
                    }
                    thread::sleep(Duration::from_millis(10));
                }
                DestroyWindow(other);
                DestroyWindow(raw);
                worker.join().unwrap();
            })
            .join();
            assert_ne!(CloseDesktop(desktop), 0);
            result.unwrap();
        }
    }

    #[test]
    #[ignore = "Read-only check with a conversation open in installed Antigravity Desktop"]
    fn installed_agy_task_window_preflight() {
        let owner = desktop::agy_welcome_owner().expect("Expected an installed Desktop hub");
        let (pid, server) = owner.trusted_hub().unwrap();
        // SAFETY: read-only queries in one COM apartment. No focus changes,
        // conversation content, account identifiers or URLs are logged.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let _apt = Apartment;
            let ui: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
            let hwnd = switch_window(&ui, pid, server, None).expect("Expected one window");
            assert!(owned_window(hwnd, pid));
            assert!(!owned_window(hwnd, std::process::id()));
            let root = ui.ElementFromHandle(hwnd).unwrap();
            let doc = hub_document(&ui, &root, server, None).expect("Expected one hub document");
            let url = value(&doc).unwrap();
            let id = task_route(&url).expect("Expected a conversation route");
            assert!(matches!(locate(&ui, hwnd, server, Some(id)), Some(None)));
            assert!(locate(&ui, hwnd, server, Some("different")).is_none());
            assert!(composer_visible(&ui, &doc).is_some());
        }
    }

    #[tokio::test]
    #[ignore = "Read-only preflight with the reviewed Antigravity welcome dialog visible"]
    async fn installed_agy_welcome_preflight() {
        let home = folder("USERPROFILE").unwrap();
        let owner = desktop::inspect_agy_hot_reload(&home)
            .await
            .unwrap()
            .expect("Antigravity Desktop must be open and idle");
        let (pid, server) = owner
            .trusted_hub()
            .expect("Expected a single verified Desktop hub");
        // SAFETY: COM objects stay on this thread. This test never invokes
        // the control, changes a setting or opens a conversation.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED).ok().unwrap();
            let _apt = Apartment;
            let ui: IUIAutomation2 =
                CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER).unwrap();
            let hwnd = switch_window(&ui, pid, server, None).unwrap();
            let dialog = locate(&ui, hwnd, server, None)
                .expect("Unreadable or ambiguous Desktop window")
                .expect("Expected the welcome dialog");
            let id = FormId::read(&dialog.group).unwrap();
            let again = locate(&ui, hwnd, server, None).unwrap().unwrap();
            let current = FormId::read(&again.group).unwrap();
            assert_eq!(id.matches(&ui, &current), Some(true));
            assert!(
                dialog.verified_button(&ui, &owner, None).is_some(),
                "Welcome form did not pass validation"
            );
        }
    }

    #[test]
    fn original_task_requires_the_supervised_conversation_not_a_query_or_another_tab() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let pid = std::process::id();
        let task = uuid::Uuid::new_v4().to_string();
        let url = format!("{base}c/{task}?project=work&tab=artifact#section");
        assert!(matches_page(&url, pid, Some(&task)));
        assert!(matches_welcome_page(&url, pid, Some(&task)));
        assert!(!matches_page(&base, pid, Some(&task)));
        assert!(matches_welcome_page(&base, pid, Some(&task)));
        assert!(!matches_welcome_page(&base, 0, Some(&task)));
        for wrong in [
            format!("{base}c/{}?redirect=/c/{task}", uuid::Uuid::new_v4()),
            format!("{base}c/{task}/other"),
            format!("{base}c/{task}a"),
            format!("{base}other#/c/{task}"),
            url.replace("127.0.0.1", "localhost"),
        ] {
            assert!(!matches_page(&wrong, pid, Some(&task)));
            assert!(!matches_welcome_page(&wrong, pid, Some(&task)));
        }
    }

    #[test]
    fn stop_waits_for_a_late_dialog_and_stable_return_to_the_original_conversation() {
        let start = Instant::now();
        let until = start + STOP_OBSERVE_FOR;
        let mut watch = Watch::default();
        for second in [8, 11, 22, 34, 35] {
            assert!(!watch.cleared(start + Duration::from_secs(second), until));
        }
        let click = start + Duration::from_secs(36);
        assert!(watch.needs_verification(false, 0));
        watch.clicked(click);
        assert!(!watch.needs_verification(true, 1));
        let first = click + OBSERVE_AFTER_CLICK;
        assert!(!watch.cleared(first, until));
        watch.clear_since = None; // lost focus or missing document
        assert!(!watch.cleared(first + SETTLE_FOR, until));
        assert!(watch.cleared(first + 2 * SETTLE_FOR, until));
        assert!(first + 2 * SETTLE_FOR < start + STOP_WATCH_LIMIT);
    }

    #[test]
    fn late_welcome_and_a_reloading_hub_do_not_look_like_a_dismissal() {
        let now = Instant::now();
        let until = now + OBSERVE_FOR;
        let mut watch = Watch::default();
        assert!(!watch.cleared(now, until));
        assert!(!watch.cleared(now + Duration::from_secs(5), until));
        assert!(!watch.cleared(until, until));
        assert!(watch.cleared(until + SETTLE_FOR, until));

        let mut pending = Watch {
            pending: true,
            ..Watch::default()
        };
        assert!(!pending.cleared(now, until));
        assert!(!pending.cleared(until, until));
        assert!(!pending.cleared(until + SETTLE_FOR, until));

        let mut accepted = Watch::default();
        assert!(accepted.needs_verification(false, 0));
        accepted.clicked(now);
        assert!(!accepted.cleared(now, until));
        assert!(!accepted.cleared(now + POLL, until));
        assert!(!accepted.cleared(now + OBSERVE_AFTER_CLICK, until));
        assert!(accepted.cleared(now + OBSERVE_AFTER_CLICK + SETTLE_FOR, until));
    }

    #[test]
    fn reloaded_welcome_requires_a_distinct_form_and_a_stable_page() {
        let now = Instant::now();
        let until = now + OBSERVE_FOR;
        let mut watch = Watch::default();
        assert!(watch.needs_verification(false, 0));
        watch.clicked(now);
        assert!(!watch.cleared(now, until));
        assert!(!watch.cleared(now + SETTLE_FOR, until));
        assert!(!watch.needs_verification(true, 1));
        assert!(watch.needs_verification(false, 1));
        assert!(watch.pending);
        let second_click = now + Duration::from_secs(12);
        watch.clicked(second_click);
        assert!(!watch.cleared(second_click + POLL, until));
        assert!(!watch.cleared(second_click + OBSERVE_AFTER_CLICK, until));
        assert!(watch.cleared(second_click + OBSERVE_AFTER_CLICK + SETTLE_FOR, until));
        assert!(!watch.needs_verification(false, 2));
        assert!(!watch.cleared(second_click + Duration::from_secs(8), until));
        assert!(!watch.cleared(second_click + Duration::from_secs(10), until));
    }

    #[test]
    fn late_dialog_is_bound_to_the_current_switch_and_saved_pair() {
        let target = "b@example.com";
        let source = "a@example.com";
        let mut book = Book::default();
        card(&mut book.list, source);
        card(&mut book.list, target);
        book.active = target.into();
        book.history = vec![
            json!({"event":"switch","at":200,"email":target,"auto_hot":true,
                "welcome_from":source,"welcome_dismissals":0}),
            json!({"event":"switch","at":100,"email":source}),
        ];
        let check = |book: &Book, now| FollowUp::from_book(book, target, now);
        assert!(check(&book, 200 + 95).is_some());
        assert!(check(&book, 199).is_none());
        assert!(check(&book, 201 + FOLLOW_FOR.as_secs()).is_none());
        for (field, value) in [
            ("event", json!("pending")),
            ("auto_hot", json!(false)),
            ("welcome_dismissals", json!(2)),
            ("welcome_claimed", json!(true)),
            ("welcome_from", json!(target)),
            ("email", json!(source)),
        ] {
            let mut changed = book.clone();
            changed.history[0][field] = value;
            assert!(check(&changed, 300).is_none(), "{field}");
        }
        let mut moved = book.clone();
        card(&mut moved.list, source).group = "other".into();
        assert!(check(&moved, 300).is_none());
        book.history[0]
            .as_object_mut()
            .unwrap()
            .remove("welcome_dismissals");
        assert!(check(&book, 300).is_none());
        book.history[0] = json!({"event":"switch","at":200,"email":target});
        assert!(check(&book, 300).is_none());
    }

    #[test]
    fn static_notices_are_not_extra_actions() {
        for ty in [UIA_ListControlTypeId, UIA_ListItemControlTypeId] {
            assert!(!unexpected_interactive_control(ty, false));
            assert!(unexpected_interactive_control(ty, true));
        }
        for ty in [
            UIA_EditControlTypeId,
            UIA_RadioButtonControlTypeId,
            UIA_DocumentControlTypeId,
        ] {
            assert!(unexpected_interactive_control(ty, false));
        }
    }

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
        // Trailing slashes from Chromium and shorter/empty checkbox labels still verify exact full text.
        let mut variant = form.clone();
        variant.checks[0].0 = "Help us improve Antigravity.".into();
        variant.checks[1].0 = String::new();
        variant.links[0].1.push('/');
        variant.links[1].1.push('/');
        assert!(variant.matches(&label));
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
        assert_eq!(consent_status(dir).unwrap(), (false, 0));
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
        assert_eq!(consent_status(dir).unwrap(), (true, 0));
        // Newly saved account after consent is reported as uncovered.
        card(&mut book.list, "c@example.com");
        vault.entries.insert(
            "c@example.com".into(),
            AgySnapshot {
                unified_session: Some(vec![2]),
                ..Default::default()
            },
        );
        save_book(dir, &book).unwrap();
        save_agy_vault(dir, &vault).unwrap();
        assert_eq!(consent_status(dir).unwrap(), (true, 1));
        let ids = approved(dir).unwrap();
        assert!(ids.contains(&consent_id("A@example.com")));
        assert!(!ids.contains(&consent_id("unsaved@example.com")));
        assert!(!ids.contains(&consent_id("future@example.com")));
        assert!(!configure(dir, Some(false)).unwrap());
        assert!(approved(dir).unwrap().is_empty());
        assert_eq!(consent_status(dir).unwrap(), (false, 0));
    }
}
