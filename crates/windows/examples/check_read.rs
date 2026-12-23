//! Draws known writing, reads it back, and compares the text and the places. Says which size reads best.
//! `check_read.exe <result file>`
//! Shows a window of its own for a moment. Nobody has to do anything, and it ends within a minute.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::fs::File;
    use std::io::Write;
    use std::process::{Child, Command};
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, SIZE, WPARAM};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;
    use zerzura_core::platform::{Image, Reader, Rect, Screen, Window, Word};
    use zerzura_core::{Error, ErrorKind, Result};
    use zerzura_windows::Desktop;
    use zerzura_windows::read::{read, times};

    const LIMIT: Duration = Duration::from_secs(55);
    const TITLE: &str = "Zerzura reading check";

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

        fn end(&self, how: &str) {
            let (passed, failed) = self.0.lock().map(|state| (state.1, state.2)).unwrap_or_default();
            self.line(&format!("\n{how}: {passed} passed, {failed} failed"));
        }
    }

    pub fn main() {
        let desktop = Desktop::new();
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().is_some_and(|arg| arg == "--window") {
            return show();
        }
        let file = args.first().and_then(|path| File::create(path).ok());
        let report = Report(Mutex::new((file, 0, 0)));
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // Work that hangs in the system cannot be cancelled, so the program ends with it.
                std::thread::sleep(LIMIT);
                report.end("OUT OF TIME");
                std::process::exit(9);
            });
            let outcome = pictures(&report).and_then(|()| own_window(&desktop, &report));
            if let Err(e) = &outcome {
                report.check("the run", false, &e.to_string());
            }
            report.end(&format!("DONE in {:.1} s", started.elapsed().as_secs_f64()));
            std::process::exit(i32::from(outcome.is_err()));
        });
    }

    struct Line {
        text: &'static str,
        points: i32,
        x: i32,
        y: i32,
    }

    struct Scene {
        name: &'static str,
        width: i32,
        height: i32,
        /// Behind the writing, and the writing itself, as 0xBBGGRR.
        colors: (u32, u32),
        /// Clockwise, in degrees. Windows reads tilted writing less well, and screens hardly ever show any.
        tilt: i32,
        lines: Vec<Line>,
    }

    const TEXTS: [&str; 8] = [
        "Save the document before closing",
        "Delete all selected files",
        "Simpan perubahan sebelum keluar",
        "Hapus berkas yang dipilih",
        "Invoice 2026-0417",
        "Total 1.250.000",
        "Page 3 of 18",
        "Batal",
    ];
    const LONG: &str = "This line is long enough to lie across the border between two parts of a very wide picture, so that \
it can only come out whole when both parts are put together again in the right order";

    const BLACK_ON_WHITE: (u32, u32) = (0xff_ff_ff, 0);

    /// Every text once in each size, one below the other.
    fn list(name: &'static str, sizes: &[i32], colors: (u32, u32), tilt: i32) -> Scene {
        let (mut lines, mut y) = (Vec::new(), 40);
        for points in sizes {
            for text in TEXTS {
                lines.push(Line { text, points: *points, x: 60, y });
                y += points * 2 + 8;
            }
        }
        Scene { name, width: 900, height: y + 40, colors, tilt, lines }
    }

    fn scenes() -> Vec<Scene> {
        let menu = ["File", "Edit", "View", "Insert", "Help"];
        let menu = menu.iter().zip(0..).map(|(text, n)| Line { text, points: 9, x: 12 + 60 * n, y: 6 }).collect();
        let mut wide: Vec<_> = (0..40).map(|n| Line { text: TEXTS[n as usize % 8], points: 11, x: 30 + 123 * n, y: 40 + 34 * n }).collect();
        wide.push(Line { text: LONG, points: 11, x: 1300, y: 20 });
        vec![
            list("9 pt", &[9], BLACK_ON_WHITE, 0),
            list("11 pt", &[11], BLACK_ON_WHITE, 0),
            list("14 pt", &[14], BLACK_ON_WHITE, 0),
            list("18 pt", &[18], BLACK_ON_WHITE, 0),
            list("24 pt", &[24], BLACK_ON_WHITE, 0),
            list("dark, 9 and 11 pt", &[9, 11], (0x20_20_20, 0xe0_e0_e0), 0),
            list("white on blue, 9 and 11 pt", &[9, 11], (0xc8_64_0a, 0xff_ff_ff), 0),
            list("tilted, 14 pt", &[14], BLACK_ON_WHITE, 4),
            Scene { name: "menu bar", width: 400, height: 28, colors: BLACK_ON_WHITE, tilt: 0, lines: menu },
            Scene {
                name: "very small",
                width: 60,
                height: 24,
                colors: BLACK_ON_WHITE,
                tilt: 0,
                lines: vec![Line { text: "Save", points: 9, x: 14, y: 4 }],
            },
            Scene { name: "very wide", width: 5200, height: 1500, colors: BLACK_ON_WHITE, tilt: 0, lines: wide },
        ]
    }

    /// Returns the place of every line. That of a tilted one is as if it was turned back around its middle.
    fn draw(context: HDC, scene: &Scene) -> Vec<Rect> {
        let whole = RECT { left: 0, top: 0, right: scene.width, bottom: scene.height };
        unsafe {
            let brush = CreateSolidBrush(COLORREF(scene.colors.0));
            FillRect(context, &whole, brush);
            let _ = DeleteObject(brush.into());
            SetBkMode(context, TRANSPARENT);
            SetTextColor(context, COLORREF(scene.colors.1));
        }
        let turn = -10 * scene.tilt;
        let (sin, cos) = f64::from(scene.tilt).to_radians().sin_cos();
        let one = |line: &Line| unsafe {
            let height = -(line.points * 96 + 36) / 72;
            let (charset, quality) = (DEFAULT_CHARSET, CLEARTYPE_QUALITY);
            let (precision, clip, face) = (OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, w!("Segoe UI"));
            let font = CreateFontW(height, 0, turn, turn, 400, 0, 0, 0, charset, precision, clip, quality, 0, face);
            let before = SelectObject(context, font.into());
            let text: Vec<u16> = line.text.encode_utf16().collect();
            let mut size = SIZE::default();
            let _ = GetTextExtentPoint32W(context, &text, &mut size);
            let _ = TextOutW(context, line.x, line.y, &text);
            SelectObject(context, before);
            let _ = DeleteObject(font.into());
            let (across, down) = (f64::from(size.cx) / 2.0, f64::from(size.cy) / 2.0);
            let left = line.x + (across * cos - down * sin - across).round() as i32;
            let top = line.y + (across * sin + down * cos - down).round() as i32;
            Rect { left, top, right: left + size.cx, bottom: top + size.cy }
        };
        scene.lines.iter().map(one).collect()
    }

    fn picture(scene: &Scene) -> Result<(Image, Vec<Rect>)> {
        let failed = |_| Error::new(ErrorKind::Failed, "The picture could not be made.");
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: scene.width,
                biHeight: -scene.height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut pixels = std::ptr::null_mut();
        unsafe {
            let context = CreateCompatibleDC(None);
            let bitmap = CreateDIBSection(Some(context), &info, DIB_RGB_COLORS, &mut pixels, None, 0).map_err(failed)?;
            let before = SelectObject(context, bitmap.into());
            let places = draw(context, scene);
            let _ = GdiFlush();
            let bgrx = std::slice::from_raw_parts(pixels.cast::<u8>(), (scene.width * scene.height * 4) as usize).to_vec();
            SelectObject(context, before);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(context);
            Ok((Image { width: scene.width as u32, height: scene.height as u32, bgrx }, places))
        }
    }

    /// How many letters have to be changed, left out or added.
    fn mistakes(expected: &str, read: &str) -> usize {
        let read: Vec<char> = read.chars().collect();
        let mut row: Vec<usize> = (0..=read.len()).collect();
        for (n, letter) in expected.chars().enumerate() {
            let mut corner = std::mem::replace(&mut row[0], n + 1);
            for (m, other) in read.iter().enumerate() {
                let changed = corner + usize::from(letter != *other);
                corner = row[m + 1];
                row[m + 1] = changed.min(row[m] + 1).min(corner + 1);
            }
        }
        row[read.len()]
    }

    #[derive(Default)]
    struct Score {
        letters: usize,
        mistakes: usize,
        whole: usize,
        /// Lines whose middle was given where a click would hit them.
        hit: usize,
        lines: usize,
        /// In pixels.
        furthest: i32,
        time: Duration,
        wrong: Vec<String>,
    }

    impl Score {
        fn right(&self) -> f64 {
            100.0 * (1.0 - self.mistakes as f64 / self.letters.max(1) as f64)
        }

        fn say(&self) -> String {
            format!(
                "{:.1} % of the letters, {} of {} lines whole, {} in place (at most {} px off), {} ms",
                self.right(),
                self.whole,
                self.lines,
                self.hit,
                self.furthest,
                self.time.as_millis()
            )
        }

        fn add(&mut self, other: &Score) {
            self.letters += other.letters;
            self.mistakes += other.mistakes;
            self.whole += other.whole;
            self.hit += other.hit;
            self.lines += other.lines;
            self.furthest = self.furthest.max(other.furthest);
            self.time += other.time;
        }
    }

    fn compare(scene: &Scene, places: &[Rect], found: &[Vec<Word>], time: Duration) -> Score {
        let mut score = Score { time, lines: places.len(), ..Score::default() };
        for (line, place) in scene.lines.iter().zip(places) {
            let slope = (f64::from(scene.tilt).to_radians().sin() * f64::from(place.width()) / 2.0) as i32;
            let near = Rect { left: place.left - 6, top: place.top - slope, right: place.right + 6, bottom: place.bottom + slope };
            let mut words: Vec<_> = found.iter().flatten().filter(|word| near.contains(word.bounds.center())).collect();
            words.sort_by_key(|word| word.bounds.left);
            let read = words.iter().map(|word| word.text.as_str()).collect::<Vec<_>>().join(" ");
            let mistakes = mistakes(line.text, &read);
            score.letters += line.text.chars().count();
            score.mistakes += mistakes;
            if mistakes == 0 {
                score.whole += 1;
            } else {
                score.wrong.push(format!("    {:?} was read as {read:?}", line.text));
            }
            let all = words.iter().map(|word| word.bounds).reduce(|a, b| Rect {
                left: a.left.min(b.left),
                top: a.top.min(b.top),
                right: a.right.max(b.right),
                bottom: a.bottom.max(b.bottom),
            });
            let Some(all) = all else { continue };
            let (x, y) = ((all.center().x - place.center().x).abs(), (all.center().y - place.center().y).abs());
            score.furthest = score.furthest.max(x).max(y);
            // A word that was not read moves the middle of the others by up to half its length.
            let (letters, seen) = (line.text.chars().count() as i32, read.chars().count() as i32);
            let missing = place.width() * (letters - seen).max(0) / (2 * letters);
            score.hit += usize::from(x <= 4 + place.width() / 20 + missing && y <= 2 + place.height() / 4);
        }
        score
    }

    fn pictures(report: &Report) -> Result<()> {
        // The first time also loads the reader.
        let (small, _) = picture(&scenes()[9])?;
        let started = Instant::now();
        read(&small, 1)?;
        report.line(&format!("the first picture took {} ms", started.elapsed().as_millis()));
        let mut all = [Score::default(), Score::default()];
        for scene in scenes() {
            let (image, places) = picture(&scene)?;
            let mut scores = Vec::new();
            for (times, all) in [1, times(&image)].into_iter().zip(&mut all) {
                let started = Instant::now();
                let found = read(&image, times)?;
                let score = compare(&scene, &places, &found, started.elapsed());
                report.line(&format!("{} x{times}: {}", scene.name, score.say()));
                score.wrong.iter().take(6).for_each(|wrong| report.line(wrong));
                all.add(&score);
                scores.push(score);
            }
            let used = &scores[1];
            let enough = if scene.tilt == 0 { 95.0 } else { 90.0 };
            report.check(scene.name, used.right() >= enough && used.hit == used.lines, &used.say());
        }
        let [plain, larger] = &all;
        report.line(&format!("\nall as it is: {}\nall made larger: {}", plain.say(), larger.say()));
        report.check(
            "a larger picture is read better",
            larger.right() >= plain.right(),
            &format!("{:.1} % and {:.1} %", larger.right(), plain.right()),
        );
        Ok(())
    }

    fn for_the_window() -> Scene {
        let mut scene = list("window", &[9, 14], (0xf3_f3_f3, 0x1a_1a_1a), 0);
        scene.width = 520;
        scene
    }

    /// Ends with this check, however that ends.
    struct Shown(Child);

    impl Drop for Shown {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    /// A window of another process, read the way the tool does it.
    fn own_window(desktop: &Desktop, report: &Report) -> Result<()> {
        let failed = |e: std::io::Error| Error::new(ErrorKind::Failed, format!("The window did not open: {e}"));
        let program = std::env::current_exe().map_err(failed)?;
        let _shown = Shown(Command::new(program).arg("--window").spawn().map_err(failed)?);
        let started = Instant::now();
        let window: Window = loop {
            if let Some(window) = desktop.windows()?.into_iter().find(|window| window.title == TITLE) {
                break window;
            }
            if started.elapsed() > Duration::from_secs(5) {
                return Err(Error::new(ErrorKind::Timeout, "The window did not open in 5 seconds."));
            }
            std::thread::sleep(Duration::from_millis(50));
        };
        std::thread::sleep(Duration::from_millis(300));
        let scene = for_the_window();
        let (_, places) = picture(&scene)?;
        let started = Instant::now();
        let image = desktop.capture_window(window.id)?;
        let found = desktop.read_picture(&image)?;
        let score = compare(&scene, &places, &found, started.elapsed());
        score.wrong.iter().for_each(|wrong| report.line(wrong));
        let same_size = (window.bounds.width(), window.bounds.height()) == (scene.width, scene.height);
        report.check("a window is as large as its picture", same_size, &format!("{:?}", window.bounds));
        report.check("a window", score.right() >= 95.0 && score.hit == score.lines, &score.say());
        Ok(())
    }

    extern "system" fn paint(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match message {
            WM_PAINT => unsafe {
                let mut work = PAINTSTRUCT::default();
                let context = BeginPaint(window, &mut work);
                draw(context, &for_the_window());
                let _ = EndPaint(window, &work);
                LRESULT(0)
            },
            WM_TIMER | WM_DESTROY => unsafe {
                PostQuitMessage(0);
                LRESULT(0)
            },
            _ => unsafe { DefWindowProcW(window, message, wparam, lparam) },
        }
    }

    /// The other process: shows the window until it is ended, but never for long.
    fn show() {
        let scene = for_the_window();
        unsafe {
            let instance = GetModuleHandleW(None).map(HINSTANCE::from).unwrap_or_default();
            let class = w!("ZerzuraCheckReading");
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(paint), hInstance: instance, lpszClassName: class, ..Default::default() });
            let title: Vec<u16> = TITLE.encode_utf16().chain([0]).collect();
            let title = windows::core::PCWSTR(title.as_ptr());
            let (style, look) = (WS_POPUP | WS_VISIBLE, WS_EX_NOACTIVATE | WS_EX_APPWINDOW);
            let made = CreateWindowExW(look, class, title, style, 80, 80, scene.width, scene.height, None, None, Some(instance), None);
            let Ok(window) = made else { return };
            SetTimer(Some(window), 1, 20_000, None);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                DispatchMessageW(&message);
            }
        }
    }
}
