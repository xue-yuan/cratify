//! Widgets shared by the views, as the web front end's CSS classes: buttons (.btn and its kinds),
//! counts (.count), section labels, panels.

use crate::app::State;
use crate::theme::{self, Theme};
use rune::{Color, Cursor, El, TextStyle, el, row, text};

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Normal,
    Primary,
    Danger,
    Ghost,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Size {
    Normal,
    Small,
    Tiny,
}

/// A button: `on` runs on press; disabled buttons dim and do nothing.
pub fn button(th: &Theme, key: impl Into<String>, label: impl Into<String>, kind: Kind, size: Size, enabled: bool, on: impl Fn(&mut State) + 'static) -> El {
    let b = button_base(th, key.into(), label.into(), kind, size, enabled);
    if enabled { b.on_press(on) } else { b }
}

/// A button whose press also gets the Tx (to open a menu, move focus).
pub fn button_tx(th: &Theme, key: impl Into<String>, label: impl Into<String>, kind: Kind, size: Size, enabled: bool, on: impl Fn(&mut State, &mut rune::Tx) + 'static) -> El {
    let b = button_base(th, key.into(), label.into(), kind, size, enabled);
    if enabled { b.on_press(on) } else { b }
}

fn button_base(th: &Theme, key: String, label: String, kind: Kind, size: Size, enabled: bool) -> El {
    let (px, py, fs) = match size {
        Size::Normal => (12.0, 6.0, 13.0),
        Size::Small => (10.0, 4.0, 12.0),
        Size::Tiny => (8.0, 2.0, 12.0),
    };
    let (fill, fg, border, hover) = match kind {
        Kind::Normal => (th.panel2, th.text, th.border, th.hover),
        Kind::Primary => (th.accent, th.accent_ink, th.accent, th.accent),
        Kind::Danger => (th.danger, Color::WHITE, th.danger, th.danger),
        Kind::Ghost => (Color::TRANSPARENT, th.text, Color::TRANSPARENT, th.hover),
    };
    let weight = if matches!(kind, Kind::Primary | Kind::Danger) { 600.0 } else { 500.0 };
    let mut b = row()
        .key(key)
        .px(px)
        .py(py)
        .gap(6.0)
        .radius(8.0)
        .items_center()
        .fill(fill)
        .border(1.0, border)
        .child(text(label).font(TextStyle::new(fs, weight)).color(fg));
    if enabled {
        b = b.hover_fill(hover).cursor(Cursor::Pointer);
    } else {
        b = b.opacity(0.45);
    }
    b
}

/// A small rounded count (.count); `tone`: accent, warn, ok or plain.
pub fn count(th: &Theme, n: i64, tone: Option<&str>) -> El {
    let (fill, fg, border) = match tone {
        Some("accent") => (th.accent, th.accent_ink, th.accent),
        Some("warn") => (th.warn_soft, th.warn, Color::TRANSPARENT),
        Some("ok") => (th.ok_soft, th.ok, Color::TRANSPARENT),
        _ => (th.panel2, th.muted, th.border),
    };
    el().px(7.0)
        .h(18.0)
        .radius(9.0)
        .center()
        .fill(fill)
        .border(1.0, border)
        .child(text(crate::i18n::group(n)).font(theme::nums(TextStyle::new(11.0, if tone == Some("accent") { 700.0 } else { 400.0 }))).color(fg))
}

/// An uppercase section label (.section-label).
pub fn section_label(th: &Theme, label: &str) -> El {
    text(label.to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted).mt(14.0).mb(6.0)
}

/// A panel (.panel): background, border, radius 12.
pub fn panel(th: &Theme) -> El {
    rune::col().fill(th.panel).border(1.0, th.border).radius(12.0).clip_rounded(12.0)
}

/// A segmented control's button (.seg).
pub fn seg(th: &Theme, key: impl Into<String>, label: impl Into<String>, active: bool, n: Option<(i64, Option<&str>)>, on: impl Fn(&mut State) + 'static) -> El {
    let mut b = row()
        .key(key.into())
        .px(10.0)
        .py(4.0)
        .gap(6.0)
        .radius(6.0)
        .items_center()
        .fill(if active { th.panel } else { Color::TRANSPARENT })
        .cursor(Cursor::Pointer)
        .on_press(on)
        .child(text(label.into()).font(TextStyle::new(12.5, 500.0)).color(if active { th.text } else { th.muted }));
    if let Some((n, tone)) = n {
        b = b.child(count(th, n, tone));
    }
    b
}

/// The track a segmented control's buttons sit in.
pub fn segmented(th: &Theme) -> El {
    row().gap(2.0).padding(2.0).radius(8.0).fill(th.panel2).border(1.0, th.border)
}

/// A song's format and bit rate (quality.js `qualityBadge`): red when low or unreadable, green when
/// lossless and not suspect; a "low quality" tag (not in `compact` rows) and a "suspect" tag after
/// it; the details (and why it is suspect) as its tooltip. The label truncates in a narrow column.
pub fn quality_badge(th: &Theme, q: &crate::model::quality::Quality, compact: bool, font: TextStyle) -> El {
    let color = if q.low || q.unreadable {
        th.danger
    } else if q.lossless && q.suspect.is_none() {
        th.ok
    } else if !q.known {
        th.muted.alpha(0.7)
    } else {
        th.muted
    };
    let label = if q.label.is_empty() { "–".to_string() } else { q.label.clone() };
    let tag = |bg: Color, fg: Color, s: String| el().px(6.0).h(17.0).radius(4.0).center().fill(bg).child(text(s).font(TextStyle::new(11.0, 600.0)).color(fg));
    let tip = match &q.suspect {
        Some(_) => format!("{}\n\n{}", crate::model::quality::suspect_text(q), q.detail),
        None => q.detail.clone(),
    };
    let mut r = row().gap(6.0).items_center().min_w(0.0).child(text(label).font(if q.low || q.unreadable { TextStyle { weight: 600.0, ..font } } else { font }).color(color).truncate().shrink());
    if q.low && !compact {
        r = r.child(tag(th.danger_soft, th.danger, crate::i18n::t("common.lowQuality")));
    }
    if q.suspect.is_some() {
        r = r.child(tag(th.warn_soft, th.warn, crate::i18n::t("common.suspect")));
    }
    if tip.is_empty() { r } else { r.help(tip) }
}

/// A link from a dialog to another view (the web version's `<a href="#guide">`): closes the dialog
/// and opens the view.
pub fn view_link(th: &Theme, key: &'static str, label: String, view: crate::app::ViewId) -> El {
    text(label).key(key).font(theme::small()).color(th.accent).cursor(Cursor::Pointer).on_press(move |s: &mut State| {
        crate::modal::close(s);
        crate::app::navigate(s, view);
    })
}

/// A menu item's shortcut, shown at its right as Mac menus show key equivalents (the web version's
/// menu hints: "Space", "G", "⌥↑"…). Only a label: the views handle the keys themselves.
pub trait Keys {
    fn keys(self, accel: &str) -> Self;
}

impl Keys for rune::PopupItem {
    fn keys(self, accel: &str) -> Self {
        match accel.parse() {
            Ok(k) => self.key_equivalent(k),
            Err(_) => self,
        }
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn menu_shortcuts_parse() {
        for k in ["space", "q", "x", "v", "slash", "shift+x", "m", "g", "c", "enter", "f", "f2", "n", "alt+up", "alt+down", "backspace", "delete", "cmd+i"] {
            assert!(k.parse::<rune::Shortcut>().is_ok(), "{k}");
        }
    }
}
