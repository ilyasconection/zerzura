//! Starts the program and uses it on a real desktop the way an assistant does: `check_all.exe <result file>`.
//! `zerzura.exe` has to lie beside it. It opens its own Calculator, shows one question for 15 seconds that nobody
//! has to answer, and ends by pressing the stop keys. Everything takes less than a minute.

#[cfg(not(windows))]
fn main() {}

#[cfg(windows)]
fn main() {
    check::main();
}

#[cfg(windows)]
mod check {
    use std::collections::hash_map::RandomState;
    use std::fs;
    use std::hash::{BuildHasher, Hasher};
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::thread;
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};
    use windows::Win32::UI::Input::KeyboardAndMouse::*;
    use zerzura_core::consent;
    use zerzura_windows::install::UserSeal;

    const LIMIT: Duration = Duration::from_secs(58);

    struct Client {
        port: u16,
        token: String,
        session: String,
        next: AtomicU64,
    }

    struct Reply {
        status: u16,
        headers: String,
        body: Value,
    }

    struct Called {
        is_error: bool,
        text: String,
        picture: String,
        ms: u128,
    }

    impl Client {
        fn request(&self, method: &str, body: &str) -> Result<Reply, String> {
            let failed = |e: std::io::Error| e.to_string();
            let mut stream = TcpStream::connect(("127.0.0.1", self.port)).map_err(failed)?;
            stream.set_read_timeout(Some(Duration::from_secs(40))).map_err(failed)?;
            let mut head = format!("{method} /mcp HTTP/1.1\r\nhost: 127.0.0.1:{}\r\nconnection: close\r\n", self.port);
            head += &format!("authorization: Bearer {}\r\ncontent-length: {}\r\n", self.token, body.len());
            if !self.session.is_empty() {
                head += &format!("mcp-session-id: {}\r\n", self.session);
            }
            stream.write_all(format!("{head}\r\n{body}").as_bytes()).map_err(failed)?;
            let mut answer = Vec::new();
            stream.read_to_end(&mut answer).map_err(failed)?;
            let answer = String::from_utf8_lossy(&answer);
            let (headers, body) = answer.split_once("\r\n\r\n").ok_or("no answer")?;
            Ok(Reply {
                status: headers.split(' ').nth(1).and_then(|status| status.parse().ok()).unwrap_or(0),
                headers: headers.to_lowercase(),
                body: serde_json::from_str(body).unwrap_or_default(),
            })
        }

        fn ask(&self, method: &str, params: Value) -> Result<Reply, String> {
            let id = self.next.fetch_add(1, Ordering::Relaxed);
            self.request("POST", &json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }).to_string())
        }

        fn open(port: u16, token: &str) -> Result<(Self, Value), String> {
            let mut client = Self { port, token: token.into(), session: String::new(), next: AtomicU64::new(1) };
            let reply = client
                .ask("initialize", json!({ "protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": { "name": "check" } }))?;
            let session = reply.headers.lines().find_map(|line| line.strip_prefix("mcp-session-id: "));
            client.session = session.ok_or_else(|| format!("no session, status {}", reply.status))?.into();
            Ok((client, reply.body["result"].clone()))
        }

        fn call(&self, tool: &str, args: Value) -> Result<Called, String> {
            let started = Instant::now();
            let reply = self.ask("tools/call", json!({ "name": tool, "arguments": args }))?;
            let ms = started.elapsed().as_millis();
            let result = &reply.body["result"];
            let parts = result["content"].as_array().ok_or_else(|| format!("{tool}: no result, status {}", reply.status))?;
            let all = |kind: &str, field: &str| -> Vec<&str> {
                parts.iter().filter(|part| part["type"] == kind).filter_map(|part| part[field].as_str()).collect()
            };
            let (text, picture) = (all("text", "text").join("\n"), all("image", "data").concat());
            Ok(Called { is_error: result["isError"] == true, text, picture, ms })
        }

        fn done(&self, tool: &str, args: Value) -> Result<Called, String> {
            let called = self.call(tool, args)?;
            if called.is_error { Err(format!("{tool}: {}", called.text)) } else { Ok(called) }
        }
    }

    struct Report {
        file: PathBuf,
        text: String,
        passed: usize,
        failed: usize,
    }

    impl Report {
        fn line(&mut self, line: &str) {
            println!("{line}");
            self.text += line;
            self.text += "\r\n";
            let _ = fs::write(&self.file, &self.text);
        }

        fn check(&mut self, what: &str, passed: bool, detail: &str) {
            *(if passed { &mut self.passed } else { &mut self.failed }) += 1;
            let detail: String = detail.replace(['\r', '\n'], " | ").chars().take(300).collect();
            self.line(&format!("{} {what}: {detail}", if passed { "PASS" } else { "FAIL" }));
        }
    }

    fn random() -> String {
        (0..4).map(|_| format!("{:016x}", RandomState::new().build_hasher().finish())).collect()
    }

    fn start(program: &Path, settings: &Path) -> Result<(Child, u128), String> {
        let started = Instant::now();
        let mut command = Command::new(program);
        command.args(["serve", "--config"]).arg(settings).stdout(Stdio::piped());
        let mut child = command.spawn().map_err(|e| format!("{}: {e}", program.display()))?;
        let mut line = String::new();
        BufReader::new(child.stdout.take().ok_or("no output")?).read_line(&mut line).map_err(|e| e.to_string())?;
        if line.contains("listens") { Ok((child, started.elapsed().as_millis())) } else { Err("it did not start".into()) }
    }

    /// An older Zerzura gives them back a while after its last work. Pressing them before that would stop that one.
    fn stop_keys_are_free() -> bool {
        let started = Instant::now();
        while started.elapsed() < Duration::from_secs(110) {
            if unsafe { RegisterHotKey(None, 1, MOD_CONTROL | MOD_ALT, VK_F12.0.into()) }.is_ok() {
                return unsafe { UnregisterHotKey(None, 1) }.is_ok();
            }
            thread::sleep(Duration::from_millis(250));
        }
        false
    }

    /// The keys of a person: they carry no mark of Zerzura.
    fn press_stop() {
        press(&[VK_CONTROL, VK_MENU, VK_F12]);
    }

    /// A key that no app uses.
    fn press_nothing() {
        press(&[VK_F24]);
    }

    fn press(keys: &[VIRTUAL_KEY]) {
        let key = |key: VIRTUAL_KEY, up: bool| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT { wVk: key, dwFlags: if up { KEYEVENTF_KEYUP } else { KEYBD_EVENT_FLAGS::default() }, ..Default::default() },
            },
        };
        let events: Vec<_> = keys.iter().map(|k| key(*k, false)).chain(keys.iter().rev().map(|k| key(*k, true))).collect();
        unsafe { SendInput(&events, size_of::<INPUT>() as i32) };
    }

    /// With the usual settings, and input that carries no mark of Zerzura, as from a person. Nobody answers the card.
    fn while_in_use(program: &Path, folder: &Path, token: &str) -> Result<String, String> {
        let port = TcpListener::bind("127.0.0.1:0").and_then(|free| free.local_addr()).map_err(|e| e.to_string())?.port();
        let file = folder.join("in-use.json");
        let settings = json!({ "tokenFile": folder.join("token"), "port": port, "language": "id", "mode": "safe", "buttonSeconds": 3 });
        fs::write(&file, settings.to_string()).map_err(|e| e.to_string())?;
        let (mut child, _) = start(program, &file)?;
        let held = Client::open(port, token).and_then(|(client, _)| {
            press_nothing();
            thread::scope(|scope| {
                let waiting = scope.spawn(|| client.call("desktop_start", json!({ "task": "uji coba, tidak perlu dijawab" })));
                thread::sleep(Duration::from_secs(8));
                let is_held = !waiting.is_finished();
                let _ = child.kill();
                let _ = child.wait();
                if is_held {
                    Ok("held for 8 s".to_owned())
                } else {
                    Err(format!("it was not held: {:?}", waiting.join().map(|it| it.map(|it| it.text))))
                }
            })
        });
        let _ = child.kill();
        let _ = child.wait();
        held
    }

    /// The card goes away by itself when the computer is left alone, and then the work goes on.
    fn left_alone(program: &Path, folder: &Path, token: &str) -> Result<String, String> {
        let port = TcpListener::bind("127.0.0.1:0").and_then(|free| free.local_addr()).map_err(|e| e.to_string())?.port();
        let file = folder.join("left-alone.json");
        let settings = json!({ "tokenFile": folder.join("token"), "port": port, "language": "id", "mode": "safe", "buttonSeconds": 3, "inUseSeconds": 4 });
        fs::write(&file, settings.to_string()).map_err(|e| e.to_string())?;
        let (mut child, _) = start(program, &file)?;
        let answer = Client::open(port, token).and_then(|(client, _)| {
            press_nothing();
            client.call("desktop_start", json!({ "task": "uji coba, tidak perlu dijawab" }))
        });
        let _ = child.kill();
        let _ = child.wait();
        let answer = answer?;
        let is_right = !answer.is_error && (3_500..9_000).contains(&answer.ms);
        let text = format!("{} ms, {}", answer.ms, answer.text);
        if is_right { Ok(text) } else { Err(format!("it did not go on as it should: {text}")) }
    }

    /// The ref of the first line that holds the text.
    fn reference(lines: &str, text: &str) -> Result<String, String> {
        let line = lines.lines().find(|line| line.contains(text)).ok_or_else(|| format!("nothing with {text}"))?;
        line.split_whitespace().find(|word| word.starts_with("@s")).map(str::to_owned).ok_or_else(|| format!("no ref in {line}"))
    }

    /// What a client gets that starts `connect` and says this.
    fn through_connect(program: &Path, settings: &Path, messages: &[Value]) -> Result<Vec<Value>, String> {
        let failed = |e: std::io::Error| e.to_string();
        let mut command = Command::new(program);
        command.args(["connect", "--config"]).arg(settings).stdin(Stdio::piped()).stdout(Stdio::piped());
        let mut child = command.spawn().map_err(failed)?;
        let (mut input, output) = (child.stdin.take().ok_or("no input")?, child.stdout.take().ok_or("no output")?);
        let mut lines = BufReader::new(output).lines();
        let mut answers = Vec::new();
        for message in messages {
            input.write_all(format!("{message}\n").as_bytes()).map_err(failed)?;
            let line = lines.next().ok_or("it ended")?.map_err(failed)?;
            answers.push(serde_json::from_str(&line).map_err(|e| format!("{e}: {line}"))?);
        }
        drop(input);
        let rest = lines.count();
        let ended = child.wait().map_err(failed)?;
        if rest == 0 && ended.success() { Ok(answers) } else { Err(format!("{rest} more lines, {ended}")) }
    }

    pub fn main() {
        // As the program itself does. Without it the linker leaves half of its table behind, and Windows refuses to start this.
        if let Err(error) = zerzura_windows::admin::only_libraries_of_windows() {
            eprintln!("{}", error.message);
        }
        let Some(file) = std::env::args_os().nth(1).map(PathBuf::from) else {
            eprintln!("Usage: check_all <result file>");
            std::process::exit(2);
        };
        let mut report = Report { file, text: String::new(), passed: 0, failed: 0 };
        if !stop_keys_are_free() {
            report.check("the stop keys are free", false, "another program has them, such as a Zerzura that is in use");
            return;
        }
        let started = Instant::now();
        let folder = std::env::temp_dir().join(format!("zerzura-check-{}", std::process::id()));
        let mut child = None;
        let outcome = run(&mut report, &folder, &mut child, started);
        if let Err(e) = outcome {
            report.check("the run", false, &e);
        }
        if let Some(mut child) = child {
            let _ = child.kill();
            let _ = child.wait();
        }
        let _ = consent::forget(&folder.join("config.json"), &UserSeal);
        let _ = fs::remove_dir_all(&folder);
        report.check("its folder is removed", !folder.exists(), "");
        let end = format!("DONE in {:.1} s: {} passed, {} failed", started.elapsed().as_secs_f64(), report.passed, report.failed);
        report.line(&end);
    }

    fn run(report: &mut Report, folder: &Path, running: &mut Option<Child>, started: Instant) -> Result<(), String> {
        let failed = |e: std::io::Error| e.to_string();
        let program = std::env::current_exe().map_err(failed)?.with_file_name("zerzura.exe");
        let port = TcpListener::bind("127.0.0.1:0").and_then(|free| free.local_addr()).map_err(failed)?.port();
        let token = random();
        fs::create_dir_all(folder).map_err(failed)?;
        fs::write(folder.join("token"), &token).map_err(failed)?;
        let log = folder.join("actions.jsonl");
        let settings = json!({ "tokenFile": folder.join("token"), "logFile": log, "port": port, "language": "id", "mode": "bypass", "buttonSeconds": 3, "inUseSeconds": 0 });
        let file = folder.join("config.json");
        fs::write(&file, settings.to_string()).map_err(failed)?;
        // Bypass needs the yes of the owner too, who started this check.
        let yes = consent::sealed(&file, &UserSeal).map_err(|e| e.message)?;
        fs::write(consent::file(&file), yes).map_err(failed)?;

        let (child, ms) = start(&program, &file)?;
        // It must not stay behind when something here hangs.
        let id = child.id();
        *running = Some(child);
        thread::spawn(move || {
            thread::sleep(LIMIT.saturating_sub(started.elapsed()));
            let _ = Command::new("taskkill").args(["/F", "/PID", &id.to_string()]).stdout(Stdio::null()).stderr(Stdio::null()).status();
            std::process::exit(9);
        });
        report.check("it starts", ms < 1000, &format!("{ms} ms"));

        let stranger = Client { port, token: random(), session: String::new(), next: AtomicU64::new(1) };
        let refused = stranger.ask("initialize", json!({}))?.status;
        report.check("a wrong key is turned away", refused == 401, &format!("status {refused}"));

        let (client, about) = Client::open(port, &token)?;
        let tools = client.ask("tools/list", json!({}))?.body["result"]["tools"].clone();
        let sizes = [about["instructions"].as_str().unwrap_or_default().len(), tools.to_string().len()];
        report.check(
            "tools",
            tools.as_array().is_some_and(|all| all.len() > 15),
            &format!("{} tools, instructions and tools have {sizes:?} characters", tools.as_array().map_or(0, Vec::len)),
        );

        let windows = client.done("desktop_list_windows", json!({}))?;
        report.check("windows", windows.ms < 100, &format!("{} ms", windows.ms));

        let meta = json!({ "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} });
        let ask = |id: u64, method: &str, mut params: Value| {
            params["_meta"] = meta.clone();
            json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params })
        };
        let list = json!({ "name": "desktop_list_windows" });
        let begun = Instant::now();
        let answers = through_connect(&program, &file, &[ask(1, "server/discover", json!({})), ask(2, "tools/call", list)])?;
        let text = answers[1]["result"]["content"][0]["text"].as_str().unwrap_or_default();
        report.check(
            "a program as the connection",
            answers[0]["result"]["supportedVersions"][0] == "2026-07-28" && answers[1]["result"]["isError"] == false && !text.is_empty(),
            &format!("{} ms, {text}", begun.elapsed().as_millis()),
        );
        let nobody =
            through_connect(&program, &folder.join("nobody.json"), &[ask(1, "tools/call", json!({ "name": "desktop_list_windows" }))])?;
        let text = nobody[0]["result"]["content"][0]["text"].as_str().unwrap_or_default();
        report.check("without Zerzura it says what to do", text.contains("not installed"), text);

        report.check("somebody at the computer is asked first", true, &while_in_use(&program, folder, &token)?);
        report.check("it goes on once the computer was left alone", true, &left_alone(&program, folder, &token)?);

        let launched = client.done("desktop_launch", json!({ "app": "calc" }))?;
        let window: u64 = launched
            .text
            .split(|c: char| !c.is_ascii_digit())
            .find_map(|word| word.parse().ok().filter(|n| *n > 999))
            .ok_or(launched.text.clone())?;
        report.check("start Calculator", launched.ms < 5000, &format!("{} ms, {}", launched.ms, launched.text));

        let mut keys = Vec::new();
        let mut times = Vec::new();
        for id in ["num1Button", "num2Button", "plusButton", "num3Button", "equalButton"] {
            let found = client.done("desktop_find", json!({ "window_id": window, "native_id": id, "exact": true }))?;
            times.push(found.ms);
            keys.push(reference(&found.text, "@s")?);
        }
        report.check(
            "find five buttons",
            times[0] < 1700 && times[1..].iter().all(|ms| *ms < 200),
            &format!("ms {times:?}, the first one waits for the window to fill"),
        );

        let steps: Vec<_> = keys.iter().map(|key| json!({ "tool": "desktop_click", "ref_id": key })).collect();
        let result = json!({ "find": { "window_id": window, "native_id": "CalculatorResults", "everything": true } });
        let batch = client.done("desktop_batch", json!({ "steps": steps, "then": result }))?;
        report.check("12+3= in one call", batch.text.contains("15") && batch.ms < 3000, &format!("{} ms, {}", batch.ms, batch.text));

        let picture = client.done("desktop_screenshot", json!({ "window_id": window }))?;
        report.check(
            "picture",
            picture.picture.len() > 1000 && picture.ms < 500,
            &format!("{} ms, {} characters", picture.ms, picture.picture.len()),
        );

        let own = client.call("files_list", json!({ "path": folder }))?;
        report.check("its own folder is closed", own.is_error && own.text.contains("belongs to Zerzura"), &own.text);

        let closed = client.done("desktop_window", json!({ "window_id": window, "action": "close" }))?;
        report.check("close Calculator", true, &format!("{} ms", closed.ms));

        let question = json!({ "question": "Uji coba Zerzura, tidak perlu dijawab. Kotak ini hilang sendiri.", "choices": ["Baik", "Oke"], "timeout_seconds": 15 });
        let asked = client.call("ask_user", question)?;
        report.check(
            "a question nobody answers",
            (14_000..18_000).contains(&asked.ms) || !asked.is_error,
            &format!("{} ms, {}", asked.ms, asked.text),
        );

        let stopped = thread::scope(|scope| {
            // Not for a text: a page that is being read is read to its end, and that says nothing about stop.
            let waiting = scope.spawn(|| client.call("desktop_wait", json!({ "title": "this never appears", "timeout_ms": 20_000 })));
            thread::sleep(Duration::from_millis(1500));
            let pressed = Instant::now();
            press_stop();
            let answer = waiting.join().map_err(|_| "it broke off".to_owned())??;
            Ok::<_, String>((answer, pressed.elapsed().as_millis()))
        })?;
        let (answer, ms) = stopped;
        report.check(
            "the stop keys end the work",
            answer.is_error && answer.text.contains("pressed Stop") && ms < 500,
            &format!("{ms} ms, {}", answer.text),
        );
        let after = client.call("desktop_click", json!({ "x": 5, "y": 5 }))?;
        report.check("nothing works after stop", after.is_error && after.text.contains("Stop"), &after.text);

        let log = fs::read_to_string(&log).map_err(failed)?;
        report.check(
            "the log holds no key and no question",
            !log.contains(&token) && !log.contains("Uji coba"),
            &format!("{} lines", log.lines().count()),
        );
        Ok(())
    }
}
