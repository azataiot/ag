mod common;

use common::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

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
        assert_eq!(names(&home.join(".claude")), ["CLAUDE.md"], "{args:?}");
        assert!(names(&home.join(".codex")).is_empty(), "{args:?}");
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

fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn set_mode(dir: &Path, mode: u32) {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(mode)).unwrap();
}

const INSTALLS: [&[&str]; 2] = [
    &["rules", "install", "--all"],
    &["hooks", "install", "--all", "--rules"],
];

#[test]
fn a_refusal_for_one_agent_changes_no_other_agent() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let home = user_home(&s);
    write(&home.join(".claude/CLAUDE.md"), "my rules\n");
    write(&home.join(".codex/AGENTS.md"), "second\n");
    write(&home.join(".codex/AGENTS.md.before-a3t"), "first\n");

    for args in INSTALLS {
        let out = s.az("east", &s.root, args);
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains(".codex/AGENTS.md"), "{args:?}");
        assert_eq!(names(&home.join(".claude")), ["CLAUDE.md"], "{args:?}");
        assert_eq!(
            names(&home.join(".codex")),
            ["AGENTS.md", "AGENTS.md.before-a3t"],
            "{args:?}"
        );
    }
    assert_eq!(
        std::fs::read_to_string(home.join(".claude/CLAUDE.md")).unwrap(),
        "my rules\n"
    );
}

#[test]
fn a_failure_after_the_first_link_still_names_the_first_backup() {
    for args in INSTALLS {
        let s = Sandbox::new();
        let _server = serve(&s, Some(RULES));
        let home = user_home(&s);
        write(&home.join(".claude/CLAUDE.md"), "my rules\n");
        // The hooks of agy go into the inner folder, so only its link fails.
        std::fs::create_dir_all(home.join(".gemini/config")).unwrap();
        set_mode(&home.join(".gemini"), 0o555);

        let out = s.az("east", &s.root, args);
        set_mode(&home.join(".gemini"), 0o755);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            stderr(&out).contains(".gemini/AGENTS.md"),
            "{args:?}: {}",
            stderr(&out)
        );
        let backup = home.join(".claude/CLAUDE.md.before-a3t");
        assert_eq!(std::fs::read_to_string(&backup).unwrap(), "my rules\n");
        assert!(
            stdout(&out).contains(&format!("the old file is {}", backup.display())),
            "{args:?}: {}",
            stdout(&out)
        );
    }
}

#[test]
fn an_agent_folder_that_cannot_be_judged_is_an_error_and_not_skipped() {
    let s = Sandbox::new();
    let _server = serve(&s, Some(RULES));
    let home = user_home(&s);
    write(&home.join(".claude/CLAUDE.md"), "my rules\n");
    let codex = home.join(".codex");
    let refused = |what: &str| {
        let out = s.az("east", &s.root, INSTALLS[0]);
        assert!(!out.status.success(), "{what}: {}", stdout(&out));
        assert!(stderr(&out).contains(".codex"), "{what}: {}", stderr(&out));
        assert_eq!(names(&home.join(".claude")), ["CLAUDE.md"], "{what}");
    };

    std::os::unix::fs::symlink(s.root.join("unmounted/codex"), &codex).unwrap();
    refused("a link that leads nowhere");
    std::fs::remove_file(&codex).unwrap();

    write(&codex, "");
    refused("a file");
    std::fs::remove_file(&codex).unwrap();

    std::fs::create_dir(&codex).unwrap();
    set_mode(&codex, 0o600);
    refused("a folder that cannot be entered");
    set_mode(&codex, 0o000);
    refused("a folder that cannot be read");
    set_mode(&codex, 0o755);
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
