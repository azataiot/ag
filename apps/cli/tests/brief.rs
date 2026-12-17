mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::process::Output;

const SESSION: &str = "0a1b2c3d-4e5f-6071-8293-a4b5c6d7e8f9";
const ADDRESS: &str = "https://a3t.example";

fn store(s: &Sandbox) -> PathBuf {
    s.a3t_home("east")
}

fn docs_dir(s: &Sandbox) -> PathBuf {
    store(s).join("projects/myapp/docs")
}

fn set_up(s: &Sandbox) {
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", ADDRESS]));
}

// A folder with no az.toml in it or above it.
fn elsewhere(s: &Sandbox) -> PathBuf {
    let dir = s.root.join("elsewhere");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn brief(s: &Sandbox, cwd: &Path, arg: &str) -> Output {
    s.az("east", cwd, &["brief", arg])
}

fn event(dir: &Path, file: &str, json: &str) {
    write(&dir.join(file), json);
}

fn comment(dir: &Path, id: &str, body: &str) {
    event(
        dir,
        &format!("{id}.json"),
        &format!(
            r#"{{"kind":"comment","id":"{id}","at":"20261204T090000.000Z","author":"sam","quote":"","body":"{body}"}}"#
        ),
    );
}

fn round(dir: &Path, id: &str, at: &str, comments: &[&str]) {
    let list: Vec<String> = comments.iter().map(|c| format!("\"{c}\"")).collect();
    event(
        dir,
        &format!("round.{id}.json"),
        &format!(
            r#"{{"kind":"round","id":"{id}","at":"{at}","author":"sam","comments":[{}],"blob":"ab"}}"#,
            list.join(",")
        ),
    );
}

// The plan of the example: three open comments, one done, two rounds of
// which the second is open, and two questions of which one is answered.
fn plan_in_review(s: &Sandbox) {
    set_up(s);
    let docs = docs_dir(s);
    write(
        &docs.join("plan/index.md"),
        concat!(
            "---\ntitle: Rate limit plan\ntype: plan\nstatus: in-review\n---\n\n",
            "Limit each client.\n\n",
            ":::question\nkey: window\nWhich window?\n- [ ] One minute\n- [ ] One hour\n:::\n\n",
            ":::question\nkey: burst\nAllow a burst?\n- [ ] Yes\n- [ ] No\n:::\n",
        ),
    );
    let comments = docs.join("plan/comments");
    for (id, body) in [
        ("c-20261204T090000000-a", "Which clients?"),
        ("c-20261204T090000000-b", "Name the store."),
        ("c-20261204T090000000-c", "Add a test."),
        ("c-20261204T090000000-d", "Fix the typo."),
    ] {
        comment(&comments, id, body);
    }
    event(
        &comments,
        "reply.d.json",
        r#"{"kind":"reply","to":"c-20261204T090000000-d","at":"20261204T091000.000Z","author":"agent@east","status":"done","body":"Fixed."}"#,
    );
    round(
        &comments,
        "s-20261204T092000000-one",
        "20261204T092000.000Z",
        &["c-20261204T090000000-d"],
    );
    event(
        &comments,
        "answer.one.json",
        r#"{"kind":"answer","round":"s-20261204T092000000-one","at":"20261204T093000.000Z","author":"agent@east"}"#,
    );
    round(
        &comments,
        "s-20261204T094000000-two",
        "20261204T094000.000Z",
        &[
            "c-20261204T090000000-a",
            "c-20261204T090000000-b",
            "c-20261204T090000000-c",
        ],
    );
    event(
        &comments,
        "question.burst.json",
        r#"{"kind":"question","id":"q-1","question":"burst","at":"20261204T095000.000Z","author":"sam","choices":["Yes"]}"#,
    );
}

// A checkout of myapp on main with one commit and two new files.
fn checkout(s: &Sandbox, name: &str) -> PathBuf {
    let repo = s.repo(name, "[project]\nname = \"myapp\"\n");
    s.git(&repo, &["add", "az.toml"]);
    s.git(&repo, &["commit", "--quiet", "-m", "start"]);
    write(&repo.join("a.txt"), "a\n");
    write(&repo.join("b.txt"), "b\n");
    repo
}

fn hand_off(s: &Sandbox, repo: &Path, doc: &str) {
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "east",
        repo,
        &["review", doc, "--poll", "1", "--timeout", "1"],
    );
    cmd.env("CLAUDECODE", "1")
        .env("CLAUDE_CODE_SESSION_ID", SESSION);
    assert_ok(&cmd.output().unwrap());
}

fn example(s: &Sandbox, repo: &Path) -> String {
    let commit = s.git(repo, &["rev-parse", "HEAD"]);
    let worktree = std::fs::canonicalize(repo).unwrap();
    [
        "doc       Rate limit plan (type plan, status in-review)".to_string(),
        format!("address   {ADDRESS}/p/myapp/docs/plan"),
        "file      ~/a3t-east/projects/myapp/docs/plan/index.md".to_string(),
        "in repo   ./a3t/docs/plan/index.md in a checkout of myapp, after `ag init`".to_string(),
        "round     2 sent to agents, not answered. 3 open comments, 1 unanswered question"
            .to_string(),
        format!(
            "hand-off  claude on east, main @ {}, 2 uncommitted",
            &commit[..12]
        ),
        format!("          worktree {} (main)", worktree.display()),
        "next      ag comments plan --project myapp".to_string(),
        "          ag comments plan --project myapp reply --status done <id> \"<text>\""
            .to_string(),
        "          ag review plan --project myapp --done".to_string(),
        "          ag review plan --project myapp".to_string(),
    ]
    .join("\n")
}

#[test]
fn a_brief_names_the_doc_file_its_state_the_hand_off_and_the_next_commands() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let repo = checkout(&s, "work");
    hand_off(&s, &repo, "plan");
    let out = brief(&s, &elsewhere(&s), "/p/myapp/docs/plan");
    assert_ok(&out);
    assert_eq!(stdout(&out), example(&s, &repo));
    assert!(!stdout(&out).contains(SESSION));
    assert!(!stdout(&out).contains(&SESSION[..8]));
    assert_eq!(stderr(&out), "");
}

#[test]
fn a_brief_takes_a_full_address_a_fragment_a_query_and_a_trailing_slash() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let repo = checkout(&s, "work");
    hand_off(&s, &repo, "plan");
    let want = example(&s, &repo);
    for arg in [
        "https://a3t.example/p/myapp/docs/plan",
        "http://other.example:8443/p/myapp/docs/plan/",
        "https://a3t.example/p/myapp/docs/plan#c-20261204T090000000-a",
        "/p/myapp/docs/plan?from=ab",
        "/p/myapp/docs/plan/",
    ] {
        let out = brief(&s, &elsewhere(&s), arg);
        assert_ok(&out);
        assert_eq!(stdout(&out), want, "{arg}");
    }
}

#[test]
fn a_brief_of_a_user_doc_with_no_comments_round_or_record_says_so() {
    let s = Sandbox::new();
    set_up(&s);
    write(
        &store(&s).join("user/docs/ui-feedback/index.md"),
        "---\ntitle: UI feedback\ntype: viewer-feedback\n---\n\nNotes.\n",
    );
    let want = [
        "doc       UI feedback (type viewer-feedback)".to_string(),
        format!("address   {ADDRESS}/u/docs/ui-feedback"),
        "file      ~/a3t-east/user/docs/ui-feedback/index.md".to_string(),
        "round     none sent. 0 open comments, 0 unanswered questions".to_string(),
        "hand-off  none".to_string(),
        "next      ag comments ui-feedback --user".to_string(),
        "          ag comments ui-feedback --user reply --status done <id> \"<text>\"".to_string(),
        "          ag review ui-feedback --user".to_string(),
    ]
    .join("\n");
    for arg in [
        "/u/docs/ui-feedback",
        "https://a3t.example/u/docs/ui-feedback#a3t_comments",
    ] {
        let out = brief(&s, &elsewhere(&s), arg);
        assert_ok(&out);
        assert_eq!(stdout(&out), want, "{arg}");
    }
}

#[test]
fn a_brief_of_a_folder_doc_names_its_index_file() {
    let s = Sandbox::new();
    set_up(&s);
    write(
        &docs_dir(&s).join("spec/index.md"),
        "---\ntitle: Spec\n---\n\nA spec.\n",
    );
    let out = brief(&s, &elsewhere(&s), "/p/myapp/docs/spec");
    assert_ok(&out);
    let text = stdout(&out);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "doc       Spec");
    assert_eq!(lines[1], format!("address   {ADDRESS}/p/myapp/docs/spec"));
    assert_eq!(
        lines[2],
        "file      ~/a3t-east/projects/myapp/docs/spec/index.md"
    );
    assert_eq!(
        lines[3],
        "in repo   ./a3t/docs/spec/index.md in a checkout of myapp, after `ag init`"
    );
    assert_eq!(lines[6], "next      ag comments spec --project myapp");
}

#[test]
fn a_brief_of_a_sheet_names_its_tabs_in_order_and_the_file_of_each() {
    let s = Sandbox::new();
    set_up(&s);
    let dir = store(&s).join("projects/myapp/sheets/runs");
    write(
        &dir.join("sheet.toml"),
        "title = \"Runs\"\ntabs = [\"results\", \"b\"]\n",
    );
    write(&dir.join("results.csv"), "run,loss\nr1,2\n");
    write(&dir.join("b.csv"), "x\n");
    let want = [
        "sheet     Runs".to_string(),
        format!("address   {ADDRESS}/p/myapp/sheets/runs"),
        "in repo   ./a3t/sheets/runs/ in a checkout of myapp, after `ag init`".to_string(),
        "tabs      results  ~/a3t-east/projects/myapp/sheets/runs/results.csv".to_string(),
        "          b        ~/a3t-east/projects/myapp/sheets/runs/b.csv".to_string(),
    ]
    .join("\n");
    let out = brief(
        &s,
        &elsewhere(&s),
        "https://a3t.example/p/myapp/sheets/runs?tab=b",
    );
    assert_ok(&out);
    assert_eq!(stdout(&out), want);
    if dir.with_file_name("RUNS").exists() {
        let out = brief(&s, &elsewhere(&s), "/p/MYAPP/sheets/RUNS");
        assert_ok(&out);
        assert_eq!(stdout(&out), want);
    }
}

#[test]
fn a_brief_with_no_web_address_leaves_out_the_address_line() {
    let s = Sandbox::new();
    s.cache("east");
    write(
        &docs_dir(&s).join("plan/index.md"),
        "---\ntitle: plan\n---\n\nx\n",
    );
    let out = brief(&s, &elsewhere(&s), "/p/myapp/docs/plan");
    assert_ok(&out);
    assert!(!stdout(&out).contains("address"), "{}", stdout(&out));
    assert!(
        stdout(&out).starts_with("doc       plan\nfile      ~/a3t-east/"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_brief_refuses_an_address_that_names_no_doc_or_leaves_the_store() {
    let s = Sandbox::new();
    set_up(&s);
    write(
        &docs_dir(&s).join("plan/index.md"),
        "---\ntitle: plan\n---\n\nx\n",
    );
    write(&store(&s).join("projects/x.md"), "outside\n");
    for (arg, says) in [
        ("/p/myapp/../x", "\"..\""),
        ("/p/myapp/docs/..", "\"..\""),
        ("/p//docs/plan", "\"\""),
        ("/p/myapp/docs/%2e%2e", "%2e%2e"),
        ("/p/myapp/docs/a\\b", "a\\\\b"),
        ("/p/myapp", "a doc or a sheet"),
        ("/", "a doc or a sheet"),
        ("https://a3t.example", "a doc or a sheet"),
        ("a3t.example/p/myapp/docs/plan", "not a web path"),
        ("/p/myapp/pages/site", "no page"),
        ("/p/myapp/docs/nothing", "no doc"),
        ("/p/other/docs/plan", "no project"),
        ("/p/myapp/sheets/nothing", "no sheet"),
    ] {
        let out = brief(&s, &elsewhere(&s), arg);
        assert!(!out.status.success(), "{arg}: {}", stdout(&out));
        assert_eq!(stdout(&out), "", "{arg}");
        assert!(stderr(&out).contains(says), "{arg}: {}", stderr(&out));
    }
}

// A clean filter, such as the one of LFS, can write into .git when git
// hashes a file with filters on.
fn trace_filter(s: &Sandbox, command: &str) {
    write(
        &store(s).join(".git/info/attributes"),
        "*.md filter=trace\n",
    );
    s.git(&store(s), &["config", "filter.trace.clean", command]);
}

#[test]
fn a_brief_writes_nothing_and_opens_no_connection() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let repo = checkout(&s, "work");
    hand_off(&s, &repo, "plan");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let status = || {
        s.git(
            &store(&s),
            &["status", "--porcelain", "--untracked-files=all"],
        )
    };
    let before = status();
    let trace = s.root.join("filter-ran");
    trace_filter(&s, &format!("touch '{}'; cat", trace.display()));
    let (bin, log) = counting_git(&s);
    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &elsewhere(&s),
            &["brief", "/p/myapp/docs/plan"],
        )
        .env("PATH", path_with(&bin))
        .output()
        .unwrap();
    assert_ok(&out);
    assert!(
        stdout(&out).contains("hand-off  claude on east"),
        "{}",
        stdout(&out)
    );
    assert!(!trace.exists(), "the brief ran a git filter");
    assert!(!log.exists(), "{}", std::fs::read_to_string(&log).unwrap());
    s.git(&store(&s), &["config", "--unset", "filter.trace.clean"]);
    std::fs::remove_file(store(&s).join(".git/info/attributes")).unwrap();
    assert_eq!(status(), before);
}

// The record, the brief and the Details card all name the doc bytes as they
// are on disk, so a filter that changes the bytes in git marks no change.
#[test]
fn a_filter_of_the_store_marks_no_change_of_a_handed_off_doc() {
    let s = Sandbox::new();
    plan_in_review(&s);
    trace_filter(&s, "tr a-z A-Z");
    let repo = checkout(&s, "work");
    hand_off(&s, &repo, "plan");
    let out = brief(&s, &elsewhere(&s), "/p/myapp/docs/plan");
    assert_ok(&out);
    assert!(!stdout(&out).contains("doc changed"), "{}", stdout(&out));
    let html = page_of(&s, "east", "/p/myapp/docs/plan");
    let summary = &html[html.find("<h3>Details").unwrap()..];
    let summary = &summary[..summary.find("</h3>").unwrap()];
    assert!(summary.contains("claude on east"), "{summary}");
    assert!(!summary.contains("doc changed"), "{summary}");
}

#[test]
fn a_brief_of_a_doc_asked_in_another_case_names_it_as_stored() {
    let s = Sandbox::new();
    plan_in_review(&s);
    if !docs_dir(&s).join("PLAN/index.md").exists() {
        return;
    }
    let repo = checkout(&s, "work");
    hand_off(&s, &repo, "plan");
    let out = brief(&s, &elsewhere(&s), "/p/MYAPP/docs/PLAN");
    assert_ok(&out);
    assert_eq!(stdout(&out), example(&s, &repo));
}

fn run(s: &Sandbox, cwd: &Path, args: &[&str]) -> Output {
    s.az("east", cwd, args)
}

#[test]
fn each_next_command_of_a_brief_runs_from_a_folder_with_no_az_toml() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let repo = checkout(&s, "work");
    hand_off(&s, &repo, "plan");
    let away = elsewhere(&s);
    let text = stdout(&brief(&s, &away, "/p/myapp/docs/plan"));
    let next: Vec<&str> = text
        .lines()
        .skip_while(|l| !l.starts_with("next"))
        .map(|l| l[10..].trim_end())
        .collect();
    assert_eq!(next.len(), 4, "{text}");
    let mut seen = Vec::new();
    for command in next {
        let mut args: Vec<&str> = command
            .split_whitespace()
            .skip(1)
            .map(|arg| match arg {
                "<id>" => "c-20261204T090000000-a",
                "\"<text>\"" => "Every client.",
                other => other,
            })
            .collect();
        if args == ["review", "plan", "--project", "myapp"] {
            args.extend(["--poll", "1", "--timeout", "1"]);
        }
        let out = run(&s, &away, &args);
        assert_ok(&out);
        seen.push(stdout(&out));
    }
    assert!(seen[0].contains("Which clients?"), "{}", seen[0]);
    assert_eq!(seen[1], "replied to c-20261204T090000000-a (done)");
    assert!(
        seen[2].starts_with("answered round s-20261204T094000000-two"),
        "{}",
        seen[2]
    );
    assert_eq!(seen[3], "ended: status in-review. Stop waiting on plan.");
}

#[test]
fn url_with_a_project_prints_the_address_from_any_folder() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let out = run(&s, &elsewhere(&s), &["url", "plan", "--project", "myapp"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), format!("{ADDRESS}/p/myapp/docs/plan"));
}

#[test]
fn a_project_flag_takes_one_plain_project_name_and_never_the_user_flag() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let away = elsewhere(&s);
    for command in [
        &["comments", "plan"][..],
        &["url", "plan"],
        &["review", "plan", "--timeout", "0"],
    ] {
        for (project, says) in [
            ("..", "not a valid name"),
            ("../myapp", "not a valid name"),
            ("", "not a valid name"),
            ("other", "no project"),
        ] {
            let mut args = command.to_vec();
            args.extend(["--project", project]);
            let out = run(&s, &away, &args);
            assert!(!out.status.success(), "{args:?}: {}", stdout(&out));
            assert!(stderr(&out).contains(says), "{args:?}: {}", stderr(&out));
        }
        let mut args = command.to_vec();
        args.extend(["--project", "myapp", "--user"]);
        let out = run(&s, &away, &args);
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains("cannot be used with"), "{args:?}");
    }
}

#[test]
fn the_review_hint_names_the_project_flag() {
    let s = Sandbox::new();
    plan_in_review(&s);
    let plan = docs_dir(&s).join("plan/index.md");
    let text = std::fs::read_to_string(&plan).unwrap();
    write(&plan, &text.replace("status: in-review", "status: draft"));
    let out = run(
        &s,
        &elsewhere(&s),
        &["review", "plan", "--project", "myapp", "--timeout", "1"],
    );
    assert_ok(&out);
    assert!(
        stdout(&out).contains(
            "next: answer each comment with `ag comments --project myapp plan reply <id> --status addressed|done|declined|open \"<text>\"`, then run `ag review --project myapp plan --done` and `ag review --project myapp plan` again."
        ),
        "{}",
        stdout(&out)
    );
    let away = elsewhere(&s);
    for args in [
        &[
            "comments",
            "--project",
            "myapp",
            "plan",
            "reply",
            "c-20261204T090000000-a",
            "--status",
            "done",
            "Every client.",
        ][..],
        &["review", "--project", "myapp", "plan", "--done"],
        &["review", "--project", "myapp", "plan", "--timeout", "0"],
    ] {
        assert_ok(&run(&s, &away, args));
    }
}

fn record_of(s: &Sandbox, doc: &str) -> serde_json::Map<String, serde_json::Value> {
    let dir = docs_dir(s).join(format!("{doc}/provenance"));
    let files: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().collect();
    assert_eq!(files.len(), 1, "{dir:?}");
    let text = std::fs::read_to_string(files[0].path()).unwrap();
    serde_json::from_str(&text).unwrap()
}

#[test]
fn a_hand_off_with_a_project_flag_names_the_checkout_only_from_that_project() {
    let s = Sandbox::new();
    set_up(&s);
    for doc in ["from-other", "from-none", "from-myapp"] {
        write(
            &docs_dir(&s).join(format!("{doc}/index.md")),
            "---\ntitle: plan\nstatus: done\n---\n\nx\n",
        );
    }
    let other = s.repo("other-repo", "[project]\nname = \"other\"\n");
    s.git(&other, &["add", "az.toml"]);
    s.git(&other, &["commit", "--quiet", "-m", "start"]);
    let mine = checkout(&s, "work");
    for (doc, cwd) in [
        ("from-other", other.clone()),
        ("from-none", elsewhere(&s)),
        ("from-myapp", mine.clone()),
    ] {
        let mut cmd = s.command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &cwd,
            &["review", doc, "--project", "myapp", "--timeout", "0"],
        );
        cmd.env("CLAUDECODE", "1")
            .env("CLAUDE_CODE_SESSION_ID", SESSION);
        assert_ok(&cmd.output().unwrap());
    }
    let bare = [
        "agent", "at", "blob", "linked", "machine", "project", "session", "user",
    ];
    for doc in ["from-other", "from-none"] {
        let record = record_of(&s, doc);
        let mut keys: Vec<&str> = record.keys().map(String::as_str).collect();
        keys.sort();
        assert_eq!(keys, bare, "{doc}: {record:?}");
        assert_eq!(record["project"], "myapp", "{doc}");
        assert_eq!(record["linked"], false, "{doc}");
    }
    let record = record_of(&s, "from-myapp");
    let mut full = bare.to_vec();
    full.extend(["branch", "commit", "uncommitted", "worktree"]);
    full.sort();
    let mut keys: Vec<&str> = record.keys().map(String::as_str).collect();
    keys.sort();
    assert_eq!(keys, full, "{record:?}");
    assert_eq!(record["project"], "myapp");
    assert_eq!(record["branch"], "main");
    assert_eq!(record["uncommitted"], 2);
}

#[test]
fn a_brief_of_a_sheet_never_names_a_tab_file_that_links_out_of_the_store() {
    let s = Sandbox::new();
    set_up(&s);
    let dir = store(&s).join("projects/myapp/sheets/runs");
    write(
        &dir.join("sheet.toml"),
        "title = \"Runs\"\ntabs = [\"results\", \"b\"]\n",
    );
    let outside = s.root.join("outside-secret.csv");
    write(&outside, "x\n");
    std::os::unix::fs::symlink(&outside, dir.join("results.csv")).unwrap();
    write(&dir.join("b.csv"), "x\n");
    let out = brief(&s, &elsewhere(&s), "/p/myapp/sheets/runs");
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(!text.contains("outside-secret"), "{text}");
    assert!(
        stdout(&out).contains("results  refused:"),
        "{}",
        stdout(&out)
    );
    assert!(
        stdout(&out).contains("b        ~/a3t-east/projects/myapp/sheets/runs/b.csv"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_brief_of_a_sheet_names_only_a_tab_file_that_is_a_regular_file() {
    let s = Sandbox::new();
    set_up(&s);
    let dir = store(&s).join("projects/myapp/sheets/runs");
    write(
        &dir.join("sheet.toml"),
        "title = \"Runs\"\ntabs = [\"results\", \"gone\"]\n",
    );
    let outside = s.root.join("outside-secret.csv");
    write(&outside, "x\n");
    std::os::unix::fs::symlink(&outside, dir.join("Results.csv")).unwrap();
    let out = brief(&s, &elsewhere(&s), "/p/myapp/sheets/runs");
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(!text.contains("outside-secret"), "{text}");
    assert!(stdout(&out).contains("results  refused:"), "{text}");
    assert!(stdout(&out).contains("gone     refused:"), "{text}");
    assert!(!text.contains("gone.csv"), "{text}");
}

#[test]
fn a_hand_off_from_a_nested_repo_names_no_checkout_of_the_outer_project() {
    let s = Sandbox::new();
    set_up(&s);
    let mine = checkout(&s, "work");
    let nested = mine.join("vendor/lib");
    write(&nested.join("lib.txt"), "x\n");
    s.git(&nested, &["init", "--quiet"]);
    s.git(&nested, &["add", "lib.txt"]);
    s.git(&nested, &["commit", "--quiet", "-m", "lib"]);
    let sub = mine.join("src");
    std::fs::create_dir_all(&sub).unwrap();
    let cases: [(&str, &Path, &[&str]); 4] = [
        ("nested-named", &nested, &["--project", "myapp"]),
        ("nested-found", &nested, &[]),
        ("sub-named", &sub, &["--project", "myapp"]),
        ("sub-found", &sub, &[]),
    ];
    for (doc, cwd, flags) in cases {
        write(
            &docs_dir(&s).join(format!("{doc}/index.md")),
            "---\ntitle: plan\nstatus: done\n---\n\nx\n",
        );
        let mut args = vec!["review", doc, "--timeout", "0"];
        args.extend(flags);
        assert_ok(&s.az("east", cwd, &args));
    }
    for doc in ["nested-named", "nested-found"] {
        let record = record_of(&s, doc);
        assert_eq!(record["project"], "myapp", "{doc}");
        for key in ["worktree", "branch", "commit", "uncommitted"] {
            assert!(!record.contains_key(key), "{doc} names {key}: {record:?}");
        }
    }
    let top = std::fs::canonicalize(&mine).unwrap().display().to_string();
    for doc in ["sub-named", "sub-found"] {
        let record = record_of(&s, doc);
        assert_eq!(record["worktree"], top.as_str(), "{doc}: {record:?}");
    }
}

#[test]
fn a_brief_warning_holds_no_control_character() {
    let s = Sandbox::new();
    plan_in_review(&s);
    write(
        &docs_dir(&s).join("plan/comments/bad\nname\u{1b}[2J.json"),
        "not json",
    );
    let out = brief(&s, &elsewhere(&s), "/p/myapp/docs/plan");
    assert_ok(&out);
    let err = stderr(&out);
    assert!(err.contains("cannot read"), "{err}");
    assert!(!err.contains('\u{1b}'), "{err:?}");
    assert_eq!(err.trim_end().lines().count(), 1, "{err:?}");
}
