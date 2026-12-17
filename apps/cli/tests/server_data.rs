// Sheets, pages, dataset pointers and the brief on a machine that uses an
// ag server and has no store: each goes to the server and lands in its
// data folder.

mod common;

use common::*;
use std::io::{Read, Write};
use std::path::PathBuf;

const TOML: &str = "[project]\nname = \"demo\"\n\n[secrets]\nglobal = [\"HUB_TOKEN\"]\n";
const HUB_TOKEN: &str = "hf_stub_token_value_1234567890";
const SHA: &str = "9f356859e2f33095b0361ea71369d7c65edd53ca";
const UPLOADED: &str = "1111111111111111111111111111111111111111";

fn ok(out: &std::process::Output) -> String {
    assert_ok(out);
    stdout(out)
}

// A server with the project demo, the machine dev logged in as Ana, and a
// checkout of demo.
fn setup(sb: &Sandbox) -> (TestServer, PathBuf) {
    let server = sb.server();
    std::fs::create_dir_all(server.data.join("projects/demo")).unwrap();
    sb.connect(&server, "dev");
    let repo = sb.repo("app", TOML);
    (server, repo)
}

// The store of dev is never made: everything went to the server.
fn no_store(sb: &Sandbox) {
    assert!(
        !sb.cache_home("dev").exists(),
        "the store of dev was made: {}",
        sb.cache_home("dev").display()
    );
}

#[test]
fn sheets_go_to_the_server_and_back() {
    let sb = Sandbox::new();
    let (server, repo) = setup(&sb);
    write(&sb.root.join("q1.csv"), "item,cost\n\"rent, office\",100\n");
    write(&sb.root.join("q2.csv"), "item,cost\nwifi,30\n");
    let q1 = sb.root.join("q1.csv").display().to_string();
    let q2 = sb.root.join("q2.csv").display().to_string();
    let set = ok(&sb.az(
        "dev",
        &repo,
        &["sheets", "set", "budget", "--tab", "q1", &q1],
    ));
    assert_eq!(set, "budget: tab q1 written");
    ok(&sb.az(
        "dev",
        &repo,
        &["sheets", "set", "budget", "--tab", "q2", &q2],
    ));

    let sheet = server.data.join("projects/demo/sheets/budget");
    assert_eq!(
        std::fs::read_to_string(sheet.join("q1.csv")).unwrap(),
        "item,cost\n\"rent, office\",100\n"
    );
    assert!(
        std::fs::read_to_string(sheet.join("sheet.toml"))
            .unwrap()
            .contains("tabs = [\"q1\", \"q2\"]")
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["sheets", "list"])),
        "budget: q1, q2"
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["sheets", "get", "budget", "--tab", "q2"])),
        "item,cost\nwifi,30"
    );
    let missing = sb.az("dev", &repo, &["sheets", "get", "budget", "--tab", "q3"]);
    assert!(!missing.status.success());
    assert!(
        stderr(&missing).contains("no tab \"q3\""),
        "{}",
        stderr(&missing)
    );

    // The web view shows what the API wrote.
    let page = served_page(&server, "/p/demo/sheets/budget");
    assert!(page.contains("rent, office"), "{page}");

    // The server's history names who wrote the tab.
    let history = ok(&sb.server_cmd(&server.data, &["log"]));
    assert!(history.contains("sheet.write"), "{history}");
    no_store(&sb);
}

#[test]
fn pages_of_a_file_and_of_a_folder_go_to_the_server() {
    let sb = Sandbox::new();
    let (server, repo) = setup(&sb);
    write(&sb.root.join("report.html"), "<h1>Report</h1>\n");
    let site = sb.root.join("site");
    write(&site.join("index.html"), "<img src=\"img/logo.png\">\n");
    std::fs::create_dir_all(site.join("img")).unwrap();
    std::fs::write(site.join("img/logo.png"), [0u8, 159, 146, 150, 255]).unwrap();

    let report = sb.root.join("report.html").display().to_string();
    let added = ok(&sb.az("dev", &repo, &["pages", "add", "report", &report]));
    assert_eq!(added, "report: added");
    ok(&sb.az(
        "dev",
        &repo,
        &["pages", "add", "site", site.to_str().unwrap()],
    ));
    let pages = server.data.join("projects/demo/pages");
    assert_eq!(
        std::fs::read_to_string(pages.join("report/index.html")).unwrap(),
        "<h1>Report</h1>\n"
    );
    assert_eq!(
        std::fs::read(pages.join("site/img/logo.png")).unwrap(),
        [0u8, 159, 146, 150, 255]
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["pages", "list"])),
        "report 16 bytes\nsite 30 bytes"
    );

    // A second add replaces the page whole, so no stale asset survives.
    std::fs::remove_dir_all(site.join("img")).unwrap();
    write(&site.join("index.html"), "<p>new</p>\n");
    ok(&sb.az(
        "dev",
        &repo,
        &["pages", "add", "site", site.to_str().unwrap()],
    ));
    assert!(!pages.join("site/img").exists());

    // A folder without index.html, or one that holds a symlink, is refused
    // before anything is sent.
    let bare = sb.root.join("bare");
    write(&bare.join("other.html"), "x\n");
    let refused = sb.az(
        "dev",
        &repo,
        &["pages", "add", "bare", bare.to_str().unwrap()],
    );
    assert!(!refused.status.success());
    assert!(stderr(&refused).contains("has no index.html"));
    std::os::unix::fs::symlink("/etc/passwd", site.join("leak")).unwrap();
    let linked = sb.az(
        "dev",
        &repo,
        &["pages", "add", "site", site.to_str().unwrap()],
    );
    assert!(!linked.status.success());
    assert!(stderr(&linked).contains("symlink"), "{}", stderr(&linked));
    assert!(!pages.join("site/leak").exists());

    let shown = served_page(&server, "/p/demo/pages/report/");
    assert!(shown.contains("Report"), "{shown}");
    no_store(&sb);
}

// The API itself refuses a page file that would land outside the page.
#[test]
fn sheets_and_pages_carry_tags_and_agents_filter_by_them() {
    let sb = Sandbox::new();
    let (server, repo) = setup(&sb);
    ok(&sb.az("dev", &repo, &["tags", "add", "finance", "Money matters"]));
    write(&sb.root.join("q1.csv"), "item,cost\nrent,100\n");
    write(&sb.root.join("report.html"), "<h1>Report</h1>\n");
    let q1 = sb.root.join("q1.csv").display().to_string();
    let report = sb.root.join("report.html").display().to_string();
    ok(&sb.az(
        "dev",
        &repo,
        &["sheets", "set", "budget", "--tab", "q1", &q1],
    ));
    ok(&sb.az("dev", &repo, &["pages", "add", "report", &report]));

    // `ag sheets tag` and `ag pages tag` keep the tags in the server row.
    assert_eq!(
        ok(&sb.az("dev", &repo, &["sheets", "tag", "budget", "+finance"])),
        "sheet budget: #finance"
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["pages", "tag", "report", "finance"])),
        "page report: #finance"
    );
    let wrong = sb.az("dev", &repo, &["sheets", "tag", "budget", "+fiance"]);
    assert!(!wrong.status.success());
    assert!(
        stderr(&wrong).contains("#fiance is not a tag"),
        "{}",
        stderr(&wrong)
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["sheets", "list"])),
        "budget: q1  #finance"
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["pages", "list"])),
        "report 16 bytes  #finance"
    );
    let tags = ok(&sb.az("dev", &repo, &["tags"]));
    assert!(tags.contains("1 sheet, 1 page"), "{tags}");

    // The web view shows them as chips, and a tag search finds them.
    let project = served_page(&server, "/p/demo");
    assert!(
        project.contains("data-tag-href=\"/search?q=%23finance\""),
        "{project}"
    );
    let sheet = served_page(&server, "/p/demo/sheets/budget");
    assert!(
        sheet.contains("<a class=\"tag-chip\" href=\"/search?q=%23finance\""),
        "{sheet}"
    );
    let found = served_page(&server, "/search?q=%23finance");
    assert!(found.contains("Sheets and pages"), "{found}");
    assert!(found.contains("href=\"/p/demo/sheets/budget\""), "{found}");
    assert!(found.contains("/p/demo/pages/report/"), "{found}");
    assert!(
        found.contains("0 docs, 0 tasks, 1 sheet, 1 page"),
        "{found}"
    );

    // MCP: tag_item takes a sheet or a page; list_docs and list_tasks
    // keep only the items that carry every tag asked for.
    let tool = |name: &str, arguments: serde_json::Value| -> serde_json::Value {
        let body = serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": name, "arguments": arguments}});
        let mut response = ureq::post(&format!("{}/mcp?machine=dev", server.base))
            .header("Authorization", &format!("Bearer {}", server.token))
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .send(body.to_string())
            .unwrap();
        serde_json::from_str(&response.body_mut().read_to_string().unwrap()).unwrap()
    };
    let untagged = tool(
        "tag_item",
        serde_json::json!({"project": "demo", "page": "report", "remove": ["finance"]}),
    );
    assert_eq!(
        untagged["result"]["structuredContent"]["tags"],
        serde_json::json!([]),
        "{untagged}"
    );
    assert_eq!(
        ok(&sb.az("dev", &repo, &["pages", "list"])),
        "report 16 bytes"
    );
    for (title, tag) in [("Pay rent", Some("finance")), ("Water plants", None)] {
        let mut args = vec!["tasks", "add", title, "--project", "demo"];
        if let Some(tag) = tag {
            args.extend(["--tag", tag]);
        }
        ok(&sb.az("dev", &repo, &args));
    }
    let tasks = tool(
        "list_tasks",
        serde_json::json!({"project": "demo", "tags": ["finance"]}),
    );
    let items = tasks["result"]["structuredContent"]["items"]
        .as_array()
        .unwrap();
    assert_eq!(items.len(), 1, "{tasks}");
    assert_eq!(items[0]["title"], "Pay rent", "{tasks}");
    for (name, front) in [("ledger", "tags: [finance]\n"), ("notes", "")] {
        let doc = sb.root.join(format!("{name}.md"));
        write(
            &doc,
            &format!("---\ntitle: {name}\n{front}---\n\n# {name}\n"),
        );
        ok(&sb.az(
            "dev",
            &repo,
            &[
                "docs",
                "put",
                name,
                doc.to_str().unwrap(),
                "--project",
                "demo",
            ],
        ));
    }
    let docs = tool(
        "list_docs",
        serde_json::json!({"project": "demo", "tags": ["finance"]}),
    );
    let text = docs.to_string();
    assert!(text.contains("ledger"), "{docs}");
    assert!(!text.contains("notes"), "{docs}");
}

#[test]
fn the_server_refuses_a_page_path_that_leaves_the_page() {
    let sb = Sandbox::new();
    let (server, _repo) = setup(&sb);
    let body = serde_json::json!({"files": [
        {"path": "index.html", "content": "aGk="},
        {"path": "../escape.html", "content": "aGk="},
    ]});
    let status = api_put(&server, "/api/v1/p/demo/pages/bad", &body);
    assert_eq!(status, 400);
    assert!(!server.data.join("projects/demo/pages/escape.html").exists());
    assert!(!server.data.join("projects/demo/pages/bad").exists());
}

#[test]
fn dataset_pointers_live_on_the_server_and_the_hub_work_stays_here() {
    let sb = Sandbox::new();
    let (server, repo) = setup(&sb);
    // The hub token is a global secret in the vault on the server, and
    // `ag key init` registers dev as a device there, with no store.
    ok(&sb.az("dev", &sb.root, &["key", "init"]));
    ok(&sb.az_input(
        "dev",
        &repo,
        &["secrets", "set", "--global", "HUB_TOKEN"],
        HUB_TOKEN,
    ));
    let heads = sb.root.join("heads");
    write(&heads.join("models/acme/demo-ocr-model"), SHA);
    let endpoint = hub(heads.clone());
    // The hub settings are the server's, set by Ana, its admin.
    ok(&sb.az(
        "dev",
        &repo,
        &[
            "data",
            "hub",
            "--endpoint",
            &endpoint,
            "--namespace",
            "acme",
            "--token-name",
            "HUB_TOKEN",
        ],
    ));
    let stub = stub_hf(&sb);
    let data = |args: &[&str]| {
        let full = [&["data"], args].concat();
        let mut cmd = sb.command(env!("CARGO_BIN_EXE_ag"), "dev", &repo, &full);
        cmd.env("AG_HF_COMMAND", &stub);
        cmd.output().unwrap()
    };

    let added = ok(&data(&[
        "add",
        "ocr-model",
        "acme/demo-ocr-model",
        "--kind",
        "model",
        "--keep-note",
        "on the lab NAS",
    ]));
    assert_eq!(
        added,
        format!("ocr-model: acme/demo-ocr-model pinned at {}", &SHA[..12])
    );
    let pointer = server.data.join("projects/demo/datasets/ocr-model.toml");
    let text = std::fs::read_to_string(&pointer).unwrap();
    assert!(text.contains(&format!("revision = \"{SHA}\"")), "{text}");

    let kept = sb.root.join("lines");
    write(&kept.join("a.txt"), "row\n");
    let path = kept.display().to_string();
    let pushed = ok(&data(&["push", "lines", &path, "--keep", &path]));
    assert_eq!(
        pushed,
        format!("lines: pushed to acme/demo-lines at {}", &UPLOADED[..12])
    );
    let text =
        std::fs::read_to_string(server.data.join("projects/demo/datasets/lines.toml")).unwrap();
    assert!(text.contains("machine = \"dev\""), "{text}");

    let list = ok(&data(&["list"]));
    assert!(
        list.contains(&format!("lines  acme/demo-lines  {}", &UPLOADED[..12]))
            && list.contains("kept copy ok"),
        "{list}"
    );
    assert!(
        list.contains("ocr-model  acme/demo-ocr-model")
            && list.contains("kept copy unverified (a note)"),
        "{list}"
    );

    let pulled = ok(&data(&["pull", "ocr-model"]));
    assert!(pulled.contains(&format!("at {}", &SHA[..12])), "{pulled}");
    assert_eq!(
        std::fs::read_to_string(repo.join("data/ocr-model/a.txt")).unwrap(),
        "row\n"
    );

    // A pointer the server cannot read is named, not taken for a new one.
    std::fs::write(&pointer, "<<<<<<< broken\n").unwrap();
    let list = ok(&data(&["list"]));
    assert!(
        list.contains("ocr-model  unreadable: fix or remove its file on the ag server"),
        "{list}"
    );
    let refused = data(&[
        "add",
        "ocr-model",
        "acme/demo-ocr-model",
        "--keep-note",
        "x",
    ]);
    assert!(!refused.status.success());

    let history = ok(&sb.server_cmd(&server.data, &["log"]));
    assert!(history.contains("dataset.write"), "{history}");
    no_store(&sb);
}

#[test]
fn the_brief_of_a_doc_and_a_sheet_comes_from_the_server() {
    let sb = Sandbox::new();
    let (server, repo) = setup(&sb);
    write(
        &server.data.join("projects/demo/docs/plan/index.md"),
        "---\ntitle: The plan\nstatus: draft\n---\n\nHello.\n",
    );
    write(&sb.root.join("q1.csv"), "a,b\n1,2\n");
    let q1 = sb.root.join("q1.csv").display().to_string();
    ok(&sb.az(
        "dev",
        &repo,
        &["sheets", "set", "budget", "--tab", "q1", &q1],
    ));

    let doc = ok(&sb.az("dev", &repo, &["brief", "/p/demo/docs/plan"]));
    let lines: Vec<&str> = doc.lines().collect();
    assert!(
        lines[0].starts_with("doc") && lines[0].contains("The plan (status draft)"),
        "{doc}"
    );
    assert_eq!(
        lines[1],
        format!("address   {}/p/demo/docs/plan", server.base),
        "{doc}"
    );
    assert!(
        doc.contains("fetch     ag docs get plan --project demo"),
        "{doc}"
    );
    assert!(
        doc.contains("next      ag comments plan --project demo"),
        "{doc}"
    );
    let data_dir = server.data.display().to_string();
    assert!(
        !doc.contains(&data_dir) && !doc.contains("in repo"),
        "{doc}"
    );

    let full = format!("{}/p/demo/sheets/budget", server.base);
    let sheet = ok(&sb.az("dev", &repo, &["brief", &full]));
    assert!(sheet.starts_with("sheet     budget"), "{sheet}");
    assert!(sheet.contains(&format!("address   {full}")), "{sheet}");
    assert!(
        sheet.contains("fetch     ag sheets get budget --tab <tab>, in a checkout of demo"),
        "{sheet}"
    );
    assert!(sheet.lines().any(|l| l == "tabs      q1"), "{sheet}");
    assert!(!sheet.contains(&data_dir), "{sheet}");

    let none = sb.az("dev", &repo, &["brief", "/p/demo/docs/nothing"]);
    assert!(!none.status.success());
    no_store(&sb);
}

#[test]
fn a_person_without_access_to_a_closed_project_is_refused() {
    let sb = Sandbox::new();
    let (server, repo) = setup(&sb);
    let added = ok(&sb.server_cmd(&server.data, &["person", "add", "Sam"]));
    let sam = added.lines().nth(1).unwrap().to_string();
    ok(&sb.server_cmd(&server.data, &["access", "grant", "Sam", "demo", "--read"]));
    sb.connect_with(&server, "lab", &sam);
    write(&sb.root.join("q1.csv"), "a,b\n");
    let q1 = sb.root.join("q1.csv").display().to_string();

    // Ana is not named on demo: she can neither read nor write it.
    let refused = sb.az(
        "dev",
        &repo,
        &["sheets", "set", "budget", "--tab", "q1", &q1],
    );
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("may not write in the project demo"),
        "{}",
        stderr(&refused)
    );
    let refused = sb.az("dev", &repo, &["sheets", "list"]);
    assert!(
        stderr(&refused).contains("may not read the project demo"),
        "{}",
        stderr(&refused)
    );
    for args in [
        &["pages", "list"][..],
        &["data", "list"],
        &["brief", "/p/demo/sheets/budget"],
    ] {
        let refused = sb.az("dev", &repo, args);
        assert!(!refused.status.success(), "{args:?}");
    }

    // Sam may read demo, not write it.
    assert_eq!(ok(&sb.az("lab", &repo, &["sheets", "list"])), "");
    let refused = sb.az(
        "lab",
        &repo,
        &["sheets", "set", "budget", "--tab", "q1", &q1],
    );
    assert!(
        stderr(&refused).contains("may not write in the project demo"),
        "{}",
        stderr(&refused)
    );
    assert!(!server.data.join("projects/demo/sheets").exists());
}

// A page of the server's web view, read with Ana's token.
fn served_page(server: &TestServer, path: &str) -> String {
    let mut response = ureq::get(&format!("{}{path}", server.base))
        .header("Authorization", &format!("Bearer {}", server.token))
        .call()
        .unwrap();
    response.body_mut().read_to_string().unwrap()
}

fn api_put(server: &TestServer, path: &str, body: &serde_json::Value) -> u16 {
    let http: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let request = ureq::http::Request::builder()
        .method("PUT")
        .uri(format!("{}{path}", server.base))
        .header("Authorization", format!("Bearer {}", server.token))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .unwrap();
    http.run(request).unwrap().status().as_u16()
}

// A hub that answers the head of a repo from `heads/<kind>s/<repo>`, which
// the stub client writes on every upload, as in tests/data.rs.
fn hub(heads: PathBuf) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let authed = request.to_lowercase().contains(&format!(
                "authorization: bearer {}",
                HUB_TOKEN.to_lowercase()
            ));
            let head = request
                .strip_prefix("GET /api/")
                .and_then(|r| r.split_once("/revision/main "))
                .and_then(|(repo, _)| std::fs::read_to_string(heads.join(repo)).ok());
            let (status, body) = match (authed, head) {
                (false, _) => ("401 Unauthorized", "{}".to_string()),
                (true, Some(sha)) => ("200 OK", format!("{{\"sha\":\"{}\"}}", sha.trim())),
                (true, None) => ("404 Not Found", "{}".to_string()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://{addr}")
}

fn stub_hf(sb: &Sandbox) -> PathBuf {
    let path = sb.root.join("hf-stub");
    write(
        &path,
        &format!(
            r#"#!/bin/sh
[ "$HF_TOKEN" = "{token}" ] || {{ echo "wrong token" >&2; exit 3; }}
if [ "$1" = upload ]; then
  repo="$2"
  while [ $# -gt 0 ]; do [ "$1" = --repo-type ] && kind="$2"; shift; done
  mkdir -p "$(dirname "{heads}/${{kind}}s/$repo")" && printf '%s' "{uploaded}" > "{heads}/${{kind}}s/$repo"
  printf 'Uploaded\n  url: %s/datasets/%s/commit/%s\n' "$HF_ENDPOINT" "$repo" "{uploaded}"
fi
if [ "$1" = download ]; then
  while [ $# -gt 0 ]; do [ "$1" = --local-dir ] && dir="$2"; [ "$1" = --revision ] && rev="$2"; shift; done
  mkdir -p "$dir/.cache/huggingface/download" && printf 'row\n' > "$dir/a.txt"
  printf '%s\netag\n1.0\n' "$rev" > "$dir/.cache/huggingface/download/a.txt.metadata"
fi
exit 0
"#,
            token = HUB_TOKEN,
            heads = sb.root.join("heads").display(),
            uploaded = UPLOADED,
        ),
    );
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}
