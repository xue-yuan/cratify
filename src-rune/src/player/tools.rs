//! The waveform's tools (waveform.js 725–923, cuePads.js menus): SNAP and GRID at the zoomed view's
//! top right; with GRID on, a toolbar moves the beatgrid (a ms at a time, the first beat at the
//! playhead, the tempo typed) and its bar markers (picked, dragged, added, removed); the hot cue
//! menus (play from, set or move here, rename, colour, revert, remove).

use super::{Overlay, State, cue_ms_at, overlay, play_from};
use crate::i18n::{t, tr, trn};
use crate::model::grid::{Marker, grid_bpm, grid_shift_ms, grid_stretch, move_grid_marker, nearest_beat};
use crate::model::{CUE_DEFAULT_COLORS, CUE_SLOTS, Cue, cue_time};
use crate::modal::{self, PromptFor};
use crate::theme::{self, Theme};
use rune::{Align, Color, Cursor, Drag, El, Phase, Key, KeyEvent, PointerEvent, PointerPress, PopupItem, PopupMenu, TextEdit, TextStyle, Tx, el, row, text, text_input};

const NUDGE_MS: f64 = 1.0;
const NUDGE_BIG_MS: f64 = 10.0;

/// The bar marker GRID's tools move (song, index, markers then), or the whole grid.
fn picked(s: &State, ov: &Overlay) -> Option<usize> {
    s.player.picked.filter(|(song, _, n)| *song == ov.id && *n == ov.grid.len()).map(|p| p.1)
}

fn pick(s: &mut State, song: i64, i: Option<usize>) {
    let n = s.store.as_ref().and_then(|st| st.grid_of(song)).map_or(0, |g| g.len());
    s.player.picked = i.filter(|i| *i < n).map(|i| (song, i, n));
}

fn grid_editable(s: &State, ov: &Overlay) -> bool {
    !ov.grid.is_empty() && s.store.as_ref().is_some_and(|st| st.grid_blocked(ov.id).is_none())
}

/// Where the first beat would be for a spot heard at `sec` (player's time): there, or on the nearest
/// beat while snapping (no beat moves then).
fn first_beat_at(s: &State, ov: &Overlay, sec: f64) -> f64 {
    let t = sec + ov.shift;
    if s.player.snap { nearest_beat(t, Some(&serato_grid(ov))).unwrap_or(t) } else { t }
}

/// The overlay's grid in Serato's time.
fn serato_grid(ov: &Overlay) -> Vec<Marker> {
    crate::model::grid::shift_grid(&ov.grid, ov.shift)
}

fn add_marker(s: &mut State, ov: &Overlay, sec: f64) {
    let at = s.store.as_mut().and_then(|st| st.add_grid_marker(ov.id, sec + ov.shift));
    if let Some(i) = at {
        pick(s, ov.id, Some(i));
    }
}

fn nudge(s: &mut State, ov: &Overlay, ms: f64) {
    let i = picked(s, ov);
    let Some(st) = &mut s.store else { return };
    let r = match i {
        Some(i) => st.nudge_grid_marker(ov.id, i, ms),
        None => st.nudge_grid(ov.id, ms),
    };
    if let Some(e) = r {
        st.toast_danger(e);
    }
}

fn step_marker(s: &mut State, ov: &Overlay, dir: i64) {
    let g = &ov.grid;
    let now = s.player.engine.position();
    let i = match picked(s, ov) {
        Some(c) => c as i64 + dir,
        None if dir > 0 => g.iter().position(|m| m.pos > now + 0.001).map_or(-1, |i| i as i64),
        None => g.iter().rposition(|m| m.pos < now - 0.001).map_or(-1, |i| i as i64),
    };
    if i < 0 || i as usize >= g.len() {
        return;
    }
    let i = i as usize;
    pick(s, ov.id, Some(i));
    s.player.engine.seek(g[i].pos.max(0.0));
}

/// ⌥← / ⌥→ (⇧: 10 ms) move the picked bar marker, or the whole beatgrid, while GRID is open.
pub fn grid_key(s: &mut State, e: &KeyEvent) -> bool {
    if !s.player.grid_mode || !s.player.show_wave || !e.mods.alt || e.mods.cmd || e.mods.ctrl {
        return false;
    }
    let dir = match e.key {
        Key::Left => -1.0,
        Key::Right => 1.0,
        _ => return false,
    };
    let Some(ov) = overlay(s).filter(|o| grid_editable(s, o)) else { return false };
    nudge(s, &ov, dir * if e.mods.shift { NUDGE_BIG_MS } else { NUDGE_MS });
    true
}

// ---------- SNAP and GRID ----------

fn mode_button(key: &'static str, label: String, on: bool, enabled: bool, tip: String) -> El {
    let b = el()
        .key(key)
        .px(7.0)
        .h(18.0)
        .radius(4.0)
        .center()
        .fill(if on { Color::srgb(0x4da3ff) } else { Color::BLACK.alpha(0.55) })
        .help(tip)
        .child(text(label).font(TextStyle::new(10.0, 700.0)).color(if on { Color::srgb(0x061423) } else { Color::WHITE.alpha(0.8) }));
    if enabled { b.cursor(Cursor::Pointer) } else { b.opacity(0.45) }
}

/// SNAP and GRID at the zoomed view's top right.
pub fn modes(s: &State, main_w: f32) -> El {
    let ov = overlay(s);
    let song = ov.is_some();
    let snap = s.player.snap;
    row()
        .key("wave-modes")
        .absolute(main_w - 138.0, 20.0)
        .gap(4.0)
        .child({
            let grid = ov.as_ref().is_some_and(|o| !o.grid.is_empty());
            let can = ov.as_ref().is_some_and(|o| o.can_edit) && grid;
            let tip = if !grid && ov.as_ref().is_some_and(|o| o.why.is_none()) { t("cues.noGrid") } else if snap { t("cues.snapOn") } else { t("cues.snapOff") };
            let b = mode_button("mode-snap", t("cues.snapLabel"), snap && grid, can, tip);
            if can {
                b.on_press(|s: &mut State| {
                    s.player.snap = !s.player.snap;
                    let v = s.player.snap;
                    s.prefs.set("cues.snap", serde_json::json!(v));
                })
            } else {
                b
            }
        })
        .child({
            let b = mode_button("mode-grid", t("grid.label"), s.player.grid_mode, song, if !song { t("grid.notSerato") } else if s.player.grid_mode { t("grid.close") } else { t("grid.open") });
            if song {
                b.on_press(|s: &mut State| {
                    s.player.grid_mode = !s.player.grid_mode;
                    s.player.panel.wave_changed();
                })
            } else {
                b
            }
        })
}

// ---------- bar markers on the waveform ----------

/// The bar markers' handles while GRID is on: pressed, a marker is picked; dragged, it moves.
pub fn marker_handles(s: &State, ov: &Overlay, spp: f64) -> Vec<El> {
    if !s.player.grid_mode || !grid_editable(s, ov) {
        return Vec::new();
    }
    let sel = picked(s, ov);
    let id = ov.id;
    ov.grid
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let x = (m.pos / spp) as f32;
            let on = sel == Some(i);
            let color = if on { Color::srgb(0x4cc2ff) } else { Color::srgb(0xff4d4d) };
            el().key(format!("gm{i}"))
                .absolute(x - 6.0, 0.0)
                .size(12.0, super::panel::MAIN_H)
                .cursor(Cursor::ResizeEw)
                .help(tr("grid.marker", &[("i", &(i + 1)), ("n", &ov.grid.len())]))
                .on_drag(move |s: &mut State, d: &mut Drag, _tx: &mut Tx| marker_drag(s, id, i, d))
                .child(el().absolute(5.0, 0.0).size(2.0, super::panel::MAIN_H).fill(color.alpha(if on { 0.95 } else { 0.7 })))
                .child(el().absolute(1.0, 0.0).size(10.0, 8.0).radius(2.0).fill(color))
        })
        .collect()
}

fn marker_drag(s: &mut State, id: i64, i: usize, d: &mut Drag) {
    match d.phase {
        Phase::Down => {
            pick(s, id, Some(i));
            s.player.marker_drag = Some(0.0);
        }
        Phase::Move => s.player.marker_drag = Some(d.dx as f64),
        Phase::Up => {
            let dx = s.player.marker_drag.take().unwrap_or(0.0);
            if d.cancelled || dx.abs() < 2.0 {
                return;
            }
            let spp = super::panel::seconds_per_point(s);
            let Some(ov) = overlay(s) else { return };
            let Some(m) = ov.grid.get(i) else { return };
            let pos = m.pos + dx * spp + ov.shift;
            let ok = s.store.as_ref().and_then(|st| st.grid_of(id)).is_some_and(|g| move_grid_marker(&g, i, pos).is_some());
            if !ok {
                crate::app::toast(s, t("grid.markerHereNo"), true);
                return;
            }
            if let Some(st) = &mut s.store
                && let Some(e) = st.move_grid_marker(id, i, pos)
            {
                st.toast_danger(e);
            }
        }
    }
}

// ---------- the GRID toolbar ----------

fn tool(th: &Theme, key: String, label: String, tip: String, enabled: bool, text_btn: bool) -> El {
    let b = el()
        .key(key)
        .px(if text_btn { 8.0 } else { 6.0 })
        .h(24.0)
        .radius(6.0)
        .center()
        .fill(th.panel2)
        .border(1.0, th.border)
        .help(tip)
        .child(text(label).font(TextStyle::new(12.0, 500.0)).color(th.text));
    if enabled { b.hover_fill(th.hover).cursor(Cursor::Pointer) } else { b.opacity(0.45) }
}

fn commit_tempo(s: &mut State, save: bool) {
    let Some((edit, sec, now)) = s.player.tempo_edit.take() else { return };
    if !save {
        return;
    }
    let raw = edit.text.trim().replace(',', ".");
    let Ok(bpm) = raw.parse::<f64>() else {
        if !raw.is_empty() {
            crate::app::toast(s, t("grid.tempoRange"), true);
        }
        return;
    };
    if (bpm - now).abs() < 0.005 {
        return;
    }
    if !(20.0..=400.0).contains(&bpm) {
        crate::app::toast(s, t("grid.tempoRange"), true);
        return;
    }
    let Some(id) = s.player.track_id() else { return };
    if let Some(st) = &mut s.store
        && st.set_grid_tempo(id, sec, bpm).is_some()
    {
        st.toast_danger(t("grid.tempoNo"));
    }
}

/// The tempo, a button: clicked, a box to type the tempo of the stretch at `sec` (Serato's time) in.
fn tempo_field(s: &State, th: &Theme, ov: &Overlay, sec: f64, label: String, tip: String) -> El {
    if let Some((edit, _, _)) = &s.player.tempo_edit {
        return text_input(edit, TextStyle::new(12.0, 500.0))
            .key("grid-tempo-input")
            .single_line()
            .align_y(Align::Center)
            .w(80.0)
            .h(24.0)
            .min_h(24.0)
            .px(6.0)
            .radius(6.0)
            .fill(th.field)
            .border(1.0, th.accent)
            .on_edit(|s: &mut State| match &mut s.player.tempo_edit {
                Some((e, _, _)) => e,
                None => &mut s.scratch_edit,
            })
            .on_submit(|s: &mut State, _tx: &mut Tx| commit_tempo(s, true))
            .on_key_preview(|s: &mut State, e: &KeyEvent, _tx: &mut Tx| {
                if e.key == Key::Escape {
                    commit_tempo(s, false);
                    return true;
                }
                false
            })
            .on_focus_change(|s: &mut State, f: bool, _tx: &mut Tx| {
                if !f {
                    commit_tempo(s, true);
                }
            });
    }
    let sg = serato_grid(ov);
    let now = grid_bpm(&sg, sec).unwrap_or(0.0);
    let pending = s.store.as_ref().and_then(|st| st.file_data(ov.id)).and_then(|f| f.grid.clone()).is_some_and(|fg| {
        let i = grid_stretch(&sg, sec);
        fg.len() == sg.len() && fg.get(i.min(fg.len().saturating_sub(1))).is_some_and(|was| (now - grid_bpm(&fg, was.pos).unwrap_or(now)).abs() >= 0.005)
    });
    el().key("grid-tempo")
        .px(8.0)
        .h(24.0)
        .radius(6.0)
        .center()
        .fill(if pending { th.accent_soft } else { th.panel2 })
        .border(1.0, if pending { th.accent } else { th.border })
        .hover_fill(th.hover)
        .cursor(Cursor::Text)
        .help(tip)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let mut e = TextEdit::new(&format!("{now:.2}"));
            let n = e.text.len();
            e.set_selection(0, n);
            s.player.tempo_edit = Some((e, sec, now));
            tx.focus_when_shown("grid-tempo-input", false);
        })
        .child(text(label).font(theme::nums(TextStyle::new(12.0, 500.0))).color(if pending { th.accent } else { th.text }))
}

pub fn grid_toolbar(s: &State, th: &Theme) -> Option<El> {
    if !s.player.grid_mode {
        return None;
    }
    let ov = overlay(s)?;
    let st = s.store.as_ref()?;
    if ov.grid.is_empty() {
        return Some(row().key("grid-tools").w_full().child(text(ov.why.clone().unwrap_or_else(|| t("grid.notSerato"))).font(theme::small()).color(th.muted)));
    }
    if let Some(why) = st.grid_blocked(ov.id) {
        return Some(row().key("grid-tools").w_full().child(text(why).font(theme::small()).color(th.muted)));
    }
    let sel = picked(s, &ov);
    let pos = s.player.engine.position();
    let sg = serato_grid(&ov);
    let file_grid = st.file_data(ov.id).and_then(|f| f.grid.clone());
    let mut bar = row().key("grid-tools").w_full().gap(6.0).items_center().flex_wrap();
    let nudge_tip = |dir: i64, key: &str| {
        let k = match (sel.is_some(), dir < 0) {
            (false, true) => "grid.earlier",
            (false, false) => "grid.later",
            (true, true) => "grid.markerEarlier",
            (true, false) => "grid.markerLater",
        };
        tr(k, &[("ms", &NUDGE_MS), ("big", &NUDGE_BIG_MS), ("key", &key)])
    };
    bar = bar
        .child(tool(th, "g-earlier".into(), "◀".into(), nudge_tip(-1, "⌥←"), true, false).on_press(|s: &mut State| {
            if let Some(ov) = overlay(s) {
                nudge(s, &ov, -NUDGE_MS);
            }
        }))
        .child(tool(th, "g-later".into(), "▶".into(), nudge_tip(1, "⌥→"), true, false).on_press(|s: &mut State| {
            if let Some(ov) = overlay(s) {
                nudge(s, &ov, NUDGE_MS);
            }
        }));
    if ov.grid.len() > 1 {
        bar = bar
            .child(tool(th, "g-prev".into(), "‹".into(), t("grid.prevMarker"), true, false).on_press(|s: &mut State| {
                if let Some(ov) = overlay(s) {
                    step_marker(s, &ov, -1);
                }
            }))
            .child(tool(th, "g-next".into(), "›".into(), t("grid.nextMarker"), true, false).on_press(|s: &mut State| {
                if let Some(ov) = overlay(s) {
                    step_marker(s, &ov, 1);
                }
            }));
    }
    match sel {
        None => {
            // the whole grid: how far it has moved, the tempo at the playhead, the first beat here
            let offset = match (&file_grid, ov.grid.len()) {
                (Some(fg), 1) if fg.len() == 1 => {
                    // how far the beats moved: a first beat set whole beats away moves none
                    let mut d = sg[0].pos - fg[0].pos;
                    if let (Some(a), Some(b)) = (sg[0].bpm, fg[0].bpm)
                        && a == b
                        && a > 0.0
                    {
                        let beat = 60.0 / a;
                        d -= (d / beat).round() * beat;
                    }
                    Some((d * 10_000.0).round() / 10.0)
                }
                _ => grid_shift_ms(Some(&sg), file_grid.as_deref()),
            };
            let label = match offset {
                None => trn(ov.grid.len() as i64, "grid.markersShort", &[]),
                Some(o) if o != 0.0 => tr("grid.offset", &[("ms", &format!("{}{:.1}", if o > 0.0 { "+" } else { "−" }, o.abs()))]),
                Some(_) => t("grid.offsetZero"),
            };
            let tip = format!("{} · {}", if ov.grid_pending { if offset.is_none() { t("grid.markersPending") } else if offset == Some(0.0) { t("grid.firstBeatPending") } else { t("grid.offsetPending") } } else { t("grid.offsetNone") }, t("grid.wholeHint"));
            bar = bar.child(text(label).font(theme::nums(TextStyle::new(12.0, 500.0))).color(if ov.grid_pending { th.accent } else { th.muted }).help(tip));
            let at = pos + ov.shift;
            bar = bar.child(tempo_field(s, th, &ov, at, tr("grid.bpm", &[("bpm", &format!("{:.2}", grid_bpm(&sg, at).unwrap_or(0.0)))]), t("grid.tempoHint")));
            let single = ov.grid.len() == 1;
            let tip = if !single { t("grid.firstBeatTempoChanges") } else if s.player.snap { t("grid.firstBeatSnap") } else { t("grid.firstBeatExact") };
            let b = tool(th, "g-first".into(), t("grid.firstBeat"), tip, single, true);
            bar = bar.child(if single {
                b.on_press(|s: &mut State| {
                    let Some(ov) = overlay(s) else { return };
                    let sec = first_beat_at(s, &ov, s.player.engine.position());
                    if let Some(st) = &mut s.store
                        && let Some(e) = st.set_first_beat(ov.id, sec)
                    {
                        st.toast_danger(e);
                    }
                })
            } else {
                b
            });
        }
        Some(i) => {
            let m = &sg[i];
            let id = ov.id;
            bar = bar.child(tool(th, "g-picked".into(), format!("{} ✕", tr("grid.marker", &[("i", &(i + 1)), ("n", &ov.grid.len())])), t("grid.markerUnpick"), true, true).fill(th.accent_soft).on_press(move |s: &mut State| pick(s, id, None)));
            let after = format!("{:.2}", grid_bpm(&sg, m.pos).unwrap_or(0.0));
            let label = if i > 0 { tr("grid.markerBpm", &[("from", &format!("{:.2}", grid_bpm(&sg, m.pos - 1e-6).unwrap_or(0.0))), ("to", &after)]) } else { tr("grid.bpm", &[("bpm", &after)]) };
            bar = bar.child(tempo_field(s, th, &ov, m.pos, label, format!("{} · {}", t("grid.markerBpmHint"), t("grid.tempoMarkerHint"))));
            bar = bar.child(tool(th, "g-here".into(), t("grid.markerHere"), t("grid.markerHereHint"), true, true).on_press(move |s: &mut State| {
                let Some(ov) = overlay(s) else { return };
                let p = s.player.engine.position() + ov.shift;
                let ok = s.store.as_ref().and_then(|st| st.grid_of(id)).is_some_and(|g| move_grid_marker(&g, i, p).is_some());
                if !ok {
                    crate::app::toast(s, t("grid.markerHereNo"), true);
                } else if let Some(st) = &mut s.store
                    && let Some(e) = st.move_grid_marker(id, i, p)
                {
                    st.toast_danger(e);
                }
            }));
        }
    }
    bar = bar.child(tool(th, "g-add".into(), t("grid.markerAdd"), t("grid.markerAddHint"), true, true).on_press(|s: &mut State| {
        let Some(ov) = overlay(s) else { return };
        let p = s.player.engine.position();
        add_marker(s, &ov, p);
    }));
    if let Some(i) = sel {
        let many = ov.grid.len() > 1;
        let id = ov.id;
        let b = tool(th, "g-remove".into(), t("grid.markerRemove"), if many { t("grid.markerRemoveHint") } else { t("grid.markerRemoveOnly") }, many, true);
        bar = bar.child(if many {
            b.on_press(move |s: &mut State| {
                let ok = s.store.as_mut().is_some_and(|st| st.remove_grid_marker(id, i).is_none());
                if ok {
                    pick(s, id, None);
                }
            })
        } else {
            b
        });
    }
    if ov.grid_pending {
        let id = ov.id;
        bar = bar.child(tool(th, "g-revert".into(), t("grid.revert"), t("grid.revertHint"), true, true).on_press(move |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.revert_grid(id);
            }
        }));
    }
    Some(bar)
}

// ---------- hot cue menus ----------

fn set_here(s: &mut State, id: i64, slot: usize, keep: Option<(u32, String)>, sec: f64) {
    let ms = cue_ms_at(s, id, sec);
    let (color, name) = keep.unwrap_or((CUE_DEFAULT_COLORS[slot], String::new()));
    if let Some(st) = &mut s.store {
        st.set_cue(id, slot, Some(&Cue { ms, color, name }));
    }
}

/// Right-click on the waveform at `sec` (player's time): set or move a hot cue there, and the
/// beatgrid's items while GRID can edit it.
pub fn wave_menu(s: &mut State, sec: f64, at: PointerPress, tx: &mut Tx) {
    let Some(ov) = overlay(s) else { return };
    if !ov.can_edit {
        if let Some(why) = ov.why {
            crate::app::toast(s, why, true);
        }
        return;
    }
    let sec = sec.max(0.0);
    let ms = cue_ms_at(s, ov.id, sec);
    let mut menu = PopupMenu::new().item(PopupItem::new("time", tr("cues.atTime", &[("time", &cue_time(ms))])).enabled(false)).separator();
    for slot in 0..CUE_SLOTS {
        let cue = ov.marks.iter().find(|m| m.slot == slot);
        let label = tr(if cue.is_some() { "cues.moveSlotHere" } else { "cues.setSlotHere" }, &[("slot", &(slot + 1))]);
        let mut item = PopupItem::new(format!("slot{slot}"), label);
        if let Some(c) = cue {
            item = item.badge(cue_time(((c.sec + ov.shift) * 1000.0).round() as i64));
        }
        menu = menu.item(item);
    }
    let grid_ok = grid_editable(s, &ov);
    if grid_ok {
        menu = menu.separator().item(PopupItem::new("first", t("grid.firstBeatHere")).enabled(ov.grid.len() == 1)).item(PopupItem::new("marker", t("grid.markerAddHere")));
    }
    let marks: Vec<(usize, u32, String)> = ov.marks.iter().map(|m| (m.slot, m.color, m.name.clone())).collect();
    let id = ov.id;
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, _tx: &mut Tx| match picked {
        Some("first") => {
            let Some(ov) = overlay(s) else { return };
            let p = first_beat_at(s, &ov, sec);
            if let Some(st) = &mut s.store
                && let Some(e) = st.set_first_beat(id, p)
            {
                st.toast_danger(e);
            }
        }
        Some("marker") => {
            if let Some(ov) = overlay(s) {
                add_marker(s, &ov, sec);
            }
        }
        Some(k) if k.starts_with("slot") => {
            if let Ok(slot) = k[4..].parse::<usize>() {
                let keep = marks.iter().find(|m| m.0 == slot).map(|m| (m.1, m.2.clone()));
                set_here(s, id, slot, keep, sec);
            }
        }
        _ => {}
    });
}

/// The menu of hot cue `slot` (a pad, or its flag on the waveform).
pub fn cue_menu(s: &mut State, slot: usize, at: PointerPress, tx: &mut Tx) {
    let Some(ov) = overlay(s) else { return };
    let Some(st) = &s.store else { return };
    let cue = ov.marks.iter().find(|m| m.slot == slot);
    let file_cue = st.file_data(ov.id).and_then(|f| f.cues.iter().find(|c| c.slot == slot).map(|c| c.cue.clone()));
    let now = cue.map(|m| Cue { ms: ((m.sec + ov.shift) * 1000.0).round() as i64, color: m.color, name: m.name.clone() });
    let changed = ov.can_edit && cue.is_some_and(|m| m.pending) || (ov.can_edit && cue.is_none() && file_cue.is_some());
    let mut menu = PopupMenu::new();
    if let Some(c) = &now {
        menu = menu.item(PopupItem::new("play", tr("cues.playFrom", &[("time", &cue_time(c.ms))])));
    }
    if ov.can_edit {
        menu = menu.item(PopupItem::new("here", if cue.is_some() { t("cues.moveHere") } else { t("cues.setHere") }));
    }
    if cue.is_some() && ov.can_edit {
        menu = menu.item(PopupItem::new("rename", t("cues.rename"))).item(PopupItem::new("color", t("cues.color")));
    }
    if changed {
        menu = menu.separator().item(PopupItem::new("revert", t("cues.revert")));
    }
    if cue.is_some() && ov.can_edit {
        menu = menu.separator().item(PopupItem::new("remove", t("cues.remove")).destructive(true));
    }
    if ov.can_edit && !ov.grid.is_empty() {
        menu = menu.separator().item(PopupItem::new("snap", t("cues.snapMenu")).checked(s.player.snap));
    }
    let id = ov.id;
    let sec = cue.map(|m| m.sec);
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("play") => {
            if let Some(sec) = sec {
                play_from(s, sec);
            }
        }
        Some("here") => {
            let keep = now.as_ref().map(|c| (c.color, c.name.clone()));
            let p = s.player.engine.position();
            set_here(s, id, slot, keep, p);
        }
        Some("rename") => {
            let name = now.as_ref().map_or(String::new(), |c| c.name.clone());
            modal::prompt(s, tx, tr("cues.renameTitle", &[("slot", &(slot + 1))]), name, t("cues.namePlaceholder"), t("common.save"), PromptFor::CueName(id, slot));
        }
        Some("color") => {
            if let Some(c) = &now {
                crate::tags::pick_cue_color(s, id, slot, c.clone());
            }
        }
        Some("revert") => {
            if let Some(st) = &mut s.store {
                st.revert_ops(|op| op["type"] == "setCue" && op["asset"].as_i64() == Some(id) && op["slot"].as_u64() == Some(slot as u64));
            }
        }
        Some("remove") => {
            if let Some(st) = &mut s.store {
                st.set_cue(id, slot, None);
            }
        }
        Some("snap") => {
            s.player.snap = !s.player.snap;
            let v = s.player.snap;
            s.prefs.set("cues.snap", serde_json::json!(v));
        }
        _ => {}
    });
}

/// A cue name typed in the prompt: None when it can be used.
pub fn validate_cue_name(name: &str) -> Option<String> {
    (name.trim().chars().count() > crate::model::CUE_NAME_MAX).then(|| tr("cues.nameTooLong", &[("n", &crate::model::CUE_NAME_MAX)]))
}

pub fn rename_cue(s: &mut State, id: i64, slot: usize, name: String) {
    let Some(ov) = overlay(s) else { return };
    let Some(m) = ov.marks.iter().find(|m| m.slot == slot) else { return };
    let cue = Cue { ms: ((m.sec + ov.shift) * 1000.0).round() as i64, color: m.color, name: name.trim().to_string() };
    if let Some(st) = &mut s.store {
        st.set_cue(id, slot, Some(&cue));
    }
}

/// The waveform's right-click: where it was, in the player's time.
pub fn sec_at(s: &State, p: &PointerEvent) -> f64 {
    let spp = super::panel::seconds_per_point(s);
    s.player.engine.position() + (p.x as f64 - p.w as f64 / 2.0) * spp
}
