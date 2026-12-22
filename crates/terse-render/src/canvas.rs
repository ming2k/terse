//! Safe solid-geometry helpers over [`optics_gfx::Encoder`].
//!
//! Delegates directly to [`optics_gfx::Encoder`]'s safe geometry recording
//! methods (Optics ADR-0179), keeping Terse's rendering crate free of raw FFI.

use optics_gfx::{CornerRadii, Encoder};

/// Solid-colour geometry helpers for [`optics_gfx::Encoder`].
pub trait EncoderExt {
    /// Fill an axis-aligned rectangle with a packed premultiplied colour.
    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32);

    /// Fill a rounded rectangle or continuous-curvature squircle with a packed
    /// premultiplied colour. Accepts `f32` (uniform), `[f32; 4]`, or
    /// [`CornerRadii`]; `curvature == 0.0` is circular, `1.0` is a G2 squircle.
    #[allow(clippy::too_many_arguments)]
    fn fill_rrect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: impl Into<CornerRadii>,
        curvature: f32,
        color: u32,
    );

    /// Stroke a rounded rectangle or squircle with a packed premultiplied colour.
    #[allow(clippy::too_many_arguments)]
    fn stroke_rrect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: impl Into<CornerRadii>,
        curvature: f32,
        color: u32,
        width: f32,
    );
}

impl EncoderExt for Encoder {
    fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        Encoder::fill_rect(self, x, y, w, h, color);
    }

    fn fill_rrect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: impl Into<CornerRadii>,
        curvature: f32,
        color: u32,
    ) {
        Encoder::fill_rrect(self, x, y, w, h, radii, curvature, color);
    }

    fn stroke_rrect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radii: impl Into<CornerRadii>,
        curvature: f32,
        color: u32,
        width: f32,
    ) {
        Encoder::stroke_rrect(self, x, y, w, h, radii, curvature, color, width);
    }
}
