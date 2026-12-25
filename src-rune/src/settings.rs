//! Settings (settings.js, musicFolders.js): which ffmpeg is used, the music folders, where previews
//! start and the language. Each change is saved as soon as it is made. The music folders are what
//! the Folders view scans; until the user confirms them the server suggests some, asked once.

use crate::app::{Msg, State};
use crate::i18n::{t, tr};
use crate::modal::{self, Modal};
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Align, Cursor, El, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};
use std::collections::HashSet;

const BREW_INSTALL: &str = "brew install ffmpeg";

pub enum SettingsMsg {
    Ffmpeg(Result<Value, String>),
    FfmpegChanged(Result<Value, String>, bool),
    Folders(Result<Value, String>, bool),
    FolderChosen(Result<Value, String>),
    FoldersSaved(Result<Value, String>),
    FoldersEdit(Result<Value, String>),
}

#[derive(Default)]
pub struct SettingsDialog {
    pub ffmpeg: Option<Value>,
    pub ffmpeg_error: Option<String>,
    pub busy: bool,
    pub folders: Option<Value>,
    pub folders_error: Option<String>,
}

pub struct MusicFoldersDialog {
    pub folders: Vec<String>,
    pub missing: HashSet<String>,
    pub input: TextEdit,
    pub error: Option<String>,
    pub first_run: bool,
    pub busy: bool,
}

fn send(s: &State, f: impl FnOnce() -> SettingsMsg + Send + 'static) {
    let (tx, w) = (s.tx.clone(), s.waker.clone());
    std::thread::spawn(move || {
        let _ = tx.send(Msg::Settings(f()));
        if let Some(w) = w {
            w();
        }
    });
}

fn err(e: crate::http::ApiError) -> String {
    e.message
}

pub fn open(s: &mut State) {
    s.modal = Some(Modal::Settings(SettingsDialog::default()));
    send(s, || SettingsMsg::Ffmpeg(crate::http::get("/api/ffmpeg").map_err(err)));
    send(s, || SettingsMsg::Folders(crate::http::get("/api/music-folders").map_err(err), false));
}

/// Edits the music folders (from the Folders view).
pub fn edit_music_folders(s: &mut State) {
    send(s, || SettingsMsg::FoldersEdit(crate::http::get("/api/music-folders").map_err(err)));
}

/// On the first start (folders never confirmed), shows the suggestion once so the user sees what is scanned.
pub fn ask_once(s: &mut State) {
    if crate::server::port_open() {
        send(s, || SettingsMsg::Folders(crate::http::get("/api/music-folders").map_err(err), true));
    }
}

fn settings(s: &mut State) -> Option<&mut SettingsDialog> {
    match &mut s.modal {
        Some(Modal::Settings(d)) => Some(d),
        _ => None,
    }
}

fn folders_dialog(s: &mut State) -> Option<&mut MusicFoldersDialog> {
    match &mut s.modal {
        Some(Modal::MusicFolders(d)) => Some(d),
        _ => None,
    }
}

pub fn on_msg(s: &mut State, m: SettingsMsg) {
    match m {
        SettingsMsg::Ffmpeg(r) => {
            if let Some(d) = settings(s) {
                match r {
                    Ok(v) => d.ffmpeg = Some(v),
                    Err(e) => d.ffmpeg_error = Some(tr("settings.ffmpegReadFailed", &[("error", &e)])),
                }
            }
        }
        SettingsMsg::FfmpegChanged(r, reset) => {
            if let Some(d) = settings(s) {
                d.busy = false;
            }
            match r {
                Ok(v) if v["cancelled"] == true => {}
                Ok(v) => {
                    let text = if reset { t("settings.ffmpegReset") } else { tr("settings.ffmpegSet", &[("version", &v["version"].as_str().unwrap_or(""))]) };
                    crate::app::toast(s, text, false);
                    if let Some(d) = settings(s) {
                        d.ffmpeg = Some(v);
                    }
                    // The Quality tab, the suspect marks and the Spectrum buttons follow.
                    if let Some(st) = &mut s.store {
                        st.refresh_spectrum();
                    }
                }
                Err(e) => {
                    if let Some(d) = settings(s) {
                        d.ffmpeg_error = Some(e);
                    }
                }
            }
        }
        SettingsMsg::Folders(r, ask) => {
            if ask {
                if let Ok(v) = r
                    && v["saved"] != true
                    && s.modal.is_none()
                {
                    open_folders(s, &v, true);
                }
                return;
            }
            if let Some(d) = settings(s) {
                match r {
                    Ok(v) => d.folders = Some(v),
                    Err(e) => d.folders_error = Some(tr("folderSettings.readFailed", &[("error", &e)])),
                }
            }
        }
        SettingsMsg::FoldersEdit(r) => match r {
            Ok(v) => open_folders(s, &v, false),
            Err(e) => crate::app::toast(s, tr("folderSettings.readFailed", &[("error", &e)]), true),
        },
        SettingsMsg::FolderChosen(r) => {
            let Some(d) = folders_dialog(s) else { return };
            d.busy = false;
            match r {
                Ok(v) => {
                    if let Some(p) = v["path"].as_str().filter(|p| !p.is_empty())
                        && !d.folders.iter().any(|f| f == p)
                    {
                        d.folders.push(p.to_string());
                    }
                }
                Err(e) => d.error = Some(e),
            }
        }
        SettingsMsg::FoldersSaved(r) => match r {
            Ok(_) => {
                s.modal = None;
                crate::app::toast(s, t("folderSettings.saved"), false);
                if let Some(st) = &mut s.store {
                    st.load_folders(true);
                }
            }
            Err(e) => {
                if let Some(d) = folders_dialog(s) {
                    d.busy = false;
                    d.error = Some(e);
                }
            }
        },
    }
}

fn choose_ffmpeg(s: &mut State) {
    let Some(d) = settings(s) else { return };
    if d.busy {
        return;
    }
    d.busy = true;
    send(s, || SettingsMsg::FfmpegChanged(crate::http::post("/api/ffmpeg/choose", &json!({})).map_err(err), false));
}

fn use_found(s: &mut State) {
    let Some(d) = settings(s) else { return };
    if d.busy {
        return;
    }
    d.busy = true;
    send(s, || SettingsMsg::FfmpegChanged(crate::http::put("/api/ffmpeg", &json!({ "path": null })).map_err(err), true));
}

fn set_lang(s: &mut State, zh: bool) {
    if crate::i18n::is_zh() == zh {
        return;
    }
    crate::i18n::set_zh(zh);
    crate::menu::rebuild();
    let value = if zh { "zh" } else { "en" };
    std::thread::spawn(move || {
        let _ = crate::http::post("/api/settings", &json!({ "lang": value }));
    });
    let _ = s;
}

fn open_folders(s: &mut State, v: &Value, first_run: bool) {
    let folders: Vec<String> = v["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    let missing: HashSet<String> = v["missing"].as_array().into_iter().flatten().filter_map(Value::as_str).map(str::to_string).collect();
    s.modal = Some(Modal::MusicFolders(MusicFoldersDialog { folders, missing, input: TextEdit::default(), error: None, first_run, busy: false }));
}

fn add_typed(d: &mut MusicFoldersDialog) {
    let p = d.input.text.trim().to_string();
    if !p.is_empty() && !d.folders.contains(&p) {
        d.folders.push(p);
    }
    d.input = TextEdit::default();
    d.error = None;
}

fn save_folders(s: &mut State) {
    let Some(d) = folders_dialog(s) else { return };
    add_typed(d);
    d.busy = true;
    let folders = d.folders.clone();
    send(s, move || SettingsMsg::FoldersSaved(crate::http::put("/api/music-folders", &json!({ "folders": folders })).map_err(err)));
}

fn section(th: &Theme, title: &str, explanation: Option<String>, body: El) -> El {
    let mut c = col().w_full().gap(8.0).pb(14.0).border_sides([0.0, 0.0, 1.0, 0.0], th.border_soft).child(text(title.to_string()).font(TextStyle::new(14.0, 600.0)).color(th.text));
    if let Some(e) = explanation {
        c = c.child(text(e).font(theme::small()).color(th.muted).wrap());
    }
    c.child(body)
}

fn install_command(th: &Theme) -> El {
    row()
        .gap(8.0)
        .items_center()
        .child(el().px(10.0).py(6.0).radius(6.0).fill(th.panel2).border(1.0, th.border).child(text(BREW_INSTALL).font(TextStyle::new(12.0, 400.0).mono()).color(th.text)))
        .child(ui::button_tx(th, "set-copy", t("common.copy"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| {
            tx.copy(BREW_INSTALL);
            crate::app::toast(s, t("common.copied"), false);
        }))
}

fn notice(th: &Theme, s: String) -> El {
    el().w_full().px(12.0).py(9.0).radius(8.0).fill(th.warn_soft).child(text(s).font(theme::small()).color(th.text).wrap())
}

pub fn view(s: &State, th: &Theme, d: &SettingsDialog) -> El {
    // ffmpeg
    let mut ff = col().w_full().gap(8.0);
    match (&d.ffmpeg, &d.ffmpeg_error) {
        (None, None) => ff = ff.child(text(t("settings.ffmpegLooking")).font(theme::small()).color(th.muted)),
        (None, Some(e)) => ff = ff.child(text(e.clone()).font(theme::small()).color(th.danger)),
        (Some(v), e) => {
            let path = v["path"].as_str().unwrap_or("");
            if v["chosenMissing"] == true {
                let mut msg = tr("settings.ffmpegChosenMissing", &[("path", &v["chosen"].as_str().unwrap_or(""))]);
                if !path.is_empty() {
                    msg.push_str(&format!(" {}", t("settings.ffmpegUsingFound")));
                }
                ff = ff.child(notice(th, msg));
            }
            if path.is_empty() {
                ff = ff.child(notice(th, t("settings.ffmpegNone"))).child(col().gap(4.0).child(text(t("settings.installInTerminal")).font(theme::small()).color(th.muted)).child(install_command(th)));
            } else {
                let mut r = row().w_full().gap(8.0).items_center().child(text(path.to_string()).font(TextStyle::new(12.0, 400.0).mono()).color(th.text).truncate().shrink().help(path.to_string()));
                if let Some(ver) = v["version"].as_str() {
                    r = r.child(el().px(6.0).h(17.0).radius(4.0).center().fill(th.ok_soft).child(text(tr("settings.ffmpegVersion", &[("version", &ver)])).font(TextStyle::new(11.0, 500.0)).color(th.ok)));
                }
                r = r.child(text(if v["source"] == "chosen" { t("settings.ffmpegChosen") } else { t("settings.ffmpegFound") }).font(theme::small()).color(th.muted));
                ff = ff.child(r);
            }
            let mut actions = row().gap(8.0).child(ui::button(th, "set-ff-choose", t("settings.ffmpegChoose"), Kind::Normal, Size::Small, !d.busy, choose_ffmpeg));
            if v["chosen"].as_str().is_some_and(|c| !c.is_empty()) {
                actions = actions.child(ui::button(th, "set-ff-found", t("settings.ffmpegUseFound"), Kind::Ghost, Size::Small, !d.busy, use_found));
            }
            ff = ff.child(actions).child(text(t("settings.ffmpegHint")).font(theme::small()).color(th.muted).wrap());
            if let Some(e) = e {
                ff = ff.child(text(e.clone()).font(theme::small()).color(th.danger));
            }
        }
    }
    // music folders
    let mut mf = col().w_full().gap(8.0);
    match (&d.folders, &d.folders_error) {
        (_, Some(e)) => mf = mf.child(text(e.clone()).font(theme::small()).color(th.danger)),
        (None, None) => {}
        (Some(v), None) => {
            let missing: HashSet<&str> = v["missing"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let list: Vec<&str> = v["folders"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
            let mut box_ = col().w_full().radius(8.0).fill(th.panel2).border(1.0, th.border).padding(6.0).gap(2.0);
            if list.is_empty() {
                box_ = box_.child(el().px(8.0).py(6.0).child(text(t("folderSettings.empty")).font(theme::small()).color(th.muted)));
            }
            for f in &list {
                let mut r = row().w_full().gap(8.0).px(8.0).py(4.0).items_center().child(text(crate::fmt::short_path(f)).font(TextStyle::new(12.0, 400.0).mono()).color(th.text).truncate().shrink().help(f.to_string()));
                if missing.contains(f) {
                    r = r.child(text(t("folderSettings.notFound")).font(theme::small()).color(th.danger));
                }
                box_ = box_.child(r);
            }
            let v2 = v.clone();
            mf = mf.child(box_).child(row().child(ui::button(th, "set-mf-edit", t("settings.foldersEdit"), Kind::Normal, Size::Small, true, move |s: &mut State| open_folders(s, &v2, false))));
        }
    }
    // previews
    let mut start = ui::segmented(th);
    for f in crate::player::START_CHOICES {
        let label = if f == 0.0 { t("player.startAtBeginning") } else { format!("{}%", (f * 100.0).round() as i64) };
        start = start.child(ui::seg(th, format!("set-start-{}", (f * 100.0) as i64), label, (s.player.start_at - f).abs() < 1e-6, None, move |s: &mut State| {
            s.player.start_at = f;
            s.prefs.set("player.startAt", json!(f));
        }));
    }
    // the beatgrid's numbering
    let mut unit = ui::segmented(th);
    for u in crate::player::GRID_UNITS {
        let label = t(if u == 4 { "settings.gridUnitBar" } else { "settings.gridUnit8" });
        unit = unit.child(ui::seg(th, format!("set-unit-{u}"), label, s.player.grid_unit == u, None, move |s: &mut State| {
            s.player.grid_unit = u;
            s.prefs.set("grid.unit", json!(u));
        }));
    }
    // language
    let zh = crate::i18n::is_zh();
    let lang = ui::segmented(th).child(ui::seg(th, "set-en", t("settings.langEnglish"), !zh, None, |s: &mut State| set_lang(s, false))).child(ui::seg(th, "set-zh", t("settings.langChinese"), zh, None, |s: &mut State| set_lang(s, true)));
    modal::frame(
        th,
        &t("settings.title"),
        true,
        vec![
            col()
                .w_full()
                .max_h((s.window_h.get() - 200.0).clamp(240.0, 720.0)) // the dialog's title and button stay in the window
                .scroll(rune::ScrollSpec { stick_bottom: false })
                .gap(14.0)
                .child(section(th, "ffmpeg", Some(t("settings.ffmpegExplanation")), ff))
                .child(section(th, &t("folderSettings.title"), Some(t("settings.foldersExplanation")), mf))
                .child(section(th, &t("settings.previewTitle"), Some(t("settings.previewExplanation")), row().child(start)))
                .child(section(th, &t("settings.gridUnitTitle"), Some(t("settings.gridUnitExplanation")), row().child(unit)))
                .child(col().w_full().gap(8.0).child(text(t("settings.langTitle")).font(TextStyle::new(14.0, 600.0)).color(th.text)).child(row().child(lang))),
        ],
        vec![ui::button(th, "set-done", t("common.done"), Kind::Primary, Size::Normal, true, modal::close)],
    )
}

pub fn folders_view(th: &Theme, d: &MusicFoldersDialog) -> El {
    let mut list = col().w_full().radius(8.0).fill(th.panel2).border(1.0, th.border).padding(6.0).gap(2.0);
    if d.folders.is_empty() {
        list = list.child(el().px(8.0).py(6.0).child(text(t("folderSettings.empty")).font(theme::small()).color(th.muted)));
    }
    for (i, f) in d.folders.iter().enumerate() {
        let mut r = row().key(format!("mf-{i}")).w_full().gap(8.0).px(8.0).py(4.0).items_center().child(text(crate::fmt::short_path(f)).font(TextStyle::new(12.0, 400.0).mono()).color(th.text).truncate().grow(1.0).shrink().help(f.clone()));
        if d.missing.contains(f) {
            r = r.child(text(t("folderSettings.notFound")).font(theme::small()).color(th.danger));
        }
        let p = f.clone();
        r = r.child(
            el().w(24.0)
                .h(24.0)
                .radius(6.0)
                .center()
                .hover_fill(th.hover)
                .cursor(Cursor::Pointer)
                .help(tr("folderSettings.remove", &[("path", f)]))
                .on_press(move |s: &mut State| {
                    if let Some(d) = folders_dialog(s) {
                        d.folders.retain(|x| *x != p);
                    }
                })
                .child(text("✕").font(theme::small()).color(th.muted)),
        );
        list = list.child(r);
    }
    let add = row()
        .w_full()
        .gap(8.0)
        .items_center()
        .child(ui::button(th, "mf-choose", t("folderSettings.chooseFolder"), Kind::Normal, Size::Small, !d.busy, |s: &mut State| {
            let Some(d) = folders_dialog(s) else { return };
            d.busy = true;
            send(s, || SettingsMsg::FolderChosen(crate::http::post("/api/music-folders/choose", &json!({})).map_err(err)));
        }))
        .child(
            text_input(&d.input, theme::small())
                .key("mf-input")
                .single_line()
                .align_y(Align::Center)
                .placeholder(t("folderSettings.pathPlaceholder"), th.muted)
                .grow(1.0)
                .h(28.0)
                .min_h(28.0)
                .px(8.0)
                .radius(6.0)
                .fill(th.field)
                .border(1.0, th.border)
                .on_edit(|s: &mut State| match &mut s.modal {
                    Some(Modal::MusicFolders(d)) => &mut d.input,
                    _ => &mut s.scratch_edit,
                })
                .on_submit(|s: &mut State, _tx: &mut Tx| {
                    if let Some(d) = folders_dialog(s) {
                        add_typed(d);
                    }
                }),
        )
        .child(ui::button(th, "mf-add", t("folderSettings.add"), Kind::Normal, Size::Small, true, |s: &mut State| {
            if let Some(d) = folders_dialog(s) {
                add_typed(d);
            }
        }));
    let mut body = vec![text(t("folderSettings.explanation")).font(theme::body()).color(th.muted).wrap()];
    if d.first_run {
        body.push(text(t("folderSettings.suggestedNote")).font(theme::small()).color(th.text).wrap());
    }
    body.push(list);
    body.push(add);
    if let Some(e) = &d.error {
        body.push(text(e.clone()).font(theme::small()).color(th.danger));
    }
    let mut actions = Vec::new();
    if !d.first_run {
        actions.push(ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close));
    }
    actions.push(ui::button(th, "mf-save", if d.first_run { t("folderSettings.scanButton") } else { t("common.save") }, Kind::Primary, Size::Normal, !d.busy, save_folders));
    modal::frame(th, &if d.first_run { t("folderSettings.firstRunTitle") } else { t("folderSettings.title") }, true, body, actions)
}
