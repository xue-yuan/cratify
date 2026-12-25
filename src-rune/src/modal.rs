//! Dialogs over the window (ui.js modal / confirmDialog): one at a time, Escape or the backdrop
//! closes it. A confirm runs its action when confirmed.

use crate::app::State;
use crate::i18n::t;
use crate::model::plan_summary::OpRef;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Color, El, TextStyle, col, el, row, text};

/// What a confirmed dialog does.
#[derive(Clone)]
pub enum Action {
    ClearPlan,
    /// Takes these ops out of the plan (an item with what depends on it); the label for the toast.
    UndoOps(Vec<OpRef>, String),
    RestoreBackup(String),
    DeleteCrate(crate::model::Id),
    RemoveMissing(Vec<i64>),
    /// Stages this change (title, ops) once confirmed.
    Commit(serde_json::Value, Vec<serde_json::Value>),
}

pub struct Confirm {
    pub title: String,
    pub message: String,
    pub ok: String,
    pub danger: bool,
    pub action: Action,
}

pub enum Modal {
    Confirm(Confirm),
    Apply(crate::apply::ApplyDialog),
    PickCrate(PickDialog),
    Import(crate::import::ImportDialog),
    Trash(crate::views::folders::TrashDialog),
    Prompt(Prompt),
    Tags(Box<crate::tags::TagDialog>),
    Color(crate::tags::ColorDialog),
    RenameValue(crate::views::songinfo::RenameValue),
    Spellings(crate::views::songinfo::Spellings),
    Spectrum(crate::spectrum::SpectrumDialog),
    Note(crate::notes::NoteDialog),
    PickSong(crate::notes::SongPicker),
    Settings(crate::settings::SettingsDialog),
    MusicFolders(crate::settings::MusicFoldersDialog),
    Unsorted,
    Shortcuts,
}

/// What a name typed in the prompt is for.
#[derive(Clone)]
pub enum PromptFor {
    NewCrate(crate::model::Id),
    Rename(crate::model::Id),
    NewUnderInbox,
    CueName(i64, usize),
}

pub struct Prompt {
    pub title: String,
    pub edit: rune::TextEdit,
    pub placeholder: String,
    pub ok: String,
    pub error: Option<String>,
    pub purpose: PromptFor,
}

/// Asks for a name (a new crate, a rename).
pub fn prompt(s: &mut State, tx: &mut rune::Tx, title: String, value: String, placeholder: String, ok: String, purpose: PromptFor) {
    let mut edit = rune::TextEdit::new(&value);
    edit.set_selection(0, value.len());
    s.modal = Some(Modal::Prompt(Prompt { title, edit, placeholder, ok, error: None, purpose }));
    tx.focus_when_shown("prompt-input", false);
}

fn submit_prompt(s: &mut State) {
    let Some(Modal::Prompt(p)) = &s.modal else { return };
    let value = p.edit.text.trim().to_string();
    let purpose = p.purpose.clone();
    if value.is_empty() && !matches!(purpose, PromptFor::CueName(..)) {
        return;
    }
    if let Some(err) = crate::views::structure::validate_prompt(s, &purpose, &value) {
        if let Some(Modal::Prompt(p)) = &mut s.modal {
            p.error = Some(err);
        }
        return;
    }
    s.modal = None;
    crate::views::structure::on_prompt(s, purpose, value);
}

/// What a crate picked in the dialog is for.
#[derive(Clone, Copy, PartialEq)]
pub enum PickFor {
    SortSource,
    AddPin,
    AddToCrate,
    TracksCopy,
    TracksMove,
    MoveCrate,
    MergeCrate,
    TagScope,
    MarkUnsorted,
}

pub struct PickDialog {
    pub title: String,
    pub picker: crate::picker::Picker,
    pub purpose: PickFor,
    pub exclude: std::collections::HashSet<crate::model::Id>,
    pub allow_create: bool,
}

const PICK: crate::picker::Spec = crate::picker::Spec {
    key: "pick-dialog",
    get: |s| match &mut s.modal {
        Some(Modal::PickCrate(d)) => Some(&mut d.picker),
        _ => None,
    },
    read: |s| match &s.modal {
        Some(Modal::PickCrate(d)) => Some(&d.picker),
        _ => None,
    },
    opts: |s| match &s.modal {
        Some(Modal::PickCrate(d)) => crate::picker::Opts { allow_create: d.allow_create, exclude: d.exclude.clone(), active: Default::default(), placeholder: t(if matches!(d.purpose, PickFor::MoveCrate) { "crates.chooseParent" } else { "picker.placeholder" }), inline: true },
        _ => Default::default(),
    },
    pick: |s, id, _tx| {
        if let Some(Modal::PickCrate(d)) = s.modal.take() {
            match d.purpose {
                PickFor::SortSource | PickFor::AddPin | PickFor::AddToCrate => crate::views::inbox::on_picked(s, d.purpose, id),
                PickFor::TagScope => crate::views::songinfo::on_picked(s, id),
                PickFor::MarkUnsorted => crate::unsorted::on_picked(s, id),
                _ => crate::views::structure::on_picked(s, d.purpose, id),
            }
        }
    },
};

pub fn confirm(s: &mut State, title: String, message: String, ok: String, danger: bool, action: Action) {
    s.modal = Some(Modal::Confirm(Confirm { title, message, ok, danger, action }));
}

pub fn close(s: &mut State) {
    // An apply in progress cannot be closed: it ends on its own.
    if let Some(Modal::Apply(a)) = &s.modal
        && a.running()
    {
        return;
    }
    s.modal = None;
}

fn run(s: &mut State) {
    let Some(Modal::Confirm(c)) = s.modal.take() else { return };
    match c.action {
        Action::ClearPlan => {
            if let Some(st) = &mut s.store {
                st.clear_plan();
            }
        }
        Action::UndoOps(ops, label) => {
            if let Some(st) = &mut s.store {
                let drop: Vec<OpRef> = ops;
                // Ops are identified by place; mark the ones to drop, then take them out.
                let marked: Vec<serde_json::Value> = drop.iter().map(|r| st.changes()[r.0]["ops"][r.1].clone()).collect();
                st.revert_ops(|o| marked.contains(o));
                st.toast(crate::i18n::tr("common.undone", &[("label", &label)]));
            }
        }
        Action::RestoreBackup(path) => crate::apply::restore(s, path),
        Action::DeleteCrate(id) => crate::views::structure::do_delete_crate(s, id),
        Action::RemoveMissing(ids) => crate::views::cleanup::remove_missing(s, ids),
        Action::Commit(title, ops) => {
            if let Some(st) = &mut s.store {
                st.commit(title, ops, false);
            }
        }
    }
}

/// The dialog's frame: title, body, actions at the bottom right.
pub fn frame(th: &Theme, title: &str, wide: bool, body: Vec<El>, actions: Vec<El>) -> El {
    col()
        .key("modal")
        .w(if wide { 640.0 } else { 440.0 })
        .max_h_full()
        .fill(th.panel)
        .border(1.0, th.border)
        .radius(14.0)
        .padding(20.0)
        .gap(12.0)
        .on_press(|_: &mut State| {}) // presses inside do not reach the backdrop
        .child(text(title).font(TextStyle::new(15.0, 600.0)).color(th.text))
        .children(body)
        .child(row().gap(8.0).justify_end().mt(4.0).children(actions))
}

pub fn view(s: &State, th: &Theme) -> Option<El> {
    let m = s.modal.as_ref()?;
    let dialog = match m {
        Modal::Confirm(c) => frame(
            th,
            &c.title,
            false,
            vec![text(c.message.as_str()).font(theme::body()).color(th.muted).wrap()],
            vec![
                ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, close),
                ui::button(th, "modal-ok", c.ok.as_str(), if c.danger { Kind::Danger } else { Kind::Primary }, Size::Normal, true, run),
            ],
        ),
        Modal::Apply(a) => crate::apply::view(s, th, a),
        Modal::Import(d) => crate::import::view(s, th, d),
        Modal::Tags(d) => crate::tags::tags_view(s, th, d),
        Modal::Color(d) => crate::tags::color_view(th, d),
        Modal::RenameValue(d) => crate::views::songinfo::rename_view(s, th, d),
        Modal::Spellings(d) => crate::views::songinfo::spellings_view(th, d),
        Modal::Spectrum(d) => crate::spectrum::view(th, d),
        Modal::Note(d) => crate::notes::note_view(s, th, d),
        Modal::Settings(d) => crate::settings::view(s, th, d),
        Modal::Unsorted => crate::unsorted::view(s, th),
        Modal::Shortcuts => crate::views::guide::shortcuts_view(th),
        Modal::MusicFolders(d) => crate::settings::folders_view(th, d),
        Modal::PickSong(p) => crate::notes::song_pick_view(s, th, p),
        Modal::Trash(d) => crate::views::folders::trash_view(th, d),
        Modal::PickCrate(d) => {
            let mut body = Vec::new();
            if d.purpose == PickFor::MoveCrate {
                let at_top = s.store.as_ref().zip(crate::views::structure::selected_id(s)).is_some_and(|(st, id)| st.eff.crates.get(&id).is_some_and(|c| c.parent == st.eff.root_id));
                body.push(ui::button(th, "pick-top", t("crates.moveToTopButton"), Kind::Normal, Size::Normal, !at_top, |s: &mut State| {
                    let root = s.store.as_ref().map(|st| st.eff.root_id.clone());
                    s.modal = None;
                    if let Some(root) = root {
                        crate::views::structure::on_picked(s, PickFor::MoveCrate, root);
                    }
                }));
            }
            body.push(crate::picker::view(s, th, PICK));
            frame(th, &d.title, true, body, vec![ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, close)])
        }
        Modal::Prompt(p) => {
            let mut body = vec![rune::text_input(&p.edit, theme::body())
                .key("prompt-input")
                .single_line()
                .align_y(rune::Align::Center)
                .placeholder(p.placeholder.as_str(), th.muted)
                .w_full()
                .h(34.0)
                .min_h(34.0)
                .px(10.0)
                .radius(8.0)
                .fill(th.field)
                .border(1.0, if p.error.is_some() { th.danger } else { th.border })
                .on_edit(|s: &mut State| match &mut s.modal {
                    Some(Modal::Prompt(p)) => {
                        p.error = None;
                        &mut p.edit
                    }
                    _ => &mut s.scratch_edit,
                })
                .on_submit(|s: &mut State, _tx: &mut rune::Tx| submit_prompt(s))];
            if let Some(e) = &p.error {
                body.push(text(e.as_str()).font(theme::small()).color(th.danger));
            }
            frame(
                th,
                &p.title,
                false,
                body,
                vec![
                    ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, close),
                    ui::button(th, "modal-ok", p.ok.as_str(), Kind::Primary, Size::Normal, !p.edit.text.trim().is_empty(), submit_prompt),
                ],
            )
        }
    };
    Some(
        el().key("backdrop")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(Color::BLACK.alpha(0.45))
            .center()
            .padding(40.0)
            .on_press(close)
            .child(dialog),
    )
}
