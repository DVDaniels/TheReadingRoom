//! The app's icon: green (the usual one), Midnight (black, to go with the Midnight theme; David, Nov 28) or Indigo
//! (navy and violet, to go with the Indigo theme; David, Jan 1).
//!
//! iPhone/iPad: an alternate icon (AppIcon-Midnight, AppIcon-Indigo in the asset catalog, added by ios.yml). iOS keeps the choice
//! and shows its own "You have changed the icon" note each time it changes, so nothing happens if it's already set.
//! Mac: the Dock icon while the app is open (the page asks again at every start). The icon in Finder and
//! Launchpad stays green: a Mac App Store app can't change its own bundle.

use tauri::AppHandle;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Icon { Green, Midnight, Indigo }

impl Icon {
    /// Anything unknown is the usual green one.
    fn from_name(name: &str) -> Self {
        match name { "midnight" => Icon::Midnight, "indigo" => Icon::Indigo, _ => Icon::Green }
    }
}

#[tauri::command]
pub fn app_icon_set(app: AppHandle, name: String) -> Result<(), String> {
    let icon = Icon::from_name(&name);
    #[cfg(any(target_os = "macos", target_os = "ios"))]
    {
        app.run_on_main_thread(move || apple::set(icon)).map_err(|e| e.to_string())?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "ios")))]
    let _ = (app, icon);
    Ok(())
}

#[cfg(target_os = "macos")]
mod apple {
    use super::Icon;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSData;

    static MIDNIGHT: &[u8] = include_bytes!("../icons/mac-midnight.png");
    static INDIGO: &[u8] = include_bytes!("../icons/mac-indigo.png");

    pub fn set(icon: Icon) {
        let (Some(app_cls), Some(img_cls)) = (AnyClass::get(c"NSApplication"), AnyClass::get(c"NSImage")) else { return };
        unsafe {
            let app: *mut AnyObject = msg_send![app_cls, sharedApplication];
            if app.is_null() { return; }
            let bytes = match icon { Icon::Green => None, Icon::Midnight => Some(MIDNIGHT), Icon::Indigo => Some(INDIGO) };
            let img: *mut AnyObject = if let Some(bytes) = bytes {
                let data = NSData::with_bytes(bytes);
                let a: *mut AnyObject = msg_send![img_cls, alloc];
                msg_send![a, initWithData: &*data]
            } else {
                std::ptr::null_mut() // nil puts the app's own (green) icon back
            };
            let _: () = msg_send![app, setApplicationIconImage: img];
        }
    }
}

#[cfg(target_os = "ios")]
mod apple {
    use super::Icon;
    use objc2::msg_send;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::NSString;

    pub fn set(icon: Icon) {
        let Some(app_cls) = AnyClass::get(c"UIApplication") else { return };
        unsafe {
            let app: *mut AnyObject = msg_send![app_cls, sharedApplication];
            if app.is_null() { return; }
            let ok: bool = msg_send![app, supportsAlternateIcons];
            if !ok { return; }
            let cur: *mut NSString = msg_send![app, alternateIconName];
            let cur = if cur.is_null() { None } else { Some((*cur).to_string()) };
            let want = match icon { Icon::Green => None, Icon::Midnight => Some("AppIcon-Midnight"), Icon::Indigo => Some("AppIcon-Indigo") };
            if cur.as_deref() == want { return; }
            let name = want.map(NSString::from_str);
            let name_ptr: *const NSString = name.as_deref().map_or(std::ptr::null(), |n| n as *const NSString);
            let done: Option<&block2::Block<dyn Fn(*mut AnyObject)>> = None;
            let _: () = msg_send![app, setAlternateIconName: name_ptr, completionHandler: done];
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Icon;

    #[test]
    fn icon_names() {
        assert_eq!(Icon::from_name("indigo"), Icon::Indigo);
        assert_eq!(Icon::from_name("midnight"), Icon::Midnight);
        assert_eq!(Icon::from_name("green"), Icon::Green);
        assert_eq!(Icon::from_name("something new"), Icon::Green);
    }
}
