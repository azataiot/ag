mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::process::Output;

const COMMENT_ID: &str = "c-20261204T090000000-a";

fn docs_dir(s: &Sandbox, machine: &str) -> PathBuf {
    s.a3t_home(machine).join("projects/myapp/docs")
}

fn commented_plan(s: &Sandbox, machine: &str) -> PathBuf {
    s.setup(machine);
    let docs = docs_dir(s, machine);
    write(
        &docs.join("plan/index.md"),
        "---\ntitle: plan\nstatus: awaiting_approval\n---\n\nShip it.\n",
    );
    write(
        &docs.join(format!("plan/comments/{COMMENT_ID}.json")),
        &format!(
            r#"{{"kind":"comment","id":"{COMMENT_ID}","at":"20261204T090000.000Z","author":"sam","quote":"","body":"Which week?"}}"#
        ),
    );
    s.repo(&format!("work-{machine}"), "[project]\nname = \"myapp\"\n")
}

fn reply_with(s: &Sandbox, repo: &Path, vars: &[(&str, &str)], text: &str) -> Output {
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        repo,
        &[
            "comments", "plan", "reply", COMMENT_ID, "--status", "done", text,
        ],
    );
    for (name, value) in vars {
        cmd.env(name, value);
    }
    cmd.output().unwrap()
}

fn reply_events(s: &Sandbox) -> Vec<serde_json::Value> {
    let dir = docs_dir(s, "alpha").join("plan/comments");
    let mut events: Vec<serde_json::Value> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains(".reply."))
        .map(|e| serde_json::from_str(&std::fs::read_to_string(e.path()).unwrap()).unwrap())
        .collect();
    events.sort_by_key(|e| e["at"].as_str().unwrap_or("").to_string());
    events
}

fn plan_page(s: &Sandbox) -> String {
    page_of(s, "alpha", "/p/myapp/docs/plan")
}

#[test]
fn doctor_names_the_agent_variable_and_never_its_value() {
    let s = Sandbox::new();
    s.cache("alpha");
    let doctor = |vars: &[(&str, &str)]| {
        let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "alpha", &s.root, &["doctor"]);
        for (name, value) in vars {
            cmd.env(name, value);
        }
        let out = cmd.output().unwrap();
        assert_ok(&out);
        stdout(&out)
    };
    let nested = doctor(&[
        ("CODEX_THREAD_ID", "thread-0a1b2c3d"),
        ("CLAUDECODE", "1"),
        ("CLAUDE_CODE_SESSION_ID", "session-9f8e7d6c"),
    ]);
    assert!(
        nested.contains("agent: codex, from CODEX_THREAD_ID. Set: CODEX_THREAD_ID, CLAUDE_CODE_SESSION_ID, CLAUDECODE"),
        "{nested}"
    );
    assert!(
        !nested.contains("thread-0a1b2c3d") && !nested.contains("session-9f8e7d6c"),
        "{nested}"
    );
    let bad = doctor(&[("A3T_AGENT", "Not One Word")]);
    assert!(bad.contains("agent: A3T_AGENT is not one word"), "{bad}");
    assert!(!bad.contains("Not One Word"), "{bad}");
    let none = doctor(&[]);
    assert!(
        none.contains("agent: none, no agent variable is set"),
        "{none}"
    );
}

#[test]
fn a_reply_from_claude_reads_claude_on_its_machine() {
    let s = Sandbox::new();
    let repo = commented_plan(&s, "alpha");
    let session = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";
    assert_ok(&reply_with(
        &s,
        &repo,
        &[("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", session)],
        "Week 2.",
    ));
    let events = reply_events(&s);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["author"], "agent@alpha");
    assert_eq!(events[0]["agent"], "claude");
    assert_eq!(events[0]["session"], session);
    let html = plan_page(&s);
    assert!(html.contains("<b>claude on alpha</b>"), "{html}");
    let listed = stdout(&s.az("alpha", &repo, &["comments", "plan"]));
    assert!(
        listed.contains("agent@alpha (claude) (done): Week 2."),
        "{listed}"
    );
}

#[test]
fn a_reply_with_no_agent_variable_reads_agent_on_its_machine() {
    let s = Sandbox::new();
    let repo = commented_plan(&s, "alpha");
    assert_ok(&s.az(
        "alpha",
        &repo,
        &[
            "comments", "plan", "reply", COMMENT_ID, "--status", "done", "Week 2.",
        ],
    ));
    let events = reply_events(&s);
    assert_eq!(events.len(), 1);
    assert!(events[0].get("agent").is_none(), "{}", events[0]);
    assert!(events[0].get("session").is_none(), "{}", events[0]);
    let html = plan_page(&s);
    assert!(html.contains("<b>Agent on alpha</b>"), "{html}");
    let listed = stdout(&s.az("alpha", &repo, &["comments", "plan"]));
    assert!(listed.contains("agent@alpha (done): Week 2."), "{listed}");
}

#[test]
fn a3t_agent_overrides_every_detected_agent() {
    let s = Sandbox::new();
    let repo = commented_plan(&s, "alpha");
    assert_ok(&reply_with(
        &s,
        &repo,
        &[
            ("A3T_AGENT", "mybot"),
            ("CODEX_THREAD_ID", "thread-1"),
            ("GROK_SESSION_ID", "grok-1"),
            ("ANTIGRAVITY_CONVERSATION_ID", "agy-1"),
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", "claude-1"),
        ],
        "Week 2.",
    ));
    let events = reply_events(&s);
    assert_eq!(events[0]["agent"], "mybot");
    assert!(events[0].get("session").is_none(), "{}", events[0]);
    assert!(plan_page(&s).contains("<b>mybot on alpha</b>"));
}

#[test]
fn a_codex_variable_wins_over_an_inherited_claude_variable() {
    let s = Sandbox::new();
    let repo = commented_plan(&s, "alpha");
    assert_ok(&reply_with(
        &s,
        &repo,
        &[
            ("CLAUDECODE", "1"),
            ("CLAUDE_CODE_SESSION_ID", "claude-1"),
            ("CODEX_THREAD_ID", "thread-1"),
        ],
        "Week 2.",
    ));
    let events = reply_events(&s);
    assert_eq!(events[0]["agent"], "codex");
    assert_eq!(events[0]["session"], "thread-1");
    assert!(plan_page(&s).contains("<b>codex on alpha</b>"));
}

#[test]
fn an_old_reply_keeps_its_label_and_an_imported_reply_names_its_source() {
    let s = Sandbox::new();
    commented_plan(&s, "alpha");
    let events = docs_dir(&s, "alpha").join("plan/comments");
    let reply = |file: &str, at: &str, author: &str, extra: &str| {
        write(
            &events.join(format!("{COMMENT_ID}.reply.{file}.json")),
            &format!(
                r#"{{"kind":"reply","to":"{COMMENT_ID}","at":"{at}","author":"{author}","status":"open","body":"b"{extra}}}"#
            ),
        );
    };
    reply("1", "20261204T100000.000Z", "agent@west", "");
    reply(
        "2",
        "20261204T100100.000Z",
        "agent@claude-0a1b2c3d",
        r#","imported_from":"other-tool""#,
    );
    reply("3", "20261204T100200.000Z", "sam", "");
    let html = plan_page(&s);
    assert!(html.contains("<b>Agent on west</b>"), "{html}");
    assert!(
        html.contains("<b>claude-0a1b2c3d (other-tool)</b>"),
        "{html}"
    );
    assert!(!html.contains("Agent on claude-0a1b2c3d"), "{html}");
    assert!(html.contains("<b>Sam</b>"), "{html}");
}

#[test]
fn an_event_with_an_unknown_field_still_reads() {
    let s = Sandbox::new();
    let repo = commented_plan(&s, "alpha");
    write(
        &docs_dir(&s, "alpha").join(format!("plan/comments/{COMMENT_ID}.reply.1.json")),
        &format!(
            r#"{{"kind":"reply","to":"{COMMENT_ID}","at":"20261204T100000.000Z","author":"agent@west","agent":"codex","session":"thread-1","mood":"calm","status":"done","body":"Later field."}}"#
        ),
    );
    let out = s.az("alpha", &repo, &["comments", "plan"]);
    assert_ok(&out);
    assert!(!stderr(&out).contains("cannot read"), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("agent@west (codex) (done): Later field."),
        "{}",
        stdout(&out)
    );
    let html = plan_page(&s);
    assert!(html.contains("<b>codex on west</b>"), "{html}");
}

const SESSION: &str = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";
const CLAUDE: [(&str, &str); 2] = [("CLAUDECODE", "1"), ("CLAUDE_CODE_SESSION_ID", SESSION)];

// A repo of project myapp on branch feature-x with one commit, and a plan
// in review that the store already holds.
fn repo_in_review(s: &Sandbox, dir: &Path) -> PathBuf {
    s.setup("alpha");
    write(&dir.join("az.toml"), "[project]\nname = \"myapp\"\n");
    s.git(dir, &["init", "--quiet"]);
    assert_ok(&s.az("alpha", dir, &["init"]));
    s.git(dir, &["add", "az.toml"]);
    s.git(dir, &["commit", "--quiet", "-m", "start"]);
    s.git(dir, &["checkout", "--quiet", "-b", "feature-x"]);
    write(
        &docs_dir(s, "alpha").join("plan/index.md"),
        "---\ntitle: plan\nstatus: awaiting_approval\n---\n\nShip it.\n",
    );
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    dir.to_path_buf()
}

fn review(s: &Sandbox, cwd: &Path, doc: &str, vars: &[(&str, &str)]) -> Output {
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        cwd,
        &["review", doc, "--poll", "1", "--timeout", "1"],
    );
    for (name, value) in vars {
        cmd.env(name, value);
    }
    let out = cmd.output().unwrap();
    assert_ok(&out);
    out
}

fn records(dir: &Path) -> Vec<(String, serde_json::Value)> {
    let mut out: Vec<(String, serde_json::Value)> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| {
                    let text = std::fs::read_to_string(e.path()).unwrap();
                    let value = serde_json::from_str(&text).unwrap();
                    (text, value)
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort_by_key(|(_, v)| v["at"].as_str().unwrap_or("").to_string());
    out
}

fn login() -> String {
    let out = std::process::Command::new("id")
        .arg("-un")
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

fn row(key: &str, value: &str) -> String {
    format!("<dt>{key}</dt><dd>{value}</dd>")
}

#[test]
fn review_records_branch_commit_and_uncommitted_count() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    write(
        &repo.join("az.toml"),
        "[project]\nname = \"myapp\"\n# edit\n",
    );
    write(&repo.join("a.txt"), "a\n");
    write(&repo.join("b.txt"), "b\n");
    review(&s, &repo, "plan", &CLAUDE);
    let docs = docs_dir(&s, "alpha");
    let found = records(&docs.join("plan/provenance"));
    assert_eq!(found.len(), 1, "{found:?}");
    let r = &found[0].1;
    assert_eq!(r["agent"], "claude");
    assert_eq!(r["session"], SESSION);
    assert_eq!(r["machine"], "alpha");
    assert_eq!(r["user"], login().as_str());
    assert_eq!(r["project"], "myapp");
    assert_eq!(r["branch"], "feature-x");
    assert_eq!(r["commit"], s.git(&repo, &["rev-parse", "HEAD"]).as_str());
    assert_eq!(r["uncommitted"], 3);
    assert_eq!(r["linked"], false);
    let real = std::fs::canonicalize(&repo).unwrap();
    assert_eq!(r["worktree"], real.display().to_string().as_str());
    assert_eq!(
        r["blob"],
        s.git(&docs, &["hash-object", "--", "plan/index.md"])
            .as_str()
    );
    let pushed = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(
        pushed.contains("projects/myapp/docs/plan/provenance/"),
        "{pushed}"
    );
}

#[test]
fn a_second_review_with_no_change_writes_no_record() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    let dir = docs_dir(&s, "alpha").join("plan/provenance");
    review(&s, &repo, "plan", &CLAUDE);
    review(&s, &repo, "plan", &CLAUDE);
    assert_eq!(records(&dir).len(), 1);
    write(&repo.join("a.txt"), "a\n");
    review(&s, &repo, "plan", &CLAUDE);
    let found = records(&dir);
    assert_eq!(found.len(), 2);
    assert_eq!(found[1].1["uncommitted"], 1);
}

#[test]
fn a_worktree_under_home_shows_with_a_tilde() {
    let s = Sandbox::new();
    let main = repo_in_review(&s, &s.root.join("home/Developer/myapp"));
    s.git(&main, &["checkout", "--quiet", "main"]);
    s.git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "../myapp-wt/feature-x",
            "feature-x",
        ],
    );
    let tree = s.root.join("home/Developer/myapp-wt/feature-x");
    review(&s, &tree, "plan", &CLAUDE);
    let found = records(&docs_dir(&s, "alpha").join("plan/provenance"));
    assert_eq!(found.len(), 1);
    let (text, r) = &found[0];
    assert_eq!(r["worktree"], "~/Developer/myapp-wt/feature-x");
    assert_eq!(r["linked"], true);
    assert_eq!(r["branch"], "feature-x");
    let home = s.root.join("home");
    for path in [home.clone(), std::fs::canonicalize(&home).unwrap()] {
        assert!(!text.contains(&path.display().to_string()), "{text}");
    }
}

#[test]
fn the_doc_list_and_the_comments_skip_the_provenance_folder() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    let docs = docs_dir(&s, "alpha");
    write(
        &docs.join("spec/index.md"),
        "---\ntitle: spec\nstatus: awaiting_approval\n---\n\nA spec.\n",
    );
    review(&s, &repo, "plan", &CLAUDE);
    review(&s, &repo, "spec", &CLAUDE);
    assert_eq!(records(&docs.join("plan/provenance")).len(), 1);
    assert_eq!(records(&docs.join("spec/provenance")).len(), 1);
    for doc in ["plan", "spec"] {
        let out = s.az("alpha", &repo, &["comments", doc]);
        assert_ok(&out);
        assert_eq!(stderr(&out), "", "{doc}");
    }
    let project = page_of(&s, "alpha", "/p/myapp");
    assert!(
        project.contains("/p/myapp/docs/plan\"") && project.contains("/p/myapp/docs/spec\""),
        "{project}"
    );
    assert!(!project.contains("provenance"), "{project}");
    let spec = page_of(&s, "alpha", "/p/myapp/docs/spec");
    assert!(
        summary(&spec).starts_with("Details · claude on alpha · feature-x @ "),
        "{spec}"
    );
}

// The Details element of a page: the text of its summary, and the element.
fn details(html: &str) -> &str {
    let start = html
        .find("<section class=\"meta-details\">")
        .expect("no Details element");
    let rest = &html[start..];
    &rest[..rest.find("</section>").unwrap()]
}

fn summary(html: &str) -> String {
    let element = details(html);
    let start = element.find("<h3>").unwrap() + "<h3>".len();
    element[start..element.find("</h3>").unwrap()].to_string()
}

#[test]
fn metadata_lives_in_the_details_panel() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    review(&s, &repo, "plan", &CLAUDE);
    let html = plan_page(&s);
    let panel = html
        .split_once("data-panel=\"details\"")
        .unwrap()
        .1
        .split_once("data-panel=\"changes\"")
        .unwrap()
        .0;
    assert!(panel.contains("class=\"meta-dl\""));
}

#[test]
fn details_show_the_latest_record_and_mark_a_changed_doc() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    review(&s, &repo, "plan", &[("CODEX_THREAD_ID", "thread-1")]);
    write(&repo.join("a.txt"), "a\n");
    write(&repo.join("b.txt"), "b\n");
    review(&s, &repo, "plan", &CLAUDE);
    let commit = s.git(&repo, &["rev-parse", "HEAD"]);
    let html = plan_page(&s);
    let folded = format!(
        "Details · claude on alpha · feature-x @ {} · 2 uncommitted",
        &commit[..12]
    );
    assert_eq!(summary(&html), folded);
    let element = details(&html);
    for (key, value) in [("User", login()), ("Project", "myapp".to_string())] {
        assert!(element.contains(&row(key, &value)), "{key}: {element}");
    }
    let worktree = format!("{} (main)", std::fs::canonicalize(&repo).unwrap().display());
    assert_eq!(shown(element, "Worktree"), worktree, "{element}");
    assert!(
        element.contains(&format!(
            "<dt>Session</dt><dd title=\"{SESSION}\">{}</dd>",
            &SESSION[..8]
        )),
        "{element}"
    );
    for moved in [
        "Handed off by",
        "Branch",
        "Commit",
        "Uncommitted",
        "Changed",
    ] {
        assert!(
            !element.contains(&format!("<dt>{moved}</dt>")),
            "{moved}: {element}"
        );
    }
    let rows = [
        "Path",
        "User",
        "Project",
        "Worktree",
        "Session",
        "First synced",
        "Revisions",
        "status",
        "title",
    ];
    assert_eq!(keys(element), rows, "{element}");
    assert!(!html.contains("codex on alpha"), "{html}");
    write(
        &docs_dir(&s, "alpha").join("plan/index.md"),
        "---\ntitle: plan\nstatus: awaiting_approval\n---\n\nShip it later.\n",
    );
    let changed = plan_page(&s);
    assert_eq!(summary(&changed), format!("{folded} · doc changed"));
    assert_eq!(keys(details(&changed)), rows, "{changed}");
}

fn keys(element: &str) -> Vec<&str> {
    element
        .split("<dt>")
        .skip(1)
        .map(|rest| &rest[..rest.find("</dt>").unwrap()])
        .collect()
}

// The inner HTML of the value of row `key`.
fn cell<'a>(element: &'a str, key: &str) -> &'a str {
    let dt = format!("<dt>{key}</dt><dd");
    let start = element
        .find(&dt)
        .unwrap_or_else(|| panic!("no {key} row: {element}"))
        + dt.len();
    let rest = &element[start..];
    let rest = &rest[rest.find('>').unwrap() + 1..];
    &rest[..rest.find("</dd>").unwrap()]
}

// The text of row `key`, without its copy button.
fn shown(element: &str, key: &str) -> String {
    let before_button = cell(element, key).split("<button").next().unwrap();
    let mut text = String::new();
    let mut in_tag = false;
    for c in before_button.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            c if !in_tag => text.push(c),
            _ => {}
        }
    }
    unescape(&text)
}

// The value that the copy button of row `key` carries, as the page writes it.
fn copy_attr<'a>(element: &'a str, key: &str) -> Option<&'a str> {
    let cell = cell(element, key);
    let attr = "data-copy-value=\"";
    let rest = &cell[cell.find(attr)? + attr.len()..];
    Some(&rest[..rest.find('"').unwrap()])
}

fn copied(element: &str, key: &str) -> Option<String> {
    copy_attr(element, key).map(unescape)
}

#[test]
fn the_path_row_names_the_doc_file_in_the_store() {
    let s = Sandbox::new();
    s.cache("alpha");
    let docs = docs_dir(&s, "alpha");
    write(
        &docs.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nOne.\n",
    );
    write(
        &docs.join("spec/index.md"),
        "---\ntitle: spec\n---\n\nA spec.\n",
    );
    let store = s.a3t_home("alpha");
    write(
        &store.join("user/docs/handoff/index.md"),
        "---\ntitle: handoff\n---\n\nx\n",
    );
    let roots = [
        store.display().to_string(),
        std::fs::canonicalize(&store).unwrap().display().to_string(),
    ];
    for (page, path) in [
        (
            "/p/myapp/docs/plan",
            "~/.a3t/projects/myapp/docs/plan/index.md",
        ),
        (
            "/p/myapp/docs/spec",
            "~/.a3t/projects/myapp/docs/spec/index.md",
        ),
        ("/u/docs/handoff", "~/.a3t/user/docs/handoff/index.md"),
    ] {
        let html = page_of(&s, "alpha", page);
        let element = details(&html);
        assert_eq!(keys(element).first(), Some(&"Path"), "{page}: {element}");
        assert_eq!(shown(element, "Path"), path, "{page}: {element}");
        assert_eq!(copied(element, "Path").as_deref(), Some(path), "{page}");
        for root in &roots {
            assert!(!html.contains(root.as_str()), "{page} shows {root}");
        }
    }
}

#[test]
fn copy_buttons_sit_on_the_path_and_the_worktree_rows_only() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    review(&s, &repo, "plan", &CLAUDE);
    let html = plan_page(&s);
    let element = details(&html);
    let with_copy: Vec<&str> = keys(element)
        .into_iter()
        .filter(|key| copy_attr(element, key).is_some())
        .collect();
    assert_eq!(with_copy, ["Path", "Worktree"], "{element}");
    assert_eq!(element.matches("<button").count(), 2, "{element}");
    let worktree = std::fs::canonicalize(&repo).unwrap().display().to_string();
    assert_eq!(shown(element, "Worktree"), format!("{worktree} (main)"));
    assert_eq!(copied(element, "Worktree"), Some(worktree));
    for (key, name) in [("Path", "path"), ("Worktree", "worktree")] {
        let cell = cell(element, key);
        let start = cell.find("<button").expect("a copy button");
        let button = &cell[start..start + cell[start..].find("</button>").unwrap()];
        for attr in [
            "<button type=\"button\" class=\"meta-copy\"".to_string(),
            format!("aria-label=\"Copy {name}\""),
            format!("title=\"Copy {name}\""),
            format!("data-copy-toast=\"Copied {name}\""),
            "data-copy-value=\"".to_string(),
            "<svg viewBox=\"0 0 24 24\" aria-hidden=\"true\"".to_string(),
        ] {
            assert!(button.contains(&attr), "{key} lacks {attr}: {button}");
        }
        let mut text = String::new();
        let mut in_tag = false;
        for c in button.chars() {
            match c {
                '<' => in_tag = true,
                '>' => in_tag = false,
                c if !in_tag => text.push(c),
                _ => {}
            }
        }
        assert_eq!(text.trim(), "", "{key} shows text: {button}");
    }
    let linked = s.root.join("linked");
    s.git(
        &repo,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            linked.to_str().unwrap(),
        ],
    );
    review(&s, &linked, "plan", &CLAUDE);
    let html = plan_page(&s);
    let element = details(&html);
    let worktree = std::fs::canonicalize(&linked)
        .unwrap()
        .display()
        .to_string();
    assert_eq!(shown(element, "Worktree"), format!("{worktree} (linked)"));
    assert_eq!(copied(element, "Worktree"), Some(worktree));
}

#[test]
fn the_summary_names_agent_host_branch_commit_and_uncommitted_count() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    for file in ["a.txt", "b.txt", "c.txt"] {
        write(&repo.join(file), "x\n");
    }
    review(&s, &repo, "plan", &[("CODEX_THREAD_ID", "thread-1")]);
    let commit = s.git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(
        summary(&plan_page(&s)),
        format!(
            "Details · codex on alpha · feature-x @ {} · 3 uncommitted",
            &commit[..12]
        )
    );
    let clean = s.root.join("clean");
    s.git(
        &repo,
        &[
            "worktree",
            "add",
            "--quiet",
            "--detach",
            clean.to_str().unwrap(),
        ],
    );
    review(&s, &clean, "plan", &CLAUDE);
    assert_eq!(
        summary(&plan_page(&s)),
        format!("Details · claude on alpha · {}", &commit[..12])
    );
}

#[test]
fn a_doc_with_no_record_shows_the_plain_summary() {
    let s = Sandbox::new();
    s.setup("alpha");
    let docs = docs_dir(&s, "alpha");
    write(
        &docs.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nOne.\n",
    );
    write(&docs.join("bare/index.md"), "No frontmatter.\n");
    let unsynced = page_of(&s, "alpha", "/p/myapp/docs/bare");
    assert_eq!(summary(&unsynced), "Details");
    assert_eq!(keys(details(&unsynced)), ["Path"], "{unsynced}");
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    let html = plan_page(&s);
    assert_eq!(summary(&html), "Details");
    assert!(details(&html).contains(&row("Revisions", "1")), "{html}");
    let bare = page_of(&s, "alpha", "/p/myapp/docs/bare");
    assert_eq!(summary(&bare), "Details");
}

#[test]
fn recorded_values_are_escaped_in_the_summary_and_the_title() {
    let s = Sandbox::new();
    s.cache("alpha");
    let docs = docs_dir(&s, "alpha");
    write(
        &docs.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nOne.\n",
    );
    write(
        &docs.join("plan/provenance/record.1.json"),
        r#"{"at":"20261204T100000.000Z","agent":"<i>bot</i>","session":"s\"><script>x()</script>","machine":"e&st","user":"u<s>","worktree":"~/a\"<b>&c","branch":"feat<b>\"x\"&y","commit":"0123456789abcdef","uncommitted":1,"blob":"none"}"#,
    );
    let html = plan_page(&s);
    for raw in [
        "<i>bot",
        "<b>\"x",
        "<script>x()",
        "e&st",
        "u<s>",
        "a\"<b>",
        "\"><script",
    ] {
        assert!(!html.contains(raw), "{raw}: {html}");
    }
    let folded = summary(&html);
    assert!(!folded.contains(['<', '>', '"']), "{folded}");
    assert_eq!(
        unescape(&folded),
        "Details · <i>bot</i> on e&st · feat<b>\"x\"&y @ 0123456789ab · 1 uncommitted · doc changed"
    );
    let element = details(&html);
    let row_at = element.find("<dt>Session</dt><dd title=\"").unwrap();
    let rest = &element[row_at + "<dt>Session</dt><dd title=\"".len()..];
    let (title, rest) = rest.split_once("\">").unwrap();
    let shown = &rest[..rest.find("</dd>").unwrap()];
    assert!(!title.contains(['<', '>', '"']), "{title}");
    assert!(!shown.contains(['<', '>', '"']), "{shown}");
    assert_eq!(unescape(title), "s\"><script>x()</script>");
    assert_eq!(unescape(shown), "s\"><scri");
    let raw = copy_attr(element, "Worktree").expect("a copy button on the Worktree row");
    assert!(!raw.contains(['<', '>', '"']), "{raw}");
    assert!(!raw.contains("&c"), "{raw}");
    assert_eq!(unescape(raw), "~/a\"<b>&c");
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
#[test]
fn a_doc_with_no_record_shows_first_synced_and_revisions() {
    let s = Sandbox::new();
    s.setup("east");
    let east = docs_dir(&s, "east");
    write(
        &east.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nOne.\n",
    );
    write(
        &east.join("old/index.md"),
        "---\ntitle: old\nimported_from: other-tool:old.md\n---\n\nOld.\n",
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.setup("west");
    let west = docs_dir(&s, "west");
    write(
        &west.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nTwo.\n",
    );
    write(
        &west.join("old/index.md"),
        "---\ntitle: old\nimported_from: other-tool:old.md\n---\n\nNew.\n",
    );
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let log = git(
        &s.a3t_home("west"),
        &[
            "log",
            "--format=%s",
            "--",
            "projects/myapp/docs/plan/index.md",
        ],
    );
    assert_eq!(log, "az: sync from west\naz: sync from east");
    let first = git_command()
        .arg("-C")
        .arg(s.a3t_home("west"))
        .args([
            "log",
            "--reverse",
            "--date=format-local:%Y-%m-%d",
            "--format=%cd",
            "--",
            "projects/myapp/docs/plan/index.md",
        ])
        .env("TZ", "UTC")
        .output()
        .unwrap();
    let day = String::from_utf8_lossy(&first.stdout)
        .lines()
        .next()
        .unwrap()
        .to_string();
    let html = page_of(&s, "west", "/p/myapp/docs/plan");
    assert!(
        html.contains(&row("First synced", &format!("east, {day}"))),
        "{html}"
    );
    assert!(html.contains(&row("Revisions", "2")), "{html}");
    assert!(!html.contains("<dt>Handed off by</dt>"), "{html}");
    let old = page_of(&s, "west", "/p/myapp/docs/old");
    assert!(
        old.contains(&row("First synced", "imported on east")),
        "{old}"
    );
    assert!(old.contains(&row("Revisions", "2")), "{old}");
}

#[test]
fn a_round_answer_names_its_agent() {
    let s = Sandbox::new();
    let repo = commented_plan(&s, "alpha");
    let round = "s-20261204T090100000-a";
    write(
        &docs_dir(&s, "alpha").join(format!("plan/comments/{round}.json")),
        &format!(
            r#"{{"kind":"round","id":"{round}","at":"20261204T090100.000Z","author":"sam","comments":["{COMMENT_ID}"],"blob":"0123"}}"#
        ),
    );
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        &repo,
        &["review", "plan", "--done"],
    );
    for (name, value) in CLAUDE {
        cmd.env(name, value);
    }
    assert_ok(&cmd.output().unwrap());
    let answer = std::fs::read_dir(docs_dir(&s, "alpha").join("plan/comments"))
        .unwrap()
        .flatten()
        .find(|e| e.file_name().to_string_lossy().contains(".answer."))
        .unwrap();
    let event: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(answer.path()).unwrap()).unwrap();
    assert_eq!(event["author"], "agent@alpha");
    assert_eq!(event["agent"], "claude");
    assert_eq!(event["session"], SESSION);
    assert!(!docs_dir(&s, "alpha").join("plan/provenance").exists());
}

#[test]
fn a_worktree_with_no_home_folder_keeps_only_its_name() {
    let s = Sandbox::new();
    let main = repo_in_review(&s, &s.root.join("home/Developer/myapp"));
    s.git(&main, &["checkout", "--quiet", "main"]);
    s.git(
        &main,
        &[
            "worktree",
            "add",
            "--quiet",
            "../myapp-wt/feature-x",
            "feature-x",
        ],
    );
    let tree = s.root.join("home/Developer/myapp-wt/feature-x");
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        &tree,
        &["review", "plan", "--poll", "1", "--timeout", "1"],
    );
    cmd.env_remove("HOME");
    assert_ok(&cmd.output().unwrap());
    let found = records(&docs_dir(&s, "alpha").join("plan/provenance"));
    assert_eq!(found.len(), 1);
    let (text, r) = &found[0];
    assert_eq!(r["worktree"], "feature-x");
    for path in [s.root.clone(), std::fs::canonicalize(&s.root).unwrap()] {
        assert!(!text.contains(&path.display().to_string()), "{text}");
    }
}

#[test]
fn a_review_from_another_branch_at_the_same_commit_writes_a_record() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    let dir = docs_dir(&s, "alpha").join("plan/provenance");
    review(&s, &repo, "plan", &CLAUDE);
    s.git(&repo, &["checkout", "--quiet", "-b", "feature-y"]);
    review(&s, &repo, "plan", &CLAUDE);
    let found = records(&dir);
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[1].1["branch"], "feature-y");
}

#[test]
fn a_review_from_another_machine_with_no_session_writes_a_record() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    review(&s, &repo, "plan", &[]);
    s.setup("beta");
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "beta",
        &repo,
        &["review", "plan", "--poll", "1", "--timeout", "1"],
    );
    let out = cmd.output().unwrap();
    assert_ok(&out);
    let found = records(
        &s.a3t_home("beta")
            .join("projects/myapp/docs/plan/provenance"),
    );
    assert_eq!(found.len(), 2, "{found:?}");
    let machines: Vec<&str> = found
        .iter()
        .map(|(_, r)| r["machine"].as_str().unwrap())
        .collect();
    assert!(
        machines.contains(&"alpha") && machines.contains(&"beta"),
        "{machines:?}"
    );
}

#[test]
fn the_uncommitted_count_holds_when_git_hides_untracked_files() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("work"));
    s.git(&repo, &["config", "status.showUntrackedFiles", "no"]);
    write(
        &repo.join("az.toml"),
        "[project]\nname = \"myapp\"\n# edit\n",
    );
    write(&repo.join("notes/a.txt"), "a\n");
    write(&repo.join("notes/b.txt"), "b\n");
    review(&s, &repo, "plan", &CLAUDE);
    let found = records(&docs_dir(&s, "alpha").join("plan/provenance"));
    assert_eq!(found[0].1["uncommitted"], 3, "{found:?}");
}

#[test]
fn a_folder_doc_serves_no_file_under_its_provenance_folder() {
    let s = Sandbox::new();
    s.cache("alpha");
    let spec = docs_dir(&s, "alpha").join("spec");
    write(&spec.join("index.md"), "---\ntitle: spec\n---\n\nA spec.\n");
    write(&spec.join("chart.png"), "png");
    write(&spec.join("provenance/chart.png"), "png");
    write(&spec.join("Provenance/other.png"), "png");
    assert_eq!(
        served(&s, "alpha", "/p/myapp/docs/spec/files/chart.png").0,
        200
    );
    for path in ["provenance/chart.png", "Provenance/other.png"] {
        let (status, _) = served(&s, "alpha", &format!("/p/myapp/docs/spec/files/{path}"));
        assert_eq!(status, 404, "{path}");
    }
}

#[test]
fn a_home_that_is_no_folder_keeps_only_the_worktree_name() {
    let s = Sandbox::new();
    let repo = repo_in_review(&s, &s.root.join("home/Developer/myapp"));
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        &repo,
        &["review", "plan", "--poll", "1", "--timeout", "1"],
    );
    cmd.env("HOME", "/dev/null");
    assert_ok(&cmd.output().unwrap());
    let found = records(&docs_dir(&s, "alpha").join("plan/provenance"));
    assert_eq!(found.len(), 1);
    let (text, r) = &found[0];
    assert_eq!(r["worktree"], "myapp");
    for path in [s.root.clone(), std::fs::canonicalize(&s.root).unwrap()] {
        assert!(!text.contains(&path.display().to_string()), "{text}");
    }
}

#[test]
fn one_worktree_with_two_projects_writes_a_record_for_each() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.root.join("work");
    write(
        &repo.join("apps/one/az.toml"),
        "[project]\nname = \"myapp\"\n",
    );
    write(
        &repo.join("apps/two/az.toml"),
        "[project]\nname = \"otherapp\"\n",
    );
    s.git(&repo, &["init", "--quiet"]);
    s.git(&repo, &["add", "."]);
    s.git(&repo, &["commit", "--quiet", "-m", "start"]);
    write(
        &s.a3t_home("alpha").join("user/docs/handoff/index.md"),
        "---\ntitle: handoff\nstatus: awaiting_approval\n---\n\nx\n",
    );
    for dir in ["apps/one", "apps/two"] {
        let mut cmd = s.command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &repo.join(dir),
            &[
                "review",
                "--user",
                "handoff",
                "--poll",
                "1",
                "--timeout",
                "1",
            ],
        );
        for (name, value) in CLAUDE {
            cmd.env(name, value);
        }
        assert_ok(&cmd.output().unwrap());
    }
    let found = records(&s.a3t_home("alpha").join("user/docs/handoff/provenance"));
    let projects: Vec<&str> = found
        .iter()
        .map(|(_, r)| r["project"].as_str().unwrap())
        .collect();
    assert_eq!(projects, ["myapp", "otherapp"], "{found:?}");
    let html = page_of(&s, "alpha", "/u/docs/handoff");
    assert!(
        summary(&html).starts_with("Details · claude on alpha · "),
        "{html}"
    );
    assert!(
        details(&html).contains(&row("Project", "otherapp")),
        "{html}"
    );
}

#[test]
fn a_doc_asked_in_another_case_keeps_its_history_and_its_path() {
    let s = Sandbox::new();
    s.setup("alpha");
    let docs = docs_dir(&s, "alpha");
    write(
        &docs.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nOne.\n",
    );
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    write(
        &docs.join("plan/index.md"),
        "---\ntitle: plan\n---\n\nTwo.\n",
    );
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    if !docs.join("PLAN/index.md").exists() {
        return;
    }
    let path = "~/.a3t/projects/myapp/docs/plan/index.md";
    for page in ["/p/myapp/docs/PLAN", "/p/MYAPP/docs/PLAN"] {
        let html = page_of(&s, "alpha", page);
        let element = details(&html);
        assert!(
            element.contains(&row("Revisions", "2")),
            "{page}: {element}"
        );
        assert_eq!(shown(element, "Path"), path, "{page}: {element}");
        assert_eq!(copied(element, "Path").as_deref(), Some(path), "{page}");
    }
}
