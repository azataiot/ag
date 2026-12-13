mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::process::Output;

#[test]
fn setup_creates_both_clones_config_and_global_ignore_and_is_idempotent() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    assert!(home.join(".git").exists());
    assert!(home.join("vault/.git").exists());
    assert!(
        std::fs::read_to_string(home.join("config.toml"))
            .unwrap()
            .contains("machine = \"east\"")
    );
    let ignore = std::fs::read_to_string(s.root.join("global-ignore")).unwrap();
    assert_eq!(ignore.lines().filter(|l| *l == "/a3t").count(), 1);

    let second = s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--vault-remote",
            &s.remote("vault.git"),
        ],
    );
    assert_ok(&second);
    assert!(stdout(&second).contains("store already cloned"));
    let ignore = std::fs::read_to_string(s.root.join("global-ignore")).unwrap();
    assert_eq!(ignore.lines().filter(|l| *l == "/a3t").count(), 1);
}

#[test]
fn setup_refuses_a_clone_with_another_origin() {
    let s = Sandbox::new();
    s.setup("east");
    let out = s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("vault.git"),
            "--no-vault",
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("expected"));
}

#[test]
fn init_creates_project_folders_and_an_ignored_link_and_is_idempotent() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    for _ in 0..2 {
        assert_ok(&s.az("east", &repo, &["init"]));
    }
    let project = s.a3t_home("east").join("projects/demo");
    for folder in ["docs", "sheets", "pages", "skills", "memory"] {
        assert!(project.join(folder).is_dir(), "{folder} missing");
    }
    assert_eq!(std::fs::read_link(repo.join("a3t")).unwrap(), project);
    let status = git_env(&s.root, &repo, &["status", "--porcelain"]);
    assert!(
        !status.contains("a3t"),
        "the link shows in git status: {status}"
    );
}

#[test]
fn init_starts_the_project_skill_list_links_its_skills_and_says_how_to_write_them() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let project = s.a3t_home("east").join("projects/demo");
    write(
        &project.join("skills/deploy/SKILL.md"),
        "---\nname: deploy\ndescription: Deploy the app. Use when asked to ship.\n---\n\n# Deploy\n",
    );
    let out = s.az("east", &repo, &["init"]);
    assert_ok(&out);
    let said = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(said.contains("ag skills new <name>"), "{said}");
    let list = std::fs::read_to_string(project.join("skills.toml")).unwrap();
    assert!(list.contains("install = []"), "{list}");
    assert_eq!(
        std::fs::read_link(repo.join(".claude/skills/deploy")).unwrap(),
        project.join("skills/deploy")
    );

    // A list the project already has stays as it is.
    write(&project.join("skills.toml"), "install = [\"review\"]\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    assert_eq!(
        std::fs::read_to_string(project.join("skills.toml")).unwrap(),
        "install = [\"review\"]\n"
    );
}

#[test]
fn init_without_az_toml_names_the_missing_file() {
    let s = Sandbox::new();
    s.setup("east");
    let empty = s.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let out = s.az("east", &empty, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("az.toml"));
}

#[test]
fn init_before_setup_says_to_run_setup() {
    let s = Sandbox::new();
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let out = s.az("east", &repo, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ag setup"));
}

#[test]
fn config_get_applies_the_defaults() {
    let s = Sandbox::new();
    let bare = s.repo("bare", "[project]\nname = \"solo\"\n");
    let pr = s.repo(
        "pr",
        "[project]\nname = \"big\"\n\n[workflow]\nbranch = \"pr\"\nmerge = \"squash\"\nworktree = true\ntest = \"just test\"\nexcalidraw = \"board\"\n",
    );
    let cases = [
        (&bare, "branch", "direct"),
        (&bare, "base", "main"),
        (&bare, "merge", "squash"),
        (&bare, "release", "none"),
        (&bare, "worktree", "false"),
        (&bare, "test", ""),
        (&bare, "excalidraw", "solo"),
        (&pr, "branch", "pr"),
        (&pr, "worktree", "true"),
        (&pr, "test", "just test"),
        (&pr, "excalidraw", "board"),
    ];
    for (repo, key, want) in cases {
        let out = s.az("east", repo, &["config", "get", key]);
        assert_ok(&out);
        assert_eq!(stdout(&out), want, "{key} in {}", repo.display());
    }
    assert!(
        !s.az("east", &bare, &["config", "get", "nope"])
            .status
            .success()
    );
}

#[test]
fn sync_merges_different_files_from_two_machines() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    std::fs::create_dir_all(east.join("projects/p/docs")).unwrap();
    std::fs::write(east.join("projects/p/docs/a.md"), "from east\n").unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    std::fs::create_dir_all(west.join("projects/p/docs")).unwrap();
    std::fs::write(west.join("projects/p/docs/b.md"), "from west\n").unwrap();
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert!(east.join("projects/p/docs/b.md").exists());
    assert!(west.join("projects/p/docs/a.md").exists());
    assert!(git(&east, &["log", "-1", "--format=%s"]).starts_with("az: sync from"));
}

#[test]
fn sync_retries_when_another_machine_pushes_between_its_fetch_and_push() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/start.md"), "x\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&east.join("projects/p/docs/a.md"), "from east\n");
    write(&west.join("projects/p/docs/b.md"), "from west\n");
    // The hook pushes west's commit once, after east fetched and before
    // east's own push lands, so the remote moves under east.
    let marker = s.root.join("raced");
    let hook = east.join(".git/hooks/pre-push");
    write(
        &hook,
        &format!(
            "#!/bin/sh\n[ -e '{marker}' ] && exit 0\ntouch '{marker}'\n\
             unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\n\
             git -C '{west}' add projects/p/docs/b.md\n\
             git -C '{west}' commit --quiet -m race\n\
             git -C '{west}' push --quiet origin main\n",
            marker = marker.display(),
            west = west.display(),
        ),
    );
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert!(marker.exists());
    assert!(east.join("projects/p/docs/b.md").exists());
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert!(west.join("projects/p/docs/a.md").exists());
}

#[test]
fn a_second_sync_on_one_machine_waits_for_the_first() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    write(&east.join("projects/p/docs/a.md"), "x\n");
    let held = std::fs::File::create(east.join(".git/a3t-sync.lock")).unwrap();
    held.lock().unwrap();
    let mut child = s
        .command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"])
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(800));
    assert!(
        child.try_wait().unwrap().is_none(),
        "sync ran past the lock"
    );
    held.unlock().unwrap();
    assert!(child.wait().unwrap().success());
    assert!(git(&east, &["status", "--porcelain"]).is_empty());
}

#[test]
fn search_finds_a_word_and_follows_edits_and_deletions() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    let alpha = east.join("projects/p/docs/alpha/index.md");
    write(
        &alpha,
        "---\ntitle: Alpha plan\ntype: plan\nstatus: draft\n---\n\nThe zebra crossing.\n",
    );
    write(
        &east.join("user/docs/notes/index.md"),
        "# Notes\n\nzebra notes\n",
    );
    write(
        &east.join("projects/p/docs/beta/index.md"),
        "A giraffe here.\n",
    );
    let search = |q: &str| stdout(&s.az("east", &s.root, &["search", q]));
    let found = search("zebra");
    assert!(
        found.contains("p/alpha") && found.contains("Alpha plan"),
        "{found}"
    );
    assert!(found.contains("user/notes"), "{found}");
    assert!(search("zeb").contains("p/alpha"));
    assert!(search("giraffe").contains("p/beta"));

    write(
        &alpha,
        "---\ntitle: Alpha plan\ntype: plan\nstatus: draft\n---\n\nThe lion sleeps.\n",
    );
    assert!(!search("zebra").contains("p/alpha"));
    assert!(search("lion").contains("p/alpha"));
    std::fs::remove_file(east.join("user/docs/notes/index.md")).unwrap();
    assert_eq!(search("zebra").trim(), "No matches");

    let odd = s.az("east", &s.root, &["search", "zebra\" OR (NEAR*"]);
    assert_ok(&odd);
    assert!(east.join("index.sqlite").is_file());
    assert!(!git(&east, &["status", "--porcelain"]).contains("index.sqlite"));
}

#[test]
fn a_store_whose_git_folder_lives_elsewhere_still_takes_turns_and_stops_mid_rebase() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    let moved = s.root.join("east-git");
    std::fs::rename(east.join(".git"), &moved).unwrap();
    std::fs::write(east.join(".git"), format!("gitdir: {}\n", moved.display())).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert!(moved.join("a3t-sync.lock").is_file());

    std::fs::create_dir(moved.join("rebase-merge")).unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(
        !out.status.success() && stderr(&out).contains("a git operation is in progress"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn sync_pushes_when_the_branch_has_two_merge_entries() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let branch = git(&east, &["branch", "--show-current"]);
    let key = format!("branch.{}.merge", branch.trim());
    git(&east, &["config", "--add", &key, "refs/heads/a"]);
    git(&east, &["config", "--add", &key, "refs/heads/b"]);
    write(&east.join("projects/p/docs/a.md"), "zebra\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        git(&east, &["config", "--get-all", &key]).lines().count(),
        1
    );
}

#[test]
fn search_finds_a_doc_by_its_project_and_its_status() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    write(
        &east.join("projects/orchard/docs/trees/index.md"),
        "---\ntype: plan\nstatus: declined\n---\n\nApples.\n",
    );
    let search = |q: &str| stdout(&s.az("east", &s.root, &["search", q, "--all"]));
    assert!(search("orchard").contains("orchard/trees"));
    assert!(search("declined").contains("orchard/trees"));
    write(
        &east.join("user/docs/handoff/index.md"),
        "---\ntype: handoff\nprojects: [orchard]\n---\n\nPears.\n",
    );
    assert!(search("orchard").contains("user/handoff"));
}

#[test]
fn search_leaves_finished_docs_out_unless_asked_and_filters_by_type_and_disposition() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    let doc = |name: &str, front: &str, body: &str| {
        write(
            &east.join(format!("projects/p/docs/{name}/index.md")),
            &format!("---\ntitle: {name}\n{front}---\n\n{body}\n"),
        );
    };
    let many = "zebra ".repeat(30);
    doc("alpha", "type: plan\nstatus: draft\n", "zebra");
    doc("beta", "type: plan\nstatus: Done\n", &many);
    doc("gamma", "type: research\ndisposition: archive\n", &many);
    doc("delta", "type: research\ndisposition: partial\n", "zebra");
    doc("epsilon", "type: plan\ndisposition: superseded\n", &many);
    let search = |args: &[&str]| {
        let out = s.az("east", &s.root, &[&["search", "zebra"], args].concat());
        assert_ok(&out);
        let text = stdout(&out);
        let names: Vec<String> = ["alpha", "beta", "gamma", "delta", "epsilon"]
            .into_iter()
            .filter(|n| text.contains(&format!("p/{n}")))
            .map(str::to_string)
            .collect();
        (names, text)
    };

    let (names, text) = search(&[]);
    assert_eq!(names, ["alpha", "delta"], "{text}");
    assert!(
        text.lines()
            .any(|l| l.contains("p/delta") && l.contains("partial")),
        "{text}"
    );
    assert_eq!(search(&["--limit", "2"]).0, ["alpha", "delta"]);
    assert_eq!(
        search(&["--all"]).0,
        ["alpha", "beta", "gamma", "delta", "epsilon"]
    );
    assert_eq!(search(&["--type", "research"]).0, ["delta"]);
    assert_eq!(
        search(&["--type", "research", "--all"]).0,
        ["gamma", "delta"]
    );
    assert_eq!(search(&["--disposition", "archive"]).0, ["gamma"]);
    assert_eq!(search(&["--disposition", "partial"]).0, ["delta"]);
    assert_eq!(search(&["--type", "RESEARCH"]).0, ["delta"]);
    assert_eq!(search(&["--disposition", " Archive"]).0, ["gamma"]);
    assert!(!s.az("east", &s.root, &["search", "--all"]).status.success());
}

#[test]
fn search_does_not_open_an_index_that_is_a_symlink() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    write(&east.join("projects/p/docs/a/index.md"), "zebra\n");
    let outside = s.root.join("outside.db");
    write(&outside, "");
    std::os::unix::fs::symlink(&outside, east.join("index.sqlite")).unwrap();
    let out = s.az("east", &s.root, &["search", "zebra"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert_eq!(std::fs::metadata(&outside).unwrap().len(), 0);
}

#[test]
fn searches_at_the_same_time_on_a_cold_index_all_succeed() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    for i in 0..400 {
        write(
            &east.join(format!("projects/p/docs/d{i}/index.md")),
            &format!("# Doc {i}\n\nThe zebra crossing number {i}.\n"),
        );
    }
    let outputs: Vec<std::process::Output> = std::thread::scope(|scope| {
        let runs: Vec<_> = (0..4)
            .map(|_| scope.spawn(|| s.az("east", &s.root, &["search", "zebra", "--limit", "1"])))
            .collect();
        runs.into_iter().map(|r| r.join().unwrap()).collect()
    });
    for out in &outputs {
        assert_ok(out);
        assert!(stdout(out).contains("p/d"), "{}", stdout(out));
    }
}

#[test]
fn sync_stops_on_a_conflict_and_names_the_file() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let doc = "projects/p/docs/same.md";
    for (machine, text) in [("east", "east text\n"), ("west", "west text\n")] {
        let home = s.a3t_home(machine);
        std::fs::create_dir_all(home.join("projects/p/docs")).unwrap();
        std::fs::write(home.join(doc), text).unwrap();
    }
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("same.md"), "{}", stderr(&out));
    let west = s.a3t_home("west");
    assert!(!west.join(".git/rebase-merge").exists() && !west.join(".git/rebase-apply").exists());
    assert_eq!(
        std::fs::read_to_string(west.join(doc)).unwrap(),
        "west text\n"
    );
}

#[test]
fn a_conflict_in_the_store_still_lets_the_vault_sync() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let doc = "projects/p/docs/same.md";
    for (machine, text) in [("east", "east text\n"), ("west", "west text\n")] {
        let home = s.a3t_home(machine);
        std::fs::create_dir_all(home.join("projects/p/docs")).unwrap();
        std::fs::write(home.join(doc), text).unwrap();
    }
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let vault = s.a3t_home("west").join("vault");
    std::fs::create_dir_all(vault.join("global/key")).unwrap();
    std::fs::write(vault.join("global/key/1.age"), "ciphertext\n").unwrap();
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("same.md") && err.contains("vault:"), "{err}");
    let remote_files = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote_files.contains("global/key/1.age"), "{remote_files}");
}

#[test]
fn lines_that_two_machines_add_to_one_memory_file_both_arrive() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let note = "projects/p/memory/claude/MEMORY.md";
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    std::fs::create_dir_all(east.join("projects/p/memory/claude")).unwrap();
    std::fs::write(east.join(note), "# Memory\n- base\n").unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    for (home, line) in [(&east, "- from east\n"), (&west, "- from west\n")] {
        let mut text = std::fs::read_to_string(home.join(note)).unwrap();
        text.push_str(line);
        std::fs::write(home.join(note), text).unwrap();
    }
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let merged = std::fs::read_to_string(west.join(note)).unwrap();
    assert!(
        merged.contains("- from east") && merged.contains("- from west"),
        "{merged}"
    );
    let remote = git(
        &s.root.join("store.git"),
        &["show", &format!("main:{note}")],
    );
    assert!(
        remote.contains("- from east") && remote.contains("- from west"),
        "{remote}"
    );
    assert!(
        !git(&west, &["ls-files"]).contains(".gitattributes"),
        "the merge rule stays out of the store"
    );
}

#[test]
fn ignore_lines_that_two_machines_add_both_arrive() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    // Two versions of az that each add a line of their own to the list.
    for (machine, line) in [("east", "/east-only\n"), ("west", "/west-only\n")] {
        let path = s.a3t_home(machine).join(".gitignore");
        let mut text = std::fs::read_to_string(&path).unwrap();
        text.push_str(line);
        std::fs::write(&path, text).unwrap();
    }
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let merged = std::fs::read_to_string(s.a3t_home("west").join(".gitignore")).unwrap();
    assert!(
        merged.contains("/east-only") && merged.contains("/west-only"),
        "{merged}"
    );
}

#[test]
fn sync_plan_groups_the_changes_by_project_and_changes_nothing() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("projects/one/docs/a/index.md"), "a\n");
    write(&home.join("projects/two/docs/b/index.md"), "b\n");
    write(&home.join("user/docs/c/index.md"), "c\n");
    let repo = s.repo("one", "[project]\nname = \"one\"\nstore = \"a3t\"\n");
    let out = s.az("east", &repo, &["sync", "--plan"]);
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("this folder: project one"), "{text}");
    assert!(text.contains("project one: 1 changed file(s)"), "{text}");
    assert!(text.contains("project two: 1 changed file(s)"), "{text}");
    assert!(text.contains("shared: "), "{text}");
    assert!(text.contains("user/docs/c/index.md"), "{text}");
    assert!(text.contains("projects/two/docs/b/index.md"), "{text}");
    let pending = git(&home, &["status", "--porcelain", "-uall"]);
    assert!(
        pending.contains("projects/one/docs/a/index.md"),
        "{pending}"
    );
}

#[test]
fn sync_here_takes_only_the_project_of_the_folder() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("projects/one/docs/a/index.md"), "a\n");
    write(&home.join("projects/two/docs/b/index.md"), "b\n");
    let repo = s.repo("one", "[project]\nname = \"one\"\nstore = \"a3t\"\n");
    let out = s.az("east", &repo, &["sync", "--here"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("other projects"), "{}", stdout(&out));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/one/docs/a/index.md"), "{remote}");
    assert!(!remote.contains("projects/two/"), "{remote}");
    assert!(home.join("projects/two/docs/b/index.md").exists());

    let outside = s.az("east", &s.root, &["sync", "--here"]);
    assert!(!outside.status.success());
    assert!(
        stderr(&outside).contains("--here needs"),
        "{}",
        stderr(&outside)
    );
}

// East and west share a doc of project two. Each then edits it, and west
// syncs first. The doc's lines are a, b, c, d, e.
fn two_machines_edit_one_doc(s: &Sandbox, east_line: (&str, &str), west_line: (&str, &str)) {
    s.setup("east");
    s.setup("west");
    let doc = "projects/two/docs/b/index.md";
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join(doc), "a\nb\nc\nd\ne\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    for (home, (from, to)) in [(&east, east_line), (&west, west_line)] {
        let text = std::fs::read_to_string(home.join(doc)).unwrap();
        std::fs::write(home.join(doc), text.replacen(from, to, 1)).unwrap();
    }
    assert_ok(&s.az("west", &s.root, &["sync"]));
}

#[test]
fn lines_added_to_another_projects_memory_on_two_machines_merge_in_place() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let memory = "projects/two/memory/notes.md";
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join(memory), "# Notes\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    for (home, line) in [(&east, "east\n"), (&west, "west\n")] {
        let mut text = std::fs::read_to_string(home.join(memory)).unwrap();
        text.push_str(line);
        std::fs::write(home.join(memory), text).unwrap();
    }
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let repo = s.repo("one", "[project]\nname = \"one\"\nstore = \"a3t\"\n");
    let out = s.az("east", &repo, &["sync", "--here"]);
    assert_ok(&out);
    let text = std::fs::read_to_string(east.join(memory)).unwrap();
    assert!(
        !text.contains("<<<<<<<") && text.contains("east") && text.contains("west"),
        "{text}\n{}",
        stdout(&out)
    );
}

#[test]
fn a_project_sync_leaves_an_unsent_commit_of_another_project_for_a_full_sync() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&east.join("projects/two/docs/b/index.md"), "two\n");
    git(&east, &["add", "-A"]);
    git(&east, &["commit", "-q", "-m", "by hand"]);
    let repo = s.repo("one", "[project]\nname = \"one\"\nstore = \"a3t\"\n");
    let out = s.az("east", &repo, &["sync", "--here"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("projects/two/docs/b/index.md") && stderr(&out).contains("ag sync"),
        "{}",
        stderr(&out)
    );
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(!remote.contains("projects/two/docs/b/index.md"), "{remote}");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/two/docs/b/index.md"), "{remote}");
}

#[test]
fn a_conflict_in_another_project_lets_this_project_sync() {
    let s = Sandbox::new();
    two_machines_edit_one_doc(&s, ("b\n", "east\n"), ("b\n", "west\n"));
    let east = s.a3t_home("east");
    let doc = east.join("projects/two/docs/b/index.md");
    write(&east.join("projects/one/docs/a/index.md"), "a\n");
    let repo = s.repo("one", "[project]\nname = \"one\"\nstore = \"a3t\"\n");
    let out = s.az("east", &repo, &["sync", "--here"]);
    assert_ok(&out);
    // The held form, which a session hook passes on to the agent.
    assert!(
        stdout(&out)
            .contains("held back projects/two/docs/b/index.md: it changed here and on the remote"),
        "{}",
        stdout(&out)
    );
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/one/docs/a/index.md"), "{remote}");
    let text = std::fs::read_to_string(&doc).unwrap();
    assert!(
        text.contains("<<<<<<< ") && text.contains("east") && text.contains("west"),
        "{text}"
    );

    // A full sync holds the file back while it has the markers.
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("held back projects/two/docs/b/index.md"),
        "{}",
        stdout(&out)
    );
    let on_remote = git(
        &s.root.join("store.git"),
        &["show", "main:projects/two/docs/b/index.md"],
    );
    assert!(!on_remote.contains("<<<<<<<"), "{on_remote}");

    std::fs::write(&doc, "a\neast and west\nc\nd\ne\n").unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let on_remote = git(
        &s.root.join("store.git"),
        &["show", "main:projects/two/docs/b/index.md"],
    );
    assert_eq!(on_remote.trim_end(), "a\neast and west\nc\nd\ne");
}

#[test]
fn edits_to_other_lines_of_another_projects_file_merge_cleanly() {
    let s = Sandbox::new();
    two_machines_edit_one_doc(&s, ("b\n", "east\n"), ("d\n", "west\n"));
    let east = s.a3t_home("east");
    write(&east.join("projects/one/docs/a/index.md"), "a\n");
    let repo = s.repo("one", "[project]\nname = \"one\"\nstore = \"a3t\"\n");
    let out = s.az("east", &repo, &["sync", "--here"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("merged the remote's edit"),
        "{}",
        stdout(&out)
    );
    let text = std::fs::read_to_string(east.join("projects/two/docs/b/index.md")).unwrap();
    assert_eq!(text, "a\neast\nc\nwest\ne\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let on_remote = git(
        &s.root.join("store.git"),
        &["show", "main:projects/two/docs/b/index.md"],
    );
    assert_eq!(on_remote.trim_end(), "a\neast\nc\nwest\ne");
}

#[test]
fn a_full_sync_syncs_the_other_projects_around_a_conflict() {
    let s = Sandbox::new();
    two_machines_edit_one_doc(&s, ("b\n", "east\n"), ("b\n", "west\n"));
    let east = s.a3t_home("east");
    write(&east.join("projects/one/docs/a/index.md"), "a\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("project two stopped on a conflict"),
        "{}",
        stdout(&out)
    );
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/one/docs/a/index.md"), "{remote}");
    let on_remote = git(
        &s.root.join("store.git"),
        &["show", "main:projects/two/docs/b/index.md"],
    );
    assert_eq!(on_remote.trim_end(), "a\nwest\nc\nd\ne");
    let text = std::fs::read_to_string(east.join("projects/two/docs/b/index.md")).unwrap();
    assert!(text.contains("<<<<<<< ") && text.contains("east"), "{text}");
}

#[test]
fn a_conflict_outside_the_projects_still_stops_a_full_sync() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let doc = "user/docs/c/index.md";
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join(doc), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&east.join(doc), "east\n");
    write(&west.join(doc), "west\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("conflict in user/docs/c/index.md"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn sync_never_stages_files_outside_a3t_paths() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    std::fs::write(home.join("stray.txt"), "not ours\n").unwrap();
    std::fs::create_dir_all(home.join("projects/p/docs")).unwrap();
    std::fs::write(home.join("projects/p/docs/a.md"), "ours\n").unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let tracked = git(&home, &["ls-files"]);
    assert!(tracked.contains("projects/p/docs/a.md"));
    assert!(!tracked.contains("stray.txt"));
    assert!(!tracked.contains("config.toml"));
}

#[test]
fn sync_commits_the_vault_to_its_own_remote() {
    let s = Sandbox::new();
    s.setup("east");
    let vault = s.a3t_home("east").join("vault");
    std::fs::create_dir_all(vault.join("global/key")).unwrap();
    std::fs::write(vault.join("global/key/1.age"), "ciphertext\n").unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote_files = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote_files.contains("global/key/1.age"));
    let store_files = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(!store_files.contains("1.age"));
}

#[test]
fn the_a3t_name_runs_the_same_binary() {
    let s = Sandbox::new();
    let link = s.root.join("a3t");
    std::os::unix::fs::symlink(env!("CARGO_BIN_EXE_ag"), &link).unwrap();
    let repo = s.repo(
        "work",
        "[project]\nname = \"demo\"\n[workflow]\nbranch = \"pr\"\n",
    );
    let bin = link.display().to_string();
    for args in [vec!["config", "get", "branch"], vec!["path"]] {
        let via_a3t = s.run_as(&bin, "east", &repo, &args);
        let via_az = s.az("east", &repo, &args);
        assert_ok(&via_a3t);
        assert_eq!(stdout(&via_a3t), stdout(&via_az));
    }
}

#[test]
fn doctor_reports_clones_pending_changes_and_the_link() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let before = stdout(&s.az("east", &repo, &["doctor"]));
    assert!(before.contains("no ./a3t link"), "{before}");
    assert!(!before.contains("datasets"), "{before}");
    assert_ok(&s.az("east", &repo, &["init"]));
    let after = stdout(&s.az("east", &repo, &["doctor"]));
    assert!(
        after.contains("store:") && after.contains("vault:"),
        "{after}"
    );
    assert!(after.contains("./a3t links to"), "{after}");
    assert!(after.contains("pending change"), "{after}");
}

#[test]
fn a_project_name_that_leaves_the_projects_folder_is_refused() {
    let s = Sandbox::new();
    s.setup("east");
    for name in ["../escape", "..", "a/b", "/abs"] {
        let repo = s.repo(
            &format!("bad{}", name.len()),
            &format!("[project]\nname = \"{name}\"\n"),
        );
        let out = s.az("east", &repo, &["init"]);
        assert!(!out.status.success(), "{name} was accepted");
        assert!(
            stderr(&out).contains("one plain folder name"),
            "{name}: {}",
            stderr(&out)
        );
    }
    assert!(!s.a3t_home("east").join("escape").exists());
    assert!(!s.root.join("home/escape").exists());
}

#[test]
fn sync_stops_when_a_file_outside_a3t_paths_is_staged_and_keeps_it_staged() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("notes.txt"), "mine\n");
    s.git(&home, &["add", "notes.txt"]);
    write(&home.join("projects/p/docs/a.md"), "ours\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("notes.txt"), "{}", stderr(&out));
    assert!(!s.root.join("store.git/refs/heads/main").exists());
    assert_eq!(
        s.git(&home, &["diff", "--cached", "--name-only"]),
        "notes.txt"
    );
}

#[test]
fn a_project_named_a3t_and_nested_config_files_still_sync_while_the_link_stays_ignored() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"a3t\"\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    let home = s.a3t_home("east");
    write(&home.join("projects/a3t/docs/plan.md"), "plan\n");
    write(&home.join("projects/a3t/skills/s/config.toml"), "k = 1\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/a3t/docs/plan.md"), "{remote}");
    assert!(
        remote.contains("projects/a3t/skills/s/config.toml"),
        "{remote}"
    );
    assert!(!remote.lines().any(|l| l == "config.toml"));
    assert!(s.git(&repo, &["check-ignore", "a3t"]).contains("a3t"));
}

#[test]
fn a_global_skill_lives_in_the_top_skills_folder_of_the_store() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"myapp\"\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    let home = s.a3t_home("east");
    assert!(home.join("skills").is_dir());
    assert!(!home.join("agents").exists());
    write(&home.join("skills/plan/SKILL.md"), "---\nname: plan\n---\n");
    let list = stdout(&s.az("east", &repo, &["skills", "list"]));
    assert!(list.contains("hub: plan"), "{list}");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("skills/plan/SKILL.md"), "{remote}");
}

#[test]
fn sync_refuses_while_a_merge_is_in_progress() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("projects/p/docs/a.md"), "one\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let head = s.git(&home, &["rev-parse", "HEAD"]);
    std::fs::write(home.join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("MERGE_HEAD"), "{}", stderr(&out));
}

#[test]
fn an_autostash_conflict_is_reported_and_nothing_is_pushed() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("README.md"), "base\n");
    s.git(&east, &["add", "README.md"]);
    s.git(&east, &["commit", "--quiet", "-m", "readme"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&west.join("README.md"), "west edit, not committed\n");
    write(&east.join("README.md"), "east edit\n");
    s.git(&east, &["commit", "--quiet", "-am", "east readme"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let before = git(&s.root.join("store.git"), &["rev-parse", "main"]);
    write(&west.join("projects/p/docs/b.md"), "b\n");
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("README.md"), "{}", stderr(&out));
    assert_eq!(
        git(&s.root.join("store.git"), &["rev-parse", "main"]),
        before
    );
}

#[test]
fn a_second_machine_pulls_the_vaults_first_commit() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    write(
        &s.a3t_home("east").join("vault/global/k/1.age"),
        "ciphertext\n",
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert!(s.a3t_home("west").join("vault/global/k/1.age").exists());
}

#[test]
fn setup_refuses_to_write_through_a_gitignore_symlink() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    let target = s.root.join("elsewhere");
    std::fs::write(&target, "keep me\n").unwrap();
    std::fs::remove_file(home.join(".gitignore")).unwrap();
    std::os::unix::fs::symlink(&target, home.join(".gitignore")).unwrap();
    let out = s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--vault-remote",
            &s.remote("vault.git"),
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("symlink"));
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep me\n");
}

#[test]
fn a_half_finished_setup_is_not_treated_as_done() {
    let s = Sandbox::new();
    let out = s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--vault-remote",
            &s.remote("missing.git"),
        ],
    );
    assert!(!out.status.success());
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let init = s.az("east", &repo, &["init"]);
    assert!(!init.status.success());
    assert!(stderr(&init).contains("ag setup"));
}

#[test]
fn sync_fails_when_a_configured_vault_is_missing() {
    let s = Sandbox::new();
    s.setup("east");
    std::fs::remove_dir_all(s.a3t_home("east").join("vault")).unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("vault: configured but missing"));
}

#[test]
fn without_core_excludesfile_the_link_is_ignored_through_gits_default_file() {
    let s = Sandbox::new();
    std::fs::write(
        s.root.join("gitconfig"),
        "[user]\n\tname = t\n\temail = t@example.invalid\n[init]\n\tdefaultBranch = main\n",
    )
    .unwrap();
    s.setup("east");
    let default_ignore = s.root.join("home/.config/git/ignore");
    assert!(
        std::fs::read_to_string(&default_ignore)
            .unwrap()
            .lines()
            .any(|l| l == "/a3t")
    );
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    let mut status = git_command();
    status
        .args(["status", "--porcelain"])
        .current_dir(&repo)
        .env("HOME", s.root.join("home"))
        .env("GIT_CONFIG_GLOBAL", s.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env_remove("XDG_CONFIG_HOME");
    let out = String::from_utf8_lossy(&status.output().unwrap().stdout).to_string();
    assert!(!out.contains("a3t"), "{out}");
}

#[test]
fn setup_with_a_relative_local_remote_runs_twice() {
    let s = Sandbox::new();
    for _ in 0..2 {
        let out = s.az(
            "east",
            &s.root,
            &[
                "setup",
                "--store-remote",
                "./store.git",
                "--vault-remote",
                "./vault.git",
            ],
        );
        assert_ok(&out);
    }
}

#[test]
fn a_remote_path_with_a_quote_still_gives_a_readable_config() {
    let s = Sandbox::new();
    git(
        &s.root,
        &[
            "init",
            "--quiet",
            "--bare",
            "--initial-branch=main",
            "st\"ore.git",
        ],
    );
    let remote = s.root.join("st\"ore.git").display().to_string();
    let out = s.az(
        "east",
        &s.root,
        &["setup", "--store-remote", &remote, "--no-vault"],
    );
    assert_ok(&out);
    write(&s.a3t_home("east").join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
}

#[test]
fn a_relative_a3t_home_still_gives_a_working_link() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let sub = repo.join("src");
    std::fs::create_dir_all(&sub).unwrap();
    let relative = "../../home/a3t-east";
    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "east", &sub, &["init"])
        .env("A3T_HOME", relative)
        .output()
        .unwrap();
    assert_ok(&out);
    let target = std::fs::read_link(repo.join("a3t")).unwrap();
    assert!(target.is_absolute(), "{}", target.display());
    assert!(repo.join("a3t/docs").is_dir());
}

#[test]
fn an_older_global_a3t_rule_does_not_hide_projects_a3t() {
    let s = Sandbox::new();
    std::fs::write(s.root.join("global-ignore"), "a3t/\na3t\n").unwrap();
    s.setup("east");
    write(
        &s.a3t_home("east").join("projects/a3t/docs/plan.md"),
        "plan\n",
    );
    write(
        &s.a3t_home("east").join("vault/projects/a3t/k/1.age"),
        "c\n",
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let store = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    let vault = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(store.contains("projects/a3t/docs/plan.md"), "{store}");
    assert!(vault.contains("projects/a3t/k/1.age"), "{vault}");
}

#[test]
fn init_refuses_a_symlinked_projects_folder() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    let outside = s.root.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::remove_dir_all(home.join("projects")).unwrap();
    std::os::unix::fs::symlink(&outside, home.join("projects")).unwrap();
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let out = s.az("east", &repo, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("symlink"));
    assert!(!outside.join("demo").exists());
}

#[test]
fn a_real_merge_conflict_is_named_by_file() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("projects/p/docs/a.md"), "base\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.git(&home, &["checkout", "--quiet", "-b", "side"]);
    write(&home.join("projects/p/docs/a.md"), "side\n");
    s.git(&home, &["commit", "--quiet", "-am", "side"]);
    s.git(&home, &["checkout", "--quiet", "main"]);
    write(&home.join("projects/p/docs/a.md"), "main\n");
    s.git(&home, &["commit", "--quiet", "-am", "main"]);
    let merge = git_command()
        .args(["merge", "--quiet", "side"])
        .current_dir(&home)
        .env("GIT_CONFIG_GLOBAL", s.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(!merge.status.success());
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("projects/p/docs/a.md"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn renames_deletions_and_unicode_names_sync_exactly() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("projects/p/docs/old.md"), "x\n");
    write(&home.join("projects/p/docs/gone.md"), "y\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.git(
        &home,
        &["mv", "projects/p/docs/old.md", "projects/p/docs/new.md"],
    );
    std::fs::remove_file(home.join("projects/p/docs/gone.md")).unwrap();
    write(&home.join("projects/p/docs/café.md"), "z\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git_command()
        .args([
            "-c",
            "core.quotePath=false",
            "ls-tree",
            "-r",
            "--name-only",
            "main",
        ])
        .current_dir(s.root.join("store.git"))
        .output()
        .unwrap();
    let remote = String::from_utf8_lossy(&remote.stdout).to_string();
    assert!(remote.contains("projects/p/docs/new.md"), "{remote}");
    assert!(!remote.contains("old.md"), "{remote}");
    assert!(!remote.contains("gone.md"), "{remote}");
    assert!(remote.contains("projects/p/docs/café.md"), "{remote}");
}

#[test]
fn a_vault_added_after_a_no_vault_setup_is_synced() {
    let s = Sandbox::new();
    assert_ok(&s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--no-vault",
        ],
    ));
    s.setup("east");
    write(&s.a3t_home("east").join("vault/global/k/1.age"), "c\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let vault = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(vault.contains("global/k/1.age"));
}

#[test]
fn init_refuses_a_store_whose_clone_is_gone() {
    let s = Sandbox::new();
    s.setup("east");
    std::fs::remove_dir_all(s.a3t_home("east").join(".git")).unwrap();
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    let out = s.az("east", &repo, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ag setup"));
}

#[test]
fn a_link_in_a_subfolder_project_stays_out_of_git_status() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("mono", "[project]\nname = \"root\"\n");
    let sub = repo.join("tools");
    write(&sub.join("az.toml"), "[project]\nname = \"tools\"\n");
    s.git(&repo, &["add", "tools/az.toml"]);
    s.git(&repo, &["commit", "--quiet", "-m", "tools"]);
    assert_ok(&s.az("east", &sub, &["init"]));
    let status = s.git(&repo, &["status", "--porcelain"]);
    assert!(!status.contains("a3t"), "{status}");
}

#[test]
fn setup_accepts_its_own_clone_reached_through_a_symlinked_remote() {
    let s = Sandbox::new();
    std::os::unix::fs::symlink(s.root.join("store.git"), s.root.join("alias.git")).unwrap();
    let alias = s.root.join("alias.git").display().to_string();
    for _ in 0..2 {
        assert_ok(&s.az(
            "east",
            &s.root,
            &["setup", "--store-remote", &alias, "--no-vault"],
        ));
    }
}

#[test]
fn a_symlinked_global_ignore_file_is_used_as_it_is() {
    let s = Sandbox::new();
    let real = s.root.join("real-ignore");
    std::fs::write(&real, "/a3t\n").unwrap();
    std::os::unix::fs::symlink(&real, s.root.join("global-ignore")).unwrap();
    s.setup("east");
    assert_eq!(std::fs::read_to_string(&real).unwrap(), "/a3t\n");
}

#[test]
fn a_link_under_a_folder_with_glob_characters_stays_out_of_git_status() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("web", "[project]\nname = \"web\"\n");
    let sub = repo.join("routes/[id]");
    write(&sub.join("az.toml"), "[project]\nname = \"route\"\n");
    s.git(&repo, &["add", "routes"]);
    s.git(&repo, &["commit", "--quiet", "-m", "route"]);
    assert_ok(&s.az("east", &sub, &["init"]));
    let status = s.git(&repo, &["status", "--porcelain"]);
    assert!(!status.contains("a3t"), "{status}");
}

#[test]
fn setup_resolves_a_relative_origin_from_the_clone_not_from_the_caller() {
    let s = Sandbox::new();
    assert_ok(&s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--no-vault",
        ],
    ));
    git(
        &s.root.join("home"),
        &[
            "init",
            "--quiet",
            "--bare",
            "--initial-branch=main",
            "store.git",
        ],
    );
    s.git(
        &s.a3t_home("east"),
        &["remote", "set-url", "origin", "../store.git"],
    );
    let caller = s.root.join("caller");
    std::fs::create_dir_all(&caller).unwrap();
    let out = s.az(
        "east",
        &caller,
        &["setup", "--store-remote", "../store.git", "--no-vault"],
    );
    assert!(!out.status.success(), "the wrong origin was accepted");
    assert!(stderr(&out).contains("expected"));
}

#[test]
fn setup_never_overwrites_a_broken_config_and_keeps_unknown_keys() {
    let s = Sandbox::new();
    s.setup("east");
    let config = s.a3t_home("east").join("config.toml");
    std::fs::write(&config, "machine = \"custom\"\n[remotes\n").unwrap();
    let out = s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--vault-remote",
            &s.remote("vault.git"),
        ],
    );
    assert!(!out.status.success());
    assert_eq!(
        std::fs::read_to_string(&config).unwrap(),
        "machine = \"custom\"\n[remotes\n"
    );

    std::fs::write(
        &config,
        format!(
            "machine = \"custom\"\n\n[remotes]\nstore = \"{}\"\n\n[local]\nnote = \"keep\"\n",
            s.root.join("store.git").canonicalize().unwrap().display()
        ),
    )
    .unwrap();
    s.setup("east");
    let text = std::fs::read_to_string(&config).unwrap();
    assert!(text.contains("machine = \"custom\""), "{text}");
    assert!(text.contains("note = \"keep\""), "{text}");
    assert!(text.contains("vault = "), "{text}");
}

#[test]
fn setup_tells_apart_two_missing_relative_origins() {
    let s = Sandbox::new();
    assert_ok(&s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--no-vault",
        ],
    ));
    s.git(
        &s.a3t_home("east"),
        &["remote", "set-url", "origin", "../missing.git"],
    );
    let caller = s.root.join("caller");
    std::fs::create_dir_all(&caller).unwrap();
    let out = s.az(
        "east",
        &caller,
        &["setup", "--store-remote", "../missing.git", "--no-vault"],
    );
    assert!(
        !out.status.success(),
        "two different missing remotes were taken as one"
    );
    assert!(stderr(&out).contains("expected"));
}

// The hook stages a foreign file right after sync stages its own paths,
// as another process could between sync's check and its commit.
#[test]
fn sync_commits_only_its_own_paths_when_a_foreign_file_is_staged_late() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("notes.txt"), "private\n");
    let hook = home.join(".git/hooks/post-index-change");
    write(
        &hook,
        "#!/bin/sh\nif [ ! -f .git/late-done ] && ! git diff --cached --quiet -- projects; then touch .git/late-done; git add notes.txt; fi\n",
    );
    std::fs::set_permissions(&hook, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    write(&home.join("projects/p/docs/a.md"), "ours\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert!(home.join(".git/late-done").exists(), "the hook ran");
    let tree = s.git(&home, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert!(tree.contains("projects/p/docs/a.md"), "{tree}");
    assert!(!tree.contains("notes.txt"), "{tree}");
    assert_eq!(
        s.git(&home, &["diff", "--cached", "--name-only"]),
        "notes.txt"
    );
}

#[test]
fn sync_refuses_an_incoming_symlink_in_a_docs_folder() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    std::os::unix::fs::symlink("/etc/hosts", east.join("projects/p/docs/b.md")).unwrap();
    s.git(&east, &["add", "projects/p/docs/b.md"]);
    s.git(&east, &["commit", "--quiet", "-m", "by hand"]);
    s.git(&east, &["push", "--quiet", "origin", "main"]);
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("projects/p/docs/b.md"),
        "{}",
        stderr(&out)
    );
    assert!(std::fs::symlink_metadata(west.join("projects/p/docs/b.md")).is_err());
}

#[test]
fn sync_never_pushes_a_symlink_in_user_docs() {
    let s = Sandbox::new();
    s.setup("east");
    let east = s.a3t_home("east");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    std::fs::create_dir_all(east.join("user/docs")).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", east.join("user/docs/h.md")).unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("user/docs/h.md"), "{}", stderr(&out));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(!remote.contains("user/"), "{remote}");
}

#[test]
fn sync_refuses_an_incoming_symlink_whose_folder_differs_only_in_case() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let target = s.root.join("link-target");
    write(&target, "/etc/hosts");
    let blob = s.git(&east, &["hash-object", "-w", target.to_str().unwrap()]);
    let entry = format!("120000,{},Projects/p/docs/b.md", blob.trim());
    s.git(&east, &["update-index", "--add", "--cacheinfo", &entry]);
    s.git(&east, &["commit", "--quiet", "-m", "by hand"]);
    s.git(&east, &["push", "--quiet", "origin", "main"]);
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("Projects/p/docs/b.md"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn sync_never_pushes_a_symlink_that_a_rebase_brings_back() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    s.git(&east, &["checkout", "--quiet", "-b", "topic"]);
    std::os::unix::fs::symlink("/etc/hosts", east.join("projects/p/docs/l.md")).unwrap();
    s.git(&east, &["add", "projects/p/docs/l.md"]);
    s.git(&east, &["commit", "--quiet", "-m", "link"]);
    s.git(&east, &["checkout", "--quiet", "main"]);
    s.git(
        &east,
        &["merge", "--quiet", "--no-ff", "--no-commit", "topic"],
    );
    s.git(&east, &["rm", "--quiet", "-f", "projects/p/docs/l.md"]);
    s.git(
        &east,
        &["commit", "--quiet", "-m", "merge without the link"],
    );
    write(&west.join("projects/p/docs/b.md"), "b\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("projects/p/docs/l.md"),
        "{}",
        stderr(&out)
    );
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(!remote.contains("l.md"), "{remote}");
}

#[test]
fn sync_drops_a_commit_that_the_remote_withdrew() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&east.join("projects/p/docs/w.md"), "withdrawn\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    s.git(&east, &["reset", "--quiet", "--hard", "HEAD~1"]);
    s.git(&east, &["push", "--quiet", "--force", "origin", "main"]);
    write(&west.join("projects/p/docs/c.md"), "c\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/p/docs/c.md"), "{remote}");
    assert!(!remote.contains("w.md"), "{remote}");
}

#[test]
fn sync_refuses_an_incoming_symlink_anywhere_in_the_store() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let target = s.root.join("link-target");
    write(&target, "/etc/hosts");
    let blob = s.git(&east, &["hash-object", "-w", target.to_str().unwrap()]);
    let entry = format!("120000,{},project\u{17f}/p/docs/b.md", blob.trim());
    s.git(&east, &["update-index", "--add", "--cacheinfo", &entry]);
    s.git(&east, &["commit", "--quiet", "-m", "by hand"]);
    s.git(&east, &["push", "--quiet", "origin", "main"]);
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("p/docs/b.md"), "{}", stderr(&out));
}

#[test]
fn sync_keeps_a_revert_when_the_tracking_ref_lost_the_reverted_commit() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let before = s.git(&west, &["rev-parse", "HEAD"]);
    write(&west.join("projects/p/docs/x.md"), "x\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.git(&east, &["revert", "--no-edit", "HEAD"]);
    s.git(&east, &["push", "--quiet", "origin", "main"]);
    s.git(&west, &["update-ref", "-d", "refs/remotes/origin/main"]);
    s.git(
        &west,
        &["update-ref", "refs/remotes/origin/main", before.trim()],
    );
    write(&west.join("projects/p/docs/c.md"), "c\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/p/docs/c.md"), "{remote}");
    assert!(!remote.contains("x.md"), "{remote}");
}

#[test]
fn a_clone_with_no_commits_takes_the_remote_tip() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    std::fs::remove_file(west.join(".gitignore")).unwrap();
    assert_eq!(s.git(&west, &["rev-list", "--all"]).trim(), "");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_eq!(
        s.git(&west, &["rev-parse", "HEAD"]),
        s.git(&east, &["rev-parse", "HEAD"])
    );
    assert!(west.join("projects/p/docs/a.md").is_file());
}

#[test]
fn sync_drops_a_withdrawn_commit_when_the_remote_restarts_from_a_new_root() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&east.join("projects/p/docs/w.md"), "withdrawn\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    s.git(&east, &["checkout", "--quiet", "--orphan", "fresh"]);
    s.git(&east, &["rm", "-r", "--quiet", "--cached", "projects"]);
    std::fs::remove_file(east.join("projects/p/docs/w.md")).unwrap();
    s.git(&east, &["commit", "--quiet", "-m", "new root"]);
    s.git(
        &east,
        &["push", "--quiet", "--force", "origin", "fresh:main"],
    );
    write(&west.join("projects/p/docs/c.md"), "c\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/p/docs/c.md"), "{remote}");
    assert!(!remote.contains("w.md"), "{remote}");
}

#[test]
fn sync_refuses_an_incoming_submodule() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let head = s.git(&east, &["rev-parse", "HEAD"]);
    let entry = format!("160000,{},projects/p/docs/sub", head.trim());
    s.git(&east, &["update-index", "--add", "--cacheinfo", &entry]);
    s.git(&east, &["commit", "--quiet", "-m", "by hand"]);
    s.git(&east, &["push", "--quiet", "origin", "main"]);
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("projects/p/docs/sub"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn an_inherited_git_dir_never_redirects_the_store() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let decoy = s.root.join("decoy");
    std::fs::create_dir_all(&decoy).unwrap();
    s.git(&decoy, &["init", "-q", "-b", "main"]);
    write(
        &home.join("projects/myapp/docs/plan-x.md"),
        "---\ntitle: x\n---\n\nx\n",
    );
    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "alpha", &s.root, &["sync"])
        .env("GIT_DIR", decoy.join(".git"))
        .output()
        .unwrap();
    assert_ok(&out);
    let decoy_head = git_command()
        .args([
            "-C",
            &decoy.display().to_string(),
            "rev-parse",
            "--verify",
            "--quiet",
            "HEAD",
        ])
        .output()
        .unwrap();
    assert!(!decoy_head.status.success(), "the decoy repo got a commit");
    let paths = s.git(&home, &["log", "--name-only", "--format="]);
    assert!(paths.contains("projects/myapp/docs/plan-x.md"), "{paths}");
}

#[test]
fn a_project_name_the_store_cannot_serve_is_refused_at_init() {
    let s = Sandbox::new();
    s.setup("alpha");
    let wide = s.repo("wide", "[project]\nname = \"Field Notes\"\n");
    let out = s.az("alpha", &wide, &["init"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("letters, digits"), "{}", stderr(&out));
    assert!(!s.a3t_home("alpha").join("projects/Field Notes").exists());
    let plain = s.repo("plain", "[project]\nname = \"my-app_2.0\"\n");
    assert_ok(&s.az("alpha", &plain, &["init"]));
}

#[test]
fn url_prints_a_doc_address_once_setup_names_the_web_view() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    let doc = s
        .a3t_home("east")
        .join("projects/demo/docs/plan-x/index.md");
    write(&doc, "---\ntitle: x\n---\n\nx\n");
    let missing = s.az("east", &repo, &["url", "plan-x"]);
    assert!(!missing.status.success());
    assert!(stderr(&missing).contains("web_url"), "{}", stderr(&missing));

    let bad = s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--vault-remote",
            &s.remote("vault.git"),
            "--web-url",
            "a3t.example",
        ],
    );
    assert!(!bad.status.success());
    assert_ok(&s.az(
        "east",
        &s.root,
        &[
            "setup",
            "--store-remote",
            &s.remote("store.git"),
            "--vault-remote",
            &s.remote("vault.git"),
            "--web-url",
            "https://a3t.example/",
        ],
    ));
    let url = s.az("east", &repo, &["url", "plan-x"]);
    assert_ok(&url);
    assert_eq!(
        stdout(&url).trim(),
        "https://a3t.example/p/demo/docs/plan-x"
    );
    assert!(
        !s.az("east", &repo, &["url", "no-such-doc"])
            .status
            .success()
    );

    let user = s.a3t_home("east").join("user/docs/handoff/index.md");
    std::fs::create_dir_all(user.parent().unwrap()).unwrap();
    std::fs::write(&user, "x\n").unwrap();
    let url = s.az("east", &repo, &["url", "--user", "handoff"]);
    assert_eq!(stdout(&url).trim(), "https://a3t.example/u/docs/handoff");
}

#[test]
fn review_returns_a_sent_round_until_an_agent_answers_it() {
    let s = Sandbox::new();
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    let docs = s.a3t_home("east").join("projects/demo/docs");
    let plan = |status: &str| {
        write(
            &docs.join("plan-x/index.md"),
            &format!("---\ntitle: x\nstatus: {status}\n---\n\nx\n"),
        )
    };
    plan("awaiting_approval");
    let events = docs.join("plan-x/comments");
    write(
        &events.join("c-20261204T090000000-a.json"),
        r#"{"kind":"comment","id":"c-20261204T090000000-a","at":"20261204T090000.000Z","author":"sam","quote":"step 2","body":"tighten step 2"}"#,
    );
    let wait = |timeout: &str| {
        s.az(
            "east",
            &repo,
            &["review", "plan-x", "--poll", "1", "--timeout", timeout],
        )
    };
    let quiet = wait("1");
    assert_ok(&quiet);
    assert!(stdout(&quiet).contains("timed out"), "{}", stdout(&quiet));

    write(
        &events.join("s-20261204T090100000-a.json"),
        r#"{"kind":"round","id":"s-20261204T090100000-a","at":"20261204T090100.000Z","author":"sam","comments":["c-20261204T090000000-a"],"blob":"0123"}"#,
    );
    let round = wait("10");
    assert_ok(&round);
    let text = stdout(&round);
    assert!(text.contains("round s-20261204T090100000-a"), "{text}");
    assert!(
        text.contains("tighten step 2") && text.contains("ag review plan-x --done"),
        "{text}"
    );

    assert_ok(&s.az("east", &repo, &["review", "plan-x", "--done"]));
    assert!(
        !s.az("east", &repo, &["review", "plan-x", "--done"])
            .status
            .success()
    );
    assert!(stdout(&wait("1")).contains("timed out"));

    write(
        &events.join("s-20261204T090200000-b.json"),
        r#"{"kind":"round","id":"s-20261204T090200000-b","at":"20261204T090200.000Z","author":"sam","comments":["c-20261204T090000000-a"],"blob":"0123"}"#,
    );
    write(
        &events.join("s-20261204T090300000-c.json"),
        r#"{"kind":"round","id":"../../escape","at":"20261204T090300.000Z","author":"sam","comments":[],"blob":"0123"}"#,
    );
    plan("implementing");
    let ended = wait("10");
    assert_ok(&ended);
    assert!(
        stdout(&ended).contains("ended: status implementing"),
        "{}",
        stdout(&ended)
    );
}

fn plan_in_review(s: &Sandbox) -> PathBuf {
    s.setup("east");
    let repo = s.repo("work", "[project]\nname = \"demo\"\n");
    assert_ok(&s.az("east", &repo, &["init"]));
    write(
        &s.a3t_home("east")
            .join("projects/demo/docs/plan-x/index.md"),
        "---\ntitle: x\nstatus: awaiting_approval\n---\n\nx\n",
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    repo
}

fn review_command(s: &Sandbox, repo: &Path, bin: &Path, timeout: &str) -> std::process::Command {
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "east",
        repo,
        &["review", "plan-x", "--poll", "1", "--timeout", timeout],
    );
    cmd.env("PATH", path_with(bin))
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    cmd
}

fn logged(log: &Path) -> Vec<String> {
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

// The time a sync takes varies a lot under a loaded test run, so a test
// waits for a count of network commands, never for a time.
fn until_logged(log: &Path, count: usize) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while logged(log).len() < count {
        if std::time::Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    true
}

#[test]
fn a_review_wait_on_a_quiet_remote_asks_only_for_the_tip_after_its_first_sync() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    // The hand-off record of the first wait goes out with its first sync, so
    // a wait with no new record has nothing to send.
    assert_ok(&s.az(
        "east",
        &repo,
        &["review", "plan-x", "--poll", "1", "--timeout", "0"],
    ));
    let (bin, log) = counting_git(&s);
    let mut child = review_command(&s, &repo, &bin, "120").spawn().unwrap();
    let polled = until_logged(&log, 4);
    child.kill().unwrap();
    child.wait().unwrap();
    let seen = logged(&log);
    assert!(polled, "{seen:?}");
    assert_eq!(seen[..2], ["fetch", "fetch"], "{seen:?}");
    assert!(seen[2..].iter().all(|c| c == "ls-remote"), "{seen:?}");
}

#[test]
fn a_review_wait_syncs_and_returns_a_round_that_another_machine_pushed() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    s.setup("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let (bin, log) = counting_git(&s);
    let mut child = review_command(&s, &repo, &bin, "60").spawn().unwrap();
    if !until_logged(&log, 3) {
        child.kill().unwrap();
        panic!("{:?}", logged(&log));
    }

    let events = s
        .a3t_home("west")
        .join("projects/demo/docs/plan-x/comments");
    write(
        &events.join("c-20261204T090000000-a.json"),
        r#"{"kind":"comment","id":"c-20261204T090000000-a","at":"20261204T090000.000Z","author":"sam","quote":"x","body":"tighten step 2"}"#,
    );
    write(
        &events.join("s-20261204T090100000-a.json"),
        r#"{"kind":"round","id":"s-20261204T090100000-a","at":"20261204T090100.000Z","author":"sam","comments":["c-20261204T090000000-a"],"blob":"0123"}"#,
    );
    assert_ok(&s.az("west", &s.root, &["sync"]));

    let out = child.wait_with_output().unwrap();
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("round s-20261204T090100000-a"), "{text}");
    assert!(text.contains("tighten step 2"), "{text}");
    let seen = logged(&log);
    let asked = seen.iter().position(|c| c == "ls-remote");
    assert!(
        asked.is_some_and(|at| seen[at..].iter().any(|c| c == "fetch")),
        "{seen:?}"
    );
}

#[test]
fn a_review_wait_syncs_when_its_look_at_the_remote_tip_fails() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    s.setup("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let log = s.root.join("network.log");
    let bin = git_in_front(
        &s,
        "no-ls-remote-bin",
        &format!(
            "for a in \"$@\"; do case \"$a\" in\n\
             ls-remote) echo ls-remote >> '{log}'; exit 1;;\n\
             fetch|push) echo \"$a\" >> '{log}'; break;;\n\
             esac; done",
            log = log.display(),
        ),
    );
    let child = review_command(&s, &repo, &bin, "20").spawn().unwrap();
    let probed = until_logged(&log, 3);
    write_round(
        &s.a3t_home("west")
            .join("projects/demo/docs/plan-x/comments"),
    );
    assert_ok(&s.az("west", &s.root, &["sync"]));

    let out = child.wait_with_output().unwrap();
    let seen = logged(&log);
    assert!(probed && seen[2] == "ls-remote", "{seen:?}");
    assert_ok(&out);
    let text = stdout(&out);
    assert!(text.contains("round s-20261204T090100000-a"), "{text}");
    assert!(!stderr(&out).contains("ls-remote"), "{}", stderr(&out));
}

#[test]
fn a_review_wait_sends_a_commit_whose_push_failed_while_the_remote_stayed() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    let closed = s.root.join("closed");
    write(&closed, "");
    let hook = s.root.join("store.git/hooks/pre-receive");
    write(
        &hook,
        &format!("#!/bin/sh\n! [ -e '{}' ]\n", closed.display()),
    );
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(
        &s.a3t_home("east").join("projects/demo/docs/note/index.md"),
        "note\n",
    );
    let (bin, log) = counting_git(&s);
    let mut child = review_command(&s, &repo, &bin, "120").spawn().unwrap();
    // The push with a lease and the push after the fetch both fail, and
    // each failure asks the remote for its tip.
    let failed = until_logged(&log, 5);
    std::fs::remove_file(&closed).unwrap();
    let sent = || {
        git(
            &s.root.join("store.git"),
            &["ls-tree", "-r", "--name-only", "main"],
        )
        .contains("projects/demo/docs/note/index.md")
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while !sent() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    child.kill().unwrap();
    child.wait().unwrap();
    let seen = logged(&log);
    assert!(failed, "{seen:?}");
    assert_eq!(
        seen[..5],
        ["push", "ls-remote", "fetch", "push", "ls-remote"],
        "{seen:?}"
    );
    assert!(sent(), "{seen:?}");
}

fn write_round(events: &Path) {
    write(
        &events.join("c-20261204T090000000-a.json"),
        r#"{"kind":"comment","id":"c-20261204T090000000-a","at":"20261204T090000.000Z","author":"sam","quote":"x","body":"tighten step 2"}"#,
    );
    write(
        &events.join("s-20261204T090100000-a.json"),
        r#"{"kind":"round","id":"s-20261204T090100000-a","at":"20261204T090100.000Z","author":"sam","comments":["c-20261204T090000000-a"],"blob":"0123"}"#,
    );
}

#[test]
fn a_review_wait_does_not_read_a_round_while_another_run_holds_the_sync_lock() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    let home = s.a3t_home("east");
    let events = home.join("projects/demo/docs/plan-x/comments");
    write_round(&events);
    assert_ok(&s.az("east", &repo, &["review", "plan-x", "--done"]));
    let answer = std::fs::read_dir(&events)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.to_string_lossy().contains(".answer."))
        .unwrap();
    let aside = s.root.join("answer-aside");
    let (bin, log) = counting_git(&s);
    let mut child = review_command(&s, &repo, &bin, "120").spawn().unwrap();
    let started = until_logged(&log, 1);
    // A sync halfway through a rebase holds the turn and lacks the answer.
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(home.join(".git/a3t-sync.lock"))
        .unwrap();
    held.lock().unwrap();
    std::fs::rename(&answer, &aside).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while logged(&log).len() < 5
        && child.try_wait().unwrap().is_none()
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let running = child.try_wait().unwrap().is_none();
    std::fs::rename(&aside, &answer).unwrap();
    held.unlock().unwrap();
    if running {
        child.kill().unwrap();
    }
    let out = child.wait_with_output().unwrap();
    assert!(running, "{}", stdout(&out));
    let seen = logged(&log);
    assert!(started && seen.len() >= 5, "{seen:?}");
}

#[test]
fn a_review_wait_does_not_read_a_round_that_a_squash_merge_in_conflict_brings() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    let home = s.a3t_home("east");
    let start = s.git(&home, &["rev-parse", "HEAD"]);
    s.git(&home, &["switch", "-q", "-c", "other", &start]);
    write_round(&home.join("projects/demo/docs/plan-x/comments"));
    write(&home.join("user/docs/f/index.md"), "other\n");
    s.git(&home, &["add", "projects", "user"]);
    s.git(&home, &["commit", "-q", "-m", "other"]);
    s.git(&home, &["switch", "-q", "main"]);
    write(&home.join("user/docs/f/index.md"), "east\n");
    s.git(&home, &["add", "user/docs/f/index.md"]);
    s.git(&home, &["commit", "-q", "-m", "east"]);
    let stopped = git_command()
        .current_dir(&home)
        .env("GIT_CONFIG_GLOBAL", s.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["merge", "--squash", "other"])
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    assert!(!home.join(".git/MERGE_HEAD").exists());
    assert!(
        home.join("projects/demo/docs/plan-x/comments/s-20261204T090100000-a.json")
            .exists()
    );

    let out = s.az(
        "east",
        &repo,
        &["review", "plan-x", "--poll", "1", "--timeout", "2"],
    );
    assert_ok(&out);
    assert!(stdout(&out).contains("timed out"), "{}", stdout(&out));
}

#[test]
fn a_review_wait_does_not_read_a_round_while_a_rebase_is_halfway() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    let home = s.a3t_home("east");
    let start = s.git(&home, &["rev-parse", "HEAD"]);
    let events = home.join("projects/demo/docs/plan-x/comments");
    write_round(&events);
    write(&home.join("user/docs/f/index.md"), "east\n");
    s.git(&home, &["add", "projects", "user"]);
    s.git(&home, &["commit", "-q", "-m", "round"]);
    assert_ok(&s.az("east", &repo, &["review", "plan-x", "--done"]));

    s.git(&home, &["switch", "-q", "-c", "other", &start]);
    write(&home.join("user/docs/f/index.md"), "other\n");
    s.git(&home, &["add", "user/docs/f/index.md"]);
    s.git(&home, &["commit", "-q", "-m", "other"]);
    s.git(&home, &["switch", "-q", "main"]);
    let stopped = git_command()
        .current_dir(&home)
        .env("GIT_CONFIG_GLOBAL", s.root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .args(["rebase", "--quiet", "--onto", "other", &start, "main"])
        .output()
        .unwrap();
    assert!(!stopped.status.success());
    assert!(events.join("s-20261204T090100000-a.json").exists());

    let out = s.az(
        "east",
        &repo,
        &["review", "plan-x", "--poll", "1", "--timeout", "2"],
    );
    assert_ok(&out);
    assert!(stdout(&out).contains("timed out"), "{}", stdout(&out));
}

// `ls-remote` matches the end of a ref name, so this branch is listed
// first for a pattern of `refs/heads/main`.
fn put_decoy_branch(remote: &Path) {
    let empty = git(remote, &["hash-object", "-t", "tree", "/dev/null"]);
    let decoy = git(remote, &["commit-tree", empty.trim(), "-m", "decoy"]);
    git(
        remote,
        &[
            "update-ref",
            "refs/heads/archive/refs/heads/main",
            decoy.trim(),
        ],
    );
}

#[test]
fn a_review_wait_reads_the_tip_of_its_own_branch_and_no_branch_with_the_same_end() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    put_decoy_branch(&s.root.join("store.git"));
    let (bin, log) = counting_git(&s);
    let mut child = review_command(&s, &repo, &bin, "120").spawn().unwrap();
    let polled = until_logged(&log, 4);
    child.kill().unwrap();
    child.wait().unwrap();
    let seen = logged(&log);
    assert!(polled, "{seen:?}");
    assert!(seen[2..].iter().all(|c| c == "ls-remote"), "{seen:?}");
}

#[test]
fn a_review_wait_on_a_quiet_remote_does_not_wait_for_the_sync_lock() {
    let s = Sandbox::new();
    let repo = plan_in_review(&s);
    let (bin, log) = counting_git(&s);
    let mut child = review_command(&s, &repo, &bin, "120").spawn().unwrap();
    // The first fetch runs inside the first sync, so the wait holds the
    // lock by then, and the test takes it as soon as that sync ends.
    let started = until_logged(&log, 1);
    let held = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(s.a3t_home("east").join(".git/a3t-sync.lock"))
        .unwrap();
    held.lock().unwrap();
    let polled = until_logged(&log, 4);
    child.kill().unwrap();
    child.wait().unwrap();
    held.unlock().unwrap();
    let seen = logged(&log);
    assert!(started && polled, "the wait stopped on the lock: {seen:?}");
    assert!(seen[2..].iter().all(|c| c == "ls-remote"), "{seen:?}");
}

#[test]
fn setup_with_only_a_web_url_keeps_the_configured_remotes() {
    let s = Sandbox::new();
    s.setup("east");
    let config = s.a3t_home("east").join("config.toml");
    let before = std::fs::read_to_string(&config).unwrap();
    assert!(
        !s.az(
            "east",
            &s.root,
            &["setup", "--web-url-here", "https://a3t.example:bad"]
        )
        .status
        .success()
    );
    assert_ok(&s.az(
        "east",
        &s.root,
        &["setup", "--web-url-here", "https://a3t.example:8443"],
    ));
    let after = std::fs::read_to_string(&config).unwrap();
    assert_eq!(
        after.replace("web_url = \"https://a3t.example:8443\"\n", ""),
        before
    );
}

fn user_settings(s: &Sandbox, machine: &str) -> String {
    std::fs::read_to_string(s.config_dir(machine).join("config.toml")).unwrap_or_default()
}

#[test]
fn setup_keeps_the_worktree_settings_of_the_user() {
    let s = Sandbox::new();
    s.setup("alpha");
    let path = s.config_dir("alpha").join("config.toml");
    let text = std::fs::read_to_string(&path).unwrap();
    std::fs::write(&path, format!("{text}\n[wt]\nhead_length = 12\n")).unwrap();
    assert_ok(&s.az("alpha", &s.root, &["setup", "--owner", "kim"]));
    let after = user_settings(&s, "alpha");
    assert!(after.contains("name = \"kim\""), "{after}");
    assert!(after.contains("[wt]\nhead_length = 12"), "{after}");
}

#[test]
fn a_new_worktree_of_a_project_links_the_store() {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("proj", "[project]\nname = \"proj\"\nstore = \"a3t\"\n");
    s.git(&repo, &["add", "az.toml"]);
    s.git(&repo, &["commit", "--quiet", "-m", "project"]);
    let place = s.root.join("trees");
    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &repo,
            &["wt", "add", "topic", "--format", "json"],
        )
        .env("A3T_WT_PATH", format!("{}/{{name}}", place.display()))
        .output()
        .unwrap();
    assert_ok(&out);
    let value: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(value["data"]["linked"][0], "./a3t", "{value}");
    assert_eq!(value["data"]["warnings"], serde_json::json!([]), "{value}");
    let link = std::fs::read_link(place.join("topic/a3t")).unwrap();
    assert_eq!(link, s.a3t_home("alpha").join("projects/proj"));
}

#[test]
fn a_first_setup_needs_the_remotes_of_the_user() {
    let s = Sandbox::new();
    let store = s.remote("store.git");
    for args in [
        vec!["setup"],
        vec!["setup", "--store-remote", &store],
        vec!["setup", "--no-vault"],
    ] {
        let out = s.az("alpha", &s.root, &args);
        assert!(!out.status.success(), "{args:?}");
        assert!(stderr(&out).contains("--store-remote <url>"), "{args:?}");
        assert!(
            !s.a3t_home("alpha").join("config.toml").exists(),
            "{args:?}"
        );
    }
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["setup", "--store-remote", &store, "--no-vault"],
    ));
    // A machine that is set up keeps its remotes with no flag.
    assert_ok(&s.az("alpha", &s.root, &["setup"]));
    assert_eq!(user_settings(&s, "alpha"), "");
}

#[test]
fn setup_writes_one_user_setting_and_keeps_the_others() {
    let s = Sandbox::new();
    s.setup("alpha");
    let first = user_settings(&s, "alpha");
    assert!(first.contains("name = \"sam\""), "{first}");
    assert!(first.contains("namespace = \"acme\""), "{first}");

    assert_ok(&s.az("alpha", &s.root, &["setup", "--owner", "kim"]));
    let second = user_settings(&s, "alpha");
    assert!(second.contains("name = \"kim\""), "{second}");
    assert!(second.contains("namespace = \"acme\""), "{second}");
    assert!(second.contains("token = \"HUB_TOKEN\""), "{second}");

    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["setup", "--hub-endpoint", "https://hub.example"],
    ));
    let third = user_settings(&s, "alpha");
    assert!(third.contains("name = \"kim\""), "{third}");
    assert!(
        third.contains("endpoint = \"https://hub.example\""),
        "{third}"
    );
}

#[test]
fn an_owner_name_cannot_look_like_an_agent() {
    let s = Sandbox::new();
    s.setup("alpha");
    let before = user_settings(&s, "alpha");
    for name in ["agent@alpha", "", " sam"] {
        let out = s.az("alpha", &s.root, &["setup", "--owner", name]);
        assert!(!out.status.success(), "{name:?}");
        assert_eq!(user_settings(&s, "alpha"), before, "{name:?}");
    }
}

fn counted_sync(s: &Sandbox, machine: &str, bin: &Path, before_push: Option<&Path>) -> Output {
    let path = std::env::join_paths(
        std::iter::once(bin.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), machine, &s.root, &["sync"]);
    cmd.env("PATH", path);
    if let Some(script) = before_push {
        cmd.env("BEFORE_FIRST_PUSH", script);
    }
    cmd.output().unwrap()
}

fn network_commands(log: &Path) -> Vec<String> {
    let text = std::fs::read_to_string(log).unwrap_or_default();
    let _ = std::fs::remove_file(log);
    text.lines().map(str::to_string).collect()
}

#[test]
fn a_sync_with_nothing_new_opens_one_connection_per_repo() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let (bin, log) = counting_git(&s);
    let out = counted_sync(&s, "east", &bin, None);
    assert_ok(&out);
    assert_eq!(
        network_commands(&log),
        ["fetch", "fetch"],
        "{}",
        stdout(&out)
    );
}

#[test]
fn a_sync_with_a_new_doc_pushes_the_store_with_no_fetch_and_the_next_sync_fetches() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    let (bin, log) = counting_git(&s);
    assert_ok(&counted_sync(&s, "east", &bin, None));
    let mut seen = network_commands(&log);
    seen.sort();
    assert_eq!(seen, ["fetch", "push"]);
    assert_ok(&counted_sync(&s, "east", &bin, None));
    assert_eq!(network_commands(&log), ["fetch", "fetch"]);
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/plan.md"), "{remote}");
}

#[test]
fn a_commit_that_replaces_the_one_of_the_sync_never_leaves_with_no_fetch() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    let bin = s.root.join("swap-bin");
    let seen = s.root.join("swap.log");
    let script = format!(
        "#!/bin/sh\nreal='{real}'\nfor a in \"$@\"; do case \"$a\" in fetch|push) echo \"$*\" >> '{seen}'; break;; commit) \"$real\" \"$@\" || exit $?; \"$real\" -C \"$2\" reset -q --soft HEAD~1 && \"$real\" -C \"$2\" commit -q -m other; exit $?;; esac; done\nexec \"$real\" \"$@\"\n",
        seen = seen.display(),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());
    let seen = std::fs::read_to_string(&seen).unwrap();
    let other = git(&s.a3t_home("east"), &["rev-parse", "HEAD"]);
    let leased: Vec<&str> = seen
        .lines()
        .filter(|l| l.contains("force-with-lease"))
        .collect();
    assert!(!leased.iter().any(|l| l.contains(other.trim())), "{seen}");
}

#[test]
fn a_branch_name_that_looks_like_a_commit_id_does_not_choose_the_commit_to_push() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/first.md"), "first\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let other = s.git(
        &home,
        &["commit-tree", "HEAD^{tree}", "-p", "HEAD", "-m", "other"],
    );
    let other = other.trim();
    let branch = format!("{}]z", &other[..7]);
    s.git(&home, &["checkout", "-q", "-b", &branch]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&home.join("user/docs/plan.md"), "plan\n");

    let bin = s.root.join("seen-bin");
    let seen = s.root.join("seen.log");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in fetch|push) echo \"$*\" >> '{seen}'; break;; esac; done\nexec '{real}' \"$@\"\n",
        seen = seen.display(),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());

    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(!seen.contains(&format!("{other}:")), "{seen}");
    let made = s.git(&home, &["rev-parse", "HEAD"]);
    assert!(seen.contains(&format!("{}:", made.trim())), "{seen}");
}

fn git_in_front(s: &Sandbox, name: &str, body: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let bin = s.root.join(name);
    let script = format!(
        "#!/bin/sh\nreal='{real}'\n{body}\nexec \"$real\" \"$@\"\n",
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

#[test]
fn a_branch_switched_right_after_the_commit_gets_no_commit_of_the_other_branch() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/first.md"), "first\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let first = s.git(&home, &["rev-parse", "HEAD"]);
    s.git(&home, &["branch", "release"]);
    let remote = s.root.join("store.git");
    git(&remote, &["update-ref", "refs/heads/release", first.trim()]);
    write(&home.join("user/docs/plan.md"), "plan\n");

    let bin = git_in_front(
        &s,
        "switch-bin",
        "for a in \"$@\"; do if [ \"$a\" = commit ]; then \"$real\" \"$@\" || exit $?; \"$real\" -C \"$2\" checkout -q release; exit $?; fi; done",
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());
    assert_eq!(git(&remote, &["rev-parse", "release"]), first);
}

#[test]
fn a_clone_with_another_fetch_layout_never_pushes_before_it_fetched() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    s.git(
        &home,
        &[
            "config",
            "remote.origin.fetch",
            "+refs/heads/*:refs/remotes/elsewhere/*",
        ],
    );
    write(&home.join("user/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&home.join("user/docs/b.md"), "b\n");
    let seen = s.root.join("layout.log");
    let bin = git_in_front(
        &s,
        "layout-bin",
        &format!(
            "for a in \"$@\"; do case \"$a\" in fetch|push) echo \"$*\" >> '{}'; break;; esac; done",
            seen.display()
        ),
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());
    let seen = std::fs::read_to_string(&seen).unwrap();
    assert!(seen.contains(" push "), "{seen}");
    assert!(!seen.contains("force-with-lease"), "{seen}");
}

#[test]
fn a_rewind_by_hand_right_after_the_push_makes_the_next_sync_fetch() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let first = s.git(&home, &["rev-parse", "HEAD"]);
    write(&home.join("user/docs/plan.md"), "plan\n");
    let bin = git_in_front(
        &s,
        "rewind-bin",
        "for a in \"$@\"; do if [ \"$a\" = push ]; then case \"$*\" in *'/vault '*) ;; *) \"$real\" \"$@\"; status=$?; \"$real\" -C \"$2\" push --quiet --force origin HEAD~1:refs/heads/main; exit $status;; esac; break; fi; done",
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());
    assert_eq!(
        s.git(&home, &["rev-parse", "refs/remotes/origin/main"]),
        first
    );
    assert_eq!(
        s.git(&home, &["rev-parse", "refs/worktree/a3t/seen"]),
        first
    );

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        git(&s.root.join("store.git"), &["rev-parse", "main"]),
        first
    );
    assert_eq!(s.git(&home, &["rev-parse", "HEAD"]), first);
}

#[test]
fn a_push_with_no_fetch_that_the_remote_refuses_takes_no_try_from_the_sync() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    write(&s.a3t_home("east").join("user/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&s.a3t_home("west").join("user/docs/west.md"), "west\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let other = s.root.join("other");
    s.git(
        &s.root,
        &["clone", "--quiet", &s.remote("store.git"), "other"],
    );
    let race = s.root.join("race.sh");
    write(
        &race,
        &format!(
            "cd '{}' && git pull --quiet && git commit --quiet --allow-empty -m race && git push --quiet\n",
            other.display()
        ),
    );
    write(&s.a3t_home("east").join("user/docs/east.md"), "east\n");

    let count = s.root.join("pushes");
    let bin = git_in_front(
        &s,
        "race-bin",
        &format!(
            "for a in \"$@\"; do if [ \"$a\" = push ]; then case \"$*\" in *'/vault '*) ;; *) echo x >> '{count}'; n=$(wc -l < '{count}'); if [ $n -eq 2 ] || [ $n -eq 3 ]; then (unset GIT_DIR; PATH=\"$(dirname \"$real\"):$PATH\" sh '{race}') || exit 9; fi;; esac; break; fi; done",
            count = count.display(),
            race = race.display(),
        ),
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/east.md"), "{remote}");
    assert_eq!(std::fs::read_to_string(&count).unwrap().lines().count(), 4);
}

#[test]
fn a_push_with_no_fetch_that_a_hook_refuses_is_tried_again_after_a_fetch() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.git(&home, &["update-ref", "-d", "refs/remotes/origin/main"]);
    let hook = home.join(".git/hooks/pre-push");
    write(
        &hook,
        "#!/bin/sh\ngit rev-parse --verify --quiet refs/remotes/origin/main >/dev/null\n",
    );
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(&home.join("user/docs/plan.md"), "plan\n");

    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/plan.md"), "{remote}");
}

#[test]
fn a_tracking_ref_that_moved_ahead_during_the_push_is_not_moved_back() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&home.join("user/docs/plan.md"), "plan\n");
    let later = s.root.join("later");
    let bin = git_in_front(
        &s,
        "ahead-bin",
        &format!(
            "for a in \"$@\"; do if [ \"$a\" = push ]; then case \"$*\" in *'/vault '*) ;; *) \"$real\" \"$@\"; status=$?; b=$(\"$real\" -C \"$2\" commit-tree 'HEAD^{{tree}}' -p HEAD -m later) && \"$real\" -C \"$2\" update-ref refs/remotes/origin/main \"$b\" && echo \"$b\" > '{later}'; exit $status;; esac; break; fi; done",
            later = later.display(),
        ),
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());
    assert_eq!(
        s.git(&home, &["rev-parse", "refs/remotes/origin/main"]),
        std::fs::read_to_string(&later).unwrap().trim()
    );
}

#[test]
fn a_commit_made_while_the_remote_was_ahead_still_reaches_the_remote() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&s.a3t_home("west").join("user/docs/west.md"), "west\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&s.a3t_home("east").join("user/docs/east.md"), "east\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/east.md"), "{remote}");
    assert!(remote.contains("user/docs/west.md"), "{remote}");
    assert_eq!(
        git(&s.a3t_home("east"), &["rev-parse", "HEAD"]),
        git(&s.root.join("store.git"), &["rev-parse", "main"])
    );
}

#[test]
fn a_push_that_loses_a_race_is_tried_again() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&s.a3t_home("west").join("user/docs/west.md"), "west\n");
    let race = s.root.join("race.sh");
    write(
        &race,
        &format!(
            "cd '{}' && A3T_HOME='{}' A3T_MACHINE=west '{}' sync >/dev/null 2>&1\n",
            s.root.display(),
            s.a3t_home("west").display(),
            env!("CARGO_BIN_EXE_ag"),
        ),
    );
    write(&s.a3t_home("east").join("user/docs/east.md"), "east\n");
    let (bin, log) = counting_git(&s);
    let out = counted_sync(&s, "east", &bin, Some(&race));
    assert_ok(&out);
    let seen = network_commands(&log);
    assert!(
        seen.iter().filter(|c| *c == "push").count() >= 2,
        "{seen:?}"
    );
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/east.md"), "{remote}");
    assert!(remote.contains("user/docs/west.md"), "{remote}");
}

// A web host that records the first line of each request and answers 202.
fn recording_host() -> (String, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut reader = BufReader::new(stream);
            let mut first = String::new();
            let _ = reader.read_line(&mut first);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 2) {
                line.clear();
            }
            log.lock().unwrap().push(first.trim().to_string());
            let _ = reader.get_mut().write_all(
                b"HTTP/1.1 202 Accepted\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            );
        }
    });
    (address, seen)
}

#[test]
fn a_sync_that_pushed_tells_the_web_host_and_a_sync_with_nothing_new_does_not() {
    let s = Sandbox::new();
    s.setup("east");
    let (address, seen) = recording_host();
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    seen.lock().unwrap().clear();

    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&out);
    assert_eq!(*seen.lock().unwrap(), ["POST /sync HTTP/1.1"]);
    assert!(!stdout(&out).contains("not told"), "{}", stdout(&out));

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_web_host_that_is_down_never_fails_a_sync() {
    let s = Sandbox::new();
    s.setup("east");
    let closed = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = format!("http://{}", closed.local_addr().unwrap());
    drop(closed);
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("the web view is not told"),
        "{}",
        stdout(&out)
    );
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/plan.md"), "{remote}");
}

#[test]
fn the_web_address_reaches_a_second_machine_through_the_store() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az(
        "east",
        &s.root,
        &["setup", "--web-url", "https://a3t.example"],
    ));
    write(
        &s.a3t_home("east").join("user/docs/plan/index.md"),
        "plan\n",
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert!(
        !std::fs::read_to_string(s.a3t_home("east").join("config.toml"))
            .unwrap()
            .contains("web_url")
    );
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let url = stdout(&s.az("west", &s.root, &["url", "plan", "--user"]));
    assert_eq!(url.trim(), "https://a3t.example/u/docs/plan");

    assert_ok(&s.az(
        "west",
        &s.root,
        &["setup", "--web-url-here", "https://near.example"],
    ));
    let url = stdout(&s.az("west", &s.root, &["url", "plan", "--user"]));
    assert_eq!(url.trim(), "https://near.example/u/docs/plan");
    let url = stdout(&s.az("east", &s.root, &["url", "plan", "--user"]));
    assert_eq!(url.trim(), "https://a3t.example/u/docs/plan");
}

#[test]
fn a_tag_with_the_name_of_the_branch_does_not_stand_in_for_the_branch() {
    let s = Sandbox::new();
    s.setup("east");
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = s.root.join("store.git");
    let tip = git(&remote, &["rev-parse", "refs/heads/main"]);
    git(&remote, &["update-ref", "refs/tags/main", &tip]);
    git(&remote, &["update-ref", "-d", "refs/heads/main"]);

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(git(&remote, &["rev-parse", "refs/heads/main"]), tip);
}

#[test]
fn a_second_push_address_that_is_behind_still_gets_the_commits() {
    let s = Sandbox::new();
    s.setup("east");
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let first = s.root.join("store.git");
    let second = s.root.join("second.git");
    git(&s.root, &["init", "--quiet", "--bare", "second.git"]);
    let home = s.a3t_home("east");
    for url in [&first, &second] {
        git(
            &home,
            &[
                "config",
                "--add",
                "remote.origin.pushurl",
                &url.display().to_string(),
            ],
        );
    }

    let (address, seen) = recording_host();
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        git(&second, &["rev-parse", "refs/heads/main"]),
        git(&first, &["rev-parse", "refs/heads/main"])
    );
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn setup_does_not_write_the_web_address_through_a_link() {
    let s = Sandbox::new();
    s.setup("east");
    let outside = s.root.join("outside.toml");
    write(&outside, "other = 1\n");
    let user = s.a3t_home("east").join("user");
    std::fs::create_dir_all(&user).unwrap();
    std::os::unix::fs::symlink(&outside, user.join("settings.toml")).unwrap();

    let out = s.az(
        "east",
        &s.root,
        &["setup", "--web-url", "https://a3t.example"],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("link"), "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "other = 1\n");
}

#[test]
fn a_push_that_sends_nothing_does_not_tell_the_web_host() {
    let s = Sandbox::new();
    s.setup("east");
    let (address, seen) = recording_host();
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    let home = s.a3t_home("east");
    let first = s.root.join("store.git");
    git(&s.root, &["init", "--quiet", "--bare", "second.git"]);
    for url in [&first, &s.root.join("second.git")] {
        git(
            &home,
            &[
                "config",
                "--add",
                "remote.origin.pushurl",
                &url.display().to_string(),
            ],
        );
    }
    write(&home.join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(seen.lock().unwrap().len(), 1);

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_remote_tip_that_fails_a_check_moves_no_tracking_ref() {
    let s = Sandbox::new();
    s.setup("east");
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let east = s.a3t_home("east");
    s.git(&east, &["fetch", "--quiet", "origin"]);
    let tracking = s.git(&east, &["rev-parse", "refs/remotes/origin/main"]);

    let raw = s.root.join("raw");
    let store = s.root.join("store.git").display().to_string();
    s.git(&s.root, &["clone", "--quiet", &store, "raw"]);
    std::os::unix::fs::symlink("/etc/hosts", raw.join("user/docs/link.md")).unwrap();
    s.git(&raw, &["add", "user/docs/link.md"]);
    s.git(&raw, &["commit", "--quiet", "-m", "a link"]);
    s.git(&raw, &["tag", "marked"]);
    s.git(
        &raw,
        &[
            "push",
            "--quiet",
            "origin",
            "HEAD:refs/heads/main",
            "marked",
        ],
    );

    assert!(!s.az("east", &s.root, &["sync"]).status.success());
    assert_eq!(s.git(&east, &["for-each-ref", "refs/tags"]).trim(), "");
    assert_eq!(
        s.git(&east, &["rev-parse", "refs/remotes/origin/main"]),
        tracking
    );
}

#[test]
fn a_local_tag_with_the_name_of_the_branch_does_not_move_the_push() {
    let s = Sandbox::new();
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    git(&home, &["tag", "main"]);

    write(&home.join("user/docs/plan.md"), "plan two\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = s.root.join("store.git");
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]),
        git(&home, &["rev-parse", "HEAD"])
    );
    assert_eq!(git(&remote, &["for-each-ref", "refs/heads/heads"]), "");
}

#[test]
fn a_push_is_told_to_the_web_host_also_after_a_sync_that_could_not_write_git_config() {
    let s = Sandbox::new();
    s.setup("east");
    let (address, seen) = recording_host();
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    let home = s.a3t_home("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    seen.lock().unwrap().clear();
    git(&home, &["config", "--unset-all", "branch.main.remote"]);
    let lock = home.join(".git/config.lock");
    write(&lock, "");

    write(&home.join("user/docs/plan.md"), "plan\n");
    assert!(!s.az("east", &s.root, &["sync"]).status.success());
    std::fs::remove_file(&lock).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_shared_web_address_that_is_not_an_origin_is_an_error() {
    let s = Sandbox::new();
    s.setup("east");
    let settings = s.a3t_home("east").join("user/settings.toml");
    for value in ["42", "\"https://a3t.example/away?x=1\""] {
        write(&settings, &format!("web_url = {value}\n"));
        let out = s.az("east", &s.root, &["url", "plan", "--user"]);
        assert!(!out.status.success(), "{value}");
        assert!(stderr(&out).contains("web_url"), "{}", stderr(&out));
    }
}

#[test]
fn a_shared_web_address_replaces_the_own_address_of_the_machine_that_sets_it() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az(
        "east",
        &s.root,
        &["setup", "--web-url-here", "https://old.example"],
    ));
    let out = s.az(
        "east",
        &s.root,
        &["setup", "--web-url", "https://a3t.example"],
    );
    assert_ok(&out);
    assert!(
        stdout(&out).contains("https://old.example"),
        "{}",
        stdout(&out)
    );
    write(
        &s.a3t_home("east").join("user/docs/plan/index.md"),
        "plan\n",
    );
    let url = stdout(&s.az("east", &s.root, &["url", "plan", "--user"]));
    assert_eq!(url.trim(), "https://a3t.example/u/docs/plan");
}

#[test]
fn a_sync_leaves_the_fetch_head_of_the_clone_alone() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    write(&s.a3t_home("east").join("user/docs/note.md"), "# Note\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let mine = "0000000000000000000000000000000000000001\t\tbranch 'mine' of elsewhere\n";
    for repo in ["", "vault"] {
        write(&s.a3t_home("west").join(repo).join(".git/FETCH_HEAD"), mine);
    }
    assert_ok(&s.az("west", &s.root, &["sync"]));
    for repo in ["", "vault"] {
        let kept = s.a3t_home("west").join(repo).join(".git/FETCH_HEAD");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), mine, "{repo}");
    }
}

#[test]
fn the_refs_of_a_sync_have_no_branch_name_in_them() {
    let s = Sandbox::new();
    s.setup("east");
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let refs = git(
        &s.a3t_home("east"),
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/a3t",
            "refs/worktree",
        ],
    );
    assert_eq!(
        refs.trim(),
        "refs/worktree/a3t/incoming\nrefs/worktree/a3t/seen"
    );
}

#[test]
fn a_setup_that_cannot_write_the_shared_web_address_keeps_the_own_one() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az(
        "east",
        &s.root,
        &["setup", "--web-url-here", "https://old.example"],
    ));
    write(
        &s.a3t_home("east").join("user/settings.toml"),
        "not toml [\n",
    );
    let out = s.az(
        "east",
        &s.root,
        &["setup", "--web-url", "https://a3t.example"],
    );
    assert!(!out.status.success());
    let config = std::fs::read_to_string(s.a3t_home("east").join("config.toml")).unwrap();
    assert!(config.contains("https://old.example"), "{config}");
}

#[test]
fn a_push_that_landed_with_a_lost_answer_is_still_told_to_the_web_host() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("east");
    let (address, seen) = recording_host();
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    seen.lock().unwrap().clear();

    let bin = s.root.join("lossy-bin");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do if [ \"$a\" = push ] && [ ! -e \"{mark}\" ]; then : > \"{mark}\"; \"{real}\" \"$@\" >/dev/null 2>&1; echo lost >&2; exit 1; fi; done\nexec \"{real}\" \"$@\"\n",
        mark = s.root.join("lossy.mark").display(),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();

    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    let out = counted_sync(&s, "east", &bin, None);
    assert_ok(&out);
    assert!(s.root.join("lossy.mark").exists());
    assert_eq!(seen.lock().unwrap().len(), 1);
}

#[test]
fn a_last_push_that_landed_with_a_lost_answer_is_a_push() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let (address, seen) = recording_host();
    assert_ok(&s.az("east", &s.root, &["setup", "--web-url-here", &address]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    seen.lock().unwrap().clear();

    // Pushes one and two lose a race against west. Push three lands, and
    // its answer is lost.
    let bin = s.root.join("lossy-bin");
    let script = format!(
        "#!/bin/sh\nif [ -z \"$INNER\" ]; then for a in \"$@\"; do if [ \"$a\" = push ]; then n=$(cat '{count}' 2>/dev/null || echo 0); n=$((n+1)); echo $n > '{count}'; if [ $n -lt 3 ]; then mkdir -p '{west}/user/docs'; echo w$n > '{west}/user/docs/w'$n.md; (cd '{root}' && INNER=1 A3T_HOME='{west}' A3T_MACHINE=west '{az}' sync >>'{root}/inner.log' 2>&1); elif [ $n -eq 3 ]; then '{real}' \"$@\" >/dev/null 2>&1; echo lost >&2; exit 1; fi; break; fi; done; fi\nexec '{real}' \"$@\"\n",
        count = s.root.join("push.count").display(),
        west = s.a3t_home("west").display(),
        root = s.root.display(),
        az = env!("CARGO_BIN_EXE_ag"),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();

    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");
    let out = counted_sync(&s, "east", &bin, None);
    assert_eq!(
        std::fs::read_to_string(s.root.join("push.count"))
            .unwrap()
            .trim(),
        "3",
        "{} {} {}",
        stdout(&out),
        stderr(&out),
        std::fs::read_to_string(s.root.join("inner.log")).unwrap_or_default()
    );
    assert_ok(&out);
    assert_eq!(seen.lock().unwrap().len(), 1);
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    for doc in ["plan.md", "w1.md", "w2.md"] {
        assert!(remote.contains(doc), "{doc} in {remote}");
    }
}

fn ssh_command_seen_by_git(s: &Sandbox, env: Option<&str>, home: Option<&Path>) -> String {
    use std::os::unix::fs::PermissionsExt;
    let bin = s.root.join("ssh-seen-bin");
    let seen = s.root.join("ssh-seen.log");
    let _ = std::fs::remove_file(&seen);
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in fetch|push|ls-remote) echo \"$a:$GIT_SSH_COMMAND\" >> '{seen}'; break;; esac; done\nexec '{real}' \"$@\"\n",
        seen = seen.display(),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    if let Some(home) = home {
        cmd.env("HOME", home);
    }
    match env {
        Some(value) => cmd.env("GIT_SSH_COMMAND", value),
        None => cmd.env_remove("GIT_SSH_COMMAND").env_remove("GIT_SSH"),
    };
    assert_ok(&cmd.output().unwrap());
    std::fs::read_to_string(&seen).unwrap()
}

#[test]
fn a_sync_shares_one_ssh_connection_unless_the_owner_set_an_ssh_command() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));

    // OpenSSH keeps the shared connection in a socket in the .ssh folder.
    // The folder must be there, and its path must leave room for the socket
    // name.
    let seen = ssh_command_seen_by_git(&s, None, None);
    assert_eq!(seen, "fetch:\nfetch:\n");
    let deep = PathBuf::from(format!(
        "/tmp/a3t-home-{}-{}",
        std::process::id(),
        "x".repeat(40)
    ));
    std::fs::create_dir_all(deep.join(".ssh")).unwrap();
    let seen = ssh_command_seen_by_git(&s, None, Some(&deep));
    std::fs::remove_dir_all(&deep).unwrap();
    assert_eq!(seen, "fetch:\nfetch:\n");
    // A HOME that is no full path names another folder for each process.
    std::fs::create_dir_all(s.root.join(".ssh")).unwrap();
    let seen = ssh_command_seen_by_git(&s, None, Some(Path::new(".")));
    assert_eq!(seen, "fetch:\nfetch:\n");
    let short = PathBuf::from(format!("/tmp/a3t-home-{}", std::process::id()));
    std::fs::create_dir_all(short.join(".ssh")).unwrap();
    let home = Some(short.as_path());

    let seen = ssh_command_seen_by_git(&s, None, home);
    assert_eq!(seen.lines().count(), 2, "{seen}");
    for line in seen.lines() {
        assert!(
            line.contains("ControlMaster=auto") && line.contains("ControlPersist"),
            "{line}"
        );
        // OpenSSH reads `~` from the user database, not from HOME, so the
        // socket path names the folder that was examined.
        let socket = format!("ControlPath={}/.ssh/a3t-%C", short.display());
        assert!(line.contains(&socket), "{line}");
    }
    {
        use std::os::unix::fs::PermissionsExt;
        let folder = short.join(".ssh");
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o555)).unwrap();
        let seen = ssh_command_seen_by_git(&s, None, home);
        std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(seen, "fetch:\nfetch:\n");
    }

    let seen = ssh_command_seen_by_git(&s, Some("ssh -v"), home);
    assert_eq!(seen, "fetch:ssh -v\nfetch:ssh -v\n");

    git(
        &s.a3t_home("east"),
        &["config", "core.sshCommand", "ssh -4"],
    );
    let seen = ssh_command_seen_by_git(&s, None, home);
    std::fs::remove_dir_all(&short).unwrap();
    let store: Vec<&str> = seen.lines().filter(|l| *l == "fetch:").collect();
    assert_eq!(store.len(), 1, "{seen}");
}

#[test]
fn a_vault_remote_that_is_gone_does_not_stop_the_push_of_the_store() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let vault = s.root.join("vault.git");
    std::fs::rename(&vault, s.root.join("vault-away.git")).unwrap();
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");

    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("vault"), "{}", stderr(&out));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/plan.md"), "{remote}");
}

#[test]
fn a_commit_that_the_remote_withdrew_stays_away_after_a_fetch_by_hand() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&east.join("projects/p/docs/w.md"), "withdrawn\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    s.git(&east, &["reset", "--quiet", "--hard", "HEAD~1"]);
    s.git(&east, &["push", "--quiet", "--force", "origin", "main"]);
    s.git(&west, &["fetch", "--quiet", "origin"]);

    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&west.join("projects/p/docs/c.md"), "c\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/p/docs/c.md"), "{remote}");
    assert!(!remote.contains("w.md"), "{remote}");
}

#[test]
fn a_vault_ignore_file_that_cannot_be_read_does_not_stop_the_push_of_the_store() {
    let s = Sandbox::new();
    s.setup("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let ignore = s.a3t_home("east").join("vault/.gitignore");
    std::fs::remove_file(&ignore).unwrap();
    std::fs::create_dir(&ignore).unwrap();
    write(&s.a3t_home("east").join("user/docs/plan.md"), "plan\n");

    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("user/docs/plan.md"), "{remote}");
}

#[test]
fn a_commit_pulled_by_hand_and_then_withdrawn_is_not_pushed_back() {
    let s = Sandbox::new();
    s.setup("east");
    s.setup("west");
    let east = s.a3t_home("east");
    let west = s.a3t_home("west");
    write(&east.join("projects/p/docs/a.md"), "a\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(&east.join("projects/p/docs/w.md"), "withdrawn\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.git(&west, &["pull", "--quiet", "--ff-only", "origin", "main"]);
    s.git(&east, &["reset", "--quiet", "--hard", "HEAD~1"]);
    s.git(&east, &["push", "--quiet", "--force", "origin", "main"]);

    write(&west.join("projects/p/docs/c.md"), "c\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("projects/p/docs/c.md"), "{remote}");
    assert!(!remote.contains("w.md"), "{remote}");
}

#[test]
fn a_vault_file_that_an_incoming_ignore_rule_frees_reaches_the_remote_in_the_same_sync() {
    let s = Sandbox::new();
    write(&s.root.join("global-ignore"), "hidden-recipient\n");
    s.setup("east");
    s.setup("west");
    assert_ok(&s.az("west", &s.root, &["setup", "--global-gitignore"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(
        &s.a3t_home("west").join("vault/recipients/hidden-recipient"),
        "age1pq1west\n",
    );
    let rules = s.a3t_home("east").join("user/gitignore");
    let kept: String = std::fs::read_to_string(&rules)
        .unwrap()
        .lines()
        .filter(|l| *l != "hidden-recipient")
        .map(|l| format!("{l}\n"))
        .collect();
    write(&rules, &kept);
    assert_ok(&s.az("east", &s.root, &["sync"]));

    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("recipients/hidden-recipient"), "{remote}");
}

// A store with one doc and a sync of east that settled every ref.
fn settled_store(s: &Sandbox) -> PathBuf {
    s.setup("east");
    let home = s.a3t_home("east");
    write(&home.join("user/docs/plan.md"), "plan\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    home
}

#[test]
fn a_settled_store_syncs_nothing_new_with_few_git_commands() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    let log = s.root.join("git-calls.log");
    let bin = git_in_front(
        &s,
        "logging-bin",
        &format!("printf '%s\\n' \"$*\" >> '{}'", log.display()),
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    let out = cmd.output().unwrap();
    assert_ok(&out);
    assert!(
        stdout(&out).contains("store: nothing new"),
        "{}",
        stdout(&out)
    );
    let prefix = format!("-C {} ", home.display());
    let calls: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .filter_map(|l| l.strip_prefix(&prefix))
        .map(str::to_string)
        .collect();
    assert!(calls.len() <= 22, "{}", calls.join("\n"));
}

#[test]
fn a_sync_with_nothing_new_writes_a_missing_seen_tip() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    s.git(&home, &["update-ref", "-d", "refs/worktree/a3t/seen"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        s.git(&home, &["rev-parse", "refs/worktree/a3t/seen"]),
        s.git(&home, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_sync_with_nothing_new_moves_a_tracking_ref_that_is_behind() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    write(&home.join("user/docs/more.md"), "more\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    s.git(&home, &["update-ref", "refs/remotes/origin/main", "HEAD~1"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        s.git(&home, &["rev-parse", "refs/remotes/origin/main"]),
        s.git(&home, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_sync_with_nothing_new_sets_an_upstream_that_was_removed() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    s.git(&home, &["config", "--unset", "branch.main.remote"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(s.git(&home, &["config", "branch.main.remote"]), "origin");
}

// Every write of the seen ref follows a link check, and a settled pass has
// an index equal to HEAD, which sync checks before the fetch. Only git by
// hand during the sync, with a seen ref written by hand, reaches the check
// of the fetched tree on the short path.
#[test]
fn a_symlink_pushed_by_hand_during_a_sync_with_a_seen_ref_written_by_hand_stops_the_sync() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    let flag = s.root.join("linked");
    let bin = git_in_front(
        &s,
        "linking-bin",
        &format!(
            "if [ \"$2\" = '{home}' ] && [ \"$5\" = fetch ] && [ ! -e '{flag}' ]; then\n\
             : > '{flag}'\n\
             ln -s /etc '{home}/user/docs/link'\n\
             \"$real\" -C '{home}' add user/docs/link\n\
             \"$real\" -C '{home}' commit -q -m link\n\
             \"$real\" -C '{home}' push -q origin HEAD\n\
             \"$real\" -C '{home}' update-ref refs/worktree/a3t/seen HEAD\n\
             fi",
            home = home.display(),
            flag = flag.display(),
        ),
    );
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    let out = cmd.output().unwrap();
    assert!(flag.exists());
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("the remote holds a symlink"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_sync_with_nothing_new_pushes_to_a_second_push_address_that_is_behind() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    let first = s.root.join("store.git");
    let second = s.root.join("second.git");
    git(&s.root, &["init", "--quiet", "--bare", "second.git"]);
    for url in [&first, &second] {
        let url = url.display().to_string();
        s.git(&home, &["config", "--add", "remote.origin.pushurl", &url]);
    }
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("store: nothing new"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        git(&second, &["rev-parse", "refs/heads/main"]),
        git(&first, &["rev-parse", "refs/heads/main"])
    );
}

#[test]
fn a_sync_sends_a_branch_that_the_remote_lost_while_a_branch_with_the_same_end_stays() {
    let s = Sandbox::new();
    let home = settled_store(&s);
    let remote = s.root.join("store.git");
    put_decoy_branch(&remote);
    git(&remote, &["update-ref", "-d", "refs/heads/main"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        git(&remote, &["rev-parse", "refs/heads/main"]),
        s.git(&home, &["rev-parse", "HEAD"])
    );
}

#[test]
fn setup_owner_creates_private_config_dir_and_refuses_symlink_config() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("alpha");
    let config_dir = s.root.join("fresh-config");
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        &s.root,
        &["setup", "--owner", "sam"],
    );
    cmd.env("A3T_CONFIG_DIR", &config_dir);
    assert_ok(&cmd.output().unwrap());

    let dir_mode = std::fs::metadata(&config_dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(dir_mode, 0o700, "config dir mode was {dir_mode:o}");
    let file = config_dir.join("config.toml");
    let file_mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
    assert_eq!(file_mode, 0o600, "config.toml mode was {file_mode:o}");

    // Symlinked config.toml must be refused instead of overwritten.
    let outside = s.root.join("outside.toml");
    write(&outside, "keep = true\n");
    std::fs::remove_file(&file).unwrap();
    std::os::unix::fs::symlink(&outside, &file).unwrap();
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "alpha",
        &s.root,
        &["setup", "--owner", "alex"],
    );
    cmd.env("A3T_CONFIG_DIR", &config_dir);
    assert!(!cmd.output().unwrap().status.success());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep = true\n");
}
