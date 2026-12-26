//! Values as Apply writes them, and the functions Serato's triggers call that only exist inside
//! Serato DJ (we register equivalents by the same name).

use super::super::filetags::py_strip;
use super::super::filetags::serato::{CUE_MS_MAX, CUE_NAME_MAX, Cue, GRID_MARKERS_MAX, Marker};
use serde_json::Value;
use unicode_general_category::{GeneralCategory, get_general_category};
use unicode_normalization::UnicodeNormalization;

/// Serato's track color picker, in its order: the value stored for each color, whose place is its
/// sort key in color-sorted lists (0xFF99FF = 0 … 0xFFFFFF = 20).
pub const PALETTE: [i64; 21] = [
    0xFF99FF, 0xFF99DD, 0xFF99BB, 0xFF9999, 0xFFBB99, 0xFFDD99, 0xFFFF99, 0xDDFF99, 0xBBFF99, 0x99FF99, 0x99FFBB, 0x99FFDD, 0x99FFFF, 0x99DDFF, 0x99BBFF, 0x9999FF, 0xBB99FF, 0xDD99FF, 0xBBBBBB, 0x999999, 0xFFFFFF,
];
/// No color, or one the picker does not have.
pub const NO_COLOR_SORT: i64 = 2_147_483_647;

pub fn color_sort(value: Option<i64>) -> i64 {
    value.and_then(|v| PALETTE.iter().position(|&c| c == v)).map_or(NO_COLOR_SORT, |i| i as i64)
}

/// Colors a song can be given (Serato's library column cannot show 0x999999).
pub fn settable_color(v: i64) -> bool {
    PALETTE.contains(&v) && v != 0x999999
}

/// Serato's search text: decomposed, accents and modifier marks dropped, lower case.
pub fn serato_str_norm(value: &str) -> String {
    value.nfd().filter(|&c| !matches!(get_general_category(c), GeneralCategory::NonspacingMark | GeneralCategory::ModifierSymbol | GeneralCategory::ModifierLetter)).collect::<String>().to_lowercase()
}

const CAMELOT_MINOR: [&str; 12] = ["G#", "D#", "A#", "F", "C", "G", "D", "A", "E", "B", "F#", "C#"]; // 1A..12A
const CAMELOT_MAJOR: [&str; 12] = ["B", "F#", "C#", "G#", "D#", "A#", "F", "C", "G", "D", "A", "E"]; // 1B..12B

/// Serato's key number: Camelot 1A–12A → 0–11, 1B–12B → 12–23 ("Em" = 9A = 8); -1 if unknown.
pub fn serato_key_type(value: &str) -> i64 {
    let s = py_strip(value);
    // (1[0-2]|[1-9])([ABab])
    if let Some(letter) = s.chars().last().filter(|c| "ABab".contains(*c)) {
        let num = &s[..s.len() - 1];
        let ok = matches!(num.len(), 1 | 2) && num.bytes().all(|b| b.is_ascii_digit()) && !num.starts_with('0');
        if let (true, Ok(n)) = (ok, num.parse::<i64>())
            && (1..=12).contains(&n)
            && (num.len() == 1 || n >= 10)
        {
            return n - 1 + if "Bb".contains(letter) { 12 } else { 0 };
        }
    }
    // ([A-Ga-g])([#b]?)(m|min|minor)?
    let mut chars = s.chars();
    let Some(first) = chars.next().filter(|c| "ABCDEFGabcdefg".contains(*c)) else { return -1 };
    let rest = chars.as_str();
    let (accidental, mode) = match rest.chars().next() {
        Some(c @ ('#' | 'b')) => (Some(c), &rest[1..]),
        _ => (None, rest),
    };
    let minor = match mode {
        "" => false,
        "m" | "min" | "minor" => true,
        _ => {
            // "b" may have been the flat sign or the start of nothing else: try it as part of the mode.
            return -1;
        }
    };
    let mut note = first.to_ascii_uppercase().to_string();
    if let Some(a) = accidental {
        note.push(a);
    }
    let note = match note.as_str() {
        "Ab" => "G#",
        "Eb" => "D#",
        "Bb" => "A#",
        "Gb" => "F#",
        "Db" => "C#",
        n => n,
    }
    .to_string();
    let table = if minor { CAMELOT_MINOR } else { CAMELOT_MAJOR };
    table.iter().position(|n| *n == note).map_or(-1, |i| i as i64 + if minor { 0 } else { 12 })
}

/// The same crate name as the app compares them: NFKC, lower case.
pub fn name_key(name: &str) -> String {
    name.nfkc().collect::<String>().to_lowercase()
}

/// Python's str(value) for what a plan op carries (strings as they are, None as "None").
pub fn py_str(v: Option<&Value>) -> String {
    match v {
        None | Some(Value::Null) => "None".into(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(b)) => if *b { "True".into() } else { "False".into() },
        Some(other) => other.to_string(),
    }
}

/// Python's truthiness of a JSON value.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python's int(value) for a plan op's number (an int, a float truncated, or a numeric string).
pub fn py_int(v: Option<&Value>) -> Option<i64> {
    match v? {
        Value::Number(n) => n.as_i64().or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f.trunc() as i64)),
        Value::Bool(b) => Some(i64::from(*b)),
        Value::String(s) => py_strip(s).parse().ok(),
        _ => None,
    }
}

/// A genre or comment as it is written: one line, without spaces around it.
pub fn clean_tag(value: Option<&Value>) -> String {
    let s = if truthy(value) { py_str(value) } else { String::new() };
    let mut out = String::with_capacity(s.len());
    let mut in_run = false;
    for c in s.chars() {
        if matches!(c, '\r' | '\n' | '\t' | '\x0b' | '\x0c') {
            if !in_run {
                out.push(' ');
            }
            in_run = true;
        } else {
            out.push(c);
            in_run = false;
        }
    }
    py_strip(&out).to_string()
}

fn int_not_bool(v: Option<&Value>) -> Option<i64> {
    v.filter(|x| x.is_i64() || x.is_u64()).and_then(Value::as_i64)
}

/// A hot cue as the app read it from the file (a setCue's "was"), kept exactly as it is; None when
/// it is not a cue (the slot was empty).
pub fn file_cue(value: Option<&Value>) -> Option<Cue> {
    let o = value?.as_object()?;
    let (ms, color) = (int_not_bool(o.get("ms"))?, int_not_bool(o.get("color"))?);
    let name = match o.get("name") {
        v if !truthy(v) => String::new(),
        Some(Value::String(s)) => s.clone(),
        _ => return None,
    };
    Some(Cue { ms, color, name })
}

/// A hot cue as written ({ms, color, name}), or None when it is not one Apply writes.
pub fn clean_cue(value: Option<&Value>) -> Option<Cue> {
    let cue = file_cue(value)?;
    let mut name = String::with_capacity(cue.name.len());
    let mut in_run = false;
    for c in cue.name.chars() {
        if (c as u32) < 0x20 || c == '\x7f' {
            if !in_run {
                name.push(' ');
            }
            in_run = true;
        } else {
            name.push(c);
            in_run = false;
        }
    }
    let name = py_strip(&name).to_string();
    if !(0..=CUE_MS_MAX).contains(&cue.ms) || !(0..=0xFF_FFFF).contains(&cue.color) || name.chars().count() > CUE_NAME_MAX {
        return None;
    }
    Some(Cue { name, ..cue })
}

fn number_not_bool(v: Option<&Value>) -> Option<f64> {
    v.filter(|x| x.is_number()).and_then(Value::as_f64)
}

/// A beatgrid as written: markers {pos, beats} and a last one {pos, bpm}, positions in seconds and
/// rising; None when it is not one Serato can use.
pub fn clean_grid(value: Option<&Value>) -> Option<Vec<Marker>> {
    let list = value?.as_array()?;
    if list.is_empty() || list.len() > GRID_MARKERS_MAX {
        return None;
    }
    let mut out: Vec<Marker> = Vec::new();
    for (i, m) in list.iter().enumerate() {
        let o = m.as_object()?;
        let pos = number_not_bool(o.get("pos"))?;
        if !(-60.0..=CUE_MS_MAX as f64 / 1000.0).contains(&pos) || out.last().is_some_and(|l| pos <= l.pos) {
            return None;
        }
        if i < list.len() - 1 {
            let beats = int_not_bool(o.get("beats")).filter(|&b| b >= 1)?;
            out.push(Marker { pos, beats: Some(beats), bpm: None });
        } else {
            let bpm = number_not_bool(o.get("bpm")).filter(|b| (20.0..=400.0).contains(b))?;
            out.push(Marker { pos, beats: None, bpm: Some(bpm) });
        }
    }
    Some(out)
}

/// Python's repr() of a list of strings: ['a', "it's"].
pub fn py_list(items: &[String]) -> String {
    let reprs: Vec<String> = items
        .iter()
        .map(|s| {
            let q = if s.contains('\'') && !s.contains('"') { '"' } else { '\'' };
            let body: String = s
                .chars()
                .flat_map(|c| match c {
                    '\\' => vec!['\\', '\\'],
                    '\n' => vec!['\\', 'n'],
                    '\r' => vec!['\\', 'r'],
                    '\t' => vec!['\\', 't'],
                    '\0' => "\\x00".chars().collect(),
                    c if c == q => vec!['\\', c],
                    c => vec![c],
                })
                .collect();
            format!("{q}{body}{q}")
        })
        .collect();
    format!("[{}]", reprs.join(", "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn matches_python() {
        for (k, n) in [("Em", 8), ("9A", 8), ("1B", 12), ("12A", 11), ("C", 19), ("Ebm", 1), ("F#", 13), ("Bbmin", 2), ("x", -1), ("0A", -1), ("13A", -1), ("", -1), (" 5a ", 4), ("01A", -1), ("Cminor", 4), ("Cb", -1), ("bm", 9), ("bb", 17), ("Bbm", 2), ("10B", 21), ("1b", 12)] {
            assert_eq!(serato_key_type(k), n, "{k}");
        }
        assert_eq!(serato_str_norm("Café ー 々 Ä"), "cafe   a");
        assert_eq!(clean_tag(Some(&json!("  a\r\n\tb  "))), "a b");
        assert_eq!(clean_tag(Some(&json!(0))), "");
        assert_eq!(color_sort(Some(0xFF99FF)), 0);
        assert_eq!(color_sort(Some(0x123456)), NO_COLOR_SORT);
        assert_eq!(py_list(&["a › b".into(), "it's".into()]), "['a › b', \"it's\"]");
    }
}
