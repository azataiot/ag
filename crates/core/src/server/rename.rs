// `ag server project stage`, `state` and `rename`: give a project a new name
// on the server. A stage closes the new name to the people of the old one
// before any secret is copied there. The rename moves the folder and every
// row at once, with the server stopped, because a serving server reads both.
// A setting in the database says that a rename is staged, moving or
// committed. The stage writes it with the grants, and the rename marks its
// commit with the rows, so that a rename that stopped finishes when it runs
// again, and the server does not start until it does.

use super::db::{Db, Level, MoveFailure, RENAME_KEY, SecretScope};
use super::{Actor, Server, history};
use crate::{Error, Home, Result};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::Path;

#[derive(Debug, Serialize, Deserialize)]
pub struct CopyCheck {
    pub from: String,
    pub to: String,
    pub problems: Vec<String>,
}

#[derive(Debug, Default)]
pub struct Renamed {
    // Each moved column, as table.column, with its count of rows.
    pub rows: Vec<(String, usize)>,
    pub folder: bool,
    // The text columns that still contain the old name inside a longer value.
    pub mentions: Vec<(String, usize)>,
    pub commit: Option<String>,
    pub kept_grants: usize,
}

#[derive(Debug)]
pub struct Staged {
    pub grants: usize,
    pub rules: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Staged,
    Moving,
    Committed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pending {
    pub from: String,
    pub to: String,
    pub phase: Phase,
}

#[derive(Debug, Default)]
pub struct State {
    pub from: String,
    pub to: String,
    pub pending: Option<Pending>,
    pub from_exists: bool,
    pub folder_at_old: bool,
    pub folder_at_new: bool,
    pub rows_at_old: usize,
    pub rows_at_new: usize,
    pub grants_old: usize,
    pub grants_new: usize,
    pub same_grants: bool,
    pub same_rules: bool,
    pub recipients_old: Vec<i64>,
    pub recipients_new: Vec<i64>,
    pub live_old: Vec<String>,
    pub secrets_new: Vec<String>,
    pub unrelated_new: Vec<String>,
    pub stale_new: usize,
    pub twins: Vec<String>,
    // Rows of the new name besides grants, rules and the presence of agents.
    pub content_new: usize,
    pub agent_conflicts: Vec<String>,
}

impl State {
    // What stops a staged rename, in words: none when it may run.
    pub fn problems(&self) -> Vec<String> {
        let mut out = self.copy_problems();
        if !self.live_old.is_empty() {
            out.push(format!(
                "{} still has live secrets, each signed over its name, which only a machine can copy: copy each into {} from a machine with a device key, then delete it in {}: {}",
                self.from,
                self.to,
                self.from,
                self.live_old.join(", ")
            ));
        }
        out
    }

    // What stops a machine from copying the secrets of the old name into the
    // new one: none when the new name is staged and closed to the same
    // people and devices.
    pub fn copy_problems(&self) -> Vec<String> {
        let (from, to) = (&self.from, &self.to);
        let mut out = self.twins.clone();
        let staged = self
            .pending
            .as_ref()
            .is_some_and(|p| p.from == *from && p.to == *to && p.phase == Phase::Staged);
        if !staged {
            out.push(format!(
                "{to} is not staged for {from}: run `ag server project stage {from} {to}`"
            ));
        }
        if self.recipients_old != self.recipients_new {
            out.push(format!(
                "the secrets of {to} are sealed to other devices than those of {from}"
            ));
        }
        if self.content_new > 0 {
            out.push(format!(
                "{to} holds {} rows besides its grants, its rules and the presence of agents",
                self.content_new
            ));
        }
        out.extend(self.agent_conflicts.iter().cloned());
        if !self.from_exists {
            out.push(format!("no project {from} on this server"));
        }
        if self.folder_at_new {
            out.push(format!("a folder {to} is already on this server"));
        }
        if !self.same_grants {
            out.push(format!(
                "the grants of {to} ({}) differ from the grants of {from} ({}): grant or revoke until they match",
                self.grants_new, self.grants_old
            ));
        }
        if !self.same_rules {
            out.push(format!(
                "the approval rules of {to} differ from the rules of {from}"
            ));
        }
        if !self.unrelated_new.is_empty() {
            out.push(format!(
                "{to} has secrets that {from} never had: {}",
                self.unrelated_new.join(", ")
            ));
        }
        if self.stale_new > 0 {
            out.push(format!(
                "{} secret versions of {to} are not sealed to the devices of its people of now: run `ag secrets rotate` in a checkout of {to}",
                self.stale_new
            ));
        }
        out
    }
}

pub fn stage_project(server: &Server, from: &str, to: &str) -> Result<Staged> {
    check_pair(from, to)?;
    let _lock = server.take_lock()?;
    let db = server.open()?;
    if let Some(p) = pending(server)? {
        return Err(Error::conflict(format!(
            "a rename of {} to {} is {} already: see `ag server project state {} {}`",
            p.from,
            p.to,
            p.phase.word(),
            p.from,
            p.to
        )));
    }
    let folders = folders(&server.home.projects())?;
    let mut names = folders.clone();
    names.extend(db.row_project_names()?);
    if !names.contains(from) {
        return Err(Error::not_found(format!(
            "no project {from} on this server"
        )));
    }
    let twins = twins(from, to, &names);
    if !twins.is_empty() {
        return Err(Error::new(twins.join("; ")));
    }
    if folders.contains(to)
        || db.content_rows(to)? > 0
        || !db.grant_rows(to)?.is_empty()
        || db.approval_rules_of(to)?.is_some()
        || !db.project_secret_names(to)?.is_empty()
    {
        return Err(Error::conflict(format!(
            "a project {to} is already on this server, with a folder, rows or secrets: only the sessions and names of agents may be there before a stage"
        )));
    }
    let staged = Pending {
        from: from.to_string(),
        to: to.to_string(),
        phase: Phase::Staged,
    };
    let grants = db.stage_project_rows(from, to, &staged.text())?;
    Ok(Staged {
        grants,
        rules: db.approval_rules_of(to)?.is_some(),
    })
}

// Reads the server's state without its lock, so it runs while it serves.
pub fn project_state(server: &Server, from: &str, to: &str) -> Result<State> {
    check_pair(from, to)?;
    state_of(&server.home, &server.open()?, from, to)
}

// What stops a machine of `by` from copying the secrets of `from` into `to`,
// read over the API. Only the pair that the server staged, asked by a
// person who may write to both names, gets its problems: any other ask gets
// one refusal that names nothing the asker did not give, and a project that
// differs only in case stays unnamed.
pub fn copy_check(home: &Home, db: &Db, by: &Actor, from: &str, to: &str) -> Result<CopyCheck> {
    check_pair(from, to)?;
    let staged =
        pending_in(db)?.is_some_and(|p| p.from == from && p.to == to && p.phase == Phase::Staged);
    let allowed = staged
        && db.check_access(by, from, Level::Write).is_ok()
        && db.check_access(by, to, Level::Write).is_ok();
    let problems = if allowed {
        let state = state_of(home, db, from, to)?;
        let mut problems: Vec<String> = state
            .copy_problems()
            .into_iter()
            .filter(|p| !state.twins.contains(p))
            .collect();
        if !state.twins.is_empty() {
            problems.push(format!(
                "another project name differs from {from} or {to} only in case"
            ));
        }
        problems
    } else {
        vec![format!(
            "{to} is not staged for {from}, or you may not write to both"
        )]
    };
    Ok(CopyCheck {
        from: from.to_string(),
        to: to.to_string(),
        problems,
    })
}

// The new name of a project that a rename stages or moves: the old name
// then takes no new secret value, so that what a machine copied stays the
// value in use until it deletes it.
pub fn renamed_to(db: &Db, project: &str) -> Result<Option<String>> {
    Ok(pending_in(db)?.filter(|p| p.from == project).map(|p| p.to))
}

pub fn rename_project(server: &Server, from: &str, to: &str) -> Result<Renamed> {
    check_pair(from, to)?;
    let _lock = server.take_lock()?;
    let db = server.open()?;
    let phase = match pending(server)? {
        Some(p) if p.from == from && p.to == to => p.phase,
        Some(p) => {
            return Err(Error::conflict(format!(
                "a rename of {} to {} is {}: finish it first",
                p.from,
                p.to,
                p.phase.word()
            )));
        }
        None => {
            return Err(Error::conflict(format!(
                "{to} is not staged: run `ag server project stage {from} {to}` first, so that it is closed to the people of {from} before any secret is copied there"
            )));
        }
    };
    let folders = folders(&server.home.projects())?;
    let (at_old, at_new) = (folders.contains(from), folders.contains(to));
    if at_old && at_new {
        return Err(Error::conflict(format!(
            "a folder {from} and a folder {to} are both on this server: keep one, then run this again"
        )));
    }
    let marked = |phase| {
        Pending {
            from: from.to_string(),
            to: to.to_string(),
            phase,
        }
        .text()
    };
    if phase == Phase::Staged {
        let state = state_of(&server.home, &db, from, to)?;
        if !state.from_exists {
            return Err(Error::not_found(format!(
                "no project {from} on this server"
            )));
        }
        let problems = state.problems();
        if !problems.is_empty() {
            return Err(Error::conflict(problems.join("; ")));
        }
        db.set_setting(RENAME_KEY, Some(&marked(Phase::Moving)))?;
    }
    let mut rows = Vec::new();
    if phase != Phase::Committed {
        let old_dir = server.home.project(from);
        let new_dir = server.home.project(to);
        rows = match db.rename_project_rows(
            from,
            to,
            Some(&marked(Phase::Committed)),
            || move_folder(at_old, &old_dir, &new_dir),
            || move_folder(at_old, &new_dir, &old_dir),
        ) {
            Ok(rows) => rows,
            Err(MoveFailure::NothingChanged(e)) if !at_new => {
                db.set_setting(RENAME_KEY, Some(&marked(Phase::Staged)))?;
                return Err(Error::new(format!(
                    "nothing changed, and the server may start: {e}"
                )));
            }
            Err(MoveFailure::NothingChanged(e) | MoveFailure::Halfway(e)) => {
                return Err(Error::new(format!(
                    "the rename stopped halfway, with the folder at {to} and the rows at {from}: {e}. {}",
                    run_again(from, to)
                )));
            }
        };
    }
    let commit = finish(server, from, to).map_err(|e| {
        Error::new(format!(
            "the rename is committed, with the folder and the rows at {to}, but {e}. {}",
            run_again(from, to)
        ))
    })?;
    db.set_setting(RENAME_KEY, None)?;
    Ok(Renamed {
        rows,
        folder: at_old || at_new,
        mentions: db.project_mentions(from)?,
        commit,
        kept_grants: db.grant_rows(from)?.len(),
    })
}

// Refuses to serve while a rename is moving or committed but not recorded,
// because the folder and the rows may then name the project differently.
pub fn check_settled(server: &Server) -> Result<()> {
    refuse_halfway(server.open()?.setting(RENAME_KEY)?.as_deref())
}

// As `check_settled`, for the text of the setting that names a rename.
pub(super) fn refuse_halfway(setting: Option<&str>) -> Result<()> {
    match setting.map(parse_pending).transpose()? {
        Some(p) if p.phase != Phase::Staged => Err(Error::conflict(format!(
            "a rename of project {} to {} stopped before its end: run `ag server project rename {} {}` to finish it, and `ag server project state {} {}` to see where each part is",
            p.from, p.to, p.from, p.to, p.from, p.to
        ))),
        _ => Ok(()),
    }
}

pub fn pending(server: &Server) -> Result<Option<Pending>> {
    pending_in(&server.open()?)
}

fn pending_in(db: &Db) -> Result<Option<Pending>> {
    db.setting(RENAME_KEY)?
        .as_deref()
        .map(parse_pending)
        .transpose()
}

fn parse_pending(text: &str) -> Result<Pending> {
    let mut lines = text.lines();
    let (Some(from), Some(to), Some(phase)) = (lines.next(), lines.next(), lines.next()) else {
        return Err(Error::new(format!(
            "the setting {RENAME_KEY} holds no rename: it needs a name, a new name and a phase"
        )));
    };
    let phase = match phase {
        "staged" => Phase::Staged,
        "moving" => Phase::Moving,
        "committed" => Phase::Committed,
        other => {
            return Err(Error::new(format!(
                "the setting {RENAME_KEY} names an unknown phase {other:?}"
            )));
        }
    };
    Ok(Pending {
        from: from.to_string(),
        to: to.to_string(),
        phase,
    })
}

impl Phase {
    pub fn word(self) -> &'static str {
        match self {
            Phase::Staged => "staged",
            Phase::Moving => "moving",
            Phase::Committed => "committed",
        }
    }
}

impl Pending {
    fn text(&self) -> String {
        format!("{}\n{}\n{}", self.from, self.to, self.phase.word())
    }
}

#[cfg(test)]
fn write_pending(server: &Server, pending: &Pending) -> Result<()> {
    server
        .open()?
        .set_setting(RENAME_KEY, Some(&pending.text()))
}

fn run_again(from: &str, to: &str) -> String {
    format!(
        "Run `ag server project rename {from} {to}` again to finish: `ag server start` refuses until then"
    )
}

fn finish(server: &Server, from: &str, to: &str) -> Result<Option<String>> {
    let commit = history::commit(
        server.root(),
        &history::Author::Server,
        &format!("rename: project {from} to {to}"),
    )?;
    crate::search::rebuild(&server.home)?;
    Ok(commit)
}

fn check_pair(from: &str, to: &str) -> Result<()> {
    crate::docs::check_part(from)?;
    crate::docs::check_part(to)?;
    if from == to {
        return Err(Error::invalid(format!("{from} already has that name")));
    }
    if from.eq_ignore_ascii_case(to) {
        return Err(Error::invalid(format!(
            "{to} differs from {from} only in case"
        )));
    }
    Ok(())
}

fn state_of(home: &Home, db: &Db, from: &str, to: &str) -> Result<State> {
    let folders = folders(&home.projects())?;
    let mut names = folders.clone();
    names.extend(db.row_project_names()?);
    let grants_old = db.grant_rows(from)?;
    let grants_new = db.grant_rows(to)?;
    let had = db.project_secret_names(from)?;
    let secrets_new = db.project_secret_names(to)?;
    let new_scope = SecretScope::project(to)?;
    Ok(State {
        from: from.to_string(),
        to: to.to_string(),
        pending: pending_in(db)?,
        from_exists: names.contains(from),
        folder_at_old: folders.contains(from),
        folder_at_new: folders.contains(to),
        rows_at_old: db.moved_rows(from)?,
        rows_at_new: db.moved_rows(to)?,
        grants_old: grants_old.len(),
        grants_new: grants_new.len(),
        same_grants: grants_old == grants_new,
        same_rules: db.approval_rules_of(from)? == db.approval_rules_of(to)?,
        recipients_old: db.scope_recipients(&SecretScope::project(from)?)?,
        recipients_new: db.scope_recipients(&new_scope)?,
        live_old: db.project_live_secrets(from)?,
        unrelated_new: secrets_new.difference(&had).cloned().collect(),
        secrets_new: secrets_new.into_iter().collect(),
        stale_new: db.stale_versions(&new_scope)?.len(),
        twins: twins(from, to, &names),
        content_new: db.content_rows(to)?,
        agent_conflicts: db.agent_name_conflicts(from, to)?,
    })
}

fn twins(from: &str, to: &str, names: &BTreeSet<String>) -> Vec<String> {
    let others = || {
        names
            .iter()
            .map(String::as_str)
            .filter(|n| *n != from && *n != to)
    };
    [from, to]
        .into_iter()
        .filter_map(|name| crate::docs::case_twin(name, others()).err())
        .map(|e| e.to_string())
        .collect()
}

fn move_folder(present: bool, from: &Path, to: &Path) -> Result<()> {
    if present {
        std::fs::rename(from, to).map_err(|e| Error::io(from, e))?;
    }
    Ok(())
}

// The folder names under projects/, spelled as the disk holds them.
fn folders(projects: &Path) -> Result<BTreeSet<String>> {
    let entries = match std::fs::read_dir(projects) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(Error::io(projects, e)),
    };
    let mut names = BTreeSet::new();
    for entry in entries {
        let entry = entry.map_err(|e| Error::io(projects, e))?;
        if entry.path().is_dir() {
            names.insert(entry.file_name().to_string_lossy().into_owned());
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::Actor;
    use crate::server::db::{Level, NewSecretVersion, SecretKind};
    use std::os::unix::fs::PermissionsExt;

    fn actor(db: &Db, name: &str) -> Actor {
        if db.person(name).is_err() {
            db.add_person(name).unwrap();
        }
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn server_with_alpha() -> (tempfile::TempDir, Server) {
        let tmp = tempfile::tempdir().unwrap();
        let server = Server::locate(Some(&tmp.path().join("data"))).unwrap();
        server.init().unwrap();
        let plan = server.root().join("projects/alpha/docs/plan");
        std::fs::create_dir_all(&plan).unwrap();
        std::fs::write(plan.join("index.md"), "# Plan\n").unwrap();
        std::fs::create_dir_all(server.root().join("projects/beta")).unwrap();
        let db = server.open().unwrap();
        let ana = actor(&db, "Ana");
        db.add_task(&ana, "alpha", "Fix the login", "").unwrap();
        db.grant("Ana", "alpha", Level::Write).unwrap();
        add_device(&server, ana.person_id, "mac");
        history::commit(server.root(), &history::Author::Server, "seed").unwrap();
        (tmp, server)
    }

    fn add_device(server: &Server, person: i64, name: &str) {
        let conn = rusqlite::Connection::open(server.db_file()).unwrap();
        conn.execute(
            "INSERT INTO devices (person_id, name, kind, recipient, signer, signature, created_at)
             VALUES (?1, ?2, 'device', 'r', 's', 'sig', 0)",
            rusqlite::params![person, name],
        )
        .unwrap();
    }

    // A secret version sealed to the devices of the project's people of now.
    fn seal(server: &Server, project: &str, name: &str, version: &str, kind: &str) {
        let db = server.open().unwrap();
        let scope = SecretScope::project(project).unwrap();
        let sealed: Vec<String> = db
            .scope_recipients(&scope)
            .unwrap()
            .iter()
            .map(i64::to_string)
            .collect();
        let conn = rusqlite::Connection::open(server.db_file()).unwrap();
        conn.execute(
            "INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
               person_id, sealed_to, revision, created_at)
             VALUES (?1, 'base', ?2, ?3, ?4, 'sig', 1, 1, ?5, 1, 0)",
            rusqlite::params![scope.to_string(), name, version, kind, sealed.join(",")],
        )
        .unwrap();
    }

    fn folder(server: &Server, project: &str) -> std::path::PathBuf {
        server.root().join("projects").join(project)
    }

    #[test]
    fn a_rename_moves_the_folder_and_the_rows() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let renamed = rename_project(&server, "alpha", "gamma").unwrap();
        assert!(renamed.folder);
        assert!(
            folder(&server, "gamma")
                .join("docs/plan/index.md")
                .is_file()
        );
        assert!(!folder(&server, "alpha").exists());
        let db = server.open().unwrap();
        assert_eq!(db.moved_rows("alpha").unwrap(), 0);
        assert!(db.moved_rows("gamma").unwrap() >= 1, "{:?}", renamed.rows);
        let log = crate::git::run(server.root(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log, "rename: project alpha to gamma");
        let tracked = crate::git::run(server.root(), &["ls-files", "projects"]).unwrap();
        assert!(
            tracked.contains("projects/gamma/docs/plan/index.md"),
            "{tracked}"
        );
        assert!(!tracked.contains("projects/alpha/"), "{tracked}");
        assert!(pending(&server).unwrap().is_none());
    }

    #[test]
    fn a_rename_needs_a_stage_first() {
        let (_tmp, server) = server_with_alpha();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(
            err.to_string()
                .contains("ag server project stage alpha gamma"),
            "{err}"
        );
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_stage_closes_the_new_name_to_the_people_of_the_old() {
        let (_tmp, server) = server_with_alpha();
        let db = server.open().unwrap();
        let cy = actor(&db, "Cy");
        db.check_access(&cy, "gamma", Level::Write).unwrap();
        let staged = stage_project(&server, "alpha", "gamma").unwrap();
        assert_eq!(staged.grants, 1);
        assert!(db.check_access(&cy, "gamma", Level::Write).is_err());
        let ana = actor(&db, "Ana");
        db.check_access(&ana, "gamma", Level::Write).unwrap();
        assert_eq!(
            db.scope_recipients(&SecretScope::project("gamma").unwrap())
                .unwrap(),
            db.scope_recipients(&SecretScope::project("alpha").unwrap())
                .unwrap()
        );
        assert_eq!(pending(&server).unwrap().unwrap().phase, Phase::Staged);
        check_settled(&server).unwrap();
    }

    #[test]
    fn a_rename_keeps_the_old_name_closed() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let renamed = rename_project(&server, "alpha", "gamma").unwrap();
        assert_eq!(renamed.kept_grants, 1);
        let db = server.open().unwrap();
        let cy = actor(&db, "Cy");
        assert!(db.check_access(&cy, "alpha", Level::Write).is_err());
        assert_eq!(
            db.grant_rows("alpha").unwrap(),
            db.grant_rows("gamma").unwrap()
        );
    }

    #[test]
    fn a_stage_refuses_a_project_that_is_not_there_or_is_spelled_otherwise() {
        let (_tmp, server) = server_with_alpha();
        for from in ["delta", "ALPHA", "Alpha"] {
            let err = stage_project(&server, from, "gamma").unwrap_err();
            assert_eq!(err.kind(), crate::ErrorKind::NotFound, "{from}: {err}");
        }
        assert!(pending(&server).unwrap().is_none());
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_new_name_that_only_agents_took_can_be_staged_and_renamed_to() {
        let (_tmp, server) = server_with_alpha();
        let conn = rusqlite::Connection::open(server.db_file()).unwrap();
        for (project, at, ended) in [("alpha", 5, None), ("gamma", 9, Some(10))] {
            conn.execute(
                "INSERT INTO sessions (id, person_id, agent, machine, project, started_at, last_seen_at,
                   ended_at)
                 VALUES (?1, 1, 'claude', 'mac', ?1, ?2, ?2, ?3)",
                rusqlite::params![project, at, ended],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO agent_names (project, room_id, name, person_id, session_id, created_at,
                   bound_at)
                 VALUES (?1, 0, 'claude', 1, ?1, ?2, ?2)",
                rusqlite::params![project, at],
            )
            .unwrap();
        }
        stage_project(&server, "alpha", "gamma").unwrap();
        let renamed = rename_project(&server, "alpha", "gamma").unwrap();
        assert!(
            renamed
                .rows
                .iter()
                .any(|(c, n)| c == "agent_names of the new name dropped" && *n == 1),
            "{:?}",
            renamed.rows
        );
        assert!(folder(&server, "gamma").is_dir());
    }

    #[test]
    fn a_stage_refuses_a_name_in_use() {
        let (_tmp, server) = server_with_alpha();
        let db = server.open().unwrap();
        let bo = actor(&db, "Bo");
        db.add_task(&bo, "delta", "Only a row", "").unwrap();
        seal(&server, "eps", "TOKEN", "v1", "value");
        for to in ["beta", "delta", "eps"] {
            let err = stage_project(&server, "alpha", to).unwrap_err();
            assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{to}: {err}");
        }
        assert!(pending(&server).unwrap().is_none());
    }

    #[test]
    fn a_stage_refuses_a_case_twin_in_any_place_that_names_a_project() {
        let (_tmp, server) = server_with_alpha();
        let db = server.open().unwrap();
        let bo = actor(&db, "Bo");
        db.add_task(&bo, "Delta", "Only a row", "").unwrap();
        seal(&server, "Gamma", "TOKEN", "v1", "value");
        for to in ["delta", "gamma", "Beta"] {
            let err = stage_project(&server, "alpha", to).unwrap_err();
            assert!(err.to_string().contains("only in case"), "{to}: {err}");
        }
        db.add_task(&bo, "ALPHA", "A twin of alpha", "").unwrap();
        let err = stage_project(&server, "alpha", "zeta").unwrap_err();
        assert!(err.to_string().contains("only in case"), "{err}");
        assert!(pending(&server).unwrap().is_none());
    }

    #[test]
    fn a_folder_that_cannot_be_read_stops_the_stage() {
        let (_tmp, server) = server_with_alpha();
        let projects = server.home.projects();
        std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o000)).unwrap();
        let result = stage_project(&server, "alpha", "gamma");
        std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err();
        assert!(err.to_string().contains("projects"), "{err}");
        assert!(pending(&server).unwrap().is_none());
        assert!(
            server
                .open()
                .unwrap()
                .grant_rows("gamma")
                .unwrap()
                .is_empty()
        );
    }

    #[test]
    fn a_rename_refuses_secrets_that_the_old_name_never_had() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        seal(&server, "gamma", "OTHER", "v1", "value");
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(err.to_string().contains("base/OTHER"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_rename_refuses_grants_that_changed_after_the_stage() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        actor(&db, "Cy");
        db.grant("Cy", "gamma", Level::Write).unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert!(err.to_string().contains("grants"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_rename_refuses_a_copy_sealed_to_other_devices() {
        let (_tmp, server) = server_with_alpha();
        seal(&server, "alpha", "DEPLOY_KEY", "v1", "value");
        stage_project(&server, "alpha", "gamma").unwrap();
        seal(&server, "gamma", "DEPLOY_KEY", "v1", "value");
        seal(&server, "alpha", "DEPLOY_KEY", "v2", "deleted");
        add_device(&server, 1, "laptop");
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert!(err.to_string().contains("ag secrets rotate"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_rename_waits_until_no_secret_of_the_project_is_live() {
        let (_tmp, server) = server_with_alpha();
        seal(&server, "alpha", "DEPLOY_KEY", "v1", "value");
        stage_project(&server, "alpha", "gamma").unwrap();
        seal(&server, "gamma", "DEPLOY_KEY", "v1", "value");
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(err.to_string().contains("base/DEPLOY_KEY"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
        seal(&server, "alpha", "DEPLOY_KEY", "v2", "deleted");
        rename_project(&server, "alpha", "gamma").unwrap();
        assert!(folder(&server, "gamma").is_dir());
    }

    #[test]
    fn a_rename_that_changed_nothing_lets_the_server_start() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let projects = server.home.projects();
        std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o555)).unwrap();
        let result = rename_project(&server, "alpha", "gamma");
        std::fs::set_permissions(&projects, std::fs::Permissions::from_mode(0o755)).unwrap();
        let err = result.unwrap_err();
        assert!(err.to_string().contains("nothing changed"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
        assert!(server.open().unwrap().moved_rows("alpha").unwrap() >= 1);
        assert_eq!(pending(&server).unwrap().unwrap().phase, Phase::Staged);
        check_settled(&server).unwrap();
    }

    #[test]
    fn a_committed_rename_finishes_when_it_runs_again() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let index_lock = server.root().join(".git/index.lock");
        std::fs::write(&index_lock, "").unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert!(err.to_string().contains("committed"), "{err}");
        assert!(folder(&server, "gamma").is_dir());
        assert_eq!(server.open().unwrap().moved_rows("alpha").unwrap(), 0);
        assert_eq!(pending(&server).unwrap().unwrap().phase, Phase::Committed);
        let refused = check_settled(&server).unwrap_err();
        assert!(
            refused
                .to_string()
                .contains("ag server project rename alpha gamma"),
            "{refused}"
        );
        std::fs::remove_file(&index_lock).unwrap();
        let renamed = rename_project(&server, "alpha", "gamma").unwrap();
        assert!(renamed.commit.is_some());
        let log = crate::git::run(server.root(), &["log", "-1", "--format=%s"]).unwrap();
        assert_eq!(log, "rename: project alpha to gamma");
        assert!(pending(&server).unwrap().is_none());
        check_settled(&server).unwrap();
    }

    #[test]
    fn a_halfway_rename_finishes_when_it_runs_again() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        write_pending(
            &server,
            &Pending {
                from: "alpha".into(),
                to: "gamma".into(),
                phase: Phase::Moving,
            },
        )
        .unwrap();
        std::fs::rename(folder(&server, "alpha"), folder(&server, "gamma")).unwrap();
        assert!(check_settled(&server).is_err());
        let state = project_state(&server, "alpha", "gamma").unwrap();
        assert!(state.folder_at_new && !state.folder_at_old, "{state:?}");
        assert!(state.rows_at_old >= 1, "{state:?}");
        rename_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        assert_eq!(db.moved_rows("alpha").unwrap(), 0);
        assert!(db.moved_rows("gamma").unwrap() >= 1);
        assert!(pending(&server).unwrap().is_none());
    }

    #[test]
    fn a_state_needs_no_lock_and_names_what_blocks_the_rename() {
        let (_tmp, server) = server_with_alpha();
        seal(&server, "alpha", "DEPLOY_KEY", "v1", "value");
        stage_project(&server, "alpha", "gamma").unwrap();
        let _serving = server.take_lock().unwrap();
        let state = project_state(&server, "alpha", "gamma").unwrap();
        assert!(state.folder_at_old && !state.folder_at_new, "{state:?}");
        assert!(state.same_grants && state.same_rules, "{state:?}");
        assert_eq!(state.recipients_old, state.recipients_new);
        assert_eq!(state.live_old, ["base/DEPLOY_KEY"]);
        let problems = state.problems();
        assert!(
            problems.iter().any(|p| p.contains("base/DEPLOY_KEY")),
            "{problems:?}"
        );
        assert!(state.copy_problems().is_empty(), "{state:?}");
    }

    #[test]
    fn a_copy_waits_for_a_stage_and_for_the_same_grants() {
        let (_tmp, server) = server_with_alpha();
        let unstaged = project_state(&server, "alpha", "gamma").unwrap();
        assert!(
            unstaged
                .copy_problems()
                .iter()
                .any(|p| p.contains("not staged")),
            "{unstaged:?}"
        );
        stage_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        actor(&db, "Cy");
        db.grant("Cy", "gamma", Level::Write).unwrap();
        let drifted = project_state(&server, "alpha", "gamma").unwrap();
        assert!(
            drifted.copy_problems().iter().any(|p| p.contains("grants")),
            "{drifted:?}"
        );
    }

    #[test]
    fn a_machine_reads_whether_it_may_copy_with_write_access_to_both_names() {
        let (_tmp, server) = server_with_alpha();
        let db = server.open().unwrap();
        let ana = actor(&db, "Ana");
        let bo = actor(&db, "Bo");
        db.grant("Ana", "alpha", Level::Write).unwrap();
        let unstaged = copy_check(&server.home, &db, &ana, "alpha", "gamma").unwrap();
        assert_eq!(
            (unstaged.from.as_str(), unstaged.to.as_str()),
            ("alpha", "gamma")
        );
        assert!(
            unstaged.problems.iter().any(|p| p.contains("not staged")),
            "{:?}",
            unstaged.problems
        );
        drop(db);
        stage_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        let staged = copy_check(&server.home, &db, &ana, "alpha", "gamma").unwrap();
        assert!(staged.problems.is_empty(), "{:?}", staged.problems);
        let outside = copy_check(&server.home, &db, &bo, "alpha", "gamma").unwrap();
        assert_eq!(outside.problems, unstaged.problems);
    }

    #[test]
    fn a_copy_check_names_nothing_beyond_the_staged_pair() {
        let (_tmp, server) = server_with_alpha();
        let db = server.open().unwrap();
        let ana = actor(&db, "Ana");
        let bo = actor(&db, "Bo");
        db.grant("Ana", "hidden", Level::Write).unwrap();
        let probe = copy_check(&server.home, &db, &bo, "HIDDEN", "zeta").unwrap();
        assert_eq!(probe.problems.len(), 1, "{:?}", probe.problems);
        assert!(
            !probe.problems[0].contains("hidden"),
            "{:?}",
            probe.problems
        );
        drop(db);
        stage_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        db.grant("Ana", "Gamma2", Level::Write).unwrap();
        db.grant("Ana", "ALPHA", Level::Write).unwrap();
        let staged = copy_check(&server.home, &db, &ana, "alpha", "gamma").unwrap();
        assert!(
            staged.problems.iter().any(|p| p.contains("only in case")),
            "{:?}",
            staged.problems
        );
        assert!(
            staged.problems.iter().all(|p| !p.contains("ALPHA")),
            "{:?}",
            staged.problems
        );
    }

    #[test]
    fn the_old_name_takes_no_new_value_once_staged() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        let ana = actor(&db, "Ana");
        let scope = SecretScope::project("alpha").unwrap();
        for kind in [SecretKind::Value, SecretKind::File, SecretKind::Pin] {
            let new = NewSecretVersion {
                env: "base".to_string(),
                name: "DEPLOY_KEY".to_string(),
                version: "v9".to_string(),
                kind: Some(kind),
                ..Default::default()
            };
            let err = db.put_secret(&ana, &scope, &new).unwrap_err();
            assert!(
                err.to_string()
                    .contains("takes only a delete until the rename ends")
                    && !err.to_string().contains("write it to"),
                "{kind:?}: {err}"
            );
        }
    }

    #[test]
    fn a_rename_refuses_rows_that_came_to_the_new_name_after_the_stage() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let db = server.open().unwrap();
        let ana = actor(&db, "Ana");
        db.add_task(&ana, "gamma", "A task of the new name", "")
            .unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert!(err.to_string().contains("rows"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_rename_refuses_an_agent_name_that_another_person_holds() {
        let (_tmp, server) = server_with_alpha();
        let db = server.open().unwrap();
        let bo = actor(&db, "Bo");
        let conn = rusqlite::Connection::open(server.db_file()).unwrap();
        for (project, room, person) in [("alpha", 0, 1), ("gamma", 7, bo.person_id)] {
            conn.execute(
                "INSERT INTO agent_names (project, room_id, name, person_id, created_at, bound_at)
                 VALUES (?1, ?2, 'scout', ?3, 0, 0)",
                rusqlite::params![project, room, person],
            )
            .unwrap();
        }
        stage_project(&server, "alpha", "gamma").unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert!(err.to_string().contains("@scout"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_rename_refuses_while_the_server_serves() {
        let (_tmp, server) = server_with_alpha();
        stage_project(&server, "alpha", "gamma").unwrap();
        let _serving = server.take_lock().unwrap();
        let err = rename_project(&server, "alpha", "gamma").unwrap_err();
        assert_eq!(err.kind(), crate::ErrorKind::Conflict, "{err}");
        assert!(err.to_string().contains("an ag server is serving"), "{err}");
        assert!(folder(&server, "alpha").is_dir());
    }

    #[test]
    fn a_stage_refuses_a_name_that_is_not_a_path_part() {
        let (_tmp, server) = server_with_alpha();
        for bad in ["../gamma", ".gamma", "", "a b"] {
            assert!(stage_project(&server, "alpha", bad).is_err(), "{bad:?}");
        }
        assert!(stage_project(&server, "alpha", "alpha").is_err());
        assert!(pending(&server).unwrap().is_none());
    }
}
