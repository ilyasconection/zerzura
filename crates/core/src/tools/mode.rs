//! Brings up the window in which the user chooses the mode. Which one it becomes is not for the assistant to say: the
//! tool takes no arguments, and the server is off for as long as the window is open. See [`crate::install::change_mode`].

use std::fs;
use std::path::Path;
use std::time::Duration;

use serde::Deserialize;
use serde_json::json;

use super::{Access, Call, Group, Output, Task, Tool};
use crate::{Error, ErrorKind, Result, lock};

/// Each time, the server ends for everybody.
const PAUSE: Duration = Duration::from_secs(60);
/// Was written when the window was opened last. A file, because the server is another one afterwards.
const OPENED: &str = "mode-window";

pub fn group() -> Group {
    Group {
        advice: "",
        tools: vec![
            Tool::new::<Choose>(
                "zerzura_mode",
                "Open the window in which the user chooses Safe or Bypass. Only when the user asks to change the mode.",
                json!({}),
                &[],
            )
            .changes_nothing()
            .not_in_batch(),
        ],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choose {}

/// How much longer to wait. A time that is still to come means that the clock was set back.
fn left(opened: &Path) -> Option<Duration> {
    let since = fs::metadata(opened).ok()?.modified().ok()?.elapsed().ok()?;
    PAUSE.checked_sub(since).filter(|left| !left.is_zero())
}

impl Task for Choose {
    fn access(&self) -> Access {
        Access::Free
    }

    fn run(self, call: &Call) -> Result<Output> {
        let hub = call.hub;
        let mode = hub.config.mode;
        // Held until it is open, so two calls at once do not open two.
        let window = lock(&hub.mode_window);
        let Some(open) = &*window else {
            let text = "This server is not an installed Zerzura, so its mode cannot be chosen from here. No window was opened.";
            return Err(Error::new(ErrorKind::Unsupported, text));
        };
        let opened = hub.config.data_dir.join(OPENED);
        if let Some(left) = left(&opened) {
            let text = format!(
                "The window was opened less than a minute ago, so it was not opened again. The mode is {mode:?} now. \
                 Ask the user whether that is what they want. If not, this works again in {} s.",
                left.as_secs() + 1
            );
            return Err(Error::new(ErrorKind::Denied, text));
        }
        // First, because without it nothing would keep the window from coming back again and again.
        let result = fs::write(&opened, "")
            .map_err(|e| Error::new(ErrorKind::Failed, format!("Could not write {}: {e}. No window was opened.", opened.display())))
            .and_then(|()| open().inspect_err(|_| drop(fs::remove_file(&opened))));
        let problem = result.as_ref().err().map(|e| &e.message);
        hub.log(json!({ "session": call.session.short_id(), "event": "mode-window", "mode": format!("{mode:?}").to_lowercase(), "problem": problem }));
        result.map(|()| {
            Output::text(format!(
                "A window opens on the user's screen to choose between Safe and Bypass. The mode is {mode:?} now. \
                 Only the user can answer, and you cannot reach that window. This server is off until then, so the connection ends and \
                 comes back afterwards. Do not call this again. Tell the user to choose there, and use no tool of this server until \
                 they say that they did."
            ))
        })
    }
}
