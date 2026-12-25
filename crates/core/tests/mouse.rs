//! Clicks with keys held down, a pointer that only rests somewhere, and presses without the mouse.

mod common;

use common::Setup;
use serde_json::{Value, json};
use zerzura_core::fake::{Event, element, rect, window};
use zerzura_core::platform::{ElementId, Key, MouseButton, Point, Press, Role, WindowId};
use zerzura_core::{Error, ErrorKind};

const DOWN: Event = Event::Mouse(MouseButton::Left, Press::Down);
const UP: Event = Event::Mouse(MouseButton::Left, Press::Up);
const SAVE: Event = Event::PressElement(ElementId(1));

fn pointer(setup: &Setup) -> Point {
    setup.desktop.change(|d| d.pointer)
}

fn clear(setup: &Setup) {
    setup.desktop.change(|d| d.events.clear());
}

#[test]
fn keys_are_held_from_before_the_first_click_until_after_the_last() {
    let setup = Setup::new();
    let session = setup.open();
    let save = setup.find(&session, 1, "Save");
    let key = |key, press| Event::Key(key, press);
    for (hold, keys) in [
        (json!("ctrl"), vec![Key::Control]),
        (json!(" Ctrl + SHIFT "), vec![Key::Control, Key::Shift]),
        (json!(["alt", "shift", "alt"]), vec![Key::Alt, Key::Shift]),
        (json!([]), vec![]),
    ] {
        for place in [json!({ "ref_id": save }), json!({ "x": 20, "y": 15 }), json!({ "x": 20, "y": 15, "window_id": 1 })] {
            clear(&setup);
            let mut args = place.clone();
            (args["hold"], args["count"]) = (hold.clone(), 2.into());
            setup.done(&session, "desktop_click", args);
            let down = keys.iter().map(|it| key(*it, Press::Down));
            let up = keys.iter().rev().map(|it| key(*it, Press::Up));
            let expected: Vec<_> = down.chain([DOWN, UP, DOWN, UP]).chain(up).collect();
            assert_eq!(setup.actions(), expected, "{hold} {place}");
        }
    }
    clear(&setup);
    for hold in [json!("win"), json!("ctrl+a"), json!(""), json!(["ctrl+shift"]), json!(5), json!("enter")] {
        let refused = setup.refused(&session, "desktop_click", json!({ "ref_id": save, "hold": hold }));
        assert!(refused.starts_with("INVALID_ARGS") && refused.contains("Nothing was done"), "{refused}");
    }
    assert!(setup.desktop.events().is_empty());
}

#[test]
fn held_keys_are_let_go_whatever_goes_wrong() {
    let click = |setup: &Setup| {
        let session = setup.open();
        let save = setup.find(&session, 1, "Save");
        setup.call(&session, "desktop_click", json!({ "ref_id": save, "hold": "ctrl+shift", "count": 2 }))
    };
    let is_released = |setup: &Setup| {
        let count = |wanted: Press| setup.actions().iter().filter(|e| matches!(e, Event::Key(_, press) if *press == wanted)).count();
        assert!(count(Press::Down) > 0);
        assert_eq!(count(Press::Down), count(Press::Up), "{:?}", setup.actions());
    };
    // The user presses stop, or takes the mouse, at each of the moments in between.
    for moment in 0..6 {
        for is_stop in [true, false] {
            let setup = Setup::new();
            let (user, mut seen) = (setup.user.clone(), 0);
            setup.desktop.change(|d| {
                d.reaction = Some(Box::new(move |d, event| {
                    if matches!(event, Event::Move(_)) {
                        return;
                    }
                    if seen == moment {
                        if is_stop { user.press_stop() } else { d.pointer = Point { x: 900, y: 900 } }
                    }
                    seen += 1;
                }));
            });
            let called = click(&setup);
            // After the button went down for the last time, taking the mouse changes nothing.
            assert_eq!(called.is_error, is_stop || moment < 4, "{moment}: {}", called.text);
            is_released(&setup);
        }
    }
    let setup = Setup::new();
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Key(Key::Shift, Press::Down)) {
                d.fail_next = Some(Error::new(ErrorKind::Failed, "The button does not go down."));
            }
        }));
    });
    assert!(click(&setup).text.contains("does not go down"));
    is_released(&setup);
    assert!(!setup.actions().contains(&DOWN));
}

#[test]
fn a_pointer_rests_where_a_click_would_go() {
    let setup = Setup::new();
    let session = setup.open();
    let sports = setup.find(&session, 2, "Sports");
    setup.done(&session, "desktop_hover", json!({ "ref_id": sports, "then": { "find": { "name": "Sports" } } }));
    assert_eq!((pointer(&setup), setup.actions()), (Point { x: 550, y: 20 }, vec![Event::FocusWindow(WindowId(2))]));
    setup.done(&session, "desktop_hover", json!({ "x": 30, "y": 20, "window_id": 1 }));
    assert_eq!(pointer(&setup), Point { x: 30, y: 20 });
    clear(&setup);

    // Something else is on top, or it is not for the assistant.
    for args in [json!({}), json!({ "x": 5 }), json!({ "ref_id": sports, "x": 5, "y": 5 })] {
        assert!(setup.refused(&session, "desktop_hover", args).starts_with("INVALID_ARGS"));
    }
    assert!(setup.refused(&session, "desktop_hover", json!({ "x": 5000, "y": 20 })).contains("not on any screen"));
    assert!(setup.refused(&session, "desktop_hover", json!({ "x": 520, "y": 20, "window_id": 1 })).contains("Something else covers"));
    setup.desktop.change(|d| d.windows.iter_mut().find(|w| w.id == WindowId(2)).unwrap().elevated = true);
    assert!(setup.refused(&session, "desktop_hover", json!({ "x": 520, "y": 20 })).starts_with("DENIED"));
    setup.desktop.change(|d| {
        d.windows.insert(0, window(9, "zerzura.exe", "Stop", rect(0, 0, 100, 40)));
        d.own = vec![WindowId(9)];
    });
    assert!(setup.refused(&session, "desktop_hover", json!({ "x": 30, "y": 20 })).starts_with("DENIED"));
    assert_eq!(pointer(&setup), Point { x: 30, y: 20 });
    assert!(setup.actions().iter().all(|event| matches!(event, Event::FocusWindow(_))), "{:?}", setup.actions());
}

#[test]
fn an_element_is_pressed_without_the_mouse_also_when_it_is_covered() {
    let setup = Setup::new();
    let session = setup.open();
    let save = setup.find(&session, 1, "Save");
    let press = json!({ "ref_id": save, "action": "press" });
    let before = pointer(&setup);
    assert_eq!(setup.done(&session, "desktop_act", press.clone()).text, "Pressed.");
    assert_eq!(setup.desktop.events(), [SAVE]);
    setup.add(1, element(60, Role::Pane, "On top", rect(0, 0, 400, 300)));
    assert!(setup.refused(&session, "desktop_click", json!({ "ref_id": save })).contains("covered"));
    clear(&setup);
    let batch = json!([{ "tool": "desktop_act", "ref_id": save, "action": "press" }, { "tool": "desktop_list_windows" }]);
    setup.done(&session, "desktop_batch", json!({ "steps": batch }));
    assert_eq!((setup.desktop.events(), pointer(&setup)), (vec![SAVE], before));

    // A dialog keeps the app busy, and the assistant hears of it.
    setup.desktop.change(|d| d.stays_busy = true);
    let text = setup.done(&session, "desktop_act", press.clone()).text;
    assert!(text.contains("still busy") && text.contains("dialog"), "{text}");
    setup.desktop.change(|d| d.fail_next = Some(Error::new(ErrorKind::Unsupported, "Click it with desktop_click.")));
    assert!(setup.refused(&session, "desktop_act", press.clone()).contains("desktop_click"));
    clear(&setup);
    setup.desktop.change(|d| d.windows[0].elevated = true);
    assert!(setup.refused(&session, "desktop_act", press).starts_with("DENIED"));
    assert!(setup.desktop.events().is_empty());
}

#[test]
fn a_recipe_names_what_is_pressed_read_and_hovered_over() {
    let setup = Setup::new();
    let session = setup.open();
    let save = json!({ "role": "button", "name": "Save" });
    let run = |steps: Value| {
        let recipe = json!({ "name": "letter", "about": "Works on the letter", "app": "editor", "steps": steps, "replace": true });
        setup.done(&session, "recipe_save", recipe);
        clear(&setup);
        setup.done(&session, "recipe_run", json!({ "name": "letter" })).text
    };
    let text = run(json!([
        { "tool": "desktop_act", "target": save, "action": "press" },
        { "tool": "desktop_hover", "target": save },
        { "tool": "desktop_click", "target": save, "hold": "ctrl" },
        { "tool": "desktop_text" },
        { "tool": "desktop_text", "target": { "role": "text", "name": "Ready" } },
    ]));
    assert!(text.contains("1 desktop_act: Pressed.") && text.matches("\nReady").count() == 2, "{text}");
    let held = |press| Event::Key(Key::Control, press);
    assert_eq!(setup.actions(), [SAVE, held(Press::Down), DOWN, UP, held(Press::Up)]);
    let by_place = json!({ "name": "b", "about": "a", "app": "editor", "steps": [{ "tool": "desktop_hover", "x": 5, "y": 5 }] });
    assert!(setup.refused(&session, "recipe_save", by_place).contains("target"));
}
