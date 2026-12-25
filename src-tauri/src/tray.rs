use super::*;
use tauri::{
    ipc::Channel,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::TrayIconBuilder,
    AppHandle, Manager,
};

#[tauri::command]
pub fn connect(app: AppHandle, channel: Channel<String>, lang: Option<String>) -> R<()> {
    build(app, Some(channel), lang.as_deref())
}

#[tauri::command]
pub fn refresh_tray(app: AppHandle, lang: Option<String>) -> R<()> {
    build(app, None, lang.as_deref())
}

fn build(app: AppHandle, channel: Option<Channel<String>>, lang: Option<&str>) -> R<()> {
    let english = lang == Some("en");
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
            let running = app
                .try_state::<router::RouterManager>()
                .is_some_and(|m| m.is_running());
            let label = if running {
                format!("Antigravity · Local Router (127.0.0.1:{})", router_cfg.port)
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
        let profiles: Vec<Profile> =
            load(&local.join("OrbitDirect/profiles.dat"))?.unwrap_or_default();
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
    let channel = channel.ok_or("Hãy mở lại Orbit để tạo khay hệ thống")?;
    TrayIconBuilder::with_id("orbit")
        .icon(app.default_window_icon().ok_or("Thiếu biểu tượng")?.clone())
        .tooltip("Orbit · AI Switch")
        .menu(&menu)
        .on_menu_event(move |a, e| {
            if let Some(id) = e.id().as_ref().strip_prefix("orbit:") {
                if id == "exit" {
                    if let Some(rm) = a.try_state::<router::RouterManager>() {
                        rm.stop_sync();
                    }
                    a.exit(0);
                    return;
                }
                if let Some(w) = a.get_webview_window("main") {
                    let _ = w.show();
                    let _ = w.unminimize();
                    let _ = w.set_focus();
                }
                if id != "show" {
                    let _ = channel.send(id.to_owned());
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
