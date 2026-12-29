//! Windows text injection backend (Win32).
//!
//! * **Target capture / focus verification**: `GetForegroundWindow` +
//!   `GetWindowThreadProcessId` + window title.
//! * **Native Unicode typing**: `SendInput` with `KEYEVENTF_UNICODE` per UTF-16
//!   code unit. Newlines and tabs are sent as real `VK_RETURN` / `VK_TAB` key
//!   presses because many edit controls ignore control characters delivered as
//!   Unicode input. `SendInput` reports how many events were accepted; a zero
//!   result (for example when the target runs elevated and UIPI blocks the
//!   injection) is returned as an error.
//! * **Clipboard fallback**: snapshot every HGLOBAL-backed clipboard format,
//!   write `CF_UNICODETEXT`, send Ctrl+V, wait `paste_settle_ms`, then restore
//!   the snapshot only if `GetClipboardSequenceNumber` is unchanged. GDI-handle
//!   formats (bitmaps, metafiles, palettes) cannot be copied with `GlobalLock`
//!   and are therefore not preserved; the report carries a warning when the
//!   clipboard contained such formats.
//!
//! This module is compiled and tested on Windows only; the macOS build never
//! compiles it.

use std::mem::size_of;
use std::ptr;
use std::thread;
use std::time::Duration;

use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL, HWND};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardSequenceNumber, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{
    GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBD_EVENT_FLAGS, KEYBDINPUT, KEYEVENTF_KEYUP,
    KEYEVENTF_UNICODE, SendInput, VIRTUAL_KEY,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId,
};

use crate::{
    InjectionCapabilities, InjectionError, InjectionMethod, InsertOptions, InsertReport,
    PermissionState, PlatformTarget, TargetContext, TextInjector, normalize_newlines, now_unix_ms,
};

const CF_UNICODETEXT: u32 = 13;
const CF_BITMAP: u32 = 2;
const CF_METAFILEPICT: u32 = 3;
const CF_PALETTE: u32 = 9;
const CF_ENHMETAFILE: u32 = 14;
const CF_OWNERDISPLAY: u32 = 0x0080;
const CF_DSPBITMAP: u32 = 0x0082;
const CF_DSPMETAFILEPICT: u32 = 0x0083;
const CF_DSPENHMETAFILE: u32 = 0x008E;
const CF_PRIVATEFIRST: u32 = 0x0200;
const CF_PRIVATELAST: u32 = 0x02FF;
const CF_GDIOBJFIRST: u32 = 0x0300;
const CF_GDIOBJLAST: u32 = 0x03FF;

const VK_TAB: u16 = 0x09;
const VK_RETURN: u16 = 0x0D;
const VK_CONTROL: u16 = 0x11;
const VK_V: u16 = 0x56;

/// Keep both halves of a surrogate pair together. Larger bursts can repeat
/// or lose characters in the Windows 11 Notepad editor during live typing.
const MAX_INPUTS_PER_CALL: usize = 4;
const TYPING_INTERVAL: Duration = Duration::from_millis(25);
const MAX_SETTLE_MS: u64 = 5_000;
/// Clipboard open retry budget: another process may hold the clipboard briefly.
const CLIPBOARD_OPEN_ATTEMPTS: u32 = 20;
const CLIPBOARD_RETRY_DELAY_MS: u64 = 25;

/// Windows implementation of [`TextInjector`].
pub struct WindowsInjector;

impl WindowsInjector {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsInjector {
    fn default() -> Self {
        Self::new()
    }
}

fn last_error(context: &str) -> String {
    format!("{context}: {}", std::io::Error::last_os_error())
}

fn keyboard_input(vk: u16, scan: u16, flags: u32) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: scan,
                dwFlags: KEYBD_EVENT_FLAGS(flags),
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn send_inputs(inputs: &[INPUT]) -> Result<(), InjectionError> {
    let mut offset = 0usize;
    while offset < inputs.len() {
        let sent = unsafe { SendInput(&inputs[offset..], size_of::<INPUT>() as i32) };
        if sent == 0 {
            return Err(InjectionError::NativeInputFailed(last_error("SendInput")));
        }
        offset += sent as usize;
    }
    Ok(())
}

/// Type text as Unicode key events without touching the clipboard.
fn type_unicode(
    text: &str,
    target: &TargetContext,
    require_same_target: bool,
) -> Result<(), InjectionError> {
    let text = normalize_newlines(text);
    let mut batch = Vec::with_capacity(MAX_INPUTS_PER_CALL);
    for (index, ch) in text.chars().enumerate() {
        ensure_target(target, require_same_target)?;
        batch.clear();
        match ch {
            '\n' | '\t' => {
                let key = if ch == '\n' { VK_RETURN } else { VK_TAB };
                batch.push(keyboard_input(key, 0, 0));
                batch.push(keyboard_input(key, 0, KEYEVENTF_KEYUP.0));
            }
            _ => {
                for unit in ch.encode_utf16(&mut [0u16; 2]) {
                    batch.push(keyboard_input(0, *unit, KEYEVENTF_UNICODE.0));
                    batch.push(keyboard_input(
                        0,
                        *unit,
                        KEYEVENTF_UNICODE.0 | KEYEVENTF_KEYUP.0,
                    ));
                }
            }
        }
        if let Err(error) = send_inputs(&batch) {
            // Pasting the entire string after a partial write would duplicate its prefix.
            if index > 0 {
                return Err(InjectionError::Other(format!(
                    "typing stopped after {index} characters: {error}"
                )));
            }
            return Err(error);
        }
        thread::sleep(TYPING_INTERVAL);
    }
    Ok(())
}

fn post_paste_shortcut() -> Result<(), InjectionError> {
    let inputs = [
        keyboard_input(VK_CONTROL, 0, 0),
        keyboard_input(VK_V, 0, 0),
        keyboard_input(VK_V, 0, KEYEVENTF_KEYUP.0),
        keyboard_input(VK_CONTROL, 0, KEYEVENTF_KEYUP.0),
    ];
    send_inputs(&inputs).map_err(|e| InjectionError::PasteFailed(e.to_string()))
}

fn window_title(hwnd: HWND) -> Option<String> {
    let len = unsafe { GetWindowTextLengthW(hwnd) };
    if len <= 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize + 1];
    let copied = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if copied <= 0 {
        return None;
    }
    Some(String::from_utf16_lossy(&buf[..copied as usize]))
}

fn foreground_context() -> Result<TargetContext, InjectionError> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        return Err(InjectionError::NoTarget);
    }
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    Ok(TargetContext {
        app_name: window_title(hwnd),
        bundle_id: None,
        pid,
        platform: PlatformTarget::Windows {
            hwnd: hwnd.0 as isize,
            pid,
        },
        captured_at_ms: now_unix_ms(),
    })
}

fn ensure_target(target: &TargetContext, require_same_target: bool) -> Result<(), InjectionError> {
    if !require_same_target {
        return Ok(());
    }
    let PlatformTarget::Windows { hwnd, .. } = target.platform else {
        return Err(InjectionError::NoTarget);
    };
    let current = unsafe { GetForegroundWindow() };
    if current.0 as isize == hwnd {
        return Ok(());
    }
    Err(InjectionError::TargetChanged {
        expected: target
            .app_name
            .clone()
            .unwrap_or_else(|| format!("hwnd {hwnd:#x}")),
        actual: window_title(current).unwrap_or_else(|| format!("hwnd {:#x}", current.0 as isize)),
    })
}

fn open_clipboard() -> Result<(), InjectionError> {
    for attempt in 0..CLIPBOARD_OPEN_ATTEMPTS {
        if unsafe { OpenClipboard(None) }.is_ok() {
            return Ok(());
        }
        if attempt + 1 < CLIPBOARD_OPEN_ATTEMPTS {
            thread::sleep(Duration::from_millis(CLIPBOARD_RETRY_DELAY_MS));
        }
    }
    Err(InjectionError::ClipboardUnavailable(last_error(
        "OpenClipboard",
    )))
}

/// Copy the bytes of an HGLOBAL clipboard object. Returns `None` for
/// non-HGLOBAL (GDI handle) formats.
fn copy_hglobal(handle: HANDLE) -> Option<Vec<u8>> {
    let hglobal = HGLOBAL(handle.0);
    let size = unsafe { GlobalSize(hglobal) };
    if size == 0 {
        return None;
    }
    let ptr = unsafe { GlobalLock(hglobal) } as *const u8;
    if ptr.is_null() {
        return None;
    }
    let bytes = unsafe { std::slice::from_raw_parts(ptr, size) }.to_vec();
    let _ = unsafe { GlobalUnlock(hglobal) };
    Some(bytes)
}

fn is_handle_only_format(format: u32) -> bool {
    matches!(
        format,
        CF_BITMAP
            | CF_METAFILEPICT
            | CF_PALETTE
            | CF_ENHMETAFILE
            | CF_OWNERDISPLAY
            | CF_DSPBITMAP
            | CF_DSPMETAFILEPICT
            | CF_DSPENHMETAFILE
    ) || (CF_PRIVATEFIRST..=CF_PRIVATELAST).contains(&format)
        || (CF_GDIOBJFIRST..=CF_GDIOBJLAST).contains(&format)
}

#[derive(Debug, Clone)]
struct SavedFormat {
    format: u32,
    bytes: Vec<u8>,
}

/// Snapshot of the clipboard. `complete` is `false` when at least one format
/// could not be preserved (GDI handle formats), which is reported to the caller.
struct ClipboardSnapshot {
    formats: Vec<SavedFormat>,
    complete: bool,
}

/// Caller must hold the clipboard open.
fn snapshot_clipboard_locked() -> ClipboardSnapshot {
    let mut formats = Vec::new();
    let mut complete = true;
    let mut format = 0u32;
    loop {
        format = unsafe { EnumClipboardFormats(format) };
        if format == 0 {
            break;
        }
        if format == CF_UNICODETEXT {
            // Our own write replaces this format; no need to keep the old text.
        }
        if is_handle_only_format(format) {
            complete = false;
            continue;
        }
        let Ok(handle) = (unsafe { GetClipboardData(format) }) else {
            complete = false;
            continue;
        };
        if handle.0.is_null() {
            complete = false;
            continue;
        }
        match copy_hglobal(handle) {
            Some(bytes) => formats.push(SavedFormat { format, bytes }),
            None => complete = false,
        }
    }
    ClipboardSnapshot { formats, complete }
}

/// Caller must hold the clipboard open and have emptied it.
fn restore_clipboard_locked(snapshot: &ClipboardSnapshot) -> bool {
    let mut ok = snapshot.complete;
    for saved in &snapshot.formats {
        let Ok(hglobal) = (unsafe { GlobalAlloc(GMEM_MOVEABLE, saved.bytes.len()) }) else {
            ok = false;
            continue;
        };
        let ptr = unsafe { GlobalLock(hglobal) } as *mut u8;
        if ptr.is_null() {
            let _ = unsafe { GlobalFree(Some(hglobal)) };
            ok = false;
            continue;
        }
        unsafe { ptr::copy_nonoverlapping(saved.bytes.as_ptr(), ptr, saved.bytes.len()) };
        let _ = unsafe { GlobalUnlock(hglobal) };
        match unsafe { SetClipboardData(saved.format, Some(HANDLE(hglobal.0))) } {
            Ok(_) => {} // the clipboard now owns the memory
            Err(_) => {
                let _ = unsafe { GlobalFree(Some(hglobal)) };
                ok = false;
            }
        }
    }
    ok
}

fn snapshot_clipboard() -> Result<ClipboardSnapshot, InjectionError> {
    open_clipboard()?;
    let snapshot = snapshot_clipboard_locked();
    let _ = unsafe { CloseClipboard() };
    Ok(snapshot)
}

/// Write `text` as `CF_UNICODETEXT`. Returns the clipboard sequence number
/// right after the write.
fn clipboard_write_text(text: &str) -> Result<u32, InjectionError> {
    let wide: Vec<u16> = text.encode_utf16().chain(std::iter::once(0)).collect();
    let byte_len = wide.len() * size_of::<u16>();
    open_clipboard()?;
    let result: Result<(), InjectionError> = (|| {
        unsafe { EmptyClipboard() }
            .map_err(|e| InjectionError::ClipboardUnavailable(format!("EmptyClipboard: {e}")))?;
        let hglobal = unsafe { GlobalAlloc(GMEM_MOVEABLE, byte_len) }
            .map_err(|e| InjectionError::ClipboardUnavailable(format!("GlobalAlloc: {e}")))?;
        let ptr = unsafe { GlobalLock(hglobal) } as *mut u16;
        if ptr.is_null() {
            let _ = unsafe { GlobalFree(Some(hglobal)) };
            return Err(InjectionError::ClipboardUnavailable(
                "GlobalLock returned null".into(),
            ));
        }
        unsafe { ptr::copy_nonoverlapping(wide.as_ptr(), ptr, wide.len()) };
        let _ = unsafe { GlobalUnlock(hglobal) };
        match unsafe { SetClipboardData(CF_UNICODETEXT, Some(HANDLE(hglobal.0))) } {
            Ok(_) => Ok(()),
            Err(e) => {
                let _ = unsafe { GlobalFree(Some(hglobal)) };
                Err(InjectionError::ClipboardUnavailable(format!(
                    "SetClipboardData: {e}"
                )))
            }
        }
    })();
    let _ = unsafe { CloseClipboard() };
    result?;
    Ok(unsafe { GetClipboardSequenceNumber() })
}

fn restore_clipboard(snapshot: &ClipboardSnapshot) -> bool {
    if let Err(_e) = open_clipboard() {
        return false;
    }
    let ok = if unsafe { EmptyClipboard() }.is_ok() {
        restore_clipboard_locked(snapshot)
    } else {
        false
    };
    let _ = unsafe { CloseClipboard() };
    ok
}

impl TextInjector for WindowsInjector {
    fn name(&self) -> &'static str {
        "windows"
    }

    fn capabilities(&self) -> InjectionCapabilities {
        InjectionCapabilities {
            native_unicode_typing: true,
            clipboard_paste: true,
            replace_owned_text: false,
            target_capture: true,
        }
    }

    fn check_permissions(&self) -> PermissionState {
        // Windows has no per-app accessibility toggle. Injection can still be
        // refused at run time by UIPI when the target runs elevated; SendInput
        // reports that as an error.
        PermissionState::NotRequired
    }

    fn request_permissions(&self) -> PermissionState {
        PermissionState::NotRequired
    }

    fn capture_target(&self) -> Result<TargetContext, InjectionError> {
        foreground_context()
    }

    fn insert_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        ensure_target(target, options.require_same_target)?;
        if text.is_empty() {
            return Ok(InsertReport {
                method_used: if options.method == InjectionMethod::Clipboard {
                    InjectionMethod::Clipboard
                } else {
                    InjectionMethod::Native
                },
                inserted_chars: 0,
                target_matched: options.require_same_target,
                clipboard_restored: None,
                warnings: Vec::new(),
            });
        }
        match options.method {
            InjectionMethod::Native => {
                type_unicode(text, target, options.require_same_target)?;
                Ok(InsertReport {
                    method_used: InjectionMethod::Native,
                    inserted_chars: text.chars().count(),
                    target_matched: options.require_same_target,
                    clipboard_restored: None,
                    warnings: Vec::new(),
                })
            }
            InjectionMethod::Clipboard => self.paste_text(target, text, options),
            InjectionMethod::Auto => {
                // Native Unicode typing needs no clipboard and works in every
                // standard edit control; if SendInput fails (for example UIPI
                // blocks it), fall back to the clipboard paste.
                match type_unicode(text, target, options.require_same_target) {
                    Ok(()) => Ok(InsertReport {
                        method_used: InjectionMethod::Native,
                        inserted_chars: text.chars().count(),
                        target_matched: options.require_same_target,
                        clipboard_restored: None,
                        warnings: Vec::new(),
                    }),
                    Err(err) if !matches!(err, InjectionError::NativeInputFailed(_)) => Err(err),
                    Err(native_error) => {
                        ensure_target(target, options.require_same_target)?;
                        let mut report = self.paste_inner(text, options)?;
                        report.warnings.push(format!(
                            "native typing failed ({native_error}); used clipboard paste"
                        ));
                        Ok(report)
                    }
                }
            }
        }
    }

    fn paste_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        ensure_target(target, options.require_same_target)?;
        self.paste_inner(text, options)
    }
}

impl WindowsInjector {
    fn paste_inner(
        &self,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        let text = normalize_newlines(text);
        let mut warnings = Vec::new();
        let snapshot = if options.restore_clipboard {
            match snapshot_clipboard() {
                Ok(snapshot) => {
                    if !snapshot.complete {
                        warnings.push(
                            "some clipboard formats (images or other GDI objects) cannot be preserved"
                                .into(),
                        );
                    }
                    Some(snapshot)
                }
                Err(e) => {
                    warnings.push(format!(
                        "previous clipboard could not be captured ({e}); it will not be restored"
                    ));
                    None
                }
            }
        } else {
            None
        };

        let our_sequence = clipboard_write_text(&text)?;
        if let Err(e) = post_paste_shortcut() {
            if let Some(snapshot) = snapshot.as_ref()
                && unsafe { GetClipboardSequenceNumber() } == our_sequence
            {
                restore_clipboard(snapshot);
            }
            return Err(e);
        }

        let settle = options.paste_settle_ms.min(MAX_SETTLE_MS);
        if settle > 0 {
            thread::sleep(Duration::from_millis(settle));
        }

        let mut clipboard_restored = None;
        if let Some(snapshot) = snapshot.as_ref() {
            if unsafe { GetClipboardSequenceNumber() } == our_sequence {
                let ok = snapshot.complete && restore_clipboard(snapshot);
                clipboard_restored = Some(ok);
                if !ok && snapshot.complete {
                    warnings.push("previous clipboard contents could not be restored".into());
                }
            } else {
                clipboard_restored = Some(false);
                warnings.push(
                    "clipboard was changed by another process after pasting; left untouched".into(),
                );
            }
        } else if !options.restore_clipboard {
            clipboard_restored = Some(false);
        }

        Ok(InsertReport {
            method_used: InjectionMethod::Clipboard,
            inserted_chars: text.chars().count(),
            target_matched: true,
            clipboard_restored,
            warnings,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gdi_handle_formats_are_detected() {
        assert!(is_handle_only_format(CF_BITMAP));
        assert!(is_handle_only_format(CF_ENHMETAFILE));
        assert!(is_handle_only_format(CF_GDIOBJFIRST + 3));
        assert!(is_handle_only_format(CF_PRIVATEFIRST));
        assert!(!is_handle_only_format(CF_UNICODETEXT));
        assert!(!is_handle_only_format(0xC000));
    }

    #[test]
    fn unicode_units_include_both_surrogates() {
        let units: Vec<u16> = "😀".encode_utf16().collect();
        assert_eq!(units.len(), 2);
        assert!((0xD800..=0xDBFF).contains(&units[0]));
        assert!((0xDC00..=0xDFFF).contains(&units[1]));
    }
}
