//! Tools that record a window as a video. The recording goes on between the calls, and so does the stop button.

use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use super::files::{ask_to_leave, find, open, still_away};
use super::{Access, Call, Group, Output, Ready, Subject, Task, Tool, invalid};
use crate::files::{Place, check_new_name, show};
use crate::mode::Effect;
use crate::platform::{Window, WindowId};
use crate::record::{Ended, LONGEST, Order, QUIET, Saved, Stage, Why, left_behind};
use crate::strings::plain;
use crate::{Error, ErrorKind, Result};

const FOLDER: &str = r"Videos\Zerzura";
const LONGEST_NAME: usize = 100;
/// Of a window's title in the name of the file.
const LONGEST_TITLE: usize = 60;
const MOST_LEFT_BEHIND: usize = 5;

pub fn group() -> Group {
    let text = json!({ "type": "string" });
    Group {
        advice: "Videos: record_start films one window, also while others cover it, until record_stop.",
        tools: vec![
            Tool::new::<Start>(
                "record_start",
                "Record one window as an mp4 without sound, 30 minutes at most. The pointer is left out: where it was and what was clicked goes \
into a .json beside the video, for editing.",
                json!({
                    "window_id": { "type": "integer" },
                    "app": text,
                    "name": text,
                    "folder": text,
                    "cursor": { "type": "boolean", "description": "Also draw the pointer" },
                }),
                &[],
            )
            .changes_nothing()
            .not_in_batch(),
            Tool::new::<Stop>("record_stop", "End your recording, and tell where it is.", json!({}), &[]).changes_nothing(),
        ],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    window_id: Option<u64>,
    app: Option<String>,
    name: Option<String>,
    folder: Option<String>,
    #[serde(default)]
    cursor: bool,
}

/// What the user has to allow.
struct Wish {
    window: WindowId,
    pid: u32,
    folder: String,
}

fn details(call: &Call, window: WindowId) -> Result<Window> {
    call.details(window)?
        .ok_or_else(|| Error::new(ErrorKind::NotFound, format!("Window {} is not open anymore. Nothing was recorded.", window.0)))
}

impl Ready for Wish {
    fn access(&self) -> Access {
        Access::Look
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        let window = details(call, self.window)?;
        same_program(&window, self.pid)?;
        // The title can be empty, or anything that a web page wants it to be.
        let what = [window.app, window.title].into_iter().filter(|part| !part.trim().is_empty()).collect::<Vec<_>>().join(": ");
        Ok(Subject { what, folder: Some(self.folder.clone()), effect: Some(Effect::Record), ..Subject::default() })
    }
    /// The title changes by itself, as with every new song or mail. The rest is part of the wish, and was looked at again.
    fn is_same(&self, _before: &Subject, _now: &Subject) -> bool {
        true
    }
    fn run(self: Box<Self>, _call: &Call) -> Result<Output> {
        Ok(Output::default())
    }
}

impl Start {
    fn place(&self) -> Result<Place> {
        Place::parse(self.folder.as_deref().unwrap_or(FOLDER))
    }
}

/// Without the ending, which is added anyway.
fn plain_name(name: &str) -> Result<&str> {
    let ending = name.len().checked_sub(4).filter(|at| name.get(*at..).is_some_and(|ending| ending.eq_ignore_ascii_case(".mp4")));
    let name = ending.map_or(name, |at| name[..at].trim_end());
    if name.chars().count() > LONGEST_NAME {
        return Err(invalid(format!("name must be at most {LONGEST_NAME} characters long.")));
    }
    check_new_name(name).map_err(|e| Error::new(e.kind, e.message.replacen("rename", "name", 1)))?;
    Ok(name)
}

/// The number of a window that was closed can come back for another one.
fn same_program(window: &Window, pid: u32) -> Result<()> {
    if window.pid == pid {
        return Ok(());
    }
    let text = "Another program is behind this window number by now. Nothing was recorded. List the windows again.";
    Err(Error::new(ErrorKind::Stale, text))
}

/// How long a recording goes on without a call, when the settings say how long a session may be idle.
fn quiet_limit(idle: Duration) -> Duration {
    idle.min(QUIET)
}

/// `Calculator 2026-01-31 09.05`
fn usual_name(window: &Window, [year, month, day, hour, minute, _]: [u16; 6]) -> String {
    let time = format!("{year:04}-{month:02}-{day:02} {hour:02}.{minute:02}");
    let title: String = plain(&window.title).chars().map(|c| if r#"\/:*?"<>|"#.contains(c) { ' ' } else { c }).collect();
    let title: String = title.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(LONGEST_TITLE).collect();
    let app = window.app.trim_end_matches(".exe");
    [title.trim(), app, "Window"]
        .into_iter()
        .map(|start| format!("{start} {time}"))
        .find(|name| !name.starts_with(' ') && check_new_name(name).is_ok())
        .unwrap_or(time)
}

impl Task for Start {
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        if self.window_id.is_none() && self.app.is_none() {
            return Err(invalid("Say which window: window_id or app."));
        }
        self.name.as_deref().map(plain_name).transpose()?;
        self.place().map(drop)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let id = call.window(self.window_id, self.app.as_deref())?;
        let window = details(call, id)?;
        if window.elevated {
            let text = "This app runs as administrator, so it is not recorded. Nothing was done. Ask the user to record it.";
            return Err(Error::new(ErrorKind::Denied, text));
        }
        if window.minimized {
            let text = "This window is minimized, so there is nothing to record. Nothing was done. Restore it with desktop_window first.";
            return Err(Error::new(ErrorKind::Unsupported, text));
        }
        let place = call.hub.films.reserve(&call.session.id)?;
        let places = [self.place()?];
        let away = ask_to_leave(call, &places)?;
        let folder = find(call, &places)?.remove(0);
        open(call)?.folder(&folder, false)?;
        call.allowed(&Wish { window: id, pid: window.pid, folder: show(&folder) }, None)?;

        // Minutes may have passed.
        still_away(call, &places, &away)?;
        let pid = window.pid;
        let window = details(call, id)?;
        same_program(&window, pid)?;
        let screen = call.screen_with(Some(window.bounds.center()))?;
        call.check()?;
        open(call)?.folder(&folder, true)?;
        let left = left_behind(&folder);
        let name = match &self.name {
            Some(name) => plain_name(name)?.to_owned(),
            None => usual_name(&window, call.platform().local_time()),
        };
        let session = call.hub.session(&call.session.id).ok_or_else(Error::stopped)?;
        let stage = Stage {
            platform: call.hub.platform.clone(),
            log: call.hub.log.clone(),
            session,
            button: call.hub.light.keep(&call.session.id),
            idle: quiet_limit(call.hub.config.idle),
            longest: LONGEST,
        };
        let order = Order { window: id, folder, name, cursor: self.cursor, scale: screen.scale };
        let started = place.start(stage, order, call.cancel)?;

        let mut lines = vec![format!(
            "Recording window {} at {}x{} to {}\nIt goes on until record_stop, until the window is closed, or for {} minutes. Without any call \
from you it ends after {} seconds.",
            id.0,
            started.size.0,
            started.size.1,
            show(&started.video),
            LONGEST.as_secs() / 60,
            quiet_limit(call.hub.config.idle).as_secs()
        )];
        if !left.is_empty() {
            let more = if left.len() > MOST_LEFT_BEHIND { ", …" } else { "" };
            let named = left.iter().take(MOST_LEFT_BEHIND).cloned().collect::<Vec<_>>().join(", ");
            lines.push(format!(
                "Tell the user: {} earlier recordings in this folder were cut off and cannot be played: {named}{more}. They were left as they are.",
                left.len()
            ));
        }
        Ok(Output::text(lines.join("\n")))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Stop {}

impl Task for Stop {
    /// Also works when the stop button is gone.
    fn access(&self) -> Access {
        Access::Free
    }
    fn run(self, call: &Call) -> Result<Output> {
        let ended = call.hub.films.stop(&call.session.id, call.cancel)?;
        let reason = reason(&ended);
        match &ended.saved {
            Ok(saved) => Ok(Output::text(reason + &report(saved))),
            Err(error) => Err(Error::new(error.kind, format!("{reason}{}", error.message))),
        }
    }
}

/// Empty when the recording went on until it was asked to end.
fn reason(ended: &Ended) -> String {
    let why = match &ended.why {
        Why::Asked => return String::new(),
        Why::Stopped => "the user pressed stop",
        Why::Cancelled => "the call that started it was cancelled",
        Why::Leaving => "Zerzura is ending",
        Why::WindowClosed => "the window was closed",
        Why::NoButton => "the stop button was no longer on the screen",
        Why::DiskFull => "less than 1 GB is left on that disk",
        Why::TooLong => "30 minutes were over",
        Why::Quiet => "this session was quiet for too long",
        // What went wrong is told only once.
        Why::Failed(error) if ended.saved.as_ref().is_err_and(|e| e == error) => return "The recording failed. ".into(),
        Why::Failed(error) => return format!("The recording ended early: {}\n", error.message),
    };
    format!("The recording had already ended, because {why}.\n")
}

fn report(saved: &Saved) -> String {
    let (seconds, (width, height)) = (saved.length().as_secs_f64(), saved.size);
    let mut lines = vec![format!("Saved {seconds:.1} seconds, {width}x{height}: {}", show(&saved.video))];
    lines.push(match &saved.data {
        Some(data) => format!("Pointer, clicks and window changes: {}", show(data)),
        None => "The file with the pointer and the clicks could not be saved.".into(),
    });
    if !saved.skipped.is_zero() {
        let missing = saved.skipped.as_secs_f64();
        lines.push(format!("{missing:.1} seconds are missing, because the computer slept or could not keep up."));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{rect, window};

    #[test]
    fn a_file_is_called_after_its_window_and_the_time() {
        let name = |title: &str, app: &str| usual_name(&window(1, app, title, rect(0, 0, 9, 9)), [2026, 1, 31, 9, 5, 59]);
        assert_eq!(name("Calculator", "calc.exe"), "Calculator 2026-01-31 09.05");
        assert_eq!(name("a\\b/c: \"d\" <e>|f?*\u{202e}\t", "x.exe"), "a b c d e f 2026-01-31 09.05");
        assert_eq!(name("", "calc.exe"), "calc 2026-01-31 09.05");
        assert_eq!(name(" : ", ""), "Window 2026-01-31 09.05");
        assert_eq!(name("..", "x"), ".. 2026-01-31 09.05");
        assert_eq!(name(&"é".repeat(300), "x").chars().count(), LONGEST_TITLE + 17);
    }

    #[test]
    fn a_recording_does_not_wait_as_long_as_a_session_for_the_next_call() {
        let minutes = |count: u64| Duration::from_secs(count * 60);
        assert_eq!((quiet_limit(minutes(30)), quiet_limit(minutes(4))), (minutes(10), minutes(4)));
    }

    #[test]
    fn a_name_has_no_folder_in_it() {
        for wrong in ["", "a\\b", "../a", "a:b", "con", "a.", "   .mp4", ".MP4", "con.mp4", &"a".repeat(101)] {
            let message = plain_name(wrong).unwrap_err().message;
            assert!(message.starts_with("name must be"), "{message}");
        }
        assert_eq!(plain_name("Lesson 1 .Mp4"), Ok("Lesson 1"));
        assert_eq!((plain_name("é.é4"), plain_name("a.mp3")), (Ok("é.é4"), Ok("a.mp3")));
    }
}
