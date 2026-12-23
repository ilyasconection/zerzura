//! Tries the mouse, keyboard, screen, clipboard and app functions on a real desktop: `check_hands.exe <result file>`.
//! It opens its own Notepad and Calculator, types and clicks only there, and ends within 40 seconds.
//! Close Notepad first: a new Notepad could otherwise open as a tab in a window that belongs to the user.
//! Ctrl+Alt+F12 stops it at once.

#[cfg(not(windows))]
fn main() {
    eprintln!("This check needs Windows.");
}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::fmt::Write as _;
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{LazyLock, Mutex, MutexGuard};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_F12, VK_MENU};
    use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::w;
    use zerzura_core::platform::*;
    use zerzura_core::{Error, ErrorKind};
    use zerzura_windows::Desktop;

    type Outcome<T = String> = Result<T, String>;

    const LIMIT: Duration = Duration::from_secs(37);
    /// Windows takes a moment to draw a change.
    const SHORT: Duration = Duration::from_millis(600);
    const TYPED: &str = "Plain words, Crème Brûlée ñ ß Ω, 你好 and 😀👍🏽 at the end";

    static STARTED: LazyLock<Instant> = LazyLock::new(Instant::now);
    static DESKTOP: LazyLock<Desktop> = LazyLock::new(Desktop::new);
    static STOPPING: AtomicBool = AtomicBool::new(false);
    static REPORT: Mutex<String> = Mutex::new(String::new());
    static CLIPBOARD: Mutex<Option<Saved>> = Mutex::new(None);

    pub fn main() {
        let Some(path) = std::env::args_os().nth(1).map(PathBuf::from) else {
            eprintln!("Usage: check_hands <result file>");
            std::process::exit(2);
        };
        LazyLock::force(&STARTED);
        LazyLock::force(&DESKTOP);
        let result = path.clone();
        std::thread::spawn(move || watch(&result));
        let pointer = DESKTOP.pointer().ok();
        let front = DESKTOP.foreground().ok().flatten();
        let Some(saved) = Saved::take() else {
            say("FAIL  another program keeps the clipboard busy, so it could not be saved. Nothing was tried");
            finish(&path, "gave up", 1);
        };
        *lock(&CLIPBOARD) = Some(saved);
        let done = catch_unwind(AssertUnwindSafe(run));
        if done.is_err() {
            say("FAIL  the check itself broke off");
        }
        check("clipboard is as it was", || if give_clipboard_back() { good("") } else { Err("it could not be put back".into()) });
        if let Some(front) = front {
            let _ = DESKTOP.focus_window(front);
        }
        if let Some(pointer) = pointer {
            let _ = DESKTOP.move_pointer(pointer);
        }
        finish(&path, "finished", 0);
    }

    fn run() {
        let before = DESKTOP.windows().unwrap_or_default();
        screens();
        pointer();
        pictures();
        clipboard();
        own_window();
        refused_launches();
        let calculator = open_calculator("app: a program by its name (Calculator)", "calc");
        let notepad = open_notepad(&before);
        if let Some(calculator) = calculator {
            if let Some(notepad) = &notepad {
                switching(calculator, notepad.window);
            }
            calculator_window(calculator);
            close("window: close (Calculator)", calculator);
            if let Some(again) = open_calculator("app: an address (calculator:)", "calculator:") {
                close("window: close, second Calculator", again);
            }
        }
        if let Some(notepad) = notepad {
            typing(&notepad);
        }
        console();
        check("other windows are where they were", || {
            let now = DESKTOP.windows().map_err(text)?;
            let changed: Vec<&str> = before
                .iter()
                .filter(|old| !now.iter().any(|new| new.id == old.id && new.bounds == old.bounds && new.minimized == old.minimized))
                .map(|old| old.app.as_str())
                .collect();
            if changed.is_empty() {
                good(format!("{} windows", before.len()))
            } else {
                Err(format!("changed or closed: {}", changed.join(", ")))
            }
        });
    }

    fn screens() {
        check("screen: displays", || {
            let displays = DESKTOP.displays().map_err(text)?;
            let first = displays.first().ok_or("none")?;
            let one_primary = displays.iter().filter(|display| display.primary).count() == 1;
            let list = displays.iter().map(|d| {
                let b = d.bounds;
                format!("{}: {}x{} at {},{} {}%", d.index, b.width(), b.height(), b.left, b.top, d.scale)
            });
            let list = list.collect::<Vec<_>>().join(" | ");
            ensure(
                one_primary && first.primary && (first.bounds.left, first.bounds.top) == (0, 0),
                "the first one is not the main screen",
            )?;
            good(list)
        });
        check("screen: windows", || {
            let windows = DESKTOP.windows().map_err(text)?;
            ensure(windows.iter().all(|w| w.minimized || !w.bounds.is_empty()), "a window without a size")?;
            ensure(windows.iter().all(|w| !w.app.is_empty()), "a window without a program")?;
            let apps = windows.iter().map(|w| format!("{}{}", w.app, if w.elevated { " (administrator)" } else { "" }));
            good(apps.collect::<Vec<_>>().join(", "))
        });
    }

    fn pointer() {
        check("input: pointer lands on the exact pixel", || {
            let mut tried = 0;
            for display in DESKTOP.displays().map_err(text)? {
                let b = display.bounds;
                for across in 0..7 {
                    for down in 0..5 {
                        let to = Point { x: b.left + (b.width() - 1) * across / 6, y: b.top + (b.height() - 1) * down / 4 };
                        go();
                        DESKTOP.move_pointer(to).map_err(text)?;
                        let at = DESKTOP.pointer().map_err(text)?;
                        ensure(at == to, format!("{},{} became {},{}", to.x, to.y, at.x, at.y))?;
                        tried += 1;
                    }
                }
            }
            good(format!("{tried} places"))
        });
        check("input: a place off the screen is refused", || {
            let before = DESKTOP.pointer().map_err(text)?;
            expect(ErrorKind::Invalid, DESKTOP.move_pointer(Point { x: -99_999, y: 5 }))?;
            ensure(DESKTOP.pointer().map_err(text)? == before, "the pointer moved")?;
            good("")
        });
    }

    fn pictures() {
        check("screen: picture of the main screen in less than 50 ms", || {
            let area = DESKTOP.displays().map_err(text)?.first().ok_or("no screen")?.bounds;
            let mut times = Vec::new();
            for _ in 0..9 {
                let started = Instant::now();
                let image = DESKTOP.capture(area).map_err(text)?;
                times.push(started.elapsed());
                ensure((image.width as i32, image.height as i32) == (area.width(), area.height()), "wrong size")?;
                ensure(has_content(&image), "all black")?;
            }
            times.sort();
            let middle = times[times.len() / 2];
            ensure(middle < Duration::from_millis(50), format!("{middle:.1?}"))?;
            good(format!("middle {middle:.1?}, slowest {:.1?}", times[times.len() - 1]))
        });
        check("screen: an area off the screen is refused", || {
            expect(ErrorKind::Invalid, DESKTOP.capture(Rect { left: -90_000, top: 0, right: -89_000, bottom: 10 }))
        });
    }

    fn clipboard() {
        check("clipboard: text", || {
            let sent = "Crème 你好 😀\nsecond line";
            DESKTOP.set_clipboard_text(sent).map_err(text)?;
            let got = DESKTOP.clipboard_text().map_err(text)?;
            ensure(got.as_deref() == Some(sent), format!("came back as {got:?}"))?;
            good("")
        });
        check("clipboard: empty", || {
            DESKTOP.clear_clipboard().map_err(text)?;
            ensure(DESKTOP.clipboard_text().map_err(text)?.is_none(), "there is still text")?;
            good("")
        });
        check("clipboard: waits while another program has it open", || {
            let (opened, wait) = std::sync::mpsc::channel();
            let other = std::thread::spawn(move || unsafe {
                let open = OpenClipboard(None).is_ok();
                let _ = opened.send(open);
                std::thread::sleep(Duration::from_millis(150));
                if open {
                    let _ = CloseClipboard();
                }
            });
            let open = wait.recv().unwrap_or(false);
            let set = DESKTOP.set_clipboard_text("after the wait").map_err(text);
            let _ = other.join();
            set?;
            ensure(open, "the clipboard was busy, so this was not tried")?;
            good("")
        });
        check("clipboard: files", || {
            let file = std::env::current_exe().map_err(|error| error.to_string())?;
            DESKTOP.set_clipboard_files(std::slice::from_ref(&file)).map_err(text)?;
            let got = clipboard_file().ok_or("no file on the clipboard")?;
            ensure(got.eq_ignore_ascii_case(&file.to_string_lossy()), format!("came back as {got}"))?;
            expect(ErrorKind::NotFound, DESKTOP.set_clipboard_files(&[PathBuf::from("C:\\zerzura no such file.txt")]))?;
            ensure(clipboard_file().is_some(), "a refused change emptied the clipboard")?;
            good("")
        });
    }

    fn own_window() {
        check("screen: our own window is known, not listed, and left to the user", || {
            let style = WS_POPUP | WS_VISIBLE;
            let raised = WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_APPWINDOW;
            let window =
                unsafe { CreateWindowExW(raised, w!("BUTTON"), w!("Zerzura check"), style, 200, 200, 160, 60, None, None, None, None) }
                    .map_err(|error| error.to_string())?;
            let id = WindowId(window.0 as usize as u64);
            let found = DESKTOP.window_at(Point { x: 280, y: 230 });
            let listed = DESKTOP.windows();
            let own = DESKTOP.is_own(id);
            let moved = DESKTOP.move_pointer(Point { x: 280, y: 230 });
            let mut refused = vec![
                ("a click", DESKTOP.mouse(MouseButton::Left, Press::Down)),
                ("the wheel", DESKTOP.wheel(1, 0)),
                ("moving it", DESKTOP.change_window(id, WindowChange::Move { x: 10, y: 10 })),
                ("closing it", DESKTOP.change_window(id, WindowChange::Close)),
                ("bringing it forward", DESKTOP.focus_window(id)),
                ("a picture of it", DESKTOP.capture_window(id).map(drop)),
                ("reading it", DESKTOP.read(Root::Window(id), Scope::Everything).map(drop)),
            ];
            let _ = unsafe { SetForegroundWindow(window) };
            let in_front = DESKTOP.foreground();
            if in_front == Ok(Some(id)) {
                refused.push(("a key", DESKTOP.key(Key::F(13), Press::Down)));
                refused.push(("typing", DESKTOP.character('x')));
                refused.push(("reading what has the focus", DESKTOP.focused().map(drop)));
            }
            let _ = unsafe { DestroyWindow(window) };
            ensure(found.map_err(text)? == Some(id), "not found at its place")?;
            ensure(own, "not recognized as ours")?;
            ensure(listed.map_err(text)?.iter().all(|w| w.id != id), "it is in the list")?;
            moved.map_err(text)?;
            for (what, result) in refused {
                ensure(result.is_err_and(|error| error.kind == ErrorKind::Denied), format!("{what} was not refused"))?;
            }
            ensure(in_front == Ok(Some(id)), "it did not come to the front, so keys were not tried")?;
            expect(ErrorKind::NotFound, DESKTOP.focus_window(id))
        });
    }

    fn refused_launches() {
        check("app: what does not exist is refused", || {
            expect(ErrorKind::NotFound, launch("zerzura-no-such-program", &[]))?;
            expect(ErrorKind::NotFound, launch("C:\\zerzura no such file.txt", &[]))?;
            expect(ErrorKind::Invalid, launch("folder\\program.exe", &[]))
        });
    }

    fn open_calculator(name: &str, app: &str) -> Option<WindowId> {
        let mut opened = None;
        check(name, || {
            let before = DESKTOP.windows().map_err(text)?;
            launch(app, &[]).map_err(text)?;
            let window = new_window(&before, Duration::from_secs(7), |w| w.app.to_lowercase().contains("calc"))
                .ok_or("no new Calculator window appeared. Close Calculator and try again")?;
            opened = Some(window.id);
            say(&format!("      opened window {} of {}", window.id.0, window.app));
            let copies = DESKTOP
                .windows()
                .map_err(text)?
                .iter()
                .filter(|w| w.pid == window.pid && w.title == window.title && !known(&before, w))
                .count();
            ensure(copies == 1, format!("listed {copies} times"))?;
            ensure(!window.elevated, "it counts as running as administrator")?;
            good(window.app)
        });
        opened
    }

    struct Notepad {
        window: WindowId,
        file: PathBuf,
        /// Shown in the title while our own tab is the active one.
        name: String,
    }

    fn open_notepad(before: &[Window]) -> Option<Notepad> {
        let mut opened = None;
        check("app: a program with a file whose name has spaces (Notepad)", || {
            let taken = before.iter().any(|w| w.app.eq_ignore_ascii_case("notepad.exe"));
            ensure(!taken, "NOT TRIED: a Notepad of the user is open. Close it and run this again")?;
            let name = format!("zerzura check {}", std::process::id());
            // Notepad corrects spelling in text files, but not in logs.
            let file = std::env::temp_dir().join(format!("{name}.log"));
            std::fs::write(&file, "").map_err(|error| error.to_string())?;
            let now = DESKTOP.windows().map_err(text)?;
            launch("notepad", &[file.to_string_lossy().into_owned()]).map_err(text)?;
            let window = new_window(&now, Duration::from_secs(7), |w| w.app.eq_ignore_ascii_case("notepad.exe") && w.title.contains(&name))
                .ok_or("no new Notepad window with our file appeared")?;
            say(&format!("      opened window {} of {}", window.id.0, window.app));
            opened = Some(Notepad { window: window.id, file, name });
            good("")
        });
        opened
    }

    fn switching(calculator: WindowId, notepad: WindowId) {
        check("screen: bring to the front from behind, 6 times", || {
            let mut slowest = Duration::ZERO;
            for window in [calculator, notepad, calculator, notepad, notepad, calculator] {
                go();
                let started = Instant::now();
                DESKTOP.focus_window(window).map_err(text)?;
                slowest = slowest.max(started.elapsed());
                ensure(DESKTOP.foreground().map_err(text)? == Some(window), "it is not the one that gets the keys")?;
                std::thread::sleep(Duration::from_millis(80));
            }
            good(format!("slowest {slowest:.1?}"))
        });
        check("screen: picture of a window that is behind", || {
            DESKTOP.focus_window(notepad).map_err(text)?;
            let image = DESKTOP.capture_window(calculator).map_err(text)?;
            let bounds = find(calculator)?.bounds;
            ensure((image.width as i32, image.height as i32) == (bounds.width(), bounds.height()), "not the size of its bounds")?;
            good(format!("{}x{}", image.width, image.height))
        });
    }

    fn calculator_window(window: WindowId) {
        check("window: move and resize", || {
            for display in DESKTOP.displays().map_err(text)? {
                go();
                let (x, y) = (display.work_area.left + 90, display.work_area.top + 70);
                DESKTOP.change_window(window, WindowChange::Move { x, y }).map_err(text)?;
                DESKTOP.change_window(window, WindowChange::Resize { width: 460, height: 640 }).map_err(text)?;
                let b = find(window)?.bounds;
                ensure((b.left, b.top) == (x, y), format!("at {},{} instead of {x},{y} on screen {}", b.left, b.top, display.index))?;
            }
            let main = DESKTOP.displays().map_err(text)?.first().ok_or("no screen")?.work_area;
            DESKTOP.change_window(window, WindowChange::Move { x: main.left + 120, y: main.top + 90 }).map_err(text)?;
            expect(ErrorKind::Invalid, DESKTOP.change_window(window, WindowChange::Move { x: 90_000, y: 0 }))
        });
        check("window: maximize, restore, minimize, back to the front", || {
            let before = find(window)?.bounds;
            DESKTOP.change_window(window, WindowChange::Maximize).map_err(text)?;
            wait_for(SHORT, || find(window).ok().filter(|w| w.bounds.width() > before.width())).ok_or("it did not get bigger")?;
            DESKTOP.change_window(window, WindowChange::Restore).map_err(text)?;
            wait_for(SHORT, || find(window).ok().filter(|w| w.bounds == before)).ok_or("it did not get its size back")?;
            DESKTOP.change_window(window, WindowChange::Minimize).map_err(text)?;
            let small = find(window)?;
            ensure(small.minimized, "it is not listed as minimized")?;
            ensure(small.app.to_lowercase().contains("calc"), format!("while minimized it is listed as {}", small.app))?;
            expect(ErrorKind::Unsupported, DESKTOP.capture_window(window))?;
            DESKTOP.focus_window(window).map_err(text)?;
            ensure(!find(window)?.minimized, "it is still minimized")?;
            good("")
        });
        // The window slides back into place first.
        std::thread::sleep(Duration::from_millis(400));
        check("screen: the window at its own center", || {
            let center = find(window)?.bounds.center();
            ensure(DESKTOP.window_at(center).map_err(text)? == Some(window), "something else is there")?;
            good("")
        });
        check("input: keys with and without shift (12+3)", || {
            for key in [Key::Escape, Key::Char('1'), Key::Char('2'), Key::Char('+'), Key::Char('3'), Key::Enter] {
                tap(window, &[key])?;
                std::thread::sleep(Duration::from_millis(60));
            }
            copy_expecting(window, "15")
        });
        check("input: left button drags the title bar", || {
            let before = find(window)?.bounds;
            let from = title_bar(window)?;
            hold(window, from, MouseButton::Left)?;
            let moved = (1..=8).try_for_each(|step| {
                go();
                std::thread::sleep(Duration::from_millis(12));
                DESKTOP.move_pointer(Point { x: from.x + step * 10, y: from.y + step * 5 }).map_err(text)
            });
            DESKTOP.mouse(MouseButton::Left, Press::Up).map_err(text)?;
            moved?;
            std::thread::sleep(Duration::from_millis(150));
            let after = find(window)?.bounds;
            let (x, y) = (after.left - before.left, after.top - before.top);
            ensure((x - 80).abs() <= 3 && (y - 40).abs() <= 3, format!("moved by {x},{y} instead of 80,40"))?;
            good("")
        });
        check("input: right button opens the title bar menu, escape closes it", || {
            let at = title_bar(window)?;
            hold(window, at, MouseButton::Right)?;
            DESKTOP.mouse(MouseButton::Right, Press::Up).map_err(text)?;
            let inside = Point { x: at.x + 20, y: at.y + 20 };
            let menu = wait_for(Duration::from_secs(1), || DESKTOP.window_at(inside).ok().flatten().filter(|found| *found != window));
            go();
            for press in [Press::Down, Press::Up] {
                DESKTOP.key(Key::Escape, press).map_err(text)?;
            }
            ensure(menu.is_some(), "no menu appeared")?;
            let closed = wait_for(Duration::from_secs(1), || (DESKTOP.window_at(inside).ok().flatten() == Some(window)).then_some(()));
            ensure(closed.is_some(), "the menu stayed open")?;
            good("")
        });
    }

    fn typing(notepad: &Notepad) {
        let window = notepad.window;
        let ready = check("input: Notepad is in front with our file", || {
            DESKTOP.focus_window(window).map_err(text)?;
            std::thread::sleep(Duration::from_millis(400));
            ours(notepad)
        });
        if ready {
            check("input: plain, accented, Chinese and emoji characters", || {
                ours(notepad)?;
                for character in TYPED.chars() {
                    ready_for_keys(window)?;
                    DESKTOP.character(character).map_err(text)?;
                    std::thread::sleep(Duration::from_millis(15));
                }
                expect(ErrorKind::Invalid, DESKTOP.character('\n'))?;
                saved(notepad, TYPED)
            });
            check("input: home, end and shift reach the text, not the number pad", || {
                tap(window, &[Key::Control, Key::Home])?;
                tap(window, &[Key::Shift, Key::End])?;
                copy_expecting(window, TYPED)
            });
            check("input: signs as single keys", || {
                tap(window, &[Key::Control, Key::End])?;
                tap(window, &[Key::Enter])?;
                for key in [Key::Char('Q'), Key::Char('?'), Key::Char('+'), Key::Char('7'), Key::Char('-')] {
                    tap(window, &[key])?;
                    std::thread::sleep(Duration::from_millis(20));
                }
                saved(notepad, &format!("{TYPED}\nq?+7-"))
            });
            check("input: paste and wheel", || {
                let lines = (1..=300).map(|line| format!("line {line} of three hundred")).collect::<Vec<_>>().join("\n");
                DESKTOP.set_clipboard_text(&lines).map_err(text)?;
                tap(window, &[Key::Control, Key::Char('a')])?;
                tap(window, &[Key::Control, Key::Char('v')])?;
                saved(notepad, &lines)?;
                tap(window, &[Key::Control, Key::Home])?;
                std::thread::sleep(Duration::from_millis(300));
                let bounds = find(window)?.bounds;
                aim(window, bounds.center())?;
                let top = DESKTOP.capture(bounds).map_err(text)?;
                DESKTOP.wheel(-6, 0).map_err(text)?;
                std::thread::sleep(Duration::from_millis(500));
                let lower = DESKTOP.capture(bounds).map_err(text)?;
                // A blinking caret alone changes far less.
                ensure(difference(&top, &lower) > 2000, "nothing scrolled")?;
                aim(window, bounds.center())?;
                DESKTOP.wheel(9, 0).map_err(text)?;
                std::thread::sleep(Duration::from_millis(500));
                let again = DESKTOP.capture(bounds).map_err(text)?;
                ensure(difference(&top, &again) < difference(&top, &lower) / 2, "scrolling up did not go back")?;
                good("")
            });
            check("window: close Notepad", || {
                DESKTOP.focus_window(window).map_err(text)?;
                ours(notepad)?;
                // Closes only our tab, and with it the window when that was the only one.
                tap(window, &[Key::Control, Key::Char('w')])?;
                if wait_for(Duration::from_millis(1500), || gone(window)).is_none() {
                    // What is left is empty, or was brought back by Notepad itself and is kept for its next start.
                    DESKTOP.change_window(window, WindowChange::Close).map_err(text)?;
                }
                wait_for(Duration::from_secs(3), || gone(window)).ok_or("it is still open. Please close it by hand")?;
                good("")
            });
        } else {
            close("window: close Notepad", window);
        }
        let _ = std::fs::remove_file(&notepad.file);
    }

    fn console() {
        check("app: a console program gets a window", || {
            let name = format!("zerzura console {}", std::process::id());
            let before = DESKTOP.windows().map_err(text)?;
            let command = format!("title {name} & ping -n 3 127.0.0.1 >nul");
            launch("cmd", &["/d".into(), "/c".into(), command]).map_err(text)?;
            let window = new_window(&before, Duration::from_secs(4), |w| w.title.contains(&name)).ok_or("no window appeared")?;
            wait_for(Duration::from_secs(5), || gone(window.id)).ok_or("the window did not close by itself")?;
            good(window.app)
        });
    }

    fn close(name: &str, window: WindowId) {
        check(name, || {
            go();
            DESKTOP.change_window(window, WindowChange::Close).map_err(text)?;
            wait_for(Duration::from_secs(4), || gone(window)).ok_or("it is still open. Please close it by hand")?;
            good("")
        });
    }

    // Small helpers.

    fn good(detail: impl Into<String>) -> Outcome {
        Ok(detail.into())
    }

    fn text(error: Error) -> String {
        error.to_string()
    }

    fn ensure(right: bool, problem: impl Into<String>) -> Outcome<()> {
        if right { Ok(()) } else { Err(problem.into()) }
    }

    fn expect<T>(kind: ErrorKind, result: zerzura_core::Result<T>) -> Outcome {
        match result {
            Err(error) if error.kind == kind => good(""),
            Err(error) => Err(format!("refused as {error}")),
            Ok(_) => Err(format!("it was not refused as {}", kind.code())),
        }
    }

    fn launch(app: &str, args: &[String]) -> zerzura_core::Result<Option<u32>> {
        go();
        DESKTOP.launch(&Launch { app: app.into(), args: args.to_vec(), cwd: None })
    }

    fn known(windows: &[Window], window: &Window) -> bool {
        windows.iter().any(|old| old.id == window.id)
    }

    fn find(window: WindowId) -> Outcome<Window> {
        DESKTOP.windows().map_err(text)?.into_iter().find(|w| w.id == window).ok_or_else(|| "the window is not in the list".into())
    }

    fn gone(window: WindowId) -> Option<()> {
        DESKTOP.windows().ok().filter(|windows| windows.iter().all(|w| w.id != window)).map(|_| ())
    }

    fn wait_for<T>(limit: Duration, mut look: impl FnMut() -> Option<T>) -> Option<T> {
        let started = Instant::now();
        loop {
            go();
            if let Some(found) = look() {
                return Some(found);
            }
            if started.elapsed() > limit {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn new_window(before: &[Window], limit: Duration, fits: impl Fn(&Window) -> bool) -> Option<Window> {
        wait_for(limit, || DESKTOP.windows().ok()?.into_iter().find(|w| !known(before, w) && fits(w)))
    }

    fn has_content(image: &Image) -> bool {
        image.bgrx.as_chunks::<4>().0.iter().any(|pixel| pixel[..3] != [0, 0, 0])
    }

    fn difference(a: &Image, b: &Image) -> usize {
        a.bgrx.as_chunks::<4>().0.iter().zip(b.bgrx.as_chunks::<4>().0).filter(|(a, b)| a[..3] != b[..3]).count()
    }

    fn ready_for_keys(window: WindowId) -> Outcome<()> {
        go();
        ensure(DESKTOP.foreground().map_err(text)? == Some(window), "another window came to the front, so nothing more was typed")
    }

    /// Whether what is typed ends up in our own file and not in another tab.
    fn ours(notepad: &Notepad) -> Outcome {
        ready_for_keys(notepad.window)?;
        ensure(find(notepad.window)?.title.contains(&notepad.name), "our file is not the active tab, so nothing was typed")?;
        good("")
    }

    /// Presses keys together, and lets go of all of them whatever happens.
    fn tap(window: WindowId, keys: &[Key]) -> Outcome<()> {
        ready_for_keys(window)?;
        let mut result = Ok(());
        let mut down = Vec::new();
        for key in keys {
            result = DESKTOP.key(*key, Press::Down).map_err(text);
            if result.is_err() {
                break;
            }
            down.push(*key);
        }
        for key in down.into_iter().rev() {
            result = result.and(DESKTOP.key(key, Press::Up).map_err(text));
        }
        result
    }

    fn copy_expecting(window: WindowId, expected: &str) -> Outcome {
        DESKTOP.clear_clipboard().map_err(text)?;
        std::thread::sleep(Duration::from_millis(100));
        tap(window, &[Key::Control, Key::Char('c')])?;
        let got = wait_for(Duration::from_secs(2), || DESKTOP.clipboard_text().ok().flatten());
        ensure(got.as_deref().map(str::trim) == Some(expected), format!("copied {got:?}"))?;
        good("")
    }

    fn saved(notepad: &Notepad, expected: &str) -> Outcome {
        std::thread::sleep(Duration::from_millis(150));
        ours(notepad)?;
        tap(notepad.window, &[Key::Control, Key::Char('s')])?;
        let read = || {
            std::fs::read_to_string(&notepad.file)
                .unwrap_or_default()
                .trim_start_matches('\u{feff}')
                .replace("\r\n", "\n")
                .replace('\r', "\n")
        };
        let right = wait_for(Duration::from_secs(2), || (read() == expected).then_some(()));
        let start: String = read().chars().take(120).collect();
        ensure(right.is_some(), format!("the saved file starts with {start:?}"))?;
        good("")
    }

    fn title_bar(window: WindowId) -> Outcome<Point> {
        let bounds = find(window)?.bounds;
        let scale = DESKTOP.displays().map_err(text)?.iter().find(|d| d.bounds.contains(bounds.center())).map_or(100, |d| d.scale as i32);
        Ok(Point { x: bounds.center().x, y: bounds.top + 14 * scale / 100 })
    }

    fn aim(window: WindowId, at: Point) -> Outcome<()> {
        go();
        ready_for_keys(window)?;
        DESKTOP.move_pointer(at).map_err(text)?;
        ensure(DESKTOP.window_at(at).map_err(text)? == Some(window), "something else is at that place, so nothing was clicked")
    }

    fn hold(window: WindowId, at: Point, button: MouseButton) -> Outcome<()> {
        aim(window, at)?;
        std::thread::sleep(Duration::from_millis(30));
        DESKTOP.mouse(button, Press::Down).map_err(text)
    }

    // The report, the time limit and the stop keys.

    fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
        mutex.lock().unwrap_or_else(|broken| broken.into_inner())
    }

    fn say(line: &str) {
        println!("{line}");
        let _ = writeln!(lock(&REPORT), "{line}");
    }

    fn check(name: &str, run: impl FnOnce() -> Outcome) -> bool {
        go();
        let started = Instant::now();
        let outcome = run();
        let time = started.elapsed().as_secs_f64() * 1000.0;
        let (word, detail) = match &outcome {
            Ok(detail) => ("PASS", detail),
            Err(problem) => ("FAIL", problem),
        };
        say(format!("{word}  {name}  [{time:.0} ms]  {detail}").trim_end());
        outcome.is_ok()
    }

    /// Before anything that reaches the desktop. Once stopped, the main thread never gets past this.
    fn go() {
        while STOPPING.load(Ordering::SeqCst) {
            std::thread::park();
        }
    }

    fn watch(path: &std::path::Path) {
        loop {
            std::thread::sleep(Duration::from_millis(5));
            let stop = [VK_CONTROL, VK_MENU, VK_F12].iter().all(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0);
            let late = STARTED.elapsed() > LIMIT;
            if !stop && !late {
                continue;
            }
            STOPPING.store(true, Ordering::SeqCst);
            for key in [Key::Control, Key::Shift, Key::Alt] {
                let _ = DESKTOP.key(key, Press::Up);
            }
            for button in [MouseButton::Left, MouseButton::Right] {
                let _ = DESKTOP.mouse(button, Press::Up);
            }
            give_clipboard_back();
            say("Windows opened by this check may still be open. Their numbers are above.");
            finish(path, if stop { "STOPPED by the user" } else { "STOPPED: out of time" }, 9);
        }
    }

    fn finish(path: &std::path::Path, how: &str, code: i32) -> ! {
        let failed = lock(&REPORT).lines().filter(|line| line.starts_with("FAIL")).count();
        let passed = lock(&REPORT).lines().filter(|line| line.starts_with("PASS")).count();
        say(&format!("{how}: {passed} passed, {failed} failed, {:.1} s", STARTED.elapsed().as_secs_f64()));
        if let Err(error) = std::fs::write(path, lock(&REPORT).as_bytes()) {
            eprintln!("The result was not saved: {error}");
        }
        std::process::exit(if code == 0 && failed > 0 { 1 } else { code });
    }

    // The user's clipboard, whatever is on it.

    struct Saved(Vec<(u32, Vec<u8>)>);

    impl Saved {
        fn take() -> Option<Self> {
            let mut contents = Vec::new();
            unsafe {
                open_clipboard(None)?;
                let mut format = EnumClipboardFormats(0);
                while format != 0 {
                    if is_plain_memory(format)
                        && let Ok(handle) = GetClipboardData(format)
                    {
                        let memory = HGLOBAL(handle.0);
                        let start = GlobalLock(memory).cast::<u8>();
                        if !start.is_null() && GlobalSize(memory) > 0 {
                            contents.push((format, std::slice::from_raw_parts(start, GlobalSize(memory)).to_vec()));
                            let _ = GlobalUnlock(memory);
                        }
                    }
                    format = EnumClipboardFormats(format);
                }
                let _ = CloseClipboard();
            }
            Some(Self(contents))
        }

        fn give_back(&self) -> bool {
            unsafe {
                let Ok(owner) = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    w!("STATIC"),
                    None,
                    WINDOW_STYLE(0),
                    0,
                    0,
                    0,
                    0,
                    Some(HWND_MESSAGE),
                    None,
                    None,
                    None,
                ) else {
                    return false;
                };
                let mut done = open_clipboard(Some(owner)).is_some() && EmptyClipboard().is_ok();
                for (format, bytes) in &self.0 {
                    done &= done && put(*format, bytes).is_some();
                }
                let _ = CloseClipboard();
                let _ = DestroyWindow(owner);
                done
            }
        }
    }

    unsafe fn put(format: u32, bytes: &[u8]) -> Option<()> {
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?;
            let start = GlobalLock(memory).cast::<u8>();
            if !start.is_null() {
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), start, bytes.len());
                let _ = GlobalUnlock(memory);
                if SetClipboardData(format, Some(HANDLE(memory.0))).is_ok() {
                    return Some(());
                }
            }
            let _ = GlobalFree(Some(memory));
            None
        }
    }

    unsafe fn open_clipboard(owner: Option<windows::Win32::Foundation::HWND>) -> Option<()> {
        (0..100).find_map(|_| {
            let open = unsafe { OpenClipboard(owner) }.ok();
            if open.is_none() {
                std::thread::sleep(Duration::from_millis(10));
            }
            open
        })
    }

    /// Pictures are also there as plain memory, and Windows makes the other forms from that.
    fn is_plain_memory(format: u32) -> bool {
        let drawing = matches!(format, 2 | 3 | 9 | 14 | 0x80 | 0x82 | 0x83 | 0x8E | 0x200..=0x3FF);
        let mut name = [0u16; 64];
        let length = unsafe { GetClipboardFormatNameW(format, &mut name) }.max(0) as usize;
        // These point back to the program that copied, which no longer owns the clipboard afterwards.
        let live = matches!(String::from_utf16_lossy(&name[..length]).as_str(), "DataObject" | "Ole Private Data");
        !drawing && !live
    }

    fn give_clipboard_back() -> bool {
        lock(&CLIPBOARD).take().is_some_and(|saved| saved.give_back())
    }

    fn clipboard_file() -> Option<String> {
        const FILES: u32 = 15;
        unsafe {
            open_clipboard(None)?;
            let mut path = [0u16; 1024];
            let length = GetClipboardData(FILES).map_or(0, |list| DragQueryFileW(HDROP(list.0), 0, Some(&mut path)));
            let _ = CloseClipboard();
            (length > 0).then(|| String::from_utf16_lossy(&path[..length as usize]))
        }
    }
}
