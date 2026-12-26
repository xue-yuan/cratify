//! A background prober with a size/mtime-checked JSON cache: the audio format reading (afinfo,
//! audio_info.json) and the transcode check (ffmpeg, spectrum.json). Later runs only look at new or
//! changed files; the transcode check also keeps a file's result when only its tags changed (the
//! audio fingerprint is the same).

use super::cachefile::{self, Entry};
use super::ffmpeg::Ffmpeg;
use super::{afinfo, json as jfile, spectrum};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// afinfo: [codec, bitsPerSecond, sampleRate, bitDepth].
    AudioInfo,
    /// ffmpeg: the reference and 32 band levels.
    Spectrum,
}

/// (path, size, mtime)
type Todo = (String, u64, i64);

#[derive(Default)]
struct Inner {
    /// path -> [size, mtime, ...result], compact
    cache: IndexMap<String, Entry>,
    paths: Vec<String>,
    running: bool,
    done: usize,
    total: usize,
    error: Option<String>,
    /// stop() asks a run to finish early; unfinished files stay uncached.
    stopping: bool,
    workers: usize,
    // the transcode check only:
    /// path -> audio fingerprint of the checked content
    prints: IndexMap<String, Value>,
    last_run: Option<f64>,
    /// (path, size, mtime) -> fingerprint still the same
    compared: HashMap<Todo, bool>,
    backfill_started: bool,
}

pub struct Prober {
    kind: Kind,
    cache_path: PathBuf,
    inner: Mutex<Inner>,
    save_lock: Mutex<()>,
    ffmpeg: Arc<Ffmpeg>,
}

pub const SPEEDS: &[(&str, usize)] = &[("saver", 1), ("normal", 3), ("fast", 6)];

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn stat(path: &str) -> Option<(u64, i64)> {
    let m = std::fs::metadata(path).ok()?;
    Some((m.len(), super::snapshot::mtime_ns(&m).div_euclid(1_000_000_000) as i64))
}

impl Prober {
    pub fn new(kind: Kind, cache_path: PathBuf, ffmpeg: Arc<Ffmpeg>) -> Arc<Prober> {
        let version = 2; // audio_info.json and spectrum.json are both at version 2
        let mut inner = Inner { workers: if kind == Kind::Spectrum { 3 } else { 8 }, ..Inner::default() };
        if let Some(stored) = cachefile::read(&cache_path) {
            if kind == Kind::Spectrum {
                inner.prints = stored.prints;
                inner.last_run = stored.last_run;
            }
            match stored.version {
                Some(v) if v == version => inner.cache = stored.files,
                // Version 1 (16-bit levels): keep the files whose verdict the floor cannot have changed.
                Some(1) if kind == Kind::Spectrum => inner.cache = stored.files.into_iter().filter(|(_, e)| !spectrum::floor_matters(&e.levels())).collect(),
                _ => {}
            }
        }
        Arc::new(Prober { kind, cache_path, inner: Mutex::new(inner), save_lock: Mutex::new(()), ffmpeg })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn running(&self) -> bool {
        self.lock().running
    }

    fn version(&self) -> i64 {
        2
    }

    /// Files not in the cache yet, or changed since (size / mtime). Called with the lock held.
    fn todo(inner: &Inner, paths: &[String]) -> Vec<Todo> {
        let mut out = Vec::new();
        for p in paths {
            let Some((size, mtime)) = stat(p) else { continue };
            let fresh = inner.cache.get(p).is_some_and(|hit| hit.size() == Some(size) && hit.mtime() == Some(mtime));
            if !fresh {
                out.push((p.clone(), size, mtime));
            }
        }
        out
    }

    /// Of these changed files, the ones whose audio did not change (the transcode check compares
    /// fingerprints). Runs without the lock.
    fn same_content(&self, changed: &[Todo]) -> HashSet<String> {
        if self.kind != Kind::Spectrum {
            return HashSet::new();
        }
        let Some(ff) = self.ffmpeg.current() else { return HashSet::new() };
        let ask: Vec<Todo> = {
            let inner = self.lock();
            changed.iter().filter(|t| inner.prints.get(&t.0).is_some_and(|p| p.as_str().is_some_and(|s| !s.is_empty())) && !inner.compared.contains_key(*t)).cloned().collect()
        };
        if !ask.is_empty() {
            let prints = parallel(&ask, 4, |t| spectrum::fingerprint(&ff, &t.0, false));
            let mut inner = self.lock();
            for (t, fp) in ask.iter().zip(prints) {
                if let Some(fp) = fp {
                    // ffmpeg failed: ask again next time
                    let same = inner.prints.get(&t.0).and_then(Value::as_str) == Some(fp.as_str());
                    inner.compared.insert(t.clone(), same);
                }
            }
        }
        let inner = self.lock();
        changed.iter().filter(|t| inner.compared.get(*t).copied().unwrap_or(false)).map(|t| t.0.clone()).collect()
    }

    /// todo, minus changed files whose content is the same: those keep their result with the new size / mtime.
    fn pending(&self, paths: &[String]) -> Vec<Todo> {
        let (todo, changed) = {
            let inner = self.lock();
            let todo = Self::todo(&inner, paths);
            let changed: Vec<Todo> = todo.iter().filter(|t| inner.cache.contains_key(&t.0)).cloned().collect();
            (todo, changed)
        };
        let kept = if changed.is_empty() { HashSet::new() } else { self.same_content(&changed) };
        if !kept.is_empty() {
            {
                let mut inner = self.lock();
                for (path, size, mtime) in &changed {
                    if kept.contains(path)
                        && let Some(hit) = inner.cache.get_mut(path)
                    {
                        hit.set_stamp(*size, *mtime);
                    }
                }
            }
            self.save();
        }
        todo.into_iter().filter(|t| !kept.contains(&t.0)).collect()
    }

    /// Sets the files items() reports on, without probing anything.
    pub fn use_paths(&self, paths: Vec<String>) {
        let mut inner = self.lock();
        if !inner.running {
            inner.paths = paths;
        }
    }

    /// How many of these files are already probed, and how many still need it.
    pub fn coverage(self: &Arc<Self>, paths: &[String]) -> Value {
        if self.kind == Kind::Spectrum {
            self.start_backfill(paths);
        }
        let on_disk: Vec<String> = paths.iter().filter(|p| Path::new(p.as_str()).exists()).cloned().collect();
        let pending = self.pending(&on_disk).len();
        json!({ "checked": on_disk.len() - pending, "pending": pending })
    }

    pub fn start(self: &Arc<Self>, paths: Vec<String>, speed: Option<&str>) {
        if self.kind == Kind::Spectrum {
            if self.ffmpeg.current().is_none() || self.running() {
                return;
            }
            let workers = SPEEDS.iter().find(|(s, _)| Some(*s) == speed).or_else(|| SPEEDS.iter().find(|(s, _)| *s == "normal")).map_or(3, |x| x.1);
            self.lock().workers = workers;
        }
        if self.running() {
            return;
        }
        let todo = self.pending(&paths); // outside the lock: it may look inside files
        {
            let mut inner = self.lock();
            if inner.running {
                return;
            }
            inner.paths = paths;
            inner.total = todo.len();
            inner.done = 0;
            inner.error = None;
            inner.stopping = false;
            if todo.is_empty() {
                return;
            }
            inner.running = true;
        }
        let me = Arc::clone(self);
        std::thread::spawn(move || me.run(todo));
    }

    pub fn stop(&self) {
        let mut inner = self.lock();
        if inner.running {
            inner.stopping = true;
        }
    }

    fn probe_one(&self, path: &str) -> Option<Vec<Value>> {
        match self.kind {
            Kind::AudioInfo => afinfo::probe(path).and_then(|v| v.as_array().cloned()),
            Kind::Spectrum => {
                let ff = self.ffmpeg.current()?;
                let levels = spectrum::band_levels(&ff, path)?;
                if !levels.is_empty() {
                    // remember what the audio was, so a tag-only change later keeps this result
                    if let Some(fp) = spectrum::fingerprint(&ff, path, false) {
                        self.lock().prints.insert(path.to_string(), json!(fp));
                    }
                }
                Some(levels.into_iter().map(|l| json!(l)).collect())
            }
        }
    }

    fn run(self: Arc<Self>, todo: Vec<Todo>) {
        let workers = self.lock().workers.max(1);
        let next = AtomicUsize::new(0);
        let finished = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..workers.min(todo.len()) {
                scope.spawn(|| {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some((path, size, mtime)) = todo.get(i) else { break };
                        let info = if self.lock().stopping { None } else { self.probe_one(path) };
                        if let Some(info) = info {
                            // failed to run (or stopped): left uncached, retried next time
                            let mut inner = self.lock();
                            let mut entry = vec![json!(size), json!(mtime)];
                            entry.extend(info);
                            inner.cache.insert(path.clone(), Entry::from_values(entry));
                            inner.done += 1;
                        }
                        if (finished.fetch_add(1, Ordering::Relaxed) + 1) % 100 == 0 {
                            self.save(); // long runs keep their progress if the app quits
                        }
                    }
                });
            }
        });
        self.save();
        if self.kind == Kind::Spectrum {
            self.lock().last_run = Some(now());
            self.save();
        }
        self.lock().running = false;
    }

    fn save(&self) {
        let _held = self.save_lock.lock().unwrap_or_else(|e| e.into_inner());
        let data = {
            let inner = self.lock();
            let spectrum = (self.kind == Kind::Spectrum).then_some((&inner.prints, inner.last_run));
            cachefile::dumps(self.version(), &inner.cache, spectrum)
        };
        let _ = jfile::write_atomic(&self.cache_path, &data);
    }

    pub fn status(&self) -> Value {
        let mut out = {
            let inner = self.lock();
            json!({ "running": inner.running, "stopping": inner.stopping, "done": inner.done, "total": inner.total, "error": inner.error })
        };
        if self.kind == Kind::Spectrum {
            // Caches from before lastRun was stored: the file was written at the end of every run.
            let last = self.lock().last_run.or_else(|| std::fs::metadata(&self.cache_path).ok().map(|m| super::snapshot::mtime_ns(&m) as f64 / 1e9));
            out["available"] = json!(self.ffmpeg.current().is_some());
            out["lastRun"] = json!(last);
        }
        out
    }

    /// The current files' results: afinfo's [codec, bps, rate, depth], or the transcode verdict
    /// [cutoff kHz or None, kind] for analysed files.
    pub fn items(&self) -> Value {
        let inner = self.lock();
        let mut out = Map::new();
        for p in &inner.paths {
            let Some(hit) = inner.cache.get(p) else { continue };
            match self.kind {
                Kind::AudioInfo => {
                    out.insert(p.clone(), Value::Array(hit.result_json()));
                }
                Kind::Spectrum => {
                    if let Some(v) = spectrum::verdict(&hit.levels()) {
                        out.insert(p.clone(), v);
                    }
                }
            }
        }
        Value::Object(out)
    }

    /// Once per app run: fingerprints for results made before fingerprints existed (one file at a
    /// time, background priority).
    fn start_backfill(self: &Arc<Self>, paths: &[String]) {
        let Some(ff) = self.ffmpeg.current() else { return };
        let todo: Vec<Todo> = {
            let mut inner = self.lock();
            if inner.backfill_started {
                return;
            }
            inner.backfill_started = true;
            paths
                .iter()
                .filter_map(|p| {
                    let h = inner.cache.get(p)?;
                    (h.len() > 2 && !inner.prints.contains_key(p)).then(|| (p.clone(), h.size().unwrap_or(0), h.mtime().unwrap_or(0)))
                })
                .collect()
        };
        if todo.is_empty() {
            return;
        }
        let me = Arc::clone(self);
        std::thread::spawn(move || {
            let mut added = 0;
            for (path, size, mtime) in todo {
                // Only while the file is still exactly what was checked.
                if stat(&path) != Some((size, mtime)) {
                    continue;
                }
                if let Some(fp) = spectrum::fingerprint(&ff, &path, true)
                    && stat(&path) == Some((size, mtime))
                {
                    me.lock().prints.entry(path).or_insert(json!(fp));
                    added += 1;
                    if added % 500 == 0 {
                        me.save();
                    }
                }
            }
            if added > 0 {
                me.save();
            }
        });
    }
}

/// `f` over `items` on `n` threads, results in order.
fn parallel<T: Sync, R: Send>(items: &[T], n: usize, f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new((0..items.len()).map(|_| None).collect());
    std::thread::scope(|scope| {
        for _ in 0..n.min(items.len()).max(1) {
            scope.spawn(|| {
                loop {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let r = f(item);
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(r);
                }
            });
        }
    });
    results.into_inner().unwrap_or_else(|e| e.into_inner()).into_iter().map(|r| r.expect("every item ran")).collect()
}
