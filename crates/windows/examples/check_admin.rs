//! Tries administrator rights for real: `check_admin.exe <result file>`, started by a program that has them already. Ends
//! within a minute. It has a folder, a task and settings of its own, takes them all away again, and leaves an installed
//! Zerzura alone.
//!
//! When it is cut off, the next one takes away what it left. Until then nobody gets anything out of that: the task ends by
//! itself a few minutes later, and the copy that it starts only takes itself away by then.
//!
//! What was started puts a copy of itself into a closed folder. The Task Scheduler starts that copy like the server, and
//! the copy starts others with the usual rights. Each of them writes down what it saw. For a few seconds there are windows
//! of Settings, of the calculator and about Windows on the screen.

// Otherwise Windows would show a black window for each of them.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    check::main()
}

#[cfg(windows)]
mod check {
    use std::fmt::{Debug, Display};
    use std::fs;
    use std::os::windows::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::process::{Command, ExitCode};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime};

    use serde_json::json;
    use windows::Win32::Foundation::{ERROR_MOD_NOT_FOUND, HANDLE, HMODULE};
    use windows::Win32::Security::*;
    use windows::Win32::System::Com::*;
    use windows::Win32::System::LibraryLoader::{GetModuleFileNameW, LoadLibraryW};
    use windows::Win32::System::ProcessStatus::K32EnumProcessModules;
    use windows::Win32::System::Threading::*;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::core::{HSTRING, Interface, Owned};
    use zerzura_core::admin::{self, as_administrator, is_closed};
    use zerzura_core::config::Config;
    use zerzura_core::consent::{self, Choice, Seal};
    use zerzura_core::install::{Process, Setup, System, Which};
    use zerzura_core::log::Log;
    use zerzura_core::mode::Mode;
    use zerzura_core::platform::*;
    use zerzura_core::recipe::Shelf;
    use zerzura_core::{Error, ErrorKind, Result};
    use zerzura_windows::Desktop;
    use zerzura_windows::admin::{
        AsAdministrator, Start, before_a_change, before_serving, only_libraries_of_windows, only_surroundings_of_windows,
        open_what_is_asked, write_down,
    };
    use zerzura_windows::install::{Computer, Ending, UserSeal};

    const NAME: &str = "Zerzura Check";
    /// How Windows calls the usual rights and those of an administrator.
    const USUAL: &str = "S-1-16-8192";
    const RAISED: &str = "S-1-16-12288";
    const SECRET: &str = "only for this check";

    // Everything that one of the programs leaves for another one.
    const STARTED: &str = "started.txt";
    const LOOKED: &str = "looked.txt";
    const SERVED: &str = "served.txt";
    const REFUSED: &str = "refused.txt";
    const ENDED: &str = "ended.txt";
    const MADE: &str = "made by the server.txt";
    const LOG: &str = "log.jsonl";
    /// Lies in the settings of the user for new programs, until the check is over.
    const ADDED: &str = "ZERZURA_CHECK";
    const PLANTED: &str = "zerzura-check-planted.dll";
    /// The whole check is over long before.
    const OVER: Duration = Duration::from_secs(100);

    pub fn main() -> ExitCode {
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        // Like Zerzura itself. One of the checks shows what it is good for.
        if args[..] != ["unguarded"] && only_libraries_of_windows().is_err() {
            return ExitCode::FAILURE;
        }
        let done = match args[..] {
            ["open"] => open_what_is_asked(),
            ["serve", "--config", settings] => serve(Path::new(settings)),
            ["start", root] => start(Path::new(root)),
            ["look", root] => look(Path::new(root)),
            // Only to see whether it starts.
            ["nothing"] => Ok(()),
            ["guarded"] => zerzura_windows::install::setup("1.0.0").and_then(|_| finds_no_library()),
            ["unguarded"] => finds_no_library(),
            ["moved", sha256] => knows_itself(sha256),
            ["odd", sha256] => takes_no_other(sha256),
            [result] => check(Path::new(result)),
            _ => Err(failed("Usage: check_admin.exe <result file>")),
        };
        if done.is_ok() { ExitCode::SUCCESS } else { ExitCode::FAILURE }
    }

    fn failed(reason: impl Display) -> Error {
        Error::new(ErrorKind::Failed, reason.to_string())
    }

    fn setup(root: &Path) -> Result<Setup> {
        let programs = std::env::var_os("ProgramFiles").ok_or_else(|| failed("Windows has no folder for programs."))?;
        let root = std::path::absolute(root).map_err(failed)?;
        Ok(Setup::new(root, NAME, "1.0.0").closed_in(PathBuf::from(programs).join(NAME)))
    }

    #[derive(Clone, Default)]
    struct Report(Arc<Mutex<String>>);

    impl Report {
        fn line(&self, good: bool, what: &str, got: impl Debug) -> bool {
            self.add(&format!("{}  {what}: {got:?}\n", if good { "PASS" } else { "FAIL" }));
            good
        }
        fn note(&self, text: &str) {
            self.add(&format!("      {text}\n"));
        }
        fn add(&self, text: &str) {
            self.0.lock().unwrap().push_str(text);
        }
        fn text(&self) -> String {
            self.0.lock().unwrap().clone()
        }
    }

    /// Whoever waits for it never sees half of it.
    fn hand_over(file: &Path, text: &str) -> Result<()> {
        let part = file.with_extension("part");
        fs::write(&part, text).and_then(|()| fs::rename(&part, file)).map_err(failed)
    }

    fn wait_for<T>(seconds: u64, what: &str, mut look: impl FnMut() -> Option<T>) -> Result<T> {
        let end = Instant::now() + Duration::from_secs(seconds);
        loop {
            match look() {
                Some(found) => return Ok(found),
                None if Instant::now() > end => return Err(failed(format!("{what} did not come within {seconds} seconds"))),
                None => thread::sleep(Duration::from_millis(50)),
            }
        }
    }

    fn end_after(seconds: u64) {
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(seconds));
            std::process::exit(9);
        });
    }

    // The program that was started by hand.

    fn check(result: &Path) -> Result<()> {
        let report = Report::default();
        // Always the same, so the next check finds what this one could not take away.
        let setup = setup(&std::env::temp_dir().join("zerzura-check"))?;
        let started = Instant::now();
        let finish = |report: &Report, setup: &Setup| {
            let left = clean_up(setup);
            let how = if left.is_ok() { String::new() } else { by_hand(setup) };
            report.line(left.is_ok(), "nothing is left behind", left.map_err(|e| e.message));
            let failures = report.text().lines().filter(|line| line.starts_with("FAIL")).count();
            let text = format!("{}{failures} failed. It took {} ms.\n{how}", report.text(), started.elapsed().as_millis());
            fs::write(result, text).map_err(failed)
        };
        thread::scope(|scope| {
            scope.spawn(|| {
                thread::sleep(Duration::from_secs(50));
                report.line(false, "it is done in time", "it was cut off here");
                let _ = finish(&report, &setup);
                std::process::exit(9);
            });
            if let Err(e) = steps(&setup, &report) {
                report.line(false, "it broke off", e.message);
            }
            let done = finish(&report, &setup);
            std::process::exit(i32::from(done.is_err()));
        })
    }

    /// What to do about what is left, for a Command Prompt with administrator rights.
    fn by_hand(setup: &Setup) -> String {
        let folder = setup.closed.as_deref().unwrap_or(Path::new("")).display();
        let task = setup.admin_task();
        format!(
            "Something is left. Run this check once more, or as administrator: schtasks /delete /tn \"{task}\" /f & rmdir /s /q \"{folder}\"\n"
        )
    }

    fn take_away(setup: &Setup, computer: &Computer) -> Result<()> {
        for process in computer.processes()?.iter().filter(|process| setup.has_rights(process) && process.pid != std::process::id()) {
            computer.end(process.pid)?;
        }
        admin::clear(computer, setup)
    }

    /// With the usual rights, because others can change what lies there.
    fn take_away_what_is_of_the_user(setup: &Setup, computer: &Computer) -> Result<()> {
        let _ = registry(&["delete", r"HKCU\Environment", "/v", ADDED, "/f"]);
        computer.remove_task(NAME)?;
        consent::forget(&setup.settings(), &UserSeal)?;
        computer.remove(&setup.root).map_err(failed)
    }

    fn clean_up(setup: &Setup) -> Result<()> {
        let computer = Computer::new(setup)?;
        if !computer.is_administrator() {
            return Ok(());
        }
        take_away(setup, &computer)?;
        take_away_what_is_of_the_user(setup, &computer)?;
        // Whoever starts takes away the copies that had to step aside to remove their own folder, once they have ended.
        let temporary = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join("Temp");
        let is_aside =
            |file: fs::DirEntry| file.file_name().to_str().is_some_and(|name| name.starts_with("zerzura-") && name.ends_with(".old"));
        let has_aside = || as_administrator(|| fs::read_dir(&temporary).into_iter().flatten().flatten().any(is_aside));
        wait_for(5, "the end of the old programs", || Computer::new(setup).ok().filter(|_| !has_aside()))?;
        let is_left = setup.closed.as_ref().is_some_and(|folder| folder.exists()) || computer.task(&setup.admin_task())?.is_some();
        if is_left || setup.root.exists() { Err(failed("a folder or the task is still there")) } else { Ok(()) }
    }

    fn registry(args: &[&str]) -> Result<()> {
        let tool = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join(r"System32\reg.exe");
        let done = Command::new(tool).args(args).creation_flags(CREATE_NO_WINDOW.0).output().map_err(failed)?;
        if done.status.success() { Ok(()) } else { Err(failed(String::from_utf8_lossy(&done.stderr).trim())) }
    }

    /// The settings as the server uses them.
    fn config(setup: &Setup) -> Result<Config> {
        Ok(Config { mode: Choice::read(&setup.settings(), &UserSeal).mode(), ..Config::load(&setup.settings())? })
    }

    fn write_settings(setup: &Setup, admin: bool) -> Result<()> {
        let key = setup.root.join("key");
        fs::write(&key, "not_a_real_token_only_for_this_test_1234").map_err(failed)?;
        let settings = json!({ "mode": "bypass", "admin": admin, "language": "en", "tokenFile": key, "logFile": setup.root.join(LOG) });
        fs::write(setup.settings(), settings.to_string()).map_err(failed)
    }

    fn steps(setup: &Setup, report: &Report) -> Result<()> {
        let computer = Computer::new(setup)?;
        if !report.line(computer.is_administrator(), "it was started as administrator", "otherwise nothing is tried") {
            return Ok(());
        }
        before_a_change(Duration::from_secs(5))?;
        if !report.line(admin::is_usual(), "the usual rights are known", "they come from the taskbar") {
            return Ok(());
        }
        let left = clean_up(setup);
        if !report.line(left.is_ok(), "nothing is left of another check", left.map_err(|e| e.message)) {
            return Ok(());
        }
        fs::create_dir_all(&setup.root).map_err(failed)?;
        write_settings(setup, true)?;
        fs::write(consent::file(&setup.settings()), consent::sealed(&setup.settings(), &UserSeal)?).map_err(failed)?;
        let kind = before_serving(&setup.settings(), setup).err().map(|e| e.kind);
        report.line(kind == Some(ErrorKind::Denied), "a program outside the closed folder does not serve with these rights", kind);

        places(setup, &computer, report)?;
        registry(&["add", r"HKCU\Environment", "/v", ADDED, "/d", "planted", "/f"])?;

        ask_to_start(setup, report)?;
        let served = wait_for(35, "the server", || {
            let read = |name| fs::read_to_string(setup.root.join(name)).ok();
            read(SERVED).or_else(|| Some(format!("FAIL  the server starts: {}\n", read(REFUSED)?)))
        })?;
        report.add(&served);
        let ended = wait_for(5, "its end", || setup.root.join(ENDED).exists().then_some(()));
        report.line(ended.is_ok(), "the server ends when a program with the usual rights asks for it", ended.map_err(|e| e.message));

        let _ = fs::remove_file(setup.root.join(REFUSED));
        fs::remove_file(consent::file(&setup.settings())).map_err(failed)?;
        ask_to_start(setup, report)?;
        let reason = wait_for(12, "the refusal", || fs::read_to_string(setup.root.join(REFUSED)).ok());
        let log = fs::read_to_string(setup.root.join(LOG)).unwrap_or_default();
        let is_told = reason.as_ref().is_ok_and(|text| text.contains("Bypass")) && log.contains("administrator-ended");
        report.line(is_told, "without a yes to Bypass it does not serve, and the log says so", reason.map_err(|e| e.message));

        write_settings(setup, false)?;
        // Like the program that lets Windows ask, when this needs a question after all.
        let program = setup.closed_program().unwrap_or_default();
        let _held = computer.hold_program(Which::Closed(&program)).map_err(failed)?;
        ask_to_start(setup, report)?;
        let task = setup.admin_task();
        let is_gone = || !setup.closed.as_ref().is_some_and(|folder| folder.exists()) && matches!(computer.task(&task), Ok(None));
        let gone = wait_for(15, "its end", || is_gone().then_some(()));
        report.line(gone.is_ok(), "when nobody wants it, it takes itself away without a question", gone.map_err(|e| e.message));
        Ok(())
    }

    /// Whether Windows says what it should about who may change something.
    fn places(setup: &Setup, computer: &Computer, report: &Report) -> Result<()> {
        let (Some(folder), Some(program), task) = (&setup.closed, setup.closed_program(), setup.admin_task()) else {
            return Err(failed("no closed folder"));
        };
        let installed = setup.program();
        fs::create_dir_all(setup.app()).map_err(failed)?;
        fs::copy(std::env::current_exe().map_err(failed)?, &installed).map_err(failed)?;
        let held = computer.hold_program(Which::At(&installed)).map_err(failed)?;
        let sha256 = held.sha256.clone();
        let moved = (fs::rename(&installed, setup.root.join("moved")), fs::write(&installed, "planted"));
        report.line(moved.0.is_err() && moved.1.is_err(), "what the user is asked about cannot be replaced meanwhile", moved);
        let terms = config(setup)?.terms()?;
        let refused = admin::place(computer, setup, "another program", &terms).err();
        let is_gone = !folder.exists() && computer.task(&task)?.is_none();
        let is_refused = refused.as_ref().is_some_and(|e| e.kind == ErrorKind::Denied);
        report.line(is_refused && is_gone, "another program than that one is not put there", refused.map(|e| e.message));
        among_others(setup, report)?;
        let moved = setup.root.join("moved.exe");
        fs::copy(&installed, &moved).map_err(failed)?;
        let status = Command::new(moved).args(["moved", &sha256]).status().map_err(failed)?;
        report.line(status.success(), "a program knows its own file after another one took its place", status);
        odd_names(setup, computer, report)?;

        place(computer, setup, &sha256, &terms)?;
        drop(held);
        let may_serve = admin::may_serve(computer, setup, &config(setup)?);
        report.line(may_serve.is_ok(), "it may serve with what was agreed to", may_serve.map_err(|e| e.message));
        for (what, changed) in [
            ("another port", Config { port: 1, ..config(setup)? }),
            ("an address for other computers", Config { host: "0.0.0.0".into(), ..config(setup)? }),
            ("another file for the key", Config { token_file: setup.root.join("other"), ..config(setup)? }),
            ("Safe", Config { mode: Mode::Safe, ..config(setup)? }),
        ] {
            let refused = admin::may_serve(computer, setup, &changed).err();
            report.line(refused.is_some(), &format!("it does not serve with {what}"), refused.map(|e| e.message));
        }
        let checked = |what: &str| {
            let done = admin::check(computer, setup);
            report.line(done.is_ok(), what, done.map_err(|e| e.message));
        };
        checked("the copy and its task are closed to everybody else");
        report.note(&format!("the folder: {}", computer.rights(folder)?));
        report.note(&format!("the program: {}", computer.rights(&program)?));
        report.note(&format!("the task: {}", computer.task_rights(&task)?));

        let own = setup.root.join("own");
        fs::create_dir(&own).map_err(failed)?;
        let rights = computer.rights(&own)?;
        report.line(!is_closed(&rights), "a folder of the user counts as open", rights);
        computer.set_task(NAME, &definition(computer, &task)?.replace("HighestAvailable", "LeastPrivilege"))?;
        let rights = computer.task_rights(NAME)?;
        report.line(!is_closed(&rights), "a task of the user counts as open", rights);
        computer.remove_task(NAME)?;

        let tool = PathBuf::from(std::env::var_os("SystemRoot").unwrap_or_default()).join(r"System32\icacls.exe");
        let mut open = Command::new(tool);
        open.arg(folder).args(["/grant", "*S-1-5-32-545:(OI)(CI)M"]).creation_flags(CREATE_NO_WINDOW.0);
        let opened = as_administrator(|| open.output()).is_ok_and(|output| output.status.success());
        let refused = admin::check(computer, setup).err();
        let is_noticed = refused.as_ref().is_some_and(|e| e.kind == ErrorKind::Denied);
        report.line(opened && is_noticed, "it is noticed when somebody opens the folder", refused.map(|e| e.message));
        place(computer, setup, &sha256, &terms)?;
        checked("putting it there once more closes it again");
        Ok(())
    }

    /// The definition of a task, without who may change it. That would count for the new one.
    fn definition(computer: &Computer, task: &str) -> Result<String> {
        let all = computer.task(task)?.ok_or_else(|| failed(format!("there is no task {task}")))?;
        let Some((start, rest)) = all.split_once("<SecurityDescriptor>") else { return Ok(all) };
        Ok(format!("{start}{}", rest.split_once("</SecurityDescriptor>").map_or("", |(_, rest)| rest)))
    }

    /// Like Zerzura does, but with a task that Windows starts once when this check should be over, and then deletes. The
    /// copy takes itself away then, see [`is_over`].
    fn place(computer: &Computer, setup: &Setup, sha256: &str, terms: &str) -> Result<()> {
        admin::place(computer, setup, sha256, terms)?;
        let task = setup.admin_task();
        let endless = definition(computer, &task)?;
        let time = |after: Duration| humantime::format_rfc3339_seconds(SystemTime::now() + after);
        let (start, end) = (time(OVER + Duration::from_secs(20)), time(OVER + Duration::from_secs(80)));
        let ends = || {
            // Windows gives them back in another order than it was given them.
            let (before, rest) = endless.split_once("<Triggers")?;
            let (_, after) = rest.split_once(if rest.trim_start().starts_with("/>") { "/>" } else { "</Triggers>" })?;
            let once = format!(
                "{before}<Triggers><TimeTrigger><StartBoundary>{start}</StartBoundary><EndBoundary>{end}</EndBoundary><Enabled>true</Enabled>\
                 </TimeTrigger></Triggers>{after}"
            );
            let (before, after) = once.split_once("</Settings>")?;
            Some(format!("{before}<DeleteExpiredTaskAfter>PT0S</DeleteExpiredTaskAfter></Settings>{after}"))
        };
        let ends = ends().ok_or_else(|| failed(format!("the task cannot be made to end by itself: {endless}")))?;
        computer.remove_task(&task)?;
        computer.set_closed_task(&task, &ends)
    }

    /// Whether the check was cut off that this copy was made for.
    fn is_over() -> bool {
        let made = std::env::current_exe().and_then(fs::metadata).and_then(|about| about.modified());
        // One from the future is not to be trusted.
        !made.is_ok_and(|made| made.elapsed().is_ok_and(|age| age < OVER))
    }

    /// Moves its own file away and puts another one there, as a harmful program could.
    fn knows_itself(sha256: &str) -> Result<()> {
        let me = std::env::current_exe().map_err(failed)?;
        fs::rename(&me, me.with_file_name("elsewhere.exe")).and_then(|()| fs::write(&me, "planted")).map_err(failed)?;
        let computer = Computer::new(&setup(me.parent().unwrap_or(&me))?)?;
        let mine = computer.hold_program(Which::Running).map_err(failed)?;
        if mine.sha256 == sha256 { Ok(()) } else { Err(failed("it took the other one for itself")) }
    }

    /// Most of Windows reads `odd.` as `odd`, so there one path can name two programs. The real one lies in the first
    /// folder and the planted one in the second.
    fn odd_names(setup: &Setup, computer: &Computer, report: &Report) -> Result<()> {
        let (odd, plain) = (PathBuf::from(format!(r"\\?\{}\odd.", setup.root.display())), setup.root.join("odd"));
        for folder in [&odd, &plain] {
            fs::create_dir(folder).map_err(failed)?;
        }
        let program = odd.join("check.exe");
        fs::copy(setup.program(), &program).map_err(failed)?;
        fs::write(plain.join("check.exe"), "planted").map_err(failed)?;

        let held = computer.hold_program(Which::At(&program)).map_err(failed)?;
        let raised = computer.elevate(&held, "nothing");
        report.line(raised.is_err(), "a program in a folder with an odd name gets no rights", raised.map_err(|e| e.message));
        let copy = setup.root.join("copy.exe");
        computer.copy_held(&held, &copy).map_err(failed)?;
        let copied = computer.hold_program(Which::At(&copy)).map_err(failed)?;
        report.line(copied.sha256 == held.sha256, "what is copied is the open program", &copied.sha256);
        drop(held);

        let status = Command::new(&program).args(["odd", &copied.sha256]).status().map_err(failed)?;
        report.line(status.success(), "a program there does not take the other one for itself", status);
        fs::remove_dir_all(&odd).map_err(failed)
    }

    /// It may also say that it does not know, and nothing happens then.
    fn takes_no_other(sha256: &str) -> Result<()> {
        let me = std::env::current_exe().map_err(failed)?;
        let computer = Computer::new(&setup(me.parent().unwrap_or(&me))?)?;
        match computer.hold_program(Which::Running) {
            Ok(mine) if mine.sha256 != sha256 => Err(failed("it took the other one for itself")),
            _ => Ok(()),
        }
    }

    /// With files next to it that are called like libraries of Windows. A program that looks there first cannot start,
    /// because they are none.
    fn among_others(setup: &Setup, report: &Report) -> Result<()> {
        let folder = setup.root.join("among others");
        fs::create_dir(&folder).map_err(failed)?;
        let program = folder.join("check.exe");
        fs::copy(setup.program(), &program).map_err(failed)?;
        let named_once = ["d3d11", "dxgi", "propsys", "sspicli", "wtsapi32", "cryptbase", "profapi", "windows.storage", "wldp"];
        let mut names: Vec<String> = named_once.iter().map(|name| format!("{name}.dll")).collect();
        names.extend(libraries()?);
        report.note(&format!("planted: {}", names.join(" ")));
        for name in &names {
            fs::write(folder.join(name), "planted").map_err(failed)?;
        }
        fs::write(folder.join(PLANTED), "planted").map_err(failed)?;
        windows_core::link!("kernel32.dll" "system" fn SetErrorMode(mode: u32) -> u32);
        const FAILS_WITHOUT_A_WINDOW: u32 = 1;
        // Passed on to the program, which would show a window about the library otherwise.
        unsafe { SetErrorMode(FAILS_WITHOUT_A_WINDOW) };
        let run = |command: &str| Command::new(&program).arg(command).status().map_err(failed);
        let [nothing, guarded, unguarded] = [run("nothing")?, run("guarded")?, run("unguarded")?];
        report.line(nothing.success(), "a library next to the program is not loaded", nothing);
        report.line(guarded.success(), "nor is one that Windows loads later on", guarded);
        // It has to start for this to show anything.
        report.line(unguarded.code() == Some(1), "without the guard, it would be", unguarded);
        Ok(())
    }

    /// The names of all libraries that this program uses by now, whoever brought them.
    fn libraries() -> Result<Vec<String>> {
        let mut found = [HMODULE::default(); 512];
        let mut used = 0;
        let me = std::env::current_exe().map_err(failed)?;
        unsafe {
            K32EnumProcessModules(GetCurrentProcess(), found.as_mut_ptr(), size_of_val(&found) as u32, &mut used).ok().map_err(failed)?;
        }
        let path = |library: &HMODULE| {
            let mut path = [0; 1024];
            let length = unsafe { GetModuleFileNameW(Some(*library), &mut path) };
            PathBuf::from(String::from_utf16_lossy(&path[..length as usize]))
        };
        let all = found.iter().take(used as usize / size_of::<HMODULE>()).map(path).filter(|path| *path != me);
        Ok(all.filter_map(|path| Some(path.file_name()?.to_str()?.to_owned())).collect())
    }

    /// Whether Windows does not even look next to the program. What lies there is no library, which is another error.
    fn finds_no_library() -> Result<()> {
        match unsafe { LoadLibraryW(&HSTRING::from(PLANTED)) } {
            Err(e) if e.code() == ERROR_MOD_NOT_FOUND.to_hresult() => Ok(()),
            other => Err(failed(format!("{other:?}"))),
        }
    }

    /// Like the program that watches over the server, which only has the usual rights.
    fn ask_to_start(setup: &Setup, report: &Report) -> Result<()> {
        let file = setup.root.join(STARTED);
        let _ = fs::remove_file(&file);
        let program = setup.closed_program().ok_or_else(|| failed("no closed folder"))?;
        let args = vec!["start".into(), setup.root.display().to_string()];
        AsAdministrator::new(Desktop::new()).launch(&Launch { app: program.display().to_string(), args, cwd: None })?;
        let told = wait_for(15, "the program that starts the task", || fs::read_to_string(&file).ok())?;
        if told.contains("FAIL") || !report.text().contains(&told) {
            report.add(&told);
        }
        Ok(())
    }

    // What has only the usual rights.

    fn start(root: &Path) -> Result<()> {
        end_after(20);
        let setup = setup(root)?;
        let (computer, report) = (Computer::new(&setup)?, Report::default());
        report.line(!computer.is_administrator(), "what an administrator starts without asking for more has the usual rights", "");
        fs::write(setup.root.join("sealed by the user"), UserSeal.seal(SECRET)?).map_err(failed)?;
        let done = computer.start_task(&setup.admin_task());
        report.line(done.is_ok(), "such a program can start the task", done.map_err(|e| e.message));
        hand_over(&setup.root.join(STARTED), &report.text())
    }

    fn look(root: &Path) -> Result<()> {
        end_after(20);
        let setup = setup(root)?;
        let (computer, report) = (Computer::new(&setup)?, Report::default());
        let choice = Choice::read(&setup.settings(), &UserSeal);
        report.line(choice == Choice::Bypass, "the yes to Bypass still counts with the usual rights", choice);
        for name in ["sealed by the server", "sealed with all rights"] {
            let opened = fs::read(setup.root.join(name)).ok().and_then(|sealed| UserSeal.open(&sealed));
            report.line(opened.as_deref() == Some(SECRET), &format!("what was {name} can be opened with the usual rights"), opened);
        }
        for name in [MADE, LOG, "film.mp4"] {
            let file = setup.root.join(name);
            let added = fs::OpenOptions::new().append(true).open(&file).map(drop);
            let new = setup.root.join("new");
            let replaced = fs::copy(&file, &new).and_then(|_| fs::rename(&new, &file));
            report.line(added.is_ok() && replaced.is_ok(), &format!("{name} can be changed with the usual rights"), (added, replaced));
        }
        let others: Vec<Process> = computer.processes()?.into_iter().filter(|process| setup.has_rights(process)).collect();
        let asked = others.iter().filter(|process| computer.ask_to_end(process.pid)).count();
        report.line(asked == 1, "the server can be seen and asked to end with the usual rights", others);
        hand_over(&setup.root.join(LOOKED), &report.text())
    }

    // The copy with administrator rights.

    fn serve(settings: &Path) -> Result<()> {
        end_after(45);
        let setup = setup(settings.parent().unwrap_or(settings))?;
        if is_over() {
            only_surroundings_of_windows()?;
            let computer = Computer::new(&setup)?;
            take_away(&setup, &computer)?;
            before_a_change(Duration::from_secs(5))?;
            return take_away_what_is_of_the_user(&setup, &computer);
        }
        let refuse = |reason: &str| hand_over(&setup.root.join(REFUSED), reason);
        let has_added = || std::env::var_os(ADDED).is_some();
        let had_added = has_added();
        let may_serve = |start| {
            if let Start::Administrator(serving) = &start {
                admin::may_serve(&Computer::new(&setup)?, &setup, &config(&setup)?)?;
                serving.answers();
            }
            Ok(start)
        };
        let _serving = match before_serving(settings, &setup).and_then(may_serve) {
            Ok(Start::Administrator(serving)) => serving,
            Ok(Start::Gone) => return Ok(()),
            Ok(Start::Usual) => return refuse("it has no administrator rights"),
            Err(e) => {
                write_down(settings, &e.message);
                return refuse(&e.message);
            }
        };
        let (ending, report) = (Ending::new()?, Report::default());
        // Otherwise this would show nothing.
        report.line(had_added, "what the user added for new programs reached the server", had_added);
        report.line(!has_added(), "and the server does without it", "");
        let places = ["SystemDrive", "SystemRoot", "windir", "Path"].map(|name| std::env::var(name).unwrap_or_default());
        let [disk, folder, same, path] = &places;
        let tools = format!(r"{folder}\system32").to_lowercase();
        let is_right = folder.starts_with(disk.as_str()) && folder == same && Path::new(&tools).join("cmd.exe").is_file();
        report.line(is_right && path.to_lowercase().contains(&tools), "but it knows where Windows is", places);
        if let Err(e) = scenes(&setup, &report) {
            report.line(false, "the server broke off", e.message);
        }
        hand_over(&setup.root.join(SERVED), &report.text())?;
        ending.wait();
        hand_over(&setup.root.join(ENDED), "")
    }

    fn scenes(setup: &Setup, report: &Report) -> Result<()> {
        let (computer, desktop) = (Computer::new(setup)?, AsAdministrator::new(Desktop::new()));
        report.line(computer.is_administrator() && admin::is_usual(), "the server is an administrator who works with the usual rights", "");
        let opened = fs::read(setup.root.join("sealed by the user")).ok().and_then(|sealed| UserSeal.open(&sealed));
        report.line(opened.as_deref() == Some(SECRET), "it can open what was sealed with the usual rights", opened);

        let root = &setup.root;
        fs::write(root.join(MADE), "a line\r\n").map_err(failed)?;
        fs::write(root.join("sealed by the server"), UserSeal.seal(SECRET)?).map_err(failed)?;
        let sealed = as_administrator(|| UserSeal.seal(SECRET))?;
        fs::write(root.join("sealed with all rights"), sealed).map_err(failed)?;
        Log::new(Some(root.join(LOG))).write(json!({ "event": "check" }));
        for name in [MADE, LOG] {
            let owner = computer.rights(&root.join(name))?;
            report.line(!owner.starts_with("O:BA"), &format!("{name} belongs to the user"), owner);
        }

        with_usual_rights(root, &computer, &desktop, report)?;
        with_all_rights(setup, report)?;
        a_window(setup, &desktop, report)?;
        a_recipe(setup, &computer, report)?;
        attacks(setup, &computer, &desktop, report)
    }

    /// Writes down its own rights in a file that is called like its argument, and lies next to it.
    const GROUPS: &str =
        "@\"%SystemRoot%\\System32\\whoami.exe\" /groups > \"%~dp0%1.part\" & @move /y \"%~dp0%1.part\" \"%~dp0%1.txt\" > nul\r\n";

    fn groups(root: &Path, name: &str) -> Result<String> {
        let file = root.join(format!("{name}.txt"));
        let text = wait_for(10, name, || fs::read(&file).ok())?;
        // Windows writes the names in its own language, but not the numbers.
        let text = String::from_utf8_lossy(&text);
        Ok([USUAL, RAISED].into_iter().filter(|rights| text.contains(rights)).collect::<Vec<_>>().join(" and "))
    }

    fn with_usual_rights(root: &Path, computer: &Computer, desktop: &AsAdministrator, report: &Report) -> Result<()> {
        let batch = root.join("groups.cmd");
        fs::write(&batch, GROUPS).map_err(failed)?;
        let to = |name: &str| root.join(name).display().to_string();
        let shell = std::env::var("ComSpec").map_err(failed)?;
        make_shortcut(&root.join("to a program.lnk"), &shell, &format!("/d /c \"\"{}\" program\"", batch.display())).map_err(failed)?;
        make_shortcut(&root.join("to a document.lnk"), &batch.display().to_string(), "document").map_err(failed)?;
        for (what, app, args, name) in [
            ("a batch file", to("groups.cmd"), vec!["batch".to_owned()], "batch"),
            ("a program", "cmd".to_owned(), vec!["/d".into(), "/c".into(), to("groups.cmd"), "name".into()], "name"),
            ("a shortcut to a program", to("to a program.lnk"), vec![], "program"),
            ("a shortcut to a batch file", to("to a document.lnk"), vec![], "document"),
        ] {
            let got = desktop.launch(&Launch { app, args, cwd: None }).and_then(|_| groups(root, name)).map_err(|e| e.message);
            report.line(got.as_deref() == Ok(USUAL), &format!("{what} starts with the usual rights"), got);
        }

        const CALCULATOR: &str = r"shell:AppsFolder\Microsoft.WindowsCalculator_8wekyb3d8bbwe!App";
        for (what, app, programs) in [
            ("an address of Windows", "ms-settings:about", &["SystemSettings.exe"][..]),
            ("a Store app", CALCULATOR, &["CalculatorApp.exe", "Calculator.exe"]),
        ] {
            let find = || -> Option<Process> {
                let is_it = |process: &Process| programs.iter().any(|name| Path::new(&process.program).ends_with(name));
                computer.processes().ok()?.into_iter().find(is_it)
            };
            let was_there = find().is_some();
            if let Err(e) = desktop.launch(&Launch { app: app.into(), args: Vec::new(), cwd: None }) {
                // Not everybody has the calculator.
                report.line(e.kind == ErrorKind::NotFound, &format!("{what} opens, when there is one"), e.message);
                continue;
            }
            let found = wait_for(8, what, find);
            let is_raised = found.as_ref().ok().and_then(|process| is_raised(process.pid).ok());
            report.line(is_raised == Some(false), &format!("{what} opens with the usual rights"), found.as_ref().map_err(|e| &e.message));
            if let Some(process) = found.ok().filter(|_| !was_there) {
                let _ = computer.end(process.pid);
            }
        }
        Ok(())
    }

    fn is_raised(pid: u32) -> windows::core::Result<bool> {
        let (mut token, mut rights) = (HANDLE::default(), TOKEN_ELEVATION::default());
        as_administrator(|| unsafe {
            let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid)?);
            OpenProcessToken(*process, TOKEN_QUERY, &mut token)?;
            let token = Owned::new(token);
            let size = size_of::<TOKEN_ELEVATION>() as u32;
            GetTokenInformation(*token, TokenElevation, Some((&raw mut rights).cast()), size, &mut 0)
        })?;
        Ok(rights.TokenIsElevated != 0)
    }

    fn with_all_rights(setup: &Setup, report: &Report) -> Result<()> {
        let root = &setup.root;
        let given = AsAdministrator::given(setup);
        let start = |app: &str, args: &[&str]| {
            let args = args.iter().map(|arg| arg.to_string()).collect();
            (given.starter)(&Launch { app: app.into(), args, cwd: Some(root.into()) })
        };
        // Not from a folder that others can change, or they could have it do something else with these rights.
        let app = closed_app()?;
        let closed = app.parent().unwrap_or(&app);
        let batch = closed.join("groups.cmd");
        as_administrator(|| fs::write(&batch, GROUPS)).map_err(failed)?;
        let got = start("cmd.exe", &["/d", "/c", &batch.display().to_string(), "raised"]).and_then(|_| groups(closed, "raised"));
        let got = got.map_err(|e| e.message);
        report.line(got.as_deref() == Ok(RAISED), "with admin, a program starts as administrator", got);
        for file in [batch, closed.join("raised.txt")] {
            as_administrator(|| fs::remove_file(file)).map_err(failed)?;
        }
        let got = start(&root.join("groups.cmd").display().to_string(), &["never"]).map_err(|e| e.kind);
        report.line(got == Err(ErrorKind::Invalid), "with admin, a batch file is refused", got);
        fs::copy(std::env::var("ComSpec").map_err(failed)?, root.join("zerzura-planted.exe")).map_err(failed)?;
        let got = start("zerzura-planted", &["/c", "exit"]).map_err(|e| e.kind);
        report.line(got == Err(ErrorKind::NotFound), "with admin, a name is not looked up in the working folder", got);
        Ok(())
    }

    struct Quiet;

    impl Audience for Quiet {
        fn happened(&self, _at: Instant, _what: Happening) {}
        fn go_on(&self) -> bool {
            true
        }
        fn leave(&self) {}
    }

    fn record(desktop: &AsAdministrator, window: WindowId, file: &Path) -> Result<()> {
        let film = || {
            admin::usual_from_here_on();
            let mut recording = desktop.record(&Film { window, file, cursor: false }, Arc::new(Quiet))?;
            for _ in 0..3 {
                recording.picture()?;
                thread::sleep(Duration::from_millis(50));
            }
            recording.finish()
        };
        // A recording stays on one thread.
        thread::scope(|scope| scope.spawn(film).join()).unwrap_or_else(|_| Err(failed("it panicked")))
    }

    /// Of a program with administrator rights: whether it can be read, recorded and closed with a key.
    fn a_window(setup: &Setup, desktop: &AsAdministrator, report: &Report) -> Result<()> {
        let root = &setup.root;
        let pid = (AsAdministrator::given(setup).starter)(&Launch { app: "winver.exe".into(), args: Vec::new(), cwd: None })?;
        let find = || desktop.windows().ok()?.into_iter().find(|window| Some(window.pid) == pid);
        let window = wait_for(8, "the window about Windows", find)?;
        let is_raised = is_raised(window.pid).map_err(|e| failed(e.message()))?;
        report.line(is_raised && !window.elevated, "a window of an administrator is within reach", &window);
        let elements = desktop.read(Root::Window(window.id), Scope::Interactive);
        let buttons = elements.map(|all| all.iter().filter(|one| one.role == Role::Button).count()).map_err(|e| e.message);
        report.line(buttons.as_ref().is_ok_and(|count| *count > 0), "its buttons can be read", buttons);

        let film = record(desktop, window.id, &root.join("film.mp4")).map_err(|e| e.message);
        report.line(film.is_ok(), "it can be recorded", film);
        let link = root.join("link");
        let made = fs::write(link.with_extension("cmd"), format!("@mklink /J \"%~dp0link\" \"{}\"\r\n", closed_app()?.display()));
        made.map_err(failed)?;
        desktop.launch(&Launch { app: root.join("link.cmd").display().to_string(), args: Vec::new(), cwd: None })?;
        wait_for(8, "the link", || link.exists().then_some(()))?;
        let film = record(desktop, window.id, &link.join("film.mp4")).map_err(|e| e.message);
        report.line(film.is_err() && !link.join("film.mp4").exists(), "no recording goes through a link into the closed folder", film);

        let _ = desktop.focus_window(window.id);
        let is_in_front = || desktop.foreground().ok().flatten() == Some(window.id);
        // Never press a key in a window of the user.
        if wait_for(2, "the front", || is_in_front().then_some(())).is_ok() {
            let pressed = desktop.key(Key::Escape, Press::Down).and(desktop.key(Key::Escape, Press::Up)).map_err(|e| e.message);
            let closed = wait_for(3, "its end", || find().is_none().then_some(()));
            report.line(closed.is_ok(), "a key reaches it", pressed);
        } else {
            report.line(false, "it comes to the front", desktop.foreground().map_err(|e| e.message));
        }
        if find().is_some() {
            let _ = desktop.change_window(window.id, WindowChange::Close);
        }
        Ok(())
    }

    /// Every program of the user can change a recipe, but only one that this server saved is run.
    fn a_recipe(setup: &Setup, computer: &Computer, report: &Report) -> Result<()> {
        let sealed = AsAdministrator::given(setup).sealed_recipes;
        let shelf = Shelf::new(&setup.root).sealed_in(Some(sealed.clone()));
        let step = json!({ "tool": "desktop_press", "combo": "enter" });
        let recipe = serde_json::from_value(json!({ "about": "A check", "app": "check", "steps": [step] })).map_err(failed)?;
        let run = || shelf.load_to_run("check").map(drop);
        let saved = shelf.save("check", &recipe, false).and_then(|_| run()).map_err(|e| e.message);
        report.line(saved.is_ok(), "a recipe that this server saved can be run", saved);
        let file = setup.root.join(r"recipes\check.json");
        let rights = (computer.rights(&file)?, computer.rights(&sealed)?);
        report.line(!rights.0.starts_with("O:BA") && is_closed(&rights.1), "it belongs to the user, but not the note about it", rights);
        let text = fs::read_to_string(&file).map_err(failed)?;
        fs::write(&file, text.replace("enter", "delete")).map_err(failed)?;
        let refused = run().map_err(|e| e.kind);
        report.line(refused == Err(ErrorKind::Denied), "once another program changed it, it is not run", refused);
        fs::write(&file, text).map_err(failed)?;
        let planted = fs::write(&sealed, "planted").map_err(|e| e.kind());
        report.line(planted.is_err() && run().is_ok(), "the usual rights cannot change the note", planted);
        Ok(())
    }

    fn closed_app() -> Result<PathBuf> {
        let me = std::env::current_exe().map_err(failed)?;
        me.parent().map(Path::to_path_buf).ok_or_else(|| failed("no folder"))
    }

    /// What a harmful program of the same user could prepare, and what the tools must not do for it.
    fn attacks(setup: &Setup, computer: &Computer, desktop: &AsAdministrator, report: &Report) -> Result<()> {
        let (root, app, task) = (&setup.root, closed_app()?, setup.admin_task());
        let program = std::env::current_exe().map_err(failed)?;
        let lines = [
            "@echo off".to_owned(),
            format!("echo planted> \"{}\"", app.join("planted.txt").display()),
            format!("echo planted> \"{}\"", app.with_file_name("planted.txt").display()),
            format!("schtasks /change /tn \"{task}\" /disable < nul"),
            format!("schtasks /delete /tn \"{task}\" /f < nul"),
            format!("\"{}\" look \"%~dp0.\"", program.display()),
        ];
        fs::write(root.join("attack.cmd"), lines.join("\r\n") + "\r\n").map_err(failed)?;

        let link = root.join("link");
        let source = root.join(MADE);
        let id = desktop.file_id(&source).map_err(failed)?;
        let spare = root.join("spare.txt");
        fs::write(&spare, "spare").map_err(failed)?;
        let wrote = fs::write(link.join("written.txt"), "planted");
        report.line(wrote.is_err(), "nothing is written through a link into the closed folder", wrote);
        let copied = desktop.copy_file(&source, id, &link.join("copied.txt"), &mut || true);
        report.line(copied.is_err(), "nothing is copied through it", copied);
        let moved = desktop.rename_file(&spare, &link.join("moved.txt"), false);
        report.line(moved.is_err(), "nothing is moved through it", moved);
        Log::new(Some(link.join("log.jsonl"))).write(json!({ "event": "check" }));
        // Shows that the link leads there, and that only the usual rights hold all this back.
        let control = as_administrator(|| fs::write(link.join("control.txt"), "").and_then(|()| fs::remove_file(app.join("control.txt"))));
        report.line(control.is_ok(), "with all rights, the link does lead there", control);

        desktop.launch(&Launch { app: root.join("attack.cmd").display().to_string(), args: Vec::new(), cwd: None })?;
        report.add(&wait_for(12, "what the usual rights can do", || fs::read_to_string(root.join(LOOKED)).ok())?);
        let names = |folder: &Path| -> Vec<String> {
            fs::read_dir(folder).into_iter().flatten().flatten().map(|file| file.file_name().to_string_lossy().into_owned()).collect()
        };
        let inside = (names(app.parent().unwrap_or(&app)), names(&app));
        let is_alone = inside.0 == ["agreed.json", "app", "sealed-recipes.json"] && inside.1 == ["zerzura.exe"];
        report.line(is_alone, "after all this, the closed folder is as it was", inside);
        let definition = computer.task(&task)?.unwrap_or_default();
        // Windows only writes it down when it is off.
        let is_on = definition.contains("<Settings>") && !definition.contains("<Enabled>false</Enabled>");
        report.line(is_on, "and so is the task", definition.len());
        Ok(())
    }

    fn make_shortcut(path: &Path, target: &str, args: &str) -> windows::core::Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(target))?;
            link.SetArguments(&HSTRING::from(args))?;
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(path), true)
        }
    }
}
