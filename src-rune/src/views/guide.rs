//! Guide (guide.js): how Cratify works and the suggested workflow. The text comes from
//! assets/guide.{zh,en}.json, generated from static/js/views/guide.js by scripts/gen-guide.mjs.

use crate::app::{State, ViewId};
use crate::i18n::{t, tr};
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Cursor, El, ScrollSpec, Span, TextStyle, col, el, rich, row, text};
use serde_json::Value;
use std::sync::OnceLock;

fn content() -> &'static Value {
    static ZH: OnceLock<Value> = OnceLock::new();
    static EN: OnceLock<Value> = OnceLock::new();
    if crate::i18n::is_zh() {
        ZH.get_or_init(|| serde_json::from_str(include_str!("../../assets/guide.zh.json")).unwrap_or(Value::Null))
    } else {
        EN.get_or_init(|| serde_json::from_str(include_str!("../../assets/guide.en.json")).unwrap_or(Value::Null))
    }
}

/// Paragraph text with **bold** and `code` as styled spans.
fn rich_text(th: &Theme, s: &str, style: TextStyle, color: rune::Color) -> El {
    let mut out = String::new();
    let mut spans = Vec::new();
    let mut rest = s;
    loop {
        let bold = rest.find("**");
        let code = rest.find('`');
        let next = match (bold, code) {
            (Some(b), Some(c)) => Some(if b < c { (b, "**") } else { (c, "`") }),
            (Some(b), None) => Some((b, "**")),
            (None, Some(c)) => Some((c, "`")),
            (None, None) => None,
        };
        let Some((at, mark)) = next else {
            out.push_str(rest);
            break;
        };
        let after = &rest[at + mark.len()..];
        let Some(close) = after.find(mark) else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..at]);
        let start = out.len();
        out.push_str(&after[..close]);
        let span = Span::new(start, out.len());
        spans.push(if mark == "**" { span.bold() } else { span.mono().bg(th.panel2, 2.0) });
        rest = &after[close + mark.len()..];
    }
    rich(out, spans).font(style).color(color).wrap()
}

fn view_of(id: &str) -> Option<(ViewId, &'static str)> {
    Some(match id {
        "home" => (ViewId::Home, "tab.overview"),
        "folders" => (ViewId::Folders, "tab.folders"),
        "inbox" => (ViewId::Inbox, "tab.sort"),
        "quality" => (ViewId::Quality, "tab.quality"),
        "plan" => (ViewId::Plan, "tab.plan"),
        "notes" => (ViewId::Notes, "tab.notes"),
        "tags" => (ViewId::Tags, "tab.songInfo"),
        _ => return None,
    })
}

/// The keyboard shortcuts, by view (shortcuts.js).
fn shortcut_rows() -> Vec<(String, Vec<(String, String)>)> {
    let k = |key: &str, label: &str| (key.to_string(), t(label));
    let kt = |key: String, label: &str| (key, t(label));
    vec![
        (t("tab.sort"), vec![k("↑ ↓ / J K", "shortcuts.previousNextSong"), kt(t("common.space"), "shortcuts.playPauseFrom30"), k("← →", "shortcuts.seek"), k("Q W E R", "shortcuts.jump"), k("⌥1–9", "shortcuts.pinnedCrate"), k("⌥⇧1–5", "shortcuts.suggestedCrate"), k("/", "shortcuts.searchCrates"), k("X", "shortcuts.rejectSong"), k("⇧X", "common.removeKeepFile"), k("N", "shortcuts.nextCrate"), k("M", "shortcuts.writeNote"), k("G", "shortcuts.editTags"), k("C", "shortcuts.setColor")]),
        (t("tab.folders"), vec![k("↑ ↓", "shortcuts.selectFolder"), k("← →", "shortcuts.collapseExpand"), kt(t("common.space"), "shortcuts.playPause"), k("Q W E R", "shortcuts.jump"), k("X", "common.reject"), k("V", "common.keep"), k("Esc", "shortcuts.backToTree")]),
        (t("tab.crates"), vec![k("↑ ↓", "shortcuts.selectCrate"), k("← →", "shortcuts.collapseExpand"), k("Enter / F2", "common.rename"), k("N", "common.newChildCrate"), k("⌥↑ ⌥↓", "shortcuts.reorderCrate"), k("Delete", "shortcuts.deleteCrate"), k("⌘A", "shortcuts.selectAllSongs"), k("G", "shortcuts.editTags"), k("C", "shortcuts.setColor")]),
        (t("tab.songInfo"), vec![k("↑ ↓", "shortcuts.selectSong"), k("⇧↑ ⇧↓ / ⌘A", "shortcuts.selectMore"), kt(t("shortcuts.typing"), "shortcuts.typeToEdit"), k("Enter", "shortcuts.editSaveNext"), k("Tab", "shortcuts.switchColumn"), k("Delete", "shortcuts.clearValue"), k("⌘I", "shortcuts.editDialog"), k("⌘F", "shortcuts.searchSongs"), kt(t("common.space"), "shortcuts.playPause")]),
        (t("tab.quality"), vec![k("↑ ↓ / J K", "shortcuts.previousNextFile"), kt(t("common.space"), "shortcuts.playPause"), k("Enter", "shortcuts.showSpectrum"), k("F", "shortcuts.markGenuine"), k("X", "common.reject")]),
        (t("tab.notes"), vec![k("N", "shortcuts.newNote"), k("/", "shortcuts.searchNotes"), k("⌘↵", "shortcuts.saveNote"), k("Esc", "shortcuts.cancelEditing")]),
        (t("shortcuts.everywhere"), vec![k("⌘Z", "shortcuts.undoLastChange"), k("⌘R", "shortcuts.reload"), k("⌘1–8", "shortcuts.switchTabs"), k("⌘⇧] / ⌘⇧[", "shortcuts.nextPreviousTab"), k("1–8", "shortcuts.hotCue"), k("⇧1–8", "shortcuts.removeHotCue"), k("⌥← / ⌥→", "shortcuts.moveGrid"), k("⌘,", "settings.title"), k("?", "shortcuts.showHelp")]),
    ]
}

/// The shortcut table, in columns (the Guide, the "?" dialog).
pub fn shortcut_table(th: &Theme, cols: usize) -> El {
    let rows = shortcut_rows();
    let mut grid = row().w_full().gap(24.0).items_start();
    let per = rows.len().div_ceil(cols.max(1));
    for chunk in rows.chunks(per.max(1)) {
        let mut c = col().grow(1.0).shrink().min_w(0.0).gap(4.0);
        for (title, keys) in chunk {
            c = c.child(ui::section_label(th, title));
            for (k, d) in keys {
                c = c.child(
                    row()
                        .w_full()
                        .gap(12.0)
                        .items_center()
                        .child(el().px(5.0).h(18.0).min_w(20.0).radius(5.0).center().fill(th.panel2).border(1.0, th.border).child(text(k.clone()).font(TextStyle::new(11.0, 400.0).mono()).color(th.muted)))
                        .child(text(d.clone()).font(theme::small()).color(th.muted).shrink().wrap()),
                );
            }
        }
        grid = grid.child(c);
    }
    grid
}

fn block(s: &State, th: &Theme, b: &Value) -> El {
    let body = TextStyle::new(14.0, 400.0);
    if let Some(p) = b.as_str() {
        return rich_text(th, p, body, th.text);
    }
    let items = |list: &Vec<Value>, numbered: bool| {
        let mut c = col().w_full().gap(6.0).pl(4.0);
        for (i, x) in list.iter().enumerate() {
            let mark = if numbered { format!("{}.", i + 1) } else { "•".to_string() };
            c = c.child(row().w_full().gap(8.0).items_start().child(text(mark).font(body).color(th.muted).w(18.0)).child(rich_text(th, x.as_str().unwrap_or(""), body, th.text).grow(1.0).shrink().min_w(0.0)));
        }
        c
    };
    if let Some(list) = b["list"].as_array() {
        return items(list, false);
    }
    if let Some(list) = b["steps"].as_array() {
        return items(list, true);
    }
    if let Some(tip) = b["tip"].as_str() {
        return el().w_full().px(12.0).py(10.0).radius(8.0).fill(th.warn_soft).child(rich_text(th, tip, theme::body(), th.text));
    }
    if b.get("shortcuts").is_some() {
        return shortcut_table(th, 2);
    }
    if let Some((view, label)) = b["go"].as_str().and_then(view_of) {
        let _ = s;
        return row().child(ui::button(th, format!("go-{}", view.id()), tr("guide.openView", &[("view", &t(label))]), Kind::Normal, Size::Small, true, move |s: &mut State| crate::app::navigate(s, view)));
    }
    el()
}

pub fn view(s: &State, th: &Theme) -> El {
    let sections = content().as_array().cloned().unwrap_or_default();
    let mut toc = col().w(200.0).gap(2.0).pt(4.0).child(text(t("tab.guide").to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted).mb(6.0));
    let mut body = col().grow(1.0).shrink().min_w(0.0).max_w(760.0).gap(20.0);
    for sec in &sections {
        let id = sec["id"].as_str().unwrap_or("").to_string();
        let title = sec["title"].as_str().unwrap_or("").to_string();
        let key = format!("gs-{id}");
        toc = toc.child(
            el().key(format!("gt-{id}"))
                .px(10.0)
                .py(5.0)
                .radius(6.0)
                .hover_fill(th.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |_s: &mut State, tx: &mut rune::Tx| tx.scroll_into_view(key.clone()))
                .child(text(title.clone()).font(theme::body()).color(th.muted)),
        );
        let mut sc = col().key(format!("gs-{id}")).w_full().gap(12.0).pb(20.0).border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft).child(text(title).font(TextStyle::new(18.0, 600.0)).color(th.text));
        for b in sec["blocks"].as_array().into_iter().flatten() {
            sc = sc.child(block(s, th, b));
        }
        body = body.child(sc);
    }
    if let Some(v) = s.store.as_ref().and_then(|st| st.settings["version"].as_str()) {
        toc = toc.child(text(tr("guide.version", &[("version", &v)])).font(theme::small()).color(th.muted).mt(16.0).pl(10.0));
    }
    row()
        .key("view-guide")
        .w_full()
        .max_w(1040.0)
        .self_center()
        .grow(1.0)
        .min_h(0.0)
        .gap(32.0)
        .px(24.0)
        .child(toc.pt(24.0))
        .child(col().key("guide-scroll").grow(1.0).shrink().min_w(0.0).h_full().scroll(ScrollSpec { stick_bottom: false }).child(body.pt(20.0).pb(48.0)))
}

/// The "?" dialog: every keyboard shortcut.
pub fn shortcuts_view(th: &Theme) -> El {
    crate::modal::frame(th, &t("common.keyboardShortcuts"), true, vec![col().w_full().max_h(560.0).scroll(ScrollSpec { stick_bottom: false }).child(shortcut_table(th, 2)), ui::view_link(th, "sc-guide", t("app.seeGuide"), crate::app::ViewId::Guide)], vec![ui::button(th, "sc-done", t("common.done"), Kind::Primary, Size::Normal, true, crate::modal::close)])
}
