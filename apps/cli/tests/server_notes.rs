// A person's notes on the ag server: `ag note` and the API routes under
// `/api/v1/u/notes`. Each person reads and writes their own notes only, and
// an agent session's token reaches none.

mod common;

use common::*;

fn ok(out: &std::process::Output) -> String {
    assert_ok(out);
    stdout(out)
}

fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into()
}

// An API call with a bearer token: its status and its JSON.
fn api(
    server: &TestServer,
    token: &str,
    method: &str,
    path: &str,
    body: Option<serde_json::Value>,
) -> (u16, serde_json::Value) {
    let mut request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{}/api/v1{path}", server.base))
        .header("Authorization", format!("Bearer {token}"));
    if body.is_some() {
        request = request.header("Content-Type", "application/json");
    }
    let request = request
        .body(body.map(|b| b.to_string()).unwrap_or_default())
        .unwrap();
    let mut response = http().run(request).unwrap();
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap_or_default();
    (status, serde_json::from_str(&text).unwrap_or_default())
}

// A second person on the server, and their token.
fn person(sb: &Sandbox, server: &TestServer, name: &str) -> String {
    let added = sb.server_cmd(&server.data, &["person", "add", name]);
    assert_ok(&added);
    stdout(&added).lines().nth(1).unwrap().to_string()
}

#[test]
fn ag_note_writes_lists_searches_and_shows_your_notes() {
    let sb = Sandbox::new();
    let server = sb.server();
    sb.connect(&server, "dev");
    let cwd = sb.root.clone();
    assert!(ok(&sb.az("dev", &cwd, &["note"])).contains("no notes yet"));

    let wrote = ok(&sb.az_input(
        "dev",
        &cwd,
        &[
            "note",
            "add",
            "standup",
            "-",
            "--title",
            "Standup ideas",
            "--tag",
            "work",
        ],
        "Keep it to fifteen minutes.\n",
    ));
    assert!(wrote.starts_with("wrote standup"), "{wrote}");
    let shown = ok(&sb.az("dev", &cwd, &["note", "show", "standup"]));
    assert_eq!(
        shown,
        "---\ntitle: Standup ideas\ntags: work\n---\nKeep it to fifteen minutes."
    );
    // A second add of the same name is refused.
    let again = sb.az_input("dev", &cwd, &["note", "add", "standup", "-"], "x\n");
    assert!(!again.status.success());

    ok(&sb.az_input(
        "dev",
        &cwd,
        &["note", "add", "garden", "-"],
        "Plant tulips in autumn.\n",
    ));
    let listed = ok(&sb.az("dev", &cwd, &["note", "list"]));
    assert!(listed.contains("standup  Standup ideas  #work"), "{listed}");
    assert!(listed.contains("garden"), "{listed}");
    let tagged = ok(&sb.az("dev", &cwd, &["note", "list", "--tag", "work"]));
    assert!(!tagged.contains("garden"), "{tagged}");
    let found = ok(&sb.az("dev", &cwd, &["note", "search", "tulips"]));
    assert!(found.starts_with("garden"), "{found}");

    // A bad name is refused before anything reaches the server.
    let bad = sb.az_input("dev", &cwd, &["note", "add", "Big Plan", "-"], "x\n");
    assert!(
        stderr(&bad).contains("is not a note name"),
        "{}",
        stderr(&bad)
    );
    // So is frontmatter that belongs to docs.
    let status = sb.az_input(
        "dev",
        &cwd,
        &["note", "add", "status", "-"],
        "---\nstatus: done\n---\nx\n",
    );
    assert!(
        stderr(&status).contains("that is for docs"),
        "{}",
        stderr(&status)
    );
}

#[test]
fn a_note_keeps_its_history_through_rename_and_removal() {
    let sb = Sandbox::new();
    let server = sb.server();
    sb.connect(&server, "dev");
    let cwd = sb.root.clone();
    ok(&sb.az_input("dev", &cwd, &["note", "add", "draft", "-"], "One.\n"));
    let renamed = ok(&sb.az("dev", &cwd, &["note", "rename", "draft", "plan"]));
    assert!(renamed.contains("renamed draft to plan"), "{renamed}");
    // The old name still leads to the note.
    assert_eq!(ok(&sb.az("dev", &cwd, &["note", "show", "draft"])), "One.");
    let history = ok(&sb.az("dev", &cwd, &["note", "history", "plan"]));
    let lines: Vec<&str> = history.lines().collect();
    assert_eq!(lines.len(), 2, "{history}");
    assert!(lines[0].contains("note.rename"), "{history}");
    assert!(lines[1].contains("note.create") && lines[1].contains("(as draft)"));
    assert!(lines[1].contains(" UTC "), "{history}");
    let first = lines[1].split(' ').next().unwrap().to_string();

    ok(&sb.az("dev", &cwd, &["note", "rm", "plan"]));
    let gone = sb.az("dev", &cwd, &["note", "show", "plan"]);
    assert!(
        stderr(&gone).contains("ag note restore"),
        "{}",
        stderr(&gone)
    );
    let old = ok(&sb.az("dev", &cwd, &["note", "show", "plan", "--at", &first]));
    assert_eq!(old, "One.");
    ok(&sb.az("dev", &cwd, &["note", "restore", "plan", "--at", &first]));
    assert_eq!(ok(&sb.az("dev", &cwd, &["note", "show", "plan"])), "One.");
    assert!(server.data.join("notes/1/plan/index.md").is_file());
}

#[test]
fn a_persons_notes_are_theirs_alone() {
    let sb = Sandbox::new();
    let server = sb.server();
    let bo = person(&sb, &server, "Bo");
    let ana = server.token.clone();

    let (status, written) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/plan",
        Some(serde_json::json!({"text": "Ana's plan.\n", "base": "new"})),
    );
    assert_eq!(status, 201, "{written}");
    assert_eq!(written["name"], "plan");
    let revision = written["revision"].as_str().unwrap().to_string();

    // Bo sees none of Ana's notes, and writes his own under the same name.
    let (status, _) = api(&server, &bo, "GET", "/u/notes/plan", None);
    assert_eq!(status, 404);
    let (_, listed) = api(&server, &bo, "GET", "/u/notes", None);
    assert_eq!(listed["notes"].as_array().unwrap().len(), 0);
    let (_, hits) = api(&server, &bo, "GET", "/u/notes?q=plan", None);
    assert_eq!(hits["hits"].as_array().unwrap().len(), 0);
    let (status, _) = api(
        &server,
        &bo,
        "PUT",
        "/u/notes/plan",
        Some(serde_json::json!({"text": "Bo's plan.\n", "base": "new"})),
    );
    assert_eq!(status, 201);
    let (_, mine) = api(&server, &ana, "GET", "/u/notes/plan", None);
    assert_eq!(mine["text"], "Ana's plan.\n");

    // A write over a revision that is not the current one is refused.
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/plan",
        Some(serde_json::json!({"text": "x\n", "base": "abc"})),
    );
    assert_eq!(status, 409);
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/plan",
        Some(serde_json::json!({"text": "Better.\n", "base": revision})),
    );
    assert_eq!(status, 200);

    // An agent session started with Ana's token reaches no note.
    let (_, started) = api(
        &server,
        &ana,
        "POST",
        "/sessions",
        Some(serde_json::json!({"agent": "claude", "machine": "dev"})),
    );
    let agent = started["token"].as_str().unwrap().to_string();
    let (status, refused) = api(&server, &agent, "GET", "/u/notes/plan", None);
    assert_eq!(status, 403, "{refused}");
    let (status, _) = api(&server, &agent, "GET", "/u/notes", None);
    assert_eq!(status, 403);
    let (status, _) = api(
        &server,
        &agent,
        "PUT",
        "/u/notes/agent",
        Some(serde_json::json!({"text": "x\n"})),
    );
    assert_eq!(status, 403);

    // A credential is refused, and the answer does not repeat it.
    let (status, refused) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/keys",
        Some(serde_json::json!({"text": "ghp_0123456789abcdefghijklmnopqrstuvwxyz\n"})),
    );
    assert_eq!(status, 400);
    assert!(!refused.to_string().contains("ghp_"), "{refused}");

    // The admin page shows Ana her own note writes and not Bo's.
    let (_, admin) = server.get("/admin");
    assert!(admin.contains("notes/1/plan"), "Ana's own write is listed");
    assert!(!admin.contains("notes/2/"), "Bo's write is not");
}

#[test]
fn the_notes_index_is_built_again_at_start() {
    let sb = Sandbox::new();
    let server = sb.server_seeded(|data| {
        let note = data.join("notes/1/seeded");
        std::fs::create_dir_all(&note).unwrap();
        std::fs::write(note.join("index.md"), "Written by hand.\n").unwrap();
    });
    let (_, listed) = api(&server, &server.token, "GET", "/u/notes", None);
    let names: Vec<&str> = listed["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["seeded"]);
}
