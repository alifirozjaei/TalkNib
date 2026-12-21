//! Core application paths and shared types for VoxType.
//!
//! Everything that is not audio, ASR, storage or platform glue lives here so the
//! other crates can agree on where VoxType keeps its files.

pub mod paths;

pub use paths::{AppPaths, default_data_root, resolve_data_root};

/// Name used for the data directory on Windows and macOS (`%APPDATA%/VoxType`,
/// `~/Library/Application Support/VoxType`).
pub const APP_DIR_NAME: &str = "VoxType";

/// Name used for the data directory on Linux (`$XDG_DATA_HOME/voxtype`).
pub const APP_DIR_NAME_LINUX: &str = "voxtype";

/// Name of the environment variable that overrides the data directory.
///
/// Used by tests, portable installations and the prototype so a run never touches
/// the user's real configuration.
pub const DATA_DIR_ENV: &str = "VOXTYPE_DATA_DIR";
