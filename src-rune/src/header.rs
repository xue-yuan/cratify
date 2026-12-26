//! The app's mark (the window's frame is in shell.rs): the app icon's tile, drawn as pixels. The
//! icon has colours of its own, which Rune draws from SVG only with its `svg` feature, left out to
//! keep the app small.

use rune::{El, Pixels, el};
use std::sync::OnceLock;

/// The tile of assets/icon.icns at 128 px (DEVELOPING.md: "Logo").
const LOGO_PNG: &[u8] = include_bytes!("../assets/logo.png");

/// The logo, `size` points square.
pub fn logo(size: f32) -> El {
    static PIXELS: OnceLock<Option<Pixels>> = OnceLock::new();
    let pixels = PIXELS.get_or_init(|| rune::image::png_rgba_bytes(LOGO_PNG).map(|(w, h, rgba)| Pixels::from_rgba(w, h, rgba)));
    match pixels {
        Some(p) => el().w(size).h(size).pixels(p),
        None => el().w(size).h(size),
    }
}
