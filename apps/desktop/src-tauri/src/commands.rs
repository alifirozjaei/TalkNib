//! Tauri commands invoked by the frontend. Everything that can block runs on a
//! worker thread (`#[tauri::command(async)]`), never on the UI thread.

use serde::Deserialize;
use tauri::{AppHandle, Emitter, Manager, State};

use talknib_asr::AsrEngine;
use talknib_model_manager::ModelError;
use talknib_settings::{RecognitionModeSetting, Settings};

use crate::app::{
    AppSnapshot, AppState, DOWNLOAD_CANCEL, DOWNLOAD_PAUSE, DeviceView, activate_model_blocking,
    load_engine_blocking, signal_download, start_install, start_session_blocking,
    update_widget_visibility,
};

/// Editable settings coming from the Settings page.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsUpdate {
    #[serde(default)]
    pub retry_shortcuts: bool,
    #[serde(default)]
    pub repair_translation: bool,
    pub language: Option<String>,
    pub translation_target: Option<String>,
    pub hotkey: String,
    pub shortcuts: std::collections::BTreeMap<String, String>,
    pub dictionary: std::collections::BTreeMap<String, String>,
    pub input_device: Option<String>,
    pub injection_method: talknib_settings::InjectionMethodSetting,
    pub restore_clipboard: bool,
    pub paste_settle_ms: u64,
    pub recognition_mode: RecognitionModeSetting,
    pub show_widget: bool,
}

/// Full application state for the UI.
#[tauri::command(async)]
pub fn get_snapshot(state: State<'_, AppState>) -> AppSnapshot {
    state.snapshot()
}

/// Enumerate audio input devices (may briefly touch CoreAudio/WASAPI).
#[tauri::command(async)]
pub fn list_devices() -> Result<Vec<DeviceView>, String> {
    let devices = talknib_audio::input_devices().map_err(|e| e.to_string())?;
    Ok(devices
        .into_iter()
        .map(|d| DeviceView {
            id: d.id,
            name: d.name,
            is_default: d.is_default,
            sample_rate: d.default_sample_rate,
            channels: d.default_channels,
        })
        .collect())
}

/// Start downloading, verifying and installing a model (and its required
/// shared resources) on a background thread.
#[tauri::command(async)]
pub fn install_model(app: AppHandle, model_id: String) -> Result<(), String> {
    start_install(&app, &model_id)
}

/// Pause a running download; the partial file is kept for resuming.
#[tauri::command(async)]
pub fn pause_install(app: AppHandle, model_id: String) -> Result<(), String> {
    signal_download(&app, &model_id, DOWNLOAD_PAUSE)
}

/// Cancel a running download; the partial file is discarded.
#[tauri::command(async)]
pub fn cancel_install(app: AppHandle, model_id: String) -> Result<(), String> {
    signal_download(&app, &model_id, DOWNLOAD_CANCEL)
}

/// Keep the same download event contract as typing models. Only the caller
/// that owns the translation lock can publish updates for this operation.
fn translation_download(
    app: &AppHandle,
    id: &str,
    install: impl FnOnce(&mut dyn FnMut(u64, u64)) -> Result<(), String>,
) -> Result<(), String> {
    use crate::app::{DownloadProgressEvent, EVENT_DOWNLOAD_PROGRESS};
    use std::time::{Duration, Instant};
    let emit = |phase: &str, downloaded: u64, total: u64| {
        let _ = app.emit_to(
            "main",
            EVENT_DOWNLOAD_PROGRESS,
            DownloadProgressEvent {
                id: id.into(),
                phase: phase.into(),
                downloaded,
                total,
                percent: downloaded as f64 * 100.0 / total.max(1) as f64,
                error: None,
            },
        );
    };
    let mut last = Instant::now();
    let mut counts = (0, 0);
    let result = install(&mut |downloaded, total| {
        counts = (downloaded, total);
        if downloaded == 0 || downloaded == total || last.elapsed() >= Duration::from_millis(100) {
            emit(
                if downloaded == total {
                    "verifying"
                } else {
                    "downloading"
                },
                downloaded,
                total,
            );
            last = Instant::now();
        }
    });
    if counts.1 > 0 {
        emit(
            if result.is_ok() {
                "installed"
            } else {
                "failed"
            },
            counts.0,
            counts.1,
        );
    }
    result
}

/// Preview a single direction without creating files or accessing the network.
#[tauri::command(async)]
pub fn preview_translation(
    state: State<'_, AppState>,
    source: String,
    target: String,
) -> Result<[u64; 3], String> {
    let pair = talknib_model_manager::translation::Pair::new(&source, &target)?;
    Ok(pair.download_plan(&state.paths.models_dir().join("translation")))
}

/// Pack operations share the settings lock so activation and deletion cannot race.
#[tauri::command(async)]
pub fn manage_translation_pack(
    app: AppHandle,
    state: State<'_, AppState>,
    code: String,
    direction: talknib_model_manager::translation::Direction,
    remove: bool,
) -> Result<(), String> {
    let bindings = app.state::<crate::shortcuts::Bindings>();
    let _saving = bindings
        .save_lock
        .try_lock()
        .map_err(|_| "Another model or settings change is in progress. Try again shortly.")?;
    let directory = state.paths.models_dir().join("translation");
    let result = if remove {
        if state.sessions.state().is_active() {
            return Err("Finish dictation before removing translation files.".into());
        }
        let settings = state
            .settings
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let active = match (&settings.language, &settings.translation_target) {
            (Some(source), Some(target)) => Some(talknib_model_manager::translation::Pair::new(
                source, target,
            )?),
            _ => None,
        };
        drop(settings);
        direction.remove(&directory, &code, active.as_ref())
    } else {
        translation_download(&app, &format!("translation:{code}"), |progress| {
            direction.install(&directory, &code, progress)
        })
    };
    // A failed request may have completed one direction or installed shared files.
    state.emit_snapshot(&app);
    result
}

/// Delete an installed model. The active model cannot be deleted.
#[tauri::command(async)]
pub fn uninstall_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<(), String> {
    let result = state.models.delete_model(&model_id).map_err(|e| match e {
        ModelError::ModelInUse(_) => {
            "The active model cannot be deleted. Activate another model first.".to_string()
        }
        ModelError::AlreadyInProgress(_) => {
            "The model is being installed right now. Cancel the installation first.".to_string()
        }
        ModelError::UnknownModel(_) => format!("Unknown model: {model_id}"),
        ModelError::NotInstalled(_) => "The model is not installed.".to_string(),
        other => other.to_string(),
    });
    if result.is_ok() {
        state.emit_snapshot(&app);
    }
    result
}

/// Make an installed model the active one and load it into the engine.
#[tauri::command(async)]
pub fn set_active_model(
    app: AppHandle,
    state: State<'_, AppState>,
    model_id: String,
) -> Result<(), String> {
    activate_model_blocking(&state, &app, &model_id)
}

/// Start a final-typing recording session (called from the button).
#[tauri::command(async)]
pub fn start_session(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    let result = start_session_blocking(&state, &app);
    if let Err(e) = &result {
        state.set_notice(&app, Some(e.clone()));
    }
    result
}

/// Start dictation from the in-app button: load the model if needed, hide the
/// TalkNib window so the user's previous application regains focus, then start
/// recording with that application as the insertion target.
#[tauri::command(async)]
pub fn start_session_from_ui(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    if state.sessions.state().is_active() {
        return Err("A dictation session is already active.".to_string());
    }
    let settings = state
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let Some(model_id) = settings.active_model.clone() else {
        return Err(
            "No model selected. Install and activate a model on the Models page.".to_string(),
        );
    };
    // Keep the dashboard visible while macOS asks for authorization.
    #[cfg(target_os = "macos")]
    if let Err(message) = talknib_audio::ensure_microphone_access() {
        state.emit_snapshot(&app);
        return Err(message);
    }
    let loaded = state.engine.loaded_model();
    if loaded.as_ref().map(|m| m.model_id.as_str()) != Some(model_id.as_str()) {
        load_engine_blocking(&state, &app, &model_id)?;
    }
    if cfg!(target_os = "linux") && !state.injector.capabilities().target_capture {
        return start_session_blocking(&state, &app);
    }
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.hide();
    }
    // Hiding the window alone leaves the app active on macOS, so the previous
    // application would not regain focus and TalkNib would capture itself as
    // the target. Hide the whole app (activates the previous app).
    #[cfg(target_os = "macos")]
    let _ = app.hide();
    let app = app.clone();
    std::thread::spawn(move || {
        // Give the previously focused application time to become frontmost
        // again before the target application is captured.
        std::thread::sleep(std::time::Duration::from_millis(450));
        let state = app.state::<AppState>();
        if let Err(e) = start_session_blocking(&state, &app) {
            crate::show_main_window(&app);
            eprintln!("talknib: cannot start session: {e}");
            state.set_notice(&app, Some(e));
        }
    });
    Ok(())
}

/// Stop the recording and finish transcription + insertion.
#[tauri::command(async)]
pub fn stop_session(state: State<'_, AppState>) -> Result<(), String> {
    state.sessions.stop().map_err(|e| e.to_string())
}

/// Cancel the recording; live mode: text already committed stays.
#[tauri::command(async)]
pub fn cancel_session(state: State<'_, AppState>) -> Result<(), String> {
    state.sessions.cancel().map_err(|e| e.to_string())
}

/// Pause the recording: microphone audio is no longer sent to the engine.
#[tauri::command(async)]
pub fn pause_session(state: State<'_, AppState>) -> Result<(), String> {
    state.sessions.pause().map_err(|e| e.to_string())
}

/// Resume a paused recording.
#[tauri::command(async)]
pub fn resume_session(state: State<'_, AppState>) -> Result<(), String> {
    state.sessions.resume().map_err(|e| e.to_string())
}

/// Apply and persist settings. Re-registers the global hotkey when it changes.
#[tauri::command(async)]
pub fn update_settings(
    app: AppHandle,
    state: State<'_, AppState>,
    update: SettingsUpdate,
) -> Result<AppSnapshot, String> {
    // Serialize the settings transaction without blocking native shortcut callbacks.
    let bindings = app.state::<crate::shortcuts::Bindings>();
    let _saving = bindings
        .save_lock
        .try_lock()
        .map_err(|_| "Another save is in progress.")?;
    let current = state
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let next = Settings {
        translation_target: update.translation_target,
        language: update
            .language
            .map(|l| l.trim().to_string())
            .filter(|l| !l.is_empty()),
        hotkey: update.hotkey.trim().to_string(),
        shortcuts: update.shortcuts,
        dictionary: update.dictionary,
        input_device: update
            .input_device
            .map(|d| d.trim().to_string())
            .filter(|d| !d.is_empty()),
        injection_method: update.injection_method,
        restore_clipboard: update.restore_clipboard,
        paste_settle_ms: update.paste_settle_ms,
        recognition_mode: update.recognition_mode,
        show_widget: update.show_widget,
        ..current.clone()
    };
    next.validate().map_err(|e| e.to_string())?;
    if state.sessions.state().is_active()
        && (next.recognition_mode != current.recognition_mode
            || next.translation_target != current.translation_target
            || next.language != current.language)
    {
        return Err("Finish dictation before changing modes or languages.".into());
    }

    // A fixed language must be supported by the active model.
    if let (Some(language), Some(model_id)) = (&next.language, &next.active_model) {
        let supported = state
            .catalog
            .model(model_id)
            .map(|m| m.supports_language(language))
            .unwrap_or(false);
        if !supported {
            return Err(format!(
                "Language '{language}' is not supported by the active model. Choose another language or Automatic."
            ));
        }
    }

    if let Some(target) = &next.translation_target {
        let source = next
            .language
            .as_deref()
            .ok_or("Choose a spoken language.")?;
        let pair = talknib_model_manager::translation::Pair::new(source, target)?;
        if update.repair_translation
            || next.language != current.language
            || next.translation_target != current.translation_target
        {
            translation_download(&app, "translation:pair", |progress| {
                pair.install(&state.paths.models_dir().join("translation"), progress)
            })
            .map_err(|error| {
                format!("Translation setup failed: {error}. Check your connection and save again.")
            })?;
        }
    }

    if next.hotkey != current.hotkey
        || next.shortcuts != current.shortcuts
        || update.retry_shortcuts
    {
        crate::shortcuts::apply(&app, &next, true)?;
    } else {
        next.save(&state.paths.config_file())
            .map_err(|e| e.to_string())?;
    }
    let show_widget_changed = next.show_widget != current.show_widget;
    *state
        .settings
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = next;
    if show_widget_changed {
        update_widget_visibility(&app, &state, &state.sessions.state());
    }
    let snapshot = state.snapshot();
    state.broadcast(&app, &snapshot);
    Ok(snapshot)
}

/// Microphone permission and permission to insert text are independent.
#[tauri::command(async)]
pub fn microphone_access(app: AppHandle, state: State<'_, AppState>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let result = if matches!(talknib_audio::microphone_status(), "denied" | "restricted") {
        std::process::Command::new("/usr/bin/open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone")
            .spawn()
            .map(|_| ())
            .map_err(|e| e.to_string())
    } else {
        talknib_audio::ensure_microphone_access()
    };
    #[cfg(not(target_os = "macos"))]
    let result = Ok(());
    state.emit_snapshot(&app);
    result
}

/// Ask the operating system for injection permissions (may show a prompt).
#[tauri::command(async)]
pub fn request_permissions(app: AppHandle, state: State<'_, AppState>) -> AppSnapshot {
    let _ = state.injector.request_permissions();
    let snapshot = state.snapshot();
    state.broadcast(&app, &snapshot);
    snapshot
}

/// Restrict browser handoff to the links displayed in About.
#[tauri::command(async)]
pub fn open_project_link(url: String) -> Result<(), String> {
    match url.as_str() {
        "https://talknib.github.io/"
        | "https://github.com/alifirozjaei/TalkNib"
        | "https://github.com/alifirozjaei/TalkNib/releases"
        | "https://github.com/alifirozjaei/TalkNib/releases/latest" => {}
        _ => return Err("Unknown project link.".into()),
    }

    #[cfg(target_os = "macos")]
    let launcher = "/usr/bin/open";
    #[cfg(target_os = "windows")]
    let launcher = "explorer.exe";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let launcher = "xdg-open";

    let mut command = std::process::Command::new(launcher);
    command.arg(url);
    // Explorer can hand off to an existing process and exit with a nonzero code.
    #[cfg(target_os = "windows")]
    return command.spawn().map(|_| ()).map_err(|e| e.to_string());

    #[cfg(not(target_os = "windows"))]
    let status = command.status().map_err(|error| error.to_string())?;
    #[cfg(not(target_os = "windows"))]
    if status.success() {
        Ok(())
    } else {
        Err("Could not open the link in your browser.".into())
    }
}

/// Dismiss the current notice banner.
#[tauri::command(async)]
pub fn clear_notice(app: AppHandle, state: State<'_, AppState>) {
    state.set_notice(&app, None);
}

/// Show and focus the main window (used by the frontend if it needs to).
#[tauri::command(async)]
pub fn show_main_window(app: AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

#[tauri::command(async)]
pub fn get_widget_state(state: State<'_, AppState>) -> crate::app::WidgetState {
    state.widget_state()
}
