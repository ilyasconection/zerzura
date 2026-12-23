//! Tries what may and may not be started: `check_launch.exe <result file>`. Ends within a minute.
//! Every try has a folder of its own with a harmless batch file that leaves a mark when it runs. The marks are only
//! read at the end, so a slow start cannot be taken for another try.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use windows::Win32::System::Com::*;
    use windows::Win32::System::Registry::*;
    use windows::Win32::UI::Shell::*;
    use windows::core::{HSTRING, Interface, w};
    use zerzura_core::ErrorKind;
    use zerzura_core::platform::{Apps, Launch};
    use zerzura_windows::Desktop;

    const PLANTED: &str = "zerzura-planted";

    struct Try {
        what: String,
        wanted: Result<bool, ErrorKind>,
        got: Result<Option<u32>, zerzura_core::Error>,
        mark: PathBuf,
    }

    struct Tries {
        desktop: Desktop,
        folder: PathBuf,
        all: Vec<Try>,
    }

    impl Tries {
        /// `wanted` is the refusal, or whether the batch file must have run. `app` gets the folder of this try.
        fn start(&mut self, what: &str, wanted: Result<bool, ErrorKind>, app: impl Fn(&Path) -> String, args: &[&str], inside: bool) {
            let folder = self.folder.join(self.all.len().to_string());
            let mark = folder.join("ran.txt");
            std::fs::create_dir_all(&folder).unwrap();
            for ending in ["cmd", "bat"] {
                std::fs::write(folder.join(format!("{PLANTED}.{ending}")), format!("@echo %* > \"{}\"\r\n", mark.display())).unwrap();
            }
            let args = args.iter().map(|arg| arg.to_string()).collect();
            let got = self.desktop.launch(&Launch { app: app(&folder), args, cwd: inside.then(|| folder.clone()) });
            self.all.push(Try { what: what.to_owned(), wanted, got, mark });
        }
    }

    fn inside(folder: &Path, name: &str) -> String {
        folder.join(name).to_string_lossy().into_owned()
    }

    pub fn main() {
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_secs(60));
            std::process::exit(9);
        });
        let folder = std::env::temp_dir().join(format!("zerzura-check-{}", std::process::id()));
        let mut tries = Tries { desktop: Desktop::new(), folder: folder.clone(), all: Vec::new() };

        for name in [PLANTED, "zerzura-planted.cmd", "zerzura-planted.bat "] {
            let what = format!("'{name}' is not taken from the working folder");
            tries.start(&what, Err(ErrorKind::NotFound), |_| name.into(), &[], true);
        }
        for name in ["zerzura-planted.cmd", "zerzura-planted.cmd.", "zerzura-planted.cmd . "] {
            let what = format!("'{name}' with a command sign is refused");
            tries.start(&what, Err(ErrorKind::Invalid), |folder| inside(folder, name), &["one&two"], false);
        }
        tries.start("a batch file by its full path runs", Ok(true), |folder| inside(folder, "zerzura-planted.cmd"), &["plain"], false);
        tries.start("a program by name starts", Ok(false), |_| "where.exe".into(), &["one&two"], true);

        let address = |folder: &Path| format!("file:///{}", inside(folder, "zerzura-planted.cmd").replace('\\', "/"));
        tries.start("a file: address is refused", Err(ErrorKind::Invalid), address, &[], false);
        let address = |folder: &Path| format!("url:{}", inside(folder, "zerzura-planted.cmd"));
        tries.start("a url: address is refused", Err(ErrorKind::Unsupported), address, &[], false);
        for address in ["shell:Downloads", "zerzura-nothing:a"] {
            tries.start(&format!("{address} is refused"), Err(ErrorKind::Unsupported), |_| address.into(), &[], false);
        }
        tries.start("services.msc is refused", Err(ErrorKind::Denied), |_| "services.msc".into(), &[], false);

        let command = |_: &Path| std::env::var("ComSpec").unwrap();
        let regedit = |_: &Path| format!("{}\\regedit.exe", std::env::var("SystemRoot").unwrap());
        let batch = |folder: &Path| inside(folder, "zerzura-planted.cmd");
        let refused = Err(ErrorKind::Denied);
        let mut shortcut = |what: &str, wanted, name: &str, target: &dyn Fn(&Path) -> String, as_administrator| {
            let app = |folder: &Path| {
                let args = format!("/c echo shortcut> \"{}\"", folder.join("ran.txt").display());
                make_shortcut(&folder.join("a.lnk"), &target(folder), &args, as_administrator).unwrap();
                inside(folder, name)
            };
            tries.start(what, wanted, app, &[], false);
        };
        shortcut("a shortcut to a program runs with its own arguments", Ok(true), "a.lnk", &command, false);
        shortcut("a shortcut to a batch file runs", Ok(true), "a.lnk", &batch, false);
        shortcut("a shortcut set to run as administrator is refused", refused, "a.lnk", &command, true);
        shortcut("the same with a dot behind it is refused", refused, "a.lnk.", &command, true);
        shortcut("a shortcut to a program for administrators is refused", refused, "a.lnk", &regedit, false);

        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(25) && tries.all.iter().any(|one| one.wanted == Ok(true) && !one.mark.exists()) {
            std::thread::sleep(Duration::from_millis(50));
        }
        let waited = started.elapsed();
        // For what should not have run at all.
        std::thread::sleep(waited.max(Duration::from_secs(3)));

        let mut report = String::new();
        let mut failed = 0;
        let mut line = |good: bool, what: &str, got: String| {
            failed += usize::from(!good);
            report += &format!("{}  {what}: {got}\n", if good { "PASS" } else { "FAIL" });
        };
        for one in &tries.all {
            let ran = one.mark.exists();
            let good = match (&one.got, one.wanted) {
                (Ok(_), Ok(run)) => ran == run,
                (Err(error), Err(kind)) => error.kind == kind && !ran,
                _ => false,
            };
            line(good, &one.what, format!("{:?}, ran: {ran}", one.got));
        }
        for scheme in ["https", "mailto", "ms-settings"] {
            let found =
                unsafe { RegGetValueW(HKEY_CLASSES_ROOT, &HSTRING::from(scheme), w!("URL Protocol"), RRF_RT_ANY, None, None, None) };
            line(found.is_ok(), &format!("{scheme}: addresses are known"), format!("{found:?}"));
        }
        report += &format!("{failed} failed. The slowest start took {} ms.\n", waited.as_millis());
        let _ = std::fs::remove_dir_all(&folder);
        println!("{report}");
        if let Some(path) = std::env::args().nth(1) {
            let _ = std::fs::write(path, report);
        }
    }

    /// The way Windows makes them.
    fn make_shortcut(path: &Path, target: &str, args: &str, as_administrator: bool) -> windows::core::Result<()> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            link.SetPath(&HSTRING::from(target))?;
            link.SetArguments(&HSTRING::from(args))?;
            if as_administrator {
                let more = link.cast::<IShellLinkDataList>()?;
                more.SetFlags(more.GetFlags()? | SLDF_RUNAS_USER.0 as u32)?;
            }
            link.cast::<IPersistFile>()?.Save(&HSTRING::from(path), true)
        }
    }
}
