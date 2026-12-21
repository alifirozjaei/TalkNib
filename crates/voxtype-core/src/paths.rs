//! Filesystem layout of a VoxType data directory.
//!
//! ```text
//! VoxType/
//! ├── config.toml
//! ├── database/
//! │   └── voxtype.db
//! ├── models/
//! │   ├── asr/       (installed ASR models, one directory per model)
//! │   ├── shared/    (shared engine resources: VAD, paragraphing, language ID)
//! │   └── downloads/ (temporary `.part` files, never read by the app)
//! ├── logs/
//! └── cache/
//! ```

use std::path::{Path, PathBuf};

use crate::{APP_DIR_NAME, APP_DIR_NAME_LINUX, DATA_DIR_ENV};

/// All locations inside one VoxType data directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    /// Derive the layout from a data root. Nothing is created until
    /// [`AppPaths::ensure_layout`] is called.
    pub fn from_root(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn config_file(&self) -> PathBuf {
        self.root.join("config.toml")
    }

    pub fn database_dir(&self) -> PathBuf {
        self.root.join("database")
    }

    pub fn database_file(&self) -> PathBuf {
        self.database_dir().join("voxtype.db")
    }

    pub fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    /// Installed ASR models: `models/asr/<model id>/`.
    pub fn models_asr_dir(&self) -> PathBuf {
        self.models_dir().join("asr")
    }

    /// Shared engine resources (VAD, paragraphing, language ID).
    pub fn models_shared_dir(&self) -> PathBuf {
        self.models_dir().join("shared")
    }

    /// Temporary download files. Only the model manager touches this directory.
    pub fn downloads_dir(&self) -> PathBuf {
        self.models_dir().join("downloads")
    }

    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// Create the directory tree if it does not exist yet.
    pub fn ensure_layout(&self) -> std::io::Result<()> {
        for dir in [
            self.root.clone(),
            self.database_dir(),
            self.models_asr_dir(),
            self.models_shared_dir(),
            self.downloads_dir(),
            self.logs_dir(),
            self.cache_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

/// Default per-user data directory of the current platform.
///
/// - Windows: `%APPDATA%/VoxType`
/// - macOS: `~/Library/Application Support/VoxType`
/// - Linux: `$XDG_DATA_HOME/voxtype` (or `~/.local/share/voxtype`)
pub fn default_data_root() -> Option<PathBuf> {
    let base = dirs::data_dir()?;
    let name = if cfg!(any(target_os = "windows", target_os = "macos")) {
        APP_DIR_NAME
    } else {
        APP_DIR_NAME_LINUX
    };
    Some(base.join(name))
}

/// Resolve the data root for the current process.
///
/// `override_root` wins when given (CLI flag, tests); otherwise the
/// `VOXTYPE_DATA_DIR` environment variable is honoured; otherwise the platform
/// default is used.
pub fn resolve_data_root(override_root: Option<&Path>) -> Option<PathBuf> {
    if let Some(root) = override_root {
        return Some(root.to_path_buf());
    }
    if let Some(value) = std::env::var_os(DATA_DIR_ENV)
        && !value.is_empty()
    {
        return Some(PathBuf::from(value));
    }
    default_data_root()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_matches_the_documented_structure() {
        let p = AppPaths::from_root("/data/VoxType");
        assert_eq!(p.config_file(), PathBuf::from("/data/VoxType/config.toml"));
        assert_eq!(
            p.database_file(),
            PathBuf::from("/data/VoxType/database/voxtype.db")
        );
        assert_eq!(
            p.models_asr_dir(),
            PathBuf::from("/data/VoxType/models/asr")
        );
        assert_eq!(
            p.models_shared_dir(),
            PathBuf::from("/data/VoxType/models/shared")
        );
        assert_eq!(
            p.downloads_dir(),
            PathBuf::from("/data/VoxType/models/downloads")
        );
        assert_eq!(p.logs_dir(), PathBuf::from("/data/VoxType/logs"));
        assert_eq!(p.cache_dir(), PathBuf::from("/data/VoxType/cache"));
    }

    #[test]
    fn ensure_layout_creates_every_directory() {
        let base = std::env::temp_dir().join(format!(
            "voxtype-core-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let p = AppPaths::from_root(&base);
        p.ensure_layout().unwrap();
        for dir in [
            p.database_dir(),
            p.models_asr_dir(),
            p.models_shared_dir(),
            p.downloads_dir(),
            p.logs_dir(),
            p.cache_dir(),
        ] {
            assert!(dir.is_dir(), "{} should exist", dir.display());
        }
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn explicit_override_wins() {
        let root = resolve_data_root(Some(Path::new("/tmp/voxtype-explicit"))).unwrap();
        assert_eq!(root, PathBuf::from("/tmp/voxtype-explicit"));
    }
}
