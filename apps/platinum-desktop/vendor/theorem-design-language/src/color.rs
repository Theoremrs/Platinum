//! Perceptual color mathematics: sRGB, OKLab/OKLCH, gamut mapping and WCAG contrast.
//!
//! OKLab follows Björn Ottosson's published definition
//! (<https://bottosson.github.io/posts/oklab/>). Gamut mapping reduces chroma at
//! constant lightness and hue (the CSS Color 4 approach) until the color is
//! inside sRGB, so derived roles never silently clip a channel.

use serde::{Deserialize, Serialize};

use crate::error::DesignError;

/// A color in gamma-encoded sRGB, channels in `0.0..=1.0`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Srgb {
    pub r: f64,
    pub g: f64,
    pub b: f64,
}

/// A color in OKLCH: lightness `0..=1`, chroma `>= 0`, hue in degrees `0..360`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Oklch {
    pub l: f64,
    pub c: f64,
    pub h: f64,
}

/// A color in OKLab.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Oklab {
    pub l: f64,
    pub a: f64,
    pub b: f64,
}

/// sRGB transfer function, encoded to linear light.
pub fn srgb_to_linear(c: f64) -> f64 {
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// sRGB transfer function, linear light to encoded.
pub fn linear_to_srgb(c: f64) -> f64 {
    if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    }
}

impl Srgb {
    pub const fn new(r: f64, g: f64, b: f64) -> Self {
        Self { r, g, b }
    }

    /// Parse `#rgb` or `#rrggbb` (case-insensitive).
    pub fn from_hex(hex: &str) -> Result<Self, DesignError> {
        let digits = hex.trim().strip_prefix('#').unwrap_or(hex.trim());
        let expanded: String = match digits.len() {
            3 => digits.chars().flat_map(|c| [c, c]).collect(),
            6 => digits.to_string(),
            _ => return Err(DesignError::InvalidColor(hex.to_string())),
        };
        let channel = |i: usize| {
            u8::from_str_radix(&expanded[i..i + 2], 16)
                .map(|v| f64::from(v) / 255.0)
                .map_err(|_| DesignError::InvalidColor(hex.to_string()))
        };
        Ok(Self::new(channel(0)?, channel(2)?, channel(4)?))
    }

    /// Format as lowercase `#rrggbb`, clamping channels into range.
    pub fn to_hex(self) -> String {
        let q = |c: f64| (c.clamp(0.0, 1.0) * 255.0).round() as u8;
        format!("#{:02x}{:02x}{:02x}", q(self.r), q(self.g), q(self.b))
    }

    pub fn in_gamut(self) -> bool {
        const EPS: f64 = 1e-6;
        [self.r, self.g, self.b]
            .iter()
            .all(|c| c.is_finite() && *c >= -EPS && *c <= 1.0 + EPS)
    }

    pub fn clamped(self) -> Self {
        Self::new(
            self.r.clamp(0.0, 1.0),
            self.g.clamp(0.0, 1.0),
            self.b.clamp(0.0, 1.0),
        )
    }

    /// WCAG 2.x relative luminance.
    pub fn relative_luminance(self) -> f64 {
        let c = self.clamped();
        0.2126 * srgb_to_linear(c.r) + 0.7152 * srgb_to_linear(c.g) + 0.0722 * srgb_to_linear(c.b)
    }

    pub fn to_oklab(self) -> Oklab {
        let (r, g, b) = (
            srgb_to_linear(self.r),
            srgb_to_linear(self.g),
            srgb_to_linear(self.b),
        );
        let l = 0.412_221_470_8 * r + 0.536_332_536_3 * g + 0.051_445_992_9 * b;
        let m = 0.211_903_498_2 * r + 0.680_699_545_1 * g + 0.107_396_956_6 * b;
        let s = 0.088_302_461_9 * r + 0.281_718_837_6 * g + 0.629_978_700_5 * b;
        let (l_, m_, s_) = (l.cbrt(), m.cbrt(), s.cbrt());
        Oklab {
            l: 0.210_454_255_3 * l_ + 0.793_617_785_0 * m_ - 0.004_072_046_8 * s_,
            a: 1.977_998_495_1 * l_ - 2.428_592_205_0 * m_ + 0.450_593_709_9 * s_,
            b: 0.025_904_037_1 * l_ + 0.782_771_766_2 * m_ - 0.808_675_766_0 * s_,
        }
    }

    pub fn to_oklch(self) -> Oklch {
        self.to_oklab().to_oklch()
    }

    /// Source-over composite of `self` with `alpha` onto `under` (both gamma sRGB,
    /// blended in linear light).
    pub fn over(self, alpha: f64, under: Srgb) -> Srgb {
        let a = alpha.clamp(0.0, 1.0);
        let mix = |top: f64, bottom: f64| {
            linear_to_srgb(srgb_to_linear(top) * a + srgb_to_linear(bottom) * (1.0 - a))
        };
        Srgb::new(
            mix(self.r, under.r),
            mix(self.g, under.g),
            mix(self.b, under.b),
        )
    }
}

impl Oklab {
    pub fn to_srgb_unclamped(self) -> Srgb {
        let l_ = self.l + 0.396_337_777_4 * self.a + 0.215_803_757_3 * self.b;
        let m_ = self.l - 0.105_561_345_8 * self.a - 0.063_854_172_8 * self.b;
        let s_ = self.l - 0.089_484_177_5 * self.a - 1.291_485_548_0 * self.b;
        let (l, m, s) = (l_ * l_ * l_, m_ * m_ * m_, s_ * s_ * s_);
        let r = 4.076_741_662_1 * l - 3.307_711_591_3 * m + 0.230_969_929_2 * s;
        let g = -1.268_438_004_6 * l + 2.609_757_401_1 * m - 0.341_319_396_5 * s;
        let b = -0.004_196_086_3 * l - 0.703_418_614_7 * m + 1.707_614_701_0 * s;
        Srgb::new(linear_to_srgb(r), linear_to_srgb(g), linear_to_srgb(b))
    }

    pub fn to_oklch(self) -> Oklch {
        let c = (self.a * self.a + self.b * self.b).sqrt();
        let mut h = self.b.atan2(self.a).to_degrees();
        if h < 0.0 {
            h += 360.0;
        }
        Oklch {
            l: self.l,
            c,
            h: if c < 1e-9 { 0.0 } else { h },
        }
    }

    /// Euclidean OKLab distance (ΔEOK).
    pub fn delta_e(self, other: Oklab) -> f64 {
        ((self.l - other.l).powi(2) + (self.a - other.a).powi(2) + (self.b - other.b).powi(2))
            .sqrt()
    }
}

impl Oklch {
    pub const fn new(l: f64, c: f64, h: f64) -> Self {
        Self { l, c, h }
    }

    pub fn to_oklab(self) -> Oklab {
        let h = self.h.to_radians();
        Oklab {
            l: self.l,
            a: self.c * h.cos(),
            b: self.c * h.sin(),
        }
    }

    pub fn to_srgb_unclamped(self) -> Srgb {
        self.to_oklab().to_srgb_unclamped()
    }

    pub fn in_gamut(self) -> bool {
        self.to_srgb_unclamped().in_gamut()
    }

    /// Reduce chroma (keeping lightness and hue) until the color fits in sRGB.
    /// Lightness is first clamped into `0..=1`.
    pub fn gamut_map(self) -> Oklch {
        let base = Oklch::new(
            self.l.clamp(0.0, 1.0),
            self.c.max(0.0),
            self.h.rem_euclid(360.0),
        );
        if base.in_gamut() {
            return base;
        }
        let (mut lo, mut hi) = (0.0_f64, base.c);
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            if Oklch::new(base.l, mid, base.h).in_gamut() {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        Oklch::new(base.l, lo, base.h)
    }

    /// Gamut-mapped sRGB.
    pub fn to_srgb(self) -> Srgb {
        self.gamut_map().to_srgb_unclamped().clamped()
    }

    pub fn to_hex(self) -> String {
        self.to_srgb().to_hex()
    }

    /// Smallest angular hue difference in degrees.
    pub fn hue_distance(self, other: Oklch) -> f64 {
        let d = (self.h - other.h).rem_euclid(360.0);
        d.min(360.0 - d)
    }
}

/// WCAG 2.x contrast ratio between two colors (order-independent).
pub fn contrast_ratio(a: Srgb, b: Srgb) -> f64 {
    let (la, lb) = (a.relative_luminance(), b.relative_luminance());
    let (hi, lo) = if la >= lb { (la, lb) } else { (lb, la) };
    (hi + 0.05) / (lo + 0.05)
}

/// Parse `#hex` or `oklch(L C H)` (L may be a percentage).
pub fn parse_color(text: &str) -> Result<Srgb, DesignError> {
    let t = text.trim();
    if let Some(inner) = t
        .strip_prefix("oklch(")
        .and_then(|rest| rest.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split_whitespace().collect();
        if parts.len() != 3 {
            return Err(DesignError::InvalidColor(text.to_string()));
        }
        let num = |s: &str| -> Result<f64, DesignError> {
            let (s, scale) = match s.strip_suffix('%') {
                Some(p) => (p, 0.01),
                None => (s, 1.0),
            };
            s.parse::<f64>()
                .ok()
                .filter(|v| v.is_finite())
                .map(|v| v * scale)
                .ok_or_else(|| DesignError::InvalidColor(text.to_string()))
        };
        let c = Oklch::new(num(parts[0])?, num(parts[1])?, num(parts[2])?);
        if !(0.0..=1.0).contains(&c.l) || c.c < 0.0 {
            return Err(DesignError::InvalidColor(text.to_string()));
        }
        return Ok(c.to_srgb());
    }
    Srgb::from_hex(t)
}

/// The color as stored: 8-bit sRGB. Contrast is judged on this, so a solved
/// color still passes after it is written as hex.
fn stored(c: Srgb) -> Srgb {
    Srgb::from_hex(&c.to_hex()).unwrap_or(c)
}

/// Move `fg` lightness away from `bg` until `contrast_ratio >= target`, judged
/// on the 8-bit color that will be stored.
/// Returns `None` when no lightness at this hue/chroma reaches the target.
pub fn solve_contrast(fg: Oklch, bg: Srgb, target: f64) -> Option<Oklch> {
    let bg = stored(bg);
    let current = stored(fg.to_srgb());
    if contrast_ratio(current, bg) >= target {
        return Some(fg.gamut_map());
    }
    let bg_l = bg.to_oklch().l;
    // Try both directions, prefer the one on the side fg already sits on.
    let prefer_dark = fg.l <= bg_l;
    for dark in [prefer_dark, !prefer_dark] {
        let (mut lo, mut hi) = if dark {
            (0.0, fg.l.min(bg_l))
        } else {
            (fg.l.max(bg_l), 1.0)
        };
        let extreme = Oklch::new(if dark { 0.0 } else { 1.0 }, fg.c, fg.h).gamut_map();
        if contrast_ratio(stored(extreme.to_srgb()), bg) < target {
            continue;
        }
        // Binary search for the lightness closest to the original that passes.
        for _ in 0..40 {
            let mid = (lo + hi) / 2.0;
            let passes =
                contrast_ratio(stored(Oklch::new(mid, fg.c, fg.h).to_srgb()), bg) >= target;
            if dark {
                if passes {
                    lo = mid
                } else {
                    hi = mid
                }
            } else if passes {
                hi = mid
            } else {
                lo = mid
            }
        }
        let l = if dark { lo } else { hi };
        let solved = Oklch::new(l, fg.c, fg.h).gamut_map();
        if contrast_ratio(stored(solved.to_srgb()), bg) >= target {
            return Some(solved);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_round_trip() {
        for hex in ["#000000", "#ffffff", "#3366cc", "#f0e6d2"] {
            assert_eq!(Srgb::from_hex(hex).unwrap().to_hex(), hex);
        }
        assert!(Srgb::from_hex("#12345").is_err());
        assert!(Srgb::from_hex("zzzzzz").is_err());
    }

    #[test]
    fn oklab_reference_values() {
        // Ottosson reference: white -> L=1, a=b=0.
        let w = Srgb::new(1.0, 1.0, 1.0).to_oklab();
        assert!((w.l - 1.0).abs() < 1e-4 && w.a.abs() < 1e-4 && w.b.abs() < 1e-4);
        // sRGB red in OKLCH is about L 0.628, C 0.258, h 29.2.
        let red = Srgb::new(1.0, 0.0, 0.0).to_oklch();
        assert!((red.l - 0.628).abs() < 2e-3, "{red:?}");
        assert!((red.c - 0.2577).abs() < 2e-3, "{red:?}");
        assert!((red.h - 29.23).abs() < 0.5, "{red:?}");
    }

    #[test]
    fn oklch_round_trip_in_gamut() {
        let c = Srgb::from_hex("#4a7bd0").unwrap();
        let back = c.to_oklch().to_srgb();
        assert_eq!(back.to_hex(), "#4a7bd0");
    }

    #[test]
    fn gamut_map_reduces_chroma_only() {
        let wild = Oklch::new(0.7, 0.4, 140.0);
        assert!(!wild.in_gamut());
        let mapped = wild.gamut_map();
        assert!(mapped.in_gamut());
        assert!((mapped.l - 0.7).abs() < 1e-12 && (mapped.h - 140.0).abs() < 1e-12);
        assert!(mapped.c < 0.4);
    }

    #[test]
    fn contrast_black_white_is_21() {
        let r = contrast_ratio(Srgb::new(0.0, 0.0, 0.0), Srgb::new(1.0, 1.0, 1.0));
        assert!((r - 21.0).abs() < 1e-9);
    }

    #[test]
    fn solve_contrast_reaches_target() {
        let bg = Srgb::from_hex("#f6f3ec").unwrap();
        let fg = Oklch::new(0.75, 0.05, 250.0);
        let solved = solve_contrast(fg, bg, 4.5).unwrap();
        // The contract holds for the stored 8-bit color.
        assert!(contrast_ratio(Srgb::from_hex(&solved.to_hex()).unwrap(), bg) >= 4.5);
        assert!(solved.l < 0.75);
    }

    #[test]
    fn parse_oklch_syntax() {
        let c = parse_color("oklch(62.8% 0.2577 29.23)").unwrap();
        assert_eq!(c.to_hex(), "#ff0000");
        assert!(parse_color("oklch(1.2 0.1 20)").is_err());
    }
}
