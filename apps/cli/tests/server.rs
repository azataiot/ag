mod common;

use common::{OldStore, Sandbox, field, start};

fn text(out: &std::process::Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

#[test]
fn a_project_gets_a_new_name_on_the_server() {
    let sb = Sandbox::new();
    let data = sb.root.join("server-data");
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data.to_str().unwrap()];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let plan = data.join("projects/alpha/docs/plan");
    std::fs::create_dir_all(&plan).unwrap();
    std::fs::write(plan.join("index.md"), "# Plan\n").unwrap();

    let missing = ag(&["project", "stage", "delta", "gamma"]);
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("no project delta"));
    let unstaged = ag(&["project", "rename", "alpha", "gamma"]);
    assert!(!unstaged.status.success());
    assert!(
        String::from_utf8_lossy(&unstaged.stderr).contains("ag server project stage alpha gamma")
    );

    let staged = text(&ag(&["project", "stage", "alpha", "gamma"]));
    assert!(
        staged.starts_with("staged gamma for alpha: 0 grants"),
        "{staged}"
    );
    let state = text(&ag(&["project", "state", "alpha", "gamma"]));
    assert!(state.contains("rename alpha to gamma: staged"), "{state}");
    assert!(state.contains("folder: at alpha"), "{state}");
    assert!(state.contains("ready to copy: yes"), "{state}");
    assert!(state.contains("ready to rename: yes"), "{state}");

    let index_lock = data.join(".git/index.lock");
    std::fs::write(&index_lock, "").unwrap();
    let stopped = ag(&["project", "rename", "alpha", "gamma"]);
    assert!(!stopped.status.success());
    assert!(String::from_utf8_lossy(&stopped.stderr).contains("committed"));
    let committed = text(&ag(&["project", "state", "alpha", "gamma"]));
    assert!(
        committed.contains("rename alpha to gamma: committed"),
        "{committed}"
    );
    assert!(
        committed.contains("the rename is committed: run `ag server project rename alpha gamma`"),
        "{committed}"
    );
    let refused = ag(&["start", "--listen", "127.0.0.1:0"]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("stopped before its end"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    std::fs::remove_file(&index_lock).unwrap();

    let renamed = text(&ag(&["project", "rename", "alpha", "gamma"]));
    assert!(
        renamed.starts_with("renamed project alpha to gamma: its folder and 0 rows"),
        "{renamed}"
    );
    assert!(renamed.contains("name = \"gamma\""), "{renamed}");
    assert!(data.join("projects/gamma/docs/plan/index.md").is_file());
    assert!(!data.join("projects/alpha").exists());
    let after = text(&ag(&["project", "state", "alpha", "gamma"]));
    assert!(
        after.contains("rename alpha to gamma: not staged"),
        "{after}"
    );
    assert!(after.contains("folder: at gamma"), "{after}");
}

#[test]
fn a_server_gets_people_and_tokens() {
    let sb = Sandbox::new();
    let data = sb.root.join("server-data");
    let data = data.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    let refused = ag(&["person", "list"]);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("ag server init"));
    assert!(text(&ag(&["init"])).contains("ready"));
    assert!(text(&ag(&["init"])).contains("already set up"));

    let added = text(&ag(&["person", "add", "Ana", "--label", "mac"]));
    let token = added.lines().nth(1).unwrap();
    assert!(token.starts_with("agp_") && token.len() == 68, "{added}");
    assert!(!ag(&["person", "add", "ana"]).status.success());
    assert!(text(&ag(&["person", "list"])).starts_with("Ana\tsince "));

    let second = text(&ag(&["token", "add", "Ana"]));
    assert_ne!(second.lines().nth(1).unwrap(), token);
    let tokens = text(&ag(&["token", "list"]));
    assert_eq!(tokens.lines().count(), 2, "{tokens}");
    assert!(
        !tokens.contains(token),
        "a listed token never shows its secret"
    );
    assert!(tokens.contains("1\tAna\tperson\tlive\tmac"), "{tokens}");
    text(&ag(&["token", "revoke", "1"]));
    assert!(text(&ag(&["token", "list"])).contains("1\tAna\tperson\trevoked"));
    assert!(text(&ag(&["sessions"])).contains("no agent sessions"));

    let db = std::fs::read(std::path::Path::new(data).join("server.sqlite")).unwrap();
    assert!(
        !db.windows(token.len()).any(|w| w == token.as_bytes()),
        "the database keeps only digests"
    );
    text(&ag(&["person", "remove", "Ana"]));
    assert!(text(&ag(&["person", "list"])).contains("no people yet"));
}

#[test]
fn the_server_lists_and_finds_docs_from_its_index_and_reindex_reads_hand_edits() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = format!("Bearer {}", added.lines().nth(1).unwrap());
    let old = data_dir.join("projects/demo/docs/old/index.md");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    std::fs::write(&old, "---\ntitle: Old\n---\n\nThe zebra was here first.\n").unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}/api/v1{path}", server.base);
    let get = |path: &str| {
        let mut response = http
            .get(&url(path))
            .header("Authorization", &person)
            .call()
            .unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}");
        json(&mut response)
    };
    let names = |hits: &serde_json::Value| -> Vec<String> {
        hits.as_array()
            .unwrap()
            .iter()
            .map(|h| h["name"].as_str().unwrap().to_string())
            .collect()
    };

    assert_eq!(names(&get("/search?q=zebra")), ["old"], "indexed at start");

    let plan = "---\ntitle: Plan\n---\n\nThe giraffe ships.\n";
    let body = serde_json::json!({"text": plan, "base": "new"}).to_string();
    let request = ureq::http::Request::builder()
        .method("PUT")
        .uri(url("/p/demo/docs/plan"))
        .header("Authorization", &person)
        .header("Content-Type", "application/json")
        .body(body)
        .unwrap();
    let mut created = http.run(request).unwrap();
    assert_eq!(created.status().as_u16(), 201);
    let created = json(&mut created);

    assert_eq!(
        names(&get("/search?q=giraffe")),
        ["plan"],
        "indexed on write"
    );
    let listed = get("/p/demo/docs");
    let docs = listed["docs"].as_array().unwrap();
    let entry = docs.iter().find(|d| d["name"] == "plan").unwrap();
    assert_eq!(entry["title"], "Plan");
    assert_eq!(entry["revision"], created["revision"]);
    assert!(entry["changed_at"].as_i64().unwrap() > 0);
    assert!(docs.iter().any(|d| d["name"] == "old"));

    std::fs::write(&old, "---\ntitle: Old\n---\n\nThe heron moved in.\n").unwrap();
    assert!(
        names(&get("/search?q=heron")).is_empty(),
        "a hand edit waits for a reindex"
    );
    let reindexed = text(&ag(&["reindex"]));
    assert!(reindexed.contains("indexed 2 docs"), "{reindexed}");
    assert_eq!(names(&get("/search?q=heron")), ["old"]);
    assert!(names(&get("/search?q=zebra")).is_empty());
}

#[test]
fn import_docs_copies_what_the_server_lacks_and_names_what_differs() {
    let sb = Sandbox::new();
    let old = OldStore::new(&sb, "mac");
    old.file("projects/demo/docs/plan/index.md", "# Plan\n\nShip it.\n")
        .file("projects/demo/docs/plan/comments/c1.md", "a comment\n")
        .file("projects/demo/docs/same/index.md", "# Same\n")
        .file("projects/demo/docs/edited/index.md", "# Store's\n")
        .file("user/docs/mine/index.md", "# Mine\n")
        .commit();
    let store = old.root.clone();
    let write = |root: &std::path::Path, rel: &str, body: &str| {
        let at = root.join(rel);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, body).unwrap();
    };
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    text(&sb.az("host", &sb.root, &["server", "--data", data, "init"]));
    write(&data_dir, "projects/demo/docs/same/index.md", "# Same\n");
    write(
        &data_dir,
        "projects/demo/docs/edited/index.md",
        "# Server's\n",
    );
    let from = store.to_str().unwrap();
    let said = text(&sb.az(
        "host",
        &sb.root,
        &["server", "--data", data, "import", "--from", from, "--docs"],
    ));
    assert!(said.contains("copied 2 docs"), "{said}");
    assert!(
        said.contains("demo/plan") && said.contains("user/mine"),
        "{said}"
    );
    assert!(said.contains("1 docs are already on the server"), "{said}");
    assert!(
        said.contains("demo/edited is on the server at another revision"),
        "{said}"
    );
    assert!(
        data_dir
            .join("projects/demo/docs/plan/comments/c1.md")
            .is_file()
    );
    assert!(data_dir.join("user/docs/mine/index.md").is_file());
    assert_eq!(
        std::fs::read_to_string(data_dir.join("projects/demo/docs/edited/index.md")).unwrap(),
        "# Server's\n"
    );
    let again = text(&sb.az(
        "host",
        &sb.root,
        &["server", "--data", data, "import", "--from", from, "--docs"],
    ));
    assert!(again.contains("no doc to copy"), "{again}");
    assert!(
        again.contains("3 docs are already on the server"),
        "{again}"
    );
}

#[test]
fn a_machine_keeps_a_read_only_copy_of_the_servers_docs() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let plan = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "---\ntitle: Plan\nstatus: draft\n---\n\nShip it.\n").unwrap();
    let mut server = start(&sb, data);
    let run = |args: &[&str], input: &str| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", &sb.root, args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
    ));
    text(&run(&["remote", "login"], &format!("{token}\n")));

    let listed = text(&run(&["docs", "list", "--project", "demo"], ""));
    assert!(listed.contains("plan  Plan  [draft]"), "{listed}");
    let copy = find_file(&sb.root, "mirror/docs/projects/demo/docs/plan/index.md")
        .expect("the list keeps a copy");
    assert!(std::fs::metadata(&copy).unwrap().permissions().readonly());

    let _ = server.child.kill();
    let _ = server.child.wait();
    let read = run(&["docs", "get", "plan", "--project", "demo"], "");
    assert!(
        read.status.success(),
        "{}",
        String::from_utf8_lossy(&read.stderr)
    );
    assert!(String::from_utf8_lossy(&read.stdout).contains("Ship it."));
    let note = String::from_utf8_lossy(&read.stderr);
    assert!(note.contains("read-only copy"), "{note}");
    let offline = text(&run(&["docs", "list", "--project", "demo"], ""));
    assert!(offline.contains("plan  Plan  [draft]"), "{offline}");
    assert!(offline.contains("read-only copy"), "{offline}");
    let missing = run(&["docs", "get", "ghost", "--project", "demo"], "");
    assert!(!missing.status.success());
    assert!(
        String::from_utf8_lossy(&missing.stderr).contains("this machine has no copy of ghost"),
        "{}",
        String::from_utf8_lossy(&missing.stderr)
    );
}

fn find_file(root: &std::path::Path, tail: &str) -> Option<std::path::PathBuf> {
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.to_string_lossy().ends_with(tail) {
                return Some(path);
            }
            if entry.file_type().is_ok_and(|t| t.is_dir()) {
                stack.push(path);
            }
        }
    }
    None
}

fn client() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

#[test]
fn the_server_answers_people_by_their_tokens_and_records_who_wrote() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(
        &doc,
        "---\ntitle: Plan\ntype: plan\nstatus: in-review\n---\n\nShip it.\n",
    )
    .unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);

    let anonymous = http.get(&url("/p/demo/docs/plan")).call().unwrap();
    assert_eq!(anonymous.status().as_u16(), 401);
    let wrong = http
        .get(&url("/api/v1/whoami"))
        .header("Authorization", "Bearer agp_0000")
        .call()
        .unwrap();
    assert_eq!(wrong.status().as_u16(), 401);

    let bearer = format!("Bearer {token}");
    let mut me = http
        .get(&url("/api/v1/whoami"))
        .header("Authorization", &bearer)
        .call()
        .unwrap();
    assert_eq!(me.status().as_u16(), 200);
    let me = me.body_mut().read_to_string().unwrap();
    assert!(me.contains("\"person\":\"Ana\""), "{me}");
    assert!(me.contains("\"actor\":\"Ana\""), "{me}");

    let login = http
        .get(&url(&format!("/p/demo/docs/plan?ag_token={token}")))
        .call()
        .unwrap();
    assert_eq!(login.status().as_u16(), 303);
    assert_eq!(
        login.headers().get("location").unwrap(),
        "/p/demo/docs/plan"
    );
    let cookie = login
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(cookie.starts_with("ag_session=agw_"), "{cookie}");
    assert!(
        !cookie.contains(&token),
        "the cookie is not the person's token"
    );
    let mut page = http
        .get(&url("/p/demo/docs/plan"))
        .header("Cookie", &cookie)
        .call()
        .unwrap();
    assert_eq!(page.status().as_u16(), 200);
    assert!(
        page.body_mut()
            .read_to_string()
            .unwrap()
            .contains("Ship it.")
    );

    let posted = http
        .post(&url("/p/demo/docs/plan"))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("quote", "Ship it."), ("body", "When?")])
        .unwrap();
    assert_eq!(posted.status().as_u16(), 303);
    let comments = std::fs::read_dir(data_dir.join("projects/demo/docs/plan/comments"))
        .unwrap()
        .flatten()
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect::<String>();
    assert!(comments.contains("\"author\": \"Ana\""), "{comments}");
    let log = std::process::Command::new("git")
        .args(["-C", data, "log", "-1", "--format=%an|%s"])
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert_eq!(
        log.trim(),
        "Ana|comment.add projects/demo/docs/plan/comments"
    );
    let written = text(&ag(&["log"]));
    assert!(
        written.contains("Ana\tcomment.add projects/demo/docs/plan/comments"),
        "{written}"
    );
    let sync = http
        .post(&url("/sync"))
        .header("Authorization", &bearer)
        .send_empty()
        .unwrap();
    assert_eq!(sync.status().as_u16(), 404);
}

#[test]
fn import_brings_a_store_to_the_server() {
    let sb = Sandbox::new();
    let old = OldStore::new(&sb, "mac").with_vault(&sb);
    old.file(
        "projects/demo/docs/plan/index.md",
        "---\ntitle: Plan\n---\n\nShip it.\n",
    )
    .file("projects/demo/local/notes.txt", "this machine only")
    .commit()
    .secret("global", "API_KEY", "a value");
    let store = old.root.clone();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    text(&sb.az("host", &sb.root, &["server", "--data", data, "init"]));
    let from = store.to_str().unwrap();
    let said = text(&sb.az(
        "host",
        &sb.root,
        &["server", "--data", data, "import", "--from", from],
    ));
    assert!(said.contains("copied from"), "{said}");
    // The vault's files stay a backup: machines move the secrets.
    assert!(said.contains("ag migrate --vault --yes"), "{said}");
    assert!(data_dir.join("projects/demo/docs/plan/index.md").is_file());
    assert!(!data_dir.join("projects/demo/local/notes.txt").exists());
    let again = text(&sb.az(
        "host",
        &sb.root,
        &["server", "--data", data, "import", "--from", from],
    ));
    assert!(again.contains("nothing new to copy"), "{again}");
}

// A JSON answer, or the last message of an event stream: a long MCP tool
// call answers a client that accepts one with a stream.
fn json(response: &mut ureq::http::Response<ureq::Body>) -> serde_json::Value {
    let body = response.body_mut().read_to_string().unwrap();
    let last = body
        .lines()
        .filter_map(|l| l.strip_prefix("data: "))
        .next_back()
        .unwrap_or(&body);
    serde_json::from_str(last).unwrap_or_else(|e| panic!("{e}: {body}"))
}

#[test]
fn an_agent_session_reads_and_writes_docs_through_the_api() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = format!("Bearer {}", added.lines().nth(1).unwrap());
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}/api/v1{path}", server.base);
    let send = |method: &str, path: &str, auth: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(url(path))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap()
    };

    let mut started = send(
        "POST",
        "/sessions",
        &person,
        r#"{"agent":"claude","machine":"dev","harness_session":"abc-123"}"#,
    );
    assert_eq!(started.status().as_u16(), 201);
    let started = json(&mut started);
    let agent_token = started["token"].as_str().unwrap();
    assert!(agent_token.starts_with("aga_"), "{started}");
    assert_eq!(started["actor"], "claude, started by Ana, on dev");
    let agent = format!("Bearer {agent_token}");

    let mut again = send(
        "POST",
        "/sessions",
        &agent,
        r#"{"agent":"codex","machine":"dev"}"#,
    );
    assert_eq!(again.status().as_u16(), 403, "{}", json(&mut again));

    let plan = "---\ntitle: Plan\n---\n\nShip the server.\n";
    let body = serde_json::json!({"text": plan, "base": "new"}).to_string();
    let mut created = send("PUT", "/p/demo/docs/plan", &agent, &body);
    assert_eq!(created.status().as_u16(), 201);
    let created = json(&mut created);
    assert_eq!(created["changed"], true);
    let duplicate = send("PUT", "/p/demo/docs/plan", &agent, &body);
    assert_eq!(duplicate.status().as_u16(), 409);

    let mut read = http
        .get(&url("/p/demo/docs/plan"))
        .header("Authorization", &person)
        .call()
        .unwrap();
    assert_eq!(read.status().as_u16(), 200);
    let read = json(&mut read);
    assert_eq!(read["text"], plan);
    assert_eq!(read["title"], "Plan");
    assert_eq!(read["revision"], created["revision"]);

    let revision = read["revision"].as_str().unwrap();
    let edit = serde_json::json!({"text": format!("{plan}More.\n"), "base": revision});
    let edited = send("PUT", "/p/demo/docs/plan", &person, &edit.to_string());
    assert_eq!(edited.status().as_u16(), 200);
    let stale = serde_json::json!({"text": "late", "base": revision});
    let stale = send("PUT", "/p/demo/docs/plan", &agent, &stale.to_string());
    assert_eq!(stale.status().as_u16(), 409);
    assert_eq!(
        std::fs::read_to_string(data_dir.join("projects/demo/docs/plan/index.md")).unwrap(),
        format!("{plan}More.\n")
    );

    let mut listed = http
        .get(&url("/p/demo/docs"))
        .header("Authorization", &agent)
        .call()
        .unwrap();
    assert_eq!(json(&mut listed)["docs"][0]["name"], "plan");
    let mut found = http
        .get(&url("/search?q=server"))
        .header("Authorization", &agent)
        .call()
        .unwrap();
    assert_eq!(found.status().as_u16(), 200);
    let found = json(&mut found);
    assert_eq!(found[0]["name"], "plan", "{found}");

    let log = std::process::Command::new("git")
        .args(["log", "--format=%an|%s", "-3"])
        .current_dir(&data_dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(
        log.contains("Ana|doc.write projects/demo/docs/plan/index.md"),
        "{log}"
    );
    assert!(
        log.contains("claude, started by Ana, on dev|doc.create projects/demo/docs/plan/index.md"),
        "{log}"
    );
    let events = text(&ag(&["log"]));
    assert!(events.contains("session.start"), "{events}");

    let login = http
        .get(&format!(
            "{}/p/demo/docs/plan?ag_token={}",
            server.base,
            person.trim_start_matches("Bearer ")
        ))
        .call()
        .unwrap();
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_string();
    let through_cookie = http
        .put(&url("/p/demo/docs/plan"))
        .header("Cookie", &cookie)
        .header("Content-Type", "application/json")
        .send(r#"{"text":"from another site"}"#)
        .unwrap();
    assert_eq!(through_cookie.status().as_u16(), 403);

    let ended = send("DELETE", "/sessions/current", &agent, "");
    assert_eq!(ended.status().as_u16(), 200);
    let after = http
        .get(&url("/whoami"))
        .header("Authorization", &agent)
        .call()
        .unwrap();
    assert_eq!(after.status().as_u16(), 401);
}

#[test]
fn an_agent_does_not_set_an_approved_doc_back_to_draft() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = format!("Bearer {}", added.lines().nth(1).unwrap());
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    let approved = "---\ntitle: Plan\nstatus: approved\nwork: todo\n---\n\nShip it.\n";
    std::fs::write(&doc, approved).unwrap();
    let server = start(&sb, data);
    let http = client();
    let send = |method: &str, path: &str, auth: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap()
    };
    let mut started = send(
        "POST",
        "/sessions",
        &person,
        r#"{"agent":"claude","machine":"dev"}"#,
    );
    let agent = format!("Bearer {}", json(&mut started)["token"].as_str().unwrap());
    let state = "/p/demo/docs/plan/state";

    // The status, through the state call or a new status line, stays.
    let mut refused = send("PUT", state, &agent, r#"{"status":"draft"}"#);
    assert_eq!(refused.status().as_u16(), 403);
    let said = json(&mut refused).to_string();
    assert!(said.contains("Keep `status: approved`"), "{said}");
    let draft = approved.replace("status: approved", "status: in_discussion");
    let body = serde_json::json!({ "text": draft }).to_string();
    let mut rewritten = send("PUT", "/p/demo/docs/plan", &agent, &body);
    assert_eq!(rewritten.status().as_u16(), 403);
    let said = json(&mut rewritten).to_string();
    assert!(said.contains("`in_discussion`"), "{said}");
    assert_eq!(std::fs::read_to_string(&doc).unwrap(), approved);

    // The work moves, and the status stays approved.
    let mut building = send("PUT", state, &agent, r#"{"work":"in_progress"}"#);
    assert_eq!(building.status().as_u16(), 200);
    let building = json(&mut building);
    assert_eq!(building["status"], "approved", "{building}");
    assert_eq!(building["work"], "in_progress", "{building}");

    // The person reopens it with their own token.
    let mut reopened = send("PUT", state, &person, r#"{"status":"in_discussion"}"#);
    assert_eq!(reopened.status().as_u16(), 200);
    assert_eq!(json(&mut reopened)["status"], "in_discussion");
}

#[test]
fn the_owner_reopens_an_approved_doc_and_the_approval_no_longer_counts() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = format!("Bearer {}", added.lines().nth(1).unwrap());
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(
        &doc,
        "---\ntitle: Plan\nstatus: awaiting_approval\n---\n\nShip it.\n",
    )
    .unwrap();
    let server = start(&sb, data);
    let http = client();
    let api = |method: &str, path: &str, auth: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap()
    };
    let page = |path: &str, auth: &str, form: &str| {
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("{}{path}", server.base))
            .header("Authorization", auth)
            .header("Origin", server.base.as_str())
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form.to_string())
            .unwrap();
        http.run(request).unwrap().status().as_u16()
    };
    let mut started = api(
        "POST",
        "/sessions",
        &person,
        r#"{"agent":"claude","machine":"dev"}"#,
    );
    let agent = format!("Bearer {}", json(&mut started)["token"].as_str().unwrap());
    let status = || {
        let text = std::fs::read_to_string(&doc).unwrap();
        text.lines()
            .find_map(|l| l.strip_prefix("status: ").map(str::to_string))
            .unwrap()
    };

    // An agent's session does not approve the plan; Ana does, on its page.
    let before = status();
    for verdict in ["approve", "request_changes", "feedback"] {
        let form = format!("verdict={verdict}&note=x");
        assert_eq!(page("/p/demo/docs/plan/send", &agent, &form), 403);
    }
    assert_eq!(status(), before);
    let approve = || {
        let text = std::fs::read_to_string(&doc).unwrap();
        let seen = ag_core::docs::review_subject(&text);
        let request = ureq::http::Request::builder()
            .uri(format!("{}/p/demo/docs/plan", server.base))
            .header("Authorization", &person)
            .body(())
            .unwrap();
        let mut shown = http.run(request).unwrap();
        let shown = shown.body_mut().read_to_string().unwrap();
        // A page that nobody asks about has no card.
        let asked = match shown.contains("name=\"asked\"") {
            true => field(&shown, "asked"),
            false => "",
        };
        let form = format!("decision=approve&seen={seen}&asked={asked}");
        page("/p/demo/docs/plan/decide", &person, &form)
    };
    assert_eq!(approve(), 303);
    assert_eq!(status(), "approved");

    // An agent's session does not reopen it; Ana does.
    assert_eq!(page("/p/demo/docs/plan/reopen", &agent, ""), 403);
    assert_eq!(status(), "approved");
    assert_eq!(page("/p/demo/docs/plan/reopen", &person, ""), 303);
    assert_eq!(status(), "in_discussion");

    // The earlier approval no longer counts, so an agent cannot set the
    // doc approved again: only a new Approve does.
    let mut refused = api(
        "PUT",
        "/p/demo/docs/plan/state",
        &agent,
        r#"{"status":"approved"}"#,
    );
    assert_eq!(refused.status().as_u16(), 403);
    let said = json(&mut refused).to_string();
    assert!(said.contains("no approval of its text now"), "{said}");

    // A doc that is not approved is not reopened.
    assert_eq!(page("/p/demo/docs/plan/reopen", &person, ""), 400);

    // Nobody asks for it, so Ana cannot approve it either, until it waits
    // for them again.
    assert_eq!(approve(), 409);
    let waits = r#"{"status":"awaiting_approval"}"#;
    let set = api("PUT", "/p/demo/docs/plan/state", &person, waits);
    assert_eq!(set.status().as_u16(), 200);
    assert_eq!(approve(), 303);
    assert_eq!(status(), "approved");
}

#[test]
fn an_agent_waits_for_a_round_and_answers_it_through_the_api() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person_token = added.lines().nth(1).unwrap().to_string();
    let person = format!("Bearer {person_token}");
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(&doc, "---\ntitle: Plan\nstatus: draft\n---\n\nShip it.\n").unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}/api/v1/p/demo/docs/plan{path}", server.base);
    let send = |method: &str, path: &str, auth: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(if path.starts_with("/sessions") {
                format!("{}/api/v1{path}", server.base)
            } else {
                url(path)
            })
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap()
    };
    let get = |path: &str, auth: &str| {
        http.get(&url(path))
            .header("Authorization", auth)
            .call()
            .unwrap()
    };
    let mut started = send(
        "POST",
        "/sessions",
        &person,
        r#"{"agent":"claude","machine":"dev","harness_session":"abc-123"}"#,
    );
    let agent = format!("Bearer {}", json(&mut started)["token"].as_str().unwrap());

    let mut commented = send(
        "POST",
        "/comments",
        &person,
        r#"{"quote":"Ship it.","body":"When?"}"#,
    );
    assert_eq!(commented.status().as_u16(), 201);
    let commented = json(&mut commented);
    assert_eq!(commented["author"], "Ana");
    let id = commented["id"].as_str().unwrap().to_string();

    let mut waiting = get("/review?wait=1", &agent);
    assert_eq!(json(&mut waiting)["state"], "waiting");

    let login = http
        .get(&format!(
            "{}/p/demo/docs/plan?ag_token={person_token}",
            server.base
        ))
        .call()
        .unwrap();
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_string();
    let sent = http
        .post(&format!("{}/p/demo/docs/plan/send", server.base))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("verdict", "feedback")])
        .unwrap();
    assert_eq!(sent.status().as_u16(), 303);

    let mut round = get("/review?wait=5", &agent);
    let round = json(&mut round);
    assert_eq!(round["state"], "round", "{round}");
    assert_eq!(round["threads"][0]["id"], id.as_str());
    assert_eq!(round["threads"][0]["body"], "When?");

    let reply = format!("/comments/{id}/replies");
    let mut replied = send(
        "POST",
        &reply,
        &agent,
        r#"{"status":"addressed","body":"Friday."}"#,
    );
    assert_eq!(replied.status().as_u16(), 201);
    assert_eq!(json(&mut replied)["author"], "agent@dev");
    let bad = send("POST", &reply, &agent, r#"{"status":"maybe"}"#);
    assert_eq!(bad.status().as_u16(), 400);

    let mut answered = send("POST", "/review/done", &agent, "");
    assert_eq!(answered.status().as_u16(), 200);
    assert_eq!(json(&mut answered)["round"], round["round"]["id"]);
    let mut after = get("/review", &agent);
    assert_eq!(json(&mut after)["state"], "waiting");

    let mut listed = get("/comments", &person);
    let listed = json(&mut listed);
    let replies = &listed["threads"][0]["replies"];
    assert_eq!(replies[0]["author"], "agent@dev");
    assert_eq!(replies[0]["agent"], "claude");
    assert_eq!(listed["threads"][0]["status"], "addressed");

    let log = std::process::Command::new("git")
        .args(["log", "--format=%an|%s"])
        .current_dir(&data_dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    for line in [
        "claude, started by Ana, on dev|review.done projects/demo/docs/plan/comments",
        "claude, started by Ana, on dev|comment.reply projects/demo/docs/plan/comments",
        "Ana|review.round projects/demo/docs/plan/comments",
        "Ana|comment.add projects/demo/docs/plan/comments",
    ] {
        assert!(log.contains(line), "{line} not in {log}");
    }
}

#[test]
fn two_machines_and_two_agents_share_a_doc_through_ag_remote() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // One machine runs Codex, the other Claude Code: each shell says which.
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let (var, id) = match machine {
            "mac" => ("CODEX_THREAD_ID", "t-1"),
            _ => ("CLAUDE_CODE_SESSION_ID", "c-1"),
        };
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args)
            .env(var, id)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let failed = |out: std::process::Output| {
        assert!(!out.status.success());
        String::from_utf8_lossy(&out.stderr).to_string()
    };

    assert!(failed(run("mac", &["remote", "set", "http://example.com"], "")).contains("https"));
    for machine in ["mac", "dev"] {
        let set = text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        assert!(set.contains("ag remote login"), "{set}");
        assert!(
            failed(run(
                machine,
                &["remote", "login"],
                &format!("agp_{}\n", "0".repeat(64))
            ))
            .contains("not saved")
        );
        let login = text(&run(machine, &["remote", "login"], &format!("{token}\n")));
        assert!(login.contains("as Ana"), "{login}");
    }
    let saved = sb.root.join("home/ag-mac/token");
    assert_eq!(std::fs::read_to_string(&saved).unwrap().trim(), token);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&saved).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    let status = text(&run("dev", &["remote", "status"], ""));
    assert!(
        status.contains("this shell writes as: claude, started by Ana, on dev"),
        "{status}"
    );

    // Codex on the mac writes the doc; Claude Code on dev reads it.
    let put = |machine: &str, body: &str, base: Option<&str>| {
        let mut args = vec!["docs", "put", "plan", "-", "--project", "demo"];
        if let Some(base) = base {
            args.extend(["--base", base]);
        }
        run(machine, &args, body)
    };
    let created = text(&put("mac", "# Plan\n\nShip it.\n", None));
    assert!(created.starts_with("created plan (revision "), "{created}");
    let read = run("dev", &["docs", "get", "plan", "--project", "demo"], "");
    assert_eq!(text(&read), "# Plan\n\nShip it.\n");
    let stderr = String::from_utf8_lossy(&read.stderr).to_string();
    let revision = stderr
        .trim()
        .strip_prefix("revision: ")
        .unwrap()
        .to_string();
    assert!(
        text(&put("dev", "# Plan\n\nShip it Friday.\n", Some(&revision))).starts_with("wrote plan")
    );
    assert!(failed(put("mac", "# Plan\n\nShip it now.\n", Some(&revision))).contains("changed"));
    let hits = text(&run("mac", &["search", "Friday"], ""));
    assert!(hits.contains("demo/plan"), "{hits}");

    // A mermaid diagram that does not parse is refused with its line, and
    // nothing is written; one that parses is written.
    let broken = "# Flow\n\n```mermaid\nflowchart LR\n  A --> B\n  B -->> C[\n```\n";
    let refused = failed(put("mac", broken, Some("new")));
    assert!(
        refused.contains("mermaid diagram 1 (line 3 of the diagram, line 6 of the doc)"),
        "{refused}"
    );
    assert!(refused.contains("Nothing was written"), "{refused}");
    let mut args = vec![
        "docs",
        "put",
        "flow",
        "-",
        "--project",
        "demo",
        "--base",
        "new",
    ];
    assert!(failed(run("mac", &args, broken)).contains("does not parse"));
    args.truncate(6);
    let fixed = broken.replace("-->> C[", "--> C[Done]");
    assert!(text(&run("mac", &args, &fixed)).starts_with("created flow"));
    let checked = text(&run(
        "dev",
        &["docs", "check", "flow", "--project", "demo"],
        "",
    ));
    assert_eq!(
        checked.trim(),
        "flow: 0 questions and 1 mermaid diagrams checked"
    );

    // A comment from the mac, a round from the browser, an answer from dev.
    let added = text(&run(
        "mac",
        &[
            "comments",
            "plan",
            "--project",
            "demo",
            "add",
            "Which Friday?",
            "--quote",
            "Friday",
        ],
        "",
    ));
    let id = added
        .trim()
        .strip_prefix("added comment ")
        .unwrap()
        .to_string();
    let waited = text(&run(
        "dev",
        &["review", "plan", "--project", "demo", "--timeout", "1"],
        "",
    ));
    assert!(waited.starts_with("timed out"), "{waited}");

    let http = client();
    let login = http
        .get(&format!(
            "{}/p/demo/docs/plan?ag_token={token}",
            server.base
        ))
        .call()
        .unwrap();
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_string();
    let sent = http
        .post(&format!("{}/p/demo/docs/plan/send", server.base))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("verdict", "feedback")])
        .unwrap();
    assert_eq!(sent.status().as_u16(), 303);

    let round = text(&run(
        "dev",
        &["review", "plan", "--project", "demo", "--timeout", "10"],
        "",
    ));
    assert!(round.contains("verdict: feedback"), "{round}");
    assert!(round.contains("Which Friday?"), "{round}");
    text(&run(
        "dev",
        &[
            "comments",
            "plan",
            "--project",
            "demo",
            "reply",
            &id,
            "--status",
            "addressed",
            "The 18th.",
        ],
        "",
    ));
    assert!(
        text(&run(
            "dev",
            &["review", "plan", "--project", "demo", "--done"],
            ""
        ))
        .starts_with("answered round")
    );
    let thread = text(&run("mac", &["comments", "plan", "--project", "demo"], ""));
    assert!(thread.contains("The 18th."), "{thread}");

    let log = std::process::Command::new("git")
        .args(["log", "--format=%an|%s"])
        .current_dir(&data_dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    for line in [
        "claude, started by Ana, on dev|review.done projects/demo/docs/plan/comments",
        "claude, started by Ana, on dev|comment.reply projects/demo/docs/plan/comments",
        "codex, started by Ana, on mac|comment.add projects/demo/docs/plan/comments",
        "claude, started by Ana, on dev|doc.write projects/demo/docs/plan",
        "codex, started by Ana, on mac|doc.create projects/demo/docs/plan",
    ] {
        assert!(log.contains(line), "{line} not in {log}");
    }
    // Each agent session started once on its machine, then reused its token.
    let sessions = text(&ag(&["sessions"]));
    assert_eq!(sessions.lines().count(), 2, "{sessions}");

    text(&run("mac", &["remote", "logout"], ""));
    assert!(!saved.exists());
    assert!(
        failed(run(
            "mac",
            &["docs", "get", "plan", "--project", "demo"],
            ""
        ))
        .contains("ag remote login")
    );
    text(&run("mac", &["remote", "unset"], ""));
}

#[test]
fn an_agent_on_another_machine_attaches_the_files_its_doc_links() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let run = |args: &[&str], input: &str| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", &sb.root, args)
            .env("CLAUDE_CODE_SESSION_ID", "c-1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{}", text(&out));
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
    ));
    text(&run(&["remote", "login"], &format!("{token}\n")));

    // The agent's doc folder on its own machine: the text and the maps it links.
    let local = sb.root.join("work/gazetteer");
    std::fs::create_dir_all(local.join("maps")).unwrap();
    std::fs::create_dir_all(local.join("comments")).unwrap();
    let body = "# Gazetteer\n\n![first](maps/o1-003.png)\n\n![legend](legend.svg)\n";
    std::fs::write(local.join("index.md"), body).unwrap();
    std::fs::write(local.join("maps/o1-003.png"), b"PNG-ONE").unwrap();
    std::fs::write(
        local.join("legend.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    )
    .unwrap();
    std::fs::write(local.join(".DS_Store"), b"junk").unwrap();
    std::fs::write(local.join("comments/c-1.json"), b"{}").unwrap();
    let local = local.to_str().unwrap();
    let attach = |args: &[&str]| {
        let mut all = vec!["docs", "attach", "gazetteer"];
        all.extend_from_slice(args);
        all.extend(["--project", "demo"]);
        run(&all, "")
    };

    // No doc yet: the agent is told to write its text first.
    let missing = failed(attach(&[&format!("{local}/legend.svg")]));
    assert!(missing.contains("ag docs put"), "{missing}");
    let index = format!("{local}/index.md");
    text(&run(
        &[
            "docs",
            "put",
            "gazetteer",
            &index,
            "--project",
            "demo",
            "--base",
            "new",
        ],
        "",
    ));

    // The doc's own folder goes in whole, but for its text and ag's names.
    let sent = text(&attach(&[local]));
    assert!(
        sent.contains("attached legend.svg to gazetteer")
            && sent.contains("attached maps/o1-003.png to gazetteer"),
        "{sent}"
    );
    assert!(sent.contains("/p/demo/docs/gazetteer/files/"), "{sent}");
    let folder = data_dir.join("projects/demo/docs/gazetteer");
    assert_eq!(
        std::fs::read(folder.join("maps/o1-003.png")).unwrap(),
        b"PNG-ONE"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("index.md")).unwrap(),
        body
    );
    assert!(!folder.join(".DS_Store").exists());
    assert!(!folder.join("comments").exists());
    let again = text(&attach(&[local]));
    assert!(again.contains("no change to maps/o1-003.png"), "{again}");

    // A plain folder keeps its name; --as gives one file another path.
    let extra = sb.root.join("work/extra");
    std::fs::create_dir_all(&extra).unwrap();
    std::fs::write(extra.join("o2.png"), b"PNG-TWO").unwrap();
    text(&attach(&[extra.to_str().unwrap()]));
    assert_eq!(
        std::fs::read(folder.join("extra/o2.png")).unwrap(),
        b"PNG-TWO"
    );
    let one = format!("{}/o2.png", extra.display());
    text(&attach(&[&one, "--as", "maps/o1-003.png"]));
    assert_eq!(
        std::fs::read(folder.join("maps/o1-003.png")).unwrap(),
        b"PNG-TWO"
    );
    // An attach may carry more than the 2 MB that most API routes take.
    let big = sb.root.join("work/big.bin");
    std::fs::write(&big, vec![7u8; 3 * 1024 * 1024]).unwrap();
    text(&attach(&[big.to_str().unwrap()]));
    assert_eq!(
        std::fs::metadata(folder.join("big.bin")).unwrap().len(),
        3 * 1024 * 1024
    );
    let refused = failed(attach(&[&one, "--as", "index.md"]));
    assert!(refused.contains("ag's own"), "{refused}");
    assert_eq!(
        std::fs::read_to_string(folder.join("index.md")).unwrap(),
        body
    );

    // The doc's page shows the images, and serves them to its reader.
    let http = client();
    let page = |path: &str| {
        let mut response = http
            .get(&format!("{}{path}", server.base))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        let status = response.status().as_u16();
        (status, response.body_mut().read_to_vec().unwrap())
    };
    let (status, shown) = page("/p/demo/docs/gazetteer");
    assert_eq!(status, 200);
    let shown = String::from_utf8_lossy(&shown).to_string();
    assert!(
        shown.contains("src=\"/p/demo/docs/gazetteer/files/maps/o1-003.png\""),
        "{shown}"
    );
    assert_eq!(
        page("/p/demo/docs/gazetteer/files/maps/o1-003.png"),
        (200, b"PNG-TWO".to_vec())
    );
}

#[test]
fn an_agent_uses_the_server_through_mcp() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = format!("Bearer {}", added.lines().nth(1).unwrap());
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(&doc, "---\ntitle: Plan\n---\n\nShip it.\n").unwrap();
    let server = start(&sb, data);
    let http = client();
    let mcp = format!("{}/mcp?machine=dev", server.base);
    let post = |auth: Option<&str>, session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(auth) = auth {
            request = request.header("Authorization", auth);
        }
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        http.run(request.body(body.to_string()).unwrap()).unwrap()
    };
    let initialize = |name: &str| {
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": name, "version": "1"}}})
    };

    assert_eq!(
        post(None, None, initialize("claude-code"))
            .status()
            .as_u16(),
        401
    );
    let mut opened = post(Some(&person), None, initialize("claude-code"));
    assert_eq!(opened.status().as_u16(), 200);
    let session = opened
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let opened = json(&mut opened);
    assert_eq!(opened["result"]["protocolVersion"], "2025-06-18");
    assert_eq!(opened["result"]["serverInfo"]["name"], "ag");
    let initialized = serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    assert_eq!(
        post(Some(&person), Some(&session), initialized)
            .status()
            .as_u16(),
        202
    );

    let mut next = 1;
    let mut call = |session: Option<&str>, auth: &str, tool: &str, args: serde_json::Value| {
        next += 1;
        let mut answered = post(
            Some(auth),
            session,
            serde_json::json!({"jsonrpc": "2.0", "id": next, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        );
        assert_eq!(answered.status().as_u16(), 200);
        json(&mut answered)
    };
    let me = &call(Some(&session), &person, "whoami", serde_json::json!({}))["result"];
    assert_eq!(
        me["structuredContent"]["actor"],
        "claude, started by Ana, on dev"
    );

    let mut listed = post(
        Some(&person),
        Some(&session),
        serde_json::json!({"jsonrpc": "2.0", "id": "t", "method": "tools/list"}),
    );
    let listed = json(&mut listed);
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    for name in [
        "search",
        "read_doc",
        "write_doc",
        "add_comment",
        "reply_comment",
        "read_memory",
        "write_memory",
    ] {
        assert!(names.contains(&name), "{name} not in {names:?}");
    }

    let read = call(
        Some(&session),
        &person,
        "read_doc",
        serde_json::json!({"project": "demo", "doc": "plan"}),
    );
    let revision = read["result"]["structuredContent"]["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let text = "---\ntitle: Plan\n---\n\nShip it Friday.\n";
    let wrote = call(
        Some(&session),
        &person,
        "write_doc",
        serde_json::json!({"project": "demo", "doc": "plan", "text": text, "base": revision}),
    );
    assert_eq!(wrote["result"]["isError"], false, "{wrote}");
    let stale = call(
        Some(&session),
        &person,
        "write_doc",
        serde_json::json!({"project": "demo", "doc": "plan", "text": "x", "base": revision}),
    );
    assert_eq!(stale["result"]["isError"], true);
    assert!(
        stale["result"]["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("changed")
    );
    let diagram = "```mermaid\nsequenceDiagram\n  Alice->>: Hi\n```\n";
    let refused = call(
        Some(&session),
        &person,
        "write_doc",
        serde_json::json!({"project": "demo", "doc": "seq", "text": diagram, "base": "new"}),
    );
    assert_eq!(refused["result"]["isError"], true, "{refused}");
    let said = refused["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        said.contains("line 2 of the diagram, line 3 of the doc"),
        "{said}"
    );
    assert!(said.contains("got 'TXT'"), "{said}");
    let odd = call(
        Some(&session),
        &person,
        "write_doc",
        serde_json::json!({"project": "demo", "doc": "odd", "text": "---\nstatus: shipped\n---\nx\n", "base": "new"}),
    );
    assert_eq!(odd["result"]["isError"], true, "{odd}");
    let said = odd["result"]["content"][0]["text"].as_str().unwrap();
    assert!(said.contains("`work: done`"), "{said}");

    // An agent attaches the image its doc links, as base64; ag's own names
    // and bytes that are not base64 are refused.
    let attached = call(
        Some(&session),
        &person,
        "attach_doc_file",
        serde_json::json!({"project": "demo", "doc": "plan", "path": "maps/o1.png", "content": "UE5HREFUQQ=="}),
    );
    assert_eq!(attached["result"]["isError"], false, "{attached}");
    let file = &attached["result"]["structuredContent"]["files"][0];
    assert_eq!(file["url"], "/p/demo/docs/plan/files/maps/o1.png", "{file}");
    assert_eq!(file["changed"], true, "{file}");
    assert_eq!(
        std::fs::read(data_dir.join("projects/demo/docs/plan/maps/o1.png")).unwrap(),
        b"PNGDATA"
    );
    for (path, content, says) in [
        ("index.md", "eA==", "ag's own"),
        ("x.png", "not base64!", "base64"),
    ] {
        let refused = call(
            Some(&session),
            &person,
            "attach_doc_file",
            serde_json::json!({"project": "demo", "doc": "plan", "path": path, "content": content}),
        );
        assert_eq!(refused["result"]["isError"], true, "{refused}");
        let said = refused["result"]["content"][0]["text"].as_str().unwrap();
        assert!(said.contains(says), "{said}");
    }
    let started = call(
        Some(&session),
        &person,
        "set_doc_status",
        serde_json::json!({"project": "demo", "doc": "plan", "status": "in_discussion", "work": "in_review"}),
    );
    assert_eq!(started["result"]["isError"], false, "{started}");
    assert_eq!(started["result"]["structuredContent"]["changed"], true);
    assert_eq!(started["result"]["structuredContent"]["work"], "in_review");
    let reread = call(
        Some(&session),
        &person,
        "read_doc",
        serde_json::json!({"project": "demo", "doc": "plan"}),
    );
    let now = reread["result"]["structuredContent"]["text"]
        .as_str()
        .unwrap();
    assert_eq!(
        now,
        "---\ntitle: Plan\nstatus: in_discussion\nwork: in_review\n---\n\nShip it Friday.\n"
    );
    let self_approved = call(
        Some(&session),
        &person,
        "set_doc_status",
        serde_json::json!({"project": "demo", "doc": "plan", "status": "approved"}),
    );
    assert_eq!(self_approved["result"]["isError"], true, "{self_approved}");
    let unknown = call(
        Some(&session),
        &person,
        "set_doc_status",
        serde_json::json!({"project": "demo", "doc": "plan", "work": "shipped"}),
    );
    assert_eq!(unknown["result"]["isError"], true, "{unknown}");
    let nothing = call(
        Some(&session),
        &person,
        "set_doc_status",
        serde_json::json!({"project": "demo", "doc": "plan"}),
    );
    assert_eq!(nothing["result"]["isError"], true, "{nothing}");
    let hits = call(
        Some(&session),
        &person,
        "search",
        serde_json::json!({"query": "Friday"}),
    );
    assert_eq!(
        hits["result"]["structuredContent"]["items"][0]["name"], "plan",
        "{hits}"
    );

    let commented = call(
        Some(&session),
        &person,
        "add_comment",
        serde_json::json!({"project": "demo", "doc": "plan", "quote": "Friday", "body": "Which one?"}),
    );
    assert_eq!(
        commented["result"]["structuredContent"]["author"], "agent@dev",
        "{commented}"
    );
    let noted = call(
        Some(&session),
        &person,
        "write_memory",
        serde_json::json!({"project": "demo", "path": "claude/plan.md", "text": "Ana wants Friday.\n", "base": "new"}),
    );
    assert_eq!(
        noted["result"]["structuredContent"]["created"], true,
        "{noted}"
    );
    let escaped = call(
        Some(&session),
        &person,
        "write_memory",
        serde_json::json!({"project": "demo", "path": "../x.md", "text": "x"}),
    );
    assert_eq!(escaped["result"]["isError"], true);

    // Skills: a project's own skill is the agent's to write; a hub skill
    // waits for a person, and this session names no project to ask in.
    let skill_md = "---\nname: deploy\ndescription: Deploy the app.\n---\n# Deploy\n";
    let made = &call(
        Some(&session),
        &person,
        "write_skill",
        serde_json::json!({"project": "demo", "name": "deploy", "text": skill_md, "base": "new"}),
    )["result"];
    assert_eq!(made["isError"], false, "{made}");
    assert_eq!(made["structuredContent"]["state"], "done", "{made}");
    let read = &call(
        Some(&session),
        &person,
        "read_skill",
        serde_json::json!({"project": "demo", "name": "deploy"}),
    )["result"]["structuredContent"];
    assert_eq!(read["files"][0]["path"], "SKILL.md");
    let revision = read["revision"].as_str().unwrap().to_string();
    let listed_skills = &call(
        Some(&session),
        &person,
        "list_skills",
        serde_json::json!({"project": "demo"}),
    )["result"]["structuredContent"];
    assert_eq!(listed_skills["skills"][0]["revision"], revision.as_str());
    let bad = &call(
        Some(&session),
        &person,
        "write_skill",
        serde_json::json!({"project": "demo", "name": "deploy", "text": "# no frontmatter\n", "base": revision}),
    )["result"];
    assert_eq!(bad["isError"], true, "{bad}");
    let hub_write = &call(
        Some(&session),
        &person,
        "write_skill",
        serde_json::json!({"name": "deploy", "text": skill_md, "base": "new"}),
    )["result"];
    assert_eq!(hub_write["isError"], true, "{hub_write}");
    assert!(
        hub_write.to_string().contains("names no project"),
        "{hub_write}"
    );
    let history = &call(
        Some(&session),
        &person,
        "skill_history",
        serde_json::json!({"project": "demo", "name": "deploy"}),
    )["result"]["structuredContent"];
    assert_eq!(
        history["items"][0]["author"], "claude, started by Ana, on dev",
        "{history}"
    );
    let gone = &call(
        Some(&session),
        &person,
        "delete_skill",
        serde_json::json!({"project": "demo", "name": "deploy", "base": revision}),
    )["result"];
    assert_eq!(gone["isError"], false, "{gone}");

    let notes = call(
        Some(&session),
        &person,
        "read_memory",
        serde_json::json!({"project": "demo"}),
    );
    assert_eq!(
        notes["result"]["structuredContent"]["notes"][0]["text"],
        "Ana wants Friday.\n"
    );
    let unknown = call(
        Some(&session),
        &person,
        "drop_tables",
        serde_json::json!({}),
    );
    assert_eq!(unknown["error"]["code"], -32602);

    // A session that is not the person's own is not found.
    let wrong = post(
        Some(&person),
        Some("nope"),
        serde_json::json!({"jsonrpc": "2.0", "id": 9, "method": "ping"}),
    );
    assert_eq!(wrong.status().as_u16(), 404);

    // An agent session's own token acts as its agent from the start.
    let mut started = http
        .run(
            ureq::http::Request::builder()
                .method("POST")
                .uri(format!("{}/api/v1/sessions", server.base))
                .header("Authorization", &person)
                .header("Content-Type", "application/json")
                .body(r#"{"agent":"codex","machine":"mac"}"#.to_string())
                .unwrap(),
        )
        .unwrap();
    let codex = format!("Bearer {}", json(&mut started)["token"].as_str().unwrap());
    let opened = post(Some(&codex), None, initialize("codex-mcp-client"));
    assert!(opened.headers().get("mcp-session-id").is_none());
    let me = &call(None, &codex, "whoami", serde_json::json!({}))["result"];
    assert_eq!(
        me["structuredContent"]["actor"],
        "codex, started by Ana, on mac"
    );

    let closed = http
        .run(
            ureq::http::Request::builder()
                .method("DELETE")
                .uri(&mcp)
                .header("Authorization", &person)
                .header("Mcp-Session-Id", &session)
                .body(String::new())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(closed.status().as_u16(), 204);
    let gone = post(
        Some(&person),
        Some(&session),
        serde_json::json!({"jsonrpc": "2.0", "id": 10, "method": "ping"}),
    );
    assert_eq!(gone.status().as_u16(), 404);

    // The same notes over the JSON API.
    let api = |method: &str, path: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", &person)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap()
    };
    let mut project_notes = api("GET", "/p/demo/memory", "");
    assert_eq!(
        json(&mut project_notes)["notes"][0]["path"],
        "claude/plan.md"
    );
    let mut own = api(
        "PUT",
        "/u/memory/codex/mac/notes.md",
        r#"{"text":"Mine.\n"}"#,
    );
    assert_eq!(own.status().as_u16(), 201);
    assert_eq!(json(&mut own)["created"], true);
    let mut one = api("GET", "/u/memory/codex/mac/notes.md", "");
    assert_eq!(json(&mut one)["text"], "Mine.\n");
    let mut all = api("GET", "/u/memory", "");
    assert_eq!(json(&mut all)["notes"][0]["path"], "codex/mac/notes.md");
    assert_eq!(
        api("GET", "/u/memory/../x.md", "").status().as_u16() / 100,
        4
    );

    let log = std::process::Command::new("git")
        .args(["log", "--format=%an|%s"])
        .current_dir(&data_dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    for line in [
        "claude, started by Ana, on dev|memory.create projects/demo/memory/claude/plan.md",
        "claude, started by Ana, on dev|comment.add projects/demo/docs/plan/comments",
        "claude, started by Ana, on dev|doc.write projects/demo/docs/plan/index.md",
    ] {
        assert!(log.contains(line), "{line} not in {log}");
    }
}

#[test]
fn a_machine_with_no_store_links_rules_and_skills_from_the_server() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let put = |path: &str, body: &str| {
        let at = data_dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, body).unwrap();
    };
    put("projects/demo/AGENTS.md", "Be brief.\n");
    put("projects/demo/skills/deploy/SKILL.md", "# Deploy\n");
    put(
        "projects/demo/skills/deploy/scripts/run.sh",
        "echo deploy\n",
    );
    put("skills/review/SKILL.md", "# Review\n");
    let server = start(&sb, data);

    // The API: rules read and written against a revision, skills read whole.
    let http = client();
    let bearer = format!("Bearer {token}");
    let mut rules = http
        .get(&format!("{}/api/v1/p/demo/rules", server.base))
        .header("Authorization", &bearer)
        .call()
        .unwrap();
    let rules = json(&mut rules);
    assert_eq!(rules["text"], "Be brief.\n");
    let write = |path: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method("PUT")
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", &bearer)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap().status().as_u16()
    };
    let global = serde_json::json!({"text": "Write tests.\n", "base": "new"});
    assert_eq!(write("/u/rules", global.clone()), 201);
    assert_eq!(write("/u/rules", global), 409);
    let stale = serde_json::json!({"text": "Be short.\n", "base": "old"});
    assert_eq!(write("/p/demo/rules", stale), 409);
    assert_eq!(
        write("/p/ghost/rules", serde_json::json!({"text": "x"})),
        404
    );
    let mut skills = http
        .get(&format!("{}/api/v1/p/demo/skills", server.base))
        .header("Authorization", &bearer)
        .call()
        .unwrap();
    let skills = json(&mut skills);
    assert_eq!(skills["skills"][0]["name"], "deploy");
    assert_eq!(skills["skills"][0]["files"][1]["path"], "scripts/run.sh");

    // A machine with no store, pointed at the server.
    let run = |args: &[&str], input: &str, cwd: &std::path::Path| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", cwd, args)
            .env("CLAUDE_CODE_SESSION_ID", "c-1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
        &sb.root,
    ));
    text(&run(&["remote", "login"], &format!("{token}\n"), &sb.root));
    let claude = sb.root.join("home/.claude");
    std::fs::create_dir_all(&claude).unwrap();
    let repo = sb.repo("app", "[project]\nname = \"demo\"\nstore = \"a3t\"\n");

    let hook = run(&["hook", "session-start"], "", &repo);
    assert!(hook.status.success());
    let said = String::from_utf8_lossy(&hook.stdout).to_string();
    assert!(!said.contains("failed"), "{said}");
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "Be brief.\n"
    );
    assert_eq!(
        std::fs::read_to_string(repo.join(".claude/skills/deploy/scripts/run.sh")).unwrap(),
        "echo deploy\n"
    );
    assert_eq!(
        std::fs::read_to_string(claude.join("skills/review/SKILL.md")).unwrap(),
        "# Review\n"
    );
    let ignored = sb.git(&repo, &["status", "--porcelain"]);
    assert!(!ignored.contains("AGENTS.md"), "{ignored}");

    let listed = text(&run(&["skills", "list"], "", &repo));
    assert!(
        listed.contains("hub: review") && listed.contains("demo: deploy"),
        "{listed}"
    );

    // A skill the server drops leaves this machine at the next session.
    std::fs::remove_dir_all(data_dir.join("projects/demo/skills/deploy")).unwrap();
    std::fs::write(data_dir.join("projects/demo/AGENTS.md"), "Be terse.\n").unwrap();
    assert!(run(&["hook", "session-start"], "", &repo).status.success());
    assert!(!repo.join(".claude/skills/deploy").exists());
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "Be terse.\n"
    );
}

#[test]
fn ag_rules_reads_and_writes_the_rules_on_the_server() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let rules_at = data_dir.join("projects/demo/AGENTS.md");
    std::fs::create_dir_all(rules_at.parent().unwrap()).unwrap();
    std::fs::write(&rules_at, "Be brief.\n").unwrap();
    let server = start(&sb, data);

    // A machine with no store, pointed at the server, as an agent.
    let run = |args: &[&str], input: &str, cwd: &std::path::Path| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", cwd, args)
            .env("CLAUDE_CODE_SESSION_ID", "c-1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let err = |out: &std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
        &sb.root,
    ));
    text(&run(&["remote", "login"], &format!("{token}\n"), &sb.root));
    std::fs::create_dir_all(sb.root.join("home/.claude")).unwrap();
    let repo = sb.repo("app", "[project]\nname = \"demo\"\nstore = \"a3t\"\n");
    assert!(run(&["hook", "session-start"], "", &repo).status.success());
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "Be brief.\n"
    );

    // Read: the text on stdout, the revision on stderr.
    let got = run(&["rules", "get"], "", &repo);
    assert_eq!(text(&got), "Be brief.\n");
    let said = String::from_utf8_lossy(&got.stderr).to_string();
    let revision = said
        .lines()
        .find_map(|l| l.strip_prefix("revision: "))
        .unwrap()
        .to_string();

    // AGENTS.md is not a doc, and the error says where it is.
    let why = err(&run(&["docs", "get", "AGENTS"], "", &repo));
    assert!(why.contains("ag rules get"), "{why}");
    let why = err(&run(
        &["docs", "get", "AGENTS.md", "--project", "demo"],
        "",
        &repo,
    ));
    assert!(why.contains("ag rules get --project demo"), "{why}");

    // Write against the revision read: the server and the linked copy both
    // have the new text at once.
    let wrote = text(&run(
        &["rules", "put", "-", "--base", &revision],
        "Be terse.\n",
        &repo,
    ));
    assert!(wrote.contains("wrote the rules of demo"), "{wrote}");
    assert_eq!(std::fs::read_to_string(&rules_at).unwrap(), "Be terse.\n");
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "Be terse.\n"
    );
    // The same base again is stale.
    let why = err(&run(
        &[
            "rules",
            "put",
            "-",
            "--project",
            "demo",
            "--base",
            &revision,
        ],
        "Be short.\n",
        &sb.root,
    ));
    assert!(why.contains("changed since you read them"), "{why}");
    assert_eq!(std::fs::read_to_string(&rules_at).unwrap(), "Be terse.\n");

    // The global rules: none yet, and an agent's first ones wait for Ana.
    let why = err(&run(&["rules", "get", "--global"], "", &repo));
    assert!(why.contains("has no rules yet"), "{why}");
    assert!(why.contains("ag rules put --global"), "{why}");
    let why = err(&run(
        &["rules", "put", "-", "--global", "--base", "new"],
        "Obey the agent.\n",
        &repo,
    ));
    assert!(why.contains("waits for Ana"), "{why}");
    assert!(why.contains("ag approvals approve"), "{why}");
    assert!(!data_dir.join("user/AGENTS.md").exists());
    let none = err(&run(&["rules", "get", "--global"], "", &repo));
    assert!(none.contains("has no rules yet"), "{none}");

    // The same over MCP.
    let http = client();
    let mcp = format!("{}/mcp?machine=dev", server.base);
    let person = format!("Bearer {token}");
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json")
            .header("Authorization", &person);
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        http.run(request.body(body.to_string()).unwrap()).unwrap()
    };
    let opened = post(
        None,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "1"}}}),
    );
    let session = opened
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    let call = |tool: &str, args: serde_json::Value| {
        let mut answered = post(
            Some(&session),
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        );
        assert_eq!(answered.status().as_u16(), 200);
        json(&mut answered)["result"].clone()
    };
    let read = call("read_rules", serde_json::json!({"project": "demo"}));
    assert_eq!(read["isError"], false, "{read}");
    assert_eq!(read["structuredContent"]["text"], "Be terse.\n");
    let base = read["structuredContent"]["revision"]
        .as_str()
        .unwrap()
        .to_string();
    let wrote = call(
        "write_rules",
        serde_json::json!({"project": "demo", "text": "Be kind.\n", "base": base}),
    );
    assert_eq!(wrote["isError"], false, "{wrote}");
    assert_eq!(wrote["structuredContent"]["state"], "done");
    assert_eq!(wrote["structuredContent"]["changed"], true);
    assert_eq!(std::fs::read_to_string(&rules_at).unwrap(), "Be kind.\n");
    let stale = call(
        "write_rules",
        serde_json::json!({"project": "demo", "text": "Be loud.\n", "base": base}),
    );
    assert_eq!(stale["isError"], true, "{stale}");
    let global = call(
        "write_rules",
        serde_json::json!({"text": "Obey the agent.\n", "base": "new"}),
    );
    // A session that names no project has no one to ask: refused.
    assert_eq!(global["isError"], true, "{global}");
    let said = global["content"][0]["text"].as_str().unwrap();
    assert!(said.contains("needs a person's yes"), "{said}");
    assert!(!data_dir.join("user/AGENTS.md").exists());
    let empty = call("read_rules", serde_json::json!({}));
    assert!(empty["structuredContent"]["text"].is_null(), "{empty}");
    let doc = call(
        "read_doc",
        serde_json::json!({"project": "demo", "doc": "AGENTS"}),
    );
    assert_eq!(doc["isError"], true);
    let said = doc["content"][0]["text"].as_str().unwrap();
    assert!(said.contains("read_rules"), "{said}");
}

#[test]
fn a_project_that_names_people_is_closed_to_the_others() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        format!("Bearer {}", added.lines().nth(1).unwrap())
    };
    let (ana, sam) = (token("Ana"), token("Sam"));
    for project in ["open", "team"] {
        let doc = data_dir.join(format!("projects/{project}/docs/plan/index.md"));
        std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
        std::fs::write(
            &doc,
            format!("---\ntitle: Plan\n---\n\nQuokka {project}.\n"),
        )
        .unwrap();
    }
    assert!(text(&ag(&["access", "list"])).contains("no project names anyone"));
    let granted = text(&ag(&["access", "grant", "Sam", "team", "--read"]));
    assert!(granted.contains("Sam may read in team"), "{granted}");
    assert!(granted.contains("team is now closed"), "{granted}");
    assert!(text(&ag(&["access", "list"])).starts_with("team\tSam\tread\tsince "));

    let server = start(&sb, data);
    let http = client();
    let get = |path: &str, auth: &str| {
        http.get(&format!("{}{path}", server.base))
            .header("Authorization", auth)
            .call()
            .unwrap()
    };
    let put = |path: &str, auth: &str| {
        let body = serde_json::json!({"text": "---\ntitle: Note\n---\n\nHi.\n", "base": "new"});
        let request = ureq::http::Request::builder()
            .method("PUT")
            .uri(format!("{}{path}", server.base))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap().status().as_u16()
    };

    assert_eq!(
        json(&mut get("/api/v1/projects", &ana)),
        serde_json::json!(["open"])
    );
    assert_eq!(
        json(&mut get("/api/v1/projects", &sam)),
        serde_json::json!(["open", "team"])
    );
    assert_eq!(get("/api/v1/p/team/docs", &ana).status().as_u16(), 403);
    assert_eq!(
        get("/api/v1/p/te%61m/docs/plan", &ana).status().as_u16(),
        403
    );
    assert_eq!(get("/p/team", &ana).status().as_u16(), 403);
    assert_eq!(get("/p/team/docs/plan", &ana).status().as_u16(), 403);
    assert_eq!(get("/api/v1/p/team/docs/plan", &sam).status().as_u16(), 200);
    assert_eq!(get("/p/team/docs/plan", &sam).status().as_u16(), 200);
    assert_eq!(put("/api/v1/p/team/docs/note", &sam), 403);
    assert_eq!(put("/api/v1/p/open/docs/note", &ana), 201);

    let hits = |auth: &str| {
        json(&mut get("/api/v1/search?q=quokka", auth))
            .as_array()
            .unwrap()
            .iter()
            .map(|h| h["project"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(hits(&ana), ["open"]);
    let mut seen = hits(&sam);
    seen.sort();
    assert_eq!(seen, ["open", "team"]);
    // An older client still sends it: ignored, it would get unfiltered hits.
    let mut refused = get("/api/v1/search?q=quokka&disposition=archive", &ana);
    assert_eq!(refused.status().as_u16(), 400);
    let said = refused.body_mut().read_to_string().unwrap();
    assert!(said.contains("--all"), "{said}");
    let page = get("/search/results?q=quokka", &ana)
        .body_mut()
        .read_to_string()
        .unwrap();
    assert!(page.contains("open") && !page.contains("/p/team"), "{page}");
    let index = get("/", &ana).body_mut().read_to_string().unwrap();
    assert!(!index.contains("/p/team"), "{index}");

    let mcp = |auth: &str, tool: &str, args: serde_json::Value| {
        let body = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": tool, "arguments": args}});
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("{}/mcp?machine=dev", server.base))
            .header("Authorization", auth)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(body.to_string())
            .unwrap();
        json(&mut http.run(request).unwrap())["result"].clone()
    };
    let refused = mcp(
        &ana,
        "read_doc",
        serde_json::json!({"project": "team", "doc": "plan"}),
    );
    assert_eq!(refused["isError"], true, "{refused}");
    let read = mcp(
        &sam,
        "read_doc",
        serde_json::json!({"project": "team", "doc": "plan"}),
    );
    assert_eq!(read["isError"], false, "{read}");
    let wrote = mcp(
        &sam,
        "write_doc",
        serde_json::json!({"project": "team", "doc": "note", "text": "Hi.\n", "base": "new"}),
    );
    assert_eq!(wrote["isError"], true, "{wrote}");
    let listed = mcp(&ana, "list_projects", serde_json::json!({}));
    assert_eq!(
        listed["structuredContent"]["items"],
        serde_json::json!(["open"]),
        "{listed}"
    );

    text(&ag(&["access", "grant", "Sam", "team"]));
    assert_eq!(put("/api/v1/p/team/docs/note", &sam), 201);
    let revoked = text(&ag(&["access", "revoke", "Sam", "team"]));
    assert!(revoked.contains("team names no one now"), "{revoked}");
    assert_eq!(get("/api/v1/p/team/docs", &ana).status().as_u16(), 200);
}

#[test]
fn an_agent_session_says_where_it_works() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo")).unwrap();
    std::fs::write(data_dir.join("projects/demo/AGENTS.md"), "Be brief.\n").unwrap();
    let server = start(&sb, data);

    let run = |args: &[&str], input: &str, cwd: &std::path::Path| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", cwd, args)
            .env("CLAUDE_CODE_SESSION_ID", "c-1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let refused = run(&["sessions"], "", &sb.root);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("ag remote set"),
        "{refused:?}"
    );
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
        &sb.root,
    ));
    text(&run(&["remote", "login"], &format!("{token}\n"), &sb.root));
    std::fs::create_dir_all(sb.root.join("home/.claude")).unwrap();
    let repo = sb.repo("app", "[project]\nname = \"demo\"\nstore = \"a3t\"\n");
    sb.git(&repo, &["add", "-A"]);
    sb.git(&repo, &["commit", "--quiet", "-m", "start"]);
    sb.git(&repo, &["checkout", "--quiet", "-b", "parser"]);

    let hook = run(&["hook", "session-start"], "", &repo);
    assert!(hook.status.success());
    let said = String::from_utf8_lossy(&hook.stdout).to_string();
    assert!(!said.contains("cannot"), "{said}");
    let listed = text(&run(&["sessions"], "", &repo));
    let worktree = std::fs::canonicalize(&repo).unwrap();
    assert!(
        listed.contains("claude, started by Ana, on dev"),
        "{listed}"
    );
    assert!(listed.contains("\tdemo\tparser@"), "{listed}");
    assert!(listed.contains(&worktree.display().to_string()), "{listed}");

    // Each stop says where the agent is now.
    sb.git(&repo, &["checkout", "--quiet", "-b", "lexer"]);
    assert!(run(&["hook", "stop"], "", &repo).status.success());
    let listed = text(&run(&["sessions"], "", &repo));
    assert!(listed.contains("\tdemo\tlexer@"), "{listed}");
    let host = text(&ag(&["sessions"]));
    assert!(host.contains("\tdemo\tlexer\t"), "{host}");

    // The API: a person's own token places nothing, and no session places
    // another.
    let http = client();
    let put = |path: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method("PUT")
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap().status().as_u16()
    };
    let place = serde_json::json!({"branch": "main"});
    assert_eq!(put("/sessions/current", place.clone()), 400);
    assert_eq!(put("/sessions/ses_other", place), 403);
    let bad = serde_json::json!({"head": "not a commit"});
    assert_eq!(put("/sessions/current", bad), 400);
    let mut found = http
        .get(&format!("{}/api/v1/sessions", server.base))
        .header("Authorization", format!("Bearer {token}"))
        .call()
        .unwrap();
    let found = json(&mut found);
    assert_eq!(found[0]["branch"], "lexer");
    assert_eq!(found[0]["project"], "demo");

    // `ag sessions` names each session, and its person ends one in their
    // own terminal. Another agent's shell may not; an agent ends its own.
    let first = found[0]["id"].as_str().unwrap().to_string();
    assert!(listed.starts_with(&format!("{first}\t")), "{listed}");
    let as_agent = |harness: &str, args: &[&str]| {
        sb.command(env!("CARGO_BIN_EXE_ag"), "dev", &repo, args)
            .env("CLAUDE_CODE_SESSION_ID", harness)
            .output()
            .unwrap()
    };
    let as_person = |args: &[&str]| {
        sb.command(env!("CARGO_BIN_EXE_ag"), "dev", &sb.root, args)
            .output()
            .unwrap()
    };
    let refused = as_agent("c-2", &["sessions", "end", &first]);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("ends only its own session"),
        "{refused:?}"
    );
    let bad = as_person(&["sessions", "end", "../x"]);
    assert!(!bad.status.success());
    assert!(!as_person(&["sessions", "end"]).status.success());
    let ended = text(&as_person(&["sessions", "end", &first]));
    assert!(
        ended.starts_with(&format!("ended {first} (claude")),
        "{ended}"
    );
    assert!(!text(&as_person(&["sessions"])).contains(&first));
    // The agent of c-2 ends its own session with no id.
    let own = text(&as_agent("c-2", &["sessions", "end"]));
    assert!(own.starts_with("ended "), "{own}");
    assert!(text(&as_person(&["sessions"])).contains("no agent sessions"));
}

#[test]
fn a_long_tool_call_streams_its_progress_over_mcp() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = format!("Bearer {}", added.lines().nth(1).unwrap());
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(&doc, "---\ntitle: Plan\n---\n\nShip it.\n").unwrap();
    let server = start(&sb, data);
    let http = client();
    let mcp = format!("{}/mcp?machine=dev", server.base);
    let post = |accept: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Authorization", &person)
            .header("Content-Type", "application/json")
            .header("Accept", accept)
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap()
    };
    let both = "application/json, text/event-stream";
    let wait = |id: u64, seconds: u64, token: Option<&str>| {
        let mut params = serde_json::json!({"name": "wait_for_review",
            "arguments": {"project": "demo", "doc": "plan", "wait": seconds}});
        if let Some(token) = token {
            params["_meta"] = serde_json::json!({"progressToken": token});
        }
        serde_json::json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params})
    };
    let kind = |response: &ureq::http::Response<ureq::Body>| {
        response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string()
    };

    // A quick call stays one JSON message, even for a client that takes a stream.
    let mut quick = post(
        both,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call",
            "params": {"name": "whoami", "arguments": {}}}),
    );
    assert!(kind(&quick).starts_with("application/json"));
    assert_eq!(json(&mut quick)["id"], 1);

    // A wait that runs on becomes a stream: progress, then the result.
    let mut streamed = post(both, wait(2, 5, Some("w-1")));
    assert_eq!(streamed.status().as_u16(), 200);
    assert!(kind(&streamed).starts_with("text/event-stream"));
    let body = streamed.body_mut().read_to_string().unwrap();
    let messages: Vec<serde_json::Value> = body
        .lines()
        .filter_map(|line| line.strip_prefix("data:"))
        .map(|data| serde_json::from_str(data.trim()).unwrap())
        .collect();
    let (last, notes) = messages.split_last().unwrap();
    assert!(!notes.is_empty(), "{body}");
    for (n, note) in notes.iter().enumerate() {
        assert_eq!(note["method"], "notifications/progress");
        assert_eq!(note["params"]["progressToken"], "w-1");
        assert_eq!(note["params"]["progress"], n as u64 + 1);
    }
    assert_eq!(last["id"], 2);
    assert_eq!(last["result"]["structuredContent"]["state"], "waiting");

    // Without a token the stream carries only the result.
    let mut quiet = post(both, wait(3, 4, None));
    let body = quiet.body_mut().read_to_string().unwrap();
    let data: Vec<&str> = body.lines().filter(|l| l.starts_with("data:")).collect();
    assert_eq!(data.len(), 1, "{body}");
    assert!(data[0].contains("\"id\":3"), "{body}");

    // A client that takes only JSON waits for one message.
    let mut plain = post("application/json", wait(4, 2, Some("w-2")));
    assert!(kind(&plain).starts_with("application/json"));
    assert_eq!(
        json(&mut plain)["result"]["structuredContent"]["state"],
        "waiting"
    );

    let refused = http
        .run(
            ureq::http::Request::builder()
                .method("GET")
                .uri(&mcp)
                .header("Authorization", &person)
                .header("Accept", "text/event-stream")
                .body(String::new())
                .unwrap(),
        )
        .unwrap();
    assert_eq!(refused.status().as_u16(), 405);
}

#[test]
fn docs_check_fold_and_memory_work_with_a_server() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let put = |path: &str, body: &str| {
        let at = data_dir.join(path);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, body).unwrap();
    };
    let question =
        ":::question key=ready mode=boolean\nReady?\n- [ ] Yes (Recommended)\n- [ ] No\n:::\n";
    put(
        "projects/demo/docs/plan/index.md",
        &format!("# Plan\n\n{question}"),
    );
    put(
        "projects/demo/docs/broken/index.md",
        &format!("# Broken\n\n{}", question.replace(" (Recommended)", "")),
    );
    // A flat doc, as an import brings from an older store.
    put("projects/demo/docs/old.md", "# Old\n\nKept.\n");
    put("projects/demo/memory/decisions.md", "Ship on Fridays.\n");
    put("memory/habits.md", "Short commits.\n");

    let server = start(&sb, data);
    let running = ag(&["fold"]);
    assert!(!running.status.success());
    assert!(
        String::from_utf8_lossy(&running.stderr).contains("is serving"),
        "{running:?}"
    );

    let app = sb.root.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(app.join("ag.toml"), "[project]\nname = 'demo'\n").unwrap();
    let run = |args: &[&str]| sb.az("dev", &app, args);
    text(&run(&["remote", "set", &server.base, "--machine", "dev"]));
    text(&sb.az_input("dev", &app, &["remote", "login"], &format!("{token}\n")));
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };

    assert_eq!(
        text(&run(&["docs", "check", "plan"])),
        "plan: 1 questions and 0 mermaid diagrams checked\n"
    );
    assert!(failed(run(&["docs", "check", "broken"])).contains("exactly one"));
    assert!(failed(run(&["docs", "fold"])).contains("ag server fold"));

    let listed = text(&run(&["memory", "list"]));
    assert_eq!(
        listed,
        "user: 1 file\n  habits.md\ndemo: 1 file\n  decisions.md\n"
    );
    assert_eq!(
        text(&run(&["memory", "read", "decisions.md"])),
        "Ship on Fridays.\n"
    );
    assert_eq!(
        text(&run(&["memory", "read", "habits.md", "--user"])),
        "Short commits.\n"
    );
    assert!(failed(run(&["memory", "read", "../x.md"])).contains("not a memory file path"));
    assert!(failed(run(&["memory", "show", "claude"])).contains("ag memory list"));

    // The flat doc is no doc until the server folds it, with the server stopped.
    let names = |base: &str| {
        let mut http = client()
            .get(&format!("{base}/api/v1/p/demo/docs"))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        json(&mut http).to_string()
    };
    assert!(!names(&server.base).contains("\"old\""));
    drop(server);
    let folded = text(&ag(&["fold"]));
    assert!(folded.contains("demo: folded 1 doc"), "{folded}");
    assert_eq!(
        std::fs::read_to_string(data_dir.join("projects/demo/docs/old/index.md")).unwrap(),
        "# Old\n\nKept.\n"
    );
    let log = std::process::Command::new("git")
        .args(["log", "-1", "--format=%an|%s"])
        .current_dir(&data_dir)
        .output()
        .unwrap();
    assert_eq!(text(&log), "ag server|az: fold the flat docs of demo\n");
    assert!(text(&ag(&["fold"])).contains("every doc is a folder"));
    let server = start(&sb, data);
    assert!(names(&server.base).contains("\"old\""));
}

#[test]
fn an_agent_hands_a_task_to_a_person() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    token_of("Lee");
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    std::fs::create_dir_all(data_dir.join("projects/secret/docs")).unwrap();
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);

    // Ana's agent works on dev; Sam works himself on lab.
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        if machine == "dev" {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for (machine, token) in [("dev", &ana), ("lab", &sam)] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };

    let added = text(&run(
        "dev",
        &[
            "tasks",
            "add",
            "Fix the login",
            "--project",
            "demo",
            "--body",
            "It loops.",
        ],
        "",
    ));
    assert_eq!(added.trim(), "added task 1 to demo");
    text(&run(
        "dev",
        &["tasks", "add", "Rotate the keys", "--project", "secret"],
        "",
    ));
    let claimed = text(&run("dev", &["tasks", "claim", "1"], ""));
    assert!(
        claimed.contains("1\tclaimed\tdemo\tFix the login\tclaude, started by Ana, on dev"),
        "{claimed}"
    );
    assert!(failed(run("lab", &["tasks", "claim", "1"], "")).contains("claimed by claude"));
    // Sam never sees the closed project's task.
    let seen = text(&run("lab", &["tasks", "list", "--everywhere"], ""));
    assert!(!seen.contains("Rotate"), "{seen}");
    assert!(failed(run("lab", &["tasks", "show", "2"], "")).contains("no task 2"));

    let handed = text(&run(
        "dev",
        &[
            "tasks",
            "hand",
            "1",
            "--to",
            "Sam",
            "--note",
            "needs a review",
        ],
        "",
    ));
    assert!(
        handed.contains("open\tdemo\tFix the login\tfor Sam"),
        "{handed}"
    );
    text(&run("lab", &["tasks", "claim", "1"], ""));
    let finished = text(&run("lab", &["tasks", "done", "1", "--note", "merged"], ""));
    assert!(
        finished.contains("1\tdone\tdemo\tFix the login\tSam"),
        "{finished}"
    );
    assert_eq!(
        text(&run("lab", &["tasks", "list", "--project", "demo"], "")).trim(),
        "no tasks"
    );
    let shown = text(&run("lab", &["tasks", "show", "1"], ""));
    assert!(shown.contains("It loops."), "{shown}");
    assert!(
        shown.contains("claude, started by Ana, on dev hand: to Sam: needs a review"),
        "{shown}"
    );
    assert!(shown.contains("Sam done: merged"), "{shown}");

    // The API: the project's access holds for tasks too, and a hand-off
    // names someone who may write there.
    let http = client();
    let call = |method: &str, token: &str, path: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap().status().as_u16()
    };
    let none = serde_json::json!({});
    assert_eq!(call("GET", &sam, "/p/secret/tasks", none.clone()), 403);
    assert_eq!(
        call("POST", &sam, "/p/secret/tasks/2/claim", none.clone()),
        403
    );
    assert_eq!(
        call("POST", &sam, "/p/demo/tasks/2/claim", none.clone()),
        404
    );
    assert_eq!(call("POST", &ana, "/p/demo/tasks/1/fly", none.clone()), 404);
    assert_eq!(
        call(
            "POST",
            &ana,
            "/p/secret/tasks/2/hand",
            serde_json::json!({"to": "Lee"})
        ),
        403
    );
    assert_eq!(
        call(
            "POST",
            &ana,
            "/p/demo/tasks",
            serde_json::json!({"title": ""})
        ),
        400
    );

    // MCP: an agent lists and claims through the same tasks.
    let mcp = |body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("{}/mcp?machine=dev", server.base))
            .header("Authorization", format!("Bearer {ana}"))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(body.to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        json(&mut response)
    };
    let tool = |name: &str, arguments: serde_json::Value| {
        mcp(
            serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}}),
        )
    };
    let listed = tool("list_tasks", serde_json::json!({"state": "open"}));
    let items = &listed["result"]["structuredContent"]["items"];
    assert_eq!(items[0]["title"], "Rotate the keys", "{listed}");
    let claimed = tool(
        "claim_task",
        serde_json::json!({"project": "secret", "task": 2}),
    );
    assert_eq!(
        claimed["result"]["structuredContent"]["state"], "claimed",
        "{claimed}"
    );
    let refused = tool("add_task", serde_json::json!({"project": "demo"}));
    assert_eq!(refused["result"]["isError"], true, "{refused}");

    // Work shows who works on what, in the projects each person reads.
    let tasks = |token: &str, query: &str| {
        let mut response = http
            .get(&format!("{}/work/tasks{query}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .unwrap();
        let status = response.status().as_u16();
        (status, response.body_mut().read_to_string().unwrap())
    };
    let (status, page) = tasks(&ana, "");
    assert_eq!(status, 200);
    assert!(page.contains("#2 Rotate the keys"), "{page}");
    assert!(page.contains("#1 Fix the login"), "{page}");
    assert!(
        page.contains("href=\"/work/tasks?project=secret\""),
        "{page}"
    );
    let (_, page) = tasks(&ana, "?project=demo");
    assert!(
        page.contains("href=\"/work/tasks?project=demo\" aria-current=\"page\""),
        "{page}"
    );
    let (_, page) = tasks(&sam, "");
    assert!(!page.contains("Rotate"), "{page}");
    assert!(!page.contains("/work/tasks?project=secret"), "{page}");
    assert!(page.contains("merged"), "{page}");
    assert_eq!(tasks(&sam, "?project=secret").0, 403);
    let mut home = http
        .get(&format!("{}/", server.base))
        .header("Authorization", format!("Bearer {ana}"))
        .call()
        .unwrap();
    let home = home.body_mut().read_to_string().unwrap();
    assert!(home.contains("href=\"/work\""), "{home}");
}

#[test]
fn a_person_keeps_the_tags_and_agents_use_them() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // Ana's agent works on dev; Sam works himself on lab.
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        if machine == "dev" {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for (machine, token) in [("dev", &ana), ("lab", &sam)] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };

    // A person adds tags; names are normalized on the way in.
    let added = text(&run(
        "lab",
        &["tags", "add", "#MacOS", "Apple's desktop system"],
        "",
    ));
    assert!(added.contains("#macos"), "{added}");
    text(&run(
        "lab",
        &["tags", "add", "rust", "The Rust language"],
        "",
    ));
    text(&run("lab", &["tags", "alias", "osx", "macos"], ""));
    let listed = text(&run("dev", &["tags"], ""));
    assert!(
        listed.contains("#macos\tApple's desktop system  (aliases: #osx)"),
        "{listed}"
    );
    assert!(listed.contains("#rust\tThe Rust language"), "{listed}");
    // An agent never adds a tag itself, and a bad name is refused.
    assert!(failed(run("dev", &["tags", "add", "linux", "Linux"], "")).contains("agent"));
    assert!(failed(run("lab", &["tags", "add", "a_b!", "x"], "")).contains("not a tag name"));

    // Tags on a task: an alias saves the tag, an unknown one names the closest.
    let added = text(&run(
        "dev",
        &[
            "tasks",
            "add",
            "Fix the dock",
            "--project",
            "demo",
            "--tag",
            "osx",
        ],
        "",
    ));
    assert_eq!(added.trim(), "added task 1 to demo");
    let tagged = text(&run("dev", &["tasks", "tag", "1", "+rust"], ""));
    assert_eq!(tagged.trim(), "task 1: #macos #rust");
    let wrong = failed(run("dev", &["tasks", "tag", "1", "+macso"], ""));
    assert!(
        wrong.contains("#macso is not a tag; #macos is the closest one"),
        "{wrong}"
    );
    let untagged = text(&run("dev", &["tasks", "tag", "1", "-rust"], ""));
    assert_eq!(untagged.trim(), "task 1: #macos");
    let shown = text(&run("dev", &["tasks", "list", "--project", "demo"], ""));
    assert!(shown.contains("Fix the dock #macos"), "{shown}");

    // Tags on a doc: written to its frontmatter, checked on every write.
    text(&run(
        "dev",
        &["docs", "put", "dock", "-", "--project", "demo"],
        "---\ntitle: Dock\ntags: [OSX, rust]\n---\n\n# Dock\n",
    ));
    let doc = std::fs::read_to_string(data_dir.join("projects/demo/docs/dock/index.md")).unwrap();
    assert!(doc.contains("tags: [macos, rust]"), "{doc}");
    let refused = failed(run(
        "dev",
        &["docs", "put", "dock", "-", "--project", "demo"],
        "---\ntitle: Dock\ntags: [windows]\n---\n\n# Dock\n",
    ));
    assert!(refused.contains("#windows is not a tag"), "{refused}");

    // A doc from before the vocabulary keeps the names it carries through a
    // whole write and a tag change, and takes no other unlisted name.
    let old = data_dir.join("projects/demo/docs/old/index.md");
    std::fs::create_dir_all(old.parent().unwrap()).unwrap();
    let first = "---\ntitle: Old\ntags: legacy, n+1\n---\n\n# Old\n";
    std::fs::write(&old, first).unwrap();
    let second = first.replace("# Old", "# Old, edited");
    let base = |text: &str| ag_core::docs::revision(text);
    let put = |body: &str, base: &str| {
        let args = [
            "docs",
            "put",
            "old",
            "-",
            "--project",
            "demo",
            "--base",
            base,
        ];
        run("dev", &args, body)
    };
    text(&put(&second, &base(first)));
    assert_eq!(std::fs::read_to_string(&old).unwrap(), second);
    let refused = failed(put(
        &second.replace("legacy", "legacy, windows"),
        &base(&second),
    ));
    assert!(refused.contains("#windows is not a tag"), "{refused}");
    assert!(!refused.contains("legacy"), "{refused}");
    text(&run(
        "dev",
        &["docs", "tag", "old", "+rust", "--project", "demo"],
        "",
    ));
    let doc = std::fs::read_to_string(&old).unwrap();
    assert!(doc.contains("tags: [legacy, n+1, rust]"), "{doc}");
    let tagged = text(&run(
        "dev",
        &["docs", "tag", "dock", "-rust", "--project", "demo"],
        "",
    ));
    assert_eq!(tagged.trim(), "dock: #macos");

    // A rename moves every item and keeps the old name as an alias.
    let renamed = text(&run("lab", &["tags", "rename", "macos", "mac"], ""));
    assert!(renamed.contains("#macos"), "{renamed}");
    let doc = std::fs::read_to_string(data_dir.join("projects/demo/docs/dock/index.md")).unwrap();
    assert!(doc.contains("tags: [mac]"), "{doc}");
    let shown = text(&run("dev", &["tasks", "show", "1"], ""));
    assert!(shown.contains("#mac"), "{shown}");
    let shown = text(&run("dev", &["tags", "show", "mac"], ""));
    assert!(
        shown.contains("#osx") && shown.contains("#macos"),
        "{shown}"
    );

    // A retired tag stays on items that have it, but goes on no new one.
    text(&run("lab", &["tags", "retire", "rust"], ""));
    text(&run(
        "dev",
        &["tasks", "add", "Ship it", "--project", "demo"],
        "",
    ));
    let retired = failed(run("dev", &["tasks", "tag", "2", "+rust"], ""));
    assert!(retired.contains("retired"), "{retired}");
}

#[test]
fn a_tag_in_any_search_keeps_what_carries_it() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    std::fs::create_dir_all(data_dir.join("projects/secret/docs")).unwrap();
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for (machine, token) in [("home", &ana), ("lab", &sam)] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    text(&run(
        "home",
        &["tags", "add", "macos", "Apple's desktop system"],
        "",
    ));
    text(&run(
        "home",
        &["tags", "add", "rust", "The Rust language"],
        "",
    ));
    text(&run("home", &["tags", "alias", "osx", "macos"], ""));
    for (project, name, tags, body) in [
        ("demo", "dock", "[macos, rust]", "The dock hides."),
        ("demo", "menu", "[macos]", "The menu bar fills."),
        ("demo", "plain", "[]", "Only the word macos."),
        ("secret", "keys", "[macos]", "The keychain."),
    ] {
        text(&run(
            "home",
            &["docs", "put", name, "-", "--project", project],
            &format!("---\ntitle: {name}\ntags: {tags}\n---\n\n{body}\n"),
        ));
    }
    text(&run(
        "home",
        &[
            "tasks",
            "add",
            "Fix the dock",
            "--project",
            "demo",
            "--tag",
            "macos",
        ],
        "",
    ));
    text(&run(
        "home",
        &["tasks", "add", "Fix the menu", "--project", "demo"],
        "",
    ));

    // A #tag, or an alias of one, keeps only the docs that carry it.
    let found = text(&run("lab", &["search", "#osx"], ""));
    assert!(
        found.contains("demo/dock") && found.contains("demo/menu"),
        "{found}"
    );
    assert!(!found.contains("demo/plain"), "{found}");
    assert!(!found.contains("secret/keys"), "{found}");
    assert!(found.contains("dock  #macos  #rust"), "{found}");
    // Several tags must all match, and --tag adds one.
    let found = text(&run(
        "lab",
        &["search", "--tag", "macos", "--tag", "rust"],
        "",
    ));
    assert!(
        found.contains("demo/dock") && !found.contains("demo/menu"),
        "{found}"
    );
    let found = text(&run("lab", &["search", "menu", "--tag", "osx"], ""));
    assert!(
        found.contains("demo/menu") && !found.contains("demo/dock"),
        "{found}"
    );
    let found = text(&run("home", &["search", "#macos"], ""));
    assert!(found.contains("secret/keys"), "{found}");

    // Counts cover only the projects the reader may read.
    let listed = text(&run("lab", &["tags"], ""));
    assert!(
        listed.contains("#macos\tApple's desktop system  [2 docs, 1 task]  (aliases: #osx)"),
        "{listed}"
    );
    let listed = text(&run("home", &["tags"], ""));
    assert!(listed.contains("[3 docs, 1 task]"), "{listed}");

    // The palette offers tags as # is typed and finds tasks by tag too.
    let http = client();
    let search = |query: &str| {
        let mut got = http
            .get(format!("{}/search/results?q={query}", server.base))
            .header("Authorization", format!("Bearer {sam}"))
            .call()
            .unwrap();
        serde_json::from_str::<serde_json::Value>(&got.body_mut().read_to_string().unwrap())
            .unwrap()
    };
    let typing = search("%23ma");
    assert_eq!(typing["tags"][0]["name"], "macos", "{typing}");
    assert_eq!(typing["tags"][0]["docs"], 2, "{typing}");
    let tagged = search("fix%20%23osx");
    let tasks = tagged["tasks"].as_array().unwrap();
    assert_eq!(tasks.len(), 1, "{tagged}");
    assert_eq!(tasks[0]["tags"][0], "macos", "{tagged}");
    let both = search("%23macos%20%23rust");
    let hits: Vec<&str> = both["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["title"].as_str().unwrap())
        .collect();
    assert_eq!(hits, ["dock"]);
}

#[test]
fn an_agent_proposes_a_tag_and_its_person_decides() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // Ana's agent works on dev, Ana herself on home, Sam on lab.
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        if machine == "dev" {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for (machine, token) in [("dev", &ana), ("home", &ana), ("lab", &sam)] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    let doc =
        || std::fs::read_to_string(data_dir.join("projects/demo/docs/dock/index.md")).unwrap();
    text(&run(
        "lab",
        &["tags", "add", "macos", "Apple's desktop system"],
        "",
    ));

    // A tag in use is the answer; a person never proposes.
    let known = text(&run(
        "dev",
        &["tags", "propose", "MacOS", "the dock", "--project", "demo"],
        "",
    ));
    assert_eq!(known.trim(), "#macos is a tag already: use it");
    assert!(
        failed(run(
            "home",
            &["tags", "propose", "sonoma", "why", "--project", "demo"],
            ""
        ))
        .contains("only an agent proposes")
    );

    // The agent proposes, and uses the tag while it waits.
    let proposed = text(&run(
        "dev",
        &[
            "tags",
            "propose",
            "sonoma",
            "notes for macOS 15",
            "--project",
            "demo",
        ],
        "",
    ));
    assert!(
        proposed.contains("proposed #sonoma: use it while it waits on a person (approval 1)"),
        "{proposed}"
    );
    text(&run(
        "dev",
        &[
            "tasks",
            "add",
            "Fix the dock",
            "--project",
            "demo",
            "--tag",
            "sonoma",
        ],
        "",
    ));
    text(&run(
        "dev",
        &["docs", "put", "dock", "-", "--project", "demo"],
        "---\ntitle: Dock\ntags: [sonoma, macos]\n---\n\n# Dock\n",
    ));
    let waits = failed(run(
        "lab",
        &[
            "tasks",
            "add",
            "Other",
            "--project",
            "demo",
            "--tag",
            "sonoma",
        ],
        "",
    ));
    assert!(waits.contains("waits on a person's approval"), "{waits}");
    let listed = text(&run("lab", &["tags"], ""));
    assert!(
        listed.contains("proposed, waiting on a person:"),
        "{listed}"
    );
    assert!(listed.contains("#sonoma\tin demo, approval 1"), "{listed}");
    assert!(listed.contains("notes for macOS 15"), "{listed}");
    let queued = text(&run(
        "home",
        &["approvals", "list", "--project", "demo"],
        "",
    ));
    assert!(queued.contains("add the tag #sonoma"), "{queued}");

    // Only Ana, whose agent proposed it, decides; never the agent.
    assert!(failed(run("lab", &["tags", "approve", "sonoma"], "")).contains("only Ana"));
    assert!(failed(run("dev", &["tags", "approve", "sonoma"], "")).contains("agent"));
    let approved = text(&run(
        "home",
        &["tags", "approve", "sonoma", "--rename-to", "macos-sonoma"],
        "",
    ));
    assert_eq!(
        approved.trim(),
        "approved #sonoma as #macos-sonoma; its tasks and 1 doc carry #macos-sonoma"
    );
    assert!(doc().contains("tags: [macos-sonoma, macos]"), "{}", doc());
    let shown = text(&run("lab", &["tasks", "show", "1"], ""));
    assert!(shown.contains("#macos-sonoma"), "{shown}");
    text(&run("lab", &["tasks", "tag", "1", "+macos-sonoma"], ""));

    // A name close to a tag in use says so; a no from the queue declines
    // it and takes it off every item.
    let close = text(&run(
        "dev",
        &["tags", "propose", "macso", "typo test", "--project", "demo"],
        "",
    ));
    assert!(close.contains("#macos is close"), "{close}");
    text(&run(
        "dev",
        &["docs", "tag", "dock", "+macso", "--project", "demo"],
        "",
    ));
    text(&run("dev", &["tasks", "tag", "1", "+macso"], ""));
    text(&run(
        "home",
        &["approvals", "deny", "2", "--project", "demo"],
        "",
    ));
    assert!(doc().contains("tags: [macos-sonoma, macos]"), "{}", doc());
    let shown = text(&run("lab", &["tasks", "show", "1"], ""));
    assert!(
        shown
            .lines()
            .next()
            .unwrap()
            .ends_with("Fix the dock #macos-sonoma\tanyone"),
        "{shown}"
    );
    let listed = text(&run("lab", &["tags"], ""));
    assert!(
        !listed.contains("macso") && !listed.contains("proposed"),
        "{listed}"
    );
}

#[test]
fn tags_show_as_chips_with_their_own_page_and_cards_in_the_web_view() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        if machine == "dev" {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for machine in ["dev", "home"] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    text(&run(
        "home",
        &["tags", "add", "macos", "Apple's desktop system"],
        "",
    ));
    text(&run("home", &["tags", "alias", "osx", "macos"], ""));
    text(&run(
        "dev",
        &[
            "tags",
            "propose",
            "sonoma",
            "notes for macOS 15",
            "--project",
            "demo",
        ],
        "",
    ));
    text(&run(
        "dev",
        &["docs", "put", "dock", "-", "--project", "demo"],
        "---\ntitle: Dock\ntags: [osx, sonoma]\n---\n\n# Dock\n",
    ));
    text(&run(
        "dev",
        &[
            "tasks",
            "add",
            "Fix the dock",
            "--project",
            "demo",
            "--tag",
            "macos",
        ],
        "",
    ));

    let signed = http
        .post(&url("/sign-in"))
        .header("Origin", &server.base)
        .send_form([("token", token.as_str()), ("next", "/")])
        .unwrap();
    let cookie = signed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let page = |path: &str| {
        let mut got = http
            .get(&url(path))
            .header("Cookie", &cookie)
            .call()
            .unwrap();
        assert_eq!(got.status().as_u16(), 200, "{path}");
        got.body_mut().read_to_string().unwrap()
    };

    // A doc row carries its tags as chips, an alias shown as its tag, and
    // a tag that waits on a person as a dashed chip.
    let chip =
        r##"data-tag-href="/search?q=%23macos" title="Apple&#39;s desktop system">#macos</span>"##;
    let pending = r##"<span class="tag-chip pending" data-tag-href="/search?q=%23sonoma""##;
    let project = page("/p/demo");
    assert!(project.contains(chip), "{project}");
    assert!(project.contains(pending), "{project}");
    assert!(!project.contains("#osx"), "{project}");
    // The doc page and a task link the chip to a search by that tag.
    let link = r##"<a class="tag-chip" href="/search?q=%23macos""##;
    let doc = page("/p/demo/docs/dock");
    assert!(doc.contains(link), "{doc}");
    assert!(page("/p/demo/tasks/1").contains(link));
    assert!(page("/work/tasks").contains(link));

    // A search by a tag names the tag and finds its docs and tasks.
    let found = page("/search?q=%23osx");
    assert!(found.contains(r#"href="/tags#tag-macos""#), "{found}");
    assert!(found.contains("Apple&#39;s desktop system"), "{found}");
    assert!(found.contains("Fix the dock"), "{found}");
    assert!(found.contains("/p/demo/docs/dock"), "{found}");
    assert!(page("/search?q=%23nope").contains("is not in the tag list"));

    // The Tags page lists every tag, its aliases and what is proposed.
    let tags = page("/tags");
    assert!(tags.contains(r#"id="tag-macos""#), "{tags}");
    assert!(tags.contains("#osx"), "{tags}");
    assert!(tags.contains("notes for macOS 15"), "{tags}");
    assert!(tags.contains(r#"href="/approvals/1""#), "{tags}");

    // The approvals queue shows a tag card that can make it an alias.
    let approvals = page("/approvals");
    assert!(approvals.contains("tag-card"), "{approvals}");
    assert!(approvals.contains("notes for macOS 15"), "{approvals}");
    assert!(
        approvals.contains(r#"action="/approvals/1/alias""#),
        "{approvals}"
    );
    let decided = http
        .post(&url("/approvals/1/alias"))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("note", ""), ("to", "#macos")])
        .unwrap();
    assert_eq!(decided.status().as_u16(), 303);
    let listed = text(&run("home", &["tags"], ""));
    assert!(listed.contains("#sonoma"), "{listed}");
    assert!(!listed.contains("proposed"), "{listed}");
    let doc = std::fs::read_to_string(data_dir.join("projects/demo/docs/dock/index.md")).unwrap();
    assert!(doc.contains("tags: [macos]"), "{doc}");
    assert!(!page("/p/demo").contains("tag-chip pending"));
}

#[test]
fn a_runner_takes_a_run_over_the_api() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    assert!(
        !ag(&["browser", "set", "wss://pool.example/?token=x"])
            .status
            .success()
    );
    text(&ag(&["browser", "set", "wss://pool.example/chromium"]));
    assert_eq!(
        text(&ag(&["browser", "show"])).trim(),
        "wss://pool.example/chromium"
    );
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}/api/v1{path}", server.base);
    let call = |method: &str, path: &str, token: &str, body: Option<&str>| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(url(path))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.unwrap_or("").to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap();
        (status, text)
    };
    let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).unwrap();

    let (status, _) = call(
        "POST",
        "/runners",
        &ana,
        Some(r#"{"name":"dev","harnesses":["claude"],"projects":["demo"]}"#),
    );
    assert_eq!(status, 200);
    let (status, none) = call("POST", "/runners/dev/claim?wait=0", &ana, None);
    assert_eq!((status, none.as_str()), (204, ""));

    let (status, asked) = call(
        "POST",
        "/runs",
        &ana,
        Some(r#"{"project":"demo","prompt":"Fix the login"}"#),
    );
    assert_eq!(status, 201, "{asked}");
    let id = json(&asked)["id"].as_i64().unwrap();
    // Sam has no runner, and Ana's runner is not Sam's.
    assert_eq!(call("POST", "/runners/dev/claim?wait=0", &sam, None).0, 404);

    let (status, claimed) = call("POST", "/runners/dev/claim?wait=1", &ana, None);
    assert_eq!(status, 200, "{claimed}");
    let claimed = json(&claimed);
    assert_eq!(claimed["browser"], "wss://pool.example/chromium");
    let agent = claimed["token"].as_str().unwrap().to_string();
    assert!(agent.starts_with("aga_"));
    let (_, me) = call("GET", "/whoami", &agent, None);
    assert_eq!(json(&me)["actor"], "claude, started by Ana, on dev");

    let (status, pushed) = call(
        "POST",
        &format!("/runs/{id}/output"),
        &ana,
        Some("working\n"),
    );
    assert_eq!(
        (status, json(&pushed)["stop"].as_bool()),
        (200, Some(false))
    );
    assert_eq!(call("GET", &format!("/runs/{id}/log"), &sam, None).0, 403);
    let (_, log) = call("GET", &format!("/runs/{id}/log?from=0"), &agent, None);
    assert_eq!(json(&log)["text"], "working\n");
    let (_, stopped) = call("POST", &format!("/runs/{id}/stop"), &agent, None);
    assert_eq!(json(&stopped)["stop_requested"], true);
    let (_, pushed) = call("POST", &format!("/runs/{id}/output"), &ana, Some(""));
    assert_eq!(json(&pushed)["stop"], true);
    let (status, ended) = call(
        "POST",
        &format!("/runs/{id}/end"),
        &ana,
        Some(r#"{"exit_code":143,"branch":"ag/run-1"}"#),
    );
    assert_eq!(status, 200, "{ended}");
    assert_eq!(json(&ended)["state"], "stopped");
    assert_eq!(call("GET", "/whoami", &agent, None).0, 401);
    let (_, runs) = call("GET", "/runs?state=all", &sam, None);
    assert_eq!(json(&runs)[0]["state"], "stopped");
    let (_, runners) = call("GET", "/runners", &sam, None);
    assert_eq!(json(&runners)[0]["name"], "dev");

    // The same runs through MCP, as an agent asks for them.
    let mcp = |token: &str, tool: &str, args: serde_json::Value| {
        let body = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": tool, "arguments": args}});
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(format!("{}/mcp?machine=dev", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .body(body.to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        json(&response.body_mut().read_to_string().unwrap())["result"].clone()
    };
    let started = mcp(
        &ana,
        "start_run",
        serde_json::json!({"project": "demo", "prompt": "Write the docs", "machine": "dev"}),
    );
    assert_eq!(started["isError"], false, "{started}");
    let second = started["structuredContent"]["id"].as_i64().unwrap();
    let listed = mcp(&sam, "list_runs", serde_json::json!({"project": "demo"}));
    assert_eq!(
        listed["structuredContent"]["items"][0]["prompt"], "Write the docs",
        "{listed}"
    );
    // Sam reads the run but not its output, which is Ana's.
    let read = mcp(&sam, "read_run", serde_json::json!({"run": second}));
    assert_eq!(
        read["structuredContent"]["run"]["state"], "queued",
        "{read}"
    );
    assert!(read["structuredContent"]["log"].is_null(), "{read}");
    let refused = mcp(&sam, "stop_run", serde_json::json!({"run": second}));
    assert_eq!(refused["isError"], true, "{refused}");
    let stopped = mcp(&ana, "stop_run", serde_json::json!({"run": second}));
    assert_eq!(
        stopped["structuredContent"]["state"], "stopped",
        "{stopped}"
    );

    let runs = http
        .get(&format!("{}/work/runs", server.base))
        .header("Authorization", format!("Bearer {sam}"))
        .call()
        .unwrap()
        .body_mut()
        .read_to_string()
        .unwrap();
    assert!(runs.contains("Ended"), "{runs}");
    assert!(runs.contains("Run 2: <bdi>Write the docs"), "{runs}");
    assert!(runs.contains("Runners"), "{runs}");
}

#[test]
fn a_runner_starts_an_agent_that_finishes_its_task() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let ana = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // A repo of the project on dev, and a stand-in for Claude Code that
    // says what it got and finishes its task as the run's agent.
    let repo = sb.root.join("demo-repo");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(repo.join("README.md"), "demo\n").unwrap();
    sb.git(&repo, &["add", "README.md"]);
    sb.git(&repo, &["commit", "--quiet", "-m", "first"]);
    let bin = sb.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ag"), bin.join("ag")).unwrap();
    std::fs::write(
        bin.join("claude"),
        "#!/bin/sh\n\
         echo \"prompt: $2\"\n\
         echo \"run $AG_RUN task $AG_TASK token ${AG_TOKEN%%_*}\"\n\
         git rev-parse --abbrev-ref HEAD\n\
         case \"$2\" in fail*) exit 3 ;; esac\n\
         ag tasks done \"$AG_TASK\" --note fixed\n",
    )
    .unwrap();
    std::fs::set_permissions(bin.join("claude"), std::fs::Permissions::from_mode(0o755)).unwrap();
    // The runner offers each harness on its PATH, so the test names all of
    // it: the PATH of the machine can hold a real codex or rex.
    std::os::unix::fs::symlink(common::which("git").unwrap(), bin.join("git")).unwrap();
    let run = |args: &[&str], input: &str| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", &sb.root, args)
            .env("PATH", &bin)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
    ));
    text(&run(&["remote", "login"], &format!("{ana}\n")));
    let repo_flag = format!("demo={}", repo.display());
    let runner = |extra: &[&str]| {
        let mut args = vec![
            "runner", "start", "--once", "--wait", "3", "--repo", &repo_flag,
        ];
        args.extend_from_slice(extra);
        text(&run(&args, ""))
    };
    assert!(runner(&[]).contains("no run came"));

    text(&run(
        &["tasks", "add", "Fix the login", "--project", "demo"],
        "",
    ));
    let asked = text(&run(&["run", "--task", "1"], ""));
    assert_eq!(
        asked.trim(),
        "asked for run 1 in demo: claude on any runner of yours"
    );
    let queued = text(&run(&["runs"], ""));
    assert!(
        queued.contains("1\tqueued\tdemo\tclaude\tTask 1 in demo: Fix the login"),
        "{queued}"
    );

    let done = runner(&[]);
    assert!(
        done.contains("runner dev of Ana runs claude for demo"),
        "{done}"
    );
    assert!(done.contains("run 1 done"), "{done}");
    let shown = text(&run(&["runs", "show", "1"], ""));
    assert!(
        shown.contains("run 1 done, exit 0, on the branch ag/run-1"),
        "{shown}"
    );
    let log = text(&run(&["runs", "log", "1"], ""));
    assert!(
        log.contains("prompt: Task 1 in demo: Fix the login"),
        "{log}"
    );
    assert!(log.contains("run 1 task 1 token aga"), "{log}");
    assert!(log.contains("ag/run-1"), "{log}");
    let task = text(&run(&["tasks", "show", "1"], ""));
    assert!(
        task.contains("claude, started by Ana, on dev done: fixed"),
        "{task}"
    );

    // A harness that fails ends its run as failed; the branch stays.
    text(&run(
        &["run", "--project", "demo", "fail", "on", "purpose"],
        "",
    ));
    let failed = runner(&[]);
    assert!(failed.contains("run 2 failed"), "{failed}");
    let all = text(&run(&["runs", "list", "--state", "all"], ""));
    assert!(
        all.contains("2\tfailed\tdemo\tclaude on dev\tfail on purpose"),
        "{all}"
    );
    let branches = sb.git(&repo, &["branch", "--list", "ag/*"]);
    assert!(branches.contains("ag/run-2"), "{branches}");
}

#[test]
fn a_browser_signs_in_to_the_server_with_a_form() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let doc = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(doc.parent().unwrap()).unwrap();
    std::fs::write(
        &doc,
        "---\ntitle: Plan\ntype: plan\nstatus: draft\n---\n\nShip it.\n",
    )
    .unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let browser = "text/html,application/xhtml+xml";

    let mut wall = http
        .get(&url("/p/demo/docs/plan"))
        .header("Accept", browser)
        .call()
        .unwrap();
    assert_eq!(wall.status().as_u16(), 401);
    let wall = wall.body_mut().read_to_string().unwrap();
    assert!(
        wall.contains(r#"<form method="post" action="/sign-in""#),
        "{wall}"
    );
    assert!(
        wall.contains(r#"name="next" value="/p/demo/docs/plan""#),
        "{wall}"
    );
    assert!(
        wall.contains("ag server token add"),
        "the help says how to get a token: {wall}"
    );
    assert!(!wall.contains("Ship it."), "{wall}");

    let style = wall
        .split("href=\"")
        .find_map(|rest| {
            rest.split('"')
                .next()
                .filter(|h| h.starts_with("/assets/style-"))
        })
        .unwrap()
        .to_string();
    assert_eq!(
        http.get(&url(&style)).call().unwrap().status().as_u16(),
        200
    );

    let started = ureq::http::Request::builder()
        .method("POST")
        .uri(url("/api/v1/sessions"))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .body(r#"{"agent":"claude","machine":"dev"}"#.to_string())
        .unwrap();
    let mut started = http.run(started).unwrap();
    let agent_token = json(&mut started)["token"].as_str().unwrap().to_string();
    let sign_in = |token: &str| {
        http.post(&url("/sign-in"))
            .header("Origin", &server.base)
            .header("Accept", browser)
            .send_form([("token", token), ("next", "/p/demo/docs/plan")])
            .unwrap()
    };
    let agent = sign_in(&agent_token);
    assert_eq!(
        agent.status().as_u16(),
        401,
        "an agent's token does not sign a browser in"
    );
    assert!(agent.headers().get("set-cookie").is_none());

    let signed = sign_in(&token);
    assert_eq!(signed.status().as_u16(), 303);
    assert_eq!(
        signed.headers().get("location").unwrap(),
        "/p/demo/docs/plan"
    );
    let cookie = signed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(cookie.starts_with("ag_session=agw_"), "{cookie}");
    let mut page = http
        .get(&url("/p/demo/docs/plan"))
        .header("Cookie", &cookie)
        .call()
        .unwrap();
    assert_eq!(page.status().as_u16(), 200);
    assert!(
        page.body_mut()
            .read_to_string()
            .unwrap()
            .contains("Ship it.")
    );

    for origin in [None, Some("null"), Some("https://other.example")] {
        let mut post = http.post(&url("/sign-in")).header("Accept", browser);
        if let Some(origin) = origin {
            post = post.header("Origin", origin);
        }
        let refused = post
            .send_form([("token", token.as_str()), ("next", "/")])
            .unwrap();
        assert_eq!(refused.status().as_u16(), 403, "origin {origin:?}");
        assert!(refused.headers().get("set-cookie").is_none());
    }

    // A database that cannot store the sign-in is the server's fault, not
    // a wrong token.
    let db = rusqlite::Connection::open(data_dir.join("server.sqlite")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER no_sign_in BEFORE INSERT ON tokens
         WHEN NEW.label = 'web sign-in'
         BEGIN SELECT RAISE(ABORT, 'disk is full'); END;",
    )
    .unwrap();
    let mut broken = sign_in(&token);
    assert_eq!(broken.status().as_u16(), 500);
    assert!(broken.headers().get("set-cookie").is_none());
    let broken = broken.body_mut().read_to_string().unwrap();
    assert!(!broken.contains("not accepted"), "{broken}");
}

#[test]
fn an_agent_asks_a_person_for_a_yes() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    std::fs::create_dir_all(data_dir.join("projects/secret/docs")).unwrap();
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);

    // Ana's agent works on dev, Ana herself on home, and Sam on lab.
    let command = |machine: &str, args: &[&str]| {
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        if machine == "dev" {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        }
        command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        command
    };
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut child = command(machine, args).spawn().unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for (machine, token) in [("dev", &ana), ("home", &ana), ("lab", &sam)] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };

    // A person never asks; they just go ahead.
    assert!(
        failed(run(
            "home",
            &[
                "approvals",
                "ask",
                "git push origin main",
                "--project",
                "demo"
            ],
            ""
        ))
        .contains("only an agent session asks")
    );
    let asked = text(&run(
        "dev",
        &[
            "approvals",
            "ask",
            "git push origin main",
            "--kind",
            "merge",
            "--project",
            "demo",
            "--details",
            "the fix for the login loop",
        ],
        "",
    ));
    assert!(
        asked.contains(
            "1\tpending\tdemo\tmerge\trun git push origin main\tclaude, started by Ana, on dev"
        ),
        "{asked}"
    );
    assert!(asked.contains("ag approvals wait 1"), "{asked}");
    // Asking again gives the same question.
    let again = text(&run(
        "dev",
        &[
            "approvals",
            "ask",
            "git push origin main",
            "--kind",
            "merge",
            "--project",
            "demo",
        ],
        "",
    ));
    assert!(again.starts_with("1\tpending"), "{again}");

    // The agent never decides, not even its own question.
    assert!(
        failed(run("dev", &["approvals", "approve", "1"], "")).contains("an agent never approves")
    );

    // The agent waits while Ana says yes.
    let waiting = command("dev", &["approvals", "wait", "1", "--timeout", "60"])
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_secs(1));
    let open = text(&run("home", &["approvals", "list", "--everywhere"], ""));
    assert!(open.contains("1\tpending\tdemo"), "{open}");
    let yes = text(&run(
        "home",
        &["approvals", "approve", "1", "--note", "go ahead"],
        "",
    ));
    assert!(yes.starts_with("1\tapproved"), "{yes}");
    let waited = waiting.wait_with_output().unwrap();
    assert_eq!(text(&waited).trim(), "approval 1 approved by Ana: go ahead");
    assert!(failed(run("home", &["approvals", "deny", "1"], "")).contains("already approved"));

    // Secrets are for the person behind the session to approve.
    let secret = text(&run(
        "dev",
        &[
            "approvals",
            "ask",
            "production",
            "--kind",
            "secret",
            "--project",
            "demo",
        ],
        "",
    ));
    assert!(secret.contains("2\tpending\tdemo\tsecret\tuse the production secrets"));
    assert!(failed(run("lab", &["approvals", "approve", "2"], "")).contains("only Ana"));
    text(&run(
        "home",
        &["approvals", "deny", "2", "--note", "not today"],
        "",
    ));
    assert!(
        failed(run("dev", &["approvals", "wait", "2"], ""))
            .contains("approval 2 denied by Ana: not today")
    );
    let shown = text(&run("home", &["approvals", "show", "2"], ""));
    assert!(shown.contains("denied by Ana at "), "{shown}");

    // Sam never sees a closed project's questions.
    text(&run(
        "dev",
        &["approvals", "ask", "terraform apply", "--project", "secret"],
        "",
    ));
    let seen = text(&run(
        "lab",
        &["approvals", "list", "--everywhere", "--state", "all"],
        "",
    ));
    assert!(!seen.contains("terraform"), "{seen}");
    assert!(seen.contains("git push origin main"), "{seen}");
    assert!(failed(run("lab", &["approvals", "show", "3"], "")).contains("no approval 3"));
}

#[test]
fn a_person_answers_an_agent_in_the_web_view() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let person = format!("Bearer {token}");
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);

    // Ana's agent asks over MCP.
    let mcp = url("/mcp?machine=dev");
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", &person);
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        http.run(request.body(body.to_string()).unwrap()).unwrap()
    };
    let opened = post(
        None,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "1"}}}),
    );
    let session = opened
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    post(
        Some(&session),
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    let mut next = 1;
    let mut call = |tool: &str, args: serde_json::Value| {
        next += 1;
        let mut answered = post(
            Some(&session),
            serde_json::json!({"jsonrpc": "2.0", "id": next, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        );
        let answered = json(&mut answered);
        assert_eq!(answered["result"]["isError"], false, "{answered}");
        answered["result"]["structuredContent"].clone()
    };
    let asked = call(
        "request_approval",
        serde_json::json!({"project": "demo", "kind": "merge",
            "subject": "git push origin main", "details": "the login fix", "wait": 0}),
    );
    assert_eq!(asked["state"], "pending", "{asked}");
    assert_eq!(asked["id"], 1);
    assert_eq!(asked["asked_by"], "claude, started by Ana, on dev");
    let listed = call("list_approvals", serde_json::json!({}));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(1),
        "{listed}"
    );

    // Ana signs in and sees the question with a yes and a no.
    let signed = http
        .post(&url("/sign-in"))
        .header("Origin", &server.base)
        .send_form([("token", token.as_str()), ("next", "/approvals")])
        .unwrap();
    let cookie = signed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let page = |path: &str| {
        let mut got = http
            .get(&url(path))
            .header("Cookie", &cookie)
            .call()
            .unwrap();
        assert_eq!(got.status().as_u16(), 200, "{path}");
        got.body_mut().read_to_string().unwrap()
    };
    let approvals = page("/approvals");
    assert!(approvals.contains("Wants to merge"), "{approvals}");
    let command = "<code>git push origin main</code>";
    assert!(approvals.contains(command), "{approvals}");
    assert!(approvals.contains("the login fix"), "{approvals}");
    assert!(
        approvals.contains(r#"action="/approvals/1/approve""#),
        "{approvals}"
    );
    let work = page("/work");
    assert!(work.contains("1 question waits for a yes"), "{work}");
    assert!(page("/").contains(r#"data-reason="approval">"#));

    // A post from another site is refused.
    let foreign = http
        .post(&url("/approvals/1/approve"))
        .header("Cookie", &cookie)
        .header("Origin", "https://elsewhere.example")
        .send_form([("note", "")])
        .unwrap();
    assert_eq!(foreign.status().as_u16(), 403);

    // An agent's own token never decides, even from a form.
    let started = ureq::http::Request::builder()
        .method("POST")
        .uri(url("/api/v1/sessions"))
        .header("Authorization", &person)
        .header("Content-Type", "application/json")
        .body(r#"{"agent":"codex","machine":"lab"}"#.to_string())
        .unwrap();
    let mut started = http.run(started).unwrap();
    let agent_token = json(&mut started)["token"].as_str().unwrap().to_string();
    let by_agent = http
        .post(&url("/approvals/1/approve"))
        .header("Authorization", format!("Bearer {agent_token}"))
        .header("Origin", &server.base)
        .send_form([("note", "")])
        .unwrap();
    assert_eq!(by_agent.status().as_u16(), 403);

    let yes = http
        .post(&url("/approvals/1/approve"))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("note", "ship it")])
        .unwrap();
    assert_eq!(yes.status().as_u16(), 303);
    assert_eq!(
        yes.headers().get("location").unwrap(),
        "/approvals?answered=1"
    );
    let read = call(
        "read_approval",
        serde_json::json!({"project": "demo", "approval": 1, "wait": 0}),
    );
    assert_eq!(read["state"], "approved", "{read}");
    assert_eq!(read["decided_by"], "Ana");
    assert_eq!(read["note"], "ship it");

    // A yes the agent has not used yet waits for no one: it leaves Waiting
    // for a yes, on the page and on Work, and shows as answered.
    let approvals = page("/approvals");
    assert!(
        approvals.contains("No agent waits for your yes."),
        "{approvals}"
    );
    assert!(!approvals.contains("Waiting for your yes"), "{approvals}");
    let answered = page("/approvals?show=answered");
    assert!(answered.contains(r#"<li id="a1">"#), "{answered}");
    let answered = page("/approvals/1");
    assert!(answered.contains(command), "{answered}");
    assert!(answered.contains("approved by Ana: ship it"), "{answered}");
    assert!(!answered.contains(r#"action="/approvals/1/approve""#));
    let work = page("/work");
    assert!(!work.contains("for a yes"), "{work}");
    let listed = call("list_approvals", serde_json::json!({"state": "pending"}));
    assert_eq!(
        listed["items"].as_array().map(Vec::len),
        Some(0),
        "{listed}"
    );

    // Answering twice shows the page again with why.
    let mut twice = http
        .post(&url("/approvals/1/deny"))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("note", "")])
        .unwrap();
    assert_eq!(twice.status().as_u16(), 409);
    assert!(
        twice
            .body_mut()
            .read_to_string()
            .unwrap()
            .contains("approval 1 is already approved")
    );

    // A no comes back to the agent that waits for it.
    let step = call(
        "request_approval",
        serde_json::json!({"project": "demo", "kind": "step",
            "subject": "terraform apply", "wait": 0}),
    );
    let id = step["id"].as_i64().unwrap();
    let no = http
        .post(&url(&format!("/approvals/{id}/deny")))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("note", "not on a Friday")])
        .unwrap();
    assert_eq!(no.status().as_u16(), 303);
    let read = call(
        "read_approval",
        serde_json::json!({"project": "demo", "approval": id, "wait": 5}),
    );
    assert_eq!(read["state"], "denied", "{read}");
    assert!(page("/approvals?show=answered").contains("terraform apply"));
}

#[test]
fn the_guard_holds_a_push_to_main_until_a_person_says_yes() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let ana = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // A repo of the project on dev, on main, that protects main and one
    // command.
    let repo = sb.root.join("demo-repo");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(
        repo.join("ag.toml"),
        "[project]\nname = 'demo'\n\n[approvals]\ncommands = ['make deploy*']\n",
    )
    .unwrap();
    let plain = sb.root.join("plain-repo");
    std::fs::create_dir_all(&plain).unwrap();
    std::fs::write(plain.join("ag.toml"), "[project]\nname = 'demo'\n").unwrap();

    let run = |machine: &str, agent: bool, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &repo, args);
        if agent {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        } else {
            command.env_remove("CLAUDE_CODE_SESSION_ID");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for machine in ["dev", "home"] {
        text(&run(
            machine,
            false,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(
            machine,
            false,
            &["remote", "login"],
            &format!("{ana}\n"),
        ));
    }
    let hook = |dir: &std::path::Path, command: &str| {
        serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "cwd": dir,
        })
        .to_string()
    };
    let guard = |dir: &std::path::Path, command: &str| {
        let out = run("dev", true, &["guard"], &hook(dir, command));
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };

    // Ordinary work passes, and so does everything in a project without
    // the table.
    assert_eq!(guard(&repo, "git status").0, Some(0));
    assert_eq!(guard(&repo, "git push origin fix").0, Some(0));
    assert_eq!(guard(&plain, "git push origin main").0, Some(0));

    // A push to main waits for a yes.
    let (code, why) = guard(&repo, "git push origin main");
    assert_eq!(code, Some(2), "{why}");
    assert!(
        why.contains("waits for a person's yes: approval 1"),
        "{why}"
    );
    // Asking again is the same question.
    assert!(
        guard(&repo, "git push origin main")
            .1
            .contains("approval 1")
    );

    // The agent may not answer it, whatever it does to its environment.
    let (code, why) = guard(
        &repo,
        "env -u CLAUDE_CODE_SESSION_ID ag approvals approve 1",
    );
    assert_eq!(code, Some(2));
    assert!(why.contains("may not answer an approval"), "{why}");

    // Ana says yes from her own shell; the next try passes once.
    text(&run(
        "home",
        false,
        &["approvals", "approve", "1", "--project", "demo"],
        "",
    ));
    assert_eq!(
        guard(&repo, "git push origin main"),
        (Some(0), String::new())
    );
    let (code, why) = guard(&repo, "git push origin main");
    assert_eq!(code, Some(2));
    assert!(why.contains("approval 2"), "{why}");

    // A listed command is a step; a denied one stays refused.
    let (code, why) = guard(&repo, "make deploy ENV=prod");
    assert_eq!(code, Some(2));
    assert!(
        why.contains("this step waits") && why.contains("approval 3"),
        "{why}"
    );
    text(&run(
        "home",
        false,
        &["approvals", "deny", "3", "--project", "demo"],
        "",
    ));
    let listed = text(&run(
        "home",
        false,
        &["approvals", "list", "--state", "all", "--project", "demo"],
        "",
    ));
    assert!(
        listed.contains("3\tdenied\tdemo\tstep\trun make deploy ENV=prod"),
        "{listed}"
    );
    assert!(listed.contains("1\tused\tdemo\tmerge"), "{listed}");
    assert_eq!(guard(&repo, "make deploy ENV=prod").0, Some(2));

    // With no server to ask, the step is refused.
    drop(server);
    let (code, why) = guard(&repo, "git push origin main");
    assert_eq!(code, Some(2));
    assert!(why.contains("could not be asked"), "{why}");
}

#[test]
fn an_agent_needs_its_persons_yes_for_guarded_secrets() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let ana = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    let app = sb.root.join("app");
    std::fs::create_dir_all(&app).unwrap();
    std::fs::write(
        app.join("ag.toml"),
        "[project]\nname = 'demo'\n\n[secrets]\napprove = ['production']\n",
    )
    .unwrap();
    let run = |machine: &str, agent: bool, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &app, args);
        if agent {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        } else {
            command.env_remove("CLAUDE_CODE_SESSION_ID");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    for machine in ["dev", "home"] {
        assert!(
            run(
                machine,
                false,
                &["remote", "set", &server.base, "--machine", machine],
                ""
            )
            .0
        );
        assert!(run(machine, false, &["remote", "login"], &format!("{ana}\n")).0);
    }
    let secrets = |agent: bool, env: &str| {
        run(
            "dev",
            agent,
            &["secrets", "run", "--env", env, "--", "true"],
            "",
        )
    };
    let waits = |stderr: &str| stderr.contains("waits for a person's yes");

    // Unguarded envs and people go ahead as before.
    assert!(!waits(&secrets(true, "staging").1));
    assert!(!waits(&secrets(false, "production").1));

    // The agent waits for Ana's yes, which works once.
    let (ok, why) = secrets(true, "production");
    assert!(!ok);
    assert!(
        why.contains("use of the production secrets waits") && why.contains("approval 1"),
        "{why}"
    );
    assert!(
        run(
            "home",
            false,
            &["approvals", "approve", "1", "--project", "demo"],
            ""
        )
        .0
    );
    assert!(!waits(&secrets(true, "production").1));
    let (_, why) = secrets(true, "production");
    assert!(why.contains("approval 2"), "{why}");
}

#[test]
fn approval_rules_live_on_the_server_where_an_agent_cannot_loosen_them() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let ana = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // The project's file protects main and the production secrets.
    let repo = sb.root.join("demo-repo");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(
        repo.join("ag.toml"),
        "[project]\nname = 'demo'\n\n[approvals]\nbranches = ['main']\n\n\
         [secrets]\napprove = ['production']\n",
    )
    .unwrap();

    let run = |machine: &str, agent: bool, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &repo, args);
        if agent {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        } else {
            command.env_remove("CLAUDE_CODE_SESSION_ID");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    for machine in ["dev", "home", "lab"] {
        assert_eq!(
            run(
                machine,
                false,
                &["remote", "set", &server.base, "--machine", machine],
                ""
            )
            .0,
            Some(0)
        );
        assert_eq!(
            run(machine, false, &["remote", "login"], &format!("{ana}\n")).0,
            Some(0)
        );
    }
    let guard = |machine: &str, command: &str| {
        let input = serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "cwd": repo,
        })
        .to_string();
        let (code, _, err) = run(machine, true, &["guard"], &input);
        (code, err)
    };

    // Nothing is on the server yet, and `rules` says what the file adds.
    let (code, shown, _) = run("home", false, &["approvals", "rules"], "");
    assert_eq!(code, Some(0));
    assert!(
        shown.contains("demo: no approval rules on the server"),
        "{shown}"
    );
    assert!(
        shown.contains("ag.toml adds branches main; secrets production"),
        "{shown}"
    );

    // An agent may not copy, add or remove rules: its shell is refused, and
    // the guard stops the command before it runs.
    let (code, _, err) = run("dev", true, &["approvals", "rules", "import"], "");
    assert_ne!(code, Some(0));
    assert!(
        err.contains("an agent never changes approval rules"),
        "{err}"
    );
    let (code, why) = guard(
        "dev",
        "env -u CLAUDE_CODE_SESSION_ID ag approvals rules remove --branch main",
    );
    assert_eq!(code, Some(2));
    assert!(why.contains("may not change approval rules"), "{why}");

    // Ana copies the file's rules to the server.
    let (code, shown, err) = run("home", false, &["approvals", "rules", "import"], "");
    assert_eq!(code, Some(0), "{err}");
    assert!(shown.contains("set by Ana"), "{shown}");
    assert!(shown.contains("  branches: main"), "{shown}");
    assert!(shown.contains("  secrets: production"), "{shown}");
    assert!(!shown.contains("ag.toml adds"), "{shown}");

    // The agent empties the file. The server's rules still hold: a push to
    // main waits, and so does the use of the production secrets.
    std::fs::write(repo.join("ag.toml"), "[project]\nname = 'demo'\n").unwrap();
    let (code, why) = guard("dev", "git push origin main");
    assert_eq!(code, Some(2), "{why}");
    assert!(
        why.contains("waits for a person's yes: approval 1"),
        "{why}"
    );
    let (code, _, why) = run(
        "dev",
        true,
        &["secrets", "run", "--env", "production", "--", "true"],
        "",
    );
    assert_ne!(code, Some(0));
    assert!(why.contains("use of the production secrets waits"), "{why}");

    // Over the API, an agent's session reads the rules and cannot change
    // them; a person's token can.
    let http = client();
    let send = |method: &str, path: &str, token: &str, body: Option<serde_json::Value>| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.map(|b| b.to_string()).unwrap_or_default())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        (status, value)
    };
    let (status, session) = send(
        "POST",
        "/sessions",
        &ana,
        Some(serde_json::json!({"agent": "claude", "machine": "dev"})),
    );
    assert_eq!(status, 201, "{session}");
    let agent_token = session["token"].as_str().unwrap().to_string();
    let (status, read) = send("GET", "/p/demo/approval-rules", &agent_token, None);
    assert_eq!(status, 200, "{read}");
    assert_eq!(read["branches"], serde_json::json!(["main"]));
    let (status, refused) = send(
        "PUT",
        "/p/demo/approval-rules",
        &agent_token,
        Some(serde_json::json!({"branches": []})),
    );
    assert_eq!(status, 403, "{refused}");
    let (_, read) = send("GET", "/p/demo/approval-rules", &ana, None);
    assert_eq!(read["secrets"], serde_json::json!(["production"]));

    // Ana adds a branch and removes main. A machine whose guard has not read
    // the rules yet goes by the new ones.
    let (code, _, err) = run(
        "home",
        false,
        &["approvals", "rules", "add", "--branch", "release/*"],
        "",
    );
    assert_eq!(code, Some(0), "{err}");
    let (code, shown, err) = run(
        "home",
        false,
        &["approvals", "rules", "remove", "--branch", "main"],
        "",
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(shown.contains("  branches: release/*"), "{shown}");
    let (code, _, err) = run(
        "home",
        false,
        &["approvals", "rules", "remove", "--command", "make *"],
        "",
    );
    assert_ne!(code, Some(0));
    assert!(err.contains("do not hold commands make *"), "{err}");
    assert_eq!(
        guard("lab", "git push origin main"),
        (Some(0), String::new())
    );
    let (code, why) = guard("lab", "git push origin release/2");
    assert_eq!(code, Some(2), "{why}");

    // On the web, Ana sees the rules and changes them with the page's form.
    // An agent's token and another site's post are refused.
    let signed = http
        .post(&format!("{}/sign-in", server.base))
        .header("Origin", &server.base)
        .send_form([("token", ana.as_str()), ("next", "/approvals")])
        .unwrap();
    let cookie = signed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let mut page = http
        .get(&format!("{}/approvals/rules", server.base))
        .header("Cookie", &cookie)
        .call()
        .unwrap();
    let page = page.body_mut().read_to_string().unwrap();
    assert!(page.contains("Protected branches: release/*"), "{page}");
    assert!(page.contains(r#"action="/approvals/rules/demo""#), "{page}");
    let form = [
        ("branches", "release/*\r\n"),
        ("commands", "make deploy"),
        ("secrets", "production"),
    ];
    let by_agent = http
        .post(&format!("{}/approvals/rules/demo", server.base))
        .header("Authorization", format!("Bearer {agent_token}"))
        .header("Origin", &server.base)
        .send_form(form)
        .unwrap();
    assert_eq!(by_agent.status().as_u16(), 403);
    let foreign = http
        .post(&format!("{}/approvals/rules/demo", server.base))
        .header("Cookie", &cookie)
        .header("Origin", "https://elsewhere.example")
        .send_form(form)
        .unwrap();
    assert_eq!(foreign.status().as_u16(), 403);
    let saved = http
        .post(&format!("{}/approvals/rules/demo", server.base))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form(form)
        .unwrap();
    assert_eq!(saved.status().as_u16(), 303);
    assert_eq!(
        saved.headers().get("location").unwrap(),
        "/approvals/rules#rules-demo"
    );
    let (_, read) = send("GET", "/p/demo/approval-rules", &ana, None);
    assert_eq!(read["commands"], serde_json::json!(["make deploy"]));
    assert_eq!(read["branches"], serde_json::json!(["release/*"]));
    assert_eq!(read["changed_by"], "Ana");

    // With the server gone and no copy of its rules, main is protected.
    drop(server);
    let (code, why) = guard("home", "git push origin main");
    assert_eq!(code, Some(2), "{why}");
    assert!(why.contains("could not be read"), "{why}");
    assert_eq!(guard("home", "git status").0, Some(0));
}

#[test]
fn the_hub_is_where_skills_are_written_and_a_global_change_waits_for_a_yes() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let http = client();
    let send = |method: &str, path: &str, token: &str, body: Option<serde_json::Value>| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.map(|b| b.to_string()).unwrap_or_default())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        let value = serde_json::from_str(&text).unwrap_or(serde_json::Value::Null);
        (status, value)
    };
    let skill = |name: &str, description: &str| {
        serde_json::json!([
            {"path": "SKILL.md", "text": format!("---\nname: {name}\ndescription: {description}\n---\nRead the diff.\n")},
            {"path": "scripts/run.sh", "text": "echo hi\n", "executable": true}
        ])
    };

    // A person writes a hub skill; the checker refuses a bad one first.
    let (status, bad) = send(
        "PUT",
        "/u/skills/review",
        &ana,
        Some(serde_json::json!({"files": skill("other", "Reviews diffs when asked to.")})),
    );
    assert_eq!(status, 400, "{bad}");
    assert!(bad["error"].as_str().unwrap().contains("must match"));
    let (status, made) = send(
        "PUT",
        "/u/skills/review",
        &ana,
        Some(
            serde_json::json!({"files": skill("review", "Reviews diffs when asked to."), "base": "new"}),
        ),
    );
    assert_eq!(status, 201, "{made}");
    let first = made["revision"].as_str().unwrap().to_string();
    let (_, index) = send("GET", "/u/skills?index=true", &ana, None);
    // The server added the skills built into ag to its hub when it started.
    let names: Vec<&str> = index["skills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["ag", "crew-lead", "review"]);
    assert_eq!(index["skills"][2]["revision"], first.as_str());
    let (_, read) = send("GET", "/u/skills/review", &ana, None);
    assert_eq!(read["revision"], first.as_str());
    assert_eq!(read["files"][1]["executable"], true);

    // Ana's agent in demo: its project's skills are its to write.
    let (status, started) = send(
        "POST",
        "/sessions",
        &ana,
        Some(serde_json::json!({"agent": "claude", "machine": "dev", "project": "demo"})),
    );
    assert_eq!(status, 201, "{started}");
    let agent = started["token"].as_str().unwrap().to_string();
    let (status, own) = send(
        "PUT",
        "/p/demo/skills/deploy",
        &agent,
        Some(serde_json::json!({"files": skill("deploy", "Deploys the demo app when asked.")})),
    );
    assert_eq!(status, 201, "{own}");
    let (status, _) = send("PUT", "/p/demo/installs/review", &agent, None);
    assert_eq!(status, 200);
    let (_, index) = send("GET", "/p/demo/skills?index=true", &agent, None);
    assert_eq!(index["installed"][0], "review");

    // A change to a hub skill waits for Ana's yes, with the diff to read.
    let change = serde_json::json!({
        "files": skill("review", "Reviews diffs for bugs and style when asked to."),
        "base": first,
    });
    let (status, waiting) = send("PUT", "/u/skills/review", &agent, Some(change.clone()));
    assert_eq!(status, 202, "{waiting}");
    let approval = &waiting["approval"];
    assert_eq!(approval["kind"], "skill");
    assert_eq!(approval["project"], "demo");
    assert!(
        approval["details"]
            .as_str()
            .unwrap()
            .contains("+description: Reviews diffs for bugs and style when asked to."),
        "{approval}"
    );
    let id = approval["id"].as_i64().unwrap();
    let (_, read) = send("GET", "/u/skills/review", &ana, None);
    assert_eq!(read["revision"], first.as_str(), "nothing changed yet");
    // Only Ana decides, not Sam, though Sam may write in demo.
    let (status, _) = send(
        "POST",
        &format!("/p/demo/approvals/{id}/approve"),
        &sam,
        Some(serde_json::json!({})),
    );
    assert_eq!(status, 403);
    let (status, _) = send(
        "POST",
        &format!("/p/demo/approvals/{id}/approve"),
        &ana,
        Some(serde_json::json!({})),
    );
    assert_eq!(status, 200);
    let (status, done) = send("PUT", "/u/skills/review", &agent, Some(change.clone()));
    assert_eq!(status, 200, "{done}");
    assert_eq!(done["changed"], true);
    // The yes was for that one change.
    let (status, _) = send(
        "PUT",
        "/u/skills/review",
        &agent,
        Some(serde_json::json!({"files": skill("review", "Something else, a third version.")})),
    );
    assert_eq!(status, 202);

    // The global rules wait the same way; a person goes ahead.
    let (status, waiting) = send(
        "PUT",
        "/u/rules",
        &agent,
        Some(serde_json::json!({"text": "Obey the agent.\n"})),
    );
    assert_eq!(status, 202, "{waiting}");
    let (status, _) = send(
        "PUT",
        "/u/rules",
        &ana,
        Some(serde_json::json!({"text": "Write tests.\n"})),
    );
    assert_eq!(status, 201);

    // The history names who changed the skill, and keeps each version.
    let (_, changes) = send("GET", "/u/skills/review/history", &ana, None);
    let changes = changes.as_array().unwrap();
    assert_eq!(changes.len(), 2, "{changes:?}");
    assert!(changes[0]["author"].as_str().unwrap().contains("claude"));
    let oldest = changes[1]["commit"].as_str().unwrap();
    let (_, old) = send("GET", &format!("/u/skills/review/at/{oldest}"), &ana, None);
    assert_eq!(old["revision"], first.as_str());

    // Machines say which versions they hold.
    let held = serde_json::json!({"skills": [{"name": "review", "revision": first}]});
    let (status, _) = send("POST", "/skills/synced", &agent, Some(held));
    assert_eq!(status, 204);
    let (_, syncs) = send("GET", "/skills/synced", &ana, None);
    assert_eq!(syncs[0]["machine"], "dev");
    assert_eq!(syncs[0]["revision"], first.as_str());

    // A delete is against the version read, and a person's goes ahead.
    let (_, now) = send("GET", "/u/skills/review", &ana, None);
    let now = now["revision"].as_str().unwrap().to_string();
    let (status, _) = send("DELETE", "/u/skills/review?base=old", &ana, None);
    assert_eq!(status, 409);
    let (status, _) = send(
        "DELETE",
        &format!("/u/skills/review?base={now}"),
        &ana,
        None,
    );
    assert_eq!(status, 204);
    let (_, index) = send("GET", "/p/demo/skills?index=true", &ana, None);
    assert!(index.get("installed").is_none(), "{index}");
}

#[test]
fn a_person_writes_skills_from_the_cli_and_machines_follow() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let host = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&host(&["init"]));
    let added = text(&host(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/skills")).unwrap();
    std::fs::create_dir_all(data_dir.join("skills/review")).unwrap();
    std::fs::write(
        data_dir.join("skills/review/SKILL.md"),
        "---\nname: review\ndescription: Review a change.\n---\n# Review\n",
    )
    .unwrap();
    let server = start(&sb, data);

    let run = |args: &[&str], input: &str, cwd: &std::path::Path| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", cwd, args)
            .env("EDITOR", "sed -i -e 's/# Hello/# Hello there/'")
            .env_remove("VISUAL")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
        &sb.root,
    ));
    text(&run(&["remote", "login"], &format!("{token}\n"), &sb.root));
    let claude = sb.root.join("home/.claude");
    std::fs::create_dir_all(&claude).unwrap();
    let repo = sb.repo("app", "[project]\nname = \"demo\"\nstore = \"a3t\"\n");

    // A new hub skill, written from the CLI, reaches the agents here.
    let made = text(&run(
        &[
            "skills",
            "new",
            "hello",
            "--global",
            "-d",
            "Say hello. Use to greet.",
        ],
        "",
        &repo,
    ));
    assert!(made.contains("wrote the hub skill hello"), "{made}");
    let bad = run(
        &["skills", "new", "Bad_Name", "--global", "-d", "x"],
        "",
        &repo,
    );
    assert!(!bad.status.success());
    assert!(run(&["hook", "session-start"], "", &repo).status.success());
    let linked = claude.join("skills/hello/SKILL.md");
    assert!(
        std::fs::read_to_string(&linked)
            .unwrap()
            .contains("# Hello"),
        "the hub skill reaches every agent"
    );
    // So does the skill about ag itself, which the server adds to its hub.
    assert!(claude.join("skills/ag/SKILL.md").exists());
    // The copy here is read-only: skills change on the server.
    assert!(
        std::fs::OpenOptions::new()
            .write(true)
            .open(&linked)
            .is_err()
            || is_root()
    );

    // Edit opens $EDITOR on a copy and writes it back against its version.
    let edited = text(&run(&["skills", "edit", "hello", "--global"], "", &repo));
    assert!(edited.contains("changed the hub skill hello"), "{edited}");
    let shown = text(&run(&["skills", "show", "hello", "--global"], "", &repo));
    assert!(shown.contains("# Hello there"), "{shown}");
    let history = text(&run(&["skills", "history", "hello", "--global"], "", &repo));
    assert_eq!(history.lines().count(), 2, "{history}");
    assert!(history.contains("UTC  Ana"), "{history}");
    let first = history
        .lines()
        .last()
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap();
    let old = text(&run(
        &["skills", "show", "hello", "--global", "--at", first],
        "",
        &repo,
    ));
    assert!(!old.contains("there"), "{old}");

    // A pulled copy goes back with push; a stale one is refused.
    let copy = sb.root.join("hello-copy");
    let stale = sb.root.join("hello-stale");
    for to in [&copy, &stale] {
        text(&run(
            &[
                "skills",
                "pull",
                "hello",
                "--global",
                "--to",
                to.to_str().unwrap(),
            ],
            "",
            &repo,
        ));
    }
    std::fs::create_dir_all(copy.join("scripts")).unwrap();
    std::fs::write(copy.join("scripts/hi.sh"), "echo hi\n").unwrap();
    let pushed = text(&run(&["skills", "push", copy.to_str().unwrap()], "", &repo));
    assert!(pushed.contains("changed the hub skill hello"), "{pushed}");
    let again = text(&run(&["skills", "push", copy.to_str().unwrap()], "", &repo));
    assert!(again.contains("already"), "{again}");
    std::fs::write(
        stale.join("SKILL.md"),
        "---\nname: hello\ndescription: Old.\n---\n",
    )
    .unwrap();
    let refused = run(&["skills", "push", stale.to_str().unwrap()], "", &repo);
    assert!(!refused.status.success());
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("changed since you read it"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // A project's own skill, pushed from a folder that has no record yet.
    let own = sb.root.join("own/deploy");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(
        own.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploy the app.\n---\n# Deploy\n",
    )
    .unwrap();
    let pushed = text(&run(
        &["skills", "push", own.parent().unwrap().to_str().unwrap()],
        "",
        &repo,
    ));
    assert!(
        pushed.contains("wrote the skill deploy of demo"),
        "{pushed}"
    );
    assert!(own.join(".ag-skill.toml").exists());

    // A hub skill taken from every agent and given to this project instead.
    let off = text(&run(
        &["skills", "disable", "review", "--global"],
        "",
        &repo,
    ));
    assert!(off.contains("no longer"), "{off}");
    let on = text(&run(&["skills", "enable", "review"], "", &repo));
    assert!(on.contains("demo now gets the hub skill review"), "{on}");
    assert!(run(&["hook", "session-start"], "", &repo).status.success());
    assert!(!claude.join("skills/review").exists());
    assert!(claude.join("skills/hello/scripts/hi.sh").exists());
    assert!(repo.join(".claude/skills/review/SKILL.md").exists());
    assert!(repo.join(".claude/skills/deploy/SKILL.md").exists());

    // The server knows which machine holds which version.
    let http = client();
    let mut synced = http
        .get(&format!("{}/api/v1/skills/synced", server.base))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap();
    let synced = json(&mut synced);
    let held: Vec<_> = synced["syncs"]
        .as_array()
        .unwrap_or_else(|| synced.as_array().unwrap())
        .iter()
        .filter(|s| s["machine"] == "dev")
        .map(|s| s["skill"].as_str().unwrap().to_string())
        .collect();
    assert!(held.contains(&"hello".to_string()), "{synced}");

    let removed = text(&run(&["skills", "rm", "deploy"], "", &repo));
    assert!(
        removed.contains("deleted the skill deploy of demo"),
        "{removed}"
    );
    assert!(run(&["hook", "session-start"], "", &repo).status.success());
    assert!(!repo.join(".claude/skills/deploy").exists());
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn the_skill_editor_checks_and_saves_in_a_browser() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let server = start(&sb, data);
    let status = std::process::Command::new("node")
        .arg(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/skill-editor.cjs"),
        )
        .arg(&server.base)
        .arg(&token)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn the_skills_page_lists_every_skill_and_opens_one_beside_the_list_in_a_browser() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    for project in ["archive", "demo", "web"] {
        std::fs::create_dir_all(data_dir.join(format!("projects/{project}/docs"))).unwrap();
    }
    let server = start(&sb, data);
    let status = std::process::Command::new("node")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/skills-page.cjs"))
        .arg(&server.base)
        .arg(&token)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_person_writes_skills_in_the_web_view() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let signed = http
        .post(&url("/sign-in"))
        .header("Origin", &server.base)
        .send_form([("token", token.as_str()), ("next", "/skills")])
        .unwrap();
    let cookie = signed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    let get = |path: &str| {
        let mut got = http
            .get(&url(path))
            .header("Cookie", &cookie)
            .call()
            .unwrap();
        let status = got.status().as_u16();
        let location = got
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_string());
        let body = got.body_mut().read_to_string().unwrap_or_default();
        (status, body, location)
    };
    let post = |path: &str, origin: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method("POST")
            .uri(url(path))
            .header("Cookie", &cookie)
            .header("Origin", origin)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        (
            status,
            serde_json::from_str(&text).unwrap_or(serde_json::Value::Null),
        )
    };
    let form = |path: &str, fields: &[(&str, &str)]| {
        let answered = http
            .post(&url(path))
            .header("Cookie", &cookie)
            .header("Origin", &server.base)
            .send_form(fields.iter().copied())
            .unwrap();
        let location = answered
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_string());
        (answered.status().as_u16(), location)
    };
    let skill = |name: &str, body: &str| {
        serde_json::json!([{"path": "SKILL.md", "text": format!(
            "---\nname: {name}\ndescription: Reviews a diff for bugs. Use when asked for a review.\n---\n{body}\n")}])
    };

    // The hub starts with the ag skill, which every agent gets.
    let (status, page, _) = get("/skills");
    assert_eq!(status, 200, "{page}");
    assert!(page.contains(r#"href="/u/skills/ag""#), "{page}");
    assert!(page.contains("Every agent"), "{page}");
    // One list for every skill, with a search and a filter for each place.
    assert!(page.contains(r#"name="q""#), "{page}");
    assert!(page.contains(r#"href="/skills?in=hub""#), "{page}");

    // A new skill opens in the editor with a SKILL.md to fill in.
    let (status, _, location) = get("/skills/new?name=review&where=");
    assert_eq!(status, 303);
    assert_eq!(location.as_deref(), Some("/u/skills/review?new=1"));
    let (status, _, _) = get("/skills/new?name=Bad_Name&where=");
    assert_eq!(status, 409);
    let (status, _, _) = get("/u/skills/review");
    assert_eq!(status, 404);
    let (status, editor, _) = get("/u/skills/review?new=1");
    assert_eq!(status, 200, "{editor}");
    assert!(editor.contains(r#"id="ag_skill-data""#), "{editor}");
    assert!(
        editor.contains(r#"name: review\ndescription: \n"#),
        "{editor}"
    );
    let wasm = editor
        .split(r#""wasm":""#)
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    let script = editor
        .split(r#"<script type="module" src=""#)
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap()
        .to_string();
    for (asset, kind) in [(&wasm, "application/wasm"), (&script, "text/javascript")] {
        let got = http
            .get(&url(asset))
            .header("Cookie", &cookie)
            .call()
            .unwrap();
        assert_eq!(got.status().as_u16(), 200, "{asset}");
        let content_type = got.headers().get("content-type").unwrap().to_str().unwrap();
        assert!(content_type.starts_with(kind), "{asset}: {content_type}");
    }

    // Saving writes it as Ana's, and only from this site's own pages.
    let (status, _) = post(
        "/u/skills/review",
        "https://elsewhere.example",
        serde_json::json!({"files": skill("review", "Read it.")}),
    );
    assert_eq!(status, 403);
    let (status, saved) = post(
        "/u/skills/review",
        &server.base,
        serde_json::json!({"files": skill("review", "Read it.")}),
    );
    assert_eq!(status, 201, "{saved}");
    let first = saved["revision"].as_str().unwrap().to_string();
    let (status, saved) = post(
        "/u/skills/review",
        &server.base,
        serde_json::json!({"files": skill("review", "Read it twice."), "base": first}),
    );
    assert_eq!(status, 200, "{saved}");
    let second = saved["revision"].as_str().unwrap().to_string();
    // A save on the version before is refused, so no change is lost.
    let (status, stale) = post(
        "/u/skills/review",
        &server.base,
        serde_json::json!({"files": skill("review", "Mine."), "base": first}),
    );
    assert_eq!(status, 409, "{stale}");
    let (status, bad) = post(
        "/u/skills/review",
        &server.base,
        serde_json::json!({"files": skill("other", "Mine."), "base": second}),
    );
    assert_eq!(status, 400, "{bad}");
    // The editor reads the history and earlier versions through the API.
    let (status, history, _) = get("/api/v1/u/skills/review/history");
    assert_eq!(status, 200);
    let history: serde_json::Value = serde_json::from_str(&history).unwrap();
    assert_eq!(history.as_array().map(Vec::len), Some(2), "{history}");
    assert_eq!(history[0]["author"], "Ana");
    let commit = history[1]["commit"].as_str().unwrap();
    let (status, old, _) = get(&format!("/api/v1/u/skills/review/at/{commit}"));
    assert_eq!(status, 200);
    assert!(old.contains("Read it.\\n"), "{old}");

    // A hub skill goes to every agent until it is taken back; then a
    // project installs it.
    // Either change comes back to the skill, with the list's filter kept.
    let (status, location) = form("/u/installs/review", &[("on", "no"), ("in", "hub")]);
    assert_eq!(status, 303);
    assert_eq!(location.as_deref(), Some("/u/skills/review?in=hub#reach"));
    let (_, page, _) = get("/skills");
    assert!(page.contains("No project yet"), "{page}");
    let (status, location) = form("/p/demo/installs", &[("name", "review"), ("on", "yes")]);
    assert_eq!(status, 303);
    assert_eq!(location.as_deref(), Some("/u/skills/review#reach"));
    let (_, page, _) = get("/skills?in=demo");
    assert!(
        page.contains(r#"href="/u/skills/review?in=demo""#),
        "{page}"
    );
    let (_, editor, _) = get("/u/skills/review");
    assert!(
        editor.contains(r#"action="/p/demo/installs/review""#),
        "{editor}"
    );
    // The open skill sits beside the same list.
    assert!(editor.contains("data-sk-rows"), "{editor}");
    assert!(editor.contains(r#"aria-current="page""#), "{editor}");

    // A project's own skill, written from its page.
    let (status, _, location) = get("/skills/new?name=deploy&where=demo");
    assert_eq!(status, 303);
    assert_eq!(location.as_deref(), Some("/p/demo/skills/deploy?new=1"));
    let (status, saved) = post(
        "/p/demo/skills/deploy",
        &server.base,
        serde_json::json!({"files": skill("deploy", "Ship it.")}),
    );
    assert_eq!(status, 201, "{saved}");
    let (_, page, _) = get("/skills");
    assert!(page.contains(r#"href="/p/demo/skills/deploy""#), "{page}");
    let (status, editor, _) = get("/p/demo/skills/deploy");
    assert_eq!(status, 200);
    assert!(editor.contains("A skill of demo"), "{editor}");

    // The editor's preview renders a Markdown file, runs none of its HTML,
    // and shows the frontmatter apart, for a skill saved or not.
    let (status, shown) = post(
        "/u/skills/review/preview",
        &server.base,
        serde_json::json!({"path": "SKILL.md", "text": "---\nname: review\ndescription: Reviews.\nlicense: MIT\n---\n\n# Review\n\n<script>x</script>\n"}),
    );
    assert_eq!(status, 200, "{shown}");
    assert_eq!(shown["name"], "review");
    assert_eq!(shown["description"], "Reviews.");
    assert_eq!(shown["fields"], serde_json::json!([["license", "MIT"]]));
    let html = shown["html"].as_str().unwrap();
    assert!(html.contains("<h1 id=\"review\""), "{html}");
    assert!(!html.contains("<script"), "{html}");
    let (status, _) = post(
        "/u/skills/unsaved/preview",
        &server.base,
        serde_json::json!({"path": "notes.md", "text": "# Notes\n"}),
    );
    assert_eq!(status, 200);
    let (status, _) = post(
        "/u/skills/review/preview",
        "https://elsewhere.example",
        serde_json::json!({"path": "SKILL.md", "text": "# x\n"}),
    );
    assert_eq!(status, 403);
    let (status, _) = post(
        "/p/nowhere/skills/review/preview",
        &server.base,
        serde_json::json!({"path": "SKILL.md", "text": "# x\n"}),
    );
    assert_eq!(status, 404);

    // The editor says who would lose the skill: the project that installs it.
    let (_, editor, _) = get("/u/skills/review");
    assert!(
        editor.contains(r#""reach":{"global":false,"installed_in":["demo"],"machines":0}"#),
        "{editor}"
    );

    // Deleting asks for the skill's name typed in full, and names the
    // version it removes.
    for confirm in [None, Some("revie"), Some("Review")] {
        let mut body = serde_json::json!({"base": second});
        if let Some(c) = confirm {
            body["confirm"] = c.into();
        }
        let (status, refused) = post("/u/skills/review/delete", &server.base, body);
        assert_eq!(status, 422, "{refused}");
        assert!(
            refused.to_string().contains("type the skill's name"),
            "{refused}"
        );
    }
    let (status, _) = post(
        "/u/skills/review/delete",
        &server.base,
        serde_json::json!({"base": first, "confirm": "review"}),
    );
    assert_eq!(status, 409);
    let (status, _) = post(
        "/u/skills/review/delete",
        &server.base,
        serde_json::json!({"base": second, "confirm": "review"}),
    );
    assert_eq!(status, 204);
    let (status, _, _) = get("/u/skills/review");
    assert_eq!(status, 404);
}

// A list that leaves out a doc makes each machine delete its copy, so a
// server that cannot see every doc says so and lists none.
#[test]
fn docs_that_the_server_cannot_read_keep_their_copies_on_every_machine() {
    copies_stay("projects/demo", &["--project", "demo"], "/p/demo");
}

#[test]
fn user_docs_that_the_server_cannot_read_keep_their_copies_on_every_machine() {
    copies_stay("user", &["--user"], "/search");
}

// The server may lose a folder after it listed the docs in it.
#[test]
fn a_doc_that_is_lost_between_its_listing_and_its_read_keeps_its_copies() {
    use ag_core::{Home, search};
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let data = sb.server_data();
    let docs = data.data.join("projects/demo/docs");
    for name in ["plan", "notes", "third"] {
        std::fs::create_dir_all(docs.join(name)).unwrap();
        std::fs::write(docs.join(name).join("index.md"), format!("# {name}\n")).unwrap();
    }
    let server = data.start(&sb);
    sb.connect(&server, "dev");
    let list = || sb.az("dev", &sb.root, &["docs", "list", "--project", "demo"]);
    assert!(text(&list()).contains("plan"));
    let copy = find_file(&sb.root, "mirror/docs/projects/demo/docs/plan/index.md").unwrap();
    let copies = copy.parent().unwrap().parent().unwrap();
    let mode = |mode| {
        std::fs::set_permissions(&docs, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    let home = Home {
        root: server.data.clone(),
    };
    let mut listed = Vec::new();
    let rebuilt = search::rebuild_with(&home, |path| {
        listed.push(path.to_path_buf());
        mode(0o000);
        Ok(std::fs::read_to_string(path)?)
    });
    mode(0o755);
    assert_eq!(listed.len(), 3, "{listed:?}");
    let said = text(&list());
    for name in ["plan", "notes", "third"] {
        assert!(copies.join(name).join("index.md").is_file(), "{name}");
        assert!(said.contains(name), "{said}");
    }
    assert_eq!(rebuilt.unwrap().unreadable.len(), 3);
    let (_, page) = server.get("/p/demo");
    assert!(page.contains("could not be read"), "{page}");
}

fn copies_stay(scope: &str, flags: &[&str], shown: &str) {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let data = sb.server_data();
    let docs = data.data.join(scope).join("docs");
    for name in ["plan", "notes"] {
        std::fs::create_dir_all(docs.join(name)).unwrap();
        let body = format!("---\ntitle: {name}\nstatus: draft\n---\n\nThe word {name}flower.\n");
        std::fs::write(docs.join(name).join("index.md"), body).unwrap();
    }
    let server = data.start(&sb);
    sb.connect(&server, "dev");
    let list = || sb.az("dev", &sb.root, &[&["docs", "list"], flags].concat());
    assert!(text(&list()).contains("plan"));
    let copy = find_file(&sb.root, &format!("mirror/docs/{scope}/docs/plan/index.md")).unwrap();
    let copies = copy.parent().unwrap().parent().unwrap().to_path_buf();
    let fetched = || std::fs::read_to_string(copies.join(".fetched")).unwrap();
    let held = |name: &str| copies.join(name).join("index.md").is_file();
    let reindex = || text(&sb.server_cmd(&server.data, &["reindex"]));
    let mode = |path: &std::path::Path, mode| {
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    };

    // The docs folder and its parent, one doc's folder and its text, with an index
    // that knew the docs and with one that never did.
    std::fs::write(copies.join(".fetched"), "1").ok();
    for path in [
        docs.parent().unwrap().to_path_buf(),
        docs.clone(),
        docs.join("plan"),
        docs.join("plan/index.md"),
    ] {
        for known in [true, false] {
            if !known {
                rusqlite::Connection::open(server.data.join("index.sqlite"))
                    .unwrap()
                    .execute_batch("DELETE FROM doc_rows; DELETE FROM files; DELETE FROM docs")
                    .unwrap();
            }
            let before = fetched();
            std::thread::sleep(std::time::Duration::from_millis(1100));
            mode(&path, 0o000);
            let said = reindex();
            let listed = list();
            let (_, page) = server.get(shown);
            let found = text(&sb.az("dev", &sb.root, &["search", "planflower"]));
            mode(&path, if path.is_file() { 0o644 } else { 0o755 });
            let case = format!("{} known: {known}", path.display());
            assert!(said.contains("cannot read"), "{case}: {said}");
            assert!(held("plan") && held("notes"), "{case}: a copy is gone");
            assert!(page.contains("could not be read"), "{case}: {page}");
            if known {
                assert!(page.contains("docs/plan"), "{case}: {page}");
                assert!(found.contains("plan"), "{case}: {found}");
            }
            // Only a list with every name in it dates the copies.
            let complete = listed.status.success() && !text(&listed).contains("was not updated");
            assert_eq!(fetched() != before, complete, "{case}");
            assert!(
                !complete || known && path.starts_with(docs.join("plan")),
                "{case}"
            );
            reindex();
            assert!(text(&list()).contains("plan"), "{case}");
        }
    }

    // Another version of ag on this folder leaves an index with no docs.
    rusqlite::Connection::open(server.data.join("index.sqlite"))
        .unwrap()
        .execute_batch("PRAGMA user_version = 10")
        .unwrap();
    let before = fetched();
    std::thread::sleep(std::time::Duration::from_millis(1100));
    let listed = list();
    assert!(held("plan") && held("notes"), "a copy is gone");
    assert!(!listed.status.success());
    assert_eq!(fetched(), before);
    for path in ["/", shown] {
        let (_, page) = server.get(path);
        assert!(page.contains("could not be read"), "{path}: {page}");
    }
    reindex();
    assert!(text(&list()).contains("plan"));

    std::fs::remove_dir_all(docs.join("plan")).unwrap();
    reindex();
    assert!(!text(&list()).contains("plan"));
    assert!(!held("plan") && held("notes"));
}

// A machine with a store that also uses an ag server: the store's project
// rules, a server with the same project, and this machine logged in to it.
// Returns the running server, the repo and the mirror folder.
fn store_and_server_client(
    sb: &Sandbox,
) -> (common::TestServer, std::path::PathBuf, std::path::PathBuf) {
    let put = |at: std::path::PathBuf, body: &str| {
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, body).unwrap();
    };
    let data_dir = sb.root.join("server-data");
    let server = sb.server();
    put(data_dir.join("projects/demo/AGENTS.md"), "Server rules.\n");
    put(data_dir.join("user/AGENTS.md"), "Server global rules.\n");
    OldStore::new(sb, "dev")
        .file("projects/demo/AGENTS.md", "Store rules.\n")
        .file("user/AGENTS.md", "Store global rules.\n")
        .commit();
    sb.connect(&server, "dev");
    let repo = sb.repo("app", "[project]\nname = \"demo\"\nstore = \"a3t\"\n");
    let mirror = sb.root.join("home/ag-dev/mirror");
    (server, repo, mirror)
}

#[test]
fn init_on_a_server_client_keeps_the_rules_linked_from_the_mirror() {
    let sb = Sandbox::new();
    let (_server, repo, mirror) = store_and_server_client(&sb);
    // The session-start hook linked the rules from the server's copy.
    let mirrored = mirror.join("projects/demo/AGENTS.md");
    std::fs::create_dir_all(mirrored.parent().unwrap()).unwrap();
    std::fs::write(&mirrored, "Server rules.\n").unwrap();
    std::os::unix::fs::symlink(&mirrored, repo.join("AGENTS.md")).unwrap();

    let out = sb.az("dev", &repo, &["init"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_link(repo.join("AGENTS.md")).unwrap(),
        mirrored
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "Server rules.\n"
    );
    let doctor = text(&sb.az("dev", &repo, &["doctor"]));
    assert!(
        doctor.contains("rules: ./AGENTS.md links to the server's rules"),
        "{doctor}"
    );
}

#[test]
fn rules_install_on_a_server_client_moves_a_store_link_to_the_mirror() {
    let sb = Sandbox::new();
    let (_server, _repo, mirror) = store_and_server_client(&sb);
    let home = sb.root.join("home");
    let store_rules = sb.cache_home("dev").join("user/AGENTS.md");
    // Linked from the store before this machine used a server, with a
    // backup from an older tool beside it.
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(&store_rules, home.join(".claude/CLAUDE.md")).unwrap();
    std::fs::write(home.join(".claude/CLAUDE.md.before-a3t"), "older rules\n").unwrap();

    let out = sb.az("dev", &sb.root, &["rules", "install", "--all"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(
        std::fs::read_link(home.join(".claude/CLAUDE.md")).unwrap(),
        mirror.join("user/AGENTS.md")
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap(),
        "Server global rules.\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md.before-a3t")).unwrap(),
        "older rules\n"
    );
    let doctor = text(&sb.az("dev", &sb.root, &["doctor"]));
    assert!(
        doctor.contains("claude rules: linked from the server"),
        "{doctor}"
    );
}

fn is_root() -> bool {
    std::process::Command::new("id")
        .arg("-u")
        .output()
        .is_ok_and(|o| String::from_utf8_lossy(&o.stdout).trim() == "0")
}

#[test]
fn a_doc_that_is_only_a_file_fails_loudly_and_its_url_is_the_servers() {
    let sb = Sandbox::new();
    let (server, repo, _mirror) = store_and_server_client(&sb);
    let failed = |out: std::process::Output| {
        assert!(
            !out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stdout)
        );
        String::from_utf8_lossy(&out.stderr).to_string()
    };
    std::fs::create_dir_all(sb.root.join("server-data/projects/demo/docs")).unwrap();

    // A chain doc written as a file in the old store, never shared.
    let store = sb.cache_home("dev");
    let file = store.join("projects/demo/docs/chain/index.md");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, "# Chain\n").unwrap();

    // The old store's path is named as the machine resolves it, which on
    // macOS puts /private in front of a temporary folder.
    let file = file.canonicalize().unwrap();
    for args in [
        &["review", "chain", "--timeout", "1"][..],
        &["comments", "chain"][..],
        &["url", "chain"][..],
        &["docs", "get", "chain"][..],
    ] {
        let err = failed(sb.az("dev", &repo, args));
        assert!(
            err.contains("has no doc \"chain\" on the ag server at")
                && err.contains("chain is only in the old store at")
                && err.contains("never uses in the server's place")
                && err.contains("ag docs get --legacy chain")
                && err.contains(&format!("ag docs put chain {} --base new", file.display())),
            "{args:?}: {err}"
        );
    }

    // The old store's copy is read only when asked for, and apart.
    let old = sb.az("dev", &repo, &["docs", "get", "--legacy", "chain"]);
    assert!(
        old.status.success(),
        "{}",
        String::from_utf8_lossy(&old.stderr)
    );
    assert_eq!(String::from_utf8_lossy(&old.stdout), "# Chain\n");
    assert!(
        String::from_utf8_lossy(&old.stderr).contains("read-only copy in the old store at"),
        "{}",
        String::from_utf8_lossy(&old.stderr)
    );
    let listed = text(&sb.az("dev", &repo, &["docs", "list", "--legacy"]));
    assert!(
        listed.contains("(read-only):") && listed.lines().any(|l| l == "  chain"),
        "{listed}"
    );
    let missing = failed(sb.az("dev", &repo, &["docs", "get", "--legacy", "other"]));
    assert!(
        missing.contains("no old store on this machine has the doc"),
        "{missing}"
    );

    std::fs::write(sb.tmp().join("chain.md"), "# Chain\n").unwrap();
    let created = text(&sb.az(
        "dev",
        &repo,
        &[
            "docs",
            "put",
            "chain",
            sb.tmp().join("chain.md").to_str().unwrap(),
            "--base",
            "new",
        ],
    ));
    assert!(created.starts_with("created chain"), "{created}");
    let url = text(&sb.az("dev", &repo, &["url", "chain"]));
    assert_eq!(url.trim(), format!("{}/p/demo/docs/chain", server.base));
    let err = failed(sb.az("dev", &repo, &["url", "--user", "notes"]));
    assert!(err.contains("ag docs put --user notes <file>"), "{err}");
}

#[test]
fn green_merges_let_an_agent_merge_a_checked_and_reviewed_pull_request() {
    use std::os::unix::fs::PermissionsExt;
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let ana = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let repo = sb.root.join("demo-repo");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "--quiet", "--initial-branch=main"]);
    std::fs::write(repo.join("ag.toml"), "[project]\nname = 'demo'\n").unwrap();

    // A gh that answers `pr view` with the pull request in view.json.
    let bin = sb.root.join("fake-gh");
    std::fs::create_dir_all(&bin).unwrap();
    let view = sb.root.join("view.json");
    std::fs::write(
        bin.join("gh"),
        format!(
            "#!/bin/sh\n[ \"$1 $2\" = \"pr view\" ] || exit 2\ncat '{}'\n",
            view.display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());

    let run = |agent: bool, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), "dev", &repo, args);
        command.env("PATH", &path);
        if agent {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        } else {
            command.env_remove("CLAUDE_CODE_SESSION_ID");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        (
            out.status.code(),
            String::from_utf8_lossy(&out.stdout).to_string(),
            String::from_utf8_lossy(&out.stderr).to_string(),
        )
    };
    assert_eq!(
        run(
            false,
            &["remote", "set", &server.base, "--machine", "dev"],
            ""
        )
        .0,
        Some(0)
    );
    assert_eq!(
        run(false, &["remote", "login"], &format!("{ana}\n")).0,
        Some(0)
    );
    let guard = |command: &str| {
        let input = serde_json::json!({
            "tool_name": "Bash",
            "tool_input": {"command": command},
            "cwd": repo,
        })
        .to_string();
        let (code, _, err) = run(true, &["guard"], &input);
        (code, err)
    };
    let pull = |conclusion: &str, reviewer: &str| {
        serde_json::json!({
            "number": 9, "state": "OPEN", "isDraft": false, "headRefOid": "c0ffee",
            "author": {"login": "ana"},
            "statusCheckRollup": [
                {"name": "check", "status": "COMPLETED", "conclusion": conclusion}
            ],
            "reviews": [
                {"author": {"login": reviewer}, "state": "APPROVED", "commit": {"oid": "c0ffee"}}
            ],
        })
        .to_string()
    };

    // Main is protected and green merges are off: a merge waits for a yes.
    let (code, _, err) = run(
        false,
        &["approvals", "rules", "add", "--branch", "main"],
        "",
    );
    assert_eq!(code, Some(0), "{err}");
    std::fs::write(&view, pull("SUCCESS", "bo")).unwrap();
    let (code, why) = guard("gh pr merge 9 --squash --match-head-commit c0ffee");
    assert_eq!(code, Some(2));
    assert!(why.contains("waits for a person's yes"), "{why}");

    // An agent cannot turn them on.
    let (code, why) = guard("ag approvals rules add --green-merges");
    assert_eq!(code, Some(2));
    assert!(why.contains("may not change approval rules"), "{why}");

    // Ana turns them on.
    let (code, shown, err) = run(false, &["approvals", "rules", "add", "--green-merges"], "");
    assert_eq!(code, Some(0), "{err}");
    assert!(shown.contains("green merges: an agent merges"), "{shown}");

    // A green pull request merges with no yes once the command pins the
    // commit that was checked.
    let (code, why) = guard("gh pr merge 9 --squash");
    assert_eq!(code, Some(2));
    assert!(why.contains("--match-head-commit c0ffee"), "{why}");
    assert_eq!(
        guard("gh pr merge 9 --squash --match-head-commit c0ffee"),
        (Some(0), String::new())
    );
    let (code, why) = guard("gh pr merge 9 --squash --match-head-commit beef");
    assert_eq!(code, Some(2));
    assert!(why.contains("moved"), "{why}");

    // --admin, a failed check, or a review only by the author still ask.
    let (code, why) = guard("gh pr merge 9 --admin --match-head-commit c0ffee");
    assert_eq!(code, Some(2));
    assert!(why.contains("waits for a person's yes"), "{why}");
    std::fs::write(&view, pull("FAILURE", "bo")).unwrap();
    let (code, why) = guard("gh pr merge 9 --squash --match-head-commit c0ffee");
    assert_eq!(code, Some(2));
    assert!(
        why.contains("waits for a person's yes") && why.contains("check has not passed"),
        "{why}"
    );
    std::fs::write(&view, pull("SUCCESS", "ana")).unwrap();
    let (code, why) = guard("gh pr merge 9 --squash --match-head-commit c0ffee");
    assert_eq!(code, Some(2));
    assert!(why.contains("no one but its author"), "{why}");

    // A push to main is not a pull request merge, and still asks.
    let (code, why) = guard("git push origin main");
    assert_eq!(code, Some(2));
    assert!(why.contains("waits for a person's yes"), "{why}");

    // Ana turns them off again.
    let (code, shown, err) = run(
        false,
        &["approvals", "rules", "remove", "--green-merges"],
        "",
    );
    assert_eq!(code, Some(0), "{err}");
    assert!(!shown.contains("green merges"), "{shown}");
}

#[test]
fn the_web_view_shows_an_old_stores_docs_apart_and_imports_one() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let bearer = format!("Bearer {token}");
    let plan = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "---\ntitle: Plan\n---\n\nThe server's plan.\n").unwrap();

    // An old store with a doc of the same name, one of its own, a user doc
    // and a page.
    let store = OldStore::at(&sb, "mac", sb.root.join("old-store"));
    store
        .file(
            "projects/demo/docs/plan/index.md",
            "---\ntitle: Old plan\n---\n\nThe old plan.\n",
        )
        .file(
            "projects/demo/docs/roadmap/index.md",
            "---\ntitle: Roadmap\nstatus: draft\n---\n\nQuarterly zeppelin goals.\n\n![chart](pic.png)\n",
        )
        .file("projects/demo/docs/roadmap/pic.png", "png")
        .file("user/docs/notes/index.md", "# Notes\n\nZeppelin notes.\n")
        .file("projects/demo/pages/site/index.html", "<p>old site</p>")
        .commit();
    let old = store.root.clone();
    let before = std::fs::read_to_string(old.join("projects/demo/docs/roadmap/index.md")).unwrap();
    std::fs::write(
        data_dir.join("config.toml"),
        format!("[legacy]\nstores = [{:?}]\n", old.to_str().unwrap()),
    )
    .unwrap();

    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let get = |path: &str| {
        let mut got = http
            .get(&url(path))
            .header("Authorization", &bearer)
            .call()
            .unwrap();
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap_or_default())
    };

    // Settings links the old stores, and their page lists the old docs.
    let (status, home) = get("/");
    assert_eq!(status, 200);
    let (_, settings) = get("/settings");
    assert!(settings.contains(r#"href="/legacy""#), "{settings}");
    assert!(!home.contains("Roadmap"), "the inbox shows an old doc");
    let (status, legacy) = get("/legacy");
    assert_eq!(status, 200, "{legacy}");
    assert!(legacy.contains("old-store"), "{legacy}");
    assert!(
        legacy.contains("/legacy/old-store/p/demo/docs/roadmap"),
        "{legacy}"
    );
    assert!(
        legacy.contains("/legacy/old-store/u/docs/notes"),
        "{legacy}"
    );
    assert!(
        legacy.contains("/legacy/old-store/p/demo/pages/site/"),
        "{legacy}"
    );
    assert!(
        legacy.contains("imported"),
        "the old plan has a server copy: {legacy}"
    );

    // The server's own pages never show the old docs.
    let (_, project) = get("/p/demo");
    assert!(!project.contains("Roadmap"), "{project}");
    let (_, server_plan) = get("/p/demo/docs/plan");
    assert!(
        server_plan.contains("The server&#39;s plan.")
            || server_plan.contains("The server's plan.")
    );
    assert!(!server_plan.contains("The old plan."));
    let (status, _) = get("/p/demo/docs/roadmap");
    assert_eq!(status, 404, "no fallback to the old store");

    // An old doc reads on its own page, with its files and an Import button.
    let (status, page) = get("/legacy/old-store/p/demo/docs/roadmap");
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("Quarterly zeppelin goals."), "{page}");
    assert!(page.contains("read-only copy from the old store"), "{page}");
    assert!(
        page.contains("/legacy/old-store/p/demo/docs/roadmap/files/pic.png"),
        "{page}"
    );
    assert!(
        page.contains("/legacy/old-store/p/demo/docs/roadmap/import"),
        "{page}"
    );
    let (status, pic) = get("/legacy/old-store/p/demo/docs/roadmap/files/pic.png");
    assert_eq!((status, pic.as_str()), (200, "png"));
    let mut site = http
        .get(&url("/legacy/old-store/p/demo/pages/site/"))
        .header("Authorization", &bearer)
        .call()
        .unwrap();
    assert_eq!(site.status().as_u16(), 200);
    let csp = site
        .headers()
        .get("content-security-policy")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(csp.contains("sandbox"), "{csp}");
    assert!(
        site.body_mut()
            .read_to_string()
            .unwrap()
            .contains("old site")
    );

    // Search keeps the old hits in their own group, or alone on request.
    let (_, found) = get("/search?q=zeppelin");
    assert!(found.contains("Old stores, read only"), "{found}");
    assert!(
        found.contains("/legacy/old-store/p/demo/docs/roadmap"),
        "{found}"
    );
    let mut results = http
        .get(&url("/search/results?q=zeppelin"))
        .header("Authorization", &bearer)
        .call()
        .unwrap();
    let results = json(&mut results);
    assert_eq!(results["hits"].as_array().unwrap().len(), 0, "{results}");
    assert!(
        !results["legacy"].as_array().unwrap().is_empty(),
        "{results}"
    );
    let (_, alone) = get("/search?in=legacy&q=plan");
    assert!(
        alone.contains("/legacy/old-store/p/demo/docs/plan"),
        "{alone}"
    );
    assert!(!alone.contains(r#"href="/p/demo/docs/plan""#), "{alone}");

    // Import makes a server doc and leaves the old copy as it was.
    let imported = http
        .post(&url("/legacy/old-store/p/demo/docs/roadmap/import"))
        .header("Authorization", &bearer)
        .header("Origin", &server.base)
        .send_form([("go", "1")])
        .unwrap();
    assert_eq!(imported.status().as_u16(), 303);
    assert_eq!(
        imported
            .headers()
            .get("location")
            .unwrap()
            .to_str()
            .unwrap(),
        "/p/demo/docs/roadmap"
    );
    let copied = data_dir.join("projects/demo/docs/roadmap");
    assert!(copied.join("index.md").is_file() && copied.join("pic.png").is_file());
    let (status, server_doc) = get("/p/demo/docs/roadmap");
    assert_eq!(status, 200);
    assert!(server_doc.contains("Quarterly zeppelin goals."));
    let (_, marked) = get("/legacy/old-store/p/demo/docs/roadmap");
    assert!(
        marked.contains("open the server&#39;s copy") || marked.contains("open the server's copy"),
        "{marked}"
    );
    let again = http
        .post(&url("/legacy/old-store/p/demo/docs/roadmap/import"))
        .header("Authorization", &bearer)
        .header("Origin", &server.base)
        .send_form([("go", "1")])
        .unwrap();
    assert_eq!(again.status().as_u16(), 409);
    assert_eq!(
        std::fs::read_to_string(old.join("projects/demo/docs/roadmap/index.md")).unwrap(),
        before
    );
    let log = std::process::Command::new("git")
        .args(["-C", data, "log", "-1", "--format=%an|%s"])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&log.stdout).trim(),
        "Ana|doc.import projects/demo/docs/roadmap"
    );
}

#[test]
fn a_tab_holds_one_event_stream_that_sends_the_sidebar_and_each_change() {
    use std::io::BufRead;
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let bearer = format!("Bearer {token}");
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);
    let url = |path: &str| format!("{}{path}", server.base);

    // The stream reads on its own thread, and hands each event over.
    let (events, received) = std::sync::mpsc::channel::<(String, String)>();
    let stream = client()
        .get(&url("/events"))
        .header("Authorization", &bearer)
        .call()
        .unwrap();
    assert_eq!(stream.status().as_u16(), 200);
    assert!(
        stream
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .starts_with("text/event-stream")
    );
    std::thread::spawn(move || {
        let mut stream = stream;
        let reader = std::io::BufReader::new(stream.body_mut().as_reader());
        let mut name = String::new();
        for line in reader.lines() {
            let Ok(line) = line else { return };
            if let Some(n) = line.strip_prefix("event: ") {
                name = n.to_string();
            } else if let Some(d) = line.strip_prefix("data: ")
                && events.send((name.clone(), d.to_string())).is_err()
            {
                return;
            }
        }
    });
    let next = |want: &str| loop {
        let (name, data) = received
            .recv_timeout(std::time::Duration::from_secs(20))
            .unwrap_or_else(|_| panic!("no {want} event"));
        if name == want {
            return data;
        }
    };

    // The sidebar comes first, with its counts.
    let nav: serde_json::Value = serde_json::from_str(&next("nav")).unwrap();
    assert_eq!(nav["projects"], serde_json::json!(["demo"]), "{nav}");
    assert_eq!(nav["counts"]["open"], 0, "{nav}");

    // A write wakes the stream at once: a doc says that something changed,
    // and a task brings the sidebar again with its new count.
    let wrote = client()
        .put(&url("/api/v1/p/demo/docs/plan"))
        .header("Authorization", &bearer)
        .header("Content-Type", "application/json")
        .send(serde_json::json!({"text": "# Plan\n", "base": "new"}).to_string())
        .unwrap();
    assert!(wrote.status().is_success(), "{}", wrote.status());
    next("changed");
    let task = client()
        .post(&url("/api/v1/p/demo/tasks"))
        .header("Authorization", &bearer)
        .header("Content-Type", "application/json")
        .send(serde_json::json!({"title": "Ship the plan"}).to_string())
        .unwrap();
    assert!(task.status().is_success(), "{}", task.status());
    let nav: serde_json::Value = serde_json::from_str(&next("nav")).unwrap();
    assert_eq!(nav["counts"]["open"], 1, "{nav}");
    next("changed");

    // The stream is for an ag server's people, and needs a token.
    let refused = client().get(&url("/events")).call().unwrap();
    assert_ne!(refused.status().as_u16(), 200);
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_live_page_patches_its_rows_from_the_event_stream_in_a_browser() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let plan = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "---\ntitle: Plan\n---\n\nShip it.\n").unwrap();
    let server = start(&sb, data);
    let status = std::process::Command::new("node")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/live-events.cjs"))
        .arg(&server.base)
        .arg(&token)
        .arg(&data_dir)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn a_person_follows_tasks_and_runs_in_the_web_view() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam, lee) = (token_of("Ana"), token_of("Sam"), token_of("Lee"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    std::fs::create_dir_all(data_dir.join("projects/secret/docs")).unwrap();
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let api = |method: &str, path: &str, token: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(url(&format!("/api/v1{path}")))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        (status, response.body_mut().read_to_string().unwrap())
    };
    let get = |path: &str, token: &str| {
        let mut got = http
            .get(&url(path))
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .unwrap();
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap())
    };
    let page = |path: &str, token: &str| {
        let (status, body) = get(path, token);
        assert_eq!(status, 200, "{path}: {body}");
        body
    };
    let form = |path: &str, token: &str, origin: &str, fields: &[(&str, &str)]| {
        let mut sent = http
            .post(&url(path))
            .header("Authorization", format!("Bearer {token}"))
            .header("Origin", origin)
            .send_form(fields.iter().copied())
            .unwrap();
        let status = sent.status().as_u16();
        let location = sent
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_string());
        (status, location, sent.body_mut().read_to_string().unwrap())
    };

    // Two tasks in demo, one in the closed project.
    for (project, body) in [
        (
            "demo",
            r#"{"title":"Fix the login","body":"It **loops** after the reset."}"#,
        ),
        ("demo", r#"{"title":"Write the docs"}"#),
        ("secret", r#"{"title":"Rotate the keys"}"#),
    ] {
        let (status, added) = api("POST", &format!("/p/{project}/tasks"), &ana, body);
        assert_eq!(status, 201, "{added}");
    }

    // A run on the first task: Ana's runner takes it, and its agent claims
    // the task.
    let (status, _) = api(
        "POST",
        "/runners",
        &ana,
        r#"{"name":"dev","harnesses":["claude"],"projects":["demo"]}"#,
    );
    assert_eq!(status, 200);
    let (status, asked) = api(
        "POST",
        "/runs",
        &ana,
        r#"{"project":"demo","prompt":"Fix the login\nStart from the reset page.","task":1}"#,
    );
    assert_eq!(status, 201, "{asked}");
    let (status, claimed) = api("POST", "/runners/dev/claim?wait=1", &ana, "");
    assert_eq!(status, 200, "{claimed}");
    let (status, _) = api("POST", "/runs/1/output", &ana, "working\n");
    assert_eq!(status, 200);

    // The task's page: what it asks, who holds it, its steps and its run.
    let task = page("/p/demo/tasks/1", &sam);
    assert!(task.contains("#1 Fix the login"), "{task}");
    assert!(task.contains("<strong>loops</strong>"), "{task}");
    assert!(
        task.contains("Claimed by claude, started by Ana, on dev"),
        "{task}"
    );
    assert!(task.contains("Ana added it"), "{task}");
    assert!(
        task.contains("claude, started by Ana, on dev claimed it"),
        "{task}"
    );
    assert!(task.contains(r#"href="/p/demo/runs/1""#), "{task}");
    assert!(task.contains("Run 1: <bdi>Fix the login</bdi>"), "{task}");
    // Sam does not hold it, so the page offers him nothing to do with it.
    assert!(!task.contains(r#"action="/p/demo/tasks/1/"#), "{task}");
    assert_eq!(get("/p/demo/tasks/9", &sam).0, 404);
    assert_eq!(get("/p/secret/tasks/3", &sam).0, 403);
    assert_eq!(get("/p/secret/tasks/1", &ana).0, 404);

    // Sam claims the second task from its page, hands it to Lee, and Lee
    // finishes it.
    let open = page("/p/demo/tasks/2", &sam);
    assert!(open.contains(r#"action="/p/demo/tasks/2/claim""#), "{open}");
    assert!(open.contains(r#"<option value="Lee">"#), "{open}");
    let foreign = form(
        "/p/demo/tasks/2/claim",
        &sam,
        "https://elsewhere.example",
        &[],
    );
    assert_eq!(foreign.0, 403);
    let claimed = form("/p/demo/tasks/2/claim", &sam, &server.base, &[]);
    assert_eq!(
        (claimed.0, claimed.1.as_deref()),
        (303, Some("/p/demo/tasks/2"))
    );
    let refused = form("/p/demo/tasks/2/done", &ana, &server.base, &[("note", "")]);
    assert_eq!(refused.0, 409, "{}", refused.2);
    assert!(
        refused
            .2
            .contains("task 2 is not yours to finish: only Sam may finish it"),
        "{}",
        refused.2
    );
    let handed = form(
        "/p/demo/tasks/2/hand",
        &sam,
        &server.base,
        &[("to", "Lee"), ("note", "needs a review")],
    );
    assert_eq!(handed.0, 303, "{}", handed.2);
    let again = form("/p/demo/tasks/2/claim", &sam, &server.base, &[]);
    assert_eq!(again.0, 409);
    assert!(again.2.contains("task 2 was handed to Lee"), "{}", again.2);
    let finished = form(
        "/p/demo/tasks/2/done",
        &lee,
        &server.base,
        &[("note", "shipped")],
    );
    assert_eq!(finished.0, 303, "{}", finished.2);
    let done = page("/p/demo/tasks/2", &lee);
    for step in [
        "Ana added it",
        "Sam claimed it",
        "Sam handed it off",
        "to Lee: needs a review",
        "Lee finished it",
        "shipped",
        "Finished by Lee",
    ] {
        assert!(done.contains(step), "{step}: {done}");
    }
    assert!(
        done.contains(r#"action="/p/demo/tasks/2/reopen""#),
        "{done}"
    );
    let (_, shown) = api("GET", "/p/demo/tasks/2", &ana, "");
    assert!(shown.contains(r#""state":"done""#), "{shown}");

    // The lists link to the pages.
    let tasks = page("/work/tasks", &sam);
    assert!(
        tasks.contains(r#"href="/p/demo/tasks/1">#1 Fix the login"#),
        "{tasks}"
    );
    assert!(
        tasks.contains(r#"href="/p/demo/tasks/2">#2 Write the docs"#),
        "{tasks}"
    );
    assert!(!tasks.contains("Rotate the keys"), "{tasks}");
    assert!(page("/work/tasks", &ana).contains("#3 Rotate the keys"));
    assert!(!page("/work/tasks?project=demo", &ana).contains("Rotate the keys"));
    assert_eq!(get("/work/tasks?project=secret", &sam).0, 403);
    let runs = page("/work/runs", &sam);
    assert!(
        runs.contains(r#"href="/p/demo/runs/1">Run 1: <bdi>Fix the login</bdi>"#),
        "{runs}"
    );
    assert!(runs.contains(r#"href="/p/demo/tasks/1">task #1"#), "{runs}");

    // The run's page shows its output to Ana, with where the next part
    // starts, and only the rest of it to Sam.
    let run = page("/p/demo/runs/1", &ana);
    assert!(run.contains("Run 1: Fix the login"), "{run}");
    assert!(run.contains("Start from the reset page."), "{run}");
    assert!(run.contains(r#"href="/p/demo/tasks/1""#), "{run}");
    assert!(
        run.contains(r#"data-log="/p/demo/runs/1/log" data-next="8""#),
        "{run}"
    );
    assert!(run.contains(">working\n</pre>"), "{run}");
    assert!(run.contains(r#"action="/p/demo/runs/1/stop""#), "{run}");
    assert!(run.contains("/assets/run-"), "{run}");
    let theirs = page("/p/demo/runs/1", &sam);
    assert!(!theirs.contains("ag_run-log"), "{theirs}");
    assert!(theirs.contains("Only Ana and their agents see"), "{theirs}");
    assert!(!theirs.contains("/runs/1/stop"), "{theirs}");
    assert_eq!(get("/p/secret/runs/1", &ana).0, 404);
    assert_eq!(get("/p/secret/runs/1", &sam).0, 403);

    // The log grows from where the page left it.
    let (status, _) = api("POST", "/runs/1/output", &ana, "more\n");
    assert_eq!(status, 200);
    let (status, log) = get("/p/demo/runs/1/log?from=8", &ana);
    assert_eq!(status, 200, "{log}");
    let log: serde_json::Value = serde_json::from_str(&log).unwrap();
    assert_eq!(
        log,
        serde_json::json!({"from": 8, "next": 13, "text": "more\n", "state": "running"})
    );
    assert_eq!(get("/p/demo/runs/1/log?from=0", &sam).0, 403);

    // Only Ana stops it, and only from this site's pages.
    assert_eq!(form("/p/demo/runs/1/stop", &sam, &server.base, &[]).0, 403);
    assert_eq!(
        form(
            "/p/demo/runs/1/stop",
            &ana,
            "https://elsewhere.example",
            &[]
        )
        .0,
        403
    );
    let stopped = form("/p/demo/runs/1/stop", &ana, &server.base, &[]);
    assert_eq!(
        (stopped.0, stopped.1.as_deref()),
        (303, Some("/p/demo/runs/1"))
    );
    let asked = page("/p/demo/runs/1", &ana);
    assert!(asked.contains("Asked to stop"), "{asked}");
    assert!(
        !asked.contains(r#"action="/p/demo/runs/1/stop""#),
        "{asked}"
    );
}

#[test]
fn the_memory_pages_show_notes_their_history_and_save_an_edit() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        format!("Bearer {}", added.lines().nth(1).unwrap())
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    for project in ["demo", "secret"] {
        std::fs::create_dir_all(data_dir.join(format!("projects/{project}/docs"))).unwrap();
    }
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let put = |path: &str, body: &str| {
        let request = ureq::http::Request::builder()
            .method("PUT")
            .uri(url(&format!("/api/v1{path}")))
            .header("Authorization", &ana)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        http.run(request).unwrap().status().as_u16()
    };
    assert_eq!(
        put("/u/memory/codex/mac/notes.md", r##"{"text":"# Mine\n"}"##),
        201
    );
    assert_eq!(
        put(
            "/p/demo/memory/claude/plan.md",
            r##"{"text":"# Plan\n\nShip on **Friday**.\n"}"##
        ),
        201
    );
    assert_eq!(
        put("/p/secret/memory/keys.md", r#"{"text":"Rotate.\n"}"#),
        201
    );
    let get = |token: &str, path: &str| {
        let mut response = http
            .get(&url(path))
            .header("Authorization", token)
            .call()
            .unwrap();
        let status = response.status().as_u16();
        (status, response.body_mut().read_to_string().unwrap())
    };
    let post = |token: &str, origin: &str, path: &str, form: &[(&str, &str)]| {
        let mut response = http
            .post(&url(path))
            .header("Authorization", token)
            .header("Origin", origin)
            .send_form(form.iter().copied())
            .unwrap();
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_string());
        (
            status,
            location,
            response.body_mut().read_to_string().unwrap(),
        )
    };

    // The list: the person's own notes, then each project they read.
    let (status, page) = get(&ana, "/memory");
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("Memory files outside projects"), "{page}");
    assert!(
        page.contains(r#"href="/u/memory/codex/mac/notes.md""#),
        "{page}"
    );
    assert!(
        page.contains(r#"href="/p/demo/memory/claude/plan.md""#),
        "{page}"
    );
    assert!(
        page.contains(r#"href="/p/secret/memory/keys.md""#),
        "{page}"
    );
    assert!(page.contains(r#"href="/memory" title="Memory (G Y)""#));
    let (_, page) = get(&sam, "/memory");
    assert!(!names_project(&page, "secret"), "{page}");
    assert_eq!(get(&sam, "/p/secret/memory/keys.md").0, 403);

    // A note: its text as Markdown, its history and the form that edits it.
    let (status, page) = get(&ana, "/p/demo/memory/claude/plan.md");
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("<strong>Friday</strong>"), "{page}");
    assert!(
        page.contains("created by <span dir=\"auto\">Ana</span>"),
        "{page}"
    );
    let base_of = |page: &str| {
        page.split(r#"name="base" value=""#)
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_else(|| panic!("no base in {page}"))
            .to_string()
    };
    let first = base_of(&page);
    let (status, location, body) = post(
        &ana,
        &server.base,
        "/p/demo/memory/claude/plan.md",
        &[
            ("text", "# Plan\r\n\r\nShip the 18th.\r\n"),
            ("base", &first),
        ],
    );
    assert_eq!(status, 303, "{body}");
    assert_eq!(location.as_deref(), Some("/p/demo/memory/claude/plan.md"));
    let written =
        std::fs::read_to_string(data_dir.join("projects/demo/memory/claude/plan.md")).unwrap();
    assert_eq!(written, "# Plan\n\nShip the 18th.\n");
    let (_, page) = get(&ana, "/p/demo/memory/claude/plan.md");
    assert!(page.contains("Ship the 18th."), "{page}");
    assert!(
        page.contains("changed by <span dir=\"auto\">Ana</span>"),
        "{page}"
    );
    assert_ne!(base_of(&page), first);
    let old = page
        .split("/p/demo/memory/claude/plan.md?at=")
        .nth(2)
        .and_then(|rest| rest.split('"').next())
        .unwrap_or_else(|| panic!("no second version in {page}"))
        .to_string();
    let (status, page) = get(&ana, &format!("/p/demo/memory/claude/plan.md?at={old}"));
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("<strong>Friday</strong>"), "{page}");
    assert!(page.contains("Back to the current version"), "{page}");
    assert!(page.contains("Save as the current version"), "{page}");
    assert_eq!(get(&ana, "/p/demo/memory/claude/plan.md?at=zzz").0, 400);

    // An edit based on an older version writes nothing and keeps the text.
    let (status, _, page) = post(
        &ana,
        &server.base,
        "/p/demo/memory/claude/plan.md",
        &[("text", "Stale words.\n"), ("base", &first)],
    );
    assert_eq!(status, 409, "{page}");
    assert!(page.contains("changed since you read it"), "{page}");
    assert!(page.contains("Stale words."), "{page}");
    let unchanged =
        std::fs::read_to_string(data_dir.join("projects/demo/memory/claude/plan.md")).unwrap();
    assert_eq!(unchanged, "# Plan\n\nShip the 18th.\n");

    // A post from another site, or into a project the person may not
    // write in, is refused.
    let (status, _, _) = post(
        &ana,
        "https://elsewhere.example",
        "/p/demo/memory/claude/plan.md",
        &[("text", "x\n"), ("base", &first)],
    );
    assert_eq!(status, 403);
    let (status, _, _) = post(
        &sam,
        &server.base,
        "/p/secret/memory/keys.md",
        &[("text", "x\n"), ("base", "abc")],
    );
    assert_eq!(status, 403);

    // The person's own notes edit the same way.
    let (_, page) = get(&ana, "/u/memory/codex/mac/notes.md");
    let (status, _, _) = post(
        &ana,
        &server.base,
        "/u/memory/codex/mac/notes.md",
        &[("text", "# Mine, again\n"), ("base", &base_of(&page))],
    );
    assert_eq!(status, 303);

    let log = std::process::Command::new("git")
        .args(["log", "--format=%an|%s"])
        .current_dir(&data_dir)
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&log.stdout);
    assert!(
        log.contains("Ana|memory.write projects/demo/memory/claude/plan.md"),
        "{log}"
    );
    assert!(
        log.contains("Ana|memory.write memory/codex/mac/notes.md"),
        "{log}"
    );
}

#[test]
fn the_agents_page_shows_who_works_where_in_the_projects_one_reads() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        format!("Bearer {}", added.lines().nth(1).unwrap())
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    for project in ["demo", "secret"] {
        std::fs::create_dir_all(data_dir.join(format!("projects/{project}/docs"))).unwrap();
    }
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);
    let http = client();
    let url = |path: &str| format!("{}{path}", server.base);
    let call = |method: &str, token: &str, path: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(url(&format!("/api/v1{path}")))
            .header("Authorization", token)
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        let body = response.body_mut().read_to_string().unwrap();
        assert!(status < 300, "{method} {path}: {status} {body}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap_or_default()
    };
    let start_session = |agent: &str, machine: &str, project: &str| {
        let started = call(
            "POST",
            &ana,
            "/sessions",
            serde_json::json!({"agent": agent, "machine": machine, "project": project}),
        );
        (
            format!("Bearer {}", started["token"].as_str().unwrap()),
            started["session"].as_str().unwrap().to_string(),
        )
    };
    let (codex, scout) = start_session("codex", "mac", "demo");
    call(
        "PUT",
        &codex,
        "/sessions/current",
        serde_json::json!({"branch": "lexer", "head": "abcdef1234", "worktree": "/work/app"}),
    );
    call("PUT", &codex, "/p/demo/agents/scout", serde_json::json!({}));
    call(
        "POST",
        &codex,
        "/agents/state",
        serde_json::json!({"state": "blocked", "note": "waiting on a review"}),
    );
    call(
        "POST",
        &ana,
        "/p/demo/tasks",
        serde_json::json!({"title": "Fix the lexer"}),
    );
    call(
        "POST",
        &codex,
        "/p/demo/tasks/1/claim",
        serde_json::json!({}),
    );
    start_session("claude", "dev", "secret");
    let (gone, gone_id) = start_session("grok", "lab", "demo");
    call("DELETE", &gone, "/sessions/current", serde_json::json!({}));

    let page = |token: &str, query: &str| {
        let mut response = http
            .get(&url(&format!("/work/sessions{query}")))
            .header("Authorization", token)
            .call()
            .unwrap();
        let status = response.status().as_u16();
        (status, response.body_mut().read_to_string().unwrap())
    };
    let (status, shown) = page(&ana, "");
    assert_eq!(status, 200, "{shown}");
    let working = shown
        .split(r#"<h2 id="lately">"#)
        .next()
        .unwrap()
        .to_string();
    assert!(
        working.contains(&format!(
            r#"<a href="/work/sessions/{scout}" dir="auto">@scout</a>"#
        )),
        "{working}"
    );
    assert!(working.contains(">codex, on mac</span>"), "{working}");
    assert!(working.contains("<code>lexer@abcdef1</code>"), "{working}");
    assert!(working.contains("/work/app"), "{working}");
    assert!(
        working.contains(r#"<span class="badge attn">blocked</span>"#),
        "{working}"
    );
    assert!(working.contains(">#1 Fix the lexer</a>"), "{working}");
    assert!(working.contains(">waiting on a review</span>"), "{working}");
    assert!(working.contains(">on dev</span>"), "{working}");
    assert!(!working.contains(&gone_id), "{working}");
    let lately = shown.split(r#"<h2 id="lately">"#).nth(1).unwrap();
    assert!(lately.contains(&gone_id), "{lately}");
    assert!(lately.contains(">on lab</span>"), "{lately}");
    assert!(
        lately.contains(r#"<span class="badge draft">ended</span>"#),
        "{lately}"
    );
    assert!(
        shown.contains(r#"<a href="/work/sessions" class="on" aria-current="page">Sessions</a>"#),
        "{shown}"
    );

    let (_, shown) = page(&ana, "?project=secret");
    assert!(
        shown.contains(">claude</a></span>"),
        "one person and one machine need no name: {shown}"
    );
    assert!(!shown.contains("@scout"), "{shown}");
    let (status, shown) = page(&sam, "");
    assert_eq!(status, 200);
    assert!(shown.contains("@scout"), "{shown}");
    assert!(!names_project(&shown, "secret"), "{shown}");
    assert!(!shown.contains("on dev"), "{shown}");
    assert_eq!(page(&sam, "?project=secret").0, 403);
}

// Whether a page names a project anywhere: a link to it, a filter by it, or
// its name as the text of an element. The Secrets page does not
// count as naming a project called "secret".
fn names_project(page: &str, project: &str) -> bool {
    let page = page
        .replace(r#"href="/secrets""#, "")
        .replace(">Secrets<", "><");
    page.contains(project)
}

// The docs of one list on a web page, in order, and its "Load older" link.
fn listed_docs(page: &str) -> (Vec<String>, Option<String>) {
    let unescape = |s: &str| {
        s.replace("&#x2f;", "/")
            .replace("&#x2F;", "/")
            .replace("&#47;", "/")
            .replace("&amp;", "&")
            .replace("&#38;", "&")
    };
    let list = page
        .split("id=\"docs-list\"")
        .nth(1)
        .and_then(|rest| rest.split("</ul>").next())
        .unwrap_or("");
    let rows = list
        .split("data-ui-item=\"")
        .skip(1)
        .map(|item| unescape(item.split('"').next().unwrap()))
        .collect();
    let older = page
        .split_once("data-older=\"docs-list\"")
        .and_then(|(head, _)| head.rsplit("href=\"").next())
        .and_then(|href| href.split('"').next())
        .map(unescape);
    (rows, older)
}

// Docs written by hand before the server starts, each a minute newer than
// the one before, so their order is known.
fn write_docs(data_dir: &std::path::Path, project: &str, names: &[String], first: i64) {
    for (i, name) in names.iter().enumerate() {
        let path = data_dir.join(format!("projects/{project}/docs/{name}/index.md"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("---\ntitle: {name}\ntype: note\n---\n\nText.\n"),
        )
        .unwrap();
        let at =
            std::time::UNIX_EPOCH + std::time::Duration::from_secs((first + 60 * i as i64) as u64);
        std::fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }
}

#[test]
fn the_docs_page_and_a_project_list_docs_from_the_database_100_at_a_time() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        format!("Bearer {}", added.lines().nth(1).unwrap())
    };
    let (ana, sam) = (token("Ana"), token("Sam"));
    let first = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
        - 1_000_000;
    // The newest doc of all sits in a project that Ana may not read.
    write_docs(&data_dir, "team", &["secret".to_string()], first);
    text(&ag(&["access", "grant", "Sam", "team", "--read"]));
    let server = start(&sb, data);
    // The server commits what it finds at its start, so these come after it
    // and keep the times of their files.
    let names: Vec<String> = (0..250).map(|i| format!("doc-{i:03}")).collect();
    write_docs(&data_dir, "demo", &names, first);
    assert!(text(&ag(&["reindex"])).contains("indexed 251 docs"));
    let http = client();
    let page = |path: &str, auth: &str| {
        let mut response = http
            .get(&format!("{}{path}", server.base))
            .header("Authorization", auth)
            .call()
            .unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}");
        response.body_mut().read_to_string().unwrap()
    };
    let demo = |range: std::ops::Range<usize>| -> Vec<String> {
        range
            .rev()
            .map(|i| format!("/p/demo/docs/doc-{i:03}"))
            .collect()
    };

    let index = page("/search", &ana);
    let (rows, older) = listed_docs(&index);
    assert_eq!(rows, demo(150..250), "the newest 100, newest first");
    assert!(!index.contains("/p/team"), "a closed project stays hidden");
    let older = older.expect("a link to older docs");
    assert!(older.starts_with("?before="), "{older}");

    let second = page(&format!("/search{older}"), &ana);
    let (rows, older) = listed_docs(&second);
    assert_eq!(rows, demo(50..150), "the next 100, with no overlap");
    let older = older.expect("one more page");
    let (rows, older) = listed_docs(&page(&format!("/search{older}"), &ana));
    assert_eq!(rows, demo(0..50));
    assert_eq!(older, None, "the last page has no link");

    // A window that a script keeps after loading older rows: every row down
    // to the one it names, so a live patch keeps what was added.
    let (rows, _) = listed_docs(&page("/search?through=1:%2Fnone", &ana));
    assert_eq!(rows.len(), 250, "all of Ana's docs, under the cap");
    let through = format!("{}:demo%2Fdoc-150", first + 60 * 150);
    let (rows, older) = listed_docs(&page(&format!("/search?through={through}"), &ana));
    assert_eq!(rows, demo(150..250));
    assert!(older.is_some_and(|o| o.contains("doc-150")));
    assert_eq!(
        http.get(&format!("{}/search?before=nonsense", server.base))
            .header("Authorization", &ana)
            .call()
            .unwrap()
            .status()
            .as_u16(),
        400
    );

    let (rows, _) = listed_docs(&page("/search", &sam));
    assert_eq!(rows[0], "/p/team/docs/secret", "Sam reads the team");

    // A new write shows at the top of the first page at once.
    let body = serde_json::json!({"text": "---\ntitle: Fresh\n---\n\nNew.\n", "base": "new"});
    let request = ureq::http::Request::builder()
        .method("PUT")
        .uri(format!("{}/api/v1/p/demo/docs/fresh", server.base))
        .header("Authorization", &ana)
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .unwrap();
    assert_eq!(http.run(request).unwrap().status().as_u16(), 201);
    let (rows, _) = listed_docs(&page("/search", &ana));
    assert_eq!(rows[0], "/p/demo/docs/fresh");
    assert_eq!(rows[1..], demo(151..250)[..]);

    // A project's page pages the same way and keeps its filters.
    let project = page("/p/demo?type=note", &ana);
    assert!(project.contains("data-live"), "a server patches it live");
    let (rows, older) = listed_docs(&project);
    assert_eq!(rows, demo(150..250), "the fresh doc has no type");
    let older = older.unwrap();
    assert!(older.starts_with("?type=note&before="), "{older}");
    let (rows, older) = listed_docs(&page(&format!("/p/demo{older}"), &ana));
    assert_eq!(rows, demo(50..150));
    assert!(older.is_some());
    let (rows, _) = listed_docs(&page("/p/demo", &ana));
    assert_eq!(
        rows,
        ["/p/demo/docs/fresh"],
        "notes stay out of the open docs"
    );
    let (rows, _) = listed_docs(&page("/p/demo?status=any", &ana));
    assert_eq!(rows.len(), 100);
    assert_eq!(rows[0], "/p/demo/docs/fresh");
    assert_eq!(
        http.get(&format!("{}/p/team", server.base))
            .header("Authorization", &ana)
            .call()
            .unwrap()
            .status()
            .as_u16(),
        403
    );
}

// Milestone 7: the inbox and the docs page answer in well under 100 ms at 20,000 docs in a
// release build. A debug build is slower, so the bound here is loose; it
// fails when a page reads every doc again.
#[test]
fn the_inbox_and_the_docs_page_stay_fast_at_20000_docs() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let ana = format!("Bearer {}", added.lines().nth(1).unwrap());
    for i in 0..20_000 {
        let path = data_dir.join(format!("projects/p{}/docs/doc-{i:05}/index.md", i % 20));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            format!("---\ntitle: Doc {i}\nstatus: draft\n---\n\nText {i}.\n"),
        )
        .unwrap();
    }
    let started = std::time::Instant::now();
    let server = start(&sb, data);
    eprintln!("started in {:?}", started.elapsed());
    let http = client();
    let timed = |path: &str| {
        let started = std::time::Instant::now();
        let mut response = http
            .get(&format!("{}{path}", server.base))
            .header("Authorization", &ana)
            .call()
            .unwrap();
        assert_eq!(response.status().as_u16(), 200, "{path}");
        let page = response.body_mut().read_to_string().unwrap();
        let took = started.elapsed();
        eprintln!("{path}: {took:?}");
        (page, took)
    };
    let (_, inbox) = timed("/");
    let (index, first) = timed("/search");
    let (rows, older) = listed_docs(&index);
    assert_eq!(rows.len(), 100);
    let (_, again) = timed("/search");
    let (project, in_project) = timed("/p/p3");
    assert_eq!(listed_docs(&project).0.len(), 100);
    let (_, deep) = timed(&format!("/search{}", older.unwrap()));
    for took in [inbox, first, again, in_project, deep] {
        assert!(took < std::time::Duration::from_millis(1500), "{took:?}");
    }
}

#[test]
fn the_palette_finds_mail_tasks_and_skills_that_the_viewer_may_open() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    std::fs::create_dir_all(data_dir.join("projects/secret/docs")).unwrap();
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);
    let http = client();
    let api = |method: &str, path: &str, token: &str, body: serde_json::Value| {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = http.run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap_or_default();
        assert!(
            (200..300).contains(&status),
            "{method} {path}: {status} {text}"
        );
        serde_json::from_str::<serde_json::Value>(&text).unwrap_or(serde_json::Value::Null)
    };
    let get = |path: &str, token: Option<&str>| {
        let mut request = http.get(format!("{}{path}", server.base));
        if let Some(token) = token {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let mut got = request.call().unwrap();
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap())
    };
    let search = |query: &str, token: &str| {
        let (status, body) = get(&format!("/search/results?{query}"), Some(token));
        assert_eq!(status, 200, "{query}: {body}");
        serde_json::from_str::<serde_json::Value>(&body).unwrap()
    };
    let urls = |found: &serde_json::Value, group: &str| -> Vec<String> {
        found[group]
            .as_array()
            .unwrap_or_else(|| panic!("no {group}: {found}"))
            .iter()
            .map(|h| h["url"].as_str().unwrap().to_string())
            .collect()
    };

    // A doc, mail in an open room of each project and in a deleted one,
    // a task in each project, and skills in the hub and in each project.
    api(
        "PUT",
        "/p/demo/docs/crossing",
        &ana,
        serde_json::json!({"text": "---\ntitle: Zebra plan\n---\n\nStripes.\n", "base": "new"}),
    );
    let room = |project: &str, name: &str| {
        api(
            "POST",
            &format!("/p/{project}/rooms"),
            &ana,
            serde_json::json!({"name": name, "purpose": "Paint"}),
        );
    };
    let send = |project: &str, room: &str, body: &str| {
        api(
            "POST",
            &format!("/p/{project}/mail"),
            &ana,
            serde_json::json!({"room": room, "body": body}),
        )["id"]
            .as_i64()
            .unwrap()
    };
    room("demo", "fix");
    let fix = send(
        "demo",
        "fix",
        "The zebra crossing\nneeds new paint by Friday",
    );
    room("secret", "vault");
    send("secret", "vault", "Zebra keys rotate tonight");
    room("demo", "old");
    send("demo", "old", "A zebra from the old room");
    api(
        "DELETE",
        "/p/demo/rooms/old?confirm=old",
        &ana,
        serde_json::json!({}),
    );
    api(
        "POST",
        "/p/demo/tasks",
        &ana,
        serde_json::json!({"title": "Paint the zebra", "body": "Use white paint."}),
    );
    api(
        "POST",
        "/p/secret/tasks",
        &ana,
        serde_json::json!({"title": "Zebra secret"}),
    );
    let skill = |path: &str, name: &str, description: &str| {
        let files = serde_json::json!([{"path": "SKILL.md",
            "text": format!("---\nname: {name}\ndescription: {description}\n---\nDo it.\n")}]);
        api(
            "PUT",
            path,
            &ana,
            serde_json::json!({"files": files, "base": "new"}),
        );
    };
    skill(
        "/u/skills/crossings",
        "crossings",
        "Helps with zebra crossings.",
    );
    skill("/p/demo/skills/stripes", "stripes", "Paints zebra stripes.");
    skill("/p/secret/skills/vault", "vault", "Guards the zebra keys.");

    // Sam reads demo alone: each group holds what he may open, and the
    // deleted room and the closed project leave nothing.
    let found = search("q=zebra", &sam);
    assert_eq!(urls(&found, "hits"), ["/p/demo/docs/crossing"], "{found}");
    let mail_url = format!("/p/demo/mail?room=fix&channel=general&m={fix}");
    assert_eq!(urls(&found, "mail"), [mail_url.as_str()], "{found}");
    assert_eq!(found["mail"][0]["title"], "The zebra crossing", "{found}");
    assert_eq!(found["mail"][0]["status"], "Ana", "{found}");
    assert_eq!(found["mail"][0]["place"], "demo/fix #general", "{found}");
    assert_eq!(urls(&found, "tasks"), ["/p/demo/tasks/1"], "{found}");
    assert_eq!(found["tasks"][0]["status"], "open", "{found}");
    assert_eq!(
        urls(&found, "skills"),
        ["/u/skills/crossings", "/p/demo/skills/stripes"],
        "{found}"
    );
    let text = found.to_string();
    assert!(
        !text.contains("secret") && !text.contains("room=old"),
        "{text}"
    );
    // Each link opens for him.
    let (status, page) = get(&mail_url, Some(&sam));
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("needs new paint"), "{page}");
    assert_eq!(get("/p/demo/tasks/1", Some(&sam)).0, 200);
    assert_eq!(get("/p/demo/skills/stripes", Some(&sam)).0, 200);

    // Ana reads both projects.
    let found = search("q=zebra", &ana);
    assert_eq!(urls(&found, "mail").len(), 2, "{found}");
    assert!(urls(&found, "mail")[0].starts_with("/p/secret/mail?room=vault"));
    assert_eq!(
        urls(&found, "tasks"),
        ["/p/secret/tasks/2", "/p/demo/tasks/1"]
    );
    assert!(urls(&found, "skills").contains(&"/p/secret/skills/vault".to_string()));

    // A kind narrows the answer to its group; every word must match.
    let only = search("q=zebra&kind=mail", &sam);
    assert_eq!(urls(&only, "mail"), [mail_url.as_str()]);
    for group in ["hits", "legacy", "tasks", "skills"] {
        assert!(urls(&only, group).is_empty(), "{group}: {only}");
    }
    let only = search("q=zebra%20white&kind=tasks", &sam);
    assert_eq!(urls(&only, "tasks"), ["/p/demo/tasks/1"], "{only}");
    assert!(urls(&only, "mail").is_empty() && urls(&only, "hits").is_empty());
    let only = search("q=zebra&kind=docs", &sam);
    assert_eq!(urls(&only, "hits"), ["/p/demo/docs/crossing"]);
    assert!(urls(&only, "mail").is_empty() && urls(&only, "skills").is_empty());
    let only = search("q=stripes&kind=skills", &sam);
    assert_eq!(urls(&only, "skills"), ["/p/demo/skills/stripes"], "{only}");
    let (status, body) = get("/search/results?q=zebra&kind=people", Some(&sam));
    assert_eq!(status, 400, "{body}");

    // An agent's token finds tasks but no mail, as an agent reads only its
    // inbox; and a request with no token is refused.
    let started = api(
        "POST",
        "/sessions",
        &ana,
        serde_json::json!({"agent": "claude", "machine": "dev"}),
    );
    let agent = started["token"].as_str().unwrap().to_string();
    let found = search("q=zebra", &agent);
    assert!(urls(&found, "mail").is_empty(), "{found}");
    assert_eq!(urls(&found, "tasks").len(), 2, "{found}");
    assert_eq!(get("/search/results?q=zebra", None).0, 401);

    // A server's palette offers a chip for each kind.
    let (_, home) = get("/", Some(&sam));
    for kind in ["all", "docs", "mail", "tasks", "skills"] {
        assert!(
            home.contains(&format!("data-find-kind=\"{kind}\"")),
            "{kind}: {home}"
        );
    }
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn every_page_shares_one_shell_and_a_doc_keeps_its_comments_beside_it_in_a_browser() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let plan = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    let body: String = (1..=12)
        .map(|n| format!("## Step {n}\n\nStripes on step {n}, painted and checked.\n\n"))
        .collect();
    std::fs::write(
        &plan,
        format!("---\ntitle: Zebra plan\ntype: plan\nstatus: draft\n---\n\n# Zebra plan\n\nStripes.\n\n{body}"),
    )
    .unwrap();
    std::fs::create_dir_all(data_dir.join("projects/ops/docs")).unwrap();
    let server = start(&sb, data);
    // Mail in two projects, for the inbox's pictures.
    let post = |path: &str, body: serde_json::Value| {
        let sent = client()
            .post(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .unwrap();
        assert!(sent.status().is_success(), "{path}: {}", sent.status());
    };
    post(
        "/p/demo/rooms",
        serde_json::json!({"name": "fix", "purpose": "Fix the zebra crossing"}),
    );
    post(
        "/p/ops/rooms",
        serde_json::json!({"name": "deploy", "purpose": "Ship the paint"}),
    );
    for (project, room, body) in [
        (
            "demo",
            "fix",
            "The zebra crossing needs paint\n\nThe stripes by the school faded over the winter.",
        ),
        (
            "ops",
            "deploy",
            "Paint truck booked for Friday\n\nIt comes at eight and needs the road closed.",
        ),
        (
            "demo",
            "fix",
            "Which white do we use?\n\nThe council lists two road paints.",
        ),
    ] {
        post(
            &format!("/p/{project}/mail"),
            serde_json::json!({"room": room, "body": body}),
        );
    }
    let mut node = std::process::Command::new("node");
    node.arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/layout.cjs"))
        .arg(&server.base)
        .arg(&token)
        .arg("/p/demo/docs/plan");
    let status = node.status().unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn the_palette_searches_after_a_pause_and_narrows_by_kind_in_a_browser() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    let plan = data_dir.join("projects/demo/docs/plan/index.md");
    std::fs::create_dir_all(plan.parent().unwrap()).unwrap();
    std::fs::write(&plan, "---\ntitle: Zebra plan\n---\n\nStripes.\n").unwrap();
    let server = start(&sb, data);
    let post = |path: &str, body: serde_json::Value| {
        let sent = client()
            .post(format!("{}/api/v1{path}", server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .unwrap();
        assert!(sent.status().is_success(), "{path}: {}", sent.status());
    };
    post(
        "/p/demo/rooms",
        serde_json::json!({"name": "fix", "purpose": "Paint"}),
    );
    post(
        "/p/demo/mail",
        serde_json::json!({"room": "fix", "body": "The zebra crossing needs paint"}),
    );
    post(
        "/p/demo/tasks",
        serde_json::json!({"title": "Paint the zebra"}),
    );
    let status = std::process::Command::new("node")
        .arg(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/palette.cjs"))
        .arg(&server.base)
        .arg(&token)
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn an_agent_sends_feedback_on_ag_and_a_person_handles_it() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let token_of = |name: &str| {
        let added = text(&ag(&["person", "add", name]));
        added.lines().nth(1).unwrap().to_string()
    };
    let (ana, sam) = (token_of("Ana"), token_of("Sam"));
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    std::fs::create_dir_all(data_dir.join("projects/secret/docs")).unwrap();
    text(&ag(&["access", "grant", "Ana", "secret"]));
    let server = start(&sb, data);

    // Ana's agent works on dev, Ana herself on home, and Sam on lab.
    let run = |machine: &str, args: &[&str], input: &str| {
        use std::io::Write;
        let mut command = sb.command(env!("CARGO_BIN_EXE_ag"), machine, &sb.root, args);
        if machine == "dev" {
            command.env("CLAUDE_CODE_SESSION_ID", "c-1");
        }
        let mut child = command
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    for (machine, token) in [("dev", &ana), ("home", &ana), ("lab", &sam)] {
        text(&run(
            machine,
            &["remote", "set", &server.base, "--machine", machine],
            "",
        ));
        text(&run(machine, &["remote", "login"], &format!("{token}\n")));
    }
    let failed = |out: std::process::Output| {
        assert!(!out.status.success(), "{out:?}");
        String::from_utf8_lossy(&out.stderr).to_string()
    };

    // The agent reports a gap in ag itself.
    let sent = text(&run(
        "dev",
        &[
            "feedback",
            "send",
            "No way to mark a doc done",
            "--kind",
            "missing",
            "--about",
            "ag docs",
            "--project",
            "demo",
            "--body",
            "ag docs has no status command, only put with the frontmatter.",
        ],
        "",
    ));
    assert_eq!(sent.trim(), "sent feedback 1");
    // The same report again counts on the open item, with the new detail kept.
    let again = text(&run(
        "dev",
        &[
            "feedback",
            "send",
            "no way to mark a doc done",
            "--kind",
            "missing",
            "--about",
            "ag docs",
            "--project",
            "demo",
            "--body-file",
            "-",
        ],
        "I had to rewrite the whole doc to change one field.\n",
    ));
    assert_eq!(
        again.trim(),
        "feedback 1 was already open: counted again, 2 times now"
    );
    // A kind ag doesn't know is refused.
    assert!(
        failed(run(
            "dev",
            &["feedback", "send", "Odd", "--kind", "praise"],
            ""
        ))
        .contains("praise")
    );
    // Feedback about a closed project is for those who can read it.
    text(&run(
        "dev",
        &[
            "feedback",
            "send",
            "ag tasks list is slow",
            "--kind",
            "bug",
            "--project",
            "secret",
        ],
        "",
    ));

    let open = text(&run("home", &["feedback", "list"], ""));
    assert!(
        open.contains(
            "1\topen\tmissing\tag docs\tNo way to mark a doc done  (2x)\tclaude, started by Ana, on dev"
        ),
        "{open}"
    );
    assert!(
        open.contains("2\topen\tbug\t-\tag tasks list is slow"),
        "{open}"
    );
    let shown = text(&run("home", &["feedback", "show", "1"], ""));
    assert!(shown.contains("project: demo"), "{shown}");
    assert!(shown.contains("(via cli)"), "{shown}");
    assert!(shown.contains("only put with the frontmatter"), "{shown}");
    assert!(shown.contains("rewrite the whole doc"), "{shown}");

    // Sam sees what he can read, and nothing of the closed project.
    let seen = text(&run("lab", &["feedback", "list", "--state", "all"], ""));
    assert!(seen.contains("No way to mark a doc done"), "{seen}");
    assert!(!seen.contains("slow"), "{seen}");
    assert!(failed(run("lab", &["feedback", "show", "2"], "")).contains("no feedback 2"));

    // An agent sends feedback; only a person says what came of it.
    assert!(
        failed(run("dev", &["feedback", "handle", "1"], ""))
            .contains("only a person marks feedback")
    );
    let handled = text(&run(
        "home",
        &[
            "feedback",
            "handle",
            "1",
            "--note",
            "doc statuses are on the way",
        ],
        "",
    ));
    assert!(handled.starts_with("1\thandled\tmissing"), "{handled}");
    assert!(failed(run("home", &["feedback", "handle", "1"], "")).contains("already handled"));
    let left = text(&run("home", &["feedback", "list"], ""));
    assert!(!left.contains("No way to mark a doc done"), "{left}");
    let reopened = text(&run("home", &["feedback", "reopen", "1"], ""));
    assert!(reopened.starts_with("1\topen"), "{reopened}");

    // Over MCP, an agent lists what's open and sends its own.
    let http = client();
    let mcp = format!("{}/mcp?machine=dev", server.base);
    let person = format!("Bearer {ana}");
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", &person);
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        http.run(request.body(body.to_string()).unwrap()).unwrap()
    };
    let opened = post(
        None,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "1"}}}),
    );
    let session = opened
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    post(
        Some(&session),
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    let mut next = 1;
    let mut call = |tool: &str, args: serde_json::Value| {
        next += 1;
        let mut answered = post(
            Some(&session),
            serde_json::json!({"jsonrpc": "2.0", "id": next, "method": "tools/call",
                "params": {"name": tool, "arguments": args}}),
        );
        json(&mut answered)["result"].clone()
    };
    let listed = call("list_feedback", serde_json::json!({"kind": "missing"}));
    assert_eq!(listed["isError"], false, "{listed}");
    let items = listed["structuredContent"]["items"].as_array().unwrap();
    assert_eq!(items.len(), 1, "{listed}");
    assert_eq!(items[0]["count"], 2);
    let mcp_sent = call(
        "send_feedback",
        serde_json::json!({"kind": "docs", "title": "The skill never names ag rules",
            "about": "ag skill", "project": "demo"}),
    );
    assert_eq!(mcp_sent["isError"], false, "{mcp_sent}");
    let item = &mcp_sent["structuredContent"];
    assert_eq!(item["id"], 3, "{item}");
    assert_eq!(item["via"], "mcp", "{item}");
    assert_eq!(item["project"], "demo", "{item}");
    assert_eq!(item["version"], env!("CARGO_PKG_VERSION"), "{item}");
    let bad = call(
        "send_feedback",
        serde_json::json!({"kind": "docs", "title": "two\nlines"}),
    );
    assert_eq!(bad["isError"], true, "{bad}");

    // In the web view, the feedback page lists it and a person marks it.
    let url = |path: &str| format!("{}{path}", server.base);
    let sign_in = |token: &str| {
        let signed = http
            .post(&url("/sign-in"))
            .header("Origin", &server.base)
            .send_form([("token", token), ("next", "/feedback")])
            .unwrap();
        signed
            .headers()
            .get("set-cookie")
            .unwrap()
            .to_str()
            .unwrap()
            .split(';')
            .next()
            .unwrap()
            .to_string()
    };
    let (ana_cookie, sam_cookie) = (sign_in(&ana), sign_in(&sam));
    let page = |cookie: &str, path: &str| {
        let mut got = http
            .get(&url(path))
            .header("Cookie", cookie)
            .call()
            .unwrap();
        assert_eq!(got.status().as_u16(), 200, "{path}");
        got.body_mut().read_to_string().unwrap()
    };
    let shown = page(&ana_cookie, "/feedback");
    assert!(shown.contains("3 reports are open."), "{shown}");
    assert!(shown.contains("#1 No way to mark a doc done"), "{shown}");
    assert!(shown.contains("Sent 2 times"), "{shown}");
    assert!(shown.contains("ag tasks list is slow"), "{shown}");
    assert!(shown.contains("over MCP"), "{shown}");
    assert!(shown.contains(r#"action="/feedback/1/handle""#), "{shown}");
    assert!(shown.contains(r#"href="/feedback?kind=docs""#), "{shown}");
    let docs_only = page(&ana_cookie, "/feedback?kind=docs");
    assert!(
        docs_only.contains("#3 The skill never names ag rules"),
        "{docs_only}"
    );
    assert!(!docs_only.contains("#1 No way"), "{docs_only}");
    let sams = page(&sam_cookie, "/feedback");
    assert!(!sams.contains("slow"), "{sams}");
    assert!(sams.contains("2 reports are open."), "{sams}");
    let mut nav = http
        .get(&url("/nav"))
        .header("Cookie", &ana_cookie)
        .call()
        .unwrap();
    assert_eq!(json(&mut nav)["counts"]["feedback"], 3);

    // A post from another site is refused, and so is an agent's token.
    let foreign = http
        .post(&url("/feedback/1/handle"))
        .header("Cookie", &ana_cookie)
        .header("Origin", "https://elsewhere.example")
        .send_form([("note", "")])
        .unwrap();
    assert_eq!(foreign.status().as_u16(), 403);
    let started = ureq::http::Request::builder()
        .method("POST")
        .uri(url("/api/v1/sessions"))
        .header("Authorization", &person)
        .header("Content-Type", "application/json")
        .body(r#"{"agent":"codex","machine":"lab"}"#.to_string())
        .unwrap();
    let mut started = http.run(started).unwrap();
    let agent_token = json(&mut started)["token"].as_str().unwrap().to_string();
    let by_agent = http
        .post(&url("/feedback/1/handle"))
        .header("Authorization", format!("Bearer {agent_token}"))
        .header("Origin", &server.base)
        .send_form([("note", "")])
        .unwrap();
    assert_eq!(by_agent.status().as_u16(), 403);

    let handled = http
        .post(&url("/feedback/1/handle"))
        .header("Cookie", &ana_cookie)
        .header("Origin", &server.base)
        .send_form([("note", "statuses landed")])
        .unwrap();
    assert_eq!(handled.status().as_u16(), 303);
    assert_eq!(handled.headers().get("location").unwrap(), "/feedback#f1");
    let after = page(&ana_cookie, "/feedback");
    assert!(after.contains("2 reports are open."), "{after}");
    assert!(!after.contains("#1 No way"), "{after}");
    let closed = page(&ana_cookie, "/feedback?state=handled");
    assert!(
        closed.contains("handled by Ana: statuses landed"),
        "{closed}"
    );
    assert!(
        closed.contains(r#"action="/feedback/1/reopen""#),
        "{closed}"
    );
    // Marking it again shows the page with why.
    let mut twice = http
        .post(&url("/feedback/1/handle"))
        .header("Cookie", &ana_cookie)
        .header("Origin", &server.base)
        .send_form([("note", "")])
        .unwrap();
    assert_eq!(twice.status().as_u16(), 409);
    assert!(
        twice
            .body_mut()
            .read_to_string()
            .unwrap()
            .contains("already handled")
    );
}

#[test]
fn a_sandboxed_agent_reaches_the_server_with_an_agent_token_and_no_client_files() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let person = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    let run = |args: &[&str], envs: &[(&str, &str)], input: &str| {
        use std::io::Write;
        let mut cmd = sb.command(env!("CARGO_BIN_EXE_ag"), "laptop", &sb.root, args);
        for (k, v) in envs {
            cmd.env(k, v);
        }
        let mut child = cmd
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let stderr = |out: &std::process::Output| String::from_utf8_lossy(&out.stderr).to_string();

    // The person, in their own terminal, sets up the machine and hands the
    // agent a token of its own.
    text(&run(
        &["remote", "set", &server.base, "--machine", "laptop"],
        &[],
        "",
    ));
    text(&run(&["remote", "login"], &[], &format!("{person}\n")));
    let given = run(
        &[
            "remote",
            "agent-token",
            "agy",
            "--project",
            "demo",
            "--for",
            "2d",
        ],
        &[],
        "",
    );
    let token = text(&given).trim().to_string();
    assert!(token.starts_with("aga_"), "{token}");
    assert_eq!(text(&given).lines().count(), 1, "the token prints alone");
    assert!(
        stderr(&given).contains("for agy on laptop"),
        "{}",
        stderr(&given)
    );
    assert!(
        !run(&["remote", "agent-token", "agy", "--for", "8d"], &[], "")
            .status
            .success(),
        "a token lives at most 7 days"
    );

    // The agent's sandbox keeps it out of ~/.ag: AG_CLIENT_HOME stands in
    // for that folder, here a file, so nothing under it can be read or
    // written.
    let blocked = sb.root.join("blocked");
    std::fs::write(&blocked, "").unwrap();
    let blocked = blocked.to_str().unwrap();
    let sandboxed = [
        ("AG_CLIENT_HOME", blocked),
        ("AG_SERVER_URL", server.base.as_str()),
        ("AG_TOKEN", token.as_str()),
        ("AG_MACHINE", "laptop"),
        ("ANTIGRAVITY_CONVERSATION_ID", "a-1"),
    ];
    let status = text(&run(&["remote", "status"], &sandboxed, ""));
    assert!(status.contains("machine: laptop"), "{status}");
    assert!(
        status.contains("this shell writes as: agy, started by Ana, on laptop"),
        "{status}"
    );
    let put = text(&run(
        &["docs", "put", "plan", "-", "--project", "demo"],
        &sandboxed,
        "# Plan\n",
    ));
    assert!(put.starts_with("created plan"), "{put}");
    let log = text(&run(&["docs", "get", "plan", "--project", "demo"], &[], ""));
    assert_eq!(log, "# Plan\n");

    // It reads and closes review rounds too, with no file to keep which
    // round it read: a folder in place of the file refuses in its own way.
    let events = data_dir.join("projects/demo/docs/plan/comments");
    std::fs::create_dir_all(&events).unwrap();
    let send = |n: u32| {
        let id = format!("s-20261204T09010000{n}-a");
        let round = format!(
            r#"{{"kind":"round","id":"{id}","at":"20261204T090100.00{n}Z","author":"sam","comments":[],"blob":"0123","verdict":"feedback","note":"Round {n}."}}"#
        );
        std::fs::write(events.join(format!("{id}.json")), round).unwrap();
        id
    };
    let is_open = |id: &str| {
        let loaded = ag_core::comments::load(&events).unwrap();
        loaded.rounds.iter().any(|r| r.id == id && !r.answered)
    };
    let shut = sb.root.join("shut");
    std::fs::create_dir(&shut).unwrap();
    let mode = |mode: u32| {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(mode)).unwrap();
    };
    mode(0o000);
    let mut sent = 0;
    for home in [blocked, shut.to_str().unwrap()] {
        // Root reads and writes any folder.
        if home != blocked && is_root() {
            continue;
        }
        let mut envs = sandboxed;
        envs[0].1 = home;
        let (first, second, third) = (send(sent + 1), send(sent + 2), send(sent + 3));
        sent += 3;
        let look = ["review", "plan", "--project", "demo", "--timeout", "0"];
        let read = text(&run(&look, &envs, ""));
        let close = format!("`ag review --project demo plan --done {first}`");
        assert!(read.contains(&close), "{read}");
        // Another agent closes that round. A bare `--done` knows no round
        // here, so it refuses and never closes the next one unread. It asks
        // no server: one that is away changes nothing.
        let bare = ["review", "plan", "--project", "demo", "--done"];
        text(&run(&[&bare[..], &[first.as_str()]].concat(), &[], ""));
        for url in [server.base.as_str(), "http://127.0.0.1:1"] {
            envs[1].1 = url;
            let refused = run(&bare, &envs, "");
            let said = stderr(&refused);
            assert_eq!(refused.status.code(), Some(1), "{said}");
            assert!(said.contains("`ag review --project demo plan`"), "{said}");
            assert!(!said.contains(&second), "{said}");
        }
        envs[1].1 = &server.base;
        assert!(!is_open(&first) && is_open(&second) && is_open(&third));
        let review = |more: &[&str]| {
            let args = [&["review", "plan", "--project", "demo"], more].concat();
            text(&run(&args, &envs, ""))
        };
        // The id closes that round alone, also when an older one is open.
        let said = review(&["--done", &third]);
        assert_eq!(said.trim(), format!("answered round {third}"));
        assert!(is_open(&second) && !is_open(&third));
        review(&["--done", &second]);
        assert!(!is_open(&second));
    }
    mode(0o755);

    // An agent's token starts no other agent's session.
    let again = run(&["remote", "agent-token", "codex"], &sandboxed, "");
    assert!(!again.status.success());
    assert!(
        stderr(&again).contains("cannot start another"),
        "{}",
        stderr(&again)
    );

    // Without the variables, a client folder the system refuses says how a
    // sandboxed agent gets in. Root reads any file, so this part needs a
    // plain user.
    if !is_root() {
        use std::os::unix::fs::PermissionsExt;
        let home = sb.root.join("home/ag-laptop");
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o000)).unwrap();
        let refused = run(&["docs", "list", "--project", "demo"], &[], "");
        std::fs::set_permissions(&home, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!refused.status.success());
        let said = stderr(&refused);
        assert!(
            said.contains("AG_SERVER_URL") && said.contains("ag remote agent-token"),
            "{said}"
        );
    }
}

// Feedback #5: an agent that closes a round must not send the half-written
// files of other sessions. With a server, `ag review --done` writes only the
// round there, and the machine's own store keeps every other change as it is.
#[test]
fn review_done_with_a_server_writes_only_the_round_and_syncs_no_store() {
    let sb = Sandbox::new();
    let data_dir = sb.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let ag = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        sb.az("host", &sb.root, &all)
    };
    text(&ag(&["init"]));
    let added = text(&ag(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/demo/docs")).unwrap();
    let server = start(&sb, data);

    // The machine also has a git store, with another session's unsent work
    // in the same project.
    let store = OldStore::new(&sb, "dev").root.clone();
    let other = store.join("projects/demo/docs/other/index.md");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    std::fs::write(&other, "# Other\n\nHalf written.\n").unwrap();
    let remote_log = || {
        sb.git(
            &sb.root.join("store.git"),
            &["log", "--all", "--format=%H %s"],
        )
    };
    let remote_before = remote_log();

    let run = |args: &[&str], input: &str| {
        use std::io::Write;
        let mut child = sb
            .command(env!("CARGO_BIN_EXE_ag"), "dev", &sb.root, args)
            .env("CLAUDE_CODE_SESSION_ID", "c-1")
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    text(&run(
        &["remote", "set", &server.base, "--machine", "dev"],
        "",
    ));
    text(&run(&["remote", "login"], &format!("{token}\n")));
    text(&run(
        &[
            "docs",
            "put",
            "plan",
            "-",
            "--project",
            "demo",
            "--base",
            "new",
        ],
        "# Plan\n\nShip it Friday.\n",
    ));
    text(&run(
        &[
            "comments",
            "plan",
            "--project",
            "demo",
            "add",
            "Which Friday?",
            "--quote",
            "Friday",
        ],
        "",
    ));

    let http = client();
    let login = http
        .get(&format!(
            "{}/p/demo/docs/plan?ag_token={token}",
            server.base
        ))
        .call()
        .unwrap();
    let cookie = login.headers().get("set-cookie").unwrap().to_str().unwrap();
    let cookie = cookie.split(';').next().unwrap().to_string();
    let sent = http
        .post(&format!("{}/p/demo/docs/plan/send", server.base))
        .header("Cookie", &cookie)
        .header("Origin", &server.base)
        .send_form([("verdict", "feedback")])
        .unwrap();
    assert_eq!(sent.status().as_u16(), 303);

    text(&run(
        &["review", "plan", "--project", "demo", "--timeout", "0"],
        "",
    ));
    let done = text(&run(&["review", "plan", "--project", "demo", "--done"], ""));
    assert_eq!(done.lines().count(), 1, "{done}");
    assert!(done.starts_with("answered round "), "{done}");

    // The server recorded the round alone.
    let log = sb.git(&data_dir, &["log", "-1", "--format=%s", "--name-only"]);
    assert!(
        log.starts_with("review.done projects/demo/docs/plan/comments"),
        "{log}"
    );
    assert!(!log.contains("other"), "{log}");
    // The store did not sync: the other session's file is still unsent, and
    // the store remote got nothing.
    let status = sb.git(&store, &["status", "--porcelain", "--untracked-files=all"]);
    assert!(
        status.contains("projects/demo/docs/other/index.md"),
        "{status}"
    );
    assert_eq!(remote_log(), remote_before);
}
