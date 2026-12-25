//! Reads the whole text of a window, presses its buttons without the mouse, rests the pointer on one, and clicks with keys held.
//! `check_text.exe [result file]`. Without a name, the result goes to `check_text.txt` next to the program.
//! Shows a window of its own for a few seconds and uses the mouse there. Leave the mouse alone until it is gone.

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
    use std::path::PathBuf;
    use std::process::{Child, Command};
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::Graphics::Gdi::{COLOR_WINDOW, HBRUSH};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, PCWSTR, w};
    use zerzura_core::hand::{Hand, Pace};
    use zerzura_core::platform::{Element, Elements, Input, Key, MouseButton, Point, Role, Root, Scope, Screen, Window, WindowId};
    use zerzura_core::{Cancel, Error, ErrorKind, Result};
    use zerzura_windows::Desktop;

    const LIMIT: Duration = Duration::from_secs(55);
    const TITLE: &str = "Zerzura text check";
    const DIALOG: &str = "Zerzura text check asks";
    const PASSWORD: &str = "not-for-anybody-7";
    /// More than one screen of it, so most of it is out of sight.
    const LINES: usize = 400;
    /// For the window to show what was done.
    const SHORT: Duration = Duration::from_millis(300);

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

        fn end(&self, how: &str) -> usize {
            let (passed, failed) = self.0.lock().map(|state| (state.1, state.2)).unwrap_or_default();
            self.line(&format!("\n{how}: {passed} passed, {failed} failed"));
            failed
        }
    }

    pub fn main() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        if args.first().is_some_and(|arg| arg == "--window") {
            return show();
        }
        let beside = || std::env::current_exe().ok().map(|program| program.with_file_name("check_text.txt"));
        let file = args.first().map(PathBuf::from).or_else(beside).and_then(|path| File::create(path).ok());
        let report = Report(Mutex::new((file, 0, 0)));
        let desktop = Desktop::new();
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                // Work that hangs in the system cannot be cancelled, so the program ends with it.
                std::thread::sleep(LIMIT);
                report.end("OUT OF TIME");
                std::process::exit(9);
            });
            if let Err(e) = run(&desktop, &report) {
                report.check("the run", false, &e.to_string());
            }
            let failed = report.end(&format!("DONE in {:.1} s", started.elapsed().as_secs_f64()));
            std::process::exit(i32::from(failed > 0));
        });
    }

    /// Ends with this check, however that ends.
    struct Shown(Child);

    impl Drop for Shown {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    fn wait_for(desktop: &Desktop, title: &str) -> Result<Window> {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(5) {
            if let Some(window) = desktop.windows()?.into_iter().find(|window| window.title == title) {
                return Ok(window);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        Err(Error::new(ErrorKind::Timeout, format!("The window {title:?} did not open in 5 seconds.")))
    }

    /// The window as it is now, found anew for each question.
    struct Place<'a> {
        desktop: &'a Desktop,
        window: WindowId,
    }

    impl Place<'_> {
        fn all(&self) -> Result<Vec<Element>> {
            self.desktop.read(Root::Window(self.window), Scope::Everything)
        }

        fn find(&self, role: Role, name: &str) -> Result<Element> {
            let found = self.all()?.into_iter().find(|element| element.role == role && element.name.starts_with(name));
            found.ok_or_else(|| Error::new(ErrorKind::NotFound, format!("There is no {role:?} {name:?}.")))
        }

        fn press(&self, role: Role, name: &str) -> Result<bool> {
            let pressed = self.desktop.press(self.find(role, name)?.id);
            std::thread::sleep(SHORT);
            pressed
        }

        fn chosen(&self) -> Result<Vec<String>> {
            let all = self.all()?.into_iter();
            Ok(all.filter(|e| e.role == Role::Option && e.states.selected == Some(true)).map(|e| e.name).collect())
        }
    }

    fn run(desktop: &Desktop, report: &Report) -> Result<()> {
        let failed = |e: std::io::Error| Error::new(ErrorKind::Failed, format!("The window did not open: {e}"));
        let program = std::env::current_exe().map_err(failed)?;
        let _shown = Shown(Command::new(program).arg("--window").spawn().map_err(failed)?);
        let window = wait_for(desktop, TITLE)?.id;
        std::thread::sleep(SHORT);
        let place = Place { desktop, window };
        texts(&place, report)?;
        states(&place, report)?;
        presses(&place, report)?;
        mouse(&place, report)?;
        dialog(&place, report)
    }

    fn texts(place: &Place, report: &Report) -> Result<()> {
        let whole = long_text().replace("\r\n", "\n");
        let plain = |text: &str| text.replace("\r\n", "\n").replace('\r', "\n");
        let field = place.find(Role::TextField, "Notes").or_else(|_| place.find(Role::Document, "Notes"))?;
        for (what, root) in [("the text of a window", Root::Window(place.window)), ("the text of a field", Root::Element(field.id))] {
            let started = Instant::now();
            let found = place.desktop.text(root, 1_000_000)?;
            let length = found.as_ref().map_or(0, |found| found.text.chars().count());
            let is_whole = found.is_some_and(|found| plain(&found.text).trim_end() == whole.trim_end() && !found.is_cut);
            report.check(what, is_whole, &format!("{length} characters in {} ms", started.elapsed().as_millis()));
        }
        let cut = place.desktop.text(Root::Element(field.id), 100)?;
        let is_start = cut.as_ref().is_some_and(|cut| cut.is_cut && whole.starts_with(plain(&cut.text).trim_end()));
        report.check("only its start", is_start, &format!("{:?}", cut.map(|cut| (cut.text.chars().count(), cut.is_cut))));

        let secret = place.all()?.into_iter().find(|element| element.states.password);
        let refused = secret.as_ref().map(|field| place.desktop.text(Root::Element(field.id), 1000));
        let is_refused = matches!(&refused, Some(Err(e)) if e.kind == ErrorKind::Denied);
        report.check("a password field is not read", is_refused, &format!("{refused:?}"));
        let told = place.all()?.iter().any(|element| element.name.contains(PASSWORD) || element.value.contains(PASSWORD));
        report.check("a password is told nowhere", !told, "");
        Ok(())
    }

    fn states(place: &Place, report: &Report) -> Result<()> {
        let button = place.find(Role::Button, "Not now")?;
        report.check("a disabled button says so", button.states.disabled, &format!("{:?}", button.states));
        let refused = place.press(Role::Button, "Not now");
        report.check("a disabled button is not pressed", refused.is_err(), &format!("{refused:?}"));
        let colour = place.all()?.into_iter().find(|element| element.role == Role::ComboBox);
        report.check("a list says what is chosen", colour.as_ref().is_some_and(|it| it.value == "Blue"), &format!("{colour:?}"));
        Ok(())
    }

    fn presses(place: &Place, report: &Report) -> Result<()> {
        let before = place.desktop.pointer()?;
        let started = Instant::now();
        let pressed = place.press(Role::Button, "Count")?;
        let time = started.elapsed().as_millis();
        let counted = place.find(Role::Text, "Pressed 1 time").is_ok();
        report.check("a button is pressed once", pressed && counted, &format!("{time} ms"));
        let mut moves = vec![place.desktop.pointer()?];
        place.press(Role::CheckBox, "Agree")?;
        let on = place.find(Role::CheckBox, "Agree")?.states.checked;
        place.press(Role::CheckBox, "Agree")?;
        let off = place.find(Role::CheckBox, "Agree")?.states.checked;
        moves.push(place.desktop.pointer()?);
        report.check("a box is ticked and cleared", (on, off) == (Some(true), Some(false)), &format!("{on:?}, {off:?}"));
        place.press(Role::Option, "Three")?;
        let chosen = place.chosen()?;
        report.check("an entry is chosen", chosen == ["Three"], &format!("{chosen:?}"));
        moves.push(place.desktop.pointer()?);
        // Windows chooses an entry of an old list with the mouse and puts it back, one point off at times.
        let is_there = |at: &Point| at.x.abs_diff(before.x) <= 1 && at.y.abs_diff(before.y) <= 1;
        report.check("the mouse stayed where it was", moves.iter().all(is_there), &format!("{before:?}, then {moves:?}"));
        let person = place.desktop.person_seen()?;
        report.check("a press is not taken for a person", person.is_none_or(|ago| ago > started.elapsed()), &format!("{person:?}"));
        Ok(())
    }

    fn mouse(place: &Place, report: &Report) -> Result<()> {
        let cancel = Cancel::new();
        let hand = Hand { platform: place.desktop, cancel: &cancel, pace: Pace::default() };
        let click = |name: &str, keys: &[Key]| -> Result<Vec<String>> {
            hand.click_holding(place.window, &place.find(Role::Option, name)?, MouseButton::Left, 1, keys)?;
            std::thread::sleep(SHORT);
            place.chosen()
        };
        for (what, name, keys, expected) in [
            ("a plain click chooses one", "One", &[][..], &["One"][..]),
            ("ctrl adds one", "Three", &[Key::Control], &["One", "Three"]),
            ("ctrl takes it away again", "One", &[Key::Control], &["Three"]),
            ("a plain click starts over", "Three", &[], &["Three"]),
            ("shift chooses up to there", "Five", &[Key::Shift], &["Three", "Four", "Five"]),
            ("no key is still down", "Two", &[], &["Two"]),
        ] {
            let chosen = click(name, keys)?;
            report.check(what, chosen == expected, &format!("{chosen:?}"));
        }
        hand.hover(place.window, &place.find(Role::Button, "Rest here")?)?;
        std::thread::sleep(SHORT);
        let noticed = place.find(Role::Text, "The mouse is here").is_ok();
        let counted = place.find(Role::Text, "Pressed 1 time").is_ok();
        report.check("the mouse rests on a button and does not click", noticed && counted, &format!("noticed {noticed}"));
        Ok(())
    }

    /// The button only comes back when its dialog is answered.
    fn dialog(place: &Place, report: &Report) -> Result<()> {
        let started = Instant::now();
        let is_done = place.press(Role::Button, "Ask")?;
        let time = started.elapsed();
        let question = Place { desktop: place.desktop, window: wait_for(place.desktop, DIALOG)?.id };
        report.check("a press that opens a dialog comes back", time < Duration::from_secs(5), &format!("{time:.1?}, done {is_done}"));
        let blocked = place.press(Role::Button, "Count");
        let is_refused = matches!(&blocked, Err(e) if e.kind == ErrorKind::Covered || e.kind == ErrorKind::Unsupported);
        report.check("nothing is pressed behind a dialog", is_refused, &format!("{blocked:?}"));
        question.press(Role::Button, "OK")?;
        let is_gone = place.desktop.windows()?.iter().all(|window| window.id != question.window);
        report.check("the dialog is answered without the mouse", is_gone, "");
        place.press(Role::Button, "Count")?;
        let counted = place.find(Role::Text, "Pressed 2 times").is_ok();
        report.check("then the window can be used again", counted, "");
        Ok(())
    }

    fn long_text() -> String {
        (1..=LINES).map(|n| format!("Line {n}: Crème Brûlée, 你好, 😀 and {} pieces", n * 37)).collect::<Vec<_>>().join("\r\n")
    }

    const COUNT: usize = 11;
    const ASK: usize = 12;
    const REST: usize = 13;
    const COUNTED: usize = 14;
    const RESTED: usize = 15;

    fn say(window: HWND, id: usize, text: &str) {
        unsafe {
            if let Ok(label) = GetDlgItem(Some(window), id as i32) {
                let _ = SetWindowTextW(label, &HSTRING::from(text));
            }
        }
    }

    extern "system" fn handle(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        static PRESSED: AtomicU32 = AtomicU32::new(0);
        match message {
            WM_COMMAND if wparam.0 == COUNT => match PRESSED.fetch_add(1, Ordering::Relaxed) + 1 {
                1 => say(window, COUNTED, "Pressed 1 time"),
                more => say(window, COUNTED, &format!("Pressed {more} times")),
            },
            WM_COMMAND if wparam.0 == ASK => unsafe {
                MessageBoxW(Some(window), w!("Go on?"), &HSTRING::from(DIALOG), MB_OK);
            },
            WM_SETCURSOR if unsafe { GetDlgCtrlID(HWND(wparam.0 as *mut _)) } == REST as i32 => say(window, RESTED, "The mouse is here"),
            WM_TIMER | WM_DESTROY => unsafe { PostQuitMessage(0) },
            _ => {}
        }
        unsafe { DefWindowProcW(window, message, wparam, lparam) }
    }

    /// The other process: shows the window until it is ended, but never for long.
    fn show() {
        unsafe {
            let instance = GetModuleHandleW(None).map(HINSTANCE::from).unwrap_or_default();
            let class = w!("ZerzuraCheckText");
            let back = HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _);
            let kind = WNDCLASSW {
                lpfnWndProc: Some(handle),
                hInstance: instance,
                lpszClassName: class,
                hbrBackground: back,
                ..Default::default()
            };
            RegisterClassW(&kind);
            let (look, style) = (WS_EX_APPWINDOW | WS_EX_TOPMOST, WS_OVERLAPPED | WS_CAPTION | WS_VISIBLE);
            let title = HSTRING::from(TITLE);
            let made = CreateWindowExW(look, class, &title, style, 80, 80, 700, 560, None, None, Some(instance), None);
            let Ok(window) = made else { return };
            let add = |class: PCWSTR, name: &str, style: i32, id: usize, place: [i32; 4]| {
                let [x, y, width, height] = place;
                let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE(style as u32);
                let id = HMENU(id as *mut _);
                CreateWindowExW(
                    WS_EX_CLIENTEDGE,
                    class,
                    &HSTRING::from(name),
                    style,
                    x,
                    y,
                    width,
                    height,
                    Some(window),
                    Some(id),
                    Some(instance),
                    None,
                )
                .unwrap_or_default()
            };
            let (label, button, field) = (w!("STATIC"), w!("BUTTON"), w!("EDIT"));
            let multiline = ES_MULTILINE | ES_AUTOVSCROLL | WS_VSCROLL.0 as i32;
            // The label right before a field is its name.
            add(label, "Notes", 0, 1, [10, 10, 80, 20]);
            let notes = add(field, "", multiline, 2, [10, 34, 460, 470]);
            // Without this, a field takes only as much as can be typed.
            SendMessageW(notes, 0xC5, Some(WPARAM(1_000_000)), None);
            let _ = SetWindowTextW(notes, &HSTRING::from(long_text()));
            add(label, "Password", 0, 3, [490, 10, 180, 20]);
            add(field, PASSWORD, ES_PASSWORD, 4, [490, 34, 180, 24]);
            add(button, "Count", BS_PUSHBUTTON, COUNT, [490, 66, 85, 26]);
            add(button, "Ask", BS_PUSHBUTTON, ASK, [585, 66, 85, 26]);
            add(button, "Not now", BS_PUSHBUTTON | WS_DISABLED.0 as i32, 5, [490, 98, 85, 26]);
            add(button, "Rest here", BS_PUSHBUTTON, REST, [585, 98, 85, 26]);
            add(button, "Agree", BS_AUTOCHECKBOX, 6, [490, 132, 180, 24]);
            add(label, "Not pressed", 0, COUNTED, [490, 164, 180, 22]);
            add(label, "Nothing here", 0, RESTED, [490, 192, 180, 22]);
            let numbers = add(w!("LISTBOX"), "", LBS_EXTENDEDSEL | LBS_NOTIFY, 7, [490, 224, 180, 120]);
            for name in [w!("One"), w!("Two"), w!("Three"), w!("Four"), w!("Five")] {
                SendMessageW(numbers, LB_ADDSTRING, None, Some(LPARAM(name.0 as isize)));
            }
            let colours = add(w!("COMBOBOX"), "", CBS_DROPDOWNLIST, 8, [490, 360, 180, 120]);
            for name in [w!("Red"), w!("Blue")] {
                SendMessageW(colours, CB_ADDSTRING, None, Some(LPARAM(name.0 as isize)));
            }
            SendMessageW(colours, CB_SETCURSEL, Some(WPARAM(1)), None);
            SetTimer(Some(window), 1, 50_000, None);
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
    }
}
