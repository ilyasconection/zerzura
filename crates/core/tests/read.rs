//! Reading what is only drawn, and what safe mode makes of it.

mod common;

use common::Setup;
use serde_json::{Value, json};
use zerzura_core::fake::{Event, element, rect, window};
use zerzura_core::platform::{MouseButton, Press, Rect, Role, WindowId};
use zerzura_core::presence::Answer;
use zerzura_core::{Error, ErrorKind};

fn write(setup: &Setup, all: &[(&str, Rect)]) {
    setup.desktop.change(|d| d.writing = all.iter().map(|(text, place)| ((*text).to_owned(), *place)).collect());
}

/// A game in front that shows nothing but its frame to others, with a button that is only drawn.
fn game(setup: &Setup, title: &str, button: &str) {
    setup.desktop.change(|d| {
        let mut game = window(3, "game.exe", title, rect(100, 100, 600, 400));
        game.focused = true;
        d.windows = vec![game];
        d.elements = vec![(WindowId(3), element(30, Role::Window, title, rect(100, 100, 600, 400)))];
        d.writing = vec![(button.into(), rect(300, 200, 10 * button.chars().count() as i32, 20))];
    });
}

fn clicks(setup: &Setup) -> usize {
    setup.actions().iter().filter(|event| matches!(event, Event::Mouse(MouseButton::Left, Press::Down))).count()
}

#[test]
fn writing_comes_with_the_place_to_click() {
    let setup = Setup::new();
    let session = setup.open();
    write(
        &setup,
        &[("Simpan sebagai", rect(520, 40, 140, 20)), ("Harga 1.250.OOO", rect(520, 80, 150, 20)), ("Elsewhere", rect(20, 40, 90, 20))],
    );
    let read = setup.done(&session, "desktop_read", json!({ "window_id": 2 })).text;
    let expected = "window 2 browser.exe \"News\"\nClick with x, y and window_id 2.\n\
Digits and signs in numbers can be wrong: check those that matter with desktop_screenshot.\n\
590,50 Simpan sebagai\n595,90 Harga 1.250.000";
    assert_eq!(read, expected);
    assert_eq!(setup.done(&session, "desktop_read", json!({ "app": "browser" })).text, expected);
    assert!(setup.done(&session, "desktop_read", json!({})).text.ends_with("window_id 1.\n65,50 Elsewhere"), "the window in front");
    assert!(setup.actions().is_empty());

    let found = setup.done(&session, "desktop_read", json!({ "window_id": 2, "text": "SEBAGAI" })).text;
    assert!(found.ends_with("window_id 2.\n625,50 Simpan sebagai"), "{found}");
    let found = setup.done(&session, "desktop_read", json!({ "window_id": 2, "text": "1.250.000" })).text;
    assert!(found.ends_with(" Harga 1.250.000"), "{found}");
    setup.done(&session, "desktop_click", json!({ "x": 625, "y": 50, "window_id": 2 }));
    assert_eq!((clicks(&setup), setup.desktop.change(|d| (d.pointer.x, d.pointer.y))), (1, (625, 50)));

    let found = setup.done(&session, "desktop_read", json!({ "window_id": 2, "text": "Print" })).text;
    assert!(found.contains("\"Print\" was not found in 2 pieces"), "{found}");
    setup.desktop.change(|d| d.windows.iter_mut().for_each(|window| window.elevated = true));
    let read = setup.done(&session, "desktop_read", json!({ "window_id": 2 })).text;
    assert!(read.contains("administrator") && !read.contains("Click with"), "{read}");
    write(&setup, &[]);
    for args in [json!({ "window_id": 2 }), json!({ "window_id": 2, "text": "Print" })] {
        assert!(setup.done(&session, "desktop_read", args).text.ends_with("No writing was found."));
    }
}

#[test]
fn an_area_of_the_screen_can_be_read() {
    let setup = Setup::new();
    let session = setup.open();
    write(&setup, &[("Left", rect(20, 40, 40, 20)), ("Right", rect(520, 40, 50, 20))]);
    let read = setup.done(&session, "desktop_read", json!({ "area": { "x": 500, "y": 30, "width": 5000, "height": 100 } })).text;
    assert_eq!(read, "area 500,30 1420x100\nClick with x and y.\n545,50 Right");
    for args in [
        json!({ "area": { "x": 5000, "y": 0, "width": 10, "height": 10 } }),
        json!({ "area": { "x": 0, "y": 0, "width": 0, "height": 10 } }),
        json!({ "area": { "x": 0, "y": 0, "width": 10, "height": 10 }, "window_id": 1 }),
        json!({ "app": "editor", "window_id": 1 }),
        json!({ "text": " \u{200b}" }),
    ] {
        assert!(setup.refused(&session, "desktop_read", args).contains("INVALID_ARGS"));
    }
}

#[test]
fn signs_that_nobody_sees_are_left_out_and_long_answers_are_cut() {
    let setup = Setup::new();
    let session = setup.open();
    write(&setup, &[("in\u{202e}voice", rect(20, 40, 80, 20))]);
    assert!(setup.done(&session, "desktop_read", json!({})).text.ends_with("\n60,50 invoice"));
    let many: Vec<_> = (0..203).map(|n| ("Entry", rect(20, n, 50, 10))).collect();
    write(&setup, &many);
    let read = setup.done(&session, "desktop_read", json!({})).text;
    assert_eq!(read.matches("Entry").count(), 200);
    assert!(read.ends_with("\n3 more. Pass text, or read an area."), "{read}");
}

#[test]
fn a_place_off_the_screen_is_not_given() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| d.windows[0].bounds = rect(-200, 0, 400, 300));
    write(&setup, &[("Hidden", rect(-150, 40, 60, 20)), ("Shown", rect(20, 40, 50, 20))]);
    let read = setup.done(&session, "desktop_read", json!({ "window_id": 1 })).text;
    assert!(read.ends_with("\n(off the screen) Hidden\n45,50 Shown"), "{read}");
}

#[test]
fn a_window_that_moves_while_it_is_read_gives_no_places() {
    let setup = Setup::new();
    let session = setup.open();
    write(&setup, &[("Save", rect(20, 40, 40, 20))]);
    setup.desktop.change(|d| {
        d.paint = Some(Box::new(|_, _, _| {}));
        d.on_look = Some(Box::new(|d, _| {
            if d.captures > 0 {
                d.windows[0].bounds = rect(50, 50, 400, 300);
            }
        }));
    });
    let error = setup.refused(&session, "desktop_read", json!({ "window_id": 1 }));
    assert!(error.starts_with("STALE_REF") && error.contains("Read again") && !error.contains("Save"), "{error}");
}

#[test]
fn windows_that_give_no_picture_are_refused_with_what_to_do() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| d.own = vec![WindowId(1)]);
    assert!(setup.refused(&session, "desktop_read", json!({ "window_id": 1 })).starts_with("DENIED"));
    setup.desktop.change(|d| (d.own, d.windows[1].minimized) = (Vec::new(), true));
    assert!(setup.refused(&session, "desktop_read", json!({ "window_id": 2 })).contains("desktop_window restore"));
    setup.desktop.change(|d| d.no_window_picture = Some(Error::new(ErrorKind::Unsupported, "Only black.")));
    assert!(setup.refused(&session, "desktop_read", json!({ "window_id": 1 })).ends_with("Only black. desktop_read takes an area too."));
    setup.desktop.change(|d| (d.no_window_picture, d.no_reading) = (None, Some(Error::new(ErrorKind::Unsupported, "Add a language."))));
    assert!(setup.refused(&session, "desktop_read", json!({ "window_id": 1 })).contains("Add a language."));
}

#[test]
fn a_search_in_a_window_without_elements_points_to_the_writing() {
    let setup = Setup::new();
    let session = setup.open();
    let find = |args: Value| setup.done(&session, "desktop_find", args).text;
    assert!(find(json!({ "window_id": 1, "name": "Print" })).contains("desktop_read"));
    assert!(!find(json!({ "window_id": 1, "name": "Save" })).contains("desktop_read"));
    let save = setup.find(&session, 1, "Save");
    assert!(!find(json!({ "root": save, "name": "Print" })).contains("desktop_read"));
    for id in 50..60 {
        setup.add(1, element(id, Role::Button, "Tool", rect(10, 200, 10, 10)));
    }
    assert!(!find(json!({ "window_id": 1, "name": "Print" })).contains("desktop_read"), "it has elements enough");
}

#[test]
fn a_button_that_is_only_drawn_is_judged_by_its_writing() {
    let setup = Setup::safe();
    let session = setup.open();
    game(&setup, "Cards", "Delete all");
    let at = json!({ "x": 350, "y": 210 });
    let near = json!({ "x": 290, "y": 225, "window_id": 3 });
    let short_drag = json!({ "from": at, "to": { "x": 352, "y": 211 } });
    for (tool, args) in [("desktop_click", at.clone()), ("desktop_click", near), ("desktop_drag", short_drag)] {
        let asked = setup.user.questions().len();
        setup.user.answer(Answer::Closed);
        assert!(setup.refused(&session, tool, args.clone()).contains("DENIED"), "{tool} {args}");
        let questions = setup.user.questions();
        assert_eq!(questions.len(), asked + 1);
        assert!(questions[asked].text.contains("delete something") && questions[asked].text.contains("\"Delete all\""));
    }
    assert_eq!(clicks(&setup), 0);

    let asked = setup.user.questions().len();
    let goes_on = |args: Value| {
        setup.done(&session, "desktop_click", args.clone());
        assert_eq!(setup.user.questions().len(), asked, "{args}");
    };
    goes_on(json!({ "x": 350, "y": 400 }));
    goes_on(json!({ "x": 150, "y": 210 }));
    setup.add(3, element(31, Role::Button, "Cards", rect(300, 190, 200, 40)));
    goes_on(at.clone());
    setup.desktop.change(|d| d.elements.truncate(1));
    write(&setup, &[("Save game", rect(300, 200, 90, 20)), ("Delete", rect(300, 260, 60, 20))]);
    goes_on(at.clone());
    game(&setup, "Cards", "Delete all");
    setup.desktop.change(|d| d.no_reading = Some(Error::new(ErrorKind::Unsupported, "Add a language.")));
    goes_on(at);
}

#[test]
fn a_drawn_yes_is_judged_by_the_title_of_the_window() {
    let setup = Setup::safe();
    let session = setup.open();
    game(&setup, "Delete game", "OK");
    setup.user.answer(Answer::Closed);
    assert!(setup.refused(&session, "desktop_click", json!({ "x": 310, "y": 210 })).contains("DENIED"));
    game(&setup, "Cards", "OK");
    setup.done(&session, "desktop_click", json!({ "x": 310, "y": 210 }));
}
