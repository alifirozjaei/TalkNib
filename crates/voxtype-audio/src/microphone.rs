//! AVFoundation authorization is separate from Accessibility and device enumeration.
use block2::RcBlock;
use objc2::{class, msg_send, runtime::Bool};
use objc2_foundation::NSString;
use std::sync::mpsc;
use std::time::Duration;

#[link(name = "AVFoundation", kind = "framework")]
unsafe extern "C" {
    static AVMediaTypeAudio: &'static NSString;
}

pub fn microphone_status() -> &'static str {
    // SAFETY: Both selectors use AVFoundation's immutable audio media type.
    // AVAuthorizationStatus is NSInteger. The status query never opens a device.
    let status: isize = unsafe {
        msg_send![class!(AVCaptureDevice), authorizationStatusForMediaType: AVMediaTypeAudio]
    };
    match status {
        0 => "not_determined",
        1 => "restricted",
        2 => "denied",
        3 => "granted",
        _ => "unknown",
    }
}

/// Called only on a background worker following a user action. The permission
/// dialog runs on the system's UI thread, so waiting must never block AppKit.
pub fn ensure_microphone_access() -> Result<(), String> {
    match microphone_status() {
        "granted" => return Ok(()),
        "not_determined" => {
            let (tx, rx) = mpsc::channel();
            let reply = RcBlock::new(move |granted: Bool| {
                let _ = tx.send(granted.as_bool());
            });
            // SAFETY: AVFoundation copies this block and invokes it with a BOOL.
            // The closure owns the sender, even if the request times out.
            unsafe {
                let _: () = msg_send![class!(AVCaptureDevice),
                    requestAccessForMediaType: AVMediaTypeAudio, completionHandler: &*reply];
            }
            match rx.recv_timeout(Duration::from_secs(90)) {
                Ok(true) => return Ok(()),
                Err(_) => return Err("Microphone request timed out. Check the macOS permission prompt and try again.".into()),
                Ok(false) => {}
            }
        }
        "restricted" => {
            return Err("Microphone access is restricted by this Mac's privacy policy.".into());
        }
        _ => {}
    }
    Err("Microphone access denied. Enable VoxType in System Settings → Privacy & Security → Microphone, then quit and reopen VoxType.".into())
}
