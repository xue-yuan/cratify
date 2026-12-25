//! Where the window was: saved in native-prefs.json when the app quits and given back to Rune at
//! the next launch (`App::window_placement`), as the Tauri app keeps window-state.json. Rune drops
//! a saved position no connected display shows any more (an unplugged monitor) and keeps the size.

use rune::WindowPlacement;
use serde_json::{Value, json};

/// The smallest window the app allows (`AppSpec::min_size`); a smaller record is not used.
pub const MIN_SIZE: (f32, f32) = (1024.0, 640.0);

/// The pref holding the placement.
pub const KEY: &str = "window.placement";

/// What the next launch should reopen at, given what the window reports now and what was kept so
/// far: full screen and minimized are passing states and change nothing; while maximized, the
/// frame to return to stays the one before it.
pub fn remember(kept: Option<WindowPlacement>, now: WindowPlacement) -> Option<WindowPlacement> {
    if now.minimized || now.full_screen {
        return kept;
    }
    if now.maximized
        && let Some(before) = kept
    {
        return Some(WindowPlacement { maximized: true, ..before });
    }
    Some(now)
}

/// The content size in points, when it is at least the minimum.
pub fn size_of(p: &WindowPlacement) -> Option<(f32, f32)> {
    if !(p.scale > 0.0 && p.scale.is_finite()) {
        return None;
    }
    let (w, h) = (p.content_size.0 as f64 / p.scale, p.content_size.1 as f64 / p.scale);
    (w >= MIN_SIZE.0 as f64 && h >= MIN_SIZE.1 as f64).then_some((w.round() as f32, h.round() as f32))
}

/// The placement the last launch saved.
pub fn saved(prefs: &crate::prefs::Prefs) -> Option<WindowPlacement> {
    decode(prefs.get(KEY)?)
}

pub fn encode(p: &WindowPlacement) -> Value {
    json!({
        "position": [p.position.0, p.position.1],
        "contentSize": [p.content_size.0, p.content_size.1],
        "scale": p.scale,
        "maximized": p.maximized,
    })
}

/// None for anything unreadable or smaller than the minimum size.
pub fn decode(v: &Value) -> Option<WindowPlacement> {
    let pair = |k: &str| {
        let a = v.get(k)?.as_array()?;
        Some((a.first()?.as_i64()?, a.get(1)?.as_i64()?))
    };
    let (x, y) = pair("position")?;
    let (w, h) = pair("contentSize")?;
    let p = WindowPlacement {
        position: (i32::try_from(x).ok()?, i32::try_from(y).ok()?),
        content_size: (u32::try_from(w).ok()?, u32::try_from(h).ok()?),
        scale: v.get("scale")?.as_f64()?,
        maximized: v.get("maximized").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };
    size_of(&p).map(|_| p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(x: i32, y: i32, w: u32, h: u32) -> WindowPlacement {
        WindowPlacement { position: (x, y), content_size: (w, h), scale: 2.0, ..Default::default() }
    }

    #[test]
    fn round_trips_through_json() {
        let p = WindowPlacement { maximized: true, ..at(-300, 50, 2880, 1800) };
        let back = decode(&encode(&p)).unwrap();
        assert_eq!((back.position, back.content_size, back.scale, back.maximized), ((-300, 50), (2880, 1800), 2.0, true));
        assert_eq!(size_of(&back), Some((1440.0, 900.0)));
    }

    #[test]
    fn ignores_records_it_cannot_use() {
        assert!(decode(&json!({})).is_none());
        assert!(decode(&json!({ "position": [0, 0], "contentSize": [1000, 800], "scale": 2.0 })).is_none(), "below the minimum");
        assert!(decode(&json!({ "position": [0, 0], "contentSize": [2880, 1800], "scale": 0.0 })).is_none());
        assert!(decode(&json!({ "position": ["a", 0], "contentSize": [2880, 1800], "scale": 2.0 })).is_none());
    }

    #[test]
    fn keeps_the_frame_to_return_to() {
        let normal = at(100, 80, 2880, 1800);
        assert_eq!(remember(None, normal), Some(normal));
        let zoomed = WindowPlacement { maximized: true, ..at(0, 50, 3456, 2100) };
        let kept = remember(Some(normal), zoomed).unwrap();
        assert_eq!((kept.position, kept.content_size, kept.maximized), ((100, 80), (2880, 1800), true));
        let full = WindowPlacement { full_screen: true, ..at(0, 0, 3456, 2234) };
        assert_eq!(remember(Some(normal), full), Some(normal));
        let mini = WindowPlacement { minimized: true, ..normal };
        assert_eq!(remember(Some(normal), mini), Some(normal));
        let moved = at(400, 300, 2880, 1800);
        assert_eq!(remember(Some(kept), moved), Some(moved), "leaving maximized: the new frame");
    }
}
