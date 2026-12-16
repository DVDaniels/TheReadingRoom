//! A journal recording's words as text (David, Dec 2), by Apple's speech recognition on the device itself:
//! the request asks for on-device recognition only, so the recording never leaves the device. Where the
//! device can't do that for its language, it says so and the recording is kept without text.

use std::path::Path;

#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn transcribe(path: &Path) -> Result<String, String> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::{Allocated, Retained};
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSError, NSString};
    use std::sync::mpsc;
    use std::time::Duration;

    #[link(name = "Speech", kind = "framework")]
    extern "C" {}

    const NOT_DETERMINED: isize = 0;
    const AUTHORIZED: isize = 3;
    let cls = AnyClass::get(c"SFSpeechRecognizer").ok_or("This device can’t turn speech into text.")?;

    // ask once for permission (Apple shows its own question, using the app's NSSpeechRecognitionUsageDescription)
    let mut status: isize = unsafe { msg_send![cls, authorizationStatus] };
    if status == NOT_DETERMINED {
        let (tx, rx) = mpsc::channel::<isize>();
        let asked = RcBlock::new(move |s: isize| {
            let _ = tx.send(s);
        });
        unsafe {
            let _: () = msg_send![cls, requestAuthorization: &*asked];
        }
        status = rx.recv_timeout(Duration::from_secs(300)).unwrap_or(NOT_DETERMINED);
    }
    if status != AUTHORIZED {
        return Err(if cfg!(target_os = "ios") {
            "Turning speech into text is off for The Reading Room. Turn it on in Settings › Privacy & Security › Speech Recognition.".into()
        } else {
            "Turning speech into text is off for The Reading Room. Turn it on in System Settings › Privacy & Security › Speech Recognition.".into()
        });
    }

    // the device's language
    let rec: Option<Retained<AnyObject>> = unsafe { msg_send![cls, new] };
    let rec = rec.ok_or("Speech recognition isn’t available for your language.")?;
    let on_device: Bool = unsafe { msg_send![&*rec, supportsOnDeviceRecognition] };
    if !on_device.as_bool() {
        return Err("This device can’t turn speech into text by itself for your language, so the recording is kept without text.".into());
    }

    let url_cls = AnyClass::get(c"NSURL").ok_or("Couldn’t read the recording.")?;
    let p = NSString::from_str(&path.display().to_string());
    let url: Retained<AnyObject> = unsafe { msg_send![url_cls, fileURLWithPath: &*p] };
    let req_cls = AnyClass::get(c"SFSpeechURLRecognitionRequest").ok_or("This device can’t turn speech into text.")?;
    let req: Allocated<AnyObject> = unsafe { msg_send![req_cls, alloc] };
    let req: Option<Retained<AnyObject>> = unsafe { msg_send![req, initWithURL: &*url] };
    let req = req.ok_or("Couldn’t read the recording.")?;
    unsafe {
        let _: () = msg_send![&*req, setRequiresOnDeviceRecognition: Bool::YES];
        let _: () = msg_send![&*req, setShouldReportPartialResults: Bool::NO];
        // punctuation (macOS 13, iOS 16 and later)
        let can: Bool = msg_send![&*req, respondsToSelector: objc2::sel!(setAddsPunctuation:)];
        if can.as_bool() {
            let _: () = msg_send![&*req, setAddsPunctuation: Bool::YES];
        }
    }

    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let done = RcBlock::new(move |result: *mut AnyObject, error: *mut NSError| unsafe {
        if let Some(r) = result.as_ref() {
            let fin: Bool = msg_send![r, isFinal];
            if fin.as_bool() {
                let best: Option<Retained<AnyObject>> = msg_send![r, bestTranscription];
                let text: Option<Retained<NSString>> = best.and_then(|b| msg_send![&*b, formattedString]);
                let _ = tx.send(Ok(text.map(|t| t.to_string()).unwrap_or_default()));
            }
        } else if let Some(e) = error.as_ref() {
            // 1110: no speech was heard; that's an empty transcript, not a failure
            let code: isize = msg_send![e, code];
            if code == 1110 {
                let _ = tx.send(Ok(String::new()));
            } else {
                let d: Retained<NSString> = msg_send![e, localizedDescription];
                let _ = tx.send(Err(format!("Couldn’t turn the recording into text: {d}")));
            }
        }
    });
    let task: Option<Retained<AnyObject>> = unsafe { msg_send![&*rec, recognitionTaskWithRequest: &*req, resultHandler: &*done] };
    let _task = task.ok_or("Couldn’t start turning the recording into text.")?;
    rx.recv_timeout(Duration::from_secs(900)).unwrap_or_else(|_| Err("Turning the recording into text took too long.".into()))
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn transcribe(_path: &Path) -> Result<String, String> {
    Err("This device can’t turn speech into text.".into())
}
