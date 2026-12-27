//! X11 paste backend. Wayland sessions use the in-app transcript instead of
//! treating the last focused XWayland window as the foreground application.
use crate::{
    InjectionCapabilities, InjectionError, InjectionMethod, InsertOptions, InsertReport,
    PermissionState, PlatformTarget, TargetContext, TextInjector, normalize_newlines, now_unix_ms,
};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::Duration;

pub struct LinuxInjector;

fn x11() -> bool {
    std::env::var_os("DISPLAY").is_some()
        && std::env::var_os("WAYLAND_DISPLAY").is_none()
        && std::env::var("XDG_SESSION_TYPE").as_deref() != Ok("wayland")
}

fn window_id(args: &[&str]) -> Result<u32, InjectionError> {
    let result = Command::new("/usr/bin/xdotool")
        .args(args)
        .output()
        .map_err(|e| InjectionError::Other(e.to_string()))?;
    if !result.status.success() {
        return Err(InjectionError::NoTarget);
    }
    String::from_utf8_lossy(&result.stdout)
        .trim()
        .parse()
        .ok()
        .filter(|id| *id != 0)
        .ok_or(InjectionError::NoTarget)
}

fn verify(target: &TargetContext) -> Result<(), InjectionError> {
    let PlatformTarget::X11 { window } = target.platform else {
        return Err(InjectionError::NoTarget);
    };
    let active = window_id(&["getactivewindow"])?;
    if window != active {
        return Err(InjectionError::TargetChanged {
            expected: window.to_string(),
            actual: active.to_string(),
        });
    }
    Ok(())
}

// Keep dictated text out of the process list and shell. xsel owns the selection
// in the background until another client replaces it.
fn clipboard(input: Option<&[u8]>) -> Result<Vec<u8>, InjectionError> {
    let mut child = Command::new("/usr/bin/xsel")
        .args([
            "--clipboard",
            "--selectionTimeout",
            "1000",
            "--logfile",
            "/dev/null",
        ])
        .arg(if input.is_some() {
            "--input"
        } else {
            "--output"
        })
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(if input.is_some() {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| InjectionError::ClipboardUnavailable(e.to_string()))?;
    if let Some(mut pipe) = child.stdin.take()
        && let Err(e) = pipe.write_all(input.unwrap_or_default())
    {
        drop(pipe);
        let _ = child.wait();
        return Err(InjectionError::ClipboardUnavailable(e.to_string()));
    }
    let result = child
        .wait_with_output()
        .map_err(|e| InjectionError::ClipboardUnavailable(e.to_string()))?;
    if !result.status.success() {
        return Err(InjectionError::ClipboardUnavailable(
            "xsel could not transfer text".into(),
        ));
    }
    Ok(result.stdout)
}

impl TextInjector for LinuxInjector {
    fn name(&self) -> &'static str {
        if x11() { "x11" } else { "linux-manual" }
    }

    fn capabilities(&self) -> InjectionCapabilities {
        InjectionCapabilities {
            native_unicode_typing: false,
            clipboard_paste: x11(),
            replace_owned_text: false,
            target_capture: x11(),
        }
    }

    fn check_permissions(&self) -> PermissionState {
        PermissionState::NotRequired
    }

    fn request_permissions(&self) -> PermissionState {
        self.check_permissions()
    }

    fn capture_target(&self) -> Result<TargetContext, InjectionError> {
        if !x11() {
            return Err(InjectionError::Unsupported(
                "automatic insertion requires X11",
            ));
        }
        let window = window_id(&["getactivewindow"])?;
        let pid = window_id(&["getwindowpid", &window.to_string()]).unwrap_or_default();
        if pid == std::process::id() {
            return Err(InjectionError::NoTarget);
        }
        Ok(TargetContext {
            app_name: None,
            bundle_id: None,
            pid,
            platform: PlatformTarget::X11 { window },
            captured_at_ms: now_unix_ms(),
        })
    }

    fn insert_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        if options.method == InjectionMethod::Native {
            return Err(InjectionError::Unsupported(
                "select Automatic or Clipboard on X11",
            ));
        }
        self.paste_text(target, text, options)
    }

    fn paste_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        verify(target)?;
        let text = normalize_newlines(text);
        let previous = if options.restore_clipboard {
            clipboard(None).ok()
        } else {
            None
        };
        clipboard(Some(text.as_bytes()))?;
        let paste = verify(target).and_then(|_| {
            let status = Command::new("/usr/bin/xdotool")
                .args(["key", "--clearmodifiers", "ctrl+v"])
                .status()
                .map_err(|e| InjectionError::PasteFailed(e.to_string()))?;
            status
                .success()
                .then_some(())
                .ok_or_else(|| InjectionError::PasteFailed("X11 rejected paste".into()))
        });
        let mut restored = false;
        if let Some(bytes) = previous {
            if paste.is_ok() {
                std::thread::sleep(Duration::from_millis(options.paste_settle_ms.min(5000)));
            }
            if clipboard(None).is_ok_and(|current| current == text.as_bytes()) {
                restored = clipboard(Some(&bytes)).is_ok();
            }
        }
        paste?;
        let mut warnings = Vec::new();
        if options.restore_clipboard && !restored {
            warnings.push("Could not restore the previous clipboard text.".into());
        }
        Ok(InsertReport {
            method_used: InjectionMethod::Clipboard,
            inserted_chars: text.chars().count(),
            target_matched: true,
            clipboard_restored: Some(restored),
            warnings,
        })
    }
}
