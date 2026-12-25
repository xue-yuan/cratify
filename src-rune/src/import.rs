//! Adding files on disk to Serato (importSongs.js, plan op importTrack). Applying the plan writes
//! what Serato's own import writes; Serato reads the other tags and analyses the songs afterwards.

use crate::app::State;
use crate::i18n::{t, tr, trn};
use crate::modal::{self, Modal};
use crate::model::{Eff, Id, norm, on_other_drive, path_key};
use crate::picker::{self, Opts, Picker, Spec};
use crate::store::Store;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Cursor, El, TextStyle, Tx, el, row, text};
use serde_json::json;
use std::collections::HashSet;

/// A file to add: its path and whether a song by the same name is in Serato already.
#[derive(Clone)]
pub struct ImportFile {
    pub path: String,
    pub in_serato: bool,
}

pub struct ImportDialog {
    pub files: Vec<ImportFile>,
    pub folder_name: Option<String>,
    pub skip_lookalikes: bool,
    pub picker: Picker,
}

enum Choice {
    /// The folder's crate under Inbox (made when there is none).
    Folder,
    Crate(Id),
    LibraryOnly,
}

/// The top-level "Inbox" crate (new music goes under it), if there is one.
fn inbox_id(eff: &Eff) -> Option<Id> {
    eff.children_of(&eff.root_id).iter().find(|id| norm(&eff.crates[*id].name) == "inbox").cloned()
}

fn existing_folder_crate(eff: &Eff, folder: &str) -> Option<Id> {
    let inbox = inbox_id(eff)?;
    eff.children_of(&inbox).iter().find(|id| norm(&eff.crates[*id].name) == norm(folder)).cloned()
}

/// Asks where the files go, then puts them in the plan. `folder_name` is offered as a crate under
/// Inbox, like dragging the folder into Serato.
pub fn open(s: &mut State, tx: &mut Tx, files: Vec<ImportFile>, folder_name: Option<String>) {
    // Apply writes only the Mac's own drive: songs on other drives are dragged into Serato instead.
    let other = files.iter().filter(|f| on_other_drive(&f.path)).count();
    if other > 0 {
        crate::app::toast(s, trn(other as i64, "import.otherDriveSkipped", &[]), other == files.len());
        if other == files.len() {
            return;
        }
    }
    let Some(st) = &s.store else { return };
    let todo: Vec<ImportFile> = files.into_iter().filter(|f| !on_other_drive(&f.path) && st.planned(&f.path).is_none()).collect();
    if todo.is_empty() {
        crate::app::toast(s, t("import.alreadyPlanned"), false);
        return;
    }
    let skip = todo.iter().any(|f| f.in_serato);
    let focus = folder_name.is_none();
    s.modal = Some(Modal::Import(ImportDialog { files: todo, folder_name, skip_lookalikes: skip, picker: Picker::default() }));
    if focus {
        tx.focus_when_shown("import-pick-input", false);
    }
}

fn finish(s: &mut State, choice: Choice) {
    let Some(Modal::Import(d)) = s.modal.take() else { return };
    let Some(st) = &mut s.store else { return };
    let add: Vec<&ImportFile> = d.files.iter().filter(|f| !(d.skip_lookalikes && f.in_serato)).collect();
    if add.is_empty() {
        st.toast(t("import.allSkipped"));
        return;
    }
    let mut ops = Vec::new();
    let (crate_id, place) = match choice {
        Choice::LibraryOnly => (None, None),
        Choice::Crate(id) => {
            let label = st.crate_label(&id);
            (Some(id), Some(label))
        }
        Choice::Folder => {
            let folder = d.folder_name.clone().unwrap_or_default();
            let Some(inbox) = inbox_id(&st.eff) else { return };
            match existing_folder_crate(&st.eff, &folder) {
                Some(id) => {
                    let label = st.crate_label(&id);
                    (Some(id), Some(label))
                }
                None => {
                    let create = Store::op_create(&folder, &inbox);
                    let id = Id::from_value(&create["id"]);
                    ops.push(create);
                    (id, Some(format!("{} / {folder}", st.crate_label(&inbox))))
                }
            }
        }
    };
    ops.extend(add.iter().map(|f| Store::op_import(&f.path, crate_id.as_ref(), place.as_deref())));
    let title = match &place {
        Some(w) => json!({ "key": "import.buttonInto", "n": add.len(), "params": { "crate": w } }),
        None => json!({ "key": "import.title", "n": add.len() }),
    };
    st.commit(title, ops, false);
}

/// Takes files out of the plan's "add to Serato".
pub fn dont_add(s: &mut State, paths: &[String]) {
    let Some(st) = &mut s.store else { return };
    let keys: HashSet<String> = paths.iter().map(|p| path_key(p)).collect();
    let n = st.revert_ops(|op| op["type"] == "importTrack" && op["path"].as_str().is_some_and(|p| keys.contains(&path_key(p))));
    if n > 0 {
        st.toast(trn(n as i64, "import.cancelled", &[]));
    }
}

const PICK: Spec = Spec {
    key: "import-pick",
    get: |s| match &mut s.modal {
        Some(Modal::Import(d)) => Some(&mut d.picker),
        _ => None,
    },
    read: |s| match &s.modal {
        Some(Modal::Import(d)) => Some(&d.picker),
        _ => None,
    },
    opts: |_| Opts { allow_create: true, placeholder: t("import.otherCrate"), inline: true, ..Default::default() },
    pick: |s, id, _tx| finish(s, Choice::Crate(id)),
};

fn block_button(th: &Theme, key: &'static str, label: String, primary: bool, on: fn(&mut State)) -> El {
    row()
        .key(key)
        .w_full()
        .px(12.0)
        .py(8.0)
        .radius(8.0)
        .center()
        .fill(if primary { th.accent } else { th.panel2 })
        .border(1.0, if primary { th.accent } else { th.border })
        .hover_fill(if primary { th.accent } else { th.hover })
        .cursor(Cursor::Pointer)
        .on_press(on)
        .child(text(label).font(TextStyle::new(13.0, if primary { 600.0 } else { 500.0 })).color(if primary { th.accent_ink } else { th.text }))
}

pub fn view(s: &State, th: &Theme, d: &ImportDialog) -> El {
    let Some(st) = &s.store else { return el() };
    let mut body = vec![text(t("import.explanation")).font(theme::body()).color(th.muted).wrap()];
    let lookalikes = d.files.iter().filter(|f| f.in_serato).count();
    if lookalikes > 0 {
        let on = d.skip_lookalikes;
        body.push(
            row()
                .key("import-skip")
                .gap(6.0)
                .items_center()
                .cursor(Cursor::Pointer)
                .on_press(|s: &mut State| {
                    if let Some(Modal::Import(d)) = &mut s.modal {
                        d.skip_lookalikes = !d.skip_lookalikes;
                    }
                })
                .child(
                    el().w(14.0)
                        .h(14.0)
                        .radius(4.0)
                        .center()
                        .fill(if on { th.accent } else { th.field })
                        .border(1.0, if on { th.accent } else { th.border })
                        .child(text(if on { "✓" } else { "" }).font(TextStyle::new(10.0, 700.0)).color(th.accent_ink)),
                )
                .child(text(trn(lookalikes as i64, "import.skipLookalikes", &[])).font(theme::small()).color(th.text)),
        );
    }
    body.push(ui::section_label(th, &t("import.destination")));
    if let Some(folder) = &d.folder_name
        && inbox_id(&st.eff).is_some()
    {
        let label = if existing_folder_crate(&st.eff, folder).is_some() { tr("import.intoInbox", &[("name", folder)]) } else { tr("import.newInboxCrate", &[("name", folder)]) };
        body.push(block_button(th, "import-folder", label, true, |s| finish(s, Choice::Folder)));
    }
    body.push(picker::view(s, th, PICK));
    body.push(block_button(th, "import-library", t("import.libraryOnly"), false, |s| finish(s, Choice::LibraryOnly)));
    modal::frame(th, &trn(d.files.len() as i64, "import.title", &[]), true, body, vec![ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close)])
}
