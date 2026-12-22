//! The title bar's menus when the host is a Mac. They look like the Windows
//! ones but offer what a Mac has: its displays and windows, the privacy
//! screen, Mac shortcuts and Force Quit; no virtual displays, display scale
//! or Ctrl+Alt+Del. The Windows menus are left as they are.
//!
//! Text stays in words ("Command", not "⌘"): Microsoft YaHei UI has no Mac
//! key symbols.

use super::*;
use crate::mac_keys::{self, SHORTCUTS};

fn display_name(n: usize, primary: bool) -> String {
    if primary {
        if is_en() {
            format!("Primary {n}")
        } else {
            format!("主屏 {n}")
        }
    } else if is_en() {
        format!("Display {n}")
    } else {
        format!("屏幕 {n}")
    }
}

/// Tooltips that differ from a Windows host's.
pub(super) fn tip(part: Part, look: &Look) -> Option<String> {
    match part {
        Part::Monitor if !window::detached() => {
            let (current, count) = window::monitors();
            (count > 0).then(|| {
                if is_en() {
                    format!("Display {}/{count} (switch, pull windows)", current + 1)
                } else {
                    format!("屏幕 {}/{count}（切屏、拉窗口）", current + 1)
                }
            })
        }
        Part::More if window::detached() => {
            Some(tr("更多：Mac 快捷键、终端、指南", "More: Mac shortcuts, terminal, guide").into())
        }
        Part::More => {
            let base = tr("更多：隐私屏、锁屏、Mac 快捷键、终端", "More: privacy screen, auto-lock, Mac shortcuts, terminal");
            Some(if !look.privacy_screen {
                base.into()
            } else if is_en() {
                format!("Privacy screen ON · {base}")
            } else {
                format!("隐私屏已开启 · {base}")
            })
        }
        _ => None,
    }
}

/// 显示器: the Mac's displays, and its windows on the others to pull over.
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
    _st: &State,
    look: &Look,
    pal: &Pal,
) -> MonLayout {
    let (f, f_sm) = (fonts.regular, fonts.small);
    let pad = px(8);
    let is_detached = window::detached();
    let names: Vec<String> =
        look.monitor_list.iter().enumerate().map(|(i, m)| display_name(i + 1, m.primary)).collect();
    let specs: Vec<String> = look.monitor_list.iter().map(|m| format!("{}×{} · {}Hz", m.width, m.height, m.hz)).collect();
    let mut need_w = if is_detached { px(320) } else { px(340) };
    for (name, spec) in names.iter().zip(&specs) {
        need_w = need_w.max(pad * 2 + px(33) + c.text_width(name, f) + px(16) + c.text_width(spec, f_sm) + px(8));
    }
    let w = need_w.min(px(450));
    let mut elems = Vec::new();
    let mut y = pad;

    let mh_h = px(26);
    elems.push(MonElem::Text {
        r: rect(pad + px(8), y, w - pad - px(8), y + mh_h),
        text: tr("显示器", "Displays").into(),
        color: pal.text3,
        center: false,
        font: MonFont::Small,
    });
    y += mh_h;

    if names.is_empty() {
        elems.push(MonElem::Text {
            r: rect(pad + px(10), y, w - pad - px(10), y + px(28)),
            text: tr("当前没有可用屏幕", "No displays available").into(),
            color: pal.text2,
            center: false,
            font: MonFont::Regular,
        });
        y += px(30);
    }
    for (idx, (name, spec)) in names.iter().zip(specs).enumerate() {
        let rh = px(34);
        let active = idx == look.monitor_idx;
        // The privacy screen covers every display of a Mac, so switching
        // stays allowed while it is on.
        elems.push(MonElem::Button {
            r: rect(pad, y, w - pad, y + rh),
            radius: px(8),
            text: String::new(),
            action: MonAction::SelectMonitor(idx, look.monitor_list[idx].id.clone()),
            style: BtnStyle::Row,
            active: false,
            disabled: false,
            font: MonFont::Regular,
        });
        elems.push(MonElem::Radio { cx: pad + px(16), cy: y + rh / 2, r: px(6), active });
        let name_l = pad + px(33);
        let name_w = c.text_width(name, f);
        elems.push(MonElem::Text {
            r: rect(name_l, y, name_l + name_w + 2, y + rh),
            text: name.clone(),
            color: pal.text,
            center: false,
            font: MonFont::Regular,
        });
        let spec_l = name_l + name_w + px(8);
        elems.push(MonElem::Text {
            r: rect(spec_l, y, (w - pad - px(8)).max(spec_l), y + rh),
            text: spec,
            color: pal.text2,
            center: false,
            font: MonFont::Small,
        });
        y += rh;
    }

    // Windows on the other displays: click one to pull it onto this display.
    append_other_windows(c, fonts, &mut elems, px, pal, pad, w, &mut y, look, &names, is_detached);

    y += px(4);
    elems.push(MonElem::Text {
        r: rect(pad + px(10), y, w - pad - px(10), y + px(18)),
        text: tr("Ctrl+Alt+Shift+→ 切到下一块", "Ctrl+Alt+Shift+→ Next display").into(),
        color: pal.text3,
        center: false,
        font: MonFont::Tiny,
    });
    y += px(20);
    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

/// ···: privacy screen, game mouse, Mac shortcuts, Force Quit, terminal, guide.
pub(super) fn more_menu_layout_with_dc(
    c: &Canvas,
    fonts: PopupFonts,
    px: &dyn Fn(i32) -> i32,
    st: &State,
    look: &Look,
    pal: &Pal,
) -> MonLayout {
    if st.more_guide {
        return guide_layout(c, fonts, px, pal);
    }
    if st.more_mac_keys {
        return keys_layout(c, fonts, px, pal);
    }
    let (f, f_xs) = (fonts.regular, fonts.tiny);
    let pad = px(6);
    let game_mouse = window::viewer_hotkeys().get(crate::hotkeys::Action::GameMouse).map(|h| h.to_string());
    let mut items: Vec<(ActionIconKind, &str, Option<&str>, MonAction)> = Vec::new();
    if look.input {
        items.push((
            ActionIconKind::GameMouse,
            tr("游戏鼠标", "Game mouse"),
            game_mouse.as_deref(),
            MonAction::MoreGameMouse,
        ));
        items.push((ActionIconKind::SendSas, tr("Mac 快捷键", "Mac shortcuts"), Some(tr("切换应用等 ›", "App switcher… ›")), MonAction::MoreOpenMacKeys));
        items.push((ActionIconKind::ForceQuit, tr("强制退出应用", "Force Quit"), Some(mac_keys::FORCE_QUIT_PC), MonAction::MoreSendSas));
    }
    items.push((ActionIconKind::Terminal, tr("打开远程终端", "Open remote terminal"), Some("zsh"), MonAction::MoreTerminal));
    items.push((ActionIconKind::Guide, tr("使用指南", "User guide"), Some(tr("按键对应 ›", "Key map ›")), MonAction::MoreOpenGuide));

    let is_detached = window::detached();
    let mut need_w = if look.input && !is_detached { px(286) } else { px(236) };
    for (_, title, hint, _) in &items {
        let hint_w = hint.map_or(0, |h| px(16) + c.text_width(h, f_xs));
        need_w = need_w.max(pad * 2 + px(36) + c.text_width(title, f) + hint_w + px(14));
    }
    let w = need_w.min(px(340));
    let mut elems = Vec::new();
    let mut y = pad;

    // The privacy screen: as on Windows, but the Mac covers its own displays.
    if look.input && !is_detached {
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
            tr("断开后先锁屏再移除遮挡", "Locks the Mac before uncovering it"),
            tr("开启后，Mac 屏幕被遮挡且本机键鼠失效", "Covers the Mac's screens and blocks its input"),
            tr("连接此 Mac 时自动开启", "Auto-enable on connect"),
            tr("断开后自动锁屏", "Auto-lock on disconnect"),
        );
    }

    append_more_rows(c, fonts, &mut elems, px, pal, pad, w, &mut y, items);
    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

/// ··· › Mac 快捷键: click one to send it; the keys to type it here beside it.
fn keys_layout(c: &Canvas, fonts: PopupFonts, px: &dyn Fn(i32) -> i32, pal: &Pal) -> MonLayout {
    let (f_sm, f_xs) = (fonts.small, fonts.tiny);
    let pad = px(6);
    let note = tr("点按发送到 Mac；右侧是本机键盘的按法", "Click to send; right: the same keys here");
    let mut need_w = px(300).max(pad * 2 + px(24) + c.text_width(note, f_xs));
    for k in SHORTCUTS {
        need_w = need_w.max(pad * 2 + px(16) + c.text_width(k.label(), f_sm) + px(24) + c.text_width(k.pc, f_xs) + px(20));
    }
    let w = need_w.min(px(380));
    let mut elems = Vec::new();
    let mut y = pad;
    sub_header(&mut elems, px, pal, pad, w, &mut y, tr("Mac 快捷键", "Mac shortcuts"), MonAction::MoreBackFromMacKeys);
    section_heading(&mut elems, px, pal, pad, w, &mut y, note);
    let rh = px(30);
    for (i, k) in SHORTCUTS.iter().enumerate() {
        elems.push(MonElem::Button {
            r: rect(pad, y, w - pad, y + rh),
            radius: px(8),
            text: String::new(),
            action: MonAction::SendMacShortcut(i),
            style: BtnStyle::Row,
            active: false,
            disabled: false,
            font: MonFont::Small,
        });
        key_row(c, f_xs, &mut elems, px, pal, pad, w, y, rh, k.label(), k.pc);
        y += rh;
    }
    MonLayout { size: (w, y + pad), radius: px(12), elems }
}

/// ··· › 使用指南: which key is which on the Mac, this window's shortcuts, tips.
fn guide_layout(c: &Canvas, fonts: PopupFonts, px: &dyn Fn(i32) -> i32, pal: &Pal) -> MonLayout {
    let (f_sm, f_xs) = (fonts.small, fonts.tiny);
    let pad = px(6);
    let map = mac_keys::key_map();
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
        (tr("强制退出应用", "Force Quit"), tr("Ctrl+Alt+Esc 或 End", "Ctrl+Alt+Esc or End").to_owned()),
    ];
    let tips: [&str; 3] = [
        tr("复制粘贴照常按 Ctrl+C / Ctrl+V", "Copy and paste: Ctrl+C / Ctrl+V as usual"),
        tr("全屏：点击顶部白条展开工具栏，可左右拖动", "Fullscreen: click top pill to expand, drag to move"),
        tr("切回本机：窗口模式点窗外；释放后点画面恢复", "Switch back: click outside; click canvas to resume"),
    ];
    let mut need_w = px(324);
    for (label, key) in map.iter() {
        need_w = need_w.max(pad * 2 + px(16) + c.text_width(label, f_sm) + px(16) + c.text_width(key, f_xs) + px(22));
    }
    for (label, key) in &shortcuts {
        need_w = need_w.max(pad * 2 + px(16) + c.text_width(label, f_sm) + px(16) + c.text_width(key, f_xs) + px(22));
    }
    for tip in &tips {
        need_w = need_w.max(pad * 2 + px(24) + c.text_width(tip, f_xs));
    }
    let w = need_w.min(px(380));
    let mut elems = Vec::new();
    let mut y = pad;
    sub_header(&mut elems, px, pal, pad, w, &mut y, tr("使用指南", "User guide"), MonAction::MoreBackFromGuide);

    let rh = px(28);
    section_heading(&mut elems, px, pal, pad, w, &mut y, tr("按键对应（本机 → Mac）", "Keys (here → Mac)"));
    for (pc, mac) in map {
        key_row(c, f_xs, &mut elems, px, pal, pad, w, y, rh, pc, mac);
        y += rh;
    }
    y += px(4);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y });
    y += px(8);

    section_heading(&mut elems, px, pal, pad, w, &mut y, tr("常用快捷键", "Shortcuts"));
    for (label, key) in shortcuts {
        key_row(c, f_xs, &mut elems, px, pal, pad, w, y, rh, label, &key);
        y += rh;
    }
    y += px(4);
    elems.push(MonElem::Line { l: pad + px(6), r: w - pad - px(6), y });
    y += px(8);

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

/// The card over the picture when the Mac shows no display (lid closed,
/// asleep): nothing to create, so just what to do.
pub(super) fn no_display_card_layout(px: &dyn Fn(i32) -> i32, _look: &Look, pal: &Pal) -> MonLayout {
    let w = px(352);
    let pad = px(22);
    let mut elems = Vec::new();
    let mut y = pad;
    elems.push(MonElem::Text {
        r: rect(pad, y, w - pad, y + px(22)),
        text: tr("对方 Mac 没有可用显示器", "No display available on the Mac").into(),
        color: pal.text,
        center: true,
        font: MonFont::Bold,
    });
    y += px(26);
    elems.push(MonElem::Text {
        r: rect(pad, y, w - pad, y + px(18)),
        text: tr("唤醒 Mac 或接上显示器后即可远程查看", "Wake the Mac or connect a display to continue").into(),
        color: pal.text2,
        center: true,
        font: MonFont::Small,
    });
    y += px(22);
    MonLayout { size: (w, y + pad), radius: px(14), elems }
}
