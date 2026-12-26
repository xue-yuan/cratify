//! Python's os.walk (top-down, not following links into folders): the folders are visited in the
//! order the callback leaves `dirnames` in, so callers can prune and sort them as the Python
//! server did.

use std::path::Path;

/// Calls `visit(dirpath, dirnames, filenames)` for `root` and every folder below it. A folder that
/// cannot be read is skipped, as os.walk does.
pub fn walk(root: &Path, visit: &mut dyn FnMut(&str, &mut Vec<String>, &mut Vec<String>)) {
    walk_dir(&root.to_string_lossy(), visit);
}

fn walk_dir(dirpath: &str, visit: &mut dyn FnMut(&str, &mut Vec<String>, &mut Vec<String>)) {
    let Ok(entries) = std::fs::read_dir(dirpath) else { return };
    let mut dirnames = Vec::new();
    let mut filenames = Vec::new();
    let mut links = std::collections::HashSet::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_link = entry.file_type().is_ok_and(|t| t.is_symlink());
        // Like DirEntry.is_dir(): a link to a folder counts as a folder (it is listed, not entered).
        let is_dir = if is_link { std::fs::metadata(entry.path()).is_ok_and(|m| m.is_dir()) } else { entry.file_type().is_ok_and(|t| t.is_dir()) };
        if is_dir {
            if is_link {
                links.insert(name.clone());
            }
            dirnames.push(name);
        } else {
            filenames.push(name);
        }
    }
    visit(dirpath, &mut dirnames, &mut filenames);
    for d in dirnames {
        if links.contains(&d) {
            continue;
        }
        walk_dir(&super::library::path_join(dirpath, &d), visit);
    }
}
