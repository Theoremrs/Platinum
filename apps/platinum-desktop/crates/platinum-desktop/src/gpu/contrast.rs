//! WCAG contrast of composed colors (GPU-006). GPUI blends in the frame's
//! stored (gamma-encoded) values, so compositing here does the same and only
//! the luminance computation linearizes.

/// Opaque RGB, each channel in 0..=1, gamma-encoded sRGB.
pub type Rgb = [f32; 3];

/// The minimum ratio for text (WCAG 2.x, 1.4.3 AA).
pub const TEXT_CONTRAST: f32 = 4.5;

/// The darkest and lightest backdrops anything translucent can sit on.
pub const WORST_CASE_BACKDROPS: [Rgb; 2] = [[0.0, 0.0, 0.0], [1.0, 1.0, 1.0]];

/// WCAG relative luminance.
pub fn relative_luminance(color: Rgb) -> f32 {
    let linear = color.map(|c| {
        if c <= 0.04045 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    });
    0.2126 * linear[0] + 0.7152 * linear[1] + 0.0722 * linear[2]
}

/// WCAG contrast ratio, 1..=21.
pub fn contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let (la, lb) = (relative_luminance(a), relative_luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// How far 8-bit rounding can move a composed channel toward the text: one
/// step, half for the material pass and half for the tint blend, each of
/// which the frame stores in 8 bits.
pub const QUANTUM: f32 = 1.0 / 255.0;

/// The contrast ratio left after the frame's 8-bit rounding moves each
/// color up to [`QUANTUM`] toward the other. Measured on the GPU, a tint
/// solved to the exact 4.5 boundary composed gray 120.25/255, the frame
/// stored 120, and the text read 4.48.
pub fn stored_contrast_ratio(a: Rgb, b: Rgb) -> f32 {
    let (lighter, darker) = if relative_luminance(a) >= relative_luminance(b) {
        (a, b)
    } else {
        (b, a)
    };
    contrast_ratio(
        lighter.map(|c| (c - QUANTUM).max(0.0)),
        darker.map(|c| (c + QUANTUM).min(1.0)),
    )
}

/// `color` at `alpha` over opaque `backdrop`.
pub fn over(color: Rgb, alpha: f32, backdrop: Rgb) -> Rgb {
    [0, 1, 2].map(|i| color[i] * alpha + backdrop[i] * (1.0 - alpha))
}

/// Whether `text` keeps `target` contrast, as the frame stores it (see
/// [`stored_contrast_ratio`]), on `tint` at `alpha` over every backdrop whose
/// channels lie between those of `backdrops`.
///
/// Composite luminance rises with every backdrop channel, so the composites
/// of all backdrops in between span the luminance interval of the extremes'
/// composites. Both extremes passing on the same side of the text's
/// luminance therefore holds for the whole interval; extremes on opposite
/// sides would leave some backdrop in between at a ratio near 1.
pub fn holds(text: Rgb, tint: Rgb, alpha: f32, backdrops: &[Rgb], target: f32) -> bool {
    let text_luminance = relative_luminance(text);
    let composites: Vec<Rgb> = backdrops.iter().map(|b| over(tint, alpha, *b)).collect();
    let lighter = composites
        .iter()
        .all(|c| relative_luminance(*c) >= text_luminance);
    let darker = composites
        .iter()
        .all(|c| relative_luminance(*c) <= text_luminance);
    (lighter || darker)
        && composites
            .iter()
            .all(|c| stored_contrast_ratio(text, *c) >= target)
}

/// The smallest tint alpha at which [`holds`], or `None` if even an opaque
/// tint falls short.
pub fn min_tint_alpha(text: Rgb, tint: Rgb, backdrops: &[Rgb], target: f32) -> Option<f32> {
    let passes = |alpha: f32| holds(text, tint, alpha, backdrops, target);
    if !passes(1.0) {
        return None;
    }
    if passes(0.0) {
        return Some(0.0);
    }
    let (mut low, mut high) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (low + high) * 0.5;
        if passes(mid) {
            high = mid;
        } else {
            low = mid;
        }
    }
    Some(high)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn black_on_white_is_21() {
        assert!((contrast_ratio([0.0; 3], [1.0; 3]) - 21.0).abs() < 1e-4);
    }

    #[test]
    fn tint_alpha_holds_contrast_on_both_extremes() {
        let text = [0.1, 0.1, 0.12];
        let tint = [0.97, 0.97, 0.96];
        let alpha = min_tint_alpha(text, tint, &WORST_CASE_BACKDROPS, TEXT_CONTRAST).unwrap();
        for backdrop in WORST_CASE_BACKDROPS {
            assert!(stored_contrast_ratio(text, over(tint, alpha, backdrop)) >= TEXT_CONTRAST);
        }
        assert!(min_tint_alpha(text, [0.1; 3], &WORST_CASE_BACKDROPS, TEXT_CONTRAST).is_none());
    }

    #[test]
    fn extremes_on_both_sides_of_the_text_do_not_hold() {
        // Mid-grey text over a nearly clear tint: the black composite is far
        // darker and the white one far lighter than the text, yet a mid-grey
        // backdrop between them would match the text exactly.
        let text = [0.46, 0.46, 0.46];
        let black = over([1.0; 3], 0.0, [0.0; 3]);
        let white = over([1.0; 3], 0.0, [1.0; 3]);
        assert!(contrast_ratio(text, black) >= TEXT_CONTRAST);
        assert!(contrast_ratio(text, white) >= TEXT_CONTRAST);
        assert!(!holds(
            text,
            [1.0; 3],
            0.0,
            &WORST_CASE_BACKDROPS,
            TEXT_CONTRAST
        ));
        assert!(contrast_ratio(text, over([1.0; 3], 0.0, text)) < 1.01);
    }

    #[test]
    fn the_stored_frame_keeps_the_target() {
        // The GPU measurement this margin exists for: dark text over a white
        // tint on black. Each solved composite, stored in 8 bits rounded
        // down toward the dark text, still holds.
        let text = [10.0 / 255.0; 3];
        let tint = [1.0; 3];
        let alpha = min_tint_alpha(text, tint, &WORST_CASE_BACKDROPS, TEXT_CONTRAST).unwrap();
        for backdrop in WORST_CASE_BACKDROPS {
            let stored = over(tint, alpha, backdrop).map(|c| (c * 255.0).floor() / 255.0);
            assert!(contrast_ratio(text, stored) >= TEXT_CONTRAST, "{stored:?}");
        }
        // Without the margin the exact boundary rounds below the target.
        let exact = [120.0 / 255.0; 3];
        assert!(contrast_ratio(text, exact) < TEXT_CONTRAST);
    }
}
