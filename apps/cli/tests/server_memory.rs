// Agent memory on machines that use an ag server and have no store: `ag
// init` and the session hooks need no store, the agent's folder
// links to a cache of the server's memory files, and the hooks write the memory files
// back and fetch what other machines wrote.

mod common;

use common::*;
use std::path::{Path, PathBuf};

const TOML: &str = "[project]\nname = \"app\"\nstore = \"a3t\"\n";

fn ok(out: &std::process::Output) -> String {
    assert_ok(out);
    stdout(out)
}

// A server with the project app, and each machine logged in as Ana with
// its own checkout of app.
fn setup(sb: &Sandbox, machines: &[&str]) -> (TestServer, Vec<PathBuf>) {
    let server = sb.server();
    std::fs::create_dir_all(server.data.join("projects/app")).unwrap();
    let repos = machines
        .iter()
        .map(|machine| {
            sb.connect(&server, machine);
            let repo = sb.repo(&format!("app-{machine}"), TOML);
            repo.canonicalize().unwrap()
        })
        .collect();
    (server, repos)
}

// Claude's own memory folder for a checkout.
fn claude_dir(sb: &Sandbox, repo: &Path) -> PathBuf {
    let slug = repo.display().to_string().replace(['/', '.'], "-");
    sb.root
        .join("home/.claude/projects")
        .join(slug)
        .join("memory")
}

fn hook(sb: &Sandbox, machine: &str, repo: &Path, event: &str) -> String {
    ok(&sb.az(machine, repo, &["hook", event]))
}

// The stop hook writes back at most once in five minutes; a test that
// stops twice takes the stamp away between.
fn unstamp(sb: &Sandbox, machine: &str) {
    let _ = std::fs::remove_file(
        sb.cache_home(machine)
            .join("projects/app/local/memory-written"),
    );
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn no_store(sb: &Sandbox, machine: &str) {
    let home = sb.cache_home(machine);
    assert!(!home.join(".git").exists(), "{machine} has a store clone");
    assert!(!home.join("config.toml").exists(), "{machine} was set up");
}

#[test]
fn init_with_a_server_makes_the_link_without_a_store() {
    let sb = Sandbox::new();
    let (_server, repos) = setup(&sb, &["dev"]);
    let said = ok(&sb.az("dev", &repos[0], &["init"]));
    let cache = sb.cache_home("dev").join("projects/app");
    assert!(
        said.contains(&format!("./.ag -> {}", cache.display())),
        "{said}"
    );
    assert_eq!(std::fs::read_link(repos[0].join(".ag")).unwrap(), cache);
    assert!(cache.join("docs").is_dir() && cache.join("local").is_dir());
    no_store(&sb, "dev");

    // The session-start hook makes the same link on a fresh checkout.
    let other = sb.repo("app-other", TOML).canonicalize().unwrap();
    let said = hook(&sb, "dev", &other, "session-start");
    assert!(!said.contains("failed"), "{said}");
    assert_eq!(std::fs::read_link(other.join(".ag")).unwrap(), cache);
    no_store(&sb, "dev");
}

#[test]
fn memory_files_go_from_one_machine_to_another_through_the_server() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");

    // dev keeps Claude's memory on the server, with nothing in it yet.
    let said = ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    assert!(said.contains("0 file(s) written"), "{said}");
    let cache = sb.cache_home("dev").join("projects/app/memory/claude");
    assert_eq!(std::fs::read_link(claude_dir(&sb, dev)).unwrap(), cache);

    // lab's Claude already wrote a memory file: the link takes it in and sends it.
    write(&claude_dir(&sb, lab).join("plan.md"), "Ship Friday.\n");
    let said = ok(&sb.az("lab", lab, &["memory", "link", "claude"]));
    assert!(said.contains("1 file(s) written"), "{said}");
    assert_eq!(read(&stored.join("plan.md")), "Ship Friday.\n");
    assert!(
        std::fs::symlink_metadata(claude_dir(&sb, lab))
            .unwrap()
            .file_type()
            .is_symlink()
    );

    // dev's next session fetches it.
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(!said.contains("cannot"), "{said}");
    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship Friday.\n"
    );

    // A changed memory file and a new one go back at the stop.
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship the 18th.\n");
    write(&claude_dir(&sb, dev).join("topics/db.md"), "Use sqlite.\n");
    let said = hook(&sb, "dev", dev, "stop");
    assert!(!said.contains("cannot"), "{said}");
    assert_eq!(read(&stored.join("plan.md")), "Ship the 18th.\n");
    assert_eq!(read(&stored.join("topics/db.md")), "Use sqlite.\n");

    // A second stop within five minutes waits; the next session start
    // sends what waited.
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship the 19th.\n");
    hook(&sb, "dev", dev, "stop");
    assert_eq!(read(&stored.join("plan.md")), "Ship the 18th.\n");
    hook(&sb, "dev", dev, "session-start");
    assert_eq!(read(&stored.join("plan.md")), "Ship the 19th.\n");

    // Another machine reads them from the server, and its next session
    // has them in its folder.
    assert_eq!(
        ok(&sb.az("lab", lab, &["memory", "read", "claude/topics/db.md"])),
        "Use sqlite."
    );
    hook(&sb, "lab", lab, "session-start");
    assert_eq!(
        read(&claude_dir(&sb, lab).join("plan.md")),
        "Ship the 19th.\n"
    );
    assert_eq!(
        read(&claude_dir(&sb, lab).join("topics/db.md")),
        "Use sqlite.\n"
    );
    // The revisions sit beside the folder the agent sees.
    assert!(!claude_dir(&sb, lab).join(".claude.revisions.json").exists());
    no_store(&sb, "dev");
    no_store(&sb, "lab");
}

#[test]
fn a_memory_file_changed_on_two_machines_keeps_both() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    ok(&sb.az("lab", lab, &["memory", "link", "claude"]));
    assert_eq!(
        read(&claude_dir(&sb, lab).join("plan.md")),
        "Ship Friday.\n"
    );

    write(&claude_dir(&sb, lab).join("plan.md"), "Ship Monday.\n");
    hook(&sb, "lab", lab, "stop");
    assert_eq!(read(&stored.join("plan.md")), "Ship Monday.\n");

    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Tuesday.\n");
    let said = hook(&sb, "dev", dev, "stop");
    assert!(
        said.contains("ag: claude memory file plan.md changed on the server too"),
        "{said}"
    );
    // dev now holds the server's text, and its own beside it, which went
    // to the server as a memory file of its own.
    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship Monday.\n"
    );
    let kept: Vec<String> = std::fs::read_dir(claude_dir(&sb, dev))
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .filter(|n| n.starts_with("plan.conflict-dev-"))
        .collect();
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(
        read(&claude_dir(&sb, dev).join(&kept[0])),
        "Ship Tuesday.\n"
    );
    assert!(said.contains(&kept[0]), "{said}");
    assert_eq!(read(&stored.join(&kept[0])), "Ship Tuesday.\n");
    assert_eq!(read(&stored.join("plan.md")), "Ship Monday.\n");

    // The same happens when a session start finds both sides changed.
    unstamp(&sb, "lab");
    write(&claude_dir(&sb, lab).join("plan.md"), "Ship in May.\n");
    hook(&sb, "lab", lab, "stop");
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship in June.\n");
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(said.contains("changed on the server too"), "{said}");
    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship in May.\n"
    );
    let texts: Vec<String> = std::fs::read_dir(&stored)
        .unwrap()
        .flatten()
        .map(|e| read(&e.path()))
        .collect();
    assert!(texts.contains(&"Ship in June.\n".to_string()), "{texts:?}");
}

#[test]
fn a_memory_file_with_a_credential_is_not_sent() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let stored = server.data.join("projects/app/memory/claude");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    write(
        &claude_dir(&sb, dev).join("keys.md"),
        "Deploy with\ntoken = abcdefgh12345678\n",
    );
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    let said = hook(&sb, "dev", dev, "stop");
    assert!(
        said.contains("ag: claude memory file keys.md holds credential-shaped text on line 2"),
        "{said}"
    );
    assert!(!said.contains("abcdefgh"), "{said}");
    assert!(!stored.join("keys.md").exists());
    assert_eq!(read(&stored.join("plan.md")), "Ship Friday.\n");
    // Only markdown goes, and the memory file stays on this machine.
    write(&claude_dir(&sb, dev).join("state.db"), "db");
    unstamp(&sb, "dev");
    hook(&sb, "dev", dev, "stop");
    assert!(!stored.join("state.db").exists());
    assert!(claude_dir(&sb, dev).join("keys.md").is_file());
}

#[test]
fn the_hooks_say_one_line_and_exit_0_when_the_server_is_down() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    drop(server);
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    for event in ["session-start", "stop"] {
        let said = hook(&sb, "dev", dev, event);
        let lines: Vec<&str> = said
            .lines()
            .filter(|l| l.starts_with("ag: claude memory"))
            .collect();
        assert_eq!(lines.len(), 1, "{event}: {said}");
        assert!(lines[0].contains("cannot sync with"), "{event}: {said}");
    }
    // The memory file waits on this machine.
    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship Friday.\n"
    );
}

#[test]
fn codex_and_grok_keep_one_folder_per_machine_in_your_own_memory() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let home = sb.root.join("home");

    // Codex's folder is its own git repository: it is copied, not linked.
    let codex = home.join(".codex/memories");
    write(&codex.join("MEMORY.md"), "# Codex\n");
    write(&codex.join(".git/HEAD"), "ref: refs/heads/main\n");
    write(&codex.join("skills/x/SKILL.md"), "# skill\n");
    let said = ok(&sb.az("dev", dev, &["memory", "link", "codex"]));
    assert!(said.contains("1 file(s) written"), "{said}");
    assert!(codex.is_dir() && !codex.is_symlink());
    let stored = server.data.join("memory/codex/dev");
    assert_eq!(read(&stored.join("MEMORY.md")), "# Codex\n");
    assert!(!stored.join("skills").exists());

    write(&codex.join("MEMORY.md"), "# Codex\n\nMore.\n");
    hook(&sb, "dev", dev, "stop");
    assert_eq!(read(&stored.join("MEMORY.md")), "# Codex\n\nMore.\n");

    // Grok's folder links to the cache, as Claude's does.
    let grok = home.join(".grok/memory-v2");
    write(&grok.join("global/MEMORY.md"), "# Grok\n");
    ok(&sb.az("dev", dev, &["memory", "link", "grok"]));
    assert_eq!(
        std::fs::read_link(&grok).unwrap(),
        sb.cache_home("dev").join("memory/grok/dev")
    );
    assert_eq!(
        read(&server.data.join("memory/grok/dev/global/MEMORY.md")),
        "# Grok\n"
    );
    let registered = read(&home.join("ag-dev/memory.toml"));
    assert!(
        registered.contains("\"codex\"") && registered.contains("\"grok\""),
        "{registered}"
    );
    no_store(&sb, "dev");
}
