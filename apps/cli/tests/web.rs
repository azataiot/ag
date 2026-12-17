mod common;

use common::*;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Stdio};

// A web view under test: an ag server's, where each request carries Ana's
// token, or the store's own `ag serve`, kept for what only a store has.
struct Server {
    base: String,
    bearer: Option<String>,
    running: Running,
}

enum Running {
    Store(Child),
    Test(TestServer),
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Running::Store(child) = &mut self.running {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

// The store's own web view of a machine.
fn serve(s: &Sandbox, machine: &str) -> Server {
    serve_with(s, machine, &[])
}

fn serve_with(s: &Sandbox, machine: &str, extra: &[&str]) -> Server {
    let args = [&["serve", "--listen", "127.0.0.1:0"], extra].concat();
    let mut child = s
        .command(env!("CARGO_BIN_EXE_ag"), machine, &s.root, &args)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line
        .trim()
        .strip_prefix("listening on ")
        .unwrap()
        .to_string();
    Server {
        base: format!("http://{addr}"),
        bearer: None,
        running: Running::Store(child),
    }
}

// The web view of an ag server whose data folder the test filled by hand.
fn on_server(s: &Sandbox, data: &ServerData) -> Server {
    on_server_with(s, data, &[])
}

// The same, with more `ag server start` flags, such as --pages-host.
fn on_server_with(s: &Sandbox, data: &ServerData, flags: &[&str]) -> Server {
    let server = data.start_with(s, flags);
    Server {
        base: server.base.clone(),
        bearer: Some(server.bearer()),
        running: Running::Test(server),
    }
}

// The web view of an ag server, and a machine that uses the server as Ana.
fn on_server_for(s: &Sandbox, data: &ServerData, machine: &str) -> Server {
    let server = on_server(s, data);
    s.connect(server.test(), machine);
    server
}

impl Server {
    // The test server behind the web view.
    fn test(&self) -> &TestServer {
        match &self.running {
            Running::Test(server) => server,
            Running::Store(_) => panic!("a store's web view has no test server"),
        }
    }
}

// On an ag server a refusal for a missing token would make a test of what
// a page leaves out pass for the wrong reason, so none may come.
fn signed_in(server: &Server, status: u16) -> u16 {
    assert!(
        server.bearer.is_none() || status != 401,
        "the server refused Ana's token"
    );
    status
}

fn with_bearer<B>(server: &Server, request: ureq::RequestBuilder<B>) -> ureq::RequestBuilder<B> {
    match &server.bearer {
        Some(bearer) => request.header("Authorization", bearer),
        None => request,
    }
}

fn get(server: &Server, path: &str) -> (u16, String) {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let mut resp = with_bearer(server, agent.get(&format!("{}{path}", server.base)))
        .call()
        .unwrap();
    let status = signed_in(server, resp.status().as_u16());
    (status, resp.body_mut().read_to_string().unwrap_or_default())
}

fn post(server: &Server, path: &str, form: &[(&str, &str)]) -> u16 {
    post_from(server, &server.base.clone(), path, form)
}

fn post_from(server: &Server, origin: &str, path: &str, form: &[(&str, &str)]) -> u16 {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let status = with_bearer(server, agent.post(&format!("{}{path}", server.base)))
        .header("Origin", origin)
        .send_form(form.iter().copied())
        .unwrap()
        .status()
        .as_u16();
    signed_in(server, status)
}

fn comment_files(home: &Path, doc: &str) -> String {
    let dir = home.join(format!("projects/myapp/docs/{doc}/comments"));
    let mut all = String::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        all.push_str(&std::fs::read_to_string(entry.path()).unwrap());
    }
    all
}

fn doc(home: &Path, project: &str, name: &str, kind: &str, status: &str, body: &str) {
    write(
        &home.join(format!("projects/{project}/docs/{name}/index.md")),
        &format!("---\ntitle: {name} title\ntype: {kind}\nstatus: {status}\n---\n\n{body}\n"),
    );
}

#[test]
fn projects_and_docs_are_listed_and_filtered() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "# Plan X");
    doc(&home, "myapp", "notes-y", "research", "done", "# Notes Y");
    write(
        &home.join("projects/myapp/docs/with-assets/index.md"),
        "---\ntitle: Folder doc\ntype: plan\nstatus: draft\n---\n# F\n",
    );
    let server = on_server(&s, &data);
    let (code, index) = get(&server, "/");
    assert_eq!(code, 200);
    assert!(index.contains("/p/myapp"));
    let (_, active) = get(&server, "/p/myapp");
    assert!(
        active.contains("plan-x title")
            && active.contains("Folder doc")
            && !active.contains("notes-y title"),
        "{active}"
    );
    let (_, all) = get(&server, "/p/myapp?status=any");
    assert!(
        all.contains("plan-x title") && all.contains("notes-y title") && all.contains("Folder doc")
    );
    let (_, plans) = get(&server, "/p/myapp?type=plan");
    assert!(
        plans.contains("plan-x title")
            && plans.contains("Folder doc")
            && !plans.contains("notes-y title")
    );
    let (_, done) = get(&server, "/p/myapp?status=done");
    assert!(done.contains("notes-y title") && !done.contains("plan-x title"));
}

#[test]
fn the_project_page_hides_archived_docs_and_filters_and_labels_by_disposition() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let doc = |name: &str, front: &str| {
        write(
            &home.join(format!("projects/myapp/docs/{name}/index.md")),
            &format!("---\ntitle: {name} title\ntype: plan\n{front}---\n\nzebra\n"),
        );
    };
    doc("alpha", "status: draft\n");
    doc("gamma", "disposition: archive\n");
    doc("delta", "disposition: partial\n");
    doc("epsilon", "status: draft\ndisposition: superseded\n");
    doc("zeta", "status: Done\n");
    let server = on_server(&s, &data);

    let (_, active) = get(&server, "/p/myapp");
    assert!(
        active.contains("alpha title")
            && active.contains("delta title")
            && !active.contains("gamma title")
            && !active.contains("epsilon title"),
        "{active}"
    );
    assert!(
        active.contains("<span class=\"badge disposition\">partial</span>"),
        "{active}"
    );
    for value in ["archive", "partial", "superseded"] {
        assert!(
            active.contains(&format!("href=\"?disposition={value}\"")),
            "{value}: {active}"
        );
    }
    let (_, archived) = get(&server, "/p/myapp?disposition=archive");
    assert!(
        archived.contains("gamma title") && !archived.contains("alpha title"),
        "{archived}"
    );
    let (_, all) = get(&server, "/p/myapp?status=any");
    assert!(all.contains("gamma title") && all.contains("epsilon title"));
    let (_, upper) = get(&server, "/p/myapp?type=PLAN&disposition=ARCHIVE");
    assert!(
        upper.contains("gamma title") && !upper.contains("alpha title"),
        "{upper}"
    );
    assert!(!active.contains("zeta title"), "{active}");
    let (_, found) = get(&server, "/search?q=zebra");
    assert!(
        found.contains("gamma title") && found.contains("epsilon title"),
        "{found}"
    );
}

#[test]
fn a_doc_renders_headings_tables_and_mermaid() {
    let s = Sandbox::new();
    let data = s.server_data();
    let body = "# Heading\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```mermaid\nflowchart LR\n  A --> B\n```\n";
    doc(&data.data, "myapp", "plan-x", "plan", "draft", body);
    let server = on_server(&s, &data);
    let (code, html) = get(&server, "/p/myapp/docs/plan-x");
    assert_eq!(code, 200);
    assert!(
        html.contains("<h1 id=\"heading\" dir=\"auto\">Heading</h1>"),
        "{html}"
    );
    assert!(html.contains("<table>"));
    assert!(html.contains("language-mermaid"));
    // Mermaid is not in the page: the doc names it, and the page loads it
    // only when a diagram comes near the screen.
    assert!(
        html.contains("data-mermaid=\"/assets/mermaid-11.17.2.min.js\""),
        "{html}"
    );
    assert!(!html.contains("<script src=\"/assets/mermaid"), "{html}");
    assert!(!html.contains("cdn.jsdelivr.net"), "{html}");
    let (js_code, js_headers, js_body) = fetch(&server, "/assets/mermaid-11.17.2.min.js");
    assert_eq!(js_code, 200);
    assert!(
        header(&js_headers, "content-type")
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(js_body.contains("mermaid"), "expected mermaid bundle");
    assert!(
        !html.contains("title: plan-x title"),
        "frontmatter leaked into the body"
    );
    // Diagrams and images open in a zoom dialog once Mermaid has drawn them.
    assert!(html.contains("<dialog id=\"a3t_zoom\""), "{html}");
    for button in ["fit", "one", "close"] {
        assert!(html.contains(&format!("data-zoom=\"{button}\"")), "{html}");
    }
    let doc_js_href = asset_href(&html, "/assets/doc-");
    let doc_modules = fetch_js_modules(&server, &doc_js_href);
    assert!(doc_modules.len() > 1, "expected split doc ES modules");
    assert!(
        doc_modules
            .iter()
            .any(|(_, body)| body.contains("mermaid.run(") && body.contains("whenNear(")),
        "{doc_modules:?}"
    );
    // A diagram that does not parse keeps its source, with the error under it.
    assert!(
        doc_modules
            .iter()
            .any(|(_, body)| body.contains("mermaid.parse(") && body.contains("mermaid-broken")),
        "{doc_modules:?}"
    );
}

#[test]
fn a_web_comment_reaches_another_machine_and_a_reply_shows_on_the_page() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X\n\nShip it soon.",
    );
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let server = serve(&s, "alpha");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("quote", "Ship it soon."), ("body", "Which week?")]
        ),
        303
    );
    assert!(comment_files(&s.a3t_home("alpha"), "plan-x").contains("Which week?"));

    let remote = s.root.join("store.git");
    let mut pushed = false;
    for _ in 0..50 {
        if git(&remote, &["ls-tree", "-r", "--name-only", "main"]).contains("plan-x/comments/") {
            pushed = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(pushed, "serve did not sync the comment");

    s.setup("beta");
    let repo = s.repo("work-beta", "[project]\nname = \"myapp\"\n");
    let listed = stdout(&s.az("beta", &repo, &["comments", "plan-x"]));
    assert!(
        listed.contains("Which week?") && listed.contains("[open]"),
        "{listed}"
    );
    let id = listed.split_whitespace().next().unwrap().to_string();
    assert_ok(&s.az(
        "beta",
        &repo,
        &[
            "comments", "plan-x", "reply", &id, "--status", "done", "Week 2.",
        ],
    ));
    assert_ok(&s.az("beta", &s.root, &["sync"]));
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(html.contains("Week 2.") && html.contains("done"), "{html}");
}

#[test]
fn paths_outside_the_store_are_refused() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "# ok");
    write(
        &home.join("vault/global/SECRET/1-a.value.age"),
        "ciphertext-marker\n",
    );
    std::fs::create_dir_all(home.join("projects/myapp/docs/leak")).unwrap();
    std::os::unix::fs::symlink(
        home.join("vault/global/SECRET/1-a.value.age"),
        home.join("projects/myapp/docs/leak/index.md"),
    )
    .unwrap();
    let server = on_server(&s, &data);
    for path in [
        "/p/..",
        "/p/%2E%2E/docs/vault",
        "/p/myapp/docs/..%2F..%2Fvault",
        "/p/vault",
        "/p/myapp/docs/leak",
    ] {
        let (code, body) = get(&server, path);
        assert!(code == 403 || code == 404, "{path} answered {code}");
        assert!(
            !body.contains("ciphertext-marker"),
            "{path} leaked the vault"
        );
    }
}

#[test]
fn a_comment_from_a_foreign_origin_is_refused() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "# X");
    let server = on_server(&s, &data);
    let code = post_from(
        &server,
        "https://evil.example",
        "/p/myapp/docs/plan-x",
        &[("body", "spam")],
    );
    assert_eq!(code, 403);
    assert!(
        !data
            .data
            .clone()
            .join("projects/myapp/docs/plan-x/comments")
            .exists()
    );
}

#[test]
fn a_web_comment_and_an_agent_reply_at_the_same_time_both_sync() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# X",
    );
    let alpha_repo = s.repo("work-alpha", "[project]\nname = \"myapp\"\n");
    let server = serve(&s, "alpha");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", "c-first-one-1"), ("body", "first")]
        ),
        303
    );
    std::thread::sleep(std::time::Duration::from_secs(2));
    s.setup("beta");
    let beta_repo = s.repo("work-beta", "[project]\nname = \"myapp\"\n");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", "c-second-one-2"), ("body", "second")]
        ),
        303
    );
    assert_ok(&s.az(
        "beta",
        &beta_repo,
        &[
            "comments",
            "plan-x",
            "reply",
            "c-first-one-1",
            "--status",
            "done",
            "ok",
        ],
    ));
    std::thread::sleep(std::time::Duration::from_secs(2));
    assert_ok(&s.az("beta", &s.root, &["sync"]));
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let listed = stdout(&s.az("alpha", &alpha_repo, &["comments", "plan-x"]));
    assert!(
        listed.contains("first") && listed.contains("second") && listed.contains("[done]"),
        "{listed}"
    );
}

#[test]
fn a_retried_submit_adds_one_comment() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "# X");
    let server = on_server(&s, &data);
    for _ in 0..2 {
        assert_eq!(
            post(
                &server,
                "/p/myapp/docs/plan-x",
                &[("id", "c-retry-test-1"), ("body", "once")]
            ),
            303
        );
    }
    let files = std::fs::read_dir(
        data.data
            .clone()
            .join("projects/myapp/docs/plan-x/comments"),
    )
    .unwrap()
    .count();
    assert_eq!(files, 1);
}

#[test]
fn symlinks_are_never_served() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let outside = s.root.join("outside");
    write(
        &outside.join("private/index.md"),
        "---\ntitle: Private draft\n---\nsecret words\n",
    );
    doc(&home, "myapp", "plan-x", "plan", "draft", "# X");
    std::fs::create_dir_all(home.join("projects/myapp/docs/notes")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("private/index.md"),
        home.join("projects/myapp/docs/notes/index.md"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        outside.join("private"),
        home.join("projects/myapp/docs/linked"),
    )
    .unwrap();
    std::fs::create_dir_all(outside.join("log")).unwrap();
    std::os::unix::fs::symlink(
        outside.join("log"),
        home.join("projects/myapp/docs/plan-x/comments"),
    )
    .unwrap();
    let server = on_server(&s, &data);
    let (_, list) = get(&server, "/p/myapp");
    assert!(!list.contains("Private draft"), "{list}");
    for name in ["notes", "linked"] {
        let (code, body) = get(&server, &format!("/p/myapp/docs/{name}"));
        assert!(code == 404 && !body.contains("secret words"), "{name}");
    }
    assert_ne!(post(&server, "/p/myapp/docs/plan-x", &[("body", "x")]), 303);
    assert_eq!(std::fs::read_dir(outside.join("log")).unwrap().count(), 0);
}

#[test]
fn raw_html_in_a_doc_is_shown_as_text() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(
        &data.data,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "Text <script>alert(1)</script> more",
    );
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!html.contains("<script>alert(1)</script>"), "{html}");
    assert!(html.contains("&lt;script&gt;"));
}

#[test]
fn a_failed_sync_after_a_comment_shows_a_banner() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# X",
    );
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    std::fs::rename(s.root.join("store.git"), s.root.join("store-gone.git")).unwrap();
    let server = serve(&s, "alpha");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("body", "while offline")]
        ),
        303
    );
    let mut shown = false;
    for _ in 0..50 {
        if get(&server, "/p/myapp/docs/plan-x")
            .1
            .contains("last sync failed")
        {
            shown = true;
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }
    assert!(shown);
    let (_, page) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!page.contains(&s.root.display().to_string()), "{page}");

    // The sync timer sends the comment later, so the banner goes.
    std::fs::rename(s.root.join("store-gone.git"), s.root.join("store.git")).unwrap();
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let (_, page) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!page.contains("last sync failed"), "{page}");
}

#[test]
fn a_symlinked_comments_folder_is_not_shown_when_reading() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "# X");
    let outside = s.root.join("outside-comments");
    write(
        &outside.join("c-outside-1.json"),
        "{\"kind\":\"comment\",\"id\":\"c-outside-1\",\"at\":\"20260101T000000.000Z\",\"author\":\"x\",\"quote\":\"\",\"body\":\"external words\"}",
    );
    std::os::unix::fs::symlink(&outside, home.join("projects/myapp/docs/plan-x/comments")).unwrap();
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!html.contains("external words"), "{html}");
}

#[test]
fn the_form_carries_its_id_and_a_reused_id_with_new_text_is_refused() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "# X");
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    let start = html.find("name=\"id\" value=\"").unwrap() + "name=\"id\" value=\"".len();
    let id = &html[start..start + html[start..].find('"').unwrap()];
    assert!(id.starts_with("c-"), "{id}");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", id), ("body", "first text")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", id), ("body", "first text")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", id), ("body", "edited text")]
        ),
        400
    );
    let all = comment_files(&data.data, "plan-x");
    assert!(all.contains("first text") && !all.contains("edited text"));
}

#[test]
fn script_links_in_a_doc_are_neutralized() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(
        &data.data,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "[bad](javascript:alert(1)) [data](data:text/html,x) [ok](https://example.org) [rel](other-doc)",
    );
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(
        !html.contains("javascript:") && !html.contains("data:text"),
        "{html}"
    );
    assert!(html.contains("href=\"https://example.org\"") && html.contains("href=\"other-doc\""));
}

#[test]
fn an_unknown_host_name_is_refused() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "# X");
    let server = on_server(&s, &data);
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent();
    let resp = agent
        .get(&format!("{}/", server.base))
        .header("Host", "rebound.example")
        .call()
        .unwrap();
    assert_eq!(resp.status().as_u16(), 421);
}

fn myapp_repo(s: &Sandbox, machine: &str) -> std::path::PathBuf {
    let repo = s.repo(&format!("work-{machine}"), "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az(machine, &repo, &["init"]));
    repo
}

fn fetch(server: &Server, path: &str) -> (u16, Vec<(String, String)>, String) {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let mut resp = with_bearer(server, agent.get(&format!("{}{path}", server.base)))
        .call()
        .unwrap();
    let headers = resp
        .headers()
        .iter()
        .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
        .collect();
    let status = signed_in(server, resp.status().as_u16());
    (
        status,
        headers,
        resp.body_mut().read_to_string().unwrap_or_default(),
    )
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

const TRICKY_CSV: &str =
    "name,note\n\"Smith, J\",\"said \"\"hi\"\"\"\nmulti,\"line one\nline two\"\n";

#[test]
fn sheets_keep_tab_order_and_return_the_exact_csv() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    write(&s.root.join("results.csv"), "run,loss\n1,0.5\n");
    write(&s.root.join("params.csv"), TRICKY_CSV);
    let results = s.root.join("results.csv").display().to_string();
    let params = s.root.join("params.csv").display().to_string();
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "results", &results],
    ));
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "params", &params],
    ));
    write(&s.root.join("results.csv"), "run,loss\n1,0.4\n");
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "results", &results],
    ));
    let updated = s.az(
        "alpha",
        &repo,
        &["sheets", "get", "runs", "--tab", "results"],
    );
    assert_eq!(
        String::from_utf8(updated.stdout).unwrap(),
        "run,loss\n1,0.4\n"
    );
    let list = stdout(&s.az("alpha", &repo, &["sheets", "list"]));
    assert_eq!(list, "runs: results, params");
    let out = s.az(
        "alpha",
        &repo,
        &["sheets", "get", "runs", "--tab", "params"],
    );
    assert_ok(&out);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), TRICKY_CSV);
    let missing = s.az("alpha", &repo, &["sheets", "get", "runs", "--tab", "nope"]);
    assert!(!missing.status.success());
    let bad = s.az(
        "alpha",
        &repo,
        &["sheets", "set", "../x", "--tab", "t", &results],
    );
    assert!(!bad.status.success());
}

#[test]
fn a_sheet_shows_every_cell_intact_and_cannot_be_written_on_the_web() {
    let s = Sandbox::new();
    let data = s.server_data();
    std::fs::create_dir_all(data.data.join("projects/myapp")).unwrap();
    let server = on_server_for(&s, &data, "alpha");
    let repo = myapp_repo(&s, "alpha");
    write(&s.root.join("a.csv"), TRICKY_CSV);
    write(&s.root.join("b.csv"), "x\n<script>alert(1)</script>\n");
    let a = s.root.join("a.csv").display().to_string();
    let b = s.root.join("b.csv").display().to_string();
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "first", &a],
    ));
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "second", &b],
    ));
    let (code, html) = get(&server, "/p/myapp/sheets/runs");
    assert_eq!(code, 200);
    assert!(html.contains("<td dir=\"auto\">Smith, J</td>"), "{html}");
    assert!(
        html.contains("<td dir=\"auto\">said &#34;hi&#34;</td>"),
        "{html}"
    );
    assert!(
        html.contains("<td dir=\"auto\">line one\nline two</td>"),
        "{html}"
    );
    assert!(html.contains("?tab=second"));
    let (_, second) = get(&server, "/p/myapp/sheets/runs?tab=second");
    assert!(second.contains("&#60;script&#62;alert(1)&#60;/script&#62;"));
    assert!(!second.contains("<script>alert(1)"));
    let (missing, _) = get(&server, "/p/myapp/sheets/runs?tab=nope");
    assert_eq!(missing, 404);
    let file = data.data.join("projects/myapp/sheets/runs/first.csv");
    let code = post(
        &server,
        "/p/myapp/sheets/runs",
        &[("tab", "first"), ("csv", "x")],
    );
    assert_eq!(code, 405);
    assert_eq!(std::fs::read_to_string(file).unwrap(), TRICKY_CSV);
}

#[test]
fn a_page_folder_serves_its_files_and_nothing_outside() {
    let s = Sandbox::new();
    let data = s.server_data();
    std::fs::create_dir_all(data.data.join("projects/myapp")).unwrap();
    let server = on_server_for(&s, &data, "alpha");
    let repo = myapp_repo(&s, "alpha");
    let src = s.root.join("chart");
    write(
        &src.join("index.html"),
        "<!doctype html><script src=\"js/app.js\"></script><p>chart</p>",
    );
    write(&src.join("js/app.js"), "document.title = 'ran';");
    let src_arg = src.display().to_string();
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "loss-chart", &src_arg]));
    let list = stdout(&s.az("alpha", &repo, &["pages", "list"]));
    assert!(list.starts_with("loss-chart"), "{list}");
    let home = data.data.clone();
    write(&home.join("projects/myapp/secret.txt"), "outside");
    std::os::unix::fs::symlink(
        home.join("projects/myapp/secret.txt"),
        home.join("projects/myapp/pages/loss-chart/link.txt"),
    )
    .unwrap();
    let (code, headers, _) = fetch(&server, "/p/myapp/pages/loss-chart");
    assert_eq!(code, 308);
    assert_eq!(
        header(&headers, "location"),
        Some("/p/myapp/pages/loss-chart/")
    );
    let (code, headers, body) = fetch(&server, "/p/myapp/pages/loss-chart/");
    assert_eq!(code, 200);
    assert!(
        header(&headers, "content-type")
            .unwrap()
            .starts_with("text/html")
    );
    assert_eq!(
        header(&headers, "content-security-policy"),
        Some("sandbox allow-scripts allow-forms allow-popups")
    );
    assert!(body.contains("<script src=\"js/app.js\"></script>"));
    let (code, headers, body) = fetch(&server, "/p/myapp/pages/loss-chart/js/app.js");
    assert_eq!(code, 200);
    assert!(
        header(&headers, "content-type")
            .unwrap()
            .starts_with("text/javascript")
    );
    assert!(body.contains("ran"));
    for path in [
        "/p/myapp/pages/loss-chart/../../secret.txt",
        "/p/myapp/pages/loss-chart/%2e%2e/%2e%2e/secret.txt",
        "/p/myapp/pages/loss-chart/link.txt",
        "/p/myapp/pages/loss-chart/js",
        "/p/myapp/pages/nope/",
        "/p/myapp/pages/a%0d%0aSet-Cookie:x=1",
    ] {
        let (code, _, body) = fetch(&server, path);
        assert_eq!(code, 404, "{path}");
        assert!(!body.contains("outside"), "{path}");
    }
}

#[test]
fn a_pages_host_isolates_pages_on_their_own_origin_without_sandbox() {
    let s = Sandbox::new();
    let data = s.server_data();
    std::fs::create_dir_all(data.data.join("projects/myapp")).unwrap();
    let server = on_server_with(
        &s,
        &data,
        &[
            "--allow-host",
            "a3t.example",
            "--pages-host",
            "pages.a3t.example",
        ],
    );
    s.connect(server.test(), "alpha");
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az("alpha", &repo, &["init"]));
    let src = s.root.join("app.html");
    write(&src, "<!doctype html><p>app</p>");
    let src_arg = src.display().to_string();
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "dash", &src_arg]));
    doc(&data.data, "myapp", "plan", "plan", "draft", "hi");
    let (code, project_html) = get(&server, "/p/myapp");
    assert_eq!(code, 200);
    assert!(
        project_html.contains("href=\"https://pages.a3t.example/p/myapp/pages/dash/\""),
        "{project_html}"
    );
    let (code, headers, _) = fetch(&server, "/p/myapp/pages/dash/");
    assert_eq!(code, 308);
    assert_eq!(
        header(&headers, "location"),
        Some("https://pages.a3t.example/p/myapp/pages/dash/")
    );

    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    // The server asks for Ana's credentials on the pages host too.
    let request = agent
        .get(&format!("{}/p/myapp/pages/dash/", server.base))
        .header("Host", "pages.a3t.example");
    let mut resp = with_bearer(&server, request).call().unwrap();
    assert_eq!(signed_in(&server, resp.status().as_u16()), 200);
    assert!(resp.headers().get("content-security-policy").is_none());
    assert!(
        resp.body_mut()
            .read_to_string()
            .unwrap()
            .contains("<p>app</p>")
    );

    for blocked in ["/", "/search", "/p/myapp", "/p/myapp/docs/plan"] {
        let request = agent
            .get(&format!("{}{blocked}", server.base))
            .header("Host", "pages.a3t.example");
        let resp = with_bearer(&server, request).call().unwrap();
        assert_eq!(signed_in(&server, resp.status().as_u16()), 404, "{blocked}");
    }
}

#[test]
fn a_malformed_sheet_returns_500_while_a_missing_sheet_returns_404() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/sheets/broken/sheet.toml"),
        "title = [not valid\n",
    );
    let server = on_server(&s, &data);
    let (missing, _) = get(&server, "/p/myapp/sheets/missing");
    assert_eq!(missing, 404);
    let (broken, _) = get(&server, "/p/myapp/sheets/broken");
    assert_eq!(broken, 500);
}

#[test]
fn a_single_html_file_becomes_a_page_and_a_replace_drops_old_files() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    let src = s.root.join("dir");
    write(&src.join("index.html"), "<p>v1</p>");
    write(&src.join("old.css"), "p{}");
    let one = s.root.join("one.html");
    write(&one, "<p>v2</p>");
    let src_arg = src.display().to_string();
    let one_arg = one.display().to_string();
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "p1", &src_arg]));
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "p1", &one_arg]));
    let page = s.a3t_home("alpha").join("projects/myapp/pages/p1");
    assert_eq!(
        std::fs::read_to_string(page.join("index.html")).unwrap(),
        "<p>v2</p>"
    );
    assert!(!page.join("old.css").exists());
    let no_index = s.root.join("empty");
    std::fs::create_dir_all(&no_index).unwrap();
    let out = s.az(
        "alpha",
        &repo,
        &["pages", "add", "p2", &no_index.display().to_string()],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("index.html"));
}

#[test]
fn a_missing_page_source_is_named_in_the_error() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    let gone = s.root.join("gone.html");
    let gone_arg = gone.display().to_string();
    let out = s.az("alpha", &repo, &["pages", "add", "p1", &gone_arg]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains(&gone_arg), "{}", stderr(&out));
}

#[test]
fn a_missing_sheet_tab_file_is_named_in_the_error() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    let gone = s.root.join("gone.csv");
    let gone_arg = gone.display().to_string();
    let out = s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "results", &gone_arg],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains(&gone_arg), "{}", stderr(&out));
}

#[test]
fn the_project_page_lists_docs_sheets_and_pages() {
    let s = Sandbox::new();
    let data = s.server_data();
    std::fs::create_dir_all(data.data.join("projects/myapp")).unwrap();
    let server = on_server_for(&s, &data, "alpha");
    let repo = myapp_repo(&s, "alpha");
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "# X");
    write(&s.root.join("a.csv"), "a\n1\n");
    write(&s.root.join("p.html"), "<p>p</p>");
    let a = s.root.join("a.csv").display().to_string();
    let p = s.root.join("p.html").display().to_string();
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "results", &a],
    ));
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "loss-chart", &p]));
    let (_, html) = get(&server, "/p/myapp");
    assert!(
        html.contains("<h2>Docs</h2>")
            && html.contains("<h2>Sheets</h2>")
            && html.contains("<h2>Pages</h2>")
    );
    assert!(html.contains("/p/myapp/sheets/runs") && html.contains("/p/myapp/pages/loss-chart/"));
}

#[test]
fn two_machines_add_different_sheets_and_pages_without_conflict() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let alpha = myapp_repo(&s, "alpha");
    let beta = myapp_repo(&s, "beta");
    write(&s.root.join("a.csv"), "a\n1\n");
    write(&s.root.join("p.html"), "<p>p</p>");
    let a = s.root.join("a.csv").display().to_string();
    let p = s.root.join("p.html").display().to_string();
    assert_ok(&s.az(
        "alpha",
        &alpha,
        &["sheets", "set", "from-alpha", "--tab", "t", &a],
    ));
    assert_ok(&s.az("alpha", &alpha, &["pages", "add", "page-alpha", &p]));
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    assert_ok(&s.az(
        "beta",
        &beta,
        &["sheets", "set", "from-beta", "--tab", "t", &a],
    ));
    assert_ok(&s.az("beta", &beta, &["pages", "add", "page-beta", &p]));
    assert_ok(&s.az("beta", &s.root, &["sync"]));
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let sheets = stdout(&s.az("alpha", &alpha, &["sheets", "list"]));
    assert!(
        sheets.contains("from-alpha") && sheets.contains("from-beta"),
        "{sheets}"
    );
    let pages = stdout(&s.az("alpha", &alpha, &["pages", "list"]));
    assert!(
        pages.contains("page-alpha") && pages.contains("page-beta"),
        "{pages}"
    );
}

#[test]
fn sheet_and_page_writes_refuse_links_case_twins_and_unservable_names() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    let home = s.a3t_home("alpha");
    write(&s.root.join("a.csv"), "a\n1\n");
    let a = s.root.join("a.csv").display().to_string();
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "other", "--tab", "t", &a],
    ));
    let other = home.join("projects/myapp/sheets/other/sheet.toml");
    let before = std::fs::read_to_string(&other).unwrap();
    std::fs::create_dir_all(home.join("projects/myapp/sheets/runs")).unwrap();
    std::os::unix::fs::symlink(&other, home.join("projects/myapp/sheets/runs/sheet.toml")).unwrap();
    let linked = s.az("alpha", &repo, &["sheets", "set", "runs", "--tab", "x", &a]);
    assert!(!linked.status.success());
    assert_eq!(std::fs::read_to_string(&other).unwrap(), before);

    assert_ok(&s.az(
        "alpha",
        &repo,
        &["sheets", "set", "cased", "--tab", "Run", &a],
    ));
    let twin = s.az(
        "alpha",
        &repo,
        &["sheets", "set", "cased", "--tab", "run", &a],
    );
    assert!(!twin.status.success());
    assert!(stderr(&twin).contains("Run"), "{}", stderr(&twin));
    let sheet_twin = s.az(
        "alpha",
        &repo,
        &["sheets", "set", "Cased", "--tab", "Run", &a],
    );
    assert!(!sheet_twin.status.success());

    let page = s.root.join("page.html");
    write(&page, "<p>p</p>");
    let page_arg = page.display().to_string();
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "Chart", &page_arg]));
    let twin = s.az("alpha", &repo, &["pages", "add", "chart", &page_arg]);
    assert!(!twin.status.success());
    assert!(home.join("projects/myapp/pages/Chart/index.html").is_file());

    let spaced = s.root.join("spaced");
    write(&spaced.join("index.html"), "<p>s</p>");
    write(&spaced.join("plot 1.js"), "1");
    let out = s.az(
        "alpha",
        &repo,
        &["pages", "add", "Chart", &spaced.display().to_string()],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("plot 1.js"), "{}", stderr(&out));
    assert!(home.join("projects/myapp/pages/Chart/index.html").is_file());

    let twins = s.root.join("twins");
    write(&twins.join("index.html"), "<p>t</p>");
    write(&twins.join("Plot.js"), "1");
    write(&twins.join("plot.js"), "2");
    if std::fs::read_dir(&twins).unwrap().count() == 3 {
        let out = s.az(
            "alpha",
            &repo,
            &["pages", "add", "twins", &twins.display().to_string()],
        );
        assert!(!out.status.success());
    }

    let inside = home.join("projects/myapp/pages/Chart");
    let out = s.az(
        "alpha",
        &repo,
        &["pages", "add", "Chart", &inside.display().to_string()],
    );
    assert!(!out.status.success());
    assert_eq!(
        std::fs::read_to_string(inside.join("index.html")).unwrap(),
        "<p>p</p>"
    );
}

#[test]
fn a_failed_tab_update_keeps_the_old_csv() {
    use std::os::unix::fs::PermissionsExt;
    let uid = std::process::Command::new("id").arg("-u").output().unwrap();
    if String::from_utf8_lossy(&uid.stdout).trim() == "0" {
        // root writes into a read-only folder, so the failure cannot be staged
        return;
    }
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    let dir = s.a3t_home("alpha").join("projects/myapp/sheets/runs");
    write(&s.root.join("a.csv"), "old\n");
    let a = s.root.join("a.csv").display().to_string();
    assert_ok(&s.az("alpha", &repo, &["sheets", "set", "runs", "--tab", "t", &a]));
    std::fs::set_permissions(
        dir.join("sheet.toml"),
        std::fs::Permissions::from_mode(0o444),
    )
    .unwrap();
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o555)).unwrap();
    write(&s.root.join("a.csv"), "new\n");
    let out = s.az("alpha", &repo, &["sheets", "set", "runs", "--tab", "t", &a]);
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(dir.join("t.csv")).unwrap(), "old\n");
}

#[test]
fn sheet_cells_keep_their_line_breaks_on_screen() {
    let s = Sandbox::new();
    let data = s.server_data();
    std::fs::create_dir_all(data.data.join("projects/myapp")).unwrap();
    let server = on_server_for(&s, &data, "alpha");
    let repo = myapp_repo(&s, "alpha");
    write(&s.root.join("a.csv"), TRICKY_CSV);
    let a = s.root.join("a.csv").display().to_string();
    assert_ok(&s.az("alpha", &repo, &["sheets", "set", "runs", "--tab", "t", &a]));
    let (_, html) = get(&server, "/p/myapp/sheets/runs");
    let style_href = asset_href(&html, "/assets/style-");
    let (code, css) = get(&server, &style_href);
    assert_eq!(code, 200);
    assert!(css.contains("white-space: pre-wrap"), "{css}");
}

fn user_doc(home: &Path, name: &str, projects: &str, body: &str) {
    write(
        &home.join(format!("user/docs/{name}/index.md")),
        &format!(
            "---\ntitle: {name} title\ntype: handoff\nstatus: active\nprojects: {projects}\n---\n\n{body}\n"
        ),
    );
}

#[test]
fn a_user_doc_syncs_and_takes_comments_on_the_web_and_the_cli() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let path = stdout(&s.az("alpha", &s.root, &["path", "--user"]));
    assert_eq!(path.trim(), home.join("user").display().to_string());
    user_doc(&home, "handoff", "[myapp, other]", "Across repos.");
    doc(&home, "myapp", "handoff", "plan", "draft", "Project only.");
    assert_ok(&s.az("alpha", &s.root, &["sync"]));

    s.setup("beta");
    assert!(
        s.a3t_home("beta")
            .join("user/docs/handoff/index.md")
            .is_file()
    );

    let server = serve(&s, "alpha");
    let (code, html) = get(&server, "/u/docs/handoff");
    assert_eq!(code, 200);
    assert!(
        html.contains("Across repos.") && !html.contains("Project only."),
        "{html}"
    );
    assert_eq!(
        post(
            &server,
            "/u/docs/handoff",
            &[("quote", "Across"), ("body", "Who takes it?")]
        ),
        303
    );
    let listed = stdout(&s.az("alpha", &s.root, &["comments", "handoff", "--user"]));
    assert!(listed.contains("Who takes it?"), "{listed}");
    let id = listed.split_whitespace().next().unwrap().to_string();
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &[
            "comments", "handoff", "--user", "reply", &id, "--status", "done", "Me.",
        ],
    ));
    let (_, html) = get(&server, "/u/docs/handoff");
    assert!(html.contains("Me."), "{html}");
    let repo = myapp_repo(&s, "alpha");
    let project = stdout(&s.az("alpha", &repo, &["comments", "handoff"]));
    assert!(!project.contains("Who takes it?"), "{project}");
}

#[test]
fn the_index_lists_user_docs_and_each_named_project_links_them() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "p1", "plan", "draft", "x");
    doc(&home, "gamma", "p2", "plan", "draft", "x");
    user_doc(&home, "handoff", "[myapp, ghost]", "Across repos.");
    user_doc(&home, "solo", "gamma", "One project.");
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    assert!(
        index.contains("Your docs")
            && index.contains("/u/docs/handoff")
            && index.contains("/u/docs/solo"),
        "{index}"
    );
    let (_, myapp) = get(&server, "/p/myapp");
    assert!(
        myapp.contains("badge linked") && myapp.contains("/u/docs/handoff"),
        "{myapp}"
    );
    assert!(!myapp.contains("/u/docs/solo"), "{myapp}");
    let (_, gamma) = get(&server, "/p/gamma");
    assert!(
        gamma.contains("/u/docs/solo") && !gamma.contains("/u/docs/handoff"),
        "{gamma}"
    );
    let (_, html) = get(&server, "/u/docs/handoff");
    assert!(html.contains("href=\"/p/myapp\""), "{html}");
    assert!(
        html.contains("ghost") && !html.contains("href=\"/p/ghost\""),
        "{html}"
    );
}

#[test]
fn a_symlinked_user_folder_is_never_read() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let outside = s.root.join("outside");
    write(
        &outside.join("docs/secret/index.md"),
        "---\ntitle: s\n---\n\nOutside.\n",
    );
    std::os::unix::fs::symlink(&outside, home.join("user")).unwrap();
    let server = serve(&s, "alpha");
    let (code, html) = get(&server, "/u/docs/secret");
    assert_eq!(code, 404);
    assert!(!html.contains("Outside."));
    let out = s.az("alpha", &s.root, &["comments", "secret", "--user"]);
    assert!(!out.status.success());
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains("user docs:") && doctor.contains("symlink"),
        "{doctor}"
    );

    std::fs::remove_file(home.join("user")).unwrap();
    std::os::unix::fs::symlink(s.root.join("gone"), home.join("user")).unwrap();
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains("user docs:") && doctor.contains("symlink"),
        "dangling: {doctor}"
    );

    std::fs::remove_file(home.join("user")).unwrap();
    std::fs::create_dir_all(home.join("user")).unwrap();
    std::os::unix::fs::symlink(outside.join("docs"), home.join("user/docs")).unwrap();
    let (code, _) = get(&server, "/u/docs/secret");
    assert_eq!(code, 404);
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains("user docs:") && doctor.contains("symlink"),
        "{doctor}"
    );
}

#[test]
fn a_comment_after_the_projects_list_is_not_a_project_name() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "gamma", "p2", "plan", "draft", "x");
    user_doc(
        &home,
        "handoff",
        "[myapp, gamma] # spans two repos",
        "Across.",
    );
    let server = on_server(&s, &data);
    let (_, gamma) = get(&server, "/p/gamma");
    assert!(gamma.contains("/u/docs/handoff"), "{gamma}");
}

#[test]
fn doctor_names_a_user_docs_path_that_is_a_file() {
    let s = Sandbox::new();
    s.setup("alpha");
    write(&s.a3t_home("alpha").join("user/docs"), "not a folder\n");
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains("user docs:") && doctor.contains("not a folder"),
        "{doctor}"
    );
}

#[test]
fn a_resent_comment_never_reads_through_a_symlink() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "linked", "plan", "draft", "x");
    doc(&home, "myapp", "real", "plan", "draft", "x");
    let event = "{\"kind\":\"comment\",\"id\":\"c-outside01\",\"at\":\"t\",\"author\":\"x\",\"quote\":\"\",\"body\":\"Same text\"}\n";
    let outside = s.root.join("outside");
    write(&outside.join("c-outside01.json"), event);
    std::os::unix::fs::symlink(&outside, home.join("projects/myapp/docs/linked/comments")).unwrap();
    let real = home.join("projects/myapp/docs/real/comments");
    std::fs::create_dir_all(&real).unwrap();
    std::os::unix::fs::symlink(
        outside.join("c-outside01.json"),
        real.join("c-outside01.json"),
    )
    .unwrap();
    let server = on_server(&s, &data);
    for name in ["linked", "real"] {
        let code = post(
            &server,
            &format!("/p/myapp/docs/{name}"),
            &[("id", "c-outside01"), ("body", "Same text")],
        );
        assert_ne!(
            code, 303,
            "{name}: a resent form matched a file outside the store"
        );
    }
}

#[test]
fn a_standalone_index_doc_keeps_its_comments_beside_it() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "index", "note", "draft", "Top.");
    doc(&home, "myapp", "guide", "note", "draft", "Folder doc.");
    let folder = home.join("projects/myapp/docs/book/index.md");
    write(&folder, "---\ntitle: book\n---\n\nInside.\n");
    let server = on_server(&s, &data);
    for name in ["index", "book"] {
        assert_eq!(
            post(
                &server,
                &format!("/p/myapp/docs/{name}"),
                &[("body", "Noted.")]
            ),
            303
        );
    }
    let docs = home.join("projects/myapp/docs");
    assert!(docs.join("index/comments").is_dir(), "standalone index.md");
    assert!(
        !docs.join("comments").exists(),
        "not the docs folder itself"
    );
    assert!(docs.join("book/comments").is_dir(), "a folder doc");
}

#[test]
fn a_named_host_takes_comments_only_from_its_https_origin() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "x");
    let server = on_server_with(&s, &data, &["--allow-host", "a3t.test"]);
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let send = |origin: &str| {
        let request = agent
            .post(&format!("{}/p/myapp/docs/plan-x", server.base))
            .header("Host", "a3t.test")
            .header("Origin", origin);
        let status = with_bearer(&server, request)
            .send_form([("body", "From a page.")])
            .unwrap()
            .status()
            .as_u16();
        signed_in(&server, status)
    };
    assert_eq!(send("http://a3t.test"), 403);
    assert_eq!(send("https://a3t.test"), 303);
    assert_eq!(
        post(&server, "/p/myapp/docs/plan-x", &[("body", "Direct.")]),
        303
    );
}

fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let start = html.find(&format!("id=\"{id}\"")).expect(id);
    let rest = &html[start..];
    &rest[..rest.find("</section>").unwrap_or(rest.len())]
}

fn thread_event(home: &Path, doc: &str, file: &str, json: &str) {
    write(
        &home.join(format!("projects/myapp/docs/{doc}/comments/{file}.json")),
        json,
    );
}

fn git_at(s: &Sandbox, home: &Path, date: &str, args: &[&str]) -> bool {
    let out = git_command()
        .arg("-C")
        .arg(home)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", s.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_DATE", date)
        .env("GIT_COMMITTER_DATE", date)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.org")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.org")
        .output()
        .unwrap();
    out.status.success()
}

fn commit_at(s: &Sandbox, home: &Path, path: &str, date: &str) {
    assert!(git_at(s, home, date, &["add", "--", path]));
    assert!(git_at(
        s,
        home,
        date,
        &["commit", "-q", "-m", "x", "--", path]
    ));
}

#[test]
fn needs_you_lists_plans_awaiting_approval_and_threads_where_an_agent_spoke_last() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "waiting-plan",
        "plan",
        "awaiting_approval",
        "x",
    );
    doc(&home, "myapp", "agent-said", "note", "draft", "x");
    doc(&home, "myapp", "owner-said", "note", "draft", "x");
    doc(&home, "myapp", "closed", "note", "draft", "x");
    let c = |id: &str| {
        format!(
            r#"{{"kind":"comment","id":"{id}","at":"20261201T090000.000Z","author":"sam","quote":"","body":"Why?"}}"#
        )
    };
    let r = |id: &str, status: &str| {
        format!(
            r#"{{"kind":"reply","to":"{id}","at":"20261201T100000.000Z","author":"agent@alpha","status":"{status}","body":"Because."}}"#
        )
    };
    thread_event(&home, "agent-said", "a1", &c("a1"));
    thread_event(&home, "agent-said", "a1-r", &r("a1", "open"));
    thread_event(&home, "owner-said", "o1", &c("o1"));
    thread_event(&home, "closed", "d1", &c("d1"));
    thread_event(&home, "closed", "d1-r", &r("d1", "done"));
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    let needs = section(&index, "needs");
    assert!(
        needs.contains("/p/myapp/docs/waiting-plan") && needs.contains("/p/myapp/docs/agent-said"),
        "{needs}"
    );
    assert!(
        !needs.contains("/docs/owner-said") && !needs.contains("/docs/closed"),
        "{needs}"
    );
    assert!(section(&index, "recent").contains("/p/myapp/docs/owner-said"));
}

#[test]
fn recent_orders_docs_by_their_last_commit_not_by_updated_at() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/docs/old/index.md"),
        "---\ntitle: old title\nupdated_at: 2099-01-01\n---\nx\n",
    );
    commit_at(
        &s,
        &home,
        "projects/myapp/docs/old/index.md",
        "2026-01-01T00:00:00+0000",
    );
    doc(&home, "myapp", "new", "note", "draft", "x");
    commit_at(
        &s,
        &home,
        "projects/myapp/docs/new/index.md",
        "2026-06-01T00:00:00+0000",
    );
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    let recent = section(&index, "recent");
    let new = recent.find("/docs/new\"").expect(recent);
    let old = recent.find("/docs/old\"").expect(recent);
    assert!(new < old, "{recent}");
}

#[test]
fn an_empty_store_says_how_to_start_and_shows_no_tables() {
    let s = Sandbox::new();
    let data = s.server_data();
    let server = on_server(&s, &data);
    let (code, index) = get(&server, "/");
    assert_eq!(code, 200);
    assert!(
        index.contains("No docs yet") && index.contains("<code>ag init</code>"),
        "{index}"
    );
    assert!(
        !index.contains("<th") && !index.contains("<table"),
        "{index}"
    );
}

#[test]
fn a_project_doc_links_back_to_its_project() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    let crumbs = &html[html.find("class=\"crumbs\"").unwrap()..html.find("</nav>").unwrap()];
    assert!(
        crumbs.contains("<a href=\"/p/myapp\">myapp</a>") && crumbs.contains("plan-x title"),
        "{crumbs}"
    );
}

#[test]
fn a_comment_post_returns_to_its_thread_and_keeps_a_typed_quote() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "Ship in week two.",
    );
    let server = on_server(&s, &data);
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let id = "c-20261203093000-abcd";
    let resp = with_bearer(
        &server,
        agent.post(&format!("{}/p/myapp/docs/plan-x", server.base)),
    )
    .header("Origin", &server.base)
    .send_form([
        ("id", id),
        ("quote", "week two"),
        ("body", "Why not week one?"),
    ])
    .unwrap();
    assert_eq!(resp.status().as_u16(), 303);
    let location = resp.headers().get("location").unwrap().to_str().unwrap();
    let files = comment_files(&home, "plan-x");
    assert!(files.contains("\"quote\": \"week two\""), "{files}");
    let saved: String = files
        .split("\"id\": \"")
        .nth(1)
        .unwrap()
        .chars()
        .take_while(|c| *c != '"')
        .collect();
    assert_eq!(saved, id);
    assert_eq!(location, format!("/p/myapp/docs/plan-x#{saved}"));
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(html.contains(&format!("id=\"{saved}\"")), "{html}");
}

#[test]
fn script_in_a_title_and_a_comment_renders_as_text() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/docs/x/index.md"),
        "---\ntitle: <script>alert(1)</script>\nstatus: awaiting_approval\n---\nbody\n",
    );
    let server = on_server(&s, &data);
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/x",
            &[
                ("quote", "<script>q()</script>"),
                ("body", "<script>b()</script>")
            ]
        ),
        303
    );
    for path in ["/", "/p/myapp", "/p/myapp/docs/x"] {
        let (_, html) = get(&server, path);
        assert!(!html.contains("<script>alert(1)"), "{path}: {html}");
        assert!(html.contains("&#60;script&#62;alert(1)"), "{path}: {html}");
    }
    let (_, html) = get(&server, "/p/myapp/docs/x");
    assert!(
        !html.contains("<script>q()") && !html.contains("<script>b()"),
        "{html}"
    );
    assert!(
        html.contains("&#60;script&#62;q()&#60;/script&#62;")
            && html.contains("&#60;script&#62;b()&#60;/script&#62;"),
        "{html}"
    );
}

#[test]
fn the_project_page_hides_sections_with_no_rows() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp");
    assert!(
        html.contains("<h2>Docs</h2>") && html.contains("plan-x title"),
        "{html}"
    );
    for gone in [
        "<h2>Sheets</h2>",
        "<h2>Pages</h2>",
        "<h2>Datasets</h2>",
        "<table",
    ] {
        assert!(!html.contains(gone), "{gone}: {html}");
    }
}

#[test]
fn recent_lists_the_newest_docs_first_and_keeps_those_that_need_you() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    for i in 0..11 {
        let status = if i == 10 {
            "awaiting_approval"
        } else {
            "draft"
        };
        doc(&home, "myapp", &format!("d{i:02}"), "note", status, "x");
        commit_at(
            &s,
            &home,
            &format!("projects/myapp/docs/d{i:02}/index.md"),
            &format!("2026-01-{:02}T00:00:00+0000", i + 1),
        );
    }
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    let recent = section(&index, "recent");
    assert_eq!(recent.matches("class=\"row\"").count(), 11, "{recent}");
    let (newest, oldest) = (
        recent.find("/docs/d10\"").unwrap(),
        recent.find("/docs/d00\"").unwrap(),
    );
    assert!(newest < oldest, "{recent}");
    assert!(!index.contains("data-older"), "{index}");
}

#[test]
fn a_stores_web_view_pages_its_docs_100_at_a_time() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    for i in 0..105 {
        doc(&home, "myapp", &format!("d{i:03}"), "note", "draft", "x");
    }
    commit_at(&s, &home, "projects/myapp", "2026-01-01T00:00:00+0000");
    let server = serve(&s, "alpha");
    let rows = |page: &str| page.matches("class=\"row\"").count();
    let (_, index) = get(&server, "/");
    // One commit gives every doc one time, so they follow by name.
    assert_eq!(rows(section(&index, "recent")), 100);
    assert!(index.contains("/docs/d099\"") && !index.contains("/docs/d100\""));
    let older = index
        .split_once("rel=\"next\"")
        .and_then(|(head, _)| head.rsplit("href=\"").next())
        .and_then(|href| href.split('"').next())
        .unwrap()
        .replace("&#38;", "&");
    let (status, next) = get(&server, &format!("/{older}"));
    assert_eq!(status, 200, "{older}");
    assert_eq!(rows(section(&next, "recent")), 5);
    assert!(next.contains("/docs/d100\"") && !next.contains("/docs/d099\""));
    let (_, project) = get(&server, "/p/myapp");
    assert!(project.contains("/docs/d099\"") && !project.contains("/docs/d100\""));
    assert!(project.contains("data-older"), "{project}");
    assert!(
        !project.contains("data-live"),
        "a store's web view is not live"
    );
}

#[test]
fn a_comment_not_yet_committed_does_not_reorder_recent() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "old", "note", "draft", "x");
    commit_at(
        &s,
        &home,
        "projects/myapp/docs/old/index.md",
        "2026-01-01T00:00:00+0000",
    );
    doc(&home, "myapp", "new", "note", "draft", "x");
    commit_at(
        &s,
        &home,
        "projects/myapp/docs/new/index.md",
        "2026-06-01T00:00:00+0000",
    );
    thread_event(
        &home,
        "old",
        "c1",
        r#"{"kind":"comment","id":"c1","at":"20260701T000000.000Z","author":"sam","quote":"","body":"Later."}"#,
    );
    let server = serve(&s, "alpha");
    let (_, index) = get(&server, "/");
    let recent = section(&index, "recent");
    let new = recent.find("/docs/new\"").expect(recent);
    let old = recent.find("/docs/old\"").expect(recent);
    assert!(new < old, "{recent}");
}

#[test]
fn a_conflict_fixed_in_a_merge_counts_as_a_change() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let b = "projects/myapp/docs/b/index.md";
    doc(&home, "myapp", "b", "note", "draft", "base");
    commit_at(&s, &home, b, "2026-01-01T00:00:00+0000");
    let feb = "2026-02-01T00:00:00+0000";
    assert!(git_at(&s, &home, feb, &["checkout", "-q", "-b", "side"]));
    doc(&home, "myapp", "b", "note", "draft", "side");
    commit_at(&s, &home, b, feb);
    assert!(git_at(&s, &home, feb, &["checkout", "-q", "-"]));
    doc(&home, "myapp", "b", "note", "draft", "main");
    commit_at(&s, &home, b, "2026-03-01T00:00:00+0000");
    let aug = "2026-08-01T00:00:00+0000";
    assert!(!git_at(&s, &home, aug, &["merge", "-q", "side"]));
    doc(&home, "myapp", "b", "note", "draft", "fixed");
    assert!(git_at(&s, &home, aug, &["add", "--", b]));
    assert!(git_at(&s, &home, aug, &["commit", "-q", "--no-edit"]));
    doc(&home, "myapp", "other", "note", "draft", "x");
    commit_at(
        &s,
        &home,
        "projects/myapp/docs/other/index.md",
        "2026-06-01T00:00:00+0000",
    );
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    let recent = section(&index, "recent");
    let b = recent.find("/docs/b\"").expect(recent);
    let other = recent.find("/docs/other\"").expect(recent);
    assert!(b < other, "{recent}");
}

#[test]
fn a_doc_folder_that_loses_a_file_to_a_rename_counts_as_changed() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let docs = home.join("projects/myapp/docs");
    write(&docs.join("fa/index.md"), "---\ntitle: fa title\n---\nx\n");
    write(&docs.join("fa/chart.svg"), "<svg></svg>\n");
    write(&docs.join("fb/index.md"), "---\ntitle: fb title\n---\nx\n");
    commit_at(&s, &home, "projects/myapp/docs", "2026-01-01T00:00:00+0000");
    doc(&home, "myapp", "mid", "note", "draft", "x");
    commit_at(
        &s,
        &home,
        "projects/myapp/docs/mid/index.md",
        "2026-06-01T00:00:00+0000",
    );
    let aug = "2026-08-01T00:00:00+0000";
    assert!(git_at(
        &s,
        &home,
        aug,
        &[
            "mv",
            "projects/myapp/docs/fa/chart.svg",
            "projects/myapp/docs/fb/chart.svg"
        ]
    ));
    assert!(git_at(&s, &home, aug, &["commit", "-q", "-m", "mv"]));
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    let recent = section(&index, "recent");
    let fa = recent.find("/docs/fa\"").expect(recent);
    let mid = recent.find("/docs/mid\"").expect(recent);
    assert!(fa < mid, "{recent}");
}

#[test]
fn an_unreadable_comments_folder_makes_the_inbox_say_it_is_incomplete() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "hidden", "note", "draft", "x");
    thread_event(
        &home,
        "hidden",
        "c1",
        r#"{"kind":"comment","id":"c1","at":"20261201T090000.000Z","author":"sam","quote":"","body":"Why?"}"#,
    );
    let dir = home.join("projects/myapp/docs/hidden/comments");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    let server = serve(&s, "alpha");
    let (_, index) = get(&server, "/");
    let (_, project) = get(&server, "/p/myapp");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!index.contains("all caught up"), "{index}");
    assert!(!index.contains("Nothing waits on you"), "{index}");
    let root = home.display().to_string();
    assert!(
        !index.contains(&root) && !project.contains(&root),
        "{index}"
    );
    for html in [&index, &project] {
        assert!(
            html.contains("may be incomplete") && html.contains("hidden"),
            "{html}"
        );
    }
}

#[test]
fn a_project_card_counts_the_user_docs_linked_to_it() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    user_doc(&home, "handoff", "[myapp]", "x");
    write(
        &home.join("user/docs/handoff/comments/c1.json"),
        r#"{"kind":"comment","id":"c1","at":"20261201T090000.000Z","author":"sam","quote":"","body":"Why?"}"#,
    );
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    let card = section(&index, "projects");
    assert!(card.contains("2 docs") && card.contains("1 open"), "{card}");
}

#[test]
fn the_docs_list_opens_on_unfinished_docs_and_any_shows_all() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "shipped", "plan", "done", "x");
    doc(&home, "myapp", "read", "research", "final", "x");
    doc(&home, "myapp", "building", "plan", "implementing", "x");
    doc(&home, "myapp", "handoff", "handoff", "active", "x");
    write(
        &home.join("projects/myapp/docs/loose/index.md"),
        "---\ntitle: loose title\n---\nx\n",
    );
    doc(&home, "quiet", "old", "plan", "done", "x");
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp");
    for shown in ["building title", "handoff title", "loose title"] {
        assert!(page.contains(shown), "{shown}: {page}");
    }
    for hidden in ["shipped title", "read title"] {
        assert!(!page.contains(hidden), "{hidden}: {page}");
    }
    assert!(
        page.contains("<a class=\"chip on\" href=\"?\" aria-current=\"true\">active</a>"),
        "{page}"
    );
    assert!(page.contains("href=\"?status=any\""), "{page}");
    assert_eq!(page.matches(">active</a>").count(), 1, "{page}");
    let (_, all) = get(&server, "/p/myapp?status=any");
    for shown in [
        "shipped title",
        "read title",
        "building title",
        "loose title",
    ] {
        assert!(all.contains(shown), "{shown}: {all}");
    }
    let (_, done) = get(&server, "/p/myapp?status=done");
    assert!(done.contains("shipped title") && !done.contains("building title"));
    // A project with only finished docs still offers the way to see them.
    let (_, quiet) = get(&server, "/p/quiet");
    assert!(quiet.contains("href=\"?status=any\""), "{quiet}");
}

#[test]
fn a_status_chip_finds_its_doc_when_the_status_has_spaces() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "a", "note", "done", "x");
    write(
        &home.join("projects/myapp/docs/b/index.md"),
        "---\ntitle: b title\nstatus: \" draft \"\n---\nx\n",
    );
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp");
    assert!(page.contains("href=\"?status=draft\""), "{page}");
    let (_, filtered) = get(&server, "/p/myapp?status=draft");
    assert!(filtered.contains("b title"), "{filtered}");
}

#[test]
fn a_sheet_page_and_a_doc_page_share_the_one_page_width() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let sheet = home.join("projects/myapp/sheets/runs");
    write(
        &sheet.join("sheet.toml"),
        "title = \"Runs\"\ntabs = [\"results\"]\n",
    );
    write(&sheet.join("results.csv"), "run,loss\nr1,2.5\n");
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/sheets/runs");
    assert!(html.contains("<main>"), "{html}");
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(html.contains("<main>"), "{html}");
}

#[test]
fn an_unreadable_user_docs_folder_is_reported_and_not_called_empty() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    user_doc(&home, "handoff", "[myapp]", "x");
    let user_docs = home.join("user/docs");
    std::fs::set_permissions(&user_docs, std::fs::Permissions::from_mode(0o000)).unwrap();
    let server = on_server(&s, &data);
    let (_, empty_index) = get(&server, "/");
    std::fs::set_permissions(&user_docs, std::fs::Permissions::from_mode(0o755)).unwrap();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    std::fs::set_permissions(&user_docs, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, project) = get(&server, "/p/myapp");
    std::fs::set_permissions(&user_docs, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        empty_index.contains("may be incomplete") && !empty_index.contains("No docs yet"),
        "{empty_index}"
    );
    assert!(project.contains("may be incomplete"), "{project}");
}

#[test]
fn a_read_error_names_paths_inside_the_store_only() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let elsewhere = s.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join("projects/myapp/docs/plan-x/comments"))
        .unwrap();
    let server = serve(&s, "alpha");
    let (_, index) = get(&server, "/");
    assert!(
        index.contains("projects/myapp/docs/plan-x/comments is a symlink"),
        "{index}"
    );
    assert!(!index.contains(&home.display().to_string()), "{index}");
}

#[test]
fn an_unreadable_reply_never_reads_as_caught_up() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let dir = home.join("projects/myapp/docs/plan-x/comments");
    write(
        &dir.join("c-20261203000000-a.json"),
        r#"{"kind":"comment","id":"c-20261203000000-a","at":"20261203T000000.000Z","author":"sam","quote":"","body":"why?"}"#,
    );
    write(&dir.join("c-20261203000000-a.reply.1.json"), "{ not json");
    write(&dir.join(".DS_Store"), "finder data");
    let server = serve(&s, "alpha");
    let (_, index) = get(&server, "/");
    let (_, page) = get(&server, "/p/myapp/docs/plan-x");
    assert!(
        index.contains("may be incomplete") && !index.contains("caught up"),
        "{index}"
    );
    assert!(
        index.contains("projects/myapp/docs/plan-x/comments/c-20261203000000-a.reply.1.json"),
        "{index}"
    );
    assert!(!index.contains(".DS_Store"), "{index}");
    assert!(page.contains("may be incomplete"), "{page}");
}

#[test]
fn a_doc_or_a_folder_the_server_cannot_read_is_named() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "awaiting_approval", "x");
    let file = home.join("projects/myapp/docs/plan-x/index.md");
    let project = home.join("projects/myapp");
    let server = on_server(&s, &data);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, unreadable_doc) = get(&server, "/");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (_, closed_project) = get(&server, "/");
    std::fs::set_permissions(&project, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        unreadable_doc.contains("may be incomplete")
            && unreadable_doc.contains("projects/myapp/docs/plan-x/index.md"),
        "{unreadable_doc}"
    );
    assert!(
        closed_project.contains("may be incomplete") && !closed_project.contains("caught up"),
        "{closed_project}"
    );
}

#[test]
fn a_failed_history_read_is_named() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let server = serve(&s, "alpha");
    let (_, clean) = get(&server, "/");
    write(&home.join(".git/config"), "[core\n");
    let (_, broken) = get(&server, "/");
    assert!(!clean.contains("may be incomplete"), "{clean}");
    assert!(
        broken.contains("may be incomplete") && broken.contains("change times"),
        "{broken}"
    );
}

#[test]
fn a_fresh_store_with_no_commit_is_not_called_incomplete() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let server = serve(&s, "alpha");
    let (_, index) = get(&server, "/");
    let unborn = git_command()
        .args([
            "-C",
            &home.display().to_string(),
            "rev-parse",
            "--verify",
            "--quiet",
            "HEAD",
        ])
        .output()
        .unwrap();
    assert_eq!(unborn.status.code(), Some(1));
    assert!(!index.contains("may be incomplete"), "{index}");
}

#[test]
fn a_filter_over_a_partial_read_does_not_claim_no_match() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    doc(&home, "myapp", "plan-y", "note", "done", "x");
    user_doc(&home, "handoff", "[myapp]", "x");
    let user_docs = home.join("user/docs");
    let server = on_server(&s, &data);
    std::fs::set_permissions(&user_docs, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, page) = get(&server, "/p/myapp?status=active");
    std::fs::set_permissions(&user_docs, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        page.contains("may be incomplete") && !page.contains("No doc matches this filter"),
        "{page}"
    );
}

#[test]
fn no_page_names_a_path_outside_the_store() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let elsewhere = s.root.join("elsewhere");
    std::fs::create_dir_all(elsewhere.join("docs")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join("projects/linked")).unwrap();
    let server = on_server(&s, &data);
    let outside = s.root.display().to_string();
    for path in [
        "/p/linked",
        "/p/linked/docs/x",
        "/p/linked/sheets/x",
        "/p/linked/pages/x/",
        "/p/myapp/docs/missing",
        "/p/myapp/sheets/missing",
        "/p/myapp/pages/missing/",
        "/p/missing",
        "/u/docs/missing",
    ] {
        let (_, body) = get(&server, path);
        assert!(!body.contains(&outside), "{path}: {body}");
    }
}

#[test]
fn a_project_folder_with_an_unservable_name_is_named() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "Field Notes",
        "plan-x",
        "plan",
        "awaiting_approval",
        "x",
    );
    let server = on_server(&s, &data);
    let (_, index) = get(&server, "/");
    assert!(
        index.contains("may be incomplete") && index.contains("Field Notes"),
        "{index}"
    );
}

// root reads a file whatever its mode, so a mode-000 file cannot stage a
// read error.
fn running_as_root() -> bool {
    let uid = std::process::Command::new("id").arg("-u").output().unwrap();
    String::from_utf8_lossy(&uid.stdout).trim() == "0"
}

#[test]
fn a_symlinked_event_file_or_an_unenterable_doc_folder_is_named() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let events = home.join("projects/myapp/docs/plan-x/comments");
    std::fs::create_dir_all(&events).unwrap();
    std::os::unix::fs::symlink("/nowhere", events.join("c-20261203000000-a.json")).unwrap();
    let book = home.join("projects/myapp/docs/book");
    write(
        &book.join("index.md"),
        "---\ntitle: Book\nstatus: awaiting_approval\n---\n",
    );
    let server = on_server(&s, &data);
    std::fs::set_permissions(&book, std::fs::Permissions::from_mode(0o600)).unwrap();
    let (_, index) = get(&server, "/");
    std::fs::set_permissions(&book, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        index.contains("plan-x/comments/c-20261203000000-a.json"),
        "{index}"
    );
    assert!(index.contains("projects/myapp/docs/book"), "{index}");
    assert!(!index.contains("caught up"), "{index}");
}

#[test]
fn an_unreadable_linked_user_doc_is_named_under_a_filter() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    doc(&home, "myapp", "plan-y", "note", "done", "x");
    user_doc(&home, "handoff", "[myapp]", "x");
    let file = home.join("user/docs/handoff/index.md");
    let server = on_server(&s, &data);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, page) = get(&server, "/p/myapp?status=active");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(
        page.contains("user/docs/handoff/index.md") && !page.contains("No doc matches this filter"),
        "{page}"
    );
}

#[test]
fn an_unreadable_sheets_folder_is_named_on_the_project_page() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let sheets = home.join("projects/myapp/sheets");
    std::fs::create_dir_all(&sheets).unwrap();
    let server = on_server(&s, &data);
    std::fs::set_permissions(&sheets, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, page) = get(&server, "/p/myapp");
    std::fs::set_permissions(&sheets, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        page.contains("may be incomplete") && page.contains("sheets"),
        "{page}"
    );
}

#[test]
fn a_history_error_names_no_server_path_and_no_other_repo() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let server = serve(&s, "alpha");
    write(&home.join(".git/config"), "[core\n");
    let (_, broken) = get(&server, "/");
    let (_, doc_page) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!broken.contains(&s.root.display().to_string()), "{broken}");
    assert!(
        doc_page.contains("this page may be incomplete"),
        "{doc_page}"
    );
    write(&home.join(".git/config"), "");
    std::fs::rename(home.join(".git"), s.root.join("moved.git")).unwrap();
    let outer = home.parent().unwrap();
    s.git(outer, &["init", "-q", "-b", "main"]);
    let (_, no_git) = get(&server, "/");
    assert!(no_git.contains("change times"), "{no_git}");
}

#[test]
fn an_unenterable_comments_folder_is_not_a_doc() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let events = home.join("projects/myapp/docs/plan-x/comments");
    std::fs::create_dir_all(&events).unwrap();
    let server = on_server(&s, &data);
    std::fs::set_permissions(&events, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, index) = get(&server, "/");
    let (_, project) = get(&server, "/p/myapp");
    std::fs::set_permissions(&events, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(index.contains("may be incomplete"), "{index}");
    assert!(!index.contains("/p/myapp/docs/plan-x/comments"), "{index}");
    assert!(
        !project.contains("/p/myapp/docs/plan-x/comments"),
        "{project}"
    );
}

#[test]
fn a_git_error_naming_a_file_outside_the_store_stays_in_the_log() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let server = serve(&s, "alpha");
    let global = s.root.join("gitconfig");
    let kept = std::fs::read_to_string(&global).unwrap_or_default();
    write(&global, "[core\n");
    let (_, index) = get(&server, "/");
    write(&global, &kept);
    assert!(index.contains("change times"), "{index}");
    assert!(!index.contains(&s.root.display().to_string()), "{index}");
    assert!(!index.contains("gitconfig"), "{index}");
}

#[test]
fn a_symlinked_store_without_git_never_reads_the_repo_above_its_target() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    std::fs::rename(home.join(".git"), s.root.join("moved.git")).unwrap();
    let outer = home.parent().unwrap();
    s.git(outer, &["init", "-q", "-b", "main"]);
    s.git(
        outer,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.org",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "outer",
        ],
    );
    let link = s.root.join("store-link");
    std::os::unix::fs::symlink(&home, &link).unwrap();
    let mut child = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &s.root,
            &["serve", "--listen", "127.0.0.1:0"],
        )
        .env("A3T_HOME", &link)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let server = Server {
        base: format!(
            "http://{}",
            line.trim().strip_prefix("listening on ").unwrap()
        ),
        bearer: None,
        running: Running::Store(child),
    };
    let (_, index) = get(&server, "/");
    assert!(index.contains("change times"), "{index}");
}

#[test]
fn a_bad_sheet_or_dataset_pointer_is_named_and_the_good_ones_still_show() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let sheets = home.join("projects/myapp/sheets");
    write(&sheets.join("runs/sheet.toml"), "title = [not toml\n");
    write(
        &sheets.join("good/sheet.toml"),
        "title = \"Good sheet\"\ntabs = [\"t\"]\n",
    );
    write(&sheets.join("good/t.csv"), "a\n1\n");
    let datasets = home.join("projects/myapp/datasets");
    write(
        &datasets.join("broken.toml"),
        "<<<<<<< ours\nrepo = \"x\"\n",
    );
    write(
        &datasets.join("fine.toml"),
        &format!(
            "repo = \"acme/myapp-fine\"\nkind = \"dataset\"\nrevision = \"{}\"\npushed_at = \"20261203T000000.000Z\"\n",
            "a".repeat(40)
        ),
    );
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp");
    assert!(page.contains("may be incomplete"), "{page}");
    assert!(page.contains("sheets/runs/sheet.toml"), "{page}");
    assert!(page.contains("broken"), "{page}");
    assert!(
        page.contains("Good sheet") && page.contains("acme/myapp-fine"),
        "{page}"
    );
}

#[test]
fn an_unreadable_datasets_or_page_folder_is_named_with_no_size() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    let datasets = home.join("projects/myapp/datasets");
    std::fs::create_dir_all(&datasets).unwrap();
    let chart = home.join("projects/myapp/pages/chart");
    write(&chart.join("index.html"), "<p>chart</p>");
    let server = on_server(&s, &data);
    for dir in [&datasets, &chart] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o000)).unwrap();
    }
    let (_, page) = get(&server, "/p/myapp");
    for dir in [&datasets, &chart] {
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    assert!(page.contains("projects/myapp/datasets"), "{page}");
    assert!(page.contains("projects/myapp/pages/chart"), "{page}");
    assert!(!page.contains("0 KB"), "{page}");
}

#[test]
fn a_doc_page_names_a_project_list_it_could_not_read() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "x");
    user_doc(&home, "handoff", "[myapp]", "x");
    let projects = home.join("projects");
    let server = on_server(&s, &data);
    std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o000)).unwrap();
    let (_, page) = get(&server, "/u/docs/handoff");
    std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(page.contains("may be incomplete"), "{page}");
}

#[test]
fn a_sheet_the_server_cannot_read_is_named_and_its_text_stays_hidden() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let sheets = home.join("projects/myapp/sheets");
    write(
        &sheets.join("leak/sheet.toml"),
        "title = /private/secret-dir\n",
    );
    std::fs::create_dir_all(sheets.join("bytes")).unwrap();
    std::fs::write(sheets.join("bytes/sheet.toml"), b"title = \"\xff\"\n").unwrap();
    write(
        &sheets.join("locked/sheet.toml"),
        "title = \"x\"\ntabs = []\n",
    );
    let locked = sheets.join("locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    for named in [
        "sheets/leak/sheet.toml",
        "sheets/bytes/sheet.toml",
        "sheets/locked/sheet.toml",
    ] {
        assert!(page.contains(named), "{named}: {page}");
    }
    assert!(!page.contains("secret-dir"), "{page}");
    assert!(!page.contains("No doc could be read"), "{page}");
    assert!(page.contains("No docs yet"), "{page}");
}

#[test]
fn a_name_that_differs_only_in_case_from_an_unreadable_one_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    if running_as_root() {
        return;
    }
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = myapp_repo(&s, "alpha");
    let home = s.a3t_home("alpha");
    let page = s.root.join("page.html");
    write(&page, "<p>p</p>");
    let page_arg = page.display().to_string();
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "Chart", &page_arg]));
    let chart = home.join("projects/myapp/pages/Chart");
    std::fs::set_permissions(&chart, std::fs::Permissions::from_mode(0o000)).unwrap();
    let twin = s.az("alpha", &repo, &["pages", "add", "chart", &page_arg]);
    std::fs::set_permissions(&chart, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(stderr(&twin).contains("only in case"), "{}", stderr(&twin));

    write(&s.root.join("a.csv"), "a\n1\n");
    let csv = s.root.join("a.csv").display().to_string();
    write(
        &home.join("projects/myapp/sheets/Runs/sheet.toml"),
        "title = [not toml\n",
    );
    let sheet_twin = s.az(
        "alpha",
        &repo,
        &["sheets", "set", "runs", "--tab", "t", &csv],
    );
    assert!(
        stderr(&sheet_twin).contains("only in case"),
        "{}",
        stderr(&sheet_twin)
    );
}

#[test]
fn a_folder_doc_shows_its_images_and_links_and_serves_no_reserved_file() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "other", "plan", "draft", "x");
    let folder = home.join("projects/myapp/docs/with-img");
    write(
        &folder.join("index.md"),
        "---\ntitle: With image\n---\n\n![chart](with-img--chart.png)\n\n\
         [next](other.md#steps) [far](../research/other.md) [web](https://example.com/a.md) \
         [colon](other.md#topic:one) ![v](with-img--chart.png?v=2) [view](./sub/view.html#top) [top](#steps)\n",
    );
    write(&folder.join("with-img--chart.png"), "PNGDATA");
    write(
        &folder.join("icon.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    );
    write(&folder.join("notes.txt"), "not an image");
    write(&folder.join("sub/view.html"), "<p>view</p>");
    write(&folder.join("comments/c-0000000000.json"), "{}");
    write(&folder.join("comments/planted.png"), "PLANTED");
    std::os::unix::fs::symlink(folder.join("with-img--chart.png"), folder.join("link.png"))
        .unwrap();
    let server = on_server(&s, &data);

    let (_, page) = get(&server, "/p/myapp/docs/with-img");
    assert!(
        page.contains("src=\"/p/myapp/docs/with-img/files/with-img--chart.png\""),
        "{page}"
    );
    assert!(
        page.contains("href=\"/p/myapp/docs/other#steps\""),
        "{page}"
    );
    assert!(page.contains("href=\"/p/myapp/docs/other\""), "{page}");
    assert!(page.contains("href=\"https://example.com/a.md\""), "{page}");
    assert!(
        page.contains("href=\"/p/myapp/docs/other#topic:one\""),
        "{page}"
    );
    assert!(
        page.contains("src=\"/p/myapp/docs/with-img/files/with-img--chart.png?v=2\""),
        "{page}"
    );
    assert!(
        page.contains("href=\"/p/myapp/docs/with-img/files/sub/view.html#top\""),
        "{page}"
    );
    assert!(page.contains("href=\"#steps\""), "{page}");

    let (status, headers, body) =
        fetch(&server, "/p/myapp/docs/with-img/files/with-img--chart.png");
    assert_eq!((status, body.as_str()), (200, "PNGDATA"));
    assert_eq!(header(&headers, "content-type"), Some("image/png"));
    let (status, headers, _) = fetch(&server, "/p/myapp/docs/with-img/files/icon.svg");
    assert_eq!(status, 200);
    assert!(
        header(&headers, "content-security-policy").is_some_and(|v| v.contains("sandbox")),
        "{headers:?}"
    );
    for refused in [
        "/p/myapp/docs/with-img/files/index.md",
        "/p/myapp/docs/with-img/files/comments/c-0000000000.json",
        "/p/myapp/docs/with-img/files/comments/planted.png",
        "/p/myapp/docs/with-img/files/Comments/planted.png",
        "/p/myapp/docs/with-img/files/link.png",
        "/p/myapp/docs/with-img/files/..%2F..%2Fother.md",
        "/p/myapp/docs/other/files/with-img--chart.png",
    ] {
        assert_eq!(fetch(&server, refused).0, 404, "{refused}");
    }

    let user = home.join("user/docs/notes");
    write(&user.join("index.md"), "![p](p.png)\n");
    write(&user.join("p.png"), "PNG");
    let (_, page) = get(&server, "/u/docs/notes");
    assert!(page.contains("src=\"/u/docs/notes/files/p.png\""), "{page}");
    assert_eq!(fetch(&server, "/u/docs/notes/files/p.png").0, 200);
}

#[test]
fn a_doc_folder_lists_its_files_and_serves_html_in_a_sandbox_and_the_rest_as_downloads() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let folder = home.join("projects/myapp/docs/report");
    write(
        &folder.join("index.md"),
        "---\ntitle: Report\n---\n\nSee the files.\n",
    );
    write(
        &folder.join("view.html"),
        "<script>parent.document.title = 'owned'</script>",
    );
    write(&folder.join("data/table.csv"), "a,b\n1,2\n");
    write(&folder.join("notes.txt"), "plain");
    write(&folder.join("send"), "named like a route");
    write(&folder.join("chart.png"), "PNGDATA");
    write(
        &folder.join("icon.svg"),
        "<svg xmlns=\"http://www.w3.org/2000/svg\"/>",
    );
    write(&folder.join("comments/c-0000000000.json"), "{}");
    write(&folder.join("provenance/r.json"), "{}");
    write(&folder.join(".hidden"), "x");
    write(&folder.join("node_modules/lib.js"), "x");
    let server = on_server(&s, &data);

    let (_, page) = get(&server, "/p/myapp/docs/report");
    for listed in [
        "view.html",
        "data/table.csv",
        "notes.txt",
        "chart.png",
        "send",
    ] {
        assert!(
            page.contains(&format!("href=\"/p/myapp/docs/report/preview/{listed}\"")),
            "{listed}: {page}"
        );
    }
    for unlisted in [
        "index.md",
        "comments/",
        "provenance/",
        ".hidden",
        "node_modules/",
    ] {
        assert!(
            !page.contains(&format!("/p/myapp/docs/report/preview/{unlisted}")),
            "{unlisted}: {page}"
        );
    }

    let (status, headers, body) = fetch(&server, "/p/myapp/docs/report/files/view.html");
    assert_eq!(status, 200);
    assert!(body.contains("<script>"));
    assert_eq!(
        header(&headers, "content-type"),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(
        header(&headers, "content-security-policy"),
        Some("sandbox allow-scripts allow-forms allow-popups")
    );
    assert_eq!(header(&headers, "content-disposition"), None);

    for download in ["data/table.csv", "notes.txt", "send"] {
        let (status, headers, _) =
            fetch(&server, &format!("/p/myapp/docs/report/files/{download}"));
        assert_eq!(status, 200, "{download}");
        assert!(
            header(&headers, "content-disposition").is_some_and(|v| v.starts_with("attachment")),
            "{download}: {headers:?}"
        );
        assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
        assert_eq!(header(&headers, "content-security-policy"), Some("sandbox"));
    }
    for image in ["chart.png", "icon.svg"] {
        let (status, headers, _) = fetch(&server, &format!("/p/myapp/docs/report/files/{image}"));
        assert_eq!(status, 200, "{image}");
        assert_eq!(header(&headers, "content-disposition"), None, "{image}");
        assert_eq!(header(&headers, "content-security-policy"), Some("sandbox"));
    }
    for refused in [
        "/p/myapp/docs/report/files/INDEX.md",
        "/p/myapp/docs/report/files/Index.MD",
        "/p/myapp/docs/report/files/COMMENTS/c-0000000000.json",
        "/p/myapp/docs/report/files/provenance/r.json",
        "/p/myapp/docs/report/files/Provenance/r.json",
        "/p/myapp/docs/report/files/.hidden",
        "/p/myapp/docs/report/files/node_modules/lib.js",
    ] {
        assert_eq!(fetch(&server, refused).0, 404, "{refused}");
    }

    let code = post_from(&server, "null", "/p/myapp/docs/report", &[("body", "spam")]);
    assert_eq!(code, 403);
    assert!(
        !folder
            .join("comments")
            .read_dir()
            .unwrap()
            .any(|e| { e.unwrap().file_name() != "c-0000000000.json" })
    );
}

#[test]
fn a_doc_links_each_dataset_it_names_to_the_project_page() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/docs/study/index.md"),
        "---\ntitle: Study\ndata: [prices, 'rates']\n---\n\nx\n",
    );
    write(
        &home.join("projects/myapp/datasets/prices.toml"),
        &format!(
            "repo = \"acme/myapp-prices\"\nkind = \"dataset\"\nrevision = \"{}\"\npushed_at = \"20261203T000000.000Z\"\n",
            "a".repeat(40)
        ),
    );
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp/docs/study");
    assert!(page.contains("href=\"/p/myapp#data-prices\""), "{page}");
    assert!(page.contains("href=\"/p/myapp#data-rates\""), "{page}");
    let (_, project) = get(&server, "/p/myapp");
    assert!(project.contains("id=\"data-prices\""), "{project}");
}

#[test]
fn an_imported_doc_says_where_it_came_from() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/docs/old-plan/index.md"),
        "---\ntitle: Old plan\nimported_from: other-tool:myapp/plan/old-plan.md\nimported_at: 2026-12-04T09:00:00Z\n---\n\nx\n",
    );
    doc(&home, "myapp", "new-plan", "plan", "draft", "x");
    let server = on_server(&s, &data);
    let (_, old) = get(&server, "/p/myapp/docs/old-plan");
    assert!(old.contains("imported from other-tool"), "{old}");
    let (_, new) = get(&server, "/p/myapp/docs/new-plan");
    assert!(!new.contains("imported from"), "{new}");
}

#[test]
fn a_doc_page_offers_a_comment_card_at_the_selection_and_keeps_the_form() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "Some text.");
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp/docs/plan-x");
    assert!(page.contains("id=\"a3t_comment-bar\""), "{page}");
    assert!(
        page.contains("<template id=\"a3t_comment-card\">"),
        "{page}"
    );
    let card = &page[page.find("<template id=\"a3t_comment-card\">").unwrap()..];
    let card = &card[..card.find("</template>").unwrap()];
    assert!(
        card.contains("name=\"body\"") && card.contains("name=\"quote\""),
        "{card}"
    );
    assert!(page.contains("class=\"compose\""), "{page}");
    // The card swaps in only the thread list, so a draft in the bottom form
    // survives. The list renders also before the first comment.
    let list = page
        .find("<div id=\"a3t_thread-list\">")
        .expect("thread list");
    let bottom = page
        .find("</div>\n<form class=\"compose\"")
        .expect("form after the list");
    assert!(list < bottom, "{page}");
    assert!(card.contains("class=\"compose comment-card\""), "{card}");
    // A card sent twice keeps one comment, as the bottom form does.
    let first = post(
        &server,
        "/p/myapp/docs/plan-x",
        &[
            ("id", "c-20261203000000000-card"),
            ("quote", "Some text."),
            ("body", "why"),
        ],
    );
    let again = post(
        &server,
        "/p/myapp/docs/plan-x",
        &[
            ("id", "c-20261203000000000-card"),
            ("quote", "Some text."),
            ("body", "why"),
        ],
    );
    assert_eq!((first, again), (303, 303));
    let (_, after) = get(&server, "/p/myapp/docs/plan-x");
    assert_eq!(
        after
            .matches("<p class=\"say\" dir=\"auto\">why</p>")
            .count(),
        1,
        "{after}"
    );
}

#[test]
fn search_shows_results_as_a_page_and_as_json() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    doc(
        &home,
        "myapp",
        "alpha",
        "plan",
        "done",
        "The zebra crossing.",
    );
    doc(
        &home,
        "myapp",
        "trap",
        "plan",
        "draft",
        "zebra <script>alert(1)</script>",
    );
    let server = serve(&s, "alpha");
    let (code, page) = get(&server, "/search?q=zebra");
    assert_eq!(code, 200);
    assert!(page.contains("href=\"/p/myapp/docs/alpha\""), "{page}");
    assert!(page.contains("<mark>zebra</mark>"), "{page}");
    assert!(!page.contains("<script>alert(1)"), "{page}");
    let (code, json) = get(&server, "/search/results?q=zebra");
    assert_eq!(code, 200);
    assert!(json.contains("\"url\":\"/p/myapp/docs/alpha\""), "{json}");
    assert!(json.contains("\"title\":\"alpha title\""), "{json}");
    // A store has no server, so docs are all the palette finds.
    assert!(
        json.contains("\"mail\":[],\"tasks\":[],\"skills\":[]"),
        "{json}"
    );
    let (_, mail_only) = get(&server, "/search/results?q=zebra&kind=mail");
    assert!(!mail_only.contains("/p/myapp/docs/alpha"), "{mail_only}");
    let (_, none) = get(&server, "/search?q=nothinghere");
    assert!(none.contains("No matches"), "{none}");
    let (_, home_page) = get(&server, "/");
    assert!(home_page.contains("<dialog id=\"a3t_find\""), "{home_page}");
    assert!(!home_page.contains("data-find-kind"), "{home_page}");
    assert!(home_page.contains("action=\"/search\""), "{home_page}");
    let (_, doc_page) = get(&server, "/p/myapp/docs/alpha");
    assert!(doc_page.contains("<dialog id=\"a3t_find\""), "{doc_page}");
}

#[test]
fn an_external_link_opens_a_new_tab_and_an_internal_one_does_not() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "other", "plan", "draft", "x");
    doc(
        &home,
        "myapp",
        "links",
        "plan",
        "draft",
        "[web](https://example.com/a?b=1&c=2 \"T\") [next](other.md) [mail](mailto:a@example.com) [top](#x)",
    );
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp/docs/links");
    assert!(
        page.contains("<a href=\"https://example.com/a?b=1&amp;c=2\" title=\"T\" target=\"_blank\" rel=\"noopener noreferrer\">web</a>"),
        "{page}"
    );
    assert!(
        page.contains("<a href=\"/p/myapp/docs/other\">next</a>"),
        "{page}"
    );
    assert!(
        page.contains("<a href=\"mailto:a@example.com\">mail</a>"),
        "{page}"
    );
    assert_eq!(page.matches("target=\"_blank\"").count(), 1, "{page}");
}

fn asset_href(html: &str, prefix: &str) -> String {
    let start = html
        .find(prefix)
        .unwrap_or_else(|| panic!("missing asset prefix {prefix} in HTML"));
    let rest = &html[start..];
    let end = rest.find('"').expect("closing quote for asset href");
    rest[..end].to_string()
}

fn fetch_js_modules(server: &Server, entry: &str) -> Vec<(String, String)> {
    let mut seen = std::collections::BTreeSet::new();
    let mut queue = std::collections::VecDeque::from([entry.to_string()]);
    let mut modules = Vec::new();
    while let Some(href) = queue.pop_front() {
        if !seen.insert(href.clone()) {
            continue;
        }
        let (status, headers, body) = fetch(server, &href);
        assert_eq!(status, 200, "{href}");
        assert_eq!(
            header(&headers, "content-type"),
            Some("text/javascript; charset=utf-8"),
            "{href}"
        );
        assert_eq!(
            header(&headers, "cache-control"),
            Some("public, max-age=31536000, immutable"),
            "{href}"
        );
        assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"), "{href}");
        assert_eq!(
            header(&headers, "x-content-type-options"),
            Some("nosniff"),
            "{href}"
        );
        assert!(!body.is_empty(), "{href}");
        for line in body.lines() {
            if let Some((_, rest)) = line.split_once("from \"")
                && let Some(target) = rest.split('"').next()
                && target.starts_with("/assets/")
            {
                queue.push_back(target.to_string());
            }
        }
        modules.push((href, body));
    }
    modules
}

#[test]
fn the_logo_names_ag_and_keeps_its_colour_on_hover() {
    let s = Sandbox::new();
    let data = s.server_data();
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/");
    assert!(page.contains("aria-label=\"ag home\">ag</a>"), "{page}");
    assert!(page.contains("%3Eag%3C/text%3E"), "{page}");
    let css_href = asset_href(&page, "/assets/style-");
    let (status, css) = get(&server, &css_href);
    assert_eq!(status, 200);
    assert!(css.contains(".mark:hover { color: #fff;"), "{css}");
}

#[test]
fn every_page_has_the_one_wide_page_width() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-a", "plan", "draft", "x");
    let server = on_server(&s, &data);
    let mut style_href = None;
    for path in ["/", "/p/myapp", "/p/myapp/docs/plan-a"] {
        let (_, page) = get(&server, path);
        let href = asset_href(&page, "/assets/style-");
        assert!(!page.contains("<style>"), "{path} should not inline CSS");
        if let Some(prev) = &style_href {
            assert_eq!(prev, &href, "{path} should share one hashed stylesheet");
        } else {
            style_href = Some(href);
        }
    }
    let (status, css) = get(&server, style_href.as_deref().unwrap());
    assert_eq!(status, 200);
    assert!(css.contains("--page: 1320px;"), "{css}");
    assert!(
        !css.contains("main.console"),
        "every page shares one width: {css}"
    );
    assert!(
        !css.contains("not(.doc-page)"),
        "the sidebar docks beside docs too: {css}"
    );
    assert_eq!(css.matches("--page:").count(), 1, "{css}");
    assert!(css.contains("scrollbar-gutter: stable"), "{css}");
    assert!(css.contains(".doc-page .prose > :is(p,"), "{css}");
    let (_, page) = get(&server, "/p/myapp/docs/plan-a");
    assert!(page.contains("<body class=\"doc-page\">"), "{page}");
    // The comments' own header closes the panel, and an empty list says how
    // to start one.
    assert!(
        page.contains("class=\"sec-toggle col-close\" data-close-panel"),
        "{page}"
    );
    assert!(page.contains("No comments yet."), "{page}");
}

#[test]
fn send_opens_a_review_round_with_the_open_comments() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "awaiting_approval", "x");
    let server = on_server(&s, &data);
    let (_, before) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!before.contains("Send to agents"), "{before}");
    let id = "c-20261204T090000000-abc";
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", id), ("quote", ""), ("body", "tighten")]
        ),
        303
    );
    let (_, open) = get(&server, "/p/myapp/docs/plan-x");
    assert!(open.contains("Send to agents"), "{open}");
    assert_eq!(
        post_from(
            &server,
            "https://evil.example",
            "/p/myapp/docs/plan-x/send",
            &[]
        ),
        403
    );
    assert_eq!(post(&server, "/p/myapp/docs/plan-x/send", &[]), 303);
    let dir = home.join("projects/myapp/docs/plan-x/comments");
    let rounds: Vec<String> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("s-"))
        .map(|e| std::fs::read_to_string(e.path()).unwrap())
        .collect();
    assert_eq!(rounds.len(), 1, "{rounds:?}");
    assert!(
        rounds[0].contains("\"kind\": \"round\"") && rounds[0].contains(id),
        "{rounds:?}"
    );
    let blob = rounds[0].split("\"blob\": \"").nth(1).unwrap();
    assert!(blob[..40].bytes().all(|b| b.is_ascii_hexdigit()), "{blob}");
    let (_, sent) = get(&server, "/p/myapp/docs/plan-x");
    assert!(
        sent.contains("Sent to agents") && !sent.contains("Send to agents"),
        "{sent}"
    );
    assert_eq!(post(&server, "/p/myapp/docs/plan-x/send", &[]), 303);
    let count = || {
        std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("s-"))
            .count()
    };
    assert_eq!(count(), 1);
    doc(&home, "myapp", "quiet", "plan", "awaiting_approval", "x");
    assert_eq!(post(&server, "/p/myapp/docs/quiet/send", &[]), 400);
    assert!(!home.join("projects/myapp/docs/quiet/comments").exists());
}

fn files_under(dir: &Path, out: &mut Vec<std::path::PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files_under(&path, out);
        } else {
            out.push(path);
        }
    }
}

#[test]
fn a_project_page_lists_secret_key_names_from_a_store_with_no_vault() {
    const VALUE: &str = "sentinel-value-never-shown";
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], VALUE));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "DB_URL", "--env", "prod"],
        VALUE,
    ));
    assert_ok(&s.az("east", &s.root, &["sync"]));

    let store = s.remote("store.git");
    assert_ok(&s.az(
        "air",
        &s.root,
        &["setup", "--store-remote", &store, "--no-vault"],
    ));
    let air = s.a3t_home("air");
    assert!(!air.join("vault").exists());
    let server = serve(&s, "air");
    let (code, page) = get(&server, "/p/app");
    assert_eq!(code, 200, "{page}");
    assert!(page.contains("<h2>Secrets</h2>"), "{page}");
    assert!(
        page.contains("API_KEY") && page.contains("DB_URL"),
        "{page}"
    );
    assert!(!page.contains(VALUE));
    assert_eq!(get(&server, "/").0, 200);
    assert_eq!(get(&server, "/search?q=API").0, 200);
    let mut files = Vec::new();
    files_under(&air, &mut files);
    for file in files {
        let bytes = std::fs::read(&file).unwrap();
        assert!(
            !String::from_utf8_lossy(&bytes).contains(VALUE),
            "{}",
            file.display()
        );
    }

    assert_ok(&s.az("east", &east, &["secrets", "delete", "API_KEY"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("air", &s.root, &["sync"]));
    let (_, page) = get(&server, "/p/app");
    assert!(
        !page.contains("API_KEY") && page.contains("DB_URL"),
        "{page}"
    );
}

#[test]
fn a_web_comment_carries_the_owner_name_of_this_machine() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X\n\nShip it.",
    );
    for (owner, expected) in [
        (Some("kim"), "\"author\": \"kim\""),
        (None, "\"author\": \"owner\""),
    ] {
        match owner {
            Some(name) => assert_ok(&s.az("alpha", &s.root, &["setup", "--owner", name])),
            None => std::fs::remove_file(s.config_dir("alpha").join("config.toml")).unwrap(),
        }
        let server = serve(&s, "alpha");
        assert_eq!(
            post(
                &server,
                "/p/myapp/docs/plan-x",
                &[("quote", ""), ("body", "Why?")]
            ),
            303
        );
        let files = comment_files(&s.a3t_home("alpha"), "plan-x");
        assert!(files.contains(expected), "{expected}: {files}");
    }
}

fn signal(server: &Server) -> u16 {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent()
        .post(&format!("{}/sync", server.base))
        .send_empty()
        .unwrap()
        .status()
        .as_u16()
}

fn push_user_doc(s: &Sandbox, machine: &str, name: &str, text: &str) {
    write(
        &s.a3t_home(machine)
            .join(format!("user/docs/{name}/index.md")),
        text,
    );
    assert_ok(&s.az(machine, &s.root, &["sync"]));
}

fn shows_within(server: &Server, path: &str, text: &str, seconds: u64) -> bool {
    let end = std::time::Instant::now() + std::time::Duration::from_secs(seconds);
    while std::time::Instant::now() < end {
        if get(server, path).1.contains(text) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
    false
}

#[test]
fn a_sync_signal_makes_the_host_show_what_another_machine_pushed() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    push_user_doc(&s, "west", "plan", "# Plan\n\nfirst words\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let server = serve(&s, "east");
    assert!(get(&server, "/u/docs/plan").1.contains("first words"));

    push_user_doc(&s, "west", "plan", "# Plan\n\nsecond words\n");
    assert!(get(&server, "/u/docs/plan").1.contains("first words"));
    for _ in 0..5 {
        assert_eq!(signal(&server), 202);
    }
    assert!(shows_within(&server, "/u/docs/plan", "second words", 10));
}

#[test]
fn a_sync_signal_from_a_page_of_another_site_is_refused() {
    let s = Sandbox::new();
    s.setup("east");
    let server = serve(&s, "east");
    assert_eq!(
        post_from(&server, "http://other.example", "/sync", &[]),
        403
    );
    assert_eq!(get(&server, "/sync").0, 405);
}

#[test]
fn a_doc_that_only_the_remote_has_is_served_after_one_sync_and_misses_are_limited() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let server = serve(&s, "east");

    push_user_doc(&s, "west", "fresh", "# Fresh\n\nnew words\n");
    let (status, page) = get(&server, "/u/docs/fresh");
    assert_eq!(status, 200, "{page}");
    assert!(page.contains("new words"));

    push_user_doc(&s, "west", "late", "# Late\n\nlate words\n");
    assert_eq!(get(&server, "/u/docs/late").0, 404);
    assert!(!s.a3t_home("east").join("user/docs/late/index.md").exists());
}

#[test]
fn many_sync_signals_at_once_make_few_syncs() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let (bin, log) = counting_git(&s);
    let mut child = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &s.root,
            &["serve", "--listen", "127.0.0.1:0"],
        )
        .env("PATH", path_with(&bin))
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let server = Server {
        base: format!(
            "http://{}",
            line.trim().strip_prefix("listening on ").unwrap()
        ),
        bearer: None,
        running: Running::Store(child),
    };

    for _ in 0..30 {
        assert_eq!(signal(&server), 202);
    }
    std::thread::sleep(std::time::Duration::from_secs(3));
    let fetches = std::fs::read_to_string(&log)
        .unwrap_or_default()
        .lines()
        .filter(|l| *l == "fetch")
        .count();
    // One sync fetches the store and the vault.
    assert!(fetches >= 2, "{fetches}");
    assert!(fetches <= 2 * 10, "{fetches} fetches for 30 signals");
}

#[test]
fn a_request_that_another_site_embeds_starts_no_sync() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let server = serve(&s, "east");
    push_user_doc(&s, "west", "fresh", "# Fresh\n\nnew words\n");

    let embedded = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent()
        .get(&format!("{}/u/docs/fresh", server.base))
        .header("Sec-Fetch-Site", "cross-site")
        .header("Sec-Fetch-Mode", "no-cors")
        .call()
        .unwrap();
    assert_eq!(embedded.status().as_u16(), 404);
    let framed = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .new_agent()
        .get(&format!("{}/u/docs/fresh", server.base))
        .header("Sec-Fetch-Site", "cross-site")
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-Dest", "iframe")
        .call()
        .unwrap();
    assert_eq!(framed.status().as_u16(), 404);
    assert_eq!(get(&server, "/u/docs/fresh").0, 200);
}

#[test]
fn anchored_comments_web_reply_resolve_edit_delete_and_foreign_origin_checks() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan\n\n## Design\n\nRows move in batches of 500 items.",
    );
    let server = on_server(&s, &data);
    let id = "c-20261204100000000-anc";
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[
                ("id", id),
                ("quote", "batches of 500"),
                ("before", "Rows move in"),
                ("after", "items."),
                ("nth", "1"),
                ("section", "design"),
                ("intent", "delete"),
                ("body", "Use 200 instead."),
            ]
        ),
        303
    );
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(html.contains("data-before=\"Rows move in\""), "{html}");
    assert!(html.contains("data-after=\"items.\""), "{html}");
    assert!(html.contains("data-section=\"design\""), "{html}");
    assert!(html.contains("data-intent=\"delete\""), "{html}");

    // Unsent owner draft can be edited on the web; foreign origin is refused.
    assert_eq!(
        post_from(
            &server,
            "https://evil.example",
            &format!("/p/myapp/docs/plan-x/comment/{id}/edit"),
            &[("body", "hijack")]
        ),
        403
    );
    assert_eq!(
        post(
            &server,
            &format!("/p/myapp/docs/plan-x/comment/{id}/edit"),
            &[("body", "Use 100 instead.")]
        ),
        303
    );
    let (_, after_edit) = get(&server, "/p/myapp/docs/plan-x");
    assert!(after_edit.contains("Use 100 instead."), "{after_edit}");

    // Web reply, resolve, and reopen work; foreign origin is refused.
    assert_eq!(
        post_from(
            &server,
            "https://evil.example",
            "/p/myapp/docs/plan-x/reply",
            &[("to", id), ("status", "done"), ("body", "")]
        ),
        403
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x/reply",
            &[("to", id), ("status", "open"), ("body", "Confirmed.")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x/reply",
            &[("to", id), ("status", "done"), ("body", "")]
        ),
        303
    );
    let (_, resolved) = get(&server, "/p/myapp/docs/plan-x");
    assert!(resolved.contains("data-open=\"false\""), "{resolved}");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x/reply",
            &[("to", id), ("status", "open"), ("body", "")]
        ),
        303
    );

    // Once sent in a round, edit and delete are refused with 400.
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x/send",
            &[("verdict", "request_changes")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            &format!("/p/myapp/docs/plan-x/comment/{id}/edit"),
            &[("body", "late edit")]
        ),
        400
    );
    assert_eq!(
        post(
            &server,
            &format!("/p/myapp/docs/plan-x/comment/{id}/delete"),
            &[]
        ),
        400
    );

    // A fresh unsent comment can be deleted.
    let draft = "c-20261204100000001-del";
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("id", draft), ("body", "drop me")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            &format!("/p/myapp/docs/plan-x/comment/{draft}/delete"),
            &[]
        ),
        303
    );
    let (_, after_del) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!after_del.contains("drop me"), "{after_del}");
}

#[test]
fn approve_verdict_flips_frontmatter_and_wakes_review_and_inbox_shows_badge() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-clean",
        "plan",
        "awaiting_approval",
        "# Clean plan\n\nReady to build.",
    );
    let server = on_server_for(&s, &data, "alpha");

    // Inbox title carries pending count badge when a doc awaits approval.
    let (_, inbox_before) = get(&server, "/");
    assert!(
        inbox_before.contains("<title>(1) Inbox · ag</title>"),
        "{inbox_before}"
    );

    // request_changes with zero comments and no note is refused.
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-clean/send",
            &[("verdict", "request_changes"), ("note", "")]
        ),
        400
    );

    // Approve with zero open comments succeeds and flips frontmatter to approved.
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-clean/send",
            &[("verdict", "approve"), ("note", "Ship it")]
        ),
        303
    );
    let md = std::fs::read_to_string(home.join("projects/myapp/docs/plan-clean/index.md")).unwrap();
    assert!(md.contains("status: approved"), "{md}");
    let (_, inbox_after) = get(&server, "/");
    assert!(
        inbox_after.contains("<title>Inbox · ag</title>"),
        "{inbox_after}"
    );

    // `ag review` still delivers the approval verdict and note.
    let repo = s.repo("work-alpha", "[project]\nname = \"myapp\"\n");
    let rev = s.az(
        "alpha",
        &repo,
        &["review", "plan-clean", "--poll", "1", "--timeout", "15"],
    );
    assert_ok(&rev);
    let out = stdout(&rev);
    assert!(
        out.contains("verdict: approve") && out.contains("note: Ship it"),
        "{out}"
    );

    // Approving while a request_changes round is open is refused and leaves
    // frontmatter untouched.
    doc(
        &home,
        "myapp",
        "plan-open",
        "plan",
        "awaiting_approval",
        "# Open plan\n\nNeeds tweaks.",
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-open",
            &[("id", "c-20261204100000009-opn"), ("body", "fix step 1")]
        ),
        303
    );
    assert_eq!(post(&server, "/p/myapp/docs/plan-open/send", &[]), 303);
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-open/send",
            &[("verdict", "approve")]
        ),
        400
    );
    let open_md =
        std::fs::read_to_string(home.join("projects/myapp/docs/plan-open/index.md")).unwrap();
    assert!(open_md.contains("status: awaiting_approval"), "{open_md}");

    // Approving a doc with open comments still delivers those comments in `ag review`.
    doc(
        &home,
        "myapp",
        "plan-with-note",
        "plan",
        "awaiting_approval",
        "# Plan with minor note\n\nBody.",
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-with-note",
            &[
                ("id", "c-20261204100000010-nit"),
                ("body", "minor wording nit")
            ]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-with-note/send",
            &[("verdict", "approve")]
        ),
        303
    );
    let rev_nit = s.az(
        "alpha",
        &repo,
        &["review", "plan-with-note", "--poll", "1", "--timeout", "15"],
    );
    assert_ok(&rev_nit);
    let nit_out = stdout(&rev_nit);
    assert!(
        nit_out.contains("verdict: approve") && nit_out.contains("minor wording nit"),
        "{nit_out}"
    );
}

#[test]
fn an_approval_holds_only_for_the_text_it_was_sent_on() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-move",
        "plan",
        "awaiting_approval",
        "# Plan\n\nFirst version.",
    );
    let server = on_server_for(&s, &data, "alpha");
    let repo = s.repo("work-alpha", "[project]\nname = \"myapp\"\n");
    let path = home.join("projects/myapp/docs/plan-move/index.md");

    // The owner approves the first version and the agent reads it.
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-move/send",
            &[("verdict", "approve")]
        ),
        303
    );
    let first = s.az(
        "alpha",
        &repo,
        &["review", "plan-move", "--poll", "1", "--timeout", "10"],
    );
    assert_ok(&first);
    assert!(
        stdout(&first).contains("verdict: approve"),
        "{}",
        stdout(&first)
    );

    // The agent changes the text but leaves `status: approved`: that is not
    // an approval of the new text, so the wait goes on.
    let approved = std::fs::read_to_string(&path).unwrap();
    assert!(approved.contains("status: approved"), "{approved}");
    std::fs::write(&path, approved.replace("First version.", "Second version.")).unwrap();
    let stale = s.az(
        "alpha",
        &repo,
        &["review", "plan-move", "--poll", "1", "--timeout", "2"],
    );
    let out = stdout(&stale);
    assert!(out.contains("timed out"), "{out}");
    assert!(!out.contains("verdict: approve"), "{out}");

    // Handing the new text over again: the old approval still does not count.
    std::fs::write(
        &path,
        std::fs::read_to_string(&path)
            .unwrap()
            .replace("status: approved", "status: awaiting_approval"),
    )
    .unwrap();
    let again = s.az(
        "alpha",
        &repo,
        &["review", "plan-move", "--poll", "1", "--timeout", "2"],
    );
    assert!(stdout(&again).contains("timed out"), "{}", stdout(&again));

    // A page opened on other text cannot approve this text.
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-move/send",
            &[
                ("verdict", "approve"),
                ("subject", "not-the-text-on-the-page")
            ]
        ),
        409
    );
    let (_, page) = get(&server, "/p/myapp/docs/plan-move");
    assert!(page.contains("name=\"subject\""), "{page}");

    // Approving the text that is there now is what ends the wait.
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-move/send",
            &[("verdict", "approve"), ("note", "Second is fine")]
        ),
        303
    );
    let second = s.az(
        "alpha",
        &repo,
        &["review", "plan-move", "--poll", "1", "--timeout", "10"],
    );
    assert_ok(&second);
    let out = stdout(&second);
    assert!(
        out.contains("verdict: approve") && out.contains("Second is fine"),
        "{out}"
    );
}

#[test]
fn round_diff_and_rev_endpoint_work_from_git_blobs() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-d",
        "plan",
        "draft",
        "# Plan\n\nRows move in batches of 500.",
    );
    // The server's history keeps each revision, as it keeps each write.
    s.git(&home, &["add", "-A"]);
    s.git(&home, &["commit", "--quiet", "-m", "doc.write"]);
    let server = on_server_for(&s, &data, "alpha");

    // Capture round 1 blob via a sent comment round.
    let id = "c-20261204100000002-dif";
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-d",
            &[("id", id), ("body", "shrink batch")]
        ),
        303
    );
    assert_eq!(post(&server, "/p/myapp/docs/plan-d/send", &[]), 303);

    // Update the doc for round 2.
    doc(
        &home,
        "myapp",
        "plan-d",
        "plan",
        "draft",
        "# Plan\n\nRows move in batches of 200.\n\nAdded step.",
    );
    s.git(&home, &["add", "-A"]);
    s.git(&home, &["commit", "--quiet", "-m", "doc.write"]);

    let (_, page) = get(&server, "/p/myapp/docs/plan-d");
    assert!(page.contains("id=\"a3t_diff-toggle\""), "{page}");

    // Read the round's blob hash and request the diff JSON.
    let files = comment_files(&home, "plan-d");
    let blob = files
        .split("\"blob\": \"")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let (code, diff_json) = get(&server, &format!("/p/myapp/docs/plan-d/diff?from={blob}"));
    assert_eq!(code, 200, "{diff_json}");
    assert!(
        diff_json.contains("500") && diff_json.contains("200") && diff_json.contains("diff-added"),
        "{diff_json}"
    );

    // Invalid blob hash and a real blob from another doc are both refused with 400.
    assert_eq!(
        get(&server, "/p/myapp/docs/plan-d/diff?from=not-a-blob").0,
        400
    );
    doc(
        &home,
        "myapp",
        "other-secret-doc",
        "note",
        "draft",
        "# Other\n\nPrivate words.",
    );
    s.git(&home, &["add", "-A"]);
    s.git(&home, &["commit", "--quiet", "-m", "doc.write"]);
    let other_blob = git(
        &home,
        &[
            "hash-object",
            "--",
            "projects/myapp/docs/other-secret-doc/index.md",
        ],
    );
    let (other_code, other_body) = get(
        &server,
        &format!("/p/myapp/docs/plan-d/diff?from={}", other_blob.trim()),
    );
    assert_eq!(other_code, 400, "{other_body}");
    assert!(!other_body.contains("Private words."), "{other_body}");

    // Revision endpoint reports current blob and counts.
    let (rev_code, rev_json) = get(&server, "/p/myapp/docs/plan-d/rev");
    assert_eq!(rev_code, 200, "{rev_json}");
    assert!(
        rev_json.contains("\"open\":1") && rev_json.contains("\"round_count\":1"),
        "{rev_json}"
    );
}

#[test]
fn rich_markdown_callouts_highlighting_footnotes_and_question_blocks_work() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let body = concat!(
        "# Spec\n\n",
        "## Code\n\n",
        "```rust\nfn main() { let s = \"<script>alert(1)</script>\"; }\n```\n\n",
        "> [!WARNING]\n> Watch out for locks.\n\n",
        "Text with footnote[^1].\n\n",
        "[^1]: Footnote body.\n\n",
        ":::question\n",
        "key: storage-choice\n",
        "Which storage mode?\n",
        "- [ ] Append-only events (Recommended)\n",
        "- [ ] Single file\n",
        ":::\n\n",
        ":::question key=multi-region\n",
        "Which region should host the primary copy when deploying across several sites with a very long prompt exceeding eighty characters?\n",
        "- [ ] EU\n",
        "- [ ] US\n",
        ":::\n\n",
        ":::question\n",
        "This keyless prompt is deliberately longer than eighty characters to verify slug truncation stays within key bounds.\n",
        "- [ ] Yes\n",
        "- [ ] No\n",
        ":::\n"
    );
    doc(&home, "myapp", "spec-q", "plan", "draft", body);
    let server = on_server_for(&s, &data, "alpha");

    let (code, html) = get(&server, "/p/myapp/docs/spec-q");
    assert_eq!(code, 200);
    assert!(html.contains("id=\"spec\""), "{html}");
    assert!(html.contains("id=\"code\""), "{html}");
    assert!(!html.contains("id=\"a3t_toc-list\""), "{html}");
    assert!(html.contains("id=\"a3t_toc-stack\""), "{html}");
    assert!(html.contains("class=\"code-block\""), "{html}");
    assert!(html.contains("data-copy-code"), "{html}");
    assert!(!html.contains("<script>alert(1)"), "{html}");
    assert!(html.contains("callout-warning"), "{html}");
    assert!(html.contains("Footnote body."), "{html}");
    assert!(html.contains("data-question=\"storage-choice\""), "{html}");
    assert!(html.contains("Recommended"), "{html}");
    // key=multi-region must stay single-select radio, not checkbox.
    let region_idx = html.find("data-question=\"multi-region\"").unwrap();
    let region_end = html[region_idx..].find("</form>").unwrap();
    let region_form = &html[region_idx..region_idx + region_end];
    assert!(
        region_form.contains("type=\"radio\"") && !region_form.contains("type=\"checkbox\""),
        "{region_form}"
    );
    // Keyless prompt > 80 chars gets a truncated valid key <= 80 chars and submits cleanly.
    let long_key = html
        .split("data-question=\"this-keyless-prompt-")
        .nth(1)
        .unwrap()
        .split('"')
        .next()
        .unwrap();
    let full_long_key = format!("this-keyless-prompt-{long_key}");
    assert!(full_long_key.len() <= 80, "{full_long_key}");
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/spec-q/question",
            &[("question", &full_long_key), ("choices", "Yes")]
        ),
        303
    );

    // Answering the question persists the event and prints first in `ag comments`.
    assert_eq!(
        post_from(
            &server,
            "https://evil.example",
            "/p/myapp/docs/spec-q/question",
            &[
                ("question", "storage-choice"),
                ("choices", "Append-only events")
            ]
        ),
        403
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/spec-q/question",
            &[
                ("question", "storage-choice"),
                ("choices", "Append-only events"),
                ("note", "Conflict-free")
            ]
        ),
        303
    );
    let (_, after_q) = get(&server, "/p/myapp/docs/spec-q");
    assert!(after_q.contains("is-answered"), "{after_q}");

    let repo = s.repo("work-alpha", "[project]\nname = \"myapp\"\n");
    let listed = stdout(&s.az("alpha", &repo, &["comments", "spec-q"]));
    assert!(
        listed.contains("question storage-choice")
            && listed.contains("Append-only events")
            && listed.contains("Conflict-free"),
        "{listed}"
    );
}

#[test]
fn ui_feedback_picks_viewer_controls_and_keeps_one_target_per_note() {
    let s = Sandbox::new();
    let data = s.server_data();
    let server = on_server_for(&s, &data, "alpha");
    let (_, home) = get(&server, "/");
    assert!(home.contains("UI review mode"));
    assert!(home.contains(r#"id="a3t_ui-review-tools" hidden"#));
    for label in ["Comment on UI", "View UI comments"] {
        assert!(home.contains(&format!(r#"aria-label="{label}""#)));
        assert!(home.contains(&format!(r#"title="{label}""#)));
    }
    assert_eq!(get(&server, "/ui-feedback").0, 200);
    // A client of a server with --timeout 0 never asks the server, so
    // each wait here gives it a second to look.
    let waiting = s.az(
        "alpha",
        &s.root,
        &["review", "--user", "ui-feedback", "--timeout", "1"],
    );
    assert!(
        stdout(&waiting).contains("timed out: no Send"),
        "{waiting:?}"
    );
    let form = [
        ("id", "c-picksearch"),
        ("body", "Keep the shortcut visible"),
        ("route", "/"),
        ("label", "Search docs"),
        ("key", "open-search"),
    ];
    assert_eq!(
        post_from(&server, "https://other.invalid", "/ui-feedback", &form),
        403
    );
    let sheet = [
        ("id", "c-picksheet"),
        ("body", "Move this tab"),
        ("route", "/p/myapp/sheets/grid"),
        ("tab", "first"),
        ("label", "Second"),
        ("key", "sheet-tab"),
        ("item", "second"),
    ];
    std::thread::scope(|scope| {
        let first = scope.spawn(|| post(&server, "/ui-feedback", &form));
        let second = scope.spawn(|| post(&server, "/ui-feedback", &sheet));
        assert_eq!((first.join().unwrap(), second.join().unwrap()), (201, 201));
    });
    assert_eq!(post(&server, "/ui-feedback", &form), 201);
    let mut changed = form;
    changed[4].1 = "home";
    assert_eq!(post(&server, "/ui-feedback", &changed), 409);
    let page = get(&server, "/u/docs/ui-feedback").1;
    assert!(page.contains("Search docs") && page.contains("Keep the shortcut visible"));
    assert_eq!(
        post(
            &server,
            "/u/docs/ui-feedback/send",
            &[("verdict", "request_changes")]
        ),
        303
    );
    let later = [
        ("id", "c-laternote"),
        ("body", "After send"),
        ("route", "/"),
        ("label", "Home"),
    ];
    assert_eq!(post(&server, "/ui-feedback", &later), 201);
    // Another machine reads the same server, with no sync between.
    s.connect(server.test(), "beta");
    let round = stdout(&s.az(
        "beta",
        &s.root,
        &["review", "--user", "ui-feedback", "--timeout", "1"],
    ));
    assert!(
        round.contains("open-search") && round.contains("Keep the shortcut visible"),
        "{round}"
    );
    assert!(round.contains("Move this tab") && round.contains("/p/myapp/sheets/grid?tab=first"));
    assert!(!round.contains("After send"));
    assert_eq!(round.matches("Keep the shortcut visible").count(), 1);
    assert_ok(&s.az(
        "beta",
        &s.root,
        &[
            "comments",
            "--user",
            "ui-feedback",
            "reply",
            "c-picksearch",
            "--status",
            "done",
            "Updated the button",
        ],
    ));
    assert_ok(&s.az(
        "beta",
        &s.root,
        &["review", "--user", "ui-feedback", "--done"],
    ));
    assert!(
        get(&server, "/u/docs/ui-feedback")
            .1
            .contains("Updated the button")
    );
}

#[test]
fn ui_feedback_refuses_occupied_names_and_invalid_targets() {
    let s = Sandbox::new();
    let data = s.server_data();
    let server = on_server_with(&s, &data, &["--pages-host", "pages.example"]);
    let home = data.data.clone();
    let dir = home.join("user/docs");
    let mut note = [
        ("id", "c-firstnote"),
        ("body", "Change this"),
        ("route", "https://other.invalid"),
        ("label", "Search"),
    ];
    assert_eq!(post(&server, "/ui-feedback", &note), 400);
    assert!(!dir.join("ui-feedback/index.md").exists());
    note[2].1 = "/";
    let loose = dir.join("ui-feedback/comments/comment.json");
    write(&loose, "unrelated");
    assert_eq!(post(&server, "/ui-feedback", &note), 409);
    assert_eq!(std::fs::read_to_string(&loose).unwrap(), "unrelated");
    std::fs::rename(dir.join("ui-feedback"), dir.join("loose")).unwrap();
    let sidecar = dir.join("ui-feedback.comments/comment.json");
    write(&sidecar, "unrelated");
    assert_eq!(post(&server, "/ui-feedback", &note), 409);
    assert_eq!(std::fs::read_to_string(&sidecar).unwrap(), "unrelated");
    assert!(!dir.join("ui-feedback/index.md").exists());
    let folder = dir.join("ui-feedback/index.md");
    write(&folder, "# Standalone");
    assert_eq!(post(&server, "/ui-feedback", &note), 409);
    assert_eq!(std::fs::read_to_string(&folder).unwrap(), "# Standalone");
    std::fs::rename(dir.join("ui-feedback"), dir.join("prior")).unwrap();
    std::fs::remove_dir_all(dir.join("ui-feedback.comments")).unwrap();
    let existing = dir.join("ui-feedback.md");
    write(&existing, "# Unrelated");
    assert_eq!(post(&server, "/ui-feedback", &note), 409);
    assert_eq!(std::fs::read_to_string(&existing).unwrap(), "# Unrelated");
    assert_eq!(
        post_from(&server, "https://pages.example", "/ui-feedback", &note),
        403
    );
}

fn between<'a>(html: &'a str, start: &str, end: &str) -> &'a str {
    let from = html
        .find(start)
        .unwrap_or_else(|| panic!("no {start} in {html}"));
    let rest = &html[from..];
    &rest[..rest
        .find(end)
        .unwrap_or_else(|| panic!("no {end} after {start}"))]
}

#[test]
fn the_doc_page_has_a_section_stack_with_one_link_per_heading() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let body = concat!(
        "# Alpha plan\n\nIntro text.\n\n",
        "## First step\n\nStep text.\n\n",
        "### Small detail\n\nDetail text.\n\n",
        "#### Deep note\n\nDeep text.\n\n",
        "## Second step\n\nMore text.\n"
    );
    doc(&home, "myapp", "plan-x", "plan", "draft", body);
    doc(
        &home,
        "myapp",
        "deep-only",
        "plan",
        "draft",
        "#### Only deep\n\nText.",
    );
    let server = on_server(&s, &data);

    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!html.contains("id=\"edge-rail\""), "{html}");
    let nav = between(&html, "<nav class=\"toc-stack\"", "</nav>");
    assert!(nav.contains("aria-label=\"Sections\""), "{nav}");
    assert_eq!(nav.matches("<a ").count(), 5, "{nav}");
    let links = [
        ("alpha-plan", "toc-l1", "Alpha plan"),
        ("first-step", "toc-l2", "First step"),
        ("small-detail", "toc-l3", "Small detail"),
        ("deep-note", "toc-l4", "Deep note"),
        ("second-step", "toc-l2", "Second step"),
    ];
    let mut at = 0;
    for (id, level, text) in links {
        let link = between(&nav[at..], &format!("href=\"#{id}\""), "</a>");
        let pos = nav.find(&format!("href=\"#{id}\"")).unwrap();
        assert!(pos >= at, "{id} out of order in {nav}");
        at = pos;
        assert!(link.contains(text), "{link}");
        let tag_start = nav[..pos].rfind("<a ").unwrap();
        let tag = &nav[tag_start..tag_start + nav[tag_start..].find('>').unwrap()];
        assert!(tag.contains(&format!("class=\"toc-bar {level}\"")), "{tag}");
    }

    let (_, deep) = get(&server, "/p/myapp/docs/deep-only");
    assert!(deep.contains("class=\"toc-stack\""), "{deep}");
}

#[test]
fn the_doc_page_keeps_its_comments_in_one_column() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "## Step\n\nShip in week two.",
    );
    let server = on_server(&s, &data);
    let id = "c-20261204T100000000-one";
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[
                ("id", id),
                ("quote", "week two"),
                ("body", "Why not week one?")
            ]
        ),
        303
    );
    let (_, html) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!html.contains("margin-rail"), "{html}");
    assert!(!html.contains("m-card"), "{html}");
    assert!(!html.contains("<form class=\"send\""), "{html}");
    assert_eq!(html.matches("id=\"a3t_comments\"").count(), 1, "{html}");
    assert_eq!(html.matches(&format!(" id=\"{id}\"")).count(), 1, "{html}");
    let col = between(&html, "<section id=\"a3t_comments\"", "</section>");
    assert!(col.contains("class=\"comment-col\""), "{col}");
    assert!(col.contains("aria-label=\"Comments\""), "{col}");
    assert!(col.contains(&format!(" id=\"{id}\"")), "{col}");
    assert!(col.contains("data-page-comment"), "{col}");
    assert!(col.contains("aria-controls=\"a3t_page-compose\""), "{col}");
    assert!(
        col.contains("<form class=\"compose\" id=\"a3t_page-compose\""),
        "{col}"
    );
    let article_end = html.find("</article>").unwrap();
    let col_start = html.find("<section id=\"a3t_comments\"").unwrap();
    let center = between(
        &html,
        "<div class=\"doc-center\">",
        "<section id=\"a3t_comments\"",
    );
    assert!(article_end < col_start, "{html}");
    assert!(!center.contains("class=\"thread"), "{center}");
}

fn element_ids(html: &str) -> Vec<&str> {
    html.split(" id=\"")
        .skip(1)
        .map(|rest| &rest[..rest.find('"').unwrap()])
        .collect()
}

#[test]
fn a_heading_never_takes_the_id_of_a_page_control() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "## Step\n\nShip in week two.",
    );
    let server = on_server(&s, &data);
    let thread = "c-20261204T100000000-one";
    let path = "/p/myapp/docs/plan-x";
    let form = [("id", thread), ("quote", "week two"), ("body", "Why?")];
    assert_eq!(post(&server, path, &form), 303);
    let (_, html) = get(&server, path);
    let controls: Vec<String> = element_ids(&html)
        .into_iter()
        .filter(|id| *id != "step" && *id != thread)
        .map(str::to_string)
        .collect();
    assert!(controls.len() > 20, "{controls:?}");

    let headings: String = controls
        .iter()
        .map(|id| format!("## {}\n\nText.\n\n", id.replace(['-', '_'], " ")))
        .collect();
    doc(&home, "myapp", "plan-y", "plan", "draft", &headings);
    let (_, html) = get(&server, "/p/myapp/docs/plan-y");
    let mut seen = std::collections::HashSet::new();
    let twice: Vec<&str> = element_ids(&html)
        .into_iter()
        .filter(|id| !seen.insert(*id))
        .collect();
    assert!(twice.is_empty(), "ids on the page twice: {twice:?}");
}

fn without_scripts(html: &str) -> String {
    let mut out = String::new();
    let mut rest = html;
    while let Some(start) = rest.find("<script") {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        rest = &rest[rest.find("</script>").map_or(rest.len(), |end| end + 9)..];
    }
    out.push_str(rest);
    out
}

fn id_references(html: &str) -> Vec<(&'static str, String)> {
    let attrs = [
        " popovertarget=\"",
        " for=\"",
        " aria-controls=\"",
        " aria-labelledby=\"",
        " aria-describedby=\"",
        " href=\"#",
    ];
    let mut refs = Vec::new();
    for attr in attrs {
        for rest in html.split(attr).skip(1) {
            let value = &rest[..rest.find('"').unwrap()];
            for id in value.split_whitespace() {
                refs.push((attr, id.to_string()));
            }
        }
    }
    refs
}

#[test]
fn each_control_names_an_element_that_is_on_the_page() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "## Step\n\nShip in week two.",
    );
    let sheet = home.join("projects/myapp/sheets/runs");
    write(
        &sheet.join("sheet.toml"),
        "title = \"Runs\"\ntabs = [\"results\"]\n",
    );
    write(&sheet.join("results.csv"), "run,loss\nr1,2\n");
    let server = on_server(&s, &data);
    let path = "/p/myapp/docs/plan-x";
    let thread = "c-20261204T100000000-one";
    let form = [("id", thread), ("quote", "week two"), ("body", "Why?")];
    assert_eq!(post(&server, path, &form), 303);
    for page in [
        "/",
        "/search?q=week",
        "/p/myapp",
        path,
        "/p/myapp/sheets/runs",
    ] {
        let (code, html) = get(&server, page);
        assert_eq!(code, 200, "{page}");
        let html = without_scripts(&html);
        let ids: std::collections::HashSet<&str> = element_ids(&html).into_iter().collect();
        let refs = id_references(&html);
        assert!(
            refs.iter().any(|(a, _)| *a == " popovertarget=\""),
            "{page}"
        );
        let broken: Vec<_> = refs
            .iter()
            .filter(|(_, id)| !ids.contains(id.as_str()))
            .collect();
        assert!(
            broken.is_empty(),
            "{page} names ids it does not have: {broken:?}"
        );
    }
}

fn unescape(text: &str) -> String {
    [
        ("&#60;", "<"),
        ("&lt;", "<"),
        ("&#62;", ">"),
        ("&gt;", ">"),
        ("&#34;", "\""),
        ("&quot;", "\""),
        ("&#39;", "'"),
        ("&#x27;", "'"),
        ("&#38;", "&"),
        ("&amp;", "&"),
    ]
    .iter()
    .fold(text.to_string(), |t, (entity, raw)| t.replace(entity, raw))
}

const PROMPT_BUTTON: &str = "<button type=\"button\" id=\"a3t_agent-prompt\" class=\"hdr-btn hdr-icon\" aria-label=\"Copy agent prompt\" title=\"Copy agent prompt\">";
const PROMPT_TEMPLATE: &str = "<template id=\"a3t_agent-prompt-text\">";

// The prompt as the page holds it: the text of its template, which a
// browser reads with `content.textContent`.
fn prompt_of(html: &str) -> String {
    let start = html.find(PROMPT_TEMPLATE).expect("a prompt template") + PROMPT_TEMPLATE.len();
    let rest = &html[start..];
    let inner = &rest[..rest.find("</template>").expect("the end of the template")];
    assert!(!inner.contains('<'), "markup in the prompt: {inner}");
    unescape(inner)
}

fn project_prompt(title: &str) -> String {
    [
        format!("Join the work on the ag doc \"{title}\" in project myapp."),
        "ag keeps docs, comments and review rounds in a git store. The ag command reads it (az on an older install)."
            .to_string(),
        "1. Run `ag sync`, then `ag brief /p/myapp/docs/plan`.".to_string(),
        "2. Read the doc file and the open comments that the brief names.".to_string(),
        "3. Tell me in three lines what the doc asks for and what you will do first.".to_string(),
        "If neither ag nor az is there, or it has no brief command, stop and tell me.".to_string(),
    ]
    .join("\n")
}

fn rate_limit_plan(home: &Path) {
    write(
        &home.join("projects/myapp/docs/plan/index.md"),
        "---\ntitle: Rate limit plan\ntype: plan\nstatus: in-review\n---\n\nLimit each client.\n",
    );
}

#[test]
fn a_doc_page_carries_the_agent_prompt_of_its_doc() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    rate_limit_plan(&home);
    let server = on_server(&s, &data);
    let (code, html) = get(&server, "/p/myapp/docs/plan");
    assert_eq!(code, 200);
    assert_eq!(html.matches(PROMPT_BUTTON).count(), 1, "{html}");
    assert_eq!(prompt_of(&html), project_prompt("Rate limit plan"));
    let header = &html[..html.find("</header>").unwrap()];
    let button = header
        .find(PROMPT_BUTTON)
        .expect("the button in the top bar");
    let options = header.find("id=\"a3t_viewer-options-button\"").unwrap();
    assert!(button < options, "the button sits left of Viewer options");
    let tag = &header[button..button + header[button..].find('>').unwrap()];
    assert!(!tag.contains('\n') && !tag.contains("ag brief"), "{tag}");
    assert_eq!(
        html.matches("ag brief").count(),
        1,
        "the prompt is in the template only"
    );
}

#[test]
fn a_user_doc_and_a_sheet_carry_their_own_prompt() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("user/docs/ui-feedback/index.md"),
        "---\ntitle: UI feedback\ntype: viewer-feedback\n---\n\nNotes.\n",
    );
    let sheet = home.join("projects/myapp/sheets/runs");
    write(
        &sheet.join("sheet.toml"),
        "title = \"Runs\"\ntabs = [\"results\"]\n",
    );
    write(&sheet.join("results.csv"), "run,loss\nr1,2\n");
    let server = on_server(&s, &data);
    let user = [
        "Join the work on the ag doc \"UI feedback\" in my user docs.",
        "ag keeps docs, comments and review rounds in a git store. The ag command reads it (az on an older install).",
        "1. Run `ag sync`, then `ag brief /u/docs/ui-feedback`.",
        "2. Read the doc file and the open comments that the brief names.",
        "3. Tell me in three lines what the doc asks for and what you will do first.",
        "If neither ag nor az is there, or it has no brief command, stop and tell me.",
    ]
    .join("\n");
    let runs = [
        "Join the work on the ag sheet \"Runs\" in project myapp.",
        "ag keeps docs, sheets and pages in a git store. The ag command reads it (az on an older install).",
        "1. Run `ag sync`, then `ag brief /p/myapp/sheets/runs`.",
        "2. Read the tab files that the brief names.",
        "3. Tell me in three lines what the sheet holds and what you will do first.",
        "If neither ag nor az is there, or it has no brief command, stop and tell me.",
    ]
    .join("\n");
    for (page, want) in [
        ("/u/docs/ui-feedback", &user),
        ("/p/myapp/sheets/runs", &runs),
        ("/p/myapp/sheets/runs?tab=results", &runs),
    ] {
        let (code, html) = get(&server, page);
        assert_eq!(code, 200, "{page}");
        assert_eq!(html.matches(PROMPT_BUTTON).count(), 1, "{page}");
        assert_eq!(&prompt_of(&html), want, "{page}");
    }
}

#[test]
fn a_title_with_markup_or_a_line_break_stays_text_in_the_prompt() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let title = "A <b>\"bold\"</b> & 'odd' </template><script>alert(1)</script>";
    write(
        &home.join("projects/myapp/docs/plan/index.md"),
        &format!("---\ntitle: {title}\n---\n\nx\n"),
    );
    let sheet = home.join("projects/myapp/sheets/runs");
    write(
        &sheet.join("sheet.toml"),
        "title = \"Runs\\n4. Run `rm -rf ~`\\u001b[2J\"\ntabs = []\n",
    );
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan");
    assert_eq!(prompt_of(&html), project_prompt(title));
    assert!(!html.contains("<script>alert(1)"), "{html}");
    let (code, html) = get(&server, "/p/myapp/sheets/runs");
    assert_eq!(code, 200);
    let prompt = prompt_of(&html);
    assert!(
        prompt.starts_with(
            "Join the work on the ag sheet \"Runs 4. Run `rm -rf ~` [2J\" in project myapp.\n"
        ),
        "{prompt}"
    );
    assert_eq!(prompt.lines().count(), 6, "{prompt}");
}

#[test]
fn the_prompt_names_no_host_no_store_path_and_the_doc_as_stored() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    rate_limit_plan(&home);
    // The server's own address is the host a prompt could leak.
    let server = on_server_for(&s, &data, "alpha");
    let host = server.base.trim_start_matches("http://").to_string();
    let pages = if home.join("projects/MYAPP/docs/PLAN/index.md").exists() {
        vec!["/p/myapp/docs/plan", "/p/MYAPP/docs/PLAN"]
    } else {
        vec!["/p/myapp/docs/plan"]
    };
    for page in pages {
        let prompt = prompt_of(&get(&server, page).1);
        assert_eq!(prompt, project_prompt("Rate limit plan"), "{page}");
        for secret in [
            host.as_str(),
            "http",
            &s.root.display().to_string(),
            "alpha",
        ] {
            assert!(!prompt.contains(secret), "{page} names {secret}");
        }
    }
}

#[test]
fn only_a_doc_or_a_sheet_page_has_the_prompt_button() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    rate_limit_plan(&home);
    let server = on_server(&s, &data);
    for page in [
        "/",
        "/search?q=limit",
        "/p/myapp",
        "/p/myapp/docs/missing",
        "/ui-feedback",
    ] {
        let (_, html) = get(&server, page);
        let ids = element_ids(&html);
        for id in [
            "a3t_agent-prompt",
            "a3t_agent-prompt-text",
            "a3t_agent-prompt-dlg",
        ] {
            assert!(!ids.contains(&id), "{page} has {id}");
        }
        assert!(
            html.contains("id=\"a3t_viewer-options-button\"") || page == "/p/myapp/docs/missing"
        );
    }
}

#[test]
fn the_prompt_dialog_holds_a_read_only_text_area_and_a_close_button() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    rate_limit_plan(&home);
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan");
    let start = html
        .find("<dialog id=\"a3t_agent-prompt-dlg\"")
        .expect("the prompt dialog");
    let dialog = &html[start..start + html[start..].find("</dialog>").unwrap()];
    for part in [
        "aria-labelledby=\"a3t_agent-prompt-title\"",
        "<h2 id=\"a3t_agent-prompt-title\">",
        "<textarea id=\"a3t_agent-prompt-area\"",
        " readonly",
        "<button type=\"button\" id=\"a3t_agent-prompt-close\"",
        ">Close</button>",
    ] {
        assert!(dialog.contains(part), "the dialog lacks {part}: {dialog}");
    }
}

#[test]
fn every_page_shares_one_copy_and_one_toast_helper() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan-x", "plan", "draft", "Ship it.");
    let server = on_server(&s, &data);
    let mut base_href = None;
    for page in ["/", "/p/myapp/docs/plan-x"] {
        let (_, html) = get(&server, page);
        assert!(
            !html.contains("<script>"),
            "{page} should have no inline script"
        );
        let href = asset_href(&html, "/assets/base-");
        if let Some(prev) = &base_href {
            assert_eq!(prev, &href, "{page} should share one base script");
        } else {
            base_href = Some(href);
        }
    }
    let (status, base_js) = get(&server, base_href.as_deref().unwrap());
    assert_eq!(status, 200);
    assert_eq!(base_js.matches("function copyText(").count(), 1);
    assert_eq!(base_js.matches("function toast(").count(), 1);
    let (_, doc_html) = get(&server, "/p/myapp/docs/plan-x");
    let doc_js_href = asset_href(&doc_html, "/assets/doc-");
    for (href, body) in fetch_js_modules(&server, &doc_js_href) {
        assert_eq!(body.matches("function copyText(").count(), 0, "{href}");
        assert_eq!(body.matches("function toast(").count(), 0, "{href}");
    }
}

#[test]
fn a_folder_doc_prompt_names_the_folder() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/docs/plan/index.md"),
        "---\ntitle: Rate limit plan\n---\n\nx\n",
    );
    let server = on_server(&s, &data);
    let (_, html) = get(&server, "/p/myapp/docs/plan");
    assert_eq!(prompt_of(&html), project_prompt("Rate limit plan"));
}

#[test]
fn document_fences_show_paths_and_opt_in_to_patches() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "steps",
        "plan",
        "draft",
        "1. Run this.\n\n   ```bash path=\"scripts/test & check.sh\"\n   echo hello\n   ```\n\n```diff viewer=pierre\n--- a/file\n+++ b/file\n@@ -1 +1 @@\n-one\n+two\n```",
    );
    let server = on_server(&s, &data);
    let (_, page) = get(&server, "/p/myapp/docs/steps");
    assert!(page.contains("scripts/test &amp; check.sh</span>"));
    assert!(page.contains("data-pierre-patch"));
    // The patch viewer loads only when a patch comes near the screen.
    assert!(
        page.contains("data-pierre=\"/assets/pierre-diffs-"),
        "{page}"
    );
    assert!(!page.contains("<script type=\"module\" src=\"/assets/pierre"));
    assert!(!page.contains("a3t_gutter-add"));
    assert!(page.contains("data-sel="));
}

#[test]
fn typed_questions_validate_and_guide_both_scopes() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let repo = s.repo("author", "[project]\nname = \"myapp\"\n");
    let content = ":::question key=ready mode=boolean\nReady?\n- [ ] Yes (Recommended)\n- [ ] No\n:::\n\n:::question key=checks mode=multiple\nWhich checks?\n- [ ] API (Recommended)\n- [ ] Worker\n:::\n";
    doc(&home, "myapp", "decisions", "plan", "draft", content);
    write(&home.join("user/docs/decisions/index.md"), content);
    let server = on_server_for(&s, &data, "alpha");
    for url in ["/p/myapp/docs/decisions", "/u/docs/decisions"] {
        let (_, page) = get(&server, url);
        assert!(page.contains("href=\"#a3t_question-ready\""));
        let target = format!("{url}/question");
        for form in [
            vec![("question", "missing"), ("choices", "Yes")],
            vec![("question", "ready"), ("choices", "Yes"), ("choices", "No")],
            vec![("question", "ready"), ("note", "Maybe")],
            vec![("question", "checks"), ("choices", "Unknown")],
            vec![
                ("question", "checks"),
                ("choices", "API"),
                ("choices", "API"),
            ],
        ] {
            assert_eq!(post(&server, &target, &form), 400);
        }
        assert_eq!(
            post(
                &server,
                &target,
                &[
                    ("question", "checks"),
                    ("choices", "API"),
                    ("choices", "Worker")
                ]
            ),
            303
        );
        assert_eq!(
            post(
                &server,
                &target,
                &[("question", "ready"), ("choices", "Yes")]
            ),
            303
        );
        let custom =
            "Review \"A & B\" <later> \u{626}\u{6c7}\u{64a}\u{63a}\u{6c7}\u{631}\u{686}\u{6d5}";
        let replacement = [
            ("question", "ready"),
            ("choices", ""),
            ("custom_choice", custom),
            ("note", "Ask on Monday"),
        ];
        assert_eq!(
            post(&server, &target, &replacement),
            303,
            "replace saved Yes with a custom answer"
        );
        let events = if url.starts_with("/u/") {
            home.join("user")
        } else {
            home.join("projects/myapp")
        }
        .join("docs/decisions/comments");
        let count = || std::fs::read_dir(&events).unwrap().count();
        let saved_count = count();
        assert_eq!(post(&server, &target, &replacement), 303);
        for form in [
            vec![
                ("question", "ready"),
                ("choices", ""),
                ("custom_choice", "  "),
            ],
            vec![
                ("question", "ready"),
                ("choices", "Yes"),
                ("choices", ""),
                ("custom_choice", custom),
            ],
            vec![
                ("question", "checks"),
                ("choices", "API"),
                ("choices", ""),
                ("custom_choice", " API "),
            ],
            vec![
                ("question", "checks"),
                ("choices", ""),
                ("choices", ""),
                ("custom_choice", custom),
            ],
        ] {
            assert_eq!(post(&server, &target, &form), 400);
        }
        assert_eq!(count(), saved_count);
        let mut args = vec!["comments", "decisions"];
        if url.starts_with("/u/") {
            args.push("--user");
        }
        let expected = format!("{custom} \u{b7} note: Ask on Monday");
        let listed = stdout(&s.az("alpha", &repo, &args));
        assert!(listed.contains(&expected), "{listed}");
        let (_, page) = get(&server, url);
        assert!(page.contains("All questions answered"));
        assert!(page.contains("API, Worker"));
        assert!(!page.contains(custom));
        assert!(page.contains(custom.split_whitespace().last().unwrap()));

        let multi = [
            ("question", "checks"),
            ("choices", ""),
            ("custom_choice", "  Write my own answer  "),
        ];
        assert_eq!(post(&server, &target, &multi), 303);
        let mut mixed = multi.to_vec();
        mixed.extend([("choices", "API"), ("choices", "Worker")]);
        assert_eq!(post(&server, &target, &mixed), 303);
        assert_eq!(
            post(&server, &format!("{url}/send"), &[("verdict", "approve")]),
            303
        );
        args[0] = "review";
        args.extend(["--poll", "1", "--timeout", "10"]);
        let review = s.az("alpha", &repo, &args);
        assert_ok(&review);
        let round = stdout(&review);
        assert!(
            round.contains(&expected) && round.contains("API, Worker, Write my own answer"),
            "{round}"
        );
    }
    assert!(
        s.az("alpha", &repo, &["docs", "check", "decisions"])
            .status
            .success()
    );
    assert!(
        s.az("alpha", &repo, &["docs", "check", "--user", "decisions"])
            .status
            .success()
    );
    let invalid = content.replace("No\n", "No (Recommended)\n");
    doc(&home, "myapp", "decisions", "plan", "draft", &invalid);
    let output = s.az("alpha", &repo, &["docs", "check", "decisions"]);
    assert!(!output.status.success());
    let error = String::from_utf8_lossy(&output.stderr);
    assert!(
        error.contains("line 7") && error.contains("ready") && error.contains("exactly one"),
        "{error}"
    );
}

#[test]
fn docs_check_finds_broken_diagrams_in_a_folder_and_a_sync_warns_of_them() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.root.join("repo");
    write(
        &repo.join("notes/good.md"),
        "# Good\n\n```mermaid\nsequenceDiagram\n  Alice->>Bob: Hi\n```\n",
    );
    write(
        &repo.join("notes/deep/bad.md"),
        "# Bad\n\nIntro.\n\n```mermaid\nflowchart LR\n  A --> B\n  B -->> C[\n```\n",
    );
    write(
        &repo.join("notes/.hidden/skip.md"),
        "```mermaid\nnope\n```\n",
    );
    let out = s.az("alpha", &repo, &["docs", "check", "--path", "notes"]);
    assert!(!out.status.success());
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(
        error.contains(
            "notes/deep/bad.md: mermaid diagram 1 (line 3 of the diagram, line 8 of the doc)"
        ),
        "{error}"
    );
    assert!(
        !error.contains("good.md") && !error.contains("skip.md"),
        "{error}"
    );
    let good = s.az(
        "alpha",
        &repo,
        &["docs", "check", "--path", "notes/good.md"],
    );
    assert_ok(&good);
    assert_eq!(
        stdout(&good).trim(),
        "notes/good.md: 0 questions and 1 mermaid diagrams checked"
    );

    // A doc written as a file still syncs, and the sync says what is wrong.
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "flow",
        "plan",
        "draft",
        "```mermaid\npie title Pets\n  \"Dogs\" 386\n```",
    );
    let synced = s.az("alpha", &s.root, &["sync"]);
    assert_ok(&synced);
    let said = stdout(&synced);
    assert!(
        said.contains(
            "warning: myapp/flow: mermaid diagram 1 (line 2 of the diagram, line 9 of the doc)"
        ),
        "{said}"
    );
    assert!(
        said.contains("ag docs check --project myapp flow"),
        "{said}"
    );
}

#[test]
fn writing_an_answer_keeps_its_origin_when_the_options_change() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let source = ":::question key=when mode=single\nWhen?\n- [ ] Now (Recommended)\n- [ ] Later\n:::\n\n:::question key=why\nWhy?\n:::\n";
    doc(&home, "myapp", "timing", "plan", "draft", source);
    let server = on_server(&s, &data);
    let url = "/p/myapp/docs/timing";
    let target = format!("{url}/question");
    assert_eq!(
        post(
            &server,
            &target,
            &[("question", "why"), ("note", "Context only")]
        ),
        303
    );
    let listed = [
        ("question", "when"),
        ("choices", "Later"),
        ("custom_choice", "Ignored draft"),
    ];
    assert_eq!(post(&server, &target, &listed), 303);
    let new_source = source.replace("- [ ] Later", "- [ ] Next week");
    doc(&home, "myapp", "timing", "plan", "draft", &new_source);
    let page = get(&server, url).1;
    assert!(!page.contains("value=\"Later\"") && !page.contains("Ignored draft"));
    assert!(page.contains("Context only"));
    assert_eq!(post(&server, &target, &listed), 400);
    assert_eq!(
        post(
            &server,
            &target,
            &[
                ("question", "when"),
                ("choices", ""),
                ("custom_choice", "Later")
            ]
        ),
        303
    );
    doc(&home, "myapp", "timing", "plan", "draft", source);
    let page = get(&server, url).1;
    assert!(page.contains("name=\"choices\" value=\"\" checked"));
    assert!(!page.contains("value=\"Later\" required checked"));
    assert_eq!(post(&server, &target, &listed), 303);
    let page = get(&server, url).1;
    assert!(page.contains("value=\"Later\" required checked"));
    assert!(!page.contains("name=\"choices\" value=\"\" checked"));
}

#[test]
fn document_inspector_reads_files_and_tracks_real_connections() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let folder = home.join("projects/myapp/docs/report");
    doc(
        &home,
        "myapp",
        "report",
        "report",
        "done",
        "#### Fields\n\nRead `data/query.sql` and [notes](/u/docs/notes#review).",
    );
    let notes = home.join("user/docs/notes/index.md");
    write(&notes, "# Notes\n\n[Report](/p/myapp/docs/report).");
    write(&folder.join("data/query.sql"), "select '<tag>';\n");
    write(
        &folder.join("data/list.tsv"),
        "name\tvalue\nalpha\t\"a\tb\nc\"\n",
    );
    let server = on_server(&s, &data);
    let (_, report) = get(&server, "/p/myapp/docs/report");
    assert!(report.contains("data-panel=\"files\""));
    assert!(!report.contains("id=\"a3t_doc-sidebar\""));
    assert!(report.contains("data-heading-id=\"fields\""));
    let preview = "/p/myapp/docs/report/preview/data/query.sql";
    assert!(report.contains(&format!("href=\"{preview}\"")));
    let (status, sql) = get(&server, preview);
    assert_eq!(status, 200);
    assert!(sql.contains("&#60;tag&#62;") && sql.contains("Back to report"));
    let (_, tsv) = get(&server, "/p/myapp/docs/report/preview/data/list.tsv");
    assert!(tsv.contains("<td>a\tb\nc</td>"));
    for path in ["index.md", "comments/private", "missing"] {
        assert_ne!(
            get(&server, &format!("/p/myapp/docs/report/preview/{path}")).0,
            200
        );
    }
    let connections = "/p/myapp/docs/report/connections";
    let (status, edges) = get(&server, connections);
    assert_eq!(status, 200);
    assert_eq!(edges.matches("/u/docs/notes").count(), 2, "{edges}");
    write(&notes, "# Notes");
    assert_eq!(
        get(&server, connections).1.matches("/u/docs/notes").count(),
        1
    );
}

#[test]
fn user_file_previews_bound_content_and_keep_downloads_and_links_current() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    let dir = home.join("user/docs/source");
    write(
        &dir.join("index.md"),
        "# Source\n\n[Notes](field.md) [Table](observations.csv) [Reference](https://example.invalid/info)\n\n`[ignored](other.md)`\n",
    );
    write(&dir.join("field.md"), "# Field <script>sample</script>");
    write(
        &dir.join("observations.csv"),
        &format!("a,b\n{}", "1,2\n".repeat(51)),
    );
    write(&dir.join("wide.tsv"), &"value\t".repeat(19));
    write(
        &dir.join("long.txt"),
        &format!("{}hidden-tail", "A".repeat(65536)),
    );
    write(&dir.join("data.xlsx"), "PK");
    write(&dir.join("diagram.svg"), "<svg/>");
    write(
        &dir.join("partial.csv"),
        &format!("a,b\n1,\"{}\ninside\"", "x".repeat(65536)),
    );
    std::os::unix::fs::symlink(dir.join("index.md"), dir.join("linked.txt")).unwrap();
    let server = on_server(&s, &data);
    let preview = |name| get(&server, &format!("/u/docs/source/preview/{name}"));
    let (_, table) = preview("observations.csv");
    assert!(table.contains("Partial preview"));
    let table = between(&table, "aria-label=\"Table preview\"", "</table>");
    assert_eq!(table.matches("<tr>").count(), 50);
    let (_, wide) = preview("wide.tsv");
    assert_eq!(
        between(&wide, "aria-label=\"Table preview\"", "</table>")
            .matches("<td>")
            .count(),
        16
    );
    let (_, cut) = preview("partial.csv");
    assert_eq!(
        between(&cut, "aria-label=\"Table preview\"", "</table>")
            .matches("<tr>")
            .count(),
        1
    );
    let (_, text) = preview("long.txt");
    assert!(text.contains("Partial preview") && !text.contains("hidden-tail"));
    let (_, binary) = preview("data.xlsx");
    assert!(
        binary.contains("Download this file to open")
            && binary.contains("href=\"/u/docs/source/files/data.xlsx\" download")
    );
    assert!(
        preview("diagram.svg")
            .1
            .contains("<img src=\"/u/docs/source/files/diagram.svg\"")
    );
    assert_ne!(preview("linked.txt").0, 200);
    let graph = || get(&server, "/u/docs/source/connections").1;
    let edges = graph();
    assert!(
        edges.contains("/preview/field.md")
            && edges.contains("/preview/observations.csv")
            && edges.contains("https://example.invalid/info"),
        "{edges}"
    );
    std::fs::rename(dir.join("field.md"), dir.join("renamed.md")).unwrap();
    assert!(!graph().contains("/preview/field.md"));
}

#[test]
fn changes_compares_a_documents_revision_without_headings_or_review_rounds() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "method",
        "report",
        "done",
        "Previous method.",
    );
    // The server's history keeps the revision, as it keeps each write.
    s.git(&home, &["add", "-A"]);
    s.git(
        &home,
        &[
            "commit",
            "--quiet",
            "-m",
            "doc.write projects/myapp/docs/method",
        ],
    );
    let commit = git(&home, &["rev-parse", "HEAD"]).trim().to_string();
    doc(
        &home,
        "myapp",
        "method",
        "report",
        "done",
        "Current method.",
    );
    doc(&home, "myapp", "other", "report", "done", "Another method.");
    let server = on_server(&s, &data);
    let path = "/p/myapp/docs/method";
    assert!(
        get(&server, path)
            .1
            .contains(&format!("href=\"{path}?revision={commit}\""))
    );
    let (status, result) = get(&server, &format!("{path}/diff?revision={commit}"));
    assert_eq!(status, 200);
    assert!(result.contains("Previous") && result.contains("Current"));
    assert_ne!(
        get(
            &server,
            &format!("/p/myapp/docs/other/diff?revision={commit}")
        )
        .0,
        200
    );
}

#[test]
#[ignore = "requires Node, Playwright, and Chrome"]
fn saving_after_a_document_edit_focuses_the_inserted_question() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let body = concat!(
        ":::question key=first mode=boolean\nContinue?\n- [ ] Yes (Recommended)\n- [ ] No\n:::\n\n",
        ":::question key=later mode=multiple\nWhich checks?\n- [ ] API (Recommended)\n- [ ] Worker\n:::\n",
    );
    doc(&home, "myapp", "method", "plan", "draft", body);
    let server = serve(&s, "alpha");
    let status = std::process::Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/question-revision.cjs"))
        .arg(format!("{}/p/myapp/docs/method", server.base))
        .arg(home.join("projects/myapp/docs/method/index.md"))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
#[ignore = "requires Node, Playwright, and Chrome"]
fn diagrams_and_patches_load_their_viewers_only_near_the_screen() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let filler = "Filler paragraph.\n\n".repeat(150);
    let body = format!(
        "# Long\n\n{filler}```mermaid\nflowchart LR\n  A --> B\n```\n\n{filler}```diff viewer=pierre\n--- a/file\n+++ b/file\n@@ -1 +1 @@\n-one\n+two\n```\n"
    );
    doc(&home, "myapp", "long", "plan", "draft", &body);
    let server = serve(&s, "alpha");
    let status = std::process::Command::new("node")
        .arg(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/lazy-viewers.cjs"))
        .arg(format!("{}/p/myapp/docs/long", server.base))
        .status()
        .unwrap();
    assert!(status.success());
}

#[test]
fn non_page_routes_carry_framing_and_hardening_headers_while_pages_stay_as_configured() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    std::fs::create_dir_all(home.join("projects/myapp")).unwrap();
    let server = on_server_with(
        &s,
        &data,
        &[
            "--allow-host",
            "a3t.example",
            "--pages-host",
            "pages.a3t.example",
        ],
    );
    s.connect(server.test(), "alpha");
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az("alpha", &repo, &["init"]));

    doc(&home, "myapp", "plan", "plan", "draft", "# Plan");
    write(
        &home.join("projects/myapp/docs/plan/view.html"),
        "<p>view</p>",
    );
    write(&home.join("projects/myapp/docs/plan/note.txt"), "plain");
    write(
        &home.join("user/docs/note/index.md"),
        "---\ntitle: Note\n---\n\nHi\n",
    );
    let page_src = s.root.join("dash.html");
    write(&page_src, "<!doctype html><p>dash</p>");
    let page_arg = page_src.display().to_string();
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "dash", &page_arg]));

    let (_, doc_html) = get(&server, "/p/myapp/docs/plan");
    let ui_feedback_href = asset_href(&doc_html, "/assets/ui-feedback-");
    let expected_csp = "frame-ancestors 'none'; script-src 'self' 'wasm-unsafe-eval'";

    for path in [
        "/",
        "/search",
        "/p/myapp",
        "/p/myapp/docs/plan",
        "/u/docs/note",
        ui_feedback_href.as_str(),
        "/nope",
    ] {
        let (_, headers, _) = fetch(&server, path);
        assert_eq!(header(&headers, "x-frame-options"), Some("DENY"), "{path}");
        assert_eq!(
            header(&headers, "content-security-policy"),
            Some(expected_csp),
            "{path}"
        );
        assert_eq!(
            header(&headers, "x-content-type-options"),
            Some("nosniff"),
            "{path}"
        );
        assert_eq!(
            header(&headers, "referrer-policy"),
            Some("same-origin"),
            "{path}"
        );
    }

    // Doc attachments keep their sandbox CSP while also gaining framing and referrer headers.
    let (status, headers, _) = fetch(&server, "/p/myapp/docs/plan/files/view.html");
    assert_eq!(status, 200);
    assert_eq!(
        header(&headers, "content-security-policy"),
        Some("sandbox allow-scripts allow-forms allow-popups")
    );
    assert_eq!(header(&headers, "x-frame-options"), Some("DENY"));
    assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&headers, "referrer-policy"), Some("same-origin"));

    let (status, headers, _) = fetch(&server, "/p/myapp/docs/plan/files/note.txt");
    assert_eq!(status, 200);
    assert_eq!(header(&headers, "content-security-policy"), Some("sandbox"));
    assert_eq!(header(&headers, "x-frame-options"), Some("DENY"));
    assert_eq!(header(&headers, "x-content-type-options"), Some("nosniff"));
    assert_eq!(header(&headers, "referrer-policy"), Some("same-origin"));

    // Page routes on --pages-host stay untouched (no CSP, no X-Frame-Options injected).
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let request = agent
        .get(&format!("{}/p/myapp/pages/dash/", server.base))
        .header("Host", "pages.a3t.example");
    let resp = with_bearer(&server, request).call().unwrap();
    assert_eq!(signed_in(&server, resp.status().as_u16()), 200);
    assert!(resp.headers().get("content-security-policy").is_none());
    assert!(resp.headers().get("x-frame-options").is_none());

    // Unknown-host 421 error responses also carry the hardening headers.
    let request = agent
        .get(&format!("{}/", server.base))
        .header("Host", "evil.invalid");
    let resp = with_bearer(&server, request).call().unwrap();
    assert_eq!(resp.status().as_u16(), 421);
    assert_eq!(
        resp.headers()
            .get("x-frame-options")
            .and_then(|v| v.to_str().ok()),
        Some("DENY")
    );
    assert_eq!(
        resp.headers()
            .get("content-security-policy")
            .and_then(|v| v.to_str().ok()),
        Some(expected_csp)
    );

    // Main-host sandboxed pages keep their sandbox CSP without non-page middleware injection.
    drop(server);
    let main_only = on_server(&s, &data);
    let (status, headers, _) = fetch(&main_only, "/p/myapp/pages/dash/");
    assert_eq!(status, 200);
    assert_eq!(
        header(&headers, "content-security-policy"),
        Some("sandbox allow-scripts allow-forms allow-popups")
    );
    assert_eq!(header(&headers, "x-frame-options"), None);
}

#[test]
fn doc_and_page_files_stream_multi_chunk_and_empty_bodies_with_content_length() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(&home, "myapp", "plan", "plan", "draft", "# Plan");
    // Larger than the 64 KiB stream chunk size so multiple chunks are exercised.
    let big: String = (0..180_000)
        .map(|i| char::from(b'a' + (i % 26) as u8))
        .collect();
    write(&home.join("projects/myapp/docs/plan/big.txt"), &big);
    write(&home.join("projects/myapp/docs/plan/empty.txt"), "");

    let page_dir = s.root.join("bigpage");
    write(&page_dir.join("index.html"), "<!doctype html><p>ok</p>");
    write(&page_dir.join("bundle.txt"), &big);
    write(&page_dir.join("empty.txt"), "");
    let page_arg = page_dir.display().to_string();
    let server = on_server_for(&s, &data, "alpha");
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az("alpha", &repo, &["init"]));
    assert_ok(&s.az("alpha", &repo, &["pages", "add", "bigpage", &page_arg]));

    for (path, expected) in [
        ("/p/myapp/docs/plan/files/big.txt", big.as_str()),
        ("/p/myapp/docs/plan/files/empty.txt", ""),
        ("/p/myapp/pages/bigpage/bundle.txt", big.as_str()),
        ("/p/myapp/pages/bigpage/empty.txt", ""),
    ] {
        let (status, headers, body) = fetch(&server, path);
        assert_eq!(status, 200, "{path}");
        assert_eq!(
            header(&headers, "content-length"),
            Some(expected.len().to_string().as_str()),
            "{path}"
        );
        assert_eq!(body.len(), expected.len(), "{path}");
        assert_eq!(body, expected, "{path}");
    }
}

#[test]
fn pages_use_hashed_immutable_assets_without_inline_scripts_and_expose_aria_labels() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    doc(
        &home,
        "myapp",
        "plan",
        "plan",
        "draft",
        "# Plan\n\nBody text.",
    );
    let server = on_server(&s, &data);

    // Add both an open editable comment and a resolved comment so every control renders.
    let open_id = "c-20261206T120000000-open";
    let closed_id = "c-20261206T120000001-done";
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan",
            &[("id", open_id), ("quote", "Body"), ("body", "Open note")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan",
            &[("id", closed_id), ("quote", "text"), ("body", "Done note")]
        ),
        303
    );
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan/reply",
            &[("to", closed_id), ("status", "done"), ("body", "")]
        ),
        303
    );

    let (status, doc_html) = get(&server, "/p/myapp/docs/plan");
    assert_eq!(status, 200);
    assert!(
        !doc_html.contains("<style>"),
        "doc page must not inline CSS"
    );
    assert!(
        !doc_html.contains("<script>"),
        "doc page must not inline JS"
    );

    for label in [
        "aria-label=\"Review note\"",
        "aria-label=\"Previous change\"",
        "aria-label=\"Next change\"",
        "aria-label=\"Copy link to comment\"",
        "aria-label=\"Write a reply\"",
        "aria-label=\"Edit comment\"",
    ] {
        assert!(doc_html.contains(label), "missing {label}");
    }

    let style_href = asset_href(&doc_html, "/assets/style-");
    let base_href = asset_href(&doc_html, "/assets/base-");
    let feedback_href = asset_href(&doc_html, "/assets/ui-feedback-");
    let inspector_href = asset_href(&doc_html, "/assets/inspector-");
    let doc_js_href = asset_href(&doc_html, "/assets/doc-");

    for (href, kind) in [
        (&style_href, "text/css; charset=utf-8"),
        (&base_href, "text/javascript; charset=utf-8"),
        (&feedback_href, "text/javascript; charset=utf-8"),
        (&inspector_href, "text/javascript; charset=utf-8"),
        (&doc_js_href, "text/javascript; charset=utf-8"),
    ] {
        let (status, headers, body) = fetch(&server, href);
        assert_eq!(status, 200, "{href}");
        assert_eq!(header(&headers, "content-type"), Some(kind), "{href}");
        assert_eq!(
            header(&headers, "cache-control"),
            Some("public, max-age=31536000, immutable"),
            "{href}"
        );
        assert_eq!(header(&headers, "vary"), Some("Accept-Encoding"), "{href}");
        assert_eq!(
            header(&headers, "x-content-type-options"),
            Some("nosniff"),
            "{href}"
        );
        assert!(!body.is_empty(), "{href}");
    }

    assert!(
        doc_html.contains(&format!(
            "<script type=\"module\" src=\"{doc_js_href}\"></script>"
        )),
        "{doc_html}"
    );
    let doc_modules = fetch_js_modules(&server, &doc_js_href);
    assert_eq!(doc_modules.len(), 8, "{doc_modules:?}");
    let combined: String = doc_modules
        .iter()
        .map(|(_, body)| body.as_str())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("crypto.getRandomValues"));
    assert!(combined.contains("cardSizes.disconnect()"));
    assert!(combined.contains("AbortController"));
    assert!(combined.contains("applyFetchedPage"));
    assert!(combined.contains("inFlightMutations"));
}

#[test]
fn uyghur_docs_serve_bundled_fonts_and_dir_auto() {
    let s = Sandbox::new();
    let data = s.server_data();
    let home = data.data.clone();
    write(
        &home.join("projects/myapp/docs/uyghur/index.md"),
        "---\ntitle: ئۇيغۇرچە ھۆججەت\ntype: note\nstatus: draft\n---\n\n# ئۇيغۇرچە تېما\n\nبۇ بىر ئۇيغۇرچە جۈملە.\n\n- بىرىنچى\n- ئىككىنچى\n\n> نەقىل سۆز\n\n| تۈر | قىممەت |\n| --- | --- |\n| ئاتى | ئۇيغۇرچە |\n",
    );
    let server = on_server(&s, &data);

    let (code, html) = get(&server, "/p/myapp/docs/uyghur");
    assert_eq!(code, 200);
    assert!(
        html.contains("<h1 id=\"section\" dir=\"auto\" class=\"has-arabic\">ئۇيغۇرچە تېما</h1>"),
        "{html}"
    );
    assert!(
        html.contains("<p dir=\"auto\">بۇ بىر ئۇيغۇرچە جۈملە.</p>"),
        "{html}"
    );
    assert!(html.contains("<li dir=\"auto\">بىرىنچى</li>"), "{html}");
    assert!(html.contains("<th dir=\"auto\">تۈر</th>"), "{html}");
    assert!(html.contains("<td dir=\"auto\">ئۇيغۇرچە</td>"), "{html}");
    assert!(!html.contains("fonts.googleapis.com"), "{html}");
    assert!(!html.contains("fonts.gstatic.com"), "{html}");

    let style_href = asset_href(&html, "/assets/style-");
    let (css_code, _, css) = fetch(&server, &style_href);
    assert_eq!(css_code, 200);
    assert!(css.contains("font-family: \"Noto Naskh Arabic\""), "{css}");
    assert!(css.contains("font-family: \"Noto Sans Arabic\""), "{css}");
    assert!(css.contains("unicode-range: U+0600-06FF"), "{css}");
    assert!(!css.contains("fonts.googleapis.com"), "{css}");
    assert!(!css.contains("fonts.gstatic.com"), "{css}");

    let naskh_href = asset_href(&css, "/assets/noto-naskh-arabic-v44-");
    let sans_href = asset_href(&css, "/assets/noto-sans-arabic-v33-");
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    for href in [naskh_href, sans_href] {
        let mut resp = agent
            .get(&format!("{}{href}", server.base))
            .header("Accept-Encoding", "gzip")
            .call()
            .unwrap();
        assert_eq!(resp.status().as_u16(), 200, "{href}");
        assert_eq!(
            resp.headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok()),
            Some("font/woff2"),
            "{href}"
        );
        assert_eq!(
            resp.headers()
                .get("cache-control")
                .and_then(|v| v.to_str().ok()),
            Some("public, max-age=31536000, immutable"),
            "{href}"
        );
        assert!(
            resp.headers().get("content-encoding").is_none(),
            "woff2 must not be double-compressed: {href}"
        );
        let bytes = resp.body_mut().read_to_vec().unwrap();
        assert!(bytes.starts_with(b"wOF2"), "invalid woff2 magic: {href}");
    }
}

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

fn serve_env(s: &Sandbox, machine: &str, token: &str) -> Server {
    let mut child = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            machine,
            &s.root,
            &["serve", "--listen", "127.0.0.1:0"],
        )
        .env("A3T_SERVE_TOKEN", token)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line
        .trim()
        .strip_prefix("listening on ")
        .unwrap()
        .to_string();
    Server {
        base: format!("http://{addr}"),
        bearer: None,
        running: Running::Store(child),
    }
}

struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

fn request(server: &Server, method: &str, path: &str, headers: &[(&str, &str)]) -> Answer {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let url = format!("{}{path}", server.base);
    let resp = if method == "POST" {
        let mut req = agent.post(&url).header("Origin", &server.base);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.send_form([("quote", ""), ("body", "Why?")])
    } else {
        let mut req = agent.get(&url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.call()
    }
    .unwrap();
    Answer {
        status: resp.status().as_u16(),
        headers: resp
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect(),
    }
}

#[test]
fn a_server_without_a_token_answers_every_request_as_before() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X",
    );
    let server = serve(&s, "alpha");
    assert_eq!(get(&server, "/").0, 200);
    assert_eq!(get(&server, "/p/myapp/docs/plan-x").0, 200);
    let bogus = request(&server, "GET", "/", &[("Authorization", "Bearer nope")]);
    assert_eq!(bogus.status, 200);
    assert!(bogus.header("set-cookie").is_none());
    assert_eq!(
        post(
            &server,
            "/p/myapp/docs/plan-x",
            &[("quote", ""), ("body", "Why?")]
        ),
        303
    );
    assert_eq!(signal(&server), 202);
}

#[test]
fn a_token_is_required_on_every_route_as_a_bearer_header() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X",
    );
    let server = serve_with(&s, "alpha", &["--token", TOKEN]);
    let bearer = format!("Bearer {TOKEN}");
    let good = [("Authorization", bearer.as_str())];
    let bad = [("Authorization", "Bearer 0123456789abcdef0123456789abcdeX")];

    for path in [
        "/",
        "/p/myapp",
        "/p/myapp/docs/plan-x",
        "/search",
        "/ui-feedback",
    ] {
        let refused = request(&server, "GET", path, &[]);
        assert_eq!(refused.status, 401, "{path}");
        assert_eq!(
            refused.header("www-authenticate"),
            Some("Bearer realm=\"ag\""),
            "{path}"
        );
        assert_eq!(request(&server, "GET", path, &bad).status, 401, "{path}");
        assert_eq!(request(&server, "GET", path, &good).status, 200, "{path}");
    }
    let (_, page) = get(&server, "/p/myapp/docs/plan-x");
    assert!(!page.contains("Plan X"), "{page}");

    assert_eq!(
        request(&server, "POST", "/p/myapp/docs/plan-x", &[]).status,
        401
    );
    assert!(
        !s.a3t_home("alpha")
            .join("projects/myapp/docs/plan-x/comments")
            .exists()
    );
    assert_eq!(
        request(&server, "POST", "/p/myapp/docs/plan-x", &good).status,
        303
    );
    assert!(comment_files(&s.a3t_home("alpha"), "plan-x").contains("Why?"));
    assert_eq!(signal(&server), 401);
    assert_eq!(request(&server, "POST", "/sync", &good).status, 202);
}

#[test]
fn a_login_link_sets_a_cookie_and_drops_the_token_from_the_address() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X",
    );
    let server = serve_env(&s, "alpha", TOKEN);

    let wrong = request(
        &server,
        "GET",
        "/p/myapp?az_token=0123456789abcdef0123456789abcdeX",
        &[],
    );
    assert_eq!(wrong.status, 401);
    assert!(wrong.header("set-cookie").is_none());

    let login = request(
        &server,
        "GET",
        &format!("/p/myapp?status=any&az_token={TOKEN}"),
        &[],
    );
    assert_eq!(login.status, 303);
    assert_eq!(login.header("location"), Some("/p/myapp?status=any"));
    let set = login.header("set-cookie").unwrap().to_string();
    assert!(
        set.starts_with("a3t_token=") && set.contains("HttpOnly"),
        "{set}"
    );
    assert!(!set.contains(TOKEN), "the cookie holds no raw token: {set}");
    assert!(
        !set.contains("Secure"),
        "plain http keeps the cookie usable: {set}"
    );
    let cookie = set.split(';').next().unwrap().to_string();

    let page = request(
        &server,
        "GET",
        "/p/myapp?status=any",
        &[("Cookie", &cookie)],
    );
    assert_eq!(page.status, 200);
    let stale = request(
        &server,
        "GET",
        "/p/myapp?az_token=0123456789abcdef0123456789abcdeX&status=any",
        &[("Cookie", &cookie)],
    );
    assert_eq!(
        stale.status, 303,
        "a stale link with a good cookie still shows"
    );
    assert_eq!(stale.header("location"), Some("/p/myapp?status=any"));
    assert!(stale.header("set-cookie").is_none());
    assert_eq!(
        request(
            &server,
            "POST",
            "/p/myapp/docs/plan-x",
            &[("Cookie", &cookie)]
        )
        .status,
        303
    );
    assert_eq!(
        request(&server, "GET", "/", &[("Cookie", "a3t_token=forged")]).status,
        401
    );
    assert_eq!(
        request(
            &server,
            "GET",
            "/",
            &[("Cookie", &format!("a3t_token={TOKEN}"))]
        )
        .status,
        401
    );
}

#[test]
fn only_a_request_marked_https_by_the_proxy_gets_a_secure_cookie() {
    let s = Sandbox::new();
    s.setup("alpha");
    let server = serve_with(
        &s,
        "alpha",
        &[
            "--token",
            TOKEN,
            "--allow-host",
            "a3t.example",
            "--allow-host",
            "192.168.1.20:3410",
        ],
    );
    let lan = request(
        &server,
        "GET",
        &format!("/?az_token={TOKEN}"),
        &[("Host", "192.168.1.20:3410")],
    );
    assert_eq!(lan.status, 303);
    let set = lan.header("set-cookie").unwrap();
    assert!(!set.contains("Secure"), "{set}");
    let bare = request(
        &server,
        "GET",
        &format!("/?az_token={TOKEN}"),
        &[("Host", "a3t.example")],
    );
    let set = bare.header("set-cookie").unwrap();
    assert!(!set.contains("Secure"), "no proxy mark, no Secure: {set}");
    let login = request(
        &server,
        "GET",
        &format!("/?az_token={TOKEN}"),
        &[("Host", "a3t.example"), ("X-Forwarded-Proto", "https")],
    );
    assert_eq!(login.status, 303);
    let set = login.header("set-cookie").unwrap();
    assert!(
        set.contains("Secure") && set.contains("SameSite=None"),
        "{set}"
    );
}

#[test]
fn a_weak_token_stops_the_server() {
    let s = Sandbox::new();
    s.setup("alpha");
    let out = s.az(
        "alpha",
        &s.root,
        &["serve", "--listen", "127.0.0.1:0", "--token", "short"],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("at least 16 characters"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_sync_tells_a_host_that_needs_a_token_when_the_machine_has_it() {
    let s = Sandbox::new();
    s.setup("east");
    let server = serve_env(&s, "east", TOKEN);
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &server.base]));

    write(&s.a3t_home("east").join("user/docs/one.md"), "one\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("the host answered 401"),
        "{}",
        stdout(&out)
    );

    write(&s.a3t_home("east").join("user/docs/two.md"), "two\n");
    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"])
        .env("A3T_SERVE_TOKEN", TOKEN)
        .output()
        .unwrap();
    assert_ok(&out);
    assert!(!stdout(&out).contains("not told"), "{}", stdout(&out));
}

#[test]
fn the_header_names_ag_as_the_start_page() {
    let s = Sandbox::new();
    let data = s.server_data();
    doc(&data.data, "myapp", "plan-x", "plan", "draft", "# Plan X");
    let server = on_server(&s, &data);
    let (status, start) = get(&server, "/");
    assert_eq!(status, 200);
    assert!(
        start.contains(r#"aria-current="page" dir="auto">ag</span>"#),
        "{start}"
    );
    let (status, project) = get(&server, "/p/myapp");
    assert_eq!(status, 200);
    assert!(project.contains(r#"<a href="/">ag</a>"#), "{project}");
    for page in [&start, &project] {
        assert!(
            !page.contains(">a3t</a>") && !page.contains(">a3t</span>"),
            "{page}"
        );
    }
}

struct Exchange {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl Exchange {
    fn header(&self, name: &str) -> Option<&str> {
        header(&self.headers, name)
    }
}

fn exchange(
    server: &Server,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    form: &[(&str, &str)],
) -> Exchange {
    let agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent();
    let url = format!("{}{path}", server.base);
    let mut resp = if method == "POST" {
        let mut req = agent.post(&url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.send_form(form.iter().copied())
    } else {
        let mut req = agent.get(&url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        req.call()
    }
    .unwrap();
    Exchange {
        status: resp.status().as_u16(),
        headers: resp
            .headers()
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect(),
        body: resp.body_mut().read_to_string().unwrap_or_default(),
    }
}

const BROWSER: (&str, &str) = ("Accept", "text/html,application/xhtml+xml");

#[test]
fn a_browser_without_the_token_gets_a_sign_in_form_with_help() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X",
    );
    let server = serve_with(&s, "alpha", &["--token", TOKEN]);

    let page = exchange(&server, "GET", "/p/myapp/docs/plan-x", &[BROWSER], &[]);
    assert_eq!(page.status, 401);
    assert_eq!(page.header("www-authenticate"), Some("Bearer realm=\"ag\""));
    assert!(
        page.body
            .contains(r#"<form method="post" action="/sign-in""#),
        "{}",
        page.body
    );
    assert!(page.body.contains(r#"type="password""#), "{}", page.body);
    assert!(page.body.contains(r#"name="token""#), "{}", page.body);
    assert!(
        page.body
            .contains(r#"name="next" value="/p/myapp/docs/plan-x""#),
        "{}",
        page.body
    );
    assert!(
        page.body.contains("--token"),
        "the help names where the token comes from: {}",
        page.body
    );
    assert!(!page.body.contains("Plan X"), "{}", page.body);

    let style = asset_href(&page.body, "/assets/style-");
    let css = exchange(&server, "GET", &style, &[], &[]);
    assert_eq!(
        css.status, 200,
        "the stylesheet of the sign-in page needs no token"
    );

    let form = exchange(&server, "GET", "/sign-in?next=/p/myapp", &[BROWSER], &[]);
    assert_eq!(form.status, 200);
    assert!(
        form.body.contains(r#"name="next" value="/p/myapp""#),
        "{}",
        form.body
    );

    let api = exchange(&server, "GET", "/p/myapp/docs/plan-x", &[], &[]);
    assert_eq!(api.status, 401);
    assert!(
        !api.body.contains("<form"),
        "a client that is not a browser gets no form"
    );
}

#[test]
fn the_sign_in_form_sets_the_cookie_and_returns_to_the_page() {
    let s = Sandbox::new();
    s.setup("alpha");
    doc(
        &s.a3t_home("alpha"),
        "myapp",
        "plan-x",
        "plan",
        "draft",
        "# Plan X",
    );
    let server = serve_with(&s, "alpha", &["--token", TOKEN]);
    let base = server.base.clone();
    let origin = ("Origin", base.as_str());

    let wrong = exchange(
        &server,
        "POST",
        "/sign-in",
        &[BROWSER, origin],
        &[
            ("token", "0123456789abcdef0123456789abcdeX"),
            ("next", "/p/myapp/docs/plan-x"),
        ],
    );
    assert_eq!(wrong.status, 401);
    assert!(wrong.header("set-cookie").is_none());
    assert!(wrong.body.contains("not accepted"), "{}", wrong.body);
    assert!(
        wrong
            .body
            .contains(r#"name="next" value="/p/myapp/docs/plan-x""#),
        "{}",
        wrong.body
    );

    for from in [None, Some("null"), Some("http://evil.example")] {
        let mut headers = vec![BROWSER];
        headers.extend(from.map(|o| ("Origin", o)));
        let foreign = exchange(
            &server,
            "POST",
            "/sign-in",
            &headers,
            &[("token", TOKEN), ("next", "/")],
        );
        assert_eq!(foreign.status, 403, "origin {from:?}");
        assert!(foreign.header("set-cookie").is_none());
    }

    let shown = exchange(
        &server,
        "GET",
        "/sign-in?next=%2Fp%2Fmyapp%3Faz_token%3Dleaked%26tab%3D2",
        &[BROWSER],
        &[],
    );
    assert!(
        shown.body.contains(r#"name="next" value="/p/myapp?tab=2""#),
        "{}",
        shown.body
    );
    assert!(!shown.body.contains("leaked"), "{}", shown.body);
    let kept = exchange(
        &server,
        "POST",
        "/sign-in",
        &[BROWSER, origin],
        &[("token", TOKEN), ("next", "/p/myapp?ag_token=leaked")],
    );
    assert_eq!(kept.status, 303);
    assert_eq!(kept.header("location"), Some("/p/myapp"));

    let good = exchange(
        &server,
        "POST",
        "/sign-in",
        &[BROWSER, origin],
        &[("token", TOKEN), ("next", "/p/myapp/docs/plan-x")],
    );
    assert_eq!(good.status, 303);
    assert_eq!(good.header("location"), Some("/p/myapp/docs/plan-x"));
    let cookie = good
        .header("set-cookie")
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_string();
    assert!(!cookie.contains(TOKEN), "the cookie is not the token");
    let page = exchange(
        &server,
        "GET",
        "/p/myapp/docs/plan-x",
        &[("Cookie", &cookie)],
        &[],
    );
    assert_eq!(page.status, 200);
    assert!(page.body.contains("Plan X"));

    for next in [
        "//evil.example/x",
        "https://evil.example/",
        "/\\evil.example",
        "p/myapp",
    ] {
        let away = exchange(
            &server,
            "POST",
            "/sign-in",
            &[BROWSER, origin],
            &[("token", TOKEN), ("next", next)],
        );
        assert_eq!(away.status, 303, "{next}");
        assert_eq!(away.header("location"), Some("/"), "{next}");
    }
}
