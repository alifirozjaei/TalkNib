//! Application state, snapshot types and the logic shared by Tauri commands,
//! the global hotkey handler and the tray menu.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::Receiver;
use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use talknib_asr::{AsrEngine, ModelLoadRequest, RecognitionMode};
use talknib_asr_tiny::TinyAsrEngine;
use talknib_core::AppPaths;
use talknib_injection::{
    InjectionCapabilities, InjectionMethod, InsertOptions, PermissionState, TextInjector,
    platform_injector,
};
use talknib_model_manager::{
    ControlAction, InstallOutcome, InstallProgress, ModelCatalog, ModelError, ModelManager,
    ModelState, SharedKind,
};
use talknib_session::{
    AudioBackend, CpalAudioBackend, InputLevel, LivePreview, SessionEvent, SessionManager,
    SessionState, StartRequest,
};
use talknib_settings::{InjectionMethodSetting, RecognitionModeSetting, Settings};

/// Event carrying a fresh [`AppSnapshot`] whenever something changed.
pub const EVENT_SNAPSHOT: &str = "talknib://snapshot";
/// Event carrying [`DownloadProgressEvent`] during model downloads.
pub const EVENT_DOWNLOAD_PROGRESS: &str = "talknib://download-progress";
/// Event carrying [`LivePreview`] updates while a session is recording/processing.
pub const EVENT_PREVIEW: &str = "talknib://preview";

pub const DOWNLOAD_CONTINUE: u8 = 0;
pub const DOWNLOAD_PAUSE: u8 = 1;
pub const DOWNLOAD_CANCEL: u8 = 2;

// ---------------------------------------------------------------------------
// Snapshot types sent to the frontend (camelCase JSON)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    /// `"no_model" | "loading" | "loaded" | "error"`
    pub state: String,
    pub model_id: Option<String>,
    pub languages: Vec<String>,
    pub chunk_ms: u32,
    pub thread_count: u32,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelView {
    pub id: String,
    pub display_name: String,
    pub languages: Vec<String>,
    pub language_variants: Vec<String>,
    pub version: String,
    pub download_size: u64,
    pub installed_size: u64,
    pub license: String,
    pub attribution: String,
    pub engine_version: String,
    /// `"not_installed" | "paused" | "installed" | "update_available" | ...`
    pub state: String,
    /// Bytes of a resumable partial download (0 when none).
    pub downloaded_bytes: u64,
    /// Failed message or installed version for updates.
    pub state_detail: Option<String>,
    pub is_active: bool,
    pub requires: Vec<String>,
    pub optional: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedView {
    pub id: String,
    pub display_name: String,
    pub kind: String,
    pub required: bool,
    pub installed: bool,
    pub version: String,
    pub installed_size: u64,
    pub license: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SettingsSnapshot {
    pub active_model: Option<String>,
    pub language: Option<String>,
    pub translation_target: Option<String>,
    pub translation_languages: Vec<String>,
    pub translation_pack_bytes: std::collections::BTreeMap<&'static str, u64>,
    pub hotkey: String,
    pub shortcuts: std::collections::BTreeMap<String, String>,
    pub dictionary: std::collections::BTreeMap<String, String>,
    pub input_device: Option<String>,
    pub injection_method: String,
    pub restore_clipboard: bool,
    pub paste_settle_ms: u64,
    pub recognition_mode: String,
    pub show_widget: bool,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct HotkeySnapshot {
    pub accelerator: String,
    pub registered: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectorSnapshot {
    pub name: String,
    pub capabilities: InjectionCapabilities,
    pub permissions: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastTranscription {
    pub text: String,
    pub model_id: Option<String>,
    pub injected: bool,
    pub method: Option<String>,
    pub clipboard_restored: Option<bool>,
    pub warnings: Vec<String>,
    pub target_app: Option<String>,
    pub at_ms: u64,
    pub audio_ms: u64,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AppSnapshot {
    #[cfg(target_os = "macos")]
    pub microphone_permission: &'static str,
    pub version: String,
    pub data_dir: String,
    pub engine: EngineSnapshot,
    pub models: Vec<ModelView>,
    pub installed_translation_packs: std::collections::BTreeMap<String, Vec<&'static str>>,
    pub shared: Vec<SharedView>,
    pub settings: SettingsSnapshot,
    pub session: SessionState,
    pub preview: Option<LivePreview>,
    pub last_transcription: Option<LastTranscription>,
    pub injector: InjectorSnapshot,
    pub hotkey: HotkeySnapshot,
    pub storage_bytes: u64,
    pub active_downloads: Vec<String>,
    pub notice: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadProgressEvent {
    pub id: String,
    /// `"downloading" | "verifying" | "installing" | "installed" | "paused" | "cancelled" | "failed"`
    pub phase: String,
    pub downloaded: u64,
    pub total: u64,
    pub percent: f64,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceView {
    pub id: String,
    pub name: String,
    pub is_default: bool,
    pub sample_rate: u32,
    pub channels: u16,
}

// ---------------------------------------------------------------------------
// Application state
// ---------------------------------------------------------------------------

pub struct AppState {
    pub paths: AppPaths,
    pub catalog: Arc<ModelCatalog>,
    pub models: Arc<ModelManager>,
    pub settings: Mutex<Settings>,
    pub engine: Arc<TinyAsrEngine>,
    pub injector: Arc<dyn TextInjector>,
    pub sessions: Arc<SessionManager>,
    pub engine_loading: Mutex<Option<String>>,
    pub engine_error: Mutex<Option<String>>,
    pub hotkey_status: RwLock<HotkeySnapshot>,
    input_level: RwLock<Option<InputLevel>>,
    pub preview: RwLock<Option<LivePreview>>,
    pub last_transcription: RwLock<Option<LastTranscription>>,
    pub downloads: Mutex<HashMap<String, Arc<AtomicU8>>>,
    pub notice: Mutex<Option<String>>,
    start_guard: AtomicBool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WidgetState {
    input_level: Option<InputLevel>,
    session: SessionState,
    preview: Option<LivePreview>,
    settings: WidgetSettings,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct WidgetSettings {
    model: Option<String>,
    language: Option<String>,
    show_widget: bool,
}

impl AppState {
    pub fn widget_state(&self) -> WidgetState {
        let session = self.sessions.state();
        let settings = {
            let prefs = self.settings.lock().unwrap_or_else(PoisonError::into_inner);
            let model = prefs
                .active_model
                .as_deref()
                .and_then(|id| self.catalog.model(id));
            WidgetSettings {
                show_widget: prefs.show_widget,
                model: model.map(|m| m.display_name.clone()),
                language: prefs
                    .translation_target
                    .as_ref()
                    .map(|to| format!("{} → {to}", prefs.language.as_deref().unwrap_or("?")))
                    .or_else(|| prefs.language.clone())
                    .or_else(|| {
                        let languages = &model?.languages;
                        (languages.len() == 1).then(|| languages[0].clone())
                    }),
            }
        };
        let input_level = (*self
            .input_level
            .read()
            .unwrap_or_else(PoisonError::into_inner))
        .filter(|level| session.session_id() == Some(level.session_id));
        let preview = self
            .preview
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
            .filter(|p| session.is_active() && session.session_id() == Some(p.session_id));
        WidgetState {
            session,
            preview,
            settings,
            input_level,
        }
    }

    /// Build the state around the data directory. Returns the state and the
    /// session event receiver that must be forwarded to the UI.
    pub fn new(paths: AppPaths) -> Result<(Self, Receiver<SessionEvent>), String> {
        paths.ensure_layout().map_err(|e| {
            format!(
                "cannot create data directory {}: {e}",
                paths.root().display()
            )
        })?;
        let catalog = Arc::new(ModelCatalog::embedded().map_err(|e| e.to_string())?);
        let models = Arc::new(ModelManager::new(Arc::clone(&catalog), paths.models_dir()));

        let (mut settings, notice) = match Settings::load(&paths.config_file()) {
            Ok(Some(settings)) => (settings, None),
            Ok(None) => (Settings::default(), None),
            Err(e) => (
                Settings::default(),
                Some(format!(
                    "Configuration could not be loaded ({e}). Defaults are in use."
                )),
            ),
        };

        // Reconcile the active model with what is actually installed.
        if let Some(active) = settings.active_model.clone() {
            let installed = models
                .state(&active)
                .map(|state| state.is_installed())
                .unwrap_or(false);
            if installed {
                let _ = models.set_active_model(Some(&active));
            } else {
                settings.active_model = None;
                let _ = settings.save(&paths.config_file());
            }
        }

        let injector: Arc<dyn TextInjector> = platform_injector();
        let (asr_tx, asr_rx) = crossbeam_channel::unbounded();
        let engine = Arc::new(TinyAsrEngine::new(asr_tx).map_err(|e| e.to_string())?);
        let audio: Arc<dyn AudioBackend> = Arc::new(CpalAudioBackend);
        let sessions = Arc::new(
            SessionManager::new(
                Arc::clone(&engine) as Arc<dyn AsrEngine>,
                Arc::clone(&injector),
                audio,
                asr_rx,
            )
            .map_err(|e| e.to_string())?,
        );
        let session_events = sessions
            .take_events()
            .ok_or("session event channel is unavailable")?;

        let state = Self {
            paths,
            catalog,
            models,
            settings: Mutex::new(settings),
            engine,
            injector,
            sessions,
            engine_loading: Mutex::new(None),
            engine_error: Mutex::new(None),
            hotkey_status: RwLock::new(HotkeySnapshot::default()),
            input_level: RwLock::new(None),
            preview: RwLock::new(None),
            last_transcription: RwLock::new(None),
            downloads: Mutex::new(HashMap::new()),
            notice: Mutex::new(notice),
            start_guard: AtomicBool::new(false),
        };
        Ok((state, session_events))
    }

    /// Build a complete snapshot for the UI.
    pub fn snapshot(&self) -> AppSnapshot {
        let settings = self
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let active_model = settings.active_model.clone();

        // Engine status: the worker is the source of truth for "loaded".
        let loaded = self.engine.loaded_model();
        let loading = self
            .engine_loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let error = self
            .engine_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let engine = if let Some(loaded) = loaded {
            EngineSnapshot {
                state: "loaded".into(),
                model_id: Some(loaded.model_id),
                languages: loaded.languages,
                chunk_ms: loaded.chunk_ms,
                thread_count: loaded.thread_count,
                error: None,
            }
        } else if let Some(id) = loading {
            EngineSnapshot {
                state: "loading".into(),
                model_id: Some(id),
                ..Default::default()
            }
        } else {
            EngineSnapshot {
                state: if error.is_some() { "error" } else { "no_model" }.into(),
                model_id: active_model.clone(),
                error,
                ..Default::default()
            }
        };

        let models = self
            .catalog
            .models()
            .iter()
            .map(|entry| {
                let (state, downloaded_bytes, state_detail) = match self.models.state(&entry.id) {
                    Ok(state) => describe_model_state(&state),
                    Err(e) => ("failed".into(), 0, Some(e.to_string())),
                };
                ModelView {
                    id: entry.id.clone(),
                    display_name: entry.display_name.clone(),
                    languages: entry.languages.clone(),
                    language_variants: entry.language_variants.clone(),
                    version: entry.version.clone(),
                    download_size: entry.download_size,
                    installed_size: entry.installed_size,
                    license: entry.license.clone(),
                    attribution: entry.attribution.clone(),
                    engine_version: entry.engine_version.clone(),
                    state,
                    downloaded_bytes,
                    state_detail,
                    is_active: active_model.as_deref() == Some(entry.id.as_str()),
                    requires: entry.requires.clone(),
                    optional: entry.optional.clone(),
                }
            })
            .collect();

        let shared = self
            .catalog
            .shared_resources()
            .iter()
            .map(|resource| SharedView {
                id: resource.id.clone(),
                display_name: resource.display_name.clone(),
                kind: match resource.kind {
                    SharedKind::Vad => "vad",
                    SharedKind::Paragraphing => "paragraphing",
                    SharedKind::LanguageId => "language_id",
                }
                .into(),
                required: resource.required,
                installed: self.models.shared_is_installed(&resource.id),
                version: resource.version.clone(),
                installed_size: resource.installed_size,
                license: resource.license.clone(),
            })
            .collect();

        let settings_snapshot = SettingsSnapshot {
            active_model,
            language: settings.language.clone(),
            translation_target: settings.translation_target.clone(),
            translation_languages: talknib_model_manager::translation::languages(),
            translation_pack_bytes: talknib_model_manager::translation::pack_sizes(),
            hotkey: settings.hotkey.clone(),
            shortcuts: settings.shortcuts.clone(),
            dictionary: settings.dictionary.clone(),
            input_device: settings.input_device.clone(),
            injection_method: method_setting_name(settings.injection_method).to_string(),
            restore_clipboard: settings.restore_clipboard,
            paste_settle_ms: settings.paste_settle_ms,
            recognition_mode: recognition_mode_setting_name(settings.recognition_mode).to_string(),
            show_widget: settings.show_widget,
        };

        let capabilities = self.injector.capabilities();
        let injector = InjectorSnapshot {
            name: self.injector.name().to_string(),
            capabilities,
            permissions: permission_name(self.injector.check_permissions()).to_string(),
        };

        let mut active_downloads: Vec<String> = self
            .downloads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .keys()
            .cloned()
            .collect();
        active_downloads.sort();

        AppSnapshot {
            #[cfg(target_os = "macos")]
            microphone_permission: talknib_audio::microphone_status(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            data_dir: self.paths.root().display().to_string(),
            engine,
            models,
            installed_translation_packs: talknib_model_manager::translation::installed_directions(
                &self.paths.models_dir().join("translation"),
            ),
            shared,
            settings: settings_snapshot,
            session: self.sessions.state(),
            preview: self
                .preview
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            last_transcription: self
                .last_transcription
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            injector,
            hotkey: self
                .hotkey_status
                .read()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            storage_bytes: self.models.storage_usage().total_bytes(),
            active_downloads,
            notice: self
                .notice
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
        }
    }

    pub fn emit_snapshot(&self, app: &AppHandle) {
        self.broadcast(app, &self.snapshot());
    }

    pub fn broadcast(&self, app: &AppHandle, snapshot: &AppSnapshot) {
        let _ = app.emit_to("main", EVENT_SNAPSHOT, snapshot);
        let _ = app.emit_to("widget", "talknib://widget-state", self.widget_state());
    }

    pub fn set_notice(&self, app: &AppHandle, message: Option<String>) {
        *self.notice.lock().unwrap_or_else(PoisonError::into_inner) = message;
        self.emit_snapshot(app);
    }
}

fn describe_model_state(state: &ModelState) -> (String, u64, Option<String>) {
    match state {
        ModelState::NotInstalled => ("not_installed".into(), 0, None),
        ModelState::Downloading { downloaded, .. } => ("downloading".into(), *downloaded, None),
        ModelState::Paused { downloaded, .. } => ("paused".into(), *downloaded, None),
        ModelState::Verifying => ("verifying".into(), 0, None),
        ModelState::Installing => ("installing".into(), 0, None),
        ModelState::Installed => ("installed".into(), 0, None),
        ModelState::Loading => ("loading".into(), 0, None),
        ModelState::Loaded => ("loaded".into(), 0, None),
        ModelState::Failed { message } => ("failed".into(), 0, Some(message.clone())),
        ModelState::UpdateAvailable { installed_version } => (
            "update_available".into(),
            0,
            Some(installed_version.clone()),
        ),
    }
}

pub fn method_setting_name(method: InjectionMethodSetting) -> &'static str {
    match method {
        InjectionMethodSetting::Auto => "auto",
        InjectionMethodSetting::Native => "native",
        InjectionMethodSetting::Clipboard => "clipboard",
    }
}

pub fn injection_method(method: InjectionMethodSetting) -> InjectionMethod {
    match method {
        InjectionMethodSetting::Auto => InjectionMethod::Auto,
        InjectionMethodSetting::Native => InjectionMethod::Native,
        InjectionMethodSetting::Clipboard => InjectionMethod::Clipboard,
    }
}

pub fn recognition_mode(setting: RecognitionModeSetting) -> RecognitionMode {
    match setting {
        RecognitionModeSetting::Final => RecognitionMode::Final,
        RecognitionModeSetting::Live => RecognitionMode::Live,
    }
}

pub fn recognition_mode_setting_name(setting: RecognitionModeSetting) -> &'static str {
    match setting {
        RecognitionModeSetting::Final => "final",
        RecognitionModeSetting::Live => "live",
    }
}

/// Insertion method used for a session. In live mode `Auto` prefers native
/// Unicode typing on macOS: the clipboard-first `Auto` policy is meant for
/// one-shot final insertion and would churn the clipboard for every committed
/// segment.
pub fn insert_method_for_mode(
    setting: InjectionMethodSetting,
    mode: RecognitionMode,
) -> InjectionMethod {
    match (setting, mode) {
        (InjectionMethodSetting::Auto, RecognitionMode::Live) if cfg!(target_os = "macos") => {
            InjectionMethod::Native
        }
        _ => injection_method(setting),
    }
}

fn permission_name(permission: PermissionState) -> &'static str {
    match permission {
        PermissionState::Granted => "granted",
        PermissionState::Denied => "denied",
        PermissionState::NotRequired => "not_required",
        PermissionState::Unknown => "unknown",
    }
}

pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Engine loading and model activation
// ---------------------------------------------------------------------------

/// Load `model_id` into the engine on the calling (background) thread.
pub fn load_engine_blocking(
    state: &AppState,
    app: &AppHandle,
    model_id: &str,
) -> Result<(), String> {
    {
        *state
            .engine_loading
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(model_id.to_string());
        *state
            .engine_error
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = None;
    }
    state.emit_snapshot(app);

    let request = ModelLoadRequest {
        model_id: model_id.to_string(),
        model_dir: state.models.model_dir(model_id),
        shared_dir: state.models.shared_dir(),
        threads: None,
        paragraphing: false,
    };
    let result = state.engine.load_model(&request);
    *state
        .engine_loading
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = None;
    match result {
        Ok(info) => {
            *state
                .engine_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = None;
            eprintln!(
                "talknib: loaded model {} (languages: {}, {} ms chunks, {} threads)",
                info.model_id,
                info.languages.join(", "),
                info.chunk_ms,
                info.thread_count
            );
            state.emit_snapshot(app);
            Ok(())
        }
        Err(e) => {
            let message = e.to_string();
            *state
                .engine_error
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = Some(message.clone());
            state.emit_snapshot(app);
            Err(message)
        }
    }
}

/// Make `model_id` the active model, persist the choice and load it.
pub fn activate_model_blocking(
    state: &AppState,
    app: &AppHandle,
    model_id: &str,
) -> Result<(), String> {
    let bindings = app.state::<crate::shortcuts::Bindings>();
    let saving = bindings
        .save_lock
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let model_state = state.models.state(model_id).map_err(|e| e.to_string())?;
    if !model_state.is_installed() {
        return Err(format!("Model {model_id} is not installed."));
    }
    if state.sessions.state().is_active() {
        return Err("Cannot switch models while a recording is active.".to_string());
    }
    {
        let mut settings = state
            .settings
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let mut next = settings.clone();
        if let Some(source) = &next.language
            && !state
                .catalog
                .model(model_id)
                .is_some_and(|model| model.supports_language(source))
        {
            next.language = None;
            next.translation_target = None;
        }
        next.active_model = Some(model_id.to_string());
        next.validate().map_err(|e| e.to_string())?;
        next.save(&state.paths.config_file())
            .map_err(|e| e.to_string())?;
        *settings = next;
    }
    state
        .models
        .set_active_model(Some(model_id))
        .map_err(|e| e.to_string())?;
    drop(saving);
    load_engine_blocking(state, app, model_id)?;
    state.emit_snapshot(app);
    Ok(())
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

struct StartGuard<'a>(&'a AtomicBool);

impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

/// Start a final-typing session on the calling (background) thread.
pub fn start_session_blocking(state: &AppState, app: &AppHandle) -> Result<(), String> {
    start_with_hold(state, app, None)
}

pub fn start_with_hold(
    state: &AppState,
    app: &AppHandle,
    hold: Option<&crate::shortcuts::Hold>,
) -> Result<(), String> {
    if state
        .start_guard
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("A dictation session is already starting.".to_string());
    }
    let _guard = StartGuard(&state.start_guard);

    if state.sessions.state().is_active() {
        return Err("A dictation session is already active.".to_string());
    }

    let settings = state
        .settings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(model_id) = settings.active_model.clone() else {
        return Err(
            "No model selected. Install and activate a model on the Models page.".to_string(),
        );
    };

    if hold.is_some_and(|key| key.released()) {
        return Ok(());
    }

    #[cfg(target_os = "macos")]
    talknib_audio::ensure_microphone_access()?;

    // Lazy model loading: if the active model is not loaded yet, load it now.
    let loaded = state.engine.loaded_model();
    if loaded.as_ref().map(|m| m.model_id.as_str()) != Some(model_id.as_str()) {
        load_engine_blocking(state, app, &model_id)?;
    }

    let mode = recognition_mode(settings.recognition_mode);
    if hold.is_some_and(|key| key.released()) {
        return Ok(());
    }
    let translator = crate::translation::for_session(
        &settings,
        state.paths.models_dir().join("translation"),
        |source| {
            state
                .catalog
                .model(&model_id)
                .is_some_and(|model| model.supports_language(source))
        },
    )?;
    let request = StartRequest {
        translator,
        dictionary: settings.dictionary,
        mode,
        languages: settings.language.iter().cloned().collect(),
        beam: None,
        device_id: settings.input_device.clone(),
        // Wayland does not expose a trustworthy active window across clients.
        inject: !cfg!(target_os = "linux") || state.injector.capabilities().target_capture,
        insert_options: InsertOptions {
            method: insert_method_for_mode(settings.injection_method, mode),
            restore_clipboard: settings.restore_clipboard,
            paste_settle_ms: settings.paste_settle_ms,
            require_same_target: true,
        },
    };
    let id = state.sessions.start(request).map_err(|e| e.to_string())?;
    if let Some(key) = hold {
        key.attach(state, id);
    }
    Ok(())
}

/// Spawn a background thread that starts a session (used by the hotkey and tray).
pub fn spawn_start_session(app: &AppHandle) {
    let app = app.clone();
    thread::spawn(move || {
        let state = app.state::<AppState>();
        if let Err(e) = start_session_blocking(&state, &app) {
            eprintln!("talknib: cannot start session: {e}");
            state.set_notice(&app, Some(e));
        }
    });
}

/// Global hotkey / tray action: toggle recording.
pub fn on_hotkey(app: &AppHandle) {
    let state = app.state::<AppState>();
    match state.sessions.state() {
        SessionState::Recording { .. }
        | SessionState::Starting { .. }
        | SessionState::Paused { .. } => {
            if let Err(e) = state.sessions.stop() {
                state.set_notice(app, Some(format!("Could not stop recording: {e}")));
            }
        }
        // Repeated presses while the transcript is being produced are ignored.
        SessionState::Processing { .. } | SessionState::Injecting { .. } => {}
        _ => spawn_start_session(app),
    }
}

/// Show/hide the floating widget according to the session state.
pub fn update_widget_visibility(app: &AppHandle, state: &AppState, session: &SessionState) {
    let Some(widget) = app.get_webview_window("widget") else {
        return;
    };
    let show_enabled = state
        .settings
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .show_widget;
    if !show_enabled {
        let _ = widget.hide();
        return;
    }
    if session.is_active() {
        if !widget.is_visible().unwrap_or(false) {
            let _ = widget.show();
        }
        return;
    }
    if matches!(session, SessionState::Idle) {
        let _ = widget.hide();
    }
}

/// Forward session state changes and live previews to the UI.
pub fn spawn_session_event_thread(app: AppHandle, events: Receiver<SessionEvent>) {
    thread::Builder::new()
        .name("talknib-session-events".to_string())
        .spawn(move || {
            let mut hide_after: Option<Instant> = None;
            loop {
                let event = if let Some(deadline) = hide_after {
                    match events.recv_deadline(deadline) {
                        Ok(event) => event,
                        Err(crossbeam_channel::RecvTimeoutError::Disconnected) => break,
                        Err(crossbeam_channel::RecvTimeoutError::Timeout) => {
                            hide_after = None;
                            if !app.state::<AppState>().sessions.state().is_active()
                                && let Some(widget) = app.get_webview_window("widget") {
                                let _ = widget.hide();
                            }
                            continue;
                        }
                    }
                } else {
                    let Ok(event) = events.recv() else { break; };
                    event
                };
                match event {
                    SessionEvent::Level(level) => {
                        let state = app.state::<AppState>();
                        if matches!(state.sessions.state(), SessionState::Recording { session_id, .. } if session_id == level.session_id) {
                            *state.input_level.write().unwrap_or_else(PoisonError::into_inner) = Some(level);
                            if state.settings.lock().unwrap_or_else(PoisonError::into_inner).show_widget {
                                let _ = app.emit_to("widget", "talknib://input-level", level);
                            }
                        }
                    }
                    SessionEvent::Preview(preview) => {
                        let state = app.state::<AppState>();
                        // Only surface previews belonging to the current session.
                        if matches!(state.sessions.state(), SessionState::Recording {session_id,..} | SessionState::Paused {session_id,..} | SessionState::Processing {session_id} if session_id == preview.session_id) {
                            *state
                                .preview
                                .write()
                                .unwrap_or_else(PoisonError::into_inner) = Some(preview.clone());
                            let _ = app.emit_to("main", EVENT_PREVIEW, &preview);
                            if state.settings.lock().unwrap_or_else(PoisonError::into_inner).show_widget {
                                let _ = app.emit_to("widget", EVENT_PREVIEW, &preview);
                            }
                        }
                    }
                    SessionEvent::State(session_state) => {
                        // State names only: never transcript content.
                        eprintln!(
                            "talknib: session {} -> {}",
                            session_state
                                .session_id()
                                .map(|id| id.to_string())
                                .unwrap_or_else(|| "-".to_string()),
                            session_state.kind()
                        );
                        let state = app.state::<AppState>();
                        match &session_state {
                            SessionState::Completed {
                                text,
                                injected,
                                method,
                                clipboard_restored,
                                warnings,
                                target_app,
                                audio_ms,
                                ..
                            } if !text.is_empty() => {
                                let model_id = state
                                    .settings
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .active_model
                                    .clone();
                                *state
                                    .last_transcription
                                    .write()
                                    .unwrap_or_else(PoisonError::into_inner) =
                                    Some(LastTranscription {
                                        text: text.clone(),
                                        model_id,
                                        injected: *injected,
                                        method: method.clone(),
                                        clipboard_restored: *clipboard_restored,
                                        warnings: warnings.clone(),
                                        target_app: target_app.clone(),
                                        at_ms: now_unix_ms(),
                                        audio_ms: *audio_ms,
                                    });
                            }
                            SessionState::Error {
                                text: Some(text),
                                message,
                                ..
                            } if !text.is_empty() => {
                                let model_id = state
                                    .settings
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .active_model
                                    .clone();
                                *state
                                    .last_transcription
                                    .write()
                                    .unwrap_or_else(PoisonError::into_inner) =
                                    Some(LastTranscription {
                                        text: text.clone(),
                                        model_id,
                                        injected: false,
                                        method: None,
                                        clipboard_restored: None,
                                        warnings: vec![message.clone()],
                                        target_app: None,
                                        at_ms: now_unix_ms(),
                                        audio_ms: 0,
                                    });
                            }
                            SessionState::Recording { .. } | SessionState::Paused { .. } => {
                                // A new recording started: clear a stale notice.
                                *state.notice.lock().unwrap_or_else(PoisonError::into_inner) = None;
                            }
                            _ => {}
                        }
                        if !session_state.is_active() {
                            *state
                                .preview
                                .write()
                                .unwrap_or_else(PoisonError::into_inner) = None;
                        }
                        hide_after = (!session_state.is_active() && !matches!(session_state, SessionState::Idle))
                            .then(|| Instant::now() + Duration::from_millis(match &session_state {
                                SessionState::Error { .. } => 8000,
                                SessionState::Completed { text, .. } if text.is_empty() => 5500,
                                _ => 1700,
                            }));
                        update_widget_visibility(&app, &state, &session_state);
                        #[cfg(target_os = "linux")]
                        if !state.injector.capabilities().target_capture
                            && matches!(session_state, SessionState::Completed { .. } | SessionState::Error { .. })
                        {
                            crate::show_main_window(&app);
                        }
                        state.emit_snapshot(&app);
                    }
                }
            }
        }).expect("cannot start the session event forwarder");
}

// ---------------------------------------------------------------------------
// Model downloads
// ---------------------------------------------------------------------------

/// Start installing a model on a background thread.
pub fn start_install(app: &AppHandle, model_id: &str) -> Result<(), String> {
    let state = app.state::<AppState>();
    if state.catalog.model(model_id).is_none() {
        return Err(format!("Unknown model: {model_id}"));
    }
    {
        let mut downloads = state
            .downloads
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if downloads.contains_key(model_id) {
            return Err("Installation is already in progress.".to_string());
        }
        downloads.insert(
            model_id.to_string(),
            Arc::new(AtomicU8::new(DOWNLOAD_CONTINUE)),
        );
    }
    state.emit_snapshot(app);

    let worker_app = app.clone();
    let worker_id = model_id.to_owned();
    thread::Builder::new()
        .name(format!("talknib-install-{worker_id}"))
        .spawn(move || run_install(worker_app, worker_id))
        .map_err(|error| {
            state
                .downloads
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(model_id);
            state.emit_snapshot(app);
            format!("cannot start install thread: {error}")
        })?;
    Ok(())
}

/// Signal the running download of `model_id` to pause or cancel.
pub fn signal_download(app: &AppHandle, model_id: &str, signal: u8) -> Result<(), String> {
    let state = app.state::<AppState>();
    let control = state
        .downloads
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(model_id)
        .cloned();
    match control {
        Some(control) => {
            control.store(signal, Ordering::SeqCst);
            Ok(())
        }
        None => Err("No installation is in progress for this model.".to_string()),
    }
}

fn run_install(app: AppHandle, model_id: String) {
    let state = app.state::<AppState>();
    let control = state
        .downloads
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&model_id)
        .cloned()
        .unwrap_or_else(|| Arc::new(AtomicU8::new(DOWNLOAD_CONTINUE)));

    // Keep progress on the requested model even while it fetches shared resources.
    let shared_bytes = state
        .catalog
        .model(&model_id)
        .into_iter()
        .flat_map(|model| &model.requires)
        .filter(|id| !state.models.shared_is_installed(id))
        .filter_map(|id| state.catalog.shared(id))
        .map(|resource| resource.download_size)
        .sum::<u64>();
    let model_bytes = state
        .catalog
        .model(&model_id)
        .map_or(0, |model| model.download_size);
    let mut completed = 0;
    let mut current_size = 0;
    let mut last_counts = (0, shared_bytes + model_bytes);
    let mut last_emit = Instant::now() - Duration::from_secs(1);
    let mut last_percent = i32::MIN;
    let app_cb = app.clone();

    let result = state.models.install_model(&model_id, &mut |progress| {
        let emit = |phase: &str, downloaded: u64, total: u64, percent: f64| {
            let _ = app_cb.emit_to(
                "main",
                EVENT_DOWNLOAD_PROGRESS,
                DownloadProgressEvent {
                    id: model_id.clone(),
                    phase: phase.to_string(),
                    downloaded,
                    total,
                    percent,
                    error: None,
                },
            );
        };
        match &progress {
            InstallProgress::Downloading {
                downloaded, total, ..
            } => {
                current_size = *total;
                let done = completed + *downloaded;
                let expected = if progress.artifact_id() == model_id {
                    completed + *total
                } else {
                    last_counts.1.max(completed + *total + model_bytes)
                };
                last_counts = (done, expected);
                let percent = done as f64 * 100.0 / expected.max(1) as f64;
                let bucket = percent as i32;
                if (last_percent == i32::MIN
                    || (bucket != last_percent
                        && last_emit.elapsed() >= Duration::from_millis(150)))
                    || downloaded == total
                {
                    last_percent = bucket;
                    last_emit = Instant::now();
                    emit("downloading", done, expected, percent);
                }
            }
            InstallProgress::Verifying { .. } | InstallProgress::Installing { .. } => {
                last_percent = i32::MIN;
                let phase = if matches!(progress, InstallProgress::Verifying { .. }) {
                    "verifying"
                } else {
                    "installing"
                };
                let (done, total) = last_counts;
                emit(
                    phase,
                    done,
                    total,
                    done as f64 * 100.0 / total.max(1) as f64,
                );
            }
            InstallProgress::Installed { .. } => {
                completed += current_size;
                current_size = 0;
                last_percent = i32::MIN;
                // The outer result emits the terminal event after all dependencies.
            }
        }
        match control.load(Ordering::SeqCst) {
            DOWNLOAD_PAUSE => ControlAction::Pause,
            DOWNLOAD_CANCEL => ControlAction::Cancel,
            _ => ControlAction::Continue,
        }
    });

    state
        .downloads
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(&model_id);

    let finish_event = |phase: &str, error: Option<String>, downloaded: u64, total: u64| {
        let percent = if total > 0 {
            downloaded as f64 * 100.0 / total as f64
        } else {
            0.0
        };
        let _ = app.emit_to(
            "main",
            EVENT_DOWNLOAD_PROGRESS,
            DownloadProgressEvent {
                id: model_id.clone(),
                phase: phase.to_string(),
                downloaded,
                total,
                percent,
                error,
            },
        );
    };

    match result {
        Ok(InstallOutcome::Installed) => {
            finish_event("installed", None, 0, 0);
            // First installed model becomes the active one automatically.
            let needs_active = state
                .settings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .active_model
                .is_none();
            if needs_active && let Err(e) = activate_model_blocking(&state, &app, &model_id) {
                state.set_notice(&app, Some(e));
            }
        }
        Ok(InstallOutcome::Paused { downloaded, total }) => {
            finish_event("paused", None, downloaded, total);
        }
        Err(ModelError::Cancelled) => finish_event("cancelled", None, 0, 0),
        Err(e) => finish_event("failed", Some(e.to_string()), 0, 0),
    }
    state.emit_snapshot(&app);
}
