//! Engine-independent automatic speech recognition interface.
//!
//! The rest of VoxType never depends on a concrete engine. Engines implement
//! [`AsrEngine`] and report progress through [`AsrEvent`]s delivered on the
//! channel the caller hands to the engine when it is constructed.
//!
//! Audio handed to an engine is always 16 kHz mono `f32` in `[-1.0, 1.0]`
//! ([`TARGET_SAMPLE_RATE`]), which is the format tinyasr (and most streaming
//! ASR engines) expect. `voxtype-audio` is responsible for conversion.
//!
//! # Session model
//!
//! * Every recording has a caller-assigned [`SessionId`]. Events of a finished,
//!   cancelled or failed session are never emitted after its terminal event,
//!   and events of old sessions never carry a new session's id.
//! * [`RecognitionMode::Live`] streams [`AsrEvent::Partial`] and
//!   [`AsrEvent::Commit`] events while audio is pushed.
//! * [`RecognitionMode::Final`] buffers the session audio and delivers the
//!   result through [`AsrEvent::Commit`] pieces followed by [`AsrEvent::Finished`]
//!   once the audio is finished.
//! * Every started session ends with exactly one terminal event:
//!   [`AsrEvent::Finished`], [`AsrEvent::Cancelled`] or [`AsrEvent::Failed`].

use std::path::PathBuf;

/// Sample rate of all audio exchanged with ASR engines (mono, `f32`).
pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// Identifier of a recognition session, assigned by the session manager.
pub type SessionId = u64;

/// A recognized word with its time span in seconds from the start of the audio.
///
/// `join` is `true` when the word is written without a space before it
/// (Khmer syllables, Chinese characters, punctuation pieces produced by some
/// engines).
#[derive(Debug, Clone, PartialEq)]
pub struct Word {
    pub text: String,
    pub start: f32,
    pub end: f32,
    pub join: bool,
}

impl Word {
    pub fn new(text: impl Into<String>, start: f32, end: f32) -> Self {
        Self {
            text: text.into(),
            start,
            end,
            join: false,
        }
    }
}

/// Join recognized words into text using the engines' spacing rule: a space is
/// inserted before every word unless the word is marked `join`.
pub fn words_to_text(words: &[Word]) -> String {
    let mut out = String::new();
    for word in words {
        if !word.join && !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&word.text);
    }
    out
}

/// Static description of an engine adapter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineInfo {
    pub name: String,
    pub version: String,
    pub api_version: u32,
    pub sample_rate: u32,
    /// The engine can emit partial/commit events while audio is pushed.
    pub streaming: bool,
    /// The engine can run a full-context pass over a finished recording.
    pub final_pass: bool,
    /// The engine can pick the language among several candidates by itself.
    pub automatic_language_selection: bool,
}

/// When transcription output is produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RecognitionMode {
    /// Insert text only after the recording has ended (full-context second pass).
    #[default]
    Final,
    /// Commit stable segments while the user is still speaking (streaming pass).
    Live,
}

/// Everything an engine needs to load a model.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModelLoadRequest {
    pub model_id: String,
    /// Directory of the installed model (for tinyasr: contains `model.tzf`).
    pub model_dir: PathBuf,
    /// Directory holding shared engine resources (for tinyasr: `silero_vad.onnx`,
    /// optionally `tinypar.tpar`).
    pub shared_dir: PathBuf,
    /// Number of threads the engine may use; `None` lets the adapter choose.
    pub threads: Option<u32>,
    /// Load the optional paragraph formatter when its file is present.
    pub paragraphing: bool,
}

/// Description of the model that is currently loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedModelInfo {
    pub model_id: String,
    /// Canonical language codes the loaded model can recognize.
    pub languages: Vec<String>,
    /// Streaming chunk size of the recognizer in milliseconds.
    pub chunk_ms: u32,
    /// Threads the engine was configured to use.
    pub thread_count: u32,
}

/// Parameters of one recording session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionParams {
    pub session_id: SessionId,
    pub mode: RecognitionMode,
    /// Language codes to recognize in. An empty list means "every language of
    /// the loaded model"; with several codes the engine may select among them
    /// automatically (see [`EngineInfo::automatic_language_selection`]).
    pub languages: Vec<String>,
    /// Beam width of full-context passes; `None` uses the engine default.
    pub beam: Option<u8>,
    /// Language to assume before automatic selection has settled.
    pub start_language: Option<String>,
}

/// Events emitted by an engine. See the module documentation for the
/// lifecycle guarantees.
#[derive(Debug, Clone, PartialEq)]
pub enum AsrEvent {
    /// Live mode: the uncommitted transcript changed. Replaces the previous
    /// `Partial` of this session. `open` comes from the full-context re-decode,
    /// `tail` is the newest, least certain streamed text after it.
    Partial {
        session_id: SessionId,
        open: Vec<Word>,
        tail: Vec<Word>,
    },
    /// Final words that extend the transcript of the session. They never change
    /// and are never repeated.
    Commit {
        session_id: SessionId,
        words: Vec<Word>,
    },
    /// Replaces *all* committed words of the session (paragraph formatting
    /// applied at finish when the optional paragraph model is loaded).
    Replace {
        session_id: SessionId,
        words: Vec<Word>,
    },
    /// The language used by the session changed or was selected.
    Language {
        session_id: SessionId,
        language: String,
    },
    /// Diagnostic: probability that the speaker has finished at a pause.
    Eou {
        session_id: SessionId,
        at: f32,
        p: f32,
    },
    /// Terminal event: the complete final transcript of the session. When
    /// paragraphing replaced the committed words, `words` contains the
    /// replacement.
    Finished {
        session_id: SessionId,
        words: Vec<Word>,
        language: Option<String>,
    },
    /// Terminal event: the session was cancelled; nothing was or will be
    /// inserted for it.
    Cancelled { session_id: SessionId },
    /// Terminal event: the session failed.
    Failed {
        session_id: SessionId,
        error: AsrError,
    },
}

impl AsrEvent {
    pub fn session_id(&self) -> SessionId {
        match self {
            AsrEvent::Partial { session_id, .. }
            | AsrEvent::Commit { session_id, .. }
            | AsrEvent::Replace { session_id, .. }
            | AsrEvent::Language { session_id, .. }
            | AsrEvent::Eou { session_id, .. }
            | AsrEvent::Finished { session_id, .. }
            | AsrEvent::Cancelled { session_id }
            | AsrEvent::Failed { session_id, .. } => *session_id,
        }
    }

    /// `true` for `Finished`, `Cancelled` and `Failed`.
    pub fn is_terminal(&self) -> bool {
        matches!(
            self,
            AsrEvent::Finished { .. } | AsrEvent::Cancelled { .. } | AsrEvent::Failed { .. }
        )
    }
}

/// Typed errors returned by ASR engines.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum AsrError {
    #[error("no model is loaded")]
    NoModelLoaded,
    #[error("engine is busy with {0} active session(s)")]
    Busy(usize),
    #[error("model file is missing: {0}")]
    MissingFile(String),
    #[error("failed to load model: {0}")]
    ModelLoad(String),
    #[error("requested language(s) {requested:?} are not supported; model supports {supported:?}")]
    UnsupportedLanguage {
        requested: Vec<String>,
        supported: Vec<String>,
    },
    #[error("session {0} already exists")]
    SessionExists(SessionId),
    #[error("session {0} not found")]
    SessionNotFound(SessionId),
    #[error("engine worker stopped unexpectedly")]
    WorkerStopped,
    #[error("engine error: {0}")]
    Engine(String),
}

/// The interface every ASR engine adapter implements. See the module
/// documentation for the session lifecycle contract.
///
/// Implementations must be thread-safe: commands may be sent from any thread.
/// Long-running work (model loading, decoding) happens inside the engine, never
/// on the caller's thread.
pub trait AsrEngine: Send + Sync {
    fn engine_info(&self) -> EngineInfo;

    /// Canonical language codes supported by the loaded model; empty when no
    /// model is loaded.
    fn available_languages(&self) -> Vec<String>;

    /// The currently loaded model, if any.
    fn loaded_model(&self) -> Option<LoadedModelInfo>;

    /// Load a model. Loading the model that is already loaded is a no-op that
    /// returns the existing info. Loading a different model while sessions are
    /// active fails with [`AsrError::Busy`] so an active recording can never be
    /// corrupted by a model switch.
    fn load_model(&self, request: &ModelLoadRequest) -> Result<LoadedModelInfo, AsrError>;

    /// Unload the current model. Fails with [`AsrError::Busy`] while sessions
    /// are active.
    fn unload_model(&self) -> Result<(), AsrError>;

    /// Start a session. Events for it are delivered on the engine's event
    /// channel.
    fn start_session(&self, params: SessionParams) -> Result<(), AsrError>;

    /// Feed 16 kHz mono audio into a running session. In `Final` mode the audio
    /// is buffered for the full-context pass; in `Live` mode it is recognized
    /// incrementally.
    fn push_audio(&self, session_id: SessionId, samples: &[f32]) -> Result<(), AsrError>;

    /// End the audio of a session. The engine emits the remaining `Commit`
    /// events (and `Finished`) asynchronously.
    fn finish_session(&self, session_id: SessionId) -> Result<(), AsrError>;

    /// Cancel a session. No further transcript events are emitted for it except
    /// [`AsrEvent::Cancelled`].
    fn cancel_session(&self, session_id: SessionId) -> Result<(), AsrError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn w(text: &str, join: bool) -> Word {
        Word {
            text: text.to_string(),
            start: 0.0,
            end: 0.1,
            join,
        }
    }

    #[test]
    fn words_join_with_spaces_except_for_joined_words() {
        let words = [w("Hello", false), w("world.", false), w("Again", false)];
        assert_eq!(words_to_text(&words), "Hello world. Again");
        assert_eq!(words_to_text(&[]), "");
        assert_eq!(words_to_text(&[w("Hello", false)]), "Hello");
    }

    #[test]
    fn joined_words_have_no_space_before_them() {
        let words = [w("សួស្តី", false), w("កម្ពុជា", true), w("!", true)];
        assert_eq!(words_to_text(&words), "សួស្តីកម្ពុជា!");
    }

    #[test]
    fn persian_and_mixed_text_are_preserved() {
        let words = [w("سلام", false), w("دنیا", false), w("VoxType", false)];
        assert_eq!(words_to_text(&words), "سلام دنیا VoxType");
    }

    #[test]
    fn terminal_events_are_recognised() {
        let done = AsrEvent::Finished {
            session_id: 1,
            words: vec![],
            language: None,
        };
        let commit = AsrEvent::Commit {
            session_id: 1,
            words: vec![],
        };
        assert!(done.is_terminal());
        assert!(!commit.is_terminal());
        assert_eq!(done.session_id(), 1);
    }
}
