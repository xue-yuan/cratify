//! Base64 the way Serato lays it out in its tags, and decoding that behaves like Python's
//! base64.b64decode (strict with validate=True, lenient without), so a layout is understood (and
//! rewritten) exactly when the Python version understood it.

use super::TagError;

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn value(c: u8) -> Option<u32> {
    match c {
        b'A'..=b'Z' => Some(u32::from(c - b'A')),
        b'a'..=b'z' => Some(u32::from(c - b'a') + 26),
        b'0'..=b'9' => Some(u32::from(c - b'0') + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

/// base64.b64encode
pub fn encode(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        out.push(ALPHABET[(n >> 18) as usize & 63]);
        out.push(ALPHABET[(n >> 12) as usize & 63]);
        out.push(if chunk.len() > 1 { ALPHABET[(n >> 6) as usize & 63] } else { b'=' });
        out.push(if chunk.len() > 2 { ALPHABET[n as usize & 63] } else { b'=' });
    }
    out
}

/// Decodes data characters (no padding): 2 or 3 left over make 1 or 2 bytes; 1 left over is an error.
fn decode_chars(chars: &[u8]) -> Option<Vec<u8>> {
    if chars.len() % 4 == 1 {
        return None;
    }
    let mut out = Vec::with_capacity(chars.len() * 3 / 4);
    for quad in chars.chunks(4) {
        let mut n = 0u32;
        for (i, &c) in quad.iter().enumerate() {
            n |= value(c)? << (18 - 6 * i);
        }
        out.push((n >> 16) as u8);
        if quad.len() > 2 {
            out.push((n >> 8) as u8);
        }
        if quad.len() > 3 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// base64.b64decode(s, validate=True): only the alphabet, then at most two '=' at the very end
/// (making the length a multiple of 4). Leftover bits need not be zero.
pub fn decode_strict(s: &[u8]) -> Option<Vec<u8>> {
    let data_len = s.iter().position(|&c| c == b'=').unwrap_or(s.len());
    let (data, pad) = s.split_at(data_len);
    if pad.len() > 2 || pad.iter().any(|&c| c != b'=') || data.iter().any(|&c| value(c).is_none()) {
        return None;
    }
    if s.len() % 4 != 0 || (!pad.is_empty() && data.len() % 4 + pad.len() != 4) {
        return None;
    }
    decode_chars(data)
}

/// base64.b64decode(s) without validation: characters outside the alphabet are skipped; the data
/// ends at the first '='.
pub fn decode_lenient(s: &[u8]) -> Option<Vec<u8>> {
    let mut data = Vec::with_capacity(s.len());
    for &c in s {
        if c == b'=' {
            break;
        }
        if value(c).is_some() {
            data.push(c);
        }
    }
    decode_chars(&data)
}

/// `data` in base64, laid out like `like`: its newlines where it has them, '=' padding only if it has it.
pub fn encode_like(data: &[u8], like: &[u8]) -> Result<Vec<u8>, TagError> {
    let chars: Vec<u8> = like.iter().copied().filter(|&c| c != b'\n').collect();
    let mut enc = encode(data);
    if !chars.ends_with(b"=") {
        while enc.last() == Some(&b'=') {
            enc.pop();
        }
    }
    if enc.len() != chars.len() {
        return Err(TagError::new("base64 length differs"));
    }
    let mut out = like.to_vec();
    let mut k = 0;
    for b in out.iter_mut() {
        if *b != b'\n' {
            *b = enc[k];
            k += 1;
        }
    }
    Ok(out)
}

fn padded(chars: &[u8]) -> Vec<u8> {
    let mut s = chars.to_vec();
    s.extend(std::iter::repeat_n(b'=', (4 - chars.len() % 4) % 4));
    s
}

/// Decodes Serato's base64 and makes sure re-encoding gives back exactly `text` (else it is not understood).
pub fn decode_exact(text: &[u8]) -> Result<Vec<u8>, TagError> {
    let chars: Vec<u8> = text.iter().copied().filter(|&c| c != b'\n').collect();
    let data = decode_strict(&padded(&chars)).ok_or_else(|| TagError::new("unreadable base64"))?;
    if encode_like(&data, text)? != text {
        return Err(TagError::new("base64 does not round-trip"));
    }
    Ok(data)
}

/// `data` in base64 in lines of `width` characters, with or without '=' padding and a final newline.
/// The defaults are Serato's Markers2 text; its M4A items use '=' and end every line with a newline.
pub fn lines(data: &[u8], width: usize, eq: bool, end_nl: bool) -> Vec<u8> {
    let mut enc = encode(data);
    if !eq {
        while enc.last() == Some(&b'=') {
            enc.pop();
        }
    }
    let mut out = Vec::with_capacity(enc.len() + enc.len() / width.max(1) + 1);
    for (i, chunk) in enc.chunks(width.max(1)).enumerate() {
        if i > 0 {
            out.push(b'\n');
        }
        out.extend_from_slice(chunk);
    }
    if end_nl {
        out.push(b'\n');
    }
    out
}

/// `data` in base64 laid out like `like` (its line width, '=' padding and final newline), else as Markers2.
pub fn layout(data: &[u8], like: Option<&[u8]>) -> Vec<u8> {
    let Some(like) = like else { return lines(data, 72, false, false) };
    let body = trim_end_newlines(like);
    let rows: Vec<&[u8]> = body.split(|&c| c == b'\n').collect();
    let width = if rows.len() > 1 { rows[0].len() } else { 72 };
    lines(data, width, body.ends_with(b"="), like.ends_with(b"\n"))
}

fn trim_end_newlines(s: &[u8]) -> &[u8] {
    let mut end = s.len();
    while end > 0 && s[end - 1] == b'\n' {
        end -= 1;
    }
    &s[..end]
}

/// Decodes base64 whose layout `layout` reproduces exactly (else it is not understood and not rewritten).
pub fn decode_laid_out(text: &[u8]) -> Result<Vec<u8>, TagError> {
    let chars: Vec<u8> = text.iter().copied().filter(|&c| c != b'\n').collect();
    let data = decode_strict(&padded(&chars)).ok_or_else(|| TagError::new("unreadable base64"))?;
    if layout(&data, Some(text)) != text {
        return Err(TagError::new("unknown base64 layout"));
    }
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decoding_matches_python() {
        assert_eq!(decode_strict(b"QQ=="), Some(b"A".to_vec()));
        assert_eq!(decode_strict(b"QR=="), Some(b"A".to_vec()));
        assert_eq!(decode_strict(b"QUJ="), Some(b"AB".to_vec()));
        assert_eq!(decode_strict(b"QUJD"), Some(b"ABC".to_vec()));
        for bad in [&b"Q==="[..], b"QQ=", b"QQ", b"Q Q==", b"QQ==QQ==", b"=QQ=", b"QQ\n=="] {
            assert_eq!(decode_strict(bad), None, "{}", String::from_utf8_lossy(bad));
        }
        assert_eq!(decode_lenient(b"Q Q=="), Some(b"A".to_vec()));
        assert_eq!(decode_lenient(b"QQ\n=="), Some(b"A".to_vec()));
        assert_eq!(decode_lenient(b"Q==="), None);
        assert_eq!(encode(b"AB"), b"QUI=".to_vec());
        let data: Vec<u8> = (0..=255u8).collect();
        let text = lines(&data, 72, false, false);
        assert_eq!(decode_laid_out(&text).unwrap(), data);
        assert_eq!(decode_exact(&text).unwrap(), data);
        let m4a = lines(&data, 72, true, true);
        assert_eq!(layout(&data, Some(&m4a)), m4a);
    }
}
