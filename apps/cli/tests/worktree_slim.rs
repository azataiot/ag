use std::path::{Path, PathBuf};
use std::process::{Command, Output};

// `ag worktree slim`, `pin`, `unpin` and `warm`, run against real git
// repositories in a temporary home.
const AG: &str = env!("CARGO_BIN_EXE_ag");

struct Fixture {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
}

impl Fixture {
    // A repository that ignores build folders, with `ag.toml` committed.
    fn new(ag_toml: &str) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().canonicalize().unwrap();
        let repo = home.join("code/proj");
        init_repo(&repo, ag_toml);
        Self {
            _tmp: tmp,
            home,
            repo,
        }
    }

    // `ag wt add NAME` with build folders filled in, as a kept worktree
    // that an agent has built in.
    fn built(&self, repo: &Path, name: &str) -> PathBuf {
        let path = PathBuf::from(self.ok(repo, &["add", name]).trim());
        fill(&path.join("target/debug"), 64 * 1024);
        fill(&path.join("web/node_modules/pkg"), 16 * 1024);
        std::fs::write(path.join("notes.md"), "untracked work\n").unwrap();
        std::fs::write(path.join(".env"), "TOKEN=x\n").unwrap();
        path
    }

    fn run(&self, cwd: &Path, args: &[&str]) -> Output {
        let mut command = Command::new(AG);
        command
            .arg("worktree")
            .args(args)
            .current_dir(cwd)
            .env_clear()
            .env("PATH", std::env::var("PATH").unwrap())
            .env("HOME", &self.home)
            .env("XDG_CONFIG_HOME", self.home.join("xdg"))
            .env("AG_CONFIG_DIR", self.home.join("config"))
            .env("AG_HOME", self.home.join("a3t"))
            .env("AG_WT_PATH", "~/wt/{repo}/{name}");
        command.output().unwrap()
    }

    fn ok(&self, cwd: &Path, args: &[&str]) -> String {
        let output = self.run(cwd, args);
        assert!(
            output.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        String::from_utf8(output.stdout).unwrap()
    }

    fn json(&self, cwd: &Path, args: &[&str]) -> serde_json::Value {
        let mut words = args.to_vec();
        words.extend(["--format", "json"]);
        let output = self.run(cwd, &words);
        serde_json::from_slice(&output.stdout).unwrap_or_else(|error| {
            panic!(
                "{error}: {}{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr)
            )
        })
    }
}

fn init_repo(repo: &Path, ag_toml: &str) {
    std::fs::create_dir_all(repo).unwrap();
    git(repo, &["init", "-q"]);
    std::fs::write(
        repo.join(".gitignore"),
        "target/\nnode_modules/\n.env\nkept/\n",
    )
    .unwrap();
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::write(repo.join("src/lib.rs"), "// code\n").unwrap();
    if !ag_toml.is_empty() {
        std::fs::write(repo.join("ag.toml"), ag_toml).unwrap();
    }
    git(repo, &["add", "."]);
    git(repo, &["commit", "-q", "-m", "init"]);
}

fn fill(dir: &Path, bytes: usize) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(dir.join("blob"), vec![7u8; bytes]).unwrap();
}

fn git(dir: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["-c", "user.name=t", "-c", "user.email=t@example.invalid"])
        .args([
            "-c",
            "init.defaultBranch=main",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "git {args:?} failed");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

fn paths(value: &serde_json::Value, key: &str) -> Vec<String> {
    value["data"][key]
        .as_array()
        .unwrap()
        .iter()
        .map(|item| item["path"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn slim_shows_what_it_would_delete_and_deletes_only_with_yes() {
    let fx = Fixture::new("");
    let fix = fx.built(&fx.repo, "fix");
    let dry = fx.json(&fx.repo, &["slim", "fix"]);
    assert_eq!(dry["command"], "slim");
    assert_eq!(dry["ok"], true, "{dry}");
    assert_eq!(dry["data"]["dry_run"], true);
    let entries: Vec<&str> = dry["data"]["worktrees"][0]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["path"].as_str().unwrap())
        .collect();
    assert_eq!(entries, ["target", "web/node_modules"]);
    assert!(dry["data"]["bytes"].as_u64().unwrap() >= 80 * 1024);
    assert!(fix.join("target").exists());

    let done = fx.json(&fx.repo, &["slim", "fix", "--yes"]);
    assert_eq!(done["data"]["dry_run"], false);
    assert!(!fix.join("target").exists());
    assert!(!fix.join("web/node_modules").exists());
    assert!(fix.join("web").is_dir());
    assert!(fix.join("src/lib.rs").is_file());
    assert!(fix.join("notes.md").is_file());
    assert!(fix.join(".env").is_file());
}

#[test]
fn slim_never_takes_the_main_or_the_current_worktree() {
    let fx = Fixture::new("");
    let fix = fx.built(&fx.repo, "fix");
    fill(&fx.repo.join("target"), 1024);
    for (cwd, target, reason) in [
        (&fx.repo, "main", "main_worktree"),
        (&fix, "fix", "current_worktree"),
    ] {
        let refused = fx.json(cwd, &["slim", target, "--yes"]);
        assert_eq!(refused["ok"], false);
        assert_eq!(refused["error"]["code"], "unsafe_slim");
        assert_eq!(refused["error"]["details"]["reason"], reason);
    }
    assert!(fx.repo.join("target").exists());
    assert!(fix.join("target").exists());

    let all = fx.json(&fix, &["slim", "--all", "--yes"]);
    assert!(paths(&all, "worktrees").is_empty(), "{all}");
    assert_eq!(all["data"]["skipped"][0]["reason"], "main_worktree");
    assert_eq!(all["data"]["skipped"][1]["reason"], "current_worktree");
}

#[test]
fn a_pinned_or_locked_worktree_is_left_alone_until_unpinned() {
    let fx = Fixture::new("");
    let pinned = fx.built(&fx.repo, "pinned");
    let locked = fx.built(&fx.repo, "locked");
    let free = fx.built(&fx.repo, "free");
    git(&fx.repo, &["worktree", "lock", locked.to_str().unwrap()]);
    assert_eq!(
        fx.ok(&fx.repo, &["pin", "pinned"]).trim(),
        pinned.to_str().unwrap()
    );

    let all = fx.json(&fx.repo, &["slim", "--all", "--yes"]);
    assert_eq!(paths(&all, "worktrees"), [free.to_str().unwrap()]);
    let reasons: Vec<&str> = all["data"]["skipped"]
        .as_array()
        .unwrap()
        .iter()
        .map(|skip| skip["reason"].as_str().unwrap())
        .collect();
    assert_eq!(
        reasons,
        ["main_worktree", "locked_worktree", "pinned_worktree"]
    );
    assert!(pinned.join("target").exists());
    assert!(locked.join("target").exists());

    let refused = fx.json(&fx.repo, &["slim", "pinned"]);
    assert_eq!(refused["error"]["details"]["reason"], "pinned_worktree");
    let unpinned = fx.json(&fx.repo, &["unpin", "pinned"]);
    assert_eq!(unpinned["data"]["pinned"], false);
    fx.ok(&fx.repo, &["slim", "pinned", "--yes"]);
    assert!(!pinned.join("target").exists());
}

#[test]
fn list_status_shows_pinned_and_slimmed_and_warm_clears_slimmed() {
    let fx = Fixture::new(
        "[git.worktree.slim]\nwarm = [\"mkdir -p target && echo restored > target/warm.txt\"]\n",
    );
    let fix = fx.built(&fx.repo, "fix");
    let pinned = fx.built(&fx.repo, "kept");
    fx.ok(&fx.repo, &["pin", "kept"]);
    fx.ok(&fx.repo, &["slim", "fix", "--yes"]);

    let list = fx.json(&fx.repo, &["list", "--status"]);
    let rows = list["data"]["worktrees"].as_array().unwrap();
    let row = |path: &Path| {
        rows.iter()
            .find(|row| row["path"] == path.to_str().unwrap())
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(row(&fix)["slimmed"], true);
    assert_eq!(row(&fix)["pinned"], false);
    assert_eq!(row(&pinned)["pinned"], true);
    let plain = fx.ok(&fx.repo, &["list", "--status", "--format", "plain"]);
    assert!(
        plain
            .lines()
            .any(|line| line.starts_with(fix.to_str().unwrap()) && line.ends_with("slimmed")),
        "{plain}"
    );

    let cd = fx.run(&fx.repo, &["cd", "fix"]);
    assert!(String::from_utf8_lossy(&cd.stderr).contains("ag wt warm"));

    let warm = fx.json(&fx.repo, &["warm", "fix"]);
    assert_eq!(warm["ok"], true, "{warm}");
    assert_eq!(warm["data"]["ran"].as_array().unwrap().len(), 1);
    assert_eq!(
        std::fs::read_to_string(fix.join("target/warm.txt")).unwrap(),
        "restored\n"
    );
    let list = fx.json(&fx.repo, &["list", "--status"]);
    let rows = list["data"]["worktrees"].as_array().unwrap();
    assert!(rows.iter().all(|row| row["status"]["slimmed"] == false));
}

#[test]
fn a_failing_warm_command_is_reported_and_leaves_the_mark() {
    let fx = Fixture::new("[git.worktree.slim]\nwarm = [\"exit 3\"]\n");
    let fix = fx.built(&fx.repo, "fix");
    fx.ok(&fx.repo, &["slim", "fix", "--yes"]);
    let warm = fx.json(&fix, &["warm"]);
    assert_eq!(warm["ok"], false);
    assert_eq!(warm["error"]["code"], "warm_failed");
    assert_eq!(warm["error"]["details"]["exit_code"], 3);
    let list = fx.json(&fx.repo, &["list", "--status"]);
    assert_eq!(list["data"]["worktrees"][1]["status"]["slimmed"], true);
}

#[test]
fn warm_with_no_lockfile_and_no_commands_runs_nothing() {
    let fx = Fixture::new("");
    let fix = fx.built(&fx.repo, "fix");
    let warm = fx.json(&fix, &["warm"]);
    assert_eq!(warm["ok"], true);
    assert_eq!(warm["data"]["ran"], serde_json::json!([]));
}

#[test]
fn files_the_include_file_copies_in_keep_their_folder() {
    let fx = Fixture::new("");
    std::fs::write(fx.repo.join(".worktreeinclude"), "kept/\n").unwrap();
    fill(&fx.repo.join("kept/node_modules"), 1024);
    let fix = fx.built(&fx.repo, "fix");
    assert!(fix.join("kept/node_modules/blob").is_file());
    let done = fx.json(&fx.repo, &["slim", "fix", "--yes"]);
    let entries = &done["data"]["worktrees"][0]["entries"];
    assert!(
        entries
            .as_array()
            .unwrap()
            .iter()
            .all(|entry| entry["path"] != "kept/node_modules"),
        "{done}"
    );
    assert!(fix.join("kept/node_modules/blob").is_file());
    assert!(!fix.join("target").exists());
}

#[cfg(unix)]
#[test]
fn a_linked_folder_is_not_followed() {
    let fx = Fixture::new("");
    let fix = fx.built(&fx.repo, "fix");
    let shared = fx.home.join("shared-target");
    fill(&shared, 1024);
    std::fs::remove_dir_all(fix.join("target")).unwrap();
    std::os::unix::fs::symlink(&shared, fix.join("target")).unwrap();
    fx.ok(&fx.repo, &["slim", "fix", "--yes"]);
    assert!(shared.join("blob").is_file());
    assert!(
        fix.join("target")
            .symlink_metadata()
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert!(!fix.join("web/node_modules").exists());
}

#[test]
fn configured_folders_add_to_the_defaults_and_exclusions_win() {
    let fx =
        Fixture::new("[git.worktree.slim]\nextra = [\"dist\"]\nexclude = [\"node_modules\"]\n");
    std::fs::write(
        fx.repo.join(".gitignore"),
        "target/\nnode_modules/\ndist/\n",
    )
    .unwrap();
    git(&fx.repo, &["commit", "-qam", "ignore dist"]);
    let fix = fx.built(&fx.repo, "fix");
    fill(&fix.join("dist"), 1024);
    fill(&fix.join("out"), 1024);
    fx.ok(&fx.repo, &["slim", "fix", "--yes", "--dir", "out"]);
    assert!(!fix.join("dist").exists());
    assert!(!fix.join("target").exists());
    assert!(fix.join("web/node_modules").exists());
    // `out` is not ignored, so it stays whatever the flag says.
    assert!(fix.join("out/blob").is_file());
}

#[test]
fn older_than_skips_worktrees_with_recent_git_activity() {
    let fx = Fixture::new("");
    let fix = fx.built(&fx.repo, "fix");
    let all = fx.json(&fx.repo, &["slim", "--all", "--older-than", "1d"]);
    assert!(paths(&all, "worktrees").is_empty());
    assert_eq!(all["data"]["skipped"][1]["reason"], "recently_active");
    let all = fx.json(&fx.repo, &["slim", "--all", "--older-than", "0m"]);
    assert_eq!(paths(&all, "worktrees"), [fix.to_str().unwrap()]);
    let bad = fx.json(&fx.repo, &["slim", "--all", "--older-than", "soon"]);
    assert_eq!(bad["ok"], false);
}

#[test]
fn all_repos_takes_the_worktrees_of_each_repository_under_the_worktree_root() {
    let fx = Fixture::new("");
    let other = fx.home.join("code/other");
    init_repo(&other, "");
    let one = fx.built(&fx.repo, "one");
    let two = fx.built(&other, "two");
    let all = fx.json(&fx.home, &["slim", "--all-repos", "--yes"]);
    let mut done = paths(&all, "worktrees");
    done.sort();
    let mut want = [one.to_str().unwrap(), two.to_str().unwrap()];
    want.sort();
    assert_eq!(done, want);
    assert!(!one.join("target").exists());
    assert!(!two.join("target").exists());
    assert!(fx.repo.join("src/lib.rs").is_file());
}

#[test]
fn slim_with_no_target_asks_for_one() {
    let fx = Fixture::new("");
    let output = fx.run(&fx.repo, &["slim"]);
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("--all"));
}
