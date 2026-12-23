// The parts that the first import got wrong: refs that git leaves out, a
// database that is replaced while others use it, and files that a rule hid.

use super::super::import::{
    Copy, Held, accept, restore_with, saved_copy, scan_folder, which_is_there, write,
};
use super::super::source::Repo;
use super::super::*;
use super::moved::*;
use crate::server::{Server, db};
use rusqlite::Connection;

type Break = fn(&Path);

#[test]
fn a_ref_that_git_cannot_read_stops_the_import() {
    let cases: [(&str, Break); 5] = [
        ("a folder that cannot be read", |root| {
            mode(root, ".git/refs/ag/import", 0o000);
        }),
        ("a ref that names nothing", |root| {
            put(root, ".git/refs/ag/import/2", "not an id\n");
        }),
        ("an empty ref", |root| {
            put(root, ".git/refs/ag/import/2", "");
        }),
        ("a symbolic ref to no ref", |root| {
            put(root, ".git/refs/ag/import/2", "ref: refs/heads/gone\n");
        }),
        ("a name that git refuses", |root| {
            std::fs::copy(
                root.join(".git/refs/ag/import/1"),
                root.join(".git/refs/ag/import/a..b"),
            )
            .unwrap();
        }),
    ];
    for (name, break_it) in cases {
        let data = small();
        let root = data.server.root();
        git::run(root, &["update-ref", "refs/ag/import/1", "HEAD"]).unwrap();
        break_it(root);
        let error = import(&data.server).err().map(|e| e.to_string());
        if name.starts_with("a folder") {
            mode(root, ".git/refs/ag/import", 0o755);
        }
        let error = error.unwrap_or_else(|| panic!("{name} did not stop the import"));
        assert!(error.contains("refs/ag/import"), "{name}: {error}");
        assert!(data.server.open().is_ok(), "{name}");
    }
}

#[test]
fn refs_in_every_form_come_in() {
    let data = small();
    let root = data.server.root();
    for name in ["refs/ag/import/1", "refs/ag/import/2"] {
        git::run(root, &["update-ref", name, "HEAD~1"]).unwrap();
    }
    git::run(root, &["pack-refs", "--all"]).unwrap();
    git::run(root, &["update-ref", "refs/ag/import/2", "HEAD"]).unwrap();
    git::run(root, &["symbolic-ref", "refs/ag/last", "refs/ag/import/2"]).unwrap();
    let report = import(&data.server).unwrap();
    let refs: Vec<(&str, usize)> = report.refs.iter().map(|(n, c)| (n.as_str(), *c)).collect();
    assert_eq!(
        refs,
        [
            (MAIN, 2),
            ("refs/ag/import/1", 1),
            ("refs/ag/import/2", 2),
            ("refs/ag/last", 2)
        ]
    );
}

#[test]
fn a_restore_takes_no_database_that_another_program_has_open() {
    let data = small();
    let saved = killed(&data, "Sam");
    let server = killed(&data, "Ana");
    let other = Connection::open(server.db_file()).unwrap();
    other
        .execute(
            "INSERT INTO people (name, created_at) VALUES ('Eve', 0)",
            [],
        )
        .unwrap();
    let error = restore(&server, &saved.db_file()).unwrap_err().to_string();
    assert!(error.contains("another program"), "{error}");
    drop(other);
    assert_eq!(people(&server.db_file()), ["Sam", "Ana", "Eve"]);
}

#[test]
fn a_restore_takes_only_a_database_of_ag() {
    let data = small();
    let server = killed(&data, "Ana");
    let make = |name: &str, setup: &str| {
        let file = data._tmp.path().join(name);
        Connection::open(&file)
            .unwrap()
            .execute_batch(setup)
            .unwrap();
        file
    };
    let newer = killed(&data, "Sam").db_file();
    Connection::open(&newer)
        .unwrap()
        .pragma_update(None, "user_version", 99)
        .unwrap();
    let empty = data._tmp.path().join("empty.sqlite");
    std::fs::write(&empty, "").unwrap();
    let lacks = killed(&data, "Kim").db_file();
    Connection::open(&lacks)
        .unwrap()
        .execute_batch("DROP TABLE tasks")
        .unwrap();
    for file in [
        make("other.sqlite", "CREATE TABLE songs (name TEXT)"),
        make(
            "same-number.sqlite",
            &format!(
                "CREATE TABLE people (id INTEGER, name TEXT); PRAGMA user_version = {}",
                db::VERSION
            ),
        ),
        newer,
        empty,
        lacks,
    ] {
        let error = restore(&server, &file)
            .err()
            .unwrap_or_else(|| panic!("{} was restored", file.display()))
            .to_string();
        assert!(error.contains("database of an ag server"), "{error}");
        assert_eq!(people(&server.db_file()), ["Ana"], "{}", file.display());
    }
}

// The files of a server at this moment, as a kill would leave them.
fn as_killed(data: &Data, server: &Server, name: &str) -> Server {
    let to = data._tmp.path().join(name);
    let copied = std::process::Command::new("cp")
        .arg("-R")
        .arg(server.root())
        .arg(&to)
        .status()
        .unwrap();
    assert!(copied.success());
    Server::locate(Some(&to)).unwrap()
}

// A saved database that takes many parts to write.
fn large(data: &Data) -> Server {
    let saved = killed(data, "Sam");
    let conn = Connection::open(saved.db_file()).unwrap();
    conn.execute(
        "INSERT INTO settings (key, value) VALUES ('large', hex(zeroblob(8000000)))",
        [],
    )
    .unwrap();
    saved
}

#[test]
fn a_kill_during_the_replacement_leaves_the_old_or_the_new_database() {
    let data = small();
    let saved = large(&data);
    let server = killed(&data, "Ana");
    let copy = saved_copy(&saved.db_file(), server.root(), || Ok(())).unwrap();
    let held = Held::over(&server.db_file()).unwrap();
    let before = as_killed(&data, &server, "before");
    assert_eq!(people(&before.db_file()), ["Sam", "Ana"]);
    let mut parts = 0;
    let mut most = 0;
    held.replace_with(&copy, || {
        parts += 1;
        let stopped = as_killed(&data, &server, &format!("part-{parts}"));
        let waiting = stopped.root().join("server.sqlite-wal");
        most = most.max(std::fs::metadata(waiting).unwrap().len());
        assert!(!stopped.root().join("server.sqlite-journal").exists());
        // An older ag opens it too.
        let db = stopped.open().unwrap();
        assert_eq!(db.people().unwrap().len(), 2);
        drop(db);
        assert_eq!(people(&stopped.db_file()), ["Sam", "Ana"]);
        Ok(())
    })
    .unwrap();
    // The new rows were partly on the disk at one of those moments.
    assert!(parts > 2 && most > 1_000_000, "{parts} {most}");
    for side in ["-wal", "-shm", "-journal"] {
        let side = format!("server.sqlite{side}");
        assert!(!server.root().join(&side).exists(), "{side} is left");
    }
    assert_eq!(people(&server.db_file()), ["Sam"]);
}

#[test]
fn a_replacement_that_ends_in_an_error_says_which_database_is_there() {
    let data = small();
    let saved = large(&data);
    let server = killed(&data, "Ana");
    let copy = saved_copy(&saved.db_file(), server.root(), || Ok(())).unwrap();
    let mut parts = 0;
    let held = Held::over(&server.db_file()).unwrap();
    let error = held
        .replace_with(&copy, || {
            parts += 1;
            match parts {
                3 => Err(Error::new("the disk is full")),
                _ => Ok(()),
            }
        })
        .unwrap_err()
        .to_string();
    assert!(error.starts_with("nothing changed"), "{error}");
    assert!(error.contains("the disk is full"), "{error}");
    assert_eq!(people(&server.db_file()), ["Sam", "Ana"]);

    let held = Held::over(&server.db_file()).unwrap();
    held.replace_with(&copy, || Ok(())).unwrap();
    let failed = Error::new("the disk is gone");
    let error = which_is_there(&server.db_file(), &copy, &failed).to_string();
    assert!(error.starts_with("the new database is in place"), "{error}");
    let gone = data._tmp.path().join("gone.sqlite");
    let error = which_is_there(&gone, &copy, &failed).to_string();
    assert!(error.contains("the old database or the new one"), "{error}");
}

#[test]
fn a_writer_waits_until_the_replacement_is_complete() {
    let data = small();
    let saved = large(&data);
    let server = killed(&data, "Ana");
    let database = server.db_file();
    let copy = saved_copy(&saved.db_file(), server.root(), || Ok(())).unwrap();
    let held = Held::over(&database).unwrap();
    let (tell, told) = std::sync::mpsc::channel();
    let writer = std::thread::spawn({
        let database = database.clone();
        move || {
            let conn = Connection::open(database).unwrap();
            conn.busy_timeout(std::time::Duration::from_secs(60))
                .unwrap();
            tell.send("open").unwrap();
            conn.execute(
                "INSERT INTO people (name, created_at) VALUES ('Eve', 0)",
                [],
            )
            .unwrap();
            tell.send("written").unwrap();
        }
    });
    assert_eq!(told.recv().unwrap(), "open");
    held.replace_with(&copy, || {
        let wait = std::time::Duration::from_millis(20);
        assert!(told.recv_timeout(wait).is_err(), "it wrote during it");
        Ok(())
    })
    .unwrap();
    writer.join().unwrap();
    // Its row is in the new database, not in a file that is gone.
    assert_eq!(people(&database), ["Sam", "Eve"]);
}

#[test]
fn a_command_that_waits_for_the_import_finds_the_history() {
    let data = small();
    let root = data.server.root();
    let repo = Repo::open(root).unwrap();
    let held = Held::take(&data.server.db_file()).unwrap();
    let copy = Copy::of(&held.conn, root, || Ok(())).unwrap();
    let scan = scan_folder(&repo, root).unwrap();
    write(&copy.open().unwrap(), &repo, root, scan).unwrap();
    let server = data.server.clone();
    // As `ag server person add` does, which takes no lock of the folder.
    let command = std::thread::spawn(move || server.open().map(|db| db.add_person("Eve")));
    std::thread::sleep(std::time::Duration::from_millis(300));
    assert!(!command.is_finished());
    accept(&copy, held, &repo, root).unwrap();
    let error = command.join().unwrap().err().unwrap().to_string();
    assert!(error.contains("update ag"), "{error}");
    History::of(&database(&data)).unwrap();
}

#[test]
fn a_restore_does_not_wait_for_ever_for_a_saved_database() {
    let data = small();
    let saved = killed(&data, "Sam");
    let server = killed(&data, "Ana");
    let _other = Held::over(&saved.db_file()).unwrap();
    let error = restore(&server, &saved.db_file()).unwrap_err().to_string();
    assert!(error.contains("another program"), "{error}");
    assert_eq!(people(&server.db_file()), ["Sam", "Ana"]);
}

#[test]
fn a_restore_brings_a_database_with_a_history_back() {
    let data = small();
    let saved = killed(&data, "Sam");
    let server = killed(&data, "Ana");
    let with = data._tmp.path().join("history.sqlite");
    import(&server).unwrap();
    std::fs::copy(server.db_file(), &with).unwrap();
    restore(&server, &saved.db_file()).unwrap();
    restore(&server, &with).unwrap();
    let conn = Connection::open(server.db_file()).unwrap();
    assert!(History::of(&conn).unwrap().tip(MAIN).unwrap().is_some());
}

#[test]
fn an_attachment_that_looks_like_a_database_is_in_the_history() {
    let data = small();
    let root = data.server.root();
    let attachment = "projects/demo/docs/plan/sample.sqlite";
    // An ignore rule of a person's own hides it from git.
    put(root, ".git/info/exclude", "*.sqlite\n");
    put(root, attachment, "rows");
    let report = import(&data.server).unwrap();
    assert_eq!(report.added, [attachment]);
}

#[test]
fn a_git_repo_inside_the_folder_stops_the_import() {
    for inside in [
        "projects/demo/pages/site",
        "projects/demo/docs/plan/node_modules/x",
        "projects/demo/local/x",
        "skills/review",
    ] {
        let data = small();
        let root = data.server.root();
        put(root, ".git/info/exclude", "*\n");
        std::fs::create_dir_all(root.join(inside)).unwrap();
        git::run(&root.join(inside), &["init", "--quiet"]).unwrap();
        let error = import(&data.server)
            .err()
            .unwrap_or_else(|| panic!("{inside} did not stop the import"))
            .to_string();
        assert!(error.contains(&format!("{inside}/.git")), "{error}");
    }
}

#[test]
#[cfg(target_os = "macos")]
fn a_replacement_that_fails_keeps_the_rows_of_the_wal_file() {
    let data = small();
    let saved = killed(&data, "Sam");
    let server = killed(&data, "Ana");
    let flag = |flag: &str| {
        let mut chflags = std::process::Command::new("chflags");
        let done = chflags.arg(flag).arg(server.db_file()).status().unwrap();
        assert!(done.success());
    };
    flag("uchg");
    let restored = restore(&server, &saved.db_file());
    flag("nouchg");
    restored.unwrap_err();
    assert_eq!(people(&server.db_file()), ["Sam", "Ana"]);
}

fn add(database: &Path, name: &str) -> rusqlite::Result<usize> {
    let conn = Connection::open(database)?;
    conn.busy_timeout(std::time::Duration::from_millis(50))?;
    conn.execute(
        "INSERT INTO people (name, created_at) VALUES (?1, 0)",
        [name],
    )
}

#[test]
fn writes_to_the_saved_database_do_not_restart_its_copy() {
    let data = small();
    let saved = large(&data);
    let server = killed(&data, "Ana");
    let mut parts = 0;
    restore_with(&server, &saved.db_file(), || {
        parts += 1;
        assert!(parts < 50, "the copy starts again after each write");
        add(&saved.db_file(), &format!("Late {parts}")).unwrap();
        Ok(())
    })
    .unwrap();
    assert!(parts > 2, "{parts}");
    // The saved database as it was when the copy began.
    assert_eq!(people(&server.db_file()), ["Sam"]);
}

#[test]
fn nobody_writes_to_the_old_database_while_a_restore_prepares() {
    let data = small();
    let saved = large(&data);
    let server = killed(&data, "Ana");
    let mut parts = 0;
    restore_with(&server, &saved.db_file(), || {
        parts += 1;
        let written = add(&server.db_file(), "Eve");
        assert!(written.is_err(), "the restore loses this write");
        Ok(())
    })
    .unwrap();
    assert!(parts > 2, "{parts}");
    assert_eq!(people(&server.db_file()), ["Sam"]);
}

#[test]
fn a_linked_worktree_stops_the_import() {
    for gone in [false, true] {
        let data = small();
        let root = data.server.root();
        let side = data._tmp.path().join("side");
        let path = side.to_string_lossy().to_string();
        git::run(root, &["worktree", "add", "--quiet", "--detach", &path]).unwrap();
        // Its commit is under no ref of the repo.
        put(&side, "user/docs/side.md", "only here");
        commit_as(&side, "side");
        if gone {
            std::fs::remove_dir_all(&side).unwrap();
        }
        let error = import(&data.server).unwrap_err().to_string();
        assert!(error.contains("worktree"), "{error}");
        assert!(error.contains("/side"), "{error}");
        assert!(data.server.open().is_ok());
    }
}
