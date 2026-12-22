//! Versioned model manifest and its validation rules.
//!
//! The catalog is data, never hardcoded in UI components: the embedded manifest
//! lives in `resources/model-manifest/manifest.json` and is generated from the
//! pinned upstream release by `scripts/generate-model-manifest.py`.

use serde::{Deserialize, Serialize};

use crate::ModelError;

/// Schema version this build understands.
pub const SUPPORTED_SCHEMA_VERSION: u32 = 1;

/// The manifest shipped with this build of VoxType.
pub const EMBEDDED_MANIFEST: &str = include_str!("../../../resources/model-manifest/manifest.json");

/// Top-level manifest document.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Manifest {
    pub schema_version: u32,
    pub manifest_version: String,
    pub generated_at: String,
    pub engine: EngineCompatibility,
    pub license: String,
    pub sources: Vec<ManifestSource>,
    pub attribution: String,
    pub shared: Vec<SharedResource>,
    pub models: Vec<ModelEntry>,
}

/// ASR engine version the manifest entries were verified against.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EngineCompatibility {
    pub name: String,
    pub crate_version: String,
    pub api_version: u32,
}

/// Upstream source the artifacts are pinned to.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ManifestSource {
    pub name: String,
    pub url: String,
    pub revision: String,
}

/// Shared engine resource (VAD, paragraphing, language identification).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SharedResource {
    pub id: String,
    pub display_name: String,
    pub kind: SharedKind,
    /// Required resources are installed automatically with every model.
    pub required: bool,
    pub version: String,
    /// File name in the upstream release (also the download file name).
    pub filename: String,
    /// File name inside `models/shared/`.
    pub installed_filename: String,
    pub download_url: String,
    pub download_size: u64,
    pub installed_size: u64,
    pub sha256: String,
    pub license: String,
    pub attribution: String,
    pub engine_version: String,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum SharedKind {
    Vad,
    Paragraphing,
    LanguageId,
}

/// One downloadable ASR model pack.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelEntry {
    pub id: String,
    pub engine: String,
    pub display_name: String,
    /// Base language codes covered by the pack (ISO 639-1/3 where TinyASR uses them).
    pub languages: Vec<String>,
    /// Exact language codes the recognizer accepts (may include variants such as `uz-Cyrl`).
    pub language_variants: Vec<String>,
    pub version: String,
    pub filename: String,
    /// File name inside `models/asr/<id>/`.
    pub installed_filename: String,
    pub download_url: String,
    /// Size of the downloaded archive in bytes.
    pub download_size: u64,
    /// Size after unpacking in bytes.
    pub installed_size: u64,
    /// SHA-256 of the downloaded archive (lowercase hex).
    pub sha256: String,
    pub license: String,
    pub attribution: String,
    pub engine_version: String,
    /// Shared resources installed together with this model.
    #[serde(default)]
    pub requires: Vec<String>,
    /// Shared resources that enhance this model and are installed on demand.
    #[serde(default)]
    pub optional: Vec<String>,
}

impl ModelEntry {
    /// `true` if `variant_or_base` (case-insensitive, `-`/`_` insensitive) is one
    /// of the model's language codes or the base of one of its variants.
    pub fn supports_language(&self, code: &str) -> bool {
        let wanted = normalize_code(code);
        self.language_variants
            .iter()
            .any(|v| normalize_code(v) == wanted || base_language(v) == wanted)
    }
}

/// Base language of a code: `uz-Cyrl` → `uz`, `sr_latn` → `sr`.
pub fn base_language(code: &str) -> String {
    normalize_code(code.split(['-', '_']).next().unwrap_or(code))
}

fn normalize_code(code: &str) -> String {
    code.trim().replace('_', "-").to_ascii_lowercase()
}

/// A validated model catalog.
#[derive(Debug, Clone)]
pub struct ModelCatalog {
    manifest: Manifest,
}

impl ModelCatalog {
    /// The catalog embedded in the binary.
    pub fn embedded() -> Result<Self, ModelError> {
        Self::from_json_str(EMBEDDED_MANIFEST)
    }

    /// Parse and validate a manifest document.
    pub fn from_json_str(json: &str) -> Result<Self, ModelError> {
        let manifest: Manifest = serde_json::from_str(json)
            .map_err(|e| ModelError::Manifest(format!("cannot parse manifest: {e}")))?;
        manifest.validate()?;
        Ok(Self { manifest })
    }

    pub fn from_manifest(manifest: Manifest) -> Result<Self, ModelError> {
        manifest.validate()?;
        Ok(Self { manifest })
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    pub fn models(&self) -> &[ModelEntry] {
        &self.manifest.models
    }

    pub fn shared_resources(&self) -> &[SharedResource] {
        &self.manifest.shared
    }

    pub fn model(&self, id: &str) -> Option<&ModelEntry> {
        self.manifest.models.iter().find(|m| m.id == id)
    }

    pub fn shared(&self, id: &str) -> Option<&SharedResource> {
        self.manifest.shared.iter().find(|s| s.id == id)
    }

    /// Models whose language variants include `code` (variant or base language).
    pub fn models_for_language(&self, code: &str) -> Vec<&ModelEntry> {
        self.manifest
            .models
            .iter()
            .filter(|m| m.supports_language(code))
            .collect()
    }
}

impl Manifest {
    /// Check every invariant the installer relies on.
    pub fn validate(&self) -> Result<(), ModelError> {
        if self.schema_version != SUPPORTED_SCHEMA_VERSION {
            return Err(ModelError::Manifest(format!(
                "unsupported manifest schema version {} (this build understands {})",
                self.schema_version, SUPPORTED_SCHEMA_VERSION
            )));
        }
        require_non_empty("manifest_version", &self.manifest_version)?;
        require_non_empty("engine.name", &self.engine.name)?;
        require_non_empty("engine.crate_version", &self.engine.crate_version)?;
        require_non_empty("license", &self.license)?;
        if self.sources.is_empty() {
            return Err(ModelError::Manifest("sources must not be empty".into()));
        }
        for source in &self.sources {
            require_non_empty("sources.url", &source.url)?;
            if !source.url.starts_with("https://") {
                return Err(ModelError::Manifest(format!(
                    "source url must use https: {}",
                    source.url
                )));
            }
            require_non_empty("sources.revision", &source.revision)?;
        }

        let mut shared_ids = std::collections::HashSet::new();
        for shared in &self.shared {
            require_non_empty("shared.id", &shared.id)?;
            require_non_empty("shared.display_name", &shared.display_name)?;
            require_non_empty("shared.version", &shared.version)?;
            require_file_name("shared.installed_filename", &shared.installed_filename)?;
            require_file_name("shared.filename", &shared.filename)?;
            require_sha256("shared.sha256", &shared.sha256)?;
            require_trusted_url("shared.download_url", &shared.download_url)?;
            require_size("shared.download_size", shared.download_size)?;
            require_size("shared.installed_size", shared.installed_size)?;
            require_non_empty("shared.license", &shared.license)?;
            if !shared_ids.insert(shared.id.as_str()) {
                return Err(ModelError::Manifest(format!(
                    "duplicate shared resource id: {}",
                    shared.id
                )));
            }
        }

        let mut model_ids = std::collections::HashSet::new();
        let mut installed_names: std::collections::HashMap<&str, &str> =
            std::collections::HashMap::new();
        for shared in &self.shared {
            if let Some(other) = installed_names.insert(&shared.installed_filename, &shared.id) {
                return Err(ModelError::Manifest(format!(
                    "shared resources {other} and {} use the same installed file name",
                    shared.id
                )));
            }
        }
        for model in &self.models {
            require_non_empty("model.id", &model.id)?;
            require_non_empty("model.display_name", &model.display_name)?;
            require_non_empty("model.engine", &model.engine)?;
            require_non_empty("model.version", &model.version)?;
            require_non_empty("model.license", &model.license)?;
            require_non_empty("model.attribution", &model.attribution)?;
            require_non_empty("model.engine_version", &model.engine_version)?;
            require_file_name("model.filename", &model.filename)?;
            require_file_name("model.installed_filename", &model.installed_filename)?;
            require_sha256("model.sha256", &model.sha256)?;
            require_trusted_url("model.download_url", &model.download_url)?;
            require_size("model.download_size", model.download_size)?;
            require_size("model.installed_size", model.installed_size)?;
            if model.languages.is_empty() {
                return Err(ModelError::Manifest(format!(
                    "model {} has no languages",
                    model.id
                )));
            }
            if model.language_variants.is_empty() {
                return Err(ModelError::Manifest(format!(
                    "model {} has no language variants",
                    model.id
                )));
            }
            for lang in model.languages.iter().chain(model.language_variants.iter()) {
                require_non_empty("model.language", lang)?;
            }
            for required in &model.requires {
                if !shared_ids.contains(required.as_str()) {
                    return Err(ModelError::Manifest(format!(
                        "model {} requires unknown shared resource '{required}'",
                        model.id
                    )));
                }
            }
            for optional in &model.optional {
                if !shared_ids.contains(optional.as_str()) {
                    return Err(ModelError::Manifest(format!(
                        "model {} lists unknown optional shared resource '{optional}'",
                        model.id
                    )));
                }
            }
            if !model_ids.insert(model.id.as_str()) {
                return Err(ModelError::Manifest(format!(
                    "duplicate model id: {}",
                    model.id
                )));
            }
        }
        Ok(())
    }
}

fn require_non_empty(field: &str, value: &str) -> Result<(), ModelError> {
    if value.trim().is_empty() {
        return Err(ModelError::Manifest(format!("{field} must not be empty")));
    }
    Ok(())
}

fn require_size(field: &str, value: u64) -> Result<(), ModelError> {
    if value == 0 {
        return Err(ModelError::Manifest(format!(
            "{field} must be greater than 0"
        )));
    }
    Ok(())
}

fn require_sha256(field: &str, value: &str) -> Result<(), ModelError> {
    if value.len() != 64
        || !value
            .bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
    {
        return Err(ModelError::Manifest(format!(
            "{field} must be 64 lowercase hex characters"
        )));
    }
    Ok(())
}

/// Installed files become path components below `models/`, so they must be a
/// single normal file name (no separators, no `..`).
fn require_file_name(field: &str, value: &str) -> Result<(), ModelError> {
    let mut components = std::path::Path::new(value).components();
    let single_normal = matches!(
        (components.next(), components.next()),
        (Some(std::path::Component::Normal(_)), None)
    );
    if !single_normal || value.contains(['/', '\\']) {
        return Err(ModelError::Manifest(format!(
            "{field} must be a plain file name, got '{value}'"
        )));
    }
    Ok(())
}

/// Downloads must come from HTTPS. Plain HTTP is accepted only for loopback
/// addresses so tests can run a local server.
fn require_trusted_url(field: &str, value: &str) -> Result<(), ModelError> {
    let trusted = value.starts_with("https://")
        || value.starts_with("http://127.0.0.1:")
        || value.starts_with("http://127.0.0.1/")
        || value.starts_with("http://localhost:");
    if !trusted {
        return Err(ModelError::Manifest(format!(
            "{field} must use https (got '{value}')"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_manifest_is_valid() {
        let catalog = ModelCatalog::embedded().expect("embedded manifest must validate");
        let manifest = catalog.manifest();
        assert_eq!(manifest.schema_version, SUPPORTED_SCHEMA_VERSION);
        assert_eq!(manifest.engine.name, "tinyasr");
        assert_eq!(manifest.models.len(), 38);
        assert_eq!(manifest.shared.len(), 3);
        assert!(!manifest.models.iter().any(|m| m.id.is_empty()));
    }

    #[test]
    fn every_embedded_url_is_https_and_pinned() {
        let catalog = ModelCatalog::embedded().unwrap();
        for model in catalog.models() {
            assert!(
                model.download_url.starts_with("https://huggingface.co/"),
                "{} uses an unexpected host",
                model.id
            );
            assert!(
                model
                    .download_url
                    .contains("/resolve/7a22af6ecb5b28aab96afb92be6b528b079a4d7d/"),
                "{} is not pinned to the manifest revision",
                model.id
            );
            assert!(model.requires.iter().any(|r| r == "silero-vad"));
            assert!(model.sha256.len() == 64);
            assert!(model.installed_size > 0);
        }
        for shared in catalog.shared_resources() {
            assert!(shared.download_url.starts_with("https://huggingface.co/"));
        }
    }

    #[test]
    fn english_and_persian_pack_is_in_the_manifest() {
        let catalog = ModelCatalog::embedded().unwrap();
        let m = catalog.model("tinyasr-en-fa").unwrap();
        assert_eq!(m.languages, vec!["en", "fa"]);
        assert!(m.supports_language("en"));
        assert!(m.supports_language("FA"));
        assert!(!m.supports_language("de"));
        assert_eq!(m.installed_filename, "model.tzf");
        assert!(m.requires.contains(&"silero-vad".to_string()));
        assert!(m.optional.contains(&"tinypar".to_string()));
    }

    #[test]
    fn models_for_language_finds_variants_and_base_codes() {
        let catalog = ModelCatalog::embedded().unwrap();
        let persian: Vec<&str> = catalog
            .models_for_language("fa")
            .into_iter()
            .map(|m| m.id.as_str())
            .collect();
        assert!(persian.contains(&"tinyasr-en-fa"));
        assert!(persian.contains(&"tinyasr-fa"));
        let uzbek = catalog.models_for_language("uz-Cyrl");
        assert!(uzbek.iter().any(|m| m.id == "tinyasr-uz"));
        assert!(
            catalog
                .models_for_language("uz")
                .iter()
                .any(|m| m.id == "tinyasr-uz")
        );
    }

    #[test]
    fn https_is_required_except_for_loopback() {
        assert!(require_trusted_url("u", "https://example.org/a.gz").is_ok());
        assert!(require_trusted_url("u", "http://127.0.0.1:8080/a.gz").is_ok());
        assert!(require_trusted_url("u", "http://localhost:1/a.gz").is_ok());
        assert!(require_trusted_url("u", "http://example.org/a.gz").is_err());
        assert!(require_trusted_url("u", "file:///etc/passwd").is_err());
    }

    #[test]
    fn file_names_cannot_escape_their_directory() {
        assert!(require_file_name("f", "model.tzf").is_ok());
        assert!(require_file_name("f", "../model.tzf").is_err());
        assert!(require_file_name("f", "sub/model.tzf").is_err());
        assert!(require_file_name("f", "").is_err());
        assert!(require_file_name("f", "..").is_err());
        assert!(require_file_name("f", "a\\b").is_err());
    }

    #[test]
    fn invalid_manifests_are_rejected() {
        let mut manifest: Manifest = serde_json::from_str(EMBEDDED_MANIFEST).unwrap();
        manifest.schema_version = 99;
        assert!(manifest.validate().is_err());

        let mut manifest: Manifest = serde_json::from_str(EMBEDDED_MANIFEST).unwrap();
        manifest.models[0].sha256 = "xyz".into();
        assert!(manifest.validate().is_err());

        let mut manifest: Manifest = serde_json::from_str(EMBEDDED_MANIFEST).unwrap();
        manifest.models[1].id = manifest.models[0].id.clone();
        assert!(manifest.validate().is_err());

        let mut manifest: Manifest = serde_json::from_str(EMBEDDED_MANIFEST).unwrap();
        manifest.models[0].requires.push("does-not-exist".into());
        assert!(manifest.validate().is_err());

        let mut manifest: Manifest = serde_json::from_str(EMBEDDED_MANIFEST).unwrap();
        manifest.models[0].download_url = "http://example.org/model.tzf.gz".into();
        assert!(manifest.validate().is_err());

        let mut manifest: Manifest = serde_json::from_str(EMBEDDED_MANIFEST).unwrap();
        manifest.models[0].installed_filename = "../escape.tzf".into();
        assert!(manifest.validate().is_err());
    }
}
