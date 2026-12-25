//! Offers a newer version that somebody put in the source folder. Only a click on the screen installs it, so a change
//! in that folder never replaces the running program, stop button included, without the user seeing it.
//!
//! The folder holds `zerzura.exe` and `zerzura.json`: `{"version": "3.1.0", "sha256": "…"}`.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::install::PROGRAM;
use crate::presence::{Answer, Question};
use crate::session::Hub;
use crate::{Cancel, Error, ErrorKind, Result, lock};

pub const RELEASE: &str = "zerzura.json";

/// Starts a new version, which then puts itself in the place of the one that is running.
pub trait Installer: Send + Sync {
    /// Starts nothing when the program does not have this fingerprint. See [`fetch`].
    fn start(&self, program: &Path, sha256: &str) -> Result<()>;
}

#[derive(Deserialize)]
struct Release {
    version: String,
    sha256: String,
}

/// `None` for everything but three numbers.
fn numbers(version: &str) -> Option<[u32; 3]> {
    let parts: Vec<&str> = version.split('.').collect();
    let number = |part: &str| part.bytes().all(|digit| digit.is_ascii_digit()).then(|| part.parse().ok()).flatten();
    <[&str; 3]>::try_from(parts).ok().and_then(|[a, b, c]| Some([number(a)?, number(b)?, number(c)?]))
}

/// The version that runs may be one that came before a release, such as `3.0.0-dev`.
fn is_newer(offered: &str, running: &str) -> bool {
    let (plain, came_before) = running.split_once('-').map_or((running, false), |(plain, _)| (plain, true));
    match (numbers(offered), numbers(plain)) {
        (Some(offered), Some(running)) => offered > running || (came_before && offered == running),
        _ => false,
    }
}

/// Whether a version came before the one that is installed. Not when either of them is no version.
pub fn is_older(version: &str, installed: &str) -> bool {
    let place = |version: &str| {
        let (plain, came_before) = version.split_once('-').map_or((version, false), |(plain, _)| (plain, true));
        Some((numbers(plain)?, !came_before))
    };
    place(version).zip(place(installed)).is_some_and(|(version, installed)| version < installed)
}

/// The SHA-256 of a file, as it stands in [`RELEASE`].
pub fn fingerprint(mut file: impl io::Read) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut part = vec![0; 64 * 1024];
    loop {
        match file.read(&mut part)? {
            0 => return Ok(hash.finalize().iter().map(|byte| format!("{byte:02x}")).collect()),
            length => hash.update(&part[..length]),
        }
    }
}

/// Copies the program to a place of our own and checks what arrived there, because the source can change at any time.
/// `open` keeps everybody else from writing to the copy for as long as the file is open. Start it before that ends.
pub fn fetch(program: &Path, to: &Path, sha256: &str, open: impl Fn(&Path) -> io::Result<File>) -> Result<File> {
    let failed = |e: io::Error| Error::new(ErrorKind::Failed, format!("Could not copy {}: {e}.", program.display()));
    let folder = to.parent().unwrap_or(to);
    // A library next to it would run along with it.
    match fs::remove_dir_all(folder) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(failed(e)),
        _ => fs::create_dir_all(folder).map_err(failed)?,
    }
    fs::copy(program, to).map_err(failed)?;
    let mut copy = open(to).map_err(failed)?;
    if fingerprint(&mut copy).map_err(failed)?.eq_ignore_ascii_case(sha256) {
        return Ok(copy);
    }
    drop(copy);
    let _ = fs::remove_dir_all(folder);
    Err(Error::new(ErrorKind::Stale, format!("{} is not what was offered anymore. Nothing was installed.", program.display())))
}

pub struct Updates {
    source: PathBuf,
    running: String,
    /// The version that was offered last.
    offered: Mutex<String>,
    installer: Box<dyn Installer>,
    /// Takes the question away when the server ends.
    pub(crate) ending: Cancel,
}

impl Updates {
    pub fn new(source: PathBuf, running: &str, installer: Box<dyn Installer>) -> Self {
        Self { source, running: running.into(), offered: Mutex::default(), installer, ending: Cancel::new() }
    }

    fn release(&self) -> Option<Release> {
        let text = fs::read_to_string(self.source.join(RELEASE)).ok()?;
        let release: Release = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
        is_newer(&release.version, &self.running).then_some(release)
    }

    /// Asks the user when there is something new, until there is an answer for that version. Takes as long as the answer.
    pub fn look(&self, hub: &Hub) {
        let Some(Release { version, sha256 }) = self.release() else { return };
        if *lock(&self.offered) == version {
            return;
        }
        let program = self.source.join(PROGRAM);
        let is_complete = File::open(&program).and_then(fingerprint).is_ok_and(|found| found.eq_ignore_ascii_case(&sha256));
        if !is_complete {
            // Most likely it is still being copied there.
            return hub.log.write_seldom("update-incomplete", json!({ "version": version }));
        }
        if std::mem::replace(&mut *lock(&self.offered), version.clone()) == version {
            return;
        }
        let later = || lock(&self.offered).clear();
        let strings = hub.strings;
        let question = Question {
            text: strings.update.replace("{version}", &version).replace("{folder}", &self.source.display().to_string()),
            choices: vec![strings.install.into(), strings.later.into()],
            allow_text: false,
            read_aloud: false,
            timeout: Duration::from_secs(300),
        };
        let before = hub.person.last_seen(&*hub.platform).ok().flatten();
        // Fails while the assistant is asking something, and when the server ends.
        let Ok(answer) = hub.ask(&question, &self.ending) else { return later() };
        let accepted = matches!(&answer, Answer::Choice { choice, .. } if choice == strings.install);
        hub.log(json!({ "event": "update-offered", "version": version, "accepted": accepted }));
        if answer == Answer::TimedOut {
            // Most likely nobody was there to see it.
            later();
        }
        if accepted {
            hub.person.answered_before_restart(before);
        }
        if accepted && let Err(e) = self.installer.start(&program, &sha256) {
            hub.log(json!({ "event": "update-failed", "version": version, "reason": e.message }));
            later();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_higher_version_is_newer() {
        for (offered, running) in
            [("3.0.1", "3.0.0"), ("3.1.0", "3.0.9"), ("10.0.0", "9.9.9"), ("3.0.0", "3.0.0-dev"), ("3.0.1", "3.0.0-dev")]
        {
            assert!(is_newer(offered, running), "{offered} {running}");
        }
        for (offered, running) in [
            ("3.0.0", "3.0.0"),
            ("2.9.9", "3.0.0"),
            ("2.9.9", "3.0.0-dev"),
            ("3.0.10-beta", "3.0.0"),
            ("4", "3.0.0"),
            ("4.0", "3.0.0"),
            ("4.0.0.1000", "3.0.0"),
            ("4.0.+1", "3.0.0"),
            ("4.0.", "3.0.0"),
            ("4.0.99999999999", "3.0.0"),
            ("", "3.0.0"),
            ("4.0.0", "unknown"),
        ] {
            assert!(!is_newer(offered, running), "{offered} {running}");
        }
    }

    #[test]
    fn an_older_version_is_told_apart() {
        for (version, installed) in [("3.0.0", "3.0.1"), ("3.0.0-dev", "3.0.0"), ("2.9.9", "3.0.0-dev"), ("9.0.0", "10.0.0-dev")] {
            assert!(is_older(version, installed) && !is_older(installed, version), "{version} {installed}");
        }
        for (version, installed) in [("3.0.0", "3.0.0"), ("3.0.0-dev", "3.0.0-dev"), ("3.0.0", ""), ("unknown", "3.0.0")] {
            assert!(!is_older(version, installed), "{version} {installed}");
        }
    }

    #[test]
    fn a_fingerprint_is_the_usual_one() {
        let known = ["ba7816bf8f01cfea", "414140de5dae2223", "b00361a396177a9c", "b410ff61f20015ad"];
        assert_eq!(fingerprint(&b"abc"[..]).unwrap(), known.concat());
    }

    #[test]
    fn only_what_was_offered_is_fetched() {
        let folder = std::env::temp_dir().join(format!("zerzura-fetch-{}", std::process::id()));
        let (program, to) = (folder.join("source.exe"), folder.join("own").join("zerzura.exe"));
        fs::create_dir_all(folder.join("own")).unwrap();
        fs::write(folder.join("own").join("planted.dll"), "bad").unwrap();
        fs::write(&program, "new").unwrap();
        let sha256 = fingerprint(&b"new"[..]).unwrap().to_uppercase();
        fetch(&program, &to, &sha256, |path| File::open(path)).unwrap();
        assert_eq!(fs::read_to_string(&to).unwrap(), "new");
        assert_eq!(fs::read_dir(folder.join("own")).unwrap().count(), 1, "nothing else may lie beside it");

        // What counts is the copy, not the file it came from.
        let swap = |path: &Path| fs::write(path, "bad").and_then(|()| File::open(path));
        assert_eq!(fetch(&program, &to, &sha256, swap).unwrap_err().kind, ErrorKind::Stale);
        assert!(!to.exists());
        fs::write(&program, "other").unwrap();
        assert!(fetch(&program, &to, &sha256, |path| File::open(path)).unwrap_err().message.contains("Nothing was installed"));
        assert!(!to.exists());
        fs::remove_dir_all(&folder).unwrap();
    }
}
