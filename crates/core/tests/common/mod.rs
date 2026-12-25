//! A server on a free port with a pretend desktop, and a client that speaks plain HTTP to it.
#![allow(dead_code)]

use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use zerzura_core::config::Config;
use zerzura_core::fake::{Event, Fake, element, rect, window};
use zerzura_core::mode::Mode;
use zerzura_core::platform::{Element, Role, WindowId};
use zerzura_core::presence::Pretend;
use zerzura_core::server::Server;
use zerzura_core::session::Hub;
use zerzura_core::tools::{self, Group};

pub const TOKEN: &str = "a-token-for-tests-that-is-long-enough";
/// A step that only ends when it is stopped.
pub const NEVER: &str = "this text never appears";

pub struct Setup {
    pub dir: PathBuf,
    pub desktop: Arc<Fake>,
    pub user: Arc<Pretend>,
    pub hub: Option<Arc<Hub>>,
    server: Option<Server>,
    next: AtomicU64,
    more_tools: fn() -> Vec<Group>,
    /// How long a connection may stay silent, from the next restart on.
    pub silence: Duration,
    /// How long a call waits for the user to be done, from the next restart on.
    pub in_use_wait: Duration,
}

pub struct Reply {
    pub status: u16,
    pub headers: String,
    pub body: Value,
}

#[derive(Debug, Clone)]
pub struct Called {
    pub is_error: bool,
    pub text: String,
    pub pictures: Vec<String>,
}

pub fn wait_for(what: &str, check: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(10);
    while !check() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(5));
    }
}

/// Two windows side by side: an editor in front, and a browser.
fn desktop() -> Fake {
    Fake::with(|d| {
        let mut editor = window(1, "editor.exe", "Letter", rect(0, 0, 400, 300));
        editor.focused = true;
        d.windows = vec![editor, window(2, "browser.exe", "News", rect(500, 0, 400, 300))];
        let editor = [
            element(1, Role::Button, "Save", rect(10, 10, 80, 20)),
            element(2, Role::TextField, "Body", rect(10, 50, 300, 100)),
            element(3, Role::Button, "Delete", rect(100, 10, 80, 20)),
            element(4, Role::Text, "Ready", rect(10, 270, 80, 20)),
        ];
        let browser =
            [element(5, Role::Link, "Sports", rect(510, 10, 80, 20)), element(6, Role::TextField, "Address", rect(510, 40, 300, 20))];
        d.elements = editor.map(|e| (WindowId(1), e)).into_iter().chain(browser.map(|e| (WindowId(2), e))).collect();
    })
}

impl Setup {
    /// Nothing is asked, unless a test chooses otherwise.
    pub fn new() -> Self {
        Self::with(json!({}), Vec::new)
    }

    pub fn safe() -> Self {
        Self::with(json!({ "mode": "safe" }), Vec::new)
    }

    pub fn with(settings: Value, more_tools: fn() -> Vec<Group>) -> Self {
        static COUNT: AtomicU64 = AtomicU64::new(0);
        let dir = std::env::temp_dir().join(format!("zerzura-test-{}-{}", std::process::id(), COUNT.fetch_add(1, Ordering::Relaxed)));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("token"), TOKEN).unwrap();
        let mut config = json!({ "tokenFile": dir.join("token"), "logFile": dir.join("actions.jsonl"), "mode": "bypass" });
        config.as_object_mut().unwrap().extend(settings.as_object().unwrap().clone());
        fs::write(dir.join("config.json"), config.to_string()).unwrap();
        let (desktop, user) = (Arc::new(desktop()), Arc::new(Pretend::default()));
        let mut setup = Self {
            dir,
            desktop,
            user,
            hub: None,
            server: None,
            next: AtomicU64::new(1),
            more_tools,
            silence: Duration::from_secs(30),
            in_use_wait: Duration::from_secs(600),
        };
        setup.restart();
        setup
    }

    /// Starts over with the same files, as after a reboot.
    pub fn restart(&mut self) {
        (self.server, self.hub) = (None, None);
        let mut config = Config::load(&self.dir.join("config.json")).unwrap();
        assert_eq!(config.silence, Duration::from_secs(30));
        config.silence = self.silence;
        assert_eq!(config.in_use_wait, Duration::from_secs(600));
        config.in_use_wait = self.in_use_wait;
        // The owner agreed to what the settings say.
        config.mode = Mode::from_setting(&self.settings()["mode"]);
        let groups = tools::all().into_iter().chain((self.more_tools)()).collect();
        let hub = Hub::new(config, self.desktop.clone(), self.user.clone(), groups);
        self.hub = Some(hub.clone());
        self.server = Some(Server::start(hub, TcpListener::bind("127.0.0.1:0").unwrap()).unwrap());
    }

    /// Ends the server, as when it is updated.
    pub fn go_down(&mut self) {
        (self.server, self.hub) = (None, None);
    }

    fn settings(&self) -> Value {
        serde_json::from_str(&fs::read_to_string(self.dir.join("config.json")).unwrap()).unwrap()
    }

    pub fn connect(&self) -> TcpStream {
        let stream = TcpStream::connect(self.server.as_ref().unwrap().address).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        stream
    }

    /// Sends a request and leaves reading the answer to the caller.
    pub fn send(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> TcpStream {
        let mut stream = self.connect();
        let mut head = format!("{method} {path} HTTP/1.1\r\nhost: test\r\nconnection: close\r\ncontent-length: {}\r\n", body.len());
        for (name, value) in headers {
            head += &format!("{name}: {value}\r\n");
        }
        stream.write_all(format!("{head}\r\n").as_bytes()).unwrap();
        // The server may answer and hang up before it has read a body that is too large.
        let _ = stream.write_all(body);
        stream
    }

    pub fn request(&self, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> Reply {
        let mut answer = Vec::new();
        let read = self.send(method, path, headers, body).read_to_end(&mut answer);
        assert!(read.is_ok() || !answer.is_empty(), "no answer: {read:?}");
        let answer = String::from_utf8(answer).unwrap();
        let (headers, body) = answer.split_once("\r\n\r\n").unwrap();
        Reply {
            status: headers.split(' ').nth(1).unwrap().parse().unwrap(),
            headers: headers.to_lowercase(),
            body: serde_json::from_str(body).unwrap_or_default(),
        }
    }

    fn as_client<'a>(bearer: &'a str, session: &'a str) -> Vec<(&'static str, &'a str)> {
        let mut headers = vec![("authorization", bearer)];
        if !session.is_empty() {
            headers.push(("mcp-session-id", session));
        }
        headers
    }

    pub fn post_raw(&self, session: &str, body: &[u8]) -> Reply {
        self.request("POST", "/mcp", &Self::as_client(&format!("Bearer {TOKEN}"), session), body)
    }

    pub fn post(&self, session: &str, mut message: Value) -> Reply {
        message["jsonrpc"] = "2.0".into();
        self.post_raw(session, message.to_string().as_bytes())
    }

    pub fn open(&self) -> String {
        let reply = self.post("", json!({ "id": 0, "method": "initialize", "params": {} }));
        assert_eq!(reply.status, 200);
        reply.headers.lines().find_map(|line| line.strip_prefix("mcp-session-id: ")).unwrap().to_owned()
    }

    pub fn close(&self, session: &str) {
        let reply = self.request("DELETE", "/mcp", &Self::as_client(&format!("Bearer {TOKEN}"), session), b"");
        assert_eq!(reply.status, 200);
    }

    fn message(&self, id: Value, tool: &str, args: Value) -> Value {
        json!({ "jsonrpc": "2.0", "id": id, "method": "tools/call", "params": { "name": tool, "arguments": args } })
    }

    pub fn call(&self, session: &str, tool: &str, args: Value) -> Called {
        self.call_as(self.next.fetch_add(1, Ordering::Relaxed).into(), session, tool, args)
    }

    pub fn call_as(&self, id: Value, session: &str, tool: &str, args: Value) -> Called {
        let reply = self.post(session, self.message(id.clone(), tool, args));
        assert_eq!((reply.status, &reply.body["id"]), (200, &id));
        let result = &reply.body["result"];
        let parts = result["content"].as_array().unwrap_or_else(|| panic!("no result: {}", reply.body));
        let all = |kind: &str, field: &str| -> Vec<String> {
            parts.iter().filter(|part| part["type"] == kind).map(|part| part[field].as_str().unwrap().to_owned()).collect()
        };
        Called { is_error: result["isError"] == true, text: all("text", "text").join("\n"), pictures: all("image", "data") }
    }

    /// Fails the test when the tool reports a problem.
    pub fn done(&self, session: &str, tool: &str, args: Value) -> Called {
        let called = self.call(session, tool, args.clone());
        assert!(!called.is_error, "{tool} {args}: {}", called.text);
        called
    }

    /// Fails the test when the tool reports no problem.
    pub fn refused(&self, session: &str, tool: &str, args: Value) -> String {
        let called = self.call(session, tool, args.clone());
        assert!(called.is_error, "{tool} {args} was not refused: {}", called.text);
        called.text
    }

    /// Starts a call and hangs up when the stream is dropped.
    pub fn start(&self, session: &str, tool: &str, args: Value) -> TcpStream {
        let message = self.message("dropped".into(), tool, args).to_string();
        self.send("POST", "/mcp", &Self::as_client(&format!("Bearer {TOKEN}"), session), message.as_bytes())
    }

    /// The ref of the only element with this name.
    pub fn find(&self, session: &str, window: u64, name: &str) -> String {
        let found = self.done(session, "desktop_find", json!({ "window_id": window, "name": name, "exact": true })).text;
        let refs: Vec<_> = found.split_whitespace().filter(|word| word.starts_with("@s")).collect();
        assert_eq!(refs.len(), 1, "{found}");
        refs[0].to_owned()
    }

    pub fn log(&self) -> Vec<Value> {
        let text = fs::read_to_string(self.dir.join("actions.jsonl")).unwrap_or_default();
        text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
    }

    /// What was done to the desktop, without the way of the pointer.
    pub fn actions(&self) -> Vec<Event> {
        self.desktop.events().into_iter().filter(|event| !matches!(event, Event::Move(_))).collect()
    }

    pub fn add(&self, window: u64, element: Element) {
        self.desktop.change(|d| d.elements.push((WindowId(window), element)));
    }
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.server = None;
        let _ = fs::remove_dir_all(&self.dir);
    }
}
