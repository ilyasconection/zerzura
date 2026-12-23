//! Tells what a field is part of before a secret goes into it, and fills it in.

use std::path::{Path, PathBuf};

use zerzura_core::platform::Surroundings;
use zerzura_core::{Error, ErrorKind, Result};

/// What Chromium calls the page itself. Its value is the address, which the page cannot change. An element inside may
/// take the same name and any value, but the real one is always there too, further out.
const PAGE_ID: &str = "RootWebArea";
/// Every program made from Chromium names this framework, and gives all its windows a class that starts like this.
const CHROMIUM: (&str, &str) = ("Chrome", "Chrome_");
/// Where their makers install the browsers that surely show under an address what its site sent.
const BROWSERS: [&str; 5] = [
    r"google\chrome\application\chrome.exe",
    r"microsoft\edge\application\msedge.exe",
    r"bravesoftware\brave-browser\application\brave.exe",
    r"vivaldi\application\vivaldi.exe",
    r"chromium\application\chrome.exe",
];

/// One element on the way from a field up to the desktop.
#[derive(Default)]
struct Layer {
    framework: String,
    class: String,
    native_id: String,
    is_document: bool,
    /// Only for pages.
    address: String,
}

/// Goes by what a page cannot change. Firefox and Internet Explorer let a page choose the address they tell, so there
/// is no telling what the field is part of. Any other app chooses for itself what it tells, down to the names of its
/// frameworks and windows, so only the browsers that are known are believed. `program` is the one the window belongs to.
fn surroundings(
    path: &[Layer],
    program: Option<PathBuf>,
    installed_in: &[PathBuf],
    started_with: impl FnOnce() -> Option<Vec<String>>,
) -> Result<Surroundings> {
    let unsure = |text: &str| Err(Error::new(ErrorKind::Denied, format!("{text} Ask the user to fill it in.")));
    let lets_pages_choose =
        |layer: &Layer| matches!(layer.framework.as_str(), "Gecko" | "InternetExplorer") || layer.class.starts_with("Mozilla");
    if path.iter().any(lets_pages_choose) {
        return unsure("In this browser, the address of a page can be faked. Pages in Chrome and Edge work.");
    }
    let program = program.unwrap_or_default();
    if is_known_browser(&program, installed_in) {
        let is_page = |layer: &Layer| layer.native_id == PAGE_ID && layer.framework == CHROMIUM.0 && layer.is_document;
        let outermost = path.iter().rposition(is_page);
        if outermost.is_none_or(|at| !path[at..].iter().any(|layer| layer.class.starts_with(CHROMIUM.1))) {
            return unsure("This field belongs to the browser itself and not to a page, so it does not tell who gets the value.");
        }
        let addresses = path.iter().filter(|layer| is_page(layer)).map(|layer| layer.address.clone()).collect();
        return Ok(Surroundings::Pages { addresses, program, started_with: started_with() });
    }
    let shows_pages = |layer: &Layer| {
        layer.is_document || layer.native_id == PAGE_ID || layer.framework == CHROMIUM.0 || layer.class.starts_with(CHROMIUM.1)
    };
    Ok(if path.iter().any(shows_pages) { Surroundings::Viewer(program) } else { Surroundings::Program(program) })
}

/// The path is the one Windows tells, so no link or other way to write it gets here.
fn is_known_browser(program: &Path, installed_in: &[PathBuf]) -> bool {
    let program = program.to_string_lossy().to_lowercase();
    installed_in.iter().any(|folder| {
        let folder = folder.to_string_lossy().to_lowercase();
        let inside = program.strip_prefix(&folder).and_then(|rest| rest.strip_prefix('\\'));
        !folder.is_empty() && inside.is_some_and(|inside| BROWSERS.contains(&inside))
    })
}

/// The process that gets the value. An app can say of its elements that they belong to another process, but not of its
/// windows. `content` is the process of the Store app when the window is only the frame that Windows puts around it.
fn owner(window: u32, content: Option<u32>, element: u32) -> Result<u32> {
    if element != 0 && (element == window || Some(element) == content) {
        return Ok(element);
    }
    let text = "The app and Windows do not say the same about which program this field belongs to. Ask the user to fill it in.";
    Err(Error::new(ErrorKind::Denied, text))
}

/// Whether all of the value got there, going by what the field shows. Browsers show one dot for each unit of a
/// password. Nothing when the app does not tell.
fn got_there(shown: &[u16], wanted: &[u16], hides: bool) -> Option<bool> {
    let is_dots = shown.iter().all(|unit| *unit == shown[0]);
    match shown.len().cmp(&wanted.len()) {
        _ if shown == wanted => Some(true),
        _ if !hides => Some(false),
        _ if shown.is_empty() => None,
        std::cmp::Ordering::Equal if is_dots => Some(true),
        // Some apps always show the same number of dots.
        std::cmp::Ordering::Greater if is_dots => None,
        _ => Some(false),
    }
}

#[cfg(windows)]
mod real {
    use std::ptr;
    use std::thread::sleep;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, FOLDERID_ProgramFiles, FOLDERID_ProgramFilesX86, FOLDERID_System};
    use windows::Win32::UI::WindowsAndMessaging::FindWindowExW;
    use windows::core::{BSTR, w};
    use zerzura_core::consent::Seal;
    use zerzura_core::platform::{ElementId, Field, Fields, WindowId};
    use zerzura_core::secrets::Zeroizing;

    use super::*;
    use crate::elements::{CHANGE_LIMIT, Tools, address, in_apartment, is_nothing, outline, problem, text};
    use crate::files::known_folder;
    use crate::install::{UserSeal, split};
    use crate::remote::command_line;
    use crate::{Desktop, apps, screen};

    /// Deeper than any page. A page that goes deeper could hide where it ends.
    const DEEPEST: usize = 1000;

    /// The value the way Windows takes it, wiped when it is no longer needed.
    struct Wiped(BSTR);

    impl Wiped {
        fn new(text: &str) -> Self {
            // Made large enough at once: growing would leave a copy behind.
            let mut units = Zeroizing::new(Vec::with_capacity(text.len()));
            units.extend(text.encode_utf16());
            Self(BSTR::from_wide(&units))
        }
    }

    impl Drop for Wiped {
        fn drop(&mut self) {
            let units = self.0.as_ptr().cast_mut();
            for at in 0..self.0.len() {
                // SAFETY: the text is this long, and nobody else has it.
                unsafe { ptr::write_volatile(units.add(at), 0) };
            }
        }
    }

    /// The field first, then everything around it.
    fn path(tools: &Tools, field: &IUIAutomationElement) -> Result<Vec<Layer>> {
        let request = unsafe {
            let request = tools.automation.CreateCacheRequest().map_err(problem)?;
            for property in [UIA_FrameworkIdPropertyId, UIA_ClassNamePropertyId, UIA_AutomationIdPropertyId, UIA_ControlTypePropertyId] {
                request.AddProperty(property).map_err(problem)?;
            }
            request.SetTreeFilter(&tools.everything).map_err(problem)?;
            request
        };
        let desktop = unsafe { tools.automation.GetRootElement() }.map_err(problem)?;
        let mut raw = unsafe { field.BuildUpdatedCache(&request) }.map_err(problem)?;
        let mut path = Vec::new();
        while path.len() < DEEPEST {
            path.push(layer(&raw)?);
            raw = match unsafe { tools.walker.GetParentElementBuildCache(&raw, &request) } {
                Ok(parent) => parent,
                Err(e) if is_nothing(&e) => {
                    // Torn off from the rest, it could be part of anything.
                    let is_whole = unsafe { tools.automation.CompareElements(&raw, &desktop) }.map_err(problem)?.as_bool();
                    return if is_whole { Ok(path) } else { Err(Error::new(ErrorKind::Stale, "The field is no longer in its window.")) };
                }
                Err(e) => return Err(problem(e)),
            };
        }
        Err(Error::new(ErrorKind::Denied, "This field lies too deep in its page to tell for sure which page that is."))
    }

    fn layer(raw: &IUIAutomationElement) -> Result<Layer> {
        let known = |name: windows::core::Result<BSTR>| name.map(|name| text(&name)).map_err(problem);
        let mut layer = unsafe {
            Layer {
                framework: known(raw.CachedFrameworkId())?,
                class: known(raw.CachedClassName())?,
                native_id: known(raw.CachedAutomationId())?,
                is_document: raw.CachedControlType().map_err(problem)? == UIA_DocumentControlTypeId,
                address: String::new(),
            }
        };
        if layer.native_id == PAGE_ID {
            layer.address = address(raw)?;
        }
        Ok(layer)
    }

    /// What a browser was started with. What it starts for its pages has no windows, so the process of a window is the browser
    /// itself.
    fn started_with(process: u32) -> Option<Vec<String>> {
        let args = split(&command_line(process)?);
        // The first one is the program. Without it, the line could not be read.
        args.split_first().map(|(_, args)| args.to_vec())
    }

    /// The process of the Store app in this window, when that is one.
    fn store_app(window: HWND, process: u32) -> Option<u32> {
        let frame = known_folder(&FOLDERID_System).ok()?.join("ApplicationFrameHost.exe");
        let program = apps::program_path(process)?;
        if !program.to_string_lossy().eq_ignore_ascii_case(&frame.to_string_lossy()) {
            return None;
        }
        let content = unsafe { FindWindowExW(Some(window), None, w!("Windows.UI.Core.CoreWindow"), None) }.ok()?;
        (!content.is_invalid()).then(|| screen::process_of(content))
    }

    impl Fields for Desktop {
        fn field(&self, window: WindowId, element: ElementId) -> Result<Field> {
            in_apartment(|| {
                let tools = self.elements.tools()?;
                let target = self.elements.get(element)?;
                let raw = tools.anew(&target).map_err(problem)?;
                let window = HWND(window.0 as usize as *mut _);
                let process = screen::process_of(window);
                let owner = owner(process, store_app(window, process), unsafe { raw.CachedProcessId() }.map_err(problem)? as u32)?;
                if apps::is_ours(owner) {
                    return Err(screen::only_for_the_user());
                }
                let folders = [&FOLDERID_ProgramFiles, &FOLDERID_ProgramFilesX86, &FOLDERID_LocalAppData];
                let installed_in: Vec<_> = folders.into_iter().filter_map(|folder| known_folder(folder).ok()).collect();
                Ok(Field {
                    element: outline(&raw),
                    // The outline takes unknown for yes.
                    hides: unsafe { raw.CachedIsPassword() }.is_ok_and(|hides| hides.as_bool()),
                    surroundings: surroundings(&path(tools, &target)?, apps::program_path(owner), &installed_in, || started_with(owner))?,
                })
            })
        }

        fn fill(&self, element: ElementId, value: &str) -> Result<Option<bool>> {
            in_apartment(|| {
                let target = self.elements.get(element)?;
                let only_typing = || Error::new(ErrorKind::Unsupported, "This field can only be typed into.");
                let field: IUIAutomationValuePattern = match unsafe { target.GetCurrentPatternAs(UIA_ValuePatternId) } {
                    Ok(field) => field,
                    Err(e) if is_nothing(&e) || problem(e.clone()).kind == ErrorKind::Unsupported => return Err(only_typing()),
                    Err(e) => return Err(problem(e)),
                };
                let hides = unsafe { target.CurrentIsPassword() }.map_err(problem)?.as_bool();
                let value = Wiped::new(value);
                unsafe { field.SetValue(&value.0) }.map_err(problem)?;
                // Browsers pass the new value on and report it a moment later.
                let started = Instant::now();
                loop {
                    let Ok(shown) = (unsafe { field.CurrentValue() }) else { return Ok(None) };
                    let all = got_there(&shown, &value.0, hides);
                    if all == Some(true) || started.elapsed() >= CHANGE_LIMIT {
                        return Ok(all);
                    }
                    sleep(Duration::from_millis(25));
                }
            })
        }
    }

    impl Seal for Desktop {
        fn seal(&self, text: &str) -> Result<Vec<u8>> {
            UserSeal.seal(text)
        }
        fn open(&self, sealed: &[u8]) -> Option<String> {
            UserSeal.open(sealed)
        }
        fn user(&self) -> Result<String> {
            UserSeal.user()
        }
        fn number(&self, name: &str) -> Option<String> {
            UserSeal.number(name)
        }
        fn set_number(&self, name: &str, number: Option<&str>) -> Result<()> {
            UserSeal.set_number(name, number)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layer(framework: &str, class: &str, native_id: &str, address: &str) -> Layer {
        Layer { framework: framework.into(), class: class.into(), native_id: native_id.into(), address: address.into(), is_document: false }
    }

    fn web(native_id: &str, address: &str) -> Layer {
        Layer { is_document: native_id == PAGE_ID, ..layer("Chrome", "", native_id, address) }
    }

    fn window(class: &str) -> Layer {
        layer("Win32", class, "", "")
    }

    const BROWSER: &str = r"C:\Program Files\Google\Chrome\Application\chrome.exe";
    const APP: &str = r"C:\Apps\mail.exe";

    fn told(program: &str, path: &[Layer]) -> Result<Surroundings> {
        surroundings(path, Some(program.into()), &[r"C:\Program Files".into()], || Some(Vec::new()))
    }

    #[test]
    fn a_page_is_known_by_its_own_address_and_those_around_it() {
        let pages = |addresses: &[&str]| {
            let addresses = addresses.iter().map(|address| (*address).to_owned()).collect();
            Ok(Surroundings::Pages { addresses, program: BROWSER.into(), started_with: Some(Vec::new()) })
        };
        let frame = || web("RootWebArea", "https://frame.example/");
        let page = || web("RootWebArea", "https://page.example/");
        let browser = || window("Chrome_WidgetWin_1");
        assert_eq!(told(BROWSER, &[web("pass", ""), page(), browser()]), pages(&["https://page.example/"]));
        assert_eq!(
            told(BROWSER, &[web("pass", ""), frame(), web("ads", ""), page(), browser()]),
            pages(&["https://frame.example/", "https://page.example/"])
        );
        // Anything else with a value is a part of the page.
        let link = web("link", "https://bank.example/");
        let group = Layer { is_document: false, ..web("RootWebArea", "https://bank.example/") };
        for other in [link, group, layer("Win32", "", "RootWebArea", "https://bank.example/")] {
            assert_eq!(told(BROWSER, &[web("pass", ""), other, page(), browser()]), pages(&["https://page.example/"]));
        }
        assert_eq!(told(BROWSER, &[web("pass", ""), web("RootWebArea", ""), page(), browser()]), pages(&["", "https://page.example/"]));
    }

    #[test]
    fn an_app_is_known_by_its_program() {
        let path = [layer("WPF", "PasswordBox", "pass", ""), layer("WPF", "Window", "", ""), window("#32769")];
        assert_eq!(told(APP, &path), Ok(Surroundings::Program(APP.into())));
        assert_eq!(surroundings(&path, None, &[], || None), Ok(Surroundings::Program(PathBuf::new())));
    }

    #[test]
    fn an_app_is_never_taken_for_the_site_it_names() {
        let page = |framework: &str| Layer { is_document: true, ..layer(framework, "", "RootWebArea", "https://bank.example/") };
        let framed = |framework: &str| vec![layer(framework, "PasswordBox", "pass", ""), page(framework), window("Chrome_WidgetWin_1")];
        for path in [
            framed("WPF"),
            framed("Win32"),
            framed(""),
            // Everything as in the real one.
            framed("Chrome"),
            vec![window("Edit"), window("Chrome_WidgetWin_1")],
            vec![window("Edit"), layer("WPF", "", "RootWebArea", "https://bank.example/")],
            vec![window("Edit"), Layer { is_document: true, ..window("Page") }],
        ] {
            for program in [APP, r"C:\Apps\Google\Chrome\Application\chrome.exe"] {
                assert_eq!(told(program, &path), Ok(Surroundings::Viewer(program.into())));
            }
        }
    }

    #[test]
    fn what_cannot_be_told_for_sure_is_refused() {
        let page = || web("RootWebArea", "https://bank.example/");
        for (program, path, says) in [
            (BROWSER, vec![web("sign-in", ""), window("Chrome_WidgetWin_1")], "browser itself"),
            (BROWSER, vec![window("Edit"), window("Chrome_WidgetWin_1")], "browser itself"),
            (BROWSER, vec![web("pass", ""), page(), window("#32769")], "browser itself"),
            (BROWSER, vec![window("Chrome_X"), page(), window("Main")], "browser itself"),
            (APP, vec![layer("Gecko", "", "pass", ""), window("MozillaWindowClass")], "can be faked"),
            (APP, vec![window("Edit"), window("MozillaWindowClass")], "can be faked"),
            (APP, vec![layer("InternetExplorer", "", "pass", ""), window("IEFrame")], "can be faked"),
            // A page that takes the name of the one Chromium has.
            (APP, vec![layer("Gecko", "", "pass", ""), layer("Gecko", "", "RootWebArea", "https://bank.example/")], "can be faked"),
            (BROWSER, vec![web("pass", ""), page(), layer("Gecko", "", "", ""), window("Chrome_WidgetWin_1")], "can be faked"),
        ] {
            let error = told(program, &path).unwrap_err();
            assert!(error.kind == ErrorKind::Denied && error.message.contains(says), "{error}");
        }
    }

    #[test]
    fn a_browser_is_known_by_where_it_is_installed() {
        let installed_in: Vec<PathBuf> = [r"C:\Program Files", r"C:\Program Files (x86)", r"D:\Own\Local", ""].map(PathBuf::from).into();
        for (program, is_known) in [
            (r"C:\Program Files\Google\Chrome\Application\chrome.exe", true),
            (r"c:\program files (x86)\microsoft\edge\application\MSEDGE.EXE", true),
            (r"D:\Own\Local\Google\Chrome\Application\chrome.exe", true),
            (r"D:\Own\Downloads\Google\Chrome\Application\chrome.exe", false),
            (r"C:\Program Files\Evil\Google\Chrome\Application\chrome.exe", false),
            (r"C:\Program Files\Google\Chrome\Application\evil.exe", false),
            (r"C:\Program FilesGoogle\Chrome\Application\chrome.exe", false),
            (r"Google\Chrome\Application\chrome.exe", false),
            (r"\Google\Chrome\Application\chrome.exe", false),
            (r"C:\Program Files\Viewer\viewer.exe", false),
            ("", false),
        ] {
            assert_eq!(is_known_browser(Path::new(program), &installed_in), is_known, "{program}");
        }
    }

    #[test]
    fn a_field_belongs_to_the_process_of_its_window() {
        assert_eq!(owner(7, None, 7), Ok(7));
        assert_eq!(owner(7, Some(8), 8), Ok(8), "a Store app in its frame");
        for (window, content, element) in [(7, None, 8), (7, Some(8), 9), (0, None, 0), (7, None, 0), (0, None, 7)] {
            assert_eq!(owner(window, content, element).unwrap_err().kind, ErrorKind::Denied, "{window} {content:?} {element}");
        }
    }

    #[test]
    fn dots_tell_how_much_got_there() {
        let units = |text: &str| text.encode_utf16().collect::<Vec<_>>();
        for (shown, hides, all) in [
            ("a🔑b", false, Some(true)),
            ("a🔑", false, Some(false)),
            ("", false, Some(false)),
            ("••••", false, Some(false)),
            ("a🔑b", true, Some(true)),
            ("••••", true, Some(true)),
            ("•••", true, Some(false)),
            ("••••••••", true, None),
            ("", true, None),
            ("abcd", true, Some(false)),
        ] {
            assert_eq!(got_there(&units(shown), &units("a🔑b"), hides), all, "{shown:?} {hides}");
        }
    }
}
