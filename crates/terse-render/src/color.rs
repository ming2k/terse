//! Straight (non-premultiplied) 8-bit RGBA with conversion to `optics-gfx`'s
//! packed premultiplied colour.

/// A straight-alpha RGBA colour. `a == 255` is fully opaque.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const fn new(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    /// Opaque colour from 8-bit components.
    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    /// From `0xRRGGBB` (opaque).
    pub const fn hex(rgb: u32) -> Self {
        Self::rgb((rgb >> 16) as u8, (rgb >> 8) as u8, rgb as u8)
    }

    /// Same colour at a different opacity.
    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// Perceptual luminance approximation, used to pick light/dark chrome.
    pub fn luminance(self) -> u8 {
        let r = self.r as u32;
        let g = self.g as u32;
        let b = self.b as u32;
        ((r + g + b) / 3) as u8
    }

    /// Is this a dark colour (luminance < 128)?
    pub fn is_dark(self) -> bool {
        self.luminance() < 128
    }

    /// Pack into an `optics_gfx` colour, premultiplied. `optics-gfx` blends
    /// premultiplied SRC_OVER (`src + dst * (1 - src.a)`), so feeding a
    /// straight-alpha colour straight through `optics_gfx::rgba` would be
    /// treated as if it were already premultiplied — fine for opaque colours
    /// but visibly wrong for any alpha < 255 (e.g. the selection tint).
    pub fn to_packed(self) -> u32 {
        if self.a == 255 {
            return optics_gfx::rgba(self.r, self.g, self.b, self.a);
        }
        if self.a == 0 {
            return 0;
        }
        let af = self.a as u32;
        let pr = ((self.r as u32 * af + 127) / 255) as u8;
        let pg = ((self.g as u32 * af + 127) / 255) as u8;
        let pb = ((self.b as u32 * af + 127) / 255) as u8;
        optics_gfx::rgba(pr, pg, pb, self.a)
    }
}

impl From<Rgba> for u32 {
    fn from(c: Rgba) -> u32 {
        c.to_packed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_rgb_unpacks() {
        let c = Rgba::hex(0x3B82F6);
        assert_eq!(c.r, 0x3B);
        assert_eq!(c.g, 0x82);
        assert_eq!(c.b, 0xF6);
        assert_eq!(c.a, 255);
    }

    #[test]
    fn opaque_fast_path() {
        let c = Rgba::hex(0x2E2E2E);
        assert_eq!(c.to_packed(), optics_gfx::rgba(0x2E, 0x2E, 0x2E, 0xFF));
    }

    #[test]
    fn transparent_is_zero() {
        let c = Rgba::hex(0xFFFFFF).with_alpha(0);
        assert_eq!(c.to_packed(), 0);
    }

    #[test]
    fn luminance_threshold() {
        assert!(!Rgba::hex(0xFBFBFA).is_dark());
        assert!(Rgba::hex(0x1E1E1E).is_dark());
    }
}
