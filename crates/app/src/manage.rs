//! Installs, removes and changes Zerzura, and tells the user how that went.

use std::path::Path;
use std::time::Duration;

use zerzura_core::install::{self, Changed, Finished, Pick, Setup, System, Wishes};
use zerzura_core::mode::Mode;
use zerzura_core::program::is_zerzura;
use zerzura_core::strings::Strings;
use zerzura_core::update::RELEASE;
use zerzura_core::{Error, ErrorKind, Result, admin};
use zerzura_windows::admin::{before_a_change, only_surroundings_of_windows};
use zerzura_windows::install::{self as windows, Computer, reads_pictures, setup, show};

use crate::{VERSION, console};

struct Work {
    setup: Setup,
    computer: Computer,
    strings: &'static Strings,
}

impl Work {
    fn new() -> Result<Self> {
        /// It may be starting again.
        const FOR_THE_TASKBAR: Duration = Duration::from_secs(5);
        let setup = setup(VERSION)?;
        // Before anything else, which would have more rights than it needs.
        before_a_change(FOR_THE_TASKBAR).inspect_err(|e| Self::tell("Zerzura", &e.message, true, false))?;
        Self::with_these_rights(setup)
    }

    /// Only for what never reaches for a place that the user can change.
    fn with_these_rights(setup: Setup) -> Result<Self> {
        let computer = Computer::new(&setup)?;
        let chosen = install::read_settings(&setup.settings()).ok().and_then(|all| Some(all.get("language")?.as_str()?.to_owned()));
        let strings = Strings::of(&chosen.unwrap_or_else(|| computer.language()));
        // A folder that a program works in cannot be moved or removed.
        let _ = std::env::set_current_dir(std::env::temp_dir());
        Ok(Self { setup, computer, strings })
    }

    /// In the terminal it was started from, or else in a window.
    fn tell(title: &'static str, text: &str, warning: bool, quiet: bool) {
        if !console::say(format!("{title}\n{text}").trim_end()) && !quiet {
            show(&Pick { title, text: text.into(), choices: Vec::new(), warning }, Duration::from_secs(60));
        }
    }

    fn tell_change<T>(&self, changed: Changed<T>, now: &'static str, not_changed: &'static str) {
        match (changed.to, changed.not_back) {
            // The window was closed, so there is nobody to tell.
            (None, None) => {}
            (Some(_), None) => Self::tell(now, "", false, false),
            (Some(_), Some(why)) => Self::tell(self.strings.saved_but_off, &why.message, true, false),
            (None, Some(why)) => Self::tell(not_changed, &why.message, true, false),
        }
    }

    fn end<T>(result: Result<T>, title: &'static str) -> Result<T> {
        result.inspect_err(|Error { message, .. }| Self::tell(title, message, true, false))
    }
}

/// The folder this program was opened from is where the next version will be too, when it is meant for that.
fn own_source(setup: &Setup) -> Option<std::path::PathBuf> {
    let folder = std::env::current_exe().ok()?.parent()?.to_owned();
    (folder.join(RELEASE).is_file() && !folder.starts_with(&setup.root)).then_some(folder)
}

/// The mark can get lost while building, without any other sign. Then an assistant could start this program, and answer
/// its questions.
fn is_marked() -> Result<()> {
    if std::env::current_exe().is_ok_and(|me| is_zerzura(&me)) {
        return Ok(());
    }
    Err(Error::new(ErrorKind::Failed, "This copy of Zerzura was not built correctly and would not be safe. Nothing was changed."))
}

pub fn install(mut wishes: Wishes, quiet: bool) -> Result<()> {
    let work = Work::new()?;
    Work::end(is_marked(), work.strings.not_installed)?;
    wishes.beside = own_source(&work.setup);
    let mut notes = Work::end(install::install(&work.computer, &work.setup, &wishes), work.strings.not_installed)?;
    let went_well = notes.is_empty();
    if !reads_pictures() {
        notes.push(work.strings.cannot_read.into());
    }
    Work::tell(work.strings.installed, &notes.join("\n\n"), !went_well, quiet && went_well);
    Ok(())
}

pub fn uninstall(quiet: bool) -> Result<()> {
    let work = Work::new()?;
    let problems = Work::end(install::uninstall(&work.computer, &work.setup), work.strings.not_removed)?;
    let left: &Path = &work.setup.root;
    Work::tell(
        work.strings.removed,
        &format!("{}\n{}", left.display(), problems.join("\n")),
        !problems.is_empty(),
        quiet && problems.is_empty(),
    );
    Ok(())
}

/// Asks for the mode, or changes to the one that was picked already.
pub fn mode(wanted: Option<Mode>) -> Result<()> {
    let work = Work::new()?;
    let changed = match wanted {
        Some(wanted) => install::switch_mode(&work.computer, &work.setup, wanted),
        None => install::change_mode(&work.computer, &work.setup),
    };
    let changed = Work::end(changed, work.strings.mode_not_changed)?;
    if wanted.is_some() && changed.not_back.is_none() {
        return Ok(());
    }
    let now = if changed.to == Some(Mode::Bypass) { work.strings.now_bypass } else { work.strings.now_safe };
    work.tell_change(changed, now, work.strings.mode_not_changed);
    Ok(())
}

pub fn admin(on: bool) -> Result<()> {
    let work = Work::new()?;
    Work::end(is_marked(), work.strings.admin_not_changed)?;
    let changed = if on { admin::turn_on(&work.computer, &work.setup) } else { admin::turn_off(&work.computer, &work.setup) };
    let changed = Work::end(changed, work.strings.admin_not_changed)?;
    work.tell_change(changed, if on { work.strings.now_admin } else { work.strings.now_no_admin }, work.strings.admin_not_changed);
    Ok(())
}

/// Started by Windows after the user agreed. Whoever asked for it goes on afterwards, and tells how it went when it went
/// well.
pub fn admin_place(sha256: &str, terms: &str) -> Result<()> {
    only_surroundings_of_windows()?;
    let work = Work::new()?;
    Work::end(admin::place(&work.computer, &work.setup, sha256, terms), work.strings.admin_not_changed)
}

/// Started in the same way. Goes on without the usual rights too: it takes others away, and only reaches for what
/// administrators alone can change.
pub fn admin_clear() -> Result<()> {
    only_surroundings_of_windows()?;
    let setup = setup(VERSION)?;
    let _ = before_a_change(Duration::ZERO);
    let work = Work::with_these_rights(setup)?;
    Work::end(admin::clear(&work.computer, &work.setup), work.strings.admin_not_changed)
}

pub fn secrets(folder: Option<&Path>) -> Result<()> {
    let work = Work::new()?;
    let changed = install::choose_secrets(&work.computer, &work.setup, folder);
    let changed = Work::end(changed, work.strings.secrets_not_changed)?;
    if let Some(left) = changed.to.as_ref().filter(|left| !left.is_empty()) {
        let left: Vec<_> = left.iter().map(|file| file.display().to_string()).collect();
        Work::tell(work.strings.files_left, &left.join("\n"), true, false);
    }
    let now = if folder.is_some() { work.strings.now_secrets } else { work.strings.now_no_secrets };
    work.tell_change(changed, now, work.strings.secrets_not_changed);
    Ok(())
}

/// Only the server that is installed belongs to an installation. Others can be started with settings of their own.
pub fn keep(settings: &Path) -> Result<()> {
    let setup = setup(VERSION)?;
    windows::keep(settings, (settings == setup.settings()).then_some(&setup))
}

/// Started by the program that watches over the server, so there is nobody to tell. The log says what came of it.
pub fn finish() -> Result<()> {
    let result = windows::finish(&setup(VERSION)?)?;
    if result == (Finished::WentBack { answers: false }) { Err(Error::new(ErrorKind::Failed, "It does not answer.")) } else { Ok(()) }
}
