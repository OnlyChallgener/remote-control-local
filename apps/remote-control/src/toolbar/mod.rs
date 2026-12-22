//! The viewer's controls: the line's quality ("直连 · 6 ms", a click shows
//! the numbers), switch display, Ctrl+Alt+Del, release keyboard and mouse,
//! 画面 (resolution, frame rate and bitrate, see quality.rs), terminal,
//! full screen, 断开. In a window they sit in the middle of its title bar, which is drawn
//! here along with the minimise, maximise and close buttons (window.rs hands
//! In full screen they move into a floating bar at the top edge that shows for a
//! moment, then slides up into a slim top-edge pill handle; clicking the handle
//! expands the bar (hovering alone never auto-pops it), and dragging the handle
//! horizontally repositions both the handle and the expanded bar along the top edge.
//! It slides back up shortly after the pointer leaves or when clicking the remote
//! screen, and stays down while the numbers or menus are open, input is released,
//! the picture is paused, or once the session has ended.
//!
//! The numbers, the 画面 menu, the tips and the full-screen bar are in a layered window
//! owned by the session window (above it, gone with it), see-through and
//! click-through outside its shapes. It lives on the session window's thread
//! and message loop.

mod actions;
mod layout;
/// The menus for a Mac host, kept apart from the Windows ones.
mod mac_host;
mod menu;
mod monitor;
mod state;
#[cfg(test)]
mod tests;

use crate::{
    gdi::{Canvas, rect, rgb},
    i18n::{is_en, tr},
    window,
};

pub(in crate::toolbar) use layout::*;
pub(in crate::toolbar) use menu::*;
pub(in crate::toolbar) use monitor::*;
pub(in crate::toolbar) use state::*;

pub use actions::{
    caption_hit, caption_mouse, closed, dismiss, follow, has_modal_popup, has_popup,
    on_char, on_key, on_no_display_changed, on_privacy_changed, refresh, update, wants_keyboard,
};
pub use layout::paint_caption;
pub use state::{CAPTION, Tone, caption_bg};

pub(crate) use actions::open as try_create;
pub(crate) use state::{ToolbarInstance, ToolbarUi};
