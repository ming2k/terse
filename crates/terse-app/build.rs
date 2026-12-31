//! Forward the host's native library paths for dynamic development builds.
//! Static releases publish no runpaths.
fn main() {
    optics_build::relay_rpaths(&["DEP_PORTICO_APP_RS_RPATHS"], false);
}
