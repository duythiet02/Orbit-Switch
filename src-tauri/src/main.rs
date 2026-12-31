#![windows_subsystem = "windows"]
mod accounts;
mod config;
mod counters;
mod desktop;
mod google;
mod router;
mod store;
mod tools;
mod tray;
mod updates;
mod wincred;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    env, fs,
    path::{Path, PathBuf},
};
use store::*;
use tauri::Manager;

type R<T> = Result<T, String>;

#[derive(Serialize, Deserialize, Clone)]
pub struct Profile {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub vendor: String,
    pub protocol: String,
    pub url: String,
    pub model: String,
    #[serde(default)]
    pub extra: Vec<String>,
    #[serde(default)]
    pub contexts: std::collections::BTreeMap<String, u64>,
    pub key: String,
    #[serde(default)]
    pub tier: String,
    #[serde(default)]
    pub note: String,
}

impl Profile {
    pub fn ids(&self) -> Vec<&str> {
        let mut ids = vec![self.model.as_str()];
        for id in &self.extra {
            if !ids.contains(&id.as_str()) {
                ids.push(id);
            }
        }
        ids
    }
}

pub fn folder(k: &str) -> R<PathBuf> {
    env::var_os(k)
        .map(PathBuf::from)
        .ok_or_else(|| format!("Thiếu {k}"))
}

pub fn is_loopback_host(u: &reqwest::Url) -> bool {
    matches!(
        u.host_str(),
        Some("localhost") | Some("127.0.0.1") | Some("::1") | Some("[::1]")
    )
}

pub fn validate(p: &Profile) -> R<()> {
    if p.extra.len() > 99
        || p.ids()
            .iter()
            .any(|id| id.is_empty() || id.len() > 256 || id.contains(char::is_whitespace))
    {
        return Err("Tối đa 100 model. Mỗi ID phải liền nhau, không có khoảng trắng.".into());
    }
    let u = reqwest::Url::parse(&p.url).map_err(|_| "Địa chỉ không hợp lệ")?;
    let loopback = is_loopback_host(&u);
    let scheme_ok = u.scheme() == "https" || (u.scheme() == "http" && loopback);
    if !scheme_ok
        || !u.username().is_empty()
        || u.password().is_some()
        || u.query().is_some()
        || u.fragment().is_some()
    {
        return Err(
            "Vui lòng dùng HTTPS (hoặc HTTP chỉ dành cho localhost / 127.0.0.1), không kèm thông tin đăng nhập hay tham số."
                .into(),
        );
    }
    if p.key.contains(['\r', '\n']) {
        return Err("API key không được chứa ký tự xuống dòng.".into());
    }
    if (!loopback && p.key.trim().is_empty())
        || p.model.trim().is_empty()
        || p.name.trim().is_empty()
    {
        return Err(if loopback {
            "Cần nhập tên kết nối và Model ID.".into()
        } else {
            "Cần nhập tên, API key và model.".into()
        });
    }
    Ok(())
}

#[tauri::command]
fn manage(
    app: String,
    action: String,
    id: Option<String>,
    profile: Option<Profile>,
    revision: Option<String>,
    rm: tauri::State<'_, router::RouterManager>,
) -> R<Value> {
    let local = folder("LOCALAPPDATA")?;
    let res = execute(
        &local,
        &folder("APPDATA")?,
        &folder("USERPROFILE")?,
        &app,
        &action,
        id,
        profile,
        revision,
    )?;
    if matches!(action.as_str(), "save" | "delete") {
        if let Ok(Some(list)) = load::<Vec<Profile>>(&local.join("OrbitDirect/profiles.dat")) {
            rm.sync_profiles(list);
        }
    }
    Ok(res)
}

fn same_origin(a: &str, b: &str) -> bool {
    match (reqwest::Url::parse(a), reqwest::Url::parse(b)) {
        (Ok(ua), Ok(ub)) => ua.origin() == ub.origin(),
        _ => false,
    }
}

fn valid_profile_id(id: &str) -> bool {
    id.len() >= 14 && id.len() <= 64 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn shared_probe_client() -> R<&'static reqwest::Client> {
    static CLIENT: std::sync::OnceLock<Result<reqwest::Client, String>> =
        std::sync::OnceLock::new();
    CLIENT
        .get_or_init(|| {
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(12))
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|_| "Không tạo được kết nối".to_owned())
        })
        .as_ref()
        .map_err(Clone::clone)
}

async fn read_json_limited(response: reqwest::Response, max_bytes: usize) -> R<Value> {
    if response
        .content_length()
        .is_some_and(|n| n > max_bytes as u64)
    {
        return Err("Phản hồi vượt quá giới hạn dung lượng.".into());
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|_| "Không đọc được phản hồi JSON")?;
    if bytes.len() > max_bytes {
        return Err("Phản hồi vượt quá giới hạn dung lượng.".into());
    }
    serde_json::from_slice(&bytes).map_err(|_| "Không đọc được phản hồi JSON".into())
}

fn config_guard(dir: &Path) -> R<fs::File> {
    fs::create_dir_all(dir).map_err(|_| "Không tạo được kho Orbit")?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lock"))
        .map_err(|_| "Không mở được kho")?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Orbit đang bận")?;
    Ok(lock)
}

#[allow(clippy::too_many_arguments)]
fn execute(
    local: &Path,
    roaming: &Path,
    home: &Path,
    app: &str,
    action: &str,
    id: Option<String>,
    profile: Option<Profile>,
    revision: Option<String>,
) -> R<Value> {
    let dir = local.join("OrbitDirect");
    let _lock = config_guard(&dir)?;
    let vault = dir.join("profiles.dat");
    let mut list: Vec<Profile> = load(&vault)?.unwrap_or_default();
    let paths = config::paths(app, home, local, roaming)?;
    let backup = dir.join(format!("{app}.undo"));
    let old = read(&paths)?;
    let path_keys: Vec<String> = paths
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let stamp = hash(&(
        &path_keys,
        &old,
        &list,
        fs::read(&backup).ok().map(|b| hash(&b)),
    ));
    if action == "read" {
        let mut state = config::status(app, &old)?;
        if app != "open" && state["official"] == false && state["mode"] != "router" {
            state["active"] = json!(list
                .iter()
                .find(|p| config::project(app, &old, Some(p)).is_ok_and(|f| f == old))
                .map(|p| &p.id));
        }
        if app == "open" && config::has_opencode_jsonc(home) {
            state["jsonc_warning"] = json!(true);
        }
        for p in &mut list {
            p.key.clear();
        }
        let undo_doc = load::<Undo>(&backup).ok().flatten();
        let history = undo_doc
            .as_ref()
            .map(|u| u.history(app))
            .unwrap_or_default();
        return Ok(json!({
            "state": state,
            "paths": paths,
            "exists": old.iter().any(Option::is_some),
            "undo": undo_doc.is_some(),
            "history": history,
            "revision": stamp,
            "profiles": list,
            "launch": google::desktop_login::executable().is_some(),
        }));
    }
    if revision.as_ref() != Some(&stamp) {
        return Err("Cấu hình đã thay đổi. Hãy tải lại trước khi tiếp tục.".into());
    }
    if action == "save" {
        let mut p = profile.ok_or("Thiếu dữ liệu")?;
        if p.id.is_empty() {
            validate(&p)?;
            p.id = uuid::Uuid::new_v4().simple().to_string();
            list.push(p);
        } else {
            let current = list
                .iter_mut()
                .find(|x| x.id == p.id)
                .ok_or("Kết nối đã bị xóa")?;
            if p.key.is_empty() && !current.key.is_empty() && same_origin(&p.url, &current.url) {
                p.key = current.key.clone();
            }
            validate(&p)?;
            *current = p;
        }
        save(&vault, &list)?;
        return Ok(Value::Null);
    }
    if action == "delete" {
        list.retain(|p| Some(&p.id) != id.as_ref());
        save(&vault, &list)?;
        return Ok(Value::Null);
    }
    let target = id.as_deref().ok_or("Chưa chọn cấu hình")?;
    let new = if target == "undo" || target.starts_with("undo:") {
        let index = target
            .strip_prefix("undo:")
            .unwrap_or("0")
            .parse::<usize>()
            .map_err(|_| "Phiên bản không hợp lệ")?;
        load::<Undo>(&backup)?
            .ok_or("Chưa có bản sao lưu")?
            .version(&paths, &old, index)?
    } else if app == "open" && target.starts_with("drop:orbit-") {
        config::detach(&old, &target[5..])?
    } else if app == "open" && target.starts_with("set-model:") {
        config::set_opencode_model(&old, &target["set-model:".len()..])?
    } else if target == "router" || target.starts_with("router:") {
        let combo_id = target.strip_prefix("router:");
        let router_cfg = router::load_config(&dir);
        let rp = router::make_router_profile(&router_cfg, app, combo_id)?;
        config::project(app, &old, Some(&rp))?
    } else {
        let selected = if target == "official" {
            None
        } else {
            Some(
                list.iter()
                    .find(|p| p.id == target)
                    .ok_or("Không tìm thấy cấu hình")?,
            )
        };
        config::project(app, &old, selected)?
    };
    if old == new {
        return Err("Cấu hình này đã được áp dụng.".into());
    }
    if action == "preview" {
        let changes = paths
            .iter()
            .enumerate()
            .filter(|(i, _)| old[*i] != new[*i])
            .map(|(i, path)| {
                json!({
                    "path": path,
                    "op": if new[i].is_none() { "Xóa" } else if old[i].is_none() { "Tạo" } else { "Sửa" },
                })
            })
            .collect::<Vec<_>>();
        return Ok(json!({"changes": changes, "state": config::status(app, &new)?}));
    }
    if action != "apply" {
        return Err("Thao tác không hợp lệ".into());
    }
    commit(&backup, &paths, &old, &new)?;
    Ok(Value::Null)
}

#[tauri::command]
fn launch() -> R<()> {
    let exe = google::desktop_login::executable().ok_or("Không mở được Antigravity")?;
    std::process::Command::new(exe)
        .spawn()
        .map(|_| ())
        .map_err(|_| "Không mở được Antigravity".into())
}

fn build_probe_request(c: &reqwest::Client, p: &Profile) -> reqwest::RequestBuilder {
    let url = p.url.trim_end_matches('/');
    match p.protocol.as_str() {
        "genai" => {
            let base = config::root(url).trim_end_matches("/v1beta");
            let r = c.get(format!("{base}/v1beta/models"));
            if p.key.is_empty() {
                r
            } else {
                r.header("x-goog-api-key", &p.key)
            }
        }
        "anthropic" if p.vendor != "Anthropic" => {
            let r = c
                .get(format!("{}/v1/models", url.trim_end_matches("/v1")))
                .header("anthropic-version", "2023-06-01");
            if p.key.is_empty() {
                r
            } else {
                r.bearer_auth(&p.key)
            }
        }
        "anthropic" => {
            let r = c
                .get(format!("{}/v1/models", url.trim_end_matches("/v1")))
                .header("anthropic-version", "2023-06-01");
            if p.key.is_empty() {
                r
            } else {
                r.header("x-api-key", &p.key)
            }
        }
        _ => {
            let r = c.get(format!("{url}/models"));
            if p.key.is_empty() {
                r
            } else {
                r.bearer_auth(&p.key)
            }
        }
    }
}

#[tauri::command]
async fn models(profile: Profile) -> R<Value> {
    let mut p = profile;
    if !p.id.is_empty() && p.key.is_empty() {
        let saved: Vec<Profile> =
            load(&folder("LOCALAPPDATA")?.join("OrbitDirect/profiles.dat"))?.unwrap_or_default();
        if let Some(orig) = saved.into_iter().find(|q| q.id == p.id) {
            if same_origin(&p.url, &orig.url) {
                p.key = orig.key;
            }
        }
    }
    validate(&p)?;
    let c = shared_probe_client()?;
    let start = std::time::Instant::now();
    let response = build_probe_request(c, &p)
        .send()
        .await
        .map_err(|_| "Không kết nối được. Hãy kiểm tra địa chỉ và mạng.")?;
    if !response.status().is_success() {
        return Err(format!(
            "Danh sách model trả về HTTP {}. Kiểm tra địa chỉ và quyền truy cập.",
            response.status().as_u16()
        ));
    }
    let v: Value = read_json_limited(response, 4 * 1024 * 1024).await?;
    let mut contexts = std::collections::BTreeMap::new();
    let mut names: Vec<_> = v["models"]
        .as_array()
        .or_else(|| v["data"].as_array())
        .ok_or("Không có danh sách model")?
        .iter()
        .filter_map(|x| {
            let id = x["id"]
                .as_str()
                .or(x["name"].as_str())?
                .trim_start_matches("models/")
                .to_owned();
            if let Some(n) = [
                "inputTokenLimit",
                "context_length",
                "context_window",
                "max_input_tokens",
            ]
            .iter()
            .find_map(|k| x[*k].as_u64())
            .filter(|n| *n > 0)
            {
                contexts.insert(id.clone(), n);
            }
            Some(id)
        })
        .collect();
    names.sort();
    names.dedup();
    Ok(json!({"names": names, "contexts": contexts, "ms": start.elapsed().as_millis()}))
}

#[tauri::command]
async fn speed_test(id: String) -> R<Value> {
    let saved: Vec<Profile> =
        load(&folder("LOCALAPPDATA")?.join("OrbitDirect/profiles.dat"))?.unwrap_or_default();
    let p = saved
        .into_iter()
        .find(|q| q.id == id)
        .ok_or("Không tìm thấy kết nối")?;
    validate(&p)?;
    let c = shared_probe_client()?;
    let start = std::time::Instant::now();
    match build_probe_request(c, &p)
        .timeout(std::time::Duration::from_secs(10))
        .send()
        .await
    {
        Ok(resp) => {
            let ms = start.elapsed().as_millis() as u64;
            let status = resp.status().as_u16();
            let ok = resp.status().is_success();
            let count = if ok {
                read_json_limited(resp, 4 * 1024 * 1024)
                    .await
                    .ok()
                    .and_then(|v| {
                        v["models"]
                            .as_array()
                            .or_else(|| v["data"].as_array())
                            .map(Vec::len)
                    })
                    .unwrap_or(0)
            } else {
                0
            };
            Ok(json!({
                "id": id,
                "ok": ok,
                "status": status,
                "ms": ms,
                "count": count,
                "error": if ok { String::new() } else { format!("HTTP {status}") },
            }))
        }
        Err(e) => {
            let ms = start.elapsed().as_millis() as u64;
            let err = if e.is_timeout() {
                "Quá thời gian chờ"
            } else {
                "Không thể kết nối"
            };
            Ok(json!({
                "id": id,
                "ok": false,
                "status": 0,
                "ms": ms,
                "count": 0,
                "error": err,
            }))
        }
    }
}

pub fn export_bundle_at(dir: &Path, include_keys: bool) -> R<String> {
    let mut profiles: Vec<Profile> = load(&dir.join("profiles.dat"))?.unwrap_or_default();
    if !include_keys {
        for p in &mut profiles {
            p.key.clear();
        }
    }
    let mut rcfg = router::load_config(dir);
    if !include_keys {
        rcfg.token.clear();
    }
    let bundle = json!({
        "format": "orbit-bundle-v1",
        "version": env!("CARGO_PKG_VERSION"),
        "includes_keys": include_keys,
        "exported_at": std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs(),
        "profiles": profiles,
        "router": rcfg,
    });
    serde_json::to_string_pretty(&bundle).map_err(|_| "Không xuất được dữ liệu".into())
}

pub fn import_bundle_at(dir: &Path, payload: &str, overwrite_router: bool) -> R<Value> {
    fs::create_dir_all(dir).map_err(|_| "Không tạo được kho Orbit")?;
    let lock = fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(dir.join("lock"))
        .map_err(|_| "Không mở được kho")?;
    fs2::FileExt::try_lock_exclusive(&lock).map_err(|_| "Orbit đang bận")?;
    let v: Value = serde_json::from_str(payload.trim()).map_err(|_| "Tệp JSON không hợp lệ")?;
    if v["format"] != "orbit-bundle-v1" {
        return Err("Định dạng tệp không phải bản xuất Orbit (orbit-bundle-v1).".into());
    }
    let incoming: Vec<Profile> = serde_json::from_value(v["profiles"].clone())
        .map_err(|_| "Danh sách kết nối không hợp lệ")?;
    let vault = dir.join("profiles.dat");
    let mut existing: Vec<Profile> = load(&vault)?.unwrap_or_default();
    let mut added = 0u32;
    let mut updated = 0u32;
    let mut skipped = 0u32;

    for mut p in incoming {
        let matched = existing.iter_mut().find(|e| {
            (!p.id.is_empty() && e.id == p.id)
                || (e.name == p.name && e.url == p.url && e.protocol == p.protocol)
        });
        if let Some(cur) = matched {
            if p.key.is_empty() && same_origin(&p.url, &cur.url) {
                p.key = cur.key.clone();
            }
            if validate(&p).is_err() {
                skipped += 1;
                continue;
            }
            p.id = cur.id.clone();
            *cur = p;
            updated += 1;
        } else {
            if !valid_profile_id(&p.id) || existing.iter().any(|e| e.id == p.id) {
                p.id = uuid::Uuid::new_v4().simple().to_string();
            }
            if validate(&p).is_err() {
                skipped += 1;
                continue;
            }
            existing.push(p);
            added += 1;
        }
    }
    save(&vault, &existing)?;

    let mut combos_imported = 0u32;
    if overwrite_router && v.get("router").is_some_and(Value::is_object) {
        if let Ok(mut rcfg) = serde_json::from_value::<router::RouterConfig>(v["router"].clone()) {
            let live_cfg = router::load_config(dir);
            if rcfg.token.trim().is_empty() || rcfg.token.bytes().any(|b| b < 0x20 || b == 0x7f) {
                rcfg.token = live_cfg.token;
            }
            if rcfg.port < 1024 {
                rcfg.port = live_cfg.port;
            }
            if router::validate_config(&mut rcfg).is_ok() {
                combos_imported = rcfg.combos.len() as u32;
                router::save_config(dir, &rcfg)?;
            }
        }
    }
    Ok(json!({
        "added": added,
        "updated": updated,
        "skipped": skipped,
        "combos_imported": combos_imported,
    }))
}

#[tauri::command]
fn export_bundle(include_keys: bool) -> R<String> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    export_bundle_at(&dir, include_keys)
}

#[tauri::command]
fn import_bundle(
    payload: String,
    overwrite_router: bool,
    rm: tauri::State<'_, router::RouterManager>,
) -> R<Value> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let res = import_bundle_at(&dir, &payload, overwrite_router)?;
    if let Ok(Some(list)) = load::<Vec<Profile>>(&dir.join("profiles.dat")) {
        rm.sync_profiles(list);
    }
    if overwrite_router {
        *rm.state.config.write().unwrap_or_else(|e| e.into_inner()) = router::load_config(&dir);
    }
    Ok(res)
}

#[tauri::command]
fn diagnostics() -> R<Value> {
    let dir = folder("LOCALAPPDATA")?.join("OrbitDirect");
    let cli_path = google::cli().ok();
    let chrome_found = google::chrome().is_ok();
    let mut backups = vec![];
    for app in [
        "agy",
        "claude_code",
        "codex",
        "gemini_cli",
        "claude",
        "open",
    ] {
        let p = dir.join(format!("{app}.undo"));
        if p.is_file() {
            let size = fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
            let count = load::<Undo>(&p)
                .ok()
                .flatten()
                .map(|u| u.history(app).len())
                .unwrap_or(0);
            backups.push(json!({"app": app, "size": size, "count": count}));
        }
    }
    Ok(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "data_dir": dir,
        "agy_cli_found": cli_path.is_some(),
        "agy_cli_path": cli_path,
        "chrome_found": chrome_found,
        "backups": backups,
    }))
}

#[tauri::command]
fn open_support_page() -> R<()> {
    use windows_sys::core::w;
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};

    // SAFETY: All strings are static, null-terminated UTF-16. The webview cannot supply a URL.
    let result = unsafe {
        ShellExecuteW(
            std::ptr::null_mut(),
            w!("open"),
            w!("https://github.com/duythiet02/Orbit-Switch/blob/main/docs/SUPPORT.md"),
            std::ptr::null(),
            std::ptr::null(),
            SW_SHOWNORMAL,
        )
    };
    if result as isize <= 32 {
        return Err(
            "Không mở được trình duyệt. Xem mục Sponsor trên GitHub của Orbit Switch.".into(),
        );
    }
    Ok(())
}

#[tauri::command]
fn cancel_login() -> R<()> {
    desktop::cancel_login_signal();
    Ok(())
}

fn request_exit(app: &tauri::AppHandle) {
    let Ok(_guard) = updates::APP_CHANGE.try_lock() else {
        if desktop::login_in_progress() {
            desktop::cancel_login_signal();
            return;
        }
        desktop::notify_busy();
        return;
    };
    if let Some(router) = app.try_state::<router::RouterManager>() {
        router.stop_sync();
    }
    app.exit(0);
}

fn main() {
    if env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--orbit-agy-stop")) {
        google::resume::report();
        return;
    }
    if env::args().nth(1).as_deref() == Some("--orbit-claude-quota") {
        if accounts::claude_meter::report().is_err() {
            std::process::exit(1);
        }
        return;
    }
    if let Some(id) = env::args()
        .nth(1)
        .and_then(|arg| arg.strip_prefix("--orbit-plan-report=").map(str::to_owned))
    {
        google::plan_tier::report(&id);
        return;
    }
    if let Some(profile) = env::args()
        .nth(1)
        .and_then(|arg| arg.strip_prefix("--orbit-login=").map(str::to_owned))
    {
        google::terminal(&profile);
        return;
    }
    if let Some(spec) = env::args()
        .nth(1)
        .and_then(|arg| arg.strip_prefix("--orbit-app-login=").map(str::to_owned))
    {
        if let Some((app, profile)) = spec.split_once(':') {
            if !accounts::terminal_login(app, profile) {
                std::process::exit(1);
            }
        }
        return;
    }
    updates::wait_for_previous();
    let builder = tauri::Builder::default();
    #[cfg(test)]
    let builder = builder.any_thread();
    builder
        .manage(router::RouterManager::new())
        .setup(|_| {
            accounts::codex_session::watch_saved_sessions();
            Ok(())
        })
        .on_window_event(|window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" {
                    api.prevent_close();
                    request_exit(window.app_handle());
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            open_support_page,
            cancel_login,
            updates::finish_update,
            updates::check_update,
            updates::install_update,
            manage,
            models,
            speed_test,
            launch,
            export_bundle,
            import_bundle,
            diagnostics,
            google::desktop_login::prepare_agy,
            google::desktop_login::desktop_status,
            google::resume::agy_resume_config,
            google::google_accounts,
            tray::quota_status,
            accounts::launch_project,
            accounts::resume_task,
            accounts::resume_candidates,
            accounts::pick_folder,
            accounts::codex_resume::codex_resume_choices,
            accounts::codex_resume::codex_resume_arm,
            accounts::codex_resume::codex_resume_status,
            accounts::codex_resume::codex_resume_cancel,
            accounts::codex_resume::codex_resume_defer,
            google::google_login,
            google::chrome_profiles,
            google::open_chrome,
            accounts::app_accounts,
            accounts::account_overview,
            accounts::prepare_codex,
            accounts::app_account_login,
            accounts::codex_quota::codex_quota,
            accounts::provider_quota::provider_quota,
            accounts::claude_desktop::claude_desktop_usage,
            accounts::claude_meter::claude_meter_setting,
            accounts::claude_meter::open_claude_usage,
            accounts::open_app_chrome,
            tools::library,
            tools::usage,
            router::router_status,
            router::router_save_config,
            router::router_start,
            router::router_stop,
            router::router_reset_circuit,
            router::router_clear_logs,
            router::router_regenerate_token,
            tray::connect,
            tray::refresh_tray,
            tray::hide
        ])
        .run(tauri::generate_context!())
        .expect("Orbit");
}

#[cfg(test)]
mod tests;
