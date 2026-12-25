//! The searchable crate picker (cratePicker.js): type to filter by path, ↑/↓ and Return to pick,
//! optionally "create" when nothing matches exactly. Lives in a panel or in its own dialog.

use crate::app::State;
use crate::i18n::{t, tr};
use crate::model::analysis::crate_search;
use crate::model::{Eff, Id, PATH_SEP, norm, split_typed_path};
use crate::store::Store;
use crate::theme::{self, Theme};
use rune::{Align, Cursor, El, Key, KeyEvent, TextEdit, Tx, col, el, row, text, text_input};
use serde_json::json;
use std::collections::HashSet;

#[derive(Default)]
pub struct Picker {
    pub edit: TextEdit,
    pub index: usize,
    pub focused: bool,
}

pub enum Row {
    Crate(Id, String),
    Create { name: String, parent: Id, path: String },
}

#[derive(Default)]
pub struct Opts {
    pub allow_create: bool,
    pub exclude: HashSet<Id>,
    /// Crates to mark as already holding the song.
    pub active: HashSet<Id>,
    pub placeholder: String,
    /// Results always listed (in a dialog), not only while typing.
    pub inline: bool,
}

/// Where a picker lives in the state and what picking does.
#[derive(Clone, Copy)]
pub struct Spec {
    pub key: &'static str,
    pub get: fn(&mut State) -> Option<&mut Picker>,
    pub read: fn(&State) -> Option<&Picker>,
    pub opts: fn(&State) -> Opts,
    pub pick: fn(&mut State, Id, &mut Tx),
}

/// "Parent › New" typed: a crate to create, unless its parent is unknown or the name is taken.
fn create_option(eff: &Eff, q: &str) -> Option<Row> {
    let mut parts = split_typed_path(q);
    let name = parts.pop().filter(|n| !n.is_empty())?;
    let mut parent = eff.root_id.clone();
    if !parts.is_empty() {
        // norm() keeps only letters and digits, so "Dance / Bass" typed finds the crate named that, too.
        let want = norm(&parts.join(" "));
        parent = eff.crates.keys().find(|id| norm(&eff.path_of(id)) == want)?.clone();
    }
    if eff.children_of(&parent).iter().any(|c| norm(&eff.crates[c].name) == norm(&name)) {
        return None;
    }
    let path = if parent == eff.root_id { name.clone() } else { format!("{}{PATH_SEP}{name}", eff.path_of(&parent)) };
    Some(Row::Create { name, parent, path })
}

pub fn results(eff: &Eff, q: &str, o: &Opts) -> Vec<Row> {
    let mut rows: Vec<Row> = crate_search(eff, q, Some(&o.exclude), if o.inline { 50 } else { 10 }).into_iter().map(|h| Row::Crate(h.id, h.path)).collect();
    if o.allow_create
        && !q.trim().is_empty()
        && let Some(c) = create_option(eff, q)
    {
        rows.push(c);
    }
    rows
}

fn rows_of(s: &State, spec: Spec) -> Vec<Row> {
    let (Some(st), Some(p)) = (&s.store, (spec.read)(s)) else { return Vec::new() };
    results(&st.eff, &p.edit.text, &(spec.opts)(s))
}

/// Picks a row: an existing crate, or creates the typed one first (staged in the plan).
fn choose(s: &mut State, spec: Spec, i: usize, tx: &mut Tx) {
    let rows = rows_of(s, spec);
    let Some(row) = rows.into_iter().nth(i) else { return };
    let id = match row {
        Row::Crate(id, _) => id,
        Row::Create { name, parent, path } => {
            let Some(st) = &mut s.store else { return };
            let op = Store::op_create(&name, &parent);
            let Some(id) = Id::from_value(&op["id"]) else { return };
            if st.commit(json!({ "key": "common.createCrate", "params": { "path": path } }), vec![op], true).is_none() {
                return;
            }
            id
        }
    };
    let inline = (spec.opts)(s).inline;
    if let Some(p) = (spec.get)(s) {
        p.edit = TextEdit::default();
        p.index = 0;
    }
    if !inline {
        tx.blur();
    }
    (spec.pick)(s, id, tx);
}

fn on_key(s: &mut State, spec: Spec, e: &KeyEvent, tx: &mut Tx) -> bool {
    let n = rows_of(s, spec).len();
    let inline = (spec.opts)(s).inline;
    let Some(p) = (spec.get)(s) else { return false };
    match e.key {
        Key::Down => p.index = (p.index + 1).min(n.saturating_sub(1)),
        Key::Up => p.index = p.index.saturating_sub(1),
        Key::Escape if !inline => {
            p.edit = TextEdit::default();
            p.index = 0;
            tx.blur();
        }
        _ => return false,
    }
    true
}

fn path_text(th: &Theme, path: &str) -> El {
    let (head, leaf) = match path.rfind(PATH_SEP) {
        Some(i) => (&path[..i + PATH_SEP.len()], &path[i + PATH_SEP.len()..]),
        None => ("", path),
    };
    row().shrink().min_w(0.0).child(text(head.to_string()).font(theme::body()).color(th.muted).truncate()).child(text(leaf.to_string()).font(theme::body()).color(th.text).truncate())
}

pub fn view(s: &State, th: &Theme, spec: Spec) -> El {
    let (Some(st), Some(p)) = (&s.store, (spec.read)(s)) else { return el() };
    let o = (spec.opts)(s);
    let q = p.edit.text.as_str();
    let input = text_input(&p.edit, theme::body())
        .key(format!("{}-input", spec.key))
        .single_line()
        .align_y(Align::Center)
        .placeholder(o.placeholder.as_str(), th.muted)
        .w_full()
        .h(32.0)
        .px(10.0)
        .radius(8.0)
        .fill(th.field)
        .border(1.0, th.border)
        .on_edit(move |s: &mut State| {
            // The field is always there while it can be edited: fall back to a scratch one.
            if (spec.get)(s).is_none() {
                return &mut s.scratch_edit;
            }
            let p = (spec.get)(s).unwrap();
            p.index = 0;
            &mut p.edit
        })
        .on_submit(move |s: &mut State, tx: &mut Tx| {
            let i = (spec.read)(s).map_or(0, |p| p.index);
            choose(s, spec, i, tx);
        })
        .on_focus_change(move |s: &mut State, focused: bool, _tx: &mut Tx| {
            if let Some(p) = (spec.get)(s) {
                p.focused = focused;
            }
        });
    let mut out = col().key(spec.key).w_full().gap(4.0).on_key_preview(move |s: &mut State, e: &KeyEvent, tx: &mut Tx| on_key(s, spec, e, tx)).child(input);
    let show = o.inline || (p.focused && !q.is_empty());
    if !show {
        return out;
    }
    let rows = results(&st.eff, q, &o);
    let index = p.index.min(rows.len().saturating_sub(1));
    let mut list = col().key(format!("{}-results", spec.key)).w_full().padding(4.0).radius(8.0).fill(th.panel).border(1.0, th.border);
    list = if o.inline { list.max_h(360.0).scroll(rune::ScrollSpec { stick_bottom: false }) } else { list };
    for (i, r) in rows.iter().enumerate() {
        let item = row().key(format!("{}-r{i}", spec.key)).w_full().gap(6.0).px(10.0).py(6.0).radius(6.0).items_center().cursor(Cursor::Pointer);
        let item = if i == index { item.fill(th.accent_soft) } else { item.hover_fill(th.hover) };
        let item = match r {
            Row::Crate(id, path) => {
                let mut it = item;
                if o.active.contains(id) {
                    it = it.child(text("✓").font(theme::body()).color(th.ok));
                }
                it.child(path_text(th, path))
            }
            Row::Create { path, .. } => item.child(text("+").font(theme::strong()).color(th.ok)).child(text(tr("picker.createNamed", &[("path", path)])).font(theme::body()).color(th.ok).truncate()),
        };
        list = list.child(item.on_press(move |s: &mut State, tx: &mut Tx| choose(s, spec, i, tx)));
    }
    if rows.is_empty() && !q.is_empty() {
        list = list.child(el().px(10.0).py(8.0).child(text(if o.allow_create { t("picker.noMatchHint") } else { t("common.noMatchingCrate") }).font(theme::small()).color(th.muted)));
    }
    if rows.is_empty() && q.is_empty() {
        return out;
    }
    out = out.child(list);
    out
}
