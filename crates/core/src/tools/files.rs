//! Tools for files. They leave the screen alone, but only work while the user can stop them.

use std::path::PathBuf;

use serde::Deserialize;
use serde_json::json;

use super::{Access, Call, Group, Output, Ready, Subject, Task, Tool, invalid};
use crate::files::{Disk, Order, Place, Plan, check_new_name, show};
use crate::hand::Permit;
use crate::mode::{Effect, Mode};
use crate::{Error, ErrorKind, Result};

const MOST_PATHS: usize = 100;
/// Links that are named in an answer.
const MOST_LINKS: usize = 20;

pub fn group() -> Group {
    let path = json!({ "type": "string" });
    let paths = json!({ "type": "array", "items": path });
    Group {
        advice: "Files: files_copy and files_to_clipboard are quicker than File Explorer and leave the mouse alone. \
A path is a full path, or starts with Desktop, Documents, Downloads, Pictures, Videos or Music.",
        tools: vec![
            Tool::new::<List>("files_list", "List a folder, or show the size and date of one file.", json!({ "path": path }), &["path"])
                .only_looks(),
            Tool::new::<Copy>(
                "files_copy",
                "Copy files or folders into the folder to, which is made when missing. rename gives a single one a new name. \
Existing files are only replaced with overwrite.",
                json!({ "from": paths, "to": path, "rename": path, "overwrite": { "type": "boolean" } }),
                &["from", "to"],
            )
            .changes_nothing(),
            Tool::new::<ToClipboard>(
                "files_to_clipboard",
                "Put files or folders on the clipboard. ctrl+v then pastes them, for example into a chat or an email.",
                json!({ "paths": paths }),
                &["paths"],
            )
            .changes_nothing(),
        ],
    }
}

fn parse_all(name: &str, paths: &[String]) -> Result<Vec<Place>> {
    if paths.is_empty() || paths.len() > MOST_PATHS {
        return Err(invalid(format!("{name} must hold 1 to {MOST_PATHS} paths.")));
    }
    paths.iter().map(|path| Place::parse(path)).collect()
}

/// Something in the middle of the work that only the user can allow.
struct Wish {
    effect: Effect,
    what: String,
}

impl Ready for Wish {
    fn access(&self) -> Access {
        Access::Look
    }
    fn subject(&self, _call: &Call) -> Result<Subject> {
        Ok(Subject { what: self.what.clone(), effect: Some(self.effect), ..Subject::default() })
    }
    fn run(self: Box<Self>, _call: &Call) -> Result<Output> {
        Ok(Output::default())
    }
}

/// What of these lies on other computers. Touches nothing there.
fn away(call: &Call, places: &[Place]) -> Result<Vec<String>> {
    let away = places.iter().map(|place| place.on_network(call.platform()));
    away.filter_map(Result::transpose).collect()
}

/// A yes to one computer is no yes to another one that a link leads to by now.
pub(super) fn still_away(call: &Call, places: &[Place], before: &[String]) -> Result<()> {
    if away(call, places)? == before {
        return Ok(());
    }
    Err(Error::new(ErrorKind::Stale, "A link leads somewhere else since the user was asked. Nothing was done. Look again."))
}

/// Asks before anything on another computer is touched, and says what that was. Opening something there signs in
/// as the user, and whoever runs that computer may be able to use that.
pub(super) fn ask_to_leave(call: &Call, places: &[Place]) -> Result<Vec<String>> {
    let away = away(call, places)?;
    if !away.is_empty() {
        let mut what = away.clone();
        if what.len() > 1 {
            // A long list would hide the last ones. What counts is which computers they are on.
            for path in &mut what {
                *path = path.split('\\').take(4).collect::<Vec<_>>().join("\\");
            }
            what.sort();
            what.dedup();
        }
        call.allowed(&Wish { effect: Effect::Network, what: what.join(", ") }, None)?;
        call.check()?;
        still_away(call, places, &away)?;
    }
    Ok(away)
}

pub(super) fn find(call: &Call, places: &[Place]) -> Result<Vec<PathBuf>> {
    places.iter().map(|place| place.find(call.platform())).collect()
}

pub fn open<'a>(call: &Call<'a>) -> Result<Disk<'a>> {
    let config = &call.hub.config;
    let own: Vec<_> = config.own_files.iter().map(PathBuf::as_path).collect();
    let loose: Vec<_> = config.source.iter().chain(&config.secrets).map(PathBuf::as_path).collect();
    Disk::new(call.platform(), &own, &loose)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct List {
    path: String,
}

impl Task for List {
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        Place::parse(&self.path).map(drop)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let places = [Place::parse(&self.path)?];
        ask_to_leave(call, &places)?;
        let path = find(call, &places)?.remove(0);
        Ok(Output::text(open(call)?.list(&path, &mut || call.watch.check())?))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Copy {
    from: Vec<String>,
    to: String,
    rename: Option<String>,
    #[serde(default)]
    overwrite: bool,
}

/// What the user must allow before this may be carried out.
fn wishes(plan: &Plan) -> Vec<Wish> {
    let wish = |effect, names: &[String]| {
        let what = match names {
            [] => return None,
            [_, _, _, _, ..] => format!("{}, … ({})", names[..3].join(", "), names.len()),
            _ => names.join(", "),
        };
        Some(Wish { effect, what })
    };
    let startup = wish(Effect::Startup, if plan.runs_by_itself { &plan.targets } else { &[] });
    // Whoever lets it run by itself also lets it lie there.
    startup.or_else(|| wish(Effect::Install, &plan.runnable())).into_iter().chain(wish(Effect::Replace, &plan.replaced())).collect()
}

impl Task for Copy {
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        parse_all("from", &self.from)?;
        Place::parse(&self.to)?;
        match &self.rename {
            Some(_) if self.from.len() > 1 => Err(invalid("rename must be a plain name, for a single file or folder.")),
            Some(name) => check_new_name(name),
            None => Ok(()),
        }
    }
    fn run(self, call: &Call) -> Result<Output> {
        let mut places = parse_all("from", &self.from)?;
        places.push(Place::parse(&self.to)?);
        let away = ask_to_leave(call, &places)?;
        let mut from = find(call, &places)?;
        let to = from.split_off(self.from.len()).remove(0);
        let order = Order { from, to, rename: self.rename, overwrite: self.overwrite };

        let mut watch = || call.watch.check();
        let mut disk = open(call)?;
        let mut plan = disk.plan(&order, &mut watch)?;
        let wishes = if call.hub.config.mode == Mode::Safe { wishes(&plan) } else { Vec::new() };
        if !wishes.is_empty() {
            for wish in &wishes {
                call.allowed(wish, None)?;
            }
            // Minutes may have passed, and the yes was for what was there then.
            still_away(call, &places, &away)?;
            disk = open(call)?;
            let now = disk.plan(&order, &mut watch)?;
            let same = now.replaced() == plan.replaced() && now.runnable() == plan.runnable();
            if !same || now.runs_by_itself != plan.runs_by_itself {
                let text = "The files changed while the user was answering. Nothing was copied. Look again.";
                return Err(Error::new(ErrorKind::Stale, text));
            }
            plan = now;
        }
        match disk.carry_out(&plan, &mut watch) {
            Ok(()) => Ok(Output::text(report(&plan))),
            // As an answer, because it says what was done.
            Err(e) if e.kind == ErrorKind::Stopped => Ok(Output::error(e.message)),
            Err(e) => Err(e),
        }
    }
}

fn report(plan: &Plan) -> String {
    let mut lines = vec![format!("Copied {} files, {} bytes:", plan.files(), plan.bytes)];
    lines.extend(plan.targets.iter().cloned());
    let replaced = plan.replaced().len();
    if replaced > 0 {
        lines.push(format!("{replaced} of the files replaced an older one."));
    }
    if !plan.links.is_empty() {
        let named = plan.links.iter().take(MOST_LINKS).cloned().collect::<Vec<_>>().join(", ");
        lines.push(format!("Left out {} links, which lead somewhere else: {named}", plan.links.len()));
    }
    lines.join("\n")
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ToClipboard {
    paths: Vec<String>,
}

impl Task for ToClipboard {
    fn check(&self) -> Result<()> {
        parse_all("paths", &self.paths).map(drop)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let places = parse_all("paths", &self.paths)?;
        ask_to_leave(call, &places)?;
        let paths = find(call, &places)?;
        let disk = open(call)?;
        for path in &paths {
            disk.take(path)?;
        }
        let shown: Vec<_> = paths.iter().map(|path| show(path)).collect();
        call.check()?;
        call.platform().set_clipboard_files(&shown.iter().map(PathBuf::from).collect::<Vec<_>>())?;
        call.clipboard_written();
        Ok(Output::text(format!("On the clipboard, to paste with ctrl+v:\n{}", shown.join("\n"))))
    }
}
