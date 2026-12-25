//! The connected clients, and everything they share: the screen, the turn, the user.

use std::collections::{HashMap, VecDeque};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

use crate::config::Config;
use crate::guard::Guard;
use crate::in_use::{Permission, Person};
use crate::log::Log;
use crate::platform::{Element, ElementId, Elements, Platform, WindowId};
use crate::presence::{Answer, Light, Presence, Question};
use crate::record::Films;
use crate::secrets::{self, Secrets};
use crate::strings::{self, Strings};
use crate::tools::{Access, Call, Group, Output, Part, Tool};
use crate::turn::Turns;
use crate::update::Updates;
use crate::{Cancel, Error, ErrorKind, Result, admin, lock, tools};

pub const STOPPED: &str = "The user pressed Stop. Do not continue on the desktop. Tell the user what was done and what was not. \
To let you work again, the user turns this server off and on in the MCP menu.";

/// Enough for some large reads. The oldest reads are let go first.
const MOST_REFS: usize = 1000;

struct Read {
    number: u64,
    window: WindowId,
    elements: Vec<Element>,
}

/// The elements this session was told about, as `@s<read>:e<place>`. No two reads of any session have the same
/// number, so a ref of another session, or from before a restart, never leads to the wrong element.
#[derive(Default)]
struct Refs {
    reads: VecDeque<Read>,
    /// The session has ended, so nothing would ever let go of what is added now.
    closed: bool,
}

impl Refs {
    /// Returns the new refs, and the elements that no ref points to anymore.
    fn add(&mut self, number: u64, window: WindowId, elements: Vec<Element>) -> (Vec<String>, Vec<ElementId>) {
        if elements.is_empty() || self.closed {
            return (Vec::new(), elements.iter().map(|element| element.id).collect());
        }
        let names = (1..=elements.len()).map(|place| format!("@s{number}:e{place}")).collect();
        self.reads.push_back(Read { number, window, elements });
        let mut total: usize = self.reads.iter().map(|read| read.elements.len()).sum();
        let mut dropped = Vec::new();
        while total > MOST_REFS && self.reads.len() > 1 {
            let Some(oldest) = self.reads.pop_front() else { break };
            total -= oldest.elements.len();
            dropped.extend(oldest.elements.iter().map(|element| element.id));
        }
        (names, dropped)
    }

    fn get(&self, name: &str) -> Result<(WindowId, Element)> {
        let parts = name.trim().trim_start_matches('@').strip_prefix('s').and_then(|rest| rest.split_once(":e"));
        let Some((Ok(number), Ok(place))) = parts.map(|(number, place)| (number.parse::<u64>(), place.parse::<usize>())) else {
            return Err(Error::new(
                ErrorKind::Invalid,
                format!("{name:?} is not a ref. Refs look like @s1:e4 and come from desktop_find or desktop_snapshot. Nothing was done."),
            ));
        };
        let read = self.reads.iter().find(|read| read.number == number);
        read.and_then(|read| Some((read.window, read.elements.get(place.checked_sub(1)?)?.clone()))).ok_or_else(|| {
            let message = format!("{name} is not from a recent read of this session. Nothing was done. Read again with desktop_find.");
            Error::new(ErrorKind::Stale, message)
        })
    }

    fn clear(&mut self) -> Vec<ElementId> {
        self.reads.drain(..).flat_map(|read| read.elements).map(|element| element.id).collect()
    }
}

struct Running {
    /// The id the client gave this request.
    id: Value,
    tool: &'static str,
    cancel: Cancel,
}

struct Activity {
    stopped: bool,
    running: Vec<Arc<Running>>,
    used: Instant,
}

pub struct Session {
    pub id: String,
    activity: Mutex<Activity>,
    refs: Mutex<Refs>,
    /// Where this session works. It comes back to the front when another session used the screen in between.
    window: Mutex<Option<WindowId>>,
    /// It put something on the clipboard and may still need it.
    copied: AtomicBool,
    pub(crate) permission: Mutex<Permission>,
    /// What the client calls itself.
    client: OnceLock<String>,
}

impl Session {
    pub(crate) fn new(id: String, stopped: bool) -> Arc<Self> {
        let activity = Mutex::new(Activity { stopped, running: Vec::new(), used: Instant::now() });
        Arc::new(Self {
            id,
            activity,
            refs: Mutex::default(),
            window: Mutex::default(),
            copied: AtomicBool::new(false),
            permission: Mutex::default(),
            client: OnceLock::new(),
        })
    }

    /// Keeps what the client says about itself when it connects.
    pub(crate) fn introduce(&self, about: &Value) {
        let mut names = ["title", "name"].iter().filter_map(|field| about[field].as_str());
        if let Some(name) = names.find(|name| !strings::plain(name).trim().is_empty()) {
            let _ = self.client.set(name.to_owned());
        }
    }

    pub(crate) fn client(&self) -> Option<&str> {
        self.client.get().map(String::as_str)
    }

    /// Enough to tell sessions apart in the log.
    pub(crate) fn short_id(&self) -> &str {
        self.id.get(..8).unwrap_or(&self.id)
    }

    pub fn is_stopped(&self) -> bool {
        lock(&self.activity).stopped
    }

    /// How long ago its last call ended. `None` while one is running.
    pub(crate) fn quiet_for(&self) -> Option<Duration> {
        let activity = lock(&self.activity);
        activity.running.is_empty().then(|| activity.used.elapsed())
    }

    fn stop(&self) {
        let mut activity = lock(&self.activity);
        activity.stopped = true;
        for work in &activity.running {
            work.cancel.cancel();
        }
    }

    pub fn window(&self) -> Option<WindowId> {
        *lock(&self.window)
    }

    pub(crate) fn set_window(&self, window: Option<WindowId>) {
        *lock(&self.window) = window;
    }

    pub(crate) fn element(&self, reference: &str) -> Result<(WindowId, Element)> {
        lock(&self.refs).get(reference)
    }
}

/// One tool call, known to its session until this is dropped.
pub struct Work {
    session: Arc<Session>,
    running: Arc<Running>,
    /// Ends the call.
    pub cancel: Cancel,
}

impl Drop for Work {
    fn drop(&mut self) {
        let mut activity = lock(&self.session.activity);
        activity.running.retain(|other| !Arc::ptr_eq(other, &self.running));
        activity.used = Instant::now();
    }
}

pub type OpenWindow = Box<dyn Fn() -> Result<()> + Send + Sync>;

pub struct Hub {
    pub config: Config,
    pub strings: &'static Strings,
    /// What all tools see. It hides what was filled in from a secret.
    pub(crate) platform: Arc<Guard>,
    pub(crate) secrets: Secrets,
    pub(crate) presence: Arc<dyn Presence>,
    pub(crate) light: Light,
    pub(crate) turns: Turns,
    pub(crate) person: Person,
    groups: Vec<Group>,
    pub(crate) log: Arc<Log>,
    pub(crate) films: Films,
    /// The number of the next read, for all sessions together.
    next_read: AtomicU64,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    question_open: AtomicBool,
    /// The session that filled the clipboard last.
    clipboard_from: Mutex<Option<String>>,
    /// Set by a program that can replace itself.
    pub updates: OnceLock<Updates>,
    /// Opens the window in which the user chooses the mode. Set by a program that is installed.
    pub mode_window: Mutex<Option<OpenWindow>>,
    /// Set by a program that the user gave administrator rights.
    pub given: OnceLock<admin::Given>,
}

/// Not always the same, so a ref from before a restart is most likely unknown afterwards.
fn first_read() -> u64 {
    let mut random = [0; 8];
    let number = match getrandom::fill(&mut random) {
        Ok(()) => u64::from_le_bytes(random),
        Err(_) => SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |time| time.as_millis() as u64),
    };
    100 + number % 9_900
}

/// Only one question at a time, so the user never answers the wrong one.
struct OnlyQuestion<'a>(&'a AtomicBool);

impl Drop for OnlyQuestion<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl Hub {
    pub fn new(config: Config, platform: Arc<dyn Platform>, presence: Arc<dyn Presence>, mut groups: Vec<Group>) -> Arc<Self> {
        if secrets::are_kept(&config.settings, &*platform) {
            groups.push(tools::for_secrets());
        }
        let filled = config.data_dir.join("filled.json");
        let hub = Arc::new_cyclic(|this: &Weak<Self>| {
            let this = this.clone();
            presence.on_stop(Arc::new(move || {
                if let Some(hub) = this.upgrade() {
                    // Comes from a thread of the window with the stop button.
                    admin::as_usual(|| hub.stop_all());
                }
            }));
            Self {
                strings: Strings::of(&config.language),
                light: Light::new(presence.clone(), config.hold),
                log: Arc::new(Log::new(config.log_file.clone())),
                films: Films::default(),
                person: Person::new(&config),
                secrets: Secrets::new(config.settings.clone()),
                config,
                platform: Arc::new(Guard::new(platform).known_in(filled)),
                presence,
                turns: Turns::default(),
                groups,
                next_read: AtomicU64::new(first_read()),
                sessions: Mutex::default(),
                question_open: AtomicBool::new(false),
                clipboard_from: Mutex::default(),
                updates: OnceLock::new(),
                mode_window: Mutex::default(),
                given: OnceLock::new(),
            }
        });
        // From the start on and not only once they are filled in, because other programs can show the same text too.
        hub.secrets.show_hidden(&*hub.platform, |value| drop(hub.platform.hide_from_now_on(value)));
        // Without it, no stop could be kept.
        let _ = fs::create_dir_all(&hub.config.data_dir);
        // Otherwise a restart would undo a stop.
        let stopped: Vec<String> =
            fs::read_to_string(hub.stopped_file()).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        lock(&hub.sessions).extend(stopped.into_iter().map(|id| (id.clone(), Session::new(id, true))));
        hub
    }

    pub fn log(&self, entry: Value) {
        self.log.write(entry);
    }

    pub fn tools(&self) -> impl Iterator<Item = &Tool> {
        self.groups.iter().flat_map(|group| &group.tools)
    }

    pub fn tool(&self, name: &str) -> Option<&Tool> {
        self.tools().find(|tool| tool.name == name)
    }

    /// What each group of tools wants the assistant to know.
    pub fn advice(&self) -> impl Iterator<Item = &'static str> {
        self.groups.iter().map(|group| group.advice).filter(|advice| !advice.is_empty())
    }

    pub fn session(&self, id: &str) -> Option<Arc<Session>> {
        lock(&self.sessions).get(id).cloned()
    }

    pub fn open(&self) -> Result<Arc<Session>> {
        let mut random = [0u8; 16];
        getrandom::fill(&mut random).map_err(|e| Error::new(ErrorKind::Failed, format!("No random numbers from the system: {e}")))?;
        let session = Session::new(random.iter().map(|byte| format!("{byte:02x}")).collect(), false);
        lock(&self.sessions).insert(session.id.clone(), session.clone());
        self.log(json!({ "session": session.short_id(), "event": "opened" }));
        Ok(session)
    }

    pub fn close(&self, session: &Session) {
        lock(&self.sessions).remove(&session.id);
        let was_stopped = session.is_stopped();
        session.stop();
        lock(&session.refs).closed = true;
        self.forget_refs(session);
        self.light.release(&session.id);
        if was_stopped {
            self.save_stopped();
        }
        self.log(json!({ "session": session.short_id(), "event": "closed" }));
    }

    /// Ends all work. Sessions are kept and marked instead of removed: a client that is told its
    /// session is unknown would reconnect by itself and undo the stop.
    pub fn stop_all(&self) {
        for session in lock(&self.sessions).values() {
            session.stop();
        }
        self.light.release_all();
        self.log(json!({ "event": "stopped-by-user" }));
        self.save_stopped();
    }

    fn stopped_file(&self) -> PathBuf {
        self.config.data_dir.join("stopped.json")
    }

    fn save_stopped(&self) {
        // Held while writing, so an older list never replaces a newer one.
        let sessions = lock(&self.sessions);
        let ids: Vec<&String> = sessions.values().filter(|session| session.is_stopped()).map(|session| &session.id).collect();
        let (file, new) = (self.stopped_file(), self.config.data_dir.join("stopped.json.new"));
        let saved = fs::write(&new, json!(ids).to_string()).and_then(|()| fs::rename(&new, &file));
        if saved.is_err() {
            self.log(json!({ "event": "stop-not-saved" }));
        }
    }

    /// Ends all work without marking anybody, for when the program ends. Returns when a recording is saved.
    pub fn cancel_all(&self) {
        for session in lock(&self.sessions).values() {
            for work in &lock(&session.activity).running {
                work.cancel.cancel();
            }
        }
        if let Some(updates) = self.updates.get() {
            updates.ending.cancel();
        }
        self.films.leave();
    }

    /// Lets go of what quiet sessions read. Their next use of an old ref says to read again.
    pub fn tidy(&self) {
        let quiet = |session: &&Arc<Session>| {
            let activity = lock(&session.activity);
            activity.running.is_empty() && activity.used.elapsed() >= self.config.idle
        };
        let sessions: Vec<_> = lock(&self.sessions).values().filter(quiet).cloned().collect();
        for session in sessions {
            self.forget_refs(&session);
        }
        self.log.catch_up();
    }

    pub(crate) fn forget_refs(&self, session: &Session) {
        let dropped = lock(&session.refs).clear();
        if !dropped.is_empty() {
            self.platform.forget(&dropped);
        }
    }

    pub(crate) fn keep_refs(&self, session: &Session, window: WindowId, elements: Vec<Element>) -> Vec<String> {
        let number = self.next_read.fetch_add(1, Ordering::Relaxed);
        let (names, dropped) = lock(&session.refs).add(number, window, elements);
        if !dropped.is_empty() {
            self.platform.forget(&dropped);
        }
        names
    }

    /// Whether another session that still uses the screen works in this window.
    pub(crate) fn is_anothers(&self, window: WindowId, session: &Session) -> bool {
        let others: Vec<_> = lock(&self.sessions).values().filter(|other| other.id != session.id).cloned().collect();
        others.iter().any(|other| other.window() == Some(window) && self.light.is_held_by(&other.id))
    }

    pub(crate) fn clipboard_written(&self, session: &Session) {
        *lock(&self.clipboard_from) = Some(session.id.clone());
        session.copied.store(true, Ordering::Release);
    }

    /// Whether another session replaced what this one had copied. Told once: after that it knows.
    pub(crate) fn lost_clipboard(&self, session: &Session) -> bool {
        let from = lock(&self.clipboard_from);
        from.as_ref() != Some(&session.id) && session.copied.swap(false, Ordering::AcqRel)
    }

    /// Asks the user. Fails when another question is still open.
    pub fn ask(&self, question: &Question, cancel: &Cancel) -> Result<Answer> {
        let before = self.person.last_seen(&*self.platform).ok().flatten();
        let open = || Err(Error::new(ErrorKind::Failed, "Another question is still waiting for an answer."));
        let answer = self.ask_if_free(question, cancel).unwrap_or_else(open)?;
        // Half an answer can come back then.
        cancel.check()?;
        if answer != Answer::TimedOut {
            self.person.answered(before);
        }
        Ok(answer)
    }

    /// `None` when another question is still open. What the user does meanwhile counts as using the computer.
    pub(crate) fn ask_if_free(&self, question: &Question, cancel: &Cancel) -> Option<Result<Answer>> {
        if self.question_open.swap(true, Ordering::AcqRel) {
            return None;
        }
        let _only = OnlyQuestion(&self.question_open);
        let _waiting = self.light.ask();
        Some(self.presence.ask(question, cancel))
    }

    /// Registers a call. From here on the user's stop and the client's cancel reach it.
    pub fn start(&self, session: &Arc<Session>, id: Value, tool: &str) -> std::result::Result<Work, Output> {
        let Some(tool) = self.tool(tool) else {
            return Err(Output::error(format!("Unknown tool {tool}.")));
        };
        let mut activity = lock(&session.activity);
        if activity.stopped {
            // The recording needs it to end.
            drop(activity);
            return Err(self.stopped(session));
        }
        let running = Arc::new(Running { id, tool: tool.name, cancel: Cancel::new() });
        activity.running.push(running.clone());
        Ok(Work { session: session.clone(), cancel: running.cancel.clone(), running })
    }

    fn stopped(&self, session: &Session) -> Output {
        Output::error(format!("{STOPPED}{}", self.films.after_stop(&session.id)))
    }

    /// The client no longer waits for this request.
    pub fn cancel(&self, session: &Session, id: &Value) {
        let found = lock(&session.activity).running.iter().find(|work| work.id == *id).cloned();
        if let Some(work) = found {
            work.cancel.cancel();
            self.log(json!({ "session": session.short_id(), "event": "cancelled", "tool": work.tool }));
        }
    }

    /// Does the work and always answers in words the assistant can act on.
    pub fn run(&self, work: Work, args: Value) -> Output {
        let started = Instant::now();
        let session = &*work.session;
        let name = work.running.tool;
        let done = catch_unwind(AssertUnwindSafe(|| self.perform(session, &work.cancel, name, args)));
        let (mut output, problem) = match done {
            Ok(Ok(output)) => (output, None),
            Ok(Err(error)) if error.kind == ErrorKind::Stopped => {
                (Output::error(error.message.replacen(&Error::stopped().message, "Cancelled.", 1)), Some(error.kind))
            }
            Ok(Err(error)) => (Output::error(error.to_string()), Some(error.kind)),
            Err(_) => {
                let text =
                    "FAILED: Something went wrong inside Zerzura, and part of it may have been done. Look at the screen before going on.";
                (Output::error(text), Some(ErrorKind::Failed))
            }
        };
        self.log_call(session, name, !output.is_error, problem, started, false);
        if session.is_stopped() {
            // The stop may have come before this call had the screen, and then nobody else lets go of it.
            self.light.release(&session.id);
            // What a series of steps got done is worth telling, and how much of a text was typed.
            let rest = if matches!(problem, None | Some(ErrorKind::Stopped)) { output.parts } else { Vec::new() };
            output = self.stopped(session);
            output.parts.extend(rest);
        }
        // Last, so nothing gets around it, whatever a tool put its answer together from.
        for part in &mut output.parts {
            if let Part::Text(text) = part {
                *text = self.platform.hide(std::mem::take(text));
            }
        }
        output
    }

    pub(crate) fn log_call(&self, session: &Session, tool: &str, ok: bool, problem: Option<ErrorKind>, started: Instant, in_batch: bool) {
        let mut entry = json!({ "session": session.short_id(), "tool": tool, "ok": ok, "ms": started.elapsed().as_millis() as u64 });
        if let Some(kind) = problem {
            entry["code"] = kind.code().into();
        }
        if in_batch {
            entry["batch"] = true.into();
        }
        self.log(entry);
    }

    fn perform(&self, session: &Session, cancel: &Cancel, name: &str, args: Value) -> Result<Output> {
        let tool = self.tool(name).ok_or_else(|| Error::new(ErrorKind::Invalid, format!("Unknown tool {name}.")))?;
        let step = tool.prepare(args)?;
        let call = Call::new(self, session, cancel);
        let access = step.access();
        if access == Access::Free {
            return step.run(&call);
        }
        if !self.light.is_held_by(&session.id) {
            lock(&session.permission).lapse();
        }
        let _busy = self.light.work(&session.id, cancel)?;
        if access == Access::Look {
            return step.run(&call);
        }
        call.take_turn()?;
        let result = step.run(&call);
        call.end_turn();
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{element, rect};
    use crate::platform::Role;

    fn some(count: u64) -> Vec<Element> {
        (1..=count).map(|n| element(n, Role::Button, &n.to_string(), rect(0, 0, 1, 1))).collect()
    }

    #[test]
    fn a_ref_leads_back_to_its_window_and_element() {
        let mut refs = Refs::default();
        assert_eq!(refs.add(7, WindowId(7), some(2)).0, ["@s7:e1", "@s7:e2"]);
        assert!(refs.add(8, WindowId(7), Vec::new()).0.is_empty());
        assert_eq!(refs.add(12, WindowId(8), some(1)).0, ["@s12:e1"]);
        let (window, found) = refs.get("@s7:e2").unwrap();
        assert_eq!((window, found.name.as_str()), (WindowId(7), "2"));
        assert_eq!(refs.get("s12:e1").unwrap().0, WindowId(8));
    }

    #[test]
    fn what_is_added_after_the_end_is_let_go_at_once() {
        let mut refs = Refs { closed: true, ..Refs::default() };
        assert_eq!(refs.add(1, WindowId(1), some(2)), (Vec::new(), vec![ElementId(1), ElementId(2)]));
        assert!(refs.reads.is_empty());
    }

    #[test]
    fn numbers_start_somewhere_between_100_and_9999() {
        let numbers: Vec<u64> = (0..50).map(|_| first_read()).collect();
        assert!(numbers.iter().all(|number| (100..10_000).contains(number)), "{numbers:?}");
        assert!(numbers.iter().any(|number| *number != numbers[0]));
    }

    #[test]
    fn old_reads_are_let_go_and_their_refs_say_so() {
        let mut refs = Refs::default();
        refs.add(1, WindowId(1), some(600));
        assert!(refs.add(2, WindowId(1), some(400)).1.is_empty());
        assert_eq!(refs.add(3, WindowId(1), some(1)).1.len(), 600);
        assert_eq!(refs.get("@s1:e1").unwrap_err().kind, ErrorKind::Stale);
        assert!(refs.get("@s2:e400").is_ok());
        // The newest read stays, however large.
        assert_eq!(refs.add(4, WindowId(1), some(3000)).1.len(), 401);
        assert!(refs.get("@s4:e3000").is_ok());
    }

    #[test]
    fn what_is_not_a_ref_is_told_apart_from_an_old_one() {
        let refs = Refs::default();
        for wrong in ["", "Save", "@e4", "@s1", "@s1:e", "@sx:e1", "@s1:e-1"] {
            assert_eq!(refs.get(wrong).unwrap_err().kind, ErrorKind::Invalid, "{wrong}");
        }
        for old in ["@s1:e1", "@s1:e0"] {
            assert_eq!(refs.get(old).unwrap_err().kind, ErrorKind::Stale, "{old}");
        }
    }
}
