// A person's notes on the ag server: `ag note` and the API routes under
// `/api/v1/u/notes`. Each person reads and writes their own notes only, and
// an agent session reads only the notes its person referenced in it.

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
    ok(&sb.az("dev", &cwd, &["tags", "add", "work", "Work things"]));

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

    // An agent session started with Ana's token reaches no note she has not
    // referenced in it, and writes none.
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
    let (status, listed) = api(&server, &agent, "GET", "/u/notes", None);
    assert_eq!(status, 200);
    assert_eq!(listed["notes"].as_array().unwrap().len(), 0);
    let (status, _) = api(&server, &agent, "GET", "/u/notes?q=plan", None);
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
fn a_notes_tags_follow_the_tag_list() {
    let sb = Sandbox::new();
    let server = sb.server();
    sb.connect(&server, "dev");
    let cwd = sb.root.clone();
    ok(&sb.az(
        "dev",
        &cwd,
        &["tags", "add", "#MacOS", "Apple's desktop system"],
    ));

    // A name that is not a tag is refused, with the closest one.
    let refused = sb.az_input(
        "dev",
        &cwd,
        &["note", "add", "setup", "-"],
        "---\ntags: macoss\n---\nx\n",
    );
    assert!(
        stderr(&refused).contains("#macos is the closest one"),
        "{}",
        stderr(&refused)
    );

    // An alias, or a tag written another way, is saved as the tag it means.
    ok(&sb.az("dev", &cwd, &["tags", "alias", "osx", "macos"]));
    ok(&sb.az_input(
        "dev",
        &cwd,
        &["note", "add", "setup", "-"],
        "---\ntags: [OSX]\n---\nInstall brew first.\n",
    ));
    ok(&sb.az_input("dev", &cwd, &["note", "add", "other", "-"], "Brew tea.\n"));
    let shown = ok(&sb.az("dev", &cwd, &["note", "show", "setup"]));
    assert!(shown.contains("tags: [macos]"), "{shown}");

    // `#tag` in a search filters by the tag, and an alias finds it too.
    let found = ok(&sb.az("dev", &cwd, &["note", "search", "#osx"]));
    assert!(found.starts_with("setup"), "{found}");
    assert!(!found.contains("other"), "{found}");
    let found = ok(&sb.az("dev", &cwd, &["note", "search", "brew #MacOS"]));
    assert!(
        found.starts_with("setup") && !found.contains("other"),
        "{found}"
    );
    let listed = ok(&sb.az("dev", &cwd, &["note", "list", "--tag", "osx"]));
    assert!(
        listed.contains("setup") && !listed.contains("other"),
        "{listed}"
    );

    // A rename of the tag moves it in the note too, and counts only your own.
    let token = person(&sb, &server, "bea");
    let (status, _) = api(
        &server,
        &token,
        "PUT",
        "/u/notes/hers",
        Some(serde_json::json!({ "text": "---\ntags: macos\n---\nHers.\n" })),
    );
    assert_eq!(status, 201);
    let renamed = ok(&sb.az("dev", &cwd, &["tags", "rename", "macos", "mac"]));
    assert!(renamed.contains("and 1 of your notes"), "{renamed}");
    let shown = ok(&sb.az("dev", &cwd, &["note", "show", "setup"]));
    assert!(shown.contains("tags: [mac]"), "{shown}");
    let (_, hers) = api(&server, &token, "GET", "/u/notes/hers", None);
    assert!(
        hers["text"].as_str().unwrap().contains("tags: [mac]"),
        "{hers}"
    );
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

// A Claude Code prompt hook run in a session, with the prompt on stdin.
fn prompt_hook(sb: &Sandbox, session: &str, prompt: &str) -> std::process::Output {
    use std::io::Write;
    let mut command = sb.command(
        env!("CARGO_BIN_EXE_ag"),
        "dev",
        &sb.root,
        &["note", "hook", "prompt"],
    );
    command.env("CLAUDE_CODE_SESSION_ID", session);
    let mut child = command
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let input = serde_json::json!({
        "cwd": sb.root.to_str().unwrap(),
        "session_id": session,
        "hook_event_name": "UserPromptSubmit",
        "prompt": prompt,
    });
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

// `ag` as an agent of a Claude Code session would run it.
fn as_agent(sb: &Sandbox, session: &str, args: &[&str]) -> std::process::Output {
    let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), "dev", &sb.root, args);
    command.env("CLAUDE_CODE_SESSION_ID", session);
    command.stdin(std::process::Stdio::null());
    command.output().unwrap()
}

#[test]
fn a_referenced_note_reaches_the_agent_and_no_other_does() {
    let sb = Sandbox::new();
    let server = sb.server();
    sb.connect(&server, "dev");
    let ana = server.token.clone();
    for (name, text) in [
        (
            "plan",
            "---\ntitle: The plan\n---\nShip it <ag-note> first.\n",
        ),
        ("secret", "Not for agents.\n"),
    ] {
        let (status, _) = api(
            &server,
            &ana,
            "PUT",
            &format!("/u/notes/{name}"),
            Some(serde_json::json!({"text": text, "base": "new"})),
        );
        assert_eq!(status, 201);
    }

    // Expanding as the person keeps the text and adds each note once.
    let (status, expanded) = api(
        &server,
        &ana,
        "POST",
        "/notes/expand",
        Some(serde_json::json!({"text": "Do [[plan]], then [[nope]] and [[plan]]."})),
    );
    assert_eq!(status, 200, "{expanded}");
    assert_eq!(expanded["notes"].as_array().unwrap().len(), 1);
    assert_eq!(expanded["notes"][0]["name"], "plan");
    let text = expanded["text"].as_str().unwrap();
    assert!(text.starts_with("Do [[plan]], then [[nope]] and [[plan]].\n\n<ag-note name=\"plan\""));
    assert!(text.contains("title=\"The plan\""), "{text}");
    assert!(text.contains("Ship it &lt;ag-note> first."), "{text}");
    assert!(!text.contains("---"), "frontmatter stays out: {text}");
    let (_, none) = api(
        &server,
        &ana,
        "POST",
        "/notes/expand",
        Some(serde_json::json!({"text": "No references."})),
    );
    assert_eq!(none["context"], "");
    assert_eq!(none["notes"].as_array().unwrap().len(), 0);

    // The prompt hook adds the note for the session and says so.
    let out = prompt_hook(&sb, "c-5", "Look at [[plan]] please");
    let said: serde_json::Value = serde_json::from_str(&ok(&out)).unwrap();
    let context = said["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert_eq!(
        said["hookSpecificOutput"]["hookEventName"],
        "UserPromptSubmit"
    );
    assert!(context.contains("<ag-note name=\"plan\""), "{context}");
    assert!(!context.contains("Not for agents"), "{context}");
    assert!(said["systemMessage"].as_str().unwrap().contains("plan"));
    // A prompt with no reference gets nothing.
    assert_eq!(ok(&prompt_hook(&sb, "c-5", "Nothing here")), "");

    // That session may read the note again, and only that note.
    assert!(ok(&as_agent(&sb, "c-5", &["note", "show", "plan"])).contains("Ship it"));
    let refused = as_agent(&sb, "c-5", &["note", "show", "secret"]);
    assert!(!refused.status.success());
    assert!(!stdout(&refused).contains("Not for agents"));
    let listed = ok(&as_agent(&sb, "c-5", &["note"]));
    assert!(
        listed.contains("plan") && !listed.contains("secret"),
        "{listed}"
    );
    // Another session of the same agent reaches none of it.
    let other = as_agent(&sb, "c-6", &["note", "show", "plan"]);
    assert!(!other.status.success());

    // An MCP session of the same agent on the same machine reads it too.
    let mcp = format!("{}/mcp?machine=dev", server.base);
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {ana}"));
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
    let call = |tool: &str, args: serde_json::Value| {
        let mut answered = post(
            Some(&session),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        );
        let text = answered.body_mut().read_to_string().unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["result"].clone()
    };
    let read = call("read_note", serde_json::json!({"name": "plan"}));
    assert_eq!(read["structuredContent"]["name"], "plan", "{read}");
    let refused = call("read_note", serde_json::json!({"name": "secret"}));
    assert_eq!(refused["isError"], true, "{refused}");
    assert!(!refused.to_string().contains("Not for agents"));
    let listed = call("list_notes", serde_json::json!({}));
    let names: Vec<&str> = listed["structuredContent"]["notes"]
        .as_array()
        .unwrap()
        .iter()
        .map(|n| n["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["plan"]);

    // The person sees the grant and the reads on the admin page.
    let (_, admin) = server.get("/admin");
    assert!(admin.contains("note.grant"), "the grant is listed");
    assert!(admin.contains("note.read"), "the reads are listed");
}

// An MCP session of Claude Code on the machine dev, and a way to call its
// tools: each answer's `result`.
fn mcp_tools(
    server: &TestServer,
    token: &str,
) -> impl Fn(&str, serde_json::Value) -> serde_json::Value {
    let mcp = format!("{}/mcp?machine=dev", server.base);
    let token = token.to_string();
    let post = move |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Authorization", format!("Bearer {token}"));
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
    move |tool: &str, args: serde_json::Value| {
        let mut answered = post(
            Some(&session),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        );
        let text = answered.body_mut().read_to_string().unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        value["result"].clone()
    }
}

#[test]
fn an_agent_proposes_and_its_person_accepts_or_declines() {
    let sb = Sandbox::new();
    let server = sb.app_server();
    sb.connect(&server, "dev");
    let cwd = sb.root.clone();
    let ana = server.token.clone();
    for (name, text) in [("plan", "Ship it soon.\n"), ("secret", "Not for agents.\n")] {
        let (status, _) = api(
            &server,
            &ana,
            "PUT",
            &format!("/u/notes/{name}"),
            Some(serde_json::json!({"text": text, "base": "new"})),
        );
        assert_eq!(status, 201);
    }
    // The prompt references plan, so this session may read it and propose.
    ok(&prompt_hook(&sb, "c-7", "Tighten [[plan]]"));
    let call = mcp_tools(&server, &ana);
    let read = call("read_note", serde_json::json!({"name": "plan"}));
    let base = read["structuredContent"]["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let proposed = call(
        "propose_note_revision",
        serde_json::json!({"project": "app", "name": "plan", "text": "Ship it today.\n",
            "base": base, "reason": "Sharper"}),
    );
    assert_ne!(proposed["isError"], true, "{proposed}");
    let revision = proposed["structuredContent"]["id"].as_i64().unwrap();
    let approval = proposed["structuredContent"]["approval"].as_i64().unwrap();
    let new = call(
        "propose_note",
        serde_json::json!({"project": "app", "name": "idea", "text": "A new idea.\n",
            "reason": "Ana asked to keep it"}),
    );
    assert_ne!(new["isError"], true, "{new}");
    let new_id = new["structuredContent"]["id"].as_i64().unwrap();
    // A note the session may not read is not proposed to.
    let refused = call(
        "propose_note_revision",
        serde_json::json!({"project": "app", "name": "secret", "text": "Mine now.\n",
            "base": base, "reason": "x"}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    // The agent never writes the note itself.
    assert_eq!(
        ok(&sb.az("dev", &cwd, &["note", "show", "plan"])),
        "Ship it soon."
    );

    // Ana sees both, with a word diff.
    let listed = ok(&sb.az("dev", &cwd, &["note", "proposals"]));
    assert!(
        listed.contains("plan") && listed.contains("idea (new)"),
        "{listed}"
    );
    let shown = ok(&sb.az("dev", &cwd, &["note", "proposal", &revision.to_string()]));
    assert!(shown.contains("[-soon.-]{+today.+}"), "{shown}");
    let page = server.get(&format!("/approvals/{approval}")).1;
    assert!(page.contains("<del>soon.</del><ins>today.</ins>"), "{page}");
    assert!(page.contains("Edit, then accept"), "{page}");
    let via_approvals = ok(&sb.az(
        "dev",
        &cwd,
        &[
            "approvals",
            "show",
            &approval.to_string(),
            "--project",
            "app",
        ],
    ));
    assert!(via_approvals.contains("[-soon.-]"), "{via_approvals}");

    // Bea reads the project, but sees nothing of Ana's notes.
    let bea = person(&sb, &server, "bea");
    let (_, theirs) = api(&server, &bea, "GET", "/approvals?state=all", None);
    assert!(
        theirs
            .as_array()
            .unwrap()
            .iter()
            .all(|a| a["kind"] != "note"),
        "{theirs}"
    );
    let (status, _) = api(
        &server,
        &bea,
        "GET",
        &format!("/p/app/approvals/{approval}"),
        None,
    );
    assert_eq!(status, 404);
    let (status, _) = api(
        &server,
        &bea,
        "GET",
        &format!("/u/note-proposals/{revision}"),
        None,
    );
    assert_ne!(status, 200);
    let (status, _) = api(
        &server,
        &bea,
        "POST",
        &format!("/p/app/approvals/{approval}/approve"),
        Some(serde_json::json!({})),
    );
    assert_ne!(status, 200);

    // The agent may not accept its own proposal.
    let own = as_agent(&sb, "c-7", &["note", "accept", &revision.to_string()]);
    assert!(!own.status.success());

    // Ana changes the note meanwhile, so accepting needs her confirm.
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/plan",
        Some(serde_json::json!({"text": "Ship it soon, really.\n", "base": base})),
    );
    assert_eq!(status, 200);
    let stale = sb.az("dev", &cwd, &["note", "accept", &revision.to_string()]);
    assert!(!stale.status.success());
    assert!(
        stderr(&stale).contains("changed since"),
        "{}",
        stderr(&stale)
    );
    let accepted = ok(&sb.az(
        "dev",
        &cwd,
        &["note", "accept", &revision.to_string(), "--yes"],
    ));
    assert!(accepted.contains("accepted"), "{accepted}");
    assert_eq!(
        ok(&sb.az("dev", &cwd, &["note", "show", "plan"])),
        "Ship it today."
    );
    let history = ok(&sb.az("dev", &cwd, &["note", "history", "plan"]));
    assert!(
        history.lines().next().unwrap().contains("accepted by"),
        "{history}"
    );

    // Declining the new note writes nothing.
    ok(&sb.az("dev", &cwd, &["note", "decline", &new_id.to_string()]));
    assert!(
        !sb.az("dev", &cwd, &["note", "show", "idea"])
            .status
            .success()
    );
    assert!(ok(&sb.az("dev", &cwd, &["note", "proposals"])).contains("no open proposals"));
    let all = ok(&sb.az("dev", &cwd, &["note", "proposals", "--all"]));
    assert!(
        all.contains("accepted") && all.contains("declined"),
        "{all}"
    );

    // On the approvals page, Ana edits a proposal before accepting it.
    let read = call("read_note", serde_json::json!({"name": "plan"}));
    let again = call(
        "propose_note_revision",
        serde_json::json!({"project": "app", "name": "plan", "text": "Ship it now.\n",
            "base": read["structuredContent"]["revision"], "reason": "Sooner"}),
    );
    let asked = again["structuredContent"]["approval"].as_i64().unwrap();
    assert_eq!(
        server.post(
            &format!("/approvals/{asked}/edit"),
            &[("text", "Ship it at noon.\r\n"), ("note", "")]
        ),
        303
    );
    assert_eq!(
        ok(&sb.az("dev", &cwd, &["note", "show", "plan"])),
        "Ship it at noon."
    );
    let all = ok(&sb.az("dev", &cwd, &["note", "proposals", "--all"]));
    assert!(
        all.lines()
            .any(|l| l.contains("Sooner") && l.contains("accepted")),
        "{all}"
    );
}

// A web page with another person's token: its status and its text.
fn page_as(server: &TestServer, token: &str, path: &str) -> (u16, String) {
    let request = ureq::http::Request::builder()
        .method("GET")
        .uri(format!("{}{path}", server.base))
        .header("Authorization", format!("Bearer {token}"))
        .body(String::new())
        .unwrap();
    let mut response = http().run(request).unwrap();
    let status = response.status().as_u16();
    (
        status,
        response.body_mut().read_to_string().unwrap_or_default(),
    )
}

#[test]
fn the_notes_pages_list_show_add_and_edit_notes() {
    let sb = Sandbox::new();
    let server = sb.app_server();
    sb.connect(&server, "dev");
    let cwd = sb.root.clone();
    let ana = server.token.clone();

    // An empty list says how to add one, and the sidebar links to it.
    let (status, empty) = server.get("/notes");
    assert_eq!(status, 200);
    assert!(empty.contains("No notes yet"), "{empty}");
    assert!(
        empty.contains(r#"href="/notes" title="Notes (G N)""#),
        "{empty}"
    );

    // Quick capture: the form's fields become the note's frontmatter.
    assert_eq!(
        server.post(
            "/notes",
            &[
                ("name", "review-prompt"),
                ("title", "Review prompt"),
                ("source", "https://x.com/someone/status/1"),
                ("tags", ""),
                ("text", "Review this diff as a senior engineer would.\r\n"),
            ]
        ),
        303
    );
    let shown = ok(&sb.az("dev", &cwd, &["note", "show", "review-prompt"]));
    assert_eq!(
        shown,
        "---\ntitle: Review prompt\nsource: https://x.com/someone/status/1\n---\nReview this diff as a senior engineer would."
    );
    // The same name again is refused, and the form keeps what was sent.
    let again = server.post(
        "/notes",
        &[("name", "review-prompt"), ("text", "Other words.\n")],
    );
    assert_eq!(again, 400);
    // A form from another site writes nothing.
    assert_eq!(
        server.post_from(
            "https://evil.example",
            "/notes",
            &[("name", "x"), ("text", "y")]
        ),
        403
    );
    // Times are to the second, so the second note comes a second later.
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/standup",
        Some(
            serde_json::json!({"text": "---\nsource: Team wiki\n---\nWhat moved, what is stuck.\n", "base": "new"}),
        ),
    );
    assert_eq!(status, 201);

    // The list, the last changed first, with titles, sources and the reference.
    let list = server.get("/notes").1;
    assert!(list.contains("Review prompt"), "{list}");
    assert!(list.contains("[[review-prompt]]"), "{list}");
    assert!(list.contains("Team wiki"), "{list}");
    assert!(
        list.find("<code>[[standup]]").unwrap() < list.find("<code>[[review-prompt]]").unwrap(),
        "{list}"
    );
    // A search finds by the words of the text.
    let found = server.get("/notes?q=senior").1;
    assert!(found.contains("<code>[[review-prompt]]"), "{found}");
    assert!(!found.contains("[[standup]]"), "{found}");

    // The note's page: the text, the source as a link, Copy and the history.
    let (status, page) = server.get("/notes/review-prompt");
    assert_eq!(status, 200);
    assert!(page.contains("senior engineer"), "{page}");
    assert!(
        page.contains(r#"href="https://x.com/someone/status/1""#),
        "{page}"
    );
    assert!(
        page.contains(r#"data-copy-text="[[review-prompt]]""#),
        "{page}"
    );
    assert!(page.contains("Copy reference"), "{page}");
    assert!(page.contains("created by"), "{page}");
    let base = page
        .split(r#"name="base" value=""#)
        .nth(1)
        .and_then(|rest| rest.split('"').next())
        .unwrap()
        .to_string();

    // The edit form writes a new version against the one it opened with.
    let edited = "---\ntitle: Review prompt\n---\nReview this diff closely.\n";
    assert_eq!(
        server.post(
            "/notes/review-prompt",
            &[("text", edited), ("base", base.as_str())]
        ),
        303
    );
    assert_eq!(
        ok(&sb.az("dev", &cwd, &["note", "show", "review-prompt"])),
        edited.trim_end()
    );
    // A form opened before that save is refused, and nothing is overwritten.
    assert_eq!(
        server.post(
            "/notes/review-prompt",
            &[("text", "Stale words.\n"), ("base", base.as_str())]
        ),
        409
    );
    // A past version opens from the history, ready to save again.
    let history = ok(&sb.az("dev", &cwd, &["note", "history", "review-prompt"]));
    let first = history
        .lines()
        .last()
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let (status, old) = server.get(&format!("/notes/review-prompt?at={first}"));
    assert_eq!(status, 200);
    assert!(old.contains("senior engineer"), "{old}");
    assert!(old.contains("Restore this version"), "{old}");

    // A renamed note's old name leads to its page.
    ok(&sb.az(
        "dev",
        &cwd,
        &["note", "rename", "review-prompt", "pr-review"],
    ));
    let (status, headers, _) = server.fetch("/notes/review-prompt");
    assert_eq!(status, 303, "{headers:?}");
    assert!(
        headers
            .iter()
            .any(|(k, v)| k == "location" && v == "/notes/pr-review"),
        "{headers:?}"
    );

    // The palette's Notes chip searches the person's notes; All leaves them out.
    let (_, chip) = server.get("/search/results?q=closely&kind=notes");
    assert!(chip.contains("/notes/pr-review"), "{chip}");
    let (_, all) = server.get("/search/results?q=closely");
    assert!(!all.contains("/notes/pr-review"), "{all}");

    // Another person sees none of Ana's notes, on any page.
    let bea = person(&sb, &server, "bea");
    let (status, theirs) = page_as(&server, &bea, "/notes");
    assert_eq!(status, 200);
    assert!(theirs.contains("No notes yet"), "{theirs}");
    assert_eq!(page_as(&server, &bea, "/notes/pr-review").0, 404);
    let (_, searched) = page_as(&server, &bea, "/search/results?q=closely&kind=notes");
    assert!(!searched.contains("pr-review"), "{searched}");
}

#[test]
fn a_persons_message_carries_a_copy_of_the_notes_it_references() {
    let sb = Sandbox::new();
    let server = sb.app_server();
    sb.connect(&server, "dev");
    let ana = server.token.clone();
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/review-prompt",
        Some(serde_json::json!({
            "text": "---\ntitle: Review prompt\nsource: https://x.com/someone/status/1\n---\nReview this diff closely.\n",
            "base": "new"
        })),
    );
    assert_eq!(status, 201);
    let (_, started) = api(
        &server,
        &ana,
        "POST",
        "/sessions",
        Some(serde_json::json!({"agent": "codex", "machine": "dev"})),
    );
    let codex = started["token"].as_str().unwrap().to_string();
    assert_eq!(
        api(
            &server,
            &codex,
            "PUT",
            "/p/app/agents/codex",
            Some(serde_json::json!({}))
        )
        .0,
        200
    );
    let (status, room) = api(
        &server,
        &ana,
        "POST",
        "/p/app/rooms",
        Some(serde_json::json!({"name": "fix", "purpose": "Fix login", "members": ["@codex"]})),
    );
    assert_eq!(status, 201, "{room}");

    // Ana's message keeps the reference as typed and carries the note's text.
    let (status, sent) = api(
        &server,
        &ana,
        "POST",
        "/p/app/mail",
        Some(
            serde_json::json!({"to": ["@codex"], "body": "Use [[review-prompt]] on the login fix."}),
        ),
    );
    assert_eq!(status, 201, "{sent}");
    let id = sent["id"].as_i64().unwrap();
    assert_eq!(sent["body"], "Use [[review-prompt]] on the login fix.");
    // Changing the note later does not change what the message carries.
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/review-prompt",
        Some(
            serde_json::json!({"text": "---\ntitle: Review prompt\n---\nChanged after sending.\n"}),
        ),
    );
    assert_eq!(status, 200);
    let (status, opened) = api(
        &server,
        &codex,
        "POST",
        &format!("/p/app/mail/{id}/read"),
        Some(serde_json::json!({})),
    );
    assert_eq!(status, 200, "{opened}");
    let text = opened["text"].as_str().unwrap();
    assert!(text.contains("<ag-note name=\"review-prompt\""), "{text}");
    assert!(text.contains("title=\"Review prompt\""), "{text}");
    assert!(text.contains("Review this diff closely."), "{text}");
    assert!(!text.contains("Changed after sending"), "{text}");
    assert!(!text.contains("---"), "frontmatter stays out: {text}");
    assert_eq!(opened["notes"][0]["name"], "review-prompt");

    // An agent's message with a reference goes as typed, with no note.
    let (status, from_agent) = api(
        &server,
        &codex,
        "POST",
        "/p/app/mail",
        Some(serde_json::json!({"to": ["Ana"], "body": "Did you mean [[review-prompt]]?"})),
    );
    assert_eq!(status, 201, "{from_agent}");
    let agent_id = from_agent["id"].as_i64().unwrap();
    let (_, read) = api(
        &server,
        &ana,
        "POST",
        &format!("/p/app/mail/{agent_id}/read"),
        Some(serde_json::json!({})),
    );
    assert!(
        !read["text"].as_str().unwrap().contains("<ag-note"),
        "{read}"
    );
    assert!(read.get("notes").is_none(), "{read}");

    // A reply carries the note as it is now.
    let (status, reply) = api(
        &server,
        &ana,
        "POST",
        &format!("/p/app/mail/{agent_id}/reply"),
        Some(serde_json::json!({"body": "Yes, [[review-prompt]]."})),
    );
    assert_eq!(status, 201, "{reply}");
    let reply_id = reply["id"].as_i64().unwrap();
    let (_, read) = api(
        &server,
        &codex,
        "POST",
        &format!("/p/app/mail/{reply_id}/read"),
        Some(serde_json::json!({})),
    );
    assert!(
        read["text"]
            .as_str()
            .unwrap()
            .contains("Changed after sending"),
        "{read}"
    );

    // The reading view shows the copy as a chip that opens its text.
    let (status, page) = server.get(&format!("/p/app/mail?m={id}"));
    assert_eq!(status, 200);
    assert!(page.contains(r#"class="mail-note""#), "{page}");
    assert!(
        page.contains("<code>[[review-prompt]]</code> Review prompt"),
        "{page}"
    );
    assert!(page.contains("Review this diff closely."), "{page}");

    // Writing in the browser copies the note too.
    assert_eq!(
        server.post(
            "/p/app/mail",
            &[
                ("room", "fix"),
                ("to", "@codex"),
                ("body", "Again: [[review-prompt]]")
            ]
        ),
        303
    );
    let (_, inbox) = api(&server, &codex, "GET", "/p/app/mail?unread=true", None);
    let newest = inbox.as_array().unwrap().last().unwrap()["message"]["id"]
        .as_i64()
        .unwrap();
    let (_, read) = api(
        &server,
        &codex,
        "POST",
        &format!("/p/app/mail/{newest}/read"),
        Some(serde_json::json!({})),
    );
    assert!(
        read["text"]
            .as_str()
            .unwrap()
            .contains("<ag-note name=\"review-prompt\""),
        "{read}"
    );

    // Typing [[ in a compose box offers the person's own notes.
    let (status, offered) = server.get("/suggest/notes?q=rev");
    assert_eq!(status, 200);
    assert!(offered.contains(r#""name":"review-prompt""#), "{offered}");
    let (_, by_title) = server.get("/suggest/notes?q=prompt");
    assert!(by_title.contains("review-prompt"), "{by_title}");
    let bea = person(&sb, &server, "bea");
    let (_, theirs) = page_as(&server, &bea, "/suggest/notes?q=rev");
    assert!(!theirs.contains("review-prompt"), "{theirs}");
    assert_eq!(page_as(&server, &codex, "/suggest/notes?q=rev").0, 403);
}

#[test]
fn a_persons_doc_comment_and_reply_carry_a_copy_of_the_notes_they_reference() {
    let sb = Sandbox::new();
    let server = sb.app_server();
    sb.connect(&server, "dev");
    let ana = server.token.clone();
    let doc = server.data.join("projects/app/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(&doc, "---\ntitle: Plan\nstatus: draft\n---\n\nShip it.\n").unwrap();
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/review-prompt",
        Some(serde_json::json!({
            "text": "---\ntitle: Review prompt\n---\nRead the tests first.\n",
            "base": "new"
        })),
    );
    assert_eq!(status, 201);
    let (_, started) = api(
        &server,
        &ana,
        "POST",
        "/sessions",
        Some(serde_json::json!({"agent": "claude", "machine": "dev"})),
    );
    let agent = started["token"].as_str().unwrap().to_string();

    // A comment written in the web console carries the note.
    assert_eq!(
        server.post(
            "/p/app/docs/plan",
            &[
                ("quote", "Ship it."),
                ("body", "Review it as [[review-prompt]] says.")
            ]
        ),
        303
    );
    // So does one Ana writes through the API.
    let (status, added) = api(
        &server,
        &ana,
        "POST",
        "/p/app/docs/plan/comments",
        Some(serde_json::json!({"quote": "Ship it.", "body": "And [[review-prompt]] here."})),
    );
    assert_eq!(status, 201, "{added}");
    let second = added["id"].as_str().unwrap().to_string();

    // A later change to the note leaves the copies as they were.
    let (status, _) = api(
        &server,
        &ana,
        "PUT",
        "/u/notes/review-prompt",
        Some(serde_json::json!({"text": "---\ntitle: Review prompt\n---\nChanged later.\n"})),
    );
    assert_eq!(status, 200);
    let (_, listed) = api(&server, &agent, "GET", "/p/app/docs/plan/comments", None);
    let threads = listed["threads"].as_array().unwrap();
    assert_eq!(threads.len(), 2, "{listed}");
    for thread in threads {
        let note = &thread["notes"][0];
        assert_eq!(note["name"], "review-prompt", "{thread}");
        assert_eq!(note["owner"], "Ana");
        assert_eq!(note["text"], "Read the tests first.\n");
    }
    let first = threads.iter().find(|t| t["id"] != second.as_str()).unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();

    // An agent's reply goes as typed; Ana's reply in the console copies the
    // note as it is now.
    let (status, _) = api(
        &server,
        &agent,
        "POST",
        &format!("/p/app/docs/plan/comments/{first}/replies"),
        Some(serde_json::json!({"status": "addressed", "body": "Done, per [[review-prompt]]."})),
    );
    assert_eq!(status, 201);
    assert_eq!(
        server.post(
            "/p/app/docs/plan/reply",
            &[
                ("to", first.as_str()),
                ("body", "Check [[review-prompt]] again.")
            ]
        ),
        303
    );
    // Editing the second comment's text drops the note it no longer names.
    assert_eq!(
        server.post(
            &format!("/p/app/docs/plan/comment/{second}/edit"),
            &[("body", "Never mind.")]
        ),
        303
    );
    let (_, listed) = api(&server, &agent, "GET", "/p/app/docs/plan/comments", None);
    let thread = |id: &str| {
        listed["threads"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap()
            .clone()
    };
    let replies = thread(&first)["replies"].clone();
    assert!(replies[0].get("notes").is_none(), "{replies}");
    assert_eq!(
        replies[1]["notes"][0]["text"], "Changed later.\n",
        "{replies}"
    );
    assert!(thread(&second).get("notes").is_none(), "{listed}");

    // The agent's `ag comments` shows the copies as envelopes.
    let shown = ok(&sb.az("dev", &sb.root, &["comments", "plan", "--project", "app"]));
    assert!(shown.contains("<ag-note name=\"review-prompt\""), "{shown}");
    assert!(shown.contains("Read the tests first."), "{shown}");
    assert!(shown.contains("Changed later."), "{shown}");

    // The doc page shows them as chips.
    let (status, page) = server.get("/p/app/docs/plan");
    assert_eq!(status, 200);
    assert!(page.contains(r#"class="mail-note""#), "{page}");
    assert!(page.contains("copied when this was written"), "{page}");
}
