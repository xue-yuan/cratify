//! Editing songs' genre, comment and colour (tagEditor.js, colors.js): the edit dialog for one or
//! many songs with genre suggestions, the colour palette, and the titles of such changes. Every edit
//! is a setTag / setColor op in the plan.

use crate::app::State;
use crate::i18n::{t, tr, trn};
use crate::modal::{self, Modal};
use crate::model::analysis::color_of;
use crate::model::plan_text::tag_text;
use crate::model::{PALETTE, TAG_MAX, Track, clean_tag, color_key, color_label};
use crate::store::Store;
use crate::theme::{self, Theme};
use crate::ui::{self, Keys, Kind, Size};
use rune::{Align, Color, Cursor, El, Key, KeyEvent, PopupItem, PopupMenu, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

// ---------- titles ----------

/// The title of a change that recolours songs (the colour's name is made when shown).
pub fn color_change_title(ops: &[Value]) -> Value {
    let n = ops.iter().map(|o| o["asset"].as_i64()).collect::<HashSet<_>>().len();
    let values: HashSet<Option<u32>> = ops.iter().map(|o| color_key(o["value"].as_u64().map(|v| v as u32))).collect();
    if values.len() != 1 {
        return json!({ "key": "colors.editedTitle", "n": n });
    }
    match values.into_iter().next().flatten() {
        None => json!({ "key": "colors.clearTitle", "n": n }),
        Some(v) => json!({ "key": "colors.setTitle", "n": n, "params": { "color": { "color": v } } }),
    }
}

/// The title of a change that edits genres, comments and / or colours.
pub fn tag_change_title(ops: &[Value]) -> Value {
    let songs = ops.iter().map(|o| o["asset"].as_i64()).collect::<HashSet<_>>().len();
    let colors = ops.iter().filter(|o| o["type"] == "setColor").count();
    if colors == ops.len() {
        return color_change_title(ops);
    }
    if colors > 0 {
        return json!({ "key": "tags.editedSongs", "n": songs });
    }
    let fields: HashSet<&str> = ops.iter().filter_map(|o| o["field"].as_str()).collect();
    if fields.len() > 1 {
        return json!({ "key": "tags.editedSongs", "n": songs });
    }
    if fields.contains("genre") {
        let values: HashSet<&str> = ops.iter().filter_map(|o| o["value"].as_str()).collect();
        if values.len() == 1 {
            let v = values.into_iter().next().unwrap_or("");
            return if v.is_empty() { json!({ "key": "tags.clearGenreTitle", "n": songs }) } else { json!({ "key": "tags.setGenreTitle", "n": songs, "params": { "value": v } }) };
        }
        return json!({ "key": "tags.genresEdited", "n": songs });
    }
    if ops.iter().all(|o| o["value"].as_str().unwrap_or("").is_empty()) { json!({ "key": "tags.clearCommentTitle", "n": songs }) } else { json!({ "key": "tags.commentsEdited", "n": songs }) }
}

/// Stages genre / comment / colour ops as one change; tells when nothing would change.
pub fn commit_tags(st: &mut Store, ops: Vec<Value>) -> Option<String> {
    if ops.is_empty() {
        st.toast(t("tags.nothingChanges"));
        return None;
    }
    let title = tag_change_title(&ops);
    st.commit(title, ops, false)
}

fn editable(st: &Store, ids: &[i64]) -> Vec<i64> {
    ids.iter().copied().filter(|id| st.can_tag(st.base.tracks.get(id))).collect()
}

// ---------- swatches ----------

pub fn swatch(th: &Theme, v: Option<u32>, size: f32) -> El {
    match color_key(v) {
        Some(k) => el().w(size).h(size).radius(size / 2.0).fill(Color::srgb(k)).border(1.0, Color::BLACK.alpha(0.25)),
        None => el().w(size).h(size).radius(size / 2.0).border(1.5, th.border),
    }
}

fn palette() -> Vec<Option<u32>> {
    PALETTE.iter().map(|(v, _)| Some(*v)).chain(std::iter::once(None)).collect()
}

// ---------- the colour palette ----------

pub struct ColorDialog {
    pub ids: Vec<i64>,
    pub index: usize,
    /// The songs' common colour (marked), None when they differ.
    pub current: Option<Option<u32>>,
    /// A hot cue's colour instead of songs': (song, slot, the cue).
    pub cue: Option<(i64, usize, crate::model::Cue)>,
}

fn choices(d: &ColorDialog) -> (Vec<Option<u32>>, usize) {
    if d.cue.is_some() { (crate::model::CUE_COLORS.iter().map(|(c, _)| Some(*c)).collect(), 9) } else { (palette(), 10) }
}

fn label_of(d: &ColorDialog, v: Option<u32>) -> String {
    match (&d.cue, v) {
        (Some(_), Some(c)) => crate::model::cue_color_label(c),
        _ => color_label(v),
    }
}

/// Choose a colour for hot cue `slot` of song `id`.
pub fn pick_cue_color(s: &mut State, id: i64, slot: usize, cue: crate::model::Cue) {
    let index = crate::model::CUE_COLORS.iter().position(|(c, _)| *c == cue.color).unwrap_or(0);
    s.modal = Some(Modal::Color(ColorDialog { ids: vec![id], index, current: Some(Some(cue.color)), cue: Some((id, slot, cue)) }));
}

/// Choose a colour for these songs and stage it.
pub fn pick_color(s: &mut State, ids: &[i64]) {
    let Some(st) = &mut s.store else { return };
    let ids = editable(st, ids);
    if ids.is_empty() {
        st.toast_danger(t("tags.nothingEditable"));
        return;
    }
    let values: HashSet<Option<u32>> = ids.iter().filter_map(|id| st.base.tracks.get(id)).map(|tr| color_key(color_of(&st.eff, tr))).collect();
    let current = (values.len() == 1).then(|| values.into_iter().next().flatten());
    let index = current.flatten().and_then(|c| palette().iter().position(|v| *v == Some(c))).unwrap_or(0);
    s.modal = Some(Modal::Color(ColorDialog { ids, index, current, cue: None }));
}

fn choose_color(s: &mut State, i: usize) {
    let Some(Modal::Color(d)) = s.modal.take() else { return };
    let Some(st) = &mut s.store else { return };
    let (list, _) = choices(&d);
    if let Some((id, slot, cue)) = &d.cue {
        if let Some(Some(color)) = list.get(i) {
            let c = crate::model::Cue { color: *color, ..cue.clone() };
            st.set_cue(*id, *slot, Some(&c));
        }
        return;
    }
    let ops = st.color_ops(&d.ids, palette()[i]);
    if ops.is_empty() {
        st.toast(t("tags.nothingChanges"));
        return;
    }
    let title = color_change_title(&ops);
    st.commit(title, ops, false);
}

pub fn color_key_event(s: &mut State, e: &KeyEvent) -> bool {
    let Some(Modal::Color(d)) = &mut s.modal else { return false };
    let (list, cols) = choices(d);
    let n = list.len();
    match &e.key {
        Key::Right => d.index = (d.index + 1).min(n - 1),
        Key::Left => d.index = d.index.saturating_sub(1),
        Key::Down => d.index = (d.index + cols).min(n - 1),
        Key::Up => d.index = d.index.saturating_sub(cols),
        Key::Enter => {
            let i = d.index;
            choose_color(s, i);
        }
        Key::Text(k) if k == " " => {
            let i = d.index;
            choose_color(s, i);
        }
        Key::Backspace | Key::Delete if d.cue.is_none() => choose_color(s, n - 1),
        _ => return false,
    }
    true
}

pub fn color_view(th: &Theme, d: &ColorDialog) -> El {
    let (cells, cols) = choices(d);
    let mut grid = col().gap(4.0);
    for (r, chunk) in cells.chunks(cols).enumerate() {
        let mut line = row().gap(4.0);
        for (c, v) in chunk.iter().enumerate() {
            let i = r * cols + c;
            let current = d.current.is_some_and(|cur| color_key(cur) == color_key(*v));
            line = line.child(
                el().key(format!("pal-{i}"))
                    .w(26.0)
                    .h(26.0)
                    .radius(6.0)
                    .center()
                    .fill(if i == d.index { th.hover } else { Color::TRANSPARENT })
                    .border(if current { 2.0 } else { 0.0 }, th.accent)
                    .cursor(Cursor::Pointer)
                    .help(label_of(d, *v))
                    .on_press(move |s: &mut State| choose_color(s, i))
                    .child(swatch(th, *v, 16.0)),
            );
        }
        grid = grid.child(line);
    }
    let title = match &d.cue {
        Some((_, slot, _)) => tr("cues.colorTitle", &[("slot", &(slot + 1))]),
        None if d.ids.len() > 1 => trn(d.ids.len() as i64, "colors.forSongs", &[]),
        None => t("colors.menu"),
    };
    let current = cells.get(d.index).copied().flatten();
    modal::frame(th, &title, false, vec![grid, text(label_of(d, current)).font(theme::small()).color(th.muted)], vec![ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close)])
}

// ---------- the edit dialog ----------

#[derive(Clone, Copy, PartialEq)]
pub enum CommentMode {
    Set,
    Prepend,
    Append,
    Replace,
    Clear,
}

pub struct TagDialog {
    pub ids: Vec<i64>,
    pub genre: TextEdit,
    pub genre_common: Option<String>,
    pub genre_touched: bool,
    pub genre_cleared: bool,
    pub genre_focused: bool,
    /// The suggestion the arrows moved to (None: the best match for the text).
    pub suggest_moved: Option<usize>,
    pub suggest_open: bool,
    pub comment: TextEdit,
    pub comment_common: Option<String>,
    pub comment_touched: bool,
    pub mode: CommentMode,
    pub find: TextEdit,
    pub repl: TextEdit,
    pub match_case: bool,
    /// Some(colour) once a colour is clicked (None inside: no colour).
    pub color_choice: Option<Option<u32>>,
}

/// Edits the genre and comment (and colour) of these songs. With several songs, a field left alone
/// stays as each song has it.
pub fn edit_tags(s: &mut State, tx: &mut Tx, ids: &[i64], focus_comment: bool) {
    let Some(st) = &mut s.store else { return };
    let ids = editable(st, ids);
    if ids.is_empty() {
        st.toast_danger(t("tags.nothingEditable"));
        return;
    }
    let common = |field: &str| {
        let values: HashSet<&str> = ids.iter().filter_map(|id| st.base.tracks.get(id)).map(|tr| crate::model::analysis::tag_of(&st.eff, tr, field)).collect();
        (values.len() == 1).then(|| values.into_iter().next().unwrap_or("").to_string())
    };
    let (genre_common, comment_common) = (common("genre"), common("comments"));
    let sel = |v: &Option<String>| {
        let mut e = TextEdit::new(v.as_deref().unwrap_or(""));
        let n = e.text.len();
        e.set_selection(0, n);
        e
    };
    let d = TagDialog {
        ids,
        genre: sel(&genre_common),
        genre_common,
        genre_touched: false,
        genre_cleared: false,
        genre_focused: false,
        suggest_moved: None,
        suggest_open: false,
        comment: sel(&comment_common),
        comment_common,
        comment_touched: false,
        mode: CommentMode::Set,
        find: TextEdit::default(),
        repl: TextEdit::default(),
        match_case: false,
        color_choice: None,
    };
    s.modal = Some(Modal::Tags(Box::new(d)));
    tx.focus_when_shown(if focus_comment { "tag-comment" } else { "tag-genre" }, false);
}

/// Genre suggestions for the typed text: (value, typed-as-is), and the one to take on Return.
fn suggestions(st: &Store, typed: &str) -> (Vec<(String, bool)>, Option<usize>) {
    let q = clean_tag(typed);
    let key = q.to_lowercase();
    let (values, _) = st.tag_values("genre");
    let mut items: Vec<(String, bool)> = if key.is_empty() {
        values.iter().take(8).map(|(v, _)| (v.clone(), false)).collect()
    } else {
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
        let mut m: Vec<(u8, usize, &String)> = values.iter().map(|(v, n)| (rank(v), *n, v)).filter(|x| x.0 < 9).collect();
        m.sort_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1)));
        m.into_iter().take(8).map(|(_, _, v)| (v.clone(), false)).collect()
    };
    if !q.is_empty() && !items.iter().any(|(v, _)| *v == q) {
        items.push((q.clone(), true));
    }
    let best = if key.is_empty() { None } else { items.iter().position(|(v, typed)| !typed && v.to_lowercase().starts_with(&key)) };
    let active = best.or_else(|| items.iter().position(|(_, typed)| *typed));
    (items, active)
}

fn tag_dialog(s: &mut State) -> Option<&mut TagDialog> {
    match &mut s.modal {
        Some(Modal::Tags(d)) => Some(d),
        _ => None,
    }
}

/// What the comment fields ask for: current comment → new comment, or None for no change.
fn comment_edit(d: &TagDialog) -> Option<Box<dyn Fn(&str) -> String>> {
    let add = clean_tag(&d.comment.text);
    match d.mode {
        CommentMode::Set => {
            let set = d.comment_touched && (!add.is_empty() || d.comment_common.is_some());
            let text = d.comment.text.clone();
            set.then(|| Box::new(move |_: &str| text.clone()) as Box<dyn Fn(&str) -> String>)
        }
        CommentMode::Prepend => (!add.is_empty()).then(|| Box::new(move |cur: &str| if cur.is_empty() { add.clone() } else { format!("{add} {cur}") }) as Box<dyn Fn(&str) -> String>),
        CommentMode::Append => (!add.is_empty()).then(|| Box::new(move |cur: &str| if cur.is_empty() { add.clone() } else { format!("{cur} {add}") }) as Box<dyn Fn(&str) -> String>),
        CommentMode::Replace => {
            let (find, repl, case) = (d.find.text.clone(), d.repl.text.clone(), d.match_case);
            (!find.is_empty()).then(|| Box::new(move |cur: &str| replace_text(cur, &find, &repl, case)) as Box<dyn Fn(&str) -> String>)
        }
        CommentMode::Clear => Some(Box::new(|_: &str| String::new())),
    }
}

/// `find` replaced by `repl` everywhere in `text`; letter case counts only with `match_case`.
pub fn replace_text(text: &str, find: &str, repl: &str, match_case: bool) -> String {
    if find.is_empty() {
        return text.to_string();
    }
    if match_case {
        return text.replace(find, repl);
    }
    let (lower, f) = (text.to_lowercase(), find.to_lowercase());
    if lower.len() != text.len() {
        return text.replace(find, repl); // case folding changed the length: keep it simple and exact
    }
    let mut out = String::new();
    let mut i = 0;
    while let Some(p) = lower[i..].find(&f) {
        out.push_str(&text[i..i + p]);
        out.push_str(repl);
        i += p + f.len();
    }
    out.push_str(&text[i..]);
    out
}

fn dialog_ops(st: &Store, d: &TagDialog) -> Vec<Value> {
    let mut ops = Vec::new();
    if let Some(c) = d.color_choice {
        ops.extend(st.color_ops(&d.ids, c));
    }
    let genre_set = d.genre_touched && (!clean_tag(&d.genre.text).is_empty() || d.genre_common.is_some() || d.genre_cleared);
    if genre_set {
        let g = d.genre.text.clone();
        ops.extend(st.tag_ops(&d.ids, "genre", &move |_: &str, _: &Track| g.clone()));
    }
    if let Some(f) = comment_edit(d) {
        ops.extend(st.tag_ops(&d.ids, "comments", &move |cur: &str, _: &Track| f(cur)));
    }
    ops
}

fn save_tags(s: &mut State) {
    let Some(Modal::Tags(d)) = &s.modal else { return };
    let Some(st) = &s.store else { return };
    let ops = dialog_ops(st, d);
    if ops.is_empty() {
        return;
    }
    s.modal = None;
    if let Some(st) = &mut s.store {
        commit_tags(st, ops);
    }
}

fn accept_suggestion(s: &mut State, i: Option<usize>) -> bool {
    let Some(st) = &s.store else { return false };
    let Some(d) = (match &s.modal {
        Some(Modal::Tags(d)) => Some(d),
        _ => None,
    }) else {
        return false;
    };
    let (items, best) = suggestions(st, &d.genre.text);
    let Some((v, _)) = i.or(d.suggest_moved).or(best).and_then(|i| items.get(i)).cloned() else { return false };
    if let Some(d) = tag_dialog(s) {
        d.genre = TextEdit::new(&v);
        let n = d.genre.text.len();
        d.genre.set_caret(n);
        d.genre_touched = true;
        d.suggest_open = false;
        d.suggest_moved = None;
    }
    true
}

/// ↑ ↓ Return Tab Esc in the genre field while its list is open (↓ also opens it).
fn genre_key(s: &mut State, e: &KeyEvent) -> bool {
    let n = match (&s.store, &s.modal) {
        (Some(st), Some(Modal::Tags(d))) => suggestions(st, &d.genre.text).0.len(),
        _ => return false,
    };
    let best = match (&s.store, &s.modal) {
        (Some(st), Some(Modal::Tags(d))) => suggestions(st, &d.genre.text).1,
        _ => None,
    };
    let Some(d) = tag_dialog(s) else { return false };
    match e.key {
        Key::Down if !d.suggest_open => {
            d.suggest_open = n > 0;
            true
        }
        Key::Down | Key::Up if d.suggest_open && n > 0 => {
            let cur = d.suggest_moved.or(best);
            d.suggest_moved = Some(match (e.key == Key::Down, cur) {
                (true, Some(c)) => (c + 1) % n,
                (true, None) => 0,
                (false, Some(c)) => (c + n - 1) % n,
                (false, None) => n - 1,
            });
            true
        }
        Key::Enter | Key::Tab if d.suggest_open && (d.suggest_moved.is_some() || best.is_some()) => accept_suggestion(s, None),
        Key::Escape if d.suggest_open => {
            d.suggest_open = false;
            true
        }
        _ => false,
    }
}

fn field(th: &Theme, edit: &TextEdit, key: &'static str, placeholder: String) -> El {
    text_input(edit, theme::body())
        .key(key)
        .single_line()
        .align_y(Align::Center)
        .placeholder(placeholder, th.muted)
        .w_full()
        .h(32.0)
        .min_h(32.0)
        .px(10.0)
        .radius(8.0)
        .fill(th.field)
        .border(1.0, th.border)
        .max_len(TAG_MAX)
}

/// "House 8 · Tech House 4 · +2" for the values these songs have now.
fn value_summary(st: &Store, ids: &[i64], field: &str) -> String {
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for id in ids {
        if let Some(tr) = st.base.tracks.get(id) {
            *counts.entry(crate::model::analysis::tag_of(&st.eff, tr, field).to_string()).or_default() += 1;
        }
    }
    let mut top: Vec<(String, usize)> = counts.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1));
    let text = top.iter().take(3).map(|(v, n)| format!("{} {n}", tag_text(v))).collect::<Vec<_>>().join(" · ");
    if top.len() > 3 { format!("{text}{}", trn(top.len() as i64 - 3, "summary.moreValues", &[])) } else { text }
}

fn mode_menu(s: &mut State, tx: &mut Tx) {
    let Some(d) = tag_dialog(s) else { return };
    let cur = match d.mode {
        CommentMode::Set => "set",
        CommentMode::Prepend => "prepend",
        CommentMode::Append => "append",
        CommentMode::Replace => "replace",
        CommentMode::Clear => "clear",
    };
    let opts = [("set", "tags.modeSet"), ("prepend", "tags.modePrepend"), ("append", "tags.modeAppend"), ("replace", "tags.modeReplace"), ("clear", "tags.modeClear")];
    let menu = PopupMenu::picker(opts.iter().map(|(k, l)| (k.to_string(), t(l))), cur);
    tx.popup_menu(menu, "tag-mode", |s: &mut State, picked: Option<&str>, tx: &mut Tx| {
        let Some(d) = tag_dialog(s) else { return };
        let mode = match picked {
            Some("set") => CommentMode::Set,
            Some("prepend") => CommentMode::Prepend,
            Some("append") => CommentMode::Append,
            Some("replace") => CommentMode::Replace,
            Some("clear") => CommentMode::Clear,
            _ => return,
        };
        d.mode = mode;
        d.comment = TextEdit::new(if mode == CommentMode::Set { d.comment_common.as_deref().unwrap_or("") } else { "" });
        d.comment_touched = false;
        tx.focus_when_shown(if mode == CommentMode::Replace { "tag-find" } else { "tag-comment" }, false);
    });
}

pub fn tags_view(s: &State, th: &Theme, d: &TagDialog) -> El {
    let Some(st) = &s.store else { return el() };
    let n = d.ids.len();
    let label = |s: String| text(s.to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted);
    let now = |s: String| text(s).font(theme::small()).color(th.muted).wrap();
    // Genre with its suggestions.
    let genre_input = field(th, &d.genre, "tag-genre", if d.genre_common.is_none() { t("tags.keepEachGenre") } else { t("tags.noGenrePlaceholder") })
        .on_edit(|s: &mut State| {
            if tag_dialog(s).is_none() {
                return &mut s.scratch_edit;
            }
            let d = tag_dialog(s).unwrap();
            d.genre_touched = true;
            d.genre_cleared = false;
            d.suggest_open = true;
            d.suggest_moved = None;
            &mut d.genre
        })
        .on_submit(|s: &mut State, _tx: &mut Tx| save_tags(s))
        .on_focus_change(|s: &mut State, f: bool, _tx: &mut Tx| {
            if let Some(d) = tag_dialog(s) {
                d.genre_focused = f;
                if !f {
                    d.suggest_open = false;
                }
            }
        });
    let mut genre = col().w_full().gap(6.0).child(
        row().w_full().items_center().justify_between().child(label(t("common.genre"))).child(ui::button(th, "tag-clear", t("tags.clear"), Kind::Ghost, Size::Tiny, true, |s: &mut State| {
            if let Some(d) = tag_dialog(s) {
                d.genre = TextEdit::default();
                d.genre_touched = true;
                d.genre_cleared = true;
            }
        })),
    );
    genre = genre.child(col().w_full().on_key_preview(|s: &mut State, e: &KeyEvent, _tx: &mut Tx| genre_key(s, e)).child(genre_input));
    if d.suggest_open && d.genre_focused {
        let (items, best) = suggestions(st, &d.genre.text);
        let active = d.suggest_moved.or(best);
        let (_, by) = st.tag_values("genre");
        let _ = by;
        let counts: std::collections::HashMap<String, usize> = st.tag_values("genre").0.into_iter().collect();
        let mut list = col().w_full().padding(4.0).radius(8.0).fill(th.panel).border(1.0, th.border);
        for (i, (v, typed)) in items.iter().enumerate() {
            let it = row().key(format!("sg-{i}")).w_full().px(10.0).py(6.0).radius(6.0).items_center().justify_between().cursor(Cursor::Pointer).fill(if Some(i) == active { th.accent_soft } else { Color::TRANSPARENT }).on_press(move |s: &mut State| {
                accept_suggestion(s, Some(i));
            });
            list = list.child(if *typed {
                it.child(text(tr("tags.useTyped", &[("value", v)])).font(theme::body()).color(th.ok))
            } else {
                it.child(text(v.clone()).font(theme::body()).color(th.text).truncate().shrink()).child(text(counts.get(v).map_or(String::new(), |n| n.to_string())).font(theme::small()).color(th.muted))
            });
        }
        if !items.is_empty() {
            genre = genre.child(list);
        }
    }
    if n > 1 {
        genre = genre.child(now(tr("tags.now", &[("values", &value_summary(st, &d.ids, "genre"))])));
    }
    // Comment.
    let mode_label = t(match d.mode {
        CommentMode::Set => "tags.modeSet",
        CommentMode::Prepend => "tags.modePrepend",
        CommentMode::Append => "tags.modeAppend",
        CommentMode::Replace => "tags.modeReplace",
        CommentMode::Clear => "tags.modeClear",
    });
    let mut comment = col().w_full().gap(6.0).child(
        row().w_full().items_center().justify_between().child(label(t("common.comment"))).child(
            row()
                .key("tag-mode")
                .gap(6.0)
                .px(10.0)
                .h(26.0)
                .radius(6.0)
                .items_center()
                .fill(th.field)
                .border(1.0, th.border)
                .cursor(Cursor::Pointer)
                .on_press(mode_menu)
                .child(text(mode_label).font(theme::small()).color(th.text))
                .child(text("⌄").font(theme::small()).color(th.muted)),
        ),
    );
    match d.mode {
        CommentMode::Replace => {
            comment = comment
                .child(field(th, &d.find, "tag-find", t("tags.find")).on_edit(|s: &mut State| {
                    if tag_dialog(s).is_none() {
                        return &mut s.scratch_edit;
                    }
                    &mut tag_dialog(s).unwrap().find
                }).on_submit(|s: &mut State, _tx: &mut Tx| save_tags(s)))
                .child(field(th, &d.repl, "tag-repl", t("tags.replaceWith")).on_edit(|s: &mut State| {
                    if tag_dialog(s).is_none() {
                        return &mut s.scratch_edit;
                    }
                    &mut tag_dialog(s).unwrap().repl
                }).on_submit(|s: &mut State, _tx: &mut Tx| save_tags(s)))
                .child(
                    row()
                        .key("tag-case")
                        .gap(6.0)
                        .items_center()
                        .cursor(Cursor::Pointer)
                        .on_press(|s: &mut State| {
                            if let Some(d) = tag_dialog(s) {
                                d.match_case = !d.match_case;
                            }
                        })
                        .child(el().w(14.0).h(14.0).radius(4.0).center().fill(if d.match_case { th.accent } else { th.field }).border(1.0, if d.match_case { th.accent } else { th.border }).child(text(if d.match_case { "✓" } else { "" }).font(TextStyle::new(10.0, 700.0)).color(th.accent_ink)))
                        .child(text(t("tags.matchCase")).font(theme::small()).color(th.muted)),
                );
        }
        CommentMode::Clear => comment = comment.child(now(trn(n as i64, "tags.clearCommentTitle", &[]))),
        _ => {
            let ph = if d.mode == CommentMode::Set { if d.comment_common.is_none() { t("tags.keepEachComment") } else { t("tags.noCommentPlaceholder") } } else { t("tags.textToAdd") };
            comment = comment.child(
                field(th, &d.comment, "tag-comment", ph)
                    .on_edit(|s: &mut State| {
                        if tag_dialog(s).is_none() {
                            return &mut s.scratch_edit;
                        }
                        let d = tag_dialog(s).unwrap();
                        d.comment_touched = true;
                        &mut d.comment
                    })
                    .on_submit(|s: &mut State, _tx: &mut Tx| save_tags(s)),
            );
        }
    }
    if n > 1 {
        comment = comment.child(now(tr("tags.now", &[("values", &value_summary(st, &d.ids, "comments"))])));
    }
    // Colour: left alone unless a colour is clicked (clicking it again leaves it alone again).
    let colors: HashSet<Option<u32>> = d.ids.iter().filter_map(|id| st.base.tracks.get(id)).map(|tr| color_key(color_of(&st.eff, tr))).collect();
    let color_common = (colors.len() == 1).then(|| colors.iter().next().copied().flatten());
    let shown = d.color_choice.or(color_common);
    let mut cells = row().flex_wrap().gap(4.0);
    for (i, v) in palette().into_iter().enumerate() {
        let on = shown.is_some_and(|x| color_key(x) == color_key(v));
        let chosen = d.color_choice.is_some_and(|x| color_key(x) == color_key(v));
        cells = cells.child(
            el().key(format!("tc-{i}"))
                .w(26.0)
                .h(26.0)
                .radius(6.0)
                .center()
                .fill(if chosen { th.accent_soft } else { Color::TRANSPARENT })
                .border(if on { 2.0 } else { 0.0 }, th.accent)
                .hover_fill(th.hover)
                .cursor(Cursor::Pointer)
                .help(color_label(v))
                .on_press(move |s: &mut State| {
                    if let Some(d) = tag_dialog(s) {
                        d.color_choice = if d.color_choice.is_some_and(|x| color_key(x) == color_key(v)) { None } else { Some(v) };
                    }
                })
                .child(swatch(th, v, 16.0)),
        );
    }
    let color_now = match d.color_choice {
        Some(c) => tr("colors.willBe", &[("color", &color_label(c))]),
        None if n > 1 && color_common.is_none() => tr("tags.now", &[("values", &colors.iter().take(4).map(|v| color_label(*v)).collect::<Vec<_>>().join(" · "))]),
        None => t("colors.keepHint"),
    };
    let color = col().w_full().gap(6.0).child(label(t("common.color"))).child(cells).child(now(color_now));
    // Preview.
    let ops = dialog_ops(st, d);
    let mut by_song: Vec<(i64, Vec<&Value>)> = Vec::new();
    for op in &ops {
        let a = op["asset"].as_i64().unwrap_or(-1);
        match by_song.iter_mut().find(|x| x.0 == a) {
            Some(e) => e.1.push(op),
            None => by_song.push((a, vec![op])),
        }
    }
    let mut preview = col().w_full().gap(4.0).px(12.0).py(10.0).radius(8.0).fill(th.panel2);
    if by_song.is_empty() {
        preview = preview.child(now(t("tags.noChangeYet")));
    } else {
        preview = preview.child(text(trn(by_song.len() as i64, "tags.willChange", &[])).font(theme::small()).color(th.text));
        for (id, ops) in by_song.iter().take(6) {
            let Some(tr_) = st.base.tracks.get(id) else { continue };
            let mut item = col().w_full().pl(10.0).child(text(st.track_label(*id)).font(theme::small()).color(th.text).truncate());
            for op in ops {
                let line = if op["type"] == "setColor" {
                    let to = op["value"].as_u64().map(|v| v as u32);
                    format!("{} {} → {}", t("common.color"), color_label(color_of(&st.eff, tr_)), color_label(to))
                } else {
                    let f = op["field"].as_str().unwrap_or("");
                    let name = if f == "genre" { t("common.genre") } else { t("common.comment") };
                    format!("{name} {} → {}", tag_text(crate::model::analysis::tag_of(&st.eff, tr_, f)), tag_text(op["value"].as_str().unwrap_or("")))
                };
                item = item.child(text(line).font(theme::small()).color(th.muted).truncate());
            }
            preview = preview.child(item);
        }
        if by_song.len() > 6 {
            preview = preview.child(now(trn(by_song.len() as i64 - 6, "tags.andMore", &[])));
        }
    }
    let title = if n == 1 { tr("tags.editOne", &[("song", &st.track_label(d.ids[0]))]) } else { trn(n as i64, "tags.editMany", &[]) };
    modal::frame(
        th,
        &title,
        true,
        vec![genre, comment, color, preview, now(t("tags.dialogNote"))],
        vec![
            ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close),
            ui::button(th, "tag-save", t("tags.addToPlan"), Kind::Primary, Size::Normal, !ops.is_empty(), save_tags),
        ],
    )
}

/// The song menu items for genre / comment and colour, as (id, title).
pub fn menu_items(st: &Store, ids: &[i64]) -> Vec<PopupItem> {
    let n = editable(st, ids).len() as i64;
    vec![
        PopupItem::new("tags", if n > 1 { trn(n, "tags.editMenuMany", &[]) } else { t("tags.editMenu") }).keys("g").enabled(n > 0),
        PopupItem::new("color", if n > 1 { trn(n, "colors.menuMany", &[]) } else { t("colors.menu") }).keys("c").enabled(n > 0),
    ]
}
