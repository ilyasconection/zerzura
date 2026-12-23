//! Records one window as a video, for tutorials. Where the pointer was and what was clicked goes into a second file,
//! so that zooming in and pointing out is left to whoever edits the video.
//!
//! The system takes the pictures ([`Recorder`](crate::platform::Recorder)). Decided here: there is one recording at a
//! time, no picture is taken while the user cannot stop it, it ends by itself in time, and a file gets its name only
//! when it is complete.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::files::{TO_LET_GO, is_busy, show};
use crate::log::Log;
use crate::platform::{Audience, Film, Happening, MouseButton, Platform, Point, Press, Recording, Rect, View, WindowId};
use crate::presence::Keep;
use crate::session::Session;
use crate::{Cancel, Error, ErrorKind, Result, admin, lock};

pub const PICTURES_PER_SECOND: u64 = 30;
pub const LONGEST: Duration = Duration::from_secs(30 * 60);
/// After this long without a call, whoever started the recording is probably gone.
pub const QUIET: Duration = Duration::from_secs(10 * 60);
/// A recording leaves at least this much on the disk.
pub const LEAST_SPACE: u64 = 1_000_000_000;

/// The video players of Windows and the browsers go no further.
const LARGEST: (u32, u32) = (4096, 2304);
/// Some video chips refuse anything smaller.
const SMALLEST: (i32, i32) = (160, 120);
/// The stop button may be away this long, for example while it moves to another screen. No picture is taken meanwhile.
const BUTTON_AWAY: Duration = Duration::from_millis(500);
/// When this many pictures are missing, the computer slept or cannot keep up, and that time is left out.
const MOST_BEHIND: u64 = 2 * PICTURES_PER_SECOND;
const LOOK_AT_DISK: Duration = Duration::from_secs(1);
/// Between two notes of the same kind.
const MOVES_APART: u32 = 16;
const TYPING_APART: u32 = 100;
/// How long the program may take to end because of a recording.
const TO_SAVE: Duration = Duration::from_secs(4);
/// Milliseconds between hiding a window and closing it.
const HIDDEN_FIRST: u32 = 300;
/// How long a stopped session waits to hear where its recording is.
const TO_TELL: Duration = Duration::from_secs(1);
/// Endings that nobody asked about yet. A session that is gone never asks.
const MOST_UNTOLD: usize = 8;

/// The size of the video for a window. Both numbers are even, because the colours of a video come in pairs of pixels.
/// `None` when the window is too small.
pub fn film_size(width: i32, height: i32) -> Option<(u32, u32)> {
    if width < SMALLEST.0 || height < SMALLEST.1 {
        return None;
    }
    let scale = (f64::from(LARGEST.0) / f64::from(width)).min(f64::from(LARGEST.1) / f64::from(height)).min(1.0);
    let even = |size: i32| (f64::from(size) * scale + 0.001) as u32 & !1;
    Some((even(width), even(height)))
}

/// Where a window of this size lies in the video: as large as possible, whole, in the middle and in its own shape.
pub fn fit(film: (u32, u32), window: (i32, i32)) -> Rect {
    let (width, height) = (film.0 as i32, film.1 as i32);
    // The one row that an even size leaves out is cut off. Shrinking by one pixel would blur every letter.
    if (0..=1).contains(&(window.0 - width)) && (0..=1).contains(&(window.1 - height)) {
        return Rect { left: 0, top: 0, right: window.0, bottom: window.1 };
    }
    let (across, down) = (f64::from(window.0.max(1)), f64::from(window.1.max(1)));
    let scale = (f64::from(width) / across).min(f64::from(height) / down);
    let (wide, high) = ((across * scale).round() as i32, (down * scale).round() as i32);
    let (left, top) = ((width - wide) / 2, (height - high) / 2);
    Rect { left, top, right: left + wide, bottom: top + high }
}

/// Why a recording ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Asked,
    /// The user pressed stop, or the session is over.
    Stopped,
    /// Nobody waited anymore for the call that started it.
    Cancelled,
    /// The program ends.
    Leaving,
    WindowClosed,
    NoButton,
    DiskFull,
    TooLong,
    /// The session was quiet for too long.
    Quiet,
    Failed(Error),
}

impl Why {
    fn code(&self) -> &'static str {
        match self {
            Self::Asked => "asked",
            Self::Stopped => "stopped",
            Self::Cancelled => "cancelled",
            Self::Leaving => "leaving",
            Self::WindowClosed => "window-closed",
            Self::NoButton => "no-stop-button",
            Self::DiskFull => "disk-full",
            Self::TooLong => "too-long",
            Self::Quiet => "quiet",
            Self::Failed(_) => "failed",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Saved {
    pub video: PathBuf,
    /// `None` when only the video could be saved.
    pub data: Option<PathBuf>,
    pub size: (u32, u32),
    pub pictures: u64,
    /// Time that is missing because the computer slept or could not keep up.
    pub skipped: Duration,
}

impl Saved {
    pub fn length(&self) -> Duration {
        time_of(self.pictures)
    }
}

/// How a recording ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ended {
    pub why: Why,
    /// The error is about what could not be saved.
    pub saved: Result<Saved>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Order {
    pub window: WindowId,
    /// It exists.
    pub folder: PathBuf,
    /// Without its ending.
    pub name: String,
    pub cursor: bool,
    /// Percent, as the screen of the window has it.
    pub scale: u32,
}

/// What a recording needs while it goes on.
pub(crate) struct Stage {
    pub platform: Arc<dyn Platform>,
    pub log: Arc<Log>,
    pub session: Arc<Session>,
    /// Keeps the stop button on the screen.
    pub button: Keep,
    /// After this long without a call of its session, a recording ends.
    pub idle: Duration,
    pub longest: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Started {
    pub video: PathBuf,
    pub size: (u32, u32),
}

struct Current {
    session: String,
    end: Option<Why>,
}

#[derive(Default)]
struct Board {
    current: Option<Current>,
    /// What the sessions were not told yet.
    ended: Vec<(String, Ended)>,
}

type Shared = Arc<(Mutex<Board>, Condvar)>;

/// The recordings of this computer: one at a time.
#[derive(Clone, Default)]
pub(crate) struct Films(Shared);

/// From here on nobody else can record, until this is dropped.
pub(crate) struct Place {
    films: Films,
    session: String,
    ended: Option<Ended>,
}

impl Drop for Place {
    fn drop(&mut self) {
        // In one step, so whoever hears that it ended can start the next one.
        let ended = self.ended.take().map(|ended| (self.session.clone(), ended));
        self.films.change(|board| {
            board.current = None;
            board.ended.extend(ended);
            let too_many = board.ended.len().saturating_sub(MOST_UNTOLD);
            board.ended.drain(..too_many);
        });
    }
}

impl Films {
    fn change<T>(&self, change: impl FnOnce(&mut Board) -> T) -> T {
        let result = change(&mut lock(&self.0.0));
        self.0.1.notify_all();
        result
    }

    pub fn reserve(&self, session: &str) -> Result<Place> {
        self.change(|board| {
            if let Some(current) = &board.current {
                let whose = if current.session == session {
                    "You are already recording. End it with record_stop first."
                } else {
                    "Another session is recording, and there can be only one recording at a time."
                };
                return Err(Error::new(ErrorKind::Failed, format!("{whose} Nothing was started.")));
            }
            board.ended.retain(|(of, _)| of != session);
            board.current = Some(Current { session: session.to_owned(), end: None });
            Ok(())
        })?;
        Ok(Place { films: self.clone(), session: session.to_owned(), ended: None })
    }

    /// The first reason counts.
    fn end(&self, session: Option<&str>, why: Why) {
        self.change(|board| {
            if let Some(current) = board.current.as_mut().filter(|current| session.is_none_or(|of| of == current.session)) {
                current.end.get_or_insert(why);
            }
        });
    }

    /// Ends the recording of this session and waits until it is saved. Also tells about one that ended by itself.
    pub fn stop(&self, session: &str, cancel: &Cancel) -> Result<Ended> {
        self.end(Some(session), Why::Asked);
        let mut board = lock(&self.0.0);
        loop {
            if let Some(at) = board.ended.iter().position(|(of, _)| of == session) {
                return Ok(board.ended.remove(at).1);
            }
            match &board.current {
                Some(current) if current.session == session => {}
                Some(_) => {
                    let text = "This recording belongs to another session, so only that session or the user can end it. Nothing was done.";
                    return Err(Error::new(ErrorKind::Denied, text));
                }
                None => return Err(Error::new(ErrorKind::NotFound, "Nothing is being recorded. Nothing was done.")),
            }
            cancel.check()?;
            board = self.0.1.wait_timeout(board, Duration::from_millis(50)).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
    }

    /// What to tell a session that the user stopped, because it cannot ask anymore. Waits a moment until that is known.
    pub fn after_stop(&self, session: &str) -> String {
        let goes_on = |board: &mut Board| board.current.as_ref().is_some_and(|current| current.session == session);
        let waited = self.0.1.wait_timeout_while(lock(&self.0.0), TO_TELL, goes_on);
        let board = waited.unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        let ended = board.ended.iter().find(|(of, _)| of == session).map(|(_, ended)| &ended.saved);
        ended.map_or(String::new(), |saved| match saved {
            Ok(saved) => format!(" The recording was saved: {}", show(&saved.video)),
            Err(error) => format!(" The recording was not saved: {}", error.message),
        })
    }

    /// For when the program ends: returns when the recording is saved, or when that takes too long.
    pub fn leave(&self) {
        self.end(None, Why::Leaving);
        let deadline = Instant::now() + TO_SAVE;
        let mut board = lock(&self.0.0);
        while board.current.is_some() && Instant::now() < deadline {
            board = self.0.1.wait_timeout(board, Duration::from_millis(50)).unwrap_or_else(|poisoned| poisoned.into_inner()).0;
        }
    }

    fn end_asked(&self) -> Option<Why> {
        lock(&self.0.0).current.as_ref().and_then(|current| current.end.clone())
    }

    /// Returns earlier when the recording must end.
    fn wait_until(&self, time: Instant) {
        let board = lock(&self.0.0);
        let left = time.saturating_duration_since(Instant::now());
        let goes_on = |board: &mut Board| board.current.as_ref().is_none_or(|current| current.end.is_none());
        drop(self.0.1.wait_timeout_while(board, left, goes_on));
    }
}

impl Place {
    /// Returns when the first picture is taken. The recording then goes on by itself.
    pub fn start(mut self, stage: Stage, order: Order, cancel: &Cancel) -> Result<Started> {
        let (films, session) = (self.films.clone(), stage.session.clone());
        let end = || films.end(Some(&session.id), if session.is_stopped() { Why::Stopped } else { Why::Cancelled });
        let (tell, told) = mpsc::channel();
        thread::spawn(move || {
            admin::usual_from_here_on();
            let mut tell = Some(tell);
            let result = record(&self.films, &stage, &order, &mut tell);
            let (why, saved) = match &result {
                Ok(ended) => (ended.why.code(), ended.saved.as_ref().ok()),
                Err(_) => ("failed", None),
            };
            let seconds = saved.map_or(0, |saved| saved.length().as_secs());
            stage.log.write(json!({ "event": "recording-ended", "why": why, "seconds": seconds, "saved": saved.is_some() }));
            // Nobody listens anymore once it was told that the recording started.
            let unheard = match (result, tell) {
                (Ok(ended), _) => {
                    self.ended = Some(ended);
                    None
                }
                (Err(error), None) => {
                    self.ended = Some(Ended { why: Why::Failed(error.clone()), saved: Err(error) });
                    None
                }
                (Err(error), Some(tell)) => Some((tell, error)),
            };
            drop(stage);
            drop(self);
            if let Some((tell, error)) = unheard {
                let _ = tell.send(Err(error));
            }
        });
        loop {
            match told.recv_timeout(Duration::from_millis(20)) {
                Ok(result) => {
                    if cancel.is_cancelled() {
                        end();
                        return Err(Error::stopped());
                    }
                    return result;
                }
                Err(RecvTimeoutError::Timeout) if cancel.is_cancelled() => end(),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::new(ErrorKind::Failed, "The recording did not start."));
                }
            }
        }
    }
}

/// How long this many pictures last.
fn time_of(pictures: u64) -> Duration {
    Duration::from_nanos(pictures * 1_000_000_000 / PICTURES_PER_SECOND)
}

/// Says which picture is due when.
struct Clock {
    start: Instant,
    skipped: Duration,
}

impl Clock {
    /// How many pictures there should be by now.
    fn due(&self, now: Instant) -> u64 {
        (now.saturating_duration_since(self.start).as_nanos() * u128::from(PICTURES_PER_SECOND) / 1_000_000_000) as u64 + 1
    }
    fn skip(&mut self, pictures: u64) {
        self.start += time_of(pictures);
        self.skipped += time_of(pictures);
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Note {
    Window {
        bounds: Rect,
        shown: Rect,
    },
    Minimized,
    Move(Point),
    Leave,
    Button(MouseButton, Press, Point),
    /// In 120ths of a notch.
    Wheel(i32, i32, Point),
    Typing,
}

/// What happened in front of the window, by the time of the video.
#[derive(Default)]
struct Notes {
    film: (u32, u32),
    start: Option<Instant>,
    /// Where the window was last, and where that is in the video.
    place: Option<(Rect, Rect)>,
    minimized: bool,
    /// The newest place of the pointer, while it is not written down yet.
    moved: Option<(Instant, Point)>,
    /// The pointer is in the window, or drags something out of it.
    inside: bool,
    held: Vec<MouseButton>,
    list: Vec<(u32, Note)>,
}

impl Notes {
    /// Milliseconds since the first picture. Never goes back.
    fn time(&self, at: Instant) -> u32 {
        let since = self.start.map_or(0, |start| at.saturating_duration_since(start).as_millis() as u32);
        since.max(self.list.last().map_or(0, |(time, _)| *time))
    }

    fn last(&self, is_it: impl Fn(&Note) -> bool) -> Option<&(u32, Note)> {
        self.list.iter().rev().take(200).find(|(_, note)| is_it(note))
    }

    fn add(&mut self, at: Instant, note: Note) {
        self.write_move();
        self.list.push((self.time(at), note));
    }

    fn write_move(&mut self) {
        let Some((at, point)) = self.moved.take_if(|_| self.place.is_some()) else { return };
        let point = self.in_film(point);
        let known = self.last(|note| matches!(note, Note::Move(_) | Note::Leave));
        if known.is_none_or(|(_, note)| *note != Note::Move(point)) {
            self.list.push((self.time(at), Note::Move(point)));
        }
    }

    fn in_film(&self, at: Point) -> Point {
        let Some((window, shown)) = self.place else { return at };
        let along = |at: i32, from: i32, size: i32, to: i32, shown: i32| {
            to + ((f64::from(at - from) + 0.5) * f64::from(shown) / f64::from(size.max(1))).floor() as i32
        };
        Point {
            x: along(at.x, window.left, window.width(), shown.left, shown.width()),
            y: along(at.y, window.top, window.height(), shown.top, shown.height()),
        }
    }

    fn see(&mut self, at: Instant, view: &View) {
        match view {
            View::Window(bounds) => {
                if self.minimized || self.place.is_none_or(|(known, _)| known != *bounds) {
                    self.write_move();
                    let first = self.place.is_none();
                    let shown = fit(self.film, (bounds.width(), bounds.height()));
                    (self.place, self.minimized) = (Some((*bounds, shown)), false);
                    self.list.push((self.time(at), Note::Window { bounds: *bounds, shown }));
                    if first {
                        // Where the pointer already was.
                        self.write_move();
                    }
                }
            }
            View::Minimized if !self.minimized => {
                self.minimized = true;
                self.add(at, Note::Minimized);
            }
            View::Minimized | View::Gone => {}
        }
    }

    /// A window is hidden for a moment before it is gone. That is not told as if it was minimized.
    fn closed(&mut self, at: Instant) {
        let end = self.time(at);
        let just_now = |(time, note): &(u32, Note)| *note == Note::Minimized && time + HIDDEN_FIRST >= end;
        if let Some(last) = self.list.iter().rposition(just_now).filter(|_| self.minimized) {
            self.list.remove(last);
        }
    }

    fn happened(&mut self, at: Instant, what: Happening) {
        match what {
            Happening::Pointer { at: point, over } => {
                if over || !self.held.is_empty() {
                    self.inside = true;
                    // Where it rested for a while is told as well.
                    if self.moved.is_some_and(|(moved, _)| at.saturating_duration_since(moved).as_millis() >= u128::from(MOVES_APART)) {
                        self.write_move();
                    }
                    let far = self.last(|note| matches!(note, Note::Move(_))).is_none_or(|(time, _)| self.time(at) >= time + MOVES_APART);
                    self.moved = Some((at, point));
                    if far && self.start.is_some() {
                        self.write_move();
                    }
                } else if self.inside {
                    self.inside = false;
                    match self.start {
                        Some(_) => self.add(at, Note::Leave),
                        None => self.moved = None,
                    }
                }
            }
            _ if self.start.is_none() || self.place.is_none() => {}
            Happening::Button { button, press, at: point, over } => {
                let was_held = self.held.contains(&button);
                self.held.retain(|held| *held != button);
                if press == Press::Down && over {
                    self.held.push(button);
                }
                let ours = if press == Press::Down { over } else { was_held };
                if ours {
                    self.inside = true;
                    let point = self.in_film(point);
                    self.add(at, Note::Button(button, press, point));
                }
            }
            Happening::Wheel { vertical, horizontal, at: point, over } if over => {
                let (now, point) = (self.time(at), self.in_film(point));
                if let Some((time, Note::Wheel(up, right, _))) = self.list.last_mut()
                    && now < *time + MOVES_APART
                {
                    *up += vertical;
                    *right += horizontal;
                    return;
                }
                self.add(at, Note::Wheel(vertical, horizontal, point));
            }
            Happening::Typing => {
                let last = self.last(|note| *note == Note::Typing).map(|(time, _)| *time);
                if last.is_none_or(|time| self.time(at) >= time + TYPING_APART) {
                    self.add(at, Note::Typing);
                }
            }
            Happening::Wheel { .. } => {}
        }
    }
}

impl Note {
    fn written(&self, time: u32) -> Value {
        let place = |area: &Rect| json!({ "x": area.left, "y": area.top, "width": area.width(), "height": area.height() });
        let mut value = match self {
            Self::Window { bounds, shown } => json!({ "type": "window", "onScreen": place(bounds), "inVideo": place(shown) }),
            Self::Minimized => json!({ "type": "minimized" }),
            Self::Move(at) => json!({ "type": "move", "x": at.x, "y": at.y }),
            Self::Leave => json!({ "type": "leave" }),
            Self::Button(button, press, at) => {
                let press = if *press == Press::Down { "down" } else { "up" };
                json!({ "type": press, "button": format!("{button:?}").to_lowercase(), "x": at.x, "y": at.y })
            }
            Self::Wheel(vertical, horizontal, at) => {
                let notches = |amount: i32| f64::from(amount) / 120.0;
                json!({ "type": "wheel", "vertical": notches(*vertical), "horizontal": notches(*horizontal), "x": at.x, "y": at.y })
            }
            Self::Typing => json!({ "type": "typing" }),
        };
        value["t"] = time.into();
        value
    }
}

struct Listener {
    notes: Mutex<Notes>,
    films: Films,
    session: Arc<Session>,
}

impl Audience for Listener {
    fn happened(&self, at: Instant, what: Happening) {
        lock(&self.notes).happened(at, what);
    }
    fn go_on(&self) -> bool {
        self.films.end_asked().is_none() && !self.session.is_stopped()
    }
    fn leave(&self) {
        self.films.leave();
    }
}

/// Both files of a recording and what they are called until they are complete. Other programs also name files
/// `.mp4.part`.
fn paths(folder: &Path, name: &str) -> [PathBuf; 4] {
    ["mp4", "json", "mp4.zerzura.part", "json.zerzura.part"].map(|ending| folder.join(format!("{name}.{ending}")))
}

/// Keeps a mistake in one part of Zerzura from taking everything that was recorded with it.
fn unbroken<T>(work: impl FnOnce() -> Result<T>) -> Result<T> {
    let broken = |_| Err(Error::new(ErrorKind::Failed, "Something went wrong inside Zerzura while recording."));
    catch_unwind(AssertUnwindSafe(work)).unwrap_or_else(broken)
}

/// Says where the unfinished video is, if there is one.
fn left_at(path: &Path, error: Error) -> Error {
    if !path.exists() {
        return error;
    }
    Error::new(error.kind, format!("{} What is left of the recording: {}", error.message, show(path)))
}

/// The name, or with the first number behind it that is not taken.
fn free_name(folder: &Path, name: &str) -> String {
    let free = |name: &String| paths(folder, name).iter().all(|path| fs::symlink_metadata(path).is_err());
    let numbered = (2u32..).map(|number| format!("{name} {number}"));
    [name.to_owned()].into_iter().chain(numbered).find(free).unwrap_or_else(|| name.to_owned())
}

/// What is left in this folder of recordings that were cut off.
pub fn left_behind(folder: &Path) -> Vec<String> {
    let entries = fs::read_dir(folder).into_iter().flatten().flatten();
    let mut names: Vec<_> =
        entries.map(|entry| entry.file_name().to_string_lossy().into_owned()).filter(|name| name.ends_with(".mp4.zerzura.part")).collect();
    names.sort();
    names
}

fn record(films: &Films, stage: &Stage, order: &Order, tell: &mut Option<mpsc::Sender<Result<Started>>>) -> Result<Ended> {
    let name = free_name(&order.folder, &order.name);
    let [video, _, part, _] = paths(&order.folder, &name);
    let listener = Arc::new(Listener { notes: Mutex::default(), films: films.clone(), session: stage.session.clone() });
    let film = Film { window: order.window, file: &part, cursor: order.cursor };
    let opened = unbroken(|| stage.platform.record(&film, listener.clone()));
    let mut recording = match opened {
        Ok(recording) => recording,
        Err(error) => return Err(if stage.session.is_stopped() || films.end_asked().is_some() { Error::stopped() } else { error }),
    };
    let size = recording.size();
    let mut clock = Clock { start: Instant::now(), skipped: Duration::ZERO };
    {
        let mut notes = lock(&listener.notes);
        (notes.film, notes.start) = (size, Some(clock.start));
    }

    let mut pictures = 0;
    let first = || {
        stage.log.write(json!({ "event": "recording-started" }));
        if let Some(tell) = tell.take() {
            let _ = tell.send(Ok(Started { video, size }));
        }
    };
    let taking = || Ok(take_pictures(films, stage, order, &mut *recording, &listener, &mut clock, &mut pictures, first));
    let why = unbroken(taking).unwrap_or_else(Why::Failed);
    lock(&listener.notes).start.get_or_insert(clock.start);
    if pictures == 0 {
        drop(recording);
        let _ = fs::remove_file(&part);
        return Err(match why {
            Why::Failed(error) => error,
            Why::WindowClosed => Error::new(ErrorKind::NotFound, "The window was closed before the first picture. Nothing was recorded."),
            Why::DiskFull => Error::new(ErrorKind::Failed, "That disk has less than 1 GB left. Nothing was recorded."),
            Why::NoButton => Error::new(ErrorKind::Failed, "The stop button is not on the screen, so nothing was recorded. Try again."),
            _ => Error::stopped(),
        });
    }

    let mut notes = std::mem::take(&mut *lock(&listener.notes));
    if why == Why::WindowClosed {
        notes.closed(Instant::now());
    }
    notes.write_move();
    let saved = unbroken(|| recording.finish()).and_then(|()| {
        // Otherwise a power cut could leave an empty file with the name of a complete one.
        patiently(|| OpenOptions::new().write(true).open(&part)?.sync_all())
            .map_err(|e| Error::new(ErrorKind::Failed, format!("The video could not be written: {e}.")))
    });
    let saved = saved.map_err(|e| left_at(&part, e)).and_then(|()| {
        let about = json!({
            "width": size.0,
            "height": size.1,
            "picturesPerSecond": PICTURES_PER_SECOND,
            "pictures": pictures,
            "durationMs": time_of(pictures).as_millis() as u64,
            "skippedMs": clock.skipped.as_millis() as u64,
            "screenScalePercent": order.scale,
            "pointerInVideo": order.cursor,
        });
        let (video, data) = name_files(&*stage.platform, order, &part, about, &notes.list)?;
        Ok(Saved { video, data, size, pictures, skipped: clock.skipped })
    });
    Ok(Ended { why, saved })
}

/// Goes on until there is a reason to end.
#[allow(clippy::too_many_arguments)]
fn take_pictures(
    films: &Films,
    stage: &Stage,
    order: &Order,
    recording: &mut dyn Recording,
    listener: &Listener,
    clock: &mut Clock,
    pictures: &mut u64,
    first: impl FnOnce(),
) -> Why {
    let mut first = Some(first);
    let mut disk_seen: Option<Instant> = None;
    let mut button_gone: Option<Instant> = None;
    loop {
        if let Some(why) = films.end_asked() {
            return why;
        }
        if stage.session.is_stopped() {
            return Why::Stopped;
        }
        if time_of(*pictures) + clock.skipped >= stage.longest {
            return Why::TooLong;
        }
        if stage.session.quiet_for().is_some_and(|quiet| quiet >= stage.idle) {
            return Why::Quiet;
        }
        if disk_seen.is_none_or(|seen| seen.elapsed() >= LOOK_AT_DISK) {
            disk_seen = Some(Instant::now());
            // Not every disk tells.
            if stage.platform.free_space(&order.folder).is_ok_and(|free| free < LEAST_SPACE) {
                return Why::DiskFull;
            }
        }
        let due = clock.due(Instant::now());
        if *pictures >= due {
            films.wait_until(clock.start + time_of(*pictures));
            continue;
        }
        if !stage.button.is_visible() {
            let since = *button_gone.get_or_insert_with(|| {
                stage.button.show_again();
                Instant::now()
            });
            if since.elapsed() >= BUTTON_AWAY {
                return Why::NoButton;
            }
            films.wait_until(Instant::now() + Duration::from_millis(10));
            continue;
        }
        button_gone = None;

        let missed = due - *pictures - 1;
        if missed > MOST_BEHIND {
            clock.skip(missed);
            lock(&listener.notes).start = Some(clock.start);
        } else if missed > 0 && *pictures > 0 {
            if let Err(error) = recording.repeat() {
                return Why::Failed(error);
            }
            *pictures += 1;
            continue;
        }
        let looked = Instant::now();
        match recording.picture() {
            Err(error) => return Why::Failed(error),
            Ok(View::Gone) => return Why::WindowClosed,
            Ok(view) => {
                *pictures += 1;
                lock(&listener.notes).see(looked, &view);
            }
        }
        if let Some(first) = first.take() {
            first();
        }
    }
}

/// Gives both files the same name, also when somebody took the first choice meanwhile.
fn name_files(
    platform: &dyn Platform,
    order: &Order,
    part: &Path,
    about: Value,
    notes: &[(u32, Note)],
) -> Result<(PathBuf, Option<PathBuf>)> {
    let taken = |e: &io::Error| e.kind() == io::ErrorKind::AlreadyExists;
    let mut current = part.to_owned();
    for _ in 0..100 {
        let stem = part.file_name().map(|name| name.to_string_lossy().trim_end_matches(".mp4.zerzura.part").to_owned()).unwrap_or_default();
        let own = paths(&order.folder, &stem);
        // Its own unfinished file does not count.
        let name =
            if own[..2].iter().all(|path| fs::symlink_metadata(path).is_err()) { stem } else { free_name(&order.folder, &order.name) };
        let [video, data, _, data_part] = paths(&order.folder, &name);
        match rename(platform, &current, &video) {
            Err(e) if taken(&e) => continue,
            Err(e) => return Err(left_at(&current, Error::new(ErrorKind::Failed, format!("The recording could not get its name: {e}.")))),
            Ok(()) => current = video.clone(),
        }
        let mut about = about.clone();
        about["video"] = video.file_name().map(|name| name.to_string_lossy().into_owned()).into();
        let written = File::create_new(&data_part).and_then(|file| {
            let done = write_notes(file, &about, notes).and_then(|()| rename(platform, &data_part, &data));
            if done.is_err() {
                let _ = fs::remove_file(&data_part);
            }
            done
        });
        if written.is_ok() {
            return Ok((video, Some(data)));
        }
        if !written.is_err_and(|e| taken(&e)) {
            return Ok((video, None));
        }
    }
    Err(left_at(&current, Error::new(ErrorKind::Failed, "The recording could not get its name, because every name is taken.")))
}

fn rename(platform: &dyn Platform, from: &Path, to: &Path) -> io::Result<()> {
    patiently(|| platform.rename_file(from, to, false))
}

/// A virus scanner may have a new file open for a moment.
fn patiently(work: impl Fn() -> io::Result<()>) -> io::Result<()> {
    let started = Instant::now();
    loop {
        match work() {
            Err(e) if is_busy(&e) && started.elapsed() < TO_LET_GO => thread::sleep(Duration::from_millis(20)),
            done => return done,
        }
    }
}

/// One note per line.
fn write_notes(file: File, about: &Value, notes: &[(u32, Note)]) -> io::Result<()> {
    let mut file = BufWriter::new(file);
    let about = about.to_string();
    write!(file, "{},\n\"events\":[", about.trim_end_matches('}'))?;
    for (at, (time, note)) in notes.iter().enumerate() {
        write!(file, "{}{}", if at == 0 { "\n" } else { ",\n" }, note.written(*time))?;
    }
    file.write_all(b"\n]}\n")?;
    file.into_inner()?.sync_all()
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use super::*;
    use crate::fake::{Fake, rect, window};
    use crate::presence::{Answer, Light, Presence, Question, State, StopHandler};

    #[test]
    fn a_video_has_an_even_size_that_players_can_show() {
        assert_eq!(film_size(1920, 1080), Some((1920, 1080)));
        assert_eq!(film_size(1281, 721), Some((1280, 720)));
        assert_eq!(film_size(160, 120), Some((160, 120)));
        assert_eq!((film_size(159, 500), film_size(500, 119), film_size(-1, -1)), (None, None, None));
        assert_eq!(film_size(5120, 1440), Some((4096, 1152)));
        assert_eq!(film_size(3840, 2400), Some((3686, 2304)));
        for (width, height) in [(4097, 200), (9999, 9999), (161, 8000), (3841, 2305)] {
            let (w, h) = film_size(width, height).unwrap();
            assert!(w % 2 == 0 && h % 2 == 0 && w <= 4096 && h <= 2304 && w > 0 && h > 0, "{width}x{height} gives {w}x{h}");
        }
    }

    #[test]
    fn a_window_keeps_its_shape_in_the_video() {
        // Every letter as it was, also with one row or column too many.
        assert_eq!(fit((1280, 720), (1280, 720)), rect(0, 0, 1280, 720));
        assert_eq!(fit((1280, 720), (1281, 721)), rect(0, 0, 1281, 721));
        assert_eq!(fit((1280, 720), (640, 360)), rect(0, 0, 1280, 720));
        assert_eq!(fit((1280, 720), (1280, 1440)), rect(320, 0, 640, 720));
        assert_eq!(fit((1280, 720), (2560, 720)), rect(0, 180, 1280, 360));
        assert_eq!(fit((4096, 1152), (5120, 1440)), rect(0, 0, 4096, 1152));
        assert_eq!(fit((1280, 720), (0, 0)).width(), 720);
    }

    #[test]
    fn a_picture_is_due_thirty_times_a_second_on_average() {
        let start = Instant::now();
        let mut clock = Clock { start, skipped: Duration::ZERO };
        for (ms, due) in [(0, 1), (33, 1), (34, 2), (999, 30), (1000, 31), (1_800_000, 54_001)] {
            assert_eq!(clock.due(start + Duration::from_millis(ms)), due, "{ms}");
        }
        assert_eq!(clock.due(start - Duration::from_secs(1)), 1);
        clock.skip(60);
        assert_eq!((clock.due(start + Duration::from_secs(3)), clock.skipped), (31, Duration::from_secs(2)));
        for pictures in 0..10_000 {
            assert_eq!(Clock { start, skipped: Duration::ZERO }.due(start + time_of(pictures) + Duration::from_nanos(1)), pictures + 1);
        }
    }

    #[test]
    fn where_the_pointer_already_was_is_told_first() {
        let mut notes = Notes { film: (200, 200), ..Notes::default() };
        let now = Instant::now();
        notes.happened(now, Happening::Pointer { at: Point { x: 7, y: 8 }, over: true });
        notes.start = Some(now + Duration::from_millis(1));
        let later = now + Duration::from_millis(2);
        notes.see(later, &View::Window(rect(0, 0, 200, 200)));
        notes.happened(later, Happening::Pointer { at: Point { x: 9, y: 9 }, over: true });
        notes.add(later, Note::Typing);
        let moves: Vec<_> = notes.list.iter().filter(|(_, note)| matches!(note, Note::Move(_))).cloned().collect();
        assert_eq!(moves, [(1, Note::Move(Point { x: 7, y: 8 })), (1, Note::Move(Point { x: 9, y: 9 }))]);
    }

    #[test]
    fn a_window_that_closes_was_not_minimized() {
        let start = Instant::now();
        let at = |time| start + Duration::from_millis(time);
        let mut notes = Notes { film: (200, 200), start: Some(start), ..Notes::default() };
        let seen = View::Window(rect(0, 0, 200, 200));
        for (time, view) in [(0, &seen), (900, &View::Minimized), (950, &seen), (1000, &View::Minimized)] {
            notes.see(at(time), view);
        }
        notes.closed(at(1050));
        let minimized: Vec<_> = notes.list.iter().filter(|(_, note)| *note == Note::Minimized).map(|(time, _)| *time).collect();
        assert_eq!(minimized, [900]);
    }

    #[test]
    fn where_the_pointer_rested_is_told() {
        let start = Instant::now();
        let mut notes = Notes { film: (200, 200), start: Some(start), ..Notes::default() };
        notes.see(start, &View::Window(rect(0, 0, 200, 200)));
        for (ms, x) in [(100, 10), (105, 20), (500, 90), (600, 90)] {
            notes.happened(start + Duration::from_millis(ms), Happening::Pointer { at: Point { x, y: 5 }, over: true });
        }
        let moves = notes.list.iter().filter_map(|(time, note)| if let Note::Move(at) = note { Some((*time, at.x)) } else { None });
        assert_eq!(moves.collect::<Vec<_>>(), [(100, 10), (105, 20), (500, 90)]);
    }

    /// A button that can be taken away.
    #[derive(Default)]
    struct Button(AtomicBool, AtomicBool);

    impl Presence for Button {
        fn on_stop(&self, _: StopHandler) {}
        fn show(&self, state: State) -> Result<()> {
            self.0.store(state != State::Done, Ordering::SeqCst);
            Ok(())
        }
        fn is_visible(&self) -> bool {
            assert!(!self.1.load(Ordering::SeqCst), "part of the test");
            self.0.load(Ordering::SeqCst)
        }
        fn ask(&self, _: &Question, _: &Cancel) -> Result<Answer> {
            Err(Error::stopped())
        }
    }

    struct Studio {
        films: Films,
        button: Arc<Button>,
        folder: PathBuf,
        _light: Light,
    }

    impl Drop for Studio {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.folder);
        }
    }

    impl Studio {
        fn start(name: &str, longest: Duration) -> Self {
            let (studio, started) = Self::try_to_start(name, longest, Duration::ZERO, &Cancel::new());
            started.unwrap();
            studio
        }
        /// Each picture takes as long as `pause`.
        fn try_to_start(name: &str, longest: Duration, pause: Duration, cancel: &Cancel) -> (Self, Result<Started>) {
            let folder = std::env::temp_dir().join(format!("zerzura-{name}-{}", std::process::id()));
            fs::create_dir_all(&folder).unwrap();
            let button = Arc::new(Button::default());
            let light = Light::new(button.clone(), Duration::from_secs(9));
            let busy = light.work("a", &Cancel::new()).unwrap();
            let stage = Stage {
                platform: Arc::new(Fake::with(|d| {
                    d.windows = vec![window(1, "a", "A", rect(0, 0, 200, 200))];
                    d.picture_pause = pause;
                })),
                log: Arc::new(Log::new(None)),
                session: Session::new("a".into(), false),
                button: light.keep("a"),
                idle: LONGEST,
                longest,
            };
            let films = Films::default();
            let order = Order { window: WindowId(1), folder: folder.clone(), name: name.into(), cursor: false, scale: 100 };
            let started = films.reserve("a").unwrap().start(stage, order, cancel);
            drop(busy);
            (Self { films, button, folder, _light: light }, started)
        }
        fn goes_on(&self) -> bool {
            lock(&self.films.0.0).current.is_some()
        }
        fn wait_for_the_end(&self) {
            while self.goes_on() {
                thread::sleep(Duration::from_millis(5));
            }
        }
    }

    #[test]
    fn a_stop_during_the_first_picture_still_counts() {
        let cancel = Cancel::new();
        cancel.cancel();
        let (studio, started) = Studio::try_to_start("cancelled", LONGEST, Duration::ZERO, &cancel);
        assert_eq!(started, Err(Error::stopped()));
        studio.wait_for_the_end();
    }

    #[test]
    fn half_an_hour_is_the_end() {
        let studio = Studio::start("longest", Duration::from_millis(300));
        studio.wait_for_the_end();
        let ended = studio.films.stop("a", &Cancel::new()).unwrap();
        assert_eq!((ended.why, ended.saved.unwrap().pictures), (Why::TooLong, 9));

        // Time that is missing in the video has passed all the same.
        let pause = Duration::from_millis(2200);
        let (studio, started) = Studio::try_to_start("slow", Duration::from_secs(2), pause, &Cancel::new());
        started.unwrap();
        studio.wait_for_the_end();
        let ended = studio.films.stop("a", &Cancel::new()).unwrap();
        assert_eq!((ended.why, ended.saved.unwrap().pictures), (Why::TooLong, 2));
    }

    #[test]
    fn a_button_that_went_away_is_shown_again() {
        let studio = Studio::start("button", LONGEST);
        // Until nothing else shows it anymore.
        thread::sleep(Duration::from_millis(200));
        studio.button.0.store(false, Ordering::SeqCst);
        thread::sleep(BUTTON_AWAY + Duration::from_millis(300));
        assert!(studio.button.is_visible() && studio.goes_on());
        assert_eq!(studio.films.stop("a", &Cancel::new()).unwrap().why, Why::Asked);
    }

    #[test]
    fn what_was_recorded_before_something_broke_can_be_played() {
        let studio = Studio::start("broken", LONGEST);
        // Until nothing else looks at the button anymore.
        thread::sleep(Duration::from_millis(200));
        studio.button.1.store(true, Ordering::SeqCst);
        studio.wait_for_the_end();
        let ended = studio.films.stop("a", &Cancel::new()).unwrap();
        assert!(matches!(&ended.why, Why::Failed(error) if error.message.contains("Something went wrong")), "{:?}", ended.why);
        let saved = ended.saved.unwrap();
        assert!(saved.pictures > 3 && fs::read_to_string(saved.video).unwrap().ends_with('.'));
        assert!(studio.films.reserve("a").is_ok());
    }

    #[test]
    fn what_nobody_asks_about_does_not_pile_up() {
        let films = Films::default();
        for number in 0..20 {
            let mut place = films.reserve(&number.to_string()).unwrap();
            place.ended = Some(Ended { why: Why::Asked, saved: Err(Error::stopped()) });
        }
        let untold: Vec<_> = lock(&films.0.0).ended.iter().map(|(session, _)| session.clone()).collect();
        assert_eq!(untold, ["12", "13", "14", "15", "16", "17", "18", "19"]);
    }

    #[test]
    fn what_was_cut_off_is_found_in_order() {
        let folder = std::env::temp_dir().join(format!("zerzura-left-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        for name in ["c.mp4", "a.mp4", "d.mp4", "a.json", "b.mp4"] {
            fs::write(folder.join(format!("{name}.zerzura.part")), "").unwrap();
        }
        // The download of another program is none.
        for name in ["e.mp4", "Holiday film.x7Qa.mp4.part"] {
            fs::write(folder.join(name), "").unwrap();
        }
        let found = left_behind(&folder);
        fs::remove_dir_all(&folder).unwrap();
        assert_eq!(found, ["a", "b", "c", "d"].map(|name| format!("{name}.mp4.zerzura.part")));
        assert!(left_behind(&folder).is_empty());
    }

    #[test]
    fn the_first_reason_to_end_counts() {
        let films = Films::default();
        let _place = films.reserve("a").unwrap();
        films.end(None, Why::Leaving);
        films.end(Some("a"), Why::Asked);
        assert_eq!(films.end_asked(), Some(Why::Leaving));
    }
}
