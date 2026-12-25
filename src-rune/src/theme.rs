//! Colours and type, from the web front end's tokens (static/css/app.css), for dark and light. The
//! waveform stays dark in both, as in the web version.

use rune::{Color, TextStyle};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub panel: Color,
    pub panel2: Color,
    pub hover: Color,
    pub sel: Color,
    pub border: Color,
    pub border_soft: Color,
    pub field: Color,
    pub text: Color,
    pub muted: Color,
    pub accent: Color,
    pub accent_ink: Color,
    pub accent_soft: Color,
    pub ok: Color,
    pub ok_soft: Color,
    pub warn: Color,
    pub warn_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub st_classified: Color,
    pub st_unsorted: Color,
    pub st_not_imported: Color,
    pub st_copy: Color,
    pub st_rejected: Color,
    pub st_missing: Color,
}

fn c(rgb: u32) -> Color {
    Color::srgb(rgb)
}

fn ca(rgb: u32, a: f32) -> Color {
    Color::srgb(rgb).alpha(a)
}

impl Theme {
    pub fn get(dark: bool) -> Theme {
        if dark {
            Theme {
                dark,
                bg: c(0x0b0d11),
                panel: c(0x14171d),
                panel2: c(0x1b1f27),
                hover: c(0x20252e),
                sel: c(0x1c3250),
                border: ca(0xffffff, 0.085),
                border_soft: ca(0xffffff, 0.05),
                field: c(0x0f1217),
                text: c(0xe8ebf1),
                muted: c(0x8a93a3),
                accent: c(0x4da3ff),
                accent_ink: c(0x06121f),
                accent_soft: ca(0x4da3ff, 0.14),
                ok: c(0x3ecf8e),
                ok_soft: ca(0x3ecf8e, 0.14),
                warn: c(0xf5a524),
                warn_soft: ca(0xf5a524, 0.14),
                danger: c(0xff6b6b),
                danger_soft: ca(0xff6b6b, 0.14),
                st_classified: c(0x3ecf8e),
                st_unsorted: c(0xf5a524),
                st_not_imported: c(0xa78bfa),
                st_copy: c(0x3fb8af),
                st_rejected: c(0x5d6675),
                st_missing: c(0xff6b6b),
            }
        } else {
            Theme {
                dark,
                bg: c(0xf1f2f5),
                panel: c(0xffffff),
                panel2: c(0xf6f7f9),
                hover: c(0xeef1f5),
                sel: c(0xdcebff),
                border: ca(0x101828, 0.11),
                border_soft: ca(0x101828, 0.065),
                field: c(0xf7f8fa),
                text: c(0x1a1d23),
                muted: c(0x6a7282),
                accent: c(0x1f7ae0),
                accent_ink: c(0xffffff),
                accent_soft: ca(0x1f7ae0, 0.1),
                ok: c(0x12a26a),
                ok_soft: ca(0x12a26a, 0.12),
                warn: c(0xb7791f),
                warn_soft: ca(0xb7791f, 0.12),
                danger: c(0xd64545),
                danger_soft: ca(0xd64545, 0.1),
                st_classified: c(0x12a26a),
                st_unsorted: c(0xd48a0c),
                st_not_imported: c(0x7c5cd6),
                st_copy: c(0x2a9d95),
                st_rejected: c(0xa3abb8),
                st_missing: c(0xd64545),
            }
        }
    }
}

/// The body text (13 px in the web version).
pub fn body() -> TextStyle {
    TextStyle::new(13.0, 400.0)
}

pub fn medium() -> TextStyle {
    TextStyle::new(13.0, 500.0)
}

pub fn strong() -> TextStyle {
    TextStyle::new(13.0, 600.0)
}

pub fn small() -> TextStyle {
    TextStyle::new(12.0, 400.0)
}

pub fn label() -> TextStyle {
    TextStyle::new(11.0, 600.0)
}

pub fn title() -> TextStyle {
    TextStyle::new(15.0, 600.0)
}

/// Numbers that line up (tabular figures).
pub fn nums(style: TextStyle) -> TextStyle {
    style.features("'tnum' 1")
}

/// `t` of the way from `a` to `b` in sRGB, as CSS `color-mix(in srgb, …)` (Color::mix works in
/// linear light, where a small share of a bright colour looks much stronger).
pub fn mix_srgb(a: Color, b: Color, t: f32) -> Color {
    let enc = |c: f32| if c <= 0.003_130_8 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 };
    let dec = |c: f32| if c <= 0.040_45 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) };
    let m = |x: f32, y: f32| dec(enc(x) + (enc(y) - enc(x)) * t);
    Color { r: m(a.r, b.r), g: m(a.g, b.g), b: m(a.b, b.b), a: a.a + (b.a - a.a) * t }
}
