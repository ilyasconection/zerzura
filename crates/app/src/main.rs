//! Zerzura: lets an assistant use this desktop, and installs itself.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod command;
#[cfg(windows)]
mod console;
#[cfg(windows)]
mod manage;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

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
use zerzura_core::{Error, ErrorKind, Result, tools};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn main() -> ExitCode {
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
        Command::Serve { settings, fake } => serve(&settings, fake).inspect_err(|e| eprintln!("{}", e.message)),
        #[cfg(windows)]
        Command::Keep { settings } => manage::keep(&settings),
        #[cfg(windows)]
        Command::Finish => manage::finish(),
        #[cfg(windows)]
        Command::Install { wishes, quiet } => manage::install(wishes, quiet),
        #[cfg(windows)]
        Command::Uninstall { quiet } => manage::uninstall(quiet),
        #[cfg(windows)]
        Command::Mode => manage::mode(),
        #[cfg(windows)]
        Command::Secrets { folder } => manage::secrets(folder.as_deref()),
        #[cfg(not(windows))]
        _ => Err(not_here()).inspect_err(|e| say(&e.message)),
    });
    if result.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
}

#[cfg(windows)]
fn say(text: &str) {
    console::say(text);
}

#[cfg(not(windows))]
fn say(text: &str) {
    println!("{text}");
}

#[cfg(not(windows))]
fn not_here() -> Error {
    Error::new(ErrorKind::Unsupported, "Zerzura works on Windows only for now.")
}

fn serve(settings: &Path, fake: bool) -> Result<()> {
    let mut config = Config::load(settings)?;
    let asked = if fake { choice_without_seal(settings)? } else { choice(settings) };
    config.mode = asked.mode();
    let (platform, presence) = if fake { pretend()? } else { desktop(&config)? };
    let listener = listen(&config.host, config.port)?;
    let hub = Hub::new(config, platform, presence, tools::all());
    if asked == Choice::Unapproved {
        hub.log(json!({ "event": "bypass-not-approved" }));
    }
    #[cfg(windows)]
    if let Some(updates) = zerzura_windows::install::updates(&zerzura_windows::install::setup(VERSION)?).filter(|_| !fake) {
        let _ = hub.updates.set(updates);
    }
    #[cfg(windows)]
    let ending = zerzura_windows::install::Ending::new()?;
    let server = Server::start(hub, listener).map_err(|e| Error::new(ErrorKind::Failed, format!("Could not start: {e}.")))?;
    println!("Zerzura listens on http://{}/mcp", server.address);
    #[cfg(windows)]
    {
        ending.wait();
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
fn desktop(config: &Config) -> Result<Sides> {
    use zerzura_windows::remote::InRemote;
    use zerzura_windows::{Desktop, Sign};

    let sign = Sign::new(&config.language, config.mode, InRemote::from_setting(&config.show_in_remote));
    Ok((Arc::new(Desktop::new()), Arc::new(sign)))
}

#[cfg(not(windows))]
fn desktop(_: &Config) -> Result<Sides> {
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
