//! Tools for talking to the user.

use std::time::Duration;

use serde::Deserialize;
use serde::de::IgnoredAny;
use serde_json::json;

use super::{Access, Call, Group, Output, Task, Tool, invalid};
use crate::presence::{Answer, Question};
use crate::strings::plain;
use crate::{ErrorKind, Result, lock};

pub fn group() -> Group {
    Group {
        advice: "ask_user shows a question on the user's screen. Leave captchas, fingerprints and the Windows password to the user: ask with ask_user, \
then go on.\n\
Before you work on the desktop, call desktop_start and say what you are about to do. Call desktop_release when your work on the desktop \
is done, so the user knows that the computer is free again.\n\
IN_USE means that the user is using the computer and the step was not done. Do other work that needs no screen, and try again later. Never \
repeat a step in a hurry because of it.",
        tools: vec![
            Tool::new::<Ask>(
                "ask_user",
                "Show the user a question in a small window on their screen and wait for the answer. Use it for a real decision, or when the user has \
to do something themselves. Besides the choices, the user can always type another answer. A closed window or a timeout is not a yes.",
                json!({
                    "question": { "type": "string", "minLength": 1, "maxLength": 600 },
                    "choices": {
                        "type": "array",
                        "items": { "type": "string", "minLength": 1, "maxLength": 40 },
                        "minItems": 2,
                        "maxItems": 4,
                        "description": "Buttons to show. Default: yes and no.",
                    },
                    "read_aloud": { "type": "boolean", "description": "Read the question aloud when a matching voice is installed." },
                    "timeout_seconds": { "type": "integer", "minimum": 15, "maximum": 900, "default": 300 },
                }),
                &["question"],
            )
            .changes_nothing()
            .not_in_batch(),
            Tool::new::<Start>(
                "desktop_start",
                "Say that you are about to use the screen, and what for. When the user is using the computer, a small window asks them first. \
Tells whether you may go on.",
                json!({
                    "task": { "type": "string", "minLength": 1, "maxLength": MOST_FOR_A_TASK, "description": "A few words, such as: enter the invoices" },
                }),
                &["task"],
            )
            .changes_nothing()
            .not_in_batch(),
            Tool::new::<Release>("desktop_release", "Tell the user that you are done with the desktop.", json!({}), &[])
                .changes_nothing()
                .not_in_batch(),
        ],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Ask {
    question: String,
    choices: Option<Vec<String>>,
    /// Older instructions still pass it. Typing an answer is always possible now.
    #[serde(default, rename = "allow_text")]
    _allow_text: IgnoredAny,
    #[serde(default)]
    read_aloud: bool,
    timeout_seconds: Option<u64>,
}

/// More would not fit on a small screen, together with the choices.
const MOST_LINES: usize = 12;

fn fits(text: &str, most: usize) -> bool {
    !plain(text).trim().is_empty() && text.chars().count() <= most
}

impl Task for Ask {
    fn access(&self) -> Access {
        Access::Free
    }
    fn check(&self) -> Result<()> {
        if !fits(&self.question, 600) {
            return Err(invalid("question must be 1 to 600 characters."));
        }
        if plain(self.question.trim()).lines().count() > MOST_LINES {
            return Err(invalid(format!("question must be {MOST_LINES} lines at most.")));
        }
        if let Some(choices) = &self.choices {
            if !(2..=4).contains(&choices.len()) {
                return Err(invalid("choices must hold 2 to 4 items."));
            }
            if !choices.iter().all(|choice| fits(choice, 40)) {
                return Err(invalid("each choice must be 1 to 40 characters."));
            }
        }
        if self.timeout_seconds.is_some_and(|seconds| !(15..=900).contains(&seconds)) {
            return Err(invalid("timeout_seconds must be 15 to 900."));
        }
        Ok(())
    }
    fn run(self, call: &Call) -> Result<Output> {
        let strings = call.hub.strings;
        let one_line = |choice: String| plain(&choice).split_whitespace().collect::<Vec<_>>().join(" ");
        let choices = self.choices.map(|choices| choices.into_iter().map(one_line).collect());
        let question = Question {
            text: plain(self.question.trim()),
            choices: choices.unwrap_or_else(|| vec![strings.yes.into(), strings.no.into()]),
            allow_text: true,
            read_aloud: self.read_aloud,
            timeout: Duration::from_secs(self.timeout_seconds.unwrap_or(300)),
        };
        Ok(Output::text(match call.hub.ask(&question, call.cancel) {
            Ok(Answer::Choice { choice, text: None }) => format!("The user chose: \"{choice}\""),
            Ok(Answer::Choice { choice, text: Some(text) }) => format!("The user chose: \"{choice}\", and wrote: \"{text}\""),
            Ok(Answer::Text(text)) => format!("The user wrote: \"{text}\""),
            Ok(Answer::Closed) => "The user closed the window without answering. Do not go ahead with what you asked about.".into(),
            Ok(Answer::TimedOut) => "No answer in time. Do not go ahead with what you asked about.".into(),
            Err(e) if e.kind == ErrorKind::Stopped => return Err(e),
            Err(e) => return Ok(Output::error(format!("The question could not be shown: {} Ask in the chat instead.", e.message))),
        }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    task: String,
}

const MOST_FOR_A_TASK: usize = 80;

impl Task for Start {
    /// From now on the session counts as using the screen, but it needs no turn yet.
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        if !fits(self.task.trim(), MOST_FOR_A_TASK) || plain(self.task.trim()).lines().count() > 1 {
            return Err(invalid(format!("task must be 1 to {MOST_FOR_A_TASK} characters in one line.")));
        }
        Ok(())
    }
    fn run(self, call: &Call) -> Result<Output> {
        lock(&call.session.permission).begin(self.task);
        call.pass()?;
        Ok(Output::text("You may use the screen. Call desktop_release when you are done."))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Release {}

impl Task for Release {
    fn access(&self) -> Access {
        Access::Free
    }
    fn run(self, call: &Call) -> Result<Output> {
        lock(&call.session.permission).end();
        call.session.set_window(None);
        call.hub.forget_refs(call.session);
        call.hub.light.release(&call.session.id);
        Ok(Output::text("The user sees that the desktop is free."))
    }
}
