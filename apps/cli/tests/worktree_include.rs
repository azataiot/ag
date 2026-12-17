mod common;

use common::*;
use std::path::{Path, PathBuf};

const A3T: &str = "[project]\nname = \"myapp\"\nstore = \"a3t\"\n";
const LINK: &str = ".worktreeinclude";

// A server that holds `worktreeinclude` for each project named, and the
// machine alpha that uses it.
fn server_with(s: &Sandbox, projects: &[(&str, &str)]) -> TestServer {
    let server = s.server_seeded(|data| {
        for (project, text) in projects {
            std::fs::create_dir_all(data.join(format!("projects/{project}/docs"))).unwrap();
            if !text.is_empty() {
                write(
                    &data.join(format!("projects/{project}/worktreeinclude")),
                    text,
                );
            }
        }
    });
    s.connect(&server, "alpha");
    server
}

// This machine's copy of the server's file, which the link names.
fn mirrored(s: &Sandbox, project: &str) -> PathBuf {
    s.root.join(format!(
        "home/ag-alpha/mirror/projects/{project}/worktreeinclude"
    ))
}

fn target(repo: &Path) -> Option<PathBuf> {
    std::fs::read_link(repo.join(LINK)).ok()
}

#[test]
fn init_links_the_worktree_include_file_and_a_second_init_changes_nothing() {
    let s = Sandbox::new();
    let _server = server_with(&s, &[("myapp", ".env\n")]);
    let repo = s.repo("myapp", A3T);

    let out = s.az("alpha", &repo, &["init"]);
    assert_ok(&out);
    let source = mirrored(&s, "myapp");
    assert!(
        stdout(&out).contains(&format!("./.worktreeinclude -> {}", source.display())),
        "{}",
        stdout(&out)
    );
    assert_eq!(target(&repo), Some(source.clone()));
    assert_eq!(std::fs::read_to_string(repo.join(LINK)).unwrap(), ".env\n");
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? az.toml");
    let exclude = std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap();

    let again = s.az("alpha", &repo, &["init"]);
    assert_ok(&again);
    assert_eq!(stdout(&again), stdout(&out));
    assert_eq!(target(&repo), Some(source));
    assert_eq!(
        std::fs::read_to_string(repo.join(".git/info/exclude")).unwrap(),
        exclude
    );
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? az.toml");
}

#[test]
fn session_start_links_the_worktree_include_file() {
    let s = Sandbox::new();
    let _server = server_with(&s, &[("myapp", ".env\n")]);
    let repo = s.repo("myapp", A3T);

    let out = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(!stdout(&out).contains("failed"), "{}", stdout(&out));
    assert_eq!(target(&repo), Some(mirrored(&s, "myapp")));
    assert_eq!(s.git(&repo, &["status", "--porcelain"]), "?? az.toml");

    let again = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&again);
    assert_eq!(target(&repo), Some(mirrored(&s, "myapp")));
}

#[test]
fn no_server_file_gives_no_link_and_a_file_of_the_repo_is_kept() {
    let s = Sandbox::new();
    let _server = server_with(&s, &[("myapp", ""), ("real", "server\n")]);
    let repo = s.repo("myapp", A3T);

    let init = s.az("alpha", &repo, &["init"]);
    assert_ok(&init);
    assert!(!stdout(&init).contains(LINK), "{}", stdout(&init));
    assert_ok(&s.az("alpha", &repo, &["hook", "session-start"]));
    assert!(std::fs::symlink_metadata(repo.join(LINK)).is_err());

    let real = s.repo("real", "[project]\nname = \"real\"\nstore = \"a3t\"\n");
    write(&real.join(LINK), "mine\n");
    assert_ok(&s.az("alpha", &real, &["init"]));
    assert_ok(&s.az("alpha", &real, &["hook", "session-start"]));
    assert_eq!(std::fs::read_to_string(real.join(LINK)).unwrap(), "mine\n");
    assert_eq!(target(&real), None);
}

#[test]
fn a_link_elsewhere_or_a_tracked_file_is_left_alone() {
    let s = Sandbox::new();
    let _server = server_with(&s, &[("other", "server\n"), ("tracked", "server\n")]);

    let other = s.repo("other", "[project]\nname = \"other\"\nstore = \"a3t\"\n");
    write(&other.join("mine.txt"), "mine\n");
    std::os::unix::fs::symlink("mine.txt", other.join(LINK)).unwrap();
    let out = s.az("alpha", &other, &["hook", "session-start"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("links elsewhere"), "{}", stdout(&out));
    assert_eq!(target(&other), Some(PathBuf::from("mine.txt")));

    let tracked = s.repo(
        "tracked",
        "[project]\nname = \"tracked\"\nstore = \"a3t\"\n",
    );
    write(&tracked.join(LINK), "mine\n");
    s.git(&tracked, &["add", LINK]);
    s.git(&tracked, &["commit", "-q", "-m", "include"]);
    std::fs::remove_file(tracked.join(LINK)).unwrap();
    assert_ok(&s.az("alpha", &tracked, &["hook", "session-start"]));
    assert!(std::fs::symlink_metadata(tracked.join(LINK)).is_err());
}
