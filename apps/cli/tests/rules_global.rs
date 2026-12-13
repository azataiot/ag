mod common;

use common::*;
use std::path::PathBuf;

const RULES: &str = "# Rules\n\nRun the tests.\n";

fn user_home(s: &Sandbox) -> PathBuf {
    s.root.join("home")
}

fn source(s: &Sandbox, machine: &str) -> PathBuf {
    s.a3t_home(machine).join("user/AGENTS.md")
}

fn hide_rules_files_globally(s: &Sandbox) {
    write(&s.root.join("global-ignore"), "AGENTS.md\n");
}

#[test]
fn rules_install_links_each_agent_and_keeps_a_file_that_was_in_the_way() {
    let s = Sandbox::new();
    s.setup("east");
    let home = user_home(&s);
    write(&source(&s, "east"), RULES);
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
        doctor.contains("claude rules: linked to the store"),
        "{doctor}"
    );
    assert!(doctor.contains("agy rules: not linked"), "{doctor}");
}

#[test]
fn rules_install_replaces_a_link_to_another_file_and_keeps_that_link() {
    let s = Sandbox::new();
    s.setup("east");
    let home = user_home(&s);
    write(&source(&s, "east"), RULES);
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
    s.setup("east");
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
    s.setup("east");
    let home = user_home(&s);
    write(&source(&s, "east"), RULES);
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
fn the_global_rules_reach_a_second_machine_past_a_global_ignore_of_their_name() {
    let s = Sandbox::new();
    hide_rules_files_globally(&s);
    s.setup("east");
    s.setup("west");
    write(&source(&s, "east"), RULES);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_eq!(std::fs::read_to_string(source(&s, "west")).unwrap(), RULES);
}

#[test]
fn doctor_warns_when_the_global_rules_are_too_large_for_an_agent() {
    let s = Sandbox::new();
    s.setup("east");
    write(&source(&s, "east"), &"rule\n".repeat(5000));
    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(doctor.contains("25000 bytes"), "{doctor}");
    assert!(doctor.contains("24000"), "{doctor}");
}

fn excludes_file(s: &Sandbox) -> String {
    s.git(
        &s.root,
        &[
            "config",
            "--global",
            "--default",
            "",
            "--get",
            "core.excludesFile",
        ],
    )
}

#[test]
fn setup_moves_the_global_ignore_into_the_store_and_loses_no_line() {
    let s = Sandbox::new();
    write(&s.root.join("global-ignore"), ".DS_Store\n*.swp\n");
    s.setup("east");
    let stored = s.a3t_home("east").join("user/gitignore");

    assert_ok(&s.az("east", &s.root, &["setup", "--global-gitignore"]));
    assert_eq!(excludes_file(&s).trim(), stored.display().to_string());
    let text = std::fs::read_to_string(&stored).unwrap();
    for line in [".DS_Store", "*.swp", "/a3t"] {
        assert!(text.lines().any(|l| l == line), "{line} in {text}");
    }
    let repo = s.repo("work", "[project]\nname = \"myapp\"\n");
    write(&repo.join("notes.swp"), "x\n");
    assert!(
        s.git(&repo, &["check-ignore", "notes.swp"])
            .contains("notes.swp")
    );

    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(
        doctor.contains(&format!("global ignore: {}", stored.display())),
        "{doctor}"
    );
}

#[test]
fn setup_stops_when_this_machine_has_ignore_lines_that_the_store_lacks() {
    let s = Sandbox::new();
    s.setup("east");
    let stored = s.a3t_home("east").join("user/gitignore");
    write(&stored, ".DS_Store\n");
    let local = s.root.join("local-ignore");
    write(&local, "# mine\n.DS_Store\n*.log\n\n");
    s.git(
        &s.root,
        &[
            "config",
            "--global",
            "core.excludesFile",
            &local.display().to_string(),
        ],
    );

    let out = s.az("east", &s.root, &["setup", "--global-gitignore"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("*.log") && err.contains("--drop"), "{err}");
    assert!(!err.contains("# mine"), "{err}");
    assert_eq!(excludes_file(&s).trim(), local.display().to_string());

    assert_ok(&s.az("east", &s.root, &["setup", "--global-gitignore", "--drop"]));
    assert_eq!(excludes_file(&s).trim(), stored.display().to_string());
    let text = std::fs::read_to_string(&stored).unwrap();
    assert!(!text.contains("*.log"), "{text}");
    assert_eq!(
        std::fs::read_to_string(&local).unwrap(),
        "# mine\n.DS_Store\n*.log\n\n"
    );
}

#[test]
fn setup_without_the_flag_leaves_the_git_setting_alone() {
    let s = Sandbox::new();
    s.setup("east");
    assert_eq!(
        excludes_file(&s).trim(),
        s.root.join("global-ignore").display().to_string()
    );
    assert!(!s.a3t_home("east").join("user/gitignore").exists());
}

#[test]
fn rules_get_and_put_read_and_write_the_store_s_global_rules() {
    let s = Sandbox::new();
    s.setup("east");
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
    assert_eq!(std::fs::read_to_string(source(&s, "east")).unwrap(), RULES);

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
