//! VoxType Milestone 0 prototype CLI.
//!
//! Proves the complete path without any UI:
//!
//! ```text
//! microphone (or WAV) -> voxtype-audio -> voxtype-asr-tiny (tinyasr) -> text -> voxtype-injection -> other app
//! ```
//!
//! It is a development tool, not the product: the desktop app (Tauri) replaces
//! it from Milestone 1 on. Every command works inside an isolated data
//! directory (`--data-dir` or `VOXTYPE_DATA_DIR`), so trying the prototype never
//! touches real user data.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use clap::{ArgAction, Parser, Subcommand, ValueEnum};
use crossbeam_channel::{Receiver, RecvTimeoutError, unbounded};

use voxtype_asr::{
    AsrEngine, AsrEvent, ModelLoadRequest, RecognitionMode, SessionId, SessionParams, words_to_text,
};
use voxtype_asr_tiny::TinyAsrEngine;
use voxtype_audio::{AudioCapture, AudioEvent, CaptureOptions};
use voxtype_core::{AppPaths, resolve_data_root};
use voxtype_injection::{InjectionMethod, InsertOptions, platform_injector};
use voxtype_model_manager::{
    ControlAction, InstallOutcome, InstallProgress, ModelCatalog, ModelManager, ModelState,
};

#[derive(Parser, Debug)]
#[command(
    name = "voxtype-proto",
    version,
    about = "VoxType end-to-end prototype"
)]
struct Cli {
    /// Data directory (default: $VOXTYPE_DATA_DIR or the platform data directory)
    #[arg(long, global = true)]
    data_dir: Option<PathBuf>,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// List the model catalog with installation state
    Models,
    /// List audio input devices
    Devices,
    /// Download, verify and install a model plus its required shared resources
    Install {
        model_id: String,
        /// Also install the optional paragraph formatter (tinypar)
        #[arg(long)]
        paragraphing: bool,
    },
    /// Re-verify the hashes of an installed model
    Verify { model_id: String },
    /// Show storage usage below the models directory
    Storage,
    /// Transcribe a WAV file with tinyasr (final second pass or live streaming)
    Transcribe {
        wav: PathBuf,
        #[arg(long)]
        model_id: String,
        /// Language code(s) to recognize in; repeat for several. Omit for all model languages.
        #[arg(long)]
        lang: Vec<String>,
        #[arg(long, value_enum, default_value_t = ModeArg::Final)]
        mode: ModeArg,
        #[arg(long)]
        paragraphing: bool,
        #[arg(long, default_value_t = 4)]
        beam: u8,
    },
    /// Inject text into the application that is frontmost after the delay
    Inject {
        #[arg(long)]
        text: Option<String>,
        #[arg(long)]
        stdin: bool,
        #[arg(long, value_enum, default_value_t = MethodArg::Auto)]
        method: MethodArg,
        #[arg(long, default_value_t = 2)]
        delay_secs: u64,
        #[arg(long, default_value_t = true, action = ArgAction::Set)]
        restore_clipboard: bool,
        #[arg(long, default_value_t = 150)]
        settle_ms: u64,
        /// Refuse to inject unless the captured target application name equals this value
        #[arg(long)]
        expect_app: Option<String>,
    },
    /// Full path: wait for the target app, record (mic or WAV), transcribe, inject
    Listen {
        #[arg(long)]
        model_id: String,
        #[arg(long)]
        lang: Vec<String>,
        #[arg(long, value_enum, default_value_t = ModeArg::Final)]
        mode: ModeArg,
        /// Audio source: `mic` or `wav:<path>`
        #[arg(long, default_value = "mic")]
        source: String,
        /// Microphone: seconds to record after the delay (default 6)
        #[arg(long)]
        seconds: Option<f32>,
        /// Microphone: input device id from `voxtype-proto devices` (default: system default)
        #[arg(long)]
        device: Option<String>,
        /// Seconds to wait before capturing the target application
        #[arg(long, default_value_t = 3)]
        delay_secs: u64,
        #[arg(long, value_enum, default_value_t = MethodArg::Auto)]
        inject: MethodArg,
        /// Skip text injection (transcribe only)
        #[arg(long)]
        no_inject: bool,
        #[arg(long)]
        paragraphing: bool,
        /// Save the 16 kHz audio (microphone capture or resampled WAV) to a WAV file
        #[arg(long)]
        save_wav: Option<PathBuf>,
    },
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum ModeArg {
    Final,
    Live,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
enum MethodArg {
    Auto,
    Native,
    Clipboard,
}

impl From<ModeArg> for RecognitionMode {
    fn from(m: ModeArg) -> Self {
        match m {
            ModeArg::Final => RecognitionMode::Final,
            ModeArg::Live => RecognitionMode::Live,
        }
    }
}

impl From<MethodArg> for InjectionMethod {
    fn from(m: MethodArg) -> Self {
        match m {
            MethodArg::Auto => InjectionMethod::Auto,
            MethodArg::Native => InjectionMethod::Native,
            MethodArg::Clipboard => InjectionMethod::Clipboard,
        }
    }
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    match run(cli) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

struct Context {
    paths: AppPaths,
    manager: ModelManager,
}

fn context(data_dir: Option<&Path>) -> Result<Context, String> {
    let root = resolve_data_root(data_dir).ok_or("cannot determine the data directory")?;
    let paths = AppPaths::from_root(&root);
    paths.ensure_layout().map_err(|e| e.to_string())?;
    let catalog = Arc::new(ModelCatalog::embedded().map_err(|e| e.to_string())?);
    let manager = ModelManager::new(catalog, paths.models_dir());
    Ok(Context { paths, manager })
}

fn run(cli: Cli) -> Result<(), String> {
    let ctx = context(cli.data_dir.as_deref())?;
    match cli.command {
        Command::Models => cmd_models(&ctx),
        Command::Devices => cmd_devices(),
        Command::Install {
            model_id,
            paragraphing,
        } => cmd_install(&ctx, &model_id, paragraphing),
        Command::Verify { model_id } => cmd_verify(&ctx, &model_id),
        Command::Storage => cmd_storage(&ctx),
        Command::Transcribe {
            wav,
            model_id,
            lang,
            mode,
            paragraphing,
            beam,
        } => cmd_transcribe(&ctx, &wav, &model_id, lang, mode.into(), paragraphing, beam),
        Command::Inject {
            text,
            stdin,
            method,
            delay_secs,
            restore_clipboard,
            settle_ms,
            expect_app,
        } => cmd_inject(
            text,
            stdin,
            method.into(),
            delay_secs,
            restore_clipboard,
            settle_ms,
            expect_app.as_deref(),
        ),
        Command::Listen {
            model_id,
            lang,
            mode,
            source,
            seconds,
            device,
            delay_secs,
            inject,
            no_inject,
            paragraphing,
            save_wav,
        } => cmd_listen(
            &ctx,
            ListenArgs {
                model_id,
                lang,
                mode: mode.into(),
                source,
                seconds,
                device,
                delay_secs,
                inject: inject.into(),
                no_inject,
                paragraphing,
                save_wav,
            },
        ),
    }
}

// ---------------------------------------------------------------------------
// Simple commands
// ---------------------------------------------------------------------------

fn describe_state(state: &ModelState) -> String {
    match state {
        ModelState::NotInstalled => "not installed".into(),
        ModelState::Downloading { downloaded, total } => {
            format!(
                "downloading {:.0}%",
                *downloaded as f64 * 100.0 / *total as f64
            )
        }
        ModelState::Paused { downloaded, total } => {
            format!("paused ({downloaded}/{total})")
        }
        ModelState::Verifying => "verifying".into(),
        ModelState::Installing => "installing".into(),
        ModelState::Installed => "installed".into(),
        ModelState::Loading => "loading".into(),
        ModelState::Loaded => "loaded".into(),
        ModelState::Failed { message } => format!("failed: {message}"),
        ModelState::UpdateAvailable { installed_version } => {
            format!("update available (installed {installed_version})")
        }
    }
}

fn cmd_models(ctx: &Context) -> Result<(), String> {
    println!("Data directory: {}", ctx.paths.root().display());
    println!(
        "Manifest: {} (schema {})",
        ctx.manager.catalog().manifest().manifest_version,
        ctx.manager.catalog().manifest().schema_version
    );
    println!();
    for model in ctx.manager.catalog().models() {
        let state = ctx.manager.state(&model.id).map_err(|e| e.to_string())?;
        println!(
            "{:<34} {:<42} {:>6.1} MiB  {}",
            model.id,
            model.display_name,
            model.download_size as f64 / (1024.0 * 1024.0),
            describe_state(&state)
        );
    }
    Ok(())
}

fn cmd_devices() -> Result<(), String> {
    let devices = voxtype_audio::input_devices().map_err(|e| e.to_string())?;
    if devices.is_empty() {
        println!("no input devices reported");
        return Ok(());
    }
    for device in devices {
        println!(
            "{} {} [{} Hz, {} ch]\n    id: {}",
            if device.is_default { "*" } else { " " },
            device.name,
            device.default_sample_rate,
            device.default_channels,
            device.id
        );
    }
    Ok(())
}

fn cmd_install(ctx: &Context, model_id: &str, paragraphing: bool) -> Result<(), String> {
    let mut last_line = String::new();
    let mut result = ctx
        .manager
        .install_model(model_id, &mut |progress| {
            // Print one line per change of phase or every 5% of progress.
            match &progress {
                InstallProgress::Downloading {
                    id,
                    downloaded,
                    total,
                } => {
                    let pct = (*downloaded as f64 * 100.0 / *total as f64) as u32;
                    let line = format!(
                        "downloading {id}: {pct}% ({:.1}/{:.1} MiB)",
                        *downloaded as f64 / 1048576.0,
                        *total as f64 / 1048576.0
                    );
                    if pct / 5 != last_line_pct(&last_line) || last_line.is_empty() {
                        println!("{line}");
                        last_line = format!("pct:{pct}");
                    }
                }
                other => {
                    println!("{:?}", other);
                    last_line.clear();
                }
            }
            ControlAction::Continue
        })
        .map_err(|e| e.to_string())?;

    if paragraphing {
        match ctx.manager.shared_is_installed("tinypar") {
            true => println!("shared resource tinypar already installed"),
            false => {
                let mut outcome = ctx
                    .manager
                    .install_shared("tinypar", &mut |p| {
                        if let InstallProgress::Installed { id } = &p {
                            println!("installed shared resource {id}");
                        }
                        ControlAction::Continue
                    })
                    .map_err(|e| e.to_string())?;
                if let InstallOutcome::Paused { downloaded, total } = &outcome {
                    println!("tinypar download paused at {downloaded}/{total}");
                    outcome = InstallOutcome::Paused {
                        downloaded: *downloaded,
                        total: *total,
                    };
                    let _ = outcome;
                }
            }
        }
    }
    if let InstallOutcome::Paused { downloaded, total } = result {
        println!("paused at {downloaded}/{total} bytes; run install again to resume");
        return Ok(());
    }
    result = InstallOutcome::Installed;
    let _ = result;
    let model = ctx
        .manager
        .catalog()
        .model(model_id)
        .ok_or("unknown model")?;
    println!(
        "installed {} at {} ({:.1} MiB)",
        model.id,
        ctx.manager
            .model_file(model_id)
            .unwrap_or_default()
            .display(),
        model.installed_size as f64 / 1048576.0
    );
    let verify = ctx
        .manager
        .verify_model(model_id)
        .map_err(|e| e.to_string())?;
    println!(
        "integrity: {} (installed sha256 {})",
        if verify.ok { "ok" } else { "FAILED" },
        verify.actual_installed_sha256
    );
    Ok(())
}

fn last_line_pct(line: &str) -> u32 {
    line.strip_prefix("pct:")
        .and_then(|v| v.parse::<u32>().ok())
        .map(|p| p / 5)
        .unwrap_or(u32::MAX)
}

fn cmd_verify(ctx: &Context, model_id: &str) -> Result<(), String> {
    let report = ctx
        .manager
        .verify_model(model_id)
        .map_err(|e| e.to_string())?;
    println!("ok: {}", report.ok);
    println!(
        "expected size: {}, actual size: {}",
        report.expected_size, report.actual_size
    );
    println!("expected sha256: {}", report.expected_installed_sha256);
    println!("actual   sha256: {}", report.actual_installed_sha256);
    if report.ok {
        Ok(())
    } else {
        Err("installed model failed verification".into())
    }
}

fn cmd_storage(ctx: &Context) -> Result<(), String> {
    let usage = ctx.manager.storage_usage();
    let mib = |b: u64| b as f64 / 1048576.0;
    println!("models:    {:>8.1} MiB", mib(usage.models_bytes));
    println!("shared:    {:>8.1} MiB", mib(usage.shared_bytes));
    println!(
        "downloads: {:>8.1} MiB",
        mib(usage.total_bytes() - usage.models_bytes - usage.shared_bytes)
    );
    println!("total:     {:>8.1} MiB", mib(usage.total_bytes()));
    Ok(())
}

// ---------------------------------------------------------------------------
// WAV helpers
// ---------------------------------------------------------------------------

fn read_wav_16k_mono(path: &Path) -> Result<Vec<f32>, String> {
    let mut reader =
        hound::WavReader::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let spec = reader.spec();
    let samples: Vec<f32> = match spec.sample_format {
        hound::SampleFormat::Float => reader
            .samples::<f32>()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|e| e.to_string())?,
        hound::SampleFormat::Int => {
            let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
            reader
                .samples::<i32>()
                .map(|s| s.map(|v| v as f32 / scale))
                .collect::<Result<Vec<_>, _>>()
                .map_err(|e| e.to_string())?
        }
    };
    let channels = spec.channels.max(1) as usize;
    let mono: Vec<f32> = if channels == 1 {
        samples
    } else {
        samples
            .chunks_exact(channels)
            .map(|frame| frame.iter().sum::<f32>() / channels as f32)
            .collect()
    };
    if spec.sample_rate == voxtype_audio::TARGET_SAMPLE_RATE {
        Ok(mono)
    } else {
        voxtype_audio::resample_mono(&mono, spec.sample_rate, voxtype_audio::TARGET_SAMPLE_RATE)
            .map_err(|e| e.to_string())
    }
}

fn write_wav_16k(path: &Path, samples: &[f32]) -> Result<(), String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: voxtype_audio::TARGET_SAMPLE_RATE,
        bits_per_sample: 32,
        sample_format: hound::SampleFormat::Float,
    };
    let mut writer = hound::WavWriter::create(path, spec).map_err(|e| e.to_string())?;
    for s in samples {
        writer.write_sample(*s).map_err(|e| e.to_string())?;
    }
    writer.finalize().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// ASR helpers
// ---------------------------------------------------------------------------

fn load_engine(
    ctx: &Context,
    model_id: &str,
    paragraphing: bool,
) -> Result<(TinyAsrEngine, Receiver<AsrEvent>), String> {
    let state = ctx.manager.state(model_id).map_err(|e| e.to_string())?;
    if !state.is_installed() {
        return Err(format!(
            "model {model_id} is not installed ({}); run `voxtype-proto install {model_id}` first",
            describe_state(&state)
        ));
    }
    let (event_tx, event_rx) = unbounded();
    let engine = TinyAsrEngine::new(event_tx).map_err(|e| e.to_string())?;
    let request = ModelLoadRequest {
        model_id: model_id.to_string(),
        model_dir: ctx.manager.model_dir(model_id),
        shared_dir: ctx.manager.shared_dir(),
        threads: None,
        paragraphing,
    };
    let info = engine.load_model(&request).map_err(|e| e.to_string())?;
    eprintln!(
        "loaded {model_id}: languages [{}], chunk {} ms, {} thread(s)",
        info.languages.join(", "),
        info.chunk_ms,
        info.thread_count
    );
    Ok((engine, event_rx))
}

fn session_params(
    session_id: SessionId,
    mode: RecognitionMode,
    lang: &[String],
    beam: u8,
) -> SessionParams {
    SessionParams {
        session_id,
        mode,
        languages: lang.to_vec(),
        beam: Some(beam),
        start_language: lang.first().cloned(),
    }
}

/// Print engine events for a session and return the final words when the session ends.
fn drain_until_terminal(
    events: &Receiver<AsrEvent>,
    session_id: SessionId,
    show_partials: bool,
) -> Result<(Vec<voxtype_asr::Word>, Option<String>), String> {
    let mut commits: Vec<voxtype_asr::Word> = Vec::new();
    let mut last_preview = String::new();
    loop {
        let event = events.recv().map_err(|_| "event channel closed")?;
        if event.session_id() != session_id {
            continue;
        }
        match event {
            AsrEvent::Partial { open, tail, .. } => {
                if show_partials {
                    let mut all = open.clone();
                    all.extend(tail.iter().cloned());
                    let preview = words_to_text(&all);
                    if preview != last_preview {
                        println!("  partial: {preview}");
                        last_preview = preview;
                    }
                }
            }
            AsrEvent::Commit { words, .. } => {
                println!("  commit:  {}", words_to_text(&words));
                commits.extend(words);
            }
            AsrEvent::Replace { words, .. } => {
                println!("  replace: {} words", words.len());
                commits = words;
            }
            AsrEvent::Language { language, .. } => {
                println!("  language: {language}");
            }
            AsrEvent::Eou { at, p, .. } => {
                println!("  eou: at {at:.2}s p={p:.2}");
            }
            AsrEvent::Finished {
                words, language, ..
            } => {
                return Ok((words, language));
            }
            AsrEvent::Cancelled { .. } => return Err("session was cancelled".into()),
            AsrEvent::Failed { error, .. } => return Err(format!("session failed: {error}")),
        }
    }
}

fn cmd_transcribe(
    ctx: &Context,
    wav: &Path,
    model_id: &str,
    lang: Vec<String>,
    mode: RecognitionMode,
    paragraphing: bool,
    beam: u8,
) -> Result<(), String> {
    let audio = read_wav_16k_mono(wav)?;
    let seconds = audio.len() as f32 / voxtype_audio::TARGET_SAMPLE_RATE as f32;
    println!(
        "input: {} ({:.2} s, 16 kHz mono, {} samples)",
        wav.display(),
        seconds,
        audio.len()
    );
    if audio.is_empty() {
        return Err("WAV file contains no audio".into());
    }
    let (engine, events) = load_engine(ctx, model_id, paragraphing)?;
    let session_id = 1;
    let started = Instant::now();
    engine
        .start_session(session_params(session_id, mode, &lang, beam))
        .map_err(|e| e.to_string())?;
    // Feed in 100 ms chunks; for live mode this also shows the streaming events.
    let chunk = 1600;
    for piece in audio.chunks(chunk) {
        engine
            .push_audio(session_id, piece)
            .map_err(|e| e.to_string())?;
    }
    engine
        .finish_session(session_id)
        .map_err(|e| e.to_string())?;
    let (words, language) = drain_until_terminal(&events, session_id, true)?;
    let elapsed = started.elapsed();
    println!("mode: {:?}", mode);
    println!(
        "FINAL [{}]: {}",
        language.unwrap_or_else(|| "unknown".into()),
        words_to_text(&words)
    );
    println!(
        "audio {:.2} s processed in {:.2} s ({:.1}x realtime wall clock incl. load-free decode)",
        seconds,
        elapsed.as_secs_f64(),
        seconds as f64 / elapsed.as_secs_f64().max(1e-6)
    );
    Ok(())
}

// ---------------------------------------------------------------------------
// Injection commands
// ---------------------------------------------------------------------------

fn cmd_inject(
    text: Option<String>,
    stdin: bool,
    method: InjectionMethod,
    delay_secs: u64,
    restore_clipboard: bool,
    settle_ms: u64,
    expect_app: Option<&str>,
) -> Result<(), String> {
    let text = if stdin {
        let mut buf = String::new();
        std::io::stdin()
            .read_to_string(&mut buf)
            .map_err(|e| e.to_string())?;
        buf
    } else {
        text.ok_or("provide --text or --stdin")?
    };
    if text.is_empty() {
        return Err("text is empty".into());
    }
    let injector = platform_injector();
    println!(
        "injector: {} | permissions: {:?} | capabilities: {:?}",
        injector.name(),
        injector.check_permissions(),
        injector.capabilities()
    );
    if delay_secs > 0 {
        println!("switch to the target text field; injecting in {delay_secs} s...");
        let _ = std::io::stdout().flush();
        thread::sleep(Duration::from_secs(delay_secs));
    }
    let target = injector.capture_target().map_err(|e| e.to_string())?;
    println!(
        "target: {} (pid {}), captured {} ms ago",
        target.app_name.clone().unwrap_or_else(|| "?".into()),
        target.pid,
        voxtype_injection::now_unix_ms().saturating_sub(target.captured_at_ms)
    );
    if let Some(expected) = expect_app {
        let actual = target.app_name.as_deref().unwrap_or("");
        if !actual.eq_ignore_ascii_case(expected) {
            return Err(format!(
                "frontmost application is '{actual}', expected '{expected}'; refusing to inject"
            ));
        }
    }
    let options = InsertOptions {
        method,
        restore_clipboard,
        paste_settle_ms: settle_ms,
        require_same_target: true,
    };
    let report = injector
        .insert_text(&target, &text, &options)
        .map_err(|e| e.to_string())?;
    println!("report: {report:?}");
    Ok(())
}

struct ListenArgs {
    model_id: String,
    lang: Vec<String>,
    mode: RecognitionMode,
    source: String,
    seconds: Option<f32>,
    device: Option<String>,
    delay_secs: u64,
    inject: InjectionMethod,
    no_inject: bool,
    paragraphing: bool,
    save_wav: Option<PathBuf>,
}

fn cmd_listen(ctx: &Context, args: ListenArgs) -> Result<(), String> {
    // Load the engine first so the countdown is not spent on model loading.
    let (engine, events) = load_engine(ctx, &args.model_id, args.paragraphing)?;
    let injector = platform_injector();
    if !args.no_inject {
        let perms = injector.check_permissions();
        println!(
            "injector: {} ({:?}); requested permissions -> {:?}",
            injector.name(),
            perms,
            if perms == voxtype_injection::PermissionState::Granted {
                perms
            } else {
                injector.request_permissions()
            }
        );
    }

    if args.delay_secs > 0 {
        println!(
            "switch to the target text field; recording starts in {} s...",
            args.delay_secs
        );
        let _ = std::io::stdout().flush();
        thread::sleep(Duration::from_secs(args.delay_secs));
    }

    // Capture the target before any audio is recorded.
    let target = if args.no_inject {
        None
    } else {
        let target = injector.capture_target().map_err(|e| e.to_string())?;
        println!(
            "target: {} (pid {})",
            target.app_name.clone().unwrap_or_else(|| "?".into()),
            target.pid
        );
        Some(target)
    };

    let session_id: SessionId = 1;
    engine
        .start_session(session_params(session_id, args.mode, &args.lang, 4))
        .map_err(|e| e.to_string())?;

    let recorded_audio: Vec<f32>;

    if let Some(wav_path) = args.source.strip_prefix("wav:") {
        // File input: deterministic end-to-end test path.
        let audio = read_wav_16k_mono(Path::new(wav_path))?;
        println!(
            "source: {} ({:.2} s @ 16 kHz)",
            wav_path,
            audio.len() as f32 / 16000.0
        );
        for piece in audio.chunks(1600) {
            engine
                .push_audio(session_id, piece)
                .map_err(|e| e.to_string())?;
        }
        recorded_audio = audio;
    } else if args.source == "mic" {
        let seconds = args.seconds.unwrap_or(6.0);
        let capture = AudioCapture::start(CaptureOptions {
            device_id: args.device.clone(),
            ..CaptureOptions::default()
        })
        .map_err(|e| e.to_string())?;
        let capture_events = capture.events();
        let deadline = Instant::now() + Duration::from_secs_f32(seconds);
        let mut collected: Vec<f32> = Vec::new();
        let mut disconnection: Option<String> = None;
        println!("recording microphone for {seconds:.1} s...");
        loop {
            let now = Instant::now();
            if now >= deadline {
                break;
            }
            let wait = (deadline - now).min(Duration::from_millis(100));
            match capture_events.recv_timeout(wait) {
                Ok(AudioEvent::Chunk(chunk)) => {
                    engine
                        .push_audio(session_id, &chunk)
                        .map_err(|e| e.to_string())?;
                    collected.extend_from_slice(&chunk);
                }
                Ok(AudioEvent::Disconnected(err)) => {
                    disconnection = Some(err.to_string());
                    break;
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }
        let stats = capture.stop().map_err(|e| e.to_string())?;
        // Drain whatever the pipeline flushed during shutdown.
        while let Ok(event) = capture_events.try_recv() {
            match event {
                AudioEvent::Chunk(chunk) => {
                    engine
                        .push_audio(session_id, &chunk)
                        .map_err(|e| e.to_string())?;
                    collected.extend_from_slice(&chunk);
                }
                AudioEvent::Disconnected(err) => disconnection = Some(err.to_string()),
            }
        }
        println!(
            "captured {} samples ({:.2} s) from {} Hz / {} ch; dropped chunks: {}",
            stats.samples_captured,
            stats.duration_ms as f64 / 1000.0,
            stats.input_rate,
            stats.input_channels,
            stats.dropped_chunks
        );
        if let Some(err) = disconnection {
            let _ = engine.cancel_session(session_id);
            return Err(format!("audio input failed: {err}"));
        }
        recorded_audio = collected;
    } else {
        let _ = engine.cancel_session(session_id);
        return Err(format!(
            "unknown source '{}' (use 'mic' or 'wav:<path>')",
            args.source
        ));
    }

    if let Some(path) = &args.save_wav {
        write_wav_16k(path, &recorded_audio)?;
        println!("saved audio to {}", path.display());
    }

    engine
        .finish_session(session_id)
        .map_err(|e| e.to_string())?;
    let (words, language) =
        drain_until_terminal(&events, session_id, args.mode == RecognitionMode::Live)?;
    let text = words_to_text(&words);
    println!(
        "FINAL [{}]: {text}",
        language.unwrap_or_else(|| "unknown".into())
    );

    if let Some(target) = target {
        if text.trim().is_empty() {
            println!("nothing to inject (empty transcript)");
            return Ok(());
        }
        let options = InsertOptions {
            method: args.inject,
            restore_clipboard: true,
            paste_settle_ms: 150,
            require_same_target: true,
        };
        match injector.insert_text(&target, &text, &options) {
            Ok(report) => {
                println!(
                    "injected via {:?}: {} chars; clipboard restored: {:?}; warnings: {:?}",
                    report.method_used,
                    report.inserted_chars,
                    report.clipboard_restored,
                    report.warnings
                );
            }
            Err(e) => {
                println!("injection failed: {e}");
                return Err(e.to_string());
            }
        }
    }
    Ok(())
}
