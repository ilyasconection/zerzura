//! Every tool sees the desktop through here, so that what was filled in from a secret never gets to the assistant:
//! it is hidden where it is read, before anything is searched, compared or told, and its field is covered in pictures.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{BuildHasher, RandomState};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::consent::Seal;
use crate::mode::{
    drawn, has_script, is_browser, is_menu, is_on_site, is_script, leads_to_page_tools, may_choose_page_tools, opener_of_browser,
    opens_menu, opens_page_tools, page_around, takes_text,
};
use crate::platform::*;
use crate::strings::is_unseen;
use crate::{Error, ErrorKind, Result, lock};

const HIDDEN: &str = "[secret]";
/// Shorter ones are found by chance in other answers, and one text can hold all of them: what is hidden in it is the answer.
const SHORTEST: usize = 6;
/// From this length on, a text is recognised however it is spaced, for example when a picture was read. Shorter ones
/// must be more than digits: one text can hold every number of that length, and what is hidden in it is the answer.
const LONG: usize = 8;
pub const TOO_SHORT: &str = "it has fewer than 6 characters, or only digits and fewer than 8";
/// How much is left out at the end of a text that was cut: it may end in the middle of a secret, which is not recognised then.
/// No secret is that long, however it is written.
const TAIL: usize = 10_000;
/// Pixels around a covered field.
const EDGE: i32 = 2;

const PRIME: u64 = (1 << 61) - 1;

fn step(sum: u64, base: u64, add: u64) -> u64 {
    ((u128::from(sum) * u128::from(base) + u128::from(add)) % u128::from(PRIME)) as u64
}

/// Whether a text is long enough to be told from others.
pub fn can_be_hidden(value: &str) -> bool {
    let seen = || value.chars().filter(|letter| !letter.is_whitespace() && !is_unseen(*letter));
    let count = seen().count();
    count >= SHORTEST && (count >= LONG || !seen().all(char::is_numeric))
}

/// Recognises a text without keeping it.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Mark {
    length: usize,
    any_spaces: bool,
    sum: u64,
}

/// Other ways to write the same letters.
#[derive(Clone, Copy)]
enum Spelling {
    Plain,
    /// With a backslash in front of some signs or as `\\u0026`, as in quotes and in JSON.
    Quoted,
    /// With `%40` for `@` and `+` for a space, as in a web address.
    Address,
    /// An address inside another one, with `%2540` for `@`.
    AddressTwice,
    /// With `&amp;` for `&`, as in the source of a page.
    Markup,
}

struct Letter {
    value: char,
    start: usize,
    end: usize,
}

/// The letter behind `%C3%A9` at the start of the text, and how many bytes stand for it. `sign` comes before each code.
fn of_codes(text: &str, sign: &str) -> Option<(char, usize)> {
    let size = sign.len() + 2;
    let mut codes = [0; 4];
    for count in 1..=codes.len() {
        let code = text.get((count - 1) * size..count * size)?.strip_prefix(sign)?;
        codes[count - 1] = u8::from_str_radix(code, 16).ok()?;
        if let Ok(letter) = std::str::from_utf8(&codes[..count]) {
            return Some((letter.chars().next()?, count * size));
        }
    }
    None
}

impl Spelling {
    const ALL: [Self; 5] = [Self::Plain, Self::Quoted, Self::Address, Self::AddressTwice, Self::Markup];

    fn may_be_in(self, text: &str) -> bool {
        match self {
            Self::Plain => true,
            Self::Quoted => text.contains('\\'),
            Self::Address => text.contains(['%', '+']),
            Self::AddressTwice => text.contains("%25"),
            Self::Markup => text.contains('&'),
        }
    }

    /// The letter at the start of the text when it is written in another way, and how many bytes stand for it. Looks at
    /// that letter only: a page chooses the text, and must not be able to make this slow.
    fn letter(self, text: &str) -> Option<(char, usize)> {
        match self {
            Self::Plain => None,
            Self::Quoted => {
                let rest = text.strip_prefix('\\')?;
                let Some(code) = rest.strip_prefix('u') else {
                    return rest.chars().next().filter(|sign| matches!(sign, '\\' | '"' | '\'' | '/')).map(|sign| (sign, 2));
                };
                let unit = |code: &str| u16::from_str_radix(code.get(..4)?, 16).ok();
                let second = code.get(4..).and_then(|rest| rest.strip_prefix("\\u")).and_then(unit);
                let letter = char::decode_utf16([unit(code)?].into_iter().chain(second)).next()?.ok()?;
                Some((letter, letter.len_utf16() * 6))
            }
            Self::Address if text.starts_with('+') => Some((' ', 1)),
            Self::Address => of_codes(text, "%"),
            Self::AddressTwice => of_codes(text, "%25"),
            Self::Markup => {
                let rest = text.strip_prefix('&')?;
                let end = rest.bytes().take(10).position(|byte| byte == b';')?;
                let letter = match &rest[..end] {
                    "amp" => '&',
                    "lt" => '<',
                    "gt" => '>',
                    "quot" => '"',
                    "apos" => '\'',
                    "nbsp" => ' ',
                    other => {
                        let number = other.strip_prefix('#')?;
                        let code = number.strip_prefix(['x', 'X']).map_or_else(|| number.parse(), |code| u32::from_str_radix(code, 16));
                        char::from_u32(code.ok()?)?
                    }
                };
                Some((letter, end + 2))
            }
        }
    }
}

/// The letters as they are compared: capitals and letters that look alike in a picture are the same, and those that
/// nobody sees do not count.
fn letters(text: &str, spelling: Spelling, any_spaces: bool) -> Vec<Letter> {
    let mut found = Vec::with_capacity(text.len());
    let mut start = 0;
    while let Some(plain) = text[start..].chars().next() {
        let (letter, length) = spelling.letter(&text[start..]).unwrap_or((plain, plain.len_utf8()));
        let end = start + length;
        if !is_unseen(letter) && !(any_spaces && letter.is_whitespace()) {
            found.extend(letter.to_lowercase().map(|letter| Letter { value: drawn(letter), start, end }));
        }
        start = end;
    }
    found
}

struct Marks {
    all: Vec<Mark>,
    /// Different in every run, so nobody can prepare for it.
    base: u64,
}

impl Marks {
    fn sum(&self, letters: impl Iterator<Item = char>) -> u64 {
        letters.fold(0, |sum, letter| step(sum, self.base, u64::from(letter) + 1))
    }

    /// Nothing for a text that is too short to be told from others.
    fn of(&self, value: &str) -> Option<Mark> {
        let mut letters_of = letters(value, Spelling::Plain, true);
        let any_spaces = letters_of.len() >= LONG;
        if !any_spaces {
            letters_of = letters(value.trim(), Spelling::Plain, false);
        }
        can_be_hidden(value).then(|| Mark {
            length: letters_of.len(),
            any_spaces,
            sum: self.sum(letters_of.iter().map(|letter| letter.value)),
        })
    }

    /// Where the marked texts are, in order and without overlaps.
    fn find(&self, text: &str) -> Vec<(usize, usize)> {
        let mut found = Vec::new();
        for spelling in Spelling::ALL.into_iter().filter(|spelling| spelling.may_be_in(text)) {
            for any_spaces in [true, false] {
                let marks: Vec<_> = self.all.iter().filter(|mark| mark.any_spaces == any_spaces).collect();
                if marks.is_empty() {
                    continue;
                }
                let letters = letters(text, spelling, any_spaces);
                for mark in marks {
                    self.find_one(mark, &letters, &mut found);
                }
            }
        }
        found.sort_unstable();
        let mut apart: Vec<(usize, usize)> = Vec::new();
        for (start, end) in found {
            match apart.last_mut() {
                Some(last) if start < last.1 => last.1 = last.1.max(end),
                _ => apart.push((start, end)),
            }
        }
        apart
    }

    fn find_one(&self, mark: &Mark, letters: &[Letter], found: &mut Vec<(usize, usize)>) {
        let value = |letter: &Letter| u64::from(letter.value) + 1;
        // What the letter that falls out at the start has grown to by then.
        let grown = (0..mark.length).fold(1, |grown, _| step(grown, self.base, 0));
        let mut sum = 0;
        for (at, letter) in letters.iter().enumerate() {
            sum = step(sum, self.base, value(letter));
            if let Some(gone) = at.checked_sub(mark.length) {
                sum = (sum + PRIME - step(value(&letters[gone]), grown, 0)) % PRIME;
            }
            if at + 1 >= mark.length && sum == mark.sum {
                found.push((letters[at + 1 - mark.length].start, letter.end));
            }
        }
    }
}

/// A field that was filled from a secret.
#[derive(Clone)]
struct Cover {
    /// The program it is in. Nothing when nobody could tell, and then it can be in any.
    pid: Option<u32>,
    /// Where it was read last.
    window: WindowId,
    /// Whether it is on a page. This was known when it was filled in, and does not depend on what can be read later.
    on_page: bool,
    /// Nothing when it is gone. It may come back as another one, for example when the page is drawn anew.
    element: Option<ElementId>,
    native_id: String,
    /// Where it was last.
    place: Rect,
    /// Nobody else needs the element anymore.
    let_go: bool,
    /// It was filled in before Zerzura started, and may have moved since.
    is_old: bool,
}

impl Cover {
    fn is_of(&self, pid: Option<u32>) -> bool {
        self.pid.zip(pid).is_none_or(|(one, other)| one == other)
    }

    /// Whether this looks like the same field.
    fn is_it(&self, element: &Element) -> bool {
        let same_id = !self.native_id.is_empty() && element.native_id == self.native_id;
        let may_be_there = self.is_old && self.native_id.is_empty() || !element.bounds.intersect(&self.place).is_empty();
        same_id && takes_text(element) || element.states.password && may_be_there
    }

    /// Whether this is the field, or one that took its place, whatever it calls itself now. One around it is not.
    fn is_there(&self, element: &Element, holds_a_secret: impl Fn(&Element) -> bool) -> bool {
        let same_id = !self.native_id.is_empty() && element.native_id == self.native_id;
        !element.bounds.intersect(&self.place).is_empty() && (same_id || element.bounds == self.place || holds_a_secret(element))
    }

    /// Whether this element can tell what is in the field, also when that was changed since. Those around it cannot.
    fn hides(&self, element: &Element) -> bool {
        if self.element.is_none() {
            return self.is_it(element);
        }
        let shared = element.bounds.intersect(&self.place);
        !shared.is_empty() && (is_text(element) || shared != self.place)
    }
}

fn is_text(element: &Element) -> bool {
    matches!(element.role, Role::TextField | Role::ComboBox | Role::Spinner | Role::Text)
}

/// What the assistant is about to do in an app.
#[derive(Clone, Copy)]
pub enum Deed<'a> {
    Type(&'a str),
    Press(&'a [Key]),
    Drag,
    Click(MouseButton),
    /// Whatever else an element does that a left click could do.
    Act,
    /// The pointer only rests there.
    Hover,
}

/// Where a deed goes.
#[derive(Clone, Copy)]
pub enum Goal {
    Element(ElementId),
    Place(Point),
    /// To whatever has the focus.
    Focus,
}

/// A menu that may be open in a browser. It does not always tell.
struct Menu {
    pid: u32,
    /// How many of them may be open, one from the other. Escape closes the last one.
    depth: usize,
    /// The click that goes on now lands elsewhere.
    ends_with_click: bool,
}

/// A filled field that is there now.
struct Filled {
    hides: bool,
    on_page: bool,
    /// Nothing when it cannot be told now.
    page: Option<Page>,
}

/// A page, by where it is.
#[derive(PartialEq)]
struct Page {
    window: WindowId,
    place: Rect,
    native_id: String,
}

/// The whole page an element lies in, not only its frame. Nothing when the way there was too long to be read.
fn page_of(window: WindowId, path: &[Element]) -> Option<Page> {
    let page = path.iter().rfind(|element| element.role == Role::Document)?;
    Some(Page { window, place: page.bounds, native_id: page.native_id.clone() })
}

fn nothing_done(e: Error) -> Error {
    Error::new(e.kind, format!("{} Nothing was done.", e.message))
}

impl Deed<'_> {
    fn takes_a_picture(self) -> bool {
        let Self::Press(keys) = self else { return false };
        let cuts_out = matches!(keys.last(), Some(Key::Char('s' | 'S'))) && keys.contains(&Key::Meta) && keys.contains(&Key::Shift);
        cuts_out || keys.last() == Some(&Key::PrintScreen)
    }

    /// Closes a tab or a window, and what is filled in there with it.
    fn closes(self) -> bool {
        matches!(self, Self::Press([Key::Control, Key::Char('w' | 'W')] | [Key::Alt, Key::F(4)]))
    }

    /// Whether all it can do is work with the page it goes to. This says what is allowed, because nobody knows all that is not.
    fn stays_in_the_page(self) -> bool {
        match self {
            Self::Type(_) | Self::Click(MouseButton::Left) | Self::Act | Self::Hover => true,
            Self::Click(_) | Self::Drag => false,
            Self::Press([Key::Control, Key::Char('a' | 'A')]) => true,
            Self::Press([held @ .., last]) => {
                let moves = matches!(last, Key::Up | Key::Down | Key::Left | Key::Right | Key::Tab | Key::Enter | Key::Escape);
                let writes = matches!(last, Key::Char(_) | Key::Space | Key::Backspace | Key::Delete);
                (moves || writes) && held.iter().all(|key| *key == Key::Shift)
            }
            Self::Press([]) => false,
        }
    }

    /// The tools for makers of web pages and scripts read a field however it is hidden.
    fn looks_into_the_page(self) -> bool {
        match self {
            Self::Drag | Self::Click(_) | Self::Act | Self::Hover => false,
            Self::Type(text) => is_script(text),
            Self::Press(keys) => {
                opens_page_tools(keys) || matches!(keys.last(), Some(Key::Char('u' | 'U'))) && keys.contains(&Key::Control)
            }
        }
    }
}

pub struct Guard {
    system: Arc<dyn Platform>,
    marks: Mutex<Marks>,
    covers: Mutex<Vec<Cover>>,
    /// The windows that are being recorded.
    films: Mutex<Vec<WindowId>>,
    /// Where elements were read, from the first cover on.
    origins: Mutex<HashMap<ElementId, WindowId>>,
    /// Whether a secret was filled in since the start.
    has_filled: AtomicBool,
    /// Where scripts may have been left that wait for a secret.
    scripts: Mutex<Vec<Scripts>>,
    menu: Mutex<Option<Menu>>,
    /// When somebody took the mouse out of our hand.
    taken: Mutex<Option<Instant>>,
    /// What must still be known after a restart.
    file: Option<PathBuf>,
}

/// A program where a script was run, or could have been.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
struct Scripts {
    pid: u32,
    /// Another program can get the same number later.
    started: Option<u64>,
}

/// What is written down. Nothing of a secret is in it.
#[derive(Default, Serialize, Deserialize)]
struct Known {
    fields: Vec<FilledBefore>,
    scripts: Vec<Scripts>,
}

/// A filled field, for when Zerzura starts anew while the form is still there.
#[derive(Serialize, Deserialize)]
struct FilledBefore {
    pid: Option<u32>,
    started: Option<u64>,
    window: u64,
    on_page: bool,
    native_id: String,
    place: [i32; 4],
}

/// A recording, and that everybody else knows of it.
struct Filmed<'a> {
    recording: Box<dyn Recording + 'a>,
    _filming: Filming<'a>,
}

struct Filming<'a> {
    guard: &'a Guard,
    window: WindowId,
}

impl Drop for Filming<'_> {
    fn drop(&mut self) {
        let mut films = lock(&self.guard.films);
        if let Some(at) = films.iter().position(|film| *film == self.window) {
            films.remove(at);
        }
    }
}

fn is_gone(error: &Error) -> bool {
    matches!(error.kind, ErrorKind::Stale | ErrorKind::NotFound)
}

/// Makes these places black. They and `area` are places on the screen.
fn cover(image: &mut Image, area: Rect, places: impl Iterator<Item = Rect>) {
    let (width, height) = (image.width as i32, image.height as i32);
    for place in places {
        let place = Rect {
            left: place.left - area.left - EDGE,
            top: place.top - area.top - EDGE,
            right: place.right - area.left + EDGE,
            bottom: place.bottom - area.top + EDGE,
        };
        let place = place.intersect(&Rect { left: 0, top: 0, right: width, bottom: height });
        for y in place.top..place.bottom {
            let row = y as usize * width as usize;
            image.bgrx[(row + place.left as usize) * 4..(row + place.right as usize) * 4].fill(0);
        }
    }
}

impl Guard {
    pub fn new(system: Arc<dyn Platform>) -> Self {
        let base = RandomState::new().hash_one(0) % (PRIME - (1 << 32)) + (1 << 31);
        let marks = Mutex::new(Marks { all: Vec::new(), base });
        Self {
            system,
            marks,
            covers: Mutex::default(),
            films: Mutex::default(),
            origins: Mutex::default(),
            has_filled: AtomicBool::new(false),
            scripts: Mutex::default(),
            menu: Mutex::default(),
            taken: Mutex::default(),
            file: None,
        }
    }

    /// Writes down which fields are filled, and goes on covering those from before that are still there.
    pub fn known_in(mut self, file: PathBuf) -> Self {
        let known: Known = fs::read_to_string(&file).ok().and_then(|text| serde_json::from_str(&text).ok()).unwrap_or_default();
        // The list of windows does not hold those on another virtual desktop.
        let still_runs = |pid: u32, started: Option<u64>| started.is_none() || self.system.started(pid) == started;
        let fields = known.fields.into_iter().filter(|field| field.pid.is_some_and(|pid| still_runs(pid, field.started)));
        let covers = fields.map(|field| Cover {
            pid: field.pid,
            window: WindowId(field.window),
            on_page: field.on_page,
            element: None,
            native_id: field.native_id,
            place: Rect { left: field.place[0], top: field.place[1], right: field.place[2], bottom: field.place[3] },
            let_go: true,
            is_old: true,
        });
        let covers: Vec<_> = covers.collect();
        self.has_filled = AtomicBool::new(!covers.is_empty());
        self.covers = Mutex::new(covers);
        let scripts = known.scripts.into_iter().filter(|scripts| still_runs(scripts.pid, scripts.started));
        self.scripts = Mutex::new(scripts.collect());
        self.file = Some(file);
        self
    }

    fn write_down(&self) {
        let Some(file) = &self.file else { return };
        // Held while writing, so an older list never replaces a newer one.
        let covers = lock(&self.covers);
        let fields = covers.iter().map(|cover| FilledBefore {
            pid: cover.pid,
            started: cover.pid.and_then(|pid| self.system.started(pid)),
            window: cover.window.0,
            on_page: cover.on_page,
            native_id: cover.native_id.clone(),
            place: [cover.place.left, cover.place.top, cover.place.right, cover.place.bottom],
        });
        let known = Known { fields: fields.collect(), scripts: lock(&self.scripts).clone() };
        let new = PathBuf::from(format!("{}.new", file.display()));
        // Only a restart needs it, and until then everything is known here.
        let _ = serde_json::to_vec(&known)
            .map_err(io::Error::from)
            .and_then(|text| fs::write(&new, text))
            .and_then(|()| fs::rename(&new, file));
    }

    /// Whether this can run a script in a browser: with its tools, or as an address. That can be put together from parts and
    /// chosen from the list below the field, so what the field holds counts, whatever is done next.
    fn may_leave_a_script(&self, deed: Deed, goal: Goal, path: &[Element], has_menu: bool, is_in_front: bool) -> Result<bool> {
        let holds = |path: &[Element], text: &str| {
            let held = path.first().filter(|field| takes_text(field)).map_or("", |field| &field.value);
            has_script(held, text) && !is_on_site(path)
        };
        Ok(match deed {
            Deed::Press(keys) => may_choose_page_tools(keys, path, has_menu) || holds(path, ""),
            Deed::Type(text) => {
                let has_menu = has_menu && matches!(goal, Goal::Focus);
                may_choose_page_tools(&[Key::Char('a')], path, has_menu) || holds(path, text)
            }
            Deed::Hover => false,
            // Before a click, something else may still have the focus.
            Deed::Click(_) | Deed::Act | Deed::Drag => leads_to_page_tools(path) || is_in_front && holds(&self.way_to(Goal::Focus)?, ""),
        })
    }

    /// Empty when nothing is there any more.
    fn way_to(&self, goal: Goal) -> Result<Vec<Element>> {
        match self.path_to(goal) {
            Err(e) if !is_gone(&e) => Err(e),
            path => Ok(path.ok().flatten().unwrap_or_default()),
        }
    }

    pub fn has_menu(&self, pid: u32) -> bool {
        lock(&self.menu).as_ref().is_some_and(|menu| menu.pid == pid)
    }

    /// Whether these keys may choose the tools of this browser from a menu.
    pub fn may_choose_page_tools(&self, pid: u32, keys: &[Key], focused: Option<&Element>) -> bool {
        let has_menu = self.has_menu(pid);
        let is_likely = has_menu || focused.is_some_and(|element| matches!(element.role, Role::Menu | Role::MenuItem));
        let path = || self.path_to(Goal::Focus).ok().flatten().unwrap_or_else(|| focused.cloned().into_iter().collect());
        is_likely && may_choose_page_tools(keys, &path(), has_menu)
    }

    /// Follows what this does with the menus of a browser. When in doubt, one is still open.
    fn follow_menu(&self, pid: u32, deed: Deed, path: &[Element]) {
        let mut menu = lock(&self.menu);
        let depth = menu.as_ref().filter(|menu| menu.pid == pid).map_or(0, |menu| menu.depth);
        let opener = opener_of_browser(path);
        let is_entry = opener.is_some_and(is_menu);
        let opens = opener.is_some_and(|opener| is_menu(opener) || opener.states.expanded == Some(false));
        let depth = match deed {
            Deed::Press([Key::Escape]) => depth.saturating_sub(1),
            // This menu tells what is chosen, also when it belongs to the page itself.
            Deed::Press([Key::Enter | Key::Space]) if path.iter().any(is_menu) && !is_entry => 0,
            Deed::Press([Key::Right]) if depth > 0 => depth + 1,
            // Another one takes the place of the one before, but not when it is opened from there.
            Deed::Click(MouseButton::Right) if path.is_empty() || path.iter().any(is_menu) => depth + 1,
            Deed::Click(MouseButton::Right) => 1,
            // An entry of a menu can have a menu of its own.
            Deed::Press([Key::ContextMenu] | [Key::Shift, Key::F(10)]) => depth + 1,
            Deed::Press(keys) if opens_menu(keys) => depth.max(1),
            Deed::Click(_) | Deed::Act | Deed::Hover | Deed::Press([Key::Enter | Key::Space]) if is_entry => depth + 1,
            Deed::Click(_) | Deed::Act | Deed::Press([Key::Enter | Key::Space | Key::Down | Key::Up]) if opens && !is_entry => depth.max(1),
            _ => depth,
        };
        let is_click = matches!(deed, Deed::Click(MouseButton::Left | MouseButton::Middle));
        if depth > 0 {
            *menu = Some(Menu { pid, depth, ends_with_click: is_click && !opens && !path.is_empty() });
        } else if menu.as_ref().is_some_and(|menu| menu.pid == pid) {
            *menu = None;
        }
    }

    /// To be called when a single click is done. One that fails closes no menu, and a second one may open it again.
    pub fn clicked(&self) {
        lock(&self.menu).take_if(|menu| menu.ends_with_click);
    }

    /// Remembers it when this may leave a script in a program. It would read a secret that is filled in later, also one that is
    /// only kept from then on.
    fn note_scripts(&self, window: Option<WindowId>, deed: Deed, goal: Goal) -> Result<()> {
        let all = self.system.windows().map_err(nothing_done)?;
        let front = self.system.foreground().map_err(nothing_done)?;
        // An open menu is a window that is not listed. It belongs to the one in front.
        let of = |id: Option<WindowId>| all.iter().find(|other| Some(other.id) == id);
        let Some(window) = of(window).or_else(|| of(front)) else { return Ok(()) };
        let with_tools = matches!(deed, Deed::Press(keys) if opens_page_tools(keys));
        if !is_browser(&window.app) {
            if with_tools {
                self.note(window.pid);
            }
            return Ok(());
        }
        let may_leave_one = || {
            let path = self.way_to(if matches!(deed, Deed::Press(_)) { Goal::Focus } else { goal })?;
            let may = self.may_leave_a_script(deed, goal, &path, self.has_menu(window.pid), front == Some(window.id))?;
            self.follow_menu(window.pid, deed, &path);
            Ok(may)
        };
        // Without any secret, nobody has to wait for an app that does not tell. It counts as if there was a script.
        let is_needed = !lock(&self.marks).all.is_empty();
        if with_tools || may_leave_one().or_else(|e| if is_needed { Err(e) } else { Ok(true) })? {
            self.note(window.pid);
        }
        Ok(())
    }

    fn note(&self, pid: u32) {
        let new = Scripts { pid, started: self.system.started(pid) };
        let mut scripts = lock(&self.scripts);
        if !scripts.contains(&new) {
            scripts.retain(|known| known.pid != pid);
            scripts.push(new);
            drop(scripts);
            self.write_down();
        }
    }

    /// Refuses what [`Guard::check_deed`] refuses at one of the ends.
    pub fn check_drag(&self, from: Point, to: Point) -> Result<()> {
        let mut windows = Vec::new();
        for end in [from, to] {
            let window = self.system.window_at(end)?;
            self.check_deed(window, Deed::Drag, Goal::Place(end))?;
            windows.push(window);
        }
        // A script that is dragged from a page to the bookmarks only waits for a click.
        let is_page = |end| self.path_to(Goal::Place(end)).ok().flatten().map(|path| page_around(&path).is_some());
        let all = self.system.windows().map_err(nothing_done)?;
        let over = all.iter().find(|window| Some(window.id) == windows[1]).filter(|window| is_browser(&window.app));
        // Tabs and bookmarks are moved around in the same window.
        let stays = || windows[0] == windows[1] && is_page(from) == Some(false);
        if let Some(over) = over.filter(|_| is_page(to) != Some(true) && !stays()) {
            self.note(over.pid);
        }
        Ok(())
    }

    /// Fails when a script may wait in the program of this window for what is filled in.
    pub fn check_no_scripts(&self, window: WindowId) -> Result<()> {
        let refused = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} Nothing was filled in.")));
        let all = self.system.windows()?;
        let Some(pid) = all.iter().find(|other| other.id == window).map(|window| window.pid) else {
            return refused("The window of this field is not there now.");
        };
        // They can also be opened by somebody else, and in a window of their own.
        let are_open = all.iter().any(|other| other.pid == pid && other.title.starts_with("DevTools"));
        let was_run = |known: &Scripts| known.pid == pid && (known.started.is_none() || known.started == self.system.started(pid));
        if are_open || lock(&self.scripts).iter().any(was_run) {
            return refused(
                "The tools for makers of web pages were opened in this browser, or a script was run. It could still be there and read what \
is filled in. The browser must be closed completely first, with all its windows and its icon near the clock. Ask the user before you do that.",
            );
        }
        Ok(())
    }

    /// Whether this is on the page of a website, where an address is only text.
    pub fn is_on_site(&self, goal: Goal) -> bool {
        self.path_to(goal).ok().flatten().is_some_and(|path| is_on_site(&path))
    }

    /// Nothing when nothing has the focus.
    fn path_to(&self, goal: Goal) -> Result<Option<Vec<Element>>> {
        let path = match goal {
            Goal::Element(element) => self.system.path(element),
            Goal::Place(at) => self.system.path_at(at),
            Goal::Focus => {
                let Some(focused) = self.system.focused().map_err(nothing_done)? else { return Ok(None) };
                let path = self.system.path(focused.id);
                self.system.forget(&[focused.id]);
                path
            }
        };
        path.map(Some).map_err(nothing_done)
    }

    /// The desktop as it is. Nothing of it may get into an answer.
    pub fn uncovered(&self) -> &dyn Platform {
        &*self.system
    }

    /// From now on this text is hidden wherever it is read. It is not kept.
    pub fn hide_from_now_on(&self, value: &str) -> Result<()> {
        let mut marks = lock(&self.marks);
        let mark = marks.of(value).ok_or_else(|| {
            let text =
                format!("This value is too short to be kept out of answers: {TOO_SHORT}. Nothing was filled in. Ask the user to type it.");
            Error::new(ErrorKind::Unsupported, text)
        })?;
        if !marks.all.contains(&mark) {
            marks.all.push(mark);
        }
        Ok(())
    }

    /// Nothing can be covered in a video, not even when the app shows the value later on.
    pub fn check_not_filmed(&self, window: WindowId) -> Result<()> {
        let films = lock(&self.films).clone();
        for film in films {
            if self.belong_together(film, window)? {
                let text = "This app is being recorded, and a video would show what is filled in. Nothing was filled in. End the recording \
with record_stop first. If it is not yours, tell the user.";
                return Err(Error::new(ErrorKind::Denied, text));
            }
        }
        Ok(())
    }

    /// From now on this field is covered in pictures, and nothing tells what is in it. Fails when it is being recorded.
    /// Tells whether that is new.
    pub fn cover_from_now_on(&self, window: WindowId, field: &Element) -> Result<bool> {
        let pid = self.pid_of(window);
        let on_page = !matches!(self.system.field(window, field.id), Ok(Field { surroundings: Surroundings::Program(_), .. }));
        let mut covers = lock(&self.covers);
        let is_new = covers.iter().all(|cover| cover.element != Some(field.id));
        if is_new {
            covers.retain(|cover| cover.element.is_some() || cover.pid != pid || !cover.is_it(field));
            covers.push(Cover {
                pid,
                window,
                on_page,
                element: Some(field.id),
                native_id: field.native_id.clone(),
                place: field.bounds,
                let_go: false,
                is_old: false,
            });
        }
        drop(covers);
        self.has_filled.store(true, Ordering::Relaxed);
        if is_new {
            self.write_down();
        }
        // Only now, so a recording that starts at the same moment finds either this cover or is found here.
        self.check_not_filmed(window).map(|()| is_new)
    }

    /// Nothing was filled in there after all.
    pub fn uncover(&self, field: ElementId) {
        lock(&self.covers).retain(|cover| cover.element != Some(field));
        self.write_down();
    }

    /// Refuses what could bring a filled secret out of its field.
    pub fn check_deed(&self, window: Option<WindowId>, deed: Deed, goal: Goal) -> Result<()> {
        self.check_goal(window, deed, goal)?;
        // A click, or a letter in a menu, can be a "Paste" that nobody can tell from anything else.
        if self.has_filled.load(Ordering::Relaxed) {
            self.check_paste()?;
        }
        self.note_scripts(window, deed, goal)
    }

    fn check_goal(&self, window: Option<WindowId>, deed: Deed, goal: Goal) -> Result<()> {
        if lock(&self.covers).is_empty() {
            return Ok(());
        }
        let refused = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} Nothing was done.")));
        if deed.takes_a_picture() {
            if self.filled(None)?.is_empty() {
                return Ok(());
            }
            return refused("A secret is filled in, and this picture could show it. Use desktop_screenshot, which covers it.");
        }
        // An open menu is a window that is not listed. It belongs to the one in front.
        let window = match window.filter(|window| self.pid_of(*window).is_some()) {
            None => self.system.foreground()?.filter(|window| self.pid_of(*window).is_some()),
            window => window,
        };
        let filled = self.filled(window)?;
        let on_page = filled.iter().any(|field| field.on_page);
        if filled.is_empty() || on_page && deed.closes() {
            return Ok(());
        }
        let is_click = matches!(deed, Deed::Click(MouseButton::Left) | Deed::Act | Deed::Hover);
        if !is_click && (filled.iter().any(|field| !field.hides) || self.is_shown(window)?) {
            return refused(
                "A secret that was filled in is shown as plain text in this app. Hide it again first, most often with the button that showed \
it. Until then you can only click here, with the left button.",
            );
        }
        if deed.looks_into_the_page() {
            return refused(
                "A secret is filled in here, and this could read it. Do not try another way. It works again when that form is gone.",
            );
        }
        if on_page && !(deed.stays_in_the_page() && self.is_inside(&filled, window, goal)?) {
            return refused(
                "A secret is filled in on a page of this app. Until that form is sent or gone, only its page can be used: left clicks, \
text, and letters, arrows, tab, enter, escape, backspace, delete, space and ctrl+a. Arrows choose in a list that opens. Everything else \
of the app is closed, such as the address bar, menus, right clicks and its other windows. ctrl+w closes the page.",
            );
        }
        Ok(())
    }

    /// Whether this goes to the pages of these fields. Not when one of them is on a page nobody can tell.
    fn is_inside(&self, filled: &[Filled], window: Option<WindowId>, goal: Goal) -> Result<bool> {
        let Some(window) = window.filter(|_| filled.iter().all(|field| !field.on_page || field.page.is_some())) else { return Ok(false) };
        let Some(path) = self.path_to(goal)? else { return Ok(false) };
        let page = page_of(window, &path);
        Ok(page.is_some() && filled.iter().any(|field| field.page == page))
    }

    /// Refuses to paste a secret, wherever it was copied from.
    pub fn check_paste(&self) -> Result<()> {
        if !self.system.clipboard_text()?.is_some_and(|text| self.holds(&text)) {
            return Ok(());
        }
        self.system.clear_clipboard()?;
        let text = "The clipboard held a secret of the user, so it was emptied. Nothing else was done, so nothing was pasted. Fill in secrets \
with fill_secret. If this was not to paste, do it again.";
        Err(Error::new(ErrorKind::Denied, text))
    }

    fn pid_of(&self, window: WindowId) -> Option<u32> {
        self.system.windows().ok()?.into_iter().find(|other| other.id == window).map(|window| window.pid)
    }

    fn covers_of(&self, pid: Option<u32>) -> Vec<Cover> {
        lock(&self.covers).iter().filter(|cover| cover.is_of(pid)).cloned().collect()
    }

    /// The filled fields that are there now in the app of this window, or in all apps.
    fn filled(&self, window: Option<WindowId>) -> Result<Vec<Filled>> {
        let pid = window.and_then(|window| self.pid_of(window));
        let look = |cover: Cover| {
            let Some(element) = cover.element else { return Ok(None) };
            match self.system.path(element) {
                Ok(path) => Ok(Some(Filled {
                    hides: path.first().is_some_and(|field| field.states.password),
                    on_page: cover.on_page || page_of(cover.window, &path).is_some(),
                    page: page_of(cover.window, &path),
                })),
                Err(e) if is_gone(&e) => {
                    self.lose(element);
                    Ok(None)
                }
                Err(e) => Err(nothing_done(e)),
            }
        };
        let look_at_all = || self.covers_of(pid).into_iter().map(look).collect::<Result<Vec<_>>>();
        let mut found = look_at_all()?;
        if found.iter().any(Option::is_none) {
            for other in self.system.windows().map_err(nothing_done)? {
                let is_near = |cover: &Cover| cover.window == other.id || window.is_none_or(|window| window == other.id);
                if self.covers_of(pid).iter().any(is_near) && self.search(&other).is_none() {
                    let text = "A secret was filled in in this app, and the app does not tell now whether it is still there. Nothing was done. \
Try again.";
                    return Err(Error::new(ErrorKind::Failed, text));
                }
            }
            found = look_at_all()?;
        }
        Ok(found.into_iter().flatten().collect())
    }

    /// Whether a filled field shows what is in it, read anew. The text fields of Windows go on calling themselves password
    /// fields to those who knew them as such.
    fn is_shown(&self, window: Option<WindowId>) -> Result<bool> {
        let covers = self.located(window);
        let windows: HashSet<_> = covers.iter().filter(|cover| cover.element.is_some()).map(|cover| cover.window).collect();
        for window in windows {
            let all = match self.system.read(Root::Window(window), Scope::Interactive) {
                Err(e) if is_gone(&e) => continue,
                all => all.map_err(nothing_done)?,
            };
            self.system.forget(&all.iter().map(|element| element.id).collect::<Vec<_>>());
            let shows = |element: &Element| takes_text(element) && !element.states.password;
            let holds = |element: &Element| self.holds(&element.value);
            if all.iter().any(|element| shows(element) && covers.iter().any(|cover| cover.is_there(element, holds))) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Whether a video of one of them may show the other, as it does with a dialog.
    fn belong_together(&self, one: WindowId, other: WindowId) -> Result<bool> {
        if one == other {
            return Ok(true);
        }
        let all = self.system.windows()?;
        let program = |id| all.iter().find(|window| window.id == id).map(|window| window.pid);
        Ok(program(one).zip(program(other)).is_none_or(|(one, other)| one == other))
    }

    /// The text without what was filled in.
    pub fn hide(&self, text: String) -> String {
        let marks = lock(&self.marks);
        let found = if marks.all.is_empty() { Vec::new() } else { marks.find(&text) };
        if found.is_empty() {
            return text;
        }
        let mut shown = String::with_capacity(text.len());
        let mut from = 0;
        for (start, end) in found {
            shown += &text[from..start];
            shown += HIDDEN;
            from = end;
        }
        shown + &text[from..]
    }

    fn holds(&self, text: &str) -> bool {
        !lock(&self.marks).find(text).is_empty()
    }

    fn hide_in(&self, element: Element, covers: &[Cover]) -> Element {
        let is_covered = covers.iter().any(|cover| cover.hides(&element));
        // These are named after what they are for, and not after what is in them.
        let is_label = is_text(&element) && element.role != Role::Text
            || matches!(element.role, Role::Button | Role::Link | Role::CheckBox | Role::RadioButton);
        let is_text = is_text(&element);
        let Element { name, value, native_id, .. } = element;
        let name = if is_covered && !is_label && !name.is_empty() { HIDDEN.into() } else { self.hide(name) };
        let value = if is_covered && (is_text || !value.is_empty()) { HIDDEN.into() } else { self.hide(value) };
        Element { name, value, native_id: self.hide(native_id), ..element }
    }

    /// What is read, without what is in a filled field now. Letters may have been taken away there, and then the rest of it
    /// is no longer recognised.
    fn hide_in_all(&self, window: Option<WindowId>, read: impl FnOnce() -> Result<Vec<Element>>) -> Result<Vec<Element>> {
        // Things may move while it is read, so both places count.
        let mut covers = self.located(window);
        let elements = read()?;
        covers.extend(self.located(window));
        if covers.is_empty() && lock(&self.marks).all.is_empty() {
            return Ok(elements);
        }
        Ok(elements.into_iter().map(|element| self.hide_in(element, &covers)).collect())
    }

    fn window_of(&self, root: Root) -> Option<WindowId> {
        match root {
            Root::Window(window) => Some(window),
            Root::Element(element) => self.origin(element),
        }
    }

    /// Whether a filled field is in the app of this window now, or could be.
    fn may_be_filled(&self, window: Option<WindowId>) -> bool {
        if lock(&self.covers).is_empty() {
            return false;
        }
        self.filled(window).map_or(true, |filled| !filled.is_empty())
    }

    /// The window an element was read in. An element from before the first secret has none.
    fn origin(&self, element: ElementId) -> Option<WindowId> {
        lock(&self.origins).get(&element).copied()
    }

    /// The filled fields in the app of this window, or in all apps, with where they are now.
    fn located(&self, window: Option<WindowId>) -> Vec<Cover> {
        if lock(&self.covers).is_empty() {
            return Vec::new();
        }
        let pid = window.and_then(|window| self.pid_of(window));
        for element in self.covers_of(pid).into_iter().filter_map(|cover| cover.element) {
            match self.system.locate(element) {
                Ok(place) => self.change(element, |cover| cover.place = place),
                Err(e) if is_gone(&e) => self.lose(element),
                Err(_) => {}
            }
        }
        self.covers_of(pid)
    }

    /// Reading a picture can part a word, so the whole line is looked at.
    fn hide_in_line(&self, line: &mut [Word]) {
        let (mut text, mut places) = (String::new(), Vec::new());
        for word in &*line {
            let start = text.len();
            text += &word.text;
            places.push((start, text.len()));
            text.push(' ');
        }
        let found = lock(&self.marks).find(&text);
        for (word, (start, end)) in line.iter_mut().zip(places) {
            if found.iter().any(|(from, to)| start < *to && *from < end) {
                word.text = HIDDEN.into();
            }
        }
    }

    /// Where the filled fields of a program are now, or of all programs. These are the windows of it that matter. One that
    /// does not answer counts as a whole. Only with `search`, fields that are gone are looked for, and copies of them.
    fn covered(&self, pid: Option<u32>, windows: &[Window], search: bool) -> Vec<Rect> {
        let mut places = Vec::new();
        for cover in self.covers_of(pid) {
            let Some(element) = cover.element else { continue };
            match self.system.locate(element) {
                Ok(place) => {
                    places.push(place);
                    self.change(element, |cover| cover.place = place);
                }
                Err(e) if is_gone(&e) => self.lose(element),
                Err(_) => places.extend(windows.iter().filter(|window| cover.is_of(Some(window.pid))).map(|window| window.bounds)),
            }
        }
        if search {
            places.extend(windows.iter().flat_map(|window| self.search(window).unwrap_or_else(|| vec![window.bounds])));
        }
        places
    }

    /// Looks in a window for everything that shows what was filled in, and for fields that are no longer the elements they
    /// were. `None` when the window does not tell what is in it.
    fn search(&self, window: &Window) -> Option<Vec<Rect>> {
        let pid = Some(window.pid);
        if self.covers_of(pid).is_empty() {
            return Some(Vec::new());
        }
        let all = match self.system.read(Root::Window(window.id), Scope::Interactive) {
            Ok(all) => all,
            Err(e) if is_gone(&e) => Vec::new(),
            Err(_) => return None,
        };
        let (mut places, mut unused, mut is_changed) = (Vec::new(), Vec::new(), false);
        for element in all {
            let shows = self.holds(&element.value) || self.holds(&element.name);
            let mut covers = lock(&self.covers);
            if shows || covers.iter().any(|cover| cover.is_of(pid) && cover.is_it(&element)) {
                places.push(element.bounds);
                let is_lost = |cover: &&mut Cover| {
                    cover.element.is_none() && cover.is_of(pid) && (cover.is_it(&element) || shows && takes_text(&element))
                };
                if let Some(cover) = covers.iter_mut().find(is_lost) {
                    let Element { id, native_id, bounds, .. } = element;
                    let (pid, on_page) = (cover.pid, cover.on_page);
                    let (window, element) = (window.id, Some(id));
                    *cover = Cover { pid, window, on_page, element, native_id, place: bounds, let_go: true, is_old: false };
                    is_changed = true;
                    continue;
                }
            }
            unused.push(element.id);
        }
        self.system.forget(&unused);
        if is_changed {
            self.write_down();
        }
        Some(places)
    }

    fn change(&self, element: ElementId, change: impl FnOnce(&mut Cover)) {
        if let Some(cover) = lock(&self.covers).iter_mut().find(|cover| cover.element == Some(element)) {
            change(cover);
        }
    }

    /// The field is no longer this element. It is still known, for when it comes back.
    fn lose(&self, element: ElementId) {
        let mut let_go = false;
        self.change(element, |cover| (cover.element, let_go) = (None, cover.let_go));
        if let_go {
            self.system.forget(&[element]);
        }
    }
}

impl Screen for Guard {
    fn displays(&self) -> Result<Vec<Display>> {
        self.system.displays()
    }
    fn windows(&self) -> Result<Vec<Window>> {
        let windows = self.system.windows()?;
        Ok(windows.into_iter().map(|window| Window { title: self.hide(window.title), ..window }).collect())
    }
    fn window_at(&self, at: Point) -> Result<Option<WindowId>> {
        self.system.window_at(at)
    }
    fn foreground(&self) -> Result<Option<WindowId>> {
        self.system.foreground()
    }
    fn is_own(&self, window: WindowId) -> bool {
        self.system.is_own(window)
    }
    fn focus_window(&self, window: WindowId) -> Result<()> {
        self.system.focus_window(window)
    }
    fn change_window(&self, window: WindowId, change: WindowChange) -> Result<()> {
        self.system.change_window(window, change)
    }
    fn capture(&self, area: Rect) -> Result<Image> {
        if lock(&self.covers).is_empty() {
            return self.system.capture(area);
        }
        let seen = |window: &Window| !window.minimized && !window.bounds.intersect(&area).is_empty();
        let covered = |search| -> Result<_> {
            let windows: Vec<_> = self.system.windows()?.into_iter().filter(seen).collect();
            Ok(self.covered(None, &windows, search))
        };
        // Things may move while the picture is taken, so both places count.
        let mut places = covered(false)?;
        let mut image = self.system.capture(area)?;
        places.extend(covered(true)?);
        cover(&mut image, area, places.into_iter());
        Ok(image)
    }
    fn capture_window(&self, window: WindowId) -> Result<Image> {
        if lock(&self.covers).is_empty() {
            return self.system.capture_window(window);
        }
        let covered = |search| {
            let this: Vec<_> = self.system.windows()?.into_iter().filter(|other| other.id == window).collect();
            let places = self.covered(this.first().map(|window| window.pid), &this, search);
            match this.first() {
                Some(window) => Ok((window.bounds, places)),
                None if places.is_empty() => Ok((Rect::default(), places)),
                None => {
                    let text = "A secret is filled in, and where this window is could not be found. No picture was taken. Try again.";
                    Err(Error::new(ErrorKind::Failed, text))
                }
            }
        };
        let before = covered(false)?;
        let mut image = self.system.capture_window(window)?;
        for (area, places) in [before, covered(true)?] {
            cover(&mut image, area, places.into_iter());
        }
        Ok(image)
    }
}

impl Input for Guard {
    fn pointer(&self) -> Result<Point> {
        self.system.pointer()
    }
    fn move_pointer(&self, to: Point) -> Result<()> {
        self.system.move_pointer(to)
    }
    fn mouse(&self, button: MouseButton, press: Press) -> Result<()> {
        self.system.mouse(button, press)
    }
    fn wheel(&self, vertical: i32, horizontal: i32) -> Result<()> {
        self.system.wheel(vertical, horizontal)
    }
    fn key(&self, key: Key, press: Press) -> Result<()> {
        self.system.key(key, press)
    }
    fn character(&self, character: char) -> Result<()> {
        self.system.character(character)
    }
    fn person_seen(&self) -> Result<Option<Duration>> {
        let taken = lock(&self.taken).map(|taken| taken.elapsed());
        Ok(self.system.person_seen()?.into_iter().chain(taken).min())
    }
    fn notice_person(&self) {
        *lock(&self.taken) = Some(Instant::now());
    }
}

impl Elements for Guard {
    fn read(&self, root: Root, scope: Scope) -> Result<Vec<Element>> {
        let window = self.window_of(root);
        let elements = self.hide_in_all(window, || self.system.read(root, scope))?;
        if let Some(window) = window.filter(|_| !lock(&self.covers).is_empty()) {
            lock(&self.origins).extend(elements.iter().map(|element| (element.id, window)));
        }
        Ok(elements)
    }
    fn is_at(&self, element: ElementId, at: Point) -> Result<bool> {
        self.system.is_at(element, at)
    }
    fn locate(&self, element: ElementId) -> Result<Rect> {
        self.system.locate(element)
    }
    fn act(&self, element: ElementId, action: &ElementAction) -> Result<()> {
        self.system.act(element, action)
    }
    fn press(&self, element: ElementId) -> Result<bool> {
        self.system.press(element)
    }
    /// The text of a page tells what is in its fields too, and what became of a secret there may not be recognised. So with a
    /// filled field there is no text as one piece: whoever reads the elements instead gets them without what is in it.
    fn text(&self, root: Root, most: usize) -> Result<Option<Writing>> {
        let window = self.window_of(root);
        if self.may_be_filled(window) {
            return Ok(None);
        }
        let Some(Writing { text, is_cut }) = self.system.text(root, most + TAIL)? else { return Ok(None) };
        // It may have been filled in while the text was read.
        if self.may_be_filled(window) {
            return Ok(None);
        }
        let text = self.hide(text);
        let count = text.chars().count();
        let sure = if is_cut { count.saturating_sub(TAIL) } else { count };
        Ok(Some(Writing { text: text.chars().take(sure.min(most)).collect(), is_cut: is_cut || count > most }))
    }
    fn focused(&self) -> Result<Option<Element>> {
        let window = self.system.foreground().ok().flatten();
        Ok(self.hide_in_all(window, || Ok(self.system.focused()?.into_iter().collect()))?.pop())
    }
    fn path(&self, element: ElementId) -> Result<Vec<Element>> {
        self.hide_in_all(self.origin(element), || self.system.path(element))
    }
    fn path_at(&self, at: Point) -> Result<Vec<Element>> {
        self.hide_in_all(self.system.window_at(at).ok().flatten(), || self.system.path_at(at))
    }
    /// A covered field is still needed here. It is let go once it is gone.
    fn forget(&self, elements: &[ElementId]) {
        let is_covered = |element: &&ElementId| {
            let mut found = false;
            self.change(**element, |cover| (cover.let_go, found) = (true, true));
            found
        };
        let (_, unused): (Vec<_>, Vec<_>) = elements.iter().partition(is_covered);
        lock(&self.origins).retain(|element, _| !unused.contains(element));
        if !unused.is_empty() {
            self.system.forget(&unused);
        }
    }
}

impl Clipboard for Guard {
    fn clipboard_text(&self) -> Result<Option<String>> {
        Ok(self.system.clipboard_text()?.map(|text| self.hide(text)))
    }
    fn set_clipboard_text(&self, text: &str) -> Result<()> {
        self.system.set_clipboard_text(text)
    }
    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()> {
        self.system.set_clipboard_files(files)
    }
    fn clear_clipboard(&self) -> Result<()> {
        self.system.clear_clipboard()
    }
}

impl Apps for Guard {
    fn launch(&self, launch: &Launch) -> Result<Option<u32>> {
        self.system.launch(launch)
    }
    fn started(&self, pid: u32) -> Option<u64> {
        self.system.started(pid)
    }
}

impl Recorder for Guard {
    fn local_time(&self) -> [u16; 6] {
        self.system.local_time()
    }
    fn record<'a>(&'a self, film: &Film, audience: Arc<dyn Audience>) -> Result<Box<dyn Recording + 'a>> {
        lock(&self.films).push(film.window);
        let filming = Filming { guard: self, window: film.window };
        if !lock(&self.covers).is_empty() {
            let all = self.system.windows()?;
            let pid = all.iter().find(|window| window.id == film.window).map(|window| window.pid);
            let same: Vec<_> = all.into_iter().filter(|window| pid.is_none_or(|pid| pid == window.pid)).collect();
            if !self.covered(pid, &same, true).is_empty() {
                let text = "A secret was filled in here, and its field is still there. A video would show it, so nothing was recorded. Try \
again when that form is gone.";
                return Err(Error::new(ErrorKind::Denied, text));
            }
        }
        Ok(Box::new(Filmed { recording: self.system.record(film, audience)?, _filming: filming }))
    }
}

impl Recording for Filmed<'_> {
    fn size(&self) -> (u32, u32) {
        self.recording.size()
    }
    fn picture(&mut self) -> Result<View> {
        self.recording.picture()
    }
    fn repeat(&mut self) -> Result<()> {
        self.recording.repeat()
    }
    fn finish(self: Box<Self>) -> Result<()> {
        self.recording.finish()
    }
}

impl Files for Guard {
    fn user_folder(&self, folder: UserFolder) -> io::Result<Option<PathBuf>> {
        self.system.user_folder(folder)
    }
    fn startup_folders(&self) -> io::Result<Vec<PathBuf>> {
        self.system.startup_folders()
    }
    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        self.system.file_id(path)
    }
    fn free_space(&self, folder: &Path) -> io::Result<u64> {
        self.system.free_space(folder)
    }
    fn copy_file(&self, from: &Path, source: FileId, to: &Path, go_on: &mut dyn FnMut() -> bool) -> io::Result<()> {
        self.system.copy_file(from, source, to, go_on)
    }
    fn rename_file(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        self.system.rename_file(from, to, replace)
    }
}

impl Reader for Guard {
    fn read_picture(&self, picture: &Image) -> Result<Vec<Vec<Word>>> {
        let mut lines = self.system.read_picture(picture)?;
        lines.iter_mut().for_each(|line| self.hide_in_line(line));
        Ok(lines)
    }
}

impl Fields for Guard {
    fn field(&self, window: WindowId, element: ElementId) -> Result<Field> {
        self.system.field(window, element).map(|field| Field { element: self.hide_in(field.element, &[]), ..field })
    }
    fn fill(&self, element: ElementId, value: &str) -> Result<Option<bool>> {
        self.system.fill(element, value)
    }
}

impl Seal for Guard {
    fn seal(&self, text: &str) -> Result<Vec<u8>> {
        self.system.seal(text)
    }
    fn open(&self, sealed: &[u8]) -> Option<String> {
        self.system.open(sealed)
    }
    fn user(&self) -> Result<String> {
        self.system.user()
    }
    fn number(&self, name: &str) -> Option<String> {
        self.system.number(name)
    }
    fn set_number(&self, name: &str, number: Option<&str>) -> Result<()> {
        self.system.set_number(name, number)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{Fake, element, rect, window};

    fn guard(values: &[&str]) -> Guard {
        with(Fake::default(), values).0
    }

    fn with(fake: Fake, values: &[&str]) -> (Guard, Arc<Fake>) {
        let fake = Arc::new(fake);
        let guard = Guard::new(fake.clone());
        values.iter().for_each(|value| guard.hide_from_now_on(value).unwrap());
        (guard, fake)
    }

    #[test]
    fn what_is_too_short_to_be_hidden_is_told_in_numbers() {
        assert_eq!(TOO_SHORT, format!("it has fewer than {SHORTEST} characters, or only digits and fewer than {LONG}"));
        for (value, fits) in
            [("abc", false), ("a b c", false), ("abcde", false), ("abcdef", true), ("1234567", false), ("12345678", true), ("12345a", true)]
        {
            assert_eq!(can_be_hidden(value), fits, "{value}");
        }
    }

    #[test]
    fn a_filled_text_is_hidden_wherever_it_stands() {
        let guard = guard(&["Tr0ub4dor&3", "me@example.com"]);
        for (text, shown) in [
            ("", ""),
            ("Tr0ub4dor&3", "[secret]"),
            ("is Tr0ub4dor&3, ok? Tr0ub4dor&3", "is [secret], ok? [secret]"),
            ("Tr0ub4dor&3Tr0ub4dor&3", "[secret][secret]"),
            ("é Tr0ub4dor&3 é", "é [secret] é"),
            ("tr0ub4DOR&3", "[secret]"),
            ("from me@example.com: Tr0ub4dor&3", "from [secret]: [secret]"),
            ("Tr0ub4dor&2 and us@example.com", "Tr0ub4dor&2 and us@example.com"),
        ] {
            assert_eq!(guard.hide(text.into()), shown, "{text}");
        }
    }

    #[test]
    fn other_ways_to_write_it_are_hidden_too() {
        let guard = guard(&["a\"b\\c/dé f&g"]);
        for text in [
            "a\"b\\c/dé f&g",
            r#"a\"b\\c/dé f&g"#,
            r#"a\"b\\c\/dé f&g"#,
            "a%22b%5Cc%2Fd%C3%A9%20f%26g",
            "a%22b%5cc%2fd%c3%a9+f%26g",
            "a\"b\\c/dé\n f&g",
            "a \"b\\c /déf&g",
            // Read from a picture.
            "A\"B\\C/DÉ F&G",
            r"a\u0022b\u005cc\u002Fd\u00e9 f\u0026g",
            "a%2522b%255Cc%252Fd%25C3%25A9%2520f%2526g",
            "a&quot;b\\c/d&#233;&nbsp;f&amp;g",
            "a&#34;b&#x5C;c/d&#xe9; f&#38;g",
            "a\"b\u{200b}\\c/d\u{2060}é f&\u{feff}g",
        ] {
            assert_eq!(guard.hide(format!("x={text};")), "x=[secret];", "{text}");
        }
        assert_eq!(guard.hide("100% + 5 %zz %C3".into()), "100% + 5 %zz %C3");
        assert_eq!(guard.hide(r"C:\new \".into()), r"C:\new \");
        for text in [
            "&",
            "&;",
            "&amp",
            "&#;",
            "&#x;",
            "&#xd800;",
            "&#99999999999;",
            "\\u",
            "\\u12",
            "\\ud83d\\u0041",
            "%25",
            "%25%2",
            "%é",
            "\\ué&é;",
        ] {
            assert_eq!(guard.hide(text.into()), text);
        }
        assert_eq!(self::guard(&["key🔑🔑🔑"]).hide(r"key\uD83D\uDD11🔑\ud83d\udd11!".into()), "[secret]!");
    }

    #[test]
    fn a_text_is_never_cut_in_the_middle_of_what_is_hidden() {
        let (guard, fake) = with(Fake::default(), &["Tr0ub4dor&3"]);
        fake.change(|d| {
            d.windows = vec![window(1, "browser.exe", "Browser", rect(0, 0, 400, 300))];
            d.elements = vec![(WindowId(1), element(7, Role::Document, "Page", rect(0, 0, 400, 300)))];
        });
        let read = |text: &str, most: usize| {
            fake.change(|d| d.texts = vec![(ElementId(7), text.into())]);
            guard.text(Root::Element(ElementId(7)), most).unwrap().unwrap()
        };
        assert_eq!(read("is Tr0ub4dor&3 ok", 99), Writing { text: "is [secret] ok".into(), is_cut: false });
        // What is asked for ends inside it, and so does what the app gives.
        assert_eq!(read("is Tr0ub4dor&3 ok", 7), Writing { text: "is [sec".into(), is_cut: true });
        for most in [30, 5_000] {
            for before in most + TAIL - 12..most + TAIL + 2 {
                let Writing { text, is_cut } = read(&("a ".repeat(before / 2) + "Tr0ub4dor&3 ok"), most);
                assert!(is_cut && text.len() >= most - 12 && !text.contains('T'), "{before}: {}", &text[text.len() - 20..]);
            }
        }
    }

    #[test]
    fn letters_that_look_alike_in_a_picture_count_as_the_same() {
        assert_eq!(guard(&["Il1O0secret"]).hide("11ioosecret".into()), "[secret]");
    }

    #[test]
    fn a_short_one_only_counts_as_it_is_written_and_a_very_short_one_not_at_all() {
        let short = guard(&["1234e6"]);
        assert_eq!(short.hide("PIN 1234e6, at 1234 e6 or 1234,e6".into()), "PIN [secret], at 1234 e6 or 1234,e6");
        assert_eq!(guard(&["a  b c d e f"]).hide("a  b c d e f; a b c d e f".into()), "[secret]; a b c d e f");
    }

    #[test]
    fn what_can_be_guessed_from_one_answer_is_refused() {
        for value in ["12e", "1234e", "1 2 e 4 5  ", "1\u{200b}2\u{200b}e", "1234", "482915", "4829 153", "٤٨٢٩١٥"] {
            let error = guard(&[]).hide_from_now_on(value).unwrap_err();
            assert!(error.message.contains("too short") && !error.message.contains(value), "{error}");
        }
        for value in ["48291536", "482-915", "a482915"] {
            assert_eq!(guard(&[value]).hide(format!("is {value}")), "is [secret]");
        }
    }

    #[test]
    fn a_text_is_not_kept() {
        let guard = guard(&["Tr0ub4dor&3", "Tr0ub4dor&3"]);
        assert_eq!(lock(&guard.marks).all.len(), 1);
        assert_ne!(lock(&guard.marks).base, lock(&Guard::new(guard.system.clone()).marks).base);
    }

    /// A page chooses the text, and nobody else can do anything meanwhile. With 32 times the text, looking at the rest of it
    /// for every letter would take about 1000 times as long.
    #[test]
    fn the_time_grows_only_as_much_as_the_text() {
        let guard = guard(&["Tr0ub4dor&3", "another one", "1234e6"]);
        for piece in ["%FF", "%C3%A9", "%25FF", "%F0%9F%94", "\\u0026", "\\", "&", "&#", "&amp;", "+", "Lorem ipsum "] {
            let time = |length: usize| {
                let text = piece.repeat(length / piece.len());
                let started = Instant::now();
                guard.hide(text);
                started.elapsed()
            };
            // The computer may be busy with something else now and then.
            let is_even = |_| time(64_000) < (0..3).map(|_| time(2_000)).max().unwrap() * 160;
            assert!((0..5).any(is_even), "{piece}");
        }
    }

    #[test]
    fn a_word_that_a_picture_parts_is_hidden_as_a_whole() {
        let guard = guard(&["Tr0ub4dor&3"]);
        let word = |text: &str| Word { text: text.into(), bounds: Rect::default() };
        let mut line = ["Your", "Tr0ub", "4dor &", "3", "is", "3"].map(word);
        guard.hide_in_line(&mut line);
        assert_eq!(line.map(|word| word.text), ["Your", "[secret]", "[secret]", "[secret]", "is", "3"]);
    }

    /// A field in the only window, which is filled.
    fn filled() -> (Guard, Arc<Fake>) {
        let fake = Fake::with(|d| {
            d.windows = vec![window(1, "browser.exe", "Sign in", rect(100, 50, 200, 100))];
            let mut field = element(7, Role::TextField, "Password", rect(110, 60, 50, 10));
            (field.states.password, field.value, field.native_id) = (true, "Tr0ub4dor&3".into(), "pass".into());
            d.elements = vec![(WindowId(1), field), (WindowId(1), element(8, Role::Button, "Show", rect(170, 60, 20, 10)))];
            d.frames = vec![9];
        });
        let (guard, fake) = with(fake, &["Tr0ub4dor&3"]);
        let field = fake.change(|d| d.elements[0].1.clone());
        guard.cover_from_now_on(WindowId(1), &field).unwrap();
        (guard, fake)
    }

    struct Nobody;

    impl Audience for Nobody {
        fn happened(&self, _at: Instant, _what: Happening) {}
        fn go_on(&self) -> bool {
            true
        }
        fn leave(&self) {}
    }

    #[test]
    fn a_filled_field_and_a_video_of_its_app_never_go_together() {
        let (guard, fake) = filled();
        let dialog = Window { pid: 1, ..window(2, "browser.exe", "Dialog", rect(0, 0, 200, 200)) };
        fake.change(|d| d.windows.extend([dialog, window(3, "other.exe", "Other", rect(0, 0, 200, 200))]));
        let folder = std::env::temp_dir().join(format!("zerzura-guard-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let film = |id: u64| {
            let file = folder.join(id.to_string());
            let film = Film { window: WindowId(id), file: &file, cursor: false };
            let recording = guard.record(&film, Arc::new(Nobody));
            assert_eq!(file.exists(), recording.is_ok());
            let _ = std::fs::remove_file(&file);
            recording
        };
        for same in [1, 2] {
            let error = film(same).err().unwrap();
            assert!(error.kind == ErrorKind::Denied && error.message.contains("nothing was recorded"), "{error}");
        }
        let other = film(3).unwrap();
        assert!(guard.check_not_filmed(WindowId(1)).is_ok());
        assert!(guard.check_not_filmed(WindowId(3)).is_err());
        other.finish().unwrap();
        assert!(guard.check_not_filmed(WindowId(3)).is_ok());

        // The form is gone together with its window.
        fake.change(|d| d.windows.retain(|window| window.id != WindowId(1)));
        let field = fake.change(|d| std::mem::take(&mut d.elements)[0].1.clone());
        let mut recording = film(2).unwrap();
        assert_eq!((recording.size(), recording.picture().is_ok(), recording.repeat().is_ok()), ((200, 200), true, true));
        for window in [2, 1] {
            let error = guard.cover_from_now_on(WindowId(window), &field).unwrap_err();
            assert!(error.kind == ErrorKind::Denied && error.message.contains("Nothing was filled in"), "{error}");
        }
        drop(recording);
        assert_eq!(guard.cover_from_now_on(WindowId(2), &field), Ok(false));

        // It comes back in another window of the app.
        fake.change(|d| d.elements.push((WindowId(2), Element { id: ElementId(50), ..field })));
        assert!(film(2).is_err());
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// The black places of a picture, as the smallest box around them.
    fn black(image: &Image) -> Option<Rect> {
        let dark = |at: &usize| image.bgrx[at * 4..at * 4 + 4] == [0; 4];
        let places = (0..image.bgrx.len() / 4).filter(dark).map(|at| (at as i32 % image.width as i32, at as i32 / image.width as i32));
        let box_of = places.map(|(x, y)| rect(x, y, 1, 1)).reduce(|a, b| Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })?;
        let area = box_of.width() * box_of.height();
        assert_eq!((0..image.bgrx.len() / 4).filter(dark).count() as i32, area, "one box");
        Some(box_of)
    }

    const SCREEN: Rect = Rect { left: 0, top: 0, right: 400, bottom: 200 };
    const FIELD: Rect = Rect { left: 108, top: 58, right: 162, bottom: 72 };

    #[test]
    fn a_filled_field_is_black_in_pictures() {
        let (guard, fake) = filled();
        assert_eq!(black(&guard.capture(SCREEN).unwrap()), Some(FIELD));
        assert_eq!(black(&guard.capture_window(WindowId(1)).unwrap()), Some(rect(8, 8, 54, 14)));
        assert_eq!(black(&guard.capture(rect(150, 0, 100, 100)).unwrap()), Some(rect(0, 58, 12, 14)), "only a part of it is there");
        assert_eq!(black(&guard.capture(rect(0, 100, 400, 100)).unwrap()), None);
        fake.change(|d| d.windows.push(window(2, "other.exe", "Other", rect(0, 0, 400, 200))));
        assert_eq!(black(&guard.capture_window(WindowId(2)).unwrap()), None, "the picture of another window");
    }

    #[test]
    fn a_field_that_moves_during_the_picture_is_black_in_both_places() {
        let (guard, fake) = filled();
        fake.change(|d| d.locations = vec![rect(110, 60, 50, 10), rect(110, 74, 50, 10)]);
        assert_eq!(black(&guard.capture(SCREEN).unwrap()), Some(rect(108, 58, 54, 28)));
    }

    #[test]
    fn a_field_that_is_drawn_anew_stays_covered() {
        let (guard, fake) = filled();
        let becomes = |id: u64, password: bool, native_id: &str, place: Rect| {
            fake.change(|d| {
                let field = &mut d.elements[0].1;
                (field.id, field.states.password, field.native_id, field.bounds) = (ElementId(id), password, native_id.into(), place);
            });
            black(&guard.capture(SCREEN).unwrap())
        };
        assert_eq!(becomes(20, false, "other", rect(210, 60, 50, 10)), Some(rect(208, 58, 54, 14)), "shown as text");
        assert_eq!(becomes(21, true, "other", rect(210, 90, 50, 10)), Some(rect(208, 88, 54, 14)), "the same id");
        assert_eq!(becomes(22, true, "", rect(220, 90, 50, 10)), Some(rect(218, 88, 54, 14)), "the same place");
        assert_eq!(fake.change(|d| std::mem::take(&mut d.forgotten)).iter().filter(|id| id.0 > 19).count(), 2, "20 and 21 are let go");
        assert_eq!(becomes(23, true, "else", rect(110, 60, 50, 10)), None, "another field");
    }

    #[test]
    fn a_field_that_comes_back_is_covered_however_long_it_was_gone() {
        let (guard, fake) = filled();
        let (window, field) = fake.change(|d| d.elements.remove(0));
        for id in 30..33 {
            // Another page is shown.
            for _ in 0..3 {
                assert_eq!(black(&guard.capture(SCREEN).unwrap()), None);
                assert_eq!(black(&guard.capture_window(WindowId(1)).unwrap()), None);
            }
            let mut again = field.clone();
            (again.id, again.states.password) = (ElementId(id), false);
            fake.change(|d| d.elements.push((window, again)));
            assert_eq!(black(&guard.capture(SCREEN).unwrap()), Some(FIELD));
            fake.change(|d| d.elements.pop());
        }
        guard.capture(SCREEN).unwrap();
        assert_eq!(lock(&guard.covers).len(), 1);
        let forgotten = fake.change(|d| std::mem::take(&mut d.forgotten));
        assert!((30..33).all(|id| forgotten.contains(&ElementId(id))), "{forgotten:?}");
    }

    #[test]
    fn a_field_is_covered_in_every_window_of_its_app() {
        let (guard, fake) = filled();
        // The tab is dragged out into a window of its own, and the element stays the same.
        let own = Window { pid: 1, ..window(2, "browser.exe", "Sign in", rect(100, 50, 200, 100)) };
        fake.change(|d| {
            d.windows.extend([own, window(3, "other.exe", "Other", rect(100, 50, 200, 100))]);
            d.elements[0].0 = WindowId(2);
        });
        assert_eq!(black(&guard.capture_window(WindowId(2)).unwrap()), Some(rect(8, 8, 54, 14)));
        assert_eq!(black(&guard.capture_window(WindowId(3)).unwrap()), None);
        // It is another element there.
        fake.change(|d| d.elements[0].1.id = ElementId(30));
        assert_eq!(black(&guard.capture_window(WindowId(2)).unwrap()), Some(rect(8, 8, 54, 14)));
        // A copy of what is in it, in a window that never had a filled field.
        fake.change(|d| {
            let mut copy = element(31, Role::TextField, "Again", rect(120, 100, 50, 10));
            copy.value = "Tr0ub4dor&3".into();
            d.elements.push((WindowId(1), copy));
            d.elements.remove(0);
        });
        assert_eq!(black(&guard.capture_window(WindowId(1)).unwrap()), Some(rect(18, 48, 54, 14)));
    }

    #[test]
    fn a_window_that_does_not_answer_is_covered_as_a_whole() {
        let (guard, fake) = filled();
        fake.change(|d| {
            d.elements[0].1.id = ElementId(40);
            d.unreadable = true;
        });
        assert_eq!(black(&guard.capture(SCREEN).unwrap()), Some(rect(98, 48, 204, 104)));
        assert_eq!(black(&guard.capture_window(WindowId(1)).unwrap()), Some(rect(0, 0, 200, 100)));
        assert!(guard.check_deed(Some(WindowId(1)), Deed::Type("a"), Goal::Focus).unwrap_err().message.contains("does not tell"));
        fake.change(|d| d.windows.clear());
        assert_eq!(black(&guard.capture(SCREEN).unwrap()), None);
    }

    #[test]
    fn a_covered_field_is_kept_until_it_is_gone() {
        let (guard, fake) = filled();
        guard.forget(&[ElementId(7), ElementId(8)]);
        assert_eq!(fake.change(|d| d.forgotten.clone()), [ElementId(8)]);
        fake.change(|d| d.windows.clear());
        fake.change(|d| d.elements.clear());
        guard.capture(SCREEN).unwrap();
        assert_eq!(fake.change(|d| d.forgotten.clone()), [ElementId(8), ElementId(7)]);
    }

    /// All that is told about these elements, in each way to read them.
    fn told(guard: &Guard, fake: &Fake) -> String {
        let mut all = guard.read(Root::Window(WindowId(1)), Scope::Interactive).unwrap();
        let known = fake.change(|d| d.elements.iter().map(|(_, element)| element.clone()).collect::<Vec<_>>());
        for element in known {
            all.extend(guard.path(element.id).unwrap());
            all.extend(guard.path_at(element.bounds.center()).unwrap());
            all.extend(guard.read(Root::Element(element.id), Scope::Interactive).unwrap());
        }
        all.extend(guard.focused().unwrap());
        all.iter().map(|element| format!("{:?} {} = {}\n", element.role, element.name, element.value)).collect()
    }

    #[test]
    fn a_filled_field_tells_nothing_whatever_is_in_it_now() {
        let (guard, fake) = filled();
        fake.change(|d| {
            let page = &mut element(9, Role::Document, "Sign in", rect(100, 50, 200, 100));
            page.value = "https://example.com/".into();
            d.elements.insert(0, (WindowId(1), page.clone()));
            d.elements.push((WindowId(1), element(10, Role::Text, "Tr0ub4", rect(112, 62, 30, 6))));
            d.elements.push((WindowId(1), element(11, Role::Button, "Hide", rect(150, 61, 8, 8))));
            d.elements.push((WindowId(1), element(12, Role::Text, "Tr0ub4 is next to it", rect(110, 80, 50, 10))));
        });
        // Shown, and without its last letter.
        let field = |d: &mut crate::fake::Desktop| d.elements.iter().position(|(_, e)| e.role == Role::TextField).unwrap();
        for (value, place) in [("Tr0ub4dor&", rect(110, 60, 50, 10)), ("T", rect(110, 60, 50, 10)), ("", rect(110, 60, 50, 10))] {
            fake.change(|d| {
                let at = field(d);
                let field = &mut d.elements[at].1;
                (field.states.password, field.states.focused, field.value, field.bounds) = (false, true, value.into(), place);
            });
            let told = told(&guard, &fake);
            assert!(told.contains("TextField Password = [secret]") && told.contains("Text [secret] ="), "{told}");
            assert!(!told.contains("Tr0ub4dor") && !told.contains("Text Tr0ub4 ="), "{told}");
            for other in ["Document Sign in = https://example.com/", "Button Hide =", "Button Show =", "Text Tr0ub4 is next to it ="] {
                assert!(told.contains(other), "{other}: {told}");
            }
        }
        // The page moves, and then draws it anew.
        for id in [7, 70] {
            fake.change(|d| {
                let at = field(d);
                let field = &mut d.elements[at].1;
                (field.id, field.value, field.bounds) = (ElementId(id), "Tr0ub4".into(), rect(110, 100, 50, 10));
            });
            let told = told(&guard, &fake);
            assert!(told.contains("TextField Password = [secret]") && !told.contains("= Tr0ub4"), "{told}");
        }
    }

    #[test]
    fn what_lies_at_the_same_place_in_another_app_is_told() {
        let (guard, fake) = filled();
        fake.change(|d| {
            d.windows.push(window(2, "other.exe", "Other", rect(100, 50, 200, 100)));
            d.elements.push((WindowId(2), element(20, Role::Text, "Hello", rect(110, 60, 50, 10))));
        });
        let read = |root| guard.read(root, Scope::Everything).unwrap().pop().unwrap().name;
        assert_eq!(read(Root::Window(WindowId(2))), "Hello");
        assert_eq!(guard.path(ElementId(20)).unwrap()[0].name, "Hello");
        guard.forget(&[ElementId(20)]);
        assert!(lock(&guard.origins).is_empty());
    }

    fn keys(names: &str) -> Vec<Key> {
        names.parse::<crate::hand::Combo>().unwrap().0
    }

    #[test]
    fn a_secret_that_is_shown_can_only_be_clicked() {
        let (guard, fake) = filled();
        let other = Window { pid: 1, ..window(2, "browser.exe", "Other tab", rect(0, 0, 90, 40)) };
        fake.change(|d| d.windows.extend([other, window(3, "other.exe", "Other", rect(0, 0, 9, 9))]));
        let check = |window: u64| {
            let keys = keys("backspace");
            let deeds = [Deed::Type("a"), Deed::Press(&keys), Deed::Drag, Deed::Click(MouseButton::Right)];
            let refused = deeds.map(|deed| guard.check_deed(Some(WindowId(window)), deed, Goal::Focus).err());
            guard.check_deed(Some(WindowId(window)), Deed::Click(MouseButton::Left), Goal::Focus).unwrap();
            assert!(refused.iter().all(|e| e.is_some() == refused[0].is_some()));
            refused.into_iter().next().unwrap().map_or_else(String::new, |e| e.message)
        };
        assert_eq!([1, 2, 3].map(check), ["", "", ""]);
        for id in [7, 71] {
            // The page shows it, with the same element or with another one.
            fake.change(|d| (d.elements[0].1.id, d.elements[0].1.states.password) = (ElementId(id), false));
            assert!(check(1).contains("Hide it again first") && check(2).contains("Hide it again first") && check(3).is_empty());
            assert!(guard.check_deed(None, Deed::Drag, Goal::Focus).is_err(), "nobody knows where");
        }
        fake.change(|d| d.elements[0].1.states.password = true);
        assert_eq!(check(1), "");
        fake.change(|d| (d.elements[0].1.states.password, d.elements[0].1.native_id) = (false, "comment".into()));
        fake.change(|d| (d.elements[0].1.id, d.elements[0].1.value) = (ElementId(72), "Hello".into()));
        assert_eq!(check(1), "", "another page");
    }

    #[test]
    fn a_field_that_still_calls_itself_a_password_field_is_looked_at_anew() {
        let (guard, fake) = filled();
        let mut near = element(9, Role::TextField, "User", rect(110, 75, 50, 10));
        (near.value, near.native_id) = ("Tr0ub4dor&3".into(), "user".into());
        let mut around = element(10, Role::Document, "", rect(100, 50, 200, 100));
        around.value = "https://example.com/".into();
        fake.change(|d| {
            d.always_passwords = vec![ElementId(7)];
            d.elements[0].1.states.focused = true;
            d.elements.extend([(WindowId(1), near), (WindowId(1), around)]);
        });
        let press = || guard.check_deed(Some(WindowId(1)), Deed::Press(&keys("backspace")), Goal::Focus).map_err(|e| e.message);
        assert_eq!(press(), Ok(()), "what else is there does not count");
        for (native_id, value) in [("pass", "Tr0ub4dor&3"), ("pass", "Tr0ub4dor"), ("", "Tr0ub4dor"), ("shown", "Tr0ub4dor&3")] {
            fake.change(|d| {
                let field = &mut d.elements[0].1;
                (field.states.password, field.native_id, field.value) = (false, native_id.into(), value.into());
            });
            assert!(press().is_err_and(|e| e.contains("Hide it again first")), "{native_id} {value}");
        }
        fake.change(|d| d.elements[0].1.states.password = true);
        assert_eq!(press(), Ok(()));
    }

    #[test]
    fn only_the_page_of_a_filled_field_can_be_used_in_its_window() {
        let (guard, fake) = filled();
        fake.change(|d| {
            d.elements.push((WindowId(1), element(10, Role::Document, "", rect(100, 60, 200, 80))));
            // Another page in the same window, such as the tools for makers of web pages.
            d.elements.push((WindowId(1), element(11, Role::Document, "", rect(100, 140, 200, 10))));
            d.elements.push((WindowId(1), element(12, Role::Button, "Menu", rect(280, 50, 20, 10))));
            d.elements[0].1.states.focused = true;
            d.windows[0].focused = true;
            d.windows.push(window(2, "other.exe", "Other", rect(400, 50, 200, 100)));
        });
        let may = |window: u64, deed: Deed, goal: Goal| guard.check_deed(Some(WindowId(window)), deed, goal).is_ok();
        let left = Deed::Click(MouseButton::Left);
        let [inside, menu] = [Point { x: 175, y: 65 }, Point { x: 290, y: 55 }].map(Goal::Place);
        assert!(may(1, left, inside) && may(1, left, Goal::Element(ElementId(8))));
        for goal in [menu, Goal::Element(ElementId(12)), Goal::Element(ElementId(11))] {
            assert!(!may(1, left, goal) && !may(1, Deed::Type("a"), goal));
            assert!(may(2, left, goal), "another app");
        }
        // A menu is a window of its own, which no list has.
        assert!(!may(99, left, menu));
        for deed in [Deed::Click(MouseButton::Right), Deed::Click(MouseButton::Middle), Deed::Drag] {
            assert!(!may(1, deed, inside));
        }
        let press = |names: &str| may(1, Deed::Press(&keys(names)), Goal::Focus);
        let good = ["a", "A", "7", "tab", "shift+tab", "enter", "esc", "backspace", "delete", "space", "down", "shift+left", "ctrl+a"];
        let bad = [
            "ctrl+l",
            "alt+d",
            "f6",
            "f10",
            "shift+f10",
            "contextmenu",
            "ctrl+c",
            "ctrl+x",
            "ctrl+v",
            "ctrl+t",
            "ctrl+shift+a",
            "alt+f",
            "alt",
            "f3",
            "ctrl+f",
            "home",
            "win+v",
            "win+r",
            "ctrl+enter",
            "ctrl+p",
            "alt+left",
        ];
        assert_eq!(good.iter().filter(|names| !press(names)).collect::<Vec<_>>(), Vec::<&&str>::new());
        assert_eq!(bad.iter().filter(|names| press(names)).collect::<Vec<_>>(), Vec::<&&str>::new());
        // The focus goes elsewhere, or nobody knows where it is. The page can still be closed.
        for focused in [Some(12), None] {
            fake.change(|d| d.elements.iter_mut().for_each(|(_, e)| e.states.focused = Some(e.id.0) == focused));
            assert!(!press("a") && !press("enter") && !may(1, Deed::Type("script:x"), Goal::Focus));
            assert!(press("ctrl+w") && press("alt+f4"));
        }
        fake.change(|d| d.elements.remove(0));
        assert!(press("ctrl+l") && may(1, left, menu));
    }

    /// The same, with the field on a page that fills the window.
    fn filled_on_a_page() -> (Guard, Arc<Fake>) {
        let (guard, fake) = filled();
        guard.uncover(ElementId(7));
        fake.change(|d| {
            d.elements.push((WindowId(1), element(10, Role::Document, "", rect(100, 60, 200, 80))));
            (d.elements[0].1.states.focused, d.windows[0].focused) = (true, true);
        });
        let field = fake.change(|d| d.elements[0].1.clone());
        guard.cover_from_now_on(WindowId(1), &field).unwrap();
        (guard, fake)
    }

    #[test]
    fn a_page_that_can_no_longer_be_told_is_closed() {
        let (guard, fake) = filled_on_a_page();
        let may = |deed: Deed| guard.check_deed(Some(WindowId(1)), deed, Goal::Element(ElementId(7))).is_ok();
        let (left, tab, close) = (Deed::Click(MouseButton::Left), keys("tab"), keys("ctrl+w"));
        assert!(may(left) && may(Deed::Type("a")) && may(Deed::Press(&tab)));
        // The way up to the page is too long to be read, also after the page drew the field anew.
        fake.change(|d| d.elements.retain(|(_, e)| e.role != Role::Document));
        for id in [7, 70] {
            fake.change(|d| d.elements[0].1.id = ElementId(id));
            let may = |deed: Deed| guard.check_deed(Some(WindowId(1)), deed, Goal::Element(ElementId(id))).is_ok();
            assert!(!may(left) && !may(Deed::Type("a")) && !may(Deed::Press(&tab)) && may(Deed::Press(&close)), "{id}");
        }
    }

    #[test]
    fn no_other_window_of_the_app_can_look_into_the_page() {
        let (guard, fake) = filled_on_a_page();
        let other = Window { pid: 1, ..window(2, "browser.exe", "Inspect", rect(100, 50, 200, 100)) };
        fake.change(|d| {
            d.windows.extend([other, window(3, "other.exe", "Other", rect(400, 50, 200, 100))]);
            // As large as the other one, and at the same place.
            d.elements.push((WindowId(2), element(20, Role::Document, "", rect(100, 60, 200, 80))));
            d.elements.push((WindowId(2), element(21, Role::Link, "inspect", rect(110, 70, 50, 10))));
            d.elements.push((WindowId(3), element(30, Role::Button, "Save", rect(410, 70, 50, 10))));
        });
        let may =
            |window: u64, deed: Deed, goal: u64| guard.check_deed(Some(WindowId(window)), deed, Goal::Element(ElementId(goal))).is_ok();
        for id in [7, 70] {
            fake.change(|d| d.elements[0].1.id = ElementId(id));
            assert!(!may(2, Deed::Click(MouseButton::Left), 21) && !may(2, Deed::Type("chrome:"), 21), "{id}");
            assert!(may(2, Deed::Press(&keys("ctrl+w")), 21) && may(3, Deed::Click(MouseButton::Left), 30), "{id}");
        }
        fake.change(|d| d.elements.remove(0));
        assert!(may(2, Deed::Click(MouseButton::Left), 21));
    }

    #[test]
    fn nothing_that_reads_the_page_or_takes_a_picture_works_while_a_secret_is_filled_in() {
        let (guard, fake) = filled();
        fake.change(|d| d.windows.push(window(2, "other.exe", "Other", rect(0, 0, 9, 9))));
        let press = |window: u64, names: &str| guard.check_deed(Some(WindowId(window)), Deed::Press(&keys(names)), Goal::Focus).is_err();
        let write = |window: u64, text: &str| guard.check_deed(Some(WindowId(window)), Deed::Type(text), Goal::Focus).is_err();
        let looks = ["f12", "ctrl+shift+i", "ctrl+shift+J", "shift+ctrl+c", "ctrl+u"];
        let pictures = ["printscreen", "alt+printscreen", "win+printscreen", "win+shift+s", "shift+win+S"];
        let scripts = ["javascript:alert(1)", " JavaScript:x", "java\tscript:x", "\u{200b}javascript:"];
        for keys in looks {
            assert!(press(1, keys) && !press(2, keys), "{keys}");
        }
        for keys in pictures {
            assert!(press(1, keys) && press(2, keys), "{keys}");
        }
        for keys in ["f5", "ctrl+c", "ctrl+i", "shift+c", "u", "ctrl+s", "win+s", "shift+s", "enter"] {
            assert!(!press(1, keys), "{keys}");
        }
        for text in scripts {
            assert!(write(1, text) && !write(2, text), "{text}");
        }
        assert!(!write(1, "javascript") && !write(1, "about javascript:"));
        // Drawn anew, it is still there.
        fake.change(|d| d.elements[0].1.id = ElementId(60));
        assert!(press(1, "f12") && press(2, "printscreen"));
        fake.change(|d| d.elements.clear());
        assert!(![press(1, "f12"), press(1, "printscreen"), write(1, scripts[0])].contains(&true), "the form is gone");
    }

    #[test]
    fn a_secret_is_never_pasted() {
        let (guard, fake) = filled();
        let clipboard = |text: &str| fake.change(|d| d.clipboard = Some(text.into()));
        clipboard("Hello");
        assert_eq!(guard.check_paste(), Ok(()));
        clipboard("it is Tr0ub4dor&3");
        let error = guard.check_paste().unwrap_err();
        assert!(error.message.contains("nothing was pasted"), "{error}");
        assert_eq!(fake.change(|d| d.clipboard.take()), None);
        assert_eq!(guard.check_paste(), Ok(()));
    }

    #[test]
    fn everything_that_is_read_goes_through_here() {
        let (guard, fake) = filled();
        const VALUE: &str = "Tr0ub4dor&3";
        fake.change(|d| {
            let field = &mut d.elements[0].1;
            (field.states.password, field.states.focused) = (false, true);
            (field.name, field.native_id) = (format!("Hide {VALUE}"), format!("id-{VALUE}"));
            d.windows[0].title = format!("{VALUE} - Browser");
            d.clipboard = Some(format!("a {VALUE}"));
            d.writing = vec![(VALUE.into(), rect(110, 60, 55, 10))];
        });
        let is_hidden = |element: &Element| {
            (element.name.as_str(), element.value.as_str(), element.native_id.as_str()) == ("Hide [secret]", "[secret]", "id-[secret]")
        };
        assert!(is_hidden(&guard.read(Root::Window(WindowId(1)), Scope::Interactive).unwrap()[0]));
        assert!(is_hidden(&guard.path(ElementId(7)).unwrap()[0]));
        assert!(is_hidden(&guard.path_at(Point { x: 120, y: 65 }).unwrap()[0]));
        assert!(is_hidden(&guard.focused().unwrap().unwrap()));
        assert!(is_hidden(&guard.field(WindowId(1), ElementId(7)).unwrap().element));
        assert_eq!(guard.windows().unwrap()[0].title, "[secret] - Browser");
        fake.change(|d| d.texts = vec![(ElementId(7), format!("so {VALUE} here"))]);
        assert_eq!(guard.text(Root::Window(WindowId(1)), 99), Ok(None), "the field is there, so the elements must be read");
        assert_eq!(guard.clipboard_text().unwrap().unwrap(), "a [secret]");
        let picture = guard.capture(SCREEN).unwrap();
        assert_eq!(guard.read_picture(&picture).unwrap()[0][0].text, "[secret]");
    }
}
