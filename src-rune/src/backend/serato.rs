//! Is Serato DJ running, and is anything holding its databases open (read with `ps` and `lsof`;
//! nothing is opened here).

use super::proc;
use crate::i18n::tr;
use std::path::Path;
use std::time::Duration;

/// Running Serato DJ apps ("pid name"), matched on the executable name only (not on arguments).
/// If the check itself fails, a placeholder is returned so the caller treats Serato as running.
pub fn processes() -> Vec<String> {
    let out = match proc::run_args("/bin/ps", &["-axo", "pid=,comm="], Duration::from_secs(5)) {
        Ok(o) => o,
        Err(e) => return vec![tr("applyError.checkFailed", &[("error", &e)])],
    };
    if !out.status.success() {
        let code = out.status.code().unwrap_or(-1);
        return vec![tr("applyError.psFailed", &[("code", &code)])];
    }
    let mut found = Vec::new();
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = line.trim();
        let (pid, comm) = line.split_once(' ').unwrap_or((line, ""));
        let comm = comm.trim();
        let name = comm.rsplit('/').next().unwrap_or(comm);
        if name.starts_with("Serato DJ") {
            found.push(format!("{pid} {name}"));
        }
    }
    found
}

pub fn running() -> bool {
    !processes().is_empty()
}

/// Serato's database files some process has open (all of them when `lsof` cannot run).
pub fn files_in_use(lib_dir: &Path) -> Vec<String> {
    let paths: Vec<String> = ["master.sqlite", "root.sqlite"].iter().map(|n| lib_dir.join(n).to_string_lossy().into_owned()).collect();
    let args: Vec<&str> = ["-n", "-P", "-Fn"].into_iter().chain(paths.iter().map(String::as_str)).collect();
    let Ok(out) = proc::run_args("/usr/sbin/lsof", &args, Duration::from_secs(10)) else {
        return paths;
    };
    let mut open: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.strip_prefix('n')).map(str::to_string).collect();
    open.sort();
    open.dedup();
    open
}
