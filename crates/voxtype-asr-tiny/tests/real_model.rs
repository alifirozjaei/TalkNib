//! Integration tests against a real TinyASR model and synthetic speech fixtures.
//!
//! They run only when `VOXTYPE_TEST_DATA_DIR` points at a VoxType data directory
//! in which `tinyasr-en-fa` is installed (see `docs/testing.md`). Without it
//! they print a skip notice and succeed, so `cargo test` needs neither network
//! access nor large model files.

use std::path::{Path, PathBuf};
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use voxtype_asr::{
    AsrEngine, AsrEvent, ModelLoadRequest, RecognitionMode, SessionId, SessionParams, words_to_text,
};
use voxtype_asr_tiny::TinyAsrEngine;

const MODEL_ID: &str = "tinyasr-en-fa";

fn fixtures_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures")
}

fn read_wav_16k(path: &Path) -> Vec<f32> {
    let mut reader = hound::WavReader::open(path).expect("open fixture wav");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000, "fixtures are 16 kHz");
    assert_eq!(spec.channels, 1, "fixtures are mono");
    let scale = (1u64 << (spec.bits_per_sample - 1)) as f32;
    reader
        .samples::<i32>()
        .map(|s| s.expect("sample") as f32 / scale)
        .collect()
}

struct TestEnv {
    engine: TinyAsrEngine,
    events: Receiver<AsrEvent>,
}

fn setup() -> Option<TestEnv> {
    let data_dir = std::env::var_os("VOXTYPE_TEST_DATA_DIR")?;
    let data_dir = PathBuf::from(data_dir);
    let model_dir = data_dir.join("models/asr").join(MODEL_ID);
    let shared_dir = data_dir.join("models/shared");
    if !model_dir.join("model.tzf").is_file() {
        eprintln!(
            "skipping real-model tests: {} is not installed",
            model_dir.display()
        );
        return None;
    }
    let (tx, rx) = unbounded();
    let engine = TinyAsrEngine::new(tx).expect("create engine");
    engine
        .load_model(&ModelLoadRequest {
            model_id: MODEL_ID.to_string(),
            model_dir,
            shared_dir,
            threads: None,
            paragraphing: false,
        })
        .expect("load model");
    Some(TestEnv { engine, events: rx })
}

fn params(session_id: SessionId, mode: RecognitionMode, languages: &[&str]) -> SessionParams {
    SessionParams {
        session_id,
        mode,
        languages: languages.iter().map(|s| s.to_string()).collect(),
        beam: Some(4),
        start_language: languages.first().map(|s| s.to_string()),
    }
}

/// Collect events of `session_id` until its terminal event.
fn collect_until_terminal(events: &Receiver<AsrEvent>, session_id: SessionId) -> Vec<AsrEvent> {
    let mut out = Vec::new();
    loop {
        let event = events
            .recv_timeout(Duration::from_secs(60))
            .expect("terminal event within 60 s");
        assert_eq!(
            event.session_id(),
            session_id,
            "received an event of another session: {event:?}"
        );
        let terminal = event.is_terminal();
        out.push(event);
        if terminal {
            return out;
        }
    }
}

fn final_words(events: &[AsrEvent]) -> Vec<voxtype_asr::Word> {
    match events.last() {
        Some(AsrEvent::Finished { words, .. }) => words.clone(),
        other => panic!("last event is not Finished: {other:?}"),
    }
}

#[test]
fn engine_info_and_loaded_model() {
    let Some(env) = setup() else { return };
    let info = env.engine.engine_info();
    assert_eq!(info.name, "tinyasr");
    assert_eq!(info.api_version, 9);
    assert_eq!(info.sample_rate, 16_000);
    assert!(info.streaming && info.final_pass);
    let loaded = env.engine.loaded_model().expect("model loaded");
    assert_eq!(loaded.model_id, MODEL_ID);
    assert_eq!(loaded.languages, vec!["en", "fa"]);
    assert!(env.engine.available_languages().contains(&"fa".to_string()));
    // Unknown languages are rejected with the supported list.
    let err = env
        .engine
        .start_session(params(999, RecognitionMode::Final, &["de"]))
        .unwrap_err();
    assert!(matches!(
        err,
        voxtype_asr::AsrError::UnsupportedLanguage { .. }
    ));
}

#[test]
fn final_mode_transcribes_fixture_once() {
    let Some(env) = setup() else { return };
    let audio = read_wav_16k(&fixtures_dir().join("speech_en_hello.wav"));
    let id = 1;
    env.engine
        .start_session(params(id, RecognitionMode::Final, &["en"]))
        .unwrap();
    // Final mode must not emit partials while audio is pushed.
    for chunk in audio.chunks(1600) {
        env.engine.push_audio(id, chunk).unwrap();
    }
    env.engine.finish_session(id).unwrap();
    let events = collect_until_terminal(&env.events, id);
    // Every event except the terminal one is a Commit piece.
    assert!(
        events[..events.len() - 1]
            .iter()
            .all(|e| matches!(e, AsrEvent::Commit { .. }))
    );
    let words = final_words(&events);
    let text = words_to_text(&words).to_lowercase();
    assert!(
        text.contains("hello world") && text.contains("voice typing test"),
        "unexpected transcript: {text:?}"
    );
    match events.last() {
        Some(AsrEvent::Finished { language, .. }) => assert_eq!(language.as_deref(), Some("en")),
        _ => unreachable!(),
    }
    // Nothing follows the terminal event.
    assert!(env.events.recv_timeout(Duration::from_millis(150)).is_err());
}

#[test]
fn live_mode_streams_partials_and_commits_once() {
    let Some(env) = setup() else { return };
    let audio = read_wav_16k(&fixtures_dir().join("speech_en_hello.wav"));
    let id = 2;
    env.engine
        .start_session(params(id, RecognitionMode::Live, &["en"]))
        .unwrap();
    for chunk in audio.chunks(1600) {
        env.engine.push_audio(id, chunk).unwrap();
    }
    env.engine.finish_session(id).unwrap();
    let events = collect_until_terminal(&env.events, id);

    let partials = events
        .iter()
        .filter(|e| matches!(e, AsrEvent::Partial { .. }))
        .count();
    let commits: Vec<&Vec<voxtype_asr::Word>> = events
        .iter()
        .filter_map(|e| match e {
            AsrEvent::Commit { words, .. } => Some(words),
            _ => None,
        })
        .collect();
    assert!(
        partials >= 2,
        "expected several partial updates, got {partials}"
    );
    assert!(
        !commits.is_empty(),
        "expected at least one committed segment"
    );

    let words = final_words(&events);
    let text = words_to_text(&words).to_lowercase();
    assert!(
        text.contains("hello world") && text.contains("voice typing test"),
        "unexpected transcript: {text:?}"
    );
    // Without paragraphing there is no Replace event, so the final words are
    // exactly the committed words joined in order: nothing is emitted twice.
    let mut joined = Vec::new();
    for piece in &commits {
        joined.extend(piece.iter().cloned());
    }
    assert_eq!(words, joined);
    assert!(env.events.recv_timeout(Duration::from_millis(150)).is_err());
}

#[test]
fn automatic_language_selection_picks_english() {
    let Some(env) = setup() else { return };
    let audio = read_wav_16k(&fixtures_dir().join("speech_en_settings.wav"));
    let id = 3;
    // Empty language list: the engine may pick among every language of the model.
    env.engine
        .start_session(params(id, RecognitionMode::Final, &[]))
        .unwrap();
    for chunk in audio.chunks(1600) {
        env.engine.push_audio(id, chunk).unwrap();
    }
    env.engine.finish_session(id).unwrap();
    let events = collect_until_terminal(&env.events, id);
    let text = words_to_text(&final_words(&events)).to_lowercase();
    assert!(
        text.contains("settings page") && text.contains("microphone"),
        "unexpected transcript: {text:?}"
    );
    match events.last() {
        Some(AsrEvent::Finished { language, .. }) => assert_eq!(language.as_deref(), Some("en")),
        _ => unreachable!(),
    }
}

#[test]
fn cancelled_session_ends_with_cancelled_and_emits_nothing_later() {
    let Some(env) = setup() else { return };
    let audio = read_wav_16k(&fixtures_dir().join("speech_en_hello.wav"));
    let id = 4;
    env.engine
        .start_session(params(id, RecognitionMode::Live, &["en"]))
        .unwrap();
    env.engine.push_audio(id, &audio[..16_000]).unwrap();
    env.engine.cancel_session(id).unwrap();
    let events = collect_until_terminal(&env.events, id);
    assert!(matches!(events.last(), Some(AsrEvent::Cancelled { .. })));
    // No Finished event and nothing after Cancelled.
    assert!(env.events.recv_timeout(Duration::from_millis(200)).is_err());
    // The cancelled session is gone.
    assert!(matches!(
        env.engine.push_audio(id, &audio[..100]),
        Err(voxtype_asr::AsrError::SessionNotFound(4))
    ));
}

#[test]
fn events_of_a_previous_session_never_reach_the_next_one() {
    let Some(env) = setup() else { return };
    let audio = read_wav_16k(&fixtures_dir().join("speech_en_hello.wav"));
    // Start session 5, feed some audio, then cancel it.
    env.engine
        .start_session(params(5, RecognitionMode::Live, &["en"]))
        .unwrap();
    for chunk in audio.chunks(1600).take(8) {
        env.engine.push_audio(5, chunk).unwrap();
    }
    env.engine.cancel_session(5).unwrap();
    // Immediately start session 6; collect_until_terminal asserts every event
    // that arrives for session 6 actually carries id 6.
    env.engine
        .start_session(params(6, RecognitionMode::Final, &["en"]))
        .unwrap();
    for chunk in audio.chunks(1600) {
        env.engine.push_audio(6, chunk).unwrap();
    }
    env.engine.finish_session(6).unwrap();
    // The channel is shared by all sessions; routing is by session id. Events
    // of session 5 (its Cancelled acknowledgement) may still be in flight, but
    // nothing of session 5 may look like session 6 and vice versa.
    let mut session6: Vec<AsrEvent> = Vec::new();
    let mut session5_done = false;
    let mut session6_done = false;
    while !(session5_done && session6_done) {
        let event = env
            .events
            .recv_timeout(Duration::from_secs(60))
            .expect("terminal events for sessions 5 and 6");
        match event.session_id() {
            5 => {
                // Session 5 was live, so partial/commit events already produced
                // before the cancel may still arrive; they must end with exactly
                // one Cancelled and nothing after it.
                assert!(
                    !session5_done,
                    "event after Cancelled for session 5: {event:?}"
                );
                session5_done = event.is_terminal();
            }
            6 => {
                assert!(
                    !session6_done,
                    "event after terminal for session 6: {event:?}"
                );
                session6_done = event.is_terminal();
                session6.push(event);
            }
            other => panic!("unexpected session id {other}"),
        }
    }
    assert!(matches!(session6.last(), Some(AsrEvent::Finished { .. })));
    let text = words_to_text(&final_words(&session6)).to_lowercase();
    assert!(
        text.contains("hello world"),
        "unexpected transcript: {text:?}"
    );
    // After both terminal events, neither session produces anything else.
    let quiet = env.events.recv_timeout(Duration::from_millis(200));
    assert!(quiet.is_err(), "late event after terminal: {quiet:?}");
}

#[test]
fn model_switch_is_refused_while_a_session_is_active() {
    let Some(env) = setup() else { return };
    let id = 7;
    env.engine
        .start_session(params(id, RecognitionMode::Final, &["en"]))
        .unwrap();
    // Requesting a different model id while the session is running is Busy.
    let data_dir = PathBuf::from(std::env::var_os("VOXTYPE_TEST_DATA_DIR").unwrap());
    let err = env
        .engine
        .load_model(&ModelLoadRequest {
            model_id: "some-other-model".into(),
            model_dir: data_dir.join("models/asr/some-other-model"),
            shared_dir: data_dir.join("models/shared"),
            threads: None,
            paragraphing: false,
        })
        .unwrap_err();
    assert!(matches!(err, voxtype_asr::AsrError::Busy(1)), "got {err:?}");
    // The same model is reused without disturbing the session.
    let info = env
        .engine
        .load_model(&ModelLoadRequest {
            model_id: MODEL_ID.into(),
            model_dir: data_dir.join("models/asr").join(MODEL_ID),
            shared_dir: data_dir.join("models/shared"),
            threads: None,
            paragraphing: false,
        })
        .unwrap();
    assert_eq!(info.model_id, MODEL_ID);
    env.engine.cancel_session(id).unwrap();
    let _ = collect_until_terminal(&env.events, id);
    // Unload works once no session is active.
    env.engine.unload_model().unwrap();
    assert!(env.engine.loaded_model().is_none());
}
