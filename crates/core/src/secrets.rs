//! Passwords the assistant can use without ever seeing them. The owner gives them to Zerzura, which keeps them sealed, and
//! the assistant names one. A secret is tied to the places where the owner allowed it: a page or an app that only looks like
//! the right one is another place.

use std::fmt::{self, Display, Formatter};
use std::fs::{self, DirEntry, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
pub use zeroize::Zeroizing;

use crate::consent::Seal;
use crate::files::{is_local, show};
use crate::guard::{TOO_SHORT, can_be_hidden};
use crate::install::new_key;
use crate::mode::odd_switch;
use crate::platform::{FileId, Surroundings};
use crate::{Error, ErrorKind, Result, lock};

const LARGEST_FILE: usize = 64 * 1024;
/// Of a value, in characters. More than any site takes.
const LONGEST: usize = 1000;
/// In bytes. A name longer than this is more likely a value that has none.
const LONGEST_NAME: usize = 40;
const HOW_TO: &str = "To add some, the user runs: zerzura secrets <folder>";
/// What everybody may see.
const NAMES: [&str; 6] = ["username", "email", "user", "login", "nama", "pengguna"];
const SECRETS: [&str; 5] = ["password", "pin", "code", "kode", "sandi"];

/// It has no `Debug`, so it cannot end up in a message by accident. It is wiped from memory when it is dropped.
pub struct Secret(Zeroizing<String>);

impl Secret {
    pub fn text(&self) -> &str {
        &self.0
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, to: S) -> std::result::Result<S::Ok, S::Error> {
        to.serialize_str(self.text())
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(from: D) -> std::result::Result<Self, D::Error> {
        Ok(Self(Zeroizing::new(String::deserialize(from)?)))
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
    /// Nothing for any other word, because it does not tell whether everybody may see the value.
    pub fn of(field: &str) -> Option<Self> {
        let is_in = |words: &[&str]| words.iter().any(|word| word.eq_ignore_ascii_case(field));
        if is_in(&NAMES) { Some(Self::Name) } else { is_in(&SECRETS).then_some(Self::Secret) }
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
            Surroundings::Pages { addresses, started_with, .. } => {
                let Some(mut hosts) = addresses.iter().map(|address| host(address)).collect::<Option<Vec<_>>>() else {
                    return refused("The page of this field, or a page around it, has no address that starts with https.");
                };
                if hosts.is_empty() {
                    return refused("The address of this page cannot be read.");
                }
                // Some switches let another computer answer for a site, or let other programs into the browser.
                let Some(args) = started_with else { return refused("Zerzura cannot tell how this browser was started.") };
                if let Some(switch) = args.iter().find_map(|arg| odd_switch(arg)) {
                    return refused(&format!(
                        "This browser was started with --{switch}, so its pages may not be what they say. It must be closed and opened \
without that first."
                    ));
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
    pub fn is_covered_by(&self, allowed: &Self) -> bool {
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

/// Where one kind of value of a secret was used with the yes of the owner.
#[derive(Serialize, Deserialize)]
struct Tie {
    secret: String,
    kind: Kind,
    place: Place,
}

impl Tie {
    /// Who may know the secret may know the name that goes with it.
    fn is_for(&self, secret: &str, kind: Kind) -> bool {
        (self.kind == kind || kind == Kind::Name) && is_same(&self.secret, secret)
    }
}

/// Names are compared the way Windows compares those of files.
fn is_same(name: &str, other: &str) -> bool {
    name.to_lowercase() == other.to_lowercase()
}

/// One secret: the name of its file without the ending, and what was in there.
#[derive(Serialize, Deserialize)]
struct Entry {
    name: String,
    fields: Vec<(String, Secret)>,
}

impl Entry {
    fn fields(&self) -> Vec<String> {
        self.fields.iter().map(|(field, _)| field.clone()).collect()
    }
}

#[derive(Default, Serialize, Deserialize)]
struct Kept {
    secrets: Vec<Entry>,
    ties: Vec<Tie>,
}

/// Next to the settings, which cannot tell another place for it.
pub fn file(settings: &Path) -> PathBuf {
    settings.with_file_name("secrets.sealed")
}

/// Where it is written first. A power cut can leave it there.
pub fn new_file(settings: &Path) -> PathBuf {
    settings.with_file_name("secrets.sealed.new")
}

/// The sealed file as Windows compares paths.
fn name(settings: &Path) -> String {
    let file = file(settings);
    show(&std::path::absolute(&file).unwrap_or(file)).to_lowercase()
}

/// Other sealed files start with another word, and a copy from another user, from another folder or from before the owner
/// stopped it does not fit.
fn start(settings: &Path, seal: &dyn Seal) -> Result<String> {
    let name = name(settings);
    let number = seal.number(&name).ok_or_else(|| Error::new(ErrorKind::NotFound, "No secrets are kept."))?;
    Ok(format!("secrets\n{}\n{name}\n{number}\n", seal.user()?))
}

/// From here on, whatever lies next to the settings counts for nothing.
pub fn forget(settings: &Path, seal: &dyn Seal) -> Result<()> {
    seal.set_number(&name(settings), None)
}

pub fn are_kept(settings: &Path, seal: &dyn Seal) -> bool {
    Kept::read(settings, seal).is_some()
}

impl Kept {
    /// Whatever cannot be read counts as nothing.
    fn read(settings: &Path, seal: &dyn Seal) -> Option<Self> {
        let text = Zeroizing::new(seal.open(&fs::read(file(settings)).ok()?)?);
        serde_json::from_str(text.strip_prefix(&start(settings, seal).ok()?)?).ok()
    }

    fn write(&self, settings: &Path, seal: &dyn Seal) -> Result<()> {
        let failed = |text: String| Error::new(ErrorKind::Failed, text);
        let mut text = Zeroizing::new(start(settings, seal)?);
        text.push_str(&Zeroizing::new(serde_json::to_string(self).map_err(|e| failed(e.to_string()))?));
        let (file, sealed) = (file(settings), seal.seal(&text)?);
        let new = new_file(settings);
        let could_not = |e: io::Error| failed(format!("Could not write {}: {e}.", file.display()));
        let write = |mut to: File| to.write_all(&sealed).and_then(|()| to.sync_all());
        File::create(&new).and_then(write).map_err(could_not)?;
        // The files these came from may be gone soon, and so is what was kept until now.
        let read = fs::read(&new).ok().and_then(|sealed| seal.open(&sealed)).map(Zeroizing::new);
        if read.as_ref() != Some(&text) {
            let _ = fs::remove_file(&new);
            return Err(failed(format!("{} cannot be read back.", new.display())));
        }
        fs::rename(&new, &file).map_err(|e| {
            let _ = fs::remove_file(&new);
            could_not(e)
        })
    }
}

const ONLY_SECRETS: &str = "Choose a folder that holds nothing but the files with the secrets, which end in .env.";
/// Windows puts these into folders by itself.
const FROM_WINDOWS: [&str; 2] = ["desktop.ini", "thumbs.db"];

/// The name of the secret in this file, when it is one by its ending.
fn name_of(entry: &DirEntry) -> Option<String> {
    let file = entry.file_name();
    let (name, ending) = file.to_str()?.rsplit_once('.')?;
    (!name.is_empty() && ending.eq_ignore_ascii_case("env")).then(|| name.to_owned())
}

/// Tells one file from all others, whatever it is called.
type IdOf<'a> = &'a dyn Fn(&Path) -> io::Result<FileId>;

/// The secrets in a folder, to ask the owner about before they are kept.
pub struct Found {
    /// The real path.
    pub folder: PathBuf,
    secrets: Vec<Entry>,
    originals: Vec<Original>,
}

/// A file that a secret came from.
pub struct Original {
    pub path: PathBuf,
    id: FileId,
    contents: Zeroizing<Vec<u8>>,
}

impl Original {
    /// Whether it holds more than its secrets. Comments are not kept.
    pub fn has_comments(&self) -> bool {
        let ends_in_one = |line: &str| line.split_once('=').is_some_and(|(_, value)| unquoted(value.trim()).is_ok_and(|(_, more)| more));
        let has_one = |line: &str| line.trim_start().starts_with('#') || ends_in_one(line);
        std::str::from_utf8(&self.contents).is_ok_and(|text| text.trim_start_matches('\u{feff}').lines().any(has_one))
    }

    /// `false` when it is still there: it is another file by now, or it was changed, or Windows does not let go of it.
    pub fn delete(&self, id_of: IdOf) -> bool {
        let is_it = || id_of(&self.path).is_ok_and(|id| id == self.id) && contents(&self.path).is_ok_and(|now| now == self.contents);
        is_it() && fs::remove_file(&self.path).is_ok()
    }
}

/// Reads all secrets in a folder, or says what is wrong with it.
pub fn find(folder: &Path, id_of: IdOf) -> Result<Found> {
    let wrong = |path: &Path, text: &str| Error::new(ErrorKind::Invalid, format!("{}: {text} Nothing was changed.", path.display()));
    let unreadable = |e: io::Error| wrong(folder, &format!("{e}."));
    if !is_local(folder) {
        return Err(wrong(folder, "The folder must be on this computer."));
    }
    let real = PathBuf::from(show(&fs::canonicalize(folder).map_err(unreadable)?));
    if !real.is_dir() {
        return Err(wrong(folder, "This is no folder."));
    }
    let mut found = Found { folder: real, secrets: Vec::new(), originals: Vec::new() };
    let mut entries = fs::read_dir(&found.folder).map_err(unreadable)?.collect::<io::Result<Vec<_>>>().map_err(unreadable)?;
    entries.sort_by_key(DirEntry::file_name);
    for entry in entries {
        let (path, file) = (entry.path(), entry.file_name().to_string_lossy().into_owned());
        if FROM_WINDOWS.contains(&file.to_lowercase().as_str()) {
            continue;
        }
        let name = name_of(&entry).filter(|_| entry.file_type().is_ok_and(|kind| kind.is_file()));
        let name = name.ok_or_else(|| wrong(folder, &format!("{ONLY_SECRETS} There is also {file:?}.")))?;
        if found.secrets.iter().any(|known| is_same(&known.name, &name)) {
            return Err(wrong(&path, "There is another one, and only the capitals differ."));
        }
        let id = id_of(&path).map_err(|e| wrong(&path, &format!("It cannot be read: {e}.")))?;
        let contents = contents(&path).map_err(|e| wrong(&path, &e.message))?;
        let fields = read(&contents).map_err(|e| wrong(&path, &e.message))?;
        found.secrets.push(Entry { name, fields });
        found.originals.push(Original { path, id, contents });
    }
    if found.secrets.is_empty() { Err(wrong(folder, "There is no file in it that ends in .env.")) } else { Ok(found) }
}

impl Found {
    /// The names of the secrets, and of what each of them holds.
    pub fn names(&self) -> Vec<String> {
        self.secrets.iter().map(|secret| format!("{} ({})", secret.name, secret.fields().join(", "))).collect()
    }

    /// Only for when the owner said yes on the screen. They take the place of those that have the same name, and may be
    /// used where those were allowed. The others stay.
    pub fn keep(self, settings: &Path, seal: &dyn Seal) -> Result<Vec<Original>> {
        let mut kept = match Kept::read(settings, seal) {
            Some(kept) => kept,
            None if seal.number(&name(settings)).is_some() && file(settings).exists() => {
                let text = "Zerzura keeps secrets already, but cannot open them now. Nothing was changed. Try again. If that does not help, \
delete them with zerzura secrets --off, and start over with all of them.";
                return Err(Error::new(ErrorKind::Failed, text));
            }
            None => {
                seal.set_number(&name(settings), Some(&new_key()?))?;
                Kept::default()
            }
        };
        kept.secrets.retain(|old| !self.secrets.iter().any(|new| is_same(&old.name, &new.name)));
        kept.secrets.extend(self.secrets);
        kept.secrets.sort_by_key(|secret| secret.name.to_lowercase());
        kept.write(settings, seal)?;
        Ok(self.originals)
    }
}

/// The secrets that the owner gave to Zerzura. They are read anew each time, so none of them waits in memory.
pub struct Secrets {
    settings: PathBuf,
    changing: Mutex<()>,
}

impl Secrets {
    pub fn new(settings: PathBuf) -> Self {
        Self { settings, changing: Mutex::default() }
    }

    fn kept(&self, seal: &dyn Seal) -> Result<Kept> {
        Kept::read(&self.settings, seal).ok_or_else(|| Error::new(ErrorKind::NotFound, format!("The user keeps no secrets here. {HOW_TO}")))
    }

    /// The names of all secrets, with the names of what each of them holds.
    pub fn list(&self, seal: &dyn Seal) -> Result<Vec<(String, Vec<String>)>> {
        Ok(self.kept(seal)?.secrets.iter().map(|secret| (secret.name.clone(), secret.fields())).collect())
    }

    /// Hands over every value that must stay hidden.
    pub fn show_hidden(&self, seal: &dyn Seal, mut found: impl FnMut(&str)) {
        let secrets = self.kept(seal).map(|kept| kept.secrets).unwrap_or_default();
        let fields = secrets.iter().flat_map(|secret| &secret.fields);
        fields.filter(|(field, _)| Kind::of(field) != Some(Kind::Name)).for_each(|(_, value)| found(value.text()));
    }

    /// The name of the secret as the owner wrote it, and the value of one of its fields.
    pub fn get(&self, name: &str, field: &str, seal: &dyn Seal) -> Result<(String, Secret)> {
        let missing = |text: String| Error::new(ErrorKind::NotFound, format!("{text} Nothing was filled in."));
        let mut secrets = self.kept(seal).map_err(|e| missing(e.message))?.secrets;
        let Some(at) = secrets.iter().position(|secret| is_same(&secret.name, name)) else {
            let names: Vec<_> = secrets.iter().map(|secret| format!("{:?}", secret.name)).collect();
            return Err(missing(format!("There is no secret {name:?}. There is: {}.", names.join(", "))));
        };
        let Entry { name, mut fields } = secrets.swap_remove(at);
        let Some(at) = fields.iter().position(|(known, _)| known.eq_ignore_ascii_case(field)) else {
            let known: Vec<_> = fields.iter().map(|(known, _)| format!("{known:?}")).collect();
            return Err(missing(format!("The secret {name:?} has no {field:?}. It has: {}.", known.join(", "))));
        };
        Ok((name, fields.swap_remove(at).1))
    }

    /// Where the owner already allowed this kind of value of the secret.
    pub fn places(&self, secret: &str, kind: Kind, seal: &dyn Seal) -> Vec<Place> {
        let ties = self.kept(seal).map(|kept| kept.ties).unwrap_or_default();
        ties.into_iter().filter(|tie| tie.is_for(secret, kind)).map(|tie| tie.place).collect()
    }

    /// The owner said yes, and it was filled in.
    pub fn remember(&self, secret: &str, kind: Kind, place: Place, seal: &dyn Seal) -> Result<()> {
        let _changing = lock(&self.changing);
        let mut kept = self.kept(seal)?;
        if !kept.secrets.iter().any(|known| is_same(&known.name, secret)) {
            return Err(Error::new(ErrorKind::Stale, "This secret is not kept anymore."));
        }
        if kept.ties.iter().any(|tie| tie.is_for(secret, kind) && place.is_covered_by(&tie.place)) {
            return Ok(());
        }
        kept.ties.push(Tie { secret: secret.to_owned(), kind, place });
        kept.write(&self.settings, seal)
    }
}

/// What is in a file. No message about it says anything of that, except the names of its fields.
fn contents(path: &Path) -> Result<Zeroizing<Vec<u8>>> {
    let unreadable = |e: io::Error| Error::new(ErrorKind::Failed, format!("It cannot be read: {e}."));
    // Made as large as it can get at once: growing would leave pieces behind in memory.
    let mut bytes = Zeroizing::new(Vec::with_capacity(LARGEST_FILE + 1));
    File::open(path).map_err(unreadable)?.take(LARGEST_FILE as u64 + 1).read_to_end(&mut bytes).map_err(unreadable)?;
    if bytes.len() > LARGEST_FILE { Err(Error::new(ErrorKind::Failed, "It is too large.")) } else { Ok(bytes) }
}

fn read(contents: &[u8]) -> Result<Vec<(String, Secret)>> {
    let text = std::str::from_utf8(contents).map_err(|_| Error::new(ErrorKind::Failed, "It is not saved as UTF-8."))?;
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
        let (value, _) = unquoted(value.trim()).map_err(wrong)?;
        // A value alone can end in =, and then it must not be told as a name.
        if name.len() > LONGEST_NAME || value.trim().trim_matches('=').is_empty() {
            return Err(wrong("It must have a short name, then = and the value."));
        }
        let kind = Kind::of(name).ok_or_else(|| {
            let known = NAMES.iter().chain(&SECRETS).copied().collect::<Vec<_>>().join(", ");
            wrong(&format!("{name} is no name that Zerzura knows. It knows these: {known}."))
        })?;
        if fields.iter().any(|(known, _)| known.eq_ignore_ascii_case(name)) {
            return Err(wrong(&format!("There is a second {name}.")));
        }
        if value.chars().any(char::is_control) || value.chars().count() > LONGEST {
            return Err(wrong(&format!("{name} does not fit into a field.")));
        }
        if kind == Kind::Secret && !can_be_hidden(&value) {
            return Err(wrong(&format!("{name} is too short to be kept out of answers: {TOO_SHORT}.")));
        }
        fields.push((name.to_owned(), Secret(value)));
    }
    if fields.is_empty() { Err(Error::new(ErrorKind::Failed, "It is empty.")) } else { Ok(fields) }
}

/// The value without its quotes, and whether a comment follows. Whatever could be meant in two ways is an error.
fn unquoted(text: &str) -> std::result::Result<(Zeroizing<String>, bool), &'static str> {
    let mut value = Zeroizing::new(String::with_capacity(text.len()));
    let quote = match text.chars().next() {
        Some(quote @ ('"' | '\'')) => quote,
        Some('#') => return Err("A value that starts with # must be in single quotes."),
        _ => {
            // Some programs take the rest for a comment, and others do not.
            if text.match_indices('#').any(|(at, _)| text[..at].ends_with(char::is_whitespace)) {
                return Err("Put a value that has a space and then # in single quotes, and a comment on a line of its own.");
            }
            value.push_str(text);
            return Ok((value, false));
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
    if rest.is_empty() || rest.starts_with('#') {
        Ok((value, !rest.is_empty()))
    } else {
        Err("There is something behind the closing quote.")
    }
}

#[cfg(test)]
mod tests {
    use std::fmt::Debug;
    use std::marker::PhantomData;

    use super::*;
    use crate::consent::{self, Choice, PretendSeal};
    use crate::fake::file_id;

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
        Place::of(&Surroundings::Pages { addresses, program: program.into(), started_with: Some(Vec::new()) }).unwrap()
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
            let pages =
                Surroundings::Pages { addresses: vec!["https://bank.test/".into()], program: wrong.into(), started_with: Some(Vec::new()) };
            assert_eq!(Place::of(&pages).unwrap_err().kind, ErrorKind::Denied, "{wrong}");
        }
        let nowhere = Surroundings::Pages { addresses: Vec::new(), program: BROWSER.into(), started_with: Some(Vec::new()) };
        assert!(Place::of(&nowhere).is_err());
    }

    #[test]
    fn a_browser_that_may_show_a_false_page_gets_nothing() {
        let started_with = |args: Option<&[&str]>| {
            let args = args.map(|args| args.iter().map(|arg| (*arg).to_owned()).collect());
            Place::of(&Surroundings::Pages { addresses: vec!["https://bank.test/".into()], program: BROWSER.into(), started_with: args })
        };
        for usual in [&[][..], &["--profile-directory=Profile 1", "https://bank.test/"], &["--no-startup-window", "/prefetch:5"]] {
            assert!(started_with(Some(usual)).is_ok(), "{usual:?}");
        }
        assert!(message(started_with(None)).contains("cannot tell how this browser was started"));
        for switch in ["host-resolver-rules", "ignore-certificate-errors", "user-data-dir", "remote-debugging-port", "type"] {
            let error = started_with(Some(&["--incognito", &format!("--{switch}=x y")])).unwrap_err();
            assert!(error.message.contains(&format!("--{switch},")) && !error.message.contains("x y"), "{error}");
            assert_eq!(error.kind, ErrorKind::Denied);
        }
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
            ("user=abc", "abc"),
            ("  user  =  a b c  ", "a b c"),
            ("export user=abc", "abc"),
            ("user=a#b", "a#b"),
            ("user=a=b==", "a=b=="),
            ("user=a\"b'c", "a\"b'c"),
            (r"user=a\b", r"a\b"),
            ("user=\" a # b \"", " a # b "),
            ("user=\"a\\\"b\\\\c\" # why", "a\"b\\c"),
            (r"user='a\b#$HOME`'", r"a\b#$HOME`"),
            ("user='é🔑'", "é🔑"),
        ] {
            assert_eq!(fields(line), Ok(vec![("user".into(), value.into())]), "{line}");
        }
        let several = fields("# bank\r\n\r\nusername=me\r\npassword=x y z w v u\r\n").unwrap();
        assert_eq!(several, [("username".into(), "me".into()), ("password".into(), "x y z w v u".into())]);
    }

    #[test]
    fn a_wrong_line_is_named_without_what_is_in_it() {
        let long = format!("pin={}", "moonlight".repeat(200));
        for (text, says) in [
            ("", "It is empty."),
            ("# only this\n", "It is empty."),
            ("moonlight", "Line 1: It has no =."),
            ("user=b\nmoonlight", "Line 2: It has no =."),
            ("moon light=x", "Line 1: The name"),
            ("=moonlight", "Line 1: The name"),
            ("pin=", "Line 1: It must have"),
            ("pin='  '", "Line 1: It must have"),
            ("moonlight=", "Line 1: It must have"),
            ("moonlight==", "Line 1: It must have"),
            ("moonlight= ==", "Line 1: It must have"),
            ("moonlightmoonlightmoonlightmoonlightmoonl=x", "Line 1: It must have"),
            ("pin=moonlight\nPIN=moonlight2", "Line 2: There is a second PIN."),
            ("pin=#moonlight", "single quotes"),
            ("user=me\npin=light #moon", "Line 2: Put a value that has a space and then # in single quotes"),
            ("pin=\"moonlight", "no end"),
            ("pin='moonlight", "no end"),
            ("pin='moonlight'2", "behind the closing quote"),
            ("pin=\"moonlight\\n\"", "single quotes"),
            ("pin=\"moonlight\\", "single quotes"),
            ("pin=moon\tlight", "does not fit"),
            ("pin=moon\u{0}light", "does not fit"),
            (long.as_str(), "does not fit"),
        ] {
            let error = fields(text).unwrap_err();
            assert!(error.contains(says) && !error.contains("moon"), "{text:?}: {error}");
        }
    }

    #[test]
    fn only_words_that_tell_who_may_see_the_value_are_taken() {
        for word in ["username", "email", "user", "login", "nama", "Pengguna"] {
            assert_eq!(Kind::of(word), Some(Kind::Name), "{word}");
            assert!(fields(&format!("{word}=x")).is_ok(), "{word}");
        }
        for word in ["password", "pin", "code", "kode", "SANDI"] {
            assert_eq!(Kind::of(word), Some(Kind::Secret), "{word}");
            assert!(fields(&format!("{word}=moon light")).is_ok(), "{word}");
            // Nobody could keep these out of an answer, so they could never be filled in.
            for short in ["abc", "123456", "1234 567"] {
                let error = fields(&format!("user=me\n{word}={short}")).unwrap_err();
                assert!(error.contains(&format!("Line 2: {word} is too short")) && !error.contains(short), "{error}");
            }
        }
        for word in ["token", "pass", "user_name", "url", "passwords"] {
            assert_eq!(Kind::of(word), None, "{word}");
            let error = fields(&format!("user=me\n{word}=moon light")).unwrap_err();
            assert!(error.starts_with(&format!("Line 2: {word} is no name that Zerzura knows.")), "{error}");
            assert!(error.contains("email, user, login") && error.contains("pin, code") && !error.contains("moon"), "{error}");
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
        const { assert!(!Probe::<Found>::SPEAKS) };
        const { assert!(!Probe::<Original>::SPEAKS) };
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
        fn sealed(&self) -> PathBuf {
            file(&self.settings())
        }
        fn write(&self, name: &str, text: impl AsRef<[u8]>) {
            fs::write(self.folder().join(name), text).unwrap();
        }
        fn find(&self) -> Result<Found> {
            find(&self.folder(), &file_id)
        }
        fn keep(&self) -> Vec<Original> {
            self.find().unwrap().keep(&self.settings(), &ME).unwrap()
        }
        fn open(&self) -> Secrets {
            Secrets::new(self.settings())
        }
        fn list(&self) -> Result<Vec<(String, Vec<String>)>> {
            self.open().list(&ME)
        }
        fn value(&self, name: &str, field: &str) -> String {
            self.open().get(name, field, &ME).map(|(_, value)| value.text().to_owned()).unwrap_or_else(|e| e.message)
        }
        fn allow(&self, name: &str, kind: Kind, place: Place) -> Result<()> {
            self.open().remember(name, kind, place, &ME)
        }
        fn places(&self, name: &str, kind: Kind) -> Vec<Place> {
            self.open().places(name, kind, &ME)
        }
    }

    fn message<T>(result: Result<T>) -> String {
        result.err().unwrap().message
    }

    #[test]
    fn the_folder_is_not_needed_anymore_once_the_secrets_are_kept() {
        let home = Home::new("kept");
        home.write("Shop.ENV", "\u{feff}username=me@example.com\npin='another one'");
        assert!(message(home.list()).contains("zerzura secrets"));
        let found = home.find().unwrap();
        assert_eq!(found.names(), ["Shop (username, pin)", "bank (password)"]);
        assert!(home.list().is_err(), "nobody said yes");
        home.keep();
        fs::remove_dir_all(home.folder()).unwrap();
        let wanted = [("bank".to_owned(), vec!["password".to_owned()]), ("Shop".into(), vec!["username".into(), "pin".into()])];
        assert_eq!(home.list().unwrap(), wanted);
        assert_eq!((home.value("BANK", "Password").as_str(), home.value("shop", "username").as_str()), (VALUE, "me@example.com"));
        assert_eq!(home.open().get("shop", "pin", &ME).unwrap().0, "Shop");

        let mut hidden = Vec::new();
        home.open().show_hidden(&ME, |value| hidden.push(value.to_owned()));
        assert_eq!(hidden, [VALUE, "another one"], "everybody may see the name");
        for name in ["", "..", "bank.env", "mine/bank", "bank\0"] {
            assert!(home.value(name, "password").contains("There is no secret"), "{name:?}");
        }
        assert!(home.value("bank", "username").contains("has no \"username\". It has: \"password\"."));
    }

    #[test]
    fn the_same_name_is_replaced_and_the_rest_stays() {
        let home = Home::new("merge");
        home.write("shop.env", "password=another one");
        home.keep();
        let (bank, shop) = (page(&["bank.test"]), page(&["shop.test"]));
        home.allow("bank", Kind::Secret, bank.clone()).unwrap();
        home.allow("shop", Kind::Secret, shop.clone()).unwrap();
        fs::remove_file(home.folder().join("shop.env")).unwrap();
        fs::remove_file(home.folder().join("bank.env")).unwrap();
        home.write("BANK.env", "username=me\npassword=the newest one");
        home.write("mail.env", "sandi=and one more");
        home.keep();
        let names: Vec<_> = home.list().unwrap().into_iter().map(|(name, _)| name).collect();
        assert_eq!(names, ["BANK", "mail", "shop"]);
        assert_eq!((home.value("bank", "password").as_str(), home.value("shop", "password").as_str()), ("the newest one", "another one"));
        // Only the owner can change them, so what they allowed goes on.
        assert_eq!((home.places("bank", Kind::Secret), home.places("shop", Kind::Secret)), (vec![bank], vec![shop]));
        assert!(home.places("mail", Kind::Secret).is_empty());
    }

    #[test]
    fn where_a_secret_was_allowed_is_kept() {
        let home = Home::new("ties");
        home.write("mail.env", "username=me\npassword=another one");
        home.keep();
        let (bank, mail_app) = (page(&["bank.test"]), app(r"C:\Apps\mail.exe").unwrap());
        assert!(home.places("bank", Kind::Secret).is_empty());
        for place in [bank.clone(), page(&["login.bank.test"]), mail_app.clone()] {
            home.allow("Bank", Kind::Secret, place).unwrap();
        }
        home.allow("mail", Kind::Name, bank.clone()).unwrap();
        assert_eq!(home.places("BANK", Kind::Secret), [bank.clone(), mail_app.clone()], "a part of the site is no other place");
        assert_eq!(home.places("bank", Kind::Name), [bank.clone(), mail_app], "who may know the secret may know the name");
        assert_eq!((home.places("mail", Kind::Name), home.places("mail", Kind::Secret)), (vec![bank.clone()], vec![]));
        assert!(home.allow("nope", Kind::Secret, bank).is_err());
    }

    #[test]
    fn what_was_sealed_for_something_else_counts_for_nothing() {
        let home = Home::new("sealed");
        home.keep();
        let text = ME.open(&fs::read(home.sealed()).unwrap()).unwrap();
        let (own, user) = (show(&std::path::absolute(home.own()).unwrap()).to_lowercase(), ME.user().unwrap());
        assert!(text.starts_with(&format!("secrets\n{user}\n{own}/secrets.sealed\n")), "{text}");
        for (part, other) in [("secrets\n", "bypass\n"), (user.as_str(), "somebody else"), (own.as_str(), "/other/own")] {
            fs::write(home.sealed(), ME.seal(&text.replacen(part, other, 1)).unwrap()).unwrap();
            assert!(message(home.list()).contains("keeps no secrets"), "{part}");
        }
        fs::write(home.sealed(), ME.seal(&text).unwrap()).unwrap();
        assert!(home.list().is_ok());
    }

    #[test]
    fn a_folder_with_anything_else_is_not_taken() {
        let home = Home::new("wrong");
        for wrong in [home.0.clone(), PathBuf::from("/"), home.0.join("nowhere"), home.folder().join("bank.env"), home.own()] {
            assert_eq!(find(&wrong, &file_id).err().unwrap().kind, ErrorKind::Invalid, "{}", wrong.display());
        }
        assert!(message(find(Path::new(r"\\server\share"), &file_id)).contains("on this computer"));
        for other in ["letter.docx", ".env", "env"] {
            home.write(other, "");
            assert!(message(home.find()).contains(other), "{other}");
            fs::remove_file(home.folder().join(other)).unwrap();
        }
        // Windows puts these there by itself.
        home.write("desktop.ini", "[x]");
        home.write("Thumbs.db", "x");
        assert_eq!(home.find().unwrap().names(), ["bank (password)"]);
        fs::create_dir_all(home.folder().join("old.env")).unwrap();
        assert!(message(home.find()).contains("old.env"));
    }

    #[test]
    fn one_file_that_is_wrong_is_named_and_nothing_is_kept() {
        let home = Home::new("odd");
        for (name, contents, says) in [
            ("empty.env", Vec::new(), "It is empty."),
            ("large.env", vec![b'#'; LARGEST_FILE + 1], "too large"),
            ("latin.env", b"password=caf\xe9moon".to_vec(), "UTF-8"),
            ("wide.env", b"\xff\xfep\0=\0m\0".to_vec(), "UTF-8"),
            ("token.env", b"user=me\ntoken=moon light".to_vec(), "Line 2: token is no name"),
            ("note.env", b"password=moon light #2".to_vec(), "Line 1: Put"),
        ] {
            home.write(name, contents);
            let error = message(home.find());
            assert!(error.contains(name) && error.contains(says) && error.contains("Nothing was changed"), "{name}: {error}");
            assert!(!error.contains("moon"), "{error}");
            fs::remove_file(home.folder().join(name)).unwrap();
        }
        // Only some disks tell these two apart.
        home.write("BANK.env", "password=another one");
        if fs::read_dir(home.folder()).unwrap().count() == 2 {
            assert!(message(home.find()).contains("capitals"));
        }
    }

    #[cfg(unix)]
    #[test]
    fn links_lead_nowhere() {
        use std::os::unix::fs::symlink;
        let home = Home::new("links");
        fs::write(home.0.join("outside"), "password=outside").unwrap();
        symlink(home.0.join("outside"), home.folder().join("out.env")).unwrap();
        assert!(message(home.find()).contains("out.env"));
        fs::remove_file(home.folder().join("out.env")).unwrap();
        // The owner is asked about the folder that it leads to.
        let link = home.0.join("link");
        symlink(home.folder(), &link).unwrap();
        assert_eq!(find(&link, &file_id).unwrap().folder, fs::canonicalize(home.folder()).unwrap());
    }

    #[test]
    fn only_the_files_that_were_read_are_deleted() {
        let home = Home::new("delete");
        for name in ["changed", "replaced", "gone"] {
            home.write(&format!("{name}.env"), "password=another one");
        }
        home.write("desktop.ini", "x");
        let originals = home.keep();
        home.write("changed.env", "password=the newest one");
        // The same text, but another file.
        home.write("new.env", "password=another one");
        fs::rename(home.folder().join("new.env"), home.folder().join("replaced.env")).unwrap();
        fs::remove_file(home.folder().join("gone.env")).unwrap();
        home.write("later.env", "password=another one");
        let deleted: Vec<_> =
            originals.iter().map(|file| (file.path.file_stem().unwrap().to_str().unwrap(), file.delete(&file_id))).collect();
        assert_eq!(deleted, [("bank", true), ("changed", false), ("gone", false), ("replaced", false)]);
        let mut left: Vec<_> = fs::read_dir(home.folder()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["changed.env", "desktop.ini", "later.env", "replaced.env"]);
        assert_eq!(home.value("bank", "password"), VALUE);
    }

    #[test]
    fn a_yes_from_before_never_undoes_what_the_owner_did_meanwhile() {
        let home = Home::new("chosen");
        home.keep();
        let running = home.open();
        let remember = || running.remember("bank", Kind::Secret, page(&["bank.test"]), &ME);
        forget(&home.settings(), &ME).unwrap();
        assert!(remember().is_err());
        fs::remove_file(home.sealed()).unwrap();
        assert!(remember().is_err() && !home.sealed().exists());
    }

    #[test]
    fn a_copy_from_before_brings_nothing_back() {
        let home = Home::new("kept-copy");
        home.keep();
        let copy = fs::read(home.sealed()).unwrap();
        forget(&home.settings(), &ME).unwrap();
        assert!(home.list().is_err() && !are_kept(&home.settings(), &ME), "the owner stopped it");
        home.write("bank.env", "password=the newest one");
        home.keep();
        assert_eq!(home.value("bank", "password"), "the newest one");
        fs::write(home.sealed(), &copy).unwrap();
        assert!(home.list().is_err());
    }

    #[test]
    fn what_was_not_written_as_a_whole_changes_nothing() {
        let home = Home::new("whole");
        home.keep();
        home.allow("bank", Kind::Secret, page(&["bank.test"])).unwrap();
        // Nothing can be written there.
        fs::create_dir_all(home.own().join("secrets.sealed.new")).unwrap();
        assert!(home.allow("bank", Kind::Secret, page(&["shop.test"])).is_err());
        home.write("bank.env", "password=the newest one");
        assert!(home.find().unwrap().keep(&home.settings(), &ME).is_err());
        assert_eq!(home.places("bank", Kind::Secret), [page(&["bank.test"])]);
        assert_eq!(home.value("bank", "password"), VALUE);
    }

    /// What it seals cannot be opened again.
    struct Broken;
    impl Seal for Broken {
        fn seal(&self, _: &str) -> Result<Vec<u8>> {
            Ok(b"x".to_vec())
        }
        fn open(&self, sealed: &[u8]) -> Option<String> {
            ME.open(sealed)
        }
        fn user(&self) -> Result<String> {
            ME.user()
        }
        fn number(&self, name: &str) -> Option<String> {
            ME.number(name)
        }
        fn set_number(&self, name: &str, number: Option<&str>) -> Result<()> {
            ME.set_number(name, number)
        }
    }

    #[test]
    fn nothing_may_be_deleted_before_it_was_read_back() {
        let home = Home::new("back");
        assert!(message(home.find().unwrap().keep(&home.settings(), &Broken)).contains("cannot be read back"));
        // Nor may it take the place of what was kept until now.
        home.keep();
        home.write("bank.env", "password=the newest one");
        assert!(message(home.find().unwrap().keep(&home.settings(), &Broken)).contains("cannot be read back"));
        assert_eq!(home.value("bank", "password"), VALUE);
    }

    #[test]
    fn what_cannot_be_opened_now_is_not_replaced() {
        let home = Home::new("closed");
        home.keep();
        let sealed = fs::read(home.sealed()).unwrap();
        fs::write(home.sealed(), &sealed[1..]).unwrap();
        home.write("bank.env", "password=the newest one");
        assert!(message(home.find().unwrap().keep(&home.settings(), &ME)).contains("--off"));
        fs::write(home.sealed(), &sealed).unwrap();
        assert_eq!(home.value("bank", "password"), VALUE);
        // Nothing is lost where nothing is.
        fs::remove_file(home.sealed()).unwrap();
        home.keep();
        assert_eq!(home.value("bank", "password"), "the newest one");
    }

    #[test]
    fn the_owner_is_told_of_comments_because_they_are_not_kept() {
        let home = Home::new("comments");
        for (text, has_comments) in [
            ("password=the#newest one", false),
            ("password='the # newest one'", false),
            ("# answer: blue\npassword=another one", true),
            ("\u{feff}  # answer: blue\npassword=another one", true),
            ("password='another one' # it's blue", true),
            ("password='another # one'", false),
        ] {
            home.write("bank.env", text);
            let originals = home.find().unwrap().originals;
            assert_eq!(originals.iter().any(Original::has_comments), has_comments, "{text}");
        }
    }

    #[test]
    fn a_damaged_or_foreign_file_counts_as_nothing() {
        let home = Home::new("damaged");
        home.keep();
        home.allow("bank", Kind::Secret, page(&["bank.test"])).unwrap();
        let sealed = fs::read(home.sealed()).unwrap();
        let is_nothing = |what: &str| {
            assert!(home.places("bank", Kind::Secret).is_empty() && home.list().is_err(), "{what}");
        };
        for length in 0..sealed.len() {
            fs::write(home.sealed(), &sealed[..length]).unwrap();
            is_nothing(&format!("{length} bytes"));
        }
        for place in 0..sealed.len() {
            let mut changed = sealed.clone();
            changed[place] ^= 1;
            fs::write(home.sealed(), changed).unwrap();
            is_nothing(&format!("byte {place}"));
        }
        fs::write(home.sealed(), &sealed).unwrap();
        assert!(home.list().is_ok());
        assert!(home.open().list(&PretendSeal("you")).is_err());
        // The same user, but another Zerzura.
        let other = Home::new("damaged-other");
        other.keep();
        fs::copy(other.sealed(), home.sealed()).unwrap();
        is_nothing("a copy");
    }

    #[test]
    fn the_yes_for_bypass_and_the_secrets_cannot_be_exchanged() {
        let home = Home::new("bypass");
        home.keep();
        fs::write(home.settings(), r#"{"mode":"bypass"}"#).unwrap();
        let read = || Choice::read(&home.settings(), &ME);

        fs::copy(home.sealed(), consent::file(&home.settings())).unwrap();
        assert_eq!(read(), Choice::Unapproved);
        fs::write(consent::file(&home.settings()), consent::sealed(&home.settings(), &ME).unwrap()).unwrap();
        assert_eq!(read(), Choice::Bypass);
        fs::copy(consent::file(&home.settings()), home.sealed()).unwrap();
        assert!(home.list().is_err());

        // Whatever else changes, the first word keeps them apart.
        let word = |sealed: &[u8]| ME.open(sealed).unwrap().lines().next().unwrap().to_owned();
        forget(&home.settings(), &ME).unwrap();
        home.keep();
        assert_eq!(word(&fs::read(home.sealed()).unwrap()), "secrets");
        assert_ne!(word(&consent::sealed(&home.settings(), &ME).unwrap()), "secrets");
    }
}
