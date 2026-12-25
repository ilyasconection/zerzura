//! Whether a person is using the computer, and what the user said about that to each session.
//!
//! There is one mouse and one keyboard. A step that comes while the user is typing can send the user's words to the wrong
//! place, so the user is asked first. Nobody is asked while the computer is free.

use std::cell::Cell;
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use serde_json::{Value, json};

use crate::config::Config;
use crate::platform::Platform;
use crate::presence::{Answer, Question};
use crate::session::{Hub, Session};
use crate::{Cancel, Error, ErrorKind, Result, lock};

/// How long the user has to answer.
const TIME_TO_ANSWER: Duration = Duration::from_secs(120);
/// How soon a waiting call notices that the check was switched off, or that another question is over.
const LOOK_AGAIN: Duration = Duration::from_millis(500);
/// How soon an open question notices the same. Its call also waits this long after an answer.
const WATCH: Duration = Duration::from_millis(50);
/// The hand is still on the mouse right after an answer.
const AFTER_AN_ANSWER: Duration = Duration::from_secs(1);

const NO_YES: &str = "The user was asked whether you may use the screen now, and did not say yes.";
const LATER: &str = "Nothing was done. Do other work that needs no screen, and try again later. Do not repeat this step in a hurry.";

/// What the user said to one session.
#[derive(Default)]
pub(crate) struct Permission {
    /// It may go on while the user is there too.
    allowed: bool,
    /// It goes on as soon as the user is done, without another question.
    waits: bool,
    /// The user said no, or wrote something instead of a yes. Only another answer changes that.
    must_ask: bool,
    /// How many answers were no yes. Calls that were waiting for the same answer do not ask once more.
    refusals: u64,
    /// What the assistant is about to do, in its own words.
    task: Option<String>,
    /// The user was at work since this session last had the screen, so another window may be in front.
    pub(crate) interrupted: bool,
    /// When this session last had the screen.
    pub(crate) had_screen: Option<Instant>,
}

impl Permission {
    pub(crate) fn begin(&mut self, task: String) {
        self.task = Some(task);
    }

    /// The session let go of the screen for a while, and the user can have gone back to work since.
    pub(crate) fn lapse(&mut self) {
        self.allowed = false;
    }

    /// The work is done. A no stays, or an assistant could get rid of it this way.
    pub(crate) fn end(&mut self) {
        let Self { must_ask, refusals, interrupted, had_screen, .. } = *self;
        *self = Self { must_ask, refusals, interrupted, had_screen, ..Self::default() };
    }
}

/// The user at the computer.
pub(crate) struct Person {
    /// After this long without a touch the computer counts as free. Zero turns all of this off.
    quiet: Duration,
    longest_wait: Duration,
    file: PathBuf,
    asks_first: AtomicBool,
    answered: Mutex<Option<Answered>>,
}

/// To answer a question of Zerzura is no use of the computer, so what counts is what was there before.
struct Answered {
    until: Instant,
    before: Option<Instant>,
}

impl Answered {
    /// `before` is what [`Person::last_seen`] said when the question came up.
    fn now(before: Option<Instant>) -> Self {
        Self { until: Instant::now() + AFTER_AN_ANSWER, before }
    }

    /// For the next start, which has another clock. In milliseconds.
    fn write(&self) -> Value {
        let (now, today) = (Instant::now(), since_1970());
        let date =
            |at: Instant| (today + at.saturating_duration_since(now)).saturating_sub(now.saturating_duration_since(at)).as_millis() as u64;
        json!({ "until": date(self.until), "before": self.before.map(date) })
    }

    /// `None` as well when the clock was set back, because then this would hide what the user does now.
    fn read(kept: &Value) -> Option<Self> {
        let (now, today) = (Instant::now(), since_1970());
        let instant = |date: &Value| {
            let date = Duration::from_millis(date.as_u64()?);
            let ahead = date.saturating_sub(today);
            if ahead > AFTER_AN_ANSWER { None } else { (now + ahead).checked_sub(today.saturating_sub(date)) }
        };
        Some(Self { until: instant(&kept["until"])?, before: instant(&kept["before"]) })
    }
}

fn since_1970() -> Duration {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default()
}

impl Person {
    pub fn new(config: &Config) -> Self {
        let file = config.data_dir.join("in-use.json");
        let kept: Option<Value> = fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str(&text).ok());
        let asks_first = kept.as_ref().is_none_or(|kept| kept["askFirst"] != false);
        let answered = kept.and_then(|kept| Answered::read(&kept["answered"]));
        Self {
            quiet: config.in_use,
            longest_wait: config.in_use_wait,
            file,
            asks_first: AtomicBool::new(asks_first),
            answered: Mutex::new(answered),
        }
    }

    pub fn is_watched(&self) -> bool {
        !self.quiet.is_zero() && self.asks_first.load(Ordering::Acquire)
    }

    /// When the user last touched the mouse or the keyboard for something else than an answer.
    pub fn last_seen(&self, platform: &dyn Platform) -> Result<Option<Instant>> {
        let Some(ago) = platform.person_seen()? else { return Ok(None) };
        // Longer ago than the clock goes back.
        let Some(last) = Instant::now().checked_sub(ago) else { return Ok(None) };
        let answered = lock(&self.answered);
        Ok(match &*answered {
            Some(answer) if last <= answer.until => answer.before.map(|before| before.min(last)),
            _ => Some(last),
        })
    }

    pub fn answered(&self, before: Option<Instant>) {
        *lock(&self.answered) = Some(Answered::now(before));
    }

    /// The same for an answer after which Zerzura starts anew.
    pub fn answered_before_restart(&self, before: Option<Instant>) {
        let _ = self.write(self.asks_first.load(Ordering::Acquire), Some(&Answered::now(before)));
    }

    /// How long until the computer is free, when nobody touches it anymore. `None` when it is free.
    fn time_left(&self, platform: &dyn Platform) -> Result<Option<Duration>> {
        let last = self.last_seen(platform)?;
        Ok(last.and_then(|last| self.quiet.checked_sub(last.elapsed())).filter(|left| !left.is_zero()))
    }

    fn write(&self, asks_first: bool, answered: Option<&Answered>) -> std::io::Result<()> {
        let new = self.file.with_extension("json.new");
        fs::write(&new, json!({ "askFirst": asks_first, "answered": answered.map(Answered::write) }).to_string())?;
        fs::rename(&new, &self.file)
    }
}

/// Whether the user was at work since this session last had the screen, also when nothing had to wait for that: whoever left
/// a minute ago may have left another window in front.
pub(crate) fn was_there_since(hub: &Hub, session: &Session) -> Result<bool> {
    let (interrupted, had_screen) = {
        let permission = lock(&session.permission);
        (permission.interrupted, permission.had_screen)
    };
    if interrupted || !hub.person.is_watched() {
        return Ok(interrupted);
    }
    // Here an answer to a question counts too, because more can have been done around it.
    let platform: &dyn Platform = &*hub.platform;
    let last = platform.person_seen()?.and_then(|ago| Instant::now().checked_sub(ago));
    Ok(had_screen.zip(last).is_some_and(|(had, last)| last > had))
}

/// What has to happen before the next step.
enum Next {
    Go,
    Ask {
        in_use: bool,
    },
    /// The computer is free after this time at the earliest.
    Wait(Duration),
}

fn next(hub: &Hub, session: &Session) -> Result<Next> {
    if !hub.person.is_watched() {
        return Ok(Next::Go);
    }
    let left = hub.person.time_left(&*hub.platform)?;
    let permission = lock(&session.permission);
    Ok(match left {
        _ if permission.allowed => Next::Go,
        left if permission.must_ask => Next::Ask { in_use: left.is_some() },
        None => Next::Go,
        Some(left) if permission.waits => Next::Wait(left),
        Some(_) => Next::Ask { in_use: true },
    })
}

/// Whether nothing holds this session up right now. Returns at once.
pub(crate) fn may_go(hub: &Hub, session: &Session) -> Result<bool> {
    Ok(matches!(next(hub, session)?, Next::Go))
}

/// Returns once this session may use the screen, which can take minutes. So the caller lets others have it meanwhile.
/// `held_up` is how long this call was held up so far.
pub(crate) fn pass(hub: &Hub, session: &Session, cancel: &Cancel, held_up: &Cell<Duration>) -> Result<()> {
    let (started, before) = (Instant::now(), held_up.get());
    let refusals = lock(&session.permission).refusals;
    let mut resting = None;
    let result = loop {
        cancel.check()?;
        let next = match next(hub, session)? {
            Next::Go => break Ok(()),
            next => next,
        };
        let refused_meanwhile = {
            let mut permission = lock(&session.permission);
            permission.interrupted = true;
            permission.refusals != refusals
        };
        if refused_meanwhile {
            break Err(in_use(NO_YES));
        }
        let left = hub.person.longest_wait.saturating_sub(before + started.elapsed());
        if left.is_zero() {
            break Err(in_use("The user is still using the computer."));
        }
        // Nothing goes on, and the user should see that.
        resting.get_or_insert_with(|| hub.light.rest(&session.id));
        match next {
            Next::Go => {}
            Next::Wait(quiet) => cancel.sleep(quiet.min(LOOK_AGAIN).min(left))?,
            Next::Ask { in_use } => match ask(hub, session, cancel, in_use, left) {
                Some(Ok(())) => {}
                Some(Err(e)) => break Err(e),
                None => cancel.sleep(LOOK_AGAIN.min(left))?,
            },
        }
    };
    held_up.set(before + started.elapsed());
    result
}

/// `None` when another question is still open. A yes and a wish to wait are remembered. When nobody answers and nobody touches
/// the computer either, the question goes away as soon as the computer counts as free. Everything else is an error.
fn ask(hub: &Hub, session: &Session, cancel: &Cancel, is_in_use: bool, left: Duration) -> Option<Result<()>> {
    let strings = hub.strings;
    let (task, must_ask) = {
        let permission = lock(&session.permission);
        (permission.task.clone(), permission.must_ask)
    };
    let before = hub.person.last_seen(&*hub.platform).ok().flatten();
    // After a no, silence is not enough.
    let goes_on = is_in_use && !must_ask;
    let idle = before.map(|before| before.elapsed());
    let last_used = is_in_use.then(|| idle.unwrap_or_default());
    let question = Question {
        text: strings.may_use_screen(session.client(), task.as_deref(), last_used, goes_on.then_some(hub.person.quiet)),
        choices: vec![strings.allow.into(), strings.wait_for_me.into(), strings.not_now.into()],
        allow_text: true,
        read_aloud: false,
        timeout: TIME_TO_ANSWER.min(left),
    };
    let (closing, is_answered, is_free) = (Cancel::new(), AtomicBool::new(false), AtomicBool::new(false));
    let answer = thread::scope(|scope| {
        scope.spawn(|| {
            while !is_answered.load(Ordering::Acquire) {
                let is_over = cancel.sleep(WATCH).is_err();
                let now_free = !hub.person.is_watched() || goes_on && matches!(hub.person.time_left(&*hub.platform), Ok(None));
                if is_over || now_free {
                    is_free.store(!is_over, Ordering::Release);
                    return closing.cancel();
                }
            }
        });
        let answer = hub.ask_if_free(&question, &closing);
        is_answered.store(true, Ordering::Release);
        answer
    })?;
    let log = |word: &str| {
        let seconds = idle.map(|idle| idle.as_secs());
        hub.log(json!({ "session": session.short_id(), "event": "in-use", "answer": word, "last_used_seconds": seconds }));
    };
    let answer = match answer {
        _ if cancel.is_cancelled() => return Some(Err(Error::stopped())),
        Ok(answer) => answer,
        Err(e) if e.kind == ErrorKind::Stopped && is_free.load(Ordering::Acquire) => {
            log("left");
            return Some(Ok(()));
        }
        Err(e) if e.kind == ErrorKind::Stopped => return Some(Err(e)),
        Err(e) => return Some(Err(in_use(&format!("The user must be asked first, but could not be: {}", e.message)))),
    };
    let (choice, words) = answer.parts();
    let denied = |text: String| Err(Error::new(ErrorKind::Denied, text));
    let mut permission = lock(&session.permission);
    let mut remember = |allowed, waits, must_ask| {
        (permission.allowed, permission.waits, permission.must_ask) = (allowed, waits, must_ask);
    };
    // Words can hold a condition, so they are for the assistant to read and never count as a yes.
    let (word, result) = if !words.is_empty() {
        remember(false, false, true);
        let text = format!("The user did not allow you to use the screen, but wrote: \"{words}\". Nothing was done. Go by that.");
        ("words", denied(text))
    } else if choice == strings.allow {
        remember(true, false, false);
        hub.person.answered(before);
        ("allow", Ok(()))
    } else if choice == strings.wait_for_me {
        remember(false, true, false);
        ("wait", Ok(()))
    } else if choice == strings.not_now {
        remember(false, false, true);
        let text = "The user does not want you to use the screen now. Nothing was done. Do not try another way. Tell the user.";
        ("no", denied(text.into()))
    } else {
        // What the user did meanwhile still counts, also the click that closed the question.
        let word = if answer == Answer::Closed { "closed" } else { "none" };
        (word, Err(in_use(NO_YES)))
    };
    permission.refusals += u64::from(result.is_err());
    drop(permission);
    log(word);
    Some(result)
}

fn in_use(what: &str) -> Error {
    Error::new(ErrorKind::InUse, format!("{what} {LATER}"))
}

impl Hub {
    /// Whether the user is asked first while using the computer. `None` when the settings turned that off for good.
    pub fn asks_first(&self) -> Option<bool> {
        (!self.person.quiet.is_zero()).then(|| self.person.is_watched())
    }

    /// Counts at once, also for a call that is waiting, and after a restart.
    pub fn ask_first(&self, asks_first: bool) {
        self.person.asks_first.store(asks_first, Ordering::Release);
        let is_kept = self.person.write(asks_first, None).is_ok();
        self.log(json!({ "event": "in-use-switched", "on": asks_first, "kept": is_kept }));
    }
}
