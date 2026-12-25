//! Notes about songs (notes.js): the note dialog for one song, the song picker, and helpers the
//! Notes view and the song menus share. A note is free text (#tags allowed), optionally linked to a
//! song; notes live in notes.json on the server, never in Serato.

use crate::app::State;
use crate::i18n::{t, tr, trn};
use crate::modal::{self, Modal};
use crate::model::Track;
use crate::model::analysis::{live_tracks, track_matches};
use crate::player::Item;
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{Align, Color, Cursor, El, Key, KeyEvent, TextEdit, TextStyle, Tx, col, el, row, text, text_input};
use serde_json::Value;

/// Lower-cased #tags in a note's text, without the #.
pub fn tags_of(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut chars = text.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if c != '#' {
            continue;
        }
        let rest = &text[i + 1..];
        let end = rest.char_indices().find(|(_, c)| !(c.is_alphanumeric() || *c == '_' || *c == '-')).map_or(rest.len(), |(k, _)| k);
        if end > 0 {
            let tag = rest[..end].to_lowercase();
            if !out.contains(&tag) {
                out.push(tag);
            }
        }
    }
    out
}

/// "2026/12/23 14:05" for a note's time (milliseconds).
pub fn when(ms: i64) -> String {
    format!("{} {}", crate::fmt::date(ms / 1000), crate::fmt::time(ms / 1000))
}

/// The song in the player, as a song reference, or Null.
pub fn playing_song(s: &State) -> Value {
    let Some(st) = &s.store else { return Value::Null };
    let Some(c) = &s.player.current else { return Value::Null };
    match c.item.track_id.and_then(|id| st.base.tracks.get(&id)) {
        Some(t) => st.song_ref(Some(t), ""),
        None if c.item.key.starts_with('f') => st.song_ref(None, &c.item.path),
        None => Value::Null,
    }
}

/// Something the player can play for a note's song.
pub fn playable(s: &State, song: &Value) -> Option<Item> {
    let st = s.store.as_ref()?;
    if let Some(t) = st.note_track(song) {
        return t.exists.then(|| Item::track(t));
    }
    let path = song["path"].as_str()?;
    Some(Item::file(path, song["title"].as_str().unwrap_or(""), &t("common.fileNotInSerato")))
}

/// "Title — Artist" for a note's song.
pub fn song_label(s: &State, song: &Value) -> String {
    let st = s.store.as_ref();
    let (title, artist) = match st.and_then(|st| st.note_track(song)) {
        Some(t) => (t.name().to_string(), t.artist.clone()),
        None => (song["title"].as_str().unwrap_or("").to_string(), song["artist"].as_str().unwrap_or("").to_string()),
    };
    if artist.is_empty() { title } else { format!("{title} — {artist}") }
}

// ---------- the note dialog ----------

pub struct NoteDialog {
    pub song: Value,
    pub edit: TextEdit,
}

/// Writes a note about one song (a library song, or a file by path); shows its earlier notes.
pub fn note_dialog(s: &mut State, tx: &mut Tx, track: Option<i64>, path: &str) {
    let Some(st) = &s.store else { return };
    let song = st.song_ref(track.and_then(|id| st.base.tracks.get(&id)), path);
    s.modal = Some(Modal::Note(NoteDialog { song, edit: TextEdit::default() }));
    tx.focus_when_shown("note-input", false);
}

fn save_note(s: &mut State) {
    let Some(Modal::Note(d)) = s.modal.take() else { return };
    let text = d.edit.text.trim().to_string();
    if text.is_empty() {
        return;
    }
    if let Some(st) = &mut s.store {
        st.add_note(&text, d.song);
        st.toast(t("common.noteSaved"));
    }
}

pub fn note_input(th: &Theme, edit: &TextEdit, key: &'static str, placeholder: String, min_h: f32) -> El {
    text_input(edit, theme::body())
        .key(key)
        .return_inserts_newline(true)
        .placeholder(placeholder, th.muted)
        .w_full()
        .min_h(min_h)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(th.field)
        .border(1.0, th.border)
}

pub fn note_view(s: &State, th: &Theme, d: &NoteDialog) -> El {
    let Some(st) = &s.store else { return el() };
    let earlier: Vec<&Value> = match st.note_track(&d.song) {
        Some(t) => st.notes_for(t.id),
        None => st.notes_for_path(d.song["path"].as_str().unwrap_or("")),
    };
    let mut body = Vec::new();
    if !earlier.is_empty() {
        let mut h = col().w_full().gap(6.0).child(ui::section_label(th, &trn(earlier.len() as i64, "notes.earlierNotes", &[])));
        for n in earlier.iter().take(5) {
            h = h.child(mini(th, n));
        }
        body.push(h);
    }
    body.push(
        note_input(th, &d.edit, "note-input", t("notes.songNotePlaceholder"), 96.0)
            .on_edit(|s: &mut State| match &mut s.modal {
                Some(Modal::Note(d)) => &mut d.edit,
                _ => &mut s.scratch_edit,
            })
            .on_submit(|s: &mut State, _tx: &mut Tx| save_note(s)),
    );
    body.push(row().gap(6.0).flex_wrap().child(text(format!("{} ⌘↵", t("notes.saveHint"))).font(theme::small()).color(th.muted)).child(ui::view_link(th, "note-all", t("notes.allNotesLink"), crate::app::ViewId::Notes)));
    let title = tr("notes.dialogTitle", &[("title", &d.song["title"].as_str().unwrap_or(""))]);
    modal::frame(th, &title, false, body, vec![ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close), ui::button(th, "note-save", t("common.saveNote"), Kind::Primary, Size::Normal, !d.edit.text.trim().is_empty(), save_note)])
}

/// A small read-only note (in the song details, the dialog's history).
pub fn mini(th: &Theme, n: &Value) -> El {
    col()
        .w_full()
        .gap(2.0)
        .px(10.0)
        .py(8.0)
        .radius(8.0)
        .fill(th.panel2)
        .border(1.0, th.border_soft)
        .child(text(n["text"].as_str().unwrap_or("").to_string()).font(theme::small()).color(th.text).wrap())
        .child(text(when(n["updated"].as_i64().or(n["created"].as_i64()).unwrap_or(0))).font(theme::small()).color(th.muted))
}

/// The ✎ after a song's title when it has notes (notes.js `noteMark`): the newest three as its
/// tooltip; a click opens the note dialog. None without notes.
pub fn mark(st: &crate::store::Store, th: &Theme, track: Option<i64>, path: &str) -> Option<El> {
    let notes = match track {
        Some(id) => st.notes_for(id),
        None => st.notes_for_path(path),
    };
    if notes.is_empty() {
        return None;
    }
    let clip = |s: &str| if s.chars().count() > 160 { format!("{}…", s.chars().take(160).collect::<String>()) } else { s.to_string() };
    let mut tip: Vec<String> = notes.iter().take(3).map(|n| format!("{}\n{}", when(n["created"].as_i64().unwrap_or(0)), clip(n["text"].as_str().unwrap_or("")))).collect();
    if notes.len() > 3 {
        tip.push(trn(notes.len() as i64 - 3, "common.moreInNotes", &[]));
    }
    let path = path.to_string();
    Some(
        text("✎")
            .key("note-mark")
            .font(theme::small())
            .color(th.accent)
            .cursor(Cursor::Pointer)
            .label(trn(notes.len() as i64, "notes.count", &[]))
            .help(tip.join("\n\n"))
            .on_press(move |s: &mut State, tx: &mut Tx| note_dialog(s, tx, track, &path)),
    )
}

/// The song menu item "Add a note…" / "Notes (2)…".
pub fn menu_label(s: &State, track: Option<i64>, path: &str) -> String {
    let Some(st) = &s.store else { return t("common.addNote") };
    let n = match track {
        Some(id) => st.notes_for(id).len(),
        None => st.notes_for_path(path).len(),
    };
    if n > 0 { tr("notes.addNoteCount", &[("n", &n)]) } else { t("common.addNote") }
}

// ---------- picking a library song ----------

#[derive(Clone)]
pub enum SongFor {
    /// The song the next note in the Notes view is about.
    Draft,
    /// Links this note.
    Note(String),
}

pub struct SongPicker {
    pub title: String,
    pub edit: TextEdit,
    pub index: usize,
    pub purpose: SongFor,
}

pub fn pick_song(s: &mut State, tx: &mut Tx, title: String, query: String, purpose: SongFor) {
    let mut edit = TextEdit::new(&query);
    let n = edit.text.len();
    edit.set_selection(0, n);
    s.modal = Some(Modal::PickSong(SongPicker { title, edit, index: 0, purpose }));
    tx.focus_when_shown("song-pick-input", false);
}

/// Songs for the typed text; with nothing typed, the song playing and the newest ones.
fn results<'a>(s: &'a State, q: &str) -> Vec<&'a Track> {
    let Some(st) = &s.store else { return Vec::new() };
    let q = q.trim();
    if !q.is_empty() {
        return live_tracks(&st.base, &st.eff).filter(|t| track_matches(&st.eff, t, q)).take(60).collect();
    }
    let playing = s.player.track_id().and_then(|id| st.base.tracks.get(&id));
    let mut newest: Vec<&Track> = live_tracks(&st.base, &st.eff).collect();
    newest.sort_by(|a, b| b.added_at.cmp(&a.added_at));
    let mut out: Vec<&Track> = playing.into_iter().collect();
    out.extend(newest.into_iter().filter(|t| Some(t.id) != playing.map(|p| p.id)).take(30));
    out
}

fn choose_song(s: &mut State, i: usize) {
    let id = match &s.modal {
        Some(Modal::PickSong(p)) => results(s, &p.edit.text).get(i).map(|t| t.id),
        _ => None,
    };
    let Some(id) = id else { return };
    let Some(Modal::PickSong(p)) = s.modal.take() else { return };
    let Some(st) = &mut s.store else { return };
    let song = st.song_ref(st.base.tracks.get(&id), "");
    match p.purpose {
        SongFor::Draft => crate::views::notesview::set_draft_song(s, song),
        SongFor::Note(nid) => st.set_note_song(&nid, song),
    }
}

pub fn song_pick_key(s: &mut State, e: &KeyEvent) -> bool {
    let n = match &s.modal {
        Some(Modal::PickSong(p)) => results(s, &p.edit.text).len(),
        _ => return false,
    };
    let Some(Modal::PickSong(p)) = &mut s.modal else { return false };
    match e.key {
        Key::Down => p.index = (p.index + 1).min(n.saturating_sub(1)),
        Key::Up => p.index = p.index.saturating_sub(1),
        _ => return false,
    }
    true
}

pub fn song_pick_view(s: &State, th: &Theme, p: &SongPicker) -> El {
    let list_items = results(s, &p.edit.text);
    let playing = s.player.track_id();
    let index = p.index.min(list_items.len().saturating_sub(1));
    let input = text_input(&p.edit, theme::body())
        .key("song-pick-input")
        .single_line()
        .align_y(Align::Center)
        .placeholder(t("notes.songSearchPlaceholder"), th.muted)
        .w_full()
        .h(34.0)
        .min_h(34.0)
        .px(10.0)
        .radius(8.0)
        .fill(th.field)
        .border(1.0, th.border)
        .on_edit(|s: &mut State| match &mut s.modal {
            Some(Modal::PickSong(p)) => {
                p.index = 0;
                &mut p.edit
            }
            _ => &mut s.scratch_edit,
        })
        .on_submit(|s: &mut State, _tx: &mut Tx| {
            let i = match &s.modal {
                Some(Modal::PickSong(p)) => p.index,
                _ => 0,
            };
            choose_song(s, i);
        });
    let mut list = col().w_full().max_h(380.0).scroll(rune::ScrollSpec { stick_bottom: false }).gap(2.0);
    for (i, trk) in list_items.iter().enumerate() {
        let info = if Some(trk.id) == playing { t("notes.playing") } else { [crate::fmt::bpm(trk.bpm), trk.key.clone()].into_iter().filter(|x| !x.is_empty() && x != "–").collect::<Vec<_>>().join(" · ") };
        list = list.child(
            row()
                .key(format!("sp-{i}"))
                .w_full()
                .gap(10.0)
                .px(10.0)
                .py(6.0)
                .radius(6.0)
                .items_center()
                .fill(if i == index { th.accent_soft } else { Color::TRANSPARENT })
                .hover_fill(if i == index { th.accent_soft } else { th.hover })
                .cursor(Cursor::Pointer)
                .on_press(move |s: &mut State| choose_song(s, i))
                .child(col().grow(1.0).shrink().min_w(0.0).child(text(trk.name().to_string()).font(theme::body()).color(th.text).truncate()).child(text(trk.artist.clone()).font(theme::small()).color(th.muted).truncate()))
                .child(text(info).font(theme::small()).color(th.muted)),
        );
    }
    if list_items.is_empty() {
        list = list.child(el().w_full().py(20.0).center().child(text(t("notes.noMatchingSongs")).font(theme::small()).color(th.muted)));
    }
    modal::frame(
        th,
        &p.title,
        true,
        vec![input, list, text(t("notes.songSearchHint")).font(theme::small()).color(th.muted)],
        vec![ui::button(th, "modal-cancel", t("common.cancel"), Kind::Normal, Size::Normal, true, modal::close)],
    )
}

pub fn tag_chip(th: &Theme, key: String, tag: &str, n: Option<usize>, active: bool) -> El {
    let mut c = row()
        .key(key)
        .gap(6.0)
        .px(10.0)
        .py(3.0)
        .radius(999.0)
        .items_center()
        .fill(if active { th.accent_soft } else { th.panel2 })
        .border(1.0, if active { th.accent } else { th.border })
        .hover_fill(th.hover)
        .cursor(Cursor::Pointer)
        .child(text(format!("#{tag}")).font(TextStyle::new(12.0, 500.0)).color(if active { th.accent } else { th.text }));
    if let Some(n) = n {
        c = c.child(text(n.to_string()).font(theme::small()).color(th.muted));
    }
    c
}
