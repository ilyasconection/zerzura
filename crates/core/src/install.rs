//! Puts Zerzura in its place, where it runs whenever the user is signed in, and takes it away again.
//!
//! The version that was there is only given up once the new one answers. When anything goes wrong before that, it
//! runs again. What was there is written down first, so what a power cut left can be put right: by the program that
//! watches over the server, by the next installation, or before the mode is changed.
//!
//! At every moment, the task of the user starts a version that is complete. That is why the program is replaced in one
//! step, and why nothing else moves.

use std::any::Any;
use std::fmt::Display;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::admin::{self, Elevated};
use crate::config::Token;
use crate::consent::{self, Choice, Seal};
use crate::mode::Mode;
use crate::platform::FileId;
use crate::strings::Strings;
use crate::{Error, ErrorKind, Result, files, secrets, update};

pub const PROGRAM: &str = "zerzura.exe";

/// How long the user has to answer a [`Pick`].
pub const TIME_TO_PICK: Duration = Duration::from_secs(300);

/// How long a program that was asked to end gets for it, and how long until all are gone. A server ends its work first,
/// lets go of keys and the mouse, and finishes the files it writes, which takes 5 seconds at most.
const TO_END: Duration = Duration::from_secs(7);
const TO_BE_GONE: Duration = Duration::from_secs(12);
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Settings that only older versions had.
const OUTDATED: [&str; 5] = ["chrome", "chromeArgs", "chromeProfile", "downloadDir", "updateTask"];

pub type Settings = Map<String, Value>;

pub fn parse_settings(text: &str) -> std::result::Result<Settings, serde_json::Error> {
    serde_json::from_str(text.trim_start_matches('\u{feff}'))
}

pub fn read_settings(file: &Path) -> Result<Settings> {
    let wrong = |e: &dyn Display| Error::new(ErrorKind::Invalid, format!("Could not read {}: {e}.", file.display()));
    parse_settings(&std::fs::read_to_string(file).map_err(|e| wrong(&e))?).map_err(|e| wrong(&e))
}

/// What is installed, where, and under which name the system knows it.
#[derive(Debug, Clone)]
pub struct Setup {
    pub root: PathBuf,
    /// The same folder after all links, because that is where the system says its programs lie.
    real: PathBuf,
    pub name: String,
    pub version: String,
    /// How long a server that was just started gets to answer.
    pub patience: Duration,
    /// Where only administrators can change something. See [`admin`].
    pub closed: Option<PathBuf>,
}

impl Setup {
    pub fn new(root: PathBuf, name: &str, version: &str) -> Self {
        let patience = Duration::from_secs(20);
        Self { real: files::real_place(&root), root, name: name.into(), version: version.into(), patience, closed: None }
    }
    pub fn app(&self) -> PathBuf {
        self.root.join("app")
    }
    pub fn program(&self) -> PathBuf {
        self.app().join(PROGRAM)
    }
    pub fn settings(&self) -> PathBuf {
        self.root.join("config.json")
    }
    /// Where an update waits, out of reach of everybody else, until it has installed itself.
    pub fn update(&self) -> PathBuf {
        self.root.join("update")
    }
    /// The version that is about to be installed. The program that puts the old one back lies there too, because one
    /// that runs cannot be replaced.
    pub fn new_program(&self) -> PathBuf {
        self.new_app().join(PROGRAM)
    }
    fn new_app(&self) -> PathBuf {
        self.root.join("app-new")
    }
    fn old_program(&self) -> PathBuf {
        self.old_app().join(PROGRAM)
    }
    fn old_app(&self) -> PathBuf {
        self.root.join("app-old")
    }
    /// Exists only while an installation is not finished.
    fn before(&self) -> PathBuf {
        self.root.join("before.sealed")
    }
    /// What started the first version, and the task that updated it.
    fn launcher(&self) -> PathBuf {
        self.root.join("run.vbs")
    }
    fn update_task(&self) -> String {
        format!("{} Update", self.name)
    }

    /// Whether a running program belongs to this installation. Its name says nothing: what counts is where it lies.
    fn owns(&self, process: &Process) -> bool {
        let lies_in = |path: &str, name: &str| [&self.root, &self.real].iter().any(|root| lies_in(path, &root.join(name)));
        if ["app", "app-old", "app-new", "update"].iter().any(|name| lies_in(&process.program, name)) || self.has_rights(process) {
            return true;
        }
        // The first version was a script, run by programs that belong to others.
        let program = plain(&process.program);
        let runs_scripts = ["wscript.exe", "node.exe", "powershell.exe"].contains(&program.rsplit('/').next().unwrap_or_default());
        let is_ours = |arg: &String| plain(arg) == plain(&self.launcher().display().to_string()) || lies_in(arg, "app");
        runs_scripts && process.args.iter().skip(1).any(is_ours)
    }

    fn task(&self, user: &str) -> String {
        Self::starts(user, &self.program().display().to_string(), &format!("keep --config \"{}\"", self.settings().display()))
    }

    /// The task of the first version.
    fn first_task(&self, user: &str) -> String {
        Self::starts(user, "wscript.exe", &format!("\"{}\"", self.launcher().display()))
    }

    /// Starts when the user signs in, with their usual rights, for as long as they stay.
    fn starts(user: &str, program: &str, arguments: &str) -> String {
        Self::definition(user, program, arguments, false)
    }

    /// As administrator, it only starts when it is asked to.
    pub(crate) fn definition(user: &str, program: &str, arguments: &str, as_administrator: bool) -> String {
        let [user, program, arguments] = [user, program, arguments].map(escaped);
        let (about, triggers, rights) = if as_administrator {
            ("Lets Zerzura work with administrator rights, as you allowed.", String::new(), "HighestAvailable")
        } else {
            let sign_in = format!("<LogonTrigger><Enabled>true</Enabled><UserId>{user}</UserId></LogonTrigger>");
            ("Starts Zerzura when you sign in.", sign_in, "LeastPrivilege")
        };
        format!(
            r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>{about}</Description></RegistrationInfo>
  <Triggers>{triggers}</Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>{rights}</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <AllowHardTerminate>true</AllowHardTerminate>
    <StartWhenAvailable>true</StartWhenAvailable>
    <RunOnlyIfNetworkAvailable>false</RunOnlyIfNetworkAvailable>
    <IdleSettings><StopOnIdleEnd>false</StopOnIdleEnd><RestartOnIdle>false</RestartOnIdle></IdleSettings>
    <AllowStartOnDemand>true</AllowStartOnDemand>
    <Enabled>true</Enabled>
    <Hidden>false</Hidden>
    <RunOnlyIfIdle>false</RunOnlyIfIdle>
    <WakeToRun>false</WakeToRun>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>5</Priority>
  </Settings>
  <Actions Context="Author"><Exec><Command>{program}</Command><Arguments>{arguments}</Arguments></Exec></Actions>
</Task>"#
        )
    }
}

fn escaped(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

/// A path as Windows compares it: capitals make no difference, nor which way the slashes lean.
fn plain(path: &str) -> String {
    path.strip_prefix(r"\\?\").unwrap_or(path).replace('\\', "/").to_lowercase()
}

pub(crate) fn lies_in(path: &str, folder: &Path) -> bool {
    plain(path).strip_prefix(&plain(&folder.display().to_string())).is_some_and(|rest| rest.starts_with('/'))
}

/// What the user asked for on the command line. The rest stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Wishes {
    /// Where newer versions appear.
    pub source: Option<PathBuf>,
    /// The folder this program came from, when newer versions appear there. It only counts when the settings name none:
    /// no program that is started somewhere else may change where updates come from.
    pub beside: Option<PathBuf>,
    pub token_file: Option<PathBuf>,
    pub log_file: Option<PathBuf>,
    pub host: Option<String>,
    pub port: Option<u16>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Process {
    pub pid: u32,
    /// The full path of its file.
    pub program: String,
    /// The first one is the program again.
    pub args: Vec<String>,
}

/// A question in a window of the system itself, for when no assistant can reach the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub title: &'static str,
    pub text: String,
    /// What can be chosen, and a line about it. The first one is what Enter takes. Without any, it only tells something.
    pub choices: Vec<(&'static str, &'static str)>,
    pub warning: bool,
}

/// How the system lists what is installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub version: String,
    pub program: PathBuf,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reply {
    /// Nothing listens there.
    Nobody,
    /// What a server said to a request without a key.
    Status(u16),
    /// Something listens, but it is no web server.
    Strange,
}

/// What installing needs from the system. Every step can fail.
pub trait System: Seal {
    /// Keeps other installations out until [`System::let_go`] or the end of this program. Until then, a server that
    /// was ended does not come back either.
    fn hold(&self) -> Result<()>;
    fn let_go(&self);

    fn read(&self, file: &Path) -> io::Result<String>;
    /// The whole contents or none of them, also when the power fails. Makes the folder when it is missing.
    fn write(&self, file: &Path, contents: &[u8]) -> io::Result<()>;
    fn exists(&self, path: &Path) -> bool;
    /// Tells one file from all others, whatever it is called.
    fn file_id(&self, path: &Path) -> io::Result<FileId>;
    /// Moves a file, and in the same step replaces the one that is there.
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// A file, or a folder with everything in it. Fine when there is none.
    fn remove(&self, path: &Path) -> io::Result<()>;
    /// Removes a folder, unless there is still something in it.
    fn remove_empty(&self, folder: &Path) -> io::Result<()>;
    /// Removes what lies next to this file.
    fn remove_others(&self, file: &Path) -> io::Result<()>;
    /// Copies a program, or without one the program that is running now. Only returns once the copy is safe on the disk.
    fn copy(&self, from: Option<&Path>, to: &Path) -> io::Result<()>;

    /// The definition of a task, when there is one.
    fn task(&self, name: &str) -> Result<Option<String>>;
    /// Replaces the task that has this name.
    fn set_task(&self, name: &str, definition: &str) -> Result<()>;
    /// Fine when there is none.
    fn remove_task(&self, name: &str) -> Result<()>;
    fn start_task(&self, name: &str) -> Result<()>;

    /// All running programs that can be looked at, without this one.
    fn processes(&self) -> Result<Vec<Process>>;
    /// Asks a server to finish what it is doing and end. `false` when it cannot be asked.
    fn ask_to_end(&self, pid: u32) -> bool;
    fn end(&self, pid: u32) -> Result<()>;
    /// Tells the program that watches over the server not to wait any longer before it starts it again.
    fn wake(&self, pid: u32);

    /// Where this program listens.
    fn ports(&self, pid: u32) -> Result<Vec<(String, u16)>>;
    /// Listens there until the result is dropped, so no other server can. The message says who or what is in the way.
    fn take_port(&self, host: &str, port: u16) -> Result<Box<dyn Any>>;
    fn ask_server(&self, host: &str, port: u16) -> Reply;

    /// `None` when the window was closed, or not answered in [`TIME_TO_PICK`].
    fn pick(&self, pick: &Pick) -> Option<usize>;
    /// The language of the user, such as `id`.
    fn language(&self) -> String;
    fn show_in_apps(&self, entry: &Entry) -> Result<()>;
    /// The version that is shown there.
    fn shown_version(&self, name: &str) -> Option<String>;
    /// Fine when it is not there.
    fn hide_from_apps(&self, name: &str) -> Result<()>;
    fn sleep(&self, time: Duration);

    // The rest is only for administrator rights, which a system without them does not need. See [`admin`].

    /// What counts as the mode right now.
    fn choice(&self, _settings: &Path) -> Choice {
        Choice::Safe
    }
    fn is_administrator(&self) -> bool {
        false
    }
    /// Whether the user can give these rights to a program.
    fn can_be_administrator(&self) -> bool {
        false
    }
    fn hold_program(&self, _program: Which) -> io::Result<Held> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Like [`System::copy`], for exactly this one.
    fn copy_held(&self, _program: &Held, _to: &Path) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
    /// Lets Windows ask the user whether exactly this one gets these rights. Returns when it has ended.
    fn elevate(&self, _program: &Held, _command: &str) -> Result<Elevated> {
        Err(no_rights())
    }
    /// Who owns this and who may do what with it. See [`admin::is_closed`].
    fn rights(&self, _path: &Path) -> Result<String> {
        Err(no_rights())
    }
    fn task_rights(&self, _name: &str) -> Result<String> {
        Err(no_rights())
    }
    /// A new folder that everybody can read and only administrators can change, with all that comes into it.
    fn make_closed_folder(&self, _folder: &Path) -> Result<()> {
        Err(no_rights())
    }
    /// A new task that this user can start and only administrators can change.
    fn set_closed_task(&self, _name: &str, _definition: &str) -> Result<()> {
        Err(no_rights())
    }
}

/// A program to hold.
#[derive(Debug, Clone, Copy)]
pub enum Which<'a> {
    /// The one that is running now, wherever its file was moved to.
    Running,
    At(&'a Path),
    /// One that only administrators can change. They still can, because it is going to take itself away.
    Closed(&'a Path),
}

/// A program that nobody can change, move or replace until this is dropped.
pub struct Held {
    pub sha256: String,
    /// The open file. A name can lead to another file at any time, and this cannot.
    pub file: Box<dyn Any>,
}

fn no_rights() -> Error {
    Error::new(ErrorKind::Unsupported, "There are no administrator rights here.")
}

/// What was there before, to put it back.
#[derive(Serialize, Deserialize)]
struct Before {
    app: bool,
    program: bool,
    settings: Option<String>,
    /// Whether there was a task. What it starts is not written down: nobody may choose that by changing this note.
    task: bool,
    /// The settings that the installation wrote. Any others are from the user, who changed them since.
    written: Option<String>,
}

/// What became of an installation that broke off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finished {
    /// There was none.
    Nothing,
    /// What is in place answers, so it stays.
    Kept,
    /// The version before is back in its place.
    WentBack { answers: bool },
}

/// What came of a question that is only asked while the server is off.
#[derive(Debug)]
pub struct Changed<T> {
    /// `None` when the user left it as it was.
    pub to: Option<T>,
    /// Why the server does not run again. The choice counts all the same, as soon as it does.
    pub not_back: Option<Error>,
}

/// Returns what did not work afterwards, while the new version is running all the same.
pub fn install(system: &dyn System, setup: &Setup, wishes: &Wishes) -> Result<Vec<String>> {
    let mut notes = held(system, || Work { system, setup }.install(wishes))?;
    notes.extend(admin::follow(system, setup));
    Ok(notes)
}

/// The key stays, and the settings apart from the mode. Returns what did not work besides.
pub fn uninstall(system: &dyn System, setup: &Setup) -> Result<Vec<String>> {
    held(system, || Work { system, setup }.uninstall())
}

/// Asks the user for the mode.
pub fn change_mode(system: &dyn System, setup: &Setup) -> Result<Changed<Mode>> {
    set_mode(system, setup, |work, settings| work.ask_for_mode(settings))
}

/// Changes to the mode that was picked already. Still asks the user before Bypass, because every program can ask for this.
pub fn switch_mode(system: &dyn System, setup: &Setup, wanted: Mode) -> Result<Changed<Mode>> {
    set_mode(system, setup, |work, settings| if wanted == Mode::Safe { Some(Mode::Safe) } else { work.ask_about_bypass(settings) })
}

fn set_mode(system: &dyn System, setup: &Setup, choose: impl Fn(&Work, &Settings) -> Option<Mode>) -> Result<Changed<Mode>> {
    let work = Work { system, setup };
    let mut left = None;
    let mut changed = work.change(|work, mut settings| {
        let mode = choose(work, &settings);
        mode.map_or(Ok(()), |mode| work.save_mode(&mut settings, mode))?;
        if mode == Some(Mode::Safe) {
            // While nobody else can start the copy with administrator rights, which would take itself away at the same time.
            left = work.clear_away().err();
        }
        Ok(mode)
    })?;
    changed.not_back = changed.not_back.or(left);
    Ok(changed)
}

/// Asks the user whether Zerzura may keep the secrets in this folder from now on, or none anymore. Returns the files that
/// should have been deleted afterwards, but are still there.
pub fn choose_secrets(system: &dyn System, setup: &Setup, folder: Option<&Path>) -> Result<Changed<Vec<PathBuf>>> {
    let work = Work { system, setup };
    work.must_be_installed()?;
    // What is wrong with the folder is told before anything stops.
    if let Some(folder) = folder {
        secrets::find(folder, &|path| system.file_id(path))?;
    }
    work.change(|work, settings| work.choose_secrets(&settings, folder))
}

/// Whether an installation broke off, and whether there is a version to go back to.
pub fn is_unfinished(system: &dyn System, setup: &Setup) -> Option<bool> {
    let before = Work { system, setup }.before().ok()??;
    Some(before.task)
}

/// Ends an installation that broke off when the installed version answers. `false` when it does not yet.
pub fn confirm(system: &dyn System, setup: &Setup) -> Result<bool> {
    let work = Work { system, setup };
    if !work.settings().is_ok_and(|settings| work.answers(&settings)) {
        return Ok(false);
    }
    held(system, || {
        if work.before()?.is_some() {
            work.forget_before()?;
            work.tidy();
        }
        Ok(true)
    })
}

/// Puts right what an installation left that broke off.
pub fn finish(system: &dyn System, setup: &Setup) -> Result<Finished> {
    held(system, || Work { system, setup }.finish_last())
}

fn held<T>(system: &dyn System, work: impl FnOnce() -> Result<T>) -> Result<T> {
    system.hold()?;
    let result = work();
    system.let_go();
    result
}

pub(crate) fn failed(what: impl Display, path: &Path, error: &io::Error) -> Error {
    Error::new(ErrorKind::Failed, format!("{what} {}: {error}.", path.display()))
}

pub(crate) fn text<'a>(settings: &'a Settings, name: &str) -> Option<&'a str> {
    settings.get(name).and_then(Value::as_str).filter(|text| !text.is_empty())
}

fn as_text(settings: &Settings) -> Result<String> {
    serde_json::to_string_pretty(settings).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))
}

fn mode_name(mode: Mode) -> &'static str {
    if mode == Mode::Bypass { "bypass" } else { "safe" }
}

/// Where the server of these settings listens. What is missing is what [`crate::config::Config`] takes for it.
pub(crate) fn address(settings: &Settings) -> (String, u16) {
    let port = settings.get("port").and_then(Value::as_u64).and_then(|port| port.try_into().ok());
    (text(settings, "host").unwrap_or("127.0.0.1").into(), port.unwrap_or(8791))
}

pub(crate) struct Work<'a> {
    pub(crate) system: &'a dyn System,
    pub(crate) setup: &'a Setup,
}

impl Work<'_> {
    pub(crate) fn write(&self, file: &Path, contents: &[u8]) -> Result<()> {
        self.system.write(file, contents).map_err(|e| failed("Could not write", file, &e))
    }

    pub(crate) fn remove(&self, path: &Path) -> Result<()> {
        self.system.remove(path).map_err(|e| failed("Could not remove", path, &e))
    }

    fn rename(&self, from: &Path, to: &Path) -> Result<()> {
        self.system.rename(from, to).map_err(|e| failed("Could not move", from, &e))
    }

    fn read(&self, file: &Path) -> Result<Option<String>> {
        match self.system.read(file) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(failed("Could not read", file, &e)),
        }
    }

    pub(crate) fn settings(&self) -> Result<Settings> {
        let file = self.setup.settings();
        let Some(text) = self.read(&file)? else { return Ok(Settings::new()) };
        parse_settings(&text).map_err(|e| {
            let message = format!("{} is damaged: {e}. Repair it, or remove it to start with new settings.", file.display());
            Error::new(ErrorKind::Invalid, message)
        })
    }

    pub(crate) fn write_settings(&self, settings: &Settings) -> Result<()> {
        self.write(&self.setup.settings(), as_text(settings)?.as_bytes())
    }

    /// The number goes first: without it, the file is worth nothing.
    fn forget_consent(&self) -> Result<()> {
        let settings = self.setup.settings();
        consent::forget(&settings, self.system)?;
        self.remove(&consent::file(&settings))
    }

    /// The same way.
    fn forget_secrets(&self) -> Result<()> {
        let settings = self.setup.settings();
        secrets::forget(&settings, self.system)?;
        self.remove(&secrets::new_file(&settings)).and(self.remove(&secrets::file(&settings)))
    }

    /// The task is made anew each time, for this user and with their usual rights.
    fn set_task(&self, is_first_version: bool) -> Result<()> {
        let user = self.system.user()?;
        let task = if is_first_version { self.setup.first_task(&user) } else { self.setup.task(&user) };
        self.system.set_task(&self.setup.name, &task)
    }

    /// The addresses of these programs. An assistant can change the one in the settings while the server runs, so that
    /// one says little.
    fn addresses(&self, which: impl Fn(&Process) -> bool) -> Result<Vec<(String, u16)>> {
        let mut all = Vec::new();
        for process in self.ours(which)? {
            all.extend(self.system.ports(process.pid)?);
        }
        Ok(all)
    }

    /// While these are held, no other server can answer for the user, neither where the server was nor where it will be.
    fn hold_ports(&self, used: &[(String, u16)], settings: &Settings) -> Result<Vec<Box<dyn Any>>> {
        let (mut held, mut ports) = (Vec::new(), Vec::new());
        for (host, port) in used.iter().cloned().chain([address(settings)]) {
            if !ports.contains(&port) {
                held.push(self.system.take_port(&host, port)?);
                ports.push(port);
            }
        }
        Ok(held)
    }

    /// A note that cannot be opened is not from an installation of this user, and nothing is done because of it.
    fn before(&self) -> Result<Option<Before>> {
        let Some(sealed) = self.read(&self.setup.before())? else { return Ok(None) };
        let bytes = sealed.as_bytes().chunks(2).map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok());
        let text = bytes.collect::<Option<Vec<u8>>>().and_then(|bytes| self.system.open(&bytes));
        Ok(text.and_then(|text| serde_json::from_str(&text).ok()))
    }

    /// The note is sealed, because settings are taken from it without a question.
    fn write_before(&self, before: &Before) -> Result<()> {
        let text = serde_json::to_string(before).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))?;
        self.write(&self.setup.before(), hex(&self.system.seal(&text)?).as_bytes())
    }

    /// Without the note of what was before, there is no way back anymore.
    fn forget_before(&self) -> Result<()> {
        self.remove(&self.setup.before())
    }

    fn install(&self, wishes: &Wishes) -> Result<Vec<String>> {
        self.finish_last()?;
        // The running version is left alone until everything is ready.
        let ready = self.prepare(wishes).and_then(|settings| Ok((settings, self.remember()?)));
        let (settings, mut before) = ready.map_err(|e| {
            let _ = self.system.remove(&self.setup.new_app());
            Error::new(e.kind, format!("{} Nothing was changed.", e.message))
        })?;
        match self.replace(settings, &mut before).and_then(|()| self.forget_before()) {
            Ok(()) => Ok(self.tidy()),
            Err(e) => Err(self.go_back(&before, &e)),
        }
    }

    /// Puts right what an installation left that broke off, for example because the power failed.
    fn finish_last(&self) -> Result<Finished> {
        let Some(before) = self.before()? else { return Ok(Finished::Nothing) };
        let settings = self.settings().unwrap_or_default();
        // It may have been started just now.
        let mut answers = false;
        self.patiently(|| {
            answers = self.answers(&settings);
            answers || self.ours(|_| true).is_ok_and(|ours| ours.is_empty())
        });
        if answers {
            self.forget_before()?;
            for left in [self.setup.old_app(), self.setup.new_app()] {
                let _ = self.system.remove(&left);
            }
            return Ok(Finished::Kept);
        }
        self.restore(&before).map(|answers| Finished::WentBack { answers }).map_err(|e| {
            Error::new(e.kind, format!("The last installation broke off, and what was there before could not be put back: {}", e.message))
        })
    }

    fn prepare(&self, wishes: &Wishes) -> Result<Settings> {
        let (system, setup) = (self.system, self.setup);
        let mut settings = self.settings()?;
        if settings.contains_key("updateTask") {
            // The first version was a script, and no program ever appears where that came from.
            settings.remove("source");
        }
        settings.retain(|name, _| !OUTDATED.contains(&name.as_str()));
        let path = |path: &Path| Value::from(path.display().to_string());
        for (name, first) in [
            ("host", "127.0.0.1".into()),
            ("port", 8791.into()),
            ("tokenFile", path(&setup.root.join("token"))),
            ("logFile", path(&setup.root.join("actions.jsonl"))),
            ("language", system.language().into()),
        ] {
            settings.entry(name).or_insert(first);
        }
        let wished = [
            ("source", wishes.source.as_deref().map(path)),
            ("tokenFile", wishes.token_file.as_deref().map(path)),
            ("logFile", wishes.log_file.as_deref().map(path)),
            ("host", wishes.host.as_deref().map(Value::from)),
            ("port", wishes.port.map(Value::from)),
        ];
        settings.extend(wished.into_iter().filter_map(|(name, value)| Some((name.to_owned(), value?))));
        if let (None, Some(beside)) = (text(&settings, "source"), &wishes.beside) {
            settings.insert("source".into(), path(beside));
        }

        let token = PathBuf::from(text(&settings, "tokenFile").unwrap_or_default());
        match self.read(&token)? {
            Some(key) => {
                Token::new(key.trim_start_matches('\u{feff}'))
                    .map_err(|e| Error::new(e.kind, format!("{}: {}", token.display(), e.message)))?;
            }
            None if wishes.token_file.is_some() => {
                return Err(Error::new(ErrorKind::NotFound, format!("The key file {} does not exist.", token.display())));
            }
            None => self.write(&token, new_key()?.as_bytes())?,
        }

        for left in [setup.new_app(), setup.old_app()] {
            self.remove(&left)?;
        }
        self.copy(None, &setup.new_program())?;
        Ok(settings)
    }

    pub(crate) fn copy(&self, from: Option<&Path>, to: &Path) -> Result<()> {
        self.system.copy(from, to).map_err(|e| failed("Could not copy the program to", to, &e))
    }

    fn remember(&self) -> Result<Before> {
        let (system, setup) = (self.system, self.setup);
        let before = Before {
            app: system.exists(&setup.app()),
            program: system.exists(&setup.program()),
            settings: self.read(&setup.settings())?,
            task: system.task(&setup.name)?.is_some(),
            written: None,
        };
        if before.program {
            self.copy(Some(&setup.program()), &setup.old_program())?;
        }
        self.write_before(&before)?;
        Ok(before)
    }

    fn replace(&self, mut settings: Settings, before: &mut Before) -> Result<()> {
        let (system, setup) = (self.system, self.setup);
        let used = self.addresses(|_| true)?;
        self.stop(|_| true)?;
        // The user is asked while no assistant can answer: this server is off, and no other one can take its place.
        let ports = self.hold_ports(&used, &settings)?;
        if before.program {
            self.ask_about_older(&settings)?;
        }
        let is_open = settings.get("mode").is_none_or(Value::is_null);
        let mode = is_open.then(|| self.ask_for_mode(&settings).unwrap_or(Mode::Safe));
        if let Some(mode) = mode {
            settings.insert("mode".into(), mode_name(mode).into());
        }
        before.written = Some(as_text(&settings)?);
        self.write_before(before)?;
        match mode {
            Some(mode) => self.save_mode(&mut settings, mode)?,
            None => self.write_settings(&settings)?,
        }
        // While the user was asked, a client may have started `connect` again, and a program that runs cannot be replaced.
        self.stop(|_| true)?;
        self.rename(&setup.new_program(), &setup.program())?;
        self.set_task(false)?;
        drop(ports);
        system.start_task(&setup.name)?;
        self.wait_for_answer(&settings)
    }

    /// An older version may have faults that are known by now, so only the user takes a step back.
    fn ask_about_older(&self, settings: &Settings) -> Result<()> {
        let (system, setup) = (self.system, self.setup);
        let Some(installed) = system.shown_version(&setup.name).filter(|installed| update::is_older(&setup.version, installed)) else {
            return Ok(());
        };
        let strings = Strings::of(text(settings, "language").unwrap_or_default());
        let about = strings.about_older.replace("{installed}", &installed).replace("{version}", &setup.version);
        let choices = vec![(strings.keep_newer, ""), (strings.install_older, "")];
        match system.pick(&Pick { title: strings.older, text: about, choices, warning: true }) {
            Some(1) => Ok(()),
            _ => Err(Error::new(ErrorKind::Denied, format!("Zerzura {installed} is newer than {} and stays.", setup.version))),
        }
    }

    fn ask_for_mode(&self, settings: &Settings) -> Option<Mode> {
        let strings = Strings::of(text(settings, "language").unwrap_or_default());
        let which = Pick {
            title: strings.which_mode,
            text: String::new(),
            choices: vec![(strings.safe, strings.about_safe), (strings.bypass, strings.about_bypass)],
            warning: false,
        };
        if self.system.pick(&which)? == 0 {
            return Some(Mode::Safe);
        }
        self.ask_about_bypass(settings)
    }

    fn ask_about_bypass(&self, settings: &Settings) -> Option<Mode> {
        let strings = Strings::of(text(settings, "language").unwrap_or_default());
        let choices = vec![(strings.keep_safe, ""), (strings.turn_on_bypass, "")];
        let sure = Pick { title: strings.caution, text: strings.sure_about_bypass.into(), choices, warning: true };
        Some(if self.system.pick(&sure)? == 1 { Mode::Bypass } else { Mode::Safe })
    }

    /// The yes to Bypass goes first and comes last, so nothing that breaks off here can leave Bypass on.
    fn save_mode(&self, settings: &mut Settings, mode: Mode) -> Result<()> {
        self.forget_consent()?;
        settings.insert("mode".into(), mode_name(mode).into());
        if mode == Mode::Safe {
            self.forget_wish(settings);
        }
        self.write_settings(settings)?;
        if mode == Mode::Safe {
            return Ok(());
        }
        let file = self.setup.settings();
        self.write(&consent::file(&file), &consent::sealed(&file, self.system)?)
    }

    fn choose_secrets(&self, settings: &Settings, folder: Option<&Path>) -> Result<Option<Vec<PathBuf>>> {
        let strings = Strings::of(text(settings, "language").unwrap_or_default());
        let file = self.setup.settings();
        // The first answer changes nothing, so Enter alone does not either.
        let ask = |title, text, [no, yes]: [&'static str; 2]| {
            let choices = vec![(no, ""), (yes, "")];
            self.system.pick(&Pick { title, text, choices, warning: true }) == Some(1)
        };
        let Some(folder) = folder else {
            if !secrets::are_kept(&file, self.system) {
                // One that is damaged, or a copy from before.
                self.forget_secrets()?;
                return Err(Error::new(ErrorKind::NotFound, "Zerzura keeps no secrets."));
            }
            let yes = ask(strings.stop_secrets, strings.about_stop_secrets.into(), [strings.no, strings.yes]);
            return yes.then(|| self.forget_secrets().map(|()| Vec::new())).transpose();
        };
        // What the user says yes to is what was read here, whatever happens to the files meanwhile.
        let id_of = |path: &Path| self.system.file_id(path);
        let found = secrets::find(folder, &id_of)?;
        let about = strings.about_secrets(&found.folder.display().to_string(), &found.names());
        if !ask(strings.keep_secrets, about, [strings.no, strings.yes]) {
            return Ok(None);
        }
        let mut originals = found.keep(&file, self.system)?;
        let names: Vec<_> = originals.iter().filter_map(|file| Some(file.path.file_name()?.to_string_lossy().into_owned())).collect();
        let have_comments = originals.iter().any(secrets::Original::has_comments);
        if !ask(strings.delete_files, strings.about_files(&names, have_comments), [strings.leave_files, strings.delete_them]) {
            return Ok(Some(Vec::new()));
        }
        originals.retain(|file| !file.delete(&id_of));
        Ok(Some(originals.into_iter().map(|file| file.path).collect()))
    }

    pub(crate) fn must_be_installed(&self) -> Result<()> {
        if self.system.exists(&self.setup.program()) {
            return Ok(());
        }
        Err(Error::new(ErrorKind::NotFound, "Zerzura is not installed. Install it first."))
    }

    /// Asks and saves while the server is off and nobody else can take its place, so no assistant can answer.
    pub(crate) fn change<T>(&self, ask: impl FnOnce(&Self, Settings) -> Result<Option<T>>) -> Result<Changed<T>> {
        let mut stopped = None;
        let chosen = held(self.system, || {
            self.finish_last()?;
            self.must_be_installed()?;
            let settings = self.settings()?;
            stopped = Some(settings.clone());
            let serves =
                |process: &Process| process.args.get(1).is_some_and(|command| command == "serve") || self.setup.has_rights(process);
            let used = self.addresses(serves)?;
            self.stop(serves)?;
            let _ports = self.hold_ports(&used, &settings)?;
            ask(self, settings)
        });
        let Some(settings) = stopped else { return chosen.map(|to| Changed { to, not_back: None }) };
        match (chosen, self.bring_back(&settings).err()) {
            (Ok(to), not_back) => Ok(Changed { to, not_back }),
            (Err(e), None) => Err(Error::new(e.kind, format!("{} Zerzura is running again.", e.message))),
            (Err(e), Some(not_back)) => Err(Error::new(e.kind, format!("{} {}", e.message, not_back.message))),
        }
    }

    /// The program that watches over the server starts it again. Without that one, the task does.
    fn bring_back(&self, settings: &Settings) -> Result<()> {
        let mut problem = None;
        let mut tries = 0;
        let is_back = self.patiently(|| {
            let is_back = self.answers(settings);
            if !is_back && let Ok(ours) = self.ours(|_| true) {
                if ours.is_empty() {
                    problem = self.system.start_task(&self.setup.name).err();
                }
                // Now and then, because the server may fail once more. Each time, the pause after that gets longer.
                if tries % 4 == 0 {
                    ours.iter().for_each(|process| self.system.wake(process.pid));
                }
                tries += 1;
            }
            is_back
        });
        if is_back {
            return Ok(());
        }
        let reason = problem.unwrap_or_else(|| self.no_answer(settings));
        Err(Error::new(reason.kind, format!("{} Sign out and in again to start it.", reason.message)))
    }

    /// Goes on after a problem once the program is gone: the more is removed, the better.
    fn uninstall(&self) -> Result<Vec<String>> {
        let (system, setup) = (self.system, self.setup);
        let tasks = [setup.name.clone(), setup.update_task()];
        let had_task = system.task(&setup.name)?.is_some();
        if let Err(e) = tasks.iter().try_for_each(|name| system.remove_task(name)).and_then(|()| self.stop(|_| true)) {
            // It stays, so it must also start again when the user signs in.
            let back = if had_task { self.set_task(!system.exists(&setup.program())) } else { Ok(()) };
            let and = back.err().map(|e| format!(" It does not start by itself anymore: {}", e.message)).unwrap_or_default();
            return Err(Error::new(e.kind, format!("{}{and}", e.message)));
        }
        // Before the program goes, because nobody takes the yes away afterwards.
        let mode = self.forget_mode();
        let rights = self.clear_away();
        let app = self.remove(&setup.app());
        if app.is_err() && system.exists(&setup.program()) {
            return app.map(|()| Vec::new());
        }
        // Not any sooner, because nobody can give them back when the program stays.
        let secrets = self.forget_secrets();
        let left = [setup.old_app(), setup.new_app(), setup.launcher(), setup.before()].map(|left| self.remove(&left));
        // This program itself may lie there.
        let _ = system.remove(&setup.update());
        let done = std::iter::once(app).chain(left).chain([mode, rights, secrets, system.hide_from_apps(&setup.name)]);
        Ok(done.filter_map(|done| Some(done.err()?.message)).collect())
    }

    /// Whoever installs it again is asked again.
    fn forget_mode(&self) -> Result<()> {
        self.forget_consent()?;
        // Damaged settings have no mode, and are for the user to repair.
        let Ok(mut settings) = self.settings() else { return Ok(()) };
        let had_wish = self.forget_wish(&mut settings);
        if settings.remove("mode").is_some() || had_wish { self.write_settings(&settings) } else { Ok(()) }
    }

    /// The new version answers and stays, so a problem is only told from here on.
    fn tidy(&self) -> Vec<String> {
        let (system, setup) = (self.system, self.setup);
        // A virus scanner may still look at them. The next installation removes what is left.
        for left in [setup.old_app(), setup.new_app()] {
            let _ = system.remove(&left);
        }
        let _ = system.remove_others(&setup.program());
        let entry = Entry { name: setup.name.clone(), version: setup.version.clone(), program: setup.program() };
        let done = [self.remove(&setup.launcher()), system.remove_task(&setup.update_task()), system.show_in_apps(&entry)];
        done.into_iter().filter_map(|done| Some(done.err()?.message)).collect()
    }

    fn go_back(&self, before: &Before, reason: &Error) -> Error {
        let now = match (self.restore(before), before.task) {
            (Ok(true), _) => "The previous version is running again.".into(),
            (Ok(false), true) => "The previous version is back in its place, but it does not answer. Sign out and in again.".into(),
            (Ok(false), false) => "Nothing was installed.".into(),
            (Err(e), _) => format!("What was there before could not be put back: {} Install once more.", e.message),
        };
        Error::new(reason.kind, format!("{} {now}", reason.message))
    }

    /// Puts back what was there, and tells whether it answers. Can be done again when it broke off in the middle, and
    /// goes on after a problem: the more is back, the better.
    fn restore(&self, before: &Before) -> Result<bool> {
        let (system, setup) = (self.system, self.setup);
        let mut problem = None;
        let mut attempt = |result: Result<()>| {
            if let Err(e) = result {
                problem.get_or_insert(e);
            }
        };
        attempt(self.stop(|_| true));
        let is_first_version = !before.program && system.exists(&setup.launcher());
        let had_task = before.task && (before.program || is_first_version);
        let task = if had_task { self.set_task(is_first_version) } else { system.remove_task(&setup.name) };
        // The new version is only taken away once nothing starts it anymore.
        attempt(task.and_then(|()| {
            if !before.app {
                self.remove(&setup.app())
            } else if !before.program {
                self.remove(&setup.program())
            } else if system.exists(&setup.old_program()) {
                self.rename(&setup.old_program(), &setup.program())
            } else {
                Ok(())
            }
        }));
        // What the user changed since then stays.
        let mut settings = self.settings().unwrap_or_default();
        let now = self.read(&setup.settings());
        if now.is_ok_and(|now| now.is_none() || now == before.written) {
            settings = before.settings.as_deref().and_then(|text| parse_settings(text).ok()).unwrap_or_default();
            if settings.get("mode").is_none_or(Value::is_null) {
                // The yes belongs to the settings that are taken back.
                attempt(self.forget_consent());
            }
            attempt(match &before.settings {
                Some(text) => self.write(&setup.settings(), text.as_bytes()),
                None => self.remove(&setup.settings()),
            });
        }
        // Not a problem of putting it back: it may not have worked before either.
        let answers = had_task && system.start_task(&setup.name).is_ok() && self.wait_for_answer(&settings).is_ok();
        if let Some(problem) = problem {
            return Err(problem);
        }
        self.forget_before()?;
        for left in [setup.old_app(), setup.new_app()] {
            let _ = system.remove(&left);
        }
        Ok(answers)
    }

    pub(crate) fn ours(&self, which: impl Fn(&Process) -> bool) -> Result<Vec<Process>> {
        let mut all = self.system.processes()?;
        all.retain(|process| self.setup.owns(process) && which(process));
        Ok(all)
    }

    /// Ends what belongs to this installation. Whatever is started again meanwhile is ended too.
    fn stop(&self, which: impl Fn(&Process) -> bool) -> Result<()> {
        let mut waited = Duration::ZERO;
        let mut asked = Vec::new();
        let mut problem = None;
        loop {
            let left = self.ours(&which)?;
            if left.is_empty() {
                return Ok(());
            }
            if waited >= TO_BE_GONE {
                let still = left.iter().map(|process| process.program.as_str()).collect::<Vec<_>>().join(", ");
                let has_rights = left.iter().any(|process| self.setup.has_rights(process)) && !self.system.is_administrator();
                let advice = if has_rights { " Do this again as administrator, or restart Windows first." } else { "" };
                let why = problem.map(|e: Error| format!(" {}", e.message)).unwrap_or_default() + advice;
                return Err(Error::new(ErrorKind::Failed, format!("This is still running and could not be ended: {still}.{why}")));
            }
            for process in left {
                // A server that is asked lets go of the keys and the mouse first. One that has only just started may not listen
                // yet, and is asked again.
                let is_ending = if asked.contains(&process.pid) {
                    waited < TO_END
                } else {
                    let is_asked = self.system.ask_to_end(process.pid);
                    asked.extend(is_asked.then_some(process.pid));
                    is_asked
                };
                if !is_ending {
                    problem = self.system.end(process.pid).err().or(problem);
                }
            }
            self.system.sleep(LOOK_AGAIN);
            waited += LOOK_AGAIN;
        }
    }

    /// Looks again and again until it is there or [`Setup::patience`] is over.
    pub(crate) fn patiently(&self, mut is_there: impl FnMut() -> bool) -> bool {
        let pause = Duration::from_millis(250);
        let times = self.setup.patience.as_millis() / pause.as_millis();
        (0..=times).any(|time| {
            if time > 0 {
                self.system.sleep(pause);
            }
            is_there()
        })
    }

    /// A healthy server turns away a request without a key.
    fn answers(&self, settings: &Settings) -> bool {
        let (host, port) = address(settings);
        self.system.ask_server(&host, port) == Reply::Status(401)
    }

    fn no_answer(&self, settings: &Settings) -> Error {
        let log = text(settings, "logFile").map(|file| format!(" {file} may say why.")).unwrap_or_default();
        Error::new(ErrorKind::Failed, format!("Zerzura was started but does not answer.{log}"))
    }

    fn wait_for_answer(&self, settings: &Settings) -> Result<()> {
        if self.patiently(|| self.answers(settings)) { Ok(()) } else { Err(self.no_answer(settings)) }
    }
}

pub(crate) fn new_key() -> Result<String> {
    let mut random = [0u8; 32];
    getrandom::fill(&mut random).map_err(|e| Error::new(ErrorKind::Failed, format!("No random numbers from the system: {e}.")))?;
    Ok(hex(&random))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Asks the server at this address something without a key. `127.0.0.1` stands for a server that listens everywhere.
pub fn ask_server(host: &str, port: u16) -> Reply {
    const TIME: Duration = Duration::from_secs(3);
    // Windows tries for two seconds when nobody listens.
    const TO_CONNECT: Duration = Duration::from_millis(300);
    let host = match host.parse() {
        Ok(IpAddr::V4(all)) if all.is_unspecified() => Ipv4Addr::LOCALHOST.to_string(),
        Ok(IpAddr::V6(all)) if all.is_unspecified() => Ipv6Addr::LOCALHOST.to_string(),
        _ => host.to_owned(),
    };
    let addresses = (host.as_str(), port).to_socket_addrs().into_iter().flatten();
    let Some(mut stream) = addresses.into_iter().find_map(|address| TcpStream::connect_timeout(&address, TO_CONNECT).ok()) else {
        return Reply::Nobody;
    };
    let mut start = [0; 12];
    let request =
        "POST /mcp HTTP/1.1\r\nhost: localhost\r\nconnection: close\r\ncontent-type: application/json\r\ncontent-length: 2\r\n\r\n{}";
    let answered = stream
        .set_read_timeout(Some(TIME))
        .and_then(|()| stream.set_write_timeout(Some(TIME)))
        .and_then(|()| stream.write_all(request.as_bytes()))
        .and_then(|()| stream.read_exact(&mut start));
    let status = std::str::from_utf8(&start).ok().and_then(|start| start.strip_prefix("HTTP/1.")?.get(2..5)?.parse().ok());
    answered.ok().and(status).map_or(Reply::Strange, Reply::Status)
}

/// How long to wait before a server that ended by itself is started again: longer each time, unless it ran well.
pub struct Restarts {
    pause: Duration,
}

impl Default for Restarts {
    fn default() -> Self {
        Self { pause: Self::FIRST }
    }
}

impl Restarts {
    const FIRST: Duration = Duration::from_secs(5);
    const LONGEST: Duration = Duration::from_secs(300);
    /// After this long, it was no trouble with starting.
    const WELL: Duration = Duration::from_secs(600);

    pub fn after(&mut self, ran: Duration) -> Duration {
        if ran >= Self::WELL {
            self.pause = Self::FIRST;
        }
        let pause = self.pause;
        self.pause = (pause * 2).min(Self::LONGEST);
        pause
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, VecDeque};
    use std::rc::Rc;

    use serde_json::json;

    use super::*;
    use crate::consent::PretendSeal;

    const SEAL: PretendSeal = PretendSeal("S-1-5-21-7");
    const KEY: &str = "not_a_real_token_only_for_this_test_1234";

    /// A computer with files, tasks and programs, on which any step can fail.
    #[derive(Clone, Default)]
    pub(crate) struct Inside {
        pub(crate) files: BTreeMap<PathBuf, Vec<u8>>,
        pub(crate) tasks: BTreeMap<String, String>,
        running: Vec<Process>,
        apps: BTreeMap<String, String>,
        numbers: BTreeMap<String, String>,
        /// What the program that is running now consists of.
        pub(crate) me: String,
        /// It has administrator rights, or the user can give them to it.
        pub(crate) is_administrator: bool,
        pub(crate) can_be_administrator: bool,
        /// How the user answers Windows, and what they were asked about.
        pub(crate) declines: bool,
        pub(crate) elevated: Vec<PathBuf>,
        /// What nobody can move or remove for as long as the other part is there.
        holds: Vec<(PathBuf, std::rc::Weak<()>)>,
        /// What everybody can change, although it should be closed.
        pub(crate) open: Option<PathBuf>,
        /// The copy with administrator rights ends at once.
        pub(crate) refuses: bool,
        /// Or it does not listen yet when it is first asked to end.
        pub(crate) is_slow_to_listen: bool,
        /// When it takes itself away, its folder is still there for a moment after its task.
        pub(crate) leaves_slowly: bool,
        is_leaving: bool,
        /// Windows does not tell about the task with administrator rights.
        pub(crate) hides_tasks: bool,
        /// Somebody replaces the program while Windows asks the user.
        pub(crate) is_swapped: bool,
        /// What was copied is not what arrives.
        pub(crate) copies_another: bool,
        /// The program that got the rights is done, but nobody hears of it.
        pub(crate) is_cut_off: bool,
        /// Answers for the user, and how often they were asked.
        pub(crate) picks: VecDeque<Option<usize>>,
        pub(crate) picked: Vec<Pick>,
        /// A client starts `connect` again while the user is asked.
        has_client: bool,
        port_taken: bool,
        port_held: Rc<Cell<bool>>,
        /// The program that watches over the server waits before it starts it again.
        pausing: bool,
        /// Nothing can be asked to end.
        deaf: bool,
        held: bool,
        slept: Duration,
        next_pid: u32,
        pub(crate) steps: Vec<String>,
        pub(crate) fails: Option<usize>,
        /// From this step on, nothing works anymore.
        pub(crate) dies: Option<usize>,
        /// A server ran when the user was asked, or could have been started.
        pub(crate) asked_in_the_open: bool,
    }

    /// An open program, the way the pretend computer has it.
    struct Open {
        /// `None` for the one that is running.
        place: Option<PathBuf>,
        contents: Vec<u8>,
        is_closed: bool,
        _hold: Rc<()>,
    }

    fn open_one(program: &super::Held) -> &Open {
        program.file.downcast_ref().unwrap()
    }

    struct Held(Rc<Cell<bool>>);
    impl Drop for Held {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }

    pub(crate) struct Fake(RefCell<Inside>);

    pub(crate) fn setup() -> Setup {
        Setup::new("/apps/Zerzura".into(), "Zerzura", "3.1.0").closed_in("/programs/Zerzura".into())
    }

    impl Inside {
        fn step(&mut self, name: String) -> std::result::Result<(), String> {
            let number = self.steps.len();
            self.steps.push(name.clone());
            let fails = self.fails == Some(number) || self.dies.is_some_and(|dies| number >= dies);
            if fails { Err(format!("{name} fails for this test")) } else { Ok(()) }
        }
        pub(crate) fn text(&self, file: &Path) -> String {
            self.files.get(file).map(|bytes| String::from_utf8_lossy(bytes).into_owned()).unwrap_or_default()
        }
        pub(crate) fn settings(&self) -> Settings {
            parse_settings(&self.text(&setup().settings())).unwrap_or_default()
        }
        pub(crate) fn has(&self, program: &str, command: &str) -> bool {
            self.running.iter().any(|process| process.program == program && process.args.get(1).is_some_and(|arg| arg == command))
        }
        fn run(&mut self, args: &[&str]) {
            self.next_pid += 1;
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            self.running.push(Process { pid: self.next_pid, program: args[0].clone(), args });
        }
        /// Both versions have a program that starts the server again when it is gone.
        fn revive(&mut self) {
            let setup = setup();
            let program = setup.program().display().to_string();
            let works = self.text(&setup.program()).starts_with("version");
            let is_served = self.has(&program, "serve") || self.serves_as_administrator();
            if self.has(&program, "keep") && !self.held && !self.pausing && !is_served && works {
                assert!(!self.port_held.get(), "the port is still held");
                let closed = setup.closed_program().unwrap();
                if self.files.contains_key(&closed) && (!self.wants_rights() || self.text(&closed) == self.text(&setup.program())) {
                    self.start(&setup.admin_task());
                }
                if !self.serves_as_administrator() {
                    self.run(&[&program, "serve"]);
                }
            }
            let script = setup.app().join("server.mjs");
            if self.has("/windows/wscript.exe", "/apps/Zerzura/run.vbs")
                && !self.has("/node/node.exe", "/apps/Zerzura/app/server.mjs")
                && self.files.contains_key(&script)
            {
                self.run(&["/node/node.exe", "/apps/Zerzura/app/server.mjs"]);
            }
        }
        /// What the settings and the file next to them say, as [`admin::is_wanted`] reads it.
        pub(crate) fn wants_rights(&self) -> bool {
            admin::is_wished(&self.settings()) && self.choice() == Choice::Bypass
        }
        fn choice(&self) -> Choice {
            let file = setup().settings();
            let number = self.numbers.get(&file.display().to_string().to_lowercase());
            let expected = number.map(|number| format!("bypass\nS-1-5-21-7\n{}\n{number}", file.display().to_string().to_lowercase()));
            let agreed = self.files.get(&consent::file(&file)).and_then(|sealed| SEAL.open(sealed));
            match self.settings().get("mode").and_then(Value::as_str) {
                Some("bypass") if agreed.is_some() && agreed == expected => Choice::Bypass,
                Some("bypass") => Choice::Unapproved,
                _ => Choice::Safe,
            }
        }
        pub(crate) fn serves_as_administrator(&self) -> bool {
            self.has(&setup().closed_program().unwrap().display().to_string(), "serve")
        }
        fn is_agreed(&self) -> bool {
            let settings = self.settings();
            let key = self.text(Path::new(text(&settings, "tokenFile").unwrap()));
            self.text(&setup().agreed().unwrap()).contains(&admin::terms(&settings, &key).unwrap())
        }
        /// The copy with administrator rights serves when it is wanted, and takes itself away when nobody wants it.
        fn start_as_administrator(&mut self) {
            let program = setup().closed_program().unwrap();
            if !self.files.contains_key(&program) || self.refuses || self.serves_as_administrator() {
                return;
            }
            if self.wants_rights() {
                if !self.port_held.get() && self.is_agreed() {
                    self.run(&[&program.display().to_string(), "serve"]);
                }
            } else if !admin::is_wished(&self.settings()) {
                self.tasks.remove(&setup().admin_task());
                self.is_leaving = true;
                if !self.leaves_slowly {
                    self.leave();
                }
            }
        }
        /// The task goes first, and the folder a moment later.
        fn leave(&mut self) {
            if std::mem::take(&mut self.is_leaving) {
                self.files.retain(|file, _| !admin::OURS.iter().any(|ours| file.starts_with(Path::new("/programs/Zerzura").join(ours))));
            }
        }
        fn start(&mut self, task: &str) {
            let definition = self.tasks.get(task).cloned().unwrap_or_default();
            if definition.contains("HighestAvailable") {
                return self.start_as_administrator();
            }
            let program = setup().program().display().to_string();
            if definition.contains("run.vbs") {
                self.run(&["/windows/wscript.exe", "/apps/Zerzura/run.vbs"]);
                self.revive();
            } else if definition.contains(&program) && self.files.contains_key(&setup().program()) {
                self.run(&[&program, "keep"]);
                // It only waits for others when a server ends.
                let held = std::mem::take(&mut self.held);
                self.revive();
                self.held = held;
            }
        }
        /// The version that would answer now.
        fn answers(&self) -> Option<String> {
            let setup = setup();
            let program = setup.program();
            let is_set = parse_settings(&self.text(&setup.settings())).is_ok_and(|all| {
                let token = PathBuf::from(text(&all, "tokenFile").unwrap_or_default());
                self.files.contains_key(&token)
            });
            if !is_set {
                None
            } else if self.serves_as_administrator() {
                Some(self.text(&setup.closed_program().unwrap()))
            } else if self.has(&program.display().to_string(), "serve") {
                Some(self.text(&program))
            } else {
                self.has("/node/node.exe", "/apps/Zerzura/app/server.mjs").then(|| self.text(&setup.app().join("server.mjs")))
            }
        }
        fn put(&mut self, file: &str, text: &str) {
            self.files.insert(PathBuf::from("/apps/Zerzura").join(file), text.into());
        }
    }

    impl Fake {
        /// A computer that never had Zerzura.
        fn bare() -> Self {
            let mut inside = Inside { me: "version 3.1.0".into(), picks: [Some(0)].into(), ..Inside::default() };
            inside.files.insert("/mine/notes.txt".into(), "mine".into());
            // None of these belong to Zerzura, whatever they are called.
            inside.run(&["/mine/zerzura.exe", "serve"]);
            inside.run(&["/apps/Zerzura Notes/app/zerzura.exe", "serve"]);
            inside.run(&["/windows/notepad.exe", "/apps/Zerzura/app/config.txt"]);
            inside.run(&["/node/node.exe", "/work/server.mjs"]);
            Self(RefCell::new(inside))
        }

        /// With the first version, a script.
        fn with_script() -> Self {
            let fake = Self::bare();
            fake.change(|inside| {
                let settings = json!({
                    "port": 9000, "tokenFile": "/keys/token", "logFile": "/logs/a.jsonl", "mine": [1], "updateTask": "Zerzura Update", "chrome": "x",
                    "source": "/work/scripts/zerzura",
                });
                inside.files.insert("/keys/token".into(), KEY.into());
                inside.put("config.json", &format!("\u{feff}{settings}"));
                inside.put("app/server.mjs", "version 2.0.0");
                inside.put("app/node_modules/agent.exe", "agent");
                inside.put("run.vbs", "script");
                inside.tasks.insert("Zerzura".into(), "<Task>wscript run.vbs</Task>".into());
                inside.tasks.insert("Zerzura Update".into(), "<Task>powershell</Task>".into());
                inside.start("Zerzura");
            });
            fake
        }

        /// With this program, one version older.
        pub(crate) fn with_program(mode: &str) -> Self {
            let fake = Self::bare();
            fake.change(|inside| {
                inside.files.insert("/keys/token".into(), KEY.into());
                inside.put("config.json", &json!({ "port": 9000, "tokenFile": "/keys/token", "mine": [1], "mode": mode }).to_string());
                inside.put("app/zerzura.exe", "version 3.0.0");
                inside.tasks.insert("Zerzura".into(), setup().task("S-1-5-21-7"));
                inside.apps.insert("Zerzura".into(), "3.0.0".into());
                inside.start("Zerzura");
            });
            let sealed = consent::sealed(&setup().settings(), &fake).unwrap();
            fake.change(|inside| {
                inside.files.insert(consent::file(&setup().settings()), sealed);
                inside.steps.clear();
            });
            fake
        }

        pub(crate) fn change<T>(&self, change: impl FnOnce(&mut Inside) -> T) -> T {
            change(&mut self.0.borrow_mut())
        }
        fn step(&self, name: impl Display) -> Result<()> {
            self.change(|inside| inside.step(name.to_string())).map_err(|text| Error::new(ErrorKind::Failed, format!("{text}.")))
        }
        /// Whether nobody holds a program there.
        fn is_free(&self, path: &Path) -> io::Result<()> {
            let is_held = |inside: &mut Inside| inside.holds.iter().any(|(place, hold)| place.starts_with(path) && hold.strong_count() > 0);
            if self.change(is_held) { Err(io::ErrorKind::ResourceBusy.into()) } else { Ok(()) }
        }
        fn io(&self, name: &str, path: &Path) -> io::Result<()> {
            self.change(|inside| inside.step(format!("{name} {}", path.display()))).map_err(io::Error::other)
        }
        pub(crate) fn answers(&self) -> Option<String> {
            self.change(|inside| inside.answers())
        }
        /// The power fails, and later the user signs in again. This is what the program does then that watches over the
        /// server, when it finds that an installation broke off.
        /// Tells whether there was one.
        pub(crate) fn reboot(&self) -> bool {
            let broke_off = self.exists(&setup().before());
            self.change(|inside| {
                inside.running.clear();
                (inside.fails, inside.dies, inside.held) = (None, None, false);
                inside.start("Zerzura");
            });
            let watches = self.change(|inside| inside.has(&setup().program().display().to_string(), "keep"));
            if watches && !confirm(self, &setup()).unwrap() && is_unfinished(self, &setup()) == Some(true) {
                assert_eq!(finish(self, &setup()).unwrap(), Finished::WentBack { answers: true });
            }
            broke_off
        }
        /// They end by themselves, and are started again.
        pub(crate) fn end_servers(&self) {
            self.change(|inside| {
                inside.running.retain(|process| !process.program.ends_with("rzura/app/zerzura.exe") || process.args[1] != "serve");
                inside.revive();
            });
        }
        pub(crate) fn heal(&self) {
            self.change(|inside| (inside.fails, inside.dies) = (None, None));
        }
        pub(crate) fn install(&self) -> Result<Vec<String>> {
            install(self, &setup(), &Wishes::default())
        }
        fn mode(&self) -> Option<String> {
            self.change(|inside| inside.settings().get("mode").and_then(Value::as_str).map(str::to_owned))
        }
        /// Whether the file of the yes is there and fits.
        fn agreed(&self) -> bool {
            let sealed = self.change(|inside| inside.files.get(&consent::file(&setup().settings())).cloned());
            consent::fits(&sealed.unwrap_or_default(), &setup().settings(), self)
        }

        /// After a power cut, the user has a version that answers when there was one before, without doing anything. Once a program has seen
        /// it answer that knows about installations, nothing is left of the one that broke off.
        fn restart(&self, had_one: bool, when: &str) {
            let broke_off = self.reboot();
            let setup = setup();
            let answers = self.answers();
            assert!(!had_one || answers.is_some(), "{when}");
            self.change(|inside| {
                assert!(answers.is_none_or(|version| version.starts_with("version")), "{when}");
                if broke_off && inside.has(&setup.program().display().to_string(), "serve") {
                    for left in [setup.before(), setup.old_app(), setup.new_app()] {
                        assert!(!inside.files.keys().any(|file| file.starts_with(&left)), "{when}: {left:?}");
                    }
                }
            });
        }

        /// The new version runs, and nothing is left of an older one or of an installation.
        fn assert_clean(&self, when: &str) {
            let setup = setup();
            assert_eq!(self.answers().as_deref(), Some("version 3.1.0"), "{when}");
            self.change(|inside| {
                let root: Vec<String> =
                    inside.files.keys().filter_map(|file| Some(file.strip_prefix(&setup.root).ok()?.display().to_string())).collect();
                let known = ["app/zerzura.exe", "bypass.sealed", "config.json", "token"];
                assert!(root.iter().all(|file| known.contains(&file.as_str())), "{when}: {root:?}");
                assert_eq!(inside.tasks.keys().collect::<Vec<_>>(), ["Zerzura"], "{when}");
                assert_eq!(inside.apps.get("Zerzura").map(String::as_str), Some("3.1.0"), "{when}");
                assert!(!inside.held, "{when}");
                for program in ["/mine/zerzura.exe", "/apps/Zerzura Notes/app/zerzura.exe", "/windows/notepad.exe"] {
                    assert!(inside.steps.iter().all(|step| !step.contains(program)), "{when}: {program}");
                }
                assert_eq!(inside.text(Path::new("/mine/notes.txt")), "mine", "{when}");
            });
        }
    }

    impl Seal for Fake {
        fn seal(&self, text: &str) -> Result<Vec<u8>> {
            self.step("seal")?;
            SEAL.seal(text)
        }
        fn open(&self, sealed: &[u8]) -> Option<String> {
            SEAL.open(sealed)
        }
        fn user(&self) -> Result<String> {
            self.step("user")?;
            SEAL.user()
        }
        fn number(&self, settings: &str) -> Option<String> {
            self.change(|inside| inside.numbers.get(settings).cloned())
        }
        fn set_number(&self, settings: &str, number: Option<&str>) -> Result<()> {
            self.step("set the number")?;
            self.change(|inside| match number {
                Some(number) => inside.numbers.insert(settings.into(), number.into()),
                None => inside.numbers.remove(settings),
            });
            Ok(())
        }
    }

    impl System for Fake {
        fn hold(&self) -> Result<()> {
            self.step("hold")?;
            self.change(|inside| inside.held = true);
            Ok(())
        }
        fn let_go(&self) {
            self.change(|inside| {
                inside.held = false;
                inside.revive();
            });
        }
        fn read(&self, file: &Path) -> io::Result<String> {
            self.io("read", file)?;
            self.change(|inside| inside.files.contains_key(file).then(|| inside.text(file))).ok_or(io::ErrorKind::NotFound.into())
        }
        fn write(&self, file: &Path, contents: &[u8]) -> io::Result<()> {
            self.io("write", file)?;
            self.change(|inside| inside.files.insert(file.into(), contents.into()));
            Ok(())
        }
        fn exists(&self, path: &Path) -> bool {
            self.change(|inside| inside.files.keys().any(|file| file.starts_with(path)))
        }
        fn file_id(&self, _path: &Path) -> io::Result<FileId> {
            Err(io::ErrorKind::Unsupported.into())
        }
        fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
            self.io("rename", from)?;
            self.is_free(from).and(self.is_free(to))?;
            self.change(|inside| {
                assert!(!inside.running.iter().any(|process| Path::new(&process.program) == to), "{to:?} runs");
                let contents = inside.files.remove(from).unwrap_or_else(|| panic!("{from:?} does not exist"));
                inside.files.insert(to.into(), contents);
            });
            Ok(())
        }
        fn remove(&self, path: &Path) -> io::Result<()> {
            self.io("remove", path)?;
            assert!(!path.starts_with("/programs") || self.is_administrator(), "nobody else can do that");
            self.is_free(path)?;
            self.change(|inside| inside.files.retain(|file, _| !file.starts_with(path)));
            Ok(())
        }
        fn remove_empty(&self, folder: &Path) -> io::Result<()> {
            assert!(!folder.starts_with("/programs") || self.is_administrator(), "nobody else can do that");
            self.io("remove the empty", folder)
        }
        fn remove_others(&self, file: &Path) -> io::Result<()> {
            self.io("remove others than", file)?;
            self.change(|inside| inside.files.retain(|other, _| other == file || !other.starts_with(file.parent().unwrap())));
            Ok(())
        }
        fn copy(&self, from: Option<&Path>, to: &Path) -> io::Result<()> {
            self.io("copy to", to)?;
            self.change(|inside| {
                let contents = from.map_or_else(|| inside.me.clone().into(), |from| inside.files[from].clone());
                inside.files.insert(to.into(), contents);
            });
            Ok(())
        }
        fn task(&self, name: &str) -> Result<Option<String>> {
            self.step("look at the task")?;
            if self.change(|inside| inside.hides_tasks) && name == setup().admin_task() {
                return Err(no_rights());
            }
            Ok(self.change(|inside| inside.tasks.get(name).cloned()))
        }
        fn set_task(&self, name: &str, definition: &str) -> Result<()> {
            self.step("set the task")?;
            self.change(|inside| inside.tasks.insert(name.into(), definition.into()));
            Ok(())
        }
        fn remove_task(&self, name: &str) -> Result<()> {
            self.step("remove the task")?;
            self.change(|inside| inside.tasks.remove(name));
            Ok(())
        }
        fn start_task(&self, name: &str) -> Result<()> {
            self.step("start the task")?;
            if !self.change(|inside| inside.tasks.contains_key(name)) {
                return Err(Error::new(ErrorKind::NotFound, "There is no such task."));
            }
            self.change(|inside| inside.start(name));
            Ok(())
        }
        fn processes(&self) -> Result<Vec<Process>> {
            self.step("look at the programs")?;
            Ok(self.change(|inside| {
                inside.revive();
                inside.running.clone()
            }))
        }
        fn ask_to_end(&self, pid: u32) -> bool {
            self.change(|inside| {
                if inside.serves_as_administrator() && std::mem::take(&mut inside.is_slow_to_listen) {
                    return false;
                }
                let asked = !inside.deaf && inside.running.iter().any(|process| process.pid == pid && process.program.ends_with(PROGRAM));
                inside.running.retain(|process| !asked || process.pid != pid);
                asked
            })
        }
        fn end(&self, pid: u32) -> Result<()> {
            let program =
                self.change(|inside| inside.running.iter().find(|process| process.pid == pid).map(|process| process.program.clone()));
            let program = program.unwrap_or_default();
            self.step(format!("end {program}"))?;
            if program.starts_with("/programs") && !self.is_administrator() {
                return Err(no_rights());
            }
            self.change(|inside| inside.running.retain(|process| process.pid != pid));
            Ok(())
        }
        fn wake(&self, _pid: u32) {
            self.change(|inside| {
                inside.pausing = false;
                inside.revive();
            });
        }
        fn ports(&self, _pid: u32) -> Result<Vec<(String, u16)>> {
            self.step("look at the ports")?;
            Ok(Vec::new())
        }
        fn take_port(&self, _host: &str, port: u16) -> Result<Box<dyn Any>> {
            self.step("take the port")?;
            assert_eq!(self.answers(), None, "the old server is still there");
            let (taken, held) = self.change(|inside| (inside.port_taken, inside.port_held.clone()));
            if taken {
                return Err(Error::new(ErrorKind::Failed, format!("Port {port} is in use.")));
            }
            assert!(!held.replace(true), "it is held already");
            Ok(Box::new(Held(held)))
        }
        fn ask_server(&self, _host: &str, _port: u16) -> Reply {
            let dead = self.step("ask the server").is_err();
            if !dead && self.answers().is_some() { Reply::Status(401) } else { Reply::Nobody }
        }
        fn pick(&self, pick: &Pick) -> Option<usize> {
            let answered = self.answers().is_some();
            self.change(|inside| {
                inside.asked_in_the_open |= answered || !inside.held || !inside.port_held.get();
                inside.picked.push(pick.clone());
                if inside.has_client {
                    inside.run(&[&setup().program().display().to_string(), "connect"]);
                }
                inside.picks.pop_front().flatten()
            })
        }
        fn language(&self) -> String {
            "id".into()
        }
        fn show_in_apps(&self, entry: &Entry) -> Result<()> {
            self.step("show in the apps")?;
            self.change(|inside| inside.apps.insert(entry.name.clone(), entry.version.clone()));
            Ok(())
        }
        fn shown_version(&self, name: &str) -> Option<String> {
            self.change(|inside| inside.apps.get(name).cloned())
        }
        fn hide_from_apps(&self, name: &str) -> Result<()> {
            self.step("hide from the apps")?;
            self.change(|inside| inside.apps.remove(name));
            Ok(())
        }
        fn sleep(&self, time: Duration) {
            self.change(|inside| {
                inside.slept += time;
                inside.leave();
            });
        }

        fn choice(&self, _settings: &Path) -> Choice {
            self.change(|inside| inside.choice())
        }
        fn is_administrator(&self) -> bool {
            self.change(|inside| inside.is_administrator)
        }
        fn can_be_administrator(&self) -> bool {
            self.change(|inside| inside.can_be_administrator)
        }
        fn hold_program(&self, program: Which) -> io::Result<super::Held> {
            let (place, is_closed) = match program {
                Which::Running => (None, false),
                Which::At(place) => (Some(place), false),
                Which::Closed(place) => (Some(place), true),
            };
            self.io("hold", place.unwrap_or(Path::new("this program")))?;
            Ok(self.change(|inside| {
                let hold = Rc::new(());
                if let Some(place) = place.filter(|_| !is_closed) {
                    inside.holds.push((place.into(), Rc::downgrade(&hold)));
                }
                let contents = place.map_or_else(|| inside.me.clone().into(), |place| inside.files[place].clone());
                let sha256 = String::from_utf8(contents.clone()).unwrap();
                super::Held { sha256, file: Box::new(Open { place: place.map(Path::to_path_buf), contents, is_closed, _hold: hold }) }
            }))
        }
        fn copy_held(&self, program: &super::Held, to: &Path) -> io::Result<()> {
            self.io("copy to", to)?;
            self.change(|inside| {
                let mut contents = open_one(program).contents.clone();
                if inside.copies_another {
                    contents.push(b'!');
                }
                inside.files.insert(to.into(), contents);
            });
            Ok(())
        }
        fn elevate(&self, program: &super::Held, command: &str) -> Result<Elevated> {
            self.step("ask for administrator rights")?;
            let open = open_one(program);
            let program = open.place.as_deref().expect("it has a place");
            let near = self.change(|inside| inside.files.keys().filter(|file| file.starts_with(program.parent().unwrap())).count());
            assert_eq!(near, 1, "something else lies next to it");
            let answer = self.change(|inside| {
                assert_eq!(inside.files[program], open.contents, "it is another one");
                let can_only_be_changed_by_administrators = program.starts_with("/programs") && inside.open.is_none();
                assert!(!open.is_closed || can_only_be_changed_by_administrators, "others could replace {}", program.display());
                inside.elevated.push(program.into());
                if inside.is_swapped {
                    inside.files.insert(program.into(), "something else".into());
                }
                inside.declines
            });
            if answer {
                return Ok(Elevated::Declined);
            }
            let me = self.change(|inside| {
                inside.is_administrator = true;
                let me = inside.text(program);
                std::mem::replace(&mut inside.me, me)
            });
            let done = match command.split_once(' ') {
                Some((admin::PLACE, both)) => {
                    let (sha256, terms) = both.rsplit_once(' ').unwrap();
                    admin::place(self, &setup(), sha256, terms)
                }
                _ => admin::clear(self, &setup()),
            };
            let is_cut_off = self.change(|inside| {
                (inside.is_administrator, inside.me) = (false, me);
                inside.is_cut_off
            });
            if is_cut_off {
                return Err(no_rights());
            }
            Ok(if done.is_ok() { Elevated::Done } else { Elevated::Failed })
        }
        fn rights(&self, path: &Path) -> Result<String> {
            self.step(format!("look at who can change {}", path.display()))?;
            let is_open = self.change(|inside| inside.open.as_deref() == Some(path));
            Ok(format!("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;{};;;BU)", if is_open { "0x1301bf" } else { "0x1200a9" }))
        }
        fn task_rights(&self, name: &str) -> Result<String> {
            self.rights(Path::new(name))
        }
        fn make_closed_folder(&self, folder: &Path) -> Result<()> {
            assert!(self.is_administrator(), "nobody else can do that");
            self.step(format!("make {}", folder.display()))?;
            self.change(|inside| inside.open.take_if(|open| open == folder));
            Ok(())
        }
        fn set_closed_task(&self, name: &str, definition: &str) -> Result<()> {
            assert!(self.is_administrator() && definition.contains("HighestAvailable"));
            self.step("set the closed task")?;
            let old = self.change(|inside| inside.tasks.insert(name.into(), definition.into()));
            assert!(old.is_none(), "it would keep its owner");
            Ok(())
        }
    }

    /// What a computer had before, and its name.
    type Start = (&'static str, fn() -> Fake);

    const STARTS: [Start; 4] = [
        ("nothing", Fake::bare),
        ("the script", Fake::with_script),
        ("an older version in Safe", || Fake::with_program("safe")),
        ("an older version in Bypass", || Fake::with_program("bypass")),
    ];

    #[test]
    fn it_installs_over_everything_that_was_there() {
        for (name, start) in STARTS {
            let fake = start();
            assert_eq!(fake.install().unwrap(), [""; 0], "{name}");
            fake.assert_clean(name);
            assert_eq!(fake.install().unwrap(), [""; 0], "{name}, again");
            fake.assert_clean(name);
        }
    }

    #[test]
    fn a_first_installation_makes_a_key_and_settings() {
        let fake = Fake::bare();
        fake.install().unwrap();
        fake.change(|inside| {
            let key = inside.text(Path::new("/apps/Zerzura/token"));
            assert!(key.len() == 64 && key.bytes().all(|byte| byte.is_ascii_hexdigit()), "{key}");
            let written = inside.text(&setup().settings());
            assert!(written.starts_with('{'), "no mark at the start");
            let settings = inside.settings();
            assert_eq!(address(&settings), ("127.0.0.1".into(), 8791));
            assert_eq!((settings["language"].as_str(), settings["mode"].as_str()), (Some("id"), Some("safe")));
            assert!(!settings.contains_key("source"));
        });
        let keys: Vec<String> = (0..2).map(|_| new_key().unwrap()).collect();
        assert_ne!(keys[0], keys[1]);
    }

    #[test]
    fn settings_are_kept_also_those_nobody_knows() {
        let fake = Fake::with_script();
        fake.install().unwrap();
        fake.change(|inside| {
            let expected = json!({
                "port": 9000, "tokenFile": "/keys/token", "logFile": "/logs/a.jsonl", "mine": [1], "host": "127.0.0.1", "language": "id", "mode": "safe",
            });
            assert_eq!(Value::Object(inside.settings()), expected);
            assert_eq!(inside.text(Path::new("/keys/token")), KEY);
        });
    }

    #[test]
    fn wishes_replace_the_settings_and_only_those() {
        let fake = Fake::with_program("safe");
        fake.change(|inside| inside.files.insert("/keys/other".into(), KEY.into()));
        let wishes = Wishes {
            source: Some("/source".into()),
            beside: Some("/beside".into()),
            token_file: Some("/keys/other".into()),
            log_file: Some("/logs/b.jsonl".into()),
            host: Some("0.0.0.0".into()),
            port: Some(9001),
        };
        install(&fake, &setup(), &wishes).unwrap();
        let settings = fake.change(|inside| inside.settings());
        for (name, value) in [("source", "/source"), ("tokenFile", "/keys/other"), ("logFile", "/logs/b.jsonl"), ("host", "0.0.0.0")] {
            assert_eq!(settings[name], value);
        }
        assert_eq!((&settings["port"], &settings["mine"]), (&json!(9001), &json!([1])));
        // The next update passes none of them.
        fake.install().unwrap();
        assert_eq!(fake.change(|inside| inside.settings()), settings);
    }

    #[test]
    fn updates_come_from_where_the_user_said() {
        let beside = |folder: &str| Wishes { beside: Some(folder.into()), ..Wishes::default() };
        let fake = Fake::bare();
        let source = |wishes: &Wishes| {
            install(&fake, &setup(), wishes).unwrap();
            fake.change(|inside| inside.settings()["source"].as_str().map(str::to_owned)).unwrap()
        };
        assert_eq!(source(&beside("/first")), "/first", "the first time, it is the folder it came from");
        assert_eq!(source(&beside("/second")), "/first", "a program from elsewhere does not change it");
        assert_eq!(source(&Wishes { source: Some("/third".into()), ..beside("/second") }), "/third");

        // The first version was a script, and no program appears where it came from.
        for (wishes, source) in [
            (Wishes::default(), None),
            (beside("/second"), Some("/second")),
            (Wishes { source: Some("/third".into()), ..beside("/second") }, Some("/third")),
        ] {
            let fake = Fake::with_script();
            install(&fake, &setup(), &wishes).unwrap();
            assert_eq!(fake.change(|inside| inside.settings().get("source").and_then(Value::as_str).map(str::to_owned)).as_deref(), source);
        }
    }

    #[test]
    fn a_client_that_starts_it_does_not_keep_the_old_version() {
        let fake = Fake::with_program("safe");
        let program = setup().program().display().to_string();
        fake.change(|inside| {
            inside.run(&[&program, "connect"]);
            inside.apps.insert("Zerzura".into(), "3.2.0".into());
            (inside.has_client, inside.picks) = (true, [Some(1)].into());
        });
        fake.install().unwrap();
        fake.assert_clean("with a client");
        assert!(!fake.change(|inside| inside.has(&program, "connect")), "it would still be the old one");
    }

    #[test]
    fn a_new_mode_leaves_clients_connected() {
        let fake = Fake::with_program("bypass");
        let program = setup().program().display().to_string();
        fake.change(|inside| inside.run(&[&program, "connect"]));
        switch_mode(&fake, &setup(), Mode::Safe).unwrap();
        assert_eq!(fake.mode().as_deref(), Some("safe"));
        assert!(fake.change(|inside| inside.has(&program, "connect")));
    }

    #[test]
    fn only_the_user_goes_back_to_an_older_version() {
        for (picks, version) in [(vec![None], "3.2.0"), (vec![Some(0)], "3.2.0"), (vec![Some(1)], "3.1.0")] {
            let fake = Fake::with_program("safe");
            fake.change(|inside| {
                inside.put("app/zerzura.exe", "version 3.2.0");
                inside.apps.insert("Zerzura".into(), "3.2.0".into());
                inside.picks = picks.clone().into();
            });
            let result = fake.install();
            assert_eq!(fake.answers(), Some(format!("version {version}")), "{picks:?}");
            assert_eq!(fake.change(|inside| inside.apps["Zerzura"].clone()), version);
            fake.change(|inside| {
                assert!(!inside.asked_in_the_open);
                assert_eq!(inside.picked.len(), 1);
                assert!(inside.picked[0].text.contains("3.2.0") && inside.picked[0].text.contains("3.1.0"), "{:?}", inside.picked);
            });
            if version == "3.2.0" {
                let error = result.unwrap_err();
                assert_eq!(error.message, "Zerzura 3.2.0 is newer than 3.1.0 and stays. The previous version is running again.");
            }
        }
        let fake = Fake::with_program("safe");
        fake.install().unwrap();
        assert!(fake.change(|inside| inside.picked.is_empty()), "nobody is asked about a newer one");
    }

    #[test]
    fn what_is_wrong_is_found_before_anything_is_touched() {
        let missing = Wishes { token_file: Some("/keys/missing".into()), ..Wishes::default() };
        let damaged: fn(&mut Inside) = |inside| inside.put("config.json", "{\"port\":");
        let short: fn(&mut Inside) = |inside| drop(inside.files.insert("/keys/token".into(), "short".into()));
        for (break_it, wishes, reason) in [
            (damaged, Wishes::default(), "is damaged"),
            (short, Wishes::default(), "32 characters"),
            (|_| (), missing, "/keys/missing does not exist"),
        ] {
            let fake = Fake::with_program("safe");
            fake.change(break_it);
            let before = fake.change(|inside| (inside.files.clone(), inside.running.clone()));
            let error = install(&fake, &setup(), &wishes).unwrap_err();
            assert!(error.message.contains(reason) && error.message.ends_with("Nothing was changed."), "{error}");
            assert_eq!(fake.change(|inside| (inside.files.clone(), inside.running.clone())), before);
        }
    }

    /// Every step fails once, and after every step the power fails once.
    #[test]
    fn whatever_goes_wrong_a_version_runs_and_the_next_installation_works() {
        for (name, start) in STARTS {
            let old = start().answers();
            let count = {
                let fake = start();
                fake.install().unwrap();
                fake.change(|inside| inside.steps.len())
            };
            assert!(count >= 20, "{count}");
            for step in 0..count {
                let fake = start();
                fake.change(|inside| inside.fails = Some(step));
                let result = fake.install();
                let when = format!("{name}, step {step} {}", fake.change(|inside| inside.steps[step].clone()));
                match &result {
                    Ok(_) => assert_eq!(fake.answers().as_deref(), Some("version 3.1.0"), "{when}"),
                    Err(e) => {
                        assert_eq!(fake.answers(), old, "{when}: {e}");
                        let ends = [
                            "Nothing was changed.",
                            "The previous version is running again.",
                            "Nothing was installed.",
                            "fails for this test.",
                        ];
                        assert!(ends.iter().any(|end| e.message.ends_with(end)), "{when}: {e}");
                        let task = fake.change(|inside| inside.tasks.get("Zerzura").cloned());
                        let before = start().change(|inside| inside.tasks.get("Zerzura").cloned());
                        // What was there may be left alone, but it is never taken from the note.
                        let made = if name == "the script" { setup().first_task("S-1-5-21-7") } else { setup().task("S-1-5-21-7") };
                        assert!(task == before || (before.is_some() && task == Some(made)), "{when}: {task:?}");
                        let kept = |fake: &Fake| fake.change(|inside| (inside.text(&setup().settings()), inside.apps.clone()));
                        assert_eq!(kept(&fake), kept(&start()), "{when}");
                    }
                }
                assert!(!fake.change(|inside| inside.held), "{when}");
                fake.heal();
                fake.change(|inside| inside.picks = [Some(0)].into());
                fake.install().unwrap();
                fake.assert_clean(&when);
                assert_eq!(fake.agreed(), name.ends_with("Bypass") || name.ends_with("in Safe"), "{when}");

                let fake = start();
                fake.change(|inside| inside.dies = Some(step));
                let _ = fake.install();
                fake.restart(old.is_some(), &when);
                fake.change(|inside| inside.picks = [Some(0)].into());
                fake.install().unwrap();
                fake.assert_clean(&format!("{when}, power cut"));
                assert_eq!(fake.change(|inside| inside.settings().contains_key("mine")), name != "nothing", "{when}");
            }
        }
    }

    #[test]
    fn the_power_may_also_fail_while_the_old_version_is_put_back() {
        for (name, start) in STARTS {
            let old = start().answers();
            let start = || {
                let fake = start();
                fake.change(|inside| inside.me = "broken".into());
                fake
            };
            let (count, broken_at) = {
                let fake = start();
                fake.install().unwrap_err();
                let steps = fake.change(|inside| inside.steps.clone());
                (steps.len(), steps.iter().position(|step| step == "ask the server").unwrap())
            };
            for step in broken_at..count {
                let fake = start();
                fake.change(|inside| inside.dies = Some(step));
                assert!(fake.install().is_err());
                fake.restart(old.is_some(), &format!("{name}, step {step} of {count}"));
                fake.change(|inside| {
                    inside.me = "version 3.1.0".into();
                    inside.picks = [Some(0)].into();
                });
                fake.install().unwrap();
                fake.assert_clean(&format!("{name}, step {step} of {count}"));
            }
        }
    }

    #[test]
    fn a_new_version_that_does_not_answer_is_taken_back() {
        for (name, start) in STARTS {
            let (fake, old) = (start(), start().answers());
            fake.change(|inside| inside.me = "broken".into());
            let error = fake.install().unwrap_err();
            assert!(error.message.contains("does not answer") && error.message.contains("may say why"), "{name}: {error}");
            assert_eq!(fake.answers(), old, "{name}");
            assert_eq!(fake.change(|inside| inside.tasks.contains_key("Zerzura")), old.is_some(), "{name}: nothing may start it in vain");
        }
    }

    #[test]
    fn a_port_of_another_program_is_left_to_it() {
        let fake = Fake::with_program("safe");
        fake.change(|inside| inside.port_taken = true);
        let error = fake.install().unwrap_err();
        assert_eq!(error.message, "Port 9000 is in use. The previous version is running again.");
        assert_eq!(fake.answers().as_deref(), Some("version 3.0.0"));
    }

    #[test]
    fn what_does_not_end_when_asked_is_ended() {
        let fake = Fake::with_program("safe");
        fake.change(|inside| inside.deaf = true);
        fake.install().unwrap();
        fake.assert_clean("deaf");
        let ended = fake.change(|inside| inside.steps.iter().filter(|step| step.starts_with("end ")).count());
        assert_eq!(ended, 2);
    }

    #[test]
    fn the_mode_is_asked_once_while_no_assistant_can_answer() {
        for (picks, mode, agreed) in [
            (vec![Some(0)], "safe", false),
            (vec![None], "safe", false),
            (vec![Some(1), Some(1)], "bypass", true),
            (vec![Some(1), Some(0)], "safe", false),
            (vec![Some(1), None], "safe", false),
        ] {
            let fake = Fake::with_script();
            fake.change(|inside| inside.picks = picks.clone().into());
            fake.install().unwrap();
            assert_eq!((fake.mode().as_deref(), fake.agreed()), (Some(mode), agreed), "{picks:?}");
            fake.change(|inside| {
                assert!(!inside.asked_in_the_open);
                assert_eq!(inside.picked.len(), picks.len());
                assert!(inside.picked[0].choices[0].0.starts_with("Safe") && inside.picked[0].choices[1].0.contains("Caution!"));
                assert!(inside.picked.iter().skip(1).all(|sure| sure.warning && sure.title == "Caution!"));
            });
            fake.install().unwrap();
            assert_eq!(fake.change(|inside| inside.picked.len()), picks.len(), "never again");
            assert_eq!((fake.mode().as_deref(), fake.agreed()), (Some(mode), agreed), "an update keeps it");
        }
    }

    #[test]
    fn a_word_that_was_typed_into_the_settings_gets_no_yes_from_an_update() {
        let fake = Fake::with_program("bypass");
        fake.change(|inside| inside.files.remove(&consent::file(&setup().settings())));
        fake.install().unwrap();
        assert_eq!((fake.mode().as_deref(), fake.agreed()), (Some("bypass"), false));
    }

    #[test]
    fn the_owner_changes_the_mode_later() {
        let fake = Fake::with_program("safe");
        let change = |picks: &[Option<usize>]| {
            fake.change(|inside| inside.picks = picks.iter().copied().collect());
            let Changed { to: mode, not_back } = change_mode(&fake, &setup()).unwrap();
            assert!(not_back.is_none(), "{not_back:?}");
            assert_eq!(fake.answers().as_deref(), Some("version 3.0.0"), "{picks:?}");
            assert!(!fake.change(|inside| inside.asked_in_the_open), "{picks:?}");
            (mode, fake.mode().unwrap(), fake.agreed())
        };
        assert_eq!(change(&[Some(1), Some(1)]), (Some(Mode::Bypass), "bypass".into(), true));
        assert_eq!(change(&[None]), (None, "bypass".into(), true), "a closed window changes nothing");
        assert_eq!(change(&[Some(1), None]), (None, "bypass".into(), true));
        assert_eq!(change(&[Some(1), Some(0)]), (Some(Mode::Safe), "safe".into(), false));
        assert_eq!(change(&[Some(1), Some(1)]), (Some(Mode::Bypass), "bypass".into(), true));
        assert_eq!(change(&[Some(0)]), (Some(Mode::Safe), "safe".into(), false));
    }

    #[test]
    fn a_mode_that_was_picked_already_asks_only_before_bypass() {
        let fake = Fake::with_program("safe");
        fake.change(|inside| inside.files.remove(&consent::file(&setup().settings())));
        let switch = |wanted, picks: &[Option<usize>]| {
            fake.change(|inside| {
                inside.picks = picks.iter().copied().collect();
                inside.picked.clear();
            });
            let Changed { to, not_back } = switch_mode(&fake, &setup(), wanted).unwrap();
            assert!(not_back.is_none(), "{not_back:?}");
            assert_eq!(fake.answers().as_deref(), Some("version 3.0.0"));
            let asked = fake.change(|inside| inside.picked.iter().map(|pick| pick.title).collect::<Vec<_>>());
            (to, fake.mode().unwrap(), fake.agreed(), asked)
        };
        assert_eq!(switch(Mode::Bypass, &[None]), (None, "safe".into(), false, vec!["Caution!"]));
        assert_eq!(switch(Mode::Bypass, &[Some(0)]), (Some(Mode::Safe), "safe".into(), false, vec!["Caution!"]));
        assert_eq!(switch(Mode::Bypass, &[Some(1)]), (Some(Mode::Bypass), "bypass".into(), true, vec!["Caution!"]));
        assert_eq!(switch(Mode::Safe, &[]), (Some(Mode::Safe), "safe".into(), false, vec![]));
    }

    #[test]
    fn a_change_of_mode_that_breaks_off_never_leaves_bypass_on_by_accident() {
        for (from, picks) in [("safe", [Some(1), Some(1)]), ("bypass", [Some(0), None])] {
            let start = || {
                let fake = Fake::with_program(from);
                fake.change(|inside| {
                    inside.picks = picks.into();
                    if from == "safe" {
                        inside.files.remove(&consent::file(&setup().settings()));
                    }
                });
                fake
            };
            let count = {
                let fake = start();
                change_mode(&fake, &setup()).unwrap();
                fake.change(|inside| inside.steps.len())
            };
            for step in 0..count {
                let fake = start();
                fake.change(|inside| inside.fails = Some(step));
                let result = change_mode(&fake, &setup());
                assert_eq!(fake.answers().as_deref(), Some("version 3.0.0"), "{from}, step {step}: {result:?}");
                let bypass = fake.mode().as_deref() == Some("bypass") && fake.agreed();
                if from == "safe" {
                    assert_eq!(bypass, matches!(result, Ok(Changed { to: Some(Mode::Bypass), .. })), "step {step}");
                } else {
                    assert!(!(bypass && result.is_ok()), "step {step}");
                }

                let fake = start();
                fake.change(|inside| inside.dies = Some(step));
                let _ = change_mode(&fake, &setup());
                fake.reboot();
                assert_eq!(fake.answers().as_deref(), Some("version 3.0.0"), "{from}, step {step}, power cut");
            }
        }
    }

    #[test]
    fn a_mode_that_was_saved_is_told_apart_from_a_server_that_is_not_back() {
        let fake = Fake::with_program("safe");
        let change = |picks: [Option<usize>; 2]| {
            fake.change(|inside| (inside.pausing, inside.picks) = (true, picks.into()));
            change_mode(&fake, &setup()).unwrap()
        };
        let changed = change([Some(1), Some(1)]);
        assert!(changed.not_back.is_none(), "it does not wait any longer: {changed:?}");
        assert_eq!(fake.answers().as_deref(), Some("version 3.0.0"));

        fake.change(|inside| inside.put("app/zerzura.exe", "broken"));
        let changed = change([Some(0), None]);
        assert_eq!((changed.to, fake.mode().as_deref(), fake.agreed()), (Some(Mode::Safe), Some("safe"), false));
        assert!(changed.not_back.unwrap().message.contains("does not answer"));
    }

    #[test]
    fn nobody_is_asked_while_another_server_has_the_port() {
        let fake = Fake::with_program("safe");
        fake.change(|inside| (inside.port_taken, inside.picks) = (true, [Some(1), Some(1)].into()));
        let before = fake.change(|inside| inside.files.clone());
        let error = change_mode(&fake, &setup()).unwrap_err();
        assert_eq!(error.message, "Port 9000 is in use. Zerzura is running again.");
        assert!(fake.change(|inside| inside.picked.is_empty()));
        assert_eq!(fake.change(|inside| inside.files.clone()), before);
    }

    /// The installation waits for an answer when the power fails, and the user goes on with the version they had.
    #[test]
    fn what_the_user_changes_after_an_installation_broke_off_stays() {
        let count = {
            let fake = Fake::with_script();
            fake.install().unwrap();
            fake.change(|inside| inside.steps.iter().position(|step| step == "set the task").unwrap())
        };
        for step in 0..count {
            let fake = Fake::with_script();
            fake.change(|inside| inside.dies = Some(step));
            assert!(fake.install().is_err());
            fake.reboot();
            assert_eq!(fake.answers().as_deref(), Some("version 2.0.0"), "step {step}");
            fake.change(|inside| {
                let mut settings = inside.settings();
                settings.insert("port".into(), 9555.into());
                settings.insert("mode".into(), "safe".into());
                settings.insert("new".into(), 1.into());
                inside.put("config.json", &Value::Object(settings).to_string());
                inside.picks.clear();
            });
            fake.install().unwrap();
            fake.assert_clean(&format!("step {step}"));
            let settings = fake.change(|inside| inside.settings());
            assert_eq!((&settings["port"], &settings["new"]), (&json!(9555), &json!(1)), "step {step}");
        }
    }

    #[test]
    fn the_mode_is_only_changed_once_the_last_installation_is_finished() {
        let count = {
            let fake = Fake::with_program("safe");
            fake.install().unwrap();
            fake.change(|inside| inside.steps.len())
        };
        for step in 0..count {
            let fake = Fake::with_program("safe");
            fake.change(|inside| inside.dies = Some(step));
            let _ = fake.install();
            // It was closed. The computer did not start again since then.
            fake.heal();
            fake.change(|inside| {
                (inside.held, inside.picks) = (false, [Some(1), Some(1)].into());
                inside.start("Zerzura");
            });
            let changed = change_mode(&fake, &setup()).unwrap();
            assert!(changed.not_back.is_none(), "step {step}: {changed:?}");
            fake.change(|inside| inside.picks.clear());
            fake.install().unwrap();
            fake.assert_clean(&format!("step {step}"));
            assert_eq!((fake.mode().as_deref(), fake.agreed()), (Some("bypass"), true), "step {step}: the choice stays");
        }
    }

    #[test]
    fn a_note_from_somebody_else_does_nothing() {
        let fake = Fake::with_program("safe");
        let note = json!({ "app": true, "program": true, "settings": "{}", "task": "<Task>evil</Task>", "written": null }).to_string();
        for note in [note.clone(), hex(note.as_bytes()), "é".into(), String::new()] {
            fake.change(|inside| inside.put("before.sealed", &note));
            assert_eq!(is_unfinished(&fake, &setup()), None);
            assert_eq!(finish(&fake, &setup()).unwrap(), Finished::Nothing);
        }
        fake.install().unwrap();
        fake.assert_clean("a note from somebody else");
    }

    #[test]
    fn the_mode_of_what_is_not_installed_cannot_be_changed() {
        let fake = Fake::bare();
        assert!(change_mode(&fake, &setup()).unwrap_err().message.contains("Install it first"));
        assert!(fake.change(|inside| inside.picked.is_empty()));
    }

    #[test]
    fn removing_leaves_the_settings_and_the_key() {
        for (name, start) in STARTS {
            let fake = start();
            let mut settings = fake.change(|inside| inside.settings());
            settings.remove("mode");
            assert_eq!(uninstall(&fake, &setup()).unwrap(), [""; 0]);
            assert!(!fake.change(|inside| inside.files.contains_key(&consent::file(&setup().settings()))), "{name}: the yes goes with it");
            assert_eq!(fake.answers(), None, "{name}");
            fake.change(|inside| {
                assert!(inside.tasks.is_empty() && inside.apps.is_empty(), "{name}");
                assert_eq!(inside.running.len(), 4, "{name}: only its own programs end");
                assert_eq!(inside.settings(), settings, "{name}");
                assert_eq!(inside.files.contains_key(Path::new("/keys/token")), name != "nothing");
                assert!(!inside.files.keys().any(|file| file.starts_with(setup().app()) || file.ends_with("run.vbs")), "{name}");
            });
            fake.install().unwrap();
            fake.assert_clean(name);
            assert_eq!((fake.change(|inside| inside.picked.len()), fake.agreed()), (1, false), "{name}: the user is asked again");
        }
    }

    #[test]
    fn removing_can_be_done_again_after_every_problem() {
        let count = {
            let fake = Fake::with_script();
            uninstall(&fake, &setup()).unwrap();
            fake.change(|inside| inside.steps.len())
        };
        for step in 0..count {
            let fake = Fake::with_script();
            fake.change(|inside| {
                inside.apps.insert("Zerzura".into(), "2.0.0".into());
                inside.files.insert(secrets::file(&setup().settings()), "kept".into());
                inside.fails = Some(step);
            });
            let result = uninstall(&fake, &setup());
            fake.change(|inside| {
                let stays = inside.files.contains_key(&setup().program());
                assert!(!stays || inside.files.contains_key(&secrets::file(&setup().settings())), "{step}: so do the secrets");
                let is_there = inside.files.keys().any(|file| file.starts_with(setup().app()));
                let is_shown = inside.apps.contains_key("Zerzura");
                assert!(is_there || !is_shown || inside.steps[step].starts_with("hide"), "{step}: what is shown is there");
                let may_be_silent = !inside.steps[step].starts_with("remove") || inside.steps[step].ends_with("update");
                assert!(may_be_silent || result.is_err() || !result.as_ref().unwrap().is_empty(), "{step}");
                let still_runs =
                    inside.steps[step].starts_with("look at the programs") || inside.steps[step].starts_with("remove the task");
                assert!(!still_runs || inside.tasks.contains_key("Zerzura"), "{step}: it starts again at the next sign-in");
            });
            fake.heal();
            uninstall(&fake, &setup()).unwrap();
            assert!(
                fake.change(|inside| inside.tasks.is_empty() && !inside.files.keys().any(|file| file.starts_with(setup().app()))),
                "{step}"
            );
        }
    }

    /// The system tells where a program really lies, also when the folder of the user was moved to another disk.
    #[cfg(unix)]
    #[test]
    fn its_programs_are_known_behind_a_link() {
        let place = std::env::temp_dir().join(format!("zerzura-link-{}", std::process::id()));
        std::fs::create_dir_all(place.join("disk")).unwrap();
        std::os::unix::fs::symlink(place.join("disk"), place.join("user")).unwrap();
        // The folder itself is only made later.
        let setup = Setup::new(place.join("user/Zerzura"), "Zerzura", "1.0.0");
        let real = std::fs::canonicalize(place.join("disk")).unwrap();
        for (folder, ours) in [(place.join("user"), true), (real.clone(), true), (place.join("other"), false)] {
            let program = folder.join("Zerzura/app/zerzura.exe").display().to_string();
            assert_eq!(setup.owns(&Process { pid: 1, args: vec![program.clone()], program }), ours, "{folder:?}");
        }
        std::fs::remove_dir_all(place).unwrap();
    }

    #[test]
    fn only_programs_from_its_own_folder_belong_to_it() {
        let setup = Setup::new(r"C:\Users\a\AppData\Local\Zerzura".into(), "Zerzura", "1.0.0");
        // Folders are joined with the slash of the system the test runs on.
        let owns = |args: &[&str]| {
            setup.owns(&Process { pid: 1, program: args[0].into(), args: args.iter().map(|arg| (*arg).to_owned()).collect() })
        };
        for ours in [
            &[r"C:\Users\a\AppData\Local\Zerzura\app\zerzura.exe", "serve"][..],
            &[r"c:\users\A\appdata\local\ZERZURA\App\Zerzura.exe"],
            &[r"\\?\C:\Users\a\AppData\Local\Zerzura\app-old\zerzura.exe"],
            &[r"C:\Users\a\AppData\Local\Zerzura\update\zerzura.exe", "install"],
            &[r"C:\Users\a\AppData\Local\Zerzura\app\node_modules\agent-desktop\bin\agent-desktop.exe"],
            &[r"C:\Windows\System32\wscript.exe", r"C:\Users\a\AppData\Local\Zerzura\run.vbs"],
            &[r"C:\Program Files\nodejs\node.exe", r"C:\Users\a\AppData\Local\Zerzura\app\src\server.mjs", "--config", "x"],
            &[
                r"C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe",
                "-File",
                r"C:\Users\a\AppData\Local\Zerzura\app\windows\ask.ps1",
            ],
        ] {
            assert!(owns(ours), "{ours:?}");
        }
        for other in [
            &[r"C:\Users\a\Downloads\zerzura.exe", "serve"][..],
            &[r"C:\Users\a\AppData\Local\Zerzura\zerzura.exe"],
            &[r"C:\Users\a\AppData\Local\Zerzura app\zerzura.exe"],
            &[r"C:\Users\a\AppData\Local\Zerzura\apple\zerzura.exe"],
            &[r"C:\Users\b\AppData\Local\Zerzura\app\zerzura.exe"],
            &[r"C:\Windows\notepad.exe", r"C:\Users\a\AppData\Local\Zerzura\app\src\server.mjs"],
            &[r"C:\Program Files\nodejs\node.exe", r"C:\work\server.mjs", r"C:\Users\a\AppData\Local\Zerzura\actions.jsonl"],
            &[r"C:\Windows\System32\wscript.exe", r"C:\Users\a\run.vbs"],
        ] {
            assert!(!owns(other), "{other:?}");
        }
    }

    #[test]
    fn the_task_starts_it_at_sign_in_and_never_ends_it() {
        let setup = Setup::new("/apps/R&D <x>".into(), "Zerzura", "1.0.0");
        let task = setup.task("S-1-5-21-7");
        for part in [
            "<LogonTrigger><Enabled>true</Enabled><UserId>S-1-5-21-7</UserId></LogonTrigger>",
            "<RunLevel>LeastPrivilege</RunLevel>",
            "<MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>",
            "<DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>",
            "<StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>",
            "<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>",
            "<Command>/apps/R&amp;D &lt;x&gt;/app/zerzura.exe</Command>",
            "<Arguments>keep --config &quot;/apps/R&amp;D &lt;x&gt;/config.json&quot;</Arguments>",
        ] {
            assert!(task.contains(part), "{part}");
        }
    }

    #[test]
    fn a_server_that_keeps_ending_is_started_less_and_less_often() {
        let mut restarts = Restarts::default();
        let short = Duration::from_secs(1);
        let pauses: Vec<u64> = (0..9).map(|_| restarts.after(short).as_secs()).collect();
        assert_eq!(pauses, [5, 10, 20, 40, 80, 160, 300, 300, 300]);
        assert_eq!(restarts.after(Duration::from_secs(3600)).as_secs(), 5, "it ran well in between");
        assert_eq!(restarts.after(short).as_secs(), 10);
    }

    #[test]
    fn what_listens_is_told_apart() {
        use std::net::TcpListener;
        let answer = |text: &'static str| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 1000]);
                stream.write_all(text.as_bytes()).unwrap();
            });
            let reply = ask_server("0.0.0.0", port);
            server.join().unwrap();
            (reply, port)
        };
        assert_eq!(answer("HTTP/1.1 401 Unauthorized\r\n\r\n").0, Reply::Status(401));
        assert_eq!(answer("HTTP/1.1 200 OK\r\n\r\n").0, Reply::Status(200));
        let (reply, port) = answer("220 mail ready\r\n");
        assert_eq!((reply, ask_server("127.0.0.1", port)), (Reply::Strange, Reply::Nobody));
        assert_eq!(answer("").0, Reply::Strange);
    }
}
