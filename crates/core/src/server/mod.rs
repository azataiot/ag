// The ag server: one store that people and their agents share through it,
// in place of a git sync between machines. Its data folder holds the same
// folders as a store (projects, user, skills, memory, vault), the server's
// own database of people, tokens and sessions, and a git repo that keeps the
// history of every write and never pushes anywhere.

pub mod actor;
pub mod db;
pub mod history;
pub mod import;
pub mod malloc;
pub mod rename;
pub mod statuses;
pub mod token;

pub use actor::{Actor, AgentSeat};
pub use db::Db;

use crate::home::{AGENT_FOLDERS, STORE_IGNORES};
use crate::ignore::ensure_lines;
use crate::{Error, Home, Result, git};
use std::path::{Path, PathBuf};

pub const DATA_ENV: &str = "AG_SERVER_HOME";
// The machine name the server's own config.toml gives, which code shared
// with a store reads.
pub const MACHINE: &str = "server";

// What git never keeps in the server's history: the database, and the files
// a store keeps on one machine.
const SERVER_IGNORES: [&str; 3] = ["/server.sqlite", "/server.sqlite-wal", "/server.sqlite-shm"];

#[derive(Debug, Clone)]
pub struct Server {
    pub home: Home,
}

impl Server {
    // The data folder: the one named, else AG_SERVER_HOME, else ~/.ag/server.
    pub fn locate(named: Option<&Path>) -> Result<Server> {
        let raw = match named {
            Some(dir) => dir.to_path_buf(),
            None => match std::env::var_os(DATA_ENV).filter(|v| !v.is_empty()) {
                Some(dir) => PathBuf::from(dir),
                None => {
                    let home =
                        std::env::var_os("HOME").ok_or_else(|| Error::new("HOME is not set"))?;
                    PathBuf::from(home).join(".ag").join("server")
                }
            },
        };
        Ok(Server {
            home: Home {
                root: std::path::absolute(raw)?,
            },
        })
    }

    pub fn root(&self) -> &Path {
        &self.home.root
    }

    pub fn db_file(&self) -> PathBuf {
        self.home.root.join(db::FILE)
    }

    pub fn is_initialized(&self) -> bool {
        self.db_file().is_file() && self.home.root.join(".git").is_dir()
    }

    // Opens the database of a data folder made by `init`.
    pub fn open(&self) -> Result<Db> {
        if !self.is_initialized() {
            return Err(Error::not_found(format!(
                "{} is not an ag server's data folder: run `ag server init` first",
                self.home.root.display()
            )));
        }
        Db::open(&self.db_file())
    }

    // Makes the data folder, or completes one that a stopped init left half
    // made. It never touches a folder that is a store of its own.
    pub fn init(&self) -> Result<bool> {
        let root = &self.home.root;
        if self.is_initialized() {
            return Ok(false);
        }
        if root.join("config.toml").is_file() && !root.join(db::FILE).exists() {
            let settings = self.home.settings().ok();
            if settings.is_some_and(|s| s.machine != MACHINE) {
                return Err(Error::conflict(format!(
                    "{} is a store of this machine, not a server's data folder: pick another folder, and use `ag import` to copy a store in",
                    root.display()
                )));
            }
        }
        std::fs::create_dir_all(root)?;
        restrict_dir(root);
        if !root.join(".git").exists() {
            git::run(root, &["init", "--quiet", "--initial-branch=main"])?;
        }
        for folder in AGENT_FOLDERS.into_iter().chain(["vault"]) {
            std::fs::create_dir_all(root.join(folder))?;
        }
        let ignore = root.join(".gitignore");
        // The vault holds only ciphertext, which the history keeps, unlike a
        // store, whose vault is its own repo.
        let store: Vec<&str> = STORE_IGNORES
            .iter()
            .copied()
            .filter(|line| *line != "/vault/")
            .collect();
        ensure_lines(&ignore, &store, true)?;
        ensure_lines(&ignore, &crate::docs::STORE_IGNORES, true)?;
        ensure_lines(&ignore, &SERVER_IGNORES, true)?;
        let config = root.join("config.toml");
        if !config.exists() {
            crate::docs::write_atomic(
                &config,
                &format!("machine = \"{MACHINE}\"\n\n[remotes]\nstore = \"\"\n"),
            )?;
        }
        Db::open(&self.db_file())?;
        history::commit(
            root,
            &history::Author::Server,
            "init: an ag server's data folder",
        )?;
        Ok(true)
    }

    // The lock that a serving server holds on its data folder, kept inside
    // `.git` so no history ever holds it. A command that moves files under
    // a running server, such as `ag server fold`, takes it first and stops
    // when the server holds it.
    pub fn take_lock(&self) -> Result<std::fs::File> {
        let lock = self.lock_folder()?;
        statuses::check_settled(self)?;
        Ok(lock)
    }

    // The lock alone, for the run that finishes a stopped `statuses`.
    fn lock_folder(&self) -> Result<std::fs::File> {
        if !self.is_initialized() {
            return Err(Error::not_found(format!(
                "{} is not an ag server's data folder: run `ag server init` first",
                self.home.root.display()
            )));
        }
        let path = self.home.root.join(".git").join(LOCK_FILE);
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|e| Error::io(&path, e))?;
        // A process that another thread spawns can hold a copy of the lock's
        // descriptor for a moment after the holder lets go, until that child
        // starts its program. So a lock that is held is tried again for a
        // short while before the server counts as serving.
        let deadline = std::time::Instant::now() + LOCK_PATIENCE;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(file),
                Err(std::fs::TryLockError::WouldBlock) if std::time::Instant::now() < deadline => {
                    std::thread::sleep(LOCK_RETRY);
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(Error::conflict(format!(
                        "an ag server is serving {}: stop it, then run this again",
                        self.home.root.display()
                    )));
                }
                Err(std::fs::TryLockError::Error(e)) => return Err(Error::io(&path, e)),
            }
        }
    }

    // Turns the flat docs that an import brought in into folders, as
    // `ag docs fold` does in a store, with each move in the history.
    pub fn fold(&self) -> Result<Vec<String>> {
        let _lock = self.take_lock()?;
        let root = self.home.root.clone();
        crate::docs::fold_with(&self.home, &|message| {
            history::commit(&root, &history::Author::Server, message).map(|_| ())
        })
    }
}

const LOCK_FILE: &str = "ag-server.lock";
const LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(2);
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(20);

fn restrict_dir(dir: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    #[cfg(not(unix))]
    let _ = dir;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_makes_a_data_folder_once() {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        assert!(server.open().is_err());
        assert!(server.init().unwrap());
        assert!(!server.init().unwrap());
        for folder in ["projects", "user", "skills", "memory", "vault"] {
            assert!(server.root().join(folder).is_dir(), "{folder}");
        }
        let db = server.open().unwrap();
        db.add_person("Ana").unwrap();
        let tracked = git::run(server.root(), &["ls-files"]).unwrap();
        assert!(!tracked.contains("server.sqlite"), "{tracked}");
        assert!(tracked.contains(".gitignore"));
        let log = git::run(server.root(), &["log", "--format=%an"]).unwrap();
        assert_eq!(log, "ag server");
    }

    #[test]
    fn init_refuses_a_store() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::write(
            tmp.path().join("config.toml"),
            "machine = \"mac\"\n\n[remotes]\nstore = \"git@example:store\"\n",
        )
        .unwrap();
        let server = Server::locate(Some(tmp.path())).unwrap();
        assert!(server.init().is_err());
    }

    #[test]
    fn a_lock_let_go_of_a_moment_later_is_taken() {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        server.init().unwrap();
        let held = server.take_lock().unwrap();
        let letting_go = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(200));
            drop(held);
        });
        assert!(server.take_lock().is_ok());
        letting_go.join().unwrap();
    }

    #[test]
    fn a_lock_held_by_a_serving_server_is_a_conflict() {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        server.init().unwrap();
        let _held = server.take_lock().unwrap();
        let err = server.take_lock().unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict);
        assert!(err.to_string().contains("an ag server is serving"), "{err}");
    }
}

// A time of the server's records, as people read it: 2026-12-11 15:13 UTC.
pub fn utc(seconds: i64) -> String {
    let days = seconds.div_euclid(86_400);
    let rest = seconds.rem_euclid(86_400);
    let (y, m, d) = crate::secrets::stamp::civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02} {:02}:{:02} UTC",
        rest / 3600,
        rest % 3600 / 60
    )
}

#[cfg(test)]
mod time_tests {
    #[test]
    fn times_read_in_utc() {
        assert_eq!(super::utc(1_796_290_200), "2026-12-03 09:30 UTC");
        assert_eq!(super::utc(0), "1970-01-01 00:00 UTC");
    }
}
