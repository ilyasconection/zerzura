//! What installing needs from Windows, and what keeps the server running afterwards.

use std::any::Any;
use std::ffi::c_void;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, Write};
use std::net::IpAddr;
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::json;
use windows::Media::Ocr::OcrEngine;
use windows::Win32::Foundation::*;
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
use windows::Win32::Security::Cryptography::{CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    FILE_NAME_NORMALIZED, FILE_SHARE_DELETE, FILE_SHARE_MODE, FILE_SHARE_READ, GetFinalPathNameByHandleW,
};
use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::System::JobObjects::*;
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows::Win32::System::Registry::*;
use windows::Win32::System::TaskScheduler::*;
use windows::Win32::System::Threading::*;
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::Shell::{CommandLineToArgvW, FOLDERID_LocalAppData};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, HRESULT, HSTRING, Owned, PCWSTR, w};
use zerzura_core::admin::{Elevated, Turns, as_administrator, as_usual, is_usual};
use zerzura_core::config::Config;
use zerzura_core::consent::{Choice, Seal};
use zerzura_core::install::{self, Entry, Finished, Held, PROGRAM, Pick, Process, Reply, Setup, System, TIME_TO_PICK, Which};
use zerzura_core::log::Log;
use zerzura_core::platform::FileId;
use zerzura_core::session::OpenWindow;
use zerzura_core::update::{Installer, Updates, fetch, fingerprint};
use zerzura_core::{Error, ErrorKind, Result, server};

use crate::files::{exact_id, known_folder};
use crate::remote::{command_line, programs};
use crate::{admin, apps, refused, rules};

/// Shows no window, not even for a moment.
const NO_WINDOW: u32 = CREATE_NO_WINDOW.0;
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// Where Zerzura is installed for the user who is signed in.
pub fn setup(version: &str) -> Result<Setup> {
    let folder = known_folder(&FOLDERID_LocalAppData)
        .map_err(|e| Error::new(ErrorKind::Failed, format!("Windows does not tell where the programs of this user belong: {e}.")))?;
    let setup = Setup::new(folder.join("Zerzura"), "Zerzura", version);
    Ok(match admin::closed_folder() {
        Some(closed) => setup.closed_in(closed),
        None => setup,
    })
}

/// Only commands reach what is kept there, and no tool can write it.
const OWN_KEY: PCWSTR = w!(r"Software\Zerzura");

/// Seals so that only the same user on the same computer can open it.
pub struct UserSeal;

impl Seal for UserSeal {
    fn seal(&self, text: &str) -> Result<Vec<u8>> {
        let sealed = through_windows(text.as_bytes(), |input, purpose, output| unsafe {
            CryptProtectData(input, PCWSTR::null(), Some(purpose), None, None, CRYPTPROTECT_UI_FORBIDDEN, output)
        });
        sealed.map_err(|e| refused("Could not seal your choice.", e))
    }

    fn open(&self, sealed: &[u8]) -> Option<String> {
        let opened = through_windows(sealed, |input, purpose, output| unsafe {
            CryptUnprotectData(input, None, Some(purpose), None, None, CRYPTPROTECT_UI_FORBIDDEN, output)
        });
        String::from_utf8(opened.ok()?).ok()
    }

    fn number(&self, settings: &str) -> Option<String> {
        let mut number = [0u16; 128];
        let mut size = size_of_val(&number) as u32;
        let (value, into) = (HSTRING::from(settings), Some(number.as_mut_ptr().cast()));
        let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, OWN_KEY, &value, RRF_RT_REG_SZ, None, into, Some(&mut size)) };
        read.is_ok().then(|| apps::text(&number))
    }

    fn set_number(&self, settings: &str, number: Option<&str>) -> Result<()> {
        let value = HSTRING::from(settings);
        let set = || match number {
            Some(number) => {
                let bytes: Vec<u8> = number.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
                unsafe { RegSetKeyValueW(HKEY_CURRENT_USER, OWN_KEY, &value, REG_SZ.0, Some(bytes.as_ptr().cast()), bytes.len() as u32) }
                    .ok()?;
                // Windows writes it to the disk later on, and without it nothing that was sealed can be opened after a power cut.
                let mut key = HKEY::default();
                unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, OWN_KEY, None, KEY_QUERY_VALUE, &mut key) }.ok()?;
                let key = unsafe { Owned::new(key) };
                unsafe { RegFlushKey(*key) }.ok()
            }
            None => unless_missing(unsafe { RegDeleteKeyValueW(HKEY_CURRENT_USER, OWN_KEY, &value) }.ok()).map(drop),
        };
        set().map_err(|e| refused("Windows could not keep your choice.", e))
    }

    /// The number of the account. Its name can be given to another one.
    fn user(&self) -> Result<String> {
        let ask = || admin::user_of(*admin::token_of(unsafe { GetCurrentProcess() }, TOKEN_QUERY)?);
        ask().map_err(|e| refused("Windows does not tell who is signed in.", e))
    }
}

type Blob = CRYPT_INTEGER_BLOB;

fn through_windows(
    bytes: &[u8],
    work: impl FnOnce(*const Blob, *const Blob, *mut Blob) -> windows::core::Result<()>,
) -> windows::core::Result<Vec<u8>> {
    // Other programs of this user can open a seal too, but not by accident.
    const PURPOSE: &[u8] = b"Zerzura: the user agreed to Bypass";
    let blob = |bytes: &[u8]| Blob { cbData: bytes.len() as u32, pbData: bytes.as_ptr().cast_mut() };
    let mut output = Blob::default();
    work(&blob(bytes), &blob(PURPOSE), &mut output)?;
    if output.pbData.is_null() {
        return Ok(Vec::new());
    }
    unsafe {
        let result = std::slice::from_raw_parts(output.pbData, output.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(output.pbData.cast())));
        Ok(result)
    }
}

fn milliseconds(time: Duration) -> u32 {
    time.as_millis().try_into().unwrap_or(INFINITE)
}

/// Who may do what with something new, in the language of Windows for that.
pub(crate) struct Descriptor(PSECURITY_DESCRIPTOR);

impl Descriptor {
    pub fn new(rights: &str) -> Result<Self> {
        let mut result = PSECURITY_DESCRIPTOR::default();
        unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(&HSTRING::from(rights), SDDL_REVISION_1, &mut result, None) }
            .map_err(|e| refused("Could not say who may use something.", e))?;
        Ok(Self(result))
    }
    /// Lets every program of this user in, with or without administrator rights. Otherwise what an administrator makes is
    /// closed to the programs that have only the usual ones.
    fn for_the_user() -> Result<Self> {
        Self::new(&format!("D:(A;;GA;;;{})(A;;GA;;;BA)(A;;GA;;;SY)S:(ML;;NW;;;ME)", UserSeal.user()?))
    }
    pub fn attributes(&self) -> SECURITY_ATTRIBUTES {
        SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: self.0.0,
            bInheritHandle: false.into(),
        }
    }
}

impl Drop for Descriptor {
    fn drop(&mut self) {
        unsafe { LocalFree(Some(HLOCAL(self.0.0))) };
    }
}

/// Held by one program at a time, and free again when that one dies.
pub(crate) struct Lock(Owned<HANDLE>);

impl Lock {
    pub fn new(purpose: &str, root: &Path) -> Result<Self> {
        // Must stay the same in every version. A name can have 260 characters, and only one backslash.
        let place = root.display().to_string().replace('\\', "/").to_lowercase();
        let start = place.char_indices().rev().nth(199).map_or(0, |(at, _)| at);
        let name = HSTRING::from(format!(r"Local\Zerzura {purpose} {}", &place[start..]));
        let rights = Descriptor::for_the_user()?;
        // Asking for more would fail when it was made by a program with administrator rights.
        let access = SYNCHRONIZATION_SYNCHRONIZE.0 | MUTEX_MODIFY_STATE.0;
        let lock = unsafe { CreateMutexExW(Some(&rights.attributes()), &name, 0, access) };
        let lock = lock.map_err(|e| refused("Could not make a lock.", e))?;
        Ok(Self(unsafe { Owned::new(lock) }))
    }
    pub fn take(&self, patience: Duration) -> bool {
        matches!(unsafe { WaitForSingleObject(*self.0, milliseconds(patience)) }, WAIT_OBJECT_0 | WAIT_ABANDONED)
    }
    pub fn free(&self) {
        let _ = unsafe { ReleaseMutex(*self.0) };
    }
    pub fn is_held(&self) -> bool {
        let is_free = self.take(Duration::ZERO);
        if is_free {
            self.free();
        }
        !is_free
    }
    pub fn handle(&self) -> HANDLE {
        *self.0
    }
}

/// A sign that any program of this user can give to another one.
struct Signal(Owned<HANDLE>);

impl Signal {
    /// `END` and `WAKE` must stay the same in every version.
    const END: &str = "end";
    const WAKE: &str = "wake";

    fn name(what: &str, pid: u32) -> HSTRING {
        format!(r"Local\Zerzura {what} {pid}").into()
    }
    fn new(what: &str, stays: bool) -> Result<Self> {
        let rights = Descriptor::for_the_user()?;
        let event = unsafe { CreateEventW(Some(&rights.attributes()), stays, false, &Self::name(what, std::process::id())) };
        Ok(Self(unsafe { Owned::new(event.map_err(|e| refused("Could not make a signal.", e))?) }))
    }
    /// `false` when that program does not wait for it.
    fn give(what: &str, pid: u32) -> bool {
        unsafe {
            let event = OpenEventW(EVENT_MODIFY_STATE, false, &Self::name(what, pid)).map(|event| Owned::new(event));
            event.is_ok_and(|event| SetEvent(*event).is_ok())
        }
    }
}

/// Lets other programs of this user ask this one to end, so it can let go of keys and the mouse first.
pub struct Ending(Signal);

impl Ending {
    pub fn new() -> Result<Self> {
        Signal::new(Signal::END, true).map(Self)
    }
    pub fn wait(&self) {
        let _ = unsafe { WaitForSingleObject(*self.0.0, INFINITE) };
    }
    pub(crate) fn is_given(&self) -> bool {
        unsafe { WaitForSingleObject(*self.0.0, 0) == WAIT_OBJECT_0 }
    }
    /// What comes first: the end, `other`, or neither of them within `time`.
    pub(crate) fn or(&self, other: HANDLE, time: Duration) -> First {
        match unsafe { WaitForMultipleObjects(&[*self.0.0, other], false, milliseconds(time)) } {
            WAIT_OBJECT_0 => First::End,
            WAIT_TIMEOUT => First::Nothing,
            _ => First::Other,
        }
    }
}

#[derive(PartialEq, Eq)]
pub(crate) enum First {
    End,
    Other,
    Nothing,
}

/// The computer that Zerzura is installed on. Stays on the thread that made it.
pub struct Computer {
    installing: Lock,
}

impl Computer {
    pub fn new(setup: &Setup) -> Result<Self> {
        // For the Task Scheduler. It also works when this thread was set up in another way before.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let computer = Self { installing: Lock::new("installing", &setup.root)? };
        remove_what_stepped_aside(&setup.root);
        Ok(computer)
    }
}

/// See [`step_aside`]. One that still runs stays.
fn remove_what_stepped_aside(root: &Path) {
    let is_one = |name: &str| name.strip_prefix(ASIDE_START).and_then(|name| name.strip_suffix(ASIDE_END)?.parse::<u32>().ok()).is_some();
    let clean = |folder: PathBuf| {
        let files = fs::read_dir(folder).into_iter().flatten().flatten();
        for file in files.filter(|file| file.file_name().to_str().is_some_and(is_one)) {
            let _ = fs::remove_file(file.path());
        }
    };
    if admin::is_administrator() {
        as_administrator(|| clean(admin::temporary_folder()));
    }
    // What the user can change is no place to remove something with more rights than they have.
    if !admin::has_more_than_usual() {
        [std::env::temp_dir(), root.into()].into_iter().for_each(clean);
    }
}

/// Virus scanners, and programs that are just ending, keep a file for a moment.
fn patiently<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    const KEPT: [WIN32_ERROR; 4] = [ERROR_ACCESS_DENIED, ERROR_SHARING_VIOLATION, ERROR_LOCK_VIOLATION, ERROR_DIR_NOT_EMPTY];
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match work() {
            Err(e) if KEPT.iter().any(|code| e.raw_os_error() == Some(code.0 as i32)) && Instant::now() < end => thread::sleep(LOOK_AGAIN),
            done => return done,
        }
    }
}

/// See [`copy_open`].
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    // Otherwise a link could lead to what only administrators may read, and the copy would show it to everybody.
    copy_open(&as_usual(|| File::open(from))?, to)
}

/// Copies the contents only, not the mark that a file came from the internet, and waits until they are on the disk.
fn copy_open(mut from: &File, to: &Path) -> io::Result<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    let mut to = File::create(to)?;
    io::copy(&mut from, &mut to)?;
    to.sync_all()
}

/// Others can still read it, but nobody can change, move or replace it for as long as it is open.
fn open_for_reading(file: &Path) -> io::Result<File> {
    OpenOptions::new().read(true).share_mode(FILE_SHARE_READ.0).open(file)
}

/// An open program that others can still read, but nobody can change, move or replace. What is done with it is done with
/// this open file. A path only counts once it was seen to lead back to it: see [`Kept::place`].
pub(crate) struct Kept {
    file: File,
    id: FileId,
    share: FILE_SHARE_MODE,
}

impl Kept {
    fn open(program: Which) -> io::Result<Self> {
        match program {
            Which::Running => Self::running(),
            Which::At(file) => Self::with(file, FILE_SHARE_READ),
            Which::Closed(file) => Self::with(file, FILE_SHARE_READ | FILE_SHARE_DELETE),
        }
    }

    fn with(file: &Path, share: FILE_SHARE_MODE) -> io::Result<Self> {
        let file = OpenOptions::new().read(true).share_mode(share.0).open(file)?;
        Ok(Self { id: exact_id(&file)?, file, share })
    }

    /// The file that this program was started from. Windows knows where it is now, also when it was moved and another
    /// one put in its place.
    fn running() -> io::Result<Self> {
        let place = || exact_path(&apps::image_of(unsafe { GetCurrentProcess() })?);
        let before = place()?;
        let kept = Self::with(Path::new(&before), FILE_SHARE_READ)?;
        // It could have been moved before it was open, but not from here on.
        if place()? == before && kept.leads_back(&before)? { Ok(kept) } else { Err(moved()) }
    }

    fn leads_back(&self, path: &str) -> io::Result<bool> {
        Ok(Self::with(Path::new(path), self.share)?.id == self.id)
    }

    /// Where it lies, without any link on the way. Windows starts exactly this file from there, for as long as both
    /// results are kept.
    pub(crate) fn place(&self) -> io::Result<(String, Self)> {
        let mut path = vec![0u16; 32 * 1024];
        let length = unsafe { GetFinalPathNameByHandleW(HANDLE(self.file.as_raw_handle()), &mut path, FILE_NAME_NORMALIZED) } as usize;
        let path = exact_path(path.get(..length).filter(|path| !path.is_empty()).ok_or_else(io::Error::last_os_error)?)?;
        let there = Self::with(Path::new(&path), self.share)?;
        if there.id == self.id { Ok((path, there)) } else { Err(moved()) }
    }

    /// Whether this program runs from there.
    pub(crate) fn is_running_from(program: &Path) -> io::Result<bool> {
        let (me, it) = (Self::running()?, Self::open(Which::Closed(program))?);
        // A file can have several names, so the place counts too.
        Ok(me.id == it.id && me.place()?.0 == it.place()?.0)
    }
}

fn moved() -> io::Error {
    io::Error::new(io::ErrorKind::ResourceBusy, "another file took its place just now")
}

/// The path as text, but only when Windows takes it as it is.
fn exact_path(path: &[u16]) -> io::Result<String> {
    let path = String::from_utf16(path).map(|path| rules::everyday_path(&path));
    // Asks Windows itself too, which knows more names that it changes.
    let is_kept =
        |path: &String| rules::is_exact_path(path) && std::path::absolute(path).is_ok_and(|same| same.as_os_str() == path.as_str());
    path.ok().filter(is_kept).ok_or_else(|| {
        let text = "Windows would change the name of its folder on the way, or it is not on a disk of this computer";
        io::Error::new(io::ErrorKind::InvalidFilename, text)
    })
}

fn beside(file: &Path, end: &str) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Where this program lies since it stepped aside.
static ASIDE: OnceLock<PathBuf> = OnceLock::new();
const ASIDE_START: &str = "zerzura-";
const ASIDE_END: &str = ".old";

fn my_file() -> io::Result<PathBuf> {
    ASIDE.get().cloned().map_or_else(std::env::current_exe, Ok)
}

/// Windows does not let go of a running program, but it lets it move. So when this one runs from `folder`, or is that
/// file, a copy takes its place there, and that can be replaced or removed. The next installation removes this one.
fn step_aside(folder: &Path) -> io::Result<()> {
    let me = my_file()?;
    let lies_there = || Some(fs::canonicalize(&me).ok()?.starts_with(fs::canonicalize(folder).ok()?));
    if lies_there() != Some(true) {
        return Ok(());
    }
    let name = format!("{ASIDE_START}{}{ASIDE_END}", std::process::id());
    let (copied, near) = (beside(&me, ".new"), folder.with_file_name(&name));
    copy(&me, &copied)?;
    // A file can only move on its own disk, and the folder for temporary files may be on another one.
    let aside = [admin::temporary_folder().join(name), near].into_iter().find(|aside| fs::rename(&me, aside).is_ok());
    let Some(aside) = aside else {
        let _ = fs::remove_file(copied);
        return Err(io::Error::new(io::ErrorKind::ResourceBusy, "this program runs from there and could not be moved"));
    };
    admin::remove_later(&aside);
    let _ = ASIDE.set(aside);
    patiently(|| fs::rename(&copied, &me))
}

impl Seal for Computer {
    fn seal(&self, text: &str) -> Result<Vec<u8>> {
        UserSeal.seal(text)
    }
    fn open(&self, sealed: &[u8]) -> Option<String> {
        UserSeal.open(sealed)
    }
    fn user(&self) -> Result<String> {
        UserSeal.user()
    }
    fn number(&self, settings: &str) -> Option<String> {
        UserSeal.number(settings)
    }
    fn set_number(&self, settings: &str, number: Option<&str>) -> Result<()> {
        UserSeal.set_number(settings, number)
    }
}

impl System for Computer {
    fn hold(&self) -> Result<()> {
        if self.installing.take(Duration::from_secs(2)) {
            return Ok(());
        }
        let text = "Zerzura is being installed or changed in another window right now. Nothing was done. Finish that first.";
        Err(Error::new(ErrorKind::Failed, text))
    }
    fn let_go(&self) {
        self.installing.free();
    }

    fn read(&self, file: &Path) -> io::Result<String> {
        patiently(|| fs::read_to_string(file))
    }
    fn write(&self, file: &Path, contents: &[u8]) -> io::Result<()> {
        if let Some(folder) = file.parent() {
            fs::create_dir_all(folder)?;
        }
        let new = beside(file, ".new");
        let write = || {
            let mut file = File::create(&new)?;
            file.write_all(contents)?;
            file.sync_all()
        };
        let done = patiently(write).and_then(|()| patiently(|| fs::rename(&new, file)));
        if done.is_err() {
            let _ = fs::remove_file(&new);
        }
        done
    }
    fn exists(&self, path: &Path) -> bool {
        path.symlink_metadata().is_ok()
    }
    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        crate::files::file_id(path)
    }
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        step_aside(from)?;
        step_aside(to)?;
        if let Some(folder) = to.parent() {
            fs::create_dir_all(folder)?;
        }
        patiently(|| fs::rename(from, to))
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        step_aside(path)?;
        let remove = || match path.symlink_metadata() {
            Ok(about) if about.is_dir() => fs::remove_dir_all(path),
            Ok(_) => fs::remove_file(path),
            Err(e) => Err(e),
        };
        match patiently(remove) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            done => done,
        }
    }
    fn remove_empty(&self, folder: &Path) -> io::Result<()> {
        let is_in_use = || fs::read_dir(folder).is_ok_and(|mut files| files.next().is_some());
        patiently(|| match fs::remove_dir(folder) {
            Err(e) if e.kind() == io::ErrorKind::NotFound || is_in_use() => Ok(()),
            done => done,
        })
    }
    fn remove_others(&self, file: &Path) -> io::Result<()> {
        let Some(folder) = file.parent() else { return Ok(()) };
        for other in fs::read_dir(folder)? {
            let other = other?;
            if file.file_name().is_none_or(|name| !name.eq_ignore_ascii_case(other.file_name())) {
                self.remove(&other.path())?;
            }
        }
        Ok(())
    }
    fn copy(&self, from: Option<&Path>, to: &Path) -> io::Result<()> {
        copy(&from.map_or_else(my_file, |from| Ok(from.into()))?, to)
    }

    fn task(&self, name: &str) -> Result<Option<String>> {
        let read = || unsafe { tasks()?.GetTask(&BSTR::from(name))?.Xml() };
        unless_missing(as_administrator(read))
            .map(|xml| xml.map(|xml| String::from_utf16_lossy(&xml)))
            .map_err(|e| refused("Could not look at the task.", e))
    }
    fn set_task(&self, name: &str, definition: &str) -> Result<()> {
        let (name, definition, none) = (BSTR::from(name), BSTR::from(definition), VARIANT::default());
        // Without this, only an administrator could change what an administrator made, so no update would work.
        let rights = if admin::is_administrator() {
            VARIANT::from(BSTR::from(format!("D:(A;;FA;;;{})(A;;FA;;;BA)(A;;FA;;;SY)", self.user()?)))
        } else {
            VARIANT::default()
        };
        let set = || unsafe {
            tasks()?.RegisterTask(&name, &definition, TASK_CREATE_OR_UPDATE.0, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &rights)
        };
        as_administrator(set).map(drop).map_err(|e| refused("Could not make the task that starts Zerzura when you sign in.", e))
    }
    fn remove_task(&self, name: &str) -> Result<()> {
        let remove = || unsafe { tasks()?.DeleteTask(&BSTR::from(name), 0) };
        unless_missing(as_administrator(remove)).map(drop).map_err(|e| refused("Could not remove the task that starts Zerzura.", e))
    }
    fn start_task(&self, name: &str) -> Result<()> {
        let start = || unsafe {
            let task = tasks()?.GetTask(&BSTR::from(name))?;
            // It notices a little later that its program ended, and does not start a second one until then.
            let end = Instant::now() + Duration::from_secs(5);
            while task.State()? == TASK_STATE_RUNNING && Instant::now() < end {
                thread::sleep(LOOK_AGAIN);
            }
            task.Run(&VARIANT::default())
        };
        as_administrator(start).map(drop).map_err(|e| refused("Could not start the task that starts Zerzura.", e))
    }

    fn processes(&self) -> Result<Vec<Process>> {
        as_administrator(|| {
            let pids =
                programs(|program| program.ProcessId).map_err(|e| refused("Windows does not tell which programs are running.", e))?;
            Ok(pids.into_iter().filter(|pid| *pid != std::process::id()).filter_map(look_at).collect())
        })
    }
    fn ask_to_end(&self, pid: u32) -> bool {
        Signal::give(Signal::END, pid)
    }
    fn wake(&self, pid: u32) {
        Signal::give(Signal::WAKE, pid);
    }
    fn end(&self, pid: u32) -> Result<()> {
        let end = || unsafe {
            let process = Owned::new(OpenProcess(PROCESS_TERMINATE, false, pid)?);
            TerminateProcess(*process, 1)
        };
        match as_administrator(end) {
            // It is gone already.
            Err(e) if e.code() == ERROR_INVALID_PARAMETER.to_hresult() => Ok(()),
            done => done.map_err(|e| refused("Could not end a program.", e)),
        }
    }

    fn ports(&self, pid: u32) -> Result<Vec<(String, u16)>> {
        listening(pid).map_err(|e| refused("Windows does not tell where Zerzura listens.", e))
    }
    fn take_port(&self, host: &str, port: u16) -> Result<Box<dyn Any>> {
        let end = Instant::now() + Duration::from_secs(2);
        let mut taken = loop {
            match server::listen(host, port) {
                Err(_) if Instant::now() < end => thread::sleep(LOOK_AGAIN),
                done => break vec![done?],
            }
        };
        // Windows lets another program listen on one address while this one listens on all, and `localhost` has two.
        let is_here = host.parse::<IpAddr>().map_or(host.eq_ignore_ascii_case("localhost"), |at| at.is_loopback() || at.is_unspecified());
        for near in ["127.0.0.1", "::1"].into_iter().filter(|near| is_here && *near != host) {
            match server::listen(near, port) {
                Ok(also) => taken.push(also),
                // This computer may not have such an address. What matters is that no other server answers there.
                Err(e) if matches!(install::ask_server(near, port), Reply::Status(_)) => return Err(e),
                Err(_) => {}
            }
        }
        Ok(Box::new(taken))
    }
    fn ask_server(&self, host: &str, port: u16) -> Reply {
        install::ask_server(host, port)
    }

    fn pick(&self, pick: &Pick) -> Option<usize> {
        show(pick, TIME_TO_PICK)
    }
    fn language(&self) -> String {
        const INDONESIAN: u16 = 0x21;
        let language = unsafe { GetUserDefaultUILanguage() } & 0x3FF;
        if language == INDONESIAN { "id" } else { "en" }.into()
    }

    fn show_in_apps(&self, entry: &Entry) -> Result<()> {
        write_entry(entry).map_err(|e| refused("Zerzura could not be added to the list of installed apps.", e))
    }
    fn shown_version(&self, name: &str) -> Option<String> {
        let key = HSTRING::from(format!(r"{APPS}\{name}"));
        let mut version = [0u16; 64];
        let mut size = size_of_val(&version) as u32;
        let (value, into) = (w!("DisplayVersion"), Some(version.as_mut_ptr().cast()));
        let read = unsafe { RegGetValueW(HKEY_CURRENT_USER, &key, value, RRF_RT_REG_SZ, None, into, Some(&mut size)) };
        read.is_ok().then(|| apps::text(&version))
    }
    fn hide_from_apps(&self, name: &str) -> Result<()> {
        let key = HSTRING::from(format!(r"{APPS}\{name}"));
        unless_missing(unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, &key) }.ok())
            .map(drop)
            .map_err(|e| refused("Zerzura could not be taken off the list of installed apps.", e))
    }

    fn sleep(&self, time: Duration) {
        thread::sleep(time);
    }

    fn choice(&self, settings: &Path) -> Choice {
        Choice::read(settings, self)
    }
    fn is_administrator(&self) -> bool {
        admin::is_administrator()
    }
    fn can_be_administrator(&self) -> bool {
        // Not from a program that could not find the usual rights: see `admin::before_a_change`.
        admin::can_be_administrator() && !admin::has_more_than_usual()
    }
    fn hold_program(&self, program: Which) -> io::Result<Held> {
        let kept = Kept::open(program)?;
        Ok(Held { sha256: fingerprint(&mut &kept.file)?, file: Box::new(kept) })
    }
    fn copy_held(&self, program: &Held, to: &Path) -> io::Result<()> {
        let mut file = &program.file.downcast_ref::<Kept>().ok_or(io::ErrorKind::InvalidInput)?.file;
        file.rewind()?;
        copy_open(file, to)
    }
    fn elevate(&self, program: &Held, command: &str) -> Result<Elevated> {
        let missing = || Error::new(ErrorKind::Failed, "The program is not open, so it gets no administrator rights. Nothing was changed.");
        admin::elevate(program.file.downcast_ref().ok_or_else(missing)?, command)
    }
    fn rights(&self, path: &Path) -> Result<String> {
        admin::rights_of(path)
    }
    fn task_rights(&self, name: &str) -> Result<String> {
        /// The owner, and who may do what.
        const PARTS: i32 = 5;
        let read = || unsafe { tasks()?.GetTask(&BSTR::from(name))?.GetSecurityDescriptor(PARTS) };
        as_administrator(read).map(|text| String::from_utf16_lossy(&text)).map_err(|e| refused("Could not see who may change the task.", e))
    }
    fn make_closed_folder(&self, folder: &Path) -> Result<()> {
        admin::make_closed_folder(folder)
    }
    fn set_closed_task(&self, name: &str, definition: &str) -> Result<()> {
        let (name, definition, none) = (BSTR::from(name), BSTR::from(definition), VARIANT::default());
        let rights = VARIANT::from(BSTR::from(admin::closed_task(&self.user()?)));
        // Only a new one, because the owner of an old one stays.
        let how = TASK_CREATE.0 | TASK_DONT_ADD_PRINCIPAL_ACE.0;
        let set = || unsafe { tasks()?.RegisterTask(&name, &definition, how, &none, &none, TASK_LOGON_INTERACTIVE_TOKEN, &rights) };
        as_administrator(set).map(drop).map_err(|e| refused("Could not make the task that starts Zerzura as administrator.", e))
    }
}

/// The addresses where this program waits for others.
fn listening(pid: u32) -> windows::core::Result<Vec<(String, u16)>> {
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetExtendedTcpTable(table: *mut c_void, size: *mut u32, order: BOOL, family: u32, class: u32, reserved: u32) -> u32;
    }
    const LISTENING: u32 = 3;
    let mut found = Vec::new();
    // The family, how many numbers one row has, and where its address, its port and its program stand in it.
    for (family, row, address, port, program) in [(2, 6, 1..2, 2, 5), (23, 14, 0..4, 5, 13)] {
        let mut table = vec![0u32; 1024];
        loop {
            let mut size = size_of_val(&table[..]) as u32;
            let done = unsafe { GetExtendedTcpTable(table.as_mut_ptr().cast(), &mut size, false.into(), family, LISTENING, 0) };
            match WIN32_ERROR(done) {
                ERROR_INSUFFICIENT_BUFFER => table.resize(size as usize / 4 + 256, 0),
                done => break done.ok()?,
            }
        }
        let count = table[0] as usize;
        for row in table[1..].chunks_exact(row).take(count).filter(|row| row[program] == pid) {
            let bytes: Vec<u8> = row[address.clone()].iter().flat_map(|part| part.to_ne_bytes()).collect();
            let four = <[u8; 4]>::try_from(&bytes[..]).map(IpAddr::from);
            let sixteen = <[u8; 16]>::try_from(&bytes[..]).map(IpAddr::from);
            found.extend(four.or(sixteen).ok().map(|host| (host.to_string(), u16::from_be(row[port] as u16))));
        }
    }
    Ok(found)
}

/// The tasks of the user, which need no administrator.
fn tasks() -> windows::core::Result<ITaskFolder> {
    let none = VARIANT::default();
    unsafe {
        let service: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        service.Connect(&none, &none, &none, &none)?;
        service.GetFolder(&BSTR::from(r"\"))
    }
}

fn unless_missing<T>(result: windows::core::Result<T>) -> windows::core::Result<Option<T>> {
    match result {
        Err(e) if e.code() == ERROR_FILE_NOT_FOUND.to_hresult() => Ok(None),
        result => result.map(Some),
    }
}

/// `None` for programs of the system and of other users, and for one that ended meanwhile.
fn look_at(pid: u32) -> Option<Process> {
    let process = unsafe { Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?) };
    let program = apps::program_file(*process)?;
    Some(Process { pid, program, args: command_line(pid).map(|line| split(&line)).unwrap_or_default() })
}

pub(crate) fn split(line: &str) -> Vec<String> {
    // Windows would take an empty line for this program.
    if line.trim().is_empty() {
        return Vec::new();
    }
    let mut count = 0;
    unsafe {
        let list = CommandLineToArgvW(&HSTRING::from(line), &mut count);
        if list.is_null() {
            return Vec::new();
        }
        let args = std::slice::from_raw_parts(list, count as usize).iter().map(|arg| arg.to_hstring().to_string_lossy()).collect();
        LocalFree(Some(HLOCAL(list.cast())));
        args
    }
}

/// What Settings shows under installed apps.
const APPS: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall";

fn write_entry(entry: &Entry) -> windows::core::Result<()> {
    let program = entry.program.display().to_string();
    let folder = entry.program.parent().unwrap_or(&entry.program).display().to_string();
    let size = fs::metadata(&entry.program).map_or(0, |about| about.len() / 1024);
    let mut key = HKEY::default();
    let name = HSTRING::from(format!(r"{APPS}\{}", entry.name));
    unsafe {
        let made = RegCreateKeyExW(HKEY_CURRENT_USER, &name, None, None, REG_OPTION_NON_VOLATILE, KEY_SET_VALUE, None, &mut key, None);
        made.ok()?;
        let key = Owned::new(key);
        for (name, text) in [
            (w!("DisplayName"), entry.name.clone()),
            (w!("DisplayVersion"), entry.version.clone()),
            (w!("DisplayIcon"), program.clone()),
            (w!("Publisher"), "Zerzura".into()),
            (w!("InstallLocation"), folder),
            // The button Modify next to it.
            (w!("ModifyPath"), format!("\"{program}\" mode")),
            (w!("UninstallString"), format!("\"{program}\" uninstall")),
            (w!("QuietUninstallString"), format!("\"{program}\" uninstall --quiet")),
        ] {
            let bytes: Vec<u8> = text.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect();
            RegSetValueExW(*key, name, None, REG_SZ, Some(&bytes)).ok()?;
        }
        for (name, number) in [(w!("NoRepair"), 1), (w!("EstimatedSize"), size as u32)] {
            RegSetValueExW(*key, name, None, REG_DWORD, Some(&number.to_le_bytes())).ok()?;
        }
    }
    Ok(())
}

/// A window of Windows itself, in front of all others. `None` when it was closed or `time` is over.
pub fn show(pick: &Pick, time: Duration) -> Option<usize> {
    const FIRST: i32 = 100;
    let texts: Vec<HSTRING> = pick.choices.iter().map(|(name, about)| format!("{name}\n{about}").trim_end().into()).collect();
    let buttons: Vec<TASKDIALOG_BUTTON> =
        texts.iter().zip(FIRST..).map(|(text, id)| TASKDIALOG_BUTTON { nButtonID: id, pszButtonText: PCWSTR(text.as_ptr()) }).collect();
    let (title, text) = (HSTRING::from(pick.title), HSTRING::from(&pick.text));
    let config = TASKDIALOGCONFIG {
        cbSize: size_of::<TASKDIALOGCONFIG>() as u32,
        dwFlags: TDF_ALLOW_DIALOG_CANCELLATION
            | TDF_CALLBACK_TIMER
            | if buttons.is_empty() { TDF_SIZE_TO_CONTENT } else { TDF_USE_COMMAND_LINKS },
        dwCommonButtons: if buttons.is_empty() { TDCBF_OK_BUTTON } else { TASKDIALOG_COMMON_BUTTON_FLAGS::default() },
        pszWindowTitle: w!("Zerzura"),
        Anonymous1: TASKDIALOGCONFIG_0 { pszMainIcon: if pick.warning { TD_WARNING_ICON } else { PCWSTR::null() } },
        pszMainInstruction: PCWSTR(title.as_ptr()),
        pszContent: PCWSTR(text.as_ptr()),
        cButtons: buttons.len() as u32,
        pButtons: buttons.as_ptr(),
        nDefaultButton: if buttons.is_empty() { IDOK.0 } else { FIRST },
        pfCallback: Some(watch),
        lpCallbackData: milliseconds(time) as isize,
        ..Default::default()
    };
    type TaskDialog = unsafe extern "system" fn(*const TASKDIALOGCONFIG, *mut i32, *mut i32, *mut BOOL) -> HRESULT;
    let mut pressed = 0;
    unsafe {
        // Looked up here, because a program without the right manifest gets an older library that does not have it, and
        // would not even start.
        let library = LoadLibraryW(w!("comctl32.dll")).ok()?;
        let dialog = GetProcAddress(library, windows::core::s!("TaskDialogIndirect"))?;
        let dialog = std::mem::transmute::<unsafe extern "system" fn() -> isize, TaskDialog>(dialog);
        dialog(&config, &mut pressed, std::ptr::null_mut(), std::ptr::null_mut()).ok().ok()?;
    }
    usize::try_from(pressed - FIRST).ok().filter(|choice| *choice < buttons.len())
}

unsafe extern "system" fn watch(window: HWND, event: u32, passed: WPARAM, _: LPARAM, most: isize) -> HRESULT {
    unsafe {
        if event == TDN_CREATED.0 as u32 {
            let _ = SetWindowPos(window, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
            let _ = SetForegroundWindow(window);
        } else if event == TDN_TIMER.0 as u32 && passed.0 >= most as usize {
            SendMessageW(window, TDM_CLICK_BUTTON.0 as u32, Some(WPARAM(IDCANCEL.0 as usize)), None);
        }
    }
    HRESULT(0)
}

/// Whether Windows has a language that it can read writing in pictures with.
pub fn reads_pictures() -> bool {
    OcrEngine::AvailableRecognizerLanguages().and_then(|languages| languages.Size()).is_ok_and(|count| count > 0)
}

/// Whether this program is the one that is installed.
fn is_installed(setup: &Setup) -> bool {
    let Ok(me) = std::env::current_exe().and_then(fs::canonicalize) else { return false };
    let is_me = |program: PathBuf| fs::canonicalize(program).is_ok_and(|program| program == me);
    is_me(setup.program()) || setup.closed_program().is_some_and(is_me)
}

/// Whether this is the installed program, with the settings that belong to it.
pub(crate) fn is_the_installed_server(setup: &Setup, settings: &Path) -> bool {
    let same = || Some(fs::canonicalize(settings).ok()? == fs::canonicalize(setup.settings()).ok()?);
    is_installed(setup) && same() == Some(true)
}

/// Opens the window in which the user chooses the mode, in a program of its own, because the server ends before it
/// shows. Only for the server that is installed: the choice would not count for any other one.
pub fn mode_window(setup: &Setup, settings: &Path) -> Option<OpenWindow> {
    let is_ours = is_the_installed_server(setup, settings);
    let program = setup.program();
    let open = move || {
        start_with_usual_rights(&program, &["mode"])
            .map_err(|e| Error::new(ErrorKind::Failed, format!("Could not start {}: {e}. No window was opened.", program.display())))
    };
    is_ours.then(|| Box::new(open) as OpenWindow)
}

/// Offers newer versions, when there is a folder where they appear. Only for the program that is installed: another copy
/// would replace something else than itself.
pub fn updates(setup: &Setup) -> Option<Updates> {
    if !is_installed(setup) {
        return None;
    }
    let settings = install::read_settings(&setup.settings()).ok()?;
    let source = settings.get("source")?.as_str().filter(|source| !source.is_empty())?;
    Some(Updates::new(source.into(), &setup.version, Box::new(Next { to: setup.update().join(PROGRAM) })))
}

struct Next {
    to: PathBuf,
}

impl Installer for Next {
    fn start(&self, program: &Path, sha256: &str) -> Result<()> {
        let checked = fetch(program, &self.to, sha256, open_for_reading)?;
        // Where the new version comes from is up to everybody who can change the settings, so it never gets more than the
        // usual rights. It asks the user again before the assistant can have others.
        let started = start_with_usual_rights(&self.to, &["install", "--quiet"]);
        drop(checked);
        started.map_err(|e| Error::new(ErrorKind::Failed, format!("Could not start the new version: {e}.")))
    }
}

/// Ends the server together with this program, whatever ends it. What the server starts for the user stays open.
struct Job(Owned<HANDLE>);

impl Job {
    fn new() -> windows::core::Result<Self> {
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_SILENT_BREAKAWAY_OK;
        unsafe {
            let job = Owned::new(CreateJobObjectW(None, None)?);
            let limits: *const c_void = (&raw const limits).cast();
            SetInformationJobObject(
                *job,
                JobObjectExtendedLimitInformation,
                limits,
                size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )?;
            Ok(Self(job))
        }
    }
    fn add(&self, child: &Child) {
        // Without it the server still works. It would only stay when this program is ended by force.
        let _ = unsafe { AssignProcessToJobObject(*self.0, HANDLE(child.as_raw_handle())) };
    }
}

/// Runs the server and starts it again whenever it dies. Returns when it was ended on purpose. With a `setup`, it also
/// ends an installation that broke off: a version that answers stays, and one that does not makes room for the old one.
pub fn keep(settings: &Path, setup: Option<&Setup>) -> Result<()> {
    let root = settings.parent().unwrap_or(settings);
    let ending = Ending::new()?;
    let waking = Signal::new(Signal::WAKE, false)?;
    let keeping = Lock::new("keeping", root)?;
    if !keeping.take(Duration::from_secs(5)) {
        // Another one does it already.
        return Ok(());
    }
    let installing = Lock::new("installing", root)?;
    let log = Log::new(Config::load(settings).ok().and_then(|config| config.log_file));
    let job = Job::new().map_err(|e| refused("Could not prepare to watch over the server.", e))?;
    let mut last = setup.map(LastInstallation::new).transpose()?;
    let other = setup.map(admin::Other::new).transpose()?.flatten();
    let mut turns = Turns::default();
    // Whoever installs it waits for the first start. Any other one waits until they are done.
    let mut is_first = true;
    // While it is being installed or changed, whoever does that decides how it goes on.
    let is_ours_alone = || !installing.is_held();
    loop {
        if !is_first && ending.or(*installing.0, Duration::MAX) == First::End {
            return Ok(());
        }
        let started = Instant::now();
        let is_held = !std::mem::take(&mut is_first);
        // Whoever installs something puts the usual server in its place, and looks at the other one afterwards.
        let is_installing = last.as_ref().is_some_and(|last| last.left.is_some()) || !(is_held || is_ours_alone());
        let may_start = turns.next_may_be_administrator() && !is_installing;
        if let Some(other) = other.as_ref().filter(|_| may_start) {
            match other.start() {
                Ok(true) => {
                    if is_held {
                        installing.free();
                    }
                    let Some(served) = other.wait(&ending) else { return Ok(()) };
                    if is_ours_alone() {
                        let pause = turns.administrator_ended(served);
                        log.write(json!({ "event": "server-ended", "administrator": true, "starts_again_in": pause.as_secs() }));
                        if ending.or(*waking.0, pause) == First::End {
                            return Ok(());
                        }
                    }
                    continue;
                }
                Ok(false) => {}
                Err(reason) => log.write(json!({ "event": "no-administrator", "reason": reason })),
            }
        }
        let mut gave_up = false;
        let child = start_server(settings);
        if is_held {
            installing.free();
        }
        let (code, reason) = match child {
            Ok((mut child, said)) => {
                job.add(&child);
                loop {
                    let is_open = last.as_mut().is_some_and(|last| last.is_open());
                    let time = if is_open { LOOK_AGAIN * 5 } else { Duration::MAX };
                    match ending.or(HANDLE(child.as_raw_handle()), time) {
                        First::End => {
                            end_gently(&mut child);
                            return Ok(());
                        }
                        First::Other => break,
                        First::Nothing => {}
                    }
                    if last.as_ref().is_some_and(|last| last.has_failed()) && is_ours_alone() {
                        end_gently(&mut child);
                        gave_up = true;
                        break;
                    }
                }
                let code = child.wait().ok().and_then(|status| status.code());
                thread::sleep(LOOK_AGAIN);
                let said = said.lock().unwrap_or_else(PoisonError::into_inner);
                // Only this code comes with a reason that is meant to be read. Others may tell what was on the screen.
                (code, if code == Some(1) { String::from_utf8_lossy(&said).trim().to_owned() } else { String::new() })
            }
            Err(e) => (None, format!("It could not be started: {e}.")),
        };
        let is_ours_alone = is_ours_alone();
        let ended_well = code == Some(0) && !gave_up;
        let pause = (is_ours_alone && !ended_well).then(|| match &last {
            Some(last) if last.can_go_back() => LastInstallation::PAUSE,
            _ => turns.usual_ended(started.elapsed()),
        });
        if !ended_well {
            let starts_again_in = pause.map(|pause| pause.as_secs());
            log.write(json!({ "event": "server-ended", "code": code, "reason": reason, "starts_again_in": starts_again_in }));
        }
        if pause.is_some()
            && let Some(broken_off) = last.as_ref().filter(|last| last.has_failed())
        {
            let result = broken_off.go_back();
            let problem = result.as_ref().err().map(|e| e.to_string());
            log.write(json!({ "event": "goes-back", "reason": "The new version does not answer.", "problem": problem }));
            if result.is_ok() {
                return Ok(());
            }
            // Then it goes on as always. The next sign-in or installation tries once more.
            last = None;
        }
        if is_ours_alone && pause.is_none_or(|pause| ending.or(*waking.0, pause) == First::End) {
            return Ok(());
        }
    }
}

/// An installation that broke off, for example because the power failed.
struct LastInstallation<'a> {
    computer: Computer,
    setup: &'a Setup,
    since: Instant,
    /// `None` when there is none, and else whether there is a version to go back to.
    left: Option<bool>,
}

impl<'a> LastInstallation<'a> {
    const PAUSE: Duration = Duration::from_secs(1);

    fn new(setup: &'a Setup) -> Result<Self> {
        let computer = Computer::new(setup)?;
        let left = install::is_unfinished(&computer, setup);
        Ok(Self { computer, setup, since: Instant::now(), left })
    }
    /// Ends it when the server answers.
    fn is_open(&mut self) -> bool {
        if self.left.is_some() && install::confirm(&self.computer, self.setup).unwrap_or(false) {
            self.left = None;
        }
        self.left.is_some()
    }
    fn can_go_back(&self) -> bool {
        self.left == Some(true)
    }
    /// At sign-in, the network may not be ready yet, so this is longer than an installation waits.
    fn has_failed(&self) -> bool {
        self.can_go_back() && self.since.elapsed() >= self.setup.patience * 3
    }
    /// Another program does it, because this one is in the way, and a task does not start again before it ended.
    fn go_back(&self) -> io::Result<()> {
        let program = self.setup.new_program();
        self.computer.copy(None, &program)?;
        in_background(&program, &["finish"])
    }
}

/// Ends an installation that broke off, and writes down what came of it.
pub fn finish(setup: &Setup) -> Result<Finished> {
    let result = install::finish(&Computer::new(setup)?, setup);
    let log = Log::new(Config::load(&setup.settings()).ok().and_then(|config| config.log_file));
    log.write(match &result {
        Ok(done) => json!({ "event": "finished-installation", "result": format!("{done:?}") }),
        Err(e) => json!({ "event": "finished-installation", "error": e.message }),
    });
    result
}

/// None of the arguments may hold a space.
pub(crate) fn start_with_usual_rights(program: &Path, args: &[&str]) -> io::Result<()> {
    if is_usual() {
        return admin::start_as_usual(program, &args.join(" "), STARTUPINFOW::default()).map_err(io::Error::from);
    }
    // A thread that did not give them up. Every program of the user can replace this one, so it must not get them.
    if admin::has_more_than_usual() {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    in_background(program, args)
}

fn in_background(program: &Path, args: &[&str]) -> io::Result<()> {
    let mut command = Command::new(program);
    command.args(args).creation_flags(NO_WINDOW);
    command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn().map(drop)
}

type Said = Arc<Mutex<Vec<u8>>>;

fn start_server(settings: &Path) -> io::Result<(Child, Said)> {
    let mut command = Command::new(std::env::current_exe()?);
    command.args(["serve", "--config"]).arg(settings).creation_flags(NO_WINDOW);
    let mut child = command.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped()).spawn()?;
    let said = Said::default();
    if let Some(mut errors) = child.stderr.take() {
        let said = said.clone();
        // Not waited for: a program that the server started may keep this open.
        thread::spawn(move || {
            let mut part = [0; 1024];
            while let Ok(length @ 1..) = errors.read(&mut part) {
                let mut said = said.lock().unwrap_or_else(PoisonError::into_inner);
                if said.len() < part.len() {
                    said.extend_from_slice(&part[..length]);
                }
            }
        });
    }
    Ok((child, said))
}

fn end_gently(child: &mut Child) {
    if Signal::give(Signal::END, child.id()) {
        // A little longer than the server takes at most.
        let end = Instant::now() + Duration::from_secs(6);
        while Instant::now() < end {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            thread::sleep(LOOK_AGAIN);
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}
