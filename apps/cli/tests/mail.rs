// ag mail over the API: two agents and a person in a room.
mod common;

use common::Sandbox;
use serde_json::{Value, json};
use std::io::BufRead;
use std::time::{Duration, Instant};

fn text(out: &std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

struct Running {
    child: std::process::Child,
    base: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn start(sb: &Sandbox, data: &str) -> Running {
    let mut child = sb
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "host",
            &sb.root,
            &["server", "--data", data, "start", "--listen", "127.0.0.1:0"],
        )
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line
        .trim()
        .strip_prefix("listening on ")
        .unwrap()
        .to_string();
    Running {
        child,
        base: format!("http://{addr}"),
    }
}

struct Api {
    http: ureq::Agent,
    base: String,
}

impl Api {
    fn call(&self, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", self.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = self.http.run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap();
        let value = serde_json::from_str(&text).unwrap_or(Value::String(text));
        (status, value)
    }

    fn ok(&self, method: &str, path: &str, token: &str, body: Value) -> Value {
        let (status, value) = self.call(method, path, token, body);
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {value}"
        );
        value
    }
}

fn api(base: &str) -> Api {
    Api {
        http: ureq::Agent::config_builder()
            .http_status_as_error(false)
            .max_redirects(0)
            .build()
            .new_agent(),
        base: base.to_string(),
    }
}

fn session(api: &Api, person: &str, agent: &str) -> String {
    let started = api.ok(
        "POST",
        "/sessions",
        person,
        json!({"agent": agent, "machine": "dev"}),
    );
    started["token"].as_str().unwrap().to_string()
}

#[test]
fn agents_and_a_person_write_in_a_room_through_the_api() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let ana = text(&ag(&["person", "add", "Ana"]))
        .lines()
        .nth(1)
        .unwrap()
        .to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let api = api(&server.base);

    let lead = session(&api, &ana, "claude");
    let codex = session(&api, &ana, "codex");
    let named = api.ok("PUT", "/p/demo/agents/@lead", &lead, json!({}));
    assert_eq!(named["name"], "lead");
    api.ok("PUT", "/p/demo/agents/codex", &codex, json!({}));
    let agents = api.ok("GET", "/p/demo/agents", &ana, json!({}));
    assert_eq!(agents.as_array().unwrap().len(), 2);

    // An agent opens a room only once its person allows it.
    let room = json!({"name": "fix", "purpose": "Fix login", "members": ["@codex"]});
    assert_eq!(
        api.call("POST", "/p/demo/rooms", &lead, room.clone()).0,
        403
    );
    api.ok(
        "POST",
        "/p/demo/agents/lead/rooms",
        &ana,
        json!({"allow": true}),
    );
    let opened = api.ok("POST", "/p/demo/rooms", &lead, room);
    assert_eq!(opened["state"], "open");
    assert_eq!(opened["members"][0]["member"], "@lead");
    assert_eq!(opened["members"][0]["role"], "lead");

    // A wait answers as soon as mail arrives.
    let waiting = {
        let api = Api {
            http: api.http.clone(),
            base: api.base.clone(),
        };
        let codex = codex.clone();
        std::thread::spawn(move || {
            let started = Instant::now();
            let found = api.ok("GET", "/p/demo/mail?unread=true&wait=20", &codex, json!({}));
            (found, started.elapsed())
        })
    };
    std::thread::sleep(Duration::from_millis(700));
    let sent = api.ok(
        "POST",
        "/p/demo/mail",
        &lead,
        json!({"to": ["@codex"], "body": "Fix the login test", "task": true}),
    );
    assert_eq!(sent["kind"], "task");
    let (found, took) = waiting.join().unwrap();
    assert!(took < Duration::from_secs(10), "waited {took:?}");
    assert_eq!(found[0]["message"]["id"], sent["id"]);
    assert_eq!(found[0]["addressed"], true);

    let id = sent["id"].as_i64().unwrap();
    let opened = api.ok(
        "POST",
        &format!("/p/demo/mail/{id}/read"),
        &codex,
        json!({}),
    );
    assert!(
        opened["text"]
            .as_str()
            .unwrap()
            .contains("from=\"@lead\" from_kind=\"agent\""),
        "{opened}"
    );
    let unread = api.ok("GET", "/p/demo/mail/unread", &codex, json!({}));
    assert_eq!(unread["unread"], 0);

    // The stream sends the next message as an event.
    let stream = {
        let base = server.base.clone();
        let lead = lead.clone();
        std::thread::spawn(move || {
            let http = ureq::Agent::config_builder()
                .http_status_as_error(false)
                .build()
                .new_agent();
            let mut response = http
                .get(format!("{base}/api/v1/p/demo/mail/stream?after={id}"))
                .header("Authorization", format!("Bearer {lead}"))
                .call()
                .unwrap();
            let reader = std::io::BufReader::new(response.body_mut().as_reader());
            let mut seen = Vec::new();
            for line in reader.lines() {
                let line = line.unwrap();
                let done = line.starts_with("data:");
                seen.push(line);
                if done {
                    break;
                }
            }
            seen
        })
    };
    std::thread::sleep(Duration::from_millis(500));
    let done = api.ok(
        "POST",
        &format!("/p/demo/mail/{id}/done"),
        &codex,
        json!({"passed": true, "note": "green"}),
    );
    assert_eq!(done["body"], "Done, passed: green");
    let seen = stream.join().unwrap().join("\n");
    assert!(seen.contains("event: mail"), "{seen}");
    assert!(seen.contains("Done, passed: green"), "{seen}");

    // People read all of it; agents may not.
    let all = api.ok("GET", "/p/demo/mail/all", &ana, json!({}));
    assert_eq!(all.as_array().unwrap().len(), 2);
    assert_eq!(api.call("GET", "/p/demo/mail/all", &lead, json!({})).0, 403);

    // Only a person deletes, by the room's name.
    assert_eq!(
        api.call("DELETE", "/p/demo/rooms/fix?confirm=fix", &lead, json!({}))
            .0,
        403
    );
    assert_eq!(
        api.call("DELETE", "/p/demo/rooms/fix?confirm=no", &ana, json!({}))
            .0,
        400
    );
    let gone = api.ok("DELETE", "/p/demo/rooms/fix?confirm=fix", &ana, json!({}));
    assert_eq!(gone["state"], "deleted");
    let back = api.ok("POST", "/p/demo/rooms/fix/restore", &ana, json!({}));
    assert_eq!(back["state"], "open");
    let archived = api.ok("POST", "/p/demo/rooms/fix/archive", &ana, json!({}));
    assert_eq!(archived["state"], "archived");
}
