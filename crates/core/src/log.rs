//! Records what was called and when, never what was on the screen or typed.

use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime};

use serde_json::Value;

use crate::lock;

/// A full file is kept once as `.old`, so the log never takes more than twice this.
const MAX_BYTES: u64 = 5_000_000;

/// How often something that anybody can cause without being let in is written down.
const SELDOM: Duration = Duration::from_secs(60);

/// Where a full log goes.
pub fn older(file: &Path) -> PathBuf {
    let mut older = file.as_os_str().to_owned();
    older.push(".old");
    older.into()
}

pub struct Log {
    file: Option<PathBuf>,
    max: u64,
    writing: Mutex<()>,
    seldom: Duration,
    repeated: Mutex<HashMap<&'static str, Repeated>>,
}

struct Repeated {
    written: Instant,
    /// How often it happened since then, and the last one.
    since: u64,
    last: Value,
}

impl Log {
    pub fn new(file: Option<PathBuf>) -> Self {
        if let Some(folder) = file.as_deref().and_then(|f| f.parent()) {
            let _ = fs::create_dir_all(folder);
        }
        Self { file, max: MAX_BYTES, writing: Mutex::new(()), seldom: SELDOM, repeated: Mutex::default() }
    }

    /// For what can happen thousands of times: written at most once a minute for each event, with how many
    /// `times` it happened. The rest is written by [`Log::catch_up`].
    pub fn write_seldom(&self, event: &'static str, mut entry: Value) {
        entry["event"] = event.into();
        let mut repeated = lock(&self.repeated);
        if let Some(known) = repeated.get_mut(event) {
            known.since += 1;
            known.last = entry;
            drop(repeated);
            return self.catch_up();
        }
        repeated.insert(event, Repeated { written: Instant::now(), since: 0, last: Value::Null });
        drop(repeated);
        entry["times"] = 1.into();
        self.write(entry);
    }

    /// Writes what was held back and is due. Meant to be called now and then.
    pub fn catch_up(&self) {
        let mut due = Vec::new();
        for known in lock(&self.repeated).values_mut() {
            if known.since > 0 && known.written.elapsed() >= self.seldom {
                let mut entry = known.last.take();
                entry["times"] = known.since.into();
                (known.since, known.written) = (0, Instant::now());
                due.push(entry);
            }
        }
        for entry in due {
            self.write(entry);
        }
    }

    /// Adds the time to this object and writes it as one line. A log that cannot be written stops nobody's work.
    pub fn write(&self, mut entry: Value) {
        let Some(file) = &self.file else { return };
        entry["time"] = humantime::format_rfc3339_millis(SystemTime::now()).to_string().into();
        let _one_at_a_time = lock(&self.writing);
        if fs::metadata(file).is_ok_and(|about| about.len() > self.max) {
            let _ = fs::rename(file, older(file));
        }
        if let Ok(mut open) = OpenOptions::new().create(true).append(true).open(file) {
            let _ = open.write_all(format!("{entry}\n").as_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_flood_takes_one_line_a_minute_and_says_how_many() {
        let folder = std::env::temp_dir().join(format!("zerzura-flood-{}", std::process::id()));
        let file = folder.join("actions.jsonl");
        let mut log = Log::new(Some(file.clone()));
        let lines = || -> Vec<(String, u64, u64)> {
            let text = fs::read_to_string(&file).unwrap();
            let entry = |line: &str| {
                let entry: Value = serde_json::from_str(line).unwrap();
                (entry["event"].as_str().unwrap().to_owned(), entry["times"].as_u64().unwrap(), entry["n"].as_u64().unwrap())
            };
            text.lines().map(entry).collect()
        };
        for n in 0..500 {
            log.write_seldom("wrong-token", json!({ "n": n }));
        }
        log.write_seldom("wrong-origin", json!({ "n": 1 }));
        log.catch_up();
        assert_eq!(lines(), [("wrong-token".into(), 1, 0), ("wrong-origin".into(), 1, 1)]);
        log.seldom = Duration::ZERO;
        log.catch_up();
        log.catch_up();
        assert_eq!(lines()[2..], [("wrong-token".into(), 499, 499)]);
        log.write_seldom("wrong-token", json!({ "n": 7 }));
        assert_eq!(lines()[3..], [("wrong-token".into(), 1, 7)]);
        fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn a_full_log_starts_over_and_keeps_one_old_file() {
        let folder = std::env::temp_dir().join(format!("zerzura-log-{}", std::process::id()));
        let file = folder.join("deep").join("actions.jsonl");
        let mut log = Log::new(Some(file.clone()));
        log.max = 100;
        for n in 0..10 {
            log.write(json!({ "tool": "desktop_find", "n": n }));
        }
        let (now, old) = (fs::read_to_string(&file).unwrap(), fs::read_to_string(file.with_extension("jsonl.old")).unwrap());
        fs::remove_dir_all(&folder).unwrap();
        assert!(now.len() < 200 && old.len() < 200);
        let last: Value = serde_json::from_str(now.lines().last().unwrap()).unwrap();
        assert_eq!(last["n"], 9);
        assert!(last["time"].as_str().unwrap().ends_with('Z'));
    }
}
