// The places in the database that name a project, so that `ag server project
// rename` moves every one of them. A table keys on a project through a column
// named `project`, found in the schema itself, so a table added later is
// moved too. The other places are listed here by hand.
//
// A project's secrets never move here: each version is signed over its
// scope `p/<project>` by the device that wrote it, and the server cannot sign
// again. A machine copies them, and a rename waits until none is live.

use super::{Db, SecretScope, sql};
use crate::Result;
use rusqlite::params;

// Columns that hold a project's name under another name.
const OTHER_COLUMNS: [(&str, &str); 1] = [("skill_syncs", "scope")];
// Settings whose key ends in a project's name: approvals.rules.<project>
// and secrets.allow.<person id>.<project>.
const RULES_PREFIX: &str = "approvals.rules.";
const ALLOW_PREFIX: &str = "secrets.allow.";
// A runner's projects: names joined by commas.
const RUNNER_LISTS: (&str, &str) = ("runners", "projects");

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

    // Moves every row that names `from` to `to` in one transaction, and calls
    // `move_files` before the commit. When `move_files` fails, no row moves.
    // When the commit fails, `move_back` undoes what `move_files` did.
    pub fn rename_project_rows(
        &self,
        from: &str,
        to: &str,
        move_files: impl FnOnce() -> Result<()>,
        move_back: impl FnOnce() -> Result<()>,
    ) -> Result<Vec<(String, usize)>> {
        let columns = self.project_columns()?;
        let settings = self.project_settings(from)?;
        let runners = self.runners_of(from)?;
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        let mut moved = Vec::new();
        for (table, column) in columns {
            let n = tx
                .execute(
                    &format!("UPDATE {table} SET {column} = ?2 WHERE {column} = ?1"),
                    params![from, to],
                )
                .map_err(sql)?;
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
            .map_err(sql)?;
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
            .map_err(sql)?;
        }
        if !runners.is_empty() {
            moved.push((format!("{table}.{column}"), runners.len()));
        }
        move_files()?;
        if let Err(e) = tx.commit() {
            let failed = sql(e);
            return match move_back() {
                Ok(()) => Err(failed),
                Err(back) => Err(crate::Error::new(format!(
                    "{failed}, and the files did not move back: {back}"
                ))),
            };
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
    const OTHERS: [&str; 24] = [
        "channel_members",
        "channels",
        "device_signatures",
        "devices",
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
        let moved = db
            .rename_project_rows("alpha", "gamma", || Ok(()), || Ok(()))
            .unwrap();
        let names: Vec<&str> = moved.iter().map(|(c, _)| c.as_str()).collect();
        for column in [
            "access.project",
            "skill_syncs.scope",
            "tasks.project",
            "settings.key",
            "runners.projects",
        ] {
            assert!(names.contains(&column), "{column} in {moved:?}");
        }
        assert_eq!(db.project_rows("alpha").unwrap(), 0);
        assert_eq!(
            db.project_live_secrets("alpha").unwrap(),
            ["base/DEPLOY_KEY"]
        );
        assert!(db.project_live_secrets("gamma").unwrap().is_empty());
        assert!(db.setting("approvals.rules.gamma").unwrap().is_some());
        assert!(db.setting("approvals.rules.alpha").unwrap().is_none());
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
    fn a_failed_file_move_moves_no_row() {
        let (db, _) = seeded();
        let before = db.project_rows("alpha").unwrap();
        let err = db
            .rename_project_rows(
                "alpha",
                "gamma",
                || Err(crate::Error::new("the folder did not move")),
                || Ok(()),
            )
            .unwrap_err();
        assert!(err.to_string().contains("did not move"), "{err}");
        assert_eq!(db.project_rows("alpha").unwrap(), before);
        assert_eq!(db.project_rows("gamma").unwrap(), 0);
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
