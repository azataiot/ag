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

// The names of the files in a folder, sorted; none when it is not there.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();
    names
}

// Where a machine keeps Claude's texts that wait to be settled.
fn waiting_dir(sb: &Sandbox, machine: &str) -> PathBuf {
    sb.cache_home(machine)
        .join("projects/app/memory/.claude.conflicts")
}

// The texts there that wait, without the files that just left the cache.
fn waiting(dir: &Path) -> Vec<String> {
    let mut names = names(dir);
    names.retain(|n| !n.contains(".moved-"));
    names
}

// Both machines link Claude's memory and hold the same plan.md.
fn share_plan(sb: &Sandbox, dev: &Path, lab: &Path, text: &str) {
    write(&claude_dir(sb, dev).join("plan.md"), text);
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    ok(&sb.az("lab", lab, &["memory", "link", "claude"]));
    assert_eq!(read(&claude_dir(sb, lab).join("plan.md")), text);
}

const PLAN: &str = "Ship Friday.\n\nUse sqlite.\n\nAsk Ana.\n";

#[test]
fn a_memory_file_changed_in_two_places_is_merged() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");
    share_plan(&sb, dev, lab, PLAN);

    let on_lab = PLAN.replace("Friday", "Monday");
    write(&claude_dir(&sb, lab).join("plan.md"), &on_lab);
    hook(&sb, "lab", lab, "stop");
    let on_dev = PLAN.replace("Ana", "Ben");
    write(&claude_dir(&sb, dev).join("plan.md"), &on_dev);
    let said = hook(&sb, "dev", dev, "stop");
    assert!(
        said.contains("ag: claude memory file plan.md changed on the server too; merged both"),
        "{said}"
    );

    let merged = on_lab.replace("Ana", "Ben");
    assert_eq!(read(&claude_dir(&sb, dev).join("plan.md")), merged);
    assert_eq!(read(&stored.join("plan.md")), merged);
    assert_eq!(names(&claude_dir(&sb, dev)), ["plan.md"]);
    assert_eq!(names(&stored), ["plan.md"]);
    assert_eq!(waiting(&waiting_dir(&sb, "dev")), [""; 0]);
    hook(&sb, "lab", lab, "session-start");
    assert_eq!(read(&claude_dir(&sb, lab).join("plan.md")), merged);
}

#[test]
fn a_machine_from_before_the_merge_learns_the_servers_texts() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    share_plan(&sb, dev, lab, PLAN);
    let memory = sb.cache_home("dev").join("projects/app/memory");
    let _ = std::fs::remove_dir_all(memory.join(".claude.seen"));
    hook(&sb, "dev", dev, "session-start");

    write(
        &claude_dir(&sb, lab).join("plan.md"),
        &PLAN.replace("Friday", "Monday"),
    );
    hook(&sb, "lab", lab, "stop");
    write(
        &claude_dir(&sb, dev).join("plan.md"),
        &PLAN.replace("Ana", "Ben"),
    );
    hook(&sb, "dev", dev, "session-start");
    assert_eq!(
        read(&server.data.join("projects/app/memory/claude/plan.md")),
        PLAN.replace("Friday", "Monday").replace("Ana", "Ben")
    );
}

#[test]
fn a_memory_file_changed_in_one_place_twice_waits_on_this_machine() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");
    share_plan(&sb, dev, lab, "Ship Friday.\n");

    write(&claude_dir(&sb, lab).join("plan.md"), "Ship Monday.\n");
    hook(&sb, "lab", lab, "stop");
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Tuesday.\n");
    let said = hook(&sb, "dev", dev, "stop");

    // The server's text is in place; dev's waits outside the folder that
    // the agent sees, and never goes to the server.
    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship Monday.\n"
    );
    assert_eq!(names(&claude_dir(&sb, dev)), ["plan.md"]);
    let dir = waiting_dir(&sb, "dev");
    let kept = waiting(&dir);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(kept[0].starts_with("plan."), "{kept:?}");
    assert_eq!(read(&dir.join(&kept[0])), "Ship Tuesday.\n");
    assert!(said.contains(&kept[0]), "{said}");
    assert!(said.contains(&dir.display().to_string()), "{said}");

    // Each session start names it until it is settled, once per start.
    for _ in 0..2 {
        let said = hook(&sb, "dev", dev, "session-start");
        assert_eq!(said.matches(&kept[0]).count(), 1, "{said}");
        assert_eq!(names(&stored), ["plan.md"]);
        assert_eq!(read(&stored.join("plan.md")), "Ship Monday.\n");
    }
    std::fs::remove_file(dir.join(&kept[0])).unwrap();
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(!said.contains("claude memory"), "{said}");
}

#[test]
fn a_machine_that_joins_with_other_texts_makes_no_new_memory_files() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));

    write(&claude_dir(&sb, lab).join("plan.md"), "Ship in May.\n");
    let said = ok(&sb.az("lab", lab, &["memory", "link", "claude"]));
    let kept = waiting(&waiting_dir(&sb, "lab"));
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!(said.contains(&kept[0]), "{said}");
    assert_eq!(
        read(&waiting_dir(&sb, "lab").join(&kept[0])),
        "Ship in May.\n"
    );
    assert_eq!(names(&stored), ["plan.md"]);
    assert_eq!(names(&claude_dir(&sb, lab)), ["plan.md"]);
    assert_eq!(read(&stored.join("plan.md")), "Ship Friday.\n");
}

#[test]
fn a_change_the_server_did_not_take_stays_in_place() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let plan = claude_dir(&sb, dev).join("plan.md");
    write(&plan, "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));

    let held = "Ship Friday.\ntoken = abcdefgh12345678\n";
    write(&plan, held);
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(said.contains("credential-shaped text on line 2"), "{said}");
    assert_eq!(read(&plan), held);
    assert_eq!(names(&claude_dir(&sb, dev)), ["plan.md"]);
    assert_eq!(waiting(&waiting_dir(&sb, "dev")), [""; 0]);
    assert_eq!(
        read(&server.data.join("projects/app/memory/claude/plan.md")),
        "Ship Friday.\n"
    );
}

// Reads one HTTP request: its head and its body.
fn request(from: &mut std::net::TcpStream) -> Option<(String, Vec<u8>)> {
    use std::io::Read;
    let mut bytes = Vec::new();
    let mut chunk = [0; 4096];
    let end = loop {
        if let Some(at) = bytes.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        match from.read(&mut chunk) {
            Ok(n) if n > 0 => bytes.extend_from_slice(&chunk[..n]),
            _ => return None,
        }
    };
    let head = String::from_utf8_lossy(&bytes[..end]).to_string();
    let length = head
        .lines()
        .filter_map(|l| l.split_once(':'))
        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, n)| n.trim().parse().ok())
        .unwrap_or(0);
    let mut body = bytes.split_off(end);
    while body.len() < length {
        match from.read(&mut chunk) {
            Ok(n) if n > 0 => body.extend_from_slice(&chunk[..n]),
            _ => return None,
        }
    }
    Some((head, body))
}

// Stands between dev and the server. `on` sees each request's first line
// before the server does, and may answer in its place.
fn between(
    sb: &Sandbox,
    server: &TestServer,
    on: impl Fn(&str) -> Option<&'static str> + Send + 'static,
) {
    use std::io::{Read, Write};
    let upstream = server.base.strip_prefix("http://").unwrap().to_string();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let mut client = client.unwrap();
            let Some((head, body)) = request(&mut client) else {
                continue;
            };
            let (first, rest) = head.split_once("\r\n").unwrap();
            if let Some(answer) = on(first) {
                let _ = client.write_all(answer.as_bytes());
                continue;
            }
            // The server answers only to its own address.
            let rest: String = rest
                .split_inclusive("\r\n")
                .filter(|l| !l.to_ascii_lowercase().starts_with("host:"))
                .collect();
            let head = format!("{first}\r\nHost: {upstream}\r\nConnection: close\r\n{rest}");
            let mut to = std::net::TcpStream::connect(&upstream).unwrap();
            to.write_all(head.as_bytes()).unwrap();
            to.write_all(&body).unwrap();
            let mut answer = Vec::new();
            to.read_to_end(&mut answer).unwrap();
            let _ = client.write_all(&answer);
        }
    });
    ok(&sb.az(
        "dev",
        &sb.root,
        &["remote", "set", &base, "--machine", "dev"],
    ));
    ok(&sb.az_input(
        "dev",
        &sb.root,
        &["remote", "login"],
        &format!("{}\n", server.token),
    ));
}

// While dev's hook waits for the server's text of plan.md, another session on
// dev saves `text` there, once.
fn save_during_the_answer(sb: &Sandbox, server: &TestServer, dev: &Path, text: &str) {
    let (plan, text) = (claude_dir(sb, dev).join("plan.md"), text.to_string());
    let saved = std::sync::atomic::AtomicBool::new(false);
    between(sb, server, move |first| {
        if first.starts_with("GET ")
            && first.contains("/memory/claude/plan.md")
            && !saved.swap(true, std::sync::atomic::Ordering::SeqCst)
        {
            write(&plan, &text);
        }
        None
    });
}

#[test]
fn a_change_saved_during_a_merge_is_merged_too() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    share_plan(&sb, dev, lab, PLAN);
    let on_lab = PLAN.replace("Friday", "Monday");
    write(&claude_dir(&sb, lab).join("plan.md"), &on_lab);
    hook(&sb, "lab", lab, "stop");

    let first = PLAN.replace("Ana", "Ben");
    let second = first.replace("sqlite", "postgres");
    write(&claude_dir(&sb, dev).join("plan.md"), &first);
    save_during_the_answer(&sb, &server, dev, &second);
    hook(&sb, "dev", dev, "session-start");

    let all = second.replace("Friday", "Monday");
    assert_eq!(read(&claude_dir(&sb, dev).join("plan.md")), all);
    let stored = server.data.join("projects/app/memory/claude");
    assert_eq!(read(&stored.join("plan.md")), all);
    assert_eq!(names(&stored), ["plan.md"]);
}

#[test]
fn a_change_saved_while_the_servers_text_comes_waits_with_the_rest() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    share_plan(&sb, dev, lab, "Ship Friday.\n");
    write(&claude_dir(&sb, lab).join("plan.md"), "Ship Monday.\n");
    hook(&sb, "lab", lab, "stop");

    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Tuesday.\n");
    let second = "Ship Tuesday.\nTell Ana.\n";
    save_during_the_answer(&sb, &server, dev, second);
    hook(&sb, "dev", dev, "session-start");

    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship Monday.\n"
    );
    let dir = waiting_dir(&sb, "dev");
    let kept: Vec<String> = waiting(&dir).iter().map(|n| read(&dir.join(n))).collect();
    assert_eq!(kept, [second]);
}

#[test]
fn a_change_the_server_refuses_stays_in_place() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let plan = claude_dir(&sb, dev).join("plan.md");
    write(&plan, "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));

    write(&plan, "Ship Monday.\n");
    between(&sb, &server, |first| {
        (first.starts_with("PUT ") && first.contains("/memory/claude/plan.md")).then_some(
            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: 14\r\nConnection: close\r\n\r\n{\"error\":\"no\"}",
        )
    });
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(said.contains("the server refused it"), "{said}");
    assert_eq!(read(&plan), "Ship Monday.\n");
    assert_eq!(names(&claude_dir(&sb, dev)), ["plan.md"]);
    assert_eq!(waiting(&waiting_dir(&sb, "dev")), [""; 0]);
    assert_eq!(
        read(&server.data.join("projects/app/memory/claude/plan.md")),
        "Ship Friday.\n"
    );
}

#[test]
fn conflict_copies_from_before_the_merge_are_not_sent() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let stored = server.data.join("projects/app/memory/claude");
    // As many copies as the server keeps files, all before the real one.
    let folder = claude_dir(&sb, dev);
    for i in 0..500 {
        write(
            &folder.join(format!("plan.conflict-dev-20261221T120000{i:03}Z.md")),
            "Ship Tuesday.\n",
        );
    }
    write(&folder.join("ship.md"), "Ship Friday.\n");
    write(&folder.join("plan.conflict-notes.md"), "A plain name.\n");
    let real = ["plan.conflict-notes.md", "ship.md"];

    let said = ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    assert_eq!(names(&stored), real);
    assert!(said.contains("500 old conflict copies"), "{said}");
    let said = hook(&sb, "dev", dev, "session-start");
    assert_eq!(names(&stored), real);
    assert!(said.contains("500 old conflict copies"), "{said}");
    assert!(!said.contains("keeps at most"), "{said}");
    assert_eq!(names(&folder).len(), 502);
}

#[test]
fn codex_restores_both_large_files_byte_for_byte() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let codex = sb.root.join("home/.codex/memories");
    let stored = server.data.join("memory/codex/dev");
    let files = [
        ("MEMORY.md", "index: \n".repeat(256 * 1024)),
        ("raw_memories.md", "\u{1}".repeat(2 * 1024 * 1024)),
    ];
    for (name, text) in &files {
        write(&codex.join(name), text);
    }
    write(
        &codex.join("memory_summary.md"),
        &"s".repeat(256 * 1024 + 1),
    );
    let said = ok(&sb.az("dev", &repos[0], &["memory", "link", "codex"]));
    assert!(said.contains("2 file(s) written"), "{said}");
    assert!(!stored.join("memory_summary.md").exists());
    let raw = sb.az(
        "dev",
        &repos[0],
        &["memory", "read", "--user", "codex/dev/raw_memories.md"],
    );
    assert_ok(&raw);
    assert!(raw.stdout == files[1].1.as_bytes());

    std::fs::rename(&codex, sb.root.join("original")).unwrap();
    ok(&sb.az(
        "lab",
        &repos[1],
        &["memory", "restore", "codex", "--machine", "dev"],
    ));
    for (name, text) in files {
        assert!(read(&codex.join(name)) == text, "{name}");
    }
}

#[test]
fn codex_text_from_the_server_waits_on_this_machine() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let codex = sb.root.join("home/.codex/memories");
    write(&codex.join("MEMORY.md"), "# Codex\n");
    ok(&sb.az("dev", dev, &["memory", "link", "codex"]));

    // The record of what the server holds is lost, and the file changes.
    let memory = sb.cache_home("dev").join("memory/codex");
    std::fs::remove_file(memory.join(".dev.revisions.json")).unwrap();
    write(&codex.join("MEMORY.md"), "# Codex, again\n");
    hook(&sb, "dev", dev, "session-start");

    let stored = server.data.join("memory/codex/dev");
    assert_eq!(names(&stored), ["MEMORY.md"]);
    assert_eq!(read(&stored.join("MEMORY.md")), "# Codex, again\n");
    assert_eq!(names(&codex), ["MEMORY.md"]);
    let waiting = memory.join(".dev.conflicts");
    let kept = names(&waiting);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert_eq!(read(&waiting.join(&kept[0])), "# Codex\n");
}

fn rm(sb: &Sandbox, repo: &Path, args: &[&str]) -> std::process::Output {
    sb.az("dev", repo, &[&["memory", "rm"], args].concat())
}

#[test]
fn a_memory_file_deleted_on_the_server_leaves_every_machine() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");
    write(&claude_dir(&sb, dev).join("old.md"), "Old.\n");
    write(&claude_dir(&sb, dev).join("edited.md"), "Before.\n");
    share_plan(&sb, dev, lab, "Ship Friday.\n");
    write(&claude_dir(&sb, lab).join("edited.md"), "After.\n");

    for path in ["claude/old.md", "claude/edited.md"] {
        let said = ok(&rm(&sb, dev, &[path]));
        assert!(said.contains(&format!("deleted {path} of app")), "{said}");
    }
    assert_eq!(names(&stored), ["plan.md"]);

    // The unchanged file goes, and its last text stays on the machine. The
    // file that lab changed meanwhile is lab's to keep, and goes back.
    let said = hook(&sb, "lab", lab, "session-start");
    assert!(
        said.contains("1 memory file(s) deleted on the server") && said.contains("old.md"),
        "{said}"
    );
    assert_eq!(names(&claude_dir(&sb, lab)), ["edited.md", "plan.md"]);
    let seen = sb
        .cache_home("lab")
        .join("projects/app/memory/.claude.seen/old.md");
    assert_eq!(read(&seen), "Old.\n");
    assert_eq!(read(&stored.join("edited.md")), "After.\n");
    let said = hook(&sb, "lab", lab, "session-start");
    assert!(!said.contains("claude memory"), "{said}");

    // dev, which deleted them, drops its own copy and fetches lab's.
    hook(&sb, "dev", dev, "session-start");
    assert_eq!(names(&claude_dir(&sb, dev)), ["edited.md", "plan.md"]);
    assert_eq!(read(&claude_dir(&sb, dev).join("edited.md")), "After.\n");

    // The history keeps the delete and the text.
    let git = |args: &[&str]| {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(&server.data)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).to_string()
    };
    let path = "projects/app/memory/claude/old.md";
    let log = git(&["log", "--format=%an|%s"]);
    assert!(log.contains(&format!("Ana|memory.delete {path}")), "{log}");
    let commit = git(&["log", "--format=%H", "--diff-filter=D", "--", path]);
    assert_eq!(
        git(&["show", &format!("{}^:{path}", commit.trim())]),
        "Old.\n"
    );
}

#[test]
fn an_old_conflict_copy_the_server_holds_can_be_deleted() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude");
    let copy = "plan.conflict-dev-20261221T120000000Z.md";
    write(&stored.join(copy), "Ship Tuesday.\n");
    share_plan(&sb, dev, lab, "Ship Friday.\n");
    let said = hook(&sb, "lab", lab, "session-start");
    assert_eq!(names(&claude_dir(&sb, lab)), [copy, "plan.md"]);
    assert!(!said.contains("old conflict copies"), "{said}");

    ok(&rm(&sb, dev, &[&format!("claude/{copy}")]));
    for (machine, repo) in [("dev", dev), ("lab", lab)] {
        hook(&sb, machine, repo, "session-start");
        assert_eq!(names(&claude_dir(&sb, repo)), ["plan.md"]);
    }
    assert_eq!(names(&stored), ["plan.md"]);
}

#[test]
fn a_memory_file_is_deleted_only_at_the_revision_that_was_read() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev", "lab"]);
    let (dev, lab) = (&repos[0], &repos[1]);
    let stored = server.data.join("projects/app/memory/claude/plan.md");
    share_plan(&sb, dev, lab, "Ship Friday.\n");
    let read_then = sha256_hex(b"Ship Friday.\n");
    write(&claude_dir(&sb, lab).join("plan.md"), "Ship Monday.\n");
    hook(&sb, "lab", lab, "stop");

    let out = rm(&sb, dev, &["claude/plan.md", "--base", &read_then]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("changed since"), "{}", stderr(&out));
    assert_eq!(read(&stored), "Ship Monday.\n");
    let out = rm(&sb, dev, &["claude/none.md"]);
    assert!(!out.status.success());

    let now = sha256_hex(b"Ship Monday.\n");
    ok(&rm(&sb, dev, &["claude/plan.md", "--base", &now]));
    assert!(!stored.exists());
}

#[test]
fn a_memory_file_the_server_only_leaves_out_stays() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let stored = server.data.join("projects/app/memory/claude");
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    for i in 0..500 {
        write(&stored.join(format!("a{i:03}.md")), "A.\n");
    }
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(
        said.contains("left out the memory file claude/plan.md"),
        "{said}"
    );
    assert!(!said.contains("deleted on the server"), "{said}");
    assert_eq!(
        read(&claude_dir(&sb, dev).join("plan.md")),
        "Ship Friday.\n"
    );
}

#[test]
fn a_memory_file_the_history_does_not_hold_is_not_deleted() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let folder = claude_dir(&sb, dev);
    let stored = server.data.join("projects/app/memory/claude");
    let refused = |path: &str| {
        let out = rm(&sb, dev, &[path]);
        assert!(!out.status.success(), "{path}");
        assert!(stderr(&out).contains("history"), "{}", stderr(&out));
    };
    write(&folder.join("plan.md"), "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));

    // Git ignores the file, so no commit ever took it. The server's own
    // rules take in every memory file, so only a nearer rule can hide one.
    write(&stored.join(".gitignore"), "hidden.md\n");
    write(&folder.join("hidden.md"), "Hidden.\n");
    hook(&sb, "dev", dev, "session-start");
    refused("claude/hidden.md");
    assert_eq!(read(&stored.join("hidden.md")), "Hidden.\n");

    // The commit of the last write failed.
    let lock = server.data.join(".git/index.lock");
    write(&lock, "");
    write(&folder.join("plan.md"), "Ship Monday.\n");
    hook(&sb, "dev", dev, "session-start");
    std::fs::remove_file(&lock).unwrap();
    refused("claude/plan.md");
    assert_eq!(read(&stored.join("plan.md")), "Ship Monday.\n");

    // The next write commits both, and then it can go.
    write(&folder.join("other.md"), "Other.\n");
    hook(&sb, "dev", dev, "session-start");
    ok(&rm(&sb, dev, &["claude/plan.md"]));
    assert!(!stored.join("plan.md").exists());
}

#[test]
fn a_server_that_only_names_files_takes_no_memory_away() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    let stored = server.data.join("projects/app/memory/claude");
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    write(&claude_dir(&sb, dev).join("old.md"), "Old.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    std::fs::remove_file(stored.join("old.md")).unwrap();
    write(&stored.join("plan.md"), &"A".repeat(300 * 1024));

    let said = hook(&sb, "dev", dev, "session-start");
    assert!(
        said.contains("left out the memory file claude/plan.md"),
        "{said}"
    );
    assert_eq!(names(&claude_dir(&sb, dev)), ["old.md", "plan.md"]);
    assert!(
        said.contains("sent none of this project's or machine's memory files"),
        "{said}"
    );
}

#[test]
fn an_empty_server_takes_no_memory_away() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    std::fs::remove_dir_all(server.data.join("projects/app/memory")).unwrap();
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(
        said.contains("sent none of this project's or machine's memory files"),
        "{said}"
    );
    assert_eq!(names(&claude_dir(&sb, dev)), ["plan.md"]);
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

fn link_to(target: &Path, at: &Path) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(target, at).unwrap();
}

// Gives the project app the name gamma on the server and in the checkout, as
// `ag server project rename` and the edit of ag.toml do.
fn rename_app(server: &TestServer, repo: &Path) {
    let projects = server.data.join("projects");
    std::fs::rename(projects.join("app"), projects.join("gamma")).unwrap();
    write(&repo.join("ag.toml"), &TOML.replace("app", "gamma"));
}

fn follow(sb: &Sandbox, repo: &Path) -> String {
    ok(&sb.az(
        "dev",
        repo,
        &["memory", "link", "claude", "--renamed-from", "app"],
    ))
}

const INDEX: &str = "# Index\n\n- one\n- two\n- three\n- four\n";

#[test]
fn a_project_rename_moves_the_memory_links_and_the_memory_not_sent_yet() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    write(&own.join("MEMORY.md"), INDEX);
    write(&own.join("plan.md"), "Ship Friday.\n");
    hook(&sb, "dev", dev, "session-start");
    let projects = sb.cache_home("dev").join("projects");
    let old = projects.join("app/memory/claude");
    // A checkout that is gone left its link, and another project has its own.
    let gone = claude_dir(&sb, &sb.root.join("gone"));
    link_to(&old, &gone);
    let other = claude_dir(&sb, &sb.root.join("other"));
    link_to(&projects.join("other/memory/claude"), &other);

    rename_app(&server, dev);
    let stored = server.data.join("projects/gamma/memory/claude");
    // Both sides change the index in different places, the server changes the
    // plan, and this machine writes a file that only the old folder has.
    write(
        &stored.join("MEMORY.md"),
        &INDEX.replace("- one", "- one, on the server"),
    );
    write(&stored.join("plan.md"), "Ship the 18th.\n");
    write(&old.join("MEMORY.md"), &format!("{INDEX}- late\n"));
    write(&old.join("late.md"), "Written after the rename.\n");

    // A session start only names the command: a deleted project looks the same.
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(said.contains("--renamed-from app"), "{said}");
    assert_eq!(std::fs::read_link(&own).unwrap(), old);
    assert!(!stored.join("late.md").exists());

    let said = follow(&sb, dev);
    let new = projects.join("gamma/memory/claude");
    assert_eq!(std::fs::read_link(&own).unwrap(), new, "{said}");
    assert_eq!(std::fs::read_link(&gone).unwrap(), new, "{said}");
    assert_eq!(
        std::fs::read_link(&other).unwrap(),
        projects.join("other/memory/claude")
    );
    assert!(said.contains("2 memory file(s)"), "{said}");
    assert!(said.contains("2 link(s) moved"), "{said}");
    let merged = format!("{}- late\n", INDEX.replace("- one", "- one, on the server"));
    for dir in [&stored, &new] {
        assert_eq!(read(&dir.join("MEMORY.md")), merged);
        assert_eq!(read(&dir.join("late.md")), "Written after the rename.\n");
        assert_eq!(read(&dir.join("plan.md")), "Ship the 18th.\n");
    }
    // The old folder keeps its files.
    assert_eq!(read(&old.join("late.md")), "Written after the rename.\n");
    assert_eq!(read(&old.join("plan.md")), "Ship Friday.\n");
    let said = hook(&sb, "dev", dev, "session-start");
    assert!(!said.contains("memory"), "{said}");

    // A session that had a file open writes to the old folder later. Doctor
    // counts it, and a second run takes it, though no link leads there.
    write(&old.join("late.md"), "Written later still.\n");
    let said = ok(&sb.az("dev", dev, &["doctor"]));
    assert!(said.contains("1 memory file(s) never sent"), "{said}");
    let said = follow(&sb, dev);
    assert!(said.contains("1 memory file(s) of app"), "{said}");
    assert_eq!(read(&stored.join("late.md")), "Written later still.\n");
    assert_eq!(read(&stored.join("MEMORY.md")), merged);
}

#[test]
fn memory_changed_in_one_place_on_both_sides_of_a_rename_waits() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    write(&claude_dir(&sb, dev).join("plan.md"), "Ship Friday.\n");
    hook(&sb, "dev", dev, "session-start");
    rename_app(&server, dev);
    let projects = sb.cache_home("dev").join("projects");
    let stored = server.data.join("projects/gamma/memory/claude/plan.md");
    write(&stored, "Ship Monday.\n");
    write(
        &projects.join("app/memory/claude/plan.md"),
        "Ship Sunday.\n",
    );

    let said = follow(&sb, dev);
    let new = projects.join("gamma/memory");
    assert_eq!(read(&stored), "Ship Monday.\n");
    assert_eq!(read(&new.join("claude/plan.md")), "Ship Monday.\n");
    let waits = new.join(".claude.conflicts");
    let names = waiting(&waits);
    assert_eq!(names.len(), 1, "{names:?}");
    assert_eq!(read(&waits.join(&names[0])), "Ship Sunday.\n");
    assert!(said.contains("wait in"), "{said}");
}

#[test]
fn a_deleted_project_never_gives_its_memory_to_another_one() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    let old = std::fs::read_link(&own).unwrap();
    write(&own.join("plan.md"), "Ship Friday.\n");
    std::fs::create_dir_all(server.data.join("projects/gamma")).unwrap();
    std::fs::remove_dir_all(server.data.join("projects/app")).unwrap();
    write(&dev.join("ag.toml"), &TOML.replace("app", "gamma"));
    hook(&sb, "dev", dev, "session-start");
    hook(&sb, "dev", dev, "stop");
    assert!(
        !sb.az("dev", dev, &["memory", "link", "claude"])
            .status
            .success()
    );
    assert_eq!(std::fs::read_link(&own).unwrap(), old);
    assert!(!server.data.join("projects/gamma/memory").exists());
}

#[test]
fn a_memory_link_to_a_project_the_server_still_has_stays() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    let old = std::fs::read_link(&own).unwrap();
    write(&own.join("plan.md"), "Ship Friday.\n");
    std::fs::create_dir_all(server.data.join("projects/gamma")).unwrap();
    write(&dev.join("ag.toml"), &TOML.replace("app", "gamma"));

    let refused = |why: &str| {
        let args = ["memory", "link", "claude", "--renamed-from", "app"];
        let out = sb.az("dev", dev, &args);
        assert!(!out.status.success());
        assert!(stderr(&out).contains(why), "{}", stderr(&out));
        assert_eq!(std::fs::read_link(&own).unwrap(), old);
    };
    refused("still has a project app");
    assert!(
        !server
            .data
            .join("projects/gamma/memory/claude/plan.md")
            .exists()
    );
    // Nor while the server does not have the new name.
    std::fs::remove_dir_all(server.data.join("projects/gamma")).unwrap();
    std::fs::remove_dir_all(server.data.join("projects/app")).unwrap();
    refused("no project gamma");
}

#[test]
fn a_memory_link_stays_while_the_server_cannot_say_if_the_project_was_renamed() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    let old = std::fs::read_link(&own).unwrap();
    rename_app(&server, dev);
    drop(server);
    let args = ["memory", "link", "claude", "--renamed-from", "app"];
    assert!(!sb.az("dev", dev, &args).status.success());
    assert_eq!(std::fs::read_link(&own).unwrap(), old);
}

#[test]
fn a_worktree_uses_the_memory_link_of_the_main_checkout() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    sb.git(dev, &["add", "ag.toml"]);
    sb.git(dev, &["commit", "--quiet", "-m", "start"]);
    rename_app(&server, dev);
    sb.git(dev, &["commit", "--quiet", "-am", "rename"]);
    let tree = sb.root.canonicalize().unwrap().join("tree");
    sb.git(dev, &["worktree", "add", "--quiet", tree.to_str().unwrap()]);

    let said = ok(&sb.az("dev", &tree, &["doctor"]));
    assert!(said.contains("claude memory: links to"), "{said}");
    // An older ag linked the worktree's own path, which Claude never reads.
    let old = sb.cache_home("dev").join("projects/app/memory/claude");
    link_to(&old, &claude_dir(&sb, &tree));
    write(&old.join("plan.md"), "Ship Friday.\n");
    follow(&sb, &tree);
    let new = sb.cache_home("dev").join("projects/gamma/memory/claude");
    assert_eq!(std::fs::read_link(claude_dir(&sb, dev)).unwrap(), new);
    assert_eq!(std::fs::read_link(claude_dir(&sb, &tree)).unwrap(), new);
    assert_eq!(read(&new.join("plan.md")), "Ship Friday.\n");
    let said = ok(&sb.az("dev", &tree, &["doctor"]));
    assert!(said.contains("claude memory: linked"), "{said}");
}

#[test]
fn doctor_names_the_cache_folder_of_a_project_the_server_does_not_have() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let old = sb.cache_home("dev").join("projects/app");
    write(&old.join("memory/claude/plan.md"), "Ship Friday.\n");
    let said = ok(&sb.az("dev", dev, &["doctor"]));
    assert!(!said.contains("does not have"), "{said}");
    rename_app(&server, dev);
    let said = ok(&sb.az("dev", dev, &["doctor"]));
    let line = said
        .lines()
        .find(|l| l.contains("does not have"))
        .unwrap_or_else(|| panic!("{said}"));
    assert!(line.contains(&old.display().to_string()), "{line}");
    assert!(old.join("memory/claude/plan.md").exists());
}

#[test]
fn a_worktree_link_alone_still_gives_its_memory_after_a_rename() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    // Only a link of the worktree path leads to the old name: the main
    // checkout has none, so a session start makes one to the new name.
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let old = std::fs::read_link(claude_dir(&sb, dev)).unwrap();
    std::fs::remove_file(claude_dir(&sb, dev)).unwrap();
    let tree = claude_dir(&sb, &sb.root.join("tree"));
    link_to(&old, &tree);
    write(&old.join("plan.md"), "Ship Friday.\n");
    rename_app(&server, dev);
    hook(&sb, "dev", dev, "session-start");
    let said = ok(&sb.az("dev", dev, &["doctor"]));
    assert!(said.contains("1 memory file(s) never sent"), "{said}");
    follow(&sb, dev);
    let stored = server.data.join("projects/gamma/memory/claude/plan.md");
    assert_eq!(read(&stored), "Ship Friday.\n");
    let new = sb.cache_home("dev").join("projects/gamma/memory/claude");
    assert_eq!(std::fs::read_link(&tree).unwrap(), new);
}

#[test]
fn a_rename_waits_for_a_file_that_is_open_in_the_old_folder() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    let old = std::fs::read_link(&own).unwrap();
    write(&old.join("plan.md"), "Ship Friday.\n");
    rename_app(&server, dev);
    let open = std::fs::File::open(old.join("plan.md")).unwrap();
    let args = ["memory", "link", "claude", "--renamed-from", "app"];
    let out = sb.az("dev", dev, &args);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("open"), "{}", stderr(&out));
    assert_eq!(std::fs::read_link(&own).unwrap(), old);
    drop(open);
    follow(&sb, dev);
}

#[test]
fn a_relative_link_to_the_old_name_moves_too() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    let old = std::fs::read_link(&own).unwrap();
    write(&old.join("plan.md"), "Ship Friday.\n");
    // The links are in home/.claude/projects/<checkout>/, the cache in home/.
    let relative = |project: &str| {
        Path::new("../../../store-dev/projects").join(format!("{project}/memory/claude"))
    };
    std::fs::remove_file(&own).unwrap();
    link_to(&relative("app"), &own);
    let peer = claude_dir(&sb, &sb.root.join("peer"));
    link_to(&relative("app"), &peer);
    std::fs::create_dir_all(sb.cache_home("dev").join("projects/other/memory/claude")).unwrap();
    let other = claude_dir(&sb, &sb.root.join("other"));
    link_to(&relative("other"), &other);
    assert_eq!(read(&own.join("plan.md")), "Ship Friday.\n");
    rename_app(&server, dev);

    for said in [
        hook(&sb, "dev", dev, "session-start"),
        ok(&sb.az("dev", dev, &["doctor"])),
    ] {
        assert!(said.contains("claude --renamed-from app"), "{said}");
        assert!(said.contains("if app is the former name"), "{said}");
    }
    follow(&sb, dev);
    let new = sb.cache_home("dev").join("projects/gamma/memory/claude");
    assert_eq!(std::fs::read_link(&own).unwrap(), new);
    assert_eq!(std::fs::read_link(&peer).unwrap(), new);
    assert_eq!(std::fs::read_link(&other).unwrap(), relative("other"));
    assert_eq!(read(&new.join("plan.md")), "Ship Friday.\n");
}

#[test]
fn a_memory_file_that_cannot_be_read_stops_the_move() {
    let sb = Sandbox::new();
    let (server, repos) = setup(&sb, &["dev"]);
    let dev = &repos[0];
    ok(&sb.az("dev", dev, &["memory", "link", "claude"]));
    let own = claude_dir(&sb, dev);
    let old = std::fs::read_link(&own).unwrap();
    // Text that is not UTF-8 cannot be read by any user, root included.
    std::fs::write(old.join("plan.md"), b"Ship \xff.\n").unwrap();
    rename_app(&server, dev);
    let args = ["memory", "link", "claude", "--renamed-from", "app"];
    let out = sb.az("dev", dev, &args);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("plan.md"), "{}", stderr(&out));
    assert_eq!(std::fs::read_link(&own).unwrap(), old);
    let said = ok(&sb.az("dev", dev, &["doctor"]));
    assert!(said.contains("cannot be read"), "{said}");

    write(&old.join("plan.md"), "Ship Friday.\n");
    follow(&sb, dev);
    let stored = server.data.join("projects/gamma/memory/claude/plan.md");
    assert_eq!(read(&stored), "Ship Friday.\n");
}
