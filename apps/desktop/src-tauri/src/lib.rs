//! TalkNib desktop application (Tauri 2).

mod app;
mod commands;
mod shortcuts;
mod translation;
mod updates;

#[cfg(target_os = "macos")]
use tauri::menu::Menu;
use tauri::menu::{Menu as TrayMenu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Manager, WindowEvent};

use talknib_core::{AppPaths, resolve_data_root};

use crate::app::{AppState, load_engine_blocking, on_hotkey, spawn_session_event_thread};

fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_global_shortcut::Builder::new().build())
        .setup(|app| {
            setup(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main"
                && matches!(
                    event,
                    WindowEvent::Focused(false) | WindowEvent::CloseRequested { .. }
                )
                && let Some(bindings) = window.try_state::<shortcuts::Bindings>()
            {
                bindings.stop_capture();
            }
            if let WindowEvent::CloseRequested { api, .. } = event {
                // Closing the main window keeps the background service alive:
                // hide it instead of exiting (quit from the tray menu).
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_snapshot,
            commands::open_project_link,
            updates::check_for_updates,
            commands::get_widget_state,
            shortcuts::set_capture,
            commands::list_devices,
            commands::install_model,
            commands::preview_translation,
            commands::manage_translation_pack,
            commands::pause_install,
            commands::cancel_install,
            commands::uninstall_model,
            commands::set_active_model,
            commands::start_session,
            commands::start_session_from_ui,
            commands::stop_session,
            commands::cancel_session,
            commands::pause_session,
            commands::resume_session,
            commands::update_settings,
            commands::microphone_access,
            commands::request_permissions,
            commands::clear_notice,
            commands::show_main_window,
        ])
        .build(tauri::generate_context!())
        .expect("error while building TalkNib")
        .run(|app, event| {
            #[cfg(target_os = "macos")]
            if let tauri::RunEvent::Reopen { .. } = event {
                show_main_window(app);
            }
            #[cfg(not(target_os = "macos"))]
            {
                let _ = (app, event);
            }
        });
}

fn setup(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use std::sync::PoisonError;

    let handle = app.handle().clone();
    let root = resolve_data_root(None)
        .ok_or_else(|| std::io::Error::other("cannot determine the TalkNib data directory"))?;
    let paths = AppPaths::from_root(root);
    let (state, session_events) = AppState::new(paths).map_err(std::io::Error::other)?;
    let initial_settings = state
        .settings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    app.manage(state);

    // Standard macOS application menu (Edit menu with copy/paste shortcuts).
    #[cfg(target_os = "macos")]
    {
        let menu = Menu::default(app.handle())?;
        app.set_menu(menu)?;
    }

    app.manage(shortcuts::Bindings::default());
    shortcuts::initialize(&handle, &initial_settings);

    build_tray(&handle)?;

    // Floating recording widget: borderless, always-on-top, non-focusable so it
    // never steals keyboard focus from the destination application.
    create_widget_window(app)?;

    // Forward session state changes to the UI.
    spawn_session_event_thread(handle.clone(), session_events);

    // Load the active model in the background so the UI is never blocked.
    if let Some(model_id) = initial_settings.active_model.clone() {
        let app_for_load = handle.clone();
        std::thread::spawn(move || {
            let state = app_for_load.state::<AppState>();
            if let Err(e) = load_engine_blocking(&state, &app_for_load, &model_id) {
                eprintln!("talknib: failed to load model {model_id}: {e}");
                state.set_notice(
                    &app_for_load,
                    Some(format!("Could not load model {model_id}: {e}")),
                );
            }
        });
    }

    Ok(())
}

/// Create the hidden floating widget window (shown while a session is active).
fn create_widget_window(app: &mut tauri::App) -> Result<(), Box<dyn std::error::Error>> {
    use tauri::{WebviewUrl, WebviewWindowBuilder};

    let mut builder = WebviewWindowBuilder::new(
        app.handle(),
        "widget",
        WebviewUrl::App("widget.html".into()),
    )
    .title("TalkNib")
    .inner_size(512.0, 146.0)
    .decorations(false)
    .transparent(true)
    .resizable(false)
    .always_on_top(true)
    .skip_taskbar(true)
    .focused(false)
    .focusable(false)
    .shadow(false)
    .visible(false)
    .visible_on_all_workspaces(true);

    // Initial position: bottom center of the primary monitor, above the dock.
    if let Ok(Some(monitor)) = app.primary_monitor() {
        let scale = monitor.scale_factor();
        let size = monitor.size().to_logical::<f64>(scale);
        let position = monitor.position().to_logical::<f64>(scale);
        let x = position.x + (size.width - 512.0) / 2.0;
        let y = position.y + size.height - 146.0 - 120.0;
        builder = builder.position(x, y);
    }
    builder.build()?;
    Ok(())
}

fn build_tray(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let show_item = MenuItem::with_id(app, "show", "Show TalkNib", true, None::<&str>)?;
    let toggle_item =
        MenuItem::with_id(app, "toggle", "Start / Stop Dictation", true, None::<&str>)?;
    let quit_item = MenuItem::with_id(app, "quit", "Quit TalkNib", true, None::<&str>)?;
    let menu = TrayMenu::with_items(app, &[&show_item, &toggle_item, &quit_item])?;

    let mut builder = TrayIconBuilder::with_id("talknib-tray")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .tooltip("TalkNib");
    if let Some(icon) = app.default_window_icon().cloned() {
        builder = builder.icon(icon);
    }
    builder
        .on_menu_event(|app, event| match event.id.as_ref() {
            "show" => show_main_window(app),
            "toggle" => on_hotkey(app),
            "quit" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_main_window(tray.app_handle());
            }
        })
        .build(app)?;
    Ok(())
}
