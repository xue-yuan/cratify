//! The native menu bar (as the Tauri app's): Cratify › Settings… ⌘,; View: reload ⌘R, the tabs on
//! ⌘1–8, previous / next tab ⌘⇧[ ⌘⇧]. Rune adds the App menu's own items and the Edit and Window
//! menus; `labels` names those. Every title follows the interface language: `rebuild` after a switch.

use crate::app::State;
use crate::i18n::t;
use rune::{App, AppHandle, MenuItem, Shortcut, Tx};
use std::cell::RefCell;

const VIEWS: [(&str, &str); 8] = [
    ("home", "tab.overview"),
    ("new", "tab.newMusic"),
    ("structure", "tab.crates"),
    ("tags", "tab.songInfo"),
    ("cleanup", "tab.cleanup"),
    ("plan", "tab.plan"),
    ("notes", "tab.notes"),
    ("guide", "tab.guide"),
];

thread_local! {
    static HANDLE: RefCell<Option<AppHandle<State>>> = const { RefCell::new(None) };
}

fn key(s: &str) -> Shortcut {
    s.parse().expect("menu shortcut")
}

macro_rules! go {
    ($name:ident, $i:expr) => {
        fn $name(s: &mut State, _tx: &mut Tx) {
            crate::app::go_tab(s, VIEWS[$i].0);
        }
    };
}
go!(go0, 0);
go!(go1, 1);
go!(go2, 2);
go!(go3, 3);
go!(go4, 4);
go!(go5, 5);
go!(go6, 6);
go!(go7, 7);
const GO: [fn(&mut State, &mut Tx); 8] = [go0, go1, go2, go3, go4, go5, go6, go7];

fn items() -> Vec<MenuItem<State>> {
    let view = t("menu.view");
    let mut out = vec![
        MenuItem::new(t("menu.settings"), |s: &mut State, _tx: &mut Tx| crate::settings::open(s)).id("settings").key_equivalent(key("cmd+comma")),
        MenuItem::new(t("menu.reload"), |s: &mut State, _tx: &mut Tx| crate::app::refresh_snapshot(s)).id("reload").menu(view.clone()).key_equivalent(key("cmd+r")),
        MenuItem::separator().menu(view.clone()),
    ];
    for (i, (id, label)) in VIEWS.iter().enumerate() {
        out.push(MenuItem::new(t(label), GO[i]).id(format!("view:{id}")).menu(view.clone()).key_equivalent(key(&format!("cmd+{}", (i + 1) % 10))));
    }
    out.push(MenuItem::separator().menu(view.clone()));
    out.push(MenuItem::new(t("menu.previousTab"), |s: &mut State, _tx: &mut Tx| crate::app::step_tab(s, -1)).id("tab:prev").menu(view.clone()).key_equivalent(key("cmd+shift+bracketleft")));
    out.push(MenuItem::new(t("menu.nextTab"), |s: &mut State, _tx: &mut Tx| crate::app::step_tab(s, 1)).id("tab:next").menu(view).key_equivalent(key("cmd+shift+bracketright")));
    out
}

/// Rune's own menu items (the App menu's About, Hide and Quit, the Edit and Window menus, and the
/// Cut / Copy / Paste of text fields) in the interface language.
fn labels() {
    rune::set_labels(|label| {
        use rune::Label as L;
        let key = match label {
            L::About(_) => "menu.about",
            L::Services => "menu.services",
            L::Hide(_) => "menu.hide",
            L::HideOthers => "menu.hideOthers",
            L::ShowAll => "menu.showAll",
            L::Quit(_) => "menu.quit",
            L::Undo => "menu.undo",
            L::Redo => "menu.redo",
            L::Cut => "menu.cut",
            L::Copy => "menu.copy",
            L::Paste => "menu.paste",
            L::SelectAll => "menu.selectAll",
            L::Minimize => "menu.minimize",
            L::Zoom => "menu.zoom",
            L::Close => "menu.closeWindow",
            L::Menu("Edit") => "menu.edit",
            L::Menu("Window") => "menu.window",
            _ => return None,
        };
        Some(t(key))
    });
}

/// Adds the menu bar to the app at launch and keeps its handle for language switches.
pub fn install(app: App<State>) -> App<State> {
    labels();
    let app = items().into_iter().fold(app, |a, item| a.menu_item(item));
    let handle = app.handle();
    HANDLE.with(|h| *h.borrow_mut() = Some(handle));
    app
}

/// Rebuilds the menu bar in the current language.
pub fn rebuild() {
    labels(); // a new namer: Rune names its own items again
    HANDLE.with(|h| {
        if let Some(handle) = h.borrow().as_ref() {
            let _ = handle.set_menu(items());
        }
    });
}
