//! Unsorted crates (unsorted.js): which crates hold songs that still need sorting, and tidying them
//! all under "Inbox". A song counts as sorted once it sits in any crate that is not unsorted.

use crate::app::State;
use crate::i18n::{t, tr, trn};
use crate::modal::{self, Action, Modal, PickDialog, PickFor, PromptFor};
use crate::model::analysis::{AutoRule, effective_path, live_tracks};
use crate::model::{Eff, Id, norm, path_key, value_text};
use crate::picker::Picker;
use crate::store::Store;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{El, TextStyle, Tx, col, el, row, text};
use serde_json::{Value, json};
use std::collections::HashMap;

pub const INBOX: &str = "Inbox";
const LOOSE_NAMES: [&str; 2] = ["Unsorted songs", "未分類單曲"];

fn loose_name() -> String {
    t("unsorted.looseCrateName")
}

pub fn inbox_id(eff: &Eff) -> Option<Id> {
    eff.children_of(&eff.root_id).iter().find(|id| norm(&eff.crates[*id].name) == norm(INBOX)).cloned()
}

fn is_under(eff: &Eff, id: &Id, ancestor: &Id) -> bool {
    let mut cur = Some(id.clone());
    while let Some(c) = cur.filter(|c| eff.crates.contains_key(c)) {
        if c == *ancestor {
            return true;
        }
        cur = Some(eff.crates[&c].parent.clone());
    }
    false
}

/// Top-most unsorted crates (their sub-crates are unsorted too), Inbox first.
pub fn unsorted_roots(st: &Store) -> Vec<Id> {
    let Some(rules) = st.rules_now() else { return Vec::new() };
    let eff = &st.eff;
    let inbox = inbox_id(eff);
    let mut roots: Vec<Id> = rules.skip.iter().filter(|id| eff.crates.get(*id).is_some_and(|c| !rules.skip.contains(&c.parent))).cloned().collect();
    roots.sort_by(|a, b| (Some(a) != inbox.as_ref()).cmp(&(Some(b) != inbox.as_ref())).then_with(|| eff.path_of(a).cmp(&eff.path_of(b))));
    roots
}

fn subtree_songs(eff: &Eff, id: &Id) -> usize {
    crate::model::analysis::subtree_ids(eff, id).iter().flat_map(|c| eff.members_of(c).iter().copied()).collect::<std::collections::HashSet<_>>().len()
}

/// Ops that put every unsorted crate under Inbox (empty TBD / Temp containers are emptied into it and
/// removed) and collect songs in no crate into the loose-songs crate under Inbox: (ops, crates moved,
/// containers removed, loose songs).
pub fn consolidate_ops(st: &Store) -> (Vec<Value>, usize, Vec<String>, usize) {
    let eff = &st.eff;
    let Some(rules) = st.rules_now() else { return (Vec::new(), 0, Vec::new(), 0) };
    let mut ops = Vec::new();
    let inbox = match inbox_id(eff) {
        Some(i) => i,
        None => {
            let op = Store::op_create(INBOX, &eff.root_id);
            let id = Id::from_value(&op["id"]).unwrap_or(Id::Num(-1));
            ops.push(op);
            id
        }
    };
    let mut taken: HashMap<String, Id> = eff.children_of(&inbox).iter().map(|id| (norm(&eff.crates[id].name), id.clone())).collect();
    let mut move_in = |ops: &mut Vec<Value>, id: &Id| {
        let key = norm(&eff.crates[id].name);
        match taken.get(&key) {
            Some(into) => ops.push(Store::op_merge(id, into)),
            None => {
                ops.push(st.op_move(id, &inbox, None));
                taken.insert(key, id.clone());
            }
        }
    };
    let roots: Vec<Id> = unsorted_roots(st).into_iter().filter(|id| *id != inbox && !is_under(eff, id, &inbox)).collect();
    let mut emptied = Vec::new();
    let mut moved = 0;
    for id in &roots {
        let kids = eff.children_of(id).to_vec();
        if matches!(rules.auto.get(id), Some(AutoRule::Inbox)) && eff.members_of(id).is_empty() && !kids.is_empty() {
            for k in &kids {
                move_in(&mut ops, k);
            }
            moved += kids.len();
            emptied.push(id.clone());
        } else {
            move_in(&mut ops, id);
            moved += 1;
        }
    }
    for id in &emptied {
        ops.push(Store::op_delete(id));
    }
    // Only songs in the music folders: not rekordbox samples, demo tracks or Desktop files.
    let lib_roots: Vec<String> = st.folder_scan.as_ref().and_then(|s| s["roots"].as_array()).into_iter().flatten().filter_map(Value::as_str).map(|r| format!("{}/", path_key(r))).collect();
    let loose: Vec<i64> = live_tracks(&st.base, eff)
        .filter(|t| eff.crates_of(t.id).is_empty() && (t.exists || eff.relocated.contains_key(&t.id)))
        .filter(|t| {
            let p = path_key(effective_path(eff, t));
            lib_roots.iter().any(|r| p.starts_with(r))
        })
        .map(|t| t.id)
        .collect();
    if !loose.is_empty() {
        let target = match LOOSE_NAMES.iter().find_map(|n| taken.get(&norm(n)).cloned()) {
            Some(t) => t,
            None => {
                let op = Store::op_create(&loose_name(), &inbox);
                let id = Id::from_value(&op["id"]).unwrap_or(Id::Num(-1));
                ops.push(op);
                id
            }
        };
        ops.extend(loose.iter().map(|a| Store::op_add(&target, *a)));
    }
    (ops, moved, emptied.iter().map(|id| eff.path_of(id)).collect(), loose.len())
}

fn consolidate(s: &mut State) {
    let Some(st) = &s.store else { return };
    let (ops, moved, removed, loose) = consolidate_ops(st);
    if moved == 0 && loose == 0 {
        crate::app::toast(s, t("unsorted.allUnderInbox"), false);
        return;
    }
    let mut parts = Vec::new();
    if moved > 0 {
        parts.push(trn(moved as i64, "unsorted.cratesWillMove", &[("inbox", &INBOX)]));
    }
    if !removed.is_empty() {
        let names = removed.iter().map(|n| tr("sep.quoted", &[("name", n)])).collect::<Vec<_>>().join(&t("sep.comma"));
        parts.push(tr("unsorted.deleteOnceEmpty", &[("names", &names)]));
    }
    if loose > 0 {
        parts.push(trn(loose as i64, "unsorted.looseSongsWillMove", &[("crate", &format!("{INBOX} / {}", loose_name()))]));
    }
    let msg = parts.join(&t("sep.semicolon")) + &t("unsorted.planNote");
    let title = json!({ "key": "unsorted.consolidateChange", "params": { "inbox": INBOX } });
    modal::confirm(s, t("unsorted.consolidateConfirm"), msg, t("common.addToPlan"), false, Action::Commit(title, ops));
}

pub fn open(s: &mut State) {
    s.modal = Some(Modal::Unsorted);
    // The count of songs in no crate needs the music folders' scan.
    if let Some(st) = &mut s.store
        && st.folder_scan.is_none()
        && !st.folders_loading
    {
        st.load_folders(false);
    }
}

/// A name typed for a new crate under Inbox: None when it can be used.
pub fn validate_new(s: &State, name: &str) -> Option<String> {
    let st = s.store.as_ref()?;
    let inbox = inbox_id(&st.eff)?;
    st.eff.children_of(&inbox).iter().any(|id| norm(&st.eff.crates[id].name) == norm(name)).then(|| tr("unsorted.nameTaken", &[("inbox", &INBOX)]))
}

pub fn create_under(s: &mut State, name: String) {
    let Some(st) = &mut s.store else { return };
    let mut ops = Vec::new();
    let parent = match inbox_id(&st.eff) {
        Some(i) => i,
        None => {
            let op = Store::op_create(INBOX, &st.eff.root_id);
            let id = Id::from_value(&op["id"]).unwrap_or(Id::Num(-1));
            ops.push(op);
            id
        }
    };
    ops.push(Store::op_create(&name, &parent));
    st.commit(json!({ "key": "unsorted.newCrateChange", "params": { "crate": format!("{INBOX} / {name}") } }), ops, false);
    s.modal = Some(Modal::Unsorted);
}

/// A crate picked to count as unsorted.
pub fn on_picked(s: &mut State, id: Id) {
    let Some(st) = &mut s.store else { return };
    let auto = st.rules_now().is_some_and(|r| r.auto.contains_key(&id));
    st.set_classify_override(&value_text(Some(&id.to_value())), if auto { None } else { Some("skip") });
    s.modal = Some(Modal::Unsorted);
}

pub fn view(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return el() };
    let Some(rules) = st.rules_now() else { return el() };
    let eff = &st.eff;
    let roots = unsorted_roots(st);
    let (_, moved, _, loose) = consolidate_ops(st);
    let mut body = vec![text(tr("unsorted.explanation", &[("inbox", &INBOX)])).font(theme::body()).color(th.muted).wrap()];
    if moved > 0 || loose > 0 {
        let mut parts = Vec::new();
        if moved > 0 {
            parts.push(trn(moved as i64, "unsorted.cratesOutsideInbox", &[("inbox", &INBOX)]));
        }
        if loose > 0 {
            parts.push(trn(loose as i64, "unsorted.looseSongs", &[]));
        }
        body.push(
            row()
                .w_full()
                .gap(10.0)
                .px(12.0)
                .py(8.0)
                .radius(8.0)
                .items_center()
                .fill(theme::mix_srgb(th.panel, th.st_unsorted, 0.07))
                .border(1.0, th.st_unsorted.alpha(0.12))
                .child(text(parts.join(&t("sep.comma")) + &t("sep.period")).font(theme::small()).color(th.text).grow(1.0).shrink().wrap())
                .child(ui::button(th, "un-tidy", tr("unsorted.consolidateMenu", &[("inbox", &INBOX)]), Kind::Primary, Size::Small, true, consolidate)),
        );
    }
    body.push(ui::section_label(th, &tr("unsorted.listTitle", &[("n", &roots.len())])));
    let mut list = col().w_full().max_h(240.0).scroll(rune::ScrollSpec { stick_bottom: false }).radius(12.0).fill(th.panel2).border(1.0, th.border);
    if roots.is_empty() {
        list = list.child(el().w_full().padding(12.0).child(text(t("unsorted.empty")).font(theme::small()).color(th.muted)));
    }
    for (i, id) in roots.iter().enumerate() {
        let key = value_text(Some(&id.to_value()));
        let auto = rules.auto.get(id);
        let reason = if rules.overrides.get(&key).map(String::as_str) == Some("skip") {
            t("unsorted.reasonManual")
        } else {
            match auto {
                Some(AutoRule::Inbox) => t("unsorted.reasonInbox"),
                Some(AutoRule::Folder { .. }) => t("unsorted.reasonFolder"),
                None => t("common.unsortedCrate"),
            }
        };
        let kids = eff.children_of(id).len();
        let mut sub = trn(subtree_songs(eff, id) as i64, "common.songs", &[]);
        if kids > 0 {
            sub.push_str(&format!("{}{}", t("sep.dot"), trn(kids as i64, "common.childCrates", &[])));
        }
        if let Some(AutoRule::Folder { dir, n, total }) = auto {
            sub.push_str(&format!("{}{}", t("sep.dot"), tr("unsorted.folderMatch", &[("n", n), ("total", total), ("dir", &crate::fmt::short_path(dir))])));
        }
        let has_auto = auto.is_some();
        let k2 = key.clone();
        list = list.child(
            row()
                .key(format!("un-{i}"))
                .w_full()
                .gap(10.0)
                .px(14.0)
                .py(8.0)
                .items_center()
                .border_sides([0.0, 0.0, if i + 1 < roots.len() { 1.0 } else { 0.0 }, 0.0], th.border_soft)
                .child(
                    col()
                        .grow(1.0)
                        .shrink()
                        .min_w(0.0)
                        .child(row().gap(6.0).items_center().child(text(eff.path_of(id)).font(theme::body()).color(th.text).truncate().shrink()).child(el().px(6.0).h(17.0).radius(4.0).center().fill(th.warn_soft).child(text(reason).font(TextStyle::new(11.0, 500.0)).color(th.warn))))
                        .child(text(sub).font(theme::small()).color(th.muted).truncate()),
                )
                .child(
                    ui::button(th, format!("un-rm-{i}"), t("common.remove"), Kind::Ghost, Size::Small, true, move |s: &mut State| {
                        if let Some(st) = &mut s.store {
                            st.set_classify_override(&k2, if has_auto { Some("count") } else { None });
                        }
                    })
                    .help(t("unsorted.unmarkHint")),
                ),
        );
    }
    body.push(list);
    let mut actions_row = row()
        .w_full()
        .gap(8.0)
        .pt(4.0)
        .child(ui::button_tx(th, "un-new", tr("unsorted.addNewCrate", &[("inbox", &INBOX)]), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
            modal::prompt(s, tx, tr("unsorted.newCrateTitle", &[("inbox", &INBOX)]), String::new(), t("unsorted.newCratePlaceholder"), t("unsorted.create"), PromptFor::NewUnderInbox);
        }))
        .child(ui::button_tx(th, "un-mark", t("unsorted.markExisting"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
            let exclude = s.store.as_ref().and_then(|st| st.rules_now()).map(|r| r.skip.clone()).unwrap_or_default();
            s.modal = Some(Modal::PickCrate(PickDialog { title: t("unsorted.markPickerTitle"), picker: Picker::default(), purpose: PickFor::MarkUnsorted, exclude, allow_create: false }));
            tx.focus_when_shown("pick-dialog-input", false);
        }));
    if !rules.overrides.is_empty() {
        actions_row = actions_row.child(ui::button(th, "un-reset", t("unsorted.restoreDefaults"), Kind::Ghost, Size::Small, true, |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.save_classify_overrides(HashMap::new());
            }
        }));
    }
    body.push(actions_row);
    if inbox_id(eff).is_none() {
        body.push(text(tr("unsorted.noInbox", &[("inbox", &INBOX)])).font(theme::small()).color(th.muted).wrap());
    }
    modal::frame(th, &t("unsorted.title"), true, body, vec![ui::button(th, "un-done", t("common.done"), Kind::Primary, Size::Normal, true, modal::close)])
}
