// A session of Claude Code is blocked while one of its agents waits on the
// person, and only so long. The events here are in the order that Claude
// Code 2.1.355 sent them.
mod common;

use common::{Sandbox, TestServer, assert_ok, stderr};
use serde_json::{Value, json};
use std::cell::Cell;
use std::path::PathBuf;
use std::process::Output;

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
        use std::io::Write;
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

    fn state(&self) -> String {
        let (_, text) = self.server.as_ref().unwrap().get("/api/v1/p/alpha/agents");
        let agents: Value = serde_json::from_str(&text).unwrap();
        agents[0]["state"].as_str().unwrap().to_string()
    }

    fn waits(&self) -> PathBuf {
        self.sb.root.join("home/ag-dev/waits")
    }

    fn kept(&self) -> usize {
        let Ok(sessions) = std::fs::read_dir(self.waits()) else {
            return 0;
        };
        sessions
            .map(|s| std::fs::read_dir(s.unwrap().path()).unwrap().count())
            .sum()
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

    s.notified("elicitation_dialog");
    s.typed("and then this");
    assert_eq!(s.state(), "blocked");
    s.prompt("no, do that");
    assert_eq!(s.state(), "working");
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

// What a dialog of an MCP server belongs to is not known, so the end of some
// agent's tools does not end the block.
#[test]
fn a_dialog_holds_the_block_until_the_turn_ends() {
    let s = Session::new();
    s.asks(Some(SUB));
    s.notified("elicitation_dialog");
    s.answered(Some(SUB));
    assert_eq!(s.state(), "blocked");
    s.hook("stop", json!({}));
    assert_eq!(s.state(), "idle");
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
    let mut read = 0;
    for session in std::fs::read_dir(s.waits()).unwrap() {
        for file in std::fs::read_dir(session.unwrap().path()).unwrap() {
            let held = std::fs::read_to_string(file.unwrap().path()).unwrap();
            assert_eq!(held, "turn-0");
            read += 1;
        }
    }
    assert_eq!(read, 1);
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
