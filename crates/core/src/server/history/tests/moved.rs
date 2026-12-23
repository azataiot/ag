// The history in the database beside the git history it came from. Git is the
// judge in each test: the real one, on a real data folder.

use super::super::import::{Copy, Held, accept, compare, scan_folder, write};
use super::super::source::Repo;
use super::super::*;
use crate::server::actor::AgentSeat;
use crate::server::{Db, Server};
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::path::PathBuf;

const COPY: &str = ".a3t-pending-server.sqlite";

struct Data {
    _tmp: tempfile::TempDir,
    server: Server,
}

fn ana() -> Actor {
    Actor {
        person_id: 1,
        person: "Ana".into(),
        agent: Some(AgentSeat {
            name: "claude".into(),
            machine: "dev".into(),
            session: "s-1".into(),
            harness_session: None,
        }),
    }
}

fn put(root: &Path, path: &str, bytes: impl AsRef<[u8]>) {
    let file = root.join(path);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, bytes).unwrap();
}

fn mode(root: &Path, path: &str, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(root.join(path), std::fs::Permissions::from_mode(mode)).unwrap();
}

// Every commit of the tests has the same time, so only the order tells them
// apart.
fn commit_as(root: &Path, message: &str) {
    git::run(root, &["add", "--all"]).unwrap();
    let args = [
        "-c",
        "commit.gpgSign=false",
        "commit",
        "--quiet",
        "--allow-empty",
        "-m",
        message,
    ];
    let env = [
        ("GIT_AUTHOR_NAME", "Sam Ö"),
        ("GIT_AUTHOR_EMAIL", "sam@example.invalid"),
        ("GIT_AUTHOR_DATE", "1790000000 +0300"),
        ("GIT_COMMITTER_NAME", "t"),
        ("GIT_COMMITTER_EMAIL", "t@example.invalid"),
        ("GIT_COMMITTER_DATE", "1790000500 +0300"),
    ];
    git::run_with(root, &args, &env).unwrap();
}

fn lines(from: usize, to: usize) -> String {
    (from..to).map(|n| format!("line {n}\n")).collect()
}

fn small() -> Data {
    let tmp = tempfile::tempdir().unwrap();
    let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
    server.init().unwrap();
    put(
        server.root(),
        "projects/demo/docs/plan/index.md",
        "# Plan\n",
    );
    commit_as(server.root(), "plan");
    Data { _tmp: tmp, server }
}

// A data folder whose history has each thing that git can say of a file, and
// two imports of one store, which share the first commits of that store.
fn full() -> Data {
    let data = small();
    let root = data.server.root();
    let home = &data.server.home;
    let binary: Vec<u8> = (0..=255).cycle().take(5000).collect();
    put(root, "projects/demo/docs/plan/shot.png", &binary);
    put(root, "projects/demo/docs/plan/a \"b\"\tü\n.txt", "odd name");
    put(root, "skills/review/SKILL.md", "# Review\n");
    put(root, "skills/review/run.sh", "echo hi\n");
    put(root, "notes/1/todo/index.md", lines(0, 40));
    put(root, "vault/global/api.age", "ciphertext");
    commit_as(root, "many\nfiles in\n\na body\n\nPerson: Nobody");
    put(root, "notes/1/todo/index.md", lines(0, 41));
    commit(root, &Author::Actor(&ana()), "note.edit").unwrap();
    mode(root, "skills/review/run.sh", 0o755);
    commit_as(root, "mode only");
    crate::notes::rename(home, 1, "todo", "later").unwrap();
    commit(root, &Author::Actor(&ana()), "note.rename").unwrap();
    // A move with an edit in one commit.
    std::fs::remove_dir_all(root.join("notes/1/later")).unwrap();
    put(root, "notes/1/someday/index.md", lines(0, 44));
    commit_as(root, "move and edit");
    std::fs::remove_dir_all(root.join("projects/demo/docs/plan")).unwrap();
    commit_as(root, "remove");
    put(root, "projects/demo/docs/plan/index.md", "# Plan\n");
    commit_as(root, "the same text again");
    commit_as(root, "nothing");
    // A file becomes a folder, beside a name that sorts between the two.
    put(root, "user/docs/a", "file");
    put(root, "user/docs/a-b", "beside");
    commit_as(root, "a file");
    std::fs::remove_file(root.join("user/docs/a")).unwrap();
    put(root, "user/docs/a/index.md", "folder");
    std::os::unix::fs::symlink("index.md", root.join("user/docs/a/link")).unwrap();
    commit_as(root, "a folder and a link");
    put(root, "notes/1/twin/index.md", lines(0, 44));
    commit_as(root, "a copy of someday");

    // A ref that sorts before the server's own and shares its changes.
    git::run(root, &["update-ref", "refs/ag/import/0", "HEAD~2"]).unwrap();
    let store = data._tmp.path().join("store");
    std::fs::create_dir_all(&store).unwrap();
    git::run(&store, &["init", "--quiet", "--initial-branch=work"]).unwrap();
    put(&store, "projects/demo/docs/plan/index.md", "# Old plan\n");
    commit_as(&store, "az: sync from mac");
    put(&store, "projects/demo/docs/plan/index.md", "# Older plan\n");
    commit_as(&store, "az: sync from mac");
    let fetch = |name: &str| {
        let from = store.to_string_lossy().to_string();
        git::run(root, &["fetch", "--quiet", &from, &format!("+HEAD:{name}")]).unwrap();
    };
    fetch("refs/ag/import/1");
    fetch("refs/ag/import/1-again");
    put(&store, "memory/claude/a.md", "remember\n");
    commit_as(&store, "az: sync from mac");
    fetch("refs/ag/import/2");
    let db = data.server.open().unwrap();
    db.add_person("Ana").unwrap();
    db.add_person("Sam").unwrap();
    data
}

fn database(data: &Data) -> Connection {
    Connection::open(data.server.db_file()).unwrap()
}

fn text(root: &Path, args: &[&str]) -> String {
    git::run_raw(root, args).unwrap()
}

fn log(root: &Path, args: &[&str]) -> Vec<(String, i64, String, String)> {
    let mut all = vec!["log", "--format=%H%x1f%ct%x1f%an%x1f%s"];
    all.extend(args);
    text(root, &all)
        .lines()
        .map(|line| {
            let f: Vec<&str> = line.split('\u{1f}').collect();
            (f[0].into(), f[1].parse().unwrap(), f[2].into(), f[3].into())
        })
        .collect()
}

fn told(versions: Vec<Version>) -> Vec<(String, i64, String, String)> {
    versions
        .into_iter()
        .map(|v| (v.change, v.at, v.author, v.subject))
        .collect()
}

// Every file under `dir` with its bytes, apart from those named.
fn snapshot(dir: &Path, but: &[&str]) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut files = BTreeMap::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if path.is_symlink() || but.contains(&name.as_str()) {
                continue;
            }
            match path.is_dir() {
                true => folders.push(path),
                false => {
                    let bytes = std::fs::read(&path).unwrap();
                    files.insert(path, bytes);
                }
            }
        }
    }
    files
}

#[test]
fn every_read_answers_as_git_does() {
    let data = full();
    let root = data.server.root();
    let before = snapshot(&root.join(".git"), &["ag-server.lock"]);
    let report = import(&data.server).unwrap();
    assert_eq!(before, snapshot(&root.join(".git"), &["ag-server.lock"]));

    let conn = database(&data);
    let history = History::of(&conn).unwrap();
    let mut paths = BTreeSet::new();
    let mut seen = 0;
    for name in [
        MAIN,
        "refs/ag/import/0",
        "refs/ag/import/1",
        "refs/ag/import/1-again",
        "refs/ag/import/2",
    ] {
        let commits = text(root, &["rev-list", name]);
        assert_eq!(
            history.tip(name).unwrap().as_deref(),
            commits.lines().next(),
            "{name}"
        );
        assert!(
            report
                .refs
                .contains(&(name.to_string(), commits.lines().count()))
        );
        for id in commits.lines() {
            seen += 1;
            let mut want = BTreeMap::new();
            for line in text(root, &["ls-tree", "-r", "-z", id]).split_terminator('\0') {
                let (meta, path) = line.split_once('\t').unwrap();
                let meta: Vec<&str> = meta.split(' ').collect();
                let kind = match meta[0] {
                    "120000" => Kind::Link,
                    mode => Kind::File {
                        executable: mode == "100755",
                    },
                };
                let entry = Entry {
                    kind,
                    text: meta[2].to_string(),
                };
                let bytes = git::blob(root, id, path).unwrap();
                assert_eq!(history.text(&entry.text).unwrap(), bytes, "{path} at {id}");
                want.insert(path.to_string(), entry);
            }
            paths.extend(want.keys().cloned());
            assert_eq!(history.files_at(id, "").unwrap(), want, "the tree at {id}");
            for folder in ["skills/review", "user/docs/a", "projects/demo"] {
                let mut inside = want.clone();
                inside.retain(|p, _| p.starts_with(&format!("{folder}/")));
                assert_eq!(history.files_at(id, folder).unwrap(), inside);
            }
            for path in &paths {
                assert_eq!(history.file_at(id, path).unwrap().as_ref(), want.get(path));
            }
            for length in [10, 40] {
                assert_eq!(history.find(&id[..length]).unwrap(), id);
            }
        }
    }
    assert!(seen > 15 && paths.len() > 12, "{seen} {}", paths.len());

    for folder in ["skills/review", "user/docs/a", "projects/demo/docs/plan"] {
        paths.insert(folder.to_string());
    }
    for path in &paths {
        let want = log(root, &[MAIN, "--", &format!(":(literal){path}")]);
        assert_eq!(told(history.versions(path, 500).unwrap()), want, "{path}");
        if want.len() > 1 {
            assert_eq!(told(history.versions(path, 1).unwrap()), want[..1]);
        }
    }
    for note in ["todo", "later", "someday"] {
        let path = format!("notes/1/{note}/index.md");
        let want = log(root, &["--follow", MAIN, "--", &path]);
        let have = history.versions_through_moves(&path, 500).unwrap();
        assert_eq!(told(have), want, "{note}");
        let first = history.versions_through_moves(&path, 2).unwrap();
        assert_eq!(told(first), want[..2.min(want.len())], "{note}");
    }
    let someday = history
        .versions_through_moves("notes/1/someday/index.md", 500)
        .unwrap();
    let names: Vec<&str> = someday.iter().map(|v| v.path.as_str()).collect();
    assert_eq!(
        names,
        [
            "notes/1/someday/index.md",
            "notes/1/later/index.md",
            "notes/1/todo/index.md",
            "notes/1/todo/index.md",
        ]
    );
    // Git takes the copy for a move, and the history does not.
    assert_eq!(
        history
            .versions_through_moves("notes/1/twin/index.md", 9)
            .unwrap()
            .len(),
        1
    );
    assert_eq!(report.notes, [("notes/1/twin".to_string(), 4)]);
    assert!(report.lines().iter().any(|l| l.contains("notes/1/twin")));
}

#[test]
fn a_short_id_names_one_change_or_none() {
    let data = small();
    import(&data.server).unwrap();
    let conn = database(&data);
    for id in ["abcdef1234", "abcdef1299"] {
        conn.execute(
            "INSERT INTO changes (id, ref, at, author, subject, state)
             VALUES (?1, 'x', 0, 'a', 's', 'done')",
            [format!("{id}{}", "0".repeat(30))],
        )
        .unwrap();
    }
    let history = History::of(&conn).unwrap();
    let kind = |start: &str| history.find(start).unwrap_err().kind();
    assert_eq!(kind("abcdef12"), crate::ErrorKind::Conflict);
    assert!(history.find("ABCDEF123").unwrap().starts_with("abcdef1234"));
    assert_eq!(kind("abcdef13"), crate::ErrorKind::NotFound);
    assert_eq!(kind("abcdef"), crate::ErrorKind::Invalid);
    assert_eq!(kind("abcdef1%"), crate::ErrorKind::Invalid);
}

#[test]
fn the_check_names_each_difference() {
    let data = full();
    let root = data.server.root();
    put(root, ".git/info/exclude", "*.log\n");
    put(root, "projects/demo/docs/plan/build.log", "hidden");
    let repo = Repo::open(root).unwrap();
    let held = Held::take(&data.server.db_file()).unwrap();
    let copy = Copy::of(&data.server.db_file(), root).unwrap();
    let scan = scan_folder(&repo, root).unwrap();
    write(&copy.open().unwrap(), &repo, root, scan).unwrap();
    let conn = copy.open().unwrap();
    let check = || compare(&conn, &repo, root, &held.tables).unwrap();
    assert_eq!(check(), Vec::<String>::new());

    conn.pragma_update(None, "foreign_keys", "OFF").unwrap();
    let seq = |subject: &str| -> i64 {
        conn.query_row(
            "SELECT max(seq) FROM changes WHERE subject = ?1",
            [subject],
            |r| r.get(0),
        )
        .unwrap()
    };
    let (mode, again, link) = (
        seq("mode only"),
        seq("the same text again"),
        seq("a folder and a link"),
    );
    let (moved, nothing, added) = (
        seq("move and edit"),
        seq("nothing"),
        seq("history: files that git never had"),
    );
    let hidden = "projects/demo/docs/plan/build.log";
    let cases = [
        ("UPDATE texts SET packed = (SELECT packed FROM texts WHERE size = 9 LIMIT 1), size = 9 WHERE size = 5000".to_string(), "has other bytes"),
        ("UPDATE texts SET packed = x'00' WHERE size = 5000".into(), "is damaged"),
        ("DELETE FROM texts WHERE size = 5000".into(), "is missing"),
        ("INSERT INTO texts SELECT 'ab', size, packed FROM texts LIMIT 1".into(), "the text ab belongs to no change"),
        (format!("DELETE FROM changes WHERE seq = {nothing}"), "of refs/heads/main is missing"),
        ("INSERT INTO changes (id, ref, at, author, subject, state) VALUES ('ff', 'refs/heads/main', 0, '', '', 'done')".into(), "there is no change ff in git"),
        (format!("UPDATE changes SET seq = 900 + seq WHERE seq = {nothing}"), "is out of its order"),
        (format!("UPDATE changes SET author = 'Sam' WHERE seq = {mode}"), "has another author"),
        (format!("UPDATE changes SET subject = 'x' WHERE seq = {mode}"), "has another subject"),
        (format!("UPDATE changes SET at = at + 1 WHERE seq = {mode}"), "has another time"),
        (format!("UPDATE changes SET parent = NULL WHERE seq = {mode}"), "has another parent"),
        (format!("UPDATE changes SET git = x'00' WHERE seq = {mode}"), "has another commit"),
        (format!("UPDATE changes SET state = 'started' WHERE seq = {mode}"), "a state or a log event"),
        (format!("UPDATE changes SET action = 'x' WHERE seq = {mode}"), "a state or a log event"),
        (format!("UPDATE changes SET ref = 'refs/ag/import/2' WHERE seq = {mode}"), "is not one of refs/ag/import/2"),
        ("DELETE FROM change_refs WHERE name = 'refs/ag/import/1-again'".into(), "the ref refs/ag/import/1-again is missing"),
        ("INSERT INTO change_refs SELECT 'refs/x', tip FROM change_refs LIMIT 1".into(), "there is no ref refs/x in git"),
        ("UPDATE change_refs SET tip = (SELECT tip FROM change_refs WHERE name = 'refs/heads/main') WHERE name = 'refs/ag/import/1'".into(), "the ref refs/ag/import/1 is at"),
        (format!("UPDATE change_files SET after_executable = 0 WHERE seq = {mode}"), "skills/review/run.sh is not as in git"),
        (format!("DELETE FROM change_files WHERE seq = {again}"), "projects/demo/docs/plan/index.md is missing in the change"),
        (format!("INSERT INTO change_files SELECT {nothing}, path, after_kind, after_text, after_executable, after_kind, after_text, after_executable, NULL FROM change_files WHERE seq = {again}"), "is one too many in the change"),
        (format!("UPDATE change_files SET before_text = after_text, before_kind = 'file' WHERE seq = {again}"), "was not so before it"),
        (format!("UPDATE change_files SET after_kind = 'file' WHERE seq = {link} AND after_kind = 'link'"), "the complete file tree after the change"),
        (format!("UPDATE change_files SET moved_from = NULL WHERE seq = {moved}"), "notes/1/someday/index.md is not as in git"),
        (format!("DELETE FROM change_files WHERE seq = {added}"), "projects/demo/docs/plan/build.log is missing in the change"),
        (format!("INSERT INTO change_files SELECT {added}, 'user/x', before_kind, before_text, before_executable, after_kind, after_text, after_executable, NULL FROM change_files WHERE seq = {added} AND path = '{hidden}'"), "user/x is one too many"),
        (format!("DELETE FROM changes WHERE seq = {added}"), "the files that git never had is missing"),
        (format!("UPDATE changes SET author = 'Sam' WHERE seq = {added}"), "is not as the import writes it"),
        (format!("UPDATE changes SET action = 'x' WHERE seq = {added}"), "has a log event"),
        ("UPDATE people SET name = 'Eve' WHERE name = 'Sam'".into(), "the table people has other content"),
        ("DELETE FROM people WHERE name = 'Sam'".into(), "the table people has 2 rows, and 1 in the copy"),
        ("INSERT INTO people (name, created_at) VALUES ('Eve', 0)".into(), "the table people has 2 rows, and 3 in the copy"),
        ("CREATE TABLE extra (x)".into(), "the table extra, which is one too many"),
        ("DROP INDEX events_at".into(), "the copy lacks the index events_at"),
    ];
    for (change, want) in cases {
        conn.execute_batch("BEGIN").unwrap();
        conn.execute_batch(&change).unwrap();
        let found = check();
        conn.execute_batch("ROLLBACK").unwrap();
        assert!(
            found.iter().any(|line| line.contains(want)),
            "{change}\nwant: {want}\nfound: {found:#?}"
        );
    }
    assert_eq!(check(), Vec::<String>::new());
}

#[test]
fn a_copy_that_differs_never_takes_the_place() {
    let data = small();
    let (root, file) = (data.server.root(), data.server.db_file());
    let repo = Repo::open(root).unwrap();
    let held = Held::take(&file).unwrap();
    let copy = Copy::of(&file, root).unwrap();
    let scan = scan_folder(&repo, root).unwrap();
    write(&copy.open().unwrap(), &repo, root, scan).unwrap();
    copy.open()
        .unwrap()
        .execute("UPDATE changes SET at = 0 WHERE subject = 'plan'", [])
        .unwrap();
    let before = std::fs::read(&file).unwrap();
    let error = accept(copy, held, &repo, root, &file).unwrap_err();
    assert!(error.to_string().contains("has another time"), "{error}");
    assert!(before == std::fs::read(&file).unwrap());
    assert!(!root.join(COPY).exists());
}

#[test]
fn a_change_that_is_not_done_is_not_read() {
    let data = small();
    import(&data.server).unwrap();
    let conn = database(&data);
    let head = git::head_id(data.server.root()).unwrap().unwrap();
    let path = "projects/demo/docs/plan/index.md";
    let history = History::of(&conn).unwrap();
    assert!(history.file_at(&head, path).unwrap().is_some());
    conn.execute(
        "UPDATE changes SET state = 'started' WHERE id = ?1",
        [&head],
    )
    .unwrap();
    assert!(history.find(&head).is_err());
    assert!(history.file_at(&head, path).is_err());
    assert!(history.files_at(&head, "").is_err());
    assert!(history.versions(path, 9).unwrap().is_empty());
    assert!(history.versions_through_moves(path, 9).unwrap().is_empty());
}

#[test]
fn files_that_git_never_had_come_in_and_the_rest_is_named() {
    let data = small();
    let root = data.server.root();
    // Rules that hide a file from git by mistake: of the host, and of a doc.
    put(root, ".git/info/exclude", "*.log\n");
    put(root, "projects/demo/docs/plan/.gitignore", "*.csv\n");
    commit_as(root, "an ignore rule in a doc");
    put(root, "projects/demo/docs/plan/build.log", "log");
    put(root, "projects/demo/docs/plan/run.log", "log");
    mode(root, "projects/demo/docs/plan/run.log", 0o755);
    put(root, "projects/demo/docs/plan/cost.csv", "a,b");
    // Rules of the server itself.
    put(root, "projects/demo/local/mine.txt", "x");
    put(root, "projects/demo/docs/plan/.venv/bin/x", "x");
    put(root, "memory/claude/state.json", "{}");
    put(root, "memory/claude/state.sqlite", "db");
    put(root, "skills/.review.old/run.log", "x");
    let report = import(&data.server).unwrap();
    let added = [
        "projects/demo/docs/plan/build.log",
        "projects/demo/docs/plan/cost.csv",
        "projects/demo/docs/plan/run.log",
    ];
    assert_eq!(report.added, added);
    let left_out = |rule: &str| report.left_out[rule].clone();
    assert_eq!(
        left_out("a project's local folder"),
        ["projects/demo/local/mine.txt"]
    );
    assert_eq!(
        left_out("a memory file that is not Markdown"),
        ["memory/claude/state.json"]
    );
    assert!(
        left_out("a database or its side files").contains(&"memory/claude/state.sqlite".into())
    );
    assert_eq!(
        left_out("staging of a write"),
        ["skills/.review.old/run.log"]
    );
    assert_eq!(left_out("the server's config"), ["config.toml"]);
    let lines = report.lines();
    assert!(lines.contains(&"left out 1 files, a tool's folder in a doc:".to_string()));

    let conn = database(&data);
    let history = History::of(&conn).unwrap();
    let tip = history.tip(MAIN).unwrap().unwrap();
    let head = git::head_id(root).unwrap().unwrap();
    let mut want = history.files_at(&head, "").unwrap();
    for path in added {
        let entry = Entry {
            kind: Kind::File {
                executable: path.ends_with("run.log"),
            },
            text: text_id(&std::fs::read(root.join(path)).unwrap()),
        };
        want.insert(path.to_string(), entry);
        let versions = history.versions(path, 9).unwrap();
        assert_eq!(versions.len(), 1, "{path}");
        assert_eq!(versions[0].author, "ag server");
    }
    assert_eq!(history.files_at(&tip, "").unwrap(), want);
}

#[test]
fn an_import_that_stops_leaves_the_server_as_it_was() {
    type Break = fn(&Path);
    let cases: [(&str, Break, &str); 12] = [
        (
            "an edit by hand",
            |root| put(root, "projects/demo/docs/plan/index.md", "# Changed\n"),
            "projects/demo/docs/plan/index.md is not as in the last commit",
        ),
        (
            "a mode by hand",
            |root| mode(root, "projects/demo/docs/plan/index.md", 0o755),
            "projects/demo/docs/plan/index.md is not as in the last commit",
        ),
        (
            "a file removed by hand",
            |root| std::fs::remove_file(root.join("projects/demo/docs/plan/index.md")).unwrap(),
            "projects/demo/docs/plan/index.md is in the last commit, and not in the folder",
        ),
        (
            "a plain file in the vault",
            |root| put(root, "vault/global/api.json", "{}"),
            "vault/global/api.json is not in git",
        ),
        (
            "a path that no rule knows",
            |root| put(root, "backup/old.txt", "x"),
            "backup/old.txt is not in git",
        ),
        (
            "a lost object",
            |root| {
                put(root, "user/docs/a.md", "gone");
                commit_as(root, "a");
                put(root, "user/docs/a.md", "here");
                commit_as(root, "b");
                let id = text_id(b"gone");
                let file = format!(".git/objects/{}/{}", &id[..2], &id[2..]);
                std::fs::remove_file(root.join(file)).unwrap();
            },
            "lacks its blob",
        ),
        (
            "a merge",
            |root| {
                git::run(root, &["checkout", "--quiet", "-b", "side", "HEAD~1"]).unwrap();
                commit_as(root, "side");
                git::run(root, &["checkout", "--quiet", "main"]).unwrap();
                let tree = git::run(root, &["rev-parse", "main^{tree}"]).unwrap();
                let args = [
                    "-c",
                    "user.name=t",
                    "-c",
                    "user.email=t@example.invalid",
                    "commit-tree",
                    &tree,
                    "-p",
                    "main",
                    "-p",
                    "side",
                    "-m",
                    "merge",
                ];
                let merge = git::run(root, &args).unwrap();
                git::run(root, &["update-ref", "refs/heads/main", &merge]).unwrap();
            },
            "two parents",
        ),
        (
            "another branch",
            |root| {
                git::run(root, &["checkout", "--quiet", "-b", "side"]).unwrap();
            },
            "is on refs/heads/side",
        ),
        (
            "a history cut short",
            |root| {
                let head = git::run(root, &["rev-parse", "HEAD"]).unwrap();
                put(root, ".git/shallow", format!("{head}\n"));
            },
            "is a shallow one",
        ),
        (
            "a repo inside",
            |root| {
                let head = git::run(root, &["rev-parse", "HEAD"]).unwrap();
                let entry = format!("160000,{head},projects/demo/pages/site");
                git::run(root, &["update-index", "--add", "--cacheinfo", &entry]).unwrap();
                git::run(
                    root,
                    &[
                        "-c",
                        "user.name=t",
                        "-c",
                        "user.email=t@example.invalid",
                        "commit",
                        "-qm",
                        "x",
                    ],
                )
                .unwrap();
            },
            "projects/demo/pages/site in commit",
        ),
        (
            "a rename halfway",
            |root| {
                let db = Db::open(&root.join("server.sqlite")).unwrap();
                db.set_setting(crate::server::db::RENAME_KEY, Some("demo\nmyapp\nmoving"))
                    .unwrap();
            },
            "stopped before its end",
        ),
        (
            "a database of another ag",
            |root| {
                Connection::open(root.join("server.sqlite"))
                    .unwrap()
                    .pragma_update(None, "user_version", 20)
                    .unwrap();
            },
            "is at version 20",
        ),
    ];
    for (name, break_it, want) in cases {
        let data = small();
        let root = data.server.root();
        break_it(root);
        let but = ["ag-server.lock", "server.sqlite-wal", "server.sqlite-shm"];
        let before = snapshot(root, &but);
        let error = import(&data.server).unwrap_err().to_string();
        assert!(error.contains(want), "{name}: {error}");
        assert!(before == snapshot(root, &but), "{name} changed a file");
    }
}

#[test]
fn only_an_ag_that_knows_the_history_opens_the_database() {
    let data = small();
    import(&data.server).unwrap();
    let mark: i32 = database(&data)
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .unwrap();
    assert_eq!(mark, MARK);
    let version: i64 = database(&data)
        .pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap();
    // 0.29.0 knows only the number.
    assert!(version > 21);
    let refused = |data: &Data| data.server.open().err().unwrap().to_string();
    assert!(refused(&data).contains("this ag still writes it to git"));
    assert!(
        import(&data.server)
            .unwrap_err()
            .to_string()
            .contains("already")
    );
    // An ag whose own step has the number of the history sees the mark.
    database(&data)
        .pragma_update(None, "user_version", 21)
        .unwrap();
    assert!(refused(&data).contains("this ag still writes it to git"));
    database(&data)
        .pragma_update(None, "application_id", 7)
        .unwrap();
    assert!(refused(&data).contains("format"));
}

// The files of a server that was killed: they are copied while it is open.
fn killed(data: &Data, name: &str) -> Server {
    let db = data.server.open().unwrap();
    db.add_person(name).unwrap();
    let to = data._tmp.path().join(format!("killed-{name}"));
    let copied = std::process::Command::new("cp")
        .arg("-R")
        .arg(data.server.root())
        .arg(&to)
        .status()
        .unwrap();
    assert!(copied.success());
    let server = Server::locate(Some(&to)).unwrap();
    assert!(
        std::fs::metadata(to.join("server.sqlite-wal"))
            .unwrap()
            .len()
            > 0
    );
    // The row is only in the -wal file.
    let alone = data._tmp.path().join(format!("alone-{name}.sqlite"));
    std::fs::copy(to.join("server.sqlite"), &alone).unwrap();
    assert!(!people(&alone).contains(&name.to_string()));
    server
}

fn people(database: &Path) -> Vec<String> {
    let conn = Connection::open(database).unwrap();
    let mut names = conn.prepare("SELECT name FROM people ORDER BY id").unwrap();
    names
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
}

#[test]
fn an_import_and_a_restore_keep_the_rows_that_wait_in_the_wal_file() {
    let data = small();
    let server = killed(&data, "Ana");
    let saved = killed(&data, "Sam");
    // An import that stops leaves the waiting rows where they are.
    put(server.root(), "backup.txt", "x");
    let before = std::fs::read(server.db_file()).unwrap();
    import(&server).unwrap_err();
    assert!(before == std::fs::read(server.db_file()).unwrap());
    std::fs::remove_file(server.root().join("backup.txt")).unwrap();
    import(&server).unwrap();
    assert_eq!(people(&server.db_file()), ["Ana"]);
    restore(&server, &saved.db_file()).unwrap();
    assert_eq!(people(&server.db_file()), ["Ana", "Sam"]);
    assert_eq!(server.open().unwrap().people().unwrap().len(), 2);

    // The rows of a replaced database do not come back from its -wal file.
    let other = killed(&data, "Eve");
    restore(&other, &saved.db_file()).unwrap();
    assert_eq!(people(&other.db_file()), ["Ana", "Sam"]);
    use std::os::unix::fs::PermissionsExt;
    let meta = std::fs::metadata(other.db_file()).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);
}

#[test]
fn a_stop_before_the_swap_leaves_a_whole_database() {
    let data = small();
    let server = killed(&data, "Ana");
    let file = server.db_file();
    let held = Held::take(&file).unwrap();
    // Nobody else writes while the import reads.
    let other = Connection::open(&file).unwrap();
    other
        .busy_timeout(std::time::Duration::from_millis(50))
        .unwrap();
    assert!(
        other
            .execute(
                "INSERT INTO people (name, created_at) VALUES ('Eve', 0)",
                []
            )
            .is_err()
    );
    drop(other);
    held.settle().unwrap();
    // The side files are gone and the copy is not there yet.
    for side in ["server.sqlite-wal", "server.sqlite-shm"] {
        let _ = std::fs::remove_file(server.root().join(side));
    }
    assert_eq!(people(&file), ["Ana"]);
}

#[test]
fn an_older_ag_never_commits_a_copy_that_a_stop_left() {
    let data = small();
    let root = data.server.root();
    for name in ["", "-wal", "-shm", "-journal"] {
        put(root, &format!("{COPY}{name}"), "left");
    }
    assert_eq!(commit(root, &Author::Server, "a write").unwrap(), None);
    import(&data.server).unwrap();
    assert!(!root.join(COPY).exists());

    let bare = small();
    let root = bare.server.root();
    put(root, ".gitignore", "/server.sqlite*\n/config.toml\n");
    commit_as(root, "other rules");
    let error = import(&bare.server).unwrap_err().to_string();
    assert!(error.contains(".a3t-pending-*"), "{error}");
}

// The live server's history in size: run it alone, on an optimized build. The
// peak of git counts the generator too.
#[test]
#[ignore = "writes about 2 GB and takes a minute"]
fn a_history_of_the_live_size_moves_in_little_memory() {
    let data = small();
    let root = data.server.root();
    let started = std::time::Instant::now();
    generate(root);
    println!("generated in {:.0?}", started.elapsed());
    peaks("before the import");
    let started = std::time::Instant::now();
    let report = import(&data.server).unwrap();
    println!("imported in {:.1?}", started.elapsed());
    peaks("after the import");
    let size = std::fs::metadata(data.server.db_file()).unwrap().len();
    println!("{} changes, {} texts", report.changes, report.texts);
    println!("the database has {} MB", size / 1_000_000);
    println!("{}", text(root, &["count-objects", "-vH"]));
    assert!(report.changes >= 4100 && report.texts >= 15_000);
}

fn peaks(when: &str) {
    for (who, of) in [("ag", libc::RUSAGE_SELF), ("git", libc::RUSAGE_CHILDREN)] {
        // SAFETY: getrusage fills the struct it is given.
        let used = unsafe {
            let mut used: libc::rusage = std::mem::zeroed();
            libc::getrusage(of, &mut used);
            used
        };
        // Linux counts in units of 1024 bytes, macOS in bytes.
        let unit = if cfg!(target_os = "macos") { 1 } else { 1024 };
        let peak = used.ru_maxrss * unit / 1_000_000;
        println!("{when}, {who} had peaked at {peak} MB");
    }
}

// 4,100 commits and 15,000 texts of 640 MB in all, over main and two imported
// stores. Half of the bytes are words, half are noise like an image.
fn generate(root: &Path) {
    let mut seed = 7u64;
    let mut next = move || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let mut child = std::process::Command::new("git")
        .arg("-C")
        .arg(root)
        .args(["fast-import", "--quiet", "--force"])
        .stdin(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = std::io::BufWriter::new(child.stdin.take().unwrap());
    let size = 640_000_000 / 15_000;
    let mut written = 0;
    for (name, commits, texts) in [
        ("refs/ag/import/1", 700, 2600),
        ("refs/ag/import/2", 680, 2500),
        (MAIN, 2720, 9900),
    ] {
        for at in 0..commits {
            let message = format!("write {at}");
            writeln!(out, "commit {name}").unwrap();
            writeln!(
                out,
                "author Ana <ag@server> {} +0000",
                1_790_000_000 + at / 3
            )
            .unwrap();
            writeln!(
                out,
                "committer t <t@example.invalid> {} +0000",
                1_790_000_000 + at / 3
            )
            .unwrap();
            writeln!(out, "data {}\n{message}", message.len()).unwrap();
            if at == 0 && name == MAIN {
                writeln!(out, "from {MAIN}^0").unwrap();
            }
            for _ in 0..(texts * (at + 1) / commits - texts * at / commits) {
                let noise = written % 2 == 0;
                let mut bytes = Vec::with_capacity(size + 8);
                while bytes.len() < size {
                    match noise {
                        true => bytes.extend_from_slice(&next().to_le_bytes()),
                        false => {
                            let word = format!("w{} ", next() % 5000);
                            bytes.extend_from_slice(word.as_bytes());
                        }
                    }
                }
                let folder = written % 1200;
                let path = match noise {
                    true => format!("projects/p{}/docs/d{folder}/shot.png", folder % 20),
                    false if folder % 12 == 1 => format!("notes/1/n{folder}/index.md"),
                    false => format!("projects/p{}/docs/d{folder}/index.md", folder % 20),
                };
                writeln!(out, "M 100644 inline {path}\ndata {}", bytes.len()).unwrap();
                out.write_all(&bytes).unwrap();
                writeln!(out).unwrap();
                written += 1;
            }
        }
    }
    drop(out);
    assert!(child.wait().unwrap().success());
    git::run(root, &["reset", "--quiet", "--hard", MAIN]).unwrap();
}
