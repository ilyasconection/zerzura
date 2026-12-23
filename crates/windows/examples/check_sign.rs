//! Tries the stop button and the questions on a real desktop: `check_sign.exe <result file>`, within 40 seconds.
//! It moves the mouse and clicks and types only in Zerzura's own windows.
//!
//! `check_sign.exe <result file> remote` writes down what gives a visitor on a remote desktop program away.
//! `check_sign.exe <result file> hold` leaves the button and then a question on the screen for 25 seconds, to try screenshot tools.
//! `check_sign.exe <result file> look` saves pictures of every state next to the result file.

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
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, LazyLock, Mutex, OnceLock};
    use std::thread::{self, sleep};
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::*;
    use windows::Win32::Graphics::Dwm::{DWMWA_CLOAK, DWMWA_CLOAKED, DwmGetWindowAttribute, DwmSetWindowAttribute};
    use windows::Win32::Graphics::Gdi::*;
    use windows::Win32::NetworkManagement::IpHelper::*;
    use windows::Win32::Networking::WinSock::AF_INET;
    use windows::Win32::System::Diagnostics::ToolHelp::*;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW};
    use windows::Win32::System::Threading::{GetCurrentProcess, GetProcessTimes};
    use windows::Win32::UI::Controls::{TTM_GETTEXTW, TTTOOLINFOW};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use windows::Win32::UI::WindowsAndMessaging::*;
    use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR, w};
    use zerzura_core::mode::Mode;
    use zerzura_core::platform::{Point, Rect, Screen};
    use zerzura_core::presence::{Answer, Presence, Question, State};
    use zerzura_core::style::{CARD_GAP, CARD_WIDTH, DARK, LIGHT, SIGN_MARGIN, SIGN_SIZE};
    use zerzura_core::{Cancel, ErrorKind};
    use zerzura_windows::remote::{self, InRemote};
    use zerzura_windows::{Desktop, Sign};

    type Outcome<T = String> = Result<T, String>;

    const LIMIT: Duration = Duration::from_secs(39);
    /// What Zerzura marks its own input with. The same number is in `input.rs`.
    const OURS: usize = 0x5A5A_5552;
    /// As from the user, or from another program such as AnyDesk.
    const THEIRS: usize = 0;
    const OCHRE: [u8; 3] = [226, 162, 51];
    const RUST: [u8; 3] = [180, 88, 58];
    const RED: [u8; 3] = [200, 40, 40];

    static STARTED: LazyLock<Mutex<Instant>> = LazyLock::new(|| Mutex::new(Instant::now()));
    static DESKTOP: LazyLock<Desktop> = LazyLock::new(Desktop::new);
    static REPORT: Mutex<String> = Mutex::new(String::new());
    static STOPS: AtomicU32 = AtomicU32::new(0);

    pub fn main() {
        let args: Vec<_> = std::env::args_os().skip(1).collect();
        let Some(path) = args.first().map(PathBuf::from) else {
            eprintln!("Usage: check_sign <result file> [remote | hold | look]");
            std::process::exit(2);
        };
        LazyLock::force(&DESKTOP);
        let mode = args.get(1).and_then(|mode| mode.to_str()).unwrap_or("all").to_owned();
        if mode != "remote" {
            wait_for_the_corner();
        }
        *STARTED.lock().unwrap() = Instant::now();
        let result = path.clone();
        thread::spawn(move || {
            while elapsed() < LIMIT {
                sleep(Duration::from_millis(50));
            }
            finish(&result, "out of time", 9);
        });
        let front = unsafe { GetForegroundWindow() };
        let mut pointer = POINT::default();
        let _ = unsafe { GetCursorPos(&mut pointer) };
        let done = catch_unwind(AssertUnwindSafe(|| match mode.as_str() {
            "remote" => visitors(),
            "hold" => hold(),
            "look" => look(&path),
            _ => all(),
        }));
        if done.is_err() {
            say("FAIL  the check itself broke off");
        }
        unsafe {
            let _ = SetCursorPos(pointer.x, pointer.y);
            if GetForegroundWindow() != front {
                let _ = SetForegroundWindow(front);
            }
        }
        finish(&path, "finished", 0);
    }

    fn all() {
        let windows = places_of_other_windows();
        let front = unsafe { GetForegroundWindow() };
        say(&format!("In front at the start: {}", class_of(front)));
        states();
        pressing();
        hiding();
        starting_again();
        pictures();
        questions();
        intruders();
        windows_that_go_away();
        check("other windows are where they were, and the same one is in front", || {
            let now = unsafe { GetForegroundWindow() };
            ensure(now == front, format!("now a window of the kind {} is in front", class_of(now)))?;
            ensure(places_of_other_windows() == windows, "a window moved, opened or closed")?;
            good(format!("{} windows", windows.len()))
        });
    }

    fn sign(language: &str, mode: Mode, in_remote: InRemote) -> Sign {
        let sign = Sign::new(language, mode, in_remote);
        sign.on_stop(Arc::new(|| {
            STOPS.fetch_add(1, Ordering::SeqCst);
        }));
        sign
    }

    fn states() {
        let sign = sign("en", Mode::Safe, InRemote::Never);
        let front = unsafe { GetForegroundWindow() };
        check("sign: not visible before it is shown", || ensure(!sign.is_visible(), "it says it is").and(good("")));
        for state in [State::Working, State::Holding, State::Waiting] {
            check(&format!("sign: {state:?}"), || {
                let started = Instant::now();
                sign.show(state).map_err(|e| e.to_string())?;
                let shown = started.elapsed().as_millis();
                ensure(sign.is_visible(), "not visible after it was shown")?;
                let before = processor_time();
                let measured = Instant::now();
                sleep(Duration::from_millis(2000));
                let used = (processor_time() - before).as_secs_f64() / measured.elapsed().as_secs_f64() * 100.0;
                ensure(sign.is_visible(), "not visible anymore after two seconds")?;
                ensure(unsafe { GetForegroundWindow() } == front, "it took the keyboard")?;
                // Windows counts in steps of 16 ms, which is 0.8% of two seconds.
                ensure(used <= 1.6, format!("it uses {used:.1}% of one processor core"))?;
                good(format!("shown in {shown} ms, {used:.1}% of one processor core"))
            });
        }
        check("sign: Windows leaves it out of screenshots", || {
            ensure(sign.moving_area().is_none(), "this Windows cannot, so it has to be painted over").and(good(""))
        });
        check("sign: in its corner", || {
            let (expected, found) = (corner()?, disc_rect()?);
            ensure(found == expected, format!("at {found:?} instead of {expected:?}"))?;
            good(format!("{found:?}"))
        });
        check("sign: asking whether it is visible is quick", || {
            let started = Instant::now();
            let seen = (0..200).filter(|_| sign.is_visible()).count();
            let each = started.elapsed().as_secs_f64() * 1000.0 / 200.0;
            ensure(seen == 200, format!("only {seen} of 200 times"))?;
            ensure(each < 5.0, format!("{each:.2} ms each"))?;
            good(format!("{each:.3} ms each"))
        });
        check("sign: Done stays a moment, does not count as visible, and goes away", || {
            sign.show(State::Done).map_err(|e| e.to_string())?;
            ensure(!sign.is_visible(), "it still counts as a stop button")?;
            sleep(Duration::from_millis(1000));
            ensure(shown(disc()), "the check mark was gone at once")?;
            ensure(until(Duration::from_millis(2500), || !shown(disc())), "the check mark did not go away")?;
            ensure(sign.shortcut().is_none(), "it kept its shortcut")?;
            good("")
        });
        check("sign: comes back", || {
            sign.show(State::Working).map_err(|e| e.to_string())?;
            ensure(sign.is_visible(), "not visible").and(good(""))
        });
    }

    fn pressing() {
        let sign = sign("id", Mode::Safe, InRemote::Always);
        if !check("stop: shown for pressing", || sign.show(State::Working).map_err(|e| e.to_string()).and(good(""))) {
            return;
        }
        check("stop: with its shortcut", || {
            let keys = sign.shortcut().ok_or("other programs own both shortcuts")?;
            press_shortcut(&sign)?;
            good(keys)
        });
        check("stop: a click that Zerzura made itself does nothing", || {
            let (before, middle) = (STOPS.load(Ordering::SeqCst), disc_rect()?.center());
            click(middle, OURS)?;
            sleep(Duration::from_millis(300));
            ensure(STOPS.load(Ordering::SeqCst) == before, "it pressed stop").and(good(""))
        });
        check("stop: a click from elsewhere", || {
            let (before, middle) = (STOPS.load(Ordering::SeqCst), disc_rect()?.center());
            click(middle, THEIRS)?;
            ensure(until(Duration::from_millis(500), || STOPS.load(Ordering::SeqCst) == before + 1), "nothing happened")?;
            good("")
        });
        check("stop: with its shortcut while Shift or the Windows key is held", || {
            press_shortcut_with(&sign, &[VK_SHIFT]).map_err(|e| format!("Shift: {e}"))?;
            press_shortcut_with(&sign, &[VK_LWIN]).map_err(|e| format!("Windows key: {e}"))?;
            press_shortcut_with(&sign, &[VK_SHIFT, VK_LWIN]).map_err(|e| format!("both: {e}"))?;
            good("")
        });
        check("stop: with the other mouse buttons", || {
            let middle = disc_rect()?.center();
            for (name, down, up) in
                [("right", MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP), ("middle", MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP)]
            {
                let before = STOPS.load(Ordering::SeqCst);
                click_with(middle, THEIRS, down, up)?;
                ensure(
                    until(Duration::from_millis(500), || STOPS.load(Ordering::SeqCst) == before + 1),
                    format!("nothing happened: {name}"),
                )?;
            }
            good("")
        });
        check("stop: red under the pointer, clicks beside it go through", || {
            let disc = disc_rect()?;
            let spot = Point { x: disc.center().x, y: disc.top + disc.height() / 6 };
            let red = until(Duration::from_millis(500), || color_at(spot, true) == Some(RED));
            let _ = unsafe { SetCursorPos(disc.left - 200, disc.top - 200) };
            ensure(red, format!("the color is {:?}", color_at(spot, true)))?;
            let beside = Point { x: disc.right + 2, y: disc.center().y };
            ensure(!is_ours(beside), "the ring takes clicks")?;
            good("")
        });
    }

    fn hiding() {
        let sign = sign("en", Mode::Safe, InRemote::Never);
        check("sign: gets back on top as soon as it is asked whether it is visible", || {
            sign.show(State::Holding).map_err(|e| e.to_string())?;
            let disc = disc_rect()?;
            let look = WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            // A window of another thread counts as one of another program.
            let cover = unsafe {
                let instance = GetModuleHandleW(None).map_err(|e| e.to_string())?;
                let (x, y, size) = (disc.left - 10, disc.top - 10, disc.width() + 20);
                // Without SS_NOTIFY it would let clicks through.
                let style = WS_POPUP | WS_VISIBLE | WINDOW_STYLE(0x100);
                CreateWindowExW(look, w!("STATIC"), PCWSTR::null(), style, x, y, size, size, None, None, Some(instance.into()), None)
            }
            .map_err(|e| e.to_string())?;
            let started = Instant::now();
            let visible = sign.is_visible();
            let (time, on_top, at) = (started.elapsed(), top_at(disc.center()) == self::disc(), disc_rect());
            let _ = unsafe { DestroyWindow(cover) };
            ensure(visible, "it only said that it is covered")?;
            ensure(on_top, "it said it was visible below another window")?;
            ensure(at? == disc, "it moved, though it could get on top")?;
            good(format!("{} ms", time.as_millis()))
        });
        check("sign: does not count as visible when something hides it", || {
            let disc = disc().ok_or("there is no stop button")?;
            let hide = |hidden: bool| {
                let hidden = BOOL::from(hidden);
                unsafe { DwmSetWindowAttribute(disc, DWMWA_CLOAK, (&raw const hidden).cast(), size_of::<BOOL>() as u32) }
            };
            hide(true).map_err(|e| format!("this Windows cannot try it: {e}"))?;
            let mut hidden = 0u32;
            let asked = unsafe { DwmGetWindowAttribute(disc, DWMWA_CLOAKED, (&raw mut hidden).cast(), size_of::<u32>() as u32) };
            ensure(asked.is_ok() && hidden != 0, format!("this Windows cannot try it: {asked:?}, {hidden}"))?;
            let seen = sign.is_visible();
            let _ = hide(false);
            ensure(!seen, "it said yes")?;
            ensure(sign.is_visible(), "it did not come back").and(good(""))
        });
    }

    fn starting_again() {
        let sign = sign("en", Mode::Safe, InRemote::Never);
        let slow = Arc::new(AtomicBool::new(false));
        let waits = slow.clone();
        sign.on_stop(Arc::new(move || {
            STOPS.fetch_add(1, Ordering::SeqCst);
            if waits.swap(false, Ordering::SeqCst) {
                sleep(Duration::from_millis(3500));
            }
        }));
        check("restart: after its thread ended, the shortcut works and the hint names it", || {
            sign.show(State::Working).map_err(|e| e.to_string())?;
            let former = disc().ok_or("there is no stop button")?;
            unsafe { PostThreadMessageW(GetWindowThreadProcessId(former, None), WM_QUIT, WPARAM(0), LPARAM(0)) }
                .map_err(|e| e.to_string())?;
            ensure(until(Duration::from_secs(1), || disc().is_none()), "its thread did not end")?;
            ensure(!sign.is_visible(), "it says that it is visible")?;
            ensure(sign.shortcut().is_none(), "it says that it has a shortcut")?;
            sign.show(State::Holding).map_err(|e| e.to_string())?;
            press_shortcut(&sign)?;
            hint_names(&sign)
        });
        check("restart: while its thread is stuck, a new one takes over, and a question can still be cancelled", || {
            let stuck = disc().ok_or("there is no stop button")?;
            slow.store(true, Ordering::SeqCst);
            click(disc_rect()?.center(), THEIRS)?;
            ensure(until(Duration::from_millis(500), || !slow.load(Ordering::SeqCst)), "it did not get stuck")?;
            let cancel = Cancel::new();
            let (shown, took, late) = thread::scope(|scope| {
                let asked = scope.spawn(|| {
                    sleep(Duration::from_millis(100));
                    let _ = sign.ask(&question(SHORT, true, 5.0), &cancel);
                    Instant::now()
                });
                let cancelled = scope.spawn(|| {
                    sleep(Duration::from_millis(500));
                    cancel.cancel();
                    Instant::now()
                });
                let started = Instant::now();
                let shown = sign.show(State::Working);
                let took = started.elapsed();
                let (asked, cancelled) = (asked.join(), cancelled.join());
                (shown, took, asked.and_then(|asked| cancelled.map(|cancelled| asked.saturating_duration_since(cancelled))))
            });
            shown.map_err(|e| e.to_string())?;
            let late = late.map_err(|_| "asking broke off")?;
            ensure(took < Duration::from_secs(5), format!("it took {} ms", took.as_millis()))?;
            ensure(late < Duration::from_millis(300), format!("the question ended {} ms after it was cancelled", late.as_millis()))?;
            press_shortcut(&sign)?;
            hint_names(&sign)?;
            let keys = sign.shortcut().unwrap_or_default();
            let gone = until(Duration::from_secs(4), || !unsafe { IsWindow(Some(stuck)) }.as_bool());
            ensure(gone, "the stuck one stayed")?;
            ensure(sign.is_visible() && sign.shortcut() == Some(keys), "the stuck one took something away when it went on")?;
            press_shortcut(&sign)?;
            good(format!("{keys}, shown after {} ms", took.as_millis()))
        });
    }

    /// The hint under the pointer has the keys that work.
    fn hint_names(sign: &Sign) -> Outcome {
        let disc = disc().ok_or("there is no stop button")?;
        let keys = sign.shortcut().ok_or("it has no shortcut")?;
        let tip = top_windows().into_iter().find(|window| {
            class_of(*window) == "tooltips_class32" && unsafe { GetWindow(*window, GW_OWNER) }.is_ok_and(|owner| owner == disc)
        });
        let mut text = [0u16; 256];
        let tool = TTTOOLINFOW {
            cbSize: std::mem::offset_of!(TTTOOLINFOW, lpReserved) as u32,
            hwnd: disc,
            uId: disc.0 as usize,
            lpszText: PWSTR(text.as_mut_ptr()),
            ..Default::default()
        };
        let tip = tip.ok_or("there is no hint")?;
        unsafe { SendMessageW(tip, TTM_GETTEXTW, Some(WPARAM(text.len())), Some(LPARAM(&raw const tool as isize))) };
        let end = text.iter().position(|unit| *unit == 0).unwrap_or(0);
        let text = String::from_utf16_lossy(&text[..end]);
        ensure(text.contains(keys), format!("the hint is \"{text}\", the shortcut is {keys}"))?;
        good(text)
    }

    fn pictures() {
        // Under the pointer the button is red.
        let _ = corner().map(|corner| unsafe { SetCursorPos(corner.left - 200, corner.top - 200) });
        let spot = || disc_rect().map(|disc| Point { x: disc.center().x, y: disc.top + disc.height() / 6 });
        for (in_remote, wanted) in [(InRemote::Never, false), (InRemote::Always, true)] {
            let sign = sign("en", Mode::Safe, in_remote);
            check(&format!("capture: {in_remote:?} gives a picture {} the sign", if wanted { "with" } else { "without" }), || {
                sign.show(State::Waiting).map_err(|e| e.to_string())?;
                sleep(Duration::from_millis(300));
                let layered = color_at(spot()?, true) == Some(OCHRE);
                let plain = color_at(spot()?, false) == Some(OCHRE);
                ensure(wanted || !plain, "Desktop::capture shows it")?;
                ensure(layered == wanted, if wanted { "it is missing" } else { "it is there" })?;
                good(format!("Desktop::capture: {}, with CAPTUREBLT: {}", yes(plain), yes(layered)))
            });
        }
        let sign = sign("en", Mode::Bypass, InRemote::Always);
        check("sign: moves while it works", || {
            sign.show(State::Working).map_err(|e| e.to_string())?;
            sleep(Duration::from_millis(500));
            let area = disc_rect()?;
            let pictures = [0, 1, 2].map(|_| {
                sleep(Duration::from_millis(250));
                picture(area, true)
            });
            ensure(pictures.iter().all(Option::is_some), "no picture")?;
            ensure(pictures[0] != pictures[1] && pictures[1] != pictures[2], "it stands still").and(good(""))
        });
        check("sign: Bypass has its mark", || {
            sign.show(State::Working).map_err(|e| e.to_string())?;
            sleep(Duration::from_millis(1500));
            let disc = disc_rect()?;
            let unit = disc.width() as f32 / SIGN_SIZE;
            let mark = Point { x: disc.center().x + (12.7 * unit) as i32, y: disc.center().y - (9.5 * unit) as i32 };
            ensure(color_at(mark, true) == Some(RUST), format!("the color is {:?}", color_at(mark, true))).and(good(""))
        });
    }

    fn question(text: &str, allow_text: bool, seconds: f32) -> Question {
        let choices = vec!["Budi Santoso, Bekasi".into(), "Budi Santoso, Surabaya".into()];
        Question { text: text.into(), choices, allow_text, read_aloud: false, timeout: Duration::from_secs_f32(seconds) }
    }

    const SHORT: &str = "Ada dua pelanggan bernama Budi Santoso. Yang mana yang dipakai?";

    /// Asks, runs `meanwhile` once the card is there, and gives back the answer with the time from then on.
    fn asking<T>(
        sign: &Sign,
        question: &Question,
        meanwhile: impl FnOnce(HWND, &Cancel) -> Outcome<T>,
    ) -> Outcome<(T, zerzura_core::Result<Answer>, Duration)> {
        let cancel = Cancel::new();
        thread::scope(|scope| {
            let waiting = scope.spawn(|| (sign.ask(question, &cancel), Instant::now()));
            let found = until(Duration::from_secs(3), || card().is_some_and(|card| shown(Some(card))));
            let result = match card().filter(|_| found) {
                Some(card) => meanwhile(card, &cancel),
                None => Err("the card did not appear".into()),
            };
            if result.is_err() {
                cancel.cancel();
            }
            let since = Instant::now();
            let (answer, at) = waiting.join().map_err(|_| "asking broke off".to_string())?;
            let gone = until(Duration::from_secs(1), || card().is_none());
            let result = result?;
            ensure(gone, "the card stayed on the screen")?;
            Ok((result, answer, at.saturating_duration_since(since)))
        })
    }

    fn questions() {
        let sign = sign("id", Mode::Safe, InRemote::Always);
        let front = unsafe { GetForegroundWindow() };
        let same_front = || ensure(unsafe { GetForegroundWindow() } == front, "it took the keyboard");
        if !check("question: stop button for it", || sign.show(State::Waiting).map_err(|e| e.to_string()).and(good(""))) {
            return;
        }
        let windows = places_of_other_windows();
        check("question: in its place, and closes itself when nobody answers", || {
            let (size, answer, _) = asking(&sign, &question(SHORT, true, 1.4), |card, _| {
                let size = in_place(card)?;
                same_front()?;
                ensure(sign.is_visible(), "the stop button is covered")?;
                ensure(places_of_other_windows() == windows, "another window moved")?;
                Ok(size)
            })?;
            ensure(answer == Ok(Answer::TimedOut), format!("{answer:?}"))?;
            good(measured(size))
        });
        check("question: small", || {
            let mut sizes = Vec::new();
            // One line, then two.
            for (text, most) in
                [("Laporan ini dikirim ke siapa?", 145.0), ("Ada dua pelanggan bernama Budi. Yang mana yang dipakai?", 165.0)]
            {
                let (size, ..) = asking(&sign, &question(text, true, 5.0), |card, cancel| {
                    let size = whole(card);
                    cancel.cancel();
                    size
                })?;
                let (width, height) = at_full_scale(size);
                sizes.push(measured(size));
                let right = (width - CARD_WIDTH * text_size()).abs() <= 1.0 && height <= most * text_size();
                ensure(right, format!("{} instead of {CARD_WIDTH} wide and at most {most} high", measured(size)))?;
            }
            good(sizes.join(", then "))
        });
        check("question: 600 characters fit, and it closes at once when cancelled", || {
            let text = "Laporan bulan ini punya tiga versi angka yang berbeda. ".repeat(11);
            let mut long = question(text.get(..600).unwrap_or(&text), true, 20.0);
            long.choices.extend(["Pilihan ketiga yang agak panjang juga".into(), "Tidak".into()]);
            let (size, answer, late) = asking(&sign, &long, |card, cancel| {
                let size = in_place(card)?;
                ensure(sign.is_visible(), "the stop button is covered")?;
                sleep(Duration::from_millis(500));
                cancel.cancel();
                Ok(size)
            })?;
            ensure(answer.as_ref().is_err_and(|e| e.kind == ErrorKind::Stopped), format!("{answer:?}"))?;
            ensure(late < Duration::from_millis(150), format!("it took {} ms", late.as_millis()))?;
            good(format!("{}, answered {} ms after", measured(size), late.as_millis()))
        });
        check("question: a click too early does nothing, a later one answers, without the keyboard", || {
            let ((), answer, _) = asking(&sign, &question(SHORT, true, 6.0), |card, _| {
                let second = child(card, w!("BUTTON"), "Budi Santoso, Surabaya")?.center();
                click(second, THEIRS)?;
                sleep(Duration::from_millis(700));
                ensure(shown(Some(card)), "the early click answered")?;
                click(second, OURS)?;
                sleep(Duration::from_millis(200));
                ensure(shown(Some(card)), "a click that Zerzura made itself answered")?;
                same_front()?;
                click(second, THEIRS)
            })?;
            let expected = Answer::Choice { choice: "Budi Santoso, Surabaya".into(), text: None };
            ensure(answer.as_ref() == Ok(&expected), format!("{answer:?}"))?;
            same_front().and(good(""))
        });
        check("question: a typed answer comes back, and nothing that Zerzura types itself", || {
            let own = window_of_our_own()?;
            click(rect_of(own).unwrap_or_default().center(), THEIRS)?;
            ensure(until(Duration::from_secs(1), || in_front(own)), "the test window did not come to the front")?;
            let asked = asking(&sign, &question(SHORT, true, 8.0), |card, _| {
                let field = child(card, w!("EDIT"), "")?;
                let inside = Point { x: field.left + 5, y: field.center().y };
                sleep(Duration::from_millis(600));
                click(inside, OURS)?;
                sleep(Duration::from_millis(150));
                ensure(in_front(own), "a click that Zerzura made gave it the keyboard")?;
                click(inside, THEIRS)?;
                ensure(until(Duration::from_secs(1), || in_front(card)), "a click on the field did not give it the keyboard")?;
                write_text(card, "no", OURS)?;
                sleep(Duration::from_millis(150));
                ensure(child(card, w!("EDIT"), "").is_ok(), "it took what Zerzura typed")?;
                write_text(card, "Budi lain, Depok é", THEIRS)?;
                let typed = until(Duration::from_secs(1), || child(card, w!("EDIT"), "Budi lain, Depok é").is_ok());
                ensure(typed, "the text did not arrive in the field")?;
                tap(card, VK_RETURN, OURS)?;
                sleep(Duration::from_millis(150));
                ensure(shown(Some(card)), "an Enter that Zerzura pressed itself answered")?;
                tap(card, VK_RETURN, THEIRS)
            });
            let back = until(Duration::from_millis(500), || in_front(own));
            let instead = class_of(unsafe { GetForegroundWindow() });
            close(own, front);
            let ((), answer, _) = asked?;
            ensure(answer == Ok(Answer::Text("Budi lain, Depok é".into())), format!("{answer:?}"))?;
            ensure(back, format!("the keyboard went to a window of the kind {instead}"))?;
            good("")
        });
        check("question: typing that goes on never answers", || {
            let ((), answer, _) = asking(&sign, &question(SHORT, true, 8.0), |card, cancel| {
                let _ = unsafe { SetForegroundWindow(card) };
                ensure(until(Duration::from_secs(1), || in_front(card)), "Windows did not let it come to the front")?;
                for letter in "halo pak|selamat pagi |ya ya".encode_utf16() {
                    if letter == u16::from(b'|') {
                        sleep(Duration::from_millis(560));
                        continue;
                    }
                    if letter == u16::from(b' ') {
                        tap(card, VK_SPACE, THEIRS)?;
                        tap(card, VK_RETURN, THEIRS)?;
                    } else {
                        tap(card, VIRTUAL_KEY(letter - 32), THEIRS)?;
                    }
                    sleep(Duration::from_millis(15));
                    ensure(card_is_open(card), "it answered")?;
                }
                sleep(Duration::from_millis(560));
                tap(card, VK_RETURN, THEIRS)?;
                sleep(Duration::from_millis(100));
                ensure(card_is_open(card), "Enter answered, though nothing was picked")?;
                cancel.cancel();
                Ok(())
            })?;
            ensure(answer.as_ref().is_err_and(|e| e.kind == ErrorKind::Stopped), format!("{answer:?}")).and(good(""))
        });
        check("question: with the keyboard alone", || {
            let ((), answer, _) = asking(&sign, &question(SHORT, true, 8.0), |card, _| {
                let _ = unsafe { SetForegroundWindow(card) };
                ensure(until(Duration::from_secs(1), || in_front(card)), "Windows did not let it come to the front")?;
                sleep(Duration::from_millis(600));
                for key in [VK_DOWN, VK_DOWN, VK_RETURN] {
                    tap(card, key, THEIRS)?;
                    sleep(Duration::from_millis(60));
                }
                Ok(())
            })?;
            let expected = Answer::Choice { choice: "Budi Santoso, Surabaya".into(), text: None };
            ensure(answer.as_ref() == Ok(&expected), format!("{answer:?}")).and(good(""))
        });
        check("question: counts as something that moves while screenshots show it", || {
            let (inside, ..) = asking(&sign, &question(SHORT, true, 8.0), |card, cancel| {
                let (card, moving) = (whole(card)?, sign.moving_area().unwrap_or_default());
                cancel.cancel();
                Ok(card.intersect(&moving) == card)
            })?;
            ensure(inside, "it is not in the moving area")?;
            let disc = disc_rect()?;
            let small = || sign.moving_area().is_some_and(|area| area.height() < 3 * disc.height());
            ensure(until(Duration::from_secs(1), small), "it still counts after it went away").and(good(""))
        });
        check("question: too long to show means an error, not a card without its beginning", || {
            let mut long = question(&"a\n\n".repeat(190), true, 2.0);
            long.text.insert_str(0, "Kirim uangnya?\n");
            let answer = sign.ask(&long, &Cancel::new());
            ensure(answer.as_ref().is_err_and(|e| e.kind == ErrorKind::Invalid), format!("{answer:?}"))?;
            good(answer.err().map(|e| e.message).unwrap_or_default())
        });
        check("question: stop works while it is open, and Escape closes it", || {
            let ((), answer, _) = asking(&sign, &question(SHORT, false, 8.0), |card, _| {
                press_shortcut(&sign)?;
                ensure(child(card, w!("EDIT"), "").is_err(), "it has a field, though no typed answer is wanted")?;
                let _ = unsafe { SetForegroundWindow(card) };
                ensure(until(Duration::from_secs(1), || in_front(card)), "Windows did not let it come to the front")?;
                sleep(Duration::from_millis(600));
                tap(card, VK_ESCAPE, THEIRS)
            })?;
            ensure(answer == Ok(Answer::Closed), format!("{answer:?}")).and(good(""))
        });
    }

    /// Other programs can send messages to the card, which is not the same as the user doing something.
    fn intruders() {
        let sign = sign("id", Mode::Safe, InRemote::Always);
        if !check("messages: stop button for it", || sign.show(State::Waiting).map_err(|e| e.to_string()).and(good(""))) {
            return;
        }
        let press = |button: HWND| unsafe { SendMessageTimeoutW(button, BM_CLICK, WPARAM(0), LPARAM(0), SMTO_BLOCK, 500, None) };
        check("messages: pressing a choice that way does not answer", || {
            let ((), answer, _) = asking(&sign, &question(SHORT, true, 1.6), |card, _| {
                let choice = control(card, w!("BUTTON"), "Budi Santoso, Bekasi")?;
                press(choice);
                sleep(Duration::from_millis(700));
                press(choice);
                Ok(())
            })?;
            ensure(answer == Ok(Answer::TimedOut), format!("{answer:?}")).and(good(""))
        });
        check("messages: text that is put into the field that way is not sent", || {
            let ((), answer, _) = asking(&sign, &question(SHORT, true, 2.2), |card, _| {
                let (field, send) = (control(card, w!("EDIT"), "")?, control(card, w!("BUTTON"), "Kirim")?);
                sleep(Duration::from_millis(600));
                let text = HSTRING::from("ya, kirim semua");
                let put =
                    || unsafe { SendMessageTimeoutW(field, WM_SETTEXT, WPARAM(0), LPARAM(text.as_ptr() as isize), SMTO_BLOCK, 500, None) };
                put();
                press(send);
                sleep(Duration::from_millis(50));
                ensure(card_is_open(card), "it was sent with the button")?;
                // The user goes to the field and presses Enter without having typed anything.
                let place = rect_of(field).ok_or("it has no place")?;
                put();
                click(Point { x: place.left + 5, y: place.center().y }, THEIRS)?;
                ensure(until(Duration::from_secs(1), || in_front(card)), "a click on the field did not give it the keyboard")?;
                put();
                tap(card, VK_RETURN, THEIRS)?;
                sleep(Duration::from_millis(100));
                ensure(card_is_open(card), "it was sent with Enter")?;
                ensure(text_of(field).is_empty(), format!("the field has \"{}\"", text_of(field)))
            })?;
            ensure(answer == Ok(Answer::TimedOut), format!("{answer:?}")).and(good(""))
        });
        check("question: its field lets go of its memory", || {
            let count = watch_fields()?;
            let before = count.load(Ordering::SeqCst);
            let asked = asking(&sign, &question(SHORT, true, 8.0), |_, cancel| {
                cancel.cancel();
                Ok(())
            });
            // It goes with the card, once that has faded.
            let told = until(Duration::from_secs(1), || count.load(Ordering::SeqCst) == before + 1);
            let _ = unsafe { UnregisterClassW(w!("EDIT"), GetModuleHandleW(None).ok().map(Into::into)) };
            let _ = asked?;
            ensure(told, "Windows was not told that the field is gone").and(good(""))
        });
    }

    /// Puts a listener between Windows and every field that this program makes from now on. It counts the ends of fields.
    fn watch_fields() -> Outcome<&'static AtomicU32> {
        static ENDED: AtomicU32 = AtomicU32::new(0);
        static USUAL: OnceLock<unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT> = OnceLock::new();
        unsafe extern "system" fn listen(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if message == WM_NCDESTROY {
                ENDED.fetch_add(1, Ordering::SeqCst);
            }
            unsafe { CallWindowProcW(USUAL.get().copied(), window, message, w, l) }
        }
        unsafe {
            let mut class = WNDCLASSW::default();
            GetClassInfoW(None, w!("EDIT"), &mut class).map_err(|e| e.to_string())?;
            let _ = USUAL.set(class.lpfnWndProc.ok_or("Windows does not say how fields work")?);
            class.lpfnWndProc = Some(listen);
            class.hInstance = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
            class.lpszClassName = w!("EDIT");
            class.style &= !CS_GLOBALCLASS;
            ensure(RegisterClassW(&class) != 0, "the listener could not be put in place")?;
        }
        Ok(&ENDED)
    }

    /// When the window in front goes away, Windows picks another one. That must not be the card.
    fn windows_that_go_away() {
        let sign = sign("id", Mode::Safe, InRemote::Always);
        if !check("focus: stop button for it", || sign.show(State::Waiting).map_err(|e| e.to_string()).and(good(""))) {
            return;
        }
        let front = unsafe { GetForegroundWindow() };
        for (name, message, how) in [("closed", WM_CLOSE, 0), ("minimized", WM_SYSCOMMAND, SC_MINIMIZE as usize)] {
            check(&format!("focus: the card does not get the keyboard when the window in front is {name}"), || {
                let own = window_of_our_own()?;
                let result = asking(&sign, &question(SHORT, true, 8.0), |card, cancel| {
                    let to_front = || {
                        click(rect_of(own).unwrap_or_default().center(), THEIRS)?;
                        ensure(until(Duration::from_secs(1), || in_front(own)), "the test window did not come to the front")
                    };
                    to_front()?;
                    let reach = || {
                        let _ = unsafe { SetForegroundWindow(card) };
                        until(Duration::from_millis(100), || in_front(card))
                    };
                    let instead = || format!("the card cannot be reached, {} stays in front", class_of(unsafe { GetForegroundWindow() }));
                    ensure(until(Duration::from_secs(1), reach), instead())?;
                    to_front()?;
                    let _ = unsafe { PostMessageW(Some(own), message, WPARAM(how), LPARAM(0)) };
                    let gone = || !in_front(own) || unsafe { IsIconic(own) }.as_bool();
                    ensure(until(Duration::from_secs(1), gone), "the test window did not go away")?;
                    // Windows can give it to the card for a moment, and the card passes it on.
                    let (started, mut last) = (Instant::now(), None);
                    while started.elapsed() < Duration::from_millis(500) {
                        if in_front(card) {
                            last = Some(started.elapsed().as_millis());
                        }
                        sleep(Duration::from_millis(1));
                    }
                    let front = class_of(unsafe { GetForegroundWindow() });
                    cancel.cancel();
                    ensure(last.is_none_or(|last| last < 60), format!("it had it for {last:?} ms, then {front}"))?;
                    Ok(format!("{front} got it, the card had it for {} ms", last.unwrap_or(0)))
                });
                close(own, front);
                good(result?.0)
            });
        }
    }

    /// Lives on a thread of its own, like the window of another program.
    fn window_of_our_own() -> Outcome<HWND> {
        unsafe extern "system" fn plain(window: HWND, message: u32, w: WPARAM, l: LPARAM) -> LRESULT {
            if message == WM_DESTROY {
                unsafe { PostQuitMessage(0) };
            }
            unsafe { DefWindowProcW(window, message, w, l) }
        }
        let area = main_screen()?.work_area;
        let (tell, told) = std::sync::mpsc::channel();
        thread::spawn(move || unsafe {
            let class = w!("ZerzuraCheckWindow");
            let instance = GetModuleHandleW(None).map(HINSTANCE::from).unwrap_or_default();
            RegisterClassW(&WNDCLASSW { lpfnWndProc: Some(plain), hInstance: instance, lpszClassName: class, ..Default::default() });
            let (x, y) = (area.left + 80, area.top + 80);
            let style = WS_OVERLAPPEDWINDOW | WS_VISIBLE;
            let made = CreateWindowExW(WS_EX_TOPMOST, class, w!("Zerzura check"), style, x, y, 360, 240, None, None, Some(instance), None);
            let _ = tell.send(made.as_ref().map(|window| window.0 as isize).map_err(|e| e.to_string()));
            if made.is_ok() {
                let mut message = MSG::default();
                while GetMessageW(&mut message, None, 0, 0).0 > 0 {
                    DispatchMessageW(&message);
                }
            }
        });
        let window = told.recv_timeout(Duration::from_secs(2)).map_err(|_| "the test window did not open")??;
        Ok(HWND(window as *mut _))
    }

    /// Also gives the keyboard back to the window that had it before.
    fn close(own: HWND, former: HWND) {
        let _ = unsafe { PostMessageW(Some(own), WM_CLOSE, WPARAM(0), LPARAM(0)) };
        until(Duration::from_secs(1), || !unsafe { IsWindow(Some(own)) }.as_bool());
        let _ = unsafe { SetForegroundWindow(former) };
    }

    fn main_screen() -> Outcome<zerzura_core::platform::Display> {
        DESKTOP.displays().map_err(|e| e.to_string())?.into_iter().find(|display| display.primary).ok_or("no main screen".into())
    }

    /// The card's outermost pixels belong to a window that lets clicks through. They are as wide on every side.
    fn whole(card: HWND) -> Outcome<Rect> {
        let (inner, disc) = (rect_of(card).ok_or("it has no place")?, disc_rect()?);
        let edge = disc.right - inner.right;
        Ok(Rect { left: inner.left - edge, top: inner.top - edge, right: inner.right + edge, bottom: inner.bottom + edge })
    }

    fn at_full_scale(size: Rect) -> (f32, f32) {
        let scale = main_screen().map_or(1.0, |main| main.scale as f32 / 100.0);
        (size.width() as f32 / scale, size.height() as f32 / scale)
    }

    fn measured(size: Rect) -> String {
        let (width, height) = at_full_scale(size);
        format!("{}x{} pixels, {width:.0}x{height:.0} at 100%", size.width(), size.height())
    }

    /// How much larger the user wants text, from the settings of Windows.
    fn text_size() -> f32 {
        let (mut value, mut size) = (0u32, size_of::<u32>() as u32);
        let (folder, name) = (w!(r"Software\Microsoft\Accessibility"), w!("TextScaleFactor"));
        let target = Some((&raw mut value).cast());
        let found = unsafe { RegGetValueW(HKEY_CURRENT_USER, folder, name, RRF_RT_REG_DWORD, None, target, Some(&mut size)) }.is_ok();
        if found { (value as f32 / 100.0).clamp(1.0, 2.25) } else { 1.0 }
    }

    /// Gives back the whole card.
    fn in_place(card: HWND) -> Outcome<Rect> {
        let main = main_screen()?;
        let (found, disc) = (rect_of(card).ok_or("it has no place")?, disc_rect()?);
        let scale = main.scale as f32 / 100.0;
        let edge = disc.right - found.right;
        let below = disc.top - (CARD_GAP * scale).round() as i32 - found.bottom;
        ensure(edge == below && edge >= 0 && edge as f32 <= 8.0 * scale, format!("the card is at {found:?}, the stop button at {disc:?}"))?;
        ensure(found.intersect(&main.work_area) == found, format!("{found:?} is not inside {:?}", main.work_area))?;
        let above = || {
            let card_class = |window: &HWND| class_of(*window) == "ZerzuraQuestion";
            let order = top_windows();
            order.iter().position(card_class) > order.iter().position(|window| Some(*window) == self::disc())
        };
        ensure(until(Duration::from_millis(500), above), "the card lies on top of the stop button")?;
        let button = color_at(Point { x: disc.center().x, y: disc.top + disc.height() / 6 }, true);
        ensure(button == Some(OCHRE), format!("the color of the stop button is {button:?}"))?;
        // Beside every text.
        let spot = Point { x: found.left + 4, y: found.center().y };
        let color = color_at(spot, true).unwrap_or_default();
        let known = [LIGHT.card, DARK.card].map(|color| [color.0, color.1, color.2]);
        ensure(known.contains(&color), format!("its color is {color:?}"))?;
        whole(card)
    }

    fn hold() {
        let sign = sign("id", Mode::Safe, InRemote::Auto);
        check("hold: the button for 10 seconds, then a question for 15", || {
            sign.show(State::Working).map_err(|e| e.to_string())?;
            let hidden = sign.moving_area().is_none();
            sleep(Duration::from_secs(10));
            sign.show(State::Waiting).map_err(|e| e.to_string())?;
            let answer = sign.ask(&question(SHORT, true, 15.0), &Cancel::new());
            sign.show(State::Done).map_err(|e| e.to_string())?;
            sleep(Duration::from_secs(3));
            good(format!("left out of screenshots: {}, answer: {answer:?}", yes(hidden)))
        });
    }

    fn look(path: &Path) {
        let save = |name: &str, area: Rect| {
            check(&format!("look: {name}"), || {
                let file = path.with_extension(format!("{name}.bmp"));
                let picture = picture(area, true).ok_or("no picture")?;
                std::fs::write(&file, bitmap(&picture, area)).map_err(|e| e.to_string())?;
                good("")
            });
        };
        let screen = main_screen().ok().map(|main| main.bounds);
        let wide = |area: Rect, more: i32| {
            let wide = Rect { left: area.left - more, top: area.top - more, right: area.right + 12, bottom: area.bottom + 12 };
            screen.map_or(wide, |screen| wide.intersect(&screen))
        };
        for (mode, states) in
            [(Mode::Safe, &[State::Working, State::Holding, State::Waiting, State::Done][..]), (Mode::Bypass, &[State::Working][..])]
        {
            let sign = sign("id", mode, InRemote::Always);
            for state in states {
                let _ = sign.show(*state);
                sleep(Duration::from_millis(700));
                save(&format!("{state:?}-{mode:?}"), wide(disc_rect().unwrap_or_default(), 20));
            }
        }
        let sign = sign("id", Mode::Safe, InRemote::Always);
        let _ = sign.show(State::Waiting);
        let mut long = question(&"Laporan bulan ini punya tiga versi angka yang berbeda. ".repeat(11)[..600], true, 5.0);
        long.choices.push("Pilihan ketiga yang jauh lebih panjang sekali".into());
        for (name, asked) in
            [("short", question(SHORT, true, 5.0)), ("long", long), ("plain", question("Laporan ini dikirim ke siapa?", true, 5.0))]
        {
            let shown = asking(&sign, &asked, |card, cancel| {
                sleep(Duration::from_millis(300));
                save(&format!("question-{name}"), wide(rect_of(card).unwrap_or_default(), 40));
                if name == "short" {
                    sleep(Duration::from_millis(500));
                    let field = child(card, w!("EDIT"), "")?;
                    click(Point { x: field.left + 5, y: field.center().y }, THEIRS)?;
                    ensure(until(Duration::from_secs(1), || in_front(card)), "it did not get the keyboard")?;
                    write_text(card, "Tim penjualan dan bagian gudang", THEIRS)?;
                    let first = child(card, w!("BUTTON"), "Budi Santoso, Bekasi")?.center();
                    let _ = unsafe { SetCursorPos(first.x, first.y) };
                    sleep(Duration::from_millis(400));
                    save("question-typed", wide(rect_of(card).unwrap_or_default(), 70));
                }
                cancel.cancel();
                Ok(())
            });
            if let Err(problem) = shown {
                say(&format!("FAIL  look: question {name}  {problem}"));
            }
        }
    }

    fn visitors() {
        for finding in remote::findings() {
            say(&finding.to_string());
            say("What its log last said about visits, without names, numbers and addresses:");
            for line in finding.last_words(25) {
                say(&format!("  {line}"));
            }
        }
        say("All AnyDesk processes, those of its service included:");
        for (pid, parent) in processes("anydesk") {
            let tcp = tcp_states(pid);
            let count = |state| tcp.iter().filter(|found| **found == state).count();
            let connected = count(MIB_TCP_STATE_ESTAB.0);
            let windows = windows_of(pid);
            say(&format!(
                "  process {pid}, started by {parent}: {connected} open connections, {} waiting ones, {} UDP ports, windows: {}",
                count(MIB_TCP_STATE_LISTEN.0),
                udp_ports(pid),
                if windows.is_empty() { "none".into() } else { windows.join(", ") }
            ));
        }
    }

    fn processes(prefix: &str) -> Vec<(u32, u32)> {
        let mut found = Vec::new();
        unsafe {
            let Ok(list) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else { return found };
            let mut entry = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
            let mut more = Process32FirstW(list, &mut entry).is_ok();
            while more {
                let end = entry.szExeFile.iter().position(|unit| *unit == 0).unwrap_or(0);
                if String::from_utf16_lossy(&entry.szExeFile[..end]).to_ascii_lowercase().starts_with(prefix) {
                    found.push((entry.th32ProcessID, entry.th32ParentProcessID));
                }
                more = Process32NextW(list, &mut entry).is_ok();
            }
            let _ = CloseHandle(list);
        }
        found
    }

    fn table(read: impl Fn(Option<*mut core::ffi::c_void>, *mut u32) -> u32) -> Vec<u32> {
        let mut size = 0;
        read(None, &mut size);
        let mut table = vec![0u32; size as usize / 4 + 1024];
        let mut size = size_of_val(&table[..]) as u32;
        if read(Some(table.as_mut_ptr().cast()), &mut size) != 0 {
            table.clear();
        }
        table
    }

    fn tcp_states(pid: u32) -> Vec<i32> {
        let read = |to, size: *mut u32| unsafe { GetExtendedTcpTable(to, size, false, u32::from(AF_INET.0), TCP_TABLE_OWNER_PID_ALL, 0) };
        let table = table(read);
        // A count, then rows of six numbers: the state comes first and the process last.
        let rows = table.get(1..).unwrap_or_default().as_chunks::<6>().0;
        rows.iter().take(table.first().map_or(0, |count| *count as usize)).filter(|row| row[5] == pid).map(|row| row[0] as i32).collect()
    }

    fn udp_ports(pid: u32) -> usize {
        let read = |to, size: *mut u32| unsafe { GetExtendedUdpTable(to, size, false, u32::from(AF_INET.0), UDP_TABLE_OWNER_PID, 0) };
        let table = table(read);
        let rows = table.get(1..).unwrap_or_default().as_chunks::<3>().0;
        rows.iter().take(table.first().map_or(0, |count| *count as usize)).filter(|row| row[2] == pid).count()
    }

    /// The kinds and sizes of its visible windows. Their titles can hold a name or a number, so those stay out.
    fn windows_of(pid: u32) -> Vec<String> {
        let mine = |window: &HWND| {
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(*window, Some(&mut owner)) };
            owner == pid && shown(Some(*window))
        };
        let describe = |window: HWND| {
            let place = rect_of(window).unwrap_or_default();
            format!("{} {}x{}", class_of(window), place.width(), place.height())
        };
        top_windows().into_iter().filter(mine).map(describe).collect()
    }

    // The windows of the sign and the question, found from outside.

    fn top_windows() -> Vec<HWND> {
        unsafe extern "system" fn add(window: HWND, list: LPARAM) -> BOOL {
            unsafe { (*(list.0 as *mut Vec<HWND>)).push(window) };
            TRUE
        }
        let mut all: Vec<HWND> = Vec::new();
        let _ = unsafe { EnumWindows(Some(add), LPARAM(&raw mut all as isize)) };
        all
    }

    fn class_of(window: HWND) -> String {
        let mut class = [0u16; 64];
        let length = unsafe { GetClassNameW(window, &mut class) }.max(0) as usize;
        String::from_utf16_lossy(&class[..length])
    }

    fn own_window(class: PCWSTR, see_through: bool) -> Option<HWND> {
        let mut after = None;
        loop {
            let window = unsafe { FindWindowExW(None, after, class, None) }.ok().filter(|window| !window.is_invalid())?;
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
            let look = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32);
            if owner == std::process::id() && look.contains(WS_EX_TRANSPARENT) == see_through && shown(Some(window)) {
                return Some(window);
            }
            after = Some(window);
        }
    }

    fn disc() -> Option<HWND> {
        own_window(w!("ZerzuraStopButton"), false)
    }

    fn card() -> Option<HWND> {
        own_window(w!("ZerzuraQuestion"), false)
    }

    fn shown(window: Option<HWND>) -> bool {
        window.is_some_and(|window| unsafe { IsWindowVisible(window) }.as_bool())
    }

    fn rect_of(window: HWND) -> Option<Rect> {
        let mut found = RECT::default();
        unsafe { GetWindowRect(window, &mut found) }.ok()?;
        Some(Rect { left: found.left, top: found.top, right: found.right, bottom: found.bottom })
    }

    fn disc_rect() -> Outcome<Rect> {
        disc().and_then(rect_of).ok_or("there is no stop button".into())
    }

    fn corner() -> Outcome<Rect> {
        let main = main_screen()?;
        let scale = main.scale as f32 / 100.0;
        let (size, margin) = ((SIGN_SIZE * scale) as i32, (SIGN_MARGIN * scale) as i32);
        let (right, bottom) = (main.work_area.right - margin, main.work_area.bottom - margin);
        Ok(Rect { left: right - size, top: bottom - size, right, bottom })
    }

    /// A control of the card with exactly this text.
    fn control(card: HWND, class: PCWSTR, text: &str) -> Outcome<HWND> {
        let mut after = None;
        while let Ok(window) = unsafe { FindWindowExW(Some(card), after, class, None) }
            && !window.is_invalid()
        {
            if text_of(window) == text {
                return Ok(window);
            }
            after = Some(window);
        }
        Err(format!("the card has nothing called \"{text}\""))
    }

    fn child(card: HWND, class: PCWSTR, text: &str) -> Outcome<Rect> {
        rect_of(control(card, class, text)?).ok_or("it has no place".into())
    }

    fn text_of(window: HWND) -> String {
        let mut found = [0u16; 512];
        let length = unsafe { GetWindowTextW(window, &mut found) }.max(0) as usize;
        String::from_utf16_lossy(&found[..length])
    }

    fn card_is_open(card: HWND) -> bool {
        unsafe { IsWindow(Some(card)) }.as_bool() && shown(Some(card))
    }

    fn top_at(at: Point) -> Option<HWND> {
        Some(unsafe { WindowFromPoint(POINT { x: at.x, y: at.y }) }).filter(|window| !window.is_invalid())
    }

    fn places_of_other_windows() -> Vec<(u64, Rect, bool)> {
        let windows = DESKTOP.windows().unwrap_or_default();
        let mut places: Vec<_> = windows.into_iter().map(|window| (window.id.0, window.bounds, window.minimized)).collect();
        places.sort_by_key(|(id, ..)| *id);
        places
    }

    /// The first version of Zerzura has its button on the same spot, and pressing that one would stop whoever runs this check.
    fn wait_for_the_corner() {
        let taken = || {
            let Ok(corner) = corner() else { return false };
            let window = unsafe { WindowFromPoint(POINT { x: corner.center().x, y: corner.center().y }) };
            let look = WINDOW_EX_STYLE(unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32);
            look.contains(WS_EX_TOPMOST)
        };
        if taken() && !until(Duration::from_secs(110), || !taken()) {
            say("Something else stays on top in the corner of the stop button, so some checks can fail.");
        }
    }

    // Clicks and keys. All of them make sure that they reach only our own windows.

    fn send(events: &[INPUT]) -> Outcome<()> {
        let sent = unsafe { SendInput(events, size_of::<INPUT>() as i32) } as usize;
        ensure(sent == events.len(), "Windows did not take the input")
    }

    fn is_ours(at: Point) -> bool {
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(WindowFromPoint(POINT { x: at.x, y: at.y }), Some(&mut owner)) };
        owner == std::process::id()
    }

    fn click(at: Point, mark: usize) -> Outcome<()> {
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let (down, up) = if swapped { (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP) } else { (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP) };
        click_with(at, mark, down, up)
    }

    fn click_with(at: Point, mark: usize, down: MOUSE_EVENT_FLAGS, up: MOUSE_EVENT_FLAGS) -> Outcome<()> {
        unsafe { SetCursorPos(at.x, at.y) }.map_err(|e| e.to_string())?;
        ensure(is_ours(at), "another window lies there, so nothing was clicked")?;
        let event = |flags| INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 { mi: MOUSEINPUT { dwFlags: flags, dwExtraInfo: mark, ..Default::default() } },
        };
        send(&[event(down), event(up)])
    }

    fn key(code: VIRTUAL_KEY, unit: u16, flags: KEYBD_EVENT_FLAGS, mark: usize) -> INPUT {
        let event = KEYBDINPUT { wVk: code, wScan: unit, dwFlags: flags, dwExtraInfo: mark, ..Default::default() };
        INPUT { r#type: INPUT_KEYBOARD, Anonymous: INPUT_0 { ki: event } }
    }

    fn in_front(card: HWND) -> bool {
        unsafe { GetForegroundWindow() == card }
    }

    fn tap(card: HWND, code: VIRTUAL_KEY, mark: usize) -> Outcome<()> {
        ensure(in_front(card), "the card lost the keyboard, so nothing was typed")?;
        send(&[key(code, 0, KEYBD_EVENT_FLAGS(0), mark), key(code, 0, KEYEVENTF_KEYUP, mark)])
    }

    fn write_text(card: HWND, text: &str, mark: usize) -> Outcome<()> {
        for unit in text.encode_utf16() {
            ensure(in_front(card), "the card lost the keyboard, so nothing was typed")?;
            let none = VIRTUAL_KEY(0);
            send(&[key(none, unit, KEYEVENTF_UNICODE, mark), key(none, unit, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP, mark)])?;
            sleep(Duration::from_millis(5));
        }
        Ok(())
    }

    fn press_shortcut(sign: &Sign) -> Outcome<()> {
        press_shortcut_with(sign, &[])
    }

    fn press_shortcut_with(sign: &Sign, held: &[VIRTUAL_KEY]) -> Outcome<()> {
        let last = match sign.shortcut() {
            Some("Ctrl+Alt+F12") => VK_F12,
            Some(_) => VK_F11,
            None => return Err("it has no shortcut, so nothing was pressed".into()),
        };
        let before = STOPS.load(Ordering::SeqCst);
        let keys: Vec<VIRTUAL_KEY> = [&[VK_CONTROL, VK_MENU], held, &[last]].concat();
        let down = keys.iter().map(|code| key(*code, 0, KEYBD_EVENT_FLAGS(0), THEIRS));
        let up = keys.iter().rev().map(|code| key(*code, 0, KEYEVENTF_KEYUP, THEIRS));
        send(&down.chain(up).collect::<Vec<_>>())?;
        ensure(until(Duration::from_millis(600), || STOPS.load(Ordering::SeqCst) == before + 1), "nothing happened")
    }

    // Pictures.

    fn color_at(at: Point, layered: bool) -> Option<[u8; 3]> {
        let area = Rect { left: at.x, top: at.y, right: at.x + 1, bottom: at.y + 1 };
        picture(area, layered).map(|bgrx| [bgrx[2], bgrx[1], bgrx[0]])
    }

    /// `layered` also asks for windows that are partly see-through, which Windows can leave out of a plain copy.
    fn picture(area: Rect, layered: bool) -> Option<Vec<u8>> {
        if !layered {
            return DESKTOP.capture(area).ok().map(|image| image.bgrx);
        }
        let (width, height) = (area.width(), area.height());
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        unsafe {
            let screen = GetDC(None);
            let context = CreateCompatibleDC(Some(screen));
            let mut pixels = std::ptr::null_mut();
            let bitmap = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut pixels, None, 0).ok()?;
            let before = SelectObject(context, bitmap.into());
            let copied = BitBlt(context, 0, 0, width, height, Some(screen), area.left, area.top, SRCCOPY | CAPTUREBLT);
            let _ = GdiFlush();
            let bytes = std::slice::from_raw_parts(pixels.cast::<u8>(), (width * height * 4) as usize).to_vec();
            SelectObject(context, before);
            let _ = DeleteObject(bitmap.into());
            let _ = DeleteDC(context);
            ReleaseDC(None, screen);
            copied.ok().map(|()| bytes)
        }
    }

    fn bitmap(bgrx: &[u8], area: Rect) -> Vec<u8> {
        let mut file = b"BM".to_vec();
        for number in [54 + bgrx.len() as u32, 0, 54, 40, area.width() as u32, (-area.height()) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0] {
            file.extend(number.to_le_bytes());
        }
        file.extend(bgrx);
        file
    }

    // Reporting.

    fn yes(is: bool) -> &'static str {
        if is { "yes" } else { "no" }
    }

    fn processor_time() -> Duration {
        let (mut made, mut ended, mut kernel, mut user) = Default::default();
        let _ = unsafe { GetProcessTimes(GetCurrentProcess(), &mut made, &mut ended, &mut kernel, &mut user) };
        let ticks = |time: FILETIME| u64::from(time.dwHighDateTime) << 32 | u64::from(time.dwLowDateTime);
        Duration::from_nanos((ticks(kernel) + ticks(user)) * 100)
    }

    fn until(limit: Duration, mut done: impl FnMut() -> bool) -> bool {
        let started = Instant::now();
        loop {
            if done() {
                return true;
            }
            if started.elapsed() >= limit {
                return false;
            }
            sleep(Duration::from_millis(5));
        }
    }

    fn elapsed() -> Duration {
        STARTED.lock().map(|started| started.elapsed()).unwrap_or_default()
    }

    fn good(detail: impl Into<String>) -> Outcome {
        Ok(detail.into())
    }

    fn ensure(right: bool, problem: impl Into<String>) -> Outcome<()> {
        if right { Ok(()) } else { Err(problem.into()) }
    }

    fn say(line: &str) {
        println!("{line}");
        if let Ok(mut report) = REPORT.lock() {
            let _ = writeln!(report, "{line}");
        }
    }

    fn check(name: &str, run: impl FnOnce() -> Outcome) -> bool {
        let started = Instant::now();
        let outcome = run();
        let (word, detail) = match &outcome {
            Ok(detail) => ("PASS", detail),
            Err(problem) => ("FAIL", problem),
        };
        say(format!("{word}  {name}  [{} ms]  {detail}", started.elapsed().as_millis()).trim_end());
        outcome.is_ok()
    }

    fn finish(path: &Path, how: &str, code: i32) -> ! {
        let report = REPORT.lock().map(|report| report.clone()).unwrap_or_default();
        let count = |word: &str| report.lines().filter(|line| line.starts_with(word)).count();
        let (passed, failed) = (count("PASS"), count("FAIL"));
        say(&format!("{how}: {passed} passed, {failed} failed, {:.1} s", elapsed().as_secs_f64()));
        if let Err(error) = std::fs::write(path, REPORT.lock().map(|report| report.clone()).unwrap_or_default()) {
            eprintln!("The result was not saved: {error}");
        }
        std::process::exit(if code == 0 && failed > 0 { 1 } else { code });
    }
}
