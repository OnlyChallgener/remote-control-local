use super::*;

pub(super) const fn hex(c: u32) -> Color32 {
    Color32::from_rgb((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

/// `c` (0xRRGGBB) at opacity `a`, premultiplied.
pub(super) const fn rgba(c: u32, a: f32) -> Color32 {
    Color32::from_rgba_premultiplied(
        (((c >> 16) & 0xff) as f32 * a + 0.5) as u8,
        (((c >> 8) & 0xff) as f32 * a + 0.5) as u8,
        ((c & 0xff) as f32 * a + 0.5) as u8,
        (255.0 * a + 0.5) as u8,
    )
}

/// A neutral overlay at `a`/255, so a button or field looks right on every
/// surface: white over the dark theme, black (fainter) over the light one.
pub(super) fn veil(a: u8) -> Color32 {
    if theme::light() {
        Color32::from_black_alpha((a as f32 * 0.55).round() as u8)
    } else {
        Color32::from_rgba_premultiplied(a, a, a, a)
    }
}

// ---- The two themes: the window shows the system's acrylic backdrop ----

pub(super) fn glass() -> bool {
    theme::glass()
}

/// One theme's colours, the demo's tokens (`docs/redesign/desktop.html`:
/// `lobby7.css` over `desktop.css`), premultiplied. Derived live from
/// `(theme::light(), theme::axes())` via OKLCH; when `vivid == 0` it falls
/// back verbatim to the neutral `LIGHT` / `DARK` glass tokens.
#[derive(Clone, Copy)]
#[allow(dead_code)] // Some tokens wait for the areas not restyled yet.
pub(super) struct Pal {
    /// The window's tint over the backdrop: the colour of `--win-bg`, at 30%
    /// instead of the demo's 62% / 58%, because the system's acrylic already
    /// lays a grey of its own under it (the demo has a plain blur there).
    pub(super) tint: Color32,
    /// The window where there is no backdrop.
    pub(super) solid: Color32,
    pub(super) text: Color32,
    pub(super) text2: Color32,
    pub(super) text3: Color32,
    pub(super) card: Color32,
    pub(super) fill: Color32,
    pub(super) fill_hover: Color32,
    /// The light that follows the pointer over a card.
    pub(super) sheen: Color32,
    pub(super) field: Color32,
    pub(super) field_focus: Color32,
    pub(super) stroke: Color32,
    pub(super) sep: Color32,
    /// A card's 1px rim: top left, a third in, bottom right.
    pub(super) rim_hi: Color32,
    pub(super) rim_mid: Color32,
    pub(super) rim_lo: Color32,
    /// The small shadow under cards (`--sh-sm`).
    pub(super) shadow: Color32,
    /// Menus, toasts and dialogs inside the window.
    pub(super) pop: Color32,
    /// The side pane's selected line.
    pub(super) nav_ind: Color32,
    /// The primary button, top to bottom (subtle ink tone with light theme tinting).
    pub(super) btn_primary: Color32,
    pub(super) btn_primary_hover: Color32,
    pub(super) on_accent: Color32,
    /// The inner top light of raised controls.
    pub(super) btn_rim: Color32,
    /// A switch that is on, top to bottom; one that is off.
    pub(super) switch_on: Color32,
    pub(super) switch_off: Color32,
    pub(super) green: Color32,
    pub(super) green_tint: Color32,
    pub(super) amber: Color32,
    pub(super) amber_text: Color32,
    pub(super) amber_tint: Color32,
    pub(super) red: Color32,
    pub(super) red_tint: Color32,
    pub(super) danger: Color32,
    /// The dot of a device or relay that is not there.
    pub(super) gone: Color32,
    /// A card that asks to be remembered: [ambient tint, sweeping wave peak, warm core].
    pub(super) ask: [Color32; 3],
    pub(super) ask_glow: Color32,
    /// Device pictures.
    pub(super) av: Color32,
    /// Whether OKLCH theme tinting is active (`vivid > 3`).
    pub(super) tinted: bool,
    pub(super) accent: Color32,
    pub(super) accent_text: Color32,
    pub(super) accent_glow: Color32,
    pub(super) av_tint: Color32,
    pub(super) av_fg: Color32,
    pub(super) av_ring: Color32,
}

pub(super) static DARK: Pal = Pal {
    tint: rgba(0x0a0c14, 0.30),
    solid: hex(0x15171f),
    text: hex(0xf5f5f7),
    text2: rgba(0xebebf5, 0.64),
    text3: rgba(0xebebf5, 0.40),
    card: rgba(0xffffff, 0.05),
    fill: rgba(0xffffff, 0.07),
    fill_hover: rgba(0xffffff, 0.11),
    sheen: rgba(0xffffff, 0.05),
    field: rgba(0x000000, 0.30),
    field_focus: rgba(0x000000, 0.40),
    stroke: rgba(0xffffff, 0.08),
    sep: rgba(0xffffff, 0.06),
    rim_hi: rgba(0xffffff, 0.20),
    rim_mid: rgba(0xffffff, 0.04),
    rim_lo: rgba(0xffffff, 0.07),
    shadow: rgba(0x000000, 0.35),
    pop: rgba(0x282a34, 0.96),
    nav_ind: rgba(0xffffff, 0.10),
    btn_primary: hex(0xa8abae),
    btn_primary_hover: hex(0xb6b9bd),
    on_accent: hex(0x101214),
    btn_rim: rgba(0xffffff, 0.12),
    switch_on: hex(0xa8abae),
    switch_off: rgba(0x000000, 0.26),
    green: hex(0x30d158),
    green_tint: rgba(0x30d158, 0.14),
    amber: hex(0xffb340),
    amber_text: hex(0xffc865),
    amber_tint: rgba(0xffb340, 0.13),
    red: hex(0xff453a),
    red_tint: rgba(0xff453a, 0.16),
    danger: hex(0xff6961),
    gone: hex(0x5c5f6b),
    ask: [rgba(0xffa828, 0.10), rgba(0xffba3c, 0.36), rgba(0xffda78, 0.14)],
    ask_glow: rgba(0xffa028, 0.42),
    av: rgba(0xffffff, 0.10),
    tinted: false,
    accent: hex(0x0a84ff),
    accent_text: hex(0x6cb6ff),
    accent_glow: rgba(0x2b7bd6, 0.22),
    av_tint: rgba(0xffffff, 0.10),
    av_fg: hex(0xf5f5f7),
    av_ring: rgba(0xffffff, 0.08),
};

pub(super) static LIGHT: Pal = Pal {
    tint: rgba(0xf8f9fc, 0.30),
    solid: hex(0xeef0f4),
    text: hex(0x1d1d1f),
    text2: rgba(0x3c3c43, 0.72),
    text3: rgba(0x3c3c43, 0.46),
    card: rgba(0xffffff, 0.64),
    fill: rgba(0xffffff, 0.62),
    fill_hover: rgba(0xffffff, 0.92),
    sheen: rgba(0xffffff, 0.90),
    field: rgba(0xffffff, 0.55),
    field_focus: rgba(0xffffff, 0.85),
    stroke: rgba(0x000000, 0.075),
    sep: rgba(0x3c3c43, 0.12),
    rim_hi: rgba(0xffffff, 1.0),
    rim_mid: rgba(0xffffff, 0.25),
    rim_lo: rgba(0xffffff, 0.70),
    shadow: rgba(0x282c36, 0.20),
    pop: rgba(0xfcfcfe, 0.97),
    nav_ind: rgba(0xffffff, 0.78),
    btn_primary: hex(0x6b6d71),
    btn_primary_hover: hex(0x5e6164),
    on_accent: hex(0xffffff),
    btn_rim: rgba(0xffffff, 0.90),
    switch_on: hex(0x6b6d71),
    switch_off: rgba(0x000000, 0.09),
    green: hex(0x28b44c),
    green_tint: rgba(0x34c759, 0.14),
    amber: hex(0xff9500),
    amber_text: hex(0xc26a00),
    amber_tint: rgba(0xff9500, 0.12),
    red: hex(0xff3b30),
    red_tint: rgba(0xff3b30, 0.10),
    danger: hex(0xe0352b),
    gone: hex(0xaeaeb2),
    ask: [rgba(0xffa010, 0.10), rgba(0xffa818, 0.38), rgba(0xffcc55, 0.14)],
    ask_glow: rgba(0xff9600, 0.32),
    av: rgba(0xffffff, 0.70),
    tinted: false,
    accent: hex(0x007aff),
    accent_text: hex(0x0066d6),
    accent_glow: rgba(0x0a70e0, 0.18),
    av_tint: rgba(0xffffff, 0.70),
    av_fg: hex(0x1d1d1f),
    av_ring: rgba(0x000000, 0.075),
};

pub(super) fn rgb3(c: [u8; 3]) -> Color32 {
    Color32::from_rgb(c[0], c[1], c[2])
}

pub(super) fn rgba3(c: [u8; 3], a: f32) -> Color32 {
    rgba(theme::rgb_u32(c), a)
}

pub(super) fn build_pal(light: bool, axes: theme::ThemeAxes) -> Pal {
    let mut p = if light { LIGHT } else { DARK };
    let d = theme::derive_theme(axes, light);
    if !d.tinted {
        return p;
    }
    let v = axes.vivid as f32 / 100.0;
    p.tinted = true;
    p.tint = rgba3(d.base_tint, if light { 0.28 + 0.10 * v } else { 0.30 + 0.11 * v });
    p.solid = rgb3(d.solid_base);
    p.accent = rgb3(d.accent);
    p.accent_text = rgb3(if light { d.accent_lo } else { d.accent_hi });
    p.accent_glow = rgba3(d.accent, if light { 0.18 } else { 0.24 });
    p.btn_primary = rgb3(d.btn_primary);
    p.btn_primary_hover = rgb3(d.btn_hover);
    p.on_accent = rgb3(d.on_accent);
    p.switch_on = p.btn_primary;
    p.shadow = rgba3(d.shadow, if light { 0.22 } else { 0.38 });
    p.nav_ind = if light { rgba(0xffffff, 0.82) } else { rgba3(d.accent, 0.15) };
    p.av_tint = rgba3(d.accent, if light { 0.13 } else { 0.17 });
    p.av_fg = rgb3(if light { d.accent_lo } else { d.accent_hi });
    p.av_ring = rgba3(d.accent, if light { 0.22 } else { 0.25 });
    p
}

/// The active palette derived from `(theme::light(), theme::axes())`, cached per thread.
pub(super) fn pal() -> Pal {
    use std::cell::Cell;
    thread_local! {
        static CACHE: Cell<(bool, theme::ThemeAxes, Pal)> = Cell::new((false, theme::ThemeAxes::DEFAULT, DARK));
        static INIT: Cell<bool> = const { Cell::new(false) };
    }
    let light = theme::light();
    let axes = theme::axes();
    CACHE.with(|c| {
        let (cl, ca, cp) = c.get();
        if INIT.with(Cell::get) && cl == light && ca == axes {
            cp
        } else {
            let next = build_pal(light, axes);
            c.set((light, axes, next));
            INIT.with(|i| i.set(true));
            next
        }
    })
}


/// A card's 1px rim, the demo's `linear-gradient(165deg, rim-hi, rim-mid
/// 30%, transparent 60%, rim-lo)`.
pub(super) fn rim(p: &egui::Painter, rect: Rect, radius: f32) {
    use egui::epaint::{CornerRadiusF32, PathShape, PathStroke, tessellator::path::rounded_rectangle};
    let mut points = Vec::new();
    rounded_rectangle(&mut points, rect.shrink(0.5), CornerRadiusF32::same((radius - 0.5).max(0.0)));
    let a = 165f32.to_radians();
    let dir = vec2(a.sin(), -a.cos());
    let len = (rect.width() * dir.x.abs() + rect.height() * dir.y.abs()).max(1.0);
    let center = rect.center();
    let c = pal();
    let stops = [(0.0, c.rim_hi), (0.3, c.rim_mid), (0.6, Color32::TRANSPARENT), (1.0, c.rim_lo)];
    let stroke = PathStroke::new_uv(1.0, move |_, pos| {
        let t = ((pos - center).dot(dir) / len + 0.5).clamp(0.0, 1.0);
        let i = stops.iter().position(|s| s.0 >= t).unwrap_or(stops.len() - 1).max(1);
        let (t0, c0) = stops[i - 1];
        let (t1, c1) = stops[i];
        let k = if t1 > t0 { (t - t0) / (t1 - t0) } else { 0.0 };
        c0.lerp_to_gamma(c1, k)
    });
    p.add(egui::Shape::Path(PathShape { points, closed: true, fill: Color32::TRANSPARENT, stroke }));
}
/// Corners of buttons and text fields.
pub(super) const CONTROL_RADIUS: u8 = 6;
/// How long a toast stays, and one with 撤回.
pub(super) const TOAST_LIFE: f32 = 4.8;
pub(super) const TOAST_UNDO_LIFE: f32 = 6.5;
/// The toast's way in (`island`), and how long it shrinks away before it
/// is taken out.
pub(super) const TOAST_IN: f32 = 0.6;
pub(super) const TOAST_OUT: f32 = 0.19;
/// The toasts at most on screen; a newer one pushes out the oldest.
pub(super) const TOASTS_MAX: usize = 3;
/// Width of a popup menu's lines (`.menu`: 216 wide, padded 6).
pub(super) const MENU_WIDTH: f32 = 204.0;
/// A device card, and where its text starts (past the picture: 12 + 36 + 11).
pub(super) const ROW_HEIGHT: f32 = 62.0;
pub(super) const ROW_TEXT: f32 = 59.0;
/// The device cards' grid: columns at least this wide, this far apart.
pub(super) const DEV_CARD_MIN: f32 = 268.0;
pub(super) const DEV_GAP: f32 = 8.0;
/// Corners of a device card.
pub(super) const DEV_RADIUS: f32 = 14.0;

/// The font families besides egui's own.
pub(super) const BOLD: &str = "bold";
pub(super) const ICONS: &str = "icons";
pub(super) const CHROME_LATIN: &str = "latin";

/// Segoe Fluent Icons (Windows 11), or Segoe MDL2 Assets (Windows 10) at the same code points.
#[cfg(not(target_os = "macos"))]
pub(super) mod ic {
    pub const DESKTOP: char = '\u{E7F4}';
    pub const COPY: char = '\u{E8C8}';
    pub const LINK: char = '\u{E71B}';
    pub const DEVICES: char = '\u{E772}';
    pub const GEAR: char = '\u{E713}';
    pub const MORE: char = '\u{E712}';
    pub const DEL: char = '\u{E74D}';
    pub const RENAME: char = '\u{E8AC}';
    pub const TERM: char = '\u{E756}';
    pub const CHECK: char = '\u{E73E}';
    pub const WARN: char = '\u{E7BA}';
    pub const INFO: char = '\u{E946}';
    pub const OK: char = '\u{E930}';
    pub const SHIELD: char = '\u{EA18}';
    pub const PLUS: char = '\u{E710}';
    pub const GLOBE: char = '\u{E774}';
    pub const WIFI: char = '\u{E701}';
    pub const SERVER: char = '\u{E968}';
    pub const LOCK: char = '\u{E72E}';
    pub const POWER: char = '\u{E7E8}';
    pub const BOT: char = '\u{E99A}';
    pub const SERVICE: char = '\u{E912}';
    pub const BOLT: char = '\u{E945}';
    pub const ERR: char = '\u{EA39}';
    pub const REFRESH: char = '\u{E72C}';
    pub const PHONE: char = '\u{E8EA}';
    pub const LAPTOP: char = '\u{E7F8}';
    pub const TABLET: char = '\u{E70A}';
    pub const THEME: char = '\u{E790}';
    pub const BRUSH: char = '\u{E771}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const CHEVRON_UP: char = '\u{E70E}';
    pub const OPEN_EXTERNAL: char = '\u{E8A7}';
    pub const FILE: char = '\u{E8A5}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const TEXT: char = '\u{E8E4}';
    pub const KEYBOARD: char = '\u{E765}';
    pub const PLUGIN: char = '\u{EA86}';
    pub const GAMEPAD: char = '\u{E7FC}';
}

/// macOS: no Segoe icons; Unicode symbols from Apple Symbols / Arial Unicode instead.
#[cfg(target_os = "macos")]
pub(super) mod ic {
    pub const DESKTOP: char = '\u{25AD}';
    pub const COPY: char = '\u{2398}';
    pub const LINK: char = '\u{26AD}';
    pub const DEVICES: char = '\u{29C9}';
    pub const GEAR: char = '\u{2699}';
    pub const MORE: char = '\u{22EF}';
    pub const DEL: char = '\u{2715}';
    pub const RENAME: char = '\u{270E}';
    pub const TERM: char = '\u{276F}';
    pub const CHECK: char = '\u{2713}';
    pub const WARN: char = '\u{26A0}';
    pub const INFO: char = '\u{24D8}';
    pub const OK: char = '\u{2714}';
    pub const SHIELD: char = '\u{26E8}';
    pub const PLUS: char = '\u{FF0B}';
    pub const GLOBE: char = '\u{25CE}';
    pub const WIFI: char = '\u{2261}';
    pub const SERVER: char = '\u{25A4}';
    pub const LOCK: char = '\u{26BF}';
    pub const POWER: char = '\u{23FB}';
    pub const BOT: char = '\u{263A}';
    pub const SERVICE: char = '\u{26ED}';
    pub const BOLT: char = '\u{03DF}';
    pub const ERR: char = '\u{2297}';
    pub const REFRESH: char = '\u{21BB}';
    pub const PHONE: char = '\u{25AF}';
    pub const LAPTOP: char = '\u{2328}';
    pub const TABLET: char = '\u{25AF}';
    pub const THEME: char = '\u{25D0}';
    pub const BRUSH: char = '\u{2710}';
    pub const CHEVRON_DOWN: char = '\u{2304}';
    pub const CHEVRON_UP: char = '\u{2303}';
    pub const OPEN_EXTERNAL: char = '\u{2197}';
    pub const FILE: char = '\u{25A1}';
    pub const FOLDER: char = '\u{25A3}';
    pub const TEXT: char = '\u{2261}';
    pub const KEYBOARD: char = '\u{2328}';
    pub const PLUGIN: char = '\u{25C8}';
    pub const GAMEPAD: char = '\u{25C6}';
}


/// egui draws its own text; `default_fonts` is disabled to keep the binary
/// lean, so we load system fonts directly (Microsoft YaHei, Consolas, and
/// Windows' UI icon font for `ICONS`).
pub(super) fn setup(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let read = |paths: &[&str]| paths.iter().find_map(|p| std::fs::read(p).ok());
    if let Some(bytes) = read(&[
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\msyh.ttf",
        r"C:\Windows\Fonts\simsun.ttc",
        r"C:\Windows\Fonts\segoeui.ttf",
        "/System/Library/Fonts/Hiragino Sans GB.ttc",
        "/System/Library/Fonts/STHeiti Light.ttc",
    ]) {
        fonts.font_data.insert("cjk".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Proportional).or_default().insert(0, "cjk".into());
    }
    if let Some(bytes) = read(&[r"C:\Windows\Fonts\consola.ttf", r"C:\Windows\Fonts\lucon.ttf", "/System/Library/Fonts/Menlo.ttc"]) {
        fonts.font_data.insert("mono".into(), Arc::new(FontData::from_owned(bytes)));
        fonts.families.entry(FontFamily::Monospace).or_default().insert(0, "mono".into());
    }
    if fonts.font_data.contains_key("cjk") {
        fonts.families.entry(FontFamily::Monospace).or_default().push("cjk".into());
    }
    let regular = fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    let mut bold = Vec::new();
    if let Some(bytes) = read(&[r"C:\Windows\Fonts\msyhbd.ttc", r"C:\Windows\Fonts\msyhbd.ttf", "/System/Library/Fonts/STHeiti Medium.ttc"]) {
        fonts.font_data.insert("cjk-bold".into(), Arc::new(FontData::from_owned(bytes)));
        bold.push("cjk-bold".to_string());
    }
    bold.extend(regular.iter().cloned());
    fonts.families.insert(FontFamily::Name(BOLD.into()), bold);
    let mut icons = Vec::new();
    if let Some(bytes) = read(&[r"C:\Windows\Fonts\SegoeIcons.ttf", r"C:\Windows\Fonts\segmdl2.ttf"]) {
        fonts.font_data.insert("icons".into(), Arc::new(FontData::from_owned(bytes)));
        icons.push("icons".to_string());
    }
    // macOS: the symbols `ic` names there.
    #[cfg(target_os = "macos")]
    for (name, path) in [("symbols", "/System/Library/Fonts/Apple Symbols.ttf"), ("unicode", "/System/Library/Fonts/Supplemental/Arial Unicode.ttf")] {
        if let Some(bytes) = read(&[path]) {
            fonts.font_data.insert(name.into(), Arc::new(FontData::from_owned(bytes)));
            icons.push(name.to_string());
        }
    }
    icons.extend(regular.iter().cloned());
    fonts.families.insert(FontFamily::Name(ICONS.into()), icons);
    // Segoe UI for the title bar's Latin title, as the demo has it.
    let mut latin = Vec::new();
    if let Some(bytes) = read(&[r"C:\Windows\Fonts\segoeui.ttf", "/System/Library/Fonts/SFNS.ttf", "/System/Library/Fonts/Helvetica.ttc"]) {
        fonts.font_data.insert("segoe".into(), Arc::new(FontData::from_owned(bytes)));
        latin.push("segoe".to_string());
    }
    latin.extend(regular);
    fonts.families.insert(FontFamily::Name(CHROME_LATIN.into()), latin);
    ctx.set_fonts(fonts);
    apply_theme(ctx);
    // winit emits 1.0 LineDelta per wheel notch regardless of Windows' scroll-lines
    // setting, and egui's 40pt default is ~2.5x slower than native Windows scrolling.
    #[allow(unused_mut)]
    let mut lines: u32 = 3;
    // SAFETY: `lines` is a valid out-pointer for a `u32` as required by `SPI_GETWHEELSCROLLLINES`.
    #[cfg(windows)]
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETWHEELSCROLLLINES,
            0,
            Some((&raw mut lines).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    #[cfg(windows)]
    if ok.is_err() {
        lines = 3;
    }
    let speed = if lines == u32::MAX { 400.0 } else { (lines as f32) * 36.0 };
    ctx.options_mut(|o| o.input_options.line_scroll_speed = speed);
}

/// The egui style in the app theme Windows uses now; again when it changes.
pub(super) fn apply_theme(ctx: &egui::Context) {
    let light = theme::light();
    let which = if light { egui::Theme::Light } else { egui::Theme::Dark };
    ctx.set_theme(which);
    let c = pal();
    let mut v = if light { egui::Visuals::light() } else { egui::Visuals::dark() };
    v.panel_fill = Color32::TRANSPARENT;
    v.window_fill = c.pop;
    v.window_stroke = Stroke::new(1.0, c.stroke);
    v.window_corner_radius = CornerRadius::same(8);
    // Menus and tooltips (`.menu`): 16-point corners (`10` inner item radius +
    // `6` menu_margin for concentric rounding), the near part of the demo's
    // `--sh-md` (a menu adds the wide part itself), kept narrow enough for a
    // tooltip's height.
    v.menu_corner_radius = CornerRadius::same(16);
    v.window_shadow = Shadow { offset: [0, 10], blur: 30, spread: 0, color: c.shadow };
    v.popup_shadow = if light {
        Shadow { offset: [0, 3], blur: 12, spread: 0, color: rgba(0x282c36, 0.07) }
    } else {
        Shadow { offset: [0, 4], blur: 14, spread: 0, color: rgba(0x000000, 0.25) }
    };
    v.extreme_bg_color = c.field;
    v.text_edit_bg_color = Some(c.field);
    v.faint_bg_color = veil(6);
    v.selection.bg_fill = veil(60);
    // Also the outline of the text field that has the focus.
    v.selection.stroke = Stroke::new(1.0, veil(150));
    v.override_text_color = Some(c.text);
    let w = &mut v.widgets;
    w.noninteractive.bg_fill = v.panel_fill;
    w.noninteractive.weak_bg_fill = v.panel_fill;
    w.noninteractive.bg_stroke = Stroke::new(1.0, veil(18));
    w.noninteractive.corner_radius = CornerRadius::same(CONTROL_RADIUS);
    for (state, fill, stroke) in
        [(&mut w.inactive, 16, 16), (&mut w.hovered, 26, 30), (&mut w.active, 10, 18), (&mut w.open, 26, 30)]
    {
        state.weak_bg_fill = veil(fill);
        state.bg_fill = veil(fill + 10);
        state.bg_stroke = Stroke::new(1.0, veil(stroke));
        state.fg_stroke = Stroke::new(1.5, c.text);
        state.corner_radius = CornerRadius::same(CONTROL_RADIUS);
        state.expansion = 0.0;
    }
    ctx.style_mut_of(which, |s| {
        s.visuals = v;
        s.spacing.item_spacing = Vec2::new(10.0, 8.0);
        s.spacing.button_padding = Vec2::new(12.0, 6.0);
        s.spacing.menu_margin = Margin::same(6);
        s.interaction.tooltip_delay = 0.35;
        // Win11-style floating scrollbar: thin at rest, widens smoothly on hover/drag.
        s.spacing.scroll = egui::style::ScrollStyle {
            floating: true,
            bar_width: 8.0,
            floating_width: 3.0,
            floating_allocated_width: 0.0,
            bar_inner_margin: 2.0,
            bar_outer_margin: 3.0,
            handle_min_length: 28.0,
            ..egui::style::ScrollStyle::floating()
        };
        s.text_styles.insert(egui::TextStyle::Body, FontId::proportional(14.0));
        s.text_styles.insert(egui::TextStyle::Button, FontId::proportional(14.0));
    });
}

pub(super) fn bold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(BOLD.into()))
}

pub(super) fn font(size: f32) -> FontId {
    FontId::proportional(size)
}

/// Draws the icon `c`, centred on `at`.
pub(super) fn glyph(p: &egui::Painter, at: Pos2, c: char, size: f32, color: Color32) {
    p.text(at, Align2::CENTER_CENTER, c, FontId::new(size, FontFamily::Name(ICONS.into())), color);
}

/// `text` on one line of at most `width`, cut with "…".
pub(super) fn one_line(ui: &egui::Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::simple_singleline(text.to_string(), font, color);
    job.wrap.max_width = width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    ui.painter().layout_job(job)
}

/// A turning ring, for something going on (`.spin`): a faint ring with a
/// quarter of it in `color`, once round in 0.7 s.
pub(super) fn spin(ui: &egui::Ui, at: Pos2, r: f32, width: f32, color: Color32) {
    w_spin(ui.painter(), at, r, width, color);
}

/// [`spin`] on a painter of its own (one that is faded, say).
pub(super) fn w_spin(p: &egui::Painter, at: Pos2, r: f32, width: f32, color: Color32) {
    p.circle_stroke(at, r, Stroke::new(width, w_accent_tint2()));
    let start = p.ctx().input(|i| i.time) as f32 * std::f32::consts::TAU / 0.7;
    let points = (0..=12)
        .map(|k| {
            let a = start + k as f32 / 12.0 * std::f32::consts::FRAC_PI_2;
            at + r * vec2(a.cos(), a.sin())
        })
        .collect();
    p.add(egui::Shape::line(points, Stroke::new(width, color)));
    p.ctx().request_repaint_after(Duration::from_millis(16));
}

// ---- Shared widget helpers: the demo's colours, easings and CSS-like shadows ----

/// `--accent-text`: the icons of settings lines, links, 添加.

// ---- 5-Axis OKLCH Ambient Theme UI Controls ----

pub(super) enum ThemeDiyAction {
    Drag(theme::ThemeAxes),
    Save(theme::ThemeAxes, Option<String>),
    CopyCode(String),
}

pub(super) fn theme_swatch_strip(ui: &mut egui::Ui, cur: theme::ThemeAxes) -> Option<theme::ThemeAxes> {
    let n = theme::PRESETS.len();
    let total_w = n as f32 * 22.0 + n.saturating_sub(1) as f32 * 7.0 + 6.0;
    let (rect, resp) = ui.allocate_exact_size(vec2(total_w, 28.0), Sense::hover());
    let light = theme::light();
    let c = pal();
    let mut picked = None;
    for (i, preset) in theme::PRESETS.iter().enumerate() {
        let center = pos2(rect.left() + 3.0 + 11.0 + i as f32 * 29.0, rect.center().y);
        let hit = Rect::from_center_size(center, Vec2::splat(24.0));
        let r = ui.interact(hit, resp.id.with(("swatch", preset.id)), Sense::click());
        let label = if is_en() { preset.en } else { preset.zh };
        let active = cur.matches_preset(preset);
        r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, active, label));
        let ht = w_anim(ui.ctx(), r.id.with("h"), r.hovered() as u8 as f32, 0.16, W_EASE);
        let rad = 9.5 * (1.0 + 0.10 * ht);
        let p = ui.painter();
        let circle_r = Rect::from_center_size(center, Vec2::splat(rad * 2.0));
        if preset.axes.vivid == 0 {
            let stops = if light {
                [(0.0, hex(0xf6f7fa)), (1.0, hex(0xd7dbe3))]
            } else {
                [(0.0, hex(0x4b505d)), (1.0, hex(0x23262f))]
            };
            dev_fill(p, circle_r, rad, |q| dev_linear(circle_r, 135.0, &stops, q));
            let d = rad * 0.52;
            p.line_segment([center + vec2(-d, d), center + vec2(d, -d)], Stroke::new(1.4, c.text3));
        } else {
            let h1 = preset.axes.hue as f32;
            let hs = preset.axes.harmony as f32 / 100.0;
            let h2 = (h1 + 22.0 + hs * 108.0) % 360.0;
            let s1 = rgb3(theme::oklch_rgb(if light { 0.67 } else { 0.64 }, 0.145, h1));
            let s2 = rgb3(theme::oklch_rgb(if light { 0.74 } else { 0.56 }, 0.13, h2));
            let stops = [(0.0, s1), (1.0, s2)];
            dev_fill(p, circle_r, rad, |q| dev_linear(circle_r, 135.0, &stops, q));
        }
        let inner_rim = if light { rgba(0x000000, 0.12) } else { rgba(0xffffff, 0.22) };
        p.circle_stroke(center, rad - 0.5, Stroke::new(1.0, inner_rim));
        if active {
            let ring = if preset.axes.vivid == 0 { c.text2 } else { c.accent };
            p.circle_stroke(center, rad + 2.5, Stroke::new(1.8, ring));
        }
        if r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(label).clicked() {
            picked = Some(preset.axes);
        }
    }
    picked
}

pub(super) fn theme_gradient_slider(
    ui: &mut egui::Ui,
    id_salt: &str,
    label: &str,
    readout: &str,
    value: f32,
    range: std::ops::RangeInclusive<f32>,
    stops: &[(f32, Color32)],
    progress: Option<(Color32, Color32)>,
) -> Option<f32> {
    let c = pal();
    let light = theme::light();
    let w = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(vec2(w, 38.0), Sense::hover());
    let p = ui.painter();
    p.text(pos2(rect.left(), rect.top() + 8.0), Align2::LEFT_CENTER, label, font(12.0), c.text2);
    p.text(pos2(rect.right(), rect.top() + 8.0), Align2::RIGHT_CENTER, readout, font(11.5), c.text);

    let hit = Rect::from_min_max(pos2(rect.left(), rect.top() + 16.0), rect.max);
    let r = ui.interact(hit, ui.id().with(id_salt), Sense::click_and_drag());
    r.widget_info(|| WidgetInfo::slider(true, value as f64, label));

    let min = *range.start();
    let max = *range.end();
    let t = ((value - min) / (max - min).max(1e-5)).clamp(0.0, 1.0);
    let track = Rect::from_min_max(
        pos2(hit.left() + 7.0, hit.center().y - 3.5),
        pos2(hit.right() - 7.0, hit.center().y + 3.5),
    );
    let thumb_x = track.left() + t * track.width();

    if let Some((lo, hi)) = progress {
        p.rect_filled(track, 3.5, c.field);
        if t > 0.005 {
            let fill_r = Rect::from_min_max(track.min, pos2(thumb_x.max(track.left() + 7.0), track.max.y));
            let p_stops = [(0.0, lo), (1.0, hi)];
            dev_fill(p, fill_r, 3.5, |q| dev_linear(track, 90.0, &p_stops, q));
        }
        p.rect_stroke(track, 3.5, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
    } else {
        dev_fill(p, track, 3.5, |q| dev_linear(track, 90.0, stops, q));
        let rim = if light { rgba(0x000000, 0.10) } else { rgba(0xffffff, 0.16) };
        p.rect_stroke(track, 3.5, Stroke::new(1.0, rim), StrokeKind::Inside);
    }

    let active = r.hovered() || r.dragged();
    let kt = w_anim(ui.ctx(), r.id.with("k"), active as u8 as f32, 0.14, W_EASE);
    let center = pos2(thumb_x, track.center().y);
    let rad = 6.2 + 1.1 * kt;
    p.circle_filled(center + vec2(0.0, 1.0), rad + 0.8, rgba(0x000000, if light { 0.18 } else { 0.38 }));
    p.circle_filled(center, rad, Color32::WHITE);
    let ring = if c.tinted { c.accent } else { c.text2 };
    p.circle_stroke(center, rad - 0.8, Stroke::new(1.8, ring));

    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
    if (r.dragged() || r.clicked())
        && let Some(pos) = ui.ctx().pointer_interact_pos()
    {
        let nt = ((pos.x - track.left()) / track.width().max(1.0)).clamp(0.0, 1.0);
        let nv = min + nt * (max - min);
        if (nv - value).abs() > 1e-3 {
            return Some(nv);
        }
    }
    None
}

pub(super) fn theme_angle_dial(ui: &mut egui::Ui, axes: theme::ThemeAxes, d: &theme::DerivedTheme) -> Option<u16> {
    let c = pal();
    let light = theme::light();
    let (rect, _) = ui.allocate_exact_size(vec2(92.0, 90.0), Sense::hover());
    let p = ui.painter();
    p.text(pos2(rect.left(), rect.top() + 8.0), Align2::LEFT_CENTER, tr("光源方位", "Angle"), font(12.0), c.text2);
    p.text(
        pos2(rect.right(), rect.top() + 8.0),
        Align2::RIGHT_CENTER,
        format!("{}°", axes.angle),
        font(11.5),
        c.text,
    );

    let dial_r = 34.0;
    let center = pos2(rect.center().x, rect.top() + 18.0 + dial_r);
    let dial_box = Rect::from_center_size(center, Vec2::splat(dial_r * 2.0));
    let r = ui.interact(dial_box.expand(4.0), ui.id().with("theme-angle-dial"), Sense::click_and_drag());
    r.widget_info(|| WidgetInfo::slider(true, axes.angle as f64, tr("光源方位", "Angle")));

    let rad = (axes.angle as f32 - 90.0).to_radians();
    let dir = vec2(rad.cos(), rad.sin());
    let c1 = rgba3(d.c1, if d.tinted { if light { 0.48 } else { 0.44 } } else { 0.14 });
    let c2 = rgba3(d.c2, if d.tinted { if light { 0.24 } else { 0.22 } } else { 0.04 });
    let stops = [(0.0, c1), (0.55, c.field), (1.0, c2)];
    dev_fill(p, dial_box, dial_r, |q| dev_linear(dial_box, (axes.angle as f32 + 180.0) % 360.0, &stops, q));
    p.circle_stroke(center, dial_r - 0.5, Stroke::new(1.0, c.stroke));
    p.circle_stroke(center, dial_r - 9.0, Stroke::new(0.8, c.sep));

    let handle = center + dir * (dial_r - 8.5);
    let ray_col = (if c.tinted { c.accent } else { c.text2 }).gamma_multiply(0.55);
    p.line_segment([center, handle], Stroke::new(1.5, ray_col));
    p.circle_filled(center, 2.0, c.text3);

    let kt = w_anim(ui.ctx(), r.id.with("k"), (r.hovered() || r.dragged()) as u8 as f32, 0.14, W_EASE);
    let hr = 5.2 + 1.0 * kt;
    p.circle_filled(handle + vec2(0.0, 1.0), hr + 0.8, rgba(0x000000, if light { 0.20 } else { 0.42 }));
    p.circle_filled(handle, hr, if c.tinted { c.accent } else { c.text });
    p.circle_stroke(handle, hr, Stroke::new(1.8, Color32::WHITE));

    let r = r
        .on_hover_cursor(egui::CursorIcon::PointingHand)
        .on_hover_text(tr("拖动旋转光源方向，双击恢复 315°", "Drag to rotate light direction, double-click for 315°"));
    if r.double_clicked() && axes.angle != theme::ThemeAxes::DEFAULT.angle {
        return Some(theme::ThemeAxes::DEFAULT.angle);
    }
    if (r.dragged() || r.clicked())
        && let Some(pos) = ui.ctx().pointer_interact_pos()
    {
        let v = pos - center;
        if v.length_sq() > 4.0 {
            let deg = ((v.y.atan2(v.x).to_degrees() + 90.0).rem_euclid(360.0).round() as u16) % 360;
            if deg != axes.angle {
                return Some(deg);
            }
        }
    }
    None
}

pub(super) fn random_theme_axes(prev: theme::ThemeAxes) -> theme::ThemeAxes {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0x9e37_79b9_7f4a_7c15, |d| d.as_nanos() as u64);
    let mut s = nanos ^ COUNTER.fetch_add(1, Ordering::Relaxed).wrapping_mul(0x9e37_79b9_7f4a_7c15);
    let mut next = || {
        s = s.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = s;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let mut hue = (next() % 360) as u16;
    let dist = ((hue as i32 - prev.hue as i32).abs()).min(360 - (hue as i32 - prev.hue as i32).abs());
    if dist < 45 {
        hue = (prev.hue + 95 + (next() % 170) as u16) % 360;
    }
    let harmony = 20 + (next() % 66) as u8;
    let vivid = 48 + (next() % 29) as u8;
    let angle = ((next() % 72) as u16) * 5;
    let motion = 15 + (next() % 36) as u8;
    let style = theme::ThemeStyle::from_u8((next() % 3) as u8);
    theme::ThemeAxes { hue, harmony, vivid, angle, motion, style }
}

pub(super) fn theme_diy_drawer(ui: &mut egui::Ui, axes: theme::ThemeAxes, is_last: bool) -> Option<ThemeDiyAction> {
    let c = pal();
    let light = theme::light();
    let d = theme::derive_theme(axes, light);
    let under = ui.painter().add(egui::Shape::Noop);
    let mut action: Option<ThemeDiyAction> = None;

    let frame_resp = Frame::new()
        .inner_margin(Margin { left: 16, right: 16, top: 14, bottom: 14 })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            // Row 1: Style segmented selector + Quick actions (Random / Copy / Reset)
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(RichText::new(tr("光影形态", "Style")).font(font(12.5)).color(c.text2));
                let styles = [theme::ThemeStyle::Glow, theme::ThemeStyle::Aurora, theme::ThemeStyle::Beam];
                let labels = [tr("柔雾", "Glow"), tr("极光", "Aurora"), tr("天光", "Beam")];
                let on = styles.iter().position(|s| *s == axes.style).unwrap_or(0);
                if let Some(i) = set_seg(ui, &labels, on) {
                    let mut next = axes;
                    next.style = styles[i];
                    action = Some(ThemeDiyAction::Save(next, None));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    if Btn::new(tr("重置", "Reset")).look(Look::Ghost).height(26.0).show(ui).clicked() {
                        action = Some(ThemeDiyAction::Save(
                            theme::ThemeAxes::DEFAULT,
                            Some(tr("已恢复默认冰川蓝主题", "Reset to default Glacier theme").into()),
                        ));
                    }
                    if Btn::new(tr("复制码", "Copy")).height(26.0).show(ui).clicked() {
                        action = Some(ThemeDiyAction::CopyCode(axes.code_str()));
                    }
                    if Btn::new(tr("随机灵感", "Random")).height(26.0).show(ui).clicked() {
                        action = Some(ThemeDiyAction::Save(random_theme_axes(axes), None));
                    }
                });
            });

            ui.add_space(12.0);

            // Row 2: 2x2 sliders on left + circular Angle compass dial on right
            let avail = ui.available_width();
            let dial_col_w = 92.0;
            let gap_main = 16.0;
            let sliders_w = (avail - dial_col_w - gap_main).max(200.0);
            let col_gap = 14.0;
            let col_w = ((sliders_w - col_gap) * 0.5).max(90.0);

            // Build gradient stops once per frame
            let hue_l = if light { 0.68 } else { 0.64 };
            let hue_stops: Vec<(f32, Color32)> = (0..=12)
                .map(|k| {
                    let t = k as f32 / 12.0;
                    (t, rgb3(theme::oklch_rgb(hue_l, 0.145, t * 360.0)))
                })
                .collect();
            let harm_stops = [
                (0.0, rgb3(theme::oklch_rgb(hue_l, 0.14, axes.hue as f32))),
                (0.5, rgb3(theme::oklch_rgb(hue_l, 0.14, (axes.hue as f32 + 22.0 + axes.harmony as f32 * 1.08) % 360.0))),
                (1.0, rgb3(theme::oklch_rgb(hue_l, 0.14, (axes.hue as f32 - 18.0 - axes.harmony as f32 * 0.62).rem_euclid(360.0)))),
            ];
            let vivid_stops = [
                (0.0, if light { hex(0xd5d8e0) } else { hex(0x3a3d48) }),
                (1.0, rgb3(theme::oklch_rgb(hue_l, 0.155, axes.hue as f32))),
            ];

            let mut dragged_axes = axes;
            let mut dragged = false;

            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap_main;
                ui.vertical(|ui| {
                    ui.set_width(sliders_w);
                    ui.spacing_mut().item_spacing.y = 10.0;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;
                        ui.allocate_ui(vec2(col_w, 38.0), |ui| {
                            let readout = format!("{}°", axes.hue);
                            if let Some(v) = theme_gradient_slider(
                                ui,
                                "theme-hue",
                                tr("主色相", "Hue"),
                                &readout,
                                axes.hue as f32,
                                0.0..=359.0,
                                &hue_stops,
                                None,
                            ) {
                                dragged_axes.hue = v.round() as u16 % 360;
                                dragged = true;
                            }
                        });
                        ui.allocate_ui(vec2(col_w, 38.0), |ui| {
                            let tag = if axes.harmony <= 30 {
                                tr("单色", "Mono")
                            } else if axes.harmony <= 65 {
                                tr("邻近", "Analog")
                            } else {
                                tr("撞色", "Split")
                            };
                            let readout = format!("{tag} {}", axes.harmony);
                            if let Some(v) = theme_gradient_slider(
                                ui,
                                "theme-harmony",
                                tr("色彩跨度", "Harmony"),
                                &readout,
                                axes.harmony as f32,
                                0.0..=100.0,
                                &harm_stops,
                                None,
                            ) {
                                dragged_axes.harmony = v.round() as u8;
                                dragged = true;
                            }
                        });
                    });
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = col_gap;
                        ui.allocate_ui(vec2(col_w, 38.0), |ui| {
                            let readout = if axes.vivid <= 3 {
                                tr("无色", "Off").to_string()
                            } else {
                                format!("{}%", axes.vivid)
                            };
                            if let Some(v) = theme_gradient_slider(
                                ui,
                                "theme-vivid",
                                tr("显色浓度", "Vividness"),
                                &readout,
                                axes.vivid as f32,
                                0.0..=100.0,
                                &vivid_stops,
                                None,
                            ) {
                                dragged_axes.vivid = v.round() as u8;
                                dragged = true;
                            }
                        });
                        ui.allocate_ui(vec2(col_w, 38.0), |ui| {
                            let readout = if axes.motion == 0 {
                                tr("静态", "Static").to_string()
                            } else {
                                format!("{}%", axes.motion)
                            };
                            let prog = if c.tinted {
                                (rgb3(d.accent_lo), rgb3(d.accent_hi))
                            } else {
                                (c.text3, c.text2)
                            };
                            if let Some(v) = theme_gradient_slider(
                                ui,
                                "theme-motion",
                                tr("流光动效", "Motion"),
                                &readout,
                                axes.motion as f32,
                                0.0..=100.0,
                                &[],
                                Some(prog),
                            ) {
                                dragged_axes.motion = v.round() as u8;
                                dragged = true;
                            }
                        });
                    });
                });

                if let Some(deg) = theme_angle_dial(ui, axes, &d) {
                    dragged_axes.angle = deg;
                    dragged = true;
                }
            });

            if dragged && action.is_none() {
                action = Some(ThemeDiyAction::Drag(dragged_axes));
            }

            ui.add_space(10.0);

            // Row 3: 4 derived OKLCH swatches + perf hint + share code pill
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (dots_rect, _) = ui.allocate_exact_size(vec2(46.0, 16.0), Sense::hover());
                let p = ui.painter();
                let colors = if d.tinted {
                    [rgb3(d.c1), rgb3(d.c2), rgb3(d.c3), rgb3(d.accent)]
                } else {
                    [c.card, c.fill, c.fill_hover, c.text3]
                };
                for (i, col) in colors.into_iter().enumerate() {
                    let ctr = pos2(dots_rect.left() + 5.0 + i as f32 * 12.0, dots_rect.center().y);
                    p.circle_filled(ctr, 4.5, col);
                    p.circle_stroke(ctr, 4.5, Stroke::new(0.8, c.stroke));
                }
                let perf_hint = if !d.tinted {
                    tr("纯净中性 · 零额外绘制", "Neutral · zero ambient overhead")
                } else if axes.motion == 0 {
                    tr("静态柔光 · 仅界面变动时绘制", "Static wash · zero idle ticks")
                } else {
                    tr("24 fps GPU 流光 · 失焦/远控自动休眠", "24 fps GPU drift · pauses when idle")
                };
                ui.label(RichText::new(perf_hint).font(font(11.5)).color(c.text3));

                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let code = axes.code_str();
                    let g = ui.painter().layout_no_wrap(code.clone(), FontId::monospace(11.0), c.text2);
                    let pill_w = g.size().x + 14.0;
                    let (pr, r) = ui.allocate_exact_size(vec2(pill_w, 22.0), Sense::click());
                    let hot = r.hovered();
                    ui.painter().rect_filled(pr, 6.0, if hot { c.fill_hover } else { c.field });
                    ui.painter().rect_stroke(pr, 6.0, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
                    ui.painter().galley(pr.center() - g.size() / 2.0, g, if hot { c.text } else { c.text2 });
                    if r.on_hover_cursor(egui::CursorIcon::PointingHand)
                        .on_hover_text(tr("点击复制主题分享码", "Click to copy theme share code"))
                        .clicked()
                    {
                        action = Some(ThemeDiyAction::CopyCode(code));
                    }
                });
            });
        })
        .response;

    let rect = frame_resp.rect;
    let bg = if light { rgba(0x000000, 0.025) } else { rgba(0x000000, 0.16) };
    let btm = if is_last { SET_RADIUS as u8 } else { 0 };
    let corners = CornerRadius { nw: 0, ne: 0, sw: btm, se: btm };
    let mut shapes = vec![egui::Shape::rect_filled(rect, corners, bg)];
    shapes.push(egui::Shape::hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.sep)));
    ui.painter().set(under, egui::Shape::Vec(shapes));
    action
}
