//! Reads what is in a window through UI Automation. Asking an app for one property at a time is
//! what makes this slow, so one request brings every element with all its properties.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError, mpsc};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Variant::*;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Input::KeyboardAndMouse::IsWindowEnabled;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{BOOL, BSTR, HRESULT, Interface};
use zerzura_core::admin::{as_administrator, is_usual, usual_from_here_on};
use zerzura_core::platform::*;
use zerzura_core::{Error, ErrorKind, Result};

use crate::{Desktop, apps, input, screen};

/// How long an app may take to answer at all, and to hand over a whole window.
const CONNECT_LIMIT: u32 = 2_000;
const ANSWER_LIMIT: u32 = 8_000;
/// How long a browser may take to describe its page when it is asked for the first time.
const PAGE_LIMIT: Duration = Duration::from_millis(2500);
pub(crate) const CHANGE_LIMIT: Duration = Duration::from_millis(1000);
/// How long an app may take to be done with an element that was pressed. Many only are when the dialog they show is answered.
const PRESS_LIMIT: Duration = Duration::from_secs(3);
/// Deeper than any page. Only a loop in a broken app gets there.
const DEEPEST: usize = 150;

const PAGE_CLASS: &str = "Chrome_RenderWidgetHostHWND";
/// What Chromium calls the page itself.
const PAGE_ID: &str = "RootWebArea";
const STORE_FRAME_CLASS: &str = "ApplicationFrameWindow";
const STORE_CONTENT_CLASS: &str = "Windows.UI.Core.CoreWindow";

/// For objects of UI Automation, which any thread of the multithreaded apartment may use.
struct Shared<T>(T);
// SAFETY: these objects are only made and used inside `in_apartment`, so always from that one
// apartment, and `in_apartment` keeps it alive for as long as the process lives.
unsafe impl<T> Send for Shared<T> {}
unsafe impl<T> Sync for Shared<T> {}

impl<T> Shared<T> {
    fn into_inner(self) -> T {
        self.0
    }
}

#[derive(Default)]
pub struct Reader {
    tools: OnceLock<Shared<Tools>>,
    kept: Mutex<HashMap<ElementId, Shared<IUIAutomationElement>>>,
    last_id: AtomicU64,
    /// Windows whose page stayed empty although it was waited for, with the title they had.
    empty_pages: Mutex<HashMap<WindowId, String>>,
}

pub(crate) struct Tools {
    pub automation: IUIAutomation2,
    pub walker: IUIAutomationTreeWalker,
    pub everything: IUIAutomationCondition,
    interactive: IUIAutomationCondition,
    /// What has its text as one piece.
    with_text: IUIAutomationCondition,
    passwords: IUIAutomationCondition,
    pub cache: IUIAutomationCacheRequest,
}

impl Elements for Desktop {
    fn read(&self, root: Root, scope: Scope) -> Result<Vec<Element>> {
        in_apartment(|| {
            let tools = self.elements.tools()?;
            let wanted = match scope {
                Scope::Interactive => &tools.interactive,
                Scope::Everything => &tools.everything,
            };
            let found = match root {
                Root::Element(id) => tools.find(&self.elements.get(id)?, wanted).map_err(problem)?,
                Root::Window(id) => self.elements.read_window(tools, id, wanted)?,
            };
            let mut elements = Vec::with_capacity(found.len());
            for raw in &found {
                if let Some(element) = describe(raw, scope)? {
                    elements.push((element, raw));
                }
            }
            Ok(self.elements.keep(elements))
        })
    }

    fn is_at(&self, element: ElementId, at: Point) -> Result<bool> {
        in_apartment(|| {
            let tools = self.elements.tools()?;
            let target = self.elements.get(element)?;
            let (hit, by_browser) = tools.hits(&target, at)?;
            if hit || !by_browser {
                return Ok(hit);
            }
            // Chromium answers the first question about a point with a guess, and only then looks it up.
            sleep(Duration::from_millis(30));
            Ok(tools.hits(&target, at)?.0)
        })
    }

    fn locate(&self, element: ElementId) -> Result<Rect> {
        in_apartment(|| {
            let target = self.elements.get(element)?;
            unsafe { target.CurrentBoundingRectangle() }.map(rect).map_err(problem)
        })
    }

    fn act(&self, element: ElementId, action: &ElementAction) -> Result<()> {
        in_apartment(|| {
            let target = self.elements.get(element)?;
            match action {
                ElementAction::Focus => unsafe { target.SetFocus() }.map_err(problem),
                ElementAction::SetValue(text) => set_value(&target, text),
                ElementAction::ScrollIntoView => {
                    let hint = "Use desktop_scroll at a position in the list or page.";
                    let item: IUIAutomationScrollItemPattern = pattern(&target, UIA_ScrollItemPatternId, "be scrolled to", hint)?;
                    unsafe { item.ScrollIntoView() }.map_err(problem)
                }
                ElementAction::Expand => expand(&target, true),
                ElementAction::Collapse => expand(&target, false),
                ElementAction::Select => {
                    let item: IUIAutomationSelectionItemPattern =
                        pattern(&target, UIA_SelectionItemPatternId, "be selected", "Click it with desktop_click.")?;
                    unsafe { item.Select() }.map_err(problem)
                }
            }
        })
    }

    fn press(&self, element: ElementId) -> Result<bool> {
        in_apartment(|| {
            let target = self.elements.get(element)?;
            if !unsafe { target.CurrentIsEnabled() }.map_err(problem)?.as_bool() {
                return Err(Error::new(ErrorKind::Unsupported, "This element is disabled right now. Nothing was done."));
            }
            if self.elements.tools()?.is_blocked(&target) {
                let message = "The window of this element waits until a dialog is answered. Nothing was done. Look at the screen.";
                return Err(Error::new(ErrorKind::Covered, message));
            }
            let way = Shared(Way::to_press(&target)?);
            let (done, answer) = mpsc::channel();
            let is_usual = is_usual();
            // This one ends by itself, at the latest when UI Automation gives up on the app.
            let press = move || {
                usual_from_here_on();
                let go = || {
                    in_apartment(move || match way.into_inner().go().map_err(problem) {
                        // It was there just before, so it closed its own window, as OK and Close do.
                        Err(e) if e.kind == ErrorKind::Stale => Ok(()),
                        result => result,
                    })
                };
                let _ = done.send(if is_usual { go() } else { as_administrator(go) });
            };
            let failed = |_| Error::new(ErrorKind::Failed, "Windows could not start the work for this. Nothing was done. Try again.");
            thread::Builder::new().spawn(press).map_err(failed)?;
            match answer.recv_timeout(PRESS_LIMIT) {
                Ok(result) => result.map(|()| true),
                Err(mpsc::RecvTimeoutError::Timeout) => Ok(false),
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    Err(Error::new(ErrorKind::Failed, "Pressing the element failed unexpectedly. Take a screenshot."))
                }
            }
        })
    }

    fn text(&self, root: Root, most: usize) -> Result<Option<Writing>> {
        in_apartment(|| {
            let tools = self.elements.tools()?;
            let (found, area) = match root {
                Root::Element(id) => {
                    let target = tools.anew(&self.elements.get(id)?).map_err(problem)?;
                    let element = whole(&target)?;
                    if element.states.password {
                        let message = "This is a password field, and nobody gets to read what is in it.";
                        return Err(Error::new(ErrorKind::Denied, message));
                    }
                    if let Some(writing) = tools.text_of(&target, most)? {
                        return Ok(Some(writing));
                    }
                    // The value of a page is its address, and that of a link too.
                    if matches!(element.role, Role::TextField | Role::ComboBox | Role::Spinner | Role::Cell) && !element.value.is_empty() {
                        let is_cut = element.value.chars().count() > most;
                        return Ok(Some(Writing { text: element.value.chars().take(most).collect(), is_cut }));
                    }
                    (tools.find(&target, &tools.with_text).map_err(problem)?, element.bounds)
                }
                Root::Window(id) => {
                    let found = self.elements.read_window(tools, id, &tools.with_text)?;
                    let mut area = RECT::default();
                    let window = HWND(id.0 as usize as *mut _);
                    unsafe { GetWindowRect(window, &mut area) }.map_err(problem)?;
                    (found, rect(area))
                }
            };
            main_text(found, area).map_or(Ok(None), |main| tools.text_of(&main, most))
        })
    }

    fn focused(&self) -> Result<Option<Element>> {
        in_apartment(|| {
            let tools = self.elements.tools()?;
            let raw = match unsafe { tools.automation.GetFocusedElementBuildCache(&tools.cache) } {
                Ok(raw) => raw,
                Err(e) if is_nothing(&e) => return Ok(None),
                Err(e) => return Err(problem(e)),
            };
            // The user may be typing an answer to a question.
            if unsafe { raw.CachedProcessId() }.is_ok_and(|pid| apps::is_ours(pid as u32)) {
                return Err(screen::only_for_the_user());
            }
            let element = whole(&raw)?;
            Ok(self.elements.keep(vec![(element, &raw)]).pop())
        })
    }

    fn path(&self, element: ElementId) -> Result<Vec<Element>> {
        in_apartment(|| {
            let tools = self.elements.tools()?;
            let target = self.elements.get(element)?;
            tools.path(unsafe { target.BuildUpdatedCache(&tools.cache) }.map_err(problem)?)
        })
    }

    fn path_at(&self, at: Point) -> Result<Vec<Element>> {
        in_apartment(|| {
            let tools = self.elements.tools()?;
            let Some(inner) = tools.innermost(at)? else { return Ok(Vec::new()) };
            if unsafe { inner.CachedProcessId() }.is_ok_and(|pid| apps::is_ours(pid as u32)) {
                return Err(screen::only_for_the_user());
            }
            tools.path(inner)
        })
    }

    fn forget(&self, elements: &[ElementId]) {
        let released: Vec<_> = {
            let mut kept = lock(&self.elements.kept);
            elements.iter().filter_map(|id| kept.remove(id)).collect()
        };
        if !released.is_empty() {
            let _ = in_apartment(move || {
                drop(released);
                Ok(())
            });
        }
    }
}

impl Reader {
    pub(crate) fn tools(&self) -> Result<&Tools> {
        if self.tools.get().is_none() {
            let made = Tools::new().map_err(problem)?;
            // Another thread may have been first. Then this one is not needed.
            let _ = self.tools.set(Shared(made));
        }
        self.tools.get().map(|tools| &tools.0).ok_or_else(|| Error::new(ErrorKind::Failed, "UI Automation did not start."))
    }

    pub(crate) fn get(&self, id: ElementId) -> Result<IUIAutomationElement> {
        lock(&self.kept)
            .get(&id)
            .map(|kept| kept.0.clone())
            .ok_or_else(|| Error::new(ErrorKind::Stale, "This element is no longer remembered. Nothing was done. Read the window again."))
    }

    fn keep(&self, elements: Vec<(Element, &IUIAutomationElement)>) -> Vec<Element> {
        let mut kept = lock(&self.kept);
        let number = |(mut element, raw): (Element, &IUIAutomationElement)| {
            element.id = ElementId(self.last_id.fetch_add(1, Ordering::Relaxed) + 1);
            kept.insert(element.id, Shared(raw.clone()));
            element
        };
        elements.into_iter().map(number).collect()
    }

    fn read_window(&self, tools: &Tools, id: WindowId, wanted: &IUIAutomationCondition) -> Result<Vec<IUIAutomationElement>> {
        let window = HWND(id.0 as usize as *mut _);
        if !unsafe { IsWindow(Some(window)) }.as_bool() {
            return Err(Error::new(ErrorKind::NotFound, "This window is closed. List the windows again."));
        }
        if screen::ours(window) {
            return Err(screen::only_for_the_user());
        }
        if unsafe { IsHungAppWindow(window) }.as_bool() {
            return Err(no_answer());
        }
        let root = unsafe { tools.automation.ElementFromHandle(window) }.map_err(problem)?;
        let mut found = tools.find(&root, wanted).map_err(problem)?;

        // The content of a Store app is a window of another process inside the frame. It is not
        // always part of what the frame reports.
        if class_name(window) == STORE_FRAME_CLASS
            && let Some((content, _)) = largest_child(window, STORE_CONTENT_CLASS)
        {
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(content, Some(&mut owner)) };
            let missing = !found.iter().any(|e| unsafe { e.CachedProcessId() }.is_ok_and(|pid| pid as u32 == owner));
            if missing {
                let inside = unsafe { tools.automation.ElementFromHandle(content) }.map_err(problem)?;
                found.extend(tools.find(&inside, wanted).map_err(problem)?);
            }
        }

        if let Some((_, area)) = largest_child(window, PAGE_CLASS)
            && !has_page(tools, &found, area)
        {
            found = self.wait_for_page(tools, id, &root, wanted, found, area)?;
        }
        Ok(found)
    }

    /// Browsers describe a page only once somebody asks, and the first answer comes too early.
    fn wait_for_page(
        &self,
        tools: &Tools,
        id: WindowId,
        root: &IUIAutomationElement,
        wanted: &IUIAutomationCondition,
        mut found: Vec<IUIAutomationElement>,
        area: Rect,
    ) -> Result<Vec<IUIAutomationElement>> {
        let title = unsafe { root.CurrentName() }.map(|name| text(&name)).unwrap_or_default();
        if lock(&self.empty_pages).get(&id) == Some(&title) {
            return Ok(found);
        }
        let started = Instant::now();
        while started.elapsed() < PAGE_LIMIT {
            sleep(Duration::from_millis(100));
            let before = found.len();
            found = tools.find(root, wanted).map_err(problem)?;
            if found.len() == before && has_page(tools, &found, area) {
                return Ok(found);
            }
        }
        if !has_page(tools, &found, area) {
            let mut empty = lock(&self.empty_pages);
            if empty.len() > 100 {
                empty.clear();
            }
            empty.insert(id, title);
        }
        Ok(found)
    }
}

impl Tools {
    fn new() -> windows::core::Result<Self> {
        unsafe {
            let automation: IUIAutomation2 = CoCreateInstance(&CUIAutomation8, None, CLSCTX_INPROC_SERVER)?;
            automation.SetConnectionTimeout(CONNECT_LIMIT)?;
            automation.SetTransactionTimeout(ANSWER_LIMIT)?;

            let cache = automation.CreateCacheRequest()?;
            // The value is left out on purpose: it would bring passwords along.
            for property in [
                UIA_NamePropertyId,
                UIA_AutomationIdPropertyId,
                UIA_ControlTypePropertyId,
                UIA_BoundingRectanglePropertyId,
                UIA_ProcessIdPropertyId,
                UIA_IsEnabledPropertyId,
                UIA_IsOffscreenPropertyId,
                UIA_IsPasswordPropertyId,
                UIA_HasKeyboardFocusPropertyId,
                UIA_ValueIsReadOnlyPropertyId,
                UIA_RangeValueValuePropertyId,
                UIA_ToggleToggleStatePropertyId,
                UIA_SelectionItemIsSelectedPropertyId,
                UIA_ExpandCollapseExpandCollapseStatePropertyId,
                UIA_IsGridItemPatternAvailablePropertyId,
            ] {
                cache.AddProperty(property)?;
            }
            // The usual filter, the control view, hides buttons that are plainly visible, such as
            // the bookmarks and the forward button of Edge.
            let everything = automation.RawViewCondition()?;
            cache.SetTreeFilter(&everything)?;

            let yes = |property| automation.CreatePropertyCondition(property, &VARIANT::from(true));
            Ok(Self {
                interactive: interactive(&automation)?,
                with_text: yes(UIA_IsTextPatternAvailablePropertyId)?,
                passwords: yes(UIA_IsPasswordPropertyId)?,
                walker: automation.RawViewWalker()?,
                automation,
                everything,
                cache,
            })
        }
    }

    fn find(&self, root: &IUIAutomationElement, wanted: &IUIAutomationCondition) -> windows::core::Result<Vec<IUIAutomationElement>> {
        unsafe {
            match root.FindAllBuildCache(TreeScope_Subtree, wanted, &self.cache) {
                Ok(found) => (0..found.Length()?).map(|at| found.GetElement(at)).collect(),
                Err(e) if is_nothing(&e) => Ok(Vec::new()),
                Err(e) => Err(e),
            }
        }
    }

    /// The text of this element, when the app has it as one piece, without what is in password fields.
    fn text_of(&self, target: &IUIAutomationElement, most: usize) -> Result<Option<Writing>> {
        let Some(pattern) = offered::<IUIAutomationTextPattern>(target, UIA_TextPatternId)? else { return Ok(None) };
        let fields = self.find(target, &self.passwords).map_err(problem)?;
        let (mut text, mut is_cut) = (Vec::new(), false);
        let mut add = |range: &IUIAutomationTextRange| -> windows::core::Result<()> {
            let left = most.saturating_sub(text.len());
            let words = unsafe { range.GetText(i32::try_from(left).unwrap_or(i32::MAX)) }?;
            is_cut |= words.len() >= left;
            text.extend_from_slice(&words);
            Ok(())
        };
        let mut read = || -> windows::core::Result<bool> {
            use TextPatternRangeEndpoint_End as END;
            use TextPatternRangeEndpoint_Start as START;
            unsafe {
                let rest = pattern.DocumentRange()?;
                for field in &fields {
                    let inside = pattern.RangeFromChild(field)?;
                    if inside.CompareEndpoints(START, &rest, START)? < 0 {
                        return Ok(false);
                    }
                    let before = rest.Clone()?;
                    before.MoveEndpointByRange(END, &inside, START)?;
                    add(&before)?;
                    rest.MoveEndpointByRange(START, &inside, END)?;
                }
                add(&rest).map(|()| true)
            }
        };
        match read() {
            Ok(true) => Ok(Some(Writing { text: String::from_utf16_lossy(&text), is_cut })),
            // Where the password is cannot be told, or the app only says that it has such text.
            Ok(false) => Ok(None),
            Err(e) if is_nothing(&e) => Ok(None),
            Err(e) => match problem(e) {
                e if matches!(e.kind, ErrorKind::Timeout | ErrorKind::Stale | ErrorKind::Denied) => Err(e),
                _ => Ok(None),
            },
        }
    }

    /// Whether the window of this element takes no clicks, because a dialog it opened comes first.
    fn is_blocked(&self, target: &IUIAutomationElement) -> bool {
        let mut raw = target.clone();
        for _ in 0..DEEPEST {
            unsafe {
                if let Ok(handle) = raw.CurrentNativeWindowHandle()
                    && !handle.is_invalid()
                {
                    return !IsWindowEnabled(GetAncestor(handle, GA_ROOT)).as_bool();
                }
                let Ok(parent) = self.walker.GetParentElement(&raw) else { return false };
                raw = parent;
            }
        }
        false
    }

    /// The innermost element at the point.
    fn innermost(&self, at: Point) -> Result<Option<IUIAutomationElement>> {
        let started = Instant::now();
        let mut first = true;
        loop {
            let found = match unsafe { self.automation.ElementFromPointBuildCache(POINT { x: at.x, y: at.y }, &self.cache) } {
                Ok(found) => found,
                Err(e) if is_nothing(&e) => return Ok(None),
                Err(e) => return Err(problem(e)),
            };
            let named = |name: windows::core::Result<BSTR>, wanted: &str| name.is_ok_and(|name| text(&name) == wanted);
            let page_window = unsafe { named(found.CurrentClassName(), PAGE_CLASS) };
            if !page_window && !unsafe { named(found.CurrentFrameworkId(), "Chrome") } {
                return Ok(Some(found));
            }
            // A page that nobody asked about yet has nothing in it for a while, and then a button would go unseen.
            let page = page_window || role(&found) == Role::Document;
            let asleep = page && started.elapsed() < PAGE_LIMIT && unsafe { self.walker.GetFirstChildElement(&found) }.is_err();
            // Chromium answers the first question about a point with a guess, and only then looks it up.
            if !first && !asleep {
                return Ok(Some(found));
            }
            first = false;
            sleep(Duration::from_millis(30));
        }
    }

    /// The element and what it lies in, up to its window. Of the others, only a page has a value, which is its address.
    /// What this element is now. A whole Windows control that was found earlier goes on telling what kind of field it was then,
    /// so that one is asked for again.
    pub fn anew(&self, target: &IUIAutomationElement) -> windows::core::Result<IUIAutomationElement> {
        unsafe {
            if let Ok(handle) = target.CurrentNativeWindowHandle()
                && !handle.is_invalid()
                && let Ok(found) = self.automation.ElementFromHandleBuildCache(handle, &self.cache)
                && self.automation.CompareElements(&found, target).is_ok_and(|same| same.as_bool())
            {
                return Ok(found);
            }
            target.BuildUpdatedCache(&self.cache)
        }
    }

    fn path(&self, inner: IUIAutomationElement) -> Result<Vec<Element>> {
        let mut path = vec![whole(&inner)?];
        let mut raw = inner;
        while path.last().is_some_and(|element| element.role != Role::Window) && path.len() < DEEPEST {
            raw = match unsafe { self.walker.GetParentElementBuildCache(&raw, &self.cache) } {
                Ok(parent) => parent,
                Err(e) if is_nothing(&e) => break,
                Err(e) => return Err(problem(e)),
            };
            let mut around = outline(&raw);
            if around.role == Role::Document && around.native_id == PAGE_ID {
                around.value = address(&raw).unwrap_or_default();
            }
            path.push(around);
        }
        Ok(path)
    }

    /// Whether the element at the point is the target or lies inside it, and whether a Chromium
    /// browser gave the answer.
    fn hits(&self, target: &IUIAutomationElement, at: Point) -> Result<(bool, bool)> {
        unsafe {
            let mut inner = match self.automation.ElementFromPoint(POINT { x: at.x, y: at.y }) {
                Ok(inner) => inner,
                Err(e) if is_nothing(&e) || is_gone(&e) => return Ok((false, false)),
                Err(e) => return Err(problem(e)),
            };
            let by_browser = inner.CurrentFrameworkId().is_ok_and(|name| text(&name) == "Chrome");
            for _ in 0..DEEPEST {
                if self.automation.CompareElements(&inner, target).map_err(problem)?.as_bool() {
                    return Ok((true, by_browser));
                }
                inner = match self.walker.GetParentElement(&inner) {
                    Ok(parent) => parent,
                    Err(e) if is_nothing(&e) || is_gone(&e) => break,
                    Err(e) => return Err(problem(e)),
                };
            }
            Ok((false, by_browser))
        }
    }
}

/// The address of a page. The property of the same name is something else in Chromium, and there the page chooses it.
pub fn address(page: &IUIAutomationElement) -> Result<String> {
    let value = unsafe { page.GetCurrentPatternAs::<IUIAutomationValuePattern>(UIA_ValuePatternId) };
    match value.and_then(|value| unsafe { value.CurrentValue() }) {
        Ok(address) => Ok(text(&address)),
        Err(e) if is_nothing(&e) => Ok(String::new()),
        Err(e) => Err(problem(e)),
    }
}

/// Whether the page in this area is there. The frame around it calls itself a document too, and is there long
/// before the page. A browser also has small pages of its own, such as a side bar, and those say nothing about the main one.
fn has_page(tools: &Tools, found: &[IUIAutomationElement], area: Rect) -> bool {
    let size = |r: Rect| i64::from(r.width()) * i64::from(r.height());
    found.iter().any(|e| unsafe {
        e.CachedControlType() == Ok(UIA_DocumentControlTypeId)
            && e.CachedAutomationId().is_ok_and(|id| text(&id) == PAGE_ID)
            && e.CachedBoundingRectangle().is_ok_and(|bounds| size(rect(bounds).intersect(&area)) * 2 > size(area))
            && tools.walker.GetFirstChildElement(e).is_ok()
    })
}

/// The one that a window is about: its page, or else the largest text. Nothing when even that takes only a small part of
/// `area`, as in a form.
fn main_text(found: Vec<IUIAutomationElement>, area: Rect) -> Option<IUIAutomationElement> {
    let size = |r: Rect| i64::from(r.width()) * i64::from(r.height());
    let seen = |e: &IUIAutomationElement| {
        let bounds = unsafe { e.CachedBoundingRectangle() }.map(rect).unwrap_or_default();
        size(bounds.intersect(&area))
    };
    let is_page = |e: &IUIAutomationElement| unsafe { e.CachedAutomationId() }.is_ok_and(|id| text(&id) == PAGE_ID);
    let is_open = |e: &IUIAutomationElement| unsafe { e.CachedIsPassword() }.is_ok_and(|secret| !secret.as_bool());
    // Of several that are alike the last one is taken, and the outermost comes first.
    let large = found.into_iter().rev().filter(|e| is_open(e) && seen(e) * 3 > size(area));
    large.max_by_key(|e| (is_page(e), seen(e)))
}

/// How an app lets an element be pressed.
enum Way {
    Invoke(IUIAutomationInvokePattern),
    Toggle(IUIAutomationTogglePattern),
    Select(IUIAutomationSelectionItemPattern),
    /// What older apps call the default action.
    Usual(IUIAutomationLegacyIAccessiblePattern),
}

impl Way {
    fn to_press(target: &IUIAutomationElement) -> Result<Self> {
        if let Some(way) = offered(target, UIA_InvokePatternId)? {
            return Ok(Self::Invoke(way));
        }
        if let Some(way) = offered(target, UIA_TogglePatternId)? {
            return Ok(Self::Toggle(way));
        }
        if let Some(way) = offered(target, UIA_SelectionItemPatternId)? {
            return Ok(Self::Select(way));
        }
        // Nearly every element offers this one, also when it has no such action.
        if let Some(way) = offered::<IUIAutomationLegacyIAccessiblePattern>(target, UIA_LegacyIAccessiblePatternId)?
            && unsafe { way.CurrentDefaultAction() }.is_ok_and(|action| !action.is_empty())
        {
            return Ok(Self::Usual(way));
        }
        let message = "This element cannot be pressed without the mouse. Nothing was done. Click it with desktop_click.";
        Err(Error::new(ErrorKind::Unsupported, message))
    }

    fn go(&self) -> windows::core::Result<()> {
        input::as_ours(|| unsafe {
            match self {
                Self::Invoke(way) => way.Invoke(),
                Self::Toggle(way) => way.Toggle(),
                Self::Select(way) => way.Select(),
                Self::Usual(way) => way.DoDefaultAction(),
            }
        })
    }
}

/// What can be clicked, typed in or chosen.
fn interactive(automation: &IUIAutomation2) -> windows::core::Result<IUIAutomationCondition> {
    let is = |kind: UIA_CONTROLTYPE_ID| unsafe { automation.CreatePropertyCondition(UIA_ControlTypePropertyId, &VARIANT::from(kind.0)) };
    let offers = |pattern: UIA_PROPERTY_ID| unsafe { automation.CreatePropertyCondition(pattern, &VARIANT::from(true)) };
    let any = |conditions: Vec<windows::core::Result<IUIAutomationCondition>>| {
        let conditions = conditions.into_iter().map(|c| c.map(Some)).collect::<windows::core::Result<Vec<_>>>()?;
        unsafe { automation.CreateOrConditionFromNativeArray(&conditions) }
    };
    // Every cell of a plain table on a web page has one of these types too.
    let sometimes = any([UIA_DataItemControlTypeId, UIA_HeaderItemControlTypeId, UIA_CustomControlTypeId].map(is).into())?;
    let acts = any([
        UIA_IsInvokePatternAvailablePropertyId,
        UIA_IsSelectionItemPatternAvailablePropertyId,
        UIA_IsTogglePatternAvailablePropertyId,
    ]
    .map(offers)
    .into())?;
    let mut conditions: Vec<_> = [
        UIA_ButtonControlTypeId,
        UIA_HyperlinkControlTypeId,
        UIA_EditControlTypeId,
        UIA_CheckBoxControlTypeId,
        UIA_RadioButtonControlTypeId,
        UIA_ComboBoxControlTypeId,
        UIA_MenuItemControlTypeId,
        UIA_ListItemControlTypeId,
        UIA_TabItemControlTypeId,
        UIA_TreeItemControlTypeId,
        UIA_SplitButtonControlTypeId,
        UIA_SliderControlTypeId,
        UIA_SpinnerControlTypeId,
        UIA_DocumentControlTypeId,
    ]
    .map(is)
    .into();
    conditions.push(unsafe { automation.CreateAndCondition(&sometimes, &acts) });
    any(conditions)
}

/// `None` for what is not worth a line: elements without an area, and list items of a web page
/// that are neither named nor selectable.
fn describe(raw: &IUIAutomationElement, scope: Scope) -> Result<Option<Element>> {
    let bounds = unsafe { raw.CachedBoundingRectangle() }.map(rect).unwrap_or_default();
    if bounds.is_empty() {
        return Ok(None);
    }
    if scope == Scope::Interactive && unsafe { raw.CachedControlType() } == Ok(UIA_ListItemControlTypeId) {
        let nameless = unsafe { raw.CachedName() }.is_ok_and(|name| name.is_empty());
        if nameless && flag(raw, UIA_SelectionItemIsSelectedPropertyId).is_none() {
            return Ok(None);
        }
    }
    whole(raw).map(Some)
}

/// Everything about one element except its value, from what was fetched along with it.
pub(crate) fn outline(raw: &IUIAutomationElement) -> Element {
    let yes = |answer: windows::core::Result<BOOL>| answer.is_ok_and(|b| b.as_bool());
    let role = role(raw);
    let mut states = unsafe {
        States {
            disabled: raw.CachedIsEnabled().is_ok_and(|enabled| !enabled.as_bool()),
            offscreen: yes(raw.CachedIsOffscreen()),
            focused: yes(raw.CachedHasKeyboardFocus()),
            // Unknown counts as a password.
            password: raw.CachedIsPassword().map_or(true, |b| b.as_bool()),
            read_only: false,
            checked: number(raw, UIA_ToggleToggleStatePropertyId).map(|state| state == ToggleState_On.0),
            selected: flag(raw, UIA_SelectionItemIsSelectedPropertyId),
            expanded: number(raw, UIA_ExpandCollapseExpandCollapseStatePropertyId)
                .filter(|state| *state != ExpandCollapseState_LeafNode.0)
                .map(|state| state != ExpandCollapseState_Collapsed.0),
        }
    };
    if role == Role::RadioButton {
        states.checked = states.checked.or(states.selected.take());
    }
    // Every link of a web page calls itself read-only, which says nothing.
    let read_only = flag(raw, UIA_ValueIsReadOnlyPropertyId);
    states.read_only = matches!(role, Role::TextField | Role::Spinner | Role::Slider) && read_only == Some(true);
    Element {
        id: ElementId(0),
        role,
        name: unsafe { raw.CachedName() }.map(|name| text(&name)).unwrap_or_default(),
        value: String::new(),
        native_id: unsafe { raw.CachedAutomationId() }.map(|id| text(&id)).unwrap_or_default(),
        bounds: unsafe { raw.CachedBoundingRectangle() }.map(rect).unwrap_or_default(),
        states,
    }
}

/// The value takes another question, and that one is never asked about a password.
fn whole(raw: &IUIAutomationElement) -> Result<Element> {
    let element = outline(raw);
    let holds_value = matches!(
        element.role,
        Role::TextField | Role::ComboBox | Role::Spinner | Role::Slider | Role::ProgressBar | Role::Document | Role::Cell
    );
    let mut value = String::new();
    if holds_value && !element.states.password {
        if flag(raw, UIA_ValueIsReadOnlyPropertyId).is_some() {
            value = match unsafe { raw.GetCurrentPropertyValue(UIA_ValueValuePropertyId) } {
                Ok(answer) => words(&answer),
                Err(e) => match problem(e) {
                    e if e.kind == ErrorKind::Timeout => return Err(e),
                    _ => String::new(),
                },
            };
        }
        if value.is_empty() {
            value = amount(raw).map(|n| n.to_string()).unwrap_or_default();
        }
        if value.is_empty() && element.role == Role::ComboBox {
            // One list that is just being drawn anew must not fail the whole window.
            value = match chosen(raw) {
                Err(e) if e.kind == ErrorKind::Timeout => return Err(e),
                chosen => chosen.unwrap_or_default(),
            };
        }
    }
    Ok(Element { value, ..element })
}

/// What is chosen in a list that opens. Many only tell it like this, and not as their value.
fn chosen(raw: &IUIAutomationElement) -> Result<String> {
    let Some(list) = offered::<IUIAutomationSelectionPattern>(raw, UIA_SelectionPatternId)? else { return Ok(String::new()) };
    let first = || unsafe { list.GetCurrentSelection()?.GetElement(0)?.CurrentName() };
    match first().map_err(problem) {
        Ok(name) => Ok(text(&name)),
        Err(e) if e.kind == ErrorKind::Timeout => Err(e),
        Err(_) => Ok(String::new()),
    }
}

#[expect(non_upper_case_globals, reason = "the names of the Windows constants")]
fn role(raw: &IUIAutomationElement) -> Role {
    match unsafe { raw.CachedControlType() }.unwrap_or_default() {
        UIA_ButtonControlTypeId | UIA_SplitButtonControlTypeId => Role::Button,
        UIA_HyperlinkControlTypeId => Role::Link,
        UIA_EditControlTypeId => Role::TextField,
        UIA_CheckBoxControlTypeId => Role::CheckBox,
        UIA_RadioButtonControlTypeId => Role::RadioButton,
        UIA_ComboBoxControlTypeId => Role::ComboBox,
        UIA_MenuItemControlTypeId => Role::MenuItem,
        UIA_MenuControlTypeId => Role::Menu,
        UIA_MenuBarControlTypeId => Role::MenuBar,
        UIA_ListItemControlTypeId => Role::Option,
        UIA_ListControlTypeId => Role::List,
        UIA_TabItemControlTypeId => Role::Tab,
        UIA_TabControlTypeId => Role::TabList,
        UIA_TreeItemControlTypeId => Role::TreeItem,
        UIA_TreeControlTypeId => Role::Tree,
        UIA_SliderControlTypeId => Role::Slider,
        UIA_SpinnerControlTypeId => Role::Spinner,
        UIA_DocumentControlTypeId => Role::Document,
        UIA_TextControlTypeId => Role::Text,
        UIA_ImageControlTypeId => Role::Image,
        UIA_GroupControlTypeId => Role::Group,
        UIA_PaneControlTypeId => Role::Pane,
        UIA_WindowControlTypeId => Role::Window,
        UIA_ToolBarControlTypeId | UIA_AppBarControlTypeId => Role::ToolBar,
        UIA_StatusBarControlTypeId => Role::StatusBar,
        UIA_ScrollBarControlTypeId => Role::ScrollBar,
        UIA_TableControlTypeId | UIA_DataGridControlTypeId => Role::Table,
        UIA_DataItemControlTypeId if flag(raw, UIA_IsGridItemPatternAvailablePropertyId) == Some(true) => Role::Cell,
        UIA_DataItemControlTypeId => Role::Row,
        UIA_HeaderControlTypeId | UIA_HeaderItemControlTypeId => Role::Header,
        UIA_ProgressBarControlTypeId => Role::ProgressBar,
        UIA_ToolTipControlTypeId => Role::Tooltip,
        UIA_SeparatorControlTypeId => Role::Separator,
        UIA_TitleBarControlTypeId => Role::TitleBar,
        _ => Role::Other,
    }
}

/// A fetched property, or nothing when the element does not have it. Without the last argument
/// Windows would make up a default, and every element would look unchecked and collapsed.
fn fetched(raw: &IUIAutomationElement, property: UIA_PROPERTY_ID, kind: VARENUM) -> Option<VARIANT> {
    unsafe { raw.GetCachedPropertyValueEx(property, true) }.ok().filter(|value| value.vt() == kind)
}

fn number(raw: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<i32> {
    // SAFETY: the type was checked.
    fetched(raw, property, VT_I4).map(|value| unsafe { value.Anonymous.Anonymous.Anonymous.lVal })
}

fn flag(raw: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<bool> {
    // SAFETY: the type was checked.
    fetched(raw, property, VT_BOOL).map(|value| unsafe { value.Anonymous.Anonymous.Anonymous.boolVal }.as_bool())
}

fn amount(raw: &IUIAutomationElement) -> Option<f64> {
    // SAFETY: the type was checked.
    let value = fetched(raw, UIA_RangeValueValuePropertyId, VT_R8).map(|value| unsafe { value.Anonymous.Anonymous.Anonymous.dblVal });
    value.filter(|n| n.is_finite())
}

fn words(value: &VARIANT) -> String {
    if value.vt() != VT_BSTR {
        return String::new();
    }
    // SAFETY: the type was checked, and the text is copied before the value is dropped.
    unsafe { text(&value.Anonymous.Anonymous.Anonymous.bstrVal) }
}

pub(crate) fn text(words: &BSTR) -> String {
    String::from_utf16_lossy(words)
}

/// Apps report nonsense for hidden elements, so far away that adding up would overflow.
fn rect(r: RECT) -> Rect {
    let near = |n: i32| n.clamp(-1_000_000, 1_000_000);
    Rect { left: near(r.left), top: near(r.top), right: near(r.right), bottom: near(r.bottom) }
}

/// Nothing when the element has no such pattern.
fn offered<T: Interface>(target: &IUIAutomationElement, id: UIA_PATTERN_ID) -> Result<Option<T>> {
    match unsafe { target.GetCurrentPatternAs(id) } {
        Ok(pattern) => Ok(Some(pattern)),
        Err(e) if is_nothing(&e) => Ok(None),
        Err(e) => match problem(e) {
            e if e.kind == ErrorKind::Unsupported => Ok(None),
            e => Err(e),
        },
    }
}

fn pattern<T: Interface>(target: &IUIAutomationElement, id: UIA_PATTERN_ID, what: &str, instead: &str) -> Result<T> {
    unsafe { target.GetCurrentPatternAs(id) }.map_err(|e| {
        let e = if is_nothing(&e) { Error::new(ErrorKind::Unsupported, "") } else { problem(e) };
        match e.kind {
            ErrorKind::Unsupported => Error::new(e.kind, format!("This element cannot {what} directly. Nothing was done. {instead}")),
            _ => e,
        }
    })
}

fn expand(target: &IUIAutomationElement, open: bool) -> Result<()> {
    let what = if open { "be expanded" } else { "be collapsed" };
    let instead = "Click it with desktop_click.";
    let item: IUIAutomationExpandCollapsePattern = pattern(target, UIA_ExpandCollapsePatternId, what, instead)?;
    let state = unsafe { item.CurrentExpandCollapseState() }.map_err(problem)?;
    if state == ExpandCollapseState_LeafNode {
        return Err(Error::new(ErrorKind::Unsupported, "This element has nothing inside to show or hide. Nothing was done."));
    }
    match open {
        true if state != ExpandCollapseState_Expanded => unsafe { item.Expand() }.map_err(problem),
        false if state != ExpandCollapseState_Collapsed => unsafe { item.Collapse() }.map_err(problem),
        _ => Ok(()),
    }
}

fn set_value(target: &IUIAutomationElement, wanted: &str) -> Result<()> {
    let refused = |why: &str| {
        let message = format!("{why} Nothing was changed. Click it, press ctrl+a and use desktop_type instead.");
        Error::new(ErrorKind::Unsupported, message)
    };
    unsafe {
        if !target.CurrentIsEnabled().map_err(problem)?.as_bool() {
            return Err(Error::new(ErrorKind::Unsupported, "This element is disabled right now. Nothing was changed."));
        }
        let secret = target.CurrentIsPassword().map_err(problem)?.as_bool();
        let field: IUIAutomationValuePattern = match target.GetCurrentPatternAs(UIA_ValuePatternId) {
            Ok(field) => field,
            Err(e) if is_nothing(&e) || problem(e.clone()).kind == ErrorKind::Unsupported => {
                return set_amount(target, wanted).unwrap_or_else(|| Err(refused("This element does not take a value directly.")));
            }
            Err(e) => return Err(problem(e)),
        };
        if field.CurrentIsReadOnly().map_err(problem)?.as_bool() {
            return Err(Error::new(ErrorKind::Unsupported, "This element is read-only. Nothing was changed."));
        }
        if secret {
            // Reading back would be the only way to be sure, and passwords are never read.
            return field.SetValue(&BSTR::from(wanted)).map_err(problem);
        }

        let read = || field.CurrentValue().map(|value| text(&value)).map_err(problem);
        let before = read()?;
        field.SetValue(&BSTR::from(wanted)).map_err(|e| match problem(e) {
            e if e.kind == ErrorKind::Unsupported => refused("This element does not take a value directly."),
            e => e,
        })?;
        // Browsers pass the new value on and report it a moment later.
        let started = Instant::now();
        let mut last = before.clone();
        loop {
            let now = read()?;
            // An app may write it in its own way, such as 1.000 for 1000.
            let rewritten = now == last && !same_text(&now, &before);
            if same_text(&now, wanted) || rewritten {
                return Ok(());
            }
            if started.elapsed() >= CHANGE_LIMIT {
                return Err(refused("The app ignored the new value."));
            }
            last = now;
            sleep(Duration::from_millis(25));
        }
    }
}

/// For sliders that only know numbers. `None` when this is not one, or the text is not a number.
fn set_amount(target: &IUIAutomationElement, wanted: &str) -> Option<Result<()>> {
    let amount: f64 = wanted.trim().parse().ok()?;
    let slider: IUIAutomationRangeValuePattern = unsafe { target.GetCurrentPatternAs(UIA_RangeValuePatternId) }.ok()?;
    Some(unsafe { slider.SetValue(amount) }.map_err(problem))
}

/// Text fields use their own line endings, and some add one at the end.
fn same_text(a: &str, b: &str) -> bool {
    let plain = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n").trim_end_matches('\n').to_string();
    plain(a) == plain(b)
}

fn class_name(window: HWND) -> String {
    let mut name = [0; 128];
    let length = unsafe { GetClassNameW(window, &mut name) };
    String::from_utf16_lossy(&name[..usize::try_from(length).unwrap_or(0)])
}

/// The largest visible window of this class inside another one, and where it is.
fn largest_child(parent: HWND, class: &str) -> Option<(HWND, Rect)> {
    struct Search<'a> {
        class: &'a str,
        found: Vec<(HWND, Rect)>,
    }
    unsafe extern "system" fn look(window: HWND, search: LPARAM) -> BOOL {
        // SAFETY: this is the search below, which outlives the enumeration.
        let search = unsafe { &mut *(search.0 as *mut Search) };
        let mut area = RECT::default();
        if unsafe { IsWindowVisible(window) }.as_bool()
            && class_name(window) == search.class
            && unsafe { GetWindowRect(window, &mut area) }.is_ok()
            && !rect(area).is_empty()
        {
            search.found.push((window, rect(area)));
        }
        TRUE
    }
    let mut search = Search { class, found: Vec::new() };
    // The result has no meaning, according to the documentation.
    let _ = unsafe { EnumChildWindows(Some(parent), Some(look), LPARAM(&raw mut search as isize)) };
    search.found.into_iter().max_by_key(|(_, area)| i64::from(area.width()) * i64::from(area.height()))
}

/// Runs work in the multithreaded apartment, where elements read by one thread stay usable for
/// all others. Its lifetime is tied to the process: otherwise the elements would die with the
/// thread that read them.
pub(crate) fn in_apartment<T: Send>(work: impl FnOnce() -> Result<T> + Send) -> Result<T> {
    static KEPT_ALIVE: OnceLock<HRESULT> = OnceLock::new();
    // On a thread of its own, because the call moves its thread into the apartment for good.
    let keep_alive = || unsafe { CoIncrementMTAUsage() }.map_or_else(|e| e.code(), |_| S_OK);
    let kept = *KEPT_ALIVE.get_or_init(|| std::thread::spawn(keep_alive).join().unwrap_or(E_FAIL));
    kept.ok().map_err(problem)?;

    struct Joined;
    impl Drop for Joined {
        fn drop(&mut self) {
            unsafe { CoUninitialize() };
        }
    }
    let joined = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if joined == RPC_E_CHANGED_MODE {
        // This thread belongs to another kind of apartment, for example because it owns a window.
        return std::thread::scope(|scope| {
            let helper = scope.spawn(|| in_apartment(work));
            helper.join().unwrap_or_else(|_| Err(Error::new(ErrorKind::Failed, "Reading the window failed unexpectedly.")))
        });
    }
    joined.ok().map_err(problem)?;
    let _joined = Joined;
    work()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// UI Automation says "there is none" by succeeding without a result.
pub(crate) fn is_nothing(e: &windows::core::Error) -> bool {
    e.code().is_ok()
}

const fn windows_error(code: WIN32_ERROR) -> HRESULT {
    HRESULT((0x8007_0000 | code.0) as i32)
}

fn is_gone(e: &windows::core::Error) -> bool {
    const SERVER_UNAVAILABLE: WIN32_ERROR = WIN32_ERROR(1722);
    const CALL_FAILED: WIN32_ERROR = WIN32_ERROR(1726);
    const GONE: [HRESULT; 8] = [
        HRESULT(UIA_E_ELEMENTNOTAVAILABLE as i32),
        RPC_E_DISCONNECTED,
        RPC_E_SERVER_DIED,
        RPC_E_SERVER_DIED_DNE,
        CO_E_OBJNOTCONNECTED,
        windows_error(SERVER_UNAVAILABLE),
        windows_error(CALL_FAILED),
        windows_error(ERROR_INVALID_WINDOW_HANDLE),
    ];
    GONE.contains(&e.code())
}

fn no_answer() -> Error {
    let message = "The app does not answer. It may be busy or stuck. Take a screenshot, wait a moment, then try again.";
    Error::new(ErrorKind::Timeout, message)
}

pub(crate) fn problem(e: windows::core::Error) -> Error {
    const NO_ANSWER: [HRESULT; 4] = [HRESULT(UIA_E_TIMEOUT as i32), RPC_E_TIMEOUT, RPC_E_CALL_CANCELED, windows_error(ERROR_TIMEOUT)];
    const NOT_OFFERED: [HRESULT; 4] =
        [HRESULT(UIA_E_NOTSUPPORTED as i32), HRESULT(UIA_E_INVALIDOPERATION as i32), E_NOTIMPL, E_NOINTERFACE];
    let code = e.code();
    if is_gone(&e) {
        Error::new(ErrorKind::Stale, "The element or its window is gone. Read the window again.")
    } else if NO_ANSWER.contains(&code) {
        no_answer()
    } else if NOT_OFFERED.contains(&code) {
        Error::new(ErrorKind::Unsupported, "The app does not offer this for the element. Use the mouse or the keyboard instead.")
    } else if code == HRESULT(UIA_E_ELEMENTNOTENABLED as i32) {
        Error::new(ErrorKind::Unsupported, "The element is disabled right now.")
    } else if code == E_ACCESSDENIED {
        let message =
            "Windows does not let Zerzura into this app, probably because it runs as administrator. Ask the user to do this step.";
        Error::new(ErrorKind::Denied, message)
    } else {
        Error::new(ErrorKind::Failed, format!("UI Automation failed: {e}. Take a screenshot, then try again."))
    }
}
