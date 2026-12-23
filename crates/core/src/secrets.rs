//! Passwords the assistant can use without ever seeing them. It names a secret, and Zerzura reads it from the one
//! folder the owner chose. A secret is tied to the places where the owner allowed it: a page or an app that only looks
//! like the right one is another place.

use std::fmt::{self, Display, Formatter};
use std::fs::{self, DirEntry, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
pub use zeroize::Zeroizing;

use crate::config::Config;
use crate::consent::Seal;
use crate::files::{is_local, show};
use crate::install::{new_key, read_settings};
use crate::platform::{Files, Surroundings};
use crate::{Error, ErrorKind, Result, lock};

const LARGEST_FILE: usize = 64 * 1024;
/// Of a value, in characters. More than any site takes.
const LONGEST: usize = 1000;
/// In bytes. A name longer than this is more likely a value that has none.
const LONGEST_NAME: usize = 40;
const HOW_TO: &str = "To choose one, the user runs: zerzura secrets <folder>";

fn failed(message: impl Display) -> Error {
    Error::new(ErrorKind::Failed, format!("{message} Nothing was filled in."))
}

/// It has no `Debug`, so it cannot end up in a message by accident. It is wiped from memory when it is dropped.
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn text(&self) -> &str {
        &self.0
    }
}

/// What the owner says yes to. Everybody may see a name, so a yes for it is none for the rest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Name,
    Secret,
}

impl Kind {
    pub fn of(field: &str) -> Self {
        if ["username", "email"].iter().any(|name| name.eq_ignore_ascii_case(field)) { Self::Name } else { Self::Secret }
    }
}

/// Where a secret is filled in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Place {
    /// The host of the page the field is on, with its port when that is not the usual one. The page can be a part of
    /// others. A page can pretend that a part of it is another page, but it cannot hide itself, so these count too.
    Site {
        host: String,
        within: Vec<String>,
        /// The full path of the browser.
        browser: String,
    },
    /// The full path of the program.
    App(String),
    /// The same, for an app that shows pages, and only it knows which.
    Viewer(String),
}

/// Asks on behalf of other programs and computers, and does not tell which.
const FOR_OTHERS: &str = "credentialuibroker.exe";

impl Place {
    pub fn of(surroundings: &Surroundings) -> Result<Self> {
        let refused = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} Nothing was filled in. Ask the user to fill it in.")));
        let (Surroundings::Program(path) | Surroundings::Viewer(path) | Surroundings::Pages { program: path, .. }) = surroundings;
        let program = show(path).to_lowercase();
        match program.rsplit(['\\', '/']).next() {
            None | Some("") => return refused("Zerzura cannot tell which app this field belongs to."),
            Some(FOR_OTHERS) => return refused("This window of Windows does not tell who gets the password."),
            Some(_) => {}
        }
        match surroundings {
            Surroundings::Program(_) => Ok(Self::App(program)),
            Surroundings::Viewer(_) => Ok(Self::Viewer(program)),
            Surroundings::Pages { addresses, .. } => {
                let Some(mut hosts) = addresses.iter().map(|address| host(address)).collect::<Option<Vec<_>>>() else {
                    return refused("The page of this field, or a page around it, has no address that starts with https.");
                };
                if hosts.is_empty() {
                    return refused("The address of this page cannot be read.");
                }
                let host = hosts.remove(0);
                let mut within: Vec<String> = Vec::new();
                for around in hosts {
                    if !belongs_to(&around, &host) && !within.contains(&around) {
                        within.push(around);
                    }
                }
                Ok(Self::Site { host, within, browser: program })
            }
        }
    }

    /// Whether one yes is enough here. The page of somebody else around a frame can make one that looks the same, and an app
    /// that shows pages can show another one the next time.
    pub fn stays_the_same(&self) -> bool {
        match self {
            Self::App(_) => true,
            Self::Viewer(_) => false,
            Self::Site { host, within, .. } => within.iter().all(|around| belongs_to(host, around)),
        }
    }

    /// Whether the yes for the `allowed` place also counts here.
    fn is_covered_by(&self, allowed: &Self) -> bool {
        match (self, allowed) {
            (Self::App(this), Self::App(allowed)) | (Self::Viewer(this), Self::Viewer(allowed)) => this == allowed,
            (Self::Site { host, within, browser }, Self::Site { host: site, within: around, browser: shown_in }) => {
                let known = |page: &String| [site].into_iter().chain(around).any(|allowed| belongs_to(page, allowed));
                browser == shown_in && belongs_to(host, site) && within.iter().all(known)
            }
            _ => false,
        }
    }
}

impl Display for Place {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(path) | Self::Viewer(path) => f.write_str(path),
            Self::Site { host, within, .. } => {
                f.write_str(host)?;
                within.iter().try_for_each(|around| write!(f, ", inside a page of {around}"))
            }
        }
    }
}

/// The host in an `https` address. Nothing for anything unusual, because whoever made the address may want it to be
/// taken for another one.
fn host(address: &str) -> Option<String> {
    let (scheme, rest) = address.split_once("://")?;
    let whole = rest.split(['/', '?', '#']).next()?;
    let (host, port) = match whole.split_once(':') {
        Some((host, port)) => (host, Some(port.parse::<u16>().ok()?)),
        None => (whole, None),
    };
    let is_label = |label: &str| !label.is_empty() && label.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'));
    if !scheme.eq_ignore_ascii_case("https") || host.len() > 253 || !host.split('.').all(is_label) {
        return None;
    }
    let host = host.to_ascii_lowercase();
    Some(port.filter(|port| *port != 443).map_or(host.clone(), |port| format!("{host}:{port}")))
}

/// Whether this is the same host, or a part of it: `login.example.com` belongs to `example.com`. Nothing belongs to an
/// ending that anybody can register a name under, such as `co.id` or `github.io`.
fn belongs_to(host: &str, allowed: &str) -> bool {
    let name = |host: &str| host.split(':').next().and_then(psl::domain_str).map(str::to_owned);
    let is_below = || host.strip_suffix(allowed).is_some_and(|rest| rest.ends_with('.'));
    host == allowed || is_below() && name(host).is_some() && name(host) == name(allowed)
}

/// One file with secrets, as it is called on the disk. Another file under the same name has another number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    pub name: String,
    number: String,
}

/// Where one kind of value of a secret was used with the yes of the owner.
#[derive(Serialize, Deserialize)]
struct Tie {
    secret: String,
    number: String,
    kind: Kind,
    place: Place,
}

impl Tie {
    /// Who may know the secret may know the name that goes with it.
    fn is_for(&self, secret: &Named, kind: Kind) -> bool {
        (self.kind == kind || kind == Kind::Name) && self.number == secret.number && self.secret == secret.name.to_lowercase()
    }
}

#[derive(Serialize, Deserialize)]
struct Kept {
    folder: String,
    ties: Vec<Tie>,
}

/// Next to the settings, which cannot tell another place for it.
pub fn file(settings: &Path) -> PathBuf {
    settings.with_file_name("secrets.sealed")
}

/// The sealed file as Windows compares paths.
fn name(settings: &Path) -> String {
    let file = file(settings);
    show(&std::path::absolute(&file).unwrap_or(file)).to_lowercase()
}

/// Other sealed files start with another word, and a copy from another user, from another folder or from before the last
/// choice does not fit.
fn start(settings: &Path, seal: &dyn Seal) -> Result<String> {
    let name = name(settings);
    let number = seal.number(&name).ok_or_else(|| Error::new(ErrorKind::NotFound, "No folder with secrets is chosen."))?;
    Ok(format!("secrets\n{}\n{name}\n{number}\n", seal.user()?))
}

/// From here on, no choice counts, and no yes for a secret, whatever the settings say and whatever lies next to them.
pub fn forget(settings: &Path, seal: &dyn Seal) -> Result<()> {
    seal.set_number(&name(settings), None)
}

impl Kept {
    /// Whatever cannot be read counts as nothing.
    fn read(settings: &Path, seal: &dyn Seal) -> Option<Self> {
        let text = seal.open(&fs::read(file(settings)).ok()?)?;
        serde_json::from_str(text.strip_prefix(&start(settings, seal).ok()?)?).ok()
    }

    fn write(&self, settings: &Path, seal: &dyn Seal) -> Result<()> {
        let kept = serde_json::to_string(self).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))?;
        write_whole(&file(settings), &seal.seal(&(start(settings, seal)? + &kept))?)
    }
}

/// All of it, or nothing.
fn write_whole(file: &Path, contents: &[u8]) -> Result<()> {
    let new = PathBuf::from(format!("{}.new", file.display()));
    let written = File::create(&new).and_then(|mut new| {
        new.write_all(contents)?;
        new.sync_all()
    });
    written
        .and_then(|()| fs::rename(&new, file))
        .map_err(|e| Error::new(ErrorKind::Failed, format!("Could not write {}: {e}.", file.display())))
}

const ONLY_SECRETS: &str = "Choose a folder that holds nothing but the files with the secrets, which end in .env.";

/// The name of the secret in this file, when it is one by its ending.
fn name_of(entry: &DirEntry) -> Option<String> {
    let file = entry.file_name();
    let (name, ending) = file.to_str()?.rsplit_once('.')?;
    (!name.is_empty() && ending.eq_ignore_ascii_case("env")).then(|| name.to_owned())
}

/// Looks at a folder before the owner is asked about it. Returns its real path.
pub fn check_folder(folder: &Path, data_dir: &Path) -> Result<PathBuf> {
    let wrong = |text: String| Error::new(ErrorKind::Invalid, format!("{}: {text}", folder.display()));
    if !is_local(folder) {
        return Err(wrong("The folder must be on this computer.".into()));
    }
    let real = |path: &Path| fs::canonicalize(path).map_err(|e| wrong(format!("{e}.")));
    let found = real(folder)?;
    if !found.is_dir() {
        return Err(wrong("This is no folder.".into()));
    }
    // All of it is closed to the assistant from then on.
    if found.parent().is_none() || real(data_dir)?.starts_with(&found) {
        return Err(wrong(ONLY_SECRETS.into()));
    }
    for entry in fs::read_dir(&found).map_err(|e| wrong(format!("{e}.")))? {
        let entry = entry.map_err(|e| wrong(format!("{e}.")))?;
        if name_of(&entry).is_none() || !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            return Err(wrong(format!("{ONLY_SECRETS} There is also {:?}.", entry.file_name().to_string_lossy())));
        }
    }
    Ok(PathBuf::from(show(&found)))
}

/// Uses the secrets in this folder from the next start on. Only for when the owner said yes on the screen, after
/// [`check_folder`], whose answer this needs. Where secrets of another folder were used is forgotten.
pub fn register(shown: &Path, settings: &Path, data_dir: &Path, seal: &dyn Seal) -> Result<()> {
    let folder = show(&check_folder(shown, data_dir)?);
    if folder != show(shown) {
        return Err(Error::new(ErrorKind::Failed, format!("{} leads to {folder} now. Nothing was changed.", shown.display())));
    }
    let mut all = read_settings(settings)?;
    let ties = Kept::read(settings, seal).filter(|kept| kept.folder == folder).map(|kept| kept.ties).unwrap_or_default();
    all.insert("secrets".into(), folder.clone().into());
    let text = serde_json::to_string_pretty(&all).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))?;
    write_whole(settings, text.as_bytes())?;
    seal.set_number(&name(settings), Some(&new_key()?))?;
    Kept { folder, ties }.write(settings, seal)
}

pub struct Secrets {
    settings: PathBuf,
    /// Nothing when the owner chose none.
    folder: Option<PathBuf>,
    ties: Mutex<Vec<Tie>>,
    /// The files that were read for [`Secrets::look`], as they were then.
    seen: Mutex<Vec<Stamp>>,
}

/// The name of a file, how long it is, and when it was written.
type Stamp = (String, u64, Option<SystemTime>);

impl Secrets {
    /// The word in the settings is not enough, because an assistant could type it there.
    pub fn new(config: &Config, seal: &dyn Seal) -> Self {
        let named = config.secrets.as_ref().map(|folder| show(folder));
        if named.is_none() {
            // So the last choice does not count again once somebody types the folder there.
            let _ = forget(&config.settings, seal);
        }
        let kept = Kept::read(&config.settings, seal).filter(|kept| Some(&kept.folder) == named.as_ref());
        let (folder, ties) = kept.map(|kept| (PathBuf::from(kept.folder), kept.ties)).unzip();
        Self { settings: config.settings.clone(), folder, ties: Mutex::new(ties.unwrap_or_default()), seen: Mutex::default() }
    }

    pub fn are_chosen(&self) -> bool {
        self.folder.is_some()
    }

    fn files(&self) -> Result<Vec<(String, DirEntry)>> {
        let Some(folder) = &self.folder else {
            return Err(failed(format!("The user has not chosen a folder for secrets. {HOW_TO}")));
        };
        let unreadable = |e: io::Error| failed(format!("The folder with the secrets cannot be read: {e}."));
        if show(&fs::canonicalize(folder).map_err(unreadable)?) != show(folder) {
            return Err(failed(format!("The folder with the secrets was replaced by a link. {HOW_TO}")));
        }
        let mut files = Vec::new();
        for entry in fs::read_dir(folder).map_err(unreadable)? {
            let entry = entry.map_err(unreadable)?;
            files.extend(name_of(&entry).map(|name| (name, entry)));
        }
        files.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(files)
    }

    /// The names of all secrets, with the names of what each of them holds, or what is wrong with it.
    pub fn list(&self) -> Result<Vec<(String, Result<Vec<String>>)>> {
        let fields = |entry: &DirEntry| Ok(read(entry)?.into_iter().map(|(field, _)| field).collect());
        Ok(self.files()?.into_iter().map(|(name, entry)| (name, fields(&entry))).collect())
    }

    /// Hands over every value that must stay hidden, from files that are new or were changed since the last time.
    pub fn look(&self, mut found: impl FnMut(&str)) {
        let Ok(files) = self.files() else { return };
        let mut seen = lock(&self.seen);
        let before = std::mem::take(&mut *seen);
        for (name, entry) in files {
            let Ok(about) = fs::symlink_metadata(entry.path()) else { continue };
            let stamp = (name, about.len(), about.modified().ok());
            if !before.contains(&stamp) {
                // One that cannot be read now is tried again the next time.
                let Ok(fields) = read(&entry) else { continue };
                let hidden = fields.iter().filter(|(field, _)| Kind::of(field) == Kind::Secret);
                hidden.for_each(|(_, value)| found(value.text()));
            }
            seen.push(stamp);
        }
    }

    /// The secret as it is called on the disk, and the value of one of its fields. No path is ever made of `name`.
    pub fn get(&self, name: &str, field: &str, disk: &dyn Files) -> Result<(Named, Secret)> {
        let files = self.files()?;
        let names = || files.iter().map(|(name, _)| format!("{name:?}")).collect::<Vec<_>>().join(", ");
        let is_it = |found: &&(String, DirEntry)| found.0.to_lowercase() == name.to_lowercase();
        let missing = |text: String| Error::new(ErrorKind::NotFound, format!("{text} Nothing was filled in."));
        let (found, entry) = match files.iter().filter(is_it).collect::<Vec<_>>()[..] {
            [found] => found,
            [] if files.is_empty() => return Err(missing("The folder with the secrets is empty.".into())),
            [] => return Err(missing(format!("There is no secret {name:?}. There is: {}.", names()))),
            _ => return Err(missing(format!("There are several secrets {name:?} that differ only in capitals."))),
        };
        let mut fields = read(entry).map_err(|e| failed(format!("The secret {found:?} cannot be used: {}", e.message)))?;
        let at = fields.iter().position(|(known, _)| known.eq_ignore_ascii_case(field));
        let Some(at) = at else {
            let known: Vec<_> = fields.iter().map(|(known, _)| format!("{known:?}")).collect();
            return Err(missing(format!("The secret {found:?} has no {field:?}. It has: {}.", known.join(", "))));
        };
        let id = disk.file_id(&entry.path()).map_err(|e| failed(format!("The secret {found:?} cannot be told from others: {e}.")))?;
        Ok((Named { name: found.clone(), number: format!("{:x}-{:x}", id.disk, id.number) }, fields.swap_remove(at).1))
    }

    /// Whether the owner already allowed this kind of value of the secret at this place.
    pub fn is_known(&self, secret: &Named, kind: Kind, place: &Place) -> bool {
        lock(&self.ties).iter().any(|tie| tie.is_for(secret, kind) && place.is_covered_by(&tie.place))
    }

    /// Where this kind of value of the secret was used so far.
    pub fn places(&self, secret: &Named, kind: Kind) -> Vec<Place> {
        lock(&self.ties).iter().filter(|tie| tie.is_for(secret, kind)).map(|tie| tie.place.clone()).collect()
    }

    /// The owner said yes, and it was filled in.
    pub fn remember(&self, secret: &Named, kind: Kind, place: Place, seal: &dyn Seal) -> Result<()> {
        if self.is_known(secret, kind, &place) {
            return Ok(());
        }
        let mut ties = lock(&self.ties);
        // The owner may have chosen another folder meanwhile, or none, and that must not be undone.
        let kept = Kept::read(&self.settings, seal).filter(|kept| self.folder.as_ref().is_some_and(|folder| show(folder) == kept.folder));
        let mut kept = kept.ok_or_else(|| Error::new(ErrorKind::Stale, "The folder with the secrets is no longer the chosen one."))?;
        kept.ties.push(Tie { secret: secret.name.to_lowercase(), number: secret.number.clone(), kind, place });
        let written = kept.write(&self.settings, seal);
        *ties = kept.ties;
        written
    }
}

/// Everything in one file. No message says anything of what is in it, except its field names.
fn read(entry: &DirEntry) -> Result<Vec<(String, Secret)>> {
    let wrong = |text: &str| Error::new(ErrorKind::Failed, text);
    let unreadable = |e: io::Error| Error::new(ErrorKind::Failed, format!("It cannot be read: {e}."));
    if !entry.file_type().map_err(unreadable)?.is_file() {
        return Err(wrong("It is a link or a folder, and only files count."));
    }
    // Made as large as it can get at once: growing would leave pieces behind in memory.
    let mut bytes = Zeroizing::new(Vec::with_capacity(LARGEST_FILE + 1));
    File::open(entry.path()).map_err(unreadable)?.take(LARGEST_FILE as u64 + 1).read_to_end(&mut bytes).map_err(unreadable)?;
    if bytes.len() > LARGEST_FILE {
        return Err(wrong("It is too large."));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| wrong("It is not saved as UTF-8."))?;
    parse(text.trim_start_matches('\u{feff}'))
}

fn parse(text: &str) -> Result<Vec<(String, Secret)>> {
    let mut fields: Vec<(String, Secret)> = Vec::new();
    for (at, line) in text.lines().enumerate() {
        let wrong = |text: &str| Error::new(ErrorKind::Failed, format!("Line {}: {text}", at + 1));
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (name, value) = line.split_once('=').ok_or_else(|| wrong("It has no =."))?;
        let name = name.trim().strip_prefix("export ").unwrap_or(name).trim();
        if name.is_empty() || !name.bytes().all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-' | b'.')) {
            return Err(wrong("The name before = may only have letters, digits, - _ and a dot."));
        }
        let value = unquoted(value.trim()).map_err(wrong)?;
        // A value alone can end in =, and then it must not be told as a name.
        if name.len() > LONGEST_NAME || value.trim().trim_matches('=').is_empty() {
            return Err(wrong("It must have a short name, then = and the value."));
        }
        if fields.iter().any(|(known, _)| known.eq_ignore_ascii_case(name)) {
            return Err(wrong(&format!("There is a second {name}.")));
        }
        if value.chars().any(char::is_control) || value.chars().count() > LONGEST {
            return Err(wrong(&format!("{name} does not fit into a field.")));
        }
        fields.push((name.to_owned(), Secret(value)));
    }
    if fields.is_empty() { Err(Error::new(ErrorKind::Failed, "It is empty.")) } else { Ok(fields) }
}

/// The value without its quotes, and without a comment behind it. Whatever could be meant in two ways is an error.
fn unquoted(text: &str) -> std::result::Result<Zeroizing<String>, &'static str> {
    let mut value = Zeroizing::new(String::with_capacity(text.len()));
    let quote = match text.chars().next() {
        Some(quote @ ('"' | '\'')) => quote,
        Some('#') => return Err("A value that starts with # must be in single quotes."),
        _ => {
            let is_comment = |(at, _): &(usize, &str)| text[..*at].ends_with(char::is_whitespace);
            let end = text.match_indices('#').find(is_comment).map_or(text.len(), |(at, _)| at);
            value.push_str(text[..end].trim_end());
            return Ok(value);
        }
    };
    let mut letters = text[1..].chars();
    loop {
        match letters.next() {
            None => return Err("The quote at the start has no end."),
            Some(letter) if letter == quote => break,
            Some('\\') if quote == '"' => match letters.next() {
                Some(letter @ ('"' | '\\')) => value.push(letter),
                _ => return Err("Put a value with \\ in it in single quotes."),
            },
            Some(letter) => value.push(letter),
        }
    }
    let rest = letters.as_str().trim_start();
    if rest.is_empty() || rest.starts_with('#') { Ok(value) } else { Err("There is something behind the closing quote.") }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;
    use std::marker::PhantomData;

    use super::*;
    use crate::consent::{self, Choice, PretendSeal};
    use crate::fake::Fake;

    const ME: PretendSeal = PretendSeal("me");
    const VALUE: &str = "moon light 42";

    #[test]
    fn only_a_plain_https_address_has_a_host() {
        for (address, wanted) in [
            ("https://example.com", Some("example.com")),
            ("HTTPS://Login.Example.com/a?b#c", Some("login.example.com")),
            ("https://example.com:443/", Some("example.com")),
            ("https://example.com:8443/", Some("example.com:8443")),
            ("https://example.com?x=https://bank.test/", Some("example.com")),
            ("https://example.com#@bank.test", Some("example.com")),
            ("https://127.0.0.1/", Some("127.0.0.1")),
            ("http://example.com/", None),
            ("https:/example.com/", None),
            ("https:///example.com/", None),
            ("https://", None),
            ("https://example.com\u{40}bank.test/", None),
            ("https://example.com:x\u{40}bank.test/", None),
            ("https://example.com:/", None),
            ("https://example.com:99999/", None),
            ("https://example.com:80:80/", None),
            ("https://example.com\\@bank.test/", None),
            ("https://example.com./", None),
            ("https://example..com/", None),
            ("https://ex ample.com/", None),
            ("https://ex\u{430}mple.com/", None),
            ("https://[::1]/", None),
            ("ahttps://example.com/", None),
            ("view-source:https://example.com/", None),
            ("", None),
        ] {
            assert_eq!(host(address).as_deref(), wanted, "{address}");
        }
        assert_eq!(host(&format!("https://{}.com/", "a".repeat(260))), None);
    }

    #[test]
    fn a_part_of_a_site_belongs_to_it_and_a_neighbour_does_not() {
        for (host, allowed, belongs) in [
            ("example.com", "example.com", true),
            ("login.example.com", "example.com", true),
            ("a.b.example.co.id", "example.co.id", true),
            ("login.example.com:8443", "example.com:8443", true),
            ("localhost:3000", "localhost:3000", true),
            ("example.com", "login.example.com", false),
            ("badexample.com", "example.com", false),
            ("xlogin.example.com", "login.example.com", false),
            ("example.com.evil.test", "example.com", false),
            ("login.example.com:8443", "example.com", false),
            ("login.example.com", "example.com:8443", false),
            // Anybody can register a name under these.
            ("evil.co.id", "co.id", false),
            ("evil.github.io", "github.io", false),
            ("evil.com", "com", false),
            ("evil.localhost", "localhost", false),
            ("co.id", "co.id", true),
        ] {
            assert_eq!(belongs_to(host, allowed), belongs, "{host} {allowed}");
        }
    }

    const BROWSER: &str = r"C:\Program Files\Browser\browser.exe";

    fn page(addresses: &[&str]) -> Place {
        shown_by(BROWSER, addresses)
    }

    fn shown_by(program: &str, addresses: &[&str]) -> Place {
        let addresses = addresses.iter().map(|address| format!("https://{address}/")).collect();
        Place::of(&Surroundings::Pages { addresses, program: program.into() }).unwrap()
    }

    fn viewer(path: &str) -> Place {
        Place::of(&Surroundings::Viewer(path.into())).unwrap()
    }

    fn app(path: &str) -> Result<Place> {
        Place::of(&Surroundings::Program(path.into()))
    }

    #[test]
    fn a_yes_counts_only_where_it_was_given() {
        for (here, allowed, counts) in [
            (page(&["bank.test"]), page(&["bank.test"]), true),
            (page(&["login.bank.test"]), page(&["bank.test"]), true),
            (page(&["bank.test"]), page(&["shop.test"]), false),
            // A frame, with the pages around it.
            (page(&["bank.test", "shop.test"]), page(&["bank.test"]), false),
            (page(&["bank.test", "shop.test"]), page(&["shop.test"]), false),
            (page(&["shop.test"]), page(&["bank.test", "shop.test"]), false),
            (page(&["shop.test", "bank.test"]), page(&["bank.test", "shop.test"]), false),
            (page(&["bank.test", "shop.test"]), page(&["bank.test", "shop.test"]), true),
            (page(&["bank.test", "shop.test", "evil.test"]), page(&["bank.test", "shop.test"]), false),
            (page(&["bank.test", "bank.test"]), page(&["bank.test"]), true),
            (page(&["bank.test", "login.bank.test"]), page(&["bank.test"]), true),
            (app(r"C:\Apps\Mail.exe").unwrap(), app(r"\\?\c:\apps\mail.exe").unwrap(), true),
            (app(r"C:\Temp\mail.exe").unwrap(), app(r"C:\Apps\mail.exe").unwrap(), false),
            (app(r"C:\Apps\bank.test").unwrap(), page(&["bank.test"]), false),
            (page(&["bank.test"]), app(r"C:\Apps\bank.test").unwrap(), false),
            // The same address in another program.
            (shown_by(&BROWSER.to_uppercase(), &["bank.test"]), page(&["bank.test"]), true),
            (shown_by(r"C:\Other\browser.exe", &["bank.test"]), page(&["bank.test"]), false),
            (page(&["bank.test"]), app(BROWSER).unwrap(), false),
            (viewer(BROWSER), page(&["bank.test"]), false),
            (viewer(BROWSER), app(BROWSER).unwrap(), false),
            (app(BROWSER).unwrap(), viewer(BROWSER), false),
            (viewer(BROWSER), viewer(BROWSER), true),
        ] {
            assert_eq!(here.is_covered_by(&allowed), counts, "{here} | {allowed}");
        }
        for wrong in ["", r"C:\", r"C:\Windows\System32\CredentialUIBroker.exe"] {
            assert_eq!(app(wrong).unwrap_err().kind, ErrorKind::Denied, "{wrong}");
            let pages = Surroundings::Pages { addresses: vec!["https://bank.test/".into()], program: wrong.into() };
            assert_eq!(Place::of(&pages).unwrap_err().kind, ErrorKind::Denied, "{wrong}");
        }
        assert!(Place::of(&Surroundings::Pages { addresses: Vec::new(), program: BROWSER.into() }).is_err());
    }

    #[test]
    fn one_yes_is_not_enough_where_somebody_else_can_look_the_same() {
        for (place, is_enough) in [
            (page(&["bank.test"]), true),
            (page(&["login.bank.test", "bank.test"]), true),
            (page(&["bank.test", "shop.test"]), false),
            (page(&["bank.test", "login.bank.test"]), true),
            (page(&["login.bank.test", "bank.test", "shop.test"]), false),
            (viewer(r"C:\Temp\browser.exe"), false),
            (app(r"C:\Apps\mail.exe").unwrap(), true),
        ] {
            assert_eq!(place.stays_the_same(), is_enough, "{place}");
        }
    }

    fn fields(text: &str) -> std::result::Result<Vec<(String, String)>, String> {
        let found = parse(text).map_err(|e| e.message)?;
        Ok(found.into_iter().map(|(name, value)| (name, value.text().to_owned())).collect())
    }

    #[test]
    fn lines_are_read_as_in_other_env_files() {
        for (line, value) in [
            ("p=abc", "abc"),
            ("  p  =  a b c  ", "a b c"),
            ("export p=abc", "abc"),
            ("p=a#b", "a#b"),
            ("p=a #b", "a"),
            ("p=a=b==", "a=b=="),
            ("p=a\"b'c", "a\"b'c"),
            (r"p=a\b", r"a\b"),
            ("p=\" a # b \"", " a # b "),
            ("p=\"a\\\"b\\\\c\" # why", "a\"b\\c"),
            (r"p='a\b#$HOME`'", r"a\b#$HOME`"),
            ("p='é🔑'", "é🔑"),
        ] {
            assert_eq!(fields(line), Ok(vec![("p".into(), value.into())]), "{line}");
        }
        let several = fields("# bank\r\n\r\nusername=me\r\npassword=x y\r\n").unwrap();
        assert_eq!(several, [("username".into(), "me".into()), ("password".into(), "x y".into())]);
    }

    #[test]
    fn a_wrong_line_is_named_without_what_is_in_it() {
        let long = format!("p={}", "moonlight".repeat(200));
        for (text, says) in [
            ("", "It is empty."),
            ("# only this\n", "It is empty."),
            ("moonlight", "Line 1: It has no =."),
            ("a=b\nmoonlight", "Line 2: It has no =."),
            ("moon light=x", "Line 1: The name"),
            ("=moonlight", "Line 1: The name"),
            ("p=", "Line 1: It must have"),
            ("p='  '", "Line 1: It must have"),
            ("moonlight=", "Line 1: It must have"),
            ("moonlight==", "Line 1: It must have"),
            ("moonlight= ==", "Line 1: It must have"),
            ("moonlightmoonlightmoonlightmoonlightmoonl=x", "Line 1: It must have"),
            ("p=moonlight\nP=moonlight2", "Line 2: There is a second P."),
            ("p=#moonlight", "single quotes"),
            ("p=\"moonlight", "no end"),
            ("p='moonlight", "no end"),
            ("p='moonlight'2", "behind the closing quote"),
            ("p=\"moonlight\\n\"", "single quotes"),
            ("p=\"moonlight\\", "single quotes"),
            ("p=moon\tlight", "does not fit"),
            ("p=moon\u{0}light", "does not fit"),
            (long.as_str(), "does not fit"),
        ] {
            let error = fields(text).unwrap_err();
            assert!(error.contains(says) && !error.contains("moon"), "{text:?}: {error}");
        }
    }

    trait Silent {
        const SPEAKS: bool = false;
    }
    impl<T> Silent for T {}
    struct Probe<T>(PhantomData<T>);
    impl<T: Debug> Probe<T> {
        const SPEAKS: bool = true;
    }

    #[test]
    fn a_secret_cannot_be_printed() {
        const { assert!(Probe::<String>::SPEAKS) };
        const { assert!(!Probe::<Secret>::SPEAKS) };
    }

    /// Zerzura's own folder, and next to it one with a secret.
    struct Home(PathBuf);

    impl Drop for Home {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    impl Home {
        fn new(name: &str) -> Self {
            let home = Self(std::env::temp_dir().join(format!("zerzura-secrets-{}-{name}", std::process::id())));
            for folder in [home.own(), home.folder()] {
                fs::create_dir_all(folder).unwrap();
            }
            fs::write(home.own().join("token"), "t".repeat(40)).unwrap();
            let settings = serde_json::json!({ "tokenFile": home.own().join("token"), "unknown": 7 });
            fs::write(home.settings(), settings.to_string()).unwrap();
            home.write("bank.env", format!("password={VALUE}"));
            home
        }
        fn own(&self) -> PathBuf {
            self.0.join("own")
        }
        fn folder(&self) -> PathBuf {
            self.0.join("mine")
        }
        fn settings(&self) -> PathBuf {
            self.own().join("config.json")
        }
        fn write(&self, name: &str, text: impl AsRef<[u8]>) {
            fs::write(self.folder().join(name), text).unwrap();
        }
        fn register(&self) -> Result<()> {
            register(&self.folder(), &self.settings(), &self.own(), &ME)
        }
        fn config(&self) -> Config {
            Config::load(&self.settings()).unwrap()
        }
        fn open(&self) -> Secrets {
            Secrets::new(&self.config(), &ME)
        }
    }

    fn get(secrets: &Secrets, name: &str, field: &str) -> Result<(Named, Secret)> {
        secrets.get(name, field, &Fake::default())
    }

    fn named(name: &str) -> Named {
        Named { name: name.into(), number: "1".into() }
    }

    fn message<T>(result: Result<T>) -> String {
        result.err().unwrap().message
    }

    #[test]
    fn the_folder_counts_only_when_the_owner_chose_it() {
        let home = Home::new("folder");
        assert!(message(home.open().list()).contains("zerzura secrets"));
        home.register().unwrap();
        let config = home.config();
        let folder = config.secrets.clone().unwrap();
        assert_eq!(fs::canonicalize(&folder).unwrap(), fs::canonicalize(home.folder()).unwrap());
        assert!(config.own_files.contains(&folder), "closed to the file tools");
        assert_eq!(read_settings(&home.settings()).unwrap()["unknown"], 7);
        let (name, value) = get(&home.open(), "BANK", "Password").unwrap();
        assert_eq!((name.name.as_str(), value.text()), ("bank", VALUE));

        // Somebody writes another folder into the settings.
        let other = home.0.join("other");
        fs::create_dir_all(&other).unwrap();
        fs::write(other.join("bank.env"), "password=other").unwrap();
        let mut settings = read_settings(&home.settings()).unwrap();
        settings.insert("secrets".into(), other.display().to_string().into());
        fs::write(home.settings(), serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(message(get(&home.open(), "bank", "password")).contains("has not chosen a folder"));
    }

    #[test]
    fn what_was_sealed_for_something_else_counts_for_nothing() {
        let home = Home::new("sealed");
        home.register().unwrap();
        let sealed = file(&home.settings());
        let text = ME.open(&fs::read(&sealed).unwrap()).unwrap();
        let (own, user) = (show(&std::path::absolute(home.own()).unwrap()).to_lowercase(), ME.user().unwrap());
        assert!(text.starts_with(&format!("secrets\n{user}\n{own}/secrets.sealed\n")), "{text}");
        for (part, other) in [("secrets\n", "bypass\n"), (user.as_str(), "somebody else"), (own.as_str(), "/other/own")] {
            fs::write(&sealed, ME.seal(&text.replacen(part, other, 1)).unwrap()).unwrap();
            assert!(message(home.open().list()).contains("has not chosen a folder"), "{part}");
        }
        fs::write(&sealed, ME.seal(&text).unwrap()).unwrap();
        assert!(home.open().list().is_ok());
    }

    #[test]
    fn some_folders_are_never_taken() {
        let home = Home::new("wrong");
        let own = home.own();
        for wrong in [home.0.clone(), own.clone(), PathBuf::from("/"), home.0.join("nowhere"), home.folder().join("bank.env")] {
            assert_eq!(check_folder(&wrong, &own).unwrap_err().kind, ErrorKind::Invalid, "{}", wrong.display());
        }
        assert!(message(check_folder(Path::new(r"\\server\share"), &own)).contains("on this computer"));
        fs::create_dir_all(own.join("mine")).unwrap();
        assert!(check_folder(&own.join("mine"), &own).is_ok());
        // Everything in it would be closed to the assistant.
        assert!(check_folder(&home.folder(), &own).is_ok());
        for other in ["letter.docx", ".env", "env"] {
            home.write(other, "");
            assert!(message(check_folder(&home.folder(), &own)).contains(other), "{other}");
            assert!(home.register().is_err());
            fs::remove_file(home.folder().join(other)).unwrap();
        }
        fs::create_dir_all(home.folder().join("old.env")).unwrap();
        assert!(message(check_folder(&home.folder(), &own)).contains("old.env"));
    }

    #[test]
    fn odd_files_say_what_is_wrong_and_nothing_of_what_is_in_them() {
        let home = Home::new("odd");
        home.register().unwrap();
        home.write("bom.ENV", format!("\u{feff}password={VALUE}"));
        home.write("empty.env", "");
        home.write("large.env", "#".repeat(LARGEST_FILE + 1));
        home.write("latin.env", b"password=caf\xe9moon");
        home.write("wide.env", b"\xff\xfep\0=\0m\0");
        home.write(".env", "password=hidden");
        home.write("notes.txt", "password=hidden");
        fs::create_dir_all(home.folder().join("folder.env")).unwrap();
        let secrets = home.open();
        assert_eq!(get(&secrets, "bom", "password").unwrap().1.text(), VALUE);
        for (name, says) in [("empty", "empty"), ("large", "too large"), ("latin", "UTF-8"), ("wide", "UTF-8"), ("folder", "only files")] {
            let error = message(get(&secrets, name, "password"));
            assert!(error.contains(says) && !error.contains("moon"), "{name}: {error}");
        }
        let names: Vec<_> = secrets.list().unwrap().into_iter().map(|(name, fields)| (name, fields.is_ok())).collect();
        let wanted =
            [("bank", true), ("bom", true), ("empty", false), ("folder", false), ("large", false), ("latin", false), ("wide", false)];
        assert_eq!(names, wanted.map(|(name, fits)| (name.to_owned(), fits)));
        for name in ["", "..", "../mine/bank", "mine/bank", "bank.env", "bank\0"] {
            assert!(message(get(&secrets, name, "password")).contains("There is no secret"), "{name:?}");
        }
        // Only some disks tell these two apart.
        home.write("BANK.env", "password=other");
        if secrets.list().unwrap().len() > names.len() {
            assert!(message(get(&secrets, "bank", "password")).contains("capitals"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_lead_nowhere() {
        use std::os::unix::fs::symlink;
        let home = Home::new("links");
        home.register().unwrap();
        fs::write(home.0.join("outside"), "password=outside").unwrap();
        symlink(home.0.join("outside"), home.folder().join("out.env")).unwrap();
        symlink(home.folder().join("bank.env"), home.folder().join("in.env")).unwrap();
        let secrets = home.open();
        for name in ["out", "in"] {
            assert!(message(get(&secrets, name, "password")).contains("link"), "{name}");
        }
        // The folder itself becomes a link.
        let elsewhere = home.0.join("elsewhere");
        fs::rename(home.folder(), &elsewhere).unwrap();
        symlink(&elsewhere, home.folder()).unwrap();
        assert!(message(get(&secrets, "bank", "password")).contains("replaced by a link"));
        assert!(message(get(&home.open(), "bank", "password")).contains("replaced by a link"));
    }

    #[test]
    fn where_a_secret_was_used_is_kept_and_belongs_to_its_folder() {
        let home = Home::new("ties");
        home.register().unwrap();
        let secrets = home.open();
        let (mail, bank, mail_app) = (named("mail"), page(&["bank.test"]), app(r"C:\Apps\mail.exe").unwrap());
        let is_known = |secrets: &Secrets, name: &str| secrets.is_known(&named(name), Kind::Secret, &bank);
        assert!(!is_known(&secrets, "bank"));
        secrets.remember(&named("Bank"), Kind::Secret, bank.clone(), &ME).unwrap();
        secrets.remember(&named("bank"), Kind::Secret, page(&["login.bank.test"]), &ME).unwrap();
        secrets.remember(&named("bank"), Kind::Secret, mail_app.clone(), &ME).unwrap();
        secrets.remember(&mail, Kind::Name, bank.clone(), &ME).unwrap();
        for secrets in [secrets, home.open()] {
            assert!(is_known(&secrets, "BANK") && !is_known(&secrets, "shop"));
            assert_eq!(secrets.places(&named("bank"), Kind::Secret), [bank.clone(), mail_app.clone()]);
            // Another kind, and another file under the same name.
            assert!(secrets.is_known(&mail, Kind::Name, &bank) && !secrets.is_known(&mail, Kind::Secret, &bank));
            assert!(secrets.is_known(&named("bank"), Kind::Name, &bank) && secrets.places(&mail, Kind::Secret).is_empty());
            let other = Named { number: "2".into(), ..named("bank") };
            assert!(!secrets.is_known(&other, Kind::Secret, &bank) && secrets.places(&other, Kind::Secret).is_empty());
        }
        // Choosing the same folder again keeps it, and another one starts over.
        home.register().unwrap();
        assert!(is_known(&home.open(), "bank"));
        let other = home.0.join("other");
        fs::create_dir_all(&other).unwrap();
        register(&other, &home.settings(), &home.own(), &ME).unwrap();
        home.register().unwrap();
        assert!(!is_known(&home.open(), "bank"));
    }

    #[test]
    fn a_yes_from_before_never_undoes_the_choice_of_another_folder() {
        let home = Home::new("chosen");
        home.register().unwrap();
        let running = home.open();
        let other = home.0.join("other");
        fs::create_dir_all(&other).unwrap();
        register(&other, &home.settings(), &home.own(), &ME).unwrap();
        let remember = || running.remember(&named("bank"), Kind::Secret, page(&["bank.test"]), &ME);
        assert!(remember().is_err());
        assert_eq!(home.open().list().unwrap().len(), 0, "the other one is still chosen");
        // Neither does it bring back what the owner took away.
        fs::remove_file(file(&home.settings())).unwrap();
        assert!(remember().is_err());
        assert!(!file(&home.settings()).exists());
    }

    #[test]
    fn a_copy_from_before_brings_nothing_back() {
        let home = Home::new("kept-copy");
        let kept = file(&home.settings());
        home.register().unwrap();
        home.open().remember(&named("bank"), Kind::Secret, page(&["bank.test"]), &ME).unwrap();
        let (copy, chosen) = (fs::read(&kept).unwrap(), fs::read(home.settings()).unwrap());
        let put_back = || {
            fs::write(&kept, &copy).unwrap();
            fs::write(home.settings(), &chosen).unwrap();
            home.open().list()
        };
        assert!(put_back().is_ok(), "as long as nothing changed, it is the same file");

        forget(&home.settings(), &ME).unwrap();
        assert!(put_back().is_err(), "the owner stopped it");

        home.register().unwrap();
        assert!(home.open().list().is_ok());
        assert!(put_back().is_err(), "the owner chose again");

        // The settings name no folder anymore, so the server forgets what was chosen before.
        home.register().unwrap();
        let (copy, named) = (fs::read(&kept).unwrap(), fs::read(home.settings()).unwrap());
        let mut without = read_settings(&home.settings()).unwrap();
        without.remove("secrets");
        fs::write(home.settings(), serde_json::to_string(&without).unwrap()).unwrap();
        assert!(home.open().list().is_err());
        fs::write(&kept, &copy).unwrap();
        fs::write(home.settings(), &named).unwrap();
        assert!(home.open().list().is_err());
    }

    #[cfg(unix)]
    #[test]
    fn only_the_folder_that_was_shown_is_used() {
        let home = Home::new("shown");
        let (link, before) = (home.0.join("link"), fs::read(home.settings()).unwrap());
        std::os::unix::fs::symlink(home.folder(), &link).unwrap();
        assert!(register(&link, &home.settings(), &home.own(), &ME).unwrap_err().message.contains("leads to"));
        assert_eq!(fs::read(home.settings()).unwrap(), before);
        register(&check_folder(&link, &home.own()).unwrap(), &home.settings(), &home.own(), &ME).unwrap();
        assert!(home.open().list().is_ok());
    }

    #[test]
    fn a_copy_under_the_same_name_is_another_secret() {
        let home = Home::new("number");
        home.register().unwrap();
        let secrets = home.open();
        let (first, _) = get(&secrets, "bank", "password").unwrap();
        home.write("bank.env", "password=changed by its owner");
        assert_eq!(get(&secrets, "BANK", "password").unwrap().0, first);
        home.write("shop.env", "password=another one");
        fs::rename(home.folder().join("shop.env"), home.folder().join("bank.env")).unwrap();
        let (second, _) = get(&secrets, "bank", "password").unwrap();
        assert!(second.name == first.name && second != first);
    }

    #[test]
    fn new_and_changed_files_are_looked_at_once() {
        let home = Home::new("look");
        let look = |secrets: &Secrets| {
            let mut found = Vec::new();
            secrets.look(|value| found.push(value.to_owned()));
            found
        };
        home.write("bank.env", format!("username=me\npassword={VALUE}\nEMAIL=me@example.com\npin=1234"));
        assert!(look(&home.open()).is_empty(), "nobody chose the folder");
        home.register().unwrap();
        let secrets = home.open();
        assert_eq!(look(&secrets), [VALUE, "1234"]);
        assert!(look(&secrets).is_empty());
        home.write("shop.env", "password=another one");
        assert_eq!(look(&secrets), ["another one"]);
        home.write("shop.env", "it is being written");
        assert!(look(&secrets).is_empty());
        home.write("shop.env", "password=the newest one");
        assert_eq!(look(&secrets), ["the newest one"]);
    }

    #[test]
    fn what_was_not_written_as_a_whole_changes_nothing() {
        let home = Home::new("whole");
        home.register().unwrap();
        let secrets = home.open();
        let remember = |place| secrets.remember(&named("bank"), Kind::Secret, place, &ME);
        remember(page(&["bank.test"])).unwrap();
        // Nothing can be written there.
        fs::create_dir_all(home.own().join("secrets.sealed.new")).unwrap();
        assert!(remember(page(&["shop.test"])).is_err());
        assert_eq!(home.open().places(&named("bank"), Kind::Secret), [page(&["bank.test"])]);
    }

    #[test]
    fn a_damaged_or_foreign_file_counts_as_nothing() {
        let home = Home::new("damaged");
        home.register().unwrap();
        home.open().remember(&named("bank"), Kind::Secret, page(&["bank.test"]), &ME).unwrap();
        let is_known = || home.open().is_known(&named("bank"), Kind::Secret, &page(&["bank.test"]));
        let sealed = fs::read(file(&home.settings())).unwrap();
        let is_nothing = |what: &str| {
            assert!(!is_known() && home.open().list().is_err(), "{what}");
        };
        for length in 0..sealed.len() {
            fs::write(file(&home.settings()), &sealed[..length]).unwrap();
            is_nothing(&format!("{length} bytes"));
        }
        for place in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[place] ^= 1;
            fs::write(file(&home.settings()), changed).unwrap();
            is_nothing(&format!("byte {place}"));
        }
        fs::write(file(&home.settings()), &sealed).unwrap();
        assert!(is_known());
        assert!(Secrets::new(&home.config(), &PretendSeal("you")).list().is_err());
        // The same user, but another Zerzura.
        let other = Home::new("damaged-other");
        other.register().unwrap();
        fs::copy(file(&other.settings()), file(&home.settings())).unwrap();
        is_nothing("a copy");
    }

    #[test]
    fn the_yes_for_bypass_and_the_one_for_secrets_cannot_be_exchanged() {
        let home = Home::new("bypass");
        home.register().unwrap();
        let mut settings = read_settings(&home.settings()).unwrap();
        settings.insert("mode".into(), "bypass".into());
        fs::write(home.settings(), serde_json::to_string(&settings).unwrap()).unwrap();
        let read = || Choice::read(&home.settings(), &ME);

        fs::copy(file(&home.settings()), consent::file(&home.settings())).unwrap();
        assert_eq!(read(), Choice::Unapproved);
        fs::write(consent::file(&home.settings()), consent::sealed(&home.settings(), &ME).unwrap()).unwrap();
        assert_eq!(read(), Choice::Bypass);
        fs::copy(consent::file(&home.settings()), file(&home.settings())).unwrap();
        assert!(home.open().list().is_err());

        // Whatever else changes, the first word keeps them apart.
        let word = |sealed: &[u8]| ME.open(sealed).unwrap().lines().next().unwrap().to_owned();
        home.register().unwrap();
        assert_eq!(word(&fs::read(file(&home.settings())).unwrap()), "secrets");
        assert_ne!(word(&consent::sealed(&home.settings(), &ME).unwrap()), "secrets");
    }
}
