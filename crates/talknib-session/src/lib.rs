//! Recording session lifecycle for TalkNib.
//!
//! The session manager orchestrates one recording at a time:
//!
//! ```text
//! start() ─► capture target app ─► start audio ─► start engine session
//!         ─► Recording ⇄ Paused ─(Stop / mic error)─► finish audio ─► finish engine
//!         ─► Processing ─► (Final) Injecting ─► Completed | (Live) Completed
//!         └─(Cancel)─► Cancelled (nothing further is inserted)
//! ```
//!
//! # Modes
//!
//! * **Final** ([`RecognitionMode::Final`]): the transcript is inserted once,
//!   after the recording has ended.
//! * **Live** ([`RecognitionMode::Live`]): the engine streams `Partial` and
//!   `Commit` events while the user speaks. Only committed words are inserted,
//!   exactly once and strictly in order. Partials are surfaced as
//!   [`SessionEvent::Preview`] for the widget/Dashboard and are never typed.
//!   Because no OS offers a reliable way to identify text TalkNib inserted
//!   inside a foreign control, committed text is never edited or deleted:
//!   cancellation stops future insertions but cannot remove text that was
//!   already committed.
//!
//! Every recording gets a monotonically increasing [`SessionId`]. The manager
//! routes engine events by session id, so events of a previous session can
//! never influence the current one.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, TryRecvError, select, unbounded};
use serde::{Deserialize, Serialize};

use talknib_asr::{
    AsrEngine, AsrEvent, RecognitionMode, SessionId, SessionParams, Word, words_to_text,
};
use talknib_audio::{AudioCapture, AudioError, AudioEvent, CaptureOptions, CaptureStats};
use talknib_injection::{InjectionMethod, InsertOptions, TargetContext, TextInjector};

/// Maximum time to wait for the engine's terminal event after `finish_session`.
const FINALIZE_TIMEOUT: Duration = Duration::from_secs(180);

// ---------------------------------------------------------------------------
// Audio backend abstraction (real cpal backend + test doubles)
// ---------------------------------------------------------------------------

/// A running audio capture owned by a session worker.
pub trait AudioCaptureHandle: Send {
    /// 16 kHz mono chunks and the optional terminal disconnection event.
    fn events(&self) -> Receiver<AudioEvent>;
    /// Stop capture gracefully and return statistics.
    fn stop(self: Box<Self>) -> Result<CaptureStats, AudioError>;
}

/// Creates audio captures. The real implementation wraps [`talknib_audio::AudioCapture`].
pub trait AudioBackend: Send + Sync {
    fn start(&self, device_id: Option<&str>) -> Result<Box<dyn AudioCaptureHandle>, AudioError>;
}

/// Production audio backend using cpal through `talknib-audio`.
pub struct CpalAudioBackend;

struct CpalCapture(AudioCapture);

impl AudioCaptureHandle for CpalCapture {
    fn events(&self) -> Receiver<AudioEvent> {
        self.0.events()
    }

    fn stop(self: Box<Self>) -> Result<CaptureStats, AudioError> {
        self.0.stop()
    }
}

impl AudioBackend for CpalAudioBackend {
    fn start(&self, device_id: Option<&str>) -> Result<Box<dyn AudioCaptureHandle>, AudioError> {
        let capture = AudioCapture::start(CaptureOptions {
            device_id: device_id.map(str::to_string),
            ..CaptureOptions::default()
        })?;
        Ok(Box::new(CpalCapture(capture)))
    }
}

// ---------------------------------------------------------------------------
// Public state and events
// ---------------------------------------------------------------------------

/// State of the (single) session manager. Serialisable for the UI.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum SessionState {
    Idle,
    Starting {
        session_id: SessionId,
    },
    Recording {
        session_id: SessionId,
        target_app: Option<String>,
        started_at_ms: u64,
        mode: String,
    },
    Paused {
        session_id: SessionId,
        target_app: Option<String>,
        started_at_ms: u64,
        mode: String,
    },
    Processing {
        session_id: SessionId,
    },
    Injecting {
        session_id: SessionId,
        target_app: Option<String>,
    },
    Completed {
        session_id: SessionId,
        text: String,
        injected: bool,
        /// `"native"` or `"clipboard"` when injection happened.
        method: Option<String>,
        clipboard_restored: Option<bool>,
        warnings: Vec<String>,
        target_app: Option<String>,
        audio_ms: u64,
    },
    Cancelled {
        session_id: SessionId,
    },
    Error {
        session_id: Option<SessionId>,
        message: String,
        /// Transcript that was recognized before a late failure (e.g. injection failed).
        text: Option<String>,
    },
}

impl SessionState {
    pub fn session_id(&self) -> Option<SessionId> {
        match self {
            SessionState::Idle => None,
            SessionState::Starting { session_id }
            | SessionState::Recording { session_id, .. }
            | SessionState::Paused { session_id, .. }
            | SessionState::Processing { session_id }
            | SessionState::Injecting { session_id, .. }
            | SessionState::Completed { session_id, .. }
            | SessionState::Cancelled { session_id } => Some(*session_id),
            SessionState::Error { session_id, .. } => *session_id,
        }
    }

    /// `true` while a recording/processing session occupies the manager.
    pub fn is_active(&self) -> bool {
        matches!(
            self,
            SessionState::Starting { .. }
                | SessionState::Recording { .. }
                | SessionState::Paused { .. }
                | SessionState::Processing { .. }
                | SessionState::Injecting { .. }
        )
    }

    /// Short machine-friendly name.
    pub fn kind(&self) -> &'static str {
        match self {
            SessionState::Idle => "idle",
            SessionState::Starting { .. } => "starting",
            SessionState::Recording { .. } => "recording",
            SessionState::Paused { .. } => "paused",
            SessionState::Processing { .. } => "processing",
            SessionState::Injecting { .. } => "injecting",
            SessionState::Completed { .. } => "completed",
            SessionState::Cancelled { .. } => "cancelled",
            SessionState::Error { .. } => "error",
        }
    }
}

/// Live preview of the transcript (committed words + mutable pending tail).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LivePreview {
    pub session_id: SessionId,
    /// Words already final (in live mode: already inserted into the target).
    pub committed: String,
    /// Uncommitted words shown as a preview; may start with a space when a
    /// separator before it is needed. Never inserted.
    pub pending: String,
    pub language: Option<String>,
}

/// An envelope of the mono 16 kHz audio passed to ASR. No PCM leaves Rust.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InputLevel {
    pub session_id: SessionId,
    /// Four consecutive 25 ms RMS measurements, each in dB relative to full scale.
    pub bars: [i16; 4],
    pub rms_db: i16,
    pub peak_db: i16,
    pub loudest_db: i16,
    pub audio_ms: u64,
}

fn dbfs(amplitude: f32) -> i16 {
    (20.0 * amplitude.clamp(0.000_015_849, 1.0).log10()).round() as i16
}

fn input_level(id: SessionId, samples: &[f32], audio_ms: u64, previous_max: i16) -> InputLevel {
    let mut bars = [-96; 4];
    let mut peak = 0.0_f32;
    let mut sum = 0.0;
    for (bar, part) in bars
        .iter_mut()
        .zip(samples.chunks(samples.len().div_ceil(4).max(1)))
    {
        let mut energy = 0.0;
        for &sample in part {
            let value = if sample.is_finite() { sample } else { 0.0 };
            peak = peak.max(value.abs());
            energy += value * value;
        }
        *bar = dbfs((energy / part.len() as f32).sqrt());
        sum += energy;
    }
    let rms_db = dbfs((sum / samples.len().max(1) as f32).sqrt());
    InputLevel {
        session_id: id,
        bars,
        peak_db: dbfs(peak),
        rms_db,
        loudest_db: previous_max.max(rms_db),
        audio_ms,
    }
}

/// Events emitted by the session manager.
#[derive(Debug, Clone, PartialEq)]
pub enum SessionEvent {
    Level(InputLevel),
    State(SessionState),
    /// Live transcript preview changed (replaces the previous preview of the session).
    Preview(LivePreview),
}

/// Local translation bound to a language pair at session start.
pub trait Translator: Send + Sync + std::fmt::Debug {
    fn translate(&self, source_text: &str) -> Result<String, String>;
}

/// Parameters of one recording session.
#[derive(Debug, Clone)]
pub struct StartRequest {
    pub translator: Option<Arc<dyn Translator>>,
    pub dictionary: std::collections::BTreeMap<String, String>,
    pub mode: RecognitionMode,
    /// Language codes; empty lets the engine pick among the model's languages.
    pub languages: Vec<String>,
    pub beam: Option<u8>,
    /// cpal device id; `None` uses the default input device.
    pub device_id: Option<String>,
    /// `false` transcribes without inserting (diagnostics/tests).
    pub inject: bool,
    pub insert_options: InsertOptions,
}

impl Default for StartRequest {
    fn default() -> Self {
        Self {
            translator: None,
            dictionary: Default::default(),
            mode: RecognitionMode::Final,
            languages: Vec::new(),
            beam: None,
            device_id: None,
            inject: true,
            insert_options: InsertOptions::default(),
        }
    }
}

/// Typed session errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SessionError {
    #[error("a session is already active ({0})")]
    Busy(&'static str),
    #[error("no recording is in progress")]
    NotRecording,
    #[error("the session is already being processed and can no longer be cancelled")]
    NotCancellable,
    #[error("the session is not paused")]
    NotPaused,
    #[error("the session is already paused")]
    AlreadyPaused,
    #[error("no ASR model is loaded")]
    NoModelLoaded,
    #[error("no target application could be captured: {0}")]
    NoTarget(String),
    #[error("session manager error: {0}")]
    Internal(String),
}

// ---------------------------------------------------------------------------
// Session manager
// ---------------------------------------------------------------------------

/// Orchestrates recording sessions. Thread-safe; share it behind an `Arc`.
pub struct SessionManager {
    engine: Arc<dyn AsrEngine>,
    injector: Arc<dyn TextInjector>,
    audio: Arc<dyn AudioBackend>,
    state: Mutex<SessionState>,
    active: Mutex<Option<ActiveSession>>,
    routes: Arc<Mutex<HashMap<SessionId, Sender<AsrEvent>>>>,
    events_tx: Sender<SessionEvent>,
    events_rx: Mutex<Option<Receiver<SessionEvent>>>,
    next_id: AtomicU64,
    router_stop: Sender<()>,
    router: Mutex<Option<JoinHandle<()>>>,
}

struct ActiveSession {
    id: SessionId,
    ctl: Sender<SessionControl>,
}

enum SessionControl {
    Stop,
    Cancel,
    Pause,
    Resume,
}

impl SessionManager {
    /// Create the manager and start the engine-event router thread.
    ///
    /// `engine_events` is the receiver side of the channel the [`AsrEngine`]
    /// was constructed with.
    pub fn new(
        engine: Arc<dyn AsrEngine>,
        injector: Arc<dyn TextInjector>,
        audio: Arc<dyn AudioBackend>,
        engine_events: Receiver<AsrEvent>,
    ) -> Result<Self, SessionError> {
        let (events_tx, events_rx) = unbounded::<SessionEvent>();
        let (router_stop, router_stop_rx) = unbounded::<()>();
        let routes: Arc<Mutex<HashMap<SessionId, Sender<AsrEvent>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let routes_router = Arc::clone(&routes);
        let router = thread::Builder::new()
            .name("talknib-session-router".to_string())
            .spawn(move || {
                loop {
                    select! {
                        recv(engine_events) -> msg => match msg {
                            Ok(event) => {
                                let route = routes_router
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner)
                                    .get(&event.session_id())
                                    .cloned();
                                if let Some(tx) = route {
                                    let _ = tx.send(event);
                                }
                            }
                            Err(_) => break,
                        },
                        recv(router_stop_rx) -> _ => break,
                    }
                }
            })
            .map_err(|e| SessionError::Internal(format!("cannot spawn router thread: {e}")))?;

        Ok(Self {
            engine,
            injector,
            audio,
            state: Mutex::new(SessionState::Idle),
            active: Mutex::new(None),
            routes,
            events_tx,
            events_rx: Mutex::new(Some(events_rx)),
            next_id: AtomicU64::new(1),
            router_stop,
            router: Mutex::new(Some(router)),
        })
    }

    /// Take the receiver of session events (state changes and live previews).
    /// The channel exists once; the first caller owns the consumer side.
    pub fn take_events(&self) -> Option<Receiver<SessionEvent>> {
        self.events_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
    }

    /// Current state snapshot.
    pub fn state(&self) -> SessionState {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Start a recording session. Returns the new session id as soon as the
    /// target has been captured and the worker thread is spawned.
    pub fn start(self: &Arc<Self>, request: StartRequest) -> Result<SessionId, SessionError> {
        if request.translator.is_some() && request.mode != RecognitionMode::Final {
            return Err(SessionError::Internal(
                "Translation requires final typing.".into(),
            ));
        }
        if self.engine.loaded_model().is_none() {
            return Err(SessionError::NoModelLoaded);
        }
        {
            let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
            if active.is_some() {
                return Err(SessionError::Busy(self.state().kind()));
            }
        }
        // Capture the target application now, while the hotkey was just pressed
        // and the user's text field still has focus.
        let target = if request.inject {
            let target = self
                .injector
                .capture_target()
                .map_err(|e| SessionError::NoTarget(e.to_string()))?;
            if target.pid == std::process::id() {
                // A UI-started session must never type back into TalkNib's own
                // window: the user has to focus a text field elsewhere first.
                return Err(SessionError::NoTarget(
                    "TalkNib itself is focused; switch to a text field in another application"
                        .to_string(),
                ));
            }
            Some(target)
        } else {
            None
        };

        // Target capture can overlap another start. Reserve the worker atomically.
        let mut active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        if active.is_some() {
            return Err(SessionError::Busy(self.state().kind()));
        }
        let session_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (route_tx, route_rx) = unbounded::<AsrEvent>();
        self.routes
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(session_id, route_tx);
        let (ctl_tx, ctl_rx) = unbounded::<SessionControl>();
        *active = Some(ActiveSession {
            id: session_id,
            ctl: ctl_tx,
        });

        drop(active);
        self.set_state(SessionState::Starting { session_id });

        let manager = Arc::clone(self);
        let worker_ctx = WorkerCtx {
            manager: Arc::clone(&manager),
            session_id,
            request,
            target,
            ctl_rx,
            asr_rx: route_rx,
        };
        let spawn_result = thread::Builder::new()
            .name(format!("talknib-session-{session_id}"))
            .spawn(move || run_worker(worker_ctx));
        if let Err(e) = spawn_result {
            self.set_state(SessionState::Error {
                session_id: Some(session_id),
                message: format!("cannot start session worker: {e}"),
                text: None,
            });
            return Err(SessionError::Internal(format!(
                "cannot spawn session thread: {e}"
            )));
        }
        Ok(session_id)
    }

    /// Stop the current recording and let it finish.
    pub fn stop(&self) -> Result<(), SessionError> {
        match self.state() {
            SessionState::Starting { .. }
            | SessionState::Recording { .. }
            | SessionState::Paused { .. } => self.send_control(SessionControl::Stop),
            _ => Err(SessionError::NotRecording),
        }
    }

    /// Stop only the session owned by a push-to-talk press. A delayed key-up
    /// must never deliver a stop to another worker.
    pub fn stop_if_current(&self, id: SessionId) -> Result<(), SessionError> {
        let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        let target = active
            .as_ref()
            .filter(|a| a.id == id)
            .ok_or(SessionError::NotRecording)?;
        target
            .ctl
            .send(SessionControl::Stop)
            .map_err(|_| SessionError::NotRecording)
    }

    /// Cancel the current recording. Live mode: committed text already inserted
    /// into the target cannot be removed; nothing further is inserted.
    pub fn cancel(&self) -> Result<(), SessionError> {
        match self.state() {
            SessionState::Starting { .. }
            | SessionState::Recording { .. }
            | SessionState::Paused { .. } => self.send_control(SessionControl::Cancel),
            SessionState::Processing { .. } | SessionState::Injecting { .. } => {
                Err(SessionError::NotCancellable)
            }
            _ => Err(SessionError::NotRecording),
        }
    }

    /// Pause: microphone audio is no longer forwarded to the engine.
    pub fn pause(&self) -> Result<(), SessionError> {
        match self.state() {
            SessionState::Recording { .. } | SessionState::Starting { .. } => {
                self.send_control(SessionControl::Pause)
            }
            SessionState::Paused { .. } => Err(SessionError::AlreadyPaused),
            _ => Err(SessionError::NotRecording),
        }
    }

    /// Resume a paused recording.
    pub fn resume(&self) -> Result<(), SessionError> {
        match self.state() {
            SessionState::Paused { .. } => self.send_control(SessionControl::Resume),
            _ => Err(SessionError::NotPaused),
        }
    }

    fn send_control(&self, control: SessionControl) -> Result<(), SessionError> {
        let active = self.active.lock().unwrap_or_else(PoisonError::into_inner);
        match active.as_ref() {
            Some(active) => active
                .ctl
                .send(control)
                .map_err(|_| SessionError::NotRecording),
            None => Err(SessionError::NotRecording),
        }
    }

    fn set_state(&self, state: SessionState) {
        // A consumer may restart as soon as it sees the terminal event. Retire
        // the route and keep new starts serialized through event publication.
        let mut worker = (!state.is_active())
            .then(|| self.active.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some(active) = &mut worker
            && let Some(id) = state.session_id()
        {
            if active.as_ref().is_none_or(|session| session.id != id) {
                return;
            }
            self.routes
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(&id);
            **active = None;
        }
        *self.state.lock().unwrap_or_else(PoisonError::into_inner) = state.clone();
        let _ = self.events_tx.send(SessionEvent::State(state));
    }

    fn emit_preview(&self, preview: LivePreview) {
        let _ = self.events_tx.send(SessionEvent::Preview(preview));
    }
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        let _ = self.router_stop.send(());
        if let Some(handle) = self
            .router
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take()
        {
            let _ = handle.join();
        }
    }
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

struct WorkerCtx {
    manager: Arc<SessionManager>,
    session_id: SessionId,
    request: StartRequest,
    target: Option<TargetContext>,
    ctl_rx: Receiver<SessionControl>,
    asr_rx: Receiver<AsrEvent>,
}

fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn target_app(target: &Option<TargetContext>) -> Option<String> {
    target.as_ref().and_then(|t| t.app_name.clone())
}

fn mode_name(mode: RecognitionMode) -> String {
    match mode {
        RecognitionMode::Final => "final".to_string(),
        RecognitionMode::Live => "live".to_string(),
    }
}

fn method_name(method: InjectionMethod) -> String {
    match method {
        InjectionMethod::Native => "native".to_string(),
        InjectionMethod::Clipboard => "clipboard".to_string(),
        InjectionMethod::Auto => "auto".to_string(),
    }
}

// Keep spacing and punctuation byte-for-byte, including Persian half-spaces.
// Apply once to the finished transcript so substitutions cannot cascade.
fn apply_dictionary(text: String, entries: &std::collections::BTreeMap<String, String>) -> String {
    if entries.is_empty() {
        return text;
    }
    let mut output = String::with_capacity(text.len());
    for part in text.split_inclusive(char::is_whitespace) {
        let word = part.trim_matches(|c: char| {
            c.is_whitespace() || c.is_ascii_punctuation() || "،؛؟«»…".contains(c)
        });
        if let Some(value) = entries.get(word) {
            output.push_str(&part.replacen(word, value, 1));
        } else {
            output.push_str(part);
        }
    }
    output
}

#[test]
fn dictionary_preserves_boundaries_and_direction() {
    let entries = std::collections::BTreeMap::from([
        ("میروم".into(), "می‌روم".into()),
        ("vox".into(), "TalkNib".into()),
        ("TalkNib".into(), "again".into()),
    ]);
    assert_eq!(
        apply_dictionary("«میروم»،  vox!\nvoxel".into(), &entries),
        "«می‌روم»،  TalkNib!\nvoxel"
    );
}

/// Join recognized words into the text that gets inserted.
fn finalize_text(words: &[Word]) -> String {
    words_to_text(words).trim().to_string()
}

/// Incremental commit text: the new suffix of `all_words` relative to the text
/// that has already been emitted. Falls back to the complete text if the new
/// transcript does not extend the previous one.
fn appended_segment(emitted_text: &str, all_text: &str) -> String {
    match all_text.strip_prefix(emitted_text) {
        Some(rest) => rest.to_string(),
        None => all_text.to_string(),
    }
}

/// Preview strings for committed words plus pending (open + tail) words.
/// A separating space is added before the pending text when needed.
fn preview_strings(committed_words: &[Word], open: &[Word], tail: &[Word]) -> (String, String) {
    let committed = words_to_text(committed_words);
    let pending_words: Vec<Word> = open.iter().chain(tail.iter()).cloned().collect();
    let mut pending = words_to_text(&pending_words);
    if !pending.is_empty()
        && !committed.is_empty()
        && !pending_words.first().map(|w| w.join).unwrap_or(false)
    {
        pending.insert(0, ' ');
    }
    (committed, pending)
}

fn run_worker(ctx: WorkerCtx) {
    let manager = Arc::clone(&ctx.manager);
    let id = ctx.session_id;
    let app = target_app(&ctx.target);

    let fail = |message: String, text: Option<String>| {
        manager.set_state(SessionState::Error {
            session_id: Some(id),
            message,
            text,
        });
    };

    // 1. Audio capture.
    let capture = match manager.audio.start(ctx.request.device_id.as_deref()) {
        Ok(capture) => capture,
        Err(e) => {
            fail(format!("microphone unavailable: {e}"), None);
            return;
        }
    };
    let audio_rx = capture.events();

    // 2. Engine session.
    let mode = ctx.request.mode;
    let params = SessionParams {
        session_id: id,
        mode,
        languages: ctx.request.languages.clone(),
        beam: ctx.request.beam,
        start_language: ctx.request.languages.first().cloned(),
    };
    if let Err(e) = manager.engine.start_session(params) {
        let _ = capture.stop();
        fail(format!("cannot start recognition: {e}"), None);
        return;
    }

    let recording_state = || SessionState::Recording {
        session_id: id,
        target_app: app.clone(),
        started_at_ms: now_unix_ms(),
        mode: mode_name(mode),
    };
    manager.set_state(recording_state());

    match mode {
        RecognitionMode::Final => run_final_loop(&ctx, capture, audio_rx, recording_state()),
        RecognitionMode::Live => run_live_loop(&ctx, capture, audio_rx),
    }
}

/// Recording loop shared by both modes: forwards audio (unless paused), listens
/// for controls. Returns why the recording loop ended.
enum LoopEnd {
    Stop,
    Cancel,
    Disconnected(String),
    EngineError(String),
    InjectionFailed(String),
    EngineGone,
}

struct RecordingLoop<'a> {
    manager: &'a SessionManager,
    id: SessionId,
    audio_rx: &'a Receiver<AudioEvent>,
    ctl_rx: &'a Receiver<SessionControl>,
    asr_rx: &'a Receiver<AsrEvent>,
    recording_state: SessionState,
}

impl RecordingLoop<'_> {
    /// Drive audio→engine and control commands until the loop ends. In live
    /// mode incoming engine events are handed to `on_live_event`.
    fn run(&mut self, mut on_live_event: impl FnMut(&AsrEvent) -> Result<(), String>) -> LoopEnd {
        let mut paused = false;
        let mut received_samples = 0_u64;
        let mut loudest_db = -96;
        let mut next_level = 0;
        let mut last_input = Instant::now();
        loop {
            // While paused the target may still be recording; audio chunks are
            // consumed and dropped so the engine receives no discontinuity.
            select! {
                recv(self.audio_rx) -> message => match message {
                    Ok(AudioEvent::Chunk(samples)) => {
                        last_input = Instant::now();
                        if paused || samples.is_empty() {
                            continue;
                        }
                        if let Err(e) = self.manager.engine.push_audio(self.id, &samples) {
                            return LoopEnd::EngineError(e.to_string());
                        }
                        // Compute only off the CoreAudio callback, at most ten events
                        // per audio second. Drop meter updates if the UI falls behind.
                        received_samples += samples.len() as u64;
                        if received_samples >= next_level {
                            let rate = u64::from(talknib_audio::TARGET_SAMPLE_RATE);
                            next_level = received_samples + rate / 10;
                            let level = input_level(self.id, &samples, received_samples * 1000 / rate, loudest_db);
                            loudest_db = level.loudest_db;
                            if self.manager.events_tx.len() < 3 {
                                let _ = self.manager.events_tx.send(SessionEvent::Level(level));
                            }
                        }
                    }
                    Ok(AudioEvent::Disconnected(err)) => {
                        return LoopEnd::Disconnected(format!("microphone disconnected: {err}"));
                    }
                    Err(_) => {
                        return LoopEnd::Disconnected(
                            "microphone stream ended unexpectedly".to_string(),
                        );
                    }
                },
                default(Duration::from_secs(4)) => {
                    if !paused && last_input.elapsed() >= Duration::from_secs(4) {
                        return LoopEnd::Disconnected("No audio frames arrived. Check microphone access and the selected input device.".into());
                    }
                },
                recv(self.ctl_rx) -> command => match command {
                    Ok(SessionControl::Stop) => return LoopEnd::Stop,
                    Ok(SessionControl::Cancel) | Err(_) => return LoopEnd::Cancel,
                    Ok(SessionControl::Pause) => {
                        if !paused {
                            paused = true;
                            if let SessionState::Recording { session_id, target_app, started_at_ms, mode } = &self.recording_state {
                                self.manager.set_state(SessionState::Paused {
                                    session_id: *session_id,
                                    target_app: target_app.clone(),
                                    started_at_ms: *started_at_ms,
                                    mode: mode.clone(),
                                });
                            }
                        }
                    }
                    Ok(SessionControl::Resume) => {
                        if paused {
                            paused = false;
                            let mut state = self.recording_state.clone();
                            if let SessionState::Recording { started_at_ms, .. } = &mut state {
                                let _ = started_at_ms;
                            }
                            self.manager.set_state(state);
                        }
                    }
                },
                recv(self.asr_rx) -> event => match event {
                    Ok(event) => {
                        if let Err(message) = on_live_event(&event) {
                            return LoopEnd::InjectionFailed(message);
                        }
                    }
                    Err(_) => return LoopEnd::EngineGone,
                },
            }
        }
    }
}

/// Stop the capture, push the audio it flushed, and report warnings.
fn finish_capture(
    manager: &SessionManager,
    id: SessionId,
    capture: Box<dyn AudioCaptureHandle>,
    audio_rx: &Receiver<AudioEvent>,
    paused_at_end: bool,
) -> (CaptureStats, Vec<String>, Option<String>) {
    let mut warnings = Vec::new();
    let stats = match capture.stop() {
        Ok(stats) => stats,
        Err(e) => {
            warnings.push(format!("audio capture did not stop cleanly: {e}"));
            CaptureStats::default()
        }
    };
    let mut disconnected: Option<String> = None;
    let mut engine_error: Option<String> = None;
    loop {
        match audio_rx.try_recv() {
            Ok(AudioEvent::Chunk(samples)) => {
                if !paused_at_end && let Err(e) = manager.engine.push_audio(id, &samples) {
                    engine_error.get_or_insert_with(|| e.to_string());
                    break;
                }
            }
            Ok(AudioEvent::Disconnected(err)) => {
                disconnected.get_or_insert_with(|| format!("microphone disconnected: {err}"));
            }
            Err(TryRecvError::Empty) | Err(TryRecvError::Disconnected) => break,
        }
    }
    if let Some(message) = engine_error {
        return (stats, warnings, Some(message));
    }
    if let Some(message) = disconnected {
        warnings.push(message);
    }
    (stats, warnings, None)
}

// ---------------------------------------------------------------------------
// Final mode
// ---------------------------------------------------------------------------

fn run_final_loop(
    ctx: &WorkerCtx,
    capture: Box<dyn AudioCaptureHandle>,
    audio_rx: Receiver<AudioEvent>,
    initial_state: SessionState,
) {
    let manager = &ctx.manager;
    let id = ctx.session_id;
    let app = target_app(&ctx.target);
    let fail = |message: String, text: Option<String>| {
        manager.set_state(SessionState::Error {
            session_id: Some(id),
            message,
            text,
        });
    };

    let mut loop_ctx = RecordingLoop {
        manager,
        id,
        audio_rx: &audio_rx,
        ctl_rx: &ctx.ctl_rx,
        asr_rx: &ctx.asr_rx,
        recording_state: initial_state,
    };
    let ended = loop_ctx.run(|_| Ok(()));
    // Final mode never forwards engine events during recording; the terminal
    // event is awaited below. Drop the callback's borrow before moving on.
    drop(loop_ctx);

    let paused_at_end = matches!(manager.state(), SessionState::Paused { .. });
    match ended {
        LoopEnd::Cancel => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            manager.set_state(SessionState::Cancelled { session_id: id });
            return;
        }
        LoopEnd::EngineError(message) => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            fail(
                format!("recognition failed while recording: {message}"),
                None,
            );
            return;
        }
        LoopEnd::EngineGone => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            fail(
                "recognition failed while recording: recognition engine stopped unexpectedly"
                    .to_string(),
                None,
            );
            return;
        }
        LoopEnd::InjectionFailed(message) => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            fail(message, None);
            return;
        }
        LoopEnd::Stop | LoopEnd::Disconnected(_) => {}
    }

    // Stop capture, push the flushed audio, collect warnings.
    let (stats, mut warnings, push_error) =
        finish_capture(manager, id, capture, &audio_rx, paused_at_end);
    if let Some(message) = push_error {
        let _ = manager.engine.cancel_session(id);
        fail(
            format!("recognition failed while recording: {message}"),
            None,
        );
        return;
    }
    if let LoopEnd::Disconnected(message) = &ended {
        warnings.push(message.clone());
    }

    // Finish the engine session and wait for its terminal event.
    manager.set_state(SessionState::Processing { session_id: id });
    if let Err(e) = manager.engine.finish_session(id) {
        fail(format!("cannot finish recognition: {e}"), None);
        return;
    }

    let words = match await_terminal(id, &ctx.asr_rx, |event| match event {
        AsrEvent::Commit { .. } | AsrEvent::Replace { .. } | AsrEvent::Partial { .. } => {}
        _ => {}
    }) {
        Ok(words) => words,
        Err(TerminalError::Failed(message)) => {
            fail(message, None);
            return;
        }
        Err(TerminalError::Cancelled) => {
            manager.set_state(SessionState::Cancelled { session_id: id });
            return;
        }
        Err(TerminalError::EngineGone) => {
            fail("recognition engine stopped unexpectedly".to_string(), None);
            return;
        }
    };

    let text = apply_dictionary(finalize_text(&words), &ctx.request.dictionary);
    let audio_ms = stats.duration_ms;
    if text.is_empty() {
        warnings.push("no speech was recognized".to_string());
        manager.set_state(SessionState::Completed {
            session_id: id,
            text,
            injected: false,
            method: None,
            clipboard_restored: None,
            warnings,
            target_app: app,
            audio_ms,
        });
        return;
    }

    // Never insert source text on translation failure.
    let text = if let Some(translator) = &ctx.request.translator {
        match translator.translate(&text) {
            Ok(output) if !output.trim().is_empty() => output,
            result => {
                let reason = result.err().unwrap_or_else(|| "empty translation".into());
                fail(format!("Translation failed: {reason}"), Some(text));
                return;
            }
        }
    } else {
        text
    };

    // Insert the final transcript exactly once.
    if ctx.request.inject {
        let Some(target) = ctx.target.as_ref() else {
            fail(
                "internal error: injection requested without a target".to_string(),
                Some(text),
            );
            return;
        };
        manager.set_state(SessionState::Injecting {
            session_id: id,
            target_app: app.clone(),
        });
        match manager
            .injector
            .insert_text(target, &text, &ctx.request.insert_options)
        {
            Ok(report) => {
                warnings.extend(report.warnings.iter().cloned());
                manager.set_state(SessionState::Completed {
                    session_id: id,
                    text,
                    injected: true,
                    method: Some(method_name(report.method_used)),
                    clipboard_restored: report.clipboard_restored,
                    warnings,
                    target_app: app,
                    audio_ms,
                });
            }
            Err(e) => fail(format!("text insertion failed: {e}"), Some(text)),
        }
    } else {
        manager.set_state(SessionState::Completed {
            session_id: id,
            text,
            injected: false,
            method: None,
            clipboard_restored: None,
            warnings,
            target_app: app,
            audio_ms,
        });
    }
}

enum TerminalError {
    Failed(String),
    Cancelled,
    EngineGone,
}

/// Wait for the terminal `Finished` event of `id`, letting `on_event` observe
/// intermediate events. Ignores events of other sessions (the router already
/// filters them).
fn await_terminal(
    id: SessionId,
    asr_rx: &Receiver<AsrEvent>,
    mut on_event: impl FnMut(&AsrEvent),
) -> Result<Vec<Word>, TerminalError> {
    let deadline = Instant::now() + FINALIZE_TIMEOUT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(TerminalError::Failed("recognition timed out".to_string()));
        }
        match asr_rx.recv_timeout(remaining) {
            Ok(AsrEvent::Finished {
                session_id, words, ..
            }) => {
                debug_assert_eq!(session_id, id);
                return Ok(words);
            }
            Ok(AsrEvent::Failed { error, .. }) => {
                return Err(TerminalError::Failed(format!(
                    "recognition failed: {error}"
                )));
            }
            Ok(AsrEvent::Cancelled { .. }) => return Err(TerminalError::Cancelled),
            Ok(event) => on_event(&event),
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return Err(TerminalError::EngineGone),
        }
    }
}

// ---------------------------------------------------------------------------
// Live mode
// ---------------------------------------------------------------------------

struct LiveState<'a> {
    manager: &'a SessionManager,
    id: SessionId,
    request: &'a StartRequest,
    target: Option<&'a TargetContext>,
    /// Words committed so far (replaced only by a `Replace` event).
    transcript_words: Vec<Word>,
    /// Text accounted for so far (inserted into the target when `inject`).
    emitted_text: String,
    /// Language reported by the engine.
    language: Option<String>,
    /// First non-native insertion method used, for the report.
    method_used: Option<InjectionMethod>,
    last_clipboard_restored: Option<bool>,
    inserted_any: bool,
    warnings: Vec<String>,
    /// Set when the final transcript no longer extends the emitted text.
    divergent_final: bool,
}

impl LiveState<'_> {
    fn emit_preview(&self, open: &[Word], tail: &[Word]) {
        let (committed, pending) = preview_strings(&self.transcript_words, open, tail);
        self.manager.emit_preview(LivePreview {
            session_id: self.id,
            committed,
            pending,
            language: self.language.clone(),
        });
    }

    fn emit_preview_only_committed(&self) {
        self.emit_preview(&[], &[]);
    }

    /// Account for newly committed words: compute the exact text segment to
    /// append and insert it once into the target.
    fn on_commit(&mut self, words: Vec<Word>) -> Result<(), String> {
        if words.is_empty() {
            return Ok(());
        }
        self.transcript_words.extend(words);
        let all_text = words_to_text(&self.transcript_words);
        let segment = appended_segment(&self.emitted_text, &all_text);
        if segment.is_empty() {
            self.emit_preview_only_committed();
            return Ok(());
        }
        if self.request.inject {
            let Some(target) = self.target else {
                return Err("internal error: injection requested without a target".to_string());
            };
            let report = self
                .manager
                .injector
                .insert_text(target, &segment, &self.request.insert_options)
                .map_err(|e| format!("text insertion failed: {e}"))?;
            self.inserted_any = true;
            self.method_used.get_or_insert(report.method_used);
            if report.clipboard_restored.is_some() {
                self.last_clipboard_restored = report.clipboard_restored;
            }
            for warning in &report.warnings {
                if !self.warnings.contains(warning) {
                    self.warnings.push(warning.clone());
                }
            }
        }
        self.emitted_text = all_text;
        self.emit_preview_only_committed();
        Ok(())
    }

    fn on_partial(&mut self, open: &[Word], tail: &[Word]) {
        self.emit_preview(open, tail);
    }

    fn on_replace(&mut self, words: Vec<Word>) {
        // Paragraph-formatted replacement of all committed words. Text already
        // inserted into the target cannot be rewritten safely.
        let replaced_text = words_to_text(&words);
        if replaced_text != self.emitted_text && !self.emitted_text.is_empty() {
            self.divergent_final = true;
            self.warnings.push(
                "final transcript was reformatted; text already inserted was left unchanged"
                    .to_string(),
            );
        }
        self.transcript_words = words;
        self.emit_preview_only_committed();
    }
}

fn run_live_loop(
    ctx: &WorkerCtx,
    capture: Box<dyn AudioCaptureHandle>,
    audio_rx: Receiver<AudioEvent>,
) {
    let manager = &ctx.manager;
    let id = ctx.session_id;
    let app = target_app(&ctx.target);
    let fail = |message: String, text: Option<String>| {
        manager.set_state(SessionState::Error {
            session_id: Some(id),
            message,
            text,
        });
    };

    let mut live = LiveState {
        manager,
        id,
        request: &ctx.request,
        target: ctx.target.as_ref(),
        transcript_words: Vec::new(),
        emitted_text: String::new(),
        language: None,
        method_used: None,
        last_clipboard_restored: None,
        inserted_any: false,
        warnings: Vec::new(),
        divergent_final: false,
    };

    let initial_state = SessionState::Recording {
        session_id: id,
        target_app: app.clone(),
        started_at_ms: now_unix_ms(),
        mode: mode_name(RecognitionMode::Live),
    };

    let ended = {
        let mut loop_ctx = RecordingLoop {
            manager,
            id,
            audio_rx: &audio_rx,
            ctl_rx: &ctx.ctl_rx,
            asr_rx: &ctx.asr_rx,
            recording_state: initial_state,
        };
        loop_ctx.run(|event| match event {
            AsrEvent::Partial { open, tail, .. } => {
                live.on_partial(open, tail);
                Ok(())
            }
            AsrEvent::Commit { words, .. } => live.on_commit(words.clone()),
            AsrEvent::Replace { words, .. } => {
                live.on_replace(words.clone());
                Ok(())
            }
            AsrEvent::Language { language, .. } => {
                live.language = Some(language.clone());
                live.emit_preview_only_committed();
                Ok(())
            }
            // Terminal events before finish_session are unexpected; ignore them
            // and keep recording. Diagnostics (Eou) are not needed here.
            _ => Ok(()),
        })
    };

    let paused_at_end = matches!(manager.state(), SessionState::Paused { .. });
    match ended {
        LoopEnd::Cancel => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            manager.set_state(SessionState::Cancelled { session_id: id });
            return;
        }
        LoopEnd::InjectionFailed(message) => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            let text = if live.emitted_text.is_empty() {
                None
            } else {
                Some(live.emitted_text.clone())
            };
            fail(message, text);
            return;
        }
        LoopEnd::EngineError(message) => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            let text = if live.emitted_text.is_empty() {
                None
            } else {
                Some(live.emitted_text.clone())
            };
            fail(
                format!("recognition failed while recording: {message}"),
                text,
            );
            return;
        }
        LoopEnd::EngineGone => {
            let _ = capture.stop();
            let _ = manager.engine.cancel_session(id);
            let text = if live.emitted_text.is_empty() {
                None
            } else {
                Some(live.emitted_text.clone())
            };
            fail(
                "recognition failed while recording: recognition engine stopped unexpectedly"
                    .to_string(),
                text,
            );
            return;
        }
        LoopEnd::Stop | LoopEnd::Disconnected(_) => {}
    }

    let (stats, mut warnings, push_error) =
        finish_capture(manager, id, capture, &audio_rx, paused_at_end);
    if let Some(message) = push_error {
        let _ = manager.engine.cancel_session(id);
        let text = if live.emitted_text.is_empty() {
            None
        } else {
            Some(live.emitted_text.clone())
        };
        fail(
            format!("recognition failed while recording: {message}"),
            text,
        );
        return;
    }
    if let LoopEnd::Disconnected(message) = &ended {
        warnings.push(message.clone());
    }

    // Finish the engine session; commits may still arrive until Finished.
    manager.set_state(SessionState::Processing { session_id: id });
    if let Err(e) = manager.engine.finish_session(id) {
        fail(format!("cannot finish recognition: {e}"), None);
        return;
    }

    let deadline = Instant::now() + FINALIZE_TIMEOUT;
    let final_words: Vec<Word> = loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            fail("recognition timed out".to_string(), None);
            return;
        }
        match ctx.asr_rx.recv_timeout(remaining) {
            Ok(AsrEvent::Finished {
                words, language, ..
            }) => {
                if let Some(language) = language {
                    live.language = Some(language);
                }
                break words;
            }
            Ok(AsrEvent::Failed { error, .. }) => {
                let text = if live.emitted_text.is_empty() {
                    None
                } else {
                    Some(live.emitted_text.clone())
                };
                fail(format!("recognition failed: {error}"), text);
                return;
            }
            Ok(AsrEvent::Cancelled { .. }) => {
                manager.set_state(SessionState::Cancelled { session_id: id });
                return;
            }
            Ok(AsrEvent::Commit { words, .. }) => {
                if let Err(message) = live.on_commit(words) {
                    let text = if live.emitted_text.is_empty() {
                        None
                    } else {
                        Some(live.emitted_text.clone())
                    };
                    fail(message, text);
                    return;
                }
            }
            Ok(AsrEvent::Replace { words, .. }) => live.on_replace(words),
            Ok(AsrEvent::Partial { open, tail, .. }) => live.on_partial(&open, &tail),
            Ok(AsrEvent::Language { language, .. }) => {
                live.language = Some(language);
                live.emit_preview_only_committed();
            }
            Ok(AsrEvent::Eou { .. }) => {}
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => {
                let text = if live.emitted_text.is_empty() {
                    None
                } else {
                    Some(live.emitted_text.clone())
                };
                fail("recognition engine stopped unexpectedly".to_string(), text);
                return;
            }
        }
    };

    // Reconcile the final words with what was already inserted: append any
    // suffix that was not committed during the session (also covers engines
    // that only report the final transcript).
    let final_text = finalize_text(&final_words);
    let mut inserted = live.inserted_any;
    if !live.divergent_final && final_text.starts_with(live.emitted_text.as_str()) {
        let rest = &final_text[live.emitted_text.len()..];
        if !rest.is_empty()
            && ctx.request.inject
            && let Some(target) = ctx.target.as_ref()
        {
            match manager
                .injector
                .insert_text(target, rest, &ctx.request.insert_options)
            {
                Ok(report) => {
                    live.inserted_any = true;
                    inserted = true;
                    if live.method_used.is_none() {
                        live.method_used = Some(report.method_used);
                    }
                    if report.clipboard_restored.is_some() {
                        live.last_clipboard_restored = report.clipboard_restored;
                    }
                    for warning in report.warnings {
                        if !live.warnings.contains(&warning) {
                            live.warnings.push(warning);
                        }
                    }
                    live.emitted_text.push_str(rest);
                }
                Err(e) => {
                    let text = if live.emitted_text.is_empty() {
                        None
                    } else {
                        Some(live.emitted_text.clone())
                    };
                    fail(format!("text insertion failed: {e}"), text);
                    return;
                }
            }
        }
    } else if !live.divergent_final && !live.emitted_text.is_empty() {
        live.warnings
            .push("final transcript differs from the text that was already inserted".to_string());
    }

    let mut all_warnings = warnings;
    all_warnings.extend(live.warnings.iter().cloned());
    let text = if final_text.is_empty() {
        live.emitted_text.clone()
    } else {
        final_text.clone()
    };
    let audio_ms = stats.duration_ms;
    if text.is_empty() {
        all_warnings.push("no speech was recognized".to_string());
        manager.set_state(SessionState::Completed {
            session_id: id,
            text,
            injected: false,
            method: None,
            clipboard_restored: None,
            warnings: all_warnings,
            target_app: app,
            audio_ms,
        });
        return;
    }
    manager.set_state(SessionState::Completed {
        session_id: id,
        text,
        injected: inserted && !live.emitted_text.is_empty(),
        method: live.method_used.map(method_name),
        clipboard_restored: live.last_clipboard_restored,
        warnings: all_warnings,
        target_app: app,
        audio_ms,
    });
}

// ---------------------------------------------------------------------------
// Tests with fake audio, engine and injector
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, AtomicU32};

    use talknib_asr::{AsrError, EngineInfo, LoadedModelInfo, ModelLoadRequest};
    use talknib_injection::{
        InjectionCapabilities, InjectionError, InsertReport, PermissionState, PlatformTarget,
    };

    // -- Fake audio ---------------------------------------------------------

    struct FakeCapture {
        rx: Receiver<AudioEvent>,
        stop_called: Arc<AtomicBool>,
    }

    impl AudioCaptureHandle for FakeCapture {
        fn events(&self) -> Receiver<AudioEvent> {
            self.rx.clone()
        }

        fn stop(self: Box<Self>) -> Result<CaptureStats, AudioError> {
            self.stop_called.store(true, Ordering::SeqCst);
            Ok(CaptureStats {
                samples_captured: 3200,
                duration_ms: 200,
                ..Default::default()
            })
        }
    }

    struct FakeAudio {
        tx: Sender<AudioEvent>,
        rx: Receiver<AudioEvent>,
        stop_called: Arc<AtomicBool>,
        fail_start: bool,
    }

    impl FakeAudio {
        fn new() -> (Arc<Self>, Arc<AtomicBool>) {
            let (tx, rx) = unbounded();
            let stop = Arc::new(AtomicBool::new(false));
            (
                Arc::new(Self {
                    tx,
                    rx,
                    stop_called: Arc::clone(&stop),
                    fail_start: false,
                }),
                stop,
            )
        }
    }

    impl AudioBackend for FakeAudio {
        fn start(
            &self,
            _device_id: Option<&str>,
        ) -> Result<Box<dyn AudioCaptureHandle>, AudioError> {
            if self.fail_start {
                return Err(AudioError::NoInputDevice);
            }
            Ok(Box::new(FakeCapture {
                rx: self.rx.clone(),
                stop_called: Arc::clone(&self.stop_called),
            }))
        }
    }

    // -- Scripted live-engine events -----------------------------------------

    #[derive(Clone)]
    enum ScriptEvent {
        Partial(Vec<&'static str>),
        /// (text, join)
        Commit(Vec<(&'static str, bool)>),
        Replace(Vec<&'static str>),
        Language(&'static str),
    }

    fn script_event(session_id: SessionId, event: &ScriptEvent) -> AsrEvent {
        let plain = |ws: &[&'static str]| -> Vec<Word> {
            ws.iter().map(|t| Word::new(*t, 0.0, 0.1)).collect()
        };
        match event {
            ScriptEvent::Partial(ws) => AsrEvent::Partial {
                session_id,
                open: plain(ws),
                tail: Vec::new(),
            },
            ScriptEvent::Commit(ws) => AsrEvent::Commit {
                session_id,
                words: ws
                    .iter()
                    .map(|(t, join)| Word {
                        text: t.to_string(),
                        start: 0.0,
                        end: 0.1,
                        join: *join,
                    })
                    .collect(),
            },
            ScriptEvent::Replace(ws) => AsrEvent::Replace {
                session_id,
                words: plain(ws),
            },
            ScriptEvent::Language(l) => AsrEvent::Language {
                session_id,
                language: l.to_string(),
            },
        }
    }

    // -- Fake engine --------------------------------------------------------

    #[derive(Clone)]
    enum FinishOutcome {
        /// Emit two Commit pieces followed by Finished with all words.
        Words(Vec<Word>),
        /// Emit only Finished (used by live-mode tests where commits are scripted).
        FinishedOnly(Vec<Word>),
        Failed(String),
        /// Emit nothing; lets the test inject events directly.
        Silent,
    }

    struct FakeEngine {
        events: Sender<AsrEvent>,
        loaded: Mutex<Option<LoadedModelInfo>>,
        started: Mutex<Vec<SessionParams>>,
        pushed: AtomicU64,
        finished: Mutex<Vec<SessionId>>,
        cancelled: Mutex<Vec<SessionId>>,
        /// Events emitted by `finish_session` before the outcome.
        finish_script: Mutex<Vec<ScriptEvent>>,
        /// One batch of events emitted per `push_audio` call.
        push_script: Mutex<VecDeque<Vec<ScriptEvent>>>,
        outcome: Mutex<FinishOutcome>,
    }

    impl FakeEngine {
        fn new() -> (Arc<Self>, Receiver<AsrEvent>) {
            let (tx, rx) = unbounded();
            let engine = Arc::new(Self {
                events: tx,
                loaded: Mutex::new(None),
                started: Mutex::new(Vec::new()),
                pushed: AtomicU64::new(0),
                finished: Mutex::new(Vec::new()),
                cancelled: Mutex::new(Vec::new()),
                finish_script: Mutex::new(Vec::new()),
                push_script: Mutex::new(VecDeque::new()),
                outcome: Mutex::new(FinishOutcome::Words(vec![
                    Word::new("hello", 0.0, 0.3),
                    Word::new("world", 0.3, 0.6),
                ])),
            });
            (engine, rx)
        }

        fn load(&self) {
            *self.loaded.lock().unwrap() = Some(LoadedModelInfo {
                model_id: "test-model".into(),
                languages: vec!["en".into()],
                chunk_ms: 320,
                thread_count: 1,
            });
        }

        fn set_outcome(&self, outcome: FinishOutcome) {
            *self.outcome.lock().unwrap() = outcome;
        }

        fn set_push_script(&self, batches: Vec<Vec<ScriptEvent>>) {
            *self.push_script.lock().unwrap() = batches.into();
        }

        fn set_finish_script(&self, events: Vec<ScriptEvent>) {
            *self.finish_script.lock().unwrap() = events;
        }

        fn emit_script(&self, session_id: SessionId, events: &[ScriptEvent]) {
            for event in events {
                let _ = self.events.send(script_event(session_id, event));
            }
        }
    }

    impl AsrEngine for FakeEngine {
        fn engine_info(&self) -> EngineInfo {
            EngineInfo {
                name: "fake".into(),
                version: "0".into(),
                api_version: 1,
                sample_rate: 16_000,
                streaming: true,
                final_pass: true,
                automatic_language_selection: false,
            }
        }

        fn available_languages(&self) -> Vec<String> {
            self.loaded
                .lock()
                .unwrap()
                .as_ref()
                .map(|m| m.languages.clone())
                .unwrap_or_default()
        }

        fn loaded_model(&self) -> Option<LoadedModelInfo> {
            self.loaded.lock().unwrap().clone()
        }

        fn load_model(&self, _request: &ModelLoadRequest) -> Result<LoadedModelInfo, AsrError> {
            self.load();
            Ok(self.loaded_model().unwrap())
        }

        fn unload_model(&self) -> Result<(), AsrError> {
            *self.loaded.lock().unwrap() = None;
            Ok(())
        }

        fn start_session(&self, params: SessionParams) -> Result<(), AsrError> {
            self.started.lock().unwrap().push(params);
            Ok(())
        }

        fn push_audio(&self, session_id: SessionId, samples: &[f32]) -> Result<(), AsrError> {
            if self.loaded.lock().unwrap().is_none() {
                return Err(AsrError::NoModelLoaded);
            }
            if !self
                .started
                .lock()
                .unwrap()
                .iter()
                .any(|p| p.session_id == session_id)
            {
                return Err(AsrError::SessionNotFound(session_id));
            }
            self.pushed
                .fetch_add(samples.len() as u64, Ordering::SeqCst);
            let batch = self.push_script.lock().unwrap().pop_front();
            if let Some(events) = batch {
                self.emit_script(session_id, &events);
            }
            Ok(())
        }

        fn finish_session(&self, session_id: SessionId) -> Result<(), AsrError> {
            self.finished.lock().unwrap().push(session_id);
            let script = self.finish_script.lock().unwrap().clone();
            self.emit_script(session_id, &script);
            let outcome = self.outcome.lock().unwrap().clone();
            match outcome {
                FinishOutcome::Words(words) => {
                    let split = words.len() / 2;
                    let _ = self.events.send(AsrEvent::Commit {
                        session_id,
                        words: words[..split].to_vec(),
                    });
                    let _ = self.events.send(AsrEvent::Commit {
                        session_id,
                        words: words[split..].to_vec(),
                    });
                    let _ = self.events.send(AsrEvent::Finished {
                        session_id,
                        words,
                        language: Some("en".into()),
                    });
                }
                FinishOutcome::FinishedOnly(words) => {
                    let _ = self.events.send(AsrEvent::Finished {
                        session_id,
                        words,
                        language: Some("en".into()),
                    });
                }
                FinishOutcome::Failed(message) => {
                    let _ = self.events.send(AsrEvent::Failed {
                        session_id,
                        error: AsrError::Engine(message),
                    });
                }
                FinishOutcome::Silent => {}
            }
            Ok(())
        }

        fn cancel_session(&self, session_id: SessionId) -> Result<(), AsrError> {
            self.cancelled.lock().unwrap().push(session_id);
            let _ = self.events.send(AsrEvent::Cancelled { session_id });
            Ok(())
        }
    }

    // -- Fake injector ------------------------------------------------------

    struct FakeInjector {
        calls: Mutex<Vec<(TargetContext, String, InsertOptions)>>,
        result: Mutex<Result<(), InjectionError>>,
        target_fails: AtomicBool,
        target_pid: AtomicU32,
        /// Fail the insertion with this 1-based call number.
        fail_on_call: Mutex<Option<usize>>,
    }

    impl FakeInjector {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                result: Mutex::new(Ok(())),
                target_fails: AtomicBool::new(false),
                target_pid: AtomicU32::new(4242),
                fail_on_call: Mutex::new(None),
            })
        }

        fn calls(&self) -> Vec<(TargetContext, String, InsertOptions)> {
            self.calls.lock().unwrap().clone()
        }

        fn inserted_texts(&self) -> Vec<String> {
            self.calls().into_iter().map(|(_, text, _)| text).collect()
        }
    }

    impl TextInjector for FakeInjector {
        fn name(&self) -> &'static str {
            "fake"
        }

        fn capabilities(&self) -> InjectionCapabilities {
            InjectionCapabilities {
                native_unicode_typing: true,
                clipboard_paste: true,
                replace_owned_text: false,
                target_capture: true,
            }
        }

        fn check_permissions(&self) -> PermissionState {
            PermissionState::Granted
        }

        fn request_permissions(&self) -> PermissionState {
            PermissionState::Granted
        }

        fn capture_target(&self) -> Result<TargetContext, InjectionError> {
            if self.target_fails.load(Ordering::SeqCst) {
                return Err(InjectionError::NoTarget);
            }
            Ok(TargetContext {
                app_name: Some("TestApp".into()),
                bundle_id: Some("dev.test.app".into()),
                pid: self.target_pid.load(Ordering::SeqCst),
                platform: PlatformTarget::None,
                captured_at_ms: 0,
            })
        }

        fn insert_text(
            &self,
            target: &TargetContext,
            text: &str,
            options: &InsertOptions,
        ) -> Result<InsertReport, InjectionError> {
            let call_number = {
                let mut calls = self.calls.lock().unwrap();
                calls.push((target.clone(), text.to_string(), options.clone()));
                calls.len()
            };
            if *self.fail_on_call.lock().unwrap() == Some(call_number) {
                return Err(InjectionError::Other(format!(
                    "simulated failure on insertion #{call_number}"
                )));
            }
            self.result.lock().unwrap().clone()?;
            Ok(InsertReport {
                method_used: InjectionMethod::Native,
                inserted_chars: text.chars().count(),
                target_matched: true,
                clipboard_restored: None,
                warnings: vec![],
            })
        }

        fn paste_text(
            &self,
            target: &TargetContext,
            text: &str,
            options: &InsertOptions,
        ) -> Result<InsertReport, InjectionError> {
            self.insert_text(target, text, options)
        }
    }

    struct Harness {
        manager: Arc<SessionManager>,
        audio_tx: Sender<AudioEvent>,
        engine: Arc<FakeEngine>,
        injector: Arc<FakeInjector>,
        events: Receiver<SessionEvent>,
        audio_stopped: Arc<AtomicBool>,
    }

    fn harness() -> Harness {
        let (engine, engine_rx) = FakeEngine::new();
        engine.load();
        let injector = FakeInjector::new();
        let (audio, audio_stopped) = FakeAudio::new();
        let audio_tx = audio.tx.clone();
        let manager = Arc::new(
            SessionManager::new(engine.clone(), injector.clone(), audio, engine_rx).unwrap(),
        );
        let events = manager.take_events().unwrap();
        Harness {
            manager,
            audio_tx,
            engine,
            injector,
            events,
            audio_stopped,
        }
    }

    fn live_request() -> StartRequest {
        StartRequest {
            mode: RecognitionMode::Live,
            ..Default::default()
        }
    }

    /// Wait for a state matching `predicate`, ignoring preview and earlier states.
    fn wait_for_state(
        events: &Receiver<SessionEvent>,
        predicate: impl Fn(&SessionState) -> bool,
    ) -> SessionState {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for state");
            if let Ok(SessionEvent::State(state)) = events.recv_timeout(remaining)
                && predicate(&state)
            {
                return state;
            }
        }
    }

    fn wait_until_recording(events: &Receiver<SessionEvent>) -> SessionState {
        wait_for_state(events, |s| matches!(s, SessionState::Recording { .. }))
    }

    fn wait_until_finished(events: &Receiver<SessionEvent>) -> SessionState {
        wait_for_state(events, |s| {
            matches!(
                s,
                SessionState::Completed { .. }
                    | SessionState::Cancelled { .. }
                    | SessionState::Error { .. }
            )
        })
    }

    fn wait_until_finished_with_previews(
        events: &Receiver<SessionEvent>,
    ) -> (SessionState, Vec<LivePreview>) {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut previews = Vec::new();
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for terminal state");
            match events.recv_timeout(remaining) {
                Ok(SessionEvent::Preview(preview)) => previews.push(preview),
                Ok(SessionEvent::State(
                    state @ (SessionState::Completed { .. }
                    | SessionState::Cancelled { .. }
                    | SessionState::Error { .. }),
                )) => return (state, previews),
                Ok(SessionEvent::State(_) | SessionEvent::Level(_)) => {}
                Err(_) => panic!("event channel closed"),
            }
        }
    }

    // -- Final mode tests (Milestone 1) --------------------------------------

    #[test]
    fn input_meter_tracks_real_samples_without_exposing_audio() {
        let silent = input_level(3, &[0.0; 1600], 100, -96);
        assert_eq!(silent.bars, [-96; 4]);
        let mut samples = [0.0; 1600];
        samples[400..800].fill(0.5);
        samples[800..1200].fill(-0.25);
        samples[1200..].fill(1.0);
        let loud = input_level(3, &samples, 200, silent.loudest_db);
        assert_eq!(loud.bars, [-96, -6, -12, 0]);
        assert_eq!(loud.peak_db, 0);
        assert_eq!(loud.rms_db, -5);
        let quiet = input_level(3, &[f32::NAN, 0.0], 300, loud.loudest_db);
        assert_eq!(quiet.rms_db, -96);
        assert_eq!(quiet.loudest_db, loud.rms_db);
    }

    #[test]
    fn push_to_talk_release_cannot_stop_a_different_session() {
        let h = harness();
        let id = h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        assert!(matches!(
            h.manager.stop_if_current(id + 1),
            Err(SessionError::NotRecording)
        ));
        assert_eq!(h.manager.state().session_id(), Some(id));
        h.manager.stop_if_current(id).unwrap();
        wait_until_finished(&h.events);
    }

    #[test]
    fn final_typing_inserts_exactly_one_transcript() {
        let h = harness();
        let id = h.manager.start(StartRequest::default()).unwrap();
        assert_eq!(id, 1);
        let state = wait_until_recording(&h.events);
        match state {
            SessionState::Recording {
                session_id,
                target_app,
                mode,
                ..
            } => {
                assert_eq!(session_id, id);
                assert_eq!(target_app.as_deref(), Some("TestApp"));
                assert_eq!(mode, "final");
            }
            other => panic!("unexpected state: {other:?}"),
        }
        h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
        h.audio_tx.send(AudioEvent::Chunk(vec![0.2; 1600])).unwrap();
        h.manager.stop().unwrap();
        let final_state = wait_until_finished(&h.events);
        match final_state {
            SessionState::Completed {
                session_id,
                text,
                injected,
                method,
                clipboard_restored,
                warnings,
                target_app,
                audio_ms,
            } => {
                assert_eq!(session_id, id);
                assert_eq!(text, "hello world");
                assert!(injected);
                assert_eq!(method.as_deref(), Some("native"));
                assert_eq!(clipboard_restored, None);
                assert!(warnings.is_empty(), "warnings: {warnings:?}");
                assert_eq!(target_app.as_deref(), Some("TestApp"));
                assert_eq!(audio_ms, 200);
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        let calls = h.injector.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].0.app_name.as_deref(), Some("TestApp"));
        assert_eq!(calls[0].1, "hello world");
        assert!(h.audio_stopped.load(Ordering::SeqCst));
        assert_eq!(h.engine.pushed.load(Ordering::SeqCst), 3200);
        assert_eq!(*h.engine.finished.lock().unwrap(), vec![id]);
        assert!(!h.manager.state().is_active());
        let second = h.manager.start(StartRequest::default()).unwrap();
        assert_eq!(second, 2);
        wait_until_recording(&h.events);
        h.manager.cancel().unwrap();
        wait_until_finished(&h.events);
    }

    #[derive(Debug)]
    struct StubTranslation(Result<String, String>);

    impl Translator for StubTranslation {
        fn translate(&self, source: &str) -> Result<String, String> {
            assert_eq!(source, "hello world");
            self.0.clone()
        }
    }

    #[test]
    fn translation_only_inserts_successful_output() {
        for result in [
            Ok("سلام دنیا".to_string()),
            Ok(" ".into()),
            Err("missing pack".into()),
        ] {
            let h = harness();
            let request = StartRequest {
                translator: Some(Arc::new(StubTranslation(result.clone()))),
                ..Default::default()
            };
            h.manager.start(request).unwrap();
            wait_until_recording(&h.events);
            h.manager.stop().unwrap();
            let state = wait_until_finished(&h.events);
            if result.as_deref() == Ok("سلام دنیا") {
                assert!(
                    matches!(state, SessionState::Completed { text, .. } if text == "سلام دنیا")
                );
                assert_eq!(h.injector.inserted_texts(), ["سلام دنیا"]);
            } else {
                assert!(
                    matches!(state, SessionState::Error { text: Some(text), .. } if text == "hello world")
                );
                assert!(h.injector.inserted_texts().is_empty());
            }
        }
    }

    #[test]
    fn translation_rejects_live_insertion() {
        let h = harness();
        let request = StartRequest {
            translator: Some(Arc::new(StubTranslation(Ok("test".into())))),
            ..live_request()
        };
        assert!(h.manager.start(request).is_err());
        assert!(h.injector.inserted_texts().is_empty());
    }

    #[test]
    fn final_cancel_inserts_nothing() {
        let h = harness();
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
        h.manager.cancel().unwrap();
        let state = wait_until_finished(&h.events);
        assert!(matches!(state, SessionState::Cancelled { session_id: 1 }));
        assert!(
            h.injector.calls().is_empty(),
            "nothing must be inserted on cancel"
        );
        assert_eq!(*h.engine.cancelled.lock().unwrap(), vec![1]);
        assert!(h.engine.finished.lock().unwrap().is_empty());
        assert!(!h.manager.state().is_active());
    }

    #[test]
    fn microphone_disconnection_finishes_with_warning() {
        let h = harness();
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
        h.audio_tx
            .send(AudioEvent::Disconnected(AudioError::DeviceNotFound(
                "usb-mic".into(),
            )))
            .unwrap();
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Completed {
                text,
                injected,
                warnings,
                ..
            } => {
                assert_eq!(text, "hello world");
                assert!(injected);
                assert!(
                    warnings
                        .iter()
                        .any(|w| w.contains("microphone disconnected")),
                    "expected warning, got {warnings:?}"
                );
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        assert_eq!(h.injector.calls().len(), 1);
    }

    #[test]
    fn engine_failure_is_reported_and_nothing_is_inserted() {
        let h = harness();
        h.engine
            .set_outcome(FinishOutcome::Failed("model corrupted".into()));
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
        h.manager.stop().unwrap();
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Error {
                session_id,
                message,
                text,
            } => {
                assert_eq!(session_id, Some(1));
                assert!(message.contains("model corrupted"), "message: {message}");
                assert!(text.is_none());
            }
            other => panic!("expected Error, got {other:?}"),
        }
        assert!(h.injector.calls().is_empty());
    }

    #[test]
    fn injection_failure_keeps_the_transcript_for_the_ui() {
        let h = harness();
        *h.injector.result.lock().unwrap() = Err(InjectionError::TargetChanged {
            expected: "TestApp".into(),
            actual: "Other".into(),
        });
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
        h.manager.stop().unwrap();
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Error { message, text, .. } => {
                assert!(
                    message.contains("text insertion failed"),
                    "message: {message}"
                );
                assert_eq!(text.as_deref(), Some("hello world"));
            }
            other => panic!("expected Error, got {other:?}"),
        }
    }

    #[test]
    fn empty_transcript_is_completed_without_insertion() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::Words(vec![]));
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.manager.stop().unwrap();
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Completed {
                text,
                injected,
                warnings,
                ..
            } => {
                assert_eq!(text, "");
                assert!(!injected);
                assert!(warnings.iter().any(|w| w.contains("no speech")));
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        assert!(h.injector.calls().is_empty());
    }

    #[test]
    fn events_of_other_sessions_are_ignored() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::Silent);
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.manager.stop().unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while h.engine.finished.lock().unwrap().is_empty() {
            assert!(Instant::now() < deadline, "finish_session was not called");
            thread::sleep(Duration::from_millis(5));
        }
        let _ = h.engine.events.send(AsrEvent::Finished {
            session_id: 999,
            words: vec![Word::new("stale", 0.0, 0.1)],
            language: None,
        });
        thread::sleep(Duration::from_millis(50));
        assert!(h.manager.state().is_active());
        let _ = h.engine.events.send(AsrEvent::Finished {
            session_id: 1,
            words: vec![Word::new("fresh", 0.0, 0.1)],
            language: Some("en".into()),
        });
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Completed { text, .. } => assert_eq!(text, "fresh"),
            other => panic!("expected Completed, got {other:?}"),
        }
        let calls = h.injector.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].1, "fresh");
    }

    #[test]
    fn start_requires_a_loaded_model_and_a_target() {
        let h = harness();
        *h.engine.loaded.lock().unwrap() = None;
        assert_eq!(
            h.manager.start(StartRequest::default()).unwrap_err(),
            SessionError::NoModelLoaded
        );
        h.engine.load();
        h.injector.target_fails.store(true, Ordering::SeqCst);
        assert!(matches!(
            h.manager.start(StartRequest::default()).unwrap_err(),
            SessionError::NoTarget(_)
        ));
        h.injector.target_fails.store(false, Ordering::SeqCst);
        let request = StartRequest {
            inject: false,
            ..Default::default()
        };
        let id = h.manager.start(request).unwrap();
        wait_until_recording(&h.events);
        h.manager.stop().unwrap();
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Completed {
                session_id,
                injected,
                ..
            } => {
                assert_eq!(session_id, id);
                assert!(!injected);
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        assert!(h.injector.calls().is_empty());
    }

    #[test]
    fn busy_stop_and_cancel_states_are_rejected_correctly() {
        let h = harness();
        assert_eq!(h.manager.stop().unwrap_err(), SessionError::NotRecording);
        assert_eq!(h.manager.cancel().unwrap_err(), SessionError::NotRecording);
        assert_eq!(h.manager.pause().unwrap_err(), SessionError::NotRecording);
        assert_eq!(h.manager.resume().unwrap_err(), SessionError::NotPaused);
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        assert_eq!(
            h.manager.start(StartRequest::default()).unwrap_err(),
            SessionError::Busy("recording")
        );
        h.manager.cancel().unwrap();
        wait_until_finished(&h.events);
        // The manager is free again after cancelling.
        let second = h.manager.start(StartRequest::default()).unwrap();
        assert_eq!(second, 2);
        wait_until_recording(&h.events);
        h.manager.cancel().unwrap();
        wait_until_finished(&h.events);
    }

    #[test]
    fn cancel_during_processing_is_rejected() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::Silent);
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.manager.stop().unwrap();
        wait_for_state(&h.events, |s| matches!(s, SessionState::Processing { .. }));
        assert_eq!(
            h.manager.cancel().unwrap_err(),
            SessionError::NotCancellable
        );
        let _ = h.engine.events.send(AsrEvent::Finished {
            session_id: 1,
            words: vec![Word::new("ok", 0.0, 0.1)],
            language: None,
        });
        wait_until_finished(&h.events);
    }

    #[test]
    fn capturing_talknib_itself_is_rejected() {
        let h = harness();
        h.injector
            .target_pid
            .store(std::process::id(), Ordering::SeqCst);
        let err = h.manager.start(StartRequest::default()).unwrap_err();
        match err {
            SessionError::NoTarget(message) => {
                assert!(message.contains("TalkNib itself"), "message: {message}");
            }
            other => panic!("expected NoTarget, got {other:?}"),
        }
        assert!(h.engine.started.lock().unwrap().is_empty());
        assert!(h.injector.calls().is_empty());
        assert!(!h.manager.state().is_active());
    }

    #[test]
    fn audio_start_failure_is_reported() {
        let (engine, engine_rx) = FakeEngine::new();
        engine.load();
        let injector = FakeInjector::new();
        let (tx, rx) = unbounded();
        let audio = Arc::new(FakeAudio {
            tx,
            rx,
            stop_called: Arc::new(AtomicBool::new(false)),
            fail_start: true,
        });
        let manager =
            Arc::new(SessionManager::new(engine, injector.clone(), audio, engine_rx).unwrap());
        let events = manager.take_events().unwrap();
        manager.start(StartRequest::default()).unwrap();
        let state = wait_until_finished(&events);
        match state {
            SessionState::Error { message, .. } => {
                assert!(
                    message.contains("microphone unavailable"),
                    "message: {message}"
                );
            }
            other => panic!("expected Error, got {other:?}"),
        }
        assert!(injector.calls().is_empty());
    }

    // -- Pause / resume -------------------------------------------------------

    #[test]
    fn pause_stops_forwarding_audio_and_resume_continues() {
        let h = harness();
        h.manager.start(StartRequest::default()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
        // Wait until the chunk reached the engine.
        let deadline = Instant::now() + Duration::from_secs(2);
        while h.engine.pushed.load(Ordering::SeqCst) < 1600 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        h.manager.pause().unwrap();
        wait_for_state(&h.events, |s| matches!(s, SessionState::Paused { .. }));
        assert_eq!(h.manager.pause().unwrap_err(), SessionError::AlreadyPaused);
        // Chunks sent while paused are consumed but not forwarded.
        h.audio_tx.send(AudioEvent::Chunk(vec![0.2; 1600])).unwrap();
        thread::sleep(Duration::from_millis(80));
        assert_eq!(h.engine.pushed.load(Ordering::SeqCst), 1600);
        // Resume restores forwarding and recording state.
        h.manager.resume().unwrap();
        wait_for_state(&h.events, |s| matches!(s, SessionState::Recording { .. }));
        h.audio_tx.send(AudioEvent::Chunk(vec![0.3; 1600])).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while h.engine.pushed.load(Ordering::SeqCst) < 3200 {
            assert!(Instant::now() < deadline);
            thread::sleep(Duration::from_millis(5));
        }
        // Stop while paused also works and finishes the session.
        h.manager.pause().unwrap();
        wait_for_state(&h.events, |s| matches!(s, SessionState::Paused { .. }));
        h.manager.stop().unwrap();
        let state = wait_until_finished(&h.events);
        assert!(matches!(state, SessionState::Completed { .. }));
    }

    // -- Live mode tests (Milestone 2) ---------------------------------------

    #[test]
    fn live_mode_inserts_only_committed_segments_once() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("Hello", 0.0, 0.2),
            Word::new("world.", 0.3, 0.6),
        ]));
        h.engine.set_push_script(vec![
            vec![
                ScriptEvent::Language("en"),
                ScriptEvent::Partial(vec!["Hel"]),
                ScriptEvent::Partial(vec!["Hello"]),
            ],
            vec![
                ScriptEvent::Commit(vec![("Hello", false)]),
                ScriptEvent::Partial(vec!["wor"]),
            ],
            vec![ScriptEvent::Commit(vec![("world.", false)])],
        ]);
        h.manager.start(live_request()).unwrap();
        let state = wait_until_recording(&h.events);
        match state {
            SessionState::Recording { mode, .. } => assert_eq!(mode, "live"),
            other => panic!("unexpected state: {other:?}"),
        }
        for _ in 0..3 {
            h.audio_tx.send(AudioEvent::Chunk(vec![0.1; 1600])).unwrap();
            // Give the worker time to push and process scripted events.
            thread::sleep(Duration::from_millis(40));
        }
        h.manager.stop().unwrap();
        let (state, previews) = wait_until_finished_with_previews(&h.events);
        // Only the two committed segments were inserted, in order, with the
        // spacing rule: "Hello" + " world." = "Hello world.".
        assert_eq!(h.injector.inserted_texts(), vec!["Hello", " world."]);
        assert_eq!(
            h.injector.inserted_texts().concat(),
            "Hello world.",
            "committed insertions must concatenate to the final text"
        );
        match state {
            SessionState::Completed {
                text,
                injected,
                method,
                ..
            } => {
                assert_eq!(text, "Hello world.");
                assert!(injected);
                assert_eq!(method.as_deref(), Some("native"));
            }
            other => panic!("expected Completed, got {other:?}"),
        }
        // Partials were surfaced as previews and never inserted: the committed
        // preview text is always a real committed prefix ("Hello"), never the
        // partial "Hel".
        assert!(!previews.is_empty(), "expected preview events");
        assert!(
            previews
                .iter()
                .all(|p| p.committed.is_empty() || p.committed.starts_with("Hello"))
        );
        assert!(previews.iter().any(|p| p.pending.contains("Hel")));
        assert!(previews.iter().any(|p| p.language.as_deref() == Some("en")));
        let last_partial = previews
            .iter()
            .find(|p| p.pending.contains("wor"))
            .expect("preview with pending 'wor'");
        assert_eq!(last_partial.committed, "Hello");
        assert_eq!(last_partial.pending, " wor");
        // A second session must start cleanly (no duplicate insertion state).
        let h_id = h.manager.start(live_request()).unwrap();
        assert_eq!(h_id, 2);
    }

    #[test]
    fn live_mode_handles_joined_scripts_without_extra_spaces() {
        let h = harness();
        // Khmer/Chinese-style words where `join` means "no space before".
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word {
                text: "សួស្តី".into(),
                start: 0.0,
                end: 0.1,
                join: false,
            },
            Word {
                text: "កម្ពុជា".into(),
                start: 0.1,
                end: 0.2,
                join: true,
            },
            Word {
                text: "!".into(),
                start: 0.2,
                end: 0.3,
                join: true,
            },
        ]));
        h.engine.set_push_script(vec![
            vec![ScriptEvent::Commit(vec![("សួស្តី", false), ("កម្ពុជា", true)])],
            vec![ScriptEvent::Commit(vec![("!", true)])],
        ]);
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.manager.stop().unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        assert_eq!(h.injector.inserted_texts(), vec!["សួស្តីកម្ពុជា", "!"]);
        match state {
            SessionState::Completed { text, .. } => assert_eq!(text, "សួស្តីកម្ពុជា!"),
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[test]
    fn live_mode_commits_that_arrive_during_finish_are_inserted() {
        let h = harness();
        // The engine commits its last words only when finish_session is called.
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("one", 0.0, 0.1),
            Word::new("two", 0.1, 0.2),
        ]));
        h.engine
            .set_push_script(vec![vec![ScriptEvent::Commit(vec![("one", false)])]]);
        h.engine.set_finish_script(vec![
            ScriptEvent::Commit(vec![("two", false)]),
            ScriptEvent::Partial(vec![]),
        ]);
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.manager.stop().unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        assert_eq!(h.injector.inserted_texts(), vec!["one", " two"]);
        match state {
            SessionState::Completed { text, .. } => assert_eq!(text, "one two"),
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[test]
    fn live_mode_without_commits_falls_back_to_final_insertion_once() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("only", 0.0, 0.1),
            Word::new("final", 0.1, 0.2),
        ]));
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.manager.stop().unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        assert_eq!(h.injector.inserted_texts(), vec!["only final"]);
        match state {
            SessionState::Completed { text, injected, .. } => {
                assert_eq!(text, "only final");
                assert!(injected);
            }
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[test]
    fn live_mode_cancel_before_commit_inserts_nothing_and_after_commit_keeps_it() {
        // Part 1: cancel before any commit.
        let h = harness();
        h.engine
            .set_outcome(FinishOutcome::FinishedOnly(vec![Word::new(
                "never", 0.0, 0.1,
            )]));
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(30));
        h.manager.cancel().unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        assert!(matches!(state, SessionState::Cancelled { .. }));
        assert!(h.injector.calls().is_empty());
        assert_eq!(*h.engine.cancelled.lock().unwrap(), vec![1]);

        // Part 2: cancel after one commit; committed text stays, nothing more is inserted.
        let h = harness();
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("kept", 0.0, 0.1),
            Word::new("lost", 0.1, 0.2),
        ]));
        h.engine
            .set_push_script(vec![vec![ScriptEvent::Commit(vec![("kept", false)])]]);
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.manager.cancel().unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        assert!(matches!(state, SessionState::Cancelled { .. }));
        assert_eq!(h.injector.inserted_texts(), vec!["kept"]);
    }

    #[test]
    fn live_mode_insertion_failure_stops_the_session_with_the_spoken_text() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("first", 0.0, 0.1),
            Word::new("second", 0.1, 0.2),
        ]));
        h.engine.set_push_script(vec![
            vec![ScriptEvent::Commit(vec![("first", false)])],
            vec![ScriptEvent::Commit(vec![("second", false)])],
        ]);
        *h.injector.fail_on_call.lock().unwrap() = Some(2);
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        let state = wait_until_finished(&h.events);
        match state {
            SessionState::Error { message, text, .. } => {
                assert!(
                    message.contains("text insertion failed"),
                    "message: {message}"
                );
                assert_eq!(text.as_deref(), Some("first"));
            }
            other => panic!("expected Error, got {other:?}"),
        }
        assert_eq!(h.injector.inserted_texts(), vec!["first", " second"]);
        assert_eq!(*h.engine.cancelled.lock().unwrap(), vec![1]);
    }

    #[test]
    fn live_mode_replace_event_warns_and_does_not_rewrite_inserted_text() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("Hello", 0.0, 0.1),
            Word::new("world.", 0.1, 0.2),
        ]));
        h.engine
            .set_push_script(vec![vec![ScriptEvent::Commit(vec![("Hello", false)])]]);
        h.engine.set_finish_script(vec![
            ScriptEvent::Commit(vec![("world.", false)]),
            // Paragraph formatting replaces committed words at finish.
            ScriptEvent::Replace(vec!["Hello", "world.\n\n"]),
        ]);
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.manager.stop().unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        // Insertions are unchanged from the committed words.
        assert_eq!(h.injector.inserted_texts(), vec!["Hello", " world."]);
        match state {
            SessionState::Completed { warnings, .. } => {
                assert!(
                    warnings.iter().any(|w| w.contains("reformatted")),
                    "expected reformat warning, got {warnings:?}"
                );
            }
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[test]
    fn live_mode_microphone_disconnection_finishes_and_inserts_remaining() {
        let h = harness();
        h.engine.set_outcome(FinishOutcome::FinishedOnly(vec![
            Word::new("Hello", 0.0, 0.1),
            Word::new("there.", 0.1, 0.2),
        ]));
        h.engine
            .set_push_script(vec![vec![ScriptEvent::Commit(vec![("Hello", false)])]]);
        h.manager.start(live_request()).unwrap();
        wait_until_recording(&h.events);
        h.audio_tx.send(AudioEvent::Chunk(vec![0.0; 1600])).unwrap();
        thread::sleep(Duration::from_millis(40));
        h.audio_tx
            .send(AudioEvent::Disconnected(AudioError::DeviceNotFound(
                "usb".into(),
            )))
            .unwrap();
        let (state, _) = wait_until_finished_with_previews(&h.events);
        assert_eq!(h.injector.inserted_texts(), vec!["Hello", " there."]);
        match state {
            SessionState::Completed { text, warnings, .. } => {
                assert_eq!(text, "Hello there.");
                assert!(
                    warnings
                        .iter()
                        .any(|w| w.contains("microphone disconnected"))
                );
            }
            other => panic!("expected Completed, got {other:?}"),
        }
    }

    #[test]
    fn preview_strings_handle_spacing_and_join_flags() {
        let committed = vec![Word::new("Hello", 0.0, 0.1)];
        let open = vec![Word::new("wor", 0.1, 0.2)];
        let (c, p) = preview_strings(&committed, &open, &[]);
        assert_eq!(c, "Hello");
        assert_eq!(p, " wor");
        // No space before the first pending word when nothing is committed yet.
        let (c, p) = preview_strings(&[], &open, &[]);
        assert_eq!(c, "");
        assert_eq!(p, "wor");
        // Joined words never get a separating space.
        let tail = vec![Word {
            text: "!".into(),
            start: 0.0,
            end: 0.0,
            join: true,
        }];
        let (_, p) = preview_strings(&committed, &[], &tail);
        assert_eq!(p, "!");
    }

    #[test]
    fn appended_segment_returns_only_the_suffix() {
        assert_eq!(appended_segment("", "Hello"), "Hello");
        assert_eq!(appended_segment("Hello", "Hello world"), " world");
        assert_eq!(appended_segment("Hello", "Hello"), "");
        // Divergence (should not happen with append-only commits) returns the full text.
        assert_eq!(appended_segment("Hello", "Hullo"), "Hullo");
    }
}
