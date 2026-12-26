//! What macOS `afinfo` says about an audio file (read-only): its real codec and bit rate for the
//! Quality view, and what Serato's own import stores (bit rate, sample rate, length).
//!
//! afinfo gives the same bit rate and length Serato stores (checked against songs Serato imported:
//! bit rate 267328 = 267328, 284.105986 s -> length_ms 284105, truncated).

use super::ffmpeg::Ffmpeg;
use super::proc;
use crate::i18n::tr;
use serde_json::{Value, json};
use std::time::Duration;

fn afinfo(path: &str) -> Option<String> {
    proc::run_args("afinfo", &[path], Duration::from_secs(15)).ok().map(|o| o.stdout_text())
}

fn is_ws(c: char) -> bool {
    c.is_whitespace()
}

/// After `s`, skip `\s+` (at least one); None when there is none.
fn ws1(s: &str) -> Option<&str> {
    let t = s.trim_start_matches(is_ws);
    (t.len() < s.len()).then_some(t)
}

/// `[\d.]+` at the start of `s`: (the number text, the rest).
fn num(s: &str) -> Option<(&str, &str)> {
    let n = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.').len();
    (n > 0).then(|| (&s[..n], &s[n..]))
}

/// `\d+` at the start of `s`.
fn digits(s: &str) -> Option<(&str, &str)> {
    let n = s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    (n > 0).then(|| (&s[..n], &s[n..]))
}

/// The first match of `Data format:\s+(\d+) ch,\s+([\d.]+) Hz, '?([^\s(']+)`: (where it starts,
/// sample rate text, codec text).
fn data_format(out: &str) -> Option<(usize, &str, &str)> {
    let mut from = 0;
    while let Some(i) = out[from..].find("Data format:") {
        let start = from + i;
        let parsed = (|| {
            let s = ws1(&out[start + "Data format:".len()..])?;
            let (_, s) = digits(s)?;
            let s = s.strip_prefix(" ch,")?;
            let s = ws1(s)?;
            let (rate, s) = num(s)?;
            let s = s.strip_prefix(" Hz, ")?;
            let s = s.strip_prefix('\'').unwrap_or(s);
            let n = s.len() - s.trim_start_matches(|c: char| !(c.is_whitespace() || c == '(' || c == '\'')).len();
            (n > 0).then(|| (rate, &s[..n]))
        })();
        if let Some((rate, codec)) = parsed {
            return Some((start, rate, codec));
        }
        from = start + 1;
    }
    None
}

/// `bit rate: (\d+) bits per second`
fn bit_rate(out: &str) -> Option<i64> {
    let mut from = 0;
    while let Some(i) = out[from..].find("bit rate: ") {
        let s = &out[from + i + "bit rate: ".len()..];
        if let Some((d, rest)) = digits(s)
            && rest.starts_with(" bits per second")
        {
            return d.parse().ok();
        }
        from += i + 1;
    }
    None
}

/// `estimated duration: ([\d.]+) sec`
fn duration_secs(out: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(i) = out[from..].find("estimated duration: ") {
        let s = &out[from + i + "estimated duration: ".len()..];
        if let Some((n, rest)) = num(s)
            && rest.starts_with(" sec")
        {
            return n.parse().ok();
        }
        from += i + 1;
    }
    None
}

/// The first `(\d+)-bit` in `line`.
fn bits(line: &str) -> Option<i64> {
    let mut from = 0;
    while let Some(i) = line[from..].find("-bit") {
        let end = from + i;
        let start = line[..end].trim_end_matches(|c: char| c.is_ascii_digit()).len();
        if start < end {
            return line[start..end].parse().ok();
        }
        from = end + 1;
    }
    None
}

/// [codec, bitsPerSecond, sampleRate, bitDepth] from the file header. codec is "" when macOS cannot
/// open the file at all; None only when afinfo itself could not run.
pub fn probe(path: &str) -> Option<Value> {
    let out = afinfo(path)?;
    Some(parse_probe(&out))
}

fn parse_probe(out: &str) -> Value {
    let Some((start, rate, codec)) = data_format(out) else {
        return json!(["", null, null, null]);
    };
    let mut codec = codec.trim_matches(|c| c == '.' || c == ',').to_string();
    let line = out[start..].split('\n').next().unwrap_or("");
    // Some WAVs print "Int16, interleaved" instead of "lpcm".
    let pcm = ["Int", "Float"].iter().find_map(|p| codec.strip_prefix(p)).filter(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit())).and_then(|d| d.parse::<i64>().ok());
    let bit_depth = match pcm {
        Some(b) => {
            codec = "lpcm".into();
            Some(b)
        }
        None => bits(line),
    };
    let sample_rate = rate.parse::<f64>().ok().map(|r| r as i64);
    json!([codec, bit_rate(out), sample_rate, bit_depth])
}

/// {fileSize, mtime, bitRate, sampleRate, lengthMs, name} for importTrack, or why macOS cannot read it.
pub fn file_details(path: &str, ffmpeg: &Ffmpeg) -> Result<Value, String> {
    let out = afinfo(path).unwrap_or_default();
    let rate = bit_rate(&out);
    let sample = sample_rate_only(&out);
    let length = duration_secs(&out);
    let (Some(sample), Some(length)) = (sample, length) else {
        return Err(tr("file.notAudio", &[("path", &path)]));
    };
    let meta = std::fs::metadata(path).map_err(|e| e.to_string())?;
    let stem = {
        let base = super::library::basename(path);
        match super::library::ext_lower(base) {
            Some(e) => base[..base.len() - e.len() - 1].to_string(),
            None => base.to_string(),
        }
    };
    let title = title_tag(path, ffmpeg);
    Ok(json!({
        "fileSize": meta.len(),
        "mtime": super::snapshot::mtime_ns(&meta).div_euclid(1_000_000_000) as i64,
        "bitRate": rate,
        "sampleRate": sample,
        "lengthMs": (length * 1000.0) as i64,
        "name": if title.is_empty() { stem } else { title },
    }))
}

/// `Data format:\s+\d+ ch,\s+([\d.]+) Hz`
fn sample_rate_only(out: &str) -> Option<f64> {
    let mut from = 0;
    while let Some(i) = out[from..].find("Data format:") {
        let start = from + i;
        let got = (|| {
            let s = ws1(&out[start + "Data format:".len()..])?;
            let (_, s) = digits(s)?;
            let s = ws1(s.strip_prefix(" ch,")?)?;
            let (rate, s) = num(s)?;
            s.starts_with(" Hz").then_some(rate)
        })();
        if let Some(r) = got {
            return r.parse().ok();
        }
        from = start + 1;
    }
    None
}

/// The title tag, read with ffprobe (next to the ffmpeg in use); "" without one.
pub fn title_tag(path: &str, ffmpeg: &Ffmpeg) -> String {
    let Some(ff) = ffmpeg.current() else { return String::new() };
    let probe = std::path::Path::new(&ff).with_file_name("ffprobe");
    if !probe.exists() {
        return String::new();
    }
    let args = ["-v", "error", "-show_entries", "format_tags=title", "-of", "default=nw=1:nk=1", path];
    let Ok(out) = proc::run(std::process::Command::new(&probe).args(args), Duration::from_secs(15)) else { return String::new() };
    let text = out.stdout_text();
    let text = text.trim();
    if text.is_empty() { String::new() } else { text.lines().next().unwrap_or("").trim().to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn afinfo_output() {
        let mp3 = "File:           a.mp3\nFile type ID:   MPG3\nNum Tracks:     1\n----\nData format:     2 ch,  44100 Hz, '.mp3' (0x00000000) 0 bits/channel, 0 bytes/packet, 1152 frames/packet, 0 bytes/frame\nestimated duration: 284.105986 sec\naudio bytes: 9506034\naudio packets: 10876\nbit rate: 267328 bits per second\n";
        assert_eq!(parse_probe(mp3), json!(["mp3", 267328, 44100, null]));
        assert_eq!(duration_secs(mp3), Some(284.105986));
        let wav = "Data format:     2 ch,  48000 Hz, Int24, interleaved\nbit rate: 2304000 bits per second\n";
        assert_eq!(parse_probe(wav), json!(["lpcm", 2304000, 48000, 24]));
        let lpcm = "Data format:     2 ch,  44100 Hz, 'lpcm' (0x0000000C) 16-bit little-endian signed integer\n";
        assert_eq!(parse_probe(lpcm), json!(["lpcm", null, 44100, 16]));
        let alac = "Data format:     2 ch,  44100 Hz, 'alac' (0x00000001) from 16-bit source, 4096 frames/packet\n";
        assert_eq!(parse_probe(alac), json!(["alac", null, 44100, 16]));
        assert_eq!(parse_probe("AudioFileOpen failed ('typ?')\n"), json!(["", null, null, null]));
    }
}
