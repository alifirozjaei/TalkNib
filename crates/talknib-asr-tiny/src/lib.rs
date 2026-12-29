//! TinyASR adapter for TalkNib.
//!
//! This crate is the only place that knows about `tinyasr`. It implements
//! [`talknib_asr::AsrEngine`] on top of the published `tinyasr` crate
//! (`=0.1.0`, API version 9) and keeps every model-specific detail inside this
//! adapter.
//!
//! # Threading model
//!
//! * A **worker thread** owns the loaded model and the session table. Model
//!   loading and unloading run on it; commands are serialized there.
//! * Every recording gets its **own session thread**. `tinyasr::Session` and
//!   `tinyasr::Transcription` borrow the loaded model, so the session thread is
//!   where the model (`Arc<Models>`) and the recognizer live together. A slow
//!   or panicking session can never take the worker or another session down.
//!
//! # Modes
//!
//! * [`RecognitionMode::Live`]: `tinyasr::Session` streams `Partial`, `Commit`,
//!   `Language` and `Eou` events while audio is pushed. The words of the final
//!   `Finished` event are the committed words, or the paragraph-formatted
//!   replacement when `tinyasr` emitted `Replace` at finish.
//! * [`RecognitionMode::Final`]: the session thread buffers the 16 kHz audio and
//!   runs `tinyasr::Transcription` (full-context second pass, beam search) when
//!   the session is finished. Decoded pieces are emitted as `Commit` events
//!   followed by `Finished`.

use std::collections::HashMap;
use std::fs;
use std::panic::AssertUnwindSafe;
use std::path::Path;
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use crossbeam_channel::{Receiver, Sender, unbounded};
use talknib_asr::{
    AsrEngine, AsrError, AsrEvent, EngineInfo, LoadedModelInfo, ModelLoadRequest, RecognitionMode,
    SessionId, SessionParams, Word,
};
use tinyasr::{
    Event as TinyEvent, Files, Models, Options, Session, Transcription, Word as TinyWord,
};

/// File name of the installed recognizer inside a model directory.
pub const MODEL_FILE: &str = "model.tzf";
/// File name of the Silero VAD model inside the shared resources directory.
pub const VAD_FILE: &str = "silero_vad.onnx";
/// File name of the optional paragraph formatter inside the shared resources directory.
pub const PARAGRAPH_FILE: &str = "tinypar.tpar";

/// Upper bound for the automatic thread count.
const MAX_AUTO_THREADS: u32 = 4;

/// Handler returned by [`TinyAsrEngine::new`] so callers can build the engine
/// around their own event receiver.
pub struct TinyAsrEngine {
    cmd_tx: Sender<WorkerCmd>,
    worker: Option<JoinHandle<()>>,
}

impl TinyAsrEngine {
    /// Create the engine and spawn its worker thread. Events are delivered on
    /// `event_tx` in the order the engine produced them.
    pub fn new(event_tx: Sender<AsrEvent>) -> Result<Self, AsrError> {
        let (cmd_tx, cmd_rx) = unbounded();
        let worker_tx = cmd_tx.clone();
        let worker = thread::Builder::new()
            .name("talknib-asr-worker".to_string())
            .spawn(move || worker_main(cmd_rx, worker_tx, event_tx))
            .map_err(|e| AsrError::Engine(format!("cannot spawn ASR worker thread: {e}")))?;
        Ok(Self {
            cmd_tx,
            worker: Some(worker),
        })
    }

    fn call<T>(
        &self,
        make: impl FnOnce(Sender<Result<T, AsrError>>) -> WorkerCmd,
    ) -> Result<T, AsrError> {
        let (reply_tx, reply_rx) = unbounded();
        self.cmd_tx
            .send(make(reply_tx))
            .map_err(|_| AsrError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| AsrError::WorkerStopped)?
    }

    /// Send a command whose reply is a plain value rather than a `Result`.
    fn query<T>(&self, make: impl FnOnce(Sender<T>) -> WorkerCmd) -> Result<T, AsrError> {
        let (reply_tx, reply_rx) = unbounded();
        self.cmd_tx
            .send(make(reply_tx))
            .map_err(|_| AsrError::WorkerStopped)?;
        reply_rx.recv().map_err(|_| AsrError::WorkerStopped)
    }
}

impl Drop for TinyAsrEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(WorkerCmd::Shutdown);
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

impl AsrEngine for TinyAsrEngine {
    fn engine_info(&self) -> EngineInfo {
        EngineInfo {
            name: "tinyasr".to_string(),
            version: env!("CARGO_PKG_VERSION").to_string(),
            api_version: tinyasr::version(),
            sample_rate: tinyasr::SAMPLE_RATE,
            streaming: true,
            final_pass: true,
            automatic_language_selection: true,
        }
    }

    fn available_languages(&self) -> Vec<String> {
        self.query(WorkerCmd::AvailableLanguages)
            .unwrap_or_default()
    }

    fn loaded_model(&self) -> Option<LoadedModelInfo> {
        self.query(WorkerCmd::LoadedModel).unwrap_or(None)
    }

    fn load_model(&self, request: &ModelLoadRequest) -> Result<LoadedModelInfo, AsrError> {
        self.call(|reply| WorkerCmd::Load {
            request: request.clone(),
            reply,
        })
    }

    fn unload_model(&self) -> Result<(), AsrError> {
        self.call(WorkerCmd::Unload)
    }

    fn start_session(&self, params: SessionParams) -> Result<(), AsrError> {
        self.call(|reply| WorkerCmd::StartSession { params, reply })
    }

    fn push_audio(&self, session_id: SessionId, samples: &[f32]) -> Result<(), AsrError> {
        self.call(|reply| WorkerCmd::Push {
            session_id,
            samples: samples.to_vec(),
            reply,
        })
    }

    fn finish_session(&self, session_id: SessionId) -> Result<(), AsrError> {
        self.call(|reply| WorkerCmd::FinishSession { session_id, reply })
    }

    fn cancel_session(&self, session_id: SessionId) -> Result<(), AsrError> {
        self.call(|reply| WorkerCmd::CancelSession { session_id, reply })
    }
}

// ---------------------------------------------------------------------------
// Worker thread
// ---------------------------------------------------------------------------

enum WorkerCmd {
    AvailableLanguages(Sender<Vec<String>>),
    LoadedModel(Sender<Option<LoadedModelInfo>>),
    Load {
        request: ModelLoadRequest,
        reply: Sender<Result<LoadedModelInfo, AsrError>>,
    },
    Unload(Sender<Result<(), AsrError>>),
    StartSession {
        params: SessionParams,
        reply: Sender<Result<(), AsrError>>,
    },
    Push {
        session_id: SessionId,
        samples: Vec<f32>,
        reply: Sender<Result<(), AsrError>>,
    },
    FinishSession {
        session_id: SessionId,
        reply: Sender<Result<(), AsrError>>,
    },
    CancelSession {
        session_id: SessionId,
        reply: Sender<Result<(), AsrError>>,
    },
    /// Sent by a session thread right before it exits.
    SessionEnded {
        session_id: SessionId,
    },
    Shutdown,
}

struct LoadedModel {
    info: LoadedModelInfo,
    models: Arc<Models>,
    paragraphing: bool,
}

struct SessionEntry {
    cmd_tx: Sender<SessionCmd>,
    handle: Option<JoinHandle<()>>,
}

struct Worker {
    worker_tx: Sender<WorkerCmd>,
    event_tx: Sender<AsrEvent>,
    loaded: Option<LoadedModel>,
    sessions: HashMap<SessionId, SessionEntry>,
}

fn worker_main(
    cmd_rx: Receiver<WorkerCmd>,
    worker_tx: Sender<WorkerCmd>,
    event_tx: Sender<AsrEvent>,
) {
    let mut worker = Worker {
        worker_tx,
        event_tx,
        loaded: None,
        sessions: HashMap::new(),
    };
    while let Ok(cmd) = cmd_rx.recv() {
        match cmd {
            WorkerCmd::AvailableLanguages(reply) => {
                let langs = worker
                    .loaded
                    .as_ref()
                    .map(|l| l.info.languages.clone())
                    .unwrap_or_default();
                let _ = reply.send(langs);
            }
            WorkerCmd::LoadedModel(reply) => {
                let _ = reply.send(worker.loaded.as_ref().map(|l| l.info.clone()));
            }
            WorkerCmd::Load { request, reply } => {
                let _ = reply.send(worker.load(request));
            }
            WorkerCmd::Unload(reply) => {
                let _ = reply.send(worker.unload());
            }
            WorkerCmd::StartSession { params, reply } => {
                let _ = reply.send(worker.start_session(params));
            }
            WorkerCmd::Push {
                session_id,
                samples,
                reply,
            } => {
                let result = match worker.sessions.get(&session_id) {
                    Some(entry) => entry
                        .cmd_tx
                        .send(SessionCmd::Push(samples))
                        .map_err(|_| AsrError::SessionNotFound(session_id)),
                    None => Err(AsrError::SessionNotFound(session_id)),
                };
                let _ = reply.send(result);
            }
            WorkerCmd::FinishSession { session_id, reply } => {
                let result = match worker.sessions.get(&session_id) {
                    Some(entry) => entry
                        .cmd_tx
                        .send(SessionCmd::Finish)
                        .map_err(|_| AsrError::SessionNotFound(session_id)),
                    None => Err(AsrError::SessionNotFound(session_id)),
                };
                let _ = reply.send(result);
            }
            WorkerCmd::CancelSession { session_id, reply } => {
                let result = match worker.sessions.get(&session_id) {
                    Some(entry) => entry
                        .cmd_tx
                        .send(SessionCmd::Cancel)
                        .map_err(|_| AsrError::SessionNotFound(session_id)),
                    None => Err(AsrError::SessionNotFound(session_id)),
                };
                let _ = reply.send(result);
            }
            WorkerCmd::SessionEnded { session_id } => {
                if let Some(mut entry) = worker.sessions.remove(&session_id)
                    && let Some(handle) = entry.handle.take()
                {
                    let _ = handle.join();
                }
            }
            WorkerCmd::Shutdown => break,
        }
    }
    // Dropping the engine cancels whatever is still running so no session
    // thread outlives it.
    for (_, mut entry) in worker.sessions.drain() {
        let _ = entry.cmd_tx.send(SessionCmd::Cancel);
        if let Some(handle) = entry.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Worker {
    fn load(&mut self, request: ModelLoadRequest) -> Result<LoadedModelInfo, AsrError> {
        if let Some(loaded) = &self.loaded
            && loaded.info.model_id == request.model_id
            && (!request.paragraphing || loaded.paragraphing)
        {
            // Already loaded: reuse it (model switching must be cheap when the
            // same model is requested again). Paragraphing is only reloaded when
            // it is requested and not active yet.
            return Ok(loaded.info.clone());
        }
        if !self.sessions.is_empty() {
            return Err(AsrError::Busy(self.sessions.len()));
        }
        // Unload the previous model before loading the next one: two models in
        // memory at once would double the footprint for no benefit.
        self.loaded = None;

        let (info, models, paragraphing) = load_model_files(&request)?;
        self.loaded = Some(LoadedModel {
            info: info.clone(),
            models: Arc::new(models),
            paragraphing,
        });
        Ok(info)
    }

    fn unload(&mut self) -> Result<(), AsrError> {
        if !self.sessions.is_empty() {
            return Err(AsrError::Busy(self.sessions.len()));
        }
        self.loaded = None;
        Ok(())
    }

    fn start_session(&mut self, params: SessionParams) -> Result<(), AsrError> {
        let loaded = self.loaded.as_ref().ok_or(AsrError::NoModelLoaded)?;
        if self.sessions.contains_key(&params.session_id) {
            return Err(AsrError::SessionExists(params.session_id));
        }
        let languages = resolve_languages(&loaded.info.languages, &params.languages)?;
        let start_language = match &params.start_language {
            Some(code) => Some(
                resolve_languages(&loaded.info.languages, std::slice::from_ref(code))?
                    .into_iter()
                    .next()
                    .unwrap_or_default(),
            ),
            None => None,
        };

        let (cmd_tx, cmd_rx) = unbounded();
        let ctx = SessionContext {
            params,
            languages,
            start_language,
            models: Arc::clone(&loaded.models),
            event_tx: self.event_tx.clone(),
            worker_tx: self.worker_tx.clone(),
            cmd_rx,
        };
        let session_id = ctx.params.session_id;
        let handle = thread::Builder::new()
            .name(format!("talknib-asr-session-{session_id}"))
            .spawn(move || {
                let worker_tx = ctx.worker_tx.clone();
                let event_tx = ctx.event_tx.clone();
                // A panic inside the engine must not take down the process or
                // leave the session table out of sync.
                let terminal = std::panic::catch_unwind(AssertUnwindSafe(move || run_session(ctx)))
                    .unwrap_or_else(|_| AsrEvent::Failed {
                        session_id,
                        error: AsrError::Engine("ASR session thread panicked".to_string()),
                    });
                // On Windows a caller can wake up and request a model change before
                // this thread runs again. Queue cleanup first so that request sees
                // an idle engine. Preserve the existing order on other platforms.
                #[cfg(not(windows))]
                let _ = event_tx.send(terminal);
                let _ = worker_tx.send(WorkerCmd::SessionEnded { session_id });
                #[cfg(windows)]
                let _ = event_tx.send(terminal);
            })
            .map_err(|e| AsrError::Engine(format!("cannot spawn session thread: {e}")))?;

        self.sessions.insert(
            session_id,
            SessionEntry {
                cmd_tx,
                handle: Some(handle),
            },
        );
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Model loading
// ---------------------------------------------------------------------------

fn read_required(path: &Path) -> Result<Vec<u8>, AsrError> {
    match fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(AsrError::MissingFile(path.display().to_string()))
        }
        Err(e) => Err(AsrError::ModelLoad(format!("{}: {e}", path.display()))),
    }
}

/// Read the model files from disk. Returns the model, its description and
/// whether the optional paragraph formatter was actually loaded.
fn load_model_files(
    request: &ModelLoadRequest,
) -> Result<(LoadedModelInfo, Models, bool), AsrError> {
    let asr_path = request.model_dir.join(MODEL_FILE);
    let vad_path = request.shared_dir.join(VAD_FILE);
    let asr = read_required(&asr_path)?;
    let vad = read_required(&vad_path)?;
    // `Models::load` parses both files; the raw bytes are dropped afterwards.
    let mut models = Models::load(Files {
        asr: &asr,
        vad: &vad,
    })
    .map_err(|e| AsrError::ModelLoad(format!("tinyasr rejected the model files: {e}")))?;
    drop(asr);
    drop(vad);

    let mut paragraphing = false;
    if request.paragraphing {
        let para_path = request.shared_dir.join(PARAGRAPH_FILE);
        match fs::read(&para_path) {
            Ok(bytes) if !bytes.is_empty() => {
                models
                    .set_para(Some(&bytes))
                    .map_err(|e| AsrError::ModelLoad(format!("tinypar: {e}")))?;
                paragraphing = true;
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // Paragraphing is optional: the model loads without it.
            }
            Err(e) => {
                return Err(AsrError::ModelLoad(format!("{}: {e}", para_path.display())));
            }
        }
    }

    let threads = match request.threads {
        Some(n) if n >= 1 => n.min(64),
        _ => default_threads(),
    };
    if threads > 1 {
        models.set_threads(threads as usize);
    }

    let languages = models.langs().into_iter().map(str::to_string).collect();
    let chunk_ms = models.chunk_ms();
    Ok((
        LoadedModelInfo {
            model_id: request.model_id.clone(),
            languages,
            chunk_ms,
            thread_count: threads,
        },
        models,
        paragraphing,
    ))
}

fn default_threads() -> u32 {
    thread::available_parallelism()
        .map(|n| (n.get() as u32).clamp(1, MAX_AUTO_THREADS))
        .unwrap_or(1)
}

// ---------------------------------------------------------------------------
// Language resolution
// ---------------------------------------------------------------------------

/// Normalize a language code for comparison: `sr_Latn` and `SR-latn` are equal.
fn normalize_code(code: &str) -> String {
    code.trim().replace('_', "-").to_ascii_lowercase()
}

/// Map requested language codes onto the model's canonical codes.
///
/// An empty request means "all languages of the model" and returns an empty
/// vector (tinyasr's convention). Unknown codes are rejected instead of being
/// silently dropped.
fn resolve_languages(supported: &[String], requested: &[String]) -> Result<Vec<String>, AsrError> {
    if requested.is_empty() {
        return Ok(Vec::new());
    }
    let mut resolved = Vec::new();
    let mut unknown = Vec::new();
    for code in requested {
        let wanted = normalize_code(code);
        match supported
            .iter()
            .find(|candidate| normalize_code(candidate) == wanted)
        {
            Some(canonical) => {
                if !resolved.contains(canonical) {
                    resolved.push(canonical.clone());
                }
            }
            None => unknown.push(code.clone()),
        }
    }
    if !unknown.is_empty() {
        return Err(AsrError::UnsupportedLanguage {
            requested: unknown,
            supported: supported.to_vec(),
        });
    }
    Ok(resolved)
}

// ---------------------------------------------------------------------------
// Session threads
// ---------------------------------------------------------------------------

enum SessionCmd {
    Push(Vec<f32>),
    Finish,
    Cancel,
}

struct SessionContext {
    params: SessionParams,
    languages: Vec<String>,
    start_language: Option<String>,
    models: Arc<Models>,
    event_tx: Sender<AsrEvent>,
    worker_tx: Sender<WorkerCmd>,
    cmd_rx: Receiver<SessionCmd>,
}

/// Runs on the session thread. The caller sends `WorkerCmd::SessionEnded` once
/// this function returns (or unwinds).
fn run_session(ctx: SessionContext) -> AsrEvent {
    match ctx.params.mode {
        RecognitionMode::Live => run_live(ctx),
        RecognitionMode::Final => run_final(ctx),
    }
}

fn to_word(word: TinyWord) -> Word {
    Word {
        text: word.text,
        start: word.start,
        end: word.end,
        join: word.join,
    }
}

fn to_words(words: Vec<TinyWord>) -> Vec<Word> {
    words.into_iter().map(to_word).collect()
}

fn run_live(ctx: SessionContext) -> AsrEvent {
    let session_id = ctx.params.session_id;
    let model_refs: Vec<&str> = ctx.languages.iter().map(String::as_str).collect();
    let options = Options {
        beam: ctx
            .params
            .beam
            .map(usize::from)
            .unwrap_or(tinyasr::DEFAULT_BEAM)
            .max(1),
        start_lang: ctx.start_language.clone().unwrap_or_default(),
        ..Options::default()
    };
    let mut session = Session::new(&ctx.models, &model_refs, options);

    let mut committed: Vec<Word> = Vec::new();
    let mut replaced: Option<Vec<Word>> = None;
    let mut language: Option<String> = None;

    let handle = |event: TinyEvent,
                  committed: &mut Vec<Word>,
                  replaced: &mut Option<Vec<Word>>,
                  language: &mut Option<String>,
                  event_tx: &Sender<AsrEvent>| match event {
        TinyEvent::Commit(words) => {
            if words.is_empty() {
                return;
            }
            let words = to_words(words);
            committed.extend(words.iter().cloned());
            let _ = event_tx.send(AsrEvent::Commit { session_id, words });
        }
        TinyEvent::Replace(words) => {
            let words = to_words(words);
            *replaced = Some(words.clone());
            let _ = event_tx.send(AsrEvent::Replace { session_id, words });
        }
        TinyEvent::Partial { open, tail } => {
            let _ = event_tx.send(AsrEvent::Partial {
                session_id,
                open: to_words(open),
                tail: to_words(tail),
            });
        }
        TinyEvent::Language(code) => {
            *language = Some(code.clone());
            let _ = event_tx.send(AsrEvent::Language {
                session_id,
                language: code,
            });
        }
        TinyEvent::Eou { at, p } => {
            let _ = event_tx.send(AsrEvent::Eou { session_id, at, p });
        }
    };

    loop {
        match ctx.cmd_rx.recv() {
            Ok(SessionCmd::Push(samples)) => {
                for event in session.push(&samples) {
                    handle(
                        event,
                        &mut committed,
                        &mut replaced,
                        &mut language,
                        &ctx.event_tx,
                    );
                }
            }
            Ok(SessionCmd::Finish) => {
                if language.is_none() {
                    language = Some(session.lang().to_string());
                }
                for event in session.finish() {
                    handle(
                        event,
                        &mut committed,
                        &mut replaced,
                        &mut language,
                        &ctx.event_tx,
                    );
                }
                let words = replaced.unwrap_or(committed);
                return AsrEvent::Finished {
                    session_id,
                    words,
                    language,
                };
            }
            Ok(SessionCmd::Cancel) | Err(_) => {
                return AsrEvent::Cancelled { session_id };
            }
        }
    }
}

fn run_final(ctx: SessionContext) -> AsrEvent {
    let session_id = ctx.params.session_id;
    let mut audio: Vec<f32> = Vec::new();
    loop {
        match ctx.cmd_rx.recv() {
            Ok(SessionCmd::Push(samples)) => audio.extend_from_slice(&samples),
            Ok(SessionCmd::Finish) => {
                let model_refs: Vec<&str> = ctx.languages.iter().map(String::as_str).collect();
                let beam = ctx
                    .params
                    .beam
                    .map(usize::from)
                    .unwrap_or(tinyasr::DEFAULT_BEAM)
                    .max(1);
                let mut transcription = Transcription::new(&ctx.models, &audio, &model_refs, beam);
                let mut all: Vec<Word> = Vec::new();
                let mut language: Option<String> = None;
                while let Some(piece) = transcription.next() {
                    if piece.is_empty() {
                        continue;
                    }
                    language = Some(transcription.lang().to_string());
                    let words = to_words(piece);
                    all.extend(words.iter().cloned());
                    let _ = ctx.event_tx.send(AsrEvent::Commit { session_id, words });
                }
                return AsrEvent::Finished {
                    session_id,
                    words: all,
                    language,
                };
            }
            Ok(SessionCmd::Cancel) | Err(_) => {
                return AsrEvent::Cancelled { session_id };
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn supported() -> Vec<String> {
        ["en", "fa", "sr_latn", "uz-Cyrl"]
            .into_iter()
            .map(String::from)
            .collect()
    }

    #[test]
    fn empty_request_means_all_languages() {
        assert_eq!(
            resolve_languages(&supported(), &[]).unwrap(),
            Vec::<String>::new()
        );
    }

    #[test]
    fn codes_are_matched_case_and_separator_insensitively_and_canonicalised() {
        let req = vec!["FA".to_string(), "sr-Latn".to_string()];
        assert_eq!(
            resolve_languages(&supported(), &req).unwrap(),
            vec!["fa".to_string(), "sr_latn".to_string()]
        );
    }

    #[test]
    fn duplicates_are_collapsed() {
        let req = vec!["en".to_string(), "EN".to_string()];
        assert_eq!(
            resolve_languages(&supported(), &req).unwrap(),
            vec!["en".to_string()]
        );
    }

    #[test]
    fn unknown_codes_are_rejected_with_the_supported_list() {
        let req = vec!["en".to_string(), "de".to_string()];
        let err = resolve_languages(&supported(), &req).unwrap_err();
        match err {
            AsrError::UnsupportedLanguage {
                requested,
                supported,
            } => {
                assert_eq!(requested, vec!["de".to_string()]);
                assert!(supported.contains(&"en".to_string()));
            }
            other => panic!("unexpected error: {other:?}"),
        }
    }

    #[test]
    fn normalization_only_affects_comparison() {
        assert_eq!(normalize_code(" SR_Latn "), "sr-latn");
    }

    #[test]
    fn missing_model_files_are_reported_as_missing() {
        let dir =
            std::env::temp_dir().join(format!("talknib-asr-tiny-missing-{}", std::process::id()));
        let request = ModelLoadRequest {
            model_id: "test".into(),
            model_dir: dir.join("model"),
            shared_dir: dir.join("shared"),
            threads: None,
            paragraphing: false,
        };
        match load_model_files(&request) {
            Err(AsrError::MissingFile(path)) => assert!(path.ends_with("model.tzf")),
            Err(other) => panic!("expected MissingFile, got {other:?}"),
            Ok(_) => panic!("expected MissingFile, got a loaded model"),
        }
    }
}
