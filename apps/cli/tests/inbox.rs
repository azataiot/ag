// The Inbox: docs that wait for a person, approvals they may decide and
// mail that needs them, in one list that says when a part of it could not
// be read.
mod common;

use common::{Sandbox, ServerData, TestServer, assert_ok, stdout, write};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

const DAY: u64 = 24 * 3600;

// Sends a request to the API as the holder of a token.
fn call(server: &TestServer, method: &str, path: &str, token: &str, body: Value) -> (u16, Value) {
    let request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{}/api/v1{path}", server.base))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .unwrap();
    let mut response = http().run(request).unwrap();
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap();
    (
        status,
        serde_json::from_str(&text).unwrap_or(Value::String(text)),
    )
}

fn ok(server: &TestServer, method: &str, path: &str, token: &str, body: Value) -> Value {
    let (status, value) = call(server, method, path, token, body);
    assert!(
        (200..300).contains(&status),
        "{method} {path}: {status} {value}"
    );
    value
}

fn http() -> ureq::Agent {
    static AGENT: std::sync::OnceLock<ureq::Agent> = std::sync::OnceLock::new();
    AGENT
        .get_or_init(|| {
            ureq::Agent::config_builder()
                .http_status_as_error(false)
                .max_redirects(0)
                .build()
                .new_agent()
        })
        .clone()
}

// A page as the holder of a token reads it.
fn page_as(server: &TestServer, path: &str, token: &str) -> (u16, String) {
    let mut got = http()
        .get(&format!("{}{path}", server.base))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap();
    let status = got.status().as_u16();
    (status, got.body_mut().read_to_string().unwrap())
}

fn person(sb: &Sandbox, data: &ServerData, name: &str) -> String {
    let added = sb.server_cmd(&data.data, &["person", "add", name]);
    assert_ok(&added);
    stdout(&added).lines().nth(1).unwrap().to_string()
}

fn session(server: &TestServer, token: &str, agent: &str) -> String {
    let started = ok(
        server,
        "POST",
        "/sessions",
        token,
        json!({"agent": agent, "machine": "dev"}),
    );
    started["token"].as_str().unwrap().to_string()
}

fn doc(data: &Path, project: &str, name: &str, status: &str, body: &str) {
    write(
        &data.join(format!("projects/{project}/docs/{name}/index.md")),
        &format!("---\ntitle: {name} title\ntype: plan\nstatus: {status}\n---\n\n{body}\n"),
    );
}

// Dates a doc that the server's history does not hold yet, so its time is
// its file's.
fn age(data: &Path, project: &str, name: &str, seconds: u64) {
    let at = SystemTime::now() - Duration::from_secs(seconds);
    std::fs::File::options()
        .write(true)
        .open(data.join(format!("projects/{project}/docs/{name}/index.md")))
        .unwrap()
        .set_modified(at)
        .unwrap();
}

// An agent's comment on a doc, which its owner has not answered.
fn agent_comment(data: &Path, project: &str, name: &str) {
    write(
        &data.join(format!(
            "projects/{project}/docs/{name}/comments/c-20261204T090000000-a.json"
        )),
        r#"{"kind":"comment","id":"c-20261204T090000000-a","at":"20261204T090000.000Z","author":"agent@alpha","quote":"Text","body":"Is this right?"}"#,
    );
}

// Runs one mode of the browser test of live pages.
fn in_browser(store: &Store, agent: &str, mode: &str) {
    let status = std::process::Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/inbox-live.cjs"))
        .args([&store.server.base, &store.ana, agent, mode])
        .status()
        .unwrap();
    assert!(status.success(), "{mode}");
}

// Takes a table away under a running server, as a broken database does.
fn lose(database: &Path, table: &str) {
    rusqlite::Connection::open(database)
        .unwrap()
        .execute_batch(&format!("ALTER TABLE {table} RENAME TO lost_{table}"))
        .unwrap();
}

// The part of the start page that says what waits.
fn needs(html: &str) -> &str {
    let from = html.find(r#"aria-labelledby="needs""#).expect(html);
    let part = &html[from..];
    &part[..part.find("</section>").unwrap()]
}

// The rows that wait, in the page's order, each with its links and text.
fn rows(html: &str) -> Vec<&str> {
    needs(html).split("<li").skip(1).collect()
}

fn row<'a>(html: &'a str, holds: &str) -> &'a str {
    let found: Vec<&str> = rows(html)
        .into_iter()
        .filter(|r| r.contains(holds))
        .collect();
    assert_eq!(found.len(), 1, "one row with {holds:?} in {}", needs(html));
    found[0]
}

// The Inbox count that the sidebar's markup holds, or none when it hides.
fn side_count(html: &str) -> Option<&str> {
    count_of(html, "inbox")
}

fn count_of<'a>(html: &'a str, item: &str) -> Option<&'a str> {
    let from = html.find(&format!(r#"data-count="{item}""#)).expect(html);
    let tag = &html[from..];
    let (attributes, rest) = tag.split_once('>').unwrap();
    (!attributes.contains("hidden")).then(|| &rest[..rest.find('<').unwrap()])
}

const CLEAR: &str = "Nothing waits for you";

// A store with one project, Ana and Sam, a room, and the server on it.
struct Store {
    sb: Sandbox,
    server: TestServer,
    ana: String,
    sam: String,
}

impl Store {
    fn new(seed: impl FnOnce(&Path)) -> Store {
        let sb = Sandbox::new();
        let data = sb.server_data();
        let sam = person(&sb, &data, "Sam");
        std::fs::create_dir_all(data.data.join("projects/demo/docs")).unwrap();
        // The server's start commits what is there, which dates it now.
        let server = data.start(&sb);
        seed(&data.data);
        assert_ok(&sb.server_cmd(&data.data, &["reindex"]));
        let ana = server.token.clone();
        ok(
            &server,
            "POST",
            "/p/demo/rooms",
            &sam,
            json!({"name": "fix", "purpose": "Fix login"}),
        );
        Store {
            sb,
            server,
            ana,
            sam,
        }
    }

    fn reindex(&self) {
        assert_ok(&self.sb.server_cmd(&self.server.data, &["reindex"]));
    }

    // What the page and `/nav` say when a source could not be read whole.
    fn partial(&self, token: &str) -> (String, bool) {
        let (status, html) = page_as(&self.server, "/", token);
        assert_eq!(status, 200, "{html}");
        let count = side_count(&html).unwrap_or("0");
        let partial = count.ends_with(['!', '+']);
        assert_eq!(
            self.nav(token)["inbox_partial"],
            partial,
            "{}",
            needs(&html)
        );
        assert_eq!(html.contains("could not be read"), partial, "{html}");
        assert!(!(partial && html.contains(CLEAR)), "{}", needs(&html));
        (html, partial)
    }

    fn close_to_ana(&self, project: &str) {
        let args = ["access", "grant", "Ana", project];
        assert_ok(&self.sb.server_cmd(&self.server.data, &args));
    }

    // Sam writes to Ana.
    fn mail(&self, body: &str) -> i64 {
        self.send(json!({"room": "fix", "to": ["Ana"], "body": body}))
    }

    fn send(&self, body: Value) -> i64 {
        ok(&self.server, "POST", "/p/demo/mail", &self.sam, body)["id"]
            .as_i64()
            .unwrap()
    }

    fn read(&self, id: i64) {
        let path = format!("/p/demo/mail/{id}/read");
        ok(&self.server, "POST", &path, &self.ana, json!({}));
    }

    fn unread(&self) -> usize {
        let path = "/p/demo/mail?unread=true";
        ok(&self.server, "GET", path, &self.ana, json!({}))
            .as_array()
            .unwrap()
            .len()
    }

    fn ask(&self, agent: &str, body: Value) -> i64 {
        ok(&self.server, "POST", "/p/demo/approvals", agent, body)["id"]
            .as_i64()
            .unwrap()
    }

    fn page(&self, path: &str) -> String {
        let (status, html) = page_as(&self.server, path, &self.ana);
        assert_eq!(status, 200, "{path}: {html}");
        html
    }

    // The start page, once its count is the one the sidebar and `/nav` say.
    fn inbox(&self) -> String {
        self.inbox_of(&self.ana)
    }

    fn inbox_of(&self, token: &str) -> String {
        let (status, html) = page_as(&self.server, "/", token);
        assert_eq!(status, 200, "{html}");
        let shown = rows(&html).len();
        assert_eq!(
            side_count(&html).unwrap_or("0"),
            shown.to_string(),
            "{}",
            needs(&html)
        );
        assert_eq!(self.nav(token)["inbox"], shown, "{}", needs(&html));
        assert_eq!(html.contains(CLEAR), shown == 0, "{}", needs(&html));
        html
    }

    fn nav(&self, token: &str) -> Value {
        self.side(token)["counts"].clone()
    }

    fn side(&self, token: &str) -> Value {
        let (status, text) = page_as(&self.server, "/nav", token);
        assert_eq!(status, 200, "{text}");
        serde_json::from_str::<Value>(&text).unwrap()
    }

    fn form(&self, path: &str, fields: &[(&str, &str)]) -> u16 {
        self.sent(path, fields).0
    }

    // What a form of the page answers, with the page that it shows.
    fn sent(&self, path: &str, fields: &[(&str, &str)]) -> (u16, String) {
        let mut got = http()
            .post(&format!("{}{path}", self.server.base))
            .header("Authorization", &format!("Bearer {}", self.ana))
            .header("Origin", &self.server.base)
            .send_form(fields.iter().copied())
            .unwrap();
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap())
    }
}

const QUESTION: &str =
    ":::question mode=single key=paint\nWhich paint?\n- [ ] White (Recommended)\n- [ ] Grey\n:::";

#[test]
fn an_approval_and_mail_wait_in_a_store_with_no_docs() {
    let store = Store::new(|data| std::fs::remove_dir_all(data.join("projects/demo")).unwrap());
    let html = store.inbox();
    assert!(html.contains(CLEAR), "{html}");
    let docs = store.page("/search");
    assert!(docs.contains("No docs yet"), "{docs}");
    let agent = session(&store.server, &store.ana, "claude");
    let id = store.ask(
        &agent,
        json!({"kind": "step", "subject": "deploy the site"}),
    );
    let mail = store.mail("The build is green");
    let html = store.inbox();
    assert_eq!(rows(&html).len(), 2, "{html}");
    let open = store.page(&format!("/p/demo/mail?m={mail}"));
    assert!(open.contains(&format!(r#"id="m{mail}""#)), "{open}");
    let row = row(&html, "deploy the site");
    assert!(row.contains(&format!(r#"href="/?on=a{id}""#)), "{row}");
    assert!(row.contains(" left</span>"), "{row}");
    let approvals = store.page("/approvals");
    assert!(approvals.contains(&format!(r#"id="a{id}""#)), "{approvals}");
}

#[test]
fn a_question_in_mail_waits_until_it_is_answered_and_its_row_says_how_many() {
    let store = Store::new(|_| ());
    let second = QUESTION.replace("paint", "floor");
    let id = store.mail(&format!("Two choices\n\n{QUESTION}\n\n{second}"));
    store.read(id);
    let html = store.inbox();
    let asked = row(&html, "Two choices");
    assert!(asked.contains("2 questions"), "{asked}");
    assert!(
        asked.contains(&format!(r##"data-page="/p/demo/mail?m={id}#m{id}""##)),
        "{asked}"
    );

    // Another message in the same conversation adds to its one row.
    let reply = ok(
        &store.server,
        "POST",
        &format!("/p/demo/mail/{id}/reply"),
        &store.sam,
        json!({"to": ["Ana"], "body": format!("One more\n\n{QUESTION}")}),
    )["id"]
        .as_i64()
        .unwrap();
    store.read(reply);
    let html = store.inbox();
    assert!(row(&html, "Two choices").contains("3 questions"), "{html}");

    let answered = [("q-paint", "White"), ("q-floor", "Grey")];
    let status = store.form(&format!("/p/demo/mail/{id}/answer"), &answered);
    assert_eq!(status, 303);
    let html = store.inbox();
    let left = row(&html, "Two choices");
    assert!(left.contains(r#"data-reason="question""#), "{left}");
    assert!(left.contains(&format!("#m{reply}")), "{left}");
    let status = store.form(
        &format!("/p/demo/mail/{reply}/answer"),
        &[("q-paint", "Grey")],
    );
    assert_eq!(status, 303);
    store.inbox();
    assert!(rows(&store.inbox()).is_empty());
}

// The questions of one doc count once, however many messages of the
// conversation link it.
#[test]
fn a_doc_linked_twice_in_a_conversation_asks_its_questions_once() {
    let store = Store::new(|data| doc(data, "demo", "asks", "approved", QUESTION));
    let id = store.mail("Answer in /p/demo/docs/asks");
    ok(
        &store.server,
        "POST",
        &format!("/p/demo/mail/{id}/reply"),
        &store.sam,
        json!({"to": ["Ana"], "body": "A reminder: /p/demo/docs/asks"}),
    );
    let two = format!("{QUESTION}\n\n{}", QUESTION.replace("paint", "floor"));
    doc(&store.server.data, "demo", "pair", "approved", &two);
    store.reindex();
    store.mail("Both in /p/demo/docs/pair");
    let html = store.inbox();
    let asked = row(&html, "Answer in");
    assert!(asked.contains(r#"data-reason="question""#), "{asked}");
    assert!(!asked.contains(" questions"), "{asked}");
    // A row does say its count when a doc asks more than one.
    let both = row(&html, "Both in");
    assert!(both.contains("2 questions"), "{both}");
}

// A yes rests on who asks and on the exact words. So a requester is never
// shortened where another one looks the same, and on the page that decides
// not at all. The subject stands as the server holds it.
#[test]
fn requesters_of_one_agent_name_are_told_apart_and_a_subject_stands_as_it_was_sent() {
    let store = Store::new(|_| ());
    let of_ana = session(&store.server, &store.ana, "claude");
    let command = "git  push origin Fix/Login";
    store.ask(
        &of_ana,
        json!({"kind": "step", "subject": format!("{command}\necho done")}),
    );
    let ana = "claude, started by Ana, on dev";
    let approvals = store.page("/approvals");
    assert!(approvals.contains(&format!(">{ana}</span>")), "{approvals}");
    let titled = |html: &str| {
        assert!(html.contains(">Script, 2 lines</span>"), "{html}");
        assert!(html.contains(&format!(">{command}</span>")), "{html}");
    };
    titled(&approvals);
    let whole = format!("<code>{command}\necho done</code>");
    assert!(approvals.contains(&whole), "{approvals}");
    let html = store.inbox();
    let alone = row(&html, command);
    titled(alone);
    assert!(alone.contains(">asked by claude</span>"), "{alone}");

    let started = ok(
        &store.server,
        "POST",
        "/sessions",
        &store.sam,
        json!({"agent": "claude", "machine": "lab"}),
    );
    let of_sam = started["token"].as_str().unwrap();
    store.ask(
        of_sam,
        json!({"kind": "step", "subject": "deploy the site\n\n"}),
    );
    let sam = "claude, started by Sam, on lab";
    let (html, approvals, sessions) = (
        store.inbox(),
        store.page("/approvals"),
        store.page("/work/sessions"),
    );
    assert!(!row(&html, "deploy the site").contains("Script"), "{html}");
    for who in [ana, sam] {
        assert!(html.contains(&format!(">asked by {who}</span>")), "{html}");
        assert!(approvals.contains(&format!(">{who}</span>")), "{approvals}");
        let about = who.split_once(", ").unwrap().1;
        assert!(sessions.contains(&format!(">{about}</span>")), "{sessions}");
    }
}

// A count beside a project is as sure as what it counts: a doc that cannot
// be read leaves its own project unsure, and a lost source leaves each one.
#[test]
fn a_projects_count_says_when_a_source_of_it_failed() {
    let store = Store::new(|data| {
        doc(data, "calm", "fine", "draft", "Text.");
        doc(data, "demo", "quiet", "draft", "Text.");
        write(
            &data.join("projects/demo/docs/quiet/comments/c-20261204T090000000-b.json"),
            "{ not json",
        );
    });
    assert_eq!(store.side(&store.ana)["unsure"], json!(["demo"]));
    lose(&store.server.data.join("server.sqlite"), "approvals");
    assert_eq!(store.side(&store.ana)["unsure"], json!(["calm", "demo"]));
}

// The page takes a doc's questions from the index, so an answer and a new
// text must reach it.
#[test]
fn a_linked_doc_stops_and_starts_asking_as_it_is_answered_and_written() {
    let store = Store::new(|data| doc(data, "demo", "asks", "approved", QUESTION));
    store.read(store.mail("Answer in /p/demo/docs/asks"));
    let html = store.inbox();
    assert!(row(&html, "Answer in").contains(r#"data-reason="question""#));

    let status = store.form(
        "/p/demo/docs/asks/question",
        &[("question", "paint"), ("choices", "Grey")],
    );
    assert_eq!(status, 303);
    assert!(store.inbox().contains(CLEAR));

    let more = QUESTION.replace("paint", "floor");
    let at = "/p/demo/docs/asks";
    let held = ok(&store.server, "GET", at, &store.ana, json!({}));
    ok(
        &store.server,
        "PUT",
        at,
        &store.ana,
        json!({"text": format!("# Asks\n\n{QUESTION}\n\n{more}\n"), "base": held["revision"]}),
    );
    assert!(row(&store.inbox(), "Answer in").contains(r#"data-reason="question""#));
}

#[test]
fn a_direct_message_waits_until_it_is_read_and_the_page_reads_nothing() {
    let store = Store::new(|_| ());
    let id = store.mail("The build is green");
    let task =
        store.send(json!({"room": "fix", "to": ["Ana"], "body": "Pick the colors", "task": true}));
    for _ in 0..2 {
        let html = store.inbox();
        assert_eq!(rows(&html).len(), 2, "{html}");
        for held in rows(&html) {
            assert!(!held.contains("<button"), "{held}");
            assert!(!held.contains("<form"), "{held}");
        }
    }
    assert_eq!(store.unread(), 2);
    let tasks = ok(&store.server, "GET", "/p/demo/tasks", &store.ana, json!({}));
    assert!(tasks.to_string().contains(r#""state":"open""#), "{tasks}");

    store.read(id);
    let html = store.inbox();
    assert_eq!(rows(&html).len(), 1, "{html}");
    store.read(task);
    assert!(store.inbox().contains(CLEAR));
}

// Mail waits however much came after it, and its link opens it. One who may
// not read the project gets the answer of a message that does not exist.
#[test]
fn old_mail_still_waits_and_its_link_opens_its_whole_conversation() {
    let store = Store::new(|_| ());
    let first = store.mail("The oldest letter");
    let answer = ok(
        &store.server,
        "POST",
        &format!("/p/demo/mail/{first}/reply"),
        &store.ana,
        json!({"body": "Which letter?"}),
    )["id"]
        .as_i64()
        .unwrap();
    for i in 0..120 {
        let id = store.mail(&format!("News {i}"));
        store.read(id);
    }
    let html = store.inbox();
    let old = row(&html, "The oldest letter");
    let href = format!("/p/demo/mail?m={first}");
    assert!(
        old.contains(&format!(r#"data-page="{href}#m{first}""#)),
        "{old}"
    );
    for path in [href.clone(), format!("/mail?m={first}")] {
        let open = store.page(&path);
        for id in [first, answer] {
            assert!(open.contains(&format!(r#"id="m{id}""#)), "{id} in {path}");
        }
        assert!(!open.contains("is not among the newest"), "{path}");
        assert!(open.contains("News 119"), "{path}");
    }

    // Only Ana reads the project now.
    let granted = store
        .sb
        .server_cmd(&store.server.data, &["access", "grant", "Ana", "demo"]);
    assert_ok(&granted);
    let as_sam = |path: String| {
        let (status, html) = page_as(&store.server, &path, &store.sam);
        (status, html)
    };
    let (closed, held) = as_sam(format!("/mail?m={first}"));
    let (nowhere, missing) = as_sam("/mail?m=99999".to_string());
    assert_eq!(closed, nowhere);
    let note = |html: &str, id: &str| {
        let from = html.find("Message #").expect(html);
        let note = &html[from..];
        note[..note.find('<').unwrap()].replace(id, "N")
    };
    assert_eq!(note(&held, &first.to_string()), note(&missing, "99999"));
    assert!(!held.contains("The oldest letter"), "{held}");
    assert_eq!(as_sam(href).0, as_sam("/p/demo/mail?m=99999".to_string()).0);
}

// A fresh reply is among the newest messages, and what it answers is not.
#[test]
fn a_fresh_reply_opens_with_the_conversation_it_answers() {
    let store = Store::new(|_| ());
    let first = store.mail("The oldest letter");
    store.read(first);
    for i in 0..120 {
        store.read(store.mail(&format!("News {i}")));
    }
    let reply = ok(
        &store.server,
        "POST",
        &format!("/p/demo/mail/{first}/reply"),
        &store.sam,
        json!({"to": ["Ana"], "body": "Did you get it?"}),
    )["id"]
        .as_i64()
        .unwrap();
    let html = store.inbox();
    let href = format!("/p/demo/mail?m={reply}");
    assert!(needs(&html).contains(&href), "{}", needs(&html));
    let every = format!("/mail?m={reply}");
    let room = format!("/p/demo/mail?room=fix&m={reply}");
    for path in [href, every, room] {
        let open = store.page(&path);
        for id in [first, reply] {
            assert!(open.contains(&format!(r#"id="m{id}""#)), "{id} in {path}");
        }
    }

    // Another room's list takes in nothing of it.
    ok(
        &store.server,
        "POST",
        "/p/demo/rooms",
        &store.sam,
        json!({"name": "other", "purpose": "Else"}),
    );
    let open = store.page(&format!("/p/demo/mail?room=other&m={reply}"));
    assert!(!open.contains(&format!(r#"id="m{first}""#)), "{open}");
}

#[test]
fn a_source_that_cannot_be_read_is_named_and_the_page_never_says_all_clear() {
    type Lose = fn(&Path);
    let sources: [(&str, Lose); 3] = [
        ("Approvals", |data| {
            lose(&data.join("server.sqlite"), "approvals")
        }),
        ("Mail", |data| lose(&data.join("server.sqlite"), "receipts")),
        ("Docs", |data| lose(&data.join("index.sqlite"), "doc_rows")),
    ];
    for (name, lose) in sources {
        let store = Store::new(|_| ());
        assert!(store.inbox().contains(CLEAR));
        lose(&store.server.data);
        let (status, html) = page_as(&store.server, "/", &store.ana);
        assert_eq!(status, 200, "{name}: {html}");
        assert!(!html.contains(CLEAR), "{name}: {}", needs(&html));
        let said = format!("{name} could not be read");
        assert!(needs(&html).contains(&said), "{said}: {}", needs(&html));
        assert_eq!(side_count(&html), Some("!"), "{name}");
        let nav = store.nav(&store.ana);
        assert_eq!(nav["inbox_partial"], true, "{name}: {nav}");
    }

    // What the other sources hold still shows, and the count says it is
    // not the whole of it.
    let store = Store::new(|_| ());
    store.mail("The build is green");
    lose(&store.server.data.join("server.sqlite"), "approvals");
    let (_, html) = page_as(&store.server, "/", &store.ana);
    row(&html, "The build is green");
    assert_eq!(side_count(&html), Some("1+"));
    assert!(store.nav(&store.ana)["approvals"].is_null());
}

// A reply that cannot be read may wait on the viewer, so its doc says so and
// stays in sight, until the doc is read again in full.
#[test]
fn a_comment_that_cannot_be_read_makes_the_page_partial_and_keeps_its_doc_in_sight() {
    let broken = |data: &Path, name: &str| {
        data.join(format!(
            "projects/demo/docs/{name}/comments/c-20261204T090000000-b.json"
        ))
    };
    let store = Store::new(|data| {
        doc(data, "demo", "quiet", "draft", "Text.");
        doc(data, "demo", "other", "draft", "Text.");
        doc(data, "demo", "old", "awaiting_approval", "Text.");
        age(data, "demo", "old", 30 * DAY);
        for name in ["quiet", "other", "old"] {
            write(&broken(data, name), "{ not json");
        }
    });
    store.close_to_ana("demo");
    let (html, partial) = store.partial(&store.ana);
    assert!(partial, "{}", needs(&html));
    for said in ["Docs could not be read", "docs/quiet/", "docs/old/"] {
        assert!(needs(&html).contains(said), "{said}: {}", needs(&html));
    }
    assert!(row(&html, "old title").contains(r#"data-reason="review""#));
    assert!(!needs(&html).contains("<details"), "{}", needs(&html));

    // Nothing of it reaches Sam, who does not read the project.
    let (html, partial) = store.partial(&store.sam);
    assert!(!partial && html.contains(CLEAR), "{}", needs(&html));
    assert!(!html.contains("demo"), "{html}");

    // A rebuild reads every doc again: the one read in full folds now.
    std::fs::remove_file(broken(&store.server.data, "old")).unwrap();
    store.reindex();
    let (html, partial) = store.partial(&store.ana);
    assert!(partial, "{}", needs(&html));
    assert!(needs(&html).contains("<details"), "{}", needs(&html));

    // A write of one doc reads that doc again, and no other.
    let write_quiet = |text: &str| {
        let at = "/p/demo/docs/quiet";
        let held = ok(&store.server, "GET", at, &store.ana, json!({}));
        let body = json!({"text": text, "base": held["revision"]});
        ok(&store.server, "PUT", at, &store.ana, body);
    };
    write_quiet("# Quiet\n\nStill broken.\n");
    let (html, _) = store.partial(&store.ana);
    assert!(needs(&html).contains("docs/quiet/"), "{}", needs(&html));
    std::fs::remove_file(broken(&store.server.data, "quiet")).unwrap();
    write_quiet("# Quiet\n\nWhole again.\n");
    let (html, partial) = store.partial(&store.ana);
    assert!(partial && !needs(&html).contains("docs/quiet/"));
    assert!(needs(&html).contains("docs/other/"), "{}", needs(&html));
    std::fs::remove_file(broken(&store.server.data, "other")).unwrap();
    store.reindex();
    assert!(!store.partial(&store.ana).1);
}

// A doc that nothing links and that the server may not open, and a docs
// folder it may not enter.
#[cfg(unix)]
#[test]
fn a_doc_or_a_folder_that_cannot_be_read_makes_the_page_partial_for_its_readers() {
    use std::os::unix::fs::PermissionsExt;
    let store = Store::new(|data| doc(data, "demo", "locked", "awaiting_approval", "Text."));
    store.close_to_ana("demo");
    let docs = store.server.data.join("projects/demo/docs");
    for path in [docs.join("locked/index.md"), docs.join("locked"), docs] {
        let open = std::fs::metadata(&path).unwrap().permissions();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        let read = store
            .sb
            .server_cmd(&store.server.data, &["reindex"])
            .status
            .success();
        let (ana, sam) = (store.partial(&store.ana), store.partial(&store.sam));
        std::fs::set_permissions(&path, open).unwrap();
        assert!(read, "{}", path.display());
        assert!(ana.1, "{}: {}", path.display(), needs(&ana.0));
        assert!(row(&ana.0, "locked title").contains(r#"data-reason="review""#));
        assert!(!sam.1 && sam.0.contains(CLEAR), "{}", needs(&sam.0));
        store.reindex();
        assert_eq!(rows(&store.inbox()).len(), 1);
    }
}

// The index holds what the page lists, so a write that did not reach it may
// wait unseen.
#[test]
fn a_write_that_the_index_did_not_take_makes_the_page_partial() {
    let store = Store::new(|data| doc(data, "demo", "plan", "draft", "Text."));
    store.close_to_ana("demo");
    let index = store.server.data.join("index.sqlite");
    lose(&index, "doc_tags");
    let at = "/p/demo/docs/plan";
    let held = ok(&store.server, "GET", at, &store.ana, json!({}));
    let text = "---\ntitle: Plan\ntype: plan\nstatus: awaiting_approval\n---\n\nText.\n";
    let body = json!({"text": text, "base": held["revision"]});
    ok(&store.server, "PUT", at, &store.ana, body);
    let (html, partial) = store.partial(&store.ana);
    assert!(partial, "{}", needs(&html));
    assert!(!store.partial(&store.sam).1);

    // A list without the new doc would make machines delete their copies.
    let list = |token: &str| call(&store.server, "GET", "/p/demo/docs", token, json!({}));
    assert_eq!(list(&store.ana).0, 200);
    let body = json!({"text": text, "base": "new"});
    ok(&store.server, "PUT", "/p/demo/docs/fresh", &store.ana, body);
    let (status, said) = list(&store.ana);
    assert_eq!(status, 500, "{said}");
    assert!(said.to_string().contains("docs/fresh"), "{said}");
    rusqlite::Connection::open(&index)
        .unwrap()
        .execute_batch("ALTER TABLE lost_doc_tags RENAME TO doc_tags")
        .unwrap();
    store.reindex();
    assert_eq!(rows(&store.inbox()).len(), 2);
    assert_eq!(list(&store.ana).0, 200);
}

// The filters over what waits, in order, each with its count.
fn filters(html: &str) -> Vec<String> {
    let tabs = html.split("data-needs-filter=").skip(2);
    tabs.map(|t| &t[t.find('>').unwrap() + 1..t.find("</span></button>").unwrap()])
        .map(|t| t.replace(r#"<span class="tab-n">"#, ""))
        .collect()
}

// Each thing that waits has one type, so the counts add up to all of them.
#[test]
fn each_filter_counts_one_type_and_the_counts_add_up() {
    let store = Store::new(|data| {
        doc(data, "demo", "talk", "draft", "Text.");
        agent_comment(data, "demo", "talk");
    });
    store.mail("The build is green");
    let html = store.inbox();
    assert_eq!(
        filters(&html),
        ["Questions 1", "Mail 1"],
        "{}",
        needs(&html)
    );

    let text = "---\ntitle: Plan\ntype: plan\nstatus: awaiting_approval\n---\n\nText.\n";
    let body = json!({"text": text, "base": "new"});
    ok(&store.server, "PUT", "/p/demo/docs/plan", &store.ana, body);
    let html = store.inbox();
    assert_eq!(filters(&html), ["Questions 1", "Reviews 1", "Mail 1"]);
    assert!(
        needs(&html).contains(r#">All <span class="tab-n">3</span></button>"#),
        "{}",
        needs(&html)
    );
    assert_eq!(rows(&html).len(), 3);
}

// The lists of the page read more columns and rows than what waits does.
#[test]
fn a_doc_list_that_cannot_be_read_is_a_docs_failure() {
    let store = Store::new(|data| doc(data, "demo", "plan", "draft", "Text."));
    assert!(store.inbox().contains(CLEAR));
    rusqlite::Connection::open(store.server.data.join("index.sqlite"))
        .unwrap()
        .execute("UPDATE doc_rows SET asked = 'many'", [])
        .unwrap();
    let (status, html) = page_as(&store.server, "/search", &store.ana);
    assert_eq!(status, 500, "{html}");
    for said in ["0 docs", "No docs yet", "No projects yet"] {
        assert!(!html.contains(said), "{said}: {html}");
    }
}

#[test]
fn an_unread_count_that_cannot_be_read_is_not_a_zero() {
    let store = Store::new(|_| ());
    store.mail("The build is green");
    assert_eq!(store.nav(&store.ana)["mail"], 1);
    lose(&store.server.data.join("server.sqlite"), "receipts");
    assert!(store.nav(&store.ana)["mail"].is_null());
}

// A doc that asks in its text and then awaits approval waits all along, and
// so does a need that passes from a mail to a doc.
#[test]
fn a_need_that_moves_between_sources_is_never_missed() {
    let store = Store::new(|data| doc(data, "demo", "plan", "draft", QUESTION));
    store.read(store.mail("Answer in /p/demo/docs/plan"));
    let texts = [
        "---\ntitle: Plan\ntype: plan\nstatus: awaiting_approval\n---\n\nText.\n".to_string(),
        format!("---\ntitle: Plan\ntype: plan\nstatus: draft\n---\n\n{QUESTION}\n"),
    ];
    let done = std::sync::atomic::AtomicBool::new(false);
    let over = || done.load(std::sync::atomic::Ordering::Relaxed);
    std::thread::scope(|threads| {
        for _ in 0..3 {
            threads.spawn(|| {
                while !over() {
                    let counts = store.nav(&store.ana);
                    let missed = counts["inbox"] == 0 && counts["inbox_partial"] == false;
                    if missed {
                        done.store(true, std::sync::atomic::Ordering::Relaxed);
                    }
                    assert!(!missed, "{counts}");
                }
            });
        }
        let at = "/p/demo/docs/plan";
        for text in texts.iter().cycle().take(60) {
            if over() {
                break;
            }
            let held = ok(&store.server, "GET", at, &store.ana, json!({}));
            let body = json!({"text": text, "base": held["revision"]});
            ok(&store.server, "PUT", at, &store.ana, body);
        }
        done.store(true, std::sync::atomic::Ordering::Relaxed);
    });
}

// A doc that a mail links may ask something, so one that cannot be read is
// said, and one that is gone is not.
#[cfg(unix)]
#[test]
fn a_linked_doc_that_cannot_be_read_is_named_and_one_that_is_gone_is_not() {
    use std::os::unix::fs::PermissionsExt;
    let store = Store::new(|data| doc(data, "demo", "asks", "approved", QUESTION));
    store.read(store.mail("Answer in /p/demo/docs/gone"));
    assert!(store.inbox().contains(CLEAR));

    let file = store.server.data.join("projects/demo/docs/asks/index.md");
    let locked = |mode| {
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(mode)).unwrap();
        store.reindex();
    };
    // What is known of it stays, and still waits.
    locked(0o000);
    store.read(store.mail("Answer in /p/demo/docs/asks"));
    let (html, partial) = store.partial(&store.ana);
    assert!(partial, "{}", needs(&html));
    assert!(row(&html, "Answer in /p/demo/docs/asks").contains(r#"data-reason="question""#));

    // Of one that was never read, nothing is known but its name.
    let index = store.server.data.join("index.sqlite");
    rusqlite::Connection::open(&index)
        .unwrap()
        .execute("DELETE FROM doc_rows", [])
        .unwrap();
    store.reindex();
    let (html, _) = store.partial(&store.ana);
    assert!(
        needs(&html).contains("Mail could not be read"),
        "{}",
        needs(&html)
    );
    assert!(
        needs(&html).contains("the linked doc demo/asks"),
        "{}",
        needs(&html)
    );
    locked(0o644);
    assert_eq!(rows(&store.inbox()).len(), 1);
}

// A disk that takes `Plan` for `plan` opens such a link, so the inbox knows
// the doc by the name it is stored under.
#[test]
fn a_link_in_another_case_is_the_doc_it_opens() {
    let store = Store::new(|data| {
        doc(data, "demo", "plan", "awaiting_approval", "Text.");
        doc(data, "demo", "asks", "draft", QUESTION);
    });
    if !store.server.data.join("projects/demo/docs/PLAN").exists() {
        return;
    }
    store.mail("Please read /p/demo/docs/Plan");
    store.read(store.mail("Answer in /p/demo/docs/Asks or /p/demo/docs/asks"));
    let (html, partial) = store.partial(&store.ana);
    assert!(!partial, "{}", needs(&html));
    assert_eq!(rows(&html).len(), 2, "{}", needs(&html));
    assert!(row(&html, "plan title").contains("Mail #1 from Sam"));
    assert!(row(&html, "Answer in").contains(r#"data-reason="question""#));
}

// A doc put in the data folder by hand has no row until the next reindex.
#[test]
fn a_linked_doc_that_the_index_does_not_have_makes_the_page_partial_until_a_reindex() {
    let store = Store::new(|_| ());
    doc(&store.server.data, "demo", "asks", "draft", QUESTION);
    store.read(store.mail("Answer in /p/demo/docs/asks"));
    let (html, partial) = store.partial(&store.ana);
    assert!(partial && needs(&html).contains("ag server reindex"));
    assert!(row(&html, "Answer in").contains(r#"data-reason="question""#));
    store.reindex();
    let (html, partial) = store.partial(&store.ana);
    assert!(!partial, "{}", needs(&html));
    assert_eq!(rows(&html).len(), 1, "{}", needs(&html));
}

#[test]
fn an_approval_waits_only_on_those_who_may_decide_it() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    store.ask(&agent, json!({"kind": "secret", "subject": "production"}));
    assert_eq!(rows(&store.inbox()).len(), 1);
    assert!(rows(&store.inbox_of(&store.sam)).is_empty());
    let (_, seen) = page_as(&store.server, "/approvals", &store.sam);
    assert!(seen.contains("production"), "Sam sees it: {seen}");
}

// The part of a page beside its list: the one request that is open.
fn pane(html: &str) -> &str {
    let from = html.find("data-pane").expect(html);
    &html[from..html.find("</main>").unwrap()]
}

// The requests that the list of the Approvals page holds, in its order.
fn listed(html: &str) -> Vec<i64> {
    html[..html.find("data-pane").expect(html)]
        .split(r#"<li id="a"#)
        .skip(1)
        .map(|li| li[..li.find('"').unwrap()].parse().unwrap())
        .collect()
}

impl Store {
    // Where the browser goes after a form.
    fn led_to(&self, path: &str, fields: &[(&str, &str)]) -> String {
        let got = http()
            .post(&format!("{}{path}", self.server.base))
            .header("Authorization", &format!("Bearer {}", self.ana))
            .header("Origin", &self.server.base)
            .send_form(fields.iter().copied())
            .unwrap();
        assert_eq!(got.status().as_u16(), 303, "{path}");
        let location = got.headers().get("location").unwrap();
        location.to_str().unwrap().to_string()
    }

    fn expires_at(&self, id: i64, at: i64) {
        rusqlite::Connection::open(self.server.data.join("server.sqlite"))
            .unwrap()
            .execute(
                "UPDATE approvals SET expires_at = ?2 WHERE id = ?1",
                [id, at],
            )
            .unwrap();
    }
}

const ANSWER: [(&str, &str); 3] = [("note", ""), ("from", "approvals"), ("seen", "pending")];

#[test]
fn each_request_has_an_address_and_what_expires_first_is_at_the_top() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    let ask = |subject: &str, ttl: i64| {
        let details = format!("Why {subject}");
        let body = json!({"kind": "step", "subject": subject, "ttl": ttl, "details": details});
        store.ask(&agent, body)
    };
    let (soon, late) = (ask("publish the notes", 600), ask("deploy the site", 1500));
    let html = store.page("/approvals");
    assert_eq!(listed(&html), [soon, late]);
    assert!(
        html.contains(&format!(r#"href="/approvals/{late}""#)),
        "{html}"
    );
    assert!(
        pane(&html).contains("Why publish the notes"),
        "the first one is open: {html}"
    );
    assert!(!html.contains("is-reading"), "a phone shows the list");

    let html = store.page(&format!("/approvals/{late}"));
    assert_eq!(listed(&html), [soon, late]);
    assert!(pane(&html).contains("Why deploy the site"), "{html}");
    assert!(!pane(&html).contains("Why publish the notes"), "{html}");
    assert!(html.contains("is-reading"), "a phone shows the request");
    assert_eq!(html.matches(r#"aria-current="true""#).count(), 1, "{html}");

    let (status, html) = page_as(&store.server, "/approvals/99", &store.ana);
    assert_eq!(status, 404);
    assert_eq!(listed(&html), [soon, late], "the list is still there");
}

#[test]
fn an_answer_goes_on_to_the_next_request_and_says_what_was_answered() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    let ids = [600, 900, 1200].map(|ttl| {
        let subject = format!("step {ttl}");
        store.ask(
            &agent,
            json!({"kind": "step", "subject": subject, "ttl": ttl}),
        )
    });
    let to = |id: i64, action: &str| store.led_to(&format!("/approvals/{id}/{action}"), &ANSWER);
    let next = to(ids[1], "approve");
    assert_eq!(next, format!("/approvals/{}?answered={}", ids[2], ids[1]));
    let html = store.page(&next);
    assert!(html.contains(&format!("#{} is approved", ids[1])), "{html}");
    assert!(pane(&html).contains("step 1200"), "{html}");
    // After the last of the list comes the first one that still waits.
    assert_eq!(
        to(ids[2], "deny"),
        format!("/approvals/{}?answered={}", ids[0], ids[2])
    );
    assert_eq!(
        to(ids[0], "deny"),
        format!("/approvals?answered={}", ids[0])
    );
}

#[test]
fn an_answer_to_a_request_that_is_over_is_refused_and_its_state_shows() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    let ask = |subject: &str| store.ask(&agent, json!({"kind": "step", "subject": subject}));
    let (gone, denied) = (ask("deploy the site"), ask("publish the notes"));
    store.expires_at(gone, 1);
    let deny = format!("/p/demo/approvals/{denied}/deny");
    ok(&store.server, "POST", &deny, &store.ana, json!({}));
    for (id, state) in [(gone, "expired"), (denied, "denied")] {
        let (status, html) = store.sent(&format!("/approvals/{id}/approve"), &ANSWER);
        assert_eq!(status, 409, "{html}");
        let shown = pane(&html);
        assert!(
            shown.contains(&format!(r#"data-state="{state}""#)),
            "{shown}"
        );
        assert!(shown.contains(r#"role="alert""#), "{shown}");
        assert!(!shown.contains("data-decide"), "nothing to answer: {shown}");
    }
}

#[test]
fn the_inbox_opens_what_waits_beside_its_list() {
    let store = Store::new(|data| {
        doc(
            data,
            "demo",
            "plan",
            "awaiting_approval",
            "# plan title\n\nFirst words of the plan. [Elsewhere](https://example.com)",
        )
    });
    let agent = session(&store.server, &store.ana, "claude");
    let ids = [600, 900].map(|ttl| {
        let subject = format!("step {ttl}");
        store.ask(
            &agent,
            json!({"kind": "step", "subject": subject, "ttl": ttl}),
        )
    });
    let mail = store.mail(&format!("Two choices\n\n{QUESTION}"));

    let html = store.inbox();
    assert!(pane(&html).contains("step 600"), "{html}");
    let html = store.page("/?on=p/demo/docs/plan");
    let shown = pane(&html);
    assert!(shown.contains("First words of the plan."), "{shown}");
    assert_eq!(shown.matches("class=\"act").count(), 1, "{shown}");
    assert!(
        shown.contains(r#"class="act is-main" href="/p/demo/docs/plan""#),
        "{shown}"
    );
    assert!(!shown.contains("https://example.com"), "{shown}");
    let html = store.page(&format!("/?on=m{mail}"));
    let shown = pane(&html);
    assert!(shown.contains("Which paint?"), "{shown}");
    assert!(
        shown.contains(&format!(r##"href="/p/demo/mail?m={mail}#m{mail}""##)),
        "{shown}"
    );
    let html = store.page("/?on=m99999");
    assert!(
        pane(&html).contains("This does not wait for you any more."),
        "{html}"
    );

    // An answer given in the Inbox stays there.
    let answer = [("from", "inbox"), ("seen", "pending")];
    let next = store.led_to(&format!("/approvals/{}/approve", ids[0]), &answer);
    assert_eq!(next, format!("/?on=a{}&answered={}", ids[1], ids[0]));
    let html = store.page(&next);
    assert!(html.contains(&format!("#{} is approved", ids[0])), "{html}");
    let deny = format!("/p/demo/approvals/{}/deny", ids[1]);
    ok(&store.server, "POST", &deny, &store.ana, json!({}));
    let (status, html) = store.sent(&format!("/approvals/{}/approve", ids[1]), &answer);
    assert_eq!(status, 409, "{html}");
    assert!(html.contains("data-needs"), "it stays in the Inbox: {html}");
    let shown = pane(&html);
    assert!(shown.contains(r#"data-state="denied""#), "{shown}");
    assert!(shown.contains(r#"role="alert""#), "{shown}");
}

#[test]
fn what_waits_for_someone_else_stands_apart_and_is_not_counted() {
    let store = Store::new(|_| ());
    let of_sam = session(&store.server, &store.sam, "claude");
    let of_ana = session(&store.server, &store.ana, "claude");
    let theirs = store.ask(&of_sam, json!({"kind": "secret", "subject": "production"}));
    let mine = store.ask(
        &of_ana,
        json!({"kind": "step", "subject": "deploy the site"}),
    );
    let html = store.page("/approvals");
    assert_eq!(listed(&html), [mine, theirs]);
    assert!(
        html.contains(r#"Waiting <span class="tab-n">1</span>"#),
        "{html}"
    );
    assert!(html.contains("For someone else to answer"), "{html}");
    let html = store.page(&format!("/approvals/{theirs}"));
    assert!(!pane(&html).contains("data-decide"), "{html}");
    assert!(pane(&html).contains("For Sam to answer"), "{html}");
}

// The state that a live page compares moves when a question lapses, for each
// reader of it, and tells nobody about one that they may not see.
#[test]
fn a_lapsed_question_moves_the_live_state_of_those_who_see_it_alone() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.sam, "claude");
    let state = || store.side(&store.ana)["state"].clone();
    let lapse = |layer: &str| {
        let id = store.ask(&agent, json!({"kind": "secret", "subject": layer}));
        let now = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap();
        store.expires_at(id, now.as_secs() as i64 + 2);
        let before = state();
        std::thread::sleep(Duration::from_millis(3100));
        (before, state())
    };
    let (before, after) = lapse("production");
    assert_ne!(before, after, "Ana sees it, and may not decide it");
    let args = ["access", "grant", "Sam", "demo"];
    assert_ok(&store.sb.server_cmd(&store.server.data, &args));
    let (before, after) = lapse("staging");
    assert_eq!(before, after, "Ana does not read this project");
}

#[test]
fn a_refused_install_marks_one_page_as_the_current_one() {
    let store = Store::new(|_| ());
    let (status, html) = store.sent("/p/demo/installs/none", &[("on", "yes")]);
    assert!((400..500).contains(&status), "{status}: {html}");
    let marked: Vec<&str> = html
        .split("<a ")
        .filter(|a| {
            a.split('>')
                .next()
                .unwrap()
                .contains(r#"aria-current="page""#)
        })
        .collect();
    assert_eq!(marked.len(), 1, "{marked:?}");
    assert!(marked[0].contains(r#"href="/skills""#), "{marked:?}");
}

// Every page is laid out with the count, so it is there without scripts.
#[test]
fn every_page_counts_the_approvals_that_its_reader_may_decide() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    let pages = ["/", "/work", "/approvals", "/settings", "/p/demo"];
    for path in pages {
        assert_eq!(count_of(&store.page(path), "approvals"), None, "{path}");
    }
    store.ask(&agent, json!({"kind": "secret", "subject": "production"}));
    for path in pages {
        assert_eq!(
            count_of(&store.page(path), "approvals"),
            Some("1"),
            "{path}"
        );
        let (_, theirs) = page_as(&store.server, path, &store.sam);
        assert_eq!(count_of(&theirs, "approvals"), None, "{path} of Sam");
    }
    store.mail("The build is green");
    let html = store.inbox();
    assert_eq!(side_count(&html), Some("2"), "the Inbox counts both");
    assert_eq!(count_of(&html, "approvals"), Some("1"));
    assert_eq!(store.nav(&store.ana)["approvals"], 1);
}

#[test]
fn approvals_that_cannot_be_read_are_not_a_zero_in_the_sidebar() {
    let store = Store::new(|_| ());
    lose(&store.server.data.join("server.sqlite"), "approvals");
    for path in ["/", "/settings", "/p/demo"] {
        assert_eq!(
            count_of(&store.page(path), "approvals"),
            Some("!"),
            "{path}"
        );
    }
    assert_eq!(store.nav(&store.ana)["approvals"], Value::Null);
}

#[test]
fn a_doc_unchanged_for_a_week_folds_under_a_line_that_counts_it() {
    let store = Store::new(|data| {
        for (name, days) in [("new", 1), ("edge", 6), ("old", 8), ("older", 30)] {
            doc(data, "demo", name, "awaiting_approval", "Text.");
            age(data, "demo", name, days * DAY);
        }
        doc(data, "demo", "replied", "awaiting_approval", "Text.");
        agent_comment(data, "demo", "replied");
        age(data, "demo", "replied", 30 * DAY);
    });
    let html = store.inbox();
    assert_eq!(rows(&html).len(), 5, "the total counts the folded docs");
    let (shown, folded) = needs(&html).split_once("<details").unwrap();
    for name in ["new title", "edge title", "replied title"] {
        assert!(shown.contains(name), "{name}: {shown}");
        assert!(!folded.contains(name), "{name}: {folded}");
    }
    for name in ["old title", "older title"] {
        assert!(folded.contains(name), "{name}: {folded}");
        assert!(!shown.contains(name), "{name}: {shown}");
    }
    let summary = &folded[..folded.find("</summary>").unwrap()];
    assert!(
        summary.contains(r#"Older than 7 days <span class="count">2</span>"#),
        "{summary}"
    );
    assert!(!summary.contains(" open"), "{summary}");
}

// A mail that only points at a doc here is that doc's: the row links both,
// and the doc stays in sight while the mail is unread.
#[test]
fn a_mail_that_points_at_a_doc_here_joins_its_row() {
    let store = Store::new(|data| {
        doc(data, "demo", "plan", "awaiting_approval", "Text.");
        age(data, "demo", "plan", 30 * DAY);
    });
    let id = store.mail("The plan is ready: https://ag.example/p/demo/docs/plan");
    let html = store.inbox();
    assert_eq!(rows(&html).len(), 1, "{html}");
    let joined = row(&html, "plan title");
    assert!(
        joined.contains(r#"data-page="/p/demo/docs/plan""#),
        "{joined}"
    );
    assert!(
        joined.contains(&format!(r##"href="/p/demo/mail?m={id}#m{id}""##)),
        "{joined}"
    );
    assert!(joined.contains(&format!("#{id}")), "{joined}");
    assert!(!needs(&html).contains("<details"), "{html}");
    store.read(id);
    let html = store.inbox();
    assert!(needs(&html).contains("<details"), "{html}");
    assert!(!needs(&html).contains("The plan is ready"), "{html}");
}

#[test]
fn a_mail_keeps_its_row_when_what_it_links_is_not_here() {
    let store = Store::new(|data| {
        doc(data, "demo", "plan", "awaiting_approval", "Text.");
        doc(data, "demo", "done", "approved", "Text.");
        doc(data, "demo", "asks", "approved", QUESTION);
    });
    let agent = session(&store.server, &store.sam, "claude");
    // Ana sees this one, and only Sam decides it.
    let secret = store.ask(&agent, json!({"kind": "secret", "subject": "production"}));
    for body in [
        "Done, see /p/demo/docs/done".to_string(),
        "Gone, see /p/demo/docs/nowhere".to_string(),
        format!("Sam decides /approvals#a{secret}"),
        // A join to the plan would hide the doc that asks.
        "See /p/demo/docs/plan and answer in /p/demo/docs/asks".to_string(),
        // A question of its own is another decision.
        format!("Paint for /p/demo/docs/plan\n\n{QUESTION}"),
        // The same words are no link.
        "plan title".to_string(),
    ] {
        let id = store.mail(&body);
        let html = store.inbox();
        let own = row(&html, &format!("#m{id}\""));
        assert!(
            !own.contains(r#"href="/p/demo/docs/plan""#),
            "{body}: {own}"
        );
    }
    assert_eq!(rows(&store.inbox()).len(), 7);
}

#[test]
fn a_mail_that_points_at_an_approval_here_joins_its_row() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    let one = store.ask(
        &agent,
        json!({"kind": "step", "subject": "deploy the site"}),
    );
    let mail = store.mail(&format!(
        "Please decide https://ag.example/approvals#a{one}"
    ));
    let html = store.inbox();
    assert_eq!(rows(&html).len(), 1, "{html}");
    let joined = row(&html, "deploy the site");
    assert!(joined.contains(&format!("#m{mail}\"")), "{joined}");

    // Another number that starts with the same digits is another approval,
    // and the bare name of the page joins nothing.
    store.mail(&format!("Not here: /approvals#a{one}7"));
    store.mail("deploy the site, in /approvals");
    assert_eq!(rows(&store.inbox()).len(), 3);
}

#[test]
fn what_expires_first_leads_and_the_newest_follows() {
    let store = Store::new(|data| {
        doc(data, "demo", "early", "awaiting_approval", "Text.");
        age(data, "demo", "early", 2 * DAY);
        doc(data, "demo", "late", "awaiting_approval", "Text.");
        age(data, "demo", "late", DAY);
    });
    let agent = session(&store.server, &store.ana, "claude");
    for (subject, ttl) in [
        ("in a day", 86_000),
        ("in an hour", 3_600),
        ("in ten hours", 36_000),
    ] {
        store.ask(
            &agent,
            json!({"kind": "step", "subject": subject, "ttl": ttl}),
        );
    }
    store.mail("Fresh news");
    let html = store.inbox();
    let order: Vec<usize> = [
        "in an hour",
        "in ten hours",
        "in a day",
        "Fresh news",
        "late title",
        "early title",
    ]
    .iter()
    .map(|t| needs(&html).find(t).expect(t))
    .collect();
    assert!(order.is_sorted(), "{order:?} in {}", needs(&html));
}

#[test]
fn a_line_counts_the_blocked_sessions_and_links_to_them() {
    let store = Store::new(|_| ());
    assert!(!needs(&store.inbox()).contains("blocked"));
    let agent = session(&store.server, &store.ana, "codex");
    ok(
        &store.server,
        "PUT",
        "/p/demo/agents/scout",
        &agent,
        json!({}),
    );
    ok(
        &store.server,
        "POST",
        "/agents/state",
        &agent,
        json!({"state": "blocked"}),
    );
    let html = store.inbox();
    let line = &needs(&html)[needs(&html).find("class=\"blocked\"").expect("the line")..];
    assert!(line.contains("1 blocked"), "{line}");
    assert!(line.contains(r#"<a href="/work#blocked">"#), "{line}");
    let work = store.page("/work");
    assert!(work.contains(r#"id="blocked""#), "{work}");
}

// The server's own markup holds the projects, the count and a menu link, so
// a browser without scripts has them. Every page has the projects, and an
// error page too, and never one that the viewer may not read.
#[test]
fn the_sidebar_lists_the_projects_without_scripts() {
    let store = Store::new(|data| {
        for project in ["alpha", "closed"] {
            doc(data, project, "plan", "draft", "Text.");
        }
    });
    let granted = store
        .sb
        .server_cmd(&store.server.data, &["access", "grant", "Ana", "closed"]);
    assert_ok(&granted);
    for path in [
        "/",
        "/work",
        "/work/tasks",
        "/work/runs",
        "/approvals",
        "/mail",
        "/feedback",
        "/skills",
        "/notes",
        "/memory",
        "/tags",
        "/work/sessions",
        "/secrets",
        "/notifications",
        "/admin",
        "/search",
        "/p/alpha",
        "/p/alpha/docs/plan",
        "/p/alpha/mail",
        "/p/alpha/docs/none",
        "/p/closed",
    ] {
        let (_, html) = page_as(&store.server, path, &store.sam);
        let list = html
            .split(r#"id="ag_side-projects""#)
            .nth(1)
            .unwrap_or_else(|| panic!("no sidebar on {path}"));
        let list = &list[..list.find("</ul>").unwrap()];
        for project in ["alpha", "demo"] {
            assert!(
                list.contains(&format!(r#"href="/p/{project}""#)),
                "{path}: {list}"
            );
        }
        assert!(!list.contains("closed"), "{path}: {list}");
        let here = list.matches(r#"aria-current="page""#).count();
        assert_eq!(
            here,
            usize::from(path.starts_with("/p/alpha")),
            "{path}: {list}"
        );
        assert!(html.contains(r##"href="#ag_side""##), "{path}");
    }
    let (_, board) = page_as(&store.server, "/work?project=alpha", &store.sam);
    let list = board.split(r#"id="ag_side-projects""#).nth(1).unwrap();
    let alpha = &list[list.find(r#"href="/p/alpha""#).unwrap()..];
    assert!(
        alpha[..alpha.find('>').unwrap()].contains("aria-current"),
        "{alpha}"
    );
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn the_inbox_works_without_scripts_and_keeps_a_filter_and_a_fold_in_a_browser() {
    let store = Store::new(|data| {
        for (name, days) in [("plan", 1), ("old", 30)] {
            doc(data, "demo", name, "awaiting_approval", "Text.");
            age(data, "demo", name, days * DAY);
        }
    });
    let agent = session(&store.server, &store.ana, "claude");
    store.ask(
        &agent,
        json!({"kind": "step", "subject": "deploy the site"}),
    );
    store.mail("The build is green");
    store.mail("Please read /p/demo/docs/plan before Friday");
    let status = std::process::Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/inbox.cjs"))
        .arg(&store.server.base)
        .arg(&store.ana)
        .arg(&store.sam)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn an_inbox_with_a_late_or_silent_line_never_passes_for_a_fresh_one_in_a_browser() {
    let run = |store: &Store, mode: &str| {
        let agent = session(&store.server, &store.ana, "claude");
        if mode == "partial" {
            lose(&store.server.data.join("server.sqlite"), "approvals");
        }
        in_browser(store, &agent, mode);
    };
    run(&Store::new(|_| ()), "late");
    run(&Store::new(|_| ()), "partial");
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_live_page_keeps_a_draft_and_shows_the_news_after_it_in_a_browser() {
    // More docs than one page of a list shows.
    let store = Store::new(|data| {
        for i in 0..130 {
            doc(data, "demo", &format!("note-{i}"), "draft", "Text.");
        }
    });
    let agent = session(&store.server, &store.ana, "claude");
    in_browser(&store, &agent, "draft");
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_question_is_answered_beside_its_list_by_key_mouse_and_no_script_in_a_browser() {
    let store = Store::new(|data| {
        let text = "First words of the plan.";
        doc(data, "demo", "plan", "awaiting_approval", text);
    });
    let agent = session(&store.server, &store.ana, "claude");
    let lapsing = store.ask(&agent, json!({"kind": "step", "subject": "lapse soon"}));
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap();
    store.expires_at(lapsing, now.as_secs() as i64 + 12);
    let status = std::process::Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/split.cjs"))
        .args([&store.server.base, &store.ana, &agent])
        .arg(lapsing.to_string())
        .status()
        .unwrap();
    assert!(status.success());
}

// A page and its live line see a write by the state of the server. The log
// is a part of it, so a doc must reach them when its line in the log fails.
#[test]
fn a_write_whose_log_line_fails_still_moves_the_state() {
    let store = Store::new(|_| ());
    let database = store.server.data.join("server.sqlite");
    let db = rusqlite::Connection::open(&database).unwrap();
    db.execute_batch(
        "CREATE TRIGGER full BEFORE INSERT ON events BEGIN SELECT RAISE(ABORT, 'full'); END",
    )
    .unwrap();
    let logged = || -> i64 {
        db.query_row("SELECT count(*) FROM events", [], |row| row.get(0))
            .unwrap()
    };
    let state = || store.side(&store.ana)["state"].clone();
    let (lines, before) = (logged(), state());
    assert_eq!(before, state(), "it moves with no write");
    ok(
        &store.server,
        "PUT",
        "/p/demo/docs/plan",
        &store.ana,
        json!({"text": "---\ntitle: The plan\nstatus: awaiting_approval\n---\n\nText.\n"}),
    );
    assert_eq!(logged(), lines, "the line was stored");
    assert_ne!(before, state());
    let html = store.inbox();
    assert!(row(&html, "The plan").contains("Review"), "{html}");
    let shown = format!(r#"data-state="{}""#, state().as_str().unwrap());
    assert!(html.contains(&shown), "{shown} in {html}");
}

// The next write commits every file that is there. So a write that stops
// before its own commit would get the author of that one. The state moves
// last: a page of the new state has the doc.
#[test]
fn a_write_goes_to_the_history_then_the_index_and_then_moves_the_state() {
    let store = Store::new(|_| ());
    let index = store.server.data.join("index.sqlite");
    assert!(index.is_file());
    let db = rusqlite::Connection::open(&index).unwrap();
    let state = || store.side(&store.ana)["state"].clone();
    let before = state();
    db.execute_batch("BEGIN IMMEDIATE").unwrap();
    let last = || {
        let log = std::process::Command::new("git")
            .arg("-C")
            .arg(&store.server.data)
            .args(["log", "-1", "--format=%an %s"])
            .output()
            .unwrap();
        String::from_utf8(log.stdout).unwrap()
    };
    std::thread::scope(|threads| {
        let write = threads.spawn(|| {
            ok(
                &store.server,
                "PUT",
                "/p/demo/docs/plan",
                &store.ana,
                json!({"text": "# The plan\n"}),
            )
        });
        let until = Instant::now() + Duration::from_secs(8);
        while !last().contains("doc.create") && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(50));
        }
        let (log, during, done) = (last(), state(), write.is_finished());
        db.execute_batch("ROLLBACK").unwrap();
        assert!(log.starts_with("Ana doc.create"), "{log}");
        assert!(!done, "the write did not wait for the index");
        assert_eq!(before, during, "the state moved before the index");
        write.join().unwrap();
        assert_ne!(before, state());
    });
}

// The time of the start page on a store with a few hundred docs, mails and
// approvals that wait, and more mail that was answered or read long ago. A
// debug build is slow, so the bound is loose: it fails when the page's work
// grows with the whole history.
#[test]
fn the_inbox_stays_fast_with_hundreds_of_docs_mails_and_approvals() {
    let sb = Sandbox::new();
    let data = sb.server_data();
    let sam = person(&sb, &data, "Sam");
    for i in 0..300 {
        let status = if i % 2 == 0 {
            "awaiting_approval"
        } else {
            "draft"
        };
        doc(&data.data, "demo", &format!("plan-{i}"), status, "Text.");
    }
    for i in 0..50 {
        doc(&data.data, "demo", &format!("ask-{i}"), "draft", QUESTION);
    }
    let server = data.start(&sb);
    let ana = server.token.clone();
    let agent = session(&server, &ana, "claude");
    ok(
        &server,
        "POST",
        "/p/demo/rooms",
        &sam,
        json!({"name": "fix", "purpose": "Fix login"}),
    );
    let send = |body: String| {
        let sent = ok(
            &server,
            "POST",
            "/p/demo/mail",
            &sam,
            json!({"room": "fix", "to": ["Ana"], "body": body}),
        );
        sent["id"].as_i64().unwrap()
    };
    for i in 0..2_000 {
        let id = send(match i % 7 {
            0 => format!("Old news {i}: /p/demo/docs/plan-{} is ready", i % 300),
            _ => format!("Old news {i}"),
        });
        ok(
            &server,
            "POST",
            &format!("/p/demo/mail/{id}/read"),
            &ana,
            json!({}),
        );
    }
    for i in 0..250 {
        send(format!("Fresh news {i}"));
        if i < 100 {
            send(format!("Question {i}\n\n{QUESTION}"));
        }
        if i < 50 {
            send(format!("Read /p/demo/docs/ask-{i} and answer there"));
        }
    }
    for i in 0..300 {
        ok(
            &server,
            "POST",
            "/p/demo/approvals",
            &agent,
            json!({"kind": "step", "subject": format!("deploy {i}")}),
        );
    }
    let mut slowest = Duration::ZERO;
    for path in ["/", "/nav"] {
        let mut took: Vec<Duration> = (0..20)
            .map(|_| {
                let started = Instant::now();
                let (status, _) = page_as(&server, path, &ana);
                assert_eq!(status, 200, "{path}");
                started.elapsed()
            })
            .collect();
        took.sort();
        eprintln!("{path}: median {:?}, slowest {:?}", took[10], took[19]);
        slowest = slowest.max(took[10]);
    }
    assert!(slowest < Duration::from_millis(3000), "{slowest:?}");
}

// A form that the server refuses shows its page again. The sidebar of that
// page has the projects, the count and the state, as on any other page.
#[test]
fn a_refused_form_shows_its_page_with_the_whole_sidebar() {
    let store = Store::new(|_| ());
    let agent = session(&store.server, &store.ana, "claude");
    let asked = store.ask(&agent, json!({"kind": "step", "subject": "deploy"}));
    store.ask(&agent, json!({"kind": "step", "subject": "restart"}));
    let made = |path: &str, body: Value| {
        let made = ok(&store.server, "POST", path, &store.ana, body);
        made["id"].as_i64().unwrap()
    };
    let task = made("/p/demo/tasks", json!({"title": "Fix login"}));
    let run = made("/runs", json!({"project": "demo", "prompt": "Fix login"}));
    let item = made(
        "/feedback",
        json!({"kind": "bug", "title": "The count is late", "body": "By a minute"}),
    );
    let sessions = ok(&store.server, "GET", "/sessions", &store.ana, json!({}));
    let own = sessions[0]["id"].as_str().unwrap();

    let approve = format!("/approvals/{asked}/approve");
    let note = [("name", "plan"), ("text", "Ship it.")];
    let memory = [("text", "Ship it."), ("base", "new")];
    let reopen = format!("/p/demo/tasks/{task}/reopen");
    let stop = format!("/p/demo/runs/{run}/stop");
    let handle = format!("/feedback/{item}/handle");
    let end = format!("/work/sessions/{own}/end");
    // Each of these is right one time, and refused the next.
    let twice: [(&str, &[(&str, &str)]); 5] = [
        (&approve, &[]),
        ("/notes", &note),
        ("/p/demo/memory/plan.md", &memory),
        (&stop, &[]),
        (&handle, &[]),
    ];
    for (path, fields) in twice {
        let (status, text) = store.sent(path, fields);
        assert_eq!(status, 303, "{path}: {text}");
    }
    let refused: [(&str, &[(&str, &str)]); 8] = [
        (&approve, &[("from", "inbox")]),
        (&reopen, &[]),
        ("/notes/plan", &[("text", "Late."), ("base", "stale")]),
        ("/p/demo/mail", &[("room", "fix")]),
        ("/p/demo/mail/rooms/fix/log", &[("kind", "none")]),
        ("/u/installs/none", &[("on", "yes")]),
        ("/notifications/settings", &[("mail", "sometimes")]),
        (&end, &[("confirm", "none")]),
    ];
    for (path, fields) in twice.into_iter().chain(refused) {
        let (status, html) = store.sent(path, fields);
        assert!((400..500).contains(&status), "{path}: {status}");
        let side = &html[html.find(r#"id="ag_side-projects""#).expect(&html)..];
        let side = &side[..side.find("</ul>").unwrap()];
        assert!(side.contains(r#"href="/p/demo""#), "{path}: {side}");
        assert_eq!(count_of(&html, "approvals"), Some("1"), "{path}");
        let state = store.side(&store.ana)["state"].clone();
        let state = format!(r#"data-state="{}""#, state.as_str().unwrap());
        assert!(html.contains(&state), "{path}: {state}");
    }
}
