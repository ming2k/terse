//! Text shaping and display-list recording for Terse, over `optics-text`.
//!
//! [`TextEngine`] wraps [`optics_text::Text`]. The record loop calls
//! [`TextEngine::record`] to emit glyph runs into an [`optics_gfx::Encoder`];
//! [`TextEngine::measure`] and [`TextEngine::wrap`] are available for layout
//! without painting.

pub use crate::layout::WrappedLine;
pub use optics_text::{Family, Metrics, Style, XRange};

use crate::color::Rgba;

/// A shaping and display-list text recording context.
pub struct TextEngine {
    text: optics_text::Text,
}

impl TextEngine {
    /// Create an engine that uploads its glyph atlas through `device`.
    pub fn new(device: &optics_gfx::Device) -> Result<TextEngine, Box<dyn std::error::Error>> {
        let text = optics_text::Text::new(device)?;
        Ok(TextEngine { text })
    }

    /// Set the device-pixel scale (HiDPI). Call when the surface scale changes.
    pub fn set_scale(&self, scale: f32) {
        self.text.set_scale(scale);
    }

    /// The device-pixel scale the shaper measures and rasterises at. Part of a
    /// block's layout key: hinting makes advances non-linear in scale, so a
    /// scale change invalidates wrapped lines even when the source is untouched.
    pub fn scale(&self) -> f32 {
        self.text.scale()
    }

    /// Set the family that `Family::OPTICS_TEXT_FAMILY_DEFAULT` resolves to.
    pub fn set_default_family(&self, family: Family) {
        self.text.set_default_family(family);
    }

    /// Shaped extent of `s` in `style`, logical pixels.
    pub fn measure(&self, s: &str, style: &Style) -> Metrics {
        self.text.measure(s, style)
    }

    /// UAX#14 paragraph line-wrap `s` to fit `max_width` via `optics-text`'s
    /// cached paragraph layout engine (Optics ADR-0186).
    pub fn wrap(&self, s: &str, style: &Style, max_width: f32) -> Vec<WrappedLine> {
        crate::layout::wrap_paragraph(&self.text, s, style, max_width)
    }

    /// Optics maps every interior byte of a ligature to its trailing
    /// edge. Divide that advance among the cluster's graphemes so the
    /// insertion point between the letters of e.g. "fi" remains reachable.
    pub fn caret_x(&self, s: &str, at: usize, st: &Style) -> f32 {
        use unicode_segmentation::UnicodeSegmentation;
        let x = self.text.x_for_byte(s, at, st);
        let mut following = 0;
        for (i, g) in s[at..].grapheme_indices(true) {
            if self.text.x_for_byte(s, at + i + g.len(), st) != x {
                break;
            }
            following += 1;
        }
        if following == 0 {
            return x;
        }
        for (j, (i, _)) in s[..at].grapheme_indices(true).rev().enumerate() {
            let left = self.text.x_for_byte(s, i, st);
            if left != x {
                return left + (x - left) * (j + 1) as f32 / (j + 1 + following) as f32;
            }
        }
        x
    }

    /// Refine the native cluster hit with adjacent grapheme stops.
    pub fn caret_byte(&self, s: &str, x: f32, st: &Style) -> usize {
        use unicode_segmentation::UnicodeSegmentation;
        let hit = self.text.byte_for_x(s, x, st).min(s.len());
        let mut best = hit;
        let mut distance = (self.caret_x(s, hit, st) - x).abs();
        for at in s[..hit]
            .grapheme_indices(true)
            .rev()
            .take(3)
            .map(|(i, _)| i)
            .chain(
                s[hit..]
                    .grapheme_indices(true)
                    .take(3)
                    .map(|(i, g)| hit + i + g.len()),
            )
        {
            let d = (self.caret_x(s, at, st) - x).abs();
            if d < distance {
                best = at;
                distance = d;
            }
        }
        best
    }

    /// Preserve separate visual ranges in bidirectional text. For a partial
    /// ligature the shaper selects the whole cluster or nothing, so refine
    /// the two edges using the same stops as keyboard and pointer movement.
    pub fn selection_ranges(&self, s: &str, lo: usize, hi: usize, st: &Style) -> Vec<XRange> {
        let ranges = self.text.selection_rects(s, lo, hi, st);
        if ranges.len() <= 1 && lo < hi {
            let a = self.caret_x(s, lo, st);
            let b = self.caret_x(s, hi, st);
            if a != self.text.x_for_byte(s, lo, st) || b != self.text.x_for_byte(s, hi, st) {
                return vec![XRange {
                    x0: a.min(b),
                    x1: a.max(b),
                }];
            }
        }
        ranges
    }

    /// Bracket a frame's text recording calls in an `optics-text` atlas upload
    /// batch (Optics ADR-0193), coalescing per-run glyph rasterisations into a
    /// single per-page GPU region upload when the outermost batch ends.
    ///
    /// Panic-safe: an RAII guard always calls `optics_text_end_batch` on unwind.
    pub fn batch<R>(&self, f: impl FnOnce() -> R) -> R {
        struct BatchGuard(*mut optics_text::sys::optics_text_ctx);
        impl Drop for BatchGuard {
            fn drop(&mut self) {
                // SAFETY: `self.0` is live for the duration of `batch` and
                // matches the preceding `optics_text_begin_batch`.
                let _ = unsafe { optics_text::sys::optics_text_end_batch(self.0) };
            }
        }
        let raw = self.text.as_raw();
        // SAFETY: `raw` is owned by `self.text` and live for this call.
        unsafe { optics_text::sys::optics_text_begin_batch(raw) };
        let _guard = BatchGuard(raw);
        f()
    }

    /// Record `s` with its top-left at `(x, y)` (logical pixels) into `encoder`.
    pub fn record(
        &self,
        encoder: &mut optics_gfx::Encoder,
        x: f32,
        y: f32,
        s: &str,
        style: &Style,
    ) {
        let _ = self.text.record(encoder, x, y, s, style);
    }

    /// Access the underlying text shaper for caret/selection mapping.
    pub fn shaper(&self) -> &optics_text::Text {
        &self.text
    }
}

/// Build an `optics-text` [`Style`] from a size and a Terse [`Rgba`] colour.
pub fn style(size_px: f32, color: Rgba) -> Style {
    Style::new(size_px, color.to_packed())
}

/// Build a bold [`Style`].
pub fn style_bold(size_px: f32, color: Rgba) -> Style {
    Style::new(size_px, color.to_packed()).with_weight(700.0)
}

/// Build an italic [`Style`].
pub fn style_italic(size_px: f32, color: Rgba) -> Style {
    Style::new(size_px, color.to_packed()).with_italic(true)
}

/// Build a monospace [`Style`].
pub fn style_mono(size_px: f32, color: Rgba) -> Style {
    Style::new(size_px, color.to_packed()).with_family(Family::OPTICS_TEXT_FAMILY_MONO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ligature_selection_tracks_the_caret() {
        let engine = TextEngine {
            text: optics_text::Text::measure_only().unwrap(),
        };
        let st = style(17., Rgba::hex(0));
        let middle = engine.caret_x("fi", 1, &st);
        assert!(middle > 0. && middle < engine.caret_x("fi", 2, &st));
        assert_eq!(engine.caret_byte("fi", middle, &st), 1);
        let right = engine.selection_ranges("fi", 1, 2, &st);
        assert_eq!(right.len(), 1);
        assert!((right[0].x0 - middle).abs() < 0.1);
    }

    #[test]
    fn batch_supports_nesting_on_measure_only_context() {
        let Ok(text) = optics_text::Text::measure_only() else {
            return;
        };
        let engine = TextEngine { text };
        let st = style(16.0, Rgba::hex(0xFFFFFF));
        let outer = engine.batch(|| {
            let inner = engine.batch(|| engine.measure("nested batch", &st).width);
            assert!(inner > 0.0);
            engine.wrap("hello world", &st, 1000.0).len()
        });
        assert_eq!(outer, 1);
    }
}
