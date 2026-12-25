//! What a client sees that starts `zerzura connect`, with the real server behind it.

mod common;

use std::fs;
use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Read, Write, pipe};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use common::{NEVER, Setup, TOKEN, wait_for};
use serde_json::{Value, json};
use zerzura_core::bridge;
use zerzura_core::presence::Answer;

const PATIENCE: Duration = Duration::from_secs(5);
const SOON: Duration = Duration::from_secs(20);
const NEW: &str = "2026-07-28";

/// A client that started the program.
struct Client {
    input: Option<PipeWriter>,
    lines: Receiver<String>,
    program: Option<JoinHandle<()>>,
    next: u64,
}

fn read_lines(output: PipeReader) -> Receiver<String> {
    let (send, lines) = channel();
    thread::spawn(move || BufReader::new(output).lines().map_while(Result::ok).try_for_each(|line| send.send(line)));
    lines
}

impl Client {
    fn start(settings: &Path) -> Self {
        let ((from_client, input), (output, to_client)) = (pipe().unwrap(), pipe().unwrap());
        let settings = settings.to_owned();
        let program = thread::spawn(move || bridge::run(&settings, PATIENCE, BufReader::new(from_client), to_client).unwrap());
        Self { input: Some(input), lines: read_lines(output), program: Some(program), next: 1 }
    }

    fn of(setup: &Setup) -> Self {
        Self::start(&settled(setup))
    }

    /// Already begun in the older way.
    fn begun(setup: &Setup) -> Self {
        let mut client = Self::of(setup);
        client.begin();
        client
    }

    fn begin(&mut self) -> Value {
        let hello = json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "test", "version": "1" } });
        let result = self.ask("initialize", hello)["result"].clone();
        self.write(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }).to_string());
        result
    }

    fn write(&mut self, line: &str) {
        self.input.as_mut().unwrap().write_all(format!("{line}\n").as_bytes()).unwrap();
    }

    fn send(&mut self, id: Value, method: &str, params: Value) {
        self.write(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string());
    }

    fn start_call(&mut self, id: Value, tool: &str, args: Value) {
        self.send(id, "tools/call", json!({ "name": tool, "arguments": args }));
    }

    fn answer(&self) -> Value {
        let line = self.lines.recv_timeout(SOON).expect("an answer");
        let message: Value = serde_json::from_str(&line).unwrap_or_else(|e| panic!("{e}: {line}"));
        assert_eq!(message["jsonrpc"], "2.0");
        assert!(message["result"].is_object() != message["error"].is_object(), "{line}");
        message
    }

    fn ask(&mut self, method: &str, params: Value) -> Value {
        let id = json!(self.next);
        self.next += 1;
        self.send(id.clone(), method, params);
        let answer = self.answer();
        assert_eq!(answer["id"], id);
        answer
    }

    /// In the revision without sessions.
    fn ask_new(&mut self, method: &str, mut params: Value) -> Value {
        params["_meta"] = json!({
            "io.modelcontextprotocol/protocolVersion": NEW,
            "io.modelcontextprotocol/clientInfo": { "name": "test", "version": "1" },
            "io.modelcontextprotocol/clientCapabilities": {},
        });
        self.ask(method, params)
    }

    /// Whether it is an error, and the text.
    fn call(&mut self, tool: &str, args: Value) -> (bool, String) {
        said(&self.ask("tools/call", json!({ "name": tool, "arguments": args })))
    }

    fn done(&mut self, tool: &str, args: Value) -> String {
        let (is_error, text) = self.call(tool, args);
        assert!(!is_error, "{text}");
        text
    }

    fn refused(&mut self, tool: &str, args: Value) -> String {
        let (is_error, text) = self.call(tool, args);
        assert!(is_error, "{text}");
        text
    }

    /// Hangs up, and returns what still came.
    fn hang_up(&mut self) -> Vec<String> {
        drop(self.input.take());
        let started = Instant::now();
        self.program.take().unwrap().join().unwrap();
        assert!(started.elapsed() < Duration::from_secs(4), "{:?}", started.elapsed());
        self.lines.iter().collect()
    }
}

fn said(answer: &Value) -> (bool, String) {
    let result = &answer["result"];
    (result["isError"] == true, result["content"][0]["text"].as_str().unwrap_or_else(|| panic!("{answer}")).to_owned())
}

/// Writes where the server of this test listens into its settings.
fn settled(setup: &Setup) -> PathBuf {
    let port = setup.connect().peer_addr().unwrap().port();
    set(setup, "port", port.into())
}

fn set(setup: &Setup, name: &str, value: Value) -> PathBuf {
    let file = setup.dir.join("config.json");
    let mut settings: Value = serde_json::from_str(&fs::read_to_string(&file).unwrap()).unwrap();
    settings[name] = value;
    // As the installation does it, so nobody reads half of it.
    fs::write(setup.dir.join("config.new"), settings.to_string()).unwrap();
    fs::rename(setup.dir.join("config.new"), &file).unwrap();
    file
}

fn events(setup: &Setup, name: &str) -> usize {
    setup.log().iter().filter(|entry| entry["event"] == name).count()
}

#[test]
fn a_client_of_the_older_kind_works_as_with_the_server_itself() {
    let setup = Setup::new();
    let mut client = Client::of(&setup);
    assert_eq!(client.ask("ping", json!({}))["result"], json!({}));
    assert_eq!(client.ask("tools/list", json!({}))["error"]["code"], -32602, "not before initialize");
    let result = client.begin();
    assert_eq!((&result["protocolVersion"], &result["serverInfo"]["name"]), (&json!("2025-06-18"), &json!("zerzura")));
    assert!(result["instructions"].as_str().unwrap().contains("zerzura_guide"));
    let direct = setup.post("", json!({ "id": 1, "method": "initialize", "params": { "protocolVersion": "2025-06-18" } })).body;
    assert_eq!(result, direct["result"]);

    let direct = setup.post(&setup.open(), json!({ "id": 1, "method": "tools/list" })).body;
    let list = client.ask("tools/list", json!({}));
    assert_eq!(list["result"], direct["result"]);

    let found = client.done("desktop_find", json!({ "window_id": 1, "name": "Save", "exact": true }));
    let save = found.split_whitespace().find(|word| word.starts_with("@s")).unwrap();
    client.done("desktop_click", json!({ "ref_id": save }));
    assert_eq!(setup.actions().len(), 2);
    assert!(client.refused("desktop_click", json!({ "ref_id": "@s1:e1" })).starts_with("STALE_REF"));
    let picture = client.ask("tools/call", json!({ "name": "desktop_screenshot" }));
    let parts = picture["result"]["content"].as_array().unwrap();
    assert!(parts.iter().any(|part| part["type"] == "image"), "{picture}");
    assert_eq!(client.ask("no/such", json!({}))["error"]["code"], -32601);
    assert_eq!(client.ask("initialize", json!({ "protocolVersion": NEW }))["result"]["protocolVersion"], "2025-11-25");
    // Three from here, and one session for all of the client.
    assert_eq!(events(&setup, "opened"), 3);
    assert!(client.hang_up().is_empty());
    assert_eq!(events(&setup, "closed"), 1);
}

#[test]
fn a_client_of_the_new_kind_needs_no_beginning() {
    let setup = Setup::new();
    let mut client = Client::of(&setup);
    // A tool at once, without asking anything first.
    let called = client.ask_new("tools/call", json!({ "name": "desktop_list_windows", "arguments": {} }));
    assert!(said(&called).1.contains("Letter"), "{called}");
    assert!(called["result"]["ttlMs"].is_null());

    let about = client.ask_new("server/discover", json!({}))["result"].clone();
    assert_eq!(about["supportedVersions"], json!([NEW, "2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"]));
    assert_eq!(about["capabilities"], json!({ "tools": {}, "resources": {}, "extensions": { "io.modelcontextprotocol/skills": {} } }));
    assert!(about["instructions"].as_str().unwrap().contains("pressed Stop"));
    assert!(about["protocolVersion"].is_null() && about["serverInfo"].is_null(), "{about}");
    let icons = |result: &Value| result["_meta"]["io.modelcontextprotocol/serverInfo"]["icons"].is_array();
    assert!(icons(&about) && !icons(&called["result"]), "the logo is only sent once");

    let list = client.ask_new("tools/list", json!({}))["result"].clone();
    assert!(list["tools"].as_array().unwrap().len() > 20);
    let guide = client.ask_new("resources/read", json!({ "uri": "skill://zerzura/SKILL.md" }))["result"].clone();
    let skills = client.ask_new("skills/list", json!({}))["result"].clone();
    for kept in [&about, &list, &guide, &skills] {
        assert!(kept["ttlMs"].as_u64().unwrap() > 0);
        assert!(["public", "private"].contains(&kept["cacheScope"].as_str().unwrap()));
    }
    for result in [&called["result"], &about, &list, &guide, &skills] {
        assert_eq!(result["resultType"], "complete");
        let me = &result["_meta"]["io.modelcontextprotocol/serverInfo"];
        assert!(me["name"] == "zerzura" && me["version"].is_string(), "{me}");
    }
    assert_eq!(events(&setup, "opened"), 1);

    for gone in ["ping", "no/such", "prompts/list"] {
        assert_eq!(client.ask_new(gone, json!({}))["error"]["code"], -32601, "{gone}");
    }
    assert_eq!(client.ask_new("resources/read", json!({ "uri": "skill://zerzura/no.md" }))["error"]["code"], -32602);
    // The two ways do not get into each other's way.
    client.begin();
    assert!(client.ask("tools/list", json!({}))["result"]["resultType"].is_null());
    assert_eq!(client.ask_new("tools/list", json!({}))["result"]["resultType"], "complete");
    assert_eq!(events(&setup, "opened"), 1);
}

#[test]
fn an_unknown_revision_is_answered_with_the_known_ones() {
    let setup = Setup::new();
    let mut client = Client::of(&setup);
    let meta = |version: &str| json!({ "_meta": { "io.modelcontextprotocol/protocolVersion": version, "io.modelcontextprotocol/clientCapabilities": {} } });
    for method in ["server/discover", "tools/list", "tools/call"] {
        let error = client.ask(method, meta("2031-01-01"))["error"].clone();
        assert_eq!((&error["code"], &error["data"]["requested"]), (&json!(-32022), &json!("2031-01-01")));
        assert_eq!(error["data"]["supported"][0], NEW);
    }
    // An older one begins with initialize, and this error must not look like a new one.
    assert_eq!(client.ask("server/discover", meta("2025-11-25"))["error"]["code"], -32602);
    let mut incomplete = meta(NEW);
    incomplete["_meta"].as_object_mut().unwrap().remove("io.modelcontextprotocol/clientCapabilities");
    assert_eq!(client.ask("tools/list", incomplete)["error"]["code"], -32602);
    assert_eq!(client.ask("server/discover", json!({}))["error"]["code"], -32602);
    assert_eq!(events(&setup, "opened"), 0);
}

#[test]
fn only_messages_come_out_whatever_goes_in() {
    let setup = Setup::new();
    let mut client = Client::begun(&setup);
    for (line, code) in [
        ("{", -32700),
        ("no json", -32700),
        ("[]", -32600),
        ("1", -32600),
        ("{}", -32600),
        (r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#, -32600),
        (r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#, -32600),
    ] {
        client.write(line);
        let answer = client.answer();
        assert!(answer["error"]["code"] == code && answer.get("id").is_none(), "{line}: {answer}");
    }
    // Nothing answers these.
    for line in ["", "  \r", r#"{"jsonrpc":"2.0","method":"notifications/no"}"#, r#"{"jsonrpc":"2.0","id":5,"result":{}}"#] {
        client.write(line);
    }
    client.write("\u{feff}{\"jsonrpc\":\"2.0\",\"id\":\"a\\nb\",\"method\":\"ping\"}\r");
    assert_eq!(client.answer()["id"], "a\nb");
    let long = client.refused("desktop_type", json!({ "text": "x".repeat(8_000_000) }));
    assert!(long.contains("too large") && long.contains("nothing was done"), "{long}");
    assert!(client.hang_up().is_empty());
}

#[test]
fn a_cancelled_call_ends_and_is_not_answered() {
    let setup = Setup::new();
    let mut client = Client::begun(&setup);
    client.start_call("one".into(), "desktop_wait", json!({ "text": NEVER, "timeout_ms": 60000 }));
    client.start_call(7.into(), "desktop_wait", json!({ "text": NEVER, "timeout_ms": 1000 }));
    wait_for("both", || !setup.user.shown().is_empty());
    // Others are answered meanwhile.
    client.done("desktop_list_windows", json!({}));
    client.write(&json!({ "jsonrpc": "2.0", "method": "notifications/cancelled", "params": { "requestId": "one" } }).to_string());
    wait_for("the cancel", || events(&setup, "cancelled") == 1);
    let other = client.answer();
    assert_eq!(other["id"], 7);
    assert!(said(&other).1.starts_with("TIMEOUT"), "{other}");
    assert!(client.hang_up().is_empty());
}

#[test]
fn what_runs_ends_when_the_client_hangs_up() {
    let setup = Setup::new();
    let mut client = Client::begun(&setup);
    client.start_call(9.into(), "desktop_wait", json!({ "text": NEVER, "timeout_ms": 60000 }));
    wait_for("the call", || !setup.user.shown().is_empty());
    assert!(client.hang_up().is_empty());
    wait_for("the end", || events(&setup, "closed") == 1);
    // The next one does not wait for the screen.
    setup.done(&setup.open(), "desktop_press", json!({ "combo": "a" }));
}

#[test]
fn what_was_asked_together_with_the_end_is_answered() {
    let setup = Setup::new();
    let mut client = Client::of(&setup);
    client.send(1.into(), "initialize", json!({}));
    client.send(2.into(), "tools/list", json!({}));
    assert_eq!(client.hang_up().len(), 2);
    assert_eq!((events(&setup, "opened"), events(&setup, "closed")), (1, 1));
}

#[test]
fn many_calls_at_once_share_one_session() {
    let setup = Setup::new();
    let mut client = Client::of(&setup);
    client.send(0.into(), "initialize", json!({}));
    for id in 1..20 {
        client.start_call(id.into(), "desktop_list_windows", json!({}));
    }
    let mut ids: Vec<_> = (0..20).map(|_| client.answer()["id"].as_u64().unwrap()).collect();
    ids.sort();
    assert_eq!(ids, (0..20).collect::<Vec<_>>());
    assert_eq!(events(&setup, "opened"), 1);
}

#[test]
fn it_connects_again_when_the_server_was_restarted() {
    let mut setup = Setup::new();
    let mut client = Client::begun(&setup);
    client.done("desktop_press", json!({ "combo": "a" }));
    // On another port, and with another key, as after an installation.
    setup.restart();
    settled(&setup);
    client.done("desktop_press", json!({ "combo": "b" }));
    assert_eq!(setup.actions().len(), 4, "each key once");

    // It is away for a while. The call waits for it.
    setup.go_down();
    client.start_call(50.into(), "desktop_press", json!({ "combo": "c" }));
    thread::sleep(Duration::from_millis(500));
    fs::write(setup.dir.join("token"), format!("{TOKEN}-and-more")).unwrap();
    setup.restart();
    settled(&setup);
    let answer = client.answer();
    assert!(!said(&answer).0, "{answer}");
    assert_eq!(setup.actions().len(), 6);
}

#[test]
fn a_call_that_broke_off_is_not_done_again() {
    let mut setup = Setup::new();
    let mut client = Client::begun(&setup);
    // Whatever becomes of the server, this one never answers.
    let deaf = TcpListener::bind("127.0.0.1:0").unwrap();
    set(&setup, "port", deaf.local_addr().unwrap().port().into());
    client.start_call(3.into(), "desktop_press", json!({ "combo": "a" }));
    let (mut stream, _) = deaf.accept().unwrap();
    let mut start = [0; 4];
    stream.read_exact(&mut start).unwrap();
    wait_for("the whole request", || {
        let mut much = [0; 4096];
        let length = stream.peek(&mut much).unwrap();
        String::from_utf8_lossy(&much[..length]).contains("\"combo\"")
    });
    drop(stream);
    let (is_error, text) = said(&client.answer());
    assert!(is_error && text.contains("may have been done"), "{text}");
    deaf.set_nonblocking(true).unwrap();
    assert!(deaf.accept().is_err(), "it was sent again");
    setup.restart();
    settled(&setup);
    client.done("desktop_press", json!({ "combo": "b" }));
    assert_eq!(setup.actions().len(), 2);
}

#[test]
fn a_stop_lasts_as_long_as_the_program() {
    let mut setup = Setup::new();
    let mut client = Client::begun(&setup);
    client.start_call(4.into(), "desktop_wait", json!({ "text": NEVER, "timeout_ms": 60000 }));
    wait_for("the call", || !setup.user.shown().is_empty());
    setup.user.press_stop();
    let (is_error, text) = said(&client.answer());
    assert!(is_error && text.contains("pressed Stop"), "{text}");
    let still = |client: &mut Client| {
        assert!(client.refused("desktop_press", json!({ "combo": "a" })).contains("pressed Stop"));
        client.begin();
        assert!(
            said(&client.ask_new("tools/call", json!({ "name": "desktop_press", "arguments": { "combo": "a" } })))
                .1
                .contains("pressed Stop")
        );
        assert!(client.ask("tools/list", json!({}))["result"]["tools"].is_array());
    };
    still(&mut client);
    setup.restart();
    settled(&setup);
    still(&mut client);
    // Even a server that knows nothing of it anymore gets no new session.
    setup.go_down();
    fs::remove_file(setup.dir.join("stopped.json")).unwrap();
    setup.restart();
    settled(&setup);
    still(&mut client);
    assert_eq!(events(&setup, "opened"), 1);
    assert!(setup.actions().is_empty());

    // The user turns it off and on.
    client.hang_up();
    Client::begun(&setup).done("desktop_press", json!({ "combo": "a" }));
}

#[test]
fn a_stop_between_two_calls_counts_too() {
    let mut setup = Setup::new();
    let mut client = Client::begun(&setup);
    client.done("desktop_list_windows", json!({}));
    setup.user.press_stop();
    setup.restart();
    settled(&setup);
    assert!(client.refused("desktop_press", json!({ "combo": "a" })).contains("pressed Stop"));
    assert_eq!(events(&setup, "opened"), 1);
}

#[test]
fn without_a_server_it_says_what_the_user_can_do() {
    let mut setup = Setup::new();
    let nobody = setup.dir.join("nobody/config.json");
    settled(&setup);
    setup.go_down();
    for (settings, advice) in [(nobody, "double-click zerzura.exe"), (setup.dir.join("config.json"), "sign out of Windows")] {
        let mut client = Client::start(&settings);
        let hello = client.begin();
        assert!(hello["instructions"].as_str().unwrap().contains("zerzura_guide"), "{hello}");
        assert_eq!(hello["protocolVersion"], "2025-06-18");
        let names = client.ask("tools/list", json!({}))["result"]["tools"].to_string();
        assert!(names.contains("desktop_click") && names.contains("ask_user"));
        let list = client.ask_new("tools/list", json!({}))["result"].clone();
        assert_eq!((&list["ttlMs"], &list["resultType"]), (&json!(0), &json!("complete")), "it may be another one once there is a server");
        assert!(client.ask_new("server/discover", json!({}))["result"]["capabilities"]["tools"].is_object());
        assert!(client.ask("resources/list", json!({}))["result"]["resources"].is_array());
        let text = client.refused("desktop_list_windows", json!({}));
        assert!(text.contains(advice) && text.contains("nothing was done"), "{text}");
        client.hang_up();
    }
    // It works once there is one.
    let mut client = Client::start(&setup.dir.join("config.json"));
    client.begin();
    setup.restart();
    settled(&setup);
    client.done("desktop_list_windows", json!({}));
}

#[test]
fn the_key_goes_nowhere_else() {
    let setup = Setup::new();
    // One that listens, but is no Zerzura.
    let other = TcpListener::bind("0.0.0.0:0").unwrap();
    settled(&setup);
    let port = other.local_addr().unwrap().port();
    for host in ["192.0.2.5", "example.com", "", "localhost.example.com"] {
        set(&setup, "host", host.into());
        let mut client = Client::start(&set(&setup, "port", port.into()));
        let text = client.refused_at_once();
        assert!(text.contains("address of this computer") && text.contains("Nothing was done"), "{host}: {text}");
    }
    other.set_nonblocking(true).unwrap();
    assert!(other.accept().is_err(), "something was sent");
}

impl Client {
    fn refused_at_once(&mut self) -> String {
        let answer = self.ask_new("tools/call", json!({ "name": "desktop_list_windows" }));
        assert_eq!(answer["result"]["isError"], true, "{answer}");
        said(&answer).1
    }
}

#[test]
fn a_server_that_listens_everywhere_is_reached_here() {
    let setup = Setup::new();
    settled(&setup);
    for host in ["0.0.0.0", "localhost", "127.0.0.1"] {
        let mut client = Client::start(&set(&setup, "host", host.into()));
        let called = client.ask_new("tools/call", json!({ "name": "desktop_list_windows" }));
        assert!(!said(&called).0, "{host}: {called}");
    }
}

#[test]
fn no_answer_holds_the_key() {
    let setup = Setup::new();
    settled(&setup);
    let other = TOKEN.to_uppercase();
    let broken = [other.clone(), format!("{other} and\nmore of it"), "short-key".to_owned(), String::new()];
    for key in broken {
        fs::write(setup.dir.join("token"), &key).unwrap();
        let mut client = Client::start(&setup.dir.join("config.json"));
        client.send(1.into(), "initialize", json!({}));
        client.send(2.into(), "tools/list", json!({}));
        client.send(3.into(), "resources/list", json!({}));
        let first: Vec<Value> = (0..3).map(|_| client.answer()).collect();
        let text = client.refused("desktop_list_windows", json!({}));
        assert!(text.to_lowercase().contains("nothing was done"), "{text}");
        for answer in first.iter().map(Value::to_string).chain([text]) {
            assert!(!answer.contains(&other) && !answer.contains("short-key"), "{answer}");
        }
    }
    set(&setup, "port", "no number".into());
    let mut client = Client::start(&setup.dir.join("config.json"));
    assert!(client.refused_at_once().contains("config.json"));
}

/// What the program says to the server when it opens the session. This one never answers.
fn first_request(from: &TcpListener) -> Value {
    let mut reader = BufReader::new(from.accept().unwrap().0);
    let mut length = 0;
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).unwrap();
        if let Some(value) = line.to_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        if line.trim().is_empty() {
            break;
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    serde_json::from_slice(&body).unwrap()
}

#[test]
fn the_server_learns_which_client_it_is() {
    let setup = Setup::new();
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let settings = set(&setup, "port", server.local_addr().unwrap().port().into());
    let full = json!({ "name": "some-editor", "title": "Some Editor", "version": "4.2" });
    let mut much = full.clone();
    much["icons"] = json!([{ "src": "data:" }]);
    let of_connect = json!({ "name": "zerzura-connect", "version": env!("CARGO_PKG_VERSION") });
    for (said, wanted) in [
        (much, &full),
        (json!({ "name": "short" }), &json!({ "name": "short" })),
        (json!({ "name": " " }), &of_connect),
        (Value::Null, &of_connect),
    ] {
        let mut older = Client::start(&settings);
        older.send(1.into(), "initialize", json!({ "protocolVersion": "2025-11-25", "clientInfo": said }));
        let mut newer = Client::start(&settings);
        let ask = |client: &mut Client| {
            let request = first_request(&server);
            assert_eq!((&request["method"], &request["params"]["protocolVersion"]), (&json!("initialize"), &json!("2025-11-25")));
            assert_eq!(&request["params"]["clientInfo"], wanted, "{said}");
            client.answer();
        };
        ask(&mut older);
        let mut meta = json!({ "io.modelcontextprotocol/protocolVersion": NEW, "io.modelcontextprotocol/clientCapabilities": {} });
        if !said.is_null() {
            meta["io.modelcontextprotocol/clientInfo"] = said.clone();
        }
        // The first request may be one that needs no server.
        newer.send(1.into(), "resources/list", json!({ "_meta": meta }));
        newer.answer();
        newer.send(2.into(), "tools/call", json!({ "name": "desktop_list_windows", "_meta": meta }));
        ask(&mut newer);
    }
}

#[test]
fn a_question_waits_while_other_calls_go_on() {
    let setup = Setup::new();
    let mut client = Client::begun(&setup);
    client.start_call("q".into(), "ask_user", json!({ "question": "Which one?" }));
    wait_for("the question", || !setup.user.questions().is_empty());
    client.done("desktop_list_windows", json!({}));
    setup.user.answer(Answer::Text("later".into()));
    let answer = client.answer();
    assert_eq!(answer["id"], "q");
    assert!(!said(&answer).0, "{answer}");
}
