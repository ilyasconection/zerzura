//! Tries on a real desktop how a person is told from Zerzura: `check_in_use.exe <result file>`, within 30 seconds.
//! It opens a small window of its own and types only there. Leave the mouse and the keyboard alone meanwhile.
//!
//! `check_in_use.exe <result file> watch` writes down for 20 seconds, twice a second, how long ago it saw a person, while
//! Zerzura's own input goes on. Use the mouse for a while and then stop: the time has to start over and then go up.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::path::{Path, PathBuf};
    use std::sync::{Arc, Mutex, mpsc};
    use std::thread::{self, sleep};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{HSTRING, w};
    use zerzura_core::mode::Mode;
    use zerzura_core::platform::{Input, Point};
    use zerzura_core::presence::{Presence, Question, State};
    use zerzura_core::strings::Strings;
    use zerzura_core::{Cancel, ErrorKind};
    use zerzura_windows::remote::InRemote;
    use zerzura_windows::{Desktop, Sign};

    type Outcome<T = String> = Result<T, String>;

    const LIMIT: Duration = Duration::from_secs(29);

    static REPORT: Mutex<String> = Mutex::new(String::new());

    pub fn main() {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let Some(path) = args.first().map(PathBuf::from) else {
            eprintln!("Usage: check_in_use <result file> [watch]");
            std::process::exit(2);
        };
        let result = path.clone();
        thread::spawn(move || {
            sleep(LIMIT);
            say("FAIL  out of time");
            finish(&result);
        });
        let desktop = Desktop::new();
        if args.get(1).is_some_and(|mode| mode == "watch") {
            watch(&desktop);
        } else {
            let front = unsafe { GetForegroundWindow() };
            detection(&desktop);
            keyboard();
            let _ = unsafe { SetForegroundWindow(front) };
        }
        finish(&path);
    }

    fn seen(desktop: &Desktop) -> Outcome<Duration> {
        desktop.person_seen().map_err(|e| e.to_string())?.ok_or_else(|| "Windows does not tell".into())
    }

    /// Away and back, as before every click.
    fn move_a_little(desktop: &Desktop) -> Outcome<()> {
        let at = desktop.pointer().map_err(|e| e.to_string())?;
        for to in [Point { x: at.x ^ 1, ..at }, at] {
            desktop.move_pointer(to).map_err(|e| e.to_string())?;
        }
        Ok(())
    }

    fn detection(desktop: &Desktop) {
        check("our own input is not a person", || {
            let (before, started) = (seen(desktop)?, Instant::now());
            for _ in 0..40 {
                move_a_little(desktop)?;
                sleep(Duration::from_millis(25));
            }
            sleep(Duration::from_millis(200));
            let (now, passed) = (seen(desktop)?, started.elapsed());
            ensure(now + Duration::from_millis(50) >= before + passed, format!("a person was seen {now:?} ago. Was the mouse used?"))?;
            Ok(format!("last seen {:.1} s ago", now.as_secs_f64()))
        });
        check("input of another program counts as a person, such as from a remote desktop program", || {
            move_a_little(desktop)?;
            sleep(Duration::from_millis(250));
            press_as_a_person(VK_F24)?;
            sleep(Duration::from_millis(50));
            let now = seen(desktop)?;
            ensure(now < Duration::from_millis(300), format!("last seen {now:?} ago"))?;
            Ok(format!("{} ms ago", now.as_millis()))
        });
        check("a person is remembered when our own input follows", || {
            let started = Instant::now();
            press_as_a_person(VK_F24)?;
            sleep(Duration::from_millis(150));
            for _ in 0..20 {
                move_a_little(desktop)?;
                sleep(Duration::from_millis(25));
            }
            let (now, passed) = (seen(desktop)?, started.elapsed());
            ensure(now <= passed + Duration::from_millis(50), format!("forgotten: last seen {now:?} ago"))?;
            ensure(now + Duration::from_millis(100) >= passed, format!("our own input counted: last seen {now:?} ago after {passed:?}"))?;
            Ok(format!("{} ms ago after {} ms", now.as_millis(), passed.as_millis()))
        });
        check("asking is quick", || {
            let started = Instant::now();
            for _ in 0..1000 {
                seen(desktop)?;
            }
            let each = started.elapsed() / 1000;
            ensure(each < Duration::from_millis(1), format!("{each:?}"))?;
            Ok(format!("{each:?}"))
        });
    }

    /// The user goes on typing in another window while the question comes up.
    fn keyboard() {
        check("a question leaves the keyboard where it is, and typing with Enter does not answer it", || {
            let sign = Sign::new("en", Mode::Safe, InRemote::Always);
            sign.on_stop(Arc::new(|| {}));
            sign.show(State::Working).map_err(|e| e.to_string())?;
            let (own, field) = window_with_a_field()?;
            let result = type_during_a_question(&sign, own, field);
            let _ = unsafe { PostMessageW(Some(own), WM_CLOSE, WPARAM(0), LPARAM(0)) };
            let _ = sign.show(State::Done);
            result
        });
    }

    fn type_during_a_question(sign: &Sign, own: HWND, field: HWND) -> Outcome {
        // Zerzura itself refuses to touch a window of its own process.
        for _ in 0..20 {
            press_as_a_person(VK_F24)?;
            let _ = unsafe { SetForegroundWindow(own) };
            sleep(Duration::from_millis(50));
            if unsafe { GetForegroundWindow() } == own {
                break;
            }
        }
        let strings = Strings::of("en");
        let question = Question {
            text: strings.may_use_screen(
                Some("Example"),
                Some("enter the invoices"),
                Some(Duration::from_secs(26)),
                Some(Duration::from_secs(60)),
            ),
            choices: vec![strings.allow.into(), strings.wait_for_me.into(), strings.not_now.into()],
            allow_text: true,
            read_aloud: false,
            timeout: Duration::from_secs(8),
        };
        let cancel = Cancel::new();
        let answer = thread::scope(|scope| {
            let waiting = scope.spawn(|| sign.ask(&question, &cancel));
            let mut typed = Ok(());
            // Before, while and after the card comes up.
            for _ in 0..60 {
                for key in [VK_A, VK_SPACE, VK_RETURN] {
                    // Never into a window of the user.
                    typed = ensure(unsafe { GetForegroundWindow() } == own, "the test window lost the keyboard")
                        .and_then(|()| press_as_a_person(key));
                    if typed.is_err() {
                        break;
                    }
                    sleep(Duration::from_millis(15));
                }
                if typed.is_err() || waiting.is_finished() {
                    break;
                }
            }
            sleep(Duration::from_millis(600));
            if typed.is_ok() && unsafe { GetForegroundWindow() } == own {
                typed = press_as_a_person(VK_RETURN);
                sleep(Duration::from_millis(100));
            }
            let is_open = !waiting.is_finished();
            cancel.cancel();
            let answer = waiting.join().map_err(|_| "asking broke off".to_owned())?;
            typed.and_then(|()| ensure(is_open, format!("it was answered: {answer:?}"))).map(|()| answer)
        })?;
        ensure(answer.as_ref().is_err_and(|e| e.kind == ErrorKind::Stopped), format!("{answer:?}"))?;
        let length = unsafe { SendMessageW(field, WM_GETTEXTLENGTH, None, None) }.0;
        ensure(length >= 60, format!("only {length} letters arrived where they were typed"))?;
        Ok(format!("{length} letters arrived where they were typed"))
    }

    /// On a thread of its own, like the window of another program. The field has the keyboard whenever the window has it.
    fn window_with_a_field() -> Outcome<(HWND, HWND)> {
        unsafe extern "system" fn procedure(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            match message {
                WM_SETFOCUS => {
                    let _ = unsafe { GetWindow(window, GW_CHILD).and_then(|field| SetFocus(Some(field))) };
                    return LRESULT(0);
                }
                WM_DESTROY => unsafe { PostQuitMessage(0) },
                _ => {}
            }
            unsafe { DefWindowProcW(window, message, w, l) }
        }
        let (tell, told) = mpsc::channel();
        thread::spawn(move || unsafe {
            let class = w!("ZerzuraCheckInUse");
            let instance = GetModuleHandleW(None).map(HINSTANCE::from).unwrap_or_default();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(procedure), hInstance: instance, lpszClassName: class, ..Default::default() });
            let make = |class, title: &str, style, parent, (width, height)| {
                let look = WINDOW_EX_STYLE(0);
                CreateWindowExW(look, class, &HSTRING::from(title), style, 80, 80, width, height, parent, None, Some(instance), None)
            };
            let made = make(class, "Zerzura check", WS_OVERLAPPEDWINDOW | WS_VISIBLE, None, (460, 260)).and_then(|window| {
                let style = WS_CHILD | WS_VISIBLE | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL) as u32);
                let field = make(w!("EDIT"), "", style, Some(window), (300, 100))?;
                let _ = MoveWindow(field, 0, 0, 440, 220, true);
                let _ = SetFocus(Some(field));
                Ok((window.0 as isize, field.0 as isize))
            });
            let is_made = made.is_ok();
            let _ = tell.send(made.map_err(|e| e.to_string()));
            let mut message = MSG::default();
            while is_made && GetMessageW(&mut message, None, 0, 0).0 > 0 {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        });
        let (window, field) = told.recv_timeout(Duration::from_secs(2)).map_err(|_| "the test window did not open")??;
        Ok((HWND(window as *mut _), HWND(field as *mut _)))
    }

    /// Without the mark of Zerzura and without its count of what it sent.
    fn press_as_a_person(key: VIRTUAL_KEY) -> Outcome<()> {
        let event = |flags| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 { ki: KEYBDINPUT { wVk: key, dwFlags: flags, ..Default::default() } },
        };
        let events = [event(KEYBD_EVENT_FLAGS(0)), event(KEYEVENTF_KEYUP)];
        let sent = unsafe { SendInput(&events, size_of::<INPUT>() as i32) } as usize;
        ensure(sent == events.len(), "Windows did not take the input")
    }

    fn watch(desktop: &Desktop) {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(20) {
            let _ = move_a_little(desktop);
            sleep(Duration::from_millis(500));
            let ago = seen(desktop).map_or_else(|problem| problem, |ago| format!("{:.1} s ago", ago.as_secs_f64()));
            say(&format!("after {:4.1} s: a person was here {ago}", started.elapsed().as_secs_f64()));
        }
    }

    fn ensure(right: bool, problem: impl Into<String>) -> Outcome<()> {
        if right { Ok(()) } else { Err(problem.into()) }
    }

    fn say(line: &str) {
        println!("{line}");
        if let Ok(mut report) = REPORT.lock() {
            *report += &format!("{line}\n");
        }
    }

    fn check(name: &str, run: impl FnOnce() -> Outcome) {
        match run() {
            Ok(detail) => say(&format!("PASS  {name}: {detail}")),
            Err(problem) => say(&format!("FAIL  {name}: {problem}")),
        }
    }

    fn finish(path: &Path) -> ! {
        let report = REPORT.lock().map(|report| report.clone()).unwrap_or_default();
        if let Err(error) = std::fs::write(path, &report) {
            eprintln!("The result was not saved: {error}");
        }
        std::process::exit(i32::from(report.contains("FAIL")));
    }
}
