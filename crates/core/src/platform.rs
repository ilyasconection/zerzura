//! The only door to the operating system. One implementation per system; nothing here
//! may name a Windows or macOS concept. All positions are physical pixels on the
//! virtual screen, so they can be negative on a second monitor.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::Result;
use crate::consent::Seal;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct Rect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl Rect {
    pub fn width(&self) -> i32 {
        self.right - self.left
    }
    pub fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub fn is_empty(&self) -> bool {
        self.width() <= 0 || self.height() <= 0
    }
    pub fn center(&self) -> Point {
        Point { x: self.left + self.width() / 2, y: self.top + self.height() / 2 }
    }
    pub fn contains(&self, p: Point) -> bool {
        p.x >= self.left && p.x < self.right && p.y >= self.top && p.y < self.bottom
    }
    /// The part both share. Empty when they do not touch.
    pub fn intersect(&self, other: &Rect) -> Rect {
        let r = Rect {
            left: self.left.max(other.left),
            top: self.top.max(other.top),
            right: self.right.min(other.right),
            bottom: self.bottom.min(other.bottom),
        };
        if r.is_empty() { Rect::default() } else { r }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct WindowId(pub u64);

/// Valid until [`Elements::forget`]. The number means nothing outside the adapter.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
pub struct ElementId(pub u64);

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Display {
    pub index: usize,
    pub bounds: Rect,
    /// Without the taskbar or dock.
    pub work_area: Rect,
    pub scale: u32,
    pub primary: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Window {
    pub id: WindowId,
    /// Program file name, such as `chrome.exe`.
    pub app: String,
    pub pid: u32,
    pub title: String,
    pub bounds: Rect,
    pub focused: bool,
    pub minimized: bool,
    /// Runs with more rights than Zerzura, so input to it is refused by the system.
    pub elevated: bool,
    /// Whether it may be the window of the system where a file is opened or saved.
    pub is_dialog: bool,
}

/// Names follow the roles the first version used, so instructions keep working.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    Button,
    Link,
    TextField,
    CheckBox,
    RadioButton,
    ComboBox,
    MenuItem,
    Menu,
    MenuBar,
    Option,
    List,
    Tab,
    TabList,
    TreeItem,
    Tree,
    Slider,
    Spinner,
    Document,
    Text,
    Image,
    Group,
    Pane,
    Window,
    ToolBar,
    StatusBar,
    ScrollBar,
    Table,
    Row,
    Cell,
    Header,
    ProgressBar,
    Tooltip,
    Separator,
    TitleBar,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct States {
    pub disabled: bool,
    pub offscreen: bool,
    pub focused: bool,
    pub password: bool,
    pub read_only: bool,
    /// `None` when the element has no such state.
    pub checked: Option<bool>,
    pub selected: Option<bool>,
    pub expanded: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Element {
    pub id: ElementId,
    pub role: Role,
    pub name: String,
    /// Never filled for password fields.
    pub value: String,
    pub native_id: String,
    pub bounds: Rect,
    pub states: States,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scope {
    /// Only what can be clicked, typed in or chosen.
    Interactive,
    /// Also plain text, images and containers.
    Everything,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Root {
    Window(WindowId),
    Element(ElementId),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ElementAction {
    Focus,
    /// Replaces the whole text at once.
    SetValue(String),
    ScrollIntoView,
    Expand,
    Collapse,
    Select,
}

/// What is written somewhere, in the order it is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Writing {
    pub text: String,
    /// There is more of it.
    pub is_cut: bool,
}

/// Rows from top to bottom, 4 bytes per pixel: blue, green, red, unused.
#[derive(Clone, PartialEq, Eq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub bgrx: Vec<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MouseButton {
    Left,
    Right,
    Middle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Press {
    Down,
    Up,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Key {
    /// Ctrl on Windows, Command on a Mac, where shortcuts use that key.
    Control,
    Alt,
    Shift,
    Meta,
    Enter,
    Tab,
    Escape,
    Space,
    Backspace,
    Delete,
    Insert,
    Home,
    End,
    PageUp,
    PageDown,
    Up,
    Down,
    Left,
    Right,
    CapsLock,
    PrintScreen,
    ContextMenu,
    F(u8),
    /// A letter, digit or sign, as printed on the key.
    Char(char),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowChange {
    Minimize,
    Maximize,
    Restore,
    /// Asks the window to close, as if the user clicked its cross.
    Close,
    Move {
        x: i32,
        y: i32,
    },
    Resize {
        width: i32,
        height: i32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Launch {
    /// A program name, a full path, a web address or a document.
    pub app: String,
    pub args: Vec<String>,
    pub cwd: Option<PathBuf>,
}

pub trait Screen {
    fn displays(&self) -> Result<Vec<Display>>;
    /// Windows a person would call a window, front to back.
    fn windows(&self) -> Result<Vec<Window>>;
    fn window_at(&self, at: Point) -> Result<Option<WindowId>>;
    /// The window that receives what is typed.
    fn foreground(&self) -> Result<Option<WindowId>>;
    /// Whether the window belongs to Zerzura: its stop button, questions and settings are for the
    /// user only, so no click or key may ever go there. [`Screen::windows`] leaves them out.
    fn is_own(&self, window: WindowId) -> bool;
    /// Brings a window to the front, and restores it when minimized. Fails when it did not get there.
    fn focus_window(&self, window: WindowId) -> Result<()>;
    fn change_window(&self, window: WindowId, change: WindowChange) -> Result<()>;
    /// What the screen shows in this area, other windows on top included.
    fn capture(&self, area: Rect) -> Result<Image>;
    /// The window's own picture, also when something covers it.
    fn capture_window(&self, window: WindowId) -> Result<Image>;
}

pub trait Input {
    fn pointer(&self) -> Result<Point>;
    fn move_pointer(&self, to: Point) -> Result<()>;
    fn mouse(&self, button: MouseButton, press: Press) -> Result<()>;
    /// In notches. Positive scrolls up and right.
    fn wheel(&self, vertical: i32, horizontal: i32) -> Result<()>;
    fn key(&self, key: Key, press: Press) -> Result<()>;
    /// One character, independent of the keyboard layout.
    fn character(&self, character: char) -> Result<()>;
    /// How long ago a person last used the mouse or the keyboard, also from another device through a remote desktop program.
    /// What was sent from here does not count. `None` when the system does not tell.
    fn person_seen(&self) -> Result<Option<Duration>>;
    /// Somebody took the mouse just now. The system may not be able to tell that from what was sent from here.
    fn notice_person(&self) {}
}

pub trait Elements {
    /// Reads everything in one go, positions included. Skips elements without an area.
    fn read(&self, root: Root, scope: Scope) -> Result<Vec<Element>>;
    /// Whether this element, or something inside it, is what a click at the point reaches.
    fn is_at(&self, element: ElementId, at: Point) -> Result<bool>;
    /// Where the element is now. Fails with `Stale` when it is gone.
    fn locate(&self, element: ElementId) -> Result<Rect>;
    fn act(&self, element: ElementId, action: &ElementAction) -> Result<()>;
    /// Does what a click on the element does, without the mouse, or opens it. Returns within a few seconds and tells whether
    /// the app is done with it: a dialog that comes up can keep it busy until somebody answers. Fails with `Unsupported`
    /// before anything was done when the element cannot be pressed like this.
    fn press(&self, element: ElementId) -> Result<bool>;
    /// The text of an element, or of what a window is mostly about, as one piece and up to this many characters. Nothing when
    /// the app has it only in parts. What is in a password field is left out, and asking for one itself fails with `Denied`.
    fn text(&self, root: Root, most: usize) -> Result<Option<Writing>>;
    fn focused(&self) -> Result<Option<Element>>;
    /// The element as it is now, then what it lies in, one after the other up to its window. Much cheaper than
    /// reading the window. Fails with `Stale` when it is gone. Nothing is kept: these ids cannot be used, and
    /// there is nothing to forget.
    fn path(&self, element: ElementId) -> Result<Vec<Element>>;
    /// The same for the innermost element that a click at the point reaches. Empty when the app says that
    /// nothing is there, and an error when it does not answer.
    fn path_at(&self, at: Point) -> Result<Vec<Element>>;
    fn forget(&self, elements: &[ElementId]);
}

pub trait Clipboard {
    fn clipboard_text(&self) -> Result<Option<String>>;
    fn set_clipboard_text(&self, text: &str) -> Result<()>;
    fn set_clipboard_files(&self, files: &[PathBuf]) -> Result<()>;
    fn clear_clipboard(&self) -> Result<()>;
}

pub trait Apps {
    /// Starts it and returns the process, when the system says which one that is.
    fn launch(&self, launch: &Launch) -> Result<Option<u32>>;
    /// When this program was started, in whatever units. Tells it from a later one that gets the same number. `None` when it is
    /// gone, or the system does not tell.
    fn started(&self, pid: u32) -> Option<u64>;
}

/// A folder every user has. The system may keep it somewhere else, such as in OneDrive.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserFolder {
    Desktop,
    Documents,
    Downloads,
    Pictures,
    Videos,
    Music,
}

/// The same for every path that leads to one file or folder, however the path is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FileId {
    pub disk: u64,
    pub number: u128,
}

/// What the standard library does not know about files. Fails with the system's own error:
/// [`crate::files`] puts it into words, because it knows which path to name.
pub trait Files {
    /// `None` when the system has no such folder.
    fn user_folder(&self, folder: UserFolder) -> io::Result<Option<PathBuf>>;
    /// Folders whose contents run by themselves, when the user signs in or opens an app such as Excel. Also
    /// those that do not exist yet.
    fn startup_folders(&self) -> io::Result<Vec<PathBuf>>;
    /// Follows links.
    fn file_id(&self, path: &Path) -> io::Result<FileId>;
    /// Bytes the user can still fill on the disk with this folder.
    fn free_space(&self, folder: &Path) -> io::Result<u64>;
    /// Copies the contents, date and marks of `from` to `to`, which must not exist yet. Asks `go_on` every
    /// few megabytes at least, and fails when it says no. The caller removes what is left after a failure.
    /// Fails with `StaleNetworkFileHandle` before anything of it is copied when the opened file is not `source`.
    fn copy_file(&self, from: &Path, source: FileId, to: &Path, go_on: &mut dyn FnMut() -> bool) -> io::Result<()>;
    /// Gives a file another name in the same folder. Without `replace` it fails when the name is taken, also
    /// when that happened just now. With it, the new contents
    /// are safe on the disk before the old ones are gone, except in a read-only file.
    fn rename_file(&self, from: &Path, to: &Path, replace: bool) -> io::Result<()>;
}

/// A word in a picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Word {
    pub text: String,
    /// In pixels of the picture.
    pub bounds: Rect,
}

pub trait Reader {
    /// The writing in a picture: lines from top to bottom, each with its words from left to right. Nothing is sent
    /// anywhere. Fails with `Unsupported` when the system has nothing to read with, and says how to get it.
    fn read_picture(&self, picture: &Image) -> Result<Vec<Vec<Word>>>;
}

/// What to record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Film<'a> {
    pub window: WindowId,
    /// An mp4 file that does not exist yet, whatever its name ends with.
    pub file: &'a Path,
    /// Whether the pointer is in the pictures.
    pub cursor: bool,
}

/// What the user or the assistant did while a window was recorded. `over` tells whether the window, or a menu or
/// dialog of it, is what lies there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Happening {
    /// The pointer is somewhere else now.
    Pointer {
        at: Point,
        over: bool,
    },
    Button {
        button: MouseButton,
        press: Press,
        at: Point,
        over: bool,
    },
    /// In 120ths of a notch. Positive scrolls up and right.
    Wheel {
        vertical: i32,
        horizontal: i32,
        at: Point,
        over: bool,
    },
    /// A key was used in the window. Nobody is told which one.
    Typing,
}

/// How a window looked when its picture was taken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum View {
    Window(Rect),
    /// It cannot be seen now, so the last picture was taken again.
    Minimized,
    /// It is closed. No picture was added.
    Gone,
}

/// Hears from a recording, on any thread.
pub trait Audience: Send + Sync {
    /// Returns at once.
    fn happened(&self, at: Instant, what: Happening);
    /// Whether it is still worth waiting for the first picture.
    fn go_on(&self) -> bool;
    /// The system is about to end this program. Returns when the recording is saved, or after a few seconds.
    fn leave(&self);
}

/// Stays on one thread. Dropping it ends the recording and leaves a file that cannot be played.
pub trait Recording {
    /// Of the video, from [`crate::record::film_size`]. It never changes.
    fn size(&self) -> (u32, u32);
    /// Adds the window as it is now, with its menus and dialogs on top, placed by [`crate::record::fit`].
    fn picture(&mut self) -> Result<View>;
    /// Adds the last picture once more.
    fn repeat(&mut self) -> Result<()>;
    /// Completes the file.
    fn finish(self: Box<Self>) -> Result<()>;
}

pub trait Recorder {
    /// The user's own clock: year, month, day, hour, minute, second.
    fn local_time(&self) -> [u16; 6];
    /// Makes the file and returns when a first picture is there to be added. Fails when that takes too long, when the
    /// audience does not want to go on, and for windows of Zerzura itself. No file is left after a failure.
    fn record<'a>(&'a self, film: &Film, audience: Arc<dyn Audience>) -> Result<Box<dyn Recording + 'a>>;
}

/// What a field is part of.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Surroundings {
    /// A window of the program with this full path.
    Program(PathBuf),
    /// The same, for an app that shows pages or documents. It can say of them whatever it likes.
    Viewer(PathBuf),
    /// Web pages in a well-known browser with this full path, where its maker installs it: the address of the one the field
    /// is on, then of those it is a part of. An address nobody can tell is empty. A page may add addresses of its choice,
    /// but it cannot leave out its own. `started_with` is what the browser was started with, when that can be told.
    Pages { addresses: Vec<String>, program: PathBuf, started_with: Option<Vec<String>> },
}

/// What must be known of a field before a secret goes into it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Field {
    /// As it is now. Its id cannot be used.
    pub element: Element,
    /// The app says that it shows dots instead of what is typed. Unknown is no.
    pub hides: bool,
    pub surroundings: Surroundings,
}

pub trait Fields {
    /// Asks for all of it anew. `window` is where the element was read. Its program is what counts, because an app can say
    /// that its elements belong to another one. Fails when it cannot be told for sure what the field is part of.
    fn field(&self, window: WindowId, element: ElementId) -> Result<Field>;
    /// Replaces what is in the field in one go. Tells whether all of it got there, when the app lets that be seen.
    /// Fails with `Unsupported` before anything was done when text can only be typed there. No error holds the value.
    fn fill(&self, element: ElementId, value: &str) -> Result<Option<bool>>;
}

pub trait Platform: Screen + Input + Elements + Clipboard + Apps + Files + Reader + Recorder + Fields + Seal + Send + Sync {}
impl<T: Screen + Input + Elements + Clipboard + Apps + Files + Reader + Recorder + Fields + Seal + Send + Sync> Platform for T {}
