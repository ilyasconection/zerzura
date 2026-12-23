//! Administrator rights for the assistant, which only the user gives, and only on top of Bypass.
//!
//! The usual installation stays as it is, and the program there still watches over the server. With this permission it
//! lets the Task Scheduler start the server instead: from a copy in a folder that only administrators can change, by a
//! task that only they can change. Whenever that server does not serve, for whatever reason, the usual one does.
//!
//! Nothing here asks Windows to ask less. The user agrees once, in the window of Windows itself.
//!
//! A server with these rights still does nearly everything with the usual rights of the user: see [`as_usual`]. When
//! nobody wants it anymore, it takes itself away.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::config::{self, Config, Token, is_this_computer};
use crate::consent::{Choice, Seal};
use crate::install::{
    Changed, Held, PROGRAM, Pick, Process, Restarts, Settings, Setup, System, Which, Work, address, failed, lies_in, read_settings, text,
};
use crate::mode::Mode;
use crate::platform::Launch;
use crate::strings::Strings;
use crate::{Error, ErrorKind, Result};

/// The commands that the program is started with once Windows let the user agree. The first one goes with the sha256 of
/// the program that they agreed to, and with the [`Agreed::terms`].
pub const PLACE: &str = "admin-place";
pub const CLEAR: &str = "admin-clear";
/// And the one for a helper without these rights, which starts what the server does not start with them.
pub const HELPER: &str = "open";

/// Where [`Agreed`] lies in the closed folder.
const AGREED: &str = "agreed.json";

/// Which recipes the server with these rights saved, see [`crate::recipe::Shelf::sealed_in`].
const SEALED: &str = "sealed-recipes.json";

/// All that is Zerzura's in the closed folder. What the folder is known by comes last, so that nothing is forgotten there
/// when removing it breaks off.
pub(crate) const OURS: [&str; 4] = ["sealed-recipes.new", SEALED, "app", AGREED];

/// The wish in the settings. It counts for nothing without a valid yes to Bypass.
const WISH: &str = "admin";

/// What the user agreed to besides the program. Lies in the closed folder: what the settings say, every program of the user
/// can change, and whoever chooses the key would have the rights.
#[derive(Serialize, Deserialize)]
pub(crate) struct Agreed {
    user: String,
    /// See [`Config::terms`].
    terms: String,
}

/// The same as [`Config::terms`], for settings that are being changed.
pub(crate) fn terms(settings: &Settings, key: &str) -> Result<String> {
    let (host, port) = address(settings);
    let file = PathBuf::from(text(settings, "tokenFile").unwrap_or_default());
    config::terms(&host, port, &file, &Token::new(key.trim_start_matches('\u{feff}'))?)
}

static SWITCH: OnceLock<fn(bool)> = OnceLock::new();

thread_local! {
    static IS_USUAL: Cell<bool> = const { Cell::new(false) };
}

/// For a program with administrator rights. `switch` gives the thread that calls it the usual rights of the user, or
/// takes them away again. It must not return when that fails.
pub fn switch_rights_with(switch: fn(bool)) {
    let _ = SWITCH.set(switch);
}

fn change_to(usual: bool) -> bool {
    let Some(switch) = SWITCH.get() else { return false };
    let before = IS_USUAL.replace(usual);
    if before != usual {
        switch(usual);
    }
    before
}

struct Back(bool);

impl Drop for Back {
    fn drop(&mut self) {
        change_to(self.0);
    }
}

/// Works with the rights that every program of the user has. So a link that one of them put somewhere cannot lead what
/// is written there to a place that only administrators can change, and every new file belongs to the user.
///
/// Changes nothing in a program without administrator rights, just like the two others.
pub fn as_usual<T>(work: impl FnOnce() -> T) -> T {
    let _back = Back(change_to(true));
    work()
}

/// The opposite, for what reaches for the windows and programs of others.
pub fn as_administrator<T>(work: impl FnOnce() -> T) -> T {
    let _back = Back(change_to(false));
    work()
}

/// The first thing that a new thread does: Windows starts each one with all rights of the program.
pub fn usual_from_here_on() {
    change_to(true);
}

pub fn is_usual() -> bool {
    IS_USUAL.get()
}

/// Starts a program with administrator rights. See [`crate::platform::Apps::launch`].
pub type Starter = Box<dyn Fn(&Launch) -> Result<Option<u32>> + Send + Sync>;

/// What only a server has that the user gave administrator rights.
pub struct Given {
    pub starter: Starter,
    /// See [`Setup::sealed_recipes`].
    pub sealed_recipes: PathBuf,
}

/// What a helper without these rights is asked to start: one line, however many lines the arguments have.
pub fn request(launch: &Launch) -> String {
    json!({ "app": launch.app, "args": launch.args, "cwd": launch.cwd }).to_string()
}

pub fn read_request(line: &str) -> Result<Launch> {
    #[derive(Deserialize)]
    struct Request {
        app: String,
        args: Vec<String>,
        cwd: Option<PathBuf>,
    }
    let wrong = |e| Error::new(ErrorKind::Failed, format!("What should be started did not arrive: {e}. Nothing was started."));
    let Request { app, args, cwd } = serde_json::from_str(line).map_err(wrong)?;
    Ok(Launch { app, args, cwd })
}

/// What the helper says about it, in one line too.
pub fn answer(result: &Result<Option<u32>>) -> String {
    match result {
        Ok(pid) => json!({ "pid": pid }),
        Err(e) => json!({ "error": e.kind.code(), "message": e.message }),
    }
    .to_string()
}

/// `None` when this is no answer.
pub fn read_answer(line: &str) -> Option<Result<Option<u32>>> {
    /// All that starting something can end with.
    const KINDS: [ErrorKind; 6] =
        [ErrorKind::NotFound, ErrorKind::Denied, ErrorKind::Unsupported, ErrorKind::Timeout, ErrorKind::Invalid, ErrorKind::Failed];
    let answer: Value = serde_json::from_str(line).ok()?;
    if let Some(code) = answer.get("error") {
        let kind = KINDS.into_iter().find(|kind| code == kind.code()).unwrap_or(ErrorKind::Failed);
        return Some(Err(Error::new(kind, answer.get("message")?.as_str()?)));
    }
    Some(Ok(answer.get("pid")?.as_u64().and_then(|pid| pid.try_into().ok())))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Wanted {
    Yes,
    No,
    /// The settings ask for it, but cannot be read right now, or there is no valid yes to Bypass.
    Unsure,
}

pub(crate) fn is_wished(settings: &Settings) -> bool {
    settings.get(WISH) == Some(&Value::Bool(true)) && settings.get("mode").map(Mode::from_setting) == Some(Mode::Bypass)
}

/// Whether the server of these settings is meant to have administrator rights.
pub fn is_wanted(settings: &Path, seal: &dyn Seal) -> Wanted {
    match read_settings(settings) {
        Ok(all) if !is_wished(&all) => Wanted::No,
        Ok(_) if Choice::read(settings, seal) == Choice::Bypass => Wanted::Yes,
        _ => Wanted::Unsure,
    }
}

/// Whether only administrators can change something. `rights` says who owns it and who may do what, in the language
/// that Windows has for that. What is not understood counts as open.
pub fn is_closed(rights: &str) -> bool {
    owner_and_entries(rights).is_some_and(|(owner, entries)| is_administrator(owner) && entries.into_iter().all(keeps_others_out))
}

fn owner_and_entries(rights: &str) -> Option<(&str, Vec<&str>)> {
    let rest = rights.strip_prefix("O:")?;
    let length = if rest.starts_with("S-") { rest.find(|sign: char| !matches!(sign, 'S' | '-' | '0'..='9'))? } else { 2 };
    let owner = rest.get(..length)?;
    let rest = &rest[length..];
    let list = if rest.starts_with("D:") { rest } else { &rest[rest.find("D:")?..] };
    // Without any entry nobody may do anything, and without a list everybody may do everything.
    if list.contains("NO_ACCESS_CONTROL") {
        return None;
    }
    let mut entries = Vec::new();
    let mut left = list.find('(').map_or("", |start| &list[start..]);
    while !left.is_empty() {
        let end = left.find(')')?;
        entries.push(left.strip_prefix('(')?.get(..end - 1)?);
        left = &left[end + 1..];
    }
    Some((owner, entries))
}

fn is_administrator(who: &str) -> bool {
    /// Windows installs itself under this account.
    const INSTALLER: &str = "S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464";
    ["BA", "SY", "S-1-5-32-544", "S-1-5-18", INSTALLER].contains(&who)
}

fn keeps_others_out(entry: &str) -> bool {
    let parts: Vec<&str> = entry.split(';').collect();
    let [kind, flags, rights, _, _, who] = parts[..] else { return false };
    let is_only_for_what_comes_into_it = flags.as_bytes().chunks(2).any(|flag| flag == b"IO");
    kind == "D" || (kind == "A" && (is_administrator(who) || is_only_for_what_comes_into_it || only_reads(rights)))
}

fn only_reads(rights: &str) -> bool {
    /// To read, to run and to look at, as numbers and as Windows writes them.
    const READS: u32 = 0x8000_0000 | 0x2000_0000 | 0x0012_0000 | 0x80 | 0x20 | 0x8 | 0x1;
    const NAMES: [&[u8]; 9] = [b"GR", b"GX", b"RC", b"FR", b"FX", b"CC", b"SW", b"LO", b"WP"];
    match rights.strip_prefix("0x") {
        Some(number) => u32::from_str_radix(number, 16).is_ok_and(|number| number & !READS == 0),
        None => rights.as_bytes().chunks(2).all(|name| NAMES.contains(&name)),
    }
}

/// How the window of Windows ended that asks for administrator rights.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Elevated {
    Done,
    Declined,
    /// The program has told the user why.
    Failed,
}

/// Asks the user, and then lets the server work with administrator rights.
pub fn turn_on(system: &dyn System, setup: &Setup) -> Result<Changed<()>> {
    Work { system, setup }.turn_on(false)
}

/// Back to the usual installation, with nothing left of the other one.
pub fn turn_off(system: &dyn System, setup: &Setup) -> Result<Changed<()>> {
    Work { system, setup }.turn_off()
}

/// Puts this program where only administrators can change it, with a task that starts it. Needs their rights. When it
/// does not work out, or when this is not the program with this `sha256`, nothing is left there.
pub fn place(system: &dyn System, setup: &Setup, sha256: &str, terms: &str) -> Result<()> {
    Work { system, setup }.place(sha256, terms)
}

/// Takes that away again. Needs the same rights.
pub fn clear(system: &dyn System, setup: &Setup) -> Result<()> {
    Work { system, setup }.clear()
}

/// Whether what [`place`] made is still closed to all others.
pub fn check(system: &dyn System, setup: &Setup) -> Result<()> {
    as_administrator(|| Work { system, setup }.check())
}

/// Comes last before a server with administrator rights serves, with exactly the settings that it is going to use.
pub fn may_serve(system: &dyn System, setup: &Setup, config: &Config) -> Result<()> {
    let refuse = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} So Zerzura does not work with administrator rights.")));
    if config.mode != Mode::Bypass {
        return refuse("There is no valid yes to Bypass.");
    }
    if !is_this_computer(&config.host) {
        return refuse("Other computers can reach the address of this server.");
    }
    if !(Work { system, setup }).agreed_to(&config.terms()?) {
        return refuse(
            "The key, its file or the address is another one than the user agreed to. They can agree again with: zerzura admin on.",
        );
    }
    Ok(())
}

/// Which server is started next: the one with administrator rights, or the usual one.
pub struct Turns {
    is_for_administrator: bool,
    restarts: Restarts,
}

impl Default for Turns {
    fn default() -> Self {
        Self { is_for_administrator: true, restarts: Restarts::default() }
    }
}

impl Turns {
    /// After serving this long, it was no trouble with starting.
    const WELL: Duration = Duration::from_secs(20);

    /// Whether it may be the one with administrator rights. After a turn of the usual one, it always may again.
    pub fn next_may_be_administrator(&mut self) -> bool {
        std::mem::replace(&mut self.is_for_administrator, true)
    }
    /// How long to wait after the one with administrator rights ended. Only `served` counts, which is `None` when it never
    /// got to that: one that waits for something for a long time and gives up leaves the user without any server.
    pub fn administrator_ended(&mut self, served: Option<Duration>) -> Duration {
        let well = served.filter(|served| *served >= Self::WELL);
        self.is_for_administrator = well.is_some();
        well.map_or(Duration::ZERO, |served| self.restarts.after(served))
    }
    pub fn usual_ended(&mut self, ran: Duration) -> Duration {
        self.restarts.after(ran)
    }
}

/// After another version was installed. Returns what the user has to know.
pub(crate) fn follow(system: &dyn System, setup: &Setup) -> Option<String> {
    let work = Work { system, setup };
    let settings = work.settings().ok().filter(is_wished)?;
    // The old yes was for another program. Nobody but the user can tell whether this one deserves it too.
    let problem = match work.turn_on(true) {
        Ok(Changed { to: Some(()), .. }) => return None,
        result => result.err(),
    };
    let left = work.turn_off().err();
    let strings = Strings::of(text(&settings, "language").unwrap_or_default());
    Some(
        [Some(strings.admin_went_off.into()), problem.map(|e| e.message), left.map(|e| e.message)]
            .into_iter()
            .flatten()
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn another_program() -> Error {
    Error::new(ErrorKind::Denied, "Another program took the place of the one that you agreed to, so it gets no administrator rights.")
}

fn open(what: String) -> Result<()> {
    let text = format!("{what} can be changed without administrator rights, so nothing from there may run with them.");
    Err(Error::new(ErrorKind::Denied, text))
}

impl Work<'_> {
    /// With `as_before`, only for the key and the address that the user agreed to the last time. Otherwise they would agree
    /// to others without being told, in a question that only seems to be about another version.
    fn turn_on(&self, as_before: bool) -> Result<Changed<()>> {
        self.must_be_installed()?;
        self.closed()?;
        self.may_turn_on(&self.settings()?)?;
        let changed = self.change(|work, mut settings| {
            // It may have been changed since.
            work.may_turn_on(&settings)?;
            let terms = work.terms(&settings)?;
            if as_before && !work.agreed_to(&terms) {
                let text = "The key, its file or the address is another one than you agreed to.";
                return Err(Error::new(ErrorKind::Denied, text));
            }
            // From before the first question on, so what gets the rights is what the user was asked about.
            let program = work.hold_installed()?;
            if !work.is_sure(&settings) {
                return Ok(None);
            }
            match work.put_in_place(&program, &terms) {
                Ok(Elevated::Done) => {
                    settings.insert(WISH.into(), true.into());
                    work.write_settings(&settings)?;
                    Ok(Some(()))
                }
                Ok(Elevated::Declined) => Ok(None),
                // It may have been cut off when it was nearly done.
                failed => {
                    // Without the wish, what is left takes itself away when the server is back.
                    let _ = if work.forget_wish(&mut settings) { work.write_settings(&settings) } else { Ok(()) };
                    failed.map(|_| None)
                }
            }
        })?;
        let reason = match changed {
            Changed { to: Some(()), not_back: None } if !self.serves_as_administrator() => {
                let log = self.settings().ok().and_then(|settings| Some(format!(" {} may say why.", text(&settings, "logFile")?)));
                format!("The server with administrator rights did not start.{}", log.unwrap_or_default())
            }
            Changed { to: Some(()), not_back: Some(e) } => e.message,
            done => return Ok(done),
        };
        let now = match self.turn_off() {
            Ok(Changed { not_back: None, .. }) => "Zerzura works without them again, as before.".to_owned(),
            Ok(Changed { not_back: Some(e), .. }) | Err(e) => e.message,
        };
        Err(Error::new(ErrorKind::Failed, format!("{reason} {now}")))
    }

    pub(crate) fn turn_off(&self) -> Result<Changed<()>> {
        self.change(|work, mut settings| {
            if work.forget_wish(&mut settings) {
                work.write_settings(&settings)?;
            }
            work.clear_away().map(Some)
        })
    }

    fn closed(&self) -> Result<PathBuf> {
        let missing = || Error::new(ErrorKind::Unsupported, "This copy of Zerzura cannot work with administrator rights.");
        self.setup.closed.clone().ok_or_else(missing)
    }

    fn may_turn_on(&self, settings: &Settings) -> Result<()> {
        let refuse = |kind, text| Err(Error::new(kind, format!("{text} Nothing was changed.")));
        if self.system.choice(&self.setup.settings()) != Choice::Bypass {
            return refuse(ErrorKind::Denied, "Administrator rights only go with Bypass. Choose that first, with: zerzura mode.");
        }
        if !self.system.can_be_administrator() {
            let text = "Windows cannot ask you for administrator rights here: your account has none, User Account Control is off, or this \
                        program was started for another account than the one that is signed in.";
            return refuse(ErrorKind::Unsupported, text);
        }
        if !is_this_computer(&address(settings).0) {
            let text = "Other computers can reach Zerzura at its address, and whoever has the key there would be an administrator here. \
                        Install it with --host 127.0.0.1 first.";
            return refuse(ErrorKind::Denied, text);
        }
        Ok(())
    }

    fn terms(&self, settings: &Settings) -> Result<String> {
        let file = PathBuf::from(text(settings, "tokenFile").unwrap_or_default());
        terms(settings, &self.system.read(&file).map_err(|e| failed("Could not read", &file, &e))?)
    }

    fn agreed(&self) -> Option<Agreed> {
        serde_json::from_str(&self.system.read(&self.setup.agreed()?).ok()?).ok()
    }

    fn agreed_to(&self, terms: &str) -> bool {
        self.agreed().is_some_and(|agreed| agreed.terms == terms && self.system.user().is_ok_and(|user| user == agreed.user))
    }

    /// Whether the closed folder holds what [`place`] made. The user may have put something of their own there, which only
    /// has the same name.
    fn is_placed(&self) -> bool {
        let is_there = |file: Option<PathBuf>| file.is_some_and(|file| self.system.exists(&file));
        is_there(self.setup.closed_program())
            && (is_there(self.setup.agreed()) || matches!(self.system.task(&self.setup.admin_task()), Ok(Some(_))))
    }

    /// The folder and the task are the same for all users of this computer. What another one agreed to is theirs.
    fn is_of_another_user(&self) -> bool {
        self.agreed().is_some_and(|agreed| self.system.user().is_ok_and(|user| user != agreed.user))
    }

    /// Enter alone changes nothing.
    fn is_sure(&self, settings: &Settings) -> bool {
        let strings = Strings::of(text(settings, "language").unwrap_or_default());
        let choices = vec![(strings.keep_usual, ""), (strings.turn_on_admin, "")];
        self.system.pick(&Pick { title: strings.caution, text: strings.sure_about_admin.into(), choices, warning: true }) == Some(1)
    }

    fn hold(&self, program: Which) -> Result<Held> {
        let name = match program {
            Which::Running => Path::new("this program"),
            Which::At(file) | Which::Closed(file) => file,
        };
        self.system.hold_program(program).map_err(|e| failed("Could not hold", name, &e))
    }

    /// The installed program, but only when it is the one that runs now. Another program could have put anything there.
    fn hold_installed(&self) -> Result<Held> {
        let program = self.setup.program();
        let installed = self.hold(Which::At(&program))?;
        if self.hold(Which::Running)?.sha256 != installed.sha256 {
            let text = format!(
                "{} is not the program that runs now, so it cannot get administrator rights. Nothing was changed. Start the installed one, or \
                 install this one first.",
                program.display()
            );
            return Err(Error::new(ErrorKind::Denied, text));
        }
        Ok(installed)
    }

    fn put_in_place(&self, installed: &Held, terms: &str) -> Result<Elevated> {
        if self.system.is_administrator() {
            return self.place(&installed.sha256, terms).map(|()| Elevated::Done);
        }
        self.elevate_installed(installed, &format!("{PLACE} {} {terms}", installed.sha256))
    }

    fn elevate_installed(&self, installed: &Held, command: &str) -> Result<Elevated> {
        let program = self.setup.program();
        // Windows also looks for libraries there.
        self.system.remove_others(&program).map_err(|e| failed("Could not remove what lies next to", &program, &e))?;
        self.system.elevate(installed, command)
    }

    /// The copy in the closed folder is the better one for that, as long as nobody else can have changed it.
    fn elevate_to_clear(&self) -> Result<Elevated> {
        if let Some(program) = self.setup.closed_program().filter(|program| self.system.exists(program))
            && self.check_places().is_ok()
        {
            return self.system.elevate(&self.hold(Which::Closed(&program))?, CLEAR);
        }
        self.elevate_installed(&self.hold_installed()?, CLEAR)
    }

    fn place(&self, sha256: &str, terms: &str) -> Result<()> {
        let folder = self.closed()?;
        if !self.system.is_administrator() {
            return Err(Error::new(
                ErrorKind::Denied,
                "Only the window of Windows can do this. Use: zerzura admin on. Nothing was changed.",
            ));
        }
        self.may_turn_on(&self.settings()?)?;
        let me = self.hold(Which::Running)?;
        if me.sha256 != sha256 {
            return Err(another_program());
        }
        as_administrator(|| {
            let is_theirs = self.system.exists(&folder) && !self.is_placed();
            if is_theirs && !is_closed(&self.system.rights(&folder)?) {
                return open(folder.display().to_string());
            }
            let done = self.put_there(&folder, is_theirs, &me, terms).and_then(|()| self.check());
            done.map_err(|e| {
                let left = self.clear().err().map(|e| format!(" {}", e.message)).unwrap_or_default();
                Error::new(e.kind, format!("{}{left}", e.message))
            })
        })
    }

    /// The folder `is_theirs` when the user already had one with this name. That one stays, and has been looked at.
    fn put_there(&self, folder: &Path, is_theirs: bool, me: &Held, terms: &str) -> Result<()> {
        let (system, setup) = (self.system, self.setup);
        let task = setup.admin_task();
        // A task keeps its owner when it is only changed, and a folder too.
        system.remove_task(&task)?;
        if !is_theirs && system.exists(folder) && !system.rights(folder).is_ok_and(|rights| is_closed(&rights)) {
            self.remove(folder)?;
        }
        let app = folder.join("app");
        self.remove(&app)?;
        for new in [folder, &app] {
            if !system.exists(new) {
                system.make_closed_folder(new)?;
            }
        }
        let user = system.user()?;
        // An update keeps what this user saved, but nobody else's yes counts here.
        if self.agreed().is_none_or(|agreed| agreed.user != user) {
            self.remove(&folder.join(SEALED))?;
        }
        // Before the program, which is not known as one of these without it, see `is_placed`.
        let agreed = Agreed { user, terms: terms.into() };
        let text = serde_json::to_string(&agreed).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))?;
        self.write(&folder.join(AGREED), text.as_bytes())?;
        let program = app.join(PROGRAM);
        system.copy_held(me, &program).map_err(|e| failed("Could not copy the program to", &program, &e))?;
        // This is the one that will run.
        if self.hold(Which::At(&program))?.sha256 != me.sha256 {
            return Err(another_program());
        }
        system.set_closed_task(&task, &setup.admin_definition(&agreed.user))
    }

    fn check(&self) -> Result<()> {
        self.check_places()?;
        let task = self.setup.admin_task();
        if is_closed(&self.system.task_rights(&task)?) { Ok(()) } else { open(format!("The task {task}")) }
    }

    fn check_places(&self) -> Result<()> {
        let (system, folder) = (self.system, self.closed()?);
        let app = folder.join("app");
        for place in [folder.parent().unwrap_or(&folder), &folder, &app, &app.join(PROGRAM), &folder.join(AGREED)] {
            if !is_closed(&system.rights(place)?) {
                return open(place.display().to_string());
            }
        }
        Ok(())
    }

    /// The task goes first: without its program, it would only fail. What else the user has in that folder stays.
    fn clear(&self) -> Result<()> {
        let folder = self.closed()?;
        as_administrator(|| {
            let done = self.system.remove_task(&self.setup.admin_task());
            OURS.iter().fold(done, |done, ours| done.and(self.remove(&folder.join(ours))))?;
            self.system.remove_empty(&folder).map_err(|e| failed("Could not remove", &folder, &e))
        })
    }

    /// For when the settings do not ask for it anymore and its server is off. The program there sees that and takes
    /// itself away, so Windows only has to ask the user again when that does not work.
    pub(crate) fn clear_away(&self) -> Result<()> {
        let (system, setup, task) = (self.system, self.setup, self.setup.admin_task());
        let Some(folder) = &setup.closed else { return Ok(()) };
        if !self.is_placed() || self.is_of_another_user() {
            return Ok(());
        }
        // Without the program there, the task does nothing. So one that Windows does not tell about is no reason to ask.
        let is_gone = || {
            let is_empty = OURS.iter().all(|ours| !system.exists(&folder.join(ours)));
            is_empty && !matches!(system.task(&task), Ok(Some(_)))
        };
        if system.is_administrator() {
            return self.clear();
        }
        if system.start_task(&task).is_ok() && self.patiently(is_gone) {
            return Ok(());
        }
        if self.elevate_to_clear()? == Elevated::Done && is_gone() {
            return Ok(());
        }
        let text = format!(
            "The assistant has no administrator rights anymore, but {} or the task {task} is still there. Remove it with: zerzura admin off. \
             When Zerzura is not installed anymore, start any copy of it with: uninstall.",
            folder.display()
        );
        Err(Error::new(ErrorKind::Failed, text))
    }

    /// Whether there was one.
    pub(crate) fn forget_wish(&self, settings: &mut Settings) -> bool {
        settings.remove(WISH).is_some()
    }

    fn serves_as_administrator(&self) -> bool {
        self.ours(|process| self.setup.has_rights(process)).is_ok_and(|ours| !ours.is_empty())
    }
}

impl Setup {
    /// Where the copy lies that may have administrator rights: `folder` must be one that only they can change.
    pub fn closed_in(mut self, folder: PathBuf) -> Self {
        self.closed = Some(folder);
        self
    }
    pub fn closed_program(&self) -> Option<PathBuf> {
        Some(self.closed.as_ref()?.join("app").join(PROGRAM))
    }
    /// See [`Agreed`].
    pub(crate) fn agreed(&self) -> Option<PathBuf> {
        Some(self.closed.as_ref()?.join(AGREED))
    }
    /// Where the server with administrator rights notes which recipes it saved.
    pub fn sealed_recipes(&self) -> Option<PathBuf> {
        Some(self.closed.as_ref()?.join(SEALED))
    }
    pub fn admin_task(&self) -> String {
        format!("{} as administrator", self.name)
    }
    /// Never starts by itself: the program that watches over the server starts it.
    fn admin_definition(&self, user: &str) -> String {
        let program = self.closed_program().unwrap_or_default();
        Self::definition(user, &program.display().to_string(), &format!("serve --config \"{}\"", self.settings().display()), true)
    }
    /// Whether this program runs from the closed folder.
    pub fn has_rights(&self, process: &Process) -> bool {
        self.closed.as_ref().is_some_and(|folder| lies_in(&process.program, &folder.join("app")))
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    use super::*;
    use crate::consent;
    use crate::install::tests::{Fake, setup};
    use crate::install::{change_mode, uninstall};

    thread_local! {
        static SEEN: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
    }

    fn seen() -> Vec<bool> {
        SEEN.take()
    }

    #[test]
    fn rights_come_back_however_the_work_ends() {
        switch_rights_with(|usual| SEEN.with_borrow_mut(|seen| seen.push(usual)));
        // A new thread, as the server has them.
        std::thread::spawn(|| {
            as_administrator(|| ());
            assert_eq!(seen(), [false; 0], "it has them already");
            usual_from_here_on();
            usual_from_here_on();
            assert_eq!(seen(), [true]);
            as_administrator(|| {
                assert_eq!(seen(), [false]);
                as_usual(|| {
                    assert_eq!(seen(), [true]);
                    as_usual(|| assert_eq!(seen(), [true; 0]));
                    assert_eq!(seen(), [true; 0], "still inside");
                });
                assert_eq!(seen(), [false]);
            });
            assert_eq!(seen(), [true]);
            let result = catch_unwind(AssertUnwindSafe(|| as_administrator(|| panic!("for this test"))));
            assert!(result.is_err());
            assert_eq!(seen(), [false, true]);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn a_helper_is_told_everything_and_so_is_who_asked() {
        let launch = Launch { app: "notes".into(), args: vec!["two\nlines".into(), "a \"b\" é".into()], cwd: Some("/work".into()) };
        let line = request(&launch);
        assert!(!line.contains('\n'), "{line}");
        let arrived = read_request(&line).unwrap();
        assert_eq!((arrived.app, arrived.args, arrived.cwd), (launch.app, launch.args, launch.cwd));
        assert!(message(read_request("")).ends_with("Nothing was started."));
        for result in
            [Ok(Some(7)), Ok(None), Err(Error::new(ErrorKind::NotFound, "Not\nthere.")), Err(Error::new(ErrorKind::Denied, "No."))]
        {
            assert_eq!(read_answer(&answer(&result)), Some(result));
        }
        assert_eq!((read_answer(""), read_answer("{}"), read_answer("{\"error\":\"DENIED\"}")), (None, None, None));
    }

    /// As Windows describes them.
    const PROGRAM_FILES: &str = "O:S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464G:S-1-5-80-956008885-3418522649-1831038044-\
1853292631-2271478464D:PAI(A;;FA;;;S-1-5-80-956008885-3418522649-1831038044-1853292631-2271478464)(A;CIIO;GA;;;S-1-5-80-956008885-3418522649-\
1831038044-1853292631-2271478464)(A;;0x1301bf;;;SY)(A;OICIIO;GA;;;SY)(A;;0x1301bf;;;BA)(A;OICIIO;GA;;;BA)(A;;0x1200a9;;;BU)(A;OICIIO;GXGR;;;BU)\
(A;OICIIO;GA;;;CO)(A;;0x1200a9;;;AC)(A;OICIIO;GXGR;;;AC)(A;;0x1200a9;;;S-1-15-2-2)(A;OICIIO;GXGR;;;S-1-15-2-2)";

    #[test]
    fn only_what_administrators_alone_can_change_is_closed() {
        for closed in [
            PROGRAM_FILES,
            "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)",
            "O:SYG:SYD:(A;;FRFX;;;S-1-5-21-1-2-3-1001)(A;;FA;;;BA)",
            "O:BAD:(D;;FA;;;WD)(A;;GRGX;;;AU)",
            "O:BAG:BAD:",
        ] {
            assert!(is_closed(closed), "{closed}");
        }
        for open in [
            "",
            "O:BA",
            "D:(A;;FA;;;BA)",
            "O:S-1-5-21-1-2-3-1001G:BAD:P(A;;FA;;;BA)",
            "O:S-1-5-80-1D:P(A;;FA;;;BA)",
            "O:BUG:BAD:P(A;;FA;;;BA)",
            "O:BAG:BAD:NO_ACCESS_CONTROL",
            "O:BAG:BAD:P(A;;FA;;;S-1-5-21-1-2-3-1001)",
            "O:BAG:BAD:P(A;OICI;0x1301bf;;;BU)",
            // One right each: to write, to add, to write what is written about it, to delete what is inside, to delete it, to
            // change who may.
            "O:BAG:BAD:(A;;0x1200ab;;;BU)",
            "O:BAG:BAD:(A;;0x4;;;BU)",
            "O:BAG:BAD:(A;;0x100;;;BU)",
            "O:BAG:BAD:(A;;DT;;;BU)",
            "O:BAG:BAD:(A;;SD;;;BU)",
            "O:BAG:BAD:(A;;WD;;;BU)",
            "O:BAG:BAD:(A;;WO;;;BU)",
            "O:BAG:BAD:(A;;FRFW;;;BU)",
            "O:BAG:BAD:(A;;GRGA;;;BU)",
            "O:BAG:BAD:(A;;12345;;;BU)",
            "O:BAG:BAD:(XA;;FR;;;BU;(@User.x==1))",
            "O:BAG:BAD:(OA;;FR;;;BU)",
            "O:BAG:BAD:(A;;FR;;;BU",
            "O:BAG:BAD:(A;;FR;;;BU)x",
        ] {
            assert!(!is_closed(open), "{open}");
        }
    }

    fn in_bypass() -> Fake {
        let fake = Fake::with_program("bypass");
        fake.change(|inside| {
            inside.can_be_administrator = true;
            inside.picks = [Some(1)].into();
            inside.me = "version 3.0.0".into();
        });
        fake
    }

    fn install_next(fake: &Fake) -> Result<Vec<String>> {
        fake.change(|inside| inside.me = "version 3.1.0".into());
        fake.install()
    }

    fn with_rights() -> Fake {
        let fake = in_bypass();
        assert!(matches!(turn_on(&fake, &setup()), Ok(Changed { to: Some(()), not_back: None })));
        fake.change(|inside| (inside.steps.clear(), inside.picked.clear()));
        fake
    }

    /// The server with administrator rights answers, from a closed place.
    fn assert_on(fake: &Fake, when: &str) {
        fake.change(|inside| {
            assert!(inside.serves_as_administrator() && inside.wants_rights(), "{when}");
            assert!(inside.tasks.contains_key("Zerzura as administrator") && inside.tasks.contains_key("Zerzura"), "{when}");
            assert!(!inside.has("/apps/Zerzura/app/zerzura.exe", "serve"), "{when}: two servers");
        });
    }

    /// The usual server answers, and nothing is left of the other one.
    fn assert_off(fake: &Fake, when: &str) {
        assert!(fake.answers().is_some(), "{when}");
        fake.change(|inside| {
            assert!(inside.has("/apps/Zerzura/app/zerzura.exe", "serve") && !inside.serves_as_administrator(), "{when}");
            assert!(!inside.settings().contains_key("admin"), "{when}");
            assert!(!inside.files.keys().any(|file| file.starts_with("/programs")), "{when}: {:?}", inside.files.keys());
            assert_eq!(inside.tasks.keys().collect::<Vec<_>>(), ["Zerzura"], "{when}");
        });
    }

    fn message<T>(result: Result<T>) -> String {
        result.err().unwrap().message
    }

    #[test]
    fn it_goes_on_and_off_without_a_trace() {
        let fake = in_bypass();
        let before = fake.change(|inside| (inside.files.clone(), inside.tasks.clone()));
        assert_eq!(turn_on(&fake, &setup()).unwrap().to, Some(()));
        assert_on(&fake, "on");
        fake.change(|inside| {
            assert!(!inside.asked_in_the_open, "an assistant could have answered");
            assert_eq!((inside.picked.len(), inside.picked[0].title, inside.elevated.len()), (1, "Caution!", 1));
            assert!(inside.picked[0].warning && inside.picked[0].choices[0].0 == "Leave it as it is");
            let task = &inside.tasks["Zerzura as administrator"];
            assert!(
                task.contains("<Command>/programs/Zerzura/app/zerzura.exe</Command>") && task.contains("<Triggers></Triggers>"),
                "{task}"
            );
        });
        assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()));
        assert_off(&fake, "off");
        let after = fake.change(|inside| (inside.files.clone(), inside.tasks.clone()));
        assert_eq!(after.1, before.1);
        assert_eq!(after.0.keys().collect::<Vec<_>>(), before.0.keys().collect::<Vec<_>>());
        assert_eq!(fake.change(|inside| (inside.elevated.len(), inside.picked.len())), (1, 1), "nobody is asked to turn it off");
        assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()), "once more does no harm");
        assert_off(&fake, "off again");
    }

    #[test]
    fn it_needs_bypass_and_an_administrator() {
        for mode in ["safe", "bypass"] {
            let fake = Fake::with_program(mode);
            let text = message(turn_on(&fake, &setup()));
            assert!(text.contains(if mode == "safe" { "only go with Bypass" } else { "your account has none" }), "{text}");
            assert!(text.ends_with("Nothing was changed."), "{text}");
            assert_off(&fake, mode);
            assert_eq!(fake.change(|inside| (inside.picked.len(), inside.elevated.len())), (0, 0));
        }
        // The word in the settings alone is not a yes.
        let fake = in_bypass();
        fake.change(|inside| inside.files.retain(|file, _| !file.ends_with("bypass.sealed")));
        assert!(message(turn_on(&fake, &setup())).contains("only go with Bypass"));
        let elsewhere = Setup::new("/apps/Zerzura".into(), "Zerzura", "3.1.0");
        assert!(message(turn_on(&in_bypass(), &elsewhere)).contains("cannot work with administrator rights"));
    }

    #[test]
    fn a_no_changes_nothing() {
        for (pick, declines) in [(None, false), (Some(0), false), (Some(1), true)] {
            let fake = in_bypass();
            fake.change(|inside| (inside.picks, inside.declines) = ([pick].into(), declines));
            assert!(matches!(turn_on(&fake, &setup()), Ok(Changed { to: None, not_back: None })), "{pick:?}");
            assert_off(&fake, "a no");
            assert_eq!(fake.change(|inside| inside.elevated.len()), usize::from(declines));

            let fake = with_rights();
            fake.change(|inside| (inside.picks, inside.declines) = ([pick].into(), declines));
            assert!(matches!(turn_on(&fake, &setup()), Ok(Changed { to: None, not_back: None })), "{pick:?}");
            assert_on(&fake, "it was on before");
        }
    }

    #[test]
    fn nothing_runs_from_a_place_that_others_can_change() {
        for open in ["/programs", "/programs/Zerzura/app/zerzura.exe", "/programs/Zerzura/agreed.json", "Zerzura as administrator"] {
            let fake = in_bypass();
            fake.change(|inside| inside.open = Some(open.into()));
            let _ = turn_on(&fake, &setup());
            assert_off(&fake, open);
            fake.change(|inside| inside.is_administrator = true);
            assert!(
                message(place(&fake, &setup(), "version 3.0.0", "terms")).contains("can be changed without administrator rights"),
                "{open}"
            );
            fake.change(|inside| inside.is_administrator = false);
            assert_off(&fake, open);
        }
        // What somebody opened since is made anew.
        for open in ["/programs/Zerzura", "/programs/Zerzura/app"] {
            let fake = with_rights();
            fake.change(|inside| {
                (inside.open, inside.picks) = (Some(open.into()), [Some(1)].into());
                inside.files.insert("/programs/Zerzura/planted".into(), "planted".into());
            });
            assert_eq!(turn_on(&fake, &setup()).unwrap().to, Some(()), "{open}");
            assert_on(&fake, open);
            assert_eq!(fake.change(|inside| inside.open.clone()), None, "{open}");
        }
    }

    #[test]
    fn only_the_program_that_the_user_agreed_to_gets_the_rights() {
        let fake = in_bypass();
        fake.change(|inside| inside.is_swapped = true);
        assert!(!turn_on(&fake, &setup()).is_ok_and(|changed| changed.to.is_some()));
        fake.change(|inside| inside.is_administrator = true);
        for (running, agreed) in [("version 3.0.0", "something else"), ("something else", "version 3.0.0")] {
            fake.change(|inside| (inside.me = running.into(), inside.steps.clear()));
            assert!(message(place(&fake, &setup(), agreed, "terms")).starts_with("Another program took the place"));
            assert_eq!(
                fake.change(|inside| inside.steps.clone()),
                ["read /apps/Zerzura/config.json", "hold this program"],
                "it reached for something"
            );
        }
        fake.change(|inside| (inside.me, inside.copies_another) = ("version 3.0.0".into(), true));
        assert!(message(place(&fake, &setup(), "version 3.0.0", "terms")).starts_with("Another program took the place"));
        fake.change(|inside| {
            assert!(!inside.files.keys().any(|file| file.starts_with("/programs")), "{:?}", inside.files.keys());
            assert!(inside.tasks.keys().eq(["Zerzura"]) && !inside.settings().contains_key("admin"));
        });

        // A library next to it would get them too. See the pretend computer.
        let fake = in_bypass();
        fake.change(|inside| inside.files.insert("/apps/Zerzura/app/version.dll".into(), "planted".into()));
        assert_eq!(turn_on(&fake, &setup()).unwrap().to, Some(()));
        assert_on(&fake, "without the library");
    }

    #[test]
    fn only_the_program_that_runs_now_asks_for_the_rights() {
        let program = setup().program();
        let fake = in_bypass();
        fake.change(|inside| inside.files.insert(program.clone(), "version 3.0.0, planted".into()));
        assert!(message(turn_on(&fake, &setup())).contains("is not the program that runs now"));
        fake.change(|inside| {
            assert_eq!((inside.picked.len(), inside.elevated.len()), (0, 0), "nobody was asked");
            assert!(!inside.settings().contains_key("admin") && !inside.files.keys().any(|file| file.starts_with("/programs")));
        });

        // The same goes for taking them away, when the copy there does not do that itself.
        let stuck = || {
            let fake = with_rights();
            fake.change(|inside| (inside.refuses, inside.elevated) = (true, Vec::new()));
            fake
        };
        let fake = stuck();
        assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()));
        assert_off(&fake, "by the closed copy");
        assert_eq!(fake.change(|inside| inside.elevated.clone()), [setup().closed_program().unwrap()]);

        let open_one = || {
            let fake = stuck();
            fake.change(|inside| inside.open = setup().closed_program());
            fake
        };
        let fake = open_one();
        fake.change(|inside| inside.files.insert(program.with_file_name("version.dll"), "planted".into()));
        assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()));
        assert_off(&fake, "by the installed one");
        fake.change(|inside| assert!(inside.elevated.iter().eq([&program])));

        let fake = open_one();
        fake.change(|inside| inside.files.insert(program.clone(), "version 3.0.0, planted".into()));
        assert!(message(turn_off(&fake, &setup())).contains("is not the program that runs now"));
        assert_eq!(fake.change(|inside| inside.elevated.len()), 0);
    }

    #[test]
    fn another_key_or_address_than_the_agreed_one_gives_nobody_the_rights() {
        let changes: [fn(&mut Settings); 3] = [
            |settings| drop(settings.insert("tokenFile".into(), "/keys/planted".into())),
            |settings| drop(settings.insert("port".into(), 9001.into())),
            |settings| drop(settings.insert("host".into(), "0.0.0.0".into())),
        ];
        for change in changes {
            let fake = with_rights();
            fake.change(|inside| {
                let mut settings = inside.settings();
                change(&mut settings);
                inside.files.insert("/keys/planted".into(), "planted_only_for_this_test_and_nothing_else".into());
                inside.files.insert(setup().settings(), serde_json::to_vec(&settings).unwrap());
            });
            fake.end_servers();
            assert!(fake.answers().is_some() && !fake.change(|inside| inside.serves_as_administrator()), "the usual one goes on");
        }
        // Another key in the same file is another key too.
        let fake = with_rights();
        fake.change(|inside| inside.files.insert("/keys/token".into(), "planted_only_for_this_test_and_nothing_else".into()));
        fake.end_servers();
        assert!(!fake.change(|inside| inside.serves_as_administrator()));
        fake.change(|inside| inside.picks = [Some(1)].into());
        assert_eq!(turn_on(&fake, &setup()).unwrap().to, Some(()));
        assert_on(&fake, "the user agreed again");
    }

    #[test]
    fn a_server_with_the_rights_uses_exactly_what_was_agreed_to() {
        let folder = std::env::temp_dir().join(format!("zerzura-terms-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (file, key) = (folder.join("config.json"), folder.join("key"));
        let load = |host: &str, port: u16, token: &str| {
            std::fs::write(&key, token).unwrap();
            std::fs::write(&file, json!({ "tokenFile": key, "host": host, "port": port }).to_string()).unwrap();
            Config { mode: Mode::Bypass, ..Config::load(&file).unwrap() }
        };
        const KEY: &str = "not_a_real_token_only_for_this_test_1234";
        let fake = in_bypass();
        let good = load("127.0.0.1", 9000, KEY);
        assert!(message(may_serve(&fake, &setup(), &good)).contains("another one than the user agreed to"), "nobody agreed yet");
        let write = |user: &str| {
            let agreed = Agreed { user: user.into(), terms: good.terms().unwrap() };
            fake.change(|inside| inside.files.insert(setup().agreed().unwrap(), serde_json::to_vec(&agreed).unwrap()));
        };
        write("S-1-5-21-7");
        assert_eq!(may_serve(&fake, &setup(), &good), Ok(()));
        let settings = read_settings(&file).unwrap();
        assert_eq!(terms(&settings, &format!("\u{feff}{KEY}\r\n")).unwrap(), good.terms().unwrap(), "both ways to say it are the same");

        for changed in [load("127.0.0.1", 9001, KEY), load("localhost", 9000, KEY), load("127.0.0.1", 9000, &KEY.replace('1', "2"))] {
            assert!(message(may_serve(&fake, &setup(), &changed)).contains("another one than the user agreed to"));
        }
        assert!(message(may_serve(&fake, &setup(), &load("0.0.0.0", 9000, KEY))).contains("Other computers"));
        let elsewhere = Config { token_file: "/keys/other".into(), ..load("127.0.0.1", 9000, KEY) };
        assert!(may_serve(&fake, &setup(), &elsewhere).is_err());
        let safe = Config { mode: Mode::Safe, ..load("127.0.0.1", 9000, KEY) };
        assert!(message(may_serve(&fake, &setup(), &safe)).contains("no valid yes to Bypass"));
        write("S-1-5-21-8");
        assert!(may_serve(&fake, &setup(), &good).is_err(), "another user agreed");
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn nobody_on_another_computer_gets_the_rights() {
        for host in ["0.0.0.0", "192.0.2.5"] {
            let fake = in_bypass();
            fake.change(|inside| {
                let mut settings = inside.settings();
                settings.insert("host".into(), host.into());
                inside.files.insert(setup().settings(), serde_json::to_vec(&settings).unwrap());
            });
            let text = message(turn_on(&fake, &setup()));
            assert!(text.starts_with("Other computers can reach Zerzura") && text.ends_with("Nothing was changed."), "{text}");
            assert_eq!(fake.change(|inside| (inside.picked.len(), inside.elevated.len())), (0, 0), "nobody was asked");
            assert_off(&fake, host);
        }
    }

    #[test]
    fn a_server_that_never_serves_makes_room_for_the_usual_one() {
        let long = Duration::from_secs(300);
        for (served, may_go_on) in [(None, false), (Some(Duration::from_secs(1)), false), (Some(long), true)] {
            let mut turns = Turns::default();
            assert!(turns.next_may_be_administrator(), "it comes first");
            let pause = turns.administrator_ended(served);
            assert_eq!((turns.next_may_be_administrator(), pause.is_zero()), (may_go_on, !may_go_on), "{served:?}");
            // Whatever it was that it waited for may be there by now.
            assert!(!turns.usual_ended(long).is_zero() && turns.next_may_be_administrator());
        }
    }

    #[test]
    fn what_belongs_to_another_user_stays() {
        let of_another = || {
            let fake = Fake::with_program("bypass");
            let agreed = json!({ "user": "S-1-5-21-8", "terms": "theirs" }).to_string();
            fake.change(|inside| {
                inside.files.insert(setup().closed_program().unwrap(), "version 3.0.0".into());
                inside.files.insert(setup().agreed().unwrap(), agreed.into());
                inside.tasks.insert(setup().admin_task(), "theirs".into());
            });
            fake
        };
        let is_untouched = |fake: &Fake| {
            fake.change(|inside| {
                assert_eq!((inside.elevated.len(), inside.is_administrator), (0, false), "nobody was asked");
                assert!(inside.files.contains_key(&setup().closed_program().unwrap()) && inside.tasks.contains_key(&setup().admin_task()));
            });
        };
        let fake = of_another();
        assert_eq!(uninstall(&fake, &setup()).unwrap(), [""; 0]);
        is_untouched(&fake);
        let fake = of_another();
        assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()));
        is_untouched(&fake);
    }

    #[test]
    fn who_never_had_the_rights_is_never_asked_for_them() {
        // Also when the Task Scheduler does not say whether there is such a task.
        for is_administrator in [false, true] {
            let fake = Fake::with_program("safe");
            fake.change(|inside| (inside.is_administrator, inside.hides_tasks) = (is_administrator, true));
            install_next(&fake).unwrap();
            fake.change(|inside| (inside.picks, inside.elevated) = ([Some(0)].into(), Vec::new()));
            assert_eq!(change_mode(&fake, &setup()).unwrap().to, Some(Mode::Safe));
            uninstall(&fake, &setup()).unwrap();
            fake.change(|inside| assert!(inside.elevated.is_empty() && !inside.files.contains_key(&setup().program())));
        }
    }

    #[test]
    fn a_server_that_does_not_listen_yet_is_asked_again() {
        let fake = with_rights();
        fake.change(|inside| inside.is_slow_to_listen = true);
        assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()));
        assert_off(&fake, "slow to listen");
    }

    #[test]
    fn what_was_cut_off_leaves_nothing() {
        let fake = in_bypass();
        fake.change(|inside| inside.is_cut_off = true);
        assert!(turn_on(&fake, &setup()).is_err());
        assert_off(&fake, "it was done, but nobody heard of it");
    }

    #[test]
    fn a_wish_counts_only_with_a_yes_to_bypass() {
        let folder = std::env::temp_dir().join(format!("zerzura-admin-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let (settings, seal) = (folder.join("config.json"), consent::PretendSeal("me"));
        let says = |text: &str| {
            std::fs::write(&settings, text).unwrap();
            is_wanted(&settings, &seal)
        };
        assert_eq!(says(r#"{"mode":"bypass","admin":true}"#), Wanted::Unsure, "without a yes");
        for no in [r#"{"mode":"bypass"}"#, r#"{"mode":"safe","admin":true}"#, r#"{"admin":true}"#, r#"{"mode":"bypass","admin":"yes"}"#] {
            assert_eq!(says(no), Wanted::No, "{no}");
        }
        assert_eq!(says("{"), Wanted::Unsure);
        std::fs::remove_dir_all(&folder).unwrap();
    }

    #[test]
    fn when_that_server_does_not_start_the_usual_one_goes_on() {
        let fake = in_bypass();
        fake.change(|inside| inside.refuses = true);
        let text = message(turn_on(&fake, &setup()));
        assert!(text.starts_with("The server with administrator rights did not start."), "{text}");
        assert!(fake.answers().is_some());
        assert!(!fake.change(|inside| inside.settings().contains_key("admin") || inside.serves_as_administrator()));
    }

    #[test]
    fn safe_takes_the_rights_away() {
        let fake = with_rights();
        fake.change(|inside| inside.picks = [Some(0)].into());
        assert_eq!(change_mode(&fake, &setup()).unwrap().to, Some(Mode::Safe));
        assert_off(&fake, "safe");
        // Bypass once more does not.
        let fake = with_rights();
        fake.change(|inside| inside.picks = [Some(1), Some(1)].into());
        assert_eq!(change_mode(&fake, &setup()).unwrap().to, Some(Mode::Bypass));
        assert_on(&fake, "bypass again");
    }

    #[test]
    fn safe_tells_when_the_copy_with_the_rights_is_still_there() {
        let fake = with_rights();
        fake.change(|inside| (inside.picks, inside.refuses, inside.declines) = ([Some(0)].into(), true, true));
        let changed = change_mode(&fake, &setup()).unwrap();
        assert_eq!(changed.to, Some(Mode::Safe));
        assert!(changed.not_back.unwrap().message.contains("is still there"));
        assert!(!fake.change(|inside| inside.serves_as_administrator()));
    }

    #[test]
    fn a_copy_that_takes_itself_away_is_given_the_time_for_it() {
        for work in [|fake: &Fake| change_mode(fake, &setup()).unwrap().not_back, |fake: &Fake| turn_off(fake, &setup()).unwrap().not_back]
        {
            let fake = with_rights();
            fake.change(|inside| (inside.picks, inside.leaves_slowly, inside.elevated) = ([Some(0)].into(), true, Vec::new()));
            assert_eq!(work(&fake), None);
            assert_off(&fake, "slowly");
            assert_eq!(fake.change(|inside| inside.elevated.len()), 0, "nobody is asked");
        }
    }

    /// A folder of the user, which only has the name of ours.
    fn with_another_folder(fake: Fake, file: &str) -> Fake {
        fake.change(|inside| (inside.elevated.clear(), inside.files.insert(file.into(), "mine".into())));
        fake
    }

    #[test]
    fn a_folder_of_the_user_with_the_same_name_stays() {
        for file in ["/programs/Zerzura/zerzura.exe", "/programs/Zerzura/app/zerzura.exe", "/programs/Zerzura/agreed.json"] {
            let is_untouched = |fake: &Fake, when: &str| {
                fake.change(|inside| {
                    assert_eq!((inside.text(Path::new(file)).as_str(), inside.elevated.len()), ("mine", 0), "{when}: {file}");
                });
            };
            for is_administrator in [false, true] {
                let fake = with_another_folder(in_bypass(), file);
                fake.change(|inside| (inside.picks, inside.is_administrator) = ([Some(0)].into(), is_administrator));
                assert!(matches!(change_mode(&fake, &setup()), Ok(Changed { to: Some(Mode::Safe), not_back: None })));
                is_untouched(&fake, "safe");
                assert_eq!(turn_off(&fake, &setup()).unwrap().to, Some(()));
                is_untouched(&fake, "off");
                assert_eq!(uninstall(&fake, &setup()).unwrap(), [""; 0]);
                is_untouched(&fake, "uninstalled");
            }
        }
    }

    #[test]
    fn giving_the_rights_leaves_other_things_there_alone() {
        const MINE: &str = "/programs/Zerzura/zerzura.exe";
        let is_there = |fake: &Fake| fake.change(|inside| inside.text(Path::new(MINE)) == "mine");
        let work = |fake: &Fake| turn_on(fake, &setup()).is_ok_and(|changed| changed.to.is_some());
        let fake = with_another_folder(in_bypass(), MINE);
        fake.change(|inside| inside.steps.clear());
        assert!(work(&fake) && is_there(&fake));
        assert_on(&fake, "next to it");
        for step in 0..fake.change(|inside| inside.steps.len()) {
            let fake = with_another_folder(in_bypass(), MINE);
            fake.change(|inside| (inside.steps.clear(), inside.fails = Some(step)));
            work(&fake);
            assert!(is_there(&fake), "step {step}: {}", fake.change(|inside| inside.steps[step].clone()));
            fake.heal();
            turn_off(&fake, &setup()).unwrap();
            fake.change(|inside| assert!(inside.files.keys().filter(|file| file.starts_with("/programs")).eq([Path::new(MINE)])));
        }
        // One that others can change is no place for a program with these rights, but it is not ours to remove either.
        let fake = with_another_folder(in_bypass(), MINE);
        fake.change(|inside| (inside.open, inside.is_administrator) = (Some("/programs/Zerzura".into()), true));
        fake.change(|inside| inside.steps.clear());
        assert!(message(place(&fake, &setup(), "version 3.0.0", "terms")).contains("can be changed without administrator rights"));
        fake.change(|inside| {
            assert!(inside.files.keys().filter(|file| file.starts_with("/programs")).eq([Path::new(MINE)]));
            let put_there = |step: &String| step.starts_with("make ") || step.starts_with("write ") || step == "set the closed task";
            assert!(!inside.steps.iter().any(put_there), "not even for a moment: {:?}", inside.steps);
        });
    }

    #[test]
    fn what_the_server_saved_only_counts_for_its_user_and_goes_with_the_rights() {
        let sealed = setup().sealed_recipes().unwrap();
        let seal = |fake: &Fake| fake.change(|inside| drop(inside.files.insert(sealed.clone(), "seals".into())));
        let is_there = |fake: &Fake| fake.change(|inside| inside.files.contains_key(&sealed));
        let place_again = |fake: &Fake| {
            fake.change(|inside| inside.is_administrator = true);
            place(fake, &setup(), "version 3.0.0", "terms").unwrap();
        };
        let fake = with_rights();
        assert!(!is_there(&fake), "nothing is sealed by giving the rights");
        seal(&fake);
        place_again(&fake);
        assert!(is_there(&fake), "an update keeps it");

        fake.change(|inside| inside.files.insert(setup().agreed().unwrap(), r#"{"user":"another","terms":"terms"}"#.into()));
        place_again(&fake);
        assert!(!is_there(&fake), "another user saved that");
        seal(&fake);
        fake.change(|inside| inside.files.remove(&setup().agreed().unwrap()));
        place_again(&fake);
        assert!(!is_there(&fake), "nobody knows who saved that");

        for end in [|fake: &Fake| turn_off(fake, &setup()).map(drop), |fake: &Fake| uninstall(fake, &setup()).map(drop)] {
            for is_gone in [false, true] {
                let fake = with_rights();
                seal(&fake);
                // Then this program has to ask for the rights and remove it itself.
                fake.change(|inside| is_gone.then(|| inside.tasks.remove(&setup().admin_task())));
                end(&fake).unwrap();
                fake.change(|inside| assert!(!inside.files.keys().any(|file| file.starts_with("/programs")), "{:?}", inside.files.keys()));
            }
        }
    }

    #[test]
    fn nothing_is_left_when_zerzura_goes() {
        let fake = with_rights();
        assert_eq!(uninstall(&fake, &setup()).unwrap(), [""; 0]);
        fake.change(|inside| {
            assert!(!inside.files.keys().any(|file| file.starts_with("/programs")) && inside.tasks.is_empty(), "{:?}", inside.files.keys());
            assert!(!inside.settings().contains_key("admin") && inside.elevated.len() == 1);
        });
    }

    #[test]
    fn another_version_only_gets_the_rights_after_another_yes() {
        let fake = with_rights();
        fake.change(|inside| (inside.picks, inside.elevated) = ([Some(1)].into(), Vec::new()));
        assert_eq!(install_next(&fake).unwrap(), [""; 0]);
        assert_on(&fake, "yes");
        assert_eq!(fake.answers().as_deref(), Some("version 3.1.0"));
        assert_eq!(fake.change(|inside| (inside.elevated.len(), inside.picked.len())), (1, 1));

        for (pick, declines) in [(None, false), (Some(0), false), (Some(1), true)] {
            let fake = with_rights();
            fake.change(|inside| (inside.picks, inside.declines) = ([pick].into(), declines));
            let notes = install_next(&fake).unwrap();
            assert!(notes.len() == 1 && notes[0].contains("zerzura admin on"), "{notes:?}");
            assert_off(&fake, "no");
            assert_eq!(fake.answers().as_deref(), Some("version 3.1.0"), "the new version stays all the same");
        }
        // They would agree to a key or an address that somebody else chose, and only be asked about the version.
        let changes: [fn(&mut Settings); 2] = [
            |settings| drop(settings.insert("tokenFile".into(), "/keys/planted".into())),
            |settings| drop(settings.insert("port".into(), 9001.into())),
        ];
        for change in changes {
            let fake = with_rights();
            fake.change(|inside| {
                let mut settings = inside.settings();
                change(&mut settings);
                inside.files.insert("/keys/planted".into(), "planted_only_for_this_test_and_nothing_else".into());
                inside.files.insert(setup().settings(), serde_json::to_vec(&settings).unwrap());
                (inside.picks, inside.elevated) = ([Some(1)].into(), Vec::new());
            });
            let notes = install_next(&fake).unwrap();
            assert!(notes.len() == 1 && notes[0].contains("another one than you agreed to"), "{notes:?}");
            assert_off(&fake, "another key or address");
            assert_eq!(fake.change(|inside| (inside.elevated.len(), inside.picked.len())), (0, 0), "nobody was asked");
        }
        // Without a valid yes to Bypass, nobody is even asked.
        let fake = with_rights();
        fake.change(|inside| inside.files.retain(|file, _| !file.ends_with("bypass.sealed")));
        assert!(install_next(&fake).unwrap()[0].contains("only go with Bypass"));
        assert_off(&fake, "no yes to Bypass");
        assert_eq!(fake.change(|inside| inside.elevated.len()), 1);
    }

    /// A name, what is there before, and what is done, which tells whether it went well.
    type Change = (&'static str, fn() -> Fake, fn(&Fake) -> bool);

    const CHANGES: [Change; 6] = [
        ("on", in_bypass, |fake| turn_on(fake, &setup()).is_ok_and(|changed| changed.to.is_some())),
        ("on again", with_rights, |fake| {
            fake.change(|inside| inside.picks = [Some(1)].into());
            turn_on(fake, &setup()).is_ok_and(|changed| changed.to.is_some())
        }),
        ("off", with_rights, |fake| turn_off(fake, &setup()).is_ok()),
        ("safe", with_rights, |fake| {
            fake.change(|inside| inside.picks = [Some(0)].into());
            change_mode(fake, &setup()).is_ok()
        }),
        ("an update", with_rights, |fake| {
            fake.change(|inside| inside.picks = [Some(1)].into());
            install_next(fake).is_ok()
        }),
        ("an update without them", with_rights, |fake| install_next(fake).is_ok()),
    ];

    /// What counts after everything: the user has a server, it has administrator rights only when they are wanted, and
    /// turning them off leaves nothing behind.
    fn assert_sound(fake: &Fake, when: &str) {
        assert!(fake.answers().is_some_and(|version| version.starts_with("version")), "{when}: nothing answers");
        fake.change(|inside| {
            assert!(!inside.serves_as_administrator() || inside.wants_rights(), "{when}: rights that nobody wants");
            assert!(!inside.asked_in_the_open, "{when}");
            inside.can_be_administrator = true;
        });
        turn_off(fake, &setup()).unwrap_or_else(|e| panic!("{when}: {e}"));
        assert_off(fake, when);
    }

    #[test]
    fn a_step_that_fails_leaves_a_server_that_answers() {
        for (name, start, work) in CHANGES {
            let steps = {
                let fake = start();
                work(&fake);
                fake.change(|inside| inside.steps.len())
            };
            assert!(steps > 10, "{name}: {steps}");
            for step in 0..steps {
                let fake = start();
                fake.change(|inside| (inside.steps.clear(), inside.fails = Some(step)));
                let went_well = work(&fake);
                let when = format!("{name}, step {step}: {}", fake.change(|inside| inside.steps[step].clone()));
                fake.heal();
                if name.starts_with("on") {
                    if went_well {
                        assert_on(&fake, &when)
                    } else if name == "on" {
                        assert_off(&fake, &when)
                    }
                }
                assert_sound(&fake, &when);
            }
        }
    }

    #[test]
    fn a_power_cut_leaves_a_server_that_answers() {
        for (name, start, work) in CHANGES {
            let steps = {
                let fake = start();
                work(&fake);
                fake.change(|inside| inside.steps.len())
            };
            for step in 0..steps {
                let fake = start();
                fake.change(|inside| (inside.steps.clear(), inside.dies = Some(step)));
                work(&fake);
                let when = format!("{name}, off at step {step}: {}", fake.change(|inside| inside.steps[step].clone()));
                fake.change(|inside| {
                    (inside.is_administrator, inside.asked_in_the_open) = (false, false);
                    // Without a program or a task, this is only a note. Nobody asks the user for administrator rights to remove it.
                    if !inside.files.contains_key(&setup().closed_program().unwrap()) && !inside.tasks.contains_key(&setup().admin_task()) {
                        inside.files.remove(&setup().agreed().unwrap());
                    }
                });
                fake.reboot();
                assert_sound(&fake, &when);
            }
        }
    }
}
