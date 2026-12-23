//! Tries the tools for files on real disks: `check_files.exe <result file>`. Ends within a minute.
//! Works in a folder of its own in `%TEMP%`, needs 4 GB there, and removes it. The clipboard is left alone.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::fs::{self, OpenOptions};
    use std::io::Write;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::mpsc::{Receiver, channel};
    use std::sync::{Arc, Mutex};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime};

    use windows::Win32::Storage::FileSystem::*;
    use windows::core::HSTRING;
    use zerzura_core::config::Config;
    use zerzura_core::mode::Mode;
    use zerzura_core::platform::{Files, UserFolder};
    use zerzura_core::presence::{Answer, Presence, Question, State, StopHandler};
    use zerzura_core::session::Hub;
    use zerzura_core::tools::{self, Part};
    use zerzura_core::{Cancel, Result};
    use zerzura_windows::Desktop;

    const LARGE: u64 = 1_000_000_000;
    const MANY: usize = 2_000;

    /// A stop button that is always there, and a user who says no to everything.
    #[derive(Default)]
    struct User {
        stop: Mutex<Option<StopHandler>>,
        asked: Mutex<Vec<String>>,
    }

    impl User {
        fn press_stop(&self) {
            let stop = self.stop.lock().unwrap().clone().unwrap();
            stop();
        }
    }

    impl Presence for User {
        fn on_stop(&self, stop: StopHandler) {
            *self.stop.lock().unwrap() = Some(stop);
        }
        fn show(&self, _state: State) -> Result<()> {
            Ok(())
        }
        fn is_visible(&self) -> bool {
            true
        }
        fn ask(&self, question: &Question, _cancel: &Cancel) -> Result<Answer> {
            self.asked.lock().unwrap().push(question.text.clone());
            Ok(Answer::Closed)
        }
    }

    struct Zerzura {
        hub: Arc<Hub>,
        user: Arc<User>,
    }

    impl Zerzura {
        /// Its settings come from a file next to its own folder, as in the real app.
        fn new(mode: Mode, own: &Path) -> Self {
            let (settings, token) = (own.with_file_name("settings.json"), own.with_file_name("token"));
            write(&token, &"0".repeat(40));
            write(&settings, &format!("{{\"tokenFile\":{token:?},\"dataDir\":{own:?}}}"));
            let config = Config { mode, ..Config::load(&settings).unwrap() };
            let user = Arc::new(User::default());
            Self { hub: Hub::new(config, Arc::new(Desktop::new()), user.clone(), tools::all()), user }
        }

        /// The answer, or the problem.
        fn call(&self, tool: &str, args: &str) -> std::result::Result<String, String> {
            let session = self.hub.open().unwrap();
            let work = self.hub.start(&session, "1".parse().unwrap(), tool).unwrap_or_else(|_| panic!("{tool} is missing"));
            let output = self.hub.run(work, args.parse().unwrap());
            let text = |part: &Part| if let Part::Text(text) = part { text.clone() } else { String::new() };
            let text = output.parts.iter().map(text).collect::<Vec<_>>().join("\n");
            self.hub.close(&session);
            if output.is_error { Err(text) } else { Ok(text) }
        }

        fn copy(&self, from: &Path, to: &Path, overwrite: bool) -> std::result::Result<String, String> {
            self.call("files_copy", &format!("{{\"from\": [{from:?}], \"to\": {to:?}, \"overwrite\": {overwrite}}}"))
        }

        fn list(&self, path: &Path) -> std::result::Result<String, String> {
            self.call("files_list", &format!("{{\"path\": {path:?}}}"))
        }
    }

    /// The lines so far, and how many of them are bad.
    #[derive(Default)]
    struct Report(Mutex<(String, usize)>);

    impl Report {
        fn line(&self, good: bool, what: &str, got: impl std::fmt::Debug) {
            let mut report = self.0.lock().unwrap();
            report.1 += usize::from(!good);
            report.0 += &if good { format!("PASS  {what}\n") } else { format!("FAIL  {what}: {got:?}\n") };
        }
        fn note(&self, text: &str) {
            self.0.lock().unwrap().0 += &format!("      {text}\n");
        }
        fn refused(&self, what: &str, got: std::result::Result<String, String>, reason: &str) {
            self.line(got.as_ref().is_err_and(|error| error.contains(reason)), what, got);
        }
    }

    fn finish(report: &Report, folder: &Path) {
        for path in ["marks/marked.txt", "readonly/marked.txt", "marks copy/marks/marked.txt"] {
            let _ = unsafe { SetFileAttributesW(&HSTRING::from(folder.join(path).as_path()), FILE_ATTRIBUTE_NORMAL) };
        }
        let removed = fs::remove_dir_all(exact(folder));
        report.line(removed.is_ok(), "the folder of this check is removed", removed);
        let (lines, failed) = &*report.0.lock().unwrap();
        let text = format!("{lines}{failed} failed.\n");
        println!("{text}");
        if let Some(path) = std::env::args().nth(1) {
            let _ = fs::write(path, text);
        }
    }

    /// Names in here are taken as they are.
    fn exact(path: &Path) -> PathBuf {
        PathBuf::from(format!(r"\\?\{}", path.display()))
    }

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn halves(folder: &Path) -> usize {
        let names = fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name());
        names.filter(|name| name.to_string_lossy().contains(".part")).count()
    }

    fn junction(link: &Path, to: &Path) -> bool {
        let shell = std::env::var("ComSpec").unwrap_or("cmd.exe".into());
        let made = Command::new(shell).args(["/d", "/c", "mklink", "/J"]).args([link, to]).output();
        made.is_ok() && fs::read_link(link).is_ok()
    }

    /// The path without the disk it starts with.
    fn below_disk(path: &Path) -> &str {
        &path.to_str().unwrap()[3..]
    }

    /// The same place by way of the network, when this computer lets itself in there.
    fn through_network(path: &Path, computer: &str) -> Option<PathBuf> {
        let disk = &path.to_str().unwrap()[..1];
        let path = PathBuf::from(format!(r"\\{computer}\{disk}$\{}", below_disk(path)));
        fs::metadata(&path).is_ok().then_some(path)
    }

    /// Other ways to write the path of a folder, and `None` for those that do not exist on this computer.
    fn ways(folder: &Path) -> Vec<(&'static str, Option<PathBuf>)> {
        let text = folder.to_str().unwrap();
        let mut short = vec![0u16; 1000];
        let length = unsafe { GetShortPathNameW(&HSTRING::from(folder), Some(&mut short)) } as usize;
        let short = String::from_utf16_lossy(&short[..length.min(1000)]);
        let link = folder.with_file_name(format!("{} link", folder.file_name().unwrap().display()));
        vec![
            ("as it is", Some(folder.to_owned())),
            ("in capitals", Some(text.to_uppercase().into())),
            ("with slashes", Some(text.replace('\\', "/").into())),
            (r"with \\?\", Some(exact(folder))),
            ("by its short name", (short.contains('~') && short != text).then(|| short.into())),
            ("through a junction", junction(&link, folder).then_some(link)),
            (r"through \\localhost\C$", through_network(folder, "localhost")),
            (r"through \\127.0.0.1\C$", through_network(folder, "127.0.0.1")),
        ]
    }

    pub fn main() {
        let folder = std::env::temp_dir().join(format!("zerzura-check-files-{}", SystemTime::UNIX_EPOCH.elapsed().unwrap().as_millis()));
        fs::create_dir_all(&folder).unwrap();
        // The folder may itself be known by a short name.
        let folder: PathBuf = fs::canonicalize(&folder).unwrap().to_str().unwrap().trim_start_matches(r"\\?\").into();
        let own = folder.join("own folder of zerzura");
        write(&own.join("config.json"), "secret");
        write(&own.join("deeper").join("file.txt"), "secret");
        let (free, safe) = (Zerzura::new(Mode::Bypass, &own), Zerzura::new(Mode::Safe, &own));
        let linux = look_through_linux(&own);
        let report = Arc::new(Report::default());
        let (late, user, there) = (report.clone(), free.user.clone(), folder.clone());
        thread::spawn(move || {
            thread::sleep(Duration::from_secs(55));
            late.line(false, "this ends in time", ());
            user.press_stop();
            thread::sleep(Duration::from_secs(1));
            finish(&late, &there);
            std::process::exit(9);
        });
        let started = Instant::now();
        // A check that panics still cleans up and reports.
        let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            folders(&report, &free, &safe, &folder);
            contents(&report, &free, &folder);
            replacing(&report, &free, &folder);
            swapped(&report, &free, &folder, &own);
            paths(&report, &free, &folder, &own);
            network(&report, &free, &folder, &own);
            questions(&report, &safe, &folder);
            through_linux(&report, &free, &own, &linux);
            speed(&report, &free, &folder);
        }));
        report.line(run.is_ok(), "the checks ran to the end", "see the error output");
        report.note(&format!("all of it took {} s, and it is ended after 55 s", started.elapsed().as_secs()));
        finish(&report, &folder);
    }

    fn folders(report: &Report, free: &Zerzura, safe: &Zerzura, folder: &Path) {
        let desktop = Desktop::new();
        use UserFolder as Folder;
        for user_folder in [Folder::Desktop, Folder::Documents, Folder::Downloads, Folder::Pictures, Folder::Videos, Folder::Music] {
            let listed = safe.call("files_list", &format!("{{\"path\": \"{user_folder:?}\"}}"));
            let found = desktop.user_folder(user_folder);
            report.line(
                listed.is_ok() && found.is_ok_and(|path| path.is_some_and(|path| path.is_dir())),
                &format!("{user_folder:?} is found"),
                listed.err(),
            );
        }
        let space = desktop.free_space(folder);
        report.line(space.as_ref().is_ok_and(|free| *free > 1_000_000), "the free space is known", space);
        let listed = free.list(Path::new(r"C:\"));
        report.line(
            listed.as_ref().is_ok_and(|text| text.to_lowercase().contains("\nwindows  folder")),
            "a whole disk can be listed",
            listed.map(|text| text.len()),
        );
        let id = |path: &Path| desktop.file_id(path).unwrap();
        report.line(id(folder) != id(folder.parent().unwrap()) && id(folder) == id(&exact(folder)), "folders have numbers", id(folder));
    }

    fn contents(report: &Report, free: &Zerzura, folder: &Path) {
        let source = folder.join("marks");
        let file = source.join("marked.txt");
        write(&file, "text");
        write(&folder.join(r"marks\marked.txt:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3\r\n");
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000_000);
        OpenOptions::new().write(true).open(&file).unwrap().set_modified(time).unwrap();
        unsafe { SetFileAttributesW(&HSTRING::from(file.as_path()), FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY) }.unwrap();
        for name in ["aux.txt", "dot.", "space "] {
            fs::write(exact(&source).join(name), name).unwrap();
        }
        let deep = (0..8).fold(exact(&source), |path, n| path.join(format!("{n}").repeat(40)));
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("end.txt"), "end").unwrap();
        let linked = junction(&source.join("link"), &folder.join("own folder of zerzura"));

        let copied = free.copy(&source, &folder.join("marks copy"), false);
        let target = folder.join("marks copy").join("marks");
        report.line(copied.as_ref().is_ok_and(|text| text.contains("Copied 5 files")), "a folder is copied", &copied);
        let about = fs::metadata(target.join("marked.txt"));
        let marks = about.as_ref().map(|about| about.file_attributes() & (FILE_ATTRIBUTE_HIDDEN | FILE_ATTRIBUTE_READONLY).0).ok();
        report.line(about.and_then(|about| about.modified()).is_ok_and(|kept| kept == time), "the date is kept", ());
        report.line(marks == Some(3), "hidden and read-only are kept", marks);
        let zone = fs::read_to_string(target.join("marked.txt:Zone.Identifier"));
        report.line(zone.as_ref().is_ok_and(|text| text.contains("ZoneId=3")), "the note that it came from the internet is kept", zone);
        let odd = ["aux.txt", "dot.", "space "].map(|name| fs::read_to_string(exact(&target).join(name)).is_ok_and(|text| text == name));
        report.line(odd == [true; 3], "odd names stay as they are", odd);
        let end = exact(&target).join(deep.strip_prefix(exact(&source)).unwrap()).join("end.txt");
        report.line(fs::read_to_string(&end).is_ok_and(|text| text == "end"), "paths over 260 characters work", end.as_os_str().len());
        if linked {
            let left_out = copied.is_ok_and(|text| text.contains("Left out 1 links")) && !target.join("link").exists();
            report.line(left_out, "a junction is left out", ());
        } else {
            report.note("not tried: junctions cannot be made here");
        }
    }

    fn replacing(report: &Report, free: &Zerzura, folder: &Path) {
        let (source, out) = (folder.join("new").join("a.txt"), folder.join("old"));
        let target = out.join("a.txt");
        write(&source, "new");
        write(&target, "old");
        let is = |text: &str| fs::read_to_string(&target).is_ok_and(|now| now == text) && halves(&out) == 0;
        report.refused("an existing file is not replaced", free.copy(&source, &out, false), "already exist");

        let desktop = Desktop::new();
        write(&out.join("b.txt"), "other");
        let renamed = desktop.rename_file(&out.join("b.txt"), &target, false);
        let kind = renamed.as_ref().map_err(|e| e.kind());
        report.line(kind == Err(std::io::ErrorKind::AlreadyExists) && is("old"), "a name that was taken just now is respected", renamed);
        let copied = desktop.copy_file(&source, desktop.file_id(&source).unwrap(), &target, &mut || true);
        report.line(copied.is_err() && is("old"), "a copy does not start on an existing file", copied);

        let locked = OpenOptions::new().read(true).share_mode(0).open(&target).unwrap();
        report.refused("a target that is in use is not replaced", free.copy(&source, &out, true), "open in another program");
        drop(locked);
        report.line(is("old"), "and it keeps its contents", fs::read_dir(&out).map(|names| names.count()));
        let locked = OpenOptions::new().read(true).share_mode(0).open(&source).unwrap();
        report.refused("a source that is in use is not copied", free.copy(&source, &out, true), "open in another program");
        drop(locked);
        let done = free.copy(&source, &out, true);
        report.line(done.is_ok() && is("new"), "with overwrite it is replaced", done);

        let fixed = folder.join("readonly").join("marked.txt");
        write(&fixed, "fixed");
        unsafe { SetFileAttributesW(&HSTRING::from(fixed.as_path()), FILE_ATTRIBUTE_READONLY) }.unwrap();
        let again = folder.join("marks").join("marked.txt");
        report.refused("a read-only file is not replaced", free.copy(&again, fixed.parent().unwrap(), true), "read-only");
        let kept = fs::read_to_string(&fixed).is_ok_and(|text| text == "fixed") && halves(fixed.parent().unwrap()) == 0;
        report.line(kept, "and nothing is left of the read-only copy", ());
    }

    /// What other programs may do between a look at a file and its copy.
    fn swapped(report: &Report, free: &Zerzura, folder: &Path, own: &Path) {
        let desktop = Desktop::new();
        let (source, target) = (folder.join("new").join("a.txt"), folder.join("swapped.txt"));
        let id = |path: &Path| desktop.file_id(path).unwrap();
        let copied = desktop.copy_file(&source, id(&own.join("config.json")), &target, &mut || true);
        let kind = copied.as_ref().map_err(|e| e.kind());
        report.line(
            kind == Err(std::io::ErrorKind::StaleNetworkFileHandle),
            "another file than the one that was meant is not copied",
            &copied,
        );
        report.line(!target.exists(), "and nothing of it is left", fs::read(&target));
        for (name, text) in [("empty.txt", ""), ("short.txt", "x")] {
            let source = folder.join("sizes").join(name);
            write(&source, text);
            let copied = desktop.copy_file(&source, id(&source), &folder.join(name), &mut || true);
            report.line(
                copied.is_ok() && fs::read_to_string(folder.join(name)).is_ok_and(|now| now == text),
                "the right one is copied",
                copied,
            );
        }

        let mixed = folder.join("mixed");
        write(&mixed.join("a.txt"), "text");
        fs::hard_link(own.join("config.json"), mixed.join("notes.txt")).unwrap();
        report.refused(
            "a second name for a file of Zerzura is found in a folder",
            free.copy(&mixed, &folder.join("stolen"), false),
            "closed to you",
        );
        let named = free.copy(&folder.join("NEW").join("A.TXT"), &folder.join("named"), false);
        let names = |folder: &str| fs::read_dir(folder).map(|names| names.flatten().map(|entry| entry.file_name()).collect::<Vec<_>>());
        let found = names(folder.join("named").to_str().unwrap());
        report.line(named.is_ok() && found.as_ref().is_ok_and(|names| *names == ["a.txt"]), "a copy keeps the capitals of the name", found);
        let long = folder.join("a rather long name for a file.txt");
        write(&long, "text");
        match ways(&long).into_iter().find_map(|(how, way)| way.filter(|_| how == "by its short name")) {
            None => report.note("not tried: a short name (this disk has none)"),
            Some(short) => {
                let copied = free.copy(&short, &folder.join("named long"), false);
                let found = names(folder.join("named long").to_str().unwrap());
                let good = copied.is_ok() && found.as_ref().is_ok_and(|names| *names == ["a rather long name for a file.txt"]);
                report.line(good, "and the long name when the short one was given", found);
            }
        }
    }

    /// On the network, a folder of Zerzura is also known by the names that lead to it.
    fn network(report: &Report, free: &Zerzura, folder: &Path, own: &Path) {
        // The same names, but not the same folder.
        let mirror = folder.join("mirror");
        let twin = exact(&mirror).join(below_disk(own));
        fs::create_dir_all(&twin).unwrap();
        fs::write(twin.join("file.txt"), "text").unwrap();
        let copied = free.copy(&mirror, &folder.join("mirror copy"), false);
        report.line(copied.is_ok(), "the same names elsewhere on this disk are open", copied);
        // Some systems notice that this leads back to their own disk.
        let stays_away = |path: &PathBuf| fs::canonicalize(path).is_ok_and(|real| real.to_string_lossy().starts_with(r"\\?\UNC\"));
        let Some(away) = through_network(&mirror, "localhost").filter(stays_away) else {
            return report.note(r"not tried: the names of Zerzura's folder through \\localhost\C$ (not possible on this computer)");
        };
        report.refused("through the network they are closed", free.copy(&away, &folder.join("stolen"), false), "closed to you");
        let paste = free.call("files_to_clipboard", &format!("{{\"paths\": [{away:?}]}}"));
        report.refused("also for the clipboard", paste, "closed to you");
        let link = folder.join("link to the network");
        match std::os::windows::fs::symlink_dir(away.join(below_disk(own)), &link) {
            Ok(()) => report.refused("also through a link", free.list(&link), "closed to you"),
            Err(error) => report.note(&format!("not tried: a link to the network ({error})")),
        }
        let desktop = Desktop::new();
        let (here, there) = (desktop.free_space(folder).unwrap(), desktop.free_space(&through_network(folder, "localhost").unwrap()));
        report.line(
            there.as_ref().is_ok_and(|there| there.abs_diff(here) < 1_000_000_000),
            "the free space is known there too",
            (here, there),
        );
    }

    /// The Linux systems on this computer, and whether the folder has the same number by way of each of them.
    /// Starting one can take long, so this happens in the background.
    fn look_through_linux(own: &Path) -> Receiver<Vec<(String, String)>> {
        let (tell, told) = channel();
        let own = own.to_owned();
        thread::spawn(move || {
            let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Lxss";
            let listed = Command::new("reg.exe").args(["query", key, "/s", "/v", "DistributionName"]).output();
            let listed = listed.map(|output| String::from_utf8_lossy(&output.stdout).into_owned()).unwrap_or_default();
            let systems = listed.lines().filter_map(|line| line.split_once("REG_SZ").map(|(_, name)| name.trim().to_owned()));
            let (desktop, disk) = (Desktop::new(), own.to_str().unwrap()[..1].to_lowercase());
            let number = desktop.file_id(&own).unwrap();
            let mut found = Vec::new();
            for system in systems {
                for way in ["mnt", r"mnt\host", r"run\desktop\mnt\host"] {
                    let path = format!(r"\\wsl.localhost\{system}\{way}\{disk}\{}", below_disk(&own));
                    let says = match desktop.file_id(Path::new(&path)) {
                        Ok(id) if id == number => "the same number".into(),
                        Ok(id) => format!("ANOTHER NUMBER, {id:?} and not {number:?}"),
                        Err(error) => format!("not there: {error}"),
                    };
                    found.push((format!(r"{system}\{way}\{disk}"), says));
                }
            }
            let _ = tell.send(found);
        });
        told
    }

    fn through_linux(report: &Report, free: &Zerzura, own: &Path, linux: &Receiver<Vec<(String, String)>>) {
        match linux.recv_timeout(Duration::from_secs(10)) {
            Err(_) => report.note("not tried: Linux did not answer in time"),
            Ok(found) if found.is_empty() => report.note("not tried: no Linux on this computer"),
            Ok(found) => found.iter().for_each(|(way, says)| report.note(&format!("Zerzura's folder through {way}: {says}"))),
        }
        // These are refused by how they are written, so it does not matter whether they exist.
        let started = Instant::now();
        let below = below_disk(own);
        for (way, reason) in [
            (format!(r"\\wsl.localhost\zerzura-nowhere\mnt\c\{below}"), "Write the path on that disk"),
            (format!(r"\\wsl$\zerzura-nowhere\mnt\host\c\{below}"), "Write the path on that disk"),
            (format!(r"\\wsl.localhost\zerzura-nowhere\run\desktop\mnt\host\c\{below}"), "closed to you"),
            (format!(r"\\zerzura-nowhere\share\{below}"), "closed to you"),
        ] {
            let inside = Path::new(&way).join("config.json");
            report.refused(&format!("closed: {}", &way[..way.len() - below.len()]), free.list(Path::new(&way)), reason);
            report.refused("and what is in it", free.copy(&inside, &own.with_file_name("stolen"), false), reason);
        }
        report.line(started.elapsed() < Duration::from_millis(500), "and nothing is looked for", started.elapsed());
    }

    fn paths(report: &Report, free: &Zerzura, folder: &Path, own: &Path) {
        let source = folder.join("a rather long name");
        write(&source.join("inside").join("file.txt"), "text");
        for (how, way) in ways(&source) {
            let Some(way) = way else {
                report.note(&format!("not tried: a folder {how} (not possible on this computer)"));
                continue;
            };
            report.refused(
                &format!("a folder is not copied into itself, {how}"),
                free.copy(&source, &way.join("inside"), true),
                "into itself",
            );
            report.refused(&format!("nor the other way around, {how}"), free.copy(&way, &source, true), "into itself");
            let file = free.copy(&source.join("inside").join("file.txt"), &way.join("inside"), true);
            report.refused(&format!("nor a file onto itself, {how}"), file, "into itself");
        }
        let deeper = folder.join("deeper link");
        let mut closed = ways(own);
        closed.push(("through a junction to a folder in it", junction(&deeper, &own.join("deeper")).then_some(deeper)));
        for (how, way) in closed {
            let Some(way) = way else {
                report.note(&format!("not tried: Zerzura's folder {how} (not possible on this computer)"));
                continue;
            };
            let reason = "closed to you";
            report.refused(&format!("Zerzura's folder is not listed, {how}"), free.list(&way), reason);
            report.refused(&format!("nor copied, {how}"), free.copy(&way, &folder.join("stolen"), false), reason);
            report.refused(&format!("nor written to, {how}"), free.copy(&source, &way, true), reason);
            report.refused(&format!("nor written into, {how}"), free.copy(&source, &way.join("new"), true), reason);
            let inside = fs::read_dir(&way).unwrap().flatten().find(|entry| entry.path().is_file()).unwrap().path();
            report.refused(&format!("nor a file in it copied, {how}"), free.copy(&inside, &folder.join("stolen"), false), reason);
            report.refused(
                &format!("nor put on the clipboard, {how}"),
                free.call("files_to_clipboard", &format!("{{\"paths\": [{inside:?}]}}")),
                reason,
            );
        }
        report.refused(
            "nor copied with the folder around it",
            free.copy(folder, &folder.with_file_name("zerzura-stolen"), false),
            "closed to you",
        );
        report.line(!folder.join("stolen").exists() && !own.join("new").exists(), "and nothing of it got out or in", ());
    }

    fn questions(report: &Report, safe: &Zerzura, folder: &Path) {
        let source = folder.join("new").join("a.txt");
        let asked = || safe.user.asked.lock().unwrap().drain(..).collect::<Vec<_>>().join("\n");
        asked();
        for startup in Desktop::new().startup_folders().unwrap() {
            let what = format!("nothing gets into {} without a yes", startup.file_name().unwrap().display());
            report.refused(&what, safe.copy(&source, &startup, false), "DENIED");
            let question = asked();
            report.line(question.contains("runs by itself") && !startup.join("a.txt").exists(), "and the user is asked", question);
        }
        let started = Instant::now();
        report.refused("another computer needs a yes", safe.list(Path::new(r"\\zerzura-nowhere\share\a")), "DENIED");
        let time = started.elapsed();
        report.line(asked().contains(r"\\zerzura-nowhere\share\a"), "and the question names it", ());
        report.line(time < Duration::from_millis(500), "and it is not looked for before that", time);
    }

    fn speed(report: &Report, free: &Zerzura, folder: &Path) {
        let many = folder.join("many");
        fs::create_dir_all(&many).unwrap();
        for n in 0..MANY {
            fs::write(many.join(format!("{n}.txt")), [b'x'; 1000]).unwrap();
        }
        let started = Instant::now();
        let copied = free.copy(&many, &folder.join("many copy"), false);
        report.line(copied.as_ref().is_ok_and(|text| text.contains("Copied 2000 files")), "2,000 small files are copied", copied);
        report.note(&format!("in {} ms", started.elapsed().as_millis()));
        let started = Instant::now();
        fs::create_dir_all(folder.join("many plain")).unwrap();
        for n in 0..MANY {
            fs::copy(many.join(format!("{n}.txt")), folder.join("many plain").join(format!("{n}.txt"))).unwrap();
        }
        report.note(&format!("a plain copy takes {} ms", started.elapsed().as_millis()));
        let desktop = Desktop::new();
        let started = Instant::now();
        for n in 0..MANY {
            desktop.file_id(&many.join(format!("{n}.txt"))).unwrap();
        }
        report.note(&format!("looking up 2,000 file numbers takes {} ms, and a copy does it three times", started.elapsed().as_millis()));
        let fewer = folder.join("fewer");
        fs::create_dir_all(&fewer).unwrap();
        for n in 0..500 {
            fs::write(fewer.join(format!("{n}.txt")), [b'y'; 1000]).unwrap();
        }
        for (what, overwrite) in [("copied", false), ("replaced, each one safe on the disk before the old one goes", true)] {
            let started = Instant::now();
            let copied = free.copy(&fewer, &folder.join("fewer copy"), overwrite);
            report.line(copied.is_ok(), &format!("500 small files are {what}"), copied);
            report.note(&format!("in {} ms", started.elapsed().as_millis()));
        }
        let started = Instant::now();
        let listed = free.list(&many);
        report.line(listed.is_ok_and(|text| text.lines().count() == 501), "they are listed", ());
        report.note(&format!("in {} ms", started.elapsed().as_millis()));

        if Desktop::new().free_space(folder).unwrap() < 4 * LARGE {
            return report.line(false, "there are 4 GB free for the rest", ());
        }
        let large = folder.join("large").join("large.bin");
        fs::create_dir_all(large.parent().unwrap()).unwrap();
        let mut file = fs::File::create(&large).unwrap();
        let piece: Vec<u8> = (0..10_000_000u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 24) as u8).collect();
        for _ in 0..LARGE / piece.len() as u64 {
            file.write_all(&piece).unwrap();
        }
        file.sync_all().unwrap();
        drop(file);
        let out = folder.join("large copy");
        let started = Instant::now();
        let copied = free.copy(&large, &out, false);
        let size = fs::metadata(out.join("large.bin")).map(|about| about.len()).unwrap_or_default();
        report.line(copied.is_ok() && size == LARGE, "a file of 1 GB is copied", copied);
        report.note(&format!("in {} ms", started.elapsed().as_millis()));
        fs::remove_dir_all(&out).unwrap();
        fs::create_dir_all(&out).unwrap();
        let started = Instant::now();
        fs::copy(&large, out.join("large.bin")).unwrap();
        report.note(&format!("a plain copy takes {} ms", started.elapsed().as_millis()));
        fs::remove_dir_all(&out).unwrap();

        let (small, used) = (folder.join("new").join("a.txt"), folder.join("used"));
        write(&used.join("a.txt"), "old");
        let locked = OpenOptions::new().read(true).share_mode(0).open(used.join("a.txt")).unwrap();
        thread::scope(|scope| {
            let copy = scope.spawn(|| (free.copy(&small, &used, true), Instant::now()));
            thread::sleep(Duration::from_millis(300));
            let pressed = Instant::now();
            free.user.press_stop();
            let (ended, at) = copy.join().unwrap();
            let time = at.saturating_duration_since(pressed);
            report.refused("stop also ends the wait for a file that is in use", ended, "pressed Stop");
            report.line(time < Duration::from_millis(300) && halves(&used) == 0, "within 0.3 seconds, and nothing is left", time);
        });
        drop(locked);

        thread::scope(|scope| {
            let copy = scope.spawn(|| (free.copy(&large, &out, false), Instant::now()));
            while halves(&out) == 0 && !copy.is_finished() {
                thread::sleep(Duration::from_millis(1));
            }
            let pressed = Instant::now();
            free.user.press_stop();
            let (ended, at) = copy.join().unwrap();
            let time = at.duration_since(pressed);
            report.refused("stop ends it in the middle", ended, "0 of 1 files");
            report.line(time < Duration::from_millis(300), "within 0.3 seconds", time);
            report.note(&format!("in {} ms", time.as_millis()));
        });
        let left = fs::read_dir(&out).map(|names| names.count());
        report.line(left.as_ref().is_ok_and(|count| *count == 0), "and nothing incomplete is left", left);
    }
}
