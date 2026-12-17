mod common;

use common::*;
use std::path::{Path, PathBuf};

fn agent_home(s: &Sandbox) -> PathBuf {
    s.root.join("home")
}

fn slug(path: &Path) -> String {
    path.display().to_string().replace(['/', '.'], "-")
}

// A server with the project myapp, and the machine alpha that uses it.
fn serve(s: &Sandbox) -> TestServer {
    let server = s.server_seeded(|data| {
        std::fs::create_dir_all(data.join("projects/myapp")).unwrap();
    });
    s.connect(&server, "alpha");
    s.cache("alpha");
    server
}

fn myapp(s: &Sandbox, machine: &str, dir: &str) -> PathBuf {
    let repo = s.repo(dir, "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az(machine, &repo, &["init"]));
    repo.canonicalize().unwrap()
}

// This machine's copy of myapp's skills on the server.
fn mirror_skills(s: &Sandbox) -> PathBuf {
    s.root.join("home/ag-alpha/mirror/projects/myapp/skills")
}

fn files(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    fn walk(base: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let p = e.path();
            if e.file_type().unwrap().is_dir() {
                walk(base, &p, out);
            } else {
                out.push(p.strip_prefix(base).unwrap().display().to_string());
            }
        }
    }
    walk(dir, dir, &mut out);
    out.sort();
    out
}

#[test]
fn claude_memory_from_two_checkouts_shares_one_store_folder() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let one = myapp(&s, "alpha", "work");
    let two = myapp(&s, "alpha", "work.wt");
    assert_ok(&s.az("alpha", &one, &["memory", "link", "claude"]));
    assert_ok(&s.az("alpha", &two, &["memory", "link", "claude"]));
    let target = s.cache_home("alpha").join("projects/myapp/memory/claude");
    let link_one = agent_home(&s).join(format!(".claude/projects/{}/memory", slug(&one)));
    let link_two = agent_home(&s).join(format!(".claude/projects/{}/memory", slug(&two)));
    assert!(slug(&two).contains("-work-wt"), "{}", slug(&two));
    assert_eq!(std::fs::read_link(&link_one).unwrap(), target);
    assert_eq!(std::fs::read_link(&link_two).unwrap(), target);
    std::fs::write(link_one.join("note.md"), "shared\n").unwrap();
    assert_eq!(
        std::fs::read_to_string(link_two.join("note.md")).unwrap(),
        "shared\n"
    );
    let again = s.az("alpha", &one, &["memory", "link", "claude"]);
    assert_ok(&again);
    assert!(
        stdout(&again).contains("already linked"),
        "{}",
        stdout(&again)
    );
}

#[test]
fn adoption_copies_every_file_keeps_a_backup_and_stops_on_a_clash() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let grok = agent_home(&s).join(".grok/memory-v2");
    write(&grok.join("global/MEMORY.md"), "# notes\n");
    write(
        &grok.join("workspaces/myapp-1a2b3c4d/topics/one.md"),
        "topic\n",
    );
    write(&grok.join("global/memory_state.sqlite"), "db");
    write(&grok.join("global/memory_state.sqlite-wal"), "wal");
    assert_ok(&s.az("alpha", &repo, &["memory", "link", "grok"]));
    let target = s.cache_home("alpha").join("memory/grok/alpha");
    assert_eq!(std::fs::read_link(&grok).unwrap(), target);
    assert_eq!(
        files(&target),
        vec![
            "global/MEMORY.md",
            "global/memory_state.sqlite",
            "global/memory_state.sqlite-wal",
            "workspaces/myapp-1a2b3c4d/topics/one.md"
        ]
    );
    assert_eq!(
        std::fs::read(target.join("global/memory_state.sqlite")).unwrap(),
        b"db"
    );
    assert_eq!(
        std::fs::read(target.join("global/memory_state.sqlite-wal")).unwrap(),
        b"wal"
    );
    let backups: Vec<_> = std::fs::read_dir(agent_home(&s).join(".grok"))
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("memory-v2.a3t-backup-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    // The notes went to the server; the database files stay on this machine.
    let listed = stdout(&s.az("alpha", &repo, &["memory", "list"]));
    assert!(
        listed.contains("grok/alpha/global/MEMORY.md")
            && listed.contains("grok/alpha/workspaces/myapp-1a2b3c4d/topics/one.md")
            && !listed.contains("sqlite"),
        "{listed}"
    );

    let claude = agent_home(&s).join(format!(".claude/projects/{}/memory", slug(&repo)));
    write(&claude.join("note.md"), "local\n");
    write(
        &s.cache_home("alpha")
            .join("projects/myapp/memory/claude/note.md"),
        "stored\n",
    );
    let out = s.az("alpha", &repo, &["memory", "link", "claude"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("note.md"), "{}", stderr(&out));
    assert!(
        !std::fs::symlink_metadata(&claude)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        std::fs::read_to_string(claude.join("note.md")).unwrap(),
        "local\n"
    );
}

#[test]
fn a_folder_linked_elsewhere_is_left_alone_unless_adopted() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let elsewhere = s.root.join("old-store/memory");
    write(&elsewhere.join("old.md"), "old\n");
    let link = agent_home(&s).join(format!(".claude/projects/{}/memory", slug(&repo)));
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &link).unwrap();
    let out = s.az("alpha", &repo, &["memory", "link", "claude"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--adopt-link"), "{}", stderr(&out));
    assert_eq!(std::fs::read_link(&link).unwrap(), elsewhere);
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["memory", "link", "claude", "--adopt-link"],
    ));
    let target = s.cache_home("alpha").join("projects/myapp/memory/claude");
    assert_eq!(std::fs::read_link(&link).unwrap(), target);
    assert_eq!(
        std::fs::read_to_string(target.join("old.md")).unwrap(),
        "old\n"
    );
    assert!(elsewhere.join("old.md").exists());
}

#[test]
fn adoption_is_refused_while_a_file_is_open() {
    if which("lsof").is_err() {
        return;
    }
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let grok = agent_home(&s).join(".grok/memory-v2");
    write(&grok.join("global/state.sqlite-wal"), "wal");
    let mut holder = std::process::Command::new("sleep")
        .arg("30")
        .stdin(std::fs::File::open(grok.join("global/state.sqlite-wal")).unwrap())
        .spawn()
        .unwrap();
    let out = s.az("alpha", &repo, &["memory", "link", "grok"]);
    let _ = holder.kill();
    let _ = holder.wait();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("open"), "{}", stderr(&out));
    assert!(
        !std::fs::symlink_metadata(&grok)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn skills_link_adds_ignored_links_and_removes_only_its_own() {
    let s = Sandbox::new();
    let server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    // The skills on the server, and this machine's copy that the links name.
    let skills = server.data.join("projects/myapp/skills");
    let copy = mirror_skills(&s);
    write(
        &skills.join("deploy-check/SKILL.md"),
        "---\nname: deploy-check\n---\n",
    );
    write(
        &skills.join("seed-data/SKILL.md"),
        "---\nname: seed-data\n---\n",
    );
    write(&repo.join(".claude/skills/own-skill/SKILL.md"), "mine\n");
    git_env(
        &s.root,
        &repo,
        &["add", ".claude/skills/own-skill/SKILL.md", "ag.toml"],
    );
    git_env(&s.root, &repo, &["commit", "-qm", "base"]);
    assert_ok(&s.az("alpha", &repo, &["skills", "link"]));
    for base in [".claude/skills", ".agents/skills"] {
        for skill in ["deploy-check", "seed-data"] {
            assert_eq!(
                std::fs::read_link(repo.join(base).join(skill)).unwrap(),
                copy.join(skill)
            );
        }
    }
    assert_eq!(git_env(&s.root, &repo, &["status", "--porcelain"]), "");
    let again = s.az("alpha", &repo, &["skills", "link"]);
    assert_ok(&again);
    assert!(
        stdout(&again).contains("nothing to change"),
        "{}",
        stdout(&again)
    );
    std::fs::remove_dir_all(skills.join("seed-data")).unwrap();
    assert_ok(&s.az("alpha", &repo, &["skills", "link"]));
    assert!(std::fs::symlink_metadata(repo.join(".claude/skills/seed-data")).is_err());
    assert!(std::fs::symlink_metadata(repo.join(".agents/skills/seed-data")).is_err());
    assert!(repo.join(".claude/skills/own-skill/SKILL.md").is_file());
    assert_eq!(git_env(&s.root, &repo, &["status", "--porcelain"]), "");
    let list = stdout(&s.az("alpha", &repo, &["skills", "list"]));
    assert!(
        list.contains("deploy-check") && !list.contains("seed-data"),
        "{list}"
    );
}

#[test]
fn doctor_names_an_agent_folder_that_is_not_linked() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let claude = agent_home(&s).join(format!(".claude/projects/{}/memory", slug(&repo)));
    write(&claude.join("note.md"), "x\n");
    write(&agent_home(&s).join(".codex/memories/MEMORY.md"), "x\n");
    let out = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(out.contains("claude memory: not linked"), "{out}");
    assert!(!out.contains("codex memory"), "{out}");
    assert_ok(&s.az("alpha", &repo, &["memory", "link", "claude"]));
    assert_ok(&s.az("alpha", &repo, &["memory", "link", "codex"]));
    let out = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(out.contains("claude memory: linked"), "{out}");
    assert!(
        out.contains("codex memory: sent to the server at each session start and stop"),
        "{out}"
    );
}

#[test]
fn memory_restore_copies_a_machines_codex_notes_from_the_server_into_an_empty_folder() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let codex = agent_home(&s).join(".codex/memories");
    write(&codex.join("MEMORY.md"), "# alpha notes\n");
    write(&codex.join("topics/one.md"), "one\n");
    assert_ok(&s.az("alpha", &repo, &["memory", "link", "codex"]));

    let no_machine = s.az("alpha", &repo, &["memory", "restore", "codex"]);
    assert!(!no_machine.status.success());
    let held = s.az(
        "alpha",
        &repo,
        &["memory", "restore", "codex", "--machine", "alpha"],
    );
    assert!(
        !held.status.success(),
        "restore over existing notes must refuse"
    );
    assert!(stderr(&held).contains("already holds"), "{}", stderr(&held));

    std::fs::remove_dir_all(&codex).unwrap();
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["memory", "restore", "codex", "--machine", "alpha"],
    ));
    assert_eq!(
        std::fs::read_to_string(codex.join("MEMORY.md")).unwrap(),
        "# alpha notes\n"
    );
    assert_eq!(
        std::fs::read_to_string(codex.join("topics/one.md")).unwrap(),
        "one\n"
    );
    let none = s.az(
        "alpha",
        &repo,
        &["memory", "restore", "codex", "--machine", "beta"],
    );
    assert!(!none.status.success());
    let claude = s.az(
        "alpha",
        &repo,
        &["memory", "restore", "claude", "--machine", "alpha"],
    );
    assert!(!claude.status.success());
    assert!(
        stderr(&claude).contains("needs no restore"),
        "{}",
        stderr(&claude)
    );
}

#[test]
fn review_round_one_holes_are_closed() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let home = s.cache_home("alpha");

    let grok = agent_home(&s).join(".grok/memory-v2");
    write(&grok.join("global/MEMORY.md"), "# notes\n");
    write(&grok.join(".gitignore"), "!state.sqlite\n");
    write(&grok.join("state.sqlite"), "db");
    let out = s.az("alpha", &repo, &["memory", "link", "grok"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains(".gitignore"), "{}", stderr(&out));
    assert!(!home.join("memory/grok").exists());
    std::fs::remove_file(grok.join(".gitignore")).unwrap();

    let mut bytes = b"line\n{\"password\":\"example-secret-value\"}\n".to_vec();
    bytes.extend_from_slice(&[0xff, b'\n']);
    std::fs::write(grok.join("global/raw.md"), &bytes).unwrap();
    let out = s.az("alpha", &repo, &["memory", "link", "grok"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("global/raw.md:2"), "{}", stderr(&out));
    std::fs::remove_file(grok.join("global/raw.md")).unwrap();

    assert_ok(&s.az("alpha", &repo, &["memory", "link", "grok"]));
    assert_eq!(
        std::fs::read(grok.join("global/MEMORY.md")).unwrap(),
        b"# notes\n"
    );
    let backup = std::fs::read_dir(agent_home(&s).join(".grok"))
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("memory-v2.a3t-backup-")
        })
        .unwrap()
        .path();
    assert_eq!(
        std::fs::read(backup.join("global/MEMORY.md")).unwrap(),
        b"# notes\n"
    );
    let codex = agent_home(&s).join(".codex/memories");
    write(&codex.join("MEMORY.md"), "m\n");
    assert_ok(&s.az("alpha", &repo, &["memory", "link", "codex"]));

    std::fs::remove_dir_all(&codex).unwrap();
    std::os::unix::fs::symlink(s.root.join("shared"), &codex).unwrap();
    std::fs::create_dir_all(s.root.join("shared")).unwrap();
    let out = s.az(
        "alpha",
        &repo,
        &["memory", "restore", "codex", "--machine", "alpha"],
    );
    assert!(!out.status.success());
    assert_eq!(std::fs::read_dir(s.root.join("shared")).unwrap().count(), 0);
}

#[test]
fn adopt_link_reads_a_relative_link_from_its_own_folder() {
    let s = Sandbox::new();
    let _server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let link = agent_home(&s).join(format!(".claude/projects/{}/memory", slug(&repo)));
    let old = link.with_file_name("old-memory");
    write(&old.join("kept.md"), "kept\n");
    std::os::unix::fs::symlink("old-memory", &link).unwrap();
    assert_ok(&s.az(
        "alpha",
        &repo,
        &["memory", "link", "claude", "--adopt-link"],
    ));
    let target = s.cache_home("alpha").join("projects/myapp/memory/claude");
    assert_eq!(
        std::fs::read_to_string(target.join("kept.md")).unwrap(),
        "kept\n"
    );
}

#[test]
fn skills_link_stays_inside_the_checkout_and_respects_real_folders() {
    let s = Sandbox::new();
    let server = serve(&s);
    let repo = myapp(&s, "alpha", "work");
    let skills = server.data.join("projects/myapp/skills");
    write(&skills.join("deploy/SKILL.md"), "---\nname: deploy\n---\n");
    write(&repo.join(".claude/skills/deploy/SKILL.md"), "mine\n");
    let outside = s.root.join("global-skills");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(repo.join(".agents")).unwrap();
    std::os::unix::fs::symlink(&outside, repo.join(".agents/skills")).unwrap();
    let out = s.az("alpha", &repo, &["skills", "link"]);
    assert_eq!(
        std::fs::read_to_string(repo.join(".claude/skills/deploy/SKILL.md")).unwrap(),
        "mine\n"
    );
    assert!(
        !outside.join("deploy").exists(),
        "a link landed outside the checkout"
    );
    assert!(stdout(&out).contains(".agents/skills") || stderr(&out).contains(".agents/skills"));

    let top = s.repo("mono", "[project]\nname = \"other\"\n");
    let nested = top.join("apps/web");
    write(&nested.join("ag.toml"), "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az("alpha", &nested, &["skills", "link"]));
    let status = git_env(
        &s.root,
        &top,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(!status.contains("skills/deploy"), "{status}");
}
