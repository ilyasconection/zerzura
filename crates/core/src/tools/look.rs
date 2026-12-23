//! Tools that look at the screen.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::json;

use super::{Access, Call, Group, Output, Part, Task, Tool, invalid, picture};
use crate::find::{Query, matching, whole_first};
use crate::platform::{Display, Element, Image, Rect, Role, Root, Scope, Window, WindowId};
use crate::settle::Calm;
use crate::{Error, ErrorKind, Result};

/// A page can hold thousands of elements. What is left out is counted.
const MOST_LINES: usize = 400;
pub(super) const LOOK_AGAIN: Duration = Duration::from_millis(120);
/// With this few elements a window is hardly more than its frame: most of what it shows is only drawn.
const HARDLY_ANY: usize = 10;
/// A window opens a moment before what is in it, so nothing found is looked for again this long.
pub(super) const TO_APPEAR: Duration = Duration::from_millis(1500);

pub fn group() -> Group {
    let window = json!({ "type": "integer" });
    let app = json!({ "type": "string", "description": "Program or title, when only one window fits" });
    Group {
        advice: "desktop_find returns matching elements, one per line with a ref such as @s1:e4. It is much lighter than desktop_snapshot. \
STALE_REF means: read again.",
        tools: vec![
            Tool::new::<ListWindows>(
                "desktop_list_windows",
                "List open windows, front to back, with their window_id. Also the screens, when there are several.",
                json!({ "app": { "type": "string" } }),
                &[],
            )
            .only_looks(),
            Tool::new::<Find>(
                "desktop_find",
                "Find elements in a window (default: the one in front). Returns one line each: ref, role, name, place.",
                json!({
                    "window_id": window,
                    "app": app,
                    "root": { "type": "string", "description": "Ref to search inside" },
                    "role": { "type": "string", "description": "button, link, textfield, checkbox, menuitem, option, tab, text, …" },
                    "name": { "type": "string" },
                    "text": { "type": "string", "description": "In the name or the value" },
                    "value": { "type": "string" },
                    "native_id": { "type": "string" },
                    "exact": { "type": "boolean", "description": "Whole text, not a part" },
                    "everything": { "type": "boolean", "description": "Also plain text, images and containers" },
                    "limit": { "type": "integer", "default": 30 },
                }),
                &[],
            )
            .only_looks(),
            Tool::new::<Snapshot>(
                "desktop_snapshot",
                "List all elements of a window (default: the one in front) with refs.",
                json!({ "window_id": window, "app": app, "everything": { "type": "boolean", "description": "Also plain text, images and containers" } }),
                &[],
            )
            .only_looks(),
            Tool::new::<Screenshot>(
                "desktop_screenshot",
                "Picture of the screen, of an area, or of one window even when it is covered. Default: the screen with your window.",
                json!({
                    "window_id": window,
                    "area": { "type": "object", "description": "{x, y, width, height}" },
                    "screen": { "type": "integer", "description": "Number from desktop_list_windows" },
                }),
                &[],
            )
            .only_looks(),
            Tool::new::<Wait>(
                "desktop_wait",
                "Wait until a text, element name or window title appears, or is gone. With none of these: until the screen is calm.",
                json!({
                    "window_id": window,
                    "app": app,
                    "text": { "type": "string" },
                    "name": { "type": "string" },
                    "title": { "type": "string", "description": "Part of a window title" },
                    "gone": { "type": "boolean" },
                    "timeout_ms": { "type": "integer", "default": 10000 },
                }),
                &[],
            )
            .only_looks(),
        ],
    }
}

pub fn line(window: &Window) -> String {
    let b = &window.bounds;
    let mut line = format!("{} {} {:?} {},{} {}x{}", window.id.0, window.app, window.title, b.left, b.top, b.width(), b.height());
    for (is, word) in [(window.focused, " in front"), (window.minimized, " minimized"), (window.elevated, " administrator")] {
        if is {
            line += word;
        }
    }
    line
}

pub fn lines(windows: &[&Window]) -> String {
    windows.iter().map(|window| line(window)).collect::<Vec<_>>().join("\n")
}

/// By program name, then by a part of it, then by title: an app can have another name on the screen than its file.
pub fn of_app<'a>(windows: &'a [Window], app: &str) -> Vec<&'a Window> {
    let wanted = app.trim().to_lowercase();
    let wanted = wanted.strip_suffix(".exe").unwrap_or(&wanted);
    let name = |window: &Window| {
        let name = window.app.to_lowercase();
        name.strip_suffix(".exe").map(str::to_owned).unwrap_or(name)
    };
    let tests: [&dyn Fn(&Window) -> bool; 3] =
        [&|w| name(w) == wanted, &|w| name(w).contains(wanted), &|w| w.title.to_lowercase().contains(wanted)];
    tests.iter().map(|test| windows.iter().filter(|w| test(w)).collect::<Vec<_>>()).find(|found| !found.is_empty()).unwrap_or_default()
}

pub(super) fn role(name: &str) -> Result<Role> {
    const ROLES: [Role; 35] = [
        Role::Button,
        Role::Link,
        Role::TextField,
        Role::CheckBox,
        Role::RadioButton,
        Role::ComboBox,
        Role::MenuItem,
        Role::Menu,
        Role::MenuBar,
        Role::Option,
        Role::List,
        Role::Tab,
        Role::TabList,
        Role::TreeItem,
        Role::Tree,
        Role::Slider,
        Role::Spinner,
        Role::Document,
        Role::Text,
        Role::Image,
        Role::Group,
        Role::Pane,
        Role::Window,
        Role::ToolBar,
        Role::StatusBar,
        Role::ScrollBar,
        Role::Table,
        Role::Row,
        Role::Cell,
        Role::Header,
        Role::ProgressBar,
        Role::Tooltip,
        Role::Separator,
        Role::TitleBar,
        Role::Other,
    ];
    let written = |role: &Role| json!(role).as_str().unwrap_or_default().to_owned();
    let wanted = name.trim().to_lowercase();
    ROLES
        .into_iter()
        .find(|role| written(role) == wanted)
        .ok_or_else(|| invalid(format!("There is no role {name:?}. Roles: {}.", ROLES.iter().map(written).collect::<Vec<_>>().join(", "))))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ListWindows {
    app: Option<String>,
}

impl Task for ListWindows {
    fn access(&self) -> Access {
        Access::Look
    }
    fn run(self, call: &Call) -> Result<Output> {
        let windows = call.platform().windows()?;
        let found = match &self.app {
            Some(app) => of_app(&windows, app),
            None => windows.iter().collect(),
        };
        let mut text = if found.is_empty() { "No such window is open.".into() } else { lines(&found) };
        let displays = call.platform().displays()?;
        if displays.len() > 1 {
            for display in displays {
                let (b, main) = (display.bounds, if display.primary { " main" } else { "" });
                text += &format!("\nscreen {} {},{} {}x{}{main}", display.index, b.left, b.top, b.width(), b.height());
            }
        }
        Ok(Output::text(text))
    }
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Find {
    window_id: Option<u64>,
    app: Option<String>,
    root: Option<String>,
    role: Option<String>,
    name: Option<String>,
    text: Option<String>,
    value: Option<String>,
    native_id: Option<String>,
    exact: bool,
    everything: bool,
    limit: Option<usize>,
}

/// Whether an element with this role is among those that can be used.
pub(super) fn is_interactive(role: Option<Role>) -> bool {
    matches!(
        role,
        None | Some(
            Role::Button
                | Role::Link
                | Role::TextField
                | Role::CheckBox
                | Role::RadioButton
                | Role::ComboBox
                | Role::MenuItem
                | Role::Option
                | Role::Tab
                | Role::TreeItem
                | Role::Slider
                | Role::Spinner
        )
    )
}

/// Reads, keeps what is wanted and lets the rest go.
pub(super) fn read(
    call: &Call,
    root: Root,
    scope: Scope,
    choose: impl FnOnce(&[Element]) -> Vec<Element>,
) -> Result<(usize, Vec<Element>)> {
    let all = call.platform().read(root, scope)?;
    let chosen = choose(&all);
    let kept: HashSet<_> = chosen.iter().map(|element| element.id).collect();
    let rest: Vec<_> = all.iter().map(|element| element.id).filter(|id| !kept.contains(id)).collect();
    if !rest.is_empty() {
        call.platform().forget(&rest);
    }
    Ok((all.len(), chosen))
}

pub(super) fn heading(call: &Call, window: WindowId) -> Result<String> {
    let Some(details) = call.details(window)? else { return Ok(format!("window {}", window.0)) };
    let mut text = format!("window {} {} {:?}", window.0, details.app, details.title);
    if details.elevated {
        text += "\nThis app runs as administrator. It may show fewer elements than it has, and it takes no clicks or keys from here.";
    }
    Ok(text)
}

/// A container that says nothing about itself. A page can have hundreds of them.
fn is_only_frame(element: &Element) -> bool {
    matches!(element.role, Role::Group | Role::Pane | Role::Other)
        && [&element.name, &element.value, &element.native_id].iter().all(|text| text.trim().is_empty())
}

impl Task for Find {
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        if self.limit.is_some_and(|limit| !(1..=MOST_LINES).contains(&limit)) {
            return Err(invalid(format!("limit must be 1 to {MOST_LINES}.")));
        }
        self.role.as_deref().map(role).transpose().map(drop)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let (window, root) = match &self.root {
            Some(name) => {
                let (window, element) = call.session.element(name)?;
                (window, Root::Element(element.id))
            }
            None => {
                let window = call.window(self.window_id, self.app.as_deref())?;
                (window, Root::Window(window))
            }
        };
        let query = Query {
            role: self.role.as_deref().map(role).transpose()?,
            name: self.name,
            value: self.value,
            native_id: self.native_id,
            text: self.text,
            exact: self.exact,
        };
        let everything = self.everything || !is_interactive(query.role);
        let limit = self.limit.unwrap_or(30);
        let mut text = heading(call, window)?;
        let scope = if everything { Scope::Everything } else { Scope::Interactive };
        let look = || {
            let mut matches = 0;
            let (total, found) = read(call, root, scope, |all| {
                let found = matching(all, &query);
                matches = found.len();
                whole_first(found, &query).into_iter().take(limit).cloned().collect()
            })?;
            Ok::<_, Error>((matches, total, found))
        };
        let (matches, total, found) = call.wait(TO_APPEAR, |time| {
            let end = Instant::now() + time;
            loop {
                let looked = look()?;
                if looked.0 > 0 || Instant::now() + LOOK_AGAIN >= end {
                    return Ok::<_, Error>(looked);
                }
                call.cancel.sleep(LOOK_AGAIN)?;
                call.check()?;
            }
        })?;
        if found.is_empty() {
            text += &format!("\nNothing found among {total} elements.");
            if !everything {
                text += " everything: true also searches plain text, images and containers.";
            }
            if total <= HARDLY_ANY && matches!(root, Root::Window(_)) {
                text += " This window has hardly any elements: desktop_read finds the writing in its picture.";
            }
        } else {
            text += &format!("\n{}", call.tell(window, found));
        }
        if matches > limit {
            text += &format!("\n{} more. Search more precisely or raise limit.", matches - limit);
        }
        Ok(Output::text(text))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    window_id: Option<u64>,
    app: Option<String>,
    #[serde(default)]
    everything: bool,
}

impl Task for Snapshot {
    fn access(&self) -> Access {
        Access::Look
    }
    fn run(self, call: &Call) -> Result<Output> {
        let window = call.window(self.window_id, self.app.as_deref())?;
        let scope = if self.everything { Scope::Everything } else { Scope::Interactive };
        let mut useful = 0;
        let heading = heading(call, window)?;
        let (_, shown) = read(call, Root::Window(window), scope, |all| {
            let all = || all.iter().filter(|element| !is_only_frame(element));
            useful = all().count();
            all().take(MOST_LINES).cloned().collect()
        })?;
        let left_out = useful - shown.len();
        let mut text = format!("{heading}\n{}", call.tell(window, shown));
        if useful == 0 {
            text += "This window shows no elements. Use desktop_screenshot, then click by x and y.";
        } else if left_out > 0 {
            text += &format!("\n{left_out} more. Use desktop_find.");
        }
        Ok(Output::text(text))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Area {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

impl Area {
    pub(super) fn check(&self) -> Result<()> {
        if self.width <= 0 || self.height <= 0 { Err(invalid("The area must have a width and a height.")) } else { Ok(()) }
    }

    /// The part of it that is on a screen.
    pub(super) fn on_screen(&self, displays: &[Display]) -> Result<Rect> {
        let wanted =
            Rect { left: self.x, top: self.y, right: self.x.saturating_add(self.width), bottom: self.y.saturating_add(self.height) };
        let all = displays.iter().map(|display| display.bounds).reduce(|a, b| Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        });
        let seen = all.unwrap_or_default().intersect(&wanted);
        if seen.is_empty() {
            return Err(invalid("This area is outside the screen. See desktop_list_windows for what is where."));
        }
        Ok(seen)
    }
}

/// The window's own picture, also when something covers it, and where it is on the screen.
pub(super) fn picture_of(call: &Call, window: WindowId) -> Result<(Image, Rect)> {
    let details = call.details(window)?;
    if details.as_ref().is_some_and(|window| window.minimized) {
        return Err(invalid("This window is minimized, so it has no picture. Bring it back with desktop_window restore."));
    }
    Ok((call.platform().capture_window(window)?, details.map(|window| window.bounds).unwrap_or_default()))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields, default)]
pub struct Screenshot {
    window_id: Option<u64>,
    area: Option<Area>,
    screen: Option<usize>,
}

impl Task for Screenshot {
    /// A window gives its own picture. The screen has to be shown first, with this session's window in front.
    fn access(&self) -> Access {
        if self.window_id.is_some() { Access::Look } else { Access::Act }
    }
    fn check(&self) -> Result<()> {
        if [self.window_id.is_some(), self.area.is_some(), self.screen.is_some()].iter().filter(|given| **given).count() > 1 {
            return Err(invalid("Pass only one of window_id, area and screen."));
        }
        self.area.as_ref().map_or(Ok(()), Area::check)
    }
    fn run(self, call: &Call) -> Result<Output> {
        let platform = call.platform();
        let (image, at) = if let Some(id) = self.window_id {
            picture_of(call, call.window(Some(id), None)?)?
        } else {
            let displays = platform.displays()?;
            let area = if let Some(area) = self.area {
                area.on_screen(&displays)?
            } else if let Some(screen) = self.screen {
                let found = displays.iter().find(|display| display.index == screen);
                found.ok_or_else(|| invalid(format!("There is no screen {screen}. There are {}, counted from 0.", displays.len())))?.bounds
            } else {
                let window = call.front().ok().map(|id| call.details(id)).transpose()?.flatten();
                call.screen_with(window.map(|window| window.bounds.center()))?.bounds
            };
            (platform.capture(area)?, area)
        };
        let place = if (at.left, at.top) == (0, 0) {
            "Places in the picture are places on the screen.".to_owned()
        } else {
            format!("For places on the screen, add {} to x and {} to y.", at.left, at.top)
        };
        Ok(Output {
            parts: vec![
                Part::Text(format!("Picture of {},{} {}x{}. {place}", at.left, at.top, image.width, image.height)),
                Part::Png(picture::png(&image)?),
            ],
            is_error: false,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Wait {
    window_id: Option<u64>,
    app: Option<String>,
    text: Option<String>,
    name: Option<String>,
    title: Option<String>,
    #[serde(default)]
    gone: bool,
    timeout_ms: Option<u64>,
}

impl Wait {
    fn time(&self) -> Duration {
        Duration::from_millis(self.timeout_ms.unwrap_or(10_000))
    }

    /// What is waited for, or nothing yet.
    fn look(&self, call: &Call, left: Duration) -> Result<Option<String>> {
        let windows = call.platform().windows()?;
        let named = |app: &String| of_app(&windows, app);
        let open: Vec<&Window> = match (self.window_id, &self.app) {
            (Some(id), _) => windows.iter().filter(|window| window.id.0 == id).collect(),
            (None, Some(app)) => named(app),
            (None, None) => windows.iter().collect(),
        };
        if let Some(title) = &self.title {
            let title = title.to_lowercase();
            let found: Vec<_> = open.into_iter().filter(|window| window.title.to_lowercase().contains(&title)).collect();
            return Ok(match (found.is_empty(), self.gone) {
                (true, true) => Some("Gone.".into()),
                (false, false) => Some(lines(&found)),
                _ => None,
            });
        }
        if open.is_empty() && self.gone {
            return Ok(Some("Gone.".into()));
        }
        if self.text.is_none() && self.name.is_none() {
            if self.gone {
                return Ok(None);
            }
            let window = call.window(self.window_id, self.app.as_deref())?;
            let calm = call.settle_window(Some(window), Calm { limit: left, ..Calm::default() })?;
            return Ok(calm.then(|| "Calm.".into()));
        }
        let window = call.window(self.window_id, self.app.as_deref())?;
        let query = Query { name: self.name.clone(), text: self.text.clone(), ..Query::default() };
        let (_, found) = read(call, Root::Window(window), Scope::Everything, |all| {
            if self.gone {
                matching(all, &query).into_iter().take(1).cloned().collect()
            } else {
                matching(all, &query).into_iter().take(5).cloned().collect()
            }
        })?;
        if self.gone {
            call.platform().forget(&found.iter().map(|element| element.id).collect::<Vec<_>>());
            return Ok(found.is_empty().then(|| "Gone.".into()));
        }
        Ok((!found.is_empty()).then(|| call.tell(window, found)))
    }
}

impl Task for Wait {
    fn access(&self) -> Access {
        Access::Look
    }
    fn check(&self) -> Result<()> {
        if self.gone && self.window_id.is_none() && self.app.is_none() && self.text.is_none() && self.name.is_none() && self.title.is_none()
        {
            return Err(invalid("Say what should be gone: text, name, title, app or window_id."));
        }
        if self.time() > Duration::from_secs(600) {
            return Err(invalid("timeout_ms must be 0 to 600000."));
        }
        Ok(())
    }
    fn run(self, call: &Call) -> Result<Output> {
        call.wait(self.time(), |time| self.wait(call, time))
    }
}

impl Wait {
    fn wait(&self, call: &Call, time: Duration) -> Result<Output> {
        let end = Instant::now() + time;
        loop {
            let reason = match self.look(call, end.saturating_duration_since(Instant::now())) {
                Ok(Some(text)) => return Ok(Output::text(text)),
                Ok(None) => String::new(),
                // An app that is starting or busy may still get there. A window that was named by its id does not come back.
                Err(e) if matches!(e.kind, ErrorKind::Timeout | ErrorKind::Stale) => format!(" {}", e.message),
                Err(e) if e.kind == ErrorKind::NotFound && self.window_id.is_none() => format!(" {}", e.message),
                Err(e) => return Err(e),
            };
            if Instant::now() + LOOK_AGAIN >= end {
                let what = if self.gone { "It is still there" } else { "It did not happen" };
                let cut = if time < self.time() { " All waiting in one batch together is limited to 5 minutes." } else { "" };
                let text = format!("{what} after {} ms.{reason}{cut} Look with desktop_screenshot or desktop_find.", time.as_millis());
                return Err(Error::new(ErrorKind::Timeout, text));
            }
            call.cancel.sleep(LOOK_AGAIN)?;
            call.check()?;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{rect, window};

    #[test]
    fn every_role_can_be_named() {
        for name in ["button", "textfield", "MenuItem", " tablist ", "other"] {
            assert!(role(name).is_ok(), "{name}");
        }
        assert!(role("knob").unwrap_err().message.contains("titlebar"));
    }

    #[test]
    fn an_app_is_known_by_its_program_first() {
        let all = [
            window(1, "Code.exe", "main.rs", rect(0, 0, 9, 9)),
            window(2, "vscode-helper.exe", "Helper", rect(0, 0, 9, 9)),
            window(3, "CalculatorApp.exe", "Kalkulator", rect(0, 0, 9, 9)),
            window(4, "chrome.exe", "How to code", rect(0, 0, 9, 9)),
        ];
        let ids = |app: &str| of_app(&all, app).iter().map(|w| w.id.0).collect::<Vec<_>>();
        assert_eq!(ids("code"), [1]);
        assert_eq!(ids("CHROME.EXE"), [4]);
        assert_eq!(ids("calculator"), [3]);
        assert_eq!(ids("kalkulator"), [3]);
        assert_eq!(ids("helper"), [2]);
        assert!(ids("word").is_empty());
    }
}
