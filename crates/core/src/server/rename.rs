// `ag server project rename`: gives a project a new name on the server. Its
// folder and every row that names it move at once, with the server stopped,
// because a serving server reads both.

use super::{Server, history};
use crate::{Error, Result};
use std::path::Path;

#[derive(Debug, Default)]
pub struct Renamed {
    // Each moved column, as table.column, with its count of rows.
    pub rows: Vec<(String, usize)>,
    pub folder: bool,
    // The text columns that still contain the old name inside a longer value.
    pub mentions: Vec<(String, usize)>,
    pub commit: Option<String>,
}

pub fn rename_project(server: &Server, from: &str, to: &str) -> Result<Renamed> {
    crate::docs::check_part(from)?;
    crate::docs::check_part(to)?;
    if from == to {
        return Err(Error::invalid(format!("{from} already has that name")));
    }
    let _lock = server.take_lock()?;
    let db = server.open()?;
    let old_dir = server.home.project(from);
    let new_dir = server.home.project(to);
    if !old_dir.is_dir() && db.project_rows(from)? == 0 {
        return Err(Error::not_found(format!(
            "no project {from} on this server"
        )));
    }
    if new_dir.exists() || db.project_rows(to)? > 0 {
        return Err(Error::conflict(format!(
            "a project {to} is already on this server"
        )));
    }
    let live = db.project_live_secrets(from)?;
    if !live.is_empty() {
        return Err(Error::conflict(format!(
            "{from} still has secrets, each signed over its name, which only a machine can copy: copy each into {to} from a machine with a device key, delete it in {from}, then run this again: {}",
            live.join(", ")
        )));
    }
    let names = project_names(&server.home.projects())?;
    crate::docs::case_twin(to, names.iter().map(String::as_str).filter(|n| *n != from))?;
    let folder = old_dir.is_dir();
    let rows = db.rename_project_rows(
        from,
        to,
        || move_folder(folder, &old_dir, &new_dir),
        || move_folder(folder, &new_dir, &old_dir),
    )?;
    let commit = history::commit(
        server.root(),
        &history::Author::Server,
        &format!("rename: project {from} to {to}"),
    )?;
    crate::search::rebuild(&server.home)?;
    Ok(Renamed {
        rows,
        folder,
        mentions: db.project_mentions(from)?,
        commit,
    })
}

fn move_folder(present: bool, from: &Path, to: &Path) -> Result<()> {
    if present {
        std::fs::rename(from, to).map_err(|e| Error::io(from, e))?;
    }
    Ok(())
}

fn project_names(projects: &Path) -> Result<Vec<String>> {
    let mut names = Vec::new();
    if let Ok(entries) = std::fs::read_dir(projects) {
        for entry in entries {
            let entry = entry.map_err(|e| Error::io(projects, e))?;
            if entry.path().is_dir() {
                names.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Level;

    fn server_with_alpha() -> (tempfile::TempDir, Server) {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        server.init().unwrap();
        let plan = server.root().join("projects/alpha/docs/plan");
        std::fs::create_dir_all(&plan).unwrap();
        std::fs::write(plan.join("index.md"), "# Plan\n").unwrap();
        std::fs::create_dir_all(server.root().join("projects/beta")).unwrap();
        let db = server.open().unwrap();
        db.add_person("Ana").unwrap();
        let ana = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        db.add_task(&ana, "alpha", "Fix the login", "").unwrap();
        db.grant("Ana", "alpha", Level::Write).unwrap();
        history::commit(server.root(), &history::Author::Server, "seed").unwrap();
        (tmp, server)
    }

    #[test]
    fn a_rename_moves_the_folder_and_the_rows() {
        let (_tmp, server) = server_with_alpha();
        let renamed = rename_project(&server, "alpha", "gamma").unwrap();
        assert!(renamed.folder);
        assert!(
            server
                .root()
                .join("projects/gamma/docs/plan/index.md")
                .is_file()
        );
        assert!(!server.root().join("projects/alpha").exists());
        let db = server.open().unwrap();
        assert_eq!(db.project_rows("alpha").unwrap(), 0);
        assert!(db.project_rows("gamma").unwrap() >= 2, "{:?}", renamed.rows);
        let log = crate::git::run(server.root(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log, "rename: project alpha to gamma");
        let tracked = crate::git::run(server.root(), &["ls-files", "projects"]).unwrap();
        assert!(
            tracked.contains("projects/gamma/docs/plan/index.md"),
            "{tracked}"
        );
        assert!(!tracked.contains("projects/alpha/"), "{tracked}");
    }

    #[test]
    fn a_rename_refuses_a_project_that_is_not_there() {
        let (_tmp, server) = server_with_alpha();
        let err = rename_project(&server, "delta", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::NotFound, "{err}");
    }

    #[test]
    fn a_rename_refuses_a_name_in_use() {
        let (_tmp, server) = server_with_alpha();
        let err = rename_project(&server, "alpha", "beta").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        let db = server.open().unwrap();
        db.add_person("Bo").unwrap();
        let bo = db
            .authenticate(&db.add_person_token("Bo", "").unwrap())
            .unwrap()
            .unwrap();
        db.add_task(&bo, "delta", "Only a row", "").unwrap();
        let err = rename_project(&server, "alpha", "delta").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(server.root().join("projects/alpha").is_dir());
    }

    #[test]
    fn a_rename_refuses_a_name_that_is_not_a_path_part() {
        let (_tmp, server) = server_with_alpha();
        for bad in ["../gamma", ".gamma", "", "a b"] {
            assert!(rename_project(&server, "alpha", bad).is_err(), "{bad:?}");
        }
        assert!(rename_project(&server, "alpha", "alpha").is_err());
        assert!(rename_project(&server, "alpha", "Beta").is_err());
        assert!(server.root().join("projects/alpha").is_dir());
    }

    #[test]
    fn a_rename_refuses_while_the_server_serves() {
        let (_tmp, server) = server_with_alpha();
        let _serving = server.take_lock().unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(err.to_string().contains("an ag server is serving"), "{err}");
        assert!(server.root().join("projects/alpha").is_dir());
    }

    #[test]
    fn a_rename_waits_until_no_secret_of_the_project_is_live() {
        let (_tmp, server) = server_with_alpha();
        let conn = rusqlite::Connection::open(server.db_file()).unwrap();
        conn.execute_batch(
            "INSERT INTO devices (person_id, name, kind, recipient, signer, signature, created_at)
               VALUES (1, 'mac', 'device', 'r', 's', 'sig', 0);
             INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
               person_id, revision, created_at)
               VALUES ('p/alpha', 'base', 'DEPLOY_KEY', 'v1', 'value', 'sig', 1, 1, 1, 0);
             INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
               person_id, revision, created_at)
               VALUES ('p/gamma', 'base', 'DEPLOY_KEY', 'v1', 'value', 'sig', 1, 1, 1, 0);",
        )
        .unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(err.to_string().contains("base/DEPLOY_KEY"), "{err}");
        assert!(server.root().join("projects/alpha").is_dir());
        conn.execute(
            "INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
               person_id, revision, created_at)
             VALUES ('p/alpha', 'base', 'DEPLOY_KEY', 'v2', 'deleted', 'sig', 1, 1, 2, 0)",
            [],
        )
        .unwrap();
        rename_project(&server, "alpha", "gamma").unwrap();
        assert!(server.root().join("projects/gamma").is_dir());
    }
}
