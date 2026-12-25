//! Quality check (quality.js): run the transcode check by hand (it never runs on its own, to save
//! power) and work through the suspect files: listen, look at the spectrum, mark the fine ones,
//! reject the rest.

use crate::app::State;
use crate::i18n::{group, t, tr, trn};
use crate::model::analysis::track_matches;
use crate::model::base_name;
use crate::player::{self, Item};
use crate::prefs::Prefs;
use crate::store::SuspectFile;
use crate::theme::{self, Theme};
use crate::ui::{self, Keys, Kind, Size};
use rune::{Align, Color, Cursor, El, GrowthSpec, Key, KeyEvent, PointerPress, PopupItem, PopupMenu, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::json;
use std::cell::RefCell;
use std::hash::{Hash, Hasher};

pub struct QualityCheck {
    pub speed: String,
    pub kind: String,
    pub folder: String,
    pub filter: TextEdit,
    pub in_serato_only: bool,
    pub show_genuine: bool,
    pub selected: Option<String>,
    asked: bool,
    cache: RefCell<(u64, Vec<usize>)>,
}

impl QualityCheck {
    pub fn load(p: &Prefs) -> QualityCheck {
        QualityCheck {
            speed: p.get_str("quality.speed").unwrap_or("saver").to_string(),
            kind: "all".into(),
            folder: String::new(),
            filter: TextEdit::default(),
            in_serato_only: false,
            show_genuine: false,
            selected: None,
            asked: false,
            cache: RefCell::new((0, Vec::new())),
        }
    }
}

fn suspects(s: &State) -> &[SuspectFile] {
    s.store.as_ref().map_or(&[], |st| st.suspects_now())
}

/// Indexes into the suspects shown, sorted by folder, then path.
fn items(s: &State) -> std::cell::Ref<'_, (u64, Vec<usize>)> {
    let v = &s.qualitycheck;
    if let Some(st) = &s.store {
        let all = st.suspects_now();
        let mut h = std::collections::hash_map::DefaultHasher::new();
        (all.len(), all.iter().filter(|x| x.genuine).count(), st.data_version, &v.kind, &v.folder, &v.filter.text, v.in_serato_only, v.show_genuine).hash(&mut h);
        let stamp = h.finish();
        if v.cache.borrow().0 != stamp {
            let q = v.filter.text.trim().to_lowercase();
            let mut out: Vec<usize> = (0..all.len())
                .filter(|&i| {
                    let r = &all[i];
                    let Some(sp) = &r.q.suspect else { return false };
                    if !v.show_genuine && r.genuine {
                        return false;
                    }
                    match v.kind.as_str() {
                        "128" if sp.lossless || sp.source != 128.0 => return false,
                        "mid" if sp.lossless || sp.source == 128.0 => return false,
                        "lossless" if !sp.lossless => return false,
                        _ => {}
                    }
                    if !v.folder.is_empty() && r.dir != v.folder {
                        return false;
                    }
                    if v.in_serato_only && r.track.is_none() {
                        return false;
                    }
                    if !q.is_empty() {
                        let ok = match r.track.and_then(|id| st.base.tracks.get(&id)) {
                            Some(t) => track_matches(&st.eff, t, &q),
                            None => r.path.to_lowercase().contains(&q),
                        };
                        if !ok {
                            return false;
                        }
                    }
                    true
                })
                .collect();
            out.sort_by(|a, b| all[*a].dir.cmp(&all[*b].dir).then_with(|| all[*a].path.cmp(&all[*b].path)));
            *v.cache.borrow_mut() = (stamp, out);
        }
    }
    v.cache.borrow()
}

fn selected_key(s: &State) -> Option<String> {
    let it = items(s);
    let all = suspects(s);
    s.qualitycheck.selected.clone().filter(|k| it.1.iter().any(|&i| all[i].key == *k)).or_else(|| it.1.first().map(|&i| all[i].key.clone()))
}

fn find<'a>(s: &'a State, key: &str) -> Option<&'a SuspectFile> {
    suspects(s).iter().find(|r| r.key == key)
}

fn item_of(s: &State, r: &SuspectFile) -> Item {
    match r.track.and_then(|id| s.store.as_ref()?.base.tracks.get(&id)) {
        Some(t) => Item::track(t),
        None => Item::file(&r.path, base_name(&r.path), &t("common.fileNotInSerato")),
    }
}

fn title_of(s: &State, r: &SuspectFile) -> String {
    match (r.track, &s.store) {
        (Some(id), Some(st)) => st.track_label(id),
        _ => base_name(&r.path).to_string(),
    }
}

fn play(s: &mut State, key: &str, at: Option<f64>, toggle: bool) {
    let Some(item) = find(s, key).map(|r| item_of(s, r)) else { return };
    if toggle && s.player.is_current(&item.key) {
        player::toggle(s);
    } else {
        player::play(s, item, at);
    }
}

fn is_playing(s: &State, key: &str) -> bool {
    find(s, key).is_some_and(|r| {
        let it = item_of(s, r);
        s.player.is_current(&it.key) && s.player.engine.playing()
    })
}

fn select(s: &mut State, key: String, tx: Option<&mut Tx>) {
    if let Some(tx) = tx
        && let Some(i) = suspects(s).iter().position(|r| r.key == key)
    {
        tx.scroll_into_view(format!("qr-{i}"));
    }
    s.qualitycheck.selected = Some(key);
}

fn move_by(s: &mut State, d: i64, tx: &mut Tx) {
    let keys: Vec<String> = {
        let it = items(s);
        let all = suspects(s);
        it.1.iter().map(|&i| all[i].key.clone()).collect()
    };
    let cur = selected_key(s);
    let i = cur.as_ref().and_then(|c| keys.iter().position(|k| k == c)).map_or(0, |i| (i as i64 + d).clamp(0, keys.len() as i64 - 1) as usize);
    let Some(next) = keys.get(i).cloned() else { return };
    let was = cur.as_ref().is_some_and(|c| is_playing(s, c));
    select(s, next.clone(), Some(tx));
    if was {
        play(s, &next, None, false);
    }
}

/// Marks a file fine (or suspect again); marking it fine moves on to the next one.
fn set_fine(s: &mut State, key: String, on: bool) {
    let keys: Vec<String> = {
        let it = items(s);
        let all = suspects(s);
        it.1.iter().map(|&i| all[i].key.clone()).collect()
    };
    let Some(r) = find(s, &key) else { return };
    let (path, title) = (r.path.clone(), title_of(s, r));
    let i = keys.iter().position(|k| *k == key);
    let next = if on && selected_key(s).as_deref() == Some(key.as_str()) {
        i.and_then(|i| keys.get(i + 1).cloned().or_else(|| if s.qualitycheck.show_genuine { None } else { i.checked_sub(1).and_then(|j| keys.get(j).cloned()) }))
    } else {
        None
    };
    let was = next.is_some() && is_playing(s, &key);
    if let Some(st) = &mut s.store {
        st.set_genuine(&path, on);
        // shown at once; the list itself is worked out again on a thread (crate::derived)
        let k = crate::model::path_key(&path);
        if let Some((_, list)) = &mut st.media.suspects {
            list.iter_mut().filter(|x| x.key == k).for_each(|x| x.genuine = on);
        }
        st.toast(tr(if on { "quality.markedGenuineChange" } else { "quality.markedSuspectChange" }, &[("track", &title)]));
    }
    if let Some(n) = next {
        select(s, n.clone(), None);
        if was {
            play(s, &n, None, false);
        }
    }
}

fn reject(s: &mut State, key: &str) {
    let Some(r) = find(s, key) else { return };
    let (track, path, title) = (r.track, r.path.clone(), title_of(s, r));
    let Some(st) = &mut s.store else { return };
    match track {
        Some(id) => {
            if !st.eff.removed_tracks.contains_key(&id) {
                st.commit(json!({ "key": "common.rejectTrack", "params": { "track": title } }), vec![crate::store::Store::op_reject(id)], false);
            }
        }
        None => {
            st.set_screen_mark(&[path], Some("reject"));
            st.toast(t("quality.markedReject"));
        }
    }
}

fn open_spectrum(s: &mut State, key: &str) {
    let Some(r) = find(s, key) else { return };
    let (path, title, q) = (r.path.clone(), title_of(s, r), r.q.clone());
    crate::spectrum::open(s, path, title, q);
}

fn row_menu(s: &mut State, key: String, at: PointerPress, tx: &mut Tx) {
    select(s, key.clone(), None);
    let Some(r) = find(s, &key) else { return };
    let genuine = r.genuine;
    let playing = is_playing(s, &key);
    let menu = PopupMenu::new()
        .item(PopupItem::new("play", if playing { t("common.pause") } else { t("common.play") }).keys("space"))
        .item(PopupItem::new("spectrum", t("common.spectrum")).keys("enter"))
        .item(PopupItem::new("finder", t("common.showInFinder")))
        .separator()
        .item(if genuine { PopupItem::new("suspect", t("quality.markSuspect")) } else { PopupItem::new("fine", t("quality.markGenuine")).keys("f") })
        .separator()
        .item(PopupItem::new("reject", t("common.reject")).keys("x").destructive(true));
    let path = r.path.clone();
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, _tx: &mut Tx| match picked {
        Some("play") => play(s, &key, None, true),
        Some("spectrum") => open_spectrum(s, &key),
        Some("finder") => crate::app::reveal(&path),
        Some("suspect") => set_fine(s, key.clone(), false),
        Some("fine") => set_fine(s, key.clone(), true),
        Some("reject") => reject(s, &key),
        _ => {}
    });
}

fn locked(s: &State) -> bool {
    s.store.as_ref().and_then(|st| st.media.spectrum_progress.as_ref()).and_then(|p| p.available) == Some(false)
}

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if locked(s) || e.mods.cmd || e.mods.ctrl || e.mods.alt {
        return false;
    }
    let sel = selected_key(s);
    match &e.key {
        Key::Down => move_by(s, 1, tx),
        Key::Up => move_by(s, -1, tx),
        Key::Enter => {
            if let Some(k) = sel {
                open_spectrum(s, &k);
            }
        }
        Key::Text(k) => match k.as_str() {
            "j" => move_by(s, 1, tx),
            "k" => move_by(s, -1, tx),
            " " => {
                if let Some(k) = sel {
                    play(s, &k, None, true);
                }
            }
            "f" => {
                if let Some(k) = sel {
                    let g = find(s, &k).is_some_and(|r| r.genuine);
                    set_fine(s, k, !g);
                }
            }
            "x" => {
                if let Some(k) = sel {
                    reject(s, &k);
                }
            }
            "q" => {
                if let Some(k) = sel {
                    play(s, &k, Some(0.0), false);
                }
            }
            _ => return false,
        },
        _ => return false,
    }
    true
}

/// The Quality view's poll: asks how far the check is when nothing is known yet.
pub fn poll(s: &mut State) -> bool {
    if !s.qualitycheck.asked
        && let Some(st) = &mut s.store
        && st.media.spectrum_progress.is_none()
    {
        s.qualitycheck.asked = true;
        st.refresh_spectrum();
    }
    false
}

fn picker_button(th: &Theme, key: &'static str, label: String, on: impl Fn(&mut State, &mut Tx) + 'static) -> El {
    row()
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
        .on_press(on)
        .child(text(label).font(theme::small()).color(th.text).truncate().shrink())
        .child(text("⌄").font(theme::small()).color(th.muted))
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

/// The toolbar: what has been checked and how many are suspect, then the check itself (speed and
/// Check, or its progress and Stop) and when it last ran.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let n_suspect = suspects(s).iter().filter(|r| !r.genuine).count() as i64;
    let p = st.media.spectrum_progress.as_ref();
    let raw = p.map(|p| &p.raw);
    let running = p.is_some_and(|p| p.running);
    let pending = raw.and_then(|r| r["pending"].as_i64());
    let checked = raw.and_then(|r| r["checked"].as_i64()).unwrap_or(0);
    let narrow_bar = crate::shell::content_w(s) < 1100.0;
    let stat = |n: String, label: String, color: Color| row().gap(5.0).items_center().child(text(n).font(theme::nums(TextStyle::new(13.0, 650.0))).color(color)).child(text(label).font(theme::small()).color(th.muted));
    let stats = row()
        .key("qc-stats")
        .gap(14.0)
        .items_center()
        .child(text("ⓘ").font(theme::body()).color(th.muted).help(format!("{}\n\n{}", t("quality.intro"), t("quality.disclaimer"))))
        .child(stat(group(checked), t("quality.checked"), th.text))
        .child(stat(pending.map_or("…".to_string(), group), t("quality.unchecked"), if pending.is_some_and(|n| n > 0) { th.accent } else { th.text }))
        .child(stat(group(n_suspect), t("quality.suspect"), if n_suspect > 0 { th.warn } else { th.text }));
    let mut trailing: Vec<El> = Vec::new();
    if let Some(p) = p {
        if running {
            let frac = if p.total > 0 { p.done as f32 / p.total as f32 } else { 0.0 };
            let mut eta = String::new();
            let done_here = p.done - p.start_done;
            if let Some(start) = p.started_at
                && done_here > 3
            {
                let left = (crate::store::now_ms() - start) as f64 / done_here as f64 * (p.total - p.done) as f64;
                eta = if left > 90_000.0 { tr("quality.minutesLeft", &[("n", &((left / 60_000.0).round() as i64))]) } else { t("quality.almostDone") };
            }
            let mut line = tr("quality.progress", &[("done", &group(p.done)), ("total", &group(p.total))]);
            if !eta.is_empty() {
                line.push_str(&format!(" · {eta}"));
            }
            trailing.push(el().w(if narrow_bar { 80.0 } else { 140.0 }).h(4.0).radius(2.0).fill(th.panel2).clip_rounded(2.0).child(el().h_full().w_frac(frac).fill(th.ok)));
            trailing.push(text(line.clone()).font(theme::small()).color(th.muted).truncate().shrink().min_w(0.0).help(line));
            trailing.push(ui::button(th, "qc-stop", if p.stopping { t("quality.stopping") } else { t("quality.stop") }, Kind::Normal, Size::Small, !p.stopping, |s: &mut State| {
                if let Some(st) = &mut s.store {
                    st.stop_spectrum();
                }
            }));
        } else {
            if let Some(last) = raw.and_then(|r| r["lastRun"].as_f64()) {
                let at = last as i64;
                let when = tr("quality.lastCheck", &[("time", &format!("{} {}", crate::fmt::date(at), crate::fmt::time(at)))]);
                trailing.push(text(when.clone()).font(theme::small()).color(th.muted).truncate().shrink().min_w(0.0).help(when));
            }
            let speed_label = t(match s.qualitycheck.speed.as_str() {
                "fast" => "quality.speedFast",
                "normal" => "quality.speedNormal",
                _ => "quality.speedSlow",
            });
            trailing.push(
                picker_button(th, "qc-speed", speed_label, |s: &mut State, tx: &mut Tx| {
                    let opts = [("saver", "quality.speedSlow"), ("normal", "quality.speedNormal"), ("fast", "quality.speedFast")];
                    let menu = PopupMenu::picker(opts.iter().map(|(k, l)| (k.to_string(), t(l))), &s.qualitycheck.speed);
                    tx.popup_menu(menu, "qc-speed", |s: &mut State, picked: Option<&str>, _tx: &mut Tx| {
                        if let Some(v) = picked {
                            s.qualitycheck.speed = v.to_string();
                            s.prefs.set_str("quality.speed", v);
                        }
                    });
                })
                .help(t("quality.speedHint")),
            );
            match pending {
                Some(n) if n > 0 => trailing.push(ui::button(th, "qc-run", trn(n, "quality.checkNewFiles", &[]), Kind::Primary, Size::Small, true, |s: &mut State| {
                    let speed = s.qualitycheck.speed.clone();
                    if let Some(st) = &mut s.store {
                        st.run_spectrum(&speed);
                    }
                })),
                _ => trailing.push(text(t("quality.allChecked")).font(theme::strong()).color(th.ok)),
            }
        }
    }
    crate::shell::toolbar(s, th, vec![stats], trailing)
}

fn quality_row(s: &State, i: usize) -> El {
    let th = Theme::get(s.dark.get());
    let it = items(s);
    let all = suspects(s);
    let (Some(st), Some(&k)) = (&s.store, it.1.get(i)) else { return el() };
    let r = &all[k];
    let key = r.key.clone();
    let track = r.track.and_then(|id| st.base.tracks.get(&id));
    let sel = selected_key(s).as_deref() == Some(key.as_str());
    let crates = r.track.map_or(0, |id| st.eff.crates_of(id).len());
    let removed = r.track.is_some_and(|id| st.eff.removed_tracks.contains_key(&id));
    let rejected = match r.track {
        Some(id) => st.eff.rejected_tracks.contains(&id),
        None => st.screen.reject.contains(&r.path),
    };
    let item = item_of(s, r);
    let status = if s.player.is_current(&item.key) {
        if s.player.engine.playing() { "♪" } else { "❚❚" }
    } else if r.genuine {
        "✓"
    } else {
        ""
    };
    let sp = r.q.suspect.as_ref();
    let mut title = row().gap(6.0).items_center().min_w(0.0).help(r.path.clone());
    if let Some(m) = crate::notes::mark(st, &th, track.map(|t| t.id), &r.path) {
        title = title.child(m);
    }
    title = title.child(text(track.map_or_else(|| base_name(&r.path).to_string(), |t| t.name().to_string())).font(theme::medium()).color(th.text).truncate().shrink());
    let tag = |bg: Color, fg: Color, s: String| el().px(6.0).h(17.0).radius(4.0).center().fill(bg).child(text(s).font(TextStyle::new(11.0, 500.0)).color(fg));
    if r.genuine {
        title = title.child(tag(th.ok_soft, th.ok, t("quality.markedGenuine")));
    }
    if rejected {
        title = title.child(tag(th.danger_soft, th.danger, t("common.rejected")));
    } else if removed {
        title = title.child(tag(th.danger_soft, th.danger, t("common.removedInPlan")));
    }
    let sub = [track.map_or(String::new(), |t| t.artist.clone()), crate::fmt::short_path(&r.dir)].into_iter().filter(|x| !x.is_empty()).collect::<Vec<_>>().join(" · ");
    let (k1, k2, k3, k4) = (key.clone(), key.clone(), key.clone(), key.clone());
    let narrow = s.window_w.get() <= 1280.0;
    let mut rw = row()
        .key(format!("qr-{k}"))
        .w_full()
        .h(44.0)
        .gap(if narrow { 8.0 } else { 10.0 })
        .px(14.0)
        .items_center()
        .fill(if sel { th.sel } else { Color::TRANSPARENT })
        .hover_fill(if sel { th.sel } else { th.hover })
        .border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft)
        .on_press(move |s: &mut State| select(s, k1.clone(), None))
        .on_double_press(move |s: &mut State| play(s, &k2, None, false))
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| row_menu(s, k3.clone(), at, tx))
        .child(text(status).font(theme::small()).color(if sel { th.accent } else { th.ok }).w(22.0).align(Align::Center))
        .child(col().grow(1.0).shrink().min_w(0.0).opacity(if r.genuine || rejected || removed { 0.55 } else { 1.0 }).child(title).child(text(sub).font(theme::small()).color(th.muted).truncate()))
        .child({
            // marked fine: no "suspect" tag
            let mut q = r.q.clone();
            if r.genuine {
                q.suspect = None;
            }
            ui::quality_badge(&th, &q, true, theme::small()).w(if narrow { 110.0 } else { 120.0 })
        })
        .child(text(sp.map_or(String::new(), |x| format!("{:.1} kHz", x.cutoff))).font(theme::nums(theme::small())).color(th.text).w(if narrow { 64.0 } else { 72.0 }).align(Align::End))
        .child(text(sp.map_or(String::new(), |x| if x.lossless { t("quality.mp3Aac") } else { format!("{}k", x.source) })).font(theme::small()).color(th.muted).w(if narrow { 60.0 } else { 72.0 }));
    if !narrow {
        rw = rw.child(text(if r.track.is_some() { trn(crates as i64, "common.inCrateCount", &[]) } else { t("common.notImported") }).font(theme::small()).color(th.muted).w(90.0).truncate());
    }
    rw.child(ui::button(&th, format!("qs-{k}"), t("common.spectrum"), Kind::Ghost, Size::Tiny, true, move |s: &mut State| open_spectrum(s, &k4)).w(56.0))
}

fn list_panel(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let v = &s.qualitycheck;
    let all = suspects(s);
    let visible: Vec<&SuspectFile> = all.iter().filter(|r| v.show_genuine || !r.genuine).collect();
    let mut per_dir: Vec<(String, usize)> = Vec::new();
    for r in &visible {
        match per_dir.iter_mut().find(|x| x.0 == r.dir) {
            Some(e) => e.1 += 1,
            None => per_dir.push((r.dir.clone(), 1)),
        }
    }
    per_dir.sort_by(|a, b| b.1.cmp(&a.1));
    let kind_label = t(match v.kind.as_str() {
        "128" => "quality.kind128",
        "mid" => "quality.kindMid",
        "lossless" => "quality.fakeLossless",
        _ => "quality.allSuspects",
    });
    let folder_label = if v.folder.is_empty() { t("quality.allFolders") } else { crate::fmt::short_path(&v.folder) };
    let dirs = per_dir.clone();
    let toolbar = row()
        .w_full()
        .gap(8.0)
        .px(16.0)
        .pt(12.0)
        .pb(8.0)
        .items_center()
        .flex_wrap()
        .child(
            text_input(&v.filter, theme::small())
                .key("qc-filter")
                .single_line()
                .align_y(Align::Center)
                .placeholder(t("quality.filterPlaceholder"), th.muted)
                .grow(1.0)
                .min_w(200.0)
                .h(28.0)
                .min_h(28.0)
                .px(8.0)
                .radius(6.0)
                .fill(th.field)
                .border(1.0, th.border)
                .on_edit(|s: &mut State| &mut s.qualitycheck.filter),
        )
        .child(picker_button(th, "qc-kind", kind_label, |s: &mut State, tx: &mut Tx| {
            let opts = [("all", "quality.allSuspects"), ("128", "quality.kind128"), ("mid", "quality.kindMid"), ("lossless", "quality.fakeLossless")];
            let menu = PopupMenu::picker(opts.iter().map(|(k, l)| (k.to_string(), t(l))), &s.qualitycheck.kind);
            tx.popup_menu(menu, "qc-kind", |s: &mut State, picked: Option<&str>, _tx: &mut Tx| {
                if let Some(v) = picked {
                    s.qualitycheck.kind = v.to_string();
                }
            });
        }))
        .child(picker_button(th, "qc-folder", folder_label, move |s: &mut State, tx: &mut Tx| {
            let mut opts = vec![(String::new(), t("quality.allFolders"))];
            opts.extend(dirs.iter().map(|(d, n)| (d.clone(), format!("{} ({n})", crate::fmt::short_path(d)))));
            let menu = PopupMenu::picker(opts, &s.qualitycheck.folder);
            tx.popup_menu(menu, "qc-folder", |s: &mut State, picked: Option<&str>, _tx: &mut Tx| {
                if let Some(v) = picked {
                    s.qualitycheck.folder = v.to_string();
                }
            });
        }).max_w(260.0))
        .child(check(th, "qc-inserato", v.in_serato_only, t("quality.inSeratoOnly"), |s| s.qualitycheck.in_serato_only = !s.qualitycheck.in_serato_only))
        .child(check(th, "qc-genuine", v.show_genuine, t("quality.showGenuine"), |s| s.qualitycheck.show_genuine = !s.qualitycheck.show_genuine));
    let it = items(s);
    let count = if all.is_empty() { String::new() } else { tr("quality.shownCount", &[("shown", &group(it.1.len() as i64)), ("total", &group(visible.len() as i64))]) };
    let narrow = s.window_w.get() <= 1280.0;
    let head = |l: String, w: Option<f32>, right: bool| {
        let x = text(l.to_uppercase()).font(TextStyle::new(11.0, 600.0)).color(th.muted).truncate();
        let x = if right { x.align(Align::End) } else { x };
        match w {
            Some(w) => x.w(w),
            None => x.grow(1.0).shrink().min_w(0.0),
        }
    };
    let mut hr = row()
        .w_full()
        .h(30.0)
        .gap(if narrow { 8.0 } else { 10.0 })
        .px(14.0)
        .items_center()
        .border_sides([1.0, 0.0, 1.0, 0.0], th.border_soft)
        .child(el().w(22.0))
        .child(head(t("common.titleArtist"), None, false))
        .child(head(t("common.format"), Some(if narrow { 110.0 } else { 120.0 }), false))
        .child(head(t("quality.cutOff"), Some(if narrow { 64.0 } else { 72.0 }), true).help(t("quality.cutoffHint")))
        .child(head(t("quality.looksLike"), Some(if narrow { 60.0 } else { 72.0 }), false));
    if !narrow {
        hr = hr.child(head("Serato".into(), Some(90.0), false));
    }
    hr = hr.child(el().w(56.0));
    let body = if it.1.is_empty() {
        let msg = if st.media.spectrum.is_empty() {
            t("quality.nothingChecked")
        } else if !visible.is_empty() {
            t("quality.noMatches")
        } else {
            t("quality.noSuspectFiles")
        };
        col().w_full().grow(1.0).py(40.0).items_center().child(text(msg).font(theme::body()).color(th.muted))
    } else {
        col().key("qc-scroll").w_full().grow(1.0).min_h(0.0).scroll(ScrollSpec { stick_bottom: false }).child(
            col()
                .key("qc-rows")
                .w_full()
                .growth(GrowthSpec::default())
                .virtual_rows(it.1.len(), 44.0, |s: &State, i| items(s).1.get(i).map_or_else(|| format!("qr-x{i}"), |k| format!("qr-{k}")).into(), quality_row)
                .virtual_rows_version(it.0),
        )
    };
    col().key("qc-list").w_full().grow(1.0).min_h(0.0).child(toolbar).child(el().px(16.0).pb(8.0).child(text(count).font(theme::small()).color(th.muted))).child(hr).child(body)
}

/// Without ffmpeg: the page is dimmed under a card that says how to get it.
fn lock_card(th: &Theme) -> El {
    el().key("qc-lock").absolute(0.0, 0.0).w_full().h_full().fill(th.bg.alpha(0.6)).center().child(
        col()
            .w(480.0)
            .gap(12.0)
            .padding(24.0)
            .radius(14.0)
            .fill(th.panel)
            .border(1.0, th.border)
            .child(text(t("quality.lockedTitle")).font(TextStyle::new(16.0, 600.0)).color(th.text))
            .child(text(t("quality.lockedText")).font(theme::body()).color(th.muted).wrap())
            .child(col().gap(4.0).child(text(t("settings.installInTerminal")).font(theme::small()).color(th.muted)).child(el().px(10.0).py(6.0).radius(6.0).fill(th.panel2).border(1.0, th.border).child(text("brew install ffmpeg").font(TextStyle::new(12.0, 400.0).mono()).color(th.text))))
            .child(
                row()
                    .gap(8.0)
                    .child(ui::button(th, "qc-recheck", t("quality.lockedRecheck"), Kind::Normal, Size::Normal, true, |s: &mut State| {
                        if let Some(st) = &mut s.store {
                            st.media.recheck_ffmpeg = true;
                            st.refresh_spectrum();
                        }
                    }))
                    .child(ui::button(th, "qc-choose", t("quality.lockedChoose"), Kind::Primary, Size::Normal, true, crate::settings::open)),
            )
            .child(text(t("quality.lockedElsewhere")).font(theme::small()).color(th.muted).wrap()),
    )
}

pub fn view(s: &State, th: &Theme) -> El {
    if s.store.is_none() {
        return el();
    }
    let mut v = col().key("view-quality").w_full().grow(1.0).min_h(0.0).child(list_panel(s, th));
    if locked(s) {
        v = v.child(lock_card(th));
    }
    v
}
