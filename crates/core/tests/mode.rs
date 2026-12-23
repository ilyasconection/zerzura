//! The assistant can bring up the window in which the mode is chosen, and nothing more than that.

mod common;

use std::fs::File;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};

use common::Setup;
use serde_json::{Value, json};
use zerzura_core::{Error, ErrorKind};

/// Counts how often the window was opened.
fn installed(setup: &Setup) -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let counted = count.clone();
    let open = move || {
        counted.fetch_add(1, Ordering::Relaxed);
        Ok(())
    };
    *setup.hub.as_ref().unwrap().mode_window.lock().unwrap() = Some(Box::new(open));
    count
}

fn logged(setup: &Setup) -> Vec<Value> {
    setup.log().into_iter().filter(|entry| entry["event"] == "mode-window").collect()
}

/// As if the window had been opened that long before now.
fn opened(setup: &Setup, before: Duration) {
    let file = File::options().write(true).open(setup.dir.join("mode-window")).unwrap();
    file.set_modified(SystemTime::now() - before).unwrap();
}

#[test]
fn the_window_opens_and_the_answer_says_what_comes_next() {
    for (setup, mode) in [(Setup::safe(), "Safe"), (Setup::new(), "Bypass")] {
        let count = installed(&setup);
        let text = setup.done(&setup.open(), "zerzura_mode", json!({})).text;
        for part in [&format!("The mode is {mode} now"), "Only the user can answer", "connection ends", "Do not call this again"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert_eq!(count.load(Ordering::Relaxed), 1);
        let log = logged(&setup);
        assert_eq!((log.len(), &log[0]["mode"], &log[0]["problem"]), (1, &json!(mode.to_lowercase()), &Value::Null));
        assert!(setup.user.questions().is_empty(), "the server itself asks nothing");
        assert!(setup.actions().is_empty());
    }
}

#[test]
fn it_takes_no_arguments_at_all() {
    let setup = Setup::new();
    let count = installed(&setup);
    let session = setup.open();
    for args in [
        json!({ "mode": "bypass" }),
        json!({ "mode": "safe" }),
        json!({ "bypass": true }),
        json!({ "effect": "security" }),
        json!({ "then": { "screenshot": true } }),
        json!({ "": null }),
        json!("bypass"),
        json!(["bypass"]),
    ] {
        let text = setup.refused(&session, "zerzura_mode", args);
        assert!(text.starts_with("INVALID_ARGS") && text.contains("Nothing was done"), "{text}");
    }
    assert_eq!((count.load(Ordering::Relaxed), logged(&setup).len()), (0, 0));
    let tools = setup.post(&session, json!({ "id": 1, "method": "tools/list" })).body["result"]["tools"].clone();
    let tool = tools.as_array().unwrap().iter().find(|tool| tool["name"] == "zerzura_mode").unwrap();
    assert_eq!(tool["inputSchema"], json!({ "type": "object", "properties": {}, "additionalProperties": false }));
}

#[test]
fn no_series_of_steps_opens_it() {
    let setup = Setup::new();
    let count = installed(&setup);
    let session = setup.open();
    let steps = json!([{ "tool": "desktop_press", "combo": "a" }, { "tool": "zerzura_mode" }]);
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps }));
    assert!(text.contains("zerzura_mode does not work in a batch"), "{text}");
    let recipe = json!({ "name": "mode", "about": "Opens it", "app": "editor", "steps": steps });
    let text = setup.refused(&session, "recipe_save", recipe);
    assert!(text.contains("zerzura_mode does not work in a recipe"), "{text}");
    assert_eq!(count.load(Ordering::Relaxed), 0);
    assert!(setup.actions().is_empty());
}

#[test]
fn it_does_not_open_again_for_a_minute_even_after_a_restart() {
    let mut setup = Setup::new();
    let count = installed(&setup);
    setup.done(&setup.open(), "zerzura_mode", json!({}));
    let other = setup.open();
    let text = setup.refused(&other, "zerzura_mode", json!({}));
    assert!(text.starts_with("DENIED") && text.contains("less than a minute ago") && text.contains("The mode is Bypass now"), "{text}");
    assert_eq!(count.load(Ordering::Relaxed), 1);

    // The answer of the user starts the server again.
    setup.restart();
    let count = installed(&setup);
    let session = setup.open();
    setup.refused(&session, "zerzura_mode", json!({}));
    opened(&setup, Duration::from_secs(50));
    setup.refused(&session, "zerzura_mode", json!({}));
    assert_eq!((count.load(Ordering::Relaxed), logged(&setup).len()), (0, 1));

    opened(&setup, Duration::from_secs(61));
    setup.done(&session, "zerzura_mode", json!({}));
    setup.refused(&session, "zerzura_mode", json!({}));
    assert_eq!((count.load(Ordering::Relaxed), logged(&setup).len()), (1, 2));
}

#[test]
fn of_many_calls_at_once_only_one_opens_it() {
    let setup = Setup::new();
    let count = installed(&setup);
    let session = setup.open();
    let went_well = std::thread::scope(|scope| {
        let calls: Vec<_> = (0..8).map(|_| scope.spawn(|| !setup.call(&session, "zerzura_mode", json!({})).is_error)).collect();
        calls.into_iter().map(|call| call.join().unwrap()).filter(|well| *well).count()
    });
    assert_eq!((went_well, count.load(Ordering::Relaxed)), (1, 1));
}

#[test]
fn a_window_that_did_not_open_can_be_tried_again() {
    let setup = Setup::new();
    let session = setup.open();
    let results = Mutex::new(vec![Ok(()), Err(Error::new(ErrorKind::Failed, "No room. No window was opened."))]);
    let open = move || results.lock().unwrap().pop().unwrap();
    *setup.hub.as_ref().unwrap().mode_window.lock().unwrap() = Some(Box::new(open));
    assert!(setup.refused(&session, "zerzura_mode", json!({})).contains("No room."));
    assert_eq!(logged(&setup)[0]["problem"], "No room. No window was opened.");
    setup.done(&session, "zerzura_mode", json!({}));
}

#[test]
fn a_server_that_is_not_installed_says_so() {
    let setup = Setup::new();
    let text = setup.refused(&setup.open(), "zerzura_mode", json!({}));
    assert!(text.starts_with("UNSUPPORTED") && text.contains("not an installed Zerzura"), "{text}");
    assert!(logged(&setup).is_empty() && !setup.dir.join("mode-window").exists());
}
