mod common;

use common::*;
use std::path::{Path, PathBuf};

const TOML: &str = "[project]\nname = \"demo\"\n";
const CURRENT: &str = env!("CARGO_PKG_VERSION");

fn ag(s: &Sandbox, cwd: &Path, args: &[&str]) -> std::process::Output {
    s.az("east", cwd, args)
}

// The built binary under another name, as an install from before the rename
// has it.
fn installed_as(s: &Sandbox, name: &str) -> PathBuf {
    let bin = s.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let path = bin.join(name);
    std::fs::copy(env!("CARGO_BIN_EXE_ag"), &path).unwrap();
    path
}

// A command with no AG_HOME, so that the cache is found in the home folder
// as on a machine.
fn bare(s: &Sandbox, cwd: &Path, args: &[&str]) -> std::process::Output {
    s.command(env!("CARGO_BIN_EXE_ag"), "east", cwd, args)
        .env_remove("AG_HOME")
        .output()
        .unwrap()
}

fn user_home(s: &Sandbox) -> PathBuf {
    s.root.join("home")
}

// An old setup: the cache at ~/.a3t and the repo's link ./a3t into it.
fn old_setup(s: &Sandbox) -> PathBuf {
    let repo = s.repo("work", TOML).canonicalize().unwrap();
    let old = user_home(s).join(".a3t/projects/demo");
    std::fs::create_dir_all(old.join("docs")).unwrap();
    std::fs::write(old.join("docs/note.md"), "kept\n").unwrap();
    std::os::unix::fs::symlink(&old, repo.join("a3t")).unwrap();
    repo
}

#[test]
fn az_toml_is_no_longer_read_and_says_to_rename_it() {
    let s = Sandbox::new();
    let repo = s.repo("work", TOML).canonicalize().unwrap();
    std::fs::rename(repo.join("ag.toml"), repo.join("az.toml")).unwrap();
    for args in [
        &["config", "check"][..],
        &["path"],
        &["config", "get", "branch"],
    ] {
        let out = ag(&s, &repo, args);
        assert!(!out.status.success(), "{args:?}");
        let said = stderr(&out);
        assert!(
            said.contains(&repo.join("az.toml").display().to_string())
                && said.contains("rename it to ag.toml"),
            "{args:?}: {said}"
        );
    }

    std::fs::write(repo.join("ag.toml"), "[project]\nname = \"other\"\n").unwrap();
    let out = ag(&s, &repo, &["config", "check"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), repo.join("ag.toml").display().to_string());
    let doctor = stdout(&ag(&s, &repo, &["doctor"]));
    assert!(doctor.contains("az.toml is not read"), "{doctor}");
}

#[test]
fn migrate_moves_the_former_cache_and_the_repo_link_once() {
    let s = Sandbox::new();
    let repo = old_setup(&s);
    let home = user_home(&s);

    let plan = bare(&s, &repo, &["migrate"]);
    assert_ok(&plan);
    let text = stdout(&plan);
    assert!(text.starts_with("ag migrate would:\n"), "{text}");
    assert!(
        text.contains(&format!(
            "move this machine's cache {} to {}",
            home.join(".a3t").display(),
            home.join(".ag/store").display()
        )),
        "{text}"
    );
    assert!(
        text.contains(&format!(
            "rename the link {} to {}",
            repo.join("a3t").display(),
            repo.join(".ag").display()
        )),
        "{text}"
    );
    assert!(home.join(".a3t").is_dir(), "a plan changes nothing");

    let done = bare(&s, &repo, &["migrate", "--yes"]);
    assert_ok(&done);
    assert!(stdout(&done).starts_with("done: move"), "{}", stdout(&done));
    assert!(std::fs::symlink_metadata(home.join(".a3t")).is_err());
    let new = home.join(".ag/store/projects/demo");
    assert_eq!(std::fs::read_link(repo.join(".ag")).unwrap(), new);
    assert_eq!(
        std::fs::read_to_string(repo.join(".ag/docs/note.md")).unwrap(),
        "kept\n"
    );
    assert!(std::fs::symlink_metadata(repo.join("a3t")).is_err());
    let status = s.git(&repo, &["status", "--porcelain"]);
    assert!(!status.contains(".ag/"), "{status}");

    let path = bare(&s, &repo, &["path"]);
    assert_ok(&path);
    assert_eq!(stdout(&path), new.display().to_string());
    assert_eq!(stderr(&path), "");

    let again = bare(&s, &repo, &["migrate"]);
    assert_ok(&again);
    assert!(
        stdout(&again).starts_with("nothing to move"),
        "{}",
        stdout(&again)
    );
}

#[test]
fn migrate_refuses_to_move_the_cache_when_both_places_exist() {
    let s = Sandbox::new();
    let repo = old_setup(&s);
    let home = user_home(&s);
    std::fs::create_dir_all(home.join(".ag/store/projects")).unwrap();

    let done = bare(&s, &repo, &["migrate", "--yes"]);
    assert_ok(&done);
    let text = stdout(&done);
    assert!(text.contains("both exist, so neither is moved"), "{text}");
    assert!(!text.contains("move this machine's cache"), "{text}");
    assert!(home.join(".a3t/projects/demo/docs/note.md").is_file());
    // The repo link leads into the cache in use.
    assert_eq!(
        std::fs::read_link(repo.join(".ag")).unwrap(),
        home.join(".ag/store/projects/demo")
    );
}

#[test]
fn the_former_cache_is_used_while_the_new_one_is_missing() {
    let s = Sandbox::new();
    let repo = old_setup(&s);
    let home = user_home(&s);

    let out = bare(&s, &repo, &["path"]);
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        home.join(".a3t/projects/demo").display().to_string()
    );
    let said = stderr(&out);
    assert!(
        said.contains("former place") && said.contains("ag migrate --yes"),
        "{said}"
    );
    assert_eq!(said.lines().count(), 1, "{said}");

    std::fs::create_dir_all(home.join(".ag/store")).unwrap();
    let out = bare(&s, &repo, &["path"]);
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        home.join(".ag/store/projects/demo").display().to_string()
    );
    assert_eq!(stderr(&out), "");
}

#[test]
fn ag_home_wins_and_a3t_home_alone_still_works_with_a_note() {
    let s = Sandbox::new();
    let repo = s.repo("work", TOML).canonicalize().unwrap();
    let new = s.root.join("new");
    let old = s.root.join("old");

    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "east", &repo, &["path"])
        .env("AG_HOME", &new)
        .env("A3T_HOME", &old)
        .output()
        .unwrap();
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        new.join("projects/demo").display().to_string()
    );
    assert_eq!(stderr(&out), "");

    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "east", &repo, &["path"])
        .env_remove("AG_HOME")
        .env("A3T_HOME", &old)
        .output()
        .unwrap();
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        old.join("projects/demo").display().to_string()
    );
    assert_eq!(
        stderr(&out).trim_end(),
        "ag: A3T_HOME is the former name of AG_HOME and stops working in a later release: set AG_HOME instead"
    );

    // A hook keeps quiet: an agent reads all it prints.
    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &repo,
            &["hook", "session-start"],
        )
        .env_remove("AG_HOME")
        .env("A3T_HOME", &old)
        .env("A3T_AGENT", "mybot")
        .output()
        .unwrap();
    assert_ok(&out);
    assert_eq!(stdout(&out), "");
    assert_eq!(stderr(&out), "");
}

#[test]
fn az_migrate_adds_an_ag_link_beside_az() {
    let s = Sandbox::new();
    let az = installed_as(&s, "az");
    let repo = s.repo("work", TOML).canonicalize().unwrap();
    let ag_link = az.with_file_name("ag");

    let plan = s.run_as(az.to_str().unwrap(), "east", &repo, &["migrate"]);
    assert_ok(&plan);
    assert!(
        stdout(&plan).contains(&format!("link {} to az", ag_link.display())),
        "{}",
        stdout(&plan)
    );
    assert!(std::fs::symlink_metadata(&ag_link).is_err());

    let done = s.run_as(az.to_str().unwrap(), "east", &repo, &["migrate", "--yes"]);
    assert_ok(&done);
    assert_eq!(std::fs::read_link(&ag_link).unwrap(), PathBuf::from("az"));
    let version = s.run_as(ag_link.to_str().unwrap(), "east", &repo, &["--version"]);
    assert_eq!(stdout(&version), format!("ag {CURRENT}"));
}

#[test]
fn the_former_name_keeps_its_output_and_says_nothing_off_a_terminal() {
    let s = Sandbox::new();
    let az = installed_as(&s, "az");
    let out = s.run_as(az.to_str().unwrap(), "east", &s.root, &["--version"]);
    assert_ok(&out);
    assert_eq!(stdout(&out), format!("az {CURRENT}"));
    assert_eq!(stderr(&out), "");
}
