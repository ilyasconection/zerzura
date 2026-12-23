//! Steps that are kept and done again.

mod common;

use std::fs;
use std::thread;
use std::time::{Duration, Instant};

use common::{Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Desktop, Event, element, rect, window};
use zerzura_core::platform::{ElementAction, ElementId, Key, MouseButton, Point, Press, Role, WindowId};
use zerzura_core::presence::Answer;

fn click(name: &str) -> Value {
    json!({ "tool": "desktop_click", "target": { "role": "button", "name": name } })
}

fn typed(text: &str) -> Value {
    json!({ "tool": "desktop_type", "text": text })
}

fn expecting(mut step: Value, expect: Value) -> Value {
    step["expect"] = expect;
    step
}

fn save(setup: &Setup, session: &str, steps: Value) {
    let recipe = json!({ "name": "letter", "about": "Works on the letter", "app": "editor", "steps": steps, "replace": true });
    setup.done(session, "recipe_save", recipe);
}

/// Saves these steps and does them.
fn run(setup: &Setup, session: &str, steps: Value) -> common::Called {
    save(setup, session, steps);
    setup.call(session, "recipe_run", json!({ "name": "letter" }))
}

fn stops(setup: &Setup, session: &str, steps: Value) -> String {
    let called = run(setup, session, steps);
    assert!(called.is_error, "{}", called.text);
    called.text
}

fn goes_well(setup: &Setup, session: &str, steps: Value) -> String {
    let called = run(setup, session, steps);
    assert!(!called.is_error, "{}", called.text);
    called.text
}

fn clicks(setup: &Setup) -> usize {
    setup.actions().iter().filter(|event| matches!(event, Event::Mouse(MouseButton::Left, Press::Down))).count()
}

fn letters(setup: &Setup) -> String {
    setup.actions().iter().filter_map(|event| if let Event::Character(letter) = event { Some(*letter) } else { None }).collect()
}

fn pointer(setup: &Setup) -> Point {
    setup.desktop.change(|d| d.pointer)
}

/// Does this at the first click.
fn at_click(setup: &Setup, mut then: impl FnMut(&mut Desktop) + Send + 'static) {
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(move |d, event| {
            if matches!(event, Event::Mouse(_, Press::Up)) {
                then(d);
            }
        }));
    });
}

/// Does this at the look with this number, counted from now.
fn at_look(setup: &Setup, number: usize, mut then: impl FnMut(&mut Desktop) + Send + 'static) {
    setup.desktop.change(|d| {
        let start = d.looks;
        d.on_look = Some(Box::new(move |d, look| {
            if look == start + number {
                then(d);
            }
        }));
    });
}

fn opens(d: &mut Desktop, id: u64, app: &str, title: &str) {
    d.windows.iter_mut().for_each(|window| window.focused = false);
    let mut new = window(id, app, title, rect(100, 100, 300, 200));
    new.focused = true;
    d.windows.insert(0, new);
}

#[test]
fn a_recipe_is_kept_and_does_its_steps_with_other_inputs() {
    let mut setup = Setup::new();
    let session = setup.open();
    let recipe = json!({
        "name": "Sign-Letter",
        "about": "Signs the letter",
        "app": "editor.exe",
        "inputs": { "who": "Name under the letter" },
        "steps": [
            { "tool": "desktop_type", "target": { "role": "textfield", "name": "Body" }, "text": "Yours, {who}" },
            { "tool": "desktop_click", "target": { "name": "save" } },
        ],
    });
    assert_eq!(setup.done(&session, "recipe_save", recipe.clone()).text, "Saved.");
    assert!(setup.actions().is_empty(), "nothing is done yet");
    assert!(setup.refused(&session, "recipe_save", recipe.clone()).contains("replace: true"));
    setup.restart();
    let session = setup.open();
    let list = setup.done(&session, "recipe_list", json!({})).text;
    assert_eq!(list, "sign-letter (editor.exe): Signs the letter. Needs who (Name under the letter).");
    for (app, there) in [("editor", true), ("Editor.exe", true), ("browser", false)] {
        assert_eq!(setup.done(&session, "recipe_list", json!({ "app": app })).text.contains("sign-letter"), there, "{app}");
    }
    let steps = setup.done(&session, "recipe_list", json!({ "name": "SIGN-letter" })).text;
    let lines: Vec<_> = steps.lines().collect();
    assert_eq!((lines[0], lines.len()), (list.as_str(), 3));
    let second: Value = serde_json::from_str(lines[2].strip_prefix("2 ").unwrap()).unwrap();
    assert_eq!(second, recipe["steps"][1]);

    for inputs in [json!({}), json!({ "who": "Ann", "day": "Monday" })] {
        assert!(setup.refused(&session, "recipe_run", json!({ "name": "sign-letter", "inputs": inputs })).contains("who (Name under"));
    }
    assert!(setup.actions().is_empty());
    let done = setup.done(&session, "recipe_run", json!({ "name": "sign-letter", "inputs": { "who": "Ann" } })).text;
    assert_eq!(done, "1 desktop_type: Typed.\n2 desktop_click: Clicked.");
    assert_eq!((letters(&setup).as_str(), clicks(&setup) > 0), ("Yours, Ann", true));
    assert!(rect(10, 10, 80, 20).contains(pointer(&setup)), "on Save");
    let log = setup.log();
    let steps: Vec<_> = log.iter().filter(|entry| entry["batch"] == true).map(|entry| &entry["tool"]).collect();
    assert_eq!(steps, ["desktop_type", "desktop_click"]);
    assert!(!log.iter().any(|entry| entry.to_string().contains("Ann")));
}

#[test]
fn a_mistake_is_found_when_a_recipe_is_saved() {
    let setup = Setup::new();
    let session = setup.open();
    for (step, why) in [
        (json!({ "tool": "recipe_run", "name": "letter" }), "does not work in a recipe"),
        (json!({ "tool": "recipe_list" }), "does not work in a recipe"),
        (json!({ "tool": "desktop_batch", "steps": [click("Save")] }), "does not work in a recipe"),
        (json!({ "tool": "ask_user", "question": "Ready?" }), "does not work in a recipe"),
        (json!({ "tool": "desktop_fly" }), "Unknown tool"),
        (json!({ "tool": "desktop_click", "target": { "role": "knob" } }), "no role"),
        (json!({ "tool": "desktop_click", "target": { "name": "Save" }, "button": "upper" }), "`upper`"),
        (json!({ "tool": "desktop_click" }), "ref_id"),
        (json!({ "tool": "desktop_press", "combo": "hyper+x" }), "hyper"),
        (json!({ "tool": "desktop_press", "combo": "return", "target": { "name": "Save" } }), "takes no target"),
        (json!({ "tool": "desktop_click", "target": { "name": "Save" }, "ref_id": "@s1:e1" }), "ref_id"),
        (typed("Blue#Moon42"), "a password"),
    ] {
        let recipe = json!({ "name": "letter", "about": "Works", "app": "editor", "steps": [click("Save"), step] });
        let error = setup.refused(&session, "recipe_save", recipe);
        assert!(error.contains("Step 2: ") && error.contains(why) && error.ends_with("Nothing was saved."), "{error}");
    }
    assert_eq!(setup.done(&session, "recipe_list", json!({})).text, "There is no such recipe.");
    assert!(setup.refused(&session, "recipe_run", json!({ "name": "letter" })).starts_with("NOT_FOUND"));

    // An input can stand where only a path makes sense.
    let copy = json!({ "tool": "files_copy", "from": ["{file}"], "to": "Documents" });
    let recipe = json!({ "name": "keep", "about": "Keeps", "app": "editor", "steps": [copy], "inputs": { "file": "Full path" } });
    setup.done(&session, "recipe_save", recipe);
}

#[test]
fn a_damaged_recipe_does_nothing() {
    let setup = Setup::new();
    let session = setup.open();
    save(&setup, &session, json!([click("Save")]));
    let file = setup.dir.join("recipes/letter.json");
    let whole = fs::read_to_string(&file).unwrap();
    let last = json!({ "about": "Works", "app": "editor", "steps": [click("Save"), { "tool": "desktop_fly" }] });
    fs::write(&file, last.to_string()).unwrap();
    let error = setup.refused(&session, "recipe_run", json!({ "name": "letter" }));
    assert!(error.contains("Step 2: Unknown tool") && error.contains("No step was done"), "{error}");
    fs::write(&file, &whole[..20]).unwrap();
    assert!(setup.refused(&session, "recipe_run", json!({ "name": "letter" })).contains("damaged"));
    assert!(setup.done(&session, "recipe_list", json!({})).text.starts_with("letter: The recipe letter is damaged"));
    assert!(setup.actions().is_empty());
}

#[test]
fn a_target_that_is_not_there_stops_the_recipe_and_says_what_is() {
    let setup = Setup::new();
    let session = setup.open();
    let text = stops(&setup, &session, json!([click("Save"), click("Print"), click("Save"), click("Save")]));
    let lines: Vec<_> = text.lines().collect();
    assert_eq!(lines[0], "1 desktop_click: Clicked.");
    assert!(lines[1].starts_with("2 desktop_click: NOT_FOUND: There is no button \"Print\". This step was not done."), "{text}");
    assert_eq!(lines[2], "window 1 editor.exe \"Letter\"");
    assert!(text.contains("button \"Save\"") && text.contains("button \"Delete\"") && text.ends_with("Not done: 2 more."), "{text}");
    assert_eq!(clicks(&setup), 1);
    let save = lines[3].split(' ').next().unwrap();
    setup.done(&session, "desktop_click", json!({ "ref_id": save }));

    // A part of a name could be something else.
    assert!(stops(&setup, &session, json!([click("Sav")])).contains("There is no"));
    // A name on something that cannot be used is not taken for a button either.
    setup.add(1, element(9, Role::Text, "Print", rect(10, 200, 80, 20)));
    assert!(
        stops(&setup, &session, json!([{ "tool": "desktop_click", "target": { "name": "Print" } }]))
            .contains("There is no element \"Print\"")
    );
    goes_well(&setup, &session, json!([{ "tool": "desktop_click", "target": { "name": "Print", "role": "text" } }]));
    for id in 50..80 {
        setup.add(1, element(id, Role::Button, "Tool", rect(10, 200, 10, 10)));
    }
    assert!(stops(&setup, &session, json!([click("Print")])).contains("\n13 more. Use desktop_find."));
}

#[test]
fn nothing_is_guessed_when_several_fit_or_the_one_is_disabled() {
    let setup = Setup::new();
    let session = setup.open();
    let mut second = element(9, Role::Button, "Save", rect(200, 10, 80, 20));
    second.native_id = "second".into();
    setup.add(1, second);
    let text = stops(&setup, &session, json!([click("Save")]));
    assert!(text.contains("AMBIGUOUS_TARGET: There are 2 of button \"Save\"") && text.matches("button \"Save\" ").count() == 2, "{text}");
    assert_eq!(clicks(&setup), 0);
    goes_well(&setup, &session, json!([{ "tool": "desktop_click", "target": { "name": "Save", "native_id": "second" } }]));
    assert!(rect(200, 10, 80, 20).contains(pointer(&setup)));

    setup.desktop.change(|d| (d.elements[2].1.states.disabled, d.forgotten) = (true, Vec::new()));
    let text = stops(&setup, &session, json!([click("Delete")]));
    assert!(
        text.contains("The button \"Delete\" is there, but disabled.") && text.contains("disabled\n") | text.ends_with("disabled"),
        "{text}"
    );
    assert_eq!(clicks(&setup), 1);
    let let_go = setup.desktop.change(|d| d.forgotten.iter().filter(|id| **id == ElementId(3)).count());
    assert!(let_go > 5, "at every look: {let_go}");
    at_look(&setup, 12, |d| d.elements[2].1.states.disabled = false);
    goes_well(&setup, &session, json!([click("Delete")]));
}

#[test]
fn a_target_may_take_a_moment_to_appear() {
    let setup = Setup::new();
    let session = setup.open();
    at_look(&setup, 12, |d| d.elements.push((WindowId(1), element(9, Role::Button, "Print", rect(200, 10, 80, 20)))));
    goes_well(&setup, &session, json!([click("Print")]));
    assert!(rect(200, 10, 80, 20).contains(pointer(&setup)));
    // What was only looked at is let go.
    let forgotten = setup.desktop.change(|d| d.forgotten.clone());
    assert!(forgotten.contains(&ElementId(1)) && !forgotten.contains(&ElementId(9)));
}

#[test]
fn a_step_that_does_not_lead_where_it_should_stops_the_recipe() {
    let setup = Setup::new();
    let session = setup.open();
    let started = Instant::now();
    let text = stops(&setup, &session, json!([expecting(click("Save"), json!({ "text": "Saved" })), click("Delete")]));
    assert!(started.elapsed().as_secs() >= 9, "it gets time to happen");
    assert!(
        text.starts_with("1 desktop_click: Clicked.\n1 desktop_click: TIMEOUT: The step was done, but the text \"Saved\" did not appear."),
        "{text}"
    );
    assert!(text.contains("window 1 editor.exe") && text.ends_with("Not done: 1 more.") && clicks(&setup) == 1, "{text}");

    at_click(&setup, |d| d.elements[3].1.name = "Saved at noon".into());
    goes_well(&setup, &session, json!([expecting(click("Save"), json!({ "text": "saved" })), click("Delete")]));
    assert_eq!(clicks(&setup), 3);
}

#[test]
fn everything_that_is_expected_has_to_be_there() {
    let setup = Setup::new();
    let session = setup.open();
    at_click(&setup, |d| opens(d, 7, "editor.exe", "Print letter"));
    goes_well(&setup, &session, json!([expecting(click("Save"), json!({ "title": "print" }))]));
    setup.desktop.change(|d| (d.windows.remove(0), d.reaction = None));
    let title = |title: &str| json!([expecting(click("Save"), json!({ "title": title }))]);
    // Behind the others, of another app that was open already, or its own name while something else is in front.
    at_click(&setup, |d| d.windows.push(window(8, "viewer.exe", "Preview", rect(100, 400, 300, 200))));
    goes_well(&setup, &session, title("Preview"));
    for wanted in ["News", "Letter"] {
        at_click(&setup, |d| d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2)));
        goes_well(&setup, &session, title(wanted));
    }
    setup.desktop.change(|d| d.reaction = None);
    let both = expecting(click("Save"), json!({ "title": "Letter", "name": "Print" }));
    assert!(stops(&setup, &session, json!([both])).contains("an element with the name \"Print\" did not appear"));
}

#[test]
fn a_window_of_another_app_is_not_what_was_expected() {
    let setup = Setup::new();
    let session = setup.open();
    let title = expecting(click("Save"), json!({ "title": "News" }));
    assert!(stops(&setup, &session, json!([title])).contains("a window with the title \"News\" did not appear"));
}

#[test]
fn a_recipe_goes_on_in_the_dialog_it_opened() {
    let setup = Setup::new();
    let session = setup.open();
    for (id, app) in [(7, "editor.exe"), (8, "picker.exe")] {
        at_click(&setup, move |d| {
            if d.windows.iter().all(|window| window.id != WindowId(id)) {
                opens(d, id, app, "Print");
                d.elements.push((WindowId(id), element(70 + id, Role::Button, "Start", rect(110, 110, 80, 20))));
            }
        });
        goes_well(&setup, &session, json!([click("Save"), click("Start"), typed("x")]));
        assert!(rect(110, 110, 80, 20).contains(pointer(&setup)), "{app}");
        assert_eq!(setup.desktop.change(|d| d.windows[0].id), WindowId(id), "{app}: what is typed goes there too");
        setup.desktop.change(|d| (d.windows.retain(|window| window.id.0 < 3), d.reaction = None));
    }

    // Keys go to a dialog of the same program without anything to find there.
    at_click(&setup, |d| opens(d, 7, "editor.exe", "Print"));
    setup.desktop.change(|d| d.events.clear());
    goes_well(&setup, &session, json!([click("Save"), { "tool": "desktop_press", "combo": "return" }, typed("x")]));
    let left =
        setup.actions().iter().skip_while(|event| !matches!(event, Event::Mouse(..))).any(|event| matches!(event, Event::FocusWindow(_)));
    assert!(!left && setup.desktop.change(|d| d.windows[0].id) == WindowId(7));
    setup.desktop.change(|d| (d.windows.retain(|window| window.id.0 < 3), d.reaction = None));

    // What was open before belongs to something else, also when it is in front.
    setup.desktop.change(|d| opens(d, 8, "picker.exe", "Print"));
    assert!(stops(&setup, &session, json!([click("Start")])).contains("There is no button \"Start\""));
    // The same button in both windows is one too many.
    setup.desktop.change(|d| d.windows.retain(|window| window.id.0 < 3));
    at_click(&setup, |d| {
        opens(d, 8, "picker.exe", "Print");
        d.elements.push((WindowId(8), element(90, Role::Button, "Delete", rect(110, 150, 80, 20))));
    });
    assert!(stops(&setup, &session, json!([click("Save"), click("Delete")])).contains("There are 2 of button \"Delete\""));
}

#[test]
fn keys_only_go_to_the_window_of_the_recipe() {
    let setup = Setup::new();
    let session = setup.open();
    for step in [typed("abc"), json!({ "tool": "desktop_press", "combo": "return" })] {
        setup.desktop.change(|d| {
            d.events.clear();
            d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2));
            d.windows.sort_by_key(|window| !window.focused);
        });
        goes_well(&setup, &session, json!([step]));
        assert_eq!(setup.actions()[0], Event::FocusWindow(WindowId(1)), "{step}");
    }
    // Another program that comes to the front meanwhile gets none of them.
    setup.desktop.change(|d| d.events.clear());
    at_click(&setup, |d| opens(d, 9, "chat.exe", "Hello"));
    goes_well(&setup, &session, json!([click("Save"), typed("abc")]));
    let events = setup.actions();
    let entered = events.iter().rposition(|event| *event == Event::FocusWindow(WindowId(1))).unwrap();
    assert!(events.iter().position(|event| matches!(event, Event::Character(_))).unwrap() > entered);
}

#[test]
fn the_window_has_to_be_clear() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| {
        d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2));
        d.windows.push(window(3, "editor.exe", "Second letter", rect(0, 400, 400, 300)));
    });
    let text = stops(&setup, &session, json!([click("Save")]));
    assert!(text.contains("AMBIGUOUS_TARGET") && text.contains("Second letter") && setup.actions().is_empty(), "{text}");
    // The session already works in one of them, even when the user looks at something else.
    setup.done(&session, "desktop_window", json!({ "window_id": 1, "action": "focus" }));
    setup.desktop.change(|d| d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2)));
    goes_well(&setup, &session, json!([click("Save")]));
    setup.desktop.change(|d| d.windows.retain(|window| window.app != "editor.exe"));
    assert!(stops(&setup, &session, json!([click("Save")])).contains("No window of \"editor\" is open"));
    assert!(stops(&setup, &session, json!([typed("abc")])).contains("No window of \"editor\" is open"));
    assert_eq!(letters(&setup), "");

    // A page about the program is not the program.
    setup.desktop.change(|d| d.windows[0].title = "How to use editor.exe".into());
    let recipe = json!({ "name": "exact", "about": "Works", "app": "Editor.exe", "steps": [typed("abc")] });
    setup.done(&session, "recipe_save", recipe);
    assert!(setup.refused(&session, "recipe_run", json!({ "name": "exact" })).contains("No window of \"Editor.exe\" is open"));
    assert_eq!(letters(&setup), "");
}

#[test]
fn a_recipe_can_start_its_program_and_use_every_kind_of_step() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| {
        d.windows.retain(|window| window.app != "editor.exe");
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Launch(_)) {
                opens(d, 1, "editor.exe", "Letter");
                d.windows[0].bounds = rect(0, 0, 400, 300);
            }
        }));
    });
    let steps = json!([
        { "tool": "desktop_launch", "app": "editor", "expect": { "title": "Letter" } },
        { "tool": "desktop_window", "action": "move", "x": 0, "y": 0 },
        { "tool": "desktop_set_value", "target": { "role": "textfield" }, "value": "Hello" },
        { "tool": "desktop_drag", "from": { "name": "Save" }, "to": { "name": "Body" } },
        { "tool": "desktop_wait", "title": "News" },
        { "tool": "desktop_find", "name": "Save" },
        { "tool": "desktop_clipboard", "action": "set", "text": "Hello" },
    ]);
    let text = goes_well(&setup, &session, steps);
    assert!(
        text.contains("4 desktop_drag: Dragged.") && text.contains("6 desktop_find: window 1") && text.contains("7 desktop_clipboard"),
        "{text}"
    );
    assert!(setup.actions().contains(&Event::Act(ElementId(2), ElementAction::SetValue("Hello".into()))));
    assert_eq!(setup.desktop.change(|d| d.clipboard.clone()).unwrap(), "Hello");
}

#[test]
fn a_password_field_is_never_filled() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| d.elements[1].1.states.password = true);
    let field = json!({ "role": "textfield", "name": "Body" });
    for step in [
        json!({ "tool": "desktop_type", "target": field, "text": "abc" }),
        json!({ "tool": "desktop_set_value", "target": field, "value": "abc" }),
    ] {
        assert!(stops(&setup, &session, json!([step])).contains("DENIED: This would write into a password field"), "{step}");
    }
    setup.desktop.change(|d| d.elements[1].1.states.focused = true);
    for step in [typed("abc"), json!({ "tool": "desktop_press", "combo": "ctrl+v" }), json!({ "tool": "desktop_press", "combo": "a" })] {
        assert!(stops(&setup, &session, json!([step])).contains("DENIED: This would write into a password field"), "{step}");
    }
    assert!(setup.actions().is_empty());
    // Also when only the window of the recipe has it, and that comes to the front first.
    setup.desktop.change(|d| {
        d.elements[1].1.states.focused = false;
        d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2));
        d.reaction = Some(Box::new(|d, event| d.elements[1].1.states.focused |= *event == Event::FocusWindow(WindowId(1))));
    });
    assert!(stops(&setup, &session, json!([{ "tool": "desktop_press", "combo": "ctrl+v" }])).contains("DENIED"));
    assert_eq!(setup.actions(), [Event::FocusWindow(WindowId(1))]);
    goes_well(&setup, &session, json!([{ "tool": "desktop_press", "combo": "shift+tab" }, { "tool": "desktop_press", "combo": "return" }]));
    assert!(setup.actions().contains(&Event::Key(Key::Enter, Press::Down)));
}

#[test]
fn every_step_of_a_recipe_is_judged_in_safe_mode() {
    let setup = Setup::safe();
    let session = setup.open();
    setup.user.answer(Answer::Closed);
    let text = stops(&setup, &session, json!([click("Save"), click("Delete"), click("Save")]));
    assert!(text.contains("2 desktop_click: DENIED") && text.ends_with("Not done: 1 more."), "{text}");
    assert_eq!((clicks(&setup), setup.user.questions().len()), (1, 1));
    assert!(setup.user.questions()[0].text.contains("delete something"));
    setup.user.answer(Answer::Choice { choice: "Allow".into(), text: None });
    goes_well(&setup, &session, json!([click("Delete")]));
    assert_eq!((clicks(&setup), setup.user.questions().len()), (2, 2));

    // The assistant's own warning counts as well.
    let mut sends = click("Save");
    sends["effect"] = "send".into();
    setup.user.answer(Answer::Closed);
    assert!(stops(&setup, &session, json!([sends])).contains("DENIED"));
}

#[test]
fn nobody_else_gets_the_screen_between_two_steps() {
    let setup = Setup::new();
    let (session, other) = (setup.open(), setup.open());
    save(&setup, &session, json!([click("Save"), { "tool": "desktop_wait", "title": "Ready" }, click("Delete")]));
    let pressed = || setup.actions().iter().position(|event| matches!(event, Event::Key(..)));
    thread::scope(|scope| {
        let running = scope.spawn(|| setup.done(&session, "recipe_run", json!({ "name": "letter" })));
        wait_for("the first step", || clicks(&setup) == 1);
        let waiting = scope.spawn(|| setup.done(&other, "desktop_press", json!({ "combo": "a", "window_id": 2 })));
        thread::sleep(Duration::from_millis(400));
        assert_eq!(pressed(), None);
        setup.desktop.change(|d| d.windows[0].title = "Ready".into());
        running.join().unwrap();
        waiting.join().unwrap();
    });
    let last_click = setup.actions().iter().rposition(|event| matches!(event, Event::Mouse(..)));
    assert!(clicks(&setup) == 2 && last_click < pressed(), "{:?}", setup.actions());
}

#[test]
fn stop_ends_a_recipe() {
    let setup = Setup::new();
    let session = setup.open();
    save(&setup, &session, json!([expecting(click("Save"), json!({ "text": common::NEVER })), click("Delete")]));
    thread::scope(|scope| {
        let running = scope.spawn(|| setup.call(&session, "recipe_run", json!({ "name": "letter" })));
        wait_for("the first step", || clicks(&setup) == 1);
        // By now it waits for what the click should lead to.
        thread::sleep(Duration::from_millis(1500));
        setup.user.press_stop();
        let called = running.join().unwrap();
        assert!(called.is_error && called.text.contains("pressed Stop"), "{}", called.text);
        assert!(called.text.contains("1 desktop_click: Clicked.") && called.text.ends_with("Not done: 1 more."), "{}", called.text);
    });
    assert_eq!(clicks(&setup), 1);
}

#[test]
fn the_result_can_be_seen_in_the_same_call() {
    let setup = Setup::new();
    let session = setup.open();
    save(&setup, &session, json!([click("Save")]));
    let called = setup.done(
        &session,
        "recipe_run",
        json!({ "name": "letter", "then": { "screenshot": true, "find": { "name": "Ready", "everything": true } } }),
    );
    assert!(called.pictures.len() == 1 && called.text.contains("text \"Ready\""), "{}", called.text);
}
