// Approval requests on docs: an agent asks for one thing in a doc, and only
// a person answers, on the doc's page, for the bytes that the page showed.

mod common;

use common::*;
use std::path::PathBuf;

const PLAN: &str = "# Plan\n\nKeep the store in files.\n";

struct Desk {
    sb: Sandbox,
    server: TestServer,
}

impl Desk {
    // A project `demo` with the doc `plan` at this status, and two files
    // beside its text.
    fn new(status: &str) -> Desk {
        let sb = Sandbox::new();
        let server = sb.server_seeded(|data| {
            let folder = data.join("projects/demo/docs/plan");
            write(
                &folder.join("index.md"),
                &format!("---\ntitle: Search plan\ntype: plan\nstatus: {status}\n---\n\n{PLAN}"),
            );
            write(&folder.join("adr/001.md"), "# Storage\n\nUse files.\n");
            write(&folder.join("spec.md"), "# Spec\n\nOne call.\n");
        });
        Desk { sb, server }
    }

    fn file(&self, rel: &str) -> PathBuf {
        self.server.data.join("projects/demo/docs/plan").join(rel)
    }

    fn text(&self) -> String {
        std::fs::read_to_string(self.file("index.md")).unwrap()
    }

    fn status(&self) -> String {
        ag_core::docs::frontmatter(&self.text())["status"].clone()
    }

    fn subject(&self) -> String {
        ag_core::docs::review_subject(&self.text())
    }

    fn rounds(&self) -> Vec<ag_core::comments::Round> {
        ag_core::comments::load(&self.file("comments"))
            .unwrap()
            .rounds
    }

    fn call(&self, method: &str, path: &str, auth: &str, body: serde_json::Value) -> (u16, String) {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", self.server.base))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = http().run(request).unwrap();
        (
            response.status().as_u16(),
            response.body_mut().read_to_string().unwrap(),
        )
    }

    // An agent session of the person with this token.
    fn agent_of(&self, token: &str) -> String {
        let (code, body) = self.call(
            "POST",
            "/sessions",
            &format!("Bearer {token}"),
            serde_json::json!({"agent": "claude", "machine": "dev"}),
        );
        assert_eq!(code, 201, "{body}");
        let started: serde_json::Value = serde_json::from_str(&body).unwrap();
        format!("Bearer {}", started["token"].as_str().unwrap())
    }

    fn agent(&self) -> String {
        self.agent_of(&self.server.token)
    }

    // A form that the page of `plan` sends, with somebody's token.
    fn form(&self, auth: &str, action: &str, form: &[(&str, &str)]) -> (u16, String) {
        let mut response = http()
            .post(format!("{}/p/demo/docs/plan/{action}", self.server.base).trim_end_matches('/'))
            .header("Origin", &self.server.base)
            .header("Authorization", auth)
            .send_form(form.iter().copied())
            .unwrap();
        (
            response.status().as_u16(),
            response.body_mut().read_to_string().unwrap(),
        )
    }

    // An agent's request through the API: its answer's status and JSON.
    fn ask(&self, auth: &str, body: serde_json::Value) -> (u16, serde_json::Value) {
        let (code, body) = self.call("POST", "/p/demo/docs/plan/requests", auth, body);
        (code, serde_json::from_str(&body).unwrap())
    }

    fn asked(&self, auth: &str, body: serde_json::Value) -> i64 {
        let (code, request) = self.ask(auth, body);
        assert_eq!(code, 201, "{request}");
        request["id"].as_i64().unwrap()
    }

    fn sha(&self, rel: &str) -> String {
        sha256_hex(&std::fs::read(self.file(rel)).unwrap())
    }

    fn request(&self, auth: &str, id: i64) -> serde_json::Value {
        let path = format!("/p/demo/approvals/{id}/request");
        let (code, body) = self.call("GET", &path, auth, serde_json::Value::Null);
        assert_eq!(code, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    fn review(&self, auth: &str) -> serde_json::Value {
        let path = "/p/demo/docs/plan/review?wait=0";
        let (code, body) = self.call("GET", path, auth, serde_json::Value::Null);
        assert_eq!(code, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    }

    fn decide(&self, form: &[(&str, &str)]) -> (u16, String) {
        self.form(&self.server.bearer(), "decide", form)
    }
}

fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

#[test]
fn a_waiting_doc_with_no_request_is_answered_for_the_text_that_was_shown() {
    let desk = Desk::new("awaiting_approval");
    let shown = desk.subject();
    std::fs::write(
        desk.file("index.md"),
        desk.text().replace("in files", "in a table"),
    )
    .unwrap();
    let (code, said) = desk.decide(&[("decision", "approve"), ("seen", &shown)]);
    assert_eq!(code, 409, "{said}");
    assert!(
        said.contains("changed since this page was opened"),
        "{said}"
    );
    assert_eq!(desk.status(), "awaiting_approval");
    assert!(desk.rounds().is_empty());
    let (code, _) = desk.decide(&[("decision", "approve")]);
    assert_eq!(code, 409, "a form with no hash names no text");
    assert!(desk.rounds().is_empty());

    let (code, said) = desk.decide(&[("decision", "approve"), ("seen", &desk.subject())]);
    assert_eq!(code, 303, "{said}");
    assert_eq!(desk.status(), "approved");
    assert_eq!(desk.rounds()[0].verdict, "approve");

    let (code, _) = desk.decide(&[("decision", "approve"), ("seen", &desk.subject())]);
    assert_eq!(code, 409, "nobody asks any more");
    assert_eq!(desk.rounds().len(), 1);
}

#[test]
fn a_send_back_needs_a_note_and_returns_the_doc_to_its_discussion() {
    let desk = Desk::new("awaiting_approval");
    let seen = desk.subject();
    let (code, _) = desk.decide(&[("decision", "send_back"), ("seen", &seen), ("note", " ")]);
    assert_eq!(code, 400);
    assert!(desk.rounds().is_empty());
    let (code, said) = desk.decide(&[
        ("decision", "send_back"),
        ("seen", &seen),
        ("note", "Name the owner."),
    ]);
    assert_eq!(code, 303, "{said}");
    assert_eq!(desk.status(), "in_discussion");
    assert_eq!(desk.rounds()[0].verdict, "request_changes");
    // The page from before the send back cannot approve the same text.
    let (code, _) = desk.decide(&[("decision", "approve"), ("seen", &seen)]);
    assert_eq!(code, 409);
    assert_eq!(desk.status(), "in_discussion");
    assert_eq!(desk.rounds().len(), 1);
}

#[test]
fn a_person_who_only_reads_a_project_answers_nothing_in_it() {
    let desk = Desk::new("awaiting_approval");
    let added = desk
        .sb
        .server_cmd(&desk.server.data, &["person", "add", "Bo"]);
    assert_ok(&added);
    let bo = format!("Bearer {}", stdout(&added).lines().nth(1).unwrap());
    for grant in [["Ana", "demo", ""], ["Bo", "demo", "--read"]] {
        let args = [&["access", "grant"], &grant[..]].concat();
        let args: Vec<&str> = args.into_iter().filter(|a| !a.is_empty()).collect();
        assert_ok(&desk.sb.server_cmd(&desk.server.data, &args));
    }
    let agent = desk.agent();
    let adr = desk.asked(&agent, serde_json::json!({"files": ["adr/001.md"]}));
    let (adr, sha, seen) = (adr.to_string(), desk.sha("adr/001.md"), desk.subject());
    for (request, seen) in [("", &seen), (&*adr, &sha)] {
        for decision in ["approve", "send_back"] {
            let form = [
                ("request", request),
                ("decision", decision),
                ("seen", seen),
                ("note", "x"),
            ];
            let (code, said) = desk.form(&bo, "decide", &form);
            assert_eq!(code, 403, "{decision}: {said}");
        }
    }
    assert_eq!(desk.status(), "awaiting_approval");
    assert!(desk.rounds().is_empty());
    let page = desk.look(&bo, PLAN_PAGE);
    assert!(page.contains("Do you approve this plan?"), "{page}");
    offers_no_yes(&page);
}

#[test]
fn a_doc_that_nobody_asks_about_is_not_decided() {
    for status in ["draft", "in_discussion", "approved", "superseded"] {
        let desk = Desk::new(status);
        let seen = desk.subject();
        let (code, said) = desk.decide(&[("decision", "approve"), ("seen", &seen)]);
        assert_eq!(code, 409, "{status}: {said}");
        assert_eq!(desk.status(), status);
        assert!(desk.rounds().is_empty(), "{status}");
    }
}

#[test]
fn an_agent_session_answers_no_request_on_the_page() {
    let desk = Desk::new("awaiting_approval");
    let (agent, seen) = (desk.agent(), desk.subject());
    for decision in ["approve", "send_back", "withdraw"] {
        let form = [("decision", decision), ("seen", &seen), ("note", "x")];
        let (code, said) = desk.form(&agent, "decide", &form);
        assert_eq!(code, 403, "{decision}: {said}");
    }
    assert_eq!(desk.status(), "awaiting_approval");
    assert!(desk.rounds().is_empty());
}

#[test]
fn a_yes_on_a_decision_record_leaves_the_plan_as_it_was() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let plan = desk.asked(&agent, serde_json::json!({}));
    assert_eq!(desk.status(), "awaiting_approval");
    let adr = desk.asked(
        &agent,
        serde_json::json!({"files": ["adr/001.md"], "label": "storage decision", "why": "Step 2 builds on it."}),
    );
    assert_ne!(plan, adr);
    let again = desk.asked(&agent, serde_json::json!({}));
    assert_eq!(again, plan, "the same question is asked once");

    let (plan_id, adr_id) = (plan.to_string(), adr.to_string());
    let (subject, sha) = (desk.subject(), desk.sha("adr/001.md"));
    let (code, said) = desk.decide(&[
        ("request", &plan_id),
        ("decision", "approve"),
        ("seen", &subject),
    ]);
    assert_eq!(code, 303, "{said}");
    assert_eq!(desk.status(), "approved");
    let (code, said) = desk.decide(&[
        ("request", &adr_id),
        ("decision", "send_back"),
        ("seen", &sha),
        ("note", "Say why not a table."),
        ("view", "adr/001.md"),
    ]);
    assert_eq!(code, 303, "{said}");
    assert_eq!(desk.status(), "approved", "a file never moves the status");

    // Both answers came before the agent looked: one look lists both.
    let seen = desk.review(&agent);
    assert_eq!(seen["state"], "round", "{seen}");
    let all = seen["requests"]["all"].as_array().unwrap();
    assert_eq!(all.len(), 2, "{seen}");
    assert_eq!(
        (&all[0]["id"], &all[0]["holds"]),
        (&plan.into(), &true.into())
    );
    assert_eq!(
        (&all[1]["id"], &all[1]["holds"]),
        (&adr.into(), &false.into())
    );
    assert_eq!(all[1]["state"], "denied");
    assert_eq!(all[1]["note"], "Say why not a table.");
    assert_eq!(seen["requests"]["open"], false);

    // Asking for what is approved already is refused.
    let (code, said) = desk.ask(&agent, serde_json::json!({}));
    assert_eq!(code, 409, "{said}");
}

#[test]
fn an_answer_is_for_the_bytes_of_each_file_that_was_shown() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.asked(
        &agent,
        serde_json::json!({"files": ["spec.md", "adr/001.md"], "label": "design"}),
    );
    assert_eq!(desk.status(), "in_discussion", "no request names the text");
    let request = id.to_string();
    let shown = format!("{} {}", desk.sha("adr/001.md"), desk.sha("spec.md"));
    std::fs::write(desk.file("spec.md"), "# Spec\n\nTwo calls.\n").unwrap();
    let approve = |seen: &str| {
        desk.decide(&[
            ("request", &request),
            ("decision", "approve"),
            ("seen", seen),
        ])
    };
    let (code, said) = approve(&shown);
    assert_eq!(code, 409, "{said}");
    assert!(said.contains("spec.md changed"), "{said}");
    assert!(desk.rounds().is_empty());
    assert_eq!(desk.request(&agent, id)["state"], "pending");

    let shown = format!("{} {}", desk.sha("adr/001.md"), desk.sha("spec.md"));
    assert_eq!(approve(&shown).0, 303);
    assert_eq!(desk.request(&agent, id)["holds"], true);
    assert_eq!(approve(&shown).0, 409, "an answer is given once");

    std::fs::write(desk.file("spec.md"), "# Spec\n\nThree calls.\n").unwrap();
    let now = desk.request(&agent, id);
    assert_eq!(now["holds"], false);
    assert_eq!(now["gaps"][0], "spec.md: approved, then edited");
    assert_eq!(now["gaps"].as_array().unwrap().len(), 1);

    // The person takes the yes back, for both files.
    let (code, said) = desk.decide(&[("request", &request), ("decision", "withdraw")]);
    assert_eq!(code, 303, "{said}");
    assert_eq!(desk.request(&agent, id)["state"], "denied");
    let (code, _) = desk.decide(&[("request", &request), ("decision", "withdraw")]);
    assert_eq!(code, 409);
}

#[test]
fn a_yes_that_a_later_yes_replaced_takes_nothing_back() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let first = desk.asked(&agent, serde_json::json!({})).to_string();
    let approve = |id: &str| {
        desk.decide(&[
            ("request", id),
            ("decision", "approve"),
            ("seen", &desk.subject()),
        ])
    };
    assert_eq!(approve(&first).0, 303);
    std::fs::write(desk.file("index.md"), desk.text().replace("files", "rows")).unwrap();
    let second = desk.asked(&agent, serde_json::json!({})).to_string();
    assert_eq!(desk.status(), "approved", "the earlier yes stays in view");
    assert_eq!(approve(&second).0, 303);
    let rounds = desk.rounds().len();
    let (code, said) = desk.decide(&[("request", &first), ("decision", "withdraw")]);
    assert_eq!(code, 409, "{said}");
    assert_eq!(desk.rounds().len(), rounds);

    // Withdraw approval on the page takes back the one that stands.
    assert_eq!(desk.form(&desk.server.bearer(), "reopen", &[]).0, 303);
    assert_eq!(desk.status(), "in_discussion");
    let id: i64 = second.parse().unwrap();
    let now = desk.request(&agent, id);
    assert_eq!(
        (&now["state"], &now["holds"]),
        (&"denied".into(), &false.into())
    );
}

#[test]
fn an_agent_session_decides_no_request_anywhere() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.asked(&agent, serde_json::json!({}));
    let (request, seen) = (id.to_string(), desk.subject());
    for decision in ["approve", "send_back", "withdraw"] {
        let form = [
            ("request", request.as_str()),
            ("decision", decision),
            ("seen", &seen),
            ("note", "x"),
        ];
        let (code, said) = desk.form(&agent, "decide", &form);
        assert_eq!(code, 403, "{decision}: {said}");
    }
    for who in [&agent, &desk.server.bearer()] {
        for action in ["approve", "always", "deny", "use"] {
            let path = format!("/p/demo/approvals/{id}/{action}");
            let (code, said) = desk.call("POST", &path, who, serde_json::json!({}));
            assert_eq!(code, 403, "{action}: {said}");
            assert!(said.contains("/p/demo/docs/plan"), "{said}");
        }
    }
    let state = serde_json::json!({"status": "approved"});
    let (code, _) = desk.call("PUT", "/p/demo/docs/plan/state", &agent, state);
    assert_eq!(code, 403);
    assert_eq!(desk.request(&agent, id)["state"], "pending");
    assert!(desk.rounds().is_empty());

    // Only an agent asks.
    let (code, said) = desk.ask(&desk.server.bearer(), serde_json::json!({}));
    assert_eq!(code, 400, "{said}");
}

#[test]
fn a_request_names_files_that_are_there_on_a_doc_that_is_live() {
    let desk = Desk::new("draft");
    let agent = desk.agent();
    for (file, want) in [
        ("adr/002.md", 404),
        ("ADR/001.md", 404),
        ("comments/x.json", 404),
        ("../plan/spec.md", 404),
    ] {
        let (code, said) = desk.ask(&agent, serde_json::json!({"files": [file]}));
        assert_eq!(code, want, "{file}: {said}");
    }
    let state = serde_json::json!({"status": "superseded"});
    let (code, _) = desk.call("PUT", "/p/demo/docs/plan/state", &agent, state);
    assert_eq!(code, 200);
    let (code, said) = desk.ask(&agent, serde_json::json!({"files": ["spec.md"]}));
    assert_eq!(code, 409, "{said}");
}

#[test]
fn an_agent_takes_its_question_back() {
    let desk = Desk::new("draft");
    let agent = desk.agent();
    let id = desk.asked(&agent, serde_json::json!({}));
    assert_eq!(desk.review(&agent)["requests"]["open"], true);
    let path = format!("/p/demo/approvals/{id}/withdraw");
    let (code, said) = desk.call("POST", &path, &agent, serde_json::json!({}));
    assert_eq!(code, 200, "{said}");
    assert_eq!(desk.status(), "in_discussion");
    let now = desk.request(&agent, id);
    assert_eq!(now["state"], "expired");
    assert!(now["closed"].as_str().unwrap().contains("taken back"));
    let (code, _) = desk.decide(&[
        ("request", &id.to_string()),
        ("decision", "approve"),
        ("seen", &desk.subject()),
    ]);
    assert_eq!(code, 409);
    assert!(desk.rounds().is_empty());
}

#[test]
fn an_older_ag_gets_lists_with_no_question_it_cannot_read() {
    let desk = Desk::new("draft");
    let agent = desk.agent();
    let id = desk.asked(&agent, serde_json::json!({}));
    let list = |path: &str, user_agent: &str| {
        let mut response = http()
            .get(&format!("{}/api/v1{path}?state=all", desk.server.base))
            .header("Authorization", &agent)
            .header("User-Agent", user_agent)
            .call()
            .unwrap();
        let found: Vec<serde_json::Value> =
            serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap();
        found
            .iter()
            .map(|a| a["id"].as_i64().unwrap())
            .collect::<Vec<_>>()
    };
    for path in ["/approvals", "/p/demo/approvals"] {
        assert!(list(path, "ag/0.33.2").is_empty(), "{path}");
        assert_eq!(list(path, &ag_core::remote::user_agent()), [id], "{path}");
        assert_eq!(list(path, "curl/8.0"), [id], "{path}");
    }
}

#[test]
fn the_cli_asks_waits_and_shows_what_holds() {
    let desk = Desk::new("draft");
    let sb = &desk.sb;
    let work = sb.machine(&desk.server, "dev");
    let agent = |args: &[&str]| {
        sb.command(env!("CARGO_BIN_EXE_ag"), "dev", &work, args)
            .env("CLAUDECODE", "1")
            .env(
                "CLAUDE_CODE_SESSION_ID",
                "11111111-2222-4333-8444-555555555555",
            )
            .output()
            .unwrap()
    };
    let quiet = agent(&["review", "plan", "--project", "demo", "--timeout", "0"]);
    assert_ok(&quiet);
    assert!(
        stdout(&quiet).contains("no open request"),
        "{}",
        stdout(&quiet)
    );

    let asked = agent(&[
        "docs",
        "ask",
        "plan",
        "--project",
        "demo",
        "--file",
        "adr/001.md",
        "--as",
        "storage decision",
        "--why",
        "Step 2 builds on it.",
    ]);
    assert_ok(&asked);
    let said = stdout(&asked);
    assert!(
        said.contains("Do you approve this storage decision?"),
        "{said}"
    );
    let page = format!("{}/p/demo/docs/plan", desk.server.base);
    assert!(said.contains(&page), "{said}");
    let id = said
        .split_once("request ")
        .and_then(|(_, rest)| rest.split_once(':'))
        .unwrap()
        .0
        .to_string();

    let refused = sb.az("dev", &work, &["approvals", "approve", &id]);
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains(&page), "{}", stderr(&refused));

    let (code, _) = desk.decide(&[
        ("request", &id),
        ("decision", "approve"),
        ("seen", &desk.sha("adr/001.md")),
    ]);
    assert_eq!(code, 303);
    let round = stdout(&agent(&[
        "review",
        "plan",
        "--project",
        "demo",
        "--timeout",
        "0",
    ]));
    assert!(
        round.contains(&format!(
            "request {id}: approved: storage decision (adr/001.md)"
        )),
        "{round}"
    );
    let shown = stdout(&agent(&["approvals", "show", &id]));
    assert!(shown.contains("holds: yes"), "{shown}");
    std::fs::write(desk.file("adr/001.md"), "# Storage\n\nUse rows.\n").unwrap();
    let shown = stdout(&agent(&["approvals", "show", &id]));
    assert!(shown.contains("holds: no"), "{shown}");
    assert!(
        shown.contains("adr/001.md: approved, then edited"),
        "{shown}"
    );

    let next = stdout(&agent(&["docs", "ask", "plan", "--project", "demo"]));
    assert!(next.contains("Do you approve this plan?"), "{next}");
    let next = next
        .split_once("request ")
        .unwrap()
        .1
        .split_once(':')
        .unwrap()
        .0
        .to_string();
    let taken = agent(&["approvals", "withdraw", &next]);
    assert_ok(&taken);
    assert_eq!(desk.status(), "in_discussion");
}

#[test]
fn a_question_on_a_user_doc_is_for_the_person_whose_agent_asked() {
    let desk = Desk::new("draft");
    let user_doc = desk.server.data.join("user/docs/notes/index.md");
    write(
        &user_doc,
        "---\ntitle: Notes\ntype: note\nstatus: draft\n---\n\nText.\n",
    );
    let added = desk
        .sb
        .server_cmd(&desk.server.data, &["person", "add", "Bo"]);
    assert_ok(&added);
    let bo = stdout(&added).lines().nth(1).unwrap().to_string();

    let path = "/u/docs/notes/requests";
    let (code, said) = desk.call("POST", path, &desk.agent(), serde_json::json!({}));
    assert_eq!(code, 400, "a session with no project has no queue: {said}");
    let (code, body) = desk.call(
        "POST",
        "/sessions",
        &desk.server.bearer(),
        serde_json::json!({"agent": "claude", "machine": "dev", "project": "demo"}),
    );
    assert_eq!(code, 201, "{body}");
    let started: serde_json::Value = serde_json::from_str(&body).unwrap();
    let agent = format!("Bearer {}", started["token"].as_str().unwrap());
    let (code, said) = desk.call("POST", path, &agent, serde_json::json!({}));
    assert_eq!(code, 201, "{said}");
    let request: serde_json::Value = serde_json::from_str(&said).unwrap();
    let id = request["id"].to_string();
    assert_eq!(request["project"], "demo");

    let text = std::fs::read_to_string(&user_doc).unwrap();
    let decide = |token: &str| {
        http()
            .post(&format!("{}/u/docs/notes/decide", desk.server.base))
            .header("Origin", &desk.server.base)
            .header("Authorization", format!("Bearer {token}"))
            .send_form([
                ("request", id.as_str()),
                ("decision", "approve"),
                ("seen", &ag_core::docs::review_subject(&text)),
            ])
            .unwrap()
            .status()
            .as_u16()
    };
    assert_ne!(decide(&bo), 303, "the question is Ana's");
    assert_eq!(decide(&desk.server.token), 303);
}

#[test]
fn an_agent_over_mcp_asks_and_has_no_tool_that_answers() {
    let desk = Desk::new("draft");
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("{}/mcp?machine=dev", desk.server.base))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", desk.server.bearer());
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        http().run(request.body(body.to_string()).unwrap()).unwrap()
    };
    let opened = post(
        None,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "1"}}}),
    );
    let session = opened.headers()["mcp-session-id"]
        .to_str()
        .unwrap()
        .to_string();
    let call = |tool: &str, args: serde_json::Value| -> serde_json::Value {
        let body = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": tool, "arguments": args}});
        let text = post(Some(&session), body)
            .body_mut()
            .read_to_string()
            .unwrap();
        serde_json::from_str(&text).unwrap()
    };
    let asked = call(
        "request_doc_approval",
        serde_json::json!({"project": "demo", "doc": "plan", "paths": ["spec.md"]}),
    );
    let request = &asked["result"]["structuredContent"];
    assert_eq!(request["label"], "spec.md", "{asked}");
    let id = request["id"].as_i64().unwrap();

    let looked = call(
        "wait_for_review",
        serde_json::json!({"project": "demo", "doc": "plan", "wait": 0}),
    );
    let requests = &looked["result"]["structuredContent"]["requests"];
    assert_eq!(requests["all"][0]["id"], id, "{looked}");

    let forged = call(
        "request_approval",
        serde_json::json!({"project": "demo", "kind": "doc", "subject": "plan", "wait": 0}),
    );
    assert_eq!(forged["result"]["isError"], true, "{forged}");
    for tool in ["decide_doc_approval", "approve_doc", "answer_approval"] {
        let refused = call(tool, serde_json::json!({"project": "demo", "approval": id}));
        assert!(
            refused["result"]["structuredContent"].is_null(),
            "{refused}"
        );
    }
    let state = call(
        "set_doc_status",
        serde_json::json!({"project": "demo", "doc": "plan", "status": "approved"}),
    );
    assert_eq!(state["result"]["isError"], true, "{state}");
    assert!(desk.rounds().is_empty());
}

#[test]
fn a_status_that_an_agent_sets_to_awaiting_approval_asks_once() {
    let desk = Desk::new("draft");
    let agent = desk.agent();
    let waits = serde_json::json!({"status": "awaiting_approval"});
    let path = "/p/demo/docs/plan/state";
    let open = || {
        let all = desk.review(&agent)["requests"]["all"].clone();
        let all = all.as_array().unwrap().clone();
        all.into_iter()
            .filter(|r| r["state"] == "pending")
            .collect::<Vec<_>>()
    };
    // A person's own status line asks by itself: a row needs a session.
    assert_eq!(
        desk.call("PUT", path, &desk.server.bearer(), waits.clone())
            .0,
        200
    );
    assert!(open().is_empty());
    assert_eq!(desk.review(&agent)["requests"]["open"], true);

    for _ in 0..2 {
        assert_eq!(desk.call("PUT", path, &agent, waits.clone()).0, 200);
        let asked = open();
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert_eq!(asked[0]["label"], "plan");
        assert_eq!(asked[0]["files"][0]["path"], "index.md");
    }

    // A write of the text with that status is the same question.
    let id = open()[0]["id"].clone();
    let text = desk.text().replace("in files", "in rows");
    let write = |text: &str, auth: &str| {
        desk.call(
            "PUT",
            "/p/demo/docs/plan",
            auth,
            serde_json::json!({"text": text}),
        )
    };
    assert_eq!(write(&text, &agent).0, 200);
    assert_eq!((open().len(), &open()[0]["id"]), (1, &id));
    desk.asked(&agent, serde_json::json!({"files": ["spec.md"]}));

    // A doc that something replaced asks nothing more, whoever says so.
    let gone = text.replace("awaiting_approval", "superseded");
    assert_eq!(write(&gone, &desk.server.bearer()).0, 200);
    assert!(open().is_empty());
    let closed = desk.review(&agent)["requests"]["all"][1].clone();
    assert_eq!(closed["closed"], "the doc became superseded");

    // A new text that waits asks for itself.
    assert_eq!(write(&text, &agent).0, 200);
    assert_eq!(open().len(), 1);
}

#[test]
fn a_user_doc_waits_by_its_status_when_the_session_has_no_project() {
    let desk = Desk::new("draft");
    let user_doc = desk.server.data.join("user/docs/notes/index.md");
    write(
        &user_doc,
        "---\ntitle: Notes\nstatus: draft\n---\n\nText.\n",
    );
    let agent = desk.agent();
    let waits = serde_json::json!({"status": "awaiting_approval"});
    let (code, said) = desk.call("PUT", "/u/docs/notes/state", &agent, waits);
    assert_eq!(code, 200, "{said}");
    let (_, looked) = desk.call(
        "GET",
        "/u/docs/notes/review?wait=0",
        &agent,
        serde_json::Value::Null,
    );
    let looked: serde_json::Value = serde_json::from_str(&looked).unwrap();
    assert_eq!(looked["requests"]["open"], true, "{looked}");
    assert_eq!(looked["requests"]["all"], serde_json::json!([]));
}

const PLAN_PAGE: &str = "/p/demo/docs/plan";
const ADR_PAGE: &str = "/p/demo/docs/plan/preview/adr/001.md";

impl Desk {
    fn look(&self, auth: &str, path: &str) -> String {
        let mut response = http()
            .get(&format!("{}{path}", self.server.base))
            .header("Authorization", auth)
            .call()
            .unwrap();
        let page = response.body_mut().read_to_string().unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}: {page}");
        page
    }

    fn page(&self, path: &str) -> String {
        self.look(&self.server.bearer(), path)
    }
}

// The part of a page from the element with this id to the end mark.
fn part<'a>(page: &'a str, id: &str, end: &str) -> &'a str {
    let rest = page
        .split_once(&format!("id=\"{id}\""))
        .unwrap_or_else(|| panic!("no {id} in {page}"))
        .1;
    rest.split_once(end).map_or(rest, |(part, _)| part)
}

// The value of the first hidden field of this name in a part of a page.
fn field<'a>(html: &'a str, name: &str) -> &'a str {
    let rest = html
        .split_once(&format!("name=\"{name}\" value=\""))
        .unwrap_or_else(|| panic!("no field {name} in {html}"))
        .1;
    rest.split_once('"').unwrap().0
}

fn offers_no_yes(page: &str) {
    for sign in ["is-approve", "value=\"approve\"", ">Approve<"] {
        assert!(!page.contains(sign), "{sign} in {page}");
    }
}

#[test]
fn a_page_that_nobody_asks_about_offers_no_approve() {
    for status in ["draft", "in_discussion", "approved"] {
        let desk = Desk::new(status);
        offers_no_yes(&desk.page(PLAN_PAGE));
        offers_no_yes(&desk.page(ADR_PAGE));
        // Nor beside a comment that is not sent yet.
        let comment = [("quote", ""), ("body", "Name the owner.")];
        assert_eq!(desk.form(&desk.server.bearer(), "", &comment).0, 303);
        let page = desk.page(PLAN_PAGE);
        assert!(page.contains("Send to agents"), "{page}");
        offers_no_yes(&page);
    }
}

#[test]
fn a_waiting_doc_shows_its_card_and_its_approve_counts() {
    let desk = Desk::new("awaiting_approval");
    let page = desk.page(PLAN_PAGE);
    let card = part(&page, "a3t_request-text", "</article>");
    assert!(card.contains("Do you approve this plan?"), "{card}");
    for (id, end) in [
        ("a3t_hdr-decision", "id=\"a3t_doc-shell\""),
        ("a3t_mobile-bar", "</nav>"),
    ] {
        let bar = part(&page, id, end);
        assert!(bar.contains(">Approve plan</button>"), "{bar}");
        assert_eq!(field(bar, "seen"), desk.subject());
    }
    let (code, said) = desk.decide(&[
        ("request", field(card, "request")),
        ("seen", field(card, "seen")),
        ("decision", "approve"),
    ]);
    assert_eq!(code, 303, "{said}");
    assert_eq!(desk.status(), "approved");
    offers_no_yes(&desk.page(PLAN_PAGE));
}

#[test]
fn each_open_request_is_a_card_and_the_header_leads_to_it() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let adr = desk.asked(
        &agent,
        serde_json::json!({"files": ["adr/001.md"], "label": "storage decision", "why": "Step 2 builds on it."}),
    );
    // The doc's page does not show the text of the file, so its header goes
    // to the card, which has the link.
    let page = desk.page(PLAN_PAGE);
    let header = part(&page, "a3t_hdr-decision", "id=\"a3t_doc-shell\"");
    assert!(
        header.contains(&format!("href=\"#a3t_request-{adr}\"")),
        "{header}"
    );
    assert!(header.contains(">Approve storage decision</a>"), "{header}");

    let plan = desk.asked(&agent, serde_json::json!({}));
    std::fs::write(desk.file("adr/001.md"), "# Storage\n\nUse tables.\n").unwrap();
    let page = desk.page(PLAN_PAGE);
    let header = part(&page, "a3t_hdr-decision", "id=\"a3t_doc-shell\"");
    assert!(header.contains("Approvals 2"), "{header}");
    for id in [adr, plan] {
        let link = format!("href=\"#a3t_request-{id}\"");
        assert!(header.contains(&link), "{header}");
    }
    assert!(!header.contains("value=\"approve\""), "{header}");
    let bar = part(&page, "a3t_mobile-bar", "</nav>");
    assert!(bar.contains(">Approvals 2</a>"), "{bar}");

    let card = part(&page, &format!("a3t_request-{adr}"), "</article>");
    assert!(
        card.contains("Do you approve this storage decision?")
            && card.contains("Step 2 builds on it.")
            && card.contains(&format!("href=\"{ADR_PAGE}\""))
            && card.contains("Changed since the agent asked"),
        "{card}"
    );
    assert_eq!(field(card, "seen"), desk.sha("adr/001.md"));
    let card = part(&page, &format!("a3t_request-{plan}"), "</article>");
    assert!(
        card.contains("Do you approve this plan?") && !card.contains("Changed since"),
        "{card}"
    );
    assert!(!page.contains("a3t_request-text"), "asked once: {page}");
}

#[test]
fn the_page_of_a_file_shows_its_card_and_what_was_decided() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let adr = desk.asked(
        &agent,
        serde_json::json!({"files": ["adr/001.md"], "label": "storage decision"}),
    );
    let plan = desk.asked(&agent, serde_json::json!({}));
    let page = desk.page(ADR_PAGE);
    let shown = part(&page, "a3t_file-text", "</section>");
    assert!(shown.contains(">Use files.</p>"), "{shown}");
    let card = part(&page, &format!("a3t_request-{adr}"), "</article>");
    assert_eq!(field(card, "view"), "adr/001.md");
    assert!(
        !page.contains(&format!("id=\"a3t_request-{plan}\"")),
        "a card for text that is not here: {page}"
    );
    let header = part(&page, "a3t_hdr-decision", "id=\"a3t_doc-shell\"");
    assert!(
        header.contains(&format!("href=\"{PLAN_PAGE}#a3t_request-{plan}\"")),
        "{header}"
    );
    let form = [
        ("request", field(card, "request")),
        ("seen", field(card, "seen")),
        ("view", "adr/001.md"),
        ("decision", "approve"),
    ];
    assert_eq!(desk.decide(&form).0, 303);

    let file = |page: &str| part(page, "a3t_file-tree", "</nav>").to_string();
    let page = desk.page(ADR_PAGE);
    assert!(
        page.contains("value=\"withdraw\"") && file(&page).contains(">approved</span>"),
        "{page}"
    );
    std::fs::write(desk.file("adr/001.md"), "# Storage\n\nUse tables.\n").unwrap();
    let page = desk.page(PLAN_PAGE);
    assert!(
        file(&page).contains(">approved, then edited</span>"),
        "{page}"
    );
    let withdraw = [
        ("request", &*adr.to_string()),
        ("decision", "withdraw"),
        ("view", "adr/001.md"),
    ];
    assert_eq!(desk.decide(&withdraw).0, 303);
    assert!(!desk.page(ADR_PAGE).contains("value=\"withdraw\""));
}

#[test]
fn a_file_that_does_not_show_in_full_offers_no_approve() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let long: String = (0..600).map(|n| format!("line {n}\n")).collect();
    std::fs::write(desk.file("notes.txt"), &long).unwrap();
    std::fs::write(desk.file("long.md"), format!("# Long\n\n{long}")).unwrap();
    let notes = desk.asked(&agent, serde_json::json!({"files": ["notes.txt"]}));
    let id = notes.to_string();
    for path in [PLAN_PAGE, "/p/demo/docs/plan/preview/notes.txt"] {
        let page = desk.page(path);
        let card = part(&page, &format!("a3t_request-{id}"), "</article>");
        assert!(
            card.contains("does not show in full") && !card.contains("value=\"approve\""),
            "{card}"
        );
        assert!(card.contains("value=\"send_back\""), "{card}");
    }
    let sha = desk.sha("notes.txt");
    let yes = [("request", &*id), ("seen", &sha), ("decision", "approve")];
    let (code, said) = desk.decide(&yes);
    assert_eq!(code, 409, "{said}");
    assert!(desk.rounds().is_empty());

    // A markdown file is a doc: its page has all of it.
    let whole = desk.asked(&agent, serde_json::json!({"files": ["long.md"]}));
    let page = desk.page("/p/demo/docs/plan/preview/long.md");
    assert!(page.contains("line 599"), "{page}");
    let card = part(&page, &format!("a3t_request-{whole}"), "</article>");
    assert!(card.contains("value=\"approve\""), "{card}");

    // A file that is gone can only be sent back.
    std::fs::rename(desk.file("long.md"), desk.file("other.md")).unwrap();
    let page = desk.page(PLAN_PAGE);
    let card = part(&page, &format!("a3t_request-{whole}"), "</article>");
    assert!(
        card.contains("is not in this doc any more") && !card.contains("value=\"approve\""),
        "{card}"
    );
    let (code, said) = desk.decide(&[
        ("request", &whole.to_string()),
        ("seen", field(card, "seen")),
        ("decision", "send_back"),
        ("note", "Where is it?"),
    ]);
    assert_eq!(code, 303, "{said}");
}

#[test]
fn send_to_agents_decides_nothing() {
    let desk = Desk::new("awaiting_approval");
    for verdict in ["approve", "request_changes"] {
        let form = [("verdict", verdict), ("note", "Ship it")];
        let (code, said) = desk.form(&desk.server.bearer(), "send", &form);
        assert_eq!(code, 400, "{verdict}: {said}");
    }
    assert_eq!(desk.status(), "awaiting_approval");
    assert!(desk.rounds().is_empty());
    let form = [("note", "Mind the cost")];
    assert_eq!(desk.form(&desk.server.bearer(), "send", &form).0, 303);
    assert_eq!(desk.rounds()[0].verdict, "feedback");
    assert_eq!(desk.status(), "awaiting_approval");
}

#[test]
fn an_agent_reads_the_card_and_gets_no_button() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.asked(&agent, serde_json::json!({"files": ["adr/001.md"]}));
    for path in [PLAN_PAGE, ADR_PAGE] {
        let page = desk.look(&agent, path);
        let card = part(&page, &format!("a3t_request-{id}"), "</article>");
        assert!(card.contains("Do you approve this 001.md?"), "{card}");
        assert!(!page.contains("name=\"decision\""), "{page}");
        assert!(!page.contains("is-approve"), "{page}");
    }
}

#[test]
fn a_request_is_one_row_in_the_inbox_and_is_answered_on_the_doc() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let auth = desk.server.bearer();
    let start = |after: &str| -> serde_json::Value {
        let path = format!("/notify{after}");
        let (code, body) = desk.call("GET", &path, &auth, serde_json::Value::Null);
        assert_eq!(code, 200, "{body}");
        serde_json::from_str(&body).unwrap()
    };
    let cursor = start("")["cursor"].as_str().unwrap().to_string();
    let plan = desk.asked(&agent, serde_json::json!({}));
    let card = format!("{PLAN_PAGE}#a3t_request-{plan}");

    let inbox = desk.page("/");
    assert!(inbox.contains("<title>(1) Inbox"), "one row: {inbox}");
    assert!(
        inbox.contains("Approve this plan?") && inbox.contains("Search plan"),
        "{inbox}"
    );
    let asked = desk.page(&format!("/approvals/{plan}"));
    for page in [&desk.page(&format!("/?on=a{plan}")), &asked] {
        let pane = part(page, "ag_request", "</article>");
        assert!(pane.contains(&format!("href=\"{card}\"")), "{pane}");
        assert!(pane.contains("Search plan"), "{pane}");
        assert!(!pane.contains("<form"), "no answer here: {pane}");
    }
    let told = start(&format!("?after={cursor}"));
    assert_eq!(told["notices"][0]["path"], card, "{told}");

    let answer = |action: &str| {
        http()
            .post(&format!("{}/approvals/{plan}/{action}", desk.server.base))
            .header("Origin", &desk.server.base)
            .header("Authorization", &auth)
            .send_form([("seen", "pending")])
            .unwrap()
            .status()
            .as_u16()
    };
    for action in ["approve", "deny", "always"] {
        let code = answer(action);
        assert!((400..500).contains(&code), "{action}: {code}");
    }
    assert_eq!(desk.request(&agent, plan)["state"], "pending");

    // A question of the agent keeps a row of its own beside the approval.
    let question = [("quote", ""), ("body", "Which store?")];
    assert_eq!(desk.form(&agent, "", &question).0, 303);
    let inbox = desk.page("/");
    assert!(inbox.contains("<title>(2) Inbox"), "{inbox}");
    assert!(inbox.contains("data-reason=\"question\""), "{inbox}");
}

#[test]
fn a_page_names_the_linked_docs_that_wait_too() {
    let desk = Desk::new("in_discussion");
    write(
        &desk.server.data.join("projects/demo/docs/adr-001/index.md"),
        "---\ntitle: ADR 001\ntype: adr\nstatus: in_discussion\n---\n\nUse files.\n",
    );
    let agent = desk.agent();
    std::fs::write(
        desk.file("index.md"),
        format!("{}\nSee [the storage](../adr-001/index.md).\n", desk.text()),
    )
    .unwrap();
    assert!(!desk.page(PLAN_PAGE).contains("Also waits"));
    let (code, said) = desk.call(
        "POST",
        "/p/demo/docs/adr-001/requests",
        &agent,
        serde_json::json!({}),
    );
    assert_eq!(code, 201, "{said}");
    let page = desk.page(PLAN_PAGE);
    assert!(
        page.contains("Also waits: <a href=\"/p/demo/docs/adr-001#a3t_requests\">ADR 001</a>"),
        "{page}"
    );
    offers_no_yes(&page);
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_page_with_old_text_approves_nothing_and_keeps_a_half_written_note_in_a_browser() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let adr = desk.asked(
        &agent,
        serde_json::json!({"files": ["adr/001.md"], "label": "storage decision", "why": "Step 2 builds on it."}),
    );
    let plan = desk.asked(&agent, serde_json::json!({}));
    let id = ag_core::comments::new_id();
    let comment = [("id", &*id), ("body", "Name the folder.")];
    assert_eq!(desk.form(&desk.server.bearer(), "", &comment).0, 303);
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/doc-requests.cjs");
    let status = std::process::Command::new("node")
        .arg(script)
        .args([&desk.server.base, &desk.server.token])
        .arg(PLAN_PAGE)
        .arg(desk.file(""))
        .args([adr.to_string(), plan.to_string()])
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(desk.request(&agent, adr)["holds"], true);
}
