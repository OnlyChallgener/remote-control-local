use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

use windows::Win32::{
    Foundation::{HWND, LPARAM, POINT, RECT},
    UI::WindowsAndMessaging::{SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER},
};

use super::actions::{mon_hit_at, run_mon_action, slider_at, slider_vol};
use super::*;
use crate::{
    gdi::{Canvas, rect, rgb},
    i18n::tr,
    proto::{MonitorDesc, WindowDesc},
};

#[test]
fn local_view_modes_are_separate_from_resolution_and_disabled_before_the_first_frame() {
    use crate::view_scale::ViewMode;

    for dpi in [96, 144, 192] {
        let px = |v| (v * dpi + 48) / 96;
        let mut canvas = Canvas::offscreen(1, 1, rgb(PAL_DARK.pop_bg));
        let f = canvas.font(px(13), false);
        let menu = menu_layout_with_dc(&canvas, f, &px, true);
        let old = menu_layout_with_dc(&canvas, f, &px, false);
        let modes: Vec<_> = menu
            .chips
            .iter()
            .filter_map(|(chip, text, r)| match chip {
                Chip::View(mode) => Some((*mode, text, *r)),
                _ => None,
            })
            .collect();
        let first_res = menu.chips.iter().find(|(chip, _, _)| matches!(chip, Chip::Res(_))).unwrap();
        assert_eq!(
            modes.iter().map(|(mode, _, _)| *mode).collect::<Vec<_>>(),
            [ViewMode::Fit, ViewMode::Native, ViewMode::Integer],
        );
        assert!(modes.iter().all(|(_, _, r)| r.top == modes[0].2.top && r.bottom <= first_res.2.top));
        assert!(modes.windows(2).all(|pair| pair[1].2.left - pair[0].2.right == px(6)));
        assert!(modes.last().unwrap().2.right <= menu.size.0 - px(16));
        for (_, text, r) in &modes {
            let text_w = canvas.text_width(text, f);
            assert!(text_w > 0);
            assert_eq!(r.right - r.left, text_w + px(22));
            assert_eq!(r.bottom - r.top, first_res.2.bottom - first_res.2.top);
        }
        assert_eq!(menu.chips.len(), old.chips.len() + modes.len());
        for ((chip, text, r), (old_chip, old_text, old_r)) in menu.chips.iter().skip(3).zip(&old.chips) {
            assert_eq!((chip, text), (old_chip, old_text));
            assert_eq!(r.top - old_r.top, px(MENU_ROW));
            assert_eq!(r.right - r.left, old_r.right - old_r.left);
            assert_eq!(r.bottom - r.top, old_r.bottom - old_r.top);
        }
        eprintln!(
            "{} DPI, {:?}: popup {}×{}, scaling chip widths {:?}, gap {} px",
            dpi,
            crate::i18n::lang(),
            menu.size.0,
            menu.size.1,
            modes.iter().map(|(_, _, r)| r.right - r.left).collect::<Vec<_>>(),
            px(6),
        );
    }
    let menu = menu_layout(&|v| v);

    let st = test_state();
    let mut canvas = Canvas::offscreen(menu.size.0, menu.size.1, rgb(PAL_DARK.pop_bg));
    let font = canvas.font(13, false);
    let (hits, _) = paint_menu(&canvas, &menu, POINT::default(), &|v| v, font, &st, &PAL_DARK);
    assert!(hits.iter().any(|(chip, _)| *chip == Chip::View(ViewMode::Fit)));
    assert!(!hits.iter().any(|(chip, _)| matches!(chip, Chip::View(ViewMode::Native | ViewMode::Integer))));
    assert!(hits.iter().any(|(chip, _)| matches!(chip, Chip::Res(_))));
}

fn test_state() -> State {
    let now = Instant::now();
    State {
        owner: HWND::default(),
        full: false,
        started: now,
        t: 1.0,
        open: true,
        last_frame: now,
        last_near: now,
        held: false,
        tip_at: None,
        hide_at: None,
        measure_dc: None,
        stats: false,
        menu: false,
        audio_menu: false,
        monitor_menu: true,
        more_menu: false,
        more_privacy: false,
        more_guide: false,
        more_mac_keys: false,
        mon_view: MonView::List,
        no_disp_create_open: false,
        mon_preset: MonPreset::Custom,
        mon_w_buf: "1920".into(),
        mon_h_buf: "1080".into(),
        mon_hz_buf: "60".into(),
        mon_field: None,
        mon_synced_dev: String::new(),
        mon_hits: Vec::new(),
        mon_closing: HashSet::new(),
        mon_hover: None,
        mon_hover_since: None,
        mon_pressed: None,
        chips: Vec::new(),
        chip_hover: None,
        chip_pressed: None,
        sliders: Vec::new(),
        slider_hover: None,
        slider_drag: None,
        hover: None,
        pressed: None,
        r_pressed: None,
        tip_shown: false,
        caption: Vec::new(),
        pop_hwnd: HWND::default(),
        tip_hwnd: HWND::default(),
        tab_hwnd: HWND::default(),
        bar_glass: false,
        pop_glass: false,
        tip_glass: false,
        last_light: false,
        last_trans: true,
        parts: Vec::new(),
        bar_screen: RECT::default(),
        panel_screen: None,
        tip_text: String::new(),
        tab_x_ratio: 0.5,
        tab_hover: false,
        tab_pressed: false,
        tab_dragging: false,
        tab_drag_start_x: 0,
        tab_drag_start_ratio: 0.5,
        collapsed_drawn: false,
        collapsed_geom: (0, 0, 0, 0),
        last_stats_bar: None,
    }
}

#[test]
fn first_show_and_hold_release_get_distinct_autohide_deadlines() {
    use super::actions::autohide_deadline;
    let mut st = test_state();
    let now = st.started;
    assert_eq!(autohide_deadline(&mut st, false, now), None);
    st.full = true;
    assert_eq!(autohide_deadline(&mut st, false, now), Some(now + FIRST_SHOW));
    let later = now + FIRST_SHOW + LINGER;
    assert_eq!(autohide_deadline(&mut st, true, later), None);
    assert_eq!(autohide_deadline(&mut st, false, later), Some(later + LINGER));
    st.open = false;
    assert_eq!(autohide_deadline(&mut st, false, later), None);
}

#[test]
fn anchored_left_centers_and_clamps_to_edges() {
    assert_eq!(anchored_left(0, 1920, 400, 0.5, 12), 760);
    assert_eq!(anchored_left(100, 1920, 400, 0.0, 12), 112);
    assert_eq!(anchored_left(100, 1920, 400, 1.0, 12), 100 + 1920 - 12 - 400);
    assert_eq!(anchored_left(0, 1920, 400, 0.25, 12), 280);
}

#[test]
fn dragged_tab_ratio_moves_linearly_and_clamps_within_margins() {
    let r = dragged_tab_ratio(0.5, 192, 1920, 68, 16);
    assert!((r - 0.6).abs() < 1e-4, "expected ~0.6, got {r}");
    let left_clamped = dragged_tab_ratio(0.5, -5000, 1920, 68, 16);
    let expected_min = (16.0 + 34.0) / 1920.0;
    assert!((left_clamped - expected_min).abs() < 1e-4);
    let right_clamped = dragged_tab_ratio(0.5, 5000, 1920, 68, 16);
    let expected_max = (1920.0 - 16.0 - 34.0) / 1920.0;
    assert!((right_clamped - expected_max).abs() < 1e-4);
}

#[test]
fn popout_buttons_align_vertically_across_physical_and_virtual_rows() {
    let st = test_state();
    let look = test_look();
    let px = |v: i32| v;
    let layout = monitor_menu_layout_inner(&px, &st, &look, &PAL_DARK, true);
    let hits = paint_hits(&layout, &st);
    let detach_xs: Vec<(i32, i32)> = hits
        .iter()
        .filter_map(|(a, r)| matches!(a, MonAction::Detach(..)).then_some((r.left, r.right)))
        .collect();
    assert_eq!(detach_xs.len(), 3, "every display row gets a pop-out button");
    assert!(detach_xs.windows(2).all(|w| w[0] == w[1]), "pop-out buttons must align in one column: {detach_xs:?}");
}

#[test]
fn private_popout_click_does_not_wait_for_grant_or_hide_for_physical_neighbors() {
    let st = test_state();
    let mut look = test_look();
    let ids = |look: &Look, supported| paint_hits(&monitor_menu_layout_inner(&|v| v, &st, look, &PAL_DARK, supported), &st)
        .into_iter().filter_map(|(a, _)| if let MonAction::Detach(id, ..) = a { Some(id) } else { None }).collect::<Vec<_>>();
    let all = ids(&look, true);
    assert_eq!(all.len(), 3);
    look.monitor_idx = 1;
    for (on, pending) in [(false, Some(true)), (true, None)] {
        look.privacy_screen = on;
        look.privacy_physical = on;
        look.privacy_pending = pending;
        assert_eq!(ids(&look, true), vec!["virt-2"]);
        assert!(ids(&look, false).is_empty());
    }
    look.privacy_screen = true;
    look.privacy_physical = true;
    look.privacy_pending = Some(false);
    assert!(ids(&look, true).is_empty());
    look.privacy_screen = false;
    look.privacy_physical = false;
    look.privacy_pending = None;
    assert_eq!(ids(&look, true), all);
}

#[test]
fn issue34_headless_owner_can_only_pop_the_other_virtual_display() {
    let st = test_state();
    let mut look = test_look();
    look.monitor_list.retain(|m| m.is_virtual);
    look.privacy_screen = true;
    look.privacy_physical = true;
    let hits = |look: &Look| paint_hits(&monitor_menu_layout_inner(&|v| v, &st, look, &PAL_DARK, true), &st)
        .into_iter().filter_map(|(a, _)| if let MonAction::Detach(id, ..) = a { Some(id) } else { None }).collect::<Vec<_>>();
    assert_eq!(hits(&look), vec![look.monitor_list[1].id.clone()]);
    look.privacy_pending = Some(false);
    assert!(hits(&look).is_empty());
    look.privacy_pending = None;
    look.monitor_list[1].is_virtual = false;
    assert!(hits(&look).is_empty());
}

#[test]
fn private_primary_switch_menu_requires_new_host_and_all_virtual_roster() {
    let st = test_state();
    let mut look = test_look();
    look.privacy_screen = true;
    look.privacy_physical = true;
    let selectable = |look: &Look| paint_hits(
        &monitor_menu_layout_inner(&|v| v, &st, look, &PAL_DARK, false), &st).iter()
        .any(|(a, _)| matches!(a, MonAction::SelectMonitor(_, id) if id == "virt-2"));
    look.private_switch = true;
    assert!(!selectable(&look)); // old mixed roster has no actionable secondary row
    look.monitor_list.retain(|m| m.is_virtual);
    look.monitor_idx = 0;
    assert!(selectable(&look));
    look.private_switch = false;
    assert!(!selectable(&look));
}

#[test]
fn persistent_virtual_display_has_no_close_control_but_temporary_neighbor_does() {
    let st = test_state();
    let look = test_look(); // virt-1 is temporary, virt-2 is persistent.
    let layout = monitor_menu_layout_inner(&|v| v, &st, &look, &PAL_DARK, false);
    let hits = paint_hits(&layout, &st);
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::CloseVirtual(id) if id == "virt-1")));
    assert!(!layout.elems.iter().any(|e| matches!(e,
        MonElem::Button { action: MonAction::CloseVirtual(id), .. } if id == "virt-2")));
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::SelectMonitor(_, id) if id == "virt-2")));
}

#[test]
fn close_hit_is_disabled_only_for_protected_screen() {
    let st = test_state();
    let mut look = test_look();
    look.monitor_list[2].kind = crate::proto::VDISP_KIND_TEMP;
    look.monitor_idx = 1;
    let px = |v: i32| v;
    for on in [false, true, false] {
        look.privacy_screen = on;
        look.privacy_physical = on;
        look.monitor_list[1].protected = on;
        let layout = monitor_menu_layout_inner(&px, &st, &look, &PAL_DARK, false);
        let hits = paint_hits(&layout, &st);
        assert_eq!(hits.iter().any(|(a, _)| matches!(a, MonAction::CloseVirtual(id) if id == "virt-1")), !on);
        assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::CloseVirtual(id) if id == "virt-2")));
        assert_eq!(hits.iter().any(|(a, _)| matches!(a, MonAction::SelectMonitor(_, id) if id == "virt-2")), !on);
    }
}

#[test]
fn closing_virtual_display_disables_only_its_close_button() {
    let mut st = test_state();
    let mut look = test_look();
    look.monitor_list[2].kind = crate::proto::VDISP_KIND_TEMP;
    let px = |v: i32| v;
    st.mon_closing.insert("virt-1".into());
    let layout = monitor_menu_layout_inner(&px, &st, &look, &PAL_DARK, false);
    let hits = paint_hits(&layout, &st);
    assert!(!hits.iter().any(|(a, _)| matches!(a, MonAction::CloseVirtual(id) if id == "virt-1")));
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::CloseVirtual(id) if id == "virt-2")));
    assert!(layout.elems.iter().any(|e| matches!(
        e,
        MonElem::Button {
            action: MonAction::CloseVirtual(id),
            style: BtnStyle::Ghost,
            disabled: true,
            text,
            ..
        } if id == "virt-1" && text == tr("关闭中", "Closing")
    )));
}

#[test]
fn mon_closing_clears_on_removal_error_and_dismiss() {
    let mut st = test_state();
    let mut look = test_look();
    st.mon_closing.insert("virt-1".into());
    st.mon_closing.insert("virt-2".into());

    // Still present with no error: both remain in-flight.
    prune_mon_closing(&mut st, &look);
    assert!(st.mon_closing.contains("virt-1"));
    assert!(st.mon_closing.contains("virt-2"));

    // Removing virt-1 from monitor_list clears only virt-1.
    look.monitor_list.retain(|m| m.id != "virt-1");
    prune_mon_closing(&mut st, &look);
    assert!(!st.mon_closing.contains("virt-1"));
    assert!(st.mon_closing.contains("virt-2"));

    // Error clears all remaining in-flight close states so user can retry.
    look.vdisplay_error = Some("close failed".into());
    prune_mon_closing(&mut st, &look);
    assert!(st.mon_closing.is_empty());

    // Dismissing the monitor menu clears in-flight close states.
    st.monitor_menu = true;
    st.mon_closing.insert("virt-2".into());
    assert!(dismiss_popup_state(&mut st));
    assert!(!st.monitor_menu);
    assert!(st.mon_closing.is_empty());
}

#[test]
fn mon_action_tip_explains_popout_and_virtual_close() {
    assert!(mon_action_tip(&MonAction::Detach("phys-1".into(), "主屏 1".into(), false)).is_some());
    assert!(mon_action_tip(&MonAction::CloseVirtual("virt-1".into())).is_some());
    assert!(mon_action_tip(&MonAction::SelectMonitor(0, "phys-1".into())).is_none());

    let mut st = test_state();
    let r = rect(280, 36, 306, 58);
    st.mon_hits = vec![
        (MonAction::SelectMonitor(0, "phys-1".into()), rect(8, 30, 340, 64)),
        (MonAction::Detach("phys-1".into(), "主屏 1".into(), false), r),
    ];
    st.mon_hover = Some(1);
    // Before delay: no tip yet.
    st.mon_hover_since = Some(Instant::now());
    assert!(due_pop_tip(&st).is_none());
    // After delay: shows tooltip anchored to the pop-out button rect.
    st.mon_hover_since = Some(Instant::now() - POP_TIP_DELAY - Duration::from_millis(20));
    let (tip_rect, tip_text) = due_pop_tip(&st).expect("popout tooltip due");
    assert_eq!((tip_rect.left, tip_rect.top, tip_rect.right, tip_rect.bottom), (r.left, r.top, r.right, r.bottom));
    assert!(!tip_text.is_empty());
    // Pressing hides the tooltip.
    st.mon_pressed = Some(1);
    assert!(due_pop_tip(&st).is_none());
    // Hovering a display selection row has no popup tooltip.
    st.mon_pressed = None;
    st.mon_hover = Some(0);
    assert!(due_pop_tip(&st).is_none());
}

#[test]
fn monitor_row_follows_its_display_across_hotplug() {
    let mut list = test_look().monitor_list;
    list.swap(0, 1);
    assert_eq!(resolve_monitor_row(&list, 0, "phys-1"), Some(1));
    list.remove(1);
    assert_eq!(resolve_monitor_row(&list, 0, "phys-1"), None);
    list[0].id.clear();
    assert_eq!(resolve_monitor_row(&list, 0, ""), Some(0));
    assert_eq!(resolve_monitor_row(&list, 1, ""), None);
}

fn test_look() -> Look {
    Look {
        tone: Tone::Good,
        badge: "局域网直连 · 3 ms".into(),
        rows: Vec::new(),
        hold: false,
        input: true,
        released: false,
        full: false,
        monitor_idx: 0,
        remembered_dpi: 0,
        remember_monitor_dpi: false,
        monitor_list: vec![
            MonitorDesc {
                name: "DISPLAY1".into(),
                id: "phys-1".into(),
                x: 0,
                y: 0,
                width: 1920,
                height: 1080,
                primary: true,
                rotation: 0,
                hz: 60,
                is_virtual: false,
                kind: 0,
                slot: 0,
                dpi_percent: 100, dpi_min_percent: 100, dpi_max_percent: 300,
                protected: false,
                is_privacy_auto: false,
            },
            MonitorDesc {
                name: "DISPLAY2".into(),
                id: "virt-1".into(),
                x: 1920,
                y: 0,
                width: 1920,
                height: 1080,
                primary: false,
                rotation: 0,
                hz: 60,
                is_virtual: true,
                kind: crate::proto::VDISP_KIND_TEMP,
                slot: 1,
                dpi_percent: 100, dpi_min_percent: 100, dpi_max_percent: 300,
                protected: false,
                is_privacy_auto: false,
            },
            MonitorDesc {
                name: "DISPLAY3".into(),
                id: "virt-2".into(),
                x: 3840,
                y: 0,
                width: 2560,
                height: 1440,
                primary: false,
                rotation: 0,
                hz: 144,
                is_virtual: true,
                kind: crate::proto::VDISP_KIND_PERSISTENT,
                slot: 2,
                dpi_percent: 100, dpi_min_percent: 100, dpi_max_percent: 300,
                protected: false,
                is_privacy_auto: false,
            },
        ],
        windows: vec![
            WindowDesc {
                hwnd: 0x2001,
                app_key: "code".into(),
                app_name: "VS Code".into(),
                title: "main.rs".into(),
                monitor: 1,
                ..Default::default()
            },
            WindowDesc {
                hwnd: 0x2002,
                app_key: "msedge".into(),
                app_name: "Edge".into(),
                title: "Docs".into(),
                monitor: 0,
                ..Default::default()
            },
        ],
        vdriver_status: crate::proto::VDRIVER_INSTALLED,
        vdriver_error: String::new(),
        vdisplay_error: None,
        privacy_screen: false,
        privacy_physical: false,
        private_switch: false,
        privacy_allowed: true,
        privacy_auto: false,
        lock_on_disconnect: false,
        privacy_overlay: true,
        remember_vdisplays: false,
        remembered_vdisplay_count: 0,
        vdisplay_memory_supported: true,
        privacy_pending: None,
        privacy_error: None,
        no_display: false,
        audio_enabled: true,
        audio_mute_host: false,
        host_mac: false,
    }
}

fn paint_hits(layout: &MonLayout, st: &State) -> Vec<(MonAction, RECT)> {
    let px = |v: i32| v;
    let mut c = Canvas::offscreen(layout.size.0 + 16, layout.size.1 + 16, rgb(PAL_DARK.pop_bg));
    let f = c.font(13, false);
    let f_sm = c.font(12, false);
    let mut hits = Vec::new();
    paint_mon_layout(&mut c, layout, POINT { x: 8, y: 8 }, &px, f, f_sm, st, &PAL_DARK, &mut hits);
    hits
}

#[test]
fn mon_hit_prefers_close_over_row() {
    let mut st = test_state();
    let mut look = test_look();
    let px = |v: i32| v;
    let layout = monitor_menu_layout(&px, &st, &look, &PAL_DARK);
    let hits = paint_hits(&layout, &st);
    let close_rect = hits
        .iter()
        .find_map(|(a, r)| matches!(a, MonAction::CloseVirtual(id) if id == "virt-1").then_some(*r))
        .expect("close button hit rect");
    st.mon_hits = hits;
    let cx = (close_rect.left + close_rect.right) / 2;
    let cy = (close_rect.top + close_rect.bottom) / 2;
    let lp = LPARAM(((cy & 0xffff) << 16) as isize | (cx & 0xffff) as isize);
    let idx = mon_hit_at(&st, lp).expect("hit");
    assert!(matches!(st.mon_hits[idx].0, MonAction::CloseVirtual(ref id) if id == "virt-1"));
    assert!(st.mon_hits.iter().any(|(a, _)| matches!(a, MonAction::ToggleRememberVdisplays)));
    assert!(st.mon_hits.iter().any(|(a, _)| matches!(a, MonAction::ToggleRememberMonitorDpi)));

    // Unsupported host disables turning remember ON, but still allows turning it OFF.
    look.vdisplay_memory_supported = false;
    look.remember_vdisplays = false;
    let hits_legacy_off = paint_hits(&monitor_menu_layout(&px, &st, &look, &PAL_DARK), &st);
    assert!(!hits_legacy_off.iter().any(|(a, _)| matches!(a, MonAction::ToggleRememberVdisplays)));
    look.remember_vdisplays = true;
    let hits_legacy_on = paint_hits(&monitor_menu_layout(&px, &st, &look, &PAL_DARK), &st);
    assert!(hits_legacy_on.iter().any(|(a, _)| matches!(a, MonAction::ToggleRememberVdisplays)));
}

#[test]
fn more_menu_exposes_privacy_and_lock_on_disconnect() {
    let mut st = test_state();
    let mut look = test_look();
    look.privacy_error = Some("privacy notice".into());
    let px = |v: i32| v;
    let mon_layout = monitor_menu_layout(&px, &st, &look, &PAL_DARK);
    let mon_hits = paint_hits(&mon_layout, &st);
    assert!(!mon_hits.iter().any(|(a, _)| matches!(a, MonAction::TogglePrivacy)));
    assert!(!texts(&mon_layout).iter().any(|t| t == "privacy notice"));

    // Level 1 More menu lists Privacy as a peer row and never shows the privacy error banner.
    let top_layout = more_menu_layout(&px, &st, &look, &PAL_DARK);
    let top_hits = paint_hits(&top_layout, &st);
    assert!(top_hits.iter().any(|(a, _)| matches!(a, MonAction::MoreOpenPrivacy)));
    assert!(top_hits.iter().any(|(a, _)| matches!(a, MonAction::MoreOpenGuide)));
    assert!(!top_hits.iter().any(|(a, _)| matches!(a, MonAction::TogglePrivacy)));
    assert!(!texts(&top_layout).iter().any(|t| t == "privacy notice"));

    // Clicking Privacy opens the dedicated Privacy subview with controls, error banner, and mode switcher.
    assert_eq!(run_mon_action(&mut st, MonAction::MoreOpenPrivacy), None);
    assert!(st.more_privacy);
    let layout = more_menu_layout(&px, &st, &look, &PAL_DARK);
    assert!(texts(&layout).iter().any(|t| t == "privacy notice"));
    let hits = paint_hits(&layout, &st);
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::MoreBackFromPrivacy)));
    let toggle_rect = hits
        .iter()
        .find_map(|(a, r)| matches!(a, MonAction::TogglePrivacy).then_some(*r))
        .expect("privacy toggle button hit rect");
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::ToggleAutoPrivacy)));
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::ToggleLockOnDisconnect)));
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::SetPrivacyMode(false))));
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::SetPrivacyMode(true))));
    let sub_texts = texts(&layout);
    assert!(sub_texts.iter().any(|t| t.contains("物理熄屏") || t.contains("Physical screen off")));
    assert!(sub_texts.iter().any(|t| t.contains("黑屏遮罩") || t.contains("Black-screen overlay")));
    st.mon_hits = hits;
    let cx = (toggle_rect.left + toggle_rect.right) / 2;
    let cy = (toggle_rect.top + toggle_rect.bottom) / 2;
    let lp = LPARAM(((cy & 0xffff) << 16) as isize | (cx & 0xffff) as isize);
    let idx = mon_hit_at(&st, lp).expect("privacy hit");
    assert_eq!(st.mon_hits[idx].0, MonAction::TogglePrivacy);

    // Active privacy screen keeps toggle & auto-enable clickable, and disables lock-on-disconnect and mode switcher.
    look.privacy_screen = true;
    let hits_on = paint_hits(&more_menu_layout(&px, &st, &look, &PAL_DARK), &st);
    assert!(hits_on.iter().any(|(a, _)| matches!(a, MonAction::TogglePrivacy)));
    assert!(hits_on.iter().any(|(a, _)| matches!(a, MonAction::ToggleAutoPrivacy)));
    assert!(!hits_on.iter().any(|(a, _)| matches!(a, MonAction::ToggleLockOnDisconnect)));
    assert!(!hits_on.iter().any(|(a, _)| matches!(a, MonAction::SetPrivacyMode(false))));
    assert!(!hits_on.iter().any(|(a, _)| matches!(a, MonAction::SetPrivacyMode(true))));

    // Disallowed state disables toggle and hides auto-enable & lock-on-disconnect rows.
    look.privacy_allowed = false;
    look.privacy_screen = false;
    let hits_denied = paint_hits(&more_menu_layout(&px, &st, &look, &PAL_DARK), &st);
    assert!(!hits_denied.iter().any(|(a, _)| matches!(a, MonAction::TogglePrivacy)));
    assert!(!hits_denied.iter().any(|(a, _)| matches!(a, MonAction::ToggleAutoPrivacy)));
    assert!(!hits_denied.iter().any(|(a, _)| matches!(a, MonAction::ToggleLockOnDisconnect)));
    assert!(hits_denied.iter().any(|(a, _)| matches!(a, MonAction::MoreBackFromPrivacy)));

    // Back returns to level 1 More menu.
    assert_eq!(run_mon_action(&mut st, MonAction::MoreBackFromPrivacy), None);
    assert!(!st.more_privacy);
}

#[test]
fn more_menu_opens_and_closes_user_guide_subview() {
    let mut st = test_state();
    let look = test_look();
    let px = |v: i32| v;

    assert_eq!(run_mon_action(&mut st, MonAction::MoreOpenGuide), None);
    assert!(st.more_guide);
    let guide = more_menu_layout(&px, &st, &look, &PAL_DARK);
    assert!(guide.size.0 >= 324 && guide.size.1 > 160);
    let hits = paint_hits(&guide, &st);
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::MoreBackFromGuide)));
    let texts: Vec<&str> = guide
        .elems
        .iter()
        .filter_map(|e| match e {
            MonElem::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert!(texts.contains(&"Ctrl+Alt+Shift+Z"));
    assert!(texts.contains(&"Ctrl+Alt+Shift+G"));
    assert!(texts.contains(&tr("长按 Esc", "Hold Esc")));
    assert!(texts.contains(&"Ctrl+Alt+Shift+Q"));
    assert!(texts.contains(&"Ctrl+Alt+End"));

    assert_eq!(run_mon_action(&mut st, MonAction::MoreBackFromGuide), None);
    assert!(!st.more_guide);
}

fn texts(layout: &MonLayout) -> Vec<String> {
    layout
        .elems
        .iter()
        .filter_map(|e| match e {
            MonElem::Text { text, .. } => Some(text.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn mac_host_menus_offer_no_virtual_displays_or_ctrl_alt_del() {
    let mut st = test_state();
    let mut look = test_look();
    look.host_mac = true;
    for m in &mut look.monitor_list {
        m.is_virtual = false;
        m.dpi_percent = 0;
        m.dpi_min_percent = 0;
        m.dpi_max_percent = 0;
    }
    let px = |v: i32| v;
    let mon = monitor_menu_layout(&px, &st, &look, &PAL_DARK);
    let hits = paint_hits(&mon, &st);
    assert_eq!(hits.iter().filter(|(a, _)| matches!(a, MonAction::SelectMonitor(..))).count(), 3);
    assert!(hits.iter().any(|(a, _)| matches!(a, MonAction::PullWindow(_))));
    assert!(!hits.iter().any(|(a, _)| matches!(
        a,
        MonAction::OpenCreate
            | MonAction::CloseVirtual(_)
            | MonAction::Detach(..)
            | MonAction::ToggleRememberVdisplays
            | MonAction::SetMonitorDpi(..)
            | MonAction::ToggleRememberMonitorDpi
    )));
    assert!(!texts(&mon).iter().any(|t| t.contains("虚拟") || t.contains("Virtual")));

    // The privacy screen of a Mac covers every display: switching stays open.
    look.privacy_screen = true;
    let hits = paint_hits(&monitor_menu_layout(&px, &st, &look, &PAL_DARK), &st);
    assert_eq!(hits.iter().filter(|(a, _)| matches!(a, MonAction::SelectMonitor(..))).count(), 3);
    look.privacy_screen = false;

    let more = more_menu_layout(&px, &st, &look, &PAL_DARK);
    let hits = paint_hits(&more, &st);
    for want in [MonAction::TogglePrivacy, MonAction::MoreOpenMacKeys, MonAction::MoreSendSas, MonAction::MoreTerminal, MonAction::MoreOpenGuide] {
        assert!(hits.iter().any(|(a, _)| *a == want), "{want:?}");
    }
    assert!(!texts(&more).iter().any(|t| t.contains("Ctrl+Alt+Del") || t.contains("PowerShell")));
    // Force Quit names the same keys here as in the shortcut list.
    assert!(texts(&more).iter().any(|t| t == crate::mac_keys::FORCE_QUIT_PC));

    assert_eq!(run_mon_action(&mut st, MonAction::MoreOpenMacKeys), None);
    let keys = more_menu_layout(&px, &st, &look, &PAL_DARK);
    let hits = paint_hits(&keys, &st);
    assert!(hits.iter().any(|(a, _)| *a == MonAction::MoreBackFromMacKeys));
    let sends = hits.iter().filter(|(a, _)| matches!(a, MonAction::SendMacShortcut(_))).count();
    assert_eq!(sends, crate::mac_keys::SHORTCUTS.len());
    assert!(texts(&keys).iter().any(|t| t == "Ctrl+Tab"));
    assert!(texts(&keys).iter().any(|t| t == crate::mac_keys::FORCE_QUIT_PC));
    assert_eq!(run_mon_action(&mut st, MonAction::MoreBackFromMacKeys), None);
    assert!(!st.more_mac_keys);

    assert_eq!(run_mon_action(&mut st, MonAction::MoreOpenGuide), None);
    let guide = texts(&more_menu_layout(&px, &st, &look, &PAL_DARK));
    assert!(guide.iter().any(|t| t == "Command"));
    assert!(guide.iter().any(|t| t == "Ctrl+Alt+Shift+G"));
    assert!(guide.iter().any(|t| t == tr("长按 Esc", "Hold Esc")));
    assert!(guide.iter().any(|t| t.starts_with(crate::mac_keys::FORCE_QUIT_PC) && t.ends_with("End")));
    // No Mac key symbols: the Windows UI font has none.
    assert!(!guide.iter().any(|t| t.contains(['⌘', '⌥', '⌃', '⇧'])));
}

#[test]
fn game_mouse_is_a_shortcut_action_only_for_interactive_sessions() {
    let st = test_state();
    let mut look = test_look();
    for mac in [false, true] {
        look.host_mac = mac;
        for input in [true, false] {
            look.input = input;
            let menu = more_menu_layout(&|v| v, &st, &look, &PAL_DARK);
            assert_eq!(texts(&menu).iter().any(|t| t == "Ctrl+Alt+Shift+G"), input);
            assert_eq!(paint_hits(&menu, &st).iter().any(|(a, _)| *a == MonAction::MoreGameMouse), input);
        }
    }
}

#[test]
fn windows_host_menus_are_unchanged_by_the_mac_ones() {
    let st = test_state();
    let look = test_look();
    let px = |v: i32| v;
    let hits = paint_hits(&monitor_menu_layout(&px, &st, &look, &PAL_DARK), &st);
    assert!(hits.iter().any(|(a, _)| *a == MonAction::OpenCreate));
    let more = more_menu_layout(&px, &st, &look, &PAL_DARK);
    assert!(!paint_hits(&more, &st).iter().any(|(a, _)| *a == MonAction::MoreOpenMacKeys));
    assert!(texts(&more).iter().any(|t| t.contains("Ctrl+Alt+Del")));
}

#[test]
fn badge_width_stays_stable_across_1_2_3_digit_latency() {
    let mut c = Canvas::offscreen(1, 1, rgb(PAL_DARK.bar_bg));
    let f = c.font(IN_CAPTION.font, false);
    let w1 = stable_badge_width(&c, "中转 · 9 ms", f);
    let w2 = stable_badge_width(&c, "中转 · 99 ms", f);
    let w3 = stable_badge_width(&c, "中转 · 100 ms", f);
    assert_eq!(w1, w2);
    assert_eq!(w2, w3);

    let f1 = stable_badge_width(&c, "8 ms", f);
    let f2 = stable_badge_width(&c, "99 ms", f);
    let f3 = stable_badge_width(&c, "100 ms", f);
    assert_eq!(f1, f2);
    assert_eq!(f2, f3);
}

#[test]
fn validate_mon_draft_accepts_portrait_and_rejects_out_of_range() {
    let mut st = test_state();
    assert!(validate_mon_draft(&st).is_none());
    st.mon_w_buf = "1080".into();
    st.mon_h_buf = "1920".into();
    st.mon_hz_buf = "120".into();
    assert!(validate_mon_draft(&st).is_none());
    st.mon_w_buf = "900".into();
    st.mon_h_buf = "720".into();
    assert!(validate_mon_draft(&st).is_some());
    st.mon_w_buf = "1920".into();
    st.mon_h_buf = "1080".into();
    st.mon_hz_buf = "300".into();
    assert!(validate_mon_draft(&st).is_some());
}

#[test]
fn audio_menu_sliders_hit_test() {
    let mut st = test_state();
    let px = |v: i32| v;
    let menu = audio_menu_layout(&px);
    assert_eq!(menu.sliders.len(), 2);
    assert_eq!(menu.sliders[0].id, SliderId::Viewer);
    assert_eq!(menu.sliders[1].id, SliderId::Host);
    assert_eq!(menu.chips.len(), 6);

    let mut c = Canvas::offscreen(menu.size.0 + 16, menu.size.1 + 16, rgb(PAL_DARK.pop_bg));
    let f = c.font(13, false);
    let (_chips, sliders) = paint_menu(&c, &menu, POINT { x: 8, y: 8 }, &px, f, &st, &PAL_DARK);
    assert_eq!(sliders.len(), 2);
    st.sliders = sliders;

    for (expected_id, sr) in &st.sliders {
        let cx = (sr.track.left + sr.track.right) / 2;
        let cy = (sr.hit.top + sr.hit.bottom) / 2;
        let lp = LPARAM(((cy & 0xffff) << 16) as isize | (cx & 0xffff) as isize);
        let (hit_id, hit_track) = slider_at(&st, lp).expect("slider hit");
        assert_eq!(hit_id, *expected_id);
        assert_eq!(hit_track.left, sr.track.left);
        assert_eq!(hit_track.right, sr.track.right);
        assert_eq!(slider_vol(&hit_track, hit_track.left), 0);
        assert_eq!(slider_vol(&hit_track, hit_track.right), 100);
    }
}

#[test]
fn monitor_menu_lists_only_other_display_windows_for_pull() {
    let st = test_state();
    let look = test_look();
    let px = |v: i32| v;
    let layout = monitor_menu_layout(&px, &st, &look, &PAL_DARK);
    let hits = paint_hits(&layout, &st);
    let pulls: Vec<u64> = hits
        .iter()
        .filter_map(|(a, _)| match a {
            MonAction::PullWindow(h) => Some(*h),
            _ => None,
        })
        .collect();
    assert_eq!(pulls, vec![0x2001]);
}

#[test]
fn fullscreen_badge_text_compacts_when_healthy() {
    let mut look = test_look();
    assert_eq!(badge_text(&look), "局域网直连 · 3 ms");
    look.full = true;
    assert_eq!(badge_text(&look), "3 ms");
    look.tone = Tone::Fair;
    assert_eq!(badge_text(&look), "局域网直连 · 3 ms");
}

#[test]
fn plan_window_op_avoids_redundant_zorder_and_repaint() {
    let r = rect(100, 40, 400, 240);

    // Visible window with unchanged bounds and no dirty content: total no-op.
    assert_eq!(
        plan_window_op(true, Some(r), r, false),
        WindowOp { pre_bounds: false, show_top: false, reposition: None, paint: false }
    );

    // Visible window with unchanged bounds and dirty content: repaint only, no SetWindowPos.
    assert_eq!(
        plan_window_op(true, Some(r), r, true),
        WindowOp { pre_bounds: false, show_top: false, reposition: None, paint: true }
    );

    // Visible window translated only: move with SWP_NOZORDER | SWP_NOSIZE, skip repaint.
    let moved = rect(120, 40, 420, 240);
    assert_eq!(
        plan_window_op(true, Some(r), moved, false),
        WindowOp {
            pre_bounds: false,
            show_top: false,
            reposition: Some(SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOSIZE),
            paint: false,
        }
    );

    // Visible window resized: reposition with SWP_NOZORDER | SWP_NOMOVE, force repaint.
    let resized = rect(100, 40, 420, 280);
    assert_eq!(
        plan_window_op(true, Some(r), resized, false),
        WindowOp {
            pre_bounds: false,
            show_top: false,
            reposition: Some(SWP_NOACTIVATE | SWP_NOZORDER | SWP_NOMOVE),
            paint: true,
        }
    );

    // Hidden window becoming visible with new size: apply bounds while hidden first, then show + paint.
    assert_eq!(
        plan_window_op(false, Some(r), resized, false),
        WindowOp { pre_bounds: true, show_top: true, reposition: None, paint: true }
    );

    // Hidden window becoming visible at same bounds: show once + paint without extra pre_bounds.
    assert_eq!(
        plan_window_op(false, Some(r), r, false),
        WindowOp { pre_bounds: false, show_top: true, reposition: None, paint: true }
    );
}

#[test]
fn mac_host_monitor_menu_uses_primary_flag_for_labels() {
    let st = test_state();
    let mut look = test_look();
    look.host_mac = true;
    look.monitor_list.truncate(2);
    look.monitor_list[0].is_virtual = false;
    look.monitor_list[0].primary = false;
    look.monitor_list[1].is_virtual = false;
    look.monitor_list[1].primary = true;
    let px = |v: i32| v;
    let layout = mac_host::monitor_menu_layout(&px, &st, &look, &PAL_DARK);
    let labels = texts(&layout);
    assert!(labels.iter().any(|t| t == tr("屏幕 1", "Display 1")), "labels: {labels:?}");
    assert!(labels.iter().any(|t| t == tr("主屏 2", "Primary 2")), "labels: {labels:?}");
    assert!(!labels.iter().any(|t| t == tr("主屏 1", "Primary 1")), "labels: {labels:?}");
}
