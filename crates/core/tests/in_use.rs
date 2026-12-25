//! The user is asked first while using the computer.

mod common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use common::{Called, NEVER, Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Event, window};
use zerzura_core::platform::{Point, WindowId};
use zerzura_core::presence::{Answer, State};

const ALLOW: &str = "Allow";
const WAIT: &str = "Wait until I'm done";
const DONT: &str = "Don't";

fn click(choice: &str) -> Answer {
    Answer::Choice { choice: choice.into(), text: None }
}

/// The user is at work right now, and the computer counts as free after this many seconds.
fn busy(seconds: f64) -> Setup {
    let setup = Setup::with(json!({ "inUseSeconds": seconds }), Vec::new);
    touch(&setup);
    setup
}

fn touch(setup: &Setup) {
    setup.desktop.change(|d| d.person = Some(Instant::now()));
}

fn leave(setup: &Setup) {
    setup.desktop.change(|d| d.person = Instant::now().checked_sub(Duration::from_secs(3600)));
}

fn save(setup: &Setup, session: &str) -> Called {
    setup.call(session, "desktop_act", json!({ "ref_id": setup.find(session, 1, "Save"), "action": "focus" }))
}

fn asked(setup: &Setup) -> usize {
    setup.user.questions().len()
}

fn answers(setup: &Setup) -> Vec<Value> {
    setup.log().into_iter().filter(|line| line["event"] == "in-use").map(|line| line["answer"].clone()).collect()
}

#[test]
fn nobody_is_asked_while_the_computer_is_free() {
    let setup = busy(60.0);
    let session = setup.open();
    leave(&setup);
    assert!(!save(&setup, &session).is_error);
    setup.desktop.change(|d| d.person = None);
    assert!(!save(&setup, &session).is_error, "the system does not tell");
    assert_eq!((asked(&setup), setup.actions().len()), (0, 2));
}

#[test]
fn the_user_is_asked_once_and_a_yes_holds() {
    let setup = busy(60.0);
    let session = setup.open();
    setup.user.answer(click(ALLOW));
    for _ in 0..3 {
        assert!(!save(&setup, &session).is_error);
        touch(&setup);
    }
    let questions = setup.user.questions();
    assert_eq!(questions.len(), 1);
    assert_eq!(questions[0].choices, [ALLOW, WAIT, DONT]);
    assert!(questions[0].allow_text && questions[0].timeout <= Duration::from_secs(120));
    assert_eq!(
        questions[0].text,
        "Your assistant wants to use the mouse and the screen.\n\nYou seem to be using this computer right now. \
         It goes on by itself once nobody has touched the mouse or the keyboard for 60 seconds.\n\nAllow this?"
    );
    assert_eq!(answers(&setup), ["allow"]);
}

#[test]
fn the_question_says_who_wants_it_and_what_for() {
    let setup = busy(60.0);
    let about = json!({ "clientInfo": { "name": "Example\u{202e} Helper", "version": "1" } });
    let reply = setup.post("", json!({ "id": 0, "method": "initialize", "params": about }));
    let session = reply.headers.lines().find_map(|line| line.strip_prefix("mcp-session-id: ")).unwrap().to_owned();
    setup.user.answer(click(ALLOW));
    let answer = setup.done(&session, "desktop_start", json!({ "task": "enter the invoices" })).text;
    assert!(answer.contains("You may use the screen"), "{answer}");
    let text = &setup.user.questions()[0].text;
    assert!(
        text.starts_with("\"Example Helper\" wants to use the mouse and the screen.\nIn its own words: \"enter the invoices\"\n"),
        "{text}"
    );
    // The yes counts for the steps that follow.
    assert!(!save(&setup, &session).is_error);
    assert_eq!(asked(&setup), 1);
}

#[test]
fn a_task_is_a_few_words_in_one_line() {
    let setup = busy(60.0);
    let session = setup.open();
    for wrong in ["", " \n ", "one\ntwo", &"x".repeat(81)] {
        let error = setup.refused(&session, "desktop_start", json!({ "task": wrong }));
        assert!(error.starts_with("INVALID_ARGS") && error.contains("80 characters in one line"), "{error}");
    }
    assert!(setup.refused(&session, "desktop_start", json!({})).starts_with("INVALID_ARGS"));
    assert_eq!(asked(&setup), 0);
    leave(&setup);
    let batch = json!({ "steps": [{ "tool": "desktop_start", "task": "a" }] });
    assert!(setup.refused(&session, "desktop_batch", batch).contains("does not work in a batch"));
}

#[test]
fn a_task_can_be_said_while_the_computer_is_free() {
    let setup = busy(60.0);
    let session = setup.open();
    leave(&setup);
    setup.done(&session, "desktop_start", json!({ "task": "enter the invoices" }));
    assert_eq!(asked(&setup), 0);
    touch(&setup);
    setup.user.answer(Answer::Closed);
    assert!(save(&setup, &session).is_error);
    assert!(setup.user.questions()[0].text.contains("\"enter the invoices\""), "it is remembered for later");
}

#[test]
fn looking_is_never_held_up() {
    let setup = busy(60.0);
    let session = setup.open();
    setup.find(&session, 1, "Save");
    setup.done(&session, "desktop_list_windows", json!({}));
    setup.done(&session, "desktop_screenshot", json!({ "window_id": 1 }));
    let steps = json!([{ "tool": "desktop_find", "window_id": 1 }]);
    leave(&setup);
    setup.done(&session, "desktop_batch", json!({ "steps": steps }));
    setup.done(&session, "desktop_release", json!({}));
    assert_eq!(asked(&setup), 0);
}

#[test]
fn a_no_ends_it_and_the_user_is_asked_before_anything_else() {
    let setup = busy(60.0);
    let session = setup.open();
    setup.user.answer(click(DONT));
    let error = save(&setup, &session).text;
    assert!(error.starts_with("DENIED") && error.contains("Nothing was done") && error.contains("Tell the user"), "{error}");
    leave(&setup);
    // Also after it said that it is done.
    setup.done(&session, "desktop_release", json!({}));
    setup.user.answer(Answer::TimedOut);
    assert!(save(&setup, &session).text.starts_with("IN_USE"));
    assert!(setup.user.questions()[1].text.contains("You did not allow it before."));
    setup.user.answer(click(ALLOW));
    assert!(!save(&setup, &session).is_error);
    assert!(!save(&setup, &session).is_error);
    assert_eq!((asked(&setup), setup.actions().len()), (3, 2));
    assert_eq!(answers(&setup), ["no", "none", "allow"]);
    assert!(!save(&setup, &setup.open()).is_error, "it was said to one session");
}

#[test]
fn words_are_passed_on_and_are_never_a_yes() {
    let setup = busy(60.0);
    let session = setup.open();
    let words = "yes, but only in the editor";
    for answer in [Answer::Text(words.into()), Answer::Choice { choice: ALLOW.into(), text: Some(words.into()) }] {
        setup.user.answer(answer);
        let error = save(&setup, &session).text;
        assert!(error.starts_with("DENIED") && error.contains(words), "{error}");
        leave(&setup);
    }
    assert_eq!((asked(&setup), setup.actions().len()), (2, 0));
    assert_eq!(answers(&setup), ["words", "words"]);
}

#[test]
fn no_answer_is_no_yes_and_the_next_step_asks_anew() {
    let setup = busy(60.0);
    let session = setup.open();
    for answer in [Answer::TimedOut, Answer::Closed, click("something else")] {
        // The click that closes it is the last thing the user does.
        setup.desktop.change(|d| d.person = Instant::now().checked_sub(Duration::from_secs(1)));
        setup.user.answer(answer);
        let error = save(&setup, &session).text;
        assert!(error.starts_with("IN_USE") && error.contains("Nothing was done") && error.contains("try again later"), "{error}");
    }
    assert_eq!((asked(&setup), setup.actions().len()), (3, 0));
    leave(&setup);
    assert!(!save(&setup, &session).is_error);
    assert_eq!(asked(&setup), 3);
}

#[test]
fn it_waits_until_the_user_is_done_and_then_goes_on_without_another_question() {
    let setup = busy(0.4);
    let session = setup.open();
    let reference = setup.find(&session, 1, "Save");
    setup.user.answer(click(WAIT));
    let works = AtomicBool::new(true);
    thread::scope(|scope| {
        scope.spawn(|| {
            while works.load(Ordering::Relaxed) {
                touch(&setup);
                thread::sleep(Duration::from_millis(10));
            }
        });
        let call = scope.spawn(|| setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" })));
        wait_for("the question", || asked(&setup) == 1);
        thread::sleep(Duration::from_millis(700));
        assert!(!call.is_finished() && setup.actions().is_empty());
        // Nothing goes on, and the user can see that.
        assert_eq!(setup.user.shown().last(), Some(&State::Holding));
        works.store(false, Ordering::Relaxed);
        let ended = Instant::now();
        assert!(!call.join().unwrap().is_error);
        assert!(ended.elapsed() >= Duration::from_millis(350), "{:?}", ended.elapsed());
    });
    // The wish is remembered.
    touch(&setup);
    let started = Instant::now();
    assert!(!save(&setup, &session).is_error);
    assert!(started.elapsed() >= Duration::from_millis(350));
    assert_eq!((asked(&setup), answers(&setup)), (1, vec![json!("wait")]));
}

#[test]
fn an_open_question_goes_away_once_the_computer_was_left_alone() {
    let setup = busy(0.4);
    let session = setup.open();
    let reference = setup.find(&session, 1, "Save");
    let works = AtomicBool::new(true);
    thread::scope(|scope| {
        scope.spawn(|| {
            while works.load(Ordering::Relaxed) {
                touch(&setup);
                thread::sleep(Duration::from_millis(10));
            }
        });
        let call = scope.spawn(|| setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" })));
        wait_for("the question", || asked(&setup) == 1);
        thread::sleep(Duration::from_millis(700));
        assert!(!call.is_finished() && setup.actions().is_empty(), "every touch starts the time anew");
        works.store(false, Ordering::Relaxed);
        let ended = Instant::now();
        assert!(!call.join().unwrap().is_error);
        assert!(ended.elapsed() >= Duration::from_millis(350), "{:?}", ended.elapsed());
    });
    assert_eq!((asked(&setup), answers(&setup)), (1, vec![json!("left")]));
    // That was no yes.
    touch(&setup);
    setup.user.answer(click(ALLOW));
    assert!(!save(&setup, &session).is_error);
    assert_eq!(asked(&setup), 2);
}

#[test]
fn after_a_no_it_is_not_enough_to_leave_the_computer_alone() {
    let mut setup = busy(0.3);
    setup.in_use_wait = Duration::from_millis(900);
    setup.restart();
    let session = setup.open();
    touch(&setup);
    setup.user.answer(click(DONT));
    assert!(save(&setup, &session).text.starts_with("DENIED"));
    touch(&setup);
    let error = save(&setup, &session).text;
    assert!(error.starts_with("IN_USE"), "{error}");
    assert!(setup.actions().is_empty());
    let questions = setup.user.questions();
    assert!(questions[0].text.contains("by itself") && !questions[1].text.contains("by itself"), "{}", questions[1].text);
}

#[test]
fn half_an_answer_is_passed_on_and_is_no_yes() {
    let setup = busy(0.3);
    let session = setup.open();
    setup.user.write("only after lunch");
    let error = save(&setup, &session).text;
    assert!(error.starts_with("DENIED") && error.contains("only after lunch"), "{error}");
    assert!(setup.actions().is_empty());
}

#[test]
fn an_open_question_goes_away_when_asking_is_switched_off() {
    let setup = busy(60.0);
    let session = setup.open();
    let reference = setup.find(&session, 1, "Save");
    thread::scope(|scope| {
        let call = scope.spawn(|| setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" })));
        wait_for("the question", || asked(&setup) == 1);
        setup.hub.as_ref().unwrap().ask_first(false);
        assert!(!call.join().unwrap().is_error);
    });
}

#[test]
fn the_log_tells_how_long_ago_the_user_was_there() {
    let setup = busy(60.0);
    let session = setup.open();
    setup.desktop.change(|d| d.person = Instant::now().checked_sub(Duration::from_secs(26)));
    setup.user.answer(click(ALLOW));
    assert!(!save(&setup, &session).is_error);
    let line = setup.log().into_iter().find(|line| line["event"] == "in-use").unwrap();
    assert_eq!(line["last_used_seconds"], 26, "{line}");
    assert!(setup.user.questions()[0].text.contains("26 seconds ago"));
}

#[test]
fn it_does_not_wait_forever() {
    let mut setup = busy(60.0);
    setup.in_use_wait = Duration::from_millis(300);
    setup.restart();
    let session = setup.open();
    setup.user.answer(click(WAIT));
    for _ in 0..2 {
        let started = Instant::now();
        let error = save(&setup, &session).text;
        assert!(error.starts_with("IN_USE") && error.contains("still using the computer"), "{error}");
        assert!((Duration::from_millis(300)..Duration::from_secs(5)).contains(&started.elapsed()));
    }
    assert_eq!((asked(&setup), setup.actions().len()), (1, 0));
}

#[test]
fn a_yes_ends_with_the_work() {
    let setup = busy(60.0);
    let session = setup.open();
    setup.user.answer(click(ALLOW));
    assert!(!save(&setup, &session).is_error);
    setup.done(&session, "desktop_release", json!({}));
    touch(&setup);
    setup.user.answer(Answer::Closed);
    assert!(save(&setup, &session).text.starts_with("IN_USE"));
    assert_eq!(asked(&setup), 2);
}

#[test]
fn a_yes_ends_when_the_session_was_quiet_for_a_while() {
    let setup = Setup::with(json!({ "inUseSeconds": 60, "buttonSeconds": 0.1 }), Vec::new);
    touch(&setup);
    let session = setup.open();
    setup.user.answer(click(ALLOW));
    assert!(!save(&setup, &session).is_error);
    wait_for("the button to go", || setup.user.shown().last() == Some(&State::Done));
    touch(&setup);
    setup.user.answer(Answer::Closed);
    // Finding the button to press holds the screen again, but brings no yes back.
    assert!(save(&setup, &session).text.starts_with("IN_USE"));
}

#[test]
fn the_click_on_an_answer_is_no_use_of_the_computer() {
    // When nobody answers, the user was doing something else.
    for (answer, counts) in [(click("Yes"), false), (Answer::Text("the first".into()), false), (Answer::TimedOut, true)] {
        let setup = busy(60.0);
        let session = setup.open();
        leave(&setup);
        thread::scope(|scope| {
            let call = scope.spawn(|| setup.call(&session, "ask_user", json!({ "question": "Which one?" })));
            wait_for("the question", || asked(&setup) == 1);
            touch(&setup);
            setup.user.answer(answer);
            call.join().unwrap();
        });
        if !counts {
            // The hand is still on the mouse.
            touch(&setup);
            assert!(!save(&setup, &session).is_error);
            assert_eq!(asked(&setup), 1);
            thread::sleep(Duration::from_millis(1100));
            touch(&setup);
        }
        setup.user.answer(Answer::Closed);
        assert!(save(&setup, &session).text.starts_with("IN_USE"));
        assert_eq!(asked(&setup), 2);
    }
}

#[test]
fn what_the_user_did_before_a_question_still_counts_after_it() {
    let setup = busy(60.0);
    let session = setup.open();
    setup.user.answer(click("Yes"));
    setup.done(&session, "ask_user", json!({ "question": "Which one?" }));
    setup.user.answer(Answer::Closed);
    assert!(save(&setup, &session).text.starts_with("IN_USE"));
}

#[test]
fn a_stop_ends_every_wait_at_once() {
    for answer in [None, Some(click(WAIT))] {
        let setup = busy(60.0);
        let session = setup.open();
        let reference = setup.find(&session, 1, "Save");
        let waits = answer.is_some();
        answer.into_iter().for_each(|answer| setup.user.answer(answer));
        thread::scope(|scope| {
            let call = scope.spawn(|| setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" })));
            wait_for("the question", || asked(&setup) == 1 && (!waits || !answers(&setup).is_empty()));
            let pressed = Instant::now();
            setup.user.press_stop();
            assert!(call.join().unwrap().text.contains("pressed Stop"));
            assert!(pressed.elapsed() < Duration::from_secs(2));
        });
        assert!(setup.actions().is_empty());
    }
}

#[test]
fn a_client_that_hangs_up_takes_the_question_away() {
    let setup = busy(60.0);
    let session = setup.open();
    let call = setup.start(&session, "desktop_press", json!({ "combo": "enter", "window_id": 1 }));
    wait_for("the question", || asked(&setup) == 1);
    drop(call);
    // Another question can only be asked once this one is gone.
    wait_for("the end of the call", || setup.log().iter().any(|line| line["tool"] == "desktop_press"));
    setup.user.answer(click("Yes"));
    setup.done(&session, "ask_user", json!({ "question": "Which one?" }));
    assert!(setup.actions().is_empty());
}

#[test]
fn calls_at_the_same_time_need_one_answer() {
    for (answer, passes) in [(click(ALLOW), true), (click(DONT), false), (Answer::Closed, false)] {
        let setup = busy(60.0);
        let session = setup.open();
        let reference = setup.find(&session, 1, "Save");
        let press = || setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" }));
        thread::scope(|scope| {
            let calls = [(); 3].map(|()| scope.spawn(press));
            wait_for("the question", || asked(&setup) == 1);
            thread::sleep(Duration::from_millis(200));
            setup.user.answer(answer);
            for call in calls {
                let done = call.join().unwrap();
                assert_eq!(!done.is_error, passes, "{}", done.text);
            }
        });
        assert_eq!((asked(&setup), setup.actions().len()), (1, if passes { 3 } else { 0 }));
    }
}

/// The user comes back right after the first letter.
fn comes_back(setup: &Setup) {
    leave(setup);
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if *event == Event::Character('a') {
                d.person = Some(Instant::now());
            }
        }));
    });
}

fn letters(setup: &Setup) -> String {
    let events = setup.actions().into_iter();
    events.filter_map(|event| if let Event::Character(letter) = event { Some(letter) } else { None }).collect()
}

#[test]
fn a_user_who_comes_back_is_asked_in_the_middle_of_a_series() {
    let steps = json!([
        { "tool": "desktop_type", "text": "a" },
        { "tool": "desktop_find", "window_id": 1, "name": "Save" },
        { "tool": "desktop_type", "text": "b" },
        { "tool": "desktop_type", "text": "c" },
    ]);
    for (answer, typed, code) in [(click(ALLOW), "abc", ""), (click(DONT), "a", "DENIED"), (Answer::TimedOut, "a", "IN_USE")] {
        let setup = busy(60.0);
        let session = setup.open();
        comes_back(&setup);
        setup.user.answer(answer);
        let done = setup.call(&session, "desktop_batch", json!({ "steps": steps, "keep_going": true }));
        assert_eq!((letters(&setup).as_str(), asked(&setup)), (typed, 1), "{}", done.text);
        assert!(done.text.contains("1 desktop_type: Typed.\n2 desktop_find: "), "{}", done.text);
        if code.is_empty() {
            assert!(!done.is_error, "{}", done.text);
        } else {
            assert!(done.text.contains(&format!("3 desktop_type: {code}: ")) && done.text.ends_with("Not done: 1 more."), "{}", done.text);
        }
    }
}

#[test]
fn a_user_who_comes_back_is_asked_in_the_middle_of_a_recipe() {
    let setup = busy(60.0);
    let session = setup.open();
    leave(&setup);
    let write = |text: &str| json!({ "tool": "desktop_type", "target": { "role": "textfield", "name": "Body" }, "text": text });
    let recipe = json!({ "name": "write", "about": "Writes.", "app": "editor.exe", "steps": [write("a"), write("b")] });
    setup.done(&session, "recipe_save", recipe);
    setup.desktop.change(|d| d.elements[1].1.states.focused = true);
    comes_back(&setup);
    setup.user.answer(click(DONT));
    let done = setup.call(&session, "recipe_run", json!({ "name": "write" }));
    assert!(done.text.contains("2 desktop_type: DENIED"), "{}", done.text);
    assert_eq!((letters(&setup).as_str(), asked(&setup)), ("a", 1));
}

/// The user goes to the browser while being asked.
fn goes_elsewhere(setup: &Setup) {
    setup.desktop.change(|d| {
        for window in &mut d.windows {
            window.focused = window.id == WindowId(2);
        }
    });
}

#[test]
fn what_is_typed_after_that_does_not_go_to_the_window_of_the_user() {
    let setup = busy(60.0);
    let session = setup.open();
    comes_back(&setup);
    let steps = json!([{ "tool": "desktop_type", "text": "a" }, { "tool": "desktop_type", "text": "b" }]);
    thread::scope(|scope| {
        let call = scope.spawn(|| setup.call(&session, "desktop_batch", json!({ "steps": steps })));
        wait_for("the question", || asked(&setup) == 1);
        goes_elsewhere(&setup);
        setup.user.answer(click(ALLOW));
        assert!(!call.join().unwrap().is_error);
    });
    let back = setup.actions().iter().position(|event| *event == Event::FocusWindow(WindowId(1)));
    assert!(back.is_some_and(|back| setup.actions()[back..].contains(&Event::Character('b'))), "{:?}", setup.actions());
}

#[test]
fn keys_that_name_no_window_do_not_go_to_a_window_that_nobody_knows() {
    // The user changed the window while the first step was still going on, so either of them can have done it.
    let setup = busy(60.0);
    let session = setup.open();
    leave(&setup);
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if *event == Event::Character('a') {
                d.person = Some(Instant::now());
                d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2));
            }
        }));
    });
    setup.user.answer(click(ALLOW));
    let steps = json!([{ "tool": "desktop_type", "text": "a" }, { "tool": "desktop_type", "text": "b" }]);
    let done = setup.call(&session, "desktop_batch", json!({ "steps": steps }));
    assert!(done.text.contains("2 desktop_type: STALE_REF") && done.text.contains("may be the user's"), "{}", done.text);
    assert_eq!(letters(&setup), "a");

    // A new session never had a window, and the user was typing in the one in front.
    let setup = busy(60.0);
    let session = setup.open();
    setup.user.answer(click(ALLOW));
    for (tool, args) in [("desktop_type", json!({ "text": "a" })), ("desktop_press", json!({ "combo": "enter" }))] {
        let session = if tool == "desktop_type" { session.clone() } else { setup.open() };
        setup.user.answer(click(ALLOW));
        let error = setup.refused(&session, tool, args);
        assert!(error.starts_with("STALE_REF") && error.contains("pass window_id"), "{error}");
    }
    assert!(setup.actions().is_empty());
}

#[test]
fn it_can_be_turned_off_in_the_settings() {
    let setup = busy(0.0);
    assert!(!save(&setup, &setup.open()).is_error);
    assert_eq!(setup.hub.as_ref().unwrap().asks_first(), None);
    assert_eq!(asked(&setup), 0);
}

#[test]
fn it_can_be_switched_at_once_and_that_is_remembered() {
    let mut setup = busy(60.0);
    let session = setup.open();
    let hub = setup.hub.clone().unwrap();
    assert_eq!(hub.asks_first(), Some(true));
    setup.user.answer(click(WAIT));
    let reference = setup.find(&session, 1, "Save");
    thread::scope(|scope| {
        let call = scope.spawn(|| setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" })));
        wait_for("the answer", || !answers(&setup).is_empty());
        hub.ask_first(false);
        assert!(!call.join().unwrap().is_error, "a call that waits goes on");
    });
    drop(hub);
    setup.restart();
    assert_eq!(setup.hub.as_ref().unwrap().asks_first(), Some(false));
    assert!(!save(&setup, &setup.open()).is_error);
    setup.hub.as_ref().unwrap().ask_first(true);
    setup.restart();
    assert_eq!(setup.hub.as_ref().unwrap().asks_first(), Some(true));
    assert_eq!(asked(&setup), 1);
}

#[test]
fn each_session_is_asked_for_and_none_holds_up_the_others() {
    let setup = busy(60.0);
    let (allowed, waiting, third) = (setup.open(), setup.open(), setup.open());
    setup.user.answer(click(ALLOW));
    assert!(!save(&setup, &allowed).is_error);
    setup.user.answer(click(WAIT));
    thread::scope(|scope| {
        let first = scope.spawn(|| save(&setup, &waiting));
        wait_for("the wish to wait", || answers(&setup).len() == 2);
        assert!(!save(&setup, &allowed).is_error);
        // Two questions at once: the second one comes up when the first one is over.
        let other = scope.spawn(|| setup.call(&third, "ask_user", json!({ "question": "Which one?" })));
        wait_for("the question of the assistant", || asked(&setup) == 3);
        let second = scope.spawn(|| save(&setup, &third));
        thread::sleep(Duration::from_millis(100));
        assert_eq!(asked(&setup), 3);
        assert!(!save(&setup, &allowed).is_error);
        touch(&setup);
        setup.user.answer(Answer::TimedOut);
        assert!(other.join().unwrap().text.contains("No answer"));
        wait_for("the question for the third session", || asked(&setup) == 4);
        setup.user.answer(click(DONT));
        assert!(second.join().unwrap().text.starts_with("DENIED"));
        assert!(!first.is_finished());
        leave(&setup);
        assert!(!first.join().unwrap().is_error);
    });
}

#[test]
fn a_user_who_takes_the_mouse_is_asked_before_the_next_step() {
    let setup = busy(60.0);
    let session = setup.open();
    leave(&setup);
    // Too soon after our own move for the system to tell them apart.
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Move(_)) {
                d.pointer = Point { x: 900, y: 900 };
            }
        }));
    });
    let error = setup.refused(&session, "desktop_click", json!({ "x": 50, "y": 20 }));
    assert!(error.starts_with("FAILED") && error.contains("is using it") && error.contains("looks first"), "{error}");
    assert!(!error.contains("try again"), "{error}");
    setup.desktop.change(|d| d.reaction = None);
    setup.user.answer(Answer::Closed);
    assert!(save(&setup, &session).text.starts_with("IN_USE"));
    assert_eq!(asked(&setup), 1);
}

#[test]
fn safe_mode_asks_for_the_screen_first_and_then_for_the_step() {
    let setup = Setup::with(json!({ "inUseSeconds": 60, "mode": "safe" }), Vec::new);
    touch(&setup);
    let session = setup.open();
    let reference = setup.find(&session, 1, "Delete");
    setup.user.answer(click(ALLOW));
    setup.user.answer(click("Don't allow"));
    assert!(setup.refused(&session, "desktop_click", json!({ "ref_id": reference })).starts_with("DENIED"));
    let questions = setup.user.questions();
    assert_eq!(questions.len(), 2);
    assert!(questions[0].text.contains("the screen") && questions[1].text.contains("delete something"));
    assert!(setup.actions().is_empty());
}

#[test]
fn waiting_for_the_user_does_not_count_as_waiting_in_a_series() {
    let setup = busy(0.3);
    let session = setup.open();
    comes_back(&setup);
    setup.user.answer(click(WAIT));
    setup.desktop.change(|d| d.windows.push(window(9, "other.exe", "Other", zerzura_core::fake::rect(0, 400, 10, 10))));
    let steps = json!([
        { "tool": "desktop_type", "text": "a" },
        { "tool": "desktop_type", "text": "b" },
        { "tool": "desktop_wait", "text": NEVER, "timeout_ms": 500 },
    ]);
    let done = setup.call(&session, "desktop_batch", json!({ "steps": steps }));
    assert_eq!(letters(&setup), "ab", "{}", done.text);
    assert!(done.text.contains("3 desktop_wait: "), "{}", done.text);
}

/// The user goes to another window, types there and leaves, all while no step is going on.
fn visits_another_window(setup: &Setup) {
    goes_elsewhere(setup);
    touch(setup);
    thread::sleep(Duration::from_millis(150));
}

#[test]
fn a_key_does_not_go_to_the_window_that_the_user_left_a_while_ago() {
    // So short that the user counts as gone right after that, and nobody is asked.
    let setup = busy(0.1);
    let session = setup.open();
    leave(&setup);
    setup.done(&session, "desktop_type", json!({ "text": "a" }));
    visits_another_window(&setup);
    setup.desktop.change(|d| d.events.clear());
    setup.done(&session, "desktop_press", json!({ "combo": "enter" }));
    assert_eq!(asked(&setup), 0);
    assert_eq!(setup.actions()[0], Event::FocusWindow(WindowId(1)), "back to the window of the session first");
}

#[test]
fn a_place_that_the_user_may_have_changed_is_not_clicked() {
    let setup = busy(0.1);
    let session = setup.open();
    leave(&setup);
    setup.done(&session, "desktop_type", json!({ "text": "a" }));
    visits_another_window(&setup);
    setup.desktop.change(|d| {
        d.events.clear();
        d.windows.iter_mut().filter(|window| window.id == WindowId(1)).for_each(|window| window.bounds.left += 5000);
        d.windows.iter_mut().filter(|window| window.id == WindowId(1)).for_each(|window| window.bounds.right += 5000);
    });
    let at = setup.desktop.change(|d| d.windows.iter().find(|window| window.id == WindowId(2)).unwrap().bounds.center());
    for (tool, args) in [
        ("desktop_click", json!({ "x": at.x, "y": at.y })),
        ("desktop_scroll", json!({ "x": at.x, "y": at.y, "down": 1 })),
        ("desktop_hover", json!({ "x": at.x, "y": at.y })),
    ] {
        visits_another_window(&setup);
        let error = setup.refused(&session, tool, args);
        assert!(error.starts_with("STALE_REF") && error.contains("since you last looked"), "{tool}: {error}");
    }
    let pressed = |event: &Event| matches!(event, Event::Mouse(..) | Event::Wheel(..));
    assert!(!setup.actions().iter().any(pressed), "{:?}", setup.actions());
}

#[test]
fn the_window_that_the_user_went_to_during_a_step_does_not_become_the_one_of_the_session() {
    let setup = busy(60.0);
    let session = setup.open();
    leave(&setup);
    setup.done(&session, "desktop_type", json!({ "text": "x" }));
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if *event == Event::Character('a') {
                d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(2));
            }
        }));
    });
    let error = setup.refused(&session, "desktop_type", json!({ "text": "abc" }));
    assert!(error.contains("Another window came to the front"), "{error}");
    setup.desktop.change(|d| {
        d.reaction = None;
        d.events.clear();
    });
    setup.user.answer(click(ALLOW));
    setup.done(&session, "desktop_press", json!({ "combo": "enter" }));
    assert_eq!(asked(&setup), 1, "whoever changed the window is asked, although Windows did not tell of anybody");
    assert_eq!(setup.actions()[0], Event::FocusWindow(WindowId(1)));
}
