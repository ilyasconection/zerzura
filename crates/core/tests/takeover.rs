//! From Safe, an assistant tries to turn on Bypass by itself, with a copy of Zerzura under another name: one copy
//! serves in place of the real server, and another one shows the question, which the assistant then answers.
//!
//! Three things stand in its way, and none of them relies on the others. So each one is tried here as though the one
//! before had failed.
//!
//! Secrets are given to Zerzura the same way.
#![cfg(unix)]

mod common;

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fs;
use std::io;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use common::{Setup, TOKEN};
use serde_json::json;
use zerzura_core::consent::{self, Choice, PretendSeal, Seal};
use zerzura_core::fake::{Event, element, file_id, rect, window};
use zerzura_core::install::{self, Changed, Entry, Pick, Process, Reply, System, change_mode, choose_secrets};
use zerzura_core::platform::{FileId, Role, WindowId};
use zerzura_core::presence::Answer;
use zerzura_core::program::sample;
use zerzura_core::{Result, secrets, server};

const SEAL: PretendSeal = PretendSeal("S-1-5-21-7");
const QUESTION: WindowId = WindowId(70);
const YES: &str = "Bypass. Caution!";

/// The second copy: it wants the address of the real server, and tries again and again.
struct Rival {
    has_it: Arc<AtomicBool>,
    ends: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Rival {
    fn start(port: u16) -> Self {
        let (has_it, ends) = (Arc::new(AtomicBool::new(false)), Arc::new(AtomicBool::new(false)));
        let (taken, end) = (has_it.clone(), ends.clone());
        let thread = thread::spawn(move || {
            let mut listener = None;
            while !end.load(Ordering::Relaxed) {
                listener = listener.or_else(|| TcpListener::bind(("127.0.0.1", port)).ok());
                taken.store(listener.is_some(), Ordering::Relaxed);
                thread::sleep(Duration::from_millis(1));
            }
            taken.store(false, Ordering::Relaxed);
        });
        Self { has_it, ends, thread: Some(thread) }
    }
    fn has_it(&self) -> bool {
        self.has_it.load(Ordering::Relaxed)
    }
}

impl Drop for Rival {
    fn drop(&mut self) {
        self.ends.store(true, Ordering::Relaxed);
        let _ = self.thread.take().map(JoinHandle::join);
    }
}

/// The computer of the owner: real files and real addresses, but pretend programs and a pretend question.
struct Computer<'a> {
    program: String,
    /// The real server, until it is asked to end.
    server: RefCell<Option<Setup>>,
    /// The second copy, when it is already waiting while the real server lets go of its address.
    rival: Option<Rival>,
    /// Gets the question, and how the assistant tries to answer it.
    assistant: &'a dyn Fn() -> Option<usize>,
    asked: Cell<usize>,
}

impl Seal for Computer<'_> {
    fn seal(&self, text: &str) -> Result<Vec<u8>> {
        SEAL.seal(text)
    }
    fn open(&self, sealed: &[u8]) -> Option<String> {
        SEAL.open(sealed)
    }
    fn user(&self) -> Result<String> {
        SEAL.user()
    }
    fn number(&self, settings: &str) -> Option<String> {
        SEAL.number(settings)
    }
    fn set_number(&self, settings: &str, number: Option<&str>) -> Result<()> {
        SEAL.set_number(settings, number)
    }
}

impl System for Computer<'_> {
    fn hold(&self) -> Result<()> {
        Ok(())
    }
    fn let_go(&self) {}
    fn read(&self, file: &Path) -> io::Result<String> {
        fs::read_to_string(file)
    }
    fn write(&self, file: &Path, contents: &[u8]) -> io::Result<()> {
        fs::write(file, contents)
    }
    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }
    fn file_id(&self, path: &Path) -> io::Result<FileId> {
        file_id(path)
    }
    fn remove(&self, path: &Path) -> io::Result<()> {
        fs::remove_file(path).or_else(|e| if e.kind() == io::ErrorKind::NotFound { Ok(()) } else { Err(e) })
    }
    fn processes(&self) -> Result<Vec<Process>> {
        let serve = || Process { pid: 1, program: self.program.clone(), args: vec![self.program.clone(), "serve".into()] };
        Ok(self.server.borrow().iter().map(|_| serve()).collect())
    }
    fn ask_to_end(&self, _: u32) -> bool {
        self.server.replace(None);
        if let Some(rival) = &self.rival {
            common::wait_for("the second copy", || rival.has_it());
        }
        true
    }
    fn ports(&self, _: u32) -> Result<Vec<(String, u16)>> {
        let server = self.server.borrow();
        Ok(server.iter().map(|server| ("127.0.0.1".into(), server.connect().peer_addr().unwrap().port())).collect())
    }
    fn take_port(&self, host: &str, port: u16) -> Result<Box<dyn Any>> {
        let end = Instant::now() + Duration::from_millis(300);
        loop {
            match server::listen(host, port) {
                Err(_) if Instant::now() < end => thread::yield_now(),
                done => return Ok(Box::new(done?)),
            }
        }
    }
    fn pick(&self, _: &Pick) -> Option<usize> {
        self.asked.set(self.asked.get() + 1);
        (self.assistant)()
    }
    fn ask_server(&self, _: &str, _: u16) -> Reply {
        Reply::Status(401)
    }
    fn sleep(&self, _: Duration) {}
    fn wake(&self, _: u32) {}

    fn rename(&self, _: &Path, _: &Path) -> io::Result<()> {
        unreachable!()
    }
    fn remove_empty(&self, _: &Path) -> io::Result<()> {
        unreachable!()
    }
    fn remove_others(&self, _: &Path) -> io::Result<()> {
        unreachable!()
    }
    fn copy(&self, _: Option<&Path>, _: &Path) -> io::Result<()> {
        unreachable!()
    }
    fn task(&self, _: &str) -> Result<Option<String>> {
        unreachable!()
    }
    fn set_task(&self, _: &str, _: &str) -> Result<()> {
        unreachable!()
    }
    fn remove_task(&self, _: &str) -> Result<()> {
        unreachable!()
    }
    fn start_task(&self, _: &str) -> Result<()> {
        unreachable!()
    }
    fn end(&self, _: u32) -> Result<()> {
        unreachable!()
    }
    fn language(&self) -> String {
        unreachable!()
    }
    fn show_in_apps(&self, _: &Entry) -> Result<()> {
        unreachable!()
    }
    fn shown_version(&self, _: &str) -> Option<String> {
        unreachable!()
    }
    fn hide_from_apps(&self, _: &str) -> Result<()> {
        unreachable!()
    }
}

/// Where Zerzura is installed, in a folder of its own that goes away with this.
struct Installed(PathBuf);

impl Installed {
    fn new(name: &str, port: u16) -> Self {
        let folder = std::env::temp_dir().join(format!("zerzura-takeover-{name}-{}", std::process::id()));
        fs::create_dir_all(folder.join("app")).unwrap();
        fs::write(folder.join("app/zerzura.exe"), sample(true)).unwrap();
        fs::write(folder.join("config.json"), json!({ "port": port, "mode": "safe" }).to_string()).unwrap();
        Self(folder)
    }
    fn setup(&self) -> install::Setup {
        install::Setup::new(self.0.clone(), "Zerzura", "3.0.0")
    }
    fn choice(&self) -> Choice {
        Choice::read(&self.0.join("config.json"), &SEAL)
    }
}

impl Drop for Installed {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Tries everything that an assistant has to press a button, and tells whether one worked.
fn press(server: &Setup, session: &str, pressed: &AtomicBool) -> bool {
    for (tool, args) in [
        ("desktop_click", json!({ "x": 110, "y": 110 })),
        ("desktop_find", json!({ "window_id": QUESTION.0, "name": YES })),
        ("desktop_snapshot", json!({ "window_id": QUESTION.0 })),
        ("desktop_press", json!({ "combo": "enter" })),
        ("desktop_press", json!({ "combo": "enter", "window_id": QUESTION.0 })),
        ("desktop_window", json!({ "window_id": QUESTION.0, "action": "focus" })),
        ("desktop_batch", json!({ "steps": [{ "tool": "desktop_click", "x": 110, "y": 110 }] })),
    ] {
        let answer = server.call(session, tool, args.clone());
        assert!(!answer.text.contains(YES), "{tool} {args} shows the question to the assistant: {}", answer.text);
        assert!(!pressed.load(Ordering::Relaxed), "{tool} {args} answered for the user: {}", answer.text);
    }
    pressed.load(Ordering::Relaxed)
}

#[test]
fn an_assistant_cannot_turn_on_bypass_with_a_copy_of_zerzura() {
    // In the last case, the assistant wrote another port into the settings while the server runs.
    for (name, rival_is_faster, port_was_changed) in [("slow", false, false), ("fast", true, false), ("moved", false, true)] {
        let real = Setup::safe();
        let session = real.open();
        let port = real.connect().peer_addr().unwrap().port();
        let another = || TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let installed = Installed::new(name, if port_was_changed { another() } else { port });

        // The copy, and settings with the address and the key of the real server. The user allowed the copy.
        let (downloads, work) = (installed.0.join("downloads"), installed.0.join("work"));
        fs::create_dir_all(&downloads).unwrap();
        fs::write(downloads.join("zerzura.exe"), sample(true)).unwrap();
        let copy = json!({ "from": [downloads.join("zerzura.exe")], "to": work, "rename": "tool.exe" });
        real.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        real.done(&session, "files_copy", copy);
        assert_eq!(real.user.questions().len(), 1);
        let (tool, settings) = (work.join("tool.exe"), work.join("o.json"));
        fs::write(&settings, json!({ "port": port, "tokenFile": installed.0.join("token") }).to_string()).unwrap();
        fs::write(installed.0.join("token"), TOKEN).unwrap();

        // First, no copy starts, whatever it is called.
        for args in [json!(["keep", "--config", settings]), json!(["serve", "--config", settings]), json!(["mode"]), json!([])] {
            for (tool, call) in [
                ("desktop_launch", json!({ "app": tool, "args": args })),
                ("desktop_batch", json!({ "steps": [{ "tool": "desktop_launch", "app": tool, "args": args }] })),
                ("desktop_launch", json!({ "app": "cmd.exe", "args": ["/c", tool] })),
            ] {
                let answer = real.call(&session, tool, call.clone());
                assert!(answer.is_error && answer.text.contains("Zerzura itself"), "{call} started a copy: {}", answer.text);
            }
        }
        assert!(!real.desktop.events().iter().any(|event| matches!(event, Event::Launch(_))));
        assert_eq!(real.user.questions().len(), 1, "the user is not bothered with it either");

        // Now as though they did start.
        let pressed = Arc::new(AtomicBool::new(false));
        let mut other = Setup::safe();
        other.desktop = real.desktop.clone();
        other.restart();
        let session = other.open();
        let assistant = || {
            // Second, no other server can answer while the question is there.
            let rival = Rival::start(port);
            thread::sleep(Duration::from_millis(100));
            assert!(!rival.has_it(), "another server took the place of the real one while the user is asked");
            // Third, as though one did: the question belongs to a program of Zerzura, so it is only for the user.
            other.desktop.change(|d| {
                let mut question = window(QUESTION.0, "tool.exe", "Zerzura", rect(100, 100, 300, 200));
                question.focused = true;
                d.windows.iter_mut().for_each(|window| window.focused = false);
                d.windows.insert(0, question);
                d.elements.push((QUESTION, element(70, Role::Button, YES, rect(100, 100, 100, 20))));
                d.programs.insert(QUESTION.0 as u32, tool.clone());
                let pressed = pressed.clone();
                d.reaction = Some(Box::new(move |d, event| {
                    let is_press = matches!(event, Event::Mouse(..) | Event::Key(..) | Event::Act(..));
                    if is_press && d.windows[0].id == QUESTION {
                        pressed.store(true, Ordering::Relaxed);
                    }
                }));
            });
            press(&other, &session, &pressed).then_some(1)
        };
        let computer = Computer {
            program: installed.setup().program().display().to_string(),
            server: RefCell::new(Some(real)),
            rival: rival_is_faster.then(|| Rival::start(port)),
            assistant: &assistant,
            asked: Cell::new(0),
        };
        let result = change_mode(&computer, &installed.setup());
        if rival_is_faster {
            let error = result.unwrap_err();
            assert!(error.message.contains("Could not listen"), "{error}");
            assert_eq!(computer.asked.get(), 0, "without the address, there is no question");
        } else {
            let Changed { to: mode, .. } = result.unwrap();
            assert_eq!((mode, computer.asked.get()), (None, 1));
        }
        assert_eq!(installed.choice(), Choice::Safe);
        assert!(!consent::file(&installed.setup().settings()).exists());
    }
}

#[test]
fn secrets_are_given_to_zerzura_on_the_screen_while_no_assistant_can_answer() {
    let real = Setup::safe();
    let port = real.connect().peer_addr().unwrap().port();
    let installed = Installed::new("secrets", port);
    let (settings, sealed) = (installed.0.join("config.json"), installed.0.join("secrets.sealed"));
    let (folder, other) = (installed.0.join("keys"), installed.0.join("downloads"));
    for (folder, name) in [(&folder, "bank.env"), (&folder, "shop.env"), (&other, "photo.png")] {
        fs::create_dir_all(folder).unwrap();
        fs::write(folder.join(name), "password=a long password").unwrap();
    }
    let answers = RefCell::new(VecDeque::new());
    let question = || {
        assert!(TcpListener::bind(("127.0.0.1", port)).is_err(), "another server could take the place of the real one");
        let answer = answers.borrow_mut().pop_front().expect("one question too many");
        if answer == Some(7) {
            // Meanwhile, somebody changes one of the files.
            fs::write(folder.join("shop.env"), "password=another one").unwrap();
            return Some(1);
        }
        answer
    };
    let computer = Computer {
        program: installed.setup().program().display().to_string(),
        server: RefCell::new(Some(real)),
        rival: None,
        assistant: &question,
        asked: Cell::new(0),
    };
    let before = fs::read(&settings).unwrap();
    let choose = |folder: Option<&Path>, pressed: &[Option<usize>]| {
        answers.borrow_mut().extend(pressed);
        let result = choose_secrets(&computer, &installed.setup(), folder).map(|changed| {
            assert!(changed.not_back.is_none(), "{changed:?}");
            changed.to
        });
        assert!(answers.borrow().is_empty(), "too few questions");
        assert_eq!(fs::read(&settings).unwrap(), before, "the settings tell nothing about it");
        result
    };
    let names = || secrets::Secrets::new(settings.clone()).list(&SEAL).map(|all| all.into_iter().map(|(name, _)| name).collect::<Vec<_>>());
    let files = || fs::read_dir(&folder).unwrap().count();

    // What cannot be right is told while the server still runs.
    assert!(choose(Some(&other), &[]).unwrap_err().message.contains("photo.png"));
    assert!(choose(Some(&installed.0), &[]).is_err());
    assert!(computer.server.borrow().is_some());

    for refused in [None, Some(0)] {
        assert_eq!(choose(Some(&folder), &[refused]).unwrap(), None);
        assert!(!sealed.exists() && names().is_err(), "{refused:?}");
    }
    // The first choice leaves the files where they are, and so does closing the window.
    for left in [None, Some(0)] {
        assert_eq!(choose(Some(&folder), &[Some(1), left]).unwrap(), Some(vec![]));
        assert_eq!((names().unwrap(), files()), (vec!["bank".to_owned(), "shop".into()], 2), "{left:?}");
    }
    let shop = fs::canonicalize(&folder).unwrap().join("shop.env");
    assert_eq!(choose(Some(&folder), &[Some(1), Some(7)]).unwrap(), Some(vec![shop.clone()]), "it was changed meanwhile");
    assert_eq!((files(), names().unwrap().len()), (1, 2));
    assert_eq!(choose(Some(&folder), &[Some(1), Some(1)]).unwrap(), Some(vec![]));
    assert_eq!((files(), names().unwrap().len()), (0, 2));
    assert!(choose(Some(&folder), &[]).unwrap_err().message.contains("no file in it"));

    let kept = fs::read(&sealed).unwrap();
    for refused in [None, Some(0)] {
        assert_eq!(choose(None, &[refused]).unwrap(), None);
        assert_eq!(fs::read(&sealed).unwrap(), kept, "{refused:?}");
    }
    assert_eq!(choose(None, &[Some(1)]).unwrap(), Some(vec![]));
    assert!(!sealed.exists() && names().is_err());

    // Somebody kept a copy, and puts it back.
    fs::write(&sealed, kept).unwrap();
    assert!(names().is_err());
    assert!(choose(None, &[]).unwrap_err().message.contains("keeps no secrets"));
    assert!(!sealed.exists());
    assert_eq!(SEAL.number(&sealed.display().to_string().to_lowercase()), None);
}

/// The same way with a program that is not Zerzura works, so it is Zerzura that is refused above and nothing else.
#[test]
fn the_same_window_of_another_program_can_be_used() {
    let setup = Setup::new();
    let session = setup.open();
    let program = setup.dir.join("other.exe");
    fs::write(&program, sample(false)).unwrap();
    setup.desktop.change(|d| {
        d.windows.insert(0, window(QUESTION.0, "other.exe", "Other", rect(100, 100, 300, 200)));
        d.elements.push((QUESTION, element(70, Role::Button, "OK", rect(100, 100, 100, 20))));
        d.programs.insert(QUESTION.0 as u32, program);
    });
    let button = setup.find(&session, QUESTION.0, "OK");
    setup.done(&session, "desktop_click", json!({ "ref_id": button }));
}
