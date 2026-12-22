//! Shared translation for authorized Linux desktop sessions. Neither backend
//! should inject a prefix of an invalid TextInput or fall back to paste.
use anyhow::{Result, bail, ensure};
use crate::{keys, proto::Msg};

#[derive(Debug, Copy, Clone, PartialEq)]
pub enum Event {
    Key { code: u32, down: bool },
    Button { code: u32, down: bool },
    Move { x: f64, y: f64 },
    Relative { dx: f64, dy: f64 },
    /// Notches, positive right / down. Backends keep fractional wheel deltas.
    Axis { x: f64, y: f64 },
    Text { keysym: u32 },
    ReleaseAll,
}

pub fn translate(msg: &Msg, width: u32, height: u32) -> Result<Vec<Event>> {
    let event = match *msg {
        Msg::Key { scan, down } => {
            let Some(code) = keys::evdev(scan) else { bail!("unsupported Set-1 scan {scan:#06x}") };
            Event::Key { code, down }
        }
        Msg::MouseButton { button, down } => {
            // BTN_LEFT, BTN_RIGHT, BTN_MIDDLE, BTN_SIDE, BTN_EXTRA.
            ensure!(button < 5, "unsupported mouse button");
            Event::Button { code: 0x110 + u32::from(button), down }
        }
        Msg::MouseMove { x, y } => {
            ensure!(width != 0 && height != 0, "missing desktop dimensions");
            let pos = |v: u16, size: u32| f64::from(v) * f64::from(size - 1) / 65535.0;
            Event::Move { x: pos(x, width), y: pos(y, height) }
        }
        Msg::MouseDelta { dx, dy } => Event::Relative { dx: dx.into(), dy: dy.into() },
        Msg::Wheel { delta, horizontal } => {
            let notches = f64::from(delta) / 120.0;
            if horizontal { Event::Axis { x: notches, y: 0.0 } }
            else { Event::Axis { x: 0.0, y: -notches } }
        }
        Msg::TextInput { ref text } => {
            ensure!(!text.is_empty() && text.bytes().all(|b| (0x20..=0x7e).contains(&b)),
                "Linux text input requires printable ASCII");
            return Ok(text.bytes().map(|ch| Event::Text { keysym: ch.into() }).collect());
        }
        Msg::ReleaseAll => Event::ReleaseAll,
        _ => bail!("unsupported Linux input message"),
    };
    Ok(vec![event])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_injects_an_ascii_prefix_of_mixed_text() {
        for text in ["", "abc中", "e\u{301}", "a🖱", "ab\n", "\x7f"] {
            assert!(translate(&Msg::TextInput { text: text.into() }, 1, 1).is_err());
        }
        let ascii = Msg::TextInput { text: " ~".into() };
        assert_eq!(translate(&ascii, 1, 1).unwrap(), [Event::Text { keysym: 32 }, Event::Text { keysym: 126 }]);
    }

    #[test]
    fn coordinates_are_in_bounds_and_wheel_direction_is_preserved() {
        let corner = Msg::MouseMove { x: u16::MAX, y: u16::MAX };
        assert_eq!(translate(&corner, 1920, 1080).unwrap(), [Event::Move { x: 1919.0, y: 1079.0 }]);
        assert!(translate(&corner, 0, 100).is_err());
        let wheel = Msg::Wheel { delta: 30, horizontal: false };
        assert_eq!(translate(&wheel, 1, 1).unwrap(), [Event::Axis { x: 0.0, y: -0.25 }]);
        assert!(translate(&Msg::MouseButton { button: 5, down: true }, 1, 1).is_err());
    }
}
