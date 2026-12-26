//! The views, one per tab (and Notes, the Guide), each a port of the web front end's view.

pub mod cleanup;
pub mod folders;
pub mod guide;
pub mod inbox;
pub mod notesview;
mod overview;
pub mod plan;
pub mod qualitycheck;
pub mod songinfo;
pub mod structure;

use crate::app::{State, ViewId};
use crate::theme::Theme;
use rune::{Cx, El};

/// The toolbar over the open view (shell::toolbar with the view's own controls).
pub fn toolbar(s: &State, th: &Theme) -> El {
    match s.view {
        ViewId::Home => overview::toolbar(s, th),
        ViewId::Inbox => inbox::toolbar(s, th),
        ViewId::Folders => folders::toolbar(s, th),
        ViewId::Structure => structure::toolbar(s, th),
        ViewId::Tags => songinfo::toolbar(s, th),
        ViewId::Cleanup => cleanup::toolbar(s, th),
        ViewId::Quality => qualitycheck::toolbar(s, th),
        ViewId::Plan => plan::toolbar(s, th),
        ViewId::Notes => notesview::toolbar(s, th),
        _ => crate::shell::toolbar(s, th, Vec::new(), Vec::new()),
    }
}

/// What the open view puts over everything (a menu, suggestions under a field).
pub fn overlay(s: &State, th: &Theme) -> Option<El> {
    match s.view {
        ViewId::Inbox => inbox::overlay(s, th),
        ViewId::Tags => songinfo::overlay(s, th),
        _ => None,
    }
}

/// How pages come and go: in from the side the sidebar moved to (below: the right), out the other.
pub fn page_transition(s: &State) -> rune::Transition {
    rune::Transition::push(if s.view_dir >= 0 { rune::Edge::Trailing } else { rune::Edge::Leading })
}

pub fn view(s: &State, th: &Theme, cx: &mut Cx<State>) -> El {
    let _ = cx;
    let w = crate::shell::content_w(s);
    let page = match s.view {
        ViewId::Home => overview::view(s, th, w),
        ViewId::Plan => plan::view(s, th),
        ViewId::Inbox => inbox::view(s, th),
        ViewId::Folders => folders::view(s, th),
        ViewId::Structure => structure::view(s, th),
        ViewId::Tags => songinfo::view(s, th),
        ViewId::Cleanup => cleanup::view(s, th),
        ViewId::Quality => qualitycheck::view(s, th),
        ViewId::Notes => notesview::view(s, th),
        ViewId::Guide => guide::view(s, th),
    };
    page.transition(page_transition(s))
}

/// Keys for the open view (none of them while a text field has focus).
pub fn on_key(s: &mut State, e: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    match s.view {
        ViewId::Inbox => inbox::on_key(s, e, tx),
        ViewId::Folders => folders::on_key(s, e, tx),
        ViewId::Structure => structure::on_key(s, e, tx),
        ViewId::Tags => songinfo::on_key(s, e, tx),
        ViewId::Quality => qualitycheck::on_key(s, e, tx),
        ViewId::Notes => notesview::on_key(s, e, tx),
        _ => false,
    }
}

/// Opens the Apply to Serato dialog.
pub fn open_apply(s: &mut State) {
    crate::apply::open(s);
}
