# TalkNib Architecture

The Tauri 2 desktop application supports final and live dictation, configurable
global and local shortcuts, a non-focusable recording widget and local word
replacements. The React main window can retain a bounded opt-in history in
memory. Persistent history and interface localization remain future work.

## 1. Principles

1. **Rust-first core.** Audio capture, ASR execution, recording sessions, model
   management, text processing, global shortcuts, text injection, configuration,
   and platform integrations live in Rust crates. React renders the UI, keeps
   optional in-memory history and sends user intents over Tauri commands.
2. **No cloud in the core.** Everything runs locally. The only network operation
   is downloading models from the pinned, checksum-verified catalog.
3. **Privacy by default.** No telemetry, no accounts, no raw-audio retention, no
   transcript content in logs.
4. **Engine independence.** Only `talknib-asr-tiny` depends on `tinyasr`.
5. **Platform code is isolated** in target-specific modules/crates behind
   interfaces with capability detection.
6. **Nothing blocks the UI thread.** Audio, ASR, downloads and platform calls
   run on dedicated threads; the UI receives events.
7. **Bounded resources.** Audio queues are bounded; idle means no inference, no
   polling.

## 2. Runtime data flow

```
                  ┌──────────────────────────── TalkNib (Rust) ───────────────────────────┐
 user presses     │                                                                        │
 global hotkey ──►│ Shortcut dispatch ──► Session manager                │
 (or prototype   │                                   │                                    │
  CLI trigger)   │                                   ├─► Target capture (injection crate) │
                  │                                   │        │                           │
                  │                                   ▼        ▼                           │
                  │                           AudioCapture (cpal) ──► bounded raw queue   │
                  │                                   │  format conversion + rubato 16 kHz│
                  │                                   ▼                                    │
                  │                     ┌──────────────────────────┐                       │
                  │                     │      AsrEngine trait     │◄── Model files        │
                  │                     │  (talknib-asr-tiny)      │    (ModelManager)     │
                  │                     └──────────────────────────┘                       │
                  │                                   │ AsrEvent (Partial/Commit/Replace/  │
                  │                                   │  Language/Eou/Finished/…)          │
                  │                                   ▼                                    │
                  │             Session manager ──► Text processing (planned) ──► Dictionary│
                  │                                   │                                    │
                  │                                   ▼                                    │
                  │                  TextInjector (native / clipboard fallback) ──► other app│
                  │                                   │                                    │
                  │                     History (SQLite, planned) · Widget/UI (Tauri)│
                  └────────────────────────────────────────────────────────────────────────┘
```

## 3. Workspace layout (Milestone 0)

```
apps/
  desktop/                  Tauri 2 desktop app
    src/                      React + TypeScript + Tailwind CSS UI and widget
    src-tauri/                Rust shell: AppState, commands, tray, hotkey, snapshot events
  proto/                    talknib-proto — M0 validation CLI (not shipped)
crates/
  talknib-core/             data directory layout, resolved paths
  talknib-audio/            cpal capture, bounded queues, rubato resampling
  talknib-asr/              engine-independent ASR trait, events, errors, word joining
  talknib-asr-tiny/         tinyasr 0.1.0 adapter (only crate that imports tinyasr)
  talknib-model-manager/    manifest, verified download, install, verify, delete, storage
  talknib-injection/        TextInjector trait + macOS / Windows / unsupported backends
  talknib-session/          recording session manager (states, routing, final typing)
  talknib-settings/         config.toml model, validation, atomic save
resources/
  model-manifest/manifest.json   versioned catalog (generated from pinned upstream release)
docs/                       architecture, validation report, testing, privacy, platform support
tests/fixtures/             synthetic speech WAV fixtures (generated, no personal data)
scripts/                    manifest generator
```

Crates added in later milestones: `talknib-hotkey` (only if push-to-talk and
binding logic outgrows the app shell), `talknib-text`, `talknib-dictionary`,
`talknib-history`, `talknib-platform`. Crates are only added when they carry
real responsibility; a crate with one trivial function is merged into its
neighbour.

### Dependency rules

```
talknib-core ◄── everything (paths only)
talknib-asr  ◄── talknib-asr-tiny, (future) session/core
talknib-asr-tiny ──► tinyasr (the ONLY place)
talknib-audio ──► cpal, rubato, crossbeam-channel
talknib-model-manager ──► ureq, sha2, flate2, serde_json
talknib-injection ──► platform APIs (CoreGraphics/AppKit on macOS, Win32 on Windows)
```

`talknib-model-manager` does not depend on any ASR crate: it installs files by
manifest. The engine adapter receives installed paths via
`talknib_asr::ModelLoadRequest`.

## 4. ASR abstraction (`talknib-asr`)

```rust
pub trait AsrEngine: Send + Sync {
    fn engine_info(&self) -> EngineInfo;                    // name, version, api, capabilities
    fn available_languages(&self) -> Vec<String>;           // languages of the loaded model
    fn loaded_model(&self) -> Option<LoadedModelInfo>;
    fn load_model(&self, request: &ModelLoadRequest) -> Result<LoadedModelInfo, AsrError>;
    fn unload_model(&self) -> Result<(), AsrError>;
    fn start_session(&self, params: SessionParams) -> Result<(), AsrError>;
    fn push_audio(&self, session_id: SessionId, samples: &[f32]) -> Result<(), AsrError>;
    fn finish_session(&self, session_id: SessionId) -> Result<(), AsrError>;
    fn cancel_session(&self, session_id: SessionId) -> Result<(), AsrError>;
}
```

Audio is always **16 kHz mono `f32` in `[-1, 1]`**; conversion is the audio
crate's job, not the engine's.

Events arrive on a caller-provided `crossbeam_channel::Sender<AsrEvent>`:

| Event | Meaning |
|---|---|
| `Partial { session_id, open, tail }` | Live mode only: uncommitted words, replaces the previous `Partial` |
| `Commit { session_id, words }` | Words appended to the session transcript forever |
| `Replace { session_id, words }` | Replaces all committed words (paragraph formatting at finish, only when `tinypar` is loaded) |
| `Language { session_id, language }` | Selected/switched language |
| `Eou { session_id, at, p }` | End-of-turn probability diagnostic |
| `Finished { session_id, words, language }` | Terminal: complete final transcript |
| `Cancelled { session_id }` | Terminal: nothing was inserted for this session |
| `Failed { session_id, error }` | Terminal: engine failure |

Contract:

* Every session ends with exactly one terminal event (`Finished`, `Cancelled`
  or `Failed`); nothing follows it for that session.
* Events of one session never carry another session's id. Consumers route by
  `session_id` and drop events of inactive sessions (tested).
* `load_model` with the model that is already loaded is a no-op. Loading a
  different model while sessions are active fails with `AsrError::Busy`, so an
  active recording can never be corrupted by a model switch. The session manager
  finishes or cancels the session, waits for `Finished`/`Cancelled`, then loads.
* Model files are validated on load; missing files are `AsrError::MissingFile`.

### tinyasr adapter (`talknib-asr-tiny`)

* Depends on the published `tinyasr = "=0.1.0"` (API version 9). The crate is
  pinned because upstream's git `main` has already diverged from the published
  release (API version 10); upgrades are deliberate adapter work.
* A **worker thread** owns the loaded `Arc<tinyasr::Models>` and the session
  table; model loading/unloading happens there.
* Each session gets its **own thread** where `Arc<Models>` and
  `tinyasr::Session<'m>` / `tinyasr::Transcription<'m>` live together (tinyasr's
  recognizer borrows the loaded model). Panics in a session are caught and
  reported as `Failed`, never taking down the worker or other sessions.
* **Live mode** = `tinyasr::Session::new(&models, &langs, Options)` +
  `push()` / `finish()`. tinyasr events map 1:1 onto `AsrEvent`.
* **Final mode** = the session thread buffers the 16 kHz audio and runs
  `tinyasr::Transcription::new(&models, &audio, &langs, beam)` at `finish`;
  decoded pieces become `Commit` events, then `Finished`.
* Empty `languages` means "any language of the model"; tinyasr 0.1.0 then picks
  the language at each full-context pass and reports it via `Language`.
* Model files for tinyasr: `model_dir/model.tzf` (uncompressed TZF) and
  `shared_dir/silero_vad.onnx`; optional `shared_dir/tinypar.tpar` when
  paragraphing is requested.

### Known engine behaviour that shapes the product

* `Replace` after `finish` (paragraph formatting with tinypar) changes text that
  live typing may already have inserted. Policy: **live typing does not enable
  paragraphing**; final typing may. Without tinypar no `Replace` is ever emitted.
* Multi-language sessions cost one full-context pass per candidate language per
  re-decode; with automatic selection prefer the smallest model containing the
  plausible languages, or run tinylid first (upstream v10).
* tinyasr 0.1.0 has no context biasing; dictionary support in M0 is therefore
  limited to deterministic text replacement (later `talknib-text`), not engine
  biasing.

## 5. Audio pipeline (`talknib-audio`)

```
cpal input callback (real-time)        processing thread                consumer
────────────────────────────────       ────────────────────            ─────────
Data (any format) ─► mono f32   ──►   bounded raw queue (64)  ──►  StreamResampler ──► 16 kHz chunks ──► bounded out queue (64) ──► events()
try_send; drop+count if full          (rubato Async sinc, 1024-frame chunks, fixed input)
```

* The callback never blocks and never resamples: it converts samples to mono
  `f32` and calls `try_send`. A full queue drops the chunk and increments
  `CaptureStats::dropped_chunks`.
* Sample formats supported: I8/I16/I32/I64/U8/U16/U32/U64/F32/F64 (24-bit and
  DSD formats report `UnsupportedSampleFormat`).
* Channel averaging converts multi-channel input to mono.
* Resampling to 16 kHz uses rubato's asynchronous sinc resampler
  (`StreamResampler`, fixed 1024-frame input chunks). Same-rate input is passed
  through. `flush()` zero-pads the last partial chunk (≤ 1024 input samples ≈
  21 ms trailing silence at 48 kHz).
* Device disconnection / stream errors surface as `AudioEvent::Disconnected`.
  Queued `Chunk`s are delivered before the terminal event.
* `CaptureStats` (input rate/channels, samples captured, dropped chunks,
  duration) is returned by `stop()`.
* Device identity uses cpal's stable `DeviceId` (serialisable string).

## 6. Model management (`talknib-model-manager`)

* **Manifest**: `resources/model-manifest/manifest.json`, schema version 1,
  embedded with `include_str!`; validated on load (unique ids, 64-hex SHA-256,
  https or loopback URLs, plain file names, known shared references, positive
  sizes). 38 ASR packs + 3 shared resources (Silero VAD required; tinypar and
  tinylid optional). Generated from the pinned HuggingFace revision by
  `scripts/generate-model-manifest.py`; never hardcoded in UI.
* **On-disk layout** below `<data>/models/`:
  `asr/<model id>/model.tzf` + `.talknib-installed.json`,
  `shared/<file>` + `.talknib-installed-<id>.json`, `downloads/<archive>.part`.
* **Install flow**: ensure required shared resources → resume or download
  `.part` (HTTP Range; SHA-256 computed incrementally, including the resumed
  prefix) → verify archive SHA-256 → unpack gzip to staging while hashing →
  verify unpacked size → write marker → swap directory/file with rename →
  delete `.part`. A failure at any step leaves any previously installed model
  untouched.
* **Pause / resume / cancel**: the progress callback returns `Continue`,
  `Pause` (keeps `.part`, returns `InstallOutcome::Paused`) or `Cancel`
  (deletes `.part`, `ModelError::Cancelled`). A dropped connection keeps the
  partial file; the next install resumes with `Range: bytes=N-`.
* **States**: `NotInstalled`, `Downloading`, `Paused`, `Verifying`, `Installing`,
  `Installed`, `Loading`, `Loaded`, `Failed`, `UpdateAvailable`. `state()` derives
  the persistent states from disk; transient progress states travel in
  `InstallProgress`.
* **Protection**: the active model (`set_active_model`) cannot be deleted
  (`ModelInUse`); concurrent installs of the same artifact are rejected
  (`AlreadyInProgress`).
* **Integrity**: `verify_model` / `verify_shared` re-hash the installed file and
  compare it with the install marker and the manifest.

## 7. Text injection (`talknib-injection`)

```rust
pub trait TextInjector: Send + Sync {
    fn name(&self) -> &'static str;
    fn capabilities(&self) -> InjectionCapabilities; // native typing, clipboard paste, replace_owned_text, target capture
    fn check_permissions(&self) -> PermissionState;
    fn request_permissions(&self) -> PermissionState;
    fn capture_target(&self) -> Result<TargetContext, InjectionError>;
    fn insert_text(&self, target, text, options) -> Result<InsertReport, InjectionError>;
    fn paste_text(&self, target, text, options) -> Result<InsertReport, InjectionError>;
    fn replace_owned_text(&self, target, owned, replacement, options) -> Result<InsertReport, InjectionError>;
}
```

`TargetContext` records the focused application at recording start (name,
bundle id / executable, pid, platform handle). With `require_same_target`
(default) insertion is refused with `TargetChanged` if another application is
frontmost. This implements the default focus policy "keep the original target".

| | macOS | Windows |
|---|---|---|
| Native Unicode typing | `CGEventKeyboardSetUnicodeString` batches (≤16 UTF-16 units, whole `char`s, 12 ms pause between batches); `\n`/`\t` as Return/Tab key events | `SendInput` with `KEYEVENTF_UNICODE` per UTF-16 unit; `\n`/`\t` as `VK_RETURN`/`VK_TAB`; partial sends are detected |
| Clipboard paste | `NSPasteboard`: snapshot every item and type, write string, post Cmd+V, wait `paste_settle_ms`, restore only if `changeCount` unchanged | `CF_UNICODETEXT` + Ctrl+V; snapshot every HGLOBAL-backed format; restore only if `GetClipboardSequenceNumber` unchanged; GDI-handle formats (bitmaps, metafiles, palettes) cannot be preserved and produce a warning |
| `Auto` policy | clipboard paste first (most compatible for Unicode/RTL/multiline), native typing as fallback | native typing first, clipboard paste as fallback |
| `replace_owned_text` | unsupported | unsupported |
| Permissions | Accessibility (`AXIsProcessTrusted`) + event posting (`CGPreflightPostEventAccess`); `request_permissions` shows the system prompt | none; UIPI can still block injection into elevated windows and `SendInput` reports it |

Clipboard helpers (`set_clipboard_text` etc.) are planned for live-typing worker code
that needs direct clipboard access.

### Text insertion strategy for live mode (planned, Milestone 2)

Native input APIs provide no way to identify text inserted by TalkNib inside a
foreign control, so `replace_owned_text` is not implemented and TalkNib will
never select or delete arbitrary text to "fix" a partial. The planned strategy:

1. Keep three clearly separated strings per session: `committed` (already
   inserted), `pending` (uncommitted partial segment) and `final`.
2. Insert only `Commit` words into the target application, once, in order.
3. If the widget preview differs from what was inserted, correct only inside
   TalkNib's own overlay/preview, never in the target.
4. A "stable segment" policy decides when a partial becomes committable; if
   safe correction is impossible, finalize the segment only when the engine
   commits it.

## 8. Recording session manager (`talknib-session`)

`SessionManager` orchestrates one recording at a time and is shared (behind an
`Arc`) by the app shell, the hotkey handler and the tray.

State machine (serialised to the UI as `SessionState`):

```
Idle ─► Starting ─► Recording ─► Processing ─► Injecting ─► Completed
                     │              │
                     ├─(cancel)─────┴──────────────► Cancelled   (nothing inserted)
                     └─(mic/engine error)──────────► Error       (optional text kept)
```

* **Monotonic session ids**; the engine-event router thread forwards `AsrEvent`s
  strictly by session id to the worker of that session. Events of finished or
  foreign sessions are dropped; the worker of a session also waits for the
  terminal event *of its own id* only. A test injects a stale `Finished` event
  of another session and verifies it is ignored.
* **Target capture at start**: `start(request)` captures the `TargetContext` on
  the calling thread before returning the session id (the hotkey was just
  pressed, the user's text field has focus). A captured target whose pid is
  TalkNib itself is rejected (`NoTarget`) so a UI-started session can never type
  back into TalkNib's own window.
* **Audio backend abstraction**: `AudioBackend`/`AudioCaptureHandle` wrap the
  real cpal capture (`CpalAudioBackend`); tests provide a fake source.
* **Worker thread per session**: start capture → start engine session →
  `Recording` → `select!` over audio chunks and control commands (`Stop`,
  `Cancel`) → on stop/disconnect: stop capture, drain the flushed audio, push it
  to the engine, `finish_session`, wait (≤180 s) for the session's terminal
  event → **Final typing inserts the transcript exactly once** via
  `TextInjector::insert_text` with the captured target and the settings-derived
  `InsertOptions` (`require_same_target: true`).
* **Microphone disconnection** ends the recording gracefully: captured audio is
  still transcribed and inserted, with a warning in the result. Dropped audio
  chunks from the bounded pipeline are reported as warnings too.
* **Cancel** stops capture, cancels the engine session, discards text and never
  calls the injector. Cancelling is refused once the session is in `Processing`
  or `Injecting`.
* **Empty transcripts** complete with `injected: false` and a warning instead of
  inserting nothing silently.
* **Injection failures** produce `Error { text: Some(..) }` so the recognized
  text is not lost from the UI.
* **Live mode** (Milestone 2): while recording, the worker listens to engine
  `Partial`, `Commit`, `Replace`, `Language` and `Eou` events through the
  section router. `Partial` events become [`LivePreview`] updates
  (`SessionEvent::Preview` → `talknib://preview`), never insertions. `Commit`
  words are appended to the transcript and the *new suffix* (spacing and `join`
  flags handled by re-joining the full word list) is inserted exactly once via
  `TextInjector::insert_text`. Commits may also arrive while finishing after
  `finish_session`; any suffix still missing from `Finished.words` is inserted
  afterwards (this also covers engines that only report a final transcript).
  A `Replace` event (paragraph formatting) never rewrites already inserted text;
  it records a warning and the final transcript replaces the reported text.
  Insertion failure mid-session cancels the engine and reports `Error` with the
  text inserted so far.
* **Pause / resume** (both modes): while paused the worker keeps consuming
  microphone chunks but does not forward them to the engine, so the recognizer
  sees no discontinuity; state becomes `Paused` and returns to `Recording` on
  resume (elapsed time keeps counting from the original start).

## 9. Model switching

`AsrEngine::load_model` refuses to switch while sessions are active (`Busy`).
The orchestrator: finish/cancel the active session → await its terminal event →
`load_model(new)` (unloads the previous model first) → confirm
`LoadedModelInfo` → resume. Loading the already-loaded model is a no-op.

## 10. Persistence and data layout

```
<data>/
├── config.toml          (talknib-settings; TOML, validated, atomic tmp+rename save)
├── database/talknib.db  (M3 history/metrics via SQLite migrations)
├── models/
│   ├── asr/<model id>/model.tzf
│   ├── shared/silero_vad.onnx, tinypar.tpar, tinylid.bin
│   └── downloads/*.part
├── logs/                (never transcript bodies or raw audio)
└── cache/
```

Defaults: macOS `~/Library/Application Support/TalkNib`, Windows
`%APPDATA%/TalkNib`, Linux `$XDG_DATA_HOME/talknib`. `TALKNIB_DATA_DIR`
overrides the root for the current process (tests, portable use, prototype, and
the desktop app itself).

`config.toml` keys: `schema_version`, `active_model`, `language`
(absent = automatic), `hotkey`, `input_device`, `injection_method`
(`auto|native|clipboard`), `restore_clipboard`, `paste_settle_ms`,
`recognition_mode` (`final|live`), `show_widget`, `shortcuts` and `dictionary`. Validation
rejects unknown schema versions, empty/oversized hotkeys, delays > 5000 ms and
blank codes. Unknown keys and multi-writer baseline-diff merge (the rustyfiles
pattern) are planned for Milestone 3 along with the remaining settings.

## 11. Desktop application (`apps/desktop`)

* **Tauri 2 + React 19 + TypeScript + Tailwind CSS 4 + Lucide icons**; the Rust
  core remains authoritative. The frontend never reads model files or audio.
* **State model**: the Rust shell owns `AppState` (paths, catalog, model
  manager, settings, engine, injector, session manager, download controls,
  last transcription, notice). After every meaningful change it emits a full
  `AppSnapshot` on `talknib://snapshot`; download progress is streamed
  separately on `talknib://download-progress`. The frontend keeps one snapshot
  object and local UI state; commands return quickly and never block the UI
  thread (`#[tauri::command(async)]` runs on worker threads).
* **Threads in the shell**: background threads load the active model at startup
  and on activation, run model installations (with pause/cancel controls backed
  by an atomic flag per download), run session starts triggered by hotkey/tray,
  and forward `SessionState` events from the session manager (logging state
  names only, never transcript content).
* **Commands**: `get_snapshot`, `list_devices`, `install_model`, `pause_install`,
  `cancel_install`, `uninstall_model`, `set_active_model`, `start_session`,
  `start_session_from_ui`, `stop_session`, `cancel_session`, `pause_session`,
  `resume_session`, `update_settings`, `request_permissions`, `clear_notice`,
  `show_main_window`.
* **Events**: `talknib://snapshot` (full state), `talknib://download-progress`,
  `talknib://preview` (live preview updates for the Dashboard and widget).
* **Floating widget** (Milestone 2): a second Tauri webview window `widget`
  (`widget.html` → `src/widget.tsx`) created at startup hidden, borderless,
  transparent, always-on-top, `skip_taskbar`, `focused(false)`,
  `focusable(false)` (so showing it never makes it key and never steals keyboard
  focus from the destination application), positioned bottom-center of the
  primary monitor, visible on all workspaces. The session event thread shows it
  when a session becomes active and hides it 1.7 s after a terminal state
  (generation counter prevents a stale timer from hiding a new session). It
  shows state, elapsed time, the live preview (`committed` solid + `pending`
  dimmed) and Pause/Resume, Stop and Cancel buttons; the card is draggable
  through `data-tauri-drag-region` (capability `core:window:allow-start-dragging`).
  `show_widget` in `config.toml` disables it. `macOSPrivateApi` +
  `macos-private-api` feature enable the transparent background.
* **Recognition modes**: `recognition_mode = "final" | "live"` in Settings.
  Live mode with `Auto` insertion uses native Unicode typing on macOS (the
  clipboard-first `Auto` policy is reserved for one-shot final insertion) so
  the clipboard is not churned for every committed segment.
* **Shortcuts** use the Tauri global shortcut plugin for the toggle and any
  assigned global actions. Rust stages registration changes, handles key
  releases and ties hold-to-talk to the owning session ID. Local navigation,
  mode and copy bindings are dispatched in the main window. The editor
  suppresses global actions during capture. Settings retain the legacy
  `hotkey` field for toggle and store other assignments in `shortcuts`.
* **Hotkey / tray start**: `on_hotkey` starts a background thread that ensures
  the active model is loaded (lazy loading) and calls `SessionManager::start`.
* **In-app start**: `start_session_from_ui` loads the model first, hides the
  window and (macOS) the whole application (`NSApp.hide`) so the previously
  active application regains focus, waits 450 ms and then starts the session
  against that application. Capturing TalkNib itself is rejected.
* **Tray + lifecycle**: tray icon with *Show TalkNib*, *Start / Stop Dictation*,
  *Quit TalkNib*; left click shows the window. Closing the main window is
  intercepted (`CloseRequested → prevent_close + hide`), so the background
  service (hotkey + sessions) keeps running; macOS `RunEvent::Reopen` shows the
  window again.
* **Desktop UI** uses a dark sidebar and Dashboard, History, Dictionary,
  Models, Shortcuts, Settings and About. The separate widget consumes a small
  session snapshot. History is capped at 20 results in memory and requires
  opt-in each run. Final typing applies dictionary entries once before insertion.
  Live typing retains its existing incremental commit behavior.

## 12. Security and privacy boundaries

* Only HTTPS downloads; URLs pinned to a manifest revision; SHA-256 verified
  before unpacking; no remote code execution; no executable payloads.
* Model manifest is embedded and versioned; update mechanism for the manifest
  itself is a Milestone 4 concern (signed/verified manifest updates).
* Logs never include transcript text or raw audio.
* History is limited to the running main webview. See [privacy](privacy.md) for retention.
