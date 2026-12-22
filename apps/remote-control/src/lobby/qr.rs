//! ISO/IEC 18004 QR Code encoder (Byte mode, ECC Level M, Versions 1–40)
//! plus crisp rounded-module rendering for the lobby popover and clipboard export.

use crate::clipboard::Image;

/// Encoded QR code matrix (`size × size`, `true` = dark module).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QrCode {
    pub version: u8,
    pub size: usize,
    modules: Vec<bool>,
}

impl QrCode {
    /// Encodes arbitrary UTF-8/byte text into the smallest ISO/IEC 18004 QR code
    /// at Error Correction Level M (15% recovery, Versions 1..=40).
    pub fn encode(text: &str) -> Option<Self> {
        Self::encode_bytes(text.as_bytes())
    }

    pub fn encode_bytes(data: &[u8]) -> Option<Self> {
        let (version, data_cw_cap) = pick_version_m(data.len())?;
        let size = (version as usize) * 4 + 17;

        // 1. Build Byte-mode bit stream: mode (0100) + char count (8 or 16 bits) + data + terminator + pad.
        let mut bits = BitBuf::new(data_cw_cap * 8);
        bits.push(0b0100, 4);
        let len_bits = if version <= 9 { 8 } else { 16 };
        bits.push(data.len() as u32, len_bits);
        for &b in data {
            bits.push(b as u32, 8);
        }
        let max_bits = data_cw_cap * 8;
        let term = (max_bits - bits.len).min(4);
        bits.push(0, term);
        while bits.len % 8 != 0 {
            bits.push(0, 1);
        }
        let mut pad_idx = 0usize;
        const PADS: [u32; 2] = [0xEC, 0x11];
        while bits.len < max_bits {
            bits.push(PADS[pad_idx], 8);
            pad_idx ^= 1;
        }
        debug_assert_eq!(bits.bytes.len(), data_cw_cap);

        // 2. Split into Reed-Solomon blocks and interleave data + ECC codewords.
        let codewords = add_ecc_and_interleave(version, &bits.bytes);

        // 3. Lay out function patterns + data modules.
        let mut base = vec![false; size * size];
        let mut is_fn = vec![false; size * size];
        draw_function_patterns(version, size, &mut base, &mut is_fn);
        draw_codewords(size, &codewords, &mut base, &is_fn);

        // 4. Evaluate all 8 masks with ISO/IEC 18004 penalty rules and pick lowest penalty.
        let mut best_pen = u32::MAX;
        let mut best_modules = Vec::new();
        for mask in 0u8..8 {
            let mut g = base.clone();
            apply_mask(size, mask, &mut g, &is_fn);
            draw_format_bits(size, mask, &mut g);
            let pen = penalty_score(size, &g);
            if pen < best_pen {
                best_pen = pen;
                best_modules = g;
            }
        }

        Some(Self { version, size, modules: best_modules })
    }

    #[inline]
    pub fn get(&self, row: usize, col: usize) -> bool {
        self.modules[row * self.size + col]
    }

    /// True if `(row, col)` lies inside one of the three 7×7 finder patterns.
    #[inline]
    pub fn is_finder(&self, row: usize, col: usize) -> bool {
        let n = self.size;
        (row < 7 && col < 7) || (row < 7 && col >= n - 7) || (row >= n - 7 && col < 7)
    }

    /// Renders a clean opaque white QR share card (`512 × 568` RGBA) with crisp
    /// rounded finders, subtly rounded modules, and a footer caption for clipboard copy.
    pub fn to_share_image(&self, caption: &str) -> Image {
        const W: usize = 512;
        const QR_H: usize = 512;
        const FOOT_H: usize = 56;
        const H: usize = QR_H + FOOT_H;
        const PAD_MODS: f32 = 3.0;

        let mut rgba = vec![0xFFu8; W * H * 4];
        let n = self.size as f32;
        let total = n + PAD_MODS * 2.0;
        let cell = (W as f32) / total;
        let fg: [f32; 3] = [0x14 as f32, 0x16 as f32, 0x1c as f32];

        // Paint a rounded rectangle with smooth anti-aliased edges onto `rgba`.
        let mut fill_rrect = |l: f32, t: f32, r: f32, b: f32, rad: f32, rgb: [f32; 3]| {
            let x0 = (l.floor() as isize - 1).clamp(0, W as isize - 1) as usize;
            let x1 = (r.ceil() as isize + 1).clamp(0, W as isize - 1) as usize;
            let y0 = (t.floor() as isize - 1).clamp(0, QR_H as isize - 1) as usize;
            let y1 = (b.ceil() as isize + 1).clamp(0, QR_H as isize - 1) as usize;
            let (cx, cy) = ((l + r) * 0.5, (t + b) * 0.5);
            let (hw, hh) = ((r - l) * 0.5, (b - t) * 0.5);
            let rad = rad.clamp(0.0, hw.min(hh));
            for y in y0..=y1 {
                let py = y as f32 + 0.5;
                let qy = (py - cy).abs() - (hh - rad);
                for x in x0..=x1 {
                    let px = x as f32 + 0.5;
                    let qx = (px - cx).abs() - (hw - rad);
                    let d = qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - rad;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    if cov > 0.0 {
                        let i = (y * W + x) * 4;
                        let inv = 1.0 - cov;
                        rgba[i] = (rgba[i] as f32 * inv + rgb[0] * cov).round() as u8;
                        rgba[i + 1] = (rgba[i + 1] as f32 * inv + rgb[1] * cov).round() as u8;
                        rgba[i + 2] = (rgba[i + 2] as f32 * inv + rgb[2] * cov).round() as u8;
                        rgba[i + 3] = 255;
                    }
                }
            }
        };

        // 1. Data & alignment modules (excluding finder patterns).
        // Keep inset tiny so dense QR versions remain effortless for cameras to read.
        let inset = if self.size <= 37 { 0.05 } else { 0.02 };
        let rad = if self.size <= 37 { cell * 0.22 } else { cell * 0.14 };
        for r in 0..self.size {
            for c in 0..self.size {
                if !self.get(r, c) || self.is_finder(r, c) {
                    continue;
                }
                let x = (c as f32 + PAD_MODS + inset) * cell;
                let y = (r as f32 + PAD_MODS + inset) * cell;
                let s = (1.0 - 2.0 * inset) * cell;
                fill_rrect(x, y, x + s, y + s, rad, fg);
            }
        }

        // 2. Three crisp rounded finder patterns (outer 7×7 ring + inner 3×3 core).
        let finders = [(0usize, 0usize), (0, self.size - 7), (self.size - 7, 0)];
        let bg = [255.0f32; 3];
        for (fr, fc) in finders {
            let x = (fc as f32 + PAD_MODS) * cell;
            let y = (fr as f32 + PAD_MODS) * cell;
            fill_rrect(x, y, x + 7.0 * cell, y + 7.0 * cell, 1.65 * cell, fg);
            fill_rrect(x + cell, y + cell, x + 6.0 * cell, y + 6.0 * cell, 0.95 * cell, bg);
            fill_rrect(x + 2.0 * cell, y + 2.0 * cell, x + 5.0 * cell, y + 5.0 * cell, 0.72 * cell, fg);
        }

        // 3. Footer caption via native Win32 GDI (sharp Chinese & English text, opaque white card).
        draw_footer_caption(&mut rgba, W, QR_H, FOOT_H, caption);

        Image { width: W as u32, height: H as u32, rgba }
    }
}

/// Renders centered footer text into the bottom `foot_h` band of an opaque white RGBA buffer.
#[cfg(windows)]
fn draw_footer_caption(rgba: &mut [u8], w: usize, qr_h: usize, foot_h: usize, caption: &str) {
    use windows::{
        Win32::{
            Foundation::{COLORREF, RECT},
            Graphics::Gdi::{
                ANTIALIASED_QUALITY, BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CLIP_DEFAULT_PRECIS, CreateCompatibleDC,
                CreateDIBSection, CreateFontW, DEFAULT_CHARSET, DIB_RGB_COLORS, DT_CENTER, DT_NOPREFIX, DT_SINGLELINE,
                DT_VCENTER, DeleteDC, DeleteObject, DrawTextW, GdiFlush, HGDIOBJ, OUT_DEFAULT_PRECIS, SelectObject,
                SetBkMode, SetTextColor, TRANSPARENT,
            },
        },
        core::w,
    };
    unsafe {
        let dc = CreateCompatibleDC(None);
        if dc.is_invalid() {
            return;
        }
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w as i32,
                biHeight: -(foot_h as i32), // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let Ok(bmp) = CreateDIBSection(Some(dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) else {
            let _ = DeleteDC(dc);
            return;
        };
        if bits.is_null() {
            let _ = DeleteObject(HGDIOBJ(bmp.0));
            let _ = DeleteDC(dc);
            return;
        }
        let pixels = std::slice::from_raw_parts_mut(bits as *mut u8, w * foot_h * 4);
        pixels.fill(0xFF);

        let old_bmp = SelectObject(dc, HGDIOBJ(bmp.0));
        let font = CreateFontW(
            -20,
            0,
            0,
            0,
            600,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            w!("Microsoft YaHei UI"),
        );
        let old_font = if !font.is_invalid() { Some(SelectObject(dc, HGDIOBJ(font.0))) } else { None };
        SetBkMode(dc, TRANSPARENT);
        // `#5c6170` in Win32 COLORREF (0x00BBGGRR)
        SetTextColor(dc, COLORREF(0x0070_615c));
        let mut wide: Vec<u16> = caption.encode_utf16().collect();
        let mut r = RECT { left: 16, top: 0, right: w as i32 - 16, bottom: foot_h as i32 - 8 };
        DrawTextW(dc, &mut wide, &mut r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX);
        let _ = GdiFlush();

        for y in 0..foot_h {
            for x in 0..w {
                let s = (y * w + x) * 4;
                let d = ((qr_h + y) * w + x) * 4;
                rgba[d] = pixels[s + 2];
                rgba[d + 1] = pixels[s + 1];
                rgba[d + 2] = pixels[s];
                rgba[d + 3] = 255;
            }
        }

        if let Some(prev) = old_font {
            SelectObject(dc, prev);
            let _ = DeleteObject(HGDIOBJ(font.0));
        }
        SelectObject(dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(dc);
    }
}

/// macOS: the same caption with CoreText (PingFang, `#5c6170`).
#[cfg(not(windows))]
fn draw_footer_caption(rgba: &mut [u8], w: usize, qr_h: usize, foot_h: usize, caption: &str) {
    let start = qr_h * w * 4;
    let Some(band) = rgba.get_mut(start..start + foot_h * w * 4) else { return };
    for px in band.chunks_exact_mut(4) {
        px.copy_from_slice(&[0xFF, 0xFF, 0xFF, 0xFF]);
    }
    crate::macsys::draw_text_line(band, w, foot_h, 8, caption, 20.0, true, (0x5c, 0x61, 0x70));
}

// =========================================================================
// ISO/IEC 18004 tables and encoding primitives (ECC Level M, Versions 1–40)
// =========================================================================

/// Error correction codewords per RS block at Level M (index = version 1..=40).
const ECC_CW_PER_BLOCK_M: [usize; 41] = [
    0,
    10, 16, 26, 18, 24, 16, 18, 22, 22, 26,
    30, 22, 22, 24, 24, 28, 28, 26, 26, 26,
    26, 28, 28, 28, 28, 28, 28, 28, 28, 28,
    28, 28, 28, 28, 28, 28, 28, 28, 28, 28,
];

/// Total number of RS blocks at Level M (index = version 1..=40).
const NUM_ECC_BLOCKS_M: [usize; 41] = [
    0,
    1, 1, 1, 2, 2, 4, 4, 4, 5, 5,
    5, 8, 9, 9, 10, 10, 11, 13, 14, 16,
    17, 17, 18, 20, 21, 23, 25, 26, 28, 29,
    31, 33, 35, 37, 38, 40, 43, 45, 47, 49,
];

/// Total number of raw data+ECC modules (before dividing by 8) for version `v`.
fn num_raw_data_modules(v: u8) -> usize {
    let v = v as usize;
    let mut result = (16 * v + 128) * v + 64;
    if v >= 2 {
        let num_align = v / 7 + 2;
        result -= (25 * num_align - 10) * num_align - 55;
        if v >= 7 {
            result -= 36;
        }
    }
    result
}

/// Data codeword capacity (bytes of payload + header) at Level M for version `v`.
fn data_codewords_m(v: u8) -> usize {
    let total_cw = num_raw_data_modules(v) / 8;
    total_cw - ECC_CW_PER_BLOCK_M[v as usize] * NUM_ECC_BLOCKS_M[v as usize]
}

/// Picks the smallest version 1..=40 at Level M able to hold `byte_len` bytes in Byte mode.
fn pick_version_m(byte_len: usize) -> Option<(u8, usize)> {
    for v in 1u8..=40 {
        let cap_cw = data_codewords_m(v);
        let header_bits = 4 + if v <= 9 { 8 } else { 16 };
        if header_bits + byte_len * 8 <= cap_cw * 8 {
            return Some((v, cap_cw));
        }
    }
    None
}

/// Alignment pattern center coordinates for version `v` (ISO/IEC 18004 Annex E).
fn alignment_positions(v: u8) -> Vec<usize> {
    if v == 1 {
        return Vec::new();
    }
    let v = v as usize;
    let num_align = v / 7 + 2;
    let step = if v == 32 {
        26
    } else {
        ((v * 4 + num_align * 2 + 1) / (num_align * 2 - 2)) * 2
    };
    let mut pos = Vec::with_capacity(num_align);
    pos.push(6);
    let last = v * 4 + 10;
    for i in (0..num_align - 1).rev() {
        pos.push(last - i * step);
    }
    pos
}

struct BitBuf {
    bytes: Vec<u8>,
    len: usize,
}

impl BitBuf {
    fn new(cap_bits: usize) -> Self {
        Self { bytes: Vec::with_capacity(cap_bits.div_ceil(8)), len: 0 }
    }

    fn push(&mut self, val: u32, count: usize) {
        for i in (0..count).rev() {
            let bit = ((val >> i) & 1) as u8;
            if self.len % 8 == 0 {
                self.bytes.push(0);
            }
            let idx = self.len / 8;
            let shift = 7 - (self.len % 8);
            self.bytes[idx] |= bit << shift;
            self.len += 1;
        }
    }
}

/// GF(256) multiplication modulo primitive polynomial `x^8 + x^4 + x^3 + x^2 + 1` (`0x11D`).
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut p = 0u8;
    for _ in 0..8 {
        if (b & 1) != 0 {
            p ^= a;
        }
        let hi = a & 0x80;
        a <<= 1;
        if hi != 0 {
            a ^= 0x1D;
        }
        b >>= 1;
    }
    p
}

/// Reed-Solomon generator polynomial coefficients (without leading 1) of degree `deg`.
fn rs_generator(deg: usize) -> Vec<u8> {
    let mut poly = vec![0u8; deg];
    poly[deg - 1] = 1;
    let mut root = 1u8;
    for _ in 0..deg {
        for j in 0..deg {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < deg {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 0x02);
    }
    poly
}

fn rs_remainder(data: &[u8], poly: &[u8]) -> Vec<u8> {
    let deg = poly.len();
    let mut rem = vec![0u8; deg];
    for &b in data {
        let factor = b ^ rem[0];
        rem.rotate_left(1);
        rem[deg - 1] = 0;
        for j in 0..deg {
            rem[j] ^= gf_mul(poly[j], factor);
        }
    }
    rem
}

fn add_ecc_and_interleave(v: u8, data: &[u8]) -> Vec<u8> {
    let num_blocks = NUM_ECC_BLOCKS_M[v as usize];
    let ecc_len = ECC_CW_PER_BLOCK_M[v as usize];
    let raw_cw = num_raw_data_modules(v) / 8;
    let num_short_blocks = num_blocks - (raw_cw % num_blocks);
    let short_block_len = raw_cw / num_blocks;
    let short_data_len = short_block_len - ecc_len;

    let poly = rs_generator(ecc_len);
    let mut blocks: Vec<(Vec<u8>, Vec<u8>)> = Vec::with_capacity(num_blocks);
    let mut offset = 0usize;
    for i in 0..num_blocks {
        let dlen = short_data_len + usize::from(i >= num_short_blocks);
        let d = data[offset..offset + dlen].to_vec();
        offset += dlen;
        let ec = rs_remainder(&d, &poly);
        blocks.push((d, ec));
    }
    debug_assert_eq!(offset, data.len());

    let max_data_len = short_data_len + usize::from(num_short_blocks < num_blocks);
    let mut out = Vec::with_capacity(raw_cw);
    for i in 0..max_data_len {
        for (d, _) in &blocks {
            if i < d.len() {
                out.push(d[i]);
            }
        }
    }
    for i in 0..ecc_len {
        for (_, ec) in &blocks {
            out.push(ec[i]);
        }
    }
    debug_assert_eq!(out.len(), raw_cw);
    out
}

fn draw_function_patterns(v: u8, n: usize, g: &mut [bool], is_fn: &mut [bool]) {
    let mut set = |r: usize, c: usize, dark: bool| {
        g[r * n + c] = dark;
        is_fn[r * n + c] = true;
    };

    // Timing patterns.
    for i in 0..n {
        set(6, i, i % 2 == 0);
        set(i, 6, i % 2 == 0);
    }

    // Three finder patterns + 1-module white separators.
    let finders = [(3isize, 3isize), (3, n as isize - 4), (n as isize - 4, 3)];
    for (cr, cc) in finders {
        for dr in -4isize..=4 {
            for dc in -4isize..=4 {
                let (r, c) = (cr + dr, cc + dc);
                if r >= 0 && r < n as isize && c >= 0 && c < n as isize {
                    let dist = dr.abs().max(dc.abs());
                    set(r as usize, c as usize, dist != 2 && dist != 4);
                }
            }
        }
    }

    // Alignment patterns.
    let align = alignment_positions(v);
    let m = align.len();
    for (i, &r) in align.iter().enumerate() {
        for (j, &c) in align.iter().enumerate() {
            if (i == 0 && j == 0) || (i == 0 && j == m - 1) || (i == m - 1 && j == 0) {
                continue;
            }
            for dr in -2isize..=2 {
                for dc in -2isize..=2 {
                    let dist = dr.abs().max(dc.abs());
                    set((r as isize + dr) as usize, (c as isize + dc) as usize, dist != 1);
                }
            }
        }
    }

    // Reserve format information areas (values filled per mask later) + dark module.
    for i in 0..=8 {
        if i != 6 {
            set(8, i, false);
            set(i, 8, false);
        }
    }
    for i in 0..8 {
        set(8, n - 1 - i, false);
        set(n - 1 - i, 8, false);
    }
    set(n - 8, 8, true);

    // Version information blocks for Version 7+.
    if v >= 7 {
        let mut rem = v as u32;
        for _ in 0..12 {
            rem = (rem << 1) ^ ((rem >> 11) * 0x1F25);
        }
        let bits = ((v as u32) << 12) | rem;
        for i in 0..18 {
            let dark = ((bits >> i) & 1) != 0;
            let a = n - 11 + (i % 3);
            let b = i / 3;
            set(b, a, dark);
            set(a, b, dark);
        }
    }
}

fn draw_codewords(n: usize, codewords: &[u8], g: &mut [bool], is_fn: &[bool]) {
    let mut bit_idx = 0usize;
    let total_bits = codewords.len() * 8;
    let mut right = n as isize - 1;
    let mut upward = true;
    while right >= 1 {
        if right == 6 {
            right -= 1;
        }
        for i in 0..n {
            let r = if upward { n - 1 - i } else { i };
            for dx in 0..2 {
                let c = (right - dx) as usize;
                let idx = r * n + c;
                if !is_fn[idx] {
                    let dark = if bit_idx < total_bits {
                        ((codewords[bit_idx >> 3] >> (7 - (bit_idx & 7))) & 1) != 0
                    } else {
                        false
                    };
                    g[idx] = dark;
                    bit_idx += 1;
                }
            }
        }
        upward = !upward;
        right -= 2;
    }
}

fn apply_mask(n: usize, mask: u8, g: &mut [bool], is_fn: &[bool]) {
    for r in 0..n {
        for c in 0..n {
            let idx = r * n + c;
            if is_fn[idx] {
                continue;
            }
            let invert = match mask {
                0 => (r + c) % 2 == 0,
                1 => r % 2 == 0,
                2 => c % 3 == 0,
                3 => (r + c) % 3 == 0,
                4 => (r / 2 + c / 3) % 2 == 0,
                5 => (r * c) % 2 + (r * c) % 3 == 0,
                6 => ((r * c) % 2 + (r * c) % 3) % 2 == 0,
                7 => ((r + c) % 2 + (r * c) % 3) % 2 == 0,
                _ => false,
            };
            if invert {
                g[idx] = !g[idx];
            }
        }
    }
}

fn format_bits_m(mask: u8) -> u32 {
    // ECC Level M format indicator is 0b00.
    let data = mask as u32;
    let mut rem = data;
    for _ in 0..10 {
        rem = (rem << 1) ^ ((rem >> 9) * 0x537);
    }
    ((data << 10) | rem) ^ 0x5412
}

fn draw_format_bits(n: usize, mask: u8, g: &mut [bool]) {
    let bits = format_bits_m(mask);
    // Copy 1: around top-left finder pattern (bit 14 -> bit 0).
    let c1: [(usize, usize); 15] = [
        (8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8),
        (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8),
    ];
    // Copy 2: bottom-left vertical + top-right horizontal (bit 14 -> bit 0).
    let c2: [(usize, usize); 15] = [
        (n - 1, 8), (n - 2, 8), (n - 3, 8), (n - 4, 8), (n - 5, 8), (n - 6, 8), (n - 7, 8),
        (8, n - 8), (8, n - 7), (8, n - 6), (8, n - 5), (8, n - 4), (8, n - 3), (8, n - 2), (8, n - 1),
    ];
    for i in 0..15 {
        let dark = ((bits >> (14 - i)) & 1) != 0;
        let (r1, col1) = c1[i];
        let (r2, col2) = c2[i];
        g[r1 * n + col1] = dark;
        g[r2 * n + col2] = dark;
    }
}

/// ISO/IEC 18004 Section 7.8.3.1 mask evaluation penalty score.
fn penalty_score(n: usize, g: &[bool]) -> u32 {
    let mut pen = 0u32;

    // Rule 1 & Rule 3 along rows and columns.
    for r in 0..n {
        let mut run_col = g[r * n];
        let mut run_len = 1u32;
        let mut finder_bits = 0u32;
        for c in 0..n {
            let v = g[r * n + c];
            if c > 0 {
                if v == run_col {
                    run_len += 1;
                    if run_len == 5 {
                        pen += 3;
                    } else if run_len > 5 {
                        pen += 1;
                    }
                } else {
                    run_col = v;
                    run_len = 1;
                }
            }
            finder_bits = ((finder_bits << 1) | u32::from(v)) & 0x7FF;
            if c >= 10 && (finder_bits == 0b10111010000 || finder_bits == 0b00001011101) {
                pen += 40;
            }
        }
    }
    for c in 0..n {
        let mut run_col = g[c];
        let mut run_len = 1u32;
        let mut finder_bits = 0u32;
        for r in 0..n {
            let v = g[r * n + c];
            if r > 0 {
                if v == run_col {
                    run_len += 1;
                    if run_len == 5 {
                        pen += 3;
                    } else if run_len > 5 {
                        pen += 1;
                    }
                } else {
                    run_col = v;
                    run_len = 1;
                }
            }
            finder_bits = ((finder_bits << 1) | u32::from(v)) & 0x7FF;
            if r >= 10 && (finder_bits == 0b10111010000 || finder_bits == 0b00001011101) {
                pen += 40;
            }
        }
    }

    // Rule 2: 2×2 blocks of same color.
    let mut dark = 0usize;
    for r in 0..n {
        for c in 0..n {
            let v = g[r * n + c];
            if v {
                dark += 1;
            }
            if r + 1 < n
                && c + 1 < n
                && v == g[r * n + c + 1]
                && v == g[(r + 1) * n + c]
                && v == g[(r + 1) * n + c + 1]
            {
                pen += 3;
            }
        }
    }

    // Rule 4: balance of dark and light modules.
    let total = n * n;
    let k = ((dark * 20).abs_diff(total * 10)) / total;
    pen += (k as u32) * 10;
    pen
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent decoder that reads format info, unmasks, de-interleaves, verifies
    /// every Reed-Solomon syndrome is zero, and recovers the exact UTF-8 payload.
    fn decode_and_verify(qr: &QrCode) -> String {
        let n = qr.size;
        assert_eq!(n, qr.version as usize * 4 + 17);
        assert!(qr.get(n - 8, 8), "dark module must be set");

        // Verify both format copies match and extract mask.
        let c1: [(usize, usize); 15] = [
            (8, 0), (8, 1), (8, 2), (8, 3), (8, 4), (8, 5), (8, 7), (8, 8),
            (7, 8), (5, 8), (4, 8), (3, 8), (2, 8), (1, 8), (0, 8),
        ];
        let c2: [(usize, usize); 15] = [
            (n - 1, 8), (n - 2, 8), (n - 3, 8), (n - 4, 8), (n - 5, 8), (n - 6, 8), (n - 7, 8),
            (8, n - 8), (8, n - 7), (8, n - 6), (8, n - 5), (8, n - 4), (8, n - 3), (8, n - 2), (8, n - 1),
        ];
        let mut f1 = 0u32;
        let mut f2 = 0u32;
        for i in 0..15 {
            f1 = (f1 << 1) | u32::from(qr.get(c1[i].0, c1[i].1));
            f2 = (f2 << 1) | u32::from(qr.get(c2[i].0, c2[i].1));
        }
        assert_eq!(f1, f2, "both format copies must match");
        let raw_fmt = f1 ^ 0x5412;
        let ecc_ind = (raw_fmt >> 13) & 0b11;
        let mask = ((raw_fmt >> 10) & 0b111) as u8;
        assert_eq!(ecc_ind, 0b00, "ECC level must be M (00)");
        assert_eq!(f1, format_bits_m(mask), "format BCH check");

        // Verify version info blocks if version >= 7.
        if qr.version >= 7 {
            let mut v1 = 0u32;
            let mut v2 = 0u32;
            for i in 0..18 {
                let a = n - 11 + (i % 3);
                let b = i / 3;
                v1 |= u32::from(qr.get(b, a)) << i;
                v2 |= u32::from(qr.get(a, b)) << i;
            }
            assert_eq!(v1, v2, "both version copies must match");
            assert_eq!(v1 >> 12, qr.version as u32);
            if qr.version == 7 {
                assert_eq!(v1, 0x07C94);
            }
        }

        // Rebuild function mask, unmask, and read raw codewords.
        let mut dummy = vec![false; n * n];
        let mut is_fn = vec![false; n * n];
        draw_function_patterns(qr.version, n, &mut dummy, &mut is_fn);
        let mut unmasked = qr.modules.clone();
        apply_mask(n, mask, &mut unmasked, &is_fn);

        let mut bits = Vec::new();
        let mut right = n as isize - 1;
        let mut upward = true;
        while right >= 1 {
            if right == 6 {
                right -= 1;
            }
            for i in 0..n {
                let r = if upward { n - 1 - i } else { i };
                for dx in 0..2 {
                    let c = (right - dx) as usize;
                    if !is_fn[r * n + c] {
                        bits.push(unmasked[r * n + c]);
                    }
                }
            }
            upward = !upward;
            right -= 2;
        }
        let raw_cw = num_raw_data_modules(qr.version) / 8;
        assert_eq!(bits.len(), num_raw_data_modules(qr.version));
        let mut cws = Vec::with_capacity(raw_cw);
        for i in 0..raw_cw {
            let mut b = 0u8;
            for k in 0..8 {
                b = (b << 1) | u8::from(bits[i * 8 + k]);
            }
            cws.push(b);
        }

        // De-interleave blocks and verify every RS syndrome is 0.
        let num_blocks = NUM_ECC_BLOCKS_M[qr.version as usize];
        let ecc_len = ECC_CW_PER_BLOCK_M[qr.version as usize];
        let num_short = num_blocks - (raw_cw % num_blocks);
        let short_data = raw_cw / num_blocks - ecc_len;
        let mut data_blocks: Vec<Vec<u8>> = (0..num_blocks)
            .map(|i| Vec::with_capacity(short_data + usize::from(i >= num_short)))
            .collect();
        let mut pos = 0usize;
        for col in 0..(short_data + usize::from(num_short < num_blocks)) {
            for (bi, blk) in data_blocks.iter_mut().enumerate() {
                if col < short_data || bi >= num_short {
                    blk.push(cws[pos]);
                    pos += 1;
                }
            }
        }
        let mut ecc_blocks: Vec<Vec<u8>> = (0..num_blocks).map(|_| Vec::with_capacity(ecc_len)).collect();
        for _ in 0..ecc_len {
            for blk in &mut ecc_blocks {
                blk.push(cws[pos]);
                pos += 1;
            }
        }
        assert_eq!(pos, raw_cw);

        // Evaluate polynomial at α^0 .. α^(ecc_len - 1): every syndrome must be 0.
        let mut stream = Vec::new();
        for (d, ec) in data_blocks.iter().zip(ecc_blocks.iter()) {
            let mut root = 1u8;
            for s_idx in 0..ecc_len {
                let mut acc = 0u8;
                for &byte in d.iter().chain(ec.iter()) {
                    acc = gf_mul(acc, root) ^ byte;
                }
                assert_eq!(acc, 0, "RS syndrome {s_idx} non-zero for version {}", qr.version);
                root = gf_mul(root, 0x02);
            }
            stream.extend_from_slice(d);
        }

        // Parse Byte mode header + payload.
        let read_bits = |offset: &mut usize, count: usize| -> u32 {
            let mut v = 0u32;
            for _ in 0..count {
                let b = (stream[*offset >> 3] >> (7 - (*offset & 7))) & 1;
                v = (v << 1) | b as u32;
                *offset += 1;
            }
            v
        };
        let mut off = 0usize;
        assert_eq!(read_bits(&mut off, 4), 0b0100, "byte mode indicator");
        let len_bits = if qr.version <= 9 { 8 } else { 16 };
        let len = read_bits(&mut off, len_bits) as usize;
        let mut payload = Vec::with_capacity(len);
        for _ in 0..len {
            payload.push(read_bits(&mut off, 8) as u8);
        }
        String::from_utf8(payload).unwrap()
    }

    #[test]
    fn raw_module_counts_match_grid_geometry_for_all_40_versions() {
        for v in 1u8..=40 {
            let n = v as usize * 4 + 17;
            let mut g = vec![false; n * n];
            let mut is_fn = vec![false; n * n];
            draw_function_patterns(v, n, &mut g, &mut is_fn);
            let free = is_fn.iter().filter(|&&f| !f).count();
            assert_eq!(free, num_raw_data_modules(v), "module count mismatch at version {v}");
            assert!(data_codewords_m(v) > 0, "positive capacity at version {v}");
        }
    }

    #[test]
    fn round_trips_across_short_medium_and_long_connection_codes() {
        use rc_ident::{SecretKey, conn_code::{ConnCode, Find}};

        let samples = vec![
            "Hello, world!".to_string(), // v1
            "rc1q8zk3vd6n2w4h7p9xj5c9t4m8r6a2L".to_string(), // v3
            ConnCode {
                device: SecretKey::from_bytes(&[9; 32]).public(),
                token: [1, 2, 3, 4, 5, 6, 7, 8],
                find: Find::Public(3),
                addrs: vec!["192.168.1.42:51420".parse().unwrap()],
            }
            .encode(), // ~v4-v5
            ConnCode {
                device: SecretKey::from_bytes(&[7; 32]).public(),
                token: [0x8c, 0x1f, 0x2a, 0x9d, 0x03, 0xb4, 0x7e, 0x65],
                find: Find::Relay(vec![
                    "https://relay-a.example.com:7843".parse().unwrap(),
                    "https://[2001:db8::7]:7843".parse().unwrap(),
                ]),
                addrs: vec![
                    "[2001:db8::1]:51420".parse().unwrap(),
                    "192.168.1.19:51420".parse().unwrap(),
                    "198.51.100.10:51420".parse().unwrap(),
                ],
            }
            .encode(), // v7+ (exercises version info & multi-block RS)
            "rc1".to_string() + &"A".repeat(260), // v12+ (exercises 16-bit byte length & 8 RS blocks)
        ];

        for s in samples {
            let qr = QrCode::encode(&s).expect("QR encode");
            let decoded = decode_and_verify(&qr);
            assert_eq!(decoded, s, "round-trip failed for len={} (v{})", s.len(), qr.version);
        }
    }

    #[test]
    fn share_image_has_valid_dimensions_quiet_zone_and_opaque_pixels() {
        let qr = QrCode::encode("rc1q8zk3vd6n2w4h7p9xj5c9t4m8r6a2L").unwrap();
        let img = qr.to_share_image("Remote Control · 扫码连接");
        assert_eq!((img.width, img.height), (512, 568));
        assert_eq!(img.rgba.len(), 512 * 568 * 4);
        // Corners must be pure opaque white quiet zone.
        assert_eq!(&img.rgba[0..4], &[255, 255, 255, 255]);
        assert!(img.rgba.chunks_exact(4).all(|px| px[3] == 255));
        // Must contain dark QR modules as well as white background.
        assert!(img.rgba.chunks_exact(4).any(|px| px[0] < 40 && px[1] < 40 && px[2] < 40));
        if let Ok(path) = std::env::var("RC_DUMP_QR_PNG") {
            std::fs::write(path, crate::clipboard::png_encode(&img).unwrap()).unwrap();
        }
    }
}
