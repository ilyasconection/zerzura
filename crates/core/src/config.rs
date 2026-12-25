//! Settings from `config.json`, the same file the first version used. Settings it does not know are ignored.

use std::fs;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::Deserialize;
use subtle::ConstantTimeEq;

use crate::consent;
use crate::mode::Mode;
use crate::update::fingerprint;
use crate::{Error, ErrorKind, Result, log, secrets};

const SHORTEST_TOKEN: usize = 32;
const LONGEST_TIME: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const LONGEST_SILENCE: Duration = Duration::from_secs(30);
/// Clients give up on a call at some point too.
const LONGEST_WAIT_FOR_THE_USER: Duration = Duration::from_secs(600);

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", default)]
struct File {
    token_file: PathBuf,
    host: String,
    port: u16,
    language: String,
    log_file: PathBuf,
    data_dir: PathBuf,
    button_seconds: f64,
    idle_minutes: f64,
    in_use_seconds: f64,
    show_in_remote: String,
    source: PathBuf,
}

impl Default for File {
    fn default() -> Self {
        Self {
            token_file: PathBuf::new(),
            host: "127.0.0.1".into(),
            port: 8791,
            language: "en".into(),
            log_file: PathBuf::new(),
            data_dir: PathBuf::new(),
            button_seconds: 90.0,
            idle_minutes: 30.0,
            in_use_seconds: 60.0,
            show_in_remote: String::new(),
            source: PathBuf::new(),
        }
    }
}

/// What a client must send to be let in. It has no `Debug`, so it cannot end up in a message by accident.
pub struct Token(String);

impl Token {
    pub fn new(text: &str) -> Result<Self> {
        let text = text.trim();
        if text.len() < SHORTEST_TOKEN {
            return Err(invalid(format!("The access token must be at least {SHORTEST_TOKEN} characters long.")));
        }
        Ok(Self(text.into()))
    }

    /// For the header of a request, and for nothing else.
    pub(crate) fn text(&self) -> &str {
        &self.0
    }

    /// Takes the same time however much of it is right.
    pub fn matches(&self, given: &str) -> bool {
        self.0.as_bytes().ct_eq(given.as_bytes()).into()
    }
}

/// Stands for who is let in, and where: the key, the file it is in, and the address. Says nothing about the key.
pub(crate) fn terms(host: &str, port: u16, token_file: &Path, token: &Token) -> Result<String> {
    let all = serde_json::json!([host, port, token_file, token.0]).to_string();
    fingerprint(all.as_bytes()).map_err(|e| Error::new(ErrorKind::Failed, e.to_string()))
}

/// Whether only programs on this computer can reach a server at this address.
pub(crate) fn is_this_computer(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost") || host.parse::<IpAddr>().is_ok_and(|address| address.is_loopback())
}

pub struct Config {
    /// Where all this was read from.
    pub settings: PathBuf,
    pub host: String,
    pub port: u16,
    pub language: String,
    pub token: Token,
    pub token_file: PathBuf,
    pub log_file: Option<PathBuf>,
    /// Where Zerzura keeps what it must remember.
    pub data_dir: PathBuf,
    /// Files and folders of Zerzura itself. No tool may read or change them.
    pub own_files: Vec<PathBuf>,
    /// Where newer versions appear, which is closed too. It can be out of reach for a while.
    pub source: Option<PathBuf>,
    /// How long a quiet session still counts as using the screen.
    pub hold: Duration,
    /// After this long without a call, a session's refs are let go. The session itself stays valid.
    pub idle: Duration,
    /// The computer counts as used until nobody touched the mouse or the keyboard for this long. Zero: nobody is asked.
    pub in_use: Duration,
    /// How long one call waits for the user to be done, all together.
    pub in_use_wait: Duration,
    /// A connection that takes longer than this to say what it wants is ended.
    pub silence: Duration,
    /// Whether the stop button also shows in what other programs take pictures of: `auto`, `always` or `never`.
    pub show_in_remote: String,
    /// Safe, until [`crate::consent`] says that the owner agreed to more.
    pub mode: Mode,
}

fn invalid(message: String) -> Error {
    Error::new(ErrorKind::Invalid, message)
}

fn read(file: &Path) -> Result<String> {
    let text = fs::read_to_string(file).map_err(|e| invalid(format!("Could not read {}: {e}", file.display())))?;
    Ok(text.trim_start_matches('\u{feff}').to_owned())
}

fn named(folder: &Path, name: &str) -> bool {
    folder.file_name().is_some_and(|found| found.eq_ignore_ascii_case(name))
}

/// Windows also runs a library that somebody puts next to a program. Where Zerzura is installed, everything is its own;
/// anywhere else, such as in Downloads, it is only the program itself.
fn with_what_lies_around(program: PathBuf) -> PathBuf {
    let app = program.parent().filter(|folder| named(folder, "app"));
    app.and_then(Path::parent).filter(|folder| named(folder, "Zerzura")).map(Path::to_path_buf).unwrap_or(program)
}

impl Config {
    /// All that no tool may read or change.
    pub fn closed(&self) -> Vec<&Path> {
        self.own_files.iter().chain(&self.source).map(PathBuf::as_path).collect()
    }

    /// See [`crate::admin::may_serve`].
    pub fn terms(&self) -> Result<String> {
        terms(&self.host, self.port, &self.token_file, &self.token)
    }

    pub fn load(file: &Path) -> Result<Self> {
        let wrong = |what: &str| invalid(format!("{}: {what}", file.display()));
        let found: File = serde_json::from_str(&read(file)?).map_err(|e| wrong(&e.to_string()))?;
        if found.token_file.as_os_str().is_empty() {
            return Err(wrong("tokenFile is missing."));
        }
        let time = |name: &str, seconds: f64| {
            let time = Duration::try_from_secs_f64(seconds).ok().filter(|time| *time <= LONGEST_TIME);
            time.ok_or_else(|| wrong(&format!("{name} must be 0 or more, and a week at most.")))
        };
        let given = |path: PathBuf| (!path.as_os_str().is_empty()).then_some(path);
        let (log_file, data_dir) = (given(found.log_file), given(found.data_dir));
        let data_dir = data_dir.or_else(|| file.parent().map(Path::to_path_buf)).unwrap_or_default();
        let own_files = [data_dir.clone(), file.to_owned(), consent::file(file), secrets::file(file), found.token_file.clone()];
        // Whoever can write there decides what the next version is.
        let source = given(found.source);
        // The server may be another copy than the one that is installed there.
        let installed = file.parent().filter(|folder| named(folder, "Zerzura")).map(Path::to_path_buf);
        let logs = log_file.iter().flat_map(|file| [file.clone(), log::older(file)]);
        Ok(Self {
            settings: file.to_owned(),
            host: found.host,
            port: found.port,
            language: found.language,
            token: Token::new(&read(&found.token_file)?)?,
            token_file: found.token_file,
            own_files: own_files
                .into_iter()
                .chain(installed)
                .chain(logs)
                .chain(std::env::current_exe().ok().map(with_what_lies_around))
                .collect(),
            source,
            log_file,
            data_dir,
            hold: time("buttonSeconds", found.button_seconds)?,
            idle: time("idleMinutes", found.idle_minutes * 60.0)?,
            in_use: time("inUseSeconds", found.in_use_seconds)?,
            in_use_wait: LONGEST_WAIT_FOR_THE_USER,
            silence: LONGEST_SILENCE,
            show_in_remote: found.show_in_remote,
            mode: Mode::Safe,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LONG: &str = "not_a_real_token_only_for_this_test_1234";

    fn load(name: &str, token: &str, settings: &str) -> Result<Config> {
        let folder = std::env::temp_dir().join(format!("zerzura-config-{}-{name}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("token"), token).unwrap();
        let text = settings.replace("TOKEN", &folder.join("token").display().to_string().replace('\\', "\\\\"));
        fs::write(folder.join("config.json"), text).unwrap();
        let config = Config::load(&folder.join("config.json"));
        fs::remove_dir_all(&folder).unwrap();
        config
    }

    #[test]
    fn a_file_of_the_first_version_still_works() {
        let config = load(
            "old",
            &format!("\u{feff}{LONG}\r\n"),
            "\u{feff}{\"tokenFile\":\"TOKEN\",\"port\":9000,\"language\":\"id\",\"powershell\":\"powershell.exe\",\"updateTask\":\"x\",\"buttonSeconds\":0.5}",
        )
        .unwrap();
        assert_eq!((config.host.as_str(), config.port, config.language.as_str()), ("127.0.0.1", 9000, "id"));
        assert_eq!((config.hold, config.idle), (Duration::from_millis(500), Duration::from_secs(1800)));
        assert!(config.log_file.is_none());
        assert!(config.data_dir.is_absolute());
        assert!(config.token.matches(LONG));
        for wrong in ["", &LONG.replace('4', "5"), &format!("{LONG}0")] {
            assert!(!config.token.matches(wrong));
        }
        assert_eq!(config.mode, Mode::Safe, "nobody chose to be asked nothing");
    }

    #[test]
    fn the_settings_name_every_file_of_our_own() {
        let config =
            load("own", LONG, "{\"tokenFile\":\"TOKEN\",\"logFile\":\"/logs/a.jsonl\",\"dataDir\":\"/data\",\"source\":\"/new\"}").unwrap();
        let has = |end: &str| config.own_files.iter().any(|file| file.ends_with(end));
        assert!(
            ["token", "config.json", "a.jsonl", "a.jsonl.old", "data", "bypass.sealed"].iter().all(|name| has(name)),
            "{:?}",
            config.own_files
        );
        assert!(config.own_files.contains(&std::env::current_exe().unwrap()));
        assert_eq!(config.source, Some("/new".into()));
    }

    #[test]
    fn the_installed_folder_is_closed_wherever_the_rest_is_kept() {
        let text = "{\"tokenFile\":\"TOKEN\",\"dataDir\":\"/data\"}";
        let folder = |name: &str| std::env::temp_dir().join(format!("zerzura-config-{}-{name}", std::process::id()));
        let config = load("lies/Zerzura", LONG, text).unwrap();
        assert!(config.own_files.contains(&folder("lies/Zerzura")), "{:?}", config.own_files);
        let config = load("lies/elsewhere", LONG, text).unwrap();
        assert!(!config.own_files.contains(&folder("lies/elsewhere")), "that folder may be anything");
        let _ = fs::remove_dir(folder("lies"));
    }

    #[test]
    fn only_this_computer_reaches_a_local_address() {
        for host in ["127.0.0.1", "127.8.0.1", "::1", "localhost", "LocalHost"] {
            assert!(is_this_computer(host), "{host}");
        }
        for host in ["0.0.0.0", "::", "192.0.2.5", "198.51.100.1", "localhost.example", "host.docker.internal", "0", ""] {
            assert!(!is_this_computer(host), "{host}");
        }
    }

    #[test]
    fn the_folder_it_is_installed_in_is_closed_as_a_whole() {
        let closed = |program: &str| with_what_lies_around(program.into()).display().to_string();
        assert_eq!(closed("/apps/Zerzura/app/zerzura.exe"), "/apps/Zerzura");
        assert_eq!(closed("/apps/zerzura/App/zerzura.exe"), "/apps/zerzura");
        for elsewhere in ["/work/Downloads/zerzura.exe", "/apps/Other/app/zerzura.exe", "/apps/Zerzura/zerzura.exe", "/zerzura.exe"] {
            assert_eq!(closed(elsewhere), elsewhere);
        }
    }

    #[test]
    fn the_word_in_the_file_does_not_turn_bypass_on() {
        assert_eq!(load("word", LONG, "{\"tokenFile\":\"TOKEN\",\"mode\":\"bypass\"}").unwrap().mode, Mode::Safe);
    }

    #[test]
    fn defaults_match_the_first_version() {
        let config = load("defaults", LONG, "{\"tokenFile\":\"TOKEN\"}").unwrap();
        assert_eq!((config.host.as_str(), config.port), ("127.0.0.1", 8791));
        assert_eq!(config.hold, Duration::from_secs(90));
        assert_eq!((config.in_use, config.in_use_wait), (Duration::from_secs(60), Duration::from_secs(600)));
    }

    #[test]
    fn unusable_settings_are_refused_with_the_reason() {
        let problem = |name: &str, token: &str, settings: &str| load(name, token, settings).err().unwrap().message;
        assert!(problem("short", "short", "{\"tokenFile\":\"TOKEN\"}").contains("32 characters"));
        assert!(problem("none", "", "{}").contains("tokenFile"));
        assert!(problem("negative", LONG, "{\"tokenFile\":\"TOKEN\",\"buttonSeconds\":-1}").contains("buttonSeconds"));
        assert!(problem("in-use", LONG, "{\"tokenFile\":\"TOKEN\",\"inUseSeconds\":-1}").contains("inUseSeconds"));
        assert!(problem("endless", LONG, "{\"tokenFile\":\"TOKEN\",\"idleMinutes\":1e300}").contains("idleMinutes"));
        assert!(problem("broken", "", "{").contains("config.json"));
    }
}
