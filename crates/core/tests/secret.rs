//! Filling in secrets: only where the owner allowed it, and never into an answer.

mod common;

use std::fs;
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use common::{Setup, wait_for};
use serde_json::{Value, json};
use zerzura_core::fake::{Desktop, Event, element, file_id, rect, window};
use zerzura_core::platform::{Element, ElementAction, ElementId, Role, UserFolder, Window, WindowId};
use zerzura_core::presence::Answer;
use zerzura_core::{Error, ErrorKind, secrets};

const VALUE: &str = "Tr0ub4dor&3 x";
const ALLOW: &str = "Allow";
const PAGE: ElementId = ElementId(20);
const FIELD: ElementId = ElementId(21);
const SITE: &str = "https://login.example.com/start?next=1#top";

/// A page with a password field in the browser, and secrets the owner gave to Zerzura from a folder.
struct Home {
    setup: Setup,
    folder: PathBuf,
    session: String,
}

impl Drop for Home {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
        let _ = fs::remove_dir_all(self.videos());
    }
}

fn allow() -> Answer {
    Answer::Choice { choice: ALLOW.into(), text: None }
}

impl Home {
    fn new(settings: Value) -> Self {
        let setup = Setup::with(settings, Vec::new);
        let name = setup.dir.file_name().unwrap().to_string_lossy().replace("test", "secrets");
        let folder = setup.dir.with_file_name(name);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join("Bank.env"), format!("username=me@example.com\npassword='{VALUE}'\npin=12345678\n")).unwrap();
        fs::write(folder.join("shop.env"), "password=another one\n").unwrap();
        let mut home = Self { setup, folder, session: String::new() };
        home.keep();
        fs::create_dir_all(home.videos()).unwrap();
        home.change(|d| {
            d.user_folders = vec![(UserFolder::Videos, home.videos())];
            d.started_with = Some(Vec::new());
        });
        home.page(SITE);
        let mut field = element(FIELD.0, Role::TextField, "Password", rect(520, 100, 200, 20));
        (field.states.password, field.native_id) = (true, "pass".into());
        home.setup.add(2, field);
        home.setup.add(2, element(22, Role::TextField, "User", rect(520, 70, 200, 20)));
        home
    }

    fn videos(&self) -> PathBuf {
        self.folder.with_extension("videos")
    }

    /// The owner gives what is in the folder to Zerzura, which starts anew after that.
    fn keep(&mut self) {
        let found = secrets::find(&self.folder, &file_id).unwrap();
        found.keep(&self.setup.dir.join("config.json"), &*self.setup.desktop).unwrap();
        self.restart();
    }

    fn restart(&mut self) {
        self.setup.restart();
        self.session = self.setup.open();
    }

    fn change<T>(&self, change: impl FnOnce(&mut Desktop) -> T) -> T {
        self.setup.desktop.change(change)
    }

    /// The page in the browser has this address from now on.
    fn page(&self, address: &str) {
        self.change(|d| {
            d.elements.retain(|(_, e)| e.id != PAGE);
            let mut page = element(PAGE.0, Role::Document, "Sign in", rect(500, 60, 400, 240));
            page.value = address.into();
            d.elements.insert(0, (WindowId(2), page));
        });
    }

    fn args(&self, field: &str, into: &str) -> Value {
        json!({ "name": "bank", "field": field, "ref_id": self.setup.find(&self.session, 2, into) })
    }

    fn fill(&self) -> common::Called {
        self.setup.call(&self.session, "fill_secret", self.args("password", "Password"))
    }

    /// The error, after making sure that nothing got into any field.
    fn refused(&self, args: Value) -> String {
        let error = self.setup.refused(&self.session, "fill_secret", args);
        assert!(error.contains("Nothing was filled in"), "{error}");
        self.is_untouched();
        error
    }

    fn is_untouched(&self) {
        let touched = |event: &Event| matches!(event, Event::Fill(_) | Event::Character(_) | Event::Key(..) | Event::Act(..));
        assert!(!self.setup.desktop.events().iter().any(touched), "{:?}", self.setup.desktop.events());
    }

    /// Where the owner allowed the secrets, as it is on the disk.
    fn kept(&self) -> String {
        let sealed = fs::read(secrets::file(&self.setup.dir.join("config.json"))).unwrap();
        String::from_utf8_lossy(&sealed).split_once("\"ties\":").unwrap().1.to_owned()
    }

    fn value(&self) -> String {
        self.change(|d| d.elements.iter().find(|(_, e)| e.id == FIELD).map(|(_, e)| e.value.clone()).unwrap_or_default())
    }

    fn focus(&self, id: u64) {
        self.change(|d| d.elements.iter_mut().for_each(|(_, e)| e.states.focused = e.id.0 == id));
    }

    /// Allows it once, so this place is known.
    fn first(&self) {
        self.setup.user.answer(allow());
        let called = self.fill();
        assert!(!called.is_error, "{}", called.text);
        self.change(|d| d.events.clear());
    }

    /// Does something while the question is open, and then says yes.
    fn meanwhile(&self, change: impl FnOnce(&mut Desktop)) -> String {
        let args = self.args("password", "Password");
        let asked = self.setup.user.questions().len();
        thread::scope(|scope| {
            let waiting = scope.spawn(|| self.setup.refused(&self.session, "fill_secret", args));
            wait_for("the question", || self.setup.user.questions().len() > asked);
            self.change(change);
            self.setup.user.answer(allow());
            waiting.join().unwrap()
        })
    }
}

fn with_value(mut element: Element, value: &str) -> Element {
    element.value = value.into();
    element
}

/// The browser was closed and opened again.
fn another_run(home: &Home) {
    home.change(|d| d.windows.iter_mut().filter(|w| w.id == WindowId(2)).for_each(|w| w.pid += 1000));
}

fn bypass() -> Home {
    Home::new(json!({}))
}

#[test]
fn the_first_time_at_a_place_is_asked_even_in_bypass_and_then_it_is_known() {
    let mut home = bypass();
    home.setup.user.answer(allow());
    let called = home.fill();
    assert_eq!((called.is_error, called.text.as_str()), (false, "Filled in \"password\" of \"Bank\" at login.example.com."));
    assert_eq!(home.value(), VALUE);

    let questions = home.setup.user.questions();
    assert_eq!(questions.len(), 1);
    assert_eq!(
        questions[0].text,
        "Your assistant wants to fill in a secret of yours, such as a password, without seeing it.\n\n\"password\" of \"Bank\"\n\
on the website \"login.example.com\"\nin the browser \"browser.exe\"\n\nIt was never used before.\n\nAllow this?"
    );
    assert_eq!((questions[0].choices.as_slice(), questions[0].allow_text), (&[ALLOW.to_owned(), "Don't allow".to_owned()][..], false));

    // Also after a restart, on another page of the site, and in a part of it.
    home.restart();
    for address in [SITE, "https://login.example.com/", "https://LOGIN.example.com:443", "https://eu.login.example.com/?a=b"] {
        home.page(address);
        assert!(!home.fill().is_error, "{address}");
    }
    assert_eq!(home.setup.user.questions().len(), 1);
}

#[test]
fn in_safe_mode_it_is_asked_every_time() {
    let home = Home::new(json!({ "mode": "safe" }));
    home.first();
    home.first();
    let questions = home.setup.user.questions();
    assert_eq!(questions.len(), 2);
    assert!(questions[0].text.contains("never used before") && !questions[1].text.contains("used"), "{}", questions[1].text);
    home.setup.user.answer(Answer::Closed);
    home.refused(home.args("password", "Password"));
}

#[test]
fn a_place_that_only_looks_the_same_is_asked_about_and_the_real_ones_are_named() {
    let home = bypass();
    home.first();
    for (address, host) in [
        ("https://login.example.com.evil.test/", "login.example.com.evil.test"),
        ("https://login-example.com/", "login-example.com"),
        ("https://xlogin.example.com/", "xlogin.example.com"),
        ("https://example.com/", "example.com"),
        ("https://login.example.com:8443/", "login.example.com:8443"),
        ("https://xn--lgin-example-m5b.com/https://login.example.com/", "xn--lgin-example-m5b.com"),
    ] {
        home.page(address);
        home.setup.user.answer(Answer::Choice { choice: "Don't allow".into(), text: None });
        let error = home.refused(home.args("password", "Password"));
        assert!(error.starts_with("DENIED"), "{error}");
        let asked = home.setup.user.questions().pop().unwrap().text;
        assert!(asked.contains(&format!("on the website \"{host}\"\nin the browser \"browser.exe\"\n\nCaution!")), "{asked}");
        assert!(asked.contains("only used at:\non the website \"login.example.com\"\n"), "{asked}");
    }
    // Nothing of that was remembered.
    assert!(!home.kept().contains("evil"));
}

#[test]
fn only_a_plain_yes_counts() {
    let home = bypass();
    for answer in [
        Answer::Closed,
        Answer::TimedOut,
        Answer::Text(ALLOW.into()),
        Answer::Choice { choice: "Don't allow".into(), text: None },
        Answer::Choice { choice: ALLOW.into(), text: Some("but not here".into()) },
        Answer::Choice { choice: "allow".into(), text: None },
    ] {
        home.setup.user.answer(answer.clone());
        let error = home.refused(home.args("password", "Password"));
        assert!(error.starts_with("DENIED") && error.contains("Tell the user"), "{answer:?}: {error}");
    }
    let args = home.args("password", "Password");
    home.setup.user.set_broken(true);
    assert!(home.setup.call(&home.session, "fill_secret", args).is_error);
    home.is_untouched();
}

#[test]
fn a_page_or_field_that_changes_while_the_user_answers_gets_nothing() {
    type Change = fn(&mut Desktop);
    let changes: [(&str, Change); 6] = [
        ("the address", |d| d.elements[0].1.value = "https://evil.test/".into()),
        ("a frame around it", |d| {
            let mut frame = element(30, Role::Document, "", rect(510, 90, 300, 100));
            frame.value = "https://evil.test/".into();
            d.elements.push((WindowId(2), frame));
        }),
        ("another field in its place", |d| {
            let field = d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap();
            field.1.id = ElementId(31);
        }),
        ("shown as text", |d| {
            let field = d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap();
            field.1.states.password = false;
        }),
        ("used for something else", |d| {
            let field = d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap();
            field.1.native_id = "comment".into();
        }),
        ("the window is closed", |d| {
            d.windows.retain(|w| w.id != WindowId(2));
            d.elements.retain(|(w, _)| *w != WindowId(2));
        }),
    ];
    for (what, change) in changes {
        let home = bypass();
        let error = home.meanwhile(change);
        home.is_untouched();
        assert!(!error.contains(VALUE), "{what}: {error}");
        assert_eq!(home.value(), "", "{what}");
        assert!(!home.kept().contains("example.com"), "{what} was remembered");
        if what == "the address" {
            // Nothing is there that has to be protected.
            home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "f12" }));
        }
    }
}

#[test]
fn a_page_that_moves_on_at_any_moment_gets_nothing() {
    let home = bypass();
    home.first();
    let args = home.args("password", "Password");
    let (mut filled, mut refused) = (0, 0);
    // Nothing is asked anymore, so the page has to be looked at again until the last moment.
    for moment in 1..=60 {
        home.page(SITE);
        home.change(|d| {
            d.events.clear();
            d.looks = 0;
            d.on_look = Some(Box::new(move |d, looks| {
                if looks == moment {
                    d.elements[0].1.value = "https://evil.test/".into();
                }
            }));
            d.reaction = Some(Box::new(|d, event| {
                assert!(*event != Event::Fill(FIELD) || d.elements[0].1.value == SITE, "filled in on the other page");
            }));
        });
        home.setup.user.answer(Answer::Closed);
        let called = home.setup.call(&home.session, "fill_secret", args.clone());
        home.change(|d| (d.on_look, d.reaction) = (None, None));
        *(if called.is_error { &mut refused } else { &mut filled }) += 1;
        assert_eq!(called.is_error, !home.setup.desktop.events().contains(&Event::Fill(FIELD)), "{moment}: {}", called.text);
    }
    assert!(filled > 0 && refused > 3, "{filled} {refused}");
}

#[test]
fn a_page_without_a_safe_address_gets_nothing_and_nobody_is_asked() {
    let home = bypass();
    for address in [
        "",
        "http://login.example.com/",
        "file:///C:/login.html",
        "about:blank",
        "data:text/html,https://login.example.com",
        "https://login.example.com\u{40}evil.test/",
        "https://me\u{40}login.example.com/",
        "https://me:x\u{40}login.example.com/",
        "https://[::1]/",
        "https://lögin.example.com/",
        "https://login.example.com./",
        "login.example.com",
        " https://login.example.com/",
    ] {
        home.page(address);
        let error = home.refused(home.args("password", "Password"));
        assert!(error.starts_with("DENIED") && error.contains("https"), "{address}: {error}");
    }
    home.page(SITE);
    home.change(|d| d.no_surroundings = Some(Error::new(ErrorKind::Unsupported, "No address can be told.")));
    assert!(home.refused(home.args("password", "Password")).starts_with("UNSUPPORTED"));
    assert!(home.setup.user.questions().is_empty());
}

#[test]
fn a_field_in_a_frame_belongs_to_the_frame() {
    let home = bypass();
    home.first();
    let frame = |address: &str| {
        home.change(|d| {
            d.elements.retain(|(_, e)| e.id.0 != 30);
            let mut frame = element(30, Role::Document, "", rect(510, 90, 300, 100));
            frame.value = address.into();
            d.elements.insert(1, (WindowId(2), frame));
        });
    };
    // A frame of somebody else on the known page.
    frame("https://ads.test/");
    home.setup.user.answer(Answer::Closed);
    home.refused(home.args("password", "Password"));
    let asked = home.setup.user.questions().pop().unwrap().text;
    assert!(asked.contains("on the website \"ads.test\"\ninside a page of \"login.example.com\"\nin the browser"), "{asked}");
    // A page that pretends that a part of it is the known one.
    home.page("https://evil.test/");
    frame(SITE);
    home.setup.user.answer(Answer::Closed);
    home.refused(home.args("password", "Password"));
    let asked = home.setup.user.questions().pop().unwrap().text;
    assert!(asked.contains("on the website \"login.example.com\"\ninside a page of \"evil.test\"\nin the browser"), "{asked}");
    // The outer page could make a frame that looks the same, so one yes is never enough.
    home.first();
    home.setup.user.answer(Answer::Closed);
    home.refused(home.args("password", "Password"));
    assert!(!home.setup.user.questions().pop().unwrap().text.contains("Caution!"));
    // Allowed there, it is not allowed on the outer page alone.
    home.change(|d| d.elements.retain(|(_, e)| e.id.0 != 30));
    home.change(|d| d.events.clear());
    home.setup.user.answer(Answer::Closed);
    home.refused(home.args("password", "Password"));
    frame("http://login.example.com/");
    home.refused(home.args("password", "Password"));
}

#[test]
fn only_password_fields_take_more_than_a_name() {
    let home = bypass();
    for field in ["password", "pin", "PASSWORD"] {
        let error = home.refused(home.args(field, "User"));
        assert!(error.starts_with("DENIED") && error.contains("no password field"), "{error}");
    }
    type Change = fn(&mut Element);
    let changes: [Change; 3] = [|e| e.states.disabled = true, |e| e.states.read_only = true, |e| e.role = Role::Button];
    for change in changes {
        let home = bypass();
        let args = home.args("password", "Password");
        home.change(|d| change(&mut d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap().1));
        assert!(home.refused(args).starts_with("DENIED"));
        assert!(home.setup.user.questions().is_empty());
    }
}

#[test]
fn a_yes_for_the_user_name_is_none_for_the_password() {
    let home = bypass();
    home.change(|d| d.frames = vec![200]);
    let name = |answer: Option<Answer>| {
        answer.into_iter().for_each(|answer| home.setup.user.answer(answer));
        home.setup.done(&home.session, "fill_secret", home.args("username", "User")).text
    };
    // A name is no secret, so nothing of it is hidden, and it can be filled in during a recording.
    home.setup.done(&home.session, "record_start", json!({ "window_id": 2, "name": "a" }));
    assert!(name(Some(allow())).starts_with("Filled in \"username\""));
    home.setup.done(&home.session, "record_stop", json!({}));
    let asked = home.setup.user.questions().pop().unwrap().text;
    assert!(asked.contains("user name or email address") && asked.contains("does not count for the password"), "{asked}");
    let found = home.setup.done(&home.session, "desktop_find", json!({ "window_id": 2, "name": "User" })).text;
    assert!(found.contains("me@example.com"), "{found}");
    let picture = home.setup.done(&home.session, "desktop_screenshot", json!({ "window_id": 2 })).pictures.remove(0);
    assert_eq!(black(&picture), None);
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "f12" }));
    name(None);
    assert_eq!(home.setup.user.questions().len(), 1);

    home.change(|d| d.events.clear());
    assert!(home.refused(home.args("password", "Password")).contains("a script was run"));
    another_run(&home);
    home.setup.user.answer(Answer::Closed);
    home.refused(home.args("password", "Password"));
    let asked = home.setup.user.questions().pop().unwrap().text;
    assert!(asked.contains("such as a password") && asked.contains("never used before"), "{asked}");
    // Whoever may have the password may also have the name that goes with it.
    let home = bypass();
    home.first();
    home.setup.done(&home.session, "fill_secret", home.args("username", "User"));
    assert_eq!(home.setup.user.questions().len(), 1);
}

#[test]
fn an_app_that_shows_a_page_of_the_site_is_asked_about_every_time_and_named() {
    let home = bypass();
    home.first();
    home.change(|d| {
        d.windows.push(window(5, "viewer.exe", "Sign in", rect(0, 400, 300, 200)));
        let mut page = element(50, Role::Document, "Sign in", rect(0, 400, 300, 200));
        page.value = SITE.into();
        let mut field = element(51, Role::TextField, "Password", rect(10, 420, 100, 20));
        field.states.password = true;
        d.elements.extend([(WindowId(5), page), (WindowId(5), field)]);
    });
    for (answer, is_new) in [(Answer::Closed, true), (allow(), true), (allow(), false), (Answer::Closed, false)] {
        let is_yes = answer == allow();
        home.setup.user.answer(answer);
        let args = json!({ "name": "bank", "field": "password", "ref_id": home.setup.find(&home.session, 5, "Password") });
        assert_eq!(home.setup.call(&home.session, "fill_secret", args).is_error, !is_yes);
        let asked = home.setup.user.questions().pop().unwrap().text;
        assert!(asked.contains("\"Bank\"\nin the app \"c:\\apps\\viewer.exe\"\n\nCaution! This app shows pages"), "{asked}");
        assert_eq!(
            asked.contains("only used at:\non the website \"login.example.com\"\nin the browser \"browser.exe\""),
            is_new,
            "{asked}"
        );
    }
    assert_eq!(home.setup.user.questions().len(), 5);
    assert!(!home.fill().is_error, "the browser is still known");
}

#[test]
fn a_new_value_goes_where_the_old_one_was_allowed() {
    let mut home = bypass();
    home.first();
    fs::write(home.folder.join("Bank.env"), "password=the newest one\n").unwrap();
    home.keep();
    assert!(!home.fill().is_error);
    assert_eq!(home.value(), "the newest one");
    assert!(home.setup.user.questions().len() == 1);
}

#[test]
fn a_browser_that_was_started_with_odd_switches_gets_nothing() {
    let home = bypass();
    home.first();
    for args in [None, Some("--host-resolver-rules=MAP * 127.0.0.1"), Some("--ignore-certificate-errors"), Some("--type=renderer")] {
        home.change(|d| d.started_with = args.map(|arg| vec!["--new-window".into(), arg.into()]));
        let error = home.refused(home.args("password", "Password"));
        assert!(error.starts_with("DENIED") && error.contains("browser was started"), "{error}");
    }
    home.change(|d| d.started_with = Some(vec!["--profile-directory=Default".into()]));
    assert!(!home.fill().is_error);
}

#[test]
fn an_app_is_its_program_and_not_its_title() {
    let home = bypass();
    let add = |id: u64, app: &str, title: &str| {
        home.change(|d| {
            d.windows.push(window(id, app, title, rect(0, 400, 300, 200)));
            let mut field = element(id * 10, Role::TextField, "Password", rect(10, 420, 100, 20));
            field.states.password = true;
            d.elements.push((WindowId(id), field));
        });
        json!({ "name": "bank", "field": "password", "ref_id": home.setup.find(&home.session, id, "Password") })
    };
    let mail = add(5, "mail.exe", "Mail");
    home.setup.user.answer(allow());
    home.setup.done(&home.session, "fill_secret", mail);
    assert!(home.setup.user.questions()[0].text.contains("in the app \"c:\\apps\\mail.exe\"\n"));
    let other = add(6, "other.exe", "Mail");
    home.setup.user.answer(Answer::Closed);
    assert!(home.setup.refused(&home.session, "fill_secret", other).starts_with("DENIED"));
    let asked = home.setup.user.questions()[1].text.clone();
    assert!(asked.contains("other.exe") && asked.contains("only used at:\nin the app \"c:\\apps\\mail.exe\""), "{asked}");
    let broker = add(7, "CredentialUIBroker.exe", "Windows Security");
    assert!(home.setup.refused(&home.session, "fill_secret", broker).contains("does not tell who gets"));
}

#[test]
fn stop_ends_it_while_the_question_is_open() {
    let home = bypass();
    let args = home.args("password", "Password");
    let error = thread::scope(|scope| {
        let waiting = scope.spawn(|| home.setup.refused(&home.session, "fill_secret", args));
        wait_for("the question", || !home.setup.user.questions().is_empty());
        home.setup.user.press_stop();
        waiting.join().unwrap()
    });
    assert!(error.contains("pressed Stop"), "{error}");
    home.is_untouched();
}

/// The field has the focus, and can only be typed into.
fn typed_only(home: &Home) {
    home.change(|d| {
        d.no_filling = true;
        d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap().1.states.focused = true;
    });
}

fn typed(home: &Home) -> String {
    let events = home.setup.desktop.events();
    events.iter().filter_map(|event| if let Event::Character(letter) = event { Some(*letter) } else { None }).collect()
}

#[test]
fn a_field_that_cannot_be_filled_is_typed_into() {
    let home = bypass();
    typed_only(&home);
    home.setup.user.answer(allow());
    let called = home.fill();
    assert!(!called.is_error && called.text.contains("does not tell"), "{}", called.text);
    assert_eq!(typed(&home), VALUE);
    assert!(home.setup.desktop.events().contains(&Event::Act(FIELD, ElementAction::Focus)));
}

#[test]
fn typing_stops_where_the_field_loses_the_focus_or_the_page_changes() {
    type Change = fn(&mut Desktop);
    let changes: [(&str, Change); 5] = [
        ("another field", |d| {
            d.elements.iter_mut().for_each(|(_, e)| e.states.focused = e.id.0 == 22);
        }),
        ("nothing", |d| d.elements.iter_mut().for_each(|(_, e)| e.states.focused = false)),
        ("another window", |d| d.windows.iter_mut().for_each(|w| w.focused = w.id == WindowId(1))),
        ("another page", |d| d.elements[0].1.value = "https://evil.test/".into()),
        ("shown as text", |d| d.elements.iter_mut().for_each(|(_, e)| e.states.password = false)),
    ];
    for (what, change) in changes {
        let home = bypass();
        typed_only(&home);
        home.change(|d| {
            let mut left = 4;
            d.reaction = Some(Box::new(move |d, event| {
                left -= i32::from(matches!(event, Event::Character(_)));
                if left == 0 {
                    change(d);
                }
            }));
        });
        home.setup.user.answer(allow());
        let called = home.fill();
        assert!(called.is_error && called.text.contains("Only a part"), "{what}: {}", called.text);
        assert_eq!(typed(&home), VALUE[..4], "{what}");
        assert!(!called.text.contains("Tr0"), "{}", called.text);
    }
}

#[test]
fn nothing_is_filled_in_after_a_stop_at_any_moment() {
    let mut home = bypass();
    home.first();
    let (mut filled, mut stopped) = (0, 0);
    for moment in 1..=40 {
        home.session = home.setup.open();
        let args = home.args("password", "Password");
        let user = home.setup.user.clone();
        let is_stopped = Arc::new(AtomicBool::new(false));
        home.change(|d| {
            let pressed = is_stopped.clone();
            d.events.clear();
            d.looks = 0;
            d.on_look = Some(Box::new(move |_, looks| {
                if looks == moment {
                    user.press_stop();
                    pressed.store(true, Ordering::Relaxed);
                }
            }));
            d.reaction = Some(Box::new(move |_, event| {
                assert!(*event != Event::Fill(FIELD) || !is_stopped.load(Ordering::Relaxed), "filled in after the stop");
            }));
        });
        let called = home.setup.call(&home.session, "fill_secret", args);
        home.change(|d| (d.on_look, d.reaction) = (None, None));
        let got_there = home.setup.desktop.events().contains(&Event::Fill(FIELD));
        *(if got_there { &mut filled } else { &mut stopped }) += 1;
        assert!(got_there || called.text.contains("pressed Stop"), "{moment}: {}", called.text);
    }
    assert!(filled > 0 && stopped > 3, "{filled} {stopped}");
}

#[test]
fn stop_ends_the_typing() {
    let home = bypass();
    typed_only(&home);
    let user = home.setup.user.clone();
    home.change(|d| {
        let mut left = 3;
        d.reaction = Some(Box::new(move |_, event| {
            left -= i32::from(matches!(event, Event::Character(_)));
            if left == 0 {
                user.press_stop();
            }
        }));
    });
    home.setup.user.answer(allow());
    let called = home.fill();
    assert!(called.is_error && called.text.contains("pressed Stop"), "{}", called.text);
    assert_eq!(typed(&home), VALUE[..3]);
}

#[test]
fn a_field_that_does_not_take_all_of_it_says_so_and_is_not_remembered() {
    let home = bypass();
    home.change(|d| d.room = Some(5));
    home.setup.user.answer(allow());
    let called = home.fill();
    assert!(called.is_error && called.text.contains("did not take the whole value") && !called.text.contains("Tr0u"), "{}", called.text);
    home.change(|d| (d.room, d.no_filled) = (None, true));
    home.setup.user.answer(allow());
    assert!(home.fill().text.contains("does not tell whether"));
    assert_eq!(home.setup.user.questions().len(), 2);
}

/// Everything the assistant can look with, at what is in the browser.
fn looks(home: &Home) -> Vec<(&'static str, Value)> {
    let find = |query: Value| {
        let mut args = json!({ "window_id": 2, "everything": true });
        args.as_object_mut().unwrap().extend(query.as_object().unwrap().clone());
        ("desktop_find", args)
    };
    let batch = json!([{ "tool": "desktop_clipboard", "action": "get" }, { "tool": "desktop_find", "window_id": 2 }]);
    vec![
        ("desktop_list_windows", json!({})),
        ("desktop_snapshot", json!({ "window_id": 2, "everything": true })),
        find(json!({})),
        find(json!({ "role": "text" })),
        find(json!({ "root": home.setup.find(&home.session, 2, "Address") })),
        ("desktop_wait", json!({ "window_id": 2, "text": "You typed", "timeout_ms": 50 })),
        ("desktop_wait", json!({ "title": "Browser", "timeout_ms": 50 })),
        ("desktop_read", json!({ "window_id": 2 })),
        ("desktop_read", json!({ "window_id": 2, "text": "so" })),
        ("desktop_text", json!({ "window_id": 2 })),
        ("desktop_clipboard", json!({ "action": "get" })),
        ("desktop_window", json!({ "window_id": 2, "action": "focus" })),
        ("desktop_batch", json!({ "steps": batch })),
        ("desktop_scroll", json!({ "x": 600, "y": 200, "down": 1, "then": { "find": { "window_id": 2 } } })),
        ("ask_user", json!({ "question": "What now?" })),
    ]
}

#[test]
fn what_was_filled_in_is_in_no_answer_wherever_it_shows_up() {
    let home = bypass();
    home.first();
    home.change(|d| {
        d.windows.iter_mut().find(|w| w.id == WindowId(2)).unwrap().title = format!("{VALUE} - Browser");
        d.clipboard = Some(format!("it is {VALUE}"));
        d.writing = vec![(format!("so {VALUE} here"), rect(520, 150, 380, 20))];
        let field = &mut d.elements.iter_mut().find(|(_, e)| e.id.0 == 6).unwrap().1;
        field.value = format!("https://evil.test/?q={}", VALUE.replace('&', "%26").replace(' ', "+"));
        d.elements.push((WindowId(2), element(40, Role::Text, &format!("You typed {VALUE}"), rect(520, 180, 200, 20))));
        d.elements.push((WindowId(2), element(41, Role::Button, &format!("Hide {}", VALUE.to_uppercase()), rect(520, 210, 200, 20))));
    });
    for (tool, args) in looks(&home) {
        if tool == "ask_user" {
            home.setup.user.answer(Answer::Text(format!("type {VALUE}")));
        }
        let called = home.setup.call(&home.session, tool, args.clone());
        assert!(called.text.contains("[secret]"), "{tool} {args}: {}", called.text);
        for part in ["tr0", "ub4", "dor"] {
            assert!(!called.text.to_lowercase().contains(part), "{tool} {args}: {}", called.text);
        }
    }
    // Searching for it, or for a part of it, tells nothing either.
    for query in [json!({ "value": "Tr0ub" }), json!({ "name": "dor&3" }), json!({ "text": VALUE }), json!({ "native_id": "Tr0" })] {
        let found = home.setup.call(&home.session, "desktop_find", query.clone());
        assert!(!found.text.contains("@s"), "{query}: {}", found.text);
    }
    let waited = home.setup.call(&home.session, "desktop_wait", json!({ "title": "Tr0ub", "timeout_ms": 50 }));
    assert!(waited.is_error, "{}", waited.text);
    let log = fs::read_to_string(home.setup.dir.join("actions.jsonl")).unwrap();
    assert!(log.contains("filled-secret") && log.contains("asked-to-fill") && !log.contains("Tr0"), "{log}");
}

#[test]
fn what_is_kept_is_hidden_from_the_start() {
    let mut home = bypass();
    let shown = |home: &Home, text: &str| {
        home.change(|d| d.clipboard = Some(text.into()));
        home.setup.done(&home.session, "desktop_clipboard", json!({ "action": "get" })).text
    };
    // Another program put the whole file there, and nothing was filled in so far.
    let file = fs::read_to_string(home.folder.join("Bank.env")).unwrap() + &fs::read_to_string(home.folder.join("shop.env")).unwrap();
    let told = shown(&home, &file);
    assert!(told.contains("username=me@example.com\n") && told.matches("[secret]").count() == 3, "{told}");
    assert!(shown(&home, "the newest one").contains("newest"));
    fs::write(home.folder.join("shop.env"), "password=the newest one\n").unwrap();
    home.keep();
    assert_eq!(shown(&home, "the newest one"), "[secret]");
}

#[test]
fn a_filled_field_tells_nothing_of_what_is_left_in_it() {
    let home = bypass();
    home.first();
    let press = |combo: &str| home.setup.call(&home.session, "desktop_press", json!({ "window_id": 2, "combo": combo }));
    let write = |text: &str, into: &str| {
        let args = json!({ "text": text, "ref_id": home.setup.find(&home.session, 2, into) });
        home.setup.call(&home.session, "desktop_type", args)
    };
    let touched = || home.setup.desktop.events().iter().filter(|event| matches!(event, Event::Key(..) | Event::Character(_))).count();
    home.focus(22);
    assert!(!write("me", "User").is_error && !press("tab").is_error);

    // The page shows it when its button is pressed, and then keys could take it apart.
    let shows = |shows: bool| {
        home.change(|d| {
            d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap().1.states.password = !shows;
            d.events.clear();
        });
    };
    shows(true);
    let find = |name: &str| home.setup.find(&home.session, 2, name);
    let end = |name: &str| json!({ "ref_id": find(name) });
    let refused = [
        press("backspace"),
        press("shift+left"),
        press("ctrl+c"),
        write("x", "User"),
        home.setup.call(&home.session, "desktop_type", json!({ "text": "x" })),
        home.setup.call(&home.session, "desktop_set_value", json!({ "ref_id": find("User"), "value": "x" })),
        home.setup.call(&home.session, "desktop_drag", json!({ "from": end("Password"), "to": end("User") })),
    ];
    for called in refused {
        assert!(
            called.is_error && called.text.contains("Hide it again first") && called.text.contains("Nothing was done"),
            "{}",
            called.text
        );
    }
    assert_eq!(touched(), 0);
    home.setup.done(&home.session, "desktop_click", json!({ "ref_id": find("User") }));
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 1, "combo": "tab" }));

    // The user takes a letter away. The app also tells the text of the whole page, and that of the field.
    home.change(|d| d.texts = [PAGE, FIELD].map(|id| (id, format!("Password {}", &VALUE[..VALUE.len() - 1]))).into());
    home.change(|d| d.elements.iter_mut().find(|(_, e)| e.id == FIELD).unwrap().1.value = VALUE[..VALUE.len() - 1].into());
    for (tool, args) in [
        ("desktop_find", json!({ "window_id": 2, "everything": true })),
        ("desktop_snapshot", json!({ "window_id": 2 })),
        ("desktop_find", json!({ "root": find("Password") })),
        ("desktop_text", json!({ "window_id": 2 })),
        ("desktop_text", json!({ "ref_id": find("Password") })),
    ] {
        let told = home.setup.done(&home.session, tool, args.clone()).text;
        assert!(told.contains("[secret]") && !told.contains("Tr0"), "{tool} {args}: {told}");
    }
    shows(false);
    assert!(!press("tab").is_error);
    // Dots hide nothing from the tools for makers of web pages.
    for called in [press("f12"), press("ctrl+shift+j"), press("ctrl+u"), write("javascript:alert(1)", "Address"), press("printscreen")] {
        assert!(called.is_error && called.text.starts_with("DENIED"), "{}", called.text);
    }
    let elsewhere = home.setup.call(&home.session, "desktop_press", json!({ "window_id": 1, "combo": "win+shift+s" }));
    assert!(elsewhere.is_error && elsewhere.text.contains("desktop_screenshot"), "{}", elsewhere.text);
    // The form is gone.
    home.change(|d| d.elements.retain(|(_, e)| e.id != FIELD));
    assert!(!press("f12").is_error && !press("printscreen").is_error);
}

/// The page has a box and a button too, and the browser a menu.
fn page_with_more(home: &Home) {
    home.setup.add(2, element(23, Role::CheckBox, "Remember me", rect(520, 130, 100, 20)));
    home.setup.add(2, element(24, Role::Button, "Go on", rect(520, 160, 100, 20)));
    home.setup.add(2, element(25, Role::Button, "Browser menu", rect(860, 32, 30, 20)));
}

#[test]
fn signing_in_goes_on_as_usual() {
    let home = bypass();
    page_with_more(&home);
    home.first();
    let step = |tool: &str, args: Value| home.setup.done(&home.session, tool, args);
    let find = |name: &str| home.setup.find(&home.session, 2, name);
    home.focus(22);
    step("desktop_type", json!({ "text": "me@example.com", "ref_id": find("User") }));
    step("desktop_press", json!({ "window_id": 2, "combo": "tab" }));
    step("desktop_set_value", json!({ "value": "me@example.com", "ref_id": find("User") }));
    step("desktop_click", json!({ "ref_id": find("Remember me") }));
    step("desktop_click", json!({ "x": 570, "y": 140, "window_id": 2 }));
    step("desktop_scroll", json!({ "x": 570, "y": 140, "down": 1 }));
    step("desktop_click", json!({ "ref_id": find("Go on") }));
    step("desktop_press", json!({ "window_id": 2, "combo": "enter" }));
}

#[test]
fn nothing_but_the_page_can_be_used_until_the_form_is_gone() {
    let home = bypass();
    page_with_more(&home);
    home.first();
    let find = |name: &str| home.setup.find(&home.session, 2, name);
    let address = home.change(|d| d.elements.iter().find(|(_, e)| e.name == "Address").unwrap().1.id.0);
    let is_refused = |tool: &str, args: Value| {
        home.change(|d| d.events.clear());
        let called = home.setup.call(&home.session, tool, args.clone());
        assert!(called.is_error && called.text.contains("only its page can be used"), "{tool} {args}: {}", called.text);
        let done = |event: &Event| {
            matches!(event, Event::Key(..) | Event::Character(_) | Event::Mouse(..) | Event::Act(..) | Event::PressElement(_))
        };
        assert!(!home.setup.desktop.events().iter().any(done), "{tool} {args}: {:?}", home.setup.desktop.events());
    };
    // An address in two parts, or all at once and then Enter.
    is_refused("desktop_type", json!({ "text": "java", "ref_id": find("Address") }));
    is_refused("desktop_set_value", json!({ "value": "java", "ref_id": find("Address") }));
    home.focus(address);
    is_refused("desktop_type", json!({ "text": "script:alert(1)" }));
    is_refused("desktop_press", json!({ "window_id": 2, "combo": "enter" }));
    is_refused("desktop_press", json!({ "combo": "enter" }));
    home.focus(FIELD.0);
    is_refused("desktop_press", json!({ "window_id": 2, "combo": "ctrl+l" }));
    is_refused("desktop_press", json!({ "window_id": 2, "combo": "shift+f10" }));
    // The menus of the page and of the browser.
    is_refused("desktop_click", json!({ "ref_id": find("Password"), "button": "right" }));
    is_refused("desktop_click", json!({ "x": 570, "y": 140, "window_id": 2, "button": "right" }));
    is_refused("desktop_click", json!({ "ref_id": find("Browser menu") }));
    is_refused("desktop_click", json!({ "x": 870, "y": 40 }));
    is_refused("desktop_act", json!({ "ref_id": find("Browser menu"), "action": "expand" }));
    is_refused("desktop_act", json!({ "ref_id": find("Browser menu"), "action": "press" }));
    is_refused("desktop_hover", json!({ "ref_id": find("Browser menu") }));
    // With a key held, a link opens in another tab.
    is_refused("desktop_click", json!({ "ref_id": find("Go on"), "hold": "ctrl" }));
    is_refused("desktop_click", json!({ "x": 570, "y": 140, "window_id": 2, "hold": "shift" }));
    is_refused("desktop_drag", json!({ "from": { "ref_id": find("User") }, "to": { "ref_id": find("Go on") } }));

    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 1, "combo": "ctrl+l" }));
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "ctrl+w" }));
    home.change(|d| d.elements.retain(|(_, e)| e.id != FIELD));
    home.setup.done(&home.session, "desktop_click", json!({ "ref_id": find("Browser menu") }));
    home.setup.done(&home.session, "desktop_type", json!({ "text": "example.com", "ref_id": find("Address") }));
}

#[test]
fn nothing_is_filled_in_where_a_script_may_wait_for_it() {
    const MENU: &str = "the menu has the focus";
    const HIDDEN: &str = "the menu does not tell that it is open";
    let steps = [
        ("desktop_press", json!({ "window_id": 2, "combo": "f12" }), ""),
        ("desktop_press", json!({ "window_id": 2, "combo": "ctrl+shift+j" }), ""),
        ("desktop_type", json!({ "text": "javascript:alert(1)" }), ""),
        ("desktop_set_value", json!({ "value": " Java\tScript:alert(1)" }), ""),
        // Put together from parts.
        ("desktop_press", json!({ "window_id": 2, "combo": "enter" }), "javascript:alert(1)"),
        ("desktop_press", json!({ "combo": "enter" }), "javascript:alert(1)"),
        // The list below the address, and the menu of the page.
        ("desktop_click", json!({ "x": 870, "y": 40 }), "javascript:alert(1)"),
        ("desktop_click", json!({ "x": 560, "y": 15, "window_id": 2 }), ""),
        ("desktop_click", json!({ "x": 560, "y": 15, "window_id": 2, "button": "right" }), ""),
        ("desktop_press", json!({ "window_id": 2, "combo": "enter" }), MENU),
        ("desktop_press", json!({ "window_id": 2, "combo": "space" }), MENU),
        ("desktop_press", json!({ "window_id": 2, "combo": "n" }), MENU),
        ("desktop_type", json!({ "text": "n" }), MENU),
        ("desktop_press", json!({ "window_id": 2, "combo": "n" }), HIDDEN),
        ("desktop_press", json!({ "window_id": 2, "combo": "enter" }), HIDDEN),
        ("desktop_type", json!({ "text": "n" }), HIDDEN),
        // To the bookmarks.
        ("desktop_drag", json!({ "from": { "x": 570, "y": 170 }, "to": { "x": 700, "y": 40 } }), ""),
    ];
    for (tool, mut args, before) in steps {
        let mut home = bypass();
        page_with_more(&home);
        let address = home.change(|d| {
            d.windows.iter_mut().for_each(|w| w.focused = w.id == WindowId(2));
            d.windows.iter_mut().filter(|w| w.id == WindowId(2)).for_each(|w| w.app = "chrome.exe".into());
            let (_, address) = d.elements.iter_mut().find(|(_, e)| e.name == "Address").unwrap();
            address.value = if [MENU, HIDDEN].contains(&before) { "" } else { before }.into();
            address.id.0
        });
        // What the user does with a menu does not lie on the page.
        home.setup.add(2, element(30, Role::MenuItem, "Inspect  Ctrl+Shift+I", rect(510, 5, 100, 20)));
        home.focus(if before == MENU { 30 } else { address });
        if ![MENU, HIDDEN].contains(&before) && ["desktop_set_value", "desktop_type"].contains(&tool) {
            args["ref_id"] = json!(home.setup.find(&home.session, 2, "Address"));
        }
        if before == HIDDEN {
            home.focus(22);
            home.setup.done(&home.session, "desktop_click", json!({ "x": 530, "y": 80, "window_id": 2, "button": "right" }));
            home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "down" }));
        }
        home.setup.done(&home.session, tool, args.clone());
        home.change(|d| d.events.clear());
        let is_refused = |home: &Home| {
            let error = home.refused(home.args("password", "Password"));
            assert!(error.contains("a script was run"), "{tool} {args}: {error}");
            assert!(home.setup.user.questions().is_empty(), "{tool} {args}");
        };
        is_refused(&home);
        home.restart();
        is_refused(&home);
        // The name is no secret.
        home.setup.user.answer(allow());
        home.setup.done(&home.session, "fill_secret", home.args("username", "User"));
        // Another run of the browser has nothing of it.
        another_run(&home);
        home.first();
    }
}

#[test]
fn a_word_on_a_page_is_no_script() {
    let home = bypass();
    page_with_more(&home);
    home.change(|d| d.windows.iter_mut().filter(|w| w.id == WindowId(2)).for_each(|w| w.app = "chrome.exe".into()));
    // Pages have menus of their own.
    home.setup.add(2, element(40, Role::MenuItem, "Periksa", rect(520, 190, 100, 20)));
    home.focus(40);
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "p" }));
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "enter" }));
    home.setup.done(&home.session, "desktop_click", json!({ "x": 570, "y": 200, "window_id": 2 }));
    // This one belongs to another program.
    home.setup.add(1, with_value(element(41, Role::TextField, "Note", rect(10, 200, 100, 20)), "javascript:alert(1)"));
    home.focus(41);
    home.change(|d| d.windows.iter_mut().for_each(|w| w.focused = w.id == WindowId(1)));
    home.setup.done(&home.session, "desktop_click", json!({ "ref_id": home.setup.find(&home.session, 2, "Remember me") }));
    home.focus(22);
    let find = |name: &str| home.setup.find(&home.session, 2, name);
    home.setup.done(&home.session, "desktop_type", json!({ "text": "JavaScript: The Good Parts", "ref_id": find("User") }));
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "enter" }));
    home.setup.done(&home.session, "desktop_click", json!({ "ref_id": find("Remember me") }));
    home.first();
}

/// Steps in a browser. Neither its page nor its menus tell that a menu is open.
fn in_a_menu(home: &Home, steps: &[&str]) {
    page_with_more(home);
    home.change(|d| d.windows.iter_mut().for_each(|w| w.focused = w.id == WindowId(2)));
    home.change(|d| d.windows.iter_mut().filter(|w| w.id == WindowId(2)).for_each(|w| w.app = "chrome.exe".into()));
    let mut more = element(50, Role::Button, "More", rect(860, 5, 30, 20));
    more.states.expanded = Some(false);
    home.setup.add(2, more);
    home.setup.add(2, element(51, Role::MenuItem, "Copy", rect(520, 190, 100, 20)));
    home.setup.add(2, element(52, Role::MenuItem, "Print", rect(740, 5, 30, 20)));
    let mut next = element(53, Role::MenuItem, "More tools", rect(780, 5, 30, 20));
    next.states.expanded = Some(false);
    home.setup.add(2, next);
    home.focus(22);
    for step in steps {
        match *step {
            "right" => home.setup.done(&home.session, "desktop_click", json!({ "x": 530, "y": 80, "window_id": 2, "button": "right" })),
            "left" => home.setup.done(&home.session, "desktop_click", json!({ "x": 530, "y": 80, "window_id": 2 })),
            "more" => home.setup.done(&home.session, "desktop_click", json!({ "x": 870, "y": 15, "window_id": 2 })),
            "act" => {
                let remember = home.setup.find(&home.session, 2, "Remember me");
                home.setup.done(&home.session, "desktop_act", json!({ "ref_id": remember, "action": "focus" }));
                home.focus(22);
                continue;
            }
            "press Print" | "press Copy" | "press Remember me" => {
                let id = home.setup.find(&home.session, 2, step.trim_start_matches("press "));
                home.setup.done(&home.session, "desktop_act", json!({ "ref_id": id, "action": "press" }))
            }
            "rest on more" => home.setup.done(&home.session, "desktop_hover", json!({ "x": 790, "y": 15, "window_id": 2 })),
            "more is open" => {
                let open = |e: &mut Element| e.states.expanded = Some(true);
                home.change(|d| d.elements.iter_mut().filter(|(_, e)| e.id.0 == 50).for_each(|(_, e)| open(e)));
                continue;
            }
            "to more" | "to the page" | "menu of the page" => {
                home.focus([50, 22, 51][["to more", "to the page", "menu of the page"].iter().position(|name| name == step).unwrap()]);
                continue;
            }
            "into it" => home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "right" })),
            "text" => home.setup.done(&home.session, "desktop_type", json!({ "text": "n" })),
            keys => home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": keys })),
        };
    }
    home.change(|d| d.events.clear());
}

#[test]
fn a_menu_that_does_not_tell_is_open_until_it_surely_is_not() {
    let open: [&[&str]; 18] = [
        // A menu stays when something else is pressed without the mouse, also when that calls itself an entry.
        &["right", "press Remember me", "n"],
        &["right", "press Copy", "n"],
        // Resting on an entry opens the next one.
        &["right", "rest on more", "escape", "n"],
        &["to more", "up", "to the page", "n"],
        &["right", "into it", "to more", "down", "escape", "to the page", "n"],
        &["to more", "space", "to the page", "n"],
        &["to more", "down", "to the page", "text"],
        &["right", "right", "n"],
        &["right", "end", "enter"],
        &["right", "home", "up", "n"],
        &["right", "act", "n"],
        &["right", "tab", "text"],
        &["more", "n"],
        &["alt+f", "down", "space"],
        &["shift+f10", "into it", "escape", "n"],
        &["right", "shift+f10", "escape", "n"],
        // A page can claim that its own menu has the focus.
        &["right", "menu of the page", "n"],
        &["left", "right", "left", "more", "text"],
    ];
    for steps in open {
        let home = bypass();
        in_a_menu(&home, steps);
        assert!(home.refused(home.args("password", "Password")).contains("a script was run"), "{steps:?}");
    }
    let closed: [&[&str]; 10] = [
        &["right", "press Print", "n"],
        &["right", "rest on more", "escape", "escape", "n"],
        &["right", "right", "escape", "n"],
        &["more", "more is open", "more", "text"],
        &["n", "enter", "text"],
        &["right", "left", "n", "enter", "text"],
        &["right", "escape", "n"],
        &["more", "left", "text"],
        &["shift+f10", "into it", "escape", "escape", "n"],
        &["right", "menu of the page", "down", "enter", "left", "text"],
    ];
    for steps in closed {
        let home = bypass();
        in_a_menu(&home, steps);
        home.setup.user.answer(allow());
        let called = home.fill();
        assert!(!called.is_error, "{steps:?}: {}", called.text);
    }
}

#[test]
fn a_script_from_before_the_first_secret_counts_too() {
    let mut home = bypass();
    let settings = home.setup.dir.join("config.json");
    secrets::forget(&settings, &*home.setup.desktop).unwrap();
    fs::remove_file(secrets::file(&settings)).unwrap();
    home.restart();
    home.setup.done(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "f12" }));
    home.change(|d| d.events.clear());
    home.keep();
    assert!(home.refused(home.args("password", "Password")).contains("a script was run"));
    another_run(&home);
    home.first();
}

#[test]
fn nothing_is_filled_in_while_the_tools_of_the_browser_are_open() {
    let home = bypass();
    home.change(|d| {
        let browser = d.windows.iter().find(|w| w.id == WindowId(2)).unwrap().clone();
        d.windows.push(Window { id: WindowId(5), title: "DevTools - example.com/".into(), focused: false, ..browser });
    });
    assert!(home.refused(home.args("password", "Password")).contains("a script was run"));
    home.change(|d| d.windows.retain(|w| w.id != WindowId(5)));
    home.first();
}

/// The form was moved meanwhile, and its field has no name of its own.
#[test]
fn a_filled_field_is_found_again_wherever_it_is() {
    let mut home = bypass();
    home.change(|d| {
        d.frames = vec![200];
        d.elements.iter_mut().filter(|(_, e)| e.id == FIELD).for_each(|(_, e)| e.native_id.clear());
    });
    home.first();
    let pid = home.change(|d| {
        d.elements.iter_mut().filter(|(_, e)| e.id == FIELD).for_each(|(_, e)| e.bounds = rect(520, 160, 200, 20));
        d.windows.iter().find(|w| w.id == WindowId(2)).unwrap().pid
    });
    // It is on another virtual desktop while Zerzura starts.
    let window = home.change(|d| {
        d.hidden = vec![pid];
        d.windows.remove(d.windows.iter().position(|w| w.id == WindowId(2)).unwrap())
    });
    home.restart();
    home.change(|d| (d.windows.push(window), d.hidden.clear()));
    let look = || home.setup.done(&home.session, "desktop_screenshot", json!({ "window_id": 2 })).pictures.remove(0);
    assert_eq!(black(&look()), Some([18, 158, 222, 182]));
}

#[test]
fn what_is_filled_in_stays_hidden_when_the_owner_stops_it() {
    let mut home = bypass();
    home.change(|d| d.frames = vec![200]);
    home.first();
    secrets::forget(&home.setup.dir.join("config.json"), &*home.setup.desktop).unwrap();
    home.restart();
    home.change(|d| d.elements.iter_mut().filter(|(_, e)| e.id == FIELD).for_each(|(_, e)| e.states.password = false));
    let told = home.setup.done(&home.session, "desktop_find", json!({ "window_id": 2, "role": "textfield" })).text;
    assert!(told.contains("Password") && !told.contains(VALUE), "{told}");
}

#[test]
fn a_filled_field_stays_covered_after_a_restart() {
    let mut home = bypass();
    home.change(|d| d.frames = vec![200]);
    page_with_more(&home);
    home.first();
    home.restart();
    let look = |home: &Home| home.setup.done(&home.session, "desktop_screenshot", json!({ "window_id": 2 })).pictures.remove(0);
    // The page shows it when its button is pressed, and a letter of it was taken away.
    home.change(|d| {
        for (_, e) in d.elements.iter_mut().filter(|(_, e)| e.id == FIELD) {
            e.states.password = false;
            e.value.pop();
        }
    });
    let refused = home.setup.refused(&home.session, "desktop_press", json!({ "window_id": 2, "combo": "f12" }));
    assert!(refused.contains("Nothing was done"), "{refused}");
    assert_eq!(black(&look(&home)), Some([18, 98, 222, 122]));
    let told = home.setup.done(&home.session, "desktop_find", json!({ "window_id": 2, "role": "textfield" })).text;
    assert!(!told.contains(&VALUE[..VALUE.len() - 1]), "{told}");
    assert!(home.setup.call(&home.session, "record_start", json!({ "window_id": 2, "name": "a" })).is_error);
    let written = fs::read_to_string(home.setup.dir.join("filled.json")).unwrap();
    assert!(written.contains("pass") && !written.contains(&VALUE[..VALUE.len() - 1]), "{written}");
    // Once the window is gone, nothing of it is left.
    another_run(&home);
    home.restart();
    assert_eq!(black(&look(&home)), None);
}

#[test]
fn a_window_in_front_does_not_hide_what_is_clicked() {
    let home = Home::new(json!({ "mode": "safe" }));
    home.first();
    // A button of the browser that is asked about. Meanwhile another window comes up and covers it.
    home.setup.add(2, element(25, Role::Button, "Delete", rect(860, 32, 30, 20)));
    let raise = |id: u64| {
        home.change(|d| {
            d.windows.sort_by_key(|window| window.id != WindowId(id));
            d.windows.iter_mut().for_each(|window| window.focused = window.id == WindowId(id));
        });
    };
    raise(2);
    let asked = home.setup.user.questions().len();
    let args = json!({ "x": 870, "y": 40, "window_id": 2 });
    let called = thread::scope(|scope| {
        let waiting = scope.spawn(|| home.setup.call(&home.session, "desktop_click", args));
        wait_for("the question", || home.setup.user.questions().len() > asked);
        home.change(|d| d.windows.iter_mut().find(|window| window.id == WindowId(1)).unwrap().bounds = rect(0, 0, 1000, 300));
        raise(1);
        home.setup.user.answer(allow());
        waiting.join().unwrap()
    });
    assert!(called.is_error && called.text.contains("only its page can be used"), "{}", called.text);
    assert!(!home.setup.desktop.events().iter().any(|event| matches!(event, Event::Mouse(..))));
}

#[test]
fn a_click_brings_no_secret_along() {
    let home = bypass();
    home.setup.add(1, element(26, Role::MenuItem, "Paste", rect(20, 60, 60, 20)));
    let paste = json!({ "ref_id": home.setup.find(&home.session, 1, "Paste") });
    let copied = || home.change(|d| (d.clipboard, _) = (Some(VALUE.into()), d.events.clear()));
    // Nothing was filled in so far, and what the user copied is theirs.
    copied();
    home.setup.done(&home.session, "desktop_click", paste.clone());
    home.first();
    // A menu can be used with the mouse and with keys.
    for (tool, args) in [
        ("desktop_click", paste.clone()),
        ("desktop_click", json!({ "x": 50, "y": 70, "window_id": 1 })),
        ("desktop_press", json!({ "window_id": 1, "combo": "enter" })),
        ("desktop_press", json!({ "window_id": 1, "combo": "p" })),
        ("desktop_type", json!({ "text": "p" })),
    ] {
        copied();
        let called = home.setup.call(&home.session, tool, args.clone());
        assert!(called.is_error && called.text.contains("nothing was pasted") && !called.text.contains("Tr0"), "{}", called.text);
        let done = |event: &Event| matches!(event, Event::Mouse(..) | Event::Key(..) | Event::Character(_));
        assert!(!home.setup.desktop.events().iter().any(done), "{tool} {args}");
        assert_eq!(home.change(|d| d.clipboard.clone()), None);
        home.setup.done(&home.session, tool, args);
    }
}

#[test]
fn a_secret_is_not_pasted_anywhere() {
    let home = bypass();
    for combo in ["ctrl+v", "shift+insert", "ctrl+shift+v"] {
        let press = || home.setup.call(&home.session, "desktop_press", json!({ "window_id": 1, "combo": combo }));
        home.setup.done(&home.session, "desktop_clipboard", json!({ "action": "set", "text": "Hello" }));
        assert!(!press().is_error);
        home.change(|d| (d.clipboard, _) = (Some(format!("it is {VALUE}")), d.events.clear()));
        let called = press();
        assert!(called.is_error && called.text.contains("nothing was pasted") && !called.text.contains("Tr0"), "{}", called.text);
        assert!(!home.setup.desktop.events().iter().any(|event| matches!(event, Event::Key(..))));
        assert_eq!(home.change(|d| d.clipboard.clone()), None);
    }
}

/// The part of a picture that is black, as left, top, right and bottom.
fn black(picture: &str) -> Option<[usize; 4]> {
    let bytes = STANDARD.decode(picture).unwrap();
    let mut reader = png::Decoder::new(std::io::Cursor::new(bytes)).read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    let size = info.line_size / info.width as usize;
    let dark = |at: &usize| pixels[at * size..at * size + 3] == [0; 3];
    let width = info.width as usize;
    let places = (0..pixels.len() / size).filter(dark).map(|at| [at % width, at / width, at % width + 1, at / width + 1]);
    places.reduce(|a, b| [a[0].min(b[0]), a[1].min(b[1]), a[2].max(b[2]), a[3].max(b[3])])
}

#[test]
fn pictures_cover_the_field_for_as_long_as_it_is_there() {
    let home = bypass();
    home.change(|d| d.frames = vec![200]);
    let look = || home.setup.done(&home.session, "desktop_screenshot", json!({ "window_id": 2 })).pictures.remove(0);
    assert_eq!(black(&look()), None);
    home.first();
    assert_eq!(black(&look()), Some([18, 98, 222, 122]));
    // The page shows it when its button is pressed.
    home.change(|d| d.elements.iter_mut().for_each(|(_, e)| e.states.password = false));
    assert_eq!(black(&look()), Some([18, 98, 222, 122]));
    let field = home.change(|d| d.elements.remove(d.elements.iter().position(|(_, e)| e.id == FIELD).unwrap()));
    assert_eq!(black(&look()), None);
    // The page comes back, in a window of its own.
    home.change(|d| {
        let browser = d.windows.iter().find(|w| w.id == WindowId(2)).unwrap().clone();
        d.windows.push(Window { id: WindowId(5), ..browser });
        d.elements.push((WindowId(5), Element { id: ElementId(60), ..field.1 }));
    });
    let look = || home.setup.done(&home.session, "desktop_screenshot", json!({ "window_id": 5 })).pictures.remove(0);
    assert_eq!(black(&look()), Some([18, 98, 222, 122]));
}

#[test]
fn a_video_never_shows_what_is_filled_in() {
    let home = bypass();
    let film = |window: u64| home.setup.call(&home.session, "record_start", json!({ "window_id": window, "name": window.to_string() }));
    let stop = || home.setup.done(&home.session, "record_stop", json!({}));

    assert!(!film(2).is_error);
    let error = home.refused(home.args("password", "Password"));
    assert!(error.contains("record_stop") && home.setup.user.questions().is_empty(), "{error}");
    stop();
    home.first();
    let refused = film(2);
    assert!(refused.is_error && refused.text.contains("nothing was recorded"), "{}", refused.text);
    let other = film(1);
    assert!(!other.is_error, "{}", other.text);
    assert!(!home.fill().is_error);
    stop();
}

#[test]
fn a_video_that_starts_while_the_user_answers_gets_nothing() {
    let home = bypass();
    let other = home.setup.open();
    let args = home.args("password", "Password");
    let error = thread::scope(|scope| {
        let waiting = scope.spawn(|| home.setup.refused(&home.session, "fill_secret", args));
        wait_for("the question", || !home.setup.user.questions().is_empty());
        home.setup.done(&other, "record_start", json!({ "window_id": 2, "name": "a" }));
        home.setup.user.answer(allow());
        waiting.join().unwrap()
    });
    assert!(error.contains("is being recorded") && error.contains("Nothing was filled in"), "{error}");
    home.is_untouched();
    home.setup.done(&other, "record_stop", json!({}));
}

#[test]
fn what_zerzura_keeps_is_closed_to_all_tools() {
    let home = bypass();
    let file = secrets::file(&home.setup.dir.join("config.json"));
    let file = file.display().to_string();
    for (tool, args) in [
        ("files_list", json!({ "path": file })),
        ("files_copy", json!({ "from": [file], "to": home.setup.dir.parent().unwrap() })),
        ("files_to_clipboard", json!({ "paths": [file] })),
        ("desktop_launch", json!({ "app": file })),
        ("desktop_launch", json!({ "app": "editor.exe", "args": [file] })),
    ] {
        let error = home.setup.refused(&home.session, tool, args.clone());
        assert!(error.starts_with("DENIED"), "{tool} {args}: {error}");
    }
    assert!(home.setup.desktop.events().iter().all(|event| !matches!(event, Event::Launch(_))));
}

#[test]
fn the_names_are_told_and_nothing_else() {
    let mut home = bypass();
    // Nothing is read from there anymore.
    fs::remove_dir_all(&home.folder).unwrap();
    let list = home.setup.done(&home.session, "secret_list", json!({})).text;
    assert_eq!(list, "\"Bank\": username, password, pin\n\"shop\": password");
    for (name, field, says) in [
        ("nope", "password", "There is no secret \"nope\". There is: \"Bank\", \"shop\"."),
        ("../bank", "password", "There is no secret"),
        ("bank.env", "password", "There is no secret"),
        ("bank", "token", "has no \"token\". It has: \"username\", \"password\", \"pin\"."),
        ("shop", "username", "has no \"username\". It has: \"password\"."),
    ] {
        home.setup.user.answer(allow());
        let args = json!({ "name": name, "field": field, "ref_id": home.setup.find(&home.session, 2, "Password") });
        let error = home.refused(args);
        assert!(error.contains(says) && error.contains("Nothing was filled in"), "{name}: {error}");
    }
    assert!(!home.fill().is_error);
    fs::remove_file(secrets::file(&home.setup.dir.join("config.json"))).unwrap();
    home.restart();
    assert!(home.setup.refused(&home.session, "secret_list", json!({})).contains("Unknown tool"));
}

#[test]
fn a_recipe_keeps_the_name_and_fills_in_the_value() {
    let home = bypass();
    home.first();
    let steps = json!([
        { "tool": "fill_secret", "name": "bank", "field": "password", "target": { "role": "textfield", "name": "Password" } },
    ]);
    let recipe = json!({ "name": "sign-in", "about": "Signs in", "app": "browser.exe", "steps": steps });
    home.setup.done(&home.session, "recipe_save", recipe);
    home.change(|d| d.elements.iter_mut().for_each(|(_, e)| e.value = if e.id == PAGE { SITE.into() } else { String::new() }));
    home.setup.done(&home.session, "recipe_run", json!({ "name": "sign-in" }));
    assert_eq!(home.value(), VALUE);
    // The seal of these tests hides nothing.
    fs::remove_file(secrets::file(&home.setup.dir.join("config.json"))).unwrap();
    let kept = everything_in(&home.setup.dir);
    assert!(kept.contains("sign-in") && !kept.contains("Tr0ub"), "{kept}");
}

fn everything_in(folder: &std::path::Path) -> String {
    let mut all = String::new();
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            all += &everything_in(&path);
        } else {
            let mut bytes = Vec::new();
            fs::File::open(&path).unwrap().read_to_end(&mut bytes).unwrap();
            all += &format!("{}\n{}\n", path.display(), String::from_utf8_lossy(&bytes));
        }
    }
    all
}

#[test]
fn a_window_with_more_rights_is_left_to_the_user_in_safe_mode() {
    let home = Home::new(json!({ "mode": "safe" }));
    let args = home.args("password", "Password");
    home.change(|d| d.windows.iter_mut().for_each(|w| w.elevated = true));
    assert!(home.setup.refused(&home.session, "fill_secret", args).contains("administrator"));
    home.is_untouched();
}
