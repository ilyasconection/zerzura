//! The tools an assistant can call. A new group of tools is a new file here plus one line in [`all`];
//! the server needs no change.

use std::cell::Cell;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

use crate::hand::{Hand, Pace, Permit};
use crate::mode::{Effect, Mode};
use crate::platform::{Display, Element, Platform, Point, Rect, Window, WindowId};
use crate::presence::{Answer, Light, Question};
use crate::session::{Hub, Session};
use crate::settle::{Calm, settle};
use crate::strings::Request;
use crate::turn::Turn;
use crate::{Cancel, Error, ErrorKind, Result, in_use, lock};

mod act;
mod app;
mod ask;
mod batch;
mod files;
mod guide;
mod look;
mod mode;
mod picture;
mod read;
mod recipe;
mod record;
mod secret;
mod text;

use look::Find;

/// How long the user has to allow a step.
const TIME_TO_ALLOW: Duration = Duration::from_secs(120);
/// How long it may take to notice that the stop button is gone. Asking for it before every single key would
/// make typing slow.
const LOOK_FOR_BUTTON: Duration = Duration::from_millis(100);

/// Tools that belong together, and what the assistant should know about them.
pub struct Group {
    pub advice: &'static str,
    pub tools: Vec<Tool>,
}

/// Whoever keeps no secrets here does not need these.
pub fn for_secrets() -> Group {
    secret::group()
}

pub fn all() -> Vec<Group> {
    vec![
        guide::group(),
        look::group(),
        read::group(),
        text::group(),
        act::group(),
        app::group(),
        files::group(),
        record::group(),
        batch::group(),
        recipe::group(),
        ask::group(),
        mode::group(),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Leaves the screen alone. Works without a stop button.
    Free,
    /// Only looks, so it does not wait for other sessions.
    Look,
    /// Uses the screen, so it waits for its turn.
    Act,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Part {
    Text(String),
    Png(Vec<u8>),
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Output {
    pub parts: Vec<Part>,
    pub is_error: bool,
}

impl Output {
    pub fn text(text: impl Into<String>) -> Self {
        Self { parts: vec![Part::Text(text.into())], is_error: false }
    }
    pub fn error(text: impl Into<String>) -> Self {
        Self { is_error: true, ..Self::text(text) }
    }
}

/// What a step is aimed at, for the question to the user.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Subject {
    /// The name of what is clicked, or the whole command.
    pub what: String,
    pub folder: Option<String>,
    pub window: Option<WindowId>,
    /// What it would do, as far as that can be recognised.
    pub effect: Option<Effect>,
    /// The app did not say what is there, so nothing could be recognised.
    pub unread: bool,
}

/// The arguments of one tool, and what the tool does with them.
pub trait Task: DeserializeOwned + Send + 'static {
    fn access(&self) -> Access {
        Access::Act
    }
    /// Finds what is wrong with the arguments before anything is done.
    fn check(&self) -> Result<()> {
        Ok(())
    }
    /// Only asked in safe mode.
    fn subject(&self, _call: &Call) -> Result<Subject> {
        Ok(Subject::default())
    }
    fn run(self, call: &Call) -> Result<Output>;
}

/// A task without its type.
pub trait Ready: Send {
    fn access(&self) -> Access;
    fn subject(&self, call: &Call) -> Result<Subject>;
    /// Whether the yes for what was there before also counts for what is there now.
    fn is_same(&self, before: &Subject, now: &Subject) -> bool {
        before == now
    }
    fn run(self: Box<Self>, call: &Call) -> Result<Output>;
}

impl<T: Task> Ready for T {
    fn access(&self) -> Access {
        Task::access(self)
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        Task::subject(self, call)
    }
    fn run(self: Box<Self>, call: &Call) -> Result<Output> {
        Task::run(*self, call)
    }
}

type Prepare = Box<dyn Fn(Value) -> Result<Box<dyn Ready>> + Send + Sync>;

pub struct Tool {
    pub name: &'static str,
    about: &'static str,
    properties: Value,
    required: &'static [&'static str],
    /// It changes the screen: it waits for calm afterwards and takes `then` and `effect`.
    changes: bool,
    only_looks: bool,
    in_batch: bool,
    prepare: Prepare,
}

impl Tool {
    /// A tool that changes the screen.
    pub fn new<T: Task>(name: &'static str, about: &'static str, properties: Value, required: &'static [&'static str]) -> Self {
        let prepare = |args| {
            let task: T = parse(args)?;
            task.check()?;
            Ok(Box::new(task) as Box<dyn Ready>)
        };
        Self { name, about, properties, required, changes: true, only_looks: false, in_batch: true, prepare: Box::new(prepare) }
    }
    /// It leaves the screen as it is.
    pub fn changes_nothing(self) -> Self {
        Self { changes: false, ..self }
    }
    /// It changes nothing anywhere.
    pub fn only_looks(self) -> Self {
        Self { changes: false, only_looks: true, ..self }
    }
    pub fn not_in_batch(self) -> Self {
        Self { in_batch: false, ..self }
    }
    /// For a tool that needs more than its arguments, such as something it shares with other tools.
    pub fn prepared_by(self, prepare: Prepare) -> Self {
        Self { prepare, ..self }
    }

    pub fn definition(&self) -> Value {
        let mut properties = self.properties.clone();
        if self.changes {
            properties["then"] = json!({ "type": "object", "description": "See the result: {screenshot: true} and/or {find: {…}}" });
            // A series of steps says it at each step.
            if self.in_batch {
                properties["effect"] = json!({ "enum": ["pay", "delete", "send", "install", "security"] });
            }
        }
        let mut schema = json!({ "type": "object", "properties": properties, "additionalProperties": false });
        if !self.required.is_empty() {
            schema["required"] = json!(self.required);
        }
        let mut tool = json!({ "name": self.name, "description": self.about, "inputSchema": schema });
        if self.only_looks {
            tool["annotations"] = json!({ "readOnlyHint": true });
        }
        tool
    }

    /// Checks everything that can be checked before anything is done.
    pub fn prepare(&self, mut args: Value) -> Result<Step> {
        let wrong = |e: Error| Error::new(e.kind, format!("{}: {} Nothing was done.", self.name, e.message.trim_end()));
        if args.is_null() {
            args = json!({});
        }
        let extra = if self.changes { Extra::take(&mut args).map_err(wrong)? } else { Extra::default() };
        let ready = (self.prepare)(args).map_err(wrong)?;
        Ok(Step { changes: self.changes, in_batch: self.in_batch, extra, ready })
    }
}

fn parse<T: DeserializeOwned>(args: Value) -> Result<T> {
    serde_json::from_value(args).map_err(|e| invalid(format!("{e}.")))
}

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Invalid, message)
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
struct Then {
    screenshot: bool,
    find: Option<Find>,
}

/// What every tool that changes the screen takes besides its own arguments.
#[derive(Default)]
struct Extra {
    then: Then,
    effect: Option<Effect>,
}

impl Extra {
    fn take(args: &mut Value) -> Result<Self> {
        let Some(args) = args.as_object_mut() else { return Err(invalid("The arguments must be an object.")) };
        let then: Then = args.remove("then").map(parse).transpose()?.unwrap_or_default();
        if let Some(find) = &then.find {
            find.check()?;
        }
        Ok(Self { then, effect: args.remove("effect").map(parse).transpose()? })
    }
}

/// A call that is ready to go.
pub struct Step {
    changes: bool,
    in_batch: bool,
    extra: Extra,
    ready: Box<dyn Ready>,
}

impl Step {
    pub fn access(&self) -> Access {
        self.ready.access()
    }

    /// The caller has already seen to the stop button and the turn, as far as [`Step::access`] asks for them.
    pub fn run(self, call: &Call) -> Result<Output> {
        if self.access() == Access::Free {
            return self.ready.run(call);
        }
        call.check()?;
        if self.changes {
            call.allowed(&*self.ready, self.extra.effect)?;
            call.check()?;
        }
        let mut output = self.ready.run(call)?;
        // Also after a batch that failed: that is when a look at the screen helps most.
        if self.changes {
            call.follow_up(self.extra.then, &mut output);
        }
        Ok(output)
    }
}

/// Lets work go on while nobody stopped it and the user can still stop it.
struct Watch<'a> {
    cancel: &'a Cancel,
    light: &'a Light,
    /// When the stop button was last seen.
    seen: Mutex<Option<Instant>>,
}

impl Watch<'_> {
    fn look(&self) -> Result<()> {
        let visible = self.light.is_visible();
        *lock(&self.seen) = visible.then(Instant::now);
        // A stop may have come meanwhile.
        self.cancel.check()?;
        if visible {
            return Ok(());
        }
        Err(Error::new(ErrorKind::Failed, "The stop button is no longer on the screen, so nothing more was done. Try again."))
    }
}

impl Permit for Watch<'_> {
    fn check(&self) -> Result<()> {
        self.cancel.check()?;
        let recently = lock(&self.seen).is_some_and(|seen| seen.elapsed() < LOOK_FOR_BUTTON);
        if recently { Ok(()) } else { self.look() }
    }
    fn sleep(&self, time: Duration) -> Result<()> {
        self.cancel.sleep(time)
    }
}

/// Why a step has to say which window it means.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Lost {
    /// The session's own window could not be brought back, so what is in front may be another session's.
    ToAnother,
    /// The same, but after the user was at work.
    ToUser,
    /// The session had no window yet, and the user was at work. So what has the keyboard is most likely the user's.
    NeverHad,
}

/// Everything a tool can reach while it runs.
pub struct Call<'a> {
    pub hub: &'a Hub,
    pub session: &'a Session,
    pub cancel: &'a Cancel,
    watch: Watch<'a>,
    /// How much longer this call may wait in all, when that is limited.
    patience: Cell<Option<Duration>>,
    lost: Cell<Option<Lost>>,
    /// The screen, for a call that uses it.
    turn: Cell<Option<Turn>>,
    /// Since when.
    began: Cell<Option<Instant>>,
    /// The user was at work since this session last had the screen, so a place on it may show something else by now.
    after_user: Cell<bool>,
    /// What was in front before the last step of a series.
    front_before: Cell<Option<WindowId>>,
    /// How long this call was held up so far because the user was using the computer.
    held_up: Cell<Duration>,
}

impl<'a> Call<'a> {
    pub fn new(hub: &'a Hub, session: &'a Session, cancel: &'a Cancel) -> Self {
        let watch = Watch { cancel, light: &hub.light, seen: Mutex::default() };
        Self {
            hub,
            session,
            cancel,
            watch,
            patience: Cell::new(None),
            lost: Cell::new(None),
            turn: Cell::new(None),
            began: Cell::new(None),
            after_user: Cell::new(false),
            front_before: Cell::new(None),
            held_up: Cell::new(Duration::ZERO),
        }
    }

    pub fn platform(&self) -> &'a dyn Platform {
        &*self.hub.platform
    }

    pub fn hand(&self) -> Hand<'_> {
        Hand { platform: self.platform(), cancel: &self.watch, pace: Pace::default() }
    }

    /// Right before everything that reaches the desktop, after the last question to the system: not stopped, and
    /// the user can still stop it.
    pub fn check(&self) -> Result<()> {
        self.cancel.check()?;
        self.watch.look()
    }

    /// From here on, all waiting together takes at most this long.
    pub(crate) fn limit_waiting(&self, most: Duration) {
        self.patience.set(Some(most));
    }

    /// Waits for something in the way of `wait`, which gets the time it has. That can be less than `wanted`.
    pub(crate) fn wait<T>(&self, wanted: Duration, wait: impl FnOnce(Duration) -> T) -> T {
        let Some(left) = self.patience.get() else { return wait(wanted) };
        let started = Instant::now();
        let result = wait(wanted.min(left));
        self.patience.set(Some(left.saturating_sub(started.elapsed())));
        result
    }

    /// Returns when the user is not using the computer, or does not mind.
    pub(crate) fn pass(&self) -> Result<()> {
        in_use::pass(self.hub, self.session, self.cancel, &self.held_up)
    }

    /// Waits for the screen, and first for the user. Others can have the screen in the meantime.
    pub(crate) fn take_turn(&self) -> Result<()> {
        loop {
            self.pass()?;
            let turn = self.hub.turns.take(&self.session.id, self.cancel)?;
            // Waiting for others can take minutes, and the user can be back by now.
            match in_use::may_go(self.hub, self.session) {
                Ok(true) => {
                    let follows_another = turn.follows_another();
                    self.turn.set(Some(turn));
                    return self.begin_turn(follows_another);
                }
                Ok(false) => turn.give_back(),
                Err(e) => {
                    turn.give_back();
                    return Err(e);
                }
            }
        }
    }

    /// Before each step of a series, because the user can be back.
    pub(crate) fn next_step(&self) -> Result<()> {
        let front = self.platform().foreground()?;
        if in_use::may_go(self.hub, self.session)? {
            self.front_before.set(front);
            return Ok(());
        }
        // Either the last step or the user can have brought another window to the front.
        let is_mine = front.is_some() && (front == self.session.window() || front == self.front_before.get());
        if is_mine {
            self.session.set_window(front);
        }
        lock(&self.session.permission).had_screen = Some(Instant::now());
        drop(self.turn.take());
        self.take_turn()?;
        if !is_mine {
            self.lost.set(Some(Lost::ToUser));
        }
        Ok(())
    }

    fn begin_turn(&self, follows_another: bool) -> Result<()> {
        let after_user = in_use::was_there_since(self.hub, self.session)?;
        self.after_user.set(after_user);
        self.began.set(Some(Instant::now()));
        match self.session.window() {
            Some(window) if (follows_another || after_user) && self.platform().foreground()? != Some(window) => {
                let open = self.platform().windows()?.iter().any(|w| w.id == window);
                self.check()?;
                if !open || self.platform().focus_window(window).is_err() {
                    self.session.set_window(None);
                    self.lost.set(Some(if after_user { Lost::ToUser } else { Lost::ToAnother }));
                }
            }
            None if after_user => self.lost.set(Some(Lost::NeverHad)),
            _ => {}
        }
        lock(&self.session.permission).interrupted = false;
        Ok(())
    }

    /// The session goes on in the window that is in front now, such as a dialog it opened. Another session's
    /// window only counts when this one named it, and one that the user may have gone to does not count.
    pub(crate) fn end_turn(&self) {
        // Without it, somebody else is using the screen.
        let Some(_turn) = self.turn.take() else { return };
        lock(&self.session.permission).had_screen = Some(Instant::now());
        if let Ok(Some(front)) = self.platform().foreground()
            && self.lost.get().is_none()
            && !self.platform().is_own(front)
            && (self.session.window() == Some(front) || !self.hub.is_anothers(front, self.session))
        {
            if self.user_came() && !self.is_same_app(front) {
                lock(&self.session.permission).interrupted = true;
            } else {
                self.session.set_window(Some(front));
            }
        }
    }

    /// Whether the user did something during this turn, other than answering a question.
    fn user_came(&self) -> bool {
        let last = if self.hub.person.is_watched() { self.hub.person.last_seen(self.platform()) } else { Ok(None) };
        self.began.get().is_some_and(|began| last.map_or(true, |last| last.is_some_and(|last| last > began)))
    }

    /// Whether this window belongs to the program the session works in.
    fn is_same_app(&self, window: WindowId) -> bool {
        let Some(mine) = self.session.window() else { return false };
        let Ok(windows) = self.platform().windows() else { return mine == window };
        let pid = |id: WindowId| windows.iter().find(|other| other.id == id).map(|window| window.pid);
        mine == window || pid(mine).is_some_and(|mine| pid(window) == Some(mine))
    }

    /// For a step that says a place and no window. What the session saw there can be gone by now.
    pub fn is_still_there(&self, window: Option<WindowId>) -> Result<()> {
        self.not_anothers(window)?;
        if self.after_user.get() && (window.is_none() || window != self.session.window()) {
            let message = "The user was using the computer since you last looked, so something else may be at this place now. Nothing was done. \
                           Look again, then pass window_id or a ref.";
            return Err(Error::new(ErrorKind::Stale, message));
        }
        Ok(())
    }

    /// The step says itself which window it is for.
    pub fn named(&self, window: WindowId) {
        self.lost.set(None);
        self.session.set_window(Some(window));
    }

    /// The window to look at when none is named.
    pub fn front(&self) -> Result<WindowId> {
        let mine = self.session.window();
        let front = self.platform().foreground()?.filter(|window| !self.platform().is_own(*window));
        let window = if self.hub.turns.was_last(&self.session.id) { front.or(mine) } else { mine.or(front) };
        window.ok_or_else(|| Error::new(ErrorKind::NotFound, "No window is in front. Pass window_id from desktop_list_windows."))
    }

    /// The window that is meant, or the one in front when none is named.
    pub fn window(&self, id: Option<u64>, app: Option<&str>) -> Result<WindowId> {
        if let Some(id) = id.map(WindowId) {
            if self.platform().is_own(id) {
                return Err(Error::new(ErrorKind::Denied, "This window belongs to Zerzura and is for the user only. Nothing was done."));
            }
            let known = self.platform().windows()?.iter().any(|w| w.id == id) || self.platform().foreground()? == Some(id);
            let missing =
                || Error::new(ErrorKind::NotFound, format!("Window {} is not open. Nothing was done. See desktop_list_windows.", id.0));
            return if known { Ok(id) } else { Err(missing()) };
        }
        let Some(app) = app else { return self.front() };
        let windows = self.platform().windows()?;
        match look::of_app(&windows, app)[..] {
            [] => Err(Error::new(
                ErrorKind::NotFound,
                format!("No window of {app:?} is open. Nothing was done. See desktop_list_windows, or start it with desktop_launch."),
            )),
            [only] => Ok(only.id),
            ref several => Err(Error::new(
                ErrorKind::Ambiguous,
                format!(
                    "{} windows match {app:?}. Nothing was done. Pass one of these as window_id:\n{}",
                    several.len(),
                    look::lines(several)
                ),
            )),
        }
    }

    pub fn details(&self, id: WindowId) -> Result<Option<Window>> {
        Ok(self.platform().windows()?.into_iter().find(|window| window.id == id))
    }

    /// Brings the window this step is aimed at to the front.
    pub fn enter(&self, window: WindowId) -> Result<()> {
        if self.platform().foreground()? != Some(window) {
            self.check()?;
            self.platform().focus_window(window)?;
        }
        self.named(window);
        Ok(())
    }

    /// Like [`Call::enter`], for one element of the window. When it can be reached as it is, for example in an
    /// open menu, nothing is raised, because that would close the menu.
    pub fn reveal(&self, window: WindowId, element: &Element) -> Result<()> {
        let (platform, at) = (self.platform(), element.bounds.center());
        let front = platform.foreground()?;
        let reachable = front != Some(window) && front.is_some() && platform.window_at(at)? == front && platform.is_at(element.id, at)?;
        if reachable {
            self.named(window);
            return Ok(());
        }
        self.enter(window)
    }

    /// For a step that names no window: it would reach whatever is there, which must not be another session's.
    pub fn not_anothers(&self, window: Option<WindowId>) -> Result<()> {
        let lost = match self.lost.get() {
            Some(Lost::ToAnother) => {
                "Your window is gone, and another session used the screen since. Nothing was done. Look again, then pass window_id or a ref."
            }
            Some(Lost::ToUser) => {
                "The user was using the computer, so the window in front may be the user's. Nothing was done. Look again, then pass window_id \
                 or a ref."
            }
            Some(Lost::NeverHad) | None => "",
        };
        if !lost.is_empty() {
            return Err(Error::new(ErrorKind::Stale, lost));
        }
        let anothers = |window| self.session.window() != Some(window) && self.hub.is_anothers(window, self.session);
        if window.is_some_and(anothers) {
            return Err(Error::new(
                ErrorKind::Covered,
                "Another session is working in the window that is there now. Nothing was done. Pass the window_id you mean.",
            ));
        }
        Ok(())
    }

    /// The same for keys that name no window. They go to whatever has the keyboard.
    pub fn keys_are_not_anothers(&self, window: Option<WindowId>) -> Result<()> {
        if self.lost.get() == Some(Lost::NeverHad) {
            self.lost.set(Some(Lost::ToUser));
        }
        self.not_anothers(window)
    }

    /// This session filled the clipboard.
    pub fn clipboard_written(&self) {
        self.hub.clipboard_written(self.session);
    }

    /// Fails when another session replaced what this one had put on the clipboard.
    pub fn clipboard_is_mine(&self) -> Result<()> {
        if self.hub.lost_clipboard(self.session) {
            let text =
                "Another session filled the clipboard after you did. Nothing was done. Copy again, in one desktop_batch with what uses it.";
            return Err(Error::new(ErrorKind::Stale, text));
        }
        Ok(())
    }

    fn allowed(&self, ready: &dyn Ready, declared: Option<Effect>) -> Result<()> {
        if self.hub.config.mode == Mode::Bypass {
            return Ok(());
        }
        let denied = |message: &str| Err(Error::new(ErrorKind::Denied, message));
        let subject = ready.subject(self)?;
        let window = subject.window.map(|id| self.details(id)).transpose()?.flatten();
        if window.as_ref().is_some_and(|window| window.elevated) {
            return denied(
                "This app runs as administrator, which is left to the user in safe mode. Nothing was done. Ask the user to do this step.",
            );
        }
        // What the assistant says can only add a question. It never takes one away or makes it sound better.
        if subject.effect.is_none() && declared.is_none() && !subject.unread {
            return Ok(());
        }
        let strings = self.hub.strings;
        let front = self.platform().foreground()?;
        let question = Question {
            text: strings.may_i(&Request {
                found: subject.effect,
                said: declared,
                unread: subject.unread,
                what: &subject.what,
                folder: subject.folder.as_deref().unwrap_or_default(),
                window: window.as_ref().map_or("", |window| &window.title),
            }),
            choices: vec![strings.allow.into(), strings.refuse.into()],
            allow_text: true,
            read_aloud: false,
            timeout: TIME_TO_ALLOW,
        };
        let answer = self.hub.ask(&question, self.cancel).map_err(|e| match e.kind {
            ErrorKind::Stopped => e,
            _ => Error::new(
                ErrorKind::Denied,
                format!("The user must allow this step first, but could not be asked: {} Nothing was done.", e.message),
            ),
        })?;
        // Words can hold a condition, so they are for the assistant to read and never count as a yes.
        let (choice, words) = answer.parts();
        let yes = choice == strings.allow && words.is_empty();
        let word = |effect: Option<Effect>| effect.map(|effect| format!("{effect:?}").to_lowercase());
        self.hub.log(json!({
            "event": "asked-to-allow",
            "effect": word(subject.effect),
            "said": word(declared),
            "unread": subject.unread,
            "allowed": yes,
        }));
        if answer == Answer::TimedOut {
            return denied("The user did not answer in time, so this step was not done. Do not try another way. Tell the user.");
        }
        if !words.is_empty() {
            return denied(&format!(
                "This step was not done. Instead of allowing it, the user wrote: \"{words}\". Go by that. Do not try another way."
            ));
        }
        if !yes {
            return denied("The user did not allow this step, so it was not done. Do not try another way. Tell the user.");
        }
        // The question took the focus, and minutes may have passed. A step that leaves the screen alone waited for
        // no turn, so another session may be typing by now.
        if let Some(front) = front
            && self.hub.turns.was_last(&self.session.id)
            && self.platform().foreground()? != Some(front)
        {
            self.check()?;
            self.platform().focus_window(front)?;
        }
        if !ready.is_same(&subject, &ready.subject(self)?) {
            return Err(Error::new(ErrorKind::Stale, "The screen changed while the user was answering. Nothing was done. Look again."));
        }
        Ok(())
    }

    /// Waits for calm and adds what the caller wants to see. The step itself is done, so whatever
    /// goes wrong here is only told, and a stop leaves the rest out.
    fn follow_up(&self, then: Then, output: &mut Output) {
        let mut add = |what: &str, result: Result<Output>| match result {
            Ok(seen) => output.parts.extend(seen.parts),
            Err(e) if e.kind == ErrorKind::Stopped => {}
            Err(e) => output.parts.push(Part::Text(format!("The step was done, but {what} failed: {e}"))),
        };
        add(
            "waiting for a calm screen",
            self.settle(Calm::default()).map(|calm| if calm { Output::default() } else { Output::text("The screen is still changing.") }),
        );
        if let Some(find) = then.find.filter(|_| !self.cancel.is_cancelled()) {
            add("then.find", find.run(self));
        }
        if then.screenshot && !self.cancel.is_cancelled() {
            add("then.screenshot", look::Screenshot::default().run(self));
        }
    }

    /// Whether the window in front stopped changing in time.
    pub fn settle(&self, calm: Calm) -> Result<bool> {
        self.settle_window(self.platform().foreground()?, calm)
    }

    /// Watches the main screen when the window cannot be seen.
    pub fn settle_window(&self, window: Option<WindowId>, calm: Calm) -> Result<bool> {
        // Only compares the pictures, so nothing needs to be covered, and that would take time.
        settle(self.hub.platform.uncovered(), self.calm_area(window)?, calm, self.cancel)
    }

    fn calm_area(&self, window: Option<WindowId>) -> Result<Rect> {
        let displays = self.platform().displays()?;
        let main = displays.iter().find(|display| display.primary).or(displays.first()).map(|display| display.bounds).unwrap_or_default();
        let front = window.map(|id| self.details(id)).transpose()?.flatten();
        let on_screen = |area: Rect| displays.iter().any(|display| !display.bounds.intersect(&area).is_empty());
        let area = front.filter(|window| !window.minimized && on_screen(window.bounds)).map_or(main, |window| window.bounds);
        let ours = self.hub.presence.moving_area().map(|ours| area.intersect(&ours)).filter(|ours| !ours.is_empty());
        Ok(ours.map_or(area, |ours| {
            let above = Rect { bottom: ours.top, ..area };
            let below = Rect { top: ours.bottom, ..area };
            if above.height() >= below.height() { above } else { below }
        }))
    }

    /// What has the focus. Nothing when the app does not tell. Its id is let go at once and cannot be used.
    pub fn focus(&self) -> Result<Option<Element>> {
        let focused = self.platform().focused()?;
        if let Some(focused) = &focused {
            self.platform().forget(&[focused.id]);
        }
        Ok(focused)
    }

    /// The same, for when it does not matter why it is not known.
    pub fn focused(&self) -> Option<Element> {
        self.focus().ok().flatten()
    }

    /// Gives the elements refs and describes them, one per line.
    pub fn tell(&self, window: WindowId, elements: Vec<Element>) -> String {
        let shown = elements.clone();
        let names = self.hub.keep_refs(self.session, window, elements);
        names.iter().zip(&shown).map(|(name, element)| crate::find::describe(name, element)).collect::<Vec<_>>().join("\n")
    }

    pub fn screen_with(&self, at: Option<Point>) -> Result<Display> {
        let displays = self.platform().displays()?;
        let there = at.and_then(|at| displays.iter().find(|display| display.bounds.contains(at)));
        there
            .or_else(|| displays.iter().find(|display| display.primary))
            .or(displays.first())
            .cloned()
            .ok_or_else(|| Error::new(ErrorKind::NotFound, "No screen is on. Nothing was done."))
    }
}
