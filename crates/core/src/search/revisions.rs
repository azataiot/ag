use super::{db_error, open};
use crate::docs::{self, COMMIT_PREFIX, Doc, History};
use crate::{Error, Home, Result, git};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

// The commit up to which `doc_revisions` holds the history.
const HEAD: &str = "history_head";
// Set when the history holds a merge. What git lists for one path then depends
// on both sides, so git answers.
const MERGED: &str = "history_merged";

/// The commits that changed the doc file, as `docs::history` gives them. The
/// index holds them, so a page does not walk the whole history: only the
/// commits since the last read are taken from git.
pub fn history(home: &Home, doc: &Doc) -> Result<History> {
    let mut db = open(home)?;
    if !catch_up(home, &mut db)? {
        return docs::history(home, doc);
    }
    let path = doc
        .path
        .strip_prefix(&home.root)
        .map_err(|_| Error::new(format!("{} is not in the store", doc.path.display())))?
        .to_string_lossy()
        .to_string();
    let mut statement = db
        .prepare(
            "SELECT commit_id, at, subject FROM doc_revisions WHERE path = ?1 ORDER BY seq DESC",
        )
        .map_err(db_error)?;
    let rows: Vec<(String, i64, String)> = statement
        .query_map([path], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .and_then(Iterator::collect)
        .map_err(db_error)?;
    let first = rows.last();
    Ok(History {
        revisions: rows.len(),
        first_at: first.map(|(_, at, _)| *at),
        first_machine: first
            .and_then(|(_, _, subject)| subject.strip_prefix(COMMIT_PREFIX))
            .map(str::to_string),
        commits: rows.into_iter().map(|(id, at, _)| (id, at)).collect(),
    })
}

/// Takes the commits that the index lacks.
pub(super) fn update(home: &Home) -> Result<()> {
    catch_up(home, &mut open(home)?).map(|_| ())
}

fn state(db: &Connection, key: &str) -> Result<Option<String>> {
    db.query_row(
        "SELECT value FROM catalog_state WHERE key = ?1",
        [key],
        |r| r.get(0),
    )
    .optional()
    .map_err(db_error)
}

// False when the history holds a merge.
fn catch_up(home: &Home, db: &mut Connection) -> Result<bool> {
    let head = git::head_id(&home.root)?.unwrap_or_default();
    if state(db, HEAD)?.as_deref() == Some(&head) {
        return Ok(state(db, MERGED)?.is_none());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    // Another read may have moved it while this one waited for the lock.
    let head = git::head_id(&home.root)?.unwrap_or_default();
    let known = state(&tx, HEAD)?.filter(|known| {
        !known.is_empty()
            && git::succeeds(&home.root, &["merge-base", "--is-ancestor", known, &head])
    });
    if known.is_none() {
        tx.execute("DELETE FROM doc_revisions", [])
            .map_err(db_error)?;
        tx.execute("DELETE FROM catalog_state WHERE key = ?1", [MERGED])
            .map_err(db_error)?;
    }
    if !head.is_empty() && known.as_deref() != Some(&head) {
        let range = known.map_or(head.clone(), |known| format!("{known}..{head}"));
        take(home, &tx, &range)?;
    }
    tx.execute(
        "INSERT OR REPLACE INTO catalog_state (key, value) VALUES (?1, ?2)",
        [HEAD, &head],
    )
    .map_err(db_error)?;
    let linear = state(&tx, MERGED)?.is_none();
    tx.commit().map_err(db_error)?;
    Ok(linear)
}

fn take(home: &Home, tx: &Connection, range: &str) -> Result<()> {
    let out = git::run_offline(
        &home.root,
        &[
            "-c",
            "log.showRoot=true",
            "log",
            "-z",
            "--reverse",
            "--no-renames",
            "--no-show-signature",
            "--name-only",
            "--format=%x01%H%x02%ct%x02%P%x02%s",
            range,
            "--",
        ],
    )?;
    let mut put = tx
        .prepare(
            "INSERT INTO doc_revisions (path, seq, commit_id, at, subject)
             SELECT ?1, COALESCE(MAX(seq), 0) + 1, ?2, ?3, ?4 FROM doc_revisions WHERE path = ?1",
        )
        .map_err(db_error)?;
    let mut commit = ("", 0, "");
    for field in out.split('\0') {
        if let Some(header) = field.strip_prefix('\u{1}') {
            let mut parts = header.splitn(4, '\u{2}');
            let mut next = || parts.next().unwrap_or_default();
            let (id, at, parents, subject) = (next(), next(), next(), next());
            if parents.contains(' ') {
                tx.execute(
                    "INSERT OR REPLACE INTO catalog_state (key, value) VALUES (?1, ?2)",
                    [MERGED, id],
                )
                .map_err(db_error)?;
            }
            let at = at
                .parse()
                .map_err(|_| Error::new(format!("git gives commit {id} no time")))?;
            commit = (id, at, subject);
            continue;
        }
        // git puts a newline between a commit's header and its first path.
        let path = field.strip_prefix('\n').unwrap_or(field);
        if is_doc_file(path) {
            put.execute(params![path, commit.0, commit.1, commit.2])
                .map_err(db_error)?;
        }
    }
    Ok(())
}

// `<folder>/index.md`, or the file of a flat doc.
fn is_doc_file(path: &str) -> bool {
    docs::doc_folder_key(path)
        .and_then(|folder| path.strip_prefix(folder))
        .is_some_and(|rest| rest.is_empty() || rest.strip_prefix('/') == Some(docs::INDEX))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(root: &std::path::Path, path: &str, text: &str) {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn git_run(root: &std::path::Path, args: &[&str]) {
        let who = ["-c", "user.name=t", "-c", "user.email=t@example.invalid"];
        git::run(root, &[&who[..], args].concat()).unwrap();
    }

    fn commit(root: &std::path::Path, subject: &str) {
        git_run(root, &["add", "--all"]);
        git_run(root, &["commit", "-q", "--allow-empty", "-m", subject]);
    }

    fn same(home: &Home, paths: &[&str]) {
        for path in paths {
            let doc = Doc {
                name: "x".into(),
                path: home.root.join(path),
                meta: Default::default(),
            };
            let (ours, gits) = (
                history(home, &doc).unwrap(),
                docs::history(home, &doc).unwrap(),
            );
            assert_eq!(format!("{ours:?}"), format!("{gits:?}"), "{path}");
        }
    }

    #[test]
    fn the_index_gives_the_history_that_git_gives() {
        let root = std::env::temp_dir().join(format!("ag-revisions-{}", crate::comments::new_id()));
        std::fs::create_dir_all(&root).unwrap();
        let home = Home { root: root.clone() };
        git_run(&root, &["init", "-q", "-b", "main"]);
        write(&root, ".gitignore", "index.sqlite*\n");
        let [plan, moved, mine] = [
            "projects/myapp/docs/plan/index.md",
            "projects/myapp/docs/moved/index.md",
            "user/docs/mine/index.md",
        ];
        let all = [plan, moved, mine, "projects/myapp/docs/none/index.md"];
        same(&home, &all);
        write(&root, plan, "a\n");
        commit(&root, "az: sync from east");
        same(&home, &all);
        write(&root, plan, "b\n");
        write(&root, mine, "b\n");
        write(&root, "projects/myapp/docs/plan/comments/c.json", "{}");
        commit(&root, "two docs");
        write(&root, "projects/myapp/docs/plan/comments/c.json", "{ }");
        commit(&root, "a comment alone");
        same(&home, &all);
        std::fs::rename(
            root.join("projects/myapp/docs/plan"),
            root.join("projects/myapp/docs/moved"),
        )
        .unwrap();
        commit(&root, "a move");
        same(&home, &all);

        git_run(&root, &["reset", "-q", "--hard", "HEAD~2"]);
        write(&root, plan, "c\n");
        commit(&root, "another line of history");
        same(&home, &all);

        git_run(&root, &["checkout", "-q", "-b", "side", "HEAD~1"]);
        write(&root, mine, "side\n");
        commit(&root, "side");
        git_run(&root, &["checkout", "-q", "main"]);
        git_run(&root, &["merge", "-q", "--no-edit", "side"]);
        same(&home, &all);
        std::fs::remove_dir_all(&root).ok();
    }
}
