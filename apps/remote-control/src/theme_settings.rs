//! Persisted appearance fields remain round-trippable without any window code.
/// UI appearance preference (auto follows Windows' app theme).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemePref {
    #[default]
    Auto,
    Light,
    Dark,
}

impl ThemePref {
    pub fn as_str(self) -> &'static str {
        match self {
            ThemePref::Auto => "auto",
            ThemePref::Light => "light",
            ThemePref::Dark => "dark",
        }
    }

    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "light" => ThemePref::Light,
            "dark" => ThemePref::Dark,
            _ => ThemePref::Auto,
        }
    }
}

/// Background ambient light geometry rendered by the lobby's D3D11 pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ThemeStyle {
    #[default]
    Glow,
    Aurora,
    Beam,
}

impl ThemeStyle {
    pub const fn as_str(self) -> &'static str {
        match self {
            ThemeStyle::Glow => "glow",
            ThemeStyle::Aurora => "aurora",
            ThemeStyle::Beam => "beam",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "glow" => Some(ThemeStyle::Glow),
            "aurora" => Some(ThemeStyle::Aurora),
            "beam" => Some(ThemeStyle::Beam),
            _ => None,
        }
    }
}

/// Five orthogonal perceptual axes + light style driving OKLCH theme derivation
/// and the lobby's static/24fps D3D11 ambient background pass.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThemeAxes {
    /// OKLCH primary hue in degrees (`0..360`).
    pub hue: u16,
    /// Secondary/tertiary hue spread (`0..=100`, mono -> dual/aurora).
    pub harmony: u8,
    /// Tint & foreground accent intensity (`0..=100`, `0` = neutral colorless glass).
    pub vivid: u8,
    /// Ambient light origin angle in degrees (`0..360`).
    pub angle: u16,
    /// Background drift speed (`0..=100`, `0` = fully static 0% idle wake).
    pub motion: u8,
    pub style: ThemeStyle,
}

impl ThemeAxes {
    /// Default Glacier Blue preset matching the app icon and classic blue tone.
    pub const DEFAULT: Self = Self {
        hue: 245,
        harmony: 26,
        vivid: 58,
        angle: 315,
        motion: 25,
        style: ThemeStyle::Glow,
    };

    pub const fn clamped(self) -> Self {
        Self {
            hue: self.hue % 360,
            harmony: if self.harmony > 100 { 100 } else { self.harmony },
            vivid: if self.vivid > 100 { 100 } else { self.vivid },
            angle: self.angle % 360,
            motion: if self.motion > 100 { 100 } else { self.motion },
            style: self.style,
        }
    }

    pub fn as_str(self) -> String {
        let a = self.clamped();
        format!("{},{},{},{},{},{}", a.hue, a.harmony, a.vivid, a.angle, a.motion, a.style.as_str())
    }

    /// Parses either `245,26,58,315,25,glow` or `rc-theme:245,26,58,315,25,glow`.
    pub fn parse(s: &str) -> Option<Self> {
        let trimmed = s.trim();
        let body = trimmed
            .strip_prefix("rc-theme:")
            .or_else(|| trimmed.strip_prefix("RC-THEME:"))
            .unwrap_or(trimmed)
            .trim();
        let mut parts = body.split(',');
        let hue = parts.next()?.trim().parse::<u16>().ok()?;
        let harmony = parts.next()?.trim().parse::<u8>().ok()?;
        let vivid = parts.next()?.trim().parse::<u8>().ok()?;
        let angle = parts.next()?.trim().parse::<u16>().ok()?;
        let motion = parts.next()?.trim().parse::<u8>().ok()?;
        let style = ThemeStyle::parse(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Self { hue, harmony, vivid, angle, motion, style }.clamped())
    }
}

impl Default for ThemeAxes {
    fn default() -> Self {
        Self::DEFAULT
    }
}
