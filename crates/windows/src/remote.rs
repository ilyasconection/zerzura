//! Whether somebody looks at this screen from another device right now.
//!
//! Zerzura keeps its stop button and questions out of screenshots and recordings. A remote desktop program
//! also takes pictures of the screen, and there the user needs the button. Windows does not tell the two
//! apart, so this looks for a program that serves a visitor. When in doubt, the button is shown.

use std::cell::Cell;

#[cfg(windows)]
pub use live::{Finding, findings};
#[cfg(windows)]
pub(crate) use live::{Watcher, Watching, command_line, hide_from_capture, programs};

/// Remembers what Windows granted. What it turned down is asked for again.
#[derive(Default)]
pub(crate) struct Granted(Cell<Option<bool>>);

impl Granted {
    /// Says whether it is the way it is wanted now.
    pub fn ask(&self, wanted: bool, ask: impl FnOnce(bool) -> bool) -> bool {
        if self.0.get() != Some(wanted) {
            self.0.set(ask(wanted).then_some(wanted));
        }
        self.0.get() == Some(wanted)
    }
}

/// The setting `show_in_remote`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum InRemote {
    /// Only while somebody is connected.
    #[default]
    Auto,
    /// Also in every screenshot and recording.
    Always,
    Never,
}

impl InRemote {
    /// Anything else means `auto`.
    pub fn from_setting(setting: &str) -> Self {
        match setting {
            "always" => Self::Always,
            "never" => Self::Never,
            _ => Self::Auto,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visitor {
    Nobody,
    Somebody,
    Unsure,
}

/// Whose desktop a program runs on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Desk {
    Ours,
    /// Where services run. Nobody sees it.
    Service,
    OtherUser,
}

/// One running program, as far as Windows lets us see it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Process {
    pub pid: u32,
    pub desk: Desk,
    /// `None` when it runs with more rights than we have.
    pub command: Option<String>,
}

/// AnyDesk always runs, but starts one more process, its backend, for a visitor. That process says so in its command line, and
/// the log names the kind and the number of the process that wrote a line.
/// Nobody is there only when all of it looks the way it was seen to look without a visitor: at most one service, and on the
/// user's desktop nothing but the window to control it. All that is new or strange counts as unsure.
fn anydesk(processes: &[Process], logs: &[String]) -> Visitor {
    let backend = |process: &Process| match &process.command {
        Some(command) => options(command).contains(&"--backend"),
        None => logs.iter().any(|log| is_backend(log, process.pid)),
    };
    if processes.iter().any(backend) {
        return Visitor::Somebody;
    }
    let (services, others): (Vec<_>, Vec<_>) = processes.iter().partition(|process| process.desk == Desk::Service);
    let waits = |process: &&Process| {
        process.desk == Desk::Ours && process.command.as_ref().is_some_and(|command| options(command) == ["--control"])
    };
    if services.len() <= 1 && others.iter().all(waits) { Visitor::Nobody } else { Visitor::Unsure }
}

fn options(command: &str) -> Vec<&str> {
    command.split_whitespace().filter(|part| part.starts_with("--")).collect()
}

fn is_backend(log: &str, pid: u32) -> bool {
    let pid = pid.to_string();
    log.lines().any(|line| written_by(line) == Some(("back", &pid)))
}

/// `info 2026-01-31 10:00:00.000       back   4321   8765      app.backend_session - ...` gives `back` and `4321`.
fn written_by(line: &str) -> Option<(&str, &str)> {
    let mut parts = line.split_whitespace().skip_while(|part| !part.contains(':')).skip(1);
    Some((parts.next()?, parts.next()?))
}

/// A log line without anything that says who, where or when: only the module, and the beginning of a message that is known to
/// have no name in it.
pub fn without_names(line: &str) -> Option<String> {
    const KNOWN: [&str; 12] = [
        "Accept request",
        "Accepting the connect request",
        "Backend starting",
        "Backend terminating",
        "Connection closed",
        "Connection established",
        "Incoming session request",
        "Remote OS",
        "Session closed",
        "Session request",
        "Session stopped",
        "Terminated",
    ];
    let (kind, _) = written_by(line)?;
    let (before, message) = line.split_once(" - ")?;
    let module = before.split_whitespace().last()?;
    let known = KNOWN.into_iter().find(|known| message.trim_start().starts_with(known));
    let plain = |word: &str| word.chars().all(|c| c.is_ascii_alphabetic() || matches!(c, '.' | '_'));
    (plain(module) && plain(kind)).then(|| known.map_or(format!("{kind} {module}"), |known| format!("{kind} {module} - {known}")))
}

#[cfg(windows)]
mod live {
    use std::ffi::c_void;
    use std::fmt;
    use std::fs::File;
    use std::io::{Read, Seek, SeekFrom};
    use std::panic::catch_unwind;
    use std::path::PathBuf;
    use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
    use std::thread;
    use std::time::{Duration, Instant};

    use windows::Wdk::System::SystemServices::RtlGetVersion;
    use windows::Wdk::System::Threading::{NtQueryInformationProcess, ProcessCommandLineInformation};
    use windows::Win32::Foundation::{ERROR_PROC_NOT_FOUND, HANDLE, HWND, UNICODE_STRING};
    use windows::Win32::System::RemoteDesktop::{ProcessIdToSessionId, WTS_PROCESS_INFOW};
    use windows::Win32::System::SystemInformation::OSVERSIONINFOW;
    use windows::Win32::System::Threading::{GetCurrentProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowDisplayAffinity, WDA_EXCLUDEFROMCAPTURE, WDA_NONE};
    use windows::core::{BOOL, Owned, s, w};

    use super::*;
    use crate::{Function, look_up};

    /// A remote desktop program. To add one: name its file and tell how its processes and its log give a visitor away.
    struct Program {
        name: &'static str,
        /// How the names of its files begin. Companies can have an edition with a longer name.
        file: &'static str,
        /// Logs that the user may read, below a folder from the environment.
        logs: &'static [(&'static str, &'static str)],
        visitor: fn(&[Process], &[String]) -> Visitor,
    }

    const PROGRAMS: [Program; 1] = [Program {
        name: "AnyDesk",
        file: "anydesk",
        logs: &[("APPDATA", r"AnyDesk\ad.trace"), ("PROGRAMDATA", r"AnyDesk\ad.trace"), ("PROGRAMDATA", r"AnyDesk\ad_svc.trace")],
        visitor: anydesk,
    }];

    /// Leaves the window out of every screenshot and recording, or no longer. Says whether that worked.
    pub fn hide_from_capture(window: HWND, hidden: bool) -> bool {
        // Older versions would show a black box instead.
        if !can_hide() {
            return !hidden;
        }
        let affinity = if hidden { WDA_EXCLUDEFROMCAPTURE } else { WDA_NONE };
        unsafe { SetWindowDisplayAffinity(window, affinity) }.is_ok()
    }

    /// Windows 10 version 2004 or later. The usual question gives an old number to programs without a manifest.
    fn can_hide() -> bool {
        static KNOWN: OnceLock<bool> = OnceLock::new();
        *KNOWN.get_or_init(|| {
            let mut version = OSVERSIONINFOW { dwOSVersionInfoSize: size_of::<OSVERSIONINFOW>() as u32, ..Default::default() };
            unsafe { RtlGetVersion(&mut version) }.is_ok() && version.dwMajorVersion >= 10 && version.dwBuildNumber >= 19041
        })
    }

    const PAUSE: Duration = Duration::from_secs(3);
    /// Without news for this long, the last answer no longer counts.
    const OLD: Duration = Duration::from_secs(12);

    #[derive(Default)]
    struct Board {
        watching: usize,
        running: bool,
        latest: Option<(Visitor, Instant)>,
    }

    /// Looks for a visitor every few seconds, and only while something of ours is on the screen.
    pub struct Watcher {
        setting: InRemote,
        board: Arc<(Mutex<Board>, Condvar)>,
    }

    /// Keeps the watcher going until it is dropped.
    pub struct Watching(Arc<(Mutex<Board>, Condvar)>);

    fn lock(board: &Mutex<Board>) -> MutexGuard<'_, Board> {
        board.lock().unwrap_or_else(PoisonError::into_inner)
    }

    impl Watcher {
        pub fn new(setting: InRemote) -> Self {
            Self { setting, board: Arc::default() }
        }

        /// Returns with a first answer, unless that takes too long.
        pub fn watch(&self) -> Watching {
            let (board, changed) = &*self.board;
            let mut now = lock(board);
            now.watching += 1;
            if self.setting == InRemote::Auto {
                if !now.running {
                    now.latest = None;
                    let shared = self.board.clone();
                    now.running = thread::Builder::new().name("visitors".into()).spawn(move || keep_looking(&shared)).is_ok();
                }
                let wait = changed.wait_timeout_while(now, Duration::from_millis(500), |now| now.running && now.latest.is_none());
                drop(wait);
            }
            Watching(self.board.clone())
        }

        /// Whether screenshots, and so also a visitor, should see what Zerzura shows.
        pub fn exposed(&self) -> bool {
            match self.setting {
                InRemote::Always => true,
                InRemote::Never => false,
                InRemote::Auto => {
                    let latest = lock(&self.board.0).latest;
                    !latest.is_some_and(|(visitor, at)| visitor == Visitor::Nobody && at.elapsed() < OLD)
                }
            }
        }
    }

    impl Drop for Watching {
        fn drop(&mut self) {
            lock(&self.0.0).watching -= 1;
            self.0.1.notify_all();
        }
    }

    fn keep_looking((board, changed): &(Mutex<Board>, Condvar)) {
        loop {
            let visitor = catch_unwind(|| {
                let seen: Vec<Visitor> = findings().into_iter().map(|finding| finding.visitor).collect();
                [Visitor::Somebody, Visitor::Unsure].into_iter().find(|kind| seen.contains(kind)).unwrap_or(Visitor::Nobody)
            });
            let mut now = lock(board);
            now.latest = Some((visitor.unwrap_or(Visitor::Unsure), Instant::now()));
            changed.notify_all();
            let next = Instant::now() + PAUSE;
            while now.watching > 0 && Instant::now() < next {
                now = changed.wait_timeout(now, PAUSE).unwrap_or_else(PoisonError::into_inner).0;
            }
            if now.watching == 0 {
                now.running = false;
                return;
            }
        }
    }

    /// What is known about one remote desktop program. Its text has no names, numbers or addresses of anybody.
    pub struct Finding {
        pub program: &'static str,
        pub visitor: Visitor,
        pub pids: Vec<u32>,
        details: Vec<String>,
    }

    impl fmt::Display for Finding {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            write!(f, "{}: {:?}", self.program, self.visitor)?;
            self.details.iter().try_for_each(|detail| write!(f, "\n  {detail}"))
        }
    }

    pub fn findings() -> Vec<Finding> {
        let running = processes();
        let look = |program: &Program| {
            let Some(running) = &running else {
                return Finding {
                    program: program.name,
                    visitor: Visitor::Unsure,
                    pids: vec![],
                    details: vec!["no list of programs".into()],
                };
            };
            let found: Vec<Process> = running
                .iter()
                .filter(|(.., file)| file.to_ascii_lowercase().starts_with(program.file))
                .map(|(pid, desk, _)| Process { pid: *pid, desk: *desk, command: command_line(*pid) })
                .collect();
            if found.is_empty() {
                return Finding { program: program.name, visitor: Visitor::Nobody, pids: vec![], details: vec!["not running".into()] };
            }
            let logs: Vec<String> = program.logs.iter().filter_map(|(folder, file)| tail(folder, file)).collect();
            let mut details: Vec<String> = found.iter().map(|process| describe(process, &logs)).collect();
            details.push(format!("logs that can be read: {} of {}", logs.len(), program.logs.len()));
            Finding {
                program: program.name,
                visitor: (program.visitor)(&found, &logs),
                pids: found.iter().map(|p| p.pid).collect(),
                details,
            }
        };
        PROGRAMS.iter().map(look).collect()
    }

    fn describe(process: &Process, logs: &[String]) -> String {
        let plain = |option: &&str| option[2..].chars().all(|c| c.is_ascii_lowercase() || c == '-');
        let options = process.command.as_ref().map(|command| options(command).into_iter().filter(plain).collect::<Vec<_>>().join(" "));
        let kinds = logs.iter().flat_map(|log| log.lines()).filter_map(written_by);
        let mut kinds: Vec<&str> = kinds.filter(|(_, pid)| *pid == process.pid.to_string()).map(|(kind, _)| kind).collect();
        kinds.sort_unstable();
        kinds.dedup();
        let options = options.map_or("cannot be read".into(), |options| if options.is_empty() { "none".into() } else { options });
        format!(
            "process {} ({:?}): options {options}, in the log as {}",
            process.pid,
            process.desk,
            if kinds.is_empty() { "nothing".into() } else { kinds.join(" ") }
        )
    }

    /// All programs, with their file names.
    fn processes() -> Option<Vec<(u32, Desk, String)>> {
        let mut session = 0;
        unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session) }.ok()?;
        let desk = |its: u32| match its {
            _ if its == session => Desk::Ours,
            0 => Desk::Service,
            _ => Desk::OtherUser,
        };
        let name = |process: &WTS_PROCESS_INFOW| {
            (!process.pProcessName.is_null()).then(|| String::from_utf16_lossy(unsafe { process.pProcessName.as_wide() }))
        };
        let found = |process: &WTS_PROCESS_INFOW| Some((process.ProcessId, desk(process.SessionId), name(process)?));
        Some(programs(found).ok()?.into_iter().flatten().collect())
    }

    /// What `take` makes of each program that is running. The library for this is only looked up here, because it brings
    /// another one along. See [`crate::admin::LoadConfiguration`].
    pub(crate) fn programs<T>(take: impl Fn(&WTS_PROCESS_INFOW) -> T) -> windows::core::Result<Vec<T>> {
        type Enumerate = unsafe extern "system" fn(HANDLE, u32, u32, *mut *mut WTS_PROCESS_INFOW, *mut u32) -> BOOL;
        type Free = unsafe extern "system" fn(*mut c_void);
        static FOUND: OnceLock<Option<(Enumerate, Free)>> = OnceLock::new();
        let functions = FOUND.get_or_init(|| unsafe {
            let enumerate = look_up(w!("wtsapi32.dll"), s!("WTSEnumerateProcessesW"))?;
            let free = look_up(w!("wtsapi32.dll"), s!("WTSFreeMemory"))?;
            Some((std::mem::transmute::<Function, Enumerate>(enumerate), std::mem::transmute::<Function, Free>(free)))
        });
        let (enumerate, free) = functions.ok_or_else(|| windows::core::Error::from(ERROR_PROC_NOT_FOUND.to_hresult()))?;
        let (mut list, mut count) = (std::ptr::null_mut::<WTS_PROCESS_INFOW>(), 0);
        unsafe {
            enumerate(HANDLE::default(), 0, 1, &mut list, &mut count).ok()?;
            if list.is_null() {
                return Ok(Vec::new());
            }
            let taken = std::slice::from_raw_parts(list, count as usize).iter().map(take).collect();
            free(list.cast());
            Ok(taken)
        }
    }

    pub fn command_line(pid: u32) -> Option<String> {
        unsafe {
            let process = Owned::new(OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?);
            // The text itself lies behind this, in the same memory.
            let mut answer = vec![0usize; 8 * 1024];
            let size = size_of_val(&answer[..]) as u32;
            let mut used = 0;
            NtQueryInformationProcess(*process, ProcessCommandLineInformation, answer.as_mut_ptr().cast(), size, &mut used).ok().ok()?;
            let text = &*answer.as_ptr().cast::<UNICODE_STRING>();
            if text.Buffer.is_null() {
                return Some(String::new());
            }
            Some(String::from_utf16_lossy(std::slice::from_raw_parts(text.Buffer.0, usize::from(text.Length) / 2)))
        }
    }

    /// The end of a log. It is only looked through here, never kept.
    fn tail(folder: &str, file: &str) -> Option<String> {
        const MOST: u64 = 256 * 1024;
        let log = PathBuf::from(std::env::var_os(folder)?).join(file);
        let mut log = zerzura_core::admin::as_usual(|| File::open(log)).ok()?;
        let length = log.metadata().ok()?.len();
        log.seek(SeekFrom::Start(length.saturating_sub(MOST))).ok()?;
        let mut bytes = Vec::new();
        log.take(MOST).read_to_end(&mut bytes).ok()?;
        Some(String::from_utf8_lossy(&bytes).into_owned())
    }

    impl Finding {
        /// What the program last wrote about visits, without anything that says who or where.
        pub fn last_words(&self, most: usize) -> Vec<String> {
            let logs = PROGRAMS.iter().filter(|program| program.name == self.program).flat_map(|program| program.logs);
            let logs: Vec<String> = logs.filter_map(|(folder, file)| tail(folder, file)).collect();
            let lines = logs.iter().flat_map(|log| log.lines());
            let words: Vec<String> =
                lines.filter(|line| written_by(line).is_some_and(|(kind, _)| kind == "back")).filter_map(without_names).collect();
            words[words.len().saturating_sub(most)..].to_vec()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\
   info 2026-12-22 10:00:01.100       ctrl   1200   1204                                  main - * AnyDesk Windows Startup *
   info 2026-12-22 10:05:00.000       back   4321   8765              app.backend_session - Incoming session request: Somebody (123456789)
   info 2026-12-22 10:05:03.000       back   4321   8765              app.backend_session - Remote OS: Windows, Connection flags: paid
";

    fn process(pid: u32, command: Option<&str>) -> Process {
        Process { pid, desk: Desk::Ours, command: command.map(str::to_owned) }
    }

    fn seen(processes: &[Process], log: &str) -> Visitor {
        anydesk(processes, &[log.to_owned()])
    }

    fn control() -> Process {
        process(1200, Some(r#""C:\Program Files (x86)\AnyDesk\AnyDesk.exe" --control"#))
    }

    fn service(pid: u32) -> Process {
        Process { pid, desk: Desk::Service, command: None }
    }

    fn back(message: &str) -> String {
        format!("   info 2026-12-22 10:09:00.000       back   4321   8765              app.backend_session - {message}\n")
    }

    #[test]
    fn only_known_words_change_the_setting() {
        assert_eq!(InRemote::from_setting("always"), InRemote::Always);
        assert_eq!(InRemote::from_setting("never"), InRemote::Never);
        for other in ["auto", "", "Never", "no"] {
            assert_eq!(InRemote::from_setting(other), InRemote::Auto);
        }
    }

    #[test]
    fn what_windows_turned_down_is_asked_again() {
        let (granted, mut asked) = (Granted::default(), Vec::new());
        for answer in [false, true, true] {
            let is = granted.ask(true, |wanted| {
                asked.push(wanted);
                answer
            });
            assert_eq!(is, answer);
        }
        assert!(!granted.ask(false, |_| false), "still hidden, though a visitor needs to see it");
        assert!(granted.ask(false, |_| true));
        assert_eq!(asked, [true, true], "not again once it was granted");
    }

    #[test]
    fn an_anydesk_that_only_waits_is_nobody() {
        assert_eq!(seen(&[service(900), control()], LOG), Visitor::Nobody, "the backend in the log is no longer running");
        assert_eq!(seen(&[control()], ""), Visitor::Nobody);
        assert_eq!(anydesk(&[service(900)], &[]), Visitor::Nobody);
        assert_eq!(anydesk(&[], &[]), Visitor::Nobody);
    }

    #[test]
    fn a_backend_is_somebody_wherever_it_runs() {
        let backend = process(4321, Some("AnyDesk.exe --backend"));
        assert_eq!(anydesk(&[control(), backend.clone()], &[]), Visitor::Somebody);
        assert_eq!(anydesk(&[control(), Process { desk: Desk::Service, ..backend }], &[]), Visitor::Somebody);
        assert_eq!(seen(&[control(), process(4321, None)], LOG), Visitor::Somebody, "the log says what the command line does not");
        assert_eq!(seen(&[control(), service(4321)], LOG), Visitor::Somebody);
    }

    #[test]
    fn no_line_of_the_log_sends_a_running_backend_away() {
        let backend = [service(900), control(), process(4321, Some("AnyDesk.exe --backend"))];
        let hidden = [service(900), control(), process(4321, None)];
        let one_of_two_left = [back("Accept request from A."), back("Accept request from B."), back("Session stopped.")].concat();
        let odd_name = back("Incoming session request: session closed (2)");
        let next_visit = [back("Session stopped."), back("Something new")].concat();
        for log in [one_of_two_left, odd_name, next_visit] {
            assert_eq!(seen(&backend, &log), Visitor::Somebody, "{log}");
            assert_eq!(seen(&hidden, &log), Visitor::Somebody, "{log}");
        }
    }

    #[test]
    fn what_was_never_seen_without_a_visitor_is_unsure() {
        let strange = [
            vec![control(), service(900), service(901)],
            vec![control(), process(4321, None)],
            vec![control(), process(4321, Some("AnyDesk.exe --new-thing"))],
            vec![process(4321, Some("AnyDesk.exe"))],
            vec![process(4321, Some("AnyDesk.exe --control --new-thing"))],
            vec![control(), Process { desk: Desk::OtherUser, ..control() }],
        ];
        for processes in strange {
            assert_eq!(anydesk(&processes, &[]), Visitor::Unsure, "{processes:?}");
        }
    }

    #[test]
    fn nothing_personal_is_left_of_a_log_line() {
        let lines: Vec<_> = LOG.lines().filter_map(without_names).collect();
        assert_eq!(lines[1], "back app.backend_session - Incoming session request");
        assert_eq!(lines[2], "back app.backend_session - Remote OS");
        for (message, left) in [
            ("Accept request from Jane Doe.", " - Accept request"),
            ("Backend terminating (Jane Doe).", " - Backend terminating"),
            ("Logged in as Jane Doe.", ""),
            ("Connected user Jane Doe", ""),
            ("Jane Doe joined", ""),
            ("Session for Jane Doe started", ""),
            ("Client name is JANE-LAPTOP", ""),
        ] {
            assert_eq!(without_names(&back(message)).unwrap(), format!("back app.backend_session{left}"));
        }
        assert_eq!(without_names("some text"), None);
    }
}
