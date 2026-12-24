mod common;

use common::*;
use std::path::Path;

// A server with the project demo, and the machine east that uses it.
fn serve(s: &Sandbox) -> TestServer {
    serve_seeded(s, |_| {})
}

fn serve_seeded(s: &Sandbox, seed: impl FnOnce(&Path)) -> TestServer {
    let server = s.server_seeded(|data| {
        std::fs::create_dir_all(data.join("projects/demo")).unwrap();
        seed(data);
    });
    s.connect(&server, "east");
    s.cache("east");
    server
}

#[test]
fn init_creates_project_folders_and_an_ignored_link_and_is_idempotent() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    for _ in 0..2 {
        assert_ok(&s.az("east", &repo, &["init"]));
    }
    let project = s.cache_home("east").join("projects/demo");
    for folder in ["docs", "sheets", "pages", "skills", "memory"] {
        assert!(project.join(folder).is_dir(), "{folder} missing");
    }
    assert_eq!(std::fs::read_link(repo.join(".ag")).unwrap(), project);
    let status = git_env(&s.root, &repo, &["status", "--porcelain"]);
    assert!(
        !status.contains(".ag"),
        "the link shows in git status: {status}"
    );
    let doctor = stdout(&s.az("east", &repo, &["doctor"]));
    assert!(
        doctor.contains(&format!(
            "project demo: ./.ag links to {}",
            project.display()
        )),
        "{doctor}"
    );
}

#[test]
fn init_starts_the_project_skill_list_links_its_skills_and_says_how_to_write_them() {
    let s = Sandbox::new();
    let _server = serve_seeded(&s, |data| {
        write(
            &data.join("projects/demo/skills/deploy/SKILL.md"),
            "---\nname: deploy\ndescription: Deploy the app. Use when asked to ship.\n---\n\n# Deploy\n",
        );
    });
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let project = s.cache_home("east").join("projects/demo");
    let out = s.az("east", &repo, &["init"]);
    assert_ok(&out);
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(said.contains("ag skills new <name>"), "{said}");
    let list = std::fs::read_to_string(project.join("skills.toml")).unwrap();
    assert!(list.contains("install = []"), "{list}");
    assert_eq!(
        std::fs::read_link(repo.join(".claude/skills/deploy")).unwrap(),
        s.root
            .join("home/ag-east/mirror/projects/demo/skills/deploy")
    );

    // A list the project already has stays as it is.
    write(&project.join("skills.toml"), "install = [\"review\"]\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    assert_eq!(
        std::fs::read_to_string(project.join("skills.toml")).unwrap(),
        "install = [\"review\"]\n"
    );
}

#[test]
fn init_with_no_server_says_how_to_set_one() {
    let s = Sandbox::new();
    s.cache("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let out = s.az("east", &repo, &["init"]);
    assert!(!out.status.success());
    let said = stderr(&out);
    assert!(
        said.contains("live on an ag server")
            && said.contains("ag remote set <url>")
            && said.contains("ag server init"),
        "{said}"
    );
    assert!(std::fs::symlink_metadata(repo.join(".ag")).is_err());
}

#[test]
fn ag_setup_and_ag_sync_are_gone_and_say_what_to_run() {
    let s = Sandbox::new();
    for (args, gone, says) in [
        (&["setup"][..], "`ag setup` is gone", "ag remote set <url>"),
        (
            &["setup", "--store-remote", "git@example:store", "--no-vault"][..],
            "`ag setup` is gone",
            "ag server init",
        ),
        (&["sync"][..], "`ag sync` is gone", "ag remote set <url>"),
        (
            &["sync", "--here", "--plan"][..],
            "`ag sync` is gone",
            "ag server import",
        ),
    ] {
        let out = s.az("east", &s.root, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let said = stderr(&out);
        assert!(
            said.contains(gone) && said.contains(says),
            "{args:?}: {said}"
        );
        assert!(stdout(&out).is_empty(), "{args:?}");
    }
    assert!(!s.cache_home("east").join("config.toml").exists());
    let help = stdout(&s.az("east", &s.root, &["--help"]));
    for gone in ["setup ", "sync "] {
        assert!(!help.contains(gone), "a gone command is listed: {help}");
    }
}

#[test]
fn a_shared_command_with_no_server_says_where_its_data_lives() {
    let s = Sandbox::new();
    s.cache("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    for (args, what) in [
        (&["docs", "list"][..], "docs live"),
        (&["search", "zebra"], "docs live"),
        (&["sheets", "list"], "sheets live"),
        (&["pages", "list"], "pages live"),
        (&["memory", "list"], "agent memory lives"),
        (&["skills", "list"], "skills live"),
        (&["rules", "get"], "rules live"),
        (&["data", "list"], "datasets live"),
        (&["review", "plan", "--timeout", "0"], "docs live"),
    ] {
        let out = s.az("east", &repo, args);
        assert!(!out.status.success(), "{args:?}");
        let said = stderr(&out);
        assert!(
            said.contains(&format!("{what} on an ag server: set one with `ag remote set <url>`, or run `ag server init` on this machine")),
            "{args:?}: {said}"
        );
    }
    // These read files on this machine, and need no server.
    let docs = s.root.join("notes");
    write(&docs.join("plan/index.md"), "---\ntitle: plan\n---\n\nx\n");
    assert_ok(&s.az(
        "east",
        &repo,
        &["docs", "check", "--path", docs.to_str().unwrap()],
    ));
    let skill = s.root.join("deploy");
    write(
        &skill.join("SKILL.md"),
        "---\nname: deploy\ndescription: Deploys the app when the user asks to ship.\n---\nShip.\n",
    );
    assert_ok(&s.az("east", &repo, &["skills", "check", skill.to_str().unwrap()]));
}

#[test]
fn a_relative_cache_home_still_gives_a_working_link() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let sub = repo.join("src");
    std::fs::create_dir_all(&sub).unwrap();
    let relative = "../../home/store-east";
    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "east", &sub, &["init"])
        .env("AG_HOME", relative)
        .output()
        .unwrap();
    assert_ok(&out);
    let target = std::fs::read_link(repo.join(".ag")).unwrap();
    assert!(target.is_absolute(), "{}", target.display());
    assert!(repo.join(".ag/docs").is_dir());
}

#[test]
fn init_refuses_a_symlinked_projects_folder() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let home = s.cache_home("east");
    let outside = s.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    let _ = std::fs::remove_dir_all(home.join("projects"));
    std::os::unix::fs::symlink(&outside, home.join("projects")).unwrap();
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let out = s.az("east", &repo, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("symlink"));
    assert!(!outside.join("demo").exists());
}

#[test]
fn a_link_in_a_subfolder_project_stays_out_of_git_status() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = s.repo("mono", "[project]\nname = \"root\"\n");
    let sub = repo.join("tools");
    write(&sub.join("ag.toml"), "[project]\nname = \"tools\"\n");
    s.git(&repo, &["add", "tools/ag.toml"]);
    s.git(&repo, &["commit", "--quiet", "-m", "tools"]);
    assert_ok(&s.az("east", &sub, &["init"]));
    let status = s.git(&repo, &["status", "--porcelain"]);
    assert!(!status.contains(".ag"), "{status}");
}

#[test]
fn a_link_under_a_folder_with_glob_characters_stays_out_of_git_status() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = s.repo("web", "[project]\nname = \"web\"\n");
    let sub = repo.join("routes/[id]");
    write(&sub.join("ag.toml"), "[project]\nname = \"route\"\n");
    s.git(&repo, &["add", "routes"]);
    s.git(&repo, &["commit", "--quiet", "-m", "route"]);
    assert_ok(&s.az("east", &sub, &["init"]));
    let status = s.git(&repo, &["status", "--porcelain"]);
    assert!(!status.contains(".ag"), "{status}");
}

#[test]
fn a_project_name_the_server_cannot_serve_is_refused_at_init() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let wide = s.repo("wide", "[project]\nname = \"Field Notes\"\n");
    let out = s.az("east", &wide, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("letters, digits"), "{}", stderr(&out));
    assert!(!s.cache_home("east").join("projects/Field Notes").exists());
    let plain = s.repo("plain", "[project]\nname = \"my-app_2.0\"\n");
    assert_ok(&s.az("east", &plain, &["init"]));
}

#[test]
fn a_new_worktree_of_a_project_links_the_cache() {
    let s = Sandbox::new();
    let _server = s.server_seeded(|data| {
        std::fs::create_dir_all(data.join("projects/proj")).unwrap();
    });
    s.connect(&_server, "alpha");
    s.cache("alpha");
    let repo = s.repo("proj", "[project]\nname = \"proj\"\nstore = \"a3t\"\n");
    s.git(&repo, &["add", "ag.toml"]);
    s.git(&repo, &["commit", "--quiet", "-m", "project"]);
    let place = s.root.join("trees");
    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &repo,
            &["wt", "add", "topic", "--format", "json"],
        )
        .env("AG_WT_PATH", format!("{}/{{name}}", place.display()))
        .output()
        .unwrap();
    assert_ok(&out);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["data"]["linked"][0], "./.ag", "{value}");
    assert_eq!(value["data"]["warnings"], serde_json::json!([]), "{value}");
    let link = std::fs::read_link(place.join("topic/.ag")).unwrap();
    assert_eq!(link, s.cache_home("alpha").join("projects/proj"));
}

// Docs on the server, which its index holds from its start.
fn served_docs(s: &Sandbox, docs: &[(&str, &str)]) -> TestServer {
    let docs: Vec<(String, String)> = docs
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    serve_seeded(s, move |data| {
        for (path, text) in &docs {
            write(&data.join(path), text);
        }
    })
}

#[test]
fn search_finds_a_word_in_a_projects_doc_and_a_user_doc() {
    let s = Sandbox::new();
    let _server = served_docs(
        &s,
        &[
            (
                "projects/p/docs/alpha/index.md",
                "---\ntitle: Alpha plan\ntype: plan\nstatus: draft\n---\n\nThe zebra crossing.\n",
            ),
            ("user/docs/notes/index.md", "# Notes\n\nzebra notes\n"),
            ("projects/p/docs/beta/index.md", "A giraffe here.\n"),
        ],
    );
    let search = |q: &str| stdout(&s.az("east", &s.root, &["search", q]));
    let found = search("zebra");
    assert!(
        found.contains("p/alpha") && found.contains("Alpha plan"),
        "{found}"
    );
    assert!(found.contains("user/notes"), "{found}");
    assert!(search("zeb").contains("p/alpha"));
    assert!(search("giraffe").contains("p/beta"));
    let odd = s.az("east", &s.root, &["search", "zebra\" OR (NEAR*"]);
    assert_ok(&odd);
    assert!(!s.cache_home("east").join("index.sqlite").exists());
}

#[test]
fn search_finds_a_doc_by_its_project_and_its_status() {
    let s = Sandbox::new();
    let _server = served_docs(
        &s,
        &[
            (
                "projects/orchard/docs/trees/index.md",
                "---\ntype: plan\nstatus: declined\n---\n\nApples.\n",
            ),
            (
                "user/docs/handoff/index.md",
                "---\ntype: handoff\nprojects: [orchard]\n---\n\nPears.\n",
            ),
        ],
    );
    let search = |q: &str| stdout(&s.az("east", &s.root, &["search", q, "--all"]));
    assert!(search("orchard").contains("orchard/trees"));
    assert!(search("declined").contains("orchard/trees"));
    assert!(search("orchard").contains("user/handoff"));
}

#[test]
fn search_leaves_finished_docs_out_unless_asked_and_filters_by_type() {
    let s = Sandbox::new();
    let many = "zebra ".repeat(30);
    let doc = |name: &str, front: &str, body: &str| {
        (
            format!("projects/p/docs/{name}/index.md"),
            format!("---\ntitle: {name}\n{front}---\n\n{body}\n"),
        )
    };
    let docs = [
        doc("alpha", "type: plan\nstatus: draft\n", "zebra"),
        doc("beta", "type: plan\nstatus: Done\n", &many),
        doc("gamma", "type: research\ndisposition: archive\n", &many),
        doc("delta", "type: research\ndisposition: partial\n", "zebra"),
        doc("epsilon", "type: plan\ndisposition: superseded\n", &many),
    ];
    let listed: Vec<(&str, &str)> = docs.iter().map(|(p, t)| (p.as_str(), t.as_str())).collect();
    let _server = served_docs(&s, &listed);
    let search = |args: &[&str]| {
        let out = s.az("east", &s.root, &[&["search", "zebra"], args].concat());
        assert_ok(&out);
        let text = stdout(&out);
        let names: Vec<String> = ["alpha", "beta", "gamma", "delta", "epsilon"]
            .into_iter()
            .filter(|n| text.contains(&format!("p/{n}")))
            .map(str::to_string)
            .collect();
        (names, text)
    };

    let (names, text) = search(&[]);
    assert_eq!(names, ["alpha", "delta"], "{text}");
    assert_eq!(search(&["--limit", "2"]).0, ["alpha", "delta"]);
    assert_eq!(
        search(&["--all"]).0,
        ["alpha", "beta", "gamma", "delta", "epsilon"]
    );
    assert_eq!(search(&["--type", "research"]).0, ["delta"]);
    assert_eq!(
        search(&["--type", "research", "--all"]).0,
        ["gamma", "delta"]
    );
    assert_eq!(search(&["--type", "RESEARCH"]).0, ["delta"]);
    let gone = s.az(
        "east",
        &s.root,
        &["search", "zebra", "--disposition", "archive"],
    );
    assert!(!gone.status.success());
    let said = String::from_utf8_lossy(&gone.stderr);
    assert!(said.contains("ag search --all"), "{said}");
    assert!(!s.az("east", &s.root, &["search", "--all"]).status.success());
}

#[test]
fn url_prints_the_servers_address_of_a_doc() {
    let s = Sandbox::new();
    let server = served_docs(
        &s,
        &[
            (
                "projects/demo/docs/plan-x/index.md",
                "---\ntitle: x\n---\n\nx\n",
            ),
            ("user/docs/handoff/index.md", "x\n"),
        ],
    );
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let url = s.az("east", &repo, &["url", "plan-x"]);
    assert_ok(&url);
    assert_eq!(
        stdout(&url).trim(),
        format!("{}/p/demo/docs/plan-x", server.base)
    );
    assert!(
        !s.az("east", &repo, &["url", "no-such-doc"])
            .status
            .success()
    );
    let url = s.az("east", &repo, &["url", "--user", "handoff"]);
    assert_eq!(
        stdout(&url).trim(),
        format!("{}/u/docs/handoff", server.base)
    );
}

#[test]
fn review_returns_a_sent_round_until_an_agent_answers_it() {
    let s = Sandbox::new();
    let server = serve(&s);
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let docs = server.data.join("projects/demo/docs");
    let plan = |status: &str| {
        write(
            &docs.join("plan-x/index.md"),
            &format!("---\ntitle: x\nstatus: {status}\n---\n\nx\n"),
        )
    };
    plan("awaiting_approval");
    let events = docs.join("plan-x/comments");
    write(
        &events.join("c-20261204T090000000-a.json"),
        r#"{"kind":"comment","id":"c-20261204T090000000-a","at":"20261204T090000.000Z","author":"sam","quote":"step 2","body":"tighten step 2"}"#,
    );
    let wait = |timeout: &str| {
        s.az(
            "east",
            &repo,
            &["review", "plan-x", "--poll", "1", "--timeout", timeout],
        )
    };
    let quiet = wait("1");
    assert_ok(&quiet);
    assert!(stdout(&quiet).contains("timed out"), "{}", stdout(&quiet));

    write(
        &events.join("s-20261204T090100000-a.json"),
        r#"{"kind":"round","id":"s-20261204T090100000-a","at":"20261204T090100.000Z","author":"sam","comments":["c-20261204T090000000-a"],"blob":"0123"}"#,
    );
    let round = wait("10");
    assert_ok(&round);
    let text = stdout(&round);
    assert!(text.contains("round s-20261204T090100000-a"), "{text}");
    assert!(
        text.contains("tighten step 2") && text.contains("ag review plan-x --done"),
        "{text}"
    );

    assert_ok(&s.az("east", &repo, &["review", "plan-x", "--done"]));
    assert!(
        !s.az("east", &repo, &["review", "plan-x", "--done"])
            .status
            .success()
    );
    assert!(stdout(&wait("1")).contains("timed out"));

    plan("implementing");
    let ended = wait("10");
    assert_ok(&ended);
    assert!(
        stdout(&ended).contains("ended: status implementing"),
        "{}",
        stdout(&ended)
    );
}

#[test]
fn config_get_applies_the_defaults() {
    let s = Sandbox::new();
    let bare = s.repo("bare", "[project]\nname = \"solo\"\n");
    let pr = s.repo(
        "pr",
        "[project]\nname = \"big\"\n\n[workflow]\nbranch = \"pr\"\nmerge = \"squash\"\nworktree = true\ntest = \"just test\"\nexcalidraw = \"board\"\n",
    );
    let cases = [
        (&bare, "branch", "direct"),
        (&bare, "base", "main"),
        (&bare, "merge", "squash"),
        (&bare, "release", "none"),
        (&bare, "worktree", "false"),
        (&bare, "test", ""),
        (&bare, "excalidraw", "solo"),
        (&pr, "branch", "pr"),
        (&pr, "worktree", "true"),
        (&pr, "test", "just test"),
        (&pr, "excalidraw", "board"),
    ];
    for (repo, key, want) in cases {
        let out = s.az("east", repo, &["config", "get", key]);
        assert_ok(&out);
        assert_eq!(stdout(&out), want, "{key} in {}", repo.display());
    }
    assert!(
        !s.az("east", &bare, &["config", "get", "nope"])
            .status
            .success()
    );
}

#[test]
fn the_a3t_name_runs_the_same_binary() {
    let s = Sandbox::new();
    let link = s.root.join("a3t");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ag"), &link).unwrap();
    let repo = s.repo(
        "work",
        "[project]\nname = \"demo\"\n[workflow]\nbranch = \"pr\"\n",
    );
    let bin = link.display().to_string();
    for args in [vec!["config", "get", "branch"], vec!["path"]] {
        let via_a3t = s.run_as(&bin, "east", &repo, &args);
        let via_az = s.az("east", &repo, &args);
        assert_ok(&via_a3t);
        assert_eq!(stdout(&via_a3t), stdout(&via_az));
    }
}

#[test]
fn init_without_ag_toml_names_the_missing_file() {
    let s = Sandbox::new();
    s.cache("east");
    let empty = s.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = s.az("east", &empty, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ag.toml"));
}

#[test]
fn a_project_name_that_leaves_the_projects_folder_is_refused() {
    let s = Sandbox::new();
    s.cache("east");
    for name in ["../escape", "..", "a/b", "/abs"] {
        let repo = s.repo(
            &format!("bad{}", name.len()),
            &format!("[project]\nname = \"{name}\"\n"),
        );
        let out = s.az("east", &repo, &["init"]);
        assert!(!out.status.success(), "{name} was accepted");
        assert!(
            stderr(&out).contains("one plain folder name"),
            "{name}: {}",
            stderr(&out)
        );
    }
    assert!(!s.cache_home("east").join("escape").exists());
    assert!(!s.root.join("home/escape").exists());
}

#[test]
fn ag_serve_says_the_web_view_is_the_servers_and_exits_2() {
    let s = Sandbox::new();
    for args in [
        &["serve"][..],
        &["serve", "--listen", "127.0.0.1:0", "--token", "abc"][..],
    ] {
        let out = s.az("alpha", &s.root, args);
        assert_eq!(out.status.code(), Some(2), "{args:?}");
        let said = stderr(&out);
        assert!(
            said.contains("`ag serve` is gone")
                && said.contains("ag server start")
                && said.contains("ag server import"),
            "{said}"
        );
        assert!(stdout(&out).is_empty(), "{args:?}");
    }
    let help = stdout(&s.az("alpha", &s.root, &["--help"]));
    assert!(
        !help.contains("serve "),
        "a gone command is not listed: {help}"
    );
}
