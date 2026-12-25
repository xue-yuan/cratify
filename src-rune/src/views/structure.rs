//! Crates (structure.js): edit the tree (rename, move, reorder, merge, delete, create; drag a crate
//! to move or reorder it) and manage each crate's songs (multi-select, drag songs onto a crate).

use crate::app::{State, ViewId};
use crate::i18n::{t, tr, trn};
use crate::model::analysis::{AutoRule, effective_path, subtree_ids, tag_changed, tag_of};
use crate::model::{Id, color_key, norm, value_text};
use crate::modal::{self, Modal, PickDialog, PickFor, PromptFor};
use crate::picker::Picker;
use crate::player::{self, Item};
use crate::prefs::Prefs;
use crate::store::Store;
use crate::theme::{self, Theme};
use crate::ui::{self, Keys, Kind, Size};
use rune::{Align, Color, Cursor, DragPayload, El, GrowthSpec, Key, KeyEvent, Mods, PayloadHover, PointerEvent, PointerPress, PopupItem, PopupMenu, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};
use std::collections::HashSet;

/// What is being dragged.
#[derive(Clone)]
pub enum Drag {
    Crate(Id),
    Tracks(Vec<i64>, Id),
}

#[derive(Clone, Copy, PartialEq)]
enum Zone {
    Before,
    Into,
    After,
}

pub struct Structure {
    pub selected: Option<Id>,
    pub expanded: HashSet<String>,
    pub filter: TextEdit,
    pub sel_tracks: HashSet<i64>,
    pub anchor: Option<usize>,
    /// Keys go to the song list (true) or the crate tree.
    pub focus_tracks: bool,
    pub dragging_crate: bool,
    drop_hint: Option<(Id, Zone)>,
}

fn key_of(id: &Id) -> String {
    value_text(Some(&id.to_value()))
}

impl Structure {
    pub fn load(p: &Prefs) -> Structure {
        Structure {
            selected: p.get("tree.selected").and_then(Id::from_value),
            expanded: p.get("tree.expanded").and_then(Value::as_array).map(|a| a.iter().map(|v| value_text(Some(v))).collect()).unwrap_or_default(),
            filter: TextEdit::default(),
            sel_tracks: HashSet::new(),
            anchor: None,
            focus_tracks: false,
            dragging_crate: false,
            drop_hint: None,
        }
    }
}

pub fn selected_id(s: &State) -> Option<Id> {
    selected(s)
}

/// The crate shown: the remembered one if it still exists, else the first top-level crate.
fn selected(s: &State) -> Option<Id> {
    let st = s.store.as_ref()?;
    s.structure.selected.clone().filter(|id| st.eff.crates.contains_key(id)).or_else(|| st.eff.children_of(&st.eff.root_id).first().cloned())
}

/// Tree rows shown: (crate, depth). A filter shows matching crates with the crates around them.
fn visible(s: &State) -> (Vec<(Id, usize)>, bool) {
    let Some(st) = &s.store else { return (Vec::new(), false) };
    let eff = &st.eff;
    let q = s.structure.filter.text.trim();
    let show: Option<HashSet<Id>> = (!q.is_empty()).then(|| {
        let words: Vec<String> = norm(q).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
        let mut show = HashSet::new();
        for id in eff.crates.keys() {
            let p = norm(&eff.path_of(id));
            if words.iter().all(|w| p.contains(w.as_str())) {
                let mut cur = Some(id.clone());
                while let Some(c) = cur.filter(|c| eff.crates.contains_key(c)) {
                    cur = Some(eff.crates[&c].parent.clone());
                    show.insert(c);
                }
            }
        }
        show
    });
    let mut out = Vec::new();
    fn walk(s: &State, parent: &Id, depth: usize, show: &Option<HashSet<Id>>, out: &mut Vec<(Id, usize)>) {
        let eff = &s.store.as_ref().unwrap().eff;
        for id in eff.children_of(parent) {
            if show.as_ref().is_some_and(|sh| !sh.contains(id)) {
                continue;
            }
            out.push((id.clone(), depth));
            if show.is_some() || s.structure.expanded.contains(&key_of(id)) {
                walk(s, id, depth + 1, show, out);
            }
        }
    }
    walk(s, &eff.root_id, 0, &show, &mut out);
    (out, show.is_some())
}

fn save_expanded(s: &mut State) {
    let list: Vec<Value> = s.structure.expanded.iter().map(|k| json!(k)).collect();
    s.prefs.set("tree.expanded", Value::Array(list));
}

fn toggle(s: &mut State, id: &Id, force: Option<bool>) {
    let k = key_of(id);
    let open = force.unwrap_or(!s.structure.expanded.contains(&k));
    if open {
        s.structure.expanded.insert(k);
    } else {
        s.structure.expanded.remove(&k);
    }
    save_expanded(s);
}

pub fn select_crate(s: &mut State, id: Id, tx: Option<&mut Tx>) {
    if s.structure.selected.as_ref() != Some(&id) {
        s.structure.sel_tracks.clear();
        s.structure.anchor = None;
    }
    s.prefs.set("tree.selected", id.to_value());
    if let Some(st) = &s.store {
        let mut cur = st.eff.crates.get(&id).map(|c| c.parent.clone());
        while let Some(p) = cur.filter(|p| st.eff.crates.contains_key(p)) {
            cur = Some(st.eff.crates[&p].parent.clone());
            s.structure.expanded.insert(key_of(&p));
        }
    }
    save_expanded(s);
    if let Some(tx) = tx {
        tx.scroll_into_view(format!("tr-{}", key_of(&id)));
    }
    s.structure.selected = Some(id);
}

// ---------- crate actions ----------

fn sibling_name_taken(st: &Store, parent: &Id, name: &str, except: Option<&Id>) -> bool {
    st.eff.children_of(parent).iter().any(|id| Some(id) != except && norm(&st.eff.crates[id].name) == norm(name))
}

fn create_crate(s: &mut State, parent: Id, tx: &mut Tx) {
    let Some(st) = &s.store else { return };
    let title = if parent == st.eff.root_id { t("common.newCrate") } else { tr("crates.newCrateUnder", &[("parent", &st.eff.path_of(&parent))]) };
    modal::prompt(s, tx, title, String::new(), t("crates.crateName"), t("crates.addCrate"), PromptFor::NewCrate(parent));
}

fn rename_crate(s: &mut State, id: Id, tx: &mut Tx) {
    let Some(c) = s.store.as_ref().and_then(|st| st.eff.crates.get(&id)) else { return };
    let name = c.name.clone();
    modal::prompt(s, tx, t("common.rename"), name, String::new(), t("crates.saveName"), PromptFor::Rename(id));
}

/// Checks a name typed in the prompt; None when it can be used.
pub fn validate_prompt(s: &State, purpose: &PromptFor, value: &str) -> Option<String> {
    let st = s.store.as_ref()?;
    match purpose {
        PromptFor::NewUnderInbox => crate::unsorted::validate_new(s, value),
        PromptFor::CueName(..) => crate::player::tools::validate_cue_name(value),
        PromptFor::NewCrate(parent) => sibling_name_taken(st, parent, value, None).then(|| t("crates.nameTaken")),
        PromptFor::Rename(id) => {
            let c = st.eff.crates.get(id)?;
            if value == c.name {
                Some(t("crates.nameDidNotChange"))
            } else if sibling_name_taken(st, &c.parent, value, Some(id)) {
                Some(t("crates.nameTaken"))
            } else {
                None
            }
        }
    }
}

pub fn on_prompt(s: &mut State, purpose: PromptFor, value: String) {
    if let PromptFor::NewUnderInbox = purpose {
        crate::unsorted::create_under(s, value);
        return;
    }
    if let PromptFor::CueName(id, slot) = purpose {
        crate::player::tools::rename_cue(s, id, slot, value);
        return;
    }
    let Some(st) = &mut s.store else { return };
    match purpose {
        PromptFor::NewUnderInbox | PromptFor::CueName(..) => {}
        PromptFor::NewCrate(parent) => {
            let op = Store::op_create(&value, &parent);
            let id = Id::from_value(&op["id"]);
            if st.commit(json!({ "key": "common.createCrate", "params": { "path": value } }), vec![op], false).is_some()
                && let Some(id) = id
            {
                if parent != st.eff.root_id {
                    s.structure.expanded.insert(key_of(&parent));
                }
                select_crate(s, id, None);
            }
        }
        PromptFor::Rename(id) => {
            let from = st.eff.crates.get(&id).map_or(String::new(), |c| c.name.clone());
            let op = st.op_rename(&id, &value);
            st.commit(json!({ "key": "crates.renameChange", "params": { "from": from, "to": value } }), vec![op], false);
        }
    }
}

fn move_crate_to(s: &mut State, id: Id, parent: Id) {
    let Some(st) = &mut s.store else { return };
    let Some(c) = st.eff.crates.get(&id) else { return };
    let name = c.name.clone();
    if sibling_name_taken(st, &parent, &name, Some(&id)) {
        st.toast_danger(tr("crates.nameTakenUseMerge", &[("name", &name)]));
        return;
    }
    let title = if parent == st.eff.root_id { json!({ "key": "crates.moveTopChange", "params": { "name": name } }) } else { json!({ "key": "crates.moveChange", "params": { "name": name, "parent": st.eff.path_of(&parent) } }) };
    let op = st.op_move(&id, &parent, None);
    if st.commit(title, vec![op], false).is_some() {
        if parent != st.eff.root_id {
            s.structure.expanded.insert(key_of(&parent));
        }
        select_crate(s, id, None);
    }
}

/// Is the crate already under `parent`, just before `before` (None: last)?
fn is_at(st: &Store, id: &Id, parent: &Id, before: Option<&Id>) -> bool {
    if st.eff.crates.get(id).map(|c| &c.parent) != Some(parent) {
        return false;
    }
    let sibs = st.eff.children_of(parent);
    let others: Vec<&Id> = sibs.iter().filter(|x| *x != id).collect();
    let at = sibs.iter().position(|x| x == id);
    at == match before {
        None => Some(others.len()),
        Some(b) => others.iter().position(|x| *x == b),
    }
}

/// Puts a crate just before `before` under `parent` (None: last). Repeated reorders of one crate
/// stay one change.
fn place_crate(s: &mut State, id: Id, parent: Id, before: Option<Id>) {
    let Some(st) = &mut s.store else { return };
    let Some(c) = st.eff.crates.get(&id) else { return };
    let name = c.name.clone();
    if parent != c.parent && sibling_name_taken(st, &parent, &name, Some(&id)) {
        st.toast_danger(tr("crates.nameTakenUseMerge", &[("name", &name)]));
        return;
    }
    let op = st.op_move(&id, &parent, Some(before.as_ref()));
    let last = st.changes().last().cloned();
    if let Some(last) = last {
        let ops = last["ops"].as_array().cloned().unwrap_or_default();
        if op["reorder"] == true && ops.len() == 1 && ops[0]["type"] == "moveCrate" && ops[0]["reorder"] == true && ops[0]["crate"] == id.to_value() && ops[0]["parent"] == parent.to_value() {
            st.undo(last["id"].as_str());
            if is_at(st, &id, &parent, before.as_ref()) {
                st.toast(tr("crates.backInPlace", &[("name", &name)]));
                select_crate(s, id, None);
                return;
            }
        }
    }
    let op = st.op_move(&id, &parent, Some(before.as_ref()));
    if st.commit(json!({ "fromOp": true }), vec![op], false).is_some() {
        if parent != st.eff.root_id {
            s.structure.expanded.insert(key_of(&parent));
        }
        save_expanded(s);
        select_crate(s, id, None);
    }
}

fn siblings(st: &Store, id: &Id) -> Vec<Id> {
    st.eff.crates.get(id).map_or_else(Vec::new, |c| st.eff.children_of(&c.parent).to_vec())
}

/// One place up (-1) or down (+1) within its level.
fn nudge(s: &mut State, id: Id, delta: i64) {
    let Some(st) = &s.store else { return };
    let sibs = siblings(st, &id);
    let Some(i) = sibs.iter().position(|x| *x == id) else { return };
    let j = i as i64 + delta;
    if j < 0 || j >= sibs.len() as i64 {
        return;
    }
    let parent = st.eff.crates[&id].parent.clone();
    let before = if delta < 0 { Some(sibs[i - 1].clone()) } else { sibs.get(i + 2).cloned() };
    place_crate(s, id, parent, before);
}

fn to_edge(s: &mut State, id: Id, top: bool) {
    let Some(st) = &s.store else { return };
    let others: Vec<Id> = siblings(st, &id).into_iter().filter(|x| *x != id).collect();
    let parent = st.eff.crates[&id].parent.clone();
    place_crate(s, id, parent, if top { others.first().cloned() } else { None });
}

fn delete_crate(s: &mut State, id: Id) {
    let Some(st) = &s.store else { return };
    let ids = subtree_ids(&st.eff, &id);
    let n: HashSet<i64> = ids.iter().flat_map(|c| st.eff.members_of(c).iter().copied()).collect();
    let mut msg = String::new();
    if ids.len() > 1 {
        msg.push_str(&trn(ids.len() as i64 - 1, "crates.includesChildCrates", &[]));
    }
    msg.push_str(&trn(n.len() as i64, "crates.deleteWarning", &[]));
    let title = tr("crates.deleteConfirm", &[("crate", &st.eff.path_of(&id))]);
    modal::confirm(s, title, msg, t("common.addToPlan"), true, modal::Action::DeleteCrate(id));
}

pub fn do_delete_crate(s: &mut State, id: Id) {
    let Some(st) = &mut s.store else { return };
    let parent = st.eff.crates.get(&id).map(|c| c.parent.clone());
    let path = st.eff.path_of(&id);
    if st.commit(json!({ "key": "op.deleteCrate", "params": { "crate": path } }), vec![Store::op_delete(&id)], false).is_some() {
        s.structure.selected = parent.filter(|p| st.eff.crates.contains_key(p));
    }
}

fn add_tracks_to(s: &mut State, ids: &[i64], target: &Id, move_from: Option<&Id>) {
    let Some(st) = &mut s.store else { return };
    let have: HashSet<i64> = st.eff.members_of(target).iter().copied().collect();
    let mut ops: Vec<Value> = ids.iter().filter(|a| !have.contains(a)).map(|a| Store::op_add(target, *a)).collect();
    if let Some(from) = move_from {
        ops.extend(ids.iter().map(|a| Store::op_remove(from, *a)));
    }
    let path = st.eff.path_of(target);
    if ops.is_empty() {
        st.toast(tr("crates.alreadyInCrate", &[("crate", &path)]));
        return;
    }
    let key = if move_from.is_some() { "crates.moveSongsTo" } else { "crates.addSongsTo" };
    st.commit(json!({ "key": key, "n": ids.len(), "params": { "crate": path } }), ops, false);
}

/// Songs picked for "Add to…" / "Move to…" in the dialog.
pub fn on_picked(s: &mut State, purpose: PickFor, target: Id) {
    let Some(sel) = selected(s) else { return };
    let ids: Vec<i64> = s.structure.sel_tracks.iter().copied().collect();
    match purpose {
        PickFor::TracksCopy => add_tracks_to(s, &ids, &target, None),
        PickFor::TracksMove => {
            add_tracks_to(s, &ids, &target, Some(&sel));
            s.structure.sel_tracks.clear();
        }
        PickFor::MoveCrate => move_crate_to(s, sel, target),
        PickFor::MergeCrate => {
            let Some(st) = &mut s.store else { return };
            let title = json!({ "key": "crates.mergeChange", "params": { "from": st.eff.path_of(&sel), "into": st.eff.path_of(&target) } });
            if st.commit(title, vec![Store::op_merge(&sel, &target)], false).is_some() {
                select_crate(s, target, None);
            }
        }
        _ => {}
    }
}

fn tracks_to(s: &mut State, tx: &mut Tx, mv: bool) {
    let Some(sel) = selected(s) else { return };
    let n = s.structure.sel_tracks.len() as i64;
    let title = if mv { trn(n, "crates.moveSongsMenu", &[]) } else { trn(n, "crates.addSongsMenu", &[]) };
    s.modal = Some(Modal::PickCrate(PickDialog { title, picker: Picker::default(), purpose: if mv { PickFor::TracksMove } else { PickFor::TracksCopy }, exclude: [sel].into_iter().collect(), allow_create: true }));
    tx.focus_when_shown("pick-dialog-input", false);
}

fn crate_dialog(s: &mut State, tx: &mut Tx, id: Id, merge: bool) {
    let Some(st) = &s.store else { return };
    let exclude: HashSet<Id> = subtree_ids(&st.eff, &id).into_iter().collect();
    let path = st.eff.path_of(&id);
    let (title, purpose) = if merge { (tr("crates.mergeDialogTitle", &[("crate", &path)]), PickFor::MergeCrate) } else { (tr("crates.moveDialogTitle", &[("crate", &path)]), PickFor::MoveCrate) };
    s.modal = Some(Modal::PickCrate(PickDialog { title, picker: Picker::default(), purpose, exclude, allow_create: false }));
    tx.focus_when_shown("pick-dialog-input", false);
}

fn remove_selected(s: &mut State) {
    let Some(sel) = selected(s) else { return };
    let ids: Vec<i64> = s.structure.sel_tracks.drain().collect();
    if ids.is_empty() {
        return;
    }
    let Some(st) = &mut s.store else { return };
    let path = st.eff.path_of(&sel);
    st.commit(json!({ "key": "crates.removeSongsFrom", "n": ids.len(), "params": { "crate": path } }), ids.iter().map(|a| Store::op_remove(&sel, *a)).collect(), false);
}

/// Why a crate counts as unsorted: "manual", "inbox", "folder", "inherited", or None.
fn unsorted_reason(s: &State, id: &Id) -> Option<&'static str> {
    let rules = s.store.as_ref()?.rules_now()?;
    if !rules.skip.contains(id) {
        return None;
    }
    if rules.overrides.get(&key_of(id)).map(String::as_str) == Some("skip") {
        return Some("manual");
    }
    match rules.auto.get(id) {
        Some(AutoRule::Inbox) => Some("inbox"),
        Some(AutoRule::Folder { .. }) => Some("folder"),
        None => Some("inherited"),
    }
}

fn expand_all(s: &mut State, id: &Id, open: bool) {
    let Some(st) = &s.store else { return };
    let ids: Vec<Id> = subtree_ids(&st.eff, id).into_iter().filter(|c| !st.eff.children_of(c).is_empty()).collect();
    for c in ids {
        if open {
            s.structure.expanded.insert(key_of(&c));
        } else {
            s.structure.expanded.remove(&key_of(&c));
        }
    }
    save_expanded(s);
}

// ---------- menus ----------

fn crate_menu(s: &mut State, id: Id, anchor: rune::PopupAnchor, tx: &mut Tx) {
    if selected(s).as_ref() != Some(&id) {
        select_crate(s, id.clone(), None);
    }
    let Some(st) = &s.store else { return };
    let eff = &st.eff;
    let kids = !eff.children_of(&id).is_empty();
    let songs = !eff.members_of(&id).is_empty();
    let reason = unsorted_reason(s, &id);
    let auto = st.rules_now().is_some_and(|r| r.auto.contains_key(&id));
    let sibs = siblings(st, &id);
    let i = sibs.iter().position(|x| *x == id).unwrap_or(0);
    let (first, last) = (i == 0, i + 1 >= sibs.len());
    let mut menu = PopupMenu::new();
    if songs {
        menu = menu.item(PopupItem::new("sort", t("crates.sortThisCrate"))).separator();
    }
    menu = menu
        .item(PopupItem::new("rename", t("common.rename")).keys("f2"))
        .item(PopupItem::new("child", t("common.newChildCrate")).keys("n"))
        .item(PopupItem::new("move", t("crates.moveMenu")))
        .item(PopupItem::new("up", t("crates.moveUp")).keys("alt+up").enabled(!first))
        .item(PopupItem::new("down", t("crates.moveDown")).keys("alt+down").enabled(!last))
        .item(PopupItem::new("top", t("crates.moveToLevelTop")).enabled(!first))
        .item(PopupItem::new("bottom", t("crates.moveToLevelBottom")).enabled(!last))
        .item(PopupItem::new("merge", t("crates.mergeMenu")))
        .separator();
    if reason != Some("inherited") {
        menu = menu.item(PopupItem::new("unsorted", if reason.is_some() { t("crates.stopCountingAsUnsorted") } else { t("crates.countAsUnsorted") }));
    }
    if kids {
        menu = menu.item(PopupItem::new("expand", t("crates.expandAllBelow"))).item(PopupItem::new("collapse", t("crates.collapseAllBelow")));
    }
    menu = menu.separator().item(PopupItem::new("delete", t("crates.deleteMenu")).keys("backspace").destructive(true));
    let is_unsorted = reason.is_some();
    tx.popup_menu(menu, anchor, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("sort") => {
            crate::views::inbox::set_source(s, crate::model::sort_sources::Source::Crate(id.clone()), None);
            crate::app::navigate(s, ViewId::Inbox);
        }
        Some("rename") => rename_crate(s, id.clone(), tx),
        Some("child") => create_crate(s, id.clone(), tx),
        Some("move") => crate_dialog(s, tx, id.clone(), false),
        Some("merge") => crate_dialog(s, tx, id.clone(), true),
        Some("up") => nudge(s, id.clone(), -1),
        Some("down") => nudge(s, id.clone(), 1),
        Some("top") => to_edge(s, id.clone(), true),
        Some("bottom") => to_edge(s, id.clone(), false),
        Some("unsorted") => {
            if let Some(st) = &mut s.store {
                let v = if is_unsorted { if auto { Some("count") } else { None } } else if auto { None } else { Some("skip") };
                st.set_classify_override(&key_of(&id), v);
            }
        }
        Some("expand") => expand_all(s, &id, true),
        Some("collapse") => expand_all(s, &id, false),
        Some("delete") => delete_crate(s, id.clone()),
        _ => {}
    });
}

fn track_menu(s: &mut State, tid: i64, i: usize, at: PointerPress, tx: &mut Tx) {
    s.structure.focus_tracks = true;
    if !s.structure.sel_tracks.contains(&tid) {
        s.structure.sel_tracks.clear();
        s.structure.sel_tracks.insert(tid);
        s.structure.anchor = Some(i);
    }
    let (Some(st), Some(sel)) = (&s.store, selected(s)) else { return };
    let Some(trk) = st.base.tracks.get(&tid) else { return };
    let n = s.structure.sel_tracks.len() as i64;
    let playing = s.player.is_current(&format!("t{tid}")) && s.player.engine.playing();
    let menu = PopupMenu::new()
        .item(PopupItem::new("play", if playing { t("common.pause") } else { t("common.play") }).keys("space"))
        .item(PopupItem::new("finder", t("common.showInFinder")).enabled(trk.exists))
        .item(PopupItem::new("note", crate::notes::menu_label(s, Some(tid), "")))
        .items(crate::tags::menu_items(st, &s.structure.sel_tracks.iter().copied().collect::<Vec<_>>()))
        .separator()
        .item(PopupItem::new("copy", if n > 1 { trn(n, "crates.addSongsMenu", &[]) } else { t("crates.addToMenu") }))
        .item(PopupItem::new("move", if n > 1 { trn(n, "crates.moveSongsMenu", &[]) } else { t("crates.moveToMenu") }))
        .separator()
        .item(PopupItem::new("remove", trn(n, "crates.removeSongsFrom", &[("crate", &st.eff.path_of(&sel))])).keys("backspace").destructive(true));
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("play") => toggle_play(s, tid),
        Some("finder") => {
            if let Some(st) = &s.store
                && let Some(trk) = st.base.tracks.get(&tid)
            {
                crate::app::reveal(effective_path(&st.eff, trk));
            }
        }
        Some("tags") => {
            let ids: Vec<i64> = s.structure.sel_tracks.iter().copied().collect();
            crate::tags::edit_tags(s, tx, &ids, false);
        }
        Some("note") => crate::notes::note_dialog(s, tx, Some(tid), ""),
        Some("color") => {
            let ids: Vec<i64> = s.structure.sel_tracks.iter().copied().collect();
            crate::tags::pick_color(s, &ids);
        }
        Some("copy") => tracks_to(s, tx, false),
        Some("move") => tracks_to(s, tx, true),
        Some("remove") => remove_selected(s),
        _ => {}
    });
}

fn toggle_play(s: &mut State, id: i64) {
    if s.player.is_current(&format!("t{id}")) {
        player::toggle(s);
    } else if let Some(item) = s.store.as_ref().and_then(|st| st.base.tracks.get(&id)).map(Item::track) {
        player::play(s, item, None);
    }
}

fn track_ids(s: &State) -> Vec<i64> {
    match (&s.store, selected(s)) {
        (Some(st), Some(sel)) => st.eff.members_of(&sel).iter().copied().filter(|a| st.base.tracks.contains_key(a)).collect(),
        _ => Vec::new(),
    }
}

/// A click on song `i`: alone, ⇧ a range from the anchor, ⌘ toggles it.
fn click_track(s: &mut State, i: usize, shift: bool, cmd: bool) {
    let ids = track_ids(s);
    let Some(&id) = ids.get(i) else { return };
    let st = &mut s.structure;
    st.focus_tracks = true;
    match (shift, cmd, st.anchor) {
        (true, _, Some(a)) => {
            if !cmd {
                st.sel_tracks.clear();
            }
            for k in a.min(i)..=a.max(i) {
                st.sel_tracks.insert(ids[k]);
            }
        }
        (_, true, _) => {
            if !st.sel_tracks.remove(&id) {
                st.sel_tracks.insert(id);
            }
            st.anchor = Some(i);
        }
        _ => {
            st.sel_tracks.clear();
            st.sel_tracks.insert(id);
            st.anchor = Some(i);
        }
    }
}

// ---------- keys ----------

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    let m = e.mods;
    if s.structure.focus_tracks {
        let ids = track_ids(s);
        if m.cmd && matches!(&e.key, Key::Command('a')) {
            s.structure.sel_tracks.extend(ids);
            return true;
        }
        match &e.key {
            Key::Down | Key::Up if !m.alt => {
                let d: i64 = if matches!(e.key, Key::Down) { 1 } else { -1 };
                let i = s.structure.anchor.map_or(0, |a| (a as i64 + d).clamp(0, ids.len() as i64 - 1) as usize);
                if !ids.is_empty() {
                    click_track(s, i, m.shift, false);
                    if !m.shift {
                        s.structure.anchor = Some(i);
                    }
                    tx.scroll_into_view(format!("st-{}", ids[i]));
                }
                return true;
            }
            Key::Text(k) if k == " " => {
                if let Some(id) = ids.iter().find(|x| s.structure.sel_tracks.contains(x)).or(ids.first()).copied() {
                    toggle_play(s, id);
                }
                return true;
            }
            Key::Backspace | Key::Delete => {
                remove_selected(s);
                return true;
            }
            Key::Escape => {
                s.structure.focus_tracks = false;
                return true;
            }
            Key::Text(k) if (k == "g" || k == "c") && !m.cmd && !m.alt && !s.structure.sel_tracks.is_empty() => {
                let ids: Vec<i64> = s.structure.sel_tracks.iter().copied().collect();
                if k == "g" {
                    crate::tags::edit_tags(s, tx, &ids, false);
                } else {
                    crate::tags::pick_color(s, &ids);
                }
                return true;
            }
            _ => {}
        }
    }
    if m.cmd || m.ctrl {
        return false;
    }
    let sel = selected(s);
    if m.alt && matches!(e.key, Key::Up | Key::Down) {
        if let Some(id) = sel {
            nudge(s, id, if matches!(e.key, Key::Up) { -1 } else { 1 });
        }
        return true;
    }
    let (rows, _) = visible(s);
    let idx = sel.as_ref().and_then(|id| rows.iter().position(|r| &r.0 == id));
    match &e.key {
        Key::Down => {
            if let Some(r) = rows.get(idx.map_or(0, |i| i + 1)) {
                select_crate(s, r.0.clone(), Some(tx));
            }
        }
        Key::Up => {
            if let Some(i) = idx.filter(|i| *i > 0) {
                select_crate(s, rows[i - 1].0.clone(), Some(tx));
            }
        }
        Key::Right => {
            if let Some(id) = sel.filter(|id| s.store.as_ref().is_some_and(|st| !st.eff.children_of(id).is_empty())) {
                toggle(s, &id, Some(true));
            }
        }
        Key::Left => {
            if let Some(id) = sel {
                if s.structure.expanded.contains(&key_of(&id)) {
                    toggle(s, &id, Some(false));
                } else if let Some(p) = s.store.as_ref().and_then(|st| st.eff.crates.get(&id).map(|c| c.parent.clone()).filter(|p| st.eff.crates.contains_key(p))) {
                    select_crate(s, p, Some(tx));
                }
            }
        }
        Key::Enter | Key::Function(2) => {
            if let Some(id) = sel {
                rename_crate(s, id, tx);
            }
        }
        Key::Backspace | Key::Delete => {
            if let Some(id) = sel {
                delete_crate(s, id);
            }
        }
        Key::Text(k) if k == "n" => {
            let parent = sel.or_else(|| s.store.as_ref().map(|st| st.eff.root_id.clone()));
            if let Some(p) = parent {
                create_crate(s, p, tx);
            }
        }
        _ => return false,
    }
    true
}

// ---------- view ----------

fn tag(bg: Color, fg: Color, s: String) -> El {
    el().px(6.0).h(17.0).radius(4.0).center().fill(bg).child(text(s).font(TextStyle::new(11.0, 500.0)).color(fg))
}

fn zone_of(p: &PointerEvent, target_is_crate_drag: bool) -> Zone {
    if !target_is_crate_drag || p.h <= 0.0 {
        return Zone::Into;
    }
    let y = p.y / p.h;
    if y < 0.3 {
        Zone::Before
    } else if y > 0.7 {
        Zone::After
    } else {
        Zone::Into
    }
}

/// Where crate `d` goes when dropped before / after `target`: (parent, before), or None when not
/// possible or no change.
fn place_of(st: &Store, d: &Id, target: &Id, zone: Zone) -> Option<(Id, Option<Id>)> {
    let tc = st.eff.crates.get(target)?;
    if target == d {
        return None;
    }
    let inside = subtree_ids(&st.eff, d);
    if inside.contains(target) || inside.contains(&tc.parent) {
        return None;
    }
    let others: Vec<Id> = st.eff.children_of(&tc.parent).iter().filter(|x| *x != d).cloned().collect();
    let before = if zone == Zone::Before { Some(target.clone()) } else { others.iter().position(|x| x == target).and_then(|i| others.get(i + 1).cloned()) };
    (!is_at(st, d, &tc.parent, before.as_ref())).then(|| (tc.parent.clone(), before))
}

fn can_drop(st: &Store, d: &Drag, target: &Id) -> bool {
    match d {
        Drag::Crate(id) => target != id && st.eff.crates.get(id).map(|c| &c.parent) != Some(target) && (*target == st.eff.root_id || !subtree_ids(&st.eff, id).contains(target)),
        Drag::Tracks(_, from) => *target != st.eff.root_id && target != from,
    }
}

fn drop_on(s: &mut State, d: &Drag, target: Id, p: PointerEvent) {
    s.structure.drop_hint = None;
    s.structure.dragging_crate = false;
    let Some(st) = &s.store else { return };
    match d {
        Drag::Crate(id) => {
            let zone = if target == st.eff.root_id { Zone::Into } else { zone_of(&p, true) };
            if zone == Zone::Into {
                if can_drop(st, d, &target) {
                    move_crate_to(s, id.clone(), target);
                }
            } else if let Some((parent, before)) = place_of(st, id, &target, zone) {
                place_crate(s, id.clone(), parent, before);
            }
        }
        Drag::Tracks(ids, _) => {
            if can_drop(st, d, &target) {
                add_tracks_to(s, ids, &target, None);
            }
        }
    }
}

fn tree_row(s: &State, th: &Theme, id: &Id, depth: usize, force_open: bool, sel: Option<&Id>) -> El {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let c = &eff.crates[id];
    let kids = !eff.children_of(id).is_empty();
    let k = key_of(id);
    let open = force_open || s.structure.expanded.contains(&k);
    let count = eff.members_of(id).len();
    let is_sel = sel == Some(id);
    let hint = s.structure.drop_hint.as_ref().filter(|(h, _)| h == id).map(|(_, z)| *z);
    let mut name = row().grow(1.0).shrink().min_w(0.0).gap(6.0).items_center().child(text(c.name.clone()).font(theme::body()).color(th.text).truncate().shrink());
    let stt = &c.status;
    if stt.created {
        name = name.child(tag(th.ok_soft, th.ok, t("crates.badgeNew")));
    }
    if let Some(orig) = &stt.original_name {
        name = name.child(tag(th.accent_soft, th.accent, t("crates.badgeRenamed")).help(tr("crates.originalName", &[("name", orig)])));
    }
    if stt.original_parent.is_some() {
        name = name.child(tag(th.accent_soft, th.accent, t("crates.badgeMoved")));
    } else if stt.reordered {
        name = name.child(tag(th.accent_soft, th.accent, t("crates.badgeReordered")).help(t("crates.reorderedHint")));
    }
    if stt.merged {
        name = name.child(tag(th.accent_soft, th.accent, t("crates.badgeMerged")));
    }
    if let Some(r) = st.rules_now()
        && r.skip.contains(id)
        && !r.skip.contains(&c.parent)
    {
        name = name.child(tag(th.warn_soft, th.warn, t("common.unsortedCrate")).help(t("crates.unsortedHint")));
    }
    let (i1, i2, i3, i4, i5, i6, i7) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let label = c.name.clone();
    let border = match hint {
        Some(Zone::Before) => [2.0, 0.0, 0.0, 0.0],
        Some(Zone::After) => [0.0, 0.0, 2.0, 0.0],
        _ => [0.0; 4],
    };
    let mut r = row()
        .key(format!("tr-{k}"))
        .w_full()
        .h(30.0)
        .gap(4.0)
        .pl(8.0 + depth as f32 * 16.0)
        .pr(8.0)
        .radius(6.0)
        .items_center()
        .fill(if hint == Some(Zone::Into) { th.accent_soft } else if is_sel { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if is_sel { th.sel } else { th.hover })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            s.structure.focus_tracks = false;
            select_crate(s, i1.clone(), Some(tx));
        })
        .on_double_press(move |s: &mut State, tx: &mut Tx| rename_crate(s, i2.clone(), tx))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| crate_menu(s, i3.clone(), at.into(), tx))
        .on_drag_payload(move |_: &State| Some(DragPayload::new(Drag::Crate(i4.clone()))))
        .drag_preview_label(label)
        .on_payload_drag_start(|s: &mut State, _p: &DragPayload, _tx: &mut Tx| s.structure.dragging_crate = true)
        .on_payload_drag_end(|s: &mut State, _o, _tx: &mut Tx| {
            s.structure.dragging_crate = false;
            s.structure.drop_hint = None;
        })
        .accepts_payload(|_: &State, p: &DragPayload| p.is::<Drag>())
        .on_payload_hover(move |s: &mut State, h: &PayloadHover, _tx: &mut Tx| {
            if h.left() {
                if s.structure.drop_hint.as_ref().is_some_and(|(x, _)| *x == i5) {
                    s.structure.drop_hint = None;
                }
                return;
            }
            let (Some(st), Some(d), Some(p)) = (&s.store, h.downcast_ref::<Drag>(), h.point()) else { return };
            let zone = zone_of(&p, matches!(d, Drag::Crate(_)));
            let ok = match (d, zone) {
                (_, Zone::Into) => can_drop(st, d, &i5),
                (Drag::Crate(c), z) => place_of(st, c, &i5, z).is_some(),
                _ => false,
            };
            s.structure.drop_hint = ok.then(|| (i5.clone(), zone));
        })
        .on_payload_drop_as(move |s: &mut State, d: &Drag, p: PointerEvent, _tx: &mut Tx| drop_on(s, d, i6.clone(), p))
        .child(
            el().w(16.0)
                .h_full()
                .center()
                .on_press(move |s: &mut State| {
                    if kids {
                        toggle(s, &i7, None);
                    }
                })
                .child(text(if !kids { "" } else if open { "▾" } else { "▸" }).font(TextStyle::new(10.0, 600.0)).color(th.muted)),
        )
        .child(name)
        .child(text(if count > 0 { count.to_string() } else { String::new() }).font(theme::nums(theme::small())).color(th.muted));
    if hint.is_some() && border != [0.0; 4] {
        r = r.border_sides(border, th.accent);
    }
    r
}

/// The toolbar: a new crate at the top level, and which crates count as unsorted.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let trailing = vec![
        ui::button_tx(th, "st-new", t("crates.addNew"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
            if let Some(root) = s.store.as_ref().map(|st| st.eff.root_id.clone()) {
                create_crate(s, root, tx);
            }
        }),
        ui::button(th, "st-unsorted", t("common.unsortedButton"), Kind::Normal, Size::Small, true, crate::unsorted::open).help(t("crates.unsortedButtonTitle")),
    ];
    crate::shell::toolbar(s, th, Vec::new(), trailing)
}

/// The crate tree's width: narrower in a narrow window.
fn tree_w(s: &State) -> f32 {
    if crate::shell::content_w(s) < 1100.0 { 270.0 } else { 320.0 }
}

/// Which optional columns the song list has room for: genre, other crates.
fn columns(s: &State) -> (bool, bool) {
    let w = crate::shell::content_w(s) - tree_w(s);
    (w >= 820.0, w >= 620.0)
}

fn tree_panel(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let (rows, forced) = visible(s);
    let sel = selected(s);
    let toolbar = row()
        .w_full()
        .gap(8.0)
        .px(12.0)
        .pt(12.0)
        .pb(8.0)
        .items_center()
        .child(
            text_input(&s.structure.filter, theme::small())
                .key("st-filter")
                .single_line()
                .align_y(Align::Center)
                .placeholder(t("common.filterCrates"), th.muted)
                .grow(1.0)
                .h(28.0)
                .min_h(28.0)
                .px(8.0)
                .radius(6.0)
                .fill(th.field)
                .border(1.0, th.border)
                .on_edit(|s: &mut State| &mut s.structure.filter),
        );
    let root = st.eff.root_id.clone();
    let root2 = root.clone();
    let root_drop = el()
        .key("st-rootdrop")
        .w_full()
        .h(if s.structure.dragging_crate { 34.0 } else { 0.0 })
        .mx(12.0)
        .radius(6.0)
        .center()
        .clip_rounded(6.0)
        .fill(if s.structure.drop_hint.as_ref().is_some_and(|(x, _)| *x == root) { th.accent_soft } else { th.panel2 })
        .border(if s.structure.dragging_crate { 1.0 } else { 0.0 }, th.accent)
        .accepts_payload(|_: &State, p: &DragPayload| p.is::<Drag>())
        .on_payload_hover(move |s: &mut State, h: &PayloadHover, _tx: &mut Tx| {
            let ok = !h.left() && matches!(h.downcast_ref::<Drag>(), Some(Drag::Crate(_)));
            s.structure.drop_hint = ok.then(|| (root2.clone(), Zone::Into));
        })
        .on_payload_drop_as(move |s: &mut State, d: &Drag, p: PointerEvent, _tx: &mut Tx| drop_on(s, d, root.clone(), p))
        .child(text(if s.structure.dragging_crate { t("crates.dropToTop") } else { String::new() }).font(theme::small()).color(th.accent));
    let mut tree = col().key("st-tree").w_full().grow(1.0).min_h(0.0).px(6.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    for (id, depth) in &rows {
        tree = tree.child(tree_row(s, th, id, *depth, forced, sel.as_ref()));
    }
    if rows.is_empty() {
        tree = tree.child(el().w_full().py(40.0).center().child(text(t("crates.noCratesMatch")).font(theme::body()).color(th.muted)));
    }
    col().key("st-tree-panel").h_full().fill(th.panel).child(toolbar).child(root_drop).child(tree)
}

fn track_row(s: &State, i: usize) -> El {
    let th = Theme::get(s.dark.get());
    let ids = track_ids(s);
    let (Some(st), Some(sel)) = (&s.store, selected(s)) else { return el() };
    let Some(&id) = ids.get(i) else { return el() };
    let Some(trk) = st.base.tracks.get(&id) else { return el() };
    let eff = &st.eff;
    let is_new = !st.base.members.get(&sel).is_some_and(|m| m.contains(&id));
    let others: Vec<String> = eff.crates_of(id).iter().filter(|c| **c != sel).map(|c| eff.path_of(c)).collect();
    let picked = s.structure.sel_tracks.contains(&id);
    let current = s.player.is_current(&format!("t{id}"));
    let status: El = if current {
        text(if s.player.engine.playing() { "♪" } else { "❚❚" }).font(theme::small()).color(th.accent)
    } else if is_new {
        el().w(7.0).h(7.0).radius(4.0).fill(th.ok).help(t("crates.newlyAdded"))
    } else {
        el()
    };
    let stripe = color_key(crate::model::analysis::color_of(eff, trk)).map_or(Color::TRANSPARENT, Color::srgb);
    let mut title = row().gap(6.0).items_center().min_w(0.0);
    if let Some(m) = crate::notes::mark(st, &th, Some(id), "") {
        title = title.child(m);
    }
    title = title.child(text(trk.name().to_string()).font(theme::medium()).color(th.text).truncate().shrink());
    let q = st.track_quality(trk);
    let drag_from = sel.clone();
    let (genre_col, others_col) = columns(s);
    let r = row()
        .key(format!("st-{id}"))
        .w_full()
        .h(40.0)
        .gap(10.0)
        .pr(14.0)
        .items_center()
        .fill(if picked { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if picked { th.sel } else { th.hover })
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
        .on_press(move |s: &mut State| click_track(s, i, false, false))
        .on_press_with(Mods { shift: true, ..Mods::default() }, move |s: &mut State| click_track(s, i, true, false))
        .on_press_with(Mods { cmd: true, ..Mods::default() }, move |s: &mut State| click_track(s, i, false, true))
        .on_double_press(move |s: &mut State| toggle_play(s, id))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| track_menu(s, id, i, at, tx))
        .on_drag_payload(move |s: &State| {
            let ids: Vec<i64> = if s.structure.sel_tracks.contains(&id) { s.structure.sel_tracks.iter().copied().collect() } else { vec![id] };
            Some(DragPayload::new(Drag::Tracks(ids, drag_from.clone())))
        })
        .drag_preview_label(trn(if picked { s.structure.sel_tracks.len() as i64 } else { 1 }, "common.songs", &[]))
        .child(el().w(3.0).h_full().fill(stripe))
        .child(el().w(22.0).ml(8.0).center().child(status))
        .child(col().grow(1.0).shrink().min_w(0.0).child(title).child(text(if trk.artist.is_empty() { "—".to_string() } else { trk.artist.clone() }).font(theme::small()).color(th.muted).truncate()))
        .child(text(crate::fmt::bpm(trk.bpm)).font(theme::nums(theme::body())).color(th.text).w(48.0).align(Align::End))
        .child(text(if trk.key.is_empty() { "–".to_string() } else { trk.key.clone() }).font(theme::body()).color(th.text).w(44.0))
        .child(ui::quality_badge(&th, &q, true, theme::small()).w(78.0));
    let r = if genre_col { r.child(text(tag_of(eff, trk, "genre").to_string()).font(theme::small()).color(if tag_changed(eff, trk, "genre") { th.accent } else { th.muted }).w(120.0).truncate()) } else { r };
    if others_col { r.child(text(if others.is_empty() { String::new() } else { others.len().to_string() }).font(theme::nums(theme::small())).color(th.muted).w(80.0).align(Align::End).help(others.join("\n"))) } else { r }
}

fn detail_panel(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let mut p = col().key("st-detail").grow(1.0).shrink().min_w(0.0).h_full();
    let Some(sel) = selected(s) else {
        return p.child(el().w_full().py(40.0).center().child(text(t("crates.pickCrateOnLeft")).font(theme::body()).color(th.muted)));
    };
    let c = &eff.crates[&sel];
    let ids = track_ids(s);
    let kids = eff.children_of(&sel).len();
    let mut notes = Vec::new();
    if c.status.created {
        notes.push(t("crates.newlyCreated"));
    }
    if let Some(n) = &c.status.original_name {
        notes.push(tr("crates.originally", &[("name", n)]));
    }
    if let Some(op) = &c.status.original_parent {
        let parent = if *op == eff.root_id { t("crates.topLevel") } else { eff.path_of(op) };
        notes.push(tr("crates.originallyIn", &[("parent", &parent)]));
    }
    let mut sub = format!("{} · {}", trn(ids.len() as i64, "common.songs", &[]), trn(kids as i64, "common.childCrates", &[]));
    if !notes.is_empty() {
        sub.push_str(&format!(" · {}", tr("crates.pendingNotes", &[("notes", &notes.join(&t("sep.comma")))])));
    }
    let mut meta = row().gap(6.0).items_center().flex_wrap().child(text(sub).font(theme::small()).color(th.muted));
    match unsorted_reason(s, &sel) {
        Some("inherited") => {
            let mut top = sel.clone();
            if let Some(r) = st.rules_now() {
                while let Some(p) = eff.crates.get(&top).map(|c| c.parent.clone()).filter(|p| r.skip.contains(p)) {
                    top = p;
                }
            }
            meta = meta.child(tag(th.warn_soft, th.warn, t("crates.unsortedInherited")).help(tr("crates.inheritedFrom", &[("crate", &eff.path_of(&top))])));
        }
        Some(_) => meta = meta.child(tag(th.warn_soft, th.warn, t("crates.countsAsUnsorted")).help(t("crates.unsortedHint"))),
        None => {}
    }
    meta = meta.child(text(" ⓘ").font(theme::small()).color(th.muted).help(format!("{}\n\n{}", t("crates.selectHint"), t("crates.dragHint"))));
    let adding = eff.imports.values().filter(|i| i.crate_id.as_ref() == Some(&sel)).count();
    let mut title = col().grow(1.0).shrink().min_w(0.0).gap(4.0).child(text(eff.path_of(&sel)).font(TextStyle::new(16.0, 600.0)).color(th.text).wrap()).child(meta);
    if adding > 0 {
        title = title.child(text(trn(adding as i64, "crates.pendingImports", &[])).font(theme::small()).color(th.ok));
    }
    let actions = row()
        .key("st-actions")
        .gap(6.0)
        .px(12.0)
        .h(28.0)
        .radius(8.0)
        .items_center()
        .fill(th.panel2)
        .border(1.0, th.border)
        .hover_fill(th.hover)
        .cursor(Cursor::Pointer)
        .help(t("crates.actionsHint"))
        .on_press(|s: &mut State, tx: &mut Tx| {
            if let Some(id) = selected(s) {
                crate_menu(s, id, "st-actions".into(), tx);
            }
        })
        .child(text(t("crates.actions")).font(theme::small()).color(th.text));
    p = p.child(row().w_full().gap(12.0).px(16.0).pt(14.0).pb(10.0).items_start().child(title).child(actions));
    let n = s.structure.sel_tracks.len();
    if n > 0 {
        p = p.child(
            row()
                .w_full()
                .gap(8.0)
                .px(16.0)
                .pb(10.0)
                .items_center()
                .flex_wrap()
                .child(text(trn(n as i64, "crates.songsSelected", &[])).font(theme::small()).color(th.muted))
                .child(ui::button_tx(th, "st-copy", t("crates.addToMenu"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| tracks_to(s, tx, false)))
                .child(ui::button_tx(th, "st-move", t("crates.moveToMenu"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| tracks_to(s, tx, true)))
                .child(ui::button_tx(th, "st-tags", t("crates.genreComment"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
                    let ids: Vec<i64> = s.structure.sel_tracks.iter().copied().collect();
                    crate::tags::edit_tags(s, tx, &ids, false);
                }))
                .child(ui::button(th, "st-color", t("colors.button"), Kind::Normal, Size::Small, true, |s: &mut State| {
                    let ids: Vec<i64> = s.structure.sel_tracks.iter().copied().collect();
                    crate::tags::pick_color(s, &ids);
                }))
                .child(ui::button(th, "st-remove", t("common.removeFromThisCrate"), Kind::Ghost, Size::Small, true, remove_selected))
                .child(ui::button(th, "st-deselect", t("crates.deselect"), Kind::Ghost, Size::Small, true, |s: &mut State| s.structure.sel_tracks.clear())),
        );
    }
    let head = |s: String, w: Option<f32>, right: bool| {
        let t = text(s.to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted).truncate();
        let t = if right { t.align(Align::End) } else { t };
        match w {
            Some(w) => t.w(w),
            None => t.grow(1.0).shrink().min_w(0.0),
        }
    };
    let (genre_col, others_col) = columns(s);
    let mut header = row()
        .w_full()
        .h(30.0)
        .gap(10.0)
        .pr(14.0)
        .pl(11.0)
        .items_center()
        .border_sides([1.0, 0.0, 1.0, 0.0], th.border_soft)
        .child(el().w(22.0))
        .child(head(t("common.titleArtist"), None, false))
        .child(head("BPM".into(), Some(48.0), true))
        .child(head("Key".into(), Some(44.0), false))
        .child(head(t("common.format"), Some(78.0), false));
    if genre_col {
        header = header.child(head(t("common.genre"), Some(120.0), false));
    }
    if others_col {
        header = header.child(head(t("crates.otherCrates"), Some(80.0), true));
    }
    p = p.child(header);
    if ids.is_empty() {
        return p.child(el().w_full().py(40.0).center().child(text(if kids > 0 { t("crates.onlyChildCrates") } else { t("crates.emptyCrate") }).font(theme::body()).color(th.muted)));
    }
    let version = (key_of(&sel), st.shape_version);
    p.child(
        col().key("st-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(
            col()
                .key(format!("st-rows-{}", key_of(&sel)))
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(ids.len(), 40.0, |s: &State, i| track_ids(s).get(i).map_or_else(|| format!("st-x{i}"), |id| format!("st-{id}")).into(), track_row)
                .virtual_rows_version(version),
        ),
    )
}

pub fn view(s: &State, th: &Theme) -> El {
    if s.store.is_none() {
        return el();
    }
    row()
        .key("view-structure")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_stretch()
        .child(tree_panel(s, th).w(tree_w(s)))
        .child(el().w(1.0).h_full().fill(th.border_soft))
        .child(detail_panel(s, th))
}
