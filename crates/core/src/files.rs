//! Lists and copies files. Nothing is ever deleted, nothing is replaced unless that was asked for, and a file
//! gets its name only when it is complete.
//!
//! Files and folders are told apart by what they are ([`FileId`]) and never by how their path is written: one
//! folder has many paths, by way of links, short names, capitals and the network.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fmt::Display;
use std::fs::{self, Metadata};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use crate::mode::{can_run, runs_commands};
use crate::platform::{FileId, Files, UserFolder};
use crate::{Error, ErrorKind, Result, program};

pub const MOST_FILES: usize = 20_000;
pub const MOST_LISTED: usize = 500;
/// More than any system follows.
const MOST_LINKS: usize = 64;
/// Virus scanners open a new file the moment it is closed. How long one may keep it from getting its name.
pub(crate) const TO_LET_GO: Duration = Duration::from_secs(1);
/// How long to try to remove what is left of a copy.
const TO_CLEAN_UP: Duration = Duration::from_secs(2);
/// The same after a stop, which has to work at once.
const TO_CLEAN_UP_STOPPED: Duration = Duration::from_millis(150);

pub const PATH_HELP: &str = "A path is a full path, or starts with Desktop, Documents, Downloads, Pictures, Videos or Music.";

const FOLDERS: [UserFolder; 6] =
    [UserFolder::Desktop, UserFolder::Documents, UserFolder::Downloads, UserFolder::Pictures, UserFolder::Videos, UserFolder::Music];

/// Asked at every small step. An error ends the work.
pub type GoOn<'a> = &'a mut dyn FnMut() -> Result<()>;

fn invalid(message: String) -> Error {
    Error::new(ErrorKind::Invalid, message)
}

/// Says what the system said, about a path.
fn problem(what: impl Display, error: &io::Error) -> Error {
    let (kind, reason) = match error.kind() {
        io::ErrorKind::NotFound => (ErrorKind::NotFound, "it does not exist"),
        io::ErrorKind::PermissionDenied => (ErrorKind::Denied, "access denied. It may be read-only, or open in another program"),
        io::ErrorKind::ResourceBusy => (ErrorKind::Failed, "it is open in another program"),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded => (ErrorKind::Failed, "the disk is full"),
        io::ErrorKind::AlreadyExists => (ErrorKind::Failed, "something with this name appeared meanwhile, and it was not replaced"),
        io::ErrorKind::StaleNetworkFileHandle => (ErrorKind::Stale, "something else has this name since the copy was planned"),
        _ => return Error::new(ErrorKind::Failed, format!("{what}: {error}.")),
    };
    Error::new(kind, format!("{what}: {reason}."))
}

/// The path as people write it.
pub fn show(path: &Path) -> String {
    let text = path.to_string_lossy();
    match text.strip_prefix(r"\\?\") {
        Some(rest) => rest.strip_prefix(r"UNC\").map_or_else(|| rest.to_owned(), |share| format!(r"\\{share}")),
        None => text.into_owned(),
    }
}

/// Without this mark, Windows drops dots and spaces from the end of a name, takes a file called `aux` for a
/// device, and refuses long paths.
fn exact(path: &Path) -> PathBuf {
    match path.to_str() {
        Some(text) if cfg!(windows) && !text.starts_with(r"\\?\") => match text.strip_prefix(r"\\") {
            Some(share) => format!(r"\\?\UNC\{share}").into(),
            None => format!(r"\\?\{text}").into(),
        },
        _ => path.to_owned(),
    }
}

/// Names that differ only in this are one name on most disks.
fn without_capitals(name: &OsStr) -> String {
    name.to_string_lossy().to_lowercase()
}

/// What is wrong with a name, if anything. Windows takes these for a device, a hidden part of another file or a
/// pattern, or changes them without a word.
fn wrong_name(name: &str) -> Option<&'static str> {
    const DEVICES: [&str; 6] = ["con", "prn", "aux", "nul", "conin$", "conout$"];
    let device = name.split('.').next().unwrap_or_default().trim_end().to_lowercase();
    let port =
        |start| device.strip_prefix(start).is_some_and(|n: &str| n.chars().count() == 1 && n.contains(|c| "0123456789¹²³".contains(c)));
    if matches!(name, "." | "..") {
        Some("write the path without . and ..")
    } else if name.contains(':') {
        Some("a name cannot have a colon in it")
    } else if name.contains(['*', '?']) {
        Some("patterns do not work here. Name the folder, or each file")
    } else if name.contains(|c: char| c.is_control() || matches!(c, '"' | '<' | '>' | '|')) {
        Some("a name cannot have \" < > | or control characters in it")
    } else if name.ends_with(['.', ' ']) {
        Some("a name cannot end with a dot or a space")
    } else if DEVICES.contains(&device.as_str()) || port("com") || port("lpt") {
        Some("this is the name of a device, not of a file")
    } else {
        None
    }
}

/// Checks the new name for a copy.
pub fn check_new_name(name: &str) -> Result<()> {
    let wrong = |why: &str| invalid(format!("rename must be a plain name: {why}."));
    if name.trim().is_empty() || name.contains(['\\', '/']) {
        return Err(wrong("not empty, and without a folder"));
    }
    wrong_name(name).map_or(Ok(()), |why| Err(wrong(why)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Start {
    Folder(UserFolder),
    /// `C:\`, or `/` where there are no drives.
    Disk(String),
    /// `\\computer\share\`
    Network(String),
}

/// A path as it was written, taken apart without touching the disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Place {
    start: Start,
    names: Vec<String>,
}

impl Place {
    pub fn parse(text: &str) -> Result<Self> {
        let wrong = |why: &str| invalid(format!("{text}: {why}."));
        let device = || wrong("this leads to a device, not to a file");
        let on_disk = |text: &str| matches!(text.as_bytes(), [letter, b':', b'\\', ..] if letter.is_ascii_alphabetic());
        let mut written = text.replace('/', "\\");
        if let Some(rest) = written.strip_prefix(r"\\?\") {
            let share = rest.get(..4).is_some_and(|start| start.eq_ignore_ascii_case(r"UNC\"));
            written = match share {
                true => format!(r"\\{}", &rest[4..]),
                false if on_disk(rest) => rest.to_owned(),
                false => return Err(device()),
            };
        }
        let (start, rest) = if let Some(after) = written.strip_prefix(r"\\") {
            let mut parts = after.splitn(3, '\\');
            let (computer, share) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
            if matches!(computer, "." | "?") || ["pipe", "mailslot", "ipc$"].contains(&share.to_lowercase().as_str()) {
                return Err(device());
            }
            if computer.is_empty() || share.is_empty() {
                return Err(wrong(r"a network path starts with \\computer\share"));
            }
            if let Some(why) = wrong_name(computer).or(wrong_name(share)) {
                return Err(wrong(why));
            }
            let rest = parts.next().unwrap_or_default();
            let linux = ["wsl.localhost", "wsl$"].contains(&computer.to_lowercase().as_str());
            if linux && rest.split('\\').find(|name| !name.is_empty()).is_some_and(|name| name.eq_ignore_ascii_case("mnt")) {
                return Err(wrong(r"this leads through Linux to a disk of Windows. Write the path on that disk, such as C:\Users"));
            }
            (Start::Network(format!(r"\\{computer}\{share}\")), rest)
        } else if on_disk(&written) {
            (Start::Disk(written[..3].to_owned()), &written[3..])
        } else if cfg!(not(windows)) && text.starts_with('/') {
            (Start::Disk("/".into()), &written[1..])
        } else {
            let (first, rest) = written.split_once('\\').unwrap_or((&written, ""));
            let folder = FOLDERS.into_iter().find(|folder| format!("{folder:?}").eq_ignore_ascii_case(first));
            let missing = || invalid(format!("{text:?} is not a full path. {PATH_HELP}"));
            (Start::Folder(folder.ok_or_else(missing)?), rest)
        };
        let names: Vec<String> = rest.split('\\').filter(|name| !name.is_empty()).map(str::to_owned).collect();
        match names.iter().find_map(|name| wrong_name(name)) {
            Some(why) => Err(wrong(why)),
            None => Ok(Self { start, names }),
        }
    }

    pub fn find(&self, system: &dyn Files) -> Result<PathBuf> {
        let start = match &self.start {
            Start::Disk(start) | Start::Network(start) => start.into(),
            Start::Folder(folder) => {
                let found = system.user_folder(*folder).map_err(|e| problem(format!("{folder:?}"), &e))?;
                found
                    .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("This computer has no {folder:?} folder. Pass a full path.")))?
            }
        };
        let mut path = exact(&start);
        path.extend(&self.names);
        Ok(path)
    }

    /// The part that lies on another computer, also when a link leads there. Merely opening it would tell that
    /// computer who the user is, so nothing of it is opened here.
    pub fn on_network(&self, system: &dyn Files) -> Result<Option<String>> {
        if let Start::Network(share) = &self.start {
            return Ok(Some(format!("{share}{}", self.names.join("\\"))));
        }
        leaves(self.find(system)?)
    }
}

/// The place on another computer that a local path leads to by way of links. Nothing of it is opened.
fn leaves(mut path: PathBuf) -> Result<Option<String>> {
    for _ in 0..MOST_LINKS {
        let ways: Vec<&Path> = path.ancestors().collect();
        let Some(link) = ways.into_iter().rev().find(|way| way.is_symlink()) else { return Ok(None) };
        let target = match local_target(link, fs::read_link(link)) {
            Ok(target) => target,
            Err(away) => return Ok(Some(away)),
        };
        let mut next = link.parent().unwrap_or(link).join(target);
        next.extend(path.strip_prefix(link).unwrap_or(Path::new("")).iter());
        path = next;
    }
    Err(Error::new(ErrorKind::Failed, format!("{}: too many links lead from one to the next. Nothing was done.", show(&path))))
}

/// Where a link leads when that is surely on this computer. If not, what to ask the user about.
fn local_target(link: &Path, target: io::Result<PathBuf>) -> std::result::Result<PathBuf, String> {
    match target {
        Ok(target) if is_local(&target) => Ok(target),
        Ok(target) => Err(show(&target)),
        Err(_) => Err(show(link)),
    }
}

/// Only for what is surely on this computer. The network has more names than can be listed here.
pub fn is_local(path: &Path) -> bool {
    let text = path.to_string_lossy();
    if cfg!(not(windows)) && text.starts_with('/') {
        return !text.starts_with("//");
    }
    let text = text.replace('/', "\\").to_uppercase();
    let on_disk = |text: &str| matches!(text.as_bytes(), [b'A'..=b'Z', b':', b'\\', ..]);
    match text.strip_prefix(r"\\?\").or(text.strip_prefix(r"\??\")) {
        Some(rest) => on_disk(rest) || rest.starts_with("VOLUME{"),
        None => on_disk(&text) || !(text.starts_with('\\') || text.contains(':')),
    }
}

/// The names in a path, without the disk it starts with.
fn names(path: &Path) -> Vec<String> {
    let text = show(path).replace('/', "\\").to_lowercase();
    text.split('\\').filter(|name| !name.is_empty() && !name.ends_with(':')).map(str::to_owned).collect()
}

/// Whether a path on the network goes by all these names, one after the other. A short name such as `ZERZUR~1` can
/// stand for any of them.
fn goes_by(path: &[String], names: &[String]) -> bool {
    let same = |(written, name): (&String, &String)| written == name || written.contains('~');
    path.windows(names.len()).any(|part| part.iter().zip(names).all(same))
}

/// The path without links, as far as the system tells.
fn real(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_owned())
}

/// Whether a path leads to a program of Zerzura, whatever that is called. Touches nothing on other computers.
pub fn leads_to_zerzura(path: &Path) -> bool {
    // Windows also starts a program whose name was written without its end.
    ["", ".exe", ".com"].iter().any(|end| {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        let path = std::path::absolute(name).map(|path| exact(&path));
        path.is_ok_and(|path| is_local(&path) && matches!(leaves(path.clone()), Ok(None)) && program::is_zerzura(&path))
    })
}

/// Whether the user must agree before what this path leads to is started: it takes commands, or it lies where an
/// assistant can put a program, or nobody can tell. Its name says nothing. A path to nothing needs no yes.
pub fn needs_a_yes(path: &Path) -> bool {
    // What Windows adds to a name that was written without its end.
    const ENDS: [&str; 7] = ["", ".exe", ".com", ".bat", ".cmd", ".pif", ".lnk"];
    use io::ErrorKind::{InvalidFilename, InvalidInput, NotADirectory, NotFound};
    ENDS.iter().any(|end| {
        let mut name = path.as_os_str().to_owned();
        name.push(end);
        let Ok(path) = std::path::absolute(name).map(|path| exact(&path)) else { return false };
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        if !is_local(&path) || !matches!(leaves(path.clone()), Ok(None)) {
            // Another computer may be off, and then this would wait for it.
            return end.is_empty() && (can_run(&name) || !name.contains('.'));
        }
        match fs::metadata(&path) {
            Ok(about) if about.is_dir() => return false,
            // Most arguments are no path at all.
            Err(e) if matches!(e.kind(), NotFound | NotADirectory | InvalidFilename | InvalidInput) => return false,
            // This is how Windows says that nothing can have such a name.
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(123 | 161)) => return false,
            _ => {}
        }
        match program::about(&path) {
            Ok(about) => about.in_terminal || about.first_names.iter().any(|name| runs_commands(name)) || is_anyones(&path, &installed()),
            Err(_) => can_run(&name),
        }
    })
}

/// Where programs install themselves for one user only, without an administrator.
fn installed() -> Vec<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA").map(PathBuf::from);
    let folders = local.iter().flat_map(|local| [local.join("Programs"), local.join("Microsoft").join("WindowsApps")]);
    folders.map(|folder| real(&folder)).collect()
}

/// Whether a program lies where an assistant could have put it.
fn is_anyones(program: &Path, installed: &[PathBuf]) -> bool {
    let program = real(program);
    let is_installed = installed.iter().any(|folder| program.starts_with(folder)) && !is_downloaded(&program);
    !is_installed && program.parent().is_none_or(program::is_open_to_the_user)
}

/// Browsers mark what they save. No installer leaves such a mark.
fn is_downloaded(file: &Path) -> bool {
    let mut mark = file.as_os_str().to_owned();
    mark.push(":Zone.Identifier");
    fs::metadata(mark).is_ok()
}

/// The same for the name of a program that Windows looks for by itself.
pub fn found_needs_a_yes(name: &str) -> bool {
    let is_bare = !name.contains(['/', '\\', ':']);
    let all = std::env::var_os("PATH").filter(|_| is_bare).unwrap_or_default();
    // An app from the Store is a link there that only Windows can follow.
    let is_there = |file: &PathBuf| fs::symlink_metadata(file).is_ok_and(|about| !about.is_dir());
    let folders: Vec<_> = std::env::split_paths(&all).filter(|folder| folder.is_absolute()).collect();
    // In the order in which the program is looked for when it is started.
    let ends = ["", ".exe", ".com", ".bat", ".cmd", ".msc"].iter().skip(usize::from(!name.contains('.')));
    let mut files = ends.flat_map(|end| {
        let file = format!("{name}{end}");
        folders.iter().map(move |folder| folder.join(&file))
    });
    files.find(is_there).is_some_and(|file| needs_a_yes(&file))
}

/// Whether this whole text is the path of a folder or a document that is there, or an address of the web. What else is
/// typed into the address field can be a command.
pub fn is_exact(text: &str) -> bool {
    let (text, path) = (text.trim().trim_matches('"'), Path::new(text.trim().trim_matches('"')));
    let is_there = || is_local(path) && matches!(leaves(path.to_owned()), Ok(None)) && (path.is_dir() || is_document(path));
    ["http://", "https://"].iter().any(|start| text.to_lowercase().starts_with(start)) || (path.is_absolute() && is_there())
}

/// Whether a path is in one of these folders, by its name. A path that is written in another way may be.
fn is_within(path: &Path, folders: &[PathBuf]) -> bool {
    let own = names(path);
    own.iter().any(|name| name == ".." || name.contains('~'))
        || folders.iter().map(|folder| names(folder)).any(|folder| !folder.is_empty() && own.starts_with(&folder))
}

/// What opening something in the File Explorer leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Opened {
    Zerzura,
    /// A folder or a document, for sure.
    Harmless,
    Unknown,
}

/// `name` is what is shown for a file there, or what was typed into the address field. Windows leaves out the end of
/// most file names. The window only tells its whole folder when the user chose that.
pub fn opened(title: &str, name: &str, disk: &Disk) -> Opened {
    let name = name.trim().trim_matches('"');
    if ["http://", "https://"].iter().any(|start| name.to_lowercase().starts_with(start)) {
        return Opened::Harmless;
    }
    let folder = Path::new(title.strip_suffix(" - File Explorer").unwrap_or(title));
    let is_known = |path: &Path| path.is_absolute() && is_local(path);
    let is_own = |path: &PathBuf| (path.is_absolute() && disk.is_closed(path)) || (is_known(path) && leads_to_zerzura(path));
    if program::paths_in(name, folder).iter().any(is_own) {
        return Opened::Zerzura;
    }
    let path = folder.join(name);
    // What is put there runs when the user signs in.
    if disk.system.startup_folders().map_or(true, |startup| is_within(&path, &startup)) {
        return Opened::Unknown;
    }
    if !is_known(&path) || !matches!(leaves(path.clone()), Ok(None)) {
        return Opened::Unknown;
    }
    let (Some(folder), Some(shown)) = (path.parent(), path.file_name().map(without_capitals)) else {
        return if path.is_dir() { Opened::Harmless } else { Opened::Unknown };
    };
    let Ok(all) = fs::read_dir(folder) else { return Opened::Unknown };
    let mut found = Vec::new();
    for entry in all {
        let Ok(entry) = entry else { return Opened::Unknown };
        let file = PathBuf::from(entry.file_name());
        if [Some(file.as_os_str()), file.file_stem()].into_iter().flatten().any(|name| without_capitals(name) == shown) {
            found.push(entry.path());
        }
    }
    if found.iter().any(is_own) {
        return Opened::Zerzura;
    }
    let is_harmless = |path: &PathBuf| path.is_dir() || is_document(path);
    if !found.is_empty() && found.iter().all(is_harmless) { Opened::Harmless } else { Opened::Unknown }
}

/// The same for what stands in the field for a file name, where one file or several are opened or saved. The folder is
/// not known there, so it can only be unknown whether a name leads into one of Zerzura's folders, which are in `own`.
pub fn named(text: &str, disk: &Disk, own: &[&Path]) -> Opened {
    let paths = program::paths_in(text, Path::new(""));
    if paths.iter().any(|path| path.is_absolute() && disk.is_closed(path)) {
        return Opened::Zerzura;
    }
    let Ok(startup) = disk.system.startup_folders() else { return Opened::Unknown };
    if paths.iter().any(|path| path.is_absolute() && is_within(path, &startup)) {
        return Opened::Unknown;
    }
    // Windows also has short names, such as ZERZUR~1, and what follows a colon belongs to the name before it.
    let may_be_own = |part: &str| part.contains(['~', ':']) || is_own_folder(part, own);
    let may_lead_in = |name: &str| !Path::new(name.trim()).is_absolute() && name.split(['/', '\\']).any(may_be_own);
    if text.split('"').any(may_lead_in) { Opened::Unknown } else { Opened::Harmless }
}

/// Whether something with this name may be a file of Zerzura, or a folder that has one inside. Windows leaves out the end
/// of most names.
pub fn may_hold_own(name: &str, own: &[&Path]) -> bool {
    let name = without_capitals(OsStr::new(name.trim()));
    let is_named = |found: Option<&OsStr>| found.is_some_and(|found| without_capitals(found) == name);
    own.iter().any(|path| is_named(path.file_stem()) || path.ancestors().any(|path| is_named(path.file_name())))
}

/// Whether a folder of Zerzura has this name. There can be others that are called the same.
pub fn is_own_folder(name: &str, own: &[&Path]) -> bool {
    let name = without_capitals(OsStr::new(name.trim().trim_end_matches(['.', ' '])));
    // Another computer may be off, and then a look at it would wait.
    let is_folder = |path: &Path| !is_local(path) || path.is_dir();
    !name.is_empty() && own.iter().any(|path| path.file_name().is_some_and(|own| without_capitals(own) == name) && is_folder(path))
}

/// Files that are only shown when they are opened.
const DOCUMENTS: [&str; 62] = [
    "txt", "md", "log", "csv", "tsv", "json", "xml", "yaml", "yml", "toml", "ini", "pdf", "rtf", "doc", "docx", "odt", "xls", "xlsx",
    "ods", "ppt", "pptx", "odp", "epub", "eml", "ics", "vcf", "htm", "html", "png", "jpg", "jpeg", "jfif", "gif", "bmp", "webp", "svg",
    "heic", "tif", "tiff", "ico", "psd", "ai", "eps", "dwg", "dxf", "mp3", "wav", "m4a", "flac", "ogg", "wma", "mp4", "mov", "mkv", "avi",
    "webm", "wmv", "zip", "rar", "7z", "srt", "vtt",
];

fn is_document(path: &Path) -> bool {
    let is_none = |e: &io::Error| matches!(e.kind(), io::ErrorKind::InvalidData | io::ErrorKind::UnexpectedEof);
    let is_known = path.extension().is_some_and(|kind| DOCUMENTS.contains(&without_capitals(kind).as_str()));
    is_known && program::about(path).is_err_and(|e| is_none(&e))
}

/// The same for a path of which only the start may exist.
pub fn real_place(path: &Path) -> PathBuf {
    let known = |start: &Path| Some(fs::canonicalize(start).ok()?.join(path.strip_prefix(start).ok()?));
    path.ancestors().find_map(known).unwrap_or_else(|| path.to_owned())
}

/// What no tool may reach.
struct Closed {
    /// The closed files and folders, and everything in them.
    inside: HashSet<FileId>,
    /// The folders around them.
    around: HashSet<FileId>,
    /// The names on the way to each of them. A disk of this computer can be reached through the network, and there
    /// everything may have other numbers.
    names: Vec<Vec<String>>,
    /// What could not be looked into, as it is written.
    unread: Vec<String>,
}

impl Closed {
    /// What is in `loose` may be out of reach for now, such as a drive without its disk. The rest must be readable.
    fn new(system: &dyn Files, paths: &[&Path], loose: &[&Path]) -> io::Result<Self> {
        let mut closed = Self { inside: HashSet::new(), around: HashSet::new(), names: Vec::new(), unread: Vec::new() };
        for given in paths.iter().chain(loose).copied() {
            let path = exact(&std::path::absolute(if given.as_os_str().is_empty() { Path::new(".") } else { given })?);
            if !is_local(&path) {
                // Another computer may be off, and then every call would wait for it.
                closed.names.push(names(&path));
                continue;
            }
            let real = real(&path);
            closed.names.extend([names(&path), names(&real)].into_iter().filter(|names| !names.is_empty()));
            closed.around.extend(real.ancestors().skip(1).filter_map(|folder| system.file_id(folder).ok()));
            match closed.look_into(system, path.clone()) {
                Err(_) if loose.contains(&given) => closed.unread.push(as_written(&path)),
                done => done?,
            }
        }
        Ok(closed)
    }

    fn look_into(&mut self, system: &dyn Files, path: PathBuf) -> io::Result<()> {
        let mut open = vec![path];
        while let Some(path) = open.pop() {
            match system.file_id(&path) {
                Ok(id) => self.inside.insert(id),
                // Zerzura's own files come and go.
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if fs::metadata(&path).is_ok_and(|about| about.is_dir()) {
                for entry in fs::read_dir(&path)? {
                    let entry = entry?;
                    if !entry.file_type()?.is_symlink() {
                        open.push(entry.path());
                    }
                }
            }
        }
        Ok(())
    }

    /// Fails for the network path of something closed, without touching it, and for what could not be looked into.
    fn check_names(&self, path: &Path) -> Result<()> {
        let text = as_written(path);
        if self.unread.iter().any(|closed| text.strip_prefix(closed).is_some_and(|rest| rest.is_empty() || rest.starts_with('\\'))) {
            return Err(is_closed(path));
        }
        if is_local(path) {
            return Ok(());
        }
        let written = names(path);
        if self.names.iter().any(|names| goes_by(&written, names)) { Err(is_closed(path)) } else { Ok(()) }
    }

    /// Whether something closed is in this folder on the network, going by the names.
    fn is_in(&self, folder: &Path) -> bool {
        let written = names(folder);
        let rest = |names: &Vec<String>, known: usize| folder.join(names[known..].iter().collect::<PathBuf>());
        let below = |names: &Vec<String>| (0..names.len()).any(|n| written.ends_with(&names[..n]) && rest(names, n).exists());
        !is_local(folder) && self.names.iter().any(below)
    }
}

fn as_written(path: &Path) -> String {
    show(path).replace('/', "\\").to_lowercase()
}

fn is_closed(path: &Path) -> Error {
    let text = format!(
        "{} belongs to Zerzura: its settings, its key and the user's secrets are kept there, and they are closed to you. Nothing was done.",
        show(path)
    );
    Error::new(ErrorKind::Denied, text)
}

pub struct Order {
    pub from: Vec<PathBuf>,
    /// The folder the copies go into.
    pub to: PathBuf,
    pub rename: Option<String>,
    pub overwrite: bool,
}

struct Folder {
    path: PathBuf,
    /// Its place in the list. The first one is its own parent.
    parent: usize,
    /// `None` when it must be made.
    id: Option<FileId>,
}

struct File {
    from: PathBuf,
    /// What `from` was when it was looked at.
    source: FileId,
    size: u64,
    to: PathBuf,
    folder: usize,
    /// The size of the file it replaces.
    replaces: Option<u64>,
}

/// What a copy will do, found out before anything is done.
#[derive(Default)]
pub struct Plan {
    /// Parents come first. The first one exists.
    folders: Vec<Folder>,
    files: Vec<File>,
    pub bytes: u64,
    /// Where the sources end up.
    pub targets: Vec<String>,
    /// Links in the folders lead anywhere, even back up, so they are left out.
    pub links: Vec<String>,
    /// Something lands where it runs by itself.
    pub runs_by_itself: bool,
}

impl Plan {
    pub fn files(&self) -> usize {
        self.files.len()
    }

    /// Copies that Windows runs when they are opened, by their old name or the new one.
    pub fn runnable(&self) -> Vec<String> {
        let runs = |path: &Path| path.file_name().is_some_and(|name| can_run(&name.to_string_lossy()));
        self.files.iter().filter(|file| runs(&file.from) || runs(&file.to)).map(|file| show(&file.to)).collect()
    }

    pub fn replaced(&self) -> Vec<String> {
        self.files.iter().filter(|file| file.replaces.is_some()).map(|file| show(&file.to)).collect()
    }

    /// The most room the copies take at any moment. A replaced file gives its room back, but only when the new one
    /// is complete.
    fn room(&self) -> u64 {
        let (mut most, mut taken) = (0, 0);
        for file in &self.files {
            most = most.max(taken + i128::from(file.size));
            taken += i128::from(file.size) - i128::from(file.replaces.unwrap_or_default());
        }
        most.try_into().unwrap_or(u64::MAX)
    }

    fn add_file(&mut self, file: File) -> Result<()> {
        if self.files.len() >= MOST_FILES {
            return Err(too_many());
        }
        self.bytes += file.size;
        self.files.push(file);
        Ok(())
    }

    fn add_folder(&mut self, path: PathBuf, parent: usize, id: Option<FileId>) -> Result<usize> {
        if self.folders.len() > MOST_FILES {
            return Err(too_many());
        }
        self.folders.push(Folder { path, parent, id });
        Ok(self.folders.len() - 1)
    }

    /// Tells folders apart that may not exist yet: the nearest one that does, and the names from there.
    fn place(&self, mut at: usize) -> (Option<FileId>, Vec<String>) {
        let mut names = Vec::new();
        while self.folders[at].id.is_none() && at != 0 {
            names.extend(self.folders[at].path.file_name().map(without_capitals));
            at = self.folders[at].parent;
        }
        (self.folders[at].id, names)
    }
}

fn too_many() -> Error {
    invalid(format!("That is more than {MOST_FILES} files or folders. Nothing was copied. Copy a smaller folder."))
}

/// The files of this computer, for the length of one call.
pub struct Disk<'a> {
    system: &'a dyn Files,
    closed: Closed,
}

impl<'a> Disk<'a> {
    /// The files and folders in `closed` are out of reach, and so is everything in them.
    /// So is what is in `loose`, by its name when it cannot be read.
    pub fn new(system: &'a dyn Files, closed: &[&Path], loose: &[&Path]) -> Result<Self> {
        let closed = Closed::new(system, closed, loose).map_err(|e| {
            Error::new(
                ErrorKind::Failed,
                format!("Zerzura could not look into its own folder, which must stay closed: {e}. Nothing was done."),
            )
        })?;
        Ok(Self { system, closed })
    }

    fn id(&self, path: &Path) -> Result<FileId> {
        self.system.file_id(path).map_err(|e| problem(show(path), &e))
    }

    /// Fails when the path leads to something else than it did.
    fn is_still(&self, path: &Path, id: FileId) -> Result<()> {
        if self.id(path)? == id { Ok(()) } else { Err(problem(show(path), &io::ErrorKind::StaleNetworkFileHandle.into())) }
    }

    /// Fails for what is closed, also when it was made only just now.
    fn reach(&self, path: &Path) -> Result<(Metadata, FileId)> {
        self.closed.check_names(path)?;
        let id = self.id(path)?;
        let real = real(path);
        self.closed.check_names(&real)?;
        let mut way = real.ancestors().skip(1).filter_map(|folder| self.system.file_id(folder).ok()).chain([id]);
        if way.any(|id| self.closed.inside.contains(&id)) {
            return Err(is_closed(path));
        }
        Ok((fs::metadata(path).map_err(|e| problem(show(path), &e))?, id))
    }

    /// Whether a path leads to something closed, or into it, however it is written and even when nothing is there yet.
    /// Touches nothing on other computers.
    pub fn is_closed(&self, path: &Path) -> bool {
        // Windows leaves out dots and spaces at the end of a name, and so does this.
        let Ok(path) = std::path::absolute(path).map(|path| exact(&path)) else { return false };
        let goes_by_name = self.closed.check_names(&path).is_err();
        if goes_by_name || !is_local(&path) {
            return goes_by_name;
        }
        match leaves(path.clone()) {
            Ok(None) => {
                let real = real(&path);
                let mut way = real.ancestors().filter_map(|folder| self.system.file_id(folder).ok());
                way.any(|id| self.closed.inside.contains(&id))
            }
            Ok(Some(away)) => self.closed.check_names(Path::new(&away)).is_err(),
            Err(_) => false,
        }
    }

    /// Like [`Disk::reach`], for taking all of it.
    pub fn take(&self, path: &Path) -> Result<(Metadata, FileId)> {
        let (about, id) = self.reach(path)?;
        if self.closed.around.contains(&id) || self.closed.is_in(&real(path)) {
            let text = "Zerzura's own folder is in there, with its settings and its key, and that is closed to you. Nothing was done. \
Name the other things in it one by one.";
            return Err(Error::new(ErrorKind::Denied, format!("{}: {text}", show(path))));
        }
        Ok((about, id))
    }

    /// Fails when nothing new may be put in this folder, which does not have to exist. With `make`, it exists afterwards.
    pub fn folder(&self, path: &Path, make: bool) -> Result<()> {
        let mut plan = Plan::default();
        let checked = self.add_way(path, &mut plan).and_then(|()| self.compare(&mut plan, &HashSet::new(), &mut || Ok(())));
        let made = checked.and_then(|()| if make { self.copy_all(&plan, &mut 0, &mut || Ok(())) } else { Ok(()) });
        made.map_err(|e| Error::new(e.kind, e.message.replace("Nothing was copied.", "Nothing was done.")))
    }

    /// One line for a file, or one for a folder and one for each thing in it.
    pub fn list(&self, path: &Path, go_on: GoOn) -> Result<String> {
        let (about, _) = self.reach(path)?;
        if !about.is_dir() {
            return Ok(describe(&show(path), &about));
        }
        let failed = |e| problem(show(path), &e);
        let mut found = Vec::new();
        for entry in fs::read_dir(path).map_err(failed)? {
            go_on()?;
            found.push(entry.map_err(failed)?);
        }
        found.sort_by_cached_key(|entry| (without_capitals(&entry.file_name()), entry.file_name()));
        let shown = if found.len() > MOST_LISTED { format!(", the first {MOST_LISTED} are") } else { String::new() };
        let mut lines = vec![format!("{}: {} items{shown}", show(path), found.len())];
        for entry in found.iter().take(MOST_LISTED) {
            go_on()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            lines.push(entry.metadata().map_or_else(|_| name.clone(), |about| describe(&name, &about)));
        }
        Ok(lines.join("\n"))
    }

    /// Looks at everything and changes nothing.
    pub fn plan(&self, order: &Order, go_on: GoOn) -> Result<Plan> {
        let mut plan = Plan::default();
        self.closed.check_names(&order.to)?;
        self.add_way(&order.to, &mut plan)?;
        let root = plan.folders.len() - 1;
        let mut sources = HashSet::new();
        let mut names = HashSet::new();
        for from in &order.from {
            go_on()?;
            let (about, id) = self.take(from)?;
            let name = order.rename.as_ref().map(OsString::from).or_else(|| real_name(from));
            let name = name.ok_or_else(|| invalid(format!("{} is a whole disk. Nothing was copied. Name folders on it.", show(from))))?;
            if !names.insert(without_capitals(&name)) {
                let text = format!("Two sources are called {}. Nothing was copied. Copy them one by one.", name.to_string_lossy());
                return Err(invalid(text));
            }
            let to = order.to.join(&name);
            plan.targets.push(show(&to));
            sources.insert(id);
            // Its real path shows where everything in it is.
            let from = real(from);
            if about.is_dir() {
                self.add_tree(from, to, root, &mut plan, &mut sources, go_on)?;
            } else {
                plan.add_file(File { from, source: id, size: about.len(), to, folder: root, replaces: None })?;
            }
        }
        self.compare(&mut plan, &sources, go_on)?;
        let replaced = plan.replaced();
        if !order.overwrite && !replaced.is_empty() {
            let (count, first) = (replaced.len(), replaced[..replaced.len().min(5)].join(", "));
            let text = format!(
                "Nothing was copied, because {count} of these files already exist: {first}. \
Use rename or another folder, or overwrite if the user wants them replaced."
            );
            return Err(Error::new(ErrorKind::Failed, text));
        }
        // Not every disk tells.
        if let Ok(free) = self.system.free_space(&plan.folders[0].path)
            && free < plan.room()
        {
            let text = format!("Nothing was copied: it takes {} bytes, and that disk has {free} left.", plan.room());
            return Err(Error::new(ErrorKind::Failed, text));
        }
        plan.runs_by_itself = self.runs_by_itself(&plan);
        Ok(plan)
    }

    /// The nearest folder that exists, and the ones to make from there to `path`.
    fn add_way(&self, path: &Path, plan: &mut Plan) -> Result<()> {
        let mut missing = Vec::new();
        for folder in path.ancestors() {
            match fs::metadata(folder) {
                Ok(about) if about.is_dir() => {
                    let mut at = plan.add_folder(folder.to_owned(), 0, Some(self.id(folder)?))?;
                    for folder in missing.into_iter().rev() {
                        at = plan.add_folder(folder, at, None)?;
                    }
                    return Ok(());
                }
                Ok(_) => return Err(invalid(format!("{} is a file, not a folder. Nothing was copied.", show(folder)))),
                Err(e) if matches!(e.kind(), io::ErrorKind::NotFound | io::ErrorKind::NotADirectory) => missing.push(folder.to_owned()),
                Err(e) => return Err(problem(show(folder), &e)),
            }
        }
        Err(Error::new(ErrorKind::NotFound, format!("{}: there is no such disk. Nothing was copied.", show(path))))
    }

    /// There are no links on the way to what is in here, so it is enough to look at each thing itself.
    fn open_in_tree(&self, path: &Path) -> Result<FileId> {
        self.closed.check_names(path)?;
        let id = self.id(path)?;
        if self.closed.inside.contains(&id) { Err(is_closed(path)) } else { Ok(id) }
    }

    fn add_tree(
        &self,
        from: PathBuf,
        to: PathBuf,
        parent: usize,
        plan: &mut Plan,
        sources: &mut HashSet<FileId>,
        go_on: GoOn,
    ) -> Result<()> {
        let mut open = vec![(from, to, parent)];
        while let Some((from, to, parent)) = open.pop() {
            let failed = |e| problem(show(&from), &e);
            sources.insert(self.open_in_tree(&from)?);
            let here = plan.add_folder(to.clone(), parent, None)?;
            let mut names = HashSet::new();
            for entry in fs::read_dir(&from).map_err(failed)? {
                go_on()?;
                let entry = entry.map_err(failed)?;
                let (kind, path, to) = (entry.file_type().map_err(failed)?, entry.path(), to.join(entry.file_name()));
                if !(kind.is_dir() || kind.is_file()) {
                    plan.links.push(show(&path));
                    continue;
                }
                if !names.insert(without_capitals(&entry.file_name())) {
                    let text = "another name in this folder differs only in capitals, and both cannot be in one folder on every disk. Nothing was copied.";
                    return Err(invalid(format!("{}: {text}", show(&path))));
                }
                if kind.is_dir() {
                    open.push((path, to, here));
                } else {
                    let (source, size) = (self.open_in_tree(&path)?, entry.metadata().map_err(failed)?.len());
                    plan.add_file(File { from: path, source, size, to, folder: here, replaces: None })?;
                }
            }
        }
        Ok(())
    }

    /// Finds out what is there already.
    fn compare(&self, plan: &mut Plan, sources: &HashSet<FileId>, go_on: GoOn) -> Result<()> {
        let itself = |path: &Path| {
            let text =
                format!("{} is part of what would be copied, and nothing can be copied into itself. Nothing was copied.", show(path));
            invalid(text)
        };
        let check = |path: &Path, id: FileId| {
            if self.closed.inside.contains(&id) {
                return Err(is_closed(path));
            }
            if sources.contains(&id) { Err(itself(path)) } else { Ok(()) }
        };
        for at in 0..plan.folders.len() {
            go_on()?;
            let Folder { path, parent, .. } = &plan.folders[at];
            if plan.folders[*parent].id.is_none() {
                continue;
            }
            let id = match self.reach(path) {
                Ok((about, id)) if about.is_dir() => Some(id),
                Ok(_) => return Err(invalid(format!("{} is already a file. Nothing was copied.", show(path)))),
                Err(e) if e.kind == ErrorKind::NotFound => None,
                Err(e) => return Err(e),
            };
            if let Some(id) = id {
                check(path, id)?;
            }
            plan.folders[at].id = id;
        }
        for file in &mut plan.files {
            go_on()?;
            if plan.folders[file.folder].id.is_none() {
                continue;
            }
            let there = match fs::symlink_metadata(&file.to) {
                Ok(there) => there,
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(problem(show(&file.to), &e)),
            };
            if there.is_dir() || (there.is_symlink() && file.to.is_dir()) {
                return Err(invalid(format!("{} is already a folder. Nothing was copied.", show(&file.to))));
            }
            // A link that leads nowhere is nothing more than a name.
            if let Ok(id) = self.system.file_id(&file.to) {
                check(&file.to, id)?;
            }
            file.replaces = Some(there.len());
        }
        Ok(())
    }

    fn runs_by_itself(&self, plan: &Plan) -> bool {
        // Better one question too many than one too few.
        let Ok(startup) = self.system.startup_folders() else { return true };
        let startup: Vec<_> = startup
            .iter()
            .map(|folder| {
                let mut way = Plan::default();
                self.add_way(&exact(folder), &mut way).is_ok().then(|| way.place(way.folders.len() - 1))
            })
            .collect();
        (0..plan.folders.len()).any(|at| startup.contains(&Some(plan.place(at))))
    }

    /// Ends at the first problem, and says how far it came.
    pub fn carry_out(&self, plan: &Plan, go_on: GoOn) -> Result<()> {
        let mut done = 0;
        self.copy_all(plan, &mut done, go_on)
            .map_err(|e| Error::new(e.kind, format!("{} {done} of {} files were copied.", e.message, plan.files.len())))
    }

    fn copy_all(&self, plan: &Plan, done: &mut usize, go_on: GoOn) -> Result<()> {
        let mut random = [0; 16];
        getrandom::fill(&mut random).map_err(|e| Error::new(ErrorKind::Failed, format!("No random numbers from the system: {e}.")))?;
        let partial = format!(".zerzura-{:032x}.part", u128::from_ne_bytes(random));
        let mut ids: Vec<FileId> = Vec::with_capacity(plan.folders.len());
        for Folder { path, parent, id } in &plan.folders {
            go_on()?;
            ids.push(match id {
                Some(id) => *id,
                None => {
                    self.is_still(&plan.folders[*parent].path, ids[*parent])?;
                    fs::create_dir(path).map_err(|e| problem(show(path), &e))?;
                    self.id(path)?
                }
            });
        }
        for file in &plan.files {
            go_on()?;
            let folder = &plan.folders[file.folder].path;
            // Copying takes minutes, and other programs can put a link in the place of what was looked at.
            self.is_still(folder, ids[file.folder])?;
            self.is_still(&file.from, file.source)?;
            let partial = folder.join(&partial);
            if let Err(mut error) = self.copy_one(file, &partial, go_on) {
                if !is_removed(&partial, go_on) {
                    error.message += &format!(" An incomplete copy could not be removed: {}.", show(&partial));
                }
                return Err(error);
            }
            *done += 1;
        }
        Ok(())
    }

    fn copy_one(&self, file: &File, partial: &Path, go_on: GoOn) -> Result<()> {
        let mut end = None;
        let copied = self.system.copy_file(&file.from, file.source, partial, &mut || match go_on() {
            Ok(()) => true,
            Err(e) => {
                end = Some(e);
                false
            }
        });
        if let Some(end) = end {
            return Err(end);
        }
        copied.map_err(|e| problem(show(&file.from), &e))?;
        let started = Instant::now();
        loop {
            go_on()?;
            match self.system.rename_file(partial, &file.to, file.replaces.is_some()) {
                Err(e) if is_busy(&e) && started.elapsed() < TO_LET_GO => thread::sleep(Duration::from_millis(20)),
                done => return done.map_err(|e| problem(show(&file.to), &e)),
            }
        }
    }
}

pub(crate) fn is_busy(error: &io::Error) -> bool {
    matches!(error.kind(), io::ErrorKind::PermissionDenied | io::ErrorKind::ResourceBusy)
}

/// Removes what is left of a copy that did not come through.
fn is_removed(partial: &Path, go_on: GoOn) -> bool {
    let mut until = Instant::now() + TO_CLEAN_UP;
    loop {
        let about = match fs::symlink_metadata(partial) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return true,
            about => about,
        };
        // The copy of a file that cannot be changed cannot be changed either, and some systems do not remove those.
        if let Some(mut access) = about.ok().map(|about| about.permissions()).filter(|access| access.readonly()) {
            #[allow(clippy::permissions_set_readonly_false)]
            access.set_readonly(false);
            let _ = fs::set_permissions(partial, access);
        }
        if fs::remove_file(partial).is_ok() {
            return true;
        }
        if go_on().is_err() {
            until = until.min(Instant::now() + TO_CLEAN_UP_STOPPED);
        }
        if Instant::now() >= until {
            return false;
        }
        thread::sleep(Duration::from_millis(50));
    }
}

/// The name on the disk, also when the path has other capitals or a short name. A link keeps its own.
fn real_name(path: &Path) -> Option<OsString> {
    let real = if path.is_symlink() { path.to_owned() } else { real(path) };
    real.file_name().map(OsStr::to_owned)
}

fn describe(name: &str, about: &Metadata) -> String {
    let kind = if about.is_symlink() {
        "link".into()
    } else if about.is_dir() {
        "folder".into()
    } else {
        format!("{} bytes", about.len())
    };
    let time = about.modified().ok().and_then(date).map(|date| format!("  {date}")).unwrap_or_default();
    format!("{name}  {kind}{time}")
}

/// Nothing for dates outside the years 1970 to 9999, which the formatter cannot write.
fn date(time: SystemTime) -> Option<String> {
    let since = time.duration_since(SystemTime::UNIX_EPOCH).ok().filter(|since| since.as_secs() < 253_402_300_800)?;
    Some(humantime::format_rfc3339_seconds(SystemTime::UNIX_EPOCH + since).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn network(share: &str, names: &[&str]) -> Place {
        Place { start: Start::Network(share.into()), names: names.iter().map(|name| (*name).to_owned()).collect() }
    }

    #[test]
    fn full_paths_and_user_folders_are_understood() {
        let place = |start, names: &[&str]| Place { start, names: names.iter().map(|name| (*name).to_owned()).collect() };
        let disk = || Start::Disk(r"C:\".into());
        for (text, expected) in [
            (r"C:\a b\c.txt", place(disk(), &["a b", "c.txt"])),
            ("C:/a//b/", place(disk(), &["a", "b"])),
            (r"C:\", place(disk(), &[])),
            (r"\\?\C:\a", place(disk(), &["a"])),
            ("//?/C:/a", place(disk(), &["a"])),
            ("Desktop", place(Start::Folder(UserFolder::Desktop), &[])),
            (r"downloads/a\b", place(Start::Folder(UserFolder::Downloads), &["a", "b"])),
            (r"\\nas\share\a", network(r"\\nas\share\", &["a"])),
            ("//nas/C$", network(r"\\nas\C$\", &[])),
            (r"\\?\unc\nas\share\a", network(r"\\nas\share\", &["a"])),
            (r"\\nas@SSL\share\a", network(r"\\nas@SSL\share\", &["a"])),
            (r"\\nas\share\mnt\c", network(r"\\nas\share\", &["mnt", "c"])),
            (r"\\wsl.localhost\Ubuntu\home\mnt", network(r"\\wsl.localhost\Ubuntu\", &["home", "mnt"])),
            (r"C:\console\common.txt\lpt10\.hidden\com", place(disk(), &["console", "common.txt", "lpt10", ".hidden", "com"])),
        ] {
            assert_eq!(Place::parse(text), Ok(expected), "{text}");
        }
    }

    #[test]
    fn unclear_paths_are_refused_with_the_reason() {
        for (text, reason) in [
            ("", "not a full path"),
            ("report.txt", "not a full path"),
            ("Desktop2", "not a full path"),
            (r"\a.txt", "not a full path"),
            ("C:", "not a full path"),
            ("C:a.txt", "not a full path"),
            (r"\??\C:\a", "not a full path"),
            ("file:///C:/a", "not a full path"),
            (r"%USERPROFILE%\a", "not a full path"),
            (r" C:\a", "not a full path"),
            (r"\\.\C:\a", "device"),
            (r"\\.\PhysicalDrive0", "device"),
            ("//./C:/a", "device"),
            (r"\\?\GLOBALROOT\Device\HarddiskVolume1\a", "device"),
            (r"\\?\Volume{1}\a", "device"),
            (r"\\?\UNC\.\C:\a", "device"),
            (r"\\nas\pipe\a", "device"),
            (r"\\nas\IPC$\a", "device"),
            (r"\\wsl.localhost\Ubuntu\mnt\c\Users", r"such as C:\Users"),
            (r"\\?\UNC\WSL$\docker-desktop\\MNT\host\c", r"such as C:\Users"),
            (r"\\nas", r"\\computer\share"),
            (r"\\\share", r"\\computer\share"),
            (r"C:\a.txt:b", "colon"),
            (r"C:\a.txt::$DATA", "colon"),
            (r"Desktop\C:\a", "colon"),
            (r"C:\*.txt", "patterns"),
            ("C:\\a\u{1}b", "control characters"),
            ("C:\\a\0b", "control characters"),
            (r"C:\a.", "dot or a space"),
            (r"C:\a \b", "dot or a space"),
            (r"C:\a\..\b", "without . and .."),
            (r"C:\.\b", "without . and .."),
            (r"C:\a.txt ", "dot or a space"),
            (r"C:\NUL", "device"),
            (r"C:\a\con.txt", "device"),
            (r"C:\a\Com1.tar.gz", "device"),
            (r"C:\a\lpt².txt", "device"),
            (r"C:\a\aux .txt", "device"),
        ] {
            let error = Place::parse(text).unwrap_err();
            assert_eq!(error.kind, ErrorKind::Invalid);
            assert!(error.message.contains(reason), "{text}: {}", error.message);
        }
    }

    #[test]
    fn a_new_name_is_a_plain_name() {
        assert_eq!(check_new_name("report 2.txt"), Ok(()));
        for wrong in ["", " ", ".", "..", "../a", r"a\b", "a:b", "a*", "NUL", "a.", "a "] {
            assert!(check_new_name(wrong).unwrap_err().message.contains("plain name"), "{wrong}");
        }
    }

    #[test]
    fn only_what_is_surely_on_this_computer_counts_as_local() {
        for path in [r"C:\a", r"\\?\C:\a", r"\??\c:\a", r"\\?\Volume{1}\", r"..\a", "a", "a/b", "/a"] {
            assert!(is_local(Path::new(path)), "{path}");
        }
        for path in [
            r"\\nas\share",
            "//nas/share",
            r"\\?\UNC\nas\share",
            r"\??\UNC\nas\share",
            r"\\?\Global\UNC\nas\share",
            r"\\?\GLOBALROOT\Device\Mup\nas\share",
            r"\Device\Mup\nas\share",
            r"\\.\C:\",
            "C:a",
        ] {
            assert!(!is_local(Path::new(path)), "{path}");
        }
        let link = Path::new("link");
        assert_eq!(local_target(link, Ok(r"..\a".into())), Ok(PathBuf::from(r"..\a")));
        assert_eq!(local_target(link, Ok(r"\\?\UNC\nas\share".into())), Err(r"\\nas\share".into()));
        let strange = r"GLOBALROOT\Device\Mup\nas\share";
        assert_eq!(local_target(link, Ok(format!(r"\\?\{strange}").into())), Err(strange.into()));
        assert_eq!(local_target(link, Err(io::ErrorKind::InvalidInput.into())), Err("link".into()), "nobody knows where it leads");
    }

    #[cfg(unix)]
    #[test]
    fn where_updates_come_from_may_be_out_of_reach() {
        use std::os::unix::fs::PermissionsExt;

        let room = Room::new("source");
        let source = room.dir.join("Source");
        fs::create_dir_all(source.join("deep")).unwrap();
        let set = |mode| fs::set_permissions(&source, fs::Permissions::from_mode(mode)).unwrap();
        set(0o000);
        assert!(Disk::new(&room.system, &[&source], &[]).is_err(), "its own folder must be readable");
        // The folder with the user's own notes is in both lists.
        let disk = Disk::new(&room.system, &[&room.dir.join("own"), &source], &[&source]).unwrap();
        set(0o755);
        for path in [source.clone(), source.join("deep"), source.join("zerzura.exe"), room.dir.join("SOURCE/deep")] {
            assert!(disk.is_closed(&path), "{path:?}: it is closed by its name");
        }
        assert!(!disk.is_closed(&room.dir.join("Source 2")) && !disk.is_closed(&room.dir));
        assert!(disk.list(&source, &mut || Ok(())).is_err());
    }

    #[test]
    fn programs_that_were_installed_for_one_user_need_no_yes() {
        let room = Room::new("installed");
        let program = room.dir.join("Programs/Editor/editor.exe");
        fs::create_dir_all(program.parent().unwrap()).unwrap();
        fs::write(&program, "").unwrap();
        let folder = |name: &str| vec![real(&room.dir.join(name))];
        assert!(!is_anyones(&program, &folder("Programs")));
        assert!(is_anyones(&program, &folder("Prog")) && is_anyones(&program, &[]));
        fs::write(program.with_file_name("editor.exe:Zone.Identifier"), "").unwrap();
        assert!(is_anyones(&program, &folder("Programs")), "a browser saved it there");
    }

    #[test]
    fn what_is_closed_is_recognised_by_its_names_on_the_network() {
        let own = names(Path::new(r"\\?\C:\Users\A b\AppData\Local\Zerzura"));
        assert_eq!(own, ["users", "a b", "appdata", "local", "zerzura"]);
        for (path, expected) in [
            (r"\\wsl.localhost\x\run\desktop\mnt\host\c\Users\A b\AppData\Local\Zerzura\token", true),
            (r"\\?\UNC\nas\Users\a b\APPDATA\local\zerzura", true),
            (r"\\localhost\C$\Users\AB0C~1\AppData\Local\Zerzura", true),
            (r"\\nas\c\Users\A b\AppData\Local", false),
            (r"\\nas\c\Users\A b\AppData\Zerzura\Local", false),
            (r"\\nas\c\Users\ab\AppData\Local\Zerzura", false),
        ] {
            assert_eq!(goes_by(&names(Path::new(path)), &own), expected, "{path}");
        }
    }

    /// A folder with a closed one next to it, and a copy of everything in the first.
    struct Room {
        dir: PathBuf,
        system: crate::fake::Fake,
    }

    impl Room {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("zerzura-room-{}-{name}", std::process::id()));
            for file in ["own/token", "project/a.txt"] {
                fs::create_dir_all(dir.join(file).parent().unwrap()).unwrap();
                fs::write(dir.join(file), file).unwrap();
            }
            Self { dir, system: Default::default() }
        }
        fn plan(&self, disk: &Disk, from: &str, to: &str) -> Result<Plan> {
            let order = Order { from: vec![self.dir.join(from)], to: self.dir.join(to), rename: None, overwrite: true };
            disk.plan(&order, &mut || Ok(()))
        }
    }

    impl Drop for Room {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn what_is_made_in_a_closed_folder_later_is_closed_too() {
        let room = Room::new("later");
        let own = room.dir.join("own");
        let disk = Disk::new(&room.system, &[&own], &[]).unwrap();
        fs::create_dir(own.join("new")).unwrap();
        fs::write(own.join("new/log"), "").unwrap();
        for (from, to) in [("own/new/log", "out"), ("own/new", "out"), ("project", "own/new"), ("project", "own/new/deep")] {
            assert_eq!(room.plan(&disk, from, to).err().map(|e| e.kind), Some(ErrorKind::Denied), "{from} to {to}");
        }
        assert_eq!(disk.list(&own.join("new"), &mut || Ok(())).unwrap_err().kind, ErrorKind::Denied);
    }

    #[test]
    fn a_closed_folder_that_was_moved_stays_closed() {
        let room = Room::new("moved");
        let disk = Disk::new(&room.system, &[&room.dir.join("own")], &[]).unwrap();
        // In this order, or the new file may get the number of the old one.
        fs::write(room.dir.join("own/new"), "").unwrap();
        fs::remove_file(room.dir.join("own/token")).unwrap();
        fs::rename(room.dir.join("own"), room.dir.join("project/own")).unwrap();
        assert_eq!(room.plan(&disk, "project", "out").err().map(|e| e.kind), Some(ErrorKind::Denied));
    }

    #[cfg(unix)]
    #[test]
    fn no_folder_is_made_where_a_link_leads_since_the_plan() {
        let room = Room::new("swapped");
        let (own, out) = (room.dir.join("own"), room.dir.join("out"));
        fs::create_dir(&out).unwrap();
        let disk = Disk::new(&room.system, &[&own], &[]).unwrap();
        let plan = room.plan(&disk, "project", "out").unwrap();
        fs::remove_dir(&out).unwrap();
        std::os::unix::fs::symlink(&own, &out).unwrap();
        let error = disk.carry_out(&plan, &mut || Ok(())).unwrap_err();
        assert!(error.kind == ErrorKind::Stale && error.message.ends_with("0 of 1 files were copied."), "{error:?}");
        assert_eq!(fs::read_dir(&own).unwrap().count(), 1);
    }

    #[test]
    fn a_replaced_file_gives_its_room_back() {
        let file = |size, replaces| File {
            from: PathBuf::new(),
            source: FileId { disk: 0, number: 0 },
            size,
            to: PathBuf::new(),
            folder: 0,
            replaces,
        };
        let room = |files: Vec<File>| Plan { files, ..Plan::default() }.room();
        assert_eq!(room(vec![]), 0);
        assert_eq!(room(vec![file(10, None), file(20, None)]), 30);
        assert_eq!(room(vec![file(10, Some(10)), file(10, Some(10)), file(10, Some(10))]), 10);
        assert_eq!(room(vec![file(10, Some(50)), file(30, None)]), 10);
        assert_eq!(room(vec![file(10, None), file(30, Some(5)), file(4, None)]), 40);
    }

    #[cfg(unix)]
    #[test]
    fn what_cannot_be_removed_yet_is_tried_again_and_soon_given_up_after_a_stop() {
        use std::os::unix::fs::PermissionsExt;
        let room = Room::new("remains");
        let (folder, partial) = (room.dir.join("project"), room.dir.join("project/a.txt"));
        let allow = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        allow(&partial, 0o444);
        allow(&folder, 0o555);
        let stopped = || Err(Error::new(ErrorKind::Stopped, ""));
        let started = Instant::now();
        assert!(!is_removed(&partial, &mut || stopped()));
        assert!(started.elapsed() < Duration::from_millis(300), "{:?}", started.elapsed());
        assert!(!fs::metadata(&partial).unwrap().permissions().readonly(), "some systems do not remove what is read-only");
        let removed = is_removed(&partial, &mut || {
            allow(&folder, 0o755);
            Ok(())
        });
        assert!(removed && !partial.exists());
    }

    #[test]
    fn paths_are_shown_the_way_people_write_them() {
        assert_eq!(show(Path::new(r"\\?\C:\a")), r"C:\a");
        assert_eq!(show(Path::new(r"\\?\UNC\nas\share\a")), r"\\nas\share\a");
        assert_eq!(show(Path::new(r"C:\a")), r"C:\a");
    }

    #[test]
    fn a_single_closed_file_leaves_the_folder_around_it_open() {
        let dir = std::env::temp_dir().join(format!("zerzura-closed-{}", std::process::id()));
        for name in ["home/token", "home/other", "new/token"] {
            fs::create_dir_all(dir.join(name).parent().unwrap()).unwrap();
            fs::write(dir.join(name), name).unwrap();
        }
        let (fake, token) = (crate::fake::Fake::default(), dir.join("home/token"));
        let disk = Disk::new(&fake, &[&token], &[]).unwrap();
        let copy = |from: &str, to: &str| {
            let order = Order { from: vec![dir.join(from)], to: dir.join(to), rename: None, overwrite: true };
            disk.plan(&order, &mut || Ok(())).map(|plan| plan.files())
        };
        assert_eq!(copy("home/token", "out").unwrap_err().kind, ErrorKind::Denied);
        assert_eq!(copy("new/token", "home").unwrap_err().kind, ErrorKind::Denied);
        assert_eq!(copy("home", "out").unwrap_err().kind, ErrorKind::Denied);
        assert_eq!(copy("home/other", "out"), Ok(1));
        assert_eq!(copy("new", "home"), Ok(1));
        assert!(disk.list(&dir.join("home"), &mut || Ok(())).is_ok());
        assert!(disk.list(&token, &mut || Ok(())).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn strange_dates_are_left_out() {
        assert_eq!(date(SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000)).unwrap(), "1970-01-12T13:46:40Z");
        assert_eq!(date(SystemTime::UNIX_EPOCH - Duration::from_secs(1)), None);
        assert_eq!(date(SystemTime::UNIX_EPOCH + Duration::from_secs(300_000_000_000)), None);
    }
}
