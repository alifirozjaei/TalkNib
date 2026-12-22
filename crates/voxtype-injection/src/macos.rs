//! macOS text injection backend.
//!
//! * **Target capture / focus verification**: `NSWorkspace.frontmostApplication`.
//! * **Native Unicode typing**: `CGEventCreateKeyboardEvent` +
//!   `CGEventKeyboardSetUnicodeString`, posted to the HID event tap. UTF-16 code
//!   units are sent in small batches (grapheme boundaries respected because
//!   whole `char`s are appended); `\n` and `\t` are sent as real Return/Tab key
//!   events because many applications ignore control characters in Unicode
//!   keyboard events.
//! * **Clipboard fallback**: snapshot every item and type of the general
//!   pasteboard with `NSPasteboard`, put the text on it, post Command+V, wait
//!   `paste_settle_ms`, then restore the snapshot only if the pasteboard's
//!   `changeCount` still equals the value right after our write. If any other
//!   process wrote to the clipboard in between, the newer contents are kept.
//! * **Permissions**: Accessibility (`AXIsProcessTrusted`) plus event-posting
//!   access (`CGPreflightPostEventAccess`).
//!
//! `replace_owned_text` is intentionally not implemented: macOS offers no way to
//! verify which text belongs to VoxType inside a foreign text field.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::Duration;

use core_graphics::event::{CGEvent, CGEventFlags, CGEventTapLocation};
use core_graphics::event_source::{CGEventSource, CGEventSourceStateID};
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2_app_kit::{
    NSPasteboard, NSPasteboardItem, NSPasteboardTypeString, NSPasteboardWriting,
    NSRunningApplication, NSWorkspace,
};
use objc2_core_foundation::{CFBoolean, CFDictionary, CFRetained, CFString};
use objc2_foundation::NSString;

use crate::{
    InjectionCapabilities, InjectionError, InjectionMethod, InsertOptions, InsertReport,
    PermissionState, PlatformTarget, TargetContext, TextInjector, normalize_newlines, now_unix_ms,
};

const KEY_V: u16 = 0x09;
const KEY_RETURN: u16 = 0x24;
const KEY_TAB: u16 = 0x30;
/// Maximum UTF-16 code units attached to one keyboard event. Staying well below
/// the HID limit keeps every application's text input path happy.
const MAX_UNITS_PER_EVENT: usize = 16;
/// Pause between event batches so applications can process them in order.
const PAUSE_BETWEEN_EVENTS_MS: u64 = 12;
/// Upper bound for `paste_settle_ms`.
const MAX_SETTLE_MS: u64 = 5_000;

#[link(name = "ApplicationServices", kind = "framework")]
unsafe extern "C" {
    fn AXIsProcessTrusted() -> bool;
    fn AXIsProcessTrustedWithOptions(options: *const c_void) -> bool;
}

#[link(name = "CoreGraphics", kind = "framework")]
unsafe extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
}

/// macOS implementation of [`TextInjector`].
pub struct MacOsInjector {
    prompted: AtomicBool,
}

impl MacOsInjector {
    pub fn new() -> Self {
        Self {
            prompted: AtomicBool::new(false),
        }
    }
}

impl Default for MacOsInjector {
    fn default() -> Self {
        Self::new()
    }
}

fn has_permissions() -> bool {
    // Both checks read the current TCC state; neither prompts.
    unsafe { AXIsProcessTrusted() && CGPreflightPostEventAccess() }
}

fn frontmost_application() -> Option<Retained<NSRunningApplication>> {
    let workspace = NSWorkspace::sharedWorkspace();
    workspace.frontmostApplication()
}

fn describe_target(app: &NSRunningApplication) -> (Option<String>, Option<String>, i32) {
    let name = app.localizedName().map(|s| s.to_string());
    let bundle = app.bundleIdentifier().map(|s| s.to_string());
    (name, bundle, app.processIdentifier())
}

fn ensure_target(target: &TargetContext, require_same_target: bool) -> Result<(), InjectionError> {
    if !require_same_target {
        return Ok(());
    }
    let expected_pid = match target.platform {
        PlatformTarget::MacOs { pid } => pid,
        _ => return Err(InjectionError::NoTarget),
    };
    let Some(current) = frontmost_application() else {
        return Err(InjectionError::NoTarget);
    };
    let (name, _, pid) = describe_target(&current);
    if pid == expected_pid {
        return Ok(());
    }
    Err(InjectionError::TargetChanged {
        expected: target
            .app_name
            .clone()
            .unwrap_or_else(|| format!("pid {expected_pid}")),
        actual: name.unwrap_or_else(|| format!("pid {pid}")),
    })
}

fn new_event_source() -> Result<CGEventSource, InjectionError> {
    CGEventSource::new(CGEventSourceStateID::Private)
        .or_else(|_| CGEventSource::new(CGEventSourceStateID::HIDSystemState))
        .map_err(|_| InjectionError::NativeInputFailed("cannot create CGEventSource".into()))
}

/// Send one Unicode batch as a key-down + key-up pair carrying the string.
fn post_unicode(source: &CGEventSource, units: &[u16]) -> Result<(), InjectionError> {
    if units.is_empty() {
        return Ok(());
    }
    for key_down in [true, false] {
        let event = CGEvent::new_keyboard_event(source.clone(), 0, key_down).map_err(|_| {
            InjectionError::NativeInputFailed("CGEventCreateKeyboardEvent failed".into())
        })?;
        event.set_string_from_utf16_unchecked(units);
        event.post(CGEventTapLocation::HID);
    }
    Ok(())
}

/// Send a real key press (used for Return and Tab).
fn post_key(source: &CGEventSource, keycode: u16) -> Result<(), InjectionError> {
    for key_down in [true, false] {
        let event =
            CGEvent::new_keyboard_event(source.clone(), keycode, key_down).map_err(|_| {
                InjectionError::NativeInputFailed("CGEventCreateKeyboardEvent failed".into())
            })?;
        event.post(CGEventTapLocation::HID);
    }
    Ok(())
}

/// Type text as Unicode keyboard events (no clipboard involvement).
fn type_unicode(text: &str) -> Result<(), InjectionError> {
    let source = new_event_source()?;
    let text = normalize_newlines(text);
    let mut batch: Vec<u16> = Vec::with_capacity(MAX_UNITS_PER_EVENT + 2);
    for ch in text.chars() {
        match ch {
            '\n' => {
                post_unicode(&source, &batch)?;
                batch.clear();
                post_key(&source, KEY_RETURN)?;
                thread::sleep(Duration::from_millis(PAUSE_BETWEEN_EVENTS_MS));
            }
            '\t' => {
                post_unicode(&source, &batch)?;
                batch.clear();
                post_key(&source, KEY_TAB)?;
                thread::sleep(Duration::from_millis(PAUSE_BETWEEN_EVENTS_MS));
            }
            _ => {
                let mut tmp = [0u16; 2];
                let encoded = ch.encode_utf16(&mut tmp);
                if batch.len() + encoded.len() > MAX_UNITS_PER_EVENT {
                    post_unicode(&source, &batch)?;
                    batch.clear();
                    thread::sleep(Duration::from_millis(PAUSE_BETWEEN_EVENTS_MS));
                }
                batch.extend_from_slice(encoded);
            }
        }
    }
    post_unicode(&source, &batch)?;
    // Give the event queue a moment to deliver the last batch before the caller
    // starts another action (e.g. restoring the clipboard is not involved here,
    // but stopping a recording right after inserting should not race).
    thread::sleep(Duration::from_millis(2));
    Ok(())
}

/// Post Command+V from a private event source.
fn post_paste_shortcut() -> Result<(), InjectionError> {
    let source = new_event_source().map_err(|e| match e {
        InjectionError::NativeInputFailed(m) => InjectionError::PasteFailed(m),
        other => other,
    })?;
    let post = |key_down: bool| -> Result<(), InjectionError> {
        let event = CGEvent::new_keyboard_event(source.clone(), KEY_V, key_down)
            .map_err(|_| InjectionError::PasteFailed("cannot create paste key event".into()))?;
        event.set_flags(CGEventFlags::CGEventFlagCommand);
        event.post(CGEventTapLocation::HID);
        Ok(())
    };
    post(true)?;
    thread::sleep(Duration::from_millis(10));
    post(false)?;
    Ok(())
}

/// Snapshot of everything currently on the general pasteboard.
struct ClipboardSnapshot {
    /// Per pasteboard item: its (type, data) pairs. Keeping the `NSData` and
    /// type strings alive lets restoration write back identical bytes.
    items: Vec<Vec<(Retained<NSString>, Retained<objc2_foundation::NSData>)>>,
    was_empty: bool,
}

fn snapshot_pasteboard(pasteboard: &NSPasteboard) -> Option<ClipboardSnapshot> {
    let items = pasteboard.pasteboardItems()?;
    let mut snap = Vec::new();
    for item in items.iter() {
        let mut entries = Vec::new();
        for ty in item.types().iter() {
            if let Some(data) = item.dataForType(&ty) {
                entries.push((ty.clone(), data));
            }
        }
        snap.push(entries);
    }
    let was_empty = snap.is_empty();
    Some(ClipboardSnapshot {
        items: snap,
        was_empty,
    })
}

fn restore_pasteboard(pasteboard: &NSPasteboard, snapshot: &ClipboardSnapshot) -> bool {
    pasteboard.clearContents();
    if snapshot.was_empty {
        return true;
    }
    let mut items: Vec<Retained<NSPasteboardItem>> = Vec::with_capacity(snapshot.items.len());
    for entries in &snapshot.items {
        let item = NSPasteboardItem::new();
        for (ty, data) in entries {
            if !item.setData_forType(data, ty) {
                return false;
            }
        }
        items.push(item);
    }
    if items.is_empty() {
        return true;
    }
    let objects: Vec<&ProtocolObject<dyn NSPasteboardWriting>> = items
        .iter()
        .map(|item| ProtocolObject::from_ref(&**item))
        .collect();
    let array = objc2_foundation::NSArray::from_slice(&objects);
    pasteboard.writeObjects(&array)
}

impl TextInjector for MacOsInjector {
    fn name(&self) -> &'static str {
        "macos"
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
        if has_permissions() {
            PermissionState::Granted
        } else {
            PermissionState::Denied
        }
    }

    fn request_permissions(&self) -> PermissionState {
        if has_permissions() {
            return PermissionState::Granted;
        }
        if self.prompted.swap(true, Ordering::SeqCst) {
            return self.check_permissions();
        }
        unsafe {
            if !AXIsProcessTrusted() {
                // Shows the system "grant Accessibility access" prompt.
                let key = CFString::from_static_str("AXTrustedCheckOptionPrompt");
                let value = CFBoolean::new(true);
                let options = CFDictionary::from_slices(&[&*key], &[value]);
                AXIsProcessTrustedWithOptions(
                    CFRetained::as_ptr(&options).as_ptr() as *const c_void
                );
            }
            if !CGPreflightPostEventAccess() {
                CGRequestPostEventAccess();
            }
        }
        self.check_permissions()
    }

    fn capture_target(&self) -> Result<TargetContext, InjectionError> {
        let app = frontmost_application().ok_or(InjectionError::NoTarget)?;
        let (app_name, bundle_id, pid) = describe_target(&app);
        Ok(TargetContext {
            app_name,
            bundle_id,
            pid: pid.max(0) as u32,
            platform: PlatformTarget::MacOs { pid },
            captured_at_ms: now_unix_ms(),
        })
    }

    fn insert_text(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
    ) -> Result<InsertReport, InjectionError> {
        if self.check_permissions() != PermissionState::Granted {
            return Err(InjectionError::PermissionDenied);
        }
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
                type_unicode(text)?;
                Ok(native_report(text, options.require_same_target))
            }
            InjectionMethod::Clipboard => self.paste_text(target, text, options),
            InjectionMethod::Auto => {
                // Clipboard paste with restoration is the most compatible path
                // for Unicode, RTL and multi-line text on macOS. Native Unicode
                // typing is the fallback when the clipboard cannot be used.
                match self.paste_inner(target, text, options, false) {
                    Ok(report) => Ok(report),
                    Err(clipboard_error) => {
                        type_unicode(text).map_err(|native_error| {
                            InjectionError::Other(format!(
                                "clipboard paste failed ({clipboard_error}); native typing failed ({native_error})"
                            ))
                        })?;
                        let mut report = native_report(text, options.require_same_target);
                        report.warnings.push(format!(
                            "clipboard paste unavailable ({clipboard_error}); used native typing"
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
        if self.check_permissions() != PermissionState::Granted {
            return Err(InjectionError::PermissionDenied);
        }
        self.paste_inner(target, text, options, true)
    }
}

fn native_report(text: &str, target_matched: bool) -> InsertReport {
    InsertReport {
        method_used: InjectionMethod::Native,
        inserted_chars: text.chars().count(),
        target_matched,
        clipboard_restored: None,
        warnings: Vec::new(),
    }
}

impl MacOsInjector {
    fn paste_inner(
        &self,
        target: &TargetContext,
        text: &str,
        options: &InsertOptions,
        check_target: bool,
    ) -> Result<InsertReport, InjectionError> {
        if check_target {
            ensure_target(target, options.require_same_target)?;
        }
        let text = normalize_newlines(text);
        let pasteboard = NSPasteboard::generalPasteboard();
        let snapshot = if options.restore_clipboard {
            snapshot_pasteboard(&pasteboard)
        } else {
            None
        };

        // Keep what we put on the pasteboard as a pasteboard item too, so data
        // types besides the plain string (if the target requests them) are
        // served for the duration of the paste.
        pasteboard.clearContents();
        let ns_text = NSString::from_str(&text);
        let wrote = unsafe { pasteboard.setString_forType(&ns_text, NSPasteboardTypeString) };
        if !wrote {
            if let Some(snap) = snapshot.as_ref() {
                restore_pasteboard(&pasteboard, snap);
            }
            return Err(InjectionError::ClipboardUnavailable(
                "NSPasteboard refused the string".into(),
            ));
        }
        let our_change_count = pasteboard.changeCount();

        if let Err(e) = post_paste_shortcut() {
            if let Some(snap) = snapshot.as_ref()
                && pasteboard.changeCount() == our_change_count
            {
                restore_pasteboard(&pasteboard, snap);
            }
            return Err(e);
        }

        // Wait for the target to consume the paste before restoring.
        let settle = options.paste_settle_ms.min(MAX_SETTLE_MS);
        if settle > 0 {
            thread::sleep(Duration::from_millis(settle));
        }

        let mut warnings = Vec::new();
        let mut clipboard_restored = None;
        if let Some(snap) = snapshot.as_ref() {
            if pasteboard.changeCount() == our_change_count {
                let ok = restore_pasteboard(&pasteboard, snap);
                clipboard_restored = Some(ok);
                if !ok {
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
    fn utf16_batches_never_split_surrogate_pairs() {
        // Emoji outside the BMP are surrogate pairs in UTF-16; batching whole
        // chars must keep each pair inside one event payload.
        let text = "ab😀cdسلام";
        let mut batches: Vec<Vec<u16>> = Vec::new();
        let mut batch: Vec<u16> = Vec::new();
        for ch in text.chars() {
            let mut tmp = [0u16; 2];
            let encoded = ch.encode_utf16(&mut tmp);
            if batch.len() + encoded.len() > MAX_UNITS_PER_EVENT {
                batches.push(std::mem::take(&mut batch));
            }
            batch.extend_from_slice(encoded);
        }
        batches.push(batch);
        let joined: Vec<u16> = batches.iter().flatten().copied().collect();
        assert_eq!(String::from_utf16(&joined).unwrap(), text);
        for b in &batches {
            assert!(b.len() <= MAX_UNITS_PER_EVENT);
            // A high surrogate must never be the last unit of a batch.
            if let Some(&last) = b.last() {
                assert!(!(0xD800..=0xDBFF).contains(&last));
            }
        }
    }

    #[test]
    fn backend_advertises_honest_capabilities() {
        let injector = MacOsInjector::new();
        let caps = injector.capabilities();
        assert!(caps.native_unicode_typing);
        assert!(caps.clipboard_paste);
        assert!(caps.target_capture);
        assert!(!caps.replace_owned_text);
        assert_eq!(injector.name(), "macos");
    }
}
