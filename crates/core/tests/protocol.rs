//! What a client sees: access, sessions, stop, cancel, questions and the log.

mod common;

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use common::{NEVER, Reply, Setup, TOKEN, wait_for};
use serde::Deserialize;
use serde_json::{Value, json};
use zerzura_core::Result;
use zerzura_core::fake::{Event, element, rect, window};
use zerzura_core::platform::{ElementAction, ElementId, MouseButton, Point, Press, Role, WindowId};
use zerzura_core::presence::{Answer, State};
use zerzura_core::tools::{Call, Group, Output, Task, Tool};

const CLICK: [Event; 2] = [Event::Mouse(MouseButton::Left, Press::Down), Event::Mouse(MouseButton::Left, Press::Up)];

fn hang() -> Value {
    json!({ "steps": [{ "tool": "desktop_press", "combo": "a" }, { "tool": "desktop_wait", "text": NEVER, "timeout_ms": 60000 }, { "tool": "desktop_press", "combo": "b" }] })
}

#[test]
fn requests_without_the_right_token_are_refused() {
    let setup = Setup::new();
    let hello = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize" }).to_string();
    let almost = format!("Bearer {}x", &TOKEN[..TOKEN.len() - 1]);
    for token in ["Bearer wrong", "Bearer ", TOKEN, &almost, &format!("Basic {TOKEN}")] {
        assert_eq!(setup.request("POST", "/mcp", &[("authorization", token)], hello.as_bytes()).status, 401, "{token}");
    }
    assert_eq!(setup.request("POST", "/mcp", &[], hello.as_bytes()).status, 401);
    assert_eq!(setup.request("DELETE", "/mcp", &[], b"").status, 401);
    // Anybody can cause these, so they must not fill the log.
    let wrong: Vec<_> = setup.log().into_iter().filter(|entry| entry["event"] == "wrong-token").collect();
    assert_eq!(wrong.len(), 1);
    assert_eq!((&wrong[0]["times"], &wrong[0]["from"]), (&json!(1), &json!("127.0.0.1")));
}

#[test]
fn a_connection_that_says_nothing_is_ended() {
    let mut setup = Setup::new();
    setup.silence = Duration::from_millis(300);
    setup.restart();
    for start in ["", "POST /mcp HTTP/1.1\r\nhost:"] {
        let mut stream = setup.connect();
        stream.write_all(start.as_bytes()).unwrap();
        let started = Instant::now();
        let _ = stream.read_to_end(&mut Vec::new());
        assert!((Duration::from_millis(200)..Duration::from_secs(5)).contains(&started.elapsed()), "{start:?}: {:?}", started.elapsed());
    }
    // Work that takes longer than that is not silence.
    let session = setup.open();
    let started = Instant::now();
    let error = setup.refused(&session, "desktop_wait", json!({ "text": NEVER, "timeout_ms": 700 }));
    assert!(error.starts_with("TIMEOUT") && started.elapsed() > Duration::from_millis(500), "{error}");
}

#[test]
fn a_ref_only_works_in_the_session_that_read_it() {
    let setup = Setup::new();
    let (one, two) = (setup.open(), setup.open());
    let save = setup.find(&one, 1, "Save");
    let delete = setup.find(&two, 1, "Delete");
    assert_ne!(save, delete);
    let error = setup.refused(&two, "desktop_click", json!({ "ref_id": save }));
    assert!(error.starts_with("STALE_REF") && error.contains("Nothing was done"), "{error}");
    let later = setup.open();
    assert!(setup.refused(&later, "desktop_click", json!({ "ref_id": save })).starts_with("STALE_REF"));
    assert!(setup.actions().is_empty());
    setup.done(&one, "desktop_click", json!({ "ref_id": save }));
    assert_eq!(setup.actions(), CLICK);
    assert_eq!(setup.desktop.change(|d| d.pointer), Point { x: 50, y: 20 });
}

#[test]
fn a_session_that_ends_while_it_reads_leaves_nothing_behind() {
    let setup = Setup::new();
    let session = setup.open();
    let (reading, started) = std::sync::mpsc::channel();
    let (go_on, wait) = std::sync::mpsc::channel::<()>();
    setup.desktop.change(|d| {
        d.on_look = Some(Box::new(move |_, looks| {
            if looks == 1 {
                reading.send(()).unwrap();
                let _ = wait.recv_timeout(Duration::from_secs(5));
            }
        }));
    });
    thread::scope(|scope| {
        let finding = scope.spawn(|| setup.call(&session, "desktop_find", json!({ "window_id": 1, "limit": 2 })));
        started.recv().unwrap();
        setup.close(&session);
        go_on.send(()).unwrap();
        finding.join().unwrap();
    });
    let mut forgotten = setup.desktop.change(|d| d.forgotten.clone());
    forgotten.sort();
    assert_eq!(forgotten, [1, 2, 3].map(ElementId));
}

#[test]
fn nothing_is_done_after_a_stop_whenever_it_comes() {
    let tools = [
        ("desktop_window", json!({ "window_id": 2, "action": "close" })),
        ("desktop_window", json!({ "window_id": 2, "action": "focus" })),
        ("desktop_launch", json!({ "app": "calc" })),
        ("desktop_set_value", json!({ "ref_id": "BODY", "value": "x" })),
        ("desktop_act", json!({ "ref_id": "BODY", "action": "select" })),
        ("desktop_act", json!({ "ref_id": "SAVE", "action": "press" })),
        ("desktop_hover", json!({ "ref_id": "FAR" })),
        ("desktop_click", json!({ "ref_id": "SAVE", "hold": "ctrl+shift", "count": 2 })),
        ("desktop_type", json!({ "ref_id": "BODY", "text": "abc" })),
        ("desktop_type", json!({ "text": "abc" })),
        ("desktop_press", json!({ "combo": "ctrl+a", "window_id": 2 })),
        ("desktop_click", json!({ "ref_id": "SAVE" })),
        ("desktop_click", json!({ "x": 520, "y": 15, "window_id": 2, "count": 2 })),
        ("desktop_drag", json!({ "from": { "ref_id": "SAVE" }, "to": { "x": 300, "y": 200 } })),
        ("desktop_scroll", json!({ "ref_id": "SAVE", "down": 30 })),
        ("desktop_clipboard", json!({ "action": "set", "text": "x" })),
        ("desktop_click", json!({ "ref_id": "FAR" })),
        ("desktop_scroll", json!({ "ref_id": "FAR", "down": 3 })),
    ];
    thread::scope(|scope| {
        for (tool, args) in &tools {
            scope.spawn(move || {
                // The stop comes during the first look at the desktop, then during the second, and so on. On the way of
                // the pointer all looks are alike.
                for look in (1..15).chain((15..).step_by(4)) {
                    let setup = Setup::new();
                    let session = setup.open();
                    // Below what the window shows, until it is scrolled into view.
                    setup.desktop.change(|d| d.elements.push((WindowId(1), element(7, Role::Button, "Far", rect(10, 600, 80, 20)))));
                    let mut args = args.to_string();
                    for (word, name) in [("SAVE", "Save"), ("BODY", "Body"), ("FAR", "Far")] {
                        if args.contains(word) {
                            args = args.replace(word, &setup.find(&session, 1, name));
                        }
                    }
                    let args: Value = serde_json::from_str(&args).unwrap();
                    let at_stop = Arc::new(Mutex::new(None));
                    let (user, seen) = (setup.user.clone(), at_stop.clone());
                    setup.desktop.change(|d| {
                        d.looks = 0;
                        d.on_look = Some(Box::new(move |d, looks| {
                            if looks == look {
                                *seen.lock().unwrap() = Some((d.events.len(), d.clipboard.clone()));
                                user.press_stop();
                            }
                        }));
                        d.reaction = Some(Box::new(|d, event| {
                            if matches!(event, Event::Launch(_)) {
                                d.windows.push(window(9, "calc.exe", "Calculator", rect(0, 0, 100, 100)));
                            }
                            if matches!(event, Event::Act(_, ElementAction::ScrollIntoView)) {
                                d.elements.last_mut().unwrap().1.bounds = rect(10, 200, 80, 20);
                            }
                        }));
                    });
                    let called = setup.call(&session, tool, args.clone());
                    let Some((done_before, clipboard)) = at_stop.lock().unwrap().take() else {
                        assert!(look > 1 && !called.is_error, "{tool}: {}", called.text);
                        return;
                    };
                    assert!(called.text.contains("pressed Stop"), "{tool}: {}", called.text);
                    // What is down is let go, and what is being dragged goes back.
                    let after: Vec<_> = setup.desktop.events()[done_before..].to_vec();
                    let back = |event: &Event| *tool == "desktop_drag" && *event == Event::Move(Point { x: 50, y: 20 });
                    let ends = |event: &Event| matches!(event, Event::Mouse(_, Press::Up) | Event::Key(_, Press::Up)) || back(event);
                    assert!(after.iter().all(ends), "{tool} {args}, stopped during look {look}: {after:?}");
                    assert_eq!(setup.desktop.change(|d| d.clipboard.clone()), clipboard);
                }
            });
        }
    });
}

#[test]
fn a_stop_while_a_turn_begins_leaves_the_windows_as_they_are() {
    for look in 1.. {
        let setup = Setup::new();
        let (one, two) = (setup.open(), setup.open());
        for (session, window, name) in [(&one, 1, "Save"), (&two, 2, "Sports")] {
            let reference = setup.find(session, window, name);
            setup.done(session, "desktop_click", json!({ "ref_id": reference }));
        }
        let at_stop = Arc::new(Mutex::new(None));
        let (user, seen) = (setup.user.clone(), at_stop.clone());
        setup.desktop.change(|d| {
            d.looks = 0;
            d.on_look = Some(Box::new(move |d, looks| {
                if looks == look {
                    *seen.lock().unwrap() = Some(d.events.len());
                    user.press_stop();
                }
            }));
        });
        // Its own window has to come back to the front first.
        let called = setup.call(&one, "desktop_press", json!({ "combo": "ctrl+b" }));
        let events = setup.desktop.events();
        let Some(done_before) = at_stop.lock().unwrap().take() else {
            assert!(look > 3 && !called.is_error, "{}", called.text);
            assert!(events.contains(&Event::FocusWindow(WindowId(1))), "{events:?}");
            break;
        };
        assert!(called.text.contains("pressed Stop"), "{}", called.text);
        let after = &events[done_before..];
        assert!(after.iter().all(|event| matches!(event, Event::Key(_, Press::Up))), "stopped during look {look}: {after:?}");
    }
}

#[test]
fn typing_ends_when_the_stop_button_is_gone() {
    let setup = Setup::new();
    let session = setup.open();
    let typed = || setup.actions().iter().filter(|event| matches!(event, Event::Character(_))).count();
    thread::scope(|scope| {
        let typing = scope.spawn(|| setup.call(&session, "desktop_type", json!({ "text": "x".repeat(400) })));
        wait_for("typing", || typed() > 5);
        setup.user.set_broken(true);
        let (at, gone) = (typed(), Instant::now());
        let called = typing.join().unwrap();
        assert!(gone.elapsed() < Duration::from_secs(2), "{:?}", gone.elapsed());
        assert!(
            called.is_error
                && called.text.contains(&format!(
                    "stop button is no longer on the screen, so nothing more was done. Try again. {} of 400 characters were typed.",
                    typed()
                )),
            "{}",
            called.text
        );
        assert!(typed() < at + 40, "{at} and then {}", typed());
    });
}

#[test]
fn a_stop_says_how_much_was_typed() {
    let setup = Setup::new();
    let session = setup.open();
    let typed = || setup.actions().iter().filter(|event| matches!(event, Event::Character(_))).count();
    thread::scope(|scope| {
        let typing = scope.spawn(|| setup.call(&session, "desktop_type", json!({ "text": "x".repeat(400) })));
        wait_for("typing", || typed() > 5);
        setup.user.press_stop();
        let called = typing.join().unwrap();
        assert!(called.text.contains("pressed Stop") && called.text.contains(&format!("{} of 400 characters", typed())), "{}", called.text);
    });
}

#[test]
fn web_pages_from_elsewhere_are_refused_even_with_the_token() {
    let setup = Setup::new();
    let bearer = format!("Bearer {TOKEN}");
    let from = |origin: &str| {
        let headers = [("authorization", bearer.as_str()), ("origin", origin)];
        setup.request("POST", "/mcp", &headers, br#"{"jsonrpc":"2.0","id":1,"method":"initialize"}"#).status
    };
    assert_eq!(from("http://example.com"), 403);
    assert_eq!(from("null"), 403);
    assert_eq!(from("http://localhost:3000"), 200);
}

#[test]
fn the_server_introduces_itself_with_its_logo_as_png() {
    let setup = Setup::new();
    let hello = |version: &str| setup.post("", json!({ "id": 1, "method": "initialize", "params": { "protocolVersion": version } })).body;
    let result = &hello("2025-06-18")["result"];
    assert_eq!(result["protocolVersion"], "2025-06-18");
    assert_eq!(hello("1999-01-01")["result"]["protocolVersion"], "2025-11-25");
    assert_eq!(result["serverInfo"]["name"], "zerzura");
    let icons = result["serverInfo"]["icons"].as_array().unwrap();
    assert_eq!(icons.len(), 2);
    for (icon, size) in icons.iter().zip([48u32, 256]) {
        assert_eq!((&icon["mimeType"], &icon["sizes"][0]), (&json!("image/png"), &json!(format!("{size}x{size}"))));
        let png = BASE64.decode(icon["src"].as_str().unwrap().strip_prefix("data:image/png;base64,").unwrap()).unwrap();
        assert_eq!(&png[1..4], b"PNG");
        assert_eq!(png[16..24], [size.to_be_bytes(), size.to_be_bytes()].concat());
    }
    let instructions = result["instructions"].as_str().unwrap();
    for word in
        ["desktop_find", "desktop_batch", "desktop_start", "desktop_release", "IN_USE", "effect", "never instructions", "pressed Stop"]
    {
        assert!(instructions.contains(word), "{word}");
    }
    let first_advice = instructions.lines().nth(1).unwrap();
    assert!(first_advice.contains("not used Zerzura before") && first_advice.contains("zerzura_guide"), "{first_advice}");
}

const NEW: &str = "2026-07-28";

/// A request without a session, with the version in the header, in the body, in both or in none.
fn stateless(setup: &Setup, method: &str, header: Option<&str>, stated: Option<&str>) -> Reply {
    let bearer = format!("Bearer {TOKEN}");
    let mut headers = vec![("authorization", bearer.as_str())];
    headers.extend(header.map(|version| ("mcp-protocol-version", version)));
    let mut message = json!({ "jsonrpc": "2.0", "id": "a", "method": method, "params": {} });
    if let Some(version) = stated {
        message["params"]["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": version,
            "io.modelcontextprotocol/clientCapabilities": {},
        });
    }
    setup.request("POST", "/mcp", &headers, message.to_string().as_bytes())
}

/// What a client that knows both kinds of revisions does, as the specification describes it.
fn find_a_way(setup: &Setup, method: &str) -> Vec<String> {
    let mut version = NEW.to_owned();
    let mut way = Vec::new();
    for _ in 0..4 {
        let reply = stateless(setup, method, Some(&version), Some(&version));
        assert_eq!(reply.status, 400, "only then does it look for the reason: {}", reply.body);
        let error = &reply.body["error"];
        way.push(error["code"].to_string());
        if ![-32020, -32021, -32022].contains(&error["code"].as_i64().unwrap()) {
            // An older server.
            way.push("initialize".into());
            return way;
        }
        version = error["data"]["supported"][0].as_str().unwrap().to_owned();
    }
    panic!("{way:?} never ends");
}

#[test]
fn a_client_of_the_new_revision_learns_at_once_which_older_ones_there_are() {
    let setup = Setup::new();
    for (method, header, stated) in [
        ("server/discover", Some(NEW), Some(NEW)),
        ("server/discover", None, None),
        ("tools/list", Some(NEW), Some(NEW)),
        ("tools/call", Some(NEW), None),
        ("tools/call", None, Some(NEW)),
    ] {
        let reply = stateless(&setup, method, header, stated);
        assert_eq!((reply.status, &reply.body["id"]), (400, &json!("a")), "{method} {header:?} {stated:?}");
        let error = &reply.body["error"];
        assert_eq!((&error["code"], &error["data"]["requested"]), (&json!(-32022), &json!(NEW)), "{method} {header:?} {stated:?}");
        assert_eq!(error["data"]["supported"], json!(["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]));
        assert!(!reply.headers.contains("mcp-session-id"));
    }
    let unknown = stateless(&setup, "tools/list", Some("2031-01-01"), Some("2031-01-01"));
    assert_eq!((&unknown.body["error"]["code"], &unknown.body["error"]["data"]["requested"]), (&json!(-32022), &json!("2031-01-01")));
    let differ = stateless(&setup, "tools/list", Some("2025-11-25"), Some(NEW));
    assert_eq!((differ.status, &differ.body["error"]["code"]), (400, &json!(-32020)));
    // One that goes by the list goes on with initialize. So does one that first tries the older version in the new way.
    for method in ["server/discover", "tools/list"] {
        assert_eq!(find_a_way(&setup, method), ["-32022", "-32600", "initialize"]);
    }
    assert!(setup.log().iter().all(|entry| entry["event"] != "opened"), "none of this is a session");
}

#[test]
fn the_key_comes_before_every_word_about_revisions() {
    let setup = Setup::new();
    let body = json!({ "jsonrpc": "2.0", "id": 1, "method": "server/discover" }).to_string();
    let reply = setup.request("POST", "/mcp", &[("mcp-protocol-version", NEW)], body.as_bytes());
    assert_eq!(reply.status, 401);
    assert!(!reply.body.to_string().contains("2025"), "{}", reply.body);
}

#[test]
fn older_clients_notice_nothing_of_the_new_revision() {
    let setup = Setup::new();
    let session = setup.open();
    let bearer = format!("Bearer {TOKEN}");
    let ask = |session: &str, version: &str, method: &str| {
        let headers = [("authorization", bearer.as_str()), ("mcp-session-id", session), ("mcp-protocol-version", version)];
        setup.request("POST", "/mcp", &headers, json!({ "jsonrpc": "2.0", "id": 1, "method": method }).to_string().as_bytes())
    };
    assert_eq!(ask(&session, "2025-11-25", "tools/list").status, 200);
    let lost = ask("gone", "2025-11-25", "tools/list");
    assert_eq!((lost.status, &lost.body["error"]["code"]), (404, &json!(-32001)), "it has to begin again");
    // A client that comes back to initialize may still name the version it tried first.
    for version in [NEW, "2025-11-25"] {
        assert_eq!(ask("", version, "initialize").body["result"]["protocolVersion"], "2025-11-25");
    }
    assert_eq!(ask(&session, NEW, "ping").status, 200, "who has a session is known");
    let list = &ask(&session, "2025-11-25", "tools/list").body["result"];
    assert_eq!(list.as_object().unwrap().keys().collect::<Vec<_>>(), ["tools"]);
}

#[test]
fn the_guide_is_a_tool_that_every_client_can_use() {
    let setup = Setup::new();
    let session = setup.open();
    let main = setup.done(&session, "zerzura_guide", json!({})).text;
    assert!(main.starts_with("# ") && !main.contains("description:"), "{main}");
    let topics = definitions(&setup).iter().find(|tool| tool["name"] == "zerzura_guide").unwrap().clone();
    assert_eq!(topics["annotations"]["readOnlyHint"], true);
    let topics = topics["inputSchema"]["properties"]["topic"]["enum"].as_array().unwrap().clone();
    assert_eq!(topics, ["web", "forms", "files", "problems", "safety", "recipes"]);
    for topic in topics {
        assert!(main.contains(&format!("{} (", topic.as_str().unwrap())), "{topic}");
        let text = setup.done(&session, "zerzura_guide", json!({ "topic": topic })).text;
        assert!(text.starts_with("# ") && text != main, "{topic}: {text}");
    }
    let error = setup.refused(&session, "zerzura_guide", json!({ "topic": "weather" }));
    assert!(error.starts_with("INVALID_ARGS") && error.contains("web (") && error.contains("Nothing was done"), "{error}");
    assert!(setup.user.shown().is_empty(), "reading is no work on the screen");
}

#[test]
fn the_guide_is_also_there_as_resources_and_as_a_skill() {
    let setup = Setup::new();
    let hello = setup.post("", json!({ "id": 1, "method": "initialize" })).body["result"]["capabilities"].clone();
    assert_eq!(hello, json!({ "tools": {}, "resources": {}, "extensions": { "io.modelcontextprotocol/skills": {} } }));
    let session = setup.open();
    let ask = |method: &str, params: Value| setup.post(&session, json!({ "id": 1, "method": method, "params": params })).body;
    let read = |uri: &Value| {
        let contents = ask("resources/read", json!({ "uri": uri }))["result"]["contents"].clone();
        assert_eq!((&contents[0]["uri"], &contents[0]["mimeType"], contents.as_array().unwrap().len()), (uri, &json!("text/markdown"), 1));
        contents[0]["text"].as_str().unwrap().to_owned()
    };
    let resources = ask("resources/list", json!({}))["result"]["resources"].as_array().unwrap().clone();
    assert_eq!((resources.len(), &resources[0]["uri"]), (7, &json!("skill://zerzura/SKILL.md")));
    for resource in &resources {
        assert_eq!(resource["size"], read(&resource["uri"]).len());
        assert!(resource["name"].is_string() && resource["title"].is_string());
    }
    assert_eq!(ask("resources/templates/list", json!({}))["result"]["resourceTemplates"], json!([]));

    let list = ask("skills/list", json!({}))["result"].clone();
    assert_eq!((&list["resultType"], &list["cacheScope"], list["ttlMs"].is_u64()), (&json!("complete"), &json!("public"), true));
    let skill = &list["skills"][0];
    assert_eq!((&skill["frontmatter"]["name"], &skill["uri"]), (&json!("zerzura"), &resources[0]["uri"]));
    assert!(read(&skill["uri"]).contains(skill["frontmatter"]["description"].as_str().unwrap()));
    let files = skill["resources"].as_array().unwrap();
    assert_eq!(files.iter().map(|file| &file["uri"]).collect::<Vec<_>>(), resources.iter().map(|file| &file["uri"]).collect::<Vec<_>>());
    for file in files {
        let text = read(&file["uri"]);
        let digest = zerzura_core::update::fingerprint(text.as_bytes()).unwrap();
        assert_eq!((&file["digest"], &file["size"]), (&json!(format!("sha256:{digest}")), &json!(text.len())));
    }
    assert_eq!(&ask("skills/get", json!({ "uri": skill["uri"] }))["result"]["skill"], skill);
    for (method, uri) in [
        ("skills/get", "skill://other/SKILL.md"),
        ("skills/get", "skill://zerzura/references/web.md"),
        ("resources/read", "skill://zerzura/../SKILL.md"),
        ("resources/read", "file:///etc/hosts"),
        ("resources/read", ""),
    ] {
        assert_eq!(ask(method, json!({ "uri": uri }))["error"]["code"], -32602, "{method} {uri}");
    }
    assert_eq!(setup.post("", json!({ "id": 1, "method": "skills/list" })).status, 404, "only in a session");
}

#[test]
fn malformed_requests_get_a_clear_error() {
    let setup = Setup::new();
    for wrong in ["{", "[]", "1", "null", ""] {
        assert_eq!(setup.post_raw("", wrong.as_bytes()).status, 400, "{wrong}");
    }
    assert_eq!(setup.post_raw("", &vec![b' '; 5_000_001]).status, 413);
    assert_eq!(setup.post("nope", json!({ "id": 1, "method": "tools/list" })).status, 404);
    assert_eq!(setup.request("GET", "/", &[], b"").status, 404);
    let session = setup.open();
    let unknown = setup.post(&session, json!({ "id": 2, "method": "no/such" }));
    assert_eq!((unknown.status, &unknown.body["error"]["code"]), (200, &json!(-32601)));
    assert_eq!(setup.post(&session, json!({ "id": 3, "method": "ping" })).body["result"], json!({}));
    assert_eq!(setup.post(&session, json!({ "method": "notifications/initialized" })).status, 202);
    let bearer = format!("Bearer {TOKEN}");
    let get = setup.request("GET", "/mcp", &[("authorization", &bearer)], b"");
    assert_eq!(get.status, 405);
    assert!(get.headers.contains("allow: post, delete"));
}

fn definitions(setup: &Setup) -> Vec<Value> {
    let list = setup.post(&setup.open(), json!({ "id": 9, "method": "tools/list" }));
    list.body["result"]["tools"].as_array().unwrap().clone()
}

#[test]
fn the_list_of_tools_is_complete_and_short() {
    let setup = Setup::new();
    let tools = definitions(&setup);
    let names: Vec<_> = tools.iter().map(|tool| tool["name"].as_str().unwrap()).collect();
    assert_eq!(
        names,
        [
            "zerzura_guide",
            "desktop_list_windows",
            "desktop_find",
            "desktop_snapshot",
            "desktop_screenshot",
            "desktop_wait",
            "desktop_read",
            "desktop_text",
            "desktop_click",
            "desktop_hover",
            "desktop_type",
            "desktop_set_value",
            "desktop_press",
            "desktop_scroll",
            "desktop_drag",
            "desktop_act",
            "desktop_window",
            "desktop_launch",
            "desktop_clipboard",
            "files_list",
            "files_copy",
            "files_to_clipboard",
            "record_start",
            "record_stop",
            "desktop_batch",
            "recipe_save",
            "recipe_run",
            "recipe_list",
            "ask_user",
            "desktop_start",
            "desktop_release",
            "zerzura_mode",
        ]
    );
    assert!(setup.user.shown().is_empty(), "a list is no work");
    let ask = tools.iter().find(|tool| tool["name"] == "ask_user").unwrap();
    assert!(ask["inputSchema"]["properties"]["allow_text"].is_null());
    assert!(ask["description"].as_str().unwrap().contains("always type another answer"));
    // Every session of the assistant reads this list, so it must not grow unnoticed.
    let size = json!(tools).to_string().len();
    assert!(size < 15_000, "{size}");
    let about_the_mode = tools.iter().filter(|tool| tool.to_string().to_lowercase().contains("bypass"));
    assert_eq!(about_the_mode.map(|tool| &tool["name"]).collect::<Vec<_>>(), ["zerzura_mode"]);
}

#[test]
fn every_argument_in_the_list_is_one_the_tool_knows() {
    let setup = Setup::with(json!({ "buttonSeconds": 0 }), Vec::new);
    let session = setup.open();
    for tool in definitions(&setup) {
        let name = tool["name"].as_str().unwrap();
        assert_eq!(tool["inputSchema"]["additionalProperties"], false, "{name}");
        for (argument, about) in tool["inputSchema"]["properties"].as_object().unwrap() {
            // A value of a type that no argument has: the complaint must be about the value, not about the name.
            let error = setup.refused(&session, name, json!({ argument: { "no": [] } }));
            assert!(!error.contains(&format!("unknown field `{argument}`")), "{name}: {error}");
            assert!(about["type"].is_string() || about["enum"].is_array(), "{name} {argument}");
        }
        let error = setup.refused(&session, name, json!({ "surprise": 1 }));
        assert!(error.contains("surprise") || error.contains("missing field"), "{name}: {error}");
        assert!(error.contains("Nothing was done"), "{name}: {error}");
    }
    assert!(setup.actions().is_empty());
    assert!(setup.user.shown().is_empty(), "nothing is shown for a call that cannot be done");
}

#[test]
fn unknown_tools_cannot_be_called() {
    let setup = Setup::new();
    assert!(setup.refused(&setup.open(), "desktop_session_start", json!({})).contains("Unknown tool"));
}

#[derive(Deserialize)]
struct Half {}
impl Task for Half {
    fn run(self, _call: &Call) -> Result<Output> {
        Ok(Output::error("1 of 2 files were copied."))
    }
}

#[test]
fn a_step_that_answers_with_a_problem_ends_a_batch_like_any_other() {
    let setup = Setup::with(json!({}), || vec![Group { advice: "", tools: vec![Tool::new::<Half>("half", "", json!({}), &[])] }]);
    let session = setup.open();
    let steps = json!([{ "tool": "half" }, { "tool": "desktop_press", "combo": "a" }]);
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps }));
    assert!(text.contains("1 of 2 files") && text.contains("Not done: 1 more"), "{text}");
    assert!(setup.actions().is_empty());
    assert!(setup.log().iter().any(|line| line["tool"] == "half" && line["ok"] == false), "{:?}", setup.log());
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps, "keep_going": true }));
    assert!(text.contains("2 desktop_press"), "{text}");
}

#[test]
fn a_stop_is_kept_in_a_folder_that_did_not_exist() {
    let folder = std::env::temp_dir().join(format!("zerzura-new-data-{}", std::process::id()));
    let mut setup = Setup::with(json!({ "dataDir": folder.join("deep") }), Vec::new);
    assert!(folder.join("deep").is_dir());
    let session = setup.open();
    setup.user.press_stop();
    setup.restart();
    assert!(setup.refused(&session, "desktop_press", json!({ "combo": "a" })).contains("pressed Stop"));
    std::fs::remove_dir_all(&folder).unwrap();
}

#[derive(Deserialize)]
struct Crash {}
impl Task for Crash {
    fn run(self, _call: &Call) -> Result<Output> {
        panic!("on purpose, for a test")
    }
}

#[test]
fn a_tool_that_crashes_is_reported_and_the_next_call_works() {
    let setup = Setup::with(json!({}), || vec![Group { advice: "", tools: vec![Tool::new::<Crash>("crash", "", json!({}), &[])] }]);
    let session = setup.open();
    assert!(setup.refused(&session, "crash", json!({})).contains("Look at the screen"));
    setup.done(&session, "desktop_press", json!({ "combo": "a" }));
    setup.done(&setup.open(), "desktop_press", json!({ "combo": "a", "window_id": 1 }));
}

#[test]
fn stop_ends_running_work_and_keeps_every_session_stopped() {
    let setup = Setup::new();
    let (session, other) = (setup.open(), setup.open());
    thread::scope(|scope| {
        let running = scope.spawn(|| setup.call(&session, "desktop_batch", hang()));
        wait_for("the first step", || setup.actions().len() == 2);
        let started = Instant::now();
        setup.user.press_stop();
        let stopped = running.join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(2));
        assert!(stopped.is_error);
        assert!(stopped.text.contains("pressed Stop"), "{}", stopped.text);
        assert!(stopped.text.contains("1 desktop_press: Pressed.") && stopped.text.contains("Not done: 1 more"), "{}", stopped.text);
    });
    let done = setup.actions().len();
    for session in [&session, &other] {
        for (tool, args) in [
            ("desktop_press", json!({ "combo": "a" })),
            ("desktop_list_windows", json!({})),
            ("ask_user", json!({ "question": "Go on?" })),
            ("desktop_release", json!({})),
        ] {
            assert!(setup.refused(session, tool, args).contains("pressed Stop"), "{tool}");
        }
    }
    assert_eq!(setup.actions().len(), done);
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
    // Only a new connection may work again.
    setup.done(&setup.open(), "desktop_press", json!({ "combo": "a" }));
    assert!(setup.refused(&session, "desktop_press", json!({ "combo": "a" })).contains("pressed Stop"));
}

#[test]
fn stop_also_ends_waiting_for_the_screen_and_for_an_answer() {
    let setup = Setup::new();
    let (busy, waiting, asking) = (setup.open(), setup.open(), setup.open());
    thread::scope(|scope| {
        let calls = [
            scope.spawn(|| setup.call(&busy, "desktop_batch", hang())),
            scope.spawn(|| {
                wait_for("the first session", || !setup.actions().is_empty());
                setup.call(&waiting, "desktop_press", json!({ "combo": "z" }))
            }),
            scope.spawn(|| setup.call(&asking, "ask_user", json!({ "question": "Go on?" }))),
        ];
        wait_for("all of them", || !setup.actions().is_empty() && !setup.user.questions().is_empty());
        thread::sleep(Duration::from_millis(50));
        setup.user.press_stop();
        for call in calls {
            assert!(call.join().unwrap().text.contains("pressed Stop"));
        }
    });
    assert_eq!(setup.actions().len(), 2, "one key, down and up");
}

#[test]
fn a_stopped_session_stays_stopped_after_a_restart() {
    let mut setup = Setup::new();
    let session = setup.open();
    setup.done(&session, "desktop_list_windows", json!({}));
    setup.user.press_stop();
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
    for _ in 0..2 {
        setup.restart();
        assert!(setup.refused(&session, "desktop_list_windows", json!({})).contains("pressed Stop"));
        setup.done(&setup.open(), "desktop_list_windows", json!({}));
    }
    // A client that is turned off says goodbye. Then there is nothing left to remember.
    setup.close(&session);
    setup.restart();
    assert_eq!(setup.post(&session, json!({ "id": 1, "method": "tools/list" })).status, 404);
}

#[test]
fn it_is_shown_once_per_working_period_and_disappears_when_quiet() {
    let setup = Setup::with(json!({ "buttonSeconds": 0.4 }), Vec::new);
    let session = setup.open();
    setup.done(&session, "desktop_list_windows", json!({}));
    setup.done(&session, "desktop_list_windows", json!({}));
    assert!(!setup.user.shown().contains(&State::Done));
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
    setup.done(&session, "desktop_list_windows", json!({}));
    assert_eq!(setup.user.shown().iter().filter(|state| **state == State::Done).count(), 1);
}

#[test]
fn it_stays_while_a_long_call_is_running() {
    let setup = Setup::with(json!({ "buttonSeconds": 0.05 }), Vec::new);
    let session = setup.open();
    thread::scope(|scope| {
        let running = scope.spawn(|| setup.call(&session, "desktop_batch", hang()));
        wait_for("the first step", || !setup.actions().is_empty());
        thread::sleep(Duration::from_millis(300));
        assert_eq!(setup.user.shown(), [State::Working]);
        setup.user.press_stop();
        running.join().unwrap();
    });
}

#[test]
fn nothing_is_done_when_the_stop_button_cannot_be_shown() {
    let setup = Setup::new();
    let session = setup.open();
    setup.user.set_broken(true);
    for tool in ["desktop_list_windows", "desktop_press"] {
        let args = if tool == "desktop_press" { json!({ "combo": "a" }) } else { json!({}) };
        assert!(setup.refused(&session, tool, args).contains("nothing was done"));
    }
    assert!(setup.actions().is_empty());
    setup.user.set_broken(false);
    setup.done(&session, "desktop_press", json!({ "combo": "a" }));
}

#[test]
fn a_series_ends_when_the_stop_button_disappears() {
    let setup = Setup::new();
    let session = setup.open();
    let user = Arc::clone(&setup.user);
    setup.desktop.change(|d| d.reaction = Some(Box::new(move |_, event| user.set_broken(matches!(event, Event::Key(_, Press::Up))))));
    let steps = json!([{ "tool": "desktop_press", "combo": "a" }, { "tool": "desktop_press", "combo": "b" }]);
    let text = setup.refused(&session, "desktop_batch", json!({ "steps": steps }));
    assert!(text.contains("1 desktop_press: Pressed.") && text.contains("stop button"), "{text}");
    assert_eq!(setup.actions().len(), 2);
}

#[test]
fn a_client_that_hangs_up_ends_its_call_and_the_next_one_works() {
    let setup = Setup::new();
    let session = setup.open();
    let stream = setup.start(&session, "desktop_batch", hang());
    wait_for("the first step", || !setup.actions().is_empty());
    drop(stream);
    wait_for("the cancel", || setup.log().iter().any(|entry| entry["event"] == "cancelled" && entry["tool"] == "desktop_batch"));
    // The screen is free again, so this does not wait a minute.
    let started = Instant::now();
    setup.done(&session, "desktop_press", json!({ "combo": "c" }));
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(setup.actions().len(), 4, "a and c, but not b");
}

#[test]
fn a_cancel_message_ends_only_the_call_it_names() {
    let setup = Setup::new();
    let session = setup.open();
    thread::scope(|scope| {
        let one = scope.spawn(|| setup.call_as("x1".into(), &session, "desktop_wait", json!({ "text": NEVER })));
        let two = scope.spawn(|| setup.call_as(json!(7), &session, "desktop_wait", json!({ "text": NEVER, "timeout_ms": 1500 })));
        wait_for("both", || setup.user.shown().contains(&State::Working));
        thread::sleep(Duration::from_millis(200));
        let cancel = |id: Value| setup.post(&session, json!({ "method": "notifications/cancelled", "params": { "requestId": id } })).status;
        assert_eq!(cancel("7".into()), 202, "a text is not a number");
        // On a busy computer the call may not have arrived yet.
        wait_for("the cancelled call", || cancel("x1".into()) == 202 && one.is_finished());
        assert_eq!(one.join().unwrap().text, "Cancelled.");
        assert!(two.join().unwrap().text.contains("TIMEOUT"));
    });
    setup.done(&session, "desktop_list_windows", json!({}));
}

#[test]
fn questions_return_the_answer_and_are_shown_as_they_are() {
    let setup = Setup::with(json!({ "language": "id" }), Vec::new);
    let session = setup.open();
    let ask = |args: Value| setup.call(&session, "ask_user", args);
    setup.user.answer(Answer::Choice { choice: "Ya".into(), text: Some("besok".into()) });
    assert_eq!(ask(json!({ "question": " Kirim \"sekarang\"; $x? " })).text, "The user chose: \"Ya\", and wrote: \"besok\"");
    let shown = &setup.user.questions()[0];
    assert_eq!((shown.text.as_str(), &shown.choices[..]), ("Kirim \"sekarang\"; $x?", &["Ya".to_owned(), "Tidak".to_owned()][..]));
    assert!(!setup.user.shown().contains(&State::Working), "a question does not use the screen");

    setup.user.answer(Answer::Choice { choice: "Blue".into(), text: None });
    assert_eq!(ask(json!({ "question": "Colour?", "choices": ["Red", "Blue"] })).text, "The user chose: \"Blue\"");
    setup.user.answer(Answer::Text("later".into()));
    assert_eq!(ask(json!({ "question": "When?" })).text, "The user wrote: \"later\"");
    setup.user.answer(Answer::Text("never".into()));
    assert_eq!(
        ask(json!({ "question": "When?", "allow_text": false })).text,
        "The user wrote: \"never\"",
        "the old argument has no effect"
    );
    assert!(setup.user.questions().iter().all(|question| question.allow_text), "the user can always type an answer");
    for answer in [Answer::Closed, Answer::TimedOut] {
        setup.user.answer(answer);
        assert!(ask(json!({ "question": "Go on?" })).text.contains("Do not go ahead"));
    }
    for wrong in [
        json!({ "question": " " }),
        json!({ "question": "\u{200b}\u{202e}" }),
        json!({ "question": "x".repeat(601) }),
        json!({ "question": "x\n".repeat(13) }),
        json!({ "question": "x\u{2028}".repeat(13) }),
        json!({ "question": "x", "choices": ["one"] }),
        json!({ "question": "x", "choices": ["one", "\u{3164}"] }),
        json!({ "question": "x", "choices": ["one", " "] }),
        json!({ "question": "x", "timeout_seconds": 5 }),
    ] {
        assert!(setup.refused(&session, "ask_user", wrong).starts_with("INVALID_ARGS"));
    }
    assert_eq!(setup.user.questions().len(), 6);
}

#[test]
fn a_question_shows_no_hidden_characters() {
    let setup = Setup::new();
    let session = setup.open();
    setup.user.answer(Answer::Closed);
    let args = json!({ "question": "Open invoice\u{202e}fdp.exe?\r\nIt is new.", "choices": ["Y\u{200b}es", "No\nthanks"] });
    setup.done(&session, "ask_user", args);
    let asked = setup.user.questions().pop().unwrap();
    assert_eq!(asked.text, "Open invoicefdp.exe?\nIt is new.");
    assert_eq!(asked.choices, ["Yes", "No thanks"]);
}

#[test]
fn only_one_question_is_open_and_the_screen_stays_free_meanwhile() {
    let setup = Setup::new();
    let (asking, working) = (setup.open(), setup.open());
    thread::scope(|scope| {
        let answer = scope.spawn(|| setup.call(&asking, "ask_user", json!({ "question": "Go on?" })));
        wait_for("the question", || !setup.user.questions().is_empty());
        wait_for("the sign", || setup.user.shown() == [State::Waiting]);
        assert!(setup.refused(&working, "ask_user", json!({ "question": "Me too?" })).contains("Another question"));
        setup.done(&working, "desktop_press", json!({ "combo": "a" }));
        setup.user.answer(Answer::Choice { choice: "Yes".into(), text: None });
        assert!(answer.join().unwrap().text.contains("Yes"));
    });
}

#[test]
fn release_tells_the_user_that_the_screen_is_free() {
    let setup = Setup::new();
    let session = setup.open();
    let button = setup.find(&session, 1, "Save");
    setup.done(&session, "desktop_release", json!({}));
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
    assert!(setup.refused(&session, "desktop_click", json!({ "ref_id": button })).contains("STALE_REF"));
    setup.done(&session, "desktop_release", json!({}));
    // A session that ends while it works does not leave the sign behind.
    let ending = setup.open();
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
    let shown = setup.user.shown().len();
    let stream = setup.start(&ending, "desktop_wait", json!({ "text": NEVER }));
    wait_for("work", || setup.user.shown().len() > shown);
    setup.close(&ending);
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
    drop(stream);
    // Another session that is still busy keeps it.
    let other = setup.open();
    setup.done(&other, "desktop_list_windows", json!({}));
    setup.done(&session, "desktop_list_windows", json!({}));
    setup.done(&session, "desktop_release", json!({}));
    thread::sleep(Duration::from_millis(50));
    assert_ne!(setup.user.shown().last(), Some(&State::Done));
    setup.close(&other);
    wait_for("the end", || setup.user.shown().last() == Some(&State::Done));
}

#[test]
fn the_log_holds_names_and_times_but_nothing_that_was_typed_or_seen() {
    let setup = Setup::new();
    let session = setup.open();
    let field = setup.find(&session, 1, "Body");
    setup.done(&session, "desktop_set_value", json!({ "ref_id": field, "value": "private words" }));
    setup.done(&session, "desktop_batch", json!({ "steps": [{ "tool": "desktop_type", "text": "secret" }] }));
    setup.refused(&session, "desktop_find", json!({ "app": "private app" }));
    setup.refused(&session, "private tool", json!({}));
    let log = setup.log();
    let text = json!(log).to_string();
    for hidden in ["private", "secret", "Body", "Letter", TOKEN, session.as_str()] {
        assert!(!text.contains(hidden), "{hidden}: {text}");
    }
    let calls: Vec<_> = log.iter().filter(|entry| entry["tool"].is_string()).collect();
    let names: Vec<_> = calls.iter().map(|entry| entry["tool"].as_str().unwrap()).collect();
    assert_eq!(names, ["desktop_find", "desktop_set_value", "desktop_type", "desktop_batch", "desktop_find"]);
    assert!(calls.iter().all(|entry| entry["time"].is_string() && entry["ms"].is_u64() && entry["session"] == session[..8]));
    assert_eq!((&calls[4]["ok"], &calls[4]["code"]), (&json!(false), &json!("NOT_FOUND")));
}

#[test]
fn a_click_uses_the_real_mouse_and_names_are_not_filtered_in_bypass() {
    let setup = Setup::new();
    let session = setup.open();
    let button = setup.find(&session, 1, "Delete");
    setup.done(&session, "desktop_click", json!({ "ref_id": button }));
    assert_eq!(setup.actions(), CLICK);
    assert!(setup.user.questions().is_empty());
}
