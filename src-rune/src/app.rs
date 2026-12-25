//! The app's state and its life: starting (waiting for the server), loading the library and the
//! documents, then the window with the tab bar, the current view and the player.

use crate::header;
use crate::i18n::{self, t, tr};
use crate::server;
use crate::store::{self, Store, StoreMsg, ToastAction};
use crate::theme::{self, Theme};
use rune::{Color, Cursor, Cx, El, Key, KeyEvent, Tx, Waker, col, el, text};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, Instant};

/// What `server::start` said, for the window to show.
pub static START: OnceLock<Result<(), String>> = OnceLock::new();

/// Every view, as the web front end's VIEWS (static/js/main.js).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum ViewId {
    Home,
    Folders,
    Inbox,
    Cleanup,
    Quality,
    Structure,
    Plan,
    Notes,
    Tags,
    Guide,
}

impl ViewId {
    pub fn id(self) -> &'static str {
        match self {
            ViewId::Home => "home",
            ViewId::Folders => "folders",
            ViewId::Inbox => "inbox",
            ViewId::Cleanup => "cleanup",
            ViewId::Quality => "quality",
            ViewId::Structure => "structure",
            ViewId::Plan => "plan",
            ViewId::Notes => "notes",
            ViewId::Tags => "tags",
            ViewId::Guide => "guide",
        }
    }

    pub fn from_id(id: &str) -> Option<ViewId> {
        ALL_VIEWS.iter().copied().find(|v| v.id() == id)
    }

    pub fn label(self) -> String {
        t(match self {
            ViewId::Home => "tab.overview",
            ViewId::Folders => "tab.folders",
            ViewId::Inbox => "tab.sort",
            ViewId::Cleanup => "tab.cleanup",
            ViewId::Quality => "tab.quality",
            ViewId::Structure => "tab.crates",
            ViewId::Plan => "tab.plan",
            ViewId::Notes => "tab.notes",
            ViewId::Tags => "tab.songInfo",
            ViewId::Guide => "tab.guide",
        })
    }

    /// Its name inside a tab that holds more than one view.
    pub fn short(self) -> String {
        t(match self {
            ViewId::Folders => "tab.foldersShort",
            ViewId::Inbox => "tab.sortShort",
            ViewId::Cleanup => "tab.library",
            ViewId::Quality => "tab.qualityShort",
            other => return other.label(),
        })
    }
}

pub const ALL_VIEWS: [ViewId; 10] = [
    ViewId::Home,
    ViewId::Folders,
    ViewId::Inbox,
    ViewId::Cleanup,
    ViewId::Quality,
    ViewId::Structure,
    ViewId::Plan,
    ViewId::Notes,
    ViewId::Tags,
    ViewId::Guide,
];

/// The tab bar: a tab can hold more than one view (shown as a switch while it is open). Notes and
/// the Guide are icons at the right. ⌘1–8 follow NAV.
pub struct Tab {
    pub id: &'static str,
    pub label: Option<&'static str>,
    pub views: &'static [ViewId],
}

pub const TABS: [Tab; 6] = [
    Tab { id: "home", label: None, views: &[ViewId::Home] },
    Tab { id: "new", label: Some("tab.newMusic"), views: &[ViewId::Folders, ViewId::Inbox] },
    Tab { id: "structure", label: None, views: &[ViewId::Structure] },
    Tab { id: "tags", label: None, views: &[ViewId::Tags] },
    Tab { id: "cleanup", label: Some("tab.cleanup"), views: &[ViewId::Cleanup, ViewId::Quality] },
    Tab { id: "plan", label: None, views: &[ViewId::Plan] },
];

pub const NAV: [&str; 8] = ["home", "new", "structure", "tags", "cleanup", "plan", "notes", "guide"];

pub fn tab_of(view: ViewId) -> Option<&'static Tab> {
    TABS.iter().find(|t| t.views.contains(&view))
}

pub enum Boot {
    /// Waiting for the server to answer.
    Starting,
    Loading,
    Ready,
    Failed(String),
}

pub enum Msg {
    Loaded(Result<Box<Store>, String>),
    Store(StoreMsg),
    Player(crate::player::PlayerMsg),
    Watch(serde_json::Value),
    Apply(crate::apply::ApplyMsg),
    Candidates(Result<serde_json::Value, String>),
    Spectrum(String, Option<(u32, u32, Vec<u8>)>),
    Settings(crate::settings::SettingsMsg),
    Derived(Box<crate::derived::Done>),
}

pub struct Toast {
    pub text: String,
    pub danger: bool,
    pub until: f64,
    pub action: Option<(String, ToastAction)>,
}

pub struct State {
    pub boot: Boot,
    pub view: ViewId,
    /// The view each multi-view tab opens next (the one used last).
    pub tab_last: Vec<(&'static str, ViewId)>,
    pub store: Option<Box<Store>>,
    pub tx: mpsc::Sender<Msg>,
    pub rx: mpsc::Receiver<Msg>,
    pub waker: Option<Waker>,
    pub toasts: Vec<Toast>,
    pub clock: f64,
    pub prefs: crate::prefs::Prefs,
    pub player: crate::player::Player,
    pub watch: crate::watch::Watch,
    /// The folder report for the Overview and the Folders view: (what it was built from, report).
    pub report: Option<((u64, String), crate::model::folder_report::Report)>,
    pub scan_error: Option<String>,
    pub suspect_count: i64,
    /// What each view has waiting (the sidebar's numbers), and what they were worked out from.
    pub counts: crate::shell::Counts,
    counts_key: Option<(u64, i64, Option<(u64, String)>, Option<(u64, i64)>)>,
    /// (stamp, groups of duplicates), worked out by `crate::derived`.
    pub duplicates: Option<(u64, i64)>,
    /// The folder report and transcode list are being worked out (`crate::derived`).
    pub derived_busy: bool,
    pub modal: Option<crate::modal::Modal>,
    pub last_backup: Option<String>,
    pub plan_view: crate::views::plan::PlanView,
    pub inbox: crate::views::inbox::Inbox,
    pub folders: crate::views::folders::Folders,
    pub structure: crate::views::structure::Structure,
    pub songinfo: crate::views::songinfo::SongInfo,
    pub cleanup: crate::views::cleanup::Cleanup,
    pub qualitycheck: crate::views::qualitycheck::QualityCheck,
    pub notesview: crate::views::notesview::NotesView,
    /// Dark mode and window width as last drawn (row builders, which get no Cx, read them).
    pub dark: std::cell::Cell<bool>,
    pub window_w: std::cell::Cell<f32>,
    pub window_h: std::cell::Cell<f32>,
    /// Where the view sits in the window ([x, y, w, h]): toasts show at its bottom, above the player.
    pub content_box: [f32; 4],
    /// Where the window is, as `on_placement` last reported it (saved when the app quits).
    pub placement: Option<rune::WindowPlacement>,
    /// The plan's change count the Dock badge shows.
    badge: Option<usize>,
    /// A field to hand an editor whose own field went away.
    pub scratch_edit: rune::TextEdit,
}

impl State {
    /// Whether a dialog is open (the watcher never reloads under one).
    pub fn modal_open(&self) -> bool {
        self.modal.is_some()
    }
}

pub fn init() -> State {
    let (tx, rx) = mpsc::channel();
    let prefs = crate::prefs::Prefs::load();
    let inbox = crate::views::inbox::Inbox::load(&prefs);
    let folders = crate::views::folders::Folders::load(&prefs);
    let structure = crate::views::structure::Structure::load(&prefs);
    let songinfo = crate::views::songinfo::SongInfo::load(&prefs);
    let prefs_for_views = &prefs;
    let cleanup = crate::views::cleanup::Cleanup::load(prefs_for_views);
    let qualitycheck = crate::views::qualitycheck::QualityCheck::load(prefs_for_views);
    let notesview = crate::views::notesview::NotesView::load(prefs_for_views);
    let view = prefs.get_str("view").and_then(ViewId::from_id).unwrap_or(ViewId::Home);
    let tab_last = TABS
        .iter()
        .filter(|t| t.views.len() > 1)
        .filter_map(|t| prefs.get_str(&format!("tab.{}", t.id)).and_then(ViewId::from_id).map(|v| (t.id, v)))
        .collect();
    let placement = crate::placement::saved(&prefs);
    State {
        boot: match START.get() {
            Some(Err(e)) => Boot::Failed(e.clone()),
            _ => Boot::Starting,
        },
        view,
        tab_last,
        store: None,
        tx,
        rx,
        waker: None,
        toasts: Vec::new(),
        clock: 0.0,
        player: crate::player::Player::new(&prefs),
        prefs,
        watch: crate::watch::Watch::default(),
        report: None,
        scan_error: None,
        suspect_count: 0,
        counts: crate::shell::Counts::default(),
        counts_key: None,
        derived_busy: false,
        duplicates: None,
        modal: None,
        last_backup: None,
        plan_view: Default::default(),
        inbox,
        folders,
        structure,
        songinfo,
        cleanup,
        qualitycheck,
        notesview,
        dark: std::cell::Cell::new(true),
        window_w: std::cell::Cell::new(1440.0),
        window_h: std::cell::Cell::new(900.0),
        content_box: [0.0; 4],
        placement,
        badge: None,
        scratch_edit: rune::TextEdit::default(),
    }
}

fn wake(w: &Option<Waker>) {
    if let Some(w) = w {
        w();
    }
}

/// Waits for the server, then reads the library and the documents, off the UI thread.
pub fn start_loading(s: &mut State) {
    if matches!(s.boot, Boot::Failed(_)) && START.get().is_some_and(Result::is_err) {
        return; // the server could not start: nothing to load from
    }
    s.boot = Boot::Starting;
    let (tx, w) = (s.tx.clone(), s.waker.clone());
    std::thread::spawn(move || {
        let started = Instant::now();
        while !server::port_open() {
            if let Some(status) = server::exited() {
                let log = server::data_dir().join("server.log");
                let _ = tx.send(Msg::Loaded(Err(tr("startup.serverExited", &[("status", &status), ("path", &log.display())]))));
                wake(&w);
                return;
            }
            if started.elapsed() > Duration::from_secs(20) {
                let log = server::data_dir().join("server.log");
                let _ = tx.send(Msg::Loaded(Err(tr("startup.timeout", &[("path", &log.display())]))));
                wake(&w);
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        let r = store::load().map(Box::new);
        let _ = tx.send(Msg::Loaded(r));
        wake(&w);
    });
}

pub fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker);
    start_loading(s);
    s.player.engine.warm_up();
}

pub fn toast(s: &mut State, text: String, danger: bool) {
    let until = s.clock + if danger { 8.0 } else { 3.5 };
    s.toasts.push(Toast { text, danger, until, action: None });
    if s.toasts.len() > 3 {
        s.toasts.remove(0);
    }
}

/// A toast with a button.
pub fn toast_action_with(s: &mut State, text: String, label: String, action: ToastAction, seconds: f64) {
    let until = s.clock + seconds;
    s.toasts.push(Toast { text, danger: false, until, action: Some((label, action)) });
    if s.toasts.len() > 3 {
        s.toasts.remove(0);
    }
}

/// Shows a file in the Finder.
pub fn reveal(path: &str) {
    let _ = std::process::Command::new("/usr/bin/open").arg("-R").arg(path).stdin(std::process::Stdio::null()).spawn();
}

/// Runs a toast's button.
fn toast_action(s: &mut State, i: usize) {
    let Some(t) = s.toasts.get(i) else { return };
    let Some((_, action)) = t.action.clone() else { return };
    s.toasts.remove(i);
    match action {
        ToastAction::Undo(id) => {
            if let Some(st) = &mut s.store {
                st.undo(Some(&id));
            }
        }
        ToastAction::Reload => start_loading(s),
        ToastAction::OpenApply => crate::views::open_apply(s),
        ToastAction::Commit(title, ops) => {
            if let Some(st) = &mut s.store {
                st.commit(title, ops, true);
            }
        }
        ToastAction::NextCrate => crate::views::inbox::go_next_crate(s),
        ToastAction::RestoreFiles(paths) => {
            if let Some(st) = &mut s.store {
                st.restore_files(paths);
            }
        }
        ToastAction::RestoreNote(note, at) => {
            if let Some(st) = &mut s.store {
                st.restore_note(note, at);
            }
        }
    }
}

/// A poster for the store: its answers come back to the UI thread as Msg::Store.
fn poster(s: &State) -> store::Poster {
    let (tx, w) = (std::sync::Mutex::new(s.tx.clone()), s.waker.clone());
    std::sync::Arc::new(move |m: StoreMsg| {
        if let Ok(tx) = tx.lock() {
            let _ = tx.send(Msg::Store(m));
        }
        wake(&w);
    })
}

fn on_msg(s: &mut State, m: Msg) {
    match m {
        Msg::Loaded(Ok(mut store)) => {
            if let Some(lang) = store.settings.get("lang").and_then(|v| v.as_str()) {
                i18n::set_zh(lang == "zh");
            }
            store.attach(poster(s));
            store.load_audio_info(); // background: each file's real codec / bit rate
            store.refresh_spectrum(); // results of earlier transcode checks
            store.load_folders(false); // the music-folder scan (cached on the server)
            s.store = Some(store);
            s.boot = Boot::Ready;
            crate::watch::start(s);
            crate::apply::load_status(s);
            crate::settings::ask_once(s);
        }
        Msg::Loaded(Err(e)) => s.boot = Boot::Failed(e),
        Msg::Store(m) => {
            if let Some(st) = &mut s.store {
                st.handle(m);
            }
        }
        Msg::Player(m) => crate::player::on_msg(s, m),
        Msg::Watch(v) => crate::watch::on_answer(s, v),
        Msg::Apply(m) => crate::apply::on_msg(s, m),
        Msg::Candidates(r) => crate::views::cleanup::on_candidates(s, r),
        Msg::Spectrum(path, r) => crate::spectrum::on_image(s, path, r),
        Msg::Settings(m) => crate::settings::on_msg(s, m),
        Msg::Derived(d) => crate::derived::on_done(s, d),
    }
}

pub fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut changed = false;
    while let Ok(m) = s.rx.try_recv() {
        on_msg(s, m);
        changed = true;
    }
    if let Some(st) = &mut s.store {
        if let Some(due) = st.tick() {
            let wait = due.saturating_duration_since(Instant::now());
            tx.wake_after(wait);
        }
        for req in st.toasts.drain(..) {
            s.toasts.push(Toast { text: req.text, danger: req.danger, until: clock + req.seconds, action: req.action });
            changed = true;
        }
        if s.toasts.len() > 3 {
            let extra = s.toasts.len() - 3;
            s.toasts.drain(..extra);
        }
    }
    changed |= refresh_derived(s);
    crate::apply::poll(s);
    update_badge(s);
    if s.view == ViewId::Inbox {
        changed |= crate::views::inbox::poll(s);
    }
    if s.view == ViewId::Folders {
        changed |= crate::views::folders::poll(s);
    }
    if s.view == ViewId::Cleanup {
        changed |= crate::views::cleanup::poll(s);
    }
    if s.view == ViewId::Quality {
        changed |= crate::views::qualitycheck::poll(s);
    }
    if s.view == ViewId::Notes {
        changed |= crate::views::notesview::poll(s);
    }
    changed |= crate::player::panel::poll(s, clock, tx);
    let before = s.toasts.len();
    s.toasts.retain(|t| t.until > clock);
    if s.toasts.len() != before {
        changed = true;
    }
    if let Some(next) = s.toasts.iter().map(|t| t.until).reduce(f64::min) {
        tx.wake_at(next);
    }
    changed
}

/// Keeps what the views read from the store current when it changed: the classification rules
/// here; the folder report and the transcode suspects on a thread (`crate::derived`). True when
/// something changed.
fn refresh_derived(s: &mut State) -> bool {
    let Some(st) = &mut s.store else { return false };
    st.rules();
    crate::derived::poll(s);
    let mut changed = false;
    let n = s.store.as_ref().map_or(0, |st| st.suspects_now().iter().filter(|x| !x.genuine).count() as i64);
    if n != s.suspect_count {
        s.suspect_count = n;
        changed = true;
    }
    changed |= refresh_counts(s);
    changed
}

/// The sidebar's numbers, again when the library, the plan, the marks or the folder scan changed.
fn refresh_counts(s: &mut State) -> bool {
    use crate::model::analysis::{find_empty_crates, is_classified, live_tracks};
    let Some(st) = &s.store else { return false };
    let key = (st.data_version, s.suspect_count, s.report.as_ref().map(|(k, _)| k.clone()), s.duplicates);
    if s.counts_key.as_ref() == Some(&key) {
        return false;
    }
    s.counts_key = Some(key);
    let (base, eff) = (&st.base, &st.eff);
    let sort = st.rules_now().map_or(0, |r| live_tracks(base, eff).filter(|t| !is_classified(eff, r, t.id)).count()) as i64;
    let missing = base.tracks.values().filter(|t| !t.exists && !eff.relocated.contains_key(&t.id) && !eff.removed_tracks.contains_key(&t.id)).count() as i64;
    let dupes = s.duplicates.map_or(0, |(_, n)| n); // crate::derived works it out
    let empty = find_empty_crates(eff).len() as i64;
    // Files waiting to be screened: not in Serato, neither kept nor rejected.
    let screen = s.report.as_ref().map(|(_, r)| {
        r.roots
            .iter()
            .map(|&root| {
                let tt = r.nodes[root].total;
                (tt.not_imported + tt.copy + tt.rejected - tt.kept - tt.rejected).max(0)
            })
            .sum()
    });
    let counts = crate::shell::Counts { screen, sort, crates: eff.crates.len() as i64, cleanup: missing + dupes + empty, suspects: s.suspect_count };
    let changed = counts != s.counts;
    s.counts = counts;
    changed
}

/// The Dock icon shows how many changes the plan holds (none: no badge).
fn update_badge(s: &mut State) {
    if rune::is_headless() {
        return;
    }
    let n = s.store.as_ref().map_or(0, |st| st.changes().len());
    if s.badge == Some(n) {
        return;
    }
    s.badge = Some(n);
    let _ = rune::taskbar::set_badge((n > 0).then_some(rune::taskbar::AppBadge::Count(n as u32)));
}

/// Remembers the window's place and size for the next launch.
pub fn save_window(s: &mut State) {
    if let Some(p) = s.placement {
        s.prefs.set(crate::placement::KEY, crate::placement::encode(&p));
    }
    let (w, h) = (s.window_w.get(), s.window_h.get());
    if w >= crate::placement::MIN_SIZE.0 && h >= crate::placement::MIN_SIZE.1 {
        s.prefs.set("window.size", serde_json::json!([w.round(), h.round()]));
    }
}

/// `App::on_placement`: the window moved, resized or changed state. Kept in memory only (saved at
/// quit), and nothing redraws.
pub fn on_placement(s: &mut State, now: rune::WindowPlacement, _tx: &mut Tx) -> bool {
    s.placement = crate::placement::remember(s.placement, now);
    false
}

/// ⌘Z: takes the last change out of the plan.
fn undo_last(s: &mut State) {
    let Some(st) = &mut s.store else { return };
    let n = st.changes().len();
    if n == 0 {
        st.toast(t("app.nothingToUndo"));
        return;
    }
    let title = st.change_title(n - 1);
    st.undo(None);
    st.toast(crate::i18n::tr("common.undone", &[("label", &title)]));
}

/// Opens a view (and remembers it).
pub fn navigate(s: &mut State, view: ViewId) {
    if s.view == ViewId::Notes && view != ViewId::Notes {
        crate::views::notesview::leave(s);
    }
    s.view = view;
    s.prefs.set_str("view", view.id());
    if let Some(tab) = tab_of(view)
        && tab.views.len() > 1
    {
        s.tab_last.retain(|(id, _)| *id != tab.id);
        s.tab_last.push((tab.id, view));
        s.prefs.set_str(&format!("tab.{}", tab.id), view.id());
    }
}

/// Opens a tab (an id of TABS, or notes / guide): a tab with several views opens the one used last;
/// when it is already open, the next one.
pub fn go_tab(s: &mut State, id: &str) {
    let Some(tab) = TABS.iter().find(|t| t.id == id) else {
        if let Some(v) = ViewId::from_id(id) {
            navigate(s, v);
        }
        return;
    };
    if tab.views.len() == 1 {
        return navigate(s, tab.views[0]);
    }
    if let Some(at) = tab.views.iter().position(|v| *v == s.view) {
        return navigate(s, tab.views[(at + 1) % tab.views.len()]);
    }
    let last = s.tab_last.iter().find(|(t, _)| *t == tab.id).map(|(_, v)| *v).filter(|v| tab.views.contains(v));
    navigate(s, last.unwrap_or(tab.views[0]));
}

pub fn step_tab(s: &mut State, dir: i64) {
    let current = tab_of(s.view).map_or(s.view.id(), |t| t.id);
    let at = NAV.iter().position(|n| *n == current).unwrap_or(0) as i64;
    let next = NAV[((at + dir).rem_euclid(NAV.len() as i64)) as usize];
    match TABS.iter().find(|t| t.id == next) {
        Some(tab) => {
            let last = s.tab_last.iter().find(|(t, _)| *t == tab.id).map(|(_, v)| *v).filter(|v| tab.views.contains(v));
            navigate(s, last.unwrap_or(tab.views[0]));
        }
        None => go_tab(s, next),
    }
}

pub fn refresh_snapshot(s: &mut State) {
    if s.store.is_none() {
        return;
    }
    toast(s, t("app.reloading"), false);
    if let Some(st) = &mut s.store {
        st.refresh_snapshot(crate::store::Reload::Asked);
    }
}

pub fn on_key(s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(s.boot, Boot::Ready) {
        return false;
    }
    let m = e.mods;
    if s.modal.is_some() {
        if crate::tags::color_key_event(s, e) || crate::notes::song_pick_key(s, e) {
            return true;
        }
        if matches!(e.key, Key::Escape) {
            crate::modal::close(s);
        }
        return true; // a dialog takes the keys
    }
    // ⌘ chords: ⌘1–8 tabs, ⌘R reload, ⌘⇧] / ⌘⇧[ next / previous tab.
    let chord = match &e.key {
        Key::Command(c) => Some(*c),
        Key::Text(k) if m.cmd && k.chars().count() == 1 => k.chars().next(),
        _ => None,
    };
    if let Some(c) = chord
        && m.cmd
        && !m.ctrl
        && !m.alt
    {
        match (c.to_ascii_lowercase(), m.shift) {
            (d @ '0'..='9', false) => {
                let i = (d.to_digit(10).unwrap() as usize + 9) % 10;
                if let Some(id) = NAV.get(i) {
                    go_tab(s, id);
                    return true;
                }
            }
            ('r', false) => {
                refresh_snapshot(s);
                return true;
            }
            (',', false) => {
                crate::settings::open(s);
                return true;
            }
            ('z', false) if !tx.text_focused() => {
                undo_last(s);
                return true;
            }
            (']' | '}', true) => {
                step_tab(s, 1);
                return true;
            }
            ('[' | '{', true) => {
                step_tab(s, -1);
                return true;
            }
            _ => {}
        }
    }
    // ⌥← / ⌥→: move the beatgrid (or the picked bar marker) while GRID is open.
    if !tx.text_focused() && crate::player::tools::grid_key(s, e) {
        return true;
    }
    // 1–8: the hot cues of the song in the player, set or played from (⇧ removes one), in every
    // view, as in Serato. Without a Serato song in the player the keys go to the view.
    if !m.alt && !m.cmd && !m.ctrl && !tx.text_focused() {
        use rune::PhysicalKeyCode as P;
        let slot = match tx.physical_key() {
            Some(P::Digit1) => Some(0),
            Some(P::Digit2) => Some(1),
            Some(P::Digit3) => Some(2),
            Some(P::Digit4) => Some(3),
            Some(P::Digit5) => Some(4),
            Some(P::Digit6) => Some(5),
            Some(P::Digit7) => Some(6),
            Some(P::Digit8) => Some(7),
            _ => None,
        };
        if let Some(slot) = slot
            && crate::player::press_cue(s, slot, m.shift)
        {
            return true;
        }
    }
    // Escape leaves a text field.
    if matches!(e.key, Key::Escape) && tx.text_focused() {
        tx.blur();
        return true;
    }
    if !tx.text_focused() && crate::views::on_key(s, e, tx) {
        return true;
    }
    // ?: every keyboard shortcut.
    if let Key::Text(k) = &e.key
        && k == "?"
        && !m.cmd
    {
        s.modal = Some(crate::modal::Modal::Shortcuts);
        return true;
    }
    // Space: play / pause (keys a focused text field takes never come here).
    if let Key::Text(k) = &e.key
        && k == " "
        && !m.cmd
        && !m.ctrl
    {
        crate::player::toggle(s);
        return true;
    }
    false
}

fn centered(th: &Theme, lines: Vec<El>) -> El {
    // The top of the window is its title bar (App::titlebar): drag it to move the window.
    el().w_full()
        .h_full()
        .fill(th.bg)
        .child(el().absolute(0.0, 0.0).w_full().h(crate::shell::BAND_H).window_drag())
        .child(col().w_full().h_full().center().gap(8.0).children(lines))
}

fn button(th: &Theme, key: &str, label: String, on: fn(&mut State)) -> El {
    el().key(key)
        .px(12.0)
        .py(6.0)
        .radius(8.0)
        .fill(th.panel2)
        .border(1.0, th.border)
        .hover_fill(th.hover)
        .cursor(Cursor::Pointer)
        .on_press(on)
        .child(text(label).font(theme::medium()).color(th.text))
}

pub fn view(s: &State, cx: &mut Cx<State>) -> El {
    let th = Theme::get(cx.system_dark());
    s.dark.set(cx.system_dark());
    s.window_w.set(cx.window_size().0);
    s.window_h.set(cx.window_size().1);
    match &s.boot {
        Boot::Starting => centered(&th, vec![text(t("startup.starting")).font(theme::body()).color(th.muted)]),
        Boot::Loading => centered(&th, vec![text(t("app.loading")).font(theme::body()).color(th.muted)]),
        Boot::Failed(e) => centered(
            &th,
            vec![
                text(t("app.readFailedTitle")).font(theme::strong()).color(th.text),
                text(e.as_str()).font(theme::small()).color(th.muted).max_w(560.0).wrap(),
                el().h(6.0),
                button(&th, "retry", t("app.retry"), start_loading),
            ],
        ),
        Boot::Ready => {
            let mut root = el().w_full().h_full().fill(th.bg).child(crate::shell::frame(s, &th, crate::views::toolbar(s, &th), crate::views::view(s, &th, cx)));
            if let Some(o) = crate::views::overlay(s, &th) {
                root = root.child(o);
            }
            if let Some(m) = crate::modal::view(s, &th) {
                root = root.child(m);
            }
            root.child(toasts(s, &th))
        }
    }
}

/// Toasts, centred at the bottom of the view (over its last rows, above the waveform and player), so
/// they cover neither the toolbar nor a list's column headings.
fn toasts(s: &State, th: &Theme) -> El {
    let [x, y, w, h] = s.content_box;
    let (left, right, bottom) = if w > 0.0 { (x, (s.window_w.get() - x - w).max(0.0), (s.window_h.get() - y - h).max(0.0) + 16.0) } else { (0.0, 0.0, 90.0) };
    let mut stack = col().key("toasts").pin(Some(left), None, Some(right), Some(bottom)).items_center().gap(6.0);
    for (i, t) in s.toasts.iter().enumerate() {
        let fg = if t.danger { Color::WHITE } else { th.text };
        let mut row = rune::row()
            .key(format!("toast{i}"))
            .gap(12.0)
            .items_center()
            .px(14.0)
            .py(8.0)
            .radius(10.0)
            .fill(if t.danger { th.danger } else { th.panel2 })
            .border(1.0, th.border)
            .child(text(t.text.as_str()).font(theme::medium()).color(fg).max_w(640.0).wrap());
        if let Some((label, _)) = &t.action {
            row = row.child(
                el().key(format!("toast-act{i}"))
                    .px(8.0)
                    .py(3.0)
                    .radius(6.0)
                    .fill(Color::WHITE.alpha(0.12))
                    .cursor(Cursor::Pointer)
                    .on_press(move |s: &mut State| toast_action(s, i))
                    .child(text(label.as_str()).font(theme::strong()).color(fg)),
            );
        }
        stack = stack.child(row);
    }
    stack
}
