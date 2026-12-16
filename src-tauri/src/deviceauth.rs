//! "Is it you?" (David, Dec 2): the Journal's lock can be opened, or its passcode reset, by the device's own
//! sign-in: Touch ID or the Mac's password, Face ID or the iPhone's passcode. Apple's LocalAuthentication
//! shows its own sheet; the app only learns yes or no.

/// Ask the device to confirm its owner. `reason` finishes the sentence "The Reading Room is trying to …".
/// Ok(true) when confirmed, Ok(false) when cancelled or failed, Err when the device has no sign-in set up.
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub fn confirm(reason: &str) -> Result<bool, String> {
    use block2::RcBlock;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject, Bool};
    use objc2_foundation::{NSError, NSString};
    use std::sync::mpsc;
    use std::time::Duration;

    #[link(name = "LocalAuthentication", kind = "framework")]
    extern "C" {}

    // LAPolicyDeviceOwnerAuthentication: Touch ID or Face ID, falling back to the device's password
    const POLICY: isize = 2;
    let cls = AnyClass::get(c"LAContext").ok_or("This device can’t confirm it’s you.")?;
    let ctx: Retained<AnyObject> = unsafe { msg_send![cls, new] };
    let mut err: *mut NSError = std::ptr::null_mut();
    let can: Bool = unsafe { msg_send![&*ctx, canEvaluatePolicy: POLICY, error: &mut err] };
    if !can.as_bool() {
        return Err("Set up a password or Touch ID on this device first (System Settings).".into());
    }
    let (tx, rx) = mpsc::channel::<bool>();
    let reply = RcBlock::new(move |ok: Bool, _e: *mut NSError| {
        let _ = tx.send(ok.as_bool());
    });
    let why = NSString::from_str(reason);
    unsafe {
        let _: () = msg_send![&*ctx, evaluatePolicy: POLICY, localizedReason: &*why, reply: &*reply];
    }
    Ok(rx.recv_timeout(Duration::from_secs(300)).unwrap_or(false))
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
pub fn confirm(_reason: &str) -> Result<bool, String> {
    Err("This device can’t confirm it’s you.".into())
}
