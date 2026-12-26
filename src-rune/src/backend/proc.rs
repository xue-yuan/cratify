//! Running macOS tools (afinfo, lsof, osascript, ffmpeg) with a time limit, as the Python server did:
//! a tool that hangs is stopped and counts as failed.

use std::io::Read;
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

pub struct Output {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

impl Output {
    pub fn stdout_text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
    pub fn stderr_text(&self) -> String {
        String::from_utf8_lossy(&self.stderr).into_owned()
    }
}

#[derive(Debug)]
pub enum RunError {
    /// It could not be started (not found, not executable).
    Spawn(std::io::Error),
    /// It ran longer than allowed and was stopped.
    Timeout,
}

impl std::fmt::Display for RunError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RunError::Spawn(e) => write!(f, "{e}"),
            RunError::Timeout => f.write_str("timed out"),
        }
    }
}

/// Runs `cmd` (stdin closed, output captured) for at most `limit`.
pub fn run(cmd: &mut Command, limit: Duration) -> Result<Output, RunError> {
    let mut child = cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(RunError::Spawn)?;
    // Both pipes are drained on their own threads, so a chatty tool never blocks on a full pipe.
    let drain = |pipe: Option<Box<dyn Read + Send>>| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_end(&mut buf);
            }
            buf
        })
    };
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(RunError::Timeout);
            }
        }
    };
    Ok(Output { status, stdout: out.join().unwrap_or_default(), stderr: err.join().unwrap_or_default() })
}

/// `run` for a tool given by path and arguments.
pub fn run_args<S: AsRef<std::ffi::OsStr>>(program: &str, args: &[S], limit: Duration) -> Result<Output, RunError> {
    run(Command::new(program).args(args), limit)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_and_time_limit() {
        let o = run_args("/bin/sh", &["-c", "echo out; echo err >&2; exit 3"], Duration::from_secs(5)).unwrap();
        assert_eq!((o.stdout_text().as_str(), o.stderr_text().as_str(), o.status.code()), ("out\n", "err\n", Some(3)));
        let started = Instant::now();
        assert!(matches!(run_args("/bin/sleep", &["5"], Duration::from_millis(200)), Err(RunError::Timeout)));
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(matches!(run_args("/nonexistent/tool", &["x"], Duration::from_secs(1)), Err(RunError::Spawn(_))));
    }
}
