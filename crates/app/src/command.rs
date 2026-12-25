//! What was asked for on the command line.

use std::path::PathBuf;

use zerzura_core::install::Wishes;
use zerzura_core::mode::Mode;
use zerzura_core::{Error, ErrorKind, Result, admin};

pub const CONNECT: &str = "connect";

pub const HELP: &str = "Usage:
  zerzura install [options]   Install Zerzura for you, or replace the version that is there
      --source <folder>       Where newer versions appear
      --token-file <file>     The key that an assistant needs
      --log-file <file>       Where to write what was done
      --host <address>        Where to listen, 127.0.0.1 if not given
      --port <number>         8791 if not given
      --quiet                 Show a window only when something goes wrong or has to be answered
  zerzura uninstall [--quiet] Remove it. The settings and the key stay
  zerzura mode                Choose between Safe and Bypass
  zerzura mode safe           Change to Safe
  zerzura mode bypass         Change to Bypass. It asks you first
  zerzura admin on            Allow your assistant to use administrator rights, in Bypass only
  zerzura admin off           Take them away again
  zerzura secrets <folder>    Keep the passwords in this folder, for your assistant to use without seeing them
  zerzura secrets --off       Delete them from Zerzura
  zerzura connect             For an assistant that starts a program instead of opening an address (stdio)
      --config <file>         The settings of another Zerzura than the installed one
  zerzura serve --config <file>
  zerzura --version

Without anything, it installs. What is not given stays as it was.";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Install {
        wishes: Wishes,
        quiet: bool,
    },
    Uninstall {
        quiet: bool,
    },
    Mode {
        wanted: Option<Mode>,
    },
    /// Whether the assistant may use administrator rights.
    Admin {
        on: bool,
    },
    /// What Windows starts with these rights once the user agreed.
    AdminPlace {
        sha256: String,
        terms: String,
    },
    AdminClear,
    /// Starts something without them, for a server that has them.
    Open,
    /// The folder with the secrets to keep, or none anymore.
    Secrets {
        folder: Option<PathBuf>,
    },
    /// Serves, and starts again when it dies.
    Keep {
        settings: PathBuf,
    },
    /// Puts right what an installation left that broke off.
    Finish,
    Serve {
        settings: PathBuf,
        /// With a pretend desktop, in builds with the feature `fake`.
        fake: bool,
    },
    /// Passes on what comes in at stdin to the server with these settings, or to the installed one.
    Connect {
        settings: Option<PathBuf>,
    },
    Version,
    Help,
}

fn wrong(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Invalid, format!("{} See zerzura --help.", message.into()))
}

fn absolute(path: &str) -> Result<PathBuf> {
    std::path::absolute(path).map_err(|e| wrong(format!("{path} is not a path: {e}.")))
}

pub fn parse(args: &[String]) -> Result<Command> {
    let Some((name, options)) = args.split_first() else {
        return Ok(Command::Install { wishes: Wishes::default(), quiet: false });
    };
    if name == "secrets" {
        return match options {
            [off] if off == "--off" => Ok(Command::Secrets { folder: None }),
            [folder] if !folder.is_empty() && !folder.starts_with("--") => Ok(Command::Secrets { folder: Some(absolute(folder)?) }),
            _ => Err(wrong("secrets needs one folder, or --off.")),
        };
    }
    if name == "mode" {
        return match options {
            [] => Ok(Command::Mode { wanted: None }),
            [safe] if safe == "safe" => Ok(Command::Mode { wanted: Some(Mode::Safe) }),
            [bypass] if bypass == "bypass" => Ok(Command::Mode { wanted: Some(Mode::Bypass) }),
            _ => Err(wrong("mode needs safe, bypass, or nothing.")),
        };
    }
    if name == "admin" {
        return match options {
            [on] if on == "on" => Ok(Command::Admin { on: true }),
            [off] if off == "off" => Ok(Command::Admin { on: false }),
            _ => Err(wrong("admin needs on or off.")),
        };
    }
    if name == admin::PLACE {
        return match options {
            [sha256, terms] => Ok(Command::AdminPlace { sha256: sha256.clone(), terms: terms.clone() }),
            _ => Err(wrong(format!("{name} needs two sha256."))),
        };
    }
    let (mut wishes, mut quiet, mut fake, mut settings) = (Wishes::default(), false, false, None);
    let mut options = options.iter();
    while let Some(option) = options.next() {
        let mut value = || {
            let value = options.next().filter(|value| !value.is_empty() && !value.starts_with("--"));
            value.ok_or_else(|| wrong(format!("{option} needs a value.")))
        };
        match (name.as_str(), option.as_str()) {
            ("install", "--source") => wishes.source = Some(absolute(value()?)?),
            ("install", "--token-file") => wishes.token_file = Some(absolute(value()?)?),
            ("install", "--log-file") => wishes.log_file = Some(absolute(value()?)?),
            ("install", "--host") => wishes.host = Some(value()?.clone()),
            ("install", "--port") => {
                let port = value()?;
                let number = port.parse().ok().filter(|port| *port > 0);
                wishes.port = Some(number.ok_or_else(|| wrong(format!("{port} is not a port: that is a number from 1 to 65535.")))?);
            }
            ("install" | "uninstall", "--quiet") => quiet = true,
            ("serve" | "keep" | "connect", "--config") => settings = Some(absolute(value()?)?),
            ("serve", "--fake") => fake = true,
            _ => return Err(wrong(format!("There is no {name} {option}."))),
        }
    }
    if name == CONNECT {
        return Ok(Command::Connect { settings });
    }
    let settings = || settings.ok_or_else(|| wrong(format!("{name} needs --config <file>.")));
    Ok(match name.as_str() {
        "install" => Command::Install { wishes, quiet },
        "uninstall" => Command::Uninstall { quiet },
        "finish" => Command::Finish,
        admin::CLEAR => Command::AdminClear,
        admin::HELPER => Command::Open,
        "keep" => Command::Keep { settings: settings()? },
        "serve" => Command::Serve { settings: settings()?, fake },
        "--version" => Command::Version,
        "--help" | "-h" | "/?" | "help" => Command::Help,
        _ => return Err(wrong(format!("There is no command {name}."))),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Command> {
        parse(&line.split_whitespace().map(str::to_owned).collect::<Vec<_>>())
    }

    #[test]
    fn a_double_click_installs() {
        assert_eq!(read("").unwrap(), Command::Install { wishes: Wishes::default(), quiet: false });
    }

    #[test]
    fn all_options_arrive() {
        let folder = std::env::current_dir().unwrap();
        let line = "install --source updates --token-file key --log-file a.jsonl --host 0.0.0.0 --port 9000 --quiet";
        let wishes = Wishes {
            source: Some(folder.join("updates")),
            token_file: Some(folder.join("key")),
            log_file: Some(folder.join("a.jsonl")),
            beside: None,
            host: Some("0.0.0.0".into()),
            port: Some(9000),
        };
        assert_eq!(read(line).unwrap(), Command::Install { wishes, quiet: true });
        assert_eq!(read("uninstall --quiet").unwrap(), Command::Uninstall { quiet: true });
        assert_eq!(read("finish").unwrap(), Command::Finish);
        for (line, wanted) in [("mode", None), ("mode safe", Some(Mode::Safe)), ("mode bypass", Some(Mode::Bypass))] {
            assert_eq!(read(line).unwrap(), Command::Mode { wanted });
        }
        assert_eq!(read("serve --fake --config c").unwrap(), Command::Serve { settings: folder.join("c"), fake: true });
        assert_eq!(read("serve --config c").unwrap(), Command::Serve { settings: folder.join("c"), fake: false });
        assert_eq!(read("keep --config c").unwrap(), Command::Keep { settings: folder.join("c") });
        assert_eq!(read("connect").unwrap(), Command::Connect { settings: None });
        assert_eq!(read("connect --config c").unwrap(), Command::Connect { settings: Some(folder.join("c")) });
        assert_eq!(read("secrets keys").unwrap(), Command::Secrets { folder: Some(folder.join("keys")) });
        assert_eq!(read("secrets --off").unwrap(), Command::Secrets { folder: None });
        assert_eq!((read("admin on").unwrap(), read("admin off").unwrap()), (Command::Admin { on: true }, Command::Admin { on: false }));
        assert_eq!(
            read(&format!("{} 12ab 34cd", admin::PLACE)).unwrap(),
            Command::AdminPlace { sha256: "12ab".into(), terms: "34cd".into() }
        );
        assert_eq!(read(admin::CLEAR).unwrap(), Command::AdminClear);
        assert_eq!(read(admin::HELPER).unwrap(), Command::Open);
        assert_eq!((read("--version").unwrap(), read("--help").unwrap()), (Command::Version, Command::Help));
    }

    #[test]
    fn what_makes_no_sense_does_nothing() {
        for (line, reason) in [
            ("remove", "no command remove"),
            ("--quiet", "no command --quiet"),
            ("install --sorce x", "no install --sorce"),
            ("install C:\\updates", "no install C:\\updates"),
            ("install --source", "--source needs a value"),
            ("install --source --quiet", "--source needs a value"),
            ("install --port 0", "not a port"),
            ("install --port 65536", "not a port"),
            ("uninstall --port 1", "no uninstall --port"),
            ("mode Bypass", "needs safe, bypass, or nothing"),
            ("mode bypass now", "needs safe, bypass, or nothing"),
            ("admin", "needs on or off"),
            ("admin yes", "needs on or off"),
            ("admin on --quiet", "needs on or off"),
            ("admin-place", "needs two sha256"),
            ("admin-place 12ab", "needs two sha256"),
            ("admin-clear now", "no admin-clear now"),
            ("secrets", "needs one folder"),
            ("secrets a b", "needs one folder"),
            ("secrets --of", "needs one folder"),
            ("secrets --off a", "needs one folder"),
            ("serve", "needs --config"),
            ("keep --config c --fake", "no keep --fake"),
            ("connect --config", "--config needs a value"),
            ("connect --port 1", "no connect --port"),
            ("--version x", "no --version x"),
        ] {
            let error = read(line).unwrap_err();
            assert!(error.message.contains(reason) && error.message.ends_with("See zerzura --help."), "{line}: {error}");
        }
    }
}
