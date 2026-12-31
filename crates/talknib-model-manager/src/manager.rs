//! Model installation, verification, deletion and storage management.
//!
//! # On-disk layout (below `models/`)
//!
//! ```text
//! asr/<model id>/model.tzf            installed recognizer (uncompressed)
//! asr/<model id>/.talknib-installed.json
//! shared/silero_vad.onnx              required by every model
//! shared/tinypar.tpar                 optional paragraph formatter
//! shared/tinylid.bin                  optional language identifier
//! shared/.talknib-installed-<id>.json
//! downloads/<archive>.part            resumable partial downloads
//! ```
//!
//! # Safety rules
//!
//! * Downloads go to `downloads/*.part`; the SHA-256 of the archive is verified
//!   before anything is unpacked.
//! * Unpacking writes to a staging path; the installed file is replaced with a
//!   rename only after the unpacked size was verified. A failed download or a
//!   corrupt archive never touches an installed model.
//! * An active (default) model cannot be deleted, and nothing can be deleted
//!   while its own installation is in progress.
//! * Shared resources are installed once and reused by every model.

use std::collections::HashSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::archive;
use crate::catalog::{ModelCatalog, ModelEntry, SharedResource};

/// Marker file inside an installed model directory.
pub const MARKER_FILE: &str = ".talknib-installed.json";
/// Prefix of marker files inside the shared resources directory.
pub const SHARED_MARKER_PREFIX: &str = ".talknib-installed-";

const READ_BUFFER: usize = 64 * 1024;

/// Lifecycle state of a model (PRD §6.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModelState {
    NotInstalled,
    Downloading {
        downloaded: u64,
        total: u64,
    },
    Paused {
        downloaded: u64,
        total: u64,
    },
    Verifying,
    Installing,
    Installed,
    /// Reserved for the engine/session layer.
    Loading,
    /// Reserved for the engine/session layer.
    Loaded,
    Failed {
        message: String,
    },
    UpdateAvailable {
        installed_version: String,
    },
}

impl ModelState {
    /// `true` when the model files are present and usable.
    pub fn is_installed(&self) -> bool {
        matches!(
            self,
            ModelState::Installed | ModelState::Loaded | ModelState::UpdateAvailable { .. }
        )
    }
}

/// Progress reported while installing a model or a shared resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallProgress {
    Downloading {
        id: String,
        downloaded: u64,
        total: u64,
    },
    Verifying {
        id: String,
    },
    Installing {
        id: String,
    },
    Installed {
        id: String,
    },
}

impl InstallProgress {
    /// Id of the artifact (model or shared resource) this progress refers to.
    pub fn artifact_id(&self) -> &str {
        match self {
            InstallProgress::Downloading { id, .. }
            | InstallProgress::Verifying { id }
            | InstallProgress::Installing { id }
            | InstallProgress::Installed { id } => id,
        }
    }

    /// The model state this progress corresponds to.
    pub fn state(&self) -> ModelState {
        match self {
            InstallProgress::Downloading {
                downloaded, total, ..
            } => ModelState::Downloading {
                downloaded: *downloaded,
                total: *total,
            },
            InstallProgress::Verifying { .. } => ModelState::Verifying,
            InstallProgress::Installing { .. } => ModelState::Installing,
            InstallProgress::Installed { .. } => ModelState::Installed,
        }
    }
}

/// What the progress callback asks the installer to do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ControlAction {
    Continue,
    /// Stop transferring; the partial file is kept so the next install resumes.
    Pause,
    /// Stop and discard the partial file.
    Cancel,
}

/// Result of an install call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InstallOutcome {
    Installed,
    Paused { downloaded: u64, total: u64 },
}

/// Record written after a verified installation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct InstalledMarker {
    pub id: String,
    pub manifest_version: String,
    /// SHA-256 of the archive that was verified against the manifest.
    pub archive_sha256: String,
    /// SHA-256 of the installed (unpacked) file.
    pub installed_sha256: String,
    pub installed_size: u64,
    /// Unix timestamp in seconds.
    pub installed_at: u64,
}

/// Result of re-verifying an installed artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyReport {
    pub ok: bool,
    pub expected_installed_sha256: String,
    pub actual_installed_sha256: String,
    pub expected_size: u64,
    pub actual_size: u64,
}

/// Disk usage summary.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct StorageUsage {
    pub models_bytes: u64,
    pub shared_bytes: u64,
    pub downloads_bytes: u64,
}

impl StorageUsage {
    pub fn total_bytes(&self) -> u64 {
        self.models_bytes + self.shared_bytes + self.downloads_bytes
    }
}

/// Typed model manager errors.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ModelError {
    #[error("unknown model: {0}")]
    UnknownModel(String),
    #[error("unknown shared resource: {0}")]
    UnknownShared(String),
    #[error("invalid manifest: {0}")]
    Manifest(String),
    #[error("already in progress: {0}")]
    AlreadyInProgress(String),
    #[error("model is active and cannot be deleted: {0}")]
    ModelInUse(String),
    #[error("not installed: {0}")]
    NotInstalled(String),
    #[error("network error: {0}")]
    Http(String),
    #[error("download incomplete: got {downloaded} of {expected} bytes")]
    Incomplete { downloaded: u64, expected: u64 },
    #[error("checksum mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("size mismatch: expected {expected} bytes, got {actual}")]
    SizeMismatch { expected: u64, actual: u64 },
    #[error("cannot unpack archive: {0}")]
    Archive(String),
    #[error("file system error: {0}")]
    Io(String),
    #[error("installation cancelled")]
    Cancelled,
}

impl From<std::io::Error> for ModelError {
    fn from(e: std::io::Error) -> Self {
        ModelError::Io(e.to_string())
    }
}

/// Progress callback type.
pub type ProgressFn<'a> = &'a mut dyn FnMut(InstallProgress) -> ControlAction;

/// Model catalog operations on a `models/` directory.
pub struct ModelManager {
    catalog: Arc<ModelCatalog>,
    models_dir: PathBuf,
    active: RwLock<Option<String>>,
    in_progress: Mutex<HashSet<String>>,
}

impl ModelManager {
    pub fn new(catalog: Arc<ModelCatalog>, models_dir: impl Into<PathBuf>) -> Self {
        Self {
            catalog,
            models_dir: models_dir.into(),
            active: RwLock::new(None),
            in_progress: Mutex::new(HashSet::new()),
        }
    }

    pub fn catalog(&self) -> &Arc<ModelCatalog> {
        &self.catalog
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    pub fn asr_dir(&self) -> PathBuf {
        self.models_dir.join("asr")
    }

    pub fn model_dir(&self, id: &str) -> PathBuf {
        self.asr_dir().join(id)
    }

    /// Path of the installed model file (the file does not have to exist).
    pub fn model_file(&self, id: &str) -> Option<PathBuf> {
        let entry = self.catalog.model(id)?;
        Some(self.model_dir(id).join(&entry.installed_filename))
    }

    pub fn shared_dir(&self) -> PathBuf {
        self.models_dir.join("shared")
    }

    /// Path of an installed shared resource file.
    pub fn shared_file(&self, shared_id: &str) -> Option<PathBuf> {
        let entry = self.catalog.shared(shared_id)?;
        Some(self.shared_dir().join(&entry.installed_filename))
    }

    pub fn downloads_dir(&self) -> PathBuf {
        self.models_dir.join("downloads")
    }

    fn part_path(&self, archive_filename: &str) -> PathBuf {
        self.downloads_dir()
            .join(format!("{archive_filename}.part"))
    }

    fn shared_marker_path(&self, id: &str) -> PathBuf {
        self.shared_dir()
            .join(format!("{SHARED_MARKER_PREFIX}{id}.json"))
    }

    // -- state -------------------------------------------------------------

    /// Current state of a catalog model, derived from the files on disk.
    pub fn state(&self, id: &str) -> Result<ModelState, ModelError> {
        let entry = self
            .catalog
            .model(id)
            .ok_or_else(|| ModelError::UnknownModel(id.to_string()))?;
        let marker = self.installed_marker(id);
        if let Some(marker) = marker {
            let file = self.model_dir(id).join(&entry.installed_filename);
            let file_ok = fs::metadata(&file)
                .map(|m| m.is_file() && m.len() == entry.installed_size)
                .unwrap_or(false);
            if file_ok && marker.installed_size == entry.installed_size {
                if marker.archive_sha256 == entry.sha256 && marker.manifest_version == entry.version
                {
                    return Ok(ModelState::Installed);
                }
                return Ok(ModelState::UpdateAvailable {
                    installed_version: marker.manifest_version,
                });
            }
        }
        let part = self.part_path(&entry.filename);
        if let Ok(meta) = fs::metadata(&part)
            && meta.is_file()
            && meta.len() > 0
            && meta.len() <= entry.download_size
        {
            return Ok(ModelState::Paused {
                downloaded: meta.len(),
                total: entry.download_size,
            });
        }
        Ok(ModelState::NotInstalled)
    }

    /// Marker of an installed model, if it parses.
    pub fn installed_marker(&self, id: &str) -> Option<InstalledMarker> {
        read_marker(&self.model_dir(id).join(MARKER_FILE))
    }

    /// Marker of an installed shared resource, if it parses.
    pub fn shared_marker(&self, shared_id: &str) -> Option<InstalledMarker> {
        read_marker(&self.shared_marker_path(shared_id))
    }

    fn shared_is_current(&self, entry: &SharedResource) -> bool {
        let Some(marker) = self.shared_marker(&entry.id) else {
            return false;
        };
        let file = self.shared_dir().join(&entry.installed_filename);
        let file_ok = fs::metadata(&file)
            .map(|m| m.is_file() && m.len() == entry.installed_size)
            .unwrap_or(false);
        file_ok
            && marker.archive_sha256 == entry.sha256
            && marker.installed_size == entry.installed_size
            && marker.manifest_version == entry.version
    }

    /// `true` when a shared resource is installed and matches the manifest.
    pub fn shared_is_installed(&self, shared_id: &str) -> bool {
        self.catalog
            .shared(shared_id)
            .map(|entry| self.shared_is_current(entry))
            .unwrap_or(false)
    }

    /// Bytes of a resumable partial download for a model (0 when none exists).
    pub fn partial_download_size(&self, id: &str) -> u64 {
        let Some(entry) = self.catalog.model(id) else {
            return 0;
        };
        fs::metadata(self.part_path(&entry.filename))
            .map(|m| m.len())
            .unwrap_or(0)
    }

    // -- active model --------------------------------------------------------

    /// Mark a model as the active one. Active models cannot be deleted.
    pub fn set_active_model(&self, id: Option<&str>) -> Result<(), ModelError> {
        match id {
            None => {
                *self.active.write().unwrap_or_else(PoisonError::into_inner) = None;
                Ok(())
            }
            Some(id) => {
                let state = self.state(id)?;
                if !state.is_installed() {
                    return Err(ModelError::NotInstalled(id.to_string()));
                }
                *self.active.write().unwrap_or_else(PoisonError::into_inner) = Some(id.to_string());
                Ok(())
            }
        }
    }

    pub fn active_model(&self) -> Option<String> {
        self.active
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    // -- install -------------------------------------------------------------

    fn begin(&self, key: &str) -> Result<InProgressGuard<'_>, ModelError> {
        let mut set = self
            .in_progress
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !set.insert(key.to_string()) {
            return Err(ModelError::AlreadyInProgress(key.to_string()));
        }
        Ok(InProgressGuard {
            set: &self.in_progress,
            key: key.to_string(),
        })
    }

    /// Install (or resume installing) a model and its required shared resources.
    ///
    /// The call blocks the calling thread; run it on a background thread (the UI
    /// thread must never call it directly). `progress` is invoked from the same
    /// thread and decides whether to continue, pause or cancel.
    pub fn install_model(
        &self,
        id: &str,
        progress: ProgressFn<'_>,
    ) -> Result<InstallOutcome, ModelError> {
        let entry = self
            .catalog
            .model(id)
            .cloned()
            .ok_or_else(|| ModelError::UnknownModel(id.to_string()))?;
        let _guard = self.begin(&format!("model:{id}"))?;

        // Required shared resources first (no-op when already current).
        for shared_id in &entry.requires {
            let shared = self.catalog.shared(shared_id).cloned().ok_or_else(|| {
                ModelError::Manifest(format!("missing shared resource {shared_id}"))
            })?;
            if let InstallOutcome::Paused { downloaded, total } =
                self.install_shared_locked(&shared, progress)?
            {
                return Ok(InstallOutcome::Paused { downloaded, total });
            }
        }

        if self.state(id)? == ModelState::Installed {
            let _ = progress(InstallProgress::Installed { id: id.to_string() });
            return Ok(InstallOutcome::Installed);
        }

        let part = self.part_path(&entry.filename);
        match self.fetch_to_part(
            &entry.id,
            &entry.download_url,
            &entry.sha256,
            entry.download_size,
            &part,
            progress,
        )? {
            FetchOutcome::Ready => {}
            FetchOutcome::Paused { downloaded, total } => {
                return Ok(InstallOutcome::Paused { downloaded, total });
            }
            FetchOutcome::Cancelled => return Err(ModelError::Cancelled),
        }

        self.install_model_archive(&entry, &part, progress)?;
        let _ = progress(InstallProgress::Installed { id: id.to_string() });
        Ok(InstallOutcome::Installed)
    }

    /// Install (or resume installing) one shared resource.
    pub fn install_shared(
        &self,
        id: &str,
        progress: ProgressFn<'_>,
    ) -> Result<InstallOutcome, ModelError> {
        let entry = self
            .catalog
            .shared(id)
            .cloned()
            .ok_or_else(|| ModelError::UnknownShared(id.to_string()))?;
        self.install_shared_locked(&entry, progress)
    }

    fn install_shared_locked(
        &self,
        entry: &SharedResource,
        progress: ProgressFn<'_>,
    ) -> Result<InstallOutcome, ModelError> {
        let _guard = self.begin(&format!("shared:{}", entry.id))?;
        if self.shared_is_current(entry) {
            return Ok(InstallOutcome::Installed);
        }
        let part = self.part_path(&entry.filename);
        match self.fetch_to_part(
            &entry.id,
            &entry.download_url,
            &entry.sha256,
            entry.download_size,
            &part,
            progress,
        )? {
            FetchOutcome::Ready => {}
            FetchOutcome::Paused { downloaded, total } => {
                return Ok(InstallOutcome::Paused { downloaded, total });
            }
            FetchOutcome::Cancelled => return Err(ModelError::Cancelled),
        }
        self.install_shared_archive(entry, &part, progress)?;
        let _ = progress(InstallProgress::Installed {
            id: entry.id.clone(),
        });
        Ok(InstallOutcome::Installed)
    }

    /// Download (or resume) one archive into `part_path` and verify its SHA-256.
    fn fetch_to_part(
        &self,
        id: &str,
        url: &str,
        expected_sha256: &str,
        total_size: u64,
        part_path: &Path,
        progress: ProgressFn<'_>,
    ) -> Result<FetchOutcome, ModelError> {
        if let Some(parent) = part_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let mut existing = fs::metadata(part_path).map(|m| m.len()).unwrap_or(0);
        if existing > total_size {
            // Leftover from a different manifest version: cannot be resumed.
            let _ = fs::remove_file(part_path);
            existing = 0;
        }
        if existing == total_size {
            // A previous run paused right at the end: nothing left to download.
            let (sha, _) = archive::sha256_file(part_path)?;
            if sha == expected_sha256 {
                let _ = progress(InstallProgress::Verifying { id: id.to_string() });
                return Ok(FetchOutcome::Ready);
            }
            let _ = fs::remove_file(part_path);
            existing = 0;
        }

        let mut hasher = Sha256::new();
        if existing > 0 {
            let mut prefix = File::open(part_path)?;
            let mut buf = [0u8; READ_BUFFER];
            loop {
                let n = prefix.read(&mut buf)?;
                if n == 0 {
                    break;
                }
                hasher.update(&buf[..n]);
            }
        }

        let agent = crate::http::agent();
        let mut request = agent.get(url);
        if existing > 0 {
            request = request.header("Range", format!("bytes={existing}-"));
        }
        let mut response = request
            .call()
            .map_err(|e| ModelError::Http(format!("{url}: {e}")))?;
        let status = response.status().as_u16();

        // 206 Partial Content: append to the partial file and keep the prefix
        // hash. Anything else (200 after a Range request): start over.
        let (mut file, mut hasher, mut downloaded) = if existing > 0 && status == 206 {
            let file = OpenOptions::new().append(true).open(part_path)?;
            (file, hasher, existing)
        } else {
            let file = File::create(part_path)?;
            (file, Sha256::new(), 0u64)
        };

        let mut reader = response.body_mut().as_reader();
        let mut buf = [0u8; READ_BUFFER];
        loop {
            let n = match reader.read(&mut buf) {
                Ok(n) => n,
                Err(e) => {
                    // Keep the partial file: the next attempt resumes from here.
                    let _ = file.flush();
                    return Err(ModelError::Http(format!("{url}: read failed: {e}")));
                }
            };
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            downloaded += n as u64;
            if downloaded > total_size {
                drop(file);
                let _ = fs::remove_file(part_path);
                return Err(ModelError::SizeMismatch {
                    expected: total_size,
                    actual: downloaded,
                });
            }
            match progress(InstallProgress::Downloading {
                id: id.to_string(),
                downloaded,
                total: total_size,
            }) {
                ControlAction::Continue => {}
                ControlAction::Pause => {
                    let _ = file.flush();
                    let _ = file.sync_all();
                    return Ok(FetchOutcome::Paused {
                        downloaded,
                        total: total_size,
                    });
                }
                ControlAction::Cancel => {
                    drop(file);
                    let _ = fs::remove_file(part_path);
                    return Ok(FetchOutcome::Cancelled);
                }
            }
        }

        let _ = file.flush();
        let _ = file.sync_all();
        drop(file);

        if downloaded != total_size {
            // Connection ended early. The partial file stays for a resume.
            return Err(ModelError::Incomplete {
                downloaded,
                expected: total_size,
            });
        }

        let _ = progress(InstallProgress::Verifying { id: id.to_string() });
        let actual = archive::hex(&hasher.finalize());
        if actual != expected_sha256 {
            let _ = fs::remove_file(part_path);
            return Err(ModelError::ChecksumMismatch {
                expected: expected_sha256.to_string(),
                actual,
            });
        }
        Ok(FetchOutcome::Ready)
    }

    /// Unpack a verified archive into the model directory and swap it in.
    fn install_model_archive(
        &self,
        entry: &ModelEntry,
        part: &Path,
        progress: ProgressFn<'_>,
    ) -> Result<(), ModelError> {
        let _ = progress(InstallProgress::Installing {
            id: entry.id.clone(),
        });
        let asr_dir = self.asr_dir();
        fs::create_dir_all(&asr_dir)?;
        let pid = std::process::id();
        let staging = asr_dir.join(format!(".staging-{}-{pid}", entry.id));
        if staging.exists() {
            fs::remove_dir_all(&staging)?;
        }
        fs::create_dir_all(&staging)?;

        let staged_file = staging.join(&entry.installed_filename);
        let unpacked = match archive::unpack_gzip_to_file(part, &staged_file) {
            Ok(u) => u,
            Err(e) => {
                let _ = fs::remove_dir_all(&staging);
                let _ = fs::remove_file(part);
                return Err(ModelError::Archive(format!("{}: {e}", entry.filename)));
            }
        };
        if unpacked.size != entry.installed_size {
            let _ = fs::remove_dir_all(&staging);
            let _ = fs::remove_file(part);
            return Err(ModelError::SizeMismatch {
                expected: entry.installed_size,
                actual: unpacked.size,
            });
        }
        let marker = InstalledMarker {
            id: entry.id.clone(),
            manifest_version: entry.version.clone(),
            archive_sha256: entry.sha256.clone(),
            installed_sha256: unpacked.sha256,
            installed_size: unpacked.size,
            installed_at: now_unix(),
        };
        if let Err(e) = write_marker(&staging.join(MARKER_FILE), &marker) {
            let _ = fs::remove_dir_all(&staging);
            return Err(e);
        }

        // Swap: the previously installed model stays intact until the new one
        // is fully written; it is restored if the final rename fails.
        let target = self.model_dir(&entry.id);
        let backup = asr_dir.join(format!(".old-{}-{pid}", entry.id));
        if backup.exists() {
            fs::remove_dir_all(&backup)?;
        }
        let had_old = target.exists();
        if had_old {
            fs::rename(&target, &backup)?;
        }
        if let Err(e) = fs::rename(&staging, &target) {
            if had_old {
                let _ = fs::rename(&backup, &target);
            }
            let _ = fs::remove_dir_all(&staging);
            return Err(ModelError::Io(format!("cannot move model into place: {e}")));
        }
        if had_old {
            let _ = fs::remove_dir_all(&backup);
        }
        let _ = fs::remove_file(part);
        Ok(())
    }

    /// Unpack a verified archive into the shared resources directory.
    fn install_shared_archive(
        &self,
        entry: &SharedResource,
        part: &Path,
        progress: ProgressFn<'_>,
    ) -> Result<(), ModelError> {
        let _ = progress(InstallProgress::Installing {
            id: entry.id.clone(),
        });
        let shared_dir = self.shared_dir();
        fs::create_dir_all(&shared_dir)?;
        let pid = std::process::id();
        let staging = shared_dir.join(format!(".staging-{}-{pid}", entry.id));
        let unpacked = match archive::unpack_gzip_to_file(part, &staging) {
            Ok(u) => u,
            Err(e) => {
                let _ = fs::remove_file(&staging);
                let _ = fs::remove_file(part);
                return Err(ModelError::Archive(format!("{}: {e}", entry.filename)));
            }
        };
        if unpacked.size != entry.installed_size {
            let _ = fs::remove_file(&staging);
            let _ = fs::remove_file(part);
            return Err(ModelError::SizeMismatch {
                expected: entry.installed_size,
                actual: unpacked.size,
            });
        }

        let target = shared_dir.join(&entry.installed_filename);
        let backup = shared_dir.join(format!(".old-{}-{pid}", entry.id));
        if backup.exists() {
            let _ = fs::remove_file(&backup);
        }
        let had_old = target.exists();
        if had_old {
            fs::rename(&target, &backup)?;
        }
        if let Err(e) = fs::rename(&staging, &target) {
            if had_old {
                let _ = fs::rename(&backup, &target);
            }
            let _ = fs::remove_file(&staging);
            return Err(ModelError::Io(format!(
                "cannot move shared resource into place: {e}"
            )));
        }
        if had_old {
            let _ = fs::remove_file(&backup);
        }

        let marker = InstalledMarker {
            id: entry.id.clone(),
            manifest_version: entry.version.clone(),
            archive_sha256: entry.sha256.clone(),
            installed_sha256: unpacked.sha256,
            installed_size: unpacked.size,
            installed_at: now_unix(),
        };
        write_marker(&self.shared_marker_path(&entry.id), &marker)?;
        let _ = fs::remove_file(part);
        Ok(())
    }

    // -- verify --------------------------------------------------------------

    /// Re-hash the installed model file and compare it with the marker and the manifest.
    pub fn verify_model(&self, id: &str) -> Result<VerifyReport, ModelError> {
        let entry = self
            .catalog
            .model(id)
            .ok_or_else(|| ModelError::UnknownModel(id.to_string()))?;
        let marker = self
            .installed_marker(id)
            .ok_or_else(|| ModelError::NotInstalled(id.to_string()))?;
        let file = self.model_dir(id).join(&entry.installed_filename);
        if !file.is_file() {
            return Err(ModelError::NotInstalled(id.to_string()));
        }
        let (actual_sha, actual_size) = archive::sha256_file(&file)?;
        let ok = actual_sha == marker.installed_sha256
            && actual_size == marker.installed_size
            && actual_size == entry.installed_size
            && marker.archive_sha256 == entry.sha256
            && marker.installed_size == entry.installed_size;
        Ok(VerifyReport {
            ok,
            expected_installed_sha256: marker.installed_sha256,
            actual_installed_sha256: actual_sha,
            expected_size: entry.installed_size,
            actual_size,
        })
    }

    /// Re-hash an installed shared resource and compare it with its marker and the manifest.
    pub fn verify_shared(&self, shared_id: &str) -> Result<VerifyReport, ModelError> {
        let entry = self
            .catalog
            .shared(shared_id)
            .ok_or_else(|| ModelError::UnknownShared(shared_id.to_string()))?;
        let marker = self
            .shared_marker(shared_id)
            .ok_or_else(|| ModelError::NotInstalled(shared_id.to_string()))?;
        let file = self.shared_dir().join(&entry.installed_filename);
        if !file.is_file() {
            return Err(ModelError::NotInstalled(shared_id.to_string()));
        }
        let (actual_sha, actual_size) = archive::sha256_file(&file)?;
        let ok = actual_sha == marker.installed_sha256
            && actual_size == marker.installed_size
            && actual_size == entry.installed_size
            && marker.archive_sha256 == entry.sha256
            && marker.installed_size == entry.installed_size;
        Ok(VerifyReport {
            ok,
            expected_installed_sha256: marker.installed_sha256,
            actual_installed_sha256: actual_sha,
            expected_size: entry.installed_size,
            actual_size,
        })
    }

    // -- delete --------------------------------------------------------------

    /// Delete an installed model. The active model and a model being installed
    /// cannot be deleted.
    pub fn delete_model(&self, id: &str) -> Result<(), ModelError> {
        let entry = self
            .catalog
            .model(id)
            .ok_or_else(|| ModelError::UnknownModel(id.to_string()))?;
        if self.active_model().as_deref() == Some(id) {
            return Err(ModelError::ModelInUse(id.to_string()));
        }
        let _guard = self.begin(&format!("model:{id}"))?;
        let dir = self.model_dir(id);
        let part = self.part_path(&entry.filename);
        let had_dir = dir.exists();
        let had_part = part.is_file();
        if !had_dir && !had_part {
            return Err(ModelError::NotInstalled(id.to_string()));
        }
        if had_dir {
            // Remove the marker first so an interrupted delete never leaves a
            // directory that still looks installed.
            let _ = fs::remove_file(dir.join(MARKER_FILE));
            fs::remove_dir_all(&dir)?;
        }
        if had_part {
            let _ = fs::remove_file(&part);
        }
        Ok(())
    }

    /// Delete an installed shared resource and its marker.
    pub fn delete_shared(&self, shared_id: &str) -> Result<(), ModelError> {
        let entry = self
            .catalog
            .shared(shared_id)
            .ok_or_else(|| ModelError::UnknownShared(shared_id.to_string()))?;
        let _guard = self.begin(&format!("shared:{shared_id}"))?;
        let file = self.shared_dir().join(&entry.installed_filename);
        let marker = self.shared_marker_path(shared_id);
        let part = self.part_path(&entry.filename);
        let mut removed = false;
        if marker.is_file() {
            let _ = fs::remove_file(&marker);
            removed = true;
        }
        if file.is_file() {
            fs::remove_file(&file)?;
            removed = true;
        }
        if part.is_file() {
            let _ = fs::remove_file(&part);
            removed = true;
        }
        if !removed {
            return Err(ModelError::NotInstalled(shared_id.to_string()));
        }
        Ok(())
    }

    // -- storage -------------------------------------------------------------

    /// Bytes used by installed models, shared resources and partial downloads.
    pub fn storage_usage(&self) -> StorageUsage {
        StorageUsage {
            models_bytes: dir_size(&self.asr_dir())
                + dir_size(&self.models_dir.join("translation")),
            shared_bytes: dir_size(&self.shared_dir()),
            downloads_bytes: dir_size(&self.downloads_dir()),
        }
    }
}

struct InProgressGuard<'a> {
    set: &'a Mutex<HashSet<String>>,
    key: String,
}

impl Drop for InProgressGuard<'_> {
    fn drop(&mut self) {
        let mut set = self.set.lock().unwrap_or_else(PoisonError::into_inner);
        set.remove(&self.key);
    }
}

enum FetchOutcome {
    Ready,
    Paused { downloaded: u64, total: u64 },
    Cancelled,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn read_marker(path: &Path) -> Option<InstalledMarker> {
    let bytes = fs::read(path).ok()?;
    serde_json::from_slice(&bytes).ok()
}

fn write_marker(path: &Path, marker: &InstalledMarker) -> Result<(), ModelError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_vec_pretty(marker)
        .map_err(|e| ModelError::Io(format!("cannot serialize marker: {e}")))?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    fs::write(&tmp, &json)?;
    // Windows cannot rename over an existing file; replace explicitly.
    if path.exists() {
        let _ = fs::remove_file(path);
    }
    fs::rename(&tmp, path)?;
    Ok(())
}

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            total += dir_size(&entry.path());
        } else {
            total += meta.len();
        }
    }
    total
}
