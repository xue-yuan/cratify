//! Cleanup (cleanup.js): missing files (relocate or remove), duplicates (merge into the copy kept,
//! carrying hot cues over), empty crates.

use crate::app::{Msg, State, ViewId};
use crate::i18n::{t, tr, trn};
use crate::model::analysis::{DuplicateGroup, effective_path, find_duplicates, find_empty_crates, find_uncategorized, live_tracks};
use crate::model::plan_text::reason_text;
use crate::model::quality::quality_score;
use crate::model::{Id, Track, on_other_drive, path_key, value_text};
use crate::modal::{self, Action};
use crate::player::{self, Item};
use crate::prefs::Prefs;
use crate::store::Store;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Color, Cursor, El, ScrollSpec, TextStyle, col, el, row, text};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub struct Cleanup {
    pub tab: String,
    /// asset id → candidate files [{path, size, modifiedAt}] from /api/relocate-candidates.
    pub candidates: Option<HashMap<i64, Vec<Value>>>,
    pub scanning: bool,
    pub scan_error: Option<String>,
    pub chosen: HashMap<i64, String>,
    pub keepers: HashMap<String, i64>,
    pub close_length_only: bool,
    pub quality_diff_only: bool,
    pub empty_selected: HashSet<Id>,
    reading_cues: bool,
}

impl Cleanup {
    pub fn load(p: &Prefs) -> Cleanup {
        Cleanup {
            tab: p.get_str("cleanup.tab").unwrap_or("missing").to_string(),
            candidates: None,
            scanning: false,
            scan_error: None,
            chosen: HashMap::new(),
            keepers: HashMap::new(),
            close_length_only: p.get_bool("dupes.closeLengthOnly").unwrap_or(false),
            quality_diff_only: p.get_bool("dupes.qualityDiffOnly").unwrap_or(false),
            empty_selected: HashSet::new(),
            reading_cues: false,
        }
    }
}

fn score_of(st: &Store, t: &Track) -> Option<f64> {
    let q = st.track_quality(t);
    q.known.then(|| quality_score(&q))
}

fn missing_all(st: &Store) -> Vec<&Track> {
    st.base.tracks.values().filter(|t| !t.exists).collect()
}

fn groups(st: &Store) -> Vec<DuplicateGroup> {
    let q = |t: &Track| score_of(st, t);
    find_duplicates(&st.base, &st.eff, &q)
}

// ---------- missing files ----------

fn scan(s: &mut State) {
    s.cleanup.scanning = true;
    s.cleanup.scan_error = None;
    let (tx, w) = (s.tx.clone(), s.waker.clone());
    std::thread::spawn(move || {
        let r = crate::http::get("/api/relocate-candidates").map_err(|e| e.message);
        let _ = tx.send(Msg::Candidates(r));
        if let Some(w) = w {
            w();
        }
    });
}

pub fn on_candidates(s: &mut State, r: Result<Value, String>) {
    s.cleanup.scanning = false;
    match r {
        Ok(v) => {
            let map = v["candidates"].as_object().map(|o| o.iter().filter_map(|(k, v)| Some((k.parse::<i64>().ok()?, v.as_array().cloned().unwrap_or_default()))).collect()).unwrap_or_default();
            s.cleanup.candidates = Some(map);
        }
        Err(e) => s.cleanup.scan_error = Some(e),
    }
}

/// A live library track already on `path` (paths compared as the disk does).
fn library_track_at(st: &Store, path: &str) -> Option<i64> {
    let k = path_key(path);
    st.base.tracks.values().find(|t| path_key(&t.path) == k).map(|t| t.id).filter(|id| !st.eff.removed_tracks.contains_key(id) && !st.eff.relocated.contains_key(id))
}

/// The record that will own `path`: a library track on it, or one the plan relocates to it.
fn owner_of(st: &Store, path: &str) -> Option<i64> {
    let k = path_key(path);
    st.eff.relocated.iter().find(|(id, p)| !st.eff.removed_tracks.contains_key(id) && path_key(p) == k).map(|(id, _)| *id).or_else(|| library_track_at(st, path))
}

fn with_missing(mut op: Value, id: i64) -> Value {
    op["missing"] = json!(id);
    op
}

/// Merge into the record that owns the file, or point this record at it.
fn resolve_ops(st: &Store, t: &Track, path: &str, existing: Option<i64>) -> Vec<Value> {
    let Some(owner) = existing else { return vec![with_missing(Store::op_relocate(t.id, path), t.id)] };
    let have: HashSet<&Id> = st.eff.crates_of(owner).iter().collect();
    let mut ops: Vec<Value> = st.eff.crates_of(t.id).iter().filter(|c| !have.contains(c)).map(|c| with_missing(Store::op_add(c, owner), t.id)).collect();
    ops.push(with_missing(Store::op_remove_track(t.id, "cleanup.mergedNote", false), t.id));
    ops
}

fn resolve(s: &mut State, id: i64, path: String) {
    let Some(st) = &mut s.store else { return };
    let Some(t) = st.base.tracks.get(&id) else { return };
    let owner = owner_of(st, &path);
    let ops = resolve_ops(st, t, &path, owner);
    let key = if owner.is_some() { "cleanup.mergeChange" } else { "cleanup.relocateChange" };
    let name = t.name().to_string();
    st.commit(json!({ "key": key, "params": { "track": name } }), ops, false);
}

fn resolve_all(s: &mut State, ids: Vec<i64>) {
    let (Some(st), Some(c)) = (&mut s.store, &s.cleanup.candidates) else { return };
    // Two missing records can find the same file: the first is pointed at it, the others merge into it.
    let mut claimed: HashMap<String, i64> = HashMap::new();
    let mut ops = Vec::new();
    for id in &ids {
        let (Some(t), Some(path)) = (st.base.tracks.get(id), c.get(id).and_then(|v| v.first()).and_then(|x| x["path"].as_str())) else { continue };
        let owner = owner_of(st, path).or_else(|| claimed.get(&path_key(path)).copied());
        if owner.is_none() {
            claimed.insert(path_key(path), *id);
        }
        ops.extend(resolve_ops(st, t, path, owner));
    }
    st.commit(json!({ "key": "cleanup.fixMissingChange", "n": ids.len() }), ops, false);
}

fn remove_track(s: &mut State, id: i64) {
    let Some(st) = &mut s.store else { return };
    let name = st.base.tracks.get(&id).map_or(String::new(), |t| t.name().to_string());
    st.commit(json!({ "key": "cleanup.removeTrackChange", "params": { "track": name } }), vec![Store::op_remove_track(id, "common.missingFile", false)], false);
}

pub fn remove_missing(s: &mut State, ids: Vec<i64>) {
    let Some(st) = &mut s.store else { return };
    let ops = ids.iter().map(|id| Store::op_remove_track(*id, "common.missingFile", false)).collect();
    st.commit(json!({ "key": "cleanup.removeMissing", "n": ids.len() }), ops, false);
}

fn play_btn(th: &Theme, s: &State, key: String, item: Item) -> El {
    let playing = s.player.is_current(&item.key) && s.player.engine.playing();
    el().key(key)
        .w(26.0)
        .h(26.0)
        .radius(6.0)
        .center()
        .border(1.0, th.border)
        .hover_fill(th.accent)
        .cursor(Cursor::Pointer)
        .help(t("common.preview"))
        .on_press(move |s: &mut State| {
            if s.player.is_current(&item.key) {
                player::toggle(s);
            } else {
                player::play(s, item.clone(), None);
            }
        })
        .child(text(if playing { "❚❚" } else { "▶" }).font(TextStyle::new(11.0, 600.0)).color(th.text))
}

fn tag(bg: Color, fg: Color, s: String) -> El {
    el().px(6.0).h(17.0).radius(4.0).center().fill(bg).child(text(s).font(TextStyle::new(11.0, 500.0)).color(fg))
}

fn card(th: &Theme, staged: bool) -> El {
    col().w_full().gap(6.0).px(16.0).py(14.0).radius(12.0).fill(th.panel).border(1.0, th.border).opacity(if staged { 0.8 } else { 1.0 })
}

fn radio(th: &Theme, on: bool, tone: Color) -> El {
    el().w(14.0).h(14.0).radius(7.0).center().border(1.0, if on { tone } else { th.border }).child(el().w(6.0).h(6.0).radius(3.0).fill(if on { tone } else { Color::TRANSPARENT }))
}

fn info(th: &Theme, tip: String) -> El {
    text("ⓘ").font(theme::body()).color(th.muted).help(tip)
}

fn mono(th: &Theme, s: String) -> El {
    text(s).font(TextStyle::new(11.0, 400.0).mono()).color(th.muted).truncate()
}

fn missing_view(s: &State, th: &Theme) -> Vec<El> {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let c = &s.cleanup;
    let mut list = missing_all(st);
    if list.is_empty() && c.scan_error.is_none() {
        return vec![el().w_full().py(40.0).center().child(text(t("cleanup.noMissing")).font(theme::body()).color(th.muted))];
    }
    let staged = |trk: &Track| eff.relocated.contains_key(&trk.id) || eff.removed_tracks.contains_key(&trk.id);
    let cands = |id: i64| c.candidates.as_ref().and_then(|m| m.get(&id)).cloned().unwrap_or_default();
    let open: Vec<&Track> = list.iter().copied().filter(|trk| !staged(trk)).collect();
    let single: Vec<i64> = open
        .iter()
        .filter(|trk| {
            let v = cands(trk.id);
            v.len() == 1 && v[0]["path"].as_str().is_some_and(|p| !on_other_drive(p) || owner_of(st, p).is_some())
        })
        .map(|trk| trk.id)
        .collect();
    let none: Vec<i64> = open.iter().filter(|trk| c.candidates.is_some() && cands(trk.id).is_empty()).map(|trk| trk.id).collect();
    let mut toolbar = row().w_full().gap(8.0).pb(14.0).items_center().flex_wrap();
    if c.candidates.is_some() {
        let (sg, nn) = (single.clone(), none.clone());
        let n_none = none.len();
        toolbar = toolbar
            .child(ui::button(th, "cl-all", trn(single.len() as i64, "cleanup.applyAllUnique", &[]), Kind::Primary, Size::Normal, !single.is_empty(), move |s: &mut State| resolve_all(s, sg.clone())))
            .child(ui::button(th, "cl-none", trn(n_none as i64, "cleanup.removeWithoutCandidate", &[]), Kind::Normal, Size::Normal, n_none > 0, move |s: &mut State| {
                modal::confirm(s, trn(nn.len() as i64, "cleanup.removeMissingConfirm", &[]), t("cleanup.removeMissingWarning"), t("common.addToPlan"), false, Action::RemoveMissing(nn.clone()));
            }))
            .child(ui::button(th, "cl-rescan", t("cleanup.scanAgain"), Kind::Ghost, Size::Normal, true, scan));
    } else if c.scanning {
        toolbar = toolbar.child(text(t("common.scanning")).font(theme::body()).color(th.muted));
    }
    toolbar = toolbar.child(info(th, format!("{}\n\n{}", trn(list.len() as i64, "cleanup.missingIntro", &[]), t("cleanup.mergeExplanation"))));
    let mut head = col().w_full();
    if let Some(e) = &c.scan_error {
        head = head.child(el().w_full().mb(10.0).px(12.0).py(10.0).radius(8.0).fill(th.danger_soft).child(text(tr("common.scanFailed", &[("error", e)])).font(theme::small()).color(th.danger)));
    }
    head = head.child(toolbar);
    // Unresolved first (with a candidate on top), staged last.
    let rank = |trk: &Track| if staged(trk) { 2 } else if !cands(trk.id).is_empty() { 0 } else { 1 };
    list.sort_by_key(|trk| rank(trk));
    let mut cards = col().w_full().gap(10.0);
    for trk in list {
        let id = trk.id;
        let relocated = eff.relocated.get(&id);
        let removed = eff.removed_tracks.get(&id);
        let cs = cands(id);
        let pick = c.chosen.get(&id).filter(|p| cs.iter().any(|x| x["path"].as_str() == Some(p.as_str()))).cloned().or_else(|| cs.first().and_then(|x| x["path"].as_str()).map(str::to_string));
        let crates = st.base.base_crates_of.get(&id).map_or(0, Vec::len);
        let mut cd = card(th, relocated.is_some() || removed.is_some()).key(format!("cm-{id}")).child(
            row()
                .w_full()
                .gap(10.0)
                .items_center()
                .justify_between()
                .child(row().shrink().min_w(0.0).child(text(trk.name().to_string()).font(theme::strong()).color(th.text).truncate().shrink()).child(text(if trk.artist.is_empty() { String::new() } else { format!(" · {}", trk.artist) }).font(theme::body()).color(th.muted).truncate().shrink()))
                .child(text(if crates > 0 { trn(crates as i64, "common.inCrateCount", &[]) } else { t("common.inNoCrate") }).font(theme::small()).color(th.muted)),
        );
        cd = cd.child(mono(th, crate::fmt::short_path(&trk.path)).help(trk.path.clone()));
        if relocated.is_some() || removed.is_some() {
            let what = match relocated {
                Some(p) => format!(" {}", tr("cleanup.movedTo", &[("path", &crate::fmt::short_path(p))])),
                None => {
                    let r = removed.map(|r| reason_text(r)).filter(|r| !r.is_empty()).unwrap_or_else(|| t("common.missingFile"));
                    format!(" {}", tr("cleanup.removedFromLibrary", &[("reason", &r)]))
                }
            };
            cd = cd.child(
                row()
                    .w_full()
                    .gap(6.0)
                    .items_center()
                    .flex_wrap()
                    .mt(6.0)
                    .child(tag(th.ok_soft, th.ok, t("cleanup.inPlan")))
                    .child(text(what).font(theme::small()).color(th.text))
                    .child(ui::button(th, format!("cm-undo-{id}"), t("common.cancel"), Kind::Ghost, Size::Tiny, true, move |s: &mut State| {
                        if let Some(st) = &mut s.store {
                            st.revert_ops(|op| op["missing"].as_i64() == Some(id) || (matches!(op["type"].as_str(), Some("relocate" | "removeTrack")) && op["asset"].as_i64() == Some(id)));
                        }
                    })),
            );
        } else {
            if !cs.is_empty() {
                let mut list = col().w_full().gap(4.0).my(8.0);
                for (k, cand) in cs.iter().enumerate() {
                    let p = cand["path"].as_str().unwrap_or("").to_string();
                    let on = pick.as_deref() == Some(p.as_str());
                    let p2 = p.clone();
                    let item = Item::file(&p, trk.name(), &t("cleanup.candidateFile"));
                    let mut line = row()
                        .key(format!("cand-{id}-{k}"))
                        .w_full()
                        .gap(8.0)
                        .px(6.0)
                        .py(4.0)
                        .radius(6.0)
                        .items_center()
                        .hover_fill(th.hover)
                        .cursor(Cursor::Pointer)
                        .on_press(move |s: &mut State| {
                            s.cleanup.chosen.insert(id, p2.clone());
                        })
                        .child(radio(th, on, th.accent))
                        .child(play_btn(th, s, format!("cand-play-{id}-{k}"), item))
                        .child(mono(th, crate::fmt::short_path(&p)).grow(1.0).shrink().min_w(0.0).help(p.clone()));
                    if library_track_at(st, &p).is_some() {
                        line = line.child(tag(th.accent_soft, th.accent, t("cleanup.inLibrary")).help(t("cleanup.hasOtherRecord")));
                    }
                    line = line.child(text(format!("{} · {}", crate::fmt::size(cand["size"].as_f64().unwrap_or(0.0)), crate::fmt::date(cand["modifiedAt"].as_f64().unwrap_or(0.0) as i64))).font(theme::small()).color(th.muted));
                    list = list.child(line);
                }
                cd = cd.child(list);
            } else if c.candidates.is_some() {
                cd = cd.child(text(t("cleanup.noCandidate")).font(theme::small()).color(th.muted));
            }
            let mut actions = row().gap(8.0).mt(8.0);
            if let Some(p) = pick.clone() {
                let label = if owner_of(st, &p).is_some() { t("cleanup.mergeIntoRecord") } else { t("cleanup.useLocation") };
                actions = actions.child(ui::button(th, format!("cm-use-{id}"), label, Kind::Primary, Size::Small, true, move |s: &mut State| resolve(s, id, p.clone())));
            }
            actions = actions.child(ui::button(th, format!("cm-rm-{id}"), t("cleanup.removeFromLibrary"), Kind::Normal, Size::Small, true, move |s: &mut State| remove_track(s, id)));
            cd = cd.child(actions);
        }
        cards = cards.child(cd);
    }
    vec![head, cards]
}

// ---------- duplicates ----------

/// pathKey → ids of live tracks using that file.
fn path_owners(st: &Store) -> HashMap<String, Vec<i64>> {
    let mut m: HashMap<String, Vec<i64>> = HashMap::new();
    for t in live_tracks(&st.base, &st.eff) {
        m.entry(path_key(effective_path(&st.eff, t))).or_default().push(t.id);
    }
    m
}

/// The copies of a group leaving whose files may go to the Trash: the file exists, lies inside the
/// scanned music folders and no record that stays uses it.
fn trashable_others(st: &Store, g: &DuplicateGroup, keep: i64, owners: &HashMap<String, Vec<i64>>) -> Vec<i64> {
    let roots: Vec<String> = st.folder_scan.as_ref().and_then(|s| s["roots"].as_array()).into_iter().flatten().filter_map(Value::as_str).map(|r| format!("{}/", path_key(r))).collect();
    let leaving: HashSet<i64> = g.tracks.iter().copied().filter(|id| *id != keep).collect();
    let Some(keeper) = st.base.tracks.get(&keep) else { return Vec::new() };
    if !keeper.exists && !st.eff.relocated.contains_key(&keep) {
        return Vec::new();
    }
    g.tracks
        .iter()
        .copied()
        .filter(|id| {
            let Some(t) = st.base.tracks.get(id) else { return false };
            if !leaving.contains(id) || (!t.exists && !st.eff.relocated.contains_key(id)) {
                return false;
            }
            let k = path_key(effective_path(&st.eff, t));
            roots.iter().any(|r| k.starts_with(r)) && owners.get(&k).is_none_or(|o| o.iter().all(|x| leaving.contains(x)))
        })
        .collect()
}

/// The best quality score of a group, None when every copy has the same quality (or one is unknown).
fn best_quality(st: &Store, g: &DuplicateGroup) -> Option<f64> {
    let scores: Vec<Option<f64>> = g.tracks.iter().map(|id| st.base.tracks.get(id).and_then(|t| score_of(st, t))).collect();
    if scores.iter().any(Option::is_none) {
        return None;
    }
    let best = scores.iter().flatten().copied().fold(f64::MIN, f64::max);
    scores.iter().flatten().any(|x| *x != best).then_some(best)
}

fn keep_of(s: &State, g: &DuplicateGroup) -> i64 {
    s.cleanup.keepers.get(&g.key).copied().filter(|k| g.tracks.contains(k)).unwrap_or(g.keeper)
}

/// Ops merging a group into `keep`: its crates move to the keeper, the others leave the library.
fn dupe_ops(st: &Store, g: &DuplicateGroup, keep: i64, trash: bool, owners: &HashMap<String, Vec<i64>>) -> (Vec<Value>, usize) {
    if !g.tracks.contains(&keep) {
        return (Vec::new(), 0); // never remove every copy
    }
    let mut keep_crates: HashSet<Id> = st.eff.crates_of(keep).iter().cloned().collect();
    let to_trash: HashSet<i64> = if trash { trashable_others(st, g, keep, owners).into_iter().collect() } else { HashSet::new() };
    let mut ops = Vec::new();
    let tagged = |mut op: Value| {
        op["group"] = json!(g.key);
        op["keeper"] = json!(keep);
        op
    };
    for id in &g.tracks {
        if *id == keep {
            continue;
        }
        for c in st.eff.crates_of(*id) {
            if keep_crates.insert(c.clone()) {
                ops.push(tagged(Store::op_add(c, keep)));
            }
        }
        ops.push(tagged(Store::op_remove_track(*id, "cleanup.duplicate", to_trash.contains(id))));
    }
    (ops, to_trash.len())
}

fn with_extra(mut title: Value, trashed: usize, cues: usize) -> Value {
    let mut extra = Vec::new();
    if trashed > 0 {
        extra.push(json!({ "key": "cleanup.filesToTrashSuffix", "n": trashed }));
    }
    if cues > 0 {
        extra.push(json!({ "key": "cleanup.cuesCarriedSuffix", "n": cues }));
    }
    if !extra.is_empty() {
        title["extra"] = Value::Array(extra);
    }
    title
}

fn carry_problems(full: usize, blocked: usize) -> Option<String> {
    let parts: Vec<String> = [(full > 0).then(|| trn(full as i64, "cleanup.cuesNoSlot", &[])), (blocked > 0).then(|| trn(blocked as i64, "cleanup.cuesKeeperLocked", &[]))].into_iter().flatten().collect();
    (!parts.is_empty()).then(|| parts.join(" "))
}

/// Whether the hot cues of these songs are read (merging carries them over); starts reading them.
fn cues_ready(s: &mut State, ids: &[i64]) -> bool {
    let Some(st) = &mut s.store else { return false };
    let unread: Vec<i64> = ids.iter().copied().filter(|id| !st.media.file_cues.contains_key(id)).collect();
    if unread.is_empty() {
        return true;
    }
    st.load_cues_of(&unread, false);
    st.toast(t("cleanup.cuesReading"));
    false
}

fn merge_dupes(s: &mut State, key: String, trash: bool) {
    let Some(st) = &s.store else { return };
    let Some(g) = groups(st).into_iter().find(|g| g.key == key) else { return };
    if !cues_ready(s, &g.tracks) {
        return;
    }
    let keep = keep_of(s, &g);
    let Some(st) = &mut s.store else { return };
    let owners = path_owners(st);
    let (ops, trashed) = dupe_ops(st, &g, keep, trash, &owners);
    if ops.is_empty() {
        return;
    }
    let leave: Vec<i64> = g.tracks.iter().copied().filter(|id| *id != keep).collect();
    let (cue_ops, moved, _had, full, blocked) = st.cue_carry_ops(&[(keep, leave, g.key.clone())]);
    let Some(keeper) = st.base.tracks.get(&keep) else { return };
    let label = st.track_quality(keeper).label;
    let title = with_extra(json!({ "key": "cleanup.mergeDuplicatesChange", "params": { "title": keeper.name(), "quality": { "quality": keep, "label": label } } }), trashed, moved);
    let mut all = ops;
    all.extend(cue_ops);
    if st.commit(title, all, false).is_some()
        && let Some(p) = carry_problems(full, blocked)
    {
        st.toast_danger(p);
    }
}

/// Merges every listed group at once (one change; each group can still be undone from the summary).
fn merge_all(s: &mut State, trash: bool) {
    let Some(st) = &s.store else { return };
    let list: Vec<DuplicateGroup> = visible_groups(s, st).into_iter().filter(|g| g.spread_ms <= 2000.0).collect();
    let skipped = visible_groups(s, st).len() - list.len();
    let ids: Vec<i64> = list.iter().flat_map(|g| g.tracks.iter().copied()).collect();
    if !cues_ready(s, &ids) {
        return;
    }
    let keeps: Vec<i64> = list.iter().map(|g| keep_of(s, g)).collect();
    let Some(st) = &s.store else { return };
    let owners = path_owners(st);
    let mut ops = Vec::new();
    let mut trashed = 0;
    for (g, k) in list.iter().zip(&keeps) {
        let (o, n) = dupe_ops(st, g, *k, trash, &owners);
        ops.extend(o);
        trashed += n;
    }
    if ops.is_empty() {
        return;
    }
    let removed = ops.iter().filter(|o| o["type"] == "removeTrack").count();
    let merges: Vec<(i64, Vec<i64>, String)> = list.iter().zip(&keeps).map(|(g, k)| (*k, g.tracks.iter().copied().filter(|x| x != k).collect(), g.key.clone())).collect();
    let (cue_ops, moved, _had, full, blocked) = st.cue_carry_ops(&merges);
    let mut msg: Vec<String> = vec![trn(removed as i64, "cleanup.mergeRemovesCopies", &[])];
    if moved > 0 {
        msg.push(trn(moved as i64, "cleanup.mergeCarriesCues", &[]));
    }
    if let Some(p) = carry_problems(full, blocked) {
        msg.push(p);
    }
    if trashed > 0 {
        msg.push(trn(trashed as i64, "cleanup.mergeTrashesFiles", &[]));
    }
    if skipped > 0 {
        msg.push(trn(skipped as i64, "cleanup.mergeSkipsGroups", &[]));
    }
    msg.push(t("cleanup.mergeUndoNote"));
    let title = with_extra(json!({ "key": "cleanup.mergeGroupsChange", "n": list.len() }), trashed, moved);
    ops.extend(cue_ops);
    let sep = if crate::i18n::is_zh() { "" } else { " " };
    modal::confirm(s, trn(list.len() as i64, "cleanup.mergeGroupsConfirm", &[]), msg.join(sep), if trash { t("cleanup.mergeAndTrash") } else { t("cleanup.mergeAll") }, trash, Action::Commit(title, ops));
}

fn visible_groups(s: &State, st: &Store) -> Vec<DuplicateGroup> {
    let staged: HashSet<String> = st.find_ops(|o| !o["group"].is_null()).iter().map(|o| value_text(o.get("group"))).collect();
    groups(st)
        .into_iter()
        .filter(|g| !st.marks.dismissed_duplicates.contains(&g.key) && !staged.contains(&g.key))
        .filter(|g| !s.cleanup.close_length_only || g.spread_ms <= 2000.0)
        .filter(|g| !s.cleanup.quality_diff_only || best_quality(st, g).is_some())
        .collect()
}

fn check(th: &Theme, key: &'static str, on: bool, label: String, f: fn(&mut State)) -> El {
    row()
        .key(key)
        .gap(6.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press(f)
        .child(el().w(14.0).h(14.0).radius(4.0).center().fill(if on { th.accent } else { th.field }).border(1.0, if on { th.accent } else { th.border }).child(text(if on { "✓" } else { "" }).font(TextStyle::new(10.0, 700.0)).color(th.accent_ink)))
        .child(text(label).font(theme::small()).color(th.muted))
}

fn dupes_view(s: &State, th: &Theme) -> Vec<El> {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let c = &s.cleanup;
    // Groups already merged in the plan stay listed, so they can be taken back.
    let mut staged: Vec<(String, Vec<&Value>)> = Vec::new();
    for op in st.find_ops(|o| !o["group"].is_null()) {
        let k = value_text(op.get("group"));
        match staged.iter_mut().find(|x| x.0 == k) {
            Some(e) => e.1.push(op),
            None => staged.push((k, vec![op])),
        }
    }
    let list = visible_groups(s, st);
    let same: usize = list.iter().filter(|g| g.spread_ms <= 2000.0).count();
    let mut toolbar = row()
        .w_full()
        .gap(12.0)
        .pb(14.0)
        .items_center()
        .flex_wrap()
        .child(check(th, "cl-samelen", c.close_length_only, t("cleanup.sameLengthOnly"), |s| {
            s.cleanup.close_length_only = !s.cleanup.close_length_only;
            s.prefs.set("dupes.closeLengthOnly", json!(s.cleanup.close_length_only));
        }))
        .child(check(th, "cl-qdiff", c.quality_diff_only, t("cleanup.qualityDiffersOnly"), |s| {
            s.cleanup.quality_diff_only = !s.cleanup.quality_diff_only;
            s.prefs.set("dupes.qualityDiffOnly", json!(s.cleanup.quality_diff_only));
        }))
        .child(info(th, format!("{}\n\n{}", t("cleanup.duplicatesIntro"), t("cleanup.mergeAndTrashNote"))));
    let dismissed = st.marks.dismissed_duplicates.len();
    if dismissed > 0 {
        toolbar = toolbar.child(ui::button(th, "cl-undismiss", trn(dismissed as i64, "cleanup.showDismissedGroups", &[]), Kind::Ghost, Size::Small, true, |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.clear_dismissed_duplicates();
            }
        }));
    }
    let mut head = col().w_full().child(toolbar);
    if same > 1 {
        let mut bar = row()
            .w_full()
            .gap(8.0)
            .pb(14.0)
            .items_center()
            .child(ui::button(th, "cl-mergeall", trn(same as i64, "cleanup.mergeAllGroups", &[]), Kind::Primary, Size::Small, true, |s: &mut State| merge_all(s, false)))
            .child(ui::button(th, "cl-mergetrash", t("cleanup.mergeAllAndTrash"), Kind::Ghost, Size::Small, true, |s: &mut State| merge_all(s, true)));
        if list.len() > same {
            bar = bar.child(text(trn((list.len() - same) as i64, "cleanup.lengthSkipped", &[])).font(theme::small()).color(th.muted));
        }
        head = head.child(bar);
    }
    let mut cards = col().w_full().gap(10.0);
    for (key, ops) in &staged {
        let removed = ops.iter().filter(|o| o["type"] == "removeTrack").count();
        let n_trash = ops.iter().filter(|o| o["type"] == "removeTrack" && o["deleteFile"] == true).count();
        let n_cues = ops.iter().filter(|o| o["type"] == "setCue").count();
        let keeper = ops.iter().find_map(|o| o["keeper"].as_i64()).and_then(|k| st.base.tracks.get(&k));
        let kl = keeper.map_or(String::new(), |k| tr("cleanup.keeperLabel", &[("title", &k.name()), ("quality", &st.track_quality(k).label)]));
        let mut line = row().w_full().gap(6.0).items_center().flex_wrap().child(tag(th.ok_soft, th.ok, t("cleanup.inPlan"))).child(text(format!(" {}", trn(removed as i64, "cleanup.groupSummary", &[("keeper", &kl)]))).font(theme::small()).color(th.text).wrap());
        if n_trash > 0 {
            line = line.child(tag(th.danger_soft, th.danger, trn(n_trash as i64, "cleanup.filesToTrash", &[])));
        }
        if n_cues > 0 {
            line = line.child(tag(th.panel2, th.muted, trn(n_cues as i64, "cleanup.cuesCarried", &[])));
        }
        let k = key.clone();
        line = line.child(ui::button(th, format!("cd-undo-{key}"), t("common.cancel"), Kind::Ghost, Size::Tiny, true, move |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.revert_ops(|op| value_text(op.get("group")) == k);
            }
        }));
        cards = cards.child(card(th, true).key(format!("cd-st-{key}")).child(line));
    }
    let owners = path_owners(st);
    for g in &list {
        let keep = keep_of(s, g);
        let best = best_quality(st, g);
        let Some(first) = g.tracks.first().and_then(|id| st.base.tracks.get(id)) else { continue };
        let trashable = trashable_others(st, g, keep, &owners);
        let mut title = row().w_full().gap(10.0).items_center().justify_between().child(
            row()
                .shrink()
                .min_w(0.0)
                .child(text(first.name().to_string()).font(theme::strong()).color(th.text).truncate().shrink())
                .child(text(format!("{} ({})", if first.artist.is_empty() { String::new() } else { format!(" · {}", first.artist) }, g.tracks.len())).font(theme::body()).color(th.muted).truncate().shrink()),
        );
        if g.spread_ms > 2000.0 {
            title = title.child(tag(th.warn_soft, th.warn, tr("cleanup.lengthGap", &[("s", &((g.spread_ms / 1000.0).round() as i64))])).help(t("cleanup.lengthsDiffer")));
        }
        let mut rows = col().w_full().gap(2.0);
        for id in &g.tracks {
            let Some(trk) = st.base.tracks.get(id) else { continue };
            let id = *id;
            let is_keep = id == keep;
            let q = st.track_quality(trk);
            let crates = eff.crates_of(id);
            let cue_n = st.media.file_cues.get(&id).filter(|f| f.error.is_none()).map_or(0, |_| st.cues_of(id).len());
            let gk = g.key.clone();
            let mut fmt_cell = row().w(168.0).gap(6.0).items_center().child(ui::quality_badge(th, &q, true, theme::small()).shrink());
            if best.is_some() && score_of(st, trk) == best {
                fmt_cell = fmt_cell.child(tag(th.ok_soft, th.ok, t("cleanup.bestQuality")));
            }
            let mut path = row().grow(1.0).shrink().min_w(0.0).gap(6.0).items_center().child(mono(th, crate::fmt::short_path(&trk.path)).shrink().help(trk.path.clone()));
            if !trk.exists {
                path = path.child(tag(th.danger_soft, th.danger, t("common.missingFile")));
            }
            let mut info_text = tr("cleanup.cratesAndPlays", &[("crates", &crates.len()), ("plays", &trk.plays)]);
            if cue_n > 0 {
                info_text.push_str(&format!("{}{}", t("sep.dot"), trn(cue_n as i64, "cleanup.hotCues", &[])));
            }
            rows = rows.child(
                row()
                    .key(format!("dr-{id}"))
                    .w_full()
                    .gap(10.0)
                    .px(6.0)
                    .py(5.0)
                    .radius(6.0)
                    .items_center()
                    .fill(if is_keep { th.ok_soft } else { Color::TRANSPARENT })
                    .hover_fill(if is_keep { th.ok_soft } else { th.hover })
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut State| {
                        s.cleanup.keepers.insert(gk.clone(), id);
                    })
                    .child(radio(th, is_keep, th.ok))
                    .child(play_btn(th, s, format!("dp-{id}"), Item::track(trk)))
                    .child(fmt_cell)
                    .child(text(crate::fmt::duration(trk.length_ms)).font(theme::nums(theme::small())).color(th.text).w(44.0))
                    .child(text(crate::fmt::bpm(trk.bpm)).font(theme::nums(theme::small())).color(th.text).w(40.0))
                    .child(text(if trk.key.is_empty() { "–".into() } else { trk.key.clone() }).font(theme::small()).color(th.text).w(36.0))
                    .child(path)
                    .child(text(info_text).font(theme::small()).color(th.muted).help(crates.iter().map(|c| eff.path_of(c)).collect::<Vec<_>>().join("\n")))
                    .child(crate::spectrum::track_button(s, th, format!("ds-{id}"), id, trk.exists).unwrap_or_else(|| el().w(0.0))),
            );
        }
        let (k1, k2, k3) = (g.key.clone(), g.key.clone(), g.key.clone());
        let mut actions = row().gap(8.0).mt(8.0).child(ui::button(th, format!("dm-{}", g.key), t("cleanup.mergeGroup"), Kind::Primary, Size::Small, true, move |s: &mut State| merge_dupes(s, k1.clone(), false)));
        if !trashable.is_empty() {
            let tip = format!("{}\n{}", t("cleanup.trashListTitle"), trashable.iter().filter_map(|id| st.base.tracks.get(id)).map(|trk| effective_path(eff, trk).to_string()).collect::<Vec<_>>().join("\n"));
            actions = actions.child(ui::button(th, format!("dt-{}", g.key), trn(trashable.len() as i64, "cleanup.mergeAndTrashOthers", &[]), Kind::Ghost, Size::Small, true, move |s: &mut State| merge_dupes(s, k2.clone(), true)).help(tip));
        }
        actions = actions.child(ui::button(th, format!("dn-{}", g.key), t("cleanup.notDuplicates"), Kind::Ghost, Size::Small, true, move |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.set_duplicates_dismissed(std::slice::from_ref(&k3), true);
            }
        }));
        cards = cards.child(card(th, false).key(format!("dg-{}", g.key)).child(title).child(rows).child(actions));
    }
    if list.is_empty() {
        cards = cards.child(el().w_full().py(40.0).center().child(text(t("cleanup.noDuplicates")).font(theme::body()).color(th.muted)));
    }
    vec![head, cards]
}

// ---------- empty crates ----------

fn empty_view(s: &State, th: &Theme) -> Vec<El> {
    let st = s.store.as_ref().unwrap();
    let eff = &st.eff;
    let mut list = find_empty_crates(eff);
    list.sort_by_key(|a| eff.path_of(a));
    let sel: HashSet<Id> = s.cleanup.empty_selected.iter().filter(|id| list.contains(id)).cloned().collect();
    let all = !list.is_empty() && sel.len() == list.len();
    let ids = list.clone();
    let chosen: Vec<Id> = sel.iter().cloned().collect();
    let head = row()
        .w_full()
        .gap(8.0)
        .pb(14.0)
        .items_center()
        .child(ui::button(th, "ce-all", if all { t("cleanup.selectNone") } else { t("cleanup.selectAll") }, Kind::Normal, Size::Small, true, move |s: &mut State| {
            if all {
                s.cleanup.empty_selected.clear();
            } else {
                s.cleanup.empty_selected.extend(ids.iter().cloned());
            }
        }))
        .child(ui::button(th, "ce-del", tr("cleanup.deleteSelected", &[("n", &sel.len())]), Kind::Danger, Size::Small, !sel.is_empty(), move |s: &mut State| {
            s.cleanup.empty_selected.clear();
            if let Some(st) = &mut s.store {
                let ops = chosen.iter().map(Store::op_delete).collect();
                st.commit(json!({ "key": "cleanup.deleteEmptyCrates", "n": chosen.len() }), ops, false);
            }
        }))
        .child(info(th, t("cleanup.emptyIntro")));
    let mut box_ = col().w_full().radius(12.0).fill(th.panel).border(1.0, th.border).clip_rounded(12.0);
    for (i, id) in list.iter().enumerate() {
        let on = sel.contains(id);
        let id2 = id.clone();
        let mut r = row()
            .key(format!("ce-{i}"))
            .w_full()
            .gap(10.0)
            .px(14.0)
            .py(8.0)
            .items_center()
            .hover_fill(th.hover)
            .cursor(Cursor::Pointer)
            .border_sides([0.0, 0.0, if i + 1 < list.len() { 1.0 } else { 0.0 }, 0.0], th.border_soft)
            .on_press(move |s: &mut State| {
                if !s.cleanup.empty_selected.remove(&id2) {
                    s.cleanup.empty_selected.insert(id2.clone());
                }
            })
            .child(el().w(14.0).h(14.0).radius(4.0).center().fill(if on { th.accent } else { th.field }).border(1.0, if on { th.accent } else { th.border }).child(text(if on { "✓" } else { "" }).font(TextStyle::new(10.0, 700.0)).color(th.accent_ink)))
            .child(text(eff.path_of(id)).font(theme::body()).color(th.text).grow(1.0).shrink().truncate());
        if eff.crates.get(id).is_some_and(|c| c.status.created) {
            r = r.child(tag(th.ok_soft, th.ok, t("cleanup.created")));
        }
        box_ = box_.child(r);
    }
    if list.is_empty() {
        box_ = box_.child(el().w_full().py(40.0).center().child(text(t("cleanup.noEmptyCrates")).font(theme::body()).color(th.muted)));
    }
    vec![head, box_]
}

// ---------- view ----------

/// The Cleanup view's poll: reads what its tabs need (candidates, the duplicates' hot cues).
pub fn poll(s: &mut State) -> bool {
    let mut changed = false;
    if s.cleanup.tab == "missing" && s.cleanup.candidates.is_none() && !s.cleanup.scanning && s.cleanup.scan_error.is_none() {
        scan(s);
        changed = true;
    }
    if s.cleanup.tab == "dupes" && !s.cleanup.reading_cues {
        s.cleanup.reading_cues = true;
        if let Some(st) = &mut s.store {
            let ids: Vec<i64> = groups(st).iter().flat_map(|g| g.tracks.iter().copied()).collect();
            st.load_cues_of(&ids, false);
        }
    }
    if let Some(st) = &mut s.store
        && st.folder_scan.is_none()
        && !st.folders_loading
        && st.folders_error.is_none()
    {
        st.load_folders(false);
    }
    changed
}

/// The toolbar: missing files, duplicates, empty crates (and songs in no crate, in Sort).
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let eff = &st.eff;
    let c = &s.cleanup;
    let missing_open = missing_all(st).iter().filter(|t| !eff.relocated.contains_key(&t.id) && !eff.removed_tracks.contains_key(&t.id)).count() as i64;
    let dupes = groups(st).iter().filter(|g| !st.marks.dismissed_duplicates.contains(&g.key)).count() as i64;
    let empty = find_empty_crates(eff).len() as i64;
    let uncategorized = find_uncategorized(&st.base, eff).len() as i64;
    let tone = |n: i64| if n > 0 { Some("warn") } else { None };
    let tab = |id: &'static str, label: String, n: i64| {
        ui::seg(th, format!("ct-{id}"), label, c.tab == id, Some((n, tone(n))), move |s: &mut State| {
            s.cleanup.tab = id.to_string();
            s.prefs.set_str("cleanup.tab", id);
        })
    };
    let tabs = ui::segmented(th)
        .child(tab("missing", t("common.missingFiles"), missing_open))
        .child(tab("dupes", t("common.duplicates"), dupes))
        .child(tab("empty", t("common.emptyCrates"), empty))
        .child(
            ui::seg(th, "ct-inbox", format!("{} →", t("common.inNoCrate")), false, Some((uncategorized, None)), |s: &mut State| {
                crate::views::inbox::set_source(s, crate::model::sort_sources::Source::Uncategorized, None);
                crate::app::navigate(s, ViewId::Inbox);
            })
            .help(t("cleanup.openInSort")),
        );
    crate::shell::toolbar(s, th, vec![tabs], Vec::new())
}

pub fn view(s: &State, th: &Theme) -> El {
    if s.store.is_none() {
        return el();
    }
    let c = &s.cleanup;
    let content = match c.tab.as_str() {
        "dupes" => dupes_view(s, th),
        "empty" => empty_view(s, th),
        _ => missing_view(s, th),
    };
    col()
        .key("view-cleanup")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(col().key(format!("cl-body-{}", c.tab)).w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(col().w_full().max_w(1000.0).self_center().padding(16.0).children(content)))
}
