//! The window around the views: a sidebar with every view, from the top of the window down under
//! the traffic lights (a rail of icons in narrow windows); over the content, a band that is the
//! window's title bar (drag it to move the window) holding the view's title and main controls; the
//! player under the content.

use crate::app::{self, State, ViewId};
use crate::i18n::{group, t, tr};
use crate::theme::{self, Theme};
use rune::{Color, Cursor, El, Icon, TextStyle, col, el, icon, row, text};

/// The title bar band, and the toolbar in it.
pub const BAND_H: f32 = 52.0;
pub const SIDEBAR_W: f32 = 220.0;
pub const RAIL_W: f32 = 56.0;
/// Windows narrower than this show the sidebar as a rail.
pub const RAIL_BELOW: f32 = 1180.0;
/// Where macOS puts the close button (its top-left), inside the band.
pub const LIGHTS: (f32, f32) = (18.0, 20.0);
/// Where the toolbar's content starts when the traffic lights are in it (the rail's window).
const AFTER_LIGHTS: f32 = 86.0;

macro_rules! icon_svg {
    ($name:ident, $id:literal, $body:literal) => {
        pub static $name: Icon = Icon::svg(
            $id,
            concat!("<svg viewBox='0 0 24 24' fill='none' stroke='black' stroke-width='1.8' stroke-linecap='round' stroke-linejoin='round'>", $body, "</svg>"),
        );
    };
}

icon_svg!(I_HOME, "nav-home", "<rect x='3.5' y='3.5' width='7' height='7' rx='1.6'/><rect x='13.5' y='3.5' width='7' height='7' rx='1.6'/><rect x='3.5' y='13.5' width='7' height='7' rx='1.6'/><rect x='13.5' y='13.5' width='7' height='7' rx='1.6'/>");
icon_svg!(I_FOLDERS, "nav-folders", "<path d='M3.5 7.5a2 2 0 0 1 2-2h3.6l2 2h7.4a2 2 0 0 1 2 2v7.5a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z'/>");
icon_svg!(I_SORT, "nav-sort", "<path d='M4 5h16M4 11h9M4 17h5M17.5 10v9M14.5 16l3 3 3-3'/>");
icon_svg!(I_CRATES, "nav-crates", "<path d='M12 3.5l8.5 4.3-8.5 4.3-8.5-4.3zM3.5 12.2l8.5 4.3 8.5-4.3M3.5 16.4l8.5 4.3 8.5-4.3'/>");
icon_svg!(I_TAGS, "nav-tags", "<path d='M3.5 4.8v5.6a2 2 0 0 0 .6 1.4l8.3 8.3a2 2 0 0 0 2.8 0l4.6-4.6a2 2 0 0 0 0-2.8L11.5 4.4a2 2 0 0 0-1.4-.6H4.8a1.3 1.3 0 0 0-1.3 1z'/><circle cx='8' cy='8.3' r='1.3'/>");
icon_svg!(I_CLEANUP, "nav-cleanup", "<path d='M14.5 3.5l6 6M16 5l-7.5 7.5M8.5 12.5l3 3M8.5 12.5c-2 0-4 1.5-5 4.5l-.5 3.5 3.5-.5c3-1 4.5-3 4.5-5'/>");
icon_svg!(I_QUALITY, "nav-quality", "<path d='M3 12h3l2.5-7 4 14 3-9 1.5 2H21'/>");
icon_svg!(I_PLAN, "nav-plan", "<path d='M4 6.5l1.8 1.8L9 5M4 13.5l1.8 1.8L9 12M12.5 7h7.5M12.5 14h7.5M4 19.5h16'/>");
icon_svg!(I_NOTES, "nav-notes", "<path d='M14 3.5H6.5a2 2 0 0 0-2 2v13a2 2 0 0 0 2 2h11a2 2 0 0 0 2-2V9z'/><path d='M14 3.5V9h5.5M8.5 13h7M8.5 16.5h4.5'/>");
icon_svg!(I_GUIDE, "nav-guide", "<circle cx='12' cy='12' r='8.5'/><path d='M9.6 9.3a2.5 2.5 0 0 1 4.8 1c0 1.7-2.4 2.2-2.4 3.7M12 17.2v.1'/>");
icon_svg!(I_SETTINGS, "nav-settings", "<path d='M10.16 5.14L10.39 2.84A9.3 9.3 0 0 1 13.61 2.84L13.84 5.14A7.1 7.1 0 0 1 15.55 5.85L17.33 4.38A9.3 9.3 0 0 1 19.62 6.67L18.15 8.45A7.1 7.1 0 0 1 18.86 10.16L21.16 10.39A9.3 9.3 0 0 1 21.16 13.61L18.86 13.84A7.1 7.1 0 0 1 18.15 15.55L19.62 17.33A9.3 9.3 0 0 1 17.33 19.62L15.55 18.15A7.1 7.1 0 0 1 13.84 18.86L13.61 21.16A9.3 9.3 0 0 1 10.39 21.16L10.16 18.86A7.1 7.1 0 0 1 8.45 18.15L6.67 19.62A9.3 9.3 0 0 1 4.38 17.33L5.85 15.55A7.1 7.1 0 0 1 5.14 13.84L2.84 13.61A9.3 9.3 0 0 1 2.84 10.39L5.14 10.16A7.1 7.1 0 0 1 5.85 8.45L4.38 6.67A9.3 9.3 0 0 1 6.67 4.38L8.45 5.85A7.1 7.1 0 0 1 10.16 5.14Z'/><circle cx='12' cy='12' r='3'/>");
icon_svg!(I_SIDEBAR, "nav-sidebar", "<rect x='3.5' y='4.5' width='17' height='15' rx='2.5'/><path d='M9.5 4.5v15'/>");
icon_svg!(I_RELOAD, "nav-reload", "<path d='M19.5 12a7.5 7.5 0 1 1-2.2-5.3M19.5 4.5v4h-4'/>");

/// The sidebar shows a rail of icons.
pub fn collapsed(s: &State) -> bool {
    s.window_w.get() < RAIL_BELOW || s.prefs.get_bool("sidebar.collapsed") == Some(true)
}

/// What each view has waiting, for the sidebar (worked out in app::refresh_derived).
#[derive(Clone, Copy, Default, PartialEq)]
pub struct Counts {
    pub screen: Option<i64>,
    pub sort: i64,
    pub crates: i64,
    pub cleanup: i64,
    pub suspects: i64,
}

enum Badge {
    None,
    /// A number at the right, muted or (to do) in the warning colour.
    Count(i64, bool),
    /// A filled pill (the plan's changes).
    Pill(i64),
}

fn badge_of(s: &State, v: ViewId) -> Badge {
    let c = &s.counts;
    match v {
        ViewId::Folders => c.screen.filter(|n| *n > 0).map_or(Badge::None, |n| Badge::Count(n, false)),
        ViewId::Inbox => if c.sort > 0 { Badge::Count(c.sort, true) } else { Badge::None },
        ViewId::Structure => Badge::Count(c.crates, false),
        ViewId::Cleanup => if c.cleanup > 0 { Badge::Count(c.cleanup, false) } else { Badge::None },
        ViewId::Quality => if c.suspects > 0 { Badge::Count(c.suspects, true) } else { Badge::None },
        ViewId::Plan => {
            let n = s.store.as_ref().map_or(0, |st| st.changes().len()) as i64;
            if n > 0 { Badge::Pill(n) } else { Badge::None }
        }
        _ => Badge::None,
    }
}

fn icon_of(v: ViewId) -> &'static Icon {
    match v {
        ViewId::Home => &I_HOME,
        ViewId::Folders => &I_FOLDERS,
        ViewId::Inbox => &I_SORT,
        ViewId::Structure => &I_CRATES,
        ViewId::Tags => &I_TAGS,
        ViewId::Cleanup => &I_CLEANUP,
        ViewId::Quality => &I_QUALITY,
        ViewId::Plan => &I_PLAN,
        ViewId::Notes => &I_NOTES,
        ViewId::Guide => &I_GUIDE,
    }
}

/// The name a view has in the sidebar and the toolbar.
pub fn name_of(v: ViewId) -> String {
    match v {
        ViewId::Cleanup => v.label(),
        _ => v.short(),
    }
}

fn shortcut_of(v: ViewId) -> String {
    match app::NAV.iter().position(|id| app::tab_of(v).map_or(*id == v.id(), |tab| tab.id == *id)) {
        Some(i) => format!("⌘{}", i + 1),
        None => String::new(),
    }
}

fn pill(th: &Theme, n: i64, small: bool) -> El {
    let (h, fs) = if small { (15.0, 9.5) } else { (18.0, 11.0) };
    el().px(if small { 4.0 } else { 6.0 })
        .h(h)
        .min_w(h)
        .radius(h / 2.0)
        .fill(th.accent)
        .center()
        .child(text(group(n)).font(theme::nums(TextStyle::new(fs, 700.0))).color(th.accent_ink))
}

fn nav_item(s: &State, th: &Theme, v: ViewId) -> El {
    let on = s.view == v;
    let fg = if on { if th.dark { Color::WHITE } else { th.accent } } else { th.text };
    let mut r = row()
        .key(format!("nav-{}", v.id()))
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(7.0)
        .fill(if on { th.accent_soft } else { Color::TRANSPARENT })
        .hover_fill(if on { th.accent_soft } else { th.hover })
        .cursor(Cursor::Pointer)
        .help(shortcut_of(v))
        .on_press(move |s: &mut State| app::navigate(s, v))
        .child(icon(icon_of(v), 16.0).color(if on { th.accent } else { th.muted }))
        .child(text(name_of(v)).font(if on { theme::medium() } else { theme::body() }).color(fg).truncate().shrink().grow(1.0));
    r = match badge_of(s, v) {
        Badge::None => r,
        Badge::Count(n, warn) => r.child(text(group(n)).font(theme::nums(TextStyle::new(11.0, 500.0))).color(if warn { th.warn } else { th.muted })),
        Badge::Pill(n) => r.child(pill(th, n, false)),
    };
    r
}

fn rail_item(s: &State, th: &Theme, v: ViewId) -> El {
    let on = s.view == v;
    let mut b = el()
        .key(format!("rail-{}", v.id()))
        .size(40.0, 36.0)
        .radius(9.0)
        .center()
        .fill(if on { th.accent_soft } else { Color::TRANSPARENT })
        .hover_fill(if on { th.accent_soft } else { th.hover })
        .cursor(Cursor::Pointer)
        .help(format!("{} {}", name_of(v), shortcut_of(v)).trim().to_string())
        .on_press(move |s: &mut State| app::navigate(s, v))
        .child(icon(icon_of(v), 18.0).color(if on { th.accent } else { th.muted }));
    if let Badge::Pill(n) = badge_of(s, v) {
        b = b.child(el().absolute(24.0, 2.0).child(pill(th, n, true)));
    }
    b
}

fn rail_rule(th: &Theme) -> El {
    el().w(24.0).h(1.0).my(6.0).fill(th.border)
}

fn section(th: &Theme, label: String) -> El {
    el().w_full().px(10.0).pt(14.0).pb(4.0).child(text(label).font(TextStyle::new(11.0, 600.0)).color(th.muted.alpha(0.8)))
}

/// Serato's state and the snapshot, with Reload (the old header's right end).
fn status(s: &State, th: &Theme) -> El {
    let running = s.watch.serato_running;
    let (dot, label) = match running {
        Some(true) => (th.warn, t("overview.seratoOpen")),
        Some(false) => (th.ok, t("overview.seratoClosed")),
        None => (th.muted, String::new()),
    };
    let label = label.trim_start_matches(['●', '○', ' ']).to_string();
    let snap = s
        .store
        .as_ref()
        .and_then(|d| d.base.snapshot.get("takenAt").and_then(|v| v.as_str()).and_then(crate::fmt::parse_iso))
        .map(|when| tr("common.snapshot", &[("time", &crate::fmt::date_time(when))]))
        .unwrap_or_default();
    let readonly_tip = format!("{}\n{}", t("app.readonlyPill").trim_start_matches(['●', ' ']), t("app.readonlyTooltip"));
    col()
        .key("status")
        .w_full()
        .gap(6.0)
        .px(10.0)
        .py(9.0)
        .radius(9.0)
        .fill(th.panel)
        .border(1.0, th.border_soft)
        .child(
            row()
                .w_full()
                .gap(7.0)
                .items_center()
                .child(el().size(7.0, 7.0).radius(4.0).fill(dot))
                .child(text(label).font(TextStyle::new(12.0, 500.0)).color(th.text).truncate().shrink().grow(1.0).help(readonly_tip))
                .child(
                    el().key("reload")
                        .size(24.0, 22.0)
                        .radius(6.0)
                        .center()
                        .hover_fill(th.hover)
                        .cursor(Cursor::Pointer)
                        .help(reload_tip(s))
                        .on_press(app::refresh_snapshot)
                        .child(icon(&I_RELOAD, 13.0).color(th.muted)),
                ),
        )
        .child(text(snap).font(theme::small()).color(th.muted).truncate())
}

fn reload_tip(s: &State) -> String {
    let mut lines = vec![t("app.reloadTooltip")];
    if let Some(d) = &s.store {
        if let Some(when) = d.base.snapshot.get("takenAt").and_then(|v| v.as_str()).and_then(crate::fmt::parse_iso) {
            lines.push(tr("common.snapshot", &[("time", &crate::fmt::date_time(when))]));
        }
        if let Some(src) = d.base.snapshot.get("source").and_then(|v| v.as_str()) {
            lines.push(tr("app.source", &[("path", &crate::fmt::short_path(src))]));
        }
    }
    lines.push("⌘R".into());
    lines.join("\n")
}

fn settings_item(th: &Theme) -> El {
    row()
        .key("nav-settings")
        .w_full()
        .h(30.0)
        .px(10.0)
        .gap(10.0)
        .items_center()
        .radius(7.0)
        .hover_fill(th.hover)
        .cursor(Cursor::Pointer)
        .help("⌘,")
        .on_press(crate::settings::open)
        .child(icon(&I_SETTINGS, 16.0).color(th.muted))
        .child(text(t("settings.title")).font(theme::body()).color(th.text))
}

fn sidebar(s: &State, th: &Theme) -> El {
    let nav = col()
        .key("nav")
        .w_full()
        .gap(1.0)
        .child(nav_item(s, th, ViewId::Home))
        .child(section(th, t("tab.newMusic")))
        .child(nav_item(s, th, ViewId::Folders))
        .child(nav_item(s, th, ViewId::Inbox))
        .child(section(th, t("tab.library")))
        .child(nav_item(s, th, ViewId::Structure))
        .child(nav_item(s, th, ViewId::Tags))
        .child(nav_item(s, th, ViewId::Cleanup))
        .child(nav_item(s, th, ViewId::Quality))
        .child(section(th, "Serato".into()))
        .child(nav_item(s, th, ViewId::Plan));
    col()
        .key("sidebar")
        .w(SIDEBAR_W)
        .h_full()
        .fill(sidebar_fill(th))
        .child(el().w_full().h(BAND_H).window_drag())
        .child(
            row()
                .key("brand")
                .px(18.0)
                .pb(12.0)
                .gap(10.0)
                .items_center()
                .child(crate::header::logo(28.0))
                .child(text("Cratify").font(TextStyle::new(19.0, 700.0)).color(th.text)),
        )
        .child(col().w_full().grow(1.0).min_h(0.0).px(10.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(nav))
        .child(
            col()
                .key("nav-bottom")
                .w_full()
                .px(10.0)
                .pt(6.0)
                .pb(12.0)
                .gap(1.0)
                .child(nav_item(s, th, ViewId::Notes))
                .child(nav_item(s, th, ViewId::Guide))
                .child(settings_item(th))
                .child(el().h(8.0))
                .child(status(s, th)),
        )
}

fn rail(s: &State, th: &Theme) -> El {
    let dot = match s.watch.serato_running {
        Some(true) => th.warn,
        Some(false) => th.ok,
        None => th.muted,
    };
    let items = col()
        .key("rail-items")
        .w_full()
        .items_center()
        .gap(4.0)
        .child(rail_item(s, th, ViewId::Home))
        .child(rail_rule(th))
        .child(rail_item(s, th, ViewId::Folders))
        .child(rail_item(s, th, ViewId::Inbox))
        .child(rail_rule(th))
        .child(rail_item(s, th, ViewId::Structure))
        .child(rail_item(s, th, ViewId::Tags))
        .child(rail_item(s, th, ViewId::Cleanup))
        .child(rail_item(s, th, ViewId::Quality))
        .child(rail_rule(th))
        .child(rail_item(s, th, ViewId::Plan));
    let reload = el()
        .key("rail-reload")
        .size(40.0, 36.0)
        .radius(9.0)
        .center()
        .hover_fill(th.hover)
        .cursor(Cursor::Pointer)
        .help(reload_tip(s))
        .on_press(app::refresh_snapshot)
        .child(icon(&I_RELOAD, 17.0).color(th.muted))
        .child(el().absolute(27.0, 7.0).size(8.0, 8.0).radius(4.0).fill(dot).border(1.5, sidebar_fill(th)));
    col()
        .key("rail")
        .w(RAIL_W)
        .h_full()
        .fill(sidebar_fill(th))
        .child(col().w_full().grow(1.0).min_h(0.0).pt(10.0).scroll(rune::ScrollSpec { stick_bottom: false }).child(items))
        .child(
            col()
                .key("rail-bottom")
                .w_full()
                .items_center()
                .gap(4.0)
                .pt(6.0)
                .pb(10.0)
                .child(rail_item(s, th, ViewId::Notes))
                .child(rail_item(s, th, ViewId::Guide))
                .child(
                    el().key("rail-settings")
                        .size(40.0, 36.0)
                        .radius(9.0)
                        .center()
                        .hover_fill(th.hover)
                        .cursor(Cursor::Pointer)
                        .help(format!("{} ⌘,", t("settings.title")))
                        .on_press(crate::settings::open)
                        .child(icon(&I_SETTINGS, 18.0).color(th.muted)),
                )
                .child(reload),
        )
}

fn sidebar_fill(th: &Theme) -> Color {
    if th.dark { Color::srgb(0x101318) } else { Color::srgb(0xe9ebef) }
}

/// The band over the content: the sidebar toggle (wide windows), the view's title and its own
/// controls (`leading` after the title, `trailing` at the right). Its empty parts move the window.
pub fn toolbar(s: &State, th: &Theme, leading: Vec<El>, trailing: Vec<El>) -> El {
    let mut r = row().key("toolbar").w_full().h(BAND_H).pl(if collapsed(s) { AFTER_LIGHTS } else { 16.0 }).pr(16.0).gap(10.0).items_center().fill(th.bg).window_drag();
    if s.window_w.get() >= RAIL_BELOW {
        let hidden = s.prefs.get_bool("sidebar.collapsed") == Some(true);
        r = r.child(
            el().key("sidebar-toggle")
                .size(30.0, 28.0)
                .radius(7.0)
                .center()
                .hover_fill(th.hover)
                .cursor(Cursor::Pointer)
                .help(t(if hidden { "app.sidebarShow" } else { "app.sidebarHide" }))
                .on_press(|s: &mut State| {
                    let hidden = s.prefs.get_bool("sidebar.collapsed") == Some(true);
                    s.prefs.set("sidebar.collapsed", serde_json::json!(!hidden));
                })
                .child(icon(&I_SIDEBAR, 17.0).color(th.muted)),
        );
    }
    r = r.child(text(name_of(s.view)).font(TextStyle::new(15.0, 650.0)).color(th.text).truncate());
    for el in leading {
        r = r.child(el);
    }
    r = r.child(el().grow(1.0).min_w(0.0));
    for el in trailing {
        r = r.child(el);
    }
    r
}

/// The window: sidebar (or rail) and the content column with the toolbar, the view, the waveform
/// and the player bar.
pub fn frame(s: &State, th: &Theme, toolbar: El, content: El) -> El {
    let rule = || el().w_full().h(1.0).fill(th.border_soft);
    let area = col()
        .key("content-area")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .clip_rounded(0.0) // a page sliding in or out stays inside
        .child_exit(crate::views::page_transition(s))
        .on_layout(|s: &mut State, r: [f32; 4]| s.content_box = r).child(content.grow(1.0).min_h(0.0));
    let mut body = col().key("body").grow(1.0).min_w(0.0).min_h(0.0).fill(th.bg).child(area);
    if s.player.show_wave && s.player.current.is_some() {
        body = body.child(rule()).child(crate::player::panel::wave_view(s, th));
    }
    body = body.child(rule()).child(crate::player::panel::bar_view(s, th));
    if collapsed(s) {
        // The toolbar spans the window, the traffic lights at its left; the rail runs under it.
        col()
            .key("frame")
            .w_full()
            .h_full()
            .child(toolbar)
            .child(rule())
            .child(row().key("main").w_full().grow(1.0).min_h(0.0).child(rail(s, th)).child(el().w(1.0).h_full().fill(th.border_soft)).child(body))
    } else {
        row()
            .key("frame")
            .w_full()
            .h_full()
            .child(sidebar(s, th))
            .child(el().w(1.0).h_full().fill(th.border_soft))
            .child(col().key("main").grow(1.0).min_w(0.0).h_full().child(toolbar).child(rule()).child(body))
    }
}

/// The content column's width (the window less the sidebar or rail).
pub fn content_w(s: &State) -> f32 {
    s.window_w.get() - if collapsed(s) { RAIL_W } else { SIDEBAR_W } - 1.0
}
