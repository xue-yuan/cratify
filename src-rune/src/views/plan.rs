//! Plan (plan.js): everything staged so far, nothing written to Serato yet. Two ways to read it: a
//! summary grouped by what the actions do (each item can be undone alone), or the changes in the
//! order they were made.

use crate::app::State;
use crate::apply;
use crate::i18n::{t, tr, trn};
use crate::modal::{self, Action};
use crate::model::plan_summary::{self, Ctx, OpRef, dependent_ops, summarize_plan};
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Color, Cursor, El, PopupItem, PopupMenu, TextStyle, Tx, col, el, row, text};
use std::collections::HashSet;

#[derive(Default)]
pub struct PlanView {
    pub open: HashSet<String>,
    pub open_groups: HashSet<String>,
}

fn mode(s: &State) -> &str {
    s.prefs.get_str("plan.mode").unwrap_or("summary")
}

fn chev(th: &Theme, open: bool) -> El {
    text(if open { "▾" } else { "▸" }).font(TextStyle::new(11.0, 600.0)).color(th.muted).w(12.0)
}

fn tag(th: &Theme, s: String, danger: bool) -> El {
    el().px(6.0).h(17.0).radius(4.0).ml(6.0).center().fill(if danger { th.danger_soft } else { th.accent_soft }).child(text(s).font(TextStyle::new(11.0, 500.0)).color(if danger { th.danger } else { th.accent }))
}

/// Takes items out of the plan with what only makes sense with them; asks first when that is more
/// than one item.
fn undo_items(s: &mut State, ops: Vec<OpRef>, items: usize, label: String) {
    let Some(st) = &mut s.store else { return };
    let deps = dependent_ops(st.changes(), &ops);
    let mut all = ops.clone();
    all.extend(deps.iter().copied());
    if items > 1 || !deps.is_empty() {
        let mut parts = Vec::new();
        if items > 1 {
            parts.push(trn(items as i64, "plan.undoItems", &[]));
        }
        if !deps.is_empty() {
            parts.push(trn(deps.len() as i64, "plan.undoDependents", &[]));
        }
        parts.push(t("plan.seratoNotAffected"));
        modal::confirm(s, tr("plan.undoConfirm", &[("title", &label)]), parts.join(if crate::i18n::is_zh() { "" } else { " " }), t("common.undo"), false, Action::UndoOps(all, label));
        return;
    }
    let marked: Vec<serde_json::Value> = all.iter().map(|r| st.changes()[r.0]["ops"][r.1].clone()).collect();
    st.revert_ops(|o| marked.contains(o));
    st.toast(tr("common.undone", &[("label", &label)]));
}

fn more_menu(s: &mut State, tx: &mut Tx) {
    let has = s.store.as_ref().is_some_and(|st| !st.changes().is_empty());
    let menu = PopupMenu::new()
        .item(PopupItem::new("json", t("plan.exportJson")).enabled(has))
        .item(PopupItem::new("md", t("plan.exportChecklistMarkdown")).enabled(has))
        .separator()
        .item(PopupItem::new("clear", t("plan.clearAll")).enabled(has).destructive(true));
    tx.popup_menu(menu, "plan-more", |s: &mut State, picked: Option<&str>, _tx: &mut Tx| match picked {
        Some("json") => export_json(s),
        Some("md") => export_markdown(s),
        Some("clear") => modal::confirm(s, t("plan.clearConfirm"), t("plan.clearWarning"), t("plan.clearAll"), true, Action::ClearPlan),
        _ => {}
    });
}

/// Saves a file into ~/Downloads (the web version downloads it there).
fn save_download(s: &mut State, name: &str, body: &str) {
    let path = crate::server::home().join("Downloads").join(name);
    match std::fs::write(&path, body) {
        Ok(()) => crate::app::toast(s, tr("download.saved", &[("name", &name)]), false),
        Err(e) => crate::app::toast(s, e.to_string(), true),
    }
}

fn stamp() -> String {
    let secs = crate::store::now_ms() / 1000;
    let d = crate::fmt::date(secs).replace('/', "-");
    format!("{d}-{}", crate::fmt::time(secs).replace(':', "-"))
}

fn export_json(s: &mut State) {
    let Some(st) = &s.store else { return };
    let mut body = serde_json::Value::Object(st.plan.clone());
    if let Some(at) = st.base.snapshot.get("takenAt") {
        body["snapshotTakenAt"] = at.clone();
    }
    let text = serde_json::to_string_pretty(&body).unwrap_or_default();
    save_download(s, &format!("crate-plan-{}.json", stamp()), &text);
}

fn export_markdown(s: &mut State) {
    let Some(st) = &s.store else { return };
    let now = crate::store::now_ms() / 1000;
    let mut lines = vec![
        t("plan.exportTitle"),
        String::new(),
        tr("plan.exportGenerated", &[("time", &format!("{} {}", crate::fmt::date(now), crate::fmt::time(now)))]),
        tr("plan.exportSnapshot", &[("time", &st.base.snapshot.get("takenAt").and_then(|v| v.as_str()).unwrap_or("–"))]),
        String::new(),
    ];
    for (ci, ch) in st.changes().iter().enumerate() {
        let at = ch["at"].as_i64().unwrap_or(0) / 1000;
        lines.push(format!("## {} {}", crate::fmt::time(at), st.change_title(ci)));
        lines.push(String::new());
        for oi in 0..ch["ops"].as_array().map_or(0, Vec::len) {
            lines.push(format!("- [ ] {}", st.op_text(ci, oi)));
        }
        lines.push(String::new());
    }
    save_download(s, "crate-plan.md", &lines.join("\n"));
}

fn head_row(th: &Theme, key: String, open: bool, time: String, title: El, count: String, undo: String, on_toggle: impl Fn(&mut State) + 'static, on_undo: impl Fn(&mut State) + 'static) -> El {
    row()
        .key(key.clone())
        .w_full()
        .gap(10.0)
        .px(12.0)
        .py(8.0)
        .items_center()
        .cursor(Cursor::Pointer)
        .on_press(on_toggle)
        .child(chev(th, open))
        .child(text(time).font(theme::nums(theme::body())).color(th.muted))
        .child(title.grow(1.0).shrink())
        .child(text(count).font(theme::small()).color(th.muted))
        .child(ui::button(th, format!("{key}-undo"), undo, Kind::Ghost, Size::Tiny, true, on_undo))
}

fn change_box(th: &Theme, key: String, issue: bool, head: El, body: Option<El>) -> El {
    let mut b = col().key(key).w_full().fill(th.panel).border(1.0, if issue { th.danger } else { th.border }).radius(8.0).child(head);
    if let Some(body) = body {
        b = b.child(body);
    }
    b
}

fn ops_list(children: Vec<El>) -> El {
    col().w_full().gap(3.0).pl(46.0).pr(16.0).pt(4.0).pb(10.0).children(children)
}

fn summary(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let skip = st.rules_now().map(|r| r.skip.clone()).unwrap_or_default();
    let label = |id: i64| st.track_label(id);
    let op_text = |ci: usize, oi: usize| st.op_text(ci, oi);
    let groups = summarize_plan(&Ctx { changes: st.changes(), base: &st.base, eff: &st.eff, skip: &skip, track_label: &label, op_text: &op_text });
    let mut list = col().key("plan-groups").w_full().gap(8.0);
    for g in groups {
        let open = s.plan_view.open_groups.contains(&g.key);
        let n_ops: usize = g.items.iter().map(|i| i.ops.len()).sum();
        let mixed = g.items.iter().any(|i| i.moved_out) && g.items.iter().any(|i| !i.moved_out);
        let mut title = row().items_center().child(text(g.title.clone()).font(theme::body()).color(th.text).shrink().truncate());
        if !g.meta.is_empty() {
            title = title.child(text(format!(" · {}", g.meta)).font(theme::small()).color(th.muted).shrink().truncate());
        }
        if g.issues > 0 {
            title = title.child(tag(th, trn(g.issues as i64, "plan.issueCount", &[]), true));
        }
        let key = g.key.clone();
        let all_ops: Vec<OpRef> = g.items.iter().flat_map(|i| i.ops.clone()).collect();
        let (n_items, gtitle) = (g.items.len(), g.title.clone());
        let head = head_row(
            th,
            format!("g-{}", g.key),
            open,
            crate::fmt::time(g.at / 1000),
            title,
            trn(g.items.len() as i64, "plan.itemCount", &[]),
            if g.items.len() > 1 { t("plan.undoAll") } else { t("common.undo") },
            move |s| {
                if !s.plan_view.open_groups.remove(&key) {
                    s.plan_view.open_groups.insert(key.clone());
                }
            },
            move |s| undo_items(s, all_ops.clone(), n_items, gtitle.clone()),
        )
        .help(trn(n_ops as i64, "plan.actionCount", &[]));
        let body = open.then(|| {
            ops_list(
                g.items
                    .iter()
                    .map(|it| {
                        let mut line = row().items_center().child(text(it.text.clone()).font(theme::small()).color(if it.issue.is_some() { th.danger } else { th.muted }).shrink().truncate());
                        if it.moved_out && mixed {
                            line = line.child(tag(th, t("plan.removedFromSource"), false));
                        }
                        if let Some(i) = &it.issue {
                            line = line.child(tag(th, i.clone(), true));
                        }
                        let (ops, txt) = (it.ops.clone(), it.text.clone());
                        let tip = it.ops.iter().map(|r| st.op_text(r.0, r.1)).collect::<Vec<_>>().join("\n");
                        row()
                            .key(format!("it-{}", it.key))
                            .w_full()
                            .gap(8.0)
                            .items_center()
                            .child(line.grow(1.0).shrink())
                            .child(ui::button(th, format!("it-{}-undo", it.key), t("common.undo"), Kind::Ghost, Size::Tiny, true, move |s| undo_items(s, ops.clone(), 1, txt.clone())).help(tip))
                    })
                    .collect(),
            )
        });
        list = list.child(change_box(th, format!("gb-{}", g.key), g.issues > 0, head, body));
    }
    list
}

fn history(s: &State, th: &Theme) -> El {
    let st = s.store.as_ref().unwrap();
    let mut list = col().key("plan-changes").w_full().gap(8.0);
    let changes = st.changes();
    for ci in (0..changes.len()).rev() {
        let ch = &changes[ci];
        let id = crate::model::value_text(ch.get("id"));
        let issues: Vec<&crate::model::apply::Issue> = st.eff.issues.iter().filter(|i| i.change == ci).collect();
        let open = s.plan_view.open.contains(&id);
        let n = ch["ops"].as_array().map_or(0, Vec::len);
        let (k1, k2) = (id.clone(), id.clone());
        let head = head_row(
            th,
            format!("c-{id}"),
            open,
            crate::fmt::time(ch["at"].as_i64().unwrap_or(0) / 1000),
            text(st.change_title(ci)).font(theme::body()).color(th.text).truncate(),
            trn(n as i64, "plan.actionCount", &[]),
            t("common.undo"),
            move |s| {
                if !s.plan_view.open.remove(&k1) {
                    s.plan_view.open.insert(k1.clone());
                }
            },
            move |s| {
                if let Some(st) = &mut s.store {
                    st.undo(Some(&k2));
                }
            },
        );
        let body = open.then(|| {
            ops_list(
                (0..n)
                    .map(|oi| {
                        let issue = issues.iter().find(|i| i.op == oi);
                        let mut line = row().key(format!("op-{id}-{oi}")).items_center().child(text(st.op_text(ci, oi)).font(theme::small()).color(if issue.is_some() { th.danger } else { th.muted }).shrink().truncate());
                        if let Some(i) = issue {
                            line = line.child(tag(th, i.message.clone(), true));
                        }
                        line
                    })
                    .collect(),
            )
        });
        list = list.child(change_box(th, format!("cb-{id}"), !issues.is_empty(), head, body));
    }
    list
}

/// The toolbar: how many changes, summary or history, then restoring the last backup, more actions
/// and Apply to Serato.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let changes = st.changes();
    let n_ops: usize = changes.iter().map(|c| c["ops"].as_array().map_or(0, Vec::len)).sum();
    let mut leading = vec![text(trn(changes.len() as i64, "plan.changeCount", &[])).font(theme::small()).color(th.muted).help(trn(n_ops as i64, "plan.actionCountHint", &[]))];
    if !changes.is_empty() {
        let m = mode(s).to_string();
        let seg = |key: &'static str, label: String| ui::seg(th, format!("mode-{key}"), label, m == key, None, move |s: &mut State| s.prefs.set_str("plan.mode", key));
        leading.push(ui::segmented(th).child(seg("summary", t("common.summary"))).child(seg("history", t("common.history"))).help(if m == "summary" { t("plan.summaryHint") } else { t("plan.historyHint") }));
    }
    let mut trailing = Vec::new();
    if let Some(b) = &s.last_backup {
        let b = b.clone();
        trailing.push(ui::button(th, "plan-restore", t("common.restoreLastBackup"), Kind::Ghost, Size::Small, true, move |s| apply::ask_restore(s, b.clone())).help(crate::fmt::short_path(s.last_backup.as_deref().unwrap_or(""))));
    }
    trailing.push(
        el().key("plan-more")
            .px(10.0)
            .h(28.0)
            .radius(7.0)
            .center()
            .fill(th.panel2)
            .border(1.0, th.border)
            .hover_fill(th.hover)
            .cursor(Cursor::Pointer)
            .help(t("plan.moreActions"))
            .on_press(more_menu)
            .child(text("⋯").font(theme::medium()).color(th.text)),
    );
    trailing.push(ui::button(th, "plan-apply", t("common.applyToSeratoMenu"), Kind::Primary, Size::Small, !changes.is_empty(), apply::open));
    crate::shell::toolbar(s, th, leading, trailing)
}

pub fn view(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return el() };
    let changes = st.changes();
    let mut inner = col().key("plan-inner").w_full().max_w(960.0).self_center().padding(16.0);
    if !changes.is_empty() {
        inner = inner.child(
            row()
                .w_full()
                .gap(8.0)
                .items_center()
                .px(12.0)
                .py(10.0)
                .mb(16.0)
                .radius(8.0)
                .fill(th.accent_soft)
                .child(text(t("plan.pendingNote")).font(theme::strong()).color(th.text))
                .child(text(t("plan.applyHint")).font(theme::small()).color(th.muted).shrink().wrap()),
        );
    }
    let chips = row().flex_wrap().gap(6.0).shrink().children(apply::count_kinds(changes).into_iter().map(|(k, n)| {
        el().px(10.0).py(2.0).radius(999.0).fill(th.panel2).border(1.0, th.border).child(text(format!("{} {n}", apply::kind_label(&k, false))).font(theme::small()).color(th.text))
    }));
    if !changes.is_empty() {
        inner = inner.child(row().key("plan-summary").w_full().mb(14.0).child(chips.grow(1.0)));
    }
    if !st.eff.issues.is_empty() {
        inner = inner.child(el().w_full().px(12.0).py(10.0).mb(10.0).radius(8.0).fill(th.danger_soft).child(text(trn(st.eff.issues.len() as i64, "plan.issues", &[])).font(theme::small()).color(th.danger)));
    }
    if changes.is_empty() {
        inner = inner.child(el().w_full().py(40.0).center().child(text(t("plan.empty")).font(theme::body()).color(th.muted)));
    } else {
        let m = mode(s).to_string();
        inner = inner
            .child(text(if m == "summary" { t("plan.summaryHint") } else { t("plan.historyHint") }).font(theme::small()).color(th.muted).wrap().mb(10.0))
            .child(if m == "summary" { summary(s, th) } else { history(s, th) });
    }
    let _ = plan_summary::paired_remove;
    let _ = Color::TRANSPARENT;
    col().key("view-plan").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(inner)
}
