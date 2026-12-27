// The places in the database that name a project, so that `ag server project
// rename` moves every one of them. A table keys on a project through a column
// named `project`, found in the schema itself, so a table added later is
// moved too. The other places are listed here by hand.
//
// A project's secrets never move here: each version is signed over its
// scope `p/<project>` by the device that wrote it, and the server cannot sign
// again. A machine copies them, and a rename waits until none is live. The
// grants and the approval rules of the old name stay where they are: a stage
// copies them to the new name before any secret lands there, and the old
// scope keeps its version history closed to the same people.

use super::{Db, SecretScope, sql};
use crate::{Error, Result};
use rusqlite::params;
use std::collections::BTreeSet;

// Columns that hold a project's name under another name.
const OTHER_COLUMNS: [(&str, &str); 1] = [("skill_syncs", "scope")];
// Settings whose key ends in a project's name: approvals.rules.<project>
// and secrets.allow.<person id>.<project>.
const RULES_PREFIX: &str = "approvals.rules.";
const ALLOW_PREFIX: &str = "secrets.allow.";
// A runner's projects: names joined by commas.
const RUNNER_LISTS: (&str, &str) = ("runners", "projects");
// The table that a stage copies and a rename leaves on the old name.
const KEPT_TABLE: &str = "access";
// The tables that a session fills when an agent works in a checkout of the
// new name before the rename: a stage lets the new name hold these alone.
const PRESENCE: [&str; 2] = ["sessions", "agent_names"];
// The setting that says a rename is staged, moving or committed.
pub const RENAME_KEY: &str = "server.project_rename";

// Why a rename of the rows failed: before its commit, so that nothing
// changed, or with the files moved and the rows not, so that it is halfway.
#[derive(Debug)]
pub enum MoveFailure {
    NothingChanged(Error),
    Halfway(Error),
}

impl Db {
    // Every (table, column) that holds a project's name as its whole value.
    pub fn project_columns(&self) -> Result<Vec<(String, String)>> {
        let mut columns = Vec::new();
        for table in self.tables()? {
            for column in self.columns(&table)? {
                if column == "project" {
                    columns.push((table.clone(), column));
                }
            }
        }
        columns.extend(
            OTHER_COLUMNS
                .iter()
                .map(|(t, c)| (t.to_string(), c.to_string())),
        );
        Ok(columns)
    }

    fn tables(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT name FROM sqlite_master WHERE type = 'table'
                 AND name NOT LIKE 'sqlite_%' ORDER BY name",
            )
            .map_err(sql)?;
        let names = stmt
            .query_map([], |row| row.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(sql)?;
        Ok(names)
    }

    // The columns of a table, with their declared type.
    fn typed_columns(&self, table: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT name, type FROM pragma_table_info(?1) ORDER BY cid")
            .map_err(sql)?;
        let columns = stmt
            .query_map([table], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<(String, String)>>>()
            .map_err(sql)?;
        Ok(columns)
    }

    fn columns(&self, table: &str) -> Result<Vec<String>> {
        Ok(self
            .typed_columns(table)?
            .into_iter()
            .map(|(name, _)| name)
            .collect())
    }

    // How many rows name the project, its secrets left out.
    pub fn project_rows(&self, project: &str) -> Result<usize> {
        let mut count = 0;
        for (table, column) in self.project_columns()? {
            count += self.count(
                &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
                project,
            )?;
        }
        count += self.project_settings(project)?.len();
        count += self.runners_of(project)?.len();
        Ok(count)
    }

    fn count(&self, query: &str, value: &str) -> Result<usize> {
        let n: i64 = self
            .conn
            .query_row(query, [value], |row| row.get(0))
            .map_err(sql)?;
        Ok(n as usize)
    }

    // The keys of the settings that name the project.
    fn project_settings(&self, project: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT key FROM settings WHERE key LIKE 'approvals.rules.%' OR key LIKE 'secrets.allow.%'")
            .map_err(sql)?;
        let keys = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(sql)?;
        Ok(keys
            .into_iter()
            .filter(|key| setting_project(key) == Some(project))
            .collect())
    }

    fn runners_of(&self, project: &str) -> Result<Vec<(i64, String)>> {
        let (table, column) = RUNNER_LISTS;
        let mut stmt = self
            .conn
            .prepare(&format!("SELECT id, {column} FROM {table}"))
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<(i64, String)>>>()
            .map_err(sql)?;
        Ok(rows
            .into_iter()
            .filter(|(_, list)| list.split(',').any(|p| p == project))
            .collect())
    }

    // The live secrets of the project, as env/name: a rename waits for none.
    pub fn project_live_secrets(&self, project: &str) -> Result<Vec<String>> {
        self.live_secrets(&SecretScope::project(project)?)
    }

    // How many rows a rename moves: those that name the project, its grants
    // and its approval rules left out.
    pub fn moved_rows(&self, project: &str) -> Result<usize> {
        let mut count = 0;
        for (table, column) in self.moved_columns()? {
            count += self.count(
                &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
                project,
            )?;
        }
        count += self.moved_settings(project)?.len();
        count += self.runners_of(project)?.len();
        Ok(count)
    }

    // How many rows name the project, its grants, its approval rules and the
    // presence of agents left out.
    pub fn content_rows(&self, project: &str) -> Result<usize> {
        let mut count = 0;
        for (table, column) in self.moved_columns()? {
            if PRESENCE.contains(&table.as_str()) {
                continue;
            }
            count += self.count(
                &format!("SELECT COUNT(*) FROM {table} WHERE {column} = ?1"),
                project,
            )?;
        }
        count += self.moved_settings(project)?.len();
        count += self.runners_of(project)?.len();
        Ok(count)
    }

    // The agent names that stop a rename: a name of another person, in any
    // room, because a name is one person's in a project, and a name of the
    // same person in the same room that a running session holds under `to`.
    pub fn agent_name_conflicts(&self, from: &str, to: &str) -> Result<Vec<String>> {
        let mut out = Vec::new();
        let mut stmt = self
            .conn
            .prepare(
                "SELECT DISTINCT n.name FROM agent_names o JOIN agent_names n ON n.name = o.name
                 WHERE o.project = ?1 AND n.project = ?2 AND n.person_id != o.person_id
                 ORDER BY n.name",
            )
            .map_err(sql)?;
        let names = stmt
            .query_map([from, to], |row| row.get::<_, String>(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(sql)?;
        for name in names {
            out.push(format!(
                "@{name} is the agent of one person in {from} and of another in {to}: a name is one person's in a project, so one of them takes another name first"
            ));
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT n.name, n.room_id, n.session_id FROM agent_names o
                 JOIN agent_names n ON n.name = o.name AND n.room_id = o.room_id
                   AND n.person_id = o.person_id
                 JOIN sessions s ON s.id = n.session_id
                 WHERE o.project = ?1 AND n.project = ?2 AND s.ended_at IS NULL
                 ORDER BY n.name",
            )
            .map_err(sql)?;
        let live = stmt
            .query_map([from, to], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(sql)?;
        for (name, room, session) in live {
            out.push(format!(
                "@{name} in room {room} of {to} is held by a session that still runs: end it with `ag sessions end {session}`, then run this again"
            ));
        }
        Ok(out)
    }

    fn moved_columns(&self) -> Result<Vec<(String, String)>> {
        Ok(self
            .project_columns()?
            .into_iter()
            .filter(|(table, _)| table != KEPT_TABLE)
            .collect())
    }

    fn moved_settings(&self, project: &str) -> Result<Vec<String>> {
        Ok(self
            .project_settings(project)?
            .into_iter()
            .filter(|key| !key.starts_with(RULES_PREFIX))
            .collect())
    }

    // Every project name that a row holds, the scopes of secrets included.
    pub fn row_project_names(&self) -> Result<BTreeSet<String>> {
        let mut names = BTreeSet::new();
        for (table, column) in self.project_columns()? {
            names.extend(self.strings(&format!(
                "SELECT DISTINCT {column} FROM {table} WHERE {column} IS NOT NULL"
            ))?);
        }
        for key in self.strings("SELECT key FROM settings")? {
            if let Some(project) = setting_project(&key) {
                names.insert(project.to_string());
            }
        }
        let (table, column) = RUNNER_LISTS;
        for list in self.strings(&format!("SELECT {column} FROM {table}"))? {
            names.extend(list.split(',').filter(|p| !p.is_empty()).map(String::from));
        }
        let scopes = "SELECT scope FROM secret_versions UNION SELECT scope FROM secret_scopes";
        for scope in self.strings(scopes)? {
            if let Some(project) = scope.strip_prefix("p/") {
                names.insert(project.to_string());
            }
        }
        Ok(names)
    }

    fn strings(&self, query: &str) -> Result<Vec<String>> {
        let mut stmt = self.conn.prepare(query).map_err(sql)?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<Vec<String>>>()
            .map_err(sql)?;
        Ok(rows)
    }

    // The grants of a project as (person id, level), removed people included:
    // their grants close a project too.
    pub fn grant_rows(&self, project: &str) -> Result<BTreeSet<(i64, String)>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "SELECT person_id, level FROM {KEPT_TABLE} WHERE project = ?1"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map([project], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?
            .collect::<rusqlite::Result<BTreeSet<(i64, String)>>>()
            .map_err(sql)?;
        Ok(rows)
    }

    pub fn approval_rules_of(&self, project: &str) -> Result<Option<String>> {
        self.setting(&format!("{RULES_PREFIX}{project}"))
    }

    // Copies the grants and the approval rules of `from` to `to`, and writes
    // the rename's marker, in one transaction. Gives the count of grants.
    pub fn stage_project_rows(&self, from: &str, to: &str, marker: &str) -> Result<usize> {
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let grants = tx
            .execute(
                &format!(
                    "INSERT INTO {KEPT_TABLE} (project, person_id, level, granted_at)
                     SELECT ?2, person_id, level, granted_at FROM {KEPT_TABLE} WHERE project = ?1"
                ),
                params![from, to],
            )
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO settings (key, value) SELECT ?2, value FROM settings WHERE key = ?1",
            params![
                format!("{RULES_PREFIX}{from}"),
                format!("{RULES_PREFIX}{to}")
            ],
        )
        .map_err(sql)?;
        tx.execute(
            "INSERT INTO settings (key, value) VALUES (?1, ?2)",
            params![RENAME_KEY, marker],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(grants)
    }

    // Every secret of the project with a version, live or not, as env/name.
    pub fn project_secret_names(&self, project: &str) -> Result<BTreeSet<String>> {
        let scope = SecretScope::project(project)?.to_string();
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT env, name FROM secret_versions WHERE scope = ?1")
            .map_err(sql)?;
        let rows = stmt
            .query_map([scope], |row| {
                Ok(format!(
                    "{}/{}",
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?
                ))
            })
            .map_err(sql)?
            .collect::<rusqlite::Result<BTreeSet<String>>>()
            .map_err(sql)?;
        Ok(rows)
    }

    // Moves every row that names `from` to `to` in one transaction, its
    // grants and approval rules left on `from`, writes `committed` as the
    // rename's marker in it, and calls `move_files` before the commit. An
    // agent name that both hold in one room for one person stays the one of
    // `from` when no running session holds the one of `to`: that one was
    // taken in a checkout of the new name, and its session takes it again.
    // Any other shared agent name stops the rename. When `move_files` fails,
    // no row moves. When the commit fails, `move_back` undoes what
    // `move_files` did. When that fails too, the files are at `to` and the
    // rows at `from`: halfway.
    pub fn rename_project_rows(
        &self,
        from: &str,
        to: &str,
        committed: Option<&str>,
        move_files: impl FnOnce() -> Result<()>,
        move_back: impl FnOnce() -> Result<()>,
    ) -> std::result::Result<Vec<(String, usize)>, MoveFailure> {
        let unchanged = MoveFailure::NothingChanged;
        let conflicts = self.agent_name_conflicts(from, to).map_err(unchanged)?;
        if !conflicts.is_empty() {
            return Err(unchanged(Error::conflict(conflicts.join("; "))));
        }
        let columns = self.moved_columns().map_err(unchanged)?;
        let settings = self.moved_settings(from).map_err(unchanged)?;
        let runners = self.runners_of(from).map_err(unchanged)?;
        let tx = self
            .conn
            .unchecked_transaction()
            .map_err(|e| unchanged(sql(e)))?;
        let mut moved = Vec::new();
        let dropped = tx
            .execute(
                "DELETE FROM agent_names WHERE project = ?2
                   AND EXISTS (SELECT 1 FROM agent_names o WHERE o.project = ?1
                     AND o.room_id = agent_names.room_id AND o.name = agent_names.name
                     AND o.person_id = agent_names.person_id)
                   AND NOT EXISTS (SELECT 1 FROM sessions s
                     WHERE s.id = agent_names.session_id AND s.ended_at IS NULL)",
                params![from, to],
            )
            .map_err(|e| unchanged(sql(e)))?;
        if dropped > 0 {
            moved.push(("agent_names of the new name dropped".to_string(), dropped));
        }
        for (table, column) in columns {
            let n = tx
                .execute(
                    &format!("UPDATE {table} SET {column} = ?2 WHERE {column} = ?1"),
                    params![from, to],
                )
                .map_err(|e| unchanged(sql(e)))?;
            if n > 0 {
                moved.push((format!("{table}.{column}"), n));
            }
        }
        for key in &settings {
            let new_key = format!("{}{to}", &key[..key.len() - from.len()]);
            tx.execute(
                "UPDATE settings SET key = ?2 WHERE key = ?1",
                params![key, new_key],
            )
            .map_err(|e| unchanged(sql(e)))?;
        }
        if !settings.is_empty() {
            moved.push(("settings.key".to_string(), settings.len()));
        }
        let (table, column) = RUNNER_LISTS;
        for (id, list) in &runners {
            tx.execute(
                &format!("UPDATE {table} SET {column} = ?2 WHERE id = ?1"),
                params![id, renamed_list(list, from, to)],
            )
            .map_err(|e| unchanged(sql(e)))?;
        }
        if !runners.is_empty() {
            moved.push((format!("{table}.{column}"), runners.len()));
        }
        if let Some(marker) = committed {
            tx.execute(
                "UPDATE settings SET value = ?2 WHERE key = ?1",
                params![RENAME_KEY, marker],
            )
            .map_err(|e| unchanged(sql(e)))?;
        }
        move_files().map_err(unchanged)?;
        if let Err(e) = tx.commit() {
            let failed = sql(e);
            return Err(match move_back() {
                Ok(()) => unchanged(failed),
                Err(back) => MoveFailure::Halfway(Error::new(format!(
                    "{failed}, and the files did not move back: {back}"
                ))),
            });
        }
        Ok(moved)
    }

    // The text columns that still contain `name` inside a longer value, such
    // as a link in a message or a room's name: a rename leaves them, and
    // lists them with their count of rows.
    pub fn project_mentions(&self, name: &str) -> Result<Vec<(String, usize)>> {
        let keys = self.project_columns()?;
        let mut found = Vec::new();
        for table in self.tables()? {
            for (column, kind) in self.typed_columns(&table)? {
                let is_key = keys.iter().any(|(t, c)| *t == table && *c == column);
                if is_key || !kind.eq_ignore_ascii_case("TEXT") {
                    continue;
                }
                let n = self.count(
                    &format!("SELECT COUNT(*) FROM {table} WHERE instr({column}, ?1) > 0"),
                    name,
                )?;
                if n > 0 {
                    found.push((format!("{table}.{column}"), n));
                }
            }
        }
        Ok(found)
    }
}

// The project a setting's key ends in, for the keys that end in one.
fn setting_project(key: &str) -> Option<&str> {
    if let Some(project) = key.strip_prefix(RULES_PREFIX) {
        return Some(project);
    }
    let rest = key.strip_prefix(ALLOW_PREFIX)?;
    let (person, project) = rest.split_once('.')?;
    person
        .bytes()
        .all(|b| b.is_ascii_digit())
        .then_some(project)
}

fn renamed_list(list: &str, from: &str, to: &str) -> String {
    list.split(',')
        .map(|p| if p == from { to } else { p })
        .collect::<Vec<_>>()
        .join(",")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Every table, by whether it names a project. A new table fails this
    // test until it is put in one of the two lists, and a table in the
    // first list is moved by a rename.
    const KEYED: [&str; 11] = [
        "access",
        "agent_names",
        "approvals",
        "feedback",
        "item_tags",
        "receipts",
        "rooms",
        "runs",
        "sessions",
        "skill_syncs",
        "tasks",
    ];
    // The tables of the vault, whose scope `p/<project>` stays.
    const SECRET_TABLES: [&str; 3] = ["secret_scopes", "secret_versions", "secret_reads"];
    // A doc request names its project in its row of `approvals`.
    const OTHERS: [&str; 26] = [
        "channel_members",
        "channels",
        "device_signatures",
        "devices",
        "doc_request_files",
        "doc_requests",
        "events",
        "mail_numbers",
        "message_notes",
        "messages",
        "note_grants",
        "note_proposals",
        "people",
        "room_log",
        "room_members",
        "runners",
        "secret_reads",
        "secret_scopes",
        "secret_versions",
        "settings",
        "tag_aliases",
        "tag_proposal_sessions",
        "tag_proposals",
        "tags",
        "task_steps",
        "tokens",
    ];

    #[test]
    fn every_table_is_known_as_keyed_or_not() {
        let db = Db::in_memory();
        let tables = db.tables().unwrap();
        let mut keyed: Vec<String> = db
            .project_columns()
            .unwrap()
            .into_iter()
            .map(|(t, _)| t)
            .collect();
        keyed.sort();
        assert_eq!(keyed, KEYED);
        for table in &tables {
            assert!(
                KEYED.contains(&table.as_str()) || OTHERS.contains(&table.as_str()),
                "{table} is new: put it in KEYED when it names a project, else in OTHERS"
            );
        }
        for table in SECRET_TABLES {
            assert!(tables.iter().any(|t| t == table), "{table}");
        }
    }

    #[test]
    fn a_setting_key_names_its_project() {
        assert_eq!(setting_project("approvals.rules.alpha"), Some("alpha"));
        assert_eq!(setting_project("secrets.allow.3.alpha"), Some("alpha"));
        assert_eq!(setting_project("secrets.allow.x.alpha"), None);
        assert_eq!(setting_project("server.admins"), None);
    }

    #[test]
    fn a_runner_list_renames_only_the_whole_name() {
        assert_eq!(
            renamed_list("alpha,alphabet,beta", "alpha", "gamma"),
            "gamma,alphabet,beta"
        );
    }

    fn seeded() -> (Db, crate::server::Actor) {
        let db = Db::in_memory();
        db.add_person("Ana").unwrap();
        let ana = db
            .authenticate(&db.add_person_token("Ana", "").unwrap())
            .unwrap()
            .unwrap();
        db.add_task(&ana, "alpha", "Fix the login", "see alpha/docs/plan")
            .unwrap();
        db.grant("Ana", "alpha", super::super::Level::Write)
            .unwrap();
        db.set_setting("approvals.rules.alpha", Some("{}")).unwrap();
        db.set_setting(
            &format!("secrets.allow.{}.alpha", ana.person_id),
            Some("[\"GH_TOKEN\"]"),
        )
        .unwrap();
        let revision = "a".repeat(64);
        db.record_skill_syncs(&ana, "mac", "alpha", &[("deploy".into(), revision)])
            .unwrap();
        db.conn
            .execute(
                "INSERT INTO runners (person_id, name, projects, started_at, last_seen_at)
                 VALUES (?1, 'dev', 'beta,alpha', 0, 0)",
                [ana.person_id],
            )
            .unwrap();
        db.conn
            .execute_batch(
                "INSERT INTO devices (person_id, name, kind, recipient, signer, signature, created_at)
                   VALUES (1, 'mac', 'device', 'r', 's', 'sig', 0);
                 INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
                   person_id, revision, created_at)
                   VALUES ('p/alpha', 'base', 'DEPLOY_KEY', 'v1', 'value', 'sig', 1, 1, 1, 0);",
            )
            .unwrap();
        (db, ana)
    }

    #[test]
    fn a_rename_moves_every_row_and_never_a_secret() {
        let (db, ana) = seeded();
        let grants = db.grant_rows("alpha").unwrap();
        let moved = db
            .rename_project_rows("alpha", "gamma", None, || Ok(()), || Ok(()))
            .unwrap();
        let names: Vec<&str> = moved.iter().map(|(c, _)| c.as_str()).collect();
        for column in [
            "skill_syncs.scope",
            "tasks.project",
            "settings.key",
            "runners.projects",
        ] {
            assert!(names.contains(&column), "{column} in {moved:?}");
        }
        assert!(!names.contains(&"access.project"), "{moved:?}");
        assert_eq!(db.moved_rows("alpha").unwrap(), 0);
        assert_eq!(db.grant_rows("alpha").unwrap(), grants);
        assert!(db.grant_rows("gamma").unwrap().is_empty());
        assert_eq!(
            db.project_live_secrets("alpha").unwrap(),
            ["base/DEPLOY_KEY"]
        );
        assert!(db.project_live_secrets("gamma").unwrap().is_empty());
        assert!(db.approval_rules_of("alpha").unwrap().is_some());
        assert!(db.approval_rules_of("gamma").unwrap().is_none());
        let allow = format!("secrets.allow.{}.gamma", ana.person_id);
        assert!(db.setting(&allow).unwrap().is_some());
        let lists: String = db
            .conn
            .query_row("SELECT projects FROM runners", [], |row| row.get(0))
            .unwrap();
        assert_eq!(lists, "beta,gamma");
        let mentions = db.project_mentions("alpha").unwrap();
        assert!(
            mentions.iter().any(|(c, n)| c == "tasks.body" && *n == 1),
            "{mentions:?}"
        );
    }

    #[test]
    fn a_stage_copies_the_grants_by_person_and_the_rules() {
        let (db, _) = seeded();
        db.add_person("Bo").unwrap();
        db.grant("Bo", "alpha", super::super::Level::Write).unwrap();
        db.remove_person("Bo").unwrap();
        assert_eq!(
            db.stage_project_rows("alpha", "gamma", "marker").unwrap(),
            2
        );
        let grants = db.grant_rows("gamma").unwrap();
        assert_eq!(grants.len(), 2, "{grants:?}");
        assert_eq!(grants, db.grant_rows("alpha").unwrap());
        assert_eq!(
            db.approval_rules_of("gamma").unwrap(),
            db.approval_rules_of("alpha").unwrap()
        );
        assert_eq!(
            db.scope_recipients(&SecretScope::project("gamma").unwrap())
                .unwrap(),
            db.scope_recipients(&SecretScope::project("alpha").unwrap())
                .unwrap()
        );
        assert_eq!(db.moved_rows("gamma").unwrap(), 0);
    }

    #[test]
    fn every_name_in_a_row_or_a_secret_scope_is_a_project_name() {
        let (db, ana) = seeded();
        db.add_task(&ana, "Delta", "Only a row", "").unwrap();
        db.conn
            .execute(
                "INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
                   person_id, revision, created_at)
                 VALUES ('p/Gamma', 'base', 'TOKEN', 'v1', 'value', 'sig', 1, 1, 1, 0)",
                [],
            )
            .unwrap();
        let names = db.row_project_names().unwrap();
        for name in ["alpha", "beta", "Delta", "Gamma"] {
            assert!(names.contains(name), "{name} in {names:?}");
        }
        assert_eq!(
            db.project_secret_names("Gamma").unwrap(),
            BTreeSet::from(["base/TOKEN".to_string()])
        );
    }

    #[test]
    fn a_failed_file_move_moves_no_row() {
        let (db, _) = seeded();
        let before = db.moved_rows("alpha").unwrap();
        let failed = db.rename_project_rows(
            "alpha",
            "gamma",
            None,
            || Err(crate::Error::new("the folder did not move")),
            || Ok(()),
        );
        match failed {
            Err(MoveFailure::NothingChanged(e)) => {
                assert!(e.to_string().contains("did not move"), "{e}")
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(db.moved_rows("alpha").unwrap(), before);
        assert_eq!(db.moved_rows("gamma").unwrap(), 0);
    }

    fn take_name(db: &Db, project: &str, name: &str, created_at: i64) {
        bind(db, project, 0, name, 1, None, created_at);
    }

    // An agent name in a room, held by a person, with a session that still
    // runs (Some(true)), one that ended (Some(false)) or none.
    fn bind(
        db: &Db,
        project: &str,
        room: i64,
        name: &str,
        person: i64,
        live: Option<bool>,
        at: i64,
    ) {
        let session = live.map(|running| {
            let id = format!("s-{project}-{room}-{name}");
            let ended: Option<i64> = (!running).then_some(at);
            db.conn
                .execute(
                    "INSERT INTO sessions (id, person_id, agent, machine, project, started_at,
                       last_seen_at, ended_at)
                     VALUES (?1, ?2, 'scout', 'mac', ?3, ?4, ?4, ?5)",
                    params![id, person, project, at, ended],
                )
                .unwrap();
            id
        });
        db.conn
            .execute(
                "INSERT INTO agent_names (project, room_id, name, person_id, session_id,
                   created_at, bound_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                params![project, room, name, person, session, at],
            )
            .unwrap();
    }

    fn second_person(db: &Db) -> i64 {
        db.add_person("Bo").unwrap();
        db.person("Bo").unwrap().id
    }

    #[test]
    fn a_new_name_may_hold_the_presence_of_agents_alone() {
        let (db, ana) = seeded();
        take_name(&db, "gamma", "claude", 9);
        assert_eq!(db.content_rows("gamma").unwrap(), 0);
        db.add_task(&ana, "gamma", "A task", "").unwrap();
        assert_eq!(db.content_rows("gamma").unwrap(), 1);
    }

    #[test]
    fn a_grant_or_a_rule_is_not_content() {
        let (db, _) = seeded();
        db.stage_project_rows("alpha", "gamma", "marker").unwrap();
        assert_eq!(db.content_rows("gamma").unwrap(), 0);
    }

    #[test]
    fn a_stage_that_fails_leaves_no_grant_and_no_marker() {
        let (db, _) = seeded();
        db.conn
            .execute_batch(&format!(
                "CREATE TRIGGER no_marker BEFORE INSERT ON settings WHEN NEW.key = '{RENAME_KEY}'
                 BEGIN SELECT RAISE(ABORT, 'no marker'); END;"
            ))
            .unwrap();
        let err = db
            .stage_project_rows("alpha", "gamma", "marker")
            .unwrap_err();
        assert!(err.to_string().contains("no marker"), "{err}");
        assert!(db.grant_rows("gamma").unwrap().is_empty());
        assert!(db.approval_rules_of("gamma").unwrap().is_none());
        assert!(db.setting(RENAME_KEY).unwrap().is_none());
    }

    #[test]
    fn a_stage_writes_its_marker_with_the_grants() {
        let (db, _) = seeded();
        db.stage_project_rows("alpha", "gamma", "marker").unwrap();
        assert_eq!(db.setting(RENAME_KEY).unwrap().as_deref(), Some("marker"));
        assert!(db.stage_project_rows("alpha", "delta", "other").is_err());
        assert!(db.grant_rows("delta").unwrap().is_empty());
    }

    #[test]
    fn a_rename_marks_its_commit_in_the_same_transaction() {
        let (db, _) = seeded();
        db.stage_project_rows("alpha", "gamma", "staged").unwrap();
        db.rename_project_rows("alpha", "gamma", Some("committed"), || Ok(()), || Ok(()))
            .unwrap();
        assert_eq!(
            db.setting(RENAME_KEY).unwrap().as_deref(),
            Some("committed")
        );
        failing_commit(&db);
        db.set_setting(RENAME_KEY, Some("moving")).unwrap();
        db.conn
            .execute("INSERT INTO owners VALUES ('gamma')", [])
            .unwrap();
        db.conn
            .execute("INSERT INTO ledger VALUES ('gamma')", [])
            .unwrap();
        assert!(
            db.rename_project_rows("gamma", "delta", Some("committed"), || Ok(()), || Ok(()))
                .is_err()
        );
        assert_eq!(db.setting(RENAME_KEY).unwrap().as_deref(), Some("moving"));
    }

    #[test]
    fn an_agent_name_of_another_person_in_any_room_is_a_conflict() {
        let (db, _) = seeded();
        let bo = second_person(&db);
        bind(&db, "alpha", 0, "scout", 1, None, 5);
        bind(&db, "gamma", 7, "scout", bo, None, 9);
        bind(&db, "alpha", 0, "guide", 1, None, 5);
        bind(&db, "gamma", 7, "guide", 1, None, 9);
        let conflicts = db.agent_name_conflicts("alpha", "gamma").unwrap();
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert!(conflicts[0].contains("@scout"), "{conflicts:?}");
    }

    #[test]
    fn a_live_agent_name_of_the_new_name_is_a_conflict() {
        let (db, _) = seeded();
        bind(&db, "alpha", 0, "ranger", 1, None, 5);
        bind(&db, "gamma", 0, "ranger", 1, Some(true), 9);
        bind(&db, "alpha", 0, "pilot", 1, None, 5);
        bind(&db, "gamma", 0, "pilot", 1, Some(false), 9);
        let conflicts = db.agent_name_conflicts("alpha", "gamma").unwrap();
        assert_eq!(conflicts.len(), 1, "{conflicts:?}");
        assert!(conflicts[0].contains("@ranger"), "{conflicts:?}");
        assert!(conflicts[0].contains("ag sessions end"), "{conflicts:?}");
    }

    #[test]
    fn a_rename_never_drops_a_live_agent_name() {
        let (db, _) = seeded();
        bind(&db, "alpha", 0, "ranger", 1, None, 5);
        bind(&db, "gamma", 0, "ranger", 1, Some(true), 9);
        let failed = db.rename_project_rows("alpha", "gamma", None, || Ok(()), || Ok(()));
        assert!(
            matches!(failed, Err(MoveFailure::NothingChanged(_))),
            "{failed:?}"
        );
        let live: i64 = db
            .conn
            .query_row(
                "SELECT COUNT(*) FROM agent_names WHERE project = 'gamma' AND name = 'ranger'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(live, 1);
    }

    #[test]
    fn a_rename_never_drops_an_agent_name_of_another_person() {
        let (db, _) = seeded();
        let bo = second_person(&db);
        bind(&db, "alpha", 0, "scout", 1, None, 5);
        bind(&db, "gamma", 0, "scout", bo, None, 9);
        let failed = db.rename_project_rows("alpha", "gamma", None, || Ok(()), || Ok(()));
        assert!(
            matches!(failed, Err(MoveFailure::NothingChanged(_))),
            "{failed:?}"
        );
    }

    #[test]
    fn a_rename_drops_the_agent_names_that_the_new_name_also_holds() {
        let (db, _) = seeded();
        take_name(&db, "alpha", "claude", 5);
        take_name(&db, "alpha", "codex", 5);
        take_name(&db, "gamma", "claude", 9);
        take_name(&db, "gamma", "opus", 9);
        let moved = db
            .rename_project_rows("alpha", "gamma", None, || Ok(()), || Ok(()))
            .unwrap();
        assert!(
            moved
                .iter()
                .any(|(c, n)| c == "agent_names of the new name dropped" && *n == 1),
            "{moved:?}"
        );
        let names: Vec<(String, i64)> = db
            .conn
            .prepare(
                "SELECT name, created_at FROM agent_names WHERE project = 'gamma' ORDER BY name",
            )
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            names,
            [
                ("claude".to_string(), 5),
                ("codex".to_string(), 5),
                ("opus".to_string(), 9)
            ]
        );
    }

    // A deferred foreign key is checked at the commit, so the commit fails.
    fn failing_commit(db: &Db) {
        db.conn
            .execute_batch(
                "CREATE TABLE owners (name TEXT PRIMARY KEY);
                 CREATE TABLE ledger (project TEXT REFERENCES owners(name)
                   DEFERRABLE INITIALLY DEFERRED);
                 INSERT INTO owners VALUES ('alpha');
                 INSERT INTO ledger VALUES ('alpha');",
            )
            .unwrap();
    }

    #[test]
    fn a_failed_commit_moves_the_files_back_and_no_row() {
        let (db, _) = seeded();
        failing_commit(&db);
        let before = db.moved_rows("alpha").unwrap();
        let back = std::cell::Cell::new(false);
        let failed = db.rename_project_rows(
            "alpha",
            "gamma",
            None,
            || Ok(()),
            || {
                back.set(true);
                Ok(())
            },
        );
        match failed {
            Err(MoveFailure::NothingChanged(e)) => {
                assert!(e.to_string().contains("FOREIGN KEY"), "{e}")
            }
            other => panic!("{other:?}"),
        }
        assert!(back.get());
        assert_eq!(db.moved_rows("alpha").unwrap(), before);
        assert_eq!(db.moved_rows("gamma").unwrap(), 0);
    }

    #[test]
    fn a_failed_commit_and_a_failed_move_back_leave_it_halfway() {
        let (db, _) = seeded();
        failing_commit(&db);
        let before = db.moved_rows("alpha").unwrap();
        let failed = db.rename_project_rows(
            "alpha",
            "gamma",
            None,
            || Ok(()),
            || Err(crate::Error::new("the folder stayed")),
        );
        match failed {
            Err(MoveFailure::Halfway(e)) => {
                let text = e.to_string();
                assert!(text.contains("FOREIGN KEY"), "{text}");
                assert!(text.contains("the folder stayed"), "{text}");
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(db.moved_rows("alpha").unwrap(), before);
    }

    #[test]
    fn a_deleted_secret_is_not_live() {
        let (db, _) = seeded();
        assert_eq!(
            db.project_live_secrets("alpha").unwrap(),
            ["base/DEPLOY_KEY"]
        );
        db.conn
            .execute(
                "INSERT INTO secret_versions (scope, env, name, version, kind, signature, device_id,
                   person_id, revision, created_at)
                 VALUES ('p/alpha', 'base', 'DEPLOY_KEY', 'v2', 'deleted', 'sig', 1, 1, 2, 0)",
                [],
            )
            .unwrap();
        assert!(db.project_live_secrets("alpha").unwrap().is_empty());
    }
}
