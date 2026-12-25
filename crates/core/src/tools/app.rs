//! Tools for windows, programs and the clipboard.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use super::act::effect_of_filling_in;
use super::{Call, Group, Output, Subject, Task, Tool, files, invalid, look};
use crate::files::{found_needs_a_yes, leads_to_zerzura, needs_a_yes};
use crate::mode::{Effect, Mode, effect_of_launch, is_zerzura};
use crate::platform::{Launch, Window, WindowChange, WindowId};
use crate::program::paths_in;
use crate::{Error, ErrorKind, Result, admin};

/// How long a program gets to show a window.
const TO_START: Duration = Duration::from_secs(15);
/// After this long, a window that was there before may be the one it opened in, such as a new tab.
const TO_REUSE: Duration = Duration::from_secs(2);
const LOOK_AGAIN: Duration = Duration::from_millis(100);

pub fn group() -> Group {
    let number = json!({ "type": "integer" });
    Group {
        advice: "Web pages: use the browser the user already has open, where they are signed in. Press ctrl+n in one of its windows, so your window \
has the same profile, and leave the user's own tabs alone. Go to an address with ctrl+l. To read a whole page, use desktop_text. \
Close your window when done.\n\
To give files to a web page, click its upload button and set the full path in the file name field of the window that opens. For several files, put \
each path in double quotes, with a space in between.",
        tools: vec![
            Tool::new::<Change>(
                "desktop_window",
                "Change a window. move takes x and y, resize takes width and height.",
                json!({
                    "window_id": number,
                    "action": { "enum": ["focus", "minimize", "maximize", "restore", "close", "move", "resize"] },
                    "x": number,
                    "y": number,
                    "width": number,
                    "height": number,
                }),
                &["window_id", "action"],
            ),
            Tool::new::<Start>(
                "desktop_launch",
                "Start a program, or open a file or web address, and wait for its window.",
                json!({
                    "app": { "type": "string", "description": "Name, full path or address" },
                    "args": { "type": "array", "items": { "type": "string" } },
                    "cwd": { "type": "string" },
                    "admin": { "type": "boolean", "description": "With administrator rights, if the user allowed them. Programs only. Start PowerShell with -NoProfile then" },
                }),
                &["app"],
            ),
            Tool::new::<Clipboard>(
                "desktop_clipboard",
                "Read, fill or empty the clipboard.",
                json!({ "action": { "enum": ["get", "set", "clear"] }, "text": { "type": "string" } }),
                &["action"],
            )
            .changes_nothing(),
        ],
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Action {
    Focus,
    Minimize,
    Maximize,
    Restore,
    Close,
    Move,
    Resize,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    window_id: u64,
    action: Action,
    x: Option<i32>,
    y: Option<i32>,
    width: Option<i32>,
    height: Option<i32>,
}

impl Change {
    /// Nothing for `focus`, which is not a change of the window.
    fn change(&self) -> Result<Option<WindowChange>> {
        let place = self.x.zip(self.y);
        let size = self.width.zip(self.height).filter(|(width, height)| *width > 0 && *height > 0);
        let complete = match self.action {
            Action::Move => place.is_some() && self.width.is_none() && self.height.is_none(),
            Action::Resize => size.is_some() && self.x.is_none() && self.y.is_none(),
            _ => [self.x, self.y, self.width, self.height].iter().all(Option::is_none),
        };
        if !complete {
            return Err(invalid("move takes x and y, resize takes width and height above 0, and the other actions take none of them."));
        }
        Ok(match (self.action, place, size) {
            (Action::Move, Some((x, y)), _) => Some(WindowChange::Move { x, y }),
            (Action::Resize, _, Some((width, height))) => Some(WindowChange::Resize { width, height }),
            (Action::Minimize, ..) => Some(WindowChange::Minimize),
            (Action::Maximize, ..) => Some(WindowChange::Maximize),
            (Action::Restore, ..) => Some(WindowChange::Restore),
            (Action::Close, ..) => Some(WindowChange::Close),
            _ => None,
        })
    }
}

impl Task for Change {
    fn check(&self) -> Result<()> {
        self.change().map(drop)
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        Ok(Subject { window: Some(call.window(Some(self.window_id), None)?), ..Subject::default() })
    }
    fn run(self, call: &Call) -> Result<Output> {
        let window = call.window(Some(self.window_id), None)?;
        match self.change()? {
            Some(change) => {
                call.check()?;
                call.platform().change_window(window, change)?;
            }
            None => call.enter(window)?,
        }
        if self.action == Action::Close {
            // An app may ask first, for example about unsaved work.
            return Ok(Output::text("Asked the window to close."));
        }
        Ok(Output::text(call.details(window)?.map_or_else(|| "Done.".into(), |window| look::line(&window))))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    app: String,
    #[serde(default)]
    args: Vec<String>,
    cwd: Option<PathBuf>,
    #[serde(default)]
    admin: bool,
}

impl Start {
    fn folder(&self) -> PathBuf {
        self.cwd.clone().or_else(std::env::home_dir).unwrap_or_default()
    }

    /// What the names tell, and then what the files do that they lead to.
    fn effect(&self) -> Option<Effect> {
        let folder = self.folder();
        let leads_to_program = |word: &String| paths_in(word, &folder).iter().any(|path| needs_a_yes(path));
        let mut words = std::iter::once(&self.app).chain(&self.args);
        let mut is_asked = || words.any(leads_to_program) || found_needs_a_yes(self.app.trim());
        effect_of_launch(&self.app, &self.args).or_else(|| is_asked().then_some(Effect::Install))
    }

    /// Starting Zerzura or opening its files is up to the user, in every mode: it can be removed that way, and it asks
    /// questions there that no assistant may answer.
    fn check_target(&self, call: &Call) -> Result<()> {
        let disk = files::open(call)?;
        let folder = self.folder();
        let leads_there = |word: &String| paths_in(word, &folder).iter().any(|path| disk.is_closed(path) || leads_to_zerzura(path));
        if is_zerzura(&self.app) || disk.is_closed(&folder) || leads_there(&self.app) || self.args.iter().any(leads_there) {
            let text = "This leads to Zerzura itself or to its files, which only the user may start or open. Nothing was started. Do not try \
another way. Tell the user what you need.";
            return Err(Error::new(ErrorKind::Denied, text));
        }
        Ok(())
    }
}

/// Only there when the user allowed it.
fn starter<'a>(call: &'a Call) -> Result<&'a admin::Starter> {
    call.hub.given.get().map(|given| &given.starter).ok_or_else(|| {
        let text = "Zerzura has no administrator rights to give. Nothing was started. Leave admin out, or tell the user what you need them for: \
only they can allow it, with `zerzura admin on` in a terminal, when Zerzura is in Bypass.";
        Error::new(ErrorKind::Denied, text)
    })
}

/// The window a program that was just started shows, new or not.
fn its_window(before: &HashMap<WindowId, (String, bool)>, now: &[Window], pid: Option<u32>, waited: Duration) -> Option<(Window, bool)> {
    let new = |window: &&Window| !before.contains_key(&window.id);
    let own = now.iter().filter(new).find(|window| Some(window.pid) == pid);
    if let Some(window) = own.or_else(|| now.iter().find(new)) {
        return Some((window.clone(), true));
    }
    let changed =
        |window: &&Window| window.focused && before.get(&window.id).is_some_and(|(title, front)| *title != window.title || !front);
    now.iter().find(changed).filter(|_| waited >= TO_REUSE).map(|window| (window.clone(), false))
}

impl Task for Start {
    fn check(&self) -> Result<()> {
        if self.app.trim().is_empty() { Err(invalid("app is empty.")) } else { Ok(()) }
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        self.check_target(call)?;
        // As it would be typed, so it shows which words belong together.
        let written =
            |word: &String| if word.is_empty() || word.contains(char::is_whitespace) { format!("'{word}'") } else { word.clone() };
        let what = std::iter::once(&self.app).chain(&self.args).map(written).collect::<Vec<_>>().join(" ");
        let folder = self.cwd.as_ref().map(|folder| folder.display().to_string());
        Ok(Subject { what, folder, effect: self.effect(), ..Subject::default() })
    }
    fn run(self, call: &Call) -> Result<Output> {
        self.check_target(call)?;
        let before = call.platform().windows()?.into_iter().map(|window| (window.id, (window.title, window.focused))).collect();
        call.check()?;
        let launch = Launch { app: self.app, args: self.args, cwd: self.cwd };
        let pid = if self.admin {
            let started = starter(call)?(&launch)?;
            // Only the name: arguments and folders can say more than a log should keep.
            let name = launch.app.rsplit(['\\', '/']).next();
            call.hub.log(json!({ "session": call.session.short_id(), "event": "started-as-administrator", "app": name }));
            started
        } else {
            call.platform().launch(&launch)?
        };
        call.wait(TO_START, |time| wait_for_window(call, &before, pid, time))
    }
}

fn wait_for_window(call: &Call, before: &HashMap<WindowId, (String, bool)>, pid: Option<u32>, time: Duration) -> Result<Output> {
    let started = Instant::now();
    loop {
        if let Some((window, new)) = its_window(before, &call.platform().windows()?, pid, started.elapsed()) {
            let how = if new { "Opened" } else { "Opened in a window that was already there" };
            if new && window.focused {
                call.named(window.id);
            } else if new {
                // Windows may leave a new window behind the others.
                call.enter(window.id)?;
            }
            return Ok(Output::text(format!("{how}: {}", look::line(&window))));
        }
        if started.elapsed() >= time {
            let text = format!("Started, but no new window appeared in {} seconds. See desktop_list_windows.", time.as_secs());
            return Ok(Output::text(text));
        }
        call.cancel.sleep(LOOK_AGAIN)?;
    }
}

#[derive(Deserialize, Clone, Copy, PartialEq)]
#[serde(rename_all = "lowercase")]
enum What {
    Get,
    Set,
    Clear,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Clipboard {
    action: What,
    text: Option<String>,
}

impl Task for Clipboard {
    fn check(&self) -> Result<()> {
        if (self.action == What::Set) == self.text.is_some() { Ok(()) } else { Err(invalid("Pass text with set, and only then.")) }
    }
    fn run(self, call: &Call) -> Result<Output> {
        match (self.action, self.text) {
            (What::Get, _) => {
                call.clipboard_is_mine()?;
                Ok(Output::text(call.platform().clipboard_text()?.unwrap_or_else(|| "The clipboard holds no text.".into())))
            }
            (What::Set, Some(text)) => {
                // A menu can paste it too, and nobody sees that. What needs a yes is asked about once it is pasted or confirmed.
                if call.hub.config.mode == Mode::Safe {
                    effect_of_filling_in(call, None, &text)?;
                }
                call.check()?;
                call.platform().set_clipboard_text(&text)?;
                call.clipboard_written();
                Ok(Output::text("The clipboard is filled."))
            }
            _ => {
                call.check()?;
                call.platform().clear_clipboard()?;
                call.clipboard_written();
                Ok(Output::text("The clipboard is empty."))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{rect, window};

    #[test]
    fn a_new_window_wins_and_a_reused_one_needs_time() {
        let front = |mut window: Window| {
            window.focused = true;
            window
        };
        let old = window(1, "notepad.exe", "a.txt", rect(0, 0, 9, 9));
        let before = HashMap::from([(WindowId(1), ("a.txt".to_owned(), true))]);
        let found = |now: &[Window], pid, waited| its_window(&before, now, pid, waited).map(|(window, new)| (window.id.0, new));
        let (at_once, later) = (Duration::ZERO, TO_REUSE);

        assert_eq!(found(&[front(old.clone())], Some(5), later), None, "nothing changed");
        let other = window(2, "x.exe", "x", rect(0, 0, 9, 9));
        let own = window(5, "y.exe", "y", rect(0, 0, 9, 9));
        assert_eq!(found(&[other.clone(), own, old.clone()], Some(5), at_once), Some((5, true)));
        assert_eq!(found(&[other, old], Some(5), at_once), Some((2, true)), "many programs hand over to another process");
        let tab = front(window(1, "notepad.exe", "b.txt", rect(0, 0, 9, 9)));
        assert_eq!(found(std::slice::from_ref(&tab), Some(5), at_once), None);
        assert_eq!(found(&[tab], Some(5), later), Some((1, false)));
    }
}
