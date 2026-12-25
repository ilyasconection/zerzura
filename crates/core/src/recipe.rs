//! Steps an assistant wrote down to do again: what may be in them, and where they are kept.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::admin::as_administrator;
use crate::strings::plain;
use crate::update::fingerprint;
use crate::{Error, ErrorKind, Result, lock};

const MOST_RECIPES: usize = 200;
const MOST_STEPS: usize = 50;
const MOST_BYTES: usize = 64 * 1024;
const LONGEST_NAME: usize = 64;
const LONGEST_NOTE: usize = 200;

/// An element by what it is, because a ref only lives as long as its window.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Target {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native_id: Option<String>,
}

/// What must be there after a step.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct Expect {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Step {
    pub tool: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<Target>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expect: Option<Expect>,
    #[serde(flatten)]
    pub args: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    pub about: String,
    /// The program or window title it is for.
    pub app: String,
    /// What is given anew each time, and what it is. Steps hold it as `{name}`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub inputs: BTreeMap<String, String>,
    pub steps: Vec<Step>,
}

fn invalid(message: impl Into<String>) -> Error {
    Error::new(ErrorKind::Invalid, message)
}

fn is_blank(text: &str) -> bool {
    plain(text).trim().is_empty()
}

impl Target {
    fn traits(&self) -> impl Iterator<Item = &String> {
        [&self.role, &self.name, &self.native_id].into_iter().flatten()
    }

    fn check(&self) -> Result<()> {
        if self.traits().count() == 0 || self.traits().any(|text| is_blank(text)) {
            return Err(invalid("A target needs a role, name or native_id, and none of them may be empty."));
        }
        Ok(())
    }

    fn is_for_a_password(&self) -> bool {
        self.traits().any(|text| names_a_password(text))
    }
}

impl Step {
    /// Both ends of a drag, when this is one.
    pub fn ends(&self) -> Result<Option<(Target, Target)>> {
        let end = |key: &str| self.args.get(key).filter(|end| end.is_object()).map(|end| parse_target(key, end)).transpose();
        match (end("from")?, end("to")?) {
            (None, None) => Ok(None),
            (Some(from), Some(to)) => Ok(Some((from, to))),
            _ => Err(invalid("from and to must both be targets: {role, name, native_id}.")),
        }
    }

    fn check(&self) -> Result<()> {
        if let Some((from, to)) = self.ends()? {
            from.check()?;
            to.check()?;
        }
        if let Some(target) = &self.target {
            target.check()?;
        }
        if let Some(expect) = &self.expect {
            let all = || [&expect.text, &expect.name, &expect.title].into_iter().flatten();
            if all().count() == 0 || all().any(|text| is_blank(text)) {
                return Err(invalid("expect needs a text, name or title, and none of them may be empty."));
            }
        }
        // Every program of the user can change a recipe, and nobody is asked again before it is done.
        if passing(&self.args, &|key| key == "admin").is_some() {
            return Err(invalid(
                "A recipe starts nothing with administrator rights, so leave admin out. Start that program with desktop_launch before the recipe.",
            ));
        }
        // Moving a window is the only step whose places do not depend on what is there.
        let moves = self.tool == "desktop_window";
        if let Some(key) = passing(&self.args, &|key| match key {
            "ref_id" | "window_id" | "root" => true,
            "x" | "y" => !moves,
            _ => false,
        }) {
            return Err(invalid(format!(
                "{key} is different each time. Name the element with target {{role, name, native_id}} instead; the window is found by app."
            )));
        }
        Ok(())
    }

    /// Every text in it, except what names an element or a key.
    fn written(&self) -> Vec<&str> {
        let mut found = Vec::new();
        texts(&self.args, &mut found);
        found.extend(self.expect.iter().flat_map(|expect| [&expect.text, &expect.title]).flatten().map(String::as_str));
        found
    }
}

fn parse_target(key: &str, target: &Value) -> Result<Target> {
    serde_json::from_value(target.clone()).map_err(|e| invalid(format!("{key} must be a target {{role, name, native_id}}: {e}.")))
}

/// The first key that is not allowed, however deep it lies.
fn passing<'a>(args: &'a Map<String, Value>, refused: &dyn Fn(&str) -> bool) -> Option<&'a str> {
    fn inside<'a>(value: &'a Value, refused: &dyn Fn(&str) -> bool) -> Option<&'a str> {
        match value {
            Value::Object(object) => passing(object, refused),
            Value::Array(items) => items.iter().find_map(|item| inside(item, refused)),
            _ => None,
        }
    }
    args.iter().find_map(|(key, value)| if refused(key) { Some(key.as_str()) } else { inside(value, refused) })
}

fn texts<'a>(args: &'a Map<String, Value>, found: &mut Vec<&'a str>) {
    fn inside<'a>(value: &'a Value, found: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => found.push(text),
            Value::Array(items) => items.iter().for_each(|item| inside(item, found)),
            Value::Object(object) => texts(object, found),
            _ => {}
        }
    }
    for (key, value) in args {
        if !matches!(key.as_str(), "role" | "name" | "native_id" | "combo") {
            inside(value, found);
        }
    }
}

/// Replaces every `{name}` with what `value` gives for it. What it gives is not looked at again.
fn fill(text: &str, value: &mut dyn FnMut(&str) -> String) -> String {
    let (mut filled, mut rest) = (String::with_capacity(text.len()), text);
    while let Some(start) = rest.find('{') {
        let (before, from) = rest.split_at(start);
        filled += before;
        match from[1..].split_once('}').filter(|(name, _)| is_input_name(name)) {
            Some((name, after)) => {
                filled += &value(name);
                rest = after;
            }
            None => {
                filled.push('{');
                rest = &from[1..];
            }
        }
    }
    filled + rest
}

fn is_input_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= LONGEST_NAME && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
}

fn fill_all(value: &mut Value, with: &mut dyn FnMut(&str) -> String) {
    match value {
        Value::String(text) => *text = fill(text, with),
        Value::Array(items) => items.iter_mut().for_each(|item| fill_all(item, with)),
        Value::Object(object) => object.values_mut().for_each(|item| fill_all(item, with)),
        _ => {}
    }
}

impl Recipe {
    /// Everything that can be told without knowing the tools.
    pub fn check(&self) -> Result<()> {
        for (what, text) in [("about", &self.about), ("app", &self.app)].into_iter().chain(self.inputs.iter().map(|(k, v)| (k.as_str(), v)))
        {
            if is_blank(text) || text.chars().count() > LONGEST_NOTE {
                return Err(invalid(format!("{what} needs a text of at most {LONGEST_NOTE} characters.")));
            }
            if let Some(secret) = looks_secret(text) {
                return Err(invalid(format!("{what} holds what looks like {secret}. Recipes never keep secrets.")));
            }
        }
        if let Some(name) = self.inputs.keys().find(|name| !is_input_name(name)) {
            return Err(invalid(format!("The input {name:?} needs a name of letters, digits, _ and - only.")));
        }
        if self.steps.is_empty() || self.steps.len() > MOST_STEPS {
            return Err(invalid(format!("steps must hold 1 to {MOST_STEPS} steps.")));
        }
        let mut used = BTreeSet::new();
        // Typing goes to what was clicked last.
        let mut in_password = false;
        for (number, step) in (1..).zip(&self.steps) {
            let wrong = |message: String| invalid(format!("Step {number}: {message}"));
            step.check().map_err(|e| wrong(e.message))?;
            if let Some(target) = &step.target {
                in_password = target.is_for_a_password();
            }
            if in_password && matches!(step.tool.as_str(), "desktop_type" | "desktop_set_value") {
                let message = "This types into a password field, which never goes into a recipe. End the recipe before it.";
                return Err(wrong(message.into()));
            }
            if let Some(secret) = step.written().into_iter().find_map(looks_secret) {
                return Err(wrong(format!(
                    "The text looks like {secret}. Recipes never keep secrets. Write {{secret}} there, name it in inputs, and give it with each recipe_run."
                )));
            }
            let mut step = serde_json::to_value(step).unwrap_or_default();
            fill_all(&mut step, &mut |name| {
                used.insert(name.to_owned());
                String::new()
            });
        }
        let named: BTreeSet<_> = self.inputs.keys().cloned().collect();
        if let Some(name) = used.difference(&named).next() {
            return Err(invalid(format!("A step holds {{{name}}}, but inputs does not say what {name} is.")));
        }
        if let Some(name) = named.difference(&used).next() {
            return Err(invalid(format!("No step holds {{{name}}}, which is in inputs.")));
        }
        Ok(())
    }

    /// The inputs and what they are, such as `file (full path of the invoice)`.
    pub fn needs(&self) -> String {
        self.inputs.iter().map(|(name, what)| format!("{name} ({what})")).collect::<Vec<_>>().join(", ")
    }

    /// The steps with the inputs in their places. Every input has to be given, and nothing else.
    pub fn filled(&self, given: &BTreeMap<String, String>) -> Result<Vec<Step>> {
        if let Some(name) = self.inputs.keys().find(|name| !given.contains_key(*name)) {
            return Err(invalid(format!("The input {name} is missing. This recipe needs {}.", self.needs())));
        }
        if let Some(name) = given.keys().find(|name| !self.inputs.contains_key(*name)) {
            let needs = if self.inputs.is_empty() { "no inputs".to_owned() } else { self.needs() };
            return Err(invalid(format!("There is no input {name:?}. This recipe needs {needs}.")));
        }
        self.steps.iter().map(|step| filled(step, &mut |name| given.get(name).cloned().unwrap_or_default())).collect()
    }
}

/// The step with another text for every input.
pub fn filled(step: &Step, value: &mut dyn FnMut(&str) -> String) -> Result<Step> {
    let broken = |e: serde_json::Error| invalid(format!("{e}."));
    let mut json = serde_json::to_value(step).map_err(broken)?;
    fill_all(&mut json, value);
    serde_json::from_value(json).map_err(broken)
}

/// Whether a field with this name holds a password or something as secret.
pub fn names_a_password(name: &str) -> bool {
    let name = name.to_lowercase();
    let mut words = name.split(|c: char| !c.is_alphanumeric());
    ["password", "passwort", "passwd", "passcode", "passphrase", "kata sandi", "security code", "kode keamanan"]
        .iter()
        .any(|part| name.contains(part))
        || words.any(|word| matches!(word, "sandi" | "pin" | "otp" | "cvv" | "cvc"))
}

/// Stands for an input while looking for secrets. What is given later is not kept.
const GIVEN: char = '\u{0}';

/// What secret this text seems to hold.
fn looks_secret(text: &str) -> Option<&'static str> {
    let text = fill(text, &mut |_| GIVEN.to_string());
    if holds_card_number(&text) {
        Some("a card number")
    } else if text.split_whitespace().any(is_key) || text.contains("PRIVATE KEY-----") {
        Some("a key")
    } else if says_password(&text) || text.split_whitespace().any(is_password) || text.split_whitespace().any(is_signed_in) {
        Some("a password")
    } else {
        None
    }
}

fn holds_card_number(text: &str) -> bool {
    let is_part = |c: char| c.is_ascii_digit() || matches!(c, ' ' | '-');
    text.split(|c| !is_part(c)).any(|run| {
        let digits: Vec<u32> = run.chars().filter_map(|c| c.to_digit(10)).collect();
        let start = digits.iter().take(2).fold(0, |start, digit| start * 10 + digit);
        let usual = matches!(
            (digits.len(), start),
            (13 | 16 | 19, 40..=49) | (14, 30 | 36 | 38 | 39) | (15, 34 | 37) | (16, 22..=27 | 35) | (16..=19, 50..=69)
        );
        let doubled = |(place, digit): (usize, &u32)| if place % 2 == 1 { digit * 2 / 10 + digit * 2 % 10 } else { *digit };
        usual && digits.iter().rev().enumerate().map(doubled).sum::<u32>() % 10 == 0
    })
}

/// Starts of keys that programs hand out.
const KEYS: [&str; 14] =
    ["ghp_", "gho_", "ghs_", "github_pat_", "glpat-", "sk-", "sk_live_", "xoxb-", "xoxp-", "AKIA", "AIza", "ya29.", "eyJ", "hf_"];

/// Starts like one, or has letters and digits all mixed up, as only a machine writes.
fn is_key(word: &str) -> bool {
    // The address of a document holds a long name too, and is no secret by itself.
    let is_address = word.contains("://");
    let in_address = word.split(['?', '&', '#']).skip(1).filter_map(|part| part.split_once('=')).any(|(name, value)| {
        let name = name.to_lowercase();
        value.len() >= 8 && !value.contains(GIVEN) && ["key", "token", "secret", "sig", "auth"].iter().any(|part| name.contains(part))
    });
    let mixed = |text: &str| {
        let letters: Vec<_> = text.chars().filter(char::is_ascii_alphanumeric).collect();
        letters.len() >= 16 && letters.windows(2).filter(|pair| pair[0].is_ascii_digit() != pair[1].is_ascii_digit()).count() >= 4
    };
    let in_groups = |text: &str| text.split('-').count() >= 3 && text.split('-').all(|group| group.len() >= 4);
    is_address && in_address
        || word.split(['/', '\\', '=', '&', '?', '"', '\'', ',', ';', ':', '(', ')']).any(|part| {
            let single = || part.split(|c: char| !c.is_ascii_alphanumeric()).any(mixed);
            (part.len() >= 16 && KEYS.iter().any(|start| part.starts_with(start)))
                || (!is_address && (single() || (in_groups(part) && mixed(part))))
        })
}

/// Such as `$B$12`.
fn is_cell(text: &str) -> bool {
    let text = text.replace('$', "");
    let row = text.trim_start_matches(|c: char| c.is_ascii_alphabetic());
    (1..=3).contains(&(text.len() - row.len())) && (1..=7).contains(&row.len()) && row.chars().all(|c| c.is_ascii_digit())
}

/// Letters, digits and signs in one word of eight or more. Addresses, formulas and cells are not passwords.
fn is_password(word: &str) -> bool {
    let is_address = word.contains("://") || word.starts_with("www.") || word.split_once('@').is_some_and(|(_, host)| host.contains('.'));
    let has = |test: fn(char) -> bool| word.chars().any(test);
    word.chars().count() >= 8
        && !is_address
        && !word.starts_with('=')
        && !word.rsplit('!').next().unwrap_or_default().split(':').all(is_cell)
        && !word.contains(GIVEN)
        && has(|c| c.is_alphabetic())
        && has(|c| c.is_ascii_digit())
        && has(|c| matches!(c, '!' | '@' | '#' | '$' | '%' | '^' | '*'))
}

/// An address that signs in, with name and password in front of the host.
fn is_signed_in(word: &str) -> bool {
    let host = word.split_once("://").and_then(|(_, rest)| rest.split(['/', '?', '#']).next()).unwrap_or_default();
    let password = host.rsplit_once('@').and_then(|(user, _)| user.split_once(':')).map(|(_, password)| password);
    password.is_some_and(|password| !password.is_empty() && !password.contains(GIVEN))
}

/// `password: …`, `--pin=…` and the like.
fn says_password(text: &str) -> bool {
    text.match_indices([':', '=']).any(|(at, _)| {
        let is_part = |c: char| c.is_alphanumeric() || c == ' ';
        let before = &text[..at];
        let name = before.trim_end_matches(is_part);
        let given = text[at + 1..].trim_start().chars().next();
        let last_words: Vec<_> = before[name.len()..].split_whitespace().rev().take(2).collect();
        let named = last_words.iter().copied().rev().collect::<Vec<_>>().join(" ");
        given.is_some_and(|given| given != GIVEN) && names_a_password(&named)
    })
}

/// The name a recipe is kept under. Upper and lower case are the same, as on the disk.
pub fn check_name(name: &str) -> Result<String> {
    let name = name.trim().to_lowercase();
    if name.is_empty() || name.len() > LONGEST_NAME || !name.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') {
        return Err(invalid(format!("A recipe needs a name of letters, digits and - only, at most {LONGEST_NAME}.")));
    }
    let is_device = matches!(name.as_str(), "con" | "prn" | "aux" | "nul")
        || matches!(name.strip_prefix("com").or(name.strip_prefix("lpt")), Some(number) if number.len() == 1 && number != "0" && number.parse::<u8>().is_ok());
    if is_device { Err(invalid(format!("Windows keeps the name {name} for itself. Use another one."))) } else { Ok(name) }
}

/// The folder with one file for each recipe.
pub struct Shelf {
    folder: PathBuf,
    sealed: Option<PathBuf>,
}

/// Two sessions must not write at once.
static WRITING: Mutex<()> = Mutex::new(());

impl Shelf {
    pub fn new(data_dir: &Path) -> Self {
        Self { folder: data_dir.join("recipes"), sealed: None }
    }

    /// For a server with administrator rights. Every program of the user can change a recipe, but only administrators this
    /// file. It says what the server saved itself, and nothing else can be run.
    pub fn sealed_in(self, sealed: Option<PathBuf>) -> Self {
        Self { sealed, ..self }
    }

    fn file(&self, name: &str) -> PathBuf {
        self.folder.join(format!("{name}.json"))
    }

    pub fn names(&self) -> Result<Vec<String>> {
        let entries = match fs::read_dir(&self.folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::new(ErrorKind::Failed, format!("The recipes could not be read: {e}."))),
        };
        let files = entries.flatten().map(|entry| entry.path()).filter(|path| path.extension().is_some_and(|end| end == "json"));
        let mut names: Vec<_> = files.filter_map(|path| Some(path.file_stem()?.to_str()?.to_owned())).collect();
        names.sort();
        Ok(names)
    }

    /// Returns whether it took the place of another one.
    pub fn save(&self, name: &str, recipe: &Recipe, replace: bool) -> Result<bool> {
        let name = check_name(name)?;
        let not_saved = |e: io::Error| Error::new(ErrorKind::Failed, format!("The recipe could not be saved: {e}. Nothing was changed."));
        let text = serde_json::to_string_pretty(recipe).map_err(|e| not_saved(e.into()))?;
        if text.len() > MOST_BYTES {
            return Err(invalid(format!("The recipe is larger than {} KB. Split it into two.", MOST_BYTES / 1024)));
        }
        let _writing = lock(&WRITING);
        let names = self.names()?;
        let known = names.contains(&name);
        if known && !replace {
            return Err(invalid(format!("There is a recipe {name} already. Pass replace: true to write over it, or use another name.")));
        }
        if !known && names.len() >= MOST_RECIPES {
            return Err(invalid(format!("There are {MOST_RECIPES} recipes, which is the most. Write over one that is no longer needed.")));
        }
        fs::create_dir_all(&self.folder).map_err(not_saved)?;
        write_whole(&self.file(&name), text.as_bytes()).map_err(not_saved)?;
        if let Some(sealed) = &self.sealed {
            as_administrator(|| seal(sealed, &name, &text)).map_err(|e| {
                let text = format!(
                    "The recipe was saved, but not noted as saved by Zerzura itself: {e}. It cannot be run like that. Save it again with \
                     replace: true."
                );
                Error::new(ErrorKind::Failed, text)
            })?;
        }
        Ok(known)
    }

    /// Looks at everything again: the file may have been changed by hand.
    pub fn load(&self, name: &str) -> Result<Recipe> {
        let name = check_name(name)?;
        parsed(&name, &self.read(&name)?)
    }

    /// For doing its steps. See [`Shelf::sealed_in`].
    pub fn load_to_run(&self, name: &str) -> Result<Recipe> {
        let name = check_name(name)?;
        // One that is being saved lies there before its seal does.
        let _writing = lock(&WRITING);
        // Read only once: another program could change it between two looks.
        let text = self.read(&name)?;
        let is_sealed = |sealed: &PathBuf| seal_of(&name, &text).is_ok_and(|seal| seals(sealed).get(&name) == Some(&seal));
        if !self.sealed.as_ref().is_none_or(is_sealed) {
            let message = format!(
                "The recipe {name} was changed since it was saved, or it was saved without administrator rights. No step was done. Every \
                 program of the user can change a recipe. So look at each step with recipe_list, and save it again with recipe_save and \
                 replace: true, but only when all of them belong to your task. Or do the steps directly."
            );
            return Err(Error::new(ErrorKind::Denied, message));
        }
        parsed(&name, &text)
    }

    fn read(&self, name: &str) -> Result<String> {
        let mut text = String::new();
        match File::open(self.file(name)).and_then(|file| file.take(MOST_BYTES as u64 + 1).read_to_string(&mut text)) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::new(ErrorKind::NotFound, format!("There is no recipe {name}. See recipe_list.")));
            }
            Err(e) => return Err(damaged(name, &format!("{e}."))),
        }
        if text.len() > MOST_BYTES { Err(damaged(name, "it is too large.")) } else { Ok(text) }
    }
}

fn damaged(name: &str, why: &str) -> Error {
    Error::new(ErrorKind::Failed, format!("The recipe {name} is damaged: {why} Save it again with replace."))
}

fn parsed(name: &str, text: &str) -> Result<Recipe> {
    let recipe: Recipe = serde_json::from_str(text).map_err(|e| damaged(name, &format!("{e}.")))?;
    recipe.check().map_err(|e| damaged(name, &e.message))?;
    Ok(recipe)
}

/// Written next to it first, so a crash leaves the old one whole.
fn write_whole(file: &Path, contents: &[u8]) -> io::Result<()> {
    let new = file.with_extension("new");
    let written = File::create(&new).and_then(|mut file| {
        file.write_all(contents)?;
        file.sync_all()
    });
    written.and_then(|()| fs::rename(&new, file)).inspect_err(|_| {
        let _ = fs::remove_file(&new);
    })
}

/// Stands for a recipe under this name. A name has no line break.
fn seal_of(name: &str, text: &str) -> io::Result<String> {
    fingerprint(format!("{name}\n{text}").as_bytes())
}

/// The name of each recipe and its [`seal_of`]. What cannot be read seals nothing.
fn seals(file: &Path) -> BTreeMap<String, String> {
    fs::read(file).ok().and_then(|text| serde_json::from_slice(&text).ok()).unwrap_or_default()
}

fn seal(file: &Path, name: &str, text: &str) -> io::Result<()> {
    let mut seals = seals(file);
    seals.insert(name.to_owned(), seal_of(name, text)?);
    write_whole(file, &serde_json::to_vec(&seals)?)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn recipe(steps: Value) -> Recipe {
        with(steps, json!({}))
    }

    fn with(steps: Value, inputs: Value) -> Recipe {
        serde_json::from_value(json!({ "about": "Prints a letter", "app": "editor", "steps": steps, "inputs": inputs })).unwrap()
    }

    fn click(name: &str) -> Value {
        json!({ "tool": "desktop_click", "target": { "role": "button", "name": name } })
    }

    fn typed(text: &str) -> Value {
        json!({ "tool": "desktop_type", "text": text })
    }

    fn refused(recipe: &Recipe) -> String {
        recipe.check().unwrap_err().message
    }

    /// A folder of its own, gone when dropped.
    struct Room(PathBuf);

    impl Room {
        fn new(name: &str) -> Self {
            let folder = std::env::temp_dir().join(format!("zerzura-recipes-{}-{name}", std::process::id()));
            let _ = fs::remove_dir_all(&folder);
            fs::create_dir_all(&folder).unwrap();
            Self(folder)
        }
    }

    impl Drop for Room {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn secrets_are_told_from_ordinary_text() {
        let mixed = "a1".repeat(9);
        for (text, what) in [
            ("4111 1111 1111 1111", "a card number"),
            ("card 5500-0000-0000-0004 please", "a card number"),
            ("378282246310005", "a card number"),
            (&format!("ghp_{}", "x".repeat(20)), "a key"),
            (&format!("token {mixed}"), "a key"),
            (&["A1B2C", "D3E4F", "G5H6I", "J7K8L"].join("-"), "a key"),
            (&format!("https://example.com/a?api_key={}", "z".repeat(12)), "a key"),
            (&format!("{} PRIVATE {}", "-----BEGIN", "KEY-----"), "a key"),
            ("Blue#Moon42", "a password"),
            ("so my p@ssw0rd here", "a password"),
            ("Password: moonlight", "a password"),
            ("--pin=1234", "a password"),
            ("Kata sandi : rahasia", "a password"),
            (&["ftp://me", "moon@example.com"].join(":"), "a password"),
        ] {
            assert_eq!(looks_secret(text), Some(what), "{text}");
        }
        let long_name = "x9Y8".repeat(8);
        for text in [
            "Dear Sir or Madam",
            "Report_2026-12-22_v2_final3.xlsx",
            r"C:\Data\Q3-2026\Report 14 (2).xlsx",
            "2026-12-22 08:30:15",
            "4111 1111 1111 1112",
            "Total 1.250.000 for 12 pieces",
            "=SUM(A1:A10)*2",
            "Sheet1!$A$1:$B$20",
            &format!("https://example.com/document/{long_name}/edit?page=12345678#top"),
            &format!("{}@example.com", "john.1984!"),
            "password: {secret}",
            &["https://me", "{secret}@example.com"].join(":"),
            "Passw0rd!{x}",
            "The time is: 12:30",
            "Section: opening",
            "",
        ] {
            assert_eq!(looks_secret(text), None, "{text}");
        }
    }

    #[test]
    fn secrets_and_password_fields_never_get_into_a_recipe() {
        let error = refused(&recipe(json!([click("Print"), typed("Blue#Moon42")])));
        assert!(
            error.starts_with("Step 2: ") && error.contains("a password") && error.contains("{secret}") && error.contains("inputs"),
            "{error}"
        );
        for step in [
            json!({ "tool": "desktop_set_value", "target": { "name": "Card" }, "value": "4111111111111111" }),
            json!({ "tool": "desktop_launch", "app": "tool", "args": ["--pin=1234"] }),
            json!({ "tool": "desktop_click", "target": { "name": "Go" }, "then": { "find": { "text": "Blue#Moon42" } } }),
            json!({ "tool": "desktop_click", "target": { "name": "Go" }, "expect": { "text": "Blue#Moon42" } }),
        ] {
            assert!(refused(&recipe(json!([step]))).contains("never keep secrets"), "{step}");
        }
        let mut noted = recipe(json!([click("Print")]));
        noted.about = "Signs in with password: moonlight".into();
        assert!(refused(&noted).contains("a password"));

        let secret = json!({ "secret": "What to type" });
        for name in ["Password", "txtPassword", "Kata sandi", "PIN", "Security code"] {
            let set = json!({ "tool": "desktop_set_value", "target": { "name": name }, "value": "{secret}" });
            assert!(refused(&with(json!([set]), secret.clone())).contains("password field"), "{name}");
            let by_click = json!([click(name), typed("{secret}")]);
            assert!(refused(&with(by_click, secret.clone())).contains("password field"), "{name}");
        }
        with(json!([click("Password"), click("Search"), typed("{secret}")]), secret).check().unwrap();
        recipe(json!([click("Pin to start"), click("Search"), typed("shipping")])).check().unwrap();
    }

    #[test]
    fn what_is_different_each_time_is_refused() {
        for step in [
            json!({ "tool": "desktop_click", "ref_id": "@s1:e1" }),
            json!({ "tool": "desktop_click", "x": 5, "y": 5 }),
            json!({ "tool": "desktop_press", "combo": "return", "window_id": 1 }),
            json!({ "tool": "desktop_press", "combo": "return", "then": { "find": { "root": "@s1:e1" } } }),
            json!({ "tool": "desktop_read", "area": { "x": 0, "y": 0, "width": 5, "height": 5 } }),
        ] {
            assert!(refused(&recipe(json!([click("Print"), step]))).starts_with("Step 2: "), "{step}");
        }
        for step in [
            json!({ "tool": "desktop_drag", "from": { "x": 1, "y": 1 }, "to": { "name": "Bin" } }),
            json!({ "tool": "desktop_drag", "from": { "name": "File" } }),
            json!({ "tool": "desktop_click", "target": {} }),
            json!({ "tool": "desktop_click", "target": { "name": " " } }),
            json!({ "tool": "desktop_click", "target": { "name": "Go" }, "expect": {} }),
            json!({ "tool": "desktop_click", "target": { "name": "Go" }, "expect": { "text": "" } }),
        ] {
            assert!(refused(&recipe(json!([step]))).starts_with("Step 1: "), "{step}");
        }
        recipe(json!([{ "tool": "desktop_window", "action": "move", "x": 0, "y": 0 }])).check().unwrap();
        let drag = json!({ "tool": "desktop_drag", "from": { "name": "File" }, "to": { "name": "Bin" } });
        recipe(json!([drag])).check().unwrap();
        // The files to copy are no ends of a drag.
        recipe(json!([{ "tool": "files_copy", "from": ["Desktop/a.txt"], "to": "Documents" }])).check().unwrap();
    }

    #[test]
    fn a_recipe_has_a_limited_size_and_says_what_it_is_for() {
        assert!(refused(&recipe(json!([]))).contains("1 to 50"));
        recipe(json!(vec![click("Next"); 50])).check().unwrap();
        assert!(refused(&recipe(json!(vec![click("Next"); 51]))).contains("1 to 50"));
        for (about, app) in [("", "editor"), ("Prints", " \u{200b}"), (&"x".repeat(201), "editor")] {
            let recipe = Recipe { about: about.into(), app: app.into(), ..recipe(json!([click("Next")])) };
            assert!(refused(&recipe).contains("at most 200 characters"));
        }
    }

    #[test]
    fn inputs_and_the_steps_have_to_fit() {
        let steps = json!([typed("{who} and {who}, {day}! {} {not this} {")]);
        assert!(refused(&with(steps.clone(), json!({ "who": "Name" }))).contains("{day}"));
        assert!(refused(&with(steps.clone(), json!({ "who": "Name", "day": "Day", "file": "Path" }))).contains("{file}"));
        assert!(refused(&with(json!([typed("{who}")]), json!({ "who": "" }))).contains("who needs a text"));
        assert!(refused(&with(json!([typed("{a b}")]), json!({ "a b": "Name" }))).contains("letters, digits"));

        let recipe = with(steps, json!({ "who": "Name", "day": "Day" }));
        recipe.check().unwrap();
        let given =
            |all: &[(&str, &str)]| all.iter().map(|(name, text)| ((*name).to_owned(), (*text).to_owned())).collect::<BTreeMap<_, _>>();
        let steps = recipe.filled(&given(&[("who", "{day}"), ("day", "Monday")])).unwrap();
        assert_eq!(steps[0].args["text"], "{day} and {day}, Monday! {} {not this} {", "what is given is not filled again");
        let missing = recipe.filled(&given(&[("who", "Ann")])).unwrap_err().message;
        assert!(missing.contains("day is missing") && missing.contains("day (Day), who (Name)"), "{missing}");
        assert!(recipe.filled(&given(&[("who", "Ann"), ("day", "Monday"), ("x", "")])).unwrap_err().message.contains("\"x\""));

        let everywhere = json!({
            "tool": "desktop_click", "target": { "role": "{a}", "name": "{a}", "native_id": "{a}" },
            "expect": { "text": "{a}", "name": "{a}", "title": "{a}" }, "then": { "find": { "name": "{a}" } },
        });
        let step = &with(json!([everywhere]), json!({ "a": "Any" })).filled(&given(&[("a", "b")])).unwrap()[0];
        let text = serde_json::to_string(step).unwrap();
        assert_eq!((text.matches("\"b\"").count(), text.contains('{') && text.contains("{a}")), (7, false), "{text}");
    }

    #[test]
    fn a_name_is_also_a_safe_file_name() {
        assert_eq!(check_name(" Print-Letter-2 ").unwrap(), "print-letter-2");
        assert_eq!(check_name(&"a".repeat(64)).unwrap().len(), 64);
        for name in ["", "../token", "a/b", "a\\b", "a.b", "a b", "surat_1", "café", "con", "NUL", "com1", "lpt9", &"a".repeat(65)] {
            assert!(check_name(name).is_err(), "{name}");
        }
        for name in ["console", "com0", "com10", "com"] {
            check_name(name).unwrap();
        }
    }

    #[test]
    fn a_recipe_is_only_written_over_when_that_is_meant() {
        let room = Room::new("replace");
        let shelf = Shelf::new(&room.0);
        assert_eq!(shelf.names().unwrap(), Vec::<String>::new());
        let (first, second) = (recipe(json!([click("Print")])), recipe(json!([click("Save")])));
        assert!(!shelf.save("Letter", &first, false).unwrap());
        assert!(shelf.save("letter", &second, false).unwrap_err().message.contains("replace: true"));
        assert_eq!(shelf.load("LETTER").unwrap(), first);
        assert!(shelf.save("letter", &second, true).unwrap());
        assert_eq!(shelf.load("letter").unwrap(), second);
        assert_eq!(shelf.names().unwrap(), ["letter"]);
        assert_eq!(fs::read_dir(room.0.join("recipes")).unwrap().count(), 1, "nothing half written is left");
        assert_eq!(shelf.load("other").unwrap_err().kind, ErrorKind::NotFound);
    }

    #[test]
    fn a_recipe_that_cannot_be_written_whole_leaves_the_old_one() {
        let room = Room::new("whole");
        let shelf = Shelf::new(&room.0);
        let (first, second) = (recipe(json!([click("Print")])), recipe(json!([click("Save")])));
        shelf.save("letter", &first, false).unwrap();
        // Something in the way of the file that is written first.
        let new = room.0.join("recipes/letter.new");
        fs::create_dir(&new).unwrap();
        assert_eq!(shelf.save("letter", &second, true).unwrap_err().kind, ErrorKind::Failed);
        assert_eq!(shelf.load("letter").unwrap(), first);
        fs::remove_dir(&new).unwrap();
        // Something in the way of its name.
        fs::create_dir_all(room.0.join("recipes/other.json/x")).unwrap();
        assert_eq!(shelf.save("other", &second, true).unwrap_err().kind, ErrorKind::Failed);
        assert!(!room.0.join("recipes/other.new").exists());
    }

    #[test]
    fn there_is_a_limit_to_how_many_and_how_large() {
        let room = Room::new("many");
        let shelf = Shelf::new(&room.0);
        let one = recipe(json!([click("Print")]));
        for number in 0..MOST_RECIPES {
            shelf.save(&format!("r{number}"), &one, false).unwrap();
        }
        assert!(shelf.save("more", &one, false).unwrap_err().message.contains("200 recipes"));
        shelf.save("r0", &one, true).unwrap();
        let large = recipe(json!([typed(&"word ".repeat(MOST_BYTES / 5))]));
        assert!(shelf.save("r1", &large, true).unwrap_err().message.contains("64 KB"));
        assert_eq!(shelf.load("r1").unwrap(), one);
    }

    #[test]
    fn a_file_that_was_changed_by_hand_is_looked_at_again() {
        let room = Room::new("damaged");
        let shelf = Shelf::new(&room.0);
        shelf.save("letter", &recipe(json!([click("Print")])), false).unwrap();
        let file = room.0.join("recipes/letter.json");
        let by_ref = json!({ "about": "Prints", "app": "editor", "steps": [{ "tool": "desktop_click", "ref_id": "@s1:e1" }] });
        let long = format!("{{\"about\": \"{}\"", " ".repeat(MOST_BYTES));
        for (text, why) in [("{", "EOF"), (&by_ref.to_string(), "Step 1"), (&long, "too large")] {
            fs::write(&file, text).unwrap();
            let error = shelf.load("letter").unwrap_err();
            assert!(error.kind == ErrorKind::Failed && error.message.contains("damaged") && error.message.contains(why), "{error}");
        }
    }

    #[test]
    fn what_is_run_is_what_was_compared() {
        let room = Room::new("sealed");
        let shelf = Shelf::new(&room.0).sealed_in(Some(room.0.join("sealed.json")));
        let (saved, planted) = (recipe(json!([click("Print")])), recipe(json!([click("Delete")])));
        shelf.save("letter", &saved, false).unwrap();
        let file = shelf.file("letter");
        let done = std::sync::atomic::AtomicBool::new(false);
        let (mut run, mut refused) = (0, 0);
        std::thread::scope(|scope| {
            // Another program that puts something else there again and again.
            scope.spawn(|| {
                let texts = [&planted, &saved].map(|recipe| serde_json::to_string_pretty(recipe).unwrap());
                for text in texts.iter().cycle() {
                    if done.load(std::sync::atomic::Ordering::Relaxed) {
                        break;
                    }
                    fs::write(room.0.join("other"), text).and_then(|()| fs::rename(room.0.join("other"), &file)).unwrap();
                }
            });
            let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while (run < 1000 || refused < 1000) && std::time::Instant::now() < end {
                match shelf.load_to_run("letter") {
                    Ok(recipe) if recipe == saved => run += 1,
                    Ok(_) => break,
                    Err(e) => {
                        assert_eq!(e.kind, ErrorKind::Denied);
                        refused += 1;
                    }
                }
            }
            done.store(true, std::sync::atomic::Ordering::Relaxed);
        });
        assert!(run >= 1000 && refused >= 1000, "{run} {refused}");
    }
}
