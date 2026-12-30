use super::*;
use tauri::{
    ipc::Channel,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Manager,
};
use tauri_winrt_notification::Toast;

static TRAY_CHANNEL: std::sync::Mutex<Option<Channel<String>>> = std::sync::Mutex::new(None);

fn format_toast_body(event: &str, left: Option<u8>, en: bool) -> R<String> {
    let text = match event {
        "low" => (
            "Antigravity quota is running low",
            "Hạn mức Antigravity sắp hết",
        ),
        "reset" => (
            "Antigravity quota restored",
            "Hạn mức Antigravity đã phục hồi",
        ),
        "switch" => ("Account switched", "Đã chuyển tài khoản"),
        "countdown" => (
            "Switching Codex account soon — open Orbit to cancel or wait",
            "Sắp chuyển tài khoản Codex — mở Orbit để Hủy hoặc Đợi rảnh",
        ),
        "failed" => ("Could not switch accounts", "Không chuyển được tài khoản"),
        "login" => ("Check your sign-in", "Kiểm tra lại đăng nhập"),
        "update" => ("Update available", "Có bản cập nhật"),
        _ => return Err("Thông báo không hợp lệ.".into()),
    };
    let mut body = if en { text.0 } else { text.1 }.to_owned();
    if let Some(n) = left {
        if event == "countdown" {
            body.push_str(&if en {
                format!(" · {n}s")
            } else {
                format!(" · {n} giây")
            });
        } else if n <= 100 {
            body.push_str(&format!(" · {n}%"));
        }
    }
    Ok(body)
}

#[tauri::command]
pub fn quota_status(app: AppHandle, event: String, left: Option<u8>) -> R<()> {
    let en = desktop::ENGLISH.load(std::sync::atomic::Ordering::Relaxed);
    if event == "tray" {
        let value = left.filter(|n| *n <= 100);
        if let Some(tray) = app.tray_by_id("orbit") {
            let label = match value {
                Some(n) if en => format!("Orbit Switch · Antigravity · {n}% left"),
                Some(n) => format!("Orbit Switch · Antigravity · còn {n}%"),
                None => "Orbit Switch".into(),
            };
            tray.set_tooltip(Some(label))
                .map_err(|_| "Khay hệ thống chưa sẵn sàng.")?;
        }
        return Ok(());
    }
    let body = format_toast_body(&event, left, en)?;
    Toast::new(Toast::POWERSHELL_APP_ID)
        .title("Orbit Switch")
        .text1(&body)
        .on_activated(move |_| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.show();
                let _ = w.unminimize();
                let _ = w.set_focus();
            }
            Ok(())
        })
        .show()
        .map_err(|_| "Thông báo Windows chưa khả dụng.".into())
}

#[test]
fn toast_units_distinguish_seconds_and_percent() {
    let vi_cd = format_toast_body("countdown", Some(12), false).unwrap();
    assert!(vi_cd.ends_with(" · 12 giây") && !vi_cd.contains('%'));
    let en_cd = format_toast_body("countdown", Some(12), true).unwrap();
    assert!(en_cd.ends_with(" · 12s") && !en_cd.contains('%'));
    assert!(format_toast_body("low", Some(15), false)
        .unwrap()
        .ends_with(" · 15%"));
    assert!(format_toast_body("low", Some(15), true)
        .unwrap()
        .ends_with(" · 15%"));
}

#[tauri::command]
pub fn connect(app: AppHandle, channel: Channel<String>, lang: Option<String>) -> R<()> {
    *TRAY_CHANNEL.lock().unwrap_or_else(|e| e.into_inner()) = Some(channel);
    build(app, lang.as_deref())
}

#[tauri::command]
pub fn refresh_tray(app: AppHandle, lang: Option<String>) -> R<()> {
    build(app, lang.as_deref())
}

fn build(app: AppHandle, lang: Option<&str>) -> R<()> {
    let english = match lang {
        Some("en") => true,
        Some("vi") => false,
        _ => desktop::ENGLISH.load(std::sync::atomic::Ordering::Relaxed),
    };
    desktop::ENGLISH.store(english, std::sync::atomic::Ordering::Relaxed);
    let err = |_: tauri::Error| "Không tạo được menu khay hệ thống".to_string();
    let menu = Menu::new(&app).map_err(err)?;
    let add = |id: &str, label: &str| -> R<()> {
        let item = MenuItem::with_id(&app, id, label, true, None::<&str>).map_err(err)?;
        menu.append(&item).map_err(err)
    };
    let sep = || -> R<()> {
        let s = PredefinedMenuItem::separator(&app).map_err(err)?;
        menu.append(&s).map_err(err)
    };

    add(
        "orbit:show",
        if english { "Open Orbit" } else { "Mở Orbit" },
    )?;
    add(
        "orbit:router-view",
        if english {
            "Local Router"
        } else {
            "Bộ định tuyến cục bộ"
        },
    )?;
    add(
        "orbit:accounts",
        if english {
            "Google accounts and quotas"
        } else {
            "Tài khoản && hạn mức Google"
        },
    )?;
    sep()?;
    add(
        "orbit:official",
        if english {
            "Antigravity · Official Google"
        } else {
            "Antigravity · Google chính thức"
        },
    )?;
    if let Ok(local) = folder("LOCALAPPDATA") {
        let router_cfg = router::load_config(&local.join("OrbitDirect"));
        if !router_cfg.combos.is_empty() {
            let mgr = app.try_state::<router::RouterManager>();
            let running = mgr.as_ref().is_some_and(|m| m.is_running());
            let bound = mgr
                .as_ref()
                .map(|m| m.state.bound_port.load(std::sync::atomic::Ordering::SeqCst) as u16)
                .unwrap_or(0);
            let port = if bound > 0 { bound } else { router_cfg.port };
            let label = if running {
                format!("Antigravity · Local Router (127.0.0.1:{port})")
            } else {
                (if english {
                    "Antigravity · Local Router (off)"
                } else {
                    "Antigravity · Local Router (chưa bật)"
                })
                .into()
            };
            add("orbit:router", &label)?;
        }
        let profiles: Vec<Profile> = load(&local.join("OrbitDirect/profiles.dat"))
            .ok()
            .flatten()
            .unwrap_or_default();
        for p in profiles
            .iter()
            .filter(|p| matches!(p.protocol.as_str(), "chat" | "genai"))
            .take(15)
        {
            add(
                &format!("orbit:{}", p.id),
                &format!("{} · {}", p.name, p.model).replace('&', "&&"),
            )?;
        }
    }
    sep()?;
    add(
        "orbit:exit",
        if english {
            "Quit Orbit"
        } else {
            "Thoát Orbit"
        },
    )?;

    if let Some(tray) = app.tray_by_id("orbit") {
        return tray.set_menu(Some(menu)).map_err(err);
    }
    if TRAY_CHANNEL
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_none()
    {
        return Err("Hãy mở lại Orbit để tạo khay hệ thống".into());
    }
    TrayIconBuilder::with_id("orbit")
        .icon(app.default_window_icon().ok_or("Thiếu biểu tượng")?.clone())
        .tooltip("Orbit · AI Switch")
        .menu(&menu)
        .on_menu_event(move |a, e| {
            if let Some(id) = e.id().as_ref().strip_prefix("orbit:") {
                if id == "exit" {
                    request_exit(a);
                    return;
                }
                if let Some(w) = a.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.unminimize();
                    let _ = w.set_focus();
                }
                if id != "show" {
                    if let Some(ch) = TRAY_CHANNEL
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .as_ref()
                    {
                        let _ = ch.send(id.to_owned());
                    }
                }
            }
        })
        .build(&app)
        .map_err(err)?;
    Ok(())
}

#[tauri::command]
pub fn hide(window: tauri::WebviewWindow) -> R<()> {
    if window.app_handle().tray_by_id("orbit").is_none() {
        return Err("Chưa tạo khay hệ thống".into());
    }
    window.hide().map_err(|_| "Không thể ẩn cửa sổ".into())
}
