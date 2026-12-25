//! Tools that use the mouse and the keyboard.

use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use super::{Call, Group, Output, Subject, Task, Tool, invalid, read};
use crate::files::{self, Opened};
use crate::find::label;
use crate::guard::{Deed, Goal, Guard};
use crate::hand::Combo;
use crate::mode::{self, Effect, Found, Place};
use crate::platform::{Element, ElementAction, Key, MouseButton, Point, Role, Root, Scope, Window, WindowId};
use crate::{Error, ErrorKind, Result, lock};

pub fn group() -> Group {
    let (reference, number) = (json!({ "type": "string" }), json!({ "type": "integer" }));
    Group {
        advice: "Every action waits until the screen is calm, so no pauses are needed. For long text or line breaks use desktop_set_value: \
desktop_type types key by key.\n\
Set effect when a step pays, deletes, sends to other people, installs, or changes security or an account. The user may be asked first. \
A no is final: do not look for another way.",
        tools: vec![
            Tool::new::<Click>(
                "desktop_click",
                "Click an element by ref_id, or a place on the screen by x and y. With window_id, only when that window is there.",
                json!({
                    "ref_id": reference,
                    "x": number,
                    "y": number,
                    "window_id": number,
                    "button": { "enum": ["left", "right", "middle"] },
                    "count": { "type": "integer", "description": "2 for a double click" },
                    "hold": { "type": "string", "description": "Keys held meanwhile: ctrl, shift, alt or ctrl+shift. ctrl selects one more" },
                }),
                &[],
            ),
            Tool::new::<Hover>(
                "desktop_hover",
                "Move the mouse over an element or place and leave it there, for a menu or hint that opens like that. Does not click.",
                json!({ "ref_id": reference, "x": number, "y": number, "window_id": number }),
                &[],
            ),
            Tool::new::<Type>(
                "desktop_type",
                "Type text key by key into an element, or into what has the focus. No line breaks.",
                json!({ "text": { "type": "string" }, "ref_id": reference }),
                &["text"],
            ),
            Tool::new::<SetValue>(
                "desktop_set_value",
                "Replace the whole text of a field at once.",
                json!({ "ref_id": reference, "value": { "type": "string" } }),
                &["ref_id", "value"],
            ),
            Tool::new::<Press>(
                "desktop_press",
                "Press keys together, such as ctrl+l, return or alt+f4. With window_id, that window comes to the front first.",
                json!({ "combo": { "type": "string" }, "window_id": number }),
                &["combo"],
            ),
            Tool::new::<Scroll>(
                "desktop_scroll",
                "Turn the mouse wheel over an element or place. In notches; negative goes up or left.",
                json!({ "ref_id": reference, "x": number, "y": number, "down": number, "right": number }),
                &[],
            ),
            Tool::new::<Drag>(
                "desktop_drag",
                "Drag with the left button.",
                json!({
                    "from": { "type": "object", "description": "{ref_id} or {x, y}" },
                    "to": { "type": "object", "description": "{ref_id} or {x, y}" },
                }),
                &["from", "to"],
            ),
            Tool::new::<Act>(
                "desktop_act",
                "Do something with an element without the mouse. press does what a click does, also when something covers it.",
                json!({ "ref_id": reference, "action": { "enum": ["press", "focus", "expand", "collapse", "select", "scroll_into_view"] } }),
                &["ref_id", "action"],
            ),
        ],
    }
}

/// Where a step goes: an element or a place, never both and never neither.
fn aim(reference: Option<&String>, x: Option<i32>, y: Option<i32>) -> Result<Aim<'_>> {
    match (reference, x, y) {
        (Some(reference), None, None) => Ok(Aim::Element(reference)),
        (None, Some(x), Some(y)) => Ok(Aim::Place(Point { x, y })),
        _ => Err(invalid("Pass either ref_id, or both x and y.")),
    }
}

enum Aim<'a> {
    Element(&'a str),
    Place(Point),
}

fn place(window: Option<&Window>) -> Place<'_> {
    window.map(|window| Place { app: &window.app, title: &window.title }).unwrap_or_default()
}

/// What was read to judge a step. Nothing when the app does not answer: then nobody knows what the step does.
fn if_readable<T>(read: Result<T>) -> Result<Option<T>> {
    match read {
        Ok(read) => Ok(Some(read)),
        Err(e) if matches!(e.kind, ErrorKind::Stopped | ErrorKind::Stale | ErrorKind::NotFound | ErrorKind::Denied) => Err(e),
        Err(_) => Ok(None),
    }
}

/// The element of a ref and what it lies in, as they are now. An app can give a button another name, and then a
/// click on it is not what the assistant meant.
fn as_it_is(call: &Call, reference: &str) -> Result<(WindowId, Option<Vec<Element>>)> {
    let (window, known) = call.session.element(reference)?;
    let path = if_readable(call.platform().path(known.id))?;
    if let Some(now) = path.as_ref().and_then(|path| path.first())
        && (now.role != known.role || (now.name != known.name && !mode::takes_text(now)))
    {
        let message = format!(
            "{reference} was {} when it was read, and is {} now. Nothing was done. Read again with desktop_find.",
            label(&known),
            label(now)
        );
        return Err(Error::new(ErrorKind::Stale, message));
    }
    Ok((window, path))
}

fn subject(window: Option<WindowId>, path: Option<&[Element]>, found: Option<Found>) -> Subject {
    let named = || path.unwrap_or_default().iter().map(|element| &element.name).find(|name| !name.trim().is_empty());
    let effect = found.as_ref().map(|found| found.effect);
    let what = found.map(|found| found.name).filter(|name| !name.is_empty()).or_else(|| named().cloned()).unwrap_or_default();
    Subject { what, window, effect, unread: path.is_none(), folder: None }
}

fn window_at(call: &Call, at: Point) -> Result<Option<WindowId>> {
    Ok(call.platform().window_at(at)?.filter(|window| !call.platform().is_own(*window)))
}

/// What a click here does going by what is written there, when the app names nothing at this place. Without
/// something to read with, it stays unknown.
fn effect_of_drawn(call: &Call, window: Option<WindowId>, path: &[Element], at: Point, place: &Place) -> Result<Option<Found>> {
    let Some(window) = window.filter(|_| mode::is_unnamed(path)) else { return Ok(None) };
    let writing = if_readable(read::writing_at(call, window, at))?.flatten();
    Ok(writing.and_then(|name| Some(Found { effect: mode::effect_of_writing(&name, place)?, name })))
}

fn only_for_the_user() -> Error {
    let text = "This is Zerzura itself or one of its files, which only the user may start or open. Nothing was done. Do not try another \
way. Tell the user what you need.";
    Error::new(ErrorKind::Denied, text)
}

/// What it does to open this in the File Explorer, where a name can stand for any program.
fn effect_of_opening(call: &Call, name: String, place: &Place) -> Result<Option<Found>> {
    match files::opened(place.title, &name, &super::files::open(call)?) {
        Opened::Harmless => Ok(None),
        Opened::Unknown => Ok(Some(Found { effect: Effect::Install, name })),
        Opened::Zerzura => Err(only_for_the_user()),
    }
}

/// What it does to confirm a path outside the File Explorer, such as in the address field of a window where a file is
/// chosen, or of a browser. A message that only mentions one is no path.
fn effect_of_path(call: &Call, text: &str) -> Result<Option<Found>> {
    let text = text.trim().trim_start_matches('"');
    let on_disk = matches!(text.as_bytes(), [letter, b':', b'\\' | b'/', ..] if letter.is_ascii_alphabetic());
    let whole = (on_disk || text.starts_with(['%', '\\', '/'])).then_some(text);
    // Browsers also know `view-source:file:`.
    let first = text.split_whitespace().next().unwrap_or_default();
    // A word such as `Profile:` has it too, so what stands around it counts.
    let is_address = |at: &usize| {
        let (before, rest) = first.as_bytes().split_at(*at);
        let follows = rest[5..].iter().any(|sign| matches!(sign, b'/' | b'\\' | b'%' | b':' | b'|'));
        rest[..5].eq_ignore_ascii_case(b"file:") && follows && before.last().is_none_or(|sign| *sign == b':')
    };
    let address = (0..first.len().saturating_sub(4)).find(is_address);
    let ways: Vec<&str> = whole.into_iter().chain(address.map(|start| &text[start..])).collect();
    if text.contains('\n') || ways.is_empty() {
        return Ok(None);
    }
    let (disk, closed) = (super::files::open(call)?, closed(call));
    let own: Vec<&Path> = closed.iter().map(PathBuf::as_path).collect();
    let all: Vec<Opened> = ways.into_iter().map(|way| files::named(way, &disk, &own)).collect();
    if all.contains(&Opened::Zerzura) {
        return Err(only_for_the_user());
    }
    Ok(all.contains(&Opened::Unknown).then(|| Found { effect: Effect::Security, name: text.to_owned() }))
}

/// What it does to fill in this text. Every app has its own way to confirm a path, so it is judged before that. It can
/// come in parts, so what the field holds already counts too.
pub(super) fn effect_of_filling_in(call: &Call, field: Option<&Element>, text: &str) -> Result<Option<Found>> {
    let before = field.filter(|field| mode::takes_text(field)).map_or("", |field| &field.value);
    let alone = effect_of_path(call, text)?;
    let whole = if before.is_empty() { None } else { effect_of_path(call, &format!("{before}{text}"))? };
    Ok(whole.or(alone))
}

/// A script in the address field of a browser runs on the page and can do there what the user can. It can be put together
/// from what `field` holds and this text.
fn effect_of_script(call: &Call, window: WindowId, goal: Goal, field: Option<&Element>, text: &str) -> Result<Option<Found>> {
    let held = field.filter(|field| mode::takes_text(field)).map_or("", |field| &field.value);
    let in_browser = || Ok(call.details(window)?.is_none_or(|window| mode::is_browser(&window.app)));
    if !mode::has_script(held, text) || !in_browser()? || call.hub.platform.is_on_site(goal) {
        return Ok(None);
    }
    Ok(Some(Found { effect: Effect::Security, name: format!("{held}{text}") }))
}

/// Zerzura's own files, and the folders whose programs run when the user signs in.
fn closed(call: &Call) -> Vec<PathBuf> {
    let own = call.hub.config.closed().into_iter().map(Path::to_path_buf);
    own.chain(call.platform().startup_folders().unwrap_or_default()).collect()
}

/// The window that tells where a step goes. Windows does not list a menu, which belongs to what is in front.
fn origin(call: &Call, window: Option<WindowId>, path: &[Element]) -> Result<Option<Window>> {
    let details = window.map(|window| call.details(window)).transpose()?.flatten();
    if details.is_some() || !path.iter().any(|element| matches!(element.role, Role::MenuItem | Role::Menu)) {
        return Ok(details);
    }
    let front = call.platform().foreground()?;
    Ok(front.map(|window| call.details(window)).transpose()?.flatten())
}

/// Whether this window lets the user choose a file. The list in there runs files like the File Explorer does.
fn chooses_file(controls: &[Element]) -> bool {
    controls.iter().any(mode::is_file_name)
}

/// Whether files that are shown in this window can be opened there. When it does not answer, that may be so.
fn shows_files(call: &Call, window: Option<&Window>) -> Result<bool> {
    match window {
        Some(window) if !place(Some(window)).shows_files() => {
            Ok(window.is_dialog && if_readable(controls(call, window.id))?.is_none_or(|controls| chooses_file(&controls)))
        }
        _ => Ok(true),
    }
}

/// What it does to accept the file name in such a window.
fn effect_of_accepting(call: &Call, controls: &[Element]) -> Result<Option<Found>> {
    for field in controls.iter().filter(|element| mode::is_file_name(element) && !element.value.trim().is_empty()) {
        let closed = closed(call);
        match files::named(&field.value, &super::files::open(call)?, &closed.iter().map(PathBuf::as_path).collect::<Vec<_>>()) {
            Opened::Harmless => {}
            Opened::Unknown => return Ok(Some(Found { effect: Effect::Security, name: field.value.clone() })),
            Opened::Zerzura => return Err(only_for_the_user()),
        }
    }
    Ok(None)
}

fn is_item(element: &Element) -> bool {
    matches!(element.role, Role::Option | Role::TreeItem | Role::Row | Role::Cell)
}

/// A folder in a list or a tree that may be Zerzura's own. What is pasted into it could become a part of Zerzura.
fn own_folder(call: &Call, path: &[Element]) -> Option<String> {
    let closed = closed(call);
    let closed: Vec<_> = closed.iter().map(PathBuf::as_path).collect();
    let is_own = |element: &&Element| is_item(element) && files::is_own_folder(&element.name, &closed);
    path.iter().find(is_own).map(|element| element.name.clone())
}

/// Zerzura's own folder, when it is in the window whose files are copied or moved. What is selected may be out of sight.
/// The desktop is no window that Windows lists, so there is no `origin` then.
fn effect_of_taking(call: &Call, window: Option<WindowId>, origin: Option<&Window>) -> Result<Option<Option<Found>>> {
    if origin.is_some_and(|window| !window.is_dialog && !place(Some(window)).shows_files()) {
        return Ok(Some(None));
    }
    let Some(controls) = window.map(|window| if_readable(controls(call, window))).transpose()?.flatten() else { return Ok(None) };
    if !place(origin).shows_files() && !chooses_file(&controls) {
        return Ok(Some(None));
    }
    let is_taken = |element: &&Element| element.states.focused || element.states.selected == Some(true);
    let around = || controls.iter().filter(is_taken).find_map(|element| around_own(call, std::slice::from_ref(element)));
    Ok(Some(own_folder(call, &controls).or_else(around).map(|name| Found { effect: Effect::Security, name })))
}

/// A folder in a list or a tree that may have Zerzura's own inside.
fn around_own(call: &Call, path: &[Element]) -> Option<String> {
    let closed = call.hub.config.closed();
    path.iter().find(|element| is_item(element) && files::may_hold_own(&element.name, &closed)).map(|element| element.name.clone())
}

/// What a click does with the files that are shown there. `place` is what is known of `origin`. The inner one is empty
/// when it does nothing with them, the outer one when that cannot be told because the window does not answer.
fn effect_on_files(
    call: &Call,
    origin: Option<&Window>,
    path: &[Element],
    place: &Place,
    is_double: bool,
) -> Result<Option<Option<Found>>> {
    if let Some(name) = mode::opened_by_menu(path) {
        return Ok(Some(shows_files(call, origin)?.then_some(Found { effect: Effect::Install, name })));
    }
    let in_menu = || path.iter().any(|element| element.role == Role::MenuItem);
    if mode::takes_files(path) && (place.shows_files() || in_menu()) {
        // A menu belongs to what is in front.
        let window = origin.map(|window| Ok(Some(window.id))).unwrap_or_else(|| call.platform().foreground())?;
        return effect_of_taking(call, window, origin);
    }
    if let Some(name) = mode::opened_by_button(path, place) {
        return Ok(Some(Some(Found { effect: Effect::Install, name })));
    }
    if let Some(name) = mode::file_in(path).filter(|_| is_double && place.shows_files())
        && let Some(found) = effect_of_opening(call, name, place)?
    {
        return Ok(Some(Some(found)));
    }
    if let Some(name) = mode::program_in(path).filter(|_| is_double) {
        return Ok(Some(Some(Found { effect: Effect::Install, name })));
    }
    if let Some(window) = origin.filter(|window| window.is_dialog && mode::accepts_file(path) && !place.shows_files()) {
        let controls = if_readable(controls(call, window.id))?;
        return controls.map(|controls| effect_of_accepting(call, &controls)).transpose();
    }
    let Some(name) = own_folder(call, path) else { return Ok(Some(None)) };
    Ok(Some(shows_files(call, origin)?.then_some(Found { effect: Effect::Security, name })))
}

/// Longer than the longest time that Windows lets the user choose for a double click.
const DOUBLE_CLICK: Duration = Duration::from_secs(1);

/// Where and when the left button was last used, on each desktop. Two quick clicks are a double click for every app,
/// also when they are two steps, or come from two sessions.
static CLICKS: Mutex<Vec<(Weak<Guard>, Instant, Point)>> = Mutex::new(Vec::new());

fn remember_click(call: &Call) {
    let Ok(at) = call.platform().pointer() else { return };
    let mut clicks = lock(&CLICKS);
    clicks.retain(|(desktop, _, _)| desktop.strong_count() > 0 && !std::ptr::eq(desktop.as_ptr(), &raw const *call.hub.platform));
    clicks.push((Arc::downgrade(&call.hub.platform), Instant::now(), at));
}

fn follows_click(call: &Call, is_there: impl Fn(Point) -> bool) -> bool {
    let is_recent = |(desktop, time, at): &(Weak<Guard>, Instant, Point)| {
        std::ptr::eq(desktop.as_ptr(), &raw const *call.hub.platform) && time.elapsed() < DOUBLE_CLICK && is_there(*at)
    };
    lock(&CLICKS).iter().any(is_recent)
}

/// Whether there was just a click at the same place, so that the next one makes it a double click.
fn is_second(call: &Call, path: &[Element], aim: Option<Point>) -> bool {
    let is_there = |at| aim.map_or_else(|| path.first().is_some_and(|element| element.bounds.contains(at)), |aim| are_near(aim, at));
    follows_click(call, is_there)
}

fn are_near(one: Point, other: Point) -> bool {
    (one.x - other.x).abs() < A_DRAG && (one.y - other.y).abs() < A_DRAG
}

/// What a click with the left button does there. The outer one is empty when that cannot be told because the window does
/// not answer.
fn effect_of_left(
    call: &Call,
    window: Option<WindowId>,
    path: &[Element],
    aim: Option<Point>,
    is_double: bool,
) -> Result<Option<Option<Found>>> {
    let origin = origin(call, window, path)?;
    let place = place(origin.as_ref());
    if let Some(found) = mode::effect_of_click(path, &place) {
        return Ok(Some(Some(found)));
    }
    if mode::leads_to_page_tools(path) && origin.as_ref().is_none_or(|window| mode::is_browser(&window.app)) {
        return Ok(Some(Some(Found { effect: Effect::Security, name: String::new() })));
    }
    let is_double = is_double || is_second(call, path, aim);
    Ok(match (effect_on_files(call, origin.as_ref(), path, &place, is_double)?, aim) {
        (Some(None), Some(at)) => Some(effect_of_drawn(call, window, path, at, &place)?),
        (found, _) => found,
    })
}

/// What another button does there, such as the right one, which opens a menu.
fn effect_of_other(call: &Call, window: Option<WindowId>, path: &[Element]) -> Result<Option<Option<Found>>> {
    let origin = origin(call, window, path)?;
    let place = place(origin.as_ref());
    if let Some(effect) = mode::effect_of_other_button(path, &place) {
        return Ok(Some(Some(Found { effect, name: String::new() })));
    }
    effect_on_files(call, origin.as_ref(), path, &place, false)
}

/// What becomes of a file that is dragged. It is moved, or copied to wherever it is let go.
fn effect_of_taking_away(call: &Call, window: Option<WindowId>, path: &[Element]) -> Result<Option<Option<Found>>> {
    let origin = origin(call, window, path)?;
    if !path.iter().any(is_item) || !shows_files(call, origin.as_ref())? {
        return Ok(Some(None));
    }
    let title = origin.as_ref().map_or("", |window| window.title.as_str());
    if let Some(name) = mode::file_in(path)
        && matches!(files::opened(title, &name, &super::files::open(call)?), Opened::Zerzura)
    {
        return Err(only_for_the_user());
    }
    if let Some(name) = own_folder(call, path).or_else(|| around_own(call, path)) {
        return Ok(Some(Some(Found { effect: Effect::Security, name })));
    }
    // All that is selected comes along.
    if path.iter().any(|element| is_item(element) && element.states.selected == Some(true)) {
        return effect_of_taking(call, window, origin.as_ref());
    }
    Ok(Some(None))
}

/// What can be clicked in a window, for a look only.
fn controls(call: &Call, window: WindowId) -> Result<Vec<Element>> {
    let all = call.platform().read(Root::Window(window), Scope::Interactive)?;
    call.platform().forget(&all.iter().map(|element| element.id).collect::<Vec<_>>());
    Ok(all)
}

#[derive(Deserialize, Clone, Copy)]
#[serde(rename_all = "lowercase")]
enum Button {
    Left,
    Right,
    Middle,
}

/// Keys that are down during a click.
#[derive(Deserialize)]
#[serde(untagged)]
enum Hold {
    /// Such as `ctrl+shift`.
    Joined(String),
    Each(Vec<String>),
}

impl Hold {
    fn keys(&self) -> Result<Vec<Key>> {
        let names: Vec<&str> = match self {
            Self::Joined(names) => names.split('+').collect(),
            Self::Each(names) => names.iter().map(String::as_str).collect(),
        };
        let mut keys = Vec::new();
        for name in names {
            match Combo::from_str(name).ok().as_ref().map(|combo| &combo.0[..]) {
                Some([key @ (Key::Control | Key::Shift | Key::Alt)]) if keys.contains(key) => {}
                Some([key @ (Key::Control | Key::Shift | Key::Alt)]) => keys.push(*key),
                _ => return Err(invalid(format!("hold takes only ctrl, shift and alt, such as ctrl or ctrl+shift, and not {name:?}."))),
            }
        }
        Ok(keys)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Click {
    ref_id: Option<String>,
    x: Option<i32>,
    y: Option<i32>,
    window_id: Option<u64>,
    button: Option<Button>,
    count: Option<u32>,
    hold: Option<Hold>,
}

impl Click {
    fn button(&self) -> MouseButton {
        match self.button {
            None | Some(Button::Left) => MouseButton::Left,
            Some(Button::Right) => MouseButton::Right,
            Some(Button::Middle) => MouseButton::Middle,
        }
    }
    fn keys(&self) -> Result<Vec<Key>> {
        self.hold.as_ref().map_or_else(|| Ok(Vec::new()), Hold::keys)
    }
}

/// What a click there does, however it is made. A key that is held can make it do what another button does, such as open a tab,
/// so both count.
fn subject_of_click(
    call: &Call,
    window: Option<WindowId>,
    path: Option<&[Element]>,
    aim: Option<Point>,
    button: MouseButton,
    is_double: bool,
    is_held: bool,
) -> Result<Subject> {
    let effect = match (path, button) {
        (Some(path), MouseButton::Left) => match effect_of_left(call, window, path, aim, is_double)? {
            Some(None) if is_held => effect_of_other(call, window, path)?,
            effect => effect,
        },
        (_, MouseButton::Right | MouseButton::Middle) => effect_of_other(call, window, path.unwrap_or_default())?,
        (None, _) => None,
    };
    let (unread, found) = (path.is_none() || effect.is_none(), effect.flatten());
    // The list below the address holds what was typed, and a click there goes to it too.
    let script = match (window, call.focused()) {
        (Some(window), Some(focused)) if found.is_none() && !unread => effect_of_script(call, window, Goal::Focus, Some(&focused), "")?,
        _ => None,
    };
    Ok(Subject { unread, ..subject(window, path, found.or(script)) })
}

/// Brings the window that is named to the front, and tells it and what is at the place now. That has to be the same window.
fn enter_at(call: &Call, window_id: Option<u64>, at: Point) -> Result<(Option<WindowId>, Option<WindowId>)> {
    let window = window_id.map(|id| call.window(Some(id), None)).transpose()?;
    if let Some(window) = window {
        call.enter(window)?;
    }
    // Only now is there what will be clicked.
    let there = call.platform().window_at(at)?;
    match window {
        Some(_) if there != window => {
            let message = format!("Something else covers {},{} of that window. Nothing was clicked. Take a screenshot.", at.x, at.y);
            return Err(Error::new(ErrorKind::Covered, message));
        }
        Some(_) => {}
        None => call.is_still_there(there)?,
    }
    Ok((window, there))
}

impl Task for Click {
    fn check(&self) -> Result<()> {
        if self.count.is_some_and(|count| !(1..=3).contains(&count)) {
            return Err(invalid("count must be 1 to 3."));
        }
        self.keys()?;
        aim(self.ref_id.as_ref(), self.x, self.y).map(drop)
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        let (window, path) = match aim(self.ref_id.as_ref(), self.x, self.y)? {
            Aim::Element(reference) => {
                let (window, path) = as_it_is(call, reference)?;
                (Some(window), path)
            }
            Aim::Place(at) => {
                let named = self.window_id.map(|id| call.window(Some(id), None)).transpose()?;
                if let Some(window) = named {
                    call.enter(window)?;
                }
                // Zerzura's own windows are refused later.
                match window_at(call, at)? {
                    Some(window) => (named.or(Some(window)), if_readable(call.platform().path_at(at))?),
                    None => (named, Some(Vec::new())),
                }
            }
        };
        let aim = self.x.zip(self.y).map(|(x, y)| Point { x, y });
        let is_double = self.count.is_some_and(|count| count > 1);
        subject_of_click(call, window, path.as_deref(), aim, self.button(), is_double, !self.keys()?.is_empty())
    }
    fn run(self, call: &Call) -> Result<Output> {
        let (button, keys) = (self.button(), self.keys()?);
        // With a key held, it can open a tab like the middle button, and more is refused for that one.
        let deed = Deed::Click(if button == MouseButton::Left && !keys.is_empty() { MouseButton::Middle } else { button });
        let count = self.count.unwrap_or(1);
        match aim(self.ref_id.as_ref(), self.x, self.y)? {
            Aim::Element(reference) => {
                let (window, element) = call.session.element(reference)?;
                call.hub.platform.check_deed(Some(window), deed, Goal::Element(element.id))?;
                call.named(window);
                call.hand().click_holding(window, &element, button, count, &keys)?;
            }
            Aim::Place(at) => {
                let (window, there) = enter_at(call, self.window_id, at)?;
                call.hub.platform.check_deed(there, deed, Goal::Place(at))?;
                call.hand().click_at_holding(window, at, button, count, &keys)?;
            }
        }
        if count == 1 {
            call.hub.platform.clicked();
        }
        if button == MouseButton::Left {
            remember_click(call);
        }
        Ok(Output::text("Clicked."))
    }
}

/// How long the pointer has to rest before Windows shows a hint, and a little more.
const TO_REST: Duration = Duration::from_millis(600);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Hover {
    ref_id: Option<String>,
    x: Option<i32>,
    y: Option<i32>,
    window_id: Option<u64>,
}

impl Task for Hover {
    fn check(&self) -> Result<()> {
        aim(self.ref_id.as_ref(), self.x, self.y).map(drop)
    }
    /// Nothing is done with what lies there, so the user is not asked. It only must be what the assistant means.
    fn subject(&self, call: &Call) -> Result<Subject> {
        let window = match aim(self.ref_id.as_ref(), self.x, self.y)? {
            Aim::Element(reference) => Some(as_it_is(call, reference)?.0),
            Aim::Place(at) => self.window_id.map_or_else(|| window_at(call, at), |id| call.window(Some(id), None).map(Some))?,
        };
        Ok(Subject { window, ..Subject::default() })
    }
    fn run(self, call: &Call) -> Result<Output> {
        // It opens the next menu from an entry of one, which a click could do too.
        match aim(self.ref_id.as_ref(), self.x, self.y)? {
            Aim::Element(reference) => {
                let (window, element) = call.session.element(reference)?;
                call.hub.platform.check_deed(Some(window), Deed::Hover, Goal::Element(element.id))?;
                call.named(window);
                call.hand().hover(window, &element)?;
            }
            Aim::Place(at) => {
                let (window, there) = enter_at(call, self.window_id, at)?;
                call.hub.platform.check_deed(there, Deed::Hover, Goal::Place(at))?;
                call.hand().hover_at(window, at)?;
            }
        }
        call.cancel.sleep(TO_REST)?;
        Ok(Output::text("The mouse is there now."))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Type {
    text: String,
    ref_id: Option<String>,
}

/// Puts the cursor into the element, and makes sure that it went there.
pub(super) fn focus(call: &Call, window: WindowId, element: &Element) -> Result<()> {
    call.reveal(window, element)?;
    call.check()?;
    match call.platform().act(element.id, &ElementAction::Focus) {
        Ok(()) if has_focus(call, element)? => Ok(()),
        Ok(()) => click_for_focus(call, window, element),
        Err(e) if matches!(e.kind, ErrorKind::Unsupported | ErrorKind::Failed) => click_for_focus(call, window, element),
        Err(e) => Err(e),
    }
}

fn click_for_focus(call: &Call, window: WindowId, element: &Element) -> Result<()> {
    call.hub.platform.check_deed(Some(window), Deed::Click(MouseButton::Left), Goal::Element(element.id))?;
    call.hand().click(window, element, MouseButton::Left, 1)?;
    call.hub.platform.clicked();
    remember_click(call);
    if has_focus(call, element)? {
        return Ok(());
    }
    Err(Error::new(ErrorKind::Failed, "The field did not take the focus, so nothing was typed. Try desktop_set_value."))
}

/// Some apps give the focus to a part or a frame of the field, so touching it is enough. Unknown counts as yes.
fn has_focus(call: &Call, element: &Element) -> Result<bool> {
    let Some(focused) = call.focused() else { return Ok(true) };
    let place = call.platform().locate(element.id)?;
    Ok(!focused.bounds.intersect(&place).is_empty())
}

impl Task for Type {
    fn check(&self) -> Result<()> {
        if self.text.contains(['\n', '\r']) {
            return Err(invalid(
                "Line breaks cannot be typed. Use desktop_set_value, or type line by line with desktop_press return or shift+return in between.",
            ));
        }
        if self.text.is_empty() {
            return Err(invalid("text is empty. To empty a field, use desktop_set_value."));
        }
        Ok(())
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        let (window, target) = match &self.ref_id {
            Some(reference) => {
                let (window, path) = as_it_is(call, reference)?;
                (Some(window), path)
            }
            None => (call.platform().foreground()?, if_readable(call.focus())?.map(|focused| focused.into_iter().collect())),
        };
        // In a dialog a letter presses a button. A single one is hardly ever text.
        let known = target.as_ref().and_then(|path| path.first());
        let on_files = window.map(|window| call.details(window)).transpose()?.is_some_and(|details| place(details.as_ref()).shows_files());
        let in_menu = || {
            let window = window.and_then(|window| call.details(window).ok().flatten());
            window.is_some_and(|window| call.hub.platform.has_menu(window.pid))
        };
        let as_keys = known.is_some_and(mode::takes_letters_as_keys)
            || in_menu()
            || (on_files && target.is_some() && !known.is_some_and(mode::takes_text))
            || (self.text.chars().count() == 1 && target.is_some() && !known.is_some_and(mode::takes_text));
        let goal = self.ref_id.as_ref().map(|reference| call.session.element(reference)).transpose()?;
        let goal = goal.map_or(Goal::Focus, |(_, element)| Goal::Element(element.id));
        let script = window.map(|window| effect_of_script(call, window, goal, known, &self.text)).transpose()?.flatten();
        let mut found = effect_of_filling_in(call, known, &self.text)?.or(script);
        if as_keys && let Some(window) = window {
            let keys = self.text.chars().map(|letter| if letter == ' ' { Key::Space } else { Key::Char(letter) });
            match effect_of_each(call, window, keys.map(|key| vec![key]), known)? {
                Some(effect) => found = effect.or(found),
                None => return Ok(Subject { unread: true, ..subject(Some(window), target.as_deref(), found) }),
            }
        }
        Ok(subject(window, target.as_deref(), found))
    }
    fn run(self, call: &Call) -> Result<Output> {
        match &self.ref_id {
            Some(reference) => {
                let (window, element) = call.session.element(reference)?;
                let check = |goal| call.hub.platform.check_deed(Some(window), Deed::Type(&self.text), goal);
                check(Goal::Element(element.id))?;
                focus(call, window, &element)?;
                check(Goal::Focus)?;
            }
            None => {
                let window = call.platform().foreground()?;
                call.keys_are_not_anothers(window)?;
                call.hub.platform.check_deed(window, Deed::Type(&self.text), Goal::Focus)?;
            }
        }
        call.hand().type_text(&self.text)?;
        Ok(Output::text("Typed."))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetValue {
    ref_id: String,
    value: String,
}

impl Task for SetValue {
    fn subject(&self, call: &Call) -> Result<Subject> {
        let found = effect_of_filling_in(call, None, &self.value)?;
        let (window, path) = as_it_is(call, &self.ref_id)?;
        let goal = Goal::Element(call.session.element(&self.ref_id)?.1.id);
        let found = found.or(effect_of_script(call, window, goal, None, &self.value)?);
        Ok(subject(Some(window), path.as_deref(), found))
    }
    fn run(self, call: &Call) -> Result<Output> {
        let (window, element) = call.session.element(&self.ref_id)?;
        call.hub.platform.check_deed(Some(window), Deed::Type(&self.value), Goal::Element(element.id))?;
        // The user should see what is filled in.
        call.reveal(window, &element)?;
        call.check()?;
        call.platform().act(element.id, &ElementAction::SetValue(self.value))?;
        Ok(Output::text("Set."))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Press {
    combo: String,
    window_id: Option<u64>,
}

/// What the first of these keys that does anything would do. The inner one is empty when none of them does, the
/// outer one when that cannot be told because the window does not answer.
fn effect_of_each(
    call: &Call,
    window: WindowId,
    all: impl IntoIterator<Item = Vec<Key>>,
    focused: Option<&Element>,
) -> Result<Option<Option<Found>>> {
    let details = call.details(window)?;
    let place = place(details.as_ref());
    let writes = focused.is_some_and(mode::takes_text);
    let is_dialog = details.as_ref().is_none_or(|window| window.is_dialog) && !place.shows_files();
    let name = || focused.map(|focused| focused.name.clone()).unwrap_or_default();
    let mut buttons = None;
    for keys in all {
        if let Some(found) = mode::effect_of_keys(&keys, focused, &place) {
            return Ok(Some(Some(found)));
        }
        let chooses_them = || {
            let browser = details.as_ref().filter(|window| mode::is_browser(&window.app));
            browser.is_some_and(|browser| {
                mode::opens_page_tools(&keys) || call.hub.platform.may_choose_page_tools(browser.pid, &keys, focused)
            })
        };
        if chooses_them() {
            return Ok(Some(Some(Found { effect: Effect::Security, name: "Developer Tools".into() })));
        }
        let (opened, may_choose) = (mode::opened_by_keys(&keys, focused, &place), mode::may_choose(&keys, focused));
        let own = || own_folder(call, focused.map(std::slice::from_ref).unwrap_or_default());
        if place.shows_files() {
            if may_choose {
                return Ok(Some(Some(Found { effect: Effect::Install, name: name() })));
            }
            if let Some(name) = own().filter(|_| opened.is_none() && !mode::only_moves(&keys)) {
                return Ok(Some(Some(Found { effect: Effect::Security, name })));
            }
        }
        if let ([.., Key::Enter], Some(focused)) = (&keys[..], focused.filter(|_| !place.shows_files())) {
            let found = if writes {
                effect_of_path(call, &focused.value)?.or(effect_of_script(call, window, Goal::Focus, Some(focused), "")?)
            } else {
                mode::program_in(std::slice::from_ref(focused)).map(|name| Found { effect: Effect::Install, name })
            };
            if found.is_some() {
                return Ok(Some(found));
            }
        }
        let presses =
            matches!(keys[..], [.., Key::Enter | Key::Space]) && focused.is_some_and(|it| mode::takes_files(std::slice::from_ref(it)));
        let in_list = focused.is_some_and(|focused| is_item(focused) || focused.role == Role::MenuItem);
        if (presses || mode::take_files(&keys)) && !writes && (place.shows_files() || in_list) {
            match effect_of_taking(call, Some(window), details.as_ref())? {
                Some(None) => {}
                effect => return Ok(effect),
            }
        }
        let letter = mode::letter_of(&keys).filter(|(_, everywhere)| *everywhere || !writes);
        let accepts = is_dialog && (may_choose || mode::may_accept_file(&keys, focused));
        if opened.is_none() && letter.is_none() && !accepts && !mode::may_agree(&keys, focused, &place) {
            continue;
        }
        if buttons.is_none() {
            buttons = if_readable(controls(call, window))?;
        }
        let Some(buttons) = &buttons else { return Ok(None) };
        // A new name is typed on top of the file that gets it. No name has these signs, but a path does.
        let renames = |field: &Element| {
            let is_below =
                |item: &Element| item.role == Role::Option && !item.states.offscreen && item.bounds.contains(field.bounds.center());
            writes && !field.value.contains(['/', '\\', ':']) && buttons.iter().any(is_below)
        };
        if let Some(name) = opened.filter(|_| !focused.is_some_and(renames))
            && let Some(found) = effect_of_opening(call, name.clone(), &place)?
                .or_else(|| (writes && !files::is_exact(&name)).then_some(Found { effect: Effect::Install, name }))
        {
            return Ok(Some(Some(found)));
        }
        if is_dialog && chooses_file(buttons) {
            if may_choose {
                return Ok(Some(Some(Found { effect: Effect::Install, name: name() })));
            }
            if let Some(found) = effect_of_accepting(call, buttons)?.or_else(|| Some(Found { effect: Effect::Security, name: own()? })) {
                return Ok(Some(Some(found)));
            }
            // The menu of a file may be open, and then Windows still tells that the file has the focus.
            if focused.is_some_and(|focused| matches!(focused.role, Role::Option | Role::Row | Role::Cell)) && keys.ends_with(&[Key::Enter])
            {
                return Ok(Some(Some(Found { effect: Effect::Install, name: name() })));
            }
        }
        let found = match letter {
            Some((letter, _)) => mode::effect_of_letter(letter, buttons, &place),
            None => mode::effect_of_agreeing(buttons, &place),
        };
        if found.is_some() {
            return Ok(Some(found));
        }
    }
    Ok(Some(None))
}

impl Press {
    fn enter(&self, call: &Call) -> Result<Option<WindowId>> {
        let Some(id) = self.window_id else { return call.platform().foreground() };
        let window = call.window(Some(id), None)?;
        call.enter(window)?;
        Ok(Some(window))
    }
}

impl Task for Press {
    fn check(&self) -> Result<()> {
        Combo::from_str(&self.combo).map(drop)
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        let keys = Combo::from_str(&self.combo)?.0;
        let window = self.enter(call)?.filter(|window| !call.platform().is_own(*window));
        let focus = if_readable(call.focus())?;
        let focused = focus.as_ref().and_then(Option::as_ref);
        let (mut found, mut unread) = (None, focus.is_none() && mode::depends_on_focus(&keys));
        if let Some(window) = window {
            let pasted = if mode::pastes(&keys) { call.platform().clipboard_text()? } else { None };
            match effect_of_each(call, window, [keys], focused)? {
                Some(effect) => found = effect,
                None => unread = true,
            }
            if let (None, Some(text)) = (&found, pasted) {
                found = effect_of_filling_in(call, focused, &text)?;
                found = found.or(effect_of_script(call, window, Goal::Focus, focused, &text)?);
            }
        }
        let name = found.as_ref().map(|found| &found.name).or(focused.map(|focused| &focused.name)).filter(|name| !name.is_empty());
        let what = name.map_or_else(|| self.combo.clone(), |name| format!("{}: {name}", self.combo));
        Ok(Subject { what, window, effect: found.map(|found| found.effect), unread, folder: None })
    }
    fn run(self, call: &Call) -> Result<Output> {
        let combo = Combo::from_str(&self.combo)?;
        let window = self.enter(call)?;
        if self.window_id.is_none() {
            call.keys_are_not_anothers(window)?;
        }
        let holds = |key: Key| combo.0.iter().rev().skip(1).any(|held| *held == key);
        let last = combo.0.last().copied();
        let copies = holds(Key::Control) && matches!(last, Some(Key::Char('c' | 'C' | 'x' | 'X') | Key::Insert));
        call.hub.platform.check_deed(window, Deed::Press(&combo.0), Goal::Focus)?;
        if mode::pastes(&combo.0) {
            call.clipboard_is_mine()?;
            call.hub.platform.check_paste()?;
        }
        call.hand().press(&combo)?;
        if copies {
            call.clipboard_written();
        }
        Ok(Output::text("Pressed."))
    }
}

/// The middle of the part of the element that can be seen.
fn middle(call: &Call, reference: &str) -> Result<(WindowId, Point)> {
    let (window, element) = call.session.element(reference)?;
    call.reveal(window, &element)?;
    let visible = |call: &Call| -> Result<_> {
        let mut place = call.platform().locate(element.id)?;
        if let Some(details) = call.details(window)? {
            place = place.intersect(&details.bounds);
        }
        Ok(place)
    };
    let mut place = visible(call)?;
    if place.is_empty() {
        call.check()?;
        call.platform().act(element.id, &ElementAction::ScrollIntoView)?;
        place = visible(call)?;
    }
    if place.is_empty() {
        return Err(Error::new(ErrorKind::Covered, format!("{reference} is outside the visible part of its window. Nothing was done.")));
    }
    Ok((window, place.center()))
}

/// A place on the screen for the mouse, with the right window in front.
fn reach(call: &Call, aim: Aim) -> Result<Point> {
    match aim {
        Aim::Element(reference) => middle(call, reference).map(|(_, at)| at),
        Aim::Place(at) => {
            call.is_still_there(call.platform().window_at(at)?)?;
            Ok(at)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Scroll {
    ref_id: Option<String>,
    x: Option<i32>,
    y: Option<i32>,
    #[serde(default)]
    down: i32,
    #[serde(default)]
    right: i32,
}

impl Task for Scroll {
    fn check(&self) -> Result<()> {
        if (self.down, self.right) == (0, 0) || !(-100..=100).contains(&self.down) || !(-100..=100).contains(&self.right) {
            return Err(invalid("Pass down or right, from -100 to 100."));
        }
        aim(self.ref_id.as_ref(), self.x, self.y).map(drop)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let at = reach(call, aim(self.ref_id.as_ref(), self.x, self.y)?)?;
        call.hand().scroll(at, -self.down, self.right)?;
        Ok(Output::text("Scrolled."))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct End {
    ref_id: Option<String>,
    x: Option<i32>,
    y: Option<i32>,
}

impl End {
    fn aim(&self) -> Result<Aim<'_>> {
        aim(self.ref_id.as_ref(), self.x, self.y)
    }
}

/// In pixels. What moves less than this is a click for most apps.
const A_DRAG: i32 = 10;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Drag {
    from: End,
    to: End,
}

impl Task for Drag {
    fn check(&self) -> Result<()> {
        self.from.aim()?;
        self.to.aim().map(drop)
    }
    fn subject(&self, call: &Call) -> Result<Subject> {
        let end = |end: &End| -> Result<_> {
            Ok(match end.aim()? {
                Aim::Element(reference) => {
                    let (window, path) = as_it_is(call, reference)?;
                    let middle = path.as_ref().and_then(|path| path.first()).map(|element| element.bounds.center());
                    (Some(window), path, middle)
                }
                Aim::Place(at) => match window_at(call, at)? {
                    Some(window) => (Some(window), if_readable(call.platform().path_at(at))?, Some(at)),
                    None => (None, Some(Vec::new()), Some(at)),
                },
            })
        };
        let ((window, path, from), (over, onto, to)) = (end(&self.from)?, end(&self.to)?);
        let mut effect = Some(None);
        if let (Some(path), Some(from), Some(to)) = (&path, from, to) {
            // A button that is let go where it was pressed was clicked.
            let near = are_near(from, to);
            let inside =
                |element: &Element| matches!(element.role, Role::Button | Role::MenuItem | Role::Link) && element.bounds.contains(to);
            let aim = self.from.x.map(|_| from);
            // Windows counts a double click when the button goes down, wherever it is let go.
            if near || path.iter().any(inside) || is_second(call, path, aim) {
                effect = effect_of_left(call, window, path, aim, false)?;
            }
            if !near && matches!(effect, Some(None)) {
                effect = effect_of_taking_away(call, window, path)?;
            }
        }
        let (unread, mut found) = (effect.is_none(), effect.flatten());
        // A program opens what is dropped on it, but nothing is dropped on itself.
        let first = |path: &Option<Vec<Element>>| path.as_ref().and_then(|path| path.first()).map(|item| (item.name.clone(), item.bounds));
        let is_itself = first(&path).is_some_and(|item| Some(item) == first(&onto));
        if let (Some(onto), false) = (&onto, is_itself) {
            let origin = origin(call, over, onto)?;
            let place = place(origin.as_ref());
            if (place.shows_files() || onto.iter().any(is_item)) && shows_files(call, origin.as_ref())? {
                let own = || own_folder(call, onto).map(|name| Found { effect: Effect::Security, name });
                let opened = mode::file_in(onto).map(|name| effect_of_opening(call, name, &place)).transpose()?.flatten();
                found = found.or(opened).or_else(own);
            }
        }
        let unread = unread || path.is_none() || onto.is_none() || to.is_none();
        Ok(Subject { unread, ..subject(window, path.as_deref(), found) })
    }
    fn run(self, call: &Call) -> Result<Output> {
        // Last the start, so its window is the one in front.
        let to = reach(call, self.to.aim()?)?;
        let from = reach(call, self.from.aim()?)?;
        call.hub.platform.check_drag(from, to)?;
        call.hand().drag(from, to, MouseButton::Left)?;
        remember_click(call);
        Ok(Output::text("Dragged."))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Press,
    Focus,
    Expand,
    Collapse,
    Select,
    ScrollIntoView,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Act {
    ref_id: String,
    action: Action,
}

/// Does what a click does, so the same is checked before.
fn press(call: &Call, window: WindowId, element: &Element) -> Result<Output> {
    let guard = &call.hub.platform;
    guard.check_deed(Some(window), Deed::Click(MouseButton::Left), Goal::Element(element.id))?;
    // An entry closes its menu. Whatever else is pressed without the mouse leaves an open menu as it is.
    let is_entry = element.role == Role::MenuItem
        && if_readable(call.platform().path(element.id))?.is_some_and(|path| mode::page_around(&path).is_none());
    call.reveal(window, element)?;
    call.check()?;
    let is_done = call.hand().press_element(window, element.id)?;
    if is_entry {
        guard.clicked();
    }
    Ok(Output::text(match is_done {
        true => "Pressed.",
        false => "Pressed, but the app is still busy with it, most often because it shows a dialog. Look at the screen before you go on.",
    }))
}

impl Task for Act {
    fn subject(&self, call: &Call) -> Result<Subject> {
        let (window, path) = as_it_is(call, &self.ref_id)?;
        if let Action::Press = self.action {
            // Apps open a file or a program when its entry is pressed like this, as a double click does.
            return subject_of_click(call, Some(window), path.as_deref(), None, MouseButton::Left, true, false);
        }
        let known = path.as_deref().unwrap_or_default();
        let mut found = own_folder(call, known).map(|name| Found { effect: Effect::Security, name });
        if found.is_some() && !shows_files(call, call.details(window)?.as_ref())? {
            found = None;
        }
        Ok(subject(Some(window), path.as_deref(), found))
    }
    fn run(self, call: &Call) -> Result<Output> {
        let (window, element) = call.session.element(&self.ref_id)?;
        let action = match self.action {
            Action::Press => return press(call, window, &element),
            Action::Focus => ElementAction::Focus,
            Action::Expand => ElementAction::Expand,
            Action::Collapse => ElementAction::Collapse,
            Action::Select => ElementAction::Select,
            Action::ScrollIntoView => ElementAction::ScrollIntoView,
        };
        call.hub.platform.check_deed(Some(window), Deed::Act, Goal::Element(element.id))?;
        call.reveal(window, &element)?;
        call.check()?;
        call.platform().act(element.id, &action)?;
        Ok(Output::text("Done."))
    }
}
