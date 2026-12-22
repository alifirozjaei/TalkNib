//! Fallback backend for platforms without an injector implementation.

use crate::{
    InjectionCapabilities, InjectionError, InjectionMethod, InsertOptions, InsertReport,
    PermissionState, TargetContext, TextInjector,
};

/// Reports no capabilities; every operation fails with `Unsupported`.
pub struct UnsupportedInjector;

impl UnsupportedInjector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for UnsupportedInjector {
    fn default() -> Self {
        Self::new()
    }
}

impl TextInjector for UnsupportedInjector {
    fn name(&self) -> &'static str {
        "unsupported"
    }

    fn capabilities(&self) -> InjectionCapabilities {
        InjectionCapabilities {
            native_unicode_typing: false,
            clipboard_paste: false,
            replace_owned_text: false,
            target_capture: false,
        }
    }

    fn check_permissions(&self) -> PermissionState {
        PermissionState::NotRequired
    }

    fn request_permissions(&self) -> PermissionState {
        PermissionState::NotRequired
    }

    fn capture_target(&self) -> Result<TargetContext, InjectionError> {
        Err(InjectionError::Unsupported("target capture"))
    }

    fn insert_text(
        &self,
        _target: &TargetContext,
        _text: &str,
        _options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        Err(InjectionError::Unsupported("text injection"))
    }

    fn paste_text(
        &self,
        _target: &TargetContext,
        _text: &str,
        _options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        let _ = InjectionMethod::Clipboard;
        Err(InjectionError::Unsupported("clipboard paste"))
    }
}
