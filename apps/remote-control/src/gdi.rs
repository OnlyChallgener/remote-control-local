//! Drawing for the small Win32 windows the host shows (the confirmation
//! popup, the "being controlled" bar): a back buffer, fonts in pixels at the
//! window's scaling, smooth (anti-aliased) rounded rectangles and circles,
//! text, and layered windows that are see-through outside their shape.
//! Colours come from `theme`, the lobby's palette.

use std::{cell::RefCell, ptr};

use windows::{
    Win32::{
        Foundation::{COLORREF, HWND, POINT, RECT, SIZE},
        Graphics::Gdi::{
            AC_SRC_ALPHA, AC_SRC_OVER, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, BeginPaint, BitBlt,
            CLEARTYPE_NATURAL_QUALITY, CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW,
            CreatePen, CreateSolidBrush, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_END_ELLIPSIS, DT_LEFT,
            DT_NOPREFIX, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, EndPaint, FONT_QUALITY, FillRect,
            GdiFlush,
            GetStockObject, GetTextExtentPoint32W, HDC, HFONT, HGDIOBJ, NULL_BRUSH, NULL_PEN, PAINTSTRUCT,
            PS_INSIDEFRAME, RoundRect, SRCCOPY, SelectObject, SetBkMode, SetTextColor, TRANSPARENT,
        },
        UI::{
            HiDpi::GetDpiForWindow,
            WindowsAndMessaging::{GetClientRect, ULW_ALPHA, UpdateLayeredWindow},
        },
    },
    core::w,
};

/// 0x00RRGGBB as GDI wants it (0x00BBGGRR).
pub const fn rgb(c: u32) -> COLORREF {
    COLORREF(((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff))
}

/// Window units (96 DPI) to pixels.
pub fn scale(hwnd: HWND) -> impl Fn(i32) -> i32 {
    let dpi = unsafe { GetDpiForWindow(hwnd) }.max(96) as i32;
    move |v| (v * dpi + if v >= 0 { 48 } else { -48 }) / 96
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

struct Scratch {
    dc: HDC,
    bmp: HGDIOBJ,
    old_bmp: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
}

impl Scratch {
    fn new(w: i32, h: i32) -> Option<Self> {
        let (w, h) = (w.max(1), h.max(1));
        unsafe {
            let dc = CreateCompatibleDC(None);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = ptr::null_mut();
            let Ok(b) = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
                let _ = DeleteDC(dc);
                return None;
            };
            if bits.is_null() {
                let _ = DeleteObject(HGDIOBJ(b.0));
                let _ = DeleteDC(dc);
                return None;
            }
            let bmp = HGDIOBJ(b.0);
            let old_bmp = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT);
            Some(Self { dc, bmp, old_bmp, bits: bits as *mut u32, w, h })
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old_bmp);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}

/// Paints into a back buffer the size of the client area and copies it to
/// the window when dropped (no flicker). An off-screen one (`offscreen`)
/// goes to a layered window instead (`present_layered_with`). A glass one
/// (`begin_glass`) keeps premultiplied per-pixel alpha for DWM Acrylic windows.
pub struct Canvas {
    /// The window being painted (`begin`): copied there when dropped.
    paint: Option<(HWND, PAINTSTRUCT, HDC)>,
    pub dc: HDC,
    bmp: HGDIOBJ,
    old_bmp: HGDIOBJ,
    pub size: RECT,
    fonts: Vec<HFONT>,
    /// The back buffer's pixels (0x00RRGGBB opaque, or premultiplied 0xAARRGGBB
    /// when `glass` is true, rows top-down); null if the buffer is a plain bitmap.
    bits: *mut u32,
    /// Premultiplied-alpha mode for DWM Acrylic / extended-frame windows.
    glass: bool,
    /// Reusable grayscale mask surface for crisp alpha-composited text in glass mode.
    scratch: RefCell<Option<Scratch>>,
}

impl Canvas {
    /// Paints the top `height` pixels of the window's client area.
    pub fn begin_top(hwnd: HWND, bg: COLORREF, height: i32) -> Canvas {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let win = BeginPaint(hwnd, &mut ps);
            let mut size = RECT::default();
            let _ = GetClientRect(hwnd, &mut size);
            size.bottom = size.bottom.min(height);
            let mut c = Canvas::buffer(Some(win), size);
            c.paint = Some((hwnd, ps, win));
            c.fill(&size, bg);
            c
        }
    }

    /// Paints a DWM Acrylic / extended-frame window with premultiplied per-pixel alpha,
    /// seeded with a translucent `(tint, alpha)` wash so the system backdrop blurs through.
    pub fn begin_glass(hwnd: HWND, tint: COLORREF, alpha: f32) -> Canvas {
        unsafe {
            let mut ps = PAINTSTRUCT::default();
            let win = BeginPaint(hwnd, &mut ps);
            let mut size = RECT::default();
            let _ = GetClientRect(hwnd, &mut size);
            let mut c = Canvas::buffer(Some(win), size);
            c.paint = Some((hwnd, ps, win));
            c.glass = true;
            c.clear_glass(tint, alpha);
            c
        }
    }

    fn clear_glass(&self, tint: COLORREF, alpha: f32) {
        if self.bits.is_null() {
            return;
        }
        let px = premul_pixel(tint, alpha);
        let count = (self.size.right.max(1) * self.size.bottom.max(1)) as usize;
        unsafe {
            std::slice::from_raw_parts_mut(self.bits, count).fill(px);
        }
    }

    pub fn is_glass(&self) -> bool {
        self.glass
    }

    /// A buffer `w` × `h` pixels not tied to a window, filled with `bg`.
    pub fn offscreen(w: i32, h: i32, bg: COLORREF) -> Canvas {
        let size = RECT { left: 0, top: 0, right: w, bottom: h };
        let c = Canvas::buffer(None, size);
        c.fill(&size, bg);
        c
    }

    fn buffer(win: Option<HDC>, size: RECT) -> Canvas {
        unsafe {
            let (w, h) = (size.right.max(1), size.bottom.max(1));
            let dc = CreateCompatibleDC(win);
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = ptr::null_mut();
            let (bmp, bits) = match CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !bits.is_null() => (HGDIOBJ(b.0), bits as *mut u32),
                _ => (HGDIOBJ(CreateCompatibleBitmap(win.unwrap_or(dc), w, h).0), ptr::null_mut()),
            };
            let old_bmp = SelectObject(dc, bmp);
            SetBkMode(dc, TRANSPARENT);
            Canvas {
                paint: None,
                dc,
                bmp,
                old_bmp,
                size,
                fonts: Vec::new(),
                bits,
                glass: false,
                scratch: RefCell::new(None),
            }
        }
    }

    /// How wide `s` is in `font`, in pixels.
    pub fn text_width(&self, s: &str, font: HFONT) -> i32 {
        unsafe {
            let old = SelectObject(self.dc, HGDIOBJ(font.0));
            let buf: Vec<u16> = s.encode_utf16().collect();
            let mut sz = SIZE::default();
            let _ = GetTextExtentPoint32W(self.dc, &buf, &mut sz);
            SelectObject(self.dc, old);
            sz.cx
        }
    }

    /// Shows the buffer as the layered window `hwnd` at (`x`, `y`) on the
    /// screen, with each pixel worked out by `pixel(x, y, rgb)` from the
    /// buffer's colour (0..=255 each): it gives the colour already multiplied
    /// by the opacity, and the opacity (0..=1). Fully clear pixels let the
    /// mouse through. For layers (a shadow, an edge) that are not in the buffer.
    pub fn present_layered_with(&self, hwnd: HWND, x: i32, y: i32, pixel: impl Fn(f32, f32, [f32; 3]) -> ([f32; 3], f32)) {
        if self.bits.is_null() {
            return;
        }
        let (w, h) = (self.size.right.max(1), self.size.bottom.max(1));
        unsafe {
            let _ = GdiFlush();
            for py in 0..h {
                for px in 0..w {
                    let p = &mut *self.bits.add((py * w + px) as usize);
                    let v = *p;
                    let rgb = [(v >> 16 & 0xff) as f32, (v >> 8 & 0xff) as f32, (v & 0xff) as f32];
                    let ([r, g, b], a) = pixel(px as f32 + 0.5, py as f32 + 0.5, rgb);
                    let a = a.clamp(0.0, 1.0) * 255.0;
                    // Premultiplied, as UpdateLayeredWindow wants it: no
                    // channel above the opacity.
                    let ch = |c: f32| c.clamp(0.0, a).round() as u32;
                    *p = ((a.round() as u32) << 24) | (ch(r) << 16) | (ch(g) << 8) | ch(b);
                }
            }
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let (pos, size, src) = (POINT { x, y }, SIZE { cx: w, cy: h }, POINT::default());
            let _ = UpdateLayeredWindow(hwnd, None, Some(&pos), Some(&size), Some(self.dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA);
        }
    }

    /// A Microsoft YaHei UI font `px` pixels high; freed with the canvas.
    pub fn font(&mut self, px: i32, bold: bool) -> HFONT {
        self.font_weight(px, if bold { 700 } else { 400 })
    }

    /// The same at a given weight (600: semibold).
    /// Always uses `CLEARTYPE_NATURAL_QUALITY` so `Microsoft YaHei UI` at 11–14px
    /// keeps symmetric vertical + horizontal anti-aliasing instead of falling back
    /// to 1-bit monochrome bitmaps under `ANTIALIASED_QUALITY`; `text_alpha`
    /// averages the RGB channels into grayscale coverage so glass windows stay
    /// crisp with zero color fringing.
    pub fn font_weight(&mut self, px: i32, weight: i32) -> HFONT {
        let f = unsafe {
            CreateFontW(
                -px,
                0,
                0,
                0,
                weight,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                Default::default(),
                Default::default(),
                FONT_QUALITY(CLEARTYPE_NATURAL_QUALITY as u8),
                0,
                w!("Microsoft YaHei UI"),
            )
        };
        self.fonts.push(f);
        f
    }

    pub fn fill(&self, r: &RECT, color: COLORREF) {
        if self.glass {
            self.fill_alpha(r, color, 1.0);
            return;
        }
        unsafe {
            let b = CreateSolidBrush(color);
            FillRect(self.dc, r, b);
            let _ = DeleteObject(HGDIOBJ(b.0));
        }
    }

    /// Fills `r` with `(color, alpha)`, preserving premultiplied alpha in glass mode.
    pub fn fill_alpha(&self, r: &RECT, color: COLORREF, alpha: f32) {
        if self.bits.is_null() {
            if alpha > 0.5 {
                unsafe {
                    let b = CreateSolidBrush(color);
                    FillRect(self.dc, r, b);
                    let _ = DeleteObject(HGDIOBJ(b.0));
                }
            }
            return;
        }
        let a = alpha.clamp(0.0, 1.0);
        if a <= 0.0 {
            return;
        }
        let _ = unsafe { GdiFlush() };
        let (w, h) = (self.size.right.max(1), self.size.bottom.max(1));
        let (x0, x1) = (r.left.max(0), r.right.min(w));
        let (y0, y1) = (r.top.max(0), r.bottom.min(h));
        for y in y0..y1 {
            for x in x0..x1 {
                let p = unsafe { &mut *self.bits.add((y * w + x) as usize) };
                *p = if self.glass { blend_over(*p, color, a) } else { blend(*p, color, a) };
            }
        }
    }

    /// A rounded rectangle, filled and/or with an outline `(color, width)`
    /// inside its edge.
    pub fn round(&self, r: &RECT, radius: i32, fill: Option<COLORREF>, outline: Option<(COLORREF, i32)>) {
        self.round_alpha(r, radius, fill.map(|c| (c, 1.0)), outline.map(|(c, w)| (c, 1.0, w)));
    }

    /// A rounded rectangle with explicit fill/outline opacities (0..=1).
    pub fn round_alpha(
        &self,
        r: &RECT,
        radius: i32,
        fill: Option<(COLORREF, f32)>,
        outline: Option<(COLORREF, f32, i32)>,
    ) {
        let [l, t, rr, b] = [r.left, r.top, r.right, r.bottom].map(|v| v as f32);
        self.shape_alpha([l, t, rr, b], radius as f32, fill, outline);
    }

    /// A circle covering the pixels `cx - radius ..= cx + radius`.
    pub fn circle(&self, cx: i32, cy: i32, radius: i32, fill: Option<COLORREF>, outline: Option<(COLORREF, i32)>) {
        self.circle_alpha(cx, cy, radius, fill.map(|c| (c, 1.0)), outline.map(|(c, w)| (c, 1.0, w)));
    }

    /// A circle with explicit fill/outline opacities (0..=1).
    pub fn circle_alpha(
        &self,
        cx: i32,
        cy: i32,
        radius: i32,
        fill: Option<(COLORREF, f32)>,
        outline: Option<(COLORREF, f32, i32)>,
    ) {
        let [x, y, r] = [cx, cy, radius].map(|v| v as f32);
        self.shape_alpha([x - r, y - r, x + r + 1.0, y + r + 1.0], r + 0.5, fill, outline);
    }

    /// A smooth line `width` pixels wide with round ends, through the points
    /// in turn (pixel coordinates, fractions allowed).
    pub fn lines(&self, points: &[(f32, f32)], width: f32, color: COLORREF) {
        self.lines_alpha(points, width, color, 1.0);
    }

    /// Same as `lines`, with explicit opacity (0..=1).
    pub fn lines_alpha(&self, points: &[(f32, f32)], width: f32, color: COLORREF, alpha: f32) {
        if self.bits.is_null() || points.len() < 2 || alpha <= 0.0 {
            return;
        }
        let alpha = alpha.clamp(0.0, 1.0);
        let _ = unsafe { GdiFlush() };
        let (w, h) = (self.size.right.max(1), self.size.bottom.max(1));
        let half = width / 2.0;
        let xs = points.iter().map(|p| p.0);
        let ys = points.iter().map(|p| p.1);
        let (l, r) = (xs.clone().fold(f32::MAX, f32::min) - half - 1.0, xs.fold(f32::MIN, f32::max) + half + 1.0);
        let (t, b) = (ys.clone().fold(f32::MAX, f32::min) - half - 1.0, ys.fold(f32::MIN, f32::max) + half + 1.0);
        for y in (t.floor() as i32).max(0)..(b.ceil() as i32).min(h) {
            for x in (l.floor() as i32).max(0)..(r.ceil() as i32).min(w) {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                // The nearest segment decides, so joints are not drawn twice.
                let d = points.windows(2).map(|s| segment_distance(s[0], s[1], px, py)).fold(f32::MAX, f32::min);
                let a = (half + 0.5 - d).clamp(0.0, 1.0) * alpha;
                if a > 0.0 {
                    // Safety: x and y are inside the buffer, which is w x h.
                    let p = unsafe { &mut *self.bits.add((y * w + x) as usize) };
                    *p = if self.glass { blend_over(*p, color, a) } else { blend(*p, color, a) };
                }
            }
        }
    }

    /// Blends a rounded rectangle (`[left, top, right, bottom]` in pixels)
    /// into the back buffer, its edge smoothed over one pixel.
    fn shape_alpha(
        &self,
        [l, t, r, b]: [f32; 4],
        radius: f32,
        fill: Option<(COLORREF, f32)>,
        outline: Option<(COLORREF, f32, i32)>,
    ) {
        if self.bits.is_null() {
            self.gdi_shape(
                [l, t, r, b].map(|v| v as i32),
                radius as i32,
                fill.map(|(c, _)| c),
                outline.map(|(c, _, w)| (c, w)),
            );
            return;
        }
        // Let GDI finish what it has drawn so far before writing pixels.
        let _ = unsafe { GdiFlush() };
        let (w, h) = (self.size.right.max(1), self.size.bottom.max(1));
        let (x0, x1) = ((l.floor() as i32).max(0), (r.ceil() as i32).min(w));
        let (y0, y1) = ((t.floor() as i32).max(0), (b.ceil() as i32).min(h));
        for y in y0..y1 {
            for x in x0..x1 {
                let (px, py) = (x as f32 + 0.5, y as f32 + 0.5);
                let outer = coverage([l, t, r, b], radius, px, py);
                if outer <= 0.0 {
                    continue;
                }
                // Safety: x and y are inside the buffer, which is w x h.
                let p = unsafe { &mut *self.bits.add((y * w + x) as usize) };
                if let Some((c, fa)) = fill {
                    let a = outer * fa.clamp(0.0, 1.0);
                    if a > 0.0 {
                        *p = if self.glass { blend_over(*p, c, a) } else { blend(*p, c, a) };
                    }
                }
                if let Some((c, oa, width)) = outline {
                    let s = width as f32;
                    let inner = coverage([l + s, t + s, r - s, b - s], (radius - s).max(0.0), px, py);
                    let a = (outer - inner).max(0.0) * oa.clamp(0.0, 1.0);
                    if a > 0.0 {
                        *p = if self.glass { blend_over(*p, c, a) } else { blend(*p, c, a) };
                    }
                }
            }
        }
    }

    /// The same with GDI's own (jagged) rounded rectangle, for a back buffer
    /// without pixel access.
    fn gdi_shape(&self, [l, t, r, b]: [i32; 4], radius: i32, fill: Option<COLORREF>, outline: Option<(COLORREF, i32)>) {
        unsafe {
            let brush = fill.map(|c| CreateSolidBrush(c));
            let pen = outline.map(|(c, w)| CreatePen(PS_INSIDEFRAME, w, c));
            let ob = SelectObject(self.dc, brush.map_or(GetStockObject(NULL_BRUSH), |b| HGDIOBJ(b.0)));
            let op = SelectObject(self.dc, pen.map_or(GetStockObject(NULL_PEN), |p| HGDIOBJ(p.0)));
            let _ = RoundRect(self.dc, l, t, r, b, radius * 2, radius * 2);
            SelectObject(self.dc, ob);
            SelectObject(self.dc, op);
            if let Some(b) = brush {
                let _ = DeleteObject(HGDIOBJ(b.0));
            }
            if let Some(p) = pen {
                let _ = DeleteObject(HGDIOBJ(p.0));
            }
        }
    }

    /// One line in `r`, vertically centred; `center` for horizontally too.
    pub fn text(&self, r: &RECT, s: &str, font: HFONT, color: COLORREF, center: bool) {
        if self.glass {
            self.text_alpha(r, s, font, color, 1.0, center);
            return;
        }
        unsafe {
            let old = SelectObject(self.dc, HGDIOBJ(font.0));
            SetTextColor(self.dc, color);
            let mut buf: Vec<u16> = s.encode_utf16().collect();
            let mut r = *r;
            let h = if center { DT_CENTER } else { DT_LEFT };
            DrawTextW(self.dc, &mut buf, &mut r, h | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            SelectObject(self.dc, old);
        }
    }

    /// Draws one line of anti-aliased text with premultiplied alpha compositing
    /// (preserves alpha on DWM Acrylic surfaces without black halos or transparent holes).
    pub fn text_alpha(&self, r: &RECT, s: &str, font: HFONT, color: COLORREF, alpha: f32, center: bool) {
        if s.is_empty() || alpha <= 0.0 {
            return;
        }
        if self.bits.is_null() {
            unsafe {
                let old = SelectObject(self.dc, HGDIOBJ(font.0));
                SetTextColor(self.dc, color);
                let mut buf: Vec<u16> = s.encode_utf16().collect();
                let mut r = *r;
                let h = if center { DT_CENTER } else { DT_LEFT };
                DrawTextW(self.dc, &mut buf, &mut r, h | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
                SelectObject(self.dc, old);
            }
            return;
        }
        let (w, h) = (self.size.right.max(1), self.size.bottom.max(1));
        let (x0, y0) = (r.left.max(0), r.top.max(0));
        let (x1, y1) = (r.right.min(w), r.bottom.min(h));
        let (rw, rh) = (x1 - x0, y1 - y0);
        if rw <= 0 || rh <= 0 {
            return;
        }
        let mut guard = self.scratch.borrow_mut();
        let need_new = guard.as_ref().is_none_or(|sc| sc.w < rw || sc.h < rh);
        if need_new {
            let (nw, nh) = match guard.as_ref() {
                Some(sc) => (sc.w.max(rw), sc.h.max(rh)),
                None => (rw.max(256), rh.max(48)),
            };
            *guard = Scratch::new(nw, nh);
        }
        let Some(sc) = guard.as_ref() else {
            return;
        };
        let alpha = alpha.clamp(0.0, 1.0);
        unsafe {
            for y in 0..rh {
                ptr::write_bytes(sc.bits.add((y * sc.w) as usize), 0, rw as usize);
            }
            let old = SelectObject(sc.dc, HGDIOBJ(font.0));
            SetTextColor(sc.dc, COLORREF(0x00ff_ffff));
            let mut buf: Vec<u16> = s.encode_utf16().collect();
            let mut local = RECT { left: r.left - x0, top: r.top - y0, right: r.right - x0, bottom: r.bottom - y0 };
            let align = if center { DT_CENTER } else { DT_LEFT };
            DrawTextW(sc.dc, &mut buf, &mut local, align | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
            SelectObject(sc.dc, old);
            let _ = GdiFlush();
            let c = color.0;
            let luma = (0.299 * (c & 0xff) as f32
                + 0.587 * ((c >> 8) & 0xff) as f32
                + 0.114 * ((c >> 16) & 0xff) as f32)
                / 255.0;
            // White-on-black GDI output is sRGB-boosted; pull dark-ink coverage
            // back toward linear so dark text on light glass stays sharp instead
            // of blooming thick.
            let gamma = 1.0 + 0.55 * (1.0 - luma);
            let mut lut = [0.0f32; 766];
            for (i, slot) in lut.iter_mut().enumerate().skip(1) {
                let raw = i as f32 / 765.0;
                *slot = if (gamma - 1.0).abs() > 0.01 { raw.powf(gamma) } else { raw };
            }
            for y in 0..rh {
                let srow = sc.bits.add((y * sc.w) as usize);
                let drow = self.bits.add(((y0 + y) * w + x0) as usize);
                for x in 0..rw {
                    let v = *srow.add(x as usize);
                    if v != 0 {
                        let sum = (((v >> 16) & 0xff) + ((v >> 8) & 0xff) + (v & 0xff)) as usize;
                        let a = lut[sum] * alpha;
                        if a > 0.0 {
                            let d = &mut *drow.add(x as usize);
                            *d = if self.glass { blend_over(*d, color, a) } else { blend(*d, color, a) };
                        }
                    }
                }
            }
        }
    }
}

/// How much of the pixel centred at (x, y) a rounded rectangle covers, 0..=1.
pub fn coverage([l, t, r, b]: [f32; 4], radius: f32, x: f32, y: f32) -> f32 {
    let (hw, hh) = ((r - l) / 2.0, (b - t) / 2.0);
    if hw <= 0.0 || hh <= 0.0 {
        return 0.0;
    }
    let radius = radius.clamp(0.0, hw.min(hh));
    let qx = (x - (l + r) / 2.0).abs() - (hw - radius);
    let qy = (y - (t + b) / 2.0).abs() - (hh - radius);
    let distance = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - radius;
    (0.5 - distance).clamp(0.0, 1.0)
}

fn segment_distance((ax, ay): (f32, f32), (bx, by): (f32, f32), x: f32, y: f32) -> f32 {
    let (dx, dy) = (bx - ax, by - ay);
    let len = dx * dx + dy * dy;
    let k = if len > 0.0 { (((x - ax) * dx + (y - ay) * dy) / len).clamp(0.0, 1.0) } else { 0.0 };
    (x - ax - k * dx).hypot(y - ay - k * dy)
}

fn premul_pixel(color: COLORREF, alpha: f32) -> u32 {
    let a = alpha.clamp(0.0, 1.0);
    let a255 = (a * 255.0).round();
    let c = color.0;
    let sr = (c & 0xff) as f32;
    let sg = ((c >> 8) & 0xff) as f32;
    let sb = ((c >> 16) & 0xff) as f32;
    let ch = |v: f32| (v * a).clamp(0.0, a255).round() as u32;
    ((a255 as u32) << 24) | (ch(sr) << 16) | (ch(sg) << 8) | ch(sb)
}

/// Premultiplied Porter-Duff SOURCE_OVER: `(color, a)` over premultiplied `dst` (0xAARRGGBB).
fn blend_over(dst: u32, color: COLORREF, a: f32) -> u32 {
    let sa = a.clamp(0.0, 1.0);
    let inv = 1.0 - sa;
    let da = ((dst >> 24) & 0xff) as f32 / 255.0;
    let dr = ((dst >> 16) & 0xff) as f32;
    let dg = ((dst >> 8) & 0xff) as f32;
    let db = (dst & 0xff) as f32;
    let c = color.0;
    let sr = (c & 0xff) as f32;
    let sg = ((c >> 8) & 0xff) as f32;
    let sb = ((c >> 16) & 0xff) as f32;
    let oa = (sa + da * inv).clamp(0.0, 1.0);
    let oa255 = (oa * 255.0).round();
    let ch = |s: f32, d: f32| (s * sa + d * inv).clamp(0.0, oa255).round() as u32;
    ((oa255 as u32) << 24) | (ch(sr, dr) << 16) | (ch(sg, dg) << 8) | ch(sb, db)
}

/// `color` over the buffer pixel `dst` (0x00RRGGBB) with opacity `a`.
fn blend(dst: u32, color: COLORREF, a: f32) -> u32 {
    let c = color.0;
    let src = [c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff];
    let old = [(dst >> 16) & 0xff, (dst >> 8) & 0xff, dst & 0xff];
    let mix = |s: u32, d: u32| (d as f32 + (s as f32 - d as f32) * a).round() as u32;
    (mix(src[0], old[0]) << 16) | (mix(src[1], old[1]) << 8) | mix(src[2], old[2])
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            let s = self.size;
            if let Some((_, _, win)) = &self.paint {
                let _ = GdiFlush();
                let _ = BitBlt(*win, 0, 0, s.right, s.bottom, Some(self.dc), 0, 0, SRCCOPY);
            }
            SelectObject(self.dc, self.old_bmp);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
            for f in self.fonts.drain(..) {
                let _ = DeleteObject(HGDIOBJ(f.0));
            }
            if let Some((hwnd, ps, _)) = &self.paint {
                let _ = EndPaint(*hwnd, ps);
            }
        }
    }
}
