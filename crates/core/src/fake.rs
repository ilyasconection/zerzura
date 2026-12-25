//! A pretend desktop. It records what was done and shows what a test puts on it.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::consent::{PretendSeal, Seal};
use crate::platform::*;
use crate::program::Running;
use crate::{Error, ErrorKind, Result};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Event {
    Move(Point),
    Mouse(MouseButton, Press),
    Wheel(i32, i32),
    Key(Key, Press),
    Character(char),
    FocusWindow(WindowId),
    ChangeWindow(WindowId, WindowChange),
    Act(ElementId, ElementAction),
    /// An element was pressed without the mouse.
    PressElement(ElementId),
    /// A secret was filled in. The value is not told, because a real app does not tell either.
    Fill(ElementId),
    Launch(Launch),
    /// Where the copy goes, before the first byte.
    CopyFile(PathBuf),
}

/// Runs right after an event took place, for whatever happens at that moment on a real desktop:
/// a window appears, the user grabs the mouse, the next call fails.
pub type Reaction = Box<dyn FnMut(&mut Desktop, &Event) + Send>;
/// Runs while something is looked up, before the answer. Gets how many times that happened so far.
pub type Look = Box<dyn FnMut(&mut Desktop, usize) + Send>;
/// Draws on what the screen shows. Gets the area, and how many captures were made before.
pub type Paint = Box<dyn FnMut(&mut Image, Rect, usize) + Send>;

#[derive(Default)]
pub struct Desktop {
    /// Front to back.
    pub windows: Vec<Window>,
    /// Windows from the list that are Zerzura's own.
    pub own: Vec<WindowId>,
    /// Windows that are there without being listed, such as a menu or the desktop.
    pub unlisted: Vec<WindowId>,
    /// The programs that windows belong to, by their number, when it matters what is in them.
    pub programs: HashMap<u32, PathBuf>,
    pub known: Running,
    /// The window an element belongs to, and the element. Later ones lie on top.
    pub elements: Vec<(WindowId, Element)>,
    pub pointer: Point,
    /// When a person last used the mouse or the keyboard. `None` when the system does not tell.
    pub person: Option<Instant>,
    /// Colours the screen shows one after the other, one per capture. The last one stays.
    pub frames: Vec<u8>,
    /// Where the next element that is located has moved to, one per call. The last one stays.
    pub locations: Vec<Rect>,
    pub clipboard: Option<String>,
    /// See [`Seal::number`].
    pub numbers: BTreeMap<String, String>,
    pub clipboard_files: Vec<PathBuf>,
    pub events: Vec<Event>,
    /// The next call that acts fails with this.
    pub fail_next: Option<Error>,
    pub reaction: Option<Reaction>,
    pub on_look: Option<Look>,
    pub looks: usize,
    /// The apps do not say what is in their windows.
    pub unreadable: bool,
    pub paint: Option<Paint>,
    pub captures: usize,
    /// The text that an app gives for one of its elements as one piece. That of a window is the first in it.
    pub texts: Vec<(ElementId, String)>,
    /// The app is not done with an element that is pressed, because it shows a dialog.
    pub stays_busy: bool,
    /// Text that is only drawn, and its place on the screen.
    pub writing: Vec<(String, Rect)>,
    /// The area of the last capture.
    pub captured: Rect,
    /// Why pictures of a window, or the writing in them, cannot be had.
    pub no_window_picture: Option<Error>,
    pub no_reading: Option<Error>,
    pub forgotten: Vec<ElementId>,
    /// Text can only be typed into the fields.
    pub no_filling: bool,
    /// These go on calling themselves password fields when they are asked again. Only reading the window tells.
    pub always_passwords: Vec<ElementId>,
    /// What the browser was started with, when that can be told.
    pub started_with: Option<Vec<String>>,
    /// Programs that run without a window that is listed.
    pub hidden: Vec<u32>,
    /// The app does not say what got into a field.
    pub no_filled: bool,
    /// How many characters fit into a field.
    pub room: Option<usize>,
    /// It cannot be told what the fields are part of.
    pub no_surroundings: Option<Error>,
    pub user_folders: Vec<(UserFolder, PathBuf)>,
    pub startup_folders: Vec<PathBuf>,
    /// `None` when the disk does not tell.
    pub free_space: Option<u64>,
    /// How long each piece of a file takes to copy.
    pub copy_pause: Duration,
    /// The next copy fails with this after its first piece.
    pub copy_fails: Option<io::ErrorKind>,
    /// How many times giving a file its name fails, because another program has it open.
    pub busy: usize,
    /// Nothing can be renamed to a name with this ending.
    pub no_name_for: Option<&'static str>,
    /// Every path whose number was asked for.
    pub numbered: Vec<PathBuf>,
    /// Hears from the running or the last recording.
    pub audience: Option<Arc<dyn Audience>>,
    /// The window that is recorded has not drawn anything yet.
    pub nothing_to_record: bool,
    /// How long each picture of a recording takes, and how long completing the file.
    pub picture_pause: Duration,
    pub finish_pause: Duration,
    pub recording_fails: Option<Error>,
    /// A recording panics once when it gets to this: `open`, `picture` or `finish`.
    pub recording_breaks: Option<&'static str>,
}

#[cfg(unix)]
pub fn file_id(path: &Path) -> io::Result<FileId> {
    use std::os::unix::fs::MetadataExt;
    let about = fs::metadata(path)?;
    Ok(FileId { disk: about.dev(), number: about.ino().into() })
}

#[cfg(not(unix))]
pub fn file_id(path: &Path) -> io::Result<FileId> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut hasher = DefaultHasher::new();
    fs::canonicalize(path)?.hash(&mut hasher);
    Ok(FileId { disk: 0, number: hasher.finish().into() })
}

#[derive(Default)]
pub struct Fake(pub Mutex<Desktop>);

/// As on Windows: every window of a program of Zerzura, whichever one that is.
fn is_own(d: &Desktop, window: WindowId) -> bool {
    let of_zerzura = |w: &Window| d.known.is_zerzura(w.pid, 0, || d.programs.get(&w.pid).cloned()) == Some(true);
    d.own.contains(&window) || d.windows.iter().any(|w| w.id == window && of_zerzura(w))
}

pub fn window(id: u64, app: &str, title: &str, bounds: Rect) -> Window {
    Window {
        id: WindowId(id),
        app: app.into(),
        pid: id as u32,
        title: title.into(),
        bounds,
        focused: false,
        minimized: false,
        elevated: false,
        is_dialog: true,
    }
}

pub fn element(id: u64, role: Role, name: &str, bounds: Rect) -> Element {
    Element {
        id: ElementId(id),
        role,
        name: name.into(),
        value: String::new(),
        native_id: String::new(),
        bounds,
        states: States::default(),
    }
}

pub fn rect(left: i32, top: i32, width: i32, height: i32) -> Rect {
    Rect { left, top, right: left + width, bottom: top + height }
}

impl Fake {
    pub fn with(change: impl FnOnce(&mut Desktop)) -> Self {
        let fake = Self::default();
        fake.change(change);
        fake
    }
    pub fn change<T>(&self, change: impl FnOnce(&mut Desktop) -> T) -> T {
        change(&mut self.0.lock().unwrap())
    }
    pub fn events(&self) -> Vec<Event> {
        self.change(|d| d.events.clone())
    }
    fn look<T>(&self, see: impl FnOnce(&mut Desktop) -> T) -> T {
        self.change(|d| {
            d.looks += 1;
            if let Some(mut on_look) = d.on_look.take() {
                on_look(d, d.looks);
                d.on_look.get_or_insert(on_look);
            }
            see(d)
        })
    }
    fn look_inside<T>(&self, see: impl FnOnce(&mut Desktop) -> Result<T>) -> Result<T> {
        self.look(|d| if d.unreadable { Err(Error::new(ErrorKind::Timeout, "The app does not answer.")) } else { see(d) })
    }
    fn record(&self, event: Event) -> Result<()> {
        self.perform(event, |_| Ok(()))
    }
    fn perform<T>(&self, event: Event, act: impl FnOnce(&mut Desktop) -> Result<T>) -> Result<T> {
        self.change(|d| {
            if let Some(error) = d.fail_next.take() {
                return Err(error);
            }
            d.events.push(event.clone());
            let done = act(d)?;
            if let Some(mut reaction) = d.reaction.take() {
                reaction(d, &event);
                d.reaction.get_or_insert(reaction);
            }
            Ok(done)
        })
    }
}

fn missing(what: &str) -> Error {
    Error::new(ErrorKind::NotFound, format!("No such {what}."))
}

fn gone() -> Error {
    Error::new(ErrorKind::Stale, "The element is gone.")
}

/// Windows does not tell what is in a password field either.
fn told(element: &Element) -> Element {
    let mut element = element.clone();
    if element.states.password {
        element.value.clear();
    }
    element
}

/// The one at this place in the list, then everything around it, from the smallest to the largest.
fn path(d: &Desktop, place: usize) -> Vec<Element> {
    let (window, inner) = &d.elements[place];
    let size = |e: &Element| i64::from(e.bounds.width()) * i64::from(e.bounds.height());
    let holds = |e: &Element| e.bounds.intersect(&inner.bounds) == inner.bounds && size(e) > size(inner);
    let mut around: Vec<_> = d.elements.iter().filter(|(w, e)| w == window && holds(e)).map(|(_, e)| told(e)).collect();
    around.sort_by_key(size);
    let nameless = |mut e: Element| {
        e.id = ElementId(0);
        e
    };
    // As on a real computer, of all that is around it only a page tells its value, which is its address.
    let outline = |mut e: Element| {
        if e.role != Role::Document {
            e.value.clear();
        }
        e
    };
    [told(inner)].into_iter().chain(around.into_iter().map(outline)).map(nameless).collect()
}

fn locate(d: &mut Desktop, element: ElementId) -> Result<Rect> {
    let (_, found) = d.elements.iter_mut().find(|(_, e)| e.id == element).ok_or_else(gone)?;
    if !d.locations.is_empty() {
        found.bounds = d.locations.remove(0);
    }
    Ok(found.bounds)
}

fn shown_at(d: &Desktop, at: Point) -> Option<usize> {
    let front = d.windows.iter().find(|w| !w.minimized && w.bounds.contains(at))?.id;
    d.elements.iter().rposition(|(w, e)| *w == front && !e.states.offscreen && e.bounds.contains(at))
}

impl Screen for Fake {
    fn displays(&self) -> Result<Vec<Display>> {
        Ok(vec![Display { index: 0, bounds: rect(0, 0, 1920, 1080), work_area: rect(0, 0, 1920, 1020), scale: 100, primary: true }])
    }
    fn windows(&self) -> Result<Vec<Window>> {
        Ok(self.look(|d| d.windows.iter().filter(|w| !is_own(d, w.id) && !d.unlisted.contains(&w.id)).cloned().collect()))
    }
    fn window_at(&self, at: Point) -> Result<Option<WindowId>> {
        Ok(self.look(|d| d.windows.iter().find(|w| !w.minimized && w.bounds.contains(at)).map(|w| w.id)))
    }
    fn foreground(&self) -> Result<Option<WindowId>> {
        Ok(self.look(|d| d.windows.iter().find(|w| w.focused).map(|w| w.id)))
    }
    fn is_own(&self, window: WindowId) -> bool {
        self.change(|d| is_own(d, window))
    }
    fn focus_window(&self, window: WindowId) -> Result<()> {
        self.perform(Event::FocusWindow(window), |d| {
            let at = d.windows.iter().position(|w| w.id == window).ok_or_else(|| missing("window"))?;
            let mut chosen = d.windows.remove(at);
            chosen.minimized = false;
            d.windows.insert(0, chosen);
            for w in &mut d.windows {
                w.focused = w.id == window;
            }
            Ok(())
        })
    }
    fn change_window(&self, window: WindowId, change: WindowChange) -> Result<()> {
        self.perform(Event::ChangeWindow(window, change), |d| {
            let at = d.windows.iter().position(|w| w.id == window).ok_or_else(|| missing("window"))?;
            match change {
                WindowChange::Close => {
                    d.windows.remove(at);
                }
                WindowChange::Minimize => d.windows[at].minimized = true,
                WindowChange::Maximize | WindowChange::Restore => d.windows[at].minimized = false,
                WindowChange::Move { x, y } => {
                    let b = &mut d.windows[at].bounds;
                    *b = rect(x, y, b.width(), b.height());
                }
                WindowChange::Resize { width, height } => {
                    let b = &mut d.windows[at].bounds;
                    *b = rect(b.left, b.top, width, height);
                }
            }
            Ok(())
        })
    }
    fn capture(&self, area: Rect) -> Result<Image> {
        let (width, height) = (area.width().max(0) as u32, area.height().max(0) as u32);
        Ok(self.change(|d| {
            let colour = if d.frames.len() > 1 { d.frames.remove(0) } else { d.frames.first().copied().unwrap_or(0) };
            let mut image = Image { width, height, bgrx: vec![colour; (width * height * 4) as usize] };
            if let Some(paint) = &mut d.paint {
                paint(&mut image, area, d.captures);
            }
            d.captures += 1;
            d.captured = area;
            image
        }))
    }
    fn capture_window(&self, window: WindowId) -> Result<Image> {
        if let Some(error) = self.change(|d| d.no_window_picture.clone()) {
            return Err(error);
        }
        let bounds = self.change(|d| d.windows.iter().find(|w| w.id == window).map(|w| w.bounds)).ok_or_else(|| missing("window"))?;
        self.capture(bounds)
    }
}

impl Input for Fake {
    fn pointer(&self) -> Result<Point> {
        Ok(self.look(|d| d.pointer))
    }
    fn move_pointer(&self, to: Point) -> Result<()> {
        self.perform(Event::Move(to), |d| {
            d.pointer = to;
            Ok(())
        })
    }
    fn mouse(&self, button: MouseButton, press: Press) -> Result<()> {
        self.record(Event::Mouse(button, press))
    }
    fn wheel(&self, vertical: i32, horizontal: i32) -> Result<()> {
        self.record(Event::Wheel(vertical, horizontal))
    }
    fn key(&self, key: Key, press: Press) -> Result<()> {
        self.record(Event::Key(key, press))
    }
    fn character(&self, character: char) -> Result<()> {
        self.record(Event::Character(character))
    }
    fn person_seen(&self) -> Result<Option<Duration>> {
        Ok(self.change(|d| d.person.map(|last| last.elapsed())))
    }
}

impl Elements for Fake {
    fn read(&self, root: Root, scope: Scope) -> Result<Vec<Element>> {
        self.look_inside(|d| {
            let within = match root {
                Root::Window(id) => d.windows.iter().find(|w| w.id == id).map(|w| w.bounds).ok_or_else(|| missing("window"))?,
                Root::Element(id) => {
                    d.elements.iter().find(|(_, e)| e.id == id).map(|(_, e)| e.bounds).ok_or_else(|| missing("element"))?
                }
            };
            let plain = |e: &Element| matches!(e.role, Role::Text | Role::Image | Role::Group | Role::Pane);
            Ok(d.elements
                .iter()
                .filter(|(w, e)| match root {
                    Root::Window(id) => *w == id,
                    Root::Element(_) => within.contains(e.bounds.center()),
                })
                .filter(|(_, e)| !e.bounds.is_empty() && (scope == Scope::Everything || !plain(e)))
                .map(|(_, e)| told(e))
                .collect())
        })
    }
    fn is_at(&self, element: ElementId, at: Point) -> Result<bool> {
        Ok(self.look(|d| shown_at(d, at).is_some_and(|place| d.elements[place].1.id == element)))
    }
    fn locate(&self, element: ElementId) -> Result<Rect> {
        self.look(|d| locate(d, element))
    }
    fn act(&self, element: ElementId, action: &ElementAction) -> Result<()> {
        self.change(|d| locate(d, element))?;
        self.perform(Event::Act(element, action.clone()), |d| {
            if let Some((_, e)) = d.elements.iter_mut().find(|(_, e)| e.id == element) {
                match action {
                    ElementAction::SetValue(text) => e.value = text.clone(),
                    ElementAction::ScrollIntoView => e.states.offscreen = false,
                    _ => {}
                }
            }
            Ok(())
        })
    }
    fn press(&self, element: ElementId) -> Result<bool> {
        self.change(|d| locate(d, element))?;
        self.perform(Event::PressElement(element), |d| Ok(!d.stays_busy))
    }
    fn text(&self, root: Root, most: usize) -> Result<Option<Writing>> {
        self.look_inside(|d| {
            if let Root::Element(id) = root
                && d.elements.iter().find(|(_, e)| e.id == id).ok_or_else(gone)?.1.states.password
            {
                return Err(Error::new(ErrorKind::Denied, "This is a password field."));
            }
            let is_meant = |id: ElementId| match root {
                Root::Element(element) => element == id,
                Root::Window(window) => d.elements.iter().any(|(w, e)| *w == window && e.id == id),
            };
            let found = d.texts.iter().find(|(id, _)| is_meant(*id));
            Ok(found.map(|(_, text)| Writing { text: text.chars().take(most).collect(), is_cut: text.chars().count() > most }))
        })
    }
    fn focused(&self) -> Result<Option<Element>> {
        self.look_inside(|d| Ok(d.elements.iter().find(|(_, e)| e.states.focused).map(|(_, e)| told(e))))
    }
    fn path(&self, element: ElementId) -> Result<Vec<Element>> {
        self.look_inside(|d| {
            let place = d.elements.iter().position(|(_, e)| e.id == element).ok_or_else(gone)?;
            let mut path = path(d, place);
            path[0].states.password |= d.always_passwords.contains(&element);
            Ok(path)
        })
    }
    fn path_at(&self, at: Point) -> Result<Vec<Element>> {
        self.look_inside(|d| Ok(shown_at(d, at).map(|place| path(d, place)).unwrap_or_default()))
    }
    fn forget(&self, elements: &[ElementId]) {
        self.change(|d| d.forgotten.extend_from_slice(elements));
    }
}

/// Everything of a page lies in a document that has the address as its value.
impl Fields for Fake {
    fn field(&self, _window: WindowId, element: ElementId) -> Result<Field> {
        self.look_inside(|d| {
            if let Some(error) = &d.no_surroundings {
                return Err(error.clone());
            }
            let place = d.elements.iter().position(|(_, e)| e.id == element).ok_or_else(gone)?;
            let mut path = path(d, place);
            let field = path.remove(0);
            let pages: Vec<String> = path.into_iter().filter(|e| e.role == Role::Document).map(|e| e.value).collect();
            let app = d.windows.iter().find(|w| w.id == d.elements[place].0).map(|w| w.app.clone()).unwrap_or_default();
            let program = PathBuf::from(format!("C:\\Apps\\{app}"));
            let surroundings = match pages.is_empty() {
                true => Surroundings::Program(program),
                false if ["browser.exe", "chrome.exe"].contains(&app.as_str()) => {
                    Surroundings::Pages { addresses: pages, program, started_with: d.started_with.clone() }
                }
                false => Surroundings::Viewer(program),
            };
            Ok(Field { hides: field.states.password, element: field, surroundings })
        })
    }
    fn fill(&self, element: ElementId, value: &str) -> Result<Option<bool>> {
        self.change(|d| locate(d, element))?;
        if self.change(|d| d.no_filling) {
            return Err(Error::new(ErrorKind::Unsupported, "This field can only be typed into."));
        }
        self.perform(Event::Fill(element), |d| {
            let (_, field) = d.elements.iter_mut().find(|(_, e)| e.id == element).ok_or_else(gone)?;
            field.value = value.chars().take(d.room.unwrap_or(usize::MAX)).collect();
            Ok((!d.no_filled).then(|| field.value == value))
        })
    }
}

const USER: PretendSeal = PretendSeal("fake-user");

impl Seal for Fake {
    fn seal(&self, text: &str) -> Result<Vec<u8>> {
        USER.seal(text)
    }
    fn open(&self, sealed: &[u8]) -> Option<String> {
        USER.open(sealed)
    }
    fn user(&self) -> Result<String> {
        USER.user()
    }
    fn number(&self, name: &str) -> Option<String> {
        self.change(|d| d.numbers.get(name).cloned())
    }
    fn set_number(&self, name: &str, number: Option<&str>) -> Result<()> {
        self.change(|d| match number {
            Some(number) => d.numbers.insert(name.into(), number.into()),
            None => d.numbers.remove(name),
        });
        Ok(())
    }
}

impl Clipboard for Fake {
    fn clipboard_text(&self) -> Result<Option<String>> {
        Ok(self.change(|d| d.clipboard.clone()))
    }
    fn set_clipboard_text(&self, text: &str) -> Result<()> {
        self.change(|d| d.clipboard = Some(text.into()));
        Ok(())
    }
    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()> {
        self.change(|d| d.clipboard_files = files.to_vec());
        Ok(())
    }
    fn clear_clipboard(&self) -> Result<()> {
        self.change(|d| {
            d.clipboard = None;
            d.clipboard_files.clear();
        });
        Ok(())
    }
}

impl Apps for Fake {
    fn launch(&self, launch: &Launch) -> Result<Option<u32>> {
        self.record(Event::Launch(launch.clone()))?;
        Ok(Some(1))
    }
    fn started(&self, pid: u32) -> Option<u64> {
        self.change(|d| (d.windows.iter().any(|window| window.pid == pid) || d.hidden.contains(&pid)).then_some(7))
    }
}

/// Reads what a test wrote where the last picture was taken. Every letter is equally wide.
impl Reader for Fake {
    fn read_picture(&self, picture: &Image) -> Result<Vec<Vec<Word>>> {
        self.look(|d| {
            if let Some(error) = &d.no_reading {
                return Err(error.clone());
            }
            let area = d.captured;
            assert_eq!((area.width(), area.height()), (picture.width as i32, picture.height as i32), "another picture");
            let seen = d.writing.iter().filter(|(_, place)| place.intersect(&area) == *place);
            Ok(seen
                .map(|(text, place)| words(text, rect(place.left - area.left, place.top - area.top, place.width(), place.height())))
                .collect())
        })
    }
}

fn words(text: &str, place: Rect) -> Vec<Word> {
    let letter = place.width() / text.chars().count().max(1) as i32;
    let mut start = place.left;
    let mut found = Vec::new();
    for word in text.split(' ') {
        let width = letter * word.chars().count() as i32;
        if !word.is_empty() {
            found.push(Word { text: word.into(), bounds: rect(start, place.top, width, place.height()) });
        }
        start += width + letter;
    }
    found
}

const PIECE: usize = 100_000;

/// Works on the real disk.
impl Files for Fake {
    fn user_folder(&self, folder: UserFolder) -> io::Result<Option<PathBuf>> {
        Ok(self.change(|d| d.user_folders.iter().find(|(name, _)| *name == folder).map(|(_, path)| path.clone())))
    }
    fn startup_folders(&self) -> io::Result<Vec<PathBuf>> {
        Ok(self.change(|d| d.startup_folders.clone()))
    }
    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        self.change(|d| d.numbered.push(path.to_owned()));
        file_id(path)
    }
    fn free_space(&self, _folder: &Path) -> io::Result<u64> {
        self.change(|d| d.free_space).ok_or_else(|| io::ErrorKind::Unsupported.into())
    }
    fn copy_file(&self, from: &Path, source: FileId, to: &Path, go_on: &mut dyn FnMut() -> bool) -> io::Result<()> {
        self.record(Event::CopyFile(to.to_owned())).map_err(|e| io::Error::other(e.message))?;
        let (pause, fails) = self.change(|d| (d.copy_pause, d.copy_fails.take()));
        if self.file_id(from)? != source {
            return Err(io::ErrorKind::StaleNetworkFileHandle.into());
        }
        let (mut source, mut copy) = (fs::File::open(from)?, fs::File::create_new(to)?);
        let mut piece = vec![0; PIECE];
        loop {
            if !go_on() {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let size = source.read(&mut piece)?;
            if size == 0 {
                break;
            }
            copy.write_all(&piece[..size])?;
            thread::sleep(pause);
            if let Some(kind) = fails {
                return Err(kind.into());
            }
        }
        let about = source.metadata()?;
        copy.set_modified(about.modified()?)?;
        copy.set_permissions(about.permissions())
    }
    fn rename_file(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()> {
        let busy = self.change(|d| {
            let busy = d.busy > 0;
            d.busy = d.busy.saturating_sub(1);
            busy
        });
        if busy {
            return Err(io::ErrorKind::ResourceBusy.into());
        }
        if self.change(|d| d.no_name_for).is_some_and(|ending| to.extension().is_some_and(|own| own == ending)) {
            return Err(io::ErrorKind::Other.into());
        }
        if !replace {
            // Unlike a rename, this fails when the name is taken.
            fs::hard_link(from, to)?;
            return fs::remove_file(from);
        }
        fs::rename(from, to)
    }
}

/// Its file has a letter for each picture: `P` for a new one, `r` for a repeated one. A complete file ends with a dot.
struct FakeRecording<'a> {
    fake: &'a Fake,
    window: WindowId,
    size: (u32, u32),
    file: fs::File,
}

impl Fake {
    fn may_break(&self, at: &str) {
        let breaks = self.change(|d| d.recording_breaks.take_if(|place| *place == at).is_some());
        assert!(!breaks, "part of the test");
    }
}

impl FakeRecording<'_> {
    fn add(&mut self, letter: &[u8]) -> Result<()> {
        thread::sleep(self.fake.change(|d| d.picture_pause));
        if let Some(error) = self.fake.change(|d| d.recording_fails.take()) {
            return Err(error);
        }
        self.file.write_all(letter).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))
    }
}

impl Recording for FakeRecording<'_> {
    fn size(&self) -> (u32, u32) {
        self.size
    }
    fn picture(&mut self) -> Result<View> {
        let window = self.fake.change(|d| d.windows.iter().find(|w| w.id == self.window).cloned());
        let Some(window) = window else { return Ok(View::Gone) };
        self.fake.may_break("picture");
        self.add(b"P")?;
        Ok(if window.minimized { View::Minimized } else { View::Window(window.bounds) })
    }
    fn repeat(&mut self) -> Result<()> {
        self.add(b"r")
    }
    fn finish(mut self: Box<Self>) -> Result<()> {
        thread::sleep(self.fake.change(|d| d.finish_pause));
        self.fake.may_break("finish");
        self.add(b".")
    }
}

impl Recorder for Fake {
    fn local_time(&self) -> [u16; 6] {
        [2026, 1, 31, 9, 5, 0]
    }
    fn record<'a>(&'a self, film: &Film, audience: Arc<dyn Audience>) -> Result<Box<dyn Recording + 'a>> {
        let bounds = self.change(|d| {
            d.audience = Some(audience.clone());
            d.windows.iter().find(|w| w.id == film.window).map(|w| w.bounds)
        });
        let bounds = bounds.ok_or_else(|| missing("window"))?;
        self.may_break("open");
        let size = crate::record::film_size(bounds.width(), bounds.height());
        let size = size.ok_or_else(|| Error::new(ErrorKind::Invalid, "The window is too small to record."))?;
        while self.change(|d| d.nothing_to_record) {
            if !audience.go_on() {
                return Err(Error::stopped());
            }
            thread::sleep(Duration::from_millis(5));
        }
        let file = fs::File::create_new(film.file).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))?;
        Ok(Box::new(FakeRecording { fake: self, window: film.window, size, file }))
    }
}
