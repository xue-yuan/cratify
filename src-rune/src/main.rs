//! Cratify, the Mac app: Rune views around the local Python server (app.py) that reads and writes
//! Serato. On launch it starts the server on a fixed local port (CRATIFY_ATTACH=1: uses one already
//! running), shows the app once the server answers, and stops it when the app quits, after an Apply
//! in progress has finished.

mod app;
mod apply;
mod derived;
mod fmt;
mod header;
mod http;
mod menu;
mod model;
mod player;
mod i18n;
mod import;
mod modal;
mod notes;
mod picker;
mod placement;
mod prefs;
mod server;
mod shell;
mod settings;
mod spectrum;
mod tags;
mod store;
mod theme;
mod ui;
mod unsorted;
mod views;
mod watch;

use rune::{App, AppSpec};
use std::time::Duration;

/// The window's size from the last launch (the default 1440 × 900 the first time).
fn saved_size(p: &prefs::Prefs) -> (f32, f32) {
    if let Some(size) = placement::saved(p).as_ref().and_then(placement::size_of) {
        return size;
    }
    match p.get("window.size").and_then(|v| v.as_array()).map(|a| (a.first().and_then(|x| x.as_f64()), a.get(1).and_then(|x| x.as_f64()))) {
        Some((Some(w), Some(h))) if w >= placement::MIN_SIZE.0 as f64 && h >= placement::MIN_SIZE.1 as f64 => (w as f32, h as f32),
        _ => (1440.0, 900.0),
    }
}

fn main() {
    i18n::init();
    // Headless runs (snapshots, scripted tests) never start a server of their own.
    let started = if rune::is_headless() { Ok(()) } else { server::start() };
    if let Err(e) = &started {
        server::app_log(&format!("server not started: {e}"));
    }
    let _ = app::START.set(started);
    let prefs = prefs::Prefs::load();
    let spec = AppSpec {
        setup: Some(app::setup),
        poll: Some(app::poll),
        on_key: Some(app::on_key),
        min_size: Some(placement::MIN_SIZE),
        ..AppSpec::new("Cratify", saved_size(&prefs), app::init, app::view)
    };
    // The window's top is drawn by the app (the sidebar and the toolbar), under the traffic lights.
    let mut app = App::new(spec).on_placement(app::on_placement).titlebar(rune::Titlebar::new(shell::BAND_H).traffic_lights(shell::LIGHTS.0, shell::LIGHTS.1));
    // Back where it was (Rune drops a position no display shows any more and keeps the size).
    if let Some(p) = placement::saved(&prefs).filter(|_| !rune::is_headless()) {
        app = app.window_placement(p);
    }
    menu::install(app)
        .on_quit_cleanup(server::STOP_WAIT + Duration::from_secs(1), |s, cleanup, _| {
            app::save_window(s);
            // Edits still waiting out their 250 ms are saved first.
            if let Some(st) = &mut s.store {
                st.flush_saves();
            }
            std::thread::spawn(move || {
                server::stop();
                cleanup.finish();
            });
        })
        .run();
}
