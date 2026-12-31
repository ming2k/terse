//! Image display-list recording helper over [`optics_gfx::Encoder`].
//!
//! Solid rectangle and rounded-rectangle draws use [`optics_gfx::Encoder`]'s
//! safe methods directly; this module retains only the rounded-image helper
//! that `optics-gfx` does not yet expose as a safe builder.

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
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() || w <= 0.0 || h <= 0.0
    {
        return;
    }
    let rect = sys::optics_gfx_rect { x, y, w, h };
    let r = if radius.is_finite() {
        radius.max(0.0)
    } else {
        0.0
    };
    let geom = sys::optics_gfx_geometry {
        kind: sys::optics_gfx_geom_kind::OPTICS_GFX_GEOM_RECT,
        _pad: [0; 3],
        stroke: sys::optics_gfx_stroke_style {
            width: 0.0,
            ..Default::default()
        },
        __bindgen_anon_1: sys::optics_gfx_geometry__bindgen_ty_1 {
            rect: sys::optics_gfx_geom_rect_data { rect },
        },
    };
    let (clip_rect, clip_radii) = if r > 0.0 {
        (rect, CornerRadii::uniform(r).to_raw())
    } else {
        (
            sys::optics_gfx_rect {
                x: 0.0,
                y: 0.0,
                w: 0.0,
                h: 0.0,
            },
            CornerRadii::ZERO.to_raw(),
        )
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
                tint: 0xFFFF_FFFF,
                clip_rect,
                clip_radii,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draw_image_rrect_paints_pixels_and_clips_rounded_corners() {
        let device = match optics_gfx::Device::new(true, &[], &[], 0) {
            Ok(device) => device,
            Err(err) if std::env::var("TERSE_REQUIRE_GRAPHICS_TESTS").as_deref() == Ok("1") => {
                panic!("TERSE_REQUIRE_GRAPHICS_TESTS=1 requires an offscreen device: {err:?}");
            }
            Err(_) => return,
        };
        let (w, h) = (128u32, 128u32);
        let surface = optics_gfx::Surface::offscreen_readback(&device, w, h).unwrap();
        let mut canvas = optics_gfx::Canvas::new(&surface).unwrap();

        // Solid bright red premultiplied RGBA8 texture (16x16).
        let tex_pixels: Vec<u8> = [220u8, 40, 60, 255].repeat(16 * 16);
        let image = Image::from_bytes(&device, 16, 16, optics_gfx::Format::Rgba8Unorm, &tex_pixels)
            .unwrap();

        let mut encoder = Encoder::new().unwrap();
        // Pixel-aligned rounded image (analytic SDF fast path).
        draw_image_rrect(&mut encoder, &image, 16.0, 16.0, 64.0, 64.0, 16.0);
        // Subpixel-positioned rounded image (vector clip fallback path).
        draw_image_rrect(&mut encoder, &image, 16.5, 86.5, 48.0, 32.0, 8.0);
        let dl = encoder.finish().unwrap();

        let mut f = surface.begin_frame().unwrap();
        f.request_readback().unwrap();
        let session = canvas
            .begin_session(
                &mut f,
                optics_gfx::CanvasPassOptions {
                    clear: Some(optics_gfx::rgba(255, 255, 255, 255)),
                    ..Default::default()
                },
            )
            .unwrap();
        session.submit_display_list(&dl).unwrap();
        session.end().unwrap();
        f.submit().unwrap().present().unwrap();

        let mut px = vec![0u8; (w * h * 4) as usize];
        surface.read_pixels(&mut px).unwrap();
        let sample = |x: u32, y: u32| -> [u8; 4] {
            let i = ((y * w + x) * 4) as usize;
            [px[i], px[i + 1], px[i + 2], px[i + 3]]
        };

        // Interior of pixel-aligned image must carry actual red texture pixels.
        let mid = sample(48, 48);
        assert!(
            mid[0] > 190 && mid[1] < 70 && mid[2] < 90,
            "expected red image pixel at center, got {mid:?}"
        );
        // Corner pixel outside the 16px rounded corner radius must remain white background.
        let corner = sample(16, 16);
        assert!(
            corner[0] > 240 && corner[1] > 240 && corner[2] > 240,
            "expected white background outside rounded corner, got {corner:?}"
        );
        // Interior of subpixel image must also carry actual red texture pixels.
        let sub_mid = sample(40, 102);
        assert!(
            sub_mid[0] > 190 && sub_mid[1] < 70 && sub_mid[2] < 90,
            "expected red image pixel on subpixel fallback, got {sub_mid:?}"
        );
    }
}
