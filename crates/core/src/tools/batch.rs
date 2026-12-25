//! Several steps in one call, without another session in between.

use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Map, Value, json};

use super::{Access, Call, Group, Output, Part, Task, Tool, invalid};
use crate::{ErrorKind, Result};

pub const NAME: &str = "desktop_batch";
const MOST_STEPS: usize = 50;
/// For all waiting in one batch together, because no other session gets the screen meanwhile.
pub(super) const MOST_WAITING: Duration = Duration::from_secs(300);

pub fn group() -> Group {
    Group {
        advice: "When you know the next steps, send them in one desktop_batch: it is faster, and no other session gets in between. \
Add then to see the result in the same call.",
        tools: vec![
            Tool::new::<Batch>(
                NAME,
                "Do several steps in a row. Stops at the first that fails, unless keep_going.",
                json!({
                    "steps": { "type": "array", "items": { "type": "object" }, "description": "[{tool: \"desktop_click\", ref_id: \"@s1:e4\"}, …]" },
                    "keep_going": { "type": "boolean" },
                }),
                &["steps"],
            )
            .not_in_batch(),
        ],
    }
}

#[derive(Deserialize)]
struct Item {
    tool: String,
    #[serde(flatten)]
    args: Map<String, Value>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    steps: Vec<Item>,
    #[serde(default)]
    keep_going: bool,
}

impl Task for Batch {
    fn check(&self) -> Result<()> {
        if self.steps.is_empty() || self.steps.len() > MOST_STEPS {
            return Err(invalid(format!("steps must hold 1 to {MOST_STEPS} steps.")));
        }
        Ok(())
    }

    fn run(self, call: &Call) -> Result<Output> {
        // A mistake in the last step is found before the first one is done.
        let mut steps = Vec::new();
        for (number, item) in (1..).zip(self.steps) {
            let tool = call.hub.tool(&item.tool);
            let step = tool.ok_or_else(|| invalid(format!("Unknown tool {}.", item.tool))).and_then(|tool| tool.prepare(item.args.into()));
            match (tool, step) {
                (Some(tool), Ok(step)) if step.in_batch && step.access() != Access::Free => steps.push((tool.name, step)),
                (_, Err(e)) => return Err(invalid(format!("Step {number}: {} No step was done.", e.message))),
                _ => return Err(invalid(format!("Step {number}: {} does not work in a batch. No step was done.", item.tool))),
            }
        }
        call.limit_waiting(MOST_WAITING);
        Ok(run(call, steps, self.keep_going, |step| {
            if step.access() == Access::Act {
                call.next_step()?;
            }
            step.run(call)
        }))
    }
}

/// Does the steps one after the other, each with the name of its tool.
pub(super) fn run<S>(call: &Call, steps: Vec<(&'static str, S)>, keep_going: bool, mut perform: impl FnMut(S) -> Result<Output>) -> Output {
    let mut output = Output::default();
    let count = steps.len();
    for (number, (name, step)) in (1..).zip(steps) {
        let started = Instant::now();
        let result = perform(step);
        let problem = result.as_ref().err().map(|e| e.kind);
        let done = result.unwrap_or_else(|e| Output::error(e.to_string()));
        call.hub.log_call(call.session, name, !done.is_error, problem, started, true);
        for part in done.parts {
            output.parts.push(match part {
                Part::Text(text) => Part::Text(format!("{number} {name}: {text}")),
                other => other,
            });
        }
        output.is_error |= done.is_error;
        // A stop and a no from the user end everything, and so does a user who is at work.
        let ends = matches!(problem, Some(ErrorKind::Stopped | ErrorKind::Denied | ErrorKind::InUse)) || call.cancel.is_cancelled();
        if done.is_error && (!keep_going || ends) {
            if number < count {
                output.parts.push(Part::Text(format!("Not done: {} more.", count - number)));
            }
            break;
        }
    }
    output
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use super::*;
    use crate::config::{Config, Token};
    use crate::fake::Fake;
    use crate::mode::Mode;
    use crate::presence::Pretend;
    use crate::session::Hub;
    use crate::{Cancel, tools};

    #[test]
    fn all_waiting_in_a_batch_together_is_limited() {
        let config = Config {
            settings: Default::default(),
            host: String::new(),
            port: 0,
            language: "en".into(),
            token: Token::new(&"x".repeat(40)).unwrap(),
            token_file: Default::default(),
            log_file: None,
            data_dir: Path::new("/nowhere").into(),
            own_files: Vec::new(),
            source: None,
            hold: Duration::ZERO,
            idle: Duration::ZERO,
            in_use: Duration::ZERO,
            in_use_wait: Duration::ZERO,
            silence: Duration::ZERO,
            show_in_remote: "auto".into(),
            mode: Mode::Bypass,
        };
        let hub = Hub::new(config, Arc::new(Fake::default()), Arc::new(Pretend::default()), tools::all());
        let (session, cancel) = (hub.open().unwrap(), Cancel::new());
        let call = Call::new(&hub, &session, &cancel);
        let hour = Duration::from_secs(3600);
        assert_eq!(call.wait(hour, |time| time), hour, "a single wait does not keep others from the screen");

        let steps: Vec<Item> = serde_json::from_value(json!([{ "tool": "desktop_list_windows" }])).unwrap();
        let _ = Batch { steps, keep_going: false }.run(&call).unwrap();
        assert!((Duration::from_secs(299)..=MOST_WAITING).contains(&call.wait(hour, |time| time)));

        call.limit_waiting(Duration::from_millis(80));
        call.wait(hour, |time| std::thread::sleep(time / 2));
        assert!(call.wait(hour, |time| time) <= Duration::from_millis(40));
        call.wait(hour, std::thread::sleep);
        assert_eq!(call.wait(hour, |time| time), Duration::ZERO);

        let step = hub.tool("desktop_wait").unwrap().prepare(json!({ "text": "never" })).unwrap();
        let _busy = hub.light.work(&session.id, &cancel).unwrap();
        let error = step.run(&call).unwrap_err();
        assert!(error.kind == ErrorKind::Timeout || error.kind == ErrorKind::NotFound, "{error}");
    }
}
