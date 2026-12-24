//! Safe solid-geometry helpers over [`optics_gfx::Encoder`].
//!
//! Delegates directly to [`optics_gfx::Encoder`]'s safe geometry recording
//! methods (Optics ADR-0179), keeping Terse's rendering crate free of raw FFI.

use optics_gfx::{CornerRadii, Encoder, Image, sys};

/// Record a rounded-rectangle image draw directly into an [`Encoder`].
///
/// The C encoder snapshots and retains the underlying `optics_gfx_image` inside
/// the finished `DisplayList`, so the image participates in the encoder's clip
/// rect (smooth partial scrolling) and Z-order (caret, scrollbar, overlays).
pub fn draw_image_rrect(
    encoder: &mut Encoder,
    image: &Image,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    radius: f32,
) {
    if !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0 {
        return;
    }
    let rect = sys::optics_gfx_rect { x, y, w, h };
    let r = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    let geom = if r > 0.0 {
        sys::optics_gfx_geometry {
            kind: sys::optics_gfx_geom_kind::OPTICS_GFX_GEOM_RRECT,
            _pad: [0; 3],
            stroke: sys::optics_gfx_stroke_style {
                width: 0.0,
                ..Default::default()
            },
            __bindgen_anon_1: sys::optics_gfx_geometry__bindgen_ty_1 {
                rrect: sys::optics_gfx_geom_rrect_data {
                    rect,
                    radii: CornerRadii::uniform(r).to_raw(),
                    curvature: 0.0,
                },
            },
        }
    } else {
        sys::optics_gfx_geometry {
            kind: sys::optics_gfx_geom_kind::OPTICS_GFX_GEOM_RECT,
            _pad: [0; 3],
            stroke: sys::optics_gfx_stroke_style {
                width: 0.0,
                ..Default::default()
            },
            __bindgen_anon_1: sys::optics_gfx_geometry__bindgen_ty_1 {
                rect: sys::optics_gfx_geom_rect_data { rect },
            },
        }
    };
    let brush = sys::optics_gfx_brush {
        kind: sys::optics_gfx_brush_kind::OPTICS_GFX_BRUSH_IMAGE_PATTERN,
        blend: sys::optics_gfx_blend_mode::OPTICS_GFX_BLEND_SRC_OVER,
        opacity: 1.0,
        __bindgen_anon_1: sys::optics_gfx_brush__bindgen_ty_1 {
            image: sys::optics_gfx_brush_image_data {
                image: image.as_raw(),
                sampler: std::ptr::null_mut(),
                src_rect: sys::optics_gfx_rect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                },
                opaque_only: false,
                tint: 0,
                clip_rect: sys::optics_gfx_rect {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 0.0,
                },
                clip_radii: CornerRadii::ZERO.to_raw(),
                clip_curvature: 0.0,
            },
        },
    };
    let opts = sys::optics_gfx_encoder_draw_geometry_opts {
        geom: &geom,
        brush: &brush,
        slot: 0,
        use_slot: false,
    };
    // SAFETY: `encoder` is uniquely borrowed and `image` is a live GPU image
    // that the encoder snapshots before returning.
    unsafe { sys::optics_gfx_encoder_draw_geometry(encoder.as_raw(), &opts) };
}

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
