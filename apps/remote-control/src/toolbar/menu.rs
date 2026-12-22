//! Quality and Audio popup menus (chip rows and volume sliders).

use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::HFONT,
};

use super::*;
use crate::{
    audio,
    gdi::{Canvas, rect, rgb},
    i18n::{is_en, tr},
    quality, theme,
    view_scale::{self, ViewMode},
};

pub(super) struct Slider {
    pub(super) id: SliderId,
    pub(super) hit: RECT,
    pub(super) track: RECT,
    pub(super) value: RECT,
}

/// The 画面 or 声音 menu, laid out from (0, 0).
pub(super) struct Menu {
    pub(super) size: (i32, i32),
    pub(super) labels: Vec<(&'static str, RECT)>,
    pub(super) sliders: Vec<Slider>,
    pub(super) chips: Vec<(Chip, String, RECT)>,
    pub(super) line: i32,
    pub(super) footer: (String, RECT),
}

fn mbps_text(kbps: u32) -> String {
    let m = kbps as f64 / 1000.0;
    if m < 10.0 { format!("{m:.1}") } else { format!("{m:.0}") }
}

/// The menu's last line: what the host streams now.
fn menu_footer() -> String {
    match quality::streaming() {
        None => tr("等对方发来画面…", "Waiting for remote display…").into(),
        Some(((w, h), s)) => {
            if is_en() {
                format!(
                    "Now {w}×{h} · {} fps · max {} Mbps{}",
                    s.fps,
                    mbps_text(s.max_kbps),
                    if s.yuv444 { " · Sharp text" } else { "" }
                )
            } else {
                format!(
                    "现在 {w}×{h} · {} 帧/秒 · 最高 {} Mbps{}",
                    s.fps,
                    mbps_text(s.max_kbps),
                    if s.yuv444 { " · 文字清晰" } else { "" }
                )
            }
        }
    }
}

#[allow(dead_code)]
pub(super) fn menu_layout(px: &dyn Fn(i32) -> i32) -> Menu {
    let mut c = Canvas::offscreen(1, 1, rgb(PAL_DARK.pop_bg));
    let f = c.font(px(13), false);
    menu_layout_with_dc(&c, f, px, true)
}

pub(super) fn menu_layout_with_dc(c: &Canvas, f: HFONT, px: &dyn Fn(i32) -> i32, local_view: bool) -> Menu {
    let auto = tr("自动", "Auto");
    let mut rows: Vec<(&'static str, Vec<(Chip, String)>)> = vec![
        (
            tr("分辨率", "Resolution"),
            quality::RESOLUTIONS.iter().map(|&r| (Chip::Res(r), r.label().to_string())).collect(),
        ),
        (
            tr("帧率", "Frame rate"),
            quality::FRAME_RATES
                .iter()
                .map(|&v| (Chip::Fps(v), if v == 0 { auto.into() } else { v.to_string() }))
                .collect(),
        ),
        (
            tr("码率", "Bitrate"),
            quality::BITRATES
                .iter()
                .map(|&v| (Chip::Mbps(v), if v == 0 { auto.into() } else { format!("{v}M") }))
                .collect(),
        ),
    ];
    if local_view {
        rows.insert(
            0,
            (
                tr("本地缩放", "Local scaling"),
                vec![
                    (Chip::View(ViewMode::Fit), tr("适应屏幕", "Fit").into()),
                    (Chip::View(ViewMode::Native), tr("1:1 原始像素", "1:1 pixels").into()),
                    (Chip::View(ViewMode::Integer), tr("整数缩放", "Integer scaling").into()),
                ],
            ),
        );
    }
    // Only when both computers can (YUV 4:4:4: HEVC on the graphics cards of both).
    if matches!(quality::streaming(), Some((_, s)) if s.can444) {
        rows.push((
            tr("文字", "Text"),
            vec![
                (Chip::Sharp(false), tr("标准", "Standard").into()),
                (Chip::Sharp(true), tr("清晰", "Sharp").into()),
            ],
        ));
    }
    // Only with a self-hosted relay to go through.
    if quality::line_offered() {
        rows.push((
            tr("线路", "Route"),
            vec![(Chip::RelayOnly(false), auto.into()), (Chip::RelayOnly(true), tr("只走中转", "Relay only").into())],
        ));
    }
    build_menu(c, f, px, Vec::new(), Vec::new(), rows, menu_footer())
}

fn audio_menu_footer() -> String {
    let c = audio::config::choice();
    let host_muted = audio::config::host_muted();
    if !c.enabled {
        return if host_muted {
            tr("未传回本机 · 对方已静音", "Remote audio off · Host muted").into()
        } else {
            tr("未传回本机", "Remote audio off").into()
        };
    }
    let ch = if c.channels == 1 { tr("单声道", "Mono") } else { tr("立体声", "Stereo") };
    let rate_hz = audio::config::active_rate_hz();
    let rate_str = if rate_hz.is_multiple_of(1000) {
        format!("{} kHz", rate_hz / 1000)
    } else {
        format!("{:.1} kHz", rate_hz as f32 / 1000.0)
    };
    let q = if c.lossless { tr("无损 PCM", "Lossless PCM") } else { "Opus" };
    let mute = if host_muted { tr(" · 对方已静音", " · Host muted") } else { "" };
    format!("{q} · {ch} · {rate_str}{mute}")
}

#[allow(dead_code)]
pub(super) fn audio_menu_layout(px: &dyn Fn(i32) -> i32) -> Menu {
    let mut c = Canvas::offscreen(1, 1, rgb(PAL_DARK.pop_bg));
    let f = c.font(px(13), false);
    audio_menu_layout_with_dc(&c, f, px)
}

pub(super) fn audio_menu_layout_with_dc(c: &Canvas, f: HFONT, px: &dyn Fn(i32) -> i32) -> Menu {
    let top_rows = vec![(
        tr("传回本机", "Remote audio"),
        vec![
            (Chip::AudioEnabled(true), tr("开启", "On").into()),
            (Chip::AudioEnabled(false), tr("静音", "Muted").into()),
        ],
    )];
    let sliders = vec![
        (SliderId::Viewer, tr("传回音量", "Volume")),
        (SliderId::Host, tr("对方扬声器", "Host speakers")),
    ];
    let rows = vec![
        (
            tr("音质", "Quality"),
            vec![
                (Chip::AudioLossless(false), tr("标准", "Standard").into()),
                (Chip::AudioLossless(true), tr("无损", "Lossless").into()),
            ],
        ),
        (
            tr("声道", "Channels"),
            vec![
                (Chip::AudioCh(2), tr("立体声", "Stereo").into()),
                (Chip::AudioCh(1), tr("单声道", "Mono").into()),
            ],
        ),
    ];
    build_menu(c, f, px, top_rows, sliders, rows, audio_menu_footer())
}

fn build_menu(
    c: &Canvas,
    f: HFONT,
    px: &dyn Fn(i32) -> i32,
    top_rows: Vec<(&'static str, Vec<(Chip, String)>)>,
    slider_specs: Vec<(SliderId, &'static str)>,
    rows: Vec<(&'static str, Vec<(Chip, String)>)>,
    footer_text: String,
) -> Menu {
    let pad = px(16);
    let max_label_w = top_rows
        .iter()
        .map(|(l, _)| *l)
        .chain(rows.iter().map(|(l, _)| *l))
        .chain(slider_specs.iter().map(|(_, l)| *l))
        .map(|l| c.text_width(l, f))
        .max()
        .unwrap_or(0);
    let label_w = px(MENU_LABEL_W).max(max_label_w + px(14));
    let x0 = pad + label_w;
    let (mut labels, mut chips) = (Vec::new(), Vec::new());
    let mut y = px(10);
    let mut right = 0;
    for (label, row) in top_rows {
        labels.push((label, rect(pad, y, x0, y + px(MENU_ROW))));
        let mut x = x0;
        let top = y + (px(MENU_ROW) - px(CHIP_H)) / 2;
        for (chip, text) in row {
            let w = c.text_width(&text, f) + px(22);
            chips.push((chip, text, rect(x, top, x + w, top + px(CHIP_H))));
            x += w + px(6);
        }
        right = right.max(x - px(6));
        y += px(MENU_ROW);
    }
    let mut slider_ys = Vec::with_capacity(slider_specs.len());
    for (id, label) in slider_specs {
        let sy = y;
        labels.push((label, rect(pad, sy, x0, sy + px(MENU_ROW))));
        slider_ys.push((id, sy));
        y += px(MENU_ROW);
    }
    for (label, row) in rows {
        labels.push((label, rect(pad, y, x0, y + px(MENU_ROW))));
        let mut x = x0;
        let top = y + (px(MENU_ROW) - px(CHIP_H)) / 2;
        for (chip, text) in row {
            let w = c.text_width(&text, f) + px(22);
            chips.push((chip, text, rect(x, top, x + w, top + px(CHIP_H))));
            x += w + px(6);
        }
        right = right.max(x - px(6));
        y += px(MENU_ROW);
    }
    y += px(6);
    let line = y;
    y += px(8);
    let fw = c.text_width(&footer_text, f);
    let footer = (footer_text, rect(pad, y, pad + fw + 2, y + px(ROW_H)));
    y += px(ROW_H) + px(10);
    let val_w = c.text_width("100%", f) + px(4);
    let min_slider_right = if !slider_ys.is_empty() { x0 + px(130) + px(10) + val_w } else { 0 };
    let content_right = right.max(pad + fw + 2).max(min_slider_right);
    let sliders = slider_ys
        .into_iter()
        .map(|(id, sy)| {
            let cy = sy + px(MENU_ROW) / 2;
            let track_l = x0 + px(6);
            let track_r = (content_right - val_w - px(10)).max(track_l + px(40));
            let half_h = px(2).max(1);
            Slider {
                id,
                hit: rect(track_l - px(6), sy + px(3), track_r + px(6), sy + px(MENU_ROW) - px(3)),
                track: rect(track_l, cy - half_h, track_r, cy + half_h),
                value: rect(content_right - val_w, sy, content_right + 2, sy + px(MENU_ROW)),
            }
        })
        .collect();
    let w = content_right + pad;
    Menu { size: (w, y), labels, sliders, chips, line, footer }
}

/// Paints the menu at `at` (its top left in `c`); returns its chips and sliders there.
pub(super) fn paint_menu(
    c: &Canvas,
    m: &Menu,
    at: POINT,
    px: &dyn Fn(i32) -> i32,
    f: HFONT,
    st: &State,
    pal: &Pal,
) -> (Vec<(Chip, RECT)>, Vec<(SliderId, SliderRects)>) {
    let (dx, dy) = (at.x, at.y);
    let glass = c.is_glass();
    if !glass {
        let r = rect(dx, dy, dx + m.size.0, dy + m.size.1);
        c.round(&r, px(12), Some(rgb(pal.pop_bg)), None);
    }
    for (label, lr) in &m.labels {
        c.text(&moved(lr, dx, dy), label, f, rgb(pal.text2), false);
    }
    let mut slider_hits = Vec::with_capacity(m.sliders.len());
    for s in &m.sliders {
        let vol = match s.id {
            SliderId::Viewer => audio::config::display_volume(),
            SliderId::Host => audio::config::display_host_volume(),
        };
        let hit = moved(&s.hit, dx, dy);
        let tr = moved(&s.track, dx, dy);
        let vr = moved(&s.value, dx, dy);
        let cy = (tr.top + tr.bottom) / 2;
        let fill_x = tr.left + ((tr.right - tr.left) * vol as i32 + 50) / 100;
        if glass {
            c.round_alpha(&tr, px(2), Some((rgb(pal.glass_slider_track.0), pal.glass_slider_track.1)), None);
        } else {
            c.round(&tr, px(2), Some(rgb(pal.slider_track)), None);
        }
        if fill_x > tr.left {
            c.round_alpha(&rect(tr.left, tr.top, fill_x, tr.bottom), px(2), Some((rgb(pal.slider_fill), 0.92)), None);
        }
        let dragging = st.slider_drag == Some(s.id);
        let hovering = st.slider_hover == Some(s.id);
        let active = dragging || hovering;
        let knob_r = if active { px(7) } else { px(6) };
        let host_muted = s.id == SliderId::Host && vol == 0;
        let knob_fill = if dragging {
            rgb(pal.slider_knob_drag)
        } else if host_muted {
            rgb(pal.amber)
        } else if vol > 0 || active {
            rgb(pal.slider_knob)
        } else {
            rgb(pal.text2)
        };
        let knob_rim = if glass && !theme::light() {
            None
        } else if glass {
            Some((rgb(0x000000), 0.16, 1))
        } else {
            Some((rgb(pal.sep), 1.0, 1))
        };
        c.circle_alpha(fill_x, cy, knob_r, Some((knob_fill, 1.0)), knob_rim);
        let val_col = if host_muted {
            rgb(pal.amber_fg)
        } else if vol > 0 {
            rgb(pal.text)
        } else {
            rgb(pal.text2)
        };
        c.text(&vr, &format!("{vol}%"), f, val_col, false);
        slider_hits.push((s.id, SliderRects { hit, track: tr }));
    }
    let q_choice = quality::choice();
    let a_choice = audio::config::choice();
    let view = view_scale::menu_state(st.owner);
    let mut hits = Vec::new();
    for (chip, text, cr) in &m.chips {
        let cr = moved(cr, dx, dy);
        let enabled = chip.enabled(view);
        let on = enabled && chip.on(&q_choice, &a_choice, view.0);
        let hot = enabled && st.chip_hover == Some(*chip);
        let down = hot && st.chip_pressed == Some(*chip);
        let chip_r = (cr.bottom - cr.top) / 2;
        if glass {
            if on {
                let fill = match (hot, down) {
                    (_, true) => pal.chip_on_down,
                    (true, false) => pal.chip_on_hover,
                    _ => pal.chip_on,
                };
                c.round_alpha(&cr, chip_r, Some((rgb(fill), 0.94)), None);
            } else {
                let (col, a) = if hot { pal.glass_chip_hover } else { pal.glass_chip_bg };
                c.round_alpha(&cr, chip_r, Some((rgb(col), a)), None);
            }
        } else {
            let fill = match (on, hot, down) {
                (true, _, true) => pal.chip_on_down,
                (true, true, _) => pal.chip_on_hover,
                (true, false, _) => pal.chip_on,
                (false, true, false) => pal.chip_hover,
                _ => pal.chip_bg,
            };
            c.round(&cr, chip_r, Some(rgb(fill)), if on { None } else { Some((rgb(pal.chip_edge), 1)) });
        }
        let fg = if !enabled { pal.text3 } else if on { pal.chip_on_fg } else { pal.text };
        c.text(&cr, text, f, rgb(fg), true);
        if enabled {
            hits.push((*chip, cr));
        }
    }
    if glass {
        c.fill_alpha(
            &rect(dx + px(16), dy + m.line, dx + m.size.0 - px(16), dy + m.line + 1),
            rgb(pal.glass_sep.0),
            pal.glass_sep.1,
        );
    } else {
        c.fill(&rect(dx + px(16), dy + m.line, dx + m.size.0 - px(16), dy + m.line + 1), rgb(pal.sep));
    }
    c.text(&moved(&m.footer.1, dx, dy), &m.footer.0, f, rgb(pal.text3), false);
    (hits, slider_hits)
}
