mod common;

use common::*;
use std::path::{Path, PathBuf};

const A3T: &str = "[project]\nname = \"myapp\"\nstore = \"a3t\"\n";
const OTHER: &str = "[project]\nname = \"myapp\"\nstore = \"other-tool\"\n";
const NO_KEY: &str = "[project]\nname = \"myapp\"\n";

fn remote_files(home: &Path) -> String {
    git(home, &["fetch", "-q", "origin"]);
    git(home, &["ls-tree", "-r", "--name-only", "FETCH_HEAD"])
}

fn pending(home: &Path) -> String {
    git(home, &["status", "--porcelain", "-uall"])
}

#[test]
fn session_start_does_nothing_in_a_repo_that_a3t_does_not_own() {
    let s = Sandbox::new();
    s.setup("alpha");
    for (name, toml) in [("one", NO_KEY), ("two", OTHER)] {
        let repo = s.repo(name, toml);
        write(&s.a3t_home("alpha").join("projects/note.md"), "pending\n");
        let out = s.az("alpha", &repo, &["hook", "session-start"]);
        assert_ok(&out);
        assert_eq!(stdout(&out), "", "{name}");
        assert_eq!(stderr(&out), "", "{name}");
        assert!(
            std::fs::symlink_metadata(repo.join("a3t")).is_err(),
            "{name}"
        );
        assert!(pending(&s.a3t_home("alpha")).contains("note.md"), "{name}");
    }
}

#[test]
fn session_start_links_the_project_and_its_rules_and_syncs() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("myapp", A3T);
    let home = s.a3t_home("alpha");
    write(&home.join("projects/myapp/AGENTS.md"), "# Rules\n");

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "", "{}", stdout(&out));
    assert_eq!(
        std::fs::read_link(repo.join("a3t")).unwrap(),
        home.join("projects/myapp")
    );
    assert_eq!(
        std::fs::read_link(repo.join("AGENTS.md")).unwrap(),
        PathBuf::from("a3t/AGENTS.md")
    );
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "# Rules\n"
    );
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? az.toml");
    assert!(remote_files(&home).contains("projects/myapp/AGENTS.md"));

    let again = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&again);
    assert_eq!(stdout(&again), "");
}

#[test]
fn session_start_links_the_folder_that_the_hook_input_names() {
    let s = Sandbox::new();
    s.setup("alpha");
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
        std::fs::read_link(session.join("a3t")).unwrap(),
        s.a3t_home("alpha").join("projects/myapp")
    );
    assert!(std::fs::symlink_metadata(start.join("a3t")).is_err());
}

#[test]
fn session_start_uses_the_start_folder_when_the_input_names_no_usable_folder() {
    let s = Sandbox::new();
    s.setup("alpha");
    let start = s.repo("start", A3T);
    let session = s.repo("session", A3T);
    let missing = s.root.join("missing");
    for input in [
        String::new(),
        "not json".to_string(),
        "{\"cwd\":\"../session\"}".to_string(),
        format!("{{\"cwd\":\"{}\"}}", missing.display()),
        format!("{{\"cwd\":\"{}\"}}", start.join("az.toml").display()),
        "{\"cwd\":3}".to_string(),
    ] {
        let out = s.az_input("alpha", &start, &["hook", "session-start"], &input);
        assert_ok(&out);
        assert_eq!(stdout(&out), "", "{input}: {}", stdout(&out));
        assert!(
            std::fs::symlink_metadata(start.join("a3t")).is_ok(),
            "{input}"
        );
        assert!(
            std::fs::symlink_metadata(session.join("a3t")).is_err(),
            "{input}"
        );
        std::fs::remove_file(start.join("a3t")).unwrap();
    }
}

#[test]
fn session_start_does_not_wait_for_an_input_that_never_closes() {
    let s = Sandbox::new();
    s.setup("alpha");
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
    assert!(std::fs::symlink_metadata(start.join("a3t")).is_ok());
}

#[test]
fn session_start_names_the_store_folder_for_the_file_pane_when_asked() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    let out = s.az(
        "alpha",
        &repo,
        &["hook", "session-start", "--file-pane-hint"],
    );
    assert_ok(&out);
    let projects = s.a3t_home("alpha").join("projects");
    assert!(
        stdout(&out).contains(&projects.display().to_string()),
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_store_value_of_another_tool_is_not_a3ts_and_doctor_shows_it() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\nstore = \"a3\"\n");
    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "");
    assert!(std::fs::symlink_metadata(repo.join("a3t")).is_err());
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
    s.cache("alpha");
    let repo = s.repo("myapp", "[project]\nname = \"myapp\"\nstore = 3\n");
    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("store must be text"),
        "{}",
        stdout(&out)
    );
    assert!(std::fs::symlink_metadata(repo.join("a3t")).is_err());
    // A key that cannot be read never opens the key folder.
    let guard = s.az_input("alpha", &repo, &["guard"], &guard_input(&s, &repo));
    assert_eq!(guard.status.code(), Some(2));
}

#[test]
fn a_hook_outside_any_project_is_silent() {
    let s = Sandbox::new();
    s.cache("alpha");
    let dir = s.root.join("plain");
    std::fs::create_dir_all(&dir).unwrap();
    for event in ["session-start", "stop"] {
        let out = s.az("alpha", &dir, &["hook", event]);
        assert_ok(&out);
        assert_eq!(stdout(&out), "");
        assert_eq!(stderr(&out), "");
    }
}

#[test]
fn a_sync_conflict_at_session_start_is_one_line_and_the_session_goes_on() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let repo = s.repo("myapp", A3T);
    let doc = "projects/myapp/docs/note/index.md";
    write(&s.a3t_home("beta").join(doc), "beta\n");
    assert_ok(&s.az("beta", &s.root, &["sync"]));
    write(&s.a3t_home("alpha").join(doc), "alpha\n");

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert_eq!(text.lines().count(), 1, "{text}");
    assert!(
        text.contains("conflict in") && text.contains("note/index.md"),
        "{text}"
    );
    assert_eq!(
        std::fs::read_to_string(s.a3t_home("alpha").join(doc)).unwrap(),
        "alpha\n"
    );
}

#[test]
fn a_session_hook_syncs_its_own_project_and_leaves_the_others() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("myapp", A3T);
    let home = s.a3t_home("alpha");
    write(&home.join("projects/myapp/docs/mine/index.md"), "mine\n");
    write(&home.join("projects/other/docs/draft/index.md"), "half\n");

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "", "{}", stdout(&out));
    let remote = remote_files(&home);
    assert!(
        remote.contains("projects/myapp/docs/mine/index.md"),
        "{remote}"
    );
    assert!(!remote.contains("projects/other/"), "{remote}");
    assert_eq!(
        std::fs::read_to_string(home.join("projects/other/docs/draft/index.md")).unwrap(),
        "half\n"
    );

    // A plain sync takes every project.
    assert_ok(&s.az("alpha", &s.root, &["sync"]));
    assert!(remote_files(&home).contains("projects/other/docs/draft/index.md"));
}

#[test]
fn a_session_hook_pulls_around_a_draft_in_another_project() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let repo = s.repo("myapp", A3T);
    let theirs = "projects/other/docs/note/index.md";
    let draft = "projects/other/docs/draft/index.md";
    write(&s.a3t_home("beta").join(theirs), "beta\n");
    assert_ok(&s.az("beta", &s.root, &["sync"]));
    let alpha = s.a3t_home("alpha");
    write(&alpha.join(draft), "half\n");
    write(&alpha.join("projects/myapp/docs/mine/index.md"), "mine\n");

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "", "{}", stdout(&out));
    let remote = remote_files(&alpha);
    assert!(
        remote.contains("projects/myapp/docs/mine/index.md"),
        "{remote}"
    );
    assert!(!remote.contains(draft), "{remote}");
    assert_eq!(
        std::fs::read_to_string(alpha.join(theirs)).unwrap(),
        "beta\n"
    );
    assert_eq!(
        std::fs::read_to_string(alpha.join(draft)).unwrap(),
        "half\n"
    );
}

#[test]
fn stop_syncs_once_inside_five_minutes() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("myapp", A3T);
    let home = s.a3t_home("alpha");
    write(&home.join("projects/myapp/docs/one/index.md"), "one\n");
    assert_ok(&s.az("alpha", &repo, &["hook", "stop"]));
    assert!(remote_files(&home).contains("docs/one/index.md"));

    write(&home.join("projects/myapp/docs/two/index.md"), "two\n");
    assert_ok(&s.az("alpha", &repo, &["hook", "stop"]));
    assert!(pending(&home).contains("docs/two/"));
    assert!(!remote_files(&home).contains("docs/two/index.md"));
}

#[test]
fn stop_syncs_the_project_of_the_folder_that_the_hook_input_names() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("myapp", A3T);
    let start = s.root.join("plain");
    std::fs::create_dir_all(&start).unwrap();
    let home = s.a3t_home("alpha");
    write(&home.join("projects/myapp/docs/one.md"), "one\n");
    let input = format!(
        "{{\"hook_event_name\":\"Stop\",\"cwd\":\"{}\"}}",
        repo.display()
    );

    assert_ok(&s.az_input("alpha", &start, &["hook", "stop"], &input));
    assert!(remote_files(&home).contains("docs/one.md"));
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
fn the_session_hooks_do_not_sync_the_store_when_a_server_is_set() {
    for token in [true, false] {
        let s = Sandbox::new();
        s.setup("alpha");
        let repo = s.repo("myapp", A3T);
        let home = s.a3t_home("alpha");
        write(&home.join("projects/myapp/docs/one/index.md"), "one\n");
        let pushed = s.git(&home, &["ls-remote", "origin"]);
        for event in ["session-start", "stop"] {
            let out = with_server(&s, &repo, &["hook", event], token);
            assert_ok(&out);
            assert!(!stdout(&out).contains("sync"), "{token} {event}: {out:?}");
        }
        assert!(pending(&home).contains("docs/one/"), "{token}");
        assert_eq!(s.git(&home, &["ls-remote", "origin"]), pushed, "{token}");
        // The project is still linked, from the store as before.
        assert_eq!(
            std::fs::read_link(repo.join("a3t")).unwrap(),
            home.join("projects/myapp")
        );
    }
}

#[test]
fn stop_does_nothing_in_a_repo_that_a3t_does_not_own() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("myapp", NO_KEY);
    let home = s.a3t_home("alpha");
    write(&home.join("projects/myapp/docs/one/index.md"), "one\n");
    assert_ok(&s.az("alpha", &repo, &["hook", "stop"]));
    assert!(pending(&home).contains("docs/one/"));
}

#[test]
fn the_rules_link_leaves_a_real_file_and_a_tracked_file_alone() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");

    let real = s.repo("real", "[project]\nname = \"real\"\nstore = \"a3t\"\n");
    write(&home.join("projects/real/AGENTS.md"), "store\n");
    write(&real.join("AGENTS.md"), "mine\n");
    let out = s.az("alpha", &real, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("AGENTS.md"), "{}", stdout(&out));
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
    write(&home.join("projects/tracked/AGENTS.md"), "store\n");
    write(&tracked.join("AGENTS.md"), "mine\n");
    s.git(&tracked, &["add", "AGENTS.md"]);
    s.git(&tracked, &["commit", "-q", "-m", "rules"]);
    std::fs::remove_file(tracked.join("AGENTS.md")).unwrap();
    let out = s.az("alpha", &tracked, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("tracks"), "{}", stdout(&out));
    assert!(std::fs::symlink_metadata(tracked.join("AGENTS.md")).is_err());
}

#[test]
fn init_links_the_rules_too() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("myapp", NO_KEY);
    write(
        &s.a3t_home("alpha").join("projects/myapp/AGENTS.md"),
        "# Rules\n",
    );
    assert_ok(&s.az("alpha", &repo, &["init"]));
    assert_eq!(
        std::fs::read_link(repo.join("AGENTS.md")).unwrap(),
        PathBuf::from("a3t/AGENTS.md")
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
        .filter(|c| c.contains("# a3t-"))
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
    assert_eq!(after.matches("# a3t-guard").count(), 1, "{after}");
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
    assert!(after.contains("\"a3t-guard\""), "{after}");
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
fn session_start_syncs_the_rules_past_a_global_ignore_of_their_name() {
    let s = Sandbox::new();
    write(Path::new(&s.remote("global-ignore")), "AGENTS.md\n");
    s.setup("alpha");
    let repo = s.repo("myapp", A3T);
    let home = s.a3t_home("alpha");
    write(&home.join("projects/myapp/AGENTS.md"), "# Rules\n");

    assert_ok(&s.az("alpha", &repo, &["hook", "session-start"]));
    assert!(
        remote_files(&home).contains("projects/myapp/AGENTS.md"),
        "{}",
        remote_files(&home)
    );
}

#[test]
fn session_start_links_no_rules_through_a_folder_that_init_refused() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    write(
        &s.a3t_home("alpha").join("projects/myapp/AGENTS.md"),
        "# Rules\n",
    );
    write(&repo.join("a3t/AGENTS.md"), "# Not the store\n");

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("the ./a3t link failed"),
        "{}",
        stdout(&out)
    );
    assert!(std::fs::symlink_metadata(repo.join("AGENTS.md")).is_err());
}

#[test]
fn session_start_links_rules_that_arrive_in_its_own_sync() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let repo = s.repo("myapp", A3T);
    let beta = s.a3t_home("beta");
    write(&beta.join("projects/myapp/AGENTS.md"), "# Rules\n");
    assert_ok(&s.az("beta", &repo, &["sync"]));

    assert_ok(&s.az("alpha", &repo, &["hook", "session-start"]));
    assert_eq!(
        std::fs::read_to_string(repo.join("AGENTS.md")).unwrap(),
        "# Rules\n"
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
    assert!(
        std::fs::read_to_string(&file)
            .unwrap()
            .contains("a3t-guard")
    );
}

#[test]
fn sync_adds_the_rules_exception_to_a_store_from_before_it() {
    let s = Sandbox::new();
    write(Path::new(&s.remote("global-ignore")), "AGENTS.md\n");
    s.setup("alpha");
    let repo = s.repo("myapp", A3T);
    let home = s.a3t_home("alpha");
    let ignore = std::fs::read_to_string(home.join(".gitignore")).unwrap();
    write(
        &home.join(".gitignore"),
        &ignore.replace("!/projects/*/AGENTS.md\n", ""),
    );
    write(&home.join("projects/myapp/AGENTS.md"), "# Rules\n");

    assert_ok(&s.az("alpha", &repo, &["sync"]));
    assert!(
        remote_files(&home).contains("projects/myapp/AGENTS.md"),
        "{}",
        remote_files(&home)
    );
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
        &tool_input(&repo, "Bash", "{\"command\":\"cat az.toml\"}"),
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
    assert_eq!(once.matches("# a3t-guard").count(), 1, "{once}");
    assert!(once.contains("\"ag guard # a3t-guard\""), "{once}");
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
        after.contains("command = \"ag guard # a3t-guard\""),
        "{after}"
    );
    let after = std::fs::read_to_string(&claude).unwrap();
    assert!(after.contains("echo '# a3t-guard' >> log"), "{after}");
    assert!(after.contains("\"ag guard # a3t-guard\""), "{after}");
    let doctor = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(
        doctor.contains("claude hooks: session-start, stop, guard"),
        "{doctor}"
    );
    assert!(doctor.contains("grok hooks: guard"), "{doctor}");
}
