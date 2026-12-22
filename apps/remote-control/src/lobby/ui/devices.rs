use super::*;

pub(super) fn ago(s: u64) -> String {
    if is_en() {
        match s {
            0..60 => "just now".into(),
            60..3600 => format!("{} min ago", s / 60),
            _ => format!("{} hr ago", s / 3600),
        }
    } else {
        match s {
            0..60 => "刚才".into(),
            60..3600 => format!("{} 分钟前", s / 60),
            _ => format!("{} 小时前", s / 3600),
        }
    }
}

/// The line under a device's name: its colour, and whether something is
/// going on (a spinner before it).
pub(super) fn sub_line(d: &Dev, session: Option<SessionInfo>) -> (String, Color32, bool) {
    if d.ask == Ask::In {
        return (
            tr(
                "请求添加为信任设备，同意后互相可见（控制仍需确认）",
                "Requests to add as a trusted device (visible after agreeing; control still asks)",
            )
            .into(),
            pal().amber_text,
            false,
        );
    }
    match session {
        Some(SessionInfo { state: SessionState::Connecting, .. }) => return (tr("正在连接…", "Connecting…").into(), pal().text3, true),
        Some(SessionInfo { state: SessionState::Waiting, since, .. }) => {
            let left = 30u64.saturating_sub(since.elapsed().as_secs());
            let s = if is_en() {
                if left > 0 {
                    format!("Waiting for approval · {left}s")
                } else {
                    "Waiting for approval".into()
                }
            } else if left > 0 {
                format!("等待对方确认 · {left} 秒")
            } else {
                "等待对方确认".into()
            };
            return (s, pal().text3, true);
        }
        Some(SessionInfo { state: SessionState::Connected, route, .. }) => {
            let label = match route {
                Some(r) if r.path != PathKind::None => {
                    let kind = match r.path {
                        PathKind::Direct => tr("会话直连", "Session Direct"),
                        PathKind::Relay => tr("会话中转", "Session Relay"),
                        PathKind::Public => tr("公共节点", "Public Relay"),
                        PathKind::None => "",
                    };
                    let rtt = match r.rtt_tenths_ms {
                        Some(t) if t < 10 => " <1 ms".to_string(),
                        Some(t) => format!(" {:.0} ms", t as f64 / 10.0),
                        None => String::new(),
                    };
                    format!("{} · {kind}{rtt}", tr("控制中", "Controlling"))
                }
                _ => tr("控制中", "Controlling").into(),
            };
            return (label, pal().green, false);
        }
        Some(SessionInfo { state: SessionState::Paused, .. }) => {
            return (tr("控制中 · 画面暂停", "Controlling · Video paused").into(), pal().amber_text, false);
        }
        None => {}
    }
    if d.ask == Ask::Out {
        return (tr("等待对方确认", "Waiting for acceptance").into(), pal().text3, true);
    }
    let via = match d.met.as_str() {
        _ if d.listed => "",
        "code" => tr(" · 连接码", " · Code"),
        "lan" => tr(" · 局域网", " · LAN"),
        "room" => tr(" · EasyTier", " · EasyTier"),
        _ => "",
    };
    let (s, color, busy) = match d.status {
        Status::Online { rtt_ms, path } => {
            let way = match path {
                PathKind::Direct => tr(" · 直连", " · Direct"),
                PathKind::Relay => tr(" · 经自建中转", " · Private Relay"),
                PathKind::Public => tr(" · 正在尝试直连", " · Finding Direct"),
                PathKind::None => "",
            };
            let ver = if d.version.is_empty() {
                String::new()
            } else {
                format!(" · v{}", d.version)
            };
            // This is the lobby's device connection, not the viewer's media link.
            // A missing selected path or zero sample means no RTT is available yet.
            let online = tr("在线", "Online");
            let link = tr("设备连接", "Device link");
            let label = if matches!(path, PathKind::None) {
                format!("{online} · {}{ver}", tr("设备连接路径待确认", "Device link: path pending"))
            } else if !rtt_ms.is_finite() || rtt_ms <= 0.0 {
                format!("{online} · {}{way}{ver}", tr("设备连接延迟待测", "Device link: latency pending"))
            } else if rtt_ms < 1.0 {
                format!("{online} · {link} <1 ms{way}{ver}")
            } else {
                format!("{online} · {link} {rtt_ms:.0} ms{way}{ver}")
            };
            (label, pal().text3, false)
        }
        Status::Checking => (tr("正在连接…", "Connecting…").into(), pal().text3, true),
        Status::Offline => (tr("离线", "Offline").into(), pal().text3, false),
        Status::Unreachable => (tr("无法连接", "Unable to connect").into(), pal().amber_text, false),
        Status::Refused(r) => (meet::refusal_text(r).into(), pal().amber_text, false),
    };
    (format!("{s}{via}"), color, busy)
}

// ---- The devices page's drawing helpers: the demo's cards (`lobby7.css` `.group.devs`) ----

/// The demo's `cubic-bezier(x1, y1, x2, y2)` at `t`.
pub(super) fn dev_bezier(x1: f32, y1: f32, x2: f32, y2: f32, t: f32) -> f32 {
    if t <= 0.0 {
        return 0.0;
    }
    if t >= 1.0 {
        return 1.0;
    }
    let at = |a: f32, b: f32, u: f32| 3.0 * (1.0 - u) * (1.0 - u) * u * a + 3.0 * (1.0 - u) * u * u * b + u * u * u;
    // x(u) only grows (x1 and x2 lie in 0..1): halving finds u.
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..22 {
        let mid = 0.5 * (lo + hi);
        if at(x1, x2, mid) < t {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    at(y1, y2, 0.5 * (lo + hi))
}

/// `--ease`.
pub(super) fn dev_ease(t: f32) -> f32 {
    dev_bezier(0.2, 0.8, 0.2, 1.0, t)
}

/// `--ease-out`.
pub(super) fn dev_ease_out(t: f32) -> f32 {
    dev_bezier(0.16, 1.0, 0.3, 1.0, t)
}

/// `--spring`: past the end, then back.
pub(super) fn dev_spring(t: f32) -> f32 {
    dev_bezier(0.34, 1.56, 0.64, 1.0, t)
}

/// `--spring-soft`.
pub(super) fn dev_spring_soft(t: f32) -> f32 {
    dev_bezier(0.25, 1.25, 0.4, 1.0, t)
}

/// CSS `ease`, what a transition without a timing function uses.
pub(super) fn dev_css_ease(t: f32) -> f32 {
    dev_bezier(0.25, 0.1, 0.25, 1.0, t)
}

/// CSS `ease-in-out`.
pub(super) fn dev_ease_in_out(t: f32) -> f32 {
    dev_bezier(0.42, 0.0, 0.58, 1.0, t)
}

#[derive(Clone, Copy)]
pub(super) struct DevTween {
    pub(super) from: f32,
    pub(super) to: f32,
    pub(super) t0: f64,
    pub(super) dur: f32,
}

/// A CSS transition of one value: when `target` changes it runs from where
/// it is to `target` in `dur` seconds along `ease`; turning back before the
/// end takes only as long as it had gone (CSS's reversing rule).
pub(super) fn dev_tween(ctx: &egui::Context, id: Id, target: f32, dur: f32, ease: fn(f32) -> f32) -> f32 {
    let now = ctx.input(|i| i.time);
    let at = |tw: &DevTween| {
        if tw.dur <= 0.0 {
            return tw.to;
        }
        let p = ((now - tw.t0) as f32 / tw.dur).clamp(0.0, 1.0);
        tw.from + (tw.to - tw.from) * ease(p)
    };
    let mut tw = match ctx.data(|d| d.get_temp::<DevTween>(id)) {
        Some(tw) => tw,
        None => {
            let tw = DevTween { from: target, to: target, t0: now, dur: 0.0 };
            ctx.data_mut(|d| d.insert_temp(id, tw));
            tw
        }
    };
    if tw.to != target {
        let cur = at(&tw);
        let span = (tw.to - tw.from).abs();
        let mut dur = dur;
        if span > 1e-6 && (target - tw.from).abs() < 1e-6 {
            dur *= ((cur - target).abs() / span).clamp(0.0, 1.0);
        }
        tw = DevTween { from: cur, to: target, t0: now, dur };
        ctx.data_mut(|d| d.insert_temp(id, tw));
    }
    if now - tw.t0 < tw.dur as f64 {
        ctx.request_repaint();
    }
    at(&tw)
}

/// How far (0 to 1, linear) an animation that plays when something appears
/// has got: `dur` seconds from the first frame `on` held; 0 while it does not.
pub(super) fn dev_enter(ctx: &egui::Context, id: Id, on: bool, dur: f32) -> f32 {
    if !on {
        ctx.data_mut(|d| d.remove::<f64>(id));
        return 0.0;
    }
    let now = ctx.input(|i| i.time);
    let t0 = ctx.data_mut(|d| *d.get_temp_mut_or(id, now));
    let p = ((now - t0) as f32 / dur).clamp(0.0, 1.0);
    if p < 1.0 {
        ctx.request_repaint();
    }
    p
}

/// Where the shapes painted from now on start, for [`dev_transform_since`].
pub(super) fn dev_mark(ui: &egui::Ui) -> egui::layers::ShapeIdx {
    let layer = ui.layer_id();
    ui.ctx().graphics_mut(|g| g.entry(layer).next_idx())
}

/// Moves and scales what was painted since `start` (CSS `transform`), its
/// clip with it when `clip` (an `overflow: hidden` box that moves too).
pub(super) fn dev_transform_since(ui: &egui::Ui, start: egui::layers::ShapeIdx, t: egui::emath::TSTransform, clip: bool) {
    if t == egui::emath::TSTransform::IDENTITY {
        return;
    }
    let layer = ui.layer_id();
    ui.ctx().graphics_mut(|g| {
        let list = g.entry(layer);
        let end = list.next_idx();
        if clip {
            list.transform_range(start, end, t);
        } else {
            let outer = ui.clip_rect();
            for i in start.0..end.0 {
                list.mutate_shape(egui::layers::ShapeIdx(i), |s| {
                    s.shape.transform(t);
                    if s.clip_rect != outer {
                        s.clip_rect = (t * s.clip_rect).intersect(outer);
                    }
                });
            }
        }
    });
}

/// Scales by `s` about `c`.
pub(super) fn dev_scale_about(c: Pos2, s: f32) -> egui::emath::TSTransform {
    egui::emath::TSTransform::new(c.to_vec2() * (1.0 - s), s)
}

/// `a` over `b`, both premultiplied (CSS's layered backgrounds).
pub(super) fn dev_over(a: Color32, b: Color32) -> Color32 {
    let k = 1.0 - a.a() as f32 / 255.0;
    let mix = |x: u8, y: u8| (x as f32 + y as f32 * k).round().min(255.0) as u8;
    Color32::from_rgba_premultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

/// CSS `filter: brightness(k)`: on the straight colour, so white stays white.
pub(super) fn dev_bright(c: Color32, k: f32) -> Color32 {
    if k == 1.0 || c.a() == 0 {
        return c;
    }
    let a = c.a() as f32;
    let f = |v: u8| ((v as f32 / a * k).min(1.0) * a).round() as u8;
    Color32::from_rgba_premultiplied(f(c.r()), f(c.g()), f(c.b()), c.a())
}

/// `linear-gradient(deg, stops…)` over `rect` at `q`, CSS angles (0deg up,
/// clockwise) and gradient line.
pub(super) fn dev_linear(rect: Rect, deg: f32, stops: &[(f32, Color32)], q: Pos2) -> Color32 {
    let a = deg.to_radians();
    let dir = vec2(a.sin(), -a.cos());
    let len = (rect.width() * dir.x.abs() + rect.height() * dir.y.abs()).max(1.0);
    let t = ((q - rect.center()).dot(dir) / len + 0.5).clamp(0.0, 1.0);
    let i = stops.iter().position(|s| s.0 >= t).unwrap_or(stops.len() - 1).max(1);
    let (t0, c0) = stops[i - 1];
    let (t1, c1) = stops[i];
    c0.lerp_to_gamma(c1, if t1 > t0 { ((t - t0) / (t1 - t0)).clamp(0.0, 1.0) } else { 1.0 })
}

/// The light under the pointer: `radial-gradient(240px circle at pointer,
/// sheen, transparent 65%)`.
pub(super) fn dev_sheen(at: Option<Pos2>, q: Pos2) -> Color32 {
    match at {
        Some(c) => pal().sheen.gamma_multiply((1.0 - q.distance(c) / (240.0 * 0.65)).max(0.0)),
        None => Color32::TRANSPARENT,
    }
}

/// The outline of `rect` with corners of `r`, clockwise from the top left
/// corner's left end; the same number of points for the same `nh`/`nv`
/// (points along the edges), so rings of it can be stitched together.
pub(super) fn dev_outline(out: &mut Vec<Pos2>, rect: Rect, r: f32, nh: usize, nv: usize) {
    const K: usize = 8;
    let r = r.max(0.0).min(rect.width() / 2.0).min(rect.height() / 2.0);
    let (x0, y0, x1, y1) = (rect.left(), rect.top(), rect.right(), rect.bottom());
    let corner = |out: &mut Vec<Pos2>, c: Pos2, a0: f32| {
        for k in 0..=K {
            let a = (a0 + 90.0 * k as f32 / K as f32).to_radians();
            out.push(c + r * vec2(a.cos(), a.sin()));
        }
    };
    let edge = |out: &mut Vec<Pos2>, a: Pos2, b: Pos2, n: usize| {
        for j in 1..n {
            out.push(a.lerp(b, j as f32 / n as f32));
        }
    };
    corner(out, pos2(x0 + r, y0 + r), 180.0);
    edge(out, pos2(x0 + r, y0), pos2(x1 - r, y0), nh);
    corner(out, pos2(x1 - r, y0 + r), 270.0);
    edge(out, pos2(x1, y0 + r), pos2(x1, y1 - r), nv);
    corner(out, pos2(x1 - r, y1 - r), 0.0);
    edge(out, pos2(x1 - r, y1), pos2(x0 + r, y1), nh);
    corner(out, pos2(x0 + r, y1 - r), 90.0);
    edge(out, pos2(x0, y1 - r), pos2(x0, y0 + r), nv);
}

/// Rings of `n` points each, one after the other in `mesh`: triangles between neighbours.
pub(super) fn dev_stitch(mesh: &mut egui::Mesh, rings: usize, n: usize) {
    for i in 0..rings.saturating_sub(1) {
        for j in 0..n {
            let a = (i * n + j) as u32;
            let b = (i * n + (j + 1) % n) as u32;
            let n = n as u32;
            mesh.add_triangle(a, b, a + n);
            mesh.add_triangle(b, b + n, a + n);
        }
    }
}

pub(super) fn dev_ring_counts(rect: Rect) -> (usize, usize) {
    (((rect.width() / 10.0).ceil() as usize).max(1), ((rect.height() / 10.0).ceil() as usize).max(1))
}

/// A rounded rect filled with `color(pos)` (premultiplied), anti-aliased:
/// gradients and the light under the pointer, which `rect_filled` cannot do.
pub(super) fn dev_fill(p: &egui::Painter, rect: Rect, r: f32, color: impl Fn(Pos2) -> Color32) {
    let aa = 0.5 / p.pixels_per_point();
    let half = 0.5 * rect.width().min(rect.height());
    let (nh, nv) = dev_ring_counts(rect);
    let mut insets = vec![-aa, aa];
    insets.extend([2.0, 4.0, 7.0, 11.0, 16.0, 22.0, 30.0, 40.0].into_iter().filter(|d| *d < half));
    insets.push(half);
    let mut mesh = egui::Mesh::default();
    let mut pts = Vec::new();
    for (i, d) in insets.iter().enumerate() {
        pts.clear();
        dev_outline(&mut pts, rect.shrink(*d), r - d, nh, nv);
        for &q in &pts {
            mesh.colored_vertex(q, if i == 0 { Color32::TRANSPARENT } else { color(q) });
        }
    }
    dev_stitch(&mut mesh, insets.len(), pts.len());
    p.add(mesh);
}

/// erf, to within 1.5e-7 (Abramowitz and Stegun 7.1.26).
pub(super) fn dev_erf(x: f32) -> f32 {
    let s = x.signum();
    let x = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * x);
    let y = 1.0 - (((((1.061_405_4 * t - 1.453_152) * t) + 1.421_413_8) * t - 0.284_496_74) * t + 0.254_829_6) * t * (-x * x).exp();
    s * y
}

/// How much of a rounded rect blurred by a Gaussian of `sigma` covers `q`.
pub(super) fn dev_cover(q: Pos2, rect: Rect, r: f32, sigma: f32) -> f32 {
    let k = std::f32::consts::FRAC_1_SQRT_2 / sigma.max(0.01);
    let axis = |v: f32, a: f32, b: f32| 0.5 * (dev_erf((v - a) * k) - dev_erf((v - b) * k));
    let boxed = axis(q.x, rect.left(), rect.right()) * axis(q.y, rect.top(), rect.bottom());
    let r = r.min(rect.width() / 2.0).min(rect.height() / 2.0).max(0.0);
    let h = (rect.size() / 2.0 - Vec2::splat(r)).max(Vec2::ZERO);
    let d = (q - rect.center()).abs() - h;
    let sd = vec2(d.x.max(0.0), d.y.max(0.0)).length() + d.x.max(d.y).min(0.0) - r;
    boxed.min(0.5 * (1.0 - dev_erf(sd * k)))
}

/// CSS `box-shadow: 0 dy blur spread color` around a rounded rect, outside
/// it only, as CSS paints it: nothing shows through a see-through card.
pub(super) fn dev_shadow(p: &egui::Painter, rect: Rect, r: f32, dy: f32, blur: f32, spread: f32, color: Color32) {
    let sigma = (blur / 2.0).max(0.01);
    let shape = rect.translate(vec2(0.0, dy)).expand(spread);
    let shape_r = (r + spread).max(0.0);
    let reach = 1.5 * blur + dy.abs() + spread.max(0.0) + 1.0;
    let aa = 0.5 / p.pixels_per_point();
    let (nh, nv) = dev_ring_counts(rect);
    let mut outs = vec![-aa];
    outs.extend([1.0, 2.5, 4.5, 7.0, 10.0, 14.0, 19.0, 25.0, 32.0, 40.0, 50.0, 62.0].into_iter().filter(|e| *e < reach));
    outs.push(reach);
    let mut mesh = egui::Mesh::default();
    let mut pts = Vec::new();
    for e in &outs {
        pts.clear();
        dev_outline(&mut pts, rect.expand(*e), r + e, nh, nv);
        for &q in &pts {
            mesh.colored_vertex(q, color.gamma_multiply(dev_cover(q, shape, shape_r, sigma)));
        }
    }
    dev_stitch(&mut mesh, outs.len(), pts.len());
    p.add(mesh);
}

/// CSS `box-shadow: inset 0 dy blur color`: the inside darkened where the
/// box, moved by `dy` and blurred, does not reach.
pub(super) fn dev_inset_shadow(p: &egui::Painter, rect: Rect, r: f32, dy: f32, blur: f32, color: Color32) {
    let hole = rect.translate(vec2(0.0, dy));
    dev_fill(p, rect, r, |q| color.gamma_multiply(1.0 - dev_cover(q, hole, r, blur / 2.0)));
}

/// CSS `box-shadow: inset 0 1px 0 color` (top, or `inset 0 -1px 0` at the
/// bottom): a hairline along the inside edge that thins down the corners.
pub(super) fn dev_edge_light(p: &egui::Painter, rect: Rect, r: f32, color: Color32, top: bool, inset: f32) {
    p.add(w_edge_light(rect, r, color, top, inset));
}

/// `--sh-sm`: the shadow under cards, (dy, blur, spread, colour).
pub(super) fn dev_sh_sm() -> (f32, f32, f32, Color32) {
    if theme::light() { (6.0, 16.0, -8.0, pal().shadow) } else { (6.0, 18.0, -6.0, pal().shadow) }
}

/// `--sh-md`: popups, two shadows.
pub(super) fn dev_sh_md() -> [(f32, f32, f32, Color32); 2] {
    if theme::light() {
        [(18.0, 44.0, -10.0, rgba(0x282c36, 0.26)), (3.0, 10.0, 0.0, rgba(0x282c36, 0.07))]
    } else {
        [(18.0, 48.0, -8.0, rgba(0x000000, 0.6)), (4.0, 14.0, 0.0, rgba(0x000000, 0.25))]
    }
}

/// The demo keeps its blue for the field with the focus and its 添加
/// (`--accent`, `--accent-text`); its tints are neutral (`--accent-tint`, `-2`, `--accent-glow`).
pub(super) fn dev_blue() -> Color32 {
    pal().accent
}

pub(super) fn dev_blue_text() -> Color32 {
    pal().accent_text
}

pub(super) fn dev_tint(strong: bool) -> Color32 {
    let c = pal();
    if c.tinted {
        if strong { c.av_ring } else { c.av_tint }
    } else {
        match (theme::light(), strong) {
            (true, false) => rgba(0x000000, 0.06),
            (true, true) => rgba(0x000000, 0.10),
            (false, false) => rgba(0xffffff, 0.10),
            (false, true) => rgba(0xffffff, 0.16),
        }
    }
}

pub(super) fn dev_glow() -> Color32 {
    pal().accent_glow
}

/// The icon `c` centred on `at`, turned by `angle` (radians, clockwise).
pub(super) fn dev_glyph(p: &egui::Painter, at: Pos2, c: char, size: f32, color: Color32, angle: f32) {
    let g = p.layout_no_wrap(c.to_string(), FontId::new(size, FontFamily::Name(ICONS.into())), color);
    let pos = at - g.size() / 2.0;
    p.add(egui::epaint::TextShape::new(pos, g, color).with_angle_and_anchor(angle, Align2::CENTER_CENTER));
}

/// `text` in one line at `size`, bold or regular.
pub(super) fn dev_text(ui: &egui::Ui, text: &str, size: f32, strong: bool, color: Color32) -> Arc<Galley> {
    ui.painter().layout_no_wrap(text.to_string(), if strong { bold(size) } else { font(size) }, color)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum DevLook {
    /// `button`: a glass fill with a rim.
    Normal,
    /// `button.ghost`: no fill until the pointer is on it.
    Ghost,
    /// `button.primary`.
    Primary,
    /// Warm amber primary (同意 on an asking card).
    Warm,
    /// `button.soft`: a tint and blue text (添加).
    Soft,
}

/// A button in the demo's sizes for this page (28 high on cards, 38 in the
/// head), which `Btn` does not come in.
pub(super) struct DevBtn<'a> {
    pub(super) text: &'a str,
    pub(super) icon: Option<char>,
    pub(super) look: DevLook,
    pub(super) h: f32,
    pub(super) size: f32,
    pub(super) pad: f32,
    /// Corners; a pill when `None`.
    pub(super) radius: Option<f32>,
    pub(super) enabled: bool,
    pub(super) name: Option<String>,
}

impl<'a> DevBtn<'a> {
    pub(super) fn new(text: &'a str, look: DevLook, h: f32, size: f32, pad: f32) -> Self {
        DevBtn { text, icon: None, look, h, size, pad, radius: None, enabled: true, name: None }
    }

    pub(super) fn icon(mut self, c: char) -> Self {
        self.icon = Some(c);
        self
    }

    pub(super) fn radius(mut self, r: f32) -> Self {
        self.radius = Some(r);
        self
    }

    pub(super) fn name(mut self, name: String) -> Self {
        self.name = Some(name);
        self
    }

    pub(super) fn width(&self, ui: &egui::Ui) -> f32 {
        let tw = dev_text(ui, self.text, self.size, false, Color32::PLACEHOLDER).size().x;
        tw + if self.icon.is_some() { 14.0 + 6.0 } else { 0.0 } + 2.0 * self.pad
    }

    /// Draws it with its right edge at `right`, centred on `cy`.
    pub(super) fn show_at(&self, ui: &mut egui::Ui, id: Id, right: f32, cy: f32) -> egui::Response {
        let w = self.width(ui);
        let rect = Rect::from_min_size(pos2(right - w, cy - self.h / 2.0), vec2(w, self.h));
        self.show_in(ui, id, rect)
    }

    pub(super) fn show_in(&self, ui: &mut egui::Ui, id: Id, rect: Rect) -> egui::Response {
        let on = self.enabled;
        let r = ui.interact(rect, id, if on { Sense::click() } else { Sense::hover() });
        let name = self.name.clone().unwrap_or_else(|| self.text.to_string());
        r.widget_info(|| WidgetInfo::labeled(WidgetType::Button, on, &name));
        let ctx = ui.ctx().clone();
        let hot = on && r.hovered();
        let down = on && r.is_pointer_button_down_on();
        let ht = dev_tween(&ctx, id.with("hot"), hot as u8 as f32, 0.2, dev_ease);
        // `:active` shrinks it in 0.1 s; it springs back in 0.45 s.
        let scale = dev_tween(&ctx, id.with("down"), if down { 0.93 } else { 1.0 }, if down { 0.1 } else { 0.45 }, dev_spring);
        let start = dev_mark(ui);
        let p = ui.painter().clone();
        let c = pal();
        let fade = if on { 1.0 } else { 0.42 };
        let rad = self.radius.unwrap_or(rect.height() / 2.0);
        let light = theme::light();
        let fg = match self.look {
            DevLook::Normal => {
                p.rect_filled(rect, rad, c.fill.lerp_to_gamma(c.fill_hover, ht).gamma_multiply(fade));
                p.rect_stroke(rect, rad, Stroke::new(1.0, c.stroke.gamma_multiply(fade)), StrokeKind::Inside);
                let rim = if light { rgba(0xffffff, 0.80) } else { c.btn_rim };
                dev_edge_light(&p, rect, rad, rim.gamma_multiply(fade), true, 1.0);
                c.text
            }
            DevLook::Ghost => {
                if ht > 0.0 {
                    p.rect_filled(rect, rad, c.fill.gamma_multiply(ht * fade));
                }
                c.text2.lerp_to_gamma(c.text, ht)
            }
            DevLook::Primary => {
                let (dy, blur, sh_col) = if light {
                    (1.0, 3.0, rgba(0x000000, 0.08))
                } else {
                    (1.5, 4.0, rgba(0x000000, 0.24))
                };
                dev_shadow(&p, rect, rad, dy, blur, 0.0, sh_col.gamma_multiply(fade));
                let fill = c.btn_primary.lerp_to_gamma(c.btn_primary_hover, ht);
                let border = if light { rgba(0x000000, 0.10) } else { rgba(0xffffff, 0.14) };
                p.rect(rect, rad, fill.gamma_multiply(fade), Stroke::new(1.0, border.gamma_multiply(fade)), StrokeKind::Inside);
                c.on_accent
            }
            DevLook::Warm => {
                let (dy, blur, sh_col) = if light {
                    (1.0, 3.0, rgba(0x000000, 0.08))
                } else {
                    (1.5, 4.0, rgba(0x000000, 0.26))
                };
                dev_shadow(&p, rect, rad, dy, blur, 0.0, sh_col.gamma_multiply(fade));
                let fill = if light {
                    hex(0xefb14e).lerp_to_gamma(hex(0xe7a132), ht)
                } else {
                    hex(0xe6ac4c).lerp_to_gamma(hex(0xf1ba59), ht)
                };
                let border = if light { rgba(0x9a5800, 0.22) } else { rgba(0xffffff, 0.16) };
                p.rect(rect, rad, fill.gamma_multiply(fade), Stroke::new(1.0, border.gamma_multiply(fade)), StrokeKind::Inside);
                if light { hex(0x492200) } else { hex(0x1d0d03) }
            }
            DevLook::Soft => {
                p.rect_filled(rect, rad, dev_tint(false).lerp_to_gamma(dev_tint(true), ht).gamma_multiply(fade));
                let rim = if light { rgba(0xffffff, 0.35) } else { c.btn_rim };
                dev_edge_light(&p, rect, rad, rim.gamma_multiply(fade), true, 0.5);
                dev_blue_text()
            }
        };
        let fg = fg.gamma_multiply(fade);
        let g = dev_text(ui, self.text, self.size, false, fg);
        let icon_w = if self.icon.is_some() { 20.0 } else { 0.0 };
        let mut x = rect.center().x - (icon_w + g.size().x) / 2.0;
        if let Some(ch) = self.icon {
            let at = pos2(x + 7.0, rect.center().y);
            dev_glyph(&p, at, ch, 14.0, fg, 0.0);
            x += icon_w;
        }
        p.galley(pos2(x, rect.center().y - g.size().y / 2.0), g, fg);
        dev_transform_since(ui, start, dev_scale_about(rect.center(), scale), false);
        if on { r.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r }
    }
}

/// `.dot`: a device's status, 8 across without an opaque cutout ring; `glow`
/// a soft halo; `pulse` the ring of one being controlled (`ring-green 1.8s`).
pub(super) fn dev_dot(ui: &egui::Ui, at: Pos2, color: Color32, glow: bool, pulse: bool) {
    let p = ui.painter();
    if glow {
        dev_shadow(p, Rect::from_center_size(at, Vec2::splat(8.0)), 4.0, 0.0, 6.0, 0.0, color.gamma_multiply(0.55));
    }
    if pulse {
        let phase = ((ui.input(|i| i.time) / 1.8).fract()) as f32;
        let k = if phase < 0.5 { dev_ease_in_out(phase * 2.0) } else { 1.0 - dev_ease_in_out(phase * 2.0 - 1.0) };
        p.circle_filled(at, 4.0 + 1.5 + 4.0 * k, rgba(0x30d158, 0.45 * (1.0 - k)));
        ui.ctx().request_repaint();
    }
    p.circle_filled(at, 4.0, color);
}

/// Traveling warm golden glint along an asking card's 1px rim, synced to
/// `wave_x` so the border catches the light as the wave sweeps left ↔ right.
pub(super) fn dev_ask_rim(p: &egui::Painter, rect: Rect, radius: f32, wave_x: f32) {
    use egui::epaint::{CornerRadiusF32, PathShape, PathStroke, tessellator::path::rounded_rectangle};
    let mut points = Vec::new();
    rounded_rectangle(&mut points, rect.shrink(0.5), CornerRadiusF32::same((radius - 0.5).max(0.0)));
    let span = (rect.width() * 0.42).max(1.0);
    let cy = rect.center().y;
    let base = if theme::light() { hex(0xff9f0a) } else { hex(0xffc966) };
    let (a_min, a_peak) = if theme::light() { (0.14, 0.46) } else { (0.14, 0.50) };
    let stroke = PathStroke::new_uv(1.15, move |_, pos| {
        let dx = ((pos.x - wave_x) + (pos.y - cy) * 0.25) / span;
        let f = (1.0 - dx * dx).max(0.0);
        let w = f * f;
        base.gamma_multiply(a_min + a_peak * w)
    });
    p.add(egui::Shape::Path(PathShape { points, closed: true, fill: Color32::TRANSPARENT, stroke }));
}

/// `.spin` before a card's second line: 13 across, a 2px track of
/// `--accent-tint-2` with a quarter of `--accent-text`, 0.7 s a turn.
pub(super) fn dev_spin(ui: &egui::Ui, at: Pos2) {
    let p = ui.painter();
    p.circle_stroke(at, 5.5, Stroke::new(2.0, dev_tint(true)));
    let start = (ui.input(|i| i.time) / 0.7).fract() as f32 * std::f32::consts::TAU - 0.75 * std::f32::consts::PI;
    let points = (0..=10)
        .map(|k| {
            let a = start + k as f32 / 10.0 * std::f32::consts::FRAC_PI_2;
            at + 5.5 * vec2(a.cos(), a.sin())
        })
        .collect();
    p.add(egui::Shape::line(points, Stroke::new(2.0, dev_blue_text())));
    ui.ctx().request_repaint();
}

/// `.tip-box` of the top split code capsule: under the hovered half's right end
/// once the pointer has rested on it 0.35 s, dropping in (`--spring`).
pub(super) fn dev_hover_tip(ctx: &egui::Context, id: Id, r: &egui::Response, text: &str) {
    let now = ctx.input(|i| i.time);
    let on = if r.hovered() {
        let t0 = ctx.data_mut(|d| *d.get_temp_mut_or(id.with("t0"), now));
        let wait = 0.35 - (now - t0);
        if wait > 0.0 {
            ctx.request_repaint_after(Duration::from_secs_f64(wait));
        }
        wait <= 0.0
    } else {
        ctx.data_mut(|d| d.remove::<f64>(id.with("t0")));
        false
    };
    let o = dev_tween(ctx, id.with("o"), on as u8 as f32, 0.18, dev_css_ease);
    let s = dev_tween(ctx, id.with("s"), on as u8 as f32, 0.35, dev_spring);
    if o <= 0.0 {
        return;
    }
    let c = pal();
    let anchor = pos2(r.rect.right(), r.rect.bottom() + 8.0);
    egui::Area::new(id).order(Order::Tooltip).fixed_pos(anchor).interactable(false).show(ctx, |ui| {
        ui.multiply_opacity(o.clamp(0.0, 1.0));
        let g = ui.painter().layout_no_wrap(text.to_string(), font(12.0), c.text);
        let size = g.size() + vec2(22.0, 14.0);
        let tip = Rect::from_min_size(anchor - vec2(size.x, 0.0), size);
        let mark = dev_mark(ui);
        let p = ui.painter().clone().with_clip_rect(ctx.content_rect());
        for (dy, blur, spread, col) in dev_sh_md().into_iter().rev() {
            dev_shadow(&p, tip, 10.0, dy, blur, spread, col);
        }
        p.rect_filled(tip, 10.0, c.pop);
        p.rect_stroke(tip, 10.0, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
        p.galley(tip.min + vec2(11.0, 7.0), g, c.text);
        let t = egui::emath::TSTransform::from_translation(vec2(0.0, -6.0 * (1.0 - s))) * dev_scale_about(anchor, 0.96 + 0.04 * s);
        dev_transform_since(ui, mark, t, false);
    });
}

/// Crisp 16×16 vector QR icon matching the prototype (`SVG.qr`).
pub(super) fn paint_qr_icon(p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let k = size / 16.0;
    let o = center - vec2(size * 0.5, size * 0.5);
    let st = Stroke::new((1.55 * k).max(1.1), color);
    let rrect = |x: f32, y: f32, w: f32, h: f32| Rect::from_min_size(o + vec2(x * k, y * k), vec2(w * k, h * k));
    for (x, y) in [(2.0, 2.0), (9.2, 2.0), (2.0, 9.2)] {
        p.rect_stroke(rrect(x, y, 4.8, 4.8), 1.0 * k, st, StrokeKind::Middle);
    }
    p.rect_filled(rrect(9.0, 9.0, 2.3, 2.3), 0.5 * k, color);
    p.rect_filled(rrect(12.2, 9.0, 2.1, 1.8), 0.4 * k, color);
    p.rect_filled(rrect(9.0, 12.6, 2.5, 1.7), 0.4 * k, color);
    p.rect_filled(rrect(12.5, 11.8, 1.8, 2.5), 0.4 * k, color);
}

/// Crisp 16×16 vector picture icon matching the prototype (`SVG.img`).
pub(super) fn paint_img_icon(p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let k = size / 16.0;
    let o = center - vec2(size * 0.5, size * 0.5);
    let pt = |x: f32, y: f32| o + vec2(x * k, y * k);
    let st = Stroke::new((1.45 * k).max(1.0), color);
    p.rect_stroke(Rect::from_min_size(pt(2.0, 3.0), vec2(12.0 * k, 10.0 * k)), 1.8 * k, st, StrokeKind::Middle);
    p.circle_filled(pt(5.8, 6.4), 1.15 * k, color);
    p.add(egui::Shape::line(vec![pt(2.6, 11.4), pt(5.7, 8.5), pt(8.1, 10.6), pt(9.9, 9.0), pt(13.4, 12.0)], st));
}

/// Crisp vector close cross (`×`).
pub(super) fn paint_close_x(p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.34;
    let st = Stroke::new(1.5, color);
    p.line_segment([center + vec2(-r, -r), center + vec2(r, r)], st);
    p.line_segment([center + vec2(r, -r), center + vec2(-r, r)], st);
}

/// Paints an ISO/IEC 18004 QR code inside `rect` with rounded finder patterns and
/// subtly rounded `#14161c` modules on a crisp `#ffffff` stage (matching `RC_QR.toSvg`).
pub(super) fn paint_qr_matrix(p: &egui::Painter, rect: Rect, qr: &qr::QrCode, alpha: f32) {
    let pad = 2.0f32;
    let n = qr.size as f32;
    let cell = rect.width() / (n + pad * 2.0);
    let fg = hex(0x14161c).gamma_multiply(alpha);
    let bg = Color32::WHITE.gamma_multiply(alpha);
    let inset = if qr.size <= 37 { 0.05 } else { 0.02 };
    let mod_r = if qr.size <= 37 { cell * 0.24 } else { cell * 0.14 };

    for r in 0..qr.size {
        for c in 0..qr.size {
            if !qr.get(r, c) || qr.is_finder(r, c) {
                continue;
            }
            let x = rect.left() + (c as f32 + pad + inset) * cell;
            let y = rect.top() + (r as f32 + pad + inset) * cell;
            let s = (1.0 - 2.0 * inset) * cell;
            p.rect_filled(Rect::from_min_size(pos2(x, y), vec2(s, s)), mod_r, fg);
        }
    }

    for (fr, fc) in [(0usize, 0usize), (0, qr.size - 7), (qr.size - 7, 0)] {
        let x = rect.left() + (fc as f32 + pad) * cell;
        let y = rect.top() + (fr as f32 + pad) * cell;
        p.rect_filled(Rect::from_min_size(pos2(x, y), vec2(7.0 * cell, 7.0 * cell)), 1.55 * cell, fg);
        p.rect_filled(Rect::from_min_size(pos2(x + cell, y + cell), vec2(5.0 * cell, 5.0 * cell)), 0.90 * cell, bg);
        p.rect_filled(
            Rect::from_min_size(pos2(x + 2.0 * cell, y + 2.0 * cell), vec2(3.0 * cell, 3.0 * cell)),
            0.70 * cell,
            fg,
        );
    }
}

/// Truncates a long `rc1...` connection code as `rc1xxxxxxxxx…xxxxxx` for the pill display.
pub(super) fn short_qr_code(code: &str) -> String {
    let chars: Vec<char> = code.chars().collect();
    if chars.len() <= 21 {
        return code.to_string();
    }
    let head: String = chars[..12].iter().collect();
    let tail: String = chars[chars.len() - 6..].iter().collect();
    format!("{head}…{tail}")
}

/// A banner of the devices page: in place at once while it holds, sliding
/// down into it (`slide-down .4s --spring-soft`); gone at once after, as
/// in the demo.
pub(super) fn dev_reveal(ui: &mut egui::Ui, id: Id, open: bool, gap: f32, add: impl FnOnce(&mut egui::Ui)) {
    let e = dev_enter(ui.ctx(), id, open, 0.4);
    if !open {
        return;
    }
    let k = dev_spring_soft(e);
    let w = ui.available_width();
    let mut child = ui.new_child(UiBuilder::new().max_rect(Rect::from_min_size(ui.cursor().min, vec2(w, f32::INFINITY))));
    child.multiply_opacity(k.clamp(0.0, 1.0));
    let mark = dev_mark(&child);
    add(&mut child);
    dev_transform_since(&child, mark, egui::emath::TSTransform::from_translation(vec2(0.0, -8.0 * (1.0 - k))), false);
    let h = child.min_rect().height();
    ui.allocate_space(vec2(w, h + gap));
}

/// `.banner.quiet`: someone asks to control this computer; the consent
/// window does the asking, 查看 brings it up. True when 查看 was clicked.
pub(super) fn dev_quiet_banner(ui: &mut egui::Ui, name: &str) -> bool {
    let c = pal();
    let rect = Rect::from_min_size(ui.cursor().min, vec2(ui.available_width(), 44.0));
    let p = ui.painter().clone();
    p.rect_filled(rect, 10.0, c.card);
    p.rect_stroke(rect, 10.0, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
    p.circle_filled(pos2(rect.left() + 14.0 + 3.5, rect.center().y), 3.5, c.amber);
    let r = DevBtn::new(tr("查看", "Show"), DevLook::Ghost, 30.0, 12.5, 12.0).radius(7.0).show_at(
        ui,
        Id::new("dev-quiet-show"),
        rect.right() - 6.0,
        rect.center().y,
    );
    let tx = rect.left() + 14.0 + 7.0 + 12.0;
    let mut job = LayoutJob::default();
    let strong = TextFormat { font_id: font(13.0), color: c.text, ..Default::default() };
    let plain = TextFormat { font_id: font(13.0), color: c.text2, ..Default::default() };
    job.append(name, 0.0, strong);
    job.append(tr(" 正在请求控制本机", " wants to control this PC"), 0.0, plain);
    job.wrap.max_width = (r.rect.left() - 12.0 - tx).max(20.0);
    job.wrap.max_rows = 1;
    let g = ui.painter().layout_job(job);
    p.galley(pos2(tx, rect.center().y - g.size().y / 2.0), g, c.text2);
    ui.advance_cursor_after_rect(rect);
    r.clicked()
}

/// `relay.example.com` of `https://relay.example.com:7843/`; an address stays whole.
pub(super) fn short_host(urls: &str) -> String {
    let first = host_of(urls.split(',').next().unwrap_or(""));
    let h = first.rsplit_once(':').filter(|(_, port)| port.chars().all(|c| c.is_ascii_digit())).map_or(first.as_str(), |(h, _)| h);
    let h = h.trim_matches(['[', ']']);
    if h.chars().any(|c| c.is_ascii_alphabetic()) && !h.contains(':') {
        h.split('.').next().unwrap_or(h).to_string()
    } else {
        h.to_string()
    }
}


/// `relay.example.com:7843` of `https://relay.example.com:7843/`.
/// The hosts of a relay's addresses (comma-separated URLs), for showing.
pub(super) fn host_of(urls: &str) -> String {
    let host = |url: &str| {
        let s = url.split_once("://").map_or(url, |(_, r)| r);
        s.split(['/', '?']).next().unwrap_or(s).to_string()
    };
    urls.split(',').filter(|u| !u.trim().is_empty()).map(|u| host(u.trim())).collect::<Vec<_>>().join(" · ")
}

pub(super) fn self_form_icon(form: u8) -> char {
    self_form_icon_with(form, crate::discovery::local_device_form)
}

pub(super) fn self_form_icon_with(form: u8, fallback: impl FnOnce() -> u8) -> char {
    let effective = if form == rc_proto::proto::FORM_UNKNOWN {
        fallback()
    } else {
        form
    };
    match effective {
        rc_proto::proto::FORM_LAPTOP => ic::LAPTOP,
        _ => ic::DESKTOP,
    }
}

pub(super) fn mobile_uncontrollable_msg(form: u8) -> &'static str {
    if form == rc_proto::proto::FORM_TABLET {
        tr("平板只能控制电脑，不能被控制", "Tablets can control PCs but can't be controlled")
    } else {
        tr("手机只能控制电脑，不能被控制", "Phones can control PCs but can't be controlled")
    }
}


impl App {
    pub(super) fn devices(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        ui.scope(|ui| {
            // The demo's own spacing throughout (margins, `.gap18`, gaps of the grid).
            ui.spacing_mut().item_spacing.y = 0.0;
            self.dev_head(ui, snap);
            if !snap.codes.is_empty() {
                ui.add_space(10.0);
                self.dev_codes(ui, snap);
            }
            ui.add_space(20.0);
            self.banners(ui, snap);
            #[cfg(windows)]
            let (progress_data, local_jobs, local_active) = {
                let local = crate::files::progress::local_sends().lock().unwrap();
                let combined = self.file_meter.read([
                    (snap.file_receive_progress.clone(), snap.file_meter_mark.clone()),
                    (local.snapshot(None), Some(local.mark(None))),
                ]);
                (combined, local.local_jobs(), local.active())
            };
            let active = snap.files_active;
            #[cfg(windows)]
            let active = active || local_active || progress_data.is_some();
            if active {
                let title = tr("正在传输文件", "File transfer in progress");
                #[cfg(windows)]
                let progress_title = progress_data.as_ref().map(|p| {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(300));
                    let bytes = |n: u64| {
                        if n < 1024 { format!("{n} B") }
                        else if n < 1024 * 1024 { format!("{:.1} KiB", n as f64 / 1024.0) }
                        else if n < 1024 * 1024 * 1024 { format!("{:.1} MiB", n as f64 / 1_048_576.0) }
                        else { format!("{:.1} GiB", n as f64 / 1_073_741_824.0) }
                    };
                    let amount = format!("{} / {}", bytes(p.done), bytes(p.total));
                    let title = if p.active > 1 { format!("{title} ×{}", p.active) } else { title.to_owned() };
                    if p.done >= p.total {
                        let stage = if p.senders == p.active { tr("等待对方确认", "Awaiting confirmation") }
                            else if p.senders == 0 { tr("正在保存", "Saving") } else { tr("正在确认", "Finalizing") };
                        format!("{title} · {stage} · {amount}")
                    } else {
                        let percent = u128::from(p.done) * 100 / u128::from(p.total);
                        let speed = p.bytes_per_second;
                        let rate = if speed == 0 { "0 KB/s".to_owned() }
                            else if speed < 100 { "<0.1 KB/s".to_owned() }
                            else if speed < 1_000_000 { format!("{:.1} KB/s", speed as f64 / 1000.0) }
                            else if speed < 1_000_000_000 { format!("{:.1} MB/s", speed as f64 / 1_000_000.0) }
                            else { format!("{:.1} GB/s", speed as f64 / 1_000_000_000.0) };
                        format!("{title} · {percent}% · {amount} · {rate}")
                    }
                });
                #[cfg(windows)]
                let title = progress_title.as_deref().unwrap_or(title);
                let progress = None;
                #[cfg(windows)]
                let progress = progress.or_else(|| progress_data.as_ref().map(|p| {
                    if p.total == 0 { 1.0 } else { (p.done as f64 / p.total as f64) as f32 }
                }));
                #[cfg(windows)]
                let transfer_tint = Tint::TransferCard;
                #[cfg(not(windows))]
                let transfer_tint = Tint::Red;
                banner_with_progress(ui, transfer_tint, Lead::Icon(ic::DESKTOP), title, progress, |ui| {
                    if Btn::new(tr("停止传输", "Stop transfers")).look(Look::Danger).show(ui).clicked() {
                        #[cfg(windows)]
                        for (peer, job) in &local_jobs { self.file_request(FileCommand::Cancel { peer: *peer, job: *job }); }
                        self.b.act("disconnect-files");
                    }
                });
                ui.add_space(20.0);
            }

            let sessions = self.b.sessions();
            let at_own_relay = snap.relays.iter().any(|r| matches!(r.state.as_str(), "home" | "on"));
            let active_group = self.active_group.clone();
            type Kind = (&'static str, &'static str, fn(&Dev) -> bool, bool);
            let kinds: [Kind; 3] = [
                (tr("我的设备", "My Devices"), tr("连入本机免确认", "Auto-accept connections"), |d| d.listed && d.auto, true),
                (tr("信任设备", "Trusted Devices"), tr("连入本机需确认", "Ask before connecting"), |d| d.listed && !d.auto, true),
                (tr("临时设备", "Temporary Devices"), tr("关窗口后移除", "Removed when window closes"), |d| !d.listed, false),
            ];
            let mut any = false;
            for (title, note, is, allow_in_group) in kinds {
                if active_group.is_some() && !allow_in_group {
                    continue;
                }
                let ds: Vec<&Dev> = snap
                    .devs
                    .iter()
                    .filter(|d| is(d) && active_group.as_deref().is_none_or(|g| d.group == g))
                    .collect();
                if ds.is_empty() {
                    continue;
                }
                if any {
                    ui.add_space(22.0);
                }
                any = true;
                section_head(ui, title, Some(note));
                self.dev_grid(ui, snap, &ds, &sessions, at_own_relay);
            }
            let empty = !any && !snap.me.is_empty();
            dev_enter(ui.ctx(), Id::new("dev-empty"), empty, 0.5);
            if empty {
                if active_group.is_some() {
                    self.dev_group_empty(ui);
                } else {
                    self.dev_empty(ui, snap.host_only, snap.lan);
                }
            }
        });
    }

    /// `.head.devhead`: the title, the field for the other side's code and the
    /// split 「复制本机连接码 | QR」 capsule in one line, 38 high.
    pub(super) fn dev_head(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        let c = pal();
        let ctx = ui.ctx().clone();
        let w = ui.available_width();
        let row = Rect::from_min_size(ui.cursor().min, vec2(w, 38.0));
        let head_label = self.active_group.as_deref().unwrap_or(tr("设备", "Devices"));
        let title = dev_text(ui, head_label, 22.0, true, c.text);
        let title_w = title.size().x;
        ui.painter().galley(pos2(row.left(), row.center().y - title.size().y / 2.0), title, c.text);

        let enabled = !snap.me.is_empty();
        let fade = if enabled { 1.0 } else { 0.42 };
        let done = self.copied.is_some_and(|t| t.elapsed() < Duration::from_secs(2));
        if done {
            ctx.request_repaint_after(Duration::from_millis(200));
        }

        let main_label = if done {
            tr("已复制，1 小时内有效", "Copied (valid 1 hr)")
        } else {
            tr("复制本机连接码", "Copy Connection Code")
        };
        let label_g = dev_text(ui, main_label, 13.0, false, c.text);
        let main_w = (15.0 + 14.0 + 7.0 + label_g.size().x + 14.0).ceil();
        const SEP_W: f32 = 1.0;
        const QR_W: f32 = 39.0;
        let split_w = main_w + SEP_W + QR_W;
        let split_rect = Rect::from_min_size(pos2(row.right() - split_w, row.top()), vec2(split_w, 38.0));
        let main_rect = Rect::from_min_size(split_rect.min, vec2(main_w, 38.0));
        let qr_rect = Rect::from_min_size(pos2(split_rect.right() - QR_W, split_rect.top()), vec2(QR_W, 38.0));

        if let Some(q) = &mut self.qr {
            q.split_rect = split_rect;
        }

        let sense = if enabled { Sense::click() } else { Sense::hover() };
        let main_id = Id::new("dev-copy");
        let qr_id = Id::new("dev-qr-toggle");
        let r_main = ui.interact(main_rect, main_id, sense);
        r_main.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, main_label));
        let r_qr = ui.interact(qr_rect, qr_id, sense);
        r_qr.widget_info(|| WidgetInfo::labeled(WidgetType::Button, enabled, tr("显示二维码", "Show QR code")));

        let main_ht = dev_tween(&ctx, main_id.with("hot"), (enabled && r_main.hovered()) as u8 as f32, 0.18, dev_ease);
        let qr_ht = dev_tween(&ctx, qr_id.with("hot"), (enabled && r_qr.hovered()) as u8 as f32, 0.18, dev_ease);
        let qr_down = enabled && r_qr.is_pointer_button_down_on();
        let qr_scale = dev_tween(&ctx, qr_id.with("press"), if qr_down { 0.90 } else { 1.0 }, if qr_down { 0.08 } else { 0.35 }, dev_spring);
        let qr_open = self.qr.is_some();

        let p = ui.painter().clone();
        let light = theme::light();
        // Unified `.code-split` pill container.
        let (pill_bg, pill_stroke, pill_rim, sh_dy, sh_blur, sh_spread, sh_col) = if light {
            (rgba(0xffffff, 0.86), rgba(0x0f172a, 0.09), rgba(0xffffff, 0.95), 2.0, 8.0, -2.0, rgba(0x181e30, 0.12))
        } else {
            (rgba(0xffffff, 0.075), rgba(0xffffff, 0.11), rgba(0xffffff, 0.14), 4.0, 14.0, -4.0, rgba(0x000000, 0.45))
        };
        dev_shadow(&p, split_rect, 19.0, sh_dy, sh_blur, sh_spread, sh_col.gamma_multiply(fade));
        p.rect_filled(split_rect, 19.0, pill_bg.gamma_multiply(fade));

        // Left half (`split-main`) hover / copied background.
        let left_cr = CornerRadius { nw: 19, sw: 19, ne: 0, se: 0 };
        if done {
            p.rect_filled(main_rect, left_cr, c.green_tint);
        } else if main_ht > 0.0 {
            p.rect_filled(main_rect, left_cr, c.fill_hover.gamma_multiply(main_ht * fade));
        }

        // Right half (`split-qr`) active / hover background.
        let right_cr = CornerRadius { nw: 0, sw: 0, ne: 19, se: 19 };
        if qr_open {
            let open_bg = if c.tinted {
                c.av_tint
            } else if light {
                rgba(0x007aff, 0.14)
            } else {
                rgba(0x0a84ff, 0.22)
            };
            p.rect_filled(qr_rect, right_cr, open_bg);
        } else if qr_ht > 0.0 {
            p.rect_filled(qr_rect, right_cr, c.fill_hover.gamma_multiply(qr_ht * fade));
        }

        // Outer pill stroke, top specular rim, and vertical divider.
        p.rect_stroke(split_rect, 19.0, Stroke::new(1.0, pill_stroke.gamma_multiply(fade)), StrokeKind::Inside);
        dev_edge_light(&p, split_rect, 19.0, pill_rim.gamma_multiply(fade), true, 1.0);
        let sep_x = main_rect.right() + 0.5;
        p.vline(sep_x, (split_rect.top() + 8.0)..=(split_rect.bottom() - 8.0), Stroke::new(1.0, c.sep.gamma_multiply(fade)));

        // Left half icon + label.
        let main_fg = if done { c.green } else { c.text.gamma_multiply(fade) };
        let main_g = dev_text(ui, main_label, 13.0, false, main_fg);
        let icon_center = pos2(main_rect.left() + 15.0 + 7.0, main_rect.center().y);
        let pop = if done { dev_spring(dev_enter(&ctx, main_id.with("pop"), true, 0.4)) } else { 1.0 };
        if !done {
            dev_enter(&ctx, main_id.with("pop"), false, 0.4);
        }
        let icon_ch = if done { ic::CHECK } else { ic::COPY };
        let mark = dev_mark(ui);
        dev_glyph(&p, icon_center, icon_ch, 14.0, main_fg.gamma_multiply(pop.clamp(0.0, 1.0)), (-30.0f32 * (1.0 - pop)).to_radians());
        dev_transform_since(ui, mark, dev_scale_about(icon_center, 0.3 + 0.7 * pop), false);
        p.galley(pos2(main_rect.left() + 15.0 + 14.0 + 7.0, main_rect.center().y - main_g.size().y / 2.0), main_g, main_fg);

        // Right half vector QR icon.
        let qr_fg = if qr_open {
            c.accent_text
        } else {
            c.text2.lerp_to_gamma(c.text, qr_ht).gamma_multiply(fade)
        };
        paint_qr_icon(&p, qr_rect.center(), 16.0 * qr_scale, qr_fg);

        let r_main = if enabled { r_main.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r_main };
        let r_qr = if enabled { r_qr.on_hover_cursor(egui::CursorIcon::PointingHand) } else { r_qr };

        if !done && r_main.clicked() {
            match self.b.request("code") {
                Ok(code) => {
                    ctx.copy_text(code.clone());
                    self.copied = Some(Instant::now());
                    if let Some(q) = &mut self.qr
                        && let Some(matrix) = qr::QrCode::encode(&code)
                    {
                        q.code = code;
                        q.matrix = matrix;
                        q.fresh_at = Instant::now();
                        q.copied_text_at = None;
                        q.copied_img_at = None;
                        q.seen_in_snap = false;
                    }
                }
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            }
        }
        if r_qr.clicked() {
            if self.qr.is_some() {
                self.qr = None;
            } else {
                let code_res = snap
                    .codes
                    .iter()
                    .rev()
                    .find(|c| !c.text.is_empty())
                    .map(|c| Ok(c.text.clone()))
                    .unwrap_or_else(|| self.b.request("code"));
                match code_res {
                    Ok(code) => match qr::QrCode::encode(&code) {
                        Some(matrix) => {
                            let now = Instant::now();
                            self.qr = Some(QrPop {
                                code,
                                matrix,
                                split_rect,
                                opened_at: now,
                                fresh_at: now,
                                copied_text_at: None,
                                copied_img_at: None,
                                seen_in_snap: false,
                                just_opened: true,
                            });
                        }
                        None => self.toast(Tone::Err, tr("连接码过长，无法生成二维码", "Connection code is too long for a QR code")),
                    },
                    Err(e) => self.toast(Tone::Err, format!("{e:#}")),
                }
            }
        }

        dev_hover_tip(
            &ctx,
            Id::new("dev-copy-tip"),
            &r_main,
            tr("一次性有效（1 小时），对方连入时会弹窗等你允许", "Single-use (valid 1 hr); prompts for approval when peer connects"),
        );
        if self.qr.is_none() {
            dev_hover_tip(
                &ctx,
                Id::new("dev-qr-tip"),
                &r_qr,
                tr("显示二维码，手机扫码或复制发给好友", "Show QR code to scan or share as image"),
            );
        }
        if !snap.host_only {
            let field = Rect::from_min_max(pos2(row.left() + title_w + 14.0, row.top()), pos2(split_rect.left() - 14.0, row.bottom()));
            self.connect_field(ui, field);
        }
        ui.advance_cursor_after_rect(row);
    }

    /// `.qr-pop`: frosted Liquid Glass popover showing this PC's scannable QR code,
    /// single-use refresh, copy same text code, and copy QR share card image.
    pub(super) fn qr_popover(&mut self, ctx: &egui::Context, snap: &Snap) {
        let Some(q) = &mut self.qr else { return };
        if self.page != Page::Devices {
            self.qr = None;
            return;
        }
        let present = snap.codes.iter().any(|c| c.text == q.code);
        if present {
            q.seen_in_snap = true;
        } else if q.seen_in_snap || q.fresh_at.elapsed() > Duration::from_secs(2) {
            self.qr = None;
            return;
        }

        let open_age = q.opened_at.elapsed().as_secs_f32();
        let fresh_age = q.fresh_at.elapsed().as_secs_f32();
        let txt_ok = q.copied_text_at.is_some_and(|t| t.elapsed() < Duration::from_millis(1700));
        let img_ok = q.copied_img_at.is_some_and(|t| t.elapsed() < Duration::from_millis(1700));
        if open_age < 0.34 || fresh_age < 0.36 {
            ctx.request_repaint();
        } else if txt_ok || img_ok {
            ctx.request_repaint_after(Duration::from_millis(150));
        }

        let pop_w = 288.0f32;
        let screen = ctx.content_rect();
        let split_rect = q.split_rect;
        let left = (split_rect.right() - pop_w).clamp(16.0, (screen.right() - pop_w - 12.0).max(16.0));
        let top = (split_rect.bottom() + 10.0).clamp(host::CAPTION_H + 8.0, (screen.bottom() - 376.0).max(host::CAPTION_H + 8.0));
        let c = pal();
        let light = theme::light();
        let self_name = if snap.name.is_empty() { tr("本机", "This PC") } else { snap.name.as_str() };
        let short_code = short_qr_code(&q.code);
        let full_code = q.code.clone();
        let matrix = q.matrix.clone();
        let just_opened = std::mem::replace(&mut q.just_opened, false);

        let e_in = dev_spring_soft((open_age / 0.32).min(1.0));
        let alpha = (open_age / 0.16).min(1.0);
        let fresh_k = dev_ease((fresh_age / 0.34).min(1.0));
        let qr_alpha = 0.30 + 0.70 * fresh_k;
        let qr_scale = 0.95 + 0.05 * fresh_k;

        let mut act_close = false;
        let mut act_refresh = false;
        let mut act_copy_text = false;
        let mut act_copy_img = false;

        let shown = egui::Area::new(Id::new("qr-pop"))
            .order(Order::Foreground)
            .fixed_pos(pos2(left, top))
            .constrain(false)
            .fade_in(false)
            .show(ctx, |ui| {
                ui.set_opacity(alpha);
                let bg_slot = ui.painter().add(egui::Shape::Noop);
                let inner_w = pop_w - 30.0;
                let frame = Frame::new().inner_margin(Margin { left: 15, right: 15, top: 14, bottom: 12 }).show(ui, |ui| {
                    ui.set_width(inner_w);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;

                    // 1. Header: title + subtitle on left, 26×26 circular close button on right.
                    let hd_rect = Rect::from_min_size(ui.cursor().min, vec2(inner_w, 36.0));
                    let close_rect = Rect::from_min_size(pos2(hd_rect.right() - 26.0, hd_rect.top()), Vec2::splat(26.0));
                    let r_close = ui.interact(close_rect, Id::new("qr-close"), Sense::click());
                    r_close.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, tr("关闭", "Close")));
                    let close_ht = dev_tween(ctx, Id::new("qr-close-ht"), r_close.hovered() as u8 as f32, 0.15, dev_ease);
                    let p = ui.painter().clone();
                    p.circle_filled(close_rect.center(), 13.0, c.fill.lerp_to_gamma(c.fill_hover, close_ht));
                    paint_close_x(&p, close_rect.center(), 11.0, c.text2.lerp_to_gamma(c.text, close_ht));
                    if r_close.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        act_close = true;
                    }

                    let title_g = dev_text(ui, tr("扫码连接这台电脑", "Scan to Connect"), 14.5, true, c.text);
                    p.galley(hd_rect.min, title_g, c.text);
                    let sub_y = hd_rect.top() + 22.0;
                    p.circle_filled(pos2(hd_rect.left() + 3.0, sub_y + 6.5), 3.0, c.green);
                    let sub_txt = format!("{self_name} · {}", tr("一次性 · 1 小时有效", "Single-use · 1 hr"));
                    let mut sub_job = LayoutJob::default();
                    sub_job.append(&sub_txt, 0.0, TextFormat { font_id: font(11.5), color: c.text2, ..Default::default() });
                    sub_job.wrap.max_width = (close_rect.left() - hd_rect.left() - 18.0).max(40.0);
                    sub_job.wrap.max_rows = 1;
                    let sub_g = p.layout_job(sub_job);
                    p.galley(pos2(hd_rect.left() + 11.0, sub_y), sub_g, c.text2);
                    ui.advance_cursor_after_rect(hd_rect);

                    ui.add_space(12.0);

                    // 2. Centered 186×186 white rounded QR stage.
                    let stage_row = Rect::from_min_size(ui.cursor().min, vec2(inner_w, 186.0));
                    let stage = Rect::from_center_size(stage_row.center(), Vec2::splat(186.0));
                    let p = ui.painter().clone();
                    dev_shadow(&p, stage, 17.0, 8.0, 22.0, -10.0, rgba(0x0f172a, 0.22));
                    p.rect_filled(stage, 17.0, Color32::WHITE);
                    p.rect_stroke(stage, 17.0, Stroke::new(1.0, rgba(0x0f172a, 0.06)), StrokeKind::Inside);
                    let qr_inner = stage.shrink(9.0);
                    let qr_mark = dev_mark(ui);
                    paint_qr_matrix(&p, qr_inner, &matrix, qr_alpha);
                    if qr_scale < 0.999 {
                        dev_transform_since(ui, qr_mark, dev_scale_about(qr_inner.center(), qr_scale), false);
                    }
                    ui.advance_cursor_after_rect(stage_row);

                    ui.add_space(10.0);

                    // 3. Monospace code pill + 「换一码」 button.
                    let pill_rect = Rect::from_min_size(ui.cursor().min, vec2(inner_w, 34.0));
                    let p = ui.painter().clone();
                    p.rect_filled(pill_rect, 10.0, c.field);
                    p.rect_stroke(pill_rect, 10.0, Stroke::new(1.0, c.sep), StrokeKind::Inside);

                    let ref_label = tr("换一码", "Refresh");
                    let ref_g = dev_text(ui, ref_label, 11.0, false, c.text2);
                    let ref_w = (8.0 + 12.0 + 4.0 + ref_g.size().x + 8.0).ceil();
                    let ref_rect = Rect::from_min_size(pos2(pill_rect.right() - 6.0 - ref_w, pill_rect.center().y - 12.0), vec2(ref_w, 24.0));
                    let r_ref = ui.interact(ref_rect, Id::new("qr-refresh"), Sense::click());
                    r_ref.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, ref_label));
                    let ref_ht = dev_tween(ctx, Id::new("qr-ref-ht"), r_ref.hovered() as u8 as f32, 0.15, dev_ease);
                    p.rect_filled(ref_rect, 7.0, c.fill.lerp_to_gamma(c.fill_hover, ref_ht));
                    let ref_fg = c.text2.lerp_to_gamma(c.text, ref_ht);
                    dev_glyph(&p, pos2(ref_rect.left() + 8.0 + 6.0, ref_rect.center().y), ic::REFRESH, 11.5, ref_fg, 0.0);
                    let ref_g = dev_text(ui, ref_label, 11.0, false, ref_fg);
                    p.galley(pos2(ref_rect.left() + 8.0 + 12.0 + 4.0, ref_rect.center().y - ref_g.size().y / 2.0), ref_g, ref_fg);
                    if r_ref.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        act_refresh = true;
                    }

                    let code_rect = Rect::from_min_max(pos2(pill_rect.left() + 10.0, pill_rect.top()), pos2(ref_rect.left() - 6.0, pill_rect.bottom()));
                    let mut code_job = LayoutJob::default();
                    code_job.append(
                        &short_code,
                        0.0,
                        TextFormat { font_id: FontId::monospace(11.5), color: c.text2, ..Default::default() },
                    );
                    code_job.wrap.max_width = code_rect.width().max(20.0);
                    code_job.wrap.max_rows = 1;
                    let code_g = p.layout_job(code_job);
                    p.galley(pos2(code_rect.left(), code_rect.center().y - code_g.size().y / 2.0), code_g, c.text2);
                    ui.interact(code_rect, Id::new("qr-code-text"), Sense::hover()).on_hover_text(&full_code);
                    ui.advance_cursor_after_rect(pill_rect);

                    ui.add_space(10.0);

                    // 4. Action buttons: 「复制文字码」 (secondary) & 「复制二维码图」 (primary).
                    let acts_rect = Rect::from_min_size(ui.cursor().min, vec2(inner_w, 34.0));
                    let bw = ((inner_w - 8.0) * 0.5).floor();
                    let b_txt_rect = Rect::from_min_size(acts_rect.min, vec2(bw, 34.0));
                    let b_img_rect = Rect::from_min_size(pos2(acts_rect.right() - bw, acts_rect.top()), vec2(bw, 34.0));

                    let r_txt = ui.interact(b_txt_rect, Id::new("qr-copy-txt"), Sense::click());
                    let r_img = ui.interact(b_img_rect, Id::new("qr-copy-img"), Sense::click());
                    let txt_ht = dev_tween(ctx, Id::new("qr-txt-ht"), r_txt.hovered() as u8 as f32, 0.15, dev_ease);
                    let img_ht = dev_tween(ctx, Id::new("qr-img-ht"), r_img.hovered() as u8 as f32, 0.15, dev_ease);

                    let p = ui.painter().clone();
                    // Secondary button: 复制文字码
                    p.rect_filled(b_txt_rect, 11.0, c.fill.lerp_to_gamma(c.fill_hover, txt_ht));
                    p.rect_stroke(b_txt_rect, 11.0, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
                    let txt_lbl = if txt_ok { tr("已复制", "Copied") } else { tr("复制文字码", "Copy Text") };
                    let txt_fg = if txt_ok { c.green } else { c.text };
                    let txt_g = dev_text(ui, txt_lbl, 12.5, true, txt_fg);
                    let txt_x = b_txt_rect.center().x - (14.0 + 6.0 + txt_g.size().x) * 0.5;
                    dev_glyph(&p, pos2(txt_x + 7.0, b_txt_rect.center().y), if txt_ok { ic::CHECK } else { ic::COPY }, 13.0, txt_fg, 0.0);
                    p.galley(pos2(txt_x + 20.0, b_txt_rect.center().y - txt_g.size().y * 0.5), txt_g, txt_fg);
                    if r_txt.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        act_copy_text = true;
                    }

                    // Primary monochrome button: 复制二维码图
                    let (pri_bg, pri_fg) = if light {
                        (dev_bright(hex(0x1f1f1f), 1.0 + 0.12 * img_ht), Color32::WHITE)
                    } else {
                        (dev_bright(hex(0xf2f2f4), 1.0 - 0.07 * img_ht), hex(0x16171b))
                    };
                    p.rect_filled(b_img_rect, 11.0, pri_bg);
                    let img_lbl = if img_ok { tr("已复制图", "Copied") } else { tr("复制二维码图", "Copy Image") };
                    let img_fg = if img_ok { c.green } else { pri_fg };
                    let img_g = dev_text(ui, img_lbl, 12.5, true, img_fg);
                    let img_x = b_img_rect.center().x - (14.0 + 6.0 + img_g.size().x) * 0.5;
                    if img_ok {
                        dev_glyph(&p, pos2(img_x + 7.0, b_img_rect.center().y), ic::CHECK, 13.0, img_fg, 0.0);
                    } else {
                        paint_img_icon(&p, pos2(img_x + 7.0, b_img_rect.center().y), 14.0, img_fg);
                    }
                    p.galley(pos2(img_x + 20.0, b_img_rect.center().y - img_g.size().y * 0.5), img_g, img_fg);
                    if r_img.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                        act_copy_img = true;
                    }
                    ui.advance_cursor_after_rect(acts_rect);

                    ui.add_space(9.0);

                    // 5. Footer hint.
                    let foot_txt = tr("对方连入时仍需你确认 · 可在下方随时撤销", "Still asks for approval · Revoke anytime below");
                    let foot_g = dev_text(ui, foot_txt, 11.0, false, c.text3);
                    let foot_rect = Rect::from_min_size(ui.cursor().min, vec2(inner_w, foot_g.size().y));
                    ui.painter().galley(pos2(foot_rect.center().x - foot_g.size().x * 0.5, foot_rect.top()), foot_g, c.text3);
                    ui.advance_cursor_after_rect(foot_rect);
                });

                // Paint `.qr-pop` Liquid Glass backdrop + dual shadows + specular top rim.
                let rect = frame.response.rect;
                let (far_sh, near_sh, bg_top, bg_bot, border_col, rim_col) = if light {
                    (
                        w_shadow(rect, 22.0, WShadow::outer(0.0, 20.0, 52.0, -12.0, rgba(0x121c34, 0.24))),
                        w_shadow(rect, 22.0, WShadow::outer(0.0, 4.0, 14.0, -4.0, rgba(0x121c34, 0.10))),
                        rgba(0xffffff, 0.97),
                        rgba(0xf5f7fc, 0.96),
                        rgba(0x0f172a, 0.09),
                        rgba(0xffffff, 0.98),
                    )
                } else {
                    (
                        w_shadow(rect, 22.0, WShadow::outer(0.0, 22.0, 58.0, -12.0, rgba(0x000000, 0.68))),
                        w_shadow(rect, 22.0, WShadow::outer(0.0, 4.0, 16.0, -4.0, rgba(0x000000, 0.36))),
                        rgba(0x232631, 0.97),
                        rgba(0x171922, 0.96),
                        rgba(0xffffff, 0.13),
                        rgba(0xffffff, 0.20),
                    )
                };
                // Subtle gradient glass body via 2-step layered fill + top rim.
                let mut shapes = vec![far_sh, near_sh];
                shapes.push(egui::Shape::Rect(egui::epaint::RectShape::new(
                    rect,
                    22.0,
                    bg_bot,
                    Stroke::NONE,
                    StrokeKind::Inside,
                )));
                shapes.push(egui::Shape::Rect(egui::epaint::RectShape::new(
                    rect,
                    22.0,
                    bg_top.gamma_multiply(0.55),
                    Stroke::new(1.0, border_col),
                    StrokeKind::Inside,
                )));
                shapes.push(chrome_top_light(rect, 22.0, rim_col));
                ui.painter().set(bg_slot, egui::Shape::Vec(shapes));
                rect
            });

        let pop_rect = shown.inner;
        let s = 0.92 + 0.08 * e_in;
        let anchor_origin = pos2(pop_rect.right(), pop_rect.top());
        let xform = if open_age >= 0.34 {
            egui::emath::TSTransform::IDENTITY
        } else {
            egui::emath::TSTransform::from_translation(vec2(0.0, -6.0 * (1.0 - e_in))) * dev_scale_about(anchor_origin, s)
        };
        ctx.set_transform_layer(shown.response.layer_id, xform);

        // Outside-click dismiss (ignore the split capsule so toggling or re-copying works smoothly).
        if !just_opened && ctx.input(|i| i.pointer.primary_clicked()) {
            if let Some(pos) = ctx.input(|i| i.pointer.interact_pos())
                && !pop_rect.contains(pos)
                && !split_rect.expand(2.0).contains(pos)
            {
                act_close = true;
            }
        }

        if act_close {
            self.qr = None;
            return;
        }
        if act_refresh {
            match self.b.request("code") {
                Ok(code) => match qr::QrCode::encode(&code) {
                    Some(matrix) => {
                        if let Some(q) = &mut self.qr {
                            q.code = code;
                            q.matrix = matrix;
                            q.fresh_at = Instant::now();
                            q.copied_text_at = None;
                            q.copied_img_at = None;
                            q.seen_in_snap = false;
                        }
                        self.toast(Tone::Info, tr("已刷新为新的一次性二维码", "Generated a fresh single-use QR code"));
                    }
                    None => self.toast(Tone::Err, tr("连接码过长，无法生成二维码", "Connection code is too long for a QR code")),
                },
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            }
        } else if act_copy_text {
            ctx.copy_text(full_code);
            if let Some(q) = &mut self.qr {
                q.copied_text_at = Some(Instant::now());
            }
            self.toast(Tone::Ok, tr("已复制同一枚文字连接码（未重复生成）", "Copied the exact same text code"));
        } else if act_copy_img {
            let caption = format!("{} · {}", crate::release::display_name(), tr("扫码连接", "Scan to Connect"));
            let img = matrix.to_share_image(&caption);
            match crate::clipboard::copy_image(self.hwnd, &img) {
                Ok(()) => {
                    if let Some(q) = &mut self.qr {
                        q.copied_img_at = Some(Instant::now());
                    }
                    self.toast(
                        Tone::Ok,
                        tr("已复制二维码图片，可直接 Ctrl+V 发到微信 / QQ", "QR image copied — paste directly into chat"),
                    );
                }
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            }
        }
    }

    /// `.codes`: the codes copied and not used yet, each with 撤销.
    pub(super) fn dev_codes(&mut self, ui: &mut egui::Ui, snap: &Snap) {
        let c = pal();
        let w = ui.available_width();
        let top = ui.cursor().min;
        let right = top.x + w;
        let (mut x, mut y) = (top.x, top.y);
        let label = dev_text(
            ui,
            tr("未使用的连接码（对端连入时需确认）", "Unused connection codes (you'll be asked before connecting)"),
            12.0,
            false,
            c.text2,
        );
        let lw = label.size().x;
        ui.painter().galley(pos2(x, y + 14.0 - label.size().y / 2.0), label, c.text2);
        x += lw + 6.0;
        for code in &snap.codes {
            let age = ago(code.age_s);
            let text = if is_en() { format!("Copied {age}") } else { format!("{age}复制") };
            let acc = if is_en() { format!("Revoke connection code copied {age}") } else { format!("撤销 {age}复制的连接码") };
            let g = dev_text(ui, &text, 12.0, false, c.text);
            let btn = DevBtn::new(tr("撤销", "Revoke"), DevLook::Ghost, 22.0, 12.0, 9.0).name(acc);
            let cw = 12.0 + g.size().x + 4.0 + btn.width(ui) + 3.0;
            if x + cw > right && x > top.x {
                x = top.x;
                y += 28.0 + 6.0;
            }
            let chip = Rect::from_min_size(pos2(x, y), vec2(cw, 28.0));
            let p = ui.painter();
            p.rect_filled(chip, 14.0, c.card);
            p.rect_stroke(chip, 14.0, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
            p.galley(pos2(chip.left() + 12.0, chip.center().y - g.size().y / 2.0), g, c.text);
            if btn.show_at(ui, Id::new(("dev-revoke", &code.token)), chip.right() - 3.0, chip.center().y).clicked() {
                if self.qr.as_ref().is_some_and(|q| !code.text.is_empty() && q.code == code.text) {
                    self.qr = None;
                }
                self.b.act(&format!("revoke\t{}", code.token));
                self.toast(Tone::Info, tr("已撤销，该连接码已失效", "Revoked — this connection code can no longer be used"));
            }
            x += cw + 6.0;
        }
        ui.advance_cursor_after_rect(Rect::from_min_max(top, pos2(right, y + 28.0)));
    }

    /// A section's cards (`.group.devs`): as many columns of at least 268 as
    /// fit, 8 apart; why a device cannot connect opens across the whole
    /// width under its row.
    pub(super) fn dev_grid(
        &mut self,
        ui: &mut egui::Ui,
        snap: &Snap,
        ds: &[&Dev],
        sessions: &std::collections::BTreeMap<EndpointId, (String, SessionInfo)>,
        at_own_relay: bool,
    ) {
        let w = ui.available_width();
        let cols = (((w + DEV_GAP) / (DEV_CARD_MIN + DEV_GAP)).floor() as usize).max(1);
        let cw = (w - DEV_GAP * (cols - 1) as f32) / cols as f32;
        let top = ui.cursor().min;
        let (mut y, mut col) = (top.y, 0usize);
        for d in ds {
            let rect = Rect::from_min_size(pos2(top.x + col as f32 * (cw + DEV_GAP), y), vec2(cw, ROW_HEIGHT));
            self.row(ui, snap, d, sessions.get(&d.id).map(|(_, info)| *info), rect);
            col += 1;
            if col == cols {
                col = 0;
                y += ROW_HEIGHT + DEV_GAP;
            }
            let why_id = Id::new(("dev-why", d.id));
            if d.status == Status::Unreachable && self.why == Some(d.id) {
                if col != 0 {
                    col = 0;
                    y += ROW_HEIGHT + DEV_GAP;
                }
                // `margin-top: -2px`: 6 under the row above.
                let h = self.dev_why(ui, d, pos2(top.x, y - 2.0), w, at_own_relay);
                y += h - 2.0 + DEV_GAP;
            } else {
                dev_enter(ui.ctx(), why_id, false, 0.35);
            }
        }
        let bottom = if col == 0 { y - DEV_GAP } else { y + ROW_HEIGHT };
        ui.advance_cursor_after_rect(Rect::from_min_max(top, pos2(top.x + w, bottom.max(top.y))));
    }

    /// `.why`: why a device cannot connect, and what to do about it.
    pub(super) fn dev_why(&mut self, ui: &mut egui::Ui, d: &Dev, top: Pos2, w: f32, at_own_relay: bool) -> f32 {
        let ctx = ui.ctx().clone();
        let id = Id::new(("dev-why", d.id));
        // `slide-down .35s --ease-out`.
        let e = dev_ease_out(dev_enter(&ctx, id, true, 0.35));
        let c = pal();
        let why = if at_own_relay {
            tr(
                "暂未建立直连，也未通过自建中转连上对方。可检测网络、重试，或在设置中检查自建中转状态。",
                "Could not connect directly or via your private relay. Run Network Check, retry, or check your private relay in Settings.",
            )
        } else {
            tr(
                "无法直连对方，且公共节点不提供桌面音视频中转。可先检测网络或换网重试，或在设置中配置自建中转。",
                "Cannot connect directly, and public nodes don't relay desktop video or audio. Run Network Check, retry on another network, or add a private relay in Settings.",
            )
        };
        let g = ui.painter().layout(why.to_string(), font(13.0), c.text2, w - 32.0);
        let gh = g.size().y;
        let h = 12.0 + gh + 10.0 + 32.0 + 14.0;
        let rect = Rect::from_min_size(top, vec2(w, h));
        let mut child = ui.new_child(UiBuilder::new().max_rect(rect));
        child.multiply_opacity(e);
        let mark = dev_mark(&child);
        let p = child.painter().clone();
        let (dy, blur, spread, sh) = dev_sh_sm();
        dev_shadow(&p, rect, DEV_RADIUS, dy, blur, spread, sh);
        p.rect_filled(rect, DEV_RADIUS, c.card);
        p.rect_stroke(rect, DEV_RADIUS, Stroke::new(1.0, c.amber_tint), StrokeKind::Inside);
        p.galley(pos2(rect.left() + 16.0, rect.top() + 12.0), g, c.text2);
        let by = rect.top() + 12.0 + gh + 10.0 + 16.0;
        let mut bx = rect.left() + 16.0;
        let mut next = |child: &mut egui::Ui, b: DevBtn, key: &str| {
            let bw = b.width(child);
            let r = b.show_at(child, id.with(key), bx + bw, by);
            bx += bw + 8.0;
            r.clicked()
        };
        let retry = next(&mut child, DevBtn::new(tr("重试", "Retry"), DevLook::Normal, 32.0, 13.0, 14.0), "retry");
        let check = next(
            &mut child,
            DevBtn::new(tr("检测网络", "Check Network"), DevLook::Primary, 32.0, 13.0, 14.0).icon(ic::BOLT),
            "check",
        );
        let to_settings = next(&mut child, DevBtn::new(tr("去设置", "Go to Settings"), DevLook::Normal, 32.0, 13.0, 14.0), "settings");
        dev_transform_since(&child, mark, egui::emath::TSTransform::from_translation(vec2(0.0, -8.0 * (1.0 - e))), false);
        if retry {
            self.b.act(&format!("retry\t{}", d.id));
        }
        if check {
            self.why = None;
            let snap = self.b.snap();
            self.jump_settings(SettingsTarget::NetCheck);
            self.start_net_check(&ctx, &snap, None, None);
        } else if to_settings {
            self.why = None;
            self.jump_settings(SettingsTarget::Relays);
        }
        h
    }

    /// `.empty`: no devices yet, rising into place (`rise .5s --ease-out`).
    pub(super) fn dev_empty(&self, ui: &mut egui::Ui, host_only: bool, lan: bool) {
        let e = dev_ease_out(dev_enter(ui.ctx(), Id::new("dev-empty"), true, 0.5));
        let c = pal();
        let w = ui.available_width();
        let top = ui.cursor().min;
        let hint = match (host_only, lan) {
            (true, true) => tr(
                "同一局域网会自动出现；跨网请复制连接码发给对方",
                "Devices on the same LAN appear automatically; across networks, copy your code and send it",
            ),
            (true, false) => tr(
                "局域网发现已关闭；请复制连接码发给对方",
                "LAN discovery is off; copy your connection code and send it",
            ),
            (false, true) => tr(
                "同一局域网会自动出现；跨网请复制连接码发给对方，或贴到上方",
                "LAN devices appear automatically; across networks, copy your connection code or paste one above.",
            ),
            (false, false) => tr(
                "局域网发现已关闭；请复制连接码发给对方，或贴到上方",
                "LAN discovery is off; copy your connection code or paste one above.",
            ),
        };
        let title = dev_text(ui, tr("还没有设备", "No devices yet"), 16.0, true, c.text);
        let desc = ui.painter().layout(hint.to_string(), font(12.5), c.text2, w - 40.0);
        let (th, dh) = (title.size().y, desc.size().y);
        let h = 70.0 + 66.0 + 14.0 + th + 4.0 + dh + 70.0;
        let area = Rect::from_min_size(top, vec2(w, h));
        let mut child = ui.new_child(UiBuilder::new().max_rect(area));
        child.multiply_opacity(e);
        let mark = dev_mark(&child);
        let p = child.painter().clone();
        let cx = area.center().x;
        let icon = Rect::from_center_size(pos2(cx, top.y + 70.0 + 33.0), Vec2::splat(66.0));
        p.rect_filled(icon, 22.0, c.fill);
        dev_glyph(&p, icon.center(), ic::DEVICES, 30.0, c.text2, 0.0);
        let y = icon.bottom() + 14.0;
        p.galley(pos2(cx - title.size().x / 2.0, y), title, c.text);
        p.galley(pos2(cx - desc.size().x / 2.0, y + th + 4.0), desc, c.text2);
        dev_transform_since(&child, mark, egui::emath::TSTransform::from_translation(vec2(0.0, 12.0 * (1.0 - e))), false);
        ui.advance_cursor_after_rect(area);
    }

    pub(super) fn dev_group_empty(&self, ui: &mut egui::Ui) {
        let e = dev_ease_out(dev_enter(ui.ctx(), Id::new("dev-empty"), true, 0.5));
        let c = pal();
        let w = ui.available_width();
        let top = ui.cursor().min;
        let title = dev_text(ui, tr("此分组暂无设备", "No devices in this group"), 16.0, true, c.text);
        let hint = tr(
            "可从「设备」列表拖拽任意已保存设备到左侧分组，或通过设备菜单移入。",
            "Drag any saved device from Devices onto this group, or use the device menu.",
        );
        let desc = ui.painter().layout(hint.to_string(), font(12.5), c.text2, w - 40.0);
        let (th, dh) = (title.size().y, desc.size().y);
        let h = 70.0 + 66.0 + 14.0 + th + 4.0 + dh + 70.0;
        let area = Rect::from_min_size(top, vec2(w, h));
        let mut child = ui.new_child(UiBuilder::new().max_rect(area));
        child.multiply_opacity(e);
        let mark = dev_mark(&child);
        let p = child.painter().clone();
        let cx = area.center().x;
        let icon = Rect::from_center_size(pos2(cx, top.y + 70.0 + 33.0), Vec2::splat(66.0));
        p.rect_filled(icon, 22.0, c.fill);
        dev_glyph(&p, icon.center(), ic::FOLDER, 28.0, c.text2, 0.0);
        let y = icon.bottom() + 14.0;
        p.galley(pos2(cx - title.size().x / 2.0, y), title, c.text);
        p.galley(pos2(cx - desc.size().x / 2.0, y + th + 4.0), desc, c.text2);
        dev_transform_since(&child, mark, egui::emath::TSTransform::from_translation(vec2(0.0, 12.0 * (1.0 - e))), false);
        ui.advance_cursor_after_rect(area);
    }

    /// Where the other side's connection code goes (`.connect`, a 38 high
    /// pill): a code goes in as soon as it is pasted (or typed whole).
    pub(super) fn connect_field(&mut self, ui: &mut egui::Ui, rect: Rect) {
        let id = Id::new("connect");
        let ctx = ui.ctx().clone();
        let c = pal();
        let focused = ui.memory(|m| m.has_focus(id));
        let hovered = ui.rect_contains_pointer(rect);
        let bg_t = dev_tween(&ctx, id.with("bg"), (focused || hovered) as u8 as f32, 0.3, dev_ease);
        // Its shadows change from two inset ones to a ring and a glow: CSS
        // cannot blend those lists, so they swap halfway through the 0.3 s.
        let ring = dev_tween(&ctx, id.with("ring"), focused as u8 as f32, 0.3, dev_ease) >= 0.5;
        let r = rect.height() / 2.0;
        let p = ui.painter().clone();
        let back = ui.interact(rect, id.with("back"), Sense::click());
        if ring {
            dev_shadow(&p, rect, r, 12.0, 30.0, -10.0, dev_glow());
            p.rect_stroke(rect.expand(2.5), r + 2.5, Stroke::new(5.0, dev_tint(false)), StrokeKind::Middle);
        }
        p.rect_filled(rect, r, c.field.lerp_to_gamma(c.field_focus, bg_t));
        if ring {
            p.rect_stroke(rect, r, Stroke::new(1.5, dev_blue()), StrokeKind::Inside);
        } else {
            dev_inset_shadow(&p, rect, r, 2.0, 4.0, rgba(0x000000, 0.08));
            p.rect_stroke(rect, r, Stroke::new(1.0, c.stroke), StrokeKind::Inside);
        }
        // The link icon turns and grows a little with the focus (`--spring`).
        let turn = dev_tween(&ctx, id.with("turn"), focused as u8 as f32, 0.45, dev_spring);
        let tint = dev_tween(&ctx, id.with("tint"), focused as u8 as f32, 0.2, dev_css_ease);
        let at = pos2(rect.left() + 14.0 + 8.0, rect.center().y);
        let mark = dev_mark(ui);
        dev_glyph(&p, at, ic::LINK, 16.0, c.text3.lerp_to_gamma(dev_blue_text(), tint), (-20.0 * turn).to_radians());
        dev_transform_since(ui, mark, dev_scale_about(at, 1.0 + 0.1 * turn), false);

        let empty = self.paste.trim().is_empty();
        let add = DevBtn::new(tr("添加", "Add"), DevLook::Soft, 32.0, 12.5, 14.0);
        let add_w = if empty { 0.0 } else { add.width(ui) + 8.0 };
        let input = Rect::from_min_max(pos2(at.x + 8.0 + 8.0, rect.top()), pos2(rect.right() - 3.0 - add_w, rect.bottom()));
        let mut submit = None;
        let ph = dev_tween(&ctx, id.with("ph"), if focused { 0.45 } else { 1.0 }, 0.2, dev_css_ease);
        let mut child = ui.new_child(UiBuilder::new().max_rect(input).layout(Layout::left_to_right(Align::Center)));
        let e = child.add(
            TextEdit::singleline(&mut self.paste)
                .id(id)
                .frame(Frame::NONE)
                .font(font(13.5))
                .text_color(c.text)
                .margin(Margin::ZERO)
                .desired_width(input.width())
                .hint_text(
                    RichText::new(tr("粘贴对方连接码，加入设备列表", "Paste peer connection code to add device"))
                        .color(c.text3.gamma_multiply(ph)),
                ),
        );
        if e.changed() && ConnCode::find(&self.paste).is_some() {
            submit = Some(self.paste.clone());
        }
        if e.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) && !self.paste.trim().is_empty() {
            submit = Some(self.paste.clone());
        }
        // 添加 pops in once there is something to add (`btn-swap .4s --spring`).
        let pop = dev_enter(&ctx, id.with("add"), !empty, 0.4);
        if !empty {
            let k = dev_spring(pop);
            let mut slot = ui.new_child(UiBuilder::new().max_rect(rect));
            slot.multiply_opacity(k.clamp(0.0, 1.0));
            let mark = dev_mark(&slot);
            let r = add.show_at(&mut slot, id.with("add-btn"), rect.right() - 3.0, rect.center().y);
            dev_transform_since(&slot, mark, dev_scale_about(r.rect.center(), 0.7 + 0.3 * k), false);
            if r.clicked() {
                submit = Some(self.paste.clone());
            }
        }
        if back.clicked() && submit.is_none() {
            ui.memory_mut(|m| m.request_focus(id));
        }
        if back.hovered() {
            ctx.set_cursor_icon(egui::CursorIcon::Text);
        }
        if let Some(t) = submit {
            self.submit_code(&t);
        }
    }

    /// One device's card (`.group.devs > .row`): its picture with a dot for
    /// its status, its name and what is going on, and on the right what can
    /// be done: buttons when there is something to answer, else 「控制」 and
    /// 「…」 showing while the pointer is on it. A click does what the card
    /// is for (control, or why it cannot connect); a right click opens the
    /// same menu as 「…」.
    pub(super) fn row(&mut self, ui: &mut egui::Ui, snap: &Snap, d: &Dev, session: Option<SessionInfo>, rect: Rect) {
        #[derive(Clone, Copy, PartialEq, Eq)]
        enum Tap {
            Control,
            Why,
            Phone,
            Offline,
            Nothing,
        }
        #[derive(Clone, Copy)]
        enum Act {
            Agree,
            Decline,
            Cancel,
            CancelRemember,
            Remember,
        }
        let ctx = ui.ctx().clone();
        let id = Id::new(("dev-card", d.id));
        let state = session.map(|s| s.state);
        if state == Some(SessionState::Waiting) {
            ctx.request_repaint_after(Duration::from_millis(500));
        }
        let online = matches!(d.status, Status::Online { .. });
        let unreachable = d.status == Status::Unreachable;
        let asked = d.ask == Ask::In;
        let renaming = self.renaming.as_ref().is_some_and(|(rid, _)| *rid == d.id);
        // A session that was up and connects again is reconnecting (`view.rs`
        // says `connecting` again after a drop or a route switch): the card
        // stays green.
        let up = matches!(state, Some(SessionState::Connected | SessionState::Paused));
        let was_up: bool = ctx.data(|m| m.get_temp(id.with("up"))).unwrap_or(false);
        let reconnecting = was_up && state == Some(SessionState::Connecting);
        let ctl = up || reconnecting;
        ctx.data_mut(|m| m.insert_temp(id.with("up"), ctl));
        let tap = if renaming || session.is_some() || asked || d.ask == Ask::Out {
            Tap::Nothing
        } else if unreachable {
            Tap::Why
        } else if d.phone {
            Tap::Phone
        } else if d.status == Status::Offline {
            Tap::Offline
        } else if online && !self.host_only {
            Tap::Control
        } else {
            Tap::Nothing
        };

        let can_drag = d.listed && !renaming;
        let card = ui.interact(rect, id, if can_drag { Sense::click_and_drag() } else { Sense::click() });
        card.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &d.name));
        if can_drag && card.dragged() {
            let moved = ctx
                .input(|i| {
                    let origin = i.pointer.press_origin()?;
                    let latest = i.pointer.latest_pos()?;
                    Some(origin.distance(latest) > 6.0)
                })
                .unwrap_or(false);
            if moved && self.dragging_dev.is_none() {
                self.dragging_dev = Some((d.id, d.name.clone()));
            }
        }
        if self.scroll_to_dev == Some(d.id) {
            self.scroll_to_dev = None;
            ui.scroll_to_rect(rect, Some(Align::Center));
        }
        let more_id = id.with("more");
        let menu_open = egui::Popup::is_id_open(&ctx, more_id.with("popup")) || egui::Popup::is_id_open(&ctx, id.with("popup"));
        // `:hover` (also over the card's buttons); `:focus-within` keeps 「…」.
        let hot = ui.rect_contains_pointer(rect);
        let own = d.listed && d.auto;
        if !renaming && self.b.file_transfer().is_some() {
            let sources = card_files::take_drop(ui, rect);
            if !sources.is_empty() {
                if let Some(error) = card_files::drop_error(&sources, online, d.phone, own) {
                    self.toast(Tone::Warn, error);
                } else {
                    self.file_request(FileCommand::Send { peer: d.id, sources });
                }
            }
        }
        let shown = hot || menu_open || renaming;
        let pointer = if hot { ctx.pointer_latest_pos() } else { None };
        let c = pal();
        let flash = self.dev_highlight(&ctx, d.id);
        let lit = |col: Color32| dev_bright(col, 1.0 + 0.3 * flash);
        let bg_t = dev_tween(&ctx, id.with("bg"), hot as u8 as f32, 0.2, dev_ease);
        let av_s = dev_tween(&ctx, id.with("av"), if hot { 1.06 } else { 1.0 }, 0.5, dev_spring);
        let down = tap == Tap::Control && card.is_pointer_button_down_on();
        let press = dev_tween(&ctx, id.with("press"), if down { 0.975 } else { 1.0 }, if down { 0.08 } else { 0.5 }, dev_spring);

        let start = dev_mark(ui);
        let p = ui.painter().clone();
        let (dy, blur, spread, sh) = dev_sh_sm();
        dev_shadow(&p, rect, DEV_RADIUS, dy, blur, spread, sh);
        // Smooth left ↔ right warm wave for an asking card (~2.4 s full sway).
        let ask_sway = if asked {
            let phase = (ctx.input(|i| i.time) / 2.4).fract() as f32;
            ctx.request_repaint_after(Duration::from_millis(16));
            0.5 - 0.5 * (phase * std::f32::consts::TAU).cos()
        } else {
            0.0
        };
        let ask_wave_x = rect.left() + rect.width() * (0.12 + 0.76 * ask_sway);
        if asked {
            let glow_k = 0.72 + 0.28 * (1.0 - (2.0 * ask_sway - 1.0).abs());
            dev_shadow(&p, rect, DEV_RADIUS, 10.0, 28.0, -14.0, c.ask_glow.gamma_multiply(glow_k));
        }
        if ctl {
            dev_shadow(&p, rect, DEV_RADIUS, 0.0, 18.0, -4.0, c.green);
        }
        let base = if ctl { c.green_tint } else { c.card.lerp_to_gamma(c.fill_hover, bg_t) };
        if asked || pointer.is_some() {
            let wave_span = (rect.width() * 0.44).max(1.0);
            let cy_card = rect.center().y;
            dev_fill(&p, rect, DEV_RADIUS, |q| {
                let mut col = base;
                if asked {
                    let dx = ((q.x - ask_wave_x) + (q.y - cy_card) * 0.25) / wave_span;
                    let f = (1.0 - dx * dx).max(0.0);
                    let w = f * f;
                    col = dev_over(c.ask[0], col);
                    if w > 0.0 {
                        col = dev_over(c.ask[1].gamma_multiply(w), col);
                        col = dev_over(c.ask[2].gamma_multiply(w * w), col);
                    }
                }
                lit(dev_over(dev_sheen(pointer, q), col))
            });
        } else {
            p.rect_filled(rect, DEV_RADIUS, lit(base));
        }
        if state == Some(SessionState::Waiting) {
            // `.row.waiting`: light sweeps across while the other side is asked.
            let phase = dev_ease((ctx.input(|i| i.time) / 1.8).fract() as f32);
            let band = rect.expand2(vec2(0.4 * rect.width(), 0.0));
            let band = band.translate(vec2((-0.6 + 1.2 * phase) * band.width(), 0.0));
            let clear = Color32::TRANSPARENT;
            let stops = [(0.0, clear), (0.35, clear), (0.5, c.sheen), (0.65, clear), (1.0, clear)];
            dev_fill(&p, rect, DEV_RADIUS, |q| dev_linear(band, 100.0, &stops, q));
            ctx.request_repaint();
        }

        // The picture: a neutral tile, faded when the device is not there,
        // green while controlled, warm while it asks.
        let av = Rect::from_min_size(pos2(rect.left() + 12.0, rect.center().y - 18.0), Vec2::splat(36.0));
        let av_mark = dev_mark(ui);
        let faded = !ctl && !online && (d.phone || !unreachable);
        let warm = asked && !ctl && !faded;
        if ctl {
            dev_shadow(&p, av, 11.0, 4.0, 12.0, -4.0, c.green);
        } else if warm {
            let av_glow = 0.36 + 0.32 * (1.0 - ask_sway);
            dev_shadow(&p, av, 11.0, 4.0, 14.0, -3.0, rgba(0xff9f0a, av_glow));
        } else {
            dev_shadow(&p, av, 11.0, 2.0, 6.0, -3.0, rgba(0x000000, 0.35));
        }
        let (fill, fg, edge) = if ctl {
            (c.green, Color32::WHITE, rgba(0xffffff, 0.35))
        } else if faded {
            (c.fill, c.text3, c.btn_rim)
        } else if warm {
            (Color32::TRANSPARENT, Color32::WHITE, rgba(0xffffff, 0.4))
        } else if c.tinted {
            (c.av_tint, c.av_fg, c.av_ring)
        } else {
            (c.fill_hover, c.text, c.btn_rim)
        };
        if warm {
            let stops = [(0.0, hex(0xffd36b)), (1.0, hex(0xff9f0a))];
            dev_fill(&p, av, 11.0, |q| lit(dev_linear(av, 150.0, &stops, q)));
        } else {
            p.rect_filled(av, 11.0, lit(fill));
        }
        dev_edge_light(&p, av, 11.0, edge, true, 0.5);
        let form_glyph = match d.form {
            rc_proto::proto::FORM_TABLET => ic::TABLET,
            rc_proto::proto::FORM_PHONE => ic::PHONE,
            rc_proto::proto::FORM_LAPTOP => ic::LAPTOP,
            _ if d.phone => ic::PHONE,
            _ => ic::DESKTOP,
        };
        dev_glyph(&p, av.center(), form_glyph, 18.0, lit(fg), 0.0);
        let (dot, glow) = if ctl {
            (c.green, false)
        } else if online {
            (c.green, true)
        } else if unreachable {
            (c.amber, true)
        } else {
            (c.gone, false)
        };
        dev_dot(ui, av.right_bottom() - vec2(3.5, 3.5), lit(dot), glow, ctl);
        dev_transform_since(ui, av_mark, dev_scale_about(av.center(), av_s), false);

        // From the right: 「…」, then 「控制」 (or 查看原因) when there are no
        // buttons, else the buttons. Hide 「…」 during pending decisions or
        // waits so their buttons stay anchored; pin 「…」 on normal temporary
        // cards (alongside 「记住」) so hovering only brightens it instead of
        // pushing 「记住」 away from the cursor.
        let cancel_remember = !asked && !d.listed && d.ask == Ask::Out && session.is_none();
        let cancel_ctl = !asked && matches!(state, Some(SessionState::Connecting | SessionState::Waiting)) && !reconnecting;
        let hide_more = asked || cancel_remember || cancel_ctl;
        let pin_more = !hide_more && !d.listed && d.ask == Ask::None;
        let (mw_to, mo_to) = if hide_more {
            (0.0, 0.0)
        } else if pin_more {
            (1.0, if shown { 1.0 } else { 0.55 })
        } else {
            (shown as u8 as f32, shown as u8 as f32)
        };
        let cy = rect.center().y;
        let mut x = rect.right() - 8.0;
        let mw = dev_tween(&ctx, more_id.with("w"), mw_to, 0.25, dev_ease);
        let mo = dev_tween(&ctx, more_id.with("o"), mo_to, 0.15, dev_css_ease);
        let more_rect = Rect::from_min_max(pos2(x - 28.0 * mw, cy - 14.0), pos2(x, cy + 14.0));
        x -= 32.0 * mw - 4.0;
        let more = ui.interact(more_rect, more_id, if !hide_more && mw > 0.5 { Sense::click() } else { Sense::hover() });
        let more_label = if is_en() { format!("More for {}", d.name) } else { format!("更多 {}", d.name) };
        more.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &more_label));
        if mo > 0.0 {
            let mhot = !hide_more && (more.hovered() || menu_open);
            let mh = dev_tween(&ctx, more_id.with("hot"), mhot as u8 as f32, 0.15, dev_css_ease);
            let mdown = !hide_more && more.is_pointer_button_down_on();
            let ms = dev_tween(&ctx, more_id.with("down"), if mdown { 0.93 } else { 1.0 }, if mdown { 0.1 } else { 0.45 }, dev_spring);
            let mark = dev_mark(ui);
            let mp = if mw < 0.995 { p.with_clip_rect(p.clip_rect().intersect(more_rect)) } else { p.clone() };
            mp.rect_filled(more_rect, 14.0, c.fill.gamma_multiply(mh * mo));
            let fg = if mhot { c.text } else { c.text2 };
            dev_glyph(&mp, more_rect.center(), ic::MORE, 14.0, fg.gamma_multiply(mo), 0.0);
            dev_transform_since(ui, mark, dev_scale_about(more_rect.center(), ms), false);
        }

        let mut btns: Vec<(&str, DevLook, Option<char>, Act, String)> = Vec::new();
        let named = |zh: &str, en: &str| if is_en() { format!("{en} {}", d.name) } else { format!("{zh} {}", d.name) };
        if asked {
            btns.push((tr("拒绝", "Decline"), DevLook::Ghost, None, Act::Decline, named("拒绝", "Decline")));
            btns.push((tr("同意", "Agree"), DevLook::Warm, None, Act::Agree, named("同意", "Agree")));
        } else {
            if !d.listed && d.ask == Ask::None {
                btns.push((tr("记住", "Remember"), DevLook::Ghost, Some(ic::PLUS), Act::Remember, named("记住", "Remember")));
            } else if cancel_remember {
                btns.push((tr("取消", "Cancel"), DevLook::Ghost, None, Act::CancelRemember, named("取消记住", "Cancel remember")));
            }
            if cancel_ctl {
                btns.push((tr("取消", "Cancel"), DevLook::Ghost, None, Act::Cancel, named("取消控制", "Cancel controlling")));
            }
        }
        let hint = match tap {
            _ if !btns.is_empty() => None,
            Tap::Control => Some((tr("控制", "Control"), false)),
            Tap::Why => Some((tr("查看原因", "Details"), true)),
            _ => None,
        };
        if let Some((text, why_look)) = hint {
            // `.hint7`: not a button, the card takes the click.
            let hw = dev_tween(&ctx, id.with("hint-w"), hot as u8 as f32, 0.25, dev_ease);
            let ho = dev_tween(&ctx, id.with("hint-o"), hot as u8 as f32, 0.18, dev_css_ease);
            let hs = dev_tween(&ctx, id.with("hint-s"), hot as u8 as f32, 0.45, dev_spring);
            let g = dev_text(ui, text, 12.0, false, Color32::PLACEHOLDER);
            let w = (96.0 * hw).min(g.size().x + 24.0 * hw);
            x -= 4.0;
            let hr = Rect::from_min_max(pos2(x - w, cy - 13.0), pos2(x, cy + 13.0));
            x -= w - 4.0 + 4.0 * hw;
            if ho > 0.01 && w > 1.0 {
                let mark = dev_mark(ui);
                let hp = if hw < 0.995 { p.with_clip_rect(p.clip_rect().intersect(hr)) } else { p.clone() };
                let fg = if why_look {
                    hp.rect_filled(hr, 13.0, c.fill_hover.gamma_multiply(ho));
                    c.text
                } else if theme::light() {
                    let (hi, lo) = (hex(0x2c2d33).gamma_multiply(ho), hex(0x1b1c20).gamma_multiply(ho));
                    dev_fill(&hp, hr, 13.0, |q| dev_linear(hr, 180.0, &[(0.0, hi), (1.0, lo)], q));
                    hex(0xffffff)
                } else {
                    hp.rect_filled(hr, 13.0, hex(0xf2f2f4).gamma_multiply(ho));
                    hex(0x16171b)
                };
                hp.galley(pos2(hr.left() + 12.0 * hw, cy - g.size().y / 2.0), g, fg.gamma_multiply(ho));
                let t = egui::emath::TSTransform::from_translation(vec2(6.0 * (1.0 - hs), 0.0)) * dev_scale_about(hr.center(), 0.9 + 0.1 * hs);
                dev_transform_since(ui, mark, t, hw < 0.995);
            }
        }
        let mut act = None;
        for (i, (text, look, icon, a, name)) in btns.iter().enumerate().rev() {
            x -= 4.0;
            let mut b = DevBtn::new(text, *look, 28.0, 12.0, 11.0).name(name.clone());
            if let Some(ch) = icon {
                b = b.icon(*ch);
            }
            let r = b.show_at(ui, id.with(("btn", i)), x, cy);
            x = r.rect.left();
            if r.clicked() {
                act = Some(*a);
            }
        }

        // The name and the line under it.
        let tx = rect.left() + ROW_TEXT;
        let tw = (x.min(rect.right() - 8.0) - 11.0 - tx).max(10.0);
        let (mut sub, mut sub_color, mut spin) = sub_line(d, session);
        if asked {
            sub = tr("请求互相记住", "Wants to remember each other").into();
        } else if reconnecting {
            (sub, sub_color, spin) = (tr("正在重连…", "Reconnecting…").into(), c.amber_text, true);
        }
        if !asked && !renaming && let Some(jobs) = self.file_jobs.get(&d.id)
            && let Some(label) = card_files::badge(jobs, own)
        {
            let hit = Rect::from_min_size(pos2(tx, rect.top() + 32.0), vec2(tw, 19.0));
            let badge = ui.interact(hit, id.with("file-badge"), Sense::click())
                .on_hover_cursor(egui::CursorIcon::PointingHand);
            badge.widget_info(|| WidgetInfo::labeled(WidgetType::Button, true, &label));
            (sub, sub_color, spin) = (label, dev_blue_text(), false);
            if let Some(job) = card_files::cancel_menu(&badge, jobs, own) {
                self.file_request(FileCommand::Cancel { peer: d.id, job });
            }
        }
        let spin_w = if spin { 13.0 + 6.0 } else { 0.0 };
        let sub_g = one_line(ui, &sub, font(11.5), lit(sub_color), tw - spin_w);
        let sub_cy = rect.top() + if renaming { 45.5 } else { 41.3 };
        if renaming {
            let field = Rect::from_min_size(pos2(tx, rect.top() + 8.2), vec2(200f32.min(tw), 28.0));
            p.rect_stroke(field.expand(2.0), 12.0, Stroke::new(4.0, dev_tint(false)), StrokeKind::Middle);
            p.rect_filled(field, 10.0, c.field_focus);
            p.rect_stroke(field, 10.0, Stroke::new(1.5, dev_blue()), StrokeKind::Inside);
            let mut child = ui.new_child(UiBuilder::new().max_rect(field.shrink2(vec2(10.0, 0.0))).layout(Layout::left_to_right(Align::Center)));
            let (_, text) = self.renaming.as_mut().unwrap();
            let e = child.add(
                TextEdit::singleline(text)
                    .id(id.with("rename"))
                    .frame(Frame::NONE)
                    .font(font(13.5))
                    .text_color(c.text)
                    .margin(Margin::ZERO)
                    .desired_width(field.width() - 20.0),
            );
            if !e.has_focus() && !e.lost_focus() {
                e.request_focus();
            }
            if child.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.renaming = None;
            } else if e.lost_focus() {
                let (rid, text) = self.renaming.take().unwrap();
                let cleaned = text.replace(['\t', '\r', '\n'], " ");
                let trimmed = cleaned.trim();
                if !trimmed.is_empty() && trimmed != d.name {
                    self.b.act(&format!("rename\t{rid}\t{trimmed}"));
                }
            }
        } else {
            let name_g = one_line(ui, &d.name, font(13.5), lit(c.text), tw);
            p.galley(pos2(tx, rect.top() + 21.8 - name_g.size().y / 2.0), name_g, c.text);
        }
        if spin {
            dev_spin(ui, pos2(tx + 6.5, sub_cy));
        }
        p.galley(pos2(tx + spin_w, sub_cy - sub_g.size().y / 2.0), sub_g, sub_color);

        // Its own rim on top (`::after`); a green ring while controlled,
        // and a traveling golden rim glint while asking to be remembered.
        if ctl {
            p.rect_stroke(rect, DEV_RADIUS, Stroke::new(1.5, c.green), StrokeKind::Inside);
        } else {
            rim(&p, rect, DEV_RADIUS);
            if asked {
                dev_ask_rim(&p, rect, DEV_RADIUS, ask_wave_x);
            }
        }
        dev_transform_since(ui, start, dev_scale_about(rect.center(), press), false);
        if card.hovered() && matches!(tap, Tap::Control | Tap::Why) {
            ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
        }

        if card.clicked() {
            match tap {
                Tap::Control => self.b.control(d.id, &d.name),
                Tap::Why => self.why = if self.why == Some(d.id) { None } else { Some(d.id) },
                Tap::Phone => self.toast(Tone::Info, mobile_uncontrollable_msg(d.form)),
                Tap::Offline => {
                    let msg = if is_en() {
                        format!("\"{}\" is offline. Click it again once it's online.", d.name)
                    } else {
                        format!("「{}」离线，上线后再点击连接", d.name)
                    };
                    self.toast(Tone::Info, msg);
                }
                Tap::Nothing => {}
            }
        }
        let remembered = |d: &Dev| {
            if is_en() {
                format!("Remembered \"{}\" mutually; if this is your own device, set it as \"My Devices\" via ···", d.name)
            } else {
                format!("已和「{}」互相记住；若为本人设备，可在 ··· 设为「我的设备」", d.name)
            }
        };
        match act {
            Some(Act::Agree) => match self.b.request(&format!("agree\t{}", d.id)) {
                Ok(_) => {
                    self.scroll_to_dev = Some(d.id);
                    self.highlight_dev = Some((d.id, Instant::now()));
                    self.toast(Tone::Ok, remembered(d));
                }
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            },
            Some(Act::Decline) => self.b.act(&format!("refuse\t{}", d.id)),
            Some(Act::Cancel) => self.b.cancel_control(d.id),
            Some(Act::CancelRemember) => self.b.act(&format!("cancel-remember\t{}", d.id)),
            Some(Act::Remember) => match self.b.request(&format!("remember\t{}", d.id)) {
                Ok(both) if both.trim() == "both" => {
                    self.scroll_to_dev = Some(d.id);
                    self.highlight_dev = Some((d.id, Instant::now()));
                    self.toast(Tone::Ok, remembered(d));
                }
                Ok(_) => {}
                Err(e) => self.toast(Tone::Err, format!("{e:#}")),
            },
            None => {}
        }
        if hide_more {
            egui::Popup::close_id(&ctx, more_id.with("popup"));
        } else {
            egui::Popup::menu(&more)
                .align(RectAlign::BOTTOM_END)
                .gap(4.0)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show(|ui| {
                    ui.set_width(MENU_WIDTH);
                    ui.spacing_mut().item_spacing.y = 0.0;
                    self.row_menu(ui, snap, d);
                });
        }
        egui::Popup::context_menu(&card)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .show(|ui| {
                ui.set_width(MENU_WIDTH);
                ui.spacing_mut().item_spacing.y = 0.0;
                self.row_menu(ui, snap, d);
            });
    }

    /// What 「…」 and a right click on a card offer.
    pub(super) fn row_menu(&mut self, ui: &mut egui::Ui, snap: &Snap, d: &Dev) {
        let online = matches!(d.status, Status::Online { .. });
        let can_term = !self.host_only && !d.phone;
        if self.b.file_transfer().is_some() {
            let can_send = d.send_online().is_some();
            let can_file = self.file_picker.is_none() && can_send;
            let can_folder = self.file_picker.is_none() && online && !d.phone;
            let offline_hint = (!can_send).then(|| tr("仅我的设备支持离线待取", "Offline pending delivery is only for My Devices"));
            let folder_hint = if !can_send {
                offline_hint
            } else if d.phone || !online {
                Some(card_files::folder_message())
            } else {
                None
            };
            if let Some(choice) = menu_send_tiles(
                ui,
                [
                    (ic::FILE, tr("文件", "Files"), can_file, offline_hint),
                    (ic::FOLDER, tr("文件夹", "Folder"), can_folder, folder_hint),
                    (ic::TEXT, tr("文字", "Text"), can_send, offline_hint),
                ],
            ) {
                ui.close();
                match choice {
                    0 => self.file_picker = Some((Some(d.id), card_files::start_picker(ui, false))),
                    1 => self.file_picker = Some((Some(d.id), card_files::start_picker(ui, true))),
                    2 => self.text_send = Some(TextSendModal::new(d.id, d.name.clone(), online)),
                    _ => {}
                }
            }
            menu_sep(ui);
        }
        if can_term && menu_item_enabled(ui, Some(ic::TERM), tr("终端", "Terminal"), None, false, false, online).clicked() {
            ui.close();
            if super::backend::PREVIEW {
                self.b.preview_only();
            } else if let Err(e) = crate::term::open_window(d.id, &d.name) {
                let msg = if is_en() { format!("Could not open terminal: {e:#}") } else { format!("无法打开终端：{e:#}") };
                self.toast(Tone::Err, msg);
            }
        }
        if can_term && d.listed {
            let upd_sub = if d.version.is_empty() {
                None
            } else if crate::update::is_newer(crate::update::APP_VERSION, &d.version) {
                Some(tr("有新版", "Outdated"))
            } else {
                None
            };
            if !crate::update::UPSTREAM_READ_ONLY && d.can_remote_update() {
                let job = self.remote_update.upgrade();
                let updating = job.as_ref().is_some_and(|j| j.targets.contains(&d.id));
                let title = if updating { tr("升级中…", "Updating…") } else { tr("远程升级", "Remote Update") };
                let sub = if updating { None } else { upd_sub };
                if menu_item_enabled(ui, Some(ic::REFRESH), title, sub, false, false, online && job.is_none()).clicked() {
                    ui.close();
                    self.trigger_remote_update(ui.ctx(), d.id, d.name.clone());
                }
            }
            if self.fleet_mode
                && menu_item_enabled(ui, Some(ic::GEAR), tr("远程配置", "Remote Config"), None, false, false, online).clicked()
            {
                ui.close();
                self.open_remote_config(ui.ctx(), d.id, d.name.clone(), d.platform);
            }
        }
        if d.listed {
            if menu_item(ui, Some(ic::RENAME), tr("重命名", "Rename"), None, false, false).clicked() {
                self.renaming = Some((d.id, d.name.clone()));
                ui.close();
            }
            let groups = self.all_groups(snap);
            let sub_id = ui.id().with(("grp-sub", d.id));
            match menu_group_picker(ui, sub_id, &groups, &d.group) {
                Some(GroupMenuAction::Assign(g)) => {
                    self.assign_device_group(snap, d.id, &g);
                    ui.close();
                }
                Some(GroupMenuAction::Remove) => {
                    self.assign_device_group(snap, d.id, "");
                    ui.close();
                }
                Some(GroupMenuAction::CreateNew) => {
                    self.start_create_group(Some(d.id));
                    ui.close();
                }
                None => {}
            }
            menu_sep(ui);
            let toggle_hint = tr(
                "开启后为「我的设备」，远控、传文件及远程命令/管理免确认；关闭后为「信任设备」，每次需确认",
                "My Device when on (auto-accepts control, files, remote commands & management); Trusted Device when off (ask first)",
            );
            if menu_toggle(ui, ic::SHIELD, tr("连入免确认", "Auto-accept"), d.auto, true, toggle_hint).clicked() {
                let auto = !d.auto;
                self.b.act(&format!("auto\t{}\t{}", d.id, auto as u8));
                self.scroll_to_dev = Some(d.id);
                self.highlight_dev = Some((d.id, Instant::now()));
                let msg = if auto {
                    if is_en() {
                        if d.phone {
                            format!("\"{}\" can now connect to this PC without confirmation", d.name)
                        } else {
                            format!(
                                "\"{}\" can now connect without confirmation (set it on the other device too for two-way auto-accept)",
                                d.name
                            )
                        }
                    } else if d.phone {
                        format!("「{}」以后连入本机免确认", d.name)
                    } else {
                        format!("「{}」以后连入本机免确认（如需双向免确认，请在对方设备同样设置）", d.name)
                    }
                } else if is_en() {
                    format!("\"{}\" will now ask before connecting to this PC", d.name)
                } else {
                    format!("「{}」以后连入本机需确认", d.name)
                };
                self.toast(Tone::Ok, msg);
            }
        }
        if d.listed || can_term {
            menu_sep(ui);
        }
        if menu_item(ui, Some(ic::DEL), tr("删除", "Remove"), None, false, true).clicked() {
            ui.close();
            let there = matches!(d.status, Status::Online { .. } | Status::Unreachable);
            self.confirm = Some(Confirm { id: d.id, name: d.name.clone(), there });
        }
    }

    /// 删除 asks first (`.veil` and `.dialog`): the window dims, and the
    /// dialog springs up in the middle (`dlg-in`).
    pub(super) fn confirm_dialog(&mut self, ctx: &egui::Context) {
        let Some(c) = self.confirm.clone() else { return };
        let screen = ctx.content_rect();
        let now = ctx.input(|i| i.time);
        let since = |id: Id| egui::AreaState::load(ctx, id).and_then(|s| s.last_became_visible_at).map_or(0.0, |t| (now - t) as f32);
        // `.veil`: `fade .3s var(--ease)`; egui has no blur for what is under it.
        let veil = Id::new("veil");
        let fade = chrome_ease_demo((since(veil) / 0.3).min(1.0));
        let scrim = if theme::light() { rgba(0xe4e5e9, 0.38) } else { rgba(0x020308, 0.48) };
        egui::Area::new(veil).order(Order::Foreground).fixed_pos(screen.min).fade_in(false).show(ctx, |ui| {
            let (r, _) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, 0.0, scrim.gamma_multiply(fade));
        });
        // `dlg-in .55s var(--spring-soft)`: from transparent, 86 % and 10 lower.
        let dlg = Id::new("confirm");
        let t = since(dlg);
        let p = chrome_spring_soft((t / 0.55).min(1.0));
        if t < 0.55 || fade < 1.0 {
            ctx.request_repaint();
        }
        let width = 400.0f32.min(screen.width() * 0.92);
        let (mut cancel, mut delete) = (false, false);
        let shown = egui::Area::new(dlg).order(Order::Tooltip).anchor(Align2::CENTER_CENTER, Vec2::ZERO).fade_in(false).show(ctx, |ui| {
            ui.set_opacity(p.clamp(0.0, 1.0));
            let bg = ui.painter().add(egui::Shape::Noop);
            let frame = Frame::new().inner_margin(22).show(ui, |ui| {
                ui.set_width(width - 44.0);
                ui.with_layout(Layout::left_to_right(Align::Min), |ui| {
                    ui.spacing_mut().item_spacing.x = 14.0;
                    let (badge, _) = ui.allocate_exact_size(Vec2::splat(44.0), Sense::hover());
                    ui.painter().rect_filled(badge, 14.0, pal().red_tint);
                    glyph(ui.painter(), badge.center(), ic::DEL, 19.0, pal().danger);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        let title = if is_en() { format!("Remove \"{}\"?", c.name) } else { format!("删除「{}」？", c.name) };
                        ui.add(egui::Label::new(RichText::new(title).font(bold(17.0)).color(pal().text)).wrap());
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr(
                                    "双方设备列表将互相移除，本机中转也会立即停止为其转发；后续如需连接请重新发送连接码。",
                                    "Both devices will forget each other, and this PC's relay will stop forwarding for it immediately. To reconnect later, share a new connection code.",
                                ))
                                .size(13.0)
                                .color(pal().text2),
                            )
                            .wrap(),
                        );
                    });
                });
                ui.add_space(20.0);
                ui.horizontal(|ui| {
                    // `.btns button { min-width: 88px; height: 36px }`.
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.add_space(ui.available_width() - 2.0 * 88.0 - 8.0);
                    cancel = Btn::new(tr("取消", "Cancel")).height(36.0).min_width(88.0).show(ui).clicked();
                    delete = Btn::new(tr("删除", "Remove")).look(Look::Danger).height(36.0).min_width(88.0).show(ui).clicked();
                });
            });
            // `--pop` with `inset 0 0 0 1px var(--stroke), inset 0 1px 0
            // var(--btn-rim), var(--sh-lg)`.
            let rect = frame.response.rect;
            let (far, near) = if theme::light() {
                (chrome_shadow(rect.shrink(24.0).translate(vec2(0.0, 40.0)), 22.0, 200.0, rgba(0x282c36, 0.32)), chrome_shadow(rect.translate(vec2(0.0, 10.0)), 22.0, 60.0, rgba(0x282c36, 0.1)))
            } else {
                (chrome_shadow(rect.shrink(20.0).translate(vec2(0.0, 40.0)), 22.0, 200.0, rgba(0x000000, 0.7)), chrome_shadow(rect.translate(vec2(0.0, 12.0)), 22.0, 64.0, rgba(0x000000, 0.35)))
            };
            let fill = egui::Shape::Rect(egui::epaint::RectShape::new(rect, 22.0, pal().pop, Stroke::new(1.0, pal().stroke), StrokeKind::Inside));
            ui.painter().set(bg, egui::Shape::Vec(vec![far, near, fill, chrome_top_light(rect, 22.0, pal().btn_rim)]));
        });
        let s = 0.86 + 0.14 * p;
        let lift = if p >= 1.0 {
            egui::emath::TSTransform::IDENTITY
        } else {
            egui::emath::TSTransform::new(shown.response.rect.center().to_vec2() * (1.0 - s) + vec2(0.0, 10.0 * (1.0 - p)), s)
        };
        ctx.set_transform_layer(shown.response.layer_id, lift);
        if delete {
            self.confirm = None;
            self.delete(c);
        } else if cancel {
            self.confirm = None;
        }
    }

    pub(super) fn text_send_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut m) = self.text_send.take() else { return };
        let online = self.b.text_target_online(m.id);
        m.offline = online != Some(true);
        let screen = ctx.content_rect();
        let now = ctx.input(|i| i.time);
        let since = |id: Id| egui::AreaState::load(ctx, id).and_then(|s| s.last_became_visible_at).map_or(0.0, |t| (now - t) as f32);
        let veil = Id::new("text_send_veil");
        let fade = chrome_ease_demo((since(veil) / 0.3).min(1.0));
        let scrim = if theme::light() { rgba(0xe4e5e9, 0.38) } else { rgba(0x020308, 0.48) };
        let mut cancel = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        egui::Area::new(veil).order(Order::Foreground).fixed_pos(screen.min).fade_in(false).show(ctx, |ui| {
            let (r, resp) = ui.allocate_exact_size(screen.size(), Sense::click());
            ui.painter().rect_filled(r, 0.0, scrim.gamma_multiply(fade));
            if resp.clicked() {
                cancel = true;
            }
        });
        let dlg = Id::new("text_send_dlg");
        let t = since(dlg);
        let p = chrome_spring_soft((t / 0.55).min(1.0));
        if t < 0.55 || fade < 1.0 {
            ctx.request_repaint();
        }
        let width = 380.0f32.min(screen.width() * 0.92);
        let mut send = ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::Enter));
        let shown = egui::Area::new(dlg).order(Order::Tooltip).anchor(Align2::CENTER_CENTER, Vec2::ZERO).fade_in(false).show(ctx, |ui| {
            ui.set_opacity(p.clamp(0.0, 1.0));
            let bg = ui.painter().add(egui::Shape::Noop);
            let frame = Frame::new().inner_margin(20).show(ui, |ui| {
                ui.set_width(width - 40.0);
                ui.horizontal(|ui| {
                    let title = if is_en() { format!("Send to \"{}\"", m.name) } else { format!("发给「{}」", m.name) };
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let (r, resp) = ui.allocate_exact_size(Vec2::splat(26.0), Sense::click());
                        let hot = ui.rect_contains_pointer(r);
                        if hot {
                            ui.painter().rect_filled(r, 8.0, pal().fill_hover);
                        }
                        ui.painter().text(r.center(), Align2::CENTER_CENTER, "×", font(16.0), if hot { pal().text } else { pal().text2 });
                        if resp.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                            cancel = true;
                        }
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            ui.add(egui::Label::new(RichText::new(title).font(bold(16.0)).color(pal().text)).truncate());
                        });
                    });
                });
                ui.add_space(12.0);
                Frame::new()
                    .fill(pal().fill)
                    .stroke(Stroke::new(1.0, pal().stroke))
                    .corner_radius(12.0)
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical().max_height(132.0).show(ui, |ui| {
                            let e = ui.add(
                                TextEdit::multiline(&mut m.body)
                                    .id(Id::new("text_send_input"))
                                    .frame(Frame::NONE)
                                    .font(font(13.5))
                                    .text_color(pal().text)
                                    .desired_width(f32::INFINITY)
                                    .desired_rows(4)
                                    .hint_text(RichText::new(tr("输入或粘贴文字、链接…", "Type or paste text or a link…")).color(pal().text3)),
                            );
                            if m.focus {
                                e.request_focus();
                                m.focus = false;
                            }
                        });
                    });
                ui.add_space(16.0);
                ui.horizontal(|ui| {
                    let shortcut = if cfg!(target_os = "macos") {
                        tr("⌘+Enter 发送", "⌘+Enter to send")
                    } else {
                        tr("Ctrl+Enter 发送", "Ctrl+Enter to send")
                    };
                    let error = m.error();
                    let enabled = online.is_some() && error.is_none() && !m.body.trim().is_empty();
                    send &= enabled;
                    let color = if error.is_some() { pal().danger } else { pal().text3 };
                    ui.label(RichText::new(error.unwrap_or(shortcut)).size(12.0).color(color));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        let send_label = if online.is_none() {
                            tr("不可发送", "Unavailable")
                        } else if m.offline { tr("存入待取", "Queue") } else { tr("发送", "Send") };
                        if Btn::new(send_label).look(Look::Primary).enabled(enabled).height(34.0).min_width(82.0).show(ui).clicked() {
                            send = true;
                        }
                        if Btn::new(tr("取消", "Cancel")).height(34.0).min_width(72.0).show(ui).clicked() {
                            cancel = true;
                        }
                    });
                });
            });
            let rect = frame.response.rect;
            let (far, near) = if theme::light() {
                (chrome_shadow(rect.shrink(24.0).translate(vec2(0.0, 40.0)), 22.0, 200.0, rgba(0x282c36, 0.32)), chrome_shadow(rect.translate(vec2(0.0, 10.0)), 22.0, 60.0, rgba(0x282c36, 0.1)))
            } else {
                (chrome_shadow(rect.shrink(20.0).translate(vec2(0.0, 40.0)), 22.0, 200.0, rgba(0x000000, 0.7)), chrome_shadow(rect.translate(vec2(0.0, 12.0)), 22.0, 64.0, rgba(0x000000, 0.35)))
            };
            let fill = egui::Shape::Rect(egui::epaint::RectShape::new(rect, 22.0, pal().pop, Stroke::new(1.0, pal().stroke), StrokeKind::Inside));
            ui.painter().set(bg, egui::Shape::Vec(vec![far, near, fill, chrome_top_light(rect, 22.0, pal().btn_rim)]));
        });
        let s = 0.86 + 0.14 * p;
        let lift = if p >= 1.0 {
            egui::emath::TSTransform::IDENTITY
        } else {
            egui::emath::TSTransform::new(shown.response.rect.center().to_vec2() * (1.0 - s) + vec2(0.0, 10.0 * (1.0 - p)), s)
        };
        ctx.set_transform_layer(shown.response.layer_id, lift);
        if !cancel && !send {
            self.text_send = Some(m);
            return;
        }
        card_files::clear_text_input(ctx);
        if !cancel {
            self.file_request(FileCommand::SendText { peer: m.id, text: m.body });
        }
    }

}
