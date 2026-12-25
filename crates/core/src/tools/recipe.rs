//! Steps that are kept and done again. Every step goes the same way as a single call: the same questions in safe
//! mode, the same turn, the same stop button.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

use super::look::{self, LOOK_AGAIN, TO_APPEAR};
use super::{Access, Call, Group, Output, Part, Task, Tool, batch, invalid};
use crate::find::{Query, matching};
use crate::hand::Combo;
use crate::platform::{Element, Key, Root, Scope, Window, WindowId};
use crate::recipe::{Expect, Recipe, Shelf, Step, Target, filled};
use crate::session::Hub;
use crate::strings::plain;
use crate::{Error, ErrorKind, Result};

/// How long what a step should lead to may take.
const TO_HAPPEN: Duration = Duration::from_secs(10);
/// Elements that are named when a recipe stops.
const MOST_SHOWN: usize = 20;

pub fn group() -> Group {
    let text = json!({ "type": "string" });
    Group {
        advice: "Recipes: when you did something that will come up again, keep it with recipe_save, and look at recipe_list before starting \
something that others may have done. When a recipe stops, nothing was guessed: go on yourself from the step it names.",
        tools: vec![
            Tool::new::<Save>(
                "recipe_save",
                "Keep steps to do again. Like desktop_batch, but with target instead of ref_id, and expect: {text, name or title} for what must \
appear after a step. Write {file} where a text differs each time, and say in inputs what file is. No passwords: use fill_secret.",
                json!({
                    "name": { "type": "string", "description": "Letters, digits and -" },
                    "about": text,
                    "app": { "type": "string", "description": "Program of the window, such as editor.exe, or its title" },
                    "steps": {
                        "type": "array",
                        "items": { "type": "object" },
                        "description": "[{tool: \"desktop_click\", target: {role, name, native_id}, expect: {title: \"Print\"}}, …]",
                    },
                    "inputs": { "type": "object", "description": "{file: \"Full path of the invoice\"}" },
                    "replace": { "type": "boolean" },
                }),
                &["name", "about", "app", "steps"],
            )
            .changes_nothing()
            .not_in_batch(),
            Tool::new::<Run>(
                "recipe_run",
                "Do the steps of a recipe. Stops where the screen is not as expected.",
                json!({ "name": text, "inputs": { "type": "object" } }),
                &["name"],
            )
            .not_in_batch(),
            Tool::new::<List>(
                "recipe_list",
                "List the recipes, or with name show the steps of one.",
                json!({ "app": text, "name": text }),
                &[],
            )
            .only_looks()
            .not_in_batch(),
        ],
    }
}

fn shelf(call: &Call) -> Shelf {
    Shelf::new(&call.hub.config.data_dir).sealed_in(call.hub.given.get().map(|given| given.sealed_recipes.clone()))
}

/// Where the arguments of a tool say what it is for.
enum Aim {
    /// It takes one element.
    Element(Target),
    Ends(Target, Target),
    /// It takes the window.
    Window,
    /// It goes to what has the focus.
    Focus,
    /// It has nothing to do with a window.
    None,
}

fn aim(tool: &Tool, step: &Step) -> Result<Aim> {
    let takes = |key: &str| tool.properties.get(key).is_some();
    let ends = step.ends()?;
    Ok(match (&step.target, ends) {
        (None, Some((from, to))) => Aim::Ends(from, to),
        (Some(target), None) if takes("ref_id") => Aim::Element(target.clone()),
        (Some(_), _) => return Err(invalid(format!("{} takes no target.", step.tool))),
        // These say themselves which window or screen, and a title can be that of a window that is not open yet.
        (None, None) if takes("window_id") && !["app", "screen", "title"].iter().any(|key| step.args.contains_key(*key)) => Aim::Window,
        (None, None) if takes("ref_id") => Aim::Focus,
        _ => Aim::None,
    })
}

/// The call that a step stands for, with these refs and this window in it.
fn prepared(hub: &Hub, step: &Step, refs: &[String], window: Option<WindowId>) -> Result<(&'static str, super::Step)> {
    let tool = hub.tool(&step.tool).ok_or_else(|| invalid(format!("Unknown tool {}.", step.tool)))?;
    let mut args = Value::Object(step.args.clone());
    match refs {
        [only] => args["ref_id"] = only.as_str().into(),
        [from, to] => (args["from"], args["to"]) = (json!({ "ref_id": from }), json!({ "ref_id": to })),
        _ => {}
    }
    if let Some(window) = window {
        args["window_id"] = window.0.into();
    }
    let ready = tool.prepare(args)?;
    if !ready.in_batch || ready.access() == Access::Free {
        return Err(invalid(format!("{} does not work in a recipe.", step.tool)));
    }
    Ok((tool.name, ready))
}

/// Finds what is wrong with a step without doing it.
fn check(hub: &Hub, step: &Step) -> Result<&'static str> {
    let targets = [&step.target].into_iter().flatten().cloned().chain(step.ends()?.into_iter().flat_map(|(from, to)| [from, to]));
    for target in targets {
        query(&target)?;
    }
    let tool = hub.tool(&step.tool).ok_or_else(|| invalid(format!("Unknown tool {}.", step.tool)))?;
    let (refs, window) = match aim(tool, step)? {
        Aim::Element(_) => (1, None),
        Aim::Ends(..) => (2, None),
        Aim::Window => (0, Some(WindowId(1))),
        Aim::Focus | Aim::None => (0, None),
    };
    prepared(hub, step, &vec!["@s1:e1".to_owned(); refs], window).map(|(name, _)| name)
}

fn query(target: &Target) -> Result<Query> {
    Ok(Query {
        role: target.role.as_deref().map(look::role).transpose()?,
        name: target.name.clone(),
        native_id: target.native_id.clone(),
        exact: true,
        ..Query::default()
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    name: String,
    about: String,
    app: String,
    steps: Vec<Step>,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
    #[serde(default)]
    replace: bool,
}

impl Task for Save {
    fn access(&self) -> Access {
        Access::Free
    }
    fn run(self, call: &Call) -> Result<Output> {
        let recipe = Recipe { about: self.about, app: self.app, inputs: self.inputs, steps: self.steps };
        let wrong = |e: Error| Error::new(e.kind, format!("{} Nothing was saved.", e.message));
        recipe.check().map_err(wrong)?;
        for (number, step) in (1..).zip(&recipe.steps) {
            // An input can be any text, or have to be a path.
            let tries = ["a", r"C:\a"].map(|sample| filled(step, &mut |_| sample.into()).and_then(|step| check(call.hub, &step)));
            if let [Err(e), Err(_)] = tries {
                return Err(wrong(invalid(format!("Step {number}: {}", e.message))));
            }
        }
        let replaced = shelf(call).save(&self.name, &recipe, self.replace)?;
        Ok(Output::text(if replaced { "Saved in place of the old one." } else { "Saved." }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    app: Option<String>,
    name: Option<String>,
}

fn describe(name: &str, recipe: &Recipe) -> String {
    let needs = if recipe.inputs.is_empty() { String::new() } else { format!(" Needs {}.", recipe.needs()) };
    let about = recipe.about.trim().trim_end_matches('.');
    let text = format!("{name} ({}): {about}.{needs}", recipe.app.trim());
    plain(&text).replace('\n', " ")
}

impl Task for List {
    fn access(&self) -> Access {
        Access::Free
    }
    fn run(self, call: &Call) -> Result<Output> {
        let shelf = shelf(call);
        if let Some(name) = &self.name {
            let recipe = shelf.load(name)?;
            let steps = (1..).zip(&recipe.steps).map(|(number, step)| format!("\n{number} {}", plain(&json!(step).to_string())));
            return Ok(Output::text(describe(&name.trim().to_lowercase(), &recipe) + &steps.collect::<String>()));
        }
        let short = |app: &str| app.trim().to_lowercase().trim_end_matches(".exe").to_owned();
        let wanted = self.app.as_deref().map(short);
        let mut lines = Vec::new();
        for name in shelf.names()? {
            match shelf.load(&name) {
                Ok(recipe) if wanted.as_ref().is_none_or(|wanted| short(&recipe.app).contains(wanted)) => {
                    lines.push(describe(&name, &recipe))
                }
                Ok(_) => {}
                Err(e) => lines.push(format!("{name}: {}", e.message)),
            }
        }
        Ok(Output::text(if lines.is_empty() { "There is no such recipe.".to_owned() } else { lines.join("\n") }))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Run {
    name: String,
    #[serde(default)]
    inputs: BTreeMap<String, String>,
}

impl Task for Run {
    fn run(self, call: &Call) -> Result<Output> {
        let recipe = shelf(call).load_to_run(&self.name)?;
        // A mistake in the last step is found before the first one is done.
        let mut steps = Vec::new();
        for (number, step) in (1..).zip(recipe.filled(&self.inputs)?) {
            let name = check(call.hub, &step).map_err(|e| invalid(format!("Step {number}: {} No step was done.", e.message)))?;
            steps.push((name, step));
        }
        let app = recipe.app.trim();
        let before = call.platform().windows()?.iter().map(|window| window.id).collect();
        let mut place = Place { call, app, program: None, current: None, before };
        call.limit_waiting(batch::MOST_WAITING);
        Ok(batch::run(call, steps, false, |step| place.perform(step)))
    }
}

/// Where a recipe is working.
struct Place<'a> {
    call: &'a Call<'a>,
    app: &'a str,
    /// The program that turned out to be the app.
    program: Option<String>,
    current: Option<WindowId>,
    /// The windows that were open before the recipe started.
    before: Vec<WindowId>,
}

/// What a look at the screen found, each with its window.
type Matches = Vec<(WindowId, Element)>;

impl Place<'_> {
    fn is_new(&self, window: WindowId) -> bool {
        !self.before.contains(&window)
    }

    fn front(&self) -> Result<Option<WindowId>> {
        Ok(self.call.platform().foreground()?.filter(|window| !self.call.platform().is_own(*window)))
    }

    /// The window of the app: a dialog that came up meanwhile, else the one it has been working in.
    fn window(&mut self) -> Result<WindowId> {
        let windows = self.call.platform().windows()?;
        let of_app: Vec<&Window> = match &self.program {
            Some(program) => windows.iter().filter(|window| window.app == *program).collect(),
            None => {
                let mut fitting = look::of_app(&windows, self.app);
                // The name of a program is no title: a page about it would fit too.
                if self.app.to_lowercase().ends_with(".exe") {
                    fitting.retain(|window| window.app.eq_ignore_ascii_case(self.app));
                }
                fitting
            }
        };
        let belongs = |id: &WindowId| of_app.iter().any(|window| window.id == *id);
        let front = self.front()?.filter(belongs);
        let current = self.current.filter(|id| windows.iter().any(|window| window.id == *id));
        let chosen = front.filter(|id| self.is_new(*id)).or(current).or(front).or(self.call.session.window().filter(belongs));
        let window = match (chosen, &of_app[..]) {
            (Some(window), _) => window,
            (None, [only]) => only.id,
            (None, []) => {
                let message =
                    format!("No window of {:?} is open. This step was not done. Open it, for example with desktop_launch.", self.app);
                return Err(Error::new(ErrorKind::NotFound, message));
            }
            (None, several) => {
                let (count, lines) = (several.len(), look::lines(several));
                let message = format!(
                    "{count} windows match {:?}. This step was not done. Bring the right one to the front first:\n{lines}",
                    self.app
                );
                return Err(Error::new(ErrorKind::Ambiguous, message));
            }
        };
        if self.program.is_none() {
            self.program = windows.iter().find(|other| other.id == window).map(|window| window.app.clone());
        }
        self.current = Some(window);
        Ok(window)
    }

    /// Where to look for something. A window of another program that opened meanwhile, such as one that chooses a
    /// file, only becomes the recipe's when what it looks for is there.
    fn windows(&mut self) -> Result<Vec<WindowId>> {
        let other = self.front()?.filter(|id| self.is_new(*id));
        match (self.window(), other) {
            (Ok(window), Some(other)) if other != window => Ok(vec![window, other]),
            (Ok(window), _) => Ok(vec![window]),
            (Err(_), Some(other)) => Ok(vec![other]),
            (Err(e), None) => Err(e),
        }
    }

    fn look(&mut self, query: &Query, scope: Scope) -> Result<Matches> {
        let mut found = Vec::new();
        for window in self.windows()? {
            match look::read(self.call, Root::Window(window), scope, |all| matching(all, query).into_iter().cloned().collect()) {
                Ok((_, there)) => found.extend(there.into_iter().map(|element| (window, element))),
                Err(e) => {
                    self.forget(&found);
                    return Err(e);
                }
            }
        }
        Ok(found)
    }

    fn forget(&self, found: &Matches) {
        self.call.platform().forget(&found.iter().map(|(_, element)| element.id).collect::<Vec<_>>());
    }

    /// Tries until there is an answer. What went wrong with the last look counts when the time is up.
    fn until<T>(&mut self, time: Duration, mut look: impl FnMut(&mut Self) -> Result<Option<T>>) -> Result<Option<T>> {
        let call = self.call;
        call.wait(time, |time| {
            let end = Instant::now() + time;
            loop {
                let result = look(self);
                let done = matches!(&result, Ok(Some(_))) || result.as_ref().is_err_and(|e| e.kind == ErrorKind::Stopped);
                if done || Instant::now() + LOOK_AGAIN >= end {
                    return result;
                }
                call.cancel.sleep(LOOK_AGAIN)?;
                call.check()?;
            }
        })
    }

    /// The only element that is meant, with its window.
    fn find(&mut self, target: &Target) -> Result<(WindowId, Element)> {
        let (query, wanted) = (query(target)?, say(target));
        let scope = if look::is_interactive(query.role) { Scope::Interactive } else { Scope::Everything };
        let mut last = Matches::new();
        let found = self.until(TO_APPEAR, |place| {
            place.forget(&std::mem::take(&mut last));
            last = place.look(&query, scope)?;
            Ok(matches!(&last[..], [(_, only)] if !only.states.disabled).then(|| last.remove(0)))
        });
        let found = found.map_err(|e| match e.kind {
            ErrorKind::Stopped => e,
            _ => Error::new(e.kind, format!("Could not look for {wanted}: {}", e.message)),
        })?;
        if let Some((window, element)) = found {
            self.current = Some(window);
            return Ok((window, element));
        }
        let (kind, problem) = match last.len() {
            0 => (ErrorKind::NotFound, format!("There is no {wanted}.")),
            1 => (ErrorKind::Unsupported, format!("The {wanted} is there, but disabled.")),
            many => (ErrorKind::Ambiguous, format!("There are {many} of {wanted}.")),
        };
        let seen = if last.is_empty() { self.seen() } else { self.tell(last) };
        Err(Error::new(kind, format!("{problem} This step was not done. What is there now:\n{seen}")))
    }

    fn tell(&self, mut found: Matches) -> String {
        let more = found.split_off(found.len().min(MOST_SHOWN));
        self.forget(&more);
        let mut text = Vec::new();
        for part in found.chunk_by(|a, b| a.0 == b.0) {
            let window = part[0].0;
            text.push(look::heading(self.call, window).unwrap_or_else(|_| format!("window {}", window.0)));
            text.push(self.call.tell(window, part.iter().map(|(_, element)| element.clone()).collect()));
        }
        if !more.is_empty() {
            text.push(format!("{} more. Use desktop_find.", more.len()));
        }
        text.join("\n")
    }

    /// What can be used now, for an assistant that goes on by itself.
    fn seen(&mut self) -> String {
        let Ok(all) = self.windows() else { return format!("No window of {:?}. See desktop_list_windows.", self.app) };
        let mut text = Vec::new();
        for window in all {
            text.push(look::heading(self.call, window).unwrap_or_else(|_| format!("window {}", window.0)));
            let mut named = 0;
            let shown = look::read(self.call, Root::Window(window), Scope::Interactive, |all| {
                let all = || all.iter().filter(|element| !element.name.trim().is_empty());
                named = all().count();
                all().take(MOST_SHOWN).cloned().collect()
            });
            match shown {
                Ok((_, shown)) if shown.is_empty() => text.push("No element with a name. Use desktop_screenshot.".into()),
                Ok((_, shown)) => text.push(self.call.tell(window, shown)),
                Err(e) => text.push(e.message),
            }
            if named > MOST_SHOWN {
                text.push(format!("{} more. Use desktop_find.", named - MOST_SHOWN));
            }
        }
        text.join("\n")
    }

    fn refs(&mut self, targets: &[Target], writes: bool) -> Result<Vec<String>> {
        let mut refs = Vec::new();
        for target in targets {
            let (window, element) = self.find(target)?;
            if writes && element.states.password {
                self.call.platform().forget(&[element.id]);
                return Err(in_password());
            }
            refs.extend(self.call.hub.keep_refs(self.call.session, window, vec![element]));
        }
        Ok(refs)
    }

    /// Whether these keys would write into a password field.
    fn is_password(&self, step: &Step) -> bool {
        let writes = step.args.get("combo").and_then(Value::as_str).is_none_or(|combo| {
            let leaves = |key: &Key| matches!(key, Key::Enter | Key::Tab | Key::Escape | Key::Shift);
            combo.parse::<Combo>().is_ok_and(|combo| !combo.0.iter().all(leaves))
        });
        writes && self.call.focused().is_some_and(|focused| focused.states.password)
    }

    fn perform(&mut self, step: Step) -> Result<Output> {
        let tool = self.call.hub.tool(&step.tool).ok_or_else(|| invalid(format!("Unknown tool {}.", step.tool)))?;
        if !tool.only_looks {
            self.call.next_step()?;
        }
        let writes = matches!(tool.name, "desktop_type" | "desktop_set_value");
        let (mut refs, mut window) = (Vec::new(), None);
        match aim(tool, &step)? {
            Aim::Element(target) => refs = self.refs(&[target], writes)?,
            Aim::Ends(from, to) => refs = self.refs(&[from, to], false)?,
            Aim::Window => window = Some(self.until(TO_APPEAR, |place| place.window().map(Some))?),
            Aim::Focus => {
                let window = self.window()?;
                self.call.enter(window)?;
            }
            Aim::None => {}
        }
        let window = window.flatten();
        if refs.is_empty() && matches!(tool.name, "desktop_type" | "desktop_press") {
            if let Some(window) = window {
                self.call.enter(window)?;
            }
            if self.is_password(&step) {
                return Err(in_password());
            }
        }
        let (_, ready) = prepared(self.call.hub, &step, &refs, window)?;
        if !tool.only_looks {
            // Finding the place can have taken a while.
            self.call.next_step()?;
        }
        let mut output = ready.run(self.call)?;
        if let Some(expect) = &step.expect
            && !output.is_error
            && let Err(e) = self.expect(expect)
        {
            output.parts.push(Part::Text(e.to_string()));
            output.is_error = true;
        }
        Ok(output)
    }

    /// Waits for what the step should have led to.
    fn expect(&mut self, expect: &Expect) -> Result<()> {
        let missing = |place: &mut Self| -> Result<Option<String>> {
            if let Some(title) = &expect.title {
                let wanted = title.to_lowercase();
                let windows = place.call.platform().windows()?;
                let (home, front) = (place.window().ok(), place.front()?);
                let looked_at = |id: WindowId| front == Some(id) || place.is_new(id) || home == Some(id);
                if !windows.iter().any(|window| looked_at(window.id) && window.title.to_lowercase().contains(&wanted)) {
                    return Ok(Some(format!("a window with the title {title:?}")));
                }
            }
            for (what, name, text) in [("the text", &None, &expect.text), ("an element with the name", &expect.name, &None)] {
                let Some(wanted) = name.as_ref().or(text.as_ref()) else { continue };
                let query = Query { name: name.clone(), text: text.clone(), ..Query::default() };
                let found = place.look(&query, Scope::Everything)?;
                place.forget(&found);
                let Some((window, _)) = found.first() else { return Ok(Some(format!("{what} {wanted:?}"))) };
                place.current = Some(*window);
            }
            Ok(None)
        };
        let mut last = String::new();
        let met = self.until(TO_HAPPEN, |place| {
            Ok(match missing(place)? {
                Some(what) => {
                    last = what;
                    None
                }
                None => Some(()),
            })
        });
        let why = match met {
            Ok(Some(())) => return Ok(()),
            Ok(None) => format!("{last} did not appear."),
            Err(e) if e.kind == ErrorKind::Stopped => return Err(e),
            Err(e) => format!("what should appear could not be looked for: {}", e.message),
        };
        let seen = self.seen();
        Err(Error::new(ErrorKind::Timeout, format!("The step was done, but {why} What is there now:\n{seen}")))
    }
}

fn in_password() -> Error {
    let message = "This would write into a password field, which a recipe never does. This step was not done. Ask the user to fill it in.";
    Error::new(ErrorKind::Denied, message)
}

/// Such as `button "Print"`.
fn say(target: &Target) -> String {
    let role = target.role.as_deref().unwrap_or("element");
    let name = target.name.as_ref().map(|name| format!(" {name:?}")).unwrap_or_default();
    let id = target.native_id.as_ref().map(|id| format!(" with native_id {id:?}")).unwrap_or_default();
    format!("{role}{name}{id}")
}
