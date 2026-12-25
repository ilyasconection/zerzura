//! Mouse and keyboard the way a person uses them: look where the target is, move there,
//! and act only when the target really is what will be hit.

use std::time::{Duration, Instant};

use crate::find::label;
use crate::platform::{Display, Element, ElementAction, ElementId, Key, MouseButton, Platform, Point, Press, Rect, WindowId};
use crate::{Cancel, Error, ErrorKind, Result};

#[derive(Debug, Clone, Copy)]
pub struct Pace {
    /// How long the pointer takes to reach its target, so the user can follow it.
    pub glide: Duration,
    /// Between characters. Text sent in one burst arrives garbled, for example in Notepad.
    pub typing: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self { glide: Duration::from_millis(90), typing: Duration::from_millis(15) }
    }
}

/// Asked right before everything that reaches the desktop, and in every pause. A [`Cancel`] by itself is
/// enough where nobody has to see a stop button.
pub trait Permit: Sync {
    fn check(&self) -> Result<()>;
    /// Ends early with an error when the permit is withdrawn meanwhile.
    fn sleep(&self, time: Duration) -> Result<()>;
}

impl Permit for Cancel {
    fn check(&self) -> Result<()> {
        Cancel::check(self)
    }
    fn sleep(&self, time: Duration) -> Result<()> {
        Cancel::sleep(self, time)
    }
}

/// Between two positions of a moving pointer.
const STEP: Duration = Duration::from_millis(8);
/// How long a button or key stays down. Some apps miss anything shorter.
const HOLD: Duration = Duration::from_millis(15);
const BETWEEN_CLICKS: Duration = Duration::from_millis(40);
/// With fewer moves many apps take a drag for a click.
const DRAG_STEPS: u32 = 12;
/// Rounding, and a hand that only rests on the mouse.
const TOLERANCE: i32 = 2;
/// How long a window that just came up, or a page that just scrolled, may take to hold still.
const SETTLING: Duration = Duration::from_millis(500);
const LONGEST_SCROLL: i32 = 100;
const NOTCHES_AT_ONCE: i32 = 10;
/// Where to aim inside an element, in eighths of its size. The middle comes first. A link that
/// runs over two lines has nothing in the middle, but it has something near its corners.
const SPOTS: [(i32, i32); 9] = [(4, 4), (2, 4), (6, 4), (4, 2), (4, 6), (1, 1), (7, 1), (1, 7), (7, 7)];

/// Keys held together, such as `ctrl+shift+t`. The last one is the key itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Combo(pub Vec<Key>);

impl std::str::FromStr for Combo {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self> {
        let wrong = |why: &str| {
            let message = format!("Unknown key combination \"{text}\": {why}. Write it like ctrl+shift+t, alt+f4, enter or f5.");
            Error::new(ErrorKind::Invalid, message)
        };
        let whole = text.trim();
        // The plus key itself, alone or as in `ctrl++`.
        let (before, last) = match whole.strip_suffix('+') {
            Some("") => (None, "+"),
            Some(rest) => (Some(rest.strip_suffix('+').ok_or_else(|| wrong("the last key is missing"))?), "+"),
            None => whole.rsplit_once('+').map_or((None, whole), |(before, last)| (Some(before), last)),
        };
        let mut keys = Vec::new();
        for name in before.into_iter().flat_map(|names| names.split('+')) {
            let key = key(name).ok_or_else(|| wrong(&format!("there is no key \"{}\"", name.trim())))?;
            if !matches!(key, Key::Control | Key::Alt | Key::Shift | Key::Meta) {
                return Err(wrong("only ctrl, alt, shift and win can be held down for another key"));
            }
            if keys.contains(&key) {
                return Err(wrong("a key is in it twice"));
            }
            keys.push(key);
        }
        let last = key(last).ok_or_else(|| wrong(&format!("there is no key \"{}\"", last.trim())))?;
        if keys.contains(&last) {
            return Err(wrong("a key is in it twice"));
        }
        keys.push(last);
        Ok(Self(keys))
    }
}

fn key(name: &str) -> Option<Key> {
    let name = name.trim().to_lowercase();
    let mut letters = name.chars();
    if let (Some(only), None) = (letters.next(), letters.next()) {
        return Some(Key::Char(only));
    }
    if let Some(number) = name.strip_prefix('f').and_then(|n| n.parse().ok()) {
        return (1..=24).contains(&number).then_some(Key::F(number));
    }
    Some(match name.replace(['_', '-', ' '], "").as_str() {
        "ctrl" | "control" | "cmd" | "command" => Key::Control,
        "alt" | "option" => Key::Alt,
        "shift" => Key::Shift,
        "win" | "windows" | "meta" | "super" => Key::Meta,
        "enter" | "return" => Key::Enter,
        "tab" => Key::Tab,
        "esc" | "escape" => Key::Escape,
        "space" => Key::Space,
        "backspace" => Key::Backspace,
        "del" | "delete" => Key::Delete,
        "ins" | "insert" => Key::Insert,
        "home" => Key::Home,
        "end" => Key::End,
        "pageup" | "pgup" => Key::PageUp,
        "pagedown" | "pgdn" | "pgdown" => Key::PageDown,
        "up" | "arrowup" => Key::Up,
        "down" | "arrowdown" => Key::Down,
        "left" | "arrowleft" => Key::Left,
        "right" | "arrowright" => Key::Right,
        "capslock" => Key::CapsLock,
        "printscreen" | "prtsc" => Key::PrintScreen,
        "contextmenu" | "menu" | "apps" => Key::ContextMenu,
        "plus" => Key::Char('+'),
        "minus" => Key::Char('-'),
        _ => return None,
    })
}

/// What is pressed right now. Whatever happens, nothing stays down: a stuck Ctrl or mouse button
/// would spoil everything the user does next.
struct Held<'a> {
    platform: &'a dyn Platform,
    down: Vec<Pressed>,
}

#[derive(Clone, Copy)]
enum Pressed {
    Key(Key),
    Button(MouseButton),
}

impl<'a> Held<'a> {
    fn new(platform: &'a dyn Platform) -> Self {
        Self { platform, down: Vec::new() }
    }

    fn send(&self, what: Pressed, press: Press) -> Result<()> {
        match what {
            Pressed::Key(key) => self.platform.key(key, press),
            Pressed::Button(button) => self.platform.mouse(button, press),
        }
    }

    fn press(&mut self, what: Pressed) -> Result<()> {
        self.send(what, Press::Down)?;
        self.down.push(what);
        Ok(())
    }

    /// Last pressed, first released.
    fn release(&mut self) -> Result<()> {
        let mut outcome = Ok(());
        while let Some(what) = self.down.pop() {
            let mut released = self.send(what, Press::Up);
            for _ in 0..2 {
                if released.is_err() {
                    released = self.send(what, Press::Up);
                }
            }
            outcome = outcome.and(released);
        }
        outcome
    }
}

impl Drop for Held<'_> {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

pub struct Hand<'a> {
    pub platform: &'a dyn Platform,
    pub cancel: &'a dyn Permit,
    pub pace: Pace,
}

impl Hand<'_> {
    /// Clicks an element of this window. Nothing is clicked when it moved away or is covered.
    pub fn click(&self, window: WindowId, element: &Element, button: MouseButton, count: u32) -> Result<()> {
        self.click_holding(window, element, button, count, &[])
    }

    /// The same with these keys held down, such as ctrl to select one more.
    pub fn click_holding(&self, window: WindowId, element: &Element, button: MouseButton, count: u32, keys: &[Key]) -> Result<()> {
        self.cancel.check()?;
        check_count(count)?;
        let at = self.go_to(window, element)?;
        self.push(at, button, count, keys)
    }

    /// Clicks a position. With a window given, nothing is clicked unless that window is what is there.
    pub fn click_at(&self, window: Option<WindowId>, at: Point, button: MouseButton, count: u32) -> Result<()> {
        self.click_at_holding(window, at, button, count, &[])
    }

    pub fn click_at_holding(&self, window: Option<WindowId>, at: Point, button: MouseButton, count: u32, keys: &[Key]) -> Result<()> {
        self.cancel.check()?;
        check_count(count)?;
        self.go_to_place(window, at)?;
        self.push(at, button, count, keys)
    }

    /// Leaves the pointer where a click on the element would go.
    pub fn hover(&self, window: WindowId, element: &Element) -> Result<()> {
        self.cancel.check()?;
        self.go_to(window, element).map(drop)
    }

    pub fn hover_at(&self, window: Option<WindowId>, at: Point) -> Result<()> {
        self.cancel.check()?;
        self.go_to_place(window, at)
    }

    /// Presses an element without the mouse, but not in a window where a click is refused. Tells whether the app is done with it.
    pub fn press_element(&self, window: WindowId, element: ElementId) -> Result<bool> {
        self.allow(window)?;
        self.cancel.check()?;
        self.platform.press(element)
    }

    /// Moves to where a click reaches the element.
    fn go_to(&self, window: WindowId, element: &Element) -> Result<Point> {
        self.allow(window)?;
        // The second try is for a target that moved while the pointer was on its way.
        for _ in 0..2 {
            let at = self.aim(window, element)?;
            // Checked again after the way there, which took time and can open a menu or a hint.
            if !self.travel(at, self.pace.glide, 1)? || self.reaches(element.id, at)? {
                return Ok(at);
            }
        }
        Err(self.covered(&label(element), element.bounds.center(), Some(window)))
    }

    fn go_to_place(&self, window: Option<WindowId>, at: Point) -> Result<()> {
        self.on_screen(at)?;
        if let Some(window) = window {
            self.allow(window)?;
            self.bring_up(window)?;
        }
        self.go(at, window)
    }

    pub fn drag(&self, from: Point, to: Point, button: MouseButton) -> Result<()> {
        self.cancel.check()?;
        self.on_screen(from)?;
        self.on_screen(to)?;
        if from == to {
            return Err(Error::new(ErrorKind::Invalid, "A drag needs two different positions. Nothing was done."));
        }
        self.open_window(to)?;
        self.go(from, None)?;
        self.stays(from)?;
        self.cancel.check()?;
        let mut held = Held::new(self.platform);
        held.press(Pressed::Button(button))?;
        if let Err(error) = self.carry(to) {
            // Letting go halfway would drop a file into whatever happens to be there. Back where
            // it was picked up, a drop changes nothing.
            let _ = self.platform.move_pointer(from);
            held.release()?;
            return Err(error);
        }
        held.release()
    }

    pub fn scroll(&self, at: Point, vertical: i32, horizontal: i32) -> Result<()> {
        self.cancel.check()?;
        if vertical == 0 && horizontal == 0 {
            return Err(Error::new(ErrorKind::Invalid, "Say how far to scroll. Nothing was done."));
        }
        let allowed = -LONGEST_SCROLL..=LONGEST_SCROLL;
        if !allowed.contains(&vertical) || !allowed.contains(&horizontal) {
            let message = format!("At most {LONGEST_SCROLL} notches at once. Nothing was done.");
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        self.on_screen(at)?;
        self.go(at, None)?;
        let (mut down, mut right) = (vertical, horizontal);
        while (down, right) != (0, 0) {
            self.stays(at)?;
            self.open_window(at)?;
            self.cancel.check()?;
            let now = |left: i32| left.clamp(-NOTCHES_AT_ONCE, NOTCHES_AT_ONCE);
            self.platform.wheel(now(down), now(right))?;
            (down, right) = (down - now(down), right - now(right));
            if (down, right) != (0, 0) {
                self.cancel.sleep(STEP)?;
            }
        }
        Ok(())
    }

    pub fn press(&self, combo: &Combo) -> Result<()> {
        self.cancel.check()?;
        self.writable()?;
        let mut held = Held::new(self.platform);
        for key in &combo.0 {
            self.cancel.check()?;
            held.press(Pressed::Key(*key))?;
        }
        let pause = self.cancel.sleep(HOLD);
        held.release()?;
        pause
    }

    /// Types key by key into whatever has the focus. Line breaks are refused before anything is typed.
    pub fn type_text(&self, text: &str) -> Result<()> {
        self.cancel.check()?;
        if let Some(unfit) = text.chars().find(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')) {
            let message = if unfit == '\t' {
                "The text has a tab in it, which would jump to the next field. Nothing was typed. Type the parts one by one and press tab in between."
            } else {
                "The text has a line break in it, which would send the message in many apps. Nothing was typed. \
                 Set the whole text with desktop_set_value, or type line by line and press shift+enter in between."
            };
            return Err(Error::new(ErrorKind::Invalid, message));
        }
        let front = self.writable()?;
        let total = text.chars().count();
        for (typed, character) in text.chars().enumerate() {
            let so_far = |what: &str| format!("{what} {typed} of {total} characters were typed.");
            let counted = |e: Error| Error::new(e.kind, so_far(&e.message));
            if typed > 0 {
                self.cancel.sleep(self.pace.typing).map_err(counted)?;
            }
            let now = self.platform.foreground().map_err(counted)?;
            if now.is_some_and(|w| self.platform.is_own(w)) {
                return Err(Error::new(ErrorKind::Denied, so_far("A window of Zerzura came to the front.")));
            }
            if front.is_some() && now.is_some() && now != front {
                if !self.is_same_app(front, now) {
                    // The click that did this can come too soon after a key from here to be told from it.
                    self.platform.notice_person();
                }
                let message = so_far("Another window came to the front.");
                return Err(Error::new(ErrorKind::Failed, format!("{message} Take a screenshot before typing the rest.")));
            }
            // Last, because the questions above take time.
            self.cancel.check().map_err(counted)?;
            self.platform.character(character).map_err(counted)?;
        }
        Ok(())
    }

    /// Refuses windows that are not for the assistant, or that the system keeps input away from.
    fn allow(&self, window: WindowId) -> Result<()> {
        if self.platform.is_own(window) {
            return Err(own());
        }
        match self.platform.windows()?.iter().find(|w| w.id == window) {
            Some(w) if w.elevated => {
                let message = format!(
                    "\"{}\" runs with more rights than Zerzura, so the system lets no click or key through. \
                     Nothing was done. Ask the user to do this step.",
                    w.title
                );
                Err(Error::new(ErrorKind::Denied, message))
            }
            _ => Ok(()),
        }
    }

    /// The window that gets the keys, when there is one.
    fn writable(&self) -> Result<Option<WindowId>> {
        let front = self.platform.foreground()?;
        if let Some(window) = front {
            self.allow(window)?;
        }
        Ok(front)
    }

    fn on_screen(&self, at: Point) -> Result<()> {
        if is_shown(at, &self.platform.displays()?) {
            return Ok(());
        }
        let message = format!("Position {},{} is not on any screen. Nothing was done.", at.x, at.y);
        Err(Error::new(ErrorKind::Invalid, message))
    }

    fn bring_up(&self, window: WindowId) -> Result<()> {
        if self.platform.foreground()? != Some(window) {
            self.cancel.check()?;
            self.platform.focus_window(window)?;
        }
        Ok(())
    }

    /// What is on top there. Refuses Zerzura's own windows.
    fn open_window(&self, at: Point) -> Result<Option<WindowId>> {
        match self.platform.window_at(at)? {
            Some(window) if self.platform.is_own(window) => Err(own()),
            window => Ok(window),
        }
    }

    fn reaches(&self, element: ElementId, at: Point) -> Result<bool> {
        let own = self.platform.window_at(at)?.is_some_and(|w| self.platform.is_own(w));
        Ok(!own && self.platform.is_at(element, at)?)
    }

    /// Finds a point where a click reaches the element. Brings its window up and scrolls to it when needed.
    fn aim(&self, window: WindowId, element: &Element) -> Result<Point> {
        let id = element.id;
        let displays = self.platform.displays()?;
        let mut disturbed = false;
        let front = self.platform.foreground()?;
        if front != Some(window) {
            // A menu or dialog of this window can be in front itself, and bringing the window up would close it.
            let middle = element.bounds.center();
            let ready = front.is_some() && self.platform.window_at(middle)? == front && self.reaches(id, middle)?;
            if !ready {
                self.bring_up(window)?;
                disturbed = true;
            }
        }
        if !element.states.offscreen
            && let Some(at) = self.opening(id, element.bounds, &displays)?
        {
            return Ok(at);
        }

        let hidden = element.states.offscreen;
        let mut bounds = self.platform.locate(id)?;
        let mut until = Instant::now() + SETTLING;
        let mut scrolled = false;
        loop {
            let now = self.platform.locate(id)?;
            let still = now == bounds;
            if still && let Some(at) = self.opening(id, now, &displays)? {
                return Ok(at);
            }
            let waited = (still && !disturbed) || Instant::now() >= until;
            if !scrolled && (hidden || (waited && !self.in_view(now, window, &displays)?)) {
                self.scroll_to(element)?;
                (scrolled, disturbed) = (true, true);
                until = Instant::now() + SETTLING;
            } else if waited {
                return Err(self.covered(&label(element), now.center(), Some(window)));
            }
            bounds = now;
            self.cancel.sleep(STEP * 4)?;
        }
    }

    fn scroll_to(&self, element: &Element) -> Result<()> {
        self.cancel.check()?;
        self.platform.act(element.id, &ElementAction::ScrollIntoView).map_err(|e| {
            if e.kind != ErrorKind::Unsupported {
                return e;
            }
            let message = format!(
                "{} is outside the visible part and cannot be scrolled to directly. Nothing was clicked. \
                 Scroll with desktop_scroll, then read again.",
                label(element)
            );
            Error::new(ErrorKind::Unsupported, message)
        })
    }

    fn opening(&self, id: ElementId, bounds: Rect, displays: &[Display]) -> Result<Option<Point>> {
        let mut tried = Vec::new();
        for (x, y) in SPOTS {
            let at = Point { x: bounds.left + bounds.width() * x / 8, y: bounds.top + bounds.height() * y / 8 };
            if !bounds.contains(at) || tried.contains(&at) || !is_shown(at, displays) {
                continue;
            }
            if self.reaches(id, at)? {
                return Ok(Some(at));
            }
            tried.push(at);
        }
        Ok(None)
    }

    fn in_view(&self, bounds: Rect, window: WindowId, displays: &[Display]) -> Result<bool> {
        let middle = bounds.center();
        let outside = self.platform.windows()?.iter().any(|w| w.id == window && !w.bounds.contains(middle));
        Ok(!bounds.is_empty() && !outside && is_shown(middle, displays))
    }

    fn covered(&self, what: &str, at: Point, window: Option<WindowId>) -> Error {
        let on_top = self.platform.window_at(at).ok().flatten();
        let by = match on_top {
            Some(top) if self.platform.is_own(top) => "a window of Zerzura, which is for the user only".to_string(),
            Some(top) if on_top != window => {
                let windows = self.platform.windows().unwrap_or_default();
                windows.iter().find(|w| w.id == top).map_or("another window".into(), |w| format!("the window \"{}\"", w.title))
            }
            _ => "something else in the same window".into(),
        };
        let message = format!(
            "{what} is covered by {by}. Nothing was clicked. \
             Take a screenshot to see what is on top, close or move that, then read again."
        );
        Error::new(ErrorKind::Covered, message)
    }

    /// Moves to a position, and makes sure the same window is still there on arrival.
    fn go(&self, at: Point, window: Option<WindowId>) -> Result<()> {
        let there = self.open_window(at)?;
        if window.is_some() && there != window {
            return Err(self.covered(&format!("Position {},{}", at.x, at.y), at, window));
        }
        if let Some(there) = there {
            self.allow(there)?;
        }
        if self.travel(at, self.pace.glide, 1)? && self.open_window(at)? != there {
            let message = format!(
                "Another window came up at {},{} while the pointer was on its way. Nothing was clicked. Take a screenshot.",
                at.x, at.y
            );
            return Err(Error::new(ErrorKind::Covered, message));
        }
        Ok(())
    }

    /// Glides to a position and says whether that took a move. Ends with an error as soon as
    /// the user takes the mouse.
    fn travel(&self, to: Point, time: Duration, least_steps: u32) -> Result<bool> {
        let from = self.platform.pointer()?;
        if from == to {
            return Ok(false);
        }
        let displays = self.platform.displays()?;
        let started = Instant::now();
        // The system may still report an earlier position of our own.
        let mut placed = vec![from];
        for step in 1.. {
            let here = self.platform.pointer()?;
            if !placed.iter().rev().take(4).any(|p| near(*p, here)) {
                return Err(self.taken());
            }
            let elapsed = if time.is_zero() { 1.0 } else { started.elapsed().as_secs_f64() / time.as_secs_f64() };
            let part = elapsed.min(f64::from(step) / f64::from(least_steps)).min(1.0);
            let eased = part * part * (3.0 - 2.0 * part);
            let along = |a: i32, b: i32| a + (f64::from(b - a) * eased).round() as i32;
            let next = if part >= 1.0 { to } else { Point { x: along(from.x, to.x), y: along(from.y, to.y) } };
            // Between screens of different height there can be nothing.
            self.cancel.check()?;
            if placed.last() != Some(&next) && is_shown(next, &displays) {
                self.platform.move_pointer(next)?;
                placed.push(next);
            }
            if part >= 1.0 {
                break;
            }
            self.cancel.sleep(STEP)?;
        }
        // The last move may take a moment to be reported. Whether the pointer stayed there is
        // checked right before anything is pressed.
        for _ in 0..10 {
            if self.stays(to).is_ok() {
                break;
            }
            self.cancel.sleep(STEP)?;
        }
        Ok(true)
    }

    fn carry(&self, to: Point) -> Result<()> {
        self.cancel.sleep(HOLD)?;
        self.travel(to, self.pace.glide * 2, DRAG_STEPS)?;
        self.cancel.sleep(HOLD)?;
        self.stays(to)?;
        self.open_window(to)?;
        // Letting go is what moves the thing.
        self.cancel.check()
    }

    fn stays(&self, at: Point) -> Result<()> {
        if near(self.platform.pointer()?, at) { Ok(()) } else { Err(self.taken()) }
    }

    fn is_same_app(&self, one: Option<WindowId>, other: Option<WindowId>) -> bool {
        let Ok(windows) = self.platform.windows() else { return false };
        let pid = |id| windows.iter().find(|window| Some(window.id) == id).map(|window| window.pid);
        pid(one).is_some_and(|one| pid(other) == Some(one))
    }

    fn taken(&self) -> Error {
        self.platform.notice_person();
        let message = "The user moved the mouse and is using it, so this step was not finished. Nothing was clicked or dropped. The next step \
                       looks first whether the user is still using the computer. Take a screenshot before you go on.";
        Error::new(ErrorKind::Failed, message)
    }

    /// The keys are down from before the first click until after the last one.
    fn push(&self, at: Point, button: MouseButton, count: u32, keys: &[Key]) -> Result<()> {
        let there = self.open_window(at)?;
        if !keys.is_empty() {
            self.writable()?;
        }
        let mut modifiers = Held::new(self.platform);
        for key in keys {
            self.stays(at)?;
            self.cancel.check()?;
            modifiers.press(Pressed::Key(*key))?;
            self.cancel.sleep(HOLD)?;
        }
        for clicked in 0..count {
            if clicked > 0 {
                self.cancel.sleep(BETWEEN_CLICKS)?;
                if self.open_window(at)? != there || self.stays(at).is_err() {
                    let message = format!("Clicked {clicked} of {count} times, then something else was there. Take a screenshot.");
                    return Err(Error::new(ErrorKind::Covered, message));
                }
            }
            self.stays(at)?;
            self.cancel.check()?;
            let mut held = Held::new(self.platform);
            held.press(Pressed::Button(button))?;
            let pause = self.cancel.sleep(HOLD);
            held.release()?;
            pause?;
        }
        if keys.is_empty() {
            return Ok(());
        }
        // An app that looks at the keys only when the click arrives must still find them down.
        let pause = self.cancel.sleep(HOLD);
        modifiers.release()?;
        pause
    }
}

fn check_count(count: u32) -> Result<()> {
    if (1..=3).contains(&count) {
        return Ok(());
    }
    Err(Error::new(ErrorKind::Invalid, "One, two or three clicks at once. Nothing was clicked."))
}

fn is_shown(at: Point, displays: &[Display]) -> bool {
    displays.iter().any(|d| d.bounds.contains(at))
}

fn near(a: Point, b: Point) -> bool {
    (a.x - b.x).abs() <= TOLERANCE && (a.y - b.y).abs() <= TOLERANCE
}

fn own() -> Error {
    let message = "That is a window of Zerzura itself, which is for the user only. Nothing was done there. Work in another window.";
    Error::new(ErrorKind::Denied, message)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Desktop, Event, Fake, Reaction, element, rect, window};
    use crate::platform::Role;

    const MAIN: WindowId = WindowId(1);
    const BACK: WindowId = WindowId(2);
    const STOP: WindowId = WindowId(9);
    const DOWN: Event = Event::Mouse(MouseButton::Left, Press::Down);
    const UP: Event = Event::Mouse(MouseButton::Left, Press::Up);

    /// A window in front with a Save button, another one behind it, and Zerzura's stop button in a corner.
    fn desktop() -> Fake {
        Fake::with(|d| {
            d.windows = vec![
                window(9, "zerzura.exe", "Stop", rect(1800, 1000, 100, 60)),
                window(1, "app.exe", "Main", rect(0, 0, 800, 600)),
                window(2, "other.exe", "Back", rect(400, 0, 1000, 600)),
            ];
            d.windows[1].focused = true;
            d.own = vec![STOP];
            d.elements = vec![
                (MAIN, element(1, Role::Button, "Save", rect(100, 100, 80, 40))),
                (BACK, element(2, Role::Button, "Far", rect(1000, 100, 80, 40))),
            ];
            d.pointer = Point { x: 500, y: 500 };
        })
    }

    fn react(fake: &Fake, reaction: impl FnMut(&mut Desktop, &Event) + Send + 'static) {
        fake.change(|d| d.reaction = Some(Box::new(reaction) as Reaction));
    }

    /// Lets something happen after a number of pointer moves.
    fn after_moves(fake: &Fake, moves: usize, mut then: impl FnMut(&mut Desktop) + Send + 'static) {
        let mut seen = 0;
        react(fake, move |d, event| {
            seen += usize::from(matches!(event, Event::Move(_)));
            if seen == moves && matches!(event, Event::Move(_)) {
                then(d);
            }
        });
    }

    fn quick() -> Pace {
        Pace { glide: Duration::ZERO, typing: Duration::ZERO }
    }

    fn slow() -> Pace {
        Pace { glide: Duration::from_millis(200), typing: Duration::ZERO }
    }

    fn with<T>(fake: &Fake, pace: Pace, act: impl FnOnce(&Hand) -> T) -> T {
        act(&Hand { platform: fake, cancel: &Cancel::new(), pace })
    }

    fn target(fake: &Fake, id: u64) -> Element {
        fake.change(|d| d.elements.iter().find(|(_, e)| e.id.0 == id).map(|(_, e)| e.clone())).unwrap()
    }

    fn click(fake: &Fake, pace: Pace) -> Result<()> {
        let save = target(fake, 1);
        with(fake, pace, |hand| hand.click(MAIN, &save, MouseButton::Left, 1))
    }

    fn click_at(fake: &Fake, pace: Pace, window: Option<WindowId>, x: i32, y: i32) -> Result<()> {
        with(fake, pace, |hand| hand.click_at(window, Point { x, y }, MouseButton::Left, 1))
    }

    fn pressed(fake: &Fake) -> usize {
        fake.events().iter().filter(|e| matches!(e, Event::Mouse(_, Press::Down) | Event::Key(_, Press::Down))).count()
    }

    fn released(fake: &Fake) -> usize {
        fake.events().iter().filter(|e| matches!(e, Event::Mouse(_, Press::Up) | Event::Key(_, Press::Up))).count()
    }

    fn typed(fake: &Fake) -> String {
        fake.events().iter().filter_map(|e| if let Event::Character(c) = e { Some(*c) } else { None }).collect()
    }

    fn at(x: i32, y: i32) -> Point {
        Point { x, y }
    }

    fn kind<T: std::fmt::Debug>(result: Result<T>) -> ErrorKind {
        result.unwrap_err().kind
    }

    #[test]
    fn a_click_moves_there_and_presses_once() {
        let fake = desktop();
        click(&fake, quick()).unwrap();
        assert_eq!(fake.events(), [Event::Move(at(140, 120)), DOWN, UP]);
    }

    #[test]
    fn button_and_count_are_followed() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.click(MAIN, &target(&fake, 1), MouseButton::Right, 2)).unwrap();
        let (down, up) = (Event::Mouse(MouseButton::Right, Press::Down), Event::Mouse(MouseButton::Right, Press::Up));
        assert_eq!(fake.events()[1..], [down.clone(), up.clone(), down, up]);
        for count in [0, 4] {
            let result = with(&fake, quick(), |hand| hand.click(MAIN, &target(&fake, 1), MouseButton::Left, count));
            assert_eq!(kind(result), ErrorKind::Invalid);
            assert_eq!(kind(with(&fake, quick(), |hand| hand.click_at(None, at(5, 5), MouseButton::Left, count))), ErrorKind::Invalid);
        }
        assert_eq!(pressed(&fake), 2);
    }

    #[test]
    fn nothing_happens_once_cancelled() {
        let fake = desktop();
        let cancel = Cancel::new();
        cancel.cancel();
        let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
        let results = [
            hand.click(MAIN, &target(&fake, 1), MouseButton::Left, 1),
            hand.click_at(Some(BACK), at(1040, 120), MouseButton::Left, 1),
            hand.drag(at(1, 1), at(50, 50), MouseButton::Left),
            hand.scroll(at(1, 1), -1, 0),
            hand.press(&Combo(vec![Key::Enter])),
            hand.type_text("a"),
        ];
        assert!(results.iter().all(|r| *r == Err(Error::stopped())), "{results:?}");
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn a_stop_is_reported_before_anything_else() {
        let fake = desktop();
        let cancel = Cancel::new();
        cancel.cancel();
        let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
        assert_eq!(hand.click(STOP, &target(&fake, 1), MouseButton::Left, 9), Err(Error::stopped()));
    }

    #[test]
    fn a_window_behind_is_brought_up_first() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.click(BACK, &target(&fake, 2), MouseButton::Left, 1)).unwrap();
        assert_eq!(fake.events(), [Event::FocusWindow(BACK), Event::Move(at(1040, 120)), DOWN, UP]);
        let fake = desktop();
        click_at(&fake, quick(), Some(BACK), 600, 300).unwrap();
        assert_eq!(fake.events()[0], Event::FocusWindow(BACK));
    }

    #[test]
    fn an_open_menu_or_dialog_of_the_window_stays_open() {
        let fake = desktop();
        fake.change(|d| {
            d.windows.iter_mut().for_each(|w| w.focused = false);
            d.windows.insert(0, window(5, "app.exe", "Are you sure?", rect(50, 50, 300, 200)));
            d.windows[0].focused = true;
            d.elements.push((WindowId(5), element(7, Role::Button, "Yes", rect(60, 60, 40, 20))));
        });
        with(&fake, quick(), |hand| hand.click(MAIN, &target(&fake, 7), MouseButton::Left, 1)).unwrap();
        assert_eq!(fake.events(), [Event::Move(at(80, 70)), DOWN, UP]);
    }

    #[test]
    fn own_windows_are_never_touched() {
        let fake = desktop();
        fake.change(|d| d.elements.push((STOP, element(8, Role::Button, "Stop", rect(1810, 1010, 20, 20)))));
        let inside = at(1820, 1020);
        with(&fake, quick(), |hand| {
            assert_eq!(kind(hand.click(STOP, &target(&fake, 8), MouseButton::Left, 1)), ErrorKind::Denied);
            assert_eq!(kind(hand.click_at(Some(STOP), inside, MouseButton::Left, 1)), ErrorKind::Denied);
            assert_eq!(kind(hand.click_at(None, inside, MouseButton::Left, 1)), ErrorKind::Denied);
            assert_eq!(kind(hand.drag(inside, at(5, 5), MouseButton::Left)), ErrorKind::Denied);
            assert_eq!(kind(hand.drag(at(5, 5), inside, MouseButton::Left)), ErrorKind::Denied);
            assert_eq!(kind(hand.scroll(inside, -1, 0)), ErrorKind::Denied);
        });
        assert_eq!(fake.events(), []);

        fake.change(|d| d.windows.iter_mut().for_each(|w| w.focused = w.id == STOP));
        with(&fake, quick(), |hand| {
            assert_eq!(kind(hand.press(&Combo(vec![Key::Enter]))), ErrorKind::Denied);
            assert_eq!(kind(hand.type_text("yes")), ErrorKind::Denied);
        });
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn an_own_window_over_the_target_is_not_clicked() {
        let fake = desktop();
        fake.change(|d| {
            d.windows[0].bounds = rect(0, 0, 400, 400);
            // Even if the element claims to be there.
            d.elements.push((STOP, element(1, Role::Button, "Save", rect(100, 100, 80, 40))));
        });
        let error = click(&fake, quick()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Covered);
        assert!(error.message.contains("window of Zerzura"), "{error}");
        assert_eq!(pressed(&fake), 0);
    }

    #[test]
    fn windows_with_more_rights_are_refused_with_a_reason() {
        let fake = desktop();
        fake.change(|d| d.windows[1].elevated = true);
        let result = click(&fake, quick());
        assert!(result.as_ref().unwrap_err().message.contains("\"Main\" runs with more rights"));
        assert_eq!(kind(result), ErrorKind::Denied);
        assert_eq!(kind(click_at(&fake, quick(), None, 5, 5)), ErrorKind::Denied);
        assert_eq!(kind(click_at(&fake, quick(), Some(MAIN), 5, 5)), ErrorKind::Denied);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.type_text("a"))), ErrorKind::Denied);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.press(&Combo(vec![Key::Enter])))), ErrorKind::Denied);
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn an_element_that_moved_is_followed() {
        let fake = desktop();
        let read_before = target(&fake, 1);
        fake.change(|d| d.elements[0].1.bounds = rect(300, 300, 80, 40));
        with(&fake, quick(), |hand| hand.click(MAIN, &read_before, MouseButton::Left, 1)).unwrap();
        assert_eq!(fake.events(), [Event::Move(at(340, 320)), DOWN, UP]);
    }

    #[test]
    fn an_element_that_is_gone_is_stale() {
        let fake = desktop();
        let read_before = target(&fake, 1);
        fake.change(|d| d.elements.remove(0));
        assert_eq!(kind(with(&fake, quick(), |hand| hand.click(MAIN, &read_before, MouseButton::Left, 1))), ErrorKind::Stale);
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn a_target_covered_in_the_middle_is_clicked_beside_it() {
        let fake = desktop();
        fake.change(|d| d.elements.push((MAIN, element(3, Role::Group, "Hint", rect(130, 90, 25, 60)))));
        click(&fake, quick()).unwrap();
        assert_eq!(fake.events(), [Event::Move(at(120, 120)), DOWN, UP]);
    }

    #[test]
    fn a_covered_target_is_not_clicked() {
        let fake = desktop();
        fake.change(|d| d.elements.push((MAIN, element(3, Role::Group, "Banner", rect(0, 0, 800, 600)))));
        let error = click(&fake, quick()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Covered);
        assert!(error.message.starts_with("button \"Save\" is covered by something else in the same window"), "{error}");
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn the_covering_window_is_named() {
        let fake = desktop();
        fake.change(|d| {
            let mut front = window(4, "chat.exe", "Chat", rect(0, 0, 400, 400));
            front.focused = false;
            d.windows.insert(1, front);
        });
        let error = click(&fake, quick()).unwrap_err();
        assert!(error.message.contains("the window \"Chat\""), "{error}");
        assert_eq!(kind(click_at(&fake, quick(), Some(MAIN), 140, 120)), ErrorKind::Covered);
        assert_eq!(pressed(&fake), 0);
    }

    #[test]
    fn an_element_out_of_sight_is_scrolled_to_first() {
        let fake = desktop();
        fake.change(|d| {
            d.elements[0].1.bounds = rect(100, 900, 80, 40);
            d.elements[0].1.states.offscreen = true;
        });
        react(&fake, |d, event| {
            if let Event::Act(..) = event {
                d.elements[0].1.bounds = rect(100, 280, 80, 40);
            }
        });
        click(&fake, quick()).unwrap();
        let scroll = Event::Act(ElementId(1), ElementAction::ScrollIntoView);
        assert_eq!(fake.events(), [scroll, Event::Move(at(140, 300)), DOWN, UP]);
    }

    #[test]
    fn an_element_that_scrolled_out_since_it_was_read_is_scrolled_to() {
        let fake = desktop();
        let read_before = target(&fake, 1);
        fake.change(|d| d.elements[0].1.bounds = rect(100, 900, 80, 40));
        react(&fake, |d, event| {
            if let Event::Act(..) = event {
                d.elements[0].1.bounds = rect(100, 100, 80, 40);
            }
        });
        with(&fake, quick(), |hand| hand.click(MAIN, &read_before, MouseButton::Left, 1)).unwrap();
        assert_eq!(fake.events()[0], Event::Act(ElementId(1), ElementAction::ScrollIntoView));
    }

    #[test]
    fn an_element_that_cannot_be_scrolled_to_says_what_to_do() {
        let fake = desktop();
        fake.change(|d| {
            d.elements[0].1.states.offscreen = true;
            d.fail_next = Some(Error::new(ErrorKind::Unsupported, "No."));
        });
        let error = click(&fake, quick()).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Unsupported);
        assert!(error.message.contains("desktop_scroll"), "{error}");
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn a_page_that_is_still_scrolling_is_waited_for() {
        let fake = desktop();
        fake.change(|d| d.elements[0].1.states.offscreen = true);
        react(&fake, |d, event| {
            if let Event::Act(..) = event {
                d.locations = (1..=5).map(|step| rect(100, 100 + step * 60, 80, 40)).collect();
            }
        });
        click(&fake, quick()).unwrap();
        assert_eq!(fake.events()[1..], [Event::Move(at(140, 420)), DOWN, UP]);
    }

    /// Changes the desktop a while after the first event.
    fn later(fake: &std::sync::Arc<Fake>, change: impl FnOnce(&mut Desktop) + Send + 'static) {
        let (begin, begun) = std::sync::mpsc::channel();
        react(fake, move |_, _| {
            let _ = begin.send(());
        });
        let fake = fake.clone();
        std::thread::spawn(move || {
            if begun.recv().is_ok() {
                std::thread::sleep(Duration::from_millis(100));
                fake.change(change);
            }
        });
    }

    #[test]
    fn a_page_that_begins_to_scroll_late_is_waited_for() {
        let fake = std::sync::Arc::new(desktop());
        fake.change(|d| {
            d.elements[0].1.bounds = rect(100, 900, 80, 40);
            d.elements[0].1.states.offscreen = true;
        });
        later(&fake, |d| d.elements[0].1.bounds = rect(100, 100, 80, 40));
        click(&fake, quick()).unwrap();
        assert_eq!(fake.events()[1..], [Event::Move(at(140, 120)), DOWN, UP]);
    }

    #[test]
    fn a_window_that_comes_up_slowly_is_waited_for() {
        let fake = std::sync::Arc::new(desktop());
        fake.change(|d| d.elements.push((BACK, element(3, Role::Group, "Fading in", rect(400, 0, 1000, 600)))));
        later(&fake, |d| d.elements.retain(|(_, e)| e.id.0 != 3));
        with(&fake, quick(), |hand| hand.click(BACK, &target(&fake, 2), MouseButton::Left, 1)).unwrap();
        assert_eq!(fake.events(), [Event::FocusWindow(BACK), Event::Move(at(1040, 120)), DOWN, UP]);
    }

    #[test]
    fn the_pointer_glides_so_the_user_can_follow_it() {
        let fake = desktop();
        click(&fake, slow()).unwrap();
        let moves: Vec<Point> = fake.events().iter().filter_map(|e| if let Event::Move(p) = e { Some(*p) } else { None }).collect();
        assert!(moves.len() >= 3, "{moves:?}");
        assert!(moves.is_sorted_by(|a, b| a.x >= b.x && a.y >= b.y), "{moves:?}");
        assert_eq!(moves.last(), Some(&at(140, 120)));
    }

    #[test]
    fn the_pointer_never_stops_between_screens() {
        let fake = desktop();
        fake.change(|d| d.pointer = at(-3000, 500));
        click(&fake, slow()).unwrap();
        let off = |e: &Event| matches!(e, Event::Move(p) if p.x < 0);
        assert!(!fake.events().iter().any(off), "{:?}", fake.events());
    }

    #[test]
    fn what_comes_up_during_the_way_is_not_clicked() {
        let fake = desktop();
        after_moves(&fake, 2, |d| d.windows.insert(0, window(6, "news.exe", "News", rect(0, 0, 700, 500))));
        assert_eq!(kind(click(&fake, slow())), ErrorKind::Covered);
        assert_eq!(pressed(&fake), 0);

        let fake = desktop();
        after_moves(&fake, 2, |d| d.windows.insert(0, window(6, "news.exe", "News", rect(0, 0, 700, 500))));
        assert_eq!(kind(click_at(&fake, slow(), None, 140, 120)), ErrorKind::Covered);
        assert_eq!(pressed(&fake), 0);
    }

    #[test]
    fn a_target_that_moves_during_the_way_is_followed_once() {
        let fake = desktop();
        after_moves(&fake, 2, |d| d.elements[0].1.bounds = rect(300, 300, 80, 40));
        click(&fake, slow()).unwrap();
        let events = fake.events();
        assert_eq!(events[events.len() - 3..], [Event::Move(at(340, 320)), DOWN, UP]);
    }

    #[test]
    fn a_target_that_keeps_moving_is_given_up() {
        let fake = desktop();
        react(&fake, |d, event| {
            if let Event::Move(p) = event {
                d.elements[0].1.bounds = rect((p.x + 200) % 700, 100, 80, 40);
            }
        });
        assert_eq!(kind(click(&fake, quick())), ErrorKind::Covered);
        assert_eq!(pressed(&fake), 0);
    }

    #[test]
    fn the_user_taking_the_mouse_ends_it() {
        for take_after in [2, 4] {
            let fake = desktop();
            after_moves(&fake, take_after, |d| d.pointer.x += 40);
            let error = click(&fake, slow()).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Failed);
            assert!(error.message.contains("user moved the mouse"), "{error}");
            assert_eq!(pressed(&fake), 0);
            let moves = fake.events().len();
            assert_eq!(moves, take_after, "it kept pulling");
        }
    }

    #[test]
    fn the_user_taking_the_mouse_at_the_last_moment_ends_it() {
        let fake = desktop();
        after_moves(&fake, 1, |d| d.pointer = at(150, 130));
        assert_eq!(kind(click(&fake, quick())), ErrorKind::Failed);
        assert_eq!(pressed(&fake), 0);

        let fake = desktop();
        after_moves(&fake, 1, |d| d.pointer = at(150, 130));
        assert_eq!(kind(click_at(&fake, quick(), None, 140, 120)), ErrorKind::Failed);
        assert_eq!(pressed(&fake), 0);
    }

    #[test]
    fn a_position_that_is_reported_late_is_waited_for() {
        let fake = std::sync::Arc::new(desktop());
        let (begin, begun) = std::sync::mpsc::channel();
        react(&fake, move |d, event| {
            if let Event::Move(to) = event {
                d.pointer = at(500, 500);
                let _ = begin.send(*to);
            }
        });
        let system = fake.clone();
        std::thread::spawn(move || {
            while let Ok(to) = begun.recv() {
                std::thread::sleep(Duration::from_millis(5));
                system.change(|d| d.pointer = to);
            }
        });
        click(&fake, quick()).unwrap();
        assert_eq!(fake.events(), [Event::Move(at(140, 120)), DOWN, UP]);
    }

    #[test]
    fn a_resting_hand_does_not_end_it() {
        let fake = desktop();
        react(&fake, |d, event| {
            if let Event::Move(_) = event {
                d.pointer.x += 1;
            }
        });
        click(&fake, slow()).unwrap();
        assert_eq!(pressed(&fake), 1);
    }

    #[test]
    fn a_second_click_needs_the_same_place() {
        let twice = |fake: &Fake| with(fake, quick(), |hand| hand.click(MAIN, &target(fake, 1), MouseButton::Left, 2));
        let fake = desktop();
        react(&fake, |d, event| {
            if *event == UP {
                d.windows.insert(0, window(6, "app.exe", "Opened", rect(0, 0, 700, 500)));
            }
        });
        let error = twice(&fake).unwrap_err();
        assert!(error.message.starts_with("Clicked 1 of 2 times"), "{error}");
        assert_eq!((pressed(&fake), released(&fake)), (1, 1));

        let fake = desktop();
        react(&fake, |d, event| {
            if *event == UP {
                d.pointer.x += 50;
            }
        });
        assert!(twice(&fake).is_err());
        assert_eq!(pressed(&fake), 1);
    }

    #[test]
    fn a_button_is_released_when_cancelled_while_it_is_down() {
        let fake = desktop();
        let cancel = Cancel::new();
        let inside = cancel.clone();
        react(&fake, move |_, event| {
            if *event == DOWN {
                inside.cancel();
            }
        });
        let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
        assert_eq!(hand.click(MAIN, &target(&fake, 1), MouseButton::Left, 2), Err(Error::stopped()));
        assert_eq!((pressed(&fake), released(&fake)), (1, 1));
    }

    #[test]
    fn a_release_that_fails_is_tried_again() {
        let fake = desktop();
        react(&fake, |d, event| {
            if *event == DOWN {
                d.fail_next = Some(Error::new(ErrorKind::Failed, "Busy."));
            }
        });
        click(&fake, quick()).unwrap();
        assert_eq!((pressed(&fake), released(&fake)), (1, 1));
    }

    #[test]
    fn a_press_that_fails_is_reported_and_not_released() {
        let fake = desktop();
        after_moves(&fake, 1, |d| d.fail_next = Some(Error::new(ErrorKind::Denied, "Refused.")));
        assert_eq!(kind(click(&fake, quick())), ErrorKind::Denied);
        assert_eq!(fake.events(), [Event::Move(at(140, 120))]);
    }

    #[test]
    fn positions_outside_every_screen_are_refused() {
        let fake = desktop();
        with(&fake, quick(), |hand| {
            let (inside, outside) = (at(5, 5), at(5000, 5));
            assert_eq!(kind(hand.click_at(None, outside, MouseButton::Left, 1)), ErrorKind::Invalid);
            assert_eq!(kind(hand.scroll(outside, -1, 0)), ErrorKind::Invalid);
            assert_eq!(kind(hand.drag(outside, inside, MouseButton::Left)), ErrorKind::Invalid);
            assert_eq!(kind(hand.drag(inside, outside, MouseButton::Left)), ErrorKind::Invalid);
            assert_eq!(kind(hand.drag(inside, inside, MouseButton::Left)), ErrorKind::Invalid);
        });
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn a_drag_presses_carries_and_lets_go() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.drag(at(100, 100), at(400, 300), MouseButton::Left)).unwrap();
        let events = fake.events();
        assert_eq!(events[..2], [Event::Move(at(100, 100)), DOWN]);
        assert_eq!(events[events.len() - 2..], [Event::Move(at(400, 300)), UP]);
        assert!(events.len() > 8, "too few moves for a drag: {events:?}");
    }

    #[test]
    fn a_drag_that_cannot_go_on_drops_where_it_began() {
        let undone = [Event::Move(at(100, 100)), UP];
        let last_two = |fake: &Fake| fake.events().split_off(fake.events().len() - 2);
        let (from, to) = (at(100, 100), at(400, 300));

        let fake = desktop();
        after_moves(&fake, 5, |d| d.pointer.y += 60);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.drag(from, to, MouseButton::Left))), ErrorKind::Failed);
        assert_eq!(last_two(&fake), undone);

        let fake = desktop();
        let cancel = Cancel::new();
        let inside = cancel.clone();
        after_moves(&fake, 5, move |_| inside.cancel());
        let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
        assert_eq!(hand.drag(from, to, MouseButton::Left), Err(Error::stopped()));
        assert_eq!(last_two(&fake), undone);

        let fake = desktop();
        after_moves(&fake, 5, |d| d.windows[0].bounds = rect(350, 250, 200, 200));
        assert_eq!(kind(with(&fake, quick(), |hand| hand.drag(from, to, MouseButton::Left))), ErrorKind::Denied);
        assert_eq!(last_two(&fake), undone);

        let fake = desktop();
        after_moves(&fake, 5, |d| d.fail_next = Some(Error::new(ErrorKind::Failed, "Busy.")));
        assert_eq!(kind(with(&fake, quick(), |hand| hand.drag(from, to, MouseButton::Left))), ErrorKind::Failed);
        assert_eq!(last_two(&fake), undone);
    }

    #[test]
    fn a_drag_needs_the_pointer_at_both_ends() {
        let (from, to) = (at(100, 100), at(400, 300));
        let fake = desktop();
        after_moves(&fake, 1, |d| d.pointer.x += 40);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.drag(from, to, MouseButton::Left))), ErrorKind::Failed);
        assert_eq!(pressed(&fake), 0);

        let fake = desktop();
        react(&fake, move |d, event| {
            if *event == Event::Move(to) {
                d.pointer.x += 40;
            }
        });
        assert_eq!(kind(with(&fake, quick(), |hand| hand.drag(from, to, MouseButton::Left))), ErrorKind::Failed);
        assert_eq!(fake.events().split_off(fake.events().len() - 2), [Event::Move(from), UP]);
    }

    #[test]
    fn scrolling_goes_there_and_turns_the_wheel() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.scroll(at(200, 200), -3, 1)).unwrap();
        assert_eq!(fake.events(), [Event::Move(at(200, 200)), Event::Wheel(-3, 1)]);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.scroll(at(200, 200), 0, 0))), ErrorKind::Invalid);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.scroll(at(200, 200), i32::MIN, 0))), ErrorKind::Invalid);
        assert_eq!(kind(with(&fake, quick(), |hand| hand.scroll(at(200, 200), 0, 101))), ErrorKind::Invalid);
        assert_eq!(fake.events().len(), 2);
    }

    #[test]
    fn a_long_scroll_can_be_ended() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.scroll(at(200, 200), -25, 12)).unwrap();
        assert_eq!(fake.events()[1..], [Event::Wheel(-10, 10), Event::Wheel(-10, 2), Event::Wheel(-5, 0)]);

        let fake = desktop();
        let cancel = Cancel::new();
        let inside = cancel.clone();
        react(&fake, move |_, event| {
            if let Event::Wheel(..) = event {
                inside.cancel();
            }
        });
        let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
        assert_eq!(hand.scroll(at(200, 200), -100, 0), Err(Error::stopped()));
        assert_eq!(fake.events().len(), 2);

        let fake = desktop();
        react(&fake, |d, event| {
            if let Event::Wheel(..) = event {
                d.pointer.x += 300;
            }
        });
        assert_eq!(kind(with(&fake, quick(), |hand| hand.scroll(at(200, 200), -100, 0))), ErrorKind::Failed);
        assert_eq!(fake.events().len(), 2);
    }

    #[test]
    fn a_combination_is_held_and_released_in_reverse() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.press(&"ctrl+shift+t".parse().unwrap())).unwrap();
        let (down, up) = (|k| Event::Key(k, Press::Down), |k| Event::Key(k, Press::Up));
        let t = Key::Char('t');
        assert_eq!(fake.events(), [down(Key::Control), down(Key::Shift), down(t), up(t), up(Key::Shift), up(Key::Control)]);
    }

    #[test]
    fn keys_are_released_after_an_error_or_a_stop() {
        let fake = desktop();
        react(&fake, |d, event| {
            if *event == Event::Key(Key::Shift, Press::Down) {
                d.fail_next = Some(Error::new(ErrorKind::Failed, "Busy."));
            }
        });
        assert_eq!(kind(with(&fake, quick(), |hand| hand.press(&"ctrl+shift+t".parse().unwrap()))), ErrorKind::Failed);
        assert_eq!((pressed(&fake), released(&fake)), (2, 2));

        let fake = desktop();
        let cancel = Cancel::new();
        let inside = cancel.clone();
        react(&fake, move |_, _| inside.cancel());
        let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
        assert_eq!(hand.press(&"ctrl+shift+t".parse().unwrap()), Err(Error::stopped()));
        assert_eq!((pressed(&fake), released(&fake)), (1, 1));
    }

    #[test]
    fn combinations_are_read_as_people_write_them() {
        let read = |text: &str| text.parse::<Combo>().map(|combo| combo.0);
        let good: [(&str, &[Key]); 17] = [
            ("ctrl+shift+t", &[Key::Control, Key::Shift, Key::Char('t')]),
            ("alt+f4", &[Key::Alt, Key::F(4)]),
            ("win+d", &[Key::Meta, Key::Char('d')]),
            ("return", &[Key::Enter]),
            ("enter", &[Key::Enter]),
            ("+", &[Key::Char('+')]),
            ("ctrl++", &[Key::Control, Key::Char('+')]),
            ("ctrl+shift++", &[Key::Control, Key::Shift, Key::Char('+')]),
            ("ctrl+-", &[Key::Control, Key::Char('-')]),
            (" Ctrl + A ", &[Key::Control, Key::Char('a')]),
            ("Escape", &[Key::Escape]),
            ("Page_Down", &[Key::PageDown]),
            ("ArrowLeft", &[Key::Left]),
            ("win", &[Key::Meta]),
            ("f", &[Key::Char('f')]),
            ("F24", &[Key::F(24)]),
            ("é", &[Key::Char('é')]),
        ];
        for (text, keys) in good {
            assert_eq!(read(text).as_deref(), Ok(keys), "{text}");
        }
        for text in ["", " ", "ctrl+", "++", "+a", "ctrl++a", "a+b", "ctrl+ctrl+a", "shift+shift", "f0", "f25", "f300", "hyper+x", "hello"]
        {
            assert_eq!(kind(read(text)), ErrorKind::Invalid, "{text}");
        }
    }

    #[test]
    fn text_is_typed_key_by_key() {
        let fake = desktop();
        with(&fake, quick(), |hand| hand.type_text("Hé 😀")).unwrap();
        assert_eq!(typed(&fake), "Hé 😀");
        let started = Instant::now();
        let pace = Pace { glide: Duration::ZERO, typing: Duration::from_millis(20) };
        with(&fake, pace, |hand| hand.type_text("abcd")).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(60));
    }

    #[test]
    fn line_breaks_are_refused_before_the_first_letter() {
        let fake = desktop();
        for text in ["line one\nline two", "a\r", "a\u{2028}b", "a\u{85}b", "name\tcity"] {
            assert_eq!(kind(with(&fake, quick(), |hand| hand.type_text(text))), ErrorKind::Invalid, "{text:?}");
        }
        assert_eq!(fake.events(), []);
    }

    #[test]
    fn typing_ends_at_once_when_cancelled() {
        let fake = desktop();
        let cancel = Cancel::new();
        let inside = cancel.clone();
        react(&fake, move |_, event| {
            if *event == Event::Character('b') {
                inside.cancel();
            }
        });
        let hand = Hand { platform: &fake, cancel: &cancel, pace: Pace { typing: Duration::from_secs(5), ..quick() } };
        assert_eq!(hand.type_text("b and much more").unwrap_err().to_string(), "STOPPED: Stopped. 1 of 15 characters were typed.");
        assert_eq!(typed(&fake), "b");
        let started = Instant::now();
        let other = Cancel::new();
        let later = other.clone();
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            later.cancel();
        });
        let hand = Hand { platform: &fake, cancel: &other, pace: Pace { typing: Duration::from_secs(5), ..quick() } };
        assert_eq!(hand.type_text("xy").unwrap_err().kind, ErrorKind::Stopped);
        assert!(started.elapsed() < Duration::from_secs(3));
    }

    /// Withdrawn after it was asked this many times.
    struct Runs(std::sync::atomic::AtomicUsize);

    impl Permit for Runs {
        fn check(&self) -> Result<()> {
            use std::sync::atomic::Ordering::SeqCst;
            let left = self.0.try_update(SeqCst, SeqCst, |left| left.checked_sub(1));
            left.map(drop).map_err(|_| Error::new(ErrorKind::Failed, "The stop button is gone."))
        }
        fn sleep(&self, _: Duration) -> Result<()> {
            Ok(())
        }
    }

    #[test]
    fn everything_ends_when_the_permit_is_withdrawn() {
        let (from, to) = (Point { x: 200, y: 200 }, Point { x: 300, y: 300 });
        type Deed = Box<dyn Fn(&Hand) -> Result<()>>;
        let deeds: [Deed; 5] = [
            Box::new(|hand| hand.type_text("abcdef")),
            Box::new(|hand| hand.press(&"ctrl+shift+t".parse().unwrap())),
            Box::new(move |hand| hand.click_at(None, from, MouseButton::Left, 3)),
            Box::new(move |hand| hand.drag(from, to, MouseButton::Left)),
            Box::new(move |hand| hand.scroll(from, -100, 0)),
        ];
        for (number, deed) in deeds.iter().enumerate() {
            let mut times = 0;
            let outcome = loop {
                let fake = desktop();
                let runs = Runs(times.into());
                let outcome = deed(&Hand { platform: &fake, cancel: &runs, pace: quick() });
                let events = fake.events();
                let count =
                    |press: Press| events.iter().filter(|e| matches!(e, Event::Key(_, p) | Event::Mouse(_, p) if *p == press)).count();
                assert_eq!(count(Press::Down), count(Press::Up), "deed {number} after {times}: something stayed down");
                if number == 0
                    && let Err(error) = &outcome
                {
                    let typed = typed(&fake).len();
                    assert!(
                        typed == 0 || error.message == format!("The stop button is gone. {typed} of 6 characters were typed."),
                        "{error}"
                    );
                }
                if number == 3 && outcome.is_err() {
                    let dropped =
                        events.iter().rposition(|e| *e == UP).map(|up| events[..up].iter().rev().find(|e| matches!(e, Event::Move(_))));
                    assert!(dropped.is_none_or(|last| last == Some(&Event::Move(from))), "dropped halfway after {times}: {events:?}");
                }
                // Every deed asks at least once for each thing it does.
                let done = events.iter().filter(|e| !matches!(e, Event::Move(_) | Event::Key(_, Press::Up) | Event::Mouse(_, Press::Up)));
                assert!(done.count() <= times, "deed {number} did more than it was allowed");
                if outcome.is_ok() || times > 200 {
                    break outcome;
                }
                times += 1;
            };
            assert_eq!(outcome, Ok(()), "deed {number}");
        }
    }

    #[test]
    fn a_stop_during_a_look_at_the_desktop_is_noticed_before_the_next_key() {
        for look in 1..12 {
            let fake = desktop();
            let cancel = Cancel::new();
            let inside = cancel.clone();
            fake.change(|d| {
                d.on_look = Some(Box::new(move |d, looks| {
                    if looks == look {
                        inside.cancel();
                        d.events.clear();
                    }
                }));
            });
            let hand = Hand { platform: &fake, cancel: &cancel, pace: quick() };
            assert!(hand.type_text("abcdefghijklmnop").is_err());
            assert_eq!(fake.events(), [], "after look {look}");
        }
    }

    #[test]
    fn a_stop_during_any_look_of_a_drag_puts_the_thing_back() {
        let (from, to) = (Point { x: 200, y: 200 }, Point { x: 300, y: 300 });
        for look in 1.. {
            let fake = desktop();
            let cancel = Cancel::new();
            let inside = cancel.clone();
            fake.change(|d| {
                d.on_look = Some(Box::new(move |_, looks| {
                    if looks == look {
                        inside.cancel();
                    }
                }));
            });
            let outcome = Hand { platform: &fake, cancel: &cancel, pace: quick() }.drag(from, to, MouseButton::Left);
            if !cancel.is_cancelled() {
                assert!(look > 5 && outcome.is_ok(), "look {look}: {outcome:?}");
                break;
            }
            assert!(outcome.is_err(), "it was dropped after a stop during look {look}");
            let events = fake.events();
            if events.contains(&Event::Mouse(MouseButton::Left, Press::Down)) {
                assert_eq!(events[events.len() - 2..], [Event::Move(from), UP], "look {look}");
            }
        }
    }

    #[test]
    fn typing_ends_when_another_window_takes_the_keys() {
        for (next, expected) in [(BACK, ErrorKind::Failed), (STOP, ErrorKind::Denied)] {
            let fake = desktop();
            react(&fake, move |d, event| {
                if *event == Event::Character('c') {
                    d.windows.iter_mut().for_each(|w| w.focused = w.id == next);
                }
            });
            let error = with(&fake, quick(), |hand| hand.type_text("abcdef")).unwrap_err();
            assert_eq!(error.kind, expected);
            assert!(error.message.contains("3 of 6 characters"), "{error}");
            assert_eq!(typed(&fake), "abc");
        }
    }

    #[test]
    fn a_failure_while_typing_says_how_far_it_came() {
        let fake = desktop();
        react(&fake, |d, event| {
            if *event == Event::Character('b') {
                d.fail_next = Some(Error::new(ErrorKind::Denied, "Refused."));
            }
        });
        let error = with(&fake, quick(), |hand| hand.type_text("abc")).unwrap_err();
        assert_eq!((error.kind, error.message.as_str()), (ErrorKind::Denied, "Refused. 2 of 3 characters were typed."));
    }
}
