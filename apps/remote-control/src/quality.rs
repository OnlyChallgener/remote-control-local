//! The viewer's 画面 menu: resolution, frame rate, highest bitrate,
//! 文字清晰 (YUV 4:4:4, offered when both ends can) and 线路 (only through a
//! self-hosted relay, offered when there is one), kept per device in
//! `%APPDATA%\remote-control\quality.txt`, one line per device
//! (`<id>\t<resolution>\t<fps>\t<mbps>\t<sharp 0|1>\t<relay only 0|1>`, 0 for
//! 自动); a device without a line gets the defaults (自动 everywhere, off). A
//! picture choice goes to the host at once (`Msg::Quality`); the host answers
//! with what it streams now (`Msg::Info`'s `Streaming`), which the menu shows.
//! A 线路 choice makes the session window connect again (see `view`).
//!
//! 自动 resolution fits the screen the session window is on: the host never
//! sends more pixels than this screen can show, nor more than it has. 自动
//! frame rate is that screen's refresh rate (at most `AUTO_FPS_MAX`); the
//! host sends no more frames than its own screen shows.

use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

use tokio::sync::mpsc::UnboundedSender;
#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{HWND, POINT},
        Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplaySettingsW, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST,
            MONITORINFO, MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
        },
        UI::{
            HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI},
            WindowsAndMessaging::GetCursorPos,
        },
    },
    core::PCWSTR,
};

use crate::{
    log,
    proto::{Msg, Quality, Streaming, VdisplayHello, VdisplaySpec},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Res {
    /// Fit this screen.
    Auto,
    /// The host's display as it is.
    Native,
    /// The shorter side at most this many pixels.
    Short(u16),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub res: Res,
    /// 0 = 自动.
    pub fps: u8,
    /// 0 = 自动.
    pub mbps: u16,
    /// 文字清晰: 4:4:4 if both ends can.
    pub sharp: bool,
    /// 线路 只走中转: no direct path, only self-hosted relays.
    pub relay_only: bool,
}

impl Default for Choice {
    fn default() -> Self {
        Choice { res: Res::Auto, fps: 0, mbps: 0, sharp: false, relay_only: false }
    }
}

impl Res {
    pub fn label(self) -> &'static str {
        match self {
            Res::Auto => crate::i18n::tr("自动", "Auto"),
            Res::Native => crate::i18n::tr("原生", "Native"),
            Res::Short(1440) => "1440p",
            Res::Short(1080) => "1080p",
            Res::Short(720) => "720p",
            Res::Short(_) => "",
        }
    }
}

/// The menu's chips, in order (0 = Auto).
pub const RESOLUTIONS: [Res; 5] = [Res::Auto, Res::Native, Res::Short(1440), Res::Short(1080), Res::Short(720)];
pub const FRAME_RATES: [u8; 5] = [0, 30, 60, 120, 144];
pub const BITRATES: [u16; 6] = [0, 5, 10, 20, 40, 80];

/// 自动 frame rate on faster screens: the highest the menu offers.
const AUTO_FPS_MAX: u8 = 144;

/// The screen the session window is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Screen {
    /// In pixels.
    pub size: (u16, u16),
    /// Refresh rate; 0 if Windows did not say.
    pub hz: u16,
    /// DPI scaling in percent (100, 125, 150, ...).
    pub dpi_percent: u16,
}

struct State {
    device: String,
    choice: Choice,
    /// Kept in the file; not when the command line chose (tests).
    save: bool,
    screen: Screen,
    ctrl: Option<UnboundedSender<Msg>>,
    /// Where a 线路 choice goes (the session window's connection), and
    /// whether the menu offers it (a self-hosted relay to go through).
    line: Option<UnboundedSender<bool>>,
    /// What the host streams now: picture size and the rest.
    streaming: Option<((u32, u32), Streaming)>,
}

struct VdispCache {
    device: String,
    pref: VdisplayPref,
}

pub struct QualitySession {
    pub(crate) prefs: PathBuf,
    state: Mutex<Option<State>>,
    vdisp_cache: Mutex<Option<VdispCache>>,
    #[cfg(windows)]
    pub(crate) toolbar: Mutex<std::sync::Weak<crate::toolbar::ToolbarInstance>>,
}

impl QualitySession {
    pub(crate) fn empty() -> Self { Self::empty_at(path()) }

    fn empty_at(prefs: PathBuf) -> Self {
        Self {
            prefs,
            state: Mutex::new(None),
            vdisp_cache: Mutex::new(None),
            #[cfg(windows)] toolbar: Default::default(),

        }
    }

    fn refresh(&self) {
        #[cfg(windows)]
        if let Some(bar) = self.toolbar.lock().unwrap().upgrade() { bar.refresh(); }
        #[cfg(not(windows))]
        crate::toolbar::refresh();
    }
}

static PRIMARY: std::sync::LazyLock<std::sync::RwLock<std::sync::Arc<QualitySession>>> =
    std::sync::LazyLock::new(|| std::sync::RwLock::new(std::sync::Arc::new(QualitySession::empty())));

pub(crate) fn current() -> std::sync::Arc<QualitySession> {
    #[cfg(windows)]
    if let Some(window) = crate::window::bound_instance() { return window.quality(); }
    PRIMARY.read().unwrap().clone()
}

impl Choice {
    /// The frame rate to ask for on `screen`.
    pub fn fps_on(&self, screen: Screen) -> u8 {
        match self.fps {
            0 if screen.hz > 1 => screen.hz.min(AUTO_FPS_MAX as u16) as u8,
            0 => 60,
            f => f,
        }
    }

    /// What to ask the host for, on `screen`.
    pub fn quality(&self, screen: Screen) -> Quality {
        let (fit_w, fit_h) = if self.res == Res::Auto { screen.size } else { (0, 0) };
        let short = match self.res {
            Res::Short(s) => s,
            _ => 0,
        };
        Quality {
            fit_w,
            fit_h,
            short,
            fps: self.fps_on(screen),
            kbps: self.mbps as u32 * 1000,
            yuv444: self.sharp,
            auto_fps: self.fps == 0,
        }
    }

    fn line(&self, device: &str) -> String {
        let res = match self.res {
            Res::Auto => "auto".to_string(),
            Res::Native => "native".to_string(),
            Res::Short(s) => s.to_string(),
        };
        format!("{device}\t{res}\t{}\t{}\t{}\t{}", self.fps, self.mbps, self.sharp as u8, self.relay_only as u8)
    }

    fn parse(line: &str) -> Option<(&str, Choice)> {
        let f: Vec<&str> = line.trim_end().split('\t').collect();
        let (device, res, fps, mbps, sharp, relay_only) = match f[..] {
            [d, r, f, m] => (d, r, f, m, "0", "0"),
            [d, r, f, m, s] => (d, r, f, m, s, "0"),
            [d, r, f, m, s, o] => (d, r, f, m, s, o),
            _ => return None,
        };
        let res = match res {
            "auto" => Res::Auto,
            "native" => Res::Native,
            s => Res::Short(s.parse().ok().filter(|&v| v >= 240)?),
        };
        let flag = |s: &str| match s {
            "0" => Some(false),
            "1" => Some(true),
            _ => None,
        };
        Some((
            device,
            Choice { res, fps: fps.parse().ok()?, mbps: mbps.parse().ok()?, sharp: flag(sharp)?, relay_only: flag(relay_only)? },
        ))
    }
}

fn path() -> PathBuf {
    crate::net::default_key_path().with_file_name("quality.txt")
}

fn load(path: &std::path::Path, device: &str) -> Option<Choice> {
    let text = std::fs::read_to_string(path).ok()?;
    text.lines().filter_map(Choice::parse).find(|(d, _)| *d == device).map(|(_, c)| c)
}

fn store(path: &std::path::Path, device: &str, choice: &Choice) -> anyhow::Result<()> {
    if cfg!(feature = "preview") {
        return Ok(());
    }
    crate::store::update_locked(path, |current| {
        let text = current.unwrap_or_default();
        let mut out: String = text
            .lines()
            .filter(|l| Choice::parse(l).is_some_and(|(d, _)| d != device))
            .map(|l| format!("{l}\n"))
            .collect();
        if *choice != Choice::default() {
            out += &format!("{}\n", choice.line(device));
        }
        Some(out.into_bytes())
    })
}

#[cfg(windows)]
fn screen_of(m: HMONITOR) -> Screen {
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(m, &mut mi as *mut MONITORINFOEXW as *mut MONITORINFO) }.as_bool() {
        return Screen { size: (0, 0), hz: 0, dpi_percent: 100 };
    }
    let r = mi.monitorInfo.rcMonitor;
    let size = ((r.right - r.left).clamp(0, 65535) as u16, (r.bottom - r.top).clamp(0, 65535) as u16);
    let mut dm = DEVMODEW { dmSize: size_of::<DEVMODEW>() as u16, ..Default::default() };
    let ok = unsafe { EnumDisplaySettingsW(PCWSTR(mi.szDevice.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }.as_bool();
    let (mut dx, mut dy) = (96u32, 96u32);
    let dpi_percent = if unsafe { GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok() && dx > 0 {
        ((dx * 100 + 48) / 96).clamp(100, 300) as u16
    } else {
        100
    };
    let hz = if ok && dm.dmDisplayFrequency > 1 {
        crate::monitors::normalize_refresh_hz(dm.dmDisplayFrequency).min(1000)
    } else {
        0
    };
    Screen { size, hz, dpi_percent }
}

/// The saved choice for `device` (before connecting: its 线路).
pub fn saved(device: &str) -> Choice {
    load(&path(), device).unwrap_or_default()
}

/// The session with `device` starts: its saved choice, or the command
/// line's frame rate and bitrate (not saved). Before the window exists the
/// screen is the one under the pointer.
pub fn start(device: &str, fps: Option<u8>, mbps: Option<f64>) {
    let session = QualitySession::new(device, fps, mbps);
    *PRIMARY.write().unwrap() = session;
}

/// The screen under the pointer.
#[cfg(windows)]
fn screen_at_pointer() -> Screen {
    let mut p = POINT::default();
    let _ = unsafe { GetCursorPos(&mut p) };
    screen_of(unsafe { MonitorFromPoint(p, MONITOR_DEFAULTTONEAREST) })
}

/// The screen under the pointer (size in pixels).
#[cfg(not(windows))]
fn screen_at_pointer() -> Screen {
    let (x, y) = crate::inject::cursor_location();
    let displays = crate::macsys::active_displays();
    let d = displays
        .iter()
        .copied()
        .find(|&d| {
            let b = crate::macsys::display_bounds(d);
            (x as i32) >= b.left && (x as i32) < b.right && (y as i32) >= b.top && (y as i32) < b.bottom
        })
        .or(displays.first().copied());
    let Some(d) = d else {
        return Screen { size: (0, 0), hz: 0, dpi_percent: 100 };
    };
    let (pw, ph) = crate::macsys::display_pixels(d);
    let b = crate::macsys::display_bounds(d);
    let scale = if b.width() > 0 { pw as f64 / b.width() as f64 } else { 1.0 };
    Screen {
        size: (pw.min(65535) as u16, ph.min(65535) as u16),
        hz: crate::monitors::normalize_refresh_hz(crate::macsys::display_hz(d)).min(1000),
        dpi_percent: ((scale * 100.0).round() as u16).clamp(100, 300),
    }
}

pub fn connect(ctrl: UnboundedSender<Msg>) {
    current().connect(ctrl)
}

pub fn connect_line(line: UnboundedSender<bool>) {
    current().connect_line(line)
}

pub fn line_offered() -> bool {
    current().line_offered()
}

pub fn choice() -> Choice {
    current().choice()
}

pub fn screen() -> Screen {
    current().screen()
}

pub fn follow_vdisplay_spec() -> VdisplaySpec {
    current().follow_vdisplay_spec()
}

/// Per-host virtual display preferences saved on the Windows controller.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VdisplayPref {
    pub last_display_id: String,
    pub has_auto: bool,
    pub auto_mode: bool,
    pub custom_w: u16,
    pub custom_h: u16,
    pub custom_hz: u16,
    pub auto_privacy: bool,
    pub lock_on_disconnect: bool,
    pub privacy_overlay: bool,
    pub remember_vdisplays: bool,
    pub remembered_vdisplays: Vec<VdisplaySpec>,
    pub monitor_dpi: BTreeMap<String, u16>,
    pub remember_monitor_dpi: bool,
}

impl Default for VdisplayPref {
    fn default() -> Self {
        Self {
            last_display_id: String::new(),
            has_auto: false,
            auto_mode: true,
            custom_w: crate::vdisplay::DEFAULT_WIDTH,
            custom_h: crate::vdisplay::DEFAULT_HEIGHT,
            custom_hz: crate::vdisplay::DEFAULT_HZ,
            auto_privacy: false,
            lock_on_disconnect: false,
            privacy_overlay: true,
            remember_vdisplays: false,
            remembered_vdisplays: Vec::new(),
            monitor_dpi: BTreeMap::new(),
            remember_monitor_dpi: false,
        }
    }
}

impl QualitySession {
    fn with_display_pref<R>(&self, f: impl FnOnce(&VdisplayPref) -> R) -> Option<R> {
        let dev = self.device_id()?;
        let mut cache = self.vdisp_cache.lock().unwrap();
        if cache.as_ref().is_none_or(|c| c.device != dev) {
            let pref = read_vdisp_pref(&self.vdisp_pref_path(), &dev);
            *cache = Some(VdispCache { device: dev, pref });
        }
        Some(f(&cache.as_ref().unwrap().pref))
    }

    pub(crate) fn display_pref(&self) -> VdisplayPref {
        self.with_display_pref(Clone::clone).unwrap_or_default()
    }

    pub(crate) fn update_display_pref(&self, f: impl FnOnce(&mut VdisplayPref)) {
        if let Some(device) = self.device_id() {
            if let Some(pref) = write_vdisp_pref(&self.vdisp_pref_path(), &device, f) {
                *self.vdisp_cache.lock().unwrap() = Some(VdispCache { device, pref });
            } else {
                *self.vdisp_cache.lock().unwrap() = None;
            }
        }
    }

    fn invalidate_display_pref(&self) {
        *self.vdisp_cache.lock().unwrap() = None;
    }

    fn saves_prefs(&self) -> bool {
        self.state.lock().unwrap().as_ref().is_some_and(|s| s.save)
    }

    fn vdisp_pref_path(&self) -> PathBuf { self.prefs.with_file_name("vdisplay-view.txt") }
}

fn parse_remembered_vdisplays(s: &str) -> Vec<VdisplaySpec> {
    if s.is_empty() {
        return Vec::new();
    }
    s.split(',')
        .filter_map(|item| {
            let (wh, hz_dpi) = item.split_once('@')?;
            let (w, h) = wh.split_once('x')?;
            let (hz, dpi) = hz_dpi.split_once(':')?;
            let (w, h, hz) = crate::vdisplay::validate_spec(w.parse().ok()?, h.parse().ok()?, hz.parse().ok()?).ok()?;
            let dpi_percent = dpi.parse::<u16>().ok()?;
            Some(VdisplaySpec { width: w, height: h, hz, dpi_percent })
        })
        .take(crate::proto::MAX_REMEMBERED_VDISPLAYS)
        .collect()
}

fn format_remembered_vdisplays(specs: &[VdisplaySpec]) -> String {
    specs
        .iter()
        .take(crate::proto::MAX_REMEMBERED_VDISPLAYS)
        .map(|s| format!("{}x{}@{}:{}", s.width, s.height, s.hz, s.dpi_percent))
        .collect::<Vec<_>>()
        .join(",")
}

fn format_vdisp_pref_line(device: &str, p: &VdisplayPref) -> String {
    let clean_id = p.last_display_id.replace(['\t', '\r', '\n'], "");
    let remembered = format_remembered_vdisplays(&p.remembered_vdisplays);
    let dpi = serde_json::to_string(&p.monitor_dpi).expect("string keys and integer values");
    format!(
        "{device}\t{clean_id}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{remembered}\t{dpi}\t{}\t{}",
        p.has_auto as u8,
        p.auto_mode as u8,
        p.custom_w,
        p.custom_h,
        p.custom_hz,
        p.auto_privacy as u8,
        p.lock_on_disconnect as u8,
        p.remember_vdisplays as u8,
        p.remember_monitor_dpi as u8,
        p.privacy_overlay as u8,
    )
}

fn parse_vdisp_pref_line(line: &str) -> Option<(&str, VdisplayPref)> {
    let f: Vec<&str> = line.trim_end().split('\t').collect();
    if f.len() < 6 {
        return None;
    }
    let dev = f[0];
    if dev.is_empty() {
        return None;
    }
    Some((
        dev,
        VdisplayPref {
            last_display_id: f[1].to_string(),
            has_auto: f[2] == "1",
            auto_mode: f[3] != "0",
            custom_w: f[4].parse().unwrap_or(crate::vdisplay::DEFAULT_WIDTH),
            custom_h: f[5].parse().unwrap_or(crate::vdisplay::DEFAULT_HEIGHT),
            custom_hz: f.get(6).and_then(|s| s.parse().ok()).unwrap_or(crate::vdisplay::DEFAULT_HZ),
            auto_privacy: f.get(7).is_some_and(|s| *s == "1"),
            lock_on_disconnect: f.get(8).is_some_and(|s| *s == "1"),
            remember_vdisplays: f.get(9).is_some_and(|s| *s == "1"),
            remembered_vdisplays: f.get(10).map(|s| parse_remembered_vdisplays(s)).unwrap_or_default(),
            monitor_dpi: f.get(11).and_then(|s| serde_json::from_str(s).ok()).unwrap_or_default(),
            remember_monitor_dpi: f.get(12).is_some_and(|s| *s == "1"),
            privacy_overlay: f.get(13).is_none_or(|s| *s != "0"),
        },
    ))
}

pub fn vdisp_pref(device: &str) -> VdisplayPref {
    let session = current();
    if session.device_id().as_deref() == Some(device) {
        session.display_pref()
    } else {
        read_vdisp_pref(&session.vdisp_pref_path(), device)
    }
}

fn read_vdisp_pref(path: &std::path::Path, device: &str) -> VdisplayPref {
    let Ok(text) = std::fs::read_to_string(path) else {
        return VdisplayPref::default();
    };
    text.lines()
        .filter_map(parse_vdisp_pref_line)
        .find(|(d, _)| *d == device)
        .map(|(_, p)| p)
        .unwrap_or_default()
}

pub fn current_device_id() -> Option<String> {
    current().device_id()
}

pub fn save_vdisp_pref(device: &str, f: impl FnOnce(&mut VdisplayPref)) {
    let session = current();
    if session.device_id().as_deref() == Some(device) {
        session.update_display_pref(f);
    } else {
        write_vdisp_pref(&session.vdisp_pref_path(), device, f);
    }
}

fn write_vdisp_pref(path: &std::path::Path, device: &str, f: impl FnOnce(&mut VdisplayPref)) -> Option<VdisplayPref> {
    if cfg!(feature = "preview") {
        return None;
    }
    let mut saved: Option<VdisplayPref> = None;
    let result = crate::store::update_locked(path, |current| {
        let text = current.unwrap_or_default();
        let mut p = text
            .lines()
            .filter_map(parse_vdisp_pref_line)
            .find(|(d, _)| *d == device)
            .map(|(_, p)| p)
            .unwrap_or_default();
        let before = p.clone();
        f(&mut p);
        saved = Some(p.clone());
        if p == before {
            return None;
        }
        let mut out: String = text
            .lines()
            .filter(|l| parse_vdisp_pref_line(l).is_some_and(|(d, _)| d != device))
            .map(|l| format!("{l}\n"))
            .collect();
        out += &format!("{}\n", format_vdisp_pref_line(device, &p));
        Some(out.into_bytes())
    });
    if let Err(e) = result {
        log!("virtual display preference not saved: {e:#}");
        return None;
    }
    saved
}

fn vdisplay_hello_mode(pref: &VdisplayPref) -> u8 {
    match (pref.has_auto, pref.auto_mode) {
        (true, true) => 1,
        (true, false) => 2,
        // auto_mode defaults to true; false means the user explicitly chose custom.
        (false, false) => crate::privacy::PRIVACY_CUSTOM_ONLY,
        (false, true) => 0,
    }
}

pub fn build_vdisp_hello(device: &str, read_only: bool) -> VdisplayHello {
    let pref = vdisp_pref(device);
    let follow = follow_vdisplay_spec();
    let custom = VdisplaySpec {
        width: pref.custom_w,
        height: pref.custom_h,
        hz: pref.custom_hz,
        dpi_percent: follow.dpi_percent,
    };
    let auto_mode = vdisplay_hello_mode(&pref);
    VdisplayHello {
        auto_spec: follow,
        auto_mode,
        saved_spec: custom,
        last_display_id: pref.last_display_id,
        read_only,
        auto_privacy: pref.auto_privacy,
        rejoin: false,
        prefer_physical: !pref.privacy_overlay,
    }
}

#[cfg(not(windows))]
pub fn toggle_auto_privacy() -> bool {
    current().toggle_auto_privacy()
}

pub fn lock_on_disconnect() -> bool {
    current().lock_on_disconnect()
}

#[cfg(not(windows))]
pub fn toggle_lock_on_disconnect() -> bool {
    current().toggle_lock_on_disconnect()
}

pub fn remember_vdisplays() -> bool {
    current().remember_vdisplays()
}

pub fn remembered_vdisplays() -> Vec<VdisplaySpec> {
    current().remembered_vdisplays()
}

pub fn set_remember_vdisplays(on: bool, specs: Option<Vec<VdisplaySpec>>) {
    current().set_remember_vdisplays(on, specs)
}

pub fn set_remembered_vdisplays(specs: Vec<VdisplaySpec>) {
    current().set_remembered_vdisplays(specs)
}

pub fn restore_vdisplays(device: &str, read_only: bool) -> Vec<VdisplaySpec> {
    if read_only {
        return Vec::new();
    }
    let pref = vdisp_pref(device);
    if !pref.remember_vdisplays {
        return Vec::new();
    }
    pref.remembered_vdisplays.into_iter().take(crate::proto::MAX_REMEMBERED_VDISPLAYS).collect()
}

pub fn choose(f: impl FnOnce(&mut Choice)) {
    current().choose(f)
}

pub fn line_used(relay_only: bool, save: bool) {
    current().line_used(relay_only, save)
}

fn send(s: &State) {
    if let Some(c) = &s.ctrl {
        let _ = c.send(Msg::Quality(s.choice.quality(s.screen)));
    }
}

#[cfg(windows)]
pub fn follow_window(hwnd: HWND) {
    current().follow_window(hwnd)
}

#[cfg(not(windows))]
pub fn follow_window() {
    current().follow_window()
}

/// Every window of a device takes the picture its siblings chose: the choice
/// is kept in the device's line, so a window only has to watch that file and
/// ask its own host session for the same picture.
pub fn follow_shared(device: String) {
    let session = current();
    if session.device_id().as_deref() == Some(&device) { follow_shared_for(session); }
}

pub fn follow_shared_for(session: std::sync::Arc<QualitySession>) {
    if !session.saves_prefs() {
        return;
    }
    let prefs = session.prefs.clone();
    let vdisp_prefs = session.vdisp_pref_path();
    let session = std::sync::Arc::downgrade(&session);
    if let Err(e) = std::thread::Builder::new().name("follow-picture".into()).spawn(crate::session_log::log_worker(move || {
        let mut seen = stamp(&prefs);
        let mut vdisp_seen = stamp(&vdisp_prefs);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(1200));
            let Some(session) = session.upgrade() else { break };
            let mut changed = false;
            let now = stamp(&prefs);
            if now != seen {
                seen = now;
                if session.reload() { changed = true; }
            }
            let vdisp_now = stamp(&vdisp_prefs);
            if vdisp_now != vdisp_seen {
                vdisp_seen = vdisp_now;
                session.invalidate_display_pref();
                changed = true;
            }
            if changed { session.refresh(); }
        }
    })) { log!("picture watcher not started: {e}"); }
}

/// When the file last changed, to notice a choice made in another window.
fn stamp(path: &std::path::Path) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// The file's picture is not this window's: one of the four settings the
/// windows share differs. 线路 is not one of them: a window keeps its route.
fn takes(now: &Choice, file: &Choice) -> bool {
    now.res != file.res || now.fps != file.fps || now.mbps != file.mbps || now.sharp != file.sharp
}

pub fn set_streaming(size: (u32, u32), streaming: Streaming) {
    current().set_streaming(size, streaming)
}

pub fn streaming() -> Option<((u32, u32), Streaming)> {
    current().streaming()
}

pub fn host_mac() -> bool {
    current().host_mac()
}

impl QualitySession {
    pub fn new(device: &str, fps: Option<u8>, mbps: Option<f64>) -> std::sync::Arc<Self> {
        Self::at(path(), device, fps, mbps)
    }

    pub(crate) fn at(prefs: PathBuf, device: &str, fps: Option<u8>, mbps: Option<f64>) -> std::sync::Arc<Self> {
        let session = std::sync::Arc::new(Self::empty_at(prefs));
        let mut choice = load(&session.prefs, device).unwrap_or_default();
        let save = fps.is_none() && mbps.is_none();
        if let Some(f) = fps {
            choice.fps = f;
        }
        if let Some(m) = mbps {
            choice.mbps = m.clamp(1.0, 1000.0).round() as u16;
        }
        let screen = screen_at_pointer();
        log!("picture: {choice:?} on a {}x{} screen at {} Hz", screen.size.0, screen.size.1, screen.hz);
        *session.state.lock().unwrap() =
            Some(State { device: device.to_string(), choice, save, screen, ctrl: None, line: None, streaming: None });
        session
    }

    /// Where to send later choices.
    pub fn connect(&self, ctrl: UnboundedSender<Msg>) {
        if let Some(s) = self.state.lock().unwrap().as_mut() {
            s.ctrl = Some(ctrl);
        }
    }

    /// The menu offers 线路; its choices go to `line`.
    pub fn connect_line(&self, line: UnboundedSender<bool>) {
        if let Some(s) = self.state.lock().unwrap().as_mut() {
            s.line = Some(line);
        }
    }

    pub fn line_offered(&self) -> bool {
        self.state.lock().unwrap().as_ref().is_some_and(|s| s.line.is_some())
    }

    pub fn choice(&self) -> Choice {
        self.state.lock().unwrap().as_ref().map(|s| s.choice).unwrap_or_default()
    }

    /// The screen the session window is on (the one under the pointer before it opens).
    pub fn screen(&self) -> Screen {
        self.state.lock().unwrap().as_ref().map_or(Screen { size: (0, 0), hz: 0, dpi_percent: 100 }, |s| s.screen)
    }

    /// "Follow controller" virtual display spec matching the monitor holding the viewer window
    /// (clamped to 1280..=3840 long side, 720..=2160 short side, 60..=240 Hz, even pixels).
    pub fn follow_vdisplay_spec(&self) -> VdisplaySpec {
        let s = self.screen();
        let (mut w, mut h) = if s.size.0 >= 640 && s.size.1 >= 480 { s.size } else { (1920, 1080) };
        if w >= h {
            w = (w.clamp(crate::vdisplay::MIN_LONG_SIDE, crate::vdisplay::MAX_LONG_SIDE)) & !1;
            h = (h.clamp(crate::vdisplay::MIN_SHORT_SIDE, crate::vdisplay::MAX_SHORT_SIDE)) & !1;
        } else {
            w = (w.clamp(crate::vdisplay::MIN_SHORT_SIDE, crate::vdisplay::MAX_SHORT_SIDE)) & !1;
            h = (h.clamp(crate::vdisplay::MIN_LONG_SIDE, crate::vdisplay::MAX_LONG_SIDE)) & !1;
        }
        let hz = if s.hz >= crate::vdisplay::MIN_HZ {
            s.hz.clamp(crate::vdisplay::MIN_HZ, crate::vdisplay::MAX_HZ)
        } else {
            60
        };
        VdisplaySpec { width: w, height: h, hz, dpi_percent: s.dpi_percent.clamp(100, 300) }
    }

    pub fn device_id(&self) -> Option<String> {
        self.state.lock().unwrap().as_ref().map(|s| s.device.clone())
    }

    pub fn toggle_auto_privacy(&self) -> bool {
        let mut next = false;
        self.update_display_pref(|p| {
            p.auto_privacy = !p.auto_privacy;
            next = p.auto_privacy;
        });
        next
    }

    pub fn lock_on_disconnect(&self) -> bool {
        self.with_display_pref(|p| p.lock_on_disconnect).unwrap_or(false)
    }

    pub fn toggle_lock_on_disconnect(&self) -> bool {
        let mut next = false;
        self.update_display_pref(|p| {
            p.lock_on_disconnect = !p.lock_on_disconnect;
            next = p.lock_on_disconnect;
        });
        next
    }

    pub fn privacy_overlay(&self) -> bool {
        self.with_display_pref(|p| p.privacy_overlay).unwrap_or(true)
    }

    pub fn set_privacy_overlay(&self, on: bool) {
        self.update_display_pref(|p| {
            p.privacy_overlay = on;
        });
    }

    pub fn remember_vdisplays(&self) -> bool {
        self.with_display_pref(|p| p.remember_vdisplays).unwrap_or(false)
    }

    pub fn remembered_vdisplays(&self) -> Vec<VdisplaySpec> {
        self.with_display_pref(|p| p.remembered_vdisplays.clone()).unwrap_or_default()
    }

    pub fn set_remember_vdisplays(&self, on: bool, specs: Option<Vec<VdisplaySpec>>) {
        self.update_display_pref(|p| {
            p.remember_vdisplays = on;
            if let Some(mut list) = specs {
                list.truncate(crate::proto::MAX_REMEMBERED_VDISPLAYS);
                p.remembered_vdisplays = list;
            }
        });
    }

    pub fn set_remembered_vdisplays(&self, mut specs: Vec<VdisplaySpec>) {
        specs.truncate(crate::proto::MAX_REMEMBERED_VDISPLAYS);
        self.update_display_pref(|p| {
            p.remembered_vdisplays = specs;
        });
    }

    /// The menu changed the choice: keep it and tell the host, or for 线路 the
    /// connection.
    pub fn choose(&self, f: impl FnOnce(&mut Choice)) {
        let mut g = self.state.lock().unwrap();
        let Some(s) = g.as_mut() else { return };
        let before = s.choice;
        f(&mut s.choice);
        if s.choice == before {
            return;
        }
        log!("picture: {:?}", s.choice);
        if s.save
            && let Err(e) = store(&self.prefs, &s.device, &s.choice)
        {
            log!("picture choice not saved: {e}");
        }
        if s.choice.relay_only != before.relay_only {
            if let Some(l) = &s.line {
                let _ = l.send(s.choice.relay_only);
            }
        } else {
            send(s);
        }
    }

    /// The 线路 the connection uses, when not the one chosen: the relay did not
    /// answer (saved, so the menu and the next session show what is in use), or
    /// the command line's (`save` false, for tests).
    pub fn line_used(&self, relay_only: bool, save: bool) {
        let mut g = self.state.lock().unwrap();
        let Some(s) = g.as_mut() else { return };
        if s.choice.relay_only == relay_only {
            return;
        }
        s.choice.relay_only = relay_only;
        if save
            && s.save
            && let Err(e) = store(&self.prefs, &s.device, &s.choice)
        {
            log!("picture choice not saved: {e}");
        }
        drop(g);
        self.refresh();
    }

    /// The session window moved or changed size, or a display changed (its
    /// thread): with 自动, another screen size or refresh rate asks the host for
    /// another picture.
    #[cfg(windows)]
    pub fn follow_window(&self, hwnd: HWND) {
        self.follow_screen(screen_of(unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) }));
    }

    /// The session window is on another screen now (the Mac viewer: the screen
    /// under the pointer when the window moved).
    #[cfg(not(windows))]
    pub fn follow_window(&self) {
        self.follow_screen(screen_at_pointer());
    }

    fn follow_screen(&self, screen: Screen) {
        if screen.size.0 == 0 {
            return;
        }
        let mut g = self.state.lock().unwrap();
        let Some(s) = g.as_mut() else { return };
        if s.screen == screen {
            return;
        }
        let before = s.choice.quality(s.screen);
        s.screen = screen;
        if s.choice.quality(screen) != before {
            log!("picture: now on a {}x{} screen at {} Hz", screen.size.0, screen.size.1, screen.hz);
            send(s);
        }
    }

    /// Take the file's picture and ask the host for it. A device without a line is
    /// back at the defaults, which is a choice too.
    fn reload(&self) -> bool {

        let mut g = self.state.lock().unwrap();
        let Some(s) = g.as_mut() else { return false };
        let want = load(&self.prefs, &s.device).unwrap_or_default();
        // The command line said what this window shows: it is not in the file.
        if !s.save {
            return false;
        }
        if !takes(&s.choice, &want) {
            return false;
        }
        s.choice.res = want.res;
        s.choice.fps = want.fps;
        s.choice.mbps = want.mbps;
        s.choice.sharp = want.sharp;
        log!("picture: the same as the other windows: {:?}", s.choice);
        send(s);
        true
    }

    /// The host said what it streams now (`Msg::Info`).
    pub fn set_streaming(&self, size: (u32, u32), streaming: Streaming) {
        if let Some(s) = self.state.lock().unwrap().as_mut() {
            s.streaming = Some((size, streaming));
        }
        self.refresh();
    }

    /// For the menu's last line: what the host streams now, if it said.
    pub fn streaming(&self) -> Option<((u32, u32), Streaming)> {
        self.state.lock().unwrap().as_ref().and_then(|s| s.streaming)
    }

    /// The host is a Mac (it said so in `Msg::Info`).
    pub fn host_mac(&self) -> bool {
        self.streaming().is_some_and(|(_, s)| s.host_mac)
    }

    /// Frames come no faster than the screen the session window is on shows
    /// them: what the host said it streams, else what was asked for.
    pub fn frames_fit_screen(&self) -> bool {
        let g = self.state.lock().unwrap();
        let Some(s) = g.as_ref() else { return false };
        let fps = match s.streaming {
            Some((_, st)) => st.fps,
            None => s.choice.fps_on(s.screen),
        };
        s.screen.hz > 1 && u16::from(fps) <= s.screen.hz
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn issue33_manual_custom_does_not_enable_headless_auto() {
        assert_eq!(vdisplay_hello_mode(&VdisplayPref::default()), 0);
        let (_, p) = parse_vdisp_pref_line("peer\t\t0\t0\t2560\t1440\t120\t1\t0").unwrap();
        assert_eq!(vdisplay_hello_mode(&p), crate::privacy::PRIVACY_CUSTOM_ONLY);
        assert!(!p.has_auto);
        assert_eq!(vdisplay_hello_mode(&VdisplayPref { has_auto: true, ..p }), 2);
    }

    #[test]
    fn vdisp_pref_remember_round_trip_and_legacy_compat() {
        for legacy in [
            "peer\tdisp1\t1\t0\t1920\t1080",
            "peer\tdisp1\t1\t0\t1920\t1080\t120",
            "peer\tdisp1\t1\t0\t1920\t1080\t120\t1",
            "peer\tdisp1\t1\t0\t1920\t1080\t120\t1\t1",
        ] {
            let (dev, p) = parse_vdisp_pref_line(legacy).unwrap();
            assert_eq!(dev, "peer");
            assert!(!p.remember_vdisplays);
            assert!(p.remembered_vdisplays.is_empty());
            assert!(p.monitor_dpi.is_empty());
            assert!(!p.remember_monitor_dpi);
        }

        let specs = vec![
            VdisplaySpec { width: 2560, height: 1440, hz: 120, dpi_percent: 150 },
            VdisplaySpec { width: 1920, height: 1080, hz: 60, dpi_percent: 0 },
        ];
        let pref = VdisplayPref {
            last_display_id: "id-1".into(),
            remember_vdisplays: true,
            remembered_vdisplays: specs.clone(),
            monitor_dpi: BTreeMap::from([("panel\\with\ttab".into(), 225)]),
            remember_monitor_dpi: true,
            ..Default::default()
        };
        let line = format_vdisp_pref_line("peer", &pref);
        assert_eq!(parse_vdisp_pref_line(&line), Some(("peer", pref)));

        // Toggle ON with empty list must survive trim_end() on trailing tab.
        let empty_on = VdisplayPref { remember_vdisplays: true, ..Default::default() };
        let line = format_vdisp_pref_line("peer", &empty_on);
        assert_eq!(parse_vdisp_pref_line(&line), Some(("peer", empty_on)));

        // Cap at MAX_REMEMBERED_VDISPLAYS and skip malformed entries.
        let raw = "1920x1080@60:100,bad,2560x1440@120:125,1280x720@60:100,3840x2160@60:200,1920x1080@144:100";
        assert_eq!(parse_remembered_vdisplays(raw).len(), crate::proto::MAX_REMEMBERED_VDISPLAYS);
    }

    #[test]
    fn lines_round_trip() {
        for c in [
            Choice::default(),
            Choice { res: Res::Native, fps: 144, mbps: 80, sharp: true, relay_only: false },
            Choice { res: Res::Short(1080), fps: 30, mbps: 5, sharp: false, relay_only: true },
        ] {
            let line = c.line("abc");
            assert_eq!(Choice::parse(&line), Some(("abc", c)), "{line}");
        }
        assert_eq!(Choice::parse("abc\t100\t60\t0"), None, "no such resolution");
        assert_eq!(Choice::parse("abc\tauto\t60"), None);
        let auto = Choice::default();
        assert_eq!(Choice::parse("abc\tauto\t0\t0"), Some(("abc", auto)));
        let before_sharp = Choice { res: Res::Short(720), fps: 30, mbps: 5, ..auto };
        assert_eq!(Choice::parse("abc\t720\t30\t5"), Some(("abc", before_sharp)));
        let before_line = Choice { sharp: true, ..before_sharp };
        assert_eq!(Choice::parse("abc\t720\t30\t5\t1"), Some(("abc", before_line)));
        assert_eq!(Choice::parse("abc\t720\t30\t5\t1\t2"), None);
    }

    #[test]
    fn a_picture_from_another_window_leaves_the_route_alone() {
        let mine = Choice { res: Res::Short(1080), fps: 60, mbps: 20, sharp: true, relay_only: true };
        assert!(!takes(&mine, &mine));
        assert!(!takes(&mine, &Choice { relay_only: false, ..mine }), "线路 is each window's own");
        assert!(takes(&mine, &Choice { fps: 30, ..mine }));
        assert!(takes(&mine, &Choice { sharp: false, ..mine }));
        assert!(takes(&mine, &Choice { res: Res::Native, ..mine }));
        assert!(takes(&mine, &Choice { mbps: 5, ..mine }));
    }

    #[test]
    fn what_the_host_is_asked_for() {
        let screen = Screen { size: (2560, 1440), hz: 165, dpi_percent: 100 };
        let q = Choice::default().quality(screen);
        assert_eq!((q.fit_w, q.fit_h, q.short, q.fps, q.kbps, q.yuv444, q.auto_fps), (2560, 1440, 0, 144, 0, false, true));
        let q = Choice { res: Res::Short(720), fps: 30, mbps: 10, sharp: true, relay_only: false }.quality(screen);
        assert_eq!((q.fit_w, q.fit_h, q.short, q.fps, q.kbps, q.yuv444, q.auto_fps), (0, 0, 720, 30, 10_000, true, false));
        let q = Choice { res: Res::Native, fps: 120, ..Choice::default() }.quality(screen);
        assert_eq!((q.fit_w, q.fit_h, q.short, q.auto_fps), (0, 0, 0, false));
    }

    #[test]
    fn auto_frame_rate_follows_the_screen() {
        let auto = Choice::default();
        assert_eq!(auto.fps_on(Screen { size: (2880, 1920), hz: 120, dpi_percent: 100 }), 120);
        assert_eq!(auto.fps_on(Screen { size: (1920, 1080), hz: 59, dpi_percent: 100 }), 59);
        assert_eq!(auto.fps_on(Screen { size: (1920, 1080), hz: 240, dpi_percent: 100 }), 144, "at most the menu's highest");
        assert_eq!(auto.fps_on(Screen { size: (1920, 1080), hz: 0, dpi_percent: 100 }), 60, "unknown");
        assert_eq!(auto.fps_on(Screen { size: (1920, 1080), hz: 1, dpi_percent: 100 }), 60, "the hardware's default");
        let fixed = Choice { fps: 30, ..auto };
        assert_eq!(fixed.fps_on(Screen { size: (1920, 1080), hz: 120, dpi_percent: 100 }), 30);
    }
}
