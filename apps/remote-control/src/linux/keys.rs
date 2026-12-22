//! Physical keys, not text. Keep this in sync with the wire convention in src/keys.rs.
//! Linux's first AT keys match Set-1; the extended bank and Pause do not.

// (wire scan, Linux input-event-codes.h). Do not expose power or suspend keys.
const SPECIAL: &[(u16, u32)] = &[
    (0x0045, 119), // Pause; the low byte is also used by extended Num Lock.
    (0xE045, 69),
    (0xE01C, 96), (0xE01D, 97), // keypad Enter, right Ctrl
    (0xE035, 98), (0xE037, 99), (0xE038, 100), // keypad /, Print Screen, AltGr
    (0xE047, 102), (0xE048, 103), (0xE049, 104), // Home, Up, Page Up
    (0xE04B, 105), (0xE04D, 106),
    (0xE04F, 107), (0xE050, 108), (0xE051, 109), // End, Down, Page Down
    (0xE052, 110), (0xE053, 111), // Insert, Delete
    (0xE05B, 125), (0xE05C, 126), (0xE05D, 127), // left/right Super, Compose
    (0xE020, 113), (0xE02E, 114), (0xE030, 115), // mute, volume down/up
    (0xE019, 163), (0xE022, 164), (0xE010, 165), (0xE024, 166), // media
    (0xE06A, 158), (0xE069, 159), (0xE032, 172), // Back, Forward, Home page
    (0x0076, 194), // F24
];

pub fn evdev(scan: u16) -> Option<u32> {
    match scan {
        0x01..=0x44 | 0x46..=0x53 | 0x56..=0x58 => Some(u32::from(scan)),
        0x64..=0x6E => Some(183 + u32::from(scan - 0x64)), // F13..F23
        _ => SPECIAL.iter().find(|&&(s, _)| s == scan).map(|&(_, key)| key),
    }
}

pub fn set1(key: u32) -> Option<u16> {
    match key {
        1..=68 | 70..=83 | 86..=88 => Some(key as u16),
        183..=193 => Some(0x64 + (key - 183) as u16),
        _ => SPECIAL.iter().find(|&&(_, k)| k == key).map(|&(scan, _)| scan),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distinguishes_extended_keys_and_round_trips() {
        assert_eq!((evdev(0x45), evdev(0xE045)), (Some(119), Some(69)));
        assert_eq!((evdev(0x1D), evdev(0xE01D)), (Some(29), Some(97)));
        assert_eq!((evdev(0x48), evdev(0xE048)), (Some(72), Some(103)));
        assert_eq!((evdev(0), evdev(0xE000), evdev(0xFFFF)), (None, None, None));
        for scan in 0..=u16::MAX {
            if let Some(code) = evdev(scan) {
                assert_eq!(set1(code), Some(scan));
            }
        }
    }
}
