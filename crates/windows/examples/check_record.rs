//! Records windows of its own and looks at the videos: `check_record.exe <result file>`. Ends within a minute.
//! Moves the mouse, clicks and types one letter, but only while its own window is in front: otherwise it sends nothing
//! and says so. Works in a folder of its own in `%TEMP%` and removes it. Leave mouse and keyboard alone meanwhile.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("--window") => stage::main(),
        Some("--cover") => stage::cover(),
        Some("--sweep") => check::sweep(),
        _ => check::main(),
    }
}

/// Colors as Windows writes them: blue, green, red.
#[cfg(windows)]
mod colors {
    pub const RED: u32 = 0x2828C8;
    pub const GREEN: u32 = 0x3CA028;
    pub const BLUE: u32 = 0xC84628;
    pub const GREY: u32 = 0xD2D2D2;
    pub const MENU: u32 = 0x148CFA;
    pub const LIST: u32 = 0xD2BE14;
    pub const DIALOG: u32 = 0x9632AA;
    pub const SECOND: u32 = 0x28E6FA;
    pub const COVER: u32 = 0xFF00FF;
}

/// The window that is recorded. It runs as a program of its own and is told what to do line by line.
#[cfg(windows)]
mod stage {
    use std::io::{BufRead, Write};
    use std::sync::atomic::{AtomicIsize, Ordering};

    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, w};

    use crate::colors::*;

    /// Of everything that is put on the window.
    pub const SIZE: (i32, i32) = (220, 180);
    const COMMAND: u32 = WM_APP;
    pub const COMMANDS: [&str; 11] =
        ["menu", "end menu", "list", "dialog", "second", "list of second", "menu of second", "end", "still", "go on", "quit"];
    const CLOCK: usize = 1;

    static EXTRA: AtomicIsize = AtomicIsize::new(0);

    pub fn main() {
        let _ = zerzura_windows::Desktop::new();
        let instance = unsafe { GetModuleHandleW(None) }.unwrap().into();
        let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap();
        for (name, procedure) in [(w!("ZerzuraCheckWindow"), Some(window as _)), (w!("ZerzuraCheckPlain"), Some(plain as _))] {
            let class =
                WNDCLASSW { lpfnWndProc: procedure, hInstance: instance, lpszClassName: name, hCursor: cursor, ..Default::default() };
            assert!(unsafe { RegisterClassW(&class) } != 0);
        }
        let title = HSTRING::from(std::env::args().nth(2).unwrap());
        let look = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
        let made = unsafe {
            CreateWindowExW(WINDOW_EX_STYLE(0), w!("ZerzuraCheckWindow"), &title, look, 80, 60, 900, 600, None, None, Some(instance), None)
        };
        let made = made.unwrap();
        unsafe { SetTimer(Some(made), CLOCK, 30, None) };
        say(&(made.0 as usize).to_string());
        let number = made.0 as usize;
        std::thread::spawn(move || {
            let mut lines = std::io::stdin().lock().lines();
            loop {
                // As in `wait_for_the_end`.
                let line = lines.next().and_then(Result::ok).unwrap_or("quit".into());
                let command = COMMANDS.iter().position(|command| *command == line).unwrap();
                let _ = unsafe { PostMessageW(Some(HWND(number as *mut _)), COMMAND, WPARAM(command), LPARAM(0)) };
                if line == "quit" {
                    return;
                }
            }
        });
        run();
    }

    /// `--cover left top width height`
    pub fn cover() {
        std::thread::spawn(|| {
            wait_for_the_end();
            std::process::exit(0);
        });
        let _ = zerzura_windows::Desktop::new();
        let numbers: Vec<i32> = std::env::args().skip(2).map(|number| number.parse().unwrap()).collect();
        let instance = unsafe { GetModuleHandleW(None) }.unwrap().into();
        let class =
            WNDCLASSW { lpfnWndProc: Some(plain), hInstance: instance, lpszClassName: w!("ZerzuraCheckPlain"), ..Default::default() };
        assert!(unsafe { RegisterClassW(&class) } != 0);
        let area = (numbers[0], numbers[1], numbers[2], numbers[3]);
        let made = put(COVER, WS_POPUP, WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, area, None);
        say(&(made.0 as usize).to_string());
        run();
    }

    /// The end of the input means that whoever started this is gone, however that came about.
    pub fn wait_for_the_end() {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut std::io::sink());
    }

    fn run() {
        let mut message = MSG::default();
        while unsafe { GetMessageW(&mut message, None, 0, 0) }.0 > 0 {
            unsafe { DispatchMessageW(&message) };
        }
    }

    fn say(line: &str) {
        let mut out = std::io::stdout().lock();
        let _ = writeln!(out, "{line}").and_then(|()| out.flush());
    }

    type Area = (i32, i32, i32, i32);

    fn put(color: u32, style: WINDOW_STYLE, extended: WINDOW_EX_STYLE, (x, y, width, height): Area, owner: Option<HWND>) -> HWND {
        unsafe {
            let instance = Some(GetModuleHandleW(None).unwrap().into());
            let title = w!("Zerzura check");
            let made =
                CreateWindowExW(extended, w!("ZerzuraCheckPlain"), title, style, x, y, width, height, owner, None, instance, None).unwrap();
            SetWindowLongPtrW(made, GWLP_USERDATA, color as isize);
            let _ = ShowWindow(made, SW_SHOWNOACTIVATE);
            let _ = SetWindowPos(made, Some(HWND_TOP), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            made
        }
    }

    fn fill(context: HDC, area: &RECT, color: u32) {
        unsafe {
            let brush = CreateSolidBrush(COLORREF(color));
            FillRect(context, area, brush);
            let _ = DeleteObject(brush.into());
        }
    }

    unsafe extern "system" fn plain(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            match message {
                WM_PAINT => {
                    let mut paint = PAINTSTRUCT::default();
                    let context = BeginPaint(window, &mut paint);
                    fill(context, &paint.rcPaint, GetWindowLongPtrW(window, GWLP_USERDATA) as u32);
                    let _ = EndPaint(window, &paint);
                }
                WM_MEASUREITEM | WM_DRAWITEM => menu(message, l),
                _ => return DefWindowProcW(window, message, w, l),
            }
        }
        LRESULT(0)
    }

    /// The only item of a menu, for the window that it belongs to.
    unsafe fn menu(message: u32, l: LPARAM) {
        unsafe {
            if message == WM_DRAWITEM {
                let item = &*(l.0 as *const DRAWITEMSTRUCT);
                fill(item.hDC, &item.rcItem, MENU);
            } else {
                let item = &mut *(l.0 as *mut MEASUREITEMSTRUCT);
                (item.itemWidth, item.itemHeight) = (SIZE.0 as u32, SIZE.1 as u32);
            }
        }
    }

    fn client(window: HWND) -> RECT {
        let mut area = RECT::default();
        unsafe { GetClientRect(window, &mut area) }.unwrap();
        area
    }

    /// Where the clock is.
    pub fn middle(width: i32, height: i32) -> RECT {
        RECT { left: width * 3 / 8, top: height * 7 / 16, right: width * 5 / 8, bottom: height * 9 / 16 }
    }

    /// Where a menu and everything else is put.
    pub fn spot(width: i32, height: i32) -> POINT {
        POINT { x: width * 5 / 8, y: height / 16 }
    }

    unsafe extern "system" fn window(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        unsafe {
            match message {
                WM_PAINT => paint(window),
                WM_ERASEBKGND => return LRESULT(1),
                WM_TIMER => {
                    let area = client(window);
                    let _ = InvalidateRect(Some(window), Some(&middle(area.right, area.bottom)), false);
                }
                WM_SIZE => {
                    let _ = InvalidateRect(Some(window), None, false);
                }
                WM_LBUTTONDOWN => say("down"),
                WM_GETMINMAXINFO => (*(l.0 as *mut MINMAXINFO)).ptMaxTrackSize = POINT { x: 9000, y: 9000 },
                WM_MEASUREITEM | WM_DRAWITEM => menu(message, l),
                COMMAND => obey(window, COMMANDS[w.0]),
                WM_DESTROY => PostQuitMessage(0),
                _ => return DefWindowProcW(window, message, w, l),
            }
        }
        LRESULT(0)
    }

    unsafe fn paint(window: HWND) {
        unsafe {
            let mut paint = PAINTSTRUCT::default();
            let context = BeginPaint(window, &mut paint);
            let RECT { right, bottom, .. } = client(window);
            let clock = middle(right, bottom);
            // The colors stay where they are, so only the clock has to be new every time.
            if paint.rcPaint != clock {
                let quarter = |left, top, color| {
                    fill(context, &RECT { left, top, right: left + right / 2 + 1, bottom: top + bottom / 2 + 1 }, color);
                };
                quarter(0, 0, RED);
                quarter(right / 2, 0, GREEN);
                quarter(0, bottom / 2, BLUE);
                quarter(right / 2, bottom / 2, GREY);
            }
            let ticks = windows::Win32::System::SystemInformation::GetTickCount64();
            fill(context, &clock, if (ticks / 100).is_multiple_of(2) { 0xFFFFFF } else { 0xE0E0E0 });
            let mut text: Vec<u16> = format!("{}.{:03}", ticks / 1000 % 1000, ticks % 1000).encode_utf16().collect();
            let mut area = clock;
            DrawTextW(context, &mut text, &mut area, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            let _ = EndPaint(window, &paint);
        }
    }

    unsafe fn obey(window: HWND, command: &str) {
        unsafe {
            let RECT { right, bottom, .. } = client(window);
            let mut place = spot(right, bottom);
            let _ = ClientToScreen(window, &mut place);
            let area = (place.x, place.y, SIZE.0, SIZE.1);
            let list = |owner| put(LIST, WS_POPUP, WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST, area, owner);
            let menu_of = |owner| {
                let menu = CreatePopupMenu().unwrap();
                AppendMenuW(menu, MF_OWNERDRAW, 1, None).unwrap();
                // Returns when the menu is closed.
                let _ = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_NOANIMATION, place.x, place.y, None, owner, None);
                let _ = DestroyMenu(menu);
            };
            let second = HWND(EXTRA.load(Ordering::Relaxed) as *mut _);
            let extra = match command {
                "menu" => return menu_of(window),
                "menu of second" => return menu_of(second),
                "end menu" => return drop(EndMenu()),
                // It goes away together with its owner.
                "list of second" => {
                    list(Some(second));
                    return;
                }
                "still" => return drop(KillTimer(Some(window), CLOCK)),
                "go on" => {
                    SetTimer(Some(window), CLOCK, 30, None);
                    return;
                }
                "list" => list(None),
                "dialog" => put(DIALOG, WS_POPUP | WS_CAPTION, WINDOW_EX_STYLE(0), area, Some(window)),
                "second" => put(SECOND, WS_OVERLAPPEDWINDOW, WINDOW_EX_STYLE(0), area, None),
                "end" => HWND::default(),
                _ => return drop(DestroyWindow(window)),
            };
            let before = HWND(EXTRA.swap(extra.0 as isize, Ordering::Relaxed) as *mut _);
            if !before.is_invalid() {
                let _ = DestroyWindow(before);
            }
        }
    }
}

#[cfg(windows)]
mod check {
    use std::cell::Cell;
    use std::fs;
    use std::io::{BufRead, BufReader, Write};
    use std::path::{Path, PathBuf};
    use std::process::{Child, ChildStdin, Command, Stdio};
    use std::sync::mpsc::{self, Receiver};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime};

    use windows::Graphics::Capture::*;
    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Gdi::ClientToScreen;
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    use windows::Win32::System::WinRT::Graphics::Capture::IGraphicsCaptureItemInterop;
    use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GA_ROOT, GetAncestor, GetClientRect, GetForegroundWindow, IsWindow, IsWindowVisible, WindowFromPoint,
    };
    use windows::core::{HSTRING, w};
    use zerzura_core::config::Config;
    use zerzura_core::mode::Mode;
    use zerzura_core::platform::*;
    use zerzura_core::presence::{Answer, Presence, Question, State, StopHandler};
    use zerzura_core::record::{film_size, fit};
    use zerzura_core::session::Hub;
    use zerzura_core::tools::{self, Part};
    use zerzura_core::{Cancel, Result};
    use zerzura_windows::remote::InRemote;
    use zerzura_windows::{Desktop, Sign, start_times};

    use crate::colors::*;
    use crate::stage;

    const PATIENCE: Duration = Duration::from_secs(55);
    const FOLDER: &str = "zerzura-check-record-";
    const NOT_SENT: &str = "nothing was sent, because another window was in front";
    type Outcome<T> = std::result::Result<T, String>;

    /// A stop button that is always there, and a user who says no to everything.
    #[derive(Default)]
    struct User {
        stop: Mutex<Option<StopHandler>>,
        asked: Mutex<Vec<String>>,
    }

    impl Presence for User {
        fn on_stop(&self, stop: StopHandler) {
            *self.stop.lock().unwrap() = Some(stop);
        }
        fn show(&self, _state: State) -> Result<()> {
            Ok(())
        }
        fn is_visible(&self) -> bool {
            true
        }
        fn ask(&self, question: &Question, _cancel: &Cancel) -> Result<Answer> {
            self.asked.lock().unwrap().push(question.text.clone());
            Ok(Answer::Closed)
        }
    }

    /// One assistant that is connected.
    struct Session {
        hub: Arc<Hub>,
        own: Arc<zerzura_core::session::Session>,
    }

    impl Session {
        fn new(own: &Path, mode: Mode, presence: Arc<dyn Presence>) -> Self {
            let (settings, token) = (own.with_file_name("settings.json"), own.with_file_name("token"));
            fs::write(&token, "0".repeat(40)).unwrap();
            fs::write(&settings, format!("{{\"tokenFile\":{token:?},\"dataDir\":{own:?}}}")).unwrap();
            let config = Config { mode, hold: Duration::from_secs(1), ..Config::load(&settings).unwrap() };
            let hub = Hub::new(config, Arc::new(Desktop::new()), presence, tools::all());
            let own = hub.open().unwrap();
            Self { hub, own }
        }

        fn call(&self, tool: &str, args: &str) -> Outcome<String> {
            let work = self.hub.start(&self.own, "1".parse().unwrap(), tool).unwrap_or_else(|_| panic!("{tool} is missing"));
            let output = self.hub.run(work, args.parse().unwrap());
            let text = |part: &Part| if let Part::Text(text) = part { text.clone() } else { String::new() };
            let text = output.parts.iter().map(text).collect::<Vec<_>>().join("\n");
            if output.is_error { Err(text) } else { Ok(text) }
        }

        fn record(&self, window: WindowId, folder: &Path, name: &str) -> Outcome<String> {
            self.call("record_start", &format!("{{\"window_id\": {}, \"folder\": {folder:?}, \"name\": \"{name}\"}}", window.0))
        }
    }

    /// The lines so far, and how many of them are bad.
    #[derive(Default)]
    struct Report(Mutex<(String, usize)>);

    impl Report {
        fn line(&self, good: bool, what: &str, got: impl std::fmt::Debug) -> bool {
            let mut report = self.0.lock().unwrap();
            report.1 += usize::from(!good);
            report.0 += &if good { format!("PASS  {what}\n") } else { format!("FAIL  {what}: {got:?}\n") };
            good
        }
        fn note(&self, text: &str) {
            self.0.lock().unwrap().0 += &format!("      {text}\n");
        }
        fn save(&self) {
            let (lines, failed) = &*self.0.lock().unwrap();
            let text = format!("{lines}{failed} failed.\n");
            println!("{text}");
            if let Some(path) = std::env::args().nth(1) {
                let _ = fs::write(path, text);
            }
        }
    }

    struct Window {
        process: Child,
        input: ChildStdin,
        lines: Receiver<(Instant, String)>,
        id: WindowId,
        /// It did not come to the front once, and then nobody tries again: there is only a minute for everything.
        given_up: Cell<bool>,
    }

    impl Window {
        fn open(args: &[&str]) -> Self {
            let program = std::env::current_exe().unwrap();
            let mut process = Command::new(program).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
            let (input, output) = (process.stdin.take().unwrap(), process.stdout.take().unwrap());
            let (tell, lines) = mpsc::channel();
            thread::spawn(move || {
                for line in BufReader::new(output).lines().map_while(std::io::Result::ok) {
                    let _ = tell.send((Instant::now(), line));
                }
            });
            let (_, number) = lines.recv_timeout(Duration::from_secs(5)).expect("the window did not open");
            Self { process, input, lines, id: WindowId(number.parse().unwrap()), given_up: Cell::default() }
        }

        fn tell(&self, command: &str) {
            assert!(stage::COMMANDS.contains(&command));
            (&self.input).write_all(format!("{command}\n").as_bytes()).unwrap();
        }

        fn handle(&self) -> HWND {
            HWND(self.id.0 as usize as *mut _)
        }

        fn client(&self) -> (i32, i32) {
            let mut area = RECT::default();
            unsafe { GetClientRect(self.handle(), &mut area) }.unwrap();
            (area.right, area.bottom)
        }

        /// From a place in the content to one on the screen.
        fn on_screen(&self, x: i32, y: i32) -> Point {
            let mut place = POINT { x, y };
            let _ = unsafe { ClientToScreen(self.handle(), &mut place) };
            Point { x: place.x, y: place.y }
        }
    }

    impl Drop for Window {
        fn drop(&mut self) {
            let _ = self.process.kill();
            let _ = self.process.wait();
        }
    }

    /// Whether input would go to this window, both what is typed and what is clicked here.
    fn would_get_it(window: &Window, at: Point) -> bool {
        unsafe {
            let under = GetAncestor(WindowFromPoint(POINT { x: at.x, y: at.y }), GA_ROOT);
            GetForegroundWindow() == window.handle() && under == window.handle()
        }
    }

    /// To be asked right before anything is sent. Whoever started this check may take the front back a moment later, so
    /// a window that had to be brought there has to stay for a while. `false`: nothing may be sent.
    fn is_ready(desktop: &Desktop, window: &Window, at: Point) -> bool {
        if window.given_up.get() {
            return false;
        }
        if desktop.pointer().ok() != Some(at) {
            desktop.move_pointer(at).unwrap();
        }
        would_get_it(window, at) || comes_to_front(desktop, window, at)
    }

    fn comes_to_front(desktop: &Desktop, window: &Window, at: Point) -> bool {
        let started = Instant::now();
        let mut since = None;
        while started.elapsed() < Duration::from_secs(3) {
            if !would_get_it(window, at) {
                since = None;
                let _ = desktop.focus_window(window.id);
            } else if since.get_or_insert_with(Instant::now).elapsed() > Duration::from_millis(400) {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        window.given_up.set(true);
        false
    }

    fn bounds(desktop: &Desktop, window: &Window) -> Rect {
        desktop.windows().unwrap().into_iter().find(|known| known.id == window.id).expect("the window is gone").bounds
    }

    /// A name, a place, the color there, and how many pixels around it are looked at.
    type Color = (&'static str, Point, u32, i32);

    /// What the video has to show at one moment.
    struct Mark {
        what: &'static str,
        at: Duration,
        colors: Vec<Color>,
    }

    struct Scene<'a> {
        desktop: &'a Desktop,
        window: &'a Window,
        film: (u32, u32),
        started: Instant,
        marks: Vec<Mark>,
    }

    impl Scene<'_> {
        fn in_video(&self, at: Point) -> Point {
            let bounds = bounds(self.desktop, self.window);
            let shown = fit(self.film, (bounds.width(), bounds.height()));
            let scaled = |from: i32, size: i32, to: i32| (i64::from(from) * i64::from(to) / i64::from(size)) as i32;
            Point {
                x: shown.left + scaled(at.x - bounds.left, bounds.width(), shown.width()),
                y: shown.top + scaled(at.y - bounds.top, bounds.height(), shown.height()),
            }
        }

        /// The four colors of the window, after whatever was done has had time to show.
        fn mark(&mut self, what: &'static str, on_the_spot: Option<u32>) {
            thread::sleep(Duration::from_millis(500));
            let (width, height) = self.window.client();
            let place = |x: i32, y: i32| self.in_video(self.window.on_screen(x, y));
            let spot = stage::spot(width, height);
            let mut colors = vec![
                ("red", place(width / 8, height / 8), RED, 14),
                ("green", place(width * 15 / 16, height / 8), GREEN, 4),
                ("blue", place(width / 8, height * 7 / 8), BLUE, 4),
                ("grey", place(width * 7 / 8, height * 7 / 8), GREY, 4),
            ];
            if let Some(color) = on_the_spot {
                colors.push(("where the menu goes", place(spot.x + 110, spot.y + 110), color, 4));
            }
            let bounds = bounds(self.desktop, self.window);
            if fit(self.film, (bounds.width(), bounds.height())).top > 4 {
                colors.push(("above it", Point { x: self.film.0 as i32 / 2, y: 2 }, 0, 1));
            }
            self.marks.push(Mark { what, at: self.started.elapsed(), colors });
            thread::sleep(Duration::from_millis(120));
        }
    }

    struct Video {
        size: (u32, u32),
        pictures: usize,
        /// In how many of them the wanted area looks different than before.
        changes: usize,
        length: Duration,
        /// The pictures at the wanted times.
        kept: Vec<Option<Picture>>,
    }

    struct Picture {
        width: usize,
        height: usize,
        bytes: Vec<u8>,
    }

    impl Picture {
        /// Red, green and blue.
        fn color(&self, x: usize, y: usize) -> [i32; 3] {
            let bright = f64::from(self.bytes[y * self.width + x]) - 16.0;
            let pair = self.width * self.height + y / 2 * self.width + x / 2 * 2;
            let (u, v) = (f64::from(self.bytes[pair]) - 128.0, f64::from(self.bytes[pair + 1]) - 128.0);
            let bright = bright * 255.0 / 219.0;
            let (u, v) = (u * 255.0 / 224.0, v * 255.0 / 224.0);
            [bright + 1.5748 * v, bright - 0.1873 * u - 0.4681 * v, bright + 1.8556 * u].map(|part| part.round().clamp(0.0, 255.0) as i32)
        }

        /// The pixel around this place that is the furthest from the wanted color.
        fn worst(&self, at: Point, color: u32, around: i32) -> (i32, [i32; 3]) {
            let wanted = [color & 255, color >> 8 & 255, color >> 16 & 255].map(|part| part as i32);
            let off = |got: [i32; 3]| got.iter().zip(wanted).map(|(got, wanted)| (got - wanted).abs()).max().unwrap();
            let places = (-around..=around).flat_map(|y| (-around..=around).map(move |x| (at.x + x, at.y + y)));
            let inside = places.filter(|(x, y)| (0..self.width as i32).contains(x) && (0..self.height as i32).contains(y));
            let all = inside.map(|(x, y)| self.color(x as usize, y as usize)).map(|got| (off(got), got));
            all.max_by_key(|(off, _)| *off).unwrap_or((999, [-1; 3]))
        }
    }

    fn read_video(path: &Path, wanted: &[Duration], watched: RECT) -> windows::core::Result<Video> {
        const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
        let both = |packed: u64| ((packed >> 32) as u32, packed as u32);
        unsafe {
            let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path), None)?;
            let native = reader.GetNativeMediaType(VIDEO, 0)?;
            let size = both(native.GetUINT64(&MF_MT_FRAME_SIZE)?);
            let kind = MFCreateMediaType()?;
            kind.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            kind.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12)?;
            reader.SetCurrentMediaType(VIDEO, None, &kind)?;
            let kept = wanted.iter().map(|_| None).collect();
            let mut video = Video { size, pictures: 0, changes: 0, length: Duration::ZERO, kept };
            let mut before = Vec::new();
            loop {
                let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
                reader.ReadSample(VIDEO, 0, None, Some(&mut flags), Some(&mut time), Some(&mut sample))?;
                if let Some(sample) = sample {
                    let time = Duration::from_nanos(time.max(0) as u64 * 100);
                    video.pictures += 1;
                    video.length = video.length.max(time + Duration::from_nanos(sample.GetSampleDuration()?.max(0) as u64 * 100));

                    // Rows that only fill up the last block of the encoder are part of this size.
                    let (width, height) = both(reader.GetCurrentMediaType(VIDEO)?.GetUINT64(&MF_MT_FRAME_SIZE)?);
                    let (width, height) = (width as usize, height as usize);
                    let buffer = sample.ConvertToContiguousBuffer()?;
                    let (mut start, mut length) = (std::ptr::null_mut(), 0);
                    buffer.Lock(&mut start, None, Some(&mut length))?;
                    let bytes = std::slice::from_raw_parts(start, length as usize);
                    if bytes.len() >= width * height * 3 / 2 {
                        let rows = bytes.chunks(width).take(watched.bottom as usize).skip(watched.top as usize);
                        let now: Vec<u8> = rows.flat_map(|row| &row[watched.left as usize..watched.right as usize]).copied().collect();
                        // The encoder itself changes a pixel a little from picture to picture.
                        let differs = now.iter().zip(&before).filter(|(now, before)| now.abs_diff(**before) > 40).count();
                        video.changes += usize::from(differs > 4);
                        before = now;
                        for (kept, wanted) in video.kept.iter_mut().zip(wanted) {
                            if kept.is_none() && time >= *wanted {
                                *kept = Some(Picture { width, height, bytes: bytes.to_vec() });
                            }
                        }
                    }
                    buffer.Unlock()?;
                }
                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(video);
                }
            }
        }
    }

    /// The number after the first such name in a line.
    fn number(line: &str, name: &str) -> f64 {
        let start = line.find(&format!("\"{name}\":")).map(|at| at + name.len() + 3);
        let digits = |text: &str| text.chars().take_while(|c| c.is_ascii_digit() || "-.".contains(*c)).collect::<String>();
        start.and_then(|start| digits(&line[start..]).parse().ok()).unwrap_or(f64::NAN)
    }

    fn events<'a>(data: &'a str, kind: &str) -> Vec<&'a str> {
        let mark = format!("\"type\":\"{kind}\"");
        data.lines().filter(|line| line.contains(&mark)).collect()
    }

    fn processor_time() -> Duration {
        let [mut made, mut ended, mut kernel, mut user] = [FILETIME::default(); 4];
        let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut made, &mut ended, &mut kernel, &mut user) };
        let ticks = |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }

    /// How many times slower this computer is now than an idle one: the same work takes longer when others work too.
    fn slowness() -> f64 {
        // The shortest time that a laptop with a Ryzen 7 4800H took.
        const IDLE: f64 = 110.0;
        let (started, mut sum) = (Instant::now(), 0);
        for number in 0..50_000_000u64 {
            sum = std::hint::black_box(sum ^ number.wrapping_mul(31));
        }
        (started.elapsed().as_secs_f64() * 1000.0 / IDLE).max(1.0)
    }

    /// In percent of one core.
    fn load(time: Duration) -> f64 {
        let (before, started) = (processor_time(), Instant::now());
        thread::sleep(time);
        (processor_time() - before).as_secs_f64() * 100.0 / started.elapsed().as_secs_f64()
    }

    /// How long the hand is busy with a click, and how long until the window has it: the middle and the longest.
    fn clicks(desktop: &Desktop, window: &Window, at: Point) -> Option<[f64; 4]> {
        while window.lines.try_recv().is_ok() {}
        let (mut busy, mut there) = (Vec::new(), Vec::new());
        for _ in 0..15 {
            if !is_ready(desktop, window, at) {
                return None;
            }
            let started = Instant::now();
            desktop.move_pointer(at).unwrap();
            desktop.mouse(MouseButton::Left, Press::Down).unwrap();
            desktop.mouse(MouseButton::Left, Press::Up).unwrap();
            busy.push(started.elapsed().as_secs_f64() * 1000.0);
            let came = window
                .lines
                .recv_timeout(Duration::from_secs(1))
                .map_or(1000.0, |(at, _)| at.duration_since(started).as_secs_f64() * 1000.0);
            there.push(came);
            thread::sleep(Duration::from_millis(43));
        }
        busy.sort_by(f64::total_cmp);
        there.sort_by(f64::total_cmp);
        Some([busy[7], busy[14], there[7], there[14]])
    }

    /// `--sweep folder`: removes the folder of a check that was cut off, by its own clock or by someone else.
    pub fn sweep() {
        let folder = PathBuf::from(std::env::args_os().nth(2).unwrap());
        assert!(folder.file_name().is_some_and(|name| name.to_string_lossy().starts_with(FOLDER)));
        stage::wait_for_the_end();
        remove(&folder);
    }

    fn remove(folder: &Path) -> bool {
        // Whoever scans new files for viruses may still have them open.
        (0..50).any(|_| {
            let _ = fs::remove_dir_all(folder);
            !folder.exists() || {
                thread::sleep(Duration::from_millis(100));
                false
            }
        })
    }

    fn stages() -> String {
        let all = start_times();
        all.iter().map(|(stage, time)| format!("{stage} {} ms", time.as_millis())).collect::<Vec<_>>().join(", ")
    }

    pub fn main() {
        let began = Instant::now();
        let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_FULL) }.unwrap();
        let folder = std::env::temp_dir().join(format!("{FOLDER}{}", SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis()));
        fs::create_dir_all(folder.join("own")).unwrap();
        // The folder may itself be known by a short name.
        let folder: PathBuf = fs::canonicalize(&folder).unwrap().to_str().unwrap().trim_start_matches(r"\\?\").into();
        let program = std::env::current_exe().unwrap();
        // Its input ends together with this program.
        let mut sweeper = Command::new(program).arg("--sweep").arg(&folder).stdin(Stdio::piped()).spawn().unwrap();
        let report = Arc::new(Report::default());
        let watched = report.clone();
        thread::spawn(move || {
            thread::sleep(PATIENCE);
            watched.line(false, "it ends in time", PATIENCE);
            watched.save();
            std::process::exit(2);
        });

        let desktop = Desktop::new();
        let pointer = desktop.pointer();
        for (what, part) in [("scenes", scenes as fn(&Desktop, &Path, &Report)), ("stop", stopping), ("load", heavy)] {
            let run = std::panic::AssertUnwindSafe(|| part(&desktop, &folder, &report));
            if let Err(panic) = std::panic::catch_unwind(run) {
                let text = panic.downcast_ref::<String>().cloned().or(panic.downcast_ref::<&str>().map(|text| text.to_string()));
                report.line(false, &format!("the part about {what} came to its end"), text);
            }
        }
        if let Ok(pointer) = pointer {
            let _ = desktop.move_pointer(pointer);
        }
        report.line(remove(&folder), "the folder of this check is removed", &folder);
        drop(sweeper.stdin.take());
        let _ = sweeper.wait();
        report.note(&format!("all of this took {} seconds", began.elapsed().as_secs()));
        report.save();
    }

    /// How far off a color may be after it went through the encoder.
    const NEAR: i32 = 16;

    fn check_marks(report: &Report, marks: &[Mark], video: &Video) {
        for (mark, picture) in marks.iter().zip(&video.kept) {
            let Some(picture) = picture else {
                report.line(false, mark.what, "the video ends before that");
                continue;
            };
            let off = mark.colors.iter().map(|(name, at, color, around)| (name, at, picture.worst(*at, *color, *around)));
            let wrong: Vec<_> = off.filter(|(_, _, (off, _))| *off > NEAR).collect();
            report.line(wrong.is_empty(), mark.what, wrong);
        }
    }

    fn check_length(report: &Report, video: &Video, expected: Duration) {
        let (length, expected) = (video.length.as_secs_f64(), expected.as_secs_f64());
        let allowed = if slowness() > 1.5 { 0.3 } else { 0.2 };
        report.line((length - expected).abs() <= allowed, "the video is as long as it took", (length, expected));
        let due = length * 30.0;
        report.line((video.pictures as f64 - due).abs() < 1.5, "it has thirty pictures a second", (video.pictures, due));
    }

    fn wait_for(limit: Duration, done: impl Fn() -> bool) -> Option<Duration> {
        let started = Instant::now();
        while !done() {
            if started.elapsed() > limit {
                return None;
            }
            thread::sleep(Duration::from_millis(5));
        }
        Some(started.elapsed())
    }

    /// Whether Windows itself hands out pictures of a window.
    fn is_given(window: HWND) -> String {
        let item = windows::core::factory::<GraphicsCaptureItem, IGraphicsCaptureItemInterop>()
            .and_then(|items| unsafe { items.CreateForWindow::<GraphicsCaptureItem>(window) });
        item.map_or_else(|error| format!("no, {:08X}", error.code().0), |_| "yes".into())
    }

    /// One recording in which everything happens that can happen to a window.
    fn scenes(desktop: &Desktop, folder: &Path, report: &Report) {
        let window = Window::open(&["--window", "Zerzura check"]);
        let id = window.id;
        let user = Arc::new(User::default());
        let careful = Session::new(&folder.join("own"), Mode::Safe, user.clone());
        let refused = careful.record(id, folder, "never");
        let asked = user.asked.lock().unwrap().join("\n");
        report.line(refused.is_err() && asked.contains("Zerzura check") && asked.contains("video"), "Safe asks first", (&refused, &asked));

        let session = Session::new(&folder.join("own"), Mode::Bypass, Arc::new(User::default()));
        let first = bounds(desktop, &window);
        let film = film_size(first.width(), first.height()).unwrap();
        let (width, height) = window.client();
        let parked = window.on_screen(width / 8, height / 8);
        desktop.move_pointer(parked).unwrap();
        // Whether or not it is in front, it can be recorded.
        comes_to_front(desktop, &window, parked);

        let asked = Instant::now();
        let started = session.record(id, folder, "check one");
        let took = asked.elapsed();
        if !report.line(started.is_ok(), "a recording begins", &started) {
            return;
        }
        let mut scene = Scene { desktop, window: &window, film, started: Instant::now(), marks: Vec::new() };
        report.note(&format!("it began after {} ms: {}", took.as_millis(), stages()));
        let again = session.record(id, folder, "check one");
        report.line(again.is_err(), "there is only one recording at a time", &again);

        scene.mark("the window alone, without the pointer", Some(GREEN));
        let clicked = is_ready(desktop, &window, parked).then(|| {
            let clicked = scene.started.elapsed();
            desktop.mouse(MouseButton::Left, Press::Down).unwrap();
            thread::sleep(Duration::from_millis(60));
            desktop.mouse(MouseButton::Left, Press::Up).unwrap();
            clicked
        });
        let turned = is_ready(desktop, &window, parked).then(|| desktop.wheel(-1, 0).unwrap()).is_some();
        let typed = is_ready(desktop, &window, parked).then(|| desktop.character('q').unwrap()).is_some();
        thread::sleep(Duration::from_millis(300));
        let pressed = is_ready(desktop, &window, parked).then(|| {
            desktop.key(Key::Shift, Press::Down).unwrap();
            desktop.key(Key::Shift, Press::Up).unwrap();
        });
        let sent = Sent { clicked, turned, typed: typed && pressed.is_some() };
        window.tell("menu");
        scene.mark("a menu is seen", Some(MENU));
        let menu = unsafe { FindWindowW(w!("#32768"), None) }.unwrap_or_default();
        report.note(&format!("does Windows hand out pictures of a menu: {}", is_given(menu)));
        window.tell("end menu");
        window.tell("list");
        scene.mark("a list is seen", Some(LIST));
        window.tell("dialog");
        scene.mark("a dialog is seen", Some(DIALOG));
        window.tell("second");
        scene.mark("another window of the same app is not seen", Some(GREEN));
        window.tell("menu of second");
        scene.mark("a menu of that other window is not seen", Some(GREEN));
        let menu = unsafe { FindWindowW(w!("#32768"), None) }.is_ok_and(|menu| unsafe { IsWindowVisible(menu) }.as_bool());
        report.line(menu, "that menu was open", menu);
        window.tell("end menu");
        window.tell("list of second");
        scene.mark("a list of that other window is not seen", Some(GREEN));
        window.tell("end");
        let area = [first.left - 10, first.top - 10, first.width() + 20, first.height() + 20].map(|number| number.to_string());
        let cover = Window::open(&["--cover", &area[0], &area[1], &area[2], &area[3]]);
        scene.mark("what covers the window is not seen", Some(GREEN));
        drop(cover);
        desktop.change_window(id, WindowChange::Move { x: first.left + 60, y: first.top + 40 }).unwrap();
        scene.mark("it is followed when it moves", Some(GREEN));
        desktop.change_window(id, WindowChange::Resize { width: 1100, height: 560 }).unwrap();
        scene.mark("it keeps its shape at another size", Some(GREEN));
        let less = WindowChange::Resize { width: first.width(), height: first.height() - 150 };
        desktop.change_window(id, less).unwrap();
        scene.mark("only its height becomes smaller", Some(GREEN));
        window.tell("still");
        thread::sleep(Duration::from_millis(300));
        desktop.change_window(id, WindowChange::Resize { width: 1000, height: 820 }).unwrap();
        thread::sleep(Duration::from_millis(400));
        scene.mark("a window that does not move becomes larger", Some(GREEN));
        window.tell("go on");
        let resized = bounds(desktop, &window);
        desktop.change_window(id, WindowChange::Minimize).unwrap();
        thread::sleep(Duration::from_millis(700));
        let colors = scene.marks.last().unwrap().colors.clone();
        scene.marks.push(Mark { what: "the last picture stays while it is minimized", at: scene.started.elapsed(), colors });
        thread::sleep(Duration::from_millis(100));
        desktop.change_window(id, WindowChange::Restore).unwrap();
        scene.mark("it comes back", Some(GREEN));
        window.tell("quit");
        wait_for(Duration::from_secs(5), || !unsafe { IsWindow(Some(window.handle())) }.as_bool());
        let length = scene.started.elapsed();
        let (path, data) = (folder.join("check one.mp4"), folder.join("check one.json"));
        let saved = wait_for(Duration::from_secs(5), || data.exists());
        report.line(saved.is_some(), "the recording ends with its window", saved);
        let told = session.call("record_stop", "{}");
        let good = told.as_ref().is_ok_and(|text| text.contains("window was closed") && text.contains("check one.mp4"));
        report.line(good, "where it is can still be asked", &told);

        let wanted: Vec<Duration> = scene.marks.iter().map(|mark| mark.at).collect();
        let video = match read_video(&path, &wanted, stage::middle(width, height)) {
            Ok(video) => video,
            Err(error) => {
                report.line(false, "the video can be read", error);
                return;
            }
        };
        report.line(video.size == film, "the video has the first size of the window", (video.size, film));
        check_length(report, &video, length);
        report.line(video.changes > 60, "the clock goes on", video.changes);
        check_marks(report, &scene.marks, &video);
        check_data(report, &fs::read_to_string(&data).unwrap_or_default(), film, [first, resized], parked, &sent);
    }

    /// What really went to the window.
    struct Sent {
        clicked: Option<Duration>,
        turned: bool,
        typed: bool,
    }

    fn check_data(report: &Report, data: &str, film: (u32, u32), [first, resized]: [Rect; 2], parked: Point, sent: &Sent) {
        let header = data.lines().next().unwrap_or_default();
        let size = (number(header, "width"), number(header, "height"));
        report.line(size == (f64::from(film.0), f64::from(film.1)), "the data tells the size", header);

        let near = |line: Option<&&str>, x: i32, y: i32| {
            line.is_some_and(|line| (number(line, "x") - f64::from(x)).abs() <= 1.0 && (number(line, "y") - f64::from(y)).abs() <= 1.0)
        };
        let (x, y) = (parked.x - first.left, parked.y - first.top);
        let moves = events(data, "move");
        report.line(near(moves.first(), x, y), "the data tells where the pointer was", (moves.first(), x, y));
        let (down, up) = (events(data, "down"), events(data, "up"));
        let what = "the data tells where and when a button was pressed";
        if let Some(clicked) = sent.clicked {
            let when = down.first().map(|line| number(line, "t") / 1000.0 - clicked.as_secs_f64());
            let good = near(down.first(), x, y) && near(up.first(), x, y) && when.is_some_and(|when| when.abs() < 0.2);
            report.line(good, what, (&down, &up, clicked));
        } else {
            report.line(false, what, NOT_SENT);
        }
        let what = "the data tells how the wheel was turned";
        let wheel = events(data, "wheel");
        if sent.turned {
            report.line(wheel.first().is_some_and(|line| number(line, "vertical") == -1.0), what, &wheel);
        } else {
            report.line(false, what, NOT_SENT);
        }
        // A character that Zerzura sent, and a key.
        let typing: Vec<f64> = events(data, "typing").iter().map(|line| number(line, "t")).collect();
        let good = typing.len() >= 2 && typing[typing.len() - 1] - typing[0] > 200.0;
        let what = "the data tells that something was typed, not what";
        if sent.typed {
            report.line(good && !data.contains('q') && !data.contains("hift"), what, typing);
        } else {
            report.line(false, what, NOT_SENT);
        }

        let windows = events(data, "window");
        let shown = |line: Option<&&str>, part: &str| {
            let part = line.and_then(|line| line.split(&format!("\"{part}\":")).nth(1)).unwrap_or_default();
            ["x", "y", "width", "height"].map(|name| number(part, name))
        };
        let as_told = |area: Rect| [area.left, area.top, area.width(), area.height()].map(f64::from);
        let last = fit(film, (resized.width(), resized.height()));
        let good = shown(windows.first(), "onScreen") == as_told(first)
            && shown(windows.last(), "onScreen") == as_told(resized)
            && shown(windows.last(), "inVideo") == as_told(last)
            && number(windows[0], "t") == 0.0;
        report.line(good, "the data tells where the window was", (&windows, first, resized, last));
        report.line(events(data, "minimized").len() == 1, "the data tells when it was minimized", events(data, "minimized"));
    }

    /// The stop button ends a recording, and what there is of it is kept.
    fn stopping(desktop: &Desktop, folder: &Path, report: &Report) {
        let window = Window::open(&["--window", "Zerzura check"]);
        let id = window.id;
        thread::sleep(Duration::from_millis(300));
        let user = Arc::new(User::default());
        let session = Session::new(&folder.join("own"), Mode::Bypass, user.clone());
        let asked = Instant::now();
        let started = session.record(id, folder, "check one");
        let took = asked.elapsed();
        if !report.line(started.is_ok(), "a second recording begins", &started) {
            return;
        }
        report.note(&format!("it began after {} ms: {}", took.as_millis(), stages()));
        let began = Instant::now();
        thread::sleep(Duration::from_millis(1200));
        let stop = user.stop.lock().unwrap().clone().unwrap();
        let pressed = began.elapsed();
        stop();
        // The name was taken, so this is the next one.
        let saved = wait_for(Duration::from_secs(4), || folder.join("check one 2.json").exists());
        report.line(saved.is_some_and(|time| time < Duration::from_secs(2)), "stop ends it, and it is saved under a new name", saved);
        report.note(&format!("it was saved {} ms after stop was pressed", saved.unwrap_or_default().as_millis()));
        match read_video(&folder.join("check one 2.mp4"), &[], RECT::default()) {
            Ok(video) => {
                let late = video.length.as_secs_f64() - pressed.as_secs_f64();
                report.line((-0.2..0.5).contains(&late), "nothing is recorded after stop", late)
            }
            Err(error) => report.line(false, "the stopped video can be read", error),
        };
        let names = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned());
        let halves: Vec<String> = names.filter(|name| name.contains(".part")).collect();
        report.line(halves.is_empty(), "no half file is left", halves);
        let _ = desktop;
    }

    /// The real stop button, a large window, and what recording it costs.
    fn heavy(desktop: &Desktop, folder: &Path, report: &Report) {
        let window = Window::open(&["--window", "Zerzura check"]);
        let id = window.id;
        let screen = desktop.displays().unwrap()[0].bounds;
        let sized = desktop
            .change_window(id, WindowChange::Move { x: screen.left, y: screen.top })
            .and_then(|()| desktop.change_window(id, WindowChange::Resize { width: 1920, height: 1080 }))
            .and_then(|()| desktop.focus_window(id));
        if let Err(error) = sized {
            report.note(&error.message);
        }
        let area = bounds(desktop, &window);
        let film = film_size(area.width(), area.height()).unwrap();
        let (width, height) = window.client();
        let place = window.on_screen(width / 8, height / 8);
        desktop.move_pointer(place).unwrap();
        comes_to_front(desktop, &window, place);
        let before = (load(Duration::from_millis(1500)), clicks(desktop, &window, place));

        let sign = Arc::new(Sign::new("en", Mode::Bypass, InRemote::from_setting("auto")));
        let session = Session::new(&folder.join("own"), Mode::Bypass, sign.clone());
        let started = session.record(id, folder, "check three");
        if !report.line(started.is_ok(), "a large window is recorded", &started) {
            return;
        }
        let began = Instant::now();
        let after = clicks(desktop, &window, place);
        let during = load(Duration::from_millis(3000));
        let slowness = slowness();
        // Nothing was called for longer than the button stays by itself.
        report.line(sign.is_visible(), "the stop button stays while it records", "it is gone");
        let mark = began.elapsed();
        thread::sleep(Duration::from_millis(200));
        let length = began.elapsed();
        session.hub.close(&session.own);
        let saved = wait_for(Duration::from_secs(5), || folder.join("check three.json").exists());
        report.line(saved.is_some(), "it is saved when the assistant leaves", saved);
        let gone = wait_for(Duration::from_secs(8), || !sign.is_visible());
        report.line(gone.is_some(), "then the stop button goes away", gone);

        report.note(&format!("{}x{}: {during:.0}% of one core while recording, {:.0}% before", film.0, film.1, before.0));
        report.note(&format!("this computer is {slowness:.1} times slower than when it is idle: {}", stages()));
        report.line(during / slowness < 60.0, "less than one idle core is enough", (during, slowness));
        if let (Some(before), Some(after)) = (before.1, after) {
            let told = |[busy, busiest, there, latest]: [f64; 4]| {
                format!("sent in {busy:.1} ms (longest {busiest:.1}), there after {there:.1} ms (longest {latest:.1})")
            };
            report.note(&format!("a click before: {}", told(before)));
            report.note(&format!("while recording: {}", told(after)));
            let slower = (after[0] - before[0], after[2] - before[2]);
            report.line(slower.0 < 5.0 && slower.1 < 10.0, "clicks are not held up", slower);
        } else {
            report.line(false, "clicks are not held up", NOT_SENT);
        }

        let origin = window.on_screen(0, 0);
        let clock = stage::middle(width, height);
        let (x, y) = (origin.x - area.left, origin.y - area.top);
        let clock = RECT { left: clock.left + x, top: clock.top + y, right: clock.right + x, bottom: clock.bottom + y };
        match read_video(&folder.join("check three.mp4"), &[mark], clock) {
            Ok(video) => {
                check_length(report, &video, length);
                let fresh = video.changes as f64 / video.length.as_secs_f64();
                report.line(fresh > 20.0, "it keeps up with what moves", fresh);
                let corner = window.on_screen(width * 7 / 8, height * 7 / 8);
                let corner = Point { x: corner.x - area.left, y: corner.y - area.top };
                let colors = vec![("where the stop button lies", corner, GREY, (width / 9).min(height / 9))];
                check_marks(report, &[Mark { what: "the stop button is not in the video", at: mark, colors }], &video);
            }
            Err(error) => {
                report.line(false, "the large video can be read", error);
            }
        }
    }
}
