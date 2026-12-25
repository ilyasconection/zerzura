//! What the user sees of Zerzura: whether it is working, its stop button, and its questions.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use crate::platform::Rect;
use crate::{Cancel, Error, ErrorKind, Result, admin, lock};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    /// A session uses the screen right now.
    Working,
    /// Nothing moves, but a session is not finished with the screen.
    Holding,
    /// The user is asked something.
    Waiting,
    /// Nobody uses the screen, so the user can have it.
    Done,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    pub text: String,
    /// The buttons, two to four.
    pub choices: Vec<String>,
    /// Also offer `Strings::other`, which opens a field for an answer in the user's own words. True for every
    /// question of an assistant. Only for what Zerzura itself offers, such as an update, it makes no sense.
    pub allow_text: bool,
    pub read_aloud: bool,
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Answer {
    Choice { choice: String, text: Option<String> },
    Text(String),
    Closed,
    TimedOut,
}

impl Answer {
    /// The button that was pressed, and what the user wrote. Empty when there is none.
    pub fn parts(&self) -> (&str, &str) {
        match self {
            Self::Choice { choice, text } => (choice, text.as_deref().unwrap_or_default().trim()),
            Self::Text(text) => ("", text.trim()),
            Self::Closed | Self::TimedOut => ("", ""),
        }
    }
}

pub type StopHandler = Arc<dyn Fn() + Send + Sync>;

/// One implementation per system, made outside this crate.
pub trait Presence: Send + Sync {
    /// Called once, before anything is shown. Call the handler when the user presses stop, from any
    /// thread: it returns at once and never calls back into this trait.
    fn on_stop(&self, stop: StopHandler);
    /// Returns once the user can see this state, stop button included, and fails when that did not work.
    /// Always called from the same thread. Must not take longer than a few seconds.
    fn show(&self, state: State) -> Result<()>;
    /// Whether the stop button can be seen and pressed right now. Asked before every action, so it must be quick.
    fn is_visible(&self) -> bool;
    /// Where something of ours keeps moving. It must not count as a change of the screen.
    fn moving_area(&self) -> Option<Rect> {
        None
    }
    /// Returns after `question.timeout` at the latest, and at once when cancelled. Words that the user had begun to write come
    /// back as `Answer::Text` then, because they are most likely no yes.
    fn ask(&self, question: &Question, cancel: &Cancel) -> Result<Answer>;
}

/// For systems where nothing can be shown yet. No stop button means that nothing is done.
pub struct Absent;

impl Presence for Absent {
    fn on_stop(&self, _stop: StopHandler) {}
    fn show(&self, _state: State) -> Result<()> {
        Err(Error::new(ErrorKind::Unsupported, "This build has no stop button."))
    }
    fn is_visible(&self) -> bool {
        false
    }
    fn ask(&self, _question: &Question, _cancel: &Cancel) -> Result<Answer> {
        Err(Error::new(ErrorKind::Unsupported, "This build cannot show questions."))
    }
}

/// A session that uses the screen.
#[derive(Default)]
struct Hold {
    running: usize,
    /// Something of it goes on between its calls.
    kept: usize,
    /// The session let go of the screen while something of it still went on.
    released: bool,
    /// When it no longer counts, while nothing is running.
    until: Option<Instant>,
}

#[derive(Default)]
struct Board {
    holds: HashMap<String, Hold>,
    questions: usize,
    /// What the user sees. `None` while nothing is on the screen.
    shown: Option<State>,
    /// Requests to be seen, and how many of them were tried.
    wanted: u64,
    tried: u64,
    problem: Option<Error>,
    /// How often something was shown or taken away.
    shows: u64,
    closing: bool,
}

impl Board {
    fn state(&self) -> Option<State> {
        if self.questions > 0 {
            Some(State::Waiting)
        } else if self.holds.values().any(|hold| hold.running > 0) {
            Some(State::Working)
        } else if !self.holds.is_empty() {
            Some(State::Holding)
        } else {
            None
        }
    }
}

struct Shared {
    presence: Arc<dyn Presence>,
    board: Mutex<Board>,
    changed: Condvar,
    hold: Duration,
}

/// Keeps what the user sees in step with what the sessions do.
pub struct Light(Arc<Shared>);

/// Longest wait for the stop button to appear.
const APPEAR: Duration = Duration::from_secs(20);

/// The session is working until this is dropped.
pub struct Busy<'a> {
    light: &'a Light,
    session: String,
}

/// The stop button stays for what goes on between the calls of a session, until this is dropped.
pub struct Keep {
    shared: Arc<Shared>,
    session: String,
}

/// The session waits for the user until this is dropped.
pub struct Resting<'a> {
    light: &'a Light,
    session: String,
}

/// The user is being asked until this is dropped.
pub struct Asking<'a>(&'a Light);

impl Light {
    /// `hold` is how long a quiet session still counts as using the screen.
    pub fn new(presence: Arc<dyn Presence>, hold: Duration) -> Self {
        let shared = Arc::new(Shared { presence, board: Mutex::default(), changed: Condvar::new(), hold });
        let keeper = shared.clone();
        thread::spawn(move || {
            admin::usual_from_here_on();
            keeper.keep_in_step();
        });
        Self(shared)
    }

    fn change(&self, change: impl FnOnce(&mut Board)) {
        change(&mut lock(&self.0.board));
        self.0.changed.notify_all();
    }

    /// Returns once the user can see that work is going on. Without that nothing may be done.
    pub fn work(&self, session: &str, cancel: &Cancel) -> Result<Busy<'_>> {
        cancel.check()?;
        let shared = &*self.0;
        // Asked before the board is locked: the answer may come from the thread that is handling a stop right
        // now, and a stop needs the board too.
        let before = lock(&shared.board).shows;
        let visible = shared.presence.is_visible();
        let mut board = lock(&shared.board);
        let hold = board.holds.entry(session.to_owned()).or_default();
        hold.running += 1;
        hold.released = false;
        // What was shown since is newer than the answer.
        if !visible && board.shows == before {
            board.shown = None;
        }
        board.wanted += 1;
        let mine = board.wanted;
        drop(board);
        let busy = Busy { light: self, session: session.to_owned() };
        shared.changed.notify_all();

        let deadline = Instant::now() + APPEAR;
        let mut board = lock(&shared.board);
        loop {
            cancel.check()?;
            if board.shown.is_some() {
                return Ok(busy);
            }
            let failed = board.tried >= mine;
            if failed || Instant::now() >= deadline {
                let reason = board.problem.as_ref().filter(|_| failed).map(|e| format!(" {}", e.message)).unwrap_or_default();
                drop(board);
                return Err(Error::new(
                    ErrorKind::Failed,
                    format!("The stop button could not be shown, so nothing was done.{reason} Tell the user."),
                ));
            }
            board = shared.wait(board, Duration::from_millis(50));
        }
    }

    pub fn is_visible(&self) -> bool {
        self.0.presence.is_visible()
    }

    /// For something that goes on after a call. The button is there already, because the call is still at work.
    pub fn keep(&self, session: &str) -> Keep {
        self.change(|board| board.holds.entry(session.to_owned()).or_default().kept += 1);
        Keep { shared: self.0.clone(), session: session.to_owned() }
    }

    /// For a call that only waits until the user is done, so the button does not show that something goes on.
    pub fn rest(&self, session: &str) -> Resting<'_> {
        self.change(|board| {
            if let Some(hold) = board.holds.get_mut(session) {
                hold.running = hold.running.saturating_sub(1);
                hold.kept += 1;
            }
        });
        Resting { light: self, session: session.to_owned() }
    }

    /// Shows that an answer is awaited, when that is possible.
    pub fn ask(&self) -> Asking<'_> {
        self.change(|board| {
            board.questions += 1;
            board.wanted += 1;
        });
        Asking(self)
    }

    /// The session no longer needs the screen. Without effect while it is still working.
    pub fn release(&self, session: &str) {
        self.change(|board| {
            let Some(hold) = board.holds.get_mut(session).filter(|hold| hold.running == 0) else { return };
            hold.released = true;
            if hold.kept == 0 {
                board.holds.remove(session);
            }
        });
    }

    /// Nobody uses the screen anymore. Work that is still ending does not count.
    pub fn release_all(&self) {
        self.change(|board| board.holds.clear());
    }

    pub fn is_held_by(&self, session: &str) -> bool {
        lock(&self.0.board).holds.contains_key(session)
    }
}

impl Drop for Light {
    fn drop(&mut self) {
        self.change(|board| board.closing = true);
    }
}

impl Drop for Busy<'_> {
    fn drop(&mut self) {
        let hold_for = self.light.0.hold;
        self.light.change(|board| {
            if let Some(hold) = board.holds.get_mut(&self.session) {
                hold.running = hold.running.saturating_sub(1);
                hold.until = Some(Instant::now() + hold_for);
            }
        });
    }
}

impl Drop for Resting<'_> {
    fn drop(&mut self) {
        self.light.change(|board| {
            if let Some(hold) = board.holds.get_mut(&self.session) {
                hold.kept = hold.kept.saturating_sub(1);
                hold.running += 1;
            }
        });
    }
}

impl Keep {
    pub fn is_visible(&self) -> bool {
        self.shared.presence.is_visible()
    }

    /// For when it went away although it should be there. Does not wait for it.
    pub fn show_again(&self) {
        // As in `work`: never ask while the board is locked, and what was shown since is newer than the answer.
        let before = lock(&self.shared.board).shows;
        let visible = self.is_visible();
        let mut board = lock(&self.shared.board);
        if !visible && board.shows == before {
            board.shown = None;
        }
        board.wanted += 1;
        drop(board);
        self.shared.changed.notify_all();
    }
}

impl Drop for Keep {
    fn drop(&mut self) {
        if let Some(hold) = lock(&self.shared.board).holds.get_mut(&self.session) {
            hold.kept = hold.kept.saturating_sub(1);
            hold.until = (!hold.released).then(|| Instant::now() + self.shared.hold);
        }
        self.shared.changed.notify_all();
    }
}

impl Drop for Asking<'_> {
    fn drop(&mut self) {
        self.0.change(|board| board.questions = board.questions.saturating_sub(1));
    }
}

impl Shared {
    fn wait<'a>(&self, board: MutexGuard<'a, Board>, time: Duration) -> MutexGuard<'a, Board> {
        self.changed.wait_timeout(board, time).unwrap_or_else(|poisoned| poisoned.into_inner()).0
    }

    /// The only place that calls `show`, without holding the lock, so a stop is never kept waiting.
    fn keep_in_step(&self) {
        let mut board = lock(&self.board);
        loop {
            let now = Instant::now();
            board.holds.retain(|_, hold| hold.running + hold.kept > 0 || hold.until.is_some_and(|until| until > now));
            let state = if board.closing { None } else { board.state() };
            let untried = board.wanted > board.tried;
            if state != board.shown && (state.is_none() || board.shown.is_some() || untried) {
                let trying = board.wanted;
                // Whoever starts to work while it is being taken away must wait until it is back.
                if state.is_none() {
                    board.shown = None;
                }
                drop(board);
                let result = self.presence.show(state.unwrap_or(State::Done));
                board = lock(&self.board);
                board.tried = trying;
                board.shows += 1;
                board.shown = state.filter(|_| result.is_ok());
                board.problem = result.err();
                self.changed.notify_all();
                continue;
            }
            if board.closing {
                return;
            }
            if untried && board.shown.is_some() {
                board.tried = board.wanted;
            }
            let next = board.holds.values().filter(|hold| hold.running + hold.kept == 0).filter_map(|hold| hold.until).min();
            board = match next {
                Some(until) => self.wait(board, until.saturating_duration_since(now)),
                None => self.changed.wait(board).unwrap_or_else(|poisoned| poisoned.into_inner()),
            };
        }
    }
}

/// Stands in for the real thing in tests: remembers what was shown and answers as told.
#[cfg(any(test, feature = "fake"))]
#[derive(Default)]
pub struct Pretend {
    inner: Mutex<Inside>,
    answered: Condvar,
}

#[cfg(any(test, feature = "fake"))]
#[derive(Default)]
struct Inside {
    stop: Option<StopHandler>,
    shown: Vec<State>,
    broken: bool,
    questions: Vec<Question>,
    answers: std::collections::VecDeque<Answer>,
    words: String,
}

#[cfg(any(test, feature = "fake"))]
impl Pretend {
    pub fn press_stop(&self) {
        let stop = lock(&self.inner).stop.clone();
        if let Some(stop) = stop {
            stop();
        }
    }
    /// While broken, nothing can be shown and what was there is gone.
    pub fn set_broken(&self, broken: bool) {
        lock(&self.inner).broken = broken;
    }
    /// The next question that nobody answered yet gets this.
    pub fn answer(&self, answer: Answer) {
        lock(&self.inner).answers.push_back(answer);
        self.answered.notify_all();
    }
    /// Into the field of the question that is open, without sending it.
    pub fn write(&self, words: &str) {
        lock(&self.inner).words = words.into();
    }
    pub fn shown(&self) -> Vec<State> {
        lock(&self.inner).shown.clone()
    }
    pub fn questions(&self) -> Vec<Question> {
        lock(&self.inner).questions.clone()
    }
}

#[cfg(any(test, feature = "fake"))]
impl Presence for Pretend {
    fn on_stop(&self, stop: StopHandler) {
        lock(&self.inner).stop = Some(stop);
    }
    fn show(&self, state: State) -> Result<()> {
        let mut inner = lock(&self.inner);
        if inner.broken {
            return Err(Error::new(ErrorKind::Failed, "Broken for a test."));
        }
        inner.shown.push(state);
        Ok(())
    }
    fn is_visible(&self) -> bool {
        let inner = lock(&self.inner);
        !inner.broken && inner.shown.last().is_some_and(|state| *state != State::Done)
    }
    fn ask(&self, question: &Question, cancel: &Cancel) -> Result<Answer> {
        let deadline = Instant::now() + question.timeout;
        let mut inner = lock(&self.inner);
        inner.questions.push(question.clone());
        loop {
            if cancel.is_cancelled() && !inner.words.is_empty() {
                return Ok(Answer::Text(std::mem::take(&mut inner.words)));
            }
            cancel.check()?;
            if let Some(answer) = inner.answers.pop_front() {
                return Ok(answer);
            }
            if Instant::now() >= deadline {
                return Ok(Answer::TimedOut);
            }
            inner = self.answered.wait_timeout(inner, Duration::from_millis(5)).unwrap_or_else(|p| p.into_inner()).0;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;

    fn setup(hold: u64) -> (Arc<Pretend>, Light) {
        let pretend = Arc::new(Pretend::default());
        let light = Light::new(pretend.clone(), Duration::from_millis(hold));
        (pretend, light)
    }

    fn until(what: &str, check: impl Fn() -> bool) {
        let end = Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(Instant::now() < end, "timed out waiting for {what}");
            thread::sleep(Duration::from_millis(2));
        }
    }

    #[test]
    fn what_goes_on_between_the_calls_counts_as_work_until_it_ends() {
        let (pretend, light) = setup(400);
        let busy = light.work("a", &Cancel::new()).unwrap();
        let keep = light.keep("a");
        drop(busy);
        thread::sleep(Duration::from_millis(600));
        assert_eq!(pretend.shown().last(), Some(&State::Holding));
        let ended = Instant::now();
        drop(keep);
        until("the end", || pretend.shown().last() == Some(&State::Done));
        assert!(ended.elapsed() >= Duration::from_millis(400), "{:?}", ended.elapsed());
    }

    #[test]
    fn what_a_released_session_left_running_holds_the_button_no_longer_than_that() {
        let (pretend, light) = setup(5000);
        drop(light.work("a", &Cancel::new()).unwrap());
        let keep = light.keep("a");
        light.release("a");
        thread::sleep(Duration::from_millis(100));
        assert_eq!(pretend.shown().last(), Some(&State::Holding));
        let ended = Instant::now();
        drop(keep);
        until("the end", || pretend.shown().last() == Some(&State::Done));
        assert!(ended.elapsed() < Duration::from_secs(2));

        // It is needed again when the session goes on working meanwhile.
        let busy = light.work("a", &Cancel::new()).unwrap();
        let keep = light.keep("a");
        drop(busy);
        light.release("a");
        drop(light.work("a", &Cancel::new()).unwrap());
        drop(keep);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(pretend.shown().last(), Some(&State::Holding));
    }

    #[test]
    fn it_shows_working_then_holding_then_done() {
        let (pretend, light) = setup(700);
        assert!(pretend.shown().is_empty());
        let busy = light.work("a", &Cancel::new()).unwrap();
        assert_eq!(pretend.shown(), [State::Working]);
        thread::sleep(Duration::from_millis(100));
        assert_eq!(pretend.shown(), [State::Working], "it stays while work is running");
        drop(busy);
        until("the end", || pretend.shown() == [State::Working, State::Holding, State::Done]);
        assert!(!light.is_held_by("a"));
    }

    #[test]
    fn one_session_that_finishes_does_not_end_it_for_another() {
        let (pretend, light) = setup(60_000);
        drop(light.work("a", &Cancel::new()).unwrap());
        drop(light.work("b", &Cancel::new()).unwrap());
        light.release("a");
        until("rest", || pretend.shown().last() == Some(&State::Holding));
        light.release("b");
        until("the end", || pretend.shown().last() == Some(&State::Done));
    }

    #[test]
    fn nothing_may_start_when_it_cannot_be_shown_and_a_later_try_works() {
        let (pretend, light) = setup(60_000);
        pretend.set_broken(true);
        let error = light.work("a", &Cancel::new()).err().unwrap();
        assert!(error.message.contains("nothing was done"), "{error}");
        assert!(light.work("b", &Cancel::new()).is_err());
        pretend.set_broken(false);
        assert!(light.work("a", &Cancel::new()).is_ok());
    }

    #[test]
    fn it_comes_back_after_it_vanished() {
        let (pretend, light) = setup(60_000);
        drop(light.work("a", &Cancel::new()).unwrap());
        pretend.set_broken(true);
        assert!(!light.is_visible());
        assert!(light.work("a", &Cancel::new()).is_err());
        pretend.set_broken(false);
        let _busy = light.work("a", &Cancel::new()).unwrap();
        assert!(light.is_visible());
    }

    #[test]
    fn a_question_shows_waiting_and_then_the_former_state() {
        let (pretend, light) = setup(60_000);
        let _busy = light.work("a", &Cancel::new()).unwrap();
        let asking = light.ask();
        until("waiting", || pretend.shown().last() == Some(&State::Waiting));
        drop(asking);
        until("working", || pretend.shown().last() == Some(&State::Working));
    }

    /// Its window lives on one thread. That thread says whether it can be seen, and calls the handler of stop.
    struct OneThread {
        stop: Mutex<Option<StopHandler>>,
        busy: Mutex<()>,
        shown: AtomicBool,
        stuck: AtomicBool,
    }

    impl OneThread {
        fn on_its_thread<T>(&self, work: impl FnOnce() -> T) -> Option<T> {
            let end = Instant::now() + Duration::from_secs(1);
            loop {
                if let Ok(_mine) = self.busy.try_lock() {
                    return Some(work());
                }
                if Instant::now() >= end {
                    self.stuck.store(true, Ordering::SeqCst);
                    return None;
                }
                thread::yield_now();
            }
        }
    }

    impl Presence for OneThread {
        fn on_stop(&self, stop: StopHandler) {
            *lock(&self.stop) = Some(stop);
        }
        fn show(&self, state: State) -> Result<()> {
            self.on_its_thread(|| self.shown.store(state != State::Done, Ordering::SeqCst));
            Ok(())
        }
        fn is_visible(&self) -> bool {
            self.on_its_thread(|| self.shown.load(Ordering::SeqCst)).unwrap_or(false)
        }
        fn ask(&self, _: &Question, _: &Cancel) -> Result<Answer> {
            Ok(Answer::Closed)
        }
    }

    /// Says once that nothing can be seen, but only after something else was shown.
    struct Late {
        sign: Pretend,
        late: AtomicBool,
        asked: AtomicBool,
        go_on: AtomicBool,
    }

    impl Presence for Late {
        fn on_stop(&self, _: StopHandler) {}
        fn show(&self, state: State) -> Result<()> {
            self.sign.show(state)
        }
        fn is_visible(&self) -> bool {
            let answer = self.sign.is_visible();
            if self.late.swap(false, Ordering::SeqCst) {
                self.asked.store(true, Ordering::SeqCst);
                until("the other session", || self.go_on.load(Ordering::SeqCst));
            }
            answer
        }
        fn ask(&self, _: &Question, _: &Cancel) -> Result<Answer> {
            Ok(Answer::Closed)
        }
    }

    #[test]
    fn an_old_answer_does_not_undo_what_was_shown_since() {
        let late = Late { sign: Pretend::default(), late: true.into(), asked: false.into(), go_on: false.into() };
        let sign = Arc::new(late);
        let light = Light::new(sign.clone(), Duration::from_secs(60));
        thread::scope(|scope| {
            let slow = scope.spawn(|| light.work("slow", &Cancel::new()).map(drop));
            until("the question", || sign.asked.load(Ordering::SeqCst));
            let _busy = light.work("quick", &Cancel::new()).unwrap();
            sign.go_on.store(true, Ordering::SeqCst);
            slow.join().unwrap().unwrap();
            assert_eq!(sign.sign.shown(), [State::Working], "it was there all the time");
        });
    }

    #[test]
    fn a_stop_and_a_call_that_begins_never_wait_for_each_other() {
        let sign = Arc::new(OneThread { stop: Mutex::default(), busy: Mutex::default(), shown: false.into(), stuck: false.into() });
        let light = Arc::new(Light::new(sign.clone(), Duration::from_secs(60)));
        let calls = Arc::new(Mutex::new(Vec::<Cancel>::new()));
        let (stopped, running) = (light.clone(), calls.clone());
        sign.on_stop(Arc::new(move || {
            lock(&running).drain(..).for_each(|call| call.cancel());
            stopped.release_all();
        }));
        let end = Instant::now() + Duration::from_millis(400);
        thread::scope(|scope| {
            for n in 0..4 {
                let (light, calls) = (&light, &calls);
                scope.spawn(move || {
                    while Instant::now() < end {
                        let call = Cancel::new();
                        lock(calls).push(call.clone());
                        let _ = light.work(&n.to_string(), &call);
                    }
                });
            }
            let stop = lock(&sign.stop).clone().unwrap();
            while Instant::now() < end {
                sign.on_its_thread(|| {
                    // Long enough for a call to begin meanwhile.
                    thread::sleep(Duration::from_micros(200));
                    stop();
                });
            }
        });
        assert!(!sign.stuck.load(Ordering::SeqCst));
    }

    #[test]
    fn many_calls_at_once_all_see_it_shown() {
        let (pretend, light) = setup(0);
        thread::scope(|scope| {
            for n in 0..8 {
                let (light, pretend) = (&light, &pretend);
                scope.spawn(move || {
                    for _ in 0..50 {
                        let _busy = light.work(&n.to_string(), &Cancel::new()).unwrap();
                        assert!(pretend.is_visible());
                    }
                });
            }
        });
        until("the end", || pretend.shown().last() == Some(&State::Done));
    }
}
