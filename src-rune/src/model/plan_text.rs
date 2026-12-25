//! Text for the plan, made when it is shown (planText.js): the plan stores only data (op types, ids,
//! names typed, i18n keys with parameters), so it reads in the current language and with the
//! current crate names. Older plans' ready-made text (change.label, op.text) shows only where the
//! data to rebuild it is missing.

use super::apply::StepNames;
use super::grid::{Marker, grid_from_value, grid_shift_ms};
use super::{Base, Eff, Id, PATH_SEP, clean_tag, color_label, cue_time, value_text};
use crate::i18n::{self, t, tr, trn};
use serde_json::Value;

/// What naming things needs: the library after the plan, the plan's changes, and a song's quality
/// label now.
pub struct Ctx<'a> {
    pub base: &'a Base,
    pub eff: &'a Eff,
    pub changes: &'a [Value],
    pub quality: &'a dyn Fn(i64) -> Option<String>,
}

fn find_op<'a>(ctx: &Ctx<'a>, pred: impl Fn(&Value) -> bool) -> Option<&'a Value> {
    ctx.changes.iter().flat_map(|c| c.get("ops").and_then(Value::as_array).into_iter().flatten()).find(|o| pred(o))
}

fn ty(op: &Value) -> &str {
    op.get("type").and_then(Value::as_str).unwrap_or("")
}

fn file_name(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// "Artist – Title", or the file name of a song the plan adds.
pub fn track_name(ctx: &Ctx, id: &Value) -> String {
    if let Some(n) = id.as_i64()
        && let Some(t) = ctx.base.tracks.get(&n)
    {
        return if t.artist.is_empty() { t.name().to_string() } else { format!("{} – {}", t.artist, t.name()) };
    }
    match find_op(ctx, |o| ty(o) == "importTrack" && o.get("id") == Some(id)) {
        Some(imp) => file_name(&value_text(imp.get("path"))).to_string(),
        None => format!("#{}", value_text(Some(id))),
    }
}

/// A crate's full path now; one the plan deletes or merges keeps its last known path.
pub fn crate_name(ctx: &Ctx, id: &Value) -> String {
    let Some(cid) = Id::from_value(id) else { return format!("#{}", value_text(Some(id))) };
    if ctx.eff.crates.contains_key(&cid) {
        return ctx.eff.path_of(&cid);
    }
    if ctx.base.crates.contains_key(&cid) {
        let mut parts = Vec::new();
        let mut cur = ctx.base.crates.get(&cid);
        while let Some(c) = cur {
            parts.push(c.name.clone());
            cur = if c.parent == ctx.base.root_id { None } else { ctx.base.crates.get(&c.parent) };
        }
        parts.reverse();
        return parts.join(PATH_SEP);
    }
    find_op(ctx, |o| ty(o) == "createCrate" && o.get("id").and_then(Id::from_value).as_ref() == Some(&cid))
        .map(|o| value_text(o.get("name")))
        .unwrap_or_else(|| format!("#{cid}"))
}

pub fn crate_own_name(ctx: &Ctx, id: &Value) -> String {
    let Some(cid) = Id::from_value(id) else { return format!("#{}", value_text(Some(id))) };
    if let Some(c) = ctx.eff.crates.get(&cid).or_else(|| ctx.base.crates.get(&cid)) {
        return c.name.clone();
    }
    find_op(ctx, |o| ty(o) == "createCrate" && o.get("id").and_then(Id::from_value).as_ref() == Some(&cid))
        .map(|o| value_text(o.get("name")))
        .unwrap_or_else(|| format!("#{cid}"))
}

/// A removal reason: an i18n key, or text saved by an older version.
pub fn reason_text(reason: &str) -> String {
    if i18n::has(reason) { t(reason) } else { reason.to_string() }
}

fn render(ctx: &Ctx, part: &Value) -> String {
    let key = value_text(part.get("key"));
    let mut owned: Vec<(String, String)> = Vec::new();
    if let Some(params) = part.get("params").and_then(Value::as_object) {
        for (name, v) in params {
            let text = if let Some(q) = v.get("quality") {
                q.as_i64().and_then(|id| (ctx.quality)(id)).unwrap_or_else(|| value_text(v.get("label")))
            } else if let Some(c) = v.as_object().and_then(|o| o.get("color")) {
                color_label(c.as_u64().map(|x| x as u32))
            } else {
                value_text(Some(v))
            };
            owned.push((name.clone(), text));
        }
    }
    let args: Vec<(&str, &dyn std::fmt::Display)> = owned.iter().map(|(k, v)| (k.as_str(), v as &dyn std::fmt::Display)).collect();
    match part.get("n").and_then(Value::as_f64) {
        Some(n) => trn(n as i64, &key, &args),
        None => tr(&key, &args),
    }
}

/// The title of a change: { key, n?, params?, extra? } from Store::commit, { fromOp: true }, or an
/// older plan's ready-made text.
pub fn change_title(ctx: &Ctx, ci: usize) -> String {
    let change = &ctx.changes[ci];
    let Some(title) = change.get("title").filter(|t| !t.is_null()) else { return value_text(change.get("label")) };
    if title.get("fromOp").and_then(Value::as_bool) == Some(true) {
        return match change.get("ops").and_then(|o| o.get(0)) {
            Some(op) => op_text(ctx, op, ctx.eff.step_names.get(&(ci, 0))),
            None => String::new(),
        };
    }
    let mut out = render(ctx, title);
    for extra in title.get("extra").and_then(Value::as_array).into_iter().flatten() {
        out.push_str(&render(ctx, extra));
    }
    out
}

/// What one op does. `at`: the crate names as they were at that step (Eff::step_names).
pub fn op_text(ctx: &Ctx, op: &Value, at: Option<&StepNames>) -> String {
    let none = StepNames::default();
    let at = at.unwrap_or(&none);
    let get = |k: &str| op.get(k).cloned().unwrap_or(Value::Null);
    let path = |recorded: &Option<Option<String>>, k: &str| recorded.clone().flatten().unwrap_or_else(|| crate_name(ctx, &get(k)));
    let track = |k: &str| track_name(ctx, &get(k));
    let root = ctx.eff.root_id.to_value();
    let is_root = |k: &str| Id::from_value(&get(k)).map(|i| i.to_value()) == Some(root.clone());
    match ty(op) {
        "add" => tr("op.addToCrate", &[("crate", &path(&at.crate_path, "crate")), ("track", &track("asset"))]),
        "remove" => tr("op.removeFromCrate", &[("crate", &path(&at.crate_path, "crate")), ("track", &track("asset"))]),
        "createCrate" => {
            let name = value_text(op.get("name"));
            if is_root("parent") {
                tr("op.createCrateTop", &[("name", &name)])
            } else {
                tr("op.createCrateUnder", &[("name", &name), ("parent", &path(&at.parent, "parent"))])
            }
        }
        "renameCrate" => {
            let from = op.get("from").filter(|f| !f.is_null()).map(|f| value_text(Some(f))).or_else(|| at.name.clone().flatten());
            match from {
                None if op.get("text").is_some() => value_text(op.get("text")),
                from => tr("op.renameCrate", &[("crate", &from.unwrap_or_else(|| crate_name(ctx, &get("crate")))), ("name", &value_text(op.get("name")))]),
            }
        }
        "moveCrate" => {
            let moved = at.crate_path.clone().flatten().unwrap_or_else(|| crate_own_name(ctx, &get("crate")));
            if op.get("before").is_none() {
                return if is_root("parent") {
                    tr("op.moveCrateTop", &[("crate", &moved)])
                } else {
                    tr("op.moveCrateUnder", &[("crate", &moved), ("parent", &path(&at.parent, "parent"))])
                };
            }
            let level = if is_root("parent") { t("store.levelTop") } else { tr("store.levelCrate", &[("name", &path(&at.parent, "parent"))]) };
            let before = op.get("before").filter(|b| !b.is_null()).map(|b| at.before.clone().flatten().unwrap_or_else(|| crate_own_name(ctx, b)));
            let reorder = op.get("reorder").and_then(Value::as_bool).unwrap_or(false);
            match (reorder, before) {
                (true, Some(b)) => tr("op.reorderBefore", &[("crate", &moved), ("before", &b)]),
                (true, None) => tr("op.reorderEnd", &[("crate", &moved), ("level", &level)]),
                (false, Some(b)) => tr("op.moveBefore", &[("crate", &moved), ("level", &level), ("before", &b)]),
                (false, None) => tr("op.moveEnd", &[("crate", &moved), ("level", &level)]),
            }
        }
        "deleteCrate" => tr("op.deleteCrate", &[("crate", &path(&at.crate_path, "crate"))]),
        "mergeCrate" => tr("op.mergeCrate", &[("from", &path(&at.from, "from")), ("into", &path(&at.into, "into"))]),
        "removeTrack" => {
            let delete = op.get("deleteFile").and_then(Value::as_bool).unwrap_or(false);
            let reason = value_text(op.get("reason"));
            if delete && reason == "common.reject" {
                return tr("op.rejectTrack", &[("track", &track("asset"))]);
            }
            let main = if delete { tr("op.removeAndTrash", &[("track", &track("asset"))]) } else { tr("op.removeTrack", &[("track", &track("asset"))]) };
            let r = reason_text(&reason);
            if r.is_empty() { main } else { format!("{main}{}", tr("sep.reason", &[("reason", &r)])) }
        }
        "relocate" => tr("op.relocate", &[("track", &track("asset")), ("path", &value_text(op.get("path")))]),
        "setTag" => {
            let key = if value_text(op.get("field")) == "genre" { "op.setGenre" } else { "op.setComment" };
            tr(key, &[("track", &track("asset")), ("from", &tag_text(&value_text(op.get("was")))), ("to", &tag_text(&value_text(op.get("value"))))])
        }
        "setColor" => {
            let c = |k: &str| op.get(k).and_then(Value::as_u64).map(|v| v as u32);
            tr("op.setColor", &[("track", &track("asset")), ("from", &color_label(c("was"))), ("to", &color_label(c("value")))])
        }
        "setCue" => {
            let slot = op.get("slot").and_then(Value::as_i64).unwrap_or(0) + 1;
            tr("op.setCue", &[("slot", &slot), ("track", &track("asset")), ("from", &cue_text(op.get("was"))), ("to", &cue_text(op.get("value")))])
        }
        "setGrid" => {
            let g = grid_from_value(&get("value")).unwrap_or_default();
            let w = grid_from_value(&get("was")).unwrap_or_default();
            tr("op.setGrid", &[("track", &track("asset")), ("move", &grid_change_text(&g, &w))])
        }
        "importTrack" => {
            let file = file_name(&value_text(op.get("path"))).to_string();
            if op.get("crate").is_none_or(Value::is_null) {
                tr("op.import", &[("file", &file)])
            } else {
                let c = at.crate_path.clone().flatten().or_else(|| op.get("crateName").filter(|v| !v.is_null()).map(|v| value_text(Some(v)))).unwrap_or_else(|| crate_name(ctx, &get("crate")));
                tr("op.importInto", &[("file", &file), ("crate", &c)])
            }
        }
        other => op.get("text").map(|t| value_text(Some(t))).unwrap_or_else(|| other.to_string()),
    }
}

/// "1:23.4", with its name ("1:23.4 Drop"), or "(none)".
pub fn cue_text(cue: Option<&Value>) -> String {
    let Some(cue) = cue.filter(|c| !c.is_null()) else { return t("cues.none") };
    let time = cue_time(cue.get("ms").and_then(Value::as_i64).unwrap_or(0));
    let name = value_text(cue.get("name"));
    if name.is_empty() { time } else { tr("cues.named", &[("time", &time), ("name", &name)]) }
}

/// How a beatgrid changes: how far it moves, or how many markers it has or moved.
pub fn grid_change_text(grid: &[Marker], was: &[Marker]) -> String {
    if let Some(ms) = grid_shift_ms(Some(grid), Some(was)) {
        return grid_move_text(ms);
    }
    if grid.len() != was.len() {
        return tr("grid.markersCount", &[("from", &was.len()), ("to", &grid.len())]);
    }
    let moved = grid
        .iter()
        .zip(was)
        .enumerate()
        .filter(|(i, (m, w))| m.pos as f32 != w.pos as f32 || (*i < grid.len() - 1 && m.beats != w.beats))
        .count();
    let (a, b) = (was.last().and_then(|m| m.bpm).unwrap_or(0.0), grid.last().and_then(|m| m.bpm).unwrap_or(0.0));
    let tempo = (a as f32 != b as f32).then(|| tr("grid.tempoChange", &[("from", &format!("{a:.2}")), ("to", &format!("{b:.2}"))]));
    match tempo {
        Some(t) if moved == 0 => t,
        Some(tp) => format!("{}{}{tp}", trn(moved as i64, "grid.markersMoved", &[]), t("sep.semicolon")),
        None => trn(moved as i64, "grid.markersMoved", &[]),
    }
}

/// "12.0 ms later", "1.250 s earlier", or "as before".
pub fn grid_move_text(ms: f64) -> String {
    if ms == 0.0 {
        return t("grid.moveNone");
    }
    let size = if ms.abs() >= 1000.0 {
        tr("grid.seconds", &[("s", &format!("{:.3}", ms.abs() / 1000.0))])
    } else {
        tr("grid.ms", &[("ms", &format!("{:.1}", ms.abs()))])
    };
    tr(if ms > 0.0 { "grid.moveLater" } else { "grid.moveEarlier" }, &[("size", &size)])
}

/// A genre or comment in quotes, or "(none)".
pub fn tag_text(value: &str) -> String {
    let v = clean_tag(value);
    if v.is_empty() { t("tags.none") } else { tr("tags.quoted", &[("value", &v)]) }
}
