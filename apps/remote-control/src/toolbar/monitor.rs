//! Display, virtual-display, More (`···`), and No-Display popup layouts and painting.

use windows::Win32::{
    Foundation::{POINT, RECT},
    Graphics::Gdi::HFONT,
};

use super::{mac_host, *};
use crate::{
    gdi::{Canvas, rect, rgb},
    i18n::{is_en, tr},
    proto::{
        MonitorDesc, VDISP_KIND_AUTO, VDISP_KIND_PERSISTENT, VDRIVER_FAILED, VDRIVER_INSTALLED,
        VDRIVER_INSTALLING, VDRIVER_NOT_INSTALLED, WindowDesc,
    },
    quality, theme,
    vdisplay::{
        MAX_HZ, MAX_LONG_SIDE, MAX_SHORT_SIDE, MAX_VIRTUAL_DISPLAYS, MIN_HZ, MIN_LONG_SIDE,
        MIN_SHORT_SIDE,
    },
    window,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum MonFont {
    Regular,
    Bold,
    Small,
    Tiny,
}

#[derive(Clone, Copy)]
pub(super) struct PopupFonts {
    pub(super) regular: HFONT,
    pub(super) bold: HFONT,
    pub(super) small: HFONT,
    pub(super) tiny: HFONT,
}

impl PopupFonts {
    pub(super) fn from_canvas(c: &mut Canvas, px: &dyn Fn(i32) -> i32) -> Self {
        Self {
            regular: c.font(px(13), false),
            bold: c.font_weight(px(14), 600),
            small: c.font(px(12), false),
            tiny: c.font(px(11), false),
        }
    }

    fn pick(self, mf: MonFont) -> HFONT {
        match mf {
            MonFont::Regular => self.regular,
            MonFont::Bold => self.bold,
            MonFont::Small => self.small,
            MonFont::Tiny => self.tiny,
        }
    }
}

/// A red error banner with a dismiss `×` button at the top of a popup menu.
pub(super) fn error_banner(
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: &mut i32,
    err: &str,
) {
    let bh = px(26);
    let dismiss_w = px(22);
    elems.push(MonElem::Fill {
        r: rect(pad + px(4), *y, w - pad - px(4), *y + bh),
        radius: px(8),
        fill: Some(pal.red_tint),
        outline: Some((pal.red, 1)),
    });
    elems.push(MonElem::Text {
        r: rect(pad + px(12), *y, w - pad - dismiss_w - px(6), *y + bh),
        text: err.into(),
        color: pal.red_fg,
        center: false,
        font: MonFont::Small,
    });
    elems.push(MonElem::Button {
        r: rect(w - pad - dismiss_w - px(4), *y + px(2), w - pad - px(6), *y + bh - px(2)),
        radius: px(6),
        text: "×".into(),
        action: MonAction::DismissErr,
        style: BtnStyle::Danger,
        active: false,
        disabled: false,
        font: MonFont::Small,
    });
    *y += bh + px(6);
}

/// `‹  title` back header at the top of a popup sub-view, followed by a separator line.
#[allow(clippy::too_many_arguments)]
pub(super) fn sub_header(
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: &mut i32,
    title: &str,
    back: MonAction,
) {
    let mh_h = px(26);
    let back_w = px(24);
    elems.push(MonElem::Button {
        r: rect(pad + px(4), *y + px(2), pad + px(4) + back_w, *y + mh_h - px(2)),
        radius: px(6),
        text: String::new(),
        action: back,
        style: BtnStyle::Row,
        active: false,
        disabled: false,
        font: MonFont::Bold,
    });
    elems.push(MonElem::Text {
        r: rect(pad + px(4), *y + px(1), pad + px(4) + back_w, *y + mh_h - px(3)),
        text: "‹".into(),
        color: pal.text,
        center: true,
        font: MonFont::Bold,
    });
    elems.push(MonElem::Text {
        r: rect(pad + px(4) + back_w + px(4), *y, w - pad - px(8), *y + mh_h),
        text: title.into(),
        color: pal.text,
        center: false,
        font: MonFont::Bold,
    });
    *y += mh_h + px(4);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y: *y });
    *y += px(8);
}

/// A small grey section heading inside a sub-view.
pub(super) fn section_heading(
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: &mut i32,
    title: &str,
) {
    elems.push(MonElem::Text {
        r: rect(pad + px(10), *y, w - pad - px(10), *y + px(16)),
        text: title.into(),
        color: pal.text3,
        center: false,
        font: MonFont::Tiny,
    });
    *y += px(20);
}

/// `label ……… [keys]`, with the keycap pill aligned to the right.
#[allow(clippy::too_many_arguments)]
pub(super) fn key_row(
    c: &Canvas,
    f_xs: HFONT,
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: i32,
    rh: i32,
    label: &str,
    keys: &str,
) {
    let pill_h = px(20);
    let kw = c.text_width(keys, f_xs) + px(12);
    let kl = w - pad - px(8) - kw;
    let kt = y + (rh - pill_h) / 2;
    elems.push(MonElem::Text {
        r: rect(pad + px(10), y, kl - px(8), y + rh),
        text: label.into(),
        color: pal.text,
        center: false,
        font: MonFont::Small,
    });
    elems.push(MonElem::Fill {
        r: rect(kl, kt, kl + kw, kt + pill_h),
        radius: px(6),
        fill: Some(pal.hover),
        outline: None,
    });
    elems.push(MonElem::Text {
        r: rect(kl, kt, kl + kw, kt + pill_h),
        text: keys.into(),
        color: pal.text2,
        center: true,
        font: MonFont::Tiny,
    });
}

/// An on/off toggle switch aligned to `right` within a row of height `rh`.
pub(super) fn switch(
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    right: i32,
    y: i32,
    rh: i32,
    on: bool,
) {
    let sw_w = px(28);
    let sw_h = px(16);
    let knob_d = px(12);
    let sw_l = right - sw_w;
    let sw_t = y + (rh - sw_h) / 2;
    elems.push(MonElem::Fill {
        r: rect(sw_l, sw_t, right, sw_t + sw_h),
        radius: sw_h / 2,
        fill: Some(if on { pal.green } else { pal.slider_track }),
        outline: None,
    });
    let knob_x = if on { right - px(2) - knob_d } else { sw_l + px(2) };
    elems.push(MonElem::Fill {
        r: rect(knob_x, sw_t + px(2), knob_x + knob_d, sw_t + px(2) + knob_d),
        radius: knob_d / 2,
        fill: Some(pal.slider_knob),
        outline: None,
    });
}

/// Shared "Other displays' open windows (click to pull here)" section.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_other_windows(
    c: &Canvas,
    fonts: PopupFonts,
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: &mut i32,
    look: &Look,
    names: &[String],
    is_detached: bool,
) {
    let other_wins: Vec<&WindowDesc> = if !is_detached && look.input && look.monitor_list.len() > 1 {
        look.windows
            .iter()
            .filter(|win| {
                let m = win.monitor as usize;
                m != look.monitor_idx && m < look.monitor_list.len() && !win.title.is_empty()
            })
            .take(6)
            .collect()
    } else {
        Vec::new()
    };
    if other_wins.is_empty() {
        return;
    }
    *y += px(4);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y: *y });
    *y += px(5);
    let wh_h = px(24);
    elems.push(MonElem::Text {
        r: rect(pad + px(8), *y, w - pad - px(8), *y + wh_h),
        text: tr("其他屏的窗口（点选拉到此屏）", "Other displays (click to pull here)").into(),
        color: pal.text3,
        center: false,
        font: MonFont::Small,
    });
    *y += wh_h;

    let icon_cx = pad + px(16);
    let text_l = pad + px(33);
    for win in other_wins {
        let rh = px(32);
        elems.push(MonElem::Button {
            r: rect(pad, *y, w - pad, *y + rh),
            radius: px(8),
            text: String::new(),
            action: MonAction::PullWindow(win.hwnd),
            style: BtnStyle::Row,
            active: false,
            disabled: false,
            font: MonFont::Regular,
        });
        elems.push(MonElem::ActionIcon {
            cx: icon_cx,
            cy: *y + rh / 2,
            kind: ActionIconKind::PullWindow,
            color: pal.link,
        });
        let src_name = names.get(win.monitor as usize).map(String::as_str).unwrap_or("");
        let pill_w = if src_name.is_empty() { 0 } else { c.text_width(src_name, fonts.tiny) + px(14) };
        let text_r = if pill_w > 0 {
            let th = px(18);
            let pl = w - pad - px(8) - pill_w;
            let pt = *y + (rh - th) / 2;
            elems.push(MonElem::Fill {
                r: rect(pl, pt, pl + pill_w, pt + th),
                radius: th / 2,
                fill: Some(pal.tag_host_bg),
                outline: None,
            });
            elems.push(MonElem::Text {
                r: rect(pl, pt, pl + pill_w, pt + th),
                text: src_name.into(),
                color: pal.text2,
                center: true,
                font: MonFont::Tiny,
            });
            pl - px(10)
        } else {
            w - pad - px(8)
        };
        let app = if win.app_name.is_empty() { win.title.as_str() } else { win.app_name.as_str() };
        let app_w = c.text_width(app, fonts.regular);
        let show_sub = !win.title.is_empty() && win.title != app;
        let app_r = if show_sub { (text_l + app_w + 2).min(text_r) } else { text_r };
        elems.push(MonElem::Text {
            r: rect(text_l, *y, app_r, *y + rh),
            text: app.into(),
            color: pal.text,
            center: false,
            font: MonFont::Regular,
        });
        if show_sub && app_r + px(24) < text_r {
            elems.push(MonElem::Text {
                r: rect(app_r + px(6), *y, text_r, *y + rh),
                text: win.title.clone(),
                color: pal.text2,
                center: false,
                font: MonFont::Small,
            });
        }
        *y += rh;
    }
}

/// Shared privacy screen & auto-lock card at the top of the `···` menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_privacy_card(
    c: &Canvas,
    fonts: PopupFonts,
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: &mut i32,
    look: &Look,
    sub_on: &str,
    sub_off: &str,
    auto_label: &str,
    lock_off_label: &str,
) {
    let pv_top_h = px(44);
    let sw_row_h = px(30);
    let pv_h = pv_top_h + if look.privacy_allowed { sw_row_h * 2 } else { 0 };
    let btn_txt = match look.privacy_pending {
        Some(true) => tr("正在开启…", "Turning on…"),
        Some(false) => tr("正在关闭…", "Turning off…"),
        None if look.privacy_screen => tr("关闭", "Turn off"),
        None => tr("开启", "Turn on"),
    };
    let btn_w = c.text_width(btn_txt, fonts.tiny) + px(22);
    let btn_h = px(24);
    let btn_l = w - pad - px(8) - btn_w;
    let btn_t = *y + (pv_top_h - btn_h) / 2;
    elems.push(MonElem::Fill {
        r: rect(pad + px(4), *y, w - pad - px(4), *y + pv_h),
        radius: px(8),
        fill: Some(if look.privacy_screen { pal.green_tint } else { pal.hover }),
        outline: look.privacy_screen.then_some((pal.green, 1)),
    });
    elems.push(MonElem::Text {
        r: rect(pad + px(12), *y + px(5), btn_l - px(8), *y + px(23)),
        text: if look.privacy_screen { tr("隐私屏已开启", "Privacy screen on") } else { tr("隐私屏", "Privacy screen") }.into(),
        color: if look.privacy_screen { pal.green_fg } else if look.privacy_allowed { pal.text } else { pal.text2 },
        center: false,
        font: MonFont::Bold,
    });
    let pv_sub = if !look.privacy_allowed {
        tr("仅免确认设备（我的设备）可用", "Only auto-accept devices (My devices)")
    } else if look.privacy_screen {
        sub_on
    } else {
        sub_off
    };
    elems.push(MonElem::Text {
        r: rect(pad + px(12), *y + px(23), btn_l - px(8), *y + px(39)),
        text: pv_sub.into(),
        color: if look.privacy_screen { pal.green_fg } else { pal.text3 },
        center: false,
        font: MonFont::Tiny,
    });
    elems.push(MonElem::Button {
        r: rect(btn_l, btn_t, btn_l + btn_w, btn_t + btn_h),
        radius: btn_h / 2,
        text: btn_txt.into(),
        action: MonAction::TogglePrivacy,
        style: if look.privacy_screen { BtnStyle::Danger } else { BtnStyle::Chip },
        active: !look.privacy_screen && look.privacy_allowed && look.privacy_pending.is_none(),
        disabled: !look.privacy_allowed || look.privacy_pending.is_some(),
        font: MonFont::Tiny,
    });
    if look.privacy_allowed {
        let sw_r = w - pad - px(12);
        let sw_l = sw_r - px(28);
        let rows = [
            (MonAction::ToggleAutoPrivacy, auto_label, look.privacy_auto, false),
            (
                MonAction::ToggleLockOnDisconnect,
                if look.privacy_screen {
                    tr("断开后自动锁屏（隐私屏已强制开启）", "Auto-lock on disconnect (forced by privacy)")
                } else {
                    lock_off_label
                },
                look.privacy_screen || look.lock_on_disconnect,
                look.privacy_screen,
            ),
        ];
        let mut ry = *y + pv_top_h;
        for (action, label, on, disabled) in rows {
            elems.push(MonElem::Line { l: pad + px(12), r: w - pad - px(12), y: ry });
            elems.push(MonElem::Button {
                r: rect(pad + px(4), ry, w - pad - px(4), ry + sw_row_h),
                radius: px(6),
                text: String::new(),
                action,
                style: BtnStyle::Row,
                active: false,
                disabled,
                font: MonFont::Tiny,
            });
            elems.push(MonElem::Text {
                r: rect(pad + px(12), ry + px(4), sw_l - px(8), ry + sw_row_h - px(4)),
                text: label.into(),
                color: if disabled { pal.text3 } else { pal.text2 },
                center: false,
                font: MonFont::Small,
            });
            switch(elems, px, pal, sw_r, ry, sw_row_h, on);
            ry += sw_row_h;
        }
    }
    *y += pv_h + px(6);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y: *y });
    *y += px(4);
}

/// Shared action rows in the `···` menu.
#[allow(clippy::too_many_arguments)]
pub(super) fn append_more_rows(
    c: &Canvas,
    fonts: PopupFonts,
    elems: &mut Vec<MonElem>,
    px: &dyn Fn(i32) -> i32,
    pal: &Pal,
    pad: i32,
    w: i32,
    y: &mut i32,
    items: Vec<(ActionIconKind, &str, Option<&str>, MonAction)>,
) {
    let rh = px(34);
    for (icon_kind, title, hint, action) in items {
        elems.push(MonElem::Button {
            r: rect(pad, *y, w - pad, *y + rh),
            radius: px(8),
            text: String::new(),
            action,
            style: BtnStyle::Row,
            active: false,
            disabled: false,
            font: MonFont::Regular,
        });
        elems.push(MonElem::ActionIcon { cx: pad + px(16), cy: *y + rh / 2, kind: icon_kind, color: pal.text2 });
        let right_r = if let Some(h) = hint {
            let hw = c.text_width(h, fonts.tiny);
            elems.push(MonElem::Text {
                r: rect(w - pad - px(10) - hw - 2, *y, w - pad - px(10), *y + rh),
                text: h.into(),
                color: pal.text3,
                center: false,
                font: MonFont::Tiny,
            });
            w - pad - px(10) - hw - px(12)
        } else {
            w - pad - px(10)
        };
        elems.push(MonElem::Text {
            r: rect(pad + px(34), *y, right_r, *y + rh),
            text: title.into(),
            color: pal.text,
            center: false,
            font: MonFont::Regular,
        });
        *y += rh;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BtnStyle {
    Row,
    Chip,
    Ghost,
    SubtleIcon,
    Primary,
    Danger,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ActionIconKind {
    Popout,
    PullWindow,
    Privacy,
    GameMouse,
    SendSas,
    Terminal,
    Guide,
    /// Mac host: Force Quit.
    ForceQuit,
}

pub(super) enum MonElem {
    Fill { r: RECT, radius: i32, fill: Option<u32>, outline: Option<(u32, i32)> },
    Radio { cx: i32, cy: i32, r: i32, active: bool },
    PlusIcon { cx: i32, cy: i32, half: i32, color: u32 },
    ActionIcon { cx: i32, cy: i32, kind: ActionIconKind, color: u32 },
    Line { l: i32, r: i32, y: i32 },
    Text { r: RECT, text: String, color: u32, center: bool, font: MonFont },
    Button {
        r: RECT,
        radius: i32,
        text: String,
        action: MonAction,
        style: BtnStyle,
        active: bool,
        disabled: bool,
        font: MonFont,
    },
    Input { r: RECT, text: String, field: CreateField },
}

pub(super) struct MonLayout {
    pub(super) size: (i32, i32),
    pub(super) radius: i32,
    pub(super) elems: Vec<MonElem>,
}

pub(super) fn sync_mon_pref(st: &mut State) {
    let Some(dev) = quality::current_device_id() else { return };
    if st.mon_synced_dev == dev {
        return;
    }
    st.mon_synced_dev = dev.clone();
    let pref = quality::vdisp_pref(&dev);
    st.mon_preset = if pref.auto_mode { MonPreset::Follow } else { MonPreset::Custom };
    st.mon_w_buf = pref.custom_w.to_string();
    st.mon_h_buf = pref.custom_h.to_string();
    st.mon_hz_buf = pref.custom_hz.to_string();
}

pub(super) fn validate_mon_draft(st: &State) -> Option<String> {
    if st.mon_preset == MonPreset::Follow {
        return None;
    }
    let w = st.mon_w_buf.trim().parse::<u16>().ok();
    let h = st.mon_h_buf.trim().parse::<u16>().ok();
    let hz = st.mon_hz_buf.trim().parse::<u16>().ok();
    let res_ok = matches!((w, h), (Some(w), Some(h)) if {
        let (long, short) = if w >= h { (w, h) } else { (h, w) };
        (MIN_LONG_SIDE..=MAX_LONG_SIDE).contains(&long) && (MIN_SHORT_SIDE..=MAX_SHORT_SIDE).contains(&short)
    });
    if !res_ok {
        return Some(
            tr(
                "分辨率范围：1280×720 到 3840×2160（横竖都可以）",
                "Resolution: 1280×720 to 3840×2160 (landscape or portrait)",
            )
            .into(),
        );
    }
    if !matches!(hz, Some(v) if (MIN_HZ..=MAX_HZ).contains(&v)) {
        return Some(tr("刷新率范围：60 到 240 Hz", "Refresh rate: 60 to 240 Hz").into());
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn append_vd_create_panel(
    c: &Canvas,
    f_sm: HFONT,
    f_xs: HFONT,
    px: &dyn Fn(i32) -> i32,
    st: &State,
    pal: &Pal,
    w: i32,
    pad_x: i32,
    y: &mut i32,
    cancel_action: MonAction,
    elems: &mut Vec<MonElem>,
) {
    let row_l = pad_x + px(6);
    let lb_w = px(50);
    let lb_r = row_l + lb_w;
    let val_l = lb_r + px(6);
    let val_r = w - pad_x - px(6);
    let ch = px(26);
    let chip_r = ch / 2;

    // Row 1: 规格 (自动 + 分辨率·刷新率 | 自定义)
    *y += px(4);
    elems.push(MonElem::Text {
        r: rect(row_l, *y, lb_r, *y + ch),
        text: tr("规格", "Spec").into(),
        color: pal.text2,
        center: false,
        font: MonFont::Small,
    });
    let follow = quality::follow_vdisplay_spec();
    let auto_lbl = tr("自动", "Auto");
    let auto_spec = format!("{}×{} · {}Hz", follow.width, follow.height, follow.hz);
    let auto_lbl_w = c.text_width(auto_lbl, f_sm);
    let auto_spec_w = c.text_width(&auto_spec, f_xs);
    let auto_w = px(11) + auto_lbl_w + px(5) + auto_spec_w + px(11);
    let follow_on = st.mon_preset == MonPreset::Follow;
    elems.push(MonElem::Button {
        r: rect(val_l, *y, val_l + auto_w, *y + ch),
        radius: chip_r,
        text: String::new(),
        action: MonAction::SetPreset(MonPreset::Follow),
        style: BtnStyle::Chip,
        active: follow_on,
        disabled: false,
        font: MonFont::Small,
    });
    elems.push(MonElem::Text {
        r: rect(val_l + px(11), *y, val_l + px(11) + auto_lbl_w + 2, *y + ch),
        text: auto_lbl.into(),
        color: if follow_on { pal.chip_on_fg } else { pal.text },
        center: false,
        font: MonFont::Small,
    });
    elems.push(MonElem::Text {
        r: rect(val_l + px(11) + auto_lbl_w + px(5), *y, val_l + auto_w - px(8), *y + ch),
        text: auto_spec,
        color: if follow_on { pal.chip_on_sub } else { pal.text2 },
        center: false,
        font: MonFont::Tiny,
    });

    let cust_lbl = tr("自定义", "Custom");
    let cust_w = c.text_width(cust_lbl, f_sm) + px(20);
    let cx = val_l + auto_w + px(6);
    elems.push(MonElem::Button {
        r: rect(cx, *y, cx + cust_w, *y + ch),
        radius: chip_r,
        text: cust_lbl.into(),
        action: MonAction::SetPreset(MonPreset::Custom),
        style: BtnStyle::Chip,
        active: !follow_on,
        disabled: false,
        font: MonFont::Small,
    });
    *y += ch + px(4);

    if !follow_on {
        let cur_w = st.mon_w_buf.trim().parse::<u16>().ok();
        let cur_h = st.mon_h_buf.trim().parse::<u16>().ok();
        let cur_hz = st.mon_hz_buf.trim().parse::<u16>().ok();

        // Row 2: 分辨率 presets
        *y += px(4);
        elems.push(MonElem::Text {
            r: rect(row_l, *y, lb_r, *y + ch),
            text: tr("分辨率", "Size").into(),
            color: pal.text2,
            center: false,
            font: MonFont::Small,
        });
        let res_presets: [(u16, u16); 5] = [
            (1280, 720),
            (1920, 1080),
            (2560, 1440),
            (2560, 1600),
            (3840, 2160),
        ];
        let mut rx = val_l;
        for (pw, ph) in res_presets {
            let lbl = format!("{pw}×{ph}");
            let cw = c.text_width(&lbl, f_sm) + px(20);
            if rx > val_l && rx + cw > val_r {
                rx = val_l;
                *y += ch + px(5);
            }
            elems.push(MonElem::Button {
                r: rect(rx, *y, rx + cw, *y + ch),
                radius: chip_r,
                text: lbl,
                action: MonAction::PickRes(pw, ph),
                style: BtnStyle::Chip,
                active: cur_w == Some(pw) && cur_h == Some(ph),
                disabled: false,
                font: MonFont::Small,
            });
            rx += cw + px(5);
        }
        *y += ch + px(5);

        // Row 3: [W] × [H]
        *y += px(4);
        let nw = px(64);
        let xw = px(18);
        elems.push(MonElem::Input {
            r: rect(val_l, *y, val_l + nw, *y + ch),
            text: st.mon_w_buf.clone(),
            field: CreateField::Width,
        });
        elems.push(MonElem::Text {
            r: rect(val_l + nw, *y, val_l + nw + xw, *y + ch),
            text: "×".into(),
            color: pal.text2,
            center: true,
            font: MonFont::Small,
        });
        elems.push(MonElem::Input {
            r: rect(val_l + nw + xw, *y, val_l + nw * 2 + xw, *y + ch),
            text: st.mon_h_buf.clone(),
            field: CreateField::Height,
        });
        *y += ch + px(4);

        // Row 4: 刷新率 presets
        *y += px(4);
        elems.push(MonElem::Text {
            r: rect(row_l, *y, lb_r, *y + ch),
            text: tr("刷新率", "Refresh").into(),
            color: pal.text2,
            center: false,
            font: MonFont::Small,
        });
        let hz_presets: [u16; 5] = [60, 120, 144, 165, 240];
        let mut hx = val_l;
        for hz in hz_presets {
            let lbl = hz.to_string();
            let cw = c.text_width(&lbl, f_sm) + px(20);
            if hx > val_l && hx + cw > val_r {
                hx = val_l;
                *y += ch + px(5);
            }
            elems.push(MonElem::Button {
                r: rect(hx, *y, hx + cw, *y + ch),
                radius: chip_r,
                text: lbl,
                action: MonAction::PickHz(hz),
                style: BtnStyle::Chip,
                active: cur_hz == Some(hz),
                disabled: false,
                font: MonFont::Small,
            });
            hx += cw + px(5);
        }
        *y += ch + px(5);

        // Row 5: [Hz] Hz
        *y += px(4);
        elems.push(MonElem::Input {
            r: rect(val_l, *y, val_l + nw, *y + ch),
            text: st.mon_hz_buf.clone(),
            field: CreateField::Hz,
        });
        elems.push(MonElem::Text {
            r: rect(val_l + nw + px(6), *y, val_l + nw + px(28), *y + ch),
            text: "Hz".into(),
            color: pal.text2,
            center: false,
            font: MonFont::Small,
        });
        *y += ch + px(4);

        // Row 6: live validation error
        if let Some(err) = validate_mon_draft(st) {
            elems.push(MonElem::Text {
                r: rect(val_l, *y, val_r, *y + px(16)),
                text: err,
                color: pal.red_fg,
                center: false,
                font: MonFont::Tiny,
            });
        }
        *y += px(16);
    }

    // Bottom button row
    let form_err = validate_mon_draft(st);
    *y += px(8);
    let bh = px(28);
    let cancel_txt = tr("取消", "Cancel");
    let create_txt = tr("创建", "Create");
    let cancel_w = c.text_width(cancel_txt, f_sm) + px(24);
    let create_w = c.text_width(create_txt, f_sm) + px(28);
    let foot_r = val_r - cancel_w - px(8) - create_w - px(8);
    elems.push(MonElem::Text {
        r: rect(row_l, *y, foot_r, *y + bh),
        text: tr("断开 2 分钟后删除", "Removed 2 min after disconnect").into(),
        color: pal.text3,
        center: false,
        font: MonFont::Tiny,
    });
    elems.push(MonElem::Button {
        r: rect(val_r - create_w - px(8) - cancel_w, *y, val_r - create_w - px(8), *y + bh),
        radius: bh / 2,
        text: cancel_txt.into(),
        action: cancel_action,
        style: BtnStyle::Ghost,
        active: false,
        disabled: false,
        font: MonFont::Small,
    });
    elems.push(MonElem::Button {
        r: rect(val_r - create_w, *y, val_r, *y + bh),
        radius: bh / 2,
        text: create_txt.into(),
        action: MonAction::CreateSubmit,
        style: BtnStyle::Primary,
        active: false,
        disabled: form_err.is_some(),
        font: MonFont::Small,
    });
    *y += bh + px(2);
}

// Preserve ordinary selection on peers with no stable IDs. If a display was
// unplugged or reordered since painting the menu, never use another one's index.
pub(super) fn resolve_monitor_row(list: &[MonitorDesc], old_index: usize, id: &str) -> Option<usize> {
    if list.get(old_index).is_some_and(|m| m.id == id) {
        return Some(old_index);
    }
    if id.is_empty() {
        return None;
    }
    list.iter().position(|m| m.id == id)
}

#[allow(dead_code)]
pub(super) fn monitor_menu_layout(px: &dyn Fn(i32) -> i32, st: &State, look: &Look, pal: &Pal) -> MonLayout {
    let mut c = Canvas::offscreen(1, 1, rgb(pal.pop_bg));
    let fonts = PopupFonts::from_canvas(&mut c, px);
    monitor_menu_layout_with_dc(&c, fonts, px, st, look, pal)
}

pub(super) fn monitor_menu_layout_with_dc(
    c: &Canvas,
    fonts: PopupFonts,
    px: &dyn Fn(i32) -> i32,
    st: &State,
    look: &Look,
    pal: &Pal,
) -> MonLayout {
    if look.host_mac {
        return mac_host::monitor_menu_layout_with_dc(c, fonts, px, st, look, pal);
    }
    let popouts_supported = !window::detached() && crate::view::can_detach_display();
    monitor_menu_layout_inner_with_dc(c, fonts, px, st, look, pal, popouts_supported)
}

#[allow(dead_code)]
pub(super) fn monitor_menu_layout_inner(
    px: &dyn Fn(i32) -> i32,
    st: &State,
    look: &Look,
    pal: &Pal,
    popouts_supported: bool,
) -> MonLayout {
    let mut c = Canvas::offscreen(1, 1, rgb(pal.pop_bg));
    let fonts = PopupFonts::from_canvas(&mut c, px);
    monitor_menu_layout_inner_with_dc(&c, fonts, px, st, look, pal, popouts_supported)
}

pub(super) fn monitor_menu_layout_inner_with_dc(
    c: &Canvas,
    fonts: PopupFonts,
    px: &dyn Fn(i32) -> i32,
    st: &State,
    look: &Look,
    pal: &Pal,
    popouts_supported: bool,
) -> MonLayout {
    let private = (look.privacy_screen && look.privacy_physical) || look.privacy_pending == Some(true);
    let (f, f_sm, f_xs) = (fonts.regular, fonts.small, fonts.tiny);
    let pad = px(8);
    let close_txt = tr("关闭", "Close");
    let closing_txt = tr("关闭中", "Closing");
    let protected_txt = tr("保护中", "Protected");
    let any_closing = !st.mon_closing.is_empty()
        && look.monitor_list.iter().any(|m| m.is_virtual && st.mon_closing.contains(&m.id));
    let mut close_w = c.text_width(close_txt, f_xs);
    if look.monitor_list.iter().any(|m| m.protected) {
        close_w = close_w.max(c.text_width(protected_txt, f_xs));
    }
    if any_closing {
        close_w = close_w.max(c.text_width(closing_txt, f_xs));
    }
    close_w += px(18);

    struct RowInfo {
        idx: usize,
        name: String,
        tag: Option<(&'static str, u32, u32)>,
        spec: String,
        is_virtual: bool,
        /// No window shows it yet, so it can be opened in one.
        detach: bool,
        /// A window for it was opened and is still connecting.
        opening: bool,
        /// Its window could not be opened a moment ago.
        failed: bool,
    }

    let is_detached = window::detached();
    let detach_w = px(26);
    let opening_txt = tr("正在打开…", "Opening…");
    let opening_w = c.text_width(opening_txt, f_xs) + px(18);
    let failed_txt = tr("没能打开", "Could not open");
    let failed_w = c.text_width(failed_txt, f_xs) + px(18);
    let has_close_col = !is_detached && look.input && look.monitor_list.iter().any(|m| m.is_virtual && m.kind != VDISP_KIND_PERSISTENT);
    let close_col = if has_close_col { close_w + px(8) } else { 0 };
    let (opening, failed) = if popouts_supported {
        let mut opening = window::opening_ids();
        opening.extend(crate::view::pending_popouts());
        (opening, window::failed_ids())
    } else {
        Default::default()
    };

    let mut rows: Vec<RowInfo> = Vec::new();
    let mut row_names: Vec<String> = Vec::new();
    let mut phys_n = 0usize;
    let mut virt_n = 0usize;
    let mut need_w = if is_detached { px(320) } else { px(376) };
    for (idx, mon) in look.monitor_list.iter().enumerate() {
        let (name, tag) = if mon.is_virtual {
            virt_n += 1;
            let name = if is_en() {
                format!("Virtual {virt_n}")
            } else {
                format!("虚拟屏 {virt_n}")
            };
            let tag = if mon.kind == VDISP_KIND_PERSISTENT {
                (tr("常驻", "Pinned"), pal.tag_host_bg, pal.tag_host_fg)
            } else if mon.kind == VDISP_KIND_AUTO || mon.protected {
                (tr("兜底", "Fallback"), pal.tag_auto_bg, pal.tag_auto_fg)
            } else {
                (tr("临时", "Temp"), pal.tag_temp_bg, pal.tag_temp_fg)
            };
            (name, Some(tag))
        } else {
            phys_n += 1;
            let name = if mon.primary {
                format!("{} {phys_n}", tr("主屏", "Primary"))
            } else {
                format!("{} {phys_n}", tr("屏幕", "Display"))
            };
            (name, None)
        };
        let mut spec = format!("{}×{} · {}Hz", mon.width, mon.height, mon.hz);
        if mon.dpi_percent != 0 { spec.push_str(&format!(" · {}%", mon.dpi_percent)); }
        let tag_w = tag.map_or(0, |(t, _, _)| px(6) + c.text_width(t, f_xs) + px(14));
        let is_opening = popouts_supported && opening.contains(&mon.id);
        let did_fail = popouts_supported && !is_opening && failed.contains(&mon.id);
        let detach = popouts_supported && look.privacy_pending != Some(false)
            && !mon.id.is_empty() && !is_opening && !did_fail
            && (!private || crate::view::private_target(mon, look.monitor_idx == idx));
        let detach_need = if detach {
            px(8) + detach_w
        } else if is_opening {
            px(8) + opening_w
        } else if did_fail {
            px(8) + failed_w
        } else {
            0
        };
        let row_need = pad * 2
            + px(10)
            + px(13)
            + px(10)
            + c.text_width(&name, f)
            + tag_w
            + px(16)
            + c.text_width(&spec, f_sm)
            + close_col
            + detach_need
            + px(8);
        need_w = need_w.max(row_need);
        row_names.push(name.clone());
        rows.push(RowInfo { idx, name, tag, spec, is_virtual: mon.is_virtual, detach, opening: is_opening, failed: did_fail });
    }
    let w = need_w.min(px(450));
    let mut elems = Vec::new();
    let mut y = pad;

    if let Some(err) = look.vdisplay_error.as_ref() {
        error_banner(&mut elems, px, pal, pad, w, &mut y, err);
    }

    let virt_count = look.monitor_list.iter().filter(|m| m.is_virtual && !m.is_privacy_auto).count();

    if st.mon_view == MonView::Create {
        match look.vdriver_status {
            VDRIVER_INSTALLED if look.input => {
                // Header: ‹  新建虚拟屏
                let mh_h = px(26);
                let back_w = px(24);
                elems.push(MonElem::Button {
                    r: rect(pad + px(4), y + px(2), pad + px(4) + back_w, y + mh_h - px(2)),
                    radius: px(6),
                    text: String::new(),
                    action: MonAction::BackToList,
                    style: BtnStyle::Row,
                    active: false,
                    disabled: false,
                    font: MonFont::Bold,
                });
                elems.push(MonElem::Text {
                    r: rect(pad + px(4), y + px(1), pad + px(4) + back_w, y + mh_h - px(3)),
                    text: "‹".into(),
                    color: pal.text,
                    center: true,
                    font: MonFont::Bold,
                });
                elems.push(MonElem::Text {
                    r: rect(pad + px(4) + back_w + px(4), y, w - pad - px(8), y + mh_h),
                    text: tr("新建虚拟屏", "New virtual display").into(),
                    color: pal.text2,
                    center: false,
                    font: MonFont::Small,
                });
                y += mh_h + px(2);
                append_vd_create_panel(c, f_sm, f_xs, px, st, pal, w, pad, &mut y, MonAction::BackToList, &mut elems);
            }
            VDRIVER_INSTALLING => {
                let mh_h = px(26);
                elems.push(MonElem::Text {
                    r: rect(pad + px(8), y, w - pad - px(8), y + mh_h),
                    text: tr("新建虚拟屏", "New virtual display").into(),
                    color: pal.text3,
                    center: false,
                    font: MonFont::Small,
                });
                y += mh_h + px(4);
                elems.push(MonElem::Text {
                    r: rect(pad + px(10), y, w - pad - px(10), y + px(22)),
                    text: tr("正在远程安装虚拟屏驱动…", "Installing virtual display driver…").into(),
                    color: pal.text,
                    center: false,
                    font: MonFont::Regular,
                });
                y += px(24);
                elems.push(MonElem::Text {
                    r: rect(pad + px(10), y, w - pad - px(10), y + px(18)),
                    text: tr("对方电脑上不会弹窗", "No prompt on remote PC").into(),
                    color: pal.text3,
                    center: false,
                    font: MonFont::Tiny,
                });
                y += px(24);
            }
            _ => {
                // nodriver or failed
                let mh_h = px(26);
                let back_w = px(24);
                elems.push(MonElem::Button {
                    r: rect(pad + px(4), y + px(2), pad + px(4) + back_w, y + mh_h - px(2)),
                    radius: px(6),
                    text: String::new(),
                    action: MonAction::BackToList,
                    style: BtnStyle::Row,
                    active: false,
                    disabled: false,
                    font: MonFont::Bold,
                });
                elems.push(MonElem::Text {
                    r: rect(pad + px(4), y + px(1), pad + px(4) + back_w, y + mh_h - px(3)),
                    text: "‹".into(),
                    color: pal.text,
                    center: true,
                    font: MonFont::Bold,
                });
                elems.push(MonElem::Text {
                    r: rect(pad + px(4) + back_w + px(4), y, w - pad - px(8), y + mh_h),
                    text: tr("新建虚拟屏", "New virtual display").into(),
                    color: pal.text2,
                    center: false,
                    font: MonFont::Small,
                });
                y += mh_h + px(4);
                let hint = if look.vdriver_status == VDRIVER_FAILED && !look.vdriver_error.is_empty() {
                    look.vdriver_error.clone()
                } else if look.vdriver_status == VDRIVER_FAILED {
                    tr("虚拟屏驱动安装失败", "Virtual display driver install failed").into()
                } else {
                    tr("对方未安装虚拟屏驱动", "Virtual display driver not installed").into()
                };
                elems.push(MonElem::Text {
                    r: rect(pad + px(10), y, w - pad - px(10), y + px(22)),
                    text: hint,
                    color: if look.vdriver_status == VDRIVER_FAILED { pal.red_fg } else { pal.text },
                    center: false,
                    font: MonFont::Regular,
                });
                y += px(28);
                let btxt = if look.vdriver_status == VDRIVER_FAILED {
                    tr("重试安装", "Retry install")
                } else {
                    tr("远程安装", "Install driver")
                };
                let bw = c.text_width(btxt, f_sm) + px(26);
                let bh = px(28);
                elems.push(MonElem::Text {
                    r: rect(pad + px(10), y, w - pad - bw - px(16), y + bh),
                    text: tr("安装后即可新建虚拟屏", "Install to add virtual displays").into(),
                    color: pal.text2,
                    center: false,
                    font: MonFont::Tiny,
                });
                if look.input {
                    elems.push(MonElem::Button {
                        r: rect(w - pad - px(6) - bw, y, w - pad - px(6), y + bh),
                        radius: bh / 2,
                        text: btxt.into(),
                        action: MonAction::InstallDriver,
                        style: BtnStyle::Primary,
                        active: false,
                        disabled: false,
                        font: MonFont::Small,
                    });
                }
                y += bh + px(4);
            }
        }
        return MonLayout { size: (w, y + pad), radius: px(12), elems };
    }

    // List view
    let mh_h = px(26);
    elems.push(MonElem::Text {
        r: rect(pad + px(8), y, w - pad - px(8), y + mh_h),
        text: tr("显示器", "Displays").into(),
        color: pal.text3,
        center: false,
        font: MonFont::Small,
    });
    y += mh_h;

    if rows.is_empty() {
        elems.push(MonElem::Text {
            r: rect(pad + px(10), y, w - pad - px(10), y + px(28)),
            text: tr("当前没有可用屏幕", "No displays available").into(),
            color: pal.text2,
            center: false,
            font: MonFont::Regular,
        });
        y += px(30);
    } else {
        for row in rows {
            let rh = px(34);
            let active = row.idx == look.monitor_idx;
            elems.push(MonElem::Button {
                r: rect(pad, y, w - pad, y + rh),
                radius: px(8),
                text: String::new(),
                action: MonAction::SelectMonitor(row.idx, look.monitor_list[row.idx].id.clone()),
                style: BtnStyle::Row,
                active: false,
                disabled: look.privacy_screen && look.privacy_physical && !active &&
                    !(look.private_switch && look.monitor_list.iter().all(|m| m.is_virtual)),
                font: MonFont::Regular,
            });
            let radio_cx = pad + px(10) + px(6);
            let radio_cy = y + rh / 2;
            elems.push(MonElem::Radio { cx: radio_cx, cy: radio_cy, r: px(6), active });

            let name_l = pad + px(10) + px(13) + px(10);
            let name_w = c.text_width(&row.name, f);
            elems.push(MonElem::Text {
                r: rect(name_l, y, name_l + name_w + 2, y + rh),
                text: row.name.clone(),
                color: pal.text,
                center: false,
                font: MonFont::Regular,
            });
            // What follows the name starts where the tag ends.
            let mut left_end = name_l + name_w;
            if let Some((tag_txt, tag_bg, tag_fg)) = row.tag {
                let tw = c.text_width(tag_txt, f_xs) + px(14);
                let th = px(18);
                let tl = name_l + name_w + px(6);
                let tt = y + (rh - th) / 2;
                elems.push(MonElem::Fill {
                    r: rect(tl, tt, tl + tw, tt + th),
                    radius: th / 2,
                    fill: Some(tag_bg),
                    outline: None,
                });
                elems.push(MonElem::Text {
                    r: rect(tl, tt, tl + tw, tt + th),
                    text: tag_txt.into(),
                    color: tag_fg,
                    center: true,
                    font: MonFont::Tiny,
                });
                left_end = tl + tw;
            }

            if !is_detached && row.is_virtual && look.monitor_list[row.idx].kind != VDISP_KIND_PERSISTENT && look.input {
                let ch = px(22);
                let cl = w - pad - px(8) - close_w;
                let ct = y + (rh - ch) / 2;
                let id = look.monitor_list[row.idx].id.clone();
                let protected = look.monitor_list[row.idx].protected;
                let closing = !protected && st.mon_closing.contains(&id);
                let disabled = protected || closing;
                let text = if protected {
                    protected_txt
                } else if closing {
                    closing_txt
                } else {
                    close_txt
                };
                elems.push(MonElem::Button {
                    r: rect(cl, ct, cl + close_w, ct + ch),
                    radius: ch / 2,
                    text: text.into(),
                    action: MonAction::CloseVirtual(id),
                    style: if disabled { BtnStyle::Ghost } else { BtnStyle::Danger },
                    active: false,
                    disabled,
                    font: MonFont::Tiny,
                });
            }
            if row.detach {
                let bh = px(22);
                let bl = w - pad - px(8) - close_col - detach_w;
                let bt = y + (rh - bh) / 2;
                let id = look.monitor_list[row.idx].id.clone();
                elems.push(MonElem::Button {
                    r: rect(bl, bt, bl + detach_w, bt + bh),
                    radius: px(6),
                    text: String::new(),
                    action: MonAction::Detach(id, row.name.clone(), private),
                    style: BtnStyle::SubtleIcon,
                    active: false,
                    disabled: false,
                    font: MonFont::Tiny,
                });
            } else if row.opening {
                let bh = px(22);
                let bl = w - pad - px(8) - close_col - opening_w;
                let bt = y + (rh - bh) / 2;
                elems.push(MonElem::Button {
                    r: rect(bl, bt, bl + opening_w, bt + bh),
                    radius: bh / 2,
                    text: opening_txt.into(),
                    action: MonAction::SelectMonitor(row.idx, look.monitor_list[row.idx].id.clone()),
                    style: BtnStyle::Ghost,
                    active: false,
                    disabled: true,
                    font: MonFont::Tiny,
                });
            } else if row.failed {
                let bh = px(22);
                let bl = w - pad - px(8) - close_col - failed_w;
                let bt = y + (rh - bh) / 2;
                elems.push(MonElem::Button {
                    r: rect(bl, bt, bl + failed_w, bt + bh),
                    radius: bh / 2,
                    text: failed_txt.into(),
                    action: MonAction::SelectMonitor(row.idx, look.monitor_list[row.idx].id.clone()),
                    style: BtnStyle::Ghost,
                    active: false,
                    disabled: true,
                    font: MonFont::Tiny,
                });
            }
            let right_edge = w
                - pad
                - px(8)
                - close_col
                - if row.detach {
                    detach_w + px(8)
                } else if row.opening {
                    opening_w + px(8)
                } else if row.failed {
                    failed_w + px(8)
                } else {
                    0
                };
            let spec_l = left_end + px(8);
            elems.push(MonElem::Text {
                r: rect(spec_l, y, right_edge.max(spec_l), y + rh),
                text: row.spec,
                color: pal.text2,
                center: false,
                font: MonFont::Small,
            });
            y += rh;
        }
    }

    if look.input && let Some(mon) = look.monitor_list.get(look.monitor_idx)
        && !mon.id.is_empty() && (mon.dpi_min_percent != 0 || look.remembered_dpi != 0)
    {
        let left = pad + px(6);
        let right = w - left;
        let h = px(24);
        let sw_r = right;
        let sw_l = sw_r - px(28);
        let rem_txt = tr("记住缩放", "Remember");
        let rem_w = c.text_width(rem_txt, f_sm);
        let rem_l = sw_l - px(6) - rem_w;
        elems.push(MonElem::Text {
            r: rect(left, y, rem_l - px(10), y + h), text: tr("当前屏缩放", "Current display scale").into(),
            color: pal.text2, center: false, font: MonFont::Small,
        });
        elems.push(MonElem::Button {
            r: rect(rem_l - px(6), y, sw_r + px(2), y + h),
            radius: px(6),
            text: String::new(),
            action: MonAction::ToggleRememberMonitorDpi,
            style: BtnStyle::Row,
            active: false,
            disabled: false,
            font: MonFont::Small,
        });
        elems.push(MonElem::Text {
            r: rect(rem_l, y, sw_l - px(6), y + h),
            text: rem_txt.into(),
            color: if look.remember_monitor_dpi { pal.text } else { pal.text2 },
            center: false,
            font: MonFont::Small,
        });
        switch(&mut elems, px, pal, sw_r, y, h, look.remember_monitor_dpi);
        y += h;
        let mut x = left;
        for dpi in std::iter::once(0).chain(crate::proto::DPI_SCALE_STEPS.iter().copied()
            .filter(|v| mon.dpi_min_percent != 0 && (mon.dpi_min_percent..=mon.dpi_max_percent).contains(v)))
        {
            let text = if dpi == 0 { tr("还原", "Restore").into() } else { format!("{dpi}%") };
            let width = c.text_width(&text, f_sm) + px(16);
            if x + width > right { x = left; y += h + px(4); }
            elems.push(MonElem::Button {
                r: rect(x, y, x + width, y + h), radius: h / 2, text,
                action: MonAction::SetMonitorDpi(mon.id.clone(), dpi),
                style: BtnStyle::Chip, active: look.remembered_dpi == dpi, disabled: false, font: MonFont::Small,
            });
            x += width + px(4);
        }
        y += h + px(4);
    }

    if !is_detached {
        y += px(4);
        elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y });
        y += px(5);

        // + 新建虚拟屏 row
        let add_h = px(34);
        let full = virt_count >= MAX_VIRTUAL_DISPLAYS;
        let can_add = look.input && !full;
        let add_txt = tr("新建虚拟屏", "New virtual display");
        let add_col = if can_add { pal.link } else { pal.text3 };
        elems.push(MonElem::Button {
            r: rect(pad, y, w - pad, y + add_h),
            radius: px(8),
            text: String::new(),
            action: MonAction::OpenCreate,
            style: BtnStyle::Row,
            active: false,
            disabled: !can_add,
            font: MonFont::Regular,
        });
        elems.push(MonElem::PlusIcon {
            cx: pad + px(10) + px(6),
            cy: y + add_h / 2,
            half: px(5),
            color: add_col,
        });
        let add_l = pad + px(10) + px(13) + px(10);
        let aux_txt = if !look.input {
            Some(tr("仅观看模式", "View-only"))
        } else if full {
            Some(tr("最多 4 块虚拟屏", "Max 4 virtual displays"))
        } else {
            None
        };
        let aux_w = aux_txt.map_or(0, |t| c.text_width(t, f_xs) + px(12));
        elems.push(MonElem::Text {
            r: rect(add_l, y, w - pad - px(8) - aux_w, y + add_h),
            text: add_txt.into(),
            color: add_col,
            center: false,
            font: MonFont::Regular,
        });
        if let Some(aux) = aux_txt {
            let tw = c.text_width(aux, f_xs);
            elems.push(MonElem::Text {
                r: rect(w - pad - px(8) - tw - 2, y, w - pad - px(8), y + add_h),
                text: aux.into(),
                color: pal.text3,
                center: false,
                font: MonFont::Tiny,
            });
        }
        y += add_h;

        if look.input {
            let mem_h = px(34);
            let mem_disabled = !look.vdisplay_memory_supported && !look.remember_vdisplays;
            let sw_r = w - pad - px(8);
            let sw_l = sw_r - px(28);
            elems.push(MonElem::Button {
                r: rect(pad, y, w - pad, y + mem_h),
                radius: px(8),
                text: String::new(),
                action: MonAction::ToggleRememberVdisplays,
                style: BtnStyle::Row,
                active: false,
                disabled: mem_disabled,
                font: MonFont::Small,
            });
            let mem_aux: Option<String> = if !look.vdisplay_memory_supported {
                Some(tr("对方尚未确认支持", "Host support unconfirmed").to_string())
            } else if look.remember_vdisplays && look.remembered_vdisplay_count > 0 {
                let n = look.remembered_vdisplay_count;
                Some(tr("已记住 {n} 块", "{n} saved").replace("{n}", &n.to_string()))
            } else {
                None
            };
            let mem_aux_w = mem_aux.as_deref().map_or(0, |t| c.text_width(t, f_xs) + px(8));
            elems.push(MonElem::Text {
                r: rect(pad + px(10), y, sw_l - px(8) - mem_aux_w, y + mem_h),
                text: tr("连接此电脑时恢复虚拟屏", "Restore virtual displays").into(),
                color: if mem_disabled { pal.text3 } else { pal.text2 },
                center: false,
                font: MonFont::Small,
            });
            if let Some(aux) = mem_aux {
                let tw = c.text_width(&aux, f_xs);
                elems.push(MonElem::Text {
                    r: rect(sw_l - px(8) - tw - 2, y, sw_l - px(8), y + mem_h),
                    text: aux,
                    color: pal.text3,
                    center: false,
                    font: MonFont::Tiny,
                });
            }
            switch(&mut elems, px, pal, sw_r, y, mem_h, look.remember_vdisplays);
            y += mem_h;
        }
    }

    // Other displays' open windows: click an individual app to pull it onto the current display.
    append_other_windows(c, fonts, &mut elems, px, pal, pad, w, &mut y, look, &row_names, is_detached);

    // Footer shortcut hint
    y += px(4);
    let ft_txt = tr("Ctrl+Alt+Shift+→ 切到下一块", "Ctrl+Alt+Shift+→ Next display");
    elems.push(MonElem::Text {
        r: rect(pad + px(10), y, w - pad - px(10), y + px(18)),
        text: ft_txt.into(),
        color: pal.text3,
        center: false,
        font: MonFont::Tiny,
    });
    y += px(20);

    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

fn more_guide_layout(c: &Canvas, fonts: PopupFonts, px: &dyn Fn(i32) -> i32, pal: &Pal) -> MonLayout {
    let (f_sm, f_xs) = (fonts.small, fonts.tiny);
    let pad = px(6);

    use crate::hotkeys::Action;
    let keys = crate::window::viewer_hotkeys();
    let label = |action| keys.get(action).map_or_else(|| tr("已禁用", "Disabled").to_owned(), |h| h.to_string());
    let shortcuts = [
        (tr("老板模式", "Boss mode"), label(Action::Boss)),
        (tr("全屏 / 退出全屏", "Toggle fullscreen"), label(Action::Fullscreen)),
        (tr("释放键鼠（切回本机）", "Release mouse & keyboard"), label(Action::Release)),
        (tr("切换游戏鼠标", "Toggle game mouse"), label(Action::GameMouse)),
        (tr("退出游戏鼠标", "Leave game mouse"), tr("长按 Esc", "Hold Esc").to_owned()),
        (tr("退出远程会话", "Close remote session"), label(Action::Quit)),
        (tr("切换远端显示器", "Switch remote display"), "Ctrl+Alt+Shift+←/→/1-9".to_owned()),
        (tr("发送 Ctrl+Alt+Del", "Send Ctrl+Alt+Del"), label(Action::Sas)),
    ];
    let tips: [&str; 2] = [
        tr("全屏：点击顶部白条展开工具栏，可左右拖动", "Fullscreen: click top pill to expand, drag to move"),
        tr("切回本机：窗口模式点窗外；释放后点画面恢复", "Switch back: click outside; click canvas to resume"),
    ];

    let mut need_w = px(324);
    for (label, key) in &shortcuts {
        let lw = c.text_width(label, f_sm);
        let kw = c.text_width(key, f_xs) + px(14);
        need_w = need_w.max(pad * 2 + px(16) + lw + px(16) + kw + px(8));
    }
    for tip in &tips {
        need_w = need_w.max(pad * 2 + px(24) + c.text_width(tip, f_xs));
    }
    let w = need_w.min(px(380));
    let mut elems = Vec::new();
    let mut y = pad;

    sub_header(&mut elems, px, pal, pad, w, &mut y, tr("使用指南", "User guide"), MonAction::MoreBackFromGuide);
    section_heading(&mut elems, px, pal, pad, w, &mut y, tr("常用快捷键", "Shortcuts"));

    let rh = px(28);
    for (label, key) in shortcuts {
        key_row(c, f_xs, &mut elems, px, pal, pad, w, y, rh, label, &key);
        y += rh;
    }

    y += px(4);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y });
    y += px(8);

    // Tips section
    elems.push(MonElem::Text {
        r: rect(pad + px(10), y, w - pad - px(10), y + px(16)),
        text: tr("操作提示", "Tips").into(),
        color: pal.text3,
        center: false,
        font: MonFont::Tiny,
    });
    y += px(18);
    for tip in tips {
        elems.push(MonElem::Text {
            r: rect(pad + px(10), y, w - pad - px(10), y + px(20)),
            text: format!("· {tip}"),
            color: pal.text2,
            center: false,
            font: MonFont::Tiny,
        });
        y += px(20);
    }

    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

fn more_privacy_layout(
    c: &Canvas,
    fonts: PopupFonts,
    px: &dyn Fn(i32) -> i32,
    look: &Look,
    pal: &Pal,
) -> MonLayout {
    let f_xs = fonts.tiny;
    let pad = px(6);

    let guide_lines = [
        tr(
            "黑屏遮罩：叠加黑幕并隐藏光标，不改显示器布局。",
            "Black-screen overlay: covers local monitors and hides cursor without changing display layout.",
        ),
        tr(
            "物理熄屏：切到虚拟屏并断开本地屏，不可用时自动回退遮罩。",
            "Physical screen off: switches to a virtual display and disconnects local monitors; falls back to overlay if unavailable.",
        ),
        tr(
            "手动关闭仅解除隐私保护（不锁屏）；断线后恢复原屏幕并按断开策略锁屏。",
            "Turning off only removes privacy protection (no lock); disconnecting restores monitors and locks per disconnect policy.",
        ),
        tr(
            "本地应急：遮罩按 Ctrl+Alt+Del；熄屏异常可按 Ctrl+Alt+Del 注销或长按电源键重启恢复。",
            "Local recovery: press Ctrl+Alt+Del for overlay; use Ctrl+Alt+Del to sign out or hold the power button to reboot if screen-off gets stuck.",
        ),
    ];

    let mut need_w = px(332);
    for line in &guide_lines {
        let lw = c.text_width(&format!("· {line}"), f_xs) + pad * 2 + px(24);
        need_w = need_w.max(lw);
    }
    let w = need_w.min(px(416));
    let mut elems = Vec::new();
    let mut y = pad;

    // Header: ‹  隐私屏
    let mh_h = px(28);
    let back_w = px(26);
    elems.push(MonElem::Button {
        r: rect(pad + px(4), y + px(2), pad + px(4) + back_w, y + mh_h - px(2)),
        radius: px(6),
        text: String::new(),
        action: MonAction::MoreBackFromPrivacy,
        style: BtnStyle::Row,
        active: false,
        disabled: false,
        font: MonFont::Bold,
    });
    elems.push(MonElem::Text {
        r: rect(pad + px(4), y + px(1), pad + px(4) + back_w, y + mh_h - px(3)),
        text: "‹".into(),
        color: pal.text,
        center: true,
        font: MonFont::Bold,
    });
    elems.push(MonElem::Text {
        r: rect(pad + px(4) + back_w + px(4), y, w - pad - px(8), y + mh_h),
        text: tr("隐私屏", "Privacy screen").into(),
        color: pal.text,
        center: false,
        font: MonFont::Bold,
    });
    y += mh_h + px(4);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y });
    y += px(8);

    if let Some(err) = look.privacy_error.as_ref() {
        error_banner(&mut elems, px, pal, pad, w, &mut y, err);
    }

    append_privacy_card(
        c,
        fonts,
        &mut elems,
        px,
        pal,
        pad,
        w,
        &mut y,
        look,
        tr("断开后自动锁屏并恢复对方显示", "Locks PC and restores display on disconnect"),
        tr("遮住对方桌面并阻止本地键鼠输入", "Covers the remote desktop and blocks local input"),
        tr("连接此电脑时自动开启", "Auto-enable on connect"),
        tr("断开后自动锁屏（不开隐私屏也生效）", "Auto-lock on disconnect (even without privacy)"),
    );
    y += px(4);

    // Privacy mode switcher (black-screen overlay default vs physical screen off).
    let mode_title = tr("隐私方式", "Privacy mode");
    let mode_title_w = c.text_width(mode_title, f_xs);
    elems.push(MonElem::Text {
        r: rect(pad + px(10), y, pad + px(10) + mode_title_w + 4, y + px(16)),
        text: mode_title.into(),
        color: pal.text3,
        center: false,
        font: MonFont::Tiny,
    });
    if look.privacy_screen {
        elems.push(MonElem::Text {
            r: rect(pad + px(10) + mode_title_w + px(8), y, w - pad - px(10), y + px(16)),
            text: tr("关闭隐私屏后可切换", "Turn off privacy to switch").into(),
            color: pal.text3,
            center: false,
            font: MonFont::Tiny,
        });
    }
    y += px(20);

    let overlay_selected = if look.privacy_screen { !look.privacy_physical } else { look.privacy_overlay };
    let mode_rows = [
        (true, tr("黑屏遮罩（兼容性强）", "Black-screen overlay (Best compatibility)"), overlay_selected),
        (false, tr("物理熄屏", "Physical screen off"), !overlay_selected),
    ];
    let mode_rh = px(28);
    let radio_cx = pad + px(12) + px(6);
    let text_l = radio_cx + px(12);
    for (overlay, label, selected) in mode_rows {
        elems.push(MonElem::Button {
            r: rect(pad + px(4), y, w - pad - px(4), y + mode_rh),
            radius: px(6),
            text: String::new(),
            action: MonAction::SetPrivacyMode(overlay),
            style: BtnStyle::Row,
            active: false,
            disabled: look.privacy_screen,
            font: MonFont::Small,
        });
        elems.push(MonElem::Radio { cx: radio_cx, cy: y + mode_rh / 2, r: px(5), active: selected });
        elems.push(MonElem::Text {
            r: rect(text_l, y, w - pad - px(10), y + mode_rh),
            text: label.into(),
            color: if look.privacy_screen { pal.text3 } else if selected { pal.text } else { pal.text2 },
            center: false,
            font: MonFont::Small,
        });
        y += mode_rh;
    }

    y += px(6);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y });
    y += px(8);

    for line in guide_lines {
        elems.push(MonElem::Text {
            r: rect(pad + px(10), y, w - pad - px(10), y + px(19)),
            text: format!("· {line}"),
            color: pal.text2,
            center: false,
            font: MonFont::Tiny,
        });
        y += px(19);
    }

    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

#[allow(dead_code)]
pub(super) fn more_menu_layout(px: &dyn Fn(i32) -> i32, st: &State, look: &Look, pal: &Pal) -> MonLayout {
    let mut c = Canvas::offscreen(1, 1, rgb(pal.pop_bg));
    let fonts = PopupFonts::from_canvas(&mut c, px);
    more_menu_layout_with_dc(&c, fonts, px, st, look, pal)
}

pub(super) fn more_menu_layout_with_dc(
    c: &Canvas,
    fonts: PopupFonts,
    px: &dyn Fn(i32) -> i32,
    st: &State,
    look: &Look,
    pal: &Pal,
) -> MonLayout {
    if look.host_mac {
        return mac_host::more_menu_layout_with_dc(c, fonts, px, st, look, pal);
    }
    if st.more_guide {
        return more_guide_layout(c, fonts, px, pal);
    }
    let is_detached = window::detached();
    if st.more_privacy && look.input && !is_detached {
        return more_privacy_layout(c, fonts, px, look, pal);
    }
    let (f, f_xs) = (fonts.regular, fonts.tiny);
    let pad = px(6);
    let keys = window::viewer_hotkeys();
    let sas = keys.get(crate::hotkeys::Action::Sas).map(|h| h.to_string());
    let game_mouse = keys.get(crate::hotkeys::Action::GameMouse).map(|h| h.to_string());
    let mut items: Vec<(ActionIconKind, &str, Option<&str>, MonAction)> = Vec::new();
    if look.input && !is_detached {
        let pv_hint = if look.privacy_screen {
            tr("已开启 ›", "On ›")
        } else {
            tr("已关闭 ›", "Off ›")
        };
        items.push((
            ActionIconKind::Privacy,
            tr("隐私屏", "Privacy screen"),
            Some(pv_hint),
            MonAction::MoreOpenPrivacy,
        ));
    }
    if look.input {
        items.push((
            ActionIconKind::GameMouse,
            tr("游戏鼠标", "Game mouse"),
            game_mouse.as_deref(),
            MonAction::MoreGameMouse,
        ));
    }
    if look.input && window::remote_can_unlock() {
        items.push((
            ActionIconKind::SendSas,
            tr("一键解锁", "Unlock Now"),
            None,
            MonAction::MoreUnlock,
        ));
    }
    if look.input {
        items.push((
            ActionIconKind::SendSas,
            tr("发送 Ctrl+Alt+Del", "Send Ctrl+Alt+Del"),
            sas.as_deref(),
            MonAction::MoreSendSas,
        ));
    }
    items.push((
        ActionIconKind::Terminal,
        tr("打开远程终端", "Open remote terminal"),
        Some("PowerShell"),
        MonAction::MoreTerminal,
    ));
    items.push((
        ActionIconKind::Guide,
        tr("使用指南", "User guide"),
        Some(tr("快捷键 ›", "Shortcuts ›")),
        MonAction::MoreOpenGuide,
    ));

    let mut need_w = px(244);
    for (_, title, hint, _) in &items {
        let hint_w = hint.map_or(0, |h| px(16) + c.text_width(h, f_xs));
        need_w = need_w.max(pad * 2 + px(36) + c.text_width(title, f) + hint_w + px(14));
    }
    let w = need_w.min(px(340));
    let mut elems = Vec::new();
    let mut y = pad;

    append_more_rows(c, fonts, &mut elems, px, pal, pad, w, &mut y, items);
    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

#[allow(dead_code)]
pub(super) fn no_display_card_layout(px: &dyn Fn(i32) -> i32, st: &State, look: &Look, pal: &Pal) -> MonLayout {
    if look.host_mac {
        return mac_host::no_display_card_layout(px, look, pal);
    }
    let mut c = Canvas::offscreen(1, 1, rgb(pal.pop_bg));
    let fonts = PopupFonts::from_canvas(&mut c, px);
    no_display_card_layout_with_dc(&c, fonts, px, st, look, pal)
}

pub(super) fn no_display_card_layout_with_dc(
    c: &Canvas,
    fonts: PopupFonts,
    px: &dyn Fn(i32) -> i32,
    st: &State,
    look: &Look,
    pal: &Pal,
) -> MonLayout {
    if look.host_mac {
        return mac_host::no_display_card_layout(px, look, pal);
    }
    let (f, f_sm, f_xs) = (fonts.regular, fonts.small, fonts.tiny);

    if look.vdriver_status == VDRIVER_INSTALLED && look.input && st.no_disp_create_open {
        let w = px(440);
        let pad_x = px(16);
        let mut elems = Vec::new();
        let mut y = px(18);
        elems.push(MonElem::Text {
            r: rect(pad_x + px(6), y, w - pad_x - px(6), y + px(22)),
            text: tr("对方没有显示器，新建一块虚拟屏", "Remote PC has no display — create one").into(),
            color: pal.text,
            center: false,
            font: MonFont::Bold,
        });
        y += px(28);
        if let Some(err) = &look.vdisplay_error {
            elems.push(MonElem::Text {
                r: rect(pad_x + px(6), y, w - pad_x - px(6), y + px(18)),
                text: err.clone(),
                color: pal.red_fg,
                center: false,
                font: MonFont::Tiny,
            });
            y += px(20);
        }
        append_vd_create_panel(
            c,
            f_sm,
            f_xs,
            px,
            st,
            pal,
            w,
            pad_x,
            &mut y,
            MonAction::CancelNoDisplayCreate,
            &mut elems,
        );
        return MonLayout { size: (w, y + px(14)), radius: px(14), elems };
    }

    // Centered hint card
    let w = px(352);
    let pad = px(22);
    let mut elems = Vec::new();
    let mut y = pad;

    let (title, sub, btn): (&str, &str, Option<(&str, MonAction)>) = match look.vdriver_status {
        VDRIVER_INSTALLED if look.input => (
            tr("对方没有可用显示器", "No display available on remote PC"),
            tr("新建一块虚拟屏即可远程查看", "Create a virtual display to continue"),
            Some((tr("新建虚拟屏", "New virtual display"), MonAction::OpenNoDisplayCreate)),
        ),
        VDRIVER_NOT_INSTALLED if look.input => (
            tr("对方没有可用显示器", "No display available on remote PC"),
            tr("安装虚拟屏驱动后即可远程查看", "Install the virtual display driver to continue"),
            Some((tr("远程安装", "Install driver"), MonAction::InstallDriver)),
        ),
        VDRIVER_FAILED if look.input => (
            tr("虚拟屏驱动安装失败", "Virtual display driver install failed"),
            if look.vdriver_error.is_empty() {
                tr("请重试安装虚拟屏驱动", "Please retry installing the driver")
            } else {
                look.vdriver_error.as_str()
            },
            Some((tr("重试安装", "Retry install"), MonAction::InstallDriver)),
        ),
        VDRIVER_INSTALLING => (
            tr("正在远程安装虚拟屏驱动…", "Installing virtual display driver…"),
            tr("对方电脑上不会弹窗", "No prompt on remote PC"),
            None,
        ),
        _ => (
            tr("对方没有可用显示器", "No display available on remote PC"),
            tr("仅观看模式下无法创建虚拟屏", "Read-only mode: cannot create a virtual display"),
            None,
        ),
    };

    elems.push(MonElem::Text {
        r: rect(pad, y, w - pad, y + px(22)),
        text: title.into(),
        color: pal.text,
        center: true,
        font: MonFont::Bold,
    });
    y += px(26);
    elems.push(MonElem::Text {
        r: rect(pad, y, w - pad, y + px(18)),
        text: sub.into(),
        color: if look.vdriver_status == VDRIVER_FAILED { pal.red_fg } else { pal.text2 },
        center: true,
        font: MonFont::Small,
    });
    y += px(22);

    if let Some(err) = &look.vdisplay_error {
        elems.push(MonElem::Text {
            r: rect(pad, y, w - pad, y + px(18)),
            text: err.clone(),
            color: pal.red_fg,
            center: true,
            font: MonFont::Tiny,
        });
        y += px(20);
    }

    if let Some((btxt, action)) = btn {
        y += px(10);
        let bh = px(32);
        let is_add = matches!(action, MonAction::OpenNoDisplayCreate);
        let txt_w = c.text_width(btxt, f);
        let plus_span = if is_add { px(14) } else { 0 };
        let content_w = plus_span + txt_w;
        let bw = (content_w + px(34)).min(w - pad * 2);
        let bl = (w - bw) / 2;
        elems.push(MonElem::Button {
            r: rect(bl, y, bl + bw, y + bh),
            radius: bh / 2,
            text: if is_add { String::new() } else { btxt.into() },
            action,
            style: BtnStyle::Primary,
            active: false,
            disabled: false,
            font: MonFont::Regular,
        });
        if is_add {
            let start_x = bl + (bw - content_w) / 2;
            elems.push(MonElem::PlusIcon {
                cx: start_x + px(4),
                cy: y + bh / 2,
                half: px(4),
                color: 0xffffff,
            });
            elems.push(MonElem::Text {
                r: rect(start_x + plus_span, y, bl + bw - px(8), y + bh),
                text: btxt.into(),
                color: 0xffffff,
                center: false,
                font: MonFont::Regular,
            });
        }
        y += bh;
    }

    MonLayout { size: (w, y + pad), radius: px(14), elems }
}

fn paint_action_icon(c: &Canvas, px: &dyn Fn(i32) -> i32, cx: i32, cy: i32, kind: ActionIconKind, color: u32) {
    let s = px(16) as f32 / 16.0;
    let (ox, oy) = (cx as f32 - 7.0 * s, cy as f32 - 7.0 * s);
    let pt = |x: f32, y: f32| (ox + x * s, oy + y * s);
    let sw = 1.4 * s;
    let col = rgb(color);
    let ln = |pts: &[(f32, f32)]| c.lines(&pts.iter().map(|&(x, y)| pt(x, y)).collect::<Vec<_>>(), sw, col);
    match kind {
        ActionIconKind::Popout => {
            // Apple SF Symbols `arrow.up.forward.square`-inspired pop-out icon.
            let psw = 1.35 * s;
            let pln = |pts: &[(f32, f32)]| c.lines(&pts.iter().map(|&(x, y)| pt(x, y)).collect::<Vec<_>>(), psw, col);
            pln(&[
                (6.2, 2.5),
                (3.4, 2.5),
                (2.5, 3.4),
                (2.5, 10.6),
                (3.4, 11.5),
                (10.6, 11.5),
                (11.5, 10.6),
                (11.5, 7.8),
            ]);
            pln(&[(8.1, 2.5), (11.5, 2.5), (11.5, 5.9)]);
            pln(&[(6.4, 7.6), (11.3, 2.7)]);
        }
        ActionIconKind::PullWindow => {
            // Compact window box with pull-in arrow.
            ln(&[(2.0, 2.5), (12.0, 2.5), (12.0, 11.5), (2.0, 11.5), (2.0, 2.5)]);
            ln(&[(2.0, 5.2), (12.0, 5.2)]);
            ln(&[(8.8, 7.2), (5.4, 9.6)]);
            ln(&[(5.4, 7.2), (5.4, 9.6), (7.8, 9.6)]);
        }
        ActionIconKind::Privacy => {
            // Shield outline with diagonal privacy slash.
            ln(&[
                (7.0, 1.5),
                (12.0, 3.3),
                (12.0, 7.2),
                (10.3, 10.6),
                (7.0, 12.6),
                (3.7, 10.6),
                (2.0, 7.2),
                (2.0, 3.3),
                (7.0, 1.5),
            ]);
            ln(&[(4.5, 4.5), (9.5, 9.5)]);
        }
        ActionIconKind::GameMouse => {
            ln(&[(7.0, 1.0), (7.0, 5.0)]);
            ln(&[(7.0, 9.0), (7.0, 13.0)]);
            ln(&[(1.0, 7.0), (5.0, 7.0)]);
            ln(&[(9.0, 7.0), (13.0, 7.0)]);
        }
        ActionIconKind::SendSas => {
            // Keyboard glyph.
            ln(&[(1.5, 3.5), (12.5, 3.5), (12.5, 10.5), (1.5, 10.5), (1.5, 3.5)]);
            ln(&[(3.8, 7.0), (3.9, 7.0)]);
            ln(&[(6.0, 7.0), (6.1, 7.0)]);
            ln(&[(8.2, 7.0), (10.5, 7.0)]);
        }
        ActionIconKind::Terminal => {
            // Terminal >_ glyph.
            ln(&[(1.5, 2.5), (12.5, 2.5), (12.5, 11.5), (1.5, 11.5), (1.5, 2.5)]);
            ln(&[(3.8, 5.5), (6.0, 7.2), (3.8, 8.9)]);
            ln(&[(7.2, 9.2), (10.2, 9.2)]);
        }
        ActionIconKind::Guide => {
            // Open book / guide glyph.
            ln(&[(1.8, 3.0), (6.4, 3.8), (6.4, 11.4), (1.8, 10.6), (1.8, 3.0)]);
            ln(&[(12.2, 3.0), (7.6, 3.8), (7.6, 11.4), (12.2, 10.6), (12.2, 3.0)]);
        }
        ActionIconKind::ForceQuit => {
            // Stop sign with a cross.
            ln(&[(4.8, 1.5), (9.2, 1.5), (12.5, 4.8), (12.5, 9.2), (9.2, 12.5), (4.8, 12.5), (1.5, 9.2), (1.5, 4.8), (4.8, 1.5)]);
            ln(&[(5.0, 5.0), (9.0, 9.0)]);
            ln(&[(9.0, 5.0), (5.0, 9.0)]);
        }
    }
}

#[allow(clippy::too_many_arguments, dead_code)]
pub(super) fn paint_mon_layout(
    c: &mut Canvas,
    m: &MonLayout,
    at: POINT,
    px: &dyn Fn(i32) -> i32,
    f: HFONT,
    f_sm: HFONT,
    st: &State,
    pal: &Pal,
    hits_out: &mut Vec<(MonAction, RECT)>,
) {
    let fonts = PopupFonts {
        regular: f,
        bold: c.font_weight(px(14), 600),
        small: f_sm,
        tiny: c.font(px(11), false),
    };
    paint_mon_layout_with_fonts(c, m, at, px, fonts, st, pal, hits_out);
}

#[allow(clippy::too_many_arguments)]
pub(super) fn paint_mon_layout_with_fonts(
    c: &Canvas,
    m: &MonLayout,
    at: POINT,
    px: &dyn Fn(i32) -> i32,
    fonts: PopupFonts,
    st: &State,
    pal: &Pal,
    hits_out: &mut Vec<(MonAction, RECT)>,
) {
    let pick_font = |mf: MonFont| fonts.pick(mf);
    let f_sm = fonts.small;
    let (dx, dy) = (at.x, at.y);
    let glass = c.is_glass();
    if !glass {
        let r = rect(dx, dy, dx + m.size.0, dy + m.size.1);
        c.round(&r, m.radius, Some(rgb(pal.pop_bg)), None);
    }
    for elem in &m.elems {
        match elem {
            MonElem::Fill { r: er, radius, fill, outline } => {
                if glass {
                    let fa = if *fill == Some(pal.tag_host_bg) {
                        if theme::light() { (0x000000, 0.065) } else { (0xffffff, 0.10) }
                    } else if *fill == Some(pal.tag_temp_bg) {
                        if theme::light() { (0x6d47d9, 0.12) } else { (0x9c82ff, 0.20) }
                    } else if *fill == Some(pal.tag_auto_bg) {
                        if theme::light() { (0x28b44c, 0.13) } else { (0x30d158, 0.18) }
                    } else if *fill == Some(pal.red_tint) {
                        if theme::light() { (0xe0352b, 0.13) } else { (0xff453a, 0.20) }
                    } else {
                        (fill.unwrap_or(0), 0.72)
                    };
                    c.round_alpha(
                        &moved(er, dx, dy),
                        *radius,
                        fill.map(|_| (rgb(fa.0), fa.1)),
                        outline.map(|(col, w)| (rgb(col), 0.55, w)),
                    );
                } else {
                    c.round(&moved(er, dx, dy), *radius, fill.map(rgb), outline.map(|(col, w)| (rgb(col), w)));
                }
            }
            MonElem::Radio { cx, cy, r: cr, active } => {
                let ring = if *active { pal.radio_on } else { pal.radio_off };
                c.circle(dx + cx, dy + cy, *cr, None, Some((rgb(ring), px(2).max(1))));
                if *active {
                    c.circle(dx + cx, dy + cy, px(2).max(2), Some(rgb(pal.radio_on)), None);
                }
            }
            MonElem::PlusIcon { cx, cy, half, color } => {
                let (x, y, h) = ((dx + cx) as f32, (dy + cy) as f32, *half as f32);
                let sw = (px(16) as f32 / 16.0) * 1.6;
                c.lines(&[(x - h, y), (x + h, y)], sw, rgb(*color));
                c.lines(&[(x, y - h), (x, y + h)], sw, rgb(*color));
            }
            MonElem::ActionIcon { cx, cy, kind, color } => {
                paint_action_icon(c, px, dx + cx, dy + cy, *kind, *color);
            }
            MonElem::Line { l, r: lr, y } => {
                if glass {
                    c.fill_alpha(&rect(dx + l, dy + y, dx + lr, dy + y + 1), rgb(pal.glass_sep.0), pal.glass_sep.1);
                } else {
                    c.fill(&rect(dx + l, dy + y, dx + lr, dy + y + 1), rgb(pal.sep));
                }
            }
            MonElem::Text { r: tr_, text, color, center, font } => {
                c.text(&moved(tr_, dx, dy), text, pick_font(*font), rgb(*color), *center);
            }
            MonElem::Button { r: br, radius, text, action, style, active, disabled, font } => {
                let dr = moved(br, dx, dy);
                let idx = hits_out.len();
                let hot = !*disabled && st.mon_hover == Some(idx);
                let down = hot && st.mon_pressed == Some(idx);
                let text_col = if glass {
                    match style {
                        BtnStyle::Row => {
                            if hot {
                                c.round_alpha(&dr, *radius, Some((rgb(pal.glass_hover.0), pal.glass_hover.1)), None);
                            }
                            pal.text
                        }
                        BtnStyle::Chip => {
                            if *active {
                                let bg = match (hot, down) {
                                    (_, true) => pal.chip_on_down,
                                    (true, false) => pal.chip_on_hover,
                                    _ => pal.chip_on,
                                };
                                c.round_alpha(&dr, *radius, Some((rgb(bg), 0.94)), None);
                                pal.chip_on_fg
                            } else {
                                let (col, a) = if hot { pal.glass_chip_hover } else { pal.glass_chip_bg };
                                c.round_alpha(&dr, *radius, Some((rgb(col), a)), None);
                                pal.text
                            }
                        }
                        BtnStyle::Ghost => {
                            if hot {
                                c.round_alpha(&dr, *radius, Some((rgb(pal.glass_hover.0), pal.glass_hover.1)), None);
                            }
                            if hot { pal.text } else { pal.text2 }
                        }
                        BtnStyle::SubtleIcon => {
                            let (col, a) = if down {
                                if theme::light() { (0x000000, 0.14) } else { (0xffffff, 0.21) }
                            } else if hot {
                                pal.glass_chip_hover
                            } else {
                                pal.glass_chip_bg
                            };
                            let rim = if theme::light() {
                                (rgb(0x000000), if hot { 0.10 } else { 0.06 }, 1)
                            } else {
                                (rgb(0xffffff), if hot { 0.14 } else { 0.08 }, 1)
                            };
                            c.round_alpha(&dr, *radius, Some((rgb(col), a)), Some(rim));
                            if hot { pal.text } else { pal.text2 }
                        }
                        BtnStyle::Primary => {
                            if *disabled {
                                c.round_alpha(&dr, *radius, Some((rgb(pal.primary), 0.35)), None);
                                pal.text2
                            } else {
                                let bg = match (hot, down) {
                                    (_, true) => pal.primary_down,
                                    (true, false) => pal.primary_hover,
                                    _ => pal.primary,
                                };
                                c.round_alpha(&dr, *radius, Some((rgb(bg), 0.95)), None);
                                0xffffff
                            }
                        }
                        BtnStyle::Danger => {
                            let (col, a) = match (hot, down) {
                                (_, true) => pal.glass_disc_down,
                                (true, false) => pal.glass_disc_hover,
                                _ => pal.glass_disc_bg,
                            };
                            c.round_alpha(&dr, *radius, Some((rgb(col), a)), None);
                            if hot { 0xffffff } else { pal.red_fg }
                        }
                    }
                } else {
                    let (fill, tc): (Option<u32>, u32) = match style {
                        BtnStyle::Row => (if hot { Some(pal.hover) } else { None }, pal.text),
                        BtnStyle::Chip => {
                            let bg = match (*active, hot, down) {
                                (true, _, true) => pal.chip_on_down,
                                (true, true, _) => pal.chip_on_hover,
                                (true, false, _) => pal.chip_on,
                                (false, true, _) => pal.chip_hover,
                                (false, false, _) => pal.chip_bg,
                            };
                            (Some(bg), if *active { pal.chip_on_fg } else { pal.text })
                        }
                        BtnStyle::Ghost => {
                            let bg = if hot { Some(pal.hover) } else { None };
                            let tc = if hot { pal.text } else { pal.text2 };
                            (bg, tc)
                        }
                        BtnStyle::SubtleIcon => {
                            let bg = match (hot, down) {
                                (_, true) => pal.down,
                                (true, false) => pal.chip_hover,
                                _ => pal.chip_bg,
                            };
                            (Some(bg), if hot { pal.text } else { pal.text2 })
                        }
                        BtnStyle::Primary => {
                            if *disabled {
                                (Some(mix(pal.pop_bg, pal.primary, 0.40)), mix(pal.pop_bg, 0xffffff, 0.45))
                            } else {
                                let bg = match (hot, down) {
                                    (_, true) => pal.primary_down,
                                    (true, false) => pal.primary_hover,
                                    _ => pal.primary,
                                };
                                (Some(bg), 0xffffff)
                            }
                        }
                        BtnStyle::Danger => {
                            let bg = match (hot, down) {
                                (_, true) => pal.danger_down,
                                (true, false) => pal.danger_hover,
                                _ => pal.danger_bg,
                            };
                            (Some(bg), pal.red_fg)
                        }
                    };
                    if fill.is_some() {
                        let outline = if (matches!(style, BtnStyle::Chip) && !*active)
                            || matches!(style, BtnStyle::SubtleIcon)
                        {
                            Some((rgb(pal.chip_edge), 1))
                        } else {
                            None
                        };
                        c.round(&dr, *radius, fill.map(rgb), outline);
                    }
                    tc
                };
                if !text.is_empty() {
                    c.text(&dr, text, pick_font(*font), rgb(text_col), true);
                }
                if matches!(style, BtnStyle::SubtleIcon) && matches!(action, MonAction::Detach(..)) {
                    paint_action_icon(c, px, (dr.left + dr.right) / 2, (dr.top + dr.bottom) / 2, ActionIconKind::Popout, text_col);
                }
                if !*disabled {
                    hits_out.push((action.clone(), dr));
                }
            }
            MonElem::Input { r: ir, text, field } => {
                let dr = moved(ir, dx, dy);
                let focused = st.mon_field == Some(*field);
                if glass {
                    let (bg, bga) = if focused { pal.glass_input_focus } else { pal.glass_input_bg };
                    let rim = if focused { (rgb(pal.primary), 0.90, 1) } else { (rgb(pal.glass_input_edge.0), pal.glass_input_edge.1, 1) };
                    if focused {
                        c.round_alpha(&rect(dr.left - 2, dr.top - 2, dr.right + 2, dr.bottom + 2), px(10), None, Some((rgb(pal.primary), 0.25, 2)));
                    }
                    c.round_alpha(&dr, px(8), Some((rgb(bg), bga)), Some(rim));
                } else {
                    let bg = if focused { pal.input_focus } else { pal.input_bg };
                    let outline = if focused { (pal.primary, 1) } else { (pal.input_edge, 1) };
                    if focused {
                        c.round(
                            &rect(dr.left - 2, dr.top - 2, dr.right + 2, dr.bottom + 2),
                            px(10),
                            None,
                            Some((rgb(mix(pal.pop_bg, pal.primary, 0.25)), 2)),
                        );
                    }
                    c.round(&dr, px(8), Some(rgb(bg)), Some((rgb(outline.0), outline.1)));
                }
                let shown = if focused { format!("{text}|") } else { text.clone() };
                c.text(&dr, &shown, f_sm, rgb(pal.text), true);
                hits_out.push((MonAction::FocusField(*field), dr));
            }
        }
    }
}
