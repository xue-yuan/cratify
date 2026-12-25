//! Audio quality labels from the real codec (read by afinfo on the server), not the file extension,
//! and transcode suspicion from the spectrum check (quality.js).

use super::Track;
use crate::i18n::{t, tr};
use serde_json::Value;

pub const LOW_MP3: f64 = 256.0;
pub const LOW_AAC: f64 = 192.0;
pub const LOW_RATE: f64 = 44_100.0;

/// "MP3 under 256 kbps, AAC under 192 kbps …" for explanations.
pub fn low_quality_text() -> String {
    crate::i18n::tr("audio.lowQualityRule", &[("mp3", &LOW_MP3), ("aac", &LOW_AAC)])
}
const NOMINAL: [f64; 9] = [64.0, 96.0, 112.0, 128.0, 160.0, 192.0, 224.0, 256.0, 320.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Suspect {
    pub cutoff: f64,
    pub source: f64,
    pub lossless: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Quality {
    pub label: String,
    pub codec: String,
    pub kbps: Option<f64>,
    pub lossless: bool,
    pub low: bool,
    pub unreadable: bool,
    pub known: bool,
    pub reasons: Vec<String>,
    pub detail: String,
    pub suspect: Option<Suspect>,
}

/// AAC 256 reads as ~262 kbps (container overhead): the nominal rate when it is close.
fn nominal_kbps(bps: f64) -> f64 {
    let k = bps / 1000.0;
    NOMINAL.iter().copied().find(|n| (k - n).abs() / n <= 0.04).unwrap_or(k.round())
}

fn ext_of(path: &str) -> String {
    path.rsplit('.').next().unwrap_or("").to_lowercase()
}

/// info: [codec, bitsPerSecond, sampleRate, bitDepth] from /api/audio-info. track: Serato's values
/// when the file could not be read.
pub fn describe_quality(info: Option<&[Value]>, path: &str, track: Option<&Track>) -> Quality {
    let Some(info) = info else {
        let fmt = track.map(|t| t.format.clone()).filter(|f| !f.is_empty()).unwrap_or_else(|| ext_of(path)).to_uppercase();
        let kbps = track.filter(|t| t.bit_rate > 0.0).map(|t| (t.bit_rate / 1000.0).round());
        let lossless = ["WAV", "AIF", "AIFF", "FLAC"].contains(&fmt.as_str());
        let label = if lossless || kbps.is_none() { fmt.clone() } else { format!("{fmt} {}", kbps.unwrap()) };
        return Quality { label, codec: fmt, kbps, lossless, known: false, detail: t("audio.formatFromSerato"), ..Quality::default() };
    };
    let codec = info.first().and_then(Value::as_str).unwrap_or("");
    let bps = info.get(1).and_then(Value::as_f64).unwrap_or(0.0);
    let rate = info.get(2).and_then(Value::as_f64).unwrap_or(0.0);
    let depth = info.get(3).and_then(Value::as_f64).unwrap_or(0.0);
    if codec.is_empty() {
        return Quality { label: t("audio.unreadable"), unreadable: true, known: true, detail: t("audio.unreadableHint"), ..Quality::default() };
    }
    let lossless = matches!(codec, "lpcm" | "alac" | "flac");
    let ext = ext_of(path);
    let name = match codec {
        "lpcm" => if ext.starts_with("aif") { "AIFF".to_string() } else { "WAV".to_string() },
        "aac" => "AAC".into(),
        "aach" | "aacp" => "HE-AAC".into(),
        "mp3" => "MP3".into(),
        "alac" => "ALAC".into(),
        "flac" => "FLAC".into(),
        other => other.to_uppercase(),
    };
    let kbps = (bps > 0.0).then(|| nominal_kbps(bps));
    let mut reasons = Vec::new();
    if !lossless && let Some(k) = kbps {
        if codec == "mp3" && k < LOW_MP3 {
            reasons.push(tr("audio.mp3BelowMin", &[("kbps", &k), ("min", &LOW_MP3)]));
        }
        if codec.starts_with("aac") && k < LOW_AAC {
            reasons.push(tr("audio.aacBelowMin", &[("kbps", &k), ("min", &LOW_AAC)]));
        }
    }
    if rate > 0.0 && rate < LOW_RATE {
        reasons.push(tr("audio.sampleRateKhz", &[("khz", &(rate / 1000.0))]));
    }
    let mut parts = vec![if lossless {
        format!("{}{}", tr("audio.lossless", &[("name", &name)]), if depth > 0.0 { format!(" {depth}-bit") } else { String::new() })
    } else {
        format!("{name}{}", if bps > 0.0 { format!(" {}", tr("audio.actualKbps", &[("kbps", &(bps / 1000.0).round())])) } else { String::new() })
    }];
    if rate > 0.0 {
        parts.push(format!("{} kHz", rate / 1000.0));
    }
    if ext == "m4a" && codec == "alac" {
        parts.push(t("audio.m4aAlac"));
    }
    if ext == "m4a" && codec.starts_with("aac") {
        parts.push(t("audio.m4aAac"));
    }
    let detail = parts.join(" · ");
    let label = if lossless {
        if depth > 0.0 && depth != 16.0 { format!("{name} {depth}-bit") } else { name.clone() }
    } else {
        match kbps {
            Some(k) => format!("{name} {k}"),
            None => name.clone(),
        }
    };
    let low = !reasons.is_empty();
    let detail = if low { format!("{}\n{detail}", tr("common.lowQualityReasons", &[("reasons", &reasons.join(&t("sep.comma")))])) } else { detail };
    Quality { label, codec: name, kbps, lossless, low, unreadable: false, known: true, reasons, detail, suspect: None }
}

/// Comparable score for picking which copy of a duplicate to keep (higher is better).
pub fn quality_score(q: &Quality) -> f64 {
    if q.unreadable {
        return -1.0;
    }
    if let Some(s) = &q.suspect {
        return s.source; // a transcode is only as good as its source
    }
    if q.lossless {
        return 2000.0;
    }
    match q.kbps {
        None => 0.0,
        Some(k) if q.codec.contains("AAC") => k * 1.25,
        Some(k) => k,
    }
}

/// The bit rate whose encoder usually cuts the sound at this frequency.
pub fn source_kbps(khz: f64) -> f64 {
    if khz < 17.3 {
        128.0
    } else if khz < 18.0 {
        160.0
    } else if khz <= 19.0 {
        192.0
    } else if khz < 19.6 {
        256.0
    } else {
        320.0
    }
}

/// When the sound stops well below what the format can hold (an encoder's wall): a transcode.
pub fn suspicion_of(q: &Quality, cutoff: Option<f64>, kind: Option<&str>) -> Option<Suspect> {
    if !q.known || q.unreadable || kind != Some("wall") {
        return None;
    }
    let cutoff = cutoff?;
    let source = source_kbps(cutoff);
    if q.lossless {
        return (cutoff <= 20.6).then_some(Suspect { cutoff, source, lossless: true });
    }
    let k = q.kbps.unwrap_or(0.0);
    ((k >= 250.0 && cutoff <= 19.0) || (k >= 180.0 && k < 250.0 && cutoff < 17.3)).then_some(Suspect { cutoff, source, lossless: false })
}

pub fn suspect_text(q: &Quality) -> String {
    let Some(s) = &q.suspect else { return String::new() };
    let khz = format!("{:.1}", s.cutoff);
    let main = if s.lossless {
        tr("audio.suspectLossless", &[("khz", &khz), ("label", &q.label)])
    } else {
        tr("audio.suspectBitrate", &[("khz", &khz), ("source", &s.source), ("label", &q.label)])
    };
    format!("{main} {}", t("audio.suspectAdvice"))
}
