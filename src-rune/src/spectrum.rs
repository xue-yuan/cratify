//! The spectrum picture of one file (spectrogram.js), drawn by ffmpeg on the server, with how to
//! read it: to check a "suspect" mark by eye before deleting or replacing a file.

use crate::app::{Msg, State};
use crate::i18n::{t, tr};
use crate::modal::{self, Modal};
use crate::model::quality::{Quality, suspect_text};
use crate::theme::{self, Theme};
use crate::ui::{self, Kind, Size};
use rune::{El, Pixels, col, el, text};

pub struct SpectrumDialog {
    pub path: String,
    pub title: String,
    pub quality: Quality,
    /// None while drawing; Some(Err) when it could not be drawn.
    pub image: Option<Result<Pixels, ()>>,
}

/// Whether the server found ffmpeg (until it says so, and without it, the feature is hidden).
pub fn available(s: &State) -> bool {
    s.store.as_ref().and_then(|st| st.media.spectrum_progress.as_ref()).and_then(|p| p.available) == Some(true)
}

/// Opens the spectrum of a library song.
pub fn open_track(s: &mut State, id: i64) {
    let Some(st) = &s.store else { return };
    let Some(t) = st.base.tracks.get(&id) else { return };
    let (path, title, q) = (crate::model::analysis::effective_path(&st.eff, t).to_string(), t.name().to_string(), st.track_quality(t));
    open(s, path, title, q);
}

/// The small "Spectrum" button beside a song (the Inbox details, duplicates); None when ffmpeg is
/// missing or the file is.
pub fn track_button(s: &State, th: &Theme, key: String, id: i64, exists: bool) -> Option<El> {
    (exists && available(s)).then(|| crate::ui::button(th, key, t("common.spectrum"), crate::ui::Kind::Ghost, crate::ui::Size::Tiny, true, move |s| open_track(s, id)).help(t("common.spectrumHint")))
}

pub fn open(s: &mut State, path: String, title: String, quality: Quality) {
    s.modal = Some(Modal::Spectrum(SpectrumDialog { path: path.clone(), title, quality, image: None }));
    let (tx, w) = (s.tx.clone(), s.waker.clone());
    std::thread::spawn(move || {
        let r = crate::http::get_bytes(&format!("/api/spectrogram?path={}", crate::http::query_escape(&path))).ok().and_then(|b| rune::image::png_rgba_bytes(&b));
        let _ = tx.send(Msg::Spectrum(path, r));
        if let Some(w) = w {
            w();
        }
    });
}

pub fn on_image(s: &mut State, path: String, r: Option<(u32, u32, Vec<u8>)>) {
    if let Some(Modal::Spectrum(d)) = &mut s.modal
        && d.path == path
    {
        d.image = Some(r.map(|(w, h, rgba)| Pixels::from_rgba(w, h, rgba)).ok_or(()));
    }
}

pub fn view(th: &Theme, d: &SpectrumDialog) -> El {
    let q = &d.quality;
    let verdict = rune::row()
        .gap(8.0)
        .items_center()
        .child(crate::ui::quality_badge(th, q, false, theme::strong()))
        .child(text(if q.suspect.is_some() { suspect_text(q) } else { t("spectrum.noCutOff") }).font(theme::small()).color(if q.suspect.is_some() { th.text } else { th.muted }).wrap().shrink());
    let picture = match &d.image {
        None => text(t("spectrum.drawing")).font(theme::small()).color(th.muted),
        Some(Err(())) => text(t("spectrum.failed")).font(theme::small()).color(th.danger),
        Some(Ok(px)) => {
            let (w, h) = px.size();
            let width = 600.0_f32;
            el().w(width).h(width * h as f32 / w.max(1) as f32).radius(6.0).clip_rounded(6.0).pixels(px)
        }
    };
    let tips = col()
        .gap(4.0)
        .child(text(format!("• {}", t("spectrum.tipEdge"))).font(theme::small()).color(th.muted).wrap())
        .child(text(format!("• {}", t("spectrum.tipGenuine"))).font(theme::small()).color(th.muted).wrap())
        .child(text(format!("• {}", t("spectrum.tipCeiling"))).font(theme::small()).color(th.muted).wrap())
        .child(text(format!("• {}", t("spectrum.tipMastering"))).font(theme::small()).color(th.muted).wrap());
    modal::frame(th, &tr("spectrum.title", &[("title", &d.title)]), true, vec![verdict, picture, tips, ui::view_link(th, "spec-guide", t("spectrum.guideLink"), crate::app::ViewId::Guide)], vec![ui::button(th, "spec-close", t("spectrum.close"), Kind::Primary, Size::Normal, true, modal::close)])
}
