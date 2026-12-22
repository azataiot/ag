mod common;

use common::*;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const MYAPP: &str = "[project]\nname = \"myapp\"\nstore = \"a3t\"\n";

fn skill(dir: &Path, name: &str) {
    let text = format!("---\nname: {name}\ndescription: Does {name} when asked.\n---\n");
    write(&dir.join(name).join("SKILL.md"), &text);
}

fn mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

// A server with two hub skills and two of the project myapp, and the machine
// east with a checkout of it.
struct Kit {
    s: Sandbox,
    server: TestServer,
    repo: PathBuf,
}

impl Kit {
    fn new() -> Kit {
        let s = Sandbox::new();
        let server = s.server_seeded(|data| {
            for dir in ["skills", "projects/myapp/skills"] {
                skill(&data.join(dir), &format!("{}-one", prefix(dir)));
                skill(&data.join(dir), &format!("{}-two", prefix(dir)));
            }
            write(&data.join("projects/myapp/AGENTS.md"), "Be brief.\n");
        });
        s.connect(&server, "east");
        std::fs::create_dir_all(s.root.join("home/.claude")).unwrap();
        let repo = s.repo("app", MYAPP);
        let kit = Kit { s, server, repo };
        kit.session();
        kit.assert_held(&["hub-one", "hub-two", "own-one", "own-two"], "at first");
        kit
    }

    fn session(&self) -> String {
        let out = self.s.az("east", &self.repo, &["hook", "session-start"]);
        assert_ok(&out);
        format!("{}{}", stdout(&out), stderr(&out))
    }

    // The skill as an agent reads it, through its link.
    fn held(&self, name: &str) -> bool {
        let dir = if name.starts_with("hub") {
            self.s.root.join("home/.claude/skills")
        } else {
            self.repo.join(".claude/skills")
        };
        std::fs::read_to_string(dir.join(name).join("SKILL.md")).is_ok()
    }

    fn assert_held(&self, names: &[&str], case: &str) {
        for name in names {
            assert!(self.held(name), "{case}: the agents lost {name}");
        }
    }
}

fn prefix(dir: &str) -> &'static str {
    if dir == "skills" { "hub" } else { "own" }
}

// What one session says about the scope's skills it could not fetch.
fn complaints(said: &str) -> Vec<&str> {
    said.lines().filter(|l| l.contains("cannot")).collect()
}

// Breaks one part of a scope's skills on the server, runs a session, and
// mends it.
fn broken(kit: &Kit, dir: &str, case: &str) -> String {
    let served = kit.server.data.join(dir);
    let one = served.join(format!("{}-one", prefix(dir)));
    let main = one.join("SKILL.md");
    let locked = |path: &Path, was: u32| {
        mode(path, 0o000);
        let said = kit.session();
        mode(path, was);
        said
    };
    let replaced = |path: &Path, with: &dyn Fn(&Path)| {
        let away = kit.s.root.join("away");
        std::fs::rename(path, &away).unwrap();
        with(path);
        let said = kit.session();
        std::fs::remove_file(path).unwrap();
        std::fs::rename(&away, path).unwrap();
        said
    };
    let nowhere = kit.s.root.join("unmounted");
    let dangling = |path: &Path| std::os::unix::fs::symlink(&nowhere, path).unwrap();
    match case {
        "a locked skills folder" => locked(&served, 0o755),
        "a locked skill" => locked(&one, 0o755),
        "a locked SKILL.md" => locked(&main, 0o644),
        "a SKILL.md that is not text" => {
            replaced(&main, &|p| std::fs::write(p, [0xff, 0xfe, 0x00]).unwrap())
        }
        "a SKILL.md over 1 MiB" => replaced(&main, &|p| {
            std::fs::write(p, vec![b'x'; 1024 * 1024 + 1]).unwrap()
        }),
        "a skills folder that leads nowhere" => replaced(&served, &dangling),
        "a skill that leads nowhere" => replaced(&one, &dangling),
        "a SKILL.md that leads nowhere" => replaced(&main, &dangling),
        _ => unreachable!("{case}"),
    }
}

const CASES: [&str; 8] = [
    "a locked skills folder",
    "a locked skill",
    "a locked SKILL.md",
    "a SKILL.md that is not text",
    "a SKILL.md over 1 MiB",
    "a skills folder that leads nowhere",
    "a skill that leads nowhere",
    "a SKILL.md that leads nowhere",
];

fn skills_stay(dir: &str) {
    let one = format!("{}-one", prefix(dir));
    let two = format!("{}-two", prefix(dir));
    let mut wrong = Vec::new();
    for case in CASES {
        let kit = Kit::new();
        let said = broken(&kit, dir, case);
        let lost: Vec<&str> = ["hub-one", "hub-two", "own-one", "own-two"]
            .into_iter()
            .filter(|name| !kit.held(name))
            .collect();
        if !lost.is_empty() {
            wrong.push(format!("{case}: the agents lost {lost:?}"));
        }
        let said = complaints(&said);
        if said.len() != 1 || !case.contains("skills folder") && !said[0].contains(&one) {
            wrong.push(format!("{case}: the session said {said:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));

    // One that is truly gone still leaves.
    let kit = Kit::new();
    std::fs::remove_dir_all(kit.server.data.join(dir).join(&one)).unwrap();
    let said = kit.session();
    assert!(!kit.held(&one), "{said}");
    kit.assert_held(&[&two], "after a removal");
    assert!(complaints(&said).is_empty(), "{said}");
}

#[test]
fn hub_skills_that_the_server_cannot_read_stay_on_every_machine() {
    skills_stay("skills");
}

#[test]
fn project_skills_that_the_server_cannot_read_stay_on_every_machine() {
    skills_stay("projects/myapp/skills");
}

// The server's answers alone, which every version of ag reads.
#[test]
fn the_server_refuses_a_skill_list_that_misses_one() {
    let kit = Kit::new();
    for (scope, dir) in [("/u", "skills"), ("/p/myapp", "projects/myapp/skills")] {
        let one = format!("{}-one", prefix(dir));
        let at = kit.server.data.join(dir).join(&one);
        for path in ["/skills", "/skills?index=true"] {
            let get = || kit.server.get(&format!("/api/v1{scope}{path}"));
            assert_eq!(get().0, 200, "{scope}{path}");
            mode(&at, 0o000);
            let (status, body) = get();
            mode(&at, 0o755);
            assert_eq!(status, 500, "{scope}{path}: {body}");
            assert!(body.contains(&one), "{scope}{path}: {body}");
        }
    }
}

#[test]
fn a_broken_skill_leaves_the_others_and_the_rules_in_use() {
    let kit = Kit::new();
    let served = kit.server.data.join("skills");
    write(&served.join(".DS_Store"), "x");
    write(&served.join("README.md"), "x");
    std::fs::create_dir_all(served.join("empty")).unwrap();
    assert!(complaints(&kit.session()).is_empty());

    mode(&served.join("hub-one"), 0o000);
    let az = |args: &[&str]| kit.s.az("east", &kit.repo, args);
    let shown = az(&["skills", "show", "hub-two", "--global"]);
    let made = az(&[
        "skills",
        "new",
        "hub-three",
        "--global",
        "-d",
        "Does it when asked.",
    ]);
    let removed = az(&["skills", "rm", "hub-two", "--global"]);
    let replaced = az(&[
        "skills",
        "new",
        "hub-one",
        "--global",
        "-d",
        "Does it when asked.",
    ]);
    let (_, page) = kit.server.get("/skills");
    write(
        &kit.server.data.join("projects/myapp/AGENTS.md"),
        "Be terse.\n",
    );
    skill(&kit.server.data.join("projects/myapp/skills"), "own-three");
    let said = kit.session();
    mode(&served.join("hub-one"), 0o755);

    assert_ok(&shown);
    assert_ok(&made);
    assert_ok(&removed);
    assert!(!replaced.status.success(), "{}", stdout(&replaced));
    assert!(served.join("hub-one/SKILL.md").is_file());
    assert!(page.contains("hub-three"), "{page}");
    assert!(page.contains("skills/hub-one"), "{page}");
    assert_eq!(complaints(&said).len(), 1, "{said}");
    kit.assert_held(&["hub-one", "own-one", "own-three"], &said);
    assert_eq!(
        std::fs::read_to_string(kit.repo.join("AGENTS.md")).unwrap(),
        "Be terse.\n"
    );

    kit.session();
    kit.assert_held(&["hub-one", "hub-three"], "once mended");
    assert!(!kit.held("hub-two"));
}

// With no list of the global skills, taking one out writes the list from the
// hub's folder.
#[test]
fn the_list_of_global_skills_never_misses_one_that_cannot_be_read() {
    let kit = Kit::new();
    let one = kit.server.data.join("skills/hub-one");
    mode(&one, 0o000);
    let out = kit.s.az(
        "east",
        &kit.repo,
        &["skills", "disable", "hub-two", "--global"],
    );
    mode(&one, 0o755);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("hub-one"), "{}", stderr(&out));
    assert!(!kit.server.data.join("user/skills.toml").exists());
}

// The links follow this machine's copies, which can fail to be read too.
#[test]
fn a_copy_that_this_machine_cannot_read_keeps_its_links() {
    let mut kit = Kit::new();
    kit.server.running.child.kill().unwrap();
    let mirror = kit.s.root.join("home/ag-east/mirror");
    for dir in ["skills", "projects/myapp/skills"] {
        let at = mirror.join(dir);
        mode(&at, 0o000);
        kit.session();
        mode(&at, 0o755);
        kit.assert_held(&["hub-one", "hub-two", "own-one", "own-two"], dir);
    }
}

#[test]
fn rules_and_lists_behind_a_link_that_leads_nowhere_stay_on_every_machine() {
    let kit = Kit::new();
    let project = kit.server.data.join("projects/myapp");
    write(&project.join("skills.toml"), "install = [\"hub-one\"]\n");
    kit.session();
    let installed = kit.repo.join(".claude/skills/hub-one/SKILL.md");
    assert!(installed.is_file());
    for file in ["AGENTS.md", "skills.toml"] {
        let path = project.join(file);
        let away = kit.s.root.join("away");
        std::fs::rename(&path, &away).unwrap();
        std::os::unix::fs::symlink(kit.s.root.join("unmounted"), &path).unwrap();
        let said = kit.session();
        std::fs::remove_file(&path).unwrap();
        std::fs::rename(&away, &path).unwrap();
        assert!(kit.repo.join("AGENTS.md").is_file(), "{file}: {said}");
        assert!(installed.is_file(), "{file}: {said}");
    }
}

// A server that stopped while it replaced a skill: the skill is aside as
// `.<name>.old`, and the next one is not yet in its place.
#[test]
fn a_skill_whose_replacement_was_cut_off_is_refused_and_keeps_its_backup() {
    for (scope, dir) in [("/u", "skills"), ("/p/myapp", "projects/myapp/skills")] {
        let kit = Kit::new();
        let served = kit.server.data.join(dir);
        let one = format!("{}-one", prefix(dir));
        let old = served.join(format!(".{one}.old"));
        std::fs::rename(served.join(&one), &old).unwrap();
        skill(&served, "next");
        std::fs::rename(served.join("next"), served.join(format!(".{one}.new"))).unwrap();

        for path in ["/skills", "/skills?index=true"] {
            let (status, body) = kit.server.get(&format!("/api/v1{scope}{path}"));
            assert_eq!(status, 500, "{scope}{path}: {body}");
            assert!(body.contains(&one), "{scope}{path}: {body}");
        }
        let mut args = vec!["skills", "new", &one, "-d", "Does it when asked."];
        if scope == "/u" {
            args.push("--global");
        }
        assert!(!kit.s.az("east", &kit.repo, &args).status.success());
        assert!(old.join("SKILL.md").is_file());
        let said = kit.session();
        assert_eq!(complaints(&said).len(), 1, "{said}");
        kit.assert_held(&[&one], &said);

        std::fs::rename(&old, served.join(&one)).unwrap();
        assert!(complaints(&kit.session()).is_empty());
    }
}

#[test]
fn a_skill_md_that_is_a_folder_is_reported() {
    let kit = Kit::new();
    let main = kit.server.data.join("skills/hub-one/SKILL.md");
    std::fs::remove_file(&main).unwrap();
    std::fs::create_dir(&main).unwrap();
    let said = kit.session();
    kit.assert_held(&["hub-one"], &said);
    assert!(complaints(&said)[0].contains("hub-one"), "{said}");
}

#[test]
fn the_skills_page_says_that_a_projects_list_cannot_be_read() {
    let kit = Kit::new();
    write(
        &kit.server.data.join("projects/myapp/skills.toml"),
        "install = [",
    );
    let (status, page) = kit.server.get("/skills");
    assert_eq!(status, 200);
    assert!(page.contains("projects/myapp/skills.toml"), "{page}");
}

// The links to the project's own files, from the copies on this machine.
#[test]
fn a_project_copy_that_this_machine_cannot_read_keeps_the_links_to_its_files() {
    let mut kit = Kit::new();
    let project = kit.server.data.join("projects/myapp");
    write(&project.join("worktreeinclude"), "local.toml\n");
    kit.session();
    let links = ["AGENTS.md", ".worktreeinclude"].map(|name| kit.repo.join(name));
    assert!(links.iter().all(|link| link.is_file()));

    kit.server.running.child.kill().unwrap();
    let copies = kit.s.root.join("home/ag-east/mirror/projects/myapp");
    mode(&copies, 0o000);
    let said = kit.session();
    mode(&copies, 0o755);
    for link in links {
        assert!(link.is_file(), "{}: {said}", link.display());
        let name = link.file_name().unwrap().to_str().unwrap();
        assert!(
            said.lines()
                .any(|l| l.contains(name) && l.contains("stays")),
            "{name}: {said}"
        );
    }
}

// Sessions that start at the same time fetch into the same copies.
#[test]
fn sessions_that_start_together_never_lose_a_skill() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let kit = Kit::new();
    let served = kit.server.data.join("skills");
    let done = AtomicBool::new(false);
    let mut wrong = Vec::new();
    std::thread::scope(|scope| {
        let watch = scope.spawn(|| {
            let mut gone = 0;
            while !done.load(Ordering::Relaxed) {
                gone += usize::from(!kit.held("hub-one"));
            }
            gone
        });
        for round in 0..6 {
            for name in ["hub-one", "hub-two"] {
                let text =
                    format!("---\nname: {name}\ndescription: Does {name} in round {round}.\n---\n");
                write(&served.join(name).join("SKILL.md"), &text);
            }
            let starts: Vec<_> = (0..4).map(|_| scope.spawn(|| kit.session())).collect();
            for start in starts {
                let said = start.join().unwrap();
                if said.contains("cannot") || said.contains("failed") {
                    wrong.push(said);
                }
            }
        }
        done.store(true, Ordering::Relaxed);
        let gone = watch.join().unwrap();
        if gone > 0 {
            wrong.push(format!("the skill was gone {gone} times"));
        }
    });
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    let text = std::fs::read_to_string(kit.s.root.join("home/.claude/skills/hub-one/SKILL.md"));
    assert!(text.unwrap().contains("round 5"));
    let left: Vec<_> = std::fs::read_dir(kit.s.root.join("home/ag-east/mirror/skills"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with('.'))
        .collect();
    assert!(left.is_empty(), "{left:?}");
}

// A fetch that never ends does not hold up a session start.
#[test]
fn a_session_waits_only_so_long_for_another_fetch() {
    let kit = Kit::new();
    std::fs::remove_dir_all(kit.server.data.join("skills/hub-one")).unwrap();
    let lock = std::fs::File::open(kit.s.root.join("home/ag-east/mirror/.lock")).unwrap();
    lock.lock().unwrap();
    let began = std::time::Instant::now();
    let said = kit.session();
    assert!(began.elapsed().as_secs() < 25, "{:?}", began.elapsed());
    assert!(said.contains("another ag still fetches"), "{said}");
    kit.assert_held(&["hub-one", "hub-two", "own-one", "own-two"], &said);
    lock.unlock().unwrap();
    kit.session();
    assert!(!kit.held("hub-one"));
}

// Passes each request on to a server, and holds the reply to one path back
// until the test lets it go.
struct Gate {
    base: String,
    reached: std::sync::mpsc::Receiver<()>,
    open: std::sync::mpsc::Sender<()>,
}

fn gate(server: &str, held: &'static str) -> Gate {
    use std::io::{Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::{Arc, Mutex, mpsc};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let upstream = server.strip_prefix("http://").unwrap().to_string();
    let (tell, reached) = mpsc::channel();
    let (open, wait) = mpsc::channel();
    let once = Arc::new(Mutex::new(Some((tell, wait))));
    std::thread::spawn(move || {
        for client in listener.incoming() {
            let (mut client, upstream, once) = (client.unwrap(), upstream.clone(), once.clone());
            std::thread::spawn(move || {
                let mut request = Vec::new();
                let mut byte = [0];
                while !request.ends_with(b"\r\n\r\n") {
                    if client.read(&mut byte).unwrap_or(0) == 0 {
                        return;
                    }
                    request.push(byte[0]);
                }
                let head = String::from_utf8(request).unwrap();
                let size = head
                    .lines()
                    .find_map(|l| {
                        let (name, value) = l.split_once(':')?;
                        name.eq_ignore_ascii_case("content-length")
                            .then(|| value.trim().parse().unwrap())
                    })
                    .unwrap_or(0);
                let mut body = vec![0; size];
                client.read_exact(&mut body).unwrap();
                let mut lines: Vec<&str> = head
                    .trim_end()
                    .split("\r\n")
                    .filter(|l| !l.to_ascii_lowercase().starts_with("host:"))
                    .collect();
                let host = format!("Host: {upstream}");
                lines.extend([host.as_str(), "Connection: close", "\r\n"]);
                let head = lines.join("\r\n");
                let mut to = TcpStream::connect(&upstream).unwrap();
                to.write_all(head.as_bytes()).unwrap();
                to.write_all(&body).unwrap();
                let mut reply = Vec::new();
                to.read_to_end(&mut reply).unwrap();
                if head.lines().next().unwrap().contains(held)
                    && let Some((tell, wait)) = once.lock().unwrap().take()
                {
                    tell.send(()).unwrap();
                    wait.recv().ok();
                }
                client.write_all(&reply).ok();
            });
        }
    });
    Gate {
        base,
        reached,
        open,
    }
}

// A session reads that the project has no rules, then waits for its skills
// while someone on this machine writes the first ones.
#[test]
fn a_session_never_puts_an_old_answer_over_rules_written_meanwhile() {
    for broken in [false, true] {
        let mut kit = Kit::new();
        std::fs::remove_file(kit.server.data.join("projects/myapp/AGENTS.md")).unwrap();
        kit.session();
        let link = kit.repo.join("AGENTS.md");
        assert!(std::fs::symlink_metadata(&link).is_err());

        let gate = gate(&kit.server.base, "/p/myapp/skills?index=true");
        let direct = std::mem::replace(&mut kit.server.base, gate.base.clone());
        kit.s.connect(&kit.server, "east");
        kit.server.base = direct;
        let one = kit.server.data.join("projects/myapp/skills/own-one");
        if broken {
            mode(&one, 0o000);
        }
        let file = kit.s.root.join("rules.md");
        write(&file, "Be kind.\n");
        let args = ["rules", "put", file.to_str().unwrap(), "--base", "new"];
        let (said, put) = std::thread::scope(|scope| {
            let session = scope.spawn(|| kit.session());
            let limit = std::time::Duration::from_secs(20);
            gate.reached.recv_timeout(limit).unwrap();
            let put = scope.spawn(|| kit_put(&kit, &args));
            std::thread::sleep(std::time::Duration::from_millis(1500));
            gate.open.send(()).unwrap();
            (session.join().unwrap(), put.join().unwrap())
        });
        if broken {
            mode(&one, 0o755);
        }
        assert_eq!(
            std::fs::read_to_string(&link).ok().as_deref(),
            Some("Be kind.\n"),
            "broken: {broken}\nsession: {said}\nput: {put}"
        );
    }
}

fn kit_put(kit: &Kit, args: &[&str]) -> String {
    let out = kit.s.az("east", &kit.repo, args);
    assert_ok(&out);
    format!("{}{}", stdout(&out), stderr(&out))
}

#[test]
fn a_first_session_that_cannot_fetch_says_that_it_has_no_rules_and_no_skills() {
    let kit = Kit::new();
    let mirror = kit.s.root.join("home/ag-east/mirror");
    std::fs::remove_dir_all(&mirror).unwrap();
    std::fs::create_dir_all(&mirror).unwrap();
    let lock = std::fs::File::create(mirror.join(".lock")).unwrap();
    lock.lock().unwrap();
    let said = kit.session();
    assert!(said.contains("no rules and no skills"), "{said}");
    assert!(said.contains("myapp"), "{said}");
}
