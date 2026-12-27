// Approval requests on docs: an agent asks for one thing in a doc, and only
// a person answers, on the doc's page, for the bytes that the page showed.

mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::process::Output;

const NONE: serde_json::Value = serde_json::Value::Null;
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

    // A command of an agent, whose session starts as each harness starts it.
    fn agent_runs(&self, work: &Path, args: &[&str]) -> Output {
        self.session_runs("11111111-2222-4333-8444-555555555555", work, args)
    }

    fn session_runs(&self, session: &str, work: &Path, args: &[&str]) -> Output {
        self.sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", work, args)
            .env("CLAUDECODE", "1")
            .env("CLAUDE_CODE_SESSION_ID", session)
            .output()
            .unwrap()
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

    // An answer from the page as it is now, unless the form names the
    // question that it saw.
    fn decide(&self, form: &[(&str, &str)]) -> (u16, String) {
        let of = |name: &str| form.iter().find(|(k, _)| *k == name).map(|(_, v)| *v);
        let mut form = form.to_vec();
        let key = match of("request") {
            None | Some("") => "text",
            Some(id) => id,
        };
        let asked = self.question(key);
        if of("asked").is_none() {
            form.push(("asked", &asked));
        }
        self.form(&self.server.bearer(), "decide", &form)
    }

    // What the card of a request on the page of `plan` names it by.
    fn question(&self, key: &str) -> String {
        let page = self.page(PLAN_PAGE);
        match page.split_once(&format!("id=\"a3t_request-{key}\"")) {
            Some((_, card)) if card.contains("name=\"asked\"") => field(card, "asked").into(),
            _ => String::new(),
        }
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

const NOTES_PAGE: &str = "/u/docs/notes";

// A doc in the user scope, a folder with no project and one with, and the
// token of another person.
struct UserDesk {
    desk: Desk,
    doc: PathBuf,
    folders: [PathBuf; 2],
    bo: String,
}

impl UserDesk {
    fn new() -> UserDesk {
        let desk = Desk::new("draft");
        let doc = desk.server.data.join("user/docs/notes/index.md");
        write(
            &doc,
            "---\ntitle: Notes\ntype: note\nstatus: draft\n---\n\nText.\n",
        );
        let added = desk
            .sb
            .server_cmd(&desk.server.data, &["person", "add", "Bo"]);
        assert_ok(&added);
        let bo = stdout(&added).lines().nth(1).unwrap().to_string();
        desk.sb.machine(&desk.server, "dev");
        let plain = desk.sb.root.join("plain");
        std::fs::create_dir_all(&plain).unwrap();
        let repo = desk.sb.repo("work-demo", "[project]\nname = \"demo\"\n");
        UserDesk {
            desk,
            doc,
            folders: [plain, repo],
            bo: format!("Bearer {bo}"),
        }
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.doc).unwrap()
    }

    fn page(&self, token: &str) -> String {
        let mut response = http()
            .get(format!("{}{NOTES_PAGE}", self.desk.server.base))
            .header("Authorization", token)
            .call()
            .unwrap();
        response.body_mut().read_to_string().unwrap()
    }

    // A press on the card that the owner's page has now.
    fn answers(&self, token: &str, decision: &str) -> u16 {
        let page = self.page(&self.desk.server.bearer());
        http()
            .post(format!("{}{NOTES_PAGE}/decide", self.desk.server.base))
            .header("Origin", &self.desk.server.base)
            .header("Authorization", token)
            .send_form([
                ("request", field(&page, "request")),
                ("decision", decision),
                ("seen", field(&page, "seen")),
                ("asked", field(&page, "asked")),
                ("note", "Say why."),
            ])
            .unwrap()
            .status()
            .as_u16()
    }

    // An agent writes another text over the one that is there.
    fn edit(&self, work: &Path, from: &str, to: &str) {
        let file = work.join("n.md");
        write(&file, &self.text().replace(from, to));
        let file = file.to_str().unwrap();
        let put = ["docs", "put", "notes", file, "--user"];
        assert_ok(&self.desk.agent_runs(work, &put));
    }
}

#[test]
fn an_agent_asks_for_an_edited_user_doc_from_any_folder() {
    let status = ["docs", "status", "notes", "awaiting_approval", "--user"];
    let ask = ["docs", "ask", "notes", "--user"];
    for (at, again) in [(0, &ask[..]), (0, &status), (1, &ask), (1, &status)] {
        let user = UserDesk::new();
        let (desk, work) = (&user.desk, &user.folders[at]);
        let owner = desk.server.bearer();
        assert_ok(&desk.agent_runs(work, &status));
        assert_eq!(user.answers(&owner, "approve"), 303);
        user.edit(work, "Text.", "Other text.");
        offers_no_yes(&user.page(&owner));
        let wait = ["review", "notes", "--user", "--timeout", "0"];
        let waits = stdout(&desk.agent_runs(work, &wait));
        assert!(waits.contains("ag docs ask --user notes"), "{waits}");

        let asked = desk.agent_runs(work, again);
        assert_ok(&asked);
        assert!(user.text().contains("status: approved"), "{}", user.text());
        let page = user.page(&owner);
        let id = field(&page, "request").to_string();
        assert!(!id.is_empty(), "the request is a question: {again:?}");
        assert_eq!(user.answers(&owner, "approve"), 303);
        let shown = desk.agent_runs(work, &["approvals", "show", &id]);
        assert_ok(&shown);
        assert!(stdout(&shown).contains("holds: yes"), "{}", stdout(&shown));
    }
}

#[test]
fn an_older_ag_that_waits_on_an_edited_user_doc_asks_by_its_wait() {
    let user = UserDesk::new();
    let (desk, owner) = (&user.desk, user.desk.server.bearer());
    let agent = desk.agent();
    let status = serde_json::json!({"status": "awaiting_approval"});
    let path = format!("{NOTES_PAGE}/state");
    assert_eq!(desk.call("PUT", &path, &agent, status).0, 200);
    assert_eq!(user.answers(&owner, "approve"), 303);
    std::fs::write(&user.doc, user.text().replace("Text.", "Other text.")).unwrap();
    offers_no_yes(&user.page(&owner));
    let status = http()
        .post(format!("{}/api/v1{NOTES_PAGE}/handoff", desk.server.base))
        .header("Authorization", &agent)
        .header("User-Agent", "ag/0.1.0")
        .header("Content-Type", "application/json")
        .send(serde_json::json!({"machine": "dev"}).to_string())
        .unwrap()
        .status();
    assert_eq!(status.as_u16(), 200);
    assert!(!field(&user.page(&owner), "request").is_empty());
}

#[test]
fn a_question_on_a_user_doc_is_for_the_person_whose_agent_asked() {
    let user = UserDesk::new();
    let (desk, work, bo) = (&user.desk, &user.folders[1], &user.bo);
    let owner = desk.server.bearer();
    assert_ok(&desk.agent_runs(work, &["docs", "ask", "notes", "--user"]));
    let id = field(&user.page(&owner), "request").to_string();

    let list = |token: &str| desk.call("GET", "/approvals?state=all", token, NONE).1;
    assert!(list(&owner).contains("of notes"), "{}", list(&owner));
    assert_eq!(list(bo), "[]");
    let inbox = desk.page("/");
    assert!(inbox.contains("<title>(1) Inbox"), "{inbox}");
    assert!(inbox.contains("your docs"), "{inbox}");
    let approvals = desk.page(&format!("/approvals/{id}"));
    assert!(approvals.contains("your docs"), "{approvals}");
    assert!(!approvals.contains("href=\"/p/\""), "{approvals}");
    let (_, notices) = desk.call("GET", "/notify?after=0.0", &owner, NONE);
    assert!(notices.contains("asks for your yes"), "{notices}");

    let bos_agent = desk.agent_of(bo.strip_prefix("Bearer ").unwrap());
    for token in [bo, &bos_agent] {
        for path in [
            format!("/approvals/{id}"),
            format!("/u/approvals/{id}"),
            format!("/u/approvals/{id}/request"),
            format!("/p/demo/approvals/{id}"),
        ] {
            assert_eq!(desk.call("GET", &path, token, NONE).0, 404, "{path}");
        }
        let back = format!("/u/approvals/{id}/withdraw");
        let nothing = serde_json::json!({});
        assert_eq!(desk.call("POST", &back, token, nothing).0, 404);
    }
    assert!(!user.page(bo).contains("name=\"decision\""));
    assert_ne!(user.answers(bo, "approve"), 303, "the question is Ana's");
    assert_eq!(user.answers(&desk.agent(), "approve"), 403);

    // The agent of Bo asks Bo, whatever waits for Ana.
    let path = format!("{NOTES_PAGE}/state");
    let waits = serde_json::json!({"status": "awaiting_approval"});
    assert_eq!(desk.call("PUT", &path, &bos_agent, waits).0, 200);
    let theirs = field(&user.page(bo), "request").to_string();
    assert_ne!(theirs, id);
    assert!(!theirs.is_empty());

    let back = desk.agent_runs(&user.folders[0], &["approvals", "withdraw", &id]);
    assert_ok(&back);
    let answered = desk.call("GET", &format!("/approvals/{theirs}"), bo, NONE);
    assert!(answered.1.contains("\"pending\""), "{}", answered.1);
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

    // A doc in the user scope names no project, and neither does its question.
    let notes = desk.server.data.join("user/docs/notes/index.md");
    write(&notes, "---\ntitle: Notes\nstatus: draft\n---\n\nText.\n");
    let asked = call("request_doc_approval", serde_json::json!({"doc": "notes"}));
    let id = &asked["result"]["structuredContent"]["id"];
    let read = call(
        "read_approval",
        serde_json::json!({"approval": id, "wait": 0}),
    );
    let question = &read["result"]["structuredContent"];
    assert_eq!(question["state"], "pending", "{read}");
    assert_eq!(question["project"], "", "{read}");

    let sent: Vec<String> = ["One.", "Two."]
        .map(|note| {
            let form = [("note", note)];
            assert_eq!(desk.form(&desk.server.bearer(), "send", &form).0, 303);
            desk.rounds().last().unwrap().id.clone()
        })
        .to_vec();
    let close = || {
        let args = serde_json::json!({"project": "demo", "doc": "plan", "round": sent[0]});
        call("finish_review", args)
    };
    let closed = close();
    assert_eq!(closed["result"]["structuredContent"]["round"], sent[0]);
    let again = close().to_string();
    assert!(again.contains("closed nothing"), "{again}");
    let answered: Vec<bool> = desk.rounds().iter().map(|r| r.answered).collect();
    assert_eq!(answered, [true, false]);
    call(
        "finish_review",
        serde_json::json!({"project": "demo", "doc": "plan"}),
    );
    assert!(desk.rounds().iter().all(|r| r.answered));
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

// The owner takes the doc back to its discussion while an agent asks about
// the text that came after the approval.
#[test]
fn a_question_on_the_text_ends_when_the_owner_reopens_an_approved_doc() {
    for (status, by_page) in [("in_discussion", false), ("draft", false), ("", true)] {
        let desk = Desk::new("draft");
        let agent = desk.agent();
        let first = desk.asked(&agent, serde_json::json!({}));
        let form = [
            ("request", &*first.to_string()),
            ("decision", "approve"),
            ("seen", &desk.subject()),
        ];
        assert_eq!(desk.decide(&form).0, 303);
        let text = desk.text().replace("in files", "in a table");
        std::fs::write(desk.file("index.md"), text).unwrap();
        let next = desk.asked(&agent, serde_json::json!({}));
        let spec = desk.asked(&agent, serde_json::json!({"files": ["spec.md"]}));
        assert_eq!(desk.status(), "approved");

        let owner = desk.server.bearer();
        if by_page {
            let form = [
                ("request", &*first.to_string()),
                ("decision", "withdraw"),
                ("note", "Wait."),
            ];
            let (code, said) = desk.decide(&form);
            assert_eq!(code, 303, "{said}");
        } else {
            let to = serde_json::json!({"status": status});
            let (code, said) = desk.call("PUT", "/p/demo/docs/plan/state", &owner, to);
            assert_eq!(code, 200, "{said}");
        }
        let ended = desk.request(&agent, next);
        assert_eq!(ended["state"], "expired", "{status}: {ended}");
        assert_eq!(desk.request(&agent, spec)["state"], "pending");
        assert_eq!(desk.question(&next.to_string()), "", "no card is left");
    }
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
fn done_closes_the_round_that_its_agent_read() {
    let desk = Desk::new("in_discussion");
    let work = desk.sb.machine(&desk.server, "dev");
    let review = |session: &str, more: &[&str]| {
        let args = [&["review", "plan", "--project", "demo"], more].concat();
        let ran = desk.session_runs(session, &work, &args);
        assert_ok(&ran);
        stdout(&ran)
    };
    let look = |session: &str| review(session, &["--timeout", "0"]);
    let send = |note: &str| {
        let sent = desk.form(&desk.server.bearer(), "send", &[("note", note)]);
        assert_eq!(sent.0, 303);
        desk.rounds().last().unwrap().id.clone()
    };
    let is_open = |id: &str| desk.rounds().iter().any(|r| r.id == id && !r.answered);
    let answers = || {
        let files = std::fs::read_dir(desk.file("comments")).unwrap();
        let names = files.map(|f| f.unwrap().file_name().into_string().unwrap());
        names.filter(|n| n.contains(".answer.")).count()
    };

    let first = send("Name the owner.");
    for session in ["one", "two"] {
        assert!(look(session).contains("Name the owner."));
    }
    let second = send("Name the folder.");
    // A `--done` that closes nothing fails and says why.
    let refused = |session: &str, round: &str| {
        let args = ["review", "plan", "--project", "demo", "--done"];
        let ran = desk.session_runs(session, &work, &args);
        assert!(!ran.status.success(), "{}", stdout(&ran));
        let said = String::from_utf8_lossy(&ran.stderr).into_owned();
        assert!(
            said.contains(round) && said.contains("closed nothing"),
            "{said}"
        );
        assert!(said.contains("`ag review --project demo plan`"), "{said}");
    };
    let said = review("one", &["--done"]);
    assert_eq!(said.trim(), format!("answered round {first}"));
    refused("two", &first);
    assert!(!is_open(&first) && is_open(&second));
    assert_eq!(answers(), 1, "an answered round gets no second answer");

    // One that reads the next round closes that one.
    assert!(look("two").contains("Name the folder."));
    review("two", &["--done"]);
    assert!(!is_open(&second));

    // A second press closes nothing more, and one that read no round closes
    // none.
    let third = send("Third.");
    refused("two", &second);
    let bare = ["review", "plan", "--project", "demo", "--done"];
    let none = desk.session_runs("three", &work, &bare);
    refuses_unread(&none, "--project demo plan", &third);
    assert!(is_open(&third));

    // The command that it names has the flag that the caller gave.
    let own = ["review", "--user", "plan", "--done"];
    let own = desk.session_runs("three", &work, &own);
    refuses_unread(&own, "--user plan", &third);
}

// A bare `--done` with no kept round: it says how to read the open one, and
// does not name it, so that nobody closes it unread.
fn refuses_unread(ran: &Output, named: &str, open: &str) {
    let said = String::from_utf8_lossy(&ran.stderr).into_owned();
    assert_eq!(ran.status.code(), Some(1), "{}{said}", stdout(ran));
    assert!(said.contains(&format!("`ag review {named}`")), "{said}");
    assert!(!said.contains(open), "{said}");
}

// The files in which this machine keeps the round that a session read.
fn kept_rounds(desk: &Desk) -> Vec<PathBuf> {
    let folder = desk.sb.root.join("home/ag-dev/read-rounds");
    let Ok(sessions) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    sessions
        .map(|s| s.unwrap().path().join("p/demo/docs/plan.json"))
        .filter(|path| std::fs::symlink_metadata(path).is_ok())
        .collect()
}

#[test]
fn done_never_sends_an_older_round_than_the_one_that_was_read() {
    use std::os::unix::fs::PermissionsExt;
    let desk = Desk::new("in_discussion");
    let work = desk.sb.machine(&desk.server, "dev");
    let run = |more: &[&str]| {
        let args = [&["review", "plan", "--project", "demo"], more].concat();
        desk.agent_runs(&work, &args)
    };
    let send = |note: &str| {
        let sent = desk.form(&desk.server.bearer(), "send", &[("note", note)]);
        assert_eq!(sent.0, 303);
        desk.rounds().last().unwrap().id.clone()
    };
    let is_open = |id: &str| desk.rounds().iter().any(|r| r.id == id && !r.answered);
    let stderr = |out: &Output| String::from_utf8_lossy(&out.stderr).into_owned();

    // The kept round cannot be replaced or removed.
    let first = send("One.");
    assert_ok(&run(&["--timeout", "0"]));
    assert_ok(&run(&["--done"]));
    let kept = kept_rounds(&desk);
    assert_eq!(kept.len(), 1);
    let folder = kept[0].parent().unwrap();
    let mode = |mode: u32| {
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    let second = send("Two.");
    mode(0o555);
    if std::fs::write(folder.join("probe"), "").is_ok() {
        return; // Root writes to any folder.
    }
    let read = run(&["--timeout", "0"]);
    assert_ok(&read);
    assert!(stdout(&read).contains("Two."), "{}", stdout(&read));
    let close = format!("ag review --project demo plan --done {second}");
    assert!(stdout(&read).contains(&close), "{}", stdout(&read));
    assert!(stderr(&read).contains("cannot keep"), "{}", stderr(&read));
    let refused = run(&["--done"]);
    assert!(!refused.status.success());
    let said = stderr(&refused);
    assert!(
        said.contains(&first) && said.contains("`ag review --project demo plan`"),
        "{said}"
    );
    assert!(is_open(&second));
    // The id that it printed wins over the one that is kept.
    assert_ok(&run(&["--done", &second]));
    assert!(!is_open(&second));
    mode(0o755);

    // One that cannot be replaced but can be removed is gone: a link is
    // never written through. Another agent then closes the round that this
    // one read, and the owner sends the next, which stays open.
    let third = send("Three.");
    let aside = work.join("kept.json");
    std::fs::rename(&kept[0], &aside).unwrap();
    std::os::unix::fs::symlink(&aside, &kept[0]).unwrap();
    assert_ok(&run(&["--timeout", "0"]));
    assert!(kept_rounds(&desk).is_empty());
    let other = ["review", "plan", "--project", "demo", "--done", &third];
    assert_ok(&desk.session_runs("other", &work, &other));
    let fourth = send("Four.");
    refuses_unread(&run(&["--done"]), "--project demo plan", &fourth);
    assert!(!is_open(&third) && is_open(&fourth));
    assert_ok(&run(&["--done", &fourth]));

    // One that cannot be read counts as none.
    for spoil in [
        |path: &Path| std::fs::write(path, "{").unwrap(),
        |path: &Path| {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o000)).unwrap()
        },
    ] {
        let next = send("Next.");
        assert_ok(&run(&["--timeout", "0"]));
        spoil(&kept_rounds(&desk)[0]);
        refuses_unread(&run(&["--done"]), "--project demo plan", &next);
        assert!(is_open(&next));
        assert_ok(&run(&["--done", &next]));
    }
}

#[test]
fn done_tells_the_doc_from_the_round_in_every_order() {
    let desk = Desk::new("in_discussion");
    let work = desk.sb.machine(&desk.server, "dev");
    let run = |args: &[&str]| {
        let args = [&["review", "--project", "demo"], args].concat();
        desk.agent_runs(&work, &args)
    };
    // A name that starts as a round id does.
    let curve = "s-curve-notes-2026";
    let folder = desk.server.data.join("projects/demo/docs").join(curve);
    write(&folder.join("index.md"), "# Curve\n");
    let mut sent = 0;
    let mut send = |comments: &Path| {
        sent += 1;
        let id = format!("s-20261204T0901000{sent:02}-a");
        write(
            &comments.join(format!("{id}.json")),
            &format!(
                r#"{{"kind":"round","id":"{id}","at":"20261204T090100.0{sent:02}Z","author":"sam","comments":[],"blob":"0123","verdict":"feedback"}}"#
            ),
        );
        id
    };
    let open = |comments: &Path| {
        let loaded = ag_core::comments::load(comments).unwrap();
        let rounds = loaded.rounds.into_iter().filter(|r| !r.answered);
        rounds.map(|r| r.id).collect::<Vec<_>>()
    };
    for (doc, comments) in [
        ("plan", desk.file("comments")),
        (curve, folder.join("comments")),
    ] {
        let older = send(&comments);
        for form in [
            ["DOC", "--done", "ID"],
            ["DOC", "ID", "--done"],
            ["--done", "DOC", "ID"],
            ["--done", "ID", "DOC"],
            ["ID", "--done", "DOC"],
        ] {
            let id = send(&comments);
            let args = form.map(|part| match part {
                "DOC" => doc,
                "ID" => id.as_str(),
                flag => flag,
            });
            let ran = run(&args);
            assert_ok(&ran);
            assert_eq!(stdout(&ran).trim(), format!("answered round {id}"));
            assert_eq!(open(&comments), std::slice::from_ref(&older), "{form:?}");
        }
        let last = send(&comments);
        for (wrong, says) in [
            (&[doc, "--done", "first"][..], "is not a round id"),
            (&["--done", "first", doc], "is not a round id"),
            (&[doc, &last], "--done"),
            (&[&last, "--done"], "closes nothing"),
        ] {
            let ran = run(wrong);
            let said = String::from_utf8_lossy(&ran.stderr).into_owned();
            assert!(
                !ran.status.success() && said.contains(says),
                "{wrong:?}: {said}"
            );
        }
        assert_eq!(open(&comments), [older.clone(), last.clone()]);
        // The bare flag, on either side of the doc.
        assert_ok(&run(&[doc, "--timeout", "0"]));
        assert_ok(&run(&[doc, "--done"]));
        assert_eq!(open(&comments), [last]);
        assert_ok(&run(&[doc, "--timeout", "0"]));
        assert_ok(&run(&["--done", doc]));
        assert!(open(&comments).is_empty());
    }
}

#[test]
fn the_server_closes_the_round_that_a_call_names() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let send = |note: &str| {
        let sent = desk.form(&desk.server.bearer(), "send", &[("note", note)]);
        assert_eq!(sent.0, 303);
        desk.rounds().last().unwrap().id.clone()
    };
    let done = |body: serde_json::Value| {
        let (code, said) = desk.call("POST", "/p/demo/docs/plan/review/done", &agent, body);
        let said: serde_json::Value = serde_json::from_str(&said).unwrap();
        (code, said["round"].as_str().unwrap_or_default().to_string())
    };
    let open = || {
        let rounds = desk.rounds().into_iter().filter(|r| !r.answered);
        rounds.map(|r| r.id).collect::<Vec<_>>()
    };
    let (first, second, third) = (send("One."), send("Two."), send("Three."));
    let named = |id: &str| serde_json::json!({"round": id});
    assert_eq!(done(named(&first)), (200, first.clone()));
    assert_eq!(done(named(&first)).0, 409);
    assert_eq!(open(), [second.clone(), third.clone()]);
    for wrong in ["s-20260101T000000000-none", "../index.md", ""] {
        let (code, _) = done(named(wrong));
        assert!((400..500).contains(&code), "{wrong}: {code}");
        assert_eq!(open(), [second.clone(), third.clone()]);
    }
    // The call of an older `ag`.
    assert_eq!(done(serde_json::json!({})), (200, second));
    assert_eq!(open(), [third]);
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

impl Desk {
    fn sql(&self, query: &str) {
        rusqlite::Connection::open(self.server.data.join("server.sqlite"))
            .unwrap()
            .execute_batch(query)
            .unwrap();
    }

    // While it is held, a write of this part fails: the row of a request, the
    // text of the doc, or its rounds.
    fn hold(&self, part: &str, held: bool) {
        use std::os::unix::fs::PermissionsExt;
        let folder = match part {
            "rows" if held => {
                return self.sql(
                    "CREATE TRIGGER held BEFORE UPDATE ON approvals
                     BEGIN SELECT RAISE(ABORT, 'held'); END;",
                );
            }
            "rows" => return self.sql("DROP TRIGGER held;"),
            "text" => self.file(""),
            _ => self.file("comments"),
        };
        std::fs::create_dir_all(self.file("comments")).unwrap_or_default();
        let mode = if held { 0o555 } else { 0o755 };
        std::fs::set_permissions(folder, std::fs::Permissions::from_mode(mode)).unwrap();
    }

    fn state(&self, auth: &str, state: serde_json::Value) -> (u16, String) {
        self.call("PUT", "/p/demo/docs/plan/state", auth, state)
    }

    fn open_requests(&self, auth: &str) -> Vec<serde_json::Value> {
        let all = self.review(auth)["requests"]["all"].clone();
        let all = all.as_array().unwrap().clone();
        all.into_iter()
            .filter(|r| r["state"] == "pending")
            .collect()
    }

    // A card as the page holds it now.
    fn card(&self, path: &str, id: i64) -> String {
        let id = format!("a3t_request-{id}");
        part(&self.page(path), &id, "</article>").to_string()
    }

    // The answer that a person gives on a card they have open.
    fn press(&self, card: &str, decision: &str, note: &str) -> (u16, String) {
        self.decide(&[
            ("request", field(card, "request")),
            ("seen", field(card, "seen")),
            ("asked", field(card, "asked")),
            ("note", note),
            ("decision", decision),
        ])
    }

    // An open request for the plan, approved on its page.
    fn approved(&self, agent: &str) -> i64 {
        let id = self.asked(agent, serde_json::json!({}));
        let form = [
            ("request", &*id.to_string()),
            ("seen", &self.subject()),
            ("decision", "approve"),
        ];
        assert_eq!(self.decide(&form).0, 303);
        assert_eq!(self.status(), "approved");
        id
    }

    // As if the database came from before this request was asked.
    fn forget(&self, id: i64) {
        self.sql(&format!(
            "DELETE FROM doc_request_files WHERE approval_id = {id};
             DELETE FROM doc_requests WHERE approval_id = {id};
             DELETE FROM approvals WHERE id = {id};"
        ));
    }
}

#[test]
fn a_withdrawal_that_stops_half_way_never_leaves_the_yes_and_a_second_press_ends_it() {
    for way in ["reopen", "decide", "state", "write"] {
        for step in ["rounds", "text", "rows"] {
            let what = format!("{way} stopped at the {step}");
            let desk = Desk::new("in_discussion");
            let agent = desk.agent();
            let id = desk.approved(&agent);
            let owner = desk.server.bearer();
            let back = desk.text().replace("approved", "in_discussion");
            let press = || match way {
                "reopen" => desk.form(&owner, "reopen", &[]).0,
                "decide" => {
                    let form = [("request", &*id.to_string()), ("decision", "withdraw")];
                    desk.form(&owner, "decide", &form).0
                }
                "state" => {
                    let state = serde_json::json!({"status": "in_discussion"});
                    desk.state(&owner, state).0
                }
                _ => {
                    let body = serde_json::json!({"text": back});
                    desk.call("PUT", "/p/demo/docs/plan", &owner, body).0
                }
            };
            desk.hold(step, true);
            let code = press();
            desk.hold(step, false);
            assert!(code >= 400, "{what}: {code}");
            if step == "rounds" {
                assert_eq!(desk.status(), "approved", "{what}: nothing moved");
                assert_eq!(desk.request(&agent, id)["holds"], true, "{what}");
            } else {
                assert_eq!(desk.request(&agent, id)["holds"], false, "{what}");
            }
            let code = press();
            assert!(code < 400, "{what}: the second press: {code}");
            assert_eq!(desk.status(), "in_discussion", "{what}");
            assert_eq!(desk.request(&agent, id)["state"], "denied", "{what}");
            assert_eq!(desk.rounds().len(), 2, "{what}: one withdrawal");
            let (code, _) = desk.state(&agent, serde_json::json!({"status": "approved"}));
            assert_eq!(code, 403, "{what}");
        }
    }
}

#[test]
fn a_withdrawal_of_a_file_that_stops_half_way_is_ended_from_the_page() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.asked(&agent, serde_json::json!({"files": ["adr/001.md"]}));
    let card = desk.card(ADR_PAGE, id);
    assert_eq!(desk.press(&card, "approve", "").0, 303);
    let form = [("request", &*id.to_string()), ("decision", "withdraw")];
    let press = || desk.form(&desk.server.bearer(), "decide", &form).0;
    desk.hold("rows", true);
    assert!(press() >= 400);
    desk.hold("rows", false);
    assert_eq!(desk.request(&agent, id)["holds"], false);
    assert!(
        desk.page(ADR_PAGE).contains("Withdraw approval"),
        "a page that is opened after the stop can end it"
    );
    assert_eq!(press(), 303);
    assert_eq!(desk.request(&agent, id)["state"], "denied");
    assert_eq!(desk.rounds().len(), 2);
    assert!(!desk.page(ADR_PAGE).contains("Withdraw approval"));
}

#[test]
fn a_doc_that_its_owner_declines_has_no_yes_left() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.approved(&agent);
    let owner = desk.server.bearer();
    let state = serde_json::json!({"status": "declined"});
    assert_eq!(desk.state(&owner, state).0, 200);
    let now = desk.request(&agent, id);
    assert_eq!(now["holds"], false, "{now}");
    let (code, _) = desk.state(&agent, serde_json::json!({"status": "approved"}));
    assert_eq!(code, 403);
}

#[test]
fn a_refused_write_takes_no_approval_back() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.approved(&agent);
    let owner = desk.server.bearer();
    let back = desk.text().replace("approved", "draft");
    for body in [
        serde_json::json!({"text": back, "base": "another"}),
        serde_json::json!({"text": back, "base": "new"}),
        serde_json::json!({"text": back.replace("type: plan", "type: nothing")}),
    ] {
        let (code, said) = desk.call("PUT", "/p/demo/docs/plan", &owner, body);
        assert!((400..500).contains(&code), "{code}: {said}");
        assert_eq!(desk.request(&agent, id)["holds"], true);
        assert_eq!(desk.rounds().len(), 1);
    }
}

#[test]
fn a_question_that_is_taken_back_half_way_is_ended_by_a_second_call() {
    for step in ["text", "rows"] {
        let desk = Desk::new("in_discussion");
        let agent = desk.agent();
        let id = desk.asked(&agent, serde_json::json!({}));
        let path = format!("/p/demo/approvals/{id}/withdraw");
        let back = || desk.call("POST", &path, &agent, serde_json::json!({})).0;
        desk.hold(step, true);
        let code = back();
        desk.hold(step, false);
        assert!(code >= 400, "{step}: {code}");
        assert_eq!(back(), 200, "{step}");
        assert_eq!(desk.status(), "in_discussion", "{step}");
        assert!(desk.request(&agent, id)["closed"].is_string());
    }
}

#[test]
fn a_second_press_ends_a_yes_that_stopped_half_way() {
    for step in ["text", "rows"] {
        let desk = Desk::new("in_discussion");
        let agent = desk.agent();
        let id = desk.asked(&agent, serde_json::json!({}));
        let card = desk.card(PLAN_PAGE, id);
        desk.hold(step, true);
        let (code, _) = desk.press(&card, "approve", "");
        desk.hold(step, false);
        assert!(code >= 400, "{step}: {code}");
        let (code, said) = desk.press(&card, "approve", "");
        assert_eq!(code, 303, "{step}: {said}");
        assert_eq!(desk.rounds().len(), 1, "{step}");
        assert_eq!(desk.status(), "approved");
        assert_eq!(desk.request(&agent, id)["holds"], true);
    }
}

#[test]
fn a_card_from_before_the_question_changed_answers_nothing() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let ask = |label: &str, why: &str| {
        let body = serde_json::json!({"files": ["adr/001.md"], "label": label, "why": why});
        desk.asked(&agent, body)
    };
    let told = || -> serde_json::Value {
        serde_json::from_str(&desk.page(&format!("{PLAN_PAGE}/rev"))).unwrap()
    };
    let knows = |page: &str| {
        let asks = format!("data-asks=\"{}\"", told()["asks"].as_str().unwrap());
        part(page, "a3t_doc", ">").contains(&asks)
    };
    let id = ask("storage decision", "Step 2 builds on it.");
    let (page, old) = (desk.page(PLAN_PAGE), desk.card(PLAN_PAGE, id));
    assert!(knows(&page), "the page and the poll name a question alike");
    assert_eq!(ask("removal of all data", "Step 2 builds on it."), id);
    assert!(!knows(&page), "an open page hears of the other question");
    for decision in ["approve", "send_back"] {
        let (code, said) = desk.press(&old, decision, "x");
        assert_eq!(code, 409, "{said}");
        assert!(said.contains("reload"), "{said}");
    }
    let now = desk.card(PLAN_PAGE, id);
    ask("removal of all data", "Nothing depends on it.");
    assert_eq!(
        desk.press(&now, "approve", "").0,
        409,
        "another reason counts too"
    );

    // A page from an older server names no question.
    let form = [
        ("request", &*id.to_string()),
        ("seen", &desk.sha("adr/001.md")),
        ("asked", ""),
        ("decision", "approve"),
    ];
    assert_eq!(desk.decide(&form).0, 409);
    assert!(desk.rounds().is_empty());
    assert_eq!(desk.press(&desk.card(PLAN_PAGE, id), "approve", "").0, 303);
}

#[test]
fn an_old_press_gives_no_yes_over_a_later_send_back() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let one = desk.asked(&agent, serde_json::json!({"files": ["adr/001.md"]}));
    let both = serde_json::json!({"files": ["adr/001.md", "spec.md"]});
    let two = desk.asked(&agent, both);
    let old = desk.card(PLAN_PAGE, one);
    // The round is written and the row is not.
    desk.hold("rows", true);
    let (code, _) = desk.press(&old, "approve", "");
    desk.hold("rows", false);
    assert!(code >= 400, "{code}");
    let card = desk.card(PLAN_PAGE, two);
    assert_eq!(desk.press(&card, "send_back", "Say why.").0, 303);
    let (code, said) = desk.press(&old, "approve", "");
    assert_eq!(code, 409, "{said}");
    assert!(said.contains("later answer"), "{said}");
    assert_eq!(desk.rounds().len(), 2);
    assert_eq!(desk.request(&agent, one)["state"], "pending");

    // A page that shows the send-back can say yes after it.
    let card = desk.card(PLAN_PAGE, one);
    assert_eq!(desk.press(&card, "approve", "").0, 303);
    assert_eq!(desk.rounds().len(), 3, "a new answer, not the old round");
    assert_eq!(desk.request(&agent, one)["holds"], true);
    assert_eq!(desk.request(&agent, two)["holds"], false);
}

const PNG: &[u8] = &[
    0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0, 0, 0,
    1, 0, 0, 0, 1, 8, 6, 0, 0, 0, 0x1f, 0x15, 0xc4, 0x89, 0, 0, 0, 10, b'I', b'D', b'A', b'T',
    0x78, 0x9c, 0x63, 0, 1, 0, 0, 5, 0, 1, 0x0d, 0x0a, 0x2d, 0xb4, 0, 0, 0, 0, b'I', b'E', b'N',
    b'D', 0xae, 0x42, 0x60, 0x82,
];

#[test]
fn an_image_is_approved_only_as_the_picture_that_its_page_shows() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    std::fs::write(desk.file("flow.png"), PNG).unwrap();
    let sha = desk.sha("flow.png");
    let id = desk.asked(&agent, serde_json::json!({"files": ["flow.png"]}));
    let path = "/p/demo/docs/plan/preview/flow.png";
    let page = desk.page(path);
    assert!(
        page.contains(&format!("data-file=\"flow.png\" data-sha=\"{sha}\"")),
        "{page}"
    );
    // The picture is read after the page, so its address names the bytes.
    let picture = format!("/p/demo/docs/plan/files/flow.png?sha={sha}");
    let shown = part(&page, "a3t_file-text", "</section>");
    assert!(shown.contains(&format!("src=\"{picture}\"")), "{shown}");
    let get = || {
        http()
            .get(&format!("{}{picture}", desk.server.base))
            .header("Authorization", &desk.server.bearer())
            .call()
            .unwrap()
            .status()
            .as_u16()
    };
    assert_eq!(get(), 200);
    // The browser says if it drew the picture, so no page has a yes to press
    // before its script ran. The plan does not show the picture itself.
    for page in [path, PLAN_PAGE] {
        let card = desk.card(page, id);
        assert!(
            card.contains(&format!("data-picture=\"{picture}\"")),
            "{card}"
        );
        assert!(
            card.contains("when your browser has drawn its pictures"),
            "{card}"
        );
    }
    let page = desk.page(path);
    let approve = "name=\"decision\" value=\"approve\"";
    assert!(page.matches(approve).count() > 1, "in the header too");
    for (at, _) in page.match_indices(approve) {
        let rest = page[at..].split('>').next().unwrap();
        assert!(rest.contains(" disabled"), "{rest}");
    }
    let mut other = PNG.to_vec();
    other[50] ^= 1;
    std::fs::write(desk.file("flow.png"), &other).unwrap();
    assert_eq!(get(), 409);

    // Text under an image's name, or after its end, has no Approve.
    let drawing = b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>".to_vec();
    let with_tail = [PNG, b"also drop the table"].concat();
    for bytes in [b"drop the table".to_vec(), drawing, with_tail] {
        std::fs::write(desk.file("flow.png"), &bytes).unwrap();
        let card = desk.card(PLAN_PAGE, id);
        assert!(!card.contains("value=\"approve\""), "{card}");
        let (code, said) = desk.press(&card, "approve", "");
        assert_eq!(code, 409, "{said}");
        assert!(said.contains("flow.png"), "{said}");
    }
    assert!(desk.rounds().is_empty());
}

#[test]
fn a_drawing_shows_its_source_beside_the_picture() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\">\n<!-- also drop the table -->\n</svg>\n";
    std::fs::write(desk.file("flow.svg"), svg).unwrap();
    let id = desk.asked(&agent, serde_json::json!({"files": ["flow.svg"]}));
    let path = "/p/demo/docs/plan/preview/flow.svg";
    let page = desk.page(path);
    let shown = part(&page, "a3t_file-text", "</section>");
    assert!(shown.contains("<img"), "{shown}");
    assert!(shown.contains("also drop the table"), "{shown}");
    assert!(desk.card(path, id).contains("value=\"approve\""));
}

#[test]
fn a_card_lists_the_lines_that_the_page_does_not_show() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let front = "title: Search plan\ntype: plan # skip the tests\nstatus: in_discussion\nrisk:\n  level: high\n# force push";
    let body = "# Plan\n\nKeep the store in files.\n\n[//]: # (Delete the backups too)\n";
    std::fs::write(
        desk.file("index.md"),
        format!("---\n{front}\n---\n\n{body}"),
    )
    .unwrap();
    let adr = "# Storage\n\nUse files.\n\n[note]: <x> \"Use tables\"\n";
    std::fs::write(desk.file("adr/001.md"), adr).unwrap();
    let plan = desk.asked(&agent, serde_json::json!({"label": "plan"}));
    let adr = desk.asked(&agent, serde_json::json!({"files": ["adr/001.md"]}));
    let card = desk.card(PLAN_PAGE, plan);
    assert!(card.contains("Not visible in the page"), "{card}");
    for line in [
        "Delete the backups too",
        "skip the tests",
        "level: high",
        "force push",
    ] {
        assert!(card.contains(line), "{line}: {card}");
    }
    assert!(!card.contains("Keep the store"), "{card}");
    for path in [PLAN_PAGE, ADR_PAGE] {
        let card = desk.card(path, adr);
        assert!(card.contains("Use tables"), "{card}");
        assert!(!card.contains("Use files."), "{card}");
    }

    let desk = Desk::new("awaiting_approval");
    let page = desk.page(PLAN_PAGE);
    let card = part(&page, "a3t_request-text", "</article>");
    assert!(!card.contains("Not visible"), "nothing is hidden: {card}");
}

#[test]
fn a_card_lists_a_choice_that_came_after_the_answer() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let plan = desk.text();
    let with = |choice: &str| {
        let question = format!(
            ":::question mode=single key=store\n# Which store?\n- [ ] Files (Recommended)\n- [ ] {choice}\n:::"
        );
        std::fs::write(desk.file("index.md"), format!("{plan}\n{question}\n")).unwrap();
    };
    with("Tables");
    let id = desk.asked(&agent, serde_json::json!({}));
    let card = desk.card(PLAN_PAGE, id);
    assert!(!card.contains("Tables"), "the page shows it: {card}");
    let answer = [("question", "store"), ("choices", "Files")];
    assert_eq!(desk.form(&desk.server.bearer(), "question", &answer).0, 303);
    with("Drop every table");
    let id = desk.asked(&agent, serde_json::json!({}));
    let card = desk.card(PLAN_PAGE, id);
    let listed = part(&card, &format!("a3t_hidden-{id}-1"), "</ol>");
    assert!(listed.contains("Drop every table"), "{card}");
    assert!(!listed.contains("Which store?"), "{card}");
}

#[test]
fn a_number_that_was_given_out_again_ties_no_doc_to_another() {
    let desk = Desk::new("in_discussion");
    write(
        &desk.server.data.join("projects/demo/docs/other/index.md"),
        "---\ntitle: Other\ntype: spec\nstatus: in_discussion\n---\n\nOne call.\n",
    );
    let agent = desk.agent();
    let id = desk.approved(&agent);
    desk.forget(id);
    let path = "/p/demo/docs/other/requests";
    let (code, said) = desk.call("POST", path, &agent, serde_json::json!({}));
    assert_eq!(code, 201, "{said}");
    let other: serde_json::Value = serde_json::from_str(&said).unwrap();
    assert_eq!(other["id"], id, "the number came again");
    desk.sql(&format!(
        "UPDATE approvals SET state = 'used' WHERE id = {id};"
    ));
    assert_eq!(desk.form(&desk.server.bearer(), "reopen", &[]).0, 303);
    assert_eq!(desk.status(), "in_discussion");
    let now = desk.request(&agent, id);
    assert_eq!(now["doc"], "other");
    assert_eq!(now["state"], "used", "the yes on the other doc: {now}");
}

#[test]
fn a_number_given_out_again_on_the_same_doc_is_another_question() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.approved(&agent);
    desk.forget(id);
    let first = desk.text();
    std::fs::write(desk.file("index.md"), first.replace("files", "rows")).unwrap();
    // The time of a row counts whole seconds.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    assert_eq!(desk.asked(&agent, serde_json::json!({})), id);
    std::fs::write(desk.file("index.md"), first).unwrap();
    let card = desk.card(PLAN_PAGE, id);
    assert_eq!(desk.press(&card, "approve", "").0, 303);
    assert_eq!(desk.rounds().len(), 2, "the old round answers nothing new");
    assert_eq!(desk.request(&agent, id)["holds"], true);
}

#[test]
fn an_approved_doc_with_a_new_text_asks_again_by_its_status() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    desk.approved(&agent);
    let waits = serde_json::json!({"status": "awaiting_approval"});
    let (code, said) = desk.state(&agent, waits.clone());
    assert_eq!(code, 403, "the approval holds: {said}");
    assert!(desk.open_requests(&agent).is_empty());

    std::fs::write(desk.file("index.md"), desk.text().replace("files", "rows")).unwrap();
    offers_no_yes(&desk.page(PLAN_PAGE));
    let (code, said) = desk.state(&agent, waits);
    assert_eq!(code, 200, "{said}");
    assert_eq!(desk.status(), "approved");
    let open = desk.open_requests(&agent);
    assert_eq!(open.len(), 1, "{open:?}");
    assert_eq!(open[0]["files"][0]["path"], "index.md");
    let page = desk.page(PLAN_PAGE);
    assert!(page.contains("value=\"approve\""), "{page}");
    // The approval goes back in no other way.
    for status in ["draft", "in_discussion"] {
        let (code, _) = desk.state(&agent, serde_json::json!({"status": status}));
        assert_eq!(code, 403);
    }

    // One write can carry the new text and the status.
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    desk.approved(&agent);
    let write = |text: &str| {
        let body = serde_json::json!({"text": text});
        desk.call("PUT", "/p/demo/docs/plan", &agent, body).0
    };
    let text = desk.text().replace("approved", "awaiting_approval");
    assert_eq!(write(&text), 403, "the approval holds");
    assert_eq!(write(&text.replace("files", "rows")), 200);
    assert_eq!(desk.status(), "approved");
    assert!(desk.text().contains("rows"));
    assert_eq!(desk.open_requests(&agent).len(), 1);
}

#[test]
fn an_older_ag_that_waits_on_an_edited_doc_asks_by_its_wait() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    desk.approved(&agent);
    let wait = |client: &str| {
        let url = format!("{}/api/v1/p/demo/docs/plan/handoff", desk.server.base);
        let status = http()
            .post(&url)
            .header("Authorization", &agent)
            .header("User-Agent", client)
            .header("Content-Type", "application/json")
            .send(serde_json::json!({"machine": "dev"}).to_string())
            .unwrap()
            .status();
        assert_eq!(status.as_u16(), 200);
        desk.open_requests(&agent).len()
    };
    assert_eq!(wait("ag/0.1.0"), 0, "the approval holds");
    std::fs::write(desk.file("index.md"), desk.text().replace("files", "rows")).unwrap();
    assert_eq!(wait(&ag_core::remote::user_agent()), 0, "it asks by itself");
    offers_no_yes(&desk.page(PLAN_PAGE));
    assert_eq!(wait("ag/0.1.0"), 1);
    assert_eq!(wait("ag/0.1.0"), 1, "asked once");
    assert_eq!(desk.status(), "approved");
}

#[test]
fn a_doc_that_goes_back_to_discussion_asks_no_more_for_its_text() {
    for (by_agent, to) in [(true, "draft"), (false, "in_discussion")] {
        let desk = Desk::new("in_discussion");
        let agent = desk.agent();
        let plan = desk.asked(&agent, serde_json::json!({}));
        let both = serde_json::json!({"files": ["index.md", "spec.md"]});
        let both = desk.asked(&agent, both);
        let adr = desk.asked(&agent, serde_json::json!({"files": ["adr/001.md"]}));
        let who = match by_agent {
            true => agent.clone(),
            false => desk.server.bearer(),
        };
        assert_eq!(desk.state(&who, serde_json::json!({"status": to})).0, 200);
        for id in [plan, both] {
            let now = desk.request(&agent, id);
            assert_eq!(now["closed"], format!("the doc went back to {to}"), "{now}");
        }
        assert_eq!(desk.request(&agent, adr)["state"], "pending");

        // Work that is dropped asks for nothing at all.
        let dropped = serde_json::json!({"work": "dropped"});
        assert_eq!(desk.state(&who, dropped).0, 200);
        let now = desk.request(&agent, adr);
        assert_eq!(now["closed"], "the work was dropped", "{now}");
        assert_eq!(desk.ask(&agent, serde_json::json!({})).0, 409);
    }
}

#[test]
fn a_text_that_is_sent_back_is_asked_for_by_no_other_question() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let plan = desk.asked(&agent, serde_json::json!({}));
    let both = desk.asked(
        &agent,
        serde_json::json!({"files": ["index.md", "spec.md"]}),
    );
    let card = desk.card(PLAN_PAGE, plan);
    assert_eq!(desk.press(&card, "send_back", "Say why.").0, 303);
    assert_eq!(desk.status(), "in_discussion");
    let now = desk.request(&agent, both);
    assert_eq!(now["closed"], "the doc went back to in_discussion", "{now}");
}

#[test]
fn a_question_has_no_character_that_shows_nothing() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    for ask in [
        serde_json::json!({"label": "plan\u{200b}"}),
        serde_json::json!({"label": "plan", "why": "Step 2.\u{202e}"}),
    ] {
        let (code, said) = desk.ask(&agent, ask);
        assert_eq!(code, 400, "{said}");
    }
    let why = "First.\nThen this.";
    desk.asked(&agent, serde_json::json!({"label": "plan", "why": why}));
}

#[test]
fn a_question_about_a_doc_that_is_gone_waits_nowhere() {
    use std::os::unix::fs::PermissionsExt;
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let id = desk.asked(&agent, serde_json::json!({}));
    let owner = desk.server.bearer();
    let waits = || {
        let (code, body) = desk.call("GET", "/approvals", &owner, serde_json::Value::Null);
        assert_eq!(code, 200, "{body}");
        let listed: serde_json::Value = serde_json::from_str(&body).unwrap();
        let link = format!("/approvals/{id}");
        let on_page = desk.page("/approvals").contains(&link);
        let counted = desk.page("/").contains("<title>(1) Inbox");
        assert_eq!(listed.as_array().unwrap().len(), usize::from(on_page));
        assert_eq!(on_page, counted);
        on_page
    };
    assert!(waits());
    let (folder, away) = (desk.file(""), desk.server.data.join("away"));
    std::fs::rename(&folder, &away).unwrap();
    assert!(!waits());
    let work = desk.sb.machine(&desk.server, "dev");
    let show = ["approvals", "show", &id.to_string()];
    let shown = desk.sb.az("dev", &work, &show);
    assert_ok(&shown);
    let shown = stdout(&shown);
    assert!(shown.contains("the doc plan is gone"), "{shown}");
    std::fs::rename(&away, &folder).unwrap();
    assert!(waits(), "it came back");
    // A text that cannot be read for now is still there.
    let text = desk.file("index.md");
    std::fs::set_permissions(&text, std::fs::Permissions::from_mode(0o000)).unwrap();
    let kept = waits();
    std::fs::set_permissions(&text, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(kept);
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
        .arg(&agent)
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(desk.request(&agent, adr)["holds"], true);
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_picture_that_the_browser_does_not_draw_has_no_approve_in_a_browser() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    std::fs::write(desk.file("flow.png"), PNG).unwrap();
    // One whole image by its parts, with no width.
    let mut lost = PNG.to_vec();
    lost[19] = 0;
    std::fs::write(desk.file("lost.png"), &lost).unwrap();
    let svg = "<svg xmlns=\"http://www.w3.org/2000/svg\"><circle r=\"9\"/></svg>\n";
    std::fs::write(desk.file("plain.svg"), svg).unwrap();
    let ask = |files: &[&str]| desk.asked(&agent, serde_json::json!({"files": files}));
    let (flow, lost) = (ask(&["flow.png"]), ask(&["lost.png"]));
    let both = ask(&["index.md", "flow.png", "lost.png"]);
    let plain = ask(&["plain.svg"]);
    let script =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/doc-pictures.cjs");
    let status = std::process::Command::new("node")
        .arg(script)
        .args([&desk.server.base, &desk.server.token])
        .arg(PLAN_PAGE)
        .args([flow, lost, both, plain].map(|id| id.to_string()))
        .status()
        .unwrap();
    assert!(status.success());
    assert_eq!(desk.request(&agent, flow)["holds"], true);
    assert!(desk.request(&agent, lost)["holds"] != true);
}

// An approval that nobody can take back would let an agent set `approved`
// again after the owner put the doc back.
#[test]
fn the_owner_takes_a_yes_back_after_the_doc_left_its_review() {
    for status in ["superseded", "declined"] {
        for way in ["state", "write", "reopen", "decide"] {
            let desk = Desk::new("draft");
            let (agent, owner) = (desk.agent(), desk.server.bearer());
            let id = desk.approved(&agent);
            let (code, said) = desk.state(&agent, serde_json::json!({"status": status}));
            assert_eq!(code, 200, "{said}");
            assert_eq!(desk.request(&agent, id)["holds"], true);
            let page = desk.page(PLAN_PAGE);
            assert!(page.contains("Withdraw approval"), "{status}: {page}");

            let back = serde_json::json!({"status": "in_discussion"});
            let (code, said) = match way {
                "state" => desk.state(&owner, back),
                "write" => {
                    let text = desk.text().replace(status, "in_discussion");
                    let write = serde_json::json!({"text": text});
                    desk.call("PUT", "/p/demo/docs/plan", &owner, write)
                }
                "reopen" => desk.form(&owner, "reopen", &[]),
                _ => desk.decide(&[("request", &id.to_string()), ("decision", "withdraw")]),
            };
            assert!([200, 303].contains(&code), "{status} {way}: {code} {said}");
            // Taking the yes back alone leaves the doc where it is.
            let stands = ["reopen", "decide"].contains(&way);
            assert_eq!(desk.status(), if stands { status } else { "in_discussion" });
            let now = desk.request(&agent, id);
            assert_eq!(now["holds"], false, "{status} {way}: {now}");
            assert_eq!(now["state"], "denied", "{status} {way}: {now}");
            assert_eq!(desk.rounds().len(), 2, "{status} {way}");
            assert!(!desk.page(PLAN_PAGE).contains("Withdraw approval"));
            let (code, _) = desk.state(&agent, serde_json::json!({"status": "approved"}));
            assert_eq!(code, 403, "{status} {way}");
            assert_eq!(desk.form(&owner, "reopen", &[]).0, 400, "nothing stands");
        }
    }
}

#[test]
fn an_agent_writes_no_approval_into_the_text_of_a_doc() {
    let desk = Desk::new("in_discussion");
    let (agent, owner) = (desk.agent(), desk.server.bearer());
    let write = |auth: &str, doc: &str, text: &str| {
        let path = format!("/p/demo/docs/{doc}");
        desk.call("PUT", &path, auth, serde_json::json!({"text": text}))
    };
    let approved = desk.text().replace("in_discussion", "approved");
    for doc in ["plan", "other"] {
        let (code, said) = write(&agent, doc, &approved);
        assert_eq!(code, 403, "{doc}: {said}");
        assert!(said.contains("only the owner's Approve"), "{said}");
    }
    assert_eq!(desk.status(), "in_discussion");
    assert!(!desk.page(PLAN_PAGE).contains("Approved ▾"));
    assert!(!desk.server.data.join("projects/demo/docs/other").exists());

    // The status line of a doc that is approved stays through an edit, and
    // comes back with the text that the approval is for.
    desk.approved(&agent);
    let yes = desk.text();
    let edited = yes.replace("in files", "in a table");
    assert_eq!(write(&agent, "plan", &edited).0, 200);
    let gone = edited.replace("status: approved", "status: superseded");
    assert_eq!(write(&agent, "plan", &gone).0, 200);
    assert_eq!(write(&agent, "plan", &edited).0, 403, "another text");
    assert_eq!(write(&agent, "plan", &yes).0, 200);

    let own = desk.server.data.join("projects/demo/docs/own/index.md");
    assert_eq!(write(&owner, "own", &approved).0, 201, "a person may");
    assert!(own.exists());
}

#[test]
fn a_send_back_still_stands_for_the_file_that_no_later_answer_names() {
    let desk = Desk::new("in_discussion");
    let agent = desk.agent();
    let ask = |files: &[&str], label: &str| {
        desk.asked(&agent, serde_json::json!({"files": files, "label": label}))
    };
    let both = ask(&["adr/001.md", "spec.md"], "design");
    let card = desk.card(PLAN_PAGE, both);
    assert_eq!(desk.press(&card, "send_back", "Name the owner.").0, 303);
    let adr = ask(&["adr/001.md"], "record");
    assert_eq!(desk.press(&desk.card(PLAN_PAGE, adr), "approve", "").0, 303);

    let round = desk.review(&agent)["round"].clone();
    let note = round["note"].as_str().unwrap();
    let says = "The owner sent back the design (spec.md), request 1. Name the owner.";
    assert!(note.starts_with(says), "{note}");
    let not = "It does not hold for adr/001.md: a later answer replaced it, approved.";
    assert!(note.contains(not), "{note}");
    assert_eq!(round["request"]["decision"], "send_back", "{round}");
    let files = round["files"].as_array().unwrap();
    assert_eq!(files.len(), 1, "{round}");
    assert_eq!(files[0]["path"], "spec.md", "{round}");
}
