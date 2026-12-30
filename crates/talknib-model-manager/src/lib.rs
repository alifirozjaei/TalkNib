//! Model catalog, verified downloads and installation for TalkNib.
//!
//! The model manager is independent of any ASR adapter: it only knows the
//! versioned manifest (`resources/model-manifest/manifest.json`) and where
//! installed files live. The engine adapter receives the installed files
//! through [`talknib_asr::ModelLoadRequest`].
//!
//! ```no_run
//! use std::sync::Arc;
//! use talknib_model_manager::{ControlAction, ModelCatalog, ModelManager};
//!
//! let catalog = Arc::new(ModelCatalog::embedded().unwrap());
//! let manager = ModelManager::new(catalog, "/tmp/talknib/models");
//! manager
//!     .install_model("tinyasr-en-fa", &mut |progress| {
//!         println!("{progress:?}");
//!         ControlAction::Continue
//!     })
//!     .unwrap();
//! ```

mod archive;
mod catalog;
mod http;
mod manager;
pub mod translation;

pub use archive::{hex, sha256_file, sha256_hex, unpack_gzip_to_file};
pub use catalog::{
    EMBEDDED_MANIFEST, EngineCompatibility, Manifest, ManifestSource, ModelCatalog, ModelEntry,
    SUPPORTED_SCHEMA_VERSION, SharedKind, SharedResource,
};
pub use manager::{
    ControlAction, InstallOutcome, InstallProgress, InstalledMarker, MARKER_FILE, ModelError,
    ModelManager, ModelState, ProgressFn, SHARED_MARKER_PREFIX, StorageUsage, VerifyReport,
};
