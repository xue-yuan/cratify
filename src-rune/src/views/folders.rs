//! Folders (folders.js): which folders on disk are sorted into crates and which still need work.
//! Screening: mark files reject (X) or keep (V) while listening; files Serato does not use can go to
//! the Trash (with a restore), songs in Serato are staged in the plan instead.

use crate::app::{State, ViewId};
use crate::i18n::{group, t, tr, trn};
use crate::import::{self, ImportFile};
use crate::model::analysis::{effective_path, is_classified};
use crate::model::folder_report::{BAR, Counts, FileEntry, Report, STATUSES, Status, file_matches};
use crate::model::{base_name, dir_of};
use crate::modal::{self, Modal};
use crate::player::{self, Item};
use crate::prefs::Prefs;
use crate::store::Store;
use crate::theme::{self, Theme};
use crate::ui::{self, Keys, Kind, Size};
use rune::{Align, Color, Cursor, El, GrowthSpec, Key, KeyEvent, PointerPress, PopupItem, PopupMenu, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};

pub struct Folders {
    pub selected: Option<String>,
    pub expanded: HashSet<String>,
    pub hide_done: bool,
    pub todo_first: bool,
    pub status: Option<Status>,
    pub low_only: bool,
    pub suspect_only: bool,
    pub include_sub: bool,
    pub filter: TextEdit,
    pub selected_file: Option<String>,
    /// Arrow keys move in the file list (true) or the folder tree.
    pub focus_files: bool,
    cache: RefCell<(u64, Vec<usize>)>,
}

impl Folders {
    pub fn load(p: &Prefs) -> Folders {
        Folders {
            selected: p.get_str("folders.selected").map(str::to_string),
            expanded: p.get("folders.expanded").and_then(Value::as_array).map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect()).unwrap_or_default(),
            hide_done: p.get_bool("folders.hideDone").unwrap_or(false),
            todo_first: p.get_str("folders.sort") == Some("todo"),
            status: None,
            low_only: false,
            suspect_only: false,
            include_sub: p.get_bool("folders.includeSub").unwrap_or(true),
            filter: TextEdit::default(),
            selected_file: None,
            focus_files: false,
            cache: RefCell::new((0, Vec::new())),
        }
    }
}

fn report(s: &State) -> Option<&Report> {
    s.report.as_ref().map(|(_, r)| r)
}

fn status_color(th: &Theme, st: Status) -> Color {
    match st {
        Status::Classified => th.st_classified,
        Status::Unsorted => th.st_unsorted,
        Status::NotImported => th.st_not_imported,
        Status::Copy => th.st_copy,
        Status::Rejected => th.st_rejected,
        Status::Missing => th.st_missing,
    }
}

fn is_open(s: &State, r: &Report, node: usize) -> bool {
    let key = &r.nodes[node].key;
    s.folders.expanded.contains(key) || (s.folders.expanded.is_empty() && r.roots.contains(&node))
}

/// The folder the details show: the remembered one, else the first top folder.
fn selected_node(s: &State, r: &Report) -> Option<usize> {
    s.folders.selected.as_ref().and_then(|k| r.by_key.get(k).copied()).or_else(|| r.roots.first().copied())
}

fn visible_rows(s: &State, r: &Report) -> Vec<usize> {
    let keep = selected_node(s, r).map(|n| r.nodes[n].key.clone());
    let mut out = Vec::new();
    fn walk(s: &State, r: &Report, n: usize, keep: Option<&str>, out: &mut Vec<usize>) {
        out.push(n);
        if is_open(s, r, n) {
            for c in r.folder_children(n, s.folders.todo_first, s.folders.hide_done, keep) {
                walk(s, r, c, keep, out);
            }
        }
    }
    for &root in &r.roots {
        walk(s, r, root, keep.as_deref(), &mut out);
    }
    out
}

fn rank(st: Status) -> u8 {
    match st {
        Status::Unsorted => 0,
        Status::NotImported => 1,
        Status::Missing => 2,
        Status::Copy => 3,
        Status::Rejected => 4,
        Status::Classified => 5,
    }
}

/// The files the list shows: work still to do first, the tree's order within a status.
fn file_items(s: &State) -> std::cell::Ref<'_, (u64, Vec<usize>)> {
    let f = &s.folders;
    if let (Some(r), Some(st), Some((stamp, _))) = (report(s), &s.store, &s.report)
        && let Some(node) = selected_node(s, r)
    {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (stamp, node, f.status, f.low_only, f.suspect_only, f.include_sub, &f.filter.text).hash(&mut h);
        let key = h.finish();
        if f.cache.borrow().0 != key {
            let q = f.filter.text.trim();
            let mut files: Vec<usize> = r
                .folder_files(node, f.include_sub)
                .into_iter()
                .filter(|&i| {
                    let x = &r.files[i];
                    let qual = x.quality.as_ref();
                    f.status.is_none_or(|s| x.status == s)
                        && (!f.low_only || qual.is_some_and(|q| q.low || q.unreadable))
                        && (!f.suspect_only || qual.is_some_and(|q| q.suspect.is_some()))
                        && file_matches(x, x.asset_id.and_then(|a| st.base.tracks.get(&a)), q)
                })
                .collect();
            let order: std::collections::HashMap<usize, usize> = files.iter().enumerate().map(|(i, f)| (*f, i)).collect();
            files.sort_by_key(|i| (rank(r.files[*i].status), order[i]));
            *f.cache.borrow_mut() = (key, files);
        }
    }
    f.cache.borrow()
}

fn stem(name: &str) -> &str {
    name.rfind('.').map_or(name, |i| &name[..i])
}

fn playable(st: &Store, f: &FileEntry) -> Option<Item> {
    if f.status == Status::Missing {
        return None;
    }
    match f.asset_id.and_then(|a| st.base.tracks.get(&a)) {
        Some(t) => Some(Item::track(t)),
        None => Some(Item::file(&f.path, stem(&f.name), &t("common.fileNotInSerato"))),
    }
}

fn is_playing(s: &State, item: &Item) -> bool {
    s.player.is_current(&item.key) && s.player.engine.playing()
}

fn file_by_path<'a>(r: &'a Report, path: &str) -> Option<&'a FileEntry> {
    r.files.iter().find(|f| f.path == path)
}

// ---------- actions ----------

fn save_expanded(s: &mut State) {
    let list: Vec<Value> = s.folders.expanded.iter().map(|k| json!(k)).collect();
    s.prefs.set("folders.expanded", Value::Array(list));
}

fn toggle(s: &mut State, key: &str) {
    // The first toggle makes the default (top folders open) explicit.
    if s.folders.expanded.is_empty()
        && let Some(r) = report(s)
    {
        let roots: Vec<String> = r.roots.iter().map(|&n| r.nodes[n].key.clone()).collect();
        s.folders.expanded.extend(roots);
    }
    if !s.folders.expanded.remove(key) {
        s.folders.expanded.insert(key.to_string());
    }
    save_expanded(s);
}

fn select(s: &mut State, key: String, tx: Option<&mut Tx>) {
    if s.folders.selected.as_deref() == Some(key.as_str()) {
        return;
    }
    s.prefs.set_str("folders.selected", &key);
    if let Some(tx) = tx
        && let Some(n) = report(s).and_then(|r| r.by_key.get(&key))
    {
        tx.scroll_into_view(format!("fr-{n}"));
    }
    let f = &mut s.folders;
    f.selected = Some(key);
    f.status = None;
    f.low_only = false;
    f.suspect_only = false;
    f.selected_file = None;
}

fn select_file(s: &mut State, path: String, tx: Option<&mut Tx>) {
    if let Some(tx) = tx
        && let Some(i) = report(s).and_then(|r| r.files.iter().position(|f| f.path == path))
    {
        tx.scroll_into_view(format!("ff-{i}"));
    }
    s.folders.selected_file = Some(path);
    s.folders.focus_files = true;
}

fn play_file(s: &mut State, path: &str, at: Option<f64>, toggle: bool) {
    let Some(item) = s.store.as_ref().zip(report(s)).and_then(|(st, r)| file_by_path(r, path).and_then(|f| playable(st, f))) else { return };
    if toggle && s.player.is_current(&item.key) {
        player::toggle(s);
    } else {
        player::play(s, item, at);
    }
}

/// After marking a file: moves to the next one (and keeps playing if the marked one was playing).
fn advance_from(s: &mut State, path: &str, next: Option<String>, was_playing: bool) {
    let items = file_items(s).1.clone();
    let Some(r) = report(s) else { return };
    let paths: Vec<String> = items.iter().map(|&i| r.files[i].path.clone()).collect();
    let target = next.filter(|n| paths.contains(n)).or_else(|| {
        let i = paths.iter().position(|p| p == path).map_or(0, |i| i + 1);
        paths.get(i.min(paths.len().saturating_sub(1))).cloned()
    });
    let Some(target) = target else { return };
    select_file(s, target.clone(), None);
    if was_playing {
        play_file(s, &target, None, false);
    }
}

fn next_path(s: &State, path: &str) -> Option<String> {
    let items = file_items(s);
    let r = report(s)?;
    let i = items.1.iter().position(|&i| r.files[i].path == path)?;
    items.1.get(i + 1).map(|&i| r.files[i].path.clone())
}

fn mark_reject(s: &mut State, path: &str) {
    let Some(r) = report(s) else { return };
    let Some(f) = file_by_path(r, path) else { return };
    let (status, via_plan, asset, fpath) = (f.status, f.via_plan, f.asset_id, f.path.clone());
    let next = next_path(s, path);
    let was_playing = s.store.as_ref().and_then(|st| playable(st, f)).is_some_and(|i| is_playing(s, &i));
    let Some(st) = &mut s.store else { return };
    if via_plan {
        // A merged duplicate stays merged (only its file is kept); a plain reject is undone.
        let a = asset.unwrap_or(-1);
        let merged = !st.find_ops(|op| op["type"] == "removeTrack" && op["deleteFile"] == true && op["asset"].as_i64() == Some(a) && !op["group"].is_null()).is_empty();
        if merged {
            st.keep_file_of(a);
        } else {
            st.revert_ops(|op| op["type"] == "removeTrack" && op["deleteFile"] == true && op["asset"].as_i64() == Some(a));
        }
        return;
    }
    if status == Status::Rejected {
        st.set_screen_mark(&[fpath], None);
        return;
    }
    if status == Status::Missing {
        st.toast(t("folders.fileMissingHint"));
        return;
    }
    match asset {
        // In Serato: removed there and the file trashed when the plan is applied.
        Some(a) => {
            let label = st.track_label(a);
            st.commit(json!({ "key": "common.rejectTrack", "params": { "track": label } }), vec![Store::op_reject(a)], true);
        }
        None => st.set_screen_mark(&[fpath], Some("reject")),
    }
    advance_from(s, path, next, was_playing);
}

fn mark_keep(s: &mut State, path: &str) {
    let Some(r) = report(s) else { return };
    let Some(f) = file_by_path(r, path) else { return };
    let (status, kept, asset, in_serato) = (f.status, f.kept, f.asset_id, f.in_serato.clone());
    let next = next_path(s, path);
    let was_playing = s.store.as_ref().and_then(|st| playable(st, f)).is_some_and(|i| is_playing(s, &i));
    let Some(st) = &mut s.store else { return };
    if asset.is_some() || status == Status::Missing {
        st.toast(t("folders.inSeratoHint"));
        return;
    }
    if kept {
        st.set_screen_mark(&[path.to_string()], None);
        return;
    }
    st.set_screen_mark(&[path.to_string()], Some("keep"));
    if let Some(twin) = in_serato.and_then(|v| v.first().copied()).and_then(|id| st.base.tracks.get(&id)) {
        let dir = crate::fmt::short_path(dir_of(effective_path(&st.eff, twin)));
        st.toast_danger(tr("folders.duplicateWarning", &[("dir", &dir)]));
    }
    advance_from(s, path, next, was_playing);
}

fn sort_here(s: &mut State, path: String) {
    crate::views::inbox::set_source(s, crate::model::sort_sources::Source::Folder(path), None);
    crate::app::navigate(s, ViewId::Inbox);
}

fn import_files(s: &mut State, tx: &mut Tx, paths: Vec<String>, folder: Option<String>) {
    let Some(r) = report(s) else { return };
    let files = paths.iter().filter_map(|p| file_by_path(r, p)).map(|f| ImportFile { path: f.path.clone(), in_serato: f.in_serato.is_some() }).collect();
    import::open(s, tx, files, folder);
}

/// Importable files of a folder (and its subfolders when `deep`), split into to-add and planned.
fn importable(s: &State, r: &Report, node: usize, deep: bool) -> (Vec<String>, Vec<String>) {
    let Some(st) = &s.store else { return (Vec::new(), Vec::new()) };
    let mut idx = Vec::new();
    fn all(r: &Report, n: usize, out: &mut Vec<usize>) {
        out.extend(&r.nodes[n].files);
        for &c in &r.nodes[n].children {
            all(r, c, out);
        }
    }
    if deep { all(r, node, &mut idx) } else { idx.extend(&r.nodes[node].files) }
    let files: Vec<&FileEntry> = idx.iter().map(|&i| &r.files[i]).filter(|f| f.status == Status::NotImported).collect();
    let (planned, todo): (Vec<&&FileEntry>, Vec<&&FileEntry>) = files.iter().partition(|f| st.planned(&f.path).is_some());
    (todo.iter().map(|f| f.path.clone()).collect(), planned.iter().map(|f| f.path.clone()).collect())
}

// ---------- trash ----------

pub struct TrashDialog {
    pub files: Vec<(String, f64)>,
}

fn open_trash(s: &mut State) {
    let Some(r) = report(s) else { return };
    let files: Vec<(String, f64)> = r.files.iter().filter(|f| f.status == Status::Rejected && !f.via_plan).map(|f| (f.path.clone(), f.size)).collect();
    if !files.is_empty() {
        s.modal = Some(Modal::Trash(TrashDialog { files }));
    }
}

pub fn trash_view(th: &Theme, d: &TrashDialog) -> El {
    let bytes: f64 = d.files.iter().map(|f| f.1).sum();
    let mut list = col().w_full().max_h(320.0).scroll(ScrollSpec { stick_bottom: false }).gap(2.0).padding(8.0).radius(8.0).fill(th.panel2).border(1.0, th.border);
    let mut last_dir = "";
    for (p, size) in &d.files {
        let dir = dir_of(p);
        if dir != last_dir {
            let n = d.files.iter().filter(|f| dir_of(&f.0) == dir).count();
            list = list.child(row().mt(4.0).child(text(crate::fmt::short_path(dir)).font(theme::strong()).color(th.text)).child(text(format!(" {}", trn(n as i64, "folders.files", &[]))).font(theme::small()).color(th.muted)));
            last_dir = dir;
        }
        list = list.child(row().pl(12.0).help(p.clone()).child(text(base_name(p).to_string()).font(theme::small()).color(th.text).truncate().shrink()).child(text(format!(" {}", crate::fmt::size(*size))).font(theme::small()).color(th.muted)));
    }
    let n = d.files.len() as i64;
    modal::frame(
        th,
        &trn(n, "folders.trashConfirm", &[]),
        true,
        vec![text(tr("folders.trashExplanation", &[("size", &crate::fmt::size(bytes))])).font(theme::body()).color(th.muted).wrap(), list],
        vec![
            ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close),
            ui::button(th, "trash-ok", trn(n, "folders.trashButton", &[]), Kind::Danger, Size::Normal, true, |s: &mut State| {
                let Some(Modal::Trash(d)) = s.modal.take() else { return };
                if let Some(st) = &mut s.store {
                    st.toast(t("folders.trashing"));
                    st.trash_files(d.files.into_iter().map(|f| f.0).collect());
                }
            }),
        ],
    )
}

// ---------- menus ----------

fn folder_menu(s: &mut State, node_key: String, at: PointerPress, tx: &mut Tx) {
    s.folders.focus_files = false;
    select(s, node_key.clone(), None);
    let Some(r) = report(s) else { return };
    let Some(&n) = r.by_key.get(&node_key) else { return };
    let node = &r.nodes[n];
    let (path, ghost, kids) = (node.path.clone(), node.ghost, !node.children.is_empty());
    let open = is_open(s, r, n);
    let (todo, planned) = if ghost { (Vec::new(), Vec::new()) } else { importable(s, r, n, true) };
    let mut menu = PopupMenu::new().item(PopupItem::new("sort", t("folders.goSort")));
    if kids {
        menu = menu.item(PopupItem::new("fold", if open { t("common.collapse") } else { t("common.expand") }));
    }
    if !todo.is_empty() {
        menu = menu.item(PopupItem::new("import", trn(todo.len() as i64, "folders.importNewMenu", &[])));
    }
    if !planned.is_empty() {
        menu = menu.item(PopupItem::new("unimport", trn(planned.len() as i64, "folders.cancelPlannedImport", &[])));
    }
    if !ghost {
        menu = menu.separator().item(PopupItem::new("finder", t("common.showInFinder")));
    }
    let folder = base_name(&path).to_string();
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("sort") => sort_here(s, path.clone()),
        Some("fold") => toggle(s, &node_key),
        Some("import") => import_files(s, tx, todo.clone(), Some(folder.clone())),
        Some("unimport") => import::dont_add(s, &planned),
        Some("finder") => crate::app::reveal(&path),
        _ => {}
    });
}

fn file_menu(s: &mut State, path: String, at: PointerPress, tx: &mut Tx) {
    select_file(s, path.clone(), None);
    let (Some(r), Some(st)) = (report(s), &s.store) else { return };
    let Some(f) = file_by_path(r, &path) else { return };
    let item = playable(st, f);
    let can_keep = f.asset_id.is_none() && f.status != Status::Missing;
    let planned = st.planned(&f.path).is_some();
    let (status, kept) = (f.status, f.kept);
    let mut menu = PopupMenu::new();
    if let Some(i) = &item {
        menu = menu.item(PopupItem::new("play", if is_playing(s, i) { t("common.pause") } else { t("common.play") }).keys("space")).item(PopupItem::new("start", t("common.playFromStart")).keys("q")).separator();
    }
    if status != Status::Missing {
        menu = menu.item(PopupItem::new("reject", if status == Status::Rejected { t("folders.undoReject") } else { t("common.reject") }).keys("x").destructive(status != Status::Rejected));
    }
    if can_keep {
        menu = menu.item(PopupItem::new("keep", if kept { t("folders.undoKeep") } else { t("common.keep") }).keys("v"));
    }
    menu = menu.separator();
    if status == Status::NotImported {
        menu = menu.item(if planned { PopupItem::new("unimport", t("folders.cancelImport")) } else { PopupItem::new("import", t("common.addToSeratoMenu")) });
    }
    menu = menu.item(PopupItem::new("note", crate::notes::menu_label(s, f.asset_id.filter(|a| st.base.tracks.contains_key(a)), &path)));
    if status != Status::Missing {
        menu = menu.item(PopupItem::new("finder", t("common.showInFinder")));
        if crate::spectrum::available(s) {
            menu = menu.item(PopupItem::new("spectrum", t("common.spectrum")));
        }
    }
    let folder = base_name(dir_of(&path)).to_string();
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("play") => play_file(s, &path, None, true),
        Some("start") => play_file(s, &path, Some(0.0), false),
        Some("reject") => mark_reject(s, &path),
        Some("keep") => mark_keep(s, &path),
        Some("import") => import_files(s, tx, vec![path.clone()], Some(folder.clone())),
        Some("unimport") => import::dont_add(s, std::slice::from_ref(&path)),
        Some("finder") => crate::app::reveal(&path),
        Some("note") => {
            let asset = report(s).and_then(|r| file_by_path(r, &path)).and_then(|f| f.asset_id).filter(|a| s.store.as_ref().is_some_and(|st| st.base.tracks.contains_key(a)));
            crate::notes::note_dialog(s, tx, asset, &path);
        }
        Some("spectrum") => {
            let (Some(r), Some(st)) = (report(s), &s.store) else { return };
            let Some(f) = file_by_path(r, &path) else { return };
            let track = f.asset_id.and_then(|a| st.base.tracks.get(&a));
            let title = track.map_or_else(|| stem(&f.name).to_string(), |t| st.track_label(t.id));
            let q = f.quality.clone().unwrap_or_else(|| st.quality_of(Some(&f.path), track));
            crate::spectrum::open(s, path.clone(), title, q);
        }
        _ => {}
    });
}

fn sort_menu(s: &mut State, tx: &mut Tx) {
    let cur = if s.folders.todo_first { "todo" } else { "name" };
    let menu = PopupMenu::picker([("name".to_string(), t("folders.byName")), ("todo".to_string(), t("folders.mostRemainingFirst"))], cur);
    tx.popup_menu(menu, "fo-sort", |s: &mut State, picked: Option<&str>, _tx: &mut Tx| {
        if let Some(v) = picked {
            s.folders.todo_first = v == "todo";
            s.prefs.set_str("folders.sort", v);
        }
    });
}

// ---------- keys ----------

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.mods.cmd || e.mods.ctrl || e.mods.alt {
        return false;
    }
    let Some(r) = report(s) else { return false };
    let items = file_items(s).1.clone();
    if s.folders.focus_files && !items.is_empty() {
        let paths: Vec<String> = items.iter().map(|&i| r.files[i].path.clone()).collect();
        let cur = s.folders.selected_file.clone().filter(|p| paths.contains(p));
        let idx = cur.as_ref().and_then(|p| paths.iter().position(|x| x == p));
        let mv = |s: &mut State, d: i64, tx: &mut Tx| {
            let i = idx.map_or(0, |i| (i as i64 + d).clamp(0, paths.len() as i64 - 1) as usize);
            let was = cur.as_ref().is_some_and(|c| s.store.as_ref().zip(report(s)).and_then(|(st, r)| file_by_path(r, c).and_then(|f| playable(st, f))).is_some_and(|it| is_playing(s, &it)));
            select_file(s, paths[i].clone(), Some(tx));
            if was {
                play_file(s, &paths[i], None, false);
            }
        };
        let k = match &e.key {
            Key::Text(k) => k.to_lowercase(),
            _ => String::new(),
        };
        match (&e.key, k.as_str()) {
            (Key::Down, _) | (_, "j") => {
                mv(s, 1, tx);
                return true;
            }
            (Key::Up, _) | (_, "k") => {
                mv(s, -1, tx);
                return true;
            }
            (Key::Escape, _) => {
                s.folders.focus_files = false;
                return true;
            }
            _ => {}
        }
        if let Some(c) = cur {
            match (&e.key, k.as_str()) {
                (_, " ") => play_file(s, &c, None, true),
                (Key::Enter, _) => play_file(s, &c, None, false),
                (_, "q") => play_file(s, &c, Some(0.0), false),
                (_, "w") => play_file(s, &c, Some(0.25), false),
                (_, "e") => play_file(s, &c, Some(0.5), false),
                (_, "r") => play_file(s, &c, Some(0.75), false),
                (Key::Delete | Key::Backspace, _) | (_, "x") => mark_reject(s, &c),
                (_, "v") => mark_keep(s, &c),
                _ => return false,
            }
            return true;
        }
    }
    let rows = visible_rows(s, r);
    let sel = selected_node(s, r);
    let i = sel.and_then(|n| rows.iter().position(|x| *x == n));
    match e.key {
        Key::Down | Key::Up => {
            let d: i64 = if matches!(e.key, Key::Down) { 1 } else { -1 };
            let j = i.map_or(0, |i| (i as i64 + d).clamp(0, rows.len() as i64 - 1) as usize);
            if let Some(&n) = rows.get(j) {
                let key = r.nodes[n].key.clone();
                select(s, key, Some(tx));
            }
            true
        }
        Key::Right => {
            if let Some(n) = sel
                && !r.nodes[n].children.is_empty()
                && !is_open(s, r, n)
            {
                let key = r.nodes[n].key.clone();
                toggle(s, &key);
            }
            true
        }
        Key::Left => {
            if let Some(n) = sel {
                if is_open(s, r, n) && !r.nodes[n].children.is_empty() {
                    let key = r.nodes[n].key.clone();
                    toggle(s, &key);
                } else if let Some(p) = r.nodes[n].parent {
                    let key = r.nodes[p].key.clone();
                    select(s, key, Some(tx));
                }
            }
            true
        }
        _ => false,
    }
}

/// The Folders view's poll: a link from the Overview opens a folder (optionally its low-quality or
/// suspect files only).
pub fn poll(s: &mut State) -> bool {
    let Some(link) = s.prefs.get("folders.link").filter(|v| !v.is_null()).cloned() else { return false };
    s.prefs.set("folders.link", Value::Null);
    if let Some(key) = link["key"].as_str() {
        let mut k = key.to_string();
        while let Some(i) = k.rfind('/') {
            k.truncate(i);
            s.folders.expanded.insert(k.clone());
        }
        save_expanded(s);
        select(s, key.to_string(), None);
    }
    s.folders.low_only = link["lowOnly"] == true;
    s.folders.suspect_only = link["suspectOnly"] == true;
    true
}

// ---------- view ----------

fn stacked_bar(th: &Theme, c: &Counts, h: f32) -> El {
    let n: i64 = BAR.iter().map(|k| c.get(*k)).sum();
    let mut bar = row().w_full().h(h).radius(h / 2.0).clip_rounded(h / 2.0).fill(th.panel2).gap(1.0);
    if n > 0 {
        for k in BAR {
            let v = c.get(k);
            if v > 0 {
                bar = bar.child(el().h_full().min_w(2.0).grow(v as f32).fill(status_color(th, k)).help(format!("{} {v}", k.label())));
            }
        }
    }
    bar
}

fn small(th: &Theme, s: String) -> El {
    text(s).font(theme::small()).color(th.text).wrap()
}

fn info(th: &Theme, tip: String) -> El {
    text(" ⓘ").font(theme::small()).color(th.muted).help(tip)
}

fn tag(bg: Color, fg: Color, s: String) -> El {
    el().px(6.0).h(17.0).radius(4.0).center().fill(bg).child(text(s).font(TextStyle::new(11.0, 500.0)).color(fg))
}

/// The toolbar: the music folders' file count and scan time, the folder and unsorted-crate settings
/// and Rescan.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let r = report(s);
    let scan = st.folder_scan.as_ref();
    let mut summary = Vec::new();
    if let Some(r) = r {
        summary.push(trn(r.sum.files, "folders.fileCount", &[("roots", &r.roots.iter().map(|&n| r.nodes[n].name.clone()).collect::<Vec<_>>().join(&t("sep.comma")))]));
    }
    if let Some(sc) = scan {
        let at = sc["scannedAt"].as_f64().unwrap_or(0.0) as i64;
        summary.push(tr("folders.scannedAt", &[("time", &crate::fmt::time(at)), ("s", &sc["seconds"].as_f64().map_or("–".to_string(), |x| format!("{x}")))]));
    }
    let summary = summary.join(" · ");
    let loading = st.folders_loading;
    let mut leading = Vec::new();
    if !summary.is_empty() {
        leading.push(text(summary.clone()).font(theme::small()).color(th.muted).truncate().shrink().min_w(0.0).help(summary));
    }
    let n_roots = scan.and_then(|sc| sc["roots"].as_array()).map_or(0, Vec::len);
    let n_unsorted = crate::unsorted::unsorted_roots(st).len();
    let trailing = vec![
        ui::button(th, "fo-folders", tr("folders.musicFoldersButton", &[("n", &n_roots)]), Kind::Normal, Size::Small, true, crate::settings::edit_music_folders).help(t("folders.musicFoldersTitle")),
        ui::button(th, "fo-unsorted", tr("folders.unsortedButton", &[("n", &n_unsorted)]), Kind::Normal, Size::Small, true, crate::unsorted::open).help(t("folders.unsortedButtonTitle")),
        ui::button(th, "fo-rescan", if loading { t("common.scanning") } else { t("folders.rescan") }, Kind::Normal, Size::Small, !loading, |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.load_folders(true);
            }
        }),
    ];
    crate::shell::toolbar(s, th, leading, trailing)
}

/// Files marked reject, ready for the Trash (and the last ones trashed, to put back): a line across
/// the top of the view, only while there are some.
fn trash_banner(s: &State, th: &Theme, r: Option<&Report>) -> Option<El> {
    let st = s.store.as_ref()?;
    let r = r?;
    let trashable: Vec<&FileEntry> = r.files.iter().filter(|f| f.status == Status::Rejected && !f.via_plan).collect();
    let via_plan = st.eff.rejected_tracks.len();
    if trashable.is_empty() && via_plan == 0 && st.last_trashed.is_empty() {
        return None;
    }
    let bytes: f64 = trashable.iter().map(|f| f.size).sum();
    let mut bar = row()
        .key("fo-trash-bar")
        .w_full()
        .gap(10.0)
        .px(16.0)
        .py(8.0)
        .items_center()
        .fill(if trashable.is_empty() { th.panel2 } else { th.danger_soft })
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft);
    if !trashable.is_empty() {
        bar = bar
            .child(text(trn(trashable.len() as i64, "folders.rejectedPending", &[("size", &crate::fmt::size(bytes))])).font(theme::small()).color(th.text).truncate().shrink())
            .child(ui::button(th, "fo-trash", t("common.reviewTrash"), Kind::Danger, Size::Small, true, open_trash));
    }
    if via_plan > 0 {
        bar = bar.child(text(trn(via_plan as i64, "folders.rejectedInSerato", &[])).font(theme::small()).color(th.muted).truncate().shrink().help(t("folders.rejectedInSeratoHint")));
    }
    bar = bar.child(el().grow(1.0));
    if !st.last_trashed.is_empty() {
        let paths = st.last_trashed.clone();
        bar = bar.child(ui::button(th, "fo-untrash", trn(paths.len() as i64, "folders.restoreTrashed", &[]), Kind::Ghost, Size::Small, true, move |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.restore_files(paths.clone());
            }
        }));
    }
    Some(bar)
}

/// What is going on with the scan, under the folder tree: formats being read, transcodes being
/// checked, Serato songs outside the folders.
fn tree_footer(s: &State, th: &Theme, r: Option<&Report>) -> Option<El> {
    let st = s.store.as_ref()?;
    let mut lines: Vec<El> = Vec::new();
    let m = &st.media;
    if let Some(a) = m.audio_progress.as_ref() {
        if a.running {
            lines.push(text(tr("folders.readingFileFormats", &[("done", &group(a.done)), ("total", &group(a.total))])).font(theme::small()).color(th.muted).wrap());
        } else if let Some(e) = &a.error {
            lines.push(text(tr("folders.readFormatsFailed", &[("error", e)])).font(theme::small()).color(th.muted).wrap());
        }
    }
    if let Some(sp) = m.spectrum_progress.as_ref().filter(|p| p.running) {
        lines.push(text(tr("common.checkingForTranscodes", &[("done", &group(sp.done)), ("total", &group(sp.total))])).font(theme::small()).color(th.muted).wrap());
    }
    if let Some(r) = r {
        if r.outside_count > 0 {
            lines.push(text(trn(r.outside_count, "folders.outsideCount", &[])).font(theme::small()).color(th.muted).wrap().help(t("folders.outsideHint")));
        }
        if r.outside_missing > 0 {
            lines.push(text(trn(r.outside_missing, "folders.outsideMissing", &[])).font(theme::small()).color(th.muted).wrap());
        }
    }
    (!lines.is_empty()).then(|| col().key("fo-tree-foot").w_full().gap(4.0).px(14.0).py(10.0).border_sides([1.0, 0.0, 0.0, 0.0], th.border_soft).children(lines))
}

/// One thing to do about the folder, in a row of them that wraps: a coloured mark, what it is (an
/// ⓘ for the details) and its button. Shrinks with its text cut short rather than run past the row.
fn act(th: &Theme, key: &'static str, tone: Color, body: El, button: Option<El>) -> El {
    let mut r = row()
        .key(key)
        .gap(8.0)
        .pl(10.0)
        .pr(if button.is_some() { 4.0 } else { 10.0 })
        .h(34.0)
        .radius(8.0)
        .items_center()
        .min_w(0.0)
        .shrink()
        .fill(theme::mix_srgb(th.panel, tone, 0.08))
        .border(1.0, tone.alpha(0.2))
        .child(el().size(8.0, 8.0).radius(2.0).fill(tone))
        .child(body.shrink().min_w(0.0));
    if let Some(b) = button {
        r = r.child(b);
    }
    r
}

fn tree_row(s: &State, th: &Theme, r: &Report, n: usize, selected: Option<usize>) -> El {
    let node = &r.nodes[n];
    let kids = !node.children.is_empty();
    let open = kids && is_open(s, r, n);
    let c = &node.total;
    let (k1, k2, k3, k4) = (node.key.clone(), node.key.clone(), node.key.clone(), node.key.clone());
    let mut count = row().w(64.0).gap(4.0).justify_end().items_center();
    if c.missing > 0 {
        count = count.child(tag(th.danger_soft, th.danger, format!("✕{}", c.missing)).help(trn(c.missing, "folders.missingCount", &[])));
    }
    if node.todo > 0 {
        count = count.child(text(group(node.todo)).font(theme::nums(TextStyle::new(12.0, 600.0))).color(th.st_unsorted).help(tr("folders.folderCounts", &[("unsorted", &c.unsorted), ("notImported", &c.not_imported)])));
    } else if node.done {
        count = count.child(text("✓").font(TextStyle::new(12.0, 700.0)).color(th.st_classified).help(t("folders.finished")));
    }
    let name = text(node.name.clone()).font(theme::body()).color(if node.ghost { th.danger } else { th.text }).truncate().help(node.path.clone());
    row()
        .key(format!("fr-{n}"))
        .w_full()
        .h(30.0)
        .gap(8.0)
        .pl(4.0 + node.depth as f32 * 14.0)
        .pr(8.0)
        .radius(6.0)
        .items_center()
        .fill(if selected == Some(n) { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if selected == Some(n) { th.sel } else { th.hover })
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| {
            s.folders.focus_files = false;
            select(s, k1.clone(), None);
        })
        .on_double_press(move |s: &mut State| {
            if kids {
                toggle(s, &k2);
            }
        })
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| folder_menu(s, k3.clone(), at, tx))
        .child(
            el().w(18.0)
                .h_full()
                .center()
                .on_press(move |s: &mut State| {
                    if kids {
                        toggle(s, &k4);
                    }
                })
                .child(text(if !kids { "" } else if open { "▾" } else { "▸" }).font(TextStyle::new(10.0, 600.0)).color(th.muted)),
        )
        .child(name.grow(1.0).shrink().min_w(0.0))
        .child(el().w(if tree_w(s) < 280.0 { 44.0 } else { 84.0 }).child(stacked_bar(th, c, 6.0)))
        .child(count)
}

fn tree_panel(s: &State, th: &Theme, r: Option<&Report>) -> El {
    let st = s.store.as_ref().unwrap();
    let f = &s.folders;
    let sort_label = if f.todo_first { t("folders.mostRemainingFirst") } else { t("folders.byName") };
    let hide = f.hide_done;
    let toolbar = row()
        .w_full()
        .gap(8.0)
        .px(12.0)
        .pb(8.0)
        .items_center()
        .child(
            row()
                .key("fo-sort")
                .gap(6.0)
                .px(10.0)
                .h(28.0)
                .radius(6.0)
                .items_center()
                .fill(th.field)
                .border(1.0, th.border)
                .hover_fill(th.hover)
                .cursor(Cursor::Pointer)
                .on_press(sort_menu)
                .child(text(sort_label).font(theme::small()).color(th.text))
                .child(text("⌄").font(theme::small()).color(th.muted)),
        )
        .child(check(th, "fo-hide", hide, t("folders.hideFinished"), |s| {
            s.folders.hide_done = !s.folders.hide_done;
            s.prefs.set("folders.hideDone", json!(s.folders.hide_done));
        }));
    let mut tree = col().key("fo-tree").w_full().grow(1.0).min_h(0.0).px(6.0).pb(8.0).scroll(ScrollSpec { stick_bottom: false });
    match r {
        Some(r) => {
            let sel = selected_node(s, r);
            for n in visible_rows(s, r) {
                tree = tree.child(tree_row(s, th, r, n, sel));
            }
        }
        None => {
            let msg = if st.folders_loading { t("common.scanning") } else { st.folders_error.as_ref().map_or(String::new(), |e| tr("common.scanFailed", &[("error", e)])) };
            tree = tree.child(el().w_full().py(40.0).center().child(text(msg).font(theme::body()).color(th.muted)));
        }
    }
    let mut pane = col().key("fo-tree-panel").h_full().fill(th.panel).pt(10.0).child(toolbar).child(tree);
    if let Some(foot) = tree_footer(s, th, r) {
        pane = pane.child(foot);
    }
    pane
}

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

fn chip(th: &Theme, key: &'static str, swatch: Option<Color>, label: String, on: fn(&mut State)) -> El {
    let mut c = row().key(key).gap(4.0).pl(10.0).pr(4.0).py(3.0).radius(999.0).items_center().fill(th.panel2).border(1.0, th.border).cursor(Cursor::Pointer).on_press(on);
    if let Some(sw) = swatch {
        c = c.child(el().w(10.0).h(10.0).radius(3.0).fill(sw));
    }
    c.child(text(label).font(theme::small()).color(th.text)).child(el().w(18.0).h(18.0).center().child(text("×").font(theme::body()).color(th.muted)))
}

fn crates_cell(s: &State, th: &Theme, f: &FileEntry) -> El {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let muted = |x: String| text(x).font(theme::small()).color(th.muted).truncate();
    let Some(rules) = st.rules_now() else { return el() };
    match f.status {
        Status::NotImported => {
            let Some(ids) = &f.in_serato else { return muted("—".into()) };
            let twin = ids.first().and_then(|id| st.base.tracks.get(id));
            let ok = ids.iter().any(|id| is_classified(eff, rules, *id));
            let dir = twin.map_or(String::new(), |t| crate::fmt::short_path(dir_of(effective_path(eff, t))));
            let lines: Vec<String> = ids
                .iter()
                .map(|id| match st.base.tracks.get(id) {
                    Some(trk) => format!("{}\n   {}{}", st.track_label(*id), effective_path(eff, trk), if trk.exists { String::new() } else { format!(" ({})", t("common.missingFile")) }),
                    None => format!("#{id}"),
                })
                .collect();
            text(tr("folders.copyOf", &[("dir", &dir), ("status", &if ok { t("common.sorted") } else { t("common.unsorted") })]))
                .font(theme::small())
                .color(th.warn)
                .truncate()
                .help(format!("{}\n{}", t("folders.sameNameWarning"), lines.join("\n")))
        }
        Status::Rejected => muted(if f.via_plan { t("folders.rejectedViaPlan") } else { t("folders.rejectedPendingHint") }),
        Status::Copy => {
            let twins = f.twins.clone().unwrap_or_default();
            let twin = twins.first().and_then(|id| st.base.tracks.get(id));
            let p = twin.map_or(String::new(), |t| effective_path(eff, t).to_string());
            let ok = twins.iter().any(|id| is_classified(eff, rules, *id));
            muted(tr("folders.copyHint", &[("dir", &crate::fmt::short_path(dir_of(&p))), ("status", &if ok { t("common.sorted") } else { t("common.unsorted") })])).help(p)
        }
        _ => {
            let ids = f.asset_id.map_or(&[][..], |a| eff.crates_of(a));
            if ids.is_empty() {
                return muted(t("common.inNoCrate"));
            }
            let (counted, skipped): (Vec<_>, Vec<_>) = ids.iter().partition(|c| !rules.skip.contains(*c));
            let all: Vec<String> = counted.iter().chain(skipped.iter()).map(|c| eff.path_of(c)).collect();
            let first = match counted.first() {
                Some(c) => text(eff.path_of(c)).font(theme::small()).color(th.text).truncate().shrink(),
                None => muted(eff.path_of(skipped[0])).shrink(),
            };
            let mut r = row().min_w(0.0).child(first);
            if all.len() > 1 {
                r = r.child(text(format!("  +{}", all.len() - 1)).font(theme::small()).color(th.muted));
            }
            r.help(all.join("\n"))
        }
    }
}

/// The folder tree's width: narrower in a narrow window.
fn tree_w(s: &State) -> f32 {
    if crate::shell::content_w(s) < 1100.0 { 260.0 } else { 300.0 }
}

/// The file list is too narrow for a wide crate column.
fn narrow(s: &State) -> bool {
    crate::shell::content_w(s) - tree_w(s) < 760.0
}

fn file_row(s: &State, i: usize) -> El {
    let th = Theme::get(s.dark.get());
    let items = file_items(s);
    let (Some(r), Some(st)) = (report(s), &s.store) else { return el() };
    let Some(&fi) = items.1.get(i) else { return el() };
    let f = &r.files[fi];
    let track = f.asset_id.and_then(|a| st.base.tracks.get(&a));
    let node = selected_node(s, r);
    let rel = match node {
        Some(n) if f.node != n => r.nodes[f.node].path.get(r.nodes[n].path.len() + 1..).unwrap_or("").to_string(),
        _ => String::new(),
    };
    let item = playable(st, f);
    let title = match track {
        Some(t) if !t.title.is_empty() => t.title.clone(),
        _ => stem(&f.name).to_string(),
    };
    let sub = [track.map_or(format!("{} · {}", crate::fmt::size(f.size), crate::fmt::date(f.mtime as i64)), |t| t.artist.clone()), if rel.is_empty() { String::new() } else { format!("📁 {rel}") }]
        .into_iter()
        .filter(|x| !x.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    let sel = s.folders.selected_file.as_deref() == Some(f.path.as_str());
    let dim = matches!(f.status, Status::Copy | Status::Missing | Status::Rejected);
    let mut title_row = row().gap(6.0).items_center().min_w(0.0).help(f.path.clone());
    if let Some(m) = crate::notes::mark(st, &th, track.map(|t| t.id), &f.path) {
        title_row = title_row.child(m);
    }
    title_row = title_row.child(text(title).font(theme::medium()).color(if dim { th.muted } else { th.text }).truncate().shrink());
    if f.kept {
        title_row = title_row.child(tag(th.ok_soft, th.ok, t("common.keep")));
    }
    if f.same_copies > 0 && f.status != Status::Copy {
        title_row = title_row.child(tag(th.warn_soft, th.warn, tr("folders.duplicateCount", &[("n", &(f.same_copies + 1))])).help(t("folders.identicalFile")));
    }
    if f.in_serato.is_some() {
        title_row = title_row.child(tag(th.warn_soft, th.warn, t("common.alreadyInSerato")));
    }
    if f.status == Status::NotImported
        && let Some(imp) = st.planned(&f.path)
    {
        let place = imp.crate_id.as_ref().filter(|c| st.eff.crates.contains_key(*c)).map_or(t("folders.libraryOnly"), |c| st.eff.path_of(c));
        title_row = title_row.child(tag(th.ok_soft, th.ok, t("folders.importingLabel")).help(tr("folders.importPlanned", &[("where", &place)])));
    }
    let q = f.quality.clone().unwrap_or_else(|| st.quality_of(Some(&f.path), track));
    let path = f.path.clone();
    let (p1, p2, p3, p4, p5, p6) = (path.clone(), path.clone(), path.clone(), path.clone(), path.clone(), path.clone());
    let playing = item.as_ref().is_some_and(|it| is_playing(s, it));
    let play_btn = match &item {
        Some(_) => el()
            .w(26.0)
            .h(26.0)
            .radius(6.0)
            .center()
            .border(1.0, th.border)
            .hover_fill(th.accent)
            .cursor(Cursor::Pointer)
            .help(t("common.preview"))
            .on_press(move |s: &mut State| {
                select_file(s, p1.clone(), None);
                play_file(s, &p1, None, true);
            })
            .child(text(if playing { "❚❚" } else { "▶" }).font(TextStyle::new(11.0, 600.0)).color(th.text)),
        None => el().w(26.0),
    };
    let rejected = f.status == Status::Rejected;
    let can_keep = f.asset_id.is_none() && f.status != Status::Missing;
    let shown = sel;
    let screen = |key: String, glyph: &'static str, on: bool, tip: String, color: Color| {
        el().key(key)
            .w(24.0)
            .h(24.0)
            .radius(6.0)
            .center()
            .border(1.0, if on { color } else { th.border })
            .fill(if on { color.alpha(0.15) } else { Color::TRANSPARENT })
            .cursor(Cursor::Pointer)
            .opacity(if on || shown { 1.0 } else { 0.35 })
            .help(tip)
            .child(text(glyph).font(TextStyle::new(12.0, 600.0)).color(if on { color } else { th.muted }))
    };
    let mut btns = row().w(58.0).gap(4.0).justify_end();
    if f.status != Status::Missing {
        btns = btns.child(screen(format!("fx-{fi}"), "✕", rejected, if rejected { t("folders.undoReject") } else { t("folders.rejectButton") }, th.danger).on_press(move |s: &mut State| {
            select_file(s, p2.clone(), None);
            mark_reject(s, &p2);
        }));
    }
    if can_keep {
        btns = btns.child(screen(format!("fv-{fi}"), "✓", f.kept, if f.kept { t("folders.undoKeep") } else { t("folders.keepButton") }, th.ok).on_press(move |s: &mut State| {
            select_file(s, p3.clone(), None);
            mark_keep(s, &p3);
        }));
    }
    row()
        .key(format!("ff-{fi}"))
        .w_full()
        .h(44.0)
        .gap(10.0)
        .px(14.0)
        .items_center()
        .fill(if sel { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if sel { th.sel } else { th.hover })
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
        .on_press(move |s: &mut State| select_file(s, p4.clone(), None))
        .on_double_press(move |s: &mut State| play_file(s, &p5, None, false))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| file_menu(s, p6.clone(), at, tx))
        .child(el().w(10.0).h(10.0).radius(3.0).fill(status_color(&th, f.status)).help(format!("{}{}{}", f.status.label(), t("sep.colon"), f.status.hint())))
        .child(play_btn)
        .child(col().grow(1.0).shrink().min_w(0.0).child(title_row).child(text(sub).font(theme::small()).color(th.muted).truncate()))
        .child(el().w(if narrow(s) { 150.0 } else { 240.0 }).child(crates_cell(s, &th, f).w_full()))
        .child(ui::quality_badge(&th, &q, true, theme::small()).w(92.0).justify_end())
        .child(btns)
}

fn detail_panel(s: &State, th: &Theme, r: Option<&Report>) -> El {
    let st = s.store.as_ref().unwrap();
    let f = &s.folders;
    let mut p = col().key("fo-detail").grow(1.0).shrink().min_w(0.0).h_full();
    let (Some(r), Some(n)) = (r, r.and_then(|r| selected_node(s, r))) else {
        let msg = if r.is_some() { t("folders.pickFolder") } else if st.folders_loading { t("common.scanning") } else { st.folders_error.as_ref().map_or(String::new(), |e| tr("common.scanFailed", &[("error", e)])) };
        return p.child(el().w_full().py(40.0).center().child(text(msg).font(theme::body()).color(th.muted)));
    };
    let node = &r.nodes[n];
    let c = if f.include_sub {
        node.total
    } else {
        Counts { files: node.files.len() as i64 - node.direct.missing, ..node.direct }
    };
    let todo = c.unsorted + c.not_imported;
    let mut head = col().w_full().gap(10.0).px(16.0).pt(14.0).pb(6.0);
    let path = node.path.clone();
    let mut title = row()
        .w_full()
        .gap(12.0)
        .items_start()
        .child(col().grow(1.0).shrink().min_w(0.0).child(text(node.name.clone()).font(TextStyle::new(16.0, 600.0)).color(th.text).wrap_anywhere()).child(text(crate::fmt::short_path(&node.path)).font(TextStyle::new(11.0, 400.0).mono()).color(th.muted).wrap_anywhere().help(node.path.clone())));
    if !node.ghost {
        title = title.child(ui::button(th, "fo-finder", t("common.showInFinder"), Kind::Normal, Size::Small, true, move |_s: &mut State| crate::app::reveal(&path)));
    }
    head = head.child(title);
    let mut stats = row().w_full().flex_wrap().gap(6.0);
    for k in STATUSES {
        let v = c.get(k);
        if v == 0 {
            continue;
        }
        let active = f.status == Some(k);
        stats = stats.child(
            row()
                .key(format!("fs-{k:?}"))
                .gap(6.0)
                .px(10.0)
                .py(4.0)
                .radius(999.0)
                .items_center()
                .fill(if active { th.accent_soft } else { th.panel2 })
                .border(1.0, if active { th.accent } else { th.border })
                .cursor(Cursor::Pointer)
                .help(k.hint())
                .on_press(move |s: &mut State| {
                    s.folders.status = if s.folders.status == Some(k) { None } else { Some(k) };
                })
                .child(el().w(10.0).h(10.0).radius(3.0).fill(status_color(th, k)))
                .child(text(group(v)).font(theme::nums(TextStyle::new(12.0, 700.0))).color(th.text))
                .child(text(k.label()).font(theme::small()).color(th.muted)),
        );
    }
    head = head.child(stats);
    // What to do about the folder: one row of compact actions that wraps.
    let mut acts: Vec<El> = Vec::new();
    if node.ghost {
        acts.push(act(th, "fa-gone", th.st_missing, small(th, t("folders.folderGone")).truncate(), None));
    }
    if c.files > 0 && todo == 0 && c.missing == 0 {
        let more = if c.copy > 0 { trn(c.copy, "folders.moreCopies", &[]) } else { String::new() };
        acts.push(act(th, "fa-done", th.st_classified, small(th, format!("{}{more}", t("folders.finishedNote"))).truncate(), None));
    }
    if c.unsorted > 0 {
        let p2 = node.path.clone();
        acts.push(act(
            th,
            "fa-sort",
            th.st_unsorted,
            small(th, trn(c.unsorted, "folders.unsortedNote", &[])).truncate(),
            Some(ui::button(th, "fo-gosort", t("folders.goSort"), Kind::Primary, Size::Small, true, move |s: &mut State| sort_here(s, p2.clone()))),
        ));
    }
    if c.not_imported > 0 || c.rejected > 0 {
        let screened = c.kept + c.rejected;
        let pool = c.not_imported + c.copy + c.rejected;
        let body = row()
            .items_center()
            .min_w(0.0)
            .child(text(tr("folders.screenProgress", &[("done", &group(screened)), ("total", &group(pool))])).font(theme::strong()).color(th.text).truncate().shrink())
            .child(text(tr("folders.screenCounts", &[("kept", &group(c.kept)), ("rejected", &group(c.rejected))])).font(theme::small()).color(th.muted).truncate().shrink())
            .child(info(th, t("folders.screenHint")));
        let (todo_files, planned) = importable(s, r, n, f.include_sub);
        let button = if !todo_files.is_empty() {
            let folder = base_name(&node.path).to_string();
            let files = todo_files.clone();
            Some(ui::button_tx(th, "fo-import", trn(todo_files.len() as i64, "folders.importMenu", &[]), Kind::Primary, Size::Small, true, move |s: &mut State, tx: &mut Tx| {
                import_files(s, tx, files.clone(), Some(folder.clone()));
            }))
        } else if !planned.is_empty() {
            Some(el().px(8.0).child(text(trn(planned.len() as i64, "folders.plannedCount", &[])).font(theme::small()).color(th.muted)))
        } else {
            None
        };
        acts.push(act(th, "fa-screen", th.st_not_imported, body, button));
    }
    if c.low > 0 || c.unreadable > 0 {
        let parts = [if c.low > 0 { trn(c.low, "folders.lowQualityShort", &[]) } else { String::new() }, if c.unreadable > 0 { trn(c.unreadable, "folders.unreadableShort", &[]) } else { String::new() }]
            .into_iter()
            .filter(|x| !x.is_empty())
            .collect::<Vec<_>>()
            .join(&t("sep.dot"));
        let mut tip = tr("folders.lowQualityRule", &[("rule", &crate::model::quality::low_quality_text())]);
        if c.unreadable > 0 {
            tip.push_str("\n\n");
            tip.push_str(&trn(c.unreadable, "folders.unreadableNote", &[]));
        }
        let on = f.low_only;
        acts.push(act(
            th,
            "fa-low",
            th.st_missing,
            row().items_center().min_w(0.0).child(small(th, parts).truncate().shrink()).child(info(th, tip)),
            Some(ui::button(th, "fo-low", if on { t("folders.showAll") } else { t("folders.lowQualityOnly") }, if on { Kind::Primary } else { Kind::Normal }, Size::Small, true, |s: &mut State| s.folders.low_only = !s.folders.low_only)),
        ));
    }
    if c.suspect > 0 {
        let on = f.suspect_only;
        acts.push(act(
            th,
            "fa-suspect",
            th.st_unsorted,
            row().items_center().min_w(0.0).child(small(th, trn(c.suspect, "folders.suspectShort", &[])).truncate().shrink()).child(info(th, trn(c.suspect, "folders.suspectNote", &[]))),
            Some(ui::button(th, "fo-suspect", if on { t("folders.showAll") } else { t("folders.suspectOnly") }, if on { Kind::Primary } else { Kind::Normal }, Size::Small, true, |s: &mut State| s.folders.suspect_only = !s.folders.suspect_only)),
        ));
    }
    if c.missing > 0 {
        acts.push(act(
            th,
            "fa-missing",
            th.st_missing,
            small(th, trn(c.missing, "folders.missingNote", &[])).truncate(),
            Some(ui::button(th, "fo-cleanup", t("folders.fixInCleanup"), Kind::Normal, Size::Small, true, |s: &mut State| crate::app::navigate(s, ViewId::Cleanup))),
        ));
    }
    if let Some(crates) = r.folder_crates.get(&node.key).filter(|v| !v.is_empty()) {
        let names = crates.iter().map(|id| tr("sep.quoted", &[("name", &st.eff.path_of(id))])).collect::<Vec<_>>().join(&t("sep.comma"));
        let note = tr("folders.folderCrateNote", &[("crates", &names)]);
        acts.push(act(th, "fa-crates", th.muted, small(th, note.clone()).truncate().help(note), None));
    }
    if !acts.is_empty() {
        head = head.child(row().key("fo-acts").w_full().flex_wrap().gap(8.0).children(acts));
    }
    // Toolbar.
    let mut toolbar = row().w_full().gap(8.0).px(16.0).pt(6.0).pb(10.0).items_center().flex_wrap().child(
        text_input(&f.filter, theme::small())
            .key("fo-filter")
            .single_line()
            .align_y(Align::Center)
            .placeholder(t("folders.filterPlaceholder"), th.muted)
            .grow(1.0)
            .min_w(200.0)
            .h(28.0)
            .min_h(28.0)
            .px(8.0)
            .radius(6.0)
            .fill(th.field)
            .border(1.0, th.border)
            .on_edit(|s: &mut State| &mut s.folders.filter),
    );
    if let Some(stt) = f.status {
        toolbar = toolbar.child(chip(th, "fo-chip-status", Some(status_color(th, stt)), tr("folders.onlyStatus", &[("status", &stt.label())]), |s| s.folders.status = None).help(t("folders.clearStatusFilter")));
    }
    if f.suspect_only {
        toolbar = toolbar.child(chip(th, "fo-chip-suspect", None, t("folders.suspectOnly"), |s| s.folders.suspect_only = false));
    }
    if f.low_only {
        toolbar = toolbar.child(chip(th, "fo-chip-low", None, t("folders.lowQualityOnly"), |s| s.folders.low_only = false).help(t("folders.clearLowQualityFilter")));
    }
    if !node.children.is_empty() {
        toolbar = toolbar.child(check(th, "fo-sub", f.include_sub, t("folders.includeSubfolders"), |s| {
            s.folders.include_sub = !s.folders.include_sub;
            s.prefs.set("folders.includeSub", json!(s.folders.include_sub));
        }));
    }
    let narrow = narrow(s);
    let headcell = |s: String, w: Option<f32>, right: bool| {
        let t = text(s.to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted).truncate();
        let t = if right { t.align(Align::End) } else { t };
        match w {
            Some(w) => t.w(w),
            None => t.grow(1.0).shrink().min_w(0.0),
        }
    };
    let file_head = row()
        .w_full()
        .h(30.0)
        .gap(10.0)
        .px(14.0)
        .items_center()
        .border_sides([1.0, 0.0, 0.0, 0.0], th.border_soft)
        .child(el().w(10.0))
        .child(el().w(26.0))
        .child(headcell(t("folders.songs"), None, false))
        .child(headcell(t("folders.inCrates"), Some(if narrow { 150.0 } else { 240.0 }), false))
        .child(headcell(t("common.format"), Some(92.0), true))
        .child(headcell(t("folders.screen"), Some(58.0), true).help(t("folders.screenKeys")));
    let items = file_items(s);
    let list = if items.1.is_empty() {
        let msg = if !f.filter.text.is_empty() || f.low_only || f.suspect_only || f.status.is_some() { t("folders.noMatchingFiles") } else { t("folders.noAudioFiles") };
        col().key("ff-empty").w_full().grow(1.0).py(40.0).items_center().child(text(msg).font(theme::body()).color(th.muted))
    } else {
        col().key("ff-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(
            col()
                .key("ff-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(
                    items.1.len(),
                    44.0,
                    |s: &State, i| {
                        let items = file_items(s);
                        match (report(s), items.1.get(i)) {
                            (Some(_), Some(&fi)) => format!("ff-{fi}").into(),
                            _ => format!("ff-x{i}").into(),
                        }
                    },
                    file_row,
                )
                .virtual_rows_version(items.0),
        )
    };
    p = p.child(head).child(toolbar).child(file_head).child(list);
    p
}

pub fn view(s: &State, th: &Theme) -> El {
    if s.store.is_none() {
        return el();
    }
    let r = report(s);
    let mut v = col().key("view-folders").w_full().grow(1.0).min_h(0.0);
    if let Some(b) = trash_banner(s, th, r) {
        v = v.child(b);
    }
    v.child(
        row()
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .items_stretch()
            .child(tree_panel(s, th, r).w(tree_w(s)))
            .child(el().w(1.0).h_full().fill(th.border_soft))
            .child(detail_panel(s, th, r)),
    )
}
