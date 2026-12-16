//! Spelling for the Writing tab: the system's own spell checker (NSSpellChecker on the Mac, UITextChecker on
//! iPhone and iPad), so words you've taught your Mac or iPhone count here too. Nothing leaves the device.

use serde::Serialize;

#[derive(Serialize, Clone, Debug, PartialEq)]
pub struct Miss {
    pub word: String,
    /// where it starts, counted in UTF-16 units like JavaScript strings
    pub at: usize,
    pub guesses: Vec<String>,
}

/// The misspelled words in `text`, in order, each with up to five suggestions.
/// Sync on purpose: Tauri runs sync commands on the main thread, where Apple's spell checkers want to be.
#[tauri::command]
pub fn spell_check(text: String) -> Result<Vec<Miss>, String> {
    apple::check(&text)
}

/// Teach the system dictionary a word ("Add to dictionary"), so it isn't flagged here or in other apps.
#[tauri::command]
pub fn spell_learn(word: String) -> Result<(), String> {
    let w = word.trim();
    if w.is_empty() { return Ok(()); }
    apple::learn(w)
}

/// WKWebView only underlines misspellings while you type when "Check Spelling While Typing" is on, and an app's
/// own web view starts with it off. Turn it on as the default (a choice the person made later still wins).
pub fn spell_while_typing() {
    apple::while_typing();
}

#[cfg(target_os = "macos")]
mod apple {
    use super::Miss;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSArray, NSRange, NSString};

    fn checker() -> Result<*mut AnyObject, String> {
        let cls = AnyClass::get(c"NSSpellChecker").ok_or("The spell checker isn't available.")?;
        let sc: *mut AnyObject = unsafe { msg_send![cls, sharedSpellChecker] };
        if sc.is_null() { Err("The spell checker isn't available.".into()) } else { Ok(sc) }
    }

    pub fn check(text: &str) -> Result<Vec<Miss>, String> {
        let sc = checker()?;
        let s = NSString::from_str(text);
        let n: usize = s.length();
        let mut out = Vec::new();
        let mut from = 0usize;
        while from < n && out.len() < 300 {
            let r: NSRange = unsafe { msg_send![sc, checkSpellingOfString: &*s, startingAt: from as isize] };
            if r.length == 0 || r.location >= n || r.location < from { break; }
            let word = s.substringWithRange(r).to_string();
            let guesses: Option<Retained<NSArray<NSString>>> = unsafe {
                msg_send![sc, guessesForWordRange: r, inString: &*s, language: std::ptr::null::<NSString>(), inSpellDocumentWithTag: 0isize]
            };
            let guesses = guesses.map(|a| a.iter().take(5).map(|g| g.to_string()).collect()).unwrap_or_default();
            out.push(Miss { word, at: r.location, guesses });
            from = r.location + r.length;
        }
        Ok(out)
    }

    pub fn learn(word: &str) -> Result<(), String> {
        let sc = checker()?;
        let w = NSString::from_str(word);
        unsafe { let _: () = msg_send![sc, learnWord: &*w]; }
        Ok(())
    }

    pub fn while_typing() {
        let Some(cls) = AnyClass::get(c"NSUserDefaults") else { return };
        unsafe {
            let d: *mut AnyObject = msg_send![cls, standardUserDefaults];
            if d.is_null() { return; }
            let key = NSString::from_str("WebContinuousSpellCheckingEnabled");
            let cur: *mut AnyObject = msg_send![d, objectForKey: &*key];
            if cur.is_null() { let _: () = msg_send![d, setBool: true, forKey: &*key]; }
        }
    }
}

#[cfg(target_os = "ios")]
mod apple {
    use super::Miss;
    use objc2::msg_send;
    use objc2::rc::Retained;
    use objc2::runtime::{AnyClass, AnyObject};
    use objc2_foundation::{NSArray, NSRange, NSString};

    /// the language to check in: the first of the person's languages that UITextChecker knows, else English
    fn language(cls: &AnyClass) -> Retained<NSString> {
        let have: Option<Retained<NSArray<NSString>>> = unsafe { msg_send![cls, availableLanguages] };
        let have: Vec<String> = have.map(|a| a.iter().map(|x| x.to_string()).collect()).unwrap_or_default();
        let want: Vec<String> = AnyClass::get(c"NSLocale").and_then(|l| {
            let p: Option<Retained<NSArray<NSString>>> = unsafe { msg_send![l, preferredLanguages] };
            p.map(|a| a.iter().map(|x| x.to_string().replace('-', "_")).collect())
        }).unwrap_or_default();
        for w in &want {
            if let Some(h) = have.iter().find(|h| *h == w || w.starts_with(&format!("{h}_")) || h.starts_with(&format!("{w}_"))) {
                return NSString::from_str(h);
            }
        }
        let fallback = have.iter().find(|h| h.starts_with("en")).cloned().unwrap_or_else(|| "en_US".into());
        NSString::from_str(&fallback)
    }

    pub fn check(text: &str) -> Result<Vec<Miss>, String> {
        let cls = AnyClass::get(c"UITextChecker").ok_or("The spell checker isn't available.")?;
        let tc: Option<Retained<AnyObject>> = unsafe { msg_send![cls, new] };
        let tc = tc.ok_or("The spell checker isn't available.")?;
        let lang = language(cls);
        let s = NSString::from_str(text);
        let n: usize = s.length();
        let all = NSRange::new(0, n);
        let mut out = Vec::new();
        let mut from = 0usize;
        while from < n && out.len() < 300 {
            let r: NSRange = unsafe { msg_send![&*tc, rangeOfMisspelledWordInString: &*s, range: all, startingAt: from as isize, wrap: false, language: &*lang] };
            if r.location == usize::MAX || r.length == 0 || r.location >= n || r.location < from { break; }
            let word = s.substringWithRange(r).to_string();
            let guesses: Option<Retained<NSArray<NSString>>> = unsafe { msg_send![&*tc, guessesForWordRange: r, inString: &*s, language: &*lang] };
            let guesses = guesses.map(|a| a.iter().take(5).map(|g| g.to_string()).collect()).unwrap_or_default();
            out.push(Miss { word, at: r.location, guesses });
            from = r.location + r.length;
        }
        Ok(out)
    }

    pub fn learn(word: &str) -> Result<(), String> {
        let cls = AnyClass::get(c"UITextChecker").ok_or("The spell checker isn't available.")?;
        let w = NSString::from_str(word);
        unsafe { let _: () = msg_send![cls, learnWord: &*w]; }
        Ok(())
    }

    pub fn while_typing() {}
}

#[cfg(not(any(target_os = "macos", target_os = "ios")))]
mod apple {
    use super::Miss;
    pub fn check(_text: &str) -> Result<Vec<Miss>, String> { Err("Spell check works on Mac, iPhone and iPad.".into()) }
    pub fn learn(_word: &str) -> Result<(), String> { Ok(()) }
    pub fn while_typing() {}
}
