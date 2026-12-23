//! Programs start with administrator rights only when the user allowed that, and the server uses them for nothing else.

mod common;

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use common::Setup;
use serde_json::{Value, json};
use zerzura_core::Result;
use zerzura_core::admin::{self, Given};
use zerzura_core::fake::{Desktop, Event, element, rect, window};
use zerzura_core::platform::{Launch, Press, Role};
use zerzura_core::update::fingerprint;

fn new_window(desktop: &mut Desktop) {
    desktop.windows.push(window(10 + desktop.windows.len() as u64, "calc.exe", "Calc", rect(1000, 0, 200, 200)));
}

fn setup() -> Setup {
    let setup = Setup::new();
    setup.desktop.change(|d| {
        d.reaction = Some(Box::new(|d, event| {
            if matches!(event, Event::Launch(_)) {
                new_window(d);
            }
        }));
    });
    setup
}

fn sealed(setup: &Setup) -> PathBuf {
    setup.dir.join("closed/sealed-recipes.json")
}

/// As if the user had allowed it.
fn give(setup: &Setup, starter: impl Fn(&Launch) -> Result<Option<u32>> + Send + Sync + 'static) {
    let sealed_recipes = sealed(setup);
    fs::create_dir_all(sealed_recipes.parent().unwrap()).unwrap();
    assert!(setup.hub.as_ref().unwrap().given.set(Given { starter: Box::new(starter), sealed_recipes }).is_ok());
}

fn started_as_always(setup: &Setup) -> usize {
    setup.actions().iter().filter(|event| matches!(event, Event::Launch(_))).count()
}

fn seal_of(name: &str, text: &str) -> String {
    fingerprint(format!("{name}\n{text}").as_bytes()).unwrap()
}

#[test]
fn without_the_permission_nothing_starts_as_administrator() {
    let setup = setup();
    let session = setup.open();
    let text = setup.refused(&session, "desktop_launch", json!({ "app": "calc", "admin": true }));
    assert!(text.starts_with("DENIED") && text.contains("Nothing was started") && text.contains("zerzura admin on"), "{text}");
    assert!(started_as_always(&setup) == 0);
    setup.done(&session, "desktop_launch", json!({ "app": "calc", "admin": false }));
    assert_eq!(started_as_always(&setup), 1);
}

/// Every program of the user can change the file of a recipe, and has no key to the server.
#[test]
fn no_recipe_starts_anything_as_administrator() {
    let setup = setup();
    let started: Arc<Mutex<usize>> = Arc::default();
    let count = started.clone();
    let starter = move |_: &Launch| {
        *count.lock().unwrap() += 1;
        Ok(None)
    };
    give(&setup, starter);
    let session = setup.open();
    let start = json!({ "tool": "desktop_launch", "app": "calc" });
    let recipe =
        |step: &Value, inputs: Value| json!({ "name": "sums", "about": "Opens it", "app": "calc", "steps": [step], "inputs": inputs });
    let with = |key: &str, value: Value| {
        let mut step = start.clone();
        step[key] = value;
        step
    };
    let raised = [
        with("admin", true.into()),
        with("admin", "{how}".into()),
        with("then", json!({ "admin": true })),
        with("args", json!([{ "admin": 1 }])),
    ];
    for step in &raised {
        let inputs = if step["admin"].is_string() { json!({ "how": "true" }) } else { json!({}) };
        let text = setup.refused(&session, "recipe_save", recipe(step, inputs));
        assert!(
            text.contains("Step 1: A recipe starts nothing with administrator rights") && text.ends_with("Nothing was saved."),
            "{text}"
        );
    }

    setup.done(&session, "recipe_save", recipe(&start, json!({})));
    let file = setup.dir.join("recipes/sums.json");
    let as_saved = fs::read_to_string(&file).unwrap();
    let kept: Value = serde_json::from_str(&as_saved).unwrap();
    // Even if this server had saved it.
    let seals = fs::read_to_string(sealed(&setup)).unwrap();
    for step in &raised {
        let mut changed = kept.clone();
        changed["steps"] = json!([start, step]);
        let changed = changed.to_string();
        fs::write(&file, &changed).unwrap();
        fs::write(sealed(&setup), json!({ "sums": seal_of("sums", &changed) }).to_string()).unwrap();
        let text = setup.refused(&session, "recipe_run", json!({ "name": "sums" }));
        assert!(text.contains("Step 2: A recipe starts nothing with administrator rights"), "{text}");
    }
    assert_eq!((*started.lock().unwrap(), started_as_always(&setup)), (0, 0), "not even the first step was done");

    fs::write(&file, as_saved).unwrap();
    fs::write(sealed(&setup), seals).unwrap();
    setup.done(&session, "recipe_run", json!({ "name": "sums" }));
    assert_eq!((*started.lock().unwrap(), started_as_always(&setup)), (0, 1));
}

#[test]
fn only_what_asks_for_it_gets_the_rights() {
    admin::switch_rights_with(|_| {});
    let setup = setup();
    let started: Arc<Mutex<Vec<(Launch, bool)>>> = Arc::default();
    let (seen, desktop) = (started.clone(), setup.desktop.clone());
    let starter = move |launch: &Launch| {
        seen.lock().unwrap().push((launch.clone(), admin::is_usual()));
        desktop.change(new_window);
        Ok(None)
    };
    give(&setup, starter);
    let session = setup.open();
    setup.done(&session, "desktop_launch", json!({ "app": "calc" }));
    assert_eq!((started_as_always(&setup), started.lock().unwrap().len()), (1, 0));

    let steps = json!([{ "tool": "desktop_launch", "app": "regedit", "args": ["/s", "a.reg"], "cwd": "/work", "admin": true }]);
    setup.done(&session, "desktop_batch", json!({ "steps": steps }));
    let log = setup.log();
    let noted: Vec<_> = log.iter().filter(|entry| entry["event"] == "started-as-administrator").map(|entry| &entry["app"]).collect();
    assert_eq!(noted, ["regedit"], "the user can see what had these rights, but not with what");
    let started = started.lock().unwrap();
    assert_eq!((started_as_always(&setup), started.len()), (1, 1));
    let (launch, was_usual) = &started[0];
    assert_eq!((launch.app.as_str(), launch.args.join(" "), launch.cwd.clone()), ("regedit", "/s a.reg".into(), Some("/work".into())));
    assert!(was_usual, "tools have the usual rights until they take others");

    drop(started);
    let zerzura = std::env::current_exe().unwrap();
    let text = setup.refused(&session, "desktop_launch", json!({ "app": zerzura, "admin": true }));
    assert!(text.contains("Zerzura itself"), "{text}");
}

/// The window of an administrator, which this server can reach like all others.
fn with_registry() -> Setup {
    let setup = Setup::new();
    setup.desktop.change(|d| d.windows.push(window(3, "regedit.exe", "Registry Editor", rect(500, 400, 400, 300))));
    setup.add(3, element(30, Role::Button, "Export", rect(510, 410, 80, 20)));
    setup.add(3, element(31, Role::Button, "Delete", rect(610, 410, 80, 20)));
    setup
}

fn save(setup: &Setup, session: &str, name: &str, buttons: &[&str]) {
    let steps: Vec<_> = buttons.iter().map(|button| json!({ "tool": "desktop_click", "target": { "name": button } })).collect();
    let recipe = json!({ "name": name, "about": "Clicks there", "app": "regedit.exe", "steps": steps, "replace": true });
    setup.done(session, "recipe_save", recipe);
}

fn file(setup: &Setup, name: &str) -> PathBuf {
    setup.dir.join(format!("recipes/{name}.json"))
}

/// Which of the buttons were clicked, one after the other.
fn clicked(setup: &Setup) -> Vec<&'static str> {
    let clicks = setup.desktop.events();
    let mut at = 0;
    let mut found = Vec::new();
    for event in clicks {
        match event {
            Event::Move(to) => at = to.x,
            Event::Mouse(_, Press::Down) => found.push(if at < 600 { "Export" } else { "Delete" }),
            _ => {}
        }
    }
    found
}

fn is_not_run(setup: &Setup, session: &str, name: &str) {
    let before = setup.desktop.events().len();
    let text = setup.refused(session, "recipe_run", json!({ "name": name }));
    let says = ["DENIED", "No step was done", "recipe_list", "recipe_save", "directly"];
    assert!(says.iter().all(|word| text.contains(word)), "{text}");
    assert_eq!(setup.desktop.events().len(), before, "not even the pointer was moved");
}

#[test]
fn only_what_this_server_saved_itself_is_run() {
    let mut setup = with_registry();
    give(&setup, |_| Ok(None));
    let session = setup.open();
    let run = |setup: &Setup, session: &str, name: &str| drop(setup.done(session, "recipe_run", json!({ "name": name })));
    save(&setup, &session, "export", &["Export"]);
    run(&setup, &session, "export");
    assert_eq!(clicked(&setup), ["Export"], "also in the window of an administrator");
    let first = fs::read_to_string(file(&setup, "export")).unwrap();

    for changed in [first.replace("Export", "Delete"), format!("{first} ")] {
        fs::write(file(&setup, "export"), &changed).unwrap();
        is_not_run(&setup, &session, "export");
    }
    let steps = setup.done(&session, "recipe_list", json!({ "name": "export" })).text;
    assert!(steps.contains("Export"), "it can still be read: {steps}");
    is_not_run(&setup, &session, "export");

    save(&setup, &session, "delete", &["Delete"]);
    let other = fs::read_to_string(file(&setup, "delete")).unwrap();
    for name in ["export", "new"] {
        fs::write(file(&setup, name), &other).unwrap();
        is_not_run(&setup, &session, name);
    }
    fs::write(file(&setup, "export"), &first).unwrap();
    run(&setup, &session, "export");
    run(&setup, &session, "delete");

    save(&setup, &session, "export", &["Export", "Export"]);
    let second = fs::read_to_string(file(&setup, "export")).unwrap();
    fs::write(file(&setup, "export"), &first).unwrap();
    is_not_run(&setup, &session, "export");
    fs::write(file(&setup, "export"), &second).unwrap();
    setup.restart();
    give(&setup, |_| Ok(None));
    let session = setup.open();
    run(&setup, &session, "export");
    assert_eq!(clicked(&setup), ["Export", "Export", "Delete", "Export", "Export"]);

    for broken in [Some("{\"export\": "), Some("[]"), None] {
        match broken {
            Some(text) => fs::write(sealed(&setup), text).unwrap(),
            None => fs::remove_file(sealed(&setup)).unwrap(),
        }
        is_not_run(&setup, &session, "export");
        is_not_run(&setup, &session, "delete");
        save(&setup, &session, "export", &["Export"]);
        run(&setup, &session, "export");
        is_not_run(&setup, &session, "delete");
    }

    fs::remove_dir_all(sealed(&setup).parent().unwrap()).unwrap();
    let recipe = json!({ "name": "late", "about": "a", "app": "regedit.exe", "steps": [{ "tool": "desktop_click", "target": { "name": "Export" } }] });
    let text = setup.refused(&session, "recipe_save", recipe);
    assert!(text.contains("The recipe was saved, but") && text.contains("cannot be run"), "{text}");
    is_not_run(&setup, &session, "late");
}

#[test]
fn a_recipe_from_before_the_permission_waits_for_somebody_to_look_at_it() {
    let mut setup = with_registry();
    let session = setup.open();
    save(&setup, &session, "export", &["Export"]);
    let changed = fs::read_to_string(file(&setup, "export")).unwrap().replace("Export", "Delete");
    fs::write(file(&setup, "export"), changed).unwrap();
    setup.done(&session, "recipe_run", json!({ "name": "export" }));
    assert_eq!(clicked(&setup), ["Delete"], "without the permission, all is as always");
    assert!(!sealed(&setup).exists());

    setup.restart();
    give(&setup, |_| Ok(None));
    let session = setup.open();
    for args in [json!({}), json!({ "name": "export" })] {
        setup.done(&session, "recipe_list", args);
        is_not_run(&setup, &session, "export");
    }
    assert!(!sealed(&setup).exists(), "nothing else than saving it counts");
}

#[test]
fn a_recipe_that_is_changed_while_it_runs_goes_on_as_it_was() {
    let setup = with_registry();
    give(&setup, |_| Ok(None));
    let session = setup.open();
    save(&setup, &session, "export", &["Export", "Export"]);
    let file = file(&setup, "export");
    let changed = fs::read_to_string(&file).unwrap().replace("Export", "Delete");
    setup.desktop.change(|d| d.reaction = Some(Box::new(move |_, _| fs::write(&file, &changed).unwrap())));
    setup.done(&session, "recipe_run", json!({ "name": "export" }));
    assert_eq!(clicked(&setup), ["Export", "Export"]);
    is_not_run(&setup, &session, "export");
}
