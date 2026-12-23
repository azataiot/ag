// A session of Claude Code is blocked while one of its agents waits on the
// person, and only so long. The events here are in the order that Claude
// Code 2.1.355 sent them.
mod common;

use common::{Sandbox, TestServer, assert_ok, stderr};
use serde_json::{Value, json};
use std::cell::Cell;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Output;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

const SUB: &str = "a39ab582287388e57";
const OTHER: &str = "aaeede5dc86fe0303";

struct Session {
    sb: Sandbox,
    server: Option<TestServer>,
    folder: PathBuf,
    id: &'static str,
    // The process of Claude Code, which each hook gets in CLAUDE_PID.
    pid: Option<u32>,
    turn: Cell<u32>,
}

impl Session {
    fn new() -> Session {
        let sb = Sandbox::new();
        let data = sb.server_data();
        std::fs::create_dir_all(data.data.join("projects/alpha/docs")).unwrap();
        let server = data.start(&sb);
        sb.connect(&server, "dev");
        let folder = sb.root.join("work");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("ag.toml"), "[project]\nname = \"alpha\"\n").unwrap();
        let session = Session {
            sb,
            server: Some(server),
            folder,
            id: "c-1",
            pid: Some(std::process::id()),
            turn: Cell::new(0),
        };
        assert_ok(&session.ag(&["mail", "name", "worker"], &json!({})));
        session
    }

    fn ag(&self, args: &[&str], input: &Value) -> Output {
        let bin = env!("CARGO_BIN_EXE_ag");
        let mut command = self.sb.command(bin, "dev", &self.folder, args);
        command
            .env("CLAUDECODE", "1")
            .env("CLAUDE_CODE_SESSION_ID", self.id);
        if let Some(pid) = self.pid {
            command.env("CLAUDE_PID", pid.to_string());
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        drop(stdin);
        child.wait_with_output().unwrap()
    }

    // A hook gives Claude Code no answer and the person no error.
    fn hook(&self, event: &str, mut input: Value) {
        input["cwd"] = json!(self.folder);
        input["prompt_id"] = json!(format!("turn-{}", self.turn.get()));
        let out = self.ag(&["mail", "hook", event], &input);
        assert_ok(&out);
        assert!(out.stdout.is_empty(), "{event}: {out:?}");
        assert_eq!(stderr(&out), "", "{event}");
    }

    fn asks(&self, agent: Option<&str>) {
        self.hook("asks", of(agent));
    }

    fn answered(&self, agent: Option<&str>) {
        self.hook("answered", of(agent));
    }

    fn notified(&self, kind: &str) {
        self.hook("notify", json!({"notification_type": kind}));
    }

    // Claude Code tells its main agent that a subagent ended.
    fn told_of(&self, agent: &str) {
        self.prompt(&format!(
            "<task-notification>\n<task-id>{agent}</task-id>\n</task-notification>"
        ));
    }

    fn starts(&self, source: &str) {
        self.hook("session-start", json!({"source": source}));
    }

    // A prompt that the person types while a turn runs joins that turn.
    fn typed(&self, text: &str) {
        self.hook("prompt", json!({"prompt": text}));
    }

    fn prompt(&self, text: &str) {
        self.turn.set(self.turn.get() + 1);
        self.hook("prompt", json!({"prompt": text}));
    }

    fn gets_mail(&self) {
        for args in [
            &["mail", "room", "open", "builds", "--member", "@worker"][..],
            &["mail", "send", "--to", "@worker", "Try the cache"][..],
        ] {
            let bin = env!("CARGO_BIN_EXE_ag");
            let mut command = self.sb.command(bin, "dev", &self.folder, args);
            assert_ok(&command.output().unwrap());
        }
    }

    // Holds the files of all sessions until it is dropped.
    fn holds_files(&self) -> std::fs::File {
        let last = std::fs::File::options()
            .write(true)
            .open(self.waits().join("last"))
            .unwrap();
        last.lock().unwrap();
        last
    }

    fn state(&self) -> String {
        let (_, text) = self.server.as_ref().unwrap().get("/api/v1/p/alpha/agents");
        let agents: Value = serde_json::from_str(&text).unwrap();
        agents[0]["state"].as_str().unwrap().to_string()
    }

    fn waits(&self) -> PathBuf {
        self.sb.root.join("home/ag-dev/waits")
    }

    // What is kept of blocks and of who waits.
    fn marks(&self) -> Vec<PathBuf> {
        let folders = std::fs::read_dir(self.waits()).into_iter().flatten();
        folders
            .filter_map(|folder| std::fs::read_dir(folder.unwrap().path()).ok())
            .flatten()
            .map(|file| file.unwrap().path())
            .filter(|file| file.extension().unwrap() != "here")
            .collect()
    }

    fn kept(&self) -> usize {
        self.marks().len()
    }

    // The same hook, through another address of the server.
    fn through(&self, base: &str, event: &str, mut input: Value) -> std::process::Child {
        input["cwd"] = json!(self.folder);
        input["prompt_id"] = json!(format!("turn-{}", self.turn.get()));
        let bin = env!("CARGO_BIN_EXE_ag");
        let args = ["mail", "hook", event];
        let mut child = self
            .sb
            .command(bin, "dev", &self.folder, &args)
            .env("CLAUDECODE", "1")
            .env("CLAUDE_CODE_SESSION_ID", self.id)
            .env("CLAUDE_PID", self.pid.unwrap().to_string())
            .env("AG_SERVER_URL", base)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let mut stdin = child.stdin.take().unwrap();
        stdin.write_all(input.to_string().as_bytes()).unwrap();
        child
    }
}

// An address of the server that holds each request until it may go on.
struct Gate {
    base: String,
    came: Receiver<()>,
    go: Sender<()>,
    done: Receiver<()>,
}

impl Gate {
    fn new(server: &str) -> Gate {
        let to = server.trim_start_matches("http://").to_string();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let own = listener.local_addr().unwrap().to_string();
        let base = format!("http://{own}");
        let (tell_came, came) = channel();
        let (go, may_go) = channel::<()>();
        let (tell_done, done) = channel();
        std::thread::spawn(move || {
            let (mut client, _) = listener.accept().unwrap();
            let request = whole_request(&mut client);
            assert!(request.contains("/agents/state"), "{request}");
            tell_came.send(()).unwrap();
            may_go.recv().unwrap();
            let answer = forward(&request, &own, &to);
            let text = String::from_utf8_lossy(&answer);
            assert!(text.starts_with("HTTP/1.1 200"), "{text}");
            // A hook that was killed hears no answer.
            let _ = client.write_all(&answer);
            tell_done.send(()).unwrap();
        });
        Gate {
            base,
            came,
            go,
            done,
        }
    }

    fn holds(&self) {
        self.came.recv_timeout(Duration::from_secs(20)).unwrap();
    }

    fn opens(&self) {
        self.go.send(()).unwrap();
        self.done.recv_timeout(Duration::from_secs(20)).unwrap();
    }
}

// Sends a request to the server and gives back its answer.
fn forward(request: &str, own: &str, to: &str) -> Vec<u8> {
    let mut server = TcpStream::connect(to).unwrap();
    let request = request
        .replacen("\r\n", "\r\nConnection: close\r\n", 1)
        .replace(own, to);
    server.write_all(request.as_bytes()).unwrap();
    let mut answer = Vec::new();
    server.read_to_end(&mut answer).unwrap();
    answer
}

// An address of the server that holds back its answer to one kind of request,
// and says when it was asked.
fn slow(server: &str, kind: &'static str, wait: Duration) -> (String, Receiver<()>) {
    let to = server.trim_start_matches("http://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let own = listener.local_addr().unwrap().to_string();
    let base = format!("http://{own}");
    let (tell, asked) = channel();
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let request = whole_request(&mut client);
            let answer = forward(&request, &own, &to);
            if request.lines().next().unwrap().contains(kind) {
                tell.send(()).unwrap();
                std::thread::sleep(wait);
            }
            client.write_all(&answer).unwrap();
        }
    });
    (base, asked)
}

// An address of the server where only the report of a state goes wrong: it
// fails, or gets no answer.
fn no_states(server: &str, hangs: bool) -> String {
    let to = server.trim_start_matches("http://").to_string();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let own = listener.local_addr().unwrap().to_string();
    let base = format!("http://{own}");
    std::thread::spawn(move || {
        let mut open = Vec::new();
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let request = whole_request(&mut client);
            if request.contains("/agents/state") {
                if hangs {
                    open.push(client);
                } else {
                    let answer = "HTTP/1.1 500 Internal Server Error\r\n\
                                  Connection: close\r\nContent-Length: 0\r\n\r\n";
                    client.write_all(answer.as_bytes()).unwrap();
                }
                continue;
            }
            client.write_all(&forward(&request, &own, &to)).unwrap();
        }
    });
    base
}

fn whole_request(client: &mut TcpStream) -> String {
    let mut read = Vec::new();
    let mut part = [0; 4096];
    loop {
        let n = client.read(&mut part).unwrap();
        read.extend_from_slice(&part[..n]);
        let text = String::from_utf8(read.clone()).unwrap();
        if let Some((head, body)) = text.split_once("\r\n\r\n") {
            let size = head
                .lines()
                .find_map(|l| {
                    l.to_lowercase()
                        .strip_prefix("content-length:")?
                        .trim()
                        .parse()
                        .ok()
                })
                .unwrap_or(0);
            if body.len() >= size {
                return text;
            }
        }
        assert!(n > 0, "the request ended early: {text}");
    }
}

fn of(agent: Option<&str>) -> Value {
    match agent {
        Some(id) => json!({"agent_id": id, "tool_input": {"command": "marker-in-a-command"}}),
        None => json!({"tool_input": {"command": "marker-in-a-command"}}),
    }
}

// A process that was there and is not any more.
fn ended() -> u32 {
    let mut child = std::process::Command::new("true").spawn().unwrap();
    child.wait().unwrap();
    child.id()
}

#[test]
fn a_yes_ends_the_block() {
    let s = Session::new();
    s.prompt("go");
    s.asks(None);
    assert_eq!(s.state(), "working");
    s.notified("permission_prompt");
    assert_eq!(s.state(), "blocked");
    // What does not read as an event answers for nobody.
    let cut = json!("{\"agent_id\": \"a39");
    assert_ok(&s.ag(&["mail", "hook", "answered"], &cut));
    assert_eq!(s.state(), "blocked");
    s.answered(None);
    assert_eq!(s.state(), "working");
    assert_eq!(s.kept(), 0);
}

// Claude Code hides an open dialog while the person types, so a prompt can
// come before the answer. After a No to the main agent it is the first event.
#[test]
fn only_a_prompt_of_the_next_turn_answers_for_the_main_agent() {
    let s = Session::new();
    s.prompt("go");
    s.asks(None);
    s.notified("permission_prompt");
    s.typed("and then this");
    assert_eq!(s.state(), "blocked");
    s.prompt("no, do that");
    assert_eq!(s.state(), "working");
    assert_eq!(s.kept(), 0);
}

// The end of a turn names the work that goes on without it.
#[test]
fn no_agent_waits_when_nothing_runs() {
    let s = Session::new();
    s.prompt("go");
    s.asks(Some(SUB));
    s.notified("permission_prompt");
    let runs = json!([{"id": SUB, "type": "subagent", "status": "running"}]);
    s.hook("stop", json!({"background_tasks": runs}));
    assert_eq!(s.state(), "blocked");
    s.hook("stop", json!({"background_tasks": []}));
    assert_eq!(s.state(), "idle");
    assert_eq!(s.kept(), 0);
}

// A rule, a hook or the auto mode answers with no person: Claude Code sends
// no notification then, and the tool may run for long.
#[test]
fn a_request_that_no_person_sees_blocks_nothing() {
    let s = Session::new();
    s.prompt("go");
    s.asks(None);
    assert_eq!(s.state(), "working");
    s.answered(None);
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "idle");
    assert_eq!(s.kept(), 0);
}

#[test]
fn a_session_stays_blocked_while_another_of_its_agents_waits() {
    let s = Session::new();
    s.prompt("go");
    s.asks(Some(SUB));
    s.notified("permission_prompt");
    // The main agent goes on, ends its turn, and hears of an agent that
    // ended, all while the first one still waits.
    s.answered(None);
    assert_eq!(s.state(), "blocked");
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "blocked");
    s.prompt(&format!(
        "<task-notification>\n<task-id>{OTHER}</task-id>\n</task-notification>"
    ));
    assert_eq!(s.state(), "blocked");
    s.prompt("and something else");
    assert_eq!(s.state(), "blocked");
    s.notified("idle_prompt");
    assert_eq!(s.state(), "blocked");
    s.starts("compact");
    s.starts("resume");
    assert_eq!(s.state(), "blocked");
    // Two wait, and one is answered.
    s.asks(Some(OTHER));
    s.answered(Some(SUB));
    assert_eq!(s.state(), "blocked");
    s.answered(Some(OTHER));
    assert_eq!(s.state(), "working");
    assert_eq!(s.kept(), 0);
}

// Claude Code sends no event for the agent itself when its person stops it.
#[test]
fn a_stopped_agent_does_not_wait_any_more() {
    let s = Session::new();
    s.asks(Some(SUB));
    s.notified("permission_prompt");
    s.prompt(&format!(
        "<task-notification>\n<task-id>{SUB}</task-id>\n<status>killed</status>\n</task-notification>"
    ));
    assert_eq!(s.state(), "working");
}

// A dialog of an MCP server can outlive the turn and every agent.
#[test]
fn a_dialog_holds_the_block_until_its_answer() {
    let s = Session::new();
    s.prompt("go");
    s.asks(Some(SUB));
    s.notified("elicitation_dialog");
    s.answered(Some(SUB));
    s.answered(None);
    assert_eq!(s.state(), "blocked");
    s.told_of(OTHER);
    s.hook("stop", json!({}));
    s.hook("stop", json!({"background_tasks": []}));
    s.notified("idle_prompt");
    assert_eq!(s.state(), "blocked");
    // The turn had ended, so the session is idle again.
    s.notified("elicitation_response");
    assert_eq!(s.state(), "idle");
    assert_eq!(s.kept(), 0);
}

// Claude Code tells again of a dialog that is still open, 6 s after another
// was answered or a prompt was sent over it.
#[test]
fn a_dialog_that_is_still_open_blocks_again() {
    let s = Session::new();
    s.prompt("go");
    s.notified("elicitation_dialog");
    s.notified("elicitation_url_dialog");
    s.notified("elicitation_response");
    s.notified("elicitation_url_dialog");
    assert_eq!(s.state(), "blocked");
    s.typed("and then this");
    assert_eq!(s.state(), "working");
    s.notified("elicitation_url_dialog");
    assert_eq!(s.state(), "blocked");
    // The hook of its answer was lost.
    s.prompt("and something else");
    assert_eq!(s.state(), "working");
    assert_eq!(s.kept(), 0);
}

#[test]
fn a_dialog_and_a_permission_each_need_their_answer() {
    for dialog_first in [true, false] {
        let s = Session::new();
        s.prompt("go");
        s.notified("elicitation_dialog");
        s.asks(Some(SUB));
        s.notified("permission_prompt");
        let answer = |dialog: bool| match dialog {
            true => s.notified("elicitation_response"),
            false => s.answered(Some(SUB)),
        };
        answer(dialog_first);
        assert_eq!(s.state(), "blocked", "dialog first: {dialog_first}");
        answer(!dialog_first);
        assert_eq!(s.state(), "working", "dialog first: {dialog_first}");
    }
}

// The server was away when the agent began to wait.
#[test]
fn a_block_that_the_server_missed_is_told_again() {
    let s = Session::new();
    s.prompt("go");
    let away = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", away.local_addr().unwrap());
    drop(away);
    for kind in ["elicitation_dialog", "permission_prompt"] {
        let missed = || {
            let input = json!({"notification_type": kind});
            let out = s.through(&base, "notify", input).wait_with_output();
            assert_ne!(stderr(&out.unwrap()), "", "the server answered");
            assert_eq!(s.state(), "working");
        };
        s.asks(Some(SUB));
        missed();
        s.told_of(OTHER);
        assert_eq!(s.state(), "blocked");
        let (_, page) = s.server.as_ref().unwrap().get("/api/v1/p/alpha/agents");
        let why = match kind {
            "permission_prompt" => "waits for a permission",
            _ => "asks a question",
        };
        assert!(page.contains(why), "{page}");
        s.notified("elicitation_response");
        s.answered(Some(SUB));
        assert_eq!(s.state(), "working");

        s.asks(Some(SUB));
        missed();
        s.hook("stop", json!({}));
        assert_eq!(s.state(), "blocked");
        s.notified("elicitation_response");
        s.answered(Some(SUB));
        s.prompt("go on");
        assert_eq!(s.state(), "working");
    }
}

#[test]
fn what_a_session_left_behind_goes_with_it() {
    let mut s = Session::new();
    s.asks(Some(SUB));
    s.notified("permission_prompt");
    s.hook("end", json!({"reason": "other"}));
    assert_eq!(s.state(), "gone");
    assert_eq!(s.kept(), 0);

    // Killed while an agent waited: the process that takes the session up
    // again starts free.
    s.pid = Some(ended());
    s.asks(Some(SUB));
    s.notified("permission_prompt");
    assert_eq!(s.state(), "blocked");
    assert!(s.kept() > 0);
    s.pid = Some(std::process::id());
    s.starts("resume");
    assert_eq!(s.state(), "idle");
    assert_eq!(s.kept(), 0);
    s.prompt("go on");
    assert_eq!(s.state(), "working");
}

// The same session, open in two terminals.
#[test]
fn one_process_does_not_answer_for_another() {
    let mut s = Session::new();
    let mut first = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    s.pid = Some(first.id());
    s.asks(None);
    s.notified("permission_prompt");
    s.pid = Some(std::process::id());
    s.starts("resume");
    s.asks(None);
    s.answered(None);
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "blocked");
    s.pid = Some(first.id());
    s.answered(None);
    assert_eq!(s.state(), "working");
    first.kill().unwrap();
    first.wait().unwrap();
}

// A Claude Code with the hook entries of an earlier ag, or one too old to
// name its process: the next prompt or the end of the turn ends the block.
#[test]
fn without_the_requests_a_block_ends_as_it_did() {
    for pid in [Some(std::process::id()), None] {
        let mut s = Session::new();
        s.pid = pid;
        s.notified("permission_prompt");
        assert_eq!(s.state(), "blocked");
        s.answered(None);
        assert_eq!(s.state(), "blocked");
        s.hook("stop", json!({}));
        assert_eq!(s.state(), "idle");
        s.notified("permission_prompt");
        s.prompt("go");
        assert_eq!(s.state(), "working");
    }
}

#[test]
fn a_folder_that_takes_no_file_changes_nothing_else() {
    let s = Session::new();
    std::fs::write(s.waits(), "a file in its place").unwrap();
    s.prompt("go");
    s.asks(None);
    s.notified("permission_prompt");
    assert_eq!(s.state(), "blocked");
    s.answered(None);
    assert_eq!(s.state(), "blocked");
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "idle");
    s.starts("startup");
    s.hook("end", json!({}));
    assert_eq!(s.state(), "gone");
}

// The end of each step of an agent runs a hook, so it asks the server only
// when it ends a block. Only the turn of a request is kept.
#[test]
fn an_ordinary_step_asks_no_server() {
    let mut s = Session::new();
    s.asks(None);
    let marks = s.marks();
    assert_eq!(marks.len(), 1, "{marks:?}");
    assert_eq!(std::fs::read_to_string(&marks[0]).unwrap(), "turn-0");
    s.server = None;
    s.answered(None);
    s.answered(None);
    s.asks(Some(SUB));
    s.answered(Some(SUB));
    let out = s.ag(&["mail", "hook", "prompt"], &json!({}));
    assert_ne!(stderr(&out), "", "the server still answers");
}

// Only the first session with no name can take the name of its harness. The
// next one has no mail to read, and a state all the same.
#[test]
fn a_session_with_no_name_to_take_is_idle_too() {
    let mut s = Session::new();
    s.id = "c-2";
    assert_ok(&s.ag(&["mail", "name", "claude"], &json!({})));
    s.id = "c-3";
    s.prompt("go");
    let idle = || {
        let (_, page) = s.server.as_ref().unwrap().get("/work/sessions");
        page.matches(">idle</span>").count()
    };
    assert_eq!(idle(), 0);
    let input = json!({"cwd": s.folder});
    let out = s.ag(&["mail", "hook", "stop"], &input);
    assert_ok(&out);
    assert!(stderr(&out).contains("has no name"), "{out:?}");
    assert_eq!(idle(), 1);
    s.prompt("go");
    assert_eq!(idle(), 0);
    let input = json!({"cwd": s.folder, "source": "resume"});
    assert_ok(&s.ag(&["mail", "hook", "session-start"], &input));
    assert_eq!(idle(), 1);
}

// The report of an answer is on its way when another agent asks. It reaches
// the server after the block, also when its hook was killed by then.
#[test]
fn a_late_answer_does_not_end_a_newer_block() {
    for killed in [false, true] {
        let s = Session::new();
        s.prompt("go");
        s.asks(Some(SUB));
        s.notified("permission_prompt");
        let gate = Gate::new(&s.server.as_ref().unwrap().base);
        let mut late = s.through(&gate.base, "answered", of(Some(SUB)));
        gate.holds();
        if killed {
            late.kill().unwrap();
        }
        s.asks(Some(OTHER));
        s.notified("permission_prompt");
        gate.opens();
        late.wait().unwrap();
        assert_eq!(s.state(), "blocked", "killed: {killed}");
        s.prompt("and this");
        assert_eq!(s.state(), "blocked", "killed: {killed}");
        s.answered(Some(OTHER));
        assert_eq!(s.state(), "working", "killed: {killed}");
    }
}

#[test]
fn a_late_block_does_not_come_back_after_the_answer() {
    let s = Session::new();
    s.prompt("go");
    s.asks(Some(SUB));
    let gate = Gate::new(&s.server.as_ref().unwrap().base);
    let input = json!({"notification_type": "permission_prompt"});
    let mut late = s.through(&gate.base, "notify", input);
    gate.holds();
    s.answered(Some(SUB));
    assert_eq!(s.state(), "working");
    gate.opens();
    late.wait().unwrap();
    assert_eq!(s.state(), "working");
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "idle");
}

// A step of an agent waits for its hook, so a server that does not answer
// holds it only for a moment. The next prompt tells the state again.
#[test]
fn a_server_that_does_not_answer_holds_no_step() {
    let s = Session::new();
    let silent = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", silent.local_addr().unwrap());
    let took = |event: &str, input: Value| {
        let began = Instant::now();
        let out = s.through(&base, event, input).wait_with_output().unwrap();
        assert_ok(&out);
        assert!(out.stdout.is_empty(), "{event}: {out:?}");
        assert_ne!(stderr(&out), "", "{event}: the server answered");
        began.elapsed()
    };
    s.prompt("go");
    s.asks(None);
    s.notified("permission_prompt");
    let step = took("answered", of(None));
    assert!(step < Duration::from_secs(5), "{step:?}");
    s.notified("elicitation_dialog");
    let kind = json!({"notification_type": "elicitation_response"});
    let answer = took("notify", kind);
    assert!(answer < Duration::from_secs(5), "{answer:?}");
    assert_eq!(s.state(), "blocked");
    s.prompt("and this");
    assert_eq!(s.state(), "working");
}

// An idle session can be woken, which would type into the one that works.
#[test]
fn a_session_works_while_one_of_its_processes_does() {
    let mut s = Session::new();
    let mut first = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let own = std::process::id();
    s.pid = Some(first.id());
    s.prompt("a long turn");
    s.pid = Some(own);
    s.starts("resume");
    assert_eq!(s.state(), "working");
    s.notified("elicitation_dialog");
    assert_eq!(s.state(), "blocked");
    s.notified("elicitation_response");
    assert_eq!(s.state(), "working");
    s.prompt("a short one");
    s.hook("stop", json!({}));
    s.notified("idle_prompt");
    assert_eq!(s.state(), "working");
    s.pid = Some(first.id());
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "idle");
    first.kill().unwrap();
    first.wait().unwrap();
}

// Another hook holds the files for long. What it changes is not known, so
// only a block is told.
#[test]
fn a_hook_that_cannot_look_ends_no_block() {
    let s = Session::new();
    s.prompt("go");
    s.asks(None);
    let last = s.holds_files();
    s.notified("permission_prompt");
    assert_eq!(s.state(), "blocked");
    let began = Instant::now();
    s.answered(None);
    let step = began.elapsed();
    assert!(step < Duration::from_secs(5), "{step:?}");
    s.prompt("and this");
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "blocked");
    last.unlock().unwrap();
    s.prompt("and this");
    assert_eq!(s.state(), "working");
    assert_eq!(s.kept(), 0);
}

// The server marks mail as read when a hook collects it, so no later hook
// hands it out again.
#[test]
fn mail_reaches_the_agent_when_its_state_does_not_reach_the_server() {
    for event in ["stop", "session-start"] {
        for hangs in [false, true] {
            let s = Session::new();
            s.gets_mail();
            let base = no_states(&s.server.as_ref().unwrap().base, hangs);
            let began = Instant::now();
            let input = json!({"source": "startup"});
            let out = s.through(&base, event, input).wait_with_output().unwrap();
            let took = began.elapsed();
            let case = format!("{event}, hangs: {hangs}, {took:?}: {out:?}");
            assert_ok(&out);
            assert_ne!(stderr(&out), "", "the state arrived: {case}");
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            assert!(text.contains("Try the cache"), "{case}");
            // Claude Code stops the hook after 15 s.
            assert!(took < Duration::from_secs(8), "{case}");
        }
    }
}

// The mail comes when the hook has little time left, and another hook holds
// the files. Claude Code stops a hook after 15 s and drops its output.
fn late_mail(event: &str, kind: &'static str, held_before: bool) {
    let s = Session::new();
    s.prompt("go");
    s.gets_mail();
    let late = Duration::from_millis(13_500);
    let (base, asked) = slow(&s.server.as_ref().unwrap().base, kind, late);
    let before = held_before.then(|| s.holds_files());
    let began = Instant::now();
    let hook = s.through(&base, event, json!({"source": "startup"}));
    asked.recv_timeout(Duration::from_secs(5)).unwrap();
    let after = (!held_before).then(|| s.holds_files());
    let out = hook.wait_with_output().unwrap();
    let took = began.elapsed();
    drop((before, after));
    assert_ok(&out);
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("Try the cache"), "{out:?}");
    assert!(took >= late, "{took:?}");
    assert!(took < Duration::from_secs(15), "{took:?}");
}

#[test]
fn late_mail_at_a_stop_is_handed_over_in_time() {
    late_mail("stop", "/mail?", false);
}

#[test]
fn late_mail_at_a_start_is_handed_over_in_time() {
    late_mail("session-start", "/mail?", false);
}

#[test]
fn a_start_collects_its_mail_before_it_waits_for_the_files() {
    late_mail("session-start", "/read ", true);
}

// Who waits is not known then.
#[test]
fn a_stop_that_cannot_list_the_files_ends_no_block() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = Session::new();
    let mut other = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    s.pid = Some(other.id());
    s.prompt("go");
    s.asks(None);
    s.notified("permission_prompt");
    s.pid = Some(std::process::id());
    s.starts("resume");
    let folder = s.waits().join("claude-c-1");
    let mode = |mode| std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode));
    mode(0o300).unwrap();
    s.hook("stop", json!({}));
    let state = s.state();
    mode(0o700).unwrap();
    assert_eq!(state, "blocked");
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "blocked");
    s.pid = Some(other.id());
    s.answered(None);
    assert_eq!(s.state(), "working");
    other.kill().unwrap();
    other.wait().unwrap();
}

// Who else has the session open is not known then.
#[test]
fn an_exit_that_cannot_list_the_files_does_not_say_gone() {
    use std::os::unix::fs::PermissionsExt;
    let mut s = Session::new();
    let mut other = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    s.pid = Some(other.id());
    s.prompt("go");
    s.pid = Some(std::process::id());
    s.starts("resume");
    let folder = s.waits().join("claude-c-1");
    let mode = |mode| std::fs::set_permissions(&folder, PermissionsExt::from_mode(mode));
    mode(0o300).unwrap();
    s.hook("end", json!({}));
    mode(0o700).unwrap();
    assert_eq!(s.state(), "working");
    other.kill().unwrap();
    other.wait().unwrap();
}

// No later hook of the session can tell that it is gone.
#[test]
fn the_last_exit_is_told_while_another_hook_holds_the_files() {
    for released in [true, false] {
        let s = Session::new();
        s.starts("startup");
        s.prompt("go");
        let last = s.holds_files();
        let base = &s.server.as_ref().unwrap().base;
        let began = Instant::now();
        let mut end = s.through(base, "end", json!({}));
        if released {
            std::thread::sleep(Duration::from_secs(4));
            assert_eq!(s.state(), "working");
            last.unlock().unwrap();
        }
        assert!(end.wait().unwrap().success());
        let took = began.elapsed();
        assert!(took < Duration::from_secs(13), "{took:?}");
        assert_eq!(s.state(), "gone", "released: {released}");
        assert_eq!(s.kept(), 0);
    }
}

#[test]
fn an_exit_that_cannot_look_long_enough_leaves_the_other_process() {
    let mut s = Session::new();
    let mut other = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    s.pid = Some(other.id());
    s.asks(None);
    s.notified("permission_prompt");
    s.pid = Some(std::process::id());
    s.starts("resume");
    let last = s.holds_files();
    s.hook("end", json!({}));
    assert_eq!(s.state(), "blocked");
    last.unlock().unwrap();
    s.pid = Some(other.id());
    s.answered(None);
    assert_eq!(s.state(), "working");
    other.kill().unwrap();
    other.wait().unwrap();
}

#[test]
fn a_session_is_gone_with_its_last_process() {
    let mut s = Session::new();
    let mut first = std::process::Command::new("sleep")
        .arg("60")
        .spawn()
        .unwrap();
    let own = std::process::id();
    let first_pid = first.id();

    // The one that does not wait leaves first.
    s.pid = Some(first_pid);
    s.starts("startup");
    s.asks(None);
    s.notified("permission_prompt");
    s.pid = Some(own);
    s.starts("resume");
    s.hook("end", json!({}));
    assert_eq!(s.state(), "blocked");

    // The one that waits leaves first, and the other works.
    s.starts("resume");
    s.prompt("go");
    assert_eq!(s.state(), "blocked");
    s.pid = Some(first_pid);
    s.hook("end", json!({}));
    assert_eq!(s.state(), "working");
    s.pid = Some(own);
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "idle");

    // Its turn began with an earlier ag, which left no mark of the process.
    s.pid = Some(first_pid);
    s.asks(None);
    s.notified("permission_prompt");
    s.pid = Some(own);
    s.starts("resume");
    s.hook("end", json!({}));
    assert_eq!(s.state(), "blocked");

    // One that was killed keeps nothing alive.
    s.pid = Some(first_pid);
    s.starts("resume");
    first.kill().unwrap();
    first.wait().unwrap();
    s.pid = Some(own);
    s.hook("end", json!({}));
    assert_eq!(s.state(), "gone");
}
