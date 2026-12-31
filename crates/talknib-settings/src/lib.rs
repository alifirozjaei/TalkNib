//! Application configuration stored as `config.toml` in the TalkNib data
//! directory.
//!
//! Milestone 1 keeps the settings small but complete for the Core MVP: active
//! model, language, hotkey, microphone, injection behaviour. Unknown keys are
//! preserved on load? — no: for now they are ignored (serde default), and the
//! baseline-diff merge that preserves another writer's keys arrives with the
//! full Settings milestone.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// Schema version written by this build.
pub const SETTINGS_SCHEMA_VERSION: u32 = 1;

/// Default global hotkey (toggle to record / stop).
pub const DEFAULT_HOTKEY: &str = "CommandOrControl+Shift+Space";

/// Upper bound accepted for `paste_settle_ms` (mirrors the injector clamp).
pub const MAX_PASTE_SETTLE_MS: u64 = 5_000;

/// Recognition mode (PRD 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RecognitionModeSetting {
    /// Insert the transcript once after recording stops (full-context pass).
    #[default]
    Final,
    /// Insert stable committed segments while the user is still speaking.
    Live,
}

/// How text is inserted into the target application.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum InjectionMethodSetting {
    /// Platform default (macOS: clipboard first, native fallback; Windows: native first, clipboard fallback).
    #[default]
    Auto,
    /// Force synthetic Unicode typing.
    Native,
    /// Force clipboard + paste + restore.
    Clipboard,
}

/// Persistent application settings (`config.toml`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub schema_version: u32,
    /// Id of the active ASR model (see the model manifest).
    pub active_model: Option<String>,
    /// Language code to recognize in; `None` lets the engine pick among the
    /// model's languages.
    pub language: Option<String>,
    /// Target language for local translation. None keeps the original transcript.
    pub translation_target: Option<String>,
    /// Global shortcut accelerator, e.g. `CommandOrControl+Shift+Space`.
    pub hotkey: String,
    pub shortcuts: BTreeMap<String, String>,
    pub dictionary: BTreeMap<String, String>,
    /// cpal device id of the microphone; `None` uses the system default.
    pub input_device: Option<String>,
    pub injection_method: InjectionMethodSetting,
    /// Clipboard path: restore the previous clipboard after pasting when safe.
    pub restore_clipboard: bool,
    /// Clipboard path: milliseconds to wait for the paste before restoring.
    pub paste_settle_ms: u64,
    /// Final typing (default) or live typing.
    pub recognition_mode: RecognitionModeSetting,
    /// Show the floating recording widget while a session is active.
    pub show_widget: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schema_version: SETTINGS_SCHEMA_VERSION,
            active_model: None,
            language: None,
            translation_target: None,
            hotkey: DEFAULT_HOTKEY.to_string(),
            shortcuts: BTreeMap::new(),
            dictionary: BTreeMap::new(),
            input_device: None,
            injection_method: InjectionMethodSetting::Auto,
            restore_clipboard: true,
            paste_settle_ms: 150,
            recognition_mode: RecognitionModeSetting::Final,
            show_widget: true,
        }
    }
}

/// Settings errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SettingsError {
    #[error("invalid settings: {0}")]
    Invalid(String),
    #[error("cannot read {path}: {message}")]
    Read { path: String, message: String },
    #[error("cannot parse {path}: {message}")]
    Parse { path: String, message: String },
    #[error("cannot write {path}: {message}")]
    Write { path: String, message: String },
}

impl Settings {
    /// Check invariants before the settings are applied or written.
    pub fn validate(&self) -> Result<(), SettingsError> {
        if self.schema_version != SETTINGS_SCHEMA_VERSION {
            return Err(SettingsError::Invalid(format!(
                "unsupported settings schema version {} (expected {})",
                self.schema_version, SETTINGS_SCHEMA_VERSION
            )));
        }
        for (word, replacement) in &self.dictionary {
            if word.is_empty()
                || word.len() > 256
                || word.chars().any(char::is_whitespace)
                || replacement.trim().is_empty()
                || replacement.len() > 512
                || replacement.chars().any(char::is_control)
            {
                return Err(SettingsError::Invalid(
                    "Use one spoken word and a single-line replacement.".into(),
                ));
            }
        }
        let hotkey = self.hotkey.trim();
        if hotkey.is_empty() {
            return Err(SettingsError::Invalid("hotkey must not be empty".into()));
        }
        if hotkey.len() > 64 {
            return Err(SettingsError::Invalid("hotkey is too long".into()));
        }
        if self.paste_settle_ms > MAX_PASTE_SETTLE_MS {
            return Err(SettingsError::Invalid(format!(
                "paste_settle_ms must be at most {MAX_PASTE_SETTLE_MS}"
            )));
        }
        if let Some(language) = &self.language
            && (language.trim().is_empty() || language.len() > 32)
        {
            return Err(SettingsError::Invalid(
                "language must be a short non-empty code".into(),
            ));
        }
        if let Some(target) = &self.translation_target {
            if self.recognition_mode != RecognitionModeSetting::Final || self.language.is_none() {
                return Err(SettingsError::Invalid(
                    "Choose a spoken language and final typing for translation.".into(),
                ));
            }
            if !(2..=8).contains(&target.len()) || !target.bytes().all(|b| b.is_ascii_lowercase()) {
                return Err(SettingsError::Invalid("Invalid translation target.".into()));
            }
        }
        if let Some(model) = &self.active_model
            && model.trim().is_empty()
        {
            return Err(SettingsError::Invalid(
                "active_model must not be empty when set".into(),
            ));
        }
        if let Some(device) = &self.input_device
            && device.trim().is_empty()
        {
            return Err(SettingsError::Invalid(
                "input_device must not be empty when set".into(),
            ));
        }
        Ok(())
    }

    /// Load settings from `path`. Returns `None` when the file does not exist.
    pub fn load(path: &Path) -> Result<Option<Settings>, SettingsError> {
        let display = path.display().to_string();
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(SettingsError::Read {
                    path: display,
                    message: e.to_string(),
                });
            }
        };
        let settings: Settings = toml::from_str(&text).map_err(|e| SettingsError::Parse {
            path: display.clone(),
            message: e.to_string(),
        })?;
        settings.validate()?;
        Ok(Some(settings))
    }

    /// Load settings or fall back to defaults when the file does not exist.
    pub fn load_or_default(path: &Path) -> Result<Settings, SettingsError> {
        Ok(Self::load(path)?.unwrap_or_default())
    }

    /// Write settings atomically (temporary file in the same directory, then rename).
    pub fn save(&self, path: &Path) -> Result<(), SettingsError> {
        self.validate()?;
        let display = path.display().to_string();
        let text = toml::to_string_pretty(self).map_err(|e| SettingsError::Write {
            path: display.clone(),
            message: e.to_string(),
        })?;
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| SettingsError::Write {
                path: display.clone(),
                message: e.to_string(),
            })?;
        }
        let tmp = path.with_extension(format!("toml.tmp-{}", std::process::id()));
        // A failed replacement must leave the working accelerators and
        // dictionary intact. std::fs::rename also replaces files on Windows.
        if let Err(e) = std::fs::write(&tmp, text).and_then(|()| std::fs::rename(&tmp, path)) {
            let _ = std::fs::remove_file(&tmp);
            return Err(SettingsError::Write {
                path: display,
                message: e.to_string(),
            });
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> std::path::PathBuf {
        std::env::temp_dir()
            .join(format!(
                "talknib-settings-test-{}-{}-{name}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap()
                    .as_nanos()
            ))
            .join("config.toml")
    }

    #[test]
    fn translation_requires_a_fixed_source_and_final_typing() {
        let mut settings = Settings {
            translation_target: Some("es".into()),
            ..Default::default()
        };
        assert!(settings.validate().is_err());
        settings.language = Some("de".into());
        assert!(settings.validate().is_ok());
        settings.recognition_mode = RecognitionModeSetting::Live;
        assert!(settings.validate().is_err());
        settings.translation_target = None;
        assert!(settings.validate().is_ok());
    }

    #[test]
    fn defaults_are_valid() {
        let s = Settings::default();
        assert!(s.validate().is_ok());
        assert_eq!(s.hotkey, DEFAULT_HOTKEY);
        assert!(s.restore_clipboard);
        assert_eq!(s.paste_settle_ms, 150);
        assert_eq!(s.injection_method, InjectionMethodSetting::Auto);
        assert_eq!(s.schema_version, SETTINGS_SCHEMA_VERSION);
        assert_eq!(s.recognition_mode, RecognitionModeSetting::Final);
        assert!(s.show_widget);
    }

    #[test]
    fn recognition_mode_and_widget_roundtrip() {
        let path = temp_path("mode-widget");
        let s = Settings {
            recognition_mode: RecognitionModeSetting::Live,
            show_widget: false,
            ..Default::default()
        };
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap().unwrap();
        assert_eq!(loaded.recognition_mode, RecognitionModeSetting::Live);
        assert!(!loaded.show_widget);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("recognition_mode = \"live\""));
        assert!(text.contains("show_widget = false"));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn missing_file_returns_none_and_default() {
        let path = temp_path("missing");
        assert_eq!(Settings::load(&path).unwrap(), None);
        assert_eq!(
            Settings::load_or_default(&path).unwrap(),
            Settings::default()
        );
    }

    #[test]
    fn save_and_load_roundtrip() {
        let path = temp_path("roundtrip");
        let s = Settings {
            active_model: Some("tinyasr-en-fa".into()),
            language: Some("fa".into()),
            translation_target: Some("de".into()),
            hotkey: "CommandOrControl+Alt+D".into(),
            shortcuts: BTreeMap::from([("hold".into(), "Alt+Shift+KeyD".into())]),
            dictionary: BTreeMap::from([("میروم".into(), "می‌روم".into())]),
            input_device: Some("coreaudio:BuiltInMicrophoneDevice".into()),
            injection_method: InjectionMethodSetting::Clipboard,
            restore_clipboard: false,
            paste_settle_ms: 250,
            ..Default::default()
        };
        s.save(&path).unwrap();
        let loaded = Settings::load(&path).unwrap().unwrap();
        assert_eq!(loaded, s);
        // The file is human-readable TOML.
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("hotkey = \"CommandOrControl+Alt+D\""));
        assert!(text.contains("injection_method = \"clipboard\""));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn changing_a_binding_replaces_the_file_and_invalid_updates_keep_it() {
        let path = temp_path("replace");
        let mut settings = Settings::default();
        settings.save(&path).unwrap();
        settings
            .shortcuts
            .insert("hold".into(), "Control+Shift+KeyH".into());
        settings.dictionary.insert("میروم".into(), "می‌روم".into());
        settings.save(&path).unwrap();
        let working = settings.clone();
        settings.dictionary.insert("two words".into(), "bad".into());
        assert!(settings.save(&path).is_err());
        assert_eq!(Settings::load(&path).unwrap(), Some(working));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn partial_files_fill_in_defaults() {
        let path = temp_path("partial");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "hotkey = \"CommandOrControl+Alt+V\"\n").unwrap();
        let loaded = Settings::load(&path).unwrap().unwrap();
        assert_eq!(loaded.hotkey, "CommandOrControl+Alt+V");
        assert!(loaded.shortcuts.is_empty() && loaded.dictionary.is_empty());
        assert_eq!(loaded.paste_settle_ms, 150);
        assert!(loaded.restore_clipboard);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn invalid_values_are_rejected() {
        let bad_hotkey = Settings {
            hotkey: "  ".into(),
            ..Default::default()
        };
        assert!(bad_hotkey.validate().is_err());
        for (key, value) in [
            ("two words", "word"),
            ("", "entry"),
            ("word", ""),
            ("word", "a\nb"),
        ] {
            let invalid = Settings {
                dictionary: BTreeMap::from([(key.to_owned(), value.to_owned())]),
                ..Default::default()
            };
            assert!(invalid.validate().is_err());
        }

        let too_slow = Settings {
            paste_settle_ms: 60_000,
            ..Default::default()
        };
        assert!(too_slow.validate().is_err());

        let future_schema = Settings {
            schema_version: 99,
            ..Default::default()
        };
        assert!(future_schema.validate().is_err());

        let blank_language = Settings {
            language: Some(" ".into()),
            ..Default::default()
        };
        assert!(blank_language.validate().is_err());

        let blank_model = Settings {
            active_model: Some(String::new()),
            ..Default::default()
        };
        assert!(blank_model.validate().is_err());
    }

    #[test]
    fn malformed_file_is_an_error_not_silently_ignored() {
        let path = temp_path("malformed");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, "hotkey = [unterminated").unwrap();
        assert!(matches!(
            Settings::load(&path),
            Err(SettingsError::Parse { .. })
        ));
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}
