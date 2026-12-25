//! Overview (overview.js): what is left to do and how healthy the library is. Every card opens the
//! view that handles it; the numbers come from the same functions the other views use.

use crate::app::{self, State, ViewId};
use crate::i18n::{group, t, tr, trn};
use crate::model::analysis::{find_duplicates, find_empty_crates, find_uncategorized, is_classified, live_tracks};
use crate::model::folder_report::Node;
use crate::model::quality::quality_score;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Color, Cursor, El, GridTrack, TextStyle, col, el, row, text};

/// Pending screening in a folder: files not in Serato, neither kept nor rejected yet.
fn screening(node: &Node) -> (i64, i64, i64) {
    let tt = node.total;
    let pool = tt.not_imported + tt.copy + tt.rejected;
    let done = tt.kept + tt.rejected;
    (pool, done, (pool - done).max(0))
}

struct Card {
    key: String,
    num: Option<i64>,
    label: String,
    sub: Option<String>,
    tone: Option<Color>,
    tip: Option<String>,
    on: Box<dyn Fn(&mut State)>,
}

fn card(th: &Theme, c: Card) -> El {
    let zero = c.num == Some(0);
    let tone = if zero { th.border } else { c.tone.unwrap_or(th.muted) };
    let num = c.num.map_or("…".to_string(), group);
    let on = c.on;
    let mut b = col()
        .key(c.key)
        .gap(2.0)
        .px(16.0)
        .py(14.0)
        .radius(12.0)
        .fill(th.panel)
        .border(1.0, th.border)
        .opacity(if zero { 0.6 } else { 1.0 })
        .cursor(Cursor::Pointer)
        .hover_scale(1.01)
        .on_press(move |s: &mut State| on(s))
        .child(el().absolute_frac(1.0, 0.0).ml(-24.0).mt(16.0).size(8.0, 8.0).radius(4.0).fill(tone))
        .child(text(num).font(theme::nums(TextStyle::new(28.0, 700.0))).color(th.text))
        .child(text(c.label).font(theme::medium()).color(th.text).wrap());
    if let Some(sub) = c.sub {
        b = b.child(text(sub).font(theme::small()).color(th.muted).wrap());
    }
    if let Some(tip) = c.tip {
        b = b.help(tip);
    }
    b
}

/// Columns of at least 220 pt, as many as fit (the web version's auto-fill grid).
fn grid_of_cards(cards: Vec<El>, width: f32) -> El {
    let cols = (((width + 10.0) / 230.0).floor() as usize).max(1);
    let tracks = vec![GridTrack::new(0.0, 1.0); cols];
    el().w_full().grid_columns(&tracks).gap(10.0).children(cards)
}

fn open_cleanup(s: &mut State, tab: &str) {
    s.prefs.set_str("cleanup.tab", tab);
    app::navigate(s, ViewId::Cleanup);
}

fn open_folder(s: &mut State, key: &str, low_only: bool, suspect_only: bool) {
    s.prefs.set("folders.link", serde_json::json!({ "key": key, "lowOnly": low_only, "suspectOnly": suspect_only }));
    app::navigate(s, ViewId::Folders);
}

/// The toolbar: how many songs and crates Serato has, and when the library was read.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let (base, eff) = (&st.base, &st.eff);
    let mut meta = vec![trn(live_tracks(base, eff).count() as i64, "overview.songCount", &[]), trn(eff.crates.len() as i64, "overview.crateCount", &[])];
    if let Some(at) = base.snapshot.get("takenAt").and_then(|v| v.as_str()).and_then(crate::fmt::parse_iso) {
        meta.push(tr("common.snapshot", &[("time", &crate::fmt::date_time(at))]));
    }
    crate::shell::toolbar(s, th, vec![text(meta.join(" · ")).font(theme::small()).color(th.muted).truncate().shrink().min_w(0.0)], Vec::new())
}

pub fn view(s: &State, th: &Theme, window_w: f32) -> El {
    let width = window_w.min(1180.0) - 48.0;
    let Some(st) = &s.store else { return el() };
    let eff = &st.eff;
    let base = &st.base;
    let report = s.report.as_ref().map(|(_, r)| r);
    let waiting = if report.is_some() { None } else { Some(s.scan_error.clone().map_or_else(|| t("common.scanning"), |e| tr("common.scanFailed", &[("error", &e)]))) };
    let rules = st.rules_now();
    let unsorted = rules.map_or(0, |r| live_tracks(base, eff).filter(|t| !is_classified(eff, r, t.id)).count()) as i64;
    let loose = find_uncategorized(base, eff).len() as i64;
    let n_ops = crate::watch::pending_apply_ops(s) as i64;
    let n_changes = st.changes().len() as i64;
    let missing = base.tracks.values().filter(|t| !t.exists && !eff.relocated.contains_key(&t.id) && !eff.removed_tracks.contains_key(&t.id)).count() as i64;
    let quality = |t: &crate::model::Track| {
        let q = st.track_quality(t);
        q.known.then(|| quality_score(&q))
    };
    let dupes = find_duplicates(base, eff, &quality).iter().filter(|g| !st.marks.dismissed_duplicates.contains(&g.key)).count() as i64;
    let empty = find_empty_crates(eff).len() as i64;
    let spec = st.media.spectrum_progress.as_ref();


    // ---- to do ----
    let mut todo: Vec<El> = vec![card(
        th,
        Card {
            key: "ov-sort".into(),
            num: Some(unsorted),
            label: t("overview.toSort"),
            sub: (loose > 0).then(|| trn(loose, "overview.inNoCrate", &[])),
            tone: Some(th.st_unsorted),
            tip: None,
            on: Box::new(|s| app::navigate(s, ViewId::Inbox)),
        },
    )];
    match report {
        Some(r) => {
            let folders: Vec<usize> = r.roots.iter().flat_map(|&root| if r.nodes[root].children.is_empty() { vec![root] } else { r.nodes[root].children.clone() }).collect();
            let to_screen: Vec<(usize, i64, i64, i64)> =
                folders.iter().map(|&n| (n, screening(&r.nodes[n]))).filter(|(_, x)| x.2 > 0).map(|(n, (pool, done, left))| (n, pool, done, left)).collect();
            if to_screen.is_empty() {
                todo.push(card(
                    th,
                    Card { key: "ov-screen".into(), num: Some(0), label: t("overview.toScreen"), sub: Some(t("overview.allScreened")), tone: None, tip: None, on: Box::new(|s| app::navigate(s, ViewId::Folders)) },
                ));
            }
            for (n, pool, done, left) in to_screen {
                let node = &r.nodes[n];
                let key = node.key.clone();
                todo.push(card(
                    th,
                    Card {
                        key: format!("ov-screen-{n}"),
                        num: Some(left),
                        label: tr("overview.toScreenIn", &[("folder", &node.name)]),
                        sub: Some(if done > 0 { tr("overview.screened", &[("done", &group(done)), ("total", &group(pool))]) } else { t("overview.notImported") }),
                        tone: Some(th.st_not_imported),
                        tip: None,
                        on: Box::new(move |s| open_folder(s, &key, false, false)),
                    },
                ));
            }
        }
        None => todo.push(card(
            th,
            Card { key: "ov-screen".into(), num: None, label: t("overview.toScreen"), sub: waiting.clone(), tone: None, tip: None, on: Box::new(|s| app::navigate(s, ViewId::Folders)) },
        )),
    }
    let serato_open = s.watch.serato_running == Some(true);
    let mut actions = row().gap(8.0).items_center().mt(8.0).child(ui::button(th, "ov-open-plan", t("overview.openPlan"), Kind::Normal, Size::Small, true, |s| app::navigate(s, ViewId::Plan)));
    if n_ops > 0 {
        actions = actions.child(if serato_open {
            text(t("overview.quitToApply")).font(theme::small()).color(th.muted)
        } else {
            ui::button(th, "ov-apply", t("common.applyToSeratoMenu"), Kind::Primary, Size::Small, true, crate::views::open_apply)
        });
    }
    let plan_tone = if n_ops > 0 { th.accent } else { th.border };
    todo.push(
        col()
            .key("ov-plan")
            .gap(2.0)
            .px(16.0)
            .py(14.0)
            .radius(12.0)
            .fill(th.panel)
            .border(1.0, th.border)
            .opacity(if n_ops > 0 { 1.0 } else { 0.6 })
            .child(el().absolute_frac(1.0, 0.0).ml(-24.0).mt(16.0).size(8.0, 8.0).radius(4.0).fill(plan_tone))
            .child(text(group(n_ops)).font(theme::nums(TextStyle::new(28.0, 700.0))).color(th.text))
            .child(text(trn(n_ops, "overview.pendingActions", &[])).font(theme::medium()).color(th.text))
            .child(text(if n_changes > 0 { trn(n_changes, "overview.fromChanges", &[]) } else { t("overview.planEmpty") }).font(theme::small()).color(th.muted))
            .child(actions),
    );

    // ---- health ----
    let root_key = report.and_then(|r| r.roots.first().map(|&i| r.nodes[i].key.clone()));
    let low = report.map(|r| r.sum.low);
    let unreadable = report.map_or(0, |r| r.sum.unreadable);
    let mut health = vec![
        card(th, Card { key: "ov-missing".into(), num: Some(missing), label: t("overview.missingFiles"), sub: None, tone: Some(th.st_missing), tip: None, on: Box::new(|s| open_cleanup(s, "missing")) }),
        card(th, Card { key: "ov-dupes".into(), num: Some(dupes), label: t("overview.duplicateGroups"), sub: None, tone: Some(th.warn), tip: None, on: Box::new(|s| open_cleanup(s, "dupes")) }),
        card(th, Card { key: "ov-empty".into(), num: Some(empty), label: t("overview.emptyCrates"), sub: None, tone: None, tip: None, on: Box::new(|s| open_cleanup(s, "empty")) }),
        card(
            th,
            Card {
                key: "ov-low".into(),
                num: low,
                label: t("overview.lowQualityFiles"),
                sub: if unreadable > 0 { Some(trn(unreadable, "overview.unreadable", &[])) } else { low.is_none().then(|| waiting.clone()).flatten() },
                tone: Some(th.st_missing),
                tip: st.media.audio_progress.as_ref().filter(|p| p.running).map(|_| t("overview.readingFormats")),
                on: Box::new(move |s| match &root_key {
                    Some(k) => open_folder(s, k, true, false),
                    None => app::navigate(s, ViewId::Folders),
                }),
            },
        ),
    ];
    if spec.is_none_or(|p| p.available != Some(false)) {
        let suspects = s.suspect_count;
        let sub = match spec {
            Some(p) if p.running => tr("common.checkingForTranscodes", &[("done", &group(p.done)), ("total", &group(p.total))]),
            Some(p) if p.raw.get("pending").and_then(|v| v.as_i64()).unwrap_or(0) > 0 => trn(p.raw["pending"].as_i64().unwrap_or(0), "overview.unchecked", &[]),
            _ => t("overview.suspectsHint"),
        };
        health.push(card(th, Card { key: "ov-suspects".into(), num: Some(suspects), label: t("overview.suspects"), sub: Some(sub), tone: Some(th.warn), tip: None, on: Box::new(|s| app::navigate(s, ViewId::Quality)) }));
    }

    let body = col()
        .key("overview")
        .w_full()
        .max_w(1180.0)
        .self_center()
        .px(24.0)
        .pt(8.0)
        .pb(32.0)
        .child(ui::section_label(th, &t("overview.toDo")))
        .child(grid_of_cards(todo, width))
        .child(ui::section_label(th, &t("overview.libraryHealth")))
        .child(grid_of_cards(health, width));
    col().key("view-home").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(body)
}
