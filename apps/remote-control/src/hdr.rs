//! Display HDR state detection (Windows DisplayConfig) and the scRGB -> SDR
//! sRGB tone map the host's shaders share.

use std::mem::size_of;

use windows::{
    Win32::{
        Devices::Display::{
            DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO, DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO,
            DISPLAYCONFIG_SDR_WHITE_LEVEL, DisplayConfigGetDeviceInfo,
        },
        Foundation::ERROR_SUCCESS,
        Graphics::Dxgi::{Common::DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020, IDXGIOutput1, IDXGIOutput6},
    },
    core::Interface,
};

/// HLSL `hdr_to_srgb(c, inv_sdr_white)`: scRGB (`1.0 = 80 nits`) to SDR sRGB,
/// for `concat!` into the shaders of `nv12.rs` and `yuv444.rs`, so both use
/// this one copy. `inv_sdr_white` (`DisplayHdrInfo::inv_sdr_white`) brings
/// the desktop's SDR white to 1.0; luminance up to 0.85 passes unchanged,
/// highlights above it roll off smoothly towards 1.0, then the sRGB curve.
macro_rules! hdr_to_srgb_hlsl {
    () => {
        r#"
float3 hdr_to_srgb(float3 c, float inv_sdr_white) {
    c = max(c, 0.0) * inv_sdr_white;
    float l = dot(c, float3(0.2126, 0.7152, 0.0722));
    if (l > 0.85) {
        float over = l - 0.85;
        float l_new = 0.85 + 0.15 * (over / (over + 0.15));
        c *= (l_new / l);
    }
    c = saturate(c);
    float3 lo = c * 12.92;
    float3 hi = 1.055 * pow(max(c, 0.0031308), 1.0 / 2.4) - 0.055;
    return lerp(lo, hi, step(0.0031308, c));
}
"#
    };
}
pub(crate) use hdr_to_srgb_hlsl;

/// Per-display HDR state and SDR white-level scale in scRGB units (`1.0 = 80 nits`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DisplayHdrInfo {
    /// Whether Windows Advanced Color / HDR is enabled on the display.
    pub hdr_enabled: bool,
    /// Windows "SDR content brightness" slider in scRGB units (`1.0 = 80 nits`,
    /// e.g. `2.5` for 200 nits). Defaults to `1.0` when SDR or unavailable.
    pub sdr_white_scale: f32,
}

impl DisplayHdrInfo {
    /// Default SDR display description (`hdr_enabled = false`, `sdr_white_scale = 1.0`).
    pub fn sdr() -> Self {
        Self {
            hdr_enabled: false,
            sdr_white_scale: 1.0,
        }
    }

    /// Reciprocal of `sdr_white_scale`, clamped safely to `[40 nits, 1000 nits]`
    /// (`[0.5, 12.5]` in scRGB units) so corrupt driver values cannot divide by
    /// zero or blow up.
    pub fn inv_sdr_white(&self) -> f32 {
        let clamped = if self.sdr_white_scale.is_finite() {
            self.sdr_white_scale.clamp(0.5, 12.5)
        } else {
            1.0
        };
        1.0 / clamped
    }
}

/// Query Windows DisplayConfig for the HDR status and SDR white level of the
/// active display matching `device_name` (e.g. `\\.\DISPLAY1`), which `output` drives.
///
/// Never panics; returns [`DisplayHdrInfo::sdr()`] if any Win32 call fails or
/// no active path matches `device_name`.
pub fn query_display_hdr(device_name: &str, output: &IDXGIOutput1) -> DisplayHdrInfo {
    // HDR only when the desktop goes out as HDR10: Windows 11 Auto Color
    // Management sets `advancedColorEnabled` (below) on SDR displays too.
    let hdr10 = unsafe { output.cast::<IDXGIOutput6>().and_then(|o| o.GetDesc1()) }
        .is_ok_and(|d| d.ColorSpace == DXGI_COLOR_SPACE_RGB_FULL_G2084_NONE_P2020);
    if !hdr10 {
        return DisplayHdrInfo::sdr();
    }
    let Ok((paths, _)) = crate::ccd::query_active_config() else {
        return DisplayHdrInfo::sdr();
    };

    for path in &paths {
        if !crate::ccd::source_device_name(path).is_some_and(|name| name.eq_ignore_ascii_case(device_name)) {
            continue;
        }

        let mut adv = DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO::default();
        adv.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO,
            size: size_of::<DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        };
        if unsafe { DisplayConfigGetDeviceInfo(&mut adv.header) } != ERROR_SUCCESS.0 as i32 {
            return DisplayHdrInfo::sdr();
        }
        // Bit 1 of DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_0_0 is `advancedColorEnabled`.
        let hdr_enabled = unsafe { (adv.Anonymous.value & 0x2) != 0 };

        let mut sdr_white = DISPLAYCONFIG_SDR_WHITE_LEVEL::default();
        sdr_white.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
            r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL,
            size: size_of::<DISPLAYCONFIG_SDR_WHITE_LEVEL>() as u32,
            adapterId: path.targetInfo.adapterId,
            id: path.targetInfo.id,
        };
        let sdr_white_scale = if unsafe { DisplayConfigGetDeviceInfo(&mut sdr_white.header) }
            != ERROR_SUCCESS.0 as i32
            || sdr_white.SDRWhiteLevel == 0
        {
            1.0
        } else {
            (sdr_white.SDRWhiteLevel as f32 / 1000.0).clamp(0.5, 12.5)
        };

        return DisplayHdrInfo {
            hdr_enabled,
            sdr_white_scale,
        };
    }

    DisplayHdrInfo::sdr()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inv_sdr_white_clamps_to_safe_bounds() {
        let cases = [
            (0.0f32, 2.0f32),
            (0.1, 2.0),
            (2.5, 0.4),
            (999.0, 1.0 / 12.5),
            (f32::NAN, 1.0),
        ];
        for (scale, expected) in cases {
            let info = DisplayHdrInfo {
                hdr_enabled: true,
                sdr_white_scale: scale,
            };
            assert!(
                (info.inv_sdr_white() - expected).abs() < 1e-6,
                "scale={scale}: got {}, expected {expected}",
                info.inv_sdr_white()
            );
        }
    }
}
