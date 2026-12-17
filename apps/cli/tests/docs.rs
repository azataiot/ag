mod common;

use common::*;
use std::path::{Path, PathBuf};

const A3T: &str = "[project]\nname = \"myapp\"\nstore = \"a3t\"\n";
const CREDENTIAL: &str = "token = abcdefgh12345678";

fn docs_dir(s: &Sandbox, machine: &str) -> PathBuf {
    s.a3t_home(machine).join("projects/myapp/docs")
}

fn remote_files(s: &Sandbox) -> String {
    git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    )
}

fn remote_file(s: &Sandbox, path: &str) -> String {
    git(
        &s.root.join("store.git"),
        &["show", &format!("main:{path}")],
    )
}

fn sync(s: &Sandbox, machine: &str) -> String {
    let out = s.az(machine, &s.root, &["sync"]);
    assert_ok(&out);
    stdout(&out)
}

fn fold(s: &Sandbox, machine: &str) -> std::process::Output {
    s.az(machine, &s.root, &["docs", "fold"])
}

fn event(dir: &Path, id: &str) {
    write(
        &dir.join(format!("{id}.json")),
        &format!(
            r#"{{"kind":"comment","id":"{id}","at":"20261204T090000.000Z","author":"sam","quote":"","body":"Which week?"}}"#
        ),
    );
}

// A store as it was before every doc was a folder: flat docs with their
// comment logs and hand-off records, beside a folder doc.
fn flat_store(s: &Sandbox) {
    s.setup("alpha");
    let docs = docs_dir(s, "alpha");
    write(
        &docs.join("plan.md"),
        "---\ntitle: Plan\nstatus: awaiting_approval\n---\n\nShip it.\n",
    );
    event(&docs.join("plan.comments"), "c-20261204T090000000-a");
    write(
        &docs.join("plan.provenance/r-1.json"),
        r#"{"at":"20261204T090000.000Z","machine":"alpha","blob":"ab"}"#,
    );
    write(
        &docs.join("spec/index.md"),
        "---\ntitle: Spec\n---\n\nA spec.\n",
    );
    write(
        &s.a3t_home("alpha").join("user/docs/note.md"),
        "---\ntitle: Note\n---\n\nA note.\n",
    );
    sync(s, "alpha");
}

#[test]
fn fold_moves_each_flat_doc_with_its_comments_and_records_into_a_folder() {
    let s = Sandbox::new();
    flat_store(&s);
    let docs = docs_dir(&s, "alpha");
    let out = fold(&s, "alpha");
    assert_ok(&out);
    let text = stdout(&out);
    assert!(
        text.contains("myapp: folded 1 doc, 1 comment log, 1 provenance folder"),
        "{text}"
    );
    assert!(text.contains("user: folded 1 doc"), "{text}");
    assert_eq!(
        std::fs::read_to_string(docs.join("plan/index.md")).unwrap(),
        "---\ntitle: Plan\nstatus: awaiting_approval\n---\n\nShip it.\n"
    );
    assert!(
        docs.join("plan/comments/c-20261204T090000000-a.json")
            .is_file()
    );
    assert!(docs.join("plan/provenance/r-1.json").is_file());
    assert!(!docs.join("plan.md").exists() && !docs.join("plan.comments").exists());
    assert!(docs.join("spec/index.md").is_file());
    let home = s.a3t_home("alpha");
    assert!(home.join("user/docs/note/index.md").is_file());

    let comments = s.az(
        "alpha",
        &s.root,
        &["comments", "plan", "--project", "myapp"],
    );
    assert_ok(&comments);
    assert!(
        stdout(&comments).contains("Which week?"),
        "{}",
        stdout(&comments)
    );
    assert!(git(&home, &["status", "--porcelain"]).is_empty());
    let log = git(&home, &["log", "--format=%s", "-2"]);
    assert_eq!(
        log.matches("az: fold").count(),
        2,
        "one commit per scope: {log}"
    );

    sync(&s, "alpha");
    let remote = remote_files(&s);
    assert!(
        remote.contains("projects/myapp/docs/plan/index.md"),
        "{remote}"
    );
    assert!(
        remote.contains("projects/myapp/docs/plan/comments/"),
        "{remote}"
    );
    assert!(remote.contains("user/docs/note/index.md"), "{remote}");
    assert!(!remote.contains("projects/myapp/docs/plan.md"), "{remote}");

    let again = fold(&s, "alpha");
    assert_ok(&again);
    assert!(
        stdout(&again).contains("no flat docs"),
        "{}",
        stdout(&again)
    );
}

#[test]
fn fold_stops_before_the_first_move_when_a_target_exists() {
    let s = Sandbox::new();
    flat_store(&s);
    let docs = docs_dir(&s, "alpha");
    write(&docs.join("zeta.md"), "zeta\n");
    write(&docs.join("plan/data.csv"), "a,b\n");
    let out = fold(&s, "alpha");
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("projects/myapp/docs/plan"),
        "{}",
        stderr(&out)
    );
    assert!(docs.join("plan.md").is_file() && docs.join("zeta.md").is_file());
    assert!(s.a3t_home("alpha").join("user/docs/note.md").is_file());
    assert!(!docs.join("zeta").exists());
}

#[test]
fn fold_commits_the_synced_text_and_leaves_a_local_edit_to_the_screen() {
    let s = Sandbox::new();
    flat_store(&s);
    let docs = docs_dir(&s, "alpha");
    write(
        &docs.join("old.md"),
        &format!("---\ntitle: Old\n---\n\nExample: {CREDENTIAL}\n"),
    );
    let home = s.a3t_home("alpha");
    git(&home, &["add", "projects/myapp/docs/old.md"]);
    git(
        &home,
        &["commit", "-qm", "an old doc that quotes a credential"],
    );
    write(
        &docs.join("plan.md"),
        &format!("---\ntitle: Plan\n---\n\nNew {CREDENTIAL}\n"),
    );
    assert_ok(&fold(&s, "alpha"));
    let committed = git(&home, &["show", "HEAD:projects/myapp/docs/plan/index.md"]);
    assert!(!committed.contains(CREDENTIAL), "{committed}");
    assert!(
        std::fs::read_to_string(docs.join("plan/index.md"))
            .unwrap()
            .contains(CREDENTIAL)
    );

    let text = sync(&s, "alpha");
    assert!(
        text.contains("held back projects/myapp/docs/plan/index.md") && text.contains("line 5"),
        "{text}"
    );
    assert!(!text.contains("old/index.md"), "{text}");
    assert!(!text.contains("abcdefgh"), "{text}");
    let remote = remote_files(&s);
    assert!(
        remote.contains("projects/myapp/docs/old/index.md"),
        "{remote}"
    );
    assert!(
        remote.contains("projects/myapp/docs/plan/index.md"),
        "{remote}"
    );
    assert!(!remote_file(&s, "projects/myapp/docs/plan/index.md").contains(CREDENTIAL));
}

#[test]
fn doctor_and_the_session_hook_name_a_flat_doc() {
    let s = Sandbox::new();
    s.cache("alpha");
    let repo = s.repo("myapp", A3T);
    write(&docs_dir(&s, "alpha").join("stray.md"), "x\n");
    write(&s.a3t_home("alpha").join("user/docs/loose.md"), "x\n");
    write(&docs_dir(&s, "alpha").join("fine/index.md"), "x\n");

    let doctor = stdout(&s.az("alpha", &repo, &["doctor"]));
    assert!(
        doctor.contains("flat doc: projects/myapp/docs/stray.md")
            && doctor.contains("flat doc: user/docs/loose.md"),
        "{doctor}"
    );
    assert!(doctor.contains("ag docs fold"), "{doctor}");
    assert!(!doctor.contains("fine"), "{doctor}");

    let hook = s.az("alpha", &repo, &["hook", "session-start"]);
    assert_ok(&hook);
    let text = stdout(&hook);
    assert!(
        text.contains("projects/myapp/docs/stray.md") && text.contains("user/docs/loose.md"),
        "{text}"
    );
    assert_eq!(text.matches("ag docs fold").count(), 2, "{text}");

    let list = stdout(&s.az("alpha", &s.root, &["search", "x"]));
    assert!(!list.contains("stray") && !list.contains("loose"), "{list}");
}

#[test]
fn sync_holds_back_a_file_over_the_size_limit_and_syncs_the_rest() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("report");
    write(
        &doc.join("index.md"),
        "---\ntitle: Report\n---\n\nSee the data.\n",
    );
    write(&doc.join("records.csv"), &"a,b\n".repeat(800_000));
    write(&doc.join("sample.csv"), "a,b\n1,2\n");
    let text = sync(&s, "alpha");
    assert!(
        text.contains("held back projects/myapp/docs/report/records.csv")
            && text.contains("ag data push"),
        "{text}"
    );
    let remote = remote_files(&s);
    assert!(
        remote.contains("projects/myapp/docs/report/index.md"),
        "{remote}"
    );
    assert!(
        remote.contains("projects/myapp/docs/report/sample.csv"),
        "{remote}"
    );
    assert!(!remote.contains("records.csv"), "{remote}");
    assert!(doc.join("records.csv").is_file());
}

#[test]
fn sync_holds_back_only_the_file_with_a_credential() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("gazetteer");
    write(
        &doc.join("index.md"),
        "---\ntitle: Gazetteer\n---\n\nA sync.\n",
    );
    write(
        &doc.join("sync.py"),
        &format!("import os\n\n{CREDENTIAL}\n"),
    );
    write(&doc.join("view.html"), "<p>view</p>\n");
    write(&doc.join("chart.png"), "\u{0}PNG token = abcdefgh12345678");
    let text = sync(&s, "alpha");
    assert!(
        text.contains("held back projects/myapp/docs/gazetteer/sync.py") && text.contains("line 3"),
        "{text}"
    );
    assert!(!text.contains("abcdefgh"), "{text}");
    let remote = remote_files(&s);
    assert!(remote.contains("gazetteer/index.md") && remote.contains("gazetteer/view.html"));
    assert!(
        remote.contains("gazetteer/chart.png"),
        "a binary file is not text: {remote}"
    );
    assert!(!remote.contains("sync.py"), "{remote}");
}

#[test]
fn sync_carries_the_deletion_of_a_file_in_a_doc_folder() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nx\n");
    write(&doc.join("notes.txt"), "notes\n");
    write(&doc.join("comments/c-0000000001.json"), "{}");
    sync(&s, "alpha");
    assert!(remote_files(&s).contains("plan/notes.txt"));
    std::fs::remove_file(doc.join("notes.txt")).unwrap();
    std::fs::remove_file(doc.join("comments/c-0000000001.json")).unwrap();
    let text = sync(&s, "alpha");
    assert!(!text.contains("held back"), "{text}");
    let remote = remote_files(&s);
    assert!(remote.contains("plan/index.md"), "{remote}");
    assert!(
        !remote.contains("plan/notes.txt") && !remote.contains("c-0000000001"),
        "{remote}"
    );
}

#[test]
fn a_held_back_edit_of_a_synced_file_survives_a_pull_and_never_leaves() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nShip it.\n");
    sync(&s, "alpha");
    let edit = format!("---\ntitle: Plan\n---\n\nShip it.\n{CREDENTIAL}\n");
    write(&doc.join("index.md"), &edit);
    write(&doc.join("notes.md"), "notes\n");

    sync(&s, "beta");
    write(&docs_dir(&s, "beta").join("other/index.md"), "other\n");
    sync(&s, "beta");

    let text = sync(&s, "alpha");
    assert!(
        text.contains("held back projects/myapp/docs/plan/index.md"),
        "{text}"
    );
    let remote = remote_files(&s);
    assert!(remote.contains("plan/notes.md") && remote.contains("other/index.md"));
    assert!(!remote_file(&s, "projects/myapp/docs/plan/index.md").contains(CREDENTIAL));
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), edit);
    assert!(docs_dir(&s, "alpha").join("other/index.md").is_file());
}

#[test]
fn a_replay_worktree_that_a_killed_run_left_is_removed_by_the_next_pull() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let home = s.a3t_home("alpha");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nShip it.\n");
    sync(&s, "alpha");
    let edit = format!("---\ntitle: Plan\n---\n\nShip it.\n{CREDENTIAL}\n");
    write(&doc.join("index.md"), &edit);
    write(&doc.join("notes.md"), "notes\n");
    sync(&s, "beta");
    write(&docs_dir(&s, "beta").join("other/index.md"), "other\n");
    sync(&s, "beta");
    let stale = home.join(".git/a3t-replay");
    git(
        &home,
        &[
            "worktree",
            "add",
            "--detach",
            &stale.to_string_lossy(),
            "HEAD",
        ],
    );
    write(
        &stale.join("projects/myapp/docs/plan/index.md"),
        "half done\n",
    );

    let text = sync(&s, "alpha");
    assert!(
        text.contains("held back projects/myapp/docs/plan/index.md"),
        "{text}"
    );
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), edit);
    assert!(docs_dir(&s, "alpha").join("other/index.md").is_file());
    assert!(remote_files(&s).contains("plan/notes.md"));
    assert_eq!(git(&home, &["worktree", "list"]).lines().count(), 1);
    assert!(!stale.exists());
}

#[test]
fn a_new_held_file_at_a_path_that_the_remote_adds_stops_the_sync() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nShip it.\n");
    sync(&s, "alpha");
    let held = format!("{CREDENTIAL}\n");
    write(&doc.join("new.py"), &held);
    write(&doc.join("notes.md"), "notes\n");
    sync(&s, "beta");
    write(&docs_dir(&s, "beta").join("plan/new.py"), "print(1)\n");
    sync(&s, "beta");

    let out = s.az("alpha", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains(
            "the remote changed projects/myapp/docs/plan/new.py, which this sync held back"
        ),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_to_string(doc.join("new.py")).unwrap(), held);
    assert_eq!(
        remote_file(&s, "projects/myapp/docs/plan/new.py"),
        "print(1)"
    );
}

#[test]
fn a_held_edit_that_the_remote_also_changed_stops_the_sync_and_keeps_both() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nShip it.\n");
    sync(&s, "alpha");
    let held = format!("---\ntitle: Plan\n---\n\nShip it.\n{CREDENTIAL}\n");
    write(&doc.join("index.md"), &held);
    write(&doc.join("notes.md"), "notes\n");
    sync(&s, "beta");
    let monday = "---\ntitle: Plan\n---\n\nShip it on Monday.\n";
    write(&docs_dir(&s, "beta").join("plan/index.md"), monday);
    sync(&s, "beta");

    let out = s.az("alpha", &s.root, &["sync"]);
    let text = format!("{}{}", stdout(&out), stderr(&out));
    assert!(!out.status.success(), "{text}");
    assert!(
        stderr(&out).contains(
            "the remote changed projects/myapp/docs/plan/index.md, which this sync held back"
        ),
        "{text}"
    );
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), held);
    assert_eq!(
        remote_file(&s, "projects/myapp/docs/plan/index.md"),
        monday.trim_end()
    );
    assert!(!doc.join("index.md.held").exists());
    let home = s.a3t_home("alpha");
    let git_dir = home.join(".git");
    assert!(!git_dir.join("rebase-merge").exists() && !git_dir.join("rebase-apply").exists());
    assert!(
        git(&home, &["diff", "--cached", "--name-only"])
            .trim()
            .is_empty()
    );
    assert_eq!(git(&home, &["worktree", "list"]).lines().count(), 1);
    assert!(!git_dir.join("a3t-replay").exists());
}

#[test]
fn a_held_edit_stays_while_a_pull_with_nothing_local_brings_other_files() {
    let s = Sandbox::new();
    s.setup("alpha");
    s.setup("beta");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nShip it.\n");
    sync(&s, "alpha");
    let edit = format!("---\ntitle: Plan\n---\n\nShip it.\n{CREDENTIAL}\n");
    write(&doc.join("index.md"), &edit);
    sync(&s, "beta");
    write(&docs_dir(&s, "beta").join("other/index.md"), "other\n");
    sync(&s, "beta");

    let text = sync(&s, "alpha");
    assert!(
        text.contains("held back projects/myapp/docs/plan/index.md"),
        "{text}"
    );
    assert!(docs_dir(&s, "alpha").join("other/index.md").is_file());
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), edit);
    assert!(!remote_file(&s, "projects/myapp/docs/plan/index.md").contains("abcdefgh"));
}

#[test]
fn a_folder_from_an_older_set_aside_stops_the_sync_and_is_named() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    write(
        &docs_dir(&s, "alpha").join("plan/index.md"),
        "---\ntitle: Plan\n---\n\nclean\n",
    );
    sync(&s, "alpha");
    write(
        &home.join(".a3t-pending-held/list.json"),
        r#"[{"path":"projects/myapp/docs/plan/new.py","blob":null}]"#,
    );
    write(
        &home.join(".a3t-pending-held/0"),
        &format!("{CREDENTIAL}\n"),
    );
    write(&docs_dir(&s, "alpha").join("other/index.md"), "other\n");

    let out = s.az("alpha", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains(".a3t-pending-held"),
        "{}",
        stderr(&out)
    );
    assert!(!remote_files(&s).contains("other/index.md"));
    assert!(home.join(".a3t-pending-held/0").is_file());
}

#[test]
fn a_stale_index_lock_fails_the_sync_and_the_next_sync_keeps_the_held_edit() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let doc = docs_dir(&s, "alpha").join("plan");
    let clean = "---\ntitle: Plan\n---\n\nclean\n";
    write(&doc.join("index.md"), clean);
    sync(&s, "alpha");
    let edit = format!("{clean}{CREDENTIAL}\n");
    write(&doc.join("index.md"), &edit);
    write(&doc.join("notes.md"), "notes\n");
    let lock = home.join(".git/index.lock");
    write(&lock, "");

    let out = s.az("alpha", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), edit);
    std::fs::remove_file(&lock).unwrap();

    sync(&s, "alpha");
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), edit);
    assert_eq!(
        remote_file(&s, "projects/myapp/docs/plan/index.md"),
        clean.trim_end()
    );
    assert!(remote_files(&s).contains("plan/notes.md"));
    assert!(!doc.join("index.md.held").exists());
}

#[test]
fn a_held_edit_of_crlf_text_stays_in_place_with_autocrlf() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    git(&home, &["config", "core.autocrlf", "true"]);
    let doc = docs_dir(&s, "alpha").join("plan");
    let clean = "---\r\ntitle: Plan\r\n---\r\n\r\nclean\r\n";
    write(&doc.join("index.md"), clean);
    sync(&s, "alpha");
    let edit = format!("{clean}{CREDENTIAL}\r\n");
    write(&doc.join("index.md"), &edit);
    for _ in 0..2 {
        let text = sync(&s, "alpha");
        assert!(
            text.contains("held back projects/myapp/docs/plan/index.md"),
            "{text}"
        );
    }
    assert_eq!(std::fs::read_to_string(doc.join("index.md")).unwrap(), edit);
    let names: Vec<String> = std::fs::read_dir(&doc)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, ["index.md"]);
}

#[test]
fn a_staged_held_file_is_unstaged_and_never_committed() {
    let s = Sandbox::new();
    s.setup("alpha");
    let home = s.a3t_home("alpha");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nclean\n");
    sync(&s, "alpha");
    write(&doc.join("new.py"), &format!("{CREDENTIAL}\n"));
    let edited = format!("---\ntitle: Plan\n---\n\nclean\n{CREDENTIAL}\n");
    write(&doc.join("index.md"), &edited);
    git(&home, &["add", "--", "projects/myapp/docs/plan"]);

    for _ in 0..2 {
        let text = sync(&s, "alpha");
        assert!(
            text.contains("held back projects/myapp/docs/plan/new.py")
                && text.contains("held back projects/myapp/docs/plan/index.md"),
            "{text}"
        );
    }
    assert!(!remote_files(&s).contains("new.py"));
    assert!(!remote_file(&s, "projects/myapp/docs/plan/index.md").contains("abcdefgh"));
    assert!(
        git(&home, &["diff", "--cached", "--name-only"])
            .trim()
            .is_empty()
    );
    assert_eq!(
        std::fs::read_to_string(doc.join("index.md")).unwrap(),
        edited
    );
    assert!(doc.join("new.py").is_file());
}

#[test]
fn held_files_with_odd_names_stay_out_and_their_neighbours_sync() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nx\n");
    for name in ["with space.py", ":colon.py", "*star.py", "[set].py"] {
        write(&doc.join(name), &format!("{CREDENTIAL}\n"));
    }
    write(&doc.join("fine one.txt"), "fine\n");
    write(&doc.join("[set]x.txt"), "fine\n");
    let text = sync(&s, "alpha");
    for name in ["with space.py", ":colon.py", "*star.py", "[set].py"] {
        assert!(
            text.contains(&format!("held back projects/myapp/docs/plan/{name}")),
            "{name}: {text}"
        );
    }
    let remote = remote_files(&s);
    assert!(
        remote.contains("plan/fine one.txt") && remote.contains("plan/[set]x.txt"),
        "{remote}"
    );
    assert!(!remote.contains(".py"), "{remote}");
}

#[test]
fn thousands_of_held_files_never_exceed_the_argument_length() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("plan");
    write(&doc.join("index.md"), "---\ntitle: Plan\n---\n\nx\n");
    let deep = doc.join(format!("{}/{}", "a".repeat(120), "b".repeat(120)));
    for n in 0..4500 {
        write(
            &deep.join(format!("{n:05}-{}.py", "c".repeat(60))),
            &format!("{CREDENTIAL}\n"),
        );
    }
    write(&doc.join("notes.md"), "notes\n");
    let text = sync(&s, "alpha");
    assert_eq!(text.matches("held back ").count(), 4500);
    let remote = remote_files(&s);
    assert!(remote.contains("plan/notes.md"), "{remote}");
    assert!(!remote.contains(".py"));
}
#[test]
fn doctor_names_a_comment_or_record_folder_that_a_failed_fold_left() {
    let s = Sandbox::new();
    s.cache("alpha");
    let docs = docs_dir(&s, "alpha");
    write(&docs.join("plan/index.md"), "x\n");
    event(&docs.join("plan.comments"), "c-20261204T090000000-a");
    write(&docs.join("plan.provenance/r-1.json"), "{}");
    write(
        &docs.join("release.comments/index.md"),
        "a doc named like a log\n",
    );
    let out = s.az("alpha", &s.root, &["doctor"]);
    let text = stdout(&out);
    for left in ["plan.comments", "plan.provenance"] {
        assert!(
            text.contains(&format!("projects/myapp/docs/{left} belongs to no doc")),
            "{left}: {text}"
        );
    }
    assert!(!text.contains("release.comments"), "{text}");
}

#[test]
fn tool_folders_in_a_doc_never_reach_git() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("report");
    write(&doc.join("index.md"), "report\n");
    write(
        &doc.join("pyproject.toml"),
        "[project]\nname = \"report\"\n",
    );
    write(&doc.join(".venv/lib/site.py"), "x\n");
    write(&doc.join("pkg/__pycache__/a.pyc"), "x\n");
    write(&doc.join("web/node_modules/x/index.js"), "x\n");
    sync(&s, "alpha");
    let remote = remote_files(&s);
    assert!(remote.contains("report/pyproject.toml"), "{remote}");
    assert!(
        !remote.contains(".venv")
            && !remote.contains("__pycache__")
            && !remote.contains("node_modules"),
        "{remote}"
    );
}

#[test]
fn search_reads_the_index_of_a_doc_and_no_other_file() {
    let s = Sandbox::new();
    s.cache("alpha");
    let doc = docs_dir(&s, "alpha").join("report");
    write(
        &doc.join("index.md"),
        "---\ntitle: Report\n---\n\nThe zebra.\n",
    );
    write(&doc.join("notes.md"), "The giraffe.\n");
    write(&doc.join("sync.py"), "# the okapi\n");
    let search = |q: &str| stdout(&s.az("alpha", &s.root, &["search", q]));
    assert!(search("zebra").contains("myapp/report"));
    assert_eq!(search("giraffe").trim(), "No matches");
    assert_eq!(search("okapi").trim(), "No matches");
}

#[test]
fn status_and_work_take_a_value_of_their_set_and_change_one_line() {
    let s = Sandbox::new();
    s.setup("alpha");
    let doc = docs_dir(&s, "alpha").join("plan").join("index.md");
    write(&doc, "---\ntitle: Plan\nstatus: draft\n---\n\nShip it.\n");
    let run = |args: &[&str]| s.az("alpha", &s.root, args);
    let out = run(&[
        "docs",
        "status",
        "plan",
        "in_discussion",
        "--project",
        "myapp",
    ]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("plan is now in discussion"),
        "{}",
        stdout(&out)
    );
    let out = run(&["docs", "work", "plan", "in_review", "--project", "myapp"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("the work of plan is now in review"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(&doc).unwrap(),
        "---\ntitle: Plan\nstatus: in_discussion\nwork: in_review\n---\n\nShip it.\n"
    );
    let out = run(&["docs", "work", "plan", "shipped", "--project", "myapp"]);
    assert!(!out.status.success());
    let out = run(&["docs", "status", "plan", "approved", "--project", "myapp"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("only the owner's Approve"),
        "{}",
        stderr(&out)
    );
}
