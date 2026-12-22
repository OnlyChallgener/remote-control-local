//! Shared constants, theme palettes, state types, and snapshot helpers for the toolbar.

use std::{
    cell::RefCell,
    collections::HashSet,
    sync::{
        Mutex,
        atomic::{AtomicBool, AtomicIsize, Ordering},
    },
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, RECT, WPARAM},
    UI::WindowsAndMessaging::{PostMessageW, WM_APP},
};

use crate::{
    audio,
    i18n::tr,
    proto::{AudioCfg, MonitorDesc, WindowDesc},
    quality::{self, Res},
    theme,
    view_scale::{self, ViewMode},
    window,
};

/// The title bar's height (window units, 96 DPI, as below).
pub const CAPTION: i32 = 34;
/// A caption button (minimise, maximise, close).
pub(super) const CAP_W: i32 = 46;
/// Full-screen Apple-style floating Acrylic bar height and top float margin.
pub(super) const BAR_H: i32 = 36;
pub(super) const BAR_FLOAT_Y: i32 = 10;
pub(super) const BAR_BTN_R: i32 = 5;
pub(super) const BAR_TAB_W: i32 = 56;
pub(super) const BAR_TAB_H: i32 = 4;
pub(super) const BAR_TAB_Y: i32 = 4;
pub(super) const BAR_TAB_PAD_X: i32 = 6;
pub(super) const BAR_TAB_PAD_B: i32 = 4;
pub(super) const BAR_TAB_DRAG_THRESHOLD: i32 = 8;
pub(super) const STATS_W: i32 = 340;
pub(super) const ROW_H: i32 = 22;
/// The 画面 menu: a row of chips per setting, its name on the left.
pub(super) const MENU_ROW: i32 = 34;
pub(super) const MENU_LABEL_W: i32 = 52;
pub(super) const CHIP_H: i32 = 26;
/// The full-screen bar shows this long when full screen starts.
pub(super) const FIRST_SHOW: Duration = Duration::from_millis(1500);
/// Goes up this long after the pointer left the expanded bar.
pub(super) const LINGER: Duration = Duration::from_millis(700);
pub(super) const TIP_DELAY: Duration = Duration::from_millis(500);
pub(super) const POP_TIP_DELAY: Duration = Duration::from_millis(220);
pub(super) const SLIDE: f32 = 0.26;

pub(super) fn released_note() -> &'static str {
    tr("键鼠已释放，点画面继续", "Input released — click screen to resume")
}

/// What the last button does: a window of its own closes just itself, while the
/// main window ends the view it was opened from.
pub(super) fn disconnect_label() -> &'static str {
    if window::detached() {
        tr("关闭", "Close")
    } else {
        tr("断开", "Disconnect")
    }
}

pub(super) const TIMER_ANIMATE: usize = 1;
pub(super) const TIMER_TIP: usize = 2;
pub(super) const TIMER_AUTOHIDE: usize = 3;
pub(super) const WM_APP_UPDATE: u32 = WM_APP + 1;
pub(super) const WM_APP_FOLLOW: u32 = WM_APP + 2;
pub(super) const WM_APP_STATS: u32 = WM_APP + 3;
pub(super) const WM_NCMOUSELEAVE: u32 = 0x02A2;

pub(super) const CLOSE_HOT: u32 = 0xc42b1c;
pub(super) const CLOSE_DOWN: u32 = 0xa82a1c;

/// Theme palette for the session window's title bar, floating Acrylic bar, and popups.
pub(super) struct Pal {
    pub(super) bar_bg: u32,
    pub(super) pop_bg: u32,
    pub(super) glass_tint: u32,
    pub(super) glass_bar_a: f32,
    pub(super) glass_pop_a: f32,
    pub(super) glass_hover: (u32, f32),
    pub(super) glass_down: (u32, f32),
    pub(super) glass_open: (u32, f32),
    pub(super) glass_sep: (u32, f32),
    pub(super) glass_chip_bg: (u32, f32),
    pub(super) glass_chip_hover: (u32, f32),
    pub(super) glass_disc_bg: (u32, f32),
    pub(super) glass_disc_hover: (u32, f32),
    pub(super) glass_disc_down: (u32, f32),
    pub(super) glass_slider_track: (u32, f32),
    pub(super) glass_input_bg: (u32, f32),
    pub(super) glass_input_focus: (u32, f32),
    pub(super) glass_input_edge: (u32, f32),
    pub(super) text: u32,
    pub(super) text2: u32,
    pub(super) text3: u32,
    pub(super) sep: u32,
    pub(super) hover: u32,
    pub(super) down: u32,
    pub(super) open: u32,
    pub(super) chip_bg: u32,
    pub(super) chip_hover: u32,
    pub(super) chip_edge: u32,
    pub(super) chip_on: u32,
    pub(super) chip_on_hover: u32,
    pub(super) chip_on_down: u32,
    pub(super) chip_on_fg: u32,
    pub(super) chip_on_sub: u32,
    pub(super) slider_track: u32,
    pub(super) slider_fill: u32,
    pub(super) slider_knob: u32,
    pub(super) slider_knob_drag: u32,
    pub(super) radio_on: u32,
    pub(super) radio_off: u32,
    pub(super) primary: u32,
    pub(super) primary_hover: u32,
    pub(super) primary_down: u32,
    pub(super) link: u32,
    pub(super) green: u32,
    pub(super) green_tint: u32,
    pub(super) green_fg: u32,
    pub(super) amber: u32,
    pub(super) amber_tint: u32,
    pub(super) amber_fg: u32,
    pub(super) red: u32,
    pub(super) red_tint: u32,
    pub(super) red_fg: u32,
    pub(super) disc_bg: u32,
    pub(super) disc_hover: u32,
    pub(super) disc_down: u32,
    pub(super) disc_fg: u32,
    pub(super) disc_hover_fg: u32,
    pub(super) danger_bg: u32,
    pub(super) danger_hover: u32,
    pub(super) danger_down: u32,
    pub(super) input_bg: u32,
    pub(super) input_focus: u32,
    pub(super) input_edge: u32,
    pub(super) tag_host_bg: u32,
    pub(super) tag_host_fg: u32,
    pub(super) tag_temp_bg: u32,
    pub(super) tag_temp_fg: u32,
    pub(super) tag_auto_bg: u32,
    pub(super) tag_auto_fg: u32,
}

pub(super) const PAL_DARK: Pal = Pal {
    bar_bg: 0x1b1d24,
    pop_bg: 0x22252e,
    glass_tint: 0x0b0e17,
    glass_bar_a: 0.16,
    glass_pop_a: 0.24,
    glass_hover: (0xffffff, 0.11),
    glass_down: (0xffffff, 0.07),
    glass_open: (0xffffff, 0.16),
    glass_sep: (0xffffff, 0.09),
    glass_chip_bg: (0xffffff, 0.08),
    glass_chip_hover: (0xffffff, 0.15),
    glass_disc_bg: (0xff453a, 0.22),
    glass_disc_hover: (0xe03b31, 0.94),
    glass_disc_down: (0xc42d24, 0.96),
    glass_slider_track: (0xffffff, 0.17),
    glass_input_bg: (0x000000, 0.28),
    glass_input_focus: (0x000000, 0.38),
    glass_input_edge: (0xffffff, 0.14),
    text: 0xf5f5f7,
    text2: 0xb4b8c4,
    text3: 0x828694,
    sep: 0x323540,
    hover: 0x2e313c,
    down: 0x252730,
    open: 0x313440,
    chip_bg: 0x31343f,
    chip_hover: 0x3c404d,
    chip_edge: 0x424654,
    chip_on: 0xf2f2f4,
    chip_on_hover: 0xffffff,
    chip_on_down: 0xe2e3e6,
    chip_on_fg: 0x16171b,
    chip_on_sub: 0x4d505b,
    slider_track: 0x3d404d,
    slider_fill: 0xf0f1f5,
    slider_knob: 0xffffff,
    slider_knob_drag: 0xffffff,
    radio_on: 0xf5f5f7,
    radio_off: 0x858996,
    primary: 0x3484e0,
    primary_hover: 0x4694ee,
    primary_down: 0x2872c8,
    link: 0x6cb6ff,
    green: 0x30d158,
    green_tint: 0x1f3829,
    green_fg: 0x6ee59a,
    amber: 0xffb340,
    amber_tint: 0x3c301c,
    amber_fg: 0xffc865,
    red: 0xff453a,
    red_tint: 0x3f2327,
    red_fg: 0xff756c,
    disc_bg: 0x3c2327,
    disc_hover: 0xe03b31,
    disc_down: 0xc42d24,
    disc_fg: 0xff756c,
    disc_hover_fg: 0xffffff,
    danger_bg: 0x44292d,
    danger_hover: 0x573035,
    danger_down: 0x3b2226,
    input_bg: 0x1a1c23,
    input_focus: 0x1f222b,
    input_edge: 0x3c3f4c,
    tag_host_bg: 0x313440,
    tag_host_fg: 0xe6e7ec,
    tag_temp_bg: 0x35304a,
    tag_temp_fg: 0xc8baff,
    tag_auto_bg: 0x1f3829,
    tag_auto_fg: 0x7ce39c,
};

pub(super) const PAL_LIGHT: Pal = Pal {
    bar_bg: 0xf3f4f7,
    pop_bg: 0xf7f8fb,
    glass_tint: 0xffffff,
    glass_bar_a: 0.38,
    glass_pop_a: 0.48,
    glass_hover: (0x000000, 0.065),
    glass_down: (0x000000, 0.11),
    glass_open: (0x000000, 0.095),
    glass_sep: (0x000000, 0.08),
    glass_chip_bg: (0x000000, 0.055),
    glass_chip_hover: (0x000000, 0.10),
    glass_disc_bg: (0xff3b30, 0.14),
    glass_disc_hover: (0xe0352b, 0.94),
    glass_disc_down: (0xc42820, 0.96),
    glass_slider_track: (0x000000, 0.14),
    glass_input_bg: (0xffffff, 0.62),
    glass_input_focus: (0xffffff, 0.85),
    glass_input_edge: (0x000000, 0.14),
    text: 0x1d1d1f,
    text2: 0x4f525c,
    text3: 0x767985,
    sep: 0xdcdde3,
    hover: 0xe4e6ed,
    down: 0xd9dce4,
    open: 0xe1e4ec,
    chip_bg: 0xedeff4,
    chip_hover: 0xe2e5ec,
    chip_edge: 0xd7dae3,
    chip_on: 0x1d1d1f,
    chip_on_hover: 0x2e3038,
    chip_on_down: 0x14151a,
    chip_on_fg: 0xffffff,
    chip_on_sub: 0xc6c8d0,
    slider_track: 0xd8dbe3,
    slider_fill: 0x1d1d1f,
    slider_knob: 0xffffff,
    slider_knob_drag: 0x1d1d1f,
    radio_on: 0x1d1d1f,
    radio_off: 0x8e919c,
    primary: 0x167be8,
    primary_hover: 0x2888f2,
    primary_down: 0x0d68cc,
    link: 0x0066d6,
    green: 0x28b44c,
    green_tint: 0xe3f6e8,
    green_fg: 0x1e8e3e,
    amber: 0xf08c00,
    amber_tint: 0xfff3de,
    amber_fg: 0xb86200,
    red: 0xe0352b,
    red_tint: 0xfdebec,
    red_fg: 0xd92d20,
    disc_bg: 0xfdebec,
    disc_hover: 0xe0352b,
    disc_down: 0xc42820,
    disc_fg: 0xd92d20,
    disc_hover_fg: 0xffffff,
    danger_bg: 0xfdebec,
    danger_hover: 0xfad7da,
    danger_down: 0xf5c4c8,
    input_bg: 0xf1f3f7,
    input_focus: 0xffffff,
    input_edge: 0xd0d4de,
    tag_host_bg: 0xe4e6ec,
    tag_host_fg: 0x2c2e34,
    tag_temp_bg: 0xede6ff,
    tag_temp_fg: 0x6d47d9,
    tag_auto_bg: 0xdff5e5,
    tag_auto_fg: 0x1e8e3e,
};

pub(super) fn pal_window() -> &'static Pal {
    if theme::light() { &PAL_LIGHT } else { &PAL_DARK }
}

pub(super) fn pal_full_bar() -> &'static Pal {
    pal_window()
}

/// Popups always follow the active Light/Dark theme to stay unified across windowed and full-screen modes.
pub(super) fn pal_popup(_full: bool) -> &'static Pal {
    pal_window()
}

/// Title-bar colour for the session window's DWM frame.
pub fn caption_bg() -> u32 {
    pal_window().bar_bg
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Good,
    Fair,
    Bad,
}

pub(super) struct Info {
    pub(super) tone: Tone,
    pub(super) badge: String,
    pub(super) rows: Vec<(String, String)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Part {
    Badge,
    Monitor,
    Quality,
    Audio,
    More,
    Full,
    Disconnect,
}

/// A choice in the 画面 or 声音 menu.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Chip {
    View(ViewMode),
    Res(Res),
    Fps(u8),
    Mbps(u16),
    Sharp(bool),
    RelayOnly(bool),
    AudioEnabled(bool),
    AudioLossless(bool),
    AudioCh(u8),
}

impl Chip {
    pub(super) fn enabled(self, (_, native, integer): (ViewMode, bool, bool)) -> bool {
        match self {
            Chip::View(ViewMode::Native) => native,
            Chip::View(ViewMode::Integer) => integer,
            _ => true,
        }
    }

    pub(super) fn on(self, q: &quality::Choice, a: &AudioCfg, view: ViewMode) -> bool {
        match self {
            Chip::View(mode) => view == mode,
            Chip::Res(r) => q.res == r,
            Chip::Fps(f) => q.fps == f,
            Chip::Mbps(m) => q.mbps == m,
            Chip::Sharp(s) => q.sharp == s,
            Chip::RelayOnly(r) => q.relay_only == r,
            Chip::AudioEnabled(e) => a.enabled == e,
            Chip::AudioLossless(l) => a.lossless == l,
            Chip::AudioCh(ch) => a.channels == ch,
        }
    }

    pub(super) fn choose(self, owner: HWND) {
        match self {
            Chip::View(mode) => {
                view_scale::request(owner, mode);
            }
            Chip::Res(r) => quality::choose(|c| c.res = r),
            Chip::Fps(f) => quality::choose(|c| c.fps = f),
            Chip::Mbps(m) => quality::choose(|c| c.mbps = m),
            Chip::Sharp(s) => quality::choose(|c| c.sharp = s),
            Chip::RelayOnly(r) => quality::choose(|c| c.relay_only = r),
            Chip::AudioEnabled(e) => audio::config::choose(|c| c.enabled = e),
            Chip::AudioLossless(l) => audio::config::choose(|c| c.lossless = l),
            Chip::AudioCh(ch) => audio::config::choose(|c| c.channels = ch),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum MonAction {
    SelectMonitor(usize, String),
    SetMonitorDpi(String, u16),
    ToggleRememberMonitorDpi,
    /// Open a window of its own for this display: (its id, the name shown here).
    Detach(String, String, bool),
    CloseVirtual(String),
    PullWindow(u64),
    OpenCreate,
    BackToList,
    SetPreset(MonPreset),
    PickRes(u16, u16),
    PickHz(u16),
    FocusField(CreateField),
    CreateSubmit,
    InstallDriver,
    DismissErr,
    OpenNoDisplayCreate,
    CancelNoDisplayCreate,
    TogglePrivacy,
    ToggleAutoPrivacy,
    ToggleLockOnDisconnect,
    SetPrivacyMode(bool),
    ToggleRememberVdisplays,
    MoreGameMouse,
    MoreSendSas,
    MoreUnlock,
    MoreTerminal,
    MoreOpenPrivacy,
    MoreBackFromPrivacy,
    MoreOpenGuide,
    MoreBackFromGuide,
    /// Mac host: the list of Mac shortcuts in the ··· menu.
    MoreOpenMacKeys,
    MoreBackFromMacKeys,
    /// Mac host: send `mac_keys::SHORTCUTS[i]`.
    SendMacShortcut(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MonPreset {
    Follow,
    Custom,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum MonView {
    List,
    Create,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum CreateField {
    Width,
    Height,
    Hz,
}

/// Something under the pointer that reacts to it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Hot {
    Part(Part),
    Min,
    Max,
    Close,
}

/// Sizes of the controls (window units): smaller in the title bar.
pub(super) struct Metrics {
    pub(super) font: i32,
    pub(super) badge_h: i32,
    pub(super) icon_w: i32,
    pub(super) icon_h: i32,
    pub(super) min_end_w: i32,
    pub(super) end_h: i32,
    pub(super) sep_h: i32,
}

pub(super) const IN_CAPTION: Metrics = Metrics { font: 12, badge_h: 24, icon_w: 30, icon_h: 26, min_end_w: 50, end_h: 24, sep_h: 14 };
pub(super) const IN_BAR: Metrics = Metrics { font: 12, badge_h: 26, icon_w: 30, icon_h: 26, min_end_w: 48, end_h: 26, sep_h: 14 };

/// What the controls show right now.
pub(super) struct Look {
    pub(super) tone: Tone,
    pub(super) badge: String,
    pub(super) rows: Vec<(String, String)>,
    pub(super) hold: bool,
    pub(super) input: bool,
    pub(super) released: bool,
    pub(super) full: bool,
    pub(super) monitor_idx: usize,
    pub(super) monitor_list: Vec<MonitorDesc>,
    pub(super) remembered_dpi: u16,
    pub(super) remember_monitor_dpi: bool,
    pub(super) windows: Vec<WindowDesc>,
    pub(super) vdriver_status: u8,
    pub(super) vdriver_error: String,
    pub(super) vdisplay_error: Option<String>,
    pub(super) privacy_screen: bool,
    pub(super) privacy_physical: bool,
    pub(super) private_switch: bool,
    pub(super) privacy_allowed: bool,
    pub(super) privacy_auto: bool,
    pub(super) lock_on_disconnect: bool,
    pub(super) privacy_overlay: bool,
    pub(super) remember_vdisplays: bool,
    pub(super) remembered_vdisplay_count: usize,
    pub(super) vdisplay_memory_supported: bool,
    pub(super) privacy_pending: Option<bool>,
    pub(super) privacy_error: Option<String>,
    pub(super) no_display: bool,
    pub(super) audio_enabled: bool,
    pub(super) audio_mute_host: bool,
    /// The host is a Mac: its own menus (`mac_host`).
    pub(super) host_mac: bool,
}

/// Lightweight snapshot for caption/bar repaints and non-popup ticks:
/// skips cloning `monitor_list`, `rows`, `remote_windows`, and `display_pref`.
pub(super) fn look_bar() -> Look {
    let win = crate::window::current_instance();
    let i = win.toolbar.info.lock().unwrap();
    let badge = if i.badge.is_empty() { tr("正在连接…", "Connecting…").to_string() } else { i.badge.clone() };
    let tone = i.tone;
    drop(i);
    let input = window::input();
    let quality = quality::current();
    let audio = audio::config::current();
    Look {
        tone,
        badge,
        rows: Vec::new(),
        hold: win.toolbar.hold.load(Ordering::Relaxed),
        input,
        released: input && !window::captured(),
        full: window::fullscreen(),
        monitor_idx: 0,
        monitor_list: Vec::new(),
        remembered_dpi: 0,
        remember_monitor_dpi: false,
        windows: Vec::new(),
        vdriver_status: 0,
        vdriver_error: String::new(),
        vdisplay_error: None,
        privacy_screen: window::privacy_screen(),
        privacy_physical: window::privacy_physical(),
        private_switch: false,
        privacy_allowed: false,
        privacy_auto: false,
        lock_on_disconnect: false,
        privacy_overlay: true,
        remember_vdisplays: false,
        remembered_vdisplay_count: 0,
        vdisplay_memory_supported: false,
        privacy_pending: None,
        privacy_error: None,
        no_display: window::no_display(),
        audio_enabled: audio.viewer_enabled(),
        audio_mute_host: audio.host_muted(),
        host_mac: quality.host_mac(),
    }
}

pub(super) fn look() -> Look {
    let win = crate::window::current_instance();
    let i = win.toolbar.info.lock().unwrap();
    let badge = if i.badge.is_empty() { tr("正在连接…", "Connecting…").to_string() } else { i.badge.clone() };
    let input = window::input();
    let (monitor_idx, monitor_list) = window::monitors_list();
    let (vdriver_status, vdriver_error) = window::vdriver_status();
    let quality = quality::current();
    let audio = audio::config::current();
    let pref = quality.display_pref();
    let remembered_dpi = monitor_list.get(monitor_idx).map(|m| window::active_monitor_dpi(&m.id, &pref)).unwrap_or(0);
    Look {
        tone: i.tone,
        badge,
        rows: i.rows.clone(),
        hold: win.toolbar.hold.load(Ordering::Relaxed),
        input,
        released: input && !window::captured(),
        full: window::fullscreen(),
        monitor_idx,
        monitor_list,
        remembered_dpi,
        remember_monitor_dpi: pref.remember_monitor_dpi,
        windows: window::remote_windows(),
        vdriver_status,
        vdriver_error,
        vdisplay_error: window::vdisplay_error(),
        privacy_screen: window::privacy_screen(),
        privacy_physical: window::privacy_physical(),
        private_switch: window::can_switch_private(),
        privacy_allowed: window::privacy_allowed(),
        privacy_auto: pref.auto_privacy,
        lock_on_disconnect: pref.lock_on_disconnect,
        privacy_overlay: pref.privacy_overlay,
        remember_vdisplays: pref.remember_vdisplays,
        remembered_vdisplay_count: pref.remembered_vdisplays.len(),
        vdisplay_memory_supported: window::vdisplay_memory_supported(),
        privacy_pending: window::pending_privacy(),
        privacy_error: window::privacy_error(),
        no_display: window::no_display(),
        audio_enabled: audio.viewer_enabled(),
        audio_mute_host: audio.host_muted(),
        host_mac: quality.host_mac(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum SliderId {
    Viewer,
    Host,
}

#[derive(Clone, Copy)]
pub(super) struct SliderRects {
    pub(super) hit: RECT,
    pub(super) track: RECT,
}

pub(super) struct State {
    /// The session window.
    pub(super) owner: HWND,
    /// Laid out for full screen (the bar) rather than the title bar.
    pub(super) full: bool,
    /// When full screen started.
    pub(super) started: Instant,
    /// The full-screen bar: 0 up, 1 down.
    pub(super) t: f32,
    pub(super) open: bool,
    pub(super) last_frame: Instant,
    pub(super) last_near: Instant,
    pub(super) held: bool,
    pub(super) tip_at: Option<Instant>,
    pub(super) hide_at: Option<Instant>,
    pub(super) measure_dc: Option<super::layout::MeasureDc>,
    pub(super) stats: bool,
    /// The 画面 menu is open; its chips in this window's pixels.
    pub(super) menu: bool,
    /// The 声音 menu is open.
    pub(super) audio_menu: bool,
    /// The 屏幕 / 虚拟屏 dropdown menu is open.
    pub(super) monitor_menu: bool,
    /// The ··· more utilities menu is open.
    pub(super) more_menu: bool,
    /// The 隐私屏 sub-view inside the ··· menu is open.
    pub(super) more_privacy: bool,
    /// The 使用指南 sub-view inside the ··· menu is open.
    pub(super) more_guide: bool,
    /// Mac host: the Mac shortcuts sub-view inside the ··· menu is open.
    pub(super) more_mac_keys: bool,
    pub(super) mon_view: MonView,
    pub(super) no_disp_create_open: bool,
    pub(super) mon_preset: MonPreset,
    pub(super) mon_w_buf: String,
    pub(super) mon_h_buf: String,
    pub(super) mon_hz_buf: String,
    pub(super) mon_field: Option<CreateField>,
    pub(super) mon_synced_dev: String,
    pub(super) mon_hits: Vec<(MonAction, RECT)>,
    pub(super) mon_closing: HashSet<String>,
    pub(super) mon_hover: Option<usize>,
    pub(super) mon_hover_since: Option<Instant>,
    pub(super) mon_pressed: Option<usize>,
    pub(super) chips: Vec<(Chip, RECT)>,
    pub(super) chip_hover: Option<Chip>,
    pub(super) chip_pressed: Option<Chip>,
    /// The 声音 menu's volume sliders in this window's pixels.
    pub(super) sliders: Vec<(SliderId, SliderRects)>,
    pub(super) slider_hover: Option<SliderId>,
    pub(super) slider_drag: Option<SliderId>,
    pub(super) hover: Option<(Hot, Instant)>,
    pub(super) pressed: Option<Hot>,
    pub(super) r_pressed: Option<Hot>,
    pub(super) tip_shown: bool,
    /// The title bar's controls, in the session window's client pixels.
    pub(super) caption: Vec<(Hot, RECT)>,
    /// Owned floating windows: `pop_hwnd` (menus/cards), `tip_hwnd` (tooltip), `tab_hwnd` (collapsed grabber).
    pub(super) pop_hwnd: HWND,
    pub(super) tip_hwnd: HWND,
    pub(super) tab_hwnd: HWND,
    pub(super) bar_glass: bool,
    pub(super) pop_glass: bool,
    pub(super) tip_glass: bool,
    pub(super) last_light: bool,
    pub(super) last_trans: bool,
    /// Full-screen bar controls in `bar_hwnd`'s client pixels.
    pub(super) parts: Vec<(Part, RECT)>,
    /// Current screen rects of the full-screen bar and active popup (for `near()`).
    pub(super) bar_screen: RECT,
    pub(super) panel_screen: Option<RECT>,
    /// Tooltip text currently displayed in `tip_hwnd`.
    pub(super) tip_text: String,
    /// Horizontal center ratio (`0.0..=1.0`, default `0.5`) of the fullscreen handle & bar.
    pub(super) tab_x_ratio: f32,
    pub(super) tab_hover: bool,
    pub(super) tab_pressed: bool,
    pub(super) tab_dragging: bool,
    pub(super) tab_drag_start_x: i32,
    pub(super) tab_drag_start_ratio: f32,
    /// Whether the collapsed fullscreen handle has already been painted
    /// for `collapsed_geom` `(origin.x, origin.y, client_w, dpi)`.
    pub(super) collapsed_drawn: bool,
    pub(super) collapsed_geom: (i32, i32, i32, i32),
    /// Last `(tone, badge, hold)` painted by the 1 Hz stats tick.
    pub(super) last_stats_bar: Option<(Tone, String, bool)>,
}

pub(crate) struct ToolbarUi {
    pub(super) state: RefCell<Option<State>>,
}

impl ToolbarUi {
    pub(crate) fn new() -> Self {
        Self {
            state: RefCell::new(None),
        }
    }
}

pub(super) fn prune_mon_closing(st: &mut State, look: &Look) {
    if st.mon_closing.is_empty() {
        return;
    }
    if look.vdisplay_error.is_some() {
        st.mon_closing.clear();
        return;
    }
    st.mon_closing.retain(|id| look.monitor_list.iter().any(|m| m.is_virtual && m.id == *id));
}

pub(super) fn dismiss_popup_state(s: &mut State) -> bool {
    let closed = std::mem::take(&mut s.stats)
        | std::mem::take(&mut s.menu)
        | std::mem::take(&mut s.audio_menu)
        | std::mem::take(&mut s.monitor_menu)
        | std::mem::take(&mut s.more_menu);
    if closed {
        s.more_privacy = false;
        s.more_guide = false;
        s.more_mac_keys = false;
        s.sliders.clear();
        s.slider_hover = None;
        s.slider_drag = None;
        s.mon_view = MonView::List;
        s.mon_field = None;
        s.mon_hover = None;
        s.mon_hover_since = None;
        s.mon_pressed = None;
        s.mon_closing.clear();
    }
    closed
}

pub(super) fn post(msg: u32) {
    let h = toolbar();
    if !h.is_invalid() {
        unsafe {
            let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
        }
    }
}

pub(super) fn toolbar() -> HWND {
    let win = crate::window::current_instance();
    HWND(win.toolbar.hwnd.load(Ordering::Relaxed) as *mut _)
}

pub(super) fn eased(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

pub(super) fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    let native_ctx = crate::window::ui_ctx();
    native_ctx.toolbar.state.try_borrow_mut().ok().and_then(|mut s| s.as_mut().map(f))
}

#[derive(Clone, Copy)]
pub(super) struct SyncDirty {
    pub(super) bar: bool,
    pub(super) pop: bool,
    pub(super) tip: bool,
}

impl SyncDirty {
    pub(super) const ALL: Self = Self { bar: true, pop: true, tip: true };
    pub(super) const BAR_AND_TIP: Self = Self { bar: true, pop: false, tip: true };
    pub(super) const TIP_ONLY: Self = Self { bar: false, pop: false, tip: true };
    pub(super) const MOVE_ONLY: Self = Self { bar: false, pop: false, tip: false };
}

pub(crate) struct ToolbarInstance {
    pub(super) info: Mutex<Info>,
    /// Picture paused or session over; read by the timer without building a Look.
    pub(crate) hold: AtomicBool,
    pub(crate) hwnd: AtomicIsize,
}

impl ToolbarInstance {
    #[cfg(test)]
    pub(crate) fn badge(&self) -> String { self.info.lock().unwrap().badge.clone() }

    pub(crate) fn refresh(&self) {
        let hwnd = HWND(self.hwnd.load(Ordering::Acquire) as *mut _);
        if !hwnd.is_invalid() { unsafe { let _ = PostMessageW(Some(hwnd), WM_APP_UPDATE, WPARAM(0), LPARAM(0)); } }
    }

    pub(crate) fn new() -> Self {
        Self {
            info: Mutex::new(Info { tone: Tone::Fair, badge: String::new(), rows: Vec::new() }),
            hold: AtomicBool::new(false),
            hwnd: AtomicIsize::new(0),
        }
    }
}
