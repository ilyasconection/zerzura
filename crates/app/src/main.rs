//! Zerzura: lets an assistant use this desktop, and installs itself.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod command;
#[cfg(windows)]
mod console;
#[cfg(windows)]
mod manage;

use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
#[cfg(windows)]
use std::sync::PoisonError;

use command::Command;
use serde_json::json;
use zerzura_core::config::Config;
use zerzura_core::consent::Choice;
use zerzura_core::install::read_settings;
use zerzura_core::mode::Mode;
use zerzura_core::platform::Platform;
use zerzura_core::presence::Presence;
use zerzura_core::server::{Server, listen};
use zerzura_core::session::Hub;
use zerzura_core::{Error, ErrorKind, Result, bridge, tools};
#[cfg(windows)]
use zerzura_windows::{
    admin::{AsAdministrator, Start, before_serving, is_administrator},
    install::{Computer, setup},
};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
    #[cfg(windows)]
    if let Err(e) = zerzura_windows::admin::only_libraries_of_windows() {
        say(&e.message);
        return ExitCode::FAILURE;
    }
    zerzura_core::mark_program!();
    let args: Vec<String> = std::env::args_os().skip(1).map(|arg| arg.to_string_lossy().into_owned()).collect();
    let result = command::parse(&args).inspect_err(|e| say(&e.message)).and_then(|command| match command {
        Command::Help => {
            say(command::HELP);
            Ok(())
        }
        Command::Version => {
            say(&format!("Zerzura {VERSION}"));
            Ok(())
        }
        Command::Serve { settings, fake } => serve(&settings, fake).inspect_err(|e| {
            eprintln!("{}", e.message);
            #[cfg(windows)]
            zerzura_windows::admin::write_down(&settings, &e.message);
        }),
        Command::Connect { settings } => connect(settings).inspect_err(|e| say(&e.message)),
        #[cfg(windows)]
        Command::Keep { settings } => manage::keep(&settings),
        #[cfg(windows)]
        Command::Finish => manage::finish(),
        #[cfg(windows)]
        Command::Install { wishes, quiet } => manage::install(wishes, quiet),
        #[cfg(windows)]
        Command::Uninstall { quiet } => manage::uninstall(quiet),
        #[cfg(windows)]
        Command::Mode { wanted } => manage::mode(wanted),
        #[cfg(windows)]
        Command::Secrets { folder } => manage::secrets(folder.as_deref()),
        #[cfg(windows)]
        Command::Admin { on } => manage::admin(on),
        #[cfg(windows)]
        Command::AdminPlace { sha256, terms } => manage::admin_place(&sha256, &terms),
        #[cfg(windows)]
        Command::AdminClear => manage::admin_clear(),
        #[cfg(windows)]
        Command::Open => zerzura_windows::admin::open_what_is_asked(),
        #[cfg(not(windows))]
        _ => Err(not_here()).inspect_err(|e| say(&e.message)),
    });
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

fn say(text: &str) {
    if std::env::args_os().nth(1).is_some_and(|name| name == command::CONNECT) {
        // At stdout, a client expects nothing but its own messages. Nobody has to be there to read this.
        let _ = writeln!(std::io::stderr(), "{text}");
        return;
    }
    #[cfg(windows)]
    console::say(text);
    #[cfg(not(windows))]
    println!("{text}");
}

/// Opens no window, and neither starts nor installs anything.
fn connect(settings: Option<PathBuf>) -> Result<()> {
    #[cfg(windows)]
    let installed = || Ok(setup(VERSION)?.settings());
    #[cfg(not(windows))]
    let installed = || Err(not_here());
    let settings = settings.map_or_else(installed, Ok)?;
    bridge::run(&settings, bridge::TO_COME_BACK, std::io::stdin().lock(), std::io::stdout())
        .map_err(|e| Error::new(ErrorKind::Failed, format!("Could not read what the client says: {e}.")))
}

#[cfg(not(windows))]
fn not_here() -> Error {
    Error::new(ErrorKind::Unsupported, "Zerzura works on Windows only for now.")
}

fn serve(settings: &Path, fake: bool) -> Result<()> {
    #[cfg(windows)]
    let serving = match if fake { Start::Usual } else { before_serving(settings, &setup(VERSION)?)? } {
        Start::Usual => None,
        Start::Administrator(serving) => Some(serving),
        Start::Gone => return Ok(()),
    };
    #[cfg(windows)]
    let has_rights = serving.is_some();
    #[cfg(not(windows))]
    let has_rights = false;
    let mut config = Config::load(settings)?;
    let asked = if fake { choice_without_seal(settings)? } else { choice(settings) };
    config.mode = asked.mode();
    #[cfg(windows)]
    if has_rights {
        let setup = setup(VERSION)?;
        zerzura_core::admin::may_serve(&Computer::new(&setup)?, &setup, &config)?;
    }
    #[cfg(windows)]
    let (mode, language) = (config.mode, config.language.clone());
    let (platform, presence) = if fake { pretend()? } else { desktop(&config, has_rights)? };
    let listener = listen(&config.host, config.port)?;
    let hub = Hub::new(config, platform, presence, tools::all());
    #[cfg(windows)]
    if has_rights {
        let _ = hub.given.set(AsAdministrator::given(&setup(VERSION)?));
        hub.log(json!({ "event": "administrator" }));
    } else if !fake && is_administrator() {
        let reason =
            "Windows gives them to every program of this user: User Account Control is off, or this is its own Administrator account.";
        hub.log(json!({ "event": "administrator-by-windows", "reason": reason }));
    }
    if asked == Choice::Unapproved {
        hub.log(json!({ "event": "bypass-not-approved" }));
    }
    #[cfg(windows)]
    if let Some(updates) = zerzura_windows::install::updates(&setup(VERSION)?).filter(|_| !fake) {
        let _ = hub.updates.set(updates);
    }
    #[cfg(windows)]
    if !fake {
        *hub.mode_window.lock().unwrap_or_else(PoisonError::into_inner) = zerzura_windows::install::mode_window(&setup(VERSION)?, settings);
    }
    #[cfg(windows)]
    let tray = if fake { None } else { zerzura_windows::Tray::new(&setup(VERSION)?, settings, mode, &language, Arc::downgrade(&hub)) };
    #[cfg(windows)]
    let ending = zerzura_windows::install::Ending::new()?;
    let server = Server::start(hub, listener).map_err(|e| Error::new(ErrorKind::Failed, format!("Could not start: {e}.")))?;
    println!("Zerzura listens on http://{}/mcp", server.address);
    #[cfg(windows)]
    if let Some(serving) = &serving {
        serving.answers();
    }
    #[cfg(windows)]
    {
        ending.wait();
        drop(tray);
        // Cancels all work and waits for it, so no key stays down and no file is left half written.
        drop(server);
        Ok(())
    }
    #[cfg(not(windows))]
    loop {
        std::thread::park();
    }
}

#[cfg(windows)]
fn choice(settings: &Path) -> Choice {
    use zerzura_windows::install::UserSeal;

    zerzura_core::consent::tidy(settings, &UserSeal);
    Choice::read(settings, &UserSeal)
}

#[cfg(not(windows))]
fn choice(_: &Path) -> Choice {
    Choice::Safe
}

/// A pretend desktop needs no protection, so the word in the settings is enough.
fn choice_without_seal(settings: &Path) -> Result<Choice> {
    let wanted = read_settings(settings)?.get("mode").map(Mode::from_setting);
    Ok(if wanted == Some(Mode::Bypass) { Choice::Bypass } else { Choice::Safe })
}

type Sides = (Arc<dyn Platform>, Arc<dyn Presence>);

#[cfg(windows)]
fn desktop(config: &Config, has_rights: bool) -> Result<Sides> {
    use zerzura_windows::remote::InRemote;
    use zerzura_windows::{Desktop, Sign};

    let sign = Sign::new(&config.language, config.mode, InRemote::from_setting(&config.show_in_remote));
    let desktop = Desktop::new();
    let platform: Arc<dyn Platform> = if has_rights { Arc::new(AsAdministrator::new(desktop)) } else { Arc::new(desktop) };
    Ok((platform, Arc::new(sign)))
}

#[cfg(not(windows))]
fn desktop(_: &Config, _: bool) -> Result<Sides> {
    Err(Error::new(ErrorKind::Unsupported, "Zerzura works on Windows only for now."))
}

#[cfg(feature = "fake")]
fn pretend() -> Result<Sides> {
    use zerzura_core::fake::{Fake, element, rect, window};
    use zerzura_core::platform::{Role, WindowId};

    let fake = Fake::with(|desktop| {
        let mut calculator = window(1, "calculator.exe", "Calculator", rect(100, 100, 400, 600));
        calculator.focused = true;
        desktop.windows = vec![calculator, window(2, "notes.exe", "Notes", rect(600, 100, 800, 600))];
        desktop.elements = (0..10u64)
            .map(|digit| {
                let place = rect(120 + (digit as i32 % 3) * 100, 200 + (digit as i32 / 3) * 100, 80, 80);
                (WindowId(1), element(digit + 1, Role::Button, &digit.to_string(), place))
            })
            .chain([(WindowId(2), element(11, Role::TextField, "Text", rect(620, 150, 700, 400)))])
            .chain([(WindowId(2), element(12, Role::Button, "Delete", rect(620, 600, 100, 40)))])
            .collect();
    });
    Ok((Arc::new(fake), Arc::new(zerzura_core::presence::Pretend::default())))
}

#[cfg(not(feature = "fake"))]
fn pretend() -> Result<Sides> {
    Err(Error::new(ErrorKind::Unsupported, "This build has no pretend desktop. Build it with --features fake."))
}

#[cfg(test)]
mod tests {
    #[test]
    fn libraries_are_safe_before_anything_else_happens() {
        let main = include_str!("main.rs").split_once("fn main() -> ExitCode {").unwrap().1;
        let first = main.split(';').next().unwrap();
        assert!(first.contains("zerzura_windows::admin::only_libraries_of_windows()"), "{first}");
    }

    /// Otherwise a link in a folder of the user could lead what is written there to one of Windows.
    #[test]
    fn nothing_is_changed_with_more_rights_than_usual() {
        let manage = include_str!("manage.rs");
        let new = manage.split_once("fn new() -> Result<Self> {").unwrap().1.split_once("\n    }\n").unwrap().0;
        let gives_them_up = new.split(';').find(|line| line.contains("before_a_change(")).unwrap();
        assert!(gives_them_up.ends_with('?') && !gives_them_up.contains('='), "{gives_them_up}");
        let goes_on = manage.split("\npub fn ").filter(|work| work.contains("Work::with_these_rights"));
        assert_eq!(goes_on.map(|work| work.split('(').next().unwrap()).collect::<Vec<_>>(), ["admin_clear"]);
        for work in ["install", "uninstall", "mode", "admin", "admin_place", "secrets"] {
            let start = manage.split_once(&format!("\npub fn {work}(")).unwrap().1;
            assert!(start.split_once("\n}\n").unwrap().0.contains("let work = Work::new()?;"), "{work}");
        }
    }
}
