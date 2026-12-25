//! The plan summary (planSummary.js): staged ops grouped by what they do ("Inbox › 0425 → 12 songs
//! into Future House"), each group listing items (a song, a duplicate merge, a crate edit) that can
//! be undone alone. Ops are referred to by (change index, op index).

use super::grid::grid_from_value;
use super::plan_text::{cue_text, grid_change_text, reason_text, tag_text};
use super::{Base, Eff, Id, color_key, color_label, value_text};
use crate::i18n::{t, tr, trn};
use indexmap::IndexMap;
use serde_json::Value;
use std::collections::HashSet;

pub type OpRef = (usize, usize);

const STRUCTURE: [&str; 5] = ["createCrate", "renameCrate", "moveCrate", "deleteCrate", "mergeCrate"];

fn ops_of(ch: &Value) -> &[Value] {
    ch["ops"].as_array().map_or(&[], Vec::as_slice)
}

fn ty(op: &Value) -> &str {
    op["type"].as_str().unwrap_or("")
}

fn present(op: &Value, k: &str) -> bool {
    op.get(k).is_some_and(|v| !v.is_null())
}

/// The removal from the source crate staged with an add.
pub fn paired_remove(change: &Value, add: &Value) -> Option<usize> {
    ops_of(change).iter().position(|o| {
        ty(o) == "remove" && o["asset"] == add["asset"] && if present(add, "source") { o["crate"] == add["source"] } else { o["crate"] != add["crate"] }
    })
}

/// Ops that stop making sense once `ops` are undone: everything using a crate they create.
pub fn dependent_ops(changes: &[Value], ops: &[OpRef]) -> Vec<OpRef> {
    let op_at = |r: &OpRef| &changes[r.0]["ops"][r.1];
    let mut created: HashSet<String> = ops.iter().map(op_at).filter(|o| ty(o) == "createCrate").map(|o| value_text(o.get("id"))).collect();
    if created.is_empty() {
        return Vec::new();
    }
    loop {
        let mut grew = false;
        for ch in changes {
            for o in ops_of(ch) {
                let id = value_text(o.get("id"));
                if ty(o) == "createCrate" && created.contains(&value_text(o.get("parent"))) && !created.contains(&id) {
                    created.insert(id);
                    grew = true;
                }
            }
        }
        if !grew {
            break;
        }
    }
    let uses = |o: &Value| {
        let refs = [
            o.get("crate"),
            o.get("parent"),
            o.get("into"),
            if ty(o) == "mergeCrate" { o.get("from") } else { None },
            if ty(o) == "createCrate" { o.get("id") } else { None },
        ];
        refs.into_iter().flatten().any(|r| !r.is_null() && created.contains(&value_text(Some(r))))
    };
    let mut out: Vec<OpRef> = Vec::new();
    for (ci, ch) in changes.iter().enumerate() {
        for (oi, o) in ops_of(ch).iter().enumerate() {
            if ops.contains(&(ci, oi)) || !uses(o) {
                continue;
            }
            if !out.contains(&(ci, oi)) {
                out.push((ci, oi));
            }
            if ty(o) == "add"
                && let Some(p) = paired_remove(ch, o)
                && !ops.contains(&(ci, p))
                && !out.contains(&(ci, p))
            {
                out.push((ci, p));
            }
        }
    }
    out
}

#[derive(Clone, Debug, PartialEq)]
pub enum Kind {
    Dupes,
    Missing,
    Add,
    Remove,
    Reject,
    RemoveTrack,
    Relocate,
    Genre,
    Comment,
    Color,
    Cues,
    Grids,
    Import,
    Structure(String),
    Other,
}

pub struct Item {
    pub key: String,
    pub at: i64,
    pub ops: Vec<OpRef>,
    pub asset: Option<i64>,
    pub moved_out: bool,
    pub reason: String,
    pub field: String,
    pub text: String,
    pub issue: Option<String>,
}

pub struct Group {
    pub key: String,
    pub kind: Kind,
    pub from: Option<Value>,
    pub to: Option<Value>,
    pub crate_id: Option<Value>,
    pub title: String,
    pub meta: String,
    pub at: i64,
    pub items: Vec<Item>,
    pub issues: usize,
}

struct Building {
    kind: Kind,
    from: Option<Value>,
    to: Option<Value>,
    crate_id: Option<Value>,
    items: IndexMap<String, Item>,
    at: i64,
}

pub struct Ctx<'a> {
    pub changes: &'a [Value],
    pub base: &'a Base,
    pub eff: &'a Eff,
    pub skip: &'a HashSet<Id>,
    pub track_label: &'a dyn Fn(i64) -> String,
    pub op_text: &'a dyn Fn(usize, usize) -> String,
}

fn new_item(key: String, at: i64, ops: Vec<OpRef>) -> Item {
    Item { key, at, ops, asset: None, moved_out: false, reason: String::new(), field: String::new(), text: String::new(), issue: None }
}

pub fn summarize_plan(c: &Ctx) -> Vec<Group> {
    let issue_of = |r: &OpRef| c.eff.issues.iter().find(|i| i.change == r.0 && i.op == r.1).map(|i| i.message.clone());
    let mut groups: IndexMap<String, Building> = IndexMap::new();
    let add_item = |groups: &mut IndexMap<String, Building>, gkey: String, kind: Kind, extra: (Option<Value>, Option<Value>, Option<Value>), item: Item| {
        let g = groups.entry(gkey).or_insert_with(|| Building { kind, from: extra.0, to: extra.1, crate_id: extra.2, items: IndexMap::new(), at: 0 });
        g.at = g.at.max(item.at);
        match g.items.get_mut(&item.key) {
            Some(existing) => {
                existing.ops.extend(item.ops);
                existing.at = existing.at.max(item.at);
            }
            None => {
                g.items.insert(item.key.clone(), item);
            }
        }
    };
    let guess_source = |asset: i64| -> Option<Value> {
        let own: Vec<&Id> = c.base.base_crates_of.get(&asset).into_iter().flatten().filter(|id| c.skip.contains(id)).collect();
        (own.len() == 1).then(|| own[0].to_value())
    };
    let none = (None, None, None);
    for (ci, ch) in c.changes.iter().enumerate() {
        let at = ch["at"].as_i64().unwrap_or(0);
        let ops = ops_of(ch);
        let mut used: HashSet<usize> = HashSet::new();
        for (oi, op) in ops.iter().enumerate() {
            if present(op, "group") {
                add_item(&mut groups, "dupes".into(), Kind::Dupes, none.clone(), new_item(format!("dupe:{}", value_text(op.get("group"))), at, vec![(ci, oi)]));
                used.insert(oi);
            } else if present(op, "missing") {
                let mut it = new_item(format!("missing:{}", value_text(op.get("missing"))), at, vec![(ci, oi)]);
                it.asset = op["missing"].as_i64();
                add_item(&mut groups, "missing".into(), Kind::Missing, none.clone(), it);
                used.insert(oi);
            }
        }
        for (oi, op) in ops.iter().enumerate() {
            if used.contains(&oi) || ty(op) != "add" {
                continue;
            }
            let pair = paired_remove(ch, op);
            let from = op.get("source").filter(|v| !v.is_null()).cloned().or_else(|| pair.map(|p| ops[p]["crate"].clone())).or_else(|| op["asset"].as_i64().and_then(guess_source));
            let mut refs = vec![(ci, oi)];
            if let Some(p) = pair.filter(|p| !used.contains(p)) {
                refs.push((ci, p));
                used.insert(p);
            }
            used.insert(oi);
            let gkey = format!("add:{}>{}", from.as_ref().map_or(String::new(), |f| value_text(Some(f))), value_text(op.get("crate")));
            let mut it = new_item(format!("add:{}:{}:{}", value_text(ch.get("id")), value_text(op.get("crate")), value_text(op.get("asset"))), at, refs.clone());
            it.asset = op["asset"].as_i64();
            it.moved_out = refs.len() > 1;
            add_item(&mut groups, gkey, Kind::Add, (from, Some(op["crate"].clone()), None), it);
        }
        for (oi, op) in ops.iter().enumerate() {
            if used.contains(&oi) {
                continue;
            }
            let key = format!("{}:{oi}", value_text(ch.get("id")));
            let asset = op["asset"].as_i64();
            let r = vec![(ci, oi)];
            let item = |k: String| {
                let mut it = new_item(k, at, r.clone());
                it.asset = asset;
                it
            };
            match ty(op) {
                "remove" => add_item(&mut groups, format!("remove:{}", value_text(op.get("crate"))), Kind::Remove, (None, None, Some(op["crate"].clone())), item(key)),
                "removeTrack" => {
                    let del = op["deleteFile"].as_bool() == Some(true);
                    let mut it = item(key);
                    it.reason = value_text(op.get("reason"));
                    let (g, k) = if del { ("reject", Kind::Reject) } else { ("removeTrack", Kind::RemoveTrack) };
                    add_item(&mut groups, g.into(), k, none.clone(), it);
                }
                "relocate" => add_item(&mut groups, "relocate".into(), Kind::Relocate, none.clone(), item(key)),
                "setTag" => {
                    let field = value_text(op.get("field"));
                    let mut it = item(format!("tag:{field}:{}", value_text(op.get("asset"))));
                    it.field = field.clone();
                    add_item(&mut groups, format!("tag:{field}"), if field == "genre" { Kind::Genre } else { Kind::Comment }, none.clone(), it);
                }
                "setColor" => add_item(&mut groups, "color".into(), Kind::Color, none.clone(), item(format!("color:{}", value_text(op.get("asset"))))),
                "setCue" => add_item(&mut groups, "cues".into(), Kind::Cues, none.clone(), item(format!("cues:{}", value_text(op.get("asset"))))),
                "setGrid" => add_item(&mut groups, "grids".into(), Kind::Grids, none.clone(), item(format!("grid:{}", value_text(op.get("asset"))))),
                "importTrack" => {
                    let cr = op.get("crate").filter(|v| !v.is_null()).cloned();
                    add_item(&mut groups, format!("import:{}", cr.as_ref().map_or(String::new(), |v| value_text(Some(v)))), Kind::Import, (None, None, cr), item(key));
                }
                t if STRUCTURE.contains(&t) => {
                    let kind = if t == "moveCrate" && op["reorder"].as_bool() == Some(true) { "reorderCrate".to_string() } else { t.to_string() };
                    add_item(&mut groups, kind.clone(), Kind::Structure(kind), none.clone(), item(key));
                }
                _ => add_item(&mut groups, "other".into(), Kind::Other, none.clone(), item(key)),
            }
        }
    }

    let mut out = Vec::new();
    for (key, g) in groups {
        let mut g = g;
        let mut items: Vec<Item> = std::mem::take(&mut g.items).into_values().collect();
        items.sort_by(|a, b| b.at.cmp(&a.at));
        for it in &mut items {
            it.text = item_text(c, &g.kind, it);
            it.issue = it.ops.iter().find_map(issue_of);
        }
        let (title, meta) = group_title(c, &g, &items);
        let issues = items.iter().filter(|i| i.issue.is_some()).count();
        out.push(Group { key, kind: g.kind, from: g.from, to: g.to, crate_id: g.crate_id, title, meta, at: g.at, items, issues });
    }
    out.sort_by(|a, b| b.at.cmp(&a.at));
    out
}

fn op<'a>(c: &'a Ctx, r: &OpRef) -> &'a Value {
    &c.changes[r.0]["ops"][r.1]
}

fn tag_change(c: &Ctx, it: &Item) -> (String, String) {
    let last = op(c, it.ops.last().unwrap());
    let asset = it.asset.unwrap_or(-1);
    let to = c.eff.tags.get(&asset).and_then(|e| e.get(&it.field)).cloned().unwrap_or_else(|| value_text(last.get("value")));
    let from = match c.base.tracks.get(&asset) {
        Some(t) => t.tag(&it.field).to_string(),
        None => value_text(op(c, &it.ops[0]).get("was")),
    };
    (from, to)
}

fn color_change(c: &Ctx, it: &Item) -> (Option<u32>, Option<u32>) {
    let asset = it.asset.unwrap_or(-1);
    let to = match c.eff.colors.get(&asset) {
        Some(v) => *v,
        None => op(c, it.ops.last().unwrap())["value"].as_u64().map(|v| v as u32),
    };
    let from = match c.base.tracks.get(&asset) {
        Some(t) => t.color,
        None => op(c, &it.ops[0])["was"].as_u64().map(|v| v as u32),
    };
    (from, to)
}

fn item_text(c: &Ctx, kind: &Kind, it: &Item) -> String {
    let label = |id: Option<i64>| id.map_or("?".to_string(), |i| (c.track_label)(i));
    match kind {
        Kind::Grids => {
            let asset = it.asset.unwrap_or(-1);
            let now = c.eff.grids.get(&asset).cloned().or_else(|| grid_from_value(&op(c, it.ops.last().unwrap())["value"])).unwrap_or_default();
            let was = grid_from_value(&op(c, &it.ops[0])["was"]).unwrap_or_default();
            tr("summary.gridOf", &[("track", &label(it.asset)), ("move", &grid_change_text(&now, &was))])
        }
        Kind::Cues => {
            let mut by_slot: Vec<(i64, Value)> = Vec::new();
            for r in &it.ops {
                let o = op(c, r);
                let slot = o["slot"].as_i64().unwrap_or(0);
                if !by_slot.iter().any(|(s, _)| *s == slot) {
                    by_slot.push((slot, o["was"].clone()));
                }
            }
            by_slot.sort_by_key(|x| x.0);
            let after = c.eff.cues.get(&it.asset.unwrap_or(-1));
            let parts: Vec<String> = by_slot
                .iter()
                .map(|(slot, from)| {
                    let to = match after.and_then(|a| a.get(&(*slot as usize))) {
                        Some(v) => v.as_ref().map_or(Value::Null, |c| c.to_value()),
                        None => it.ops.iter().rev().map(|r| op(c, r)).find(|o| o["slot"].as_i64() == Some(*slot)).map_or(Value::Null, |o| o["value"].clone()),
                    };
                    let same = match (from.is_null(), to.is_null()) {
                        (true, true) => true,
                        (false, false) => from["ms"] == to["ms"] && from["color"] == to["color"] && value_text(from.get("name")) == value_text(to.get("name")),
                        _ => false,
                    };
                    if same {
                        tr("summary.cueBack", &[("slot", &(slot + 1))])
                    } else {
                        tr("summary.cueChange", &[("slot", &(slot + 1)), ("to", &cue_text(Some(&to)))])
                    }
                })
                .collect();
            tr("summary.cuesOf", &[("track", &label(it.asset)), ("changes", &parts.join(" · "))])
        }
        Kind::Color => {
            let (from, to) = color_change(c, it);
            if color_key(from) == color_key(to) {
                tr("summary.tagBack", &[("track", &label(it.asset)), ("value", &color_label(to))])
            } else {
                tr("summary.tagChange", &[("track", &label(it.asset)), ("from", &color_label(from)), ("to", &color_label(to))])
            }
        }
        Kind::Genre | Kind::Comment => {
            let (from, to) = tag_change(c, it);
            if from == to {
                tr("summary.tagBack", &[("track", &label(it.asset)), ("value", &tag_text(&to))])
            } else {
                tr("summary.tagChange", &[("track", &label(it.asset)), ("from", &tag_text(&from)), ("to", &tag_text(&to))])
            }
        }
        Kind::Add | Kind::Remove => label(it.asset),
        Kind::Reject | Kind::RemoveTrack => {
            if it.reason.is_empty() {
                label(it.asset)
            } else {
                tr("summary.trackReason", &[("track", &label(it.asset)), ("reason", &reason_text(&it.reason))])
            }
        }
        Kind::Dupes => {
            let ops: Vec<&Value> = it.ops.iter().map(|r| op(c, r)).collect();
            let keeper = ops.iter().find_map(|o| o["keeper"].as_i64());
            let removed: Vec<&&Value> = ops.iter().filter(|o| ty(o) == "removeTrack").collect();
            let trashed = removed.iter().filter(|o| o["deleteFile"].as_bool() == Some(true)).count();
            let cues = ops.iter().filter(|o| ty(o) == "setCue").count();
            let mut text = trn(removed.len() as i64, "summary.keepCopy", &[("keeper", &label(keeper))]);
            if trashed > 0 {
                text.push_str(&trn(trashed as i64, "summary.filesToTrash", &[]));
            }
            if cues > 0 {
                text.push_str(&trn(cues as i64, "summary.cuesCarried", &[]));
            }
            text
        }
        Kind::Import => {
            let p = value_text(op(c, &it.ops[0]).get("path"));
            p.rsplit('/').next().unwrap_or(&p).to_string()
        }
        Kind::Missing => match it.ops.iter().map(|r| op(c, r)).find(|o| ty(o) == "relocate") {
            Some(r) => tr("summary.trackRelocated", &[("track", &label(it.asset)), ("path", &value_text(r.get("path")))]),
            None => tr("summary.trackMerged", &[("track", &label(it.asset))]),
        },
        _ => it.ops.iter().map(|r| (c.op_text)(r.0, r.1)).collect::<Vec<_>>().join(" · "),
    }
}

fn path_of(c: &Ctx, v: &Option<Value>) -> String {
    v.as_ref().and_then(Id::from_value).map_or(String::new(), |id| c.eff.path_of(&id))
}

fn top_counts(values: Vec<String>) -> (String, usize) {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for v in values {
        match counts.iter_mut().find(|(k, _)| *k == v) {
            Some(e) => e.1 += 1,
            None => counts.push((v, 1)),
        }
    }
    counts.sort_by(|a, b| b.1.cmp(&a.1));
    let shown = counts.iter().take(3).map(|(v, k)| format!("{v} {k}")).collect::<Vec<_>>().join(" · ");
    (shown, counts.len().saturating_sub(3))
}

fn group_title(c: &Ctx, g: &Building, items: &[Item]) -> (String, String) {
    let n = items.len() as i64;
    match &g.kind {
        Kind::Add => {
            let moved = items.iter().filter(|i| i.moved_out).count() as i64;
            let title = if g.from.is_some() {
                trn(n, "summary.sortedInto", &[("from", &path_of(c, &g.from)), ("to", &path_of(c, &g.to))])
            } else {
                trn(n, "summary.addedTo", &[("to", &path_of(c, &g.to))])
            };
            let meta = if moved == 0 { String::new() } else if moved == n { t("summary.leftSource") } else { trn(moved, "summary.leftSourceCount", &[]) };
            (title, meta)
        }
        Kind::Remove => (trn(n, "summary.removedFrom", &[("crate", &path_of(c, &g.crate_id))]), String::new()),
        Kind::Reject => (trn(n, "summary.rejected", &[]), String::new()),
        Kind::RemoveTrack => (trn(n, "summary.removedFromLibrary", &[]), String::new()),
        Kind::Dupes => (trn(n, "summary.duplicatesMerged", &[]), String::new()),
        Kind::Missing => (trn(n, "summary.missingFixed", &[]), String::new()),
        Kind::Relocate => (trn(n, "summary.relocatedFiles", &[]), String::new()),
        Kind::Genre => {
            let (shown, more) = top_counts(items.iter().map(|it| tag_text(&tag_change(c, it).1)).collect());
            let more = if more > 0 { trn(more as i64, "summary.moreValues", &[]) } else { String::new() };
            (trn(n, "summary.genresChanged", &[]), format!("→ {shown}{more}"))
        }
        Kind::Color => {
            let (shown, more) = top_counts(items.iter().map(|it| color_label(color_change(c, it).1)).collect());
            let more = if more > 0 { trn(more as i64, "summary.moreValues", &[]) } else { String::new() };
            (trn(n, "summary.colorsChanged", &[]), format!("→ {shown}{more}"))
        }
        Kind::Cues => (trn(n, "summary.cuesChanged", &[]), t("summary.cuesNote")),
        Kind::Grids => (trn(n, "summary.gridsChanged", &[]), t("summary.cuesNote")),
        Kind::Comment => {
            let cleared = items.iter().filter(|it| tag_change(c, it).1.is_empty()).count() as i64;
            (trn(n, "summary.commentsChanged", &[]), if cleared > 0 { trn(cleared, "summary.commentsCleared", &[]) } else { String::new() })
        }
        Kind::Import => {
            let into = g.crate_id.as_ref().and_then(Id::from_value).filter(|id| c.eff.crates.contains_key(id));
            let title = match into {
                Some(id) => trn(n, "summary.importInto", &[("crate", &c.eff.path_of(&id))]),
                None => trn(n, "summary.importLibrary", &[]),
            };
            (title, t("summary.importNote"))
        }
        Kind::Structure(k) => {
            if n == 1 {
                return (items[0].text.clone(), String::new());
            }
            let key = match k.as_str() {
                "createCrate" => "summary.cratesCreated",
                "renameCrate" => "summary.cratesRenamed",
                "moveCrate" => "summary.cratesMoved",
                "reorderCrate" => "summary.cratesReordered",
                "deleteCrate" => "summary.cratesDeleted",
                "mergeCrate" => "summary.cratesMerged",
                _ => "summary.otherActions",
            };
            (trn(n, key, &[]), String::new())
        }
        Kind::Other => {
            if n == 1 {
                (items[0].text.clone(), String::new())
            } else {
                (trn(n, "summary.otherActions", &[]), String::new())
            }
        }
    }
}
