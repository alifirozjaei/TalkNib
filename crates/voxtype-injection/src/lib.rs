//! Native text injection into other applications.
//!
//! The core talks to the platform through [`TextInjector`]. Capabilities differ
//! per platform and are discovered with [`TextInjector::capabilities`] instead
//! of being assumed.
//!
//! # Platform backends
//!
//! * **macOS** (`macos`): CoreGraphics keyboard events for native Unicode typing
//!   and for the paste shortcut, `NSPasteboard` for the clipboard fallback with
//!   full multi-item snapshot and restoration, `NSWorkspace` for target capture
//!   and focus verification.
//! * **Windows** (`windows`): `SendInput` with `KEYEVENTF_UNICODE` for native
//!   Unicode typing, Win32 clipboard APIs for the paste fallback, foreground
//!   window capture.
//! * **Linux X11**: capture the active window and paste UTF-8 via the clipboard.
//! * **Other platforms**: [`UnsupportedInjector`] reports no
//!   capabilities and returns [`InjectionError::Unsupported`].
//!
//! # Insertion guarantees
//!
//! Success of [`TextInjector::insert_text`] means the platform accepted the
//! events (and, for the clipboard path, the paste shortcut was posted and the
//! clipboard was restored). No input API can prove that the target application
//! actually kept the text; the compatibility matrix in
//! `docs/platform-support.md` records what was tested where.
//!
//! `replace_owned_text` is not supported by either platform backend: neither
//! macOS nor Windows offers a reliable way to select and replace exactly the
//! text a third-party app inserted earlier. Callers must use the overlay /
//! committed-segment strategy described in `docs/architecture.md`.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
mod unsupported;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(target_os = "macos")]
pub use macos::MacOsInjector;
pub use unsupported::UnsupportedInjector;
#[cfg(target_os = "windows")]
pub use windows::WindowsInjector;

/// How text should be inserted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InjectionMethod {
    /// Pick the best available method for the platform and text.
    Auto,
    /// Synthesize Unicode keyboard input directly; never touches the clipboard.
    Native,
    /// Put the text on the clipboard, synthesize the paste shortcut and restore
    /// the previous clipboard contents when safe.
    Clipboard,
}

/// Permission state of the process for the platform's injection facilities.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PermissionState {
    Granted,
    Denied,
    NotRequired,
    Unknown,
}

/// What the current platform backend can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InjectionCapabilities {
    /// Direct Unicode typing without touching the clipboard.
    pub native_unicode_typing: bool,
    /// Clipboard write + paste shortcut + clipboard restoration.
    pub clipboard_paste: bool,
    /// Safe replacement of text previously inserted by VoxType.
    pub replace_owned_text: bool,
    /// Detecting and verifying the target application.
    pub target_capture: bool,
}

/// Platform-specific target handle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformTarget {
    MacOs {
        pid: i32,
    },
    Windows {
        hwnd: isize,
        pid: u32,
    },
    #[cfg(target_os = "linux")]
    X11 {
        window: u32,
    },
    None,
}

/// Snapshot of the application that was focused when recording started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetContext {
    /// Human readable application name.
    pub app_name: Option<String>,
    /// macOS bundle identifier or Windows executable name when available.
    pub bundle_id: Option<String>,
    /// Process id of the target application (0 when unknown).
    pub pid: u32,
    /// Platform handle used to verify the target before inserting.
    pub platform: PlatformTarget,
    /// Capture time (Unix milliseconds).
    pub captured_at_ms: u64,
}

impl TargetContext {
    /// `true` if this context was produced by a real platform backend.
    pub fn is_real(&self) -> bool {
        !matches!(self.platform, PlatformTarget::None)
    }
}

/// Options of a single insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertOptions {
    pub method: InjectionMethod,
    /// Clipboard path: restore the previous clipboard contents after pasting
    /// when nothing else changed the clipboard in the meantime.
    pub restore_clipboard: bool,
    /// Clipboard path: how long to wait for the target to consume the paste
    /// before restoring the clipboard. This is the configurable restoration
    /// timeout; very large values are clamped by the backend.
    pub paste_settle_ms: u64,
    /// Refuse to insert unless the captured target application is still the
    /// frontmost application.
    pub require_same_target: bool,
}

impl Default for InsertOptions {
    fn default() -> Self {
        Self {
            method: InjectionMethod::Auto,
            restore_clipboard: true,
            paste_settle_ms: 150,
            require_same_target: true,
        }
    }
}

/// Outcome of a successful insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InsertReport {
    /// The method that actually performed the insertion (`Native` or `Clipboard`).
    pub method_used: InjectionMethod,
    /// Number of Unicode scalar values submitted.
    pub inserted_chars: usize,
    /// Whether the target was verified as the frontmost application.
    pub target_matched: bool,
    /// Clipboard path: `Some(true)` when the previous clipboard was restored,
    /// `Some(false)` when it was left alone (changed elsewhere, not requested,
    /// or restoration failed).
    pub clipboard_restored: Option<bool>,
    /// Non-fatal notes, e.g. why the clipboard was not restored.
    pub warnings: Vec<String>,
}

/// Errors of the injection layer.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InjectionError {
    #[error("accessibility or event-posting permission is not granted")]
    PermissionDenied,
    #[error("no target application is available")]
    NoTarget,
    #[error("the frontmost application changed (expected {expected}, found {actual})")]
    TargetChanged { expected: String, actual: String },
    #[error("the clipboard is not available: {0}")]
    ClipboardUnavailable(String),
    #[error("the paste shortcut could not be sent: {0}")]
    PasteFailed(String),
    #[error("native text input failed: {0}")]
    NativeInputFailed(String),
    #[error("not supported on this platform: {0}")]
    Unsupported(&'static str),
    #[error("text injection failed: {0}")]
    Other(String),
}

/// Platform text injection backend.
pub trait TextInjector: Send + Sync {
    /// Short backend name, e.g. `"macos"`.
    fn name(&self) -> &'static str;

    fn capabilities(&self) -> InjectionCapabilities;

    /// Check whether the process may inject text. Never prompts.
    fn check_permissions(&self) -> PermissionState;

    /// Ask the operating system for the required permissions (may show a system
    /// prompt). Returns the state after the request; the user may still have to
    /// confirm in System Settings.
    fn request_permissions(&self) -> PermissionState;

    /// Capture the application that is focused right now.
    fn capture_target(&self) -> Result<TargetContext, InjectionError>;

    /// Insert `text` into the captured `target` (or the frontmost application
    /// when the target check is disabled).
    fn insert_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError>;

    /// Clipboard-only insertion path. Exposed so callers can force the fallback.
    fn paste_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError>;

    /// Replace text that VoxType inserted earlier. Backends without a reliable
    /// ownership mechanism must keep the default implementation.
    fn replace_owned_text(
        &self,
        target: &TargetContext,
        owned: &str,
        replacement: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        let _ = (target, owned, replacement, options);
        Err(InjectionError::Unsupported("replace_owned_text"))
    }
}

/// The text injector of the current platform.
pub fn platform_injector() -> Arc<dyn TextInjector> {
    #[cfg(target_os = "macos")]
    {
        Arc::new(MacOsInjector::new())
    }
    #[cfg(target_os = "windows")]
    {
        Arc::new(WindowsInjector::new())
    }
    #[cfg(target_os = "linux")]
    {
        Arc::new(linux::LinuxInjector)
    }
    #[cfg(not(any(target_os = "macos", target_os = "windows", target_os = "linux")))]
    {
        Arc::new(UnsupportedInjector::new())
    }
}

/// Current Unix time in milliseconds.
pub fn now_unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Shared helper: normalize text before native typing.
///
/// Converts lone `\r` line endings to `\n` so backends only handle one newline
/// form. The text itself (Unicode, RTL markers, ZWJ emoji) is never altered.
pub(crate) fn normalize_newlines(text: &str) -> std::borrow::Cow<'_, str> {
    if text.contains('\r') {
        std::borrow::Cow::Owned(text.replace("\r\n", "\n").replace('\r', "\n"))
    } else {
        std::borrow::Cow::Borrowed(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unsupported_backend_reports_no_capabilities_and_errors() {
        let injector = UnsupportedInjector::new();
        let caps = injector.capabilities();
        assert!(!caps.native_unicode_typing);
        assert!(!caps.clipboard_paste);
        assert!(!caps.replace_owned_text);
        assert!(!caps.target_capture);
        assert_eq!(injector.check_permissions(), PermissionState::NotRequired);
        assert_eq!(
            injector.capture_target().unwrap_err(),
            InjectionError::Unsupported("target capture")
        );
        let target = TargetContext {
            app_name: None,
            bundle_id: None,
            pid: 0,
            platform: PlatformTarget::None,
            captured_at_ms: 0,
        };
        assert_eq!(
            injector
                .insert_text(&target, "hello", &InsertOptions::default())
                .unwrap_err(),
            InjectionError::Unsupported("text injection")
        );
    }

    #[test]
    fn default_options_restore_clipboard_and_verify_target() {
        let options = InsertOptions::default();
        assert_eq!(options.method, InjectionMethod::Auto);
        assert!(options.restore_clipboard);
        assert!(options.require_same_target);
        assert!(options.paste_settle_ms > 0);
    }

    #[test]
    fn newline_normalization_only_touches_carriage_returns() {
        assert_eq!(normalize_newlines("a\r\nb\rc\n"), "a\nb\nc\n");
        assert_eq!(normalize_newlines("سلام دنیا\nline"), "سلام دنیا\nline");
        assert!(matches!(
            normalize_newlines("plain"),
            std::borrow::Cow::Borrowed(_)
        ));
    }

    #[test]
    fn platform_injector_constructs() {
        let injector = platform_injector();
        let _ = injector.capabilities();
        assert!(!injector.name().is_empty());
    }
}
