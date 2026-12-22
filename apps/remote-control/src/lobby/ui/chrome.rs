use super::*;

/// What every popup menu does once a frame, from its first line: the light
/// along its top edge, the wide part of the demo's `--sh-md` (the popup
/// shadow is the near part only: a wide blur breaks on a small tooltip),
/// and the demo's `pop` as it opens (from 90 % and 6 points up, out of its
/// top right corner; out of the bottom when it opened upwards), on the
/// spring-soft curve.
pub(super) fn chrome_menu_motion(ui: &egui::Ui) {
    let ctx = ui.ctx();
    let layer = ui.layer_id();
    let key = Id::new(("chrome-menu", layer.id));
    let pass = ctx.cumulative_pass_nr();
    if ctx.data(|d| d.get_temp::<u64>(key)) == Some(pass) {
        return;
    }
    ctx.data_mut(|d| d.insert_temp(key, pass));
    let Some(st) = egui::AreaState::load(ctx, layer.id) else { return };
    let frame = if st.size.is_some() { st.rect() } else { ui.max_rect().expand(6.0) };
    ctx.layer_painter(layer).add(chrome_top_light(frame, 16.0, pal().btn_rim));
    let t = st.last_became_visible_at.map_or(1.0, |t0| ((ctx.input(|i| i.time) - t0) / 0.38) as f32);
    let p = chrome_spring_soft(t.clamp(0.0, 1.0));
    // Under every foreground layer, so under the menu.
    let shade = egui::LayerId::new(Order::Middle, Id::new(("chrome-menu-shade", layer.id)));
    let (rect, color) = if theme::light() {
        (frame.shrink(10.0).translate(vec2(0.0, 18.0)), rgba(0x282c36, 0.26))
    } else {
        (frame.shrink(8.0).translate(vec2(0.0, 18.0)), rgba(0x000000, 0.6))
    };
    ctx.layer_painter(shade).add(chrome_shadow(rect, 16.0, 92.0, color.gamma_multiply(p.clamp(0.0, 1.0))));
    if t >= 1.0 {
        ctx.set_transform_layer(layer, egui::emath::TSTransform::IDENTITY);
        ctx.set_transform_layer(shade, egui::emath::TSTransform::IDENTITY);
        return;
    }
    ctx.request_repaint();
    let up = ctx.input(|i| i.pointer.press_origin()).is_some_and(|o| frame.bottom() <= o.y + 1.0);
    let origin = if up { frame.right_bottom() } else { frame.right_top() };
    let s = 0.9 + 0.1 * p;
    let dy = if up { 6.0 } else { -6.0 } * (1.0 - p);
    let lift = egui::emath::TSTransform::new(origin.to_vec2() * (1.0 - s) + vec2(0.0, dy), s);
    ctx.set_transform_layer(layer, lift);
    ctx.set_transform_layer(shade, lift);
}

// ---- The window's shell: title bar, motion curves, small painting helpers ----

/// CSS `cubic-bezier(x1, y1, x2, y2)` at progress `t` (0..1); the result
/// may pass 1 for the springy curves.
pub(super) fn chrome_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let bez = |a: f32, b: f32, s: f32| 3.0 * a * s * (1.0 - s) * (1.0 - s) + 3.0 * b * s * s * (1.0 - s) + s * s * s;
    // Solve x(s) = t by Newton, then bisection where the slope is flat.
    let mut s = t;
    for _ in 0..8 {
        let x = bez(x1, x2, s) - t;
        let dx = 3.0 * x1 * (1.0 - s) * (1.0 - s) + 6.0 * (x2 - x1) * s * (1.0 - s) + 3.0 * (1.0 - x2) * s * s;
        if x.abs() < 1e-5 {
            return bez(y1, y2, s);
        }
        if dx.abs() < 1e-6 {
            break;
        }
        s = (s - x / dx).clamp(0.0, 1.0);
    }
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    s = t;
    for _ in 0..24 {
        let x = bez(x1, x2, s);
        if (x - t).abs() < 1e-5 {
            break;
        }
        if x < t {
            lo = s;
        } else {
            hi = s;
        }
        s = 0.5 * (lo + hi);
    }
    bez(y1, y2, s)
}

/// CSS `ease`.
pub(super) fn chrome_ease(t: f32) -> f32 {
    chrome_bezier(0.25, 0.1, 0.25, 1.0, t)
}
/// The demo's `--ease` and `--spring` (`desktop.css` `:root`).
pub(super) fn chrome_ease_demo(t: f32) -> f32 {
    chrome_bezier(0.2, 0.8, 0.2, 1.0, t)
}
pub(super) fn chrome_spring(t: f32) -> f32 {
    chrome_bezier(0.34, 1.56, 0.64, 1.0, t)
}
pub(super) fn chrome_ease_out(t: f32) -> f32 {
    chrome_bezier(0.16, 1.0, 0.3, 1.0, t)
}
pub(super) fn chrome_spring_soft(t: f32) -> f32 {
    chrome_bezier(0.25, 1.25, 0.4, 1.0, t)
}

/// A CSS transition: the value heads for `target` over `dur` seconds along
/// `ease`, from wherever it is when the target changes.
#[derive(Clone, Copy)]
pub(super) struct ChromeTween {
    pub(super) from: f32,
    pub(super) to: f32,
    pub(super) t0: f64,
    pub(super) dur: f32,
    pub(super) ease: fn(f32) -> f32,
}

impl ChromeTween {
    pub(super) fn at(&self, now: f64) -> f32 {
        let p = ((now - self.t0) as f32 / self.dur.max(1e-3)).clamp(0.0, 1.0);
        self.from + (self.to - self.from) * (self.ease)(p)
    }
}

pub(super) fn chrome_tween(ctx: &egui::Context, id: Id, target: f32, dur: f32, ease: fn(f32) -> f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let old = ctx.data_mut(|d| d.get_temp::<ChromeTween>(id));
    let tw = match old {
        Some(tw) if tw.to == target => tw,
        Some(tw) => ChromeTween { from: tw.at(now), to: target, t0: now, dur, ease },
        None => ChromeTween { from: target, to: target, t0: now - dur as f64, dur, ease },
    };
    if old.is_none_or(|o| o.to != target) {
        ctx.data_mut(|d| d.insert_temp(id, tw));
    }
    if now < tw.t0 + tw.dur as f64 {
        ctx.request_repaint();
    }
    tw.at(now)
}

/// `:active { transform: scale(.97) }`: quick in, springing back out.
pub(super) fn chrome_press(ctx: &egui::Context, id: Id, down: bool) -> f32 {
    chrome_tween(ctx, id.with("chrome-press"), if down { 0.97 } else { 1.0 }, if down { 0.1 } else { 0.4 }, chrome_spring)
}

/// Scales what is painted by `s` about `c`.
pub(super) fn chrome_scale_about(c: Pos2, s: f32) -> egui::emath::TSTransform {
    egui::emath::TSTransform::new(c.to_vec2() * (1.0 - s), s)
}

/// The side pane's colours that `Pal` does not have.
pub(super) fn chrome_row_hover() -> Color32 {
    if theme::light() { rgba(0x0f172a, 0.048) } else { rgba(0xffffff, 0.055) }
}
pub(super) fn chrome_accent_text() -> Color32 {
    pal().accent_text
}
pub(super) fn chrome_nav_shadow() -> Color32 {
    if theme::light() { pal().shadow } else { rgba(0x000000, 0.25) }
}

/// A blurred rounded rect, `blur` the width of its soft edge (CSS blur
/// radius × 2 looks alike). epaint's soft edge breaks into streaks at the
/// corners once it nears the rect's short side: past 60 % of it, the rect
/// grows and the edge narrows by as much, so the shadow reaches as far.
pub(super) fn chrome_shadow(rect: Rect, radius: f32, blur: f32, color: Color32) -> egui::Shape {
    let side = rect.width().min(rect.height()).max(0.0);
    let grow = ((blur - 0.6 * side) / 3.2).max(0.0);
    egui::epaint::RectShape::filled(rect.expand(grow), radius + grow, color).with_blur_width(blur - 2.0 * grow).into()
}

/// `box-shadow: inset 0 1px 0 color`: a light along the top inner edge,
/// thinning out round the corners.
pub(super) fn chrome_top_light(rect: Rect, radius: f32, color: Color32) -> egui::Shape {
    use egui::epaint::{CornerRadiusF32, PathShape, PathStroke, tessellator::path::rounded_rectangle};
    let mut points = Vec::new();
    let r = rect.shrink(0.5);
    let rad = (radius - 0.5).max(0.0);
    rounded_rectangle(&mut points, r, CornerRadiusF32::same(rad));
    let points: Vec<Pos2> = points.into_iter().filter(|q| q.y <= r.top() + rad + 0.01).collect();
    let stroke = PathStroke::new_uv(1.0, move |_, q| {
        let k = if rad <= 0.0 { 1.0 } else { ((r.top() + rad - q.y) / rad).clamp(0.0, 1.0) };
        color.gamma_multiply(k * k)
    });
    egui::Shape::Path(PathShape { points, closed: false, fill: Color32::TRANSPARENT, stroke })
}

/// The demo's `devices` icon (a screen and a phone), 16 points × `k`,
/// centred on `at`: the icon font has no such glyph.
pub(super) fn chrome_icon_devices(p: &egui::Painter, at: Pos2, k: f32, color: Color32) {
    let q = |x: f32, y: f32| at + vec2((x - 8.0) * k, (y - 8.0) * k);
    let stroke = Stroke::new(1.6 * k, color);
    p.rect_stroke(Rect::from_min_max(q(1.5, 3.0), q(10.5, 9.5)), 1.0 * k, stroke, StrokeKind::Middle);
    p.line_segment([q(4.0, 11.5) - vec2(0.8 * k, 0.0), q(8.0, 11.5) + vec2(0.8 * k, 0.0)], stroke);
    p.rect_stroke(Rect::from_min_max(q(10.0, 6.5), q(14.5, 13.5)), 0.8 * k, stroke, StrokeKind::Middle);
}

/// A status dot (`.pdot`), 7 points, with `box-shadow: 0 0 6px` in its
/// colour: a soft ring fading out over 6 points.
pub(super) fn chrome_dot(p: &egui::Painter, at: Pos2, color: Color32, glow: bool) {
    if glow {
        let rings = [(3.5, 0.42), (5.0, 0.22), (6.5, 0.09), (8.0, 0.03), (9.5, 0.0)];
        let n = 32;
        let mut mesh = egui::Mesh::default();
        for (k, (r, a)) in rings.iter().enumerate() {
            for i in 0..n {
                let ang = i as f32 / n as f32 * std::f32::consts::TAU;
                mesh.colored_vertex(at + vec2(ang.cos(), ang.sin()) * *r, color.gamma_multiply(*a));
            }
            if k > 0 {
                let (b0, b1) = ((k as u32 - 1) * n, k as u32 * n);
                for i in 0..n {
                    let j = (i + 1) % n;
                    mesh.add_triangle(b0 + i, b0 + j, b1 + i);
                    mesh.add_triangle(b0 + j, b1 + j, b1 + i);
                }
            }
        }
        p.add(mesh);
    }
    p.circle_filled(at, 3.5, color);
}

/// The slider under the side pane's page shown (`.nav-ind`): when the page
/// changes it runs to the new line, stretching on the way (`placeNavInd`).
pub(super) fn chrome_nav_ind(ui: &egui::Ui, slot: egui::layers::ShapeIdx, on: Option<Rect>, clip: Option<Rect>) {
    #[derive(Clone, Copy, Default)]
    struct Ind {
        at: f32,
        from: f32,
        h_at: f32,
        h_from: f32,
        t0: f64,
    }
    impl Ind {
        fn eval(self, now: f64) -> (f32, f32, f32, f32, bool) {
            let t = ((now - self.t0) / 0.48) as f32;
            if t >= 1.0 {
                return (self.at, self.h_at, 1.0, 1.0, false);
            }
            let p = chrome_bezier(0.3, 1.2, 0.45, 1.0, t);
            let mid = self.from + (self.at - self.from) * 0.62;
            let lerp = |a: f32, b: f32, k: f32| a + (b - a) * k;
            let h = lerp(self.h_from, self.h_at, p.clamp(0.0, 1.0));
            let (y, sx, sy) = if p <= 0.45 {
                let k = p / 0.45;
                (lerp(self.from, mid, k), lerp(1.0, 0.97, k), lerp(1.0, 1.22, k))
            } else {
                let k = (p - 0.45) / 0.55;
                (lerp(mid, self.at, k), lerp(0.97, 1.0, k), lerp(1.22, 1.0, k))
            };
            (y, h, sx, sy, true)
        }
    }
    let ctx = ui.ctx();
    let id = Id::new("chrome-nav-ind");
    let Some(on) = on else {
        ctx.data_mut(|d| d.remove_temp::<Ind>(id));
        return;
    };
    if let Some(c) = clip
        && (on.bottom() <= c.top() + 2.0 || on.top() >= c.bottom() - 2.0)
    {
        ctx.data_mut(|d| d.remove_temp::<Ind>(id));
        return;
    }
    let now = ctx.input(|i| i.time);
    let mut st = ctx.data_mut(|d| d.get_temp::<Ind>(id)).unwrap_or(Ind {
        at: f32::NAN,
        from: on.top(),
        h_at: on.height(),
        h_from: on.height(),
        t0: f64::NEG_INFINITY,
    });
    if st.at.is_nan() || (st.at - on.top()).abs() > 0.5 || (st.h_at - on.height()).abs() > 0.5 {
        st = if st.at.is_nan() {
            Ind { at: on.top(), from: on.top(), h_at: on.height(), h_from: on.height(), t0: f64::NEG_INFINITY }
        } else {
            let (cur_y, cur_h, _, _, _) = st.eval(now);
            Ind { at: on.top(), from: cur_y, h_at: on.height(), h_from: cur_h, t0: now }
        };
        ctx.data_mut(|d| d.insert_temp(id, st));
    }
    let (y, h, sx, sy, animating) = st.eval(now);
    if animating {
        ctx.request_repaint();
    }
    let mut rect = Rect::from_center_size(pos2(on.center().x, y + h / 2.0), vec2(on.width() * sx, h * sy));
    if let Some(c) = clip {
        rect = rect.intersect(c);
        if rect.height() < 4.0 {
            return;
        }
    }
    let c = pal();
    let rad: f32 = if h <= 32.0 { 9.0 } else { 10.0 };
    let shadow = chrome_shadow(rect.shrink(4.0).translate(vec2(0.0, 4.0)), (rad - 4.0).max(2.0), 28.0, chrome_nav_shadow());
    let fill = egui::Shape::rect_filled(rect, rad, c.nav_ind);
    let mut shapes = vec![shadow, fill, chrome_top_light(rect, rad, c.btn_rim)];
    if c.tinted {
        let bar_h = if h <= 32.0 { 14.0 } else { 18.0 };
        let bar = Rect::from_center_size(pos2(rect.left() + 4.5, rect.center().y), vec2(3.0, bar_h));
        shapes.push(chrome_shadow(bar, 1.5, 8.0, c.accent_glow));
        shapes.push(egui::Shape::rect_filled(bar, 1.5, c.accent));
    }
    ui.painter().set(slot, egui::Shape::Vec(shapes));
}

/// The page's scroll bar (`.sbar-track`): a thin thumb at the right edge,
/// shown while the page scrolls and gone 1.5 s after, wider and lit under
/// the pointer. Drag the thumb, or press the track to glide there. `kick`:
/// show it now (a new page).
pub(super) fn chrome_scrollbar(ui: &mut egui::Ui, out: &egui::scroll_area::ScrollAreaOutput<()>, kick: bool) {
    #[derive(Clone, Copy)]
    struct Bar {
        kicked: Option<f64>,
        offset: f32,
        drag: Option<(f32, f32)>,
        glide: Option<(f32, f32, f64)>,
    }
    let ctx = ui.ctx().clone();
    let id = out.id.with("chrome-bar");
    let now = ctx.input(|i| i.time);
    let offset = out.state.offset.y;
    let mut bar = ctx.data_mut(|d| d.get_temp::<Bar>(id)).unwrap_or(Bar { kicked: None, offset, drag: None, glide: None });
    let view = out.inner_rect;
    let max = (out.content_size.y - view.height()).max(0.0);
    let visible = out.content_size.y > view.height() + 1.0;
    let wheel = ui.rect_contains_pointer(view) && ctx.input(|i| i.smooth_scroll_delta.y != 0.0);
    if kick || wheel || (offset - bar.offset).abs() > 0.5 {
        bar.kicked = Some(now);
    }
    bar.offset = offset;
    let track = Rect::from_min_max(pos2(view.right() - 15.0, view.top() + 8.0), pos2(view.right() - 3.0, view.bottom() - 8.0));
    let h = (view.height() / out.content_size.y.max(1.0) * track.height()).max(28.0);
    let y = if max > 0.0 { offset / max * (track.height() - h) } else { 0.0 };
    let mut lit = false;
    if visible {
        let r = ui.interact(track, id, Sense::click_and_drag());
        let r = if bar.drag.is_some() { r.on_hover_cursor(egui::CursorIcon::Grabbing) } else { r };
        lit = r.hovered() || bar.drag.is_some();
        let thumb = Rect::from_min_max(pos2(track.left(), track.top() + y), pos2(track.right(), track.top() + y + h));
        if let Some(at) = ctx.input(|i| i.pointer.press_origin()).filter(|_| r.hovered() && ctx.input(|i| i.pointer.primary_pressed())) {
            if thumb.contains(at) {
                bar.drag = Some((at.y, offset));
                bar.glide = None;
            } else {
                let to = ((at.y - track.top()) / track.height()).clamp(0.0, 1.0) * max;
                bar.glide = Some((offset, to, now));
            }
            bar.kicked = Some(now);
        }
    }
    if !ctx.input(|i| i.pointer.primary_down()) {
        bar.drag = None;
    }
    let mut set = None;
    if let (Some((y0, o0)), Some(at)) = (bar.drag, ctx.input(|i| i.pointer.interact_pos())) {
        set = Some(o0 + (at.y - y0) * max / (track.height() - h).max(1.0));
    }
    if let Some((from, to, t0)) = bar.glide {
        let k = ((now - t0) / 0.4) as f32;
        if k >= 1.0 {
            set = Some(to);
            bar.glide = None;
        } else {
            set = Some(from + (to - from) * chrome_ease(k));
        }
    }
    if let Some(y) = set
        && let Some(mut st) = egui::scroll_area::State::load(&ctx, out.id)
    {
        st.offset.y = y.clamp(0.0, max);
        st.store(&ctx, out.id);
        ctx.request_repaint();
    }
    let idle = bar.kicked.is_some_and(|k| now - k > 1.5) && bar.drag.is_none();
    if let Some(k) = bar.kicked.filter(|_| !idle) {
        ctx.request_repaint_after(Duration::from_secs_f64((1.5 - (now - k)).max(0.0) + 0.01));
    }
    ctx.data_mut(|d| d.insert_temp(id, bar));
    let op = chrome_tween(&ctx, id.with("op"), (visible && (!idle || lit)) as u8 as f32, 0.3, chrome_ease);
    let bg = chrome_tween(&ctx, id.with("bg"), lit as u8 as f32, 0.2, chrome_ease);
    let w = chrome_tween(&ctx, id.with("w"), if lit { 6.0 } else { 4.0 }, 0.2, chrome_spring);
    let tone = chrome_tween(&ctx, id.with("tone"), lit as u8 as f32, 0.2, chrome_ease);
    if op > 0.0 && visible {
        let p = ui.painter();
        if bg > 0.0 {
            p.rect_filled(track, 6.0, pal().fill.gamma_multiply(bg * op));
        }
        let thumb = Rect::from_min_max(pos2(track.right() - 3.0 - w, track.top() + y), pos2(track.right() - 3.0, track.top() + y + h));
        p.rect_filled(thumb, w / 2.0, pal().text3.lerp_to_gamma(pal().text2, tone).gamma_multiply(op));
    }
}

/// A toast's icon and its colour, tuned for both the light and dark capsules.
pub(super) fn chrome_toast_tone(t: Tone) -> (char, Color32) {
    if theme::light() {
        match t {
            Tone::Ok => (ic::OK, hex(0x24a148)),
            Tone::Info => (ic::INFO, hex(0x0066d6)),
            Tone::Warn => (ic::WARN, hex(0xd97706)),
            Tone::Err => (ic::ERR, hex(0xe0352b)),
        }
    } else {
        match t {
            Tone::Ok => (ic::OK, hex(0x30d158)),
            Tone::Info => (ic::INFO, hex(0x6cb6ff)),
            Tone::Warn => (ic::WARN, hex(0xffb340)),
            Tone::Err => (ic::ERR, hex(0xff6961)),
        }
    }
}

/// A toast's close button, 24 round, bare at rest and softly lit on hover.
pub(super) fn chrome_toast_close(ui: &mut egui::Ui) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tr("关闭", "Close")));
    let ctx = ui.ctx().clone();
    let hot = chrome_tween(&ctx, r.id.with("bg"), r.hovered() as u8 as f32, 0.2, chrome_ease_demo);
    let press = chrome_press_btn(&ctx, r.id, r.is_pointer_button_down_on());
    let (hover_bg, fg_idle, fg_hot) = if theme::light() {
        (rgba(0x000000, 0.07), rgba(0x1d1d1f, 0.45), hex(0x1d1d1f))
    } else {
        (rgba(0xffffff, 0.12), rgba(0xffffff, 0.55), Color32::WHITE)
    };
    ui.with_visual_transform(chrome_scale_about(rect.center(), press), |ui| {
        let p = ui.painter();
        if hot > 0.0 {
            p.rect_filled(rect, 12.0, hover_bg.gamma_multiply(hot));
        }
        chrome_icon_close(p, rect.center(), 12.0, fg_idle.lerp_to_gamma(fg_hot, hot));
    });
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// The demo's `close` icon, `size` points square.
pub(super) fn chrome_icon_close(p: &egui::Painter, at: Pos2, size: f32, color: Color32) {
    let k = size / 16.0;
    let q = |x: f32, y: f32| at + vec2((x - 8.0) * k, (y - 8.0) * k);
    let stroke = Stroke::new(1.6 * k, color);
    // Round caps: each end half the stroke further.
    let d = vec2(0.8, 0.8) * k * std::f32::consts::FRAC_1_SQRT_2;
    p.line_segment([q(3.5, 3.5) - d, q(12.5, 12.5) + d], stroke);
    p.line_segment([q(12.5, 3.5) + vec2(d.x, -d.y), q(3.5, 12.5) - vec2(d.x, -d.y)], stroke);
}

/// `button:active { transform: scale(.93) }`.
pub(super) fn chrome_press_btn(ctx: &egui::Context, id: Id, down: bool) -> f32 {
    chrome_tween(ctx, id.with("chrome-press"), if down { 0.93 } else { 1.0 }, if down { 0.1 } else { 0.45 }, chrome_spring)
}

/// A card at the foot of the side pane (`.relays`): its title with 管理
/// sliding in while the pointer is on it, then a line per item (a dot, its
/// name, how it is).
pub(super) fn chrome_side_card(ui: &mut egui::Ui, title: &str, lines: &[(Color32, bool, String, String)], name: &str) -> egui::Response {
    let h = 10.0 + 17.4 + 4.0 + 22.0 * lines.len() as f32 + 8.0;
    let (card, r) = ui.allocate_exact_size(vec2(ui.available_width(), h), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, name));
    let ctx = ui.ctx().clone();
    let hot = r.hovered();
    let bg = chrome_tween(&ctx, r.id.with("bg"), hot as u8 as f32, 0.2, chrome_ease);
    let go_a = chrome_tween(&ctx, r.id.with("go-a"), hot as u8 as f32, 0.2, chrome_ease);
    let go_x = chrome_tween(&ctx, r.id.with("go-x"), if hot { 0.0 } else { -4.0 }, 0.3, chrome_spring);
    let press = chrome_press(&ctx, r.id, r.is_pointer_button_down_on());
    ui.with_visual_transform(chrome_scale_about(card.center(), press), |ui| {
        let p = ui.painter();
        p.rect(card, 14.0, pal().card.lerp_to_gamma(pal().fill_hover, bg), Stroke::new(1.0, pal().stroke), StrokeKind::Inside);
        p.add(chrome_top_light(card, 14.0, pal().btn_rim));
        let (x0, x1) = (card.left() + 10.0, card.right() - 10.0);
        let hy = card.top() + 10.0 + 8.7;
        p.text(pos2(x0, hy), Align2::LEFT_CENTER, title, font(12.0), pal().text2);
        if go_a > 0.0 {
            p.text(pos2(x1 + go_x, hy), Align2::RIGHT_CENTER, tr("管理", "Manage"), font(11.0), chrome_accent_text().gamma_multiply(go_a));
        }
        for (i, (dot, glow, left, right)) in lines.iter().enumerate() {
            let cy = card.top() + 10.0 + 17.4 + 4.0 + 22.0 * i as f32 + 11.0;
            chrome_dot(p, pos2(x0 + 3.5, cy), *dot, *glow);
            let rg = p.layout_no_wrap(right.clone(), font(12.0), pal().text2);
            let rw = rg.size().x;
            p.galley(pos2(x1 - rw, cy - rg.size().y / 2.0), rg, pal().text2);
            let lg = one_line(ui, left, font(12.0), pal().text, x1 - rw - 8.0 - (x0 + 15.0));
            p.galley(pos2(x0 + 15.0, cy - lg.size().y / 2.0), lg, pal().text);
        }
    });
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A convex polygon filled with a colour that varies with the position
/// (a gradient), its edge anti-aliased like egui's own fills.
pub(super) fn chrome_fill_convex(p: &egui::Painter, points: &[Pos2], color_at: impl Fn(Pos2) -> Color32) {
    let n = points.len();
    if n < 3 {
        return;
    }
    let area: f32 = (0..n).map(|i| points[i].x * points[(i + 1) % n].y - points[(i + 1) % n].x * points[i].y).sum();
    let out = if area > 0.0 { -1.0 } else { 1.0 };
    let feather = 1.0 / p.ctx().pixels_per_point();
    let mut mesh = egui::Mesh::default();
    for i in 0..n {
        let prev = points[(i + n - 1) % n];
        let cur = points[i];
        let next = points[(i + 1) % n];
        let edge_n = |a: Pos2, b: Pos2| {
            let d = (b - a).normalized();
            vec2(d.y, -d.x) * out
        };
        let n0 = edge_n(prev, cur);
        let n1 = edge_n(cur, next);
        let mut nm = (n0 + n1).normalized();
        let cos = nm.dot(n1).max(0.3);
        nm /= cos;
        let c = color_at(cur);
        mesh.colored_vertex(cur - nm * 0.5 * feather, c);
        mesh.colored_vertex(cur + nm * 0.5 * feather, Color32::TRANSPARENT);
    }
    for i in 1..n as u32 - 1 {
        mesh.add_triangle(0, 2 * i, 2 * (i + 1));
    }
    for i in 0..n as u32 {
        let j = (i + 1) % n as u32;
        mesh.add_triangle(2 * i, 2 * i + 1, 2 * j);
        mesh.add_triangle(2 * j, 2 * i + 1, 2 * j + 1);
    }
    p.add(mesh);
}

/// The app's icon (`appIconSvg` in the demo), 16 points square at `at`.
#[cfg(not(rc_local_build))]
pub(super) fn chrome_app_icon(p: &egui::Painter, at: Pos2) {
    use egui::epaint::{CornerRadiusF32, tessellator::path::rounded_rectangle};
    let r = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(at + vec2(x, y), vec2(w, h));
    let mut pts = Vec::new();
    let back = r(5.0, 1.0, 10.0, 8.5);
    rounded_rectangle(&mut pts, back, CornerRadiusF32::same(1.6));
    let (ba, bb) = (hex(0xb5d2f2), hex(0x7da6d8));
    chrome_fill_convex(p, &pts, |q| {
        let t = (((q.x - back.left()) / back.width() + (q.y - back.top()) / back.height()) / 2.0).clamp(0.0, 1.0);
        ba.lerp_to_gamma(bb, t)
    });
    p.rect_filled(r(6.0, 3.5, 8.0, 4.8), 0.7, Color32::from_white_alpha(97));

    let body = r(0.5, 5.0, 11.5, 10.0);
    pts.clear();
    rounded_rectangle(&mut pts, body, CornerRadiusF32::same(1.8));
    let (a, b) = (hex(0x4c76ad), hex(0x2e5180));
    chrome_fill_convex(p, &pts, |q| {
        let t = (((q.x - body.left()) / body.width() + (q.y - body.top()) / body.height()) / 2.0).clamp(0.0, 1.0);
        a.lerp_to_gamma(b, t)
    });
    p.rect_filled(r(2.0, 6.1, 2.2, 1.0), 0.5, hex(0x9ec8f7));
    p.rect_filled(r(1.7, 8.0, 9.1, 5.8), 0.8, hex(0x1f375b).gamma_multiply(0.78));

    // The pixel pointer: outline, white fill, and cool shade pixel.
    for (x, y, w) in [
        (10, 8, 1), (10, 9, 2), (10, 10, 1), (12, 10, 1), (10, 11, 1), (13, 11, 1), (10, 12, 1), (15, 12, 1),
        (10, 13, 1), (12, 13, 1), (14, 13, 2), (10, 14, 2), (13, 14, 1), (15, 14, 1), (14, 15, 2),
    ] {
        p.rect_filled(r(x as f32, y as f32, w as f32, 1.0), 0.0, hex(0x1a2f4e));
    }
    for (x, y, w) in [(11, 10, 1), (11, 11, 2), (11, 12, 2), (11, 13, 1), (13, 13, 1), (14, 14, 1)] {
        p.rect_filled(r(x as f32, y as f32, w as f32, 1.0), 0.0, Color32::WHITE);
    }
    p.rect_filled(r(13.0, 12.0, 2.0, 1.0), 0.0, hex(0xc6def8));
}

#[cfg(rc_local_build)]
pub(super) fn chrome_app_icon(p: &egui::Painter, at: Pos2) {
    let ctx = p.ctx();
    let key = Id::new("labremote.chrome-mark");
    let existing = ctx.data(|d| d.get_temp::<egui::TextureHandle>(key));
    let texture = existing.unwrap_or_else(|| {
        let image = egui::ColorImage::from_rgba_unmultiplied(
            [48, 48], include_bytes!("../../../assets/labremote-48.rgba"),
        );
        let handle = ctx.load_texture("labremote.chrome-mark", image, egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(key, handle.clone()));
        handle
    });
    p.image(texture.id(), Rect::from_min_size(at, vec2(16.0, 16.0)),
        Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0)), Color32::WHITE);
}

/// The title bar (`#win .titlebar`): the app's icon and name on the left,
/// the caption buttons on the right. It is the window's own surface; the
/// host makes it drag the window and hands it the buttons' pointer state.
pub(super) fn chrome_titlebar(ui: &mut egui::Ui) {
    let bar = ui.max_rect();
    // macOS: the window's own traffic lights are on the left; the bar moves
    // the window, a double click zooms it.
    #[cfg(target_os = "macos")]
    {
        let r = ui.interact(bar, Id::new("chrome-drag"), Sense::click_and_drag());
        if r.drag_started_by(egui::PointerButton::Primary) {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
        }
        if r.double_clicked() {
            ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(!host::maximized()));
        }
        let p = ui.painter();
        chrome_app_icon(p, pos2(bar.left() + 84.0, bar.center().y - 8.0));
        p.text(
            pos2(bar.left() + 109.0, bar.center().y),
            Align2::LEFT_CENTER,
            "Remote Control",
            FontId::new(12.0, FontFamily::Name(CHROME_LATIN.into())),
            pal().text2,
        );
        return;
    }
    #[allow(unreachable_code)]
    let p = ui.painter();
    chrome_app_icon(p, pos2(bar.left() + 14.0, bar.center().y - 8.0));
    p.text(
        pos2(bar.left() + 39.0, bar.center().y),
        Align2::LEFT_CENTER,
        crate::release::display_name(),
        FontId::new(12.0, FontFamily::Name(CHROME_LATIN.into())),
        pal().text2,
    );
    let hot = host::caption_hot();
    let maxed = host::maximized();
    for (i, b) in [host::CaptionBtn::Close, host::CaptionBtn::Max, host::CaptionBtn::Min].into_iter().enumerate() {
        let rect = Rect::from_min_max(
            pos2(bar.right() - host::CAPTION_BTN_W * (i + 1) as f32, bar.top()),
            pos2(bar.right() - host::CAPTION_BTN_W * i as f32, bar.bottom()),
        );
        let t = ui.ctx().animate_bool_with_time_and_easing(Id::new(("chrome-cap", i)), hot == Some(b), 0.12, chrome_ease);
        let close = b == host::CaptionBtn::Close;
        let (fill, on) = if close { (hex(0xc42b1c), Color32::WHITE) } else { (pal().fill, pal().text) };
        if t > 0.0 {
            p.rect_filled(rect, 0.0, fill.gamma_multiply(t));
        }
        let color = pal().text2.lerp_to_gamma(on, t);
        // Windows 11 caption glyphs (~10pt wide, 1.1pt stroke) matching the viewer toolbar.
        let c = rect.center();
        let s = 4.8;
        let stroke = Stroke::new(1.1, color);
        match b {
            host::CaptionBtn::Min => {
                p.line_segment([c - vec2(s, 0.0), c + vec2(s, 0.0)], stroke);
            }
            host::CaptionBtn::Max if maxed => {
                // Overlapping double-square restore icon: 8x8 front square + 2pt offset back L.
                let o = 2.0;
                let front = Rect::from_min_max(c + vec2(-s, -s + o), c + vec2(s - o, s));
                p.rect_stroke(front, 1.0, stroke, StrokeKind::Middle);
                p.add(egui::Shape::line(
                    vec![
                        c + vec2(-s + o, -s + o),
                        c + vec2(-s + o, -s),
                        c + vec2(s, -s),
                        c + vec2(s, s - o),
                        c + vec2(s - o, s - o),
                    ],
                    stroke,
                ));
            }
            host::CaptionBtn::Max => {
                let sq = Rect::from_center_size(c, vec2(s * 2.0, s * 2.0));
                p.rect_stroke(sq, 1.2, stroke, StrokeKind::Middle);
            }
            host::CaptionBtn::Close => {
                p.line_segment([c + vec2(-s, -s), c + vec2(s, s)], stroke);
                p.line_segment([c + vec2(s, -s), c + vec2(-s, s)], stroke);
            }
        }
    }
}


/// Inline 30px create/rename input row inside the sidebar groups section.
/// Returns `(committed, cancelled)`.
fn sidebar_group_inline_input(ui: &mut egui::Ui, id: Id, text: &mut String, hint: &str) -> (bool, bool) {
    let (row_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::hover());
    let c = pal();
    let p = ui.painter();
    glyph(p, pos2(row_rect.left() + 24.0, row_rect.center().y), ic::FOLDER, 14.5, c.accent_text);
    let field = Rect::from_min_max(
        pos2(row_rect.left() + 38.0, row_rect.center().y - 12.0),
        pos2(row_rect.right() - 8.0, row_rect.center().y + 12.0),
    );
    p.rect_stroke(field.expand(2.0), 8.0, Stroke::new(2.5, c.av_tint), StrokeKind::Middle);
    p.rect_filled(field, 6.0, c.field_focus);
    p.rect_stroke(field, 6.0, Stroke::new(1.0, c.accent), StrokeKind::Inside);

    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(field.shrink2(vec2(6.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    let e = child.add(
        TextEdit::singleline(text)
            .id(id)
            .char_limit(24)
            .frame(Frame::NONE)
            .font(font(13.0))
            .text_color(c.text)
            .margin(Margin::ZERO)
            .desired_width((field.width() - 12.0).max(20.0))
            .hint_text(RichText::new(hint).color(c.text3)),
    );
    if !e.has_focus() && !e.lost_focus() {
        e.request_focus();
    }
    let esc = child.input(|i| i.key_pressed(egui::Key::Escape));
    let done = e.lost_focus();
    (done && !esc, esc)
}

impl App {
    pub(super) fn left(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        ui.spacing_mut().item_spacing.y = 0.0;
        let ctx = ui.ctx().clone();
        // This computer (`.me`): a click goes to its name in Settings.
        let (rect, me) = ui.allocate_exact_size(vec2(ui.available_width(), 56.0), Sense::click());
        me.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tr("修改本机设备名称", "Change this device's name")));
        let bg = chrome_tween(&ctx, me.id.with("bg"), me.hovered() as u8 as f32, 0.2, chrome_ease_demo);
        let press = chrome_press(&ctx, me.id, me.is_pointer_button_down_on());
        ui.with_visual_transform(chrome_scale_about(rect.center(), press), |ui| {
            let p = ui.painter();
            if bg > 0.0 {
                p.rect_filled(rect, 14.0, pal().fill.gamma_multiply(bg));
            }
            let c = pal();
            let av = Rect::from_min_size(pos2(rect.left() + 8.0, rect.center().y - 20.0), Vec2::splat(40.0));
            let (av_bg, av_edge, av_fg) = if c.tinted { (c.av_tint, c.av_ring, c.av_fg) } else { (c.av, c.stroke, c.text) };
            p.rect(av, 10.0, av_bg, Stroke::new(1.0, av_edge), StrokeKind::Inside);
            glyph(p, av.center(), self_form_icon(snap.form), 17.0, av_fg);
            let x = av.right() + 12.0;
            let name = if snap.name.is_empty() { "…" } else { &snap.name };
            let g = one_line(ui, name, bold(16.0), pal().text, rect.right() - x - 8.0);
            p.galley(pos2(x, rect.top() + 19.3 - g.size().y / 2.0), g, pal().text);
            let state = if snap.me.is_empty() {
                tr("本机 · 正在启动", "This PC · Starting")
            } else if snap.host_only {
                tr("本机 · 只被控", "This PC · Host Only")
            } else {
                tr("本机", "This PC")
            };
            p.text(pos2(x, rect.top() + 38.0), Align2::LEFT_CENTER, state, font(12.0), pal().text2);
        });
        if me
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr("点击前往设置修改设备名称", "Click to change device name in Settings"))
            .clicked()
        {
            self.jump_settings(SettingsTarget::SelfName);
        }
        ui.add_space(14.0);

        self.ensure_valid_active_group(snap);

        // The slider goes under the lines, where the page shown is.
        let ind = ui.painter().add(egui::Shape::Noop);
        let dev_on = self.page == Page::Devices && self.active_group.is_none();
        let dev = nav(ui, ic::DEVICES, tr("设备", "Devices"), dev_on, Some(snap.devs.len()));
        if let Some((drag_id, _)) = self.dragging_dev.clone() {
            let is_grouped = snap.devs.iter().any(|d| d.id == drag_id && !d.group.is_empty());
            if is_grouped && ui.rect_contains_pointer(dev.rect) {
                let p = ui.painter();
                p.rect_filled(dev.rect, 11.0, pal().av_tint);
                if !ctx.input(|i| i.pointer.primary_down()) {
                    self.dragging_dev = None;
                    self.spring_expand_at = None;
                    self.assign_device_group(snap, drag_id, "");
                }
            }
        }
        ui.add_space(3.0);
        let plg = nav(ui, ic::PLUGIN, tr("插件", "Plugins"), self.page == Page::Plugins, None);
        ui.add_space(3.0);
        let set = nav(ui, ic::GEAR, tr("设置", "Settings"), self.page == Page::Settings, None);
        let mut active_rect: Option<Rect> = match self.page {
            Page::Devices if self.active_group.is_none() => Some(dev.rect),
            Page::Plugins => Some(plg.rect),
            Page::Settings => Some(set.rect),
            _ => None,
        };
        let mut active_clip: Option<Rect> = None;
        if dev.clicked() {
            self.active_group = None;
            self.set_page(Page::Devices);
        }
        if plg.clicked() {
            self.set_page(Page::Plugins);
        }
        if set.clicked() {
            self.set_page(Page::Settings);
        }

        // Reserve bottom space for virtual display / relay status pills so the
        // collapsible groups list never collides with them.
        let relays: Vec<_> = snap.relays.iter().filter(|r| !self.hidden_relay(&r.url)).collect();
        let side_card_h = |n: usize| 10.0 + 17.4 + 4.0 + 22.0 * n as f32 + 8.0;
        let mut foot_h = 0.0f32;
        if !relays.is_empty() {
            foot_h += side_card_h(relays.len());
        }
        if !snap.vdisplays.is_empty() {
            if foot_h > 0.0 {
                foot_h += 4.0;
            }
            foot_h += side_card_h(snap.vdisplays.len());
        }
        if foot_h > 0.0 {
            foot_h += 10.0;
        }

        ui.add_space(14.0);
        let max_groups_h = (ui.available_height() - foot_h - 26.0).max(0.0);
        self.sidebar_groups(ui, snap, &mut active_rect, &mut active_clip, max_groups_h);
        chrome_nav_ind(ui, ind, active_rect, active_clip);

        // At the foot: the virtual displays on, then the relays.
        if relays.is_empty() && snap.vdisplays.is_empty() {
            return;
        }
        ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
            if !relays.is_empty() {
                let lines: Vec<_> = relays
                    .iter()
                    .map(|relay| {
                        let (color, glow, state) = match relay.state.as_str() {
                            "home" => (pal().green, true, tr("首选 · 已连接", "Primary · Connected")),
                            "on" => (pal().green, true, tr("已连接", "Connected")),
                            "pdown" => (pal().amber, true, tr("首选不可用", "Primary down")),
                            "down" => (pal().amber, true, tr("未连接", "Not connected")),
                            "fail" => (pal().amber, true, tr("名单同步失败", "List sync failed")),
                            _ => (pal().gone, false, "…"),
                        };
                        (color, glow, short_host(&relay.url), state.to_string())
                    })
                    .collect();
                let r = chrome_side_card(ui, tr("自建中转", "Private Relays"), &lines, tr("管理自建中转", "Manage private relays"));
                if r.on_hover_text(tr("前往设置管理自建中转", "Manage private relays in Settings")).clicked() {
                    self.jump_settings(SettingsTarget::Relays);
                }
                if !snap.vdisplays.is_empty() {
                    ui.add_space(4.0);
                }
            }
            if !snap.vdisplays.is_empty() {
                let lines: Vec<_> = snap
                    .vdisplays
                    .iter()
                    .map(|vd| {
                        let name = if is_en() { format!("Virtual {}", vd.slot) } else { format!("虚拟屏 {}", vd.slot) };
                        (chrome_accent_text(), true, name, format!("{}×{}", vd.width, vd.height))
                    })
                    .collect();
                let r = chrome_side_card(ui, tr("虚拟屏", "Virtual Displays"), &lines, tr("管理虚拟屏", "Manage virtual displays"));
                if r.on_hover_text(tr("本机当前开启了虚拟屏，点击管理", "Virtual displays are active on this PC — click to manage"))
                    .clicked()
                {
                    self.jump_settings(SettingsTarget::Vdisplay);
                }
            }
        });
    }

    /// Apple HIG collapsible sidebar groups section (collapsed by default,
    /// whisper-quiet 0-group state, inline create/rename, drag-to-group + spring expand).
    fn sidebar_groups(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snap,
        active_rect: &mut Option<Rect>,
        active_clip: &mut Option<Rect>,
        max_list_h: f32,
    ) {
        let ctx = ui.ctx().clone();
        let groups = self.all_groups(snap);
        let is_editing = self.group_edit.is_some();
        let has_groups = !groups.is_empty() || is_editing;
        let is_open = has_groups && (self.groups_expanded || is_editing);

        // Header row: 24px tall, leading disclosure chevron (aligned on x+24 icon rail),
        // title aligned on x+44 text rail when groups exist (x+16 when empty), trailing `+`.
        let (head_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 24.0), Sense::hover());
        let head_hot = ui.rect_contains_pointer(head_rect);

        // Spring-loaded expand when dragging a device over the collapsed header.
        let mut head_drop_hot = false;
        if self.dragging_dev.is_some() && has_groups && !is_open {
            if head_hot {
                head_drop_hot = true;
                let started = *self.spring_expand_at.get_or_insert_with(Instant::now);
                if started.elapsed() >= Duration::from_millis(80) {
                    self.groups_expanded = true;
                    self.spring_expand_at = None;
                } else {
                    ctx.request_repaint_after(Duration::from_millis(16));
                }
            } else {
                self.spring_expand_at = None;
            }
        }

        let right_edge = head_rect.right() - 5.0;
        let chev_rect = has_groups.then(|| Rect::from_min_size(pos2(head_rect.left() + 12.0, head_rect.top()), vec2(24.0, 24.0)));
        let add_rect = Rect::from_min_size(pos2(right_edge - 24.0, head_rect.top()), vec2(24.0, 24.0));
        let title_click_left = chev_rect.map_or(head_rect.left(), |r| r.right());
        let title_click_rect = Rect::from_min_max(pos2(title_click_left, head_rect.top()), pos2(add_rect.left() - 2.0, head_rect.bottom()));

        let add_r = ui.interact(add_rect, Id::new("sb-grp-add"), Sense::click());
        let chev_r = chev_rect.map(|r| ui.interact(r, Id::new("sb-grp-chev"), Sense::click()));
        let title_r = if has_groups {
            Some(ui.interact(title_click_rect, Id::new("sb-grp-head"), Sense::click()))
        } else {
            None
        };

        let p = ui.painter();
        if head_drop_hot {
            p.rect_filled(head_rect, 7.0, pal().av_tint);
        }

        let title_color = if has_groups && head_hot { pal().text2 } else { pal().text3 };
        let title_g = p.layout_no_wrap(tr("分组", "Groups").to_string(), bold(11.5), title_color);
        let title_x = head_rect.left() + if has_groups { 44.0 } else { 16.0 };
        let title_y = head_rect.center().y - title_g.size().y / 2.0;
        p.galley(pos2(title_x, title_y), title_g, title_color);

        let btn_hover_bg = if theme::light() { rgba(0x0f172a, 0.065) } else { rgba(0xffffff, 0.09) };
        let paint_head_btn = |r: &egui::Response, rect: Rect, icon: char, size: f32, angle: f32| {
            let hot = r.hovered();
            if hot {
                p.rect_filled(rect, 5.0, btn_hover_bg);
            }
            let op = if hot { 1.0 } else if head_hot { 0.92 } else { 0.68 };
            let col = if hot { pal().text } else { pal().text2.gamma_multiply(op) };
            w_glyph(p, rect.center(), icon, size, col, angle);
        };

        paint_head_btn(&add_r, add_rect, ic::PLUS, 11.0, 0.0);
        if add_r
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_text(tr("新建分组", "New Group"))
            .clicked()
        {
            self.start_create_group(None);
        }

        let chev_ang = chrome_tween(
            &ctx,
            Id::new("sb-grp-chev-ang"),
            if is_open { 0.0 } else { -std::f32::consts::FRAC_PI_2 },
            0.14,
            chrome_ease_demo,
        );
        if let (Some(cr), Some(crect)) = (chev_r, chev_rect) {
            paint_head_btn(&cr, crect, ic::CHEVRON_DOWN, 10.0, chev_ang);
            let tip = if is_open { tr("收起分组", "Collapse groups") } else { tr("展开分组", "Expand groups") };
            let clicked_chev = cr.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked();
            let clicked_title = title_r
                .map(|tr_r| tr_r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tip).clicked())
                .unwrap_or(false);
            if clicked_chev || clicked_title {
                self.groups_expanded = !self.groups_expanded;
            }
        }

        let open_t = chrome_tween(&ctx, Id::new("sb-grp-open"), is_open as u8 as f32, 0.14, chrome_ease_demo);
        if open_t <= 0.01 || max_list_h < 4.0 {
            return;
        }

        ui.add_space(2.0);
        let creating = matches!(self.group_edit, Some(GroupEdit::Create { .. }));
        let row_count = groups.len() + usize::from(creating);
        let full_h = (row_count as f32 * 31.0).min(max_list_h);
        let anim_h = (full_h * open_t).max(0.0);
        if anim_h < 1.0 {
            return;
        }

        let (list_rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), anim_h), Sense::hover());
        let mut child = ui.new_child(UiBuilder::new().max_rect(list_rect).layout(Layout::top_down(Align::Min)));
        child.set_clip_rect(list_rect.intersect(ui.clip_rect()));
        child.multiply_opacity(open_t.clamp(0.0, 1.0));
        child.spacing_mut().item_spacing.y = 0.0;

        let mut select_group: Option<String> = None;
        let mut rename_start: Option<String> = None;
        let mut dissolve_target: Option<String> = None;
        let mut drop_assign: Option<(EndpointId, String)> = None;
        let mut reorder_drop: Option<(String, usize)> = None;
        let mut lifted_drag: Option<(Rect, String, usize, bool)> = None;
        let mut commit_edit: Option<GroupEdit> = None;
        let mut cancel_edit = false;
        let drag_src_idx = self
            .dragging_group
            .as_deref()
            .and_then(|src| groups.iter().position(|g| g == src));

        egui::ScrollArea::vertical()
            .id_salt("sb-grp-scroll")
            .max_height(anim_h)
            .auto_shrink([false, false])
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
            .show(&mut child, |ui| {
                ui.spacing_mut().item_spacing.y = 0.0;
                let content_top = ui.cursor().top();
                let drag_target_idx = drag_src_idx.map(|src_idx| {
                    ctx.pointer_latest_pos().map_or(src_idx, |ptr| {
                        let rel = ((ptr.y - content_top) / 31.0).floor() as isize;
                        rel.clamp(0, groups.len().saturating_sub(1) as isize) as usize
                    })
                });
                for (idx, g) in groups.iter().enumerate() {
                    if let Some(GroupEdit::Rename { old, text }) = &mut self.group_edit
                        && old == g
                    {
                        let (done, esc) = sidebar_group_inline_input(ui, Id::new(("sb-grp-edit", g)), text, "");
                        if esc {
                            cancel_edit = true;
                        } else if done {
                            commit_edit = Some(GroupEdit::Rename { old: old.clone(), text: text.clone() });
                        }
                        ui.add_space(1.0);
                        continue;
                    }

                    let on = self.page == Page::Devices && self.active_group.as_deref() == Some(g.as_str());
                    let cnt = snap.devs.iter().filter(|d| d.listed && d.group == *g).count();
                    let (row_rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 30.0), Sense::click_and_drag());
                    if groups.len() > 1
                        && self.dragging_dev.is_none()
                        && self.dragging_group.is_none()
                        && self.group_edit.is_none()
                        && r.dragged()
                        && ctx.input(|i| {
                            i.pointer
                                .press_origin()
                                .zip(i.pointer.interact_pos())
                                .is_some_and(|(a, b)| a.distance(b) > 4.0)
                        })
                    {
                        self.dragging_group = Some(g.clone());
                    }
                    let is_drag_src = self.dragging_group.as_deref() == Some(g.as_str());
                    let target_dy = match (drag_src_idx, drag_target_idx) {
                        (Some(src), Some(dst)) if idx != src => {
                            if src < idx && idx <= dst {
                                -31.0
                            } else if dst <= idx && idx < src {
                                31.0
                            } else {
                                0.0
                            }
                        }
                        _ => 0.0,
                    };
                    let dy_id = Id::new(("sb-grp-dy", g));
                    let anim_dy = if drag_src_idx.is_some() {
                        chrome_tween(&ctx, dy_id, target_dy, 0.14, chrome_ease)
                    } else {
                        ctx.data_mut(|d| {
                            d.insert_temp(dy_id, ChromeTween { from: 0.0, to: 0.0, t0: 0.0, dur: 0.01, ease: chrome_ease });
                        });
                        0.0
                    };

                    if is_drag_src {
                        lifted_drag = Some((row_rect, g.clone(), cnt, on));
                        ui.add_space(1.0);
                        continue;
                    }

                    let paint_rect = row_rect.translate(vec2(0.0, anim_dy));
                    let hot = r.hovered() && self.dragging_group.is_none();
                    let bg = chrome_tween(&ctx, r.id.with("bg"), (hot && !on) as u8 as f32, 0.16, chrome_ease_demo);
                    let on_t = chrome_tween(&ctx, r.id.with("on"), on as u8 as f32, 0.16, chrome_ease);
                    let drop_hot = self.dragging_dev.is_some() && ui.rect_contains_pointer(paint_rect);

                    let rp = ui.painter();
                    if drop_hot {
                        rp.rect_filled(paint_rect, 9.0, pal().av_tint);
                    } else if bg > 0.0 {
                        rp.rect_filled(paint_rect, 9.0, chrome_row_hover().gamma_multiply(bg));
                    }

                    let active_icon = if pal().tinted { pal().accent_text } else { pal().text };
                    let lit_t = if drop_hot { 1.0 } else { on_t };
                    let icon_col = pal().text2.lerp_to_gamma(active_icon, lit_t);
                    glyph(rp, pos2(paint_rect.left() + 24.0, paint_rect.center().y), ic::FOLDER, 14.5, icon_col);

                    let cnt_str = cnt.to_string();
                    let cnt_col = pal().text3.lerp_to_gamma(pal().text2, lit_t);
                    let cnt_g = rp.layout_no_wrap(cnt_str, font(11.5), cnt_col);
                    let cnt_x = paint_rect.right() - 12.0 - cnt_g.size().x;
                    rp.galley(pos2(cnt_x, paint_rect.center().y - cnt_g.size().y / 2.0), cnt_g, cnt_col);

                    let label_col = pal().text2.lerp_to_gamma(pal().text, lit_t.max(bg * 0.7));
                    let label_font = if on { bold(13.0) } else { font(13.0) };
                    let max_lbl_w = (cnt_x - (paint_rect.left() + 44.0) - 8.0).max(20.0);
                    let lbl_g = one_line(ui, g, label_font, label_col, max_lbl_w);
                    rp.galley(pos2(paint_rect.left() + 44.0, paint_rect.center().y - lbl_g.size().y / 2.0), lbl_g, label_col);

                    if on && is_open && open_t > 0.95 {
                        *active_rect = Some(paint_rect);
                        *active_clip = Some(list_rect);
                    }

                    if drop_hot && !ctx.input(|i| i.pointer.primary_down())
                        && let Some((drag_id, _)) = self.dragging_dev.clone()
                    {
                        drop_assign = Some((drag_id, g.clone()));
                    }

                    let r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
                    if r.double_clicked() {
                        rename_start = Some(g.clone());
                    } else if r.clicked() {
                        select_group = Some(g.clone());
                    }

                    egui::Popup::context_menu(&r).show(|ui| {
                        ui.set_width(168.0);
                        ui.spacing_mut().item_spacing.y = 0.0;
                        if menu_item(ui, Some(ic::RENAME), tr("重命名分组", "Rename Group"), None, false, false).clicked() {
                            rename_start = Some(g.clone());
                            ui.close();
                        }
                        if menu_item(ui, Some(ic::DEL), tr("解散分组", "Delete Group"), None, false, true).clicked() {
                            dissolve_target = Some(g.clone());
                            ui.close();
                        }
                    });

                    ui.add_space(1.0);
                }

                if let (Some(drag_g), Some(src), Some(dst)) = (self.dragging_group.as_ref(), drag_src_idx, drag_target_idx)
                    && !ctx.input(|i| i.pointer.primary_down())
                    && src != dst
                {
                    reorder_drop = Some((drag_g.clone(), dst));
                }

                if let Some(GroupEdit::Create { text, assign_dev }) = &mut self.group_edit {
                    let ph = tr("分组名称…", "Group name…");
                    let (done, esc) = sidebar_group_inline_input(ui, Id::new("sb-grp-create"), text, ph);
                    if esc {
                        cancel_edit = true;
                    } else if done {
                        commit_edit = Some(GroupEdit::Create { text: text.clone(), assign_dev: *assign_dev });
                    }
                }
            });

        if let Some((base_rect, name, cnt, was_on)) = lifted_drag {
            let max_y = (list_rect.bottom() - base_rect.height()).max(list_rect.top());
            let y = ctx
                .pointer_latest_pos()
                .map_or(base_rect.top(), |p| (p.y - base_rect.height() / 2.0).clamp(list_rect.top(), max_y));
            let lift = Rect::from_min_size(pos2(base_rect.left(), y), base_rect.size());
            let lp = ctx.layer_painter(egui::LayerId::new(Order::Tooltip, Id::new("sb-grp-drag-row")));
            lp.add(chrome_shadow(lift.translate(vec2(0.0, 4.0)), 9.0, 16.0, chrome_nav_shadow()));
            lp.rect_filled(lift, 9.0, pal().pop);
            lp.rect_stroke(lift, 9.0, Stroke::new(1.0, pal().stroke), StrokeKind::Inside);
            lp.add(chrome_top_light(lift, 9.0, pal().btn_rim));
            let icon_col = if was_on && pal().tinted { pal().accent_text } else { pal().text };
            glyph(&lp, pos2(lift.left() + 24.0, lift.center().y), ic::FOLDER, 14.5, icon_col);
            let cnt_g = lp.layout_no_wrap(cnt.to_string(), font(11.5), pal().text2);
            let cnt_x = lift.right() - 12.0 - cnt_g.size().x;
            lp.galley(pos2(cnt_x, lift.center().y - cnt_g.size().y / 2.0), cnt_g, pal().text2);
            let max_lbl_w = (cnt_x - (lift.left() + 44.0) - 8.0).max(20.0);
            let lbl_font = if was_on { bold(13.0) } else { font(13.0) };
            let lbl_g = one_line(ui, &name, lbl_font, pal().text, max_lbl_w);
            lp.galley(pos2(lift.left() + 44.0, lift.center().y - lbl_g.size().y / 2.0), lbl_g, pal().text);
        }

        if cancel_edit {
            self.group_edit = None;
        } else if let Some(edit) = commit_edit {
            self.group_edit = None;
            match edit {
                GroupEdit::Create { text, assign_dev } => {
                    let target = self.ensure_group_exists(snap, &text);
                    if !target.is_empty() {
                        if let Some(dev_id) = assign_dev {
                            self.assign_device_group(snap, dev_id, &target);
                        } else {
                            self.page = Page::Devices;
                            self.active_group = Some(target.clone());
                            let msg = if is_en() {
                                format!("Created group \"{target}\"")
                            } else {
                                format!("已创建分组「{target}」，可拖拽设备归入")
                            };
                            self.toast(Tone::Ok, msg);
                        }
                    }
                }
                GroupEdit::Rename { old, text } => {
                    self.rename_group(snap, &old, &text);
                }
            }
        }
        if let Some((drag_id, g)) = drop_assign {
            self.dragging_dev = None;
            self.spring_expand_at = None;
            self.assign_device_group(snap, drag_id, &g);
        }
        if let Some((drag_g, dst)) = reorder_drop {
            self.dragging_group = None;
            if let Some(src_idx) = groups.iter().position(|x| x == &drag_g) {
                let mut next = groups.clone();
                let item = next.remove(src_idx);
                next.insert(dst.min(next.len()), item);
                if next != groups {
                    self.reorder_groups(&next);
                }
            }
        }
        if let Some(g) = select_group {
            self.active_group = Some(g);
            self.set_page(Page::Devices);
        }
        if let Some(g) = rename_start {
            self.start_rename_group(g);
        }
        if let Some(g) = dissolve_target {
            self.dissolve_group(snap, &g);
        }
    }

    /// What is going on now, above the device list; each banner folds away
    /// when it no longer holds.
    pub(super) fn banners(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        // `.banner { margin-bottom: 20px }`.
        const GAP: f32 = 20.0;
        #[cfg(target_os = "macos")]
        self.mac_permission_card(ui, GAP);

        let trouble = self.b.trouble();
        if let Some(t) = &trouble {
            self.cards.trouble = t.clone();
        }
        let text = self.cards.trouble.clone();
        dev_reveal(ui, Id::new("card-trouble"), trouble.is_some(), GAP, |ui| banner(ui, Tint::Blue, Lead::Spin, &text, |_| {}));

        let busy = self.b.busy();
        if let Some(t) = &busy {
            self.cards.busy = t.clone();
        }
        let text = self.cards.busy.clone();
        dev_reveal(ui, Id::new("card-busy"), busy.is_some(), GAP, |ui| banner(ui, Tint::Blue, Lead::Spin, &text, |_| {}));

        if let Some(n) = &snap.hosting {
            self.cards.hosting = if is_en() {
                format!("\"{n}\" is controlling this PC")
            } else {
                format!("「{n}」正在控制本机")
            };
        }
        let text = self.cards.hosting.clone();
        let b = self.b.clone();
        dev_reveal(ui, Id::new("card-hosting"), snap.hosting.is_some(), GAP, |ui| {
            banner(ui, Tint::Red, Lead::Icon(self_form_icon(snap.form)), &text, |ui| {
                if Btn::new(tr("断开", "Disconnect")).look(Look::Danger).show(ui).clicked() {
                    b.act("disconnect");
                }
            })
        });

        if let Some(n) = &snap.asking {
            self.cards.asking = n.clone();
        }
        let who = self.cards.asking.clone();
        let mut show = false;
        // `.banner.quiet { margin-bottom: 14px }`.
        dev_reveal(ui, Id::new("card-asking"), snap.asking.is_some(), 14.0, |ui| show = dev_quiet_banner(ui, &who));
        if show {
            crate::consent::peek();
        }

        let retired = self.b.retired();
        let other = !retired && self.b.service_other() && !self.update_later;
        let suggest = !retired && !other && snap.suggest.is_some() && snap.hosting.is_none();
        let idle = self.b.busy().is_none();
        dev_reveal(ui, Id::new("card-suggest"), suggest, GAP, |ui| {
            banner(
                ui,
                Tint::Blue,
                Lead::Icon(ic::SERVICE),
                tr("安装后台服务，支持操作管理员窗口、UAC 和锁屏界面", "Install the background service to control admin windows, UAC, and the lock screen"),
                |ui| {
                    if Btn::new(tr("安装", "Install")).icon(ic::SHIELD).look(Look::Primary).enabled(idle).show(ui).clicked() {
                        b.service(true);
                    }
                    if Btn::new(tr("以后", "Later")).look(Look::Ghost).enabled(idle).show(ui).clicked() {
                        b.act("unsuggest");
                    }
                },
            )
        });
        let missing = self.b.service_missing();
        let mut later = false;
        dev_reveal(ui, Id::new("card-update"), other, GAP, |ui| {
            if retired { return; }
            let msg = if cfg!(all(windows, rc_local_build)) && !missing {
                tr("后台服务登记在另一目录。请从安装目录打开；仅迁移时才切换。", "This service belongs to another installation. Open the installed copy; switch only to migrate.")
            } else if missing {
                tr(
                    "后台服务原程序路径无效（可能已被重命名或移动），建议切换至此版本",
                    "The background service cannot find its original executable (renamed or moved) — switch to this one",
                )
            } else {
                tr(
                    "后台服务当前指向其他路径的程序，建议切换至此版本",
                    "The background service points to a different executable — switch to this one",
                )
            };
            banner(
                ui,
                Tint::Blue,
                Lead::Icon(ic::SERVICE),
                msg,
                |ui| {
                    if Btn::new(tr("切换至此版本", "Use This Version"))
                        .icon(ic::SHIELD)
                        .look(Look::Primary)
                        .enabled(idle)
                        .show(ui)
                        .clicked()
                    {
                        b.service(true);
                    }
                    later = Btn::new(tr("以后", "Later")).look(Look::Ghost).show(ui).clicked();
                },
            )
        });
        self.update_later |= later;

        let show_trans_tip = theme::has_backdrop()
            && !theme::transparency_enabled()
            && !snap.hide_trans_tip
            && !self.trans_tip_dismissed
            && snap.hosting.is_none();
        let mut open_trans = false;
        let mut dismiss_trans = false;
        dev_reveal(ui, Id::new("card-trans"), show_trans_tip, GAP, |ui| {
            banner(
                ui,
                Tint::Blue,
                Lead::Icon(ic::THEME),
                tr(
                    "开启 Windows「透明效果」可体验毛玻璃界面",
                    "Turn on Windows \"Transparency effects\" for the translucent glass look",
                ),
                |ui| {
                    if Btn::new(tr("去开启", "Open Settings")).look(Look::Primary).show(ui).clicked() {
                        open_trans = true;
                    }
                    if Btn::new(tr("不再提示", "Dismiss")).look(Look::Ghost).show(ui).clicked() {
                        dismiss_trans = true;
                    }
                },
            )
        });
        if open_trans {
            self.open_transparency_settings();
        }
        if dismiss_trans {
            self.trans_tip_dismissed = true;
            b.act("set\thide-trans-tip\t1");
        }

    }

    pub(super) fn open_transparency_settings(&mut self) {
        let res = crate::doctor::open_shell_target("ms-settings:easeofaccess-visualeffects")
            .or_else(|_| crate::doctor::open_shell_target("ms-settings:personalization-colors"));
        if let Err(e) = res {
            let msg = if is_en() {
                format!("Could not open Windows Settings: {e:#}")
            } else {
                format!("无法打开 Windows 设置：{e:#}")
            };
            self.toast(Tone::Err, msg);
        }
    }


    /// The toasts (`.toast`): dark islands stacked under the title bar, in
    /// the middle of the window, the newest at the bottom. One opens out of
    /// its top like the demo's `island` and shrinks away upwards (`.out`).
    pub(super) fn toasts(&mut self, ctx: &egui::Context, _area: Rect) {
        if self.toasts.is_empty() {
            return;
        }
        let now = Instant::now();
        let screen = ctx.content_rect();
        // Repaint at full rate only while moving; a still toast wakes when its time is up.
        let mut animating = false;
        let mut next_due: Option<Duration> = None;
        let mut y = screen.top() + host::CAPTION_H + 8.0;
        let mut undone = Vec::new();
        for t in &mut self.toasts {
            // Frames come at least once a second while shown; a longer gap was minimized.
            let dt = now.saturating_duration_since(t.last_tick).as_secs_f32().min(1.0);
            t.last_tick = now;
            let age = t.born.elapsed().as_secs_f32();
            animating |= age < TOAST_IN || t.closing.is_some();
            // In: the transform eases over the whole .6 s; the opacity is
            // full by 45 % of it (`@keyframes island`).
            let p = chrome_spring_soft((age / TOAST_IN).min(1.0));
            let (mut sx, mut sy, mut ty) = (0.35 + 0.65 * p, 0.5 + 0.5 * p, -14.0 * (1.0 - p));
            let mut alpha = chrome_spring_soft((age / (0.45 * TOAST_IN)).min(1.0)).clamp(0.0, 1.0);
            if let Some(c) = t.closing {
                // Out: `opacity .25s`, `transform .3s var(--ease)`, cut off
                // when the toast is taken away.
                let s = c.elapsed().as_secs_f32();
                let k = chrome_ease_demo((s / 0.3).min(1.0));
                (sx, sy, ty) = (sx * (1.0 - 0.15 * k), sy * (1.0 - 0.4 * k), ty - 10.0 * k);
                alpha *= 1.0 - chrome_ease((s / 0.25).min(1.0));
            }
            let origin = pos2(screen.center().x, y);
            let content_k = 0.5 * (sx + sy);
            let lift = egui::emath::TSTransform::new(origin.to_vec2() * (1.0 - content_k) + vec2(0.0, sy * ty), content_k);
            let (mut close, mut undo) = (false, false);
            let r = egui::Area::new(Id::new(("toast", t.id)))
                .order(Order::Foreground)
                .pivot(Align2::CENTER_TOP)
                .fixed_pos(origin)
                .constrain(false)
                .fade_in(false)
                .show(ctx, |ui| {
                    ui.set_opacity(alpha);
                    let bg = ui.painter().add(egui::Shape::Noop);
                    let light = theme::light();
                    let text_col = if light { hex(0x1d1d1f) } else { hex(0xf5f5f7) };
                    let undo_col = if light { hex(0x0066d6) } else { hex(0x6cb6ff) };
                    let inner = ui.with_visual_transform(lift, |ui| {
                        let v = if t.undo.is_some() { 3 } else { 4 };
                        Frame::new().inner_margin(Margin { left: 12, right: 6, top: v, bottom: v }).show(ui, |ui| {
                            ui.spacing_mut().interact_size.y = 26.0;
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 8.0;
                                let (c, color) = chrome_toast_tone(t.tone);
                                let (r, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                                glyph(ui.painter(), r.center(), c, 16.0, color);
                                // `max-width: 480px` for the whole capsule.
                                let room = 480.0 - 18.0 - 16.0 - 8.0 - 8.0 - 24.0 - if t.undo.is_some() { 64.0 } else { 0.0 };
                                let g = ui.painter().layout(t.text.clone(), font(13.0), text_col, room);
                                let (r, _) = ui.allocate_exact_size(vec2(g.size().x, g.size().y.max(26.0)), Sense::hover());
                                ui.painter().galley(pos2(r.left(), r.center().y - g.size().y / 2.0), g, text_col);
                                if t.undo.is_some() {
                                    undo = Btn::new(tr("撤回", "Undo")).look(Look::Link).height(26.0).color(undo_col).show(ui).clicked();
                                }
                                close = chrome_toast_close(ui).clicked();
                            });
                        })
                    });
                    // Light frosted capsule with an outside-only soft drop shadow.
                    let rect = inner.inner.response.rect;
                    let rect = Rect::from_min_size(rect.min, vec2(rect.width(), rect.height().max(34.0)));
                    let q = |p: Pos2| pos2(origin.x + sx * (p.x - origin.x), origin.y + sy * (p.y - origin.y + ty));
                    let island = Rect::from_min_max(q(rect.min), q(rect.max));
                    let rad = (island.height() / 2.0).min(17.0 * sx.min(sy));
                    let (bg_col, border_col, rim_col, sh_col) = if light {
                        (rgba(0xffffff, 0.86), rgba(0x000000, 0.08), rgba(0xffffff, 0.90), rgba(0x282c36, 0.12))
                    } else {
                        (rgba(0x2c303c, 0.72), rgba(0xffffff, 0.16), rgba(0xffffff, 0.14), rgba(0x000000, 0.24))
                    };
                    let shadow = w_shadow(island, rad, WShadow::outer(0.0, 6.0, 18.0, -2.0, sh_col));
                    let fill = egui::Shape::Rect(egui::epaint::RectShape::new(
                        island,
                        rad,
                        bg_col,
                        Stroke::new(1.0, border_col),
                        StrokeKind::Inside,
                    ));
                    ui.painter().set(bg, egui::Shape::Vec(vec![shadow, fill, chrome_top_light(island, rad, rim_col)]));
                });
            let hovered = r.response.contains_pointer();
            if t.closing.is_none() {
                // Frames come with pointer moves: the pointer on it at the last
                // frame stayed until this one.
                if !t.hovered {
                    t.shown += dt;
                }
                t.hovered = hovered;
                if undo {
                    t.acted = true;
                    if let Some(id) = t.undo.take() {
                        undone.push(id);
                    }
                }
                if close || undo || t.shown >= t.life {
                    t.closing = Some(now);
                    animating = true;
                } else if !hovered {
                    let rem = Duration::from_secs_f32(t.life - t.shown);
                    next_due = Some(next_due.map_or(rem, |m| m.min(rem)));
                }
            }
            y += r.response.rect.height().max(40.0) + 8.0;
        }
        for id in undone {
            self.b.cancel_undoable(id);
        }
        // Gone: a deletion without 撤回 is carried out now.
        let mut gone = Vec::new();
        self.toasts.retain_mut(|t| {
            let done = t.closing.is_some_and(|c| c.elapsed().as_secs_f32() >= TOAST_OUT);
            if done
                && !t.acted
                && let Some(id) = t.undo.take()
            {
                gone.push(id);
            }
            !done
        });
        for id in gone {
            self.b.commit_undoable(id);
        }
        if animating {
            ctx.request_repaint();
        } else if let Some(d) = next_due {
            ctx.request_repaint_after(d);
        }
    }
}
