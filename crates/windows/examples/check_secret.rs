//! Fills made-up secrets into a window and a web page of its own, and then looks for them in everything it can get.
//! `check_secret.exe <result file>`
//! Shows a window and a browser of its own for a moment. Nobody has to do anything, and it ends within a minute.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

/// What is filled in. The spaces, the accent and the key are there because they are hard to type.
#[cfg(windows)]
const WORDS: &str = "Kite & harbor é🔑 42";
/// Easy to read in a picture.
#[cfg(windows)]
const CODE: &str = "Harvest 4719 River";
#[cfg(windows)]
const USER: &str = "check@example.com";

#[cfg(windows)]
mod check {
    use std::collections::HashSet;
    use std::fs::{self, File};
    use std::io::{self, Write};
    use std::net::TcpListener;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::{self, sleep};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, TH32CS_SNAPTHREAD, THREADENTRY32, Thread32First, Thread32Next,
    };
    use windows::Win32::System::JobObjects::*;
    use windows::Win32::System::Threading::{
        CREATE_SUSPENDED, OpenProcess, OpenThread, PROCESS_QUERY_LIMITED_INFORMATION, ResumeThread, THREAD_SUSPEND_RESUME,
    };
    use windows::core::{BOOL, Owned};
    use zerzura_core::config::Config;
    use zerzura_core::consent::Seal;
    use zerzura_core::guard::{Deed, Goal, Guard};
    use zerzura_core::install::{Setup, System};
    use zerzura_core::mode::{Mode, is_on_site, odd_switch, opener_of_browser, page_around};
    use zerzura_core::platform::*;
    use zerzura_core::presence::{Answer, Presence, Question, State, StopHandler};
    use zerzura_core::session::{Hub, Session};
    use zerzura_core::tools::{self, Part};
    use zerzura_core::{Cancel, Error, ErrorKind, Result, secrets};
    use zerzura_windows::Desktop;
    use zerzura_windows::install::{Computer, UserSeal};

    use super::{CODE, USER, WORDS, page, window};

    const LIMIT: Duration = Duration::from_secs(52);

    fn failed(e: impl std::fmt::Display) -> Error {
        Error::new(ErrorKind::Failed, e.to_string())
    }

    fn wait_for<T>(what: &str, limit: u64, mut look: impl FnMut() -> Result<Option<T>>) -> Result<T> {
        let started = Instant::now();
        loop {
            if let Some(found) = look()? {
                return Ok(found);
            }
            if started.elapsed() > Duration::from_secs(limit) {
                return Err(Error::new(ErrorKind::Timeout, format!("{what} did not come in {limit} seconds.")));
            }
            sleep(Duration::from_millis(100));
        }
    }

    /// Written line by line, so an early end still leaves what was found so far.
    struct Report(Mutex<(Option<File>, usize, usize)>);

    impl Report {
        fn line(&self, line: &str) {
            println!("{line}");
            if let Ok(mut state) = self.0.lock()
                && let Some(file) = &mut state.0
            {
                let _ = writeln!(file, "{line}");
                let _ = file.flush();
            }
        }
        fn check(&self, what: &str, passed: bool, detail: &str) {
            if let Ok(mut state) = self.0.lock() {
                *(if passed { &mut state.1 } else { &mut state.2 }) += 1;
            }
            self.line(&format!("{} {what}: {detail}", if passed { "PASS" } else { "FAIL" }));
        }
        fn refused(&self, what: &str, (is_error, text): (bool, String), reason: &str) {
            self.check(what, is_error && text.contains(reason), &text);
        }
        fn end(&self, how: &str) -> bool {
            let (passed, failed) = self.0.lock().map(|state| (state.1, state.2)).unwrap_or((0, 1));
            self.line(&format!("\n{how}: {passed} passed, {failed} failed"));
            failed == 0
        }
    }

    /// The folder and the programs of this check. None of it stays, and the programs end with this one however it ends.
    struct Traces {
        folder: PathBuf,
        programs: OwnedHandle,
    }

    const FOLDER: &str = "zerzura-check-secret-";

    impl Traces {
        fn new() -> Result<Self> {
            let all = std::env::temp_dir();
            for entry in fs::read_dir(&all).map_err(failed)?.flatten() {
                // From a run that was ended by force.
                if entry.file_name().to_str().and_then(|name| name.strip_prefix(FOLDER)).is_some_and(|rest| rest.parse::<u32>().is_ok()) {
                    let _ = fs::remove_dir_all(entry.path());
                }
            }
            let folder = all.join(format!("{FOLDER}{}", std::process::id()));
            for part in ["own", "kept"] {
                fs::create_dir_all(folder.join(part)).map_err(failed)?;
            }
            // SAFETY: nobody else has the handle.
            let programs = unsafe { OwnedHandle::from_raw_handle(CreateJobObjectW(None, None).map_err(failed)?.0) };
            let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let size = size_of_val(&limits) as u32;
            unsafe {
                SetInformationJobObject(
                    HANDLE(programs.as_raw_handle()),
                    JobObjectExtendedLimitInformation,
                    (&raw const limits).cast(),
                    size,
                )
            }
            .map_err(failed)?;
            Ok(Self { folder, programs })
        }
        /// It is held until it belongs to the others, so nothing it starts gets away.
        fn start(&self, command: &mut Command) -> Result<Child> {
            let mut child = command.creation_flags(CREATE_SUSPENDED.0).spawn().map_err(failed)?;
            let joined = unsafe { AssignProcessToJobObject(HANDLE(self.programs.as_raw_handle()), HANDLE(child.as_raw_handle())) };
            if let Err(e) = joined.map_err(failed).and_then(|()| let_go(child.id())) {
                let _ = child.kill();
                return Err(e);
            }
            Ok(child)
        }
        fn has(&self, process: u32) -> bool {
            let mut is_one = BOOL(0);
            unsafe {
                let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, process) else { return false };
                let process = Owned::new(process);
                let asked = IsProcessInJob(*process, Some(HANDLE(self.programs.as_raw_handle())), &mut is_one);
                asked.is_ok() && is_one.as_bool()
            }
        }
        /// A window of one of the programs. Another one can have the same title.
        fn titled(&self, desktop: &Desktop, title: &str) -> Result<Window> {
            let is_it = |window: &Window| window.title.contains(title) && self.has(window.pid);
            wait_for(&format!("The window {title:?}"), 15, || Ok(desktop.windows()?.into_iter().find(is_it)))
        }
        fn remove(&self) -> bool {
            let _ = unsafe { TerminateJobObject(HANDLE(self.programs.as_raw_handle()), 1) };
            let _ = secrets::forget(&self.folder.join("own").join("config.json"), &UserSeal);
            // The browser lets go of its files a moment after it has ended.
            (0..30).any(|_| {
                let _ = fs::remove_dir_all(&self.folder);
                sleep(Duration::from_millis(100));
                !self.folder.exists()
            })
        }
    }

    /// A program that is held has only one thread.
    fn let_go(process: u32) -> Result<()> {
        unsafe {
            let all = Owned::new(CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0).map_err(failed)?);
            let mut thread = THREADENTRY32 { dwSize: size_of::<THREADENTRY32>() as u32, ..THREADENTRY32::default() };
            let mut found = Thread32First(*all, &mut thread);
            while found.is_ok() && thread.th32OwnerProcessID != process {
                found = Thread32Next(*all, &mut thread);
            }
            found.map_err(failed)?;
            let thread = Owned::new(OpenThread(THREAD_SUSPEND_RESUME, false, thread.th32ThreadID).map_err(failed)?);
            if ResumeThread(*thread) == u32::MAX { Err(failed("The program did not start.")) } else { Ok(()) }
        }
    }

    /// Allows whatever it is asked, and keeps the questions.
    #[derive(Default)]
    struct User(Mutex<Vec<String>>);

    impl Presence for User {
        fn on_stop(&self, _stop: StopHandler) {}
        fn show(&self, _state: State) -> Result<()> {
            Ok(())
        }
        fn is_visible(&self) -> bool {
            true
        }
        fn ask(&self, question: &Question, _cancel: &Cancel) -> Result<Answer> {
            self.0.lock().map_err(failed)?.push(question.text.clone());
            Ok(Answer::Choice { choice: question.choices.first().cloned().unwrap_or_default(), text: None })
        }
    }

    /// The real desktop, but a click or a key only goes out while the window of this check is in front, and under the
    /// pointer. What started this program may bring another window back at any moment, and nothing may land there.
    struct Careful {
        desktop: Desktop,
        only: Mutex<Option<WindowId>>,
        /// How many keys are down.
        held: AtomicUsize,
    }

    /// Long enough for whoever started this program to be done with the windows.
    const TO_GET_READY: u64 = 3;

    impl Careful {
        fn new() -> Arc<Self> {
            Arc::new(Self { desktop: Desktop::new(), only: Mutex::default(), held: AtomicUsize::new(0) })
        }

        fn is_in_front(&self, at: Option<Point>) -> Result<bool> {
            let only = *self.only.lock().map_err(failed)?;
            let is_there = || Ok(at.map(|at| self.desktop.window_at(at)).transpose()?.is_none_or(|there| there == only));
            Ok(only.is_some() && self.desktop.foreground()? == only && is_there()?)
        }

        /// Waits at the last moment, just before something is sent.
        fn wait(&self, by_mouse: bool) -> Result<()> {
            // Nothing stays down while it waits: the user may be typing in the other window.
            let limit = if self.held.load(Ordering::Relaxed) == 0 { TO_GET_READY } else { 0 };
            let ready = || Ok(self.is_in_front(by_mouse.then(|| self.desktop.pointer()).transpose()?)?.then_some(()));
            wait_for("The window of this check in front", limit, ready)
                .map_err(|e| Error::new(ErrorKind::Denied, format!("{} So nothing was sent.", e.message)))
        }

        /// Brings the window to the front, and waits until it stays there and can be seen where the element is.
        fn prepare(&self, window: &Window, name: &str) -> Result<()> {
            *self.only.lock().map_err(failed)? = Some(window.id);
            let mut in_a_row = 0;
            wait_for(&format!("The window with {name:?} in front"), TO_GET_READY, || {
                let all = self.desktop.read(Root::Window(window.id), Scope::Interactive)?;
                let place = all.iter().find(|element| element.name == name).map(|element| element.bounds.center());
                self.desktop.forget(&all.iter().map(|element| element.id).collect::<Vec<_>>());
                if place.is_some() && self.is_in_front(place)? {
                    in_a_row += 1;
                } else {
                    in_a_row = 0;
                    let _ = self.desktop.focus_window(window.id);
                }
                Ok((in_a_row >= 4).then_some(()))
            })
            .map_err(|e| Error::new(e.kind, format!("NOT DONE. {} Nothing was clicked or typed.", e.message)))
        }
    }

    macro_rules! pass_on {
        ($($trait:ident { $($name:ident($($arg:ident: $kind:ty),*) $(-> $result:ty)?;)* })*) => {
            $(impl $trait for Careful {
                $(fn $name(&self, $($arg: $kind),*) $(-> $result)? {
                    self.desktop.$name($($arg),*)
                })*
            })*
        };
    }

    pass_on! {
        Screen {
            displays() -> Result<Vec<Display>>;
            windows() -> Result<Vec<Window>>;
            window_at(at: Point) -> Result<Option<WindowId>>;
            foreground() -> Result<Option<WindowId>>;
            is_own(window: WindowId) -> bool;
            focus_window(window: WindowId) -> Result<()>;
            change_window(window: WindowId, change: WindowChange) -> Result<()>;
            capture(area: Rect) -> Result<Image>;
            capture_window(window: WindowId) -> Result<Image>;
        }
        Elements {
            read(root: Root, scope: Scope) -> Result<Vec<Element>>;
            is_at(element: ElementId, at: Point) -> Result<bool>;
            locate(element: ElementId) -> Result<Rect>;
            act(element: ElementId, action: &ElementAction) -> Result<()>;
            press(element: ElementId) -> Result<bool>;
            text(root: Root, most: usize) -> Result<Option<Writing>>;
            focused() -> Result<Option<Element>>;
            path(element: ElementId) -> Result<Vec<Element>>;
            path_at(at: Point) -> Result<Vec<Element>>;
            forget(elements: &[ElementId]);
        }
        Clipboard {
            clipboard_text() -> Result<Option<String>>;
            set_clipboard_text(text: &str) -> Result<()>;
            set_clipboard_files(files: &[PathBuf]) -> Result<()>;
            clear_clipboard() -> Result<()>;
        }
        Files {
            user_folder(folder: UserFolder) -> io::Result<Option<PathBuf>>;
            startup_folders() -> io::Result<Vec<PathBuf>>;
            file_id(path: &Path) -> io::Result<FileId>;
            free_space(folder: &Path) -> io::Result<u64>;
            copy_file(from: &Path, source: FileId, to: &Path, go_on: &mut dyn FnMut() -> bool) -> io::Result<()>;
            rename_file(from: &Path, to: &Path, replace: bool) -> io::Result<()>;
        }
        Reader {
            read_picture(picture: &Image) -> Result<Vec<Vec<Word>>>;
        }
        Fields {
            field(window: WindowId, element: ElementId) -> Result<Field>;
            fill(element: ElementId, value: &str) -> Result<Option<bool>>;
        }
        Seal {
            seal(text: &str) -> Result<Vec<u8>>;
            open(sealed: &[u8]) -> Option<String>;
            user() -> Result<String>;
            number(name: &str) -> Option<String>;
            set_number(name: &str, number: Option<&str>) -> Result<()>;
        }
    }

    /// Nothing is started, or a file would open in an app of the user when Zerzura fails to refuse it.
    impl Apps for Careful {
        fn launch(&self, _launch: &Launch) -> Result<Option<u32>> {
            Err(failed("NOT REFUSED: it would have been started."))
        }
        fn started(&self, pid: u32) -> Option<u64> {
            self.desktop.started(pid)
        }
    }

    impl Recorder for Careful {
        fn local_time(&self) -> [u16; 6] {
            self.desktop.local_time()
        }
        fn record<'a>(&'a self, film: &Film, audience: Arc<dyn Audience>) -> Result<Box<dyn Recording + 'a>> {
            self.desktop.record(film, audience)
        }
    }

    impl Input for Careful {
        fn person_seen(&self) -> Result<Option<Duration>> {
            self.desktop.person_seen()
        }
        fn pointer(&self) -> Result<Point> {
            self.desktop.pointer()
        }
        fn move_pointer(&self, to: Point) -> Result<()> {
            self.desktop.move_pointer(to)
        }
        // What is held down is always let go.
        fn mouse(&self, button: MouseButton, press: Press) -> Result<()> {
            if press == Press::Down {
                self.wait(true)?;
            }
            self.desktop.mouse(button, press)
        }
        fn wheel(&self, vertical: i32, horizontal: i32) -> Result<()> {
            self.wait(true)?;
            self.desktop.wheel(vertical, horizontal)
        }
        fn key(&self, key: Key, press: Press) -> Result<()> {
            if press == Press::Down {
                self.wait(false)?;
                self.held.fetch_add(1, Ordering::Relaxed);
            } else {
                let _ = self.held.try_update(Ordering::Relaxed, Ordering::Relaxed, |held| held.checked_sub(1));
            }
            self.desktop.key(key, press)
        }
        fn character(&self, character: char) -> Result<()> {
            self.wait(false)?;
            self.desktop.character(character)
        }
    }

    struct Zerzura<'a> {
        desktop: Arc<Careful>,
        hub: Arc<Hub>,
        session: Arc<Session>,
        user: Arc<User>,
        /// Everything that was ever answered.
        told: &'a Mutex<String>,
        pictures: Mutex<Vec<Vec<u8>>>,
    }

    impl<'a> Zerzura<'a> {
        fn new(settings: &Path, told: &'a Mutex<String>) -> Result<Self> {
            // Its own keys count as a person, and here only the questions about secrets matter.
            let config = Config { mode: Mode::Bypass, in_use: Duration::ZERO, ..Config::load(settings)? };
            let user = Arc::new(User::default());
            let desktop = Careful::new();
            let hub = Hub::new(config, desktop.clone(), user.clone(), tools::all());
            Ok(Self { session: hub.open()?, desktop, hub, user, told, pictures: Mutex::default() })
        }

        /// Whether it is a problem, and the answer.
        fn call(&self, tool: &str, args: Value) -> Result<(bool, String)> {
            let work = self.hub.start(&self.session, 1.into(), tool).map_err(|_| failed(format!("{tool} did not start")))?;
            let output = self.hub.run(work, args);
            let mut all = String::new();
            for part in output.parts {
                match part {
                    Part::Text(text) => all += &(text + "\n"),
                    Part::Png(file) => self.pictures.lock().map_err(failed)?.push(file),
                }
            }
            self.told.lock().map_err(failed)?.push_str(&all);
            Ok((output.is_error, all.trim_end().to_owned()))
        }

        fn find(&self, window: &Window, role: &str, name: &str) -> Result<String> {
            wait_for(&format!("The element {name:?}"), 10, || {
                let args = json!({ "window_id": window.id.0, "name": name, "exact": true, "role": role });
                let (_, found) = self.call("desktop_find", args)?;
                Ok(found.split_whitespace().find(|word| word.starts_with("@s")).map(str::to_owned))
            })
        }

        fn fill(&self, window: &Window, name: &str, field: &str) -> Result<(bool, String)> {
            let args = json!({ "name": "check", "field": field, "ref_id": self.find(window, "textfield", name)? });
            self.with_input(window, name, "fill_secret", args)
        }

        /// For everything that may click or type.
        fn with_input(&self, window: &Window, name: &str, tool: &str, args: Value) -> Result<(bool, String)> {
            match self.desktop.prepare(window, name) {
                Ok(()) => self.call(tool, args),
                Err(e) => Ok((true, e.message)),
            }
        }

        fn questions(&self) -> Vec<String> {
            self.user.0.lock().map(|asked| asked.clone()).unwrap_or_default()
        }
    }

    pub fn main() {
        let desktop = Desktop::new();
        let args: Vec<String> = std::env::args().skip(1).collect();
        if let [first, folder] = &args[..]
            && first == "--window"
        {
            return window::show(Path::new(folder));
        }
        let report = Report(Mutex::new((args.first().and_then(|path| File::create(path).ok()), 0, 0)));
        let traces = match Traces::new() {
            Ok(traces) => traces,
            Err(e) => return report.check("the run", false, &e.to_string()),
        };
        let started = Instant::now();
        thread::scope(|scope| {
            scope.spawn(|| {
                // Work that hangs in the system cannot be cancelled, so the program ends with it.
                sleep(LIMIT);
                traces.remove();
                report.end("OUT OF TIME");
                std::process::exit(9);
            });
            if let Err(e) = own_window(&desktop, &traces, &report) {
                report.check("the window", false, &e.to_string());
            }
            if let Err(e) = own_page(&desktop, &traces, &report) {
                report.check("the page", false, &e.to_string());
            }
            report.check("nothing is left behind", traces.remove(), &traces.folder.display().to_string());
            let is_good = report.end(&format!("DONE in {:.1} s", started.elapsed().as_secs_f64()));
            std::process::exit(i32::from(!is_good));
        });
    }

    fn has_value(text: &str) -> bool {
        [WORDS, CODE].iter().any(|value| text.contains(value))
    }

    /// What this window says about its fields, once it says all of this.
    fn says(folder: &Path, wanted: &[&str]) -> (bool, String) {
        let read = || fs::read_to_string(folder.join(window::STATE)).unwrap_or_default();
        let done = wait_for("It", 2, || Ok(wanted.iter().all(|line| read().lines().any(|said| said == *line)).then_some(()))).is_ok();
        (done, read().trim_end().replace('\n', ", "))
    }

    /// The colours of a picture, row by row.
    struct Picture {
        width: i32,
        pixels: Vec<[u8; 3]>,
    }

    impl Picture {
        fn real(image: &Image) -> Self {
            let pixels = image.bgrx.as_chunks::<4>().0.iter().map(|[blue, green, red, _]| [*red, *green, *blue]).collect();
            Self { width: image.width as i32, pixels }
        }
        fn told(file: &[u8]) -> Result<Self> {
            let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info().map_err(failed)?;
            let mut rgb = vec![0; reader.output_buffer_size().ok_or_else(|| failed("The picture is too large."))?];
            let width = reader.next_frame(&mut rgb).map_err(failed)?.width as i32;
            Ok(Self { width, pixels: rgb.as_chunks::<3>().0.to_vec() })
        }
        /// How many colours there are at this place of the screen.
        fn colours(&self, window: &Window, place: &Rect) -> usize {
            let place = place.intersect(&window.bounds);
            let at = |x, y| self.pixels.get(((y - window.bounds.top) * self.width + x - window.bounds.left) as usize);
            let all = (place.top..place.bottom).flat_map(|y| (place.left..place.right).filter_map(move |x| at(x, y)));
            all.collect::<HashSet<_>>().len()
        }
    }

    /// As when the owner says yes to both questions.
    fn keep(folder: &Path, settings: &Path, desktop: &Desktop) -> Result<bool> {
        let id_of = |path: &Path| desktop.file_id(path);
        let originals = secrets::find(folder, &id_of)?.keep(settings, &UserSeal)?;
        Ok(originals.iter().all(|file| file.delete(&id_of) && !file.path.exists()))
    }

    fn own_window(desktop: &Desktop, traces: &Traces, report: &Report) -> Result<()> {
        let (own, kept) = (traces.folder.join("own"), traces.folder.join("kept"));
        let (settings, token, file) = (own.join("config.json"), own.join("token"), kept.join("check.env"));
        fs::write(&token, "0".repeat(40)).map_err(failed)?;
        fs::write(&settings, json!({ "tokenFile": token, "dataDir": own, "logFile": own.join("actions.jsonl") }).to_string())
            .map_err(failed)?;
        fs::write(&file, format!("username={USER}\npassword='{WORDS}'\ncode={CODE}\n")).map_err(failed)?;
        report.check("the original file is deleted", keep(&kept, &settings, desktop)?, "");

        let program = std::env::current_exe().map_err(failed)?;
        let mut shown = traces.start(Command::new(program).arg("--window").arg(&traces.folder))?;
        let window = traces.titled(desktop, window::TITLE)?;
        let told = Mutex::default();
        let first = Zerzura::new(&settings, &told)?;
        let list = first.call("secret_list", json!({}))?;
        report.check("the names can be listed", !list.0 && list.1.contains("username, password, code"), &list.1);
        let filled = first.fill(&window, window::PASSWORD, "code")?;
        let (all, state) = says(&traces.folder, &["password whole"]);
        report.check("a password field is filled in", all && !filled.0, &format!("{} It says: {state}", filled.1));
        let tells = if filled.1.contains("does not tell") { "does not tell" } else { "tells" };
        report.line(&format!("     this kind of field {tells} how much got there"));
        let asked = first.questions();
        report.check("the first time is asked", asked.len() == 1 && asked[0].contains(".exe"), &format!("{asked:?}"));

        // Everything from here on is after a restart.
        let then = Zerzura::new(&settings, &told)?;
        let again = then.fill(&window, window::PASSWORD, "code")?;
        report.check("the second time is not asked", !again.0 && then.questions().is_empty(), &again.1);
        report.refused("no password goes into a plain field", then.fill(&window, window::NOTE, "code")?, "no password field");
        let filled = then.fill(&window, window::NOTE, "username")?;
        let (all, state) = says(&traces.folder, &["note whole"]);
        report.check("a user name does", all && !filled.0, &format!("{} It says: {state}", filled.1));

        let started = Instant::now();
        let filled = then.fill(&window, window::KEYS_ONLY, "password")?;
        let (all, state) = says(&traces.folder, &["keys whole"]);
        let detail = format!("{} In {} ms. It says: {state}", filled.1, started.elapsed().as_millis());
        report.check("a field that takes only keys is typed into", all && !filled.0 && filled.1.contains("does not tell"), &detail);
        let stopped = then.fill(&window, window::MOVES_ON, "password")?;
        report.refused("typing stops when the focus moves on", stopped, "Only a part");
        sleep(Duration::from_millis(300));
        let strays = says(&traces.folder, &[]).1;
        let count = strays.split(", ").find_map(|line| line.strip_prefix("strays ")?.parse::<usize>().ok());
        report.check("at most one letter goes astray", count.is_some_and(|count| count <= 1) && strays.contains("moves other"), &strays);

        if let Err(e) = show_all(desktop, &window, &then, report) {
            report.check("showing what was filled in", false, &e.to_string());
        }

        let sealed = secrets::file(&settings);
        report.refused("what is kept does not open", then.call("desktop_launch", json!({ "app": sealed }))?, "only the user may");
        let told = told.lock().map_err(failed)?;
        report.check("no answer holds a value", !has_value(&told), &format!("{} letters read", told.len()));
        for entry in fs::read_dir(&own).map_err(failed)? {
            let path = entry.map_err(failed)?.path();
            if path.is_dir() {
                continue;
            }
            let text = String::from_utf8_lossy(&fs::read(&path).map_err(failed)?).into_owned();
            let name = path.file_name().unwrap_or_default().display().to_string();
            report.check("no file of Zerzura holds a value", !has_value(&text), &name);
            if path == secrets::file(&own.join("config.json")) {
                report.check("what is kept is sealed", !text.contains("check") && !text.contains(USER), &name);
            }
        }
        let _ = shown.kill();
        damaged(&settings, &own, report)
    }

    /// Now the window shows what was filled in, as many apps can.
    fn show_all(desktop: &Desktop, window: &Window, then: &Zerzura, report: &Report) -> Result<()> {
        let id = window.id.0;
        let field = then.find(window, "textfield", window::PASSWORD)?;
        let button = then.find(window, "button", window::SHOW)?;
        let (is_error, text) = then.with_input(window, window::SHOW, "desktop_click", json!({ "ref_id": button }))?;
        if is_error {
            return Err(failed(text));
        }
        // As it really is, without anything hidden.
        let place = wait_for("The value in plain sight", 3, || {
            let all: Vec<Element> = desktop.read(Root::Window(window.id), Scope::Everything)?;
            Ok(all.iter().find(|element| element.name == window::PASSWORD && element.value == CODE).map(|element| element.bounds))
        })?;
        for (tool, args) in [
            ("desktop_find", json!({ "window_id": id, "name": window::PASSWORD })),
            ("desktop_snapshot", json!({ "window_id": id, "everything": true })),
        ] {
            let (_, text) = then.call(tool, args)?;
            report.check(&format!("{tool} hides it"), text.contains("[secret]") && !has_value(&text), &text.replace('\n', " | "));
        }
        let pressed = then.with_input(window, window::SHOW, "desktop_press", json!({ "window_id": id, "combo": "backspace" }))?;
        report.refused("no key can take it apart", pressed, "Hide it again first");
        let menu = then.with_input(window, window::PASSWORD, "desktop_click", json!({ "ref_id": field, "button": "right" }))?;
        report.refused("no menu can copy it", menu, "Hide it again first");
        let filled =
            then.with_input(window, window::PASSWORD, "fill_secret", json!({ "name": "check", "field": "code", "ref_id": field }))?;
        report.refused("a field that was hidden before gets nothing", filled, "no password field");
        let (_, read) = then.call("desktop_read", json!({ "window_id": id }))?;
        report.check("desktop_read hides it", read.contains("[secret]") && !has_value(&read), &read.replace('\n', " | "));

        let real = Picture::real(&desktop.capture_window(window.id)?);
        then.call("desktop_screenshot", json!({ "window_id": id }))?;
        let pictures = then.pictures.lock().map_err(failed)?;
        let told = Picture::told(pictures.last().ok_or_else(|| failed("There is no picture."))?)?;
        let (before, after) = (real.colours(window, &place), told.colours(window, &place));
        report.check("a picture covers the field", before > 1 && after == 1, &format!("{before} colours really, {after} in the picture"));
        let (before, after) = (real.colours(window, &window.bounds), told.colours(window, &window.bounds));
        report.check("the rest of the picture is there", after > 1, &format!("{before} colours really, {after} in the picture"));
        Ok(())
    }

    fn damaged(settings: &Path, own: &Path, report: &Report) -> Result<()> {
        let file = secrets::file(&own.join("config.json"));
        report.check("the seal counts while it is whole", secrets::are_kept(settings, &UserSeal), "");
        let mut sealed = fs::read(&file).map_err(failed)?;
        if let Some(last) = sealed.last_mut() {
            *last ^= 1;
        }
        fs::write(&file, sealed).map_err(failed)?;
        report.check("a damaged seal counts for nothing", !secrets::are_kept(settings, &UserSeal), "");
        Ok(())
    }

    /// Chrome or Edge, whichever is there.
    fn browser() -> Option<PathBuf> {
        let places = [
            ("ProgramFiles", r"Google\Chrome\Application\chrome.exe"),
            ("ProgramFiles(x86)", r"Google\Chrome\Application\chrome.exe"),
            ("LocalAppData", r"Google\Chrome\Application\chrome.exe"),
            ("ProgramFiles(x86)", r"Microsoft\Edge\Application\msedge.exe"),
            ("ProgramFiles", r"Microsoft\Edge\Application\msedge.exe"),
        ];
        places
            .iter()
            .filter_map(|(folder, program)| Some(PathBuf::from(std::env::var_os(folder)?).join(program)))
            .find(|path| path.exists())
    }

    /// Nothing is typed or pressed here either.
    fn scripts_are_noticed(window: &Window, desktop: &Desktop, report: &Report) -> Result<()> {
        let started = desktop.started(window.pid);
        report.check("the browser has a start", started.is_some() && started == desktop.started(window.pid), &format!("{started:?}"));
        let guard = Guard::new(Arc::new(Desktop::new()));
        let all = guard.read(Root::Window(window.id), Scope::Interactive)?;
        let id = all.iter().find(|element| element.name == page::FIELD).ok_or_else(|| failed("There is no field."))?.id;
        let path = guard.path(id)?;
        report.check(
            "the page tells its address on the way up",
            is_on_site(&path),
            &format!("{:?}", page_around(&path).map(|page| &page.value)),
        );
        guard.check_deed(Some(window.id), Deed::Type("JavaScript: The Good Parts"), Goal::Element(id))?;
        let told = guard.check_no_scripts(window.id);
        report.check("a word on a page is no script", told.is_ok(), &format!("{told:?}"));
        // Without this, nobody would know that a click there opens a menu.
        let opens = |element: &&Element| guard.path(element.id).is_ok_and(|path| opener_of_browser(&path).is_some());
        let openers: Vec<_> = all.iter().filter(opens).map(|element| (&element.name, element.states.expanded)).collect();
        report.check("the browser tells which button opens its menu", !openers.is_empty(), &format!("{openers:?}"));
        guard.check_deed(Some(window.id), Deed::Press(&[Key::F(12)]), Goal::Focus)?;
        let told = guard.check_no_scripts(window.id);
        report.check("the tools of the browser are noticed", told.is_err(), &format!("{told:?}"));
        Ok(())
    }

    /// A page from this computer, in a browser that shares nothing with the one of the user.
    /// What may be used while the page has a filled field. Nothing is clicked or pressed here.
    fn only_the_page(desktop: &Desktop, window: &Window, id: ElementId, report: &Report) -> Result<()> {
        let guard = Guard::new(Arc::new(Desktop::new()));
        let all = guard.read(Root::Window(window.id), Scope::Interactive)?;
        let find = |name: &str| all.iter().find(|element| element.name == name).ok_or_else(|| failed(format!("There is no {name:?}.")));
        let field = find(page::FIELD)?;
        guard.cover_from_now_on(window.id, field)?;
        let may = |deed: Deed, goal: Goal| guard.check_deed(Some(window.id), deed, goal);
        let click = Deed::Click(MouseButton::Left);
        for (what, goal) in [
            ("the field", Goal::Element(field.id)),
            ("a field in a frame", Goal::Element(find(page::FRAMED)?.id)),
            ("a place in the page", Goal::Place(field.bounds.center())),
        ] {
            let told = may(click, goal);
            report.check(&format!("{what} can still be clicked"), told.is_ok(), &format!("{told:?}"));
        }
        let page = desktop.path(id)?.into_iter().rfind(|element| element.role == Role::Document).ok_or_else(|| failed("No page."))?;
        let around = all.iter().find(|element| element.role == Role::Button && element.bounds.intersect(&page.bounds).is_empty());
        let around = around.ok_or_else(|| failed("The browser has no button around the page."))?;
        for (what, goal) in [("element", Goal::Element(around.id)), ("place", Goal::Place(around.bounds.center()))] {
            let told = may(click, goal);
            let is_right = told.as_ref().is_err_and(|e| e.message.contains("only its page"));
            report.check(&format!("the browser around it cannot, by {what}"), is_right, &format!("{:?}: {told:?}", around.name));
        }
        let told = may(Deed::Click(MouseButton::Right), Goal::Element(field.id));
        report.check("no menu of the page opens", told.is_err(), &format!("{told:?}"));
        desktop.focus_window(window.id)?;
        let reached = wait_for("The focus in the page", 3, || {
            desktop.act(id, &ElementAction::Focus)?;
            Ok(may(Deed::Press(&[Key::Enter]), Goal::Focus).is_ok().then_some(()))
        });
        report.check("keys can still go to the page", reached.is_ok(), &format!("{reached:?}"));
        let told = may(Deed::Press(&[Key::Control, Key::Char('l')]), Goal::Focus);
        report.check("no key leads out of it", told.is_err(), &format!("{told:?}"));
        Ok(())
    }

    /// What the browsers of the user were started with, by the names of the switches only. Nothing else is told, and nothing is
    /// done to them.
    fn usual_switches(traces: &Traces, report: &Report) -> Result<()> {
        let computer = Computer::new(&Setup::new(traces.folder.join("none"), "Zerzura check", "0"))?;
        for process in computer.processes()? {
            let name = process.program.rsplit('\\').next().unwrap_or_default().to_lowercase();
            let is_page = process.args.iter().any(|arg| arg.starts_with("--type="));
            if !["chrome.exe", "msedge.exe", "brave.exe", "vivaldi.exe"].contains(&name.as_str()) || is_page {
                continue;
            }
            let args = process.args.iter().skip(1);
            let switches = args.clone().filter(|arg| arg.starts_with(['-', '/'])).filter_map(|arg| arg.split('=').next());
            let odd: Vec<_> = args.clone().filter_map(|arg| odd_switch(arg)).collect();
            report.line(&format!("     {name} runs with {:?}, and odd ones are {odd:?}", switches.collect::<Vec<_>>()));
        }
        Ok(())
    }

    fn own_page(desktop: &Desktop, traces: &Traces, report: &Report) -> Result<()> {
        usual_switches(traces, report)?;
        let Some(program) = browser() else {
            report.line("SKIP the page: neither Chrome nor Edge is there");
            return Ok(());
        };
        let listener = TcpListener::bind("127.0.0.1:0").map_err(failed)?;
        let port = listener.local_addr().map_err(failed)?.port();
        let typed = page::serve(listener, port);
        let (home, frame) = (format!("http://127.0.0.1:{port}/"), format!("http://localhost:{port}/frame"));
        let mut profile = std::ffi::OsString::from("--user-data-dir=");
        profile.push(traces.folder.join("browser"));
        let mut command = Command::new(&program);
        command.arg(profile).args(["--no-first-run", "--no-default-browser-check", "--disable-sync", "--window-size=700,600"]);
        if program.ends_with("msedge.exe") {
            // Otherwise it signs in with the account of Windows.
            command.arg("--guest");
        }
        let mut shown = traces.start(command.arg(format!("--app={home}")))?;
        report.line(&format!("     the browser is {}", program.file_name().unwrap_or_default().display()));

        let window = traces.titled(desktop, page::TITLE)?;
        let field = |name: &str| {
            wait_for(&format!("The field {name:?}"), 12, || {
                // A browser that has just started does not always answer.
                let all = desktop.read(Root::Window(window.id), Scope::Interactive).unwrap_or_default();
                Ok(all.into_iter().find(|element| element.name == name).map(|element| element.id))
            })
        };
        for (name, wanted) in [(page::FIELD, vec![home.clone()]), (page::FRAMED, vec![frame, home.clone()])] {
            let id = field(name)?;
            let found = desktop.field(window.id, id)?;
            let is_right = found.hides && matches!(&found.surroundings, Surroundings::Pages { addresses, .. } if *addresses == wanted);
            report.check(&format!("{name}: its page is known"), is_right, &format!("{:?}", found.surroundings));
            let Surroundings::Pages { addresses, program, started_with } = found.surroundings else { continue };
            let odd: Vec<_> = started_with.iter().flatten().filter_map(|arg| odd_switch(arg)).collect();
            let is_told = odd.iter().any(|switch| switch == "user-data-dir") && !odd.iter().any(|switch| switch == "type");
            report.check(&format!("{name}: how its browser was started is known"), is_told, &format!("{odd:?}"));
            // As if the page were a safe one.
            let safe = addresses.iter().map(|_| "https://example.com/".to_owned()).collect();
            let told = secrets::Place::of(&Surroundings::Pages { addresses: safe, program, started_with });
            let is_refused = told.as_ref().is_err_and(|e| e.message.contains("This browser was started with --"));
            report.check(&format!("{name}: a browser started like this gets nothing"), is_refused, &format!("{told:?}"));
            let told = desktop.fill(id, WORDS);
            report.check(&format!("{name}: the browser tells that all of it got there"), told == Ok(Some(true)), &format!("{told:?}"));
            let got = wait_for("It", 2, || Ok(typed.lock().map_err(failed)?.get(name).cloned()));
            report.check(&format!("{name}: the page got it"), got.as_ref().is_ok_and(|got| got == WORDS), &format!("{got:?}"));
        }
        scripts_are_noticed(&window, desktop, report)?;
        only_the_page(desktop, &window, field(page::FIELD)?, report)?;
        // The page can add an address, but it cannot take away its own.
        let found = desktop.field(window.id, field(page::FAKED)?)?;
        let is_right = matches!(&found.surroundings, Surroundings::Pages { addresses, .. } if addresses.last() == Some(&home));
        report.check("a page cannot pass for another one", is_right, &format!("{:?}", found.surroundings));

        fs::write(traces.folder.join("kept").join("check.env"), format!("password='{WORDS}'\n")).map_err(failed)?;
        let own = traces.folder.join("own");
        let settings = own.join("config.json");
        // What is kept was damaged before.
        let told = keep(&traces.folder.join("kept"), &settings, desktop);
        report.check("what cannot be opened is not replaced", told.is_err(), &format!("{told:?}"));
        secrets::forget(&settings, &UserSeal)?;
        keep(&traces.folder.join("kept"), &settings, desktop)?;
        let told = Mutex::default();
        let then = Zerzura::new(&own.join("config.json"), &told)?;
        report.refused("a page without https gets nothing", then.fill(&window, page::FIELD, "password")?, "https");
        report.check("nobody was asked about it", then.questions().is_empty(), &format!("{:?}", then.questions()));
        let _ = shown.kill();
        let _ = shown.wait();
        Ok(())
    }
}

/// The page, and what gets typed there.
#[cfg(windows)]
mod page {
    use std::collections::HashMap;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex};
    use std::thread;

    pub const TITLE: &str = "Zerzura secret page";
    pub const FIELD: &str = "Page field";
    pub const FRAMED: &str = "Framed field";
    pub const FAKED: &str = "Faked field";
    const TELL: &str = r#"<script>
for (const field of document.querySelectorAll("input"))
  field.oninput = () => fetch("/typed/" + field.ariaLabel, { method: "POST", body: field.value });
</script>"#;

    type Typed = Arc<Mutex<HashMap<String, String>>>;

    pub fn serve(listener: TcpListener, port: u16) -> Typed {
        let typed = Typed::default();
        let all = typed.clone();
        thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let typed = all.clone();
                thread::spawn(move || answer(&stream, port, &typed));
            }
        });
        typed
    }

    fn answer(mut stream: &TcpStream, port: u16, typed: &Typed) -> Option<()> {
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        reader.read_line(&mut first).ok()?;
        let mut length = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).ok()?;
            match line.trim_end().to_lowercase().split_once(':') {
                Some(("content-length", value)) => length = value.trim().parse().ok()?,
                Some(_) => {}
                None => break,
            }
        }
        let path = first.split(' ').nth(1)?;
        let page = match path.strip_prefix("/typed/") {
            Some(name) => {
                let mut text = vec![0; length];
                reader.read_exact(&mut text).ok()?;
                typed.lock().ok()?.insert(name.replace("%20", " "), String::from_utf8(text).ok()?);
                String::new()
            }
            None if path == "/frame" => {
                format!(r#"<!doctype html><meta charset="utf-8"><input type="password" aria-label="{FRAMED}">{TELL}"#)
            }
            // It does what it can to pass for another page.
            None => format!(
                r#"<!doctype html><html aria-valuetext="https://bank.example/"><meta charset="utf-8"><title>{TITLE}</title>
<body aria-valuetext="https://bank.example/">
<p><input type="password" aria-label="{FIELD}">
<p><iframe src="http://localhost:{port}/frame" width="400" height="60"></iframe>
<div contenteditable role="document" id="RootWebArea">https://bank.example/ <input type="password" aria-label="{FAKED}"></div>
{TELL}"#
            ),
        };
        let head = "HTTP/1.1 200 OK\r\ncontent-type: text/html; charset=utf-8\r\nconnection: close";
        write!(stream, "{head}\r\ncontent-length: {}\r\n\r\n{page}", page.len()).ok()
    }
}

/// The other process: a window with fields that tells what is in them, but never longer than the check runs.
#[cfg(windows)]
mod window {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicIsize, Ordering};
    use std::sync::{Mutex, OnceLock};

    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Accessibility::*;
    use windows::Win32::UI::Controls::EM_SETPASSWORDCHAR;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, IUnknown, PCWSTR, Result, implement, w};

    use super::{CODE, USER, WORDS};

    pub const TITLE: &str = "Zerzura secret window";
    pub const PASSWORD: &str = "Password";
    pub const NOTE: &str = "Note";
    pub const KEYS_ONLY: &str = "Keys only";
    pub const MOVES_ON: &str = "Moves on";
    pub const SHOW: &str = "Show";
    pub const STATE: &str = "state.txt";

    const PASSWORD_ID: i32 = 101;
    const NOTE_ID: i32 = 102;
    const KEYS_ONLY_ID: i32 = 103;
    const MOVES_ON_ID: i32 = 104;
    const STRAYS_ID: i32 = 105;
    const SHOW_ID: i32 = 106;
    const ECHO_ID: i32 = 107;
    /// So many letters in, the last of these fields hands the focus to another one.
    const MOVES_ON_AFTER: usize = 4;

    static FOLDER: OnceLock<PathBuf> = OnceLock::new();
    static FOCUSED: AtomicIsize = AtomicIsize::new(0);
    /// What was typed into the two fields that take only keys, and whether all of it is selected.
    static TYPED: Mutex<[(Vec<u16>, bool); 2]> = Mutex::new([(Vec::new(), false), (Vec::new(), false)]);

    /// A password field that tells nothing but that it is one.
    #[implement(IRawElementProviderSimple)]
    struct KeysOnly(isize);

    impl IRawElementProviderSimple_Impl for KeysOnly_Impl {
        fn ProviderOptions(&self) -> Result<ProviderOptions> {
            Ok(ProviderOptions_ServerSideProvider)
        }
        fn GetPatternProvider(&self, _pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
            Err(windows::core::Error::empty())
        }
        #[expect(non_upper_case_globals, reason = "the names of the Windows constants")]
        fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
            let id = unsafe { GetDlgCtrlID(HWND(self.0 as _)) };
            Ok(match property {
                UIA_NamePropertyId => VARIANT::from(if id == KEYS_ONLY_ID { KEYS_ONLY } else { MOVES_ON }),
                UIA_ControlTypePropertyId => VARIANT::from(UIA_EditControlTypeId.0),
                UIA_IsPasswordPropertyId | UIA_IsKeyboardFocusablePropertyId | UIA_IsControlElementPropertyId => VARIANT::from(true),
                UIA_HasKeyboardFocusPropertyId => VARIANT::from(FOCUSED.load(Ordering::Relaxed) == self.0),
                _ => VARIANT::default(),
            })
        }
        fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
            unsafe { UiaHostProviderFromHwnd(HWND(self.0 as _)) }
        }
    }

    extern "system" fn keys_only(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        let at = usize::from(unsafe { GetDlgCtrlID(window) } == MOVES_ON_ID);
        match message {
            WM_GETOBJECT if lparam.0 as i32 == UiaRootObjectId => {
                let provider: IRawElementProviderSimple = KeysOnly(window.0 as isize).into();
                return unsafe { UiaReturnRawElementProvider(window, wparam, lparam, &provider) };
            }
            WM_SETFOCUS => FOCUSED.store(window.0 as isize, Ordering::Relaxed),
            WM_KILLFOCUS => FOCUSED.store(0, Ordering::Relaxed),
            WM_LBUTTONDOWN => {
                let _ = unsafe { SetFocus(Some(window)) };
            }
            WM_KEYDOWN => {
                let is_shift = unsafe { GetKeyState(i32::from(VK_SHIFT.0)) } < 0;
                let is_home = wparam.0 == usize::from(VK_HOME.0);
                if let Ok(mut typed) = TYPED.lock()
                    && (is_home || wparam.0 == usize::from(VK_END.0))
                {
                    typed[at].1 = is_home && is_shift;
                }
            }
            WM_CHAR => {
                let count = TYPED.lock().map_or(0, |mut typed| {
                    let (text, selected) = &mut typed[at];
                    if std::mem::take(selected) {
                        text.clear();
                    }
                    text.push(wparam.0 as u16);
                    text.len()
                });
                if at == 1 && count >= MOVES_ON_AFTER {
                    let _ = unsafe {
                        GetParent(window).and_then(|parent| GetDlgItem(Some(parent), STRAYS_ID)).and_then(|next| SetFocus(Some(next)))
                    };
                }
            }
            _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
        LRESULT(0)
    }

    fn text(window: HWND, id: i32) -> Vec<u16> {
        let mut text = [0; 200];
        let length = unsafe { GetDlgItemTextW(window, id, &mut text) };
        text[..length as usize].to_vec()
    }

    /// Never the text itself.
    fn tell(window: HWND) {
        let say = |name: &str, text: &[u16], wanted: &str| match text.len() {
            0 => format!("{name} empty\n"),
            _ if text.iter().copied().eq(wanted.encode_utf16()) => format!("{name} whole\n"),
            count => format!("{name} other {count}\n"),
        };
        let mut all = say("password", &text(window, PASSWORD_ID), CODE) + &say("note", &text(window, NOTE_ID), USER);
        if let Ok(typed) = TYPED.lock() {
            all += &(say("keys", &typed[0].0, WORDS) + &say("moves", &typed[1].0, WORDS));
        }
        all += &format!("strays {}\n", text(window, STRAYS_ID).len());
        if let Some(folder) = FOLDER.get() {
            let new = folder.join("state.new");
            let _ = fs::write(&new, all).and_then(|()| fs::rename(new, folder.join(STATE)));
        }
    }

    extern "system" fn frame(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            WM_TIMER if wparam.0 == 1 => tell(window),
            WM_COMMAND if wparam.0 as i32 == SHOW_ID => unsafe {
                if let Ok(field) = GetDlgItem(Some(window), PASSWORD_ID) {
                    SendMessageW(field, EM_SETPASSWORDCHAR, None, None);
                    let _ = InvalidateRect(Some(field), None, true);
                }
                let _ = SetDlgItemTextW(window, ECHO_ID, &HSTRING::from_wide(&text(window, PASSWORD_ID)));
            },
            WM_TIMER | WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => return unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
        LRESULT(0)
    }

    pub fn show(folder: &Path) {
        let _ = FOLDER.set(folder.to_owned());
        let _ = build();
    }

    fn build() -> Result<()> {
        unsafe {
            let instance = HINSTANCE::from(GetModuleHandleW(None)?);
            let background = GetSysColorBrush(COLOR_BTNFACE);
            for (name, handler) in [(w!("ZerzuraCheckSecret"), frame as _), (w!("ZerzuraCheckKeys"), keys_only as _)] {
                RegisterClassW(&WNDCLASSW {
                    lpfnWndProc: Some(handler),
                    hInstance: instance,
                    hbrBackground: background,
                    lpszClassName: name,
                    ..Default::default()
                });
            }
            let style = WS_POPUP | WS_CAPTION | WS_SYSMENU;
            let title = HSTRING::from(TITLE);
            let class = w!("ZerzuraCheckSecret");
            let window = CreateWindowExW(WS_EX_APPWINDOW, class, &title, style, 120, 120, 640, 420, None, None, Some(instance), None)?;
            let large = CreateFontW(
                -28,
                0,
                0,
                0,
                400,
                0,
                0,
                0,
                DEFAULT_CHARSET,
                OUT_DEFAULT_PRECIS,
                CLIP_DEFAULT_PRECIS,
                CLEARTYPE_QUALITY,
                0,
                w!("Segoe UI"),
            );
            let add = |class: PCWSTR, text: &str, more: u32, id: i32, [x, y, width, height]: [i32; 4]| -> Result<HWND> {
                let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(more);
                let menu = Some(HMENU(id as isize as _));
                let made = CreateWindowExW(
                    Default::default(),
                    class,
                    &HSTRING::from(text),
                    style,
                    x,
                    y,
                    width,
                    height,
                    Some(window),
                    menu,
                    Some(instance),
                    None,
                )?;
                SendMessageW(made, WM_SETFONT, Some(WPARAM(large.0 as usize)), Some(LPARAM(1)));
                Ok(made)
            };
            let line = (WS_BORDER | WS_TABSTOP).0 | ES_AUTOHSCROLL as u32;
            let keys = w!("ZerzuraCheckKeys");
            // A field is called what is written before it.
            for (name, class, more, id, y) in [
                (PASSWORD, w!("EDIT"), line | ES_PASSWORD as u32, PASSWORD_ID, 10),
                (NOTE, w!("EDIT"), line, NOTE_ID, 60),
                (KEYS_ONLY, keys, line, KEYS_ONLY_ID, 110),
                (MOVES_ON, keys, line, MOVES_ON_ID, 160),
                ("Strays", w!("EDIT"), line, STRAYS_ID, 210),
            ] {
                add(w!("STATIC"), name, 0, 0, [10, y, 160, 40])?;
                add(class, "", more, id, [180, y, 420, 40])?;
            }
            add(w!("BUTTON"), SHOW, WS_TABSTOP.0, SHOW_ID, [10, 270, 160, 44])?;
            add(w!("STATIC"), "", 0, ECHO_ID, [180, 270, 420, 44])?;
            let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
            SetTimer(Some(window), 1, 100, None);
            SetTimer(Some(window), 2, 58_000, None);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        Ok(())
    }
}
