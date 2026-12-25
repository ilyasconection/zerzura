//! A newer version is offered on the screen, and only a click there installs it.

mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use common::{Setup, wait_for};
use serde_json::json;
use zerzura_core::presence::{Answer, Question};
use zerzura_core::update::{Installer, Updates, fingerprint};
use zerzura_core::{Cancel, Error, ErrorKind, Result};

fn fingerprint_of_new() -> String {
    fingerprint(&b"new"[..]).unwrap()
}

#[derive(Default)]
struct Started {
    all: Mutex<Vec<(PathBuf, String)>>,
    fails: bool,
}

struct Starts(Arc<Started>);

impl Installer for Starts {
    fn start(&self, program: &Path, sha256: &str) -> Result<()> {
        self.0.all.lock().unwrap().push((program.into(), sha256.into()));
        if self.0.fails { Err(Error::new(ErrorKind::Failed, "No room.")) } else { Ok(()) }
    }
}

struct Source {
    setup: Setup,
    folder: PathBuf,
    started: Arc<Started>,
}

impl Source {
    fn new(fails: bool) -> Self {
        let setup = Setup::new();
        let folder = setup.dir.join("source");
        fs::create_dir(&folder).unwrap();
        let started = Arc::new(Started { fails, ..Started::default() });
        let updates = Updates::new(folder.clone(), "3.0.0", Box::new(Starts(started.clone())));
        assert!(setup.hub.as_ref().unwrap().updates.set(updates).is_ok());
        Self { setup, folder, started }
    }
    fn publish(&self, version: &str, program: &str) {
        fs::write(self.folder.join("zerzura.exe"), program).unwrap();
        // Some editors put a mark in front.
        fs::write(self.folder.join("zerzura.json"), format!("\u{feff}{}", json!({ "version": version, "sha256": fingerprint_of_new() })))
            .unwrap();
    }
    fn look(&self) {
        let hub = self.setup.hub.as_ref().unwrap();
        hub.updates.get().unwrap().look(hub);
    }
    fn offers(&self) -> Vec<Question> {
        self.setup.user.questions()
    }
    fn started(&self) -> usize {
        self.started.all.lock().unwrap().len()
    }
    fn logged(&self, event: &str) -> usize {
        self.setup.log().iter().filter(|entry| entry["event"] == event).count()
    }
}

fn click(name: &str) -> Answer {
    Answer::Choice { choice: name.into(), text: None }
}

#[test]
fn a_new_version_is_offered_once_and_installed_after_a_click() {
    let source = Source::new(false);
    source.look();
    assert!(source.offers().is_empty(), "nothing was published");

    source.publish("3.1.0", "new");
    source.setup.user.answer(click("Later"));
    // Whenever an assistant connects.
    source.setup.open();
    wait_for("the answer to be logged", || source.logged("update-offered") == 1);
    let offer = source.offers().remove(0);
    assert!(offer.text.contains("3.1.0"), "{}", offer.text);
    assert_eq!((offer.choices, offer.allow_text), (vec!["Install".to_owned(), "Later".to_owned()], false));
    source.setup.open();
    source.look();
    assert_eq!((source.offers().len(), source.started()), (1, 0), "not again");

    source.publish("3.2.0", "new");
    source.setup.user.answer(click("Install"));
    source.look();
    assert_eq!(*source.started.all.lock().unwrap(), [(source.folder.join("zerzura.exe"), fingerprint_of_new())]);
}

#[test]
fn the_click_on_install_is_no_use_of_the_computer() {
    let touched = |source: &Source, ago: Duration| source.setup.desktop.change(|d| d.person = Instant::now().checked_sub(ago));
    let mut source = Source::new(false);
    touched(&source, Duration::from_secs(3600));
    source.publish("3.1.0", "new");
    source.setup.user.answer(click("Install"));
    source.look();
    touched(&source, Duration::ZERO);
    source.setup.restart();
    let session = source.setup.open();
    let save = |source: &Source| {
        let reference = source.setup.find(&session, 1, "Save");
        source.setup.call(&session, "desktop_act", json!({ "ref_id": reference, "action": "focus" }))
    };
    assert!(!save(&source).is_error);
    assert_eq!(source.offers().len(), 1, "nobody was asked");
    std::thread::sleep(Duration::from_millis(1100));
    touched(&source, Duration::ZERO);
    source.setup.user.answer(click("Don't"));
    assert!(save(&source).is_error, "what comes later counts");
}

#[test]
fn only_a_click_on_install_counts() {
    for answer in [Answer::Closed, Answer::Text("Install".into()), click("Later"), click("install")] {
        let source = Source::new(false);
        source.publish("3.1.0", "new");
        source.setup.user.answer(answer.clone());
        source.look();
        source.look();
        assert_eq!((source.offers().len(), source.started()), (1, 0), "{answer:?}");
    }
}

#[test]
fn an_offer_that_nobody_saw_comes_back() {
    let source = Source::new(false);
    source.publish("3.1.0", "new");
    source.setup.user.answer(Answer::TimedOut);
    source.look();
    source.setup.user.answer(click("Later"));
    source.look();
    source.look();
    assert_eq!((source.offers().len(), source.started()), (2, 0));
}

#[test]
fn what_is_older_damaged_or_incomplete_is_not_offered() {
    let source = Source::new(false);
    for version in ["3.0.0", "2.9.9", "3.1", "4.0.0-dev", ""] {
        source.publish(version, "new");
        source.look();
    }
    fs::write(source.folder.join("zerzura.json"), "{\"version\":").unwrap();
    source.look();
    source.publish("3.1.0", "ne");
    source.look();
    fs::remove_file(source.folder.join("zerzura.exe")).unwrap();
    source.look();
    assert!(source.offers().is_empty());
    assert_eq!(source.logged("update-incomplete"), 1, "said once, not every time");

    source.publish("3.1.0", "new");
    source.setup.user.answer(Answer::Closed);
    source.look();
    assert_eq!(source.offers().len(), 1, "now all of it is there");
}

#[test]
fn it_is_offered_again_when_it_could_not_be_asked_or_installed() {
    let source = Source::new(true);
    source.publish("3.1.0", "new");
    let hub = source.setup.hub.clone().unwrap();
    let question =
        Question { text: "Blue?".into(), choices: Vec::new(), allow_text: true, read_aloud: false, timeout: Duration::from_secs(20) };
    let asking = std::thread::spawn(move || hub.ask(&question, &Cancel::new()));
    wait_for("the other question", || source.offers().len() == 1);
    source.look();
    assert_eq!(source.offers().len(), 1, "one question at a time");
    source.setup.user.answer(Answer::Closed);
    asking.join().unwrap().unwrap();

    for times in 1..3 {
        source.setup.user.answer(click("Install"));
        source.look();
        assert_eq!((source.started(), source.logged("update-failed")), (times, times));
    }
}

#[test]
fn the_question_goes_away_when_the_server_ends() {
    let source = Source::new(false);
    source.publish("3.1.0", "new");
    let hub = source.setup.hub.clone().unwrap();
    let looking = std::thread::spawn({
        let hub = hub.clone();
        move || hub.updates.get().unwrap().look(&hub)
    });
    wait_for("the offer", || source.offers().len() == 1);
    hub.cancel_all();
    looking.join().unwrap();
    assert_eq!((source.started(), source.logged("update-offered")), (0, 0));
}
