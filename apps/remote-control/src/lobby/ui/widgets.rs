use super::*;

pub(super) fn w_accent_text() -> Color32 {
    pal().accent_text
}

/// `--accent`: the focus ring of a text field, the ring of a card jumped to.
pub(super) fn w_accent() -> Color32 {
    pal().accent
}

/// `--accent-tint`, neutral when un-tinted or soft theme tint when tinted.
pub(super) fn w_accent_tint() -> Color32 {
    let c = pal();
    if c.tinted {
        c.av_tint
    } else if theme::light() {
        rgba(0x000000, 0.06)
    } else {
        rgba(0xffffff, 0.10)
    }
}

pub(super) fn w_accent_tint2() -> Color32 {
    let c = pal();
    if c.tinted {
        c.av_ring
    } else if theme::light() {
        rgba(0x000000, 0.10)
    } else {
        rgba(0xffffff, 0.16)
    }
}

pub(super) fn w_accent_glow() -> Color32 {
    pal().accent_glow
}

/// `--row-hover`: a line under the pointer.
pub(super) fn w_row_hover() -> Color32 {
    if theme::light() { rgba(0xffffff, 0.50) } else { rgba(0xffffff, 0.035) }
}

/// `--sh-sm`, the shadow under cards.
pub(super) fn w_shadow_sm() -> WShadow {
    if theme::light() { WShadow::outer(0.0, 6.0, 16.0, -8.0, pal().shadow) } else { WShadow::outer(0.0, 6.0, 18.0, -6.0, pal().shadow) }
}

/// CSS `filter: brightness(k)` on a premultiplied colour.
pub(super) fn w_bright(c: Color32, k: f32) -> Color32 {
    let a = c.a() as f32;
    let f = |v: u8| (v as f32 * k).min(a).round() as u8;
    Color32::from_rgba_premultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// A CSS `cubic-bezier` timing function.
#[derive(Clone, Copy, PartialEq)]
pub(super) struct WEase(f32, f32, f32, f32);

/// `--ease`, `--ease-out`, `--spring` (runs past the end and back),
/// `--spring-soft`, and CSS `ease`.
pub(super) const W_EASE: WEase = WEase(0.2, 0.8, 0.2, 1.0);
pub(super) const W_EASE_OUT: WEase = WEase(0.16, 1.0, 0.3, 1.0);
pub(super) const W_SPRING: WEase = WEase(0.34, 1.56, 0.64, 1.0);
pub(super) const W_CSS_EASE: WEase = WEase(0.25, 0.1, 0.25, 1.0);
pub(super) const W_SPRING_SOFT: WEase = WEase(0.25, 1.25, 0.4, 1.0);

impl WEase {
    pub(super) fn at(self, t: f32) -> f32 {
        if t <= 0.0 {
            return 0.0;
        }
        if t >= 1.0 {
            return 1.0;
        }
        let WEase(x1, y1, x2, y2) = self;
        let bez = |a: f32, b: f32, u: f32| {
            let v = 1.0 - u;
            3.0 * v * v * u * a + 3.0 * v * u * u * b + u * u * u
        };
        let slope = |a: f32, b: f32, u: f32| {
            let v = 1.0 - u;
            3.0 * v * v * a + 6.0 * v * u * (b - a) + 3.0 * u * u * (1.0 - b)
        };
        // Newton first, halving where the curve is too flat for it.
        let mut u = t;
        for _ in 0..8 {
            let d = slope(x1, x2, u);
            if d.abs() < 1e-6 {
                break;
            }
            u = (u - (bez(x1, x2, u) - t) / d).clamp(0.0, 1.0);
        }
        if (bez(x1, x2, u) - t).abs() > 1e-3 {
            let (mut lo, mut hi) = (0.0, 1.0);
            for _ in 0..24 {
                u = (lo + hi) / 2.0;
                if bez(x1, x2, u) < t { lo = u } else { hi = u }
            }
        }
        bez(y1, y2, u)
    }
}

#[derive(Clone, Copy)]
pub(super) struct WAnim {
    pub(super) from: f32,
    pub(super) to: f32,
    pub(super) start: f64,
    pub(super) dur: f32,
    pub(super) ease: WEase,
}

/// A CSS transition: when `target` changes, the value runs from where it
/// is to `target` in `dur` seconds along `ease`. The first frame shows `target`.
pub(super) fn w_anim(ctx: &egui::Context, id: Id, target: f32, dur: f32, ease: WEase) -> f32 {
    let now = ctx.input(|i| i.time);
    let at = |a: &WAnim| {
        if a.dur <= 0.0 {
            return a.to;
        }
        let p = ((now - a.start) as f32 / a.dur).clamp(0.0, 1.0);
        a.from + (a.to - a.from) * a.ease.at(p)
    };
    let a = ctx.data_mut(|d| {
        let a = d.get_temp_mut_or_insert_with(id, || WAnim { from: target, to: target, start: 0.0, dur: 0.0, ease });
        if a.to != target {
            let cur = at(a);
            *a = WAnim { from: cur, to: target, start: now, dur, ease };
        }
        *a
    });
    if now < a.start + a.dur as f64 {
        ctx.request_repaint();
    }
    at(&a)
}

/// One CSS `box-shadow`.
#[derive(Clone, Copy)]
pub(super) struct WShadow {
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) blur: f32,
    pub(super) spread: f32,
    pub(super) color: Color32,
    pub(super) inset: bool,
}

impl WShadow {
    pub(super) const fn outer(x: f32, y: f32, blur: f32, spread: f32, color: Color32) -> Self {
        WShadow { x, y, blur, spread, color, inset: false }
    }

    pub(super) const fn inset(x: f32, y: f32, blur: f32, spread: f32, color: Color32) -> Self {
        WShadow { x, y, blur, spread, color, inset: true }
    }

    pub(super) fn alpha(mut self, a: f32) -> Self {
        self.color = self.color.gamma_multiply(a.clamp(0.0, 1.0));
        self
    }
}

/// Points around a rounded rectangle, clockwise from the top left, with
/// their outward normals: denser near the corners, where shadows change.
pub(super) fn w_outline(rect: Rect, radius: f32, near: f32) -> Vec<(Pos2, Vec2)> {
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
    let segs = ((r / 2.5).ceil() as usize).clamp(2, 10);
    let corners = [
        (pos2(rect.right() - r, rect.top() + r), -90f32),
        (pos2(rect.right() - r, rect.bottom() - r), 0.0),
        (pos2(rect.left() + r, rect.bottom() - r), 90.0),
        (pos2(rect.left() + r, rect.top() + r), 180.0),
    ];
    let mut out = Vec::new();
    for (i, &(c, a0)) in corners.iter().enumerate() {
        for k in 0..=segs {
            let a = (a0 + 90.0 * k as f32 / segs as f32).to_radians();
            let n = vec2(a.cos(), a.sin());
            out.push((c + n * r, n));
        }
        // The edge to the next corner.
        let (from, n) = *out.last().unwrap();
        let next = corners[(i + 1) % 4];
        let a1 = (next.1).to_radians();
        let to = next.0 + vec2(a1.cos(), a1.sin()) * r;
        let len = (to - from).length();
        if len > 1.0 {
            let dir = (to - from) / len;
            let mut s: Vec<f32> = Vec::new();
            for f in [0.15, 0.35, 0.6, 1.0, 1.5, 2.2] {
                s.push(near * f);
                s.push(len - near * f);
            }
            let step = (near * 2.5).max(24.0);
            let mut x = step;
            while x < len {
                s.push(x);
                x += step;
            }
            s.retain(|&v| v > 0.5 && v < len - 0.5);
            s.sort_by(f32::total_cmp);
            s.dedup_by(|a, b| (*a - *b).abs() < 1.0);
            out.extend(s.into_iter().map(|v| (from + dir * v, n)));
        }
    }
    out
}

/// Signed distance from `q` to a rounded rectangle (negative inside).
pub(super) fn w_sdf(rect: Rect, r: f32, q: Pos2) -> f32 {
    let c = rect.center();
    let h = (rect.size() / 2.0).max(Vec2::ZERO);
    let r = r.min(h.x).min(h.y).max(0.0);
    let dx = (q.x - c.x).abs() - (h.x - r);
    let dy = (q.y - c.y).abs() - (h.y - r);
    vec2(dx.max(0.0), dy.max(0.0)).length() + dx.max(dy).min(0.0) - r
}

/// The normal distribution's CDF.
pub(super) fn w_phi(x: f32) -> f32 {
    // Abramowitz & Stegun 7.1.26 for erf.
    let z = x / std::f32::consts::SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z.abs());
    let y = 1.0 - (((((1.061_405_4 * t - 1.453_152_1) * t) + 1.421_413_7) * t - 0.284_496_74) * t + 0.254_829_6) * t * (-z * z).exp();
    0.5 * (1.0 + y.copysign(z))
}

/// A CSS `box-shadow` of a rounded rectangle, drawn only where CSS draws
/// it: outside the box for an outer shadow (so a see-through card stays
/// clear), inside for an inset one.
pub(super) fn w_shadow(rect: Rect, radius: f32, s: WShadow) -> egui::Shape {
    if s.color.a() == 0 || !rect.is_positive() {
        return egui::Shape::Noop;
    }
    let sigma = (s.blur / 2.0).max(0.4);
    let moved = rect.translate(vec2(s.x, s.y));
    let (caster, cr) = if s.inset {
        (moved.shrink(s.spread), (radius - s.spread).max(0.0))
    } else {
        (moved.expand(s.spread), (radius + s.spread).max(0.0))
    };
    let cover = |q: Pos2| w_phi(-w_sdf(caster, cr, q) / sigma);
    let reach = s.x.abs().max(s.y.abs()) + s.spread.abs() + 3.0 * sigma + 1.0;
    let depth = if s.inset { reach.min(rect.width().min(rect.height()) / 2.0) } else { reach };
    let rings = ((depth / 1.5).ceil() as usize).clamp(3, 10);
    let outline = w_outline(rect, radius, depth);
    let n = outline.len() as u32;
    let mut mesh = egui::Mesh::default();
    for k in 0..=rings {
        let d = depth * (k as f32 / rings as f32).powf(1.5);
        for &(q, nrm) in &outline {
            let v = if s.inset { q - nrm * d } else { q + nrm * d };
            let a = if s.inset { 1.0 - cover(v) } else { cover(v) };
            mesh.colored_vertex(v, s.color.gamma_multiply(a));
        }
    }
    for k in 0..rings as u32 {
        for i in 0..n {
            let j = (i + 1) % n;
            let (a, b, c, d) = (k * n + i, k * n + j, (k + 1) * n + i, (k + 1) * n + j);
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }
    }
    egui::Shape::mesh(mesh)
}

/// CSS `box-shadow: inset 0 1px 0 color` (top) or `inset 0 -1px 0 color`
/// (bottom): a 1px hairline tucked `inset` points inside the box, generated in
/// monotonic angle order and fading smoothly to zero before the side midpoints.
pub(super) fn w_edge_light(rect: Rect, radius: f32, color: Color32, top: bool, inset: f32) -> egui::Shape {
    use egui::epaint::{PathShape, PathStroke};
    if color.a() == 0 || !rect.is_positive() {
        return egui::Shape::Noop;
    }
    let r = rect.shrink(inset);
    if !r.is_positive() {
        return egui::Shape::Noop;
    }
    let rad = (radius - inset).max(0.0).min(r.width() / 2.0).min(r.height() / 2.0);
    let mut points = Vec::new();
    if rad <= 0.0 {
        if top {
            points.push(pos2(r.left(), r.top()));
            points.push(pos2(r.right(), r.top()));
        } else {
            points.push(pos2(r.right(), r.bottom()));
            points.push(pos2(r.left(), r.bottom()));
        }
    } else {
        let segs = ((rad / 2.0).ceil() as usize).clamp(6, 16);
        let corners = if top {
            [(pos2(r.left() + rad, r.top() + rad), 180.0f32), (pos2(r.right() - rad, r.top() + rad), 270.0f32)]
        } else {
            [(pos2(r.right() - rad, r.bottom() - rad), 0.0f32), (pos2(r.left() + rad, r.bottom() - rad), 90.0f32)]
        };
        for (c, a0) in corners {
            for k in 0..=segs {
                let a = (a0 + 90.0 * k as f32 / segs as f32).to_radians();
                let pt = c + rad * vec2(a.cos(), a.sin());
                if points.last().is_none_or(|prev: &Pos2| (*prev - pt).length_sq() > 1e-6) {
                    points.push(pt);
                }
            }
        }
    }
    let stroke = PathStroke::new_uv(1.0, move |_, q| {
        let k = if rad <= 0.0 {
            1.0
        } else if top {
            ((r.top() + rad - q.y) / rad).clamp(0.0, 1.0)
        } else {
            ((q.y - (r.bottom() - rad)) / rad).clamp(0.0, 1.0)
        };
        color.gamma_multiply(k * k)
    });
    egui::Shape::Path(PathShape { points, closed: false, fill: Color32::TRANSPARENT, stroke })
}

/// The light that follows the pointer over a card (`radial-gradient(…
/// circle at the pointer, sheen, transparent)`), kept inside its corners.
pub(super) fn w_sheen(rect: Rect, radius: f32, at: Pos2, reach: f32, color: Color32) -> egui::Shape {
    let area = rect.intersect(Rect::from_center_size(at, Vec2::splat(2.0 * reach)));
    if !area.is_positive() || color.a() == 0 {
        return egui::Shape::Noop;
    }
    let step = 14.0;
    let nx = (area.width() / step).ceil().max(1.0) as u32;
    let ny = (area.height() / step).ceil().max(1.0) as u32;
    let r = radius.min(rect.width() / 2.0).min(rect.height() / 2.0);
    let inside = |q: Pos2| {
        let cx = q.x.clamp(rect.left() + r, rect.right() - r);
        let cy = q.y.clamp(rect.top() + r, rect.bottom() - r);
        let c = pos2(cx, cy);
        let v = q - c;
        if v.length() > r { c + v.normalized() * r } else { q }
    };
    let mut mesh = egui::Mesh::default();
    for j in 0..=ny {
        for i in 0..=nx {
            let q = inside(pos2(
                area.left() + area.width() * i as f32 / nx as f32,
                area.top() + area.height() * j as f32 / ny as f32,
            ));
            let a = (1.0 - (q - at).length() / reach).max(0.0);
            mesh.colored_vertex(q, color.gamma_multiply(a));
        }
    }
    for j in 0..ny {
        for i in 0..nx {
            let a = j * (nx + 1) + i;
            let (b, c, d) = (a + 1, a + nx + 1, a + nx + 2);
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(b, d, c);
        }
    }
    egui::Shape::mesh(mesh)
}

/// A status dot (`.pdot`): 7px, with a glow of its own colour unless it is grey.
pub(super) fn w_dot(p: &egui::Painter, at: Pos2, c: Color32) {
    if c != pal().gone {
        p.add(w_shadow(Rect::from_center_size(at, Vec2::splat(7.0)), 3.5, WShadow::outer(0.0, 0.0, 6.0, 0.0, c)));
    }
    p.circle_filled(at, 3.5, c);
}

/// Draws the icon `c` centred on `at`, turned by `angle` (radians, clockwise).
pub(super) fn w_glyph(p: &egui::Painter, at: Pos2, c: char, size: f32, color: Color32, angle: f32) {
    let g = p.layout_no_wrap(c.to_string(), FontId::new(size, FontFamily::Name(ICONS.into())), color);
    let pos = at - g.size() / 2.0;
    p.add(egui::epaint::TextShape::new(pos, g, color).with_angle_and_anchor(angle, Align2::CENTER_CENTER));
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    Normal,
    /// The main action: light on the dark theme, dark on the light one.
    Primary,
    /// No fill until the pointer is on it.
    Ghost,
    /// Ends or deletes something.
    Danger,
    Link,
}

/// A pill button (the demo's `button`), its looks `.primary`, `.soft`,
/// `.ghost`, `.danger`, `.link`.
pub(super) struct Btn<'a> {
    pub(super) text: &'a str,
    pub(super) icon: Option<char>,
    pub(super) trail_icon: Option<char>,
    pub(super) look: Look,
    pub(super) small: bool,
    pub(super) min_width: f32,
    pub(super) enabled: bool,
    pub(super) color: Option<Color32>,
    /// The accessible name, when the text alone would repeat on every row.
    pub(super) name: Option<String>,
    pub(super) height: Option<f32>,
    pub(super) busy: bool,
}

impl<'a> Btn<'a> {
    pub(super) fn new(text: &'a str) -> Self {
        Btn { text, icon: None, trail_icon: None, look: Look::Normal, small: false, min_width: 0.0, enabled: true, color: None, name: None, height: None, busy: false }
    }

    /// A turning ring before the text (`<span class="spin">`): it is at it.
    pub(super) fn busy(mut self) -> Self {
        self.busy = true;
        self
    }

    pub(super) fn look(mut self, look: Look) -> Self {
        self.look = look;
        self
    }

    pub(super) fn icon(mut self, c: char) -> Self {
        self.icon = Some(c);
        self
    }

    pub(super) fn trail_icon(mut self, c: char) -> Self {
        self.trail_icon = Some(c);
        self
    }

    pub(super) fn min_width(mut self, w: f32) -> Self {
        self.min_width = w;
        self
    }

    pub(super) fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub(super) fn color(mut self, c: Color32) -> Self {
        self.color = Some(c);
        self
    }

    pub(super) fn name(mut self, name: String) -> Self {
        self.name = Some(name);
        self
    }

    /// Another height than 32 (the demo's 30, 28, 26); the text gets smaller with it.
    pub(super) fn height(mut self, h: f32) -> Self {
        self.height = Some(h);
        self
    }

    pub(super) fn show(self, ui: &mut egui::Ui) -> egui::Response {
        let h = self.height.unwrap_or(if self.small { 22.0 } else { 32.0 });
        let size = if h >= 32.0 {
            13.0
        } else if h >= 29.0 {
            12.5
        } else {
            12.0
        };
        let pad = if self.look == Look::Link || (h <= 28.0 && !self.small) {
            10.0
        } else if self.small {
            9.0
        } else {
            14.0
        };
        let icon_size: f32 = if h >= 30.0 { 14.0 } else { 13.0 };
        let trail_size = (icon_size - 2.0).max(10.0);
        let g = ui.painter().layout_no_wrap(self.text.to_string(), font(size), Color32::PLACEHOLDER);
        let icon_w = if self.busy {
            13.0 + 6.0
        } else if self.icon.is_some() {
            icon_size + 6.0
        } else {
            0.0
        };
        let trail_w = if self.trail_icon.is_some() { trail_size + 5.0 } else { 0.0 };
        let w = (g.size().x + icon_w + trail_w + 2.0 * pad).max(self.min_width);
        let on = self.enabled && ui.is_enabled();
        let (rect, r) = ui.allocate_exact_size(vec2(w, h), if on { Sense::click() } else { Sense::hover() });
        let name = self.name.unwrap_or_else(|| self.text.to_string());
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, &name));
        let ctx = ui.ctx().clone();
        let hot = on && (r.hovered() || r.has_focus());
        let down = on && r.is_pointer_button_down_on();
        // Fills and colours take .2s; a press shrinks in .1s and springs back in .45s.
        let ht = w_anim(&ctx, r.id.with("hot"), hot as u8 as f32, 0.2, W_EASE);
        let press = w_anim(&ctx, r.id.with("down"), down as u8 as f32, if down { 0.1 } else { 0.45 }, W_SPRING);
        let scale = 1.0 - 0.07 * press;
        let br = Rect::from_center_size(rect.center(), rect.size() * scale);
        let rad = br.height() / 2.0;
        let c = pal();
        let none = Color32::TRANSPARENT;
        // A disabled parent already fades everything; a button turned off fades itself.
        let mut p = ui.painter().clone();
        if !self.enabled {
            p.multiply_opacity(0.42);
        }
        let light = theme::light();
        let text = match self.look {
            Look::Normal if self.color == Some(c.green) => {
                p.rect(br, rad, c.green_tint, Stroke::new(1.0, c.green_tint), StrokeKind::Inside);
                c.green
            }
            Look::Normal => {
                p.rect(br, rad, c.fill.lerp_to_gamma(c.fill_hover, ht), Stroke::new(1.0, c.stroke), StrokeKind::Inside);
                let rim = if light { rgba(0xffffff, 0.80) } else { c.btn_rim };
                p.add(w_edge_light(br, rad, rim, true, 1.0));
                c.text
            }
            Look::Primary => {
                if on {
                    let sh = if light {
                        WShadow::outer(0.0, 1.0, 3.0, 0.0, rgba(0x000000, 0.08))
                    } else {
                        WShadow::outer(0.0, 1.5, 4.0, 0.0, rgba(0x000000, 0.24))
                    };
                    p.add(w_shadow(br, rad, sh));
                }
                let fill = c.btn_primary.lerp_to_gamma(c.btn_primary_hover, ht);
                let border = if light { rgba(0x000000, 0.10) } else { rgba(0xffffff, 0.14) };
                p.rect(br, rad, fill, Stroke::new(1.0, border), StrokeKind::Inside);
                c.on_accent
            }
            Look::Ghost => {
                p.rect_filled(br, rad, none.lerp_to_gamma(c.fill, ht));
                c.text2.lerp_to_gamma(c.text, ht)
            }
            Look::Danger => {
                let k = if hot { 1.15 } else { 1.0 };
                let danger_border = if light { rgba(0xe0352b, 0.18) } else { rgba(0xff6961, 0.22) };
                p.rect(br, rad, w_bright(c.red_tint, k), Stroke::new(1.0, danger_border), StrokeKind::Inside);
                w_bright(c.danger, k)
            }
            Look::Link => {
                p.rect_filled(br, rad, none.lerp_to_gamma(w_accent_tint(), ht));
                w_accent_text()
            }
        };
        let text = self.color.unwrap_or(text);
        let g = if scale == 1.0 { g } else { p.layout_no_wrap(self.text.to_string(), font(size * scale), Color32::PLACEHOLDER) };
        let icon_w = icon_w * scale;
        let trail_w = trail_w * scale;
        let mut x = br.center().x - (icon_w + g.size().x + trail_w) / 2.0;
        if self.busy {
            let spin_col = if matches!(self.look, Look::Primary) { text } else { w_accent_text() };
            w_spin(&p, pos2(x + 6.5 * scale, br.center().y), 5.5 * scale, 2.0, spin_col);
            x += icon_w;
        } else if let Some(ch) = self.icon {
            glyph(&p, pos2(x + icon_size * scale / 2.0, br.center().y), ch, icon_size * scale, text);
            x += icon_w;
        }
        let text_w = g.size().x;
        p.galley(pos2(x, br.center().y - g.size().y / 2.0), g, text);
        if let Some(ch) = self.trail_icon {
            let tx = x + text_w + 5.0 * scale + trail_size * scale / 2.0;
            glyph(&p, pos2(tx, br.center().y + 0.5 * scale), ch, trail_size * scale, text);
        }
        if on { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r }
    }
}

/// A round button with an icon (`button.icon`): no fill until the pointer
/// is on it. `red`: it deletes something, and turns red under the pointer.
pub(super) fn icon_button(ui: &mut egui::Ui, c: char, size: f32, icon: f32, name: &str, red: bool) -> egui::Response {
    let on = ui.is_enabled();
    let (rect, r) = ui.allocate_exact_size(Vec2::splat(size), if on { Sense::click() } else { Sense::hover() });
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, name));
    let ctx = ui.ctx().clone();
    let hot = on && (r.hovered() || r.has_focus());
    let down = on && r.is_pointer_button_down_on();
    let ht = w_anim(&ctx, r.id.with("hot"), hot as u8 as f32, 0.2, W_EASE);
    let press = w_anim(&ctx, r.id.with("down"), down as u8 as f32, if down { 0.1 } else { 0.45 }, W_SPRING);
    let scale = 1.0 - 0.07 * press;
    let br = Rect::from_center_size(rect.center(), rect.size() * scale);
    let p = pal();
    let (fill, color) = if red { (p.red_tint, p.danger) } else { (p.fill, p.text) };
    let painter = ui.painter();
    painter.rect_filled(br, br.height() / 2.0, Color32::TRANSPARENT.lerp_to_gamma(fill, ht));
    glyph(painter, br.center(), c, icon * scale, p.text2.lerp_to_gamma(color, ht));
    let r = r.on_hover_text(name);
    if on { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r }
}

/// An on/off switch (`.sw`, iOS 26 style): off, a darkened track sunk in;
/// on, a bright glass track. The white knob springs across, and while
/// pressed it stretches and turns into a glass lens.
pub(super) fn switch(ui: &mut egui::Ui, on: &mut bool, enabled: bool, name: &str) -> egui::Response {
    let (rect, mut r) = ui.allocate_exact_size(vec2(46.0, 28.0), if enabled { Sense::click() } else { Sense::hover() });
    if enabled && r.clicked() {
        *on = !*on;
        r.mark_changed();
    }
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, enabled, *on, name));
    let ctx = ui.ctx().clone();
    let id = r.id;
    let down = enabled && r.is_pointer_button_down_on();
    let left = w_anim(&ctx, id.with("left"), if !*on { 2.0 } else if down { 14.0 } else { 20.0 }, 0.42, W_SPRING);
    let kw = w_anim(&ctx, id.with("w"), if down { 30.0 } else { 24.0 }, 0.3, W_SPRING);
    let ks = w_anim(&ctx, id.with("s"), if down { 1.22 } else { 1.0 }, 0.35, W_SPRING);
    let lens = w_anim(&ctx, id.with("lens"), down as u8 as f32, 0.25, W_CSS_EASE);
    // The track's colour is the off colour fading (.3s); the on gradient
    // and the shadows switch at once, as CSS does.
    let off = w_anim(&ctx, id.with("bg"), if *on { 0.0 } else { 1.0 }, 0.3, W_EASE);
    let c = pal();
    let light = theme::light();
    let mut p = ui.painter().clone();
    if !enabled {
        p.multiply_opacity(0.35);
    }
    let rad = 14.0;
    p.rect_filled(rect, rad, c.switch_off.gamma_multiply(off));
    if *on {
        p.rect_filled(rect, rad, c.switch_on);
    }
    match (light, *on) {
        (false, false) => {
            p.add(w_shadow(rect, rad, WShadow::inset(0.0, 1.0, 2.0, 0.0, rgba(0x000000, 0.28))));
            p.rect_stroke(rect, rad, Stroke::new(1.0, rgba(0xffffff, 0.07)), StrokeKind::Inside);
        }
        (false, true) => {
            p.rect_stroke(rect, rad, Stroke::new(1.0, rgba(0xffffff, 0.14)), StrokeKind::Inside);
        }
        (true, false) => {
            p.add(w_shadow(rect, rad, WShadow::inset(0.0, 1.0, 2.0, 0.0, rgba(0x000000, 0.12))));
        }
        (true, true) => {
            p.rect_stroke(rect, rad, Stroke::new(1.0, rgba(0x000000, 0.08)), StrokeKind::Inside);
        }
    }
    let knob = Rect::from_min_size(pos2(rect.left() + left, rect.top() + 2.0), vec2(kw, 24.0));
    let knob = Rect::from_center_size(knob.center(), knob.size() * ks);
    let kr = knob.height() / 2.0;
    for s in [WShadow::outer(0.0, 3.0, 8.0, 0.0, rgba(0x000000, 0.2)), WShadow::outer(0.0, 1.0, 1.0, 0.0, rgba(0x000000, 0.1))] {
        p.add(w_shadow(knob, kr, s.alpha(1.0 - lens)));
    }
    p.add(w_shadow(knob, kr, WShadow::outer(0.0, 6.0, 16.0, 0.0, rgba(0x000000, 0.22)).alpha(lens)));
    let knob_col = c.on_accent.lerp_to_gamma(Color32::WHITE, off);
    p.rect_filled(knob, kr, knob_col.lerp_to_gamma(rgba(0xffffff, 0.28), lens));
    if lens > 0.0 {
        p.add(w_shadow(knob, kr, WShadow::inset(0.0, 2.0, 3.0, 0.0, rgba(0xffffff, 0.55)).alpha(lens)));
        p.rect_stroke(knob, kr, Stroke::new(1.0, rgba(0xffffff, 0.85).gamma_multiply(lens)), StrokeKind::Inside);
    }
    if enabled { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r }
}

/// Shows `add` while `open`, the way the demo's `slide-down` does: at its
/// full height at once, sliding down 8px and fading in over .3s; gone at
/// once when closed.
pub(super) fn reveal(ui: &mut egui::Ui, id: Id, open: bool, gap: f32, add: impl FnOnce(&mut egui::Ui)) {
    let t = w_anim(ui.ctx(), id, open as u8 as f32, if open { 0.3 } else { 0.0 }, W_EASE_OUT);
    if !open {
        return;
    }
    let w = ui.available_width();
    let top = ui.cursor().min;
    let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(top + vec2(0.0, -8.0 * (1.0 - t)), vec2(w, f32::INFINITY))));
    if t < 1.0 {
        child.multiply_opacity(t);
    }
    add(&mut child);
    let h = child.min_rect().height();
    ui.allocate_space(vec2(w, h + gap));
}

#[derive(Clone, Copy)]
pub(super) enum Tint {
    Red,
    Blue,
    #[cfg(windows)]
    TransferCard,
}

/// What a banner or a settings line starts with.
#[derive(Clone, Copy)]
pub(super) enum Lead {
    Icon(char),
    Dot(Color32),
    Spin,
    /// The network check's heartbeat line.
    Pulse,
}

/// A banner (`.banner.red/.blue/.amber`): what is going on now, on a soft
/// tint of its colour, with its buttons on the right.
pub(super) fn banner(ui: &mut egui::Ui, tint: Tint, lead: Lead, text: &str, buttons: impl FnOnce(&mut egui::Ui)) {
    banner_with_progress(ui, tint, lead, text, None, buttons);
}

pub(super) fn banner_with_progress(
    ui: &mut egui::Ui, tint: Tint, lead: Lead, text: &str, progress: Option<f32>,
    buttons: impl FnOnce(&mut egui::Ui),
) {
    let c = pal();
    let (fill, fg) = match tint {
        Tint::Red => (c.red_tint, c.danger),
        #[cfg(windows)]
        Tint::TransferCard => (c.card, super::devices::dev_blue_text()),
        Tint::Blue => (w_accent_tint(), w_accent_text()),
    };
    // `slide-down .4s var(--spring-soft)` when it shows up (it was not
    // drawn the frame before): 8px down into place while it fades in.
    let id = ui.next_auto_id().with("banner");
    let (now, pass) = (ui.input(|i| i.time), ui.ctx().cumulative_pass_nr());
    let start = ui.ctx().data_mut(|d| {
        let (start, last) = d.get_temp::<(f64, u64)>(id).unwrap_or((now, 0));
        let start = if last + 1 < pass { now } else { start };
        d.insert_temp(id, (start, pass));
        start
    });
    let k = W_SPRING_SOFT.at(((now - start) / 0.4) as f32);
    if now - start < 0.4 {
        ui.ctx().request_repaint();
    }
    let w = ui.available_width();
    let top = ui.cursor().min;
    let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(top + vec2(0.0, -8.0 * (1.0 - k)), vec2(w, f32::INFINITY))));
    if k < 1.0 {
        child.multiply_opacity(k.clamp(0.0, 1.0));
    }
    Frame::new()
        .fill(fill)
        .stroke(Stroke::new(1.0, fill))
        .corner_radius(16)
        .inner_margin(Margin { left: 16, right: 10, top: 10, bottom: 10 })
        .show(&mut child, |ui| {
            ui.set_width(ui.available_width());
            let row = 34.0;
            let full = ui.available_rect_before_wrap();
            let mut acts = ui.new_child(
                UiBuilder::new()
                    .max_rect(Rect::from_min_size(full.min, vec2(full.width(), row)))
                    .layout(Layout::right_to_left(Align::Center)),
            );
            acts.spacing_mut().item_spacing.x = 8.0;
            buttons(&mut acts);
            let btn_left = if acts.min_rect().width() > 0.0 { acts.min_rect().left() - 12.0 } else { full.right() };
            let icon_r = Rect::from_min_size(full.min, vec2(20.0, row));
            match lead {
                Lead::Icon(ch) => {
                    if !matches!(tint, Tint::Blue) {
                        // `drop-shadow(0 0 6px …)`: a soft halo of the icon's colour.
                        ui.painter().circle_filled(icon_r.center(), 9.0, fg.gamma_multiply(0.10));
                    }
                    glyph(ui.painter(), icon_r.center(), ch, 18.0, fg);
                }
                Lead::Spin => spin(ui, icon_r.center(), 8.0, 2.0, w_accent_text()),
                Lead::Pulse => set_pulse(ui.painter(), icon_r.center(), 20.0, fg),
                Lead::Dot(col) => w_dot(ui.painter(), icon_r.center(), col),
            }
            let text_x = full.left() + 20.0 + 12.0;
            let label_w = (btn_left - text_x).max(40.0);
            let g = if progress.is_some() {
                let mut job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font(14.0), c.text);
                job.wrap.max_width = label_w;
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let r = Rect::from_min_size(pos2(text_x, full.top()), vec2(label_w, row));
                ui.interact(r, id.with("transfer-metrics"), Sense::hover()).on_hover_text(text);
                ui.fonts_mut(|f| f.layout_job(job))
            } else { ui.painter().layout(text.to_string(), font(14.0), c.text, label_w) };
            let gh = g.size().y;
            let top_pad = ((row - gh) / 2.0).max(0.0);
            ui.painter().galley(pos2(text_x, full.top() + top_pad), g, c.text);
            let total_h = (top_pad + gh).max(acts.min_rect().height()).max(row);
            ui.allocate_exact_size(vec2(full.width(), total_h), Sense::hover());
            if let Some(fraction) = progress {
                // Use the original banner's bottom padding instead of adding a row.
                let track = Rect::from_min_size(pos2(full.left(), full.top() + total_h + 2.0), vec2(full.width(), 4.0));
                let blue = Color32::from_rgb(34, 95, 212);
                ui.painter().rect_filled(track, 2.0, blue.gamma_multiply(0.17));
                if fraction > 0.0 {
                    let fill = Rect::from_min_size(track.min, vec2(track.width() * fraction.clamp(0.0, 1.0), track.height()));
                    ui.painter().rect_filled(fill, 2.0, blue);
                }
            }
        });
    let h = child.min_rect().height();
    ui.allocate_space(vec2(w, h));
}

/// A section's title, with a note after it.
pub(super) fn section_head(ui: &mut egui::Ui, title: &str, note: Option<&str>) {
    section_head_with(ui, title, note, |_| {});
}

/// A section's title, with a note after it and optional controls on the
/// right (`.sh`: 6 in from both sides, 9 above what follows).
pub(super) fn section_head_with(ui: &mut egui::Ui, title: &str, note: Option<&str>, right: impl FnOnce(&mut egui::Ui)) {
    let c = pal();
    let w = ui.available_width();
    let top = ui.cursor().min;
    let mut acts = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_size(top, vec2(w - 6.0, 26.0)))
            .layout(Layout::right_to_left(Align::Center)),
    );
    right(&mut acts);
    let line = if acts.min_rect().width() > 0.0 { 26.0 } else { 19.0 };
    let cy = top.y + line / 2.0;
    let p = ui.painter();
    let g = p.layout_no_wrap(title.to_string(), font(13.0), c.text);
    let tw = g.size().x;
    p.galley(pos2(top.x + 6.0, cy - g.size().y / 2.0), g, c.text);
    if let Some(n) = note {
        let g = p.layout_no_wrap(n.to_string(), font(12.0), c.text3);
        p.galley(pos2(top.x + 6.0 + tw + 8.0, cy - g.size().y / 2.0), g, c.text3);
    }
    let gap = (9.0 - ui.spacing().item_spacing.y).max(0.0);
    ui.allocate_exact_size(vec2(w, line + gap), Sense::hover());
}

/// The card that holds a section's rows or lines (`.group`).
pub(super) fn group(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    group_highlighted(ui, 0.0, add)
}

/// Where the lines of the card being drawn put their hover (rect, 0..1),
/// for the card to paint under them, clipped to its corners.
pub(super) fn set_rows_id() -> Id {
    Id::new("set_rows")
}

/// Gives the card's line at `rect` its hover (`.item:hover`, .2s), drawn
/// by the card under its lines.
pub(super) fn set_row_hover(ui: &egui::Ui, rect: Rect, id: Id, hot: bool) {
    let ht = w_anim(ui.ctx(), id.with("hot"), hot as u8 as f32, 0.2, W_EASE);
    set_row_fill(ui, rect, ht);
}

/// Has the card paint `rect` with the hover colour at `t` (0..1).
pub(super) fn set_row_fill(ui: &egui::Ui, rect: Rect, t: f32) {
    if t > 0.0 {
        ui.ctx().data_mut(|d| {
            if let Some(rows) = d.get_temp_mut_or_default::<Option<Vec<(Rect, f32)>>>(set_rows_id()) {
                rows.push((rect, t));
            }
        });
    }
}

/// `hi`: how much the card still shows it was jumped to (1 to 0): a ring
/// of the accent and a glow, fading back to the card's shadow.
pub(super) fn group_highlighted(ui: &mut egui::Ui, hi: f32, add: impl FnOnce(&mut egui::Ui)) -> egui::Response {
    let under = ui.painter().add(egui::Shape::Noop);
    ui.ctx().data_mut(|d| d.insert_temp::<Option<Vec<(Rect, f32)>>>(set_rows_id(), Some(Vec::new())));
    let r = Frame::new()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;
            add(ui);
        })
        .response;
    let rows = ui.ctx().data_mut(|d| d.remove_temp::<Option<Vec<(Rect, f32)>>>(set_rows_id())).flatten().unwrap_or_default();
    let rect = r.rect;
    let rad = SET_RADIUS;
    let c = pal();
    let mut shapes = vec![w_shadow(rect, rad, w_shadow_sm().alpha(1.0 - hi))];
    if hi > 0.0 {
        shapes.push(w_shadow(rect, rad, WShadow::outer(0.0, 0.0, 30.0, 0.0, w_accent_glow()).alpha(hi)));
    }
    shapes.push(egui::Shape::rect_filled(rect, rad, c.card));
    for (row, t) in rows {
        let row = row.intersect(rect);
        if !row.is_positive() || t <= 0.0 {
            continue;
        }
        let top = if row.top() - rect.top() < 1.0 { rad as u8 } else { 0 };
        let bottom = if rect.bottom() - row.bottom() < 1.0 { rad as u8 } else { 0 };
        let corners = CornerRadius { nw: top, ne: top, sw: bottom, se: bottom };
        shapes.push(egui::Shape::rect_filled(row, corners, w_row_hover().gamma_multiply(t)));
    }
    // The light under the pointer fades in over .3s and stays where it left.
    let at_id = r.id.with("sheen_at");
    let pointer = ui.ctx().pointer_hover_pos().filter(|q| rect.contains(*q) && ui.rect_contains_pointer(rect));
    if let Some(q) = pointer {
        ui.ctx().data_mut(|d| d.insert_temp(at_id, q));
    }
    let st = w_anim(ui.ctx(), r.id.with("sheen"), pointer.is_some() as u8 as f32, 0.3, W_EASE);
    if st > 0.0 {
        let at = ui.ctx().data(|d| d.get_temp::<Pos2>(at_id)).unwrap_or(rect.center());
        shapes.push(w_sheen(rect, rad, at, 216.0, c.sheen.gamma_multiply(st)));
    }
    ui.painter().set(under, egui::Shape::Vec(shapes));
    set_rim(ui.painter(), rect, rad);
    if hi > 0.0 {
        ui.painter().rect_stroke(rect, rad, Stroke::new(2.0, w_accent().gamma_multiply(hi)), StrokeKind::Outside);
    }
    r
}

/// The rim of a settings card: `linear-gradient(165deg, rim-hi, rim-mid
/// 28%, transparent 55%, rim-lo)`, 1px inside its edge.
pub(super) fn set_rim(p: &egui::Painter, rect: Rect, radius: f32) {
    use egui::epaint::{CornerRadiusF32, PathShape, PathStroke, tessellator::path::rounded_rectangle};
    let mut points = Vec::new();
    rounded_rectangle(&mut points, rect.shrink(0.5), CornerRadiusF32::same((radius - 0.5).max(0.0)));
    let a = 165f32.to_radians();
    let dir = vec2(a.sin(), -a.cos());
    let len = (rect.width() * dir.x.abs() + rect.height() * dir.y.abs()).max(1.0);
    let center = rect.center();
    let c = pal();
    let stops = [(0.0, c.rim_hi), (0.28, c.rim_mid), (0.55, Color32::TRANSPARENT), (1.0, c.rim_lo)];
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

/// Corners of the settings cards.
pub(super) const SET_RADIUS: f32 = 16.0;

/// `text` wrapped at `width`, each line `line` high (the demo's line-height).
pub(super) fn set_text(ui: &egui::Ui, text: &str, font: FontId, color: Color32, line: f32, width: f32) -> Arc<Galley> {
    let mut job = LayoutJob::default();
    job.wrap.max_width = width;
    job.append(text, 0.0, TextFormat { font_id: font, color, line_height: Some(line), ..Default::default() });
    ui.painter().layout_job(job)
}

/// A section's title on the settings page (`.sh`): bold 13px, then a 12px
/// note in the third text colour, 9px above the card.
pub(super) fn set_head(ui: &mut egui::Ui, title: &str, note: Option<&str>) {
    set_head_with(ui, title, note, 0.0, |_| {});
}

/// The same with controls `right_h` high at its end, all centred on one line.
pub(super) fn set_head_with(ui: &mut egui::Ui, title: &str, note: Option<&str>, right_h: f32, right: impl FnOnce(&mut egui::Ui)) {
    let c = pal();
    let w = ui.available_width();
    let row_h = right_h.max(18.85);
    let (rect, _) = ui.allocate_exact_size(vec2(w, row_h + 9.0), Sense::hover());
    let row = Rect::from_min_size(rect.min + vec2(6.0, 0.0), vec2(w - 12.0, row_h));
    let mut acts = ui.new_child(UiBuilder::new().max_rect(row).layout(Layout::right_to_left(Align::Center)));
    acts.spacing_mut().item_spacing.x = 8.0;
    right(&mut acts);
    let end = if acts.min_rect().width() > 0.0 { acts.min_rect().left() - 8.0 } else { row.right() };
    let p = ui.painter();
    let t = p.layout_no_wrap(title.to_string(), font(13.0), c.text);
    let tw = t.size().x;
    p.galley(pos2(row.left(), row.center().y - t.size().y / 2.0), t, c.text);
    if let Some(n) = note {
        let x = row.left() + tw + 8.0;
        let g = one_line(ui, n, font(12.0), c.text3, end - x);
        ui.painter().galley(pos2(x, row.center().y - g.size().y / 2.0), g, c.text3);
    }
}

/// A subtle external link placed on the right edge of a settings section header.
pub(super) fn set_head_link(ui: &mut egui::Ui, label: &str, url: &str) -> egui::Response {
    let c = pal();
    let icon_size = 10.0;
    let gap = 3.0;
    let g = ui.painter().layout_no_wrap(label.to_string(), font(12.0), Color32::PLACEHOLDER);
    let tw = g.size().x;
    let th = g.size().y;
    let (rect, r) = ui.allocate_exact_size(vec2(tw + gap + icon_size, 18.85), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
    let hot = r.hovered() || r.has_focus();
    let col = if hot { w_accent_text() } else { c.text3 };
    let p = ui.painter();
    let ty = rect.center().y - th / 2.0;
    p.galley(pos2(rect.left(), ty), g, col);
    glyph(p, pos2(rect.left() + tw + gap + icon_size / 2.0, rect.center().y + 0.5), ic::OPEN_EXTERNAL, icon_size, col);
    if hot {
        let y = (ty + th).min(rect.bottom() - 0.5);
        p.line_segment([pos2(rect.left(), y), pos2(rect.left() + tw, y)], Stroke::new(1.0, col));
    }
    r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(url)
}

/// The settings page's title (`h1`): bold 22px, 14px above what follows.
pub(super) fn set_title(ui: &mut egui::Ui, title: &str) {
    let c = pal();
    let g = ui.painter().layout_no_wrap(title.to_string(), bold(22.0), c.text);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 28.0 + 14.0), Sense::hover());
    ui.painter().galley(pos2(rect.left(), rect.top() + (28.0 - g.size().y) / 2.0), g, c.text);
}

/// A text field (`input.field`): the field fill with a 1px line inside;
/// focused, a brighter fill, a 1.5px accent ring and a 4px tint around
/// it, both in .2s.
pub(super) fn set_field(ui: &mut egui::Ui, edit: TextEdit<'_>, size: Vec2, pad: i8, font: FontId, enabled: bool) -> egui::Response {
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let under = ui.painter().add(egui::Shape::Noop);
    // Margins are whole pixels: the text sits within half a pixel of the middle.
    let row_h = ui.ctx().fonts_mut(|f| f.row_height(&font));
    let m = ((size.y - row_h) / 2.0).floor().max(0.0);
    let inner = rect.shrink2(vec2(0.0, ((size.y - row_h - 2.0 * m) / 2.0).max(0.0)));
    let mut child = ui.new_child(UiBuilder::new().max_rect(inner).layout(Layout::top_down(Align::Min)));
    let frame = Frame::NONE.inner_margin(Margin { left: pad, right: pad, top: m as i8, bottom: m as i8 });
    let r = child.add_enabled(enabled, edit.font(font).text_color(pal().text).frame(frame).desired_width(size.x));
    let c = pal();
    let f = w_anim(ui.ctx(), r.id.with("focus"), r.has_focus() as u8 as f32, 0.2, W_EASE);
    let radius = 10.0;
    let mut shapes = Vec::new();
    if f > 0.0 {
        shapes.push(egui::Shape::rect_stroke(rect, radius, Stroke::new(4.0 * f, w_accent_tint().gamma_multiply(f)), StrokeKind::Outside));
    }
    shapes.push(egui::Shape::rect_filled(rect, radius, c.field.lerp_to_gamma(c.field_focus, f)));
    shapes.push(egui::Shape::rect_stroke(rect, radius, Stroke::new(1.0 + 0.5 * f, c.stroke.lerp_to_gamma(w_accent(), f)), StrokeKind::Inside));
    ui.painter().set(under, egui::Shape::Vec(shapes));
    r
}

/// Selects all of the text in the field `id`, as `input.select()` does.
pub(super) fn set_select_all(ctx: &egui::Context, id: Id, len: usize) {
    use egui::text::{CCursor, CCursorRange};
    let mut st = egui::text_edit::TextEditState::load(ctx, id).unwrap_or_default();
    st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
    st.store(ctx, id);
}

/// The seg's thumb gliding to the chosen one: a spring that runs a little past.
pub(super) const W_GLIDE: WEase = WEase(0.3, 1.3, 0.45, 1.0);

/// A segmented control (`.seg`): a sunk pill track, and a raised thumb
/// that glides (540ms) under the chosen option. Returns the one clicked.
pub(super) fn set_seg(ui: &mut egui::Ui, labels: &[&str], on: usize) -> Option<usize> {
    let c = pal();
    let gs: Vec<_> = labels
        .iter()
        .map(|l| ui.painter().layout_no_wrap(l.to_string(), font(12.5), Color32::PLACEHOLDER))
        .collect();
    let widths: Vec<f32> = gs.iter().map(|g| g.size().x + 28.0).collect();
    let total = widths.iter().sum::<f32>() + 2.0 * (labels.len().saturating_sub(1)) as f32 + 6.0;
    let (rect, r) = ui.allocate_exact_size(vec2(total, 34.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 17.0, c.field);
    p.rect_stroke(rect, 17.0, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
    let mut x = rect.left() + 3.0;
    let mut rects = Vec::new();
    for w in &widths {
        rects.push(Rect::from_min_size(pos2(x, rect.top() + 3.0), vec2(*w, 28.0)));
        x += w + 2.0;
    }
    // Animated relative to the track, so scrolling does not set it gliding.
    let tx = w_anim(ui.ctx(), r.id.with("x"), rects[on].left() - rect.left(), 0.54, W_GLIDE);
    let tw = w_anim(ui.ctx(), r.id.with("w"), widths[on], 0.54, W_GLIDE);
    let thumb = Rect::from_min_size(pos2(rect.left() + tx, rect.top() + 3.0), vec2(tw, 28.0));
    p.add(w_shadow(thumb, 14.0, WShadow::outer(0.0, 2.0, 8.0, 0.0, rgba(0x000000, 0.18))));
    p.rect_filled(thumb, 14.0, if theme::light() { Color32::WHITE } else { c.fill_hover });
    p.add(w_edge_light(thumb, 14.0, c.btn_rim, true, 0.5));
    let mut picked = None;
    for (i, (g, br)) in gs.into_iter().zip(rects).enumerate() {
        let b = ui.interact(br, r.id.with(i), Sense::click());
        b.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, i == on, labels[i]));
        let hot = b.hovered() || b.has_focus();
        let k = w_anim(ui.ctx(), b.id.with("hot"), (hot || i == on) as u8 as f32, 0.2, W_EASE);
        let col = c.text2.lerp_to_gamma(c.text, k);
        ui.painter().galley(br.center() - g.size() / 2.0, g, col);
        if b.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() && i != on {
            picked = Some(i);
        }
    }
    picked
}

/// The demo's `pulse` icon (network check): a heartbeat line, 1.6px.
pub(super) fn set_pulse(p: &egui::Painter, at: Pos2, size: f32, color: Color32) {
    let s = size / 16.0;
    let pts = [(1.5, 8.5), (4.5, 8.5), (6.3, 4.5), (9.5, 12.5), (11.3, 8.5), (14.5, 8.5)];
    let points = pts.iter().map(|&(x, y)| at + vec2(x - 8.0, y - 8.0) * s).collect();
    p.add(egui::Shape::line(points, Stroke::new(1.6 * s, color)));
}

/// One line of a settings card (`.item`): an icon (or a dot), a title, a
/// line under it, the controls on the right, all centred on the line.
pub(super) struct Item<'a> {
    pub(super) title: &'a str,
    pub(super) title_font: FontId,
    pub(super) title_badge: Option<(&'a str, Color32, Color32)>,
    pub(super) desc: Option<(&'a str, Color32)>,
    pub(super) desc_suffix: Option<(String, Color32)>,
    pub(super) device_id: Option<&'a str>,
    pub(super) lead: Lead,
    /// The card's first line: no divider above.
    pub(super) first: bool,
    pub(super) enabled: bool,
    pub(super) right_width: f32,
    /// A line under another (`.item.vd-sub`): no icon, 54px high.
    pub(super) sub: bool,
    /// A "?" after the title (`.vd-info`): whether what it opens is open, and its name.
    pub(super) info: Option<(bool, &'a str)>,
}

impl<'a> Item<'a> {
    pub(super) fn new(lead: Lead, title: &'a str) -> Self {
        Item {
            title,
            title_font: font(14.0),
            title_badge: None,
            desc: None,
            desc_suffix: None,
            device_id: None,
            lead,
            first: false,
            enabled: true,
            right_width: 260.0,
            sub: false,
            info: None,
        }
    }

    pub(super) fn sub(mut self) -> Self {
        self.sub = true;
        self
    }

    pub(super) fn title_info(mut self, open: bool, name: &'a str) -> Self {
        self.info = Some((open, name));
        self
    }

    pub(super) fn title_badge(mut self, text: &'a str, bg: Color32, fg: Color32) -> Self {
        self.title_badge = Some((text, bg, fg));
        self
    }

    pub(super) fn desc(mut self, d: &'a str) -> Self {
        self.desc = Some((d, pal().text2));
        self
    }

    pub(super) fn first(mut self, first: bool) -> Self {
        self.first = first;
        self
    }

    pub(super) fn enabled(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }

    pub(super) fn right_width(mut self, w: f32) -> Self {
        self.right_width = w;
        self
    }

    /// Returns the interactive subtitle or title info button, when present.
    pub(super) fn show(self, ui: &mut egui::Ui, right: impl FnOnce(&mut egui::Ui)) -> Option<egui::Response> {
        // padding 10 14 10 16, an 18px icon, 14px to the text.
        const LEFT: f32 = 16.0;
        const RIGHT: f32 = 14.0;
        const TEXT_X: f32 = 48.0;
        let c = pal();
        // The text gets what the controls leave (as wide as on the frame
        // before; `right_width` only until then).
        let id = ui.next_auto_id();
        let right_w = self.right_width;
        let used: f32 = ui.ctx().data(|d| d.get_temp(id.with("right"))).unwrap_or(right_w);
        let w = ui.available_width();
        let text_w = (w - TEXT_X - RIGHT - used - 14.0).max(160.0);
        let title_line = if self.title_font.family == FontFamily::Monospace { 18.9 } else { 20.3 };
        let title = set_text(ui, self.title, self.title_font, c.text, title_line, text_w);
        let title_w = title.size().x;
        let title_h = title.size().y;
        let desc = self.desc.map(|(d, col)| {
            let mut job = LayoutJob::default();
            job.wrap.max_width = text_w;
            let fmt = |col| TextFormat { font_id: font(12.0), color: col, line_height: Some(17.4), ..Default::default() };
            job.append(d, 0.0, fmt(col));
            if let Some((suf, sc)) = self.desc_suffix {
                job.append(&suf, 0.0, fmt(sc));
            }
            ui.painter().layout_job(job)
        });
        let id_label = self.device_id.map(|id| {
            let short = match (id.get(..4), id.get(id.len().saturating_sub(4)..)) {
                (Some(first), Some(last)) if id.len() > 8 => format!("{first}…{last}"),
                _ => id.to_owned(),
            };
            ui.painter().layout_no_wrap(format!("ID: {short}"), FontId::monospace(12.0), c.text2)
        });
        let text_h = title_h + if id_label.is_some() { 18.0 } else { desc.as_ref().map_or(0.0, |g| g.size().y) };
        let h = (text_h + 20.0).max(if self.sub { 54.0 } else { 60.0 });
        let (rect, resp) = ui.allocate_exact_size(vec2(w, h), Sense::hover());
        if !self.first {
            ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.sep));
        }
        set_row_hover(ui, rect, resp.id, self.enabled && ui.rect_contains_pointer(rect));
        let mut p = ui.painter().clone();
        if !self.enabled {
            p.multiply_opacity(0.45);
        }
        let lead_at = pos2(rect.left() + LEFT + 9.0, rect.center().y);
        match self.lead {
            _ if self.sub => {}
            Lead::Icon(ch) => glyph(&p, lead_at, ch, 17.0, w_accent_text()),
            Lead::Dot(col) => w_dot(&p, lead_at, col),
            Lead::Spin => spin(ui, lead_at, 8.0, 2.0, w_accent_text()),
            Lead::Pulse => set_pulse(&p, lead_at, 18.0, w_accent_text()),
        }
        let x = rect.left() + TEXT_X;
        let y = rect.center().y - text_h / 2.0;
        p.galley(pos2(x, y), title, c.text);
        let mut badge_extra = 0.0;
        if let Some((tag, bg, fg)) = self.title_badge {
            let g = p.layout_no_wrap(tag.to_string(), font(10.5), fg);
            let bw = g.size().x + 14.0;
            let bh = g.size().y + 2.0;
            let bx = x + title_w + 7.0;
            let by = y + (title_h - bh) / 2.0;
            p.rect_filled(Rect::from_min_size(pos2(bx, by), vec2(bw, bh)), bh / 2.0, bg);
            p.galley(pos2(bx + 7.0, by + 1.0), g, fg);
            badge_extra = bw + 6.0;
        }
        let id_response = id_label.map(|g| {
            let at = Rect::from_min_size(pos2(x, y + title_h), vec2(g.size().x + 21.0, 18.0));
            let r = ui.interact(at, resp.id.with("device-id"), Sense::click());
            let label = tr("复制完整设备 ID", "Copy full device ID");
            r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, label));
            let color = if r.hovered() || r.has_focus() { w_accent_text() } else { c.text2 };
            p.galley_with_override_text_color(pos2(x, at.center().y - g.size().y / 2.0), g, color);
            glyph(&p, pos2(at.right() - 9.0, at.center().y), ic::COPY, 12.0, color);
            r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(tr(
                "点击复制完整设备 ID，用于批量部署授权",
                "Copy the full device ID to authorize this controller during deployment",
            ))
        });
        if let Some(g) = desc {
            p.galley(pos2(x, y + title_h), g, c.text2);
        }
        // A 17px ring with "?": brighter under the pointer or while open (.2s).
        let info = self.info.map(|(open, name)| {
            let at = Rect::from_min_size(pos2(x + title_w + 7.0 + badge_extra, y + (title_line - 17.0) / 2.0), Vec2::splat(17.0));
            let r = ui.interact(at, resp.id.with("info"), Sense::click());
            r.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, open, name));
            let k = w_anim(ui.ctx(), r.id.with("hot"), (open || r.hovered()) as u8 as f32, 0.2, W_CSS_EASE);
            p.rect_stroke(at, 8.5, Stroke::new(1.5, c.text3.lerp_to_gamma(c.text2, k)), StrokeKind::Inside);
            p.text(at.center(), Align2::CENTER_CENTER, "?", font(11.0), c.text2.lerp_to_gamma(c.text, k));
            r.on_hover_cursor(egui::CursorIcon::PointingHand).on_hover_text(name)
        });
        let right_rect = Rect::from_min_max(pos2(rect.right() - RIGHT - right_w, rect.top()), pos2(rect.right() - RIGHT, rect.bottom()));
        ui.scope_builder(UiBuilder::new().max_rect(right_rect).layout(Layout::right_to_left(Align::Center)), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            if !self.enabled {
                ui.visuals_mut().disabled_alpha = 0.45;
                ui.disable();
            }
            right(ui);
            let now = ui.min_rect().width();
            if (now - used).abs() > 0.5 {
                ui.ctx().data_mut(|d| d.insert_temp(id.with("right"), now));
                ui.ctx().request_repaint();
            }
        });
        // The scope moves the cursor to below what it holds, which sits in
        // the middle of the line (or is nothing): the next line starts below this one.
        ui.advance_cursor_after_rect(rect);
        id_response.or(info)
    }
}

/// A paragraph `indent` in from the left, wrapped to the rest of the width.
pub(super) fn set_para(ui: &mut egui::Ui, text: &str, font: FontId, color: Color32, line: f32, indent: f32) {
    let w = ui.available_width();
    let g = set_text(ui, text, font, color, line, w - indent);
    let (rect, _) = ui.allocate_exact_size(vec2(w, g.size().y), Sense::hover());
    ui.painter().galley(rect.min + vec2(indent, 0.0), g, color);
}

/// A faint band under a line of a card (`.vd-help`): `body` in 13px, then
/// `dim` in the third text colour with a `hide` link at the end of its
/// line. Returns whether the link was clicked.
pub(super) fn set_band(ui: &mut egui::Ui, body: &str, color: Color32, dim: &str, hide: &str) -> bool {
    set_band_with_link(ui, body, color, dim, hide, None).0
}

/// Same as `set_band`, with an optional external link aligned inline beside `hide`.
pub(super) fn set_band_with_link(
    ui: &mut egui::Ui,
    body: &str,
    color: Color32,
    dim: &str,
    hide: &str,
    link: Option<(&str, &str)>,
) -> (bool, bool) {
    let c = pal();
    let w = ui.available_width();
    let text_w = w - 48.0 - 16.0;
    let right_reserve = if link.is_some() { 160.0 } else { 80.0 };
    let g = set_text(ui, body, font(13.0), color, 18.85, text_w);
    let d = (!dim.is_empty()).then(|| set_text(ui, dim, font(13.0), c.text3, 18.85, (text_w - right_reserve).max(120.0)));
    let row_h = d.as_ref().map_or(0.0, |d| d.size().y).max(26.0);
    let gh = g.size().y;
    let (rect, _) = ui.allocate_exact_size(vec2(w, 10.0 + gh + 4.0 + row_h + 10.0), Sense::hover());
    set_row_fill(ui, rect, 1.0);
    ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.sep));
    let x = rect.left() + 48.0;
    ui.painter().galley(pos2(x, rect.top() + 10.0), g, color);
    let row = Rect::from_min_size(pos2(x, rect.top() + 10.0 + gh + 4.0), vec2(rect.right() - 16.0 - x, row_h));
    if let Some(d) = d {
        ui.painter().galley(pos2(x, row.center().y - d.size().y / 2.0), d, c.text3);
    }
    let mut hit = false;
    let mut link_hit = false;
    ui.scope_builder(UiBuilder::new().max_rect(row).layout(Layout::right_to_left(Align::Center)), |ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        hit = Btn::new(hide).look(Look::Link).height(26.0).show(ui).clicked();
        if let Some((label, url)) = link {
            link_hit = set_head_link(ui, label, url).clicked();
        }
    });
    ui.advance_cursor_after_rect(rect);
    (hit, link_hit)
}

/// The line that adds one more (`.item.add`), its icon `indent` in: bold,
/// in the accent's text colour, its plus turning a quarter and growing on
/// hover (.5s spring). With a `note` (at the limit) it is grey, shows the
/// note on the right, and does nothing.
pub(super) fn set_add_row(ui: &mut egui::Ui, label: &str, indent: f32, first: bool, note: Option<&str>) -> egui::Response {
    let on = note.is_none();
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 48.0), if on { Sense::click() } else { Sense::hover() });
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, label));
    let c = pal();
    if !first {
        ui.painter().hline(rect.x_range(), rect.top(), Stroke::new(1.0, c.sep));
    }
    let hot = on && r.hovered();
    set_row_hover(ui, rect, r.id, hot);
    let k = w_anim(ui.ctx(), r.id.with("plus"), hot as u8 as f32, 0.5, W_SPRING);
    let col = if on { w_accent_text() } else { c.text3 };
    let p = ui.painter();
    w_glyph(p, pos2(rect.left() + indent + 9.0, rect.center().y), ic::PLUS, 17.0 * (1.0 + 0.15 * k), col, k * std::f32::consts::FRAC_PI_2);
    p.text(pos2(rect.left() + indent + 32.0, rect.center().y), Align2::LEFT_CENTER, label, font(14.0), col);
    if let Some(n) = note {
        p.text(pos2(rect.right() - 14.0, rect.center().y), Align2::RIGHT_CENTER, n, font(12.0), c.text3);
    }
    if on { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r }
}

/// A row of the new-display form (`.vd-row`, padding 4 6): a 52px label,
/// 6px, then `add` (chips 4px apart).
pub(super) fn set_vd_row(ui: &mut egui::Ui, label: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = vec2(4.0, 4.0);
        let (r, _) = ui.allocate_exact_size(vec2(52.0, 28.0), Sense::hover());
        if !label.is_empty() {
            ui.painter().text(r.left_center(), Align2::LEFT_CENTER, label, font(12.0), pal().text2);
        }
        ui.add_space(2.0);
        add(ui);
    });
    ui.add_space(4.0);
}

/// A preset of the new-display form (`.vd-chip`): a 28px pill; chosen, the
/// primary fill. It shrinks while pressed and springs back.
pub(super) fn set_chip(ui: &mut egui::Ui, text: &str, on: bool) -> egui::Response {
    let c = pal();
    let f = font(12.0);
    let g = ui.painter().layout_no_wrap(text.to_string(), f.clone(), Color32::PLACEHOLDER);
    let (rect, r) = ui.allocate_exact_size(vec2(g.size().x + 22.0, 28.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::SelectableLabel, true, on, text));
    let down = r.is_pointer_button_down_on();
    let ht = w_anim(ui.ctx(), r.id.with("hot"), r.hovered() as u8 as f32, 0.15, W_CSS_EASE);
    let press = w_anim(ui.ctx(), r.id.with("down"), down as u8 as f32, if down { 0.08 } else { 0.4 }, W_SPRING);
    let br = Rect::from_center_size(rect.center(), rect.size() * (1.0 - 0.1 * press));
    let rad = br.height() / 2.0;
    let p = ui.painter();
    let text_col = if on {
        let light = theme::light();
        let (fill, border, fg) = if c.tinted {
            (
                c.accent.gamma_multiply(if light { 0.13 } else { 0.17 }),
                c.accent.gamma_multiply(if light { 0.34 } else { 0.36 }),
                c.accent_text,
            )
        } else if light {
            (rgba(0x000000, 0.07), rgba(0x000000, 0.18), c.text)
        } else {
            (rgba(0xffffff, 0.12), rgba(0xffffff, 0.24), c.text)
        };
        p.rect(br, rad, fill, Stroke::new(1.0, border), StrokeKind::Inside);
        fg
    } else {
        p.rect(br, rad, c.fill.lerp_to_gamma(c.fill_hover, ht), Stroke::new(1.0, c.stroke), StrokeKind::Inside);
        c.text
    };
    let g = if press > 0.0 { p.layout_no_wrap(text.to_string(), FontId::new(f.size * (1.0 - 0.1 * press), f.family), text_col) } else { g };
    p.galley(br.center() - g.size() / 2.0, g, text_col);
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// A number of the new-display form (`input.field.vd-num`): 66×28, centred,
/// digits only.
pub(super) fn set_num(ui: &mut egui::Ui, text: &mut String) {
    let edit = TextEdit::singleline(text).horizontal_align(Align::Center);
    set_field(ui, edit, vec2(66.0, 28.0), 4, font(12.0), true);
    text.retain(|c| c.is_ascii_digit());
}

/// A line of the side pane (`.nav`): an icon, the page's name, and an optional
/// right-aligned tabular count. `on`: the page shown; the slider under it is
/// drawn by the pane (`chrome_nav_ind`).
pub(super) fn nav(ui: &mut egui::Ui, c: char, text: &str, on: bool, count: Option<usize>) -> egui::Response {
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 38.0), Sense::click());
    r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, text));
    let ctx = ui.ctx().clone();
    let hot = r.hovered();
    // The slider is under the page shown: no hover light there.
    let bg = chrome_tween(&ctx, r.id.with("bg"), (hot && !on) as u8 as f32, 0.2, chrome_ease_demo);
    let on_t = chrome_tween(&ctx, r.id.with("on"), on as u8 as f32, 0.2, chrome_ease);
    let press = chrome_press(&ctx, r.id, r.is_pointer_button_down_on());
    ui.with_visual_transform(chrome_scale_about(rect.center(), press), |ui| {
        let p = ui.painter();
        if bg > 0.0 {
            p.rect_filled(rect, 10.0, chrome_row_hover().gamma_multiply(bg));
        }
        let active_icon = if pal().tinted { pal().accent_text } else { pal().text };
        let icon_color = pal().text2.lerp_to_gamma(active_icon, on_t);
        let icon_at = pos2(rect.left() + 24.0, rect.center().y);
        if c == ic::DEVICES {
            chrome_icon_devices(p, icon_at, 1.0, icon_color);
        } else {
            glyph(p, icon_at, c, 16.0, icon_color);
        }
        let label_color = pal().text2.lerp_to_gamma(pal().text, on_t.max(bg * 0.7));
        let label_font = if on { bold(14.0) } else { font(14.0) };
        p.text(pos2(rect.left() + 44.0, rect.center().y), Align2::LEFT_CENTER, text, label_font, label_color);
        if let Some(n) = count {
            let color = pal().text3.lerp_to_gamma(pal().text2, on_t);
            p.text(pos2(rect.right() - 12.0, rect.center().y), Align2::RIGHT_CENTER, n.to_string(), font(11.5), color);
        }
    });
    r.on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// Concentric inner radius for top-level popup menu rows (`menu_corner_radius 16 - menu_margin 6`).
const MENU_ITEM_RADIUS: f32 = 10.0;

/// Popup surface fills tuned for contrast against `c.pop` in both light and dark themes
/// (in light mode `c.fill_hover` is near-white and vanishes over `c.pop`).
fn menu_hover_fill() -> Color32 {
    if theme::light() { rgba(0x0f172a, 0.068) } else { pal().fill_hover }
}

fn menu_tile_fill(enabled: bool) -> Color32 {
    if theme::light() {
        rgba(0x0f172a, if enabled { 0.044 } else { 0.024 })
    } else {
        let f = pal().fill;
        if enabled { f } else { f.gamma_multiply(0.55) }
    }
}

fn menu_tile_hover_fill() -> Color32 {
    if theme::light() { rgba(0x0f172a, 0.09) } else { pal().fill_hover }
}

fn menu_tray_fill() -> Color32 {
    if theme::light() { rgba(0x0f172a, 0.04) } else { rgba(0x000000, 0.22) }
}

fn menu_badge_fill() -> Color32 {
    if theme::light() { rgba(0x0f172a, 0.065) } else { rgba(0xffffff, 0.09) }
}

fn menu_tray_active_fill() -> Color32 {
    let c = pal();
    if c.tinted {
        c.accent_glow
    } else if theme::light() {
        rgba(0x0f172a, 0.075)
    } else {
        rgba(0xffffff, 0.10)
    }
}

/// One line of a popup menu (`.menu .it`): clickable across its width, lit
/// while the pointer is on it (red for `danger`). `sub`: right-aligned dim
/// metadata; `tick`: the choice in force.
pub(super) fn menu_item_enabled(
    ui: &mut egui::Ui,
    icon: Option<char>,
    text: &str,
    sub: Option<&str>,
    tick: bool,
    danger: bool,
    enabled: bool,
) -> egui::Response {
    chrome_menu_motion(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), if enabled { Sense::click() } else { Sense::hover() });
    r.widget_info(|| WidgetInfo::selected(WidgetType::Button, enabled, tick, text));
    let hot = enabled && ui.rect_contains_pointer(rect);
    let t = chrome_tween(ui.ctx(), r.id.with("hot"), hot as u8 as f32, 0.12, chrome_ease);
    let p = ui.painter();
    let c = pal();
    let (fill, lit) = if danger { (c.red, Color32::WHITE) } else { (menu_hover_fill(), c.text) };
    if t > 0.0 {
        p.rect_filled(rect, MENU_ITEM_RADIUS, fill.gamma_multiply(t));
    }
    let fade = if enabled { 1.0 } else { 0.4 };
    let base = if danger { c.danger } else { c.text };
    let text_color = base.lerp_to_gamma(lit, t).gamma_multiply(fade);
    let icon_color = (if danger { c.danger } else { c.text2 }).lerp_to_gamma(lit, if danger { t } else { t * 0.65 }).gamma_multiply(fade);
    let sub_color = (if danger { c.danger.lerp_to_gamma(Color32::WHITE, t) } else { c.text3.lerp_to_gamma(c.text2, t) }).gamma_multiply(fade);
    if let Some(ch) = icon {
        glyph(p, pos2(rect.left() + 17.5, rect.center().y), ch, 15.0, icon_color);
    }
    let x = rect.left() + 35.0;
    let g = p.layout_no_wrap(text.to_string(), font(13.5), text_color);
    p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, text_color);
    if let Some(s) = sub {
        let right = if tick { rect.right() - 28.0 } else { rect.right() - 10.0 };
        p.text(pos2(right, rect.center().y), Align2::RIGHT_CENTER, s, font(11.5), sub_color);
    }
    if tick {
        glyph(p, pos2(rect.right() - 16.0, rect.center().y), ic::CHECK, 13.0, text_color);
    }
    if enabled { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r }
}

pub(super) fn menu_item(ui: &mut egui::Ui, icon: Option<char>, text: &str, sub: Option<&str>, tick: bool, danger: bool) -> egui::Response {
    menu_item_enabled(ui, icon, text, sub, tick, danger, true)
}

pub(super) enum GroupMenuAction {
    Assign(String),
    Remove,
    CreateNew,
}

/// Device-menu "Move to Group" row with a right-aligned current-group pill +
/// chevron, expanding into an animated recessed rounded tray of group choices.
pub(super) fn menu_group_picker(
    ui: &mut egui::Ui,
    sub_id: Id,
    groups: &[String],
    current: &str,
) -> Option<GroupMenuAction> {
    chrome_menu_motion(ui);
    if groups.is_empty() {
        return menu_item(ui, Some(ic::FOLDER), tr("移至新分组…", "Move to New Group…"), None, false, false)
            .clicked()
            .then_some(GroupMenuAction::CreateNew);
    }

    let open = ui.ctx().data(|m| m.get_temp::<bool>(sub_id).unwrap_or(false));
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, open, tr("移至分组", "Move to Group")));
    let hot = ui.rect_contains_pointer(rect);
    let ht = chrome_tween(ui.ctx(), r.id.with("hot"), hot as u8 as f32, 0.12, chrome_ease);
    let open_t = chrome_tween(ui.ctx(), sub_id.with("anim"), open as u8 as f32, 0.16, chrome_ease);

    let p = ui.painter();
    let c = pal();
    let bg_alpha = ht.max(open_t * 0.55);
    if bg_alpha > 0.0 {
        p.rect_filled(rect, MENU_ITEM_RADIUS, menu_hover_fill().gamma_multiply(bg_alpha));
    }

    let icon_col = c.text2.lerp_to_gamma(c.text, ht * 0.65);
    glyph(p, pos2(rect.left() + 17.5, rect.center().y), ic::FOLDER, 15.0, icon_col);
    let title_x = rect.left() + 35.0;
    let title_g = p.layout_no_wrap(tr("移至分组", "Move to Group").to_string(), font(13.5), c.text);
    let title_end = title_x + title_g.size().x;
    p.galley(pos2(title_x, rect.center().y - title_g.size().y / 2.0), title_g, c.text);

    // Far-right expand chevron.
    let chev = if open { ic::CHEVRON_UP } else { ic::CHEVRON_DOWN };
    let chev_col = c.text3.lerp_to_gamma(c.text2, ht.max(open_t * 0.6));
    glyph(p, pos2(rect.right() - 14.0, rect.center().y), chev, 10.5, chev_col);

    // Compact rounded badge for current group, right-aligned before chevron.
    if !current.is_empty() {
        let max_badge_w = (rect.right() - 26.0 - title_end - 8.0).max(28.0);
        let max_text_w = (max_badge_w - 14.0).max(14.0);
        let badge_g = one_line(ui, current, font(11.5), c.text2, max_text_w);
        let pill_w = (badge_g.size().x + 14.0).min(max_badge_w);
        let pill = Rect::from_min_size(
            pos2(rect.right() - 26.0 - pill_w, rect.center().y - 10.0),
            vec2(pill_w, 20.0),
        );
        p.rect_filled(pill, 6.0, menu_badge_fill());
        p.rect_stroke(pill.shrink(0.5), 5.5, Stroke::new(1.0, c.stroke.gamma_multiply(0.8)), egui::StrokeKind::Middle);
        p.galley(pos2(pill.left() + 7.0, pill.center().y - badge_g.size().y / 2.0), badge_g, c.text2);
    }

    if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
        ui.ctx().data_mut(|m| m.insert_temp(sub_id, !open));
    }

    if open_t <= 0.005 {
        return None;
    }

    let assigned = !current.is_empty();
    let tray_pad = 4.0;
    let row_h = 28.0;
    let sep_h = 9.0;
    let tray_h = tray_pad * 2.0
        + groups.len() as f32 * row_h
        + sep_h
        + if assigned { row_h } else { 0.0 }
        + row_h;
    let top_gap = 4.0;
    let bot_gap = 2.0;
    let full_h = top_gap + tray_h + bot_gap;
    let (outer, _) = ui.allocate_exact_size(vec2(ui.available_width(), full_h * open_t), Sense::hover());

    let tray_rect = Rect::from_min_size(pos2(outer.left(), outer.top() + top_gap), vec2(outer.width(), tray_h));
    let cp = ui.painter().with_clip_rect(outer);
    cp.rect_filled(tray_rect, MENU_ITEM_RADIUS, menu_tray_fill().gamma_multiply(open_t));
    cp.rect_stroke(
        tray_rect.shrink(0.5),
        MENU_ITEM_RADIUS - 0.5,
        Stroke::new(1.0, c.stroke.gamma_multiply(open_t)),
        egui::StrokeKind::Middle,
    );

    let row_x = tray_rect.left() + tray_pad;
    let row_w = (tray_rect.width() - tray_pad * 2.0).max(40.0);
    // Concentric with tray: `10.0 - 4.0 = 6.0`.
    let row_r = MENU_ITEM_RADIUS - tray_pad;
    let mut y = tray_rect.top() + tray_pad;
    let mut action = None;

    for (idx, g) in groups.iter().enumerate() {
        let row_rect = Rect::from_min_size(pos2(row_x, y), vec2(row_w, row_h));
        let active = current == g;
        let rid = sub_id.with(("grp-row", idx));
        let hit = row_rect.intersect(outer);
        let rr = ui.interact(hit, rid, if open_t > 0.5 { Sense::click() } else { Sense::hover() });
        rr.widget_info(|| WidgetInfo::selected(WidgetType::Button, true, active, g));
        let r_hot = open_t > 0.5 && ui.rect_contains_pointer(hit);
        let r_ht = chrome_tween(ui.ctx(), rid.with("hot"), r_hot as u8 as f32, 0.12, chrome_ease);

        if active {
            let base = menu_tray_active_fill();
            let fill = if r_ht > 0.0 { base.lerp_to_gamma(menu_hover_fill(), r_ht * 0.5) } else { base };
            cp.rect_filled(row_rect, row_r, fill.gamma_multiply(open_t));
        } else if r_ht > 0.0 {
            cp.rect_filled(row_rect, row_r, menu_hover_fill().gamma_multiply(r_ht * open_t));
        }

        let label_col = (if active { c.text } else { c.text2.lerp_to_gamma(c.text, r_ht) }).gamma_multiply(open_t);
        let label_font = if active { bold(12.5) } else { font(12.5) };
        let label_g = one_line(ui, g, label_font, label_col, (row_w - 34.0).max(20.0));
        cp.galley(pos2(row_rect.left() + 10.0, row_rect.center().y - label_g.size().y / 2.0), label_g, label_col);

        if active {
            let check_col = (if c.tinted { c.accent_text } else { c.text }).gamma_multiply(open_t);
            glyph(&cp, pos2(row_rect.right() - 14.0, row_rect.center().y), ic::CHECK, 12.0, check_col);
        }

        if open_t > 0.5 && rr.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            ui.ctx().data_mut(|m| m.insert_temp(sub_id, false));
            action = Some(GroupMenuAction::Assign(g.clone()));
        }
        y += row_h;
    }

    // Hairline separator between groups and management actions.
    cp.rect_filled(
        Rect::from_min_max(pos2(row_x + 6.0, y + 4.0), pos2(row_x + row_w - 6.0, y + 5.0)),
        0.0,
        c.sep.gamma_multiply(open_t),
    );
    y += sep_h;

    if assigned {
        let row_rect = Rect::from_min_size(pos2(row_x, y), vec2(row_w, row_h));
        let rid = sub_id.with("grp-remove");
        let hit = row_rect.intersect(outer);
        let rr = ui.interact(hit, rid, if open_t > 0.5 { Sense::click() } else { Sense::hover() });
        let r_hot = open_t > 0.5 && ui.rect_contains_pointer(hit);
        let r_ht = chrome_tween(ui.ctx(), rid.with("hot"), r_hot as u8 as f32, 0.12, chrome_ease);
        if r_ht > 0.0 {
            cp.rect_filled(row_rect, row_r, menu_hover_fill().gamma_multiply(r_ht * open_t));
        }
        let col = c.text2.lerp_to_gamma(c.text, r_ht).gamma_multiply(open_t);
        cp.text(pos2(row_rect.left() + 10.0, row_rect.center().y), Align2::LEFT_CENTER, tr("移出分组", "Remove from Group"), font(12.5), col);
        if open_t > 0.5 && rr.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            ui.ctx().data_mut(|m| m.insert_temp(sub_id, false));
            action = Some(GroupMenuAction::Remove);
        }
        y += row_h;
    }

    {
        let row_rect = Rect::from_min_size(pos2(row_x, y), vec2(row_w, row_h));
        let rid = sub_id.with("grp-new");
        let hit = row_rect.intersect(outer);
        let rr = ui.interact(hit, rid, if open_t > 0.5 { Sense::click() } else { Sense::hover() });
        let r_hot = open_t > 0.5 && ui.rect_contains_pointer(hit);
        let r_ht = chrome_tween(ui.ctx(), rid.with("hot"), r_hot as u8 as f32, 0.12, chrome_ease);
        if r_ht > 0.0 {
            cp.rect_filled(row_rect, row_r, menu_hover_fill().gamma_multiply(r_ht * open_t));
        }
        let col = c.text2.lerp_to_gamma(c.text, r_ht).gamma_multiply(open_t);
        glyph(&cp, pos2(row_rect.left() + 15.0, row_rect.center().y), ic::PLUS, 11.5, col);
        cp.text(pos2(row_rect.left() + 27.0, row_rect.center().y), Align2::LEFT_CENTER, tr("新建分组…", "New Group…"), font(12.5), col);
        if open_t > 0.5 && rr.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
            ui.ctx().data_mut(|m| m.insert_temp(sub_id, false));
            action = Some(GroupMenuAction::CreateNew);
        }
    }

    action
}

/// Top horizontal 3-tile send bar inside a device card menu.
/// Returns the clicked tile index (0..3) if any enabled tile was clicked.
pub(super) fn menu_send_tiles(ui: &mut egui::Ui, tiles: [(char, &str, bool, Option<&str>); 3]) -> Option<usize> {
    chrome_menu_motion(ui);
    let gap = 5.0;
    let height = 52.0;
    let total_w = ui.available_width();
    let (row_rect, _) = ui.allocate_exact_size(vec2(total_w, height), Sense::hover());
    let inner_w = (total_w - gap * 2.0).max(120.0);
    let tile_w = inner_w / 3.0;
    let c = pal();
    let mut clicked = None;
    for (idx, (_icon, label, enabled, hint)) in tiles.into_iter().enumerate() {
        let left = row_rect.left() + idx as f32 * (tile_w + gap);
        let rect = Rect::from_min_size(pos2(left, row_rect.top()), vec2(tile_w, height));
        let id = ui.id().with(("send_tile", idx));
        let mut r = ui.interact(rect, id, if enabled { Sense::click() } else { Sense::hover() });
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, label));
        let hot = enabled && ui.rect_contains_pointer(rect);
        let t = chrome_tween(ui.ctx(), id.with("hot"), hot as u8 as f32, 0.12, chrome_ease);
        let p = ui.painter();
        let fill = menu_tile_fill(enabled).lerp_to_gamma(menu_tile_hover_fill(), t);
        p.rect_filled(rect, MENU_ITEM_RADIUS, fill);
        let fade = if enabled { 1.0 } else { 0.36 };
        let icon_color = c.text2.lerp_to_gamma(c.text, t).gamma_multiply(fade);
        let label_color = c.text.gamma_multiply(fade);
        let at = pos2(rect.center().x, rect.top() + 19.0);
        #[cfg(windows)]
        glyph(p, at, _icon, 17.0, icon_color);
        #[cfg(not(windows))]
        card_files::send_icon(p, at, idx, icon_color);
        p.text(pos2(rect.center().x, rect.bottom() - 12.5), Align2::CENTER_CENTER, label, font(11.5), label_color);
        if let Some(tip) = hint {
            r = r.on_hover_text(tip);
        }
        if enabled {
            r = r.on_hover_cursor(egui::CursorIcon::PointingHand);
            if r.clicked() {
                clicked = Some(idx);
            }
        }
    }
    clicked
}

/// Single-row menu toggle with a compact animated switch on the right.
/// When `warn_on` is true, the active track and icon use warm amber instead of accent.
pub(super) fn menu_toggle(ui: &mut egui::Ui, icon: char, text: &str, on: bool, warn_on: bool, hint: &str) -> egui::Response {
    chrome_menu_motion(ui);
    let (rect, r) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::click());
    r.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, true, on, text));
    let hot = ui.rect_contains_pointer(rect);
    let ht = chrome_tween(ui.ctx(), r.id.with("hot"), hot as u8 as f32, 0.12, chrome_ease);
    let on_t = chrome_tween(ui.ctx(), r.id.with("on"), on as u8 as f32, 0.2, chrome_ease);
    let p = ui.painter();
    let c = pal();
    if ht > 0.0 {
        p.rect_filled(rect, MENU_ITEM_RADIUS, menu_hover_fill().gamma_multiply(ht));
    }
    let icon_on = if warn_on { c.amber_text } else { c.accent_text };
    let icon_col = c.text2.lerp_to_gamma(icon_on, on_t);
    glyph(p, pos2(rect.left() + 17.5, rect.center().y), icon, 15.0, icon_col);
    p.text(pos2(rect.left() + 35.0, rect.center().y), Align2::LEFT_CENTER, text, font(13.5), c.text);

    let track = Rect::from_min_size(pos2(rect.right() - 42.0, rect.center().y - 9.0), vec2(32.0, 18.0));
    let track_on = if warn_on { c.amber } else { c.switch_on };
    let track_col = c.switch_off.lerp_to_gamma(track_on, on_t);
    p.rect_filled(track, 9.0, track_col);
    let kx = egui::lerp((track.left() + 9.0)..=(track.right() - 9.0), on_t);
    let kc = pos2(kx, track.center().y);
    p.circle_filled(kc + vec2(0.0, 1.0), 7.0, rgba(0x000000, 0.16));
    p.circle_filled(kc, 7.0, Color32::WHITE);

    r.on_hover_text(hint).on_hover_cursor(egui::CursorIcon::PointingHand)
}

/// `.menu .sep`: a hairline, 5 points above and below.
pub(super) fn menu_sep(ui: &mut egui::Ui) {
    chrome_menu_motion(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 11.0), Sense::hover());
    ui.painter().rect_filled(
        Rect::from_min_max(pos2(rect.left() + 8.0, rect.top() + 5.0), pos2(rect.right() - 8.0, rect.top() + 6.0)),
        0.0,
        pal().sep,
    );
}
#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn file_transfer_banner_keeps_original_height_at_narrow_and_normal_width() {
        let ctx = egui::Context::default();
        // No settings/service/window needed. Use the actual Windows fonts and widget at two widths.
        setup(&ctx);
        let export = std::env::var_os("RC_TEST_EXPORT_TRANSFER_WIDGET").is_some();
        if export { theme::set_pref(ThemePref::Light); }
        for width in [320.0, 624.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, vec2(width, 80.0));
            let mut dims = [0.0; 2];
            for pass in 0..3 {
                let input = egui::RawInput { time: Some(pass as f64 + width as f64), screen_rect: Some(rect), ..Default::default() };
                let out = ctx.run_ui(input, |ui| {
                    ui.painter().rect_filled(rect, 0.0, pal().solid);
                    egui::Frame::new().inner_margin(10).show(ui, |ui| {
                        let y = ui.cursor().top();
                        let control = |ui: &mut egui::Ui| { Btn::new("停止传输").look(Look::Danger).show(ui); };
                        if pass < 2 { banner(ui, Tint::Red, Lead::Icon(ic::DESKTOP), "正在传输文件", control); }
                        else { banner_with_progress(ui, Tint::TransferCard, Lead::Icon(ic::DESKTOP),
                            "正在传输文件 · 42% · 42.0 MiB / 100.0 MiB · 8.6 MB/s", Some(0.42), control); }
                        dims[usize::from(pass==2)] = ui.cursor().top() - y;
                    });
                });
                // Opt-in artifact for visual review; production builds never export testing data.
                if export {
                    let folder = std::env::temp_dir().join("rc-preview-transfer-widget");
                    std::fs::create_dir_all(&folder).unwrap();
                    let mut updates = vec![];
                    for (ix, (_,delta)) in out.textures_delta.set.iter().enumerate() {
                        let egui::epaint::ImageData::Color(img) = &delta.image;
                        let filename = format!("{width}-{pass}-{ix}.rgba");
                        let data: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
                        std::fs::write(folder.join(&filename), data).unwrap();
                        updates.push((filename,delta.pos,img.size));
                    }
                    let mut meshes = vec![];
                    if pass==2 {
                        for item in ctx.tessellate(out.shapes, out.pixels_per_point) {
                            if let egui::epaint::Primitive::Mesh(mesh) = item.primitive {
                                let verts: Vec<_> = mesh.vertices.iter().map(|v| ([v.pos.x,v.pos.y],[v.uv.x,v.uv.y],v.color.to_array())).collect();
                                meshes.push(([item.clip_rect.min.x,item.clip_rect.min.y,item.clip_rect.max.x,item.clip_rect.max.y],verts,mesh.indices));
                            }
                        }
                    }
                    std::fs::write(folder.join(format!("{width}-{pass}.json")), serde_json::to_vec(&(updates,meshes)).unwrap()).unwrap();
                }
            }
            assert!((dims[0] - dims[1]).abs() < 0.01, "width {width}: original/new heights: {dims:?}");
        }
    }
    #[test]
    fn edge_light_stays_inset_monotonic_and_fades_at_side_midpoints() {
        let rect = Rect::from_min_size(pos2(10.0, 20.0), vec2(120.0, 32.0));
        let col = rgba(0xffffff, 0.80);

        for (top, inset) in [(true, 0.5), (true, 1.0), (false, 0.5)] {
            let shape = w_edge_light(rect, 16.0, col, top, inset);
            let egui::Shape::Path(path) = shape else {
                panic!("expected PathShape");
            };
            assert!(!path.closed);
            assert!(path.points.len() >= 14);
            let inner = rect.shrink(inset);
            for w in path.points.windows(2) {
                if top {
                    assert!(w[1].x >= w[0].x - 1e-4, "top arc x must be non-decreasing");
                } else {
                    assert!(w[1].x <= w[0].x + 1e-4, "bottom arc x must be non-increasing");
                }
            }
            for &q in &path.points {
                assert!(q.x >= inner.left() - 1e-3 && q.x <= inner.right() + 1e-3);
                assert!(q.y >= inner.top() - 1e-3 && q.y <= inner.bottom() + 1e-3);
            }
            if let egui::epaint::ColorMode::UV(f) = &path.stroke.color {
                assert_eq!(f(rect, path.points[0]).a(), 0);
                assert_eq!(f(rect, *path.points.last().unwrap()).a(), 0);
                let apex = pos2(rect.center().x, if top { inner.top() } else { inner.bottom() });
                assert_eq!(f(rect, apex), col);
            } else {
                panic!("expected UV color mode for edge light fade");
            }
        }

        assert!(matches!(w_edge_light(rect, 16.0, Color32::TRANSPARENT, true, 0.5), egui::Shape::Noop));
        assert!(matches!(w_edge_light(rect, 16.0, col, true, 20.0), egui::Shape::Noop));
    }
}
