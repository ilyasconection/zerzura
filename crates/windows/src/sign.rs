//! The small stop button in the corner. The thin ring around it tells what goes on.

use std::f32::consts::{PI, TAU};
use std::time::Duration;

use zerzura_core::platform::{Point, Rect};
use zerzura_core::presence::State;
use zerzura_core::style::{Color, SIGN_MARGIN, SIGN_SIZE};

#[cfg(windows)]
pub use live::Sign;
#[cfg(windows)]
pub(crate) use live::{Surface, free_of_animation, main_screen, safely, sent_by_us};

const DARK: Color = Color(32, 32, 32);
const WHITE: Color = Color(255, 255, 255);
const OCHRE: Color = Color(226, 162, 51);
const INDIGO: Color = Color(29, 35, 80);
const RUST: Color = Color(180, 88, 58);
const RED: Color = Color(200, 40, 40);

const RING: f32 = 15.4;
const RING_WIDTH: f32 = 1.4;
/// How far the ring grows while an answer is awaited.
const PULSE: (f32, f32) = (0.9, 1.35);
const TURN_TIME: Duration = Duration::from_millis(2600);
const PULSE_TIME: Duration = Duration::from_millis(1800);

/// Rows of blue, green, red and alpha, with the colors already multiplied by alpha, as Windows wants them.
pub(crate) struct Drawing<'a> {
    pub pixels: &'a mut [[u8; 4]],
    pub width: i32,
}

impl Drawing<'_> {
    /// Colors everything within `area` where `distance` is below zero. It is measured in pixels, so edges come out smooth.
    pub fn fill(&mut self, area: Rect, color: Color, opacity: f32, distance: impl Fn(f32, f32) -> f32) {
        let height = self.pixels.len() as i32 / self.width.max(1);
        let area = area.intersect(&Rect { left: 0, top: 0, right: self.width, bottom: height });
        for y in area.top..area.bottom {
            for x in area.left..area.right {
                let covered = (0.5 - distance(x as f32 + 0.5, y as f32 + 0.5)).clamp(0.0, 1.0) * opacity;
                if covered > 0.0 {
                    let pixel = &mut self.pixels[(y * self.width + x) as usize];
                    let source = [color.2, color.1, color.0, 255];
                    for (old, new) in pixel.iter_mut().zip(source) {
                        *old = (f32::from(new) * covered + f32::from(*old) * (1.0 - covered)).round() as u8;
                    }
                }
            }
        }
    }
}

type Spot = (f32, f32);

fn away(a: Spot, b: Spot) -> f32 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

pub(crate) fn circle(center: Spot, radius: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| away((x, y), center) - radius
}

/// A line with round ends.
pub(crate) fn line(from: Spot, to: Spot, width: f32) -> impl Fn(f32, f32) -> f32 {
    move |x, y| {
        let along = (to.0 - from.0, to.1 - from.1);
        let length = (along.0 * along.0 + along.1 * along.1).max(f32::EPSILON);
        let part = (((x - from.0) * along.0 + (y - from.1) * along.1) / length).clamp(0.0, 1.0);
        away((x, y), (from.0 + along.0 * part, from.1 + along.1 * part)) - width / 2.0
    }
}

/// Part of a circle with round ends. Angles count clockwise from three o'clock.
fn arc(center: Spot, radius: f32, width: f32, start: f32, length: f32) -> impl Fn(f32, f32) -> f32 {
    let end = |angle: f32| (center.0 + radius * angle.cos(), center.1 + radius * angle.sin());
    let ends = (end(start), end(start + length));
    move |x, y| {
        let from_line = (away((x, y), center) - radius).abs() - width / 2.0;
        // Spares the slow part for the many pixels that are far off.
        if from_line > 1.0 || length >= TAU {
            return from_line;
        }
        if ((y - center.1).atan2(x - center.0) - start).rem_euclid(TAU) <= length {
            return from_line;
        }
        away((x, y), ends.0).min(away((x, y), ends.1)) - width / 2.0
    }
}

pub(crate) fn rounded(left: f32, top: f32, right: f32, bottom: f32, radius: f32) -> impl Fn(f32, f32) -> f32 {
    let (center, half) = (((left + right) / 2.0, (top + bottom) / 2.0), ((right - left) / 2.0, (bottom - top) / 2.0));
    move |x, y| {
        let (dx, dy) = ((x - center.0).abs() - half.0 + radius, (y - center.1).abs() - half.1 + radius);
        dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct Looks {
    state: State,
    /// The pointer is on it.
    hover: bool,
    bypass: bool,
    /// The user asked Windows for less animation.
    still: bool,
}

impl Looks {
    fn moves(&self) -> bool {
        !self.still && !self.hover && matches!(self.state, State::Working | State::Waiting)
    }
}

/// The part that can be clicked, as big as `size` says.
fn draw_disc(pixels: &mut [[u8; 4]], size: i32, looks: Looks) {
    let unit = size as f32 / SIGN_SIZE;
    let all = Rect { left: 0, top: 0, right: size, bottom: size };
    let at = |x: f32, y: f32| (x * unit, y * unit);
    let middle = at(13.0, 13.0);
    let mut drawing = Drawing { pixels, width: size };
    let waiting = looks.state == State::Waiting && !looks.hover;
    let (color, opacity) = match looks.hover {
        true => (RED, 1.0),
        false if waiting => (OCHRE, 1.0),
        false => (DARK, 0.45),
    };
    // Half a pixel smaller than its square, so the smooth edge is not cut off.
    drawing.fill(all, color, opacity, circle(middle, size as f32 / 2.0 - 0.25));
    if looks.state == State::Done {
        let (left, low, right) = (at(7.6, 13.4), at(11.2, 17.0), at(18.2, 9.4));
        let (short, long) = (line(left, low, 2.2 * unit), line(low, right, 2.2 * unit));
        drawing.fill(all, WHITE, 1.0, move |x, y| short(x, y).min(long(x, y)));
    } else if waiting {
        let hook = arc(at(13.0, 10.6), 2.75 * unit, 1.9 * unit, -PI, PI + 0.75);
        let bend = line(at(13.0 + 2.75 * 0.75f32.cos(), 10.6 + 2.75 * 0.75f32.sin()), at(13.2, 14.1), 1.9 * unit);
        let stem = line(at(13.2, 14.1), at(13.1, 14.8), 1.9 * unit);
        let dot = circle(at(13.1, 17.9), 1.25 * unit);
        drawing.fill(all, INDIGO, 1.0, move |x, y| hook(x, y).min(bend(x, y)).min(stem(x, y)).min(dot(x, y)));
    } else {
        let ((left, top), (right, bottom)) = (at(9.0, 9.0), at(17.0, 17.0));
        drawing.fill(all, WHITE, 1.0, rounded(left, top, right, bottom, unit));
    }
}

/// The width of the picture with the ring, which has the same middle as the disc.
fn ring_size(size: i32) -> i32 {
    let half = (RING * PULSE.1 + RING_WIDTH) * size as f32 / SIGN_SIZE - size as f32 / 2.0;
    size + 2 * (half.ceil() as i32 + 1)
}

/// Everything around the disc. Clicks go through it.
fn draw_ring(pixels: &mut [[u8; 4]], size: i32, looks: Looks, passed: Duration) {
    let (whole, unit) = (ring_size(size), size as f32 / SIGN_SIZE);
    let all = Rect { left: 0, top: 0, right: whole, bottom: whole };
    let middle = (whole as f32 / 2.0, whole as f32 / 2.0);
    let mut drawing = Drawing { pixels, width: whole };
    let part = |time: Duration| if looks.moves() { (passed.as_secs_f32() / time.as_secs_f32()).fract() } else { 0.0 };
    let (radius, width) = (RING * unit, RING_WIDTH * unit);
    match looks.state {
        _ if looks.hover => {}
        State::Working => {
            drawing.fill(all, DARK, 0.55, arc(middle, radius, width, part(TURN_TIME) * TAU, 22.0 / RING));
        }
        State::Holding => drawing.fill(all, DARK, 0.55, arc(middle, radius, width, 0.0, TAU)),
        State::Waiting if looks.moves() => {
            let left = 1.0 - part(PULSE_TIME);
            let grown = 1.0 - left * left;
            let radius = radius * (PULSE.0 + (PULSE.1 - PULSE.0) * grown);
            drawing.fill(all, OCHRE, 1.0 - grown, arc(middle, radius, width, 0.0, TAU));
        }
        State::Waiting => drawing.fill(all, OCHRE, 1.0, arc(middle, radius, width, 0.0, TAU)),
        State::Done => {}
    }
    if looks.bypass && looks.state != State::Done {
        let (x, y) = (middle.0 + 9.5 * unit, middle.1 - 9.5 * unit);
        drawing.fill(all, RUST, 1.0, circle((x, y), 5.0 * unit));
        let bar = |top: f32, bottom: f32| rounded(x - 0.7 * unit, y + top * unit, x + 0.7 * unit, y + bottom * unit, 0.0);
        let (long, short) = (bar(-2.7, 0.7), bar(1.5, 2.9));
        drawing.fill(all, WHITE, 1.0, move |x, y| long(x, y).min(short(x, y)));
    }
}

/// The smallest part that holds every pixel that is not the same in both pictures. `None` when they are the same.
fn difference(before: &[[u8; 4]], after: &[[u8; 4]], width: i32) -> Option<Rect> {
    let changed = before.iter().zip(after).enumerate().filter(|(_, (before, after))| before != after);
    let spots = changed.map(|(at, _)| (at as i32 % width.max(1), at as i32 / width.max(1)));
    spots.map(|(x, y)| Rect { left: x, top: y, right: x + 1, bottom: y + 1 }).reduce(both)
}

/// The smallest area around both.
fn both(a: Rect, b: Rect) -> Rect {
    Rect { left: a.left.min(b.left), top: a.top.min(b.top), right: a.right.max(b.right), bottom: a.bottom.max(b.bottom) }
}

fn square(left: i32, top: i32, size: i32) -> Rect {
    Rect { left, top, right: left + size, bottom: top + size }
}

/// The corner above the clock. `scale` is 1.25 for a screen at 125%.
fn home(work_area: Rect, scale: f32) -> Rect {
    let (size, margin) = ((SIGN_SIZE * scale) as i32, (SIGN_MARGIN * scale) as i32);
    square(work_area.right - size - margin, work_area.bottom - size - margin, size)
}

/// Where the button can go while something sits on its corner that nothing can be put on top of, such as a
/// notification: right above that, or else right beside it.
fn detours(home: Rect, work_area: Rect, cover: Rect) -> Vec<Rect> {
    let (size, margin) = (home.width(), work_area.right - home.right);
    let places = [square(home.left, cover.top - margin - size, size), square(cover.left - margin - size, home.top, size)];
    places.into_iter().filter(|place| place.intersect(&work_area) == *place).collect()
}

/// Places that must all be free before the button counts as visible.
fn probes(disc: Rect) -> [Point; 5] {
    let (middle, step) = (disc.center(), disc.width() * 3 / 10);
    [(0, 0), (-step, 0), (step, 0), (0, -step), (0, step)].map(|(x, y)| Point { x: middle.x + x, y: middle.y + y })
}

#[cfg(windows)]
mod live {
    use std::cell::{Cell, RefCell};
    use std::mem::offset_of;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
    use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
    use std::thread;
    use std::time::Instant;

    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAKED, DwmGetWindowAttribute};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::*;
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, PCWSTR, PWSTR, w};
    use zerzura_core::mode::Mode;
    use zerzura_core::presence::{Answer, Presence, Question, StopHandler};
    use zerzura_core::strings::Strings;
    use zerzura_core::{Cancel, Error, ErrorKind, Result};

    use super::*;
    use crate::remote::{self, Granted, InRemote, Watcher, Watching};
    use crate::{ask, input, refused, screen};

    const FRAME: u32 = 40;
    const TEND: u32 = 1000;
    /// How long the check mark stays.
    const FAREWELL: u32 = 2500;
    const WAKE: u32 = WM_APP;

    /// The longest that `show` takes.
    const PATIENCE: Duration = Duration::from_secs(4);
    const SHORTCUTS: std::ops::Range<i32> = 1..5;

    const MOVE: usize = 1;
    const LOOK_AFTER: usize = 2;
    const LEAVE: usize = 3;

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(PoisonError::into_inner)
    }

    enum Order {
        Show(State, Sender<Result<()>>),
        /// Back on top, because a question was put on the screen.
        Raise,
        /// Out from under what covers it, now and not at the next look.
        MakeWay(Sender<()>),
    }

    /// What the button's thread and all others know.
    struct Shared {
        stop: Mutex<Option<StopHandler>>,
        /// The disc, or 0 while there is none.
        window: AtomicIsize,
        /// Whether it is there to be pressed. False for the check mark at the end.
        shown: AtomicBool,
        captured: AtomicBool,
        /// Where screenshots show questions. One can still fade while the next is already there.
        cards: Mutex<Vec<(u32, Rect)>>,
        asked: AtomicU32,
        place: Mutex<Rect>,
        shortcut: Mutex<Option<&'static str>>,
        watcher: Watcher,
        language: String,
        bypass: bool,
    }

    /// The stop button and the questions, for [`zerzura_core::presence::Light`].
    pub struct Sign {
        shared: Arc<Shared>,
        orders: Mutex<Option<Sender<Order>>>,
        watching: Mutex<Option<Watching>>,
    }

    impl Sign {
        pub fn new(language: &str, mode: Mode, in_remote: InRemote) -> Self {
            screen::use_real_pixels();
            let shared = Shared {
                stop: Mutex::default(),
                window: AtomicIsize::new(0),
                shown: AtomicBool::new(false),
                captured: AtomicBool::new(true),
                cards: Mutex::default(),
                asked: AtomicU32::new(0),
                place: Mutex::default(),
                shortcut: Mutex::default(),
                watcher: Watcher::new(in_remote),
                language: language.to_owned(),
                bypass: mode == Mode::Bypass,
            };
            Self { shared: Arc::new(shared), orders: Mutex::default(), watching: Mutex::default() }
        }

        /// The keys that press it right now, such as `Ctrl+Alt+F12`. `None` while it is away, or when other programs own them.
        pub fn shortcut(&self) -> Option<&'static str> {
            *lock(&self.shared.shortcut)
        }

        /// Hands it to the button's thread, which is started when there is none. Nothing is locked while it waits, so
        /// questions and stops go on meanwhile.
        fn order(&self, state: State, end: Instant) -> Result<()> {
            let late = || Error::new(ErrorKind::Timeout, "Its window does not answer.");
            let left = |most: u64| Duration::from_millis(most).min(end.saturating_duration_since(Instant::now()));
            let known = lock(&self.orders).clone().filter(|_| self.shared.window().is_some());
            let sender = match known {
                Some(sender) => sender,
                None => {
                    // Letting go of the former sender ends a thread that was stuck, once it gets going again.
                    *lock(&self.orders) = None;
                    let (sender, received) = mpsc::channel();
                    let (ready, started) = mpsc::channel();
                    let shared = self.shared.clone();
                    let begin = move || {
                        if catch_unwind(AssertUnwindSafe(|| live(&shared, received, &ready))).is_err() {
                            shared.window.store(0, Ordering::Release);
                        }
                    };
                    let name = thread::Builder::new().name("stop button".into());
                    name.spawn(begin).map_err(|error| Error::new(ErrorKind::Failed, format!("Its thread did not start: {error}.")))?;
                    started.recv_timeout(left(2000)).map_err(|_| late())??;
                    *lock(&self.orders) = Some(sender.clone());
                    sender
                }
            };
            let (tell, told) = mpsc::channel();
            sender.send(Order::Show(state, tell)).map_err(|_| late())?;
            self.shared.wake();
            told.recv_timeout(left(1500)).map_err(|_| late())?
        }
    }

    impl Drop for Sign {
        fn drop(&mut self) {
            *lock(&self.orders) = None;
            self.shared.wake();
        }
    }

    impl Presence for Sign {
        fn on_stop(&self, stop: StopHandler) {
            *lock(&self.shared.stop) = Some(stop);
        }

        fn show(&self, state: State) -> Result<()> {
            if lock(&self.shared.stop).is_none() {
                return Err(Error::new(ErrorKind::Failed, "Nothing would happen when it is pressed."));
            }
            if state == State::Done {
                let end = Instant::now() + PATIENCE;
                let result = if self.shared.window().is_some() { self.order(state, end) } else { Ok(()) };
                *lock(&self.watching) = None;
                return result;
            }
            {
                let mut watching = lock(&self.watching);
                if watching.is_none() {
                    *watching = Some(self.shared.watcher.watch());
                }
            }
            let (mut result, end) = (Ok(()), Instant::now() + PATIENCE);
            for _ in 0..2 {
                result = self.order(state, end).and_then(|()| self.shared.seen());
                if result.is_ok() {
                    break;
                }
                if self.shared.window().is_none() || result.as_ref().is_err_and(|error| error.kind == ErrorKind::Timeout) {
                    *lock(&self.orders) = None;
                }
            }
            result
        }

        fn is_visible(&self) -> bool {
            let Err(problem) = self.shared.seen() else { return true };
            if problem.kind != ErrorKind::Covered {
                return false;
            }
            // Its thread looks only once a second, and most of what covers it can be helped.
            let orders = lock(&self.orders).clone();
            let (tell, told) = mpsc::channel();
            let asked = orders.is_some_and(|orders| orders.send(Order::MakeWay(tell)).is_ok());
            self.shared.wake();
            asked && told.recv_timeout(Duration::from_millis(300)).is_ok() && self.shared.seen().is_ok()
        }

        fn moving_area(&self) -> Option<Rect> {
            let button = (self.shared.captured.load(Ordering::Acquire) && self.shared.shown.load(Ordering::Acquire)).then(|| {
                let disc = *lock(&self.shared.place);
                let more = (ring_size(disc.width()) - disc.width()) / 2;
                Rect { left: disc.left - more, top: disc.top - more, right: disc.right + more, bottom: disc.bottom + more }
            });
            let cards = lock(&self.shared.cards);
            button.into_iter().chain(cards.iter().map(|(_, card)| *card)).reduce(both)
        }

        fn ask(&self, question: &Question, cancel: &Cancel) -> Result<Answer> {
            cancel.check()?;
            let _watching = self.shared.watcher.watch();
            cancel.check()?;
            let (shared, orders) = (self.shared.clone(), lock(&self.orders).clone());
            let around = ask::Around {
                stop_button: Box::new(move || if shared.shown.load(Ordering::Acquire) { Some(*lock(&shared.place)) } else { home_now() }),
                raise_stop_button: {
                    let shared = self.shared.clone();
                    Box::new(move || {
                        if let Some(orders) = &orders {
                            let _ = orders.send(Order::Raise);
                            shared.wake();
                        }
                    })
                },
                exposed: {
                    let shared = self.shared.clone();
                    Box::new(move || shared.watcher.exposed())
                },
                in_pictures: {
                    let (shared, own) = (self.shared.clone(), self.shared.asked.fetch_add(1, Ordering::Relaxed));
                    Box::new(move |card| {
                        let mut cards = lock(&shared.cards);
                        cards.retain(|(asked, _)| *asked != own);
                        cards.extend(card.map(|card| (own, card)));
                    })
                },
                language: self.shared.language.clone(),
            };
            ask::ask(question, cancel, around)
        }
    }

    impl Shared {
        fn window(&self) -> Option<HWND> {
            let window = HWND(self.window.load(Ordering::Acquire) as *mut _);
            // Windows gives the number of a closed window to a new one, also in another program.
            (!window.is_invalid() && screen::process_of(window) == std::process::id()).then_some(window)
        }

        fn wake(&self) {
            if let Some(window) = self.window() {
                let _ = unsafe { PostMessageW(Some(window), WAKE, WPARAM(0), LPARAM(0)) };
            }
        }

        /// Fails with the reason when the user cannot see or press the button.
        fn seen(&self) -> Result<()> {
            let no = |kind, reason: &str| Err(Error::new(kind, reason));
            let Some(window) = self.window().filter(|_| self.shown.load(Ordering::Acquire)) else {
                return no(ErrorKind::NotFound, "It is not on the screen.");
            };
            let mut disc = RECT::default();
            unsafe {
                if GetCursorPos(&mut POINT::default()).is_err() {
                    return no(ErrorKind::Covered, "The screen is locked, or Windows asks for permission.");
                }
                if !IsWindowVisible(window).as_bool() || GetWindowRect(window, &mut disc).is_err() {
                    return no(ErrorKind::NotFound, "It is hidden.");
                }
                // Windows still calls it visible while it leaves it out of the picture.
                let (mut cloaked, size) = (0u32, size_of::<u32>() as u32);
                let asked = DwmGetWindowAttribute(window, DWMWA_CLOAKED, (&raw mut cloaked).cast(), size);
                if asked.is_ok() && cloaked != 0 {
                    return no(ErrorKind::NotFound, "Windows keeps it hidden.");
                }
                let flags = SMTO_ABORTIFHUNG | SMTO_BLOCK;
                if SendMessageTimeoutW(window, WM_NULL, WPARAM(0), LPARAM(0), flags, 300, None).0 == 0 {
                    return no(ErrorKind::Timeout, "Its window does not answer.");
                }
            }
            match covered(window, area(disc)) {
                None => Ok(()),
                Some(cover) => {
                    let title = screen::title(cover);
                    no(ErrorKind::Covered, &format!("The window \"{title}\" covers it."))
                }
            }
        }
    }

    fn area(rect: RECT) -> Rect {
        Rect { left: rect.left, top: rect.top, right: rect.right, bottom: rect.bottom }
    }

    /// What a click on the disc would reach instead. Windows that let clicks through do not count.
    fn covered(window: HWND, disc: Rect) -> Option<HWND> {
        let ours = unsafe { GetWindowThreadProcessId(window, None) };
        probes(disc).into_iter().find_map(|at| {
            let found = unsafe { WindowFromPoint(POINT { x: at.x, y: at.y }) };
            // The tooltip lies on it, and has the same thread.
            (unsafe { GetWindowThreadProcessId(found, None) } != ours).then(|| screen::window_under(at).unwrap_or_default())
        })
    }

    /// The part of the main screen without the taskbar, and its scale.
    pub fn main_screen() -> Option<(Rect, f32)> {
        let mut info = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let (mut across, mut down) = (96, 96);
        unsafe {
            let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
            if !GetMonitorInfoW(monitor, &mut info).as_bool() {
                return None;
            }
            let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut across, &mut down);
        }
        Some((area(info.rcWork), across as f32 / 96.0))
    }

    /// Where the button belongs right now.
    fn home_now() -> Option<Rect> {
        main_screen().map(|(work_area, scale)| home(work_area, scale))
    }

    /// The setting for people who get sick or distracted from movement.
    pub fn free_of_animation() -> bool {
        let mut animated = TRUE;
        let read = unsafe {
            SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some((&raw mut animated).cast()), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0))
        };
        read.is_ok() && !animated.as_bool()
    }

    /// A picture that Windows can write text in and show as a window with see-through parts.
    pub struct Surface {
        context: HDC,
        before: HGDIOBJ,
        bitmap: HBITMAP,
        pixels: *mut [u8; 4],
        pub width: i32,
        pub height: i32,
    }

    impl Surface {
        /// Everything see-through.
        pub fn new(width: i32, height: i32) -> windows::core::Result<Self> {
            let (width, height) = (width.clamp(1, 8192), height.clamp(1, 8192));
            let info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: width,
                    // Negative means the first row is the top one.
                    biHeight: -height,
                    biPlanes: 1,
                    biBitCount: 32,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut pixels = std::ptr::null_mut();
            unsafe {
                let bitmap = CreateDIBSection(None, &info, DIB_RGB_COLORS, &mut pixels, None, 0)?;
                let context = CreateCompatibleDC(None);
                if context.is_invalid() {
                    let error = windows::core::Error::from_thread();
                    let _ = DeleteObject(bitmap.into());
                    return Err(error);
                }
                let before = SelectObject(context, bitmap.into());
                Ok(Self { context, before, bitmap, pixels: pixels.cast(), width, height })
            }
        }

        pub fn context(&self) -> HDC {
            self.context
        }

        pub fn pixels(&mut self) -> &mut [[u8; 4]] {
            unsafe {
                // Windows may still be writing text.
                let _ = GdiFlush();
                std::slice::from_raw_parts_mut(self.pixels, self.width as usize * self.height as usize)
            }
        }

        /// Makes this the whole look of a layered window, at this place.
        pub fn put_on(&self, window: HWND, at: Point, opacity: f32) -> windows::core::Result<()> {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let (place, size) = (POINT { x: at.x, y: at.y }, SIZE { cx: self.width, cy: self.height });
            let (start, key) = (POINT::default(), COLORREF(0));
            let (source, blend) = (Some(self.context), Some(&raw const blend));
            unsafe { UpdateLayeredWindow(window, None, Some(&place), Some(&size), source, Some(&start), key, blend, ULW_ALPHA) }
        }
    }

    impl Surface {
        /// The same for a window that has this size and place already, when only a part of the picture is new.
        fn put_part_on(&self, window: HWND, part: Rect) -> windows::core::Result<()> {
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
                ..Default::default()
            };
            let (size, start) = (SIZE { cx: self.width, cy: self.height }, POINT::default());
            let part = RECT { left: part.left, top: part.top, right: part.right, bottom: part.bottom };
            let info = UPDATELAYEREDWINDOWINFO {
                cbSize: size_of::<UPDATELAYEREDWINDOWINFO>() as u32,
                psize: &size,
                hdcSrc: self.context,
                pptSrc: &start,
                pblend: &blend,
                dwFlags: ULW_ALPHA,
                prcDirty: &part,
                ..Default::default()
            };
            unsafe { UpdateLayeredWindowIndirect(window, &info) }.ok()
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            unsafe {
                // A bitmap that is still selected cannot be deleted.
                SelectObject(self.context, self.before);
                let _ = DeleteDC(self.context);
                let _ = DeleteObject(self.bitmap.into());
            }
        }
    }

    /// Whether Zerzura made this click or key itself, so it must not press its own buttons. A question can appear right
    /// between the last look at the screen and the click. Input that other programs make still counts: that is how a user
    /// presses stop from another device. Only true right after the message was taken from the queue.
    pub fn sent_by_us(message: &MSG) -> bool {
        let edges = WM_NCMOUSEMOVE..=WM_NCXBUTTONDBLCLK;
        let input = (WM_MOUSEFIRST..=WM_MOUSELAST).contains(&message.message)
            || (WM_KEYFIRST..=WM_KEYLAST).contains(&message.message)
            || edges.contains(&message.message);
        input && unsafe { GetMessageExtraInfo() }.0 as usize == input::SENT_BY_US
    }

    /// Runs what a window does with a message. A panic may not travel through Windows, so it ends the thread's loop instead.
    pub fn safely(window: HWND, message: u32, w: WPARAM, l: LPARAM, handle: impl FnOnce() -> Option<LRESULT>) -> LRESULT {
        match catch_unwind(AssertUnwindSafe(handle)) {
            Ok(Some(result)) => result,
            Ok(None) => unsafe { DefWindowProcW(window, message, w, l) },
            Err(_) => {
                unsafe { PostQuitMessage(1) };
                LRESULT(0)
            }
        }
    }

    /// Windows calls back while another call is still running, so nothing here is ever borrowed for long.
    struct Stage {
        shared: Arc<Shared>,
        orders: Receiver<Order>,
        disc: HWND,
        ring: HWND,
        tip: HWND,
        taskbar_created: u32,
        state: Cell<State>,
        /// On the screen, the check mark at the end included.
        present: Cell<bool>,
        hover: Cell<bool>,
        still: Cell<bool>,
        place: Cell<Rect>,
        /// Sits on the corner, so the button is somewhere else.
        cover: Cell<Option<HWND>>,
        since: Cell<Instant>,
        hidden: Granted,
        shortcut: Cell<Option<&'static str>>,
        frame: RefCell<Option<Frame>>,
    }

    /// The ring as Windows shows it now.
    struct Frame {
        picture: Surface,
        shown: Vec<[u8; 4]>,
        at: Point,
    }

    thread_local! {
        static STAGE: RefCell<Option<Rc<Stage>>> = const { RefCell::new(None) };
    }

    unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        safely(window, message, w, l, || {
            let stage = STAGE.try_with(|stage| stage.borrow().clone()).ok().flatten()?;
            stage.message(window, message, w, l)
        })
    }

    /// The whole life of the button's thread.
    fn live(shared: &Arc<Shared>, orders: Receiver<Order>, ready: &Sender<Result<()>>) {
        let stage = match Stage::new(shared.clone(), orders) {
            Ok(stage) => Rc::new(stage),
            Err(error) => return drop(ready.send(Err(refused("Its window could not be made.", error)))),
        };
        let own = stage.disc.0 as isize;
        STAGE.set(Some(stage.clone()));
        // What an earlier thread said about itself no longer holds.
        shared.shown.store(false, Ordering::Release);
        *lock(&shared.shortcut) = None;
        shared.window.store(own, Ordering::Release);
        let _ = ready.send(Ok(()));
        let mut message = MSG::default();
        unsafe {
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                if !sent_by_us(&message) {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        stage.release_shortcut();
        if stage.is_the_one() {
            shared.shown.store(false, Ordering::Release);
        }
        let _ = shared.window.compare_exchange(own, 0, Ordering::AcqRel, Ordering::Acquire);
        STAGE.set(None);
        for window in [stage.tip, stage.ring, stage.disc] {
            let _ = unsafe { DestroyWindow(window) };
        }
    }

    impl Stage {
        fn new(shared: Arc<Shared>, orders: Receiver<Order>) -> windows::core::Result<Self> {
            let name = HSTRING::from(Strings::of(&shared.language).stop);
            let class = w!("ZerzuraStopButton");
            unsafe {
                let instance = GetModuleHandleW(None)?.into();
                // Fails when an earlier thread made the class, and that one does just as well.
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(procedure),
                    hInstance: instance,
                    hCursor: LoadCursorW(None, IDC_HAND)?,
                    lpszClassName: class,
                    ..Default::default()
                });
                let look = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
                let make = |look, name: &HSTRING, owner| {
                    CreateWindowExW(look, class, name, WS_POPUP, 0, 0, 1, 1, owner, None, Some(instance), None)
                };
                let disc = make(look, &name, None)?;
                // A window of its own, because Windows only lets clicks through whole windows. Its owner keeps it on top.
                let ring = make(look | WS_EX_TRANSPARENT, &HSTRING::new(), Some(disc))?;
                Ok(Self {
                    tip: tooltip(disc, instance),
                    shared,
                    orders,
                    disc,
                    ring,
                    taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
                    state: Cell::new(State::Done),
                    present: Cell::new(false),
                    hover: Cell::new(false),
                    still: Cell::new(free_of_animation()),
                    place: Cell::default(),
                    cover: Cell::new(None),
                    since: Cell::new(Instant::now()),
                    hidden: Granted::default(),
                    shortcut: Cell::new(None),
                    frame: RefCell::default(),
                })
            }
        }

        /// Another thread takes over when this one was stuck for too long. From then on this one only has to end.
        fn is_the_one(&self) -> bool {
            self.shared.window.load(Ordering::Acquire) == self.disc.0 as isize
        }

        fn message(&self, window: HWND, message: u32, w: WPARAM, _: LPARAM) -> Option<LRESULT> {
            if !self.is_the_one() && message != WM_HOTKEY {
                unsafe { PostQuitMessage(0) };
                return None;
            }
            match message {
                WAKE => self.obey(),
                WM_TIMER if w.0 == MOVE => drop(self.draw_ring()),
                WM_TIMER if w.0 == LOOK_AFTER => self.look_after(),
                WM_TIMER if w.0 == LEAVE => self.leave(),
                WM_HOTKEY => self.stop(),
                // Holding a finger on a touch screen counts as the right button.
                WM_LBUTTONDOWN | WM_RBUTTONDOWN | WM_MBUTTONDOWN if window == self.disc => match self.state.get() {
                    State::Done => self.leave(),
                    _ => self.stop(),
                },
                WM_MOUSEMOVE if window == self.disc => self.pointed_at(true),
                WM_MOUSELEAVE => self.pointed_at(false),
                WM_MOUSEACTIVATE => return Some(LRESULT(MA_NOACTIVATE as isize)),
                // Only Zerzura takes it away.
                WM_CLOSE => {}
                WM_DISPLAYCHANGE | WM_SETTINGCHANGE | WM_DPICHANGED if window == self.disc => {
                    self.look_after();
                    return None;
                }
                other if other == self.taskbar_created && window == self.disc => self.look_after(),
                _ => return None,
            }
            Some(LRESULT(0))
        }

        fn stop(&self) {
            let stop = lock(&self.shared.stop).clone();
            if let Some(stop) = stop.filter(|_| self.shared.shown.load(Ordering::Acquire)) {
                stop();
            }
        }

        fn obey(&self) {
            loop {
                match self.orders.try_recv() {
                    Ok(Order::Show(state, tell)) => {
                        let result = self.show(state).map_err(|error| refused("It could not be drawn.", error));
                        let _ = tell.send(result);
                    }
                    Ok(Order::Raise) => self.raise(),
                    Ok(Order::MakeWay(tell)) => {
                        if self.present.get() {
                            self.make_way();
                        }
                        let _ = tell.send(());
                    }
                    Err(TryRecvError::Empty) => return,
                    Err(TryRecvError::Disconnected) => return unsafe { PostQuitMessage(0) },
                }
            }
        }

        fn looks(&self) -> Looks {
            let (state, still) = (self.state.get(), self.still.get());
            Looks { state, still, hover: self.hover.get() && state != State::Done, bypass: self.shared.bypass }
        }

        fn show(&self, state: State) -> windows::core::Result<()> {
            if state == State::Done && !self.present.get() {
                return Ok(());
            }
            if state != self.state.replace(state) {
                self.since.set(Instant::now());
            }
            unsafe {
                let _ = KillTimer(Some(self.disc), LEAVE);
                if state == State::Done {
                    self.shared.shown.store(false, Ordering::Release);
                    self.release_shortcut();
                    SetTimer(Some(self.disc), LEAVE, FAREWELL, None);
                    return self.draw();
                }
                self.take_shortcut();
                self.expose();
                let first = !self.present.replace(true);
                self.settle_down();
                self.draw()?;
                if first {
                    for window in [self.disc, self.ring] {
                        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
                    }
                }
                self.raise();
                self.make_way();
                SetTimer(Some(self.disc), LOOK_AFTER, TEND, None);
            }
            self.shared.shown.store(true, Ordering::Release);
            Ok(())
        }

        fn leave(&self) {
            self.present.set(false);
            self.shared.shown.store(false, Ordering::Release);
            self.hover.set(false);
            self.release_shortcut();
            unsafe {
                for timer in [MOVE, LOOK_AFTER, LEAVE] {
                    let _ = KillTimer(Some(self.disc), timer);
                }
                for window in [self.ring, self.disc] {
                    let _ = ShowWindow(window, SW_HIDE);
                }
            }
        }

        /// Everything that can change without a message, or whose message can get lost.
        fn look_after(&self) {
            self.obey();
            if !self.present.get() {
                return;
            }
            let still = free_of_animation();
            if still != self.still.replace(still) {
                let _ = self.draw();
            }
            self.expose();
            if self.settle_down() {
                let _ = self.draw();
            }
            self.make_way();
            if self.state.get() != State::Done {
                self.take_shortcut();
            }
            let mut at = POINT::default();
            if self.hover.get() && unsafe { GetCursorPos(&mut at).is_err() || WindowFromPoint(at) != self.disc } {
                self.pointed_at(false);
            }
        }

        fn pointed_at(&self, hover: bool) {
            if hover {
                let mut leaving = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: self.disc,
                    dwHoverTime: 0,
                };
                let _ = unsafe { TrackMouseEvent(&mut leaving) };
            }
            if hover != self.hover.replace(hover) {
                let _ = self.draw();
            }
        }

        /// Goes where it belongs, when the screen, its scale or the taskbar changed. Says whether it moved.
        fn settle_down(&self) -> bool {
            let Some(home) = home_now() else { return false };
            if let Some(cover) = self.cover.get() {
                let corner = home.center();
                if home.width() == self.place.get().width() && screen::window_under(corner) == Some(cover) {
                    return false;
                }
                self.cover.set(None);
            }
            self.go_to(home)
        }

        fn go_to(&self, place: Rect) -> bool {
            *lock(&self.shared.place) = place;
            self.place.replace(place) != place
        }

        /// When raising it does not help, it moves out from under what covers it.
        fn make_way(&self) {
            if covered(self.disc, self.place.get()).is_none() {
                return;
            }
            self.raise();
            let Some(cover) = covered(self.disc, self.place.get()) else { return };
            let (mut found, home) = (RECT::default(), home_now());
            let (Some((work_area, _)), Some(home)) = (main_screen(), home) else { return };
            if unsafe { GetWindowRect(cover, &mut found) }.is_err() {
                return;
            }
            for place in detours(home, work_area, area(found)) {
                self.go_to(place);
                if self.draw().is_ok() && covered(self.disc, place).is_none() {
                    self.cover.set(Some(cover));
                    return;
                }
            }
            self.go_to(home);
            let _ = self.draw();
        }

        fn raise(&self) {
            let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE;
            for window in [self.disc, self.ring] {
                let _ = unsafe { SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
            }
        }

        fn draw(&self) -> windows::core::Result<()> {
            let (place, looks) = (self.place.get(), self.looks());
            let mut surface = Surface::new(place.width(), place.width())?;
            draw_disc(surface.pixels(), place.width(), looks);
            surface.put_on(self.disc, Point { x: place.left, y: place.top }, 1.0)?;
            self.draw_ring()?;
            unsafe {
                if looks.moves() && self.present.get() {
                    SetTimer(Some(self.disc), MOVE, FRAME, None);
                } else {
                    let _ = KillTimer(Some(self.disc), MOVE);
                }
            }
            Ok(())
        }

        /// Only bothers Windows when the picture is another one than before, and then only with the part that changed.
        fn draw_ring(&self) -> windows::core::Result<()> {
            let place = self.place.get();
            let whole = ring_size(place.width());
            let more = (whole - place.width()) / 2;
            let at = Point { x: place.left - more, y: place.top - more };
            let known = self.frame.take().filter(|frame| frame.picture.width == whole);
            let (mut picture, before) = match known {
                Some(Frame { picture, shown, at: before }) => (picture, Some((shown, before))),
                None => (Surface::new(whole, whole)?, None),
            };
            let pixels = picture.pixels();
            pixels.fill([0; 4]);
            draw_ring(pixels, place.width(), self.looks(), self.since.get().elapsed());
            let shown = pixels.to_vec();
            match before {
                Some((before, there)) if there == at => {
                    if let Some(part) = difference(&before, &shown, whole) {
                        picture.put_part_on(self.ring, part)?;
                    }
                }
                _ => picture.put_on(self.ring, at, 1.0)?,
            }
            self.frame.replace(Some(Frame { picture, shown, at }));
            Ok(())
        }

        fn expose(&self) {
            let exposed = self.shared.watcher.exposed();
            let hidden = self.hidden.ask(!exposed, |hidden| {
                // Nothing depends on the hint.
                remote::hide_from_capture(self.tip, hidden);
                [self.disc, self.ring].map(|window| remote::hide_from_capture(window, hidden)) == [true, true]
            });
            self.shared.captured.store(exposed || !hidden, Ordering::Release);
        }

        fn take_shortcut(&self) {
            if self.shortcut.get().is_some() {
                return;
            }
            // Windows compares all four of these keys, and Zerzura may be holding Shift or the Windows key right now.
            let held = [HOT_KEY_MODIFIERS(0), MOD_SHIFT, MOD_WIN, MOD_SHIFT | MOD_WIN];
            let free = |key: VIRTUAL_KEY| {
                let take = |(id, more): (i32, HOT_KEY_MODIFIERS)| {
                    let with = MOD_CONTROL | MOD_ALT | MOD_NOREPEAT | more;
                    unsafe { RegisterHotKey(Some(self.disc), id, with, u32::from(key.0)) }.is_ok()
                };
                let taken = (SHORTCUTS.zip(held)).map(take).collect::<Vec<_>>();
                // Without the usual one, the others would be a riddle.
                if !taken[0] {
                    self.unregister();
                }
                taken[0]
            };
            // Some graphics drivers already own the first one.
            let keys = [(VK_F12, "Ctrl+Alt+F12"), (VK_F11, "Ctrl+Alt+F11")];
            let shortcut = keys.into_iter().find(|(key, _)| free(*key)).map(|(_, name)| name);
            self.shortcut.set(shortcut);
            *lock(&self.shared.shortcut) = shortcut;
            self.tell_shortcut(shortcut);
        }

        fn unregister(&self) {
            for id in SHORTCUTS {
                let _ = unsafe { UnregisterHotKey(Some(self.disc), id) };
            }
        }

        fn release_shortcut(&self) {
            if self.shortcut.take().is_some() {
                self.unregister();
                if self.is_the_one() {
                    *lock(&self.shared.shortcut) = None;
                }
            }
        }

        fn tell_shortcut(&self, shortcut: Option<&str>) {
            let stop = Strings::of(&self.shared.language).stop;
            let text = shortcut.map_or(stop.to_owned(), |shortcut| format!("{stop} ({shortcut})"));
            let mut text: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let tool = tool(self.disc, PWSTR(text.as_mut_ptr()));
            unsafe { SendMessageW(self.tip, TTM_UPDATETIPTEXTW, None, Some(LPARAM(&raw const tool as isize))) };
        }
    }

    fn tool(disc: HWND, text: PWSTR) -> TTTOOLINFOW {
        TTTOOLINFOW {
            // The classic controls, which a program without a manifest gets, turn down the size with the newer last field.
            cbSize: offset_of!(TTTOOLINFOW, lpReserved) as u32,
            uFlags: TTF_IDISHWND | TTF_SUBCLASS,
            hwnd: disc,
            uId: disc.0 as usize,
            lpszText: text,
            ..Default::default()
        }
    }

    /// Without it the button still works, so nothing depends on it.
    fn tooltip(disc: HWND, instance: HINSTANCE) -> HWND {
        let classes = INITCOMMONCONTROLSEX { dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32, dwICC: ICC_BAR_CLASSES };
        let style = WS_POPUP | WINDOW_STYLE(TTS_ALWAYSTIP | TTS_NOPREFIX);
        unsafe {
            let _ = InitCommonControlsEx(&classes);
            let look = WS_EX_TOPMOST | WS_EX_NOACTIVATE;
            let made = CreateWindowExW(look, TOOLTIPS_CLASSW, PCWSTR::null(), style, 0, 0, 0, 0, Some(disc), None, Some(instance), None);
            let Ok(tip) = made else { return HWND::default() };
            let mut empty = [0u16];
            let tool = tool(disc, PWSTR(empty.as_mut_ptr()));
            SendMessageW(tip, TTM_ADDTOOLW, None, Some(LPARAM(&raw const tool as isize)));
            SendMessageW(tip, TTM_SETDELAYTIME, Some(WPARAM(TTDT_INITIAL as usize)), Some(LPARAM(200)));
            tip
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOOKS: Looks = Looks { state: State::Working, hover: false, bypass: false, still: false };
    const SIZES: [i32; 5] = [26, 32, 39, 52, 78];

    fn disc(size: i32, looks: Looks) -> Vec<[u8; 4]> {
        let mut pixels = vec![[0; 4]; (size * size) as usize];
        draw_disc(&mut pixels, size, looks);
        pixels
    }

    fn ring(size: i32, looks: Looks, ms: u64) -> Vec<[u8; 4]> {
        let whole = ring_size(size);
        let mut pixels = vec![[0; 4]; (whole * whole) as usize];
        draw_ring(&mut pixels, size, looks, Duration::from_millis(ms));
        pixels
    }

    #[test]
    fn colors_never_exceed_their_alpha() {
        for state in [State::Working, State::Holding, State::Waiting, State::Done] {
            for (hover, bypass) in [(false, false), (true, false), (false, true), (true, true)] {
                let looks = Looks { state, hover, bypass, still: false };
                for size in SIZES {
                    for pixel in disc(size, looks).iter().chain(&ring(size, looks, 700)) {
                        assert!(pixel[..3].iter().all(|part| *part <= pixel[3]), "{looks:?} {size} {pixel:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn only_the_part_that_changed_is_drawn_again() {
        let size = 32;
        let (first, whole) = (ring(size, LOOKS, 1000), ring_size(size));
        assert_eq!(difference(&first, &first, whole), None);
        let next = ring(size, LOOKS, 1040);
        let part = difference(&first, &next, whole).unwrap();
        assert!(part.width() * part.height() < whole * whole / 2, "{part:?} of {whole}");
        for (at, (before, after)) in first.iter().zip(&next).enumerate() {
            let at = Point { x: at as i32 % whole, y: at as i32 / whole };
            assert!(before == after || part.contains(at), "{at:?}");
        }
        assert!(difference(&first, &ring(size, Looks { still: true, ..LOOKS }, 1000), whole).is_some());
    }

    #[test]
    fn the_disc_fills_its_square_and_leaves_the_corners_to_others() {
        for size in SIZES {
            let pixels = disc(size, LOOKS);
            let at = |x: i32, y: i32| pixels[(y * size + x) as usize][3];
            assert_eq!([at(0, 0), at(size - 1, 0), at(0, size - 1), at(size - 1, size - 1)], [0; 4]);
            assert!(at(size / 2, 0) > 0 && at(0, size / 2) > 0 && at(size - 1, size / 2) > 0, "{size}");
            assert_eq!(at(size / 2, size / 6), 115, "45 percent");
            assert_eq!(at(size / 2, size / 2), 255);
        }
    }

    #[test]
    fn nothing_of_the_ring_is_cut_off() {
        let states = [State::Working, State::Holding, State::Waiting];
        for size in SIZES {
            for ms in (0..2600).step_by(50) {
                for state in states {
                    let (pixels, whole) = (ring(size, Looks { state, bypass: true, ..LOOKS }, ms), ring_size(size));
                    let edge = |at: i32| at == 0 || at == whole - 1;
                    let cut = (0..whole * whole).any(|i| (edge(i % whole) || edge(i / whole)) && pixels[i as usize][3] > 0);
                    assert!(!cut, "{state:?} {size} {ms}");
                }
            }
        }
    }

    #[test]
    fn each_state_looks_different_also_without_movement() {
        let still = Looks { still: true, ..LOOKS };
        let looks = [State::Working, State::Holding, State::Waiting, State::Done].map(|state| Looks { state, ..still });
        let more = [Looks { hover: true, ..still }, Looks { bypass: true, ..still }];
        let seen: Vec<_> = looks.into_iter().chain(more).map(|looks| (disc(32, looks), ring(32, looks, 0))).collect();
        for (index, one) in seen.iter().enumerate() {
            assert!(!seen[index + 1..].contains(one), "{index}");
        }
    }

    #[test]
    fn only_working_and_waiting_move() {
        let moves = |looks| ring(32, looks, 100) != ring(32, looks, 600);
        for state in [State::Working, State::Holding, State::Waiting, State::Done] {
            let looks = Looks { state, ..LOOKS };
            assert_eq!(moves(looks), looks.moves());
            assert_eq!(moves(looks), matches!(state, State::Working | State::Waiting), "{state:?}");
            assert!(!moves(Looks { still: true, ..looks }) && !moves(Looks { hover: true, ..looks }));
        }
    }

    #[test]
    fn the_corner_is_where_the_first_version_had_it() {
        let at = |scale| home(Rect { left: 0, top: 0, right: 1920, bottom: 1032 }, scale);
        assert_eq!(at(1.0), Rect { left: 1884, top: 996, right: 1910, bottom: 1022 });
        assert_eq!(at(1.25), Rect { left: 1876, top: 988, right: 1908, bottom: 1020 });
        let left_taskbar = home(Rect { left: 62, top: 0, right: 1366, bottom: 768 }, 1.0);
        assert_eq!((left_taskbar.right, left_taskbar.bottom), (1356, 758));
    }

    #[test]
    fn it_moves_out_from_under_a_notification() {
        let work_area = Rect { left: 0, top: 0, right: 1920, bottom: 1032 };
        let corner = home(work_area, 1.25);
        let toast = Rect { left: 1425, top: 850, right: 1920, bottom: 1032 };
        let places = detours(corner, work_area, toast);
        assert_eq!(places[0], Rect { left: 1876, top: 806, right: 1908, bottom: 838 });
        assert_eq!(places[1], Rect { left: 1381, top: 988, right: 1413, bottom: 1020 });
        let panel = Rect { top: 0, ..toast };
        assert_eq!(detours(corner, work_area, panel), places[1..]);
        assert!(detours(corner, work_area, work_area).is_empty());
        for place in &places {
            assert!(place.intersect(&toast).is_empty());
        }
    }

    #[test]
    fn probes_lie_on_the_disc() {
        for size in SIZES {
            let (disc, middle) = (square(100, 50, size), square(100, 50, size).center());
            for at in probes(disc) {
                assert!(f64::from(at.x - middle.x).hypot(f64::from(at.y - middle.y)) < f64::from(size) / 2.0 - 1.0);
            }
        }
    }
}
