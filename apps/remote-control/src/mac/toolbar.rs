//! macOS: the session window's status (link quality, statistics). The Mac
//! viewer shows it in the window's title and its menu bar menus instead of
//! the Windows viewer's drawn toolbar.

#![allow(dead_code)]

use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Tone {
    #[default]
    Good,
    Fair,
    Bad,
}

#[derive(Default, Clone)]
pub struct Info {
    pub tone: Tone,
    pub badge: String,
    pub rows: Vec<(String, String)>,
    pub hold: bool,
    pub closed: Option<String>,
}

static INFO: Mutex<Option<Info>> = Mutex::new(None);

pub fn info() -> Info {
    INFO.lock().unwrap().clone().unwrap_or_default()
}

/// Once a second from the statistics loop.
pub fn update(tone: Tone, badge: String, rows: Vec<(String, String)>, hold: bool) {
    {
        let mut g = INFO.lock().unwrap();
        let closed = g.as_ref().and_then(|i| i.closed.clone());
        *g = Some(Info { tone, badge, rows, hold, closed });
    }
    refresh();
}

/// The session ended: why, until the window closes.
pub fn closed(why: &str) {
    {
        let mut g = INFO.lock().unwrap();
        let i = g.get_or_insert_with(Info::default);
        i.tone = Tone::Bad;
        i.closed = Some(why.to_string());
    }
    refresh();
}

/// Something the menus show changed.
pub fn refresh() {
    crate::window::refresh_chrome();
}
