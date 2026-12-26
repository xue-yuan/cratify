//! Scan music folders on disk for the folder status report.
//!
//! Read-only: walks the folders, stats audio files and, only for files that share an exact byte size
//! with another file, reads the first and last 64 KB to tell real copies apart.

use super::library::{is_audio_name, path_join};
use super::snapshot::mtime_ns;
use blake2::{Blake2b128, Digest};
use indexmap::IndexMap;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

const PROBE_BYTES: u64 = 64 * 1024;

/// _Serato_ / _Serato_Backup hold Serato's own files; never descend into them.
fn skip_dir(name: &str) -> bool {
    name.starts_with('.') || name.starts_with("_Serato_")
}

/// Hash of the first and last 64 KB: cheap, and enough to confirm two same-sized files are copies.
fn probe(path: &str, size: u64) -> Option<String> {
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = Vec::with_capacity(2 * PROBE_BYTES as usize);
    (&mut f).take(PROBE_BYTES).read_to_end(&mut head).ok()?;
    if size > PROBE_BYTES {
        f.seek(SeekFrom::Start(PROBE_BYTES.max(size - PROBE_BYTES))).ok()?;
        f.take(PROBE_BYTES).read_to_end(&mut head).ok()?;
    }
    Some(blake2b_128_hex(&head))
}

/// hashlib.blake2b(data, digest_size=16).hexdigest()
pub fn blake2b_128_hex(data: &[u8]) -> String {
    Blake2b128::digest(data).iter().map(|b| format!("{b:02x}")).collect()
}

/// Lists audio files under `roots` and groups byte-identical copies. `library_paths` are Serato's
/// existing files; those outside `roots` join the copy detection, so a file in ~/Music can be
/// recognised as a copy of one Serato reads from elsewhere.
pub fn scan(roots: &[PathBuf], library_paths: &[String]) -> Value {
    let started = Instant::now();
    let mut dirs: Vec<String> = Vec::new();
    let mut dir_index: HashMap<String, usize> = HashMap::new();
    let mut files: Vec<(usize, String, u64, i64)> = Vec::new(); // dirIndex, name, size, mtime
    let mut scanned_roots: Vec<String> = Vec::new();

    for root in roots {
        if !root.is_dir() {
            continue;
        }
        scanned_roots.push(root.to_string_lossy().into_owned());
        super::walk::walk(root, &mut |dirpath, dirnames, filenames| {
            dirnames.retain(|d| !skip_dir(d));
            dirnames.sort();
            let mut audio: Vec<&String> = filenames.iter().filter(|n| is_audio_name(n) && !n.starts_with("._")).collect();
            if audio.is_empty() {
                return;
            }
            audio.sort();
            let idx = *dir_index.entry(dirpath.to_string()).or_insert_with(|| {
                dirs.push(dirpath.to_string());
                dirs.len() - 1
            });
            for name in audio {
                let Ok(m) = std::fs::metadata(path_join(dirpath, name)) else { continue };
                files.push((idx, name.clone(), m.len(), mtime_ns(&m).div_euclid(1_000_000_000) as i64));
            }
        });
    }

    let prefixes: Vec<String> = scanned_roots.iter().map(|r| format!("{}/", r.trim_end_matches('/'))).collect();
    let mut outside: Vec<(String, u64)> = Vec::new();
    for p in library_paths {
        if prefixes.iter().any(|pre| p.starts_with(pre.as_str())) {
            continue;
        }
        if let Ok(m) = std::fs::metadata(p) {
            outside.push((p.clone(), m.len()));
        }
    }

    // Copy detection: same size first, then confirm with the head/tail probe. ref >= 0 is a file
    // index, < 0 an outside index.
    let mut by_size: IndexMap<u64, Vec<(String, i64)>> = IndexMap::new();
    for (i, (d, name, size, _)) in files.iter().enumerate() {
        if *size > 0 {
            by_size.entry(*size).or_default().push((path_join(&dirs[*d], name), i as i64));
        }
    }
    for (j, (p, size)) in outside.iter().enumerate() {
        if *size > 0 {
            by_size.entry(*size).or_default().push((p.clone(), -1 - j as i64));
        }
    }
    let mut groups = 0i64;
    let mut file_group: HashMap<usize, i64> = HashMap::new();
    let mut outside_groups: Vec<Value> = Vec::new();
    for (size, entries) in &by_size {
        if entries.len() < 2 {
            continue;
        }
        let mut by_hash: IndexMap<String, Vec<i64>> = IndexMap::new();
        for (path, r) in entries {
            if let Some(digest) = probe(path, *size) {
                by_hash.entry(digest).or_default().push(*r);
            }
        }
        for refs in by_hash.values() {
            if refs.len() < 2 {
                continue;
            }
            for &r in refs {
                if r >= 0 {
                    file_group.insert(r as usize, groups);
                } else {
                    outside_groups.push(json!([outside[(-1 - r) as usize].0, groups]));
                }
            }
            groups += 1;
        }
    }

    let rows: Vec<Value> = files.iter().enumerate().map(|(i, (d, name, size, mtime))| json!([d, name, size, mtime, file_group.get(&i)])).collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0);
    json!({
        "roots": scanned_roots,
        "scannedAt": now,
        "seconds": (started.elapsed().as_secs_f64() * 100.0).round() / 100.0,
        "dirs": dirs,
        "files": rows, // [dirIndex, name, size, mtime, copyGroup | null]
        "outside": outside_groups, // [[path, copyGroup]] library files outside the roots that have copies
    })
}

#[cfg(test)]
mod tests {
    #[test]
    fn blake2b_matches_python() {
        // hashlib.blake2b(b"", digest_size=16).hexdigest(), and of b"abc"
        assert_eq!(super::blake2b_128_hex(b""), "cae66941d9efbd404e4d88758ea67670");
        assert_eq!(super::blake2b_128_hex(b"abc"), "cf4ab791c62b8d2b2109c90275287816");
    }
}
