//! Tries reading, finding and clicking on a real desktop, and measures it.
//! `check_eyes.exe <result file> [part of a window title] [text to find in it]`
//! Calculator has to be open. Ctrl+Alt+F12 ends it at once.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::collections::BTreeMap;
    use std::fs::File;
    use std::io::Write;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_CONTROL, VK_F12, VK_MENU};
    use zerzura_core::find::{Query, describe, matching, whole_first};
    use zerzura_core::hand::{Hand, Pace};
    use zerzura_core::platform::*;
    use zerzura_core::settle::{Calm, settle};
    use zerzura_core::{Cancel, Error, ErrorKind, Result};
    use zerzura_windows::Desktop;

    const LIMIT: Duration = Duration::from_secs(38);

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
        let args: Vec<String> = std::env::args().skip(1).collect();
        let file = args.first().and_then(|path| File::create(path).ok());
        let report = Report(Mutex::new((file, 0, 0)));
        let cancel = Cancel::new();
        let started = Instant::now();
        std::thread::scope(|scope| {
            scope.spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_millis(10));
                    let stop = [VK_CONTROL, VK_MENU, VK_F12].iter().all(|key| unsafe { GetAsyncKeyState(i32::from(key.0)) } < 0);
                    if stop {
                        cancel.cancel();
                    }
                    // Work that hangs in the system cannot be cancelled, so the program ends with it.
                    if started.elapsed() > LIMIT {
                        report.end("OUT OF TIME");
                        std::process::exit(9);
                    }
                }
            });
            let desktop = Desktop::new();
            let wanted = args.get(1).map(String::as_str);
            let outcome = page(&desktop, &report, wanted, args.get(2).map(String::as_str))
                .and_then(|()| cancel.check())
                .and_then(|()| calculator(&desktop, &report, &cancel));
            if let Err(e) = &outcome {
                report.check("the run", false, &e.to_string());
            }
            report.end(&format!("DONE in {:.1} s", started.elapsed().as_secs_f64()));
            std::process::exit(i32::from(outcome.is_err()));
        });
    }

    fn time<T>(work: impl FnOnce() -> Result<T>) -> Result<(T, f64)> {
        let started = Instant::now();
        let result = work()?;
        Ok((result, (started.elapsed().as_secs_f64() * 10_000.0).round() / 10.0))
    }

    fn ids(elements: &[Element]) -> Vec<ElementId> {
        elements.iter().map(|e| e.id).collect()
    }

    fn page(desktop: &Desktop, report: &Report, title: Option<&str>, text: Option<&str>) -> Result<()> {
        let windows = desktop.windows()?;
        report.line(&format!("{} windows", windows.len()));
        let title = title.unwrap_or_default().to_lowercase();
        let Some(window) = windows.iter().find(|w| !w.minimized && w.title.to_lowercase().contains(&title)) else {
            report.check("window", false, "no open window has that title");
            return Ok(());
        };
        report.line(&format!("\n== {} \"{}\"", window.app, window.title));

        for (scope, limit) in [(Scope::Interactive, 600.0), (Scope::Everything, 2000.0)] {
            let mut times = Vec::new();
            let mut counts = Vec::new();
            let mut last = Vec::new();
            for _ in 0..5 {
                desktop.forget(&ids(&last));
                let (elements, ms) = time(|| desktop.read(Root::Window(window.id), scope))?;
                times.push(ms);
                counts.push(elements.len());
                last = elements;
            }
            let mut roles = BTreeMap::<String, usize>::new();
            last.iter().for_each(|e| *roles.entry(format!("{:?}", e.role)).or_default() += 1);
            report.line(&format!("{scope:?}: elements {counts:?}, ms {times:?}, {roles:?}"));
            // The first time includes starting up and waking the browser.
            let slowest = times[1..].iter().copied().fold(0.0, f64::max);
            report.check(&format!("{scope:?} in time"), slowest < limit, &format!("slowest of the last four {slowest} ms"));
            // A browser that was just opened tells about its page only a moment later.
            let whole = counts.iter().max().copied().unwrap_or(0);
            let complete = whole > 0 && counts.iter().all(|n| *n * 10 >= whole * 9);
            report.check(&format!("{scope:?} is complete every time"), complete, &format!("{counts:?}"));

            let secrets: Vec<_> = last.iter().filter(|e| e.states.password).collect();
            let kept_out = secrets.iter().all(|e| e.value.is_empty());
            report.check("passwords are not read", kept_out, &format!("{} password fields", secrets.len()));
            let longest = last.iter().map(|e| describe("@s1:e1", e).chars().count()).max().unwrap_or(0);
            report.check("lines are short", longest < 300, &format!("the longest has {longest} characters"));

            if let Some(text) = text {
                let query = Query { text: Some(text.into()), ..Query::default() };
                let found = whole_first(matching(&last, &query), &query);
                report.check(&format!("find \"{text}\""), !found.is_empty(), &format!("{} matches", found.len()));
                found.iter().take(8).for_each(|e| report.line(&format!("  {}", describe(&format!("@{}", e.id.0), e))));
            }
            if scope == Scope::Interactive {
                desktop.focus_window(window.id)?;
                paths(desktop, report, window, &last)?;
            }
            desktop.forget(&ids(&last));
        }
        Ok(())
    }

    fn same(a: &Element, b: &Element) -> bool {
        (a.role, &a.name, &a.native_id) == (b.role, &b.name, &b.native_id)
    }

    /// What safe mode judges a step by has to be the same thing that was read, and quick to get.
    fn paths(desktop: &Desktop, report: &Report, window: &Window, elements: &[Element]) -> Result<()> {
        let (mut by_id, mut by_point) = ((0, Vec::new(), 0.0_f64), (0, Vec::new(), 0.0_f64));
        let mut deepest = 0;
        let step = (elements.len() / 25).max(1);
        for element in elements.iter().filter(|e| window.bounds.contains(e.bounds.center())).step_by(step) {
            let (path, ms) = match time(|| desktop.path(element.id)) {
                Err(e) if e.kind == ErrorKind::Stale => continue,
                path => path?,
            };
            by_id = (by_id.0 + 1, by_id.1, by_id.2.max(ms));
            deepest = deepest.max(path.len());
            if !path.first().is_some_and(|found| same(found, element)) || path.last().is_none_or(|e| e.role != Role::Window) {
                by_id.1.push(describe("@", element));
            }
            if desktop.is_at(element.id, element.bounds.center()).unwrap_or(false) {
                let (path, ms) = time(|| desktop.path_at(element.bounds.center()))?;
                by_point = (by_point.0 + 1, by_point.1, by_point.2.max(ms));
                if !path.iter().any(|found| same(found, element)) || path.last().is_none_or(|e| e.role != Role::Window) {
                    by_point.1.push(describe("@", element));
                }
            }
        }
        report.line(&format!("paths: the deepest has {deepest} elements"));
        for (what, (tried, wrong, slowest)) in [("path of an element", by_id), ("path at a point", by_point)] {
            report.check(what, wrong.is_empty() && (tried > 0 || elements.is_empty()), &format!("{tried} tried, {} wrong", wrong.len()));
            wrong.iter().take(5).for_each(|line| report.line(&format!("  {line}")));
            report.check(&format!("{what} in time"), slowest < 100.0, &format!("slowest {slowest} ms"));
        }
        Ok(())
    }

    fn calculator(desktop: &Desktop, report: &Report, cancel: &Cancel) -> Result<()> {
        let is_calculator =
            |w: &&Window| w.app.to_lowercase().starts_with("calc") || ["Calculator", "Kalkulator"].contains(&w.title.as_str());
        let windows = desktop.windows()?;
        let Some(window) = windows.iter().find(is_calculator) else {
            return Err(Error::new(ErrorKind::NotFound, "Calculator is not open."));
        };
        report.line(&format!("\n== {} \"{}\"", window.app, window.title));
        desktop.focus_window(window.id)?;

        let mut times = Vec::new();
        let mut elements = Vec::new();
        for _ in 0..5 {
            desktop.forget(&ids(&elements));
            let (read, ms) = time(|| desktop.read(Root::Window(window.id), Scope::Interactive))?;
            times.push(ms);
            elements = read;
        }
        let slowest = times[1..].iter().copied().fold(0.0, f64::max);
        report.check("read in time", slowest < 100.0, &format!("{} elements, ms {times:?}", elements.len()));

        let button = |id: &str| {
            let query = Query { native_id: Some(id.into()), exact: true, ..Query::default() };
            let missing = || Error::new(ErrorKind::NotFound, format!("Calculator has no {id}."));
            matching(&elements, &query).first().map(|e| (*e).clone()).ok_or_else(missing)
        };
        let clear = button("clearButton").or_else(|_| button("clearEntryButton"))?;
        let keys =
            [clear, button("num1Button")?, button("num2Button")?, button("plusButton")?, button("num3Button")?, button("equalButton")?];
        report.check("roles", keys.iter().all(|e| e.role == Role::Button), &describe("@1", &keys[1]));

        for pace in [Pace { glide: Duration::ZERO, ..Pace::default() }, Pace::default()] {
            let hand = Hand { platform: desktop, cancel, pace };
            let (mut clicks, mut waits, mut calm) = (Vec::new(), Vec::new(), true);
            for key in &keys {
                clicks.push(time(|| hand.click(window.id, key, MouseButton::Left, 1))?.1);
                let (settled, ms) = time(|| settle(desktop, window.bounds, Calm::default(), cancel))?;
                waits.push(ms);
                calm &= settled;
            }
            let everything = desktop.read(Root::Window(window.id), Scope::Everything)?;
            let shown = everything.iter().find(|e| e.native_id == "CalculatorResults").map(|e| e.name.clone()).unwrap_or_default();
            desktop.forget(&ids(&everything));
            let what = format!("12+3 with {} ms glide", pace.glide.as_millis());
            let digits: String = shown.chars().filter(char::is_ascii_digit).collect();
            report.check(&what, digits == "15", &format!("\"{shown}\", click ms {clicks:?}, wait ms {waits:?}"));
            report.check("calm after each click", calm, "");
        }

        paths(desktop, report, window, &keys)?;
        let one = keys[1].id;
        let refused = desktop.act(one, &ElementAction::SetValue("7".into()));
        let helpful = refused.as_ref().is_err_and(|e| e.kind == ErrorKind::Unsupported && e.message.contains("desktop_type"));
        report.check("a button refuses a value", helpful, &format!("{refused:?}"));
        let focused = desktop.focused()?;
        report.check("focused element", focused.is_some(), &focused.as_ref().map(|e| describe("@", e)).unwrap_or_default());
        let outside = Point { x: keys[1].bounds.left, y: keys[1].bounds.top - 3 * keys[1].bounds.height() };
        report.check("not hit beside it", !desktop.is_at(one, outside)?, "");

        // Elements read by a thread that has ended have to keep working everywhere.
        let others: Vec<Result<bool>> = std::thread::scope(|scope| {
            let work = || {
                let read = desktop.read(Root::Window(window.id), Scope::Interactive)?;
                desktop.locate(one)?;
                Ok(!read.is_empty() && desktop.is_at(keys[2].id, keys[2].bounds.center())?)
            };
            let threads: Vec<_> = (0..4).map(|_| scope.spawn(work)).collect();
            threads.into_iter().map(|t| t.join().unwrap_or(Ok(false))).collect()
        });
        report.check("four threads at once", others.iter().all(|r| *r == Ok(true)), &format!("{others:?}"));

        desktop.forget(&[one]);
        let gone = desktop.locate(one);
        let no_path = desktop.path(one);
        report.check("forgotten has no path", no_path.as_ref().is_err_and(|e| e.kind == ErrorKind::Stale), "");
        report.check("forgotten is stale", gone.as_ref().is_err_and(|e| e.kind == ErrorKind::Stale), &format!("{gone:?}"));
        Ok(())
    }
}
