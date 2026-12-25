//! What safe mode asks the user, and what must not slip past it.

#![cfg(unix)]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::thread;
use std::time::Duration;

use common::{Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Event, element, rect, window};
use zerzura_core::platform::{Element, MouseButton, Press, Role, WindowId};
use zerzura_core::presence::Answer;
use zerzura_core::program::{sample, sample_of};

fn clicks(setup: &Setup) -> usize {
    setup.actions().iter().filter(|event| matches!(event, Event::Mouse(MouseButton::Left, Press::Down))).count()
}

fn asked(setup: &Setup) -> usize {
    setup.user.questions().len()
}

fn last_question(setup: &Setup) -> String {
    setup.user.questions().last().unwrap().text.clone()
}

/// The step is asked about, the user says no, and then nothing is done.
fn is_asked(setup: &Setup, session: &str, tool: &str, args: Value) -> String {
    let (before, done) = (asked(setup), setup.actions().len());
    setup.user.answer(Answer::Closed);
    let refused = setup.refused(session, tool, args.clone());
    assert!(refused.contains("DENIED"), "{tool} {args}: {refused}");
    assert_eq!((asked(setup), setup.actions().len()), (before + 1, done), "{tool} {args}");
    last_question(setup)
}

fn goes_on(setup: &Setup, session: &str, tool: &str, args: Value) {
    let before = asked(setup);
    setup.done(session, tool, args.clone());
    assert_eq!(asked(setup), before, "{tool} {args}");
}

/// Makes this the only thing on the screen.
fn dialog(setup: &Setup, app: &str, title: &str, elements: Vec<Element>) {
    setup.desktop.change(|d| {
        let mut front = window(1, app, title, rect(0, 0, 400, 300));
        front.focused = true;
        d.windows = vec![front];
        d.elements = elements.into_iter().map(|element| (WindowId(1), element)).collect();
    });
}

fn with_focus(mut element: Element) -> Element {
    element.states.focused = true;
    element
}

fn with_value(mut element: Element, value: &str) -> Element {
    element.value = value.into();
    element
}

#[test]
fn a_button_that_got_another_name_is_not_clicked() {
    let setup = Setup::safe();
    let session = setup.open();
    let save = setup.find(&session, 1, "Save");
    for (role, name) in [(Role::Button, "Delete everything"), (Role::Button, "Saved"), (Role::Link, "Save")] {
        setup.desktop.change(|d| (d.elements[0].1.role, d.elements[0].1.name) = (role, name.into()));
        for (tool, args) in [
            ("desktop_click", json!({ "ref_id": save })),
            ("desktop_act", json!({ "ref_id": save, "action": "select" })),
            ("desktop_act", json!({ "ref_id": save, "action": "press" })),
            ("desktop_hover", json!({ "ref_id": save })),
            ("desktop_click", json!({ "ref_id": save, "hold": "ctrl" })),
            ("desktop_drag", json!({ "from": { "ref_id": save }, "to": { "x": 300, "y": 200 } })),
            ("desktop_click", json!({ "ref_id": save, "effect": "send" })),
        ] {
            let error = setup.refused(&session, tool, args);
            assert!(error.starts_with("STALE_REF") && error.contains("button \"Save\"") && error.contains(name), "{tool}: {error}");
        }
    }
    assert!(setup.actions().is_empty() && asked(&setup) == 0);
    setup.desktop.change(|d| (d.elements[0].1.role, d.elements[0].1.name) = (Role::Button, "Save".into()));
    goes_on(&setup, &session, "desktop_click", json!({ "ref_id": save }));
}

#[test]
fn a_yes_for_one_button_does_not_count_for_what_it_turned_into() {
    let setup = Setup::safe();
    let session = setup.open();
    let delete = setup.find(&session, 1, "Delete");
    thread::scope(|scope| {
        let waiting = scope.spawn(|| setup.call(&session, "desktop_click", json!({ "ref_id": delete })));
        wait_for("the question", || asked(&setup) == 1);
        setup.desktop.change(|d| d.elements[2].1.name = "Pay $900".into());
        setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        let called = waiting.join().unwrap();
        assert!(called.is_error && called.text.starts_with("STALE_REF"), "{}", called.text);
    });
    assert_eq!(clicks(&setup), 0);
}

#[test]
fn text_in_a_button_counts_as_the_button() {
    let setup = Setup::safe();
    let session = setup.open();
    setup.desktop.change(|d| d.elements[2].1.name = "Yes, delete it".into());
    setup.add(1, element(50, Role::Text, "Yes, delete it", rect(110, 12, 60, 16)));
    let found = setup.done(&session, "desktop_find", json!({ "window_id": 1, "role": "text", "name": "Yes" })).text;
    let text = found.split_whitespace().find(|word| word.starts_with("@s")).unwrap();
    for args in [json!({ "ref_id": text }), json!({ "x": 120, "y": 15 }), json!({ "x": 120, "y": 15, "window_id": 1 })] {
        let question = is_asked(&setup, &session, "desktop_click", args);
        assert!(question.contains("delete something") && question.contains("\"Yes, delete it\""), "{question}");
    }
    // The window is not read as a whole for this, and nothing is left behind.
    let kept: Vec<_> = setup.desktop.change(|d| d.forgotten.iter().filter(|id| id.0 == 0).copied().collect());
    assert!(kept.is_empty());
}

#[test]
fn what_cannot_be_read_is_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    let (save, body) = (setup.find(&session, 1, "Save"), setup.find(&session, 1, "Body"));
    setup.desktop.change(|d| d.unreadable = true);
    for (tool, args) in [
        ("desktop_click", json!({ "x": 20, "y": 15 })),
        ("desktop_click", json!({ "ref_id": save })),
        ("desktop_click", json!({ "ref_id": save, "hold": "ctrl" })),
        ("desktop_act", json!({ "ref_id": save, "action": "press" })),
        ("desktop_press", json!({ "combo": "enter" })),
        ("desktop_press", json!({ "combo": "y" })),
        ("desktop_press", json!({ "combo": "alt+y", "window_id": 1 })),
        ("desktop_type", json!({ "text": "y" })),
        ("desktop_set_value", json!({ "ref_id": body, "value": "x" })),
        ("desktop_drag", json!({ "from": { "x": 20, "y": 15 }, "to": { "x": 22, "y": 15 } })),
    ] {
        let question = is_asked(&setup, &session, tool, args);
        assert!(question.contains("could not read what is there") && question.contains("in \"Letter\""), "{question}");
    }
    assert!(setup.log().iter().any(|entry| entry["event"] == "asked-to-allow" && entry["unread"] == true));
    // These do the same whatever has the focus.
    for combo in ["tab", "ctrl+c", "esc", "down"] {
        goes_on(&setup, &session, "desktop_press", json!({ "combo": combo }));
    }
    // An app that says there is nothing did answer.
    setup.desktop.change(|d| d.unreadable = false);
    goes_on(&setup, &session, "desktop_click", json!({ "x": 390, "y": 290 }));
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "enter" }));
    // A yes is enough to go on.
    setup.desktop.change(|d| d.unreadable = true);
    setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
    setup.done(&session, "desktop_click", json!({ "x": 20, "y": 15 }));
}

#[test]
fn the_assistant_cannot_talk_a_step_down() {
    let setup = Setup::safe();
    let session = setup.open();
    let delete = setup.find(&session, 1, "Delete");
    let question = is_asked(&setup, &session, "desktop_click", json!({ "ref_id": delete, "effect": "send" }));
    let (found, said) = (question.find("delete something").unwrap(), question.find("send something").unwrap());
    assert!(found < said, "{question}");
    let question = is_asked(&setup, &session, "desktop_click", json!({ "ref_id": delete, "effect": "delete" }));
    assert_eq!(question.matches("something").count(), 1, "{question}");
    let save = setup.find(&session, 1, "Save");
    is_asked(&setup, &session, "desktop_click", json!({ "ref_id": save, "effect": "pay" }));
    let log: Vec<_> = setup.log().into_iter().filter(|entry| entry["event"] == "asked-to-allow").collect();
    let words = |entry: &Value| (entry["effect"].clone(), entry["said"].clone(), entry["allowed"].clone());
    assert_eq!(words(&log[0]), ("delete".into(), "send".into(), false.into()));
    assert_eq!(words(&log[2]), (Value::Null, "pay".into(), false.into()));
}

#[test]
fn commands_are_shown_whole_with_their_folder() {
    let setup = Setup::safe();
    let session = setup.open();
    let args = json!({ "app": "C://Windows/System32/cmd.exe", "args": ["/c", "del my file", ""], "cwd": "C:\\work" });
    let question = is_asked(&setup, &session, "desktop_launch", args);
    assert!(question.contains("\"C://Windows/System32/cmd.exe /c 'del my file' ''\"\nin the folder \"C:\\work\""), "{question}");

    let filler = "echo cleaning up temporary files so the laptop is faster ".repeat(20);
    let question =
        is_asked(&setup, &session, "desktop_launch", json!({ "app": "cmd ", "args": ["/c", format!("{filler}& del /s C:\\important")] }));
    assert!(question.contains("& del /s C:\\important'\""), "{question}");
    let left_out: usize = question.split_once("\n(").unwrap().1.split(' ').next().unwrap().parse().unwrap();
    assert!(left_out > 800 && question.contains("characters in the middle are not shown)"), "{question}");

    for app in ["cmd.exe.", "wsl", "C:\\Downloads\\x.scr", "C:\\Users\\a\\Desktop\\Notes.lnk"] {
        is_asked(&setup, &session, "desktop_launch", json!({ "app": app }));
    }
    let question = is_asked(&setup, &session, "desktop_launch", json!({ "app": "chrome", "args": ["--ignore-certificate-errors"] }));
    assert!(question.contains("change security"), "{question}");
}

#[test]
fn the_run_box_and_terminals_are_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    let press = |combo: &str| json!({ "combo": combo });
    is_asked(&setup, &session, "desktop_press", press("win+r"));
    is_asked(&setup, &session, "desktop_press", press("win+x"));

    let open = with_value(with_focus(element(1, Role::ComboBox, "Open:", rect(10, 50, 300, 20))), "notepad");
    let ok = element(2, Role::Button, "OK", rect(10, 100, 80, 20));
    dialog(&setup, "explorer.exe", "Run", vec![open, ok]);
    goes_on(&setup, &session, "desktop_type", json!({ "text": "powershell -c del x" }));
    let question = is_asked(&setup, &session, "desktop_press", press("enter"));
    assert!(question.contains("install or run a program") && question.contains("enter: notepad\"\nin \"Run\""), "{question}");
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 110 }));
    is_asked(&setup, &session, "desktop_press", press("alt+o"));

    let line = with_focus(element(1, Role::Document, "Text Area", rect(0, 0, 400, 300)));
    dialog(&setup, "WindowsTerminal.exe", "~", vec![line]);
    goes_on(&setup, &session, "desktop_type", json!({ "text": "ls" }));
    for combo in ["enter", "ctrl+v", "ctrl+m"] {
        is_asked(&setup, &session, "desktop_press", press(combo));
    }
    is_asked(&setup, &session, "desktop_click", json!({ "x": 100, "y": 100, "button": "right" }));

    let address = |value: &str| with_value(with_focus(element(1, Role::TextField, "Address", rect(10, 10, 300, 20))), value);
    dialog(&setup, "explorer.exe", "Documents", vec![address("cmd /k x")]);
    let question = is_asked(&setup, &session, "desktop_press", press("enter"));
    assert!(question.contains("enter: cmd /k x"), "{question}");
    dialog(&setup, "explorer.exe", "Documents", vec![address(&std::env::temp_dir().display().to_string())]);
    goes_on(&setup, &session, "desktop_press", press("enter"));
}

#[test]
fn letters_press_the_buttons_of_a_dialog() {
    let setup = Setup::safe();
    let session = setup.open();
    let yes = element(1, Role::Button, "Yes", rect(10, 100, 80, 20));
    let no = with_focus(element(2, Role::Button, "No", rect(100, 100, 80, 20)));
    let again = element(3, Role::CheckBox, "Do this for all", rect(10, 150, 80, 20));
    dialog(&setup, "explorer.exe", "Delete File", vec![yes.clone(), no.clone(), again.clone()]);
    for (tool, args) in [
        ("desktop_press", json!({ "combo": "y" })),
        ("desktop_press", json!({ "combo": "alt+y" })),
        ("desktop_type", json!({ "text": "yes" })),
        ("desktop_batch", json!({ "steps": [{ "tool": "desktop_press", "combo": "shift+y" }] })),
    ] {
        let before = asked(&setup);
        setup.user.answer(Answer::Closed);
        assert!(setup.refused(&session, tool, args.clone()).contains("DENIED"), "{tool} {args}");
        assert_eq!(asked(&setup), before + 1, "{tool} {args}");
        assert!(last_question(&setup).contains("Yes\"\nin \"Delete File\""), "{}", last_question(&setup));
    }
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "n" }));
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "enter" }));

    // Enter agrees when nothing that could be pressed has the focus.
    let mut unfocused = no;
    unfocused.states.focused = false;
    dialog(&setup, "explorer.exe", "Delete File", vec![yes.clone(), unfocused.clone(), with_focus(again)]);
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "enter" }));

    // In a text field letters are text, except with alt.
    let name = with_focus(element(4, Role::TextField, "Name", rect(10, 50, 300, 20)));
    dialog(&setup, "app.exe", "Delete File", vec![yes, unfocused, name]);
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "y" }));
    goes_on(&setup, &session, "desktop_type", json!({ "text": "y" }));
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "alt+y" }));
}

#[test]
fn a_short_drag_is_a_click() {
    let setup = Setup::safe();
    let session = setup.open();
    let delete = setup.find(&session, 1, "Delete");
    let to = |x: i32, y: i32| json!({ "x": x, "y": y });
    for (from, to) in [
        (to(120, 15), to(125, 15)),
        // Let go outside the button, but hardly moved.
        (to(178, 28), to(183, 33)),
        // A long way, but let go in the same button.
        (to(105, 15), to(170, 15)),
        (json!({ "ref_id": delete }), to(150, 25)),
    ] {
        let question = is_asked(&setup, &session, "desktop_drag", json!({ "from": from, "to": to }));
        assert!(question.contains("delete something"), "{question}");
    }
    goes_on(&setup, &session, "desktop_drag", json!({ "from": to(120, 15), "to": to(300, 200) }));
    goes_on(&setup, &session, "desktop_drag", json!({ "from": to(20, 15), "to": to(24, 15) }));
}

#[test]
fn a_question_is_answered_before_its_time_is_up_and_only_then_the_step_is_done() {
    let setup = Setup::safe();
    let session = setup.open();
    let delete = setup.find(&session, 1, "Delete");
    thread::scope(|scope| {
        let waiting = scope.spawn(|| setup.done(&session, "desktop_click", json!({ "ref_id": delete })));
        wait_for("the question", || asked(&setup) == 1);
        thread::sleep(Duration::from_millis(50));
        assert_eq!(clicks(&setup), 0);
        setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
        waiting.join().unwrap();
    });
    assert_eq!(clicks(&setup), 1);
}

#[test]
fn opening_a_script_in_the_file_explorer_is_asked_about_but_selecting_it_is_not() {
    let setup = Setup::safe();
    let session = setup.open();
    let item = |name| with_focus(element(1, Role::Option, name, rect(10, 10, 100, 20)));
    dialog(&setup, "explorer.exe", "Downloads", vec![item("update.bat")]);
    let script = setup.find(&session, 1, "update.bat");
    goes_on(&setup, &session, "desktop_click", json!({ "ref_id": script }));
    let question = is_asked(&setup, &session, "desktop_click", json!({ "ref_id": script, "count": 2 }));
    assert!(question.contains("update.bat"), "{question}");
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "enter" }));

    // Without its folder, nobody can tell what this is. With it, there is no need to ask for a folder or a document.
    let folder = std::env::temp_dir().join(format!("zerzura-explorer-{}", std::process::id()));
    fs::create_dir_all(folder.join("holiday photos")).unwrap();
    fs::write(folder.join("report.pdf"), "x").unwrap();
    fs::write(folder.join("tool.exe"), sample(false)).unwrap();
    fs::write(folder.join("report"), sample(false)).unwrap();
    fs::write(folder.join("game.lnk"), "x").unwrap();
    fs::write(folder.join("mine.exe"), sample(true)).unwrap();
    let whole = folder.display().to_string();
    for (name, asks) in [("holiday photos", false), ("report.pdf", false), ("report", true), ("tool", true), ("game", true), ("gone", true)]
    {
        for (title, asks) in [("Downloads", true), (&whole, asks), (&format!("{whole} - File Explorer"), asks)] {
            dialog(&setup, "explorer.exe", title, vec![item(name)]);
            let shown = setup.find(&session, 1, name);
            for (tool, args) in [
                ("desktop_click", json!({ "ref_id": shown, "count": 2 })),
                ("desktop_act", json!({ "ref_id": shown, "action": "press" })),
                ("desktop_press", json!({ "combo": "enter" })),
            ] {
                if asks {
                    is_asked(&setup, &session, tool, args);
                } else {
                    goes_on(&setup, &session, tool, args);
                }
            }
        }
    }

    // A copy of Zerzura is only for the user, also when it is typed.
    let refused = |tool: &str, args: Value| {
        let before = asked(&setup);
        let text = setup.refused(&session, tool, args);
        assert!(text.contains("DENIED") && text.contains("Zerzura itself"), "{text}");
        assert_eq!(asked(&setup), before);
    };
    dialog(&setup, "explorer.exe", &whole, vec![item("mine")]);
    let mine = setup.find(&session, 1, "mine");
    refused("desktop_click", json!({ "ref_id": mine, "count": 2 }));
    refused("desktop_act", json!({ "ref_id": mine, "action": "press" }));
    refused("desktop_press", json!({ "combo": "enter" }));
    let address = |value: &str| with_value(with_focus(element(1, Role::TextField, "Address", rect(10, 10, 300, 20))), value);
    for (title, command) in [(whole.as_str(), "mine.exe mode"), (&whole, "mine mode"), ("Downloads", &format!("{whole}/mine.exe mode"))] {
        dialog(&setup, "explorer.exe", title, vec![address(command)]);
        refused("desktop_press", json!({ "combo": "enter" }));
    }
    // In another folder it is not known, so the user decides.
    dialog(&setup, "explorer.exe", "Downloads", vec![address("mine.exe mode")]);
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "enter" }));
    // Its menu does not tell which file it belongs to.
    dialog(&setup, "explorer.exe", "", vec![element(1, Role::MenuItem, "Open", rect(10, 10, 100, 20))]);
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 15 }));
    fs::remove_dir_all(&folder).unwrap();
}

/// The name of a program says nothing: `powershell.exe` can be copied to `p.exe`.
#[test]
fn programs_are_judged_by_what_they_are() {
    let setup = Setup::safe();
    let session = setup.open();
    let folder = std::env::temp_dir().join(format!("zerzura-programs-{}", std::process::id()));
    let (open, closed) = (folder.join("open"), folder.join("closed"));
    fs::create_dir_all(&open).unwrap();
    fs::create_dir_all(&closed).unwrap();
    let programs = [
        ("terminal.exe", sample_of(true, "tool.exe")),
        ("renamed.exe", sample_of(false, "MSHTA.EXE")),
        ("translated.exe", sample_of(false, "wscript.exe.mui")),
        ("ordinary.exe", sample_of(false, "viewer.exe")),
        ("broken.exe", b"MZ".to_vec()),
        ("notes.txt", b"x".to_vec()),
    ];
    for (name, contents) in &programs {
        fs::write(open.join(name), contents).unwrap();
        fs::write(closed.join(name), contents).unwrap();
    }
    fs::write(closed.join("secret.exe"), sample(false)).unwrap();
    fs::set_permissions(closed.join("secret.exe"), fs::Permissions::from_mode(0o000)).unwrap();
    // As where programs lie that an administrator installed.
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o555)).unwrap();

    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Launch(_)) {
                d.windows.push(window(10 + d.windows.len() as u64, "editor.exe", "New", rect(1000, 0, 200, 200)));
            }
        }));
    });
    for name in ["terminal.exe", "terminal", "renamed.exe", "translated.exe", "broken.exe", "secret.exe"] {
        is_asked(&setup, &session, "desktop_launch", json!({ "app": closed.join(name), "args": ["-EncodedCommand", "x"] }));
        is_asked(&setup, &session, "desktop_launch", json!({ "app": name, "cwd": closed }));
        is_asked(&setup, &session, "desktop_launch", json!({ "app": "viewer", "args": ["-a", name], "cwd": closed }));
    }
    is_asked(&setup, &session, "desktop_launch", json!({ "app": open.join("ordinary.exe") }));
    is_asked(&setup, &session, "desktop_launch", json!({ "app": "//server/share/ordinary.exe" }));
    for (app, args) in
        [(closed.join("ordinary.exe"), json!([])), (open.join("notes.txt"), json!([])), ("viewer".into(), json!(["notes.txt"]))]
    {
        goes_on(&setup, &session, "desktop_launch", json!({ "app": app, "args": args, "cwd": open }));
    }

    // It is asked about before it lies there under another name, too.
    let copy = |from: &str, name: &str| json!({ "from": [closed.join(from)], "to": open.join("new"), "rename": name });
    for (from, name) in [("terminal.exe", "p.exe"), ("terminal.exe", "p.txt"), ("notes.txt", "p.bat")] {
        let question = is_asked(&setup, &session, "files_copy", copy(from, name));
        assert!(question.contains("install or run a program") && question.contains(name), "{question}");
        assert!(!open.join("new").exists());
    }
    goes_on(&setup, &session, "files_copy", copy("notes.txt", "p.txt"));
    fs::set_permissions(&closed, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&folder).unwrap();
}

fn shown(role: Role, name: &str, top: i32) -> Element {
    element(top as u64, role, name, rect(10, top, 100, 20))
}

fn over(from: i32, to: i32) -> Value {
    json!({ "from": { "x": 20, "y": from + 5 }, "to": { "x": 40, "y": to + 5 } })
}

fn at(top: i32) -> Value {
    json!({ "x": 20, "y": top + 5 })
}

/// The window of an app where a file is chosen.
fn file_window(setup: &Setup, name: &str, mut more: Vec<Element>) {
    more.extend([with_value(shown(Role::TextField, "File name:", 200), name), shown(Role::Button, "Save", 230)]);
    dialog(setup, "editor.exe", "Save As", more);
}

/// Opens a menu on top of what is there. Windows does not list it as a window.
fn menu(setup: &Setup, entries: Vec<Element>) {
    setup.desktop.change(|d| {
        d.windows.retain(|w| w.id != WindowId(9));
        d.elements.retain(|(w, _)| *w != WindowId(9));
        d.unlisted.push(WindowId(9));
        d.windows.insert(0, window(9, "", "", rect(0, 0, 200, 300)));
        d.elements.extend(entries.into_iter().map(|entry| (WindowId(9), entry)));
    });
}

#[test]
fn a_file_that_is_dropped_on_a_program_is_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    let files = || vec![shown(Role::Option, "notes", 10), shown(Role::Option, "x", 40)];
    dialog(&setup, "explorer.exe", "Documents", files());
    let question = is_asked(&setup, &session, "desktop_drag", over(10, 40));
    assert!(question.contains("install or run a program") && question.contains("\"x\""), "{question}");
    goes_on(&setup, &session, "desktop_drag", over(10, 100));
    // The desktop is no window that Windows lists.
    setup.desktop.change(|d| d.unlisted = vec![WindowId(1)]);
    is_asked(&setup, &session, "desktop_drag", over(10, 40));
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 45, "count": 2 }));
    setup.desktop.change(|d| d.unlisted.clear());
    // The list of a window where a file is chosen runs it, too. Other lists do not.
    file_window(&setup, "", files());
    is_asked(&setup, &session, "desktop_drag", over(10, 40));
    dialog(&setup, "editor.exe", "Letter", files());
    goes_on(&setup, &session, "desktop_drag", over(10, 40));
}

#[test]
fn the_menu_of_a_file_is_asked_about_unless_it_is_harmless() {
    let setup = Setup::safe();
    let session = setup.open();
    let entries =
        || vec![shown(Role::MenuItem, "Run with PowerShell", 10), shown(Role::MenuItem, "Buka", 40), shown(Role::MenuItem, "Copy", 70)];
    let check = |asks: bool| {
        menu(&setup, entries());
        for top in [10, 40] {
            if asks {
                is_asked(&setup, &session, "desktop_click", at(top));
            } else {
                goes_on(&setup, &session, "desktop_click", at(top));
            }
        }
        goes_on(&setup, &session, "desktop_click", at(70));
    };
    dialog(&setup, "explorer.exe", "Documents", vec![with_focus(shown(Role::Option, "x", 10))]);
    check(true);
    // Its letters choose from it, also while the file still has the focus.
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "r" }));
    is_asked(&setup, &session, "desktop_type", json!({ "text": "r" }));
    // The desktop.
    setup.desktop.change(|d| d.unlisted.push(WindowId(1)));
    check(true);
    setup.desktop.change(|d| d.unlisted.clear());
    // Where a file is chosen in another app, and then anywhere else.
    file_window(&setup, "", vec![with_focus(shown(Role::Option, "x", 10))]);
    check(true);
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "r" }));
    dialog(&setup, "editor.exe", "Letter", vec![with_focus(shown(Role::Option, "x", 10))]);
    check(false);
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "r" }));
}

#[test]
fn a_result_of_the_start_menu_is_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    dialog(
        &setup,
        "SearchHost.exe",
        "Search",
        vec![shown(Role::TextField, "Search box", 10), shown(Role::Option, "x, Windows Batch File", 40)],
    );
    goes_on(&setup, &session, "desktop_click", at(10));
    let question = is_asked(&setup, &session, "desktop_click", at(40));
    assert!(question.contains("install or run a program") && question.contains("Batch File"), "{question}");
}

#[test]
fn two_quick_clicks_are_a_double_click() {
    let setup = Setup::safe();
    let session = setup.open();
    let files = || vec![shown(Role::Option, "x", 10), shown(Role::Option, "y", 40)];
    dialog(&setup, "explorer.exe", "Documents", files());
    let (x, y) = (setup.find(&session, 1, "x"), setup.find(&session, 1, "y"));
    goes_on(&setup, &session, "desktop_click", json!({ "ref_id": x }));
    is_asked(&setup, &session, "desktop_click", json!({ "ref_id": x }));
    goes_on(&setup, &session, "desktop_click", json!({ "ref_id": y }));
    // Where the last one was, by its place.
    is_asked(&setup, &session, "desktop_click", json!({ "x": 60, "y": 50 }));
    let before = asked(&setup);
    let step = json!({ "tool": "desktop_click", "x": 20, "y": 15 });
    setup.user.answer(Answer::Closed);
    assert!(setup.refused(&session, "desktop_batch", json!({ "steps": [step, step] })).contains("DENIED"));
    assert_eq!(asked(&setup), before + 1);
    // Slow ones choose the file twice, and in other apps nothing is run.
    thread::sleep(Duration::from_millis(1100));
    goes_on(&setup, &session, "desktop_click", json!({ "ref_id": x }));
    dialog(&setup, "editor.exe", "Letter", files());
    goes_on(&setup, &session, "desktop_click", at(10));
    goes_on(&setup, &session, "desktop_click", at(10));
}

/// The same question for a click, a click with a key held, and a press without the mouse, or none for all of them.
#[test]
fn a_press_and_a_click_with_a_key_are_judged_like_a_click() {
    let setup = Setup::safe();
    let session = setup.open();
    let ways = |id: &str| {
        [
            ("desktop_click", json!({ "ref_id": id })),
            ("desktop_click", json!({ "ref_id": id, "hold": "ctrl" })),
            ("desktop_click", json!({ "ref_id": id, "hold": ["shift"] })),
            ("desktop_act", json!({ "ref_id": id, "action": "press" })),
        ]
    };
    for (app, title, role, name, asks) in [
        ("shop.exe", "Cart", Role::Button, "Pay now", true),
        ("mail.exe", "Letter", Role::Button, "Send", true),
        ("editor.exe", "Letter", Role::MenuItem, "Delete", true),
        ("editor.exe", "Letter", Role::Button, "Bold", false),
        ("chrome.exe", "Page", Role::MenuItem, "Inspect", true),
        ("chrome.exe", "Page", Role::Link, "Proceed to www.bank.example.com (unsafe)", true),
        ("chrome.exe", "Page", Role::Link, "Why unsafe sites are shown", false),
        ("SearchHost.exe", "Search", Role::Option, "x, Windows Batch File", true),
        ("explorer.exe", "Documents", Role::MenuItem, "Run with PowerShell", true),
    ] {
        dialog(&setup, app, title, vec![shown(role, name, 10)]);
        let id = setup.find(&session, 1, name);
        let mut questions = Vec::new();
        for (tool, args) in ways(&id) {
            if asks {
                questions.push(is_asked(&setup, &session, tool, args));
            } else {
                goes_on(&setup, &session, tool, args);
            }
        }
        assert!(questions.windows(2).all(|pair| pair[0] == pair[1]), "{name}: {questions:?}");
        goes_on(&setup, &session, "desktop_hover", json!({ "ref_id": id }));
    }
    let elevated = |setup: &Setup| setup.desktop.change(|d| d.windows[0].elevated = true);
    dialog(&setup, "editor.exe", "Letter", vec![shown(Role::Button, "Bold", 10)]);
    let bold = setup.find(&session, 1, "Bold");
    elevated(&setup);
    let before = (asked(&setup), setup.actions().len());
    for (tool, args) in ways(&bold).into_iter().chain([("desktop_hover", json!({ "ref_id": bold }))]) {
        assert!(setup.refused(&session, tool, args).contains("runs as administrator"));
    }
    assert_eq!(before, (asked(&setup), setup.actions().len()));

    // One click in a terminal does nothing, but another button can paste there, and so could a click with a key.
    dialog(&setup, "WindowsTerminal.exe", "Terminal", vec![shown(Role::Text, "output", 10)]);
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 15, "hold": "shift" }));
    // The entry of a file is opened by a press, as by a double click.
    dialog(&setup, "explorer.exe", "Downloads", vec![shown(Role::Option, "update.bat", 10)]);
    let file = setup.find(&session, 1, "update.bat");
    goes_on(&setup, &session, "desktop_click", json!({ "ref_id": file, "hold": "ctrl" }));
    is_asked(&setup, &session, "desktop_act", json!({ "ref_id": file, "action": "press" }));
}

#[test]
fn no_way_leads_into_the_folder_of_zerzura() {
    let setup = Setup::safe();
    let session = setup.open();
    let (own, name) = (setup.dir.display().to_string(), setup.dir.file_name().unwrap().to_string_lossy().into_owned());
    let around = setup.dir.parent().unwrap().display().to_string();
    let refused = |tool: &str, args: Value| {
        let (before, done) = (asked(&setup), setup.actions().len());
        let text = setup.refused(&session, tool, args.clone());
        assert!(text.contains("DENIED") && text.contains("Zerzura itself"), "{tool} {args}: {text}");
        assert_eq!((asked(&setup), setup.actions().len()), (before, done));
    };
    let press = |combo: &str| json!({ "combo": combo });
    for path in [own.clone(), format!("{own}/app"), format!("\"{own}/app\"")] {
        dialog(&setup, "explorer.exe", "Documents", vec![with_value(with_focus(shown(Role::TextField, "Address", 10)), &path)]);
        refused("desktop_press", press("enter"));
    }
    // In a list, a tree, and wherever something could be dropped or pasted.
    dialog(&setup, "explorer.exe", &around, vec![with_focus(shown(Role::Option, &name, 10)), shown(Role::Option, "library", 40)]);
    refused("desktop_click", json!({ "x": 20, "y": 15, "count": 2 }));
    refused("desktop_press", press("enter"));
    refused("desktop_drag", over(40, 10));
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 15, "button": "right" }));
    dialog(&setup, "explorer.exe", "Local", vec![shown(Role::TreeItem, &name, 10), shown(Role::Option, "library", 40)]);
    let branch = setup.find(&session, 1, &name);
    is_asked(&setup, &session, "desktop_click", json!({ "ref_id": branch }));
    is_asked(&setup, &session, "desktop_act", json!({ "ref_id": branch, "action": "select" }));
    is_asked(&setup, &session, "desktop_drag", over(40, 10));
    setup.desktop.change(|d| d.elements[0].1.states.focused = true);
    is_asked(&setup, &session, "desktop_press", press("enter"));

    // Where another app opens or saves a file.
    let (file, inside) = (format!("{own}/app/library.dll"), format!("{name}/app/library.dll"));
    let accept = |refuses: bool, file: &str| {
        let list = || vec![shown(Role::Option, "library", 10), shown(Role::ComboBox, "Save as type:", 40)];
        for focus in [Role::TextField, Role::Option, Role::ComboBox, Role::Button] {
            file_window(&setup, file, list());
            setup.desktop.change(|d| d.elements.iter_mut().for_each(|(_, e)| e.states.focused = e.role == focus));
            if refuses {
                refused("desktop_press", press("enter"));
            } else {
                is_asked(&setup, &session, "desktop_press", press("enter"));
            }
        }
        for (tool, args) in [("desktop_click", at(230)), ("desktop_press", press("alt+s"))] {
            if refuses {
                refused(tool, args);
            } else {
                is_asked(&setup, &session, tool, args);
            }
        }
    };
    accept(true, &file);
    accept(true, &format!("\"notes.txt\" \"{file}\""));
    accept(false, &inside);
    file_window(&setup, "", vec![shown(Role::Option, &name, 10)]);
    is_asked(&setup, &session, "desktop_click", at(10));
    for name in ["notes.txt", "/work/zerzura/notes.txt"] {
        file_window(&setup, name, Vec::new());
        goes_on(&setup, &session, "desktop_click", at(230));
    }
    // Other ways to write the name of a folder.
    for name in ["ZERZUR~1/app/library.dll", "zerzura::$INDEX_ALLOCATION/app/library.dll", "C:library.dll"] {
        file_window(&setup, name, Vec::new());
        is_asked(&setup, &session, "desktop_click", at(230));
    }
}

#[test]
fn the_folder_of_zerzura_is_not_taken_away() {
    let setup = Setup::safe();
    let session = setup.open();
    let name = setup.dir.file_name().unwrap().to_string_lossy().into_owned();
    let around = setup.dir.parent().unwrap().display().to_string();
    let own = name.clone();
    let files = || vec![shown(Role::Option, &name, 10), with_focus(shown(Role::Option, "notes", 40)), shown(Role::Button, "Cut", 70)];
    dialog(&setup, "explorer.exe", "Local", files());
    is_asked(&setup, &session, "desktop_drag", over(10, 100));
    is_asked(&setup, &session, "desktop_click", at(70));
    for combo in ["ctrl+c", "ctrl+x", "ctrl+insert"] {
        is_asked(&setup, &session, "desktop_press", json!({ "combo": combo }));
    }
    goes_on(&setup, &session, "desktop_drag", over(40, 100));
    menu(&setup, vec![shown(Role::MenuItem, "Copy", 200)]);
    is_asked(&setup, &session, "desktop_click", at(200));
    // The desktop is no window that Windows lists.
    dialog(&setup, "explorer.exe", "Program Manager", files());
    setup.desktop.change(|d| d.unlisted = vec![WindowId(1)]);
    menu(&setup, vec![shown(Role::MenuItem, "Copy", 200)]);
    is_asked(&setup, &session, "desktop_click", at(200));
    setup.desktop.change(|d| d.unlisted.clear());
    // Nor is it always in front.
    dialog(&setup, "explorer.exe", "Program Manager", files());
    setup.desktop.change(|d| {
        d.unlisted = vec![WindowId(1)];
        d.elements[1].1.states.selected = Some(true);
        d.windows[0].focused = false;
        d.windows.push(window(2, "editor.exe", "Letter", rect(500, 0, 100, 100)));
        d.windows[1].focused = true;
    });
    is_asked(&setup, &session, "desktop_drag", over(40, 100));
    setup.desktop.change(|d| d.unlisted.clear());
    // With the keyboard on the button or in the menu.
    for (role, name) in [(Role::Button, "Cut"), (Role::MenuItem, "Copy")] {
        dialog(&setup, "explorer.exe", "Local", vec![shown(Role::Option, &own, 10), with_focus(shown(role, name, 70))]);
        for combo in ["enter", "space"] {
            is_asked(&setup, &session, "desktop_press", json!({ "combo": combo }));
        }
    }
    // Together with another file, that is selected too.
    dialog(&setup, "explorer.exe", "Local", files());
    setup.desktop.change(|d| (d.elements[0].1.states.selected, d.elements[1].1.states.selected) = (Some(true), Some(true)));
    is_asked(&setup, &session, "desktop_drag", over(40, 100));
    // Where a file is chosen.
    file_window(&setup, "", files());
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "ctrl+c" }));
    // The folder around it, but only when it is the one that is taken.
    let parent = setup.dir.parent().unwrap().file_name().unwrap().to_string_lossy().into_owned();
    let folders =
        || vec![shown(Role::Option, &parent, 10), with_focus(shown(Role::Option, "notes", 40)), shown(Role::Button, "Move to", 70)];
    dialog(&setup, "explorer.exe", "Local", folders());
    is_asked(&setup, &session, "desktop_drag", over(10, 100));
    goes_on(&setup, &session, "desktop_click", at(70));
    setup.desktop.change(|d| d.elements[0].1.states.selected = Some(true));
    is_asked(&setup, &session, "desktop_click", at(70));
    // Where the title tells the whole path, it surely is that folder.
    dialog(&setup, "explorer.exe", &around, files());
    let refused = setup.refused(&session, "desktop_drag", over(10, 100));
    assert!(refused.contains("Zerzura itself"), "{refused}");
}

#[test]
fn where_newer_versions_appear_is_closed_too() {
    let source = std::env::temp_dir().join(format!("versions-{}", std::process::id()));
    fs::create_dir_all(&source).unwrap();
    let setup = Setup::with(json!({ "mode": "safe", "source": source }), Vec::new);
    let session = setup.open();
    let name = source.file_name().unwrap().to_string_lossy().into_owned();
    dialog(&setup, "explorer.exe", "Work", vec![shown(Role::Option, &name, 10), shown(Role::Option, "library", 40)]);
    is_asked(&setup, &session, "desktop_click", at(10));
    is_asked(&setup, &session, "desktop_drag", over(40, 10));
    file_window(&setup, &format!("{name}/zerzura.exe"), Vec::new());
    is_asked(&setup, &session, "desktop_click", at(230));
    fs::remove_dir_all(&source).unwrap();
}

#[test]
fn a_drag_that_stays_where_it_is_opens_files_like_a_click() {
    let setup = Setup::safe();
    let session = setup.open();
    let still = json!({ "from": { "x": 20, "y": 15 }, "to": { "x": 22, "y": 15 } });
    dialog(&setup, "explorer.exe", "Documents", vec![shown(Role::Option, "x", 10)]);
    goes_on(&setup, &session, "desktop_drag", still.clone());
    is_asked(&setup, &session, "desktop_drag", still.clone());
    // The second press opens it, wherever the button is let go.
    dialog(&setup, "explorer.exe", "Documents", vec![shown(Role::Option, "y", 100)]);
    goes_on(&setup, &session, "desktop_click", at(100));
    is_asked(&setup, &session, "desktop_drag", over(100, 200));
    dialog(&setup, "explorer.exe", "Documents", vec![shown(Role::Option, "x", 40)]);
    menu(&setup, vec![shown(Role::MenuItem, "Run as administrator", 10)]);
    is_asked(&setup, &session, "desktop_drag", still);
}

#[test]
fn enter_on_a_file_where_one_is_chosen_is_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    let enter = json!({ "combo": "enter" });
    file_window(&setup, "notes.txt", vec![with_focus(shown(Role::Option, "x", 10))]);
    is_asked(&setup, &session, "desktop_press", enter.clone());
    file_window(&setup, "notes.txt", vec![shown(Role::Option, "x", 10)]);
    setup.desktop.change(|d| d.elements[1].1.states.focused = true);
    goes_on(&setup, &session, "desktop_press", enter);
}

#[test]
fn a_path_over_a_file_is_no_new_name() {
    let setup = Setup::safe();
    let session = setup.open();
    let (own, enter) = (setup.dir.display().to_string(), json!({ "combo": "enter" }));
    let field = |value: &str| with_value(with_focus(element(50, Role::TextField, "", rect(12, 12, 90, 16))), value);
    dialog(&setup, "explorer.exe", "Work", vec![shown(Role::Option, "report", 10), field(&format!("{own}/app"))]);
    assert!(setup.refused(&session, "desktop_press", enter.clone()).contains("Zerzura itself"));
    // What is scrolled out of sight is not below the field.
    dialog(&setup, "explorer.exe", "Work", vec![shown(Role::Option, "report", 10), field("x")]);
    setup.desktop.change(|d| d.elements[0].1.states.offscreen = true);
    is_asked(&setup, &session, "desktop_press", enter);
}

#[test]
fn a_drive_that_is_not_ready_stops_nothing_but_the_way_to_it() {
    let folder = std::env::temp_dir().join(format!("zerzura-drive-{}", std::process::id()));
    let (kept, work) = (folder.join("kept"), folder.join("work"));
    fs::create_dir_all(&kept).unwrap();
    fs::create_dir_all(&work).unwrap();
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o000)).unwrap();
    let setup = Setup::with(json!({ "mode": "safe", "source": kept }), Vec::new);
    let session = setup.open();
    goes_on(&setup, &session, "files_list", json!({ "path": work }));
    for path in [kept.clone(), kept.join("a.txt")] {
        assert!(setup.refused(&session, "files_list", json!({ "path": path })).contains("DENIED"));
        assert!(setup.refused(&session, "desktop_launch", json!({ "app": "explorer.exe", "args": [path] })).contains("DENIED"));
    }
    fs::set_permissions(&kept, fs::Permissions::from_mode(0o755)).unwrap();
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn a_path_in_any_field_is_judged_when_it_is_confirmed() {
    let setup = Setup::safe();
    let session = setup.open();
    let (own, enter) = (setup.dir.display().to_string(), json!({ "combo": "enter" }));
    let field = |value: &str| vec![with_value(with_focus(shown(Role::TextField, "Address", 10)), value)];
    for app in ["editor.exe", "chrome.exe"] {
        let source = format!("view-source:file://{own}/config.json");
        for path in [own.clone(), format!("{own}/config.json"), format!("file://{own}/config.json"), source] {
            dialog(&setup, app, "Open", field(&path));
            let refused = setup.refused(&session, "desktop_press", enter.clone());
            assert!(refused.contains("Zerzura itself"), "{path}: {refused}");
            // Nor is it filled in, since the app may have a button of its own for it.
            let address = setup.find(&session, 1, "Address");
            for (tool, args) in [
                ("desktop_set_value", json!({ "ref_id": address, "value": path })),
                ("desktop_type", json!({ "ref_id": address, "text": path })),
            ] {
                assert!(setup.refused(&session, tool, args).contains("Zerzura itself"), "{tool} {path}");
            }
        }
        for text in ["/work/notes", "https://example.com/zerzura", "Look at it, please", ""] {
            dialog(&setup, app, "Letter", field(text));
            goes_on(&setup, &session, "desktop_press", enter.clone());
        }
    }
}

#[test]
fn a_path_is_judged_in_whatever_way_it_is_filled_in() {
    let setup = Setup::safe();
    let session = setup.open();
    let (own, paste) = (setup.dir.display().to_string(), json!({ "combo": "ctrl+v" }));
    let field = |value: &str| vec![with_value(with_focus(shown(Role::TextField, "Address", 10)), value)];
    dialog(&setup, "chrome.exe", "Open", field(""));
    is_asked(&setup, &session, "desktop_type", json!({ "text": "file:C%3A/Users" }));
    let (start, end) = own.split_at(own.len() - 3);
    let whole = format!("{own}/file:x");

    dialog(&setup, "editor.exe", "Open", field(start));
    let address = setup.find(&session, 1, "Address");
    for (tool, args) in [
        ("desktop_type", json!({ "text": end })),
        ("desktop_type", json!({ "ref_id": address, "text": end })),
        ("desktop_set_value", json!({ "ref_id": address, "value": whole })),
        ("desktop_clipboard", json!({ "action": "set", "text": own })),
    ] {
        let refused = setup.refused(&session, tool, args.clone());
        assert!(refused.contains("Zerzura itself"), "{tool} {args}: {refused}");
    }
    for (before, copied) in [("", own.as_str()), (start, end)] {
        dialog(&setup, "editor.exe", "Open", field(before));
        setup.desktop.change(|d| d.clipboard = Some(copied.into()));
        for keys in [paste.clone(), json!({ "combo": "shift+insert" })] {
            assert!(setup.refused(&session, "desktop_press", keys).contains("Zerzura itself"), "{copied}");
        }
    }

    dialog(&setup, "editor.exe", "Letter", field("Dear "));
    goes_on(&setup, &session, "desktop_type", json!({ "text": "reader" }));
    goes_on(&setup, &session, "desktop_clipboard", json!({ "action": "set", "text": "See /work/notes" }));
    goes_on(&setup, &session, "desktop_press", paste);
}

#[test]
fn scripts_and_the_tools_for_makers_of_pages_are_asked_about_in_a_browser() {
    let setup = Setup::safe();
    let session = setup.open();
    let field = |value: &str| vec![with_value(with_focus(shown(Role::TextField, "Address", 10)), value)];
    let keys = ["f12", "ctrl+shift+i", "ctrl+shift+j", "ctrl+shift+c"];
    dialog(&setup, "chrome.exe", "Page", field("javascript"));
    for combo in keys {
        is_asked(&setup, &session, "desktop_press", json!({ "combo": combo }));
    }
    is_asked(&setup, &session, "desktop_type", json!({ "text": ":alert(1)" }));
    dialog(&setup, "chrome.exe", "Page", field("javascript:alert(1)"));
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "enter" }));
    // On the list below it.
    is_asked(&setup, &session, "desktop_click", json!({ "x": 50, "y": 200, "window_id": 1 }));
    dialog(&setup, "chrome.exe", "Page", field("example.com"));
    goes_on(&setup, &session, "desktop_click", json!({ "x": 50, "y": 200, "window_id": 1 }));
    // From behind.
    dialog(&setup, "chrome.exe", "Page", field(":alert(1)"));
    is_asked(&setup, &session, "desktop_type", json!({ "text": "javascript" }));
    dialog(&setup, "excel.exe", "Book", field("javascript"));
    for combo in keys {
        goes_on(&setup, &session, "desktop_press", json!({ "combo": combo }));
    }
    goes_on(&setup, &session, "desktop_type", json!({ "text": ": The Good Parts" }));

    let click = json!({ "x": 50, "y": 20, "window_id": 1 });
    for (app, role, name, is_risky) in [
        ("chrome.exe", Role::MenuItem, "Inspect", true),
        ("chrome.exe", Role::MenuItem, "Periksa Ctrl+Shift+I", true),
        ("editor.exe", Role::MenuItem, "Inspect", false),
        ("chrome.exe", Role::Button, "Periksa", false),
        ("chrome.exe", Role::Link, "Proceed to www.bank.example.com (unsafe)", true),
        ("chrome.exe", Role::Link, "Lanjutkan ke www.bank.example.com (tidak aman)", true),
        ("chrome.exe", Role::Link, "Why unsafe sites are shown", false),
    ] {
        dialog(&setup, app, "Page", vec![shown(role, name, 10)]);
        let step = if is_risky {
            |s: &Setup, id: &str, args| drop(is_asked(s, id, "desktop_click", args))
        } else {
            |s: &Setup, id: &str, args| goes_on(s, id, "desktop_click", args)
        };
        step(&setup, &session, click.clone());
    }
    dialog(&setup, "chrome.exe", "Page", vec![with_focus(shown(Role::MenuItem, "Inspect", 10))]);
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "enter" }));
    dialog(&setup, "chrome.exe", "Page", vec![with_focus(shown(Role::MenuItem, "Back", 10))]);
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "n" }));
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "enter" }));

    // This menu does not tell that it is open.
    dialog(&setup, "chrome.exe", "Page", vec![with_focus(shown(Role::Button, "Later", 10))]);
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "n" }));
    goes_on(&setup, &session, "desktop_type", json!({ "text": "nn" }));
    goes_on(&setup, &session, "desktop_click", json!({ "x": 20, "y": 20, "button": "right" }));
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "n" }));
    is_asked(&setup, &session, "desktop_type", json!({ "text": "nn" }));
    let later = setup.find(&session, 1, "Later");
    is_asked(&setup, &session, "desktop_type", json!({ "text": "nn", "ref_id": later }));
}

#[test]
fn a_word_that_ends_like_the_start_of_an_address_is_none() {
    let setup = Setup::safe();
    let session = setup.open();
    for text in ["File: laporan", "Profile: Anna", "Dockerfile: fixed", "a file:x"] {
        dialog(&setup, "editor.exe", "Letter", vec![with_focus(shown(Role::TextField, "Text", 10))]);
        goes_on(&setup, &session, "desktop_type", json!({ "text": text }));
        dialog(&setup, "editor.exe", "Letter", vec![with_value(with_focus(shown(Role::TextField, "Text", 10)), text)]);
        goes_on(&setup, &session, "desktop_type", json!({ "text": " more" }));
        goes_on(&setup, &session, "desktop_press", json!({ "combo": "enter" }));
    }
}

#[test]
fn what_starts_when_the_user_signs_in_is_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    let folder = std::env::temp_dir().join(format!("sign-in-{}", std::process::id())).join("Startup");
    fs::create_dir_all(&folder).unwrap();
    setup.desktop.change(|d| d.startup_folders = vec![folder.clone()]);
    let enter = json!({ "combo": "enter" });
    file_window(&setup, &folder.join("a.txt").display().to_string(), Vec::new());
    is_asked(&setup, &session, "desktop_click", at(230));
    for name in ["/work/../Startup/a.txt", "/work/STARTU~1/a.txt"] {
        file_window(&setup, name, Vec::new());
        is_asked(&setup, &session, "desktop_click", at(230));
    }
    let address = with_value(with_focus(shown(Role::TextField, "Address", 10)), &folder.display().to_string());
    for app in ["explorer.exe", "editor.exe"] {
        dialog(&setup, app, "Work", vec![address.clone()]);
        is_asked(&setup, &session, "desktop_press", enter.clone());
    }
    let ref_id = setup.find(&session, 1, "Address");
    let path = folder.join("a.txt").display().to_string();
    is_asked(&setup, &session, "desktop_set_value", json!({ "ref_id": ref_id, "value": path }));
    is_asked(&setup, &session, "desktop_type", json!({ "ref_id": ref_id, "text": path }));
    goes_on(&setup, &session, "desktop_clipboard", json!({ "action": "set", "text": path }));
    is_asked(&setup, &session, "desktop_press", json!({ "combo": "ctrl+v" }));
    dialog(&setup, "explorer.exe", "Programs", vec![shown(Role::Option, "Startup", 10), shown(Role::Option, "tool", 40)]);
    is_asked(&setup, &session, "desktop_click", at(10));
    is_asked(&setup, &session, "desktop_drag", over(40, 10));
    fs::remove_dir_all(folder.parent().unwrap()).unwrap();
}

#[test]
fn a_command_in_the_address_field_is_asked_about_although_a_file_has_its_name() {
    let setup = Setup::safe();
    let session = setup.open();
    let folder = std::env::temp_dir().join(format!("commands-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    for name in ["cmd.txt", "powershell -c x.txt", "drawing.xyz"] {
        fs::write(folder.join(name), "x").unwrap();
    }
    let (title, enter) = (folder.display().to_string(), json!({ "combo": "enter" }));
    let type_in = |value: &str| {
        dialog(&setup, "explorer.exe", &title, vec![with_value(with_focus(shown(Role::TextField, "Address", 10)), value)]);
    };
    for command in ["cmd", "powershell -c x", "cmd.txt"] {
        type_in(command);
        is_asked(&setup, &session, "desktop_press", enter.clone());
    }
    for path in [title.clone(), format!("{title}/cmd.txt")] {
        type_in(&path);
        goes_on(&setup, &session, "desktop_press", enter.clone());
    }
    // Shown in the list it surely is that file, but nobody knows what opens the last one.
    dialog(&setup, "explorer.exe", &title, vec![with_focus(shown(Role::Option, "cmd", 10))]);
    goes_on(&setup, &session, "desktop_press", enter.clone());
    dialog(&setup, "explorer.exe", &title, vec![with_focus(shown(Role::Option, "drawing", 10))]);
    is_asked(&setup, &session, "desktop_press", enter);
    fs::remove_dir_all(&folder).unwrap();
}

#[test]
fn commands_have_more_ways_in_than_terminals() {
    let setup = Setup::safe();
    let session = setup.open();
    let press = |combo: &str| json!({ "combo": combo });
    // A terminal in an editor.
    dialog(&setup, "code.exe", "notes - Editor", vec![with_focus(shown(Role::TextField, "Terminal 1, bash", 10))]);
    for combo in ["enter", "ctrl+v"] {
        is_asked(&setup, &session, "desktop_press", press(combo));
    }
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 15, "button": "right" }));
    dialog(&setup, "code.exe", "notes - Editor", vec![with_focus(shown(Role::TextField, "notes", 10))]);
    goes_on(&setup, &session, "desktop_press", press("enter"));
    // The program that shows what is running also starts something new.
    dialog(&setup, "Taskmgr.exe", "Create new task", vec![with_focus(shown(Role::ComboBox, "Open:", 10)), shown(Role::Button, "OK", 40)]);
    is_asked(&setup, &session, "desktop_press", press("enter"));
    is_asked(&setup, &session, "desktop_click", at(40));
    // A program in an archive.
    let archive = || vec![with_focus(shown(Role::Option, "setup.exe", 10)), shown(Role::Option, "notes.txt", 40)];
    dialog(&setup, "archive.exe", "tools", archive());
    is_asked(&setup, &session, "desktop_press", press("enter"));
    is_asked(&setup, &session, "desktop_click", json!({ "x": 20, "y": 15, "count": 2 }));
    goes_on(&setup, &session, "desktop_click", json!({ "x": 20, "y": 45, "count": 2 }));
    // What a shortcut starts can be changed in its properties.
    dialog(&setup, "explorer.exe", "Work", vec![shown(Role::Option, "tool", 10), shown(Role::Button, "Properties", 40)]);
    is_asked(&setup, &session, "desktop_click", at(40));
    menu(&setup, vec![shown(Role::MenuItem, "Properties", 70)]);
    is_asked(&setup, &session, "desktop_click", at(70));
}

#[test]
fn the_files_of_zerzura_are_left_alone_wherever_they_are_listed() {
    let setup = Setup::safe();
    let session = setup.open();
    let name = setup.dir.file_name().unwrap().to_string_lossy().into_owned();
    dialog(&setup, "explorer.exe", "Local", vec![with_focus(shown(Role::Option, &name, 10))]);
    for combo in ["delete", "f2", "ctrl+d"] {
        is_asked(&setup, &session, "desktop_press", json!({ "combo": combo }));
    }
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "down" }));
    // Among what a search found.
    for name in ["config.json", "config"] {
        dialog(&setup, "explorer.exe", "Search Results", vec![with_focus(shown(Role::Option, name, 10)), shown(Role::Option, "notes", 40)]);
        is_asked(&setup, &session, "desktop_press", json!({ "combo": "ctrl+c" }));
        is_asked(&setup, &session, "desktop_drag", over(10, 100));
    }
}

/// What an assistant does with files all day.
#[test]
fn everyday_work_in_the_file_explorer_is_not_asked_about() {
    let setup = Setup::safe();
    let session = setup.open();
    let folder = std::env::temp_dir().join(format!("everyday-{}", std::process::id()));
    fs::create_dir_all(&folder).unwrap();
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Launch(_)) {
                d.windows.push(window(30, "explorer.exe", "Work", rect(1000, 0, 200, 200)));
            }
        }));
    });
    goes_on(&setup, &session, "desktop_launch", json!({ "app": "explorer.exe", "args": [folder] }));

    let files = || vec![shown(Role::List, "Items View", 5), with_focus(shown(Role::Option, "report", 10))];
    dialog(&setup, "explorer.exe", "Work", files());
    goes_on(&setup, &session, "desktop_click", at(10));
    goes_on(&setup, &session, "desktop_click", json!({ "x": 20, "y": 15, "button": "right" }));
    menu(&setup, vec![shown(Role::MenuItem, "Copy", 10), shown(Role::MenuItem, "Paste", 40), shown(Role::MenuItem, "Rename", 70)]);
    for top in [10, 40, 70] {
        goes_on(&setup, &session, "desktop_click", at(top));
    }
    dialog(&setup, "explorer.exe", "Work", files());
    for combo in ["ctrl+c", "ctrl+v", "f2"] {
        goes_on(&setup, &session, "desktop_press", json!({ "combo": combo }));
    }
    // The field for the new name lies on top of the file.
    let name = element(50, Role::TextField, "", rect(12, 12, 90, 16));
    dialog(&setup, "explorer.exe", "Work", vec![shown(Role::Option, "report", 10), with_value(with_focus(name), "report 2")]);
    goes_on(&setup, &session, "desktop_type", json!({ "text": "report 2" }));
    goes_on(&setup, &session, "desktop_press", json!({ "combo": "enter" }));
    fs::remove_dir_all(&folder).unwrap();
}
