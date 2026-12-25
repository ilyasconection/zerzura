//! Reads text as a whole, without the clipboard and without a key.

use serde::Deserialize;
use serde_json::json;

use super::{Access, Call, Group, Output, Task, Tool, invalid, look};
use crate::Result;
use crate::mode::takes_text;
use crate::platform::{Element, Rect, Role, Root, Scope, Writing};
use crate::strings::is_unseen;

const USUAL: usize = 20_000;
const MOST: usize = 100_000;
/// Longer than what anybody reads in a window. What is left out is counted up to here.
const LONGEST: usize = 2_000_000;

pub fn group() -> Group {
    let number = json!({ "type": "integer" });
    Group {
        advice: "",
        tools: vec![
            Tool::new::<Text>(
                "desktop_text",
                "Read the whole text of the page or document in a window (default: the one in front), or of one element such as a long field. \
Leaves the clipboard alone.",
                json!({
                    "window_id": number,
                    "app": { "type": "string" },
                    "ref_id": { "type": "string" },
                    "max_chars": { "type": "integer", "default": USUAL },
                    "from": { "type": "integer", "description": "Where to go on, such as 20000" },
                }),
                &[],
            )
            .only_looks(),
        ],
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Text {
    window_id: Option<u64>,
    app: Option<String>,
    ref_id: Option<String>,
    max_chars: Option<usize>,
    #[serde(default)]
    from: usize,
}

/// Lines stay lines and the columns of a table stay apart. What nobody can see is left out.
fn readable(text: &str) -> String {
    let ends_line = |c: char| matches!(c, '\n' | '\r' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}');
    let text = text.replace("\r\n", "\n");
    let lines = text.split(ends_line).map(|line| {
        // Stands for a picture or a button in the middle of the text.
        let seen = line.chars().filter(|c| !is_unseen(*c) && *c != '\u{fffc}');
        let line: String = seen.map(|c| if c.is_whitespace() && c != '\t' { ' ' } else { c }).collect();
        line.trim_end().to_owned()
    });
    lines.collect::<Vec<_>>().join("\n").trim_matches('\n').to_owned()
}

/// What the elements say, one per line. Labels of buttons and the like are left out.
fn written(elements: &[Element]) -> String {
    let mut lines = Vec::new();
    let mut around: Option<(&str, Rect)> = None;
    for element in elements {
        let (name, value) = (element.name.as_str(), element.value.as_str());
        let content = match element.role {
            Role::TextField | Role::ComboBox | Role::Spinner => value,
            Role::Cell if !value.trim().is_empty() => value,
            Role::Text | Role::Link | Role::Option | Role::TreeItem | Role::Row | Role::Cell | Role::Header => name,
            _ => continue,
        };
        // Many apps tell a text twice: as the name of an entry, and again as the text in it.
        let is_told = |(text, place): (&str, Rect)| place.contains(element.bounds.center()) && text.contains(content.trim());
        if content.trim().is_empty() || around.is_some_and(is_told) {
            continue;
        }
        lines.push(content);
        if element.role != Role::Text {
            around = Some((content, element.bounds));
        }
    }
    lines.join("\n")
}

fn in_elements(call: &Call, root: Root) -> Result<Writing> {
    let mut text = String::new();
    look::read(call, root, Scope::Everything, |all| {
        text = written(all);
        // Of a button or a picture, the name is all there is.
        let is_label = |element: &&Element| matches!(root, Root::Element(_)) && !takes_text(element);
        if let Some(only) = all.first().filter(|_| text.is_empty()).filter(is_label) {
            text = only.name.clone();
        }
        Vec::new()
    })?;
    // A secret can be parted by the elements.
    Ok(Writing { text: call.hub.platform.hide(text), is_cut: false })
}

/// This part of the text, and how to get the rest.
fn part(whole: &Writing, from: usize, most: usize) -> String {
    let total = whole.text.chars().count();
    if total == 0 {
        return "No text was found. desktop_read finds writing that is only drawn.".into();
    }
    if from >= total {
        return format!("The text has only {total} characters.");
    }
    let mut shown: String = whole.text.chars().skip(from).take(most).collect();
    let left = total.saturating_sub(from + most);
    if left > 0 {
        let least = if whole.is_cut { "at least " } else { "" };
        shown += &format!("\n\nNot shown: {least}{left} more characters. Go on with from: {}.", from + most);
    } else if whole.is_cut {
        shown += "\n\nThe text goes on, but it is too long to read the rest like this. Scroll to it and use desktop_find.";
    }
    shown
}

impl Task for Text {
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        if self.ref_id.is_some() && (self.window_id.is_some() || self.app.is_some()) {
            return Err(invalid("Pass ref_id, or window_id or app, but not both."));
        }
        if self.max_chars.is_some_and(|most| !(1..=MOST).contains(&most)) {
            return Err(invalid(format!("max_chars must be 1 to {MOST}.")));
        }
        Ok(())
    }
    fn run(self, call: &Call) -> Result<Output> {
        let (window, root) = match &self.ref_id {
            Some(reference) => {
                let (window, element) = call.session.element(reference)?;
                (window, Root::Element(element.id))
            }
            None => {
                let window = call.window(self.window_id, self.app.as_deref())?;
                (window, Root::Window(window))
            }
        };
        let whole = match call.platform().text(root, LONGEST)? {
            Some(whole) if !whole.text.trim().is_empty() => whole,
            _ => {
                call.cancel.check()?;
                in_elements(call, root)?
            }
        };
        // What was left out can have parted a secret.
        let whole = Writing { text: call.hub.platform.hide(readable(&whole.text)), ..whole };
        let part = part(&whole, self.from, self.max_chars.unwrap_or(USUAL));
        Ok(Output::text(format!("{}\n{part}", look::heading(call, window)?)))
    }
}
