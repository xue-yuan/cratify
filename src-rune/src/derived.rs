//! The folder report, the list of files the transcode check flagged and the duplicate count take
//! tens of milliseconds over the whole library, too long for a frame. They are worked out on a thread of their own, one
//! job at a time, from shared (Arc) copies of what they read; the views show the last result until
//! the new one arrives, and a job that finds its inputs changed again is followed by another.

use crate::app::{Msg, State};
use crate::model::Track;
use crate::model::analysis::find_duplicates;
use crate::model::quality::quality_score;
use crate::model::folder_report::{Report, build_report};
use crate::store::media::{SuspectFile, find_suspects, quality_with};
use std::hash::{Hash, Hasher};

pub fn stamp_of(v: &impl Hash) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

/// A job's results: each only when it was out of date, with the stamp it was worked out for.
pub struct Done {
    suspects: Option<(u64, Vec<SuspectFile>)>,
    report: Option<((u64, String), Report)>,
    /// Groups of duplicates not marked "not duplicates" (the sidebar's Clean up number).
    duplicates: Option<(u64, i64)>,
}

/// Starts a job when a result is out of date and none is running.
pub fn poll(s: &mut State) {
    if s.derived_busy {
        return;
    }
    let Some(st) = &mut s.store else { return };
    let suspects_stamp = st.suspects_stamp();
    let need_suspects = st.media.suspects.as_ref().map(|(k, _)| *k) != Some(suspects_stamp);
    // What the report reads: the plan's crates and songs, the rules, the files' formats and checks,
    // the kept / rejected marks, and the scan itself.
    let inputs = stamp_of(&(st.shape_version, st.rules_rev, st.media.audio_rev, st.media.spectrum_rev, st.media.genuine_rev, st.screen_rev));
    let report_stamp = st.folder_scan.as_ref().map(|scan| (inputs, scan.get("scannedAt").map(|v| v.to_string()).unwrap_or_default()));
    let need_report = report_stamp.is_some() && s.report.as_ref().map(|(k, _)| k) != report_stamp.as_ref();
    let dismissed = st.marks.dismissed_duplicates.clone();
    let duplicates_stamp = stamp_of(&(st.shape_version, st.media.audio_rev, st.media.spectrum_rev, st.media.genuine_rev, dismissed.iter().collect::<Vec<_>>()));
    let need_duplicates = s.duplicates.map(|(k, _)| k) != Some(duplicates_stamp);
    if !need_suspects && !need_report && !need_duplicates {
        return;
    }
    let rules = st.rules_arc();
    let (base, eff) = (st.base.clone(), st.eff.clone());
    let (audio, spectrum) = (st.media.audio_info.clone(), st.media.spectrum.clone());
    let genuine = st.marks.genuine.clone();
    let (reject, keep) = (st.screen.reject.clone(), st.screen.keep.clone());
    let scan = st.folder_scan.clone().filter(|_| need_report);
    let (tx, waker) = (s.tx.clone(), s.waker.clone());
    let job = move || {
        let suspects = need_suspects.then(|| (suspects_stamp, find_suspects(&base, &eff, &audio, &spectrum, &genuine)));
        let report = scan.zip(report_stamp).map(|(scan, k)| {
            let q = |p: &str, t: Option<&Track>| quality_with(&audio, &spectrum, &genuine, &eff, Some(p), t);
            (k, build_report(&scan, &base, &eff, &rules, &q, &reject, &keep))
        });
        let duplicates = need_duplicates.then(|| {
            let quality = |t: &Track| {
                let q = quality_with(&audio, &spectrum, &genuine, &eff, None, Some(t));
                q.known.then(|| quality_score(&q))
            };
            (duplicates_stamp, find_duplicates(&base, &eff, &quality).iter().filter(|g| !dismissed.contains(&g.key)).count() as i64)
        });
        let _ = tx.send(Msg::Derived(Box::new(Done { suspects, report, duplicates })));
        if let Some(w) = &waker {
            w();
        }
    };
    s.derived_busy = std::thread::Builder::new().name("derived".into()).spawn(job).is_ok();
}

pub fn on_done(s: &mut State, done: Box<Done>) {
    s.derived_busy = false;
    let Done { suspects, report, duplicates } = *done;
    if duplicates.is_some() {
        s.duplicates = duplicates;
    }
    if let (Some(x), Some(st)) = (suspects, &mut s.store) {
        st.media.suspects = Some(x);
    }
    if let Some(r) = report {
        s.report = Some(r);
    }
}
