//! The look all windows share: one palette (0xRRGGBB) for the egui lobby and
//! the GDI windows, and the native frame coloured to match it, so the title
//! bar and the content read as one surface. The frame keeps everything
//! Windows does (snap layouts, resizing, the caption buttons). Caption and
//! border colours need Windows 11; on Windows 10 those calls fail and the
//! frame stays the system's.

use std::{
    path::Path,
    sync::{
        Once,
        atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering},
    },
};

#[cfg(windows)]
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, WPARAM},
        Graphics::Dwm::{
            DWM_SYSTEMBACKDROP_TYPE, DWMSBT_TRANSIENTWINDOW, DWMWA_BORDER_COLOR, DWMWA_CAPTION_COLOR,
            DWMWA_COLOR_DEFAULT, DWMWA_COLOR_NONE, DWMWA_SYSTEMBACKDROP_TYPE, DWMWA_USE_IMMERSIVE_DARK_MODE,
            DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_DEFAULT, DWMWCP_ROUND, DWMWINDOWATTRIBUTE,
            DwmExtendFrameIntoClientArea, DwmSetWindowAttribute,
        },
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            Controls::MARGINS,
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::{
                HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadIconW, LoadImageW, SM_CXICON,
                SM_CXSMICON, SM_CYICON, SM_CYSMICON, SendMessageW, WM_SETICON,
            },
        },
    },
    core::PCWSTR,
};

#[cfg(windows)]
use crate::gdi::rgb;

/// Fallback dark surface for the lobby host window before first frame.
pub const CHROME: u32 = 0x1b1c20;
/// The window border.
pub const BORDER: u32 = 0x313338;

/// Colours the native frame of a top-level window: dark caption buttons,
/// the caption in `caption` (the surface right below it), a quiet border,
/// round corners. Call it before the window is first shown, or the light
/// frame flashes.
#[cfg(windows)]
pub fn frame(hwnd: HWND, caption: u32) {
    set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &1i32); // TRUE
    set(hwnd, DWMWA_CAPTION_COLOR, &rgb(caption));
    set(hwnd, DWMWA_BORDER_COLOR, &rgb(BORDER));
    set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
}

/// Corners as the system decides for the session window: round, except
/// while the picture goes to the screen directly. A forced round corner makes
/// the desktop compositor draw every frame instead (measured 2026-11-20 on a
/// 120 Hz laptop: 15-20 ms from Present to the screen and 10% of frames never
/// shown, against 5-11 ms and none).
#[cfg(windows)]
pub fn system_corners(hwnd: HWND) {
    set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_DEFAULT);
}

/// The exe's icon resource (see build.rs).
#[cfg(windows)]
const ICON_ID: PCWSTR = PCWSTR(1 as _);

/// The app's icon for a window class; Windows takes the small one from the
/// same resource. A null icon if it is missing, so the window still opens.
#[cfg(windows)]
pub fn icon() -> HICON {
    unsafe { LoadIconW(GetModuleHandleW(None).ok().map(Into::into), ICON_ID).unwrap_or_default() }
}

/// Gives a window whose class is not ours (the lobby's) the app's icon, each
/// size drawn for its place instead of scaled from one picture.
#[cfg(windows)]
pub fn set_icon(hwnd: HWND) {
    unsafe {
        let inst = GetModuleHandleW(None).ok().map(Into::into);
        let dpi = GetDpiForWindow(hwnd);
        for (which, cx, cy) in [(ICON_BIG, SM_CXICON, SM_CYICON), (ICON_SMALL, SM_CXSMICON, SM_CYSMICON)] {
            let size = (GetSystemMetricsForDpi(cx, dpi), GetSystemMetricsForDpi(cy, dpi));
            if let Ok(h) = LoadImageW(inst, ICON_ID, IMAGE_ICON, size.0, size.1, LR_DEFAULTCOLOR) {
                SendMessageW(hwnd, WM_SETICON, Some(WPARAM(which as usize)), Some(LPARAM(h.0 as isize)));
            }
        }
    }
}

/// Whether the lobby's window has the system's acrylic backdrop attached.
static BACKDROP: AtomicBool = AtomicBool::new(false);
/// Whether the lobby's active DXGI swap chain preserves alpha for DWM glass
/// (`Sequential` = true, `FlipDiscard` with `DXGI_ALPHA_MODE_IGNORE` = false).
static LOBBY_SWAP_ALPHA: AtomicBool = AtomicBool::new(true);
/// Whether Windows' system-wide "Transparency effects" toggle is on
/// (`Personalize\EnableTransparency`). Read once and again on `WM_SETTINGCHANGE`.
static SYS_TRANSPARENCY: AtomicBool = AtomicBool::new(true);
static SYS_TRANSPARENCY_READ: Once = Once::new();

/// Updates whether the lobby's swap chain can composite alpha onto the DWM
/// acrylic backdrop. When false, [`glass`] returns false so the lobby paints
/// its opaque `solid` surface instead of premultiplied low-alpha RGB.
pub fn set_lobby_swap_alpha(enabled: bool) {
    LOBBY_SWAP_ALPHA.store(enabled, Ordering::Relaxed);
}

/// Whether the lobby window has `DWMSBT_TRANSIENTWINDOW` attached (regardless
/// of whether Windows' transparency effects toggle is currently enabled).
pub fn has_backdrop() -> bool {
    BACKDROP.load(Ordering::Relaxed)
}

/// Whether Windows' "Transparency effects" setting is enabled.
pub fn transparency_enabled() -> bool {
    SYS_TRANSPARENCY_READ.call_once(|| SYS_TRANSPARENCY.store(read_system_transparency(), Ordering::Relaxed));
    SYS_TRANSPARENCY.load(Ordering::Relaxed)
}

/// Reads Windows' "Transparency effects" setting again; true if it changed.
pub fn refresh_transparency() -> bool {
    let before = transparency_enabled();
    let now = read_system_transparency();
    SYS_TRANSPARENCY_READ.call_once(|| {});
    SYS_TRANSPARENCY.store(now, Ordering::Relaxed);
    now != before
}

#[cfg(windows)]
fn read_system_transparency() -> bool {
    crate::reg::Key::open(crate::reg::HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.dword("EnableTransparency"))
        .map_or(true, |v| v != 0)
}

/// Whether the lobby's window currently shows the system's translucent acrylic
/// backdrop; when false (older Windows, failed DWM call, Windows'
/// "Transparency effects" disabled, or an opaque `FlipDiscard` swap chain),
/// the lobby paints its opaque `solid` surface.
pub fn glass() -> bool {
    has_backdrop() && transparency_enabled() && LOBBY_SWAP_ALPHA.load(Ordering::Relaxed)
}

#[cfg(windows)]
fn win_build() -> u32 {
    crate::reg::Key::open(crate::reg::HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion")
        .and_then(|k| k.text("CurrentBuildNumber"))
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .unwrap_or(0)
}

/// Suppresses DWM's default caption background so Windows' "Show accent color
/// on title bars and window borders" (`DWM\ColorPrevalence = 1`) never paints
/// a solid accent stripe across the top of a custom-drawn translucent frame.
#[cfg(windows)]
fn suppress_caption_color(hwnd: HWND) {
    if !set_ok(hwnd, DWMWA_CAPTION_COLOR, &DWMWA_COLOR_NONE) {
        set(hwnd, DWMWA_CAPTION_COLOR, &DWMWA_COLOR_DEFAULT);
    }
}

/// Puts the system's acrylic backdrop behind the whole window (the frame
/// extended into the client area) and says whether it took. Needs Windows 11
/// 22H2 (build 22621); older systems and failed calls keep the window opaque.
/// While Windows' transparency effects are off, [`glass`] returns false so the
/// lobby paints its clean opaque palette, and switches back to acrylic live
/// when transparency is re-enabled.
#[cfg(windows)]
pub fn backdrop(hwnd: HWND) -> bool {
    let build = win_build();
    if build < 22621 {
        crate::log!("lobby: backdrop: build {build} < 22621, staying opaque");
        return false;
    }
    let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    let ok = unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &DWMSBT_TRANSIENTWINDOW as *const _ as *const _,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok()
            && DwmExtendFrameIntoClientArea(hwnd, &all).is_ok()
    };
    let trans = transparency_enabled();
    crate::log!(
        "lobby: backdrop: {}",
        if ok {
            if trans { "acrylic" } else { "acrylic attached (system transparency off, painting solid)" }
        } else {
            "failed, staying opaque"
        }
    );
    if ok {
        // Suppress DWM's caption fill (`DWMWA_COLOR_NONE`) instead of
        // `DWMWA_COLOR_DEFAULT`, which paints the user's accent color across
        // the caption zone when `DWM\ColorPrevalence = 1`.
        suppress_caption_color(hwnd);
        BACKDROP.store(true, Ordering::Relaxed);
    }
    ok
}

/// Applies Windows 11 native Acrylic (`DWMSBT_TRANSIENTWINDOW`), borderless frame
/// (`DWMWA_COLOR_NONE`), native rounded corners (`DWMWCP_ROUND`), and active
/// dark/light mode to a floating bar or popup window (`WS_POPUP`, not `WS_EX_LAYERED`).
#[cfg(windows)]
pub fn floating_backdrop(hwnd: HWND) -> bool {
    set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &i32::from(!light()));
    set(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &DWMWCP_ROUND);
    set(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    suppress_caption_color(hwnd);
    if win_build() < 22621 {
        return false;
    }
    let all = MARGINS { cxLeftWidth: -1, cxRightWidth: -1, cyTopHeight: -1, cyBottomHeight: -1 };
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_SYSTEMBACKDROP_TYPE,
            &DWMSBT_TRANSIENTWINDOW as *const _ as *const _,
            size_of::<DWM_SYSTEMBACKDROP_TYPE>() as u32,
        )
        .is_ok()
            && DwmExtendFrameIntoClientArea(hwnd, &all).is_ok()
    }
}

/// Re-applies dark/light DWM tone and borderless attribute to an existing
/// floating glass window when the theme changes.
#[cfg(windows)]
pub fn refresh_floating_backdrop(hwnd: HWND) {
    set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &i32::from(!light()));
    set(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    suppress_caption_color(hwnd);
}

#[path = "theme_settings.rs"]
mod settings;
pub use settings::{ThemeAxes, ThemePref, ThemeStyle};

impl ThemePref {
    fn to_u8(self) -> u8 {
        match self {
            ThemePref::Auto => 0,
            ThemePref::Light => 1,
            ThemePref::Dark => 2,
        }
    }

    fn from_u8(v: u8) -> Self {
        match v {
            1 => ThemePref::Light,
            2 => ThemePref::Dark,
            _ => ThemePref::Auto,
        }
    }
}

impl ThemeStyle {
    pub const fn to_u8(self) -> u8 {
        match self {
            ThemeStyle::Glow => 0,
            ThemeStyle::Aurora => 1,
            ThemeStyle::Beam => 2,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => ThemeStyle::Aurora,
            2 => ThemeStyle::Beam,
            _ => ThemeStyle::Glow,
        }
    }
}

impl ThemeAxes {
    pub const fn pack(self) -> u64 {
        let a = self.clamped();
        (a.hue as u64)
            | ((a.harmony as u64) << 9)
            | ((a.vivid as u64) << 16)
            | ((a.angle as u64) << 23)
            | ((a.motion as u64) << 32)
            | ((a.style.to_u8() as u64) << 39)
    }

    pub const fn unpack(v: u64) -> Self {
        Self {
            hue: (v & 0x1ff) as u16,
            harmony: ((v >> 9) & 0x7f) as u8,
            vivid: ((v >> 16) & 0x7f) as u8,
            angle: ((v >> 23) & 0x1ff) as u16,
            motion: ((v >> 32) & 0x7f) as u8,
            style: ThemeStyle::from_u8(((v >> 39) & 0x7) as u8),
        }
        .clamped()
    }

    pub fn code_str(self) -> String {
        format!("rc-theme:{}", self.as_str())
    }

    pub fn matches_preset(self, p: &ThemePreset) -> bool {
        if p.axes.vivid == 0 {
            self.vivid == 0 && self.motion == 0
        } else {
            self.clamped() == p.axes.clamped()
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct ThemePreset {
    pub id: &'static str,
    pub zh: &'static str,
    pub en: &'static str,
    pub axes: ThemeAxes,
}

pub const PRESETS: &[ThemePreset] = &[
    ThemePreset {
        id: "glacier",
        zh: "冰川蓝",
        en: "Glacier",
        axes: ThemeAxes { hue: 245, harmony: 26, vivid: 58, angle: 315, motion: 25, style: ThemeStyle::Glow },
    },
    ThemePreset {
        id: "aurora",
        zh: "极光青",
        en: "Aurora",
        axes: ThemeAxes { hue: 196, harmony: 56, vivid: 64, angle: 300, motion: 40, style: ThemeStyle::Aurora },
    },
    ThemePreset {
        id: "nebula",
        zh: "星云紫",
        en: "Nebula",
        axes: ThemeAxes { hue: 302, harmony: 62, vivid: 62, angle: 225, motion: 35, style: ThemeStyle::Glow },
    },
    ThemePreset {
        id: "dawn",
        zh: "晨曦暖",
        en: "Dawn",
        axes: ThemeAxes { hue: 62, harmony: 52, vivid: 55, angle: 330, motion: 20, style: ThemeStyle::Beam },
    },
    ThemePreset {
        id: "sunset",
        zh: "日落海",
        en: "Sunset",
        axes: ThemeAxes { hue: 256, harmony: 86, vivid: 66, angle: 205, motion: 42, style: ThemeStyle::Aurora },
    },
    ThemePreset {
        id: "neutral",
        zh: "纯净无色",
        en: "Neutral",
        axes: ThemeAxes { hue: 245, harmony: 0, vivid: 0, angle: 315, motion: 0, style: ThemeStyle::Glow },
    },
];

/// Perceptually balanced colors derived from `(ThemeAxes, light)` in OKLCH.
#[derive(Clone, Copy, Debug)]
pub struct DerivedTheme {
    pub tinted: bool,
    pub c1: [u8; 3],
    pub c2: [u8; 3],
    pub c3: [u8; 3],
    pub base_tint: [u8; 3],
    pub solid_base: [u8; 3],
    pub accent: [u8; 3],
    pub accent_hi: [u8; 3],
    pub accent_lo: [u8; 3],
    pub btn_primary: [u8; 3],
    pub btn_hover: [u8; 3],
    pub on_accent: [u8; 3],
    pub shadow: [u8; 3],
}

pub const fn rgb_u32(c: [u8; 3]) -> u32 {
    ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32)
}

fn oklch_to_linear_rgb(l: f32, c: f32, h_deg: f32) -> [f32; 3] {
    let h = h_deg.to_radians();
    let a = c * h.cos();
    let b = c * h.sin();
    let l_ = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let m_ = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let s_ = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let ll = l_ * l_ * l_;
    let mm = m_ * m_ * m_;
    let ss = s_ * s_ * s_;
    [
        4.076_741_7 * ll - 3.307_711_6 * mm + 0.230_969_93 * ss,
        -1.268_438 * ll + 2.609_757_4 * mm - 0.341_319_4 * ss,
        -0.004_196_086_3 * ll - 0.703_418_6 * mm + 1.707_614_7 * ss,
    ]
}

fn in_srgb_gamut(rgb: [f32; 3]) -> bool {
    rgb.iter().all(|&v| (-1e-4..=1.0001).contains(&v))
}

fn linear_to_srgb_u8(c: f32) -> u8 {
    let x = c.clamp(0.0, 1.0);
    let v = if x <= 0.003_130_8 { 12.92 * x } else { 1.055 * x.powf(1.0 / 2.4) - 0.055 };
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

/// Converts OKLCH `(L, C, h_deg)` into an in-gamut sRGB triple by clamping chroma
/// along constant lightness & hue when needed.
pub fn oklch_rgb(l: f32, c: f32, h_deg: f32) -> [u8; 3] {
    let mut rgb = oklch_to_linear_rgb(l, c, h_deg);
    if !in_srgb_gamut(rgb) {
        let (mut lo, mut hi) = (0.0f32, c.max(0.0));
        for _ in 0..8 {
            let mid = 0.5 * (lo + hi);
            if in_srgb_gamut(oklch_to_linear_rgb(l, mid, h_deg)) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        rgb = oklch_to_linear_rgb(l, lo, h_deg);
    }
    [linear_to_srgb_u8(rgb[0]), linear_to_srgb_u8(rgb[1]), linear_to_srgb_u8(rgb[2])]
}

fn rel_lum(c: [u8; 3]) -> f32 {
    let lin = |u: u8| {
        let s = u as f32 / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

pub fn derive_theme(axes: ThemeAxes, light: bool) -> DerivedTheme {
    let a = axes.clamped();
    let v = a.vivid as f32 / 100.0;
    let hs = a.harmony as f32 / 100.0;
    let h1 = a.hue as f32;
    let h2 = (h1 + 22.0 + hs * 108.0) % 360.0;
    let h3 = (h1 - 18.0 - hs * 62.0).rem_euclid(360.0);
    let wash_c = 0.175 * v.powf(0.85);
    let s_acc = (v * 1.35).min(1.0);
    let acc_c = (if light { 0.125 } else { 0.112 }) * s_acc;
    let s_btn = (v * 1.25).min(1.0);
    let btn_c = (if light { 0.105 } else { 0.090 }) * s_btn;
    let is_bright_hue = light && (55.0..=145.0).contains(&h1);
    let (btn_primary, btn_hover) = if is_bright_hue {
        (oklch_rgb(0.800, 0.115 * s_btn, h1), oklch_rgb(0.760, 0.120 * s_btn, h1))
    } else {
        (
            oklch_rgb(if light { 0.535 } else { 0.740 }, btn_c, h1),
            oklch_rgb(if light { 0.490 } else { 0.785 }, btn_c * 1.05, h1),
        )
    };
    let dark_ink = oklch_rgb(0.180, 0.024 * s_btn, h1);
    let on_accent = if rel_lum(btn_primary) > 0.20 { dark_ink } else { [255, 255, 255] };
    DerivedTheme {
        tinted: a.vivid > 3,
        c1: oklch_rgb(if light { 0.77 } else { 0.56 }, wash_c, h1),
        c2: oklch_rgb(if light { 0.80 } else { 0.52 }, wash_c * (0.45 + 0.55 * hs), h2),
        c3: oklch_rgb(if light { 0.76 } else { 0.48 }, wash_c * (0.35 + 0.65 * hs), h3),
        base_tint: oklch_rgb(if light { 0.965 } else { 0.165 }, 0.028 * v, h1),
        solid_base: oklch_rgb(if light { 0.95 } else { 0.185 }, 0.018 * v, h1),
        accent: oklch_rgb(if light { 0.535 } else { 0.740 }, acc_c, h1),
        accent_hi: oklch_rgb(if light { 0.600 } else { 0.790 }, acc_c, h1),
        accent_lo: oklch_rgb(if light { 0.440 } else { 0.650 }, acc_c, h1),
        btn_primary,
        btn_hover,
        on_accent,
        shadow: oklch_rgb(if light { 0.30 } else { 0.10 }, 0.075 * v, h1),
    }
}

/// User preference (`ThemePref`) and whether Windows' apps use the light theme
/// (Settings > Personalization > Colors). System value is read once and again
/// when Windows says it changed ([`refresh_light`]).
static PREF: AtomicU8 = AtomicU8::new(0);
static PREF_INIT: Once = Once::new();
static AXES: AtomicU64 = AtomicU64::new(ThemeAxes::DEFAULT.pack());
static SYS_LIGHT: AtomicBool = AtomicBool::new(false);
static SYS_LIGHT_READ: Once = Once::new();

fn ensure_pref() {
    PREF_INIT.call_once(|| {
        // Preview builds can start in light or dark without touching Windows' setting,
        // while still letting the Settings theme switch override it live.
        #[cfg(feature = "preview")]
        if let Ok(t) = std::env::var("RC_PREVIEW_THEME") {
            let p = ThemePref::parse(&t);
            if p != ThemePref::Auto {
                PREF.store(p.to_u8(), Ordering::Relaxed);
            }
        }
    });
}

pub fn pref() -> ThemePref {
    ensure_pref();
    ThemePref::from_u8(PREF.load(Ordering::Relaxed))
}

/// Updates the appearance preference; returns true if the active light/dark state changed.
pub fn set_pref(pref: ThemePref) -> bool {
    let before = light();
    PREF_INIT.call_once(|| {});
    PREF.store(pref.to_u8(), Ordering::Relaxed);
    light() != before
}

pub fn axes() -> ThemeAxes {
    ThemeAxes::unpack(AXES.load(Ordering::Relaxed))
}

/// Updates the 5-axis color/ambient configuration; returns true if it changed.
pub fn set_axes(axes: ThemeAxes) -> bool {
    let packed = axes.clamped().pack();
    AXES.swap(packed, Ordering::Relaxed) != packed
}

/// Loads `theme=` and `theme_axis=` from the settings file next to `key` and applies them.
pub fn init_from_key(key: &Path) {
    let settings = crate::store::Settings::load(&crate::store::settings_path(key));
    set_axes(settings.theme_axes);
    #[cfg(feature = "preview")]
    if std::env::var_os("RC_PREVIEW_THEME").is_some() {
        ensure_pref();
        return;
    }
    set_pref(settings.theme);
}

fn system_light() -> bool {
    SYS_LIGHT_READ.call_once(|| SYS_LIGHT.store(read_system_light(), Ordering::Relaxed));
    SYS_LIGHT.load(Ordering::Relaxed)
}

pub fn light() -> bool {
    match pref() {
        ThemePref::Auto => system_light(),
        ThemePref::Light => true,
        ThemePref::Dark => false,
    }
}

/// Reads Windows' app theme again; true if the active light/dark state changed.
pub fn refresh_light() -> bool {
    let before = light();
    let now = read_system_light();
    SYS_LIGHT_READ.call_once(|| {});
    SYS_LIGHT.store(now, Ordering::Relaxed);
    light() != before
}

#[cfg(windows)]
fn read_system_light() -> bool {
    crate::reg::Key::open(crate::reg::HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
        .and_then(|k| k.dword("AppsUseLightTheme"))
        .is_ok_and(|v| v != 0)
}

/// The lobby's frame in the app theme: caption buttons, the backdrop's
/// own tone, the border.
#[cfg(windows)]
pub fn lobby_frame(hwnd: HWND) {
    set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &i32::from(!light()));
    set(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_NONE);
    suppress_caption_color(hwnd);
}

/// Colours the native frame of the remote-session window in the active theme,
/// leaving corners to the system (`system_corners`) so fullscreen flip stays direct.
#[cfg(windows)]
pub fn viewer_frame(hwnd: HWND, caption: u32) {
    set(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &i32::from(!light()));
    set(hwnd, DWMWA_CAPTION_COLOR, &rgb(caption));
    set(hwnd, DWMWA_BORDER_COLOR, &DWMWA_COLOR_DEFAULT);
}

#[cfg(windows)]
fn set_ok<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: &T) -> bool {
    unsafe { DwmSetWindowAttribute(hwnd, attr, value as *const T as *const _, size_of::<T>() as u32) }.is_ok()
}

#[cfg(windows)]
fn set<T>(hwnd: HWND, attr: DWMWINDOWATTRIBUTE, value: &T) {
    // Unknown attributes fail on older Windows; the frame then stays as it was.
    let _ = set_ok(hwnd, attr, value);
}

/// macOS: "Reduce transparency" is not read; translucency stays on.
#[cfg(target_os = "macos")]
fn read_system_transparency() -> bool {
    true
}

/// macOS: light unless the system appearance is Dark (`AppleInterfaceStyle`).
#[cfg(target_os = "macos")]
fn read_system_light() -> bool {
    std::process::Command::new("/usr/bin/defaults")
        .args(["read", "-g", "AppleInterfaceStyle"])
        .output()
        .map_or(true, |o| !String::from_utf8_lossy(&o.stdout).trim().eq_ignore_ascii_case("dark"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pref_round_trip() {
        assert_eq!(ThemePref::parse("auto"), ThemePref::Auto);
        assert_eq!(ThemePref::parse("light"), ThemePref::Light);
        assert_eq!(ThemePref::parse("LIGHT"), ThemePref::Light);
        assert_eq!(ThemePref::parse("dark"), ThemePref::Dark);
        assert_eq!(ThemePref::parse("Dark"), ThemePref::Dark);
        assert_eq!(ThemePref::parse("unknown"), ThemePref::Auto);
        for p in [ThemePref::Auto, ThemePref::Light, ThemePref::Dark] {
            assert_eq!(ThemePref::parse(p.as_str()), p);
        }
    }

    #[test]
    fn axes_pack_and_parse_round_trip() {
        for p in PRESETS {
            assert_eq!(ThemeAxes::unpack(p.axes.pack()), p.axes);
            assert_eq!(ThemeAxes::parse(&p.axes.as_str()), Some(p.axes));
            assert_eq!(ThemeAxes::parse(&p.axes.code_str()), Some(p.axes));
        }
        assert_eq!(ThemeAxes::parse("not-a-theme"), None);
        assert_eq!(ThemeAxes::parse("1,2,3,4,5,invalid"), None);
    }

    #[test]
    fn oklch_derivation_stays_valid_across_all_hues() {
        fn contrast(a: [u8; 3], b: [u8; 3]) -> f32 {
            let (la, lb) = (rel_lum(a), rel_lum(b));
            (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
        }
        for h in (0..360).step_by(15) {
            let a = ThemeAxes { hue: h, harmony: 60, vivid: 75, angle: 315, motion: 30, style: ThemeStyle::Aurora };
            for is_light in [false, true] {
                let d = derive_theme(a, is_light);
                assert!(d.tinted);
                assert_ne!(d.accent, [0, 0, 0]);
                let min_ratio = if is_light { 4.5 } else { 7.0 };
                assert!(
                    contrast(d.btn_primary, d.on_accent) >= min_ratio,
                    "hue={h} light={is_light} primary contrast too low"
                );
                assert!(
                    contrast(d.btn_hover, d.on_accent) >= min_ratio,
                    "hue={h} light={is_light} hover contrast too low"
                );
            }
        }
    }
}
