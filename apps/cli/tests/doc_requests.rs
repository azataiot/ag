// Approval requests on docs: an agent asks for one thing in a doc, and only
// a person answers, on the doc's page, for the bytes that the page showed.

mod common;

use common::*;
use std::path::PathBuf;

const PLAN: &str = "# Plan\n\nKeep the store in files.\n";

struct Desk {
    _sb: Sandbox,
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
        Desk { _sb: sb, server }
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
            .post(&format!("{}/p/demo/docs/plan/{action}", self.server.base))
            .header("Origin", &self.server.base)
            .header("Authorization", auth)
            .send_form(form.iter().copied())
            .unwrap();
        (
            response.status().as_u16(),
            response.body_mut().read_to_string().unwrap(),
        )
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
