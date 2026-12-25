//! Song info (tags.js): every song's genre, comment and colour, edited one at a time or many at once.
//! Left: the values in the library with their counts (a click lists those songs, a drop of songs
//! gives them that value). Right: the songs; typing on a selected song edits the active column in
//! place, Return commits (and moves on), Tab switches column.

use crate::app::State;
use crate::i18n::{t, tr, trn};
use crate::model::analysis::{color_changed, color_of, effective_path, live_tracks, subtree_ids, tag_changed, tag_of};
use crate::model::folder_report::by_name;
use crate::model::plan_text::tag_text;
use crate::model::{Id, PALETTE, Track, clean_tag, color_key, color_label, color_rank, norm, value_text};
use crate::modal::{self, Modal, PickDialog, PickFor};
use crate::picker::Picker;
use crate::player::{self, Item};
use crate::prefs::Prefs;
use crate::store::Store;
use crate::tags::{commit_tags, swatch};
use crate::theme::{self, Theme};
use crate::ui::{self, Keys, Kind, Size};
use rune::{Align, Color, Cursor, DragPayload, El, GrowthSpec, Key, KeyEvent, Mods, PayloadHover, PointerEvent, PointerPress, PopupItem, PopupMenu, ScrollSpec, Side, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::hash::{Hash, Hasher};

const ROW: f32 = 40.0;
const FIELDS: [&str; 3] = ["genre", "comments", "color"];

#[derive(Clone)]
struct SongDrag(Vec<i64>);

pub struct Editor {
    pub field: &'static str,
    pub ids: Vec<i64>,
    pub edit: TextEdit,
    pub common: Option<String>,
    pub suggest_moved: Option<usize>,
    pub suggest_open: bool,
}

pub struct SongInfo {
    pub field: &'static str,
    /// Which songs are listed, as the web version stores it: {kind: all|empty|changed|web|value, field?, value?}.
    pub filter: Value,
    pub scope: Option<Id>,
    pub sort_by: String,
    pub sort_desc: bool,
    pub query: TextEdit,
    pub value_query: TextEdit,
    pub sel: HashSet<i64>,
    pub anchor: Option<usize>,
    pub pivot: Option<usize>,
    pub editor: Option<Editor>,
    drop_on: Option<usize>,
    cache: RefCell<(u64, Vec<i64>, Vec<i64>)>,
}

fn field_of(s: &str) -> &'static str {
    FIELDS.iter().copied().find(|f| *f == s).unwrap_or("genre")
}

impl SongInfo {
    pub fn load(p: &Prefs) -> SongInfo {
        let sort = p.get("tags.sort").cloned().unwrap_or(Value::Null);
        SongInfo {
            field: field_of(p.get_str("tags.field").unwrap_or("genre")),
            filter: p.get("tags.filter").cloned().filter(|v| v["kind"].is_string()).unwrap_or_else(|| json!({ "kind": "all" })),
            scope: p.get("tags.crate").and_then(Id::from_value),
            sort_by: sort["by"].as_str().unwrap_or("artist").to_string(),
            sort_desc: sort["desc"] == true,
            query: TextEdit::default(),
            value_query: TextEdit::default(),
            sel: HashSet::new(),
            anchor: None,
            pivot: None,
            editor: None,
            drop_on: None,
            cache: RefCell::new((0, Vec::new(), Vec::new())),
        }
    }
}

// ---------- values ----------

/// A song's value in a column: text for genre and comment, the colour's number for colour ("" = none).
fn value_of(st: &Store, t: &Track, f: &str) -> Value {
    if f == "color" { color_key(color_of(&st.eff, t)).map_or(Value::Null, |c| json!(c)) } else { json!(tag_of(&st.eff, t, f)) }
}

fn is_empty(v: &Value) -> bool {
    v.is_null() || v.as_str() == Some("")
}

fn any_changed(st: &Store, t: &Track) -> bool {
    tag_changed(&st.eff, t, "genre") || tag_changed(&st.eff, t, "comments") || color_changed(&st.eff, t)
}

const TLDS: [&str; 22] = ["com", "net", "org", "cn", "io", "co", "ru", "de", "fm", "me", "tv", "info", "biz", "us", "uk", "jp", "kr", "tw", "to", "cc", "xyz", "app"];

/// Download sites and links that ended up in a comment ("www.mediahuman.com", "https://…").
pub fn looks_like_web_address(text: &str) -> bool {
    let s = text.to_lowercase();
    if s.contains("http://") || s.contains("https://") || s.contains("www.") {
        return true;
    }
    let b = s.as_bytes();
    for (i, _) in s.match_indices('.') {
        let before = s[..i].chars().next_back();
        if !before.is_some_and(|c| c.is_alphanumeric() || c == '-') {
            continue;
        }
        let rest = &s[i + 1..];
        for tld in TLDS {
            if rest.starts_with(tld) && !rest[tld.len()..].chars().next().is_some_and(|c| c.is_alphanumeric() || c == '_') {
                let _ = b;
                return true;
            }
        }
    }
    false
}

fn in_filter(st: &Store, t: &Track, f: &Value, field: &str) -> bool {
    let ff = f["field"].as_str().unwrap_or(field);
    match f["kind"].as_str() {
        Some("empty") => is_empty(&value_of(st, t, ff)),
        Some("changed") => any_changed(st, t),
        Some("web") => looks_like_web_address(tag_of(&st.eff, t, "comments")),
        Some("value") => value_of(st, t, ff) == f["value"],
        _ => true,
    }
}

fn empty_last(x: &str, y: &str) -> std::cmp::Ordering {
    match (x.is_empty(), y.is_empty()) {
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        _ => by_name(x, y),
    }
}

/// (songs in scope, songs listed) worked out again when the library, the plan or a choice changed.
fn lists(s: &State) -> std::cell::Ref<'_, (u64, Vec<i64>, Vec<i64>)> {
    let v = &s.songinfo;
    if let Some(st) = &s.store {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (st.data_version, st.shape_version, v.field, v.filter.to_string(), v.scope.as_ref().map(|i| i.to_value().to_string()), &v.sort_by, v.sort_desc, &v.query.text).hash(&mut h);
        let stamp = h.finish();
        if v.cache.borrow().0 != stamp {
            let eff = &st.eff;
            let mut list: Vec<&Track> = live_tracks(&st.base, eff).filter(|t| st.can_tag(Some(t))).collect();
            if let Some(c) = v.scope.as_ref().filter(|c| eff.crates.contains_key(*c)) {
                let inside: HashSet<i64> = subtree_ids(eff, c).iter().flat_map(|x| eff.members_of(x).iter().copied()).collect();
                list.retain(|t| inside.contains(&t.id));
            }
            let scoped: Vec<i64> = list.iter().map(|t| t.id).collect();
            let mut shown: Vec<&Track> = list.into_iter().filter(|t| in_filter(st, t, &v.filter, v.field)).collect();
            let q = v.query.text.trim();
            if !q.is_empty() {
                let words: Vec<String> = norm(q).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
                shown.retain(|t| {
                    let hay = norm(&format!("{} {} {} {} {} {}", t.title, t.artist, t.remixer, t.file_name, tag_of(eff, t, "genre"), tag_of(eff, t, "comments")));
                    words.iter().all(|w| hay.contains(w.as_str()))
                });
            }
            let name = |t: &Track| if t.title.is_empty() { t.file_name.clone() } else { t.title.clone() };
            shown.sort_by(|a, b| {
                let o = match v.sort_by.as_str() {
                    "title" => by_name(&name(a), &name(b)),
                    "bpm" => a.bpm.unwrap_or(0.0).partial_cmp(&b.bpm.unwrap_or(0.0)).unwrap_or(std::cmp::Ordering::Equal),
                    "key" => by_name(&a.key, &b.key),
                    "genre" => empty_last(tag_of(eff, a, "genre"), tag_of(eff, b, "genre")),
                    "comments" => empty_last(tag_of(eff, a, "comments"), tag_of(eff, b, "comments")),
                    "color" => color_rank(color_of(eff, a)).cmp(&color_rank(color_of(eff, b))),
                    "added" => a.added_at.cmp(&b.added_at),
                    _ => by_name(&a.artist, &b.artist).then_with(|| by_name(&name(a), &name(b))),
                };
                if v.sort_desc { o.reverse() } else { o }
            });
            *v.cache.borrow_mut() = (stamp, scoped, shown.iter().map(|t| t.id).collect());
        }
    }
    v.cache.borrow()
}

fn rows(s: &State) -> Vec<i64> {
    lists(s).2.clone()
}

// ---------- actions ----------

fn set_field(s: &mut State, f: &'static str) {
    s.songinfo.field = f;
    s.prefs.set_str("tags.field", f);
}

fn set_filter(s: &mut State, f: Value) {
    s.prefs.set("tags.filter", f.clone());
    s.songinfo.filter = f;
}

fn set_scope(s: &mut State, id: Option<Id>) {
    s.prefs.set("tags.crate", id.as_ref().map_or(Value::Null, Id::to_value));
    s.songinfo.scope = id;
}

/// The songs in scope a row of the left panel stands for.
fn ids_with(s: &State, f: &Value) -> Vec<i64> {
    let Some(st) = &s.store else { return Vec::new() };
    let scoped = lists(s).1.clone();
    scoped.into_iter().filter(|id| st.base.tracks.get(id).is_some_and(|t| in_filter(st, t, f, s.songinfo.field))).collect()
}

fn select_only(s: &mut State, i: usize, tx: Option<&mut Tx>) {
    let r = rows(s);
    let v = &mut s.songinfo;
    v.sel.clear();
    if let Some(id) = r.get(i) {
        v.sel.insert(*id);
        if let Some(tx) = tx {
            tx.scroll_into_view(format!("sr-{id}"));
        }
    }
    v.anchor = Some(i);
    v.pivot = Some(i);
}

fn select_all(s: &mut State) {
    let r = rows(s);
    s.songinfo.sel.extend(r);
}

fn select_range(s: &mut State, i: usize, keep: bool) {
    let r = rows(s);
    let v = &mut s.songinfo;
    let from = v.pivot.or(v.anchor).unwrap_or(0);
    if !keep {
        v.sel.clear();
    }
    for k in from.min(i)..=from.max(i) {
        if let Some(id) = r.get(k) {
            v.sel.insert(*id);
        }
    }
    v.anchor = Some(i);
}

fn click_row(s: &mut State, i: usize, shift: bool, cmd: bool) {
    stop_edit(s, true);
    if shift && s.songinfo.anchor.is_some() {
        select_range(s, i, cmd);
    } else if cmd {
        let r = rows(s);
        if let Some(id) = r.get(i) {
            let v = &mut s.songinfo;
            if !v.sel.remove(id) {
                v.sel.insert(*id);
            }
            v.anchor = Some(i);
            v.pivot = Some(i);
        }
    } else {
        select_only(s, i, None);
    }
}

fn selected_ids(s: &State) -> Vec<i64> {
    rows(s).into_iter().filter(|id| s.songinfo.sel.contains(id)).collect()
}

fn revert(s: &mut State, ids: &[i64]) {
    if let Some(st) = &mut s.store {
        let n = st.revert_tags(ids, None);
        if n > 0 {
            st.toast(trn(n as i64, "tags.reverted", &[]));
        }
    }
}

fn clear_field(s: &mut State, ids: &[i64], field: &str) {
    let Some(st) = &mut s.store else { return };
    let ops = if field == "color" { st.color_ops(ids, None) } else { st.tag_ops(ids, field, &|_: &str, _: &Track| String::new()) };
    commit_tags(st, ops);
}

fn set_value(s: &mut State, ids: &[i64], field: &str, value: &Value) {
    let Some(st) = &mut s.store else { return };
    let ops = if field == "color" {
        st.color_ops(ids, value.as_u64().map(|v| v as u32))
    } else {
        let v = value.as_str().unwrap_or("").to_string();
        st.tag_ops(ids, field, &move |_: &str, _: &Track| v.clone())
    };
    commit_tags(st, ops);
}

// ---------- editing in the list ----------

/// Edits `f` of the selected songs in place, in the first selected song's cell; `initial`: a typed
/// character to start with, else the songs' common value.
fn start_edit(s: &mut State, tx: &mut Tx, f: &'static str, initial: Option<String>) {
    stop_edit(s, false);
    let ids = selected_ids(s);
    if ids.is_empty() {
        return;
    }
    if f != s.songinfo.field {
        set_field(s, f);
    }
    if f == "color" {
        crate::tags::pick_color(s, &ids);
        return;
    }
    let Some(st) = &s.store else { return };
    let values: HashSet<String> = ids.iter().filter_map(|id| st.base.tracks.get(id)).map(|t| tag_of(&st.eff, t, f).to_string()).collect();
    let common = (values.len() == 1).then(|| values.into_iter().next().unwrap_or_default());
    let mut edit = TextEdit::new(initial.as_deref().or(common.as_deref()).unwrap_or(""));
    let n = edit.text.len();
    if initial.is_some() {
        edit.set_caret(n);
    } else {
        edit.set_selection(0, n);
    }
    let first = ids[0];
    s.songinfo.editor = Some(Editor { field: f, ids, edit, common, suggest_moved: None, suggest_open: initial.is_some() });
    tx.scroll_into_view(format!("sr-{first}"));
    tx.focus_when_shown("tg-editor", false);
}

fn stop_edit(s: &mut State, commit: bool) {
    if commit {
        commit_edit(s, 0, None);
    } else {
        s.songinfo.editor = None;
    }
}

/// Stages what the editor holds; `next` moves the selection (1 down, -1 up); `then` starts editing
/// another column afterwards.
fn commit_edit(s: &mut State, next: i64, then: Option<(&mut Tx, &'static str)>) {
    let Some(ed) = s.songinfo.editor.take() else { return };
    let at = rows(s).iter().position(|id| *id == ed.ids[0]);
    if let Some(st) = &mut s.store {
        // A field with mixed values left empty changes nothing.
        let value = ed.edit.text.clone();
        let ops = if ed.common.is_none() && value.is_empty() { Vec::new() } else { st.tag_ops(&ed.ids, ed.field, &move |_: &str, _: &Track| value.clone()) };
        if !ops.is_empty() {
            commit_tags(st, ops);
        }
    }
    if next != 0 {
        let r = rows(s);
        let now = r.iter().position(|id| *id == ed.ids[0]);
        let to = match (now, at) {
            (Some(n), _) => n as i64 + next,
            (None, Some(a)) => if next > 0 { a as i64 } else { a as i64 - 1 },
            _ => 0,
        };
        if !r.is_empty() {
            select_only(s, to.clamp(0, r.len() as i64 - 1) as usize, None);
        }
    }
    if let Some((tx, f)) = then {
        start_edit(s, tx, f, None);
    }
}

fn suggestions(st: &Store, typed: &str) -> (Vec<(String, bool)>, Option<usize>) {
    let q = clean_tag(typed);
    let key = q.to_lowercase();
    let (values, _) = st.tag_values("genre");
    let rank = |v: &str| {
        let s = v.to_lowercase();
        if s == key {
            0
        } else if s.starts_with(&key) {
            1
        } else if s.split(|c: char| !c.is_alphanumeric()).any(|w| w.starts_with(&key)) {
            2
        } else if s.contains(&key) {
            3
        } else {
            9
        }
    };
    let mut items: Vec<(String, bool)> = if key.is_empty() {
        values.iter().take(8).map(|(v, _)| (v.clone(), false)).collect()
    } else {
        let mut m: Vec<(u8, usize, &String)> = values.iter().map(|(v, n)| (rank(v), *n, v)).filter(|x| x.0 < 9).collect();
        m.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        m.into_iter().take(8).map(|(_, _, v)| (v.clone(), false)).collect()
    };
    if !q.is_empty() && !items.iter().any(|(v, _)| *v == q) {
        items.push((q.clone(), true));
    }
    let best = if key.is_empty() { None } else { items.iter().position(|(v, typed)| !typed && v.to_lowercase().starts_with(&key)) };
    (items.clone(), best.or_else(|| items.iter().position(|(_, typed)| *typed)))
}

fn accept_suggestion(s: &mut State, i: Option<usize>) -> bool {
    let Some(st) = &s.store else { return false };
    let Some(ed) = &s.songinfo.editor else { return false };
    if ed.field != "genre" {
        return false;
    }
    let (items, best) = suggestions(st, &ed.edit.text);
    let Some((v, _)) = i.or(ed.suggest_moved).or(best).and_then(|i| items.get(i)).cloned() else { return false };
    if let Some(ed) = &mut s.songinfo.editor {
        ed.edit = TextEdit::new(&v);
        ed.suggest_open = false;
    }
    true
}

fn editor_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(ed) = &s.songinfo.editor else { return false };
    let f = ed.field;
    let (n, best) = match &s.store {
        Some(st) if f == "genre" => {
            let (items, best) = suggestions(st, &ed.edit.text);
            (items.len(), best)
        }
        _ => (0, None),
    };
    let open = ed.suggest_open && n > 0;
    let has_choice = open && (ed.suggest_moved.is_some() || best.is_some());
    let other = if f == "genre" { "comments" } else { "genre" };
    match e.key {
        Key::Down if f == "genre" && !open => {
            if let Some(ed) = &mut s.songinfo.editor {
                ed.suggest_open = n > 0;
            }
        }
        Key::Down | Key::Up if open => {
            if let Some(ed) = &mut s.songinfo.editor {
                let cur = ed.suggest_moved.or(best);
                let down = e.key == Key::Down;
                ed.suggest_moved = Some(match (down, cur) {
                    (true, Some(c)) => (c + 1) % n,
                    (true, None) => 0,
                    (false, Some(c)) => (c + n - 1) % n,
                    (false, None) => n - 1,
                });
            }
        }
        Key::Enter if has_choice => {
            accept_suggestion(s, None);
            let next = if s.songinfo.editor.as_ref().is_some_and(|e| e.ids.len() == 1) { 1 } else { 0 };
            commit_edit(s, next, None);
        }
        Key::Tab if has_choice => {
            accept_suggestion(s, None);
            commit_edit(s, 0, Some((tx, other)));
        }
        Key::Tab => commit_edit(s, 0, Some((tx, other))),
        Key::Enter => {
            let single = s.songinfo.editor.as_ref().is_some_and(|e| e.ids.len() == 1);
            commit_edit(s, if e.mods.shift { -1 } else if single { 1 } else { 0 }, None);
        }
        Key::Escape if open => {
            if let Some(ed) = &mut s.songinfo.editor {
                ed.suggest_open = false;
            }
        }
        Key::Escape => s.songinfo.editor = None,
        _ => return false,
    }
    true
}

/// The genre suggestions under the cell being edited, drawn above everything (from the app's root).
pub fn overlay(s: &State, th: &Theme) -> Option<El> {
    if s.view != crate::app::ViewId::Tags || s.modal.is_some() {
        return None;
    }
    let ed = s.songinfo.editor.as_ref().filter(|e| e.field == "genre" && e.suggest_open)?;
    let st = s.store.as_ref()?;
    let (items, best) = suggestions(st, &ed.edit.text);
    if items.is_empty() {
        return None;
    }
    let active = ed.suggest_moved.or(best);
    let counts: HashMap<String, usize> = st.tag_values("genre").0.into_iter().collect();
    let mut list = col().key("tg-suggest").w(260.0).padding(4.0).radius(8.0).fill(th.panel).border(1.0, th.border).anchored("tg-editor", Side::Bottom, Align::Start, 4.0);
    for (i, (v, typed)) in items.iter().enumerate() {
        let it = row().key(format!("tgs-{i}")).w_full().px(10.0).py(6.0).radius(6.0).items_center().justify_between().cursor(Cursor::Pointer).fill(if Some(i) == active { th.accent_soft } else { Color::TRANSPARENT }).on_press(move |s: &mut State| {
            accept_suggestion(s, Some(i));
            commit_edit(s, 0, None);
        });
        list = list.child(if *typed {
            it.child(text(tr("tags.useTyped", &[("value", v)])).font(theme::body()).color(th.ok))
        } else {
            it.child(text(v.clone()).font(theme::body()).color(th.text).truncate().shrink()).child(text(counts.get(v).map_or(String::new(), |n| n.to_string())).font(theme::small()).color(th.muted))
        });
    }
    Some(list)
}

// ---------- menus ----------

fn row_menu(s: &mut State, tid: i64, i: usize, at: PointerPress, tx: &mut Tx) {
    if !s.songinfo.sel.contains(&tid) {
        select_only(s, i, None);
    }
    let ids = selected_ids(s);
    let n = ids.len() as i64;
    let Some(st) = &s.store else { return };
    let Some(trk) = st.base.tracks.get(&tid) else { return };
    let changed = ids.iter().any(|id| st.base.tracks.get(id).is_some_and(|t| any_changed(st, t)));
    // Enter edits the column the cursor is in.
    let field = s.songinfo.field;
    let enter_on = |f: &str| if field == f { "enter" } else { "" };
    let playing = s.player.is_current(&format!("t{tid}")) && s.player.engine.playing();
    let mut menu = PopupMenu::new()
        .item(PopupItem::new("play", if playing { t("common.pause") } else { t("common.play") }).keys("space"))
        .item(PopupItem::new("finder", t("common.showInFinder")).enabled(trk.exists))
        .item(PopupItem::new("note", crate::notes::menu_label(s, Some(tid), "")))
        .separator()
        .item(PopupItem::new("genre", trn(n, "tags.setGenreMenu", &[])).keys(enter_on("genre")))
        .item(PopupItem::new("comments", trn(n, "tags.setCommentMenu", &[])).keys(enter_on("comments")))
        .item(PopupItem::new("color", if n > 1 { trn(n, "colors.menuMany", &[]) } else { t("colors.menu") }).keys(enter_on("color")))
        .item(PopupItem::new("dialog", t("tags.editMenu")).keys("cmd+i"))
        .separator()
        .item(PopupItem::new("cg", trn(n, "tags.clearGenreTitle", &[])))
        .item(PopupItem::new("cc", trn(n, "tags.clearCommentTitle", &[])))
        .item(PopupItem::new("ck", trn(n, "colors.clearTitle", &[])));
    if changed {
        menu = menu.item(PopupItem::new("revert", trn(n, "tags.revertMenu", &[])));
    }
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("play") => toggle_play(s, tid),
        Some("finder") => {
            if let Some(st) = &s.store
                && let Some(t) = st.base.tracks.get(&tid)
            {
                crate::app::reveal(effective_path(&st.eff, t));
            }
        }
        Some("note") => crate::notes::note_dialog(s, tx, Some(tid), ""),
        Some("genre") => start_edit(s, tx, "genre", None),
        Some("comments") => start_edit(s, tx, "comments", None),
        Some("color") => crate::tags::pick_color(s, &ids),
        Some("dialog") => {
            let focus = s.songinfo.field == "comments";
            crate::tags::edit_tags(s, tx, &ids, focus);
        }
        Some("cg") => clear_field(s, &ids, "genre"),
        Some("cc") => clear_field(s, &ids, "comments"),
        Some("ck") => clear_field(s, &ids, "color"),
        Some("revert") => revert(s, &ids),
        _ => {}
    });
}

fn value_menu(s: &mut State, f: Value, n: usize, at: PointerPress, tx: &mut Tx) {
    let field = f["field"].as_str().unwrap_or(s.songinfo.field).to_string();
    let kind = f["kind"].as_str().unwrap_or("all").to_string();
    let n = n as i64;
    let mut menu = PopupMenu::new().item(PopupItem::new("show", trn(n, "tags.showSongs", &[]))).item(PopupItem::new("select", trn(n, "tags.selectSongs", &[]))).separator();
    if field == "color" {
        if kind == "empty" {
            menu = menu.item(PopupItem::new("setall", trn(n, "colors.setForMenu", &[])).enabled(n > 0));
        }
        if kind == "value" {
            menu = menu.item(PopupItem::new("clear", trn(n, "colors.clearTitle", &[])).enabled(n > 0).destructive(true));
        }
    } else {
        if kind == "value" {
            menu = menu.item(PopupItem::new("rename", trn(n, if field == "genre" { "tags.renameGenreMenu" } else { "tags.renameCommentMenu" }, &[])));
        }
        if kind == "empty" && field == "genre" {
            menu = menu.item(PopupItem::new("setall", trn(n, "tags.setGenreForMenu", &[])));
        }
        if kind == "value" || kind == "web" {
            let key = if kind == "web" || field == "comments" { "tags.clearCommentTitle" } else { "tags.clearGenreTitle" };
            menu = menu.item(PopupItem::new("clear", trn(n, key, &[])).destructive(true));
        }
        if kind == "changed" {
            menu = menu.item(PopupItem::new("revert", trn(n, "tags.revertMenu", &[])));
        }
    }
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| {
        let ids = ids_with(s, &f);
        match picked {
            Some("show") => set_filter(s, f.clone()),
            Some("select") => {
                set_filter(s, f.clone());
                select_all(s);
            }
            Some("setall") => {
                set_filter(s, f.clone());
                select_all(s);
                start_edit(s, tx, field_of(&field), None);
            }
            Some("rename") => open_rename(s, tx, field_of(&field), f["value"].as_str().unwrap_or("").to_string(), ids),
            Some("clear") => clear_field(s, &ids, if kind == "web" { "comments" } else { &field }),
            Some("revert") => revert(s, &ids),
            _ => {}
        }
    });
}

fn toggle_play(s: &mut State, id: i64) {
    if s.player.is_current(&format!("t{id}")) {
        player::toggle(s);
    } else if let Some(item) = s.store.as_ref().and_then(|st| st.base.tracks.get(&id)).map(Item::track) {
        player::play(s, item, None);
    }
}

// ---------- rename a value everywhere, unify spellings ----------

pub struct RenameValue {
    pub field: &'static str,
    pub from: String,
    pub ids: Vec<i64>,
    pub edit: TextEdit,
}

fn open_rename(s: &mut State, tx: &mut Tx, field: &'static str, from: String, ids: Vec<i64>) {
    let mut edit = TextEdit::new(&from);
    let n = edit.text.len();
    edit.set_selection(0, n);
    s.modal = Some(Modal::RenameValue(RenameValue { field, from, ids, edit }));
    tx.focus_when_shown("rv-input", false);
}

fn save_rename(s: &mut State) {
    let Some(Modal::RenameValue(d)) = s.modal.take() else { return };
    let Some(st) = &mut s.store else { return };
    let v = d.edit.text.clone();
    let ops = st.tag_ops(&d.ids, d.field, &move |_: &str, _: &Track| v.clone());
    commit_tags(st, ops);
}

pub fn rename_view(s: &State, th: &Theme, d: &RenameValue) -> El {
    let Some(st) = &s.store else { return el() };
    let to = clean_tag(&d.edit.text);
    let into = if to != d.from { st.tag_values(d.field).0.into_iter().find(|(v, _)| *v == to).map(|x| x.1) } else { None };
    let mut body = vec![text_input(&d.edit, theme::body())
        .key("rv-input")
        .single_line()
        .align_y(Align::Center)
        .w_full()
        .h(34.0)
        .min_h(34.0)
        .px(10.0)
        .radius(8.0)
        .fill(th.field)
        .border(1.0, th.border)
        .max_len(crate::model::TAG_MAX)
        .on_edit(|s: &mut State| match &mut s.modal {
            Some(Modal::RenameValue(d)) => &mut d.edit,
            _ => &mut s.scratch_edit,
        })
        .on_submit(|s: &mut State, _tx: &mut Tx| save_rename(s))];
    if let Some(n) = into {
        body.push(text(trn(n as i64, "tags.mergesInto", &[("value", &to)])).font(theme::small()).color(th.muted));
    }
    body.push(text(t("tags.renameHint")).font(theme::small()).color(th.muted).wrap());
    let title = trn(d.ids.len() as i64, if d.field == "genre" { "tags.renameGenreTitle" } else { "tags.renameCommentTitle" }, &[("value", &d.from)]);
    modal::frame(th, &title, false, body, vec![ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close), ui::button(th, "rv-ok", t("tags.addToPlan"), Kind::Primary, Size::Normal, true, save_rename)])
}

/// Genres that differ only in letter case, spaces or punctuation ("Hip-Hop" / "hip hop"), the
/// spelling to suggest keeping first.
pub fn spelling_groups(values: &[(String, usize)]) -> Vec<Vec<(String, usize)>> {
    use unicode_normalization::UnicodeNormalization;
    let mut groups: Vec<(String, Vec<(String, usize)>)> = Vec::new();
    for (v, n) in values {
        let key: String = v.nfkc().collect::<String>().to_lowercase().chars().filter(|c| c.is_alphanumeric()).collect();
        if key.is_empty() {
            continue;
        }
        match groups.iter_mut().find(|g| g.0 == key) {
            Some(g) => g.1.push((v.clone(), *n)),
            None => groups.push((key, vec![(v.clone(), *n)])),
        }
    }
    let pref = |v: &str, n: usize| {
        let words: Vec<&str> = v.split(|c: char| !c.is_alphanumeric()).filter(|w| w.chars().any(char::is_alphabetic)).collect();
        let caps = v == v.to_uppercase() && v != v.to_lowercase() && v.chars().filter(|c| c.is_alphabetic()).count() > 3;
        let title = !caps && !words.is_empty() && words.iter().all(|w| w.chars().next().is_some_and(|c| c.is_uppercase()));
        n as f64 * if title { 1.5 } else { 1.0 } * if caps { 0.5 } else { 1.0 }
    };
    let mut out: Vec<Vec<(String, usize)>> = groups
        .into_iter()
        .map(|g| g.1)
        .filter(|g| g.len() > 1)
        .map(|mut g| {
            g.sort_by(|a, b| pref(&b.0, b.1).partial_cmp(&pref(&a.0, a.1)).unwrap_or(std::cmp::Ordering::Equal).then(b.1.cmp(&a.1)));
            g
        })
        .collect();
    out.sort_by_key(|g| std::cmp::Reverse(g.iter().map(|x| x.1).sum::<usize>()));
    out
}

pub struct Spellings {
    pub groups: Vec<Vec<(String, usize)>>,
    pub on: Vec<bool>,
    pub keep: Vec<usize>,
}

fn open_spellings(s: &mut State) {
    let Some(st) = &mut s.store else { return };
    let groups = spelling_groups(&st.tag_values("genre").0);
    if groups.is_empty() {
        st.toast(t("tags.noSpellings"));
        return;
    }
    let n = groups.len();
    s.modal = Some(Modal::Spellings(Spellings { groups, on: vec![true; n], keep: vec![0; n] }));
}

fn spellings_to_change(d: &Spellings) -> usize {
    d.groups.iter().enumerate().filter(|(i, _)| d.on[*i]).map(|(i, g)| g.iter().enumerate().filter(|(k, _)| *k != d.keep[i]).map(|(_, v)| v.1).sum::<usize>()).sum()
}

fn save_spellings(s: &mut State) {
    let Some(Modal::Spellings(d)) = s.modal.take() else { return };
    let Some(st) = &mut s.store else { return };
    let mut ops = Vec::new();
    for (i, g) in d.groups.iter().enumerate() {
        if !d.on[i] {
            continue;
        }
        let keep = g[d.keep[i]].0.clone();
        let others: HashSet<&str> = g.iter().map(|v| v.0.as_str()).filter(|v| *v != keep).collect();
        let ids: Vec<i64> = live_tracks(&st.base, &st.eff).filter(|t| others.contains(tag_of(&st.eff, t, "genre"))).map(|t| t.id).collect();
        let k = keep.clone();
        ops.extend(st.tag_ops(&ids, "genre", &move |_: &str, _: &Track| k.clone()));
    }
    if ops.is_empty() {
        return;
    }
    let n = ops.iter().map(|o| o["asset"].as_i64()).collect::<HashSet<_>>().len();
    st.commit(json!({ "key": "tags.unifiedTitle", "n": n }), ops, false);
}

fn check_box(th: &Theme, on: bool) -> El {
    el().w(14.0).h(14.0).radius(4.0).center().fill(if on { th.accent } else { th.field }).border(1.0, if on { th.accent } else { th.border }).child(text(if on { "✓" } else { "" }).font(TextStyle::new(10.0, 700.0)).color(th.accent_ink))
}

pub fn spellings_view(th: &Theme, d: &Spellings) -> El {
    let mut list = col().w_full().max_h(420.0).scroll(ScrollSpec { stick_bottom: false }).gap(8.0);
    for (i, g) in d.groups.iter().enumerate() {
        let mut opts = row().flex_wrap().gap(10.0).grow(1.0).shrink().min_w(0.0);
        for (k, (v, n)) in g.iter().enumerate() {
            let on = d.keep[i] == k;
            opts = opts.child(
                row()
                    .key(format!("sp-{i}-{k}"))
                    .gap(6.0)
                    .items_center()
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut State| {
                        if let Some(Modal::Spellings(d)) = &mut s.modal {
                            d.keep[i] = k;
                        }
                    })
                    .child(el().w(14.0).h(14.0).radius(7.0).center().border(1.0, if on { th.accent } else { th.border }).child(el().w(6.0).h(6.0).radius(3.0).fill(if on { th.accent } else { Color::TRANSPARENT })))
                    .child(text(v.clone()).font(theme::body()).color(th.text))
                    .child(ui::count(th, *n as i64, None)),
            );
        }
        let on = d.on[i];
        list = list.child(
            row()
                .w_full()
                .gap(10.0)
                .px(10.0)
                .py(8.0)
                .radius(8.0)
                .fill(th.panel2)
                .items_center()
                .child(check_box(th, on).key(format!("spc-{i}")).cursor(Cursor::Pointer).on_press(move |s: &mut State| {
                    if let Some(Modal::Spellings(d)) = &mut s.modal {
                        d.on[i] = !d.on[i];
                    }
                }))
                .child(opts),
        );
    }
    let k = spellings_to_change(d);
    modal::frame(
        th,
        &trn(d.groups.len() as i64, "tags.spellingsTitle", &[]),
        true,
        vec![text(t("tags.spellingsHint")).font(theme::small()).color(th.muted).wrap(), list],
        vec![
            text(trn(k as i64, "tags.willChange", &[])).font(theme::small()).color(th.muted).grow(1.0),
            ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close),
            ui::button(th, "sp-ok", t("tags.addToPlan"), Kind::Primary, Size::Normal, k > 0, save_spellings),
        ],
    )
}

// ---------- keys ----------

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.songinfo.editor.is_some() {
        return false;
    }
    let m = e.mods;
    if m.cmd && !m.ctrl && !m.alt {
        match &e.key {
            Key::Command('a') => select_all(s),
            Key::Command('i') => {
                let ids = selected_ids(s);
                if !ids.is_empty() {
                    let focus = s.songinfo.field == "comments";
                    crate::tags::edit_tags(s, tx, &ids, focus);
                }
            }
            Key::Command('f') => tx.focus("tg-search", true),
            _ => return false,
        }
        return true;
    }
    if m.ctrl || m.alt {
        return false;
    }
    let r = rows(s);
    match &e.key {
        Key::Down | Key::Up => {
            if r.is_empty() {
                return true;
            }
            let d: i64 = if matches!(e.key, Key::Down) { 1 } else { -1 };
            let base = s.songinfo.anchor.map_or(if d > 0 { -1 } else { r.len() as i64 }, |a| a as i64);
            let i = (base + d).clamp(0, r.len() as i64 - 1) as usize;
            if m.shift {
                select_range(s, i, false);
                tx.scroll_into_view(format!("sr-{}", r[i]));
            } else {
                select_only(s, i, Some(tx));
            }
        }
        Key::Enter | Key::Function(2) => {
            let f = s.songinfo.field;
            start_edit(s, tx, f, None);
        }
        Key::Tab => {
            let i = FIELDS.iter().position(|f| *f == s.songinfo.field).unwrap_or(0);
            set_field(s, FIELDS[(i + if m.shift { 2 } else { 1 }) % 3]);
        }
        Key::Backspace | Key::Delete => {
            let ids = selected_ids(s);
            if !ids.is_empty() {
                let f = s.songinfo.field;
                clear_field(s, &ids, f);
            }
        }
        Key::Escape => s.songinfo.sel.clear(),
        Key::Text(k) if k == " " => {
            if let Some(id) = r.iter().find(|x| s.songinfo.sel.contains(x)).or(r.first()).copied() {
                toggle_play(s, id);
            }
        }
        // Typing on a selected song starts editing the active column with that character.
        Key::Text(k) if k.chars().count() == 1 && !s.songinfo.sel.is_empty() && s.songinfo.field != "color" => {
            let f = s.songinfo.field;
            start_edit(s, tx, f, Some(k.clone()));
        }
        _ => return false,
    }
    true
}

// ---------- view ----------

fn label_for(field: &str, empty: bool) -> String {
    t(match (field, empty) {
        ("genre", true) => "tags.noGenre",
        ("comments", true) => "tags.noComment",
        ("color", true) => "colors.none",
        _ => "tags.allSongs",
    })
}

/// The value list's width: narrower in a narrow window.
fn values_w(s: &State) -> f32 {
    if crate::shell::content_w(s) < 1100.0 { 230.0 } else { 270.0 }
}

/// The song table is narrow: tighter columns and no Added column.
fn narrow(s: &State) -> bool {
    crate::shell::content_w(s) - values_w(s) < 900.0
}

/// The toolbar: genre / comment / colour, the song search and the crate the list is limited to.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let v = &s.songinfo;
    let mut seg = ui::segmented(th);
    for f in FIELDS {
        let label = t(match f {
            "genre" => "common.genre",
            "comments" => "common.comment",
            _ => "common.color",
        });
        seg = seg.child(ui::seg(th, format!("tf-{f}"), label, f == v.field, None, move |s: &mut State| set_field(s, f)));
    }
    let narrow_bar = crate::shell::content_w(s) < 1100.0;
    let mut trailing = vec![
        text_input(&v.query, theme::small())
            .key("tg-search")
            .single_line()
            .align_y(Align::Center)
            .placeholder(t("tags.searchSongs"), th.muted)
            .w(if narrow_bar { 220.0 } else { 260.0 }) // room for the whole placeholder
            .shrink()
            .min_w(110.0)
            .h(28.0)
            .min_h(28.0)
            .px(8.0)
            .radius(6.0)
            .fill(th.field)
            .border(1.0, th.border)
            .on_edit(|s: &mut State| &mut s.songinfo.query),
    ];
    let scope = v.scope.clone().filter(|c| st.eff.crates.contains_key(c));
    if let Some(c) = &scope {
        trailing.push(
            row()
                .key("tg-scope-chip")
                .gap(4.0)
                .pl(10.0)
                .pr(4.0)
                .h(26.0)
                .max_w(200.0)
                .radius(999.0)
                .items_center()
                .fill(th.accent_soft)
                .help(st.eff.path_of(c))
                .child(text(st.eff.crates[c].name.clone()).font(theme::small()).color(th.accent).truncate().shrink())
                .child(el().w(18.0).h(18.0).center().cursor(Cursor::Pointer).help(t("tags.allCrates")).on_press(|s: &mut State| set_scope(s, None)).child(text("×").font(theme::body()).color(th.accent))),
        );
    }
    trailing.push(ui::button_tx(th, "tg-scope", if scope.is_some() { t("tags.otherCrate") } else { t("tags.onlyCrate") }, Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
        s.modal = Some(Modal::PickCrate(PickDialog { title: t("tags.pickCrate"), picker: Picker::default(), purpose: PickFor::TagScope, exclude: HashSet::new(), allow_create: false }));
        tx.focus_when_shown("pick-dialog-input", false);
    }));
    crate::shell::toolbar(s, th, vec![seg], trailing)
}

fn values_panel(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let v = &s.songinfo;
    let field = v.field;
    let scoped = lists(s).1.clone();
    let mut counts: HashMap<String, (Value, usize)> = HashMap::new();
    let (mut empty, mut changed, mut web) = (0, 0, 0);
    for id in &scoped {
        let Some(t) = st.base.tracks.get(id) else { continue };
        let val = value_of(st, t, field);
        if is_empty(&val) {
            empty += 1;
        } else {
            counts.entry(val.to_string()).or_insert((val, 0)).1 += 1;
        }
        if any_changed(st, t) {
            changed += 1;
        }
        if looks_like_web_address(tag_of(&st.eff, t, "comments")) {
            web += 1;
        }
    }
    let is_color = field == "color";
    let q = norm(&v.value_query.text);
    let mut values: Vec<(Value, usize)> = if is_color {
        let mut list: Vec<(Value, usize)> = PALETTE.iter().map(|(c, _)| (json!(c), counts.get(&c.to_string()).map_or(0, |x| x.1))).collect();
        list.extend(counts.values().filter(|(val, _)| !PALETTE.iter().any(|(c, _)| json!(c) == *val)).cloned());
        list
    } else {
        let mut list: Vec<(Value, usize)> = counts.values().cloned().collect();
        list.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| by_name(a.0.as_str().unwrap_or(""), b.0.as_str().unwrap_or(""))));
        list
    };
    if !q.is_empty() {
        values.retain(|(val, _)| norm(&if is_color { color_label(val.as_u64().map(|c| c as u32)) } else { val.as_str().unwrap_or("").to_string() }).contains(&q));
    }
    let hidden = if field == "comments" && q.is_empty() { values.iter().filter(|x| x.1 < 2).count() } else { 0 };
    if hidden > 0 {
        values.retain(|x| x.1 >= 2);
    }
    let cur = &v.filter;
    let is_on = |f: &Value| {
        cur["kind"] == f["kind"] && cur["field"].as_str().unwrap_or(field) == f["field"].as_str().unwrap_or(field) && (f["kind"] != "value" || cur["value"] == f["value"])
    };
    let drop_on = v.drop_on;
    let item = |idx: usize, f: Value, label: El, n: usize, tone: Option<&str>, tip: String| {
        let on = is_on(&f);
        let droppable = matches!(f["kind"].as_str(), Some("value" | "empty"));
        let (f1, f2, f3, f4) = (f.clone(), f.clone(), f.clone(), f.clone());
        let count_tone = match tone {
            Some("warn") if n > 0 => Some("warn"),
            Some("changed") => Some("accent"),
            _ => None,
        };
        let mut r = row()
            .key(format!("tv-{idx}"))
            .w_full()
            .gap(8.0)
            .px(10.0)
            .py(6.0)
            .radius(8.0)
            .items_center()
            .justify_between()
            .fill(if drop_on == Some(idx) { th.accent_soft } else if on { th.accent_soft } else { Color::TRANSPARENT })
            .hover_fill(if on { th.accent_soft } else { th.hover })
            .cursor(Cursor::Pointer)
            .help(tip)
            .opacity(if tone == Some("unused") { 0.55 } else { 1.0 })
            .on_press(move |s: &mut State| {
                let on = {
                    let c = &s.songinfo.filter;
                    c.to_string() == f1.to_string()
                };
                set_filter(s, if on && f1["kind"] != "all" { json!({ "kind": "all" }) } else { f1.clone() });
            })
            .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| value_menu(s, f2.clone(), n, at, tx))
            .child(label.shrink().min_w(0.0))
            .child(ui::count(th, n as i64, count_tone));
        if f["kind"] == "value" && f["field"] != "color" {
            r = r.on_double_press(move |s: &mut State, tx: &mut Tx| {
                let ids = ids_with(s, &f3);
                open_rename(s, tx, field_of(f3["field"].as_str().unwrap_or("genre")), f3["value"].as_str().unwrap_or("").to_string(), ids);
            });
        }
        if droppable {
            r = r
                .accepts_payload(|_: &State, p: &DragPayload| p.is::<SongDrag>())
                .on_payload_hover(move |s: &mut State, h: &PayloadHover, _tx: &mut Tx| {
                    s.songinfo.drop_on = if h.left() { None } else { Some(idx) };
                })
                .on_payload_drop_as(move |s: &mut State, d: &SongDrag, _p: PointerEvent, _tx: &mut Tx| {
                    s.songinfo.drop_on = None;
                    let fld = f4["field"].as_str().unwrap_or("genre").to_string();
                    let val = if f4["kind"] == "value" { f4["value"].clone() } else if fld == "color" { Value::Null } else { json!("") };
                    set_value(s, &d.0, &fld, &val);
                });
        }
        r
    };
    let placeholder = t(match field {
        "genre" => "tags.filterGenres",
        "comments" => "tags.filterComments",
        _ => "tags.filterColors",
    });
    let mut list = col().key("tv-list").w_full().grow(1.0).min_h(0.0).px(10.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    let txt = |s: String| text(s).font(theme::body()).color(th.text).truncate();
    if q.is_empty() {
        list = list.child(item(0, json!({ "kind": "all" }), txt(t("tags.allSongs")), scoped.len(), None, t("tags.allSongs")));
        list = list.child(item(1, json!({ "kind": "empty", "field": field }), txt(label_for(field, true)), empty, if is_color { None } else { Some("warn") }, t("tags.dropToClear")));
        if changed > 0 {
            list = list.child(item(2, json!({ "kind": "changed" }), txt(t("tags.changedInPlan")), changed, Some("changed"), t("tags.changedInPlan")));
        }
        if field == "comments" && web > 0 {
            list = list.child(item(3, json!({ "kind": "web" }), txt(t("tags.webAddresses")), web, Some("warn"), t("tags.webAddressesHint")));
        }
        let count_key = match field {
            "genre" => "tags.genreCount",
            "comments" => "tags.commentCount",
            _ => "colors.count",
        };
        list = list.child(ui::section_label(th, &trn(counts.len() as i64, count_key, &[])));
    }
    for (k, (val, n)) in values.iter().enumerate() {
        let f = json!({ "kind": "value", "field": field, "value": val });
        let (label, tip) = if is_color {
            let c = val.as_u64().map(|c| c as u32);
            (row().gap(6.0).items_center().child(swatch(th, c, 12.0)).child(txt(color_label(c))), color_label(c))
        } else {
            let s = val.as_str().unwrap_or("").to_string();
            (txt(s.clone()), s)
        };
        list = list.child(item(10 + k, f, label, *n, if is_color && *n == 0 { Some("unused") } else { None }, tip));
    }
    if values.is_empty() && !q.is_empty() {
        list = list.child(el().px(10.0).py(6.0).child(text(t("tags.noValueMatches")).font(theme::small()).color(th.muted)));
    }
    if hidden > 0 {
        list = list.child(el().px(10.0).py(6.0).child(text(trn(hidden as i64, "tags.uniqueComments", &[])).font(theme::small()).color(th.muted).wrap()));
    }
    let mut foot = col().w_full().px(10.0).pt(8.0).pb(10.0).border_sides([1.0, 0.0, 0.0, 0.0], th.border_soft);
    if field == "genre" {
        let groups = spelling_groups(&st.tag_values("genre").0).len();
        let mut b = row()
            .key("tv-spell")
            .w_full()
            .gap(6.0)
            .px(10.0)
            .py(5.0)
            .radius(8.0)
            .center()
            .fill(th.panel2)
            .border(1.0, th.border)
            .help(if groups > 0 { t("tags.spellingsHint") } else { t("tags.noSpellings") })
            .child(text(t("tags.spellingsButtonLabel")).font(theme::small()).color(th.text));
        if groups > 0 {
            b = b.child(ui::count(th, groups as i64, Some("warn"))).hover_fill(th.hover).cursor(Cursor::Pointer).on_press(open_spellings);
        } else {
            b = b.opacity(0.45);
        }
        foot = foot.child(b);
    } else if field == "comments" && web > 0 {
        foot = foot.child(ui::button(th, "tv-web", trn(web as i64, "tags.clearWebButton", &[]), Kind::Normal, Size::Small, true, |s: &mut State| {
            let ids = ids_with(s, &json!({ "kind": "web" }));
            clear_field(s, &ids, "comments");
        }));
    }
    col()
        .key("tv-panel")
        .h_full()
        .fill(th.panel)
        .child(
            col().w_full().gap(8.0).px(12.0).pt(12.0).pb(8.0).child(
                text_input(&v.value_query, theme::small())
                    .key("tv-filter")
                    .single_line()
                    .align_y(Align::Center)
                    .placeholder(placeholder, th.muted)
                    .w_full()
                    .h(28.0)
                    .min_h(28.0)
                    .px(8.0)
                    .radius(6.0)
                    .fill(th.field)
                    .border(1.0, th.border)
                    .on_edit(|s: &mut State| &mut s.songinfo.value_query),
            ),
        )
        .child(list)
        .child(foot)
}

fn cell(s: &State, th: &Theme, trk: &Track, f: &'static str, w: f32, first_sel: bool) -> El {
    let st = s.store.as_ref().unwrap();
    let active = s.songinfo.field == f;
    if first_sel
        && let Some(ed) = s.songinfo.editor.as_ref().filter(|e| e.field == f)
    {
        let mixed = ed.common.is_none();
        let mut b = row().w(w).gap(4.0).items_center().child(
            text_input(&ed.edit, theme::small())
                .key("tg-editor")
                .single_line()
                .align_y(Align::Center)
                .placeholder(if mixed { trn(ed.ids.len() as i64, "tags.mixedPlaceholder", &[]) } else { String::new() }, th.muted)
                .grow(1.0)
                .h(28.0)
                .min_h(28.0)
                .px(8.0)
                .radius(6.0)
                .fill(th.field)
                .border(1.0, th.accent)
                .max_len(crate::model::TAG_MAX)
                .on_edit(|s: &mut State| {
                    if s.songinfo.editor.is_none() {
                        return &mut s.scratch_edit;
                    }
                    let ed = s.songinfo.editor.as_mut().unwrap();
                    ed.suggest_open = true;
                    ed.suggest_moved = None;
                    &mut ed.edit
                })
                .on_key_preview(|s: &mut State, e: &KeyEvent, tx: &mut Tx| editor_key(s, e, tx))
                .on_focus_change(|s: &mut State, focused: bool, _tx: &mut Tx| {
                    if !focused && s.songinfo.editor.is_some() {
                        commit_edit(s, 0, None);
                    }
                }),
        );
        if ed.ids.len() > 1 {
            b = b.child(el().px(7.0).py(1.0).radius(999.0).fill(th.accent_soft).child(text(trn(ed.ids.len() as i64, "common.songs", &[])).font(TextStyle::new(11.0, 500.0)).color(th.accent)));
        }
        return b;
    }
    let v = tag_of(&st.eff, trk, f);
    let changed = tag_changed(&st.eff, trk, f);
    let tip = if changed { tr("tags.wasValue", &[("now", &tag_text(v)), ("was", &tag_text(trk.tag(f)))]) } else { v.to_string() };
    let _ = active;
    el().w(w).h(28.0).px(4.0).radius(4.0).items_center().child(text(if v.is_empty() { "—".to_string() } else { v.to_string() }).font(theme::small()).color(if changed { th.accent } else if v.is_empty() { th.muted } else { th.text }).truncate()).help(tip)
}

fn song_row(s: &State, i: usize) -> El {
    let th = Theme::get(s.dark.get());
    let r = rows(s);
    let (Some(st), Some(&id)) = (&s.store, r.get(i)) else { return el() };
    let Some(trk) = st.base.tracks.get(&id) else { return el() };
    let eff = &st.eff;
    let picked = s.songinfo.sel.contains(&id);
    let first_sel = s.songinfo.editor.as_ref().is_some_and(|e| e.ids.first() == Some(&id));
    let current = s.player.is_current(&format!("t{id}"));
    let status: El = if current {
        text(if s.player.engine.playing() { "♪" } else { "❚❚" }).font(theme::small()).color(th.accent)
    } else if any_changed(st, trk) {
        el().w(7.0).h(7.0).radius(4.0).fill(th.accent).help(t("tags.changedInPlan"))
    } else {
        el()
    };
    let color = color_of(eff, trk);
    let recolored = color_changed(eff, trk);
    let color_tip = if recolored { tr("tags.wasValue", &[("now", &color_label(color)), ("was", &color_label(trk.color))]) } else { color_label(color) };
    let narrow = narrow(s);
    let mut title = row().gap(6.0).items_center().min_w(0.0);
    if let Some(m) = crate::notes::mark(st, &th, Some(id), "") {
        title = title.child(m);
    }
    title = title.child(text(trk.name().to_string()).font(theme::medium()).color(th.text).truncate().shrink());
    let mut rw = row()
        .key(format!("sr-{id}"))
        .w_full()
        .h(ROW)
        .gap(if narrow { 8.0 } else { 10.0 })
        .px(14.0)
        .items_center()
        .fill(if picked { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if picked { th.sel } else { th.hover })
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
        .on_press(move |s: &mut State| click_row(s, i, false, false))
        .on_press_with(Mods { shift: true, ..Mods::default() }, move |s: &mut State| click_row(s, i, true, false))
        .on_press_with(Mods { cmd: true, ..Mods::default() }, move |s: &mut State| click_row(s, i, false, true))
        .on_press_with(Mods { cmd: true, shift: true, ..Mods::default() }, move |s: &mut State| click_row(s, i, true, true))
        .on_double_press(move |s: &mut State| toggle_play(s, id))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| row_menu(s, id, i, at, tx))
        .on_drag_payload(move |s: &State| Some(DragPayload::new(SongDrag(if s.songinfo.sel.contains(&id) { selected_ids(s) } else { vec![id] }))))
        .drag_preview_label(trn(if picked { s.songinfo.sel.len() as i64 } else { 1 }, "common.songs", &[]))
        .child(el().w(22.0).center().child(status))
        .child(
            el().w(16.0)
                .h(28.0)
                .center()
                .cursor(Cursor::Pointer)
                .help(color_tip)
                .on_press(move |s: &mut State| {
                    if !s.songinfo.sel.contains(&id) {
                        select_only(s, i, None);
                    }
                    let ids = selected_ids(s);
                    crate::tags::pick_color(s, &ids);
                })
                .child(swatch(&th, color, 12.0).border(if recolored { 2.0 } else { 0.0 }, th.accent)),
        )
        .child(col().grow(1.3).shrink().min_w(0.0).child(title).child(text(if trk.artist.is_empty() { "—".to_string() } else { trk.artist.clone() }).font(theme::small()).color(th.muted).truncate()))
        .child(text(crate::fmt::bpm(trk.bpm)).font(theme::nums(theme::body())).color(th.text).w(if narrow { 40.0 } else { 44.0 }).align(Align::End))
        .child(text(if trk.key.is_empty() { "–".to_string() } else { trk.key.clone() }).font(theme::body()).color(th.text).w(if narrow { 36.0 } else { 40.0 }))
        .child(cell(s, &th, trk, "genre", if narrow { 150.0 } else { 180.0 }, first_sel))
        .child(cell(s, &th, trk, "comments", if narrow { 200.0 } else { 240.0 }, first_sel));
    if !narrow {
        rw = rw.child(text(crate::fmt::date(trk.added_at)).font(theme::nums(theme::small())).color(th.muted).w(78.0).align(Align::End));
    }
    rw
}

fn songs_panel(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let v = &s.songinfo;
    let field = v.field;
    let r = rows(s);
    let f = &v.filter;
    let ff = f["field"].as_str().unwrap_or(field);
    let name = match f["kind"].as_str() {
        Some("value") => {
            let val = if ff == "color" { color_label(f["value"].as_u64().map(|c| c as u32)) } else { value_text(f.get("value")) };
            tr(
                match ff {
                    "genre" => "tags.titleGenre",
                    "comments" => "tags.titleComment",
                    _ => "tags.titleColor",
                },
                &[("value", &val)],
            )
        }
        Some("empty") => label_for(ff, true),
        Some("changed") => t("tags.changedInPlan"),
        Some("web") => t("tags.webAddresses"),
        _ => t("tags.allSongs"),
    };
    let scope = v.scope.clone().filter(|c| st.eff.crates.contains_key(c));
    let mut sub = trn(r.len() as i64, "common.songs", &[]);
    if let Some(c) = &scope {
        sub.push_str(&format!(" · {}", tr("tags.inCrate", &[("crate", &st.eff.path_of(c))])));
    }
    let hint = t(match field {
        "genre" => "tags.selectHintGenre",
        "comments" => "tags.selectHintComment",
        _ => "tags.selectHintColor",
    });
    let mut p = col().key("tg-songs").grow(1.0).shrink().min_w(0.0).h_full().child(
        row()
            .w_full()
            .gap(10.0)
            .px(16.0)
            .pt(12.0)
            .pb(10.0)
            .items_end()
            .child(text(name).font(TextStyle::new(15.0, 600.0)).color(th.text).truncate().shrink())
            .child(row().gap(4.0).items_center().child(text(sub).font(theme::small()).color(th.muted).truncate().shrink()).child(text(" ⓘ").font(theme::small()).color(th.muted).help(format!("{hint}\n\n{}", t("tags.dropHint"))))),
    );
    let n = v.sel.len();
    if n > 0 {
        let ids = selected_ids(s);
        let changed = ids.iter().any(|id| st.base.tracks.get(id).is_some_and(|t| any_changed(st, t)));
        let mut bar = row()
            .w_full()
            .gap(8.0)
            .px(16.0)
            .pb(10.0)
            .items_center()
            .flex_wrap()
            .child(text(trn(n as i64, "crates.songsSelected", &[])).font(theme::small()).color(th.muted))
            .child(ui::button_tx(th, "tg-sg", t("tags.setGenre"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| start_edit(s, tx, "genre", None)))
            .child(ui::button_tx(th, "tg-sc", t("tags.setComment"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| start_edit(s, tx, "comments", None)))
            .child(ui::button(th, "tg-col", t("colors.button"), Kind::Normal, Size::Small, true, |s: &mut State| {
                let ids = selected_ids(s);
                crate::tags::pick_color(s, &ids);
            }))
            .child(ui::button_tx(th, "tg-more", t("tags.moreEdits"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
                let ids = selected_ids(s);
                let focus = s.songinfo.field == "comments";
                crate::tags::edit_tags(s, tx, &ids, focus);
            }));
        if changed {
            bar = bar.child(ui::button(th, "tg-revert", t("tags.revert"), Kind::Normal, Size::Small, true, |s: &mut State| {
                let ids = selected_ids(s);
                revert(s, &ids);
            }));
        }
        p = p.child(bar.child(ui::button(th, "tg-deselect", t("crates.deselect"), Kind::Ghost, Size::Small, true, |s: &mut State| s.songinfo.sel.clear())));
    }
    let narrow = narrow(s);
    let head = |by: &'static str, label: String, w: Option<f32>, right: bool| {
        let sorted = v.sort_by == by;
        let lab = format!("{}{}", label.to_uppercase(), if sorted { if v.sort_desc { " ↓" } else { " ↑" } } else { "" });
        let tx = text(lab).font(TextStyle::new(11.0, 600.0)).color(if by == field { th.accent } else if sorted { th.text } else { th.muted }).truncate();
        let tx = if right { tx.align(Align::End) } else { tx };
        let e = match w {
            Some(w) => tx.w(w),
            None => tx.grow(1.3).shrink().min_w(0.0),
        };
        e.key(format!("th-{by}")).cursor(Cursor::Pointer).on_press(move |s: &mut State| {
            let v = &mut s.songinfo;
            v.sort_desc = v.sort_by == by && !v.sort_desc;
            v.sort_by = by.to_string();
            let j = json!({ "by": by, "desc": v.sort_desc });
            s.prefs.set("tags.sort", j);
        })
    };
    let mut hr = row()
        .w_full()
        .h(30.0)
        .gap(if narrow { 8.0 } else { 10.0 })
        .px(14.0)
        .items_center()
        .border_sides([1.0, 0.0, 1.0, 0.0], th.border_soft)
        .child(el().w(22.0))
        .child(head("color", "●".into(), Some(16.0), false))
        .child(head("artist", t("common.titleArtist"), None, false))
        .child(head("bpm", "BPM".into(), Some(if narrow { 40.0 } else { 44.0 }), true))
        .child(head("key", "Key".into(), Some(if narrow { 36.0 } else { 40.0 }), false))
        .child(head("genre", t("common.genre"), Some(if narrow { 150.0 } else { 180.0 }), false))
        .child(head("comments", t("common.comment"), Some(if narrow { 200.0 } else { 240.0 }), false));
    if !narrow {
        hr = hr.child(head("added", t("tags.added"), Some(78.0), true));
    }
    p = p.child(hr);
    if r.is_empty() {
        return p.child(el().w_full().py(40.0).center().child(text(if v.query.text.is_empty() { t("tags.noSongs") } else { t("tags.noSongMatches") }).font(theme::body()).color(th.muted)));
    }
    let version = lists(s).0;
    p.child(
        col().key("tg-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(
            col()
                .key("tg-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(r.len(), ROW, |s: &State, i| rows(s).get(i).map_or_else(|| format!("sr-x{i}"), |id| format!("sr-{id}")).into(), song_row)
                .virtual_rows_version(version),
        ),
    )
}

/// A crate picked as the list's scope.
pub fn on_picked(s: &mut State, id: Id) {
    set_scope(s, Some(id));
}

pub fn view(s: &State, th: &Theme) -> El {
    if s.store.is_none() {
        return el();
    }
    row()
        .key("view-tags")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_stretch()
        .child(values_panel(s, th).w(values_w(s)))
        .child(el().w(1.0).h_full().fill(th.border_soft))
        .child(songs_panel(s, th))
}
