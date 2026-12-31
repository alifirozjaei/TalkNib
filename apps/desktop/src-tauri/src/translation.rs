use std::path::PathBuf;
use talknib_model_manager::translation::Pair;

#[derive(Debug)]
pub struct LocalTranslation {
    pair: Pair,
    directory: PathBuf,
}

/// A session takes its output mode from the saved settings, never a previous recording.
pub fn for_session(
    settings: &talknib_settings::Settings,
    directory: PathBuf,
    supports: impl FnOnce(&str) -> bool,
) -> Result<Option<std::sync::Arc<dyn talknib_session::Translator>>, String> {
    let Some(target) = settings.translation_target.as_deref() else {
        return Ok(None);
    };
    let source = settings
        .language
        .as_deref()
        .ok_or("Select a spoken language for translation.")?;
    if !supports(source) {
        return Err("Select a spoken language supported by the active model in Settings.".into());
    }
    let pair = Pair::new(source, target)?;
    Ok(Some(std::sync::Arc::new(LocalTranslation {
        pair,
        directory,
    })))
}

impl talknib_session::Translator for LocalTranslation {
    fn translate(&self, source_text: &str) -> Result<String, String> {
        let [core, source, encoder, target, decoder] = self.pair.load(&self.directory)?;
        let engine =
            tinytranslate::Translator::from_bytes(&core, &source, &encoder, &target, &decoder)?;
        // Release model buffers before decoding long dictations.
        drop((core, source, encoder, target, decoder));
        Ok(engine.translate(source_text, false))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use talknib_session::Translator;
    use talknib_settings::{RecognitionModeSetting, Settings};

    // Integration tests can share a cache when cargo runs them in parallel.
    static CACHE_WRITE: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn ensure_pair(pair: &Pair, directory: &std::path::Path) {
        let _guard = CACHE_WRITE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pair.install(directory, &mut |_, _| {}).unwrap();
    }

    #[test]
    fn output_mode_survives_save_and_reload_without_retaining_a_disabled_translator() {
        let path = std::env::temp_dir().join(format!("talknib-modes-{}.toml", std::process::id()));
        let mut settings = Settings {
            language: Some("fa".into()),
            ..Default::default()
        };
        for (mode, target) in [
            (RecognitionModeSetting::Live, None),
            (RecognitionModeSetting::Final, Some("en")),
            (RecognitionModeSetting::Final, None),
            (RecognitionModeSetting::Final, Some("en")),
            (RecognitionModeSetting::Live, None),
        ] {
            settings.recognition_mode = mode;
            settings.translation_target = target.map(String::from);
            settings.save(&path).unwrap();
            let saved = Settings::load(&path).unwrap().unwrap();
            let translator = for_session(&saved, PathBuf::new(), |code| code == "fa").unwrap();
            assert_eq!(translator.is_some(), target.is_some());
            assert_eq!(saved.recognition_mode, mode);
            if target.is_some() {
                assert!(for_session(&saved, PathBuf::new(), |_| false).is_err());
            }
        }
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    #[ignore = "requires installed TinyASR and cached packs or network access"]
    fn recorded_speech_switches_output_modes() {
        replay_modes("en", "de", "speech_en_hello.wav", "hello world", "welt");
    }

    #[test]
    #[ignore = "requires installed TinyASR and cached packs or network access"]
    fn persian_speech_switches_output_modes() {
        replay_modes("fa", "en", "speech_fa_home.wav", "خانه", "home");
    }

    fn replay_modes(
        source: &str,
        target_language: &str,
        fixture: &str,
        expected_source: &str,
        expected_output: &str,
    ) {
        use talknib_asr::{AsrEngine, AsrEvent, ModelLoadRequest, SessionParams, words_to_text};
        let root = PathBuf::from(std::env::var_os("TALKNIB_TEST_DATA_DIR").unwrap());
        let (sender, events) = crossbeam_channel::unbounded();
        let engine = talknib_asr_tiny::TinyAsrEngine::new(sender).unwrap();
        engine
            .load_model(&ModelLoadRequest {
                model_id: "tinyasr-en-fa".into(),
                model_dir: root.join("models/asr/tinyasr-en-fa"),
                shared_dir: root.join("models/shared"),
                threads: None,
                paragraphing: false,
            })
            .unwrap();
        let cache = PathBuf::from(std::env::var_os("TALKNIB_TRANSLATION_PACKS").unwrap());
        let sample = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../../tests/fixtures")
            .join(fixture);
        ensure_pair(&Pair::new(source, target_language).unwrap(), &cache);
        let mut reader = hound::WavReader::open(sample).unwrap();
        assert_eq!(
            (reader.spec().sample_rate, reader.spec().channels),
            (16000, 1)
        );
        let scale = (1u64 << (reader.spec().bits_per_sample - 1)) as f32;
        let audio: Vec<_> = reader
            .samples::<i32>()
            .map(|s| s.unwrap() as f32 / scale)
            .collect();
        // Replay the same speech across consecutive mode changes on one loaded engine.
        for (session_id, mode, target) in [
            (1, RecognitionModeSetting::Final, None),
            (2, RecognitionModeSetting::Final, Some(target_language)),
            (3, RecognitionModeSetting::Live, None),
            (4, RecognitionModeSetting::Final, None),
        ] {
            let settings = Settings {
                recognition_mode: mode,
                language: Some(source.into()),
                translation_target: target.map(str::to_owned),
                ..Default::default()
            };
            settings.validate().unwrap();
            let translator = for_session(&settings, cache.clone(), |code| code == source).unwrap();
            engine
                .start_session(SessionParams {
                    session_id,
                    mode: crate::app::recognition_mode(settings.recognition_mode),
                    languages: settings.language.iter().cloned().collect(),
                    beam: Some(4),
                    start_language: settings.language.clone(),
                })
                .unwrap();
            for chunk in audio.chunks(1600) {
                engine.push_audio(session_id, chunk).unwrap();
            }
            engine.finish_session(session_id).unwrap();
            let transcript = loop {
                let event = events
                    .recv_timeout(std::time::Duration::from_secs(30))
                    .unwrap();
                if event.is_terminal() {
                    let AsrEvent::Finished { words, .. } = event else {
                        panic!("recognition failed")
                    };
                    break words_to_text(&words);
                }
            };
            assert!(
                transcript.to_lowercase().contains(expected_source),
                "{transcript}"
            );
            let output = match translator {
                Some(engine) => engine.translate(&transcript).unwrap(),
                None => transcript.clone(),
            };
            println!("{mode:?}, target {target:?}: {output}");
            if target.is_some() {
                assert!(output.to_lowercase().contains(expected_output), "{output}");
            } else {
                assert_eq!(output, transcript);
            }
        }
    }

    #[test]
    #[ignore = "requires TinyTranslate packs or network access"]
    fn real_translation_pairs() {
        let directory = PathBuf::from(
            std::env::var_os("TALKNIB_TRANSLATION_PACKS")
                .expect("Set TALKNIB_TRANSLATION_PACKS to a test cache"),
        );
        for (from, to, input, expected) in [
            ("fa", "en", "سلام، حال شما چطور است؟", "how are you"),
            ("en", "de", "Good morning!", "morgen"),
            ("fr", "es", "Bonjour, comment allez-vous ?", "cómo"),
        ] {
            let pair = Pair::new(from, to).unwrap();
            ensure_pair(&pair, &directory);
            let translator = LocalTranslation {
                pair,
                directory: directory.clone(),
            };
            let output = translator.translate(input).unwrap();
            println!("{from} → {to}: {output}");
            assert!(output.to_lowercase().contains(expected), "{output}");
        }
    }
}
