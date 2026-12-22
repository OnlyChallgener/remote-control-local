//! macOS: the Windows input-desktop and session tracking has no counterpart.
//! There is one desktop per logged-in user; the lock screen is detected so
//! the viewer can be told why the picture is black.

use anyhow::Result;

pub fn enable() {}

pub fn enabled() -> bool {
    false
}

pub fn follow() -> Result<Option<String>> {
    Ok(None)
}

/// The user's desktop is what the screen shows (not the lock screen).
pub fn user_desktop_shown() -> bool {
    unlocked_for_access()
}

/// The lock screen is up (Windows: so the session picks the main display).
pub fn lock_screen_shown() -> bool {
    screen_locked()
}

pub fn switched() -> bool {
    false
}

pub fn active_rdp_session() -> bool {
    false
}

/// `HINT_LOCKED` while the Mac shows its lock screen.
pub fn secure_screen_hint() -> u8 {
    if !crate::macsys::can_capture_screen() {
        crate::proto::HINT_MAC_PERMISSION
    } else if screen_locked() {
        crate::proto::HINT_LOCKED
    } else {
        crate::proto::HINT_NONE
    }
}

/// Quartz session lock status from `CGSessionCopyCurrentDictionary`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockState {
    Locked,
    Unlocked,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoolField {
    Missing,
    Invalid,
    Value(bool),
}

fn classify(on_console: Option<bool>, locked: BoolField) -> LockState {
    match (on_console, locked) {
        (Some(true), BoolField::Value(true)) => LockState::Locked,
        // On macOS an unlocked foreground session frequently omits
        // CGSSessionScreenIsLocked; a malformed type or failed lookup is
        // still treated as Unknown.
        (Some(true), BoolField::Missing | BoolField::Value(false)) => LockState::Unlocked,
        _ => LockState::Unknown,
    }
}

pub fn screen_locked() -> bool {
    lock_state() == LockState::Locked
}

pub(crate) fn unlocked_for_access() -> bool {
    lock_state() == LockState::Unlocked
}

pub fn lock_state() -> LockState {
    let (console, locked) = session_snapshot();
    classify(console, locked)
}

/// A single Quartz snapshot prevents mixing fields from two different sessions.
fn session_snapshot() -> (Option<bool>, BoolField) {
    use std::ffi::c_void;
    type CFDictionaryRef = *const c_void;
    #[link(name = "CoreGraphics", kind = "framework")]
    unsafe extern "C" {
        fn CGSessionCopyCurrentDictionary() -> CFDictionaryRef;
    }
    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        fn CFDictionaryGetValue(d: CFDictionaryRef, key: *const c_void) -> *const c_void;
        fn CFRelease(cf: *const c_void);
        fn CFBooleanGetValue(b: *const c_void) -> bool;
        fn CFGetTypeID(cf: *const c_void) -> usize;
        fn CFBooleanGetTypeID() -> usize;
    }
    unsafe {
        let d = CGSessionCopyCurrentDictionary();
        if d.is_null() {
            return (None, BoolField::Invalid);
        }
        let bool_key = |name| {
            let key = crate::macsys::cf_string(name);
            if key.is_null() { return BoolField::Invalid; }
            let v = CFDictionaryGetValue(d, key);
            CFRelease(key);
            if v.is_null() {
                BoolField::Missing
            } else if CFGetTypeID(v) != CFBooleanGetTypeID() {
                BoolField::Invalid
            } else {
                BoolField::Value(CFBooleanGetValue(v))
            }
        };
        // CGSession.h defines kCGSessionOnConsoleKey with the extra S in the CFString.
        let on_console = match bool_key("kCGSSessionOnConsoleKey") {
            BoolField::Value(value) => Some(value),
            _ => None,
        };
        let locked = bool_key("CGSSessionScreenIsLocked");
        CFRelease(d);
        (on_console, locked)
    }
}

#[test]
fn console_lock_hint_distinguishes_missing_from_malformed() {
    use BoolField::*;
    use LockState::*;
    assert_eq!(classify(Some(true), Missing), Unlocked);
    assert_eq!(classify(Some(true), Value(false)), Unlocked);
    assert_eq!(classify(Some(true), Value(true)), Locked);
    assert_eq!(classify(Some(true), Invalid), Unknown);
    for on_console in [None, Some(false)] {
        for locked in [Missing, Invalid, Value(false), Value(true)] {
            assert_eq!(classify(on_console, locked), Unknown);
        }
    }
}
