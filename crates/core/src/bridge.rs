//! `zerzura connect`: an MCP server over stdin and stdout, for clients that start a program instead of opening an
//! address. It passes everything on to the installed Zerzura, whose address and key it reads from the settings itself.
//!
//! One process is one assistant, so it has one session for as long as it runs. That is also why it can speak the
//! revision of MCP that has no sessions, which the server itself turns away.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::config::{Config, is_this_computer};
use crate::server::{
    INVALID_REQUEST, MOST_BYTES, PARSE_ERROR, PATH, PROTOCOLS, SESSION, STATED_VERSION, STOPPED, UNKNOWN_METHOD, WITHOUT_SESSIONS, agreed,
    introduction, unsupported,
};
use crate::{Cancel, admin, lock, session, skills, tools};

/// How long a server that answered before gets to come back, such as after an update.
pub const TO_COME_BACK: Duration = Duration::from_secs(10);

const TO_CONNECT: Duration = Duration::from_secs(1);
/// For everything but the call of a tool, which may wait for the user.
const TO_ANSWER: Duration = Duration::from_secs(15);
const LOOK_AGAIN: Duration = Duration::from_millis(200);
/// How long the end may take, once the client has hung up.
const TO_END: Duration = Duration::from_secs(5);
/// A server that forgets every new session is not asked forever.
const MOST_TRIES: usize = 4;
const MOST_HEAD: u64 = 64 * 1024;
const MOST_BODY: u64 = 256 * 1024 * 1024;

const INVALID_PARAMS: i32 = -32602;
const CAPABILITIES: &str = "io.modelcontextprotocol/clientCapabilities";
const CLIENT_INFO: &str = "io.modelcontextprotocol/clientInfo";
const SERVER_INFO: &str = "io.modelcontextprotocol/serverInfo";
/// The tools change with the settings of the user, and seldom.
const FRESH_FOR_MS: u64 = 300_000;

const NOT_INSTALLED: &str = "Zerzura is not installed on this computer, so nothing was done. Tell the user to double-click zerzura.exe \
and to choose Safe or Bypass. Then try again.";
const NOT_RUNNING: &str = "Zerzura does not answer, so nothing was done. Tell the user: if Zerzura shows a window with a question, answer it \
first. Otherwise double-click zerzura.exe, or sign out of Windows and in again: both start it and keep the settings. Then try again.";
const WRONG_KEY: &str = "Zerzura does not accept the key that is in its own key file, so nothing was done. The key was changed while Zerzura was \
running. Tell the user to sign out of Windows and in again. Then try again.";
const BROKE_OFF: &str = "FAILED: The connection to Zerzura broke off during this call, and part of it may have been done. Look at the screen \
before going on.";

/// Answers what comes in, until that ends. Nothing but messages of MCP goes out.
///
/// `patience` is for a server that answered before. See [`TO_COME_BACK`].
pub fn run(settings: &Path, patience: Duration, input: impl BufRead, output: impl Write + Send + 'static) -> io::Result<()> {
    let (out, lines) = mpsc::channel::<String>();
    let (ended, end) = mpsc::channel::<()>();
    // The only one that writes, so no message ends up inside another.
    thread::spawn(move || {
        admin::usual_from_here_on();
        let mut output = output;
        for line in lines {
            if output.write_all(line.as_bytes()).and_then(|()| output.write_all(b"\n")).and_then(|()| output.flush()).is_err() {
                break;
            }
        }
        let _ = ended.send(());
    });
    let bridge = Arc::new(Bridge {
        settings: settings.to_owned(),
        patience,
        out,
        link: Mutex::default(),
        opened: Condvar::new(),
        works: Mutex::default(),
        next: AtomicU64::new(1),
        has_begun: AtomicBool::new(false),
        client: OnceLock::new(),
    });
    let read = input.split(b'\n').try_for_each(|line| line.map(|line| bridge.read(&line)));
    bridge.end();
    drop(bridge);
    // A client that no longer reads must not keep this program.
    let _ = end.recv_timeout(TO_END);
    read
}

/// A request of the client that is not answered yet.
struct Work {
    id: Value,
    is_call: bool,
    cancel: Cancel,
    stream: Mutex<Option<TcpStream>>,
}

impl Work {
    /// Hanging up is what ends the call at the server.
    fn end(&self) {
        self.cancel.cancel();
        let stream = lock(&self.stream).take();
        if let Some(stream) = stream {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }

    /// From here on, [`Work::end`] reaches this connection.
    fn holds(&self, stream: &TcpStream) -> bool {
        let Ok(stream) = stream.try_clone() else { return false };
        *lock(&self.stream) = Some(stream);
        // It may have ended just before.
        !self.cancel.is_cancelled()
    }
}

/// The connection to the server.
#[derive(Default)]
struct Link {
    session: Option<Arc<Session>>,
    /// Somebody is opening one right now.
    is_opening: bool,
    /// How often that was tried, and what was in the way the last time.
    tries: u64,
    problem: Option<Problem>,
    /// A server answered before.
    was_there: bool,
    /// The user pressed stop. From then on there is no new session: that would undo the stop.
    is_stopped: bool,
    /// The client has hung up.
    is_closed: bool,
}

struct Session {
    id: String,
    /// What the server said about itself.
    introduction: Value,
}

/// Why nothing was done, in words for the assistant.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Problem(String);

impl From<&str> for Problem {
    fn from(text: &str) -> Self {
        Self(text.into())
    }
}

enum Trouble {
    /// The server never got the whole request, so it certainly did nothing.
    NotSent(Problem),
    BrokeOff,
}

struct Reply {
    status: u16,
    session: Option<String>,
    is_stopped: bool,
    body: Value,
}

/// Where the server is, and the key to it.
struct Door {
    addresses: Vec<SocketAddr>,
    config: Config,
}

impl Door {
    /// Read anew each time, because an installation may have changed it.
    fn find(settings: &Path) -> Result<Self, Problem> {
        if fs::symlink_metadata(settings).is_err_and(|e| e.kind() == io::ErrorKind::NotFound) {
            return Err(NOT_INSTALLED.into());
        }
        let config = Config::load(settings)
            .map_err(|e| Problem(format!("{} Nothing was done. Tell the user to install Zerzura again.", e.message)))?;
        if !config.token.text().bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(
                "The key file of Zerzura holds more than one word, so nothing was done. Tell the user to install Zerzura again.".into()
            );
        }
        // A server that listens everywhere also listens here.
        let host = match config.host.parse() {
            Ok(IpAddr::V4(all)) if all.is_unspecified() => Ipv4Addr::LOCALHOST.to_string(),
            Ok(IpAddr::V6(all)) if all.is_unspecified() => Ipv6Addr::LOCALHOST.to_string(),
            _ => config.host.clone(),
        };
        let found = if is_this_computer(&host) { (host.as_str(), config.port).to_socket_addrs().ok() } else { None };
        // The key is sent in the clear, so it never leaves this computer.
        let addresses: Vec<_> = found.into_iter().flatten().filter(|address| address.ip().is_loopback()).collect();
        if addresses.is_empty() {
            let text = format!(
                "Zerzura listens on {}, and `zerzura connect` only uses an address of this computer, such as 127.0.0.1. Nothing was done. \
                 Tell the user to install Zerzura again with --host 127.0.0.1, or to connect the client by HTTP.",
                config.host
            );
            return Err(Problem(text));
        }
        Ok(Self { addresses, config })
    }

    fn open(&self) -> io::Result<TcpStream> {
        let mut result = Err(io::ErrorKind::NotFound.into());
        for address in &self.addresses {
            result = TcpStream::connect_timeout(address, TO_CONNECT);
            if result.is_ok() {
                break;
            }
        }
        result
    }

    fn head(&self, method: &str, session: Option<&str>, length: usize) -> String {
        let session = session.map(|id| format!("{SESSION}: {id}\r\n")).unwrap_or_default();
        format!(
            "{method} {PATH} HTTP/1.1\r\nhost: {}\r\nauthorization: Bearer {}\r\nconnection: close\r\ncontent-type: application/json\r\n\
             accept: application/json, text/event-stream\r\nmcp-protocol-version: {}\r\n{session}content-length: {length}\r\n\r\n",
            self.addresses[0],
            self.config.token.text(),
            PROTOCOLS[PROTOCOLS.len() - 1],
        )
    }
}

fn receive(stream: &TcpStream) -> io::Result<Reply> {
    let mut reader = BufReader::new(stream);
    let mut head = Vec::new();
    let mut limited = (&mut reader).take(MOST_HEAD);
    while !head.ends_with(b"\r\n\r\n") {
        if limited.read_until(b'\n', &mut head)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
    }
    let head = String::from_utf8_lossy(&head);
    let status = head.strip_prefix("HTTP/1.").and_then(|rest| rest.get(2..5)?.parse().ok()).ok_or(io::ErrorKind::InvalidData)?;
    let header = |name: &str| {
        let mut lines = head.lines().filter_map(|line| line.split_once(':'));
        lines.find(|(found, _)| found.eq_ignore_ascii_case(name)).map(|(_, value)| value.trim())
    };
    let length: u64 = header("content-length").and_then(|length| length.parse().ok()).ok_or(io::ErrorKind::InvalidData)?;
    let mut body = Vec::new();
    reader.take(length.min(MOST_BODY)).read_to_end(&mut body)?;
    if body.len() as u64 != length {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(Reply {
        status,
        session: header(SESSION).map(str::to_owned),
        is_stopped: header(STOPPED).is_some(),
        body: serde_json::from_slice(&body).unwrap_or_default(),
    })
}

fn message(method: &str, params: &Value) -> Value {
    json!({ "jsonrpc": "2.0", "method": method, "params": params })
}

/// The part of what a client says about itself that is worth showing. None without a name.
fn introduced(client: &Value) -> Option<Value> {
    client["name"].as_str().filter(|name| !name.trim().is_empty())?;
    let known = ["name", "title", "version"].into_iter().filter(|field| client[*field].is_string());
    Some(known.map(|field| (field.to_owned(), client[field].clone())).collect::<serde_json::Map<_, _>>().into())
}

/// The answer to a call that could not be passed on.
fn failed(text: &str) -> Value {
    json!({ "content": [{ "type": "text", "text": text }], "isError": true })
}

type Answer = Result<Value, Value>;

fn error(code: i32, message: impl Into<String>) -> Value {
    json!({ "code": code, "message": message.into() })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Era {
    /// Begins with `initialize`.
    WithSessions,
    /// Every request says for itself what it needs.
    WithoutSessions,
}

/// What every answer in the revision without sessions carries.
fn complete(mut result: Value) -> Value {
    result["resultType"] = "complete".into();
    result["_meta"][SERVER_INFO] = json!({ "name": "zerzura", "title": "Zerzura", "version": env!("CARGO_PKG_VERSION") });
    result
}

struct Bridge {
    settings: PathBuf,
    patience: Duration,
    out: mpsc::Sender<String>,
    link: Mutex<Link>,
    opened: Condvar,
    works: Mutex<Vec<Arc<Work>>>,
    /// The id of the next request to the server.
    next: AtomicU64,
    /// The client sent `initialize`.
    has_begun: AtomicBool,
    /// What the client said about itself first.
    client: OnceLock<Value>,
}

impl Bridge {
    fn say(&self, id: Option<&Value>, answer: Answer) {
        let (name, content) = match answer {
            Ok(result) => ("result", result),
            Err(error) => ("error", error),
        };
        let mut message = json!({ "jsonrpc": "2.0", name: content });
        if let Some(id) = id {
            message["id"] = id.clone();
        }
        let _ = self.out.send(message.to_string());
    }

    fn read(self: &Arc<Self>, line: &[u8]) {
        let line = line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(line);
        if line.trim_ascii().is_empty() {
            return;
        }
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            return self.say(None, Err(error(PARSE_ERROR, "Invalid JSON.")));
        };
        let Some(method) = message["method"].as_str() else {
            // This program asks the client nothing, so an answer from it is for nobody.
            if message.get("result").or(message.get("error")).is_none() {
                self.say(None, Err(error(INVALID_REQUEST, "Send one JSON-RPC message per line.")));
            }
            return;
        };
        let params = &message["params"];
        let Some(id) = message.get("id") else {
            if method == "notifications/cancelled" {
                self.cancel(&params["requestId"]);
            }
            return;
        };
        if !(id.is_string() || id.is_i64() || id.is_u64()) {
            return self.say(None, Err(error(INVALID_REQUEST, "The id must be a text or a whole number.")));
        }
        let era = match self.era(method, params) {
            Ok(era) => era,
            Err(problem) => return self.say(Some(id), Err(problem)),
        };
        // Before the session is opened, because the user is shown who asks.
        let client = if era == Era::WithSessions { &params["clientInfo"] } else { &params["_meta"][CLIENT_INFO] };
        if let Some(client) = introduced(client) {
            let _ = self.client.set(client);
        }
        let needs_server = match (era, method) {
            (Era::WithSessions, "initialize") => {
                self.has_begun.store(true, Ordering::Release);
                true
            }
            (Era::WithoutSessions, "server/discover") | (_, "tools/list" | "tools/call") => true,
            _ => false,
        };
        if !needs_server {
            return self.say(Some(id), Self::answer_alone(era, method, params));
        }
        let work = Arc::new(Work { id: id.clone(), is_call: method == "tools/call", cancel: Cancel::new(), stream: Mutex::default() });
        // Before the next line is read, which may already cancel it.
        lock(&self.works).push(work.clone());
        let (bridge, method, params) = (self.clone(), method.to_owned(), params.clone());
        thread::spawn(move || {
            admin::usual_from_here_on();
            let answer = bridge.answer(&work, era, &method, &params);
            lock(&bridge.works).retain(|other| !Arc::ptr_eq(other, &work));
            if !work.cancel.is_cancelled() {
                bridge.say(Some(&work.id), answer);
            }
        });
    }

    /// Which rules a request follows.
    fn era(&self, method: &str, params: &Value) -> Result<Era, Value> {
        let meta = &params["_meta"];
        let stated = &meta[STATED_VERSION];
        // Always the older way, whatever else it says.
        if method == "initialize" {
            return Ok(Era::WithSessions);
        }
        if stated == WITHOUT_SESSIONS {
            return if meta[CAPABILITIES].is_object() {
                Ok(Era::WithoutSessions)
            } else {
                Err(error(INVALID_PARAMS, format!("{CAPABILITIES} is missing in _meta.")))
            };
        }
        let older = PROTOCOLS.iter().any(|known| stated == known);
        match stated {
            Value::String(version) if !older => Err(unsupported(version, &Self::supported())),
            Value::Null | Value::String(_) if self.has_begun.load(Ordering::Acquire) || method == "ping" => Ok(Era::WithSessions),
            _ => {
                let text = format!("Send initialize first, or say in _meta of each request: {STATED_VERSION} and {CAPABILITIES}.");
                Err(error(INVALID_PARAMS, text))
            }
        }
    }

    /// The newest first.
    fn supported() -> Vec<&'static str> {
        [WITHOUT_SESSIONS].into_iter().chain(PROTOCOLS.into_iter().rev()).collect()
    }

    /// What needs no server.
    fn answer_alone(era: Era, method: &str, params: &Value) -> Answer {
        let result = match skills::answer(method, params) {
            Some(answer) => answer.map_err(|(code, text)| error(code, text)),
            None if method == "ping" && era == Era::WithSessions => Ok(json!({})),
            None => Err(error(UNKNOWN_METHOD, format!("Unknown method {method}."))),
        };
        if era == Era::WithoutSessions { result.map(complete) } else { result }
    }

    fn answer(&self, work: &Work, era: Era, method: &str, params: &Value) -> Answer {
        let (mut result, is_from_server) = match method {
            "tools/call" => {
                let call = json!({ "name": params["name"], "arguments": params["arguments"] });
                (self.pass_on(work, method, &call).unwrap_or_else(|Problem(text)| Ok(failed(&text)))?, true)
            }
            "tools/list" => match self.pass_on(work, method, &json!({})) {
                Ok(answer) => (answer?, true),
                // The client may ask only once, before Zerzura has started.
                Err(_) => {
                    let tools: Vec<Value> = tools::all().iter().flat_map(|group| &group.tools).map(|tool| tool.definition()).collect();
                    (json!({ "tools": tools }), false)
                }
            },
            _ => match self.session(None, &work.cancel) {
                Ok(session) => (session.introduction.clone(), true),
                Err(_) => (introduction(tools::all().iter().map(|group| group.advice).filter(|advice| !advice.is_empty())), false),
            },
        };
        if method == "initialize" {
            result["protocolVersion"] = agreed(&params["protocolVersion"]).into();
        }
        if era == Era::WithSessions {
            return Ok(result);
        }
        if method != "tools/call" {
            result["ttlMs"] = if is_from_server { FRESH_FOR_MS } else { 0 }.into();
            result["cacheScope"] = "private".into();
        }
        if method == "server/discover" {
            let mut about = complete(json!({
                "supportedVersions": Self::supported(),
                "capabilities": result["capabilities"],
                "instructions": result["instructions"],
                "ttlMs": result["ttlMs"],
                "cacheScope": result["cacheScope"],
            }));
            // Only here with the logo.
            about["_meta"][SERVER_INFO] = result["serverInfo"].clone();
            return Ok(about);
        }
        Ok(complete(result))
    }

    /// Asks the server, in the session of this process. A request that certainly did not arrive is sent again.
    fn pass_on(&self, work: &Work, method: &str, params: &Value) -> Result<Answer, Problem> {
        let mut unknown: Option<String> = None;
        let mut request = message(method, params);
        // Not the one of the client. When a call is hung up on, the server ends the one with its id, so no two are the same.
        request["id"] = self.next.fetch_add(1, Ordering::Relaxed).into();
        if request.to_string().len() > MOST_BYTES {
            return Err("This call is too large for Zerzura, so nothing was done. Send it in smaller parts.".into());
        }
        for _ in 0..MOST_TRIES {
            let session = self.session(unknown.as_deref(), &work.cancel)?;
            let limit = (!work.is_call).then_some(TO_ANSWER);
            let reply = match self.send("POST", Some(&session.id), Some(&request), limit, Some(work), &work.cancel) {
                Ok(reply) => reply,
                Err(Trouble::NotSent(problem)) => return Err(problem),
                Err(Trouble::BrokeOff) if work.is_call => return Err(BROKE_OFF.into()),
                Err(Trouble::BrokeOff) => continue,
            };
            if reply.is_stopped {
                lock(&self.link).is_stopped = true;
            }
            match reply.status {
                200 if !reply.body["result"].is_null() => return Ok(Ok(reply.body["result"].clone())),
                200 if reply.body["error"].is_object() => return Ok(Err(reply.body["error"].clone())),
                404 => unknown = Some(session.id.clone()),
                401 => return Err(WRONG_KEY.into()),
                status => {
                    return Err(Problem(format!(
                        "Something else than Zerzura answered at its address, with status {status}. Nothing was done."
                    )));
                }
            }
        }
        Err(NOT_RUNNING.into())
    }

    /// The session of this process, which is opened when there is none yet. `unknown` is one that the server forgot.
    fn session(&self, unknown: Option<&str>, cancel: &Cancel) -> Result<Arc<Session>, Problem> {
        let mut link = lock(&self.link);
        let tries = link.tries;
        link = self.opened.wait_while(link, |link| link.is_opening).unwrap_or_else(PoisonError::into_inner);
        if let Some(session) = link.session.clone().filter(|session| Some(session.id.as_str()) != unknown) {
            return Ok(session);
        }
        if link.is_stopped {
            return Err(session::STOPPED.into());
        }
        if link.is_closed {
            return Err("The client has hung up.".into());
        }
        // Somebody else just found out, so there is no need to wait for the same again.
        if link.tries != tries
            && let Some(problem) = link.problem.clone()
        {
            return Err(problem);
        }
        link.is_opening = true;
        link.session = None;
        drop(link);

        let opened = self.open(cancel).map(Arc::new);

        let mut link = lock(&self.link);
        link.is_opening = false;
        link.tries += 1;
        // Whoever only gave up says nothing about the server.
        link.problem = opened.as_ref().err().filter(|_| !cancel.is_cancelled()).cloned();
        link.session = opened.as_ref().ok().cloned();
        link.was_there |= opened.is_ok();
        self.opened.notify_all();
        opened
    }

    fn open(&self, cancel: &Cancel) -> Result<Session, Problem> {
        let client = self.client.get().cloned();
        let client = client.unwrap_or_else(|| json!({ "name": "zerzura-connect", "version": env!("CARGO_PKG_VERSION") }));
        let hello = json!({ "protocolVersion": PROTOCOLS[PROTOCOLS.len() - 1], "capabilities": {}, "clientInfo": client });
        let mut request = message("initialize", &hello);
        request["id"] = self.next.fetch_add(1, Ordering::Relaxed).into();
        let reply = match self.send("POST", None, Some(&request), Some(TO_ANSWER), None, cancel) {
            Ok(reply) => reply,
            Err(Trouble::NotSent(problem)) => return Err(problem),
            Err(Trouble::BrokeOff) => return Err(NOT_RUNNING.into()),
        };
        match (reply.status, reply.session, &reply.body["result"]) {
            (200, Some(id), introduction) if introduction.is_object() => {
                // The revision asks for it. There is nothing to do when it does not arrive.
                let begun = message("notifications/initialized", &json!({}));
                let _ = self.send("POST", Some(&id), Some(&begun), Some(TO_ANSWER), None, cancel);
                Ok(Session { id, introduction: introduction.clone() })
            }
            (401, ..) => Err(WRONG_KEY.into()),
            _ => Err(NOT_RUNNING.into()),
        }
    }

    /// Sends one request on a connection of its own. Waits a while for a server that was there before.
    fn send(
        &self,
        method: &str,
        session: Option<&str>,
        message: Option<&Value>,
        limit: Option<Duration>,
        work: Option<&Work>,
        cancel: &Cancel,
    ) -> Result<Reply, Trouble> {
        let not_sent = |text: &str| Trouble::NotSent(text.into());
        let body = message.map(Value::to_string).unwrap_or_default();
        let patience = if lock(&self.link).was_there { self.patience } else { Duration::ZERO };
        let started = Instant::now();
        loop {
            let sent = Door::find(&self.settings).and_then(|door| {
                let mut stream = door.open().map_err(|_| Problem::from(NOT_RUNNING))?;
                let head = door.head(method, session, body.len());
                if work.is_some_and(|work| !work.holds(&stream)) || cancel.is_cancelled() {
                    return Err("Cancelled.".into());
                }
                let _ = stream.set_nodelay(true);
                // While a part of it is missing, the server does not begin.
                let written = stream.set_read_timeout(limit).and_then(|()| stream.write_all(format!("{head}{body}").as_bytes()));
                written.map(|()| stream).map_err(|_| NOT_RUNNING.into())
            });
            match sent {
                Ok(stream) => return receive(&stream).map_err(|_| Trouble::BrokeOff),
                Err(problem) if cancel.is_cancelled() || started.elapsed() >= patience => return Err(Trouble::NotSent(problem)),
                Err(_) => cancel.sleep(LOOK_AGAIN).map_err(|_| not_sent("Cancelled."))?,
            }
        }
    }

    fn cancel(&self, id: &Value) {
        let found = lock(&self.works).iter().find(|work| work.id == *id && !work.cancel.is_cancelled()).cloned();
        if let Some(work) = found {
            work.end();
        }
    }

    /// The client has hung up: nothing goes on without it, and the server forgets the session.
    fn end(&self) {
        let calls: Vec<_> = lock(&self.works).iter().filter(|work| work.is_call).cloned().collect();
        for call in calls {
            call.end();
        }
        // The rest is quick, and what was asked in one go with the end is still answered.
        let started = Instant::now();
        while !lock(&self.works).is_empty() && started.elapsed() < TO_END {
            thread::sleep(Duration::from_millis(5));
        }
        let session = {
            let mut link = lock(&self.link);
            link.is_closed = true;
            // It is not waited for anymore.
            link.was_there = false;
            link.session.take()
        };
        if let Some(session) = session {
            let _ = self.send("DELETE", Some(&session.id), None, Some(TO_END), None, &Cancel::new());
        }
    }
}
