//! Sort (inbox.js): pick a source (songs in no crate, recently added, an unsorted crate, a disk
//! folder), listen, and put songs into crates fast: ⌥1–9 pinned crates, ⌥⇧1–9 suggestions, / any crate.

use crate::app::{State, ViewId};
use crate::i18n::{group, t, tr, trn};
use crate::model::analysis::{added_in_plan, color_of, effective_path, suggest_crates, tag_changed, tag_of, track_matches, Suggestion};
use crate::model::sort_sources::{Node, Rank, Source, crate_order, is_done_in, next_crate, order_crate_tree, sort_songs, source_songs, stale_songs, unsorted_crate_tree, unsorted_crates};
use crate::model::{Id, Track, color_key, norm, value_text};
use crate::modal::{Modal, PickDialog, PickFor};
use crate::picker::{self, Opts, Picker, Spec};
use crate::player::{self, Item};
use crate::prefs::Prefs;
use crate::store::{Store, ToastAction};
use crate::theme::{self, Theme};
use crate::ui::{self, Keys, Kind, Size};
use rune::{Align, Color, Cursor, El, GrowthSpec, Key, KeyEvent, PointerPress, PopupItem, PopupMenu, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

pub struct Inbox {
    pub source: Source,
    pub filter: TextEdit,
    pub crate_filter: TextEdit,
    pub picker: Picker,
    pub show: String,
    pub sort: String,
    pub auto_advance: bool,
    pub move_out: bool,
    pub move_out_inbox: bool,
    pub collapsed: HashSet<String>,
    pub open_done: HashSet<String>,
    pub selected: Option<i64>,
    /// The sources menu (from the toolbar's source button) is open.
    pub sources_open: bool,
    cache: RefCell<Cache>,
}

#[derive(Default)]
struct Cache {
    tree_stamp: u64,
    list_stamp: u64,
    rank: Rank,
    tree: Vec<Node>,
    next: Option<Id>,
    /// Left and total of the fixed sources: no crate, last 7 days, last 30 days, the folder.
    counts: Vec<(usize, usize)>,
    source: Option<Source>,
    items: Vec<i64>,
    total: usize,
    done: HashSet<i64>,
    selected: Option<i64>,
    stale: Vec<i64>,
    suggestions: Vec<Suggestion>,
}

fn id_key(id: &Id) -> String {
    value_text(Some(&id.to_value()))
}

impl Inbox {
    pub fn load(p: &Prefs) -> Inbox {
        let show = p.get_str("inbox.show").map(str::to_string).unwrap_or_else(|| if p.get_bool("inbox.hideDone") == Some(true) { "todo".into() } else { "all".into() });
        Inbox {
            source: p.get("inbox.source").map_or(Source::Uncategorized, Source::from_value),
            filter: TextEdit::default(),
            crate_filter: TextEdit::default(),
            picker: Picker::default(),
            show,
            sort: p.get_str("inbox.sort").unwrap_or("added").to_string(),
            auto_advance: p.get_bool("inbox.autoAdvance").unwrap_or(true),
            move_out: p.get_bool("inbox.moveOut").unwrap_or(false),
            move_out_inbox: p.get_bool("inbox.moveOutInbox").unwrap_or(true),
            collapsed: p.get("inbox.collapsed").and_then(Value::as_array).map(|a| a.iter().map(|v| value_text(Some(v))).collect()).unwrap_or_default(),
            open_done: HashSet::new(),
            selected: None,
            sources_open: false,
            cache: RefCell::new(Cache::default()),
        }
    }
}

fn now_secs() -> i64 {
    crate::store::now_ms() / 1000
}

fn hash_of(parts: impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    parts.hash(&mut h);
    h.finish()
}

/// What the lists show, worked out again when the library, the plan or a choice changed.
fn derived(s: &State) -> std::cell::Ref<'_, Cache> {
    let ib = &s.inbox;
    if let Some(st) = &s.store
        && let Some(rules) = st.rules_now()
    {
        let src = ib.source.to_value().to_string();
        let tree_stamp = hash_of((st.data_version, st.shape_version, &src));
        let list_stamp = hash_of((tree_stamp, &ib.filter.text, &ib.show, &ib.sort, ib.selected, st.profiles_now().is_some()));
        let (old_tree, old_list) = {
            let c = ib.cache.borrow();
            (c.tree_stamp, c.list_stamp)
        };
        if old_tree != tree_stamp || old_list != list_stamp {
            let mut c = ib.cache.borrow_mut();
            let (base, eff, now) = (&st.base, &st.eff, now_secs());
            if old_tree != tree_stamp {
                let tree = unsorted_crate_tree(base, eff, rules, ib.source.crate_id(), now);
                let mut rank = std::mem::take(&mut c.rank);
                c.tree = order_crate_tree(tree, eff, &mut rank);
                c.rank = rank;
                c.next = next_crate(&c.tree);
                let mut fixed = vec![Source::Uncategorized, Source::Recent(7), Source::Recent(30)];
                if let Source::Folder(_) = ib.source {
                    fixed.push(ib.source.clone());
                }
                c.counts = fixed
                    .iter()
                    .map(|src| {
                        let list = source_songs(base, eff, src, now);
                        (list.iter().filter(|t| !is_done_in(base, eff, rules, src, t)).count(), list.len())
                    })
                    .collect();
            }
            let source = match &ib.source {
                Source::Crate(id) if !eff.crates.contains_key(id) => Source::Uncategorized,
                other => other.clone(),
            };
            let mut all = source_songs(base, eff, &source, now);
            c.done = all.iter().filter(|t| is_done_in(base, eff, rules, &source, t)).map(|t| t.id).collect();
            c.total = all.len();
            sort_songs(&mut all, &ib.sort);
            let done = &c.done;
            let shown = |t: &Track| ib.show == "all" || Some(t.id) == ib.selected || (ib.show == "done") == done.contains(&t.id);
            let items: Vec<i64> = all.iter().filter(|t| track_matches(eff, t, &ib.filter.text) && shown(t)).map(|t| t.id).collect();
            c.selected = ib.selected.filter(|id| items.contains(id)).or_else(|| items.iter().copied().find(|id| !c.done.contains(id))).or_else(|| items.first().copied());
            c.items = items;
            c.stale = source.crate_id().map_or_else(Vec::new, |id| stale_songs(eff, rules, id));
            c.suggestions = match (c.selected.and_then(|id| base.tracks.get(&id)), st.profiles_now()) {
                (Some(t), Some(p)) => suggest_crates(eff, p, t, 5, Some(&unsorted_crates(eff, rules))),
                _ => Vec::new(),
            };
            c.source = Some(source);
            c.tree_stamp = tree_stamp;
            c.list_stamp = list_stamp;
        }
    }
    ib.cache.borrow()
}

/// The song the details show (the remembered one, or the first left to sort).
fn selected_id(s: &State) -> Option<i64> {
    derived(s).selected
}

fn from_unsorted(s: &State) -> bool {
    match (&s.inbox.source, s.store.as_ref().and_then(|st| st.rules_now())) {
        (Source::Crate(id), Some(r)) => r.skip.contains(id),
        _ => false,
    }
}

fn move_out_on(s: &State) -> bool {
    if from_unsorted(s) { s.inbox.move_out_inbox } else { s.inbox.move_out }
}

fn pinned(st: &Store) -> Vec<Id> {
    st.marks.pinned_crates.iter().filter_map(Id::from_value).filter(|id| st.eff.crates.contains_key(id)).collect()
}

fn left_in(s: &State, src: &Source) -> usize {
    let Some(st) = &s.store else { return 0 };
    let Some(rules) = st.rules_now() else { return 0 };
    source_songs(&st.base, &st.eff, src, now_secs()).iter().filter(|t| !is_done_in(&st.base, &st.eff, rules, src, t)).count()
}

// ---------- actions ----------

pub fn set_source(s: &mut State, src: Source, tx: Option<&mut Tx>) {
    if let (Source::Crate(id), Some(st)) = (&src, &s.store) {
        // Show the new source: open the crates it sits in.
        let mut p = st.eff.crates.get(id).map(|c| c.parent.clone());
        while let Some(parent) = p {
            s.inbox.collapsed.remove(&id_key(&parent));
            p = st.eff.crates.get(&parent).map(|c| c.parent.clone());
        }
        save_collapsed(s);
    }
    let is_crate = matches!(src, Source::Crate(_));
    s.inbox.sources_open = false;
    s.inbox.source = src;
    s.prefs.set("inbox.source", s.inbox.source.to_value());
    s.inbox.selected = None;
    if is_crate && s.inbox.sort == "added" {
        s.inbox.sort = "order".into();
    }
    if !is_crate && s.inbox.sort == "order" {
        s.inbox.sort = "added".into();
    }
    if let Some(tx) = tx {
        tx.scroll_into_view("ib-row-top");
    }
}

pub fn go_next_crate(s: &mut State) {
    let next = derived(s).next.clone();
    match next {
        Some(id) => set_source(s, Source::Crate(id), None),
        None => crate::app::toast(s, t("sort.allDone"), false),
    }
}

fn save_collapsed(s: &mut State) {
    let list: Vec<Value> = s.inbox.collapsed.iter().map(|k| json!(k)).collect();
    s.prefs.set("inbox.collapsed", Value::Array(list));
}

fn toggle_collapsed(s: &mut State, key: String) {
    if !s.inbox.collapsed.remove(&key) {
        s.inbox.collapsed.insert(key);
    }
    save_collapsed(s);
}

fn select(s: &mut State, id: i64, tx: Option<&mut Tx>) {
    let prev = selected_id(s);
    let was_playing = s.player.engine.playing() && prev.is_some_and(|p| s.player.is_current(&format!("t{p}")));
    s.inbox.selected = Some(id);
    if let Some(tx) = tx {
        tx.scroll_into_view(format!("ib-{id}"));
    }
    if was_playing && prev != Some(id) {
        play(s, id, None);
    }
}

fn play(s: &mut State, id: i64, at: Option<f64>) {
    let Some(item) = s.store.as_ref().and_then(|st| st.base.tracks.get(&id)).map(Item::track) else { return };
    player::play(s, item, at);
}

fn toggle_play(s: &mut State, id: i64) {
    if s.player.is_current(&format!("t{id}")) {
        player::toggle(s);
    } else {
        play(s, id, None);
    }
}

fn move_by(s: &mut State, delta: i64, tx: &mut Tx) {
    let (items, sel) = {
        let c = derived(s);
        (c.items.clone(), c.selected)
    };
    let idx = sel.and_then(|id| items.iter().position(|x| *x == id)).map_or(-1, |i| i as i64);
    let i = (idx + delta).clamp(0, items.len() as i64 - 1);
    if let Some(id) = items.get(i as usize) {
        select(s, *id, Some(tx));
    }
}

/// The song after the selected one that is not sorted yet (else the next one).
fn next_after(s: &State, id: i64, or_before: bool) -> Option<i64> {
    let c = derived(s);
    let idx = c.items.iter().position(|x| *x == id)?;
    c.items[idx + 1..]
        .iter()
        .copied()
        .find(|x| !c.done.contains(x))
        .or_else(|| c.items.get(idx + 1).copied())
        .or_else(|| if or_before && idx > 0 { c.items.get(idx - 1).copied() } else { None })
}

fn toggle_crate(s: &mut State, crate_id: Id, force_add: bool) {
    let Some(tid) = selected_id(s) else { return };
    let source = s.inbox.source.clone();
    let left_before = if matches!(source, Source::Crate(_)) { left_in(s, &source) } else { 0 };
    let move_out = move_out_on(s);
    let Some(st) = &mut s.store else { return };
    let Some(track) = st.base.tracks.get(&tid) else { return };
    let name = track.name().to_string();
    let crate_path = st.eff.path_of(&crate_id);
    let in_it = st.eff.members_of(&crate_id).contains(&tid);
    if in_it && !force_add {
        let title = tr("sort.removedFrom", &[("name", &name), ("crate", &crate_path)]);
        if added_in_plan(&st.base, &st.eff, tid).contains(&crate_id) {
            // Added earlier in this plan: take that back instead of staging an add and a remove.
            let reverted = st.revert_add(&crate_id, tid);
            if !reverted.is_empty() {
                let again = json!({ "key": "sort.addedTo", "params": { "name": name, "crate": crate_path } });
                crate::app::toast_action_with(s, title, t("common.undo"), ToastAction::Commit(again, reverted), 5.0);
            }
            return;
        }
        st.commit(json!({ "key": "sort.removedFrom", "params": { "name": name, "crate": crate_path } }), vec![Store::op_remove(&crate_id, tid)], false);
        return;
    }
    if in_it {
        return;
    }
    let mut add = Store::op_add(&crate_id, tid);
    if let Source::Crate(src) = &source {
        add["source"] = src.to_value(); // where the song was sorted from (for the plan summary)
    }
    let mut ops = vec![add];
    let leave = match &source {
        Source::Crate(src) => move_out && *src != crate_id && st.eff.members_of(src).contains(&tid),
        _ => false,
    };
    if let (true, Source::Crate(src)) = (leave, &source) {
        ops.push(Store::op_remove(src, tid));
    }
    let extra = if leave { json!([{ "key": "sort.removedFromSource" }]) } else { json!([]) };
    let change = st.commit(json!({ "key": "sort.addedTo", "params": { "name": name, "crate": crate_path }, "extra": extra }), ops, false);
    if change.is_some() {
        if s.inbox.auto_advance
            && let Some(next) = next_after(s, tid, false)
        {
            select(s, next, None);
        }
        celebrate(s, left_before);
    }
}

/// When the last song of a crate gets sorted, offers the next crate.
fn celebrate(s: &mut State, left_before: usize) {
    let src = s.inbox.source.clone();
    let Source::Crate(id) = &src else { return };
    if left_before == 0 || left_in(s, &src) > 0 {
        return;
    }
    let next = derived(s).next.clone();
    let Some(st) = &s.store else { return };
    let text = tr("sort.allSorted", &[("crate", &st.eff.path_of(id))]);
    match next {
        Some(n) => {
            let label = tr("sort.nextCrateNamed", &[("crate", &st.eff.crates[&n].name)]);
            crate::app::toast_action_with(s, text, label, ToastAction::NextCrate, 10.0);
        }
        None => crate::app::toast(s, text, false),
    }
}

/// Reject: staged in the plan (removed from Serato and the file moved to the Trash when applied).
/// keep_file (⇧X): only removed from the library.
fn reject_selected(s: &mut State, keep_file: bool) {
    let Some(tid) = selected_id(s) else { return };
    let next = next_after(s, tid, true);
    let was_playing = s.player.engine.playing() && s.player.is_current(&format!("t{tid}"));
    let src = s.inbox.source.clone();
    let left_before = if matches!(src, Source::Crate(_)) { left_in(s, &src) } else { 0 };
    let Some(st) = &mut s.store else { return };
    let Some(name) = st.base.tracks.get(&tid).map(|t| t.name().to_string()) else { return };
    let ops = if keep_file { vec![Store::op_remove_track(tid, "", false)] } else { vec![Store::op_reject(tid)] };
    let key = if keep_file { "op.removeTrack" } else { "common.rejectTrack" };
    if st.commit(json!({ "key": key, "params": { "track": name } }), ops, false).is_none() {
        return;
    }
    if let Some(n) = next {
        s.inbox.selected = Some(n);
        if was_playing {
            play(s, n, None);
        }
    }
    celebrate(s, left_before);
}

fn clean_out(s: &mut State, crate_id: Id) {
    let Some(st) = &mut s.store else { return };
    let Some(rules) = st.rules_now() else { return };
    let ids = stale_songs(&st.eff, rules, &crate_id);
    if ids.is_empty() {
        return;
    }
    let path = st.eff.path_of(&crate_id);
    let ops = ids.iter().map(|a| Store::op_remove(&crate_id, *a)).collect();
    st.commit(json!({ "key": "sort.removedSorted", "n": ids.len(), "params": { "crate": path } }), ops, false);
}

fn set_pinned(s: &mut State, ids: Vec<Id>) {
    if let Some(st) = &mut s.store {
        st.set_pinned_crates(ids.iter().map(Id::to_value).collect());
    }
}

fn open_pick(s: &mut State, tx: &mut Tx, title: String, purpose: PickFor, exclude: HashSet<Id>, allow_create: bool) {
    s.modal = Some(Modal::PickCrate(PickDialog { title, picker: Picker::default(), purpose, exclude, allow_create }));
    tx.focus_when_shown("pick-dialog-input", false);
}

/// A crate picked in the dialog.
pub fn on_picked(s: &mut State, purpose: PickFor, id: Id) {
    match purpose {
        PickFor::SortSource => set_source(s, Source::Crate(id), None),
        PickFor::AddPin => {
            if let Some(st) = &s.store {
                let mut p = pinned(st);
                p.push(id);
                set_pinned(s, p);
            }
        }
        PickFor::AddToCrate => toggle_crate(s, id, true),
        _ => {}
    }
}

// ---------- menus ----------

fn song_menu(s: &mut State, tid: i64, at: PointerPress, tx: &mut Tx) {
    if selected_id(s) != Some(tid) {
        select(s, tid, None);
    }
    let Some(st) = &s.store else { return };
    let Some(trk) = st.base.tracks.get(&tid) else { return };
    let crates: Vec<Id> = st.eff.crates_of(tid).to_vec();
    let playing = s.player.is_current(&format!("trk{tid}")) && s.player.engine.playing();
    let exists = trk.exists;
    let mut menu = PopupMenu::new()
        .item(PopupItem::new("play", if playing { t("common.pause") } else { t("common.play") }).keys("space"))
        .item(PopupItem::new("start", t("common.playFromStart")).keys("q"))
        .separator()
        .item(PopupItem::new("add", t("sort.addToCrateMenu")).keys("slash"));
    for (i, c) in crates.iter().take(6).enumerate() {
        menu = menu.item(PopupItem::new(format!("rm{i}"), tr("sort.removeFromCrate", &[("crate", &st.eff.path_of(c))])));
    }
    menu = menu
        .separator()
        .item(PopupItem::new("reject", t("common.reject")).keys("x").destructive(true))
        .item(PopupItem::new("keep", t("common.removeKeepFile")).keys("shift+x"))
        .separator()
        .item(PopupItem::new("note", crate::notes::menu_label(s, Some(tid), "")).keys("m"))
        .items(crate::tags::menu_items(st, &[tid]));
    if crate::spectrum::available(s) {
        menu = menu.item(PopupItem::new("spectrum", t("common.spectrum")).enabled(exists));
    }
    menu = menu.item(PopupItem::new("finder", t("common.showInFinder")).enabled(exists));
    let name = trk.name().to_string();
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("play") => toggle_play(s, tid),
        Some("start") => play(s, tid, Some(0.0)),
        Some("add") => {
            let have: HashSet<Id> = crates.iter().cloned().collect();
            open_pick(s, tx, tr("sort.addTrackTitle", &[("track", &name)]), PickFor::AddToCrate, have, true);
        }
        Some("reject") => reject_selected(s, false),
        Some("keep") => reject_selected(s, true),
        Some("tags") => crate::tags::edit_tags(s, tx, &[tid], false),
        Some("note") => crate::notes::note_dialog(s, tx, Some(tid), ""),
        Some("spectrum") => {
            if let Some(st) = &s.store
                && let Some(t) = st.base.tracks.get(&tid)
            {
                let (p, title, q) = (effective_path(&st.eff, t).to_string(), t.name().to_string(), st.track_quality(t));
                crate::spectrum::open(s, p, title, q);
            }
        }
        Some("color") => crate::tags::pick_color(s, &[tid]),
        Some("finder") => {
            if let Some(st) = &s.store
                && let Some(trk) = st.base.tracks.get(&tid)
            {
                crate::app::reveal(effective_path(&st.eff, trk));
            }
        }
        Some(k) if k.starts_with("rm") => {
            if let Some(c) = k[2..].parse::<usize>().ok().and_then(|i| crates.get(i)) {
                toggle_crate(s, c.clone(), false);
            }
        }
        _ => {}
    });
}

fn crate_menu(s: &mut State, id: Id, total: usize, has_kids: bool, at: PointerPress, tx: &mut Tx) {
    let Some(st) = &s.store else { return };
    let stale = st.rules_now().map_or(0, |r| stale_songs(&st.eff, r, &id).len());
    let collapsed = s.inbox.collapsed.contains(&id_key(&id));
    let mut menu = PopupMenu::new();
    if total > 0 {
        menu = menu.item(PopupItem::new("sort", t("sort.sortCrate")));
    }
    if stale > 0 {
        menu = menu.item(PopupItem::new("clean", trn(stale as i64, "common.removeSorted", &[])));
    }
    if has_kids {
        menu = menu.item(PopupItem::new("fold", if collapsed { t("common.expand") } else { t("common.collapse") }));
    }
    menu = menu.separator().item(PopupItem::new("open", t("sort.openInCrates")));
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, _tx: &mut Tx| match picked {
        Some("sort") => set_source(s, Source::Crate(id.clone()), None),
        Some("clean") => clean_out(s, id.clone()),
        Some("fold") => toggle_collapsed(s, id_key(&id)),
        Some("open") => {
            s.prefs.set("tree.selected", id.to_value());
            crate::app::navigate(s, ViewId::Structure);
        }
        _ => {}
    });
}

fn list_menu(s: &mut State, which: &'static str, tx: &mut Tx) {
    let (pref, cur, opts): (&str, String, Vec<(&str, String)>) = if which == "sort" {
        ("inbox.sort", s.inbox.sort.clone(), vec![("added", t("sort.newestFirst")), ("order", t("sort.crateOrder")), ("bpm", "BPM".into()), ("artist", t("sort.artist")), ("title", t("sort.title"))])
    } else {
        ("inbox.show", s.inbox.show.clone(), vec![("all", t("sort.allSongs")), ("todo", t("sort.notSorted")), ("done", t("sort.sortedOnly"))])
    };
    let menu = PopupMenu::picker(opts.into_iter().map(|(k, v)| (k.to_string(), v)), &cur);
    tx.popup_menu(menu, format!("ib-{which}"), move |s: &mut State, picked: Option<&str>, _tx: &mut Tx| {
        if let Some(v) = picked {
            if which == "sort" {
                s.inbox.sort = v.to_string();
            } else {
                s.inbox.show = v.to_string();
            }
            s.prefs.set_str(pref, v);
        }
    });
}

// ---------- keys ----------

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if s.inbox.sources_open && matches!(e.key, Key::Escape) {
        s.inbox.sources_open = false;
        return true;
    }
    let m = e.mods;
    if m.cmd || m.ctrl {
        return false;
    }
    use rune::PhysicalKeyCode as P;
    let digit = match tx.physical_key() {
        Some(P::Digit1) => Some(0),
        Some(P::Digit2) => Some(1),
        Some(P::Digit3) => Some(2),
        Some(P::Digit4) => Some(3),
        Some(P::Digit5) => Some(4),
        Some(P::Digit6) => Some(5),
        Some(P::Digit7) => Some(6),
        Some(P::Digit8) => Some(7),
        Some(P::Digit9) => Some(8),
        _ => None,
    };
    // ⌥1–9: a pinned crate; ⌥⇧1–9: a suggested one (1–8 alone are the player's hot cues).
    if let Some(n) = digit.filter(|_| m.alt) {
        let target = if m.shift {
            derived(s).suggestions.get(n).map(|x| (x.id.clone(), true))
        } else {
            s.store.as_ref().and_then(|st| pinned(st).get(n).cloned()).map(|id| (id, false))
        };
        if let Some((id, force)) = target {
            toggle_crate(s, id, force);
        }
        return true;
    }
    if m.alt {
        return false;
    }
    let sel = selected_id(s);
    match &e.key {
        Key::Down => move_by(s, 1, tx),
        Key::Up => move_by(s, -1, tx),
        Key::Right => player::seek_by(s, if m.shift { 30.0 } else { 10.0 }),
        Key::Left => player::seek_by(s, if m.shift { -30.0 } else { -10.0 }),
        Key::Delete | Key::Backspace => reject_selected(s, false),
        Key::Text(k) => match k.as_str() {
            "j" => move_by(s, 1, tx),
            "k" => move_by(s, -1, tx),
            " " => {
                if let Some(id) = sel {
                    toggle_play(s, id);
                }
            }
            "q" | "w" | "e" | "r" => {
                let at = match k.as_str() {
                    "q" => 0.0,
                    "w" => 0.25,
                    "e" => 0.5,
                    _ => 0.75,
                };
                if let Some(id) = sel {
                    play(s, id, Some(at));
                }
            }
            "/" => tx.focus("ib-picker-input", true),
            "n" => go_next_crate(s),
            "g" => {
                if let Some(id) = sel {
                    crate::tags::edit_tags(s, tx, &[id], false);
                }
            }
            "m" => {
                if let Some(id) = sel {
                    crate::notes::note_dialog(s, tx, Some(id), "");
                }
            }
            "c" => {
                if let Some(id) = sel {
                    crate::tags::pick_color(s, &[id]);
                }
            }
            "x" => reject_selected(s, false),
            "X" => reject_selected(s, true),
            _ => return false,
        },
        _ => return false,
    }
    true
}

// ---------- view ----------

fn left_count(th: &Theme, left: usize, total: usize) -> El {
    let tip = tr("sort.remaining", &[("left", &group(left as i64)), ("total", &group(total as i64))]);
    if left == 0 && total > 0 {
        el().px(7.0).h(18.0).radius(9.0).center().fill(th.ok_soft).help(tip).child(text("✓").font(TextStyle::new(11.0, 600.0)).color(th.ok))
    } else {
        ui::count(th, left as i64, None).help(tip)
    }
}

fn source_button(th: &Theme, key: String, label: String, sub: Option<String>, active: bool, indent: f32, left: usize, total: usize) -> El {
    let mut name = row().shrink().min_w(0.0).child(text(label.clone()).font(theme::body()).color(if active { th.accent } else { th.text }).truncate());
    if let Some(sub) = sub {
        name = name.child(text(format!(" {sub}")).font(theme::small()).color(th.muted).truncate());
    }
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .pl(10.0 + indent)
        .pr(10.0)
        .py(7.0)
        .radius(8.0)
        .items_center()
        .justify_between()
        .fill(if active { th.accent_soft } else { Color::TRANSPARENT })
        .hover_fill(if active { th.accent_soft } else { th.hover })
        .cursor(Cursor::Pointer)
        .help(label)
        .child(name)
        .child(left_count(th, left, total))
}

fn sources_panel(s: &State, th: &Theme, c: &Cache) -> El {
    let ib = &s.inbox;
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let active = |src: &Source| *src == ib.source;
    let mut p = ui::panel(th).key("ib-sources").px(10.0).pb(12.0).scroll(ScrollSpec { stick_bottom: false });
    p = p.child(ui::section_label(th, &t("sort.source")));
    let fixed = [(Source::Uncategorized, t("common.inNoCrate")), (Source::Recent(7), tr("common.recentlyAdded", &[("n", &7)])), (Source::Recent(30), tr("common.recentlyAdded", &[("n", &30)]))];
    for (i, (src, label)) in fixed.into_iter().enumerate() {
        let (left, total) = c.counts.get(i).copied().unwrap_or((0, 0));
        let a = active(&src);
        p = p.child(source_button(th, format!("src-{i}"), label, None, a, 0.0, left, total).on_press(move |s: &mut State| set_source(s, src.clone(), None)));
    }
    if let Source::Folder(path) = &ib.source {
        let (left, total) = c.counts.get(3).copied().unwrap_or((0, 0));
        let short = crate::fmt::short_path(path);
        let dir = short.rsplit_once('/').map_or(String::new(), |(d, _)| d.to_string());
        p = p.child(ui::section_label(th, &t("sort.sortFromFolder"))).child(source_button(th, "src-folder".into(), crate::model::base_name(path).to_string(), Some(dir), true, 0.0, left, total));
    }
    let folder_label = if matches!(ib.source, Source::Folder(_)) { t("sort.pickAnotherFolder") } else { t("sort.pickFromFolders") };
    p = p.child(ui::button(th, "ib-folders", folder_label, Kind::Ghost, Size::Normal, true, |s: &mut State| crate::app::navigate(s, ViewId::Folders)));

    // Unsorted crates.
    let all = crate_order(&c.tree);
    let next = c.next.clone();
    p = p.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .mt(14.0)
            .mb(6.0)
            .child(text(t("common.sortFromCrate").to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted))
            .child(ui::button(th, "ib-next-crate", t("sort.next"), Kind::Ghost, Size::Tiny, next.is_some(), go_next_crate).help(t("sort.nextCrateButton"))),
    );
    let filter = ib.crate_filter.text.trim().to_string();
    if all.len() >= 8 || !filter.is_empty() {
        p = p.child(
            text_input(&ib.crate_filter, theme::small())
                .key("ib-crate-filter")
                .single_line()
                .align_y(Align::Center)
                .placeholder(t("common.filterCrates"), th.muted)
                .w_full()
                .h(28.0)
                .min_h(28.0)
                .px(8.0)
                .mb(6.0)
                .radius(6.0)
                .fill(th.field)
                .border(1.0, th.border)
                .on_edit(|s: &mut State| &mut s.inbox.crate_filter),
        );
    }
    if !filter.is_empty() {
        let words: Vec<String> = norm(&filter).split(' ').filter(|w| !w.is_empty()).map(str::to_string).collect();
        let hits: Vec<&&Node> = all.iter().filter(|n| words.iter().all(|w| norm(&eff.path_of(&n.id)).contains(w.as_str()))).collect();
        if hits.is_empty() {
            p = p.child(el().px(10.0).py(6.0).child(text(t("common.noMatchingCrate")).font(theme::small()).color(th.muted)));
        }
        for n in hits {
            let src = Source::Crate(n.id.clone());
            p = p.child(source_button(th, format!("cf-{}", id_key(&n.id)), eff.path_of(&n.id), None, active(&src), 0.0, n.left, n.total).on_press(move |s: &mut State| set_source(s, src.clone(), None)));
        }
    } else {
        p = p.children(level(s, th, &c.tree, "root".into(), 0));
    }
    // A sorted crate picked with "Pick another crate…" is listed on its own.
    if let Source::Crate(id) = &ib.source
        && !st.rules_now().is_some_and(|r| r.skip.contains(id))
        && eff.crates.contains_key(id)
    {
        let left = c.total - c.done.len();
        p = p.child(source_button(th, "src-other".into(), eff.path_of(id), None, true, 0.0, left, c.total));
    }
    p.child(ui::button_tx(th, "ib-pick-crate", t("sort.pickAnotherCrate"), Kind::Ghost, Size::Normal, true, |s: &mut State, tx: &mut Tx| {
        open_pick(s, tx, t("sort.chooseCrate"), PickFor::SortSource, HashSet::new(), false);
    }))
}

fn chev(th: &Theme, kids: bool, open: bool) -> El {
    el().w(16.0).center().child(text(if !kids { "" } else if open { "▾" } else { "▸" }).font(TextStyle::new(10.0, 600.0)).color(th.muted))
}

/// One level of the unsorted-crate tree: crates with songs left first; finished ones fold into one
/// "N done" row.
fn level(s: &State, th: &Theme, nodes: &[Node], parent: String, depth: usize) -> Vec<El> {
    let st = s.store.as_ref().unwrap();
    let ib = &s.inbox;
    let (done, todo): (Vec<&Node>, Vec<&Node>) = nodes.iter().partition(|n| n.left_ids.is_empty() && !n.has_active);
    let mut out: Vec<El> = Vec::new();
    for n in todo {
        out.extend(node(s, th, n, depth));
    }
    if !done.is_empty() {
        let open = ib.open_done.contains(&parent);
        let key = parent.clone();
        out.push(
            row()
                .key(format!("done-{parent}"))
                .w_full()
                .pl(10.0 + depth as f32 * 14.0)
                .pr(10.0)
                .py(7.0)
                .radius(8.0)
                .items_center()
                .hover_fill(th.hover)
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| {
                    if !s.inbox.open_done.remove(&key) {
                        s.inbox.open_done.insert(key.clone());
                    }
                })
                .child(chev(th, true, open))
                .child(text(trn(done.len() as i64, "sort.cratesDone", &[])).font(theme::small()).color(th.muted)),
        );
        if open {
            for n in done {
                out.extend(node(s, th, n, depth));
            }
        }
    }
    let _ = st;
    out
}

fn node(s: &State, th: &Theme, n: &Node, depth: usize) -> Vec<El> {
    let st = s.store.as_ref().unwrap();
    let key = id_key(&n.id);
    let kids = !n.children.is_empty();
    let open = kids && !s.inbox.collapsed.contains(&key);
    let (id, total) = (n.id.clone(), n.total);
    let (id2, k2, k3) = (n.id.clone(), key.clone(), key.clone());
    let name = st.eff.crates.get(&n.id).map_or(String::new(), |c| c.name.clone());
    let b = row()
        .key(format!("cr-{key}"))
        .w_full()
        .gap(4.0)
        .pl(10.0 + depth as f32 * 14.0)
        .pr(10.0)
        .py(7.0)
        .radius(8.0)
        .items_center()
        .justify_between()
        .fill(if n.active { th.accent_soft } else { Color::TRANSPARENT })
        .hover_fill(if n.active { th.accent_soft } else { th.hover })
        .cursor(Cursor::Pointer)
        .help(st.eff.path_of(&n.id))
        .on_press(move |s: &mut State| {
            if total > 0 {
                set_source(s, Source::Crate(id.clone()), None);
            } else {
                toggle_collapsed(s, k2.clone());
            }
        })
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| crate_menu(s, id2.clone(), total, kids, at, tx))
        .child(
            row()
                .shrink()
                .min_w(0.0)
                .items_center()
                .child(chev(th, kids, open).on_press(move |s: &mut State| {
                    if kids {
                        toggle_collapsed(s, k3.clone());
                    }
                }))
                .child(text(name).font(theme::body()).color(if n.active { th.accent } else { th.text }).truncate()),
        )
        .child(left_count(th, n.left_ids.len(), n.total));
    let mut out = vec![b];
    if open {
        out.extend(level(s, th, &n.children, key, depth + 1));
    }
    out
}

fn head_cell(th: &Theme, s: &str, w: Option<f32>, right: bool) -> El {
    let t = text(s.to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted).truncate();
    let t = if right { t.align(Align::End) } else { t };
    match w {
        Some(w) => t.w(w),
        None => t.grow(1.0).shrink().min_w(0.0),
    }
}

/// The song details beside the list: narrower in a narrow window.
fn detail_w(s: &State) -> f32 {
    if crate::shell::content_w(s) < 1100.0 { 300.0 } else { 340.0 }
}

/// The list is too narrow for the genre column.
fn narrow(s: &State) -> bool {
    crate::shell::content_w(s) - detail_w(s) < 820.0
}

fn track_row(s: &State, i: usize) -> El {
    let th = Theme::get(s.dark.get());
    let c = derived(s);
    let Some(&id) = c.items.get(i) else { return el() };
    let st = s.store.as_ref().unwrap();
    let Some(trk) = st.base.tracks.get(&id) else { return el() };
    let done = c.done.contains(&id);
    let sel = c.selected == Some(id);
    let n = st.eff.crates_of(id).len();
    let current = s.player.is_current(&format!("trk{id}"));
    let status = if current {
        if s.player.engine.playing() { "♪" } else { "❚❚" }
    } else if done {
        "✓"
    } else {
        ""
    };
    let stripe = color_key(color_of(&st.eff, trk)).map_or(Color::TRANSPARENT, Color::srgb);
    let mut title = row().gap(6.0).items_center().min_w(0.0).child(text(trk.name().to_string()).font(theme::medium()).color(th.text).truncate().shrink());
    if let Some(m) = crate::notes::mark(st, &th, Some(id), "") {
        title = title.child(m);
    }
    if !trk.exists {
        title = title.child(el().px(6.0).h(17.0).radius(4.0).center().fill(th.danger_soft).child(text(t("common.missingFile")).font(TextStyle::new(11.0, 500.0)).color(th.danger)));
    }
    let q = st.track_quality(trk);
    let genre_changed = tag_changed(&st.eff, trk, "genre");
    let narrow = narrow(s);
    let mut r = row()
        .key(format!("ib-{id}"))
        .w_full()
        .h(44.0)
        .items_center()
        .gap(if narrow { 8.0 } else { 10.0 })
        .pr(14.0)
        .fill(if sel { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if sel { th.sel } else { th.hover })
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
        .on_press(move |s: &mut State| select(s, id, None))
        .on_double_press(move |s: &mut State| play(s, id, None))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| song_menu(s, id, at, tx))
        .child(el().w(3.0).h_full().fill(stripe))
        .child(text(status).font(theme::small()).color(if sel { th.accent } else { th.ok }).w(22.0).align(Align::Center).ml(8.0))
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .opacity(if done { 0.55 } else { 1.0 })
                .child(title)
                .child(text(if trk.artist.is_empty() { "—".to_string() } else { trk.artist.clone() }).font(theme::small()).color(th.muted).truncate()),
        )
        .child(text(crate::fmt::bpm(trk.bpm)).font(theme::nums(theme::body())).color(th.text).w(if narrow { 44.0 } else { 48.0 }).align(Align::End))
        .child(text(if trk.key.is_empty() { "–".to_string() } else { trk.key.clone() }).font(theme::body()).color(th.text).w(if narrow { 40.0 } else { 44.0 }))
        .child(ui::quality_badge(&th, &q, true, theme::small()).w(if narrow { 72.0 } else { 78.0 }));
    if !narrow {
        r = r.child(text(tag_of(&st.eff, trk, "genre").to_string()).font(theme::small()).color(if genre_changed { th.accent } else { th.muted }).w(110.0).truncate());
    }
    let count = if n > 0 {
        el().px(7.0).py(1.0).radius(999.0).fill(th.accent_soft).child(text(n.to_string()).font(TextStyle::new(11.0, 500.0)).color(th.accent))
    } else {
        text("0").font(theme::small()).color(th.muted)
    };
    r.child(row().w(if narrow { 44.0 } else { 52.0 }).justify_end().child(count))
}

fn select_button(th: &Theme, key: &'static str, label: String, tip: Option<String>) -> El {
    let b = row()
        .key(key)
        .gap(6.0)
        .px(10.0)
        .h(28.0)
        .radius(6.0)
        .items_center()
        .fill(th.field)
        .border(1.0, th.border)
        .hover_fill(th.hover)
        .cursor(Cursor::Pointer)
        .child(text(label).font(theme::small()).color(th.text))
        .child(text("⌄").font(theme::small()).color(th.muted));
    match tip {
        Some(t) => b.help(t),
        None => b,
    }
}

/// The source's name: what the toolbar's source button shows.
fn source_title(st: &Store, source: &Source) -> String {
    match source {
        Source::Uncategorized => t("sort.songsInNoCrate"),
        Source::Recent(d) => tr("common.recentlyAdded", &[("n", d)]),
        Source::Folder(p) => tr("sort.folderTitle", &[("name", &crate::model::base_name(p))]),
        Source::Crate(id) => st.eff.path_of(id),
    }
}

/// The toolbar: the source (a menu of every source), how far it is sorted, then the list's filter,
/// what it shows and its order, and the next crate.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let c = derived(s);
    let ib = &s.inbox;
    let narrow_bar = crate::shell::content_w(s) < 1100.0;
    let source = c.source.clone().unwrap_or(Source::Uncategorized);
    let title = source_title(st, &source);
    let done = c.done.len();
    let finished = done == c.total;
    let frac = if c.total > 0 { done as f32 / c.total as f32 } else { 0.0 };
    let source_button = row()
        .key("ib-source")
        .gap(8.0)
        .px(12.0)
        .h(30.0)
        .min_w(0.0)
        .max_w(if narrow_bar { 220.0 } else { 300.0 })
        .radius(7.0)
        .items_center()
        .fill(if ib.sources_open { th.accent_soft } else { th.panel2 })
        .border(1.0, th.border)
        .hover_fill(if ib.sources_open { th.accent_soft } else { th.hover })
        .cursor(Cursor::Pointer)
        .help(format!("{}\n{}", t("sort.source"), title))
        .on_press(|s: &mut State| s.inbox.sources_open = !s.inbox.sources_open)
        .child(text(title).font(theme::strong()).color(th.text).truncate().shrink())
        .child(text("⌄").font(theme::small()).color(th.muted));
    let progress_text = if narrow_bar { format!("{} / {}", group(done as i64), group(c.total as i64)) } else { tr("sort.progress", &[("done", &group(done as i64)), ("total", &group(c.total as i64))]) };
    let progress = row()
        .key("ib-progress")
        .gap(8.0)
        .items_center()
        .help(tr("sort.progress", &[("done", &group(done as i64)), ("total", &group(c.total as i64))]))
        .child(el().w(if narrow_bar { 56.0 } else { 88.0 }).h(4.0).radius(2.0).fill(th.panel2).clip_rounded(2.0).child(el().h_full().w_frac(frac).radius(2.0).fill(th.ok)))
        .child(text(progress_text).font(theme::nums(theme::small())).color(th.muted));
    let show_label = match ib.show.as_str() {
        "todo" => t("sort.notSorted"),
        "done" => t("sort.sortedOnly"),
        _ => t("sort.allSongs"),
    };
    let sort_label = match ib.sort.as_str() {
        "order" => t("sort.crateOrder"),
        "bpm" => "BPM".to_string(),
        "artist" => t("sort.artist"),
        "title" => t("sort.title"),
        _ => t("sort.newestFirst"),
    };
    let filter = text_input(&ib.filter, theme::small())
        .key("ib-filter")
        .single_line()
        .align_y(Align::Center)
        .placeholder(t("sort.filterPlaceholder"), th.muted)
        .w(if narrow_bar { 150.0 } else { 220.0 })
        .shrink()
        .min_w(100.0)
        .h(28.0)
        .px(8.0)
        .radius(6.0)
        .fill(th.field)
        .border(1.0, th.border)
        .on_edit(|s: &mut State| &mut s.inbox.filter);
    let mut trailing = vec![
        filter,
        select_button(th, "ib-show", show_label, Some(t("sort.listFilter"))).on_press(|s: &mut State, tx: &mut Tx| list_menu(s, "show", tx)),
        select_button(th, "ib-sort", sort_label, None).on_press(|s: &mut State, tx: &mut Tx| list_menu(s, "sort", tx)),
    ];
    if c.next.is_some() && (matches!(source, Source::Crate(_)) || finished) {
        let label = if narrow_bar { t("sort.next") } else { t("sort.nextCrate") };
        trailing.push(ui::button(th, "ib-next", label, if finished { Kind::Primary } else { Kind::Normal }, Size::Small, true, go_next_crate).help(format!("{} (N)", t("sort.nextCrateButton"))));
    }
    crate::shell::toolbar(s, th, vec![source_button, progress], trailing)
}

/// The sources menu under the toolbar's source button (the old left column), over everything.
pub fn overlay(s: &State, th: &Theme) -> Option<El> {
    if s.view != ViewId::Inbox || !s.inbox.sources_open || s.modal.is_some() || s.store.is_none() {
        return None;
    }
    let c = derived(s);
    let menu = sources_panel(s, th, &c).w(320.0).max_h((s.window_h.get() - 150.0).max(240.0)).anchored("ib-source", rune::Side::Bottom, Align::Start, 6.0).shadow(10.0, 28.0, Color::BLACK.alpha(if th.dark { 0.5 } else { 0.18 }));
    Some(
        el().key("ib-sources-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .child(el().absolute(0.0, 0.0).w_full().h_full().on_press(|s: &mut State| s.inbox.sources_open = false))
            .child(menu),
    )
}

fn list_panel(s: &State, th: &Theme, c: &Cache) -> El {
    let ib = &s.inbox;
    let source = c.source.clone().unwrap_or(Source::Uncategorized);
    let has_next = c.next.is_some();
    let narrow = narrow(s);
    let mut head = row()
        .w_full()
        .h(32.0)
        .items_center()
        .gap(if narrow { 8.0 } else { 10.0 })
        .pr(14.0)
        .pl(11.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
        .child(el().w(22.0))
        .child(head_cell(th, &t("common.titleArtist"), None, false))
        .child(head_cell(th, "BPM", Some(if narrow { 44.0 } else { 48.0 }), true))
        .child(head_cell(th, "Key", Some(if narrow { 40.0 } else { 44.0 }), false))
        .child(head_cell(th, &t("common.format"), Some(if narrow { 72.0 } else { 78.0 }), false));
    if !narrow {
        head = head.child(head_cell(th, &t("common.genre"), Some(110.0), false));
    }
    head = head.child(head_cell(th, "Crates", Some(if narrow { 44.0 } else { 52.0 }), true));
    let body = if c.items.is_empty() {
        let msg = if !ib.filter.text.is_empty() {
            t("sort.noSongsMatchFilter")
        } else if ib.show == "done" && c.total > 0 {
            t("sort.noneSorted")
        } else {
            t("sort.noSongsLeft")
        };
        let mut e = col().key("ib-empty").w_full().grow(1.0).items_center().gap(10.0).py(40.0).child(text(msg).font(theme::body()).color(th.muted));
        if ib.filter.text.is_empty() && !(ib.show == "done" && c.total > 0) && has_next {
            e = e.child(ui::button(th, "ib-empty-next", t("sort.nextCrate"), Kind::Primary, Size::Normal, true, go_next_crate));
        }
        e
    } else {
        col().key("ib-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(
            col()
                .key("ib-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    c.items.len(),
                    44.0,
                    |s: &State, i| {
                        let c = derived(s);
                        c.items.get(i).map_or_else(|| format!("ib-x{i}"), |id| format!("ib-{id}")).into()
                    },
                    track_row,
                )
                .virtual_rows_version(c.list_stamp),
        )
    };
    let mut pane = col().key("ib-list").grow(1.0).shrink().min_w(0.0).h_full();
    if !c.stale.is_empty() {
        // Sorted songs still in this unsorted crate: offered only while there are some.
        let id = source.crate_id().cloned();
        pane = pane.child(
            row()
                .key("ib-stale")
                .w_full()
                .gap(10.0)
                .px(14.0)
                .py(8.0)
                .items_center()
                .fill(th.panel2)
                .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
                .child(text(t("sort.removeSortedHint")).font(theme::small()).color(th.muted).truncate().shrink().grow(1.0).help(t("sort.removeSortedHint")))
                .child(ui::button(th, "ib-clean", trn(c.stale.len() as i64, "common.removeSorted", &[]), Kind::Normal, Size::Small, true, move |s: &mut State| {
                    if let Some(id) = &id {
                        clean_out(s, id.clone());
                    }
                })),
        );
    }
    pane.child(head).child(body)
}

fn meta_pair(th: &Theme, label: String, value: El) -> El {
    row().w_full().gap(10.0).items_center().child(text(label).font(theme::small()).color(th.muted).w(56.0)).child(value.grow(1.0).shrink().min_w(0.0))
}

fn small_text(th: &Theme, s: String, color: Color) -> El {
    let _ = th;
    text(s).font(theme::small()).color(color).truncate()
}

fn target(th: &Theme, key: String, kbd: String, name: String, why: Option<String>, on: bool, suggest: bool) -> El {
    let mut label = col().grow(1.0).shrink().min_w(0.0).child(text(name).font(theme::body()).color(th.text).truncate());
    if let Some(w) = why {
        label = label.child(text(w).font(TextStyle::new(11.0, 400.0)).color(th.muted).truncate());
    }
    row()
        .key(key)
        .w_full()
        .gap(8.0)
        .px(8.0)
        .py(6.0)
        .radius(8.0)
        .items_center()
        .fill(if on { th.ok_soft } else { th.panel2 })
        .border(1.0, if on { th.ok } else if suggest { th.border.alpha(0.6) } else { th.border })
        .cursor(Cursor::Pointer)
        .child(
            el().px(5.0)
                .h(18.0)
                .min_w(20.0)
                .radius(5.0)
                .center()
                .fill(th.panel2)
                .border(1.0, if on { th.ok } else { th.border })
                .child(text(kbd).font(TextStyle::new(11.0, 400.0)).color(if on { th.ok } else { th.muted })),
        )
        .child(label)
}

const PICKER: Spec = Spec {
    key: "ib-picker",
    get: |s| Some(&mut s.inbox.picker),
    read: |s| Some(&s.inbox.picker),
    opts: |s| Opts {
        allow_create: true,
        exclude: HashSet::new(),
        active: selected_id(s).and_then(|id| s.store.as_ref().map(|st| st.eff.crates_of(id).iter().cloned().collect())).unwrap_or_default(),
        placeholder: t("sort.otherCratePlaceholder"),
        inline: false,
    },
    pick: |s, id, _tx| toggle_crate(s, id, true),
};

fn check(th: &Theme, key: &'static str, on: bool, label: String, f: fn(&mut State)) -> El {
    row()
        .key(key)
        .gap(6.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press(f)
        .child(
            el().w(14.0)
                .h(14.0)
                .radius(4.0)
                .center()
                .fill(if on { th.accent } else { th.field })
                .border(1.0, if on { th.accent } else { th.border })
                .child(text(if on { "✓" } else { "" }).font(TextStyle::new(10.0, 700.0)).color(th.accent_ink)),
        )
        .child(text(label).font(theme::small()).color(th.muted))
}

fn detail_panel(s: &State, th: &Theme, c: &Cache) -> El {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let mut p = col().key("ib-detail").fill(th.panel).px(16.0).py(14.0).gap(0.0).scroll(ScrollSpec { stick_bottom: false });
    let Some(trk) = c.selected.and_then(|id| st.base.tracks.get(&id)) else {
        return p.child(el().w_full().py(40.0).center().child(text(t("sort.pickSong")).font(theme::body()).color(th.muted)));
    };
    let id = trk.id;
    let playing = s.player.is_current(&format!("trk{id}")) && s.player.engine.playing();
    let sub = [trk.artist.clone(), if trk.remixer.is_empty() { String::new() } else { format!("Remix: {}", trk.remixer) }].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    p = p.child(
        row()
            .w_full()
            .gap(12.0)
            .items_start()
            .child(
                el().key("ib-play")
                    .w(42.0)
                    .h(42.0)
                    .radius(21.0)
                    .center()
                    .fill(th.accent)
                    .cursor(Cursor::Pointer)
                    .help(t("common.playPauseSpace"))
                    .on_press(move |s: &mut State| toggle_play(s, id))
                    .child(text(if playing { "❚❚" } else { "▶" }).font(TextStyle::new(14.0, 600.0)).color(th.accent_ink)),
            )
            .child(
                col()
                    .grow(1.0)
                    .shrink()
                    .min_w(0.0)
                    .gap(2.0)
                    .child(text(trk.name().to_string()).font(TextStyle::new(15.0, 600.0)).color(th.text).wrap())
                    .child(text(if sub.is_empty() { t("sort.unknownArtist") } else { sub }).font(theme::body()).color(th.muted).wrap()),
            ),
    );
    let q = st.track_quality(trk);
    let dash = |v: &str| if v.is_empty() { "–".to_string() } else { v.to_string() };
    let can_tag = st.can_tag(Some(trk));
    let tagv = |f: &'static str| {
        let v = tag_of(eff, trk, f);
        let e = small_text(th, if v.is_empty() && can_tag { t("sort.addTag") } else { dash(v) }, if tag_changed(eff, trk, f) { th.accent } else if v.is_empty() && can_tag { th.muted } else { th.text });
        if !can_tag {
            return e;
        }
        e.cursor(Cursor::Pointer).help(format!("{}{}", if v.is_empty() { String::new() } else { format!("{v}\n") }, t("sort.editTagsHint"))).on_press(move |s: &mut State, tx: &mut Tx| crate::tags::edit_tags(s, tx, &[id], f == "comments"))
    };
    let plays = if trk.plays > 0 { trn(trk.plays, "sort.times", &[]) } else { t("sort.neverPlayed") };
    let color = crate::model::color_label(color_of(eff, trk));
    let color_el = {
        let c = row().gap(4.0).items_center().child(crate::tags::swatch(th, color_of(eff, trk), 12.0)).child(small_text(th, color, if crate::model::analysis::color_changed(eff, trk) { th.accent } else { th.text }));
        if can_tag { c.cursor(Cursor::Pointer).help(t("sort.colorHint")).on_press(move |s: &mut State| crate::tags::pick_color(s, &[id])) } else { c }
    };
    // Short values two to a line; the format (with its tags), genre, comment and album get a line
    // of their own, so they are not cut short.
    let short: Vec<(String, El)> = vec![
        ("BPM".into(), small_text(th, crate::fmt::bpm(trk.bpm), th.text)),
        ("Key".into(), small_text(th, dash(&trk.key), th.text)),
        (t("sort.length"), small_text(th, crate::fmt::duration(trk.length_ms), th.text)),
        (t("sort.plays"), small_text(th, plays, th.text)),
        (t("sort.added"), small_text(th, crate::fmt::date(trk.added_at), th.text)),
        (t("common.color"), color_el),
    ];
    let long: Vec<(String, El)> = vec![
        (t("common.format"), ui::quality_badge(th, &q, false, theme::small())),
        (t("common.genre"), tagv("genre")),
        (t("common.comment"), tagv("comments")),
        (t("sort.album"), small_text(th, dash(&trk.album), th.text)),
    ];
    let mut meta = col().w_full().gap(4.0).mt(12.0).mb(8.0);
    if detail_w(s) < 320.0 {
        // Narrow: one pair a line.
        for (l, v) in short {
            meta = meta.child(meta_pair(th, l, v));
        }
    } else {
        let mut it = short.into_iter();
        while let Some((l1, v1)) = it.next() {
            let mut r = row().w_full().gap(10.0).child(meta_pair(th, l1, v1).grow(1.0).shrink().min_w(0.0).w_frac(0.5));
            if let Some((l2, v2)) = it.next() {
                r = r.child(meta_pair(th, l2, v2).grow(1.0).shrink().min_w(0.0).w_frac(0.5));
            }
            meta = meta.child(r);
        }
    }
    for (l, v) in long {
        meta = meta.child(meta_pair(th, l, v));
    }
    let mut path_row = row().w_full().gap(8.0).items_start().child(text(crate::fmt::short_path(&trk.path)).font(TextStyle::new(11.0, 400.0).mono()).color(th.muted).wrap_anywhere().help(trk.path.clone()).grow(1.0).shrink());
    if let Some(b) = crate::spectrum::track_button(s, th, "ib-spectrum".into(), id, trk.exists) {
        path_row = path_row.child(b);
    }
    p = p.child(meta).child(path_row);
    if !trk.exists {
        p = p.child(el().w_full().mt(10.0).px(12.0).py(10.0).radius(8.0).fill(th.danger_soft).child(text(t("sort.fileMissing")).font(theme::small()).color(th.danger).wrap()));
    }
    // Notes about the song (Notes tab), newest first; M or the button writes a new one.
    let notes = st.notes_for(id);
    let mut box_ = col().w_full().gap(6.0).mt(12.0).items_start();
    for (i, n) in notes.iter().take(3).enumerate() {
        let created = n["created"].as_i64().unwrap_or(0);
        box_ = box_.child(
            col()
                .key(format!("ib-note-{i}"))
                .w_full()
                .gap(2.0)
                .px(10.0)
                .py(8.0)
                .radius(8.0)
                .fill(th.panel2)
                .border(1.0, th.border_soft)
                .child(text(value_text(n.get("text"))).font(theme::small()).color(th.text).wrap())
                .child(text(format!("{} {}", crate::fmt::date(created / 1000), crate::fmt::time(created / 1000))).font(theme::small()).color(th.muted))
                .on_double_press(move |s: &mut State, tx: &mut Tx| crate::notes::note_dialog(s, tx, Some(id), "")),
        );
    }
    if notes.len() > 3 {
        box_ = box_.child(
            text(trn(notes.len() as i64 - 3, "common.moreInNotes", &[]))
                .key("ib-notes-more")
                .font(theme::small())
                .color(th.accent)
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut State| crate::app::navigate(s, ViewId::Notes)),
        );
    }
    let add = if notes.is_empty() { t("sort.noteAboutSong") } else { t("sort.addNote") };
    box_ = box_.child(ui::button_tx(th, "ib-note-add", add, Kind::Ghost, Size::Tiny, true, move |s, tx| crate::notes::note_dialog(s, tx, Some(id), "")).help("M"));
    p = p.child(box_);

    // Crates it is in.
    let crates: Vec<Id> = eff.crates_of(id).to_vec();
    let gained: HashSet<Id> = added_in_plan(&st.base, eff, id).into_iter().collect();
    p = p.child(ui::section_label(th, &trn(crates.len() as i64, "sort.currentlyInCrates", &[])));
    if crates.is_empty() {
        p = p.child(text(t("sort.noCrates")).font(theme::small()).color(th.muted));
    } else {
        let mut chips = row().w_full().flex_wrap().gap(6.0);
        for cid in crates.iter() {
            let new = gained.contains(cid);
            let c2 = cid.clone();
            chips = chips.child(
                row()
                    .key(format!("in-{}", id_key(cid)))
                    .gap(4.0)
                    .pl(10.0)
                    .pr(4.0)
                    .py(3.0)
                    .radius(999.0)
                    .items_center()
                    .fill(if new { th.ok_soft } else { th.panel2 })
                    .border(1.0, if new { th.ok } else { th.border })
                    .help(if new { t("sort.newlyAddedHint") } else { String::new() })
                    .child(text(eff.path_of(cid)).font(theme::small()).color(th.text))
                    .child(
                        el().w(18.0)
                            .h(18.0)
                            .radius(9.0)
                            .center()
                            .hover_fill(th.danger_soft)
                            .cursor(Cursor::Pointer)
                            .help(t("common.removeFromThisCrate"))
                            .on_press(move |s: &mut State| toggle_crate(s, c2.clone(), false))
                            .child(text("×").font(theme::body()).color(th.muted)),
                    ),
            );
        }
        p = p.child(chips);
    }

    // Pinned crates (⌥1–9).
    let pins = pinned(st);
    let have: HashSet<&Id> = crates.iter().collect();
    p = p.child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .mt(14.0)
            .mb(6.0)
            .child(text(t("sort.pinnedTitle").to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted))
            .child(if pins.len() < 9 {
                ui::button_tx(th, "ib-pin", t("common.pinButton"), Kind::Ghost, Size::Tiny, true, |s: &mut State, tx: &mut Tx| {
                    let ex: HashSet<Id> = s.store.as_ref().map(|st| pinned(st).into_iter().collect()).unwrap_or_default();
                    open_pick(s, tx, t("sort.pinCrate"), PickFor::AddPin, ex, true);
                })
            } else {
                el()
            }),
    );
    if pins.is_empty() {
        p = p.child(text(t("sort.pinHint")).font(theme::small()).color(th.muted).wrap());
    } else {
        let mut list = col().w_full().gap(4.0);
        for (i, pid) in pins.iter().enumerate() {
            let (a, b) = (pid.clone(), pins.clone());
            list = list.child(
                target(th, format!("pin-{i}"), format!("⌥{}", i + 1), eff.path_of(pid), None, have.contains(pid), false)
                    .on_press(move |s: &mut State| toggle_crate(s, a.clone(), false))
                    .child(
                        el().px(4.0)
                            .cursor(Cursor::Pointer)
                            .help(t("sort.unpin"))
                            .on_press(move |s: &mut State| {
                                let mut keep = b.clone();
                                keep.remove(i);
                                set_pinned(s, keep);
                            })
                            .child(text("×").font(theme::small()).color(th.muted)),
                    ),
            );
        }
        p = p.child(list);
    }

    // Suggestions (⌥⇧1–9).
    p = p.child(ui::section_label(th, &t("sort.suggestionsTitle")));
    if c.suggestions.is_empty() {
        p = p.child(text(t("sort.noSuggestions")).font(theme::small()).color(th.muted));
    } else {
        let mut list = col().w_full().gap(4.0);
        for (i, sg) in c.suggestions.iter().enumerate() {
            let a = sg.id.clone();
            let mut tg = target(th, format!("sg-{i}"), format!("⌥⇧{}", i + 1), eff.path_of(&sg.id), Some(sg.reasons.join(&t("sep.dot"))), false, true).on_press(move |s: &mut State| toggle_crate(s, a.clone(), true));
            if !pins.contains(&sg.id) && pins.len() < 9 {
                let (b, mut all) = (sg.id.clone(), pins.clone());
                all.push(b);
                tg = tg.child(el().px(4.0).cursor(Cursor::Pointer).help(t("sort.pin")).on_press(move |s: &mut State| set_pinned(s, all.clone())).child(text("📌").font(theme::small())));
            }
            list = list.child(tg);
        }
        p = p.child(list);
    }
    p = p.child(ui::section_label(th, &t("sort.addAnotherCrate"))).child(picker::view(s, th, PICKER));

    // Options.
    let mut opts = col().w_full().gap(8.0).mt(14.0).child(check(th, "ib-auto", s.inbox.auto_advance, t("sort.autoAdvance"), |s| {
        s.inbox.auto_advance = !s.inbox.auto_advance;
        s.prefs.set("inbox.autoAdvance", json!(s.inbox.auto_advance));
    }));
    if matches!(s.inbox.source, Source::Crate(_)) {
        opts = opts.child(check(th, "ib-moveout", move_out_on(s), t("common.leaveSource"), |s| {
            if from_unsorted(s) {
                s.inbox.move_out_inbox = !s.inbox.move_out_inbox;
                s.prefs.set("inbox.moveOutInbox", json!(s.inbox.move_out_inbox));
            } else {
                s.inbox.move_out = !s.inbox.move_out;
                s.prefs.set("inbox.moveOut", json!(s.inbox.move_out));
            }
        }));
    }
    opts = opts.child(text(t("sort.rejectKeys")).font(theme::small()).color(th.muted).help(format!("{}\n\n{}", t("sort.rejectHint"), t("sort.removeKeepHint"))));
    p.child(opts)
}

pub fn view(s: &State, th: &Theme) -> El {
    if s.store.is_none() {
        return el();
    }
    let c = derived(s);
    row()
        .key("view-inbox")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_stretch()
        .child(list_panel(s, th, &c))
        .child(el().w(1.0).h_full().fill(th.border_soft))
        .child(detail_panel(s, th, &c).w(detail_w(s)).h_full())
}

/// The Sort view's poll: builds the crate profiles its suggestions need.
pub fn poll(s: &mut State) -> bool {
    match &mut s.store {
        Some(st) if st.profiles_now().is_none() => {
            st.profiles();
            true
        }
        _ => false,
    }
}
