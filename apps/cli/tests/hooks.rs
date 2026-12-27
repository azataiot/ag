mod common;

use common::*;
use std::path::{Path, PathBuf};

const A3T: &str = "[project]\nname = \"myapp\"\nstore = \"a3t\"\n";
const OTHER: &str = "[project]\nname = \"myapp\"\nstore = \"other-tool\"\n";
const NO_KEY: &str = "[project]\nname = \"myapp\"\n";

// A server with these projects and their rules, and the machine alpha that
// uses it. A project with no rules has an empty text.
fn serve(s: &Sandbox, projects: &[(&str, &str)]) -> TestServer {
    let server = s.server_seeded(|data| {
        for (name, rules) in projects {
            let dir = data.join("projects").join(name);
            std::fs::create_dir_all(&dir).unwrap();
            if !rules.is_empty() {
                write(&dir.join("AGENTS.md"), rules);
            }
        }
    });
    s.connect(&server, "alpha");
    s.cache("alpha");
    server
}

// This machine's copy of a project's rules on the server.
fn served_rules(s: &Sandbox, project: &str) -> PathBuf {
    s.root
        .join(format!("home/ag-alpha/mirror/projects/{project}/AGENTS.md"))
}

#[test]
fn the_session_hooks_do_nothing_without_a_server() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    for event in ["session-start", "stop"] {
        let out = s.az("alpha", &repo, &["hook", event]);
        assert_ok(&out);
        assert_eq!(stdout(&out), "", "{event}");
        assert_eq!(stderr(&out), "", "{event}");
    }
    assert!(std::fs::symlink_metadata(repo.join(".ag")).is_err());
}

#[test]
fn session_start_does_nothing_in_a_repo_that_a3t_does_not_own() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "# Rules\n")]);
    for (name, toml) in [("one", NO_KEY), ("two", OTHER)] {
        let repo = s.repo(name, toml);
        for event in ["session-start", "stop"] {
            let out = s.az("alpha", &repo, &["hook", event]);
            assert_ok(&out);
            assert_eq!(stdout(&out), "", "{name} {event}");
            assert_eq!(stderr(&out), "", "{name} {event}");
        }
        assert!(
            std::fs::symlink_metadata(repo.join(".ag")).is_err(),
            "{name}"
        );
        assert!(
            std::fs::symlink_metadata(repo.join("AGENTS.md")).is_err(),
            "{name}"
        );
    }
}

#[test]
fn session_start_links_the_project_and_its_rules() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "# Rules\n")]);
    let repo = s.repo("myapp", A3T);

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        "ag: AGENTS.md: linked from the server",
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_link(repo.join(".ag")).unwrap(),
        s.cache_home("alpha").join("projects/myapp")
    );
    assert_eq!(
        std::fs::read_link(repo.join("AGENTS.md")).unwrap(),
        served_rules(&s, "myapp")
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "# Rules\n"
    );
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? ag.toml");

    let again = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&again);
    assert_eq!(stdout(&again), "");
}

#[test]
fn session_start_replaces_the_former_link_and_takes_the_new_store_name() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\nstore = \"ag\"\n");
    let old = s.root.join("old-cache/projects/myapp");
    std::fs::create_dir_all(&old).unwrap();
    std::os::unix::fs::symlink(&old, repo.join("a3t")).unwrap();

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(!stdout(&out).contains("failed"), "{}", stdout(&out));
    assert_eq!(
        std::fs::read_link(repo.join(".ag")).unwrap(),
        s.cache_home("alpha").join("projects/myapp")
    );
    assert!(std::fs::symlink_metadata(repo.join("a3t")).is_err());
    assert!(old.is_dir(), "only the link goes");
    let status = s.git(&repo, &["status", "--porcelain"]);
    assert_eq!(status, "?? ag.toml", "{status}");

    // A folder named a3t is not ag's link, so it stays.
    std::fs::create_dir_all(repo.join("a3t")).unwrap();
    assert_ok(&s.az("alpha", &repo, &["hook", "session-start"]));
    assert!(repo.join("a3t").is_dir());
}

#[test]
fn session_start_links_the_folder_that_the_hook_input_names() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let start = s.repo("start", A3T);
    let session = s.repo("session", A3T);
    let input = format!(
        "{{\"hook_event_name\":\"SessionStart\",\"cwd\":\"{}\"}}",
        session.display()
    );

    let out = s.az_input("alpha", &start, &["hook", "session-start"], &input);
    assert_ok(&out);
    assert_eq!(stdout(&out), "", "{}", stdout(&out));
    assert_eq!(
        std::fs::read_link(session.join(".ag")).unwrap(),
        s.cache_home("alpha").join("projects/myapp")
    );
    assert!(std::fs::symlink_metadata(start.join(".ag")).is_err());
}

#[test]
fn session_start_uses_the_start_folder_when_the_input_names_no_usable_folder() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let start = s.repo("start", A3T);
    let session = s.repo("session", A3T);
    let missing = s.root.join("missing");
    for input in [
        String::new(),
        "not json".to_string(),
        "{\"cwd\":\"../session\"}".to_string(),
        format!("{{\"cwd\":\"{}\"}}", missing.display()),
        format!("{{\"cwd\":\"{}\"}}", start.join("ag.toml").display()),
        "{\"cwd\":3}".to_string(),
    ] {
        let out = s.az_input("alpha", &start, &["hook", "session-start"], &input);
        assert_ok(&out);
        assert_eq!(stdout(&out), "", "{input}: {}", stdout(&out));
        assert!(
            std::fs::symlink_metadata(start.join(".ag")).is_ok(),
            "{input}"
        );
        assert!(
            std::fs::symlink_metadata(session.join(".ag")).is_err(),
            "{input}"
        );
        std::fs::remove_file(start.join(".ag")).unwrap();
    }
}

#[test]
fn session_start_does_not_wait_for_an_input_that_never_closes() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let start = s.repo("start", A3T);
    let mut child = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &start,
            &["hook", "session-start"],
        )
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let open = child.stdin.take();
    let out = child.wait_with_output().unwrap();
    drop(open);
    assert_ok(&out);
    assert!(std::fs::symlink_metadata(start.join(".ag")).is_ok());
}

#[test]
fn session_start_names_the_cache_folder_for_the_file_pane_when_asked() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let repo = s.repo("myapp", A3T);
    let out = s.az(
        "alpha",
        &repo,
        &["hook", "session-start", "--file-pane-hint"],
    );
    assert_ok(&out);
    let projects = s.cache_home("alpha").join("projects");
    assert!(
        stdout(&out).contains(&projects.display().to_string()),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_store_value_of_another_tool_is_not_a3ts_and_doctor_shows_it() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\nstore = \"a3\"\n");
    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "");
    assert!(std::fs::symlink_metadata(repo.join(".ag")).is_err());
    let guard = s.az_input("alpha", &repo, &["guard"], &guard_input(&s, &repo));
    assert_eq!(guard.status.code(), Some(2));
    let doctor = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(
        doctor.contains("store: \"a3\", ag does not act in this repo"),
        "{doctor}"
    );
}

#[test]
fn a_store_key_that_is_not_text_is_an_error() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "")]);
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\nstore = 3\n");
    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    let said = stdout(&out);
    assert_eq!(said.matches("store must be text").count(), 1, "{said}");
    assert!(std::fs::symlink_metadata(repo.join(".ag")).is_err());
    // A key that cannot be read never opens the key folder.
    let guard = s.az_input("alpha", &repo, &["guard"], &guard_input(&s, &repo));
    assert_eq!(guard.status.code(), Some(2));
}

#[test]
fn a_hook_outside_any_project_is_silent() {
    let s = Sandbox::new();
    let _server = serve(&s, &[]);
    let dir = s.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    for event in ["session-start", "stop"] {
        let out = s.az("alpha", &dir, &["hook", event]);
        assert_ok(&out);
        assert_eq!(stdout(&out), "");
        assert_eq!(stderr(&out), "");
    }
}

// A machine set to use an ag server, with or without a token yet. The
// address answers nothing, so each call to the server fails at once.
fn with_server(s: &Sandbox, cwd: &Path, args: &[&str], token: bool) -> std::process::Output {
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "alpha", cwd, args);
    cmd.env("AG_SERVER_URL", "http://127.0.0.1:1");
    if token {
        cmd.env("AG_TOKEN", format!("agp_{}", "0".repeat(64)));
    }
    cmd.output().unwrap()
}

#[test]
fn the_session_hooks_go_on_when_the_server_does_not_answer() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    for event in ["session-start", "stop"] {
        assert_ok(&with_server(&s, &repo, &["hook", event], true));
    }
    // The project is still linked to this machine's cache.
    assert_eq!(
        std::fs::read_link(repo.join(".ag")).unwrap(),
        s.cache_home("alpha").join("projects/myapp")
    );
}

#[test]
fn a_session_hook_with_no_token_yet_says_so_in_one_line() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    for event in ["session-start", "stop"] {
        let out = with_server(&s, &repo, &["hook", event], false);
        assert_ok(&out);
        let said = stdout(&out);
        assert_eq!(said.lines().count(), 1, "{event}: {said}");
        assert!(said.contains("ag remote login"), "{event}: {said}");
    }
}

#[test]
fn the_rules_link_leaves_a_real_file_and_a_tracked_file_alone() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("real", "server\n"), ("tracked", "server\n")]);

    let real = s.repo("real", "[project]\nname = \"real\"\nstore = \"a3t\"\n");
    write(&real.join("AGENTS.md"), "mine\n");
    assert_ok(&s.az("alpha", &real, &["hook", "session-start"]));
    assert_eq!(
        std::fs::read_to_string(real.join("AGENTS.md")).unwrap(),
        "mine\n"
    );
    assert!(
        !std::fs::symlink_metadata(real.join("AGENTS.md"))
            .unwrap()
            .is_symlink()
    );

    let tracked = s.repo(
        "tracked",
        "[project]\nname = \"tracked\"\nstore = \"a3t\"\n",
    );
    write(&tracked.join("AGENTS.md"), "mine\n");
    s.git(&tracked, &["add", "AGENTS.md"]);
    s.git(&tracked, &["commit", "-q", "-m", "rules"]);
    std::fs::remove_file(tracked.join("AGENTS.md")).unwrap();
    let out = s.az("alpha", &tracked, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(std::fs::symlink_metadata(tracked.join("AGENTS.md")).is_err());
}

#[test]
fn init_links_the_rules_too() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "# Rules\n")]);
    let repo = s.repo("myapp", NO_KEY);
    assert_ok(&s.az("alpha", &repo, &["init"]));
    assert_eq!(
        std::fs::read_link(repo.join("AGENTS.md")).unwrap(),
        served_rules(&s, "myapp")
    );
}

const CLAUDE_BEFORE: &str = r#"{
  "permissions": {
    "allow": [
      "Bash(other-tool:*)"
    ]
  },
  "hooks": {
    "SessionStart": [
      {
        "matcher": "",
        "hooks": [
          {
            "type": "command",
            "command": "other-tool start >/dev/null 2>&1 || true # other-tool-sync"
          }
        ]
      }
    ],
    "PreToolUse": [
      {
        "matcher": "Bash|Read|Grep|Glob",
        "hooks": [
          {
            "type": "command",
            "command": "python3 -I guard.py # other-tool-guard",
            "timeout": 10
          }
        ]
      }
    ]
  },
  "statusLine": {
    "type": "command",
    "command": "bash statusline.sh"
  },
  "alwaysThinkingEnabled": true
}
"#;

fn user_file(s: &Sandbox, path: &str) -> PathBuf {
    s.root.join("home").join(path)
}

fn commands(text: &str) -> Vec<String> {
    text.lines()
        .filter(|l| l.contains("\"command\":") || l.trim_start().starts_with("command = "))
        .map(|l| l.trim().to_string())
        .collect()
}

#[test]
fn hooks_install_claude_adds_three_entries_and_keeps_every_other_line() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".claude/settings.json");
    write(&file, CLAUDE_BEFORE);

    let out = s.az("alpha", &s.root, &["hooks", "install", "claude"]);
    assert_ok(&out);
    let after = std::fs::read_to_string(&file).unwrap();
    let added: Vec<String> = commands(&after)
        .into_iter()
        .filter(|c| c.contains("# ag-hook-") || c.contains("# ag-guard"))
        .collect();
    assert_eq!(added.len(), 3, "{after}");
    assert!(
        added
            .iter()
            .any(|c| c.contains("ag hook session-start --file-pane-hint"))
    );
    assert!(added.iter().any(|c| c.contains("ag hook stop")));
    assert!(added.iter().any(|c| c.contains("ag guard")));
    for line in CLAUDE_BEFORE.lines().filter(|l| l.trim().len() > 2) {
        assert!(after.contains(line.trim_end_matches(',')), "lost: {line}");
    }
    let order = |key: &str| after.find(key).unwrap();
    assert!(order("\"permissions\"") < order("\"hooks\""));
    assert!(order("\"hooks\"") < order("\"statusLine\""));
    assert!(order("\"statusLine\"") < order("\"alwaysThinkingEnabled\""));
    assert!(order("\"SessionStart\"") < order("\"PreToolUse\""));
    assert!(after.contains("\"timeout\": 30"), "{after}");

    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "claude"]));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/hooks.json")).is_err());
}

#[test]
fn hooks_install_all_writes_each_agent_and_one_name_writes_one() {
    let s = Sandbox::new();
    s.cache("alpha");
    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "codex"]));
    let codex = std::fs::read_to_string(user_file(&s, ".codex/hooks.json")).unwrap();
    assert_eq!(commands(&codex).len(), 3, "{codex}");
    assert!(!codex.contains("--file-pane-hint"), "{codex}");
    assert!(std::fs::symlink_metadata(user_file(&s, ".claude/settings.json")).is_err());

    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "--all"]));
    for (path, count) in [
        (".claude/settings.json", 3),
        (".codex/hooks.json", 3),
        (".gemini/config/hooks.json", 1),
        (".grok/config.toml", 1),
    ] {
        let text = std::fs::read_to_string(user_file(&s, path)).unwrap();
        assert_eq!(commands(&text).len(), count, "{path}: {text}");
    }
}

#[test]
fn hooks_install_grok_appends_one_block_and_changes_no_other_line() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".grok/config.toml");
    let before = "model = \"x\"\n\n[[hooks.PreToolUse]]\n  [[hooks.PreToolUse.hooks]]\n  type = \"command\"\n  command = \"python3 guard.py # other-tool-guard\"\n  timeout = 10\n";
    write(&file, before);
    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "grok"]));
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(after.starts_with(before), "{after}");
    assert_eq!(after.matches("# ag-guard").count(), 1, "{after}");
    assert!(
        after[before.len()..].contains("[[hooks.PreToolUse]]"),
        "{after}"
    );
    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "grok"]));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), after);
}

#[test]
fn hooks_install_agy_keeps_the_other_guard() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".gemini/config/hooks.json");
    write(
        &file,
        "{\n  \"other-tool-guard\": {\n    \"PreToolUse\": []\n  }\n}\n",
    );
    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "agy"]));
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(after.contains("\"other-tool-guard\""), "{after}");
    assert!(after.contains("\"ag-guard\""), "{after}");
    assert!(after.contains("run_command|read_file"), "{after}");
}

#[test]
fn hooks_install_refuses_a_file_it_cannot_parse() {
    let s = Sandbox::new();
    s.cache("alpha");
    for (agent, path, text) in [
        ("claude", ".claude/settings.json", "{ not json"),
        ("claude", ".claude/settings.json", "[1, 2]"),
        ("codex", ".codex/hooks.json", "{\"hooks\": 3}"),
    ] {
        let file = user_file(&s, path);
        write(&file, text);
        let out = s.az("alpha", &s.root, &["hooks", "install", agent]);
        assert!(!out.status.success(), "{text}");
        assert!(stderr(&out).contains(path), "{}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    }
}

#[test]
fn hooks_install_needs_an_agent_or_all() {
    let s = Sandbox::new();
    s.cache("alpha");
    let out = s.az("alpha", &s.root, &["hooks", "install"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--all"), "{}", stderr(&out));
}

#[test]
fn doctor_reports_the_hook_entries_of_each_agent() {
    let s = Sandbox::new();
    s.cache("alpha");
    let before = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(before.contains("claude hooks: none"), "{before}");
    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "claude"]));
    let after = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        after.contains("claude hooks: session-start, stop, guard"),
        "{after}"
    );
    assert!(after.contains("codex hooks: none"), "{after}");
}

fn guard_input(s: &Sandbox, cwd: &Path) -> String {
    let key = s.config_dir("alpha").join("identity");
    format!(
        "{{\"tool_name\":\"Bash\",\"cwd\":\"{}\",\"tool_input\":{{\"command\":\"cat {}\"}}}}",
        cwd.display(),
        key.display()
    )
}

#[test]
fn guard_protects_keys_in_every_folder() {
    let s = Sandbox::new();
    s.cache("alpha");
    let owned = s.repo("owned", "[project]\nname = \"owned\"\nstore = \"a3t\"\n");
    let other = s.repo("other", "[project]\nname = \"other\"\n");
    let plain = s.root.join("plain");
    std::fs::create_dir_all(&plain).unwrap();

    for dir in [&owned, &other, &plain] {
        let refuse = s.az_input("alpha", dir, &["guard"], &guard_input(&s, dir));
        assert_eq!(refuse.status.code(), Some(2), "{}", dir.display());
    }
    // A write to a not-yet-existing file inside a linked key folder is also refused.
    std::os::unix::fs::symlink(s.config_dir("alpha"), plain.join("keys")).unwrap();
    let new_file = tool_input(
        &plain,
        "Write",
        "{\"file_path\":\"keys/approved_signers\",\"content\":\"x\"}",
    );
    let refuse = s.az_input("alpha", &plain, &["guard"], &new_file);
    assert_eq!(refuse.status.code(), Some(2));
    let dotted = tool_input(
        &plain,
        "Write",
        "{\"file_path\":\"keys/missing/../approved_signers\",\"content\":\"x\"}",
    );
    let refuse = s.az_input("alpha", &plain, &["guard"], &dotted);
    assert_eq!(refuse.status.code(), Some(2));
    // Re-canonicalizes symlinked components encountered after `..` in a missing prefix.
    let back_through_missing = tool_input(
        &plain,
        "Write",
        "{\"file_path\":\"missing/../keys/approved_signers\",\"content\":\"x\"}",
    );
    let refuse = s.az_input("alpha", &plain, &["guard"], &back_through_missing);
    assert_eq!(refuse.status.code(), Some(2));
    // A writer tool with an unrecognized path field fails closed instead of passing.
    let key = s.config_dir("alpha").join("identity");
    let unknown_schema = tool_input(
        &plain,
        "Write",
        &format!("{{\"target\":\"{}\",\"content\":\"x\"}}", key.display()),
    );
    let refuse = s.az_input("alpha", &plain, &["guard"], &unknown_schema);
    assert_eq!(refuse.status.code(), Some(2));
}

#[test]
fn guard_handles_agy_file_writes_by_path() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("owned", "[project]\nname = \"owned\"\nstore = \"a3t\"\n");
    let key = s.config_dir("alpha").join("identity");
    let onto_key = format!(
        "{{\"cwd\":\"{}\",\"toolCall\":{{\"name\":\"write_file\",\"args\":{{\"Path\":\"{}\",\"Content\":\"x\"}}}}}}",
        repo.display(),
        key.display()
    );
    let out = s.az_input("alpha", &repo, &["guard"], &onto_key);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        stdout(&out).contains("\"decision\":\"deny\""),
        "{}",
        stdout(&out)
    );

    let about_key = format!(
        "{{\"cwd\":\"{}\",\"toolCall\":{{\"name\":\"write_file\",\"args\":{{\"Path\":\"{}\",\"Content\":\"keys live in {}\"}}}}}}",
        repo.display(),
        repo.join("notes.md").display(),
        key.display()
    );
    let pass = s.az_input("alpha", &repo, &["guard"], &about_key);
    assert_eq!(pass.status.code(), Some(0));
    assert_eq!(stdout(&pass), "");
}

#[test]
fn guard_answers_agy_with_a_deny_decision() {
    let s = Sandbox::new();
    s.cache("alpha");
    let owned = s.repo("owned", "[project]\nname = \"owned\"\nstore = \"a3t\"\n");
    let key = s.config_dir("alpha").join("identity");
    let input = format!(
        "{{\"cwd\":\"{}\",\"toolCall\":{{\"name\":\"run_command\",\"args\":{{\"CommandLine\":\"cat {}\"}}}}}}",
        owned.display(),
        key.display()
    );
    let out = s.az_input("alpha", &owned, &["guard"], &input);
    assert_eq!(out.status.code(), Some(0));
    assert!(
        stdout(&out).contains("\"decision\":\"deny\""),
        "{}",
        stdout(&out)
    );
}

#[test]
fn session_start_names_an_a3t_folder_it_cannot_link_and_still_links_the_rules() {
    let s = Sandbox::new();
    let _server = serve(&s, &[("myapp", "# Rules\n")]);
    let repo = s.repo("myapp", A3T);
    write(&repo.join(".ag/AGENTS.md"), "# Not the cache\n");

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("the ./.ag link failed"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_link(repo.join("AGENTS.md")).unwrap(),
        served_rules(&s, "myapp")
    );
}

#[test]
fn hooks_install_keeps_the_file_mode_and_follows_no_planted_link() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let file = user_file(&s, ".claude/settings.json");
    write(&file, "{}\n");
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    let victim = user_file(&s, "victim.txt");
    write(&victim, "keep\n");
    let mut planted = file.clone().into_os_string();
    planted.push(".a3t-new");
    std::os::unix::fs::symlink(&victim, &planted).unwrap();

    assert_ok(&s.az("alpha", &repo, &["hooks", "install", "claude"]));
    assert_eq!(std::fs::read_to_string(&victim).unwrap(), "keep\n");
    let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    assert!(std::fs::read_to_string(&file).unwrap().contains("ag-guard"));
}

fn tool_input(cwd: &Path, tool: &str, input: &str) -> String {
    format!(
        "{{\"tool_name\":\"{tool}\",\"cwd\":\"{}\",\"tool_input\":{input}}}",
        cwd.display()
    )
}

#[test]
fn hooks_install_claude_guards_the_tools_that_write_files() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    assert_ok(&s.az("alpha", &repo, &["hooks", "install", "claude"]));
    let text = std::fs::read_to_string(user_file(&s, ".claude/settings.json")).unwrap();
    let matcher = text.lines().find(|l| l.contains("\"matcher\"")).unwrap();
    for tool in ["Bash", "Read", "Edit", "Write", "NotebookEdit"] {
        assert!(matcher.contains(tool), "{tool}: {matcher}");
    }
}

#[test]
fn guard_judges_a_file_edit_by_its_path_and_not_by_its_text() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let key = s.config_dir("alpha").join("identity");

    let onto_key = format!("{{\"file_path\":\"{}\",\"content\":\"x\"}}", key.display());
    let about_key = format!(
        "{{\"file_path\":\"{}\",\"content\":\"keys live in {}\"}}",
        repo.join("notes.md").display(),
        key.display()
    );
    for tool in ["Write", "Edit"] {
        let refuse = s.az_input(
            "alpha",
            &repo,
            &["guard"],
            &tool_input(&repo, tool, &onto_key),
        );
        assert_eq!(refuse.status.code(), Some(2), "{tool}");
        let pass = s.az_input(
            "alpha",
            &repo,
            &["guard"],
            &tool_input(&repo, tool, &about_key),
        );
        assert_eq!(pass.status.code(), Some(0), "{tool}");
    }
}

#[test]
fn guard_follows_a_link_to_a_key() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let key = s.config_dir("alpha").join("identity");
    write(&key, "not a real key\n");
    std::os::unix::fs::symlink(&key, repo.join("alias")).unwrap();
    std::os::unix::fs::symlink(s.config_dir("alpha"), repo.join("folder")).unwrap();

    for (tool, input) in [
        (
            "Read",
            format!("{{\"file_path\":\"{}\"}}", repo.join("alias").display()),
        ),
        (
            "Write",
            "{\"file_path\":\"folder/identity\",\"content\":\"x\"}".to_string(),
        ),
        (
            "Bash",
            "{\"command\":\"cat ./alias | head -1\"}".to_string(),
        ),
        (
            "Bash",
            "{\"command\":\"cat 'folder/identity'\"}".to_string(),
        ),
    ] {
        let out = s.az_input("alpha", &repo, &["guard"], &tool_input(&repo, tool, &input));
        assert_eq!(out.status.code(), Some(2), "{tool} {input}");
    }
    let plain = s.az_input(
        "alpha",
        &repo,
        &["guard"],
        &tool_input(&repo, "Bash", "{\"command\":\"cat ag.toml\"}"),
    );
    assert_eq!(plain.status.code(), Some(0));
}

#[test]
fn guard_refuses_a_key_folder_named_by_pattern_quoting_or_cd() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let config = s.config_dir("alpha");
    write(&config.join("identity"), "not a real key\n");
    let parent = config.parent().unwrap().display().to_string();
    let name = config.file_name().unwrap().to_string_lossy().into_owned();
    let (head, tail) = name.split_at(1);

    for command in [
        format!("cat {parent}/{head}*/identity"),
        format!("cat {parent}/{head}'{tail}'/identity"),
        format!("cd {parent} && cat {name}/identity"),
        format!("cat {parent}/{}/identity", name.to_uppercase()),
    ] {
        let input = tool_input(
            &repo,
            "Bash",
            &serde_json::json!({ "command": command }).to_string(),
        );
        let out = s.az_input("alpha", &repo, &["guard"], &input);
        assert_eq!(out.status.code(), Some(2), "{command}");
    }
    let plain = tool_input(
        &repo,
        "Bash",
        &serde_json::json!({ "command": format!("ls {parent} && cat *.toml") }).to_string(),
    );
    assert_eq!(
        s.az_input("alpha", &repo, &["guard"], &plain).status.code(),
        Some(0)
    );
}

// What `ag guard` says on stderr when it refuses this shell command.
fn guard_says(s: &Sandbox, cwd: &Path, command: &str) -> String {
    let input = serde_json::json!({ "command": command }).to_string();
    let out = s.az_input("alpha", cwd, &["guard"], &tool_input(cwd, "Bash", &input));
    assert_eq!(out.status.code(), Some(2), "{command}");
    stderr(&out)
}

// Folders four deep, so that each unknown `-C` target multiplies them.
fn many_folders(s: &Sandbox) -> PathBuf {
    let dir = s.root.join("many");
    for a in 0..18 {
        for b in 0..5 {
            for c in 0..5 {
                std::fs::create_dir_all(dir.join(format!("a{a}/b{b}/c{c}/d"))).unwrap();
            }
        }
    }
    dir
}

const GIT_READS: &str = "W=~/trees/alpha; git -C $W status --short; git -C $W log --oneline origin/main..HEAD; git -C $W merge-base HEAD origin/main; git -C $W diff --stat c0ffee HEAD | tail -40";

#[test]
fn guard_says_that_git_reads_on_a_worktree_name_too_many_folders() {
    let s = Sandbox::new();
    s.cache("alpha");
    let dir = many_folders(&s);
    let command = format!(
        "git fetch -q; git log origin/main --oneline -4; gh run list --branch main --limit 4; {GIT_READS}"
    );
    let why = guard_says(&s, &dir, &command);
    assert!(why.contains("rule `too-many-folders`"), "{why}");
    assert!(why.contains("in `command`, line 1, column "), "{why}");
    assert!(!why.contains("names an ag key"), "{why}");
}

#[test]
fn guard_says_the_same_when_mail_follows_the_git_reads() {
    let s = Sandbox::new();
    s.cache("alpha");
    let dir = many_folders(&s);
    let command = format!(
        "git fetch -q\n{GIT_READS}\nag mail send --to @alpha - <<'E'\nRead-only. The author's note is above.\n- Head: `git diff c0ffee HEAD`.\nE"
    );
    let why = guard_says(&s, &dir, &command);
    assert!(why.contains("rule `too-many-folders`"), "{why}");
    assert!(why.contains("in `command`, line 2, column "), "{why}");
}

// The report gave no command text: this one is built from its description.
#[test]
fn guard_says_which_pattern_a_download_of_public_files_matched() {
    let s = Sandbox::new();
    s.cache("alpha");
    std::fs::create_dir_all(s.config_dir("alpha")).unwrap();
    let command = format!(
        "cd {}; B=https://example.com/raw; for f in schema.sql README.md; do curl -fsSL $B/$f | grep -nE 'CREATE TABLE'; done",
        s.root.display()
    );
    let why = guard_says(&s, &s.root, &command);
    let column = command.find("$B/$f").unwrap() + 1;
    assert!(why.contains("rule `pattern`"), "{why}");
    assert!(
        why.contains(&format!("in `command`, line 1, column {column}.")),
        "{why}"
    );
}

#[test]
fn guard_tells_agy_the_rule_too() {
    let s = Sandbox::new();
    s.cache("alpha");
    let dir = many_folders(&s);
    let input = serde_json::json!({
        "cwd": dir,
        "toolCall": {"name": "run_command", "args": {"CommandLine": GIT_READS}},
    });
    let out = s.az_input("alpha", &dir, &["guard"], &input.to_string());
    assert_eq!(out.status.code(), Some(0));
    let answer: serde_json::Value = serde_json::from_str(stdout(&out).trim()).unwrap();
    assert_eq!(answer["decision"], "deny");
    let why = answer["reason"].as_str().unwrap();
    assert!(why.contains("rule `too-many-folders`"), "{why}");
    assert!(why.contains("in `CommandLine`, line 1, column "), "{why}");
}

// The span makes a pattern of the bold text around it, and `cd` adds the home
// folder. A heredoc can write a script that a later call runs, so its text is
// judged like the rest of the call.
#[test]
fn guard_refuses_a_code_span_in_bold_text_after_a_cd_and_says_where() {
    let s = Sandbox::new();
    s.cache("alpha");
    std::fs::create_dir_all(s.config_dir("alpha")).unwrap();
    let dir = s.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    let command = format!(
        "cd {}\ncat > notes.md <<'E'\n# Notes\n- **`alpha`** comes first.\nE",
        s.root.display()
    );
    let why = guard_says(&s, &dir, &command);
    assert!(
        why.contains("rule `pattern`, in `command`, line 4, column 3."),
        "{why}"
    );
}

// No shell reads the text of a message as a command, so it is no pattern. A
// protected path in it is still refused.
#[test]
fn guard_lets_a_message_with_the_same_text_through() {
    let s = Sandbox::new();
    s.cache("alpha");
    let config = s.config_dir("alpha");
    std::fs::create_dir_all(&config).unwrap();
    let dir = s.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    let text = "# Notes\n- **`alpha`** comes first.\n";
    for message in [
        "ag mail reply 12 -",
        "git commit -F -",
        "gh pr edit 12 --body-file -",
    ] {
        let guard = |text: &str| {
            let command = format!("cd {}\n{message} <<'E'\n{text}E", s.root.display());
            let input = serde_json::json!({ "command": command }).to_string();
            s.az_input("alpha", &dir, &["guard"], &tool_input(&dir, "Bash", &input))
        };
        let out = guard(text);
        assert_eq!(out.status.code(), Some(0), "{message}: {}", stderr(&out));
        let out = guard(&format!("{text}See {}/identity\n", config.display()));
        assert_eq!(out.status.code(), Some(2), "{message}");
        assert!(stderr(&out).contains("rule `spelling`"), "{}", stderr(&out));
    }
}

// `/home` on macOS belongs to the automounter, which can take 20 ms to say that
// a name is not there. Commands for a Linux machine name it often.
#[cfg(target_os = "macos")]
#[test]
fn guard_checks_a_command_for_a_linux_machine_in_time() {
    let s = Sandbox::new();
    s.cache("alpha");
    let dir = s.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    let guard = |read: &str| {
        let command = format!(
            r#"ssh me@box 'cd /home/me/data; git ls-files | wc -l; for i in 1 2 3; do bash -c "time git status --porcelain >/dev/null" 2>&1 | tr "\n" " "; {read}; done; git log --since="3 days ago" --format=%s | cut -d" " -f1 | sort | uniq -c | sort -rn | head -15'"#
        );
        let input = serde_json::json!({ "command": command }).to_string();
        s.az_input("alpha", &dir, &["guard"], &tool_input(&dir, "Bash", &input))
    };
    let start = std::time::Instant::now();
    let out = guard("echo");
    let took = start.elapsed();
    assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
    assert!(took.as_secs() < 3, "{took:?}");
    let key = s.config_dir("alpha").join("identity");
    let out = guard(&format!("cat {}", key.display()));
    assert_eq!(out.status.code(), Some(2));
    assert!(stderr(&out).contains("rule `spelling`"), "{}", stderr(&out));
}

// Each pattern reads every folder, so all of them take minutes.
#[test]
fn guard_refuses_a_call_that_it_cannot_check_in_time() {
    let s = Sandbox::new();
    s.cache("alpha");
    let dir = many_folders(&s);
    let words: String = (0..30_000).map(|i| format!(" **/x{i}")).collect();
    let start = std::time::Instant::now();
    let why = guard_says(&s, &dir, &format!("ls{words}"));
    let took = start.elapsed().as_secs();
    assert!((5..9).contains(&took), "{took} s");
    assert!(why.contains("refused by the rule `too-long`. "), "{why}");
}

const NO_RESULT: &str = "ag guard: refused by the rule `no-result`. The guard could not finish its check, so it refuses the call. This does not say that the call names a key.";

// Runs `ag guard` in a changed environment on a harmless call, once as most
// agents send it and once as agy does. Each must read one refusal, and
// nothing else.
fn guard_has_no_result(command: &[u8], change: impl Fn(&mut std::process::Command)) {
    let s = Sandbox::new();
    s.cache("alpha");
    let others = serde_json::json!({"tool_name": "Bash", "tool_input": {"command": "COMMAND"}});
    let agy = serde_json::json!({"toolCall": {"name": "run_command", "args": {"CommandLine": "COMMAND"}}});
    let deny = serde_json::json!({"decision": "deny", "reason": NO_RESULT});
    for (event, code, out, err) in [
        (others, 2, String::new(), format!("{NO_RESULT}\n")),
        (agy, 0, format!("{deny}\n"), String::new()),
    ] {
        let input = s.root.join("event");
        let event = event.to_string();
        let (before, after) = event.split_once("COMMAND").unwrap();
        std::fs::write(
            &input,
            [before.as_bytes(), command, after.as_bytes()].concat(),
        )
        .unwrap();
        let mut guard = s.command(env!("CARGO_BIN_EXE_ag"), "alpha", &s.root, &["guard"]);
        guard.stdin(std::fs::File::open(&input).unwrap());
        change(&mut guard);
        let said = guard.output().unwrap();
        assert_eq!(String::from_utf8_lossy(&said.stdout), out);
        assert_eq!(String::from_utf8_lossy(&said.stderr), err);
        assert_eq!(said.status.code(), Some(code));
    }
}

#[test]
fn guard_refuses_when_it_cannot_find_the_key_folder() {
    guard_has_no_result(b"ls", |guard| {
        guard.env_remove("HOME").env_remove("AG_CONFIG_DIR");
    });
}

#[test]
fn guard_refuses_when_it_cannot_read_the_call() {
    guard_has_no_result(b"ls \xff", |_| ());
}

// Only a debug build has the switch that makes the check panic.
#[cfg(debug_assertions)]
#[test]
fn guard_refuses_when_its_check_panics() {
    guard_has_no_result(b"ls", |guard| {
        guard.env("AG_TEST_GUARD_PANIC", "1");
    });
}

#[test]
fn a_refusal_holds_no_part_of_the_key_folder_path() {
    let s = Sandbox::new();
    s.cache("alpha");
    let config = s.config_dir("alpha");
    write(&config.join("identity"), "not a real key\n");
    let name = config.file_name().unwrap().to_str().unwrap();
    let home = config.parent().unwrap().display();
    for command in [
        format!("cat {}/identity", config.display()),
        format!("cat {home}/{}*/identity", &name[..8]),
        format!("cd {home} && cat {name}/identity"),
    ] {
        let agy = serde_json::json!({
            "cwd": s.root,
            "toolCall": {"name": "run_command", "args": {"CommandLine": command}},
        });
        let out = s.az_input("alpha", &s.root, &["guard"], &agy.to_string());
        assert_eq!(out.status.code(), Some(0));
        let answer = stdout(&out);
        assert!(answer.contains("\"decision\":\"deny\""), "{answer}");
        for why in [guard_says(&s, &s.root, &command), answer] {
            assert!(why.contains("line 1, column "), "{why}");
            for part in [&s.root.display().to_string(), &name[..8], "identity"] {
                assert!(!why.contains(part), "{part}: {why}");
            }
        }
    }
}

#[test]
fn hooks_install_replaces_an_entry_of_an_older_shape() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let file = user_file(&s, ".claude/settings.json");
    write(
        &file,
        r#"{"hooks":{"PreToolUse":[{"matcher":"Bash","hooks":[{"type":"command","command":"az guard # a3t-guard","timeout":99},{"type":"command","command":"other"}]}]}}"#,
    );
    assert_ok(&s.az("alpha", &repo, &["hooks", "install", "claude"]));
    let once = std::fs::read_to_string(&file).unwrap();
    assert_eq!(once.matches("-guard\"").count(), 1, "{once}");
    assert!(once.contains("\"ag guard # ag-guard\""), "{once}");
    assert!(!once.contains("a3t-guard"), "{once}");
    assert!(!once.contains("az guard"), "{once}");
    assert!(!once.contains("99"), "{once}");
    assert!(once.contains("\"other\""), "{once}");
    assert!(once.contains("Edit|Write"), "{once}");
    assert_ok(&s.az("alpha", &repo, &["hooks", "install", "claude"]));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), once);
}

#[test]
fn a_marker_in_another_place_is_not_an_installed_guard() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let claude = user_file(&s, ".claude/settings.json");
    write(
        &claude,
        r#"{"hooks":{"Stop":[{"hooks":[{"type":"command","command":"echo '# a3t-guard' >> log"}]}]}}"#,
    );
    let grok = user_file(&s, ".grok/config.toml");
    let other = "[[hooks.PostToolUse]]\n  [[hooks.PostToolUse.hooks]]\n  type = \"command\"\n  command = \"mine # a3t-guard\"\n";
    write(&grok, other);

    let doctor = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(doctor.contains("claude hooks: none"), "{doctor}");
    assert!(doctor.contains("grok hooks: none"), "{doctor}");

    assert_ok(&s.az("alpha", &repo, &["hooks", "install", "--all"]));
    let after = std::fs::read_to_string(&grok).unwrap();
    assert!(after.starts_with(other), "{after}");
    assert!(
        after.contains("command = \"ag guard # ag-guard\""),
        "{after}"
    );
    let after = std::fs::read_to_string(&claude).unwrap();
    assert!(after.contains("echo '# a3t-guard' >> log"), "{after}");
    assert!(after.contains("\"ag guard # ag-guard\""), "{after}");
    let doctor = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(
        doctor.contains("claude hooks: session-start, stop, guard"),
        "{doctor}"
    );
    assert!(doctor.contains("grok hooks: guard"), "{doctor}");
}
