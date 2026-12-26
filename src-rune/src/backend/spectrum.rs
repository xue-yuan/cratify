//! Spot transcodes ("fake 320k", "fake lossless") from where a file's high frequencies stop
//! (read-only).
//!
//! An encoder low-passes what it cannot afford: about 16.5 kHz at 128k up to 20 kHz at 320k, while
//! lossless audio keeps going to 22 kHz. ffmpeg decodes 3 × 10 s (at 30, 50 and 70 % of the song),
//! splits the sound into 250 Hz bands from 14 to 22 kHz and measures each band against an 8–12 kHz
//! reference. A "wall" (a drop of tens of dB within a few hundred Hz) is an encoder's low-pass; a
//! gentle slope is just how the song sounds. Levels are measured in floating point (astats); cache
//! version 1 used 16-bit volumedetect, which never reads below about −90 dB.
//!
//! Each result also keeps an audio fingerprint (MD5 of the compressed audio packets of 0–10 s and
//! 60–70 s, read without decoding), so a file whose tags changed (Serato writes cue points into it)
//! keeps its result. ffmpeg runs at background priority.

use super::proc;
use serde_json::{Value, json};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

const TASKPOLICY: &str = "/usr/sbin/taskpolicy";
const REF_BAND: (u32, u32) = (8000, 12000);
/// Verdict thresholds (calibrated on the whole library against an FFT analysis, 2026-11-27).
const CONTENT_DB: f64 = -48.0; // a band "has content" at most this far below the reference
const WALL_DB: f64 = 18.0; // level difference across the cut-off that makes it a wall, not a slope
const S16_FLOOR_DB: f64 = -89.0; // cache version 1 never read below about -90.5 dB

/// The reference band, then 32 bands of 250 Hz from 14.00 to 21.75 kHz.
fn bands() -> Vec<(u32, u32)> {
    std::iter::once(REF_BAND).chain((14000..22000).step_by(250).map(|f| (f, f + 250))).collect()
}

/// Python's round(x, n): correctly rounded, ties to even (Rust's formatting rounds the same way).
pub fn py_round(x: f64, n: usize) -> f64 {
    format!("{x:.n$}").parse().unwrap_or(x)
}

/// macOS: efficiency cores and throttled disk access, so Serato never waits for us.
fn background(cmd: &[String]) -> Command {
    let (program, args): (&str, Vec<String>) = if Path::new(TASKPOLICY).exists() {
        (TASKPOLICY, ["-c", "background"].iter().map(|s| s.to_string()).chain(cmd.iter().cloned()).collect())
    } else {
        ("nice", ["-n", "19"].iter().map(|s| s.to_string()).chain(cmd.iter().cloned()).collect())
    };
    let mut c = Command::new(program);
    c.args(args);
    c
}

fn command(cmd: &[String], in_background: bool) -> Command {
    if in_background {
        background(cmd)
    } else {
        let mut c = Command::new(&cmd[0]);
        c.args(&cmd[1..]);
        c
    }
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

/// MD5 of the audio packets of 0–10 s and 60–70 s, copied without decoding (tags are not part of
/// it). None if ffmpeg failed.
pub fn fingerprint(ffmpeg: &str, path: &str, in_background: bool) -> Option<String> {
    let cmd = s(&[ffmpeg, "-nostdin", "-v", "error", "-t", "10", "-i", path, "-ss", "60", "-t", "10", "-i", path, "-map", "0:a:0", "-map", "1:a:0?", "-c", "copy", "-f", "md5", "-"]);
    let out = proc::run(&mut command(&cmd, in_background), Duration::from_secs(30)).ok()?;
    let text = out.stdout_text();
    text.trim().strip_prefix("MD5=").map(str::to_string)
}

/// The song's length in seconds from ffmpeg's "Duration: HH:MM:SS.ss" (0 when it is not given).
pub fn duration(ffmpeg: &str, path: &str) -> Result<f64, proc::RunError> {
    let out = proc::run_args(ffmpeg, &["-nostdin", "-hide_banner", "-i", path], Duration::from_secs(30))?;
    let err = out.stderr_text();
    Ok(parse_duration(&err).unwrap_or(0.0))
}

fn parse_duration(text: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(i) = text[from..].find("Duration: ") {
        let rest = &text[from + i + "Duration: ".len()..];
        let got = (|| {
            let (h, rest) = rest.split_once(':')?;
            let (m, rest) = rest.split_once(':')?;
            let n = rest.len() - rest.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').len();
            let sec = &rest[..n];
            let ok = |x: &str| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit());
            if !ok(h) || !ok(m) || sec.is_empty() {
                return None;
            }
            Some(h.parse::<f64>().ok()? * 3600.0 + m.parse::<f64>().ok()? * 60.0 + sec.parse::<f64>().ok()?)
        })();
        if got.is_some() {
            return got;
        }
        from += i + 1;
    }
    None
}

/// [reference level, then 32 band levels] in dB, [] when the file cannot be decoded, None when
/// ffmpeg did not run (retried next time).
pub fn band_levels(ffmpeg: &str, path: &str) -> Option<Vec<f64>> {
    let length = duration(ffmpeg, path).ok()?;
    let starts: Vec<f64> = if length > 40.0 { [0.3, 0.5, 0.7].iter().map(|f| length * f).collect() } else { vec![0.0] };
    let bands = bands();
    let n = bands.len();
    let mut cmd = s(&[ffmpeg, "-nostdin", "-hide_banner", "-loglevel", "info"]);
    for st in &starts {
        cmd.extend(s(&["-ss", &format!("{st:.2}"), "-t", "10", "-i", path]));
    }
    let mut graph: String = (0..starts.len()).map(|i| format!("[{i}:a:0]")).collect();
    graph += &format!("concat=n={}:v=0:a=1,aformat=sample_rates=44100:channel_layouts=mono,asplit={n}", starts.len());
    graph += &(0..n).map(|i| format!("[b{i}]")).collect::<String>();
    graph += ";";
    graph += &bands
        .iter()
        .enumerate()
        .map(|(i, (lo, hi))| format!("[b{i}]firequalizer=gain='if(between(f,{lo},{hi}),0,-150)':delay=0.02,astats=measure_perchannel=none:measure_overall=RMS_level[o{i}]"))
        .collect::<Vec<_>>()
        .join(";");
    graph += ";";
    graph += &(0..n).map(|i| format!("[o{i}]")).collect::<String>();
    graph += &format!("amix=inputs={n}");
    cmd.extend(s(&["-filter_complex", &graph, "-f", "null", "-"]));
    let out = proc::run(&mut background(&cmd), Duration::from_secs(180)).ok()?;
    let mut found = parse_levels(&out.stderr_text());
    found.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
    Some(if found.len() == n { found.into_iter().map(|(_, v)| py_round(v, 1)).collect() } else { Vec::new() })
}

/// Every `Parsed_astats_(\d+) .*RMS level dB: (-?[\d.]+|-inf)` (one per line): (band, level).
fn parse_levels(text: &str) -> Vec<(u32, f64)> {
    let mut out = Vec::new();
    for line in text.split('\n') {
        let mut from = 0;
        while let Some(i) = line[from..].find("Parsed_astats_") {
            let at = from + i + "Parsed_astats_".len();
            let digits = line[at..].len() - line[at..].trim_start_matches(|c: char| c.is_ascii_digit()).len();
            let rest = &line[at + digits..];
            if digits > 0
                && rest.starts_with(' ')
                && let Some(j) = rest.rfind("RMS level dB: ")
            {
                let v = &rest[j + "RMS level dB: ".len()..];
                let value = if v.starts_with("-inf") {
                    Some(-150.0)
                } else {
                    let neg = v.starts_with('-');
                    let body = if neg { &v[1..] } else { v };
                    let n = body.len() - body.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').len();
                    body[..n].parse::<f64>().ok().map(|x| if neg { -x } else { x })
                };
                if let (Some(value), Ok(band)) = (value, line[at..at + digits].parse()) {
                    out.push((band, value));
                }
                break;
            }
            from = at;
        }
    }
    out
}

/// [cutoff kHz or None, kind] with kind full | wall | slope | quiet; None without data.
pub fn verdict(levels: &[f64]) -> Option<Value> {
    let bands = bands();
    if levels.is_empty() || levels.len() != bands.len() {
        return None;
    }
    let reference = levels[0];
    let rel: Vec<f64> = levels[1..].iter().map(|v| v - reference).collect();
    if reference < -70.0 {
        return Some(json!([null, "quiet"]));
    }
    let has: Vec<usize> = rel.iter().enumerate().filter(|(_, v)| **v >= CONTENT_DB).map(|(i, _)| i).collect();
    let Some(&c) = has.iter().max() else {
        return Some(json!([14.0, "wall"])); // nothing at all above 14 kHz
    };
    if c >= rel.len() - 2 {
        return Some(json!([null, "full"])); // content up to ~21.5 kHz
    }
    let median = |slice: &[f64]| {
        let mut v = slice.to_vec();
        v.sort_by(f64::total_cmp);
        v[v.len() / 2]
    };
    let below = median(&rel[c.saturating_sub(2)..c + 1]);
    let above = median(&rel[c + 1..(c + 4).min(rel.len())]);
    let cutoff = f64::from(bands[c + 1].1) / 1000.0; // top of the last band with content
    Some(json!([py_round(cutoff, 2), if below - above >= WALL_DB { "wall" } else { "slope" }]))
}

/// Whether a version-1 verdict could change with a meter that reads below the 16-bit floor.
pub fn floor_matters(levels: &[f64]) -> bool {
    if levels.is_empty() {
        return false; // could not be decoded either way
    }
    let deeper: Vec<f64> = levels.iter().map(|&v| if v <= S16_FLOOR_DB { -150.0 } else { v }).collect();
    verdict(&deeper) != verdict(levels)
}

/// A PNG picture of a minute of the song (from 30 %), for checking by eye.
pub fn spectrogram(ffmpeg: &str, path: &str) -> Result<Vec<u8>, String> {
    let start = duration(ffmpeg, path).map_err(|e| e.to_string())? * 0.3;
    let args = s(&[
        "-nostdin", "-v", "error", "-ss", &format!("{start:.2}"), "-t", "60", "-i", path, "-lavfi",
        "showspectrumpic=s=1000x420:legend=1:color=intensity:scale=log:fscale=lin:stop=22050", "-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-",
    ]);
    let out = proc::run_args(ffmpeg, &args, Duration::from_secs(60)).map_err(|e| e.to_string())?;
    if out.stdout.is_empty() {
        return Err("could not draw the spectrum".into());
    }
    Ok(out.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdicts_match_python() {
        let mk = |reference: f64, rel: &[f64]| -> Vec<f64> { std::iter::once(reference).chain(rel.iter().map(|r| reference + r)).collect() };
        let full: Vec<f64> = vec![-20.0; 32];
        assert_eq!(verdict(&mk(-30.0, &full)), Some(json!([null, "full"])));
        assert_eq!(verdict(&mk(-80.0, &full)), Some(json!([null, "quiet"])));
        assert_eq!(verdict(&mk(-30.0, &[-90.0; 32])), Some(json!([14.0, "wall"])));
        // content to band 9 (16.25–16.5 kHz), then a cliff: a 128k encoder's wall at 16.5 kHz
        let mut wall = vec![-20.0; 10];
        wall.extend(vec![-100.0; 22]);
        assert_eq!(verdict(&mk(-30.0, &wall)), Some(json!([16.5, "wall"])));
        let slope: Vec<f64> = (0..32).map(|i| -20.0 - 3.0 * i as f64).collect();
        assert_eq!(verdict(&mk(-30.0, &slope)), Some(json!([16.5, "slope"])));
        assert!(verdict(&[1.0, 2.0]).is_none());
        assert_eq!(parse_duration("  Duration: 00:05:24.11, start: 0.025057, bitrate: 320 kb/s"), Some(324.11));
        let err = "[Parsed_astats_3 @ 0x1] Overall\n[Parsed_astats_3 @ 0x1] RMS level dB: -23.456\n[Parsed_astats_12 @ 0x2] RMS level dB: -inf\n";
        assert_eq!(parse_levels(err), vec![(3, -23.456), (12, -150.0)]);
    }
}
