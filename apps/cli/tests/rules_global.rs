mod common;

use common::*;
use std::path::PathBuf;

const RULES: &str = "# Rules\n\nRun the tests.\n";

fn user_home(s: &Sandbox) -> PathBuf {
    s.root.join("home")
}

// This machine's copy of the server's global rules, which the links name.
fn source(s: &Sandbox, machine: &str) -> PathBuf {
    s.root
        .join(format!("home/ag-{machine}/mirror/user/AGENTS.md"))
}

// A server with these global rules, or none, and the machine east that
// uses it.
fn serve(s: &Sandbox, rules: Option<&str>) -> TestServer {
    let server = s.server_seeded(|data| {
        if let Some(rules) = rules {
            write(&data.join("user/AGENTS.md"), rules);
        }
    });
    s.connect(&server, "east");
    s.cache("east");
    server
}

#[test]
fn rules_install_links_each_agent_and_keeps_a_file_that_was_in_the_way() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let home = user_home(&s);
    write(&home.join(".claude/CLAUDE.md"), "old claude rules\n");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    std::fs::create_dir_all(home.join(".grok")).unwrap();

    let out = s.az("east", &s.root, &["rules", "install", "--all"]);
    assert_ok(&out);
    let report = stdout(&out);
    for link in [".claude/CLAUDE.md", ".codex/AGENTS.md", ".grok/AGENTS.md"] {
        assert_eq!(
            std::fs::read_link(home.join(link)).unwrap(),
            source(&s, "east"),
            "{link}"
        );
        assert_eq!(std::fs::read_to_string(home.join(link)).unwrap(), RULES);
    }
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md.before-a3t")).unwrap(),
        "old claude rules\n"
    );
    assert!(!home.join(".gemini").exists());
    assert!(report.contains("agy rules: skipped"), "{report}");

    let again = stdout(&s.az("east", &s.root, &["rules", "install", "--all"]));
    assert!(again.contains("claude rules: already linked"), "{again}");
    assert!(!home.join(".codex/AGENTS.md.before-a3t").exists());

    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(
        doctor.contains("claude rules: linked from the server"),
        "{doctor}"
    );
    assert!(doctor.contains("agy rules: not linked"), "{doctor}");
}

#[test]
fn rules_install_replaces_a_link_to_another_file_and_keeps_that_link() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let home = user_home(&s);
    let elsewhere = s.root.join("elsewhere.md");
    write(&elsewhere, "other rules\n");
    std::fs::create_dir_all(home.join(".claude")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join(".claude/CLAUDE.md")).unwrap();

    assert_ok(&s.az("east", &s.root, &["rules", "install", "claude"]));
    assert_eq!(
        std::fs::read_link(home.join(".claude/CLAUDE.md")).unwrap(),
        source(&s, "east")
    );
    assert_eq!(
        std::fs::read_link(home.join(".claude/CLAUDE.md.before-a3t")).unwrap(),
        elsewhere
    );
    assert_eq!(
        std::fs::read_to_string(&elsewhere).unwrap(),
        "other rules\n"
    );
}

#[test]
fn rules_install_without_a_source_changes_nothing() {
    let s = Sandbox::new();
    let _server = serve(&s, None);
    let home = user_home(&s);
    write(&home.join(".claude/CLAUDE.md"), "old claude rules\n");

    let out = s.az("east", &s.root, &["rules", "install", "--all"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("user/AGENTS.md"), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap(),
        "old claude rules\n"
    );
    assert!(!home.join(".claude/CLAUDE.md.before-a3t").exists());
    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(!doctor.contains("claude rules"), "{doctor}");
}

#[test]
fn rules_install_never_overwrites_an_older_backup() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let home = user_home(&s);
    write(&home.join(".claude/CLAUDE.md"), "second\n");
    write(&home.join(".claude/CLAUDE.md.before-a3t"), "first\n");

    let out = s.az("east", &s.root, &["rules", "install", "claude"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("before-a3t"), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap(),
        "second\n"
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md.before-a3t")).unwrap(),
        "first\n"
    );
}

#[test]
fn an_install_during_another_install_is_refused_before_anything_moves() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let home = user_home(&s);
    write(&home.join(".claude/CLAUDE.md"), "my rules\n");
    std::fs::create_dir_all(home.join(".codex")).unwrap();
    let other = std::fs::File::open(home.join(".claude")).unwrap();
    other.try_lock().unwrap();

    for args in [
        &["rules", "install", "--all"][..],
        &["rules", "install", "claude"],
        &["hooks", "install", "--all", "--rules"],
    ] {
        let out = s.az("east", &s.root, args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            stderr(&out).contains("another install"),
            "{args:?}: {}",
            stderr(&out)
        );
        let names = |dir: &str| {
            std::fs::read_dir(home.join(dir))
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<Vec<_>>()
        };
        assert_eq!(names(".claude"), ["CLAUDE.md"], "{args:?}");
        assert!(names(".codex").is_empty(), "{args:?}");
    }
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap(),
        "my rules\n"
    );

    drop(other);
    assert_ok(&s.az("east", &s.root, &["rules", "install", "--all"]));
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md.before-a3t")).unwrap(),
        "my rules\n"
    );
}

#[test]
fn two_agents_that_share_a_folder_do_not_wait_for_each_other() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let shared = user_home(&s).join(".claude");
    std::fs::create_dir_all(&shared).unwrap();

    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &s.root,
            &["rules", "install", "--all"],
        )
        .env("CODEX_HOME", &shared)
        .output()
        .unwrap();
    assert_ok(&out);
    for name in ["CLAUDE.md", "AGENTS.md"] {
        assert_eq!(
            std::fs::read_link(shared.join(name)).unwrap(),
            source(&s, "east"),
            "{name}"
        );
    }
}

#[test]
fn doctor_warns_when_the_global_rules_are_too_large_for_an_agent() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(&"rule\n".repeat(5000)));
    assert_ok(&s.az("east", &s.root, &["rules", "install", "--all"]));
    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(doctor.contains("25000 bytes"), "{doctor}");
    assert!(doctor.contains("24000"), "{doctor}");
}

#[test]
fn rules_get_and_put_read_and_write_the_server_s_global_rules() {
    let s = Sandbox::new();
    let server = serve(&s, None);
    let none = s.az("east", &s.root, &["rules", "get", "--global"]);
    assert!(!none.status.success());
    let said = stderr(&none);
    assert!(said.contains("ag rules put --global"), "{said}");

    let file = s.root.join("rules.md");
    write(&file, RULES);
    let file = file.to_str().unwrap();
    let out = s.az(
        "east",
        &s.root,
        &["rules", "put", file, "--global", "--base", "new"],
    );
    assert_ok(&out);
    assert!(
        stdout(&out).contains("created the global rules"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(server.data.join("user/AGENTS.md")).unwrap(),
        RULES
    );

    let got = s.az("east", &s.root, &["rules", "get", "--global"]);
    assert_ok(&got);
    assert_eq!(String::from_utf8_lossy(&got.stdout), RULES);
    let said = stderr(&got);
    assert!(said.starts_with("revision: "), "{said}");

    // Rules there already are not new.
    let again = s.az(
        "east",
        &s.root,
        &["rules", "put", file, "--global", "--base", "new"],
    );
    assert!(!again.status.success());
    let said = stderr(&again);
    assert!(said.contains("there already"), "{said}");
}
