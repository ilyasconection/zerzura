//! What the tools do to the desktop, how sessions share it, and when the user is asked.

mod common;

use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use common::{NEVER, Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Event, element, rect, window};
use zerzura_core::platform::{ElementAction, ElementId, Key, Launch, MouseButton, Press, Role, WindowChange, WindowId};
use zerzura_core::presence::Answer;

fn clicks(setup: &Setup) -> usize {
    setup.actions().iter().filter(|event| matches!(event, Event::Mouse(MouseButton::Left, Press::Down))).count()
}

fn typed(setup: &Setup) -> String {
    setup.actions().iter().filter_map(|event| if let Event::Character(c) = event { Some(*c) } else { None }).collect()
}

fn size_of(picture: &str) -> (u32, u32) {
    let png = BASE64.decode(picture).unwrap();
    let number = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (number(16), number(20))
}

// Looking

#[test]
fn windows_are_listed_front_to_back_and_by_app() {
    let setup = Setup::new();
    let session = setup.open();
    let list = |args: Value| setup.done(&session, "desktop_list_windows", args).text;
    assert_eq!(list(json!({})), "1 editor.exe \"Letter\" 0,0 400x300 in front\n2 browser.exe \"News\" 500,0 400x300");
    assert_eq!(list(json!({ "app": "browser" })), "2 browser.exe \"News\" 500,0 400x300");
    assert_eq!(list(json!({ "app": "none" })), "No such window is open.");
}

#[test]
fn find_returns_one_short_line_per_element() {
    let setup = Setup::new();
    let session = setup.open();
    let find = |args: Value| setup.done(&session, "desktop_find", args).text;
    let lines = |text: &str| text.lines().skip(1).map(str::to_owned).collect::<Vec<_>>();
    let all = find(json!({}));
    assert!(all.starts_with("window 1 editor.exe \"Letter\"\n@s") && all.contains(":e1 button \"Save\""), "{all}");
    assert_eq!(lines(&all).len(), 3, "plain text is left out");
    assert_eq!(lines(&find(json!({ "app": "browser", "role": "link" }))).len(), 1);
    assert_eq!(lines(&find(json!({ "role": "text" }))).len(), 1, "asking for text searches text");
    let limited = find(json!({ "limit": 1 }));
    assert!(limited.ends_with("2 more. Search more precisely or raise limit."), "{limited}");
    assert!(find(json!({ "name": "ready" })).contains("everything: true"));
    assert!(find(json!({ "name": "ready", "everything": true })).contains("\"Ready\""));
    assert!(setup.refused(&session, "desktop_find", json!({ "role": "knob" })).contains("textfield"));
    // What was read but not told is let go at once.
    assert!(setup.desktop.change(|d| d.forgotten.contains(&ElementId(2))));
    assert!(setup.actions().is_empty(), "looking changes nothing");
}

#[test]
fn find_searches_inside_a_ref_and_puts_whole_matches_first() {
    let setup = Setup::new();
    setup.add(1, element(20, Role::ToolBar, "Tools", rect(0, 0, 100, 40)));
    setup.add(1, element(21, Role::Button, "Save as", rect(200, 200, 50, 20)));
    let session = setup.open();
    setup.desktop.change(|d| d.elements.rotate_right(1));
    let found = setup.done(&session, "desktop_find", json!({ "name": "save" })).text;
    assert!(found.lines().nth(1).unwrap().contains("\"Save\""), "{found}");
    let bar = setup.done(&session, "desktop_find", json!({ "role": "toolbar" })).text;
    let bar = bar.split_whitespace().find(|word| word.starts_with("@s")).unwrap();
    let inside = setup.done(&session, "desktop_find", json!({ "root": bar, "name": "save" })).text;
    assert!(inside.contains("\"Save\"") && !inside.contains("Save as"), "{inside}");
}

#[test]
fn two_windows_of_one_app_are_not_guessed_between() {
    let setup = Setup::new();
    setup.desktop.change(|d| d.windows.push(window(3, "browser.exe", "Mail", rect(1000, 0, 300, 300))));
    let session = setup.open();
    for tool in ["desktop_find", "desktop_snapshot", "desktop_wait"] {
        let text = setup.refused(&session, tool, json!({ "app": "browser" }));
        assert!(
            text.starts_with("AMBIGUOUS_TARGET") && text.contains("2 browser.exe \"News\"") && text.contains("3 browser.exe \"Mail\""),
            "{text}"
        );
    }
    assert!(setup.refused(&session, "desktop_snapshot", json!({ "window_id": 99 })).starts_with("NOT_FOUND"));
}

#[test]
fn a_snapshot_lists_everything_that_can_be_used() {
    let setup = Setup::new();
    let session = setup.open();
    let text = setup.done(&session, "desktop_snapshot", json!({ "window_id": 2 })).text;
    assert_eq!(text.lines().count(), 3, "{text}");
    assert_eq!(setup.done(&session, "desktop_snapshot", json!({ "everything": true })).text.lines().count(), 5);
}

#[test]
fn a_snapshot_leaves_out_empty_containers_and_warns_about_administrator_apps() {
    let setup = Setup::new();
    let mut known = element(52, Role::Group, "", rect(0, 0, 50, 50));
    known.native_id = "toolbar".into();
    setup.add(1, element(50, Role::Pane, " ", rect(0, 0, 400, 300)));
    setup.add(1, element(51, Role::Group, "Colours", rect(0, 0, 50, 50)));
    setup.add(1, known);
    let session = setup.open();
    let text = setup.done(&session, "desktop_snapshot", json!({ "everything": true })).text;
    assert_eq!(text.lines().count(), 1 + 4 + 2, "{text}");
    assert!(setup.desktop.change(|d| d.forgotten == [ElementId(50)]), "and it is let go");
    setup.desktop.change(|d| d.windows[0].elevated = true);
    for tool in ["desktop_snapshot", "desktop_find"] {
        assert!(setup.done(&session, tool, json!({})).text.contains("runs as administrator"), "{tool}");
    }
}

#[test]
fn what_has_the_focus_is_let_go_after_a_look_at_it() {
    let setup = Setup::safe();
    let session = setup.open();
    let field = setup.find(&session, 1, "Body");
    setup.desktop.change(|d| {
        d.elements[1].1.states.focused = true;
        d.forgotten.clear();
    });
    setup.done(&session, "desktop_press", json!({ "combo": "a" }));
    setup.done(&session, "desktop_type", json!({ "ref_id": field, "text": "b" }));
    assert_eq!(setup.desktop.change(|d| d.forgotten.len()), 2);
}

#[test]
fn pictures_say_which_part_of_the_screen_they_show() {
    let setup = Setup::new();
    let session = setup.open();
    let shot = |args: Value| setup.done(&session, "desktop_screenshot", args);
    let whole = shot(json!({}));
    assert_eq!(size_of(&whole.pictures[0]), (1920, 1080));
    assert!(whole.text.contains("0,0 1920x1080") && whole.text.contains("places on the screen"), "{}", whole.text);
    let window = shot(json!({ "window_id": 2 }));
    assert_eq!(size_of(&window.pictures[0]), (400, 300));
    assert!(window.text.contains("add 500 to x and 0 to y"), "{}", window.text);
    let area = shot(json!({ "area": { "x": 1900, "y": 10, "width": 100, "height": 30 } }));
    assert_eq!(size_of(&area.pictures[0]), (20, 30), "only what is on the screen");
    for wrong in [
        json!({ "area": { "x": 5000, "y": 0, "width": 10, "height": 10 } }),
        json!({ "area": { "x": 0, "y": 0, "width": 0, "height": 10 } }),
        json!({ "area": { "x": i32::MAX, "y": 0, "width": i32::MAX, "height": 10 } }),
        json!({ "screen": 4 }),
        json!({ "screen": 0, "window_id": 1 }),
    ] {
        assert!(setup.refused(&session, "desktop_screenshot", wrong).starts_with("INVALID_ARGS"));
    }
    setup.desktop.change(|d| d.windows[1].minimized = true);
    assert!(setup.refused(&session, "desktop_screenshot", json!({ "window_id": 2 })).contains("minimized"));
}

#[test]
fn waiting_ends_when_it_happens_and_gives_the_ref() {
    let setup = Setup::new();
    let session = setup.open();
    thread::scope(|scope| {
        let waiting = scope.spawn(|| setup.done(&session, "desktop_wait", json!({ "text": "Saved" })));
        thread::sleep(Duration::from_millis(150));
        assert!(!waiting.is_finished());
        setup.add(1, element(30, Role::Text, "Saved.", rect(10, 200, 50, 20)));
        assert!(waiting.join().unwrap().text.contains(":e1 text \"Saved.\""));

        let gone = scope.spawn(|| setup.done(&session, "desktop_wait", json!({ "name": "Saved", "gone": true })));
        thread::sleep(Duration::from_millis(150));
        assert!(!gone.is_finished());
        setup.desktop.change(|d| d.elements.pop());
        assert_eq!(gone.join().unwrap().text, "Gone.");
    });
    assert!(setup.done(&session, "desktop_wait", json!({ "title": "new" })).text.contains("browser.exe"));
    assert_eq!(setup.done(&session, "desktop_wait", json!({ "app": "word", "gone": true })).text, "Gone.");
    assert_eq!(setup.done(&session, "desktop_wait", json!({})).text, "Calm.");
    let late = setup.refused(&session, "desktop_wait", json!({ "text": NEVER, "timeout_ms": 200 }));
    assert!(late.starts_with("TIMEOUT") && late.contains("200 ms"), "{late}");
    let missing = setup.refused(&session, "desktop_wait", json!({ "app": "word", "timeout_ms": 200 }));
    assert!(missing.starts_with("TIMEOUT") && missing.contains("word"), "{missing}");
    assert!(setup.refused(&session, "desktop_wait", json!({ "gone": true })).starts_with("INVALID_ARGS"));
}

// Acting

#[test]
fn a_click_goes_to_the_element_or_the_place() {
    let setup = Setup::new();
    let session = setup.open();
    let save = setup.find(&session, 1, "Save");
    setup.done(&session, "desktop_click", json!({ "ref_id": save, "count": 2 }));
    assert_eq!((clicks(&setup), setup.desktop.change(|d| d.pointer)), (2, rect(10, 10, 80, 20).center()));
    setup.done(&session, "desktop_click", json!({ "x": 700, "y": 200, "button": "right" }));
    assert!(setup.actions().contains(&Event::Mouse(MouseButton::Right, Press::Down)));
    for wrong in [json!({}), json!({ "x": 1 }), json!({ "ref_id": save, "x": 1, "y": 1 }), json!({ "ref_id": save, "count": 9 })] {
        assert!(setup.refused(&session, "desktop_click", wrong).starts_with("INVALID_ARGS"));
    }
    setup.desktop.change(|d| d.elements.clear());
    assert!(setup.refused(&session, "desktop_click", json!({ "ref_id": save })).starts_with("STALE_REF"));
    assert_eq!(clicks(&setup), 2);
}

#[test]
fn text_is_typed_key_by_key_and_never_with_line_breaks() {
    let setup = Setup::new();
    let session = setup.open();
    let field = setup.find(&session, 2, "Address");
    setup.done(&session, "desktop_type", json!({ "ref_id": field, "text": "héllo 👋" }));
    assert_eq!(typed(&setup), "héllo 👋");
    let actions = setup.actions();
    assert_eq!(actions[..2], [Event::FocusWindow(WindowId(2)), Event::Act(ElementId(6), ElementAction::Focus)]);
    for text in ["a\nb", "a\r\nb"] {
        assert!(setup.refused(&session, "desktop_type", json!({ "text": text })).contains("desktop_set_value"));
        let steps = json!({ "steps": [{ "tool": "desktop_press", "combo": "a" }, { "tool": "desktop_type", "text": text }] });
        let error = setup.refused(&session, "desktop_batch", steps);
        assert!(error.contains("desktop_set_value") && error.contains("Step 2") && error.contains("No step was done"), "{error}");
    }
    assert_eq!(setup.actions(), actions);
}

#[test]
fn a_field_that_does_not_take_the_focus_is_clicked_and_then_given_up() {
    let setup = Setup::new();
    let session = setup.open();
    let field = setup.find(&session, 1, "Body");
    setup.desktop.change(|d| d.elements[0].1.states.focused = true);
    let error = setup.refused(&session, "desktop_type", json!({ "ref_id": field, "text": "x" }));
    assert!(error.contains("nothing was typed"), "{error}");
    assert_eq!((clicks(&setup), typed(&setup).as_str()), (1, ""));
}

#[test]
fn values_keys_wheel_drag_and_actions_reach_the_desktop() {
    let setup = Setup::new();
    let session = setup.open();
    let field = setup.find(&session, 1, "Body");
    setup.done(&session, "desktop_set_value", json!({ "ref_id": field, "value": "two\nlines" }));
    setup.done(&session, "desktop_act", json!({ "ref_id": field, "action": "scroll_into_view" }));
    setup.done(&session, "desktop_press", json!({ "combo": "ctrl+s", "window_id": 2 }));
    setup.done(&session, "desktop_scroll", json!({ "ref_id": field, "down": 3 }));
    setup.done(&session, "desktop_drag", json!({ "from": { "ref_id": field }, "to": { "x": 200, "y": 250 } }));
    let actions = setup.actions();
    let expected = [
        Event::Act(ElementId(2), ElementAction::SetValue("two\nlines".into())),
        Event::Act(ElementId(2), ElementAction::ScrollIntoView),
        Event::FocusWindow(WindowId(2)),
        Event::Key(Key::Control, Press::Down),
        Event::Key(Key::Char('s'), Press::Down),
        Event::Key(Key::Char('s'), Press::Up),
        Event::Key(Key::Control, Press::Up),
        Event::FocusWindow(WindowId(1)),
        Event::Wheel(-3, 0),
        Event::Mouse(MouseButton::Left, Press::Down),
        Event::Mouse(MouseButton::Left, Press::Up),
    ];
    assert_eq!(actions, expected);
    assert!(setup.refused(&session, "desktop_press", json!({ "combo": "hyper+x" })).starts_with("INVALID_ARGS"));
    assert!(setup.refused(&session, "desktop_scroll", json!({ "x": 1, "y": 1 })).starts_with("INVALID_ARGS"));
}

#[test]
fn an_element_in_an_open_menu_is_used_without_closing_the_menu() {
    let setup = Setup::new();
    let session = setup.open();
    let item = setup.find(&session, 1, "Save");
    // The menu is a window of its own, in front of the one its items were read from.
    setup.desktop.change(|d| {
        d.windows[0].focused = false;
        let mut menu = window(9, "editor.exe", "", rect(0, 0, 100, 40));
        menu.focused = true;
        d.windows.insert(0, menu);
        d.elements[0].0 = WindowId(9);
    });
    setup.done(&session, "desktop_act", json!({ "ref_id": item, "action": "select" }));
    assert_eq!(setup.actions(), [Event::Act(ElementId(1), ElementAction::Select)]);
}

#[test]
fn windows_can_be_changed() {
    let setup = Setup::new();
    let session = setup.open();
    let change = |args: Value| setup.done(&session, "desktop_window", args).text;
    assert!(change(json!({ "window_id": 2, "action": "move", "x": -5, "y": 7 })).contains("-5,7 400x300"));
    assert!(change(json!({ "window_id": 2, "action": "resize", "width": 50, "height": 60 })).contains("50x60"));
    assert!(change(json!({ "window_id": 2, "action": "focus" })).contains("in front"));
    change(json!({ "window_id": 2, "action": "close" }));
    assert_eq!(
        setup.actions(),
        [
            Event::ChangeWindow(WindowId(2), WindowChange::Move { x: -5, y: 7 }),
            Event::ChangeWindow(WindowId(2), WindowChange::Resize { width: 50, height: 60 }),
            Event::FocusWindow(WindowId(2)),
            Event::ChangeWindow(WindowId(2), WindowChange::Close),
        ]
    );
    for wrong in [
        json!({ "window_id": 1, "action": "move", "x": 1 }),
        json!({ "window_id": 1, "action": "resize", "width": 0, "height": 5 }),
        json!({ "window_id": 1, "action": "close", "x": 1 }),
    ] {
        assert!(setup.refused(&session, "desktop_window", wrong).starts_with("INVALID_ARGS"));
    }
}

#[test]
fn the_windows_of_zerzura_itself_are_out_of_reach() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| {
        d.own.push(WindowId(8));
        d.windows.insert(0, window(8, "zerzura.exe", "Allow?", rect(0, 0, 50, 50)));
    });
    for (tool, args) in [
        ("desktop_window", json!({ "window_id": 8, "action": "close" })),
        ("desktop_find", json!({ "window_id": 8 })),
        ("desktop_click", json!({ "x": 20, "y": 20 })),
        ("desktop_click", json!({ "x": 20, "y": 20, "window_id": 8 })),
        ("desktop_press", json!({ "combo": "enter", "window_id": 8 })),
    ] {
        assert!(setup.refused(&session, tool, args.clone()).starts_with("DENIED"), "{tool} {args}");
    }
    assert!(setup.actions().is_empty());
}

#[test]
fn launching_waits_for_the_window() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Launch(_)) {
                d.windows.push(window(7, "calc.exe", "Calculator", rect(1000, 0, 200, 200)));
            }
        }));
    });
    let text = setup.done(&session, "desktop_launch", json!({ "app": "calc", "args": ["-x"] })).text;
    assert!(text.starts_with("Opened: 7 calc.exe \"Calculator\""), "{text}");
    let launch = Event::Launch(Launch { app: "calc".into(), args: vec!["-x".into()], cwd: None });
    assert_eq!(setup.actions(), [launch, Event::FocusWindow(WindowId(7))]);
}

#[test]
fn the_result_can_be_seen_in_the_same_call() {
    let setup = Setup::new();
    let session = setup.open();
    let save = setup.find(&session, 1, "Save");
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if *event == Event::Mouse(MouseButton::Left, Press::Up) {
                d.elements.push((WindowId(1), element(40, Role::Button, "Undo", rect(200, 10, 50, 20))));
            }
        }));
    });
    let seen = setup.done(&session, "desktop_click", json!({ "ref_id": save, "then": { "screenshot": true, "find": { "name": "Undo" } } }));
    assert!(seen.text.starts_with("Clicked.") && seen.text.contains("button \"Undo\""), "{}", seen.text);
    assert_eq!(seen.pictures.len(), 1);
    // The step was done, so a problem afterwards must not read like a failure of the step.
    let half = setup.done(&session, "desktop_click", json!({ "ref_id": save, "then": { "find": { "app": "none" } } })).text;
    assert!(half.starts_with("Clicked.") && half.contains("The step was done, but then.find failed: NOT_FOUND"), "{half}");
    for wrong in [json!({ "find": { "role": "knob" } }), json!({ "picture": true }), json!(1)] {
        assert!(setup.refused(&session, "desktop_click", json!({ "ref_id": save, "then": wrong })).contains("Nothing was done"));
    }
    assert_eq!(clicks(&setup), 2);
}

#[test]
fn a_screen_that_keeps_changing_is_told() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| d.paint = Some(Box::new(|image, _, count| image.bgrx.fill(count as u8))));
    let text = setup.done(&session, "desktop_press", json!({ "combo": "a" })).text;
    assert_eq!(text, "Pressed.\nThe screen is still changing.");
}

// Series of steps

#[test]
fn a_batch_stops_at_the_first_problem_unless_told_otherwise() {
    let setup = Setup::new();
    let session = setup.open();
    let press = |combo: &str| json!({ "tool": "desktop_press", "combo": combo });
    let missing = json!({ "tool": "desktop_find", "app": "none" });
    let steps = json!([press("a"), missing, press("b"), press("c")]);
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps }));
    assert_eq!(text.lines().next(), Some("1 desktop_press: Pressed."));
    assert!(text.contains("2 desktop_find: NOT_FOUND") && text.ends_with("Not done: 2 more."), "{text}");
    assert_eq!(setup.actions().len(), 2);
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps, "keep_going": true }));
    assert!(text.contains("4 desktop_press: Pressed."), "{text}");
    assert_eq!(setup.actions().len(), 8);
}

#[test]
fn a_batch_with_a_mistake_does_nothing_at_all() {
    let setup = Setup::new();
    let session = setup.open();
    let first = json!({ "tool": "desktop_press", "combo": "a" });
    for (wrong, word) in [
        (json!({ "tool": "desktop_press" }), "combo"),
        (json!({ "tool": "nothing" }), "Unknown tool"),
        (json!({ "tool": "desktop_batch", "steps": [first] }), "does not work in a batch"),
        (json!({ "tool": "ask_user", "question": "x" }), "does not work in a batch"),
        (json!({ "tool": "desktop_release" }), "does not work in a batch"),
        (json!({ "combo": "a" }), "tool"),
    ] {
        let text = setup.refused(&session, "desktop_batch", json!({ "steps": [first, wrong] }));
        assert!(text.contains(word), "{text}");
    }
    assert!(setup.refused(&session, "desktop_batch", json!({ "steps": [] })).starts_with("INVALID_ARGS"));
    assert!(setup.actions().is_empty());
}

#[test]
fn a_batch_can_show_the_result_also_when_it_failed() {
    let setup = Setup::new();
    let session = setup.open();
    let steps = json!([{ "tool": "desktop_screenshot", "window_id": 1 }, { "tool": "desktop_find", "app": "none" }]);
    let called = setup.call(&session, "desktop_batch", json!({ "steps": steps, "then": { "screenshot": true } }));
    assert!(called.is_error);
    assert_eq!(called.pictures.len(), 2);
}

// Several sessions

#[test]
fn sessions_take_turns_for_whole_batches() {
    let setup = Setup::new();
    let start = std::sync::Barrier::new(4);
    thread::scope(|scope| {
        for number in 0..4 {
            let (setup, start) = (&setup, &start);
            scope.spawn(move || {
                let session = setup.open();
                let (window, name) = if number % 2 == 0 { (1, "Body") } else { (2, "Address") };
                let field = setup.find(&session, window, name);
                start.wait();
                for round in 0..3 {
                    let value =
                        |step: usize| json!({ "tool": "desktop_set_value", "ref_id": field, "value": format!("{number} {round} {step}") });
                    setup.done(&session, "desktop_batch", json!({ "steps": [value(0), value(1), value(2)] }));
                }
            });
        }
    });
    let values: Vec<_> = setup
        .actions()
        .iter()
        .filter_map(|event| if let Event::Act(_, ElementAction::SetValue(v)) = event { Some(v.clone()) } else { None })
        .collect();
    assert_eq!(values.len(), 4 * 3 * 3);
    for turn in values.chunks(3) {
        let whose = turn[0].strip_suffix(" 0").unwrap();
        assert_eq!(turn, [0, 1, 2].map(|step| format!("{whose} {step}")));
    }
}

#[test]
fn a_session_gets_its_window_back_after_another_one_used_the_screen() {
    let setup = Setup::new();
    let (one, two) = (setup.open(), setup.open());
    setup.done(&one, "desktop_press", json!({ "combo": "a", "window_id": 1 }));
    setup.done(&two, "desktop_press", json!({ "combo": "b", "window_id": 2 }));
    let before = setup.actions().len();
    setup.done(&one, "desktop_press", json!({ "combo": "c" }));
    assert_eq!(setup.actions()[before], Event::FocusWindow(WindowId(1)));
    assert!(setup.actions().contains(&Event::Key(Key::Char('c'), Press::Down)));
    // Nobody in between: the window stays as it is, also when the user chose another one.
    setup.desktop.change(|d| {
        for w in &mut d.windows {
            w.focused = w.id == WindowId(2);
        }
    });
    let before = setup.actions().len();
    setup.done(&one, "desktop_press", json!({ "combo": "d", "window_id": 1 }));
    setup.done(&one, "desktop_press", json!({ "combo": "e" }));
    assert_eq!(setup.actions()[before..].iter().filter(|event| matches!(event, Event::FocusWindow(_))).count(), 1);
}

#[test]
fn nothing_reaches_the_window_of_another_session_by_accident() {
    let setup = Setup::new();
    let (one, two) = (setup.open(), setup.open());
    setup.done(&one, "desktop_press", json!({ "combo": "a", "window_id": 1 }));
    setup.done(&two, "desktop_press", json!({ "combo": "b", "window_id": 2 }));
    // The window of the first session closes while the second one is in front.
    setup.desktop.change(|d| d.windows.retain(|w| w.id != WindowId(1)));
    let before = setup.actions().len();
    for (tool, args) in [
        ("desktop_press", json!({ "combo": "enter" })),
        ("desktop_type", json!({ "text": "x" })),
        ("desktop_click", json!({ "x": 600, "y": 200 })),
        ("desktop_scroll", json!({ "x": 600, "y": 200, "down": 1 })),
    ] {
        let error = setup.refused(&one, tool, args);
        assert!(error.contains("nother session") && error.contains("Nothing was done"), "{error}");
    }
    assert_eq!(setup.actions().len(), before);
    setup.done(&one, "desktop_press", json!({ "combo": "enter", "window_id": 2 }));
    // Once the other session is finished, its window is like any other.
    let three = setup.open();
    assert!(setup.refused(&three, "desktop_press", json!({ "combo": "z" })).starts_with("COVERED"));
    setup.done(&one, "desktop_release", json!({}));
    setup.done(&two, "desktop_release", json!({}));
    setup.done(&three, "desktop_press", json!({ "combo": "z" }));
}

#[test]
fn a_session_whose_window_is_gone_must_look_again_first() {
    let setup = Setup::new();
    let (one, two) = (setup.open(), setup.open());
    setup.done(&one, "desktop_press", json!({ "combo": "a", "window_id": 1 }));
    setup.done(&two, "desktop_press", json!({ "combo": "b", "window_id": 2 }));
    setup.done(&two, "desktop_release", json!({}));
    setup.desktop.change(|d| d.windows.retain(|w| w.id != WindowId(1)));
    let error = setup.refused(&one, "desktop_press", json!({ "combo": "enter" }));
    assert!(error.starts_with("STALE_REF") && error.contains("Your window is gone"), "{error}");
    assert_eq!(setup.actions().len(), 5, "the keys a and b, and one change of window");
}

#[test]
fn looking_does_not_wait_for_another_session() {
    let setup = Setup::new();
    let (busy, looking) = (setup.open(), setup.open());
    thread::scope(|scope| {
        let steps =
            json!({ "steps": [{ "tool": "desktop_press", "combo": "a" }, { "tool": "desktop_wait", "text": NEVER, "timeout_ms": 1500 }] });
        let batch = scope.spawn(|| setup.call(&busy, "desktop_batch", steps));
        wait_for("the first step", || !setup.actions().is_empty());
        let started = Instant::now();
        for (tool, args) in [
            ("desktop_list_windows", json!({})),
            ("desktop_find", json!({ "window_id": 2 })),
            ("desktop_snapshot", json!({ "window_id": 2 })),
            ("desktop_screenshot", json!({ "window_id": 2 })),
        ] {
            setup.done(&looking, tool, args);
        }
        assert!(!batch.is_finished(), "it took {:?}", started.elapsed());
        setup.done(&looking, "desktop_press", json!({ "combo": "z", "window_id": 2 }));
        assert!(batch.is_finished() || started.elapsed() > Duration::from_secs(1), "using the screen waits");
    });
}

#[test]
fn the_clipboard_of_one_session_is_not_mistaken_for_that_of_another() {
    let setup = Setup::new();
    let (one, two) = (setup.open(), setup.open());
    let clipboard = |session: &str, args: Value| setup.call(session, "desktop_clipboard", args);
    clipboard(&one, json!({ "action": "set", "text": "from one" }));
    assert_eq!(clipboard(&one, json!({ "action": "get" })).text, "from one");
    clipboard(&two, json!({ "action": "set", "text": "from two" }));
    let paste = json!({ "combo": "ctrl+v", "window_id": 1 });
    let error = setup.refused(&one, "desktop_press", paste.clone());
    assert!(error.contains("Another session filled the clipboard"), "{error}");
    assert!(!setup.actions().iter().any(|event| matches!(event, Event::Key(..))));
    setup.done(&one, "desktop_press", paste);
    // Copying with the keyboard counts as well.
    setup.done(&two, "desktop_press", json!({ "combo": "ctrl+c", "window_id": 2 }));
    setup.done(&one, "desktop_press", json!({ "combo": "ctrl+x", "window_id": 1 }));
    assert!(clipboard(&two, json!({ "action": "get" })).is_error);
    assert_eq!(clipboard(&one, json!({ "action": "clear" })).text, "The clipboard is empty.");
    assert_eq!(clipboard(&one, json!({ "action": "get" })).text, "The clipboard holds no text.");
    assert!(clipboard(&one, json!({ "action": "set" })).is_error);
}

// Safe mode

fn allow(setup: &Setup, choice: &str) {
    setup.user.answer(Answer::Choice { choice: choice.into(), text: None });
}

#[test]
fn safe_mode_asks_before_a_risky_button_and_takes_no_for_an_answer() {
    let setup = Setup::safe();
    let session = setup.open();
    let (save, delete) = (setup.find(&session, 1, "Save"), setup.find(&session, 1, "Delete"));
    setup.done(&session, "desktop_click", json!({ "ref_id": save }));
    assert!(setup.user.questions().is_empty(), "everyday steps go on");

    let click = json!({ "ref_id": delete });
    for answer in [Answer::Choice { choice: "Don't allow".into(), text: None }, Answer::Closed, Answer::TimedOut] {
        setup.user.answer(answer);
        let error = setup.refused(&session, "desktop_click", click.clone());
        assert!(error.starts_with("DENIED") && error.contains("not done"), "{error}");
        assert_eq!(error.contains("in time"), setup.user.questions().len() == 3, "{error}");
    }
    assert_eq!(clicks(&setup), 1);
    allow(&setup, "Allow");
    setup.done(&session, "desktop_click", click);
    assert_eq!(clicks(&setup), 2);
    let question = &setup.user.questions()[0];
    assert_eq!(question.text, "Your assistant wants to delete something.\n\n\"Delete\"\nin \"Letter\"\n\nAllow this?");
    assert_eq!(question.choices, ["Allow", "Don't allow"]);
}

#[test]
fn words_typed_instead_of_a_yes_go_to_the_assistant_and_nothing_is_done() {
    let setup = Setup::safe();
    let session = setup.open();
    let click = json!({ "ref_id": setup.find(&session, 1, "Delete") });
    for (answer, words) in [
        (Answer::Text("Allow".into()), "Allow"),
        (Answer::Text("make a copy first".into()), "make a copy first"),
        (Answer::Choice { choice: "Allow".into(), text: Some("but only the old one".into()) }, "but only the old one"),
    ] {
        setup.user.answer(answer);
        let error = setup.refused(&session, "desktop_click", click.clone());
        assert!(error.starts_with("DENIED") && error.contains("not done") && error.contains(&format!("wrote: \"{words}\"")), "{error}");
    }
    assert!(setup.actions().is_empty());
    assert!(setup.user.questions().iter().all(|question| question.allow_text));
    assert!(!json!(setup.log()).to_string().contains("copy first"), "what the user wrote is not logged");
    // An empty field is no answer in words.
    setup.user.answer(Answer::Choice { choice: "Allow".into(), text: Some(" ".into()) });
    setup.done(&session, "desktop_click", click);
}

#[test]
fn safe_mode_knows_the_button_at_a_place_and_under_the_enter_key() {
    let setup = Setup::safe();
    let session = setup.open();
    for (tool, args) in [
        ("desktop_click", json!({ "x": 120, "y": 15 })),
        ("desktop_click", json!({ "x": 120, "y": 15, "window_id": 1 })),
        ("desktop_press", json!({ "combo": "enter" })),
        ("desktop_press", json!({ "combo": "space", "window_id": 1 })),
        ("desktop_batch", json!({ "steps": [{ "tool": "desktop_press", "combo": "space" }] })),
    ] {
        setup.desktop.change(|d| d.elements[2].1.states.focused = tool != "desktop_click");
        setup.user.answer(Answer::Closed);
        assert!(setup.refused(&session, tool, args.clone()).contains("DENIED"), "{tool} {args}");
    }
    assert!(setup.actions().is_empty());
    assert_eq!(setup.user.questions().len(), 5);
    // Next to the button, and another key.
    setup.done(&session, "desktop_click", json!({ "x": 250, "y": 200 }));
    setup.done(&session, "desktop_press", json!({ "combo": "tab" }));
    setup.done(&session, "desktop_click", json!({ "x": 120, "y": 15, "button": "right" }));
    assert_eq!(setup.user.questions().len(), 5);
}

#[test]
fn safe_mode_asks_when_the_assistant_says_what_a_step_does() {
    let setup = Setup::with(json!({ "mode": "nonsense", "language": "id" }), Vec::new);
    let session = setup.open();
    let (save, body) = (setup.find(&session, 1, "Save"), setup.find(&session, 1, "Body"));
    let steps = [
        ("desktop_click", json!({ "ref_id": save, "effect": "pay" })),
        ("desktop_press", json!({ "combo": "ctrl+enter", "effect": "send" })),
        ("desktop_set_value", json!({ "ref_id": body, "value": "x", "effect": "security" })),
        ("desktop_type", json!({ "text": "x", "effect": "delete" })),
        ("desktop_act", json!({ "ref_id": save, "action": "select", "effect": "delete" })),
        ("desktop_drag", json!({ "from": { "x": 1, "y": 1 }, "to": { "x": 9, "y": 9 }, "effect": "delete" })),
        ("desktop_scroll", json!({ "x": 1, "y": 1, "down": 1, "effect": "delete" })),
        ("desktop_window", json!({ "window_id": 1, "action": "close", "effect": "delete" })),
        ("desktop_launch", json!({ "app": "calc", "effect": "install" })),
        ("desktop_launch", json!({ "app": "powershell", "args": ["-Command", "x"] })),
    ];
    for (number, (tool, args)) in (1..).zip(steps) {
        allow(&setup, "Jangan");
        assert!(setup.refused(&session, tool, args).starts_with("DENIED"), "{tool}");
        assert_eq!(setup.user.questions().len(), number);
    }
    assert!(setup.actions().is_empty());
    let text = &setup.user.questions()[0].text;
    assert!(text.starts_with("Asisten ingin membayar") && text.contains("\"Save\"\ndi \"Letter\""), "{text}");
    assert!(setup.refused(&session, "desktop_click", json!({ "ref_id": save, "effect": "explode" })).starts_with("INVALID_ARGS"));
}

#[test]
fn a_no_ends_a_batch_even_when_it_should_keep_going() {
    let setup = Setup::safe();
    let session = setup.open();
    let delete = setup.find(&session, 1, "Delete");
    let press = json!({ "tool": "desktop_press", "combo": "a" });
    let steps = json!([press, { "tool": "desktop_click", "ref_id": delete }, press]);
    setup.user.answer(Answer::Closed);
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps, "keep_going": true }));
    assert!(text.contains("2 desktop_click: DENIED") && text.ends_with("Not done: 1 more."), "{text}");
    assert_eq!((setup.actions().len(), clicks(&setup)), (2, 0));
}

#[test]
fn a_yes_does_not_count_when_the_screen_changed_meanwhile() {
    let setup = Setup::safe();
    let session = setup.open();
    let click = json!({ "x": 120, "y": 15 });
    thread::scope(|scope| {
        let waiting = scope.spawn(|| setup.call(&session, "desktop_click", click.clone()));
        wait_for("the question", || !setup.user.questions().is_empty());
        setup.desktop.change(|d| d.elements[2].1.name = "Delete everything".into());
        allow(&setup, "Allow");
        let changed = waiting.join().unwrap();
        assert!(changed.is_error && changed.text.contains("changed while the user was answering"), "{}", changed.text);
    });
    assert_eq!(clicks(&setup), 0);
    // Only the question itself took the focus: it goes back to where it was.
    thread::scope(|scope| {
        let waiting = scope.spawn(|| setup.done(&session, "desktop_click", click.clone()));
        wait_for("the question", || setup.user.questions().len() == 2);
        setup.desktop.change(|d| d.windows[0].focused = false);
        allow(&setup, "Allow");
        waiting.join().unwrap();
    });
    assert_eq!(clicks(&setup), 1);
    assert!(setup.actions().contains(&Event::FocusWindow(WindowId(1))));
}

#[test]
fn apps_that_run_as_administrator_are_left_to_the_user_in_safe_mode() {
    let setup = Setup::safe();
    let session = setup.open();
    let save = setup.find(&session, 1, "Save");
    setup.desktop.change(|d| d.windows[0].elevated = true);
    for (tool, args) in
        [("desktop_click", json!({ "ref_id": save })), ("desktop_press", json!({ "combo": "a" })), ("desktop_type", json!({ "text": "a" }))]
    {
        assert!(setup.refused(&session, tool, args).contains("administrator"), "{tool}");
    }
    assert!(setup.actions().is_empty());
}

#[test]
fn stop_ends_a_question_about_a_step_and_the_step_is_not_done() {
    let setup = Setup::safe();
    let session = setup.open();
    let delete = setup.find(&session, 1, "Delete");
    thread::scope(|scope| {
        let waiting = scope.spawn(|| setup.call(&session, "desktop_click", json!({ "ref_id": delete })));
        wait_for("the question", || !setup.user.questions().is_empty());
        setup.user.press_stop();
        assert!(waiting.join().unwrap().text.contains("pressed Stop"));
    });
    assert!(setup.actions().is_empty());
}

#[test]
fn what_appears_a_moment_after_its_window_is_found() {
    let setup = Setup::new();
    let session = setup.open();
    thread::scope(|scope| {
        scope.spawn(|| {
            thread::sleep(Duration::from_millis(400));
            setup.add(1, element(90, Role::Button, "Late", rect(200, 10, 80, 20)));
        });
        let found = setup.done(&session, "desktop_find", json!({ "window_id": 1, "name": "Late" })).text;
        assert!(found.contains("Late") && found.contains("@s"), "{found}");
    });
    let started = Instant::now();
    let none = setup.done(&session, "desktop_find", json!({ "window_id": 1, "name": "Never" })).text;
    assert!(none.contains("Nothing found"), "{none}");
    assert!((Duration::from_millis(1000)..Duration::from_millis(3000)).contains(&started.elapsed()), "{:?}", started.elapsed());
}
