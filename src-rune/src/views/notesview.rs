//! Notes (views/notes.js): jot down thoughts about songs ("great opener", "mix out at the second
//! drop") and songs to remember. A note can be linked to a library song; a note about a file not in
//! Serato yet links itself once the file is imported (matched by path).

use crate::app::State;
use crate::i18n::{t, tr, trn};
use crate::model::analysis::effective_path;
use crate::model::norm;
use crate::notes::{SongFor, mini, note_input, pick_song, playable, playing_song, song_label, tag_chip, tags_of, when};
use crate::player;
use crate::prefs::Prefs;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Align, Color, Cursor, El, Key, KeyEvent, PointerPress, PopupItem, PopupMenu, ScrollSpec, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::{Value, json};

pub struct NotesView {
    pub search: TextEdit,
    pub scope: String,
    pub tag: Option<String>,
    /// (note id, its text being edited).
    pub editing: Option<(String, TextEdit)>,
    pub draft: TextEdit,
    pub draft_song: Value,
    saved_draft: String,
}

impl NotesView {
    pub fn load(p: &Prefs) -> NotesView {
        let draft = p.get_str("notes.draft").unwrap_or("").to_string();
        NotesView {
            search: TextEdit::default(),
            scope: p.get_str("notes.scope").unwrap_or("all").to_string(),
            tag: None,
            editing: None,
            draft: TextEdit::new(&draft),
            draft_song: p.get("notes.draftSong").cloned().unwrap_or(Value::Null),
            saved_draft: draft,
        }
    }
}

pub fn set_draft_song(s: &mut State, song: Value) {
    s.prefs.set("notes.draftSong", song.clone());
    s.notesview.draft_song = song;
}

fn save_draft(s: &mut State, tx: &mut Tx) {
    let text = s.notesview.draft.text.trim().to_string();
    if text.is_empty() {
        tx.focus("nv-draft", false);
        return;
    }
    let song = std::mem::take(&mut s.notesview.draft_song);
    if let Some(st) = &mut s.store {
        st.add_note(&text, song);
        st.toast(t("common.noteSaved"));
    }
    s.notesview.draft = TextEdit::default();
    s.notesview.saved_draft.clear();
    s.prefs.set_str("notes.draft", "");
    s.prefs.set("notes.draftSong", Value::Null);
}

fn start_edit(s: &mut State, tx: &mut Tx, id: String) {
    end_edit(s, true);
    let Some(text) = s.store.as_ref().and_then(|st| st.notes.iter().find(|n| n["id"] == id.as_str())).map(|n| n["text"].as_str().unwrap_or("").to_string()) else { return };
    let mut e = TextEdit::new(&text);
    e.set_caret(text.len());
    s.notesview.editing = Some((id, e));
    tx.focus_when_shown("nv-edit", false);
}

/// Ends editing a note (saving it, or not); an emptied note is deleted.
fn end_edit(s: &mut State, save: bool) {
    let Some((id, e)) = s.notesview.editing.take() else { return };
    if !save {
        return;
    }
    let Some(st) = &mut s.store else { return };
    let Some(note) = st.notes.iter().find(|n| n["id"] == id.as_str()) else { return };
    let text = e.text.trim().to_string();
    if text.is_empty() {
        st.delete_note(&id);
    } else if note["text"].as_str() != Some(text.as_str()) {
        st.update_note(&id, &text);
    }
}

fn link_song(s: &mut State, tx: &mut Tx, id: String) {
    let Some(n) = s.store.as_ref().and_then(|st| st.notes.iter().find(|n| n["id"] == id.as_str())).cloned() else { return };
    let linked = !n["song"].is_null();
    // Prefill with the note's first line (without #tags and bracketed parts), so "Artist - Title" links with one Return.
    let first = n["text"].as_str().unwrap_or("").lines().next().unwrap_or("").to_string();
    let mut q = String::new();
    let mut depth = 0;
    for c in first.chars() {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = (depth - 1).max(0),
            _ if depth == 0 => q.push(c),
            _ => {}
        }
    }
    let q: String = q.split_whitespace().filter(|w| !w.starts_with('#')).collect::<Vec<_>>().join(" ").chars().take(80).collect();
    pick_song(s, tx, if linked { t("notes.changeSong") } else { t("common.linkSong") }, if linked { String::new() } else { q }, SongFor::Note(id));
}

fn note_menu(s: &mut State, id: String, at: PointerPress, tx: &mut Tx) {
    let Some(st) = &s.store else { return };
    let Some(n) = st.notes.iter().find(|n| n["id"] == id.as_str()).cloned() else { return };
    let song = n["song"].clone();
    let item = if song.is_null() { None } else { playable(s, &song) };
    let path = st.note_track(&song).map(|t| effective_path(&st.eff, t).to_string()).or_else(|| song["path"].as_str().map(str::to_string));
    let mut menu = PopupMenu::new();
    if let Some(i) = &item {
        let playing = s.player.is_current(&i.key) && s.player.engine.playing();
        menu = menu.item(PopupItem::new("play", if playing { t("common.pause") } else { t("common.play") }));
    }
    menu = menu.item(PopupItem::new("edit", t("notes.edit"))).item(PopupItem::new("link", if song.is_null() { t("common.linkSongMenu") } else { t("notes.changeSongMenu") }));
    if !song.is_null() {
        menu = menu.item(PopupItem::new("unlink", t("notes.unlinkSong")));
    }
    if path.is_some() {
        menu = menu.item(PopupItem::new("finder", t("common.showInFinder")));
    }
    menu = menu.separator().item(PopupItem::new("delete", t("common.delete")).destructive(true));
    tx.popup_menu(menu, at, move |s: &mut State, picked: Option<&str>, tx: &mut Tx| match picked {
        Some("play") => {
            if let Some(i) = item.clone() {
                if s.player.is_current(&i.key) { player::toggle(s) } else { player::play(s, i, None) }
            }
        }
        Some("edit") => start_edit(s, tx, id.clone()),
        Some("link") => link_song(s, tx, id.clone()),
        Some("unlink") => {
            if let Some(st) = &mut s.store {
                st.set_note_song(&id, Value::Null);
            }
        }
        Some("finder") => {
            if let Some(p) = &path {
                crate::app::reveal(p);
            }
        }
        Some("delete") => {
            if let Some(st) = &mut s.store {
                st.delete_note(&id);
            }
        }
        _ => {}
    });
}

fn export_notes(s: &mut State) {
    let Some(st) = &s.store else { return };
    let mut notes: Vec<&Value> = st.notes.iter().collect();
    notes.sort_by_key(|n| std::cmp::Reverse(n["created"].as_i64().unwrap_or(0)));
    let mut lines = vec![format!("# {}", t("tab.notes")), String::new()];
    for n in notes {
        let song = if n["song"].is_null() { String::new() } else { format!(" · {}", song_label(s, &n["song"])) };
        lines.push(format!("## {}{song}", when(n["created"].as_i64().unwrap_or(0))));
        lines.push(String::new());
        lines.push(n["text"].as_str().unwrap_or("").to_string());
        lines.push(String::new());
    }
    let name = format!("cratify-notes-{}.md", crate::fmt::date(crate::store::now_ms() / 1000).replace('/', "-"));
    let path = crate::server::home().join("Downloads").join(&name);
    match std::fs::write(&path, lines.join("\n")) {
        Ok(()) => crate::app::toast(s, tr("download.saved", &[("name", &name)]), false),
        Err(e) => crate::app::toast(s, e.to_string(), true),
    }
}

pub fn on_key(_s: &mut State, e: &KeyEvent, tx: &mut Tx) -> bool {
    if e.mods.cmd || e.mods.ctrl || e.mods.alt {
        return false;
    }
    match &e.key {
        Key::Text(k) if k == "n" => tx.focus("nv-draft", true),
        Key::Text(k) if k == "/" => tx.focus("nv-search", true),
        _ => return false,
    }
    true
}

/// The Notes view's poll: keeps the unsaved note between launches.
pub fn poll(s: &mut State) -> bool {
    if s.notesview.draft.text != s.notesview.saved_draft {
        s.notesview.saved_draft = s.notesview.draft.text.clone();
        let d = s.notesview.saved_draft.clone();
        s.prefs.set_str("notes.draft", &d);
    }
    false
}

/// Leaving the tab keeps an edit instead of dropping it.
pub fn leave(s: &mut State) {
    end_edit(s, true);
}

fn compose(s: &State, th: &Theme) -> El {
    let v = &s.notesview;
    let playing = playing_song(s);
    let same = !playing.is_null() && !v.draft_song.is_null() && (if playing["id"].is_null() { playing["path"] == v.draft_song["path"] } else { playing["id"] == v.draft_song["id"] });
    let mut bar = row().w_full().gap(8.0).items_center();
    if v.draft_song.is_null() {
        bar = bar.child(ui::button_tx(th, "nv-link", t("common.linkSongMenu"), Kind::Normal, Size::Small, true, |s: &mut State, tx: &mut Tx| pick_song(s, tx, t("common.linkSong"), String::new(), SongFor::Draft)));
    } else {
        bar = bar.child(
            row()
                .gap(4.0)
                .pl(10.0)
                .pr(4.0)
                .py(3.0)
                .radius(999.0)
                .items_center()
                .fill(th.panel2)
                .border(1.0, th.border)
                .help(v.draft_song["path"].as_str().unwrap_or("").to_string())
                .child(text(format!("♪ {}", song_label(s, &v.draft_song))).font(theme::small()).color(th.text).truncate())
                .child(el().w(18.0).h(18.0).center().cursor(Cursor::Pointer).help(t("notes.unlink")).on_press(|s: &mut State| set_draft_song(s, Value::Null)).child(text("×").font(theme::body()).color(th.muted))),
        );
    }
    if !playing.is_null() && !same {
        let title = playing["title"].as_str().unwrap_or("").to_string();
        bar = bar.child(ui::button(th, "nv-playing", tr("notes.nowPlaying", &[("title", &title)]), Kind::Ghost, Size::Small, true, move |s: &mut State| set_draft_song(s, playing.clone())).help(t("notes.linkPlaying")));
    }
    bar = bar.child(el().grow(1.0)).child(text("⌘↵").font(theme::small()).color(th.muted)).child(ui::button_tx(th, "nv-save", t("common.saveNote"), Kind::Primary, Size::Small, true, save_draft));
    ui::panel(th)
        .key("nv-compose")
        .w_full()
        .padding(12.0)
        .gap(8.0)
        .child(note_input(th, &v.draft, "nv-draft", t("notes.notePlaceholder"), 72.0).on_edit(|s: &mut State| &mut s.notesview.draft).on_submit(save_draft))
        .child(bar)
}

fn song_line(s: &State, th: &Theme, song: &Value, nid: &str) -> El {
    let st = s.store.as_ref().unwrap();
    let trk = st.note_track(song);
    let item = playable(s, song);
    let mut r = row().w_full().gap(8.0).items_center();
    if let Some(i) = item {
        let playing = s.player.is_current(&i.key) && s.player.engine.playing();
        r = r.child(
            el().key(format!("nvp-{nid}"))
                .w(26.0)
                .h(26.0)
                .radius(6.0)
                .center()
                .border(1.0, th.border)
                .hover_fill(th.accent)
                .cursor(Cursor::Pointer)
                .help(t("common.preview"))
                .on_press(move |s: &mut State| {
                    if s.player.is_current(&i.key) { player::toggle(s) } else { player::play(s, i.clone(), None) }
                })
                .child(text(if playing { "❚❚" } else { "▶" }).font(TextStyle::new(11.0, 600.0)).color(th.text)),
        );
    }
    let tip = trk.map(|trk| effective_path(&st.eff, trk).to_string()).or_else(|| song["path"].as_str().map(str::to_string)).unwrap_or_default();
    r = r.child(text(song_label(s, song)).font(theme::medium()).color(th.text).truncate().shrink().help(tip));
    let tag = |bg: Color, fg: Color, s: String| el().px(6.0).h(17.0).radius(4.0).center().fill(bg).child(text(s).font(TextStyle::new(11.0, 500.0)).color(fg));
    match trk {
        Some(trk) => {
            let q = st.track_quality(trk);
            r = r.child(crate::ui::quality_badge(th, &q, true, theme::small()));
            r = r.child(if st.eff.rejected_tracks.contains(&trk.id) {
                tag(th.danger_soft, th.danger, t("common.rejected"))
            } else if st.eff.removed_tracks.contains_key(&trk.id) {
                tag(th.danger_soft, th.danger, t("common.removedInPlan"))
            } else {
                let n = st.eff.crates_of(trk.id).len();
                text(if n > 0 { trn(n as i64, "common.inCrateCount", &[]) } else { t("common.inNoCrate") }).font(theme::small()).color(th.muted)
            });
        }
        None => r = r.child(tag(th.warn_soft, th.warn, t("notes.notInSerato"))),
    }
    r
}

fn card(s: &State, th: &Theme, n: &Value) -> El {
    let id = n["id"].as_str().unwrap_or("").to_string();
    let song = &n["song"];
    let mut c = col().key(format!("nv-{id}")).w_full().gap(8.0).px(14.0).py(12.0).radius(12.0).fill(th.panel).border(1.0, th.border);
    if !song.is_null() {
        c = c.child(song_line(s, th, song, &id));
    }
    if let Some((eid, e)) = s.notesview.editing.as_ref().filter(|(eid, _)| *eid == id) {
        let _ = eid;
        return c
            .border(1.0, th.accent)
            .child(note_input(th, e, "nv-edit", String::new(), 72.0).on_edit(|s: &mut State| match &mut s.notesview.editing {
                Some((_, e)) => e,
                None => &mut s.scratch_edit,
            }).on_submit(|s: &mut State, _tx: &mut Tx| end_edit(s, true)).on_key_preview(|s: &mut State, e: &KeyEvent, _tx: &mut Tx| {
                if e.key == Key::Escape {
                    end_edit(s, false);
                    return true;
                }
                false
            }))
            .child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_center()
                    .child(text(t("notes.editHint")).font(theme::small()).color(th.muted).grow(1.0))
                    .child(ui::button(th, "nv-cancel", t("common.cancel"), Kind::Normal, Size::Small, true, |s: &mut State| end_edit(s, false)))
                    .child(ui::button(th, "nv-ok", t("common.save"), Kind::Primary, Size::Small, true, |s: &mut State| end_edit(s, true))),
            );
    }
    let text_ = n["text"].as_str().unwrap_or("").to_string();
    c = c.child(text(text_.clone()).font(theme::body()).color(th.text).wrap());
    let tags = tags_of(&text_);
    if !tags.is_empty() {
        let mut chips = row().flex_wrap().gap(6.0);
        for (k, tg) in tags.into_iter().enumerate() {
            let active = s.notesview.tag.as_deref() == Some(tg.as_str());
            let t2 = tg.clone();
            chips = chips.child(tag_chip(th, format!("nvt-{id}-{k}"), &tg, None, active).on_press(move |s: &mut State| {
                s.notesview.tag = if s.notesview.tag.as_deref() == Some(t2.as_str()) { None } else { Some(t2.clone()) };
            }));
        }
        c = c.child(chips);
    }
    let (created, updated) = (n["created"].as_i64().unwrap_or(0), n["updated"].as_i64().unwrap_or(0));
    let mut stamp = when(created);
    if updated != created {
        stamp.push_str(&format!(" · {}", t("notes.edited")));
    }
    let (i1, i2, i3, i4, i5) = (id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let mut foot = row().w_full().gap(6.0).items_center().child(text(stamp).font(theme::small()).color(th.muted).grow(1.0).help(if updated != created { tr("notes.editedAt", &[("time", &when(updated))]) } else { String::new() }));
    if song.is_null() {
        foot = foot.child(ui::button_tx(th, format!("nvl-{id}"), t("common.linkSongMenu"), Kind::Ghost, Size::Tiny, true, move |s: &mut State, tx: &mut Tx| link_song(s, tx, i1.clone())));
    }
    foot = foot
        .child(ui::button_tx(th, format!("nve-{id}"), t("notes.edit"), Kind::Ghost, Size::Tiny, true, move |s: &mut State, tx: &mut Tx| start_edit(s, tx, i2.clone())))
        .child(ui::button(th, format!("nvd-{id}"), t("common.delete"), Kind::Ghost, Size::Tiny, true, move |s: &mut State| {
            if let Some(st) = &mut s.store {
                st.delete_note(&i3);
            }
        }));
    c.child(foot)
        .on_secondary_press(move |s: &mut State, at: PointerPress, tx: &mut Tx| note_menu(s, i4.clone(), at, tx))
        .on_double_press(move |s: &mut State, tx: &mut Tx| start_edit(s, tx, i5.clone()))
}

/// The toolbar: the search, which notes (all, linked to a song, free) and Export.
pub fn toolbar(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return crate::shell::toolbar(s, th, Vec::new(), Vec::new()) };
    let v = &s.notesview;
    let all = &st.notes;
    let counts = [("all", all.len(), "notes.all"), ("song", all.iter().filter(|n| !n["song"].is_null()).count(), "notes.linkedSong"), ("free", all.iter().filter(|n| n["song"].is_null()).count(), "notes.noSongLinked")];
    let mut seg = ui::segmented(th);
    for (key, n, label) in counts {
        seg = seg.child(ui::seg(th, format!("nvs-{key}"), t(label), v.scope == key, Some((n as i64, None)), move |s: &mut State| {
            s.notesview.scope = key.to_string();
            s.prefs.set_str("notes.scope", key);
        }));
    }
    let search = text_input(&v.search, theme::small())
        .key("nv-search")
        .single_line()
        .align_y(Align::Center)
        .placeholder(t("notes.searchPlaceholder"), th.muted)
        .w(if crate::shell::content_w(s) < 1100.0 { 170.0 } else { 240.0 })
        .shrink()
        .min_w(110.0)
        .h(28.0)
        .min_h(28.0)
        .px(8.0)
        .radius(6.0)
        .fill(th.field)
        .border(1.0, th.border)
        .on_edit(|s: &mut State| &mut s.notesview.search);
    let export = ui::button(th, "nv-export", t("common.export"), Kind::Ghost, Size::Small, true, export_notes).help(t("notes.exportHint"));
    crate::shell::toolbar(s, th, vec![seg], vec![search, export])
}

pub fn view(s: &State, th: &Theme) -> El {
    let Some(st) = &s.store else { return el() };
    let v = &s.notesview;
    let all = &st.notes;
    // Tags, most used first.
    let mut tag_count: Vec<(String, usize)> = Vec::new();
    for n in all {
        for tg in tags_of(n["text"].as_str().unwrap_or("")) {
            match tag_count.iter_mut().find(|x| x.0 == tg) {
                Some(e) => e.1 += 1,
                None => tag_count.push((tg, 1)),
            }
        }
    }
    tag_count.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let active_tag = v.tag.clone().filter(|tg| tag_count.iter().any(|x| x.0 == *tg));
    let q = norm(&v.search.text);
    let words: Vec<&str> = q.split(' ').filter(|w| !w.is_empty()).collect();
    let mut shown: Vec<&Value> = all
        .iter()
        .filter(|n| match v.scope.as_str() {
            "song" => !n["song"].is_null(),
            "free" => n["song"].is_null(),
            _ => true,
        })
        .filter(|n| active_tag.as_ref().is_none_or(|tg| tags_of(n["text"].as_str().unwrap_or("")).contains(tg)))
        .filter(|n| {
            if words.is_empty() {
                return true;
            }
            let hay = norm(&format!("{} {}", n["text"].as_str().unwrap_or(""), if n["song"].is_null() { String::new() } else { song_label(s, &n["song"]) }));
            words.iter().all(|w| hay.contains(w))
        })
        .collect();
    shown.sort_by_key(|n| std::cmp::Reverse(n["created"].as_i64().unwrap_or(0)));
    let mut list = col().w_full().gap(10.0);
    if all.is_empty() {
        list = list.child(col().w_full().py(40.0).gap(8.0).items_center().child(text(t("notes.empty")).font(theme::body()).color(th.muted)).child(text(t("notes.emptyHint")).font(theme::small()).color(th.muted).wrap()).child(text(t("notes.contextMenuHint")).font(theme::small()).color(th.muted).wrap()));
    } else if shown.is_empty() {
        list = list.child(el().w_full().py(40.0).center().child(text(t("notes.noNotesMatch")).font(theme::body()).color(th.muted)));
    }
    for n in shown {
        list = list.child(card(s, th, n));
    }
    let mut panel = ui::panel(th).key("nv-list").w_full().grow(1.0).min_h(0.0).pt(12.0);
    if !tag_count.is_empty() {
        let mut chips = row().w_full().flex_wrap().gap(6.0).px(12.0).pb(8.0);
        for (k, (tg, n)) in tag_count.iter().enumerate() {
            let active = active_tag.as_deref() == Some(tg.as_str());
            let t2 = tg.clone();
            chips = chips.child(tag_chip(th, format!("nvtag-{k}"), tg, Some(*n), active).on_press(move |s: &mut State| {
                s.notesview.tag = if s.notesview.tag.as_deref() == Some(t2.as_str()) { None } else { Some(t2.clone()) };
            }));
        }
        panel = panel.child(chips);
    }
    panel = panel.child(col().key("nv-scroll").w_full().grow(1.0).min_h(0.0).px(12.0).pb(12.0).scroll(ScrollSpec { stick_bottom: false }).child(list));
    let _ = json!(null);
    col().key("view-notes").w_full().max_w(900.0).self_center().grow(1.0).min_h(0.0).gap(12.0).padding(12.0).child(compose(s, th)).child(panel).children(st.notes_error.as_ref().map(|e| text(tr("common.notesReadFailed", &[("error", e)])).font(theme::small()).color(th.danger)))
}

#[allow(dead_code)]
fn unused(th: &Theme, n: &Value) -> El {
    mini(th, n)
}
