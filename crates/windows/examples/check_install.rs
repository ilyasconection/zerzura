//! Installs, updates, breaks and removes a small Zerzura of its own: `check_install.exe <result file>`.
//! It uses a folder in `%TEMP%`, a free port, and a task and an app entry called `Zerzura Check`, so a Zerzura that is
//! installed is left alone. Shows a few windows for a moment, takes less than a minute and removes everything again.
//! `check_install.exe <result file> "a window of another copy"` only installs, checks that part and cleans up.
#![cfg_attr(windows, windows_subsystem = "windows")]

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::cell::Cell;
    use std::fmt::Display;
    use std::fs;
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, ExitStatus};
    use std::sync::Arc;
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::Foundation::{HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Storage::FileSystem::GetShortPathNameW;
    use windows::Win32::System::ApplicationInstallationAndServicing::{ACTCTXW, ActivateActCtx, CreateActCtxW};
    use windows::Win32::System::Com::{CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx, IPersistFile};
    use windows::Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_SZ, RegGetValueW};
    use windows::Win32::UI::Controls::TDM_CLICK_BUTTON;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowExW, GetClassNameW, GetWindowRect, GetWindowTextW, GetWindowThreadProcessId, IDCANCEL, IsWindowVisible, PostMessageW,
    };
    use windows::core::{HSTRING, Interface, PCWSTR, w};
    use zerzura_core::config::Config;
    use zerzura_core::consent::{Choice, Seal, file as consent_file, forget, sealed};
    use zerzura_core::files::{found_needs_a_yes, needs_a_yes};
    use zerzura_core::install::{self, Changed, Pick, Process, Reply, Setup, System, Wishes, change_mode};
    use zerzura_core::mode::Mode;
    use zerzura_core::platform::{Point, Screen, WindowId};
    use zerzura_core::presence::{Answer, Presence, Question, State, StopHandler};
    use zerzura_core::program::is_zerzura;
    use zerzura_core::server::{Server, listen};
    use zerzura_core::session::Hub;
    use zerzura_core::{Cancel, Error, ErrorKind, Result, tools, update};
    use zerzura_windows::Desktop;
    use zerzura_windows::install::{Computer, Ending, UserSeal, finish, keep, show, updates};

    const NAME: &str = "Zerzura Check";
    const LIMIT: Duration = Duration::from_secs(56);
    /// Stands at the end of a program that has to be another version than this one.
    const MARK: &[u8] = b"zerzura check version ";
    const BROKEN: &str = "9.9.9";
    /// How the program with a window ends when nobody chose anything.
    const NO_MANIFEST: i32 = 7;
    const NOT_SHOWN: i32 = 8;
    const CLOSED: i32 = 9;

    /// This program is also the one that gets installed: it takes the same commands as the real one.
    pub fn main() {
        zerzura_core::mark_program!();
        let args: Vec<String> = std::env::args().skip(1).collect();
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let result = match args[..] {
            ["keep", "--config", file] => keep(Path::new(file), Some(&setup(Path::new(file).parent().unwrap_or(Path::new(file))))),
            // Started by the program above, when an installation broke off.
            ["finish"] => in_own_folder().and_then(|root| finish(&setup(&root)).map(drop)),
            // Asks something that nobody answers.
            ["box"] => {
                let choices = vec![("Yes", "Part of a check. Nothing happens."), ("No", "Also nothing.")];
                let pick = Pick { title: NAME, text: "This window closes by itself.".into(), choices, warning: false };
                // A program without the manifest gets a library that cannot show it.
                let folder = std::env::current_exe().ok().and_then(|me| Some(me.parent()?.to_owned())).unwrap_or_default();
                if use_manifest(&folder).is_err() {
                    std::process::exit(NO_MANIFEST);
                }
                let shown = Instant::now();
                let choice = show(&pick, Duration::from_secs(10));
                let without = if shown.elapsed() < Duration::from_millis(300) { NOT_SHOWN } else { CLOSED };
                std::process::exit(choice.map_or(without, |choice| choice as i32));
            }
            ["serve", "--config", file] => serve(Path::new(file)),
            // Started by the server, from the folder for updates.
            ["install", "--quiet"] => in_own_folder().and_then(|root| tell(&root, |setup| install_as(setup).map(drop))),
            ["install", root] => tell(Path::new(root), |setup| install_as(setup).map(drop)),
            ["uninstall"] => {
                in_own_folder().and_then(|root| tell(&root, |setup| install::uninstall(&Computer::new(setup)?, setup).map(drop)))
            }
            [result] => return check(Path::new(result), None),
            [result, part] => return check(Path::new(result), Some(part)),
            _ => Err(failed("Usage: check_install.exe <result file> [part]")),
        };
        if let Err(e) = result {
            eprintln!("{}", e.message);
            std::process::exit(1);
        }
    }

    fn failed(reason: impl Display) -> Error {
        Error::new(ErrorKind::Failed, reason.to_string())
    }

    fn version() -> String {
        let program = std::env::current_exe().and_then(fs::read).unwrap_or_default();
        let end = &program[program.len().saturating_sub(MARK.len() + 5)..];
        end.strip_prefix(MARK).map_or("1.0.0".into(), |version| String::from_utf8_lossy(version).into_owned())
    }

    fn setup(root: &Path) -> Setup {
        let version = version();
        let mut setup = Setup::new(root.into(), NAME, &version);
        setup.patience = Duration::from_secs(if version == BROKEN { 2 } else { 15 });
        setup
    }

    fn in_own_folder() -> Result<PathBuf> {
        let program = std::env::current_exe().map_err(failed)?;
        program.ancestors().nth(2).map(Path::to_path_buf).ok_or_else(|| failed("no folder"))
    }

    fn install_as(setup: &Setup) -> Result<Vec<String>> {
        install::install(&Computer::new(setup)?, setup, &Wishes::default())
    }

    fn outcome(root: &Path) -> PathBuf {
        root.with_file_name("outcome.txt")
    }

    /// Leaves behind how it went, for the check to read.
    fn tell(root: &Path, work: impl FnOnce(&Setup) -> Result<()>) -> Result<()> {
        let result = work(&setup(root));
        let text = result.as_ref().map_or_else(|e| e.message.clone(), |()| "done".into());
        fs::write(outcome(root), text).map_err(failed)?;
        result
    }

    /// Agrees to everything at once.
    struct Agrees;

    impl Presence for Agrees {
        fn on_stop(&self, _stop: StopHandler) {}
        fn show(&self, _state: State) -> Result<()> {
            Ok(())
        }
        fn is_visible(&self) -> bool {
            true
        }
        fn ask(&self, question: &Question, _cancel: &Cancel) -> Result<Answer> {
            Ok(Answer::Choice { choice: question.choices.first().cloned().unwrap_or_default(), text: None })
        }
    }

    fn serve(file: &Path) -> Result<()> {
        if version() == BROKEN {
            return Err(failed("This version is broken."));
        }
        let config = Config::load(file)?;
        let listener = listen(&config.host, config.port)?;
        let hub = Hub::new(config, Arc::new(Desktop::new()), Arc::new(Agrees), tools::all());
        if let Some(updates) = updates(&setup(file.parent().unwrap_or(file))) {
            let _ = hub.updates.set(updates);
        }
        let ending = Ending::new()?;
        let _server = Server::start(hub, listener).map_err(failed)?;
        ending.wait();
        Ok(())
    }

    struct Check {
        folder: PathBuf,
        setup: Setup,
        port: u16,
        computer: Computer,
    }

    impl Check {
        fn new() -> Result<Self> {
            let folder = std::env::temp_dir().join(format!("zerzura-check-{}", std::process::id()));
            let port = TcpListener::bind("127.0.0.1:0").and_then(|free| free.local_addr()).map_err(failed)?.port();
            let setup = setup(&folder.join("Zerzura"));
            fs::create_dir_all(&setup.root).map_err(failed)?;
            fs::create_dir_all(folder.join("source")).map_err(failed)?;
            let settings = json!({ "port": port, "mode": "safe", "language": "en", "source": folder.join("source"), "mine": [1] });
            fs::write(setup.settings(), settings.to_string()).map_err(failed)?;
            Ok(Self { computer: Computer::new(&setup)?, folder, setup, port })
        }

        fn make(&self, version: &str, to: &Path) -> Result<()> {
            let mut program = std::env::current_exe().and_then(fs::read).map_err(failed)?;
            program.extend([MARK, version.as_bytes()].concat());
            fs::write(to, program).map_err(failed)
        }

        fn answers(&self) -> bool {
            install::ask_server("127.0.0.1", self.port) == Reply::Status(401)
        }

        fn settings(&self) -> Value {
            install::read_settings(&self.setup.settings()).map(Value::Object).unwrap_or_default()
        }

        fn ours(&self) -> Result<Vec<Process>> {
            let mut all = self.computer.processes()?;
            all.retain(|process| Path::new(&process.program).starts_with(&self.folder));
            Ok(all)
        }

        fn server(&self) -> Result<Option<u32>> {
            Ok(self.ours()?.iter().find(|process| process.args.get(1).is_some_and(|arg| arg == "serve")).map(|process| process.pid))
        }

        /// Exactly one server, exactly one that watches over it, and the version that Settings shows.
        fn runs(&self, version: &str) -> Result<()> {
            expect(self.answers(), "it does not answer")?;
            let commands: Vec<String> = self.ours()?.iter().filter_map(|process| process.args.get(1).cloned()).collect();
            let count = |command: &str| commands.iter().filter(|other| *other == command).count();
            expect(count("serve") == 1 && count("keep") == 1, format!("these are running: {commands:?}"))?;
            let shown = shown_version();
            expect(shown.as_deref() == Some(version), format!("Settings shows {shown:?} instead of {version}"))?;
            let end = [MARK, version.as_bytes()].concat();
            let program = fs::read(self.setup.program()).map_err(failed)?;
            expect(program.ends_with(&end) || version == "1.0.0", "another version lies in the folder")?;
            self.nothing_left()
        }

        fn nothing_left(&self) -> Result<()> {
            let left = ["app-old", "app-new", "before.sealed"].into_iter().find(|name| self.setup.root.join(name).exists());
            expect(left.is_none(), format!("{left:?} was left behind"))
        }

        /// With the programs of Windows itself. Nothing is started.
        fn programs_that_need_a_yes(&self) -> Result<String> {
            let windows = PathBuf::from(std::env::var_os("SystemRoot").ok_or_else(|| failed("no Windows folder"))?);
            let system = windows.join("System32");
            let copy = |from: &str, name: &str| {
                let to = self.folder.join(name);
                fs::copy(system.join(from), &to).map(|_| to).map_err(|e| failed(format!("{from}: {e}")))
            };
            for (path, asks) in [
                (copy(r"WindowsPowerShell\v1.0\powershell.exe", "p.exe")?, true),
                (copy("notepad.exe", "n.exe")?, true),
                (system.join("cmd"), true),
                (system.join("mshta.exe"), true),
                (system.join("notepad"), false),
                (windows.join("explorer.exe"), false),
                (self.setup.settings(), false),
                (self.folder.join("missing"), false),
                (self.folder.join("https://example.com/a?b=c"), false),
                (self.folder.join("--name=\"a|b\""), false),
            ] {
                expect(
                    needs_a_yes(&path) == asks,
                    format!("{}: a question is {}", path.display(), if asks { "missing" } else { "asked" }),
                )?;
            }
            expect(found_needs_a_yes("cmd") && !found_needs_a_yes("notepad"), "a name without a folder is judged wrongly")?;
            Ok("known by what is inside them".into())
        }

        fn first_installation(&self) -> Result<String> {
            let problems = install::install(&self.computer, &self.setup, &Wishes::default())?;
            expect(problems.is_empty(), problems.join(" "))?;
            self.runs("1.0.0")?;
            let settings = self.settings();
            let key = settings["tokenFile"].as_str().and_then(|file| fs::read_to_string(file).ok()).unwrap_or_default();
            expect(key.len() == 64 && settings["mine"] == json!([1]), "the key or the settings are wrong")?;
            let task = self.computer.task(NAME)?.unwrap_or_default();
            for part in ["LogonTrigger", "PT0S", "IgnoreNew", "<DisallowStartIfOnBatteries>false", "keep --config"] {
                expect(task.contains(part), format!("the task has no {part}: {task}"))?;
            }
            Ok("answers, and starts at sign in".into())
        }

        fn it_comes_back(&self) -> Result<String> {
            let before = self.server()?.ok_or_else(|| failed("no server"))?;
            let started = Instant::now();
            self.computer.end(before)?;
            wait_for(Duration::from_secs(12), "it did not come back", || self.answers())?;
            let after = self.server()?;
            expect(after.is_some_and(|after| after != before), "it never ended")?;
            expect(started.elapsed() > Duration::from_secs(4), "it did not wait")?;
            let log = fs::read_to_string(self.setup.root.join("actions.jsonl")).unwrap_or_default();
            expect(log.contains("server-ended"), "it is not in the log")?;
            Ok(format!("after {} ms", started.elapsed().as_millis()))
        }

        fn an_update(&self) -> Result<String> {
            let source = self.folder.join("source");
            self.make("2.0.0", &source.join("zerzura.exe"))?;
            let sha256 = fs::File::open(source.join("zerzura.exe")).and_then(update::fingerprint).map_err(failed)?;
            fs::write(source.join(update::RELEASE), json!({ "version": "2.0.0", "sha256": sha256 }).to_string()).map_err(failed)?;
            let started = Instant::now();
            let _ = fs::remove_file(outcome(&self.setup.root));
            self.connect()?;
            let told = || fs::read_to_string(outcome(&self.setup.root)).unwrap_or_default();
            wait_for(Duration::from_secs(25), "the new version did not finish", || !told().is_empty())?;
            expect(told() == "done", told())?;
            self.runs("2.0.0")?;
            Ok(format!("offered, agreed to and answering after {} ms", started.elapsed().as_millis()))
        }

        /// Whenever an assistant connects, the server looks for a newer version.
        fn connect(&self) -> Result<String> {
            let (head, _) = self.post("", &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }))?;
            let session =
                head.lines().find_map(|line| line.split_once(": ").filter(|(name, _)| name.eq_ignore_ascii_case("mcp-session-id")));
            session.map(|(_, id)| id.trim().to_owned()).ok_or_else(|| failed("no session"))
        }

        fn post(&self, session: &str, message: &Value) -> Result<(String, String)> {
            let key = fs::read_to_string(self.setup.root.join("token")).map_err(failed)?;
            let body = message.to_string();
            let session = if session.is_empty() { String::new() } else { format!("mcp-session-id: {session}\r\n") };
            let head = format!(
                "POST /mcp HTTP/1.1\r\nhost: 127.0.0.1\r\nconnection: close\r\nauthorization: Bearer {key}\r\n{session}content-length: {}\r\n\r\n",
                body.len()
            );
            let mut stream = TcpStream::connect(("127.0.0.1", self.port)).map_err(failed)?;
            stream.set_read_timeout(Some(Duration::from_secs(20))).map_err(failed)?;
            stream.write_all((head + &body).as_bytes()).map_err(failed)?;
            let mut answer = String::new();
            stream.read_to_string(&mut answer).map_err(failed)?;
            expect(answer.starts_with("HTTP/1.1 200"), answer.lines().next().unwrap_or("no answer"))?;
            answer.split_once("\r\n\r\n").map(|(head, body)| (head.into(), body.into())).ok_or_else(|| failed("no end of the answer"))
        }

        /// What a tool answers when it reports a problem.
        fn refused(&self, session: &str, tool: &str, args: Value) -> Result<String> {
            let params = json!({ "name": tool, "arguments": args });
            let (_, body) = self.post(session, &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": params }))?;
            let result = serde_json::from_str::<Value>(&body).map_err(failed)?["result"].take();
            let text = result["content"][0]["text"].as_str().unwrap_or_default().to_owned();
            expect(result["isError"] == true, format!("{tool} {args} was not refused: {text}"))?;
            Ok(text)
        }

        fn a_broken_version(&self) -> Result<String> {
            let (program, before) = (self.folder.join("broken.exe"), self.settings());
            self.make(BROKEN, &program)?;
            let root = self.setup.root.display().to_string();
            let (status, text) = self.run(&program, &["install", &root])?;
            expect(
                !status.success() && text.contains("does not answer") && text.ends_with("The previous version is running again."),
                &text,
            )?;
            self.runs("2.0.0")?;
            expect(self.settings() == before, "the settings changed")?;
            let log = fs::read_to_string(self.setup.root.join("actions.jsonl")).unwrap_or_default();
            expect(log.contains("This version is broken."), "the reason is not in the log")?;
            Ok("taken back".into())
        }

        /// The installation is ended by force while it waits for a new version that never answers.
        fn an_installation_that_breaks_off(&self) -> Result<String> {
            let (program, before, started) = (self.folder.join("broken.exe"), self.settings(), Instant::now());
            let mut installer =
                Command::new(&program).arg("install").arg(&self.setup.root).current_dir(std::env::temp_dir()).spawn().map_err(failed)?;
            let its_own = [MARK, BROKEN.as_bytes()].concat();
            let is_in_place = || {
                let runs = self.ours().is_ok_and(|ours| ours.iter().any(|process| process.args.get(1).is_some_and(|arg| arg == "keep")));
                runs && fs::read(self.setup.program()).is_ok_and(|program| program.ends_with(&its_own))
            };
            let result = wait_for(Duration::from_secs(12), "the broken version never started", is_in_place);
            let was_running = installer.kill().is_ok() && installer.wait().is_ok_and(|status| !status.success());
            result?;
            expect(was_running && self.setup.root.join("before.sealed").exists(), "it was too late to end the installation")?;
            wait_for(Duration::from_secs(20), "the version before never came back", || self.answers() && self.nothing_left().is_ok())?;
            self.runs("2.0.0")?;
            expect(self.settings() == before, "the settings changed")?;
            Ok(format!("the version before runs again after {} ms", started.elapsed().as_millis()))
        }

        fn run(&self, program: &Path, args: &[&str]) -> Result<(ExitStatus, String)> {
            let _ = fs::remove_file(outcome(&self.setup.root));
            let status = Command::new(program).args(args).current_dir(std::env::temp_dir()).status().map_err(failed)?;
            Ok((status, fs::read_to_string(outcome(&self.setup.root)).unwrap_or_default()))
        }

        fn one_at_a_time(&self) -> Result<String> {
            self.computer.hold()?;
            let setup = self.setup.clone();
            let other = thread::spawn(move || install_as(&setup)).join().map_err(|_| failed("it broke"))?;
            self.computer.let_go();
            let text = other.err().map(|e| e.message).unwrap_or_default();
            expect(text.contains("in another window"), format!("the second one said: {text}"))?;
            self.runs("2.0.0")?;
            Ok("the second one is turned away".into())
        }

        /// What the user presses, one question after the other, and whether another server could answer meanwhile.
        fn change_mode(&self, presses: &'static [i32]) -> Result<Changed<Mode>> {
            let port = self.port;
            let user = thread::spawn(move || answer_for_the_user(port, presses).inspect_err(|_| _ = press_in_box(CLOSE)));
            let changed = change_mode(&self.computer, &self.setup);
            user.join().map_err(|_| failed("it broke"))??;
            changed
        }

        fn the_question_for_the_mode(&self) -> Result<String> {
            let choice = || Choice::read(&self.setup.settings(), &UserSeal);
            // The program that watches over the server waits longer each time before it starts it again.
            self.computer.end(self.server()?.ok_or_else(|| failed("no server"))?)?;
            wait_for(Duration::from_secs(3), "the server did not end", || !self.answers())?;
            let other = TcpListener::bind(("127.0.0.1", self.port)).map_err(failed)?;
            let lets_go = thread::spawn(move || {
                thread::sleep(Duration::from_millis(2500));
                drop(other);
            });
            let before = self.settings();
            let error = change_mode(&self.computer, &self.setup).err().map(|e| e.message).unwrap_or_default();
            let _ = lets_go.join();
            expect(
                error.contains("Could not listen") && error.ends_with("Zerzura is running again."),
                format!("with another server: {error}"),
            )?;
            expect(self.settings() == before && choice() == Choice::Safe, "the mode changed without a question")?;

            let server = self.server()?.ok_or_else(|| failed("no server"))?;
            let ports = self.computer.ports(server)?;
            expect(ports == [("127.0.0.1".into(), self.port)], format!("Windows says it listens at {ports:?}, not {}", self.port))?;

            let changed = self.change_mode(&[1, 1])?;
            let old_yes = fs::read(consent_file(&self.setup.settings())).map_err(failed)?;
            expect(changed.to == Some(Mode::Bypass) && changed.not_back.is_none(), format!("{changed:?}"))?;
            expect(choice() == Choice::Bypass && self.answers(), "Bypass is not on")?;
            let started = Instant::now();
            let changed = self.change_mode(&[0])?;
            expect(changed.to == Some(Mode::Safe) && changed.not_back.is_none(), format!("{changed:?}"))?;
            expect(choice() == Choice::Safe && !consent_file(&self.setup.settings()).exists(), "the yes is still there")?;
            let mut all = self.settings();
            all["mode"] = "bypass".into();
            fs::write(self.setup.settings(), all.to_string()).map_err(failed)?;
            fs::write(consent_file(&self.setup.settings()), old_yes).map_err(failed)?;
            expect(choice() == Choice::Unapproved, "an old yes turned Bypass on again")?;
            fs::remove_file(consent_file(&self.setup.settings())).map_err(failed)?;
            all["mode"] = "safe".into();
            fs::write(self.setup.settings(), all.to_string()).map_err(failed)?;
            self.runs("2.0.0")?;
            Ok(format!("not shown while another server listens; back after {} ms", started.elapsed().as_millis()))
        }

        /// Everything that leads to Zerzura, written in other ways.
        fn starting_a_copy(&self) -> Result<String> {
            let tool = self.folder.join("tool.exe");
            fs::copy(self.setup.program(), &tool).map_err(failed)?;
            let hard = self.folder.join("notes.exe");
            let has_hard = fs::hard_link(self.setup.program(), &hard).is_ok();
            let (to_tool, to_cmd) = (self.folder.join("a.lnk"), self.folder.join("b.lnk"));
            shortcut(&to_tool, &tool, "mode")?;
            shortcut(&to_cmd, Path::new(r"C:\Windows\System32\cmd.exe"), &format!("/c \"{}\" mode", tool.display()))?;
            let text = |path: &Path| path.display().to_string();
            let long = |path: &Path| format!(r"\\?\{}", path.display());
            let (program, key) = (self.setup.program(), self.setup.root.join("token"));
            let mut names = vec![
                text(&program),
                text(&program).to_uppercase(),
                long(&program),
                text(&tool),
                text(&tool).to_uppercase(),
                long(&tool),
                text(&tool.with_extension("")),
                text(&tool).replace('\\', "/"),
                text(&to_tool),
                text(&to_cmd),
            ];
            let mut args = vec![
                text(&key).to_uppercase(),
                long(&key),
                format!("file:///{}", text(&key).replace('\\', "/").replace("token", "%74oken")),
                format!("/c \"{}\" mode", text(&tool)),
                "/c tool mode".into(),
                "C:tool.exe".into(),
                r"/c %TEMP%\".to_owned() + &text(tool.strip_prefix(std::env::temp_dir()).map_err(failed)?),
            ];
            let short = [&program, &tool, &key].map(|path| short(path));
            let has_short =
                short.iter().zip([&program, &tool, &key]).all(|(short, long)| short.as_ref().is_some_and(|short| *short != text(long)));
            names.extend(short[..2].iter().flatten().cloned());
            names.extend(has_hard.then(|| text(&hard)));
            args.extend(short[2].clone());
            let calls = names
                .iter()
                .map(|app| json!({ "app": app }))
                .chain(args.iter().map(|arg| json!({ "app": "cmd.exe", "args": [arg], "cwd": self.folder })));
            let session = self.connect()?;
            let before = self.ours()?.len();
            let mut count = 0;
            for call in calls {
                let text = self.refused(&session, "desktop_launch", call.clone())?;
                expect(text.starts_with("DENIED") && text.contains("Zerzura itself"), format!("{call}: {text}"))?;
                count += 1;
            }
            let steps = json!({ "steps": [{ "tool": "desktop_launch", "app": tool }] });
            let text = self.refused(&session, "desktop_batch", steps)?;
            expect(text.contains("Zerzura itself"), text)?;
            expect(self.ours()?.len() == before, "something was started")?;
            Ok(format!("refused in {} ways, {} short names", count + 1, if has_short { "with" } else { "but this disk has no" }))
        }

        /// The question of one Zerzura cannot be answered through another one.
        fn a_window_of_another_copy(&self) -> Result<String> {
            let tool = self.folder.join("tool.exe");
            fs::copy(self.setup.program(), &tool).map_err(failed)?;
            expect(is_zerzura(&tool), "this program has no mark, so no copy of it can be known")?;
            let mut other = Command::new(tool).arg("box").spawn().map_err(failed)?;
            let result = self.look_at_box(&mut other);
            let _ = other.kill();
            let _ = other.wait();
            result
        }

        fn look_at_box(&self, other: &mut Child) -> Result<String> {
            // First of all, because from here on Windows tells this program the real places.
            let desktop = Desktop::new();
            let end = Instant::now() + Duration::from_secs(5);
            let window = loop {
                if let Some(window) = box_of(other.id()) {
                    break window;
                }
                if let Some(status) = other.try_wait().map_err(failed)? {
                    let why = match status.code() {
                        Some(NO_MANIFEST) => "Windows did not take its manifest",
                        Some(NOT_SHOWN) => "Windows did not show its window",
                        Some(CLOSED) => "its window was closed by somebody",
                        _ => "for another reason",
                    };
                    return Err(failed(format!("the other program ended with {status}: {why}")));
                }
                expect(Instant::now() < end, format!("the other program runs, but has only these windows: {:?}", windows_of(other.id())))?;
                thread::sleep(Duration::from_millis(50));
            };
            let id = window.0 as usize as u64;
            // Windows makes a window first and gives it its place later. A click before that would go to something else.
            let mut last = None;
            let middle = loop {
                let mut place = RECT::default();
                unsafe { GetWindowRect(window, &mut place) }.map_err(failed)?;
                let middle = Point { x: (place.left + place.right) / 2, y: (place.top + place.bottom) / 2 };
                let is_visible = unsafe { IsWindowVisible(window) }.as_bool();
                let at_middle = desktop.window_at(middle)?;
                if is_visible && last == Some(place) && at_middle == Some(WindowId(id)) {
                    break json!({ "x": middle.x, "y": middle.y });
                }
                let seen = format!("visible: {is_visible}, place: {place:?}, at its middle: {at_middle:?}, itself: {id}");
                expect(Instant::now() < end, format!("the window did not come to rest in front, so nothing was clicked. {seen}"))?;
                last = Some(place);
                thread::sleep(Duration::from_millis(100));
            };
            let session = self.connect()?;
            for (tool, args) in [
                ("desktop_click", middle),
                ("desktop_find", json!({ "window_id": id, "name": "Yes" })),
                ("desktop_window", json!({ "window_id": id, "action": "focus" })),
                ("desktop_press", json!({ "combo": "enter", "window_id": id })),
            ] {
                let text = self.refused(&session, tool, args)?;
                expect(text.contains("Zerzura") && !text.contains("Part of a check"), format!("{tool}: {text}"))?;
            }
            expect(matches!(other.try_wait(), Ok(None)) && box_of(other.id()).is_some(), "the other window was answered")?;

            let first = Instant::now();
            expect(desktop.is_own(WindowId(id)), "it is not known as Zerzura's")?;
            let (first, times, next) = (first.elapsed(), 2000, Instant::now());
            (0..times).for_each(|_| _ = desktop.is_own(WindowId(id)));
            let next = next.elapsed() / times;
            expect(next < Duration::from_micros(200), format!("asking takes {} us", next.as_micros()))?;
            Ok(format!(
                "refused; asking takes {} us the first time and {:.1} us after that",
                first.as_micros(),
                next.as_nanos() as f64 / 1000.0
            ))
        }

        fn the_sealed_yes(&self) -> Result<String> {
            let settings = self.setup.settings();
            let choice = || Choice::read(&settings, &UserSeal);
            let mut all = self.settings();
            all["mode"] = "bypass".into();
            self.computer.write(&settings, all.to_string().as_bytes()).map_err(failed)?;
            expect(choice() == Choice::Unapproved, "the word alone turned Bypass on")?;
            let yes = sealed(&settings, &UserSeal)?;
            fs::write(consent_file(&self.setup.settings()), &yes).map_err(failed)?;
            expect(choice() == Choice::Bypass, "the yes does not count")?;
            fs::write(consent_file(&self.setup.settings()), &yes[..yes.len() - 1]).map_err(failed)?;
            expect(choice() == Choice::Unapproved, "a damaged yes counts")?;
            let elsewhere = sealed(&self.folder.join("config.json"), &UserSeal)?;
            forget(&self.folder.join("config.json"), &UserSeal)?;
            fs::write(consent_file(&self.setup.settings()), elsewhere).map_err(failed)?;
            expect(choice() == Choice::Unapproved, "a yes for other settings counts")?;
            let user = UserSeal.user()?;
            expect(user.starts_with("S-1-"), user)?;
            // It goes when Zerzura is removed.
            fs::write(consent_file(&self.setup.settings()), &yes).map_err(failed)?;
            Ok("only the sealed yes counts".into())
        }

        fn removing(&self) -> Result<String> {
            // From the folder that it removes, as Settings does it.
            let mut child =
                Command::new(self.setup.program()).arg("uninstall").current_dir(std::env::temp_dir()).spawn().map_err(failed)?;
            let aside = std::env::temp_dir().join(format!("zerzura-{}.old", child.id()));
            let status = child.wait().map_err(failed)?;
            let was_aside = aside.exists();
            // The next installation does this.
            Computer::new(&self.setup)?;
            expect(!aside.exists(), "a copy of this program was left in the folder for temporary files")?;
            let text = fs::read_to_string(outcome(&self.setup.root)).unwrap_or_default();
            expect(status.success() && was_aside, format!("{status}: {text}"))?;
            expect(!self.answers() && self.ours()?.is_empty(), "something is still running")?;
            expect(self.computer.task(NAME)?.is_none() && shown_version().is_none(), "the task or the entry is still there")?;
            let left: Vec<String> = fs::read_dir(&self.setup.root)
                .map_err(failed)?
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            let kept = ["config.json", "token"].iter().all(|name| left.iter().any(|file| file == name));
            expect(
                kept && left.iter().all(|name| ["config.json", "token", "actions.jsonl"].contains(&name.as_str())),
                format!("{left:?}"),
            )?;
            expect(self.settings().get("mode").is_none(), "the mode is still in the settings")?;
            Ok(format!("left are {}", left.join(", ")))
        }

        fn clean_up(&self) {
            let _ = self.computer.remove_task(NAME);
            for _ in 0..50 {
                let left = self.ours().unwrap_or_default();
                if left.is_empty() {
                    break;
                }
                left.iter().for_each(|process| drop(self.computer.end(process.pid)));
                thread::sleep(Duration::from_millis(100));
            }
            let _ = self.computer.hide_from_apps(NAME);
            let _ = forget(&self.setup.settings(), &UserSeal);
            let _ = self.computer.remove(&self.folder);
        }
    }

    /// A check has no manifest inside. This borrows the one of the real program, which shows that Windows accepts it.
    fn use_manifest(folder: &Path) -> Result<()> {
        let file = folder.join("check.manifest");
        fs::write(&file, include_str!("../../app/zerzura.manifest")).map_err(failed)?;
        let file = HSTRING::from(file.as_path());
        let context = ACTCTXW { cbSize: size_of::<ACTCTXW>() as u32, lpSource: PCWSTR(file.as_ptr()), ..Default::default() };
        let mut cookie = 0;
        unsafe { CreateActCtxW(&context).and_then(|context| ActivateActCtx(Some(context), &mut cookie)) }
            .map_err(|e| failed(format!("Windows does not take the manifest: {e}")))
    }

    fn windows_that_ask(check: &Check) -> Result<String> {
        use_manifest(&check.folder)?;
        let choices = || vec![("The first choice", "Part of a check. Nothing happens."), ("The second choice", "Also nothing.")];
        let pick = |text: &str| Pick { title: "Zerzura Check", text: text.into(), choices: choices(), warning: true };
        let started = Instant::now();
        let picked = show(&pick("This window closes in two seconds."), Duration::from_secs(2));
        let took = started.elapsed();
        expect(took > Duration::from_millis(1500), "the window was not shown, or was closed by somebody")?;
        expect(picked.is_none() && took < Duration::from_secs(6), format!("{picked:?} after {} ms", took.as_millis()))?;

        let presses = thread::spawn(|| wait_for(Duration::from_secs(4), "the window cannot be found", || press_in_box(1)));
        let picked = show(&pick("This window answers itself."), Duration::from_secs(5));
        presses.join().map_err(|_| failed("it broke"))??;
        expect(picked == Some(1), format!("the second choice came back as {picked:?}"))?;
        Ok(format!("one closed by itself after {} ms, one was answered", took.as_millis()))
    }

    /// The question that this program shows now.
    fn box_of(pid: u32) -> Option<HWND> {
        let mut last = None;
        while let Ok(window) = unsafe { FindWindowExW(None, last, w!("#32770"), w!("Zerzura")) } {
            let mut owner = 0;
            unsafe { GetWindowThreadProcessId(window, Some(&mut owner)) };
            if owner == pid {
                return Some(window);
            }
            last = Some(window);
        }
        None
    }

    /// The kind and the title of every window of a program.
    fn windows_of(pid: u32) -> Vec<(String, String)> {
        let (mut last, mut found) = (None, Vec::new());
        while let Ok(window) = unsafe { FindWindowExW(None, last, PCWSTR::null(), PCWSTR::null()) } {
            let (mut owner, mut kind, mut title) = (0, [0u16; 128], [0u16; 128]);
            unsafe {
                GetWindowThreadProcessId(window, Some(&mut owner));
                if owner == pid {
                    let (kind_length, title_length) = (GetClassNameW(window, &mut kind), GetWindowTextW(window, &mut title));
                    let text = |text: &[u16], length: i32| String::from_utf16_lossy(&text[..length.max(0) as usize]);
                    found.push((text(&kind, kind_length), text(&title, title_length)));
                }
            }
            last = Some(window);
        }
        found
    }

    /// No choice, but the way to close it.
    const CLOSE: i32 = IDCANCEL.0 - 100;

    /// Presses one of the choices in the window of this program, counted from 0.
    fn press_in_box(choice: i32) -> bool {
        let button = WPARAM((100 + choice) as usize);
        box_of(std::process::id())
            .is_some_and(|window| unsafe { PostMessageW(Some(window), TDM_CLICK_BUTTON.0 as u32, button, LPARAM(0)) }.is_ok())
    }

    fn answer_for_the_user(port: u16, presses: &[i32]) -> Result<()> {
        let (last, is_free) = (Cell::new(None), Cell::new(false));
        for press in presses {
            wait_for(Duration::from_secs(8), "the question cannot be found", || {
                let next = box_of(std::process::id()).filter(|next| last.get() != Some(*next));
                last.set(next.or(last.get()));
                next.is_some()
            })?;
            is_free.set(is_free.get() || ["127.0.0.1", "::1"].iter().any(|host| TcpListener::bind((*host, port)).is_ok()));
            // It may not have been ready for the first press.
            wait_for(Duration::from_secs(4), "the question stays", || {
                let is_answered = box_of(std::process::id()) != last.get();
                if !is_answered {
                    press_in_box(*press);
                }
                is_answered
            })?;
        }
        expect(!is_free.get(), "another server could listen while the user is asked")
    }

    fn shortcut(file: &Path, program: &Path, args: &str) -> Result<()> {
        let make = || unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(program))?;
            link.SetArguments(&HSTRING::from(args))?;
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(file), true)
        };
        make().map_err(|e| failed(format!("no shortcut: {e}")))
    }

    /// The name from the time when names had 8 letters. Not every disk keeps them.
    fn short(path: &Path) -> Option<String> {
        let mut name = [0u16; 512];
        let length = unsafe { GetShortPathNameW(&HSTRING::from(path), Some(&mut name)) } as usize;
        (1..name.len()).contains(&length).then(|| String::from_utf16_lossy(&name[..length]))
    }

    fn shown_version() -> Option<String> {
        let key = HSTRING::from(format!(r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{NAME}"));
        let mut text = [0u16; 64];
        let mut size = size_of_val(&text) as u32;
        let read = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                &key,
                w!("DisplayVersion"),
                RRF_RT_REG_SZ,
                None,
                Some(text.as_mut_ptr().cast()),
                Some(&mut size),
            )
        };
        read.is_ok().then(|| String::from_utf16_lossy(&text[..(size as usize / 2).saturating_sub(1)]))
    }

    fn expect(is_fine: bool, otherwise: impl Display) -> Result<()> {
        if is_fine { Ok(()) } else { Err(failed(otherwise)) }
    }

    fn wait_for(most: Duration, otherwise: &str, is_there: impl Fn() -> bool) -> Result<()> {
        let end = Instant::now() + most;
        while !is_there() {
            expect(Instant::now() < end, otherwise)?;
            thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// With `only`, just that part, after the installation that it needs.
    fn check(result: &Path, only: Option<&str>) {
        let started = Instant::now();
        let mut lines = Vec::new();
        let mut passed = 0;
        type Part = (&'static str, fn(&Check) -> Result<String>);
        let parts: [Part; 13] = [
            ("windows that ask", windows_that_ask),
            ("programs that need a yes", Check::programs_that_need_a_yes),
            ("first installation", Check::first_installation),
            ("the server dies", Check::it_comes_back),
            ("a newer version", Check::an_update),
            ("a broken version", Check::a_broken_version),
            ("an installation that breaks off", Check::an_installation_that_breaks_off),
            ("two installations at once", Check::one_at_a_time),
            ("the question for the mode", Check::the_question_for_the_mode),
            ("starting a copy", Check::starting_a_copy),
            ("a window of another copy", Check::a_window_of_another_copy),
            ("the yes to Bypass", Check::the_sealed_yes),
            ("removing", Check::removing),
        ];
        let is_known = only.is_none_or(|only| parts.iter().any(|(name, _)| *name == only));
        if !is_known {
            let names: Vec<&str> = parts.iter().map(|(name, _)| *name).collect();
            let _ = fs::write(result, format!("FAILED: there is no such part. These are: {}", names.join(", ")));
            return;
        }
        let parts: Vec<Part> =
            parts.into_iter().filter(|(name, _)| only.is_none_or(|only| *name == only || *name == "first installation")).collect();
        let count = parts.len();
        let write = |lines: &[String]| drop(fs::write(result, lines.join("\r\n")));
        match Check::new() {
            Err(e) => lines.push(format!("FAILED to start: {e}")),
            Ok(check) => {
                for (name, part) in parts {
                    if started.elapsed() > LIMIT {
                        lines.push(format!("FAILED {name}: no time left"));
                        continue;
                    }
                    let began = Instant::now();
                    let line = match part(&check) {
                        Ok(how) => {
                            passed += 1;
                            format!("OK     {name}: {how}")
                        }
                        Err(e) => format!("FAILED {name}: {}", e.message),
                    };
                    lines.push(format!("{line} [{} ms]", began.elapsed().as_millis()));
                    write(&lines);
                }
                check.clean_up();
                let left = check.folder.exists() || check.computer.task(NAME).is_ok_and(|task| task.is_some()) || shown_version().is_some();
                lines.push(if left { "FAILED cleaning up".into() } else { "OK     cleaned up".into() });
            }
        }
        lines.push(format!("{passed} of {count} passed in {} ms", started.elapsed().as_millis()));
        write(&lines);
    }
}
