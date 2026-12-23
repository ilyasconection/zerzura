//! Files are found, listed and copied, and nothing is lost, half written or let out on the way.
#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use common::{Called, NEVER, Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Desktop, Event};
use zerzura_core::platform::UserFolder;
use zerzura_core::presence::Answer;

/// A user with some files, apart from the folder of Zerzura itself.
struct Home {
    setup: Setup,
    session: String,
    dir: PathBuf,
}

impl Home {
    fn new(setup: Setup) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("zerzura-files-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        let home = Self { session: setup.open(), setup, dir };
        home.write("project/report.txt", "first");
        home.write("project/media/clip.mp4", &"7".repeat(300_000));
        fs::create_dir_all(home.path("OneDrive/Desktop")).unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000);
        fs::File::open(home.path("project/report.txt")).unwrap().set_modified(time).unwrap();
        home.change(|d| d.user_folders = vec![(UserFolder::Desktop, home.path("OneDrive/Desktop"))]);
        home
    }
    fn path(&self, path: &str) -> PathBuf {
        self.dir.join(path)
    }
    fn write(&self, path: &str, text: &str) {
        fs::create_dir_all(self.path(path).parent().unwrap()).unwrap();
        fs::write(self.path(path), text).unwrap();
    }
    fn read(&self, path: &str) -> String {
        fs::read_to_string(self.path(path)).unwrap_or_else(|e| panic!("{path}: {e}"))
    }
    /// Everything in a folder, and what is in there too.
    fn names(&self, path: &str) -> Vec<String> {
        let mut names = Vec::new();
        let mut open = vec![self.path(path)];
        while let Some(folder) = open.pop() {
            for entry in fs::read_dir(folder).into_iter().flatten() {
                let path = entry.unwrap().path();
                names.push(path.strip_prefix(&self.dir).unwrap().display().to_string());
                if path.is_dir() && !path.is_symlink() {
                    open.push(path);
                }
            }
        }
        names.sort();
        names
    }
    fn change(&self, change: impl FnOnce(&mut Desktop)) {
        self.setup.desktop.change(change);
    }
    fn call(&self, tool: &str, args: Value) -> Called {
        self.setup.call(&self.session, tool, args)
    }
    fn done(&self, tool: &str, args: Value) -> String {
        self.setup.done(&self.session, tool, args).text
    }
    fn refused(&self, tool: &str, args: Value) -> String {
        self.setup.refused(&self.session, tool, args)
    }
    fn copy(&self, from: &str, to: &str) -> Value {
        json!({ "from": [self.path(from)], "to": self.path(to) })
    }
    fn overwrite(&self, from: &str, to: &str) -> Value {
        json!({ "from": [self.path(from)], "to": self.path(to), "overwrite": true })
    }
    fn questions(&self) -> Vec<String> {
        self.setup.user.questions().into_iter().map(|question| question.text).collect()
    }
    fn answer(&self, choice: &str) {
        self.setup.user.answer(Answer::Choice { choice: choice.into(), text: None });
    }
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn show(path: &Path) -> String {
    path.display().to_string()
}

#[test]
fn a_folder_is_copied_to_where_the_system_keeps_the_user_folders() {
    let home = Home::new(Setup::new());
    symlink(home.path("project"), home.path("project/loop")).unwrap();
    let text = home.done("files_copy", json!({ "from": [home.path("project")], "to": "desktop\\From assistant" }));
    let target = home.path("OneDrive/Desktop/From assistant/project");
    assert_eq!(
        text,
        format!(
            "Copied 2 files, 300005 bytes:\n{}\nLeft out 1 links, which lead somewhere else: {}",
            show(&target),
            show(&home.path("project/loop"))
        )
    );
    assert_eq!(fs::read(target.join("media/clip.mp4")).unwrap(), fs::read(home.path("project/media/clip.mp4")).unwrap());
    let time = fs::metadata(target.join("report.txt")).unwrap().modified().unwrap();
    assert_eq!(time, SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000));

    let list = home.done("files_list", json!({ "path": "Desktop/From assistant/project" }));
    let lines: Vec<_> = list.lines().collect();
    assert_eq!(lines[0], format!("{}: 2 items", show(&target)));
    assert!(lines[1].starts_with("media  folder  20"), "{list}");
    assert_eq!(lines[2..], ["report.txt  5 bytes  1970-01-12T13:46:40Z"]);
    let one = home.done("files_list", json!({ "path": target.join("report.txt") }));
    assert_eq!(one, format!("{}  5 bytes  1970-01-12T13:46:40Z", show(&target.join("report.txt"))));
    assert!(home.done("files_list", json!({ "path": home.path("project") })).contains("\nloop  link"));

    let log = json!(home.setup.log()).to_string();
    assert!(log.contains("files_copy") && log.contains("files_list"));
    for word in ["report", "project", "OneDrive", "assistant", "clip"] {
        assert!(!log.contains(word), "{word} is in the log");
    }
}

#[test]
fn a_long_list_is_cut_and_says_so() {
    let home = Home::new(Setup::new());
    for n in 0..501 {
        home.write(&format!("many/{n:03}.txt"), "");
    }
    let list = home.done("files_list", json!({ "path": home.path("many") }));
    assert!(list.lines().next().unwrap().ends_with("many: 501 items, the first 500 are"), "{list}");
    assert_eq!(list.lines().count(), 501);
    assert!(list.lines().last().unwrap().starts_with("499.txt"));
}

#[test]
fn an_existing_file_is_only_replaced_on_request() {
    let home = Home::new(Setup::new());
    home.done("files_copy", home.copy("project/report.txt", "out"));
    home.write("project/report.txt", "second");
    let both = json!({ "from": [home.path("project/report.txt"), home.path("project/media")], "to": home.path("out") });
    let error = home.refused("files_copy", both);
    assert!(error.contains("Nothing was copied, because 1 of these files already exist") && error.contains("out/report.txt"), "{error}");
    assert_eq!((home.read("out/report.txt").as_str(), home.names("out")), ("first", vec!["out/report.txt".to_owned()]));

    let text = home.done("files_copy", home.overwrite("project/report.txt", "out"));
    assert!(text.ends_with("1 of the files replaced an older one."), "{text}");
    assert_eq!(home.read("out/report.txt"), "second");
    let mut renamed = home.copy("project/report.txt", "out");
    renamed["rename"] = "report 2.txt".into();
    home.done("files_copy", renamed);
    assert_eq!(home.names("out"), ["out/report 2.txt", "out/report.txt"]);
}

#[test]
fn a_file_that_appears_while_copying_is_never_replaced() {
    for overwrite in [false, true] {
        let home = Home::new(Setup::new());
        home.write("out/old.txt", "old");
        home.write("new/old.txt", "new");
        home.write("new/report.txt", "new");
        let late = home.path("out/new/report.txt");
        home.change(|d| {
            d.reaction = Some(Box::new(move |_, event| {
                if matches!(event, Event::CopyFile(_)) && !late.exists() {
                    fs::write(&late, "someone else's").unwrap();
                }
            }));
        });
        let mut args = home.copy("new", "out");
        args["overwrite"] = overwrite.into();
        let error = home.refused("files_copy", args);
        assert!(error.contains("appeared meanwhile, and it was not replaced") && error.contains("of 2 files were copied"), "{error}");
        assert_eq!(home.read("out/new/report.txt"), "someone else's");
        assert!(!home.names("out").iter().any(|name| name.contains(".part")), "{:?}", home.names("out"));
    }
}

#[test]
fn nothing_incomplete_is_left_when_the_disk_fills_up() {
    let home = Home::new(Setup::new());
    home.change(|d| d.copy_fails = Some(std::io::ErrorKind::StorageFull));
    let error = home.refused("files_copy", home.copy("project/media", "out"));
    assert!(error.contains("the disk is full. 0 of 1 files were copied."), "{error}");
    assert_eq!(home.names("out"), ["out/media"]);

    home.change(|d| d.free_space = Some(300_004));
    let error = home.refused("files_copy", home.copy("project", "elsewhere/deep"));
    assert!(error.contains("Nothing was copied: it takes 300005 bytes, and that disk has 300004 left"), "{error}");
    assert!(!home.path("elsewhere").exists());
    home.change(|d| d.free_space = Some(300_005));
    home.done("files_copy", home.copy("project", "elsewhere/deep"));
    // The old files make room for the new ones.
    home.change(|d| d.free_space = Some(300_004));
    home.done("files_copy", home.overwrite("project", "elsewhere/deep"));
}

#[test]
fn a_copy_of_a_file_that_cannot_be_changed_leaves_nothing_behind_either() {
    let home = Home::new(Setup::new());
    fs::set_permissions(home.path("project/report.txt"), fs::Permissions::from_mode(0o444)).unwrap();
    home.write("out/other.txt", "");
    let late = home.path("out/report.txt");
    home.change(|d| d.reaction = Some(Box::new(move |_, _| fs::write(&late, "late").unwrap())));
    home.refused("files_copy", home.copy("project/report.txt", "out"));
    assert_eq!(home.names("out"), ["out/other.txt", "out/report.txt"]);
    assert_eq!(home.read("out/report.txt"), "late");
}

#[test]
fn stop_ends_the_copy_of_a_large_file_at_once_and_nothing_incomplete_is_left() {
    let home = Home::new(Setup::new());
    home.write("large/large.bin", &"x".repeat(50_000_000));
    // The whole file would take 5 seconds.
    home.change(|d| d.copy_pause = Duration::from_millis(10));
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.call("files_copy", home.copy("large", "out")));
        wait_for("the copy to start", || home.names("out").iter().any(|name| name.ends_with(".part")));
        let pressed = Instant::now();
        home.setup.user.press_stop();
        let ended = copy.join().unwrap();
        assert!(pressed.elapsed() < Duration::from_millis(300), "{:?}", pressed.elapsed());
        assert!(ended.is_error && ended.text.contains("pressed Stop") && ended.text.contains("0 of 1 files"), "{}", ended.text);
    });
    assert_eq!(home.names("out"), ["out/large"]);
    assert!(home.refused("files_list", json!({ "path": home.path("out") })).contains("pressed Stop"));
}

#[test]
fn a_file_that_another_program_has_open_is_tried_again_until_stop() {
    let home = Home::new(Setup::new());
    home.change(|d| d.busy = 3);
    home.done("files_copy", home.copy("project/report.txt", "out"));

    home.change(|d| d.busy = usize::MAX);
    let error = home.refused("files_copy", home.overwrite("project/report.txt", "out"));
    assert!(error.contains("open in another program. 0 of 1 files were copied"), "{error}");
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.call("files_copy", home.overwrite("project/report.txt", "out")));
        wait_for("the copy to start", || home.names("out").iter().any(|name| name.ends_with(".part")));
        let pressed = Instant::now();
        home.setup.user.press_stop();
        let ended = copy.join().unwrap();
        assert!(pressed.elapsed() < Duration::from_millis(300), "{:?}", pressed.elapsed());
        assert!(ended.text.contains("pressed Stop") && ended.text.contains("0 of 1 files"), "{}", ended.text);
    });
    assert_eq!(home.names("out"), ["out/report.txt"]);
}

#[test]
fn what_other_programs_swap_while_copying_is_not_followed() {
    // The file whose turn is next, the one that is being opened, and the folder it goes into.
    for (swapped, done) in [("project/report.txt", 1), ("a/first.txt", 0), ("out/project", 1)] {
        let home = Home::new(Setup::new());
        home.write("a/first.txt", "first");
        fs::remove_dir_all(home.path("project/media")).unwrap();
        let own = home.setup.dir.clone();
        let (place, target) = (home.path(swapped), if swapped.starts_with("out") { own.clone() } else { own.join("token") });
        let before = fs::read_dir(&own).unwrap().count();
        home.change(|d| {
            d.reaction = Some(Box::new(move |_, event| {
                if matches!(event, Event::CopyFile(_)) && !place.is_symlink() {
                    let _ = fs::remove_file(&place).or_else(|_| fs::remove_dir_all(&place));
                    symlink(&target, &place).unwrap();
                }
            }));
        });
        let args = json!({ "from": [home.path("a/first.txt"), home.path("project")], "to": home.path("out") });
        let error = home.refused("files_copy", args);
        assert!(error.starts_with("STALE_REF") && error.contains(&format!(" {done} of 2 files were copied")), "{swapped}: {error}");
        assert!(!error.contains("Nothing was"), "{error}");
        let begun = home.setup.actions().iter().filter(|event| matches!(event, Event::CopyFile(_))).count();
        assert_eq!(begun, 1, "{swapped}: what is swapped before its turn is not even opened");
        let token = fs::read_to_string(own.join("token")).unwrap();
        for name in home.names("out") {
            assert!(!name.contains(".part"), "{name}");
            assert!(home.path(&name).is_symlink() || home.path(&name).is_dir() || home.read(&name) != token, "{name}");
        }
        assert_eq!(fs::read_dir(&own).unwrap().count(), before, "{swapped}");
    }
}

#[test]
fn stop_ends_a_copy_of_many_files() {
    let home = Home::new(Setup::new());
    for n in 0..4_000 {
        home.write(&format!("many/{n}.txt"), "x");
    }
    home.change(|d| d.copy_pause = Duration::from_millis(1));
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.call("files_copy", home.copy("many", "out")));
        wait_for("the copy to start", || home.names("out").len() > 5);
        home.setup.user.press_stop();
        let text = copy.join().unwrap().text;
        let copied = home.names("out").iter().filter(|name| name.ends_with(".txt")).count();
        assert!(text.contains(&format!(" {copied} of 4000 files were copied")), "{copied}: {text}");
    });
    let names = home.names("out");
    assert!(names.len() < 4_000 && !names.iter().any(|name| name.contains(".part")));
    thread::sleep(Duration::from_millis(100));
    assert_eq!(home.names("out").len(), names.len());
}

#[test]
fn a_copy_ends_when_the_client_cancels_or_the_stop_button_is_gone() {
    let home = Home::new(Setup::new());
    home.write("large.bin", &"x".repeat(50_000_000));
    home.change(|d| d.copy_pause = Duration::from_millis(10));
    let started = || wait_for("the copy to start", || !home.names("out").is_empty());
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.setup.call_as("one".into(), &home.session, "files_copy", home.copy("large.bin", "out")));
        started();
        let cancel = json!({ "method": "notifications/cancelled", "params": { "requestId": "one" } });
        assert_eq!(home.setup.post(&home.session, cancel).status, 202);
        assert!(copy.join().unwrap().is_error);
        assert!(home.names("out").is_empty());

        let copy = scope.spawn(|| home.call("files_copy", home.copy("large.bin", "out")));
        started();
        home.setup.user.set_broken(true);
        let ended = copy.join().unwrap();
        assert!(ended.text.contains("stop button is no longer") && ended.text.contains("0 of 1 files"), "{}", ended.text);
        assert!(home.names("out").is_empty());
    });
    let error = home.refused("files_list", json!({ "path": home.path("project") }));
    assert!(error.contains("stop button could not be shown"), "{error}");
}

#[test]
fn nothing_is_copied_into_itself_however_the_path_is_written() {
    let home = Home::new(Setup::new());
    symlink(home.path("project"), home.path("alias")).unwrap();
    symlink(home.path("project/media"), home.path("inside")).unwrap();
    home.write("out/x", "");
    symlink(home.path("project"), home.path("out/project")).unwrap();
    let before = home.names("");
    for (from, to) in [
        ("project", "project"),
        ("project", "project/media"),
        ("project", "project/new/deep"),
        ("project", "alias/media"),
        ("project", "inside"),
        ("alias", "project/media"),
        ("project", ""),
        ("project", "out"),
        ("project/report.txt", "project"),
        ("project/report.txt", "alias"),
        ("alias/report.txt", "project"),
    ] {
        let error = home.refused("files_copy", home.overwrite(from, to));
        assert!(error.contains("copied into itself. Nothing was copied"), "{from} to {to}: {error}");
    }
    // The second source would be gone by the time it is its turn.
    home.write("other/media/clip.mp4", "other");
    let args =
        json!({ "from": [home.path("other/media"), home.path("project/media/clip.mp4")], "to": home.path("project"), "overwrite": true });
    assert!(home.refused("files_copy", args).contains("into itself"));
    fs::remove_dir_all(home.path("other")).unwrap();
    assert_eq!(home.names(""), before);
    assert_eq!(home.read("project/report.txt"), "first");

    let mut beside = home.copy("project", "");
    beside["rename"] = "project 2".into();
    home.done("files_copy", beside);
    assert_eq!(home.names("project 2").len(), 3);
}

#[test]
fn names_that_differ_only_in_capitals_are_refused() {
    let home = Home::new(Setup::new());
    home.write("a/Name.txt", "1");
    home.write("b/name.TXT", "2");
    let two = json!({ "from": [home.path("a/Name.txt"), home.path("b/name.TXT")], "to": home.path("out") });
    assert!(home.refused("files_copy", two).contains("Two sources are called name.TXT"));
    home.write("a/NAME.txt", "3");
    assert!(home.refused("files_copy", home.copy("a", "out")).contains("differs only in capitals"));
    assert!(!home.path("out").exists());
}

#[test]
fn unclear_requests_are_refused_before_anything_happens() {
    let home = Home::new(Setup::new());
    let report = home.path("project/report.txt");
    let with = |name: &str, value: Value| {
        let mut args = home.copy("project/report.txt", "out");
        args[name] = value;
        args
    };
    for (args, reason) in [
        (with("rename", "../escape.txt".into()), "plain name"),
        (with("rename", "a:b".into()), "plain name"),
        (with("from", json!(["report.txt"])), "not a full path"),
        (with("from", json!([])), "1 to 100 paths"),
        (with("from", json!(vec![&report; 101])), "1 to 100 paths"),
        (with("to", r"\\.\C:\x".into()), "device"),
        (with("to", "Desktop\\a.txt:hidden".into()), "colon"),
        (json!({ "from": [report, report], "to": home.path("out"), "rename": "a" }), "single file"),
    ] {
        let error = home.refused("files_copy", args);
        assert!(error.contains(reason) && error.contains("Nothing was done"), "{error}");
    }
    assert!(home.setup.user.shown().is_empty(), "nothing is shown for what cannot be done");

    assert!(home.refused("files_copy", home.copy("missing", "out")).contains("missing: it does not exist"));
    assert!(home.refused("files_copy", home.copy("project", "project/report.txt/deep")).contains("is a file, not a folder"));
    assert!(home.refused("files_list", json!({ "path": "Music" })).contains("no Music folder"));
    home.write("out/media", "a file");
    home.write("out/report.txt/a", "a folder");
    assert!(home.refused("files_copy", home.overwrite("project/media", "out")).contains("is already a file"));
    assert!(home.refused("files_copy", home.overwrite("project/report.txt", "out")).contains("is already a folder"));
    assert_eq!(home.names("out"), ["out/media", "out/report.txt", "out/report.txt/a"]);
}

#[test]
fn a_copy_has_a_limit() {
    let home = Home::new(Setup::new());
    fs::create_dir_all(home.path("huge")).unwrap();
    for n in 0..20_001 {
        fs::File::create(home.path(&format!("huge/{n}"))).unwrap();
    }
    let error = home.refused("files_copy", home.copy("huge", "out"));
    assert!(error.contains("more than 20000 files") && error.contains("Nothing was copied"), "{error}");
    assert!(!home.path("out").exists());
}

#[test]
fn the_folder_of_zerzura_is_closed_however_the_path_is_written() {
    let home = Home::new(Setup::new());
    let own = home.setup.dir.clone();
    fs::create_dir(own.join("deep")).unwrap();
    fs::write(own.join("deep/file"), "").unwrap();
    symlink(&own, home.path("alias")).unwrap();
    symlink(own.join("deep"), home.path("deep")).unwrap();
    symlink(own.join("config.json"), home.path("settings.txt")).unwrap();
    fs::hard_link(own.join("token"), home.path("copy of nothing")).unwrap();
    // On its way out the folder would be merged into its own place.
    fs::create_dir_all(home.path("fake").join(own.file_name().unwrap())).unwrap();
    let before = fs::read_dir(&own).unwrap().count();

    let settings = fs::read_to_string(own.join("config.json")).unwrap();
    let closed = |tool: &str, args: Value| {
        let error = home.refused(tool, args.clone());
        assert!(error.starts_with("DENIED") && error.contains("closed to you"), "{tool} {args}: {error}");
        assert!(error.contains("Nothing was done"), "{error}");
    };
    let ways = [own.clone(), own.join("token"), own.join("deep"), own.join("deep/file")];
    let others = ["alias", "alias/token", "deep", "deep/file", "settings.txt", "copy of nothing"].map(|path| home.path(path));
    for path in ways.iter().chain(&others) {
        closed("files_list", json!({ "path": path }));
        closed("files_copy", json!({ "from": [path], "to": home.path("out") }));
        closed("files_to_clipboard", json!({ "paths": [home.path("project"), path] }));
        let folder = if path.is_dir() { path.clone() } else { path.parent().unwrap().to_owned() };
        if folder != home.dir {
            closed("files_copy", json!({ "from": [home.path("project")], "to": folder }));
            closed("files_copy", json!({ "from": [home.path("project")], "to": folder.join("new/deeper"), "overwrite": true }));
        }
    }
    // Also with everything around it.
    let around = own.parent().unwrap();
    closed("files_copy", json!({ "from": [around], "to": home.path("out") }));
    closed("files_to_clipboard", json!({ "paths": [around] }));
    closed("files_copy", json!({ "from": [home.path("fake").join(own.file_name().unwrap())], "to": around, "overwrite": true }));
    let onto = json!({ "from": [home.path("project/report.txt")], "to": home.dir, "rename": "settings.txt", "overwrite": true });
    closed("files_copy", onto);

    assert_eq!(fs::read_dir(&own).unwrap().count(), before);
    assert_eq!(fs::read_to_string(own.join("config.json")).unwrap(), settings);
    assert!(!home.path("out").exists());
    assert!(home.setup.desktop.change(|d| d.clipboard_files.is_empty()));
    home.done("files_list", json!({ "path": around }));
}

#[test]
fn a_second_name_for_the_key_in_an_ordinary_folder_is_found() {
    let home = Home::new(Setup::new());
    fs::hard_link(home.setup.dir.join("token"), home.path("project/media/notes.txt")).unwrap();
    let error = home.refused("files_copy", home.copy("project", "out"));
    assert!(error.starts_with("DENIED") && error.contains("notes.txt belongs to Zerzura"), "{error}");
    assert!(!home.path("out").exists());
}

#[test]
fn what_is_closed_is_not_reached_by_its_names_on_the_network_either() {
    let home = Home::new(Setup::new());
    let own = format!(r"\\nas\share\mnt\host\c{}", show(&home.setup.dir).replace('/', "\\"));
    let token = format!(r"{own}\token");
    for (tool, args) in [
        ("files_list", json!({ "path": own })),
        ("files_copy", json!({ "from": [token], "to": home.path("out") })),
        ("files_copy", json!({ "from": [home.path("project")], "to": format!(r"{own}\new") })),
        ("files_to_clipboard", json!({ "paths": [token.to_uppercase()] })),
    ] {
        let error = home.refused(tool, args);
        assert!(error.starts_with("DENIED") && error.contains("closed to you"), "{error}");
    }
    assert!(home.refused("files_list", json!({ "path": r"\\nas\share\mnt" })).starts_with("NOT_FOUND"));
}

#[test]
fn files_are_put_on_the_clipboard() {
    let home = Home::new(Setup::new());
    let paths = [home.path("project/report.txt"), home.path("project/media")];
    home.done("files_to_clipboard", json!({ "paths": paths }));
    assert_eq!(home.setup.desktop.change(|d| d.clipboard_files.clone()), paths);
    let error = home.refused("files_to_clipboard", json!({ "paths": [paths[0], home.path("missing")] }));
    assert!(error.contains("does not exist"), "{error}");

    // Another session replaces what this one put there, and this one is told before it pastes.
    let other = home.setup.open();
    home.setup.done(&other, "files_to_clipboard", json!({ "paths": [home.path("project")] }));
    assert!(home.refused("desktop_press", json!({ "combo": "ctrl+v" })).contains("Another session filled the clipboard"));
}

#[test]
fn files_do_not_wait_for_the_screen_but_the_clipboard_does() {
    let home = Home::new(Setup::new());
    let other = home.setup.open();
    thread::scope(|scope| {
        let hang = json!({ "steps": [{ "tool": "desktop_wait", "text": NEVER, "timeout_ms": 60000 }] });
        let busy = scope.spawn(|| home.setup.call_as("busy".into(), &other, "desktop_batch", hang));
        wait_for("the other session", || !home.setup.user.shown().is_empty());
        home.done("files_copy", home.copy("project", "out"));
        home.done("files_list", json!({ "path": home.path("out") }));
        let clipboard = scope.spawn(|| home.done("files_to_clipboard", json!({ "paths": [home.path("out")] })));
        thread::sleep(Duration::from_millis(100));
        assert!(!clipboard.is_finished());
        home.setup.post(&other, json!({ "method": "notifications/cancelled", "params": { "requestId": "busy" } }));
        clipboard.join().unwrap();
        busy.join().unwrap();
    });
}

#[test]
fn all_three_work_in_a_batch() {
    let home = Home::new(Setup::new());
    let out = home.path("out/project");
    let text = home.done(
        "desktop_batch",
        json!({ "steps": [
            { "tool": "files_copy", "from": [home.path("project")], "to": home.path("out") },
            { "tool": "files_list", "path": out },
            { "tool": "files_to_clipboard", "paths": [out] },
            { "tool": "desktop_press", "combo": "ctrl+v" },
        ] }),
    );
    for start in ["1 files_copy: Copied 2 files", "2 files_list: ", "3 files_to_clipboard: "] {
        assert!(text.lines().any(|line| line.starts_with(start)), "{text}");
    }
    assert!(home.setup.actions().iter().any(|event| matches!(event, Event::Key(..))));
}

// Safe mode

#[test]
fn everyday_copies_ask_nothing() {
    let home = Home::new(Setup::safe());
    home.change(|d| d.startup_folders = vec![home.path("Startup"), home.path("not there/Startup")]);
    fs::create_dir(home.path("Startup")).unwrap();
    home.done("files_copy", home.copy("project", "out"));
    home.done("files_list", json!({ "path": home.path("Startup") }));
    home.done("files_to_clipboard", json!({ "paths": [home.path("out")] }));
    home.refused("files_copy", home.copy("project/report.txt", "out/project"));
    assert!(home.questions().is_empty());
}

#[test]
fn the_key_settings_log_and_program_are_closed_wherever_they_are() {
    let elsewhere = std::env::temp_dir().join(format!("zerzura-own-{}", std::process::id()));
    fs::create_dir_all(&elsewhere).unwrap();
    let log = elsewhere.join("log.jsonl");
    let home = Home::new(Setup::with(json!({ "logFile": log, "dataDir": elsewhere.join("data") }), Vec::new));
    let own = [home.setup.dir.join("token"), home.setup.dir.join("config.json"), log, std::env::current_exe().unwrap()];
    for file in own {
        let error = home.refused("files_copy", json!({ "from": [file], "to": home.path("out") }));
        assert!(error.contains("belongs to Zerzura"), "{}: {error}", file.display());
        let name = file.file_name().unwrap();
        let args = json!({ "from": [home.path("project/report.txt")], "to": file.parent().unwrap(), "rename": name.to_string_lossy(), "overwrite": true });
        assert!(home.refused("files_copy", args).contains("belongs to Zerzura"), "{}", file.display());
    }
    // What only lies beside them is not closed.
    fs::write(elsewhere.join("other.txt"), "").unwrap();
    home.done("files_copy", json!({ "from": [elsewhere.join("other.txt")], "to": home.path("out") }));
    fs::remove_dir_all(&elsewhere).unwrap();
}

#[test]
fn replacing_files_needs_a_yes_that_names_them() {
    let home = Home::new(Setup::safe());
    home.write("out/project/report.txt", "old");
    home.write("out/project/media/clip.mp4", "old");
    home.answer("Don't allow");
    let error = home.refused("files_copy", home.overwrite("project", "out"));
    assert!(error.starts_with("DENIED"), "{error}");
    assert_eq!(home.read("out/project/report.txt"), "old");
    home.answer("Allow");
    home.done("files_copy", home.overwrite("project", "out"));
    assert_eq!(home.read("out/project/report.txt"), "first");
    home.answer("Allow");
    home.done("files_copy", home.overwrite("project/report.txt", "out/project"));
    let questions = home.questions();
    assert_eq!(questions.len(), 3);
    assert!(questions[0].contains("replace files") && questions[0].contains("clip.mp4") && questions[0].contains("out/project/"));
    assert!(questions[2].contains(&format!("\"{}\"", show(&home.path("out/project/report.txt")))), "{}", questions[2]);
}

#[test]
fn a_yes_counts_only_for_what_was_there_when_it_was_asked() {
    let home = Home::new(Setup::safe());
    home.write("out/project/report.txt", "old");
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.refused("files_copy", home.overwrite("project", "out")));
        wait_for("the question", || !home.questions().is_empty());
        home.write("out/project/media/clip.mp4", "precious");
        home.answer("Allow");
        assert!(copy.join().unwrap().starts_with("STALE_REF"));
    });
    assert_eq!((home.read("out/project/report.txt"), home.read("out/project/media/clip.mp4")), ("old".into(), "precious".into()));
}

#[test]
fn a_yes_to_replacing_is_no_yes_to_what_changed_meanwhile() {
    // What was replaced is where things run by themselves by now.
    let home = Home::new(Setup::safe());
    home.write("out/report.txt", "old");
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.refused("files_copy", home.overwrite("project/report.txt", "out")));
        wait_for("the question", || !home.questions().is_empty());
        home.change(|d| d.startup_folders = vec![home.path("out")]);
        home.answer("Allow");
        assert!(copy.join().unwrap().starts_with("STALE_REF"));
    });
    assert_eq!(home.read("out/report.txt"), "old");

    // The source leads to a file that Zerzura made only now, outside its own folder.
    let elsewhere = std::env::temp_dir().join(format!("zerzura-new-{}", std::process::id()));
    fs::create_dir_all(&elsewhere).unwrap();
    let log = elsewhere.join("log.jsonl");
    let home = Home::new(Setup::with(json!({ "mode": "safe", "logFile": log, "dataDir": elsewhere.join("data") }), Vec::new));
    home.write("out/link", "old");
    symlink(home.path("project/report.txt"), home.path("link")).unwrap();
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.refused("files_copy", home.overwrite("link", "out")));
        wait_for("the question", || !home.questions().is_empty());
        fs::rename(&log, elsewhere.join("log.old")).unwrap();
        fs::write(&log, "").unwrap();
        fs::remove_file(home.path("link")).unwrap();
        symlink(&log, home.path("link")).unwrap();
        home.answer("Allow");
        let error = copy.join().unwrap();
        assert!(error.contains("belongs to Zerzura"), "{error}");
    });
    assert_eq!(home.read("out/link"), "old");
    fs::remove_dir_all(&elsewhere).unwrap();
}

#[test]
fn what_runs_when_the_user_signs_in_needs_a_yes() {
    let home = Home::new(Setup::safe());
    fs::create_dir_all(home.path("Programs/Startup")).unwrap();
    home.write("new/Startup/tool.exe", "");
    home.write("new/STARTUP 2/tool.exe", "");
    symlink(home.path("Programs/Startup"), home.path("alias")).unwrap();
    home.change(|d| d.startup_folders = vec![home.path("Programs/Startup"), home.path("Programs/All/STARTUP 2")]);
    let refused = |args: Value| {
        let asked = home.questions().len();
        home.answer("Don't allow");
        assert!(home.refused("files_copy", args.clone()).starts_with("DENIED"), "{args}");
        let questions = home.questions();
        assert_eq!(questions.len(), asked + 1, "{args}");
        assert!(questions[asked].contains("runs by itself"), "{}", questions[asked]);
    };
    refused(home.copy("new/Startup/tool.exe", "Programs/Startup"));
    refused(home.copy("new/Startup/tool.exe", "alias"));
    refused(home.copy("new/Startup/tool.exe", "Programs/Startup/deeper"));
    refused(home.copy("new/Startup", "Programs"));
    refused(home.copy("new/STARTUP 2", "Programs/All"));
    let mut renamed = home.copy("project", "Programs/All");
    renamed["rename"] = "Startup 2".into();
    refused(renamed);
    assert_eq!(home.names("Programs"), ["Programs/Startup"]);
    home.answer("Allow");
    home.done("files_copy", home.copy("new/Startup", "Programs"));
    assert_eq!(home.read("Programs/Startup/tool.exe"), "");
}

#[test]
fn other_computers_are_not_touched_before_a_yes() {
    let home = Home::new(Setup::safe());
    symlink(r"\\nas\secret", home.path("away")).unwrap();
    symlink("away", home.path("further")).unwrap();
    let there = |path: &PathBuf| ["nas", "away", "further"].iter().any(|name| show(path).contains(name));
    let looked = || home.setup.desktop.change(|d| d.numbered.drain(..).filter(there).count());
    let asks = |tool: &str, args: Value, what: &str| {
        home.answer("Don't allow");
        assert!(home.refused(tool, args.clone()).starts_with("DENIED"), "{args}");
        let question = home.questions().pop().unwrap();
        assert!(question.contains("another computer") && question.contains(&format!("\"{what}\"")), "{question}");
        assert_eq!(looked(), 0, "{args} was opened before that");
    };
    asks("files_list", json!({ "path": r"\\nas\share\a b" }), r"\\nas\share\a b");
    asks("files_list", json!({ "path": home.path("further/deep") }), r"\\nas\secret");
    asks("files_to_clipboard", json!({ "paths": ["//nas/share/a"] }), r"\\nas\share\a");
    asks("files_copy", json!({ "from": [home.path("project")], "to": r"\\?\UNC\nas\share" }), r"\\nas\share\");
    let many = json!({ "from": [r"\\nas\share\a", r"\\nas\share\b", r"\\other\c$\d"], "to": home.path("out") });
    asks("files_copy", many, r"\\nas\share, \\other\c$");
    symlink(r"\Device\Mup\nas\share", home.path("away 2")).unwrap();
    asks("files_list", json!({ "path": home.path("away 2") }), r"\Device\Mup\nas\share");
    assert_eq!(home.questions().len(), 6);
    home.answer("Allow");
    assert!(home.refused("files_list", json!({ "path": r"\\nas\share" })).starts_with("NOT_FOUND"), "only now it is looked for");
    assert!(looked() > 0);
    // Nobody has to ask about a disk of this computer.
    let error = home.refused("files_list", json!({ "path": r"\\wsl.localhost\Ubuntu\mnt\c\Users" }));
    assert!(error.contains("such as C:\\Users") && home.questions().len() == 7, "{error}");
}

#[test]
fn a_yes_to_one_computer_is_no_yes_to_another() {
    // Here these are ordinary folders with strange names.
    for later in [false, true] {
        let home = Home::new(Setup::safe());
        for name in [r"\\nas\share", r"\\evil\share"] {
            home.write(&format!("{name}/report.txt"), name);
        }
        home.write("out/report.txt", "old");
        symlink(r"\\nas\share", home.path("away")).unwrap();
        thread::scope(|scope| {
            let copy = scope.spawn(|| home.refused("files_copy", home.overwrite("away/report.txt", "out")));
            wait_for("the first question", || !home.questions().is_empty());
            if later {
                home.answer("Allow");
                wait_for("the second question", || home.questions().len() == 2);
            }
            fs::remove_file(home.path("away")).unwrap();
            symlink(r"\\evil\share", home.path("away")).unwrap();
            home.answer("Allow");
            let error = copy.join().unwrap();
            assert!(error.starts_with("STALE_REF") && error.contains("leads somewhere else"), "{error}");
        });
        assert_eq!(home.read("out/report.txt"), "old");
        // And when nothing changes, a yes is enough.
        home.answer("Allow");
        home.answer("Allow");
        home.done("files_copy", home.overwrite("away/report.txt", "out"));
        assert_eq!(home.read("out/report.txt"), r"\\evil\share");
    }
}

#[test]
fn a_stop_right_after_the_yes_still_counts() {
    let home = Home::new(Setup::safe());
    // This session had the screen last, so the window in front is looked up once more after the answer.
    home.done("files_to_clipboard", json!({ "paths": [home.path("project")] }));
    let user = home.setup.user.clone();
    home.change(|d| {
        let mut looks = 0;
        d.on_look = Some(Box::new(move |_, _| {
            looks += usize::from(!user.questions().is_empty());
            if looks == 1 {
                user.press_stop();
            }
        }));
    });
    home.answer("Allow");
    let error = home.refused("files_list", json!({ "path": r"\\nas\share" }));
    assert!(error.contains("pressed Stop"), "{error}");
    let looked = home.setup.desktop.change(|d| d.numbered.iter().any(|path| show(path).contains("nas")));
    assert!(!looked);
}

#[test]
fn a_question_about_files_does_not_take_the_focus_from_another_session() {
    let home = Home::new(Setup::safe());
    home.write("out/report.txt", "old");
    let other = home.setup.open();
    thread::scope(|scope| {
        let copy = scope.spawn(|| home.done("files_copy", home.overwrite("project/report.txt", "out")));
        wait_for("the question", || !home.questions().is_empty());
        home.setup.done(&other, "desktop_window", json!({ "window_id": 2, "action": "focus" }));
        home.answer("Allow");
        copy.join().unwrap();
    });
    let focused: Vec<_> = home.setup.actions().into_iter().filter(|event| matches!(event, Event::FocusWindow(_))).collect();
    assert_eq!(focused.len(), 1, "{focused:?}");
}
