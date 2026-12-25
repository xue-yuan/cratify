//! Editing the plan (store.js): staging changes, undo, taking ops back, the op builders, genre /
//! comment / colour edits, hot cues and the beatgrid.

use super::{Store, ToastAction, ToastReq, now_ms, uid};
use crate::i18n::tr;
use crate::model::analysis::{color_of, cues_of, live_tracks, tag_of};
use crate::model::grid::{
    self, Grid, add_grid_marker, clean_grid, first_beat_grid, grid_shift_ms, grid_stretch, grid_to_value, move_grid_marker, remove_grid_marker, same_grid,
    set_grid_tempo, shift_grid,
};
use crate::model::{Cue, Id, Track, changes_after_apply, clean_cue, clean_tag, color_key, on_other_drive, path_key};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};

/// Edits of the same kind made one after another are one change (one undo).
pub struct GridRun {
    pub change_id: String,
    pub key: String,
    pub before: Option<Grid>,
}

fn op_type(op: &Value) -> &str {
    op.get("type").and_then(Value::as_str).unwrap_or("")
}

impl Store {
    /// Stages `ops` as one change. title: { key, n?, params?, extra? } (planText), or
    /// { fromOp: true }. An edit that cannot be applied cleanly (a name clash) is refused. Returns
    /// the change's id.
    pub fn commit(&mut self, title: Value, ops: Vec<Value>, silent: bool) -> Option<String> {
        let ops: Vec<Value> = ops.into_iter().filter(|o| !o.is_null()).collect();
        if ops.is_empty() {
            return None;
        }
        let id = uid();
        let change = json!({ "id": id, "at": now_ms(), "title": title, "ops": ops });
        let before = self.eff.issues.len();
        self.changes_mut().push(change);
        self.recompute();
        let new_issue = self.eff.issues[before.min(self.eff.issues.len())..].iter().find(|i| i.change_id == id).map(|i| i.message.clone());
        if let Some(message) = new_issue {
            self.changes_mut().pop();
            self.recompute();
            self.toast_danger(tr("store.cannotApply", &[("error", &message)]));
            return None;
        }
        self.persist();
        if !silent {
            let ci = self.changes().len() - 1;
            let text = self.change_title(ci);
            self.toasts.push(ToastReq { text, danger: false, action: Some((crate::i18n::t("common.undo"), ToastAction::Undo(id.clone()))), seconds: 5.0 });
        }
        Some(id)
    }

    /// Takes back a change (the last one without an id). Returns it.
    pub fn undo(&mut self, change_id: Option<&str>) -> Option<Value> {
        let idx = match change_id {
            Some(id) => self.changes().iter().position(|c| c["id"] == id)?,
            None => self.changes().len().checked_sub(1)?,
        };
        let removed = self.changes_mut().remove(idx);
        self.recompute();
        self.persist();
        Some(removed)
    }

    /// Removes the ops matching `pred` from every change (changes left empty go). Returns how many.
    pub fn revert_ops(&mut self, pred: impl Fn(&Value) -> bool) -> usize {
        let mut touched = 0;
        for ch in self.changes_mut().iter_mut() {
            if let Some(ops) = ch.get_mut("ops").and_then(Value::as_array_mut) {
                let before = ops.len();
                ops.retain(|o| !pred(o));
                touched += before - ops.len();
            }
        }
        self.changes_mut().retain(|c| c["ops"].as_array().is_some_and(|o| !o.is_empty()));
        if touched > 0 {
            self.recompute();
            self.persist();
        }
        touched
    }

    /// Takes back staged additions of `asset` to `crate_id`, with the removal from the source crate
    /// staged with them. Returns the removed ops.
    pub fn revert_add(&mut self, crate_id: &Id, asset: i64) -> Vec<Value> {
        let cv = crate_id.to_value();
        let mut removed = Vec::new();
        for ch in self.changes_mut().iter_mut() {
            let Some(ops) = ch.get_mut("ops").and_then(Value::as_array_mut) else { continue };
            let adds: Vec<Value> = ops.iter().filter(|o| op_type(o) == "add" && o["crate"] == cv && o["asset"] == asset).cloned().collect();
            if adds.is_empty() {
                continue;
            }
            let sources: Vec<Value> = adds.iter().filter_map(|o| o.get("source").filter(|s| !s.is_null()).cloned()).collect();
            ops.retain(|o| {
                let paired = op_type(o) == "remove" && o["asset"] == asset && if sources.is_empty() { o["crate"] != cv } else { sources.contains(&o["crate"]) };
                let drop = adds.contains(o) || paired;
                if drop {
                    removed.push(o.clone());
                }
                !drop
            });
        }
        if !removed.is_empty() {
            self.changes_mut().retain(|c| c["ops"].as_array().is_some_and(|o| !o.is_empty()));
            self.recompute();
            self.persist();
        }
        removed
    }

    pub fn find_ops(&self, pred: impl Fn(&Value) -> bool) -> Vec<&Value> {
        self.changes().iter().flat_map(|c| c["ops"].as_array().into_iter().flatten()).filter(|o| pred(o)).collect()
    }

    pub fn clear_plan(&mut self) {
        self.changes_mut().clear();
        self.recompute();
        self.persist();
    }

    // ---------- op builders ----------

    pub fn op_add(crate_id: &Id, asset: i64) -> Value {
        json!({ "type": "add", "crate": crate_id.to_value(), "asset": asset })
    }

    pub fn op_remove(crate_id: &Id, asset: i64) -> Value {
        json!({ "type": "remove", "crate": crate_id.to_value(), "asset": asset })
    }

    pub fn op_create(name: &str, parent: &Id) -> Value {
        json!({ "type": "createCrate", "id": format!("new-{}", uid()), "name": name, "parent": parent.to_value() })
    }

    /// from: the name before the rename, so the plan shows "old → new" later.
    pub fn op_rename(&self, crate_id: &Id, name: &str) -> Value {
        json!({ "type": "renameCrate", "crate": crate_id.to_value(), "name": name, "from": self.eff.crates.get(crate_id).map(|c| c.name.clone()) })
    }

    /// before: None = last (the original move), Some(Some(id)) = just before that sibling,
    /// Some(None) = last of that level.
    pub fn op_move(&self, crate_id: &Id, parent: &Id, before: Option<Option<&Id>>) -> Value {
        match before {
            None => json!({ "type": "moveCrate", "crate": crate_id.to_value(), "parent": parent.to_value() }),
            Some(b) => json!({
                "type": "moveCrate",
                "crate": crate_id.to_value(),
                "parent": parent.to_value(),
                "before": b.map_or(Value::Null, Id::to_value),
                "reorder": self.eff.crates.get(crate_id).is_some_and(|c| &c.parent == parent),
            }),
        }
    }

    /// A file on disk added to the Serato library (optionally into a crate).
    pub fn op_import(path: &str, crate_id: Option<&Id>, crate_name: Option<&str>) -> Value {
        let mut op = json!({ "type": "importTrack", "id": format!("imp-{}", uid()), "path": path, "crate": crate_id.map_or(Value::Null, Id::to_value) });
        if let Some(n) = crate_name {
            op["crateName"] = json!(n);
        }
        op
    }

    /// Is this file already planned to be added to Serato?
    pub fn planned(&self, path: &str) -> Option<&crate::model::apply::Import> {
        self.eff.imports.get(&path_key(path))
    }

    pub fn op_delete(crate_id: &Id) -> Value {
        json!({ "type": "deleteCrate", "crate": crate_id.to_value() })
    }

    pub fn op_merge(from: &Id, into: &Id) -> Value {
        json!({ "type": "mergeCrate", "from": from.to_value(), "into": into.to_value() })
    }

    /// reason: an i18n key ("" for none). delete_file: the file goes to the Trash once written.
    pub fn op_remove_track(asset: i64, reason: &str, delete_file: bool) -> Value {
        let mut op = json!({ "type": "removeTrack", "asset": asset, "reason": reason });
        if delete_file {
            op["deleteFile"] = json!(true);
        }
        op
    }

    pub fn op_reject(asset: i64) -> Value {
        json!({ "type": "removeTrack", "asset": asset, "reason": "common.reject", "deleteFile": true })
    }

    pub fn op_relocate(asset: i64, path: &str) -> Value {
        json!({ "type": "relocate", "asset": asset, "path": path })
    }

    /// Keeps the file of a staged removal that would have moved it to the Trash.
    pub fn keep_file_of(&mut self, asset: i64) -> usize {
        let mut touched = 0;
        for ch in self.changes_mut().iter_mut() {
            for op in ch.get_mut("ops").and_then(Value::as_array_mut).into_iter().flatten() {
                if op_type(op) == "removeTrack" && op["asset"] == asset && op.get("deleteFile").and_then(Value::as_bool) == Some(true) {
                    touched += 1;
                    if let Some(o) = op.as_object_mut() {
                        o.remove("deleteFile");
                        o.remove("text");
                    }
                }
            }
        }
        if touched > 0 {
            self.recompute();
            self.persist();
        }
        touched
    }

    // ---------- genre, comment, colour ----------

    /// Whether the song's genre and comment can be edited (a Serato song on this Mac that stays).
    pub fn can_tag(&self, t: Option<&Track>) -> bool {
        t.is_some_and(|t| self.base.tracks.contains_key(&t.id) && !self.eff.removed_tracks.contains_key(&t.id) && !on_other_drive(&t.path))
    }

    /// Ops that set `field` of these songs to what `value` gives (current value, song); songs it
    /// would not change are left out. "was": Serato's value, so Apply can refuse an overtaken edit.
    pub fn tag_ops(&self, ids: &[i64], field: &str, value: &dyn Fn(&str, &Track) -> String) -> Vec<Value> {
        let mut ops = Vec::new();
        for id in ids {
            let Some(t) = self.base.tracks.get(id) else { continue };
            if !self.can_tag(Some(t)) {
                continue;
            }
            let now = tag_of(&self.eff, t, field);
            let next = clean_tag(&value(now, t));
            if next != now {
                ops.push(json!({ "type": "setTag", "asset": id, "field": field, "value": next, "was": t.tag(field) }));
            }
        }
        ops
    }

    /// Ops that give these songs `value` as their colour (None = none).
    pub fn color_ops(&self, ids: &[i64], value: Option<u32>) -> Vec<Value> {
        let mut ops = Vec::new();
        for id in ids {
            let Some(t) = self.base.tracks.get(id) else { continue };
            if !self.can_tag(Some(t)) || color_key(color_of(&self.eff, t)) == color_key(value) {
                continue;
            }
            ops.push(json!({ "type": "setColor", "asset": id, "value": value, "was": t.color }));
        }
        ops
    }

    /// Takes back the planned genre / comment / colour edits of these songs (field: "genre",
    /// "comments", "color", or all).
    pub fn revert_tags(&mut self, ids: &[i64], field: Option<&str>) -> usize {
        let ids: Vec<i64> = ids.to_vec();
        let field = field.map(str::to_string);
        self.revert_ops(move |op| {
            let a = op["asset"].as_i64().unwrap_or(-1);
            ids.contains(&a)
                && ((op_type(op) == "setTag" && field.as_deref().is_none_or(|f| op["field"] == f))
                    || (op_type(op) == "setColor" && field.as_deref().is_none_or(|f| f == "color")))
        })
    }

    /// Every genre or comment after the plan: (value, songs) most used first, and how many songs
    /// have none.
    pub fn tag_values(&self, field: &str) -> (Vec<(String, usize)>, usize) {
        let mut by: HashMap<&str, usize> = HashMap::new();
        let mut empty = 0;
        for t in live_tracks(&self.base, &self.eff) {
            let v = tag_of(&self.eff, t, field);
            if v.is_empty() {
                empty += 1;
            } else {
                *by.entry(v).or_default() += 1;
            }
        }
        let mut values: Vec<(String, usize)> = by.into_iter().map(|(v, n)| (v.to_string(), n)).collect();
        values.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        (values, empty)
    }

    // ---------- after Apply to Serato ----------

    /// Drops the written ops and carries settings over to the crates' real ids.
    pub fn after_apply(&mut self, new_ids: &HashMap<String, Value>, not_written: &[i64]) {
        self.media.file_cues.clear(); // Apply may have written cues into the files
        let kept = changes_after_apply(self.changes(), not_written);
        *self.changes_mut() = kept;
        let mut overrides = self.rule_overrides.clone();
        let mut moved = false;
        for (tmp, real) in new_ids {
            if let Some(v) = overrides.remove(tmp) {
                overrides.insert(crate::model::value_text(Some(real)), v);
                moved = true;
            }
        }
        if moved {
            self.save_classify_overrides(overrides);
        }
        let pinned: Vec<Value> = self.marks.pinned_crates.iter().map(|id| new_ids.get(&crate::model::value_text(Some(id))).cloned().unwrap_or_else(|| id.clone())).collect();
        if pinned != self.marks.pinned_crates {
            self.set_pinned_crates(pinned);
        }
        self.persist();
        self.recompute();
        self.refresh_snapshot(crate::store::Reload::Quiet);
    }

    // ---------- hot cues (Apply writes them into the music file) ----------

    /// The song's hot cues after the plan, once its file was read.
    pub fn cues_of(&self, id: i64) -> BTreeMap<usize, Cue> {
        let file = self.media.file_cues.get(&id).map_or(&[][..], |f| f.cues.as_slice());
        cues_of(&self.eff, id, file)
    }

    /// Stages cue `cue` (None = none) in `slot`. "was" is what the file has, so Apply leaves the file
    /// alone if Serato changed that cue meanwhile. The plan keeps one change per cue: the cue's
    /// earlier edits give way to this one, and setting it back to what the file has leaves none.
    pub fn set_cue(&mut self, id: i64, slot: usize, cue: Option<&Cue>) -> Option<String> {
        let file = self.media.file_cues.get(&id)?;
        if file.error.is_some() || !self.can_tag(self.base.tracks.get(&id)) {
            return None;
        }
        let value = match cue {
            None => None,
            Some(c) => Some(clean_cue(&c.to_value())?),
        };
        if self.cues_of(id).get(&slot) == value.as_ref() {
            return None;
        }
        let in_file = file.cues.iter().find(|c| c.slot == slot).map(|c| c.cue.clone());
        let was = in_file.as_ref().map_or(Value::Null, Cue::to_value);
        let this_cue = |o: &Value| op_type(o) == "setCue" && o["asset"] == id && o["slot"] == slot;
        // Edits of this cue staged on their own (a cue edit in a bigger change, such as cues
        // carried over from a duplicate, stays part of it).
        let before = self.changes().len();
        self.changes_mut().retain(|c| !c["ops"].as_array().is_some_and(|o| o.len() == 1 && this_cue(&o[0])));
        let dropped = self.changes().len() != before;
        if value == in_file && self.find_ops(this_cue).is_empty() {
            if dropped {
                self.recompute();
                self.persist();
            }
            return None;
        }
        let op = json!({ "type": "setCue", "asset": id, "slot": slot, "value": value.map_or(Value::Null, |v| v.to_value()), "was": was });
        let change = self.commit(json!({ "fromOp": true }), vec![op], false);
        if change.is_none() && dropped {
            self.persist(); // refused: the earlier edits are gone all the same
        }
        change
    }

    // ---------- the beatgrid (into the file too) ----------

    /// The song's beatgrid after the plan (Serato's time), once its file was read.
    pub fn grid_of(&self, id: i64) -> Option<Grid> {
        self.eff.grids.get(&id).cloned().or_else(|| self.media.file_cues.get(&id).and_then(|f| f.grid.clone()))
    }

    /// Why the song's beatgrid cannot be moved here, or None when it can.
    pub fn grid_blocked(&self, id: i64) -> Option<String> {
        let Some(file) = self.media.file_cues.get(&id) else { return Some(crate::i18n::t("cues.reading")) };
        if let Some(e) = &file.error {
            return Some(e.clone());
        }
        if !self.can_tag(self.base.tracks.get(&id)) {
            return Some(crate::i18n::t("cues.notEditable"));
        }
        if file.grid.is_none() {
            return Some(crate::i18n::t("grid.none"));
        }
        if file.grid_locked {
            return Some(crate::i18n::t("grid.locked"));
        }
        if !file.grid_editable {
            return Some(crate::i18n::t("grid.unknownLayout"));
        }
        None
    }

    /// Stages beatgrid `grid` for song `id`. merge: what kind of edit ("shift", "marker:2"): edits of
    /// the same kind one after another are one change, and one that ends where it started takes it
    /// away.
    pub fn set_grid(&mut self, id: i64, grid: &[grid::Marker], silent: bool, merge: Option<&str>) -> Option<String> {
        let value = clean_grid(&grid_to_value(grid))?;
        if self.grid_blocked(id).is_some() || same_grid(Some(&value), self.grid_of(id).as_deref()) {
            return None;
        }
        let file_grid = self.media.file_cues.get(&id).and_then(|f| f.grid.clone());
        let key = merge.map(|m| format!("{id}:{m}"));
        let last_id = self.changes().last().map(|c| crate::model::value_text(c.get("id")));
        if let (Some(key), Some(run), Some(last_id)) = (&key, &self.grid_run, &last_id) {
            let last = self.changes().last().unwrap();
            let one = last["ops"].as_array().is_some_and(|o| o.len() == 1);
            let was_same = same_grid(grid::grid_from_value(&last["ops"][0]["was"]).as_deref(), file_grid.as_deref());
            if &run.change_id == last_id && &run.key == key && one && was_same {
                if same_grid(Some(&value), run.before.as_deref()) {
                    self.changes_mut().pop(); // back to where that change started
                    self.grid_run = None;
                } else {
                    let v = grid_to_value(&value);
                    if let Some(op) = self.changes_mut().last_mut().and_then(|c| c["ops"].get_mut(0)) {
                        op["value"] = v;
                    }
                }
                self.recompute();
                self.persist();
                return Some(last_id.clone());
            }
        }
        let before = self.grid_of(id);
        let op = json!({ "type": "setGrid", "asset": id, "value": grid_to_value(&value), "was": file_grid.as_deref().map_or(Value::Null, grid_to_value) });
        let change = self.commit(json!({ "fromOp": true }), vec![op], silent);
        self.grid_run = match (&key, &change) {
            (Some(k), Some(c)) => Some(GridRun { change_id: c.clone(), key: k.clone(), before }),
            _ => None,
        };
        change
    }

    /// Moves the song's whole beatgrid `ms` later (earlier when negative).
    pub fn nudge_grid(&mut self, id: i64, ms: f64) -> Option<String> {
        let file = self.media.file_cues.get(&id)?.grid.clone()?;
        let now = self.grid_of(id)?;
        match grid_shift_ms(Some(&now), Some(&file)) {
            None => self.set_grid(id, &shift_grid(&now, ms / 1000.0), true, Some("shift")),
            Some(moved) => {
                let offset = ((moved + ms) * 10.0).round() / 10.0;
                let g = if offset != 0.0 { shift_grid(&file, offset / 1000.0) } else { file };
                self.set_grid(id, &g, true, Some("shift"))
            }
        }
    }

    /// Adds a bar marker at the bar start nearest to `sec` (Serato's time): the marker's index.
    pub fn add_grid_marker(&mut self, id: i64, sec: f64) -> Option<usize> {
        let now = self.grid_of(id)?;
        let (g, at) = add_grid_marker(&now, sec)?;
        if self.grid_blocked(id).is_some() {
            return None;
        }
        if g != now && self.set_grid(id, &g, false, None).is_none() {
            return None;
        }
        Some(at)
    }

    pub fn move_grid_marker(&mut self, id: i64, i: usize, pos: f64) -> Option<String> {
        let g = move_grid_marker(&self.grid_of(id)?, i, pos)?;
        self.set_grid(id, &g, true, Some(&format!("marker:{i}")))
    }

    pub fn nudge_grid_marker(&mut self, id: i64, i: usize, ms: f64) -> Option<String> {
        let m = *self.grid_of(id)?.get(i)?;
        self.move_grid_marker(id, i, m.pos + ms / 1000.0)
    }

    pub fn remove_grid_marker(&mut self, id: i64, i: usize) -> Option<String> {
        let g = remove_grid_marker(&self.grid_of(id)?, i)?;
        self.set_grid(id, &g, false, None)
    }

    pub fn set_grid_tempo(&mut self, id: i64, sec: f64, bpm: f64) -> Option<String> {
        let now = self.grid_of(id)?;
        let g = set_grid_tempo(&now, sec, bpm)?;
        self.set_grid(id, &g, false, Some(&format!("tempo:{}", grid_stretch(&now, sec))))
    }

    /// Makes `sec` (Serato's time) the first beat of the song's (one-tempo) beatgrid: 1 in the
    /// numbering, the units before it −1, −2, …
    pub fn set_first_beat(&mut self, id: i64, sec: f64) -> Option<String> {
        let g = first_beat_grid(&self.grid_of(id)?, sec)?;
        self.set_grid(id, &g, false, None)
    }

    pub fn revert_grid(&mut self, id: i64) -> usize {
        self.revert_ops(|op| op_type(op) == "setGrid" && op["asset"] == id)
    }
}
