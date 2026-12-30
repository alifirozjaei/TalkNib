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
