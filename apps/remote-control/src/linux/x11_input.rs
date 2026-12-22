//! XTEST is used only after explicit local control approval. Release only
//! events pressed through this session, including on an error or a disconnect.
use std::collections::BTreeSet;

use anyhow::{Context, Result, bail, ensure};
use x11rb::{
    connection::Connection,
    protocol::{
        xkb::{self, ConnectionExt as _},
        xproto::{self, ConnectionExt as _},
        xtest::ConnectionExt as _,
    },
    rust_connection::RustConnection,
};

use crate::input::Event;

pub(super) enum Delivery {
    Applied,
    Rejected(&'static str),
}

pub(super) struct Controls<'a> {
    conn: &'a RustConnection,
    root: u32,
    held: BTreeSet<(u8, u8)>,
    wheel: [f64; 2],
    buttons: usize,
}

impl<'a> Controls<'a> {
    pub fn new(conn: &'a RustConnection, root: u32) -> Result<Self> {
        conn.xtest_get_version(2, 2)?.reply().context("XTEST not available")?;
        ensure!(conn.xkb_use_extension(1, 0)?.reply()?.supported, "XKB 1.0 required");
        let buttons = conn.get_pointer_mapping()?.reply()?.map.len();
        Ok(Self { conn, root, held: BTreeSet::new(), wheel: [0.0; 2], buttons })
    }

    fn press(&mut self, kind: u8, code: u8, down: bool) -> Result<()> {
        let entry = (kind, code);
        if !down && !self.held.contains(&entry) {
            return Ok(());
        }
        // For key and button events the X11 release opcode follows press.
        self.conn.xtest_fake_input(kind + u8::from(!down), code, 0, 0, 0, 0, 0)?.check()?;
        if down { self.held.insert(entry); } else { self.held.remove(&entry); }
        Ok(())
    }

    fn release(&mut self) -> Result<()> {
        let mut result = Ok(());
        for (kind, code) in self.held.clone() {
            // Try all releases even after a failure. Never acknowledge a
            // permission barrier when a key or button could still be down.
            result = result.and(self.press(kind, code, false));
        }
        self.wheel = [0.0; 2];
        result
    }

    pub fn pause(&mut self) -> Result<()> {
        self.release()?;
        // A response behind the releases, not merely a flush: a local prompt
        // must not appear while the peer can still hold a key or button.
        self.conn.get_input_focus()?.reply()?;
        Ok(())
    }

    // A missing symbol/layout is a rejected request, not a lost connection.
    // Validate the complete string before the first XTEST request.
    fn text_keys(&self, events: &[Event]) -> Result<Option<Vec<(u8, Option<u8>)>>> {
        let state = self.conn.xkb_get_state(xkb::ID::USE_CORE_KBD.into())?.reply()?;
        if state.group != xkb::Group::M1 || (u16::from(state.mods) & !u16::from(xproto::ModMask::M2)) != 0 {
            return Ok(None);
        }
        let setup = self.conn.setup();
        let first = setup.min_keycode;
        let map = self.conn.get_keyboard_mapping(first, setup.max_keycode - first + 1)?.reply()?;
        let cols = usize::from(map.keysyms_per_keycode);
        if cols < 2 {
            return Ok(None);
        }
        let shift = map.keysyms.chunks_exact(cols).position(|syms| syms[0] == 0xffe1)
            .map(|i| first + i as u8);
        let keys = events.iter().map(|event| {
            let Event::Text { keysym } = event else { return None };
            let (code, shifted) = map.keysyms.chunks_exact(cols).enumerate().find_map(|(i, syms)| {
                syms[..2].iter().position(|v| v == keysym)
                    .map(|level| (first + i as u8, level == 1))
            })?;
            Some((code, if shifted { Some(shift?) } else { None }))
        }).collect();
        Ok(keys)
    }

    pub fn dispatch(&mut self, events: &[Event], mut allowed: impl FnMut() -> Result<()>) -> Result<Delivery> {
        use xproto::{BUTTON_PRESS_EVENT as BUTTON, KEY_PRESS_EVENT as KEY, MOTION_NOTIFY_EVENT as MOTION};
        if matches!(events.first(), Some(Event::Text { .. })) {
            allowed()?;
            let Some(keys) = self.text_keys(events)? else {
                return Ok(Delivery::Rejected("Text rejected: check X11 keyboard layout, Caps Lock and modifier keys."));
            };
            for (code, shift) in keys {
                allowed()?;
                if let Some(modifier) = shift { self.press(KEY, modifier, true)?; }
                self.press(KEY, code, true)?;
                self.press(KEY, code, false)?;
                if let Some(modifier) = shift { self.press(KEY, modifier, false)?; }
            }
            return Ok(Delivery::Applied);
        }
        for &event in events {
            allowed()?;
            match event {
                Event::Key { code, down } => {
                    let setup = self.conn.setup();
                    let Some(keycode) = code.checked_add(8).and_then(|k| u8::try_from(k).ok())
                        .filter(|k| (setup.min_keycode..=setup.max_keycode).contains(k)) else {
                        return Ok(Delivery::Rejected("Unsupported physical key on this X11 display."));
                    };
                    self.press(KEY, keycode, down)?;
                }
                Event::Button { code, down } => {
                    let button = match code {
                        0x110 => 1, 0x111 => 3, 0x112 => 2, 0x113 => 8, 0x114 => 9,
                        _ => return Ok(Delivery::Rejected("Unknown mouse button.")),
                    };
                    if usize::from(button) > self.buttons {
                        return Ok(Delivery::Rejected("Mouse button unavailable on this X11 display."));
                    }
                    self.press(BUTTON, button, down)?;
                }
                Event::Move { x, y } => {
                    self.conn.xtest_fake_input(MOTION, 0, 0, self.root, x.round() as i16, y.round() as i16, 0)?.check()?;
                }
                Event::Relative { dx, dy } => {
                    self.conn.xtest_fake_input(MOTION, 1, 0, self.root, dx as i16, dy as i16, 0)?.check()?;
                }
                Event::Axis { x, y } => {
                    for (axis, delta, negative, positive) in [(0, x, 6, 7), (1, y, 4, 5)] {
                        if delta != 0.0 && usize::from(positive) > self.buttons {
                            return Ok(Delivery::Rejected("Wheel axis unavailable on this X11 display."));
                        }
                        self.wheel[axis] += delta;
                        while self.wheel[axis].abs() >= 1.0 {
                            allowed()?;
                            let dir = self.wheel[axis].signum();
                            let button = if dir < 0.0 { negative } else { positive };
                            self.press(BUTTON, button, true)?;
                            self.press(BUTTON, button, false)?;
                            self.wheel[axis] -= dir;
                        }
                    }
                }
                Event::ReleaseAll => self.release()?,
                Event::Text { .. } => bail!("mixed input packet"),
            }
        }
        Ok(Delivery::Applied)
    }
}

impl Drop for Controls<'_> {
    fn drop(&mut self) {
        let _ = self.release();
    }
}
