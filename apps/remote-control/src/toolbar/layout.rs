//! Toolbar layout, window positioning/sync, and GDI/glass painting.

use std::{
    collections::hash_map::DefaultHasher,
    hash::{Hash, Hasher},
    rc::Rc,
    time::Instant,
};

use windows::Win32::{
    Foundation::{COLORREF, HWND, POINT, RECT},
    Graphics::Gdi::{
        ClientToScreen, GetMonitorInfoW, HFONT, InvalidateRect, MONITOR_DEFAULTTONEAREST, MONITORINFO,
        MonitorFromWindow, UpdateWindow,
    },
    UI::WindowsAndMessaging::*,
};

use super::{mac_host, *};
use crate::{
    audio,
    gdi::{self, Canvas, coverage, rect, rgb},
    i18n::{is_en, tr},
    quality, theme, window,
};

pub(super) fn tip(part: Part, look: &Look) -> Option<String> {
    if look.host_mac && let Some(t) = mac_host::tip(part, look) {
        return Some(t);
    }
    Some(match part {
        Part::Badge | Part::Disconnect => return None,
        Part::Monitor => {
            let (current, count) = window::monitors();
            if count == 0 {
                tr("屏幕：无可用屏幕", "Displays: none available").into()
            } else if window::detached() {
                if is_en() {
                    format!("Display {}/{count} (switch display for this window)", current + 1)
                } else {
                    format!("屏幕 {}/{count}（切换此窗口显示的屏幕）", current + 1)
                }
            } else if is_en() {
                format!("Display {}/{count} (switch, virtual displays)", current + 1)
            } else {
                format!("屏幕 {}/{count}（切屏、虚拟屏）", current + 1)
            }
        }
        Part::Quality => tr("画面：分辨率、帧率、码率", "Display: resolution, frame rate, bitrate").into(),
        Part::Audio => {
            let main = if look.audio_enabled {
                tr("声音：点开调音量，右键静音", "Audio: click for settings, right-click to mute")
            } else {
                tr("声音：已静音（点开设置，右键恢复）", "Audio: muted (click for settings, right-click to unmute)")
            };
            if look.audio_mute_host {
                if is_en() {
                    format!("{main} · Host speakers muted")
                } else {
                    format!("{main} · 对方扬声器已静音")
                }
            } else {
                main.into()
            }
        }
        Part::More => {
            if window::detached() {
                tr("更多：Ctrl+Alt+Del、终端、指南", "More: Ctrl+Alt+Del, terminal, guide").into()
            } else {
                let base = tr("更多：隐私屏、锁屏、Ctrl+Alt+Del、终端", "More: privacy screen, auto-lock, Ctrl+Alt+Del, terminal");
                if look.privacy_screen {
                    if is_en() {
                        format!("Privacy screen ON (physical display off) · {base}")
                    } else {
                        format!("隐私屏已开启 · {base}")
                    }
                } else {
                    base.into()
                }
            }
        }
        Part::Full if look.full => tr("退出全屏", "Exit full screen").into(),
        Part::Full => tr("全屏", "Full screen").into(),
    })
}

/// Compact badge text in full-screen when healthy (e.g. "3 ms" instead of "局域网直连 · 3 ms").
pub(super) fn badge_text(look: &Look) -> &str {
    if look.full && look.tone == Tone::Good && !look.hold {
        look.badge.rsplit_once(" · ").map_or(look.badge.as_str(), |(_, tail)| tail)
    } else {
        &look.badge
    }
}

/// Reserves at least 3-digit latency width ("888 ms") so the top bar does not
/// jump horizontally when RTT fluctuates across 1/2/3 digits (e.g. 99 ms <-> 100 ms).
pub(super) fn stable_badge_width(c: &Canvas, text: &str, font: HFONT) -> i32 {
    let w = c.text_width(text, font);
    if let Some(before_ms) = text.strip_suffix(" ms") {
        let prefix = before_ms.trim_end_matches(|ch: char| ch.is_ascii_digit());
        if prefix.len() < before_ms.len() {
            let sample = format!("{prefix}888 ms");
            return w.max(c.text_width(&sample, font));
        }
    }
    w
}

pub(super) fn has_tip(part: Part) -> bool {
    !matches!(part, Part::Badge | Part::Disconnect)
}

fn tone_color(t: Tone, pal: &Pal) -> u32 {
    match t {
        Tone::Good => pal.green,
        Tone::Fair => pal.amber,
        Tone::Bad => pal.red,
    }
}

fn tone_badge(t: Tone, pal: &Pal) -> (u32, u32) {
    match t {
        Tone::Good => (pal.green_tint, pal.green_fg),
        Tone::Fair => (pal.amber_tint, pal.amber_fg),
        Tone::Bad => (pal.red_tint, pal.red_fg),
    }
}

/// The controls left to right from `x0`, centred in a strip `h` pixels high.
pub(super) struct Layout {
    pub(super) parts: Vec<(Part, RECT)>,
    seps: Vec<i32>,
    note: Option<RECT>,
    right: i32,
}

#[allow(clippy::too_many_arguments)]
fn layout(px: &dyn Fn(i32) -> i32, m: &Metrics, h: i32, x0: i32, badge_w: i32, end_w: i32, note_w: i32, look: &Look) -> Layout {
    let span = |size: i32| ((h - px(size)) / 2, (h + px(size)) / 2);
    let (mut parts, mut seps) = (Vec::new(), Vec::new());
    let mut x = x0;
    let (t, b) = span(m.badge_h);
    let bw = px(22) + badge_w + px(10);
    parts.push((Part::Badge, rect(x, t, x + bw, b)));
    if look.full {
        x += bw + px(6);
    } else {
        x += bw + px(6);
        seps.push(x);
        x += px(7);
    }
    // A new window can freely switch displays on its own, while session-wide
    // audio stays on the main window so audio is never duplicated.
    let icons: &[Part] = if window::detached() {
        &[Part::Monitor, Part::Quality, Part::More, Part::Full]
    } else {
        &[Part::Monitor, Part::Quality, Part::Audio, Part::More, Part::Full]
    };
    let (t, b) = span(m.icon_h);
    for &p in icons {
        let w = px(m.icon_w);
        parts.push((p, rect(x, t, x + w, b)));
        x += w + px(2);
    }
    if look.full {
        x += px(6);
    } else {
        x += px(4);
        seps.push(x);
        x += px(7);
    }
    let (t, b) = span(m.end_h);
    parts.push((Part::Disconnect, rect(x, t, x + end_w, b)));
    x += end_w;
    let note = look.released.then(|| {
        let r = rect(x + px(10), 0, x + px(10) + note_w + 2, h);
        x = r.right;
        r
    });
    Layout { parts, seps, note, right: x }
}

impl Layout {
    fn shift(&mut self, dx: i32) {
        for (_, r) in self.parts.iter_mut() {
            r.left += dx;
            r.right += dx;
        }
        for s in self.seps.iter_mut() {
            *s += dx;
        }
        if let Some(r) = self.note.as_mut() {
            r.left += dx;
            r.right += dx;
        }
        self.right += dx;
    }
}

pub(super) fn moved(r: &RECT, dx: i32, dy: i32) -> RECT {
    rect(r.left + dx, r.top + dy, r.right + dx, r.bottom + dy)
}

struct Paint<'a> {
    px: &'a dyn Fn(i32) -> i32,
    pf: &'a dyn Fn(f32) -> f32,
    font: HFONT,
    hover: Option<Hot>,
    pressed: Option<Hot>,
    stats: bool,
    menu: bool,
    audio_menu: bool,
    monitor_menu: bool,
    more_menu: bool,
    /// The controls react (the bar is down).
    live: bool,
    pal: &'a Pal,
}

/// The controls, `dy` pixels down from where `lay` has them.
fn paint_parts(c: &Canvas, lay: &Layout, dy: i32, h: i32, m: &Metrics, look: &Look, p: &Paint) {
    let px = p.px;
    let pal = p.pal;
    let glass = c.is_glass();
    let btext = badge_text(look);
    for (part, r) in &lay.parts {
        let r = moved(r, 0, dy);
        let pill_r = if glass { px(BAR_BTN_R) } else { (r.right - r.left).min(r.bottom - r.top) / 2 };
        let hot = p.live && p.hover == Some(Hot::Part(*part));
        let down = hot && p.pressed == Some(Hot::Part(*part));
        match part {
            Part::Badge => {
                let alert = look.hold || look.tone != Tone::Good;
                let fg = if alert {
                    let (tint, tfg) = tone_badge(look.tone, pal);
                    if glass {
                        let tc = tone_color(look.tone, pal);
                        let a = if down {
                            0.16
                        } else if hot || p.stats {
                            0.28
                        } else if theme::light() {
                            0.14
                        } else {
                            0.22
                        };
                        c.round_alpha(&r, pill_r, Some((rgb(tc), a)), None);
                    } else {
                        let fill = if down {
                            mix(tint, pal.bar_bg, 0.25)
                        } else if hot || p.stats {
                            mix(tint, tfg, 0.16)
                        } else {
                            tint
                        };
                        c.round(&r, pill_r, Some(rgb(fill)), None);
                    }
                    tfg
                } else {
                    if glass {
                        let bg = if down {
                            Some(pal.glass_down)
                        } else if hot {
                            Some(pal.glass_hover)
                        } else if p.stats {
                            Some(pal.glass_open)
                        } else {
                            None
                        };
                        if let Some((col, a)) = bg {
                            c.round_alpha(&r, pill_r, Some((rgb(col), a)), None);
                        }
                    } else {
                        let fill = if down {
                            Some(pal.down)
                        } else if hot {
                            Some(pal.hover)
                        } else if p.stats {
                            Some(pal.open)
                        } else {
                            None
                        };
                        if let Some(fill) = fill {
                            c.round(&r, pill_r, Some(rgb(fill)), None);
                        }
                    }
                    pal.text
                };
                let cy = (r.top + r.bottom) / 2;
                let dot_x = r.left + px(12);
                if look.full && !alert {
                    if glass {
                        c.circle_alpha(dot_x, cy, px(6), Some((rgb(tone_color(look.tone, pal)), 0.22)), None);
                    } else {
                        let halo = mix(pal.bar_bg, tone_color(look.tone, pal), 0.26);
                        c.circle(dot_x, cy, px(6), Some(rgb(halo)), None);
                    }
                }
                c.circle(dot_x, cy, px(4).min(px(3) + 1), Some(rgb(tone_color(look.tone, pal))), None);
                c.text(&rect(r.left + px(22), r.top, r.right - px(6), r.bottom), btext, p.font, rgb(fg), false);
            }
            Part::Disconnect => {
                let fg = if hot { pal.disc_hover_fg } else { pal.disc_fg };
                if glass {
                    let (col, a) = match (hot, down) {
                        (true, true) => pal.glass_disc_down,
                        (true, false) => pal.glass_disc_hover,
                        _ => pal.glass_disc_bg,
                    };
                    c.round_alpha(&r, pill_r, Some((rgb(col), a)), None);
                } else {
                    let fill = match (hot, down) {
                        (true, true) => pal.disc_down,
                        (true, false) => pal.disc_hover,
                        _ => pal.disc_bg,
                    };
                    c.round(&r, pill_r, Some(rgb(fill)), None);
                }
                c.text(&r, disconnect_label(), p.font, rgb(fg), true);
            }
            _ => {
                let open = (*part == Part::Quality && p.menu)
                    || (*part == Part::Audio && p.audio_menu)
                    || (*part == Part::Monitor && p.monitor_menu)
                    || (*part == Part::More && p.more_menu);
                if glass {
                    let bg = if down {
                        Some(pal.glass_down)
                    } else if hot {
                        Some(pal.glass_hover)
                    } else if open {
                        Some(pal.glass_open)
                    } else {
                        None
                    };
                    if let Some((col, a)) = bg {
                        c.round_alpha(&r, pill_r, Some((rgb(col), a)), None);
                    }
                } else {
                    let fill = if down {
                        Some(pal.down)
                    } else if hot {
                        Some(pal.hover)
                    } else if open {
                        Some(pal.open)
                    } else {
                        None
                    };
                    if let Some(fill) = fill {
                        c.round(&r, pill_r, Some(rgb(fill)), None);
                    }
                }
                let color = if *part == Part::More && look.privacy_screen {
                    pal.green
                } else if hot || open {
                    pal.text
                } else {
                    pal.text2
                };
                icon(c, *part, &r, p.pf, rgb(color), look, pal);
                if *part == Part::More && look.privacy_screen {
                    c.circle(r.right - px(5), r.top + px(5), px(3), Some(rgb(pal.green)), None);
                }
            }
        }
    }
    let cy = h / 2 + dy;
    for s in &lay.seps {
        if glass {
            c.fill_alpha(&rect(*s, cy - px(m.sep_h) / 2, *s + 1, cy + px(m.sep_h) / 2), rgb(pal.glass_sep.0), pal.glass_sep.1);
        } else {
            c.fill(&rect(*s, cy - px(m.sep_h) / 2, *s + 1, cy + px(m.sep_h) / 2), rgb(pal.sep));
        }
    }
    if let Some(n) = lay.note {
        c.text(&moved(&n, 0, dy), released_note(), p.font, rgb(pal.amber), false);
    }
}

/// The title bar of the session window `hwnd` (its WM_PAINT).
pub fn paint_caption(hwnd: HWND) {
    let px = gdi::scale(hwnd);
    let pf = |v: f32| v * px(96) as f32 / 96.0;
    let pal = pal_window();
    let h = px(CAPTION);
    let mut c = Canvas::begin_top(hwnd, rgb(pal.bar_bg), h);
    let look = look_bar();
    if look.full {
        return;
    }
    let name_f = c.font(px(13), false);
    let f = c.font(px(IN_CAPTION.font), false);
    let name = window::name();
    let name_w = c.text_width(&name, name_f);
    let badge_w = stable_badge_width(&c, &look.badge, f);
    let end_w = px(IN_CAPTION.min_end_w).max(c.text_width(disconnect_label(), f) + px(22));
    let note_w = c.text_width(released_note(), f);
    let active = unsafe { GetForegroundWindow() } == hwnd;
    let left = px(14);
    let w = c.size.right;
    let cw = px(CAP_W);
    let mut lay = layout(&px, &IN_CAPTION, h, 0, badge_w, end_w, note_w, &look);
    // Centred flat in the title bar; a narrow window shifts left of the caption
    // buttons, never overlapping them (device name truncates with ellipsis).
    let controls_w = lay.parts.last().map_or(0, |(_, r)| r.right);
    let dx = ((w - controls_w) / 2).max(left + name_w + px(14)).min(w - cw * 3 - px(8) - lay.right);
    lay.shift(dx);
    let controls_left = lay.parts.first().map_or(w - cw * 3 - px(8), |(_, r)| r.left);
    let name_max_w = (controls_left - left - px(12)).max(px(32));
    c.text(&rect(left, 0, left + (name_w + 2).min(name_max_w), h), &name, name_f, rgb(if active { pal.text } else { pal.text2 }), false);
    let (hover, pressed, stats, menu, audio_menu, monitor_menu, more_menu) = with(|s| {
        (s.hover.map(|h| h.0), s.pressed, s.stats, s.menu, s.audio_menu, s.monitor_menu, s.more_menu)
    })
    .unwrap_or((None, None, false, false, false, false, false));
    let paint = Paint { px: &px, pf: &pf, font: f, hover, pressed, stats, menu, audio_menu, monitor_menu, more_menu, live: true, pal };
    paint_parts(&c, &lay, 0, h, &IN_CAPTION, &look, &paint);

    let caps = [(Hot::Min, rect(w - cw * 3, 0, w - cw * 2, h)), (Hot::Max, rect(w - cw * 2, 0, w - cw, h)), (Hot::Close, rect(w - cw, 0, w, h))];
    let zoomed = unsafe { IsZoomed(hwnd) }.as_bool();
    for (k, r) in &caps {
        // The caption buttons win over controls a narrow window pushes under them.
        c.fill(r, rgb(pal.bar_bg));
        let hot = hover == Some(*k);
        paint_cap(&c, *k, r, hot, hot && pressed == Some(*k), zoomed, active, &pf, pal);
    }
    c.fill(&rect(0, h - 1, w, h), rgb(pal.sep));
    let mut hits: Vec<(Hot, RECT)> = caps.to_vec();
    hits.extend(lay.parts.iter().filter(|(_, r)| r.right <= w - cw * 3).map(|(p, r)| (Hot::Part(*p), *r)));
    let need_follow = with(|s| {
        let changed = s.caption != hits;
        s.caption = hits;
        changed && (s.stats || s.menu || s.audio_menu || s.monitor_menu || s.more_menu || s.tip_shown || window::no_display())
    })
    .unwrap_or(false);
    if need_follow {
        post(WM_APP_FOLLOW);
    }
}

/// A caption button with its glyph, drawn like Windows 11's.
#[allow(clippy::too_many_arguments)]
fn paint_cap(c: &Canvas, k: Hot, r: &RECT, hot: bool, down: bool, zoomed: bool, active: bool, pf: &dyn Fn(f32) -> f32, pal: &Pal) {
    let close = k == Hot::Close;
    if hot {
        let bg = match (close, down) {
            (true, false) => CLOSE_HOT,
            (true, true) => CLOSE_DOWN,
            (false, false) => pal.hover,
            (false, true) => pal.down,
        };
        c.fill(r, rgb(bg));
    }
    let color = rgb(if hot && close {
        0xffffff
    } else if active || hot {
        pal.text
    } else {
        pal.text2
    });
    let (cx, cy) = (((r.left + r.right) / 2) as f32 + 0.5, ((r.top + r.bottom) / 2) as f32 + 0.5);
    let s = pf(5.0).round();
    let w = pf(1.0);
    match k {
        Hot::Min => c.lines(&[(cx - s, cy), (cx + s, cy)], w, color),
        Hot::Max if zoomed => {
            let o = pf(2.0).round();
            c.lines(&[(cx - s, cy - s + o), (cx + s - o, cy - s + o), (cx + s - o, cy + s), (cx - s, cy + s), (cx - s, cy - s + o)], w, color);
            c.lines(&[(cx - s + o, cy - s + o), (cx - s + o, cy - s), (cx + s, cy - s), (cx + s, cy + s - o), (cx + s - o, cy + s - o)], w, color);
        }
        Hot::Max => c.lines(&[(cx - s, cy - s), (cx + s, cy - s), (cx + s, cy + s), (cx - s, cy + s), (cx - s, cy - s)], w, color),
        Hot::Close => {
            c.lines(&[(cx - s, cy - s), (cx + s, cy + s)], w, color);
            c.lines(&[(cx + s, cy - s), (cx - s, cy + s)], w, color);
        }
        Hot::Part(_) => {}
    }
}

struct Measured {
    badge_w: i32,
    end_w: i32,
    note_w: i32,
    tip_w: i32,
    key_w: i32,
    value_w: i32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum MonPopupKind {
    Monitor,
    More,
    NoDisplay,
}

enum CachedPopup {
    Menu(Rc<Menu>),
    Mon(Rc<MonLayout>),
}

struct PopupCache {
    key: u64,
    layout: CachedPopup,
}

/// The offscreen DC owns its cached GDI fonts and popup layout cache,
/// dropping all GDI handles together when recreated on DPI change or exit.
pub(super) struct MeasureDc {
    canvas: Canvas,
    dpi_px: i32,
    bar_font_px: i32,
    bar: HFONT,
    regular: HFONT,
    bold: HFONT,
    small: HFONT,
    tiny: HFONT,
    popup_cache: Option<PopupCache>,
}

impl MeasureDc {
    fn ensure<'a>(st: &'a mut State, px: &dyn Fn(i32) -> i32, bar_font_dp: i32) -> &'a mut Self {
        let dpi_px = px(96);
        let bar_font_px = px(bar_font_dp);
        if st.measure_dc.as_ref().is_none_or(|dc| dc.dpi_px != dpi_px || dc.bar_font_px != bar_font_px) {
            let mut canvas = Canvas::offscreen(1, 1, rgb(PAL_DARK.bar_bg));
            let bar = canvas.font(bar_font_px, false);
            let regular = canvas.font(px(13), false);
            let bold = canvas.font_weight(px(14), 600);
            let small = canvas.font(px(12), false);
            let tiny = canvas.font(px(11), false);
            st.measure_dc = Some(MeasureDc {
                canvas,
                dpi_px,
                bar_font_px,
                bar,
                regular,
                bold,
                small,
                tiny,
                popup_cache: None,
            });
        }
        st.measure_dc.as_mut().expect("created above")
    }

    fn fonts(&self) -> PopupFonts {
        PopupFonts { regular: self.regular, bold: self.bold, small: self.small, tiny: self.tiny }
    }
}

fn menu_cache_key(dpi_px: i32, look_full: bool, audio_menu: bool, host_mac: bool) -> u64 {
    let mut h = DefaultHasher::new();
    (if audio_menu { 2u8 } else { 1u8 }, dpi_px, look_full, theme::light(), is_en()).hash(&mut h);
    if audio_menu {
        let c = audio::config::choice();
        (c.enabled, c.channels, c.lossless, audio::config::host_muted(), audio::config::active_rate_hz()).hash(&mut h);
    } else {
        (quality::line_offered(), host_mac).hash(&mut h);
        match quality::streaming() {
            Some(((w, h_px), s)) => (1u8, w, h_px, s.fps, s.max_kbps, s.yuv444, s.can444).hash(&mut h),
            None => 0u8.hash(&mut h),
        }
    }
    h.finish()
}

fn mon_cache_key(dpi_px: i32, st: &State, look: &Look, kind: MonPopupKind) -> u64 {
    let mut h = DefaultHasher::new();
    let tag = match kind {
        MonPopupKind::Monitor => 3u8,
        MonPopupKind::More => 4u8,
        MonPopupKind::NoDisplay => 5u8,
    };
    let is_detached = window::detached();
    (tag, dpi_px, look.full, theme::light(), is_en(), is_detached).hash(&mut h);
    (
        look.host_mac,
        look.input,
        look.monitor_idx,
        look.remembered_dpi,
        look.remember_monitor_dpi,
        look.vdriver_status,
        look.vdriver_error.as_str(),
        look.vdisplay_error.as_deref(),
        look.privacy_screen,
        look.privacy_physical,
    )
        .hash(&mut h);
    (
        look.private_switch,
        look.privacy_allowed,
        look.privacy_auto,
        look.lock_on_disconnect,
        look.remember_vdisplays,
        look.remembered_vdisplay_count,
        look.vdisplay_memory_supported,
        look.privacy_pending,
        look.privacy_error.as_deref(),
        look.no_display,
    )
        .hash(&mut h);
    match kind {
        MonPopupKind::Monitor => {
            look.monitor_list.len().hash(&mut h);
            for m in &look.monitor_list {
                (
                    m.id.as_str(),
                    m.width,
                    m.height,
                    m.hz,
                    m.primary,
                    m.is_virtual,
                    m.kind,
                    m.dpi_percent,
                    m.dpi_min_percent,
                    m.dpi_max_percent,
                )
                    .hash(&mut h);
            }
            look.windows.len().hash(&mut h);
            for w in &look.windows {
                (w.hwnd, w.monitor, w.app_name.as_str(), w.title.as_str()).hash(&mut h);
            }
            (
                std::mem::discriminant(&st.mon_view),
                std::mem::discriminant(&st.mon_preset),
                st.mon_w_buf.as_str(),
                st.mon_h_buf.as_str(),
                st.mon_hz_buf.as_str(),
            )
                .hash(&mut h);
            let mut closing_xor = 0u64;
            for id in &st.mon_closing {
                let mut ih = DefaultHasher::new();
                id.hash(&mut ih);
                closing_xor ^= ih.finish();
            }
            (st.mon_closing.len(), closing_xor).hash(&mut h);
            if !look.host_mac {
                if st.mon_view == MonView::Create {
                    let f = quality::follow_vdisplay_spec();
                    (f.width, f.height, f.hz, f.dpi_percent).hash(&mut h);
                }
                let popouts_supported = !is_detached && crate::view::can_detach_display();
                popouts_supported.hash(&mut h);
                if popouts_supported {
                    window::opening_ids().hash(&mut h);
                    crate::view::pending_popouts().hash(&mut h);
                    window::failed_ids().hash(&mut h);
                }
            }
        }
        MonPopupKind::More => {
            (st.more_privacy, st.more_guide, st.more_mac_keys, look.privacy_overlay, window::remote_can_unlock()).hash(&mut h);
            let keys = window::viewer_hotkeys();
            use crate::hotkeys::Action;
            for action in [
                Action::Boss,
                Action::Fullscreen,
                Action::Release,
                Action::GameMouse,
                Action::Quit,
                Action::Sas,
            ] {
                keys.get(action).map(|k| k.to_string()).hash(&mut h);
            }
        }
        MonPopupKind::NoDisplay => {
            (
                st.no_disp_create_open,
                std::mem::discriminant(&st.mon_preset),
                st.mon_w_buf.as_str(),
                st.mon_h_buf.as_str(),
                st.mon_hz_buf.as_str(),
            )
                .hash(&mut h);
            if st.no_disp_create_open {
                let f = quality::follow_vdisplay_spec();
                (f.width, f.height, f.hz, f.dpi_percent).hash(&mut h);
            }
        }
    }
    h.finish()
}

fn cached_menu(st: &mut State, px: &dyn Fn(i32) -> i32, look: &Look, audio_menu: bool) -> Rc<Menu> {
    let key = menu_cache_key(px(96), look.full, audio_menu, look.host_mac);
    let dc = MeasureDc::ensure(st, px, IN_BAR.font);
    if let Some(cache) = &dc.popup_cache
        && cache.key == key
        && let CachedPopup::Menu(m) = &cache.layout
    {
        return Rc::clone(m);
    }
    let menu = Rc::new(if audio_menu {
        audio_menu_layout_with_dc(&dc.canvas, dc.regular, px)
    } else {
        menu_layout_with_dc(&dc.canvas, dc.regular, px, !look.host_mac)
    });
    dc.popup_cache = Some(PopupCache { key, layout: CachedPopup::Menu(Rc::clone(&menu)) });
    menu
}

fn cached_mon(
    st: &mut State,
    px: &dyn Fn(i32) -> i32,
    look: &Look,
    pal: &Pal,
    kind: MonPopupKind,
) -> Rc<MonLayout> {
    let key = mon_cache_key(px(96), st, look, kind);
    let dc = MeasureDc::ensure(st, px, IN_BAR.font);
    if let Some(cache) = &dc.popup_cache
        && cache.key == key
        && let CachedPopup::Mon(m) = &cache.layout
    {
        return Rc::clone(m);
    }
    let mut dc = st.measure_dc.take().expect("created above");
    let fonts = dc.fonts();
    let built = Rc::new(match kind {
        MonPopupKind::Monitor => monitor_menu_layout_with_dc(&dc.canvas, fonts, px, st, look, pal),
        MonPopupKind::More => more_menu_layout_with_dc(&dc.canvas, fonts, px, st, look, pal),
        MonPopupKind::NoDisplay => no_display_card_layout_with_dc(&dc.canvas, fonts, px, st, look, pal),
    });
    dc.popup_cache = Some(PopupCache { key, layout: CachedPopup::Mon(Rc::clone(&built)) });
    st.measure_dc = Some(dc);
    built
}

/// Measures with the controls' font: the badge, the disconnect button, the
/// released note, the tip (if one is due) and the numbers' widest key and value.
fn measure(st: &mut State, px: &dyn Fn(i32) -> i32, m: &Metrics, look: &Look, tip_text: Option<&str>) -> Measured {
    let dc = MeasureDc::ensure(st, px, m.font);
    let (c, f, tf) = (&dc.canvas, dc.bar, dc.regular);
    let key_w = look.rows.iter().map(|r| c.text_width(&r.0, tf)).max().unwrap_or(0);
    let value_w = look.rows.iter().map(|r| c.text_width(&r.1, tf)).max().unwrap_or(0);
    Measured {
        badge_w: stable_badge_width(c, badge_text(look), f),
        end_w: px(m.min_end_w).max(c.text_width(disconnect_label(), f) + px(22)),
        note_w: c.text_width(released_note(), f),
        tip_w: tip_text.map_or(0, |t| c.text_width(t, tf)),
        key_w,
        value_w,
    }
}

fn due_tip(st: &State, look: &Look) -> Option<(Part, String)> {
    match st.hover {
        Some((Hot::Part(p), since))
            if since.elapsed() >= TIP_DELAY
                && !st.stats
                && !st.menu
                && !st.audio_menu
                && !st.monitor_menu
                && !st.more_menu =>
        {
            tip(p, look).map(|t| (p, t))
        }
        _ => None,
    }
}

pub(super) fn mon_action_tip(action: &MonAction) -> Option<String> {
    match action {
        MonAction::Detach(..) => Some(tr("在新窗口中打开此屏幕", "Open this display in a new window").into()),
        MonAction::CloseVirtual(_) => Some(tr("关闭并移除此虚拟屏", "Close and remove this virtual display").into()),
        _ => None,
    }
}

pub(super) fn due_pop_tip(st: &State) -> Option<(RECT, String)> {
    if !st.monitor_menu || st.mon_pressed.is_some() {
        return None;
    }
    let idx = st.mon_hover?;
    let since = st.mon_hover_since?;
    if since.elapsed() < POP_TIP_DELAY {
        return None;
    }
    let (action, br) = st.mon_hits.get(idx)?;
    let text = mon_action_tip(action)?;
    Some((*br, text))
}

fn panel_size(px: &dyn Fn(i32) -> i32, look: &Look, key_w: i32, value_w: i32) -> (i32, i32) {
    (px(STATS_W).max(key_w + value_w + px(32 + 24)), px(14) * 2 + px(ROW_H) * look.rows.len() as i32)
}

fn paint_panel(c: &Canvas, r: &RECT, px: &dyn Fn(i32) -> i32, f: HFONT, look: &Look, value_w: i32, pal: &Pal) {
    if !c.is_glass() {
        c.round(r, px(12), Some(rgb(pal.pop_bg)), None);
    }
    for (i, (k, v)) in look.rows.iter().enumerate() {
        let y = r.top + px(14) + px(ROW_H) * i as i32;
        let row = rect(r.left + px(16), y, r.right - px(16), y + px(ROW_H));
        c.text(&row, k, f, rgb(pal.text2), false);
        c.text(&rect(row.right - value_w - 2, y, row.right, y + px(ROW_H)), v, f, rgb(pal.text), false);
    }
}

fn paint_tip(c: &Canvas, r: &RECT, px: &dyn Fn(i32) -> i32, f: HFONT, text: &str, pal: &Pal) {
    if !c.is_glass() {
        c.round(r, px(8), Some(rgb(pal.pop_bg)), None);
    }
    c.text(r, text, f, rgb(pal.text), true);
}

fn owner_geom(owner: HWND) -> (i32, i32, i32, i32) {
    let (origin, client_w) = owner_top(owner);
    let dpi = gdi::scale(owner)(96);
    (origin.x, origin.y, client_w, dpi)
}

struct TabPlan {
    pos: POINT,
    w: i32,
    h: i32,
    pill_w: i32,
    pill_h: i32,
    pill_y: i32,
    alpha: f32,
    active: bool,
}

struct SyncPlan {
    pop_hwnd: HWND,
    tip_hwnd: HWND,
    tab_hwnd: HWND,
    theme_changed: bool,
    tip_changed: bool,
    start_anim: bool,
    bar: Option<RECT>,
    pop: Option<RECT>,
    tip: Option<RECT>,
    tab: Option<TabPlan>,
}

/// Computes the left X coordinate for a top-edge element of width `w` anchored
/// at `ratio` (`0.0..=1.0`) within `[origin_x, origin_x + client_w]`, clamped
/// with `margin` padding from both edges.
pub(super) fn anchored_left(origin_x: i32, client_w: i32, w: i32, ratio: f32, margin: i32) -> i32 {
    let min_l = origin_x + margin;
    let max_l = (origin_x + client_w - margin - w).max(min_l);
    let center = origin_x as f32 + client_w as f32 * ratio.clamp(0.0, 1.0);
    let ideal = (center - w as f32 / 2.0).round() as i32;
    ideal.clamp(min_l, max_l)
}

/// Updates the normalized horizontal center ratio after dragging by `dx` pixels.
pub(super) fn dragged_tab_ratio(start_ratio: f32, dx: i32, client_w: i32, tab_w: i32, margin: i32) -> f32 {
    if client_w <= 0 {
        return start_ratio.clamp(0.0, 1.0);
    }
    let min_center = (margin + tab_w / 2) as f32;
    let max_center = (client_w - margin - tab_w / 2).max(margin + tab_w / 2) as f32;
    let start_center = (client_w as f32 * start_ratio.clamp(0.0, 1.0)).clamp(min_center, max_center);
    let next_center = (start_center + dx as f32).clamp(min_center, max_center);
    (next_center / client_w as f32).clamp(0.0, 1.0)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct WindowOp {
    /// Set final bounds while still hidden before showing.
    pub(super) pre_bounds: bool,
    /// Show the hidden window and bring it to the top of owned popups once.
    pub(super) show_top: bool,
    /// Move/resize an already-visible window without touching Z-order.
    pub(super) reposition: Option<SET_WINDOW_POS_FLAGS>,
    /// Repaint the window synchronously.
    pub(super) paint: bool,
}

pub(super) fn plan_window_op(was_visible: bool, cur: Option<RECT>, target: RECT, repaint: bool) -> WindowOp {
    let (w, h) = ((target.right - target.left).max(1), (target.bottom - target.top).max(1));
    let (moved, resized) = match cur {
        Some(c) => (c.left != target.left || c.top != target.top, (c.right - c.left) != w || (c.bottom - c.top) != h),
        None => (true, true),
    };
    if !was_visible {
        return WindowOp {
            pre_bounds: moved || resized,
            show_top: true,
            reposition: None,
            paint: true,
        };
    }
    let reposition = if moved || resized {
        let mut flags = SWP_NOACTIVATE | SWP_NOZORDER;
        if !moved {
            flags |= SWP_NOMOVE;
        }
        if !resized {
            flags |= SWP_NOSIZE;
        }
        Some(flags)
    } else {
        None
    };
    WindowOp {
        pre_bounds: false,
        show_top: false,
        reposition,
        paint: repaint || resized,
    }
}

fn show(hwnd: HWND, on: bool) {
    if hwnd.0.is_null() {
        return;
    }
    unsafe {
        if IsWindowVisible(hwnd).as_bool() != on {
            let _ = ShowWindow(hwnd, if on { SW_SHOWNOACTIVATE } else { SW_HIDE });
        }
    }
}

fn place_and_paint(hwnd: HWND, r: RECT, repaint: bool) {
    if hwnd.0.is_null() {
        return;
    }
    let (w, h) = ((r.right - r.left).max(1), (r.bottom - r.top).max(1));
    unsafe {
        let was_visible = IsWindowVisible(hwnd).as_bool();
        let mut cur = RECT::default();
        let cur = GetWindowRect(hwnd, &mut cur).is_ok().then_some(cur);
        let op = plan_window_op(was_visible, cur, r, repaint);
        if op.pre_bounds {
            let _ = SetWindowPos(hwnd, None, r.left, r.top, w, h, SWP_NOACTIVATE | SWP_NOZORDER);
        }
        if op.show_top {
            let _ = SetWindowPos(
                hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
            );
        }
        if let Some(flags) = op.reposition {
            let _ = SetWindowPos(hwnd, None, r.left, r.top, w, h, flags);
        }
        if op.paint {
            let _ = InvalidateRect(Some(hwnd), None, false);
            let _ = UpdateWindow(hwnd);
        }
    }
}

fn work_area(owner: HWND) -> RECT {
    let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
    let ok = unsafe { GetMonitorInfoW(MonitorFromWindow(owner, MONITOR_DEFAULTTONEAREST), &mut mi) }.as_bool();
    if ok {
        mi.rcWork
    } else {
        let mut r = RECT::default();
        unsafe {
            let _ = SystemParametersInfoW(SPI_GETWORKAREA, 0, Some(&mut r as *mut RECT as *mut _), Default::default());
        }
        r
    }
}

fn clamp_rect(r: RECT, bounds: &RECT, pad: i32) -> RECT {
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    let min_x = bounds.left + pad;
    let max_x = (bounds.right - pad - w).max(min_x);
    let min_y = bounds.top + pad;
    let max_y = (bounds.bottom - pad - h).max(min_y);
    let x = r.left.clamp(min_x, max_x);
    let y = r.top.clamp(min_y, max_y);
    rect(x, y, x + w, y + h)
}

fn plan_sync(st: &mut State) -> Option<SyncPlan> {
    sync_mon_pref(st);
    let need_full = st.stats || st.monitor_menu || st.more_menu || !st.mon_closing.is_empty() || window::no_display();
    let look = if need_full { look() } else { look_bar() };
    prune_mon_closing(st, &look);
    if st.stats && look.rows.is_empty() {
        st.stats = false;
    }
    let cur_light = theme::light();
    let cur_trans = theme::transparency_enabled();
    let theme_changed = cur_light != st.last_light || cur_trans != st.last_trans;
    if theme_changed {
        st.last_light = cur_light;
        st.last_trans = cur_trans;
        st.collapsed_drawn = false;
    }
    if look.full != st.full {
        st.full = look.full;
        st.collapsed_drawn = false;
        st.hover = None;
        st.pressed = None;
        st.r_pressed = None;
        st.tab_hover = false;
        st.tab_pressed = false;
        st.tab_dragging = false;
        if look.full {
            let now = Instant::now();
            st.started = now;
            st.last_near = now;
            st.open = true;
            st.t = 1.0;
        }
    }

    let px = gdi::scale(st.owner);
    let pal_pop = pal_popup(look.full);
    let mut start_anim = false;

    if look.full {
        let is_collapsed = st.t == 0.0
            && !look.hold
            && !look.released
            && !look.no_display
            && !st.menu
            && !st.audio_menu
            && !st.monitor_menu
            && !st.more_menu
            && !st.stats
            && st.hover.is_none();
        let geom = owner_geom(st.owner);
        if is_collapsed && st.collapsed_drawn && st.collapsed_geom == geom {
            return None;
        }
        if (look.hold || look.released || look.no_display) && !st.open {
            st.open = true;
            st.last_frame = Instant::now();
            start_anim = true;
        }

        let tip_due = due_tip(st, &look);
        let pop_tip_due = if tip_due.is_none() { due_pop_tip(st) } else { None };
        let tip_str = tip_due
            .as_ref()
            .map(|t| t.1.as_str())
            .or_else(|| pop_tip_due.as_ref().map(|t| t.1.as_str()));
        let m = measure(st, &px, &IN_BAR, &look, tip_str);
        let h = px(BAR_H);
        let fy = px(BAR_FLOAT_Y);
        let lay = layout(&px, &IN_BAR, h, px(6), m.badge_w, m.end_w, m.note_w, &look);
        let bar_w = lay.right + if lay.note.is_some() { px(12) } else { px(6) };

        let (origin, client_w) = owner_top(st.owner);
        let bar_l = anchored_left(origin.x, client_w, bar_w, st.tab_x_ratio, px(12));
        let e = eased(st.t);
        let off = ((1.0 - e) * (fy + h + px(14)) as f32).round() as i32;
        let bar_t = origin.y + fy - off;
        let bar_rect = rect(bar_l, bar_t, bar_l + bar_w, bar_t + h);
        st.bar_screen = bar_rect;
        st.parts = lay.parts;

        let show_bar = e > 0.02;
        let bar = show_bar.then_some(bar_rect);

        let (pop_size, has_pop) = popup_size(&px, st, &look, m.key_w, m.value_w, pal_pop);
        let pop = if has_pop && show_bar {
            let (pw, ph) = pop_size;
            let pl = anchored_left(origin.x, client_w, pw, st.tab_x_ratio, px(6));
            let pt = bar_rect.bottom + px(8);
            let work = work_area(st.owner);
            let pr = clamp_rect(rect(pl, pt, pl + pw, pt + ph), &work, px(6));
            Some(pr)
        } else {
            None
        };
        st.panel_screen = pop;
        if pop.is_none() {
            st.chips.clear();
            st.sliders.clear();
            st.mon_hits.clear();
        }

        let mut tip_changed = false;
        let tip = if show_bar
            && let Some((p, text)) = tip_due
            && let Some((_, br)) = st.parts.iter().find(|(q, _)| *q == p)
        {
            let tw = m.tip_w + px(18);
            let tl = bar_rect.left + (br.left + br.right) / 2 - tw / 2;
            let tt = bar_rect.bottom + px(8);
            let work = work_area(st.owner);
            tip_changed = st.tip_text != text;
            st.tip_text = text;
            st.tip_shown = true;
            Some(clamp_rect(rect(tl, tt, tl + tw, tt + px(26)), &work, px(6)))
        } else if let Some((br, text)) = pop_tip_due
            && let Some(pop_rect) = pop
        {
            let tw = m.tip_w + px(18);
            let th = px(26);
            let work = work_area(st.owner);
            let tl = pop_rect.left + (br.left + br.right) / 2 - tw / 2;
            let below = pop_rect.top + br.bottom + px(6);
            let tt = if below + th <= work.bottom - px(6) {
                below
            } else {
                pop_rect.top + br.top - px(6) - th
            };
            tip_changed = st.tip_text != text;
            st.tip_text = text;
            st.tip_shown = true;
            Some(clamp_rect(rect(tl, tt, tl + tw, tt + th), &work, px(6)))
        } else {
            st.tip_shown = false;
            st.tip_text.clear();
            None
        };

        let tab_a = (1.0 - e * 1.4).clamp(0.0, 1.0);
        let tab_active = st.tab_hover || st.tab_pressed || st.tab_dragging;
        let tab = (tab_a > 0.01).then(|| {
            let pill_h = px(if tab_active { BAR_TAB_H + 1 } else { BAR_TAB_H }).max(3);
            let pill_w = px(if tab_active { BAR_TAB_W + 6 } else { BAR_TAB_W });
            let pill_y = px(BAR_TAB_Y);
            let pad_x = px(BAR_TAB_PAD_X);
            let pad_b = px(BAR_TAB_PAD_B);
            let w = px(BAR_TAB_W + 6) + pad_x * 2;
            let h = pill_y + px(BAR_TAB_H + 1).max(3) + pad_b;
            let x = anchored_left(origin.x, client_w, w, st.tab_x_ratio, px(16));
            TabPlan {
                pos: POINT { x, y: origin.y },
                w,
                h,
                pill_w,
                pill_h,
                pill_y,
                alpha: tab_a,
                active: tab_active,
            }
        });

        if is_collapsed {
            st.collapsed_drawn = true;
            st.collapsed_geom = geom;
        } else {
            st.collapsed_drawn = false;
        }

        Some(SyncPlan {
            pop_hwnd: st.pop_hwnd,
            tip_hwnd: st.tip_hwnd,
            tab_hwnd: st.tab_hwnd,
            theme_changed,
            tip_changed,
            start_anim,
            bar,
            pop,
            tip,
            tab,
        })
    } else {
        st.collapsed_drawn = false;
        st.parts.clear();
        st.bar_screen = RECT::default();

        let tip_due = due_tip(st, &look);
        let pop_tip_due = if tip_due.is_none() { due_pop_tip(st) } else { None };
        let tip_str = tip_due
            .as_ref()
            .map(|t| t.1.as_str())
            .or_else(|| pop_tip_due.as_ref().map(|t| t.1.as_str()));
        let m = measure(st, &px, &IN_CAPTION, &look, tip_str);
        let owner = st.owner;
        let work = work_area(owner);
        let screen = |r: &RECT| {
            let mut p = POINT { x: r.left, y: r.top };
            unsafe {
                let _ = ClientToScreen(owner, &mut p);
            }
            rect(p.x, p.y, p.x + r.right - r.left, p.y + r.bottom - r.top)
        };
        let find_in = |caption: &[(Hot, RECT)], k: Hot| caption.iter().find(|(h, _)| *h == k).map(|(_, r)| screen(r));
        let (origin, client_w) = owner_top(owner);

        let pop = if st.stats && !look.rows.is_empty() {
            find_in(&st.caption, Hot::Part(Part::Badge)).map(|b| {
                let (w, h) = panel_size(&px, &look, m.key_w, m.value_w);
                let top = b.bottom + px(8);
                clamp_rect(rect(b.left - px(6), top, b.left - px(6) + w, top + h), &work, px(6))
            })
        } else if st.menu {
            find_in(&st.caption, Hot::Part(Part::Quality)).map(|b| {
                let (w, h) = cached_menu(st, &px, &look, false).size;
                let l = (b.left - px(6)).min(origin.x + client_w - w - px(6)).max(origin.x + px(6));
                clamp_rect(rect(l, b.bottom + px(8), l + w, b.bottom + px(8) + h), &work, px(6))
            })
        } else if st.audio_menu {
            find_in(&st.caption, Hot::Part(Part::Audio)).map(|b| {
                let (w, h) = cached_menu(st, &px, &look, true).size;
                let l = (b.left - px(6)).min(origin.x + client_w - w - px(6)).max(origin.x + px(6));
                clamp_rect(rect(l, b.bottom + px(8), l + w, b.bottom + px(8) + h), &work, px(6))
            })
        } else if st.monitor_menu {
            find_in(&st.caption, Hot::Part(Part::Monitor)).map(|b| {
                let (w, h) = cached_mon(st, &px, &look, pal_pop, MonPopupKind::Monitor).size;
                let l = (b.left - px(6)).min(origin.x + client_w - w - px(6)).max(origin.x + px(6));
                clamp_rect(rect(l, b.bottom + px(8), l + w, b.bottom + px(8) + h), &work, px(6))
            })
        } else if st.more_menu {
            find_in(&st.caption, Hot::Part(Part::More)).map(|b| {
                let (w, h) = cached_mon(st, &px, &look, pal_pop, MonPopupKind::More).size;
                let l = ((b.left + b.right) / 2 - w / 2).min(origin.x + client_w - w - px(6)).max(origin.x + px(6));
                clamp_rect(rect(l, b.bottom + px(8), l + w, b.bottom + px(8) + h), &work, px(6))
            })
        } else if look.no_display {
            let mut p = POINT::default();
            let mut cr = RECT::default();
            unsafe {
                let _ = ClientToScreen(owner, &mut p);
                let _ = GetClientRect(owner, &mut cr);
            }
            let (cw, ch) = cached_mon(st, &px, &look, pal_pop, MonPopupKind::NoDisplay).size;
            let cap_h = px(CAPTION);
            let cx = p.x + ((cr.right - cw) / 2).max(0);
            let cy = p.y + cap_h + (((cr.bottom - cap_h) - ch) / 2).max(px(24));
            Some(clamp_rect(rect(cx, cy, cx + cw, cy + ch), &work, px(6)))
        } else {
            None
        };
        st.panel_screen = pop;
        if pop.is_none() {
            st.chips.clear();
            st.sliders.clear();
            st.mon_hits.clear();
        }

        let mut tip_changed = false;
        let tip = if let Some((p, text)) = tip_due
            && let Some(r) = find_in(&st.caption, Hot::Part(p))
        {
            let tw = m.tip_w + px(18);
            let tl = (r.left + r.right) / 2 - tw / 2;
            tip_changed = st.tip_text != text;
            st.tip_text = text;
            st.tip_shown = true;
            Some(clamp_rect(rect(tl, r.bottom + px(8), tl + tw, r.bottom + px(8) + px(26)), &work, px(6)))
        } else if let Some((br, text)) = pop_tip_due
            && let Some(pop_rect) = pop
        {
            let tw = m.tip_w + px(18);
            let th = px(26);
            let tl = pop_rect.left + (br.left + br.right) / 2 - tw / 2;
            let below = pop_rect.top + br.bottom + px(6);
            let tt = if below + th <= work.bottom - px(6) {
                below
            } else {
                pop_rect.top + br.top - px(6) - th
            };
            tip_changed = st.tip_text != text;
            st.tip_text = text;
            st.tip_shown = true;
            Some(clamp_rect(rect(tl, tt, tl + tw, tt + th), &work, px(6)))
        } else {
            st.tip_shown = false;
            st.tip_text.clear();
            None
        };

        Some(SyncPlan {
            pop_hwnd: st.pop_hwnd,
            tip_hwnd: st.tip_hwnd,
            tab_hwnd: st.tab_hwnd,
            theme_changed,
            tip_changed,
            start_anim: false,
            bar: None,
            pop,
            tip,
            tab: None,
        })
    }
}

fn popup_size(
    px: &dyn Fn(i32) -> i32,
    st: &mut State,
    look: &Look,
    key_w: i32,
    value_w: i32,
    pal: &Pal,
) -> ((i32, i32), bool) {
    if st.menu {
        (cached_menu(st, px, look, false).size, true)
    } else if st.audio_menu {
        (cached_menu(st, px, look, true).size, true)
    } else if st.monitor_menu {
        (cached_mon(st, px, look, pal, MonPopupKind::Monitor).size, true)
    } else if st.more_menu {
        (cached_mon(st, px, look, pal, MonPopupKind::More).size, true)
    } else if st.stats && !look.rows.is_empty() {
        (panel_size(px, look, key_w, value_w), true)
    } else if look.no_display {
        (cached_mon(st, px, look, pal, MonPopupKind::NoDisplay).size, true)
    } else {
        ((0, 0), false)
    }
}

fn draw_tab_window(tab_hwnd: HWND, tab: &TabPlan) {
    if tab_hwnd.0.is_null() {
        return;
    }
    let c = Canvas::offscreen(tab.w, tab.h, rgb(0x000000));
    let pw = tab.pill_w as f32;
    let ph = tab.pill_h as f32;
    let pl = (tab.w as f32 - pw) / 2.0;
    let pt = tab.pill_y as f32;
    let tr = [pl, pt, pl + pw, pt + ph];
    let trad = ph / 2.0;
    // Soft 1px dark rim around the frosted white pill so it remains legible
    // over both bright maximized browser titlebars and dark wallpapers.
    let rim = [pl - 1.0, pt - 1.0, pl + pw + 1.0, pt + ph + 1.0];
    let rim_rad = trad + 1.0;
    let fill_max = if tab.active { 0.92 } else { 0.54 };
    let rim_max = if tab.active { 0.30 } else { 0.20 };
    // Keep alpha >= 1/255 across the slim hit-box so UpdateLayeredWindow
    // routes clicks anywhere on the top-edge target to tab_wndproc.
    let hit_floor = if tab.alpha > 0.5 { 1.0 / 255.0 } else { 0.0 };
    c.present_layered_with(tab_hwnd, tab.pos.x, tab.pos.y, |x, y, _| {
        let fill_cov = coverage(tr, trad, x, y) * tab.alpha;
        let rim_cov = (coverage(rim, rim_rad, x, y) * tab.alpha - fill_cov).max(0.0);
        let fa = fill_cov * fill_max;
        let ra = rim_cov * rim_max;
        let a = (fa + ra).clamp(hit_floor, 1.0);
        let r = 248.0 * fa + 18.0 * ra;
        let g = 249.0 * fa + 20.0 * ra;
        let b = 252.0 * fa + 26.0 * ra;
        ([r, g, b], a)
    });
    unsafe {
        if !IsWindowVisible(tab_hwnd).as_bool() {
            let _ = SetWindowPos(
                tab_hwnd,
                Some(HWND_TOP),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

pub(super) fn sync_ui(hwnd: HWND, dirty: SyncDirty) {
    if crate::window::boss_hidden() {
        if let Some((pop, tip, tab)) = with(|s| (s.pop_hwnd, s.tip_hwnd, s.tab_hwnd)) {
            for w in [hwnd, pop, tip, tab] {
                show(w, false);
            }
        }
        return;
    }
    let Some(plan) = with(|st| {
        let plan = plan_sync(st);
        super::actions::sync_timers(hwnd, st);
        plan
    }).flatten() else {
        return;
    };
    if plan.theme_changed {
        theme::refresh_floating_backdrop(hwnd);
        theme::refresh_floating_backdrop(plan.pop_hwnd);
        theme::refresh_floating_backdrop(plan.tip_hwnd);
    }
    if plan.start_anim {
        unsafe {
            SetTimer(Some(hwnd), TIMER_ANIMATE, 15, None);
        }
    }
    let bar_paint = dirty.bar || plan.theme_changed;
    let pop_paint = dirty.pop || plan.theme_changed;
    let tip_paint = dirty.tip || plan.theme_changed || plan.tip_changed;
    match plan.bar {
        Some(r) => place_and_paint(hwnd, r, bar_paint),
        None => show(hwnd, false),
    }
    match plan.pop {
        Some(r) => place_and_paint(plan.pop_hwnd, r, pop_paint),
        None => show(plan.pop_hwnd, false),
    }
    match plan.tip {
        Some(r) => place_and_paint(plan.tip_hwnd, r, tip_paint),
        None => show(plan.tip_hwnd, false),
    }
    match plan.tab {
        Some(ref tab) => draw_tab_window(plan.tab_hwnd, tab),
        None => show(plan.tab_hwnd, false),
    }
}

pub(super) fn paint_bar_window(hwnd: HWND) {
    let look = look_bar();
    with(|st| {
        let px = gdi::scale(st.owner);
        let k = (px(96) as f32 / 96.0).max(1.0);
        let pf = |v: f32| v * k;
        let pal = pal_full_bar();
        let (tint, tint_a) = if st.bar_glass && theme::transparency_enabled() {
            (pal.glass_tint, pal.glass_bar_a)
        } else {
            (pal.bar_bg, 1.0)
        };
        let c = Canvas::begin_glass(hwnd, rgb(tint), tint_a);
        let m = measure(st, &px, &IN_BAR, &look, None);
        let h = px(BAR_H);
        let lay = layout(&px, &IN_BAR, h, px(6), m.badge_w, m.end_w, m.note_w, &look);
        let f = MeasureDc::ensure(st, &px, IN_BAR.font).bar;
        let paint = Paint {
            px: &px,
            pf: &pf,
            font: f,
            hover: st.hover.map(|h| h.0),
            pressed: st.pressed,
            stats: st.stats,
            menu: st.menu,
            audio_menu: st.audio_menu,
            monitor_menu: st.monitor_menu,
            more_menu: st.more_menu,
            live: st.t > 0.9,
            pal,
        };
        paint_parts(&c, &lay, 0, h, &IN_BAR, &look, &paint);
        st.parts = lay.parts;
    });
}

pub(super) fn paint_pop_window(hwnd: HWND) {
    let need_full = with(|st| {
        st.monitor_menu || st.more_menu || st.stats || !st.mon_closing.is_empty() || window::no_display()
    })
    .unwrap_or(true);
    let look = if need_full { look() } else { look_bar() };
    with(|st| {
        prune_mon_closing(st, &look);
        let px = gdi::scale(st.owner);
        let pal = pal_popup(look.full);
        let (tint, tint_a) = if st.pop_glass && theme::transparency_enabled() {
            (pal.glass_tint, pal.glass_pop_a)
        } else {
            (pal.pop_bg, 1.0)
        };
        let c = Canvas::begin_glass(hwnd, rgb(tint), tint_a);
        let fonts = MeasureDc::ensure(st, &px, IN_BAR.font).fonts();
        st.chips.clear();
        st.sliders.clear();
        st.mon_hits.clear();
        let at = POINT { x: 0, y: 0 };
        if st.menu {
            let m = cached_menu(st, &px, &look, false);
            let (chips, sliders) = paint_menu(&c, &m, at, &px, fonts.regular, st, pal);
            st.chips = chips;
            st.sliders = sliders;
        } else if st.audio_menu {
            let m = cached_menu(st, &px, &look, true);
            let (chips, sliders) = paint_menu(&c, &m, at, &px, fonts.regular, st, pal);
            st.chips = chips;
            st.sliders = sliders;
        } else if st.monitor_menu {
            let m = cached_mon(st, &px, &look, pal, MonPopupKind::Monitor);
            let mut hits = Vec::new();
            paint_mon_layout_with_fonts(&c, &m, at, &px, fonts, st, pal, &mut hits);
            st.mon_hits = hits;
        } else if st.more_menu {
            let m = cached_mon(st, &px, &look, pal, MonPopupKind::More);
            let mut hits = Vec::new();
            paint_mon_layout_with_fonts(&c, &m, at, &px, fonts, st, pal, &mut hits);
            st.mon_hits = hits;
        } else if st.stats && !look.rows.is_empty() {
            let m = measure(st, &px, &IN_CAPTION, &look, None);
            let r = c.size;
            paint_panel(&c, &r, &px, fonts.regular, &look, m.value_w, pal);
        } else if look.no_display {
            let m = cached_mon(st, &px, &look, pal, MonPopupKind::NoDisplay);
            let mut hits = Vec::new();
            paint_mon_layout_with_fonts(&c, &m, at, &px, fonts, st, pal, &mut hits);
            st.mon_hits = hits;
        }
    });
}

pub(super) fn paint_tip_window(hwnd: HWND) {
    with(|st| {
        let px = gdi::scale(st.owner);
        let pal = pal_popup(st.full);
        let (tint, tint_a) = if st.tip_glass && theme::transparency_enabled() {
            (pal.glass_tint, pal.glass_bar_a)
        } else {
            (pal.pop_bg, 1.0)
        };
        let c = Canvas::begin_glass(hwnd, rgb(tint), tint_a);
        let f = MeasureDc::ensure(st, &px, IN_BAR.font).regular;
        let r = c.size;
        paint_tip(&c, &r, &px, f, &st.tip_text, pal);
    });
}

pub(super) fn mix(a: u32, b: u32, t: f32) -> u32 {
    let ch = |s: u32| {
        let (x, y) = ((a >> s & 0xff) as f32, (b >> s & 0xff) as f32);
        ((x + (y - x) * t).round() as u32) << s
    };
    ch(16) | ch(8) | ch(0)
}

/// The session window's client area: its top left on the screen, and width.
pub(super) fn owner_top(owner: HWND) -> (POINT, i32) {
    let mut p = POINT::default();
    let mut c = RECT::default();
    unsafe {
        let _ = ClientToScreen(owner, &mut p);
        let _ = GetClientRect(owner, &mut c);
    }
    (p, c.right)
}

/// Icons on a 16 × 16 grid, centred in `r`.
fn icon(c: &Canvas, part: Part, r: &RECT, pf: &dyn Fn(f32) -> f32, color: COLORREF, look: &Look, pal: &Pal) {
    let s = pf(16.0) / 16.0;
    let (ox, oy) = ((r.left + r.right) as f32 / 2.0 - 8.0 * s, (r.top + r.bottom) as f32 / 2.0 - 8.0 * s);
    let p = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let w = pf(1.5);
    let line = |pts: &[(f32, f32)]| c.lines(&pts.iter().map(|&(x, y)| p(x, y)).collect::<Vec<_>>(), w, color);
    let frame = |l: f32, t: f32, rr: f32, b: f32| line(&[(l, t), (rr, t), (rr, b), (l, b), (l, t)]);
    match part {
        Part::Monitor => {
            frame(1.8, 2.8, 14.2, 10.8);
            line(&[(8.0, 10.8), (8.0, 13.5)]);
            line(&[(5.5, 13.5), (10.5, 13.5)]);
        }
        Part::Quality => {
            // Three sliders.
            for (y, k) in [(4.0, 10.5), (8.0, 5.0), (12.0, 9.0)] {
                line(&[(1.5, y), (k - 1.8, y)]);
                line(&[(k + 1.8, y), (14.5, y)]);
                frame(k - 1.8, y - 1.8, k + 1.8, y + 1.8);
            }
        }
        Part::Audio => {
            line(&[(2.2, 6.2), (4.6, 6.2), (8.0, 3.2), (8.0, 12.8), (4.6, 9.8), (2.2, 9.8), (2.2, 6.2)]);
            if look.audio_enabled {
                line(&[(10.2, 5.8), (11.2, 8.0), (10.2, 10.2)]);
                line(&[(12.2, 3.8), (13.8, 8.0), (12.2, 12.2)]);
            } else {
                line(&[(10.2, 6.0), (13.8, 10.0)]);
                line(&[(13.8, 6.0), (10.2, 10.0)]);
            }
            if look.audio_mute_host {
                let (dx, dy) = p(13.8, 2.2);
                let dr = pf(2.4).round().max(2.0) as i32;
                let rim = (!c.is_glass()).then_some((rgb(pal.bar_bg), 1));
                c.circle(dx.round() as i32, dy.round() as i32, dr, Some(rgb(pal.amber)), rim);
            }
        }
        Part::More => {
            let dr = pf(1.0).round().max(1.0) as i32;
            for x in [3.0, 8.0, 13.0] {
                let (dx, dy) = p(x, 8.0);
                c.circle(dx.round() as i32, dy.round() as i32, dr, Some(color), None);
            }
        }
        Part::Full if look.full => {
            line(&[(6.0, 2.5), (6.0, 6.0), (2.5, 6.0)]);
            line(&[(10.0, 2.5), (10.0, 6.0), (13.5, 6.0)]);
            line(&[(13.5, 10.0), (10.0, 10.0), (10.0, 13.5)]);
            line(&[(2.5, 10.0), (6.0, 10.0), (6.0, 13.5)]);
        }
        Part::Full => {
            line(&[(2.5, 6.0), (2.5, 2.5), (6.0, 2.5)]);
            line(&[(10.0, 2.5), (13.5, 2.5), (13.5, 6.0)]);
            line(&[(13.5, 10.0), (13.5, 13.5), (10.0, 13.5)]);
            line(&[(6.0, 13.5), (2.5, 13.5), (2.5, 10.0)]);
        }
        _ => {}
    }
}
