//! Relay the rpaths published by `optics-text` (`links = "optics_text_rs"`)
//! and `optics-gfx` (`links = "optics_gfx_rs"`) so `terse-render`'s unit-test
//! executables find `liboptics_text` / `liboptics_gfx` at runtime in dynamic
//! dev mode without `LD_LIBRARY_PATH`.
//!
//! Upstream exposes this plumbing as `optics_build::relay_rpaths`, so the
//! hand-rolled ELF-flag emission this crate used to carry is gone: the wrapper
//! crates already republish their resolved directories under
//! `cargo:rpaths`, and the helper turns them into link args (and, in static
//! builds, emits nothing).

fn main() {
    optics_build::relay_rpaths(
        &["DEP_OPTICS_TEXT_RS_RPATHS", "DEP_OPTICS_GFX_RS_RPATHS"],
        false,
    );
}
