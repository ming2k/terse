//! Text shaping and display-list recording for Terse, over `optics-text`.
//!
//! [`TextEngine`] wraps [`optics_text::Text`]. The record loop calls
//! [`TextEngine::record`] to emit glyph runs into an [`optics_gfx::Encoder`];
//! [`TextEngine::measure`] and [`TextEngine::wrap`] are available for layout
//! without painting.

pub use crate::layout::WrappedLine;
use optics_text::SpacingPolicy;
pub use optics_text::{Family, InkEdges, Metrics, Style};

use crate::color::Rgba;

/// Extra advances for proportional document text, applied by Optics
/// before wrapping. Leave room for the font's own side bearings at
/// script changes. The caret must fit the text without adding space.
const DOCUMENT_SPACING: SpacingPolicy = SpacingPolicy {
    cjk_tracking_em: 0.03,
    latin_tracking_em: 0.02,
    interscript_gap_em: 0.06,
};

/// A shaping and display-list text recording context.
pub struct TextEngine {
    text: optics_text::Text,
}

impl TextEngine {
    /// Create an engine that uploads its glyph atlas through `device`.
    pub fn new(device: &optics_gfx::Device) -> Result<TextEngine, Box<dyn std::error::Error>> {
        Ok(Self::document(optics_text::Text::new(device)?))
    }

    fn document(text: optics_text::Text) -> Self {
        text.set_spacing_policy(DOCUMENT_SPACING);
        Self { text }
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

    /// Insertion axis relative to the start of the run.
    pub fn caret_x(&self, s: &str, at: usize, st: &Style) -> f32 {
        self.text.x_for_byte(s, at, st)
    }

    /// Keyboard-reachable grapheme boundary closest to a pointer hit.
    pub fn caret_byte(&self, s: &str, x: f32, st: &Style) -> usize {
        self.text.byte_for_x(s, x, st)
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

/// Build a monospace [`Style`].
pub fn style_mono(size_px: f32, color: Rgba) -> Style {
    Style::new(size_px, color.to_packed()).with_family(Family::OPTICS_TEXT_FAMILY_MONO)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixed_prose_uses_shaped_advances_at_fractional_scales() {
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        let st = style(17., Rgba::hex(0)).with_weight(400.);
        let sample = "Token usage: total=4,843,895 input=3,988,376";
        for scale in [1., 1.25, 1.5, 2.] {
            engine.set_scale(scale);
            let mut previous = -1.;
            for offset in 0..=sample.len() {
                let x = engine.caret_x(sample, offset, &st);
                assert!(x > previous);
                assert_eq!(engine.caret_byte(sample, x, &st), offset);
                previous = x;
            }
            assert!((previous - engine.measure(sample, &st).width).abs() < 0.1);
        }
    }

    #[test]
    fn mixed_prose_adds_one_small_gap_and_preserves_typed_spaces() {
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        for family in [
            Family::OPTICS_TEXT_FAMILY_SANS,
            Family::OPTICS_TEXT_FAMILY_SERIF,
        ] {
            engine.set_default_family(family);
            for scale in [1., 1.25, 1.5, 1.75, 2., 2.5, 3.] {
                engine.set_scale(scale);
                for size in [12., 16., 17., 28.] {
                    let st = style(size, Rgba::hex(0));
                    let width = |s| engine.measure(s, &st).width;
                    let gap = 0.06 * size;
                    let space = width(" ");
                    assert!(gap < space);
                    for (s, at) in [
                        ("sfa题库", 3),
                        ("sdf我", 3),
                        ("题a", 3),
                        ("第3", 3),
                        ("3题", 1),
                    ] {
                        let (left, right) = s.split_at(at);
                        let added = width(s) - width(left) - width(right);
                        assert!(
                            (added - gap).abs() < 0.001,
                            "{s} at {size}px, {scale}×: {added}"
                        );
                        let axis = width(left) + gap * 0.5;
                        assert!((engine.caret_x(s, at, &st) - axis).abs() < 0.001);
                        assert_eq!(engine.caret_byte(s, axis, &st), at);
                    }
                    let s = "a 题";
                    let start = width("a");
                    assert!((width(s) - start - space - width("题")).abs() < 0.001);
                    for (at, x) in [(1, start), (2, start + space)] {
                        assert!((engine.caret_x(s, at, &st) - x).abs() < 0.001);
                        assert_eq!(engine.caret_byte(s, x, &st), at);
                    }
                }
            }
        }
    }

    #[test]
    fn document_spacing_is_stable_across_styled_runs_and_pointer_hits() {
        use crate::layout::wrap_editable;
        use unicode_segmentation::UnicodeSegmentation;
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        let text = engine.shaper();
        let st = style(17., Rgba::hex(0));
        let sample = "sfa题库优化需要继续的对话：";
        let runs = [(3, st), (6, st), (sample.len(), st)];
        for scale in [1., 1.25, 1.5, 2.] {
            engine.set_scale(scale);
            let lines = wrap_editable(text, sample, &st, 600., &runs, 26.);
            assert_eq!(lines.len(), 1);
            let line = &lines[0];
            for at in sample
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([sample.len()])
            {
                let x = engine.caret_x(sample, at, &st);
                assert!((x - line.caret_x(text, sample, at)).abs() < 0.001);
                assert_eq!(line.caret_byte(text, sample, x), at);
            }
            let plain = engine.measure("题", &st).width + engine.measure("库", &st).width;
            let gap = engine.measure("题库", &st).width - plain;
            assert!((gap - st.size_px * DOCUMENT_SPACING.cjk_tracking_em).abs() < 0.001);
            let mono = style_mono(17., Rgba::hex(0));
            assert_eq!(text.spacing("题库", 3, mono.size_px, [mono.family; 2]), 0.);
            assert_eq!(text.spacing("题。", 3, st.size_px, [st.family; 2]), 0.);
        }
    }

    #[test]
    fn a_style_break_before_numbers_or_punctuation_does_not_change_spacing() {
        use crate::layout::wrap_editable;
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        let text = engine.shaper();
        let st = style(17., Rgba::hex(0));
        for s in ["题。a", "题123库", "题，a", "a。题", "题 a", "题2a"] {
            let stops = s.char_indices().map(|(at, _)| at).chain([s.len()]);
            for split in stops.clone().skip(1).take_while(|&i| i < s.len()) {
                let runs = [(split, st), (s.len(), st)];
                let rows = wrap_editable(text, s, &st, 500., &runs, 25.);
                for byte in stops.clone() {
                    let x = engine.caret_x(s, byte, &st);
                    let split_x = rows[0].caret_x(text, s, byte);
                    assert!(
                        (x - split_x).abs() < 0.01,
                        "{s} split at {split} stop {byte}: {x} vs {split_x}"
                    );
                }
            }
        }
    }

    #[test]
    fn styled_boundaries_use_actual_neighbours_and_leave_code_alone() {
        use crate::layout::wrap_editable;
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        let text = engine.shaper();
        let prose = style(17., Rgba::hex(0)).with_family(Family::OPTICS_TEXT_FAMILY_SANS);
        let bold = prose.with_weight(700.);
        let mono = style_mono(17., Rgba::hex(0));
        for scale in [1., 1.25, 1.5, 2., 3.] {
            engine.set_scale(scale);
            for (s, at, first, second, em) in [
                ("ab", 1, prose, bold, 0.02),
                ("e\u{301}b", 3, bold, prose, 0.02),
                ("a题", 1, prose, bold, DOCUMENT_SPACING.interscript_gap_em),
                ("题b", 3, bold, prose, DOCUMENT_SPACING.interscript_gap_em),
                ("ab", 1, mono, bold, 0.),
                ("ab", 1, prose, mono, 0.),
                ("题库", 3, mono, mono, 0.),
                ("a题", 1, mono, mono, 0.25),
                ("a b", 2, bold, prose, 0.),
                ("a-b", 2, prose, bold, 0.),
                ("a1", 1, prose, bold, 0.),
            ] {
                let runs = [(at, first), (s.len(), second)];
                let lines = wrap_editable(text, s, &prose, 600., &runs, 26.);
                let line = &lines[0];
                let end = engine.measure(&s[..at], &first).width;
                let gap = em * prose.size_px;
                let mid = end + gap * 0.5;
                assert!((line.pieces[1].x - end - gap).abs() < 0.001, "{s}");
                assert!((line.caret_x(text, s, at) - mid).abs() < 0.001, "{s}");
                assert_eq!(line.caret_byte(text, s, mid), at);
                let left = line.pieces[0].selection_ranges(text, s, 0, at);
                let right = line.pieces[1].selection_ranges(text, s, at, s.len());
                assert!((left.last().unwrap().x1 - mid).abs() < 0.001);
                assert!((right[0].x0 - mid).abs() < 0.001);
            }
        }
    }

    #[test]
    fn pointer_hits_only_reachable_grapheme_boundaries() {
        use unicode_segmentation::UnicodeSegmentation;
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        let st = style_mono(14., Rgba::hex(0));
        let sample = "变量 e\u{301} 🇸🇬 👩‍💻 👍🏾 end";
        let stops: Vec<_> = sample
            .grapheme_indices(true)
            .map(|(i, _)| i)
            .chain([sample.len()])
            .collect();
        for x in 0..=engine.measure(sample, &st).width.ceil() as usize {
            let hit = engine.caret_byte(sample, x as f32, &st);
            assert!(stops.contains(&hit), "interior hit {hit} at x={x}");
        }
    }

    #[test]
    fn ligature_selection_tracks_the_caret() {
        let engine = TextEngine::document(optics_text::Text::measure_only().unwrap());
        let st = style(17., Rgba::hex(0));
        let middle = engine.caret_x("fi", 1, &st);
        assert!(middle > 0. && middle < engine.caret_x("fi", 2, &st));
        assert_eq!(engine.caret_byte("fi", middle, &st), 1);
        let right = engine.shaper().selection_rects("fi", 1, 2, &st);
        assert_eq!(right.len(), 1);
        assert!((right[0].x0 - middle).abs() < 0.1);
    }

    #[test]
    fn batch_supports_nesting_on_measure_only_context() {
        let Ok(text) = optics_text::Text::measure_only() else {
            return;
        };
        let engine = TextEngine::document(text);
        let st = style(16.0, Rgba::hex(0xFFFFFF));
        let outer = engine.batch(|| {
            let inner = engine.batch(|| engine.measure("nested batch", &st).width);
            assert!(inner > 0.0);
            engine.wrap("hello world", &st, 1000.0).len()
        });
        assert_eq!(outer, 1);
    }
}
