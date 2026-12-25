//! Reading the whole text of a page, a document or a field.

mod common;

use common::Setup;
use serde_json::json;
use zerzura_core::fake::{element, rect};
use zerzura_core::platform::{ElementId, Role, WindowId};

/// The browser shows a page with this text.
fn page(setup: &Setup, text: &str) {
    setup.desktop.change(|d| {
        d.elements.retain(|(_, e)| e.id != ElementId(20));
        d.elements.push((WindowId(2), element(20, Role::Document, "News", rect(500, 70, 400, 200))));
        d.texts = vec![(ElementId(20), text.into())];
    });
}

#[test]
fn a_page_is_read_as_a_whole_and_nothing_is_touched() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| d.clipboard = Some("of the user".into()));
    page(&setup, "\r\nHeadlines\u{a0}today\u{200b}  \r\nItem\tPrice\r\rTea\t\u{fffc}12.500 \n\n");
    let expected = "window 2 browser.exe \"News\"\nHeadlines today\nItem\tPrice\n\nTea\t12.500";
    for args in [json!({ "window_id": 2 }), json!({ "app": "browser" })] {
        assert_eq!(setup.done(&session, "desktop_text", args).text, expected);
    }
    let shown = setup.find(&session, 2, "News");
    assert_eq!(setup.done(&session, "desktop_text", json!({ "ref_id": shown })).text, expected);
    assert!(setup.actions().is_empty() && setup.desktop.events().is_empty());
    assert_eq!(setup.desktop.change(|d| d.clipboard.clone()).unwrap(), "of the user");
    // It only looks, so it also works while somebody else uses the screen.
    let batch = json!([{ "tool": "desktop_text", "window_id": 2, "max_chars": 9 }, { "tool": "desktop_text", "window_id": 1 }]);
    let text = setup.done(&session, "desktop_batch", json!({ "steps": batch })).text;
    assert!(
        text.contains("1 desktop_text: window 2") && text.contains("Headlines\n\nNot shown") && text.contains("2 desktop_text"),
        "{text}"
    );
}

#[test]
fn a_long_text_comes_in_parts_that_fit_together() {
    let setup = Setup::new();
    let session = setup.open();
    let whole: String = (0..9_000).map(|n| format!("é{n} ")).collect();
    let whole = whole.trim_end();
    let total = whole.chars().count();
    page(&setup, whole);
    let read = |args| setup.done(&session, "desktop_text", args).text;
    let first = read(json!({ "window_id": 2 }));
    assert!(first.ends_with(&format!("\n\nNot shown: {} more characters. Go on with from: 20000.", total - 20_000)), "{first}");

    let (mut together, mut from) = (String::new(), 0);
    loop {
        let text = read(json!({ "window_id": 2, "from": from, "max_chars": 13_000 }));
        let text = text.split_once('\n').unwrap().1;
        let Some((part, note)) = text.split_once("\n\nNot shown: ") else {
            together += text;
            break;
        };
        together += part;
        from = note.rsplit_once("from: ").unwrap().1.trim_end_matches('.').parse().unwrap();
    }
    assert_eq!(together, whole);
    assert!(read(json!({ "window_id": 2, "from": total })).ends_with(&format!("The text has only {total} characters.")));
    assert!(!read(json!({ "window_id": 2, "max_chars": 100_000 })).contains("Not shown"));
    for args in
        [json!({ "max_chars": 0 }), json!({ "max_chars": 100_001 }), json!({ "from": -1 }), json!({ "ref_id": "@s1:e1", "window_id": 1 })]
    {
        assert!(setup.refused(&session, "desktop_text", args).starts_with("INVALID_ARGS"));
    }
}

#[test]
fn an_endless_text_says_that_there_is_more() {
    let setup = Setup::new();
    let session = setup.open();
    page(&setup, &"a ".repeat(1_100_000));
    let read = |from: usize| setup.done(&session, "desktop_text", json!({ "window_id": 2, "from": from })).text;
    let text = read(0);
    assert!(text.contains("Not shown: at least 1") && text.ends_with("Go on with from: 20000."), "{}", &text[text.len() - 90..]);
    assert!(read(1_990_000).contains("too long to read the rest"));
}

#[test]
fn without_a_text_as_one_piece_the_elements_are_read() {
    let setup = Setup::new();
    let session = setup.open();
    setup.desktop.change(|d| d.elements.iter_mut().find(|(_, e)| e.name == "Body").unwrap().1.value = "Dear Sir,".into());
    for more in [
        element(30, Role::Option, "Tea, 2 boxes", rect(10, 160, 200, 20)),
        element(31, Role::Text, "Tea", rect(12, 162, 40, 16)),
        element(32, Role::Text, "Dear", rect(12, 60, 40, 16)),
        element(33, Role::Image, "Logo", rect(300, 160, 40, 20)),
    ] {
        setup.add(1, more);
    }
    let read = |args| setup.done(&session, "desktop_text", args).text;
    // Labels of buttons are no text, and what an entry says is not said again.
    assert_eq!(read(json!({})), "window 1 editor.exe \"Letter\"\nDear Sir,\nReady\nTea, 2 boxes\nDear");
    setup.desktop.change(|d| d.texts = vec![(ElementId(2), " \n ".into())]);
    assert!(read(json!({})).contains("Dear Sir"), "an empty text is none");
    setup.desktop.change(|d| d.texts.clear());
    let of = |name: &str| read(json!({ "ref_id": setup.find(&session, 1, name) }));
    assert!(of("Tea, 2 boxes").ends_with("\nTea, 2 boxes") && of("Save").ends_with("\nSave"));
    setup.desktop.change(|d| d.elements.iter_mut().find(|(_, e)| e.name == "Body").unwrap().1.value.clear());
    setup.desktop.change(|d| d.elements.retain(|(_, e)| e.id != ElementId(32)));
    assert!(of("Body").ends_with("No text was found. desktop_read finds writing that is only drawn."));
    // Everything that was looked at is let go.
    let found = setup.desktop.change(|d| d.forgotten.contains(&ElementId(33)));
    assert!(found);
}

#[test]
fn a_password_and_a_window_that_does_not_answer_give_nothing() {
    let setup = Setup::new();
    let session = setup.open();
    let mut field = element(21, Role::TextField, "Password", rect(520, 100, 200, 20));
    (field.states.password, field.value) = (true, "hunter2hunter2".into());
    setup.add(2, field);
    let password = setup.find(&session, 2, "Password");
    let refused = setup.refused(&session, "desktop_text", json!({ "ref_id": password }));
    assert!(refused.starts_with("DENIED"), "{refused}");
    let text = setup.done(&session, "desktop_text", json!({ "window_id": 2 })).text;
    assert!(!text.contains("hunter2") && text.contains("Sports"), "{text}");
    setup.desktop.change(|d| d.unreadable = true);
    assert!(setup.refused(&session, "desktop_text", json!({ "window_id": 2 })).contains("does not answer"));
    setup.desktop.change(|d| (d.unreadable, d.own) = (false, vec![WindowId(2)]));
    assert!(setup.refused(&session, "desktop_text", json!({ "window_id": 2 })).starts_with("DENIED"));
}
