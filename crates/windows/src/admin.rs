//! What administrator rights need from Windows. When they are given, and what for, is decided in [`zerzura_core::admin`].
//!
//! The usual rights come from the shell of the user: the taskbar and the desktop run with them. The other half of our
//! own token would be closer at hand, but Windows only lets the system itself work with that one.

use std::ffi::c_void;
use std::fs;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use windows::Win32::Foundation::*;
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW, GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
};
use windows::Win32::Security::*;
use windows::Win32::Storage::FileSystem::{CreateDirectoryW, MOVEFILE_DELAY_UNTIL_REBOOT, MoveFileExW};
use windows::Win32::System::LibraryLoader::{LOAD_LIBRARY_SEARCH_SYSTEM32, SetDefaultDllDirectories};
use windows::Win32::System::SystemInformation::{GetSystemDirectoryW, GetSystemWindowsDirectoryW};
use windows::Win32::System::Threading::*;
use windows::Win32::UI::Shell::{
    FOLDERID_ProgramFiles, SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SEE_MASK_NOCLOSEPROCESS, SHELLEXECUTEINFOW, ShellExecuteExW,
};
use windows::Win32::UI::WindowsAndMessaging::{GetShellWindow, GetWindowThreadProcessId, SW_SHOWNORMAL};
use windows::core::{BOOL, HSTRING, Owned, PCWSTR, PWSTR, w};
use zerzura_core::admin::{self, Elevated, Given, Wanted, as_administrator, as_usual, is_wanted};
use zerzura_core::config::Config;
use zerzura_core::consent::Seal;
use zerzura_core::install::{Setup, System};
use zerzura_core::log::Log;
use zerzura_core::platform::*;
use zerzura_core::{Error, ErrorKind, Result};

use crate::files::known_folder;
use crate::install::{Computer, Descriptor, Ending, First, Kept, Lock, UserSeal};
use crate::{Desktop, apps, input, refused, rules};

/// How long to wait for the taskbar. Right after the user signed in, it is not there yet.
const FOR_THE_SHELL: Duration = Duration::from_secs(60);
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Everybody may read and run what lies there. Goes on to everything that comes into the folder.
const CLOSED_FOLDER: &str = "O:BAG:BAD:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)(A;OICI;0x1200a9;;;BU)";

/// What Windows reads about a program before it loads any library for it: the start of its load configuration. The linker
/// finds it by its name. Without this, a library that somebody put next to the program would come first, and would get
/// administrator rights together with it.
///
/// It only holds for the libraries that the program itself names, and not for those that they bring along. So a library
/// that brings one which Windows does not already know is never named, but looked up after [`only_libraries_of_windows`].
#[repr(C)]
pub struct LoadConfiguration {
    size: u32,
    before: [u8; 74],
    library_folders: u16,
    after: [u64; 30],
}

/// Windows ignores a shorter one without telling: with 112 it still looked next to the program first.
const _: () = assert!(size_of::<LoadConfiguration>() == 320);

#[used]
#[unsafe(no_mangle)]
#[allow(non_upper_case_globals)]
pub static _load_config_used: LoadConfiguration = LoadConfiguration {
    size: size_of::<LoadConfiguration>() as u32,
    before: [0; 74],
    library_folders: LOAD_LIBRARY_SEARCH_SYSTEM32.0 as u16,
    after: [0; 30],
};

/// Where a copy with administrator rights belongs. `None` when Windows does not tell.
pub(crate) fn closed_folder() -> Option<PathBuf> {
    Some(known_folder(&FOLDERID_ProgramFiles).ok()?.join("Zerzura"))
}

fn denied(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Denied, message)
}

/// The rights of a program. Asking for those of our own takes all rights that it has.
pub(crate) fn token_of(process: HANDLE, access: TOKEN_ACCESS_MASK) -> windows::core::Result<Owned<HANDLE>> {
    let mut token = HANDLE::default();
    as_administrator(|| unsafe { OpenProcessToken(process, access, &mut token) })?;
    Ok(unsafe { Owned::new(token) })
}

/// What Windows knows about these rights. `answer` must have room for it.
pub(crate) unsafe fn about<T: Copy>(token: HANDLE, what: TOKEN_INFORMATION_CLASS, mut answer: T) -> windows::core::Result<T> {
    unsafe { GetTokenInformation(token, what, Some((&raw mut answer).cast()), size_of::<T>() as u32, &mut 0)? };
    Ok(answer)
}

fn about_me<T: Copy>(what: TOKEN_INFORMATION_CLASS, answer: T) -> windows::core::Result<T> {
    unsafe { about(*token_of(GetCurrentProcess(), TOKEN_QUERY)?, what, answer) }
}

/// The number of the account.
pub(crate) fn user_of(token: HANDLE) -> windows::core::Result<String> {
    unsafe {
        // The number itself lies behind the answer, in the same memory.
        let answer = about(token, TokenUser, [0usize; 64])?;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW((*answer.as_ptr().cast::<TOKEN_USER>()).User.Sid, &mut text)?;
        Ok(taken(text))
    }
}

/// Gives back the memory of a text from Windows.
unsafe fn taken(text: PWSTR) -> String {
    unsafe {
        let copy = text.to_hstring().to_string_lossy();
        LocalFree(Some(HLOCAL(text.0.cast())));
        copy
    }
}

/// Whether this program has administrator rights, whatever its threads use of them.
pub fn is_administrator() -> bool {
    static IS: OnceLock<bool> = OnceLock::new();
    *IS.get_or_init(|| rules::may_be(about_me(TokenElevation, TOKEN_ELEVATION::default()).ok().map(|rights| rights.TokenIsElevated != 0)))
}

/// Whether Windows keeps two sets of rights for this user, of which a program only gets the higher one after a yes.
pub(crate) fn can_be_administrator() -> bool {
    rules::may_be(about_me(TokenElevationType, TokenElevationTypeDefault).ok().map(|kind| kind != TokenElevationTypeDefault))
}

/// The usual rights of the user: for a thread, and to start a program with.
struct Usual {
    thread: usize,
    program: usize,
}

static USUAL: OnceLock<Usual> = OnceLock::new();

fn handle(number: usize) -> HANDLE {
    HANDLE(number as *mut c_void)
}

/// Whether this thread has more rights than the other programs of the user. When Windows keeps only one set of rights for
/// them, nobody has more: all their programs are administrators.
pub(crate) fn has_more_than_usual() -> bool {
    is_administrator() && can_be_administrator() && !admin::is_usual()
}

/// Those of the program that shows the taskbar. `None` when it has administrator rights itself: then Windows keeps no
/// others for this user, and every program has them.
fn of_the_shell() -> windows::core::Result<Option<Usual>> {
    let wrong = |reason: &str| Err(windows::core::Error::new(E_ACCESSDENIED, reason));
    unsafe {
        let mut pid = 0;
        GetWindowThreadProcessId(GetShellWindow(), Some(&mut pid));
        if pid == 0 {
            return wrong("The taskbar is not there.");
        }
        let process = Owned::new(as_administrator(|| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid))?);
        let token = token_of(*process, TOKEN_QUERY | TOKEN_DUPLICATE)?;
        if user_of(*token)? != user_of(*token_of(GetCurrentProcess(), TOKEN_QUERY)?)? {
            return wrong("These administrator rights belong to another account than the one that is signed in.");
        }
        let is_same_session = about(*token, TokenSessionId, 0u32)? == about_me(TokenSessionId, 0u32)?;
        let is_shut_in = about(*token, TokenIsAppContainer, 0u32)? != 0 || IsTokenRestricted(*token).is_ok();
        let is_raised = about(*token, TokenElevation, TOKEN_ELEVATION::default())?.TokenIsElevated != 0;
        if is_same_session && is_raised && !can_be_administrator() {
            return Ok(None);
        }
        if !is_same_session || is_shut_in || is_raised || apps::rank_of(*token)? != apps::SECURITY_MEDIUM {
            return wrong("The taskbar does not run with the usual rights.");
        }
        let copy = |access, kind| {
            let mut copy = HANDLE::default();
            DuplicateTokenEx(*token, access, None, SecurityImpersonation, kind, &mut copy).map(|()| copy.0 as usize)
        };
        let for_a_program = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT | TOKEN_ADJUST_SESSIONID;
        let thread = copy(TOKEN_QUERY | TOKEN_IMPERSONATE, TokenImpersonation)?;
        Ok(Some(Usual { thread, program: copy(for_a_program, TokenPrimary)? }))
    }
}

fn switch(usual: bool) {
    let done = match USUAL.get().filter(|_| usual) {
        Some(rights) => unsafe { SetThreadToken(None, Some(handle(rights.thread))) },
        None => unsafe { RevertToSelf() },
    };
    if done.is_err() {
        // Nothing may go on with other rights than it was meant to have.
        std::process::abort();
    }
}

/// From here on, this thread only has the usual rights, and so has everything that asks for them. `false` when there are
/// none, see [`of_the_shell`]. Waits for the taskbar, but not after `gives_up`.
fn become_usual(patience: Duration, gives_up: impl Fn() -> bool) -> Result<bool> {
    let end = Instant::now() + patience;
    let usual = loop {
        match of_the_shell() {
            Err(_) if Instant::now() < end && !gives_up() => thread::sleep(LOOK_AGAIN),
            done => break done.map_err(|e| {
                let text = "Zerzura could not find out what the usual rights are of the user who is signed in. Nothing was done. It needs \
                            the desktop of Windows with its taskbar, started by the same user. Wait until that is there, or start Zerzura \
                            without administrator rights.";
                refused(text, e)
            })?,
        }
    };
    let Some(usual) = usual else { return Ok(false) };
    if USUAL.set(usual).is_ok() {
        admin::switch_rights_with(switch);
    }
    admin::usual_from_here_on();
    Ok(true)
}

/// Comes before everything else in the program: with administrator rights, no library may come from a folder that others
/// can write to. Nearly every call can make Windows load another one, and [`LoadConfiguration`] only counts for those
/// that this program names itself.
pub fn only_libraries_of_windows() -> Result<()> {
    if !is_administrator() {
        return Ok(());
    }
    unsafe { SetDefaultDllDirectories(LOAD_LIBRARY_SEARCH_SYSTEM32) }.map_err(|e| refused("Zerzura could not start safely.", e))
}

/// Takes away what other programs of the user could have added to the surroundings of this one. Whatever it starts gets
/// the same ones.
pub fn only_surroundings_of_windows() -> Result<()> {
    replace_surroundings().map_err(|e| refused("Zerzura could not start safely.", e))
}

fn replace_surroundings() -> windows::core::Result<()> {
    windows::core::link!("userenv.dll" "system" fn CreateEnvironmentBlock(list: *mut *mut u16, user: HANDLE, inherits: BOOL) -> BOOL);
    windows::core::link!("userenv.dll" "system" fn DestroyEnvironmentBlock(list: *mut u16) -> BOOL);
    let folder = folder_from(GetSystemWindowsDirectoryW).and_then(|folder| rules::places_of_windows(folder.to_str()?));
    let places = folder.ok_or_else(|| windows::core::Error::new(E_FAIL, "Windows does not say where it is."))?;
    // Others in the list name these, and nobody says where Windows looks them up then.
    places.iter().for_each(|(name, value)| unsafe { std::env::set_var(name, value) });
    let computer = unsafe {
        let mut list = std::ptr::null_mut();
        // Without a user, these are the ones of the computer.
        CreateEnvironmentBlock(&mut list, HANDLE::default(), false.into()).ok()?;
        let mut length = 0;
        while *list.add(length) != 0 || *list.add(length + 1) != 0 {
            length += 1;
        }
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(list, length));
        let _ = DestroyEnvironmentBlock(list);
        rules::read_surroundings(&text)
    };
    let text = |text: std::ffi::OsString| text.to_string_lossy().into_owned();
    let own: Vec<_> =
        std::env::vars_os().map(|(name, value)| (text(name), text(value))).filter(|(name, _)| !name.starts_with('=')).collect();
    // This is always sound on Windows, also while other threads read them.
    unsafe {
        own.iter().for_each(|(name, _)| std::env::remove_var(name));
        rules::safe_surroundings(computer, &own, places).iter().for_each(|(name, value)| std::env::set_var(name, value));
    }
    Ok(())
}

/// Whether two paths lead to the same file now.
fn is_same(one: &Path, other: &Path) -> bool {
    fs::canonicalize(one).is_ok_and(|one| fs::canonicalize(other).is_ok_and(|other| one == other))
}

/// Comes first in every command that changes something. When the program was started as administrator, it does the rest
/// with the usual rights, and only takes the others for what needs them.
///
/// It fails when they are not to be had: without a taskbar, or for an account that is not signed in. Then nothing may be
/// changed, because a link in a folder of the user could lead that to a place that only administrators can change. When
/// Windows keeps only one set of rights for the user, there is nobody to keep out, and this is fine.
pub fn before_a_change(patience: Duration) -> Result<()> {
    if !has_more_than_usual() {
        return Ok(());
    }
    become_usual(patience, || false).map(drop)
}

/// How a server goes on.
pub enum Start {
    /// As always.
    Usual,
    /// With administrator rights. The usual server waits for as long as this is kept.
    Administrator(Serving),
    /// Nobody wants these rights anymore, and the copy that had them is gone.
    Gone,
}

/// Held by the server that has administrator rights, until it ends.
pub struct Serving {
    _lock: Lock,
    answering: Lock,
    /// From the start on, because it may wait for a while before it serves.
    _ending: Ending,
}

impl Serving {
    /// Tells the program that watches over it that it serves now.
    pub fn answers(&self) {
        self.answering.take(FOR_A_LOOK);
    }
}

fn serving(root: &Path) -> Result<Lock> {
    Lock::new("serving", root)
}

fn answering(root: &Path) -> Result<Lock> {
    Lock::new("answering", root)
}

/// Whoever looks whether a lock is held takes it for a moment.
const FOR_A_LOOK: Duration = Duration::from_secs(1);

/// Comes first in every server. One that has administrator rights only goes on when the user gave them, and when nobody
/// else could have changed anything about it. What it serves with is looked at afterwards: see [`admin::may_serve`].
pub fn before_serving(settings: &Path, setup: &Setup) -> Result<Start> {
    if !is_administrator() {
        return Ok(Start::Usual);
    }
    let is_the_copy = setup.closed_program().is_some_and(|program| Kept::is_running_from(&program).unwrap_or(false));
    if !is_the_copy && !can_be_administrator() {
        return Ok(Start::Usual);
    }
    if !is_the_copy || !is_same(settings, &setup.settings()) {
        return Err(denied(
            "Zerzura was started with administrator rights, which nobody gave it with: zerzura admin on. So it does not serve. Start it \
             without them.",
        ));
    }
    only_surroundings_of_windows()?;
    let ending = Ending::new()?;
    let lock = serving(&setup.root)?;
    if !lock.take(FOR_A_LOOK) {
        return Err(Error::new(ErrorKind::Failed, "Zerzura already runs with administrator rights."));
    }
    let is_unwanted = is_wanted(settings, &UserSeal) == Wanted::No;
    let patience = if is_unwanted { Duration::from_secs(5) } else { FOR_THE_SHELL };
    let has_usual = become_usual(patience, || ending.is_given());
    let computer = Computer::new(setup)?;
    if is_unwanted {
        // Only reaches for the closed folder and the task, so it does not matter whether that went well.
        return admin::clear(&computer, setup).map(|()| Start::Gone);
    }
    if !has_usual? {
        return Err(denied("User Account Control is off in Windows, so every program has administrator rights already."));
    }
    if is_wanted(settings, &UserSeal) != Wanted::Yes {
        return Err(denied("There is no valid yes to Bypass, so Zerzura does not work with administrator rights."));
    }
    admin::check(&computer, setup)?;
    Ok(Start::Administrator(Serving { _lock: lock, answering: answering(&setup.root)?, _ending: ending }))
}

/// Writes down why a server with administrator rights did not start. Nobody sees what it says, unlike with the usual one.
pub fn write_down(settings: &Path, reason: &str) {
    if USUAL.get().is_some() {
        as_usual(|| {
            let log = Log::new(Config::load(settings).ok().and_then(|config| config.log_file));
            log.write(json!({ "event": "administrator-ended", "reason": reason }));
        });
    }
}

/// Who owns something and who may do what with it, in the language of Windows for that.
unsafe fn described(rights: PSECURITY_DESCRIPTOR) -> windows::core::Result<String> {
    let mut text = PWSTR::null();
    let parts = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(rights, SDDL_REVISION_1, parts, &mut text, None)?;
        Ok(taken(text))
    }
}

pub(crate) fn rights_of(path: &Path) -> Result<String> {
    let read = || unsafe {
        let mut rights = PSECURITY_DESCRIPTOR::default();
        let parts = OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION;
        GetNamedSecurityInfoW(&HSTRING::from(path), SE_FILE_OBJECT, parts, None, None, None, None, &mut rights).ok()?;
        let text = described(rights);
        LocalFree(Some(HLOCAL(rights.0)));
        text
    };
    read().map_err(|e| refused(&format!("Could not see who may change {}.", path.display()), e))
}

pub(crate) fn make_closed_folder(folder: &Path) -> Result<()> {
    let rights = Descriptor::new(CLOSED_FOLDER)?;
    unsafe { CreateDirectoryW(&HSTRING::from(folder), Some(&rights.attributes())) }
        .map_err(|e| refused(&format!("Could not make {}.", folder.display()), e))
}

/// What only administrators can change, and this user can start.
pub(crate) fn closed_task(user: &str) -> String {
    format!("O:BAG:BAD:P(A;;FA;;;SY)(A;;FA;;;BA)(A;;FRFX;;;{user})")
}

fn folder_from(ask: unsafe fn(Option<&mut [u16]>) -> u32) -> Option<PathBuf> {
    let mut path = [0u16; 1024];
    let length = unsafe { ask(Some(&mut path)) } as usize;
    (1..path.len()).contains(&length).then(|| apps::text(&path).into())
}

/// Where a program with administrator rights puts itself when it is in the way. The folder of the user would be a place
/// where others choose what is there.
pub(crate) fn temporary_folder() -> PathBuf {
    let windows = folder_from(GetSystemWindowsDirectoryW).map(|folder| folder.join("Temp"));
    windows.filter(|_| has_more_than_usual()).unwrap_or_else(std::env::temp_dir)
}

/// Windows deletes it when it starts the next time. Only administrators can ask for that.
pub(crate) fn remove_later(file: &Path) {
    if is_administrator() && can_be_administrator() {
        let _ = as_administrator(|| unsafe { MoveFileExW(&HSTRING::from(file), PCWSTR::null(), MOVEFILE_DELAY_UNTIL_REBOOT) });
    }
}

/// Shows the question of Windows, and waits until the program that got the rights has ended.
pub(crate) fn elevate(program: &Kept, command: &str) -> Result<Elevated> {
    /// The program shows what went wrong for a minute.
    const TIME: Duration = Duration::from_secs(150);
    let failed = |e: &dyn std::fmt::Display| Error::new(ErrorKind::Failed, format!("Could not ask for administrator rights: {e}."));
    // Windows takes a path here, and no open file. Until that program has ended, the path can only lead to this one.
    let (place, held) = program.place().map_err(|e| failed(&e))?;
    let (file, command) = (HSTRING::from(place), HSTRING::from(command));
    let ask = move || {
        let mut info = SHELLEXECUTEINFOW {
            cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
            fMask: SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC | SEE_MASK_FLAG_NO_UI,
            lpVerb: w!("runas"),
            lpFile: PCWSTR(file.as_ptr()),
            lpParameters: PCWSTR(command.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe {
            match ShellExecuteExW(&mut info) {
                Err(e) if e.code() == ERROR_CANCELLED.to_hresult() => return Ok(Elevated::Declined),
                done => done?,
            }
            let process = Owned::new(info.hProcess);
            if WaitForSingleObject(*process, TIME.as_millis() as u32) != WAIT_OBJECT_0 {
                return Err(ERROR_TIMEOUT.into());
            }
            let mut code = 1;
            GetExitCodeProcess(*process, &mut code)?;
            Ok(if code == 0 { Elevated::Done } else { Elevated::Failed })
        }
    };
    let result = apps::on_new_shell_thread(ask).join();
    drop(held);
    result.map_err(|_| failed(&"it broke off"))?.map_err(|e| refused("Could not ask for administrator rights.", e))
}

/// The desktop, for a server with administrator rights. It uses them for everything that reaches for the windows of other
/// programs, and for nothing else.
pub struct AsAdministrator(Desktop);

impl AsAdministrator {
    pub fn new(desktop: Desktop) -> Self {
        Self(desktop)
    }
    /// What its server has besides.
    pub fn given(setup: &Setup) -> Given {
        let starter = Box::new(|launch: &Launch| as_administrator(|| apps::launch_as_administrator(launch)));
        // Without a place for it, no recipe is sealed, and none can be run.
        Given { starter, sealed_recipes: setup.sealed_recipes().unwrap_or_default() }
    }
}

macro_rules! with_rights {
    ($with:ident $trait:ident { $(fn $name:ident($($arg:ident: $type:ty),*) $(-> $result:ty)?;)* }) => {
        impl $trait for AsAdministrator {
            $(fn $name(&self, $($arg: $type),*) $(-> $result)? {
                $with(|| $trait::$name(&self.0, $($arg),*))
            })*
        }
    };
}

with_rights!(as_administrator Screen {
    fn displays() -> Result<Vec<Display>>;
    fn windows() -> Result<Vec<Window>>;
    fn window_at(at: Point) -> Result<Option<WindowId>>;
    fn foreground() -> Result<Option<WindowId>>;
    fn is_own(window: WindowId) -> bool;
    fn focus_window(window: WindowId) -> Result<()>;
    fn change_window(window: WindowId, change: WindowChange) -> Result<()>;
    fn capture(area: Rect) -> Result<Image>;
    fn capture_window(window: WindowId) -> Result<Image>;
});

with_rights!(as_administrator Input {
    fn pointer() -> Result<Point>;
    fn move_pointer(to: Point) -> Result<()>;
    fn mouse(button: MouseButton, press: Press) -> Result<()>;
    fn wheel(vertical: i32, horizontal: i32) -> Result<()>;
    fn key(key: Key, press: Press) -> Result<()>;
    fn character(character: char) -> Result<()>;
    fn person_seen() -> Result<Option<Duration>>;
});

with_rights!(as_administrator Elements {
    fn read(root: Root, scope: Scope) -> Result<Vec<Element>>;
    fn is_at(element: ElementId, at: Point) -> Result<bool>;
    fn locate(element: ElementId) -> Result<Rect>;
    fn act(element: ElementId, action: &ElementAction) -> Result<()>;
    fn press(element: ElementId) -> Result<bool>;
    fn text(root: Root, most: usize) -> Result<Option<Writing>>;
    fn focused() -> Result<Option<Element>>;
    fn path(element: ElementId) -> Result<Vec<Element>>;
    fn path_at(at: Point) -> Result<Vec<Element>>;
    fn forget(elements: &[ElementId]);
});

with_rights!(as_administrator Fields {
    fn field(window: WindowId, element: ElementId) -> Result<Field>;
    fn fill(element: ElementId, value: &str) -> Result<Option<bool>>;
});

with_rights!(as_administrator Reader {
    fn read_picture(picture: &Image) -> Result<Vec<Vec<Word>>>;
});

with_rights!(as_usual Clipboard {
    fn clipboard_text() -> Result<Option<String>>;
    fn set_clipboard_text(text: &str) -> Result<()>;
    fn set_clipboard_files(files: &[PathBuf]) -> Result<()>;
    fn clear_clipboard() -> Result<()>;
});

with_rights!(as_usual Files {
    fn user_folder(folder: UserFolder) -> io::Result<Option<PathBuf>>;
    fn startup_folders() -> io::Result<Vec<PathBuf>>;
    fn file_id(path: &Path) -> io::Result<FileId>;
    fn free_space(folder: &Path) -> io::Result<u64>;
    fn copy_file(from: &Path, source: FileId, to: &Path, go_on: &mut dyn FnMut() -> bool) -> io::Result<()>;
    fn rename_file(from: &Path, to: &Path, replace: bool) -> io::Result<()>;
});

with_rights!(as_usual Seal {
    fn seal(text: &str) -> Result<Vec<u8>>;
    fn open(sealed: &[u8]) -> Option<String>;
    fn user() -> Result<String>;
    fn number(settings: &str) -> Option<String>;
    fn set_number(settings: &str, number: Option<&str>) -> Result<()>;
});

impl Apps for AsAdministrator {
    fn started(&self, pid: u32) -> Option<u64> {
        as_administrator(|| self.0.started(pid))
    }
    /// What a program starts has the same rights, so this is left to one that has only the usual ones.
    fn launch(&self, launch: &Launch) -> Result<Option<u32>> {
        apps::bring_forward();
        let started = ask_helper(launch);
        // To bring the new window to the front, the helper sends an input as well.
        input::count_as_ours();
        started
    }
}

impl Recorder for AsAdministrator {
    fn local_time(&self) -> [u16; 6] {
        self.0.local_time()
    }
    fn record<'a>(&'a self, film: &Film, audience: Arc<dyn Audience>) -> Result<Box<dyn Recording + 'a>> {
        let recording = as_administrator(|| self.0.record(film, audience))?;
        Ok(Box::new(RecordingAsAdministrator(recording)))
    }
}

struct RecordingAsAdministrator<'a>(Box<dyn Recording + 'a>);

impl Recording for RecordingAsAdministrator<'_> {
    fn size(&self) -> (u32, u32) {
        self.0.size()
    }
    fn picture(&mut self) -> Result<View> {
        as_administrator(|| self.0.picture())
    }
    fn repeat(&mut self) -> Result<()> {
        as_administrator(|| self.0.repeat())
    }
    fn finish(self: Box<Self>) -> Result<()> {
        as_administrator(|| self.0.finish())
    }
}

/// Longer than Windows gets for opening something.
const FOR_THE_HELPER: Duration = Duration::from_secs(30);

fn no_helper(error: impl std::fmt::Display) -> Error {
    let text = format!("Could not start anything with the usual rights of the user. Nothing was started. Windows says: {error}");
    Error::new(ErrorKind::Failed, text)
}

/// Starts this program once more, with the usual rights, and lets it start the other one. So everything goes the same way
/// as without administrator rights: programs, shortcuts, documents, addresses and Store apps.
fn ask_helper(launch: &Launch) -> Result<Option<u32>> {
    let (theirs, mut request) = io::pipe().map_err(no_helper)?;
    let (answer, their_answer) = io::pipe().map_err(no_helper)?;
    start_helper(&theirs, &their_answer).map_err(|e| no_helper(e.message().trim()))?;
    // Otherwise nobody would notice when it ends without an answer.
    drop((theirs, their_answer));
    // The line for starting a program has too little room for this.
    writeln!(request, "{}", admin::request(launch)).map_err(no_helper)?;
    let (tell, told) = mpsc::channel();
    thread::spawn(move || {
        admin::usual_from_here_on();
        // Not until the end: a program that it started may keep this open.
        let mut line = String::new();
        let _ = tell.send(BufReader::new(answer).read_line(&mut line).map(|_| line));
    });
    let line = told.recv_timeout(FOR_THE_HELPER).map_err(|_| {
        let text = "Windows is not done with it yet. It may be asking the user something. Look at the screen before trying again.";
        Error::new(ErrorKind::Timeout, text)
    })?;
    admin::read_answer(&line.map_err(no_helper)?).unwrap_or_else(|| Err(no_helper("It ended without an answer.")))
}

fn start_helper(input: &PipeReader, output: &PipeWriter) -> windows::core::Result<()> {
    let [input, output] = [input.as_raw_handle(), output.as_raw_handle()].map(HANDLE);
    for theirs in [input, output] {
        unsafe { SetHandleInformation(theirs, HANDLE_FLAG_INHERIT.0, HANDLE_FLAG_INHERIT)? };
    }
    let start = STARTUPINFOW { dwFlags: STARTF_USESTDHANDLES, hStdInput: input, hStdOutput: output, ..Default::default() };
    start_as_usual(&std::env::current_exe()?, admin::HELPER, start)
}

/// Starts a program of our own with the usual rights, from a program that has more.
pub(crate) fn start_as_usual(program: &Path, arguments: &str, start: STARTUPINFOW) -> windows::core::Result<()> {
    let usual = USUAL.get().ok_or_else(|| windows::core::Error::from(E_ACCESSDENIED))?;
    let start = STARTUPINFOW { cb: size_of::<STARTUPINFOW>() as u32, ..start };
    let mut line: Vec<u16> = format!("\"{}\" {arguments}", program.display()).encode_utf16().chain([0]).collect();
    let program = HSTRING::from(program);
    let mut started = PROCESS_INFORMATION::default();
    as_administrator(|| unsafe {
        let line = Some(PWSTR(line.as_mut_ptr()));
        let folder = HSTRING::from(system_folder().as_path());
        // Without surroundings of its own, it gets the usual ones of the user.
        CreateProcessWithTokenW(
            handle(usual.program),
            CREATE_PROCESS_LOGON_FLAGS(0),
            &program,
            line,
            PROCESS_CREATION_FLAGS(0),
            None,
            &folder,
            &start,
            &mut started,
        )
    })?;
    let _handles = unsafe { (Owned::new(started.hProcess), Owned::new(started.hThread)) };
    Ok(())
}

/// The folder of Windows itself, where nobody else can put a library.
pub(crate) fn system_folder() -> PathBuf {
    folder_from(GetSystemDirectoryW).unwrap_or_else(|| PathBuf::from(r"C:\Windows\System32"))
}

/// The helper: starts what stands in the first line that it is given, and says what came of it. It never does so with
/// administrator rights.
pub fn open_what_is_asked() -> Result<()> {
    let mut line = String::new();
    let read = io::stdin().lock().read_line(&mut line).map_err(no_helper);
    let result = read.and_then(|_| {
        if is_administrator() {
            return Err(denied("This only works without administrator rights. Nothing was started."));
        }
        Desktop::default().launch(&admin::read_request(&line)?)
    });
    let mut out = io::stdout().lock();
    writeln!(out, "{}", admin::answer(&result)).and_then(|()| out.flush()).map_err(no_helper)?;
    result.map(drop)
}

/// For the program that watches over the server: the server with administrator rights, which the Task Scheduler starts.
pub(crate) struct Other<'a> {
    computer: Computer,
    setup: &'a Setup,
    program: PathBuf,
    serving: Lock,
    answering: Lock,
}

impl<'a> Other<'a> {
    /// `None` when there can be no such server.
    pub fn new(setup: &'a Setup) -> Result<Option<Self>> {
        let Some(program) = setup.closed_program() else { return Ok(None) };
        let (serving, answering) = (serving(&setup.root)?, answering(&setup.root)?);
        Ok(Some(Self { computer: Computer::new(setup)?, setup, program, serving, answering }))
    }

    fn runs(&self) -> bool {
        self.serving.is_held()
    }

    /// Whether it serves from now on, or why it does not although it should.
    pub fn start(&self) -> std::result::Result<bool, String> {
        /// It may wait for the taskbar first, but that counts as running.
        const TO_START: Duration = Duration::from_secs(15);
        if !self.program.exists() {
            return Ok(false);
        }
        match is_wanted(&self.setup.settings(), &UserSeal) {
            Wanted::No => {
                // An earlier change broke off. The copy there notices that nobody wants it, and takes itself away.
                let _ = self.computer.start_task(&self.setup.admin_task());
                return Ok(false);
            }
            Wanted::Unsure => return Err("There is no valid yes to Bypass.".into()),
            Wanted::Yes if self.runs() => return Ok(true),
            Wanted::Yes => {}
        }
        let is_this_version = std::env::current_exe().and_then(|me| Ok(fs::read(me)? == fs::read(&self.program)?));
        if !is_this_version.is_ok_and(|is| is) {
            return Err("The copy with administrator rights is another version.".into());
        }
        self.computer.start_task(&self.setup.admin_task()).map_err(|e| e.message)?;
        let end = Instant::now() + TO_START;
        while Instant::now() < end {
            if self.runs() {
                return Ok(true);
            }
            thread::sleep(LOOK_AGAIN);
        }
        Err("The Task Scheduler did not start the server with administrator rights.".into())
    }

    /// Waits for its end, and returns for how long it served. `None` when `ending` came first.
    pub fn wait(&self, ending: &Ending) -> Option<Option<Duration>> {
        /// It may wait for the taskbar first.
        const TO_SERVE: Duration = FOR_THE_SHELL.saturating_add(Duration::from_secs(30));
        let started = Instant::now();
        let mut since = None;
        loop {
            match ending.or(self.serving.handle(), if since.is_some() { Duration::MAX } else { LOOK_AGAIN * 5 }) {
                First::End => {
                    self.end_gently();
                    return None;
                }
                First::Other => {
                    self.serving.free();
                    return Some(since.map(|since: Instant| since.elapsed()));
                }
                First::Nothing if self.answering.is_held() => since = Some(Instant::now()),
                First::Nothing if started.elapsed() > TO_SERVE => {
                    self.end_gently();
                    return Some(None);
                }
                First::Nothing => {}
            }
        }
    }

    /// Lets it finish what it is doing. Windows does not let a program without administrator rights do more than that.
    fn end_gently(&self) {
        let ours = self.computer.processes().unwrap_or_default().into_iter().filter(|process| self.setup.has_rights(process));
        for process in ours {
            self.computer.ask_to_end(process.pid);
        }
        if self.serving.take(Duration::from_secs(6)) {
            self.serving.free();
        }
    }
}
