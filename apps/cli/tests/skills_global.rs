mod common;

use common::*;
use std::path::PathBuf;

const SKILL: &str = "---\nname: alpha\n---\n";
const A3T: &str = "[project]\nname = \"myapp\"\nstore = \"a3t\"\n";

fn user_home(s: &Sandbox) -> PathBuf {
    s.root.join("home")
}

// This machine's copy of the server's hub skills, which the links name.
fn hub(s: &Sandbox) -> PathBuf {
    s.root.join("home/ag-east/mirror/skills")
}

// The hub skills in the server's data folder.
fn served(server: &TestServer) -> PathBuf {
    server.data.join("skills")
}

// A server with the project myapp, and the machine east that uses it. Its
// hub also holds the two skills built into ag, so a count of the hub's
// skills is two more than a test wrote.
fn serve(s: &Sandbox) -> TestServer {
    let server = s.server_seeded(|data| {
        std::fs::create_dir_all(data.join("projects/myapp")).unwrap();
    });
    s.connect(&server, "east");
    s.cache("east");
    server
}

fn agent_folders(s: &Sandbox, names: &[&str]) {
    for name in names {
        std::fs::create_dir_all(user_home(s).join(name)).unwrap();
    }
}

#[test]
fn skills_install_links_each_hub_skill_into_each_agent_folder() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    agent_folders(&s, &[".claude", ".codex", ".gemini", ".grok"]);

    let out = s.az("east", &s.root, &["skills", "install", "--all"]);
    assert_ok(&out);
    for folder in [".claude/skills", ".agents/skills"] {
        let link = home.join(folder).join("alpha");
        assert_eq!(std::fs::read_link(&link).unwrap(), hub(&s).join("alpha"));
        assert_eq!(
            std::fs::read_to_string(link.join("SKILL.md")).unwrap(),
            SKILL
        );
    }
    assert!(!home.join(".grok/skills").exists());
    assert!(!home.join(".gemini/skills").exists());

    let again = s.az("east", &s.root, &["skills", "install", "--all"]);
    assert_ok(&again);
    assert!(!stdout(&again).contains("linked"), "{}", stdout(&again));

    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    for agent in ["claude", "codex", "agy", "grok"] {
        assert!(
            doctor.contains(&format!("{agent} skills: 3 linked")),
            "{doctor}"
        );
    }
}

#[test]
fn skills_install_reports_a_name_conflict_and_leaves_it_alone() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    write(
        &served(&server).join("beta/SKILL.md"),
        "---\nname: beta\n---\n",
    );
    agent_folders(&s, &[".claude", ".codex"]);
    write(&home.join(".agents/skills/alpha/SKILL.md"), "old alpha\n");
    let elsewhere = s.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(home.join(".claude/skills")).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join(".claude/skills/beta")).unwrap();

    let out = s.az("east", &s.root, &["skills", "install", "--all"]);
    assert_ok(&out);
    let report = stdout(&out);
    assert!(
        report.contains("alpha: a real folder, left as it is"),
        "{report}"
    );
    assert!(
        report.contains("beta: a link to elsewhere, left as it is"),
        "{report}"
    );
    assert_eq!(
        std::fs::read_to_string(home.join(".agents/skills/alpha/SKILL.md")).unwrap(),
        "old alpha\n"
    );
    assert_eq!(
        std::fs::read_link(home.join(".claude/skills/beta")).unwrap(),
        elsewhere
    );
    assert_eq!(
        std::fs::read_link(home.join(".claude/skills/alpha")).unwrap(),
        hub(&s).join("alpha")
    );
    assert_eq!(
        std::fs::read_link(home.join(".agents/skills/beta")).unwrap(),
        hub(&s).join("beta")
    );

    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(
        doctor.contains("codex skills: 3 linked, alpha not linked (a real folder)"),
        "{doctor}"
    );
    assert!(
        doctor.contains("claude skills: 3 linked, beta not linked (a link to elsewhere)"),
        "{doctor}"
    );
}

#[test]
fn skills_install_removes_the_link_of_a_skill_that_left_the_hub() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    agent_folders(&s, &[".claude", ".codex"]);
    write(&home.join(".agents/skills/own/SKILL.md"), "mine\n");
    let elsewhere = s.root.join("gone-elsewhere");
    std::os::unix::fs::symlink(&elsewhere, home.join(".agents/skills/foreign")).unwrap();
    assert_ok(&s.az("east", &s.root, &["skills", "install", "--all"]));

    std::fs::remove_dir_all(served(&server).join("alpha")).unwrap();
    let out = s.az("east", &s.root, &["skills", "install", "--all"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("alpha: removed, its skill is gone"),
        "{}",
        stdout(&out)
    );
    for folder in [".claude/skills", ".agents/skills"] {
        assert!(std::fs::symlink_metadata(home.join(folder).join("alpha")).is_err());
    }
    assert!(home.join(".agents/skills/own/SKILL.md").is_file());
    assert_eq!(
        std::fs::read_link(home.join(".agents/skills/foreign")).unwrap(),
        elsewhere
    );
}

#[test]
fn skills_install_skips_an_agent_that_is_not_installed() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    agent_folders(&s, &[".claude"]);

    let out = s.az("east", &s.root, &["skills", "install", "--all"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("codex skills: skipped"),
        "{}",
        stdout(&out)
    );
    assert!(home.join(".claude/skills/alpha").exists());
    assert!(!home.join(".agents").exists());

    assert_ok(&s.az("east", &s.root, &["skills", "install", "codex"]));
    assert!(!home.join(".agents").exists());
    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(doctor.contains("codex skills: not installed"), "{doctor}");
}

#[test]
fn session_start_links_the_hub_skills_for_each_agent() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    agent_folders(&s, &[".claude", ".codex"]);
    let repo = s.repo("myapp", A3T);

    let out = s.az("east", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), "", "{}", stdout(&out));
    for folder in [".claude/skills", ".agents/skills"] {
        assert_eq!(
            std::fs::read_link(home.join(folder).join("alpha")).unwrap(),
            hub(&s).join("alpha")
        );
    }
}

#[test]
fn a_folder_that_fails_is_named_and_the_other_folder_is_still_linked() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    agent_folders(&s, &[".claude", ".codex"]);
    write(&home.join(".claude/skills"), "not a folder\n");

    let out = s.az("east", &s.root, &["skills", "install", "--all"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains(".claude/skills"), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_link(home.join(".agents/skills/alpha")).unwrap(),
        hub(&s).join("alpha")
    );
}

#[test]
fn doctor_names_a_global_skills_folder_that_is_a_symlink() {
    let s = Sandbox::new();
    let server = serve(&s);
    let home = user_home(&s);
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    agent_folders(&s, &[".claude"]);
    let elsewhere = s.root.join("dotfiles-skills");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, home.join(".claude/skills")).unwrap();

    let out = stdout(&s.az("east", &s.root, &["skills", "install", "claude"]));
    assert!(
        out.contains("a symlink, so no skill is linked there"),
        "{out}"
    );
    assert!(!elsewhere.join("alpha").exists());
    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(
        doctor.contains("claude skills: the folder is a symlink, so no skill is linked"),
        "{doctor}"
    );
}

#[test]
fn skills_check_names_each_problem_and_fails_on_an_error() {
    let s = Sandbox::new();
    let server = serve(&s);
    write(
        &served(&server).join("review/SKILL.md"),
        "---\nname: review\ndescription: Reviews a diff for bugs when the user asks.\n---\nRead the diff.\n",
    );
    let good = s.az("east", &s.root, &["skills", "check"]);
    assert_ok(&good);
    assert!(
        stdout(&good).contains("skills: 3 checked, no problem"),
        "{}",
        stdout(&good)
    );

    // The fixture skill above has no description.
    write(&served(&server).join("alpha/SKILL.md"), SKILL);
    let bad = s.az("east", &s.root, &["skills", "check"]);
    assert!(!bad.status.success());
    let shown = String::from_utf8_lossy(&bad.stderr);
    assert!(
        shown.contains("hub: alpha/SKILL.md:1: error: the frontmatter has no `description:`"),
        "{shown}"
    );

    let one = s.az(
        "east",
        &s.root,
        &["skills", "check", hub(&s).join("review").to_str().unwrap()],
    );
    assert_ok(&one);
}

// A skill of more than 2 MB, as a hub skill with many HTML assets is, goes
// in one push: the skill routes take any skill the hub keeps.
#[test]
fn skills_push_sends_a_skill_over_two_megabytes() {
    let s = Sandbox::new();
    let server = serve(&s);
    let dir = s.root.join("diagram");
    std::fs::create_dir_all(dir.join("assets")).unwrap();
    std::fs::write(
        dir.join("SKILL.md"),
        "---\nname: diagram\ndescription: Draw a diagram. Use to draw one.\n---\n# Diagram\n",
    )
    .unwrap();
    // Quotes and line breaks each take two bytes in JSON, so the request is
    // larger than the files.
    let page = "<div class=\"box\">\n  <p class=\"label\">step</p>\n</div>\n";
    let mut total = 0;
    for i in 0..6 {
        let text = page.repeat(420 * 1024 / page.len());
        total += text.len();
        std::fs::write(dir.join(format!("assets/page-{i}.html")), text).unwrap();
    }
    assert!(total > 2_400_000, "{total}");
    let pushed = s.az(
        "east",
        &s.root,
        &["skills", "push", dir.to_str().unwrap(), "--global"],
    );
    assert_ok(&pushed);
    let kept = served(&server).join("diagram/assets/page-5.html");
    assert_eq!(
        std::fs::read_to_string(kept).unwrap(),
        std::fs::read_to_string(dir.join("assets/page-5.html")).unwrap()
    );
}
