//! The library as it will be after Apply: the snapshot with the plan's changes run in order
//! (applyPlan in model.js). An op that cannot run is an issue (the plan step is shown with it),
//! and the rest go on.

use super::grid::{Grid, clean_grid};
use super::{
    Base, CUE_SLOTS, CrateRec, Cue, Id, PATH_SEP, Status, TAG_FIELDS, TAG_MAX, clean_cue, clean_tag, color_label, on_other_drive, path_key,
    same_name, settable_color, value_text,
};
use crate::i18n::{t, tr};
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug)]
pub struct Import {
    pub id: Value,
    pub path: String,
    pub crate_id: Option<Id>,
}

#[derive(Clone, Debug, Default)]
pub struct TagEdits {
    pub genre: Option<String>,
    pub comments: Option<String>,
}

impl TagEdits {
    pub fn get(&self, field: &str) -> Option<&String> {
        match field {
            "genre" => self.genre.as_ref(),
            "comments" => self.comments.as_ref(),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Issue {
    pub change_id: String,
    pub change: usize,
    pub op: usize,
    pub message: String,
}

/// The crate names an op refers to as they were just before it ran (so the plan reads in order).
/// Outer None: the op has no such field; inner None: the crate was gone.
#[derive(Clone, Debug, Default)]
pub struct StepNames {
    pub crate_path: Option<Option<String>>,
    pub parent: Option<Option<String>>,
    pub from: Option<Option<String>>,
    pub into: Option<Option<String>>,
    pub before: Option<Option<String>>,
    pub name: Option<Option<String>>,
}

pub struct Eff {
    pub root_id: Id,
    pub crates: IndexMap<Id, CrateRec>,
    pub members: IndexMap<Id, Vec<i64>>,
    pub children: HashMap<Id, Vec<Id>>,
    pub crates_of: HashMap<i64, Vec<Id>>,
    pub removed_tracks: HashMap<i64, String>,
    pub rejected_tracks: HashSet<i64>,
    pub relocated: IndexMap<i64, String>,
    pub imports: IndexMap<String, Import>,
    pub tags: HashMap<i64, TagEdits>,
    pub colors: HashMap<i64, Option<u32>>,
    pub cues: HashMap<i64, BTreeMap<usize, Option<Cue>>>,
    pub grids: HashMap<i64, Grid>,
    pub issues: Vec<Issue>,
    pub step_names: HashMap<(usize, usize), StepNames>,
    paths: HashMap<Id, String>,
}

impl Eff {
    /// "Parent › Child", or "(deleted)" for a crate that is gone.
    pub fn path_of(&self, id: &Id) -> String {
        self.paths.get(id).cloned().unwrap_or_else(|| t("model.deleted"))
    }

    pub fn children_of(&self, id: &Id) -> &[Id] {
        self.children.get(id).map_or(&[], Vec::as_slice)
    }

    pub fn crates_of(&self, asset: i64) -> &[Id] {
        self.crates_of.get(&asset).map_or(&[], Vec::as_slice)
    }

    pub fn members_of(&self, id: &Id) -> &[i64] {
        self.members.get(id).map_or(&[], Vec::as_slice)
    }
}

/// One op of the plan, read from its JSON.
enum Op {
    Add { crate_id: Option<Id>, asset: Option<i64> },
    Remove { crate_id: Option<Id>, asset: Option<i64> },
    CreateCrate { id: Option<Id>, parent: Option<Id>, name: String },
    RenameCrate { crate_id: Option<Id>, name: String },
    /// before: None = no "before" field (plans from before it: last); Some(None) = last.
    MoveCrate { crate_id: Option<Id>, parent: Option<Id>, before: Option<Option<Id>> },
    ImportTrack { id: Value, path: String, crate_id: Option<Id> },
    DeleteCrate { crate_id: Option<Id> },
    MergeCrate { from: Option<Id>, into: Option<Id> },
    RemoveTrack { asset: Option<i64>, reason: String, delete_file: bool },
    SetTag { asset: Option<i64>, field: String, value: String, was: Option<String>, has_was: bool },
    SetColor { asset: Option<i64>, value: Option<u32>, value_bad: bool, was: Option<u32>, has_was: bool },
    SetCue { asset: Option<i64>, slot: Option<i64>, value: Option<Value> },
    SetGrid { asset: Option<i64>, value: Value, was: Value },
    Relocate { asset: Option<i64>, path: String },
    Unknown(String),
}

fn id(op: &Value, k: &str) -> Option<Id> {
    op.get(k).and_then(Id::from_value)
}

fn asset(op: &Value) -> Option<i64> {
    match op.get("asset")? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn read_op(op: &Value) -> Op {
    let ty = op.get("type").and_then(Value::as_str).unwrap_or("");
    let text = |k: &str| value_text(op.get(k));
    match ty {
        "add" => Op::Add { crate_id: id(op, "crate"), asset: asset(op) },
        "remove" => Op::Remove { crate_id: id(op, "crate"), asset: asset(op) },
        "createCrate" => Op::CreateCrate { id: id(op, "id"), parent: id(op, "parent"), name: text("name") },
        "renameCrate" => Op::RenameCrate { crate_id: id(op, "crate"), name: text("name") },
        "moveCrate" => Op::MoveCrate {
            crate_id: id(op, "crate"),
            parent: id(op, "parent"),
            before: op.get("before").map(|b| Id::from_value(b)),
        },
        "importTrack" => Op::ImportTrack { id: op.get("id").cloned().unwrap_or(Value::Null), path: text("path"), crate_id: id(op, "crate") },
        "deleteCrate" => Op::DeleteCrate { crate_id: id(op, "crate") },
        "mergeCrate" => Op::MergeCrate { from: id(op, "from"), into: id(op, "into") },
        "removeTrack" => Op::RemoveTrack {
            asset: asset(op),
            reason: text("reason"),
            delete_file: op.get("deleteFile").and_then(Value::as_bool).unwrap_or(false),
        },
        "setTag" => Op::SetTag {
            asset: asset(op),
            field: text("field"),
            value: text("value"),
            was: op.get("was").filter(|w| !w.is_null()).map(|w| value_text(Some(w))),
            has_was: op.get("was").is_some(),
        },
        "setColor" => {
            let value = op.get("value").filter(|v| !v.is_null());
            Op::SetColor {
                asset: asset(op),
                value: value.and_then(Value::as_u64).map(|v| v as u32),
                value_bad: value.is_some_and(|v| v.as_u64().is_none_or(|n| n > u32::MAX as u64)),
                was: op.get("was").and_then(Value::as_u64).map(|v| v as u32),
                has_was: op.get("was").is_some(),
            }
        }
        "setCue" => Op::SetCue {
            asset: asset(op),
            slot: op.get("slot").and_then(|s| s.as_i64().or_else(|| s.as_f64().filter(|f| f.fract() == 0.0).map(|f| f as i64))),
            value: op.get("value").filter(|v| !v.is_null()).cloned(),
        },
        "setGrid" => Op::SetGrid {
            asset: asset(op),
            value: op.get("value").cloned().unwrap_or(Value::Null),
            was: op.get("was").cloned().unwrap_or(Value::Null),
        },
        "relocate" => Op::Relocate { asset: asset(op), path: text("path") },
        other => Op::Unknown(other.to_string()),
    }
}

struct Run<'a> {
    base: &'a Base,
    crates: IndexMap<Id, CrateRec>,
    members: IndexMap<Id, Vec<i64>>,
    removed: HashMap<i64, String>,
    rejected: HashSet<i64>,
    relocated: IndexMap<i64, String>,
    imports: IndexMap<String, Import>,
    tags: HashMap<i64, TagEdits>,
    colors: HashMap<i64, Option<u32>>,
    cues: HashMap<i64, BTreeMap<usize, Option<Cue>>>,
    grids: HashMap<i64, Grid>,
    serato_paths: Option<HashMap<String, Vec<i64>>>,
    max_order: f64,
}

impl Run<'_> {
    fn owners(&mut self) -> &HashMap<String, Vec<i64>> {
        if self.serato_paths.is_none() {
            let mut m: HashMap<String, Vec<i64>> = HashMap::new();
            for tr in self.base.tracks.values() {
                m.entry(path_key(&tr.path)).or_default().push(tr.id);
            }
            self.serato_paths = Some(m);
        }
        self.serato_paths.as_ref().unwrap()
    }

    /// Whether a song other than `me` that stays in Serato points at the file.
    fn file_taken(&mut self, k: &str, me: i64) -> bool {
        let owners = self.owners().get(k).cloned().unwrap_or_default();
        owners.iter().any(|id| *id != me && !self.removed.contains_key(id) && !self.relocated.contains_key(id))
            || self.relocated.iter().any(|(id, p)| *id != me && !self.removed.contains_key(id) && path_key(p) == k)
    }

    fn is_descendant(&self, id: &Id, ancestor: &Id) -> bool {
        let mut cur = self.crates.get(id).map(|c| c.parent.clone());
        while let Some(c) = cur {
            if &c == ancestor {
                return true;
            }
            cur = self.crates.get(&c).map(|x| x.parent.clone());
        }
        false
    }

    fn children_of(&self, parent: &Id) -> Vec<Id> {
        self.crates.values().filter(|c| &c.parent == parent).map(|c| c.id.clone()).collect()
    }

    fn order_before(&mut self, parent: &Id, before: Option<&Id>, me: &Id) -> f64 {
        let b = before.and_then(|b| self.crates.get(b));
        let Some(b) = b.filter(|b| &b.parent == parent && &b.id != me) else {
            self.max_order += 1.0;
            return self.max_order;
        };
        let (b_id, b_order) = (b.id.clone(), b.order);
        let mut sibs: Vec<(Id, f64)> = self.crates.values().filter(|c| &c.parent == parent && &c.id != me).map(|c| (c.id.clone(), c.order)).collect();
        sibs.sort_by(|x, y| x.1.total_cmp(&y.1));
        let i = sibs.iter().position(|x| x.0 == b_id).unwrap_or(0);
        let prev = if i > 0 { sibs[i - 1].1 } else { b_order - 1.0 };
        (prev + b_order) / 2.0
    }

    fn name_taken(&self, parent: &Id, name: &str, except: Option<&Id>) -> bool {
        self.crates.values().any(|c| &c.parent == parent && Some(&c.id) != except && same_name(&c.name, name))
    }

    fn valid_parent(&self, p: &Id) -> bool {
        p == &self.base.root_id || self.crates.contains_key(p)
    }

    fn delete_crate(&mut self, id: &Id) {
        for child in self.children_of(id) {
            self.delete_crate(&child);
        }
        self.crates.shift_remove(id);
        self.members.shift_remove(id);
        for imp in self.imports.values_mut() {
            if imp.crate_id.as_ref() == Some(id) {
                imp.crate_id = None; // still added, just not in a crate (as Apply does)
            }
        }
    }

    fn merge_into(&mut self, from: &Id, into: &Id) {
        let from_list = self.members.get(from).cloned().unwrap_or_default();
        if let Some(target) = self.members.get_mut(into) {
            let have: HashSet<i64> = target.iter().copied().collect();
            for a in from_list {
                if !have.contains(&a) && !target.contains(&a) {
                    target.push(a);
                }
            }
        }
        if let Some(c) = self.crates.get_mut(into) {
            c.status.merged = true;
        }
        for imp in self.imports.values_mut() {
            if imp.crate_id.as_ref() == Some(from) {
                imp.crate_id = Some(into.clone());
            }
        }
        for child in self.children_of(from) {
            let child_name = self.crates[&child].name.clone();
            let clash = self.children_of(into).into_iter().find(|c| same_name(&self.crates[c].name, &child_name));
            match clash {
                Some(clash) => self.merge_into(&child, &clash),
                None => {
                    self.max_order += 1.0;
                    let order = self.max_order;
                    let c = self.crates.get_mut(&child).unwrap();
                    c.parent = into.clone();
                    c.order = order;
                }
            }
        }
        self.crates.shift_remove(from);
        self.members.shift_remove(from);
    }

    fn live_song(&self, asset: Option<i64>) -> Result<i64, String> {
        match asset {
            Some(a) if self.base.tracks.contains_key(&a) && !self.removed.contains_key(&a) => Ok(a),
            _ => Err(t("model.songGone")),
        }
    }

    fn apply(&mut self, op: Op) -> Result<(), String> {
        match op {
            Op::Add { crate_id, asset } => {
                let c = crate_id.filter(|c| self.members.contains_key(c)).ok_or_else(|| t("model.crateGone"))?;
                let a = self.live_song(asset)?;
                let list = self.members.get_mut(&c).unwrap();
                if !list.contains(&a) {
                    list.push(a);
                }
            }
            Op::Remove { crate_id, asset } => {
                let list = crate_id.and_then(|c| self.members.get_mut(&c)).ok_or_else(|| t("model.crateGone"))?;
                if let Some(a) = asset
                    && let Some(i) = list.iter().position(|x| *x == a)
                {
                    list.remove(i);
                }
            }
            Op::CreateCrate { id, parent, name } => {
                let name = name.trim().to_string();
                let id = id.ok_or_else(|| t("model.crateExists"))?;
                if self.crates.contains_key(&id) {
                    return Err(t("model.crateExists"));
                }
                let parent = parent.filter(|p| self.valid_parent(p)).ok_or_else(|| t("model.parentCrateGone"))?;
                if name.is_empty() {
                    return Err(t("model.emptyName"));
                }
                if self.name_taken(&parent, &name, None) {
                    return Err(tr("model.nameTakenAtLevel", &[("name", &name)]));
                }
                self.max_order += 1.0;
                self.crates.insert(
                    id.clone(),
                    CrateRec { id: id.clone(), parent, name, order: self.max_order, color: None, added_at: None, status: Status { created: true, ..Status::default() } },
                );
                self.members.insert(id, Vec::new());
            }
            Op::RenameCrate { crate_id, name } => {
                let name = name.trim().to_string();
                let cid = crate_id.filter(|c| self.crates.contains_key(c)).ok_or_else(|| t("model.crateGone"))?;
                if name.is_empty() {
                    return Err(t("model.emptyName"));
                }
                let parent = self.crates[&cid].parent.clone();
                if self.name_taken(&parent, &name, Some(&cid)) {
                    return Err(tr("model.nameTakenAtLevel", &[("name", &name)]));
                }
                let c = self.crates.get_mut(&cid).unwrap();
                if !c.status.created && c.status.original_name.is_none() {
                    c.status.original_name = Some(c.name.clone());
                }
                c.name = name;
                if c.status.original_name.as_deref() == Some(c.name.as_str()) {
                    c.status.original_name = None;
                }
            }
            Op::MoveCrate { crate_id, parent, before } => {
                let cid = crate_id.filter(|c| self.crates.contains_key(c)).ok_or_else(|| t("model.crateGone"))?;
                let parent = parent.filter(|p| self.valid_parent(p)).ok_or_else(|| t("model.targetCrateGone"))?;
                if parent == cid || self.is_descendant(&parent, &cid) {
                    return Err(t("model.cannotMoveIntoItself"));
                }
                let name = self.crates[&cid].name.clone();
                if self.name_taken(&parent, &name, Some(&cid)) {
                    return Err(tr("model.nameTakenInTarget", &[("name", &name)]));
                }
                let order = match &before {
                    Some(b) => self.order_before(&parent, b.as_ref(), &cid),
                    None => {
                        self.max_order += 1.0;
                        self.max_order
                    }
                };
                let c = self.crates.get_mut(&cid).unwrap();
                if !c.status.created && c.status.original_parent.is_none() {
                    c.status.original_parent = Some(c.parent.clone());
                }
                c.order = order;
                if before.is_some() && parent == c.parent && !c.status.created {
                    c.status.reordered = true;
                }
                c.parent = parent;
                if c.status.original_parent.as_ref() == Some(&c.parent) {
                    c.status.original_parent = None;
                }
            }
            Op::ImportTrack { id, path, crate_id } => {
                let k = path_key(&path);
                if on_other_drive(&path) {
                    return Err(t("model.otherDriveImport"));
                }
                if self.owners().contains_key(&k) {
                    return Err(t("common.alreadyInSerato"));
                }
                if self.imports.contains_key(&k) {
                    return Err(t("model.alreadyPlanned"));
                }
                if let Some(c) = &crate_id
                    && !self.crates.contains_key(c)
                {
                    return Err(t("model.crateGone"));
                }
                self.imports.insert(k, Import { id, path, crate_id });
            }
            Op::DeleteCrate { crate_id } => {
                let cid = crate_id.filter(|c| self.crates.contains_key(c)).ok_or_else(|| t("model.crateGone"))?;
                self.delete_crate(&cid);
            }
            Op::MergeCrate { from, into } => {
                let (Some(from), Some(into)) = (from, into) else { return Err(t("model.crateGone")) };
                if !self.crates.contains_key(&from) || !self.crates.contains_key(&into) {
                    return Err(t("model.crateGone"));
                }
                if from == into || self.is_descendant(&into, &from) {
                    return Err(t("model.cannotMergeIntoItself"));
                }
                self.merge_into(&from, &into);
            }
            Op::RemoveTrack { asset, reason, delete_file } => {
                let a = asset.filter(|a| self.base.tracks.contains_key(a)).ok_or_else(|| t("model.songGone"))?;
                self.removed.insert(a, reason);
                if delete_file {
                    self.rejected.insert(a);
                }
                for list in self.members.values_mut() {
                    if let Some(i) = list.iter().position(|x| *x == a) {
                        list.remove(i);
                    }
                }
            }
            Op::SetTag { asset, field, value, was, has_was } => {
                if !TAG_FIELDS.contains(&field.as_str()) {
                    return Err(tr("model.unknownTagField", &[("field", &field)]));
                }
                let a = self.live_song(asset)?;
                let track = &self.base.tracks[&a];
                if on_other_drive(&track.path) {
                    return Err(t("model.otherDriveTag"));
                }
                let value = clean_tag(&value);
                if value.chars().count() > TAG_MAX {
                    return Err(tr("model.tagTooLong", &[("n", &TAG_MAX)]));
                }
                let now = track.tag(&field);
                if has_was && was.as_deref().unwrap_or("") != now {
                    let key = if field == "genre" { "model.genreChangedInSerato" } else { "model.commentChangedInSerato" };
                    let shown = if now.is_empty() { "–" } else { now };
                    return Err(tr(key, &[("now", &shown)]));
                }
                let e = self.tags.entry(a).or_default();
                if field == "genre" {
                    e.genre = Some(value);
                } else {
                    e.comments = Some(value);
                }
            }
            Op::SetColor { asset, value, value_bad, was, has_was } => {
                let a = self.live_song(asset)?;
                let track = &self.base.tracks[&a];
                if on_other_drive(&track.path) {
                    return Err(t("model.otherDriveTag"));
                }
                if value_bad || value.is_some_and(|v| !settable_color(v)) {
                    return Err(t("model.colorUnknown"));
                }
                if has_was && was != track.color {
                    return Err(tr("model.colorChangedInSerato", &[("now", &color_label(track.color))]));
                }
                self.colors.insert(a, value);
            }
            Op::SetCue { asset, slot, value } => {
                let a = self.live_song(asset)?;
                if on_other_drive(&self.base.tracks[&a].path) {
                    return Err(t("model.otherDriveTag"));
                }
                let slot = slot.filter(|s| (0..CUE_SLOTS as i64).contains(s)).ok_or_else(|| t("model.cueSlot"))? as usize;
                let cue = match &value {
                    None => None,
                    Some(v) => Some(clean_cue(v).ok_or_else(|| t("model.cueInvalid"))?),
                };
                self.cues.entry(a).or_default().insert(slot, cue);
            }
            Op::SetGrid { asset, value, was } => {
                let a = self.live_song(asset)?;
                if on_other_drive(&self.base.tracks[&a].path) {
                    return Err(t("model.otherDriveTag"));
                }
                let (Some(grid), Some(_)) = (clean_grid(&value), clean_grid(&was)) else { return Err(t("model.gridInvalid")) };
                self.grids.insert(a, grid);
            }
            Op::Relocate { asset, path } => {
                let a = asset.filter(|a| self.base.tracks.contains_key(a)).ok_or_else(|| t("model.songGone"))?;
                if on_other_drive(&path) {
                    return Err(t("model.otherDriveRelocate"));
                }
                if self.file_taken(&path_key(&path), a) {
                    return Err(t("model.fileTaken"));
                }
                self.relocated.insert(a, path);
            }
            Op::Unknown(ty) => return Err(tr("model.unknownAction", &[("type", &ty)])),
        }
        Ok(())
    }

    fn path_now(&self, id: &Id) -> Option<String> {
        let mut parts = Vec::new();
        let mut cur = self.crates.get(id);
        while let Some(c) = cur {
            parts.push(c.name.clone());
            cur = self.crates.get(&c.parent);
        }
        if parts.is_empty() {
            return None;
        }
        parts.reverse();
        Some(parts.join(PATH_SEP))
    }

    fn record_names(&self, op: &Value) -> StepNames {
        let present = |k: &str| op.get(k).is_some_and(|v| !v.is_null());
        let path = |k: &str| if present(k) { Some(op.get(k).and_then(Id::from_value).and_then(|i| self.path_now(&i))) } else { None };
        StepNames {
            crate_path: path("crate"),
            parent: path("parent"),
            from: path("from"),
            into: path("into"),
            before: present("before").then(|| op.get("before").and_then(Id::from_value).and_then(|b| self.crates.get(&b)).map(|c| c.name.clone())),
            name: present("crate").then(|| op.get("crate").and_then(Id::from_value).and_then(|c| self.crates.get(&c)).map(|c| c.name.clone())),
        }
    }
}

/// The plan's changes run over the snapshot. `changes`: [{ id, ops: [...] }, ...] as in plan.json.
pub fn apply_plan(base: &Base, changes: &[Value]) -> Eff {
    let crates: IndexMap<Id, CrateRec> = base.crates.iter().map(|(k, c)| (k.clone(), CrateRec { status: Status::default(), ..c.clone() })).collect();
    let max_order = crates.values().map(|c| c.order).fold(0.0, f64::max);
    let mut run = Run {
        base,
        crates,
        members: base.members.clone(),
        removed: HashMap::new(),
        rejected: HashSet::new(),
        relocated: IndexMap::new(),
        imports: IndexMap::new(),
        tags: HashMap::new(),
        colors: HashMap::new(),
        cues: HashMap::new(),
        grids: HashMap::new(),
        serato_paths: None,
        max_order,
    };
    let mut issues = Vec::new();
    let mut step_names = HashMap::new();
    for (ci, ch) in changes.iter().enumerate() {
        let change_id = value_text(ch.get("id"));
        for (oi, op) in ch.get("ops").and_then(Value::as_array).map(Vec::as_slice).unwrap_or(&[]).iter().enumerate() {
            step_names.insert((ci, oi), run.record_names(op));
            if let Err(message) = run.apply(read_op(op)) {
                issues.push(Issue { change_id: change_id.clone(), change: ci, op: oi, message });
            }
        }
    }

    let mut children: HashMap<Id, Vec<Id>> = HashMap::new();
    for c in run.crates.values() {
        children.entry(c.parent.clone()).or_default().push(c.id.clone());
    }
    for list in children.values_mut() {
        list.sort_by(|a, b| run.crates[a].order.total_cmp(&run.crates[b].order));
    }
    let mut crates_of: HashMap<i64, Vec<Id>> = HashMap::new();
    for (c, list) in &run.members {
        for a in list {
            crates_of.entry(*a).or_default().push(c.clone());
        }
    }
    let mut paths = HashMap::new();
    for id in run.crates.keys() {
        let mut parts = Vec::new();
        let mut cur = run.crates.get(id);
        while let Some(c) = cur {
            parts.push(c.name.as_str());
            if c.parent == base.root_id {
                break;
            }
            cur = run.crates.get(&c.parent);
        }
        parts.reverse();
        paths.insert(id.clone(), parts.join(PATH_SEP));
    }
    Eff {
        root_id: base.root_id.clone(),
        crates: run.crates,
        members: run.members,
        children,
        crates_of,
        removed_tracks: run.removed,
        rejected_tracks: run.rejected,
        relocated: run.relocated,
        imports: run.imports,
        tags: run.tags,
        colors: run.colors,
        cues: run.cues,
        grids: run.grids,
        issues,
        step_names,
        paths,
    }
}
