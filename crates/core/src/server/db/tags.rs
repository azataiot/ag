// The tag vocabulary: which tags exist, what each is for, and the aliases
// that point other names at them. Tags are global, across every project.
// A person adds, aliases, renames and retires tags; anyone who may write
// an item puts tags on it, and every write is checked here, as a doc's
// status is: an unknown tag is refused with the closest one, an alias is
// saved as its tag, and a retired tag stays only where it already was.

use super::{Db, now, sql};
use crate::server::Actor;
use crate::tags::{check_description, closest, normalize};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TagState {
    // In use: anyone who writes an item may put it there.
    Approved,
    // Proposed by an agent and waiting on a person: only the sessions on
    // the proposal put it on items until it is decided.
    Pending,
    // Kept on the items that carry it, but taking no new uses.
    Retired,
}

impl TagState {
    pub fn as_str(self) -> &'static str {
        match self {
            TagState::Approved => "approved",
            TagState::Pending => "pending",
            TagState::Retired => "retired",
        }
    }

    fn parse(text: &str) -> TagState {
        match text {
            "pending" => TagState::Pending,
            "retired" => TagState::Retired,
            _ => TagState::Approved,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tag {
    pub name: String,
    pub description: String,
    pub state: TagState,
    #[serde(default)]
    pub aliases: Vec<String>,
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    /// How many docs carry it, in the projects the reader may read. Filled
    /// by the server's list from its search index; zero elsewhere.
    #[serde(default)]
    pub docs: usize,
    /// How many tasks carry it, in the projects the reader may read.
    #[serde(default)]
    pub tasks: usize,
    /// How many sheets and pages carry it, in the projects the reader may
    /// read.
    #[serde(default)]
    pub sheets: usize,
    #[serde(default)]
    pub pages: usize,
}

// An item's tags after a write, and whether the write changed them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tagged {
    pub tags: Vec<String>,
    pub changed: bool,
}

// What a rename did: `merged` when `to` was a tag already, so the items of
// both now carry `to`. The old name stays as an alias of the new one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Renamed {
    pub from: String,
    pub to: String,
    pub merged: bool,
}

const TAG_SELECT: &str =
    "SELECT name, description, state, created_by, created_at, updated_at FROM tags";

fn tag_row(row: &rusqlite::Row) -> rusqlite::Result<Tag> {
    Ok(Tag {
        name: row.get(0)?,
        description: row.get(1)?,
        state: TagState::parse(&row.get::<_, String>(2)?),
        aliases: Vec::new(),
        created_by: row.get(3)?,
        created_at: row.get(4)?,
        updated_at: row.get(5)?,
        docs: 0,
        tasks: 0,
        sheets: 0,
        pages: 0,
    })
}

fn only_people(by: &Actor, what: &str) -> Result<()> {
    if by.agent.is_some() {
        return Err(Error::permission(format!(
            "an agent never {what}: a person does, with `ag tags` or in the web view"
        )));
    }
    Ok(())
}

// Where a tag shows in history: `#macos`.
fn target(name: &str) -> String {
    format!("#{name}")
}

impl Db {
    // Every tag, by name, with its aliases.
    pub fn tags(&self) -> Result<Vec<Tag>> {
        let mut stmt = self
            .conn
            .prepare(&format!("{TAG_SELECT} ORDER BY name"))
            .map_err(sql)?;
        let mut tags: Vec<Tag> = stmt
            .query_map([], tag_row)
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)?;
        let mut stmt = self
            .conn
            .prepare("SELECT alias, tag FROM tag_aliases ORDER BY alias")
            .map_err(sql)?;
        let aliases = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql)?;
        for alias in aliases {
            let (alias, tag) = alias.map_err(sql)?;
            if let Some(found) = tags.iter_mut().find(|t| t.name == tag) {
                found.aliases.push(alias);
            }
        }
        Ok(tags)
    }

    // One tag by its own name, with its aliases.
    pub fn tag(&self, name: &str) -> Result<Option<Tag>> {
        let name = normalize(name)?;
        let found = self
            .conn
            .query_row(&format!("{TAG_SELECT} WHERE name = ?1"), [&name], tag_row)
            .optional()
            .map_err(sql)?;
        let Some(mut tag) = found else {
            return Ok(None);
        };
        let mut stmt = self
            .conn
            .prepare("SELECT alias FROM tag_aliases WHERE tag = ?1 ORDER BY alias")
            .map_err(sql)?;
        tag.aliases = stmt
            .query_map([&name], |row| row.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)?;
        Ok(Some(tag))
    }

    // The tag a name means: the tag of that name, or the tag an alias of
    // that name points at. None for a name ag does not know.
    pub fn resolve_tag(&self, name: &str) -> Result<Option<String>> {
        let name = normalize(name)?;
        self.conn
            .query_row(
                "SELECT name FROM tags WHERE name = ?1
                 UNION ALL SELECT tag FROM tag_aliases WHERE alias = ?1 LIMIT 1",
                [&name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)
    }

    /// The tags a search names, each as the tag it stands for: an alias
    /// gives the tag it points at, and a name that is no tag stays itself,
    /// since a doc's own line may still carry it.
    pub fn search_tags(&self, names: &[String]) -> Result<Vec<String>> {
        let mut found: Vec<String> = Vec::new();
        for name in names {
            let Ok(normal) = normalize(name) else {
                continue;
            };
            let tag = self.resolve_tag(&normal)?.unwrap_or(normal);
            if !found.contains(&tag) {
                found.push(tag);
            }
        }
        Ok(found)
    }

    pub(super) fn alias_of(&self, name: &str) -> Result<Option<String>> {
        self.conn
            .query_row(
                "SELECT tag FROM tag_aliases WHERE alias = ?1",
                [name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)
    }

    fn existing_tag(&self, name: &str, what: &str) -> Result<Tag> {
        let name = normalize(name)?;
        if let Some(tag) = self.alias_of(&name)? {
            return Err(Error::invalid(format!(
                "#{name} is an alias of #{tag}: {what} #{tag}"
            )));
        }
        self.tag(&name)?
            .ok_or_else(|| Error::not_found(self.unknown(&name)))
    }

    // Adds a tag, or brings a retired one back with this description.
    pub fn add_tag(&self, by: &Actor, name: &str, description: &str) -> Result<Tag> {
        only_people(
            by,
            "adds a tag: it proposes one with `ag tags propose`, and",
        )?;
        let name = normalize(name)?;
        let description = description.trim();
        check_description(description)?;
        if let Some(tag) = self.alias_of(&name)? {
            return Err(Error::conflict(format!(
                "#{name} is an alias of #{tag} already"
            )));
        }
        let at = now();
        match self.tag(&name)? {
            Some(tag) if tag.state == TagState::Retired => {
                self.conn
                    .execute(
                        "UPDATE tags SET state = 'approved', description = ?2, updated_at = ?3
                         WHERE name = ?1",
                        params![name, description, at],
                    )
                    .map_err(sql)?;
            }
            Some(tag) if tag.state == TagState::Pending => {
                return Err(Error::conflict(format!(
                    "#{name} waits on an agent's proposal: approve it in the approvals queue"
                )));
            }
            Some(_) => {
                return Err(Error::conflict(format!("#{name} is a tag already")));
            }
            None => {
                self.conn
                    .execute(
                        "INSERT INTO tags (name, description, state, created_by, created_at,
                         updated_at) VALUES (?1, ?2, 'approved', ?3, ?4, ?4)",
                        params![name, description, by.to_string(), at],
                    )
                    .map_err(sql)?;
            }
        }
        self.record(by, "tag.add", &target(&name), None)?;
        self.tag(&name)?
            .ok_or_else(|| Error::new(format!("#{name} was not saved")))
    }

    // Sets a tag's one-line description.
    pub fn describe_tag(&self, by: &Actor, name: &str, description: &str) -> Result<Tag> {
        only_people(by, "describes a tag:")?;
        let tag = self.existing_tag(name, "describe")?;
        let description = description.trim();
        check_description(description)?;
        if tag.description != description {
            self.conn
                .execute(
                    "UPDATE tags SET description = ?2, updated_at = ?3 WHERE name = ?1",
                    params![tag.name, description, now()],
                )
                .map_err(sql)?;
            self.record(by, "tag.describe", &target(&tag.name), None)?;
        }
        self.tag(&tag.name)?
            .ok_or_else(|| Error::new(format!("#{} was not saved", tag.name)))
    }

    // Points `alias` at a tag, so a write that names it saves the tag. The
    // tag may be named by another of its aliases.
    pub fn alias_tag(&self, by: &Actor, alias: &str, tag: &str) -> Result<Tag> {
        only_people(by, "adds an alias:")?;
        let alias = normalize(alias)?;
        let wanted = normalize(tag)?;
        let tag = self
            .resolve_tag(&wanted)?
            .ok_or_else(|| Error::not_found(self.unknown(&wanted)))?;
        if alias == tag {
            return Err(Error::invalid(format!("#{alias} is the tag itself")));
        }
        if self.tag(&alias)?.is_some() {
            return Err(Error::conflict(format!(
                "#{alias} is a tag of its own: to fold it into #{tag}, with its items, \
                 rename it with `ag tags rename {alias} {tag}`"
            )));
        }
        match self.alias_of(&alias)? {
            Some(current) if current == tag => {}
            Some(current) => {
                return Err(Error::conflict(format!(
                    "#{alias} is an alias of #{current} already"
                )));
            }
            None => {
                self.conn
                    .execute(
                        "INSERT INTO tag_aliases (alias, tag, created_by, created_at)
                         VALUES (?1, ?2, ?3, ?4)",
                        params![alias, tag, by.to_string(), now()],
                    )
                    .map_err(sql)?;
                self.record(by, "tag.alias", &target(&alias), None)?;
            }
        }
        self.tag(&tag)?
            .ok_or_else(|| Error::new(format!("#{tag} was not saved")))
    }

    // Takes an alias away. Items that were written with it carry its tag.
    pub fn remove_alias(&self, by: &Actor, alias: &str) -> Result<Tag> {
        only_people(by, "removes an alias:")?;
        let alias = normalize(alias)?;
        let tag = self
            .alias_of(&alias)?
            .ok_or_else(|| Error::not_found(format!("#{alias} is not an alias")))?;
        self.conn
            .execute("DELETE FROM tag_aliases WHERE alias = ?1", [&alias])
            .map_err(sql)?;
        self.record(by, "tag.unalias", &target(&alias), None)?;
        self.tag(&tag)?
            .ok_or_else(|| Error::new(format!("#{tag} is not there")))
    }

    // Renames a tag in the vocabulary and on every task, sheet and page;
    // the server moves docs, which keep tags in their own text. Renaming
    // onto a tag that exists merges the two. The old name stays as an
    // alias, so a write or a search that still names it finds the tag.
    pub fn rename_tag(&self, by: &Actor, from: &str, to: &str) -> Result<Renamed> {
        only_people(by, "renames a tag:")?;
        let from = self.existing_tag(from, "rename")?;
        let to = normalize(to)?;
        if to == from.name {
            return Err(Error::invalid(format!("#{to} is that tag's name already")));
        }
        let into = self.tag(&to)?;
        let merged = into.is_some();
        match self.alias_of(&to)? {
            Some(tag) if tag == from.name => {}
            Some(tag) => {
                return Err(Error::conflict(format!(
                    "#{to} is an alias of #{tag}: rename #{} to #{tag} to merge them",
                    from.name
                )));
            }
            None => {}
        }
        if let Some(into) = &into
            && into.state == TagState::Pending
        {
            return Err(Error::conflict(format!(
                "#{to} waits on an agent's proposal: decide it first"
            )));
        }
        let at = now();
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute("DELETE FROM tag_aliases WHERE alias = ?1", [&to])
            .map_err(sql)?;
        if !merged {
            tx.execute(
                "INSERT INTO tags (name, description, state, created_by, created_at, updated_at)
                 SELECT ?2, description, state, created_by, created_at, ?3 FROM tags
                 WHERE name = ?1",
                params![from.name, to, at],
            )
            .map_err(sql)?;
        }
        tx.execute(
            "INSERT OR IGNORE INTO item_tags (kind, project, item, tag, position)
             SELECT kind, project, item, ?2, position FROM item_tags WHERE tag = ?1",
            params![from.name, to],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE tag_aliases SET tag = ?2 WHERE tag = ?1",
            params![from.name, to],
        )
        .map_err(sql)?;
        tx.execute(
            "UPDATE tag_proposals SET tag = ?2 WHERE tag = ?1 AND state != 'pending'",
            params![from.name, to],
        )
        .map_err(sql)?;
        tx.execute("DELETE FROM tags WHERE name = ?1", [&from.name])
            .map_err(sql)?;
        tx.execute(
            "INSERT INTO tag_aliases (alias, tag, created_by, created_at) VALUES (?1, ?2, ?3, ?4)",
            params![from.name, to, by.to_string(), at],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        self.record(by, "tag.rename", &target(&from.name), None)?;
        Ok(Renamed {
            from: from.name,
            to,
            merged,
        })
    }

    // A retired tag stays on the items that carry it and takes no new uses.
    pub fn retire_tag(&self, by: &Actor, name: &str) -> Result<Tag> {
        only_people(by, "retires a tag:")?;
        let tag = self.existing_tag(name, "retire")?;
        match tag.state {
            TagState::Retired => {}
            TagState::Pending => {
                return Err(Error::conflict(format!(
                    "#{} waits on an agent's proposal: decline it instead",
                    tag.name
                )));
            }
            TagState::Approved => {
                self.conn
                    .execute(
                        "UPDATE tags SET state = 'retired', updated_at = ?2 WHERE name = ?1",
                        params![tag.name, now()],
                    )
                    .map_err(sql)?;
                self.record(by, "tag.retire", &target(&tag.name), None)?;
            }
        }
        self.tag(&tag.name)?
            .ok_or_else(|| Error::new(format!("#{} is not there", tag.name)))
    }

    // Checks the tags a write puts on an item, which had `before`, and
    // gives them as saved: each name normalized, an alias as its tag, no
    // tag twice. What the item had already passes, so a write that keeps a
    // retired tag, or a name that was never a tag, is taken; such a name
    // stays as the item spells it. An unknown tag or a retired one new to the
    // item, or a pending one the writer's session did not propose, is
    // refused, with what to do instead; every such tag is named at once.
    pub fn check_tags(
        &self,
        by: &Actor,
        wanted: &[String],
        before: &[String],
    ) -> Result<Vec<String>> {
        let mut had: Vec<String> = Vec::new();
        for name in before {
            if let Ok(name) = normalize(name) {
                had.push(self.resolve_tag(&name)?.unwrap_or(name));
            }
        }
        let mut tags: Vec<String> = Vec::new();
        let mut problems: Vec<String> = Vec::new();
        for raw in wanted {
            let name = match normalize(raw) {
                Ok(name) => name,
                Err(e) => {
                    if !before.contains(raw) {
                        problems.push(e.to_string());
                    } else if !tags.contains(raw) {
                        tags.push(raw.clone());
                    }
                    continue;
                }
            };
            let Some(tag) = self.resolve_tag(&name)? else {
                let spelled = |t: &&String| normalize(t).is_ok_and(|t| t == name);
                match before.iter().find(spelled) {
                    Some(kept) if !tags.contains(kept) => tags.push(kept.clone()),
                    Some(_) => {}
                    None => problems.push(self.unknown(&name)),
                }
                continue;
            };
            let state = self.tag(&tag)?.map(|t| t.state);
            let kept = had.contains(&tag);
            match state {
                Some(TagState::Retired) if !kept => problems.push(format!(
                    "#{tag} is retired: it stays on the items that carry it and takes no new uses"
                )),
                Some(TagState::Pending) if !kept && !self.on_proposal(by, &tag)? => {
                    problems.push(format!(
                        "#{tag} waits on a person's approval, and only the sessions on its \
                         proposal use it until then: an agent joins the proposal with \
                         `ag tags propose {tag} \"why\"`, and a person approves it with \
                         `ag tags approve {tag}`"
                    ))
                }
                _ => {}
            }
            if !tags.contains(&tag) {
                tags.push(tag);
            }
        }
        if !problems.is_empty() {
            return Err(Error::invalid(problems.join("; ")));
        }
        Ok(tags)
    }

    // Whether this actor's agent session proposed or joined the open
    // proposal of a tag.
    fn on_proposal(&self, by: &Actor, tag: &str) -> Result<bool> {
        let Some(session) = by.session_id() else {
            return Ok(false);
        };
        let found: Option<i64> = self
            .conn
            .query_row(
                "SELECT 1 FROM tag_proposal_sessions s
                 JOIN tag_proposals p ON p.id = s.proposal_id
                 WHERE p.tag = ?1 AND p.state = 'pending' AND s.session_id = ?2",
                params![tag, session],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        Ok(found.is_some())
    }

    // Why a name is refused: no such tag, with the closest one if a name
    // is close, and how a new tag comes to be.
    fn unknown(&self, name: &str) -> String {
        let known = self.known_names();
        let near = match closest(name, known.iter().map(String::as_str)) {
            Some(near) => format!("; #{near} is the closest one"),
            None => String::new(),
        };
        format!(
            "#{name} is not a tag{near}. A person adds a tag with \
             `ag tags add {name} \"what it is for\"`, and an agent proposes one with \
             `ag tags propose {name} \"why\"`; `ag tags` lists them all"
        )
    }

    // Every name a write may use: the tags in use or waiting, and aliases.
    pub(super) fn known_names(&self) -> Vec<String> {
        let mut known: Vec<String> = Vec::new();
        if let Ok(mut stmt) = self.conn.prepare(
            "SELECT name FROM tags WHERE state != 'retired' UNION SELECT alias FROM tag_aliases",
        ) && let Ok(rows) = stmt.query_map([], |row| row.get::<_, String>(0))
        {
            known.extend(rows.flatten());
        }
        known
    }

    // The tags of a task, sheet or page, in the order they were written.
    pub fn item_tags(&self, kind: &str, project: &str, item: &str) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT tag FROM item_tags WHERE kind = ?1 AND project = ?2 AND item = ?3
                 ORDER BY position, tag",
            )
            .map_err(sql)?;
        stmt.query_map(params![kind, project, item], |row| row.get(0))
            .map_err(sql)?
            .collect::<rusqlite::Result<_>>()
            .map_err(sql)
    }

    // Replaces an item's tags with these, which `check_tags` gave. Whether
    // anything changed.
    pub(super) fn put_item_tags(
        &self,
        kind: &str,
        project: &str,
        item: &str,
        tags: &[String],
    ) -> Result<bool> {
        if self.item_tags(kind, project, item)? == tags {
            return Ok(false);
        }
        let tx = self.conn.unchecked_transaction().map_err(sql)?;
        tx.execute(
            "DELETE FROM item_tags WHERE kind = ?1 AND project = ?2 AND item = ?3",
            params![kind, project, item],
        )
        .map_err(sql)?;
        for (position, tag) in tags.iter().enumerate() {
            tx.execute(
                "INSERT INTO item_tags (kind, project, item, tag, position)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![kind, project, item, tag, position as i64],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)?;
        Ok(true)
    }

    // The tags of every task, by task id.
    /// How many items of each kind carry each tag, by project.
    pub fn tag_item_counts(&self) -> Result<Vec<(String, String, String, usize)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT kind, project, tag, count(*) FROM item_tags GROUP BY kind, project, tag",
            )
            .map_err(sql)?;
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get::<_, i64>(3)? as usize,
            ))
        })
        .map_err(sql)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql)
    }

    /// Sets the tags of a sheet or a page, checked as every tag write is:
    /// the item keeps a tag it had even when that tag is retired now.
    pub fn set_item_tags(
        &self,
        by: &Actor,
        kind: &str,
        project: &str,
        item: &str,
        wanted: &[String],
    ) -> Result<Tagged> {
        if !matches!(kind, "sheet" | "page") {
            return Err(Error::invalid(format!(
                "a {kind} keeps no tags here: tag a sheet or a page"
            )));
        }
        let had = self.item_tags(kind, project, item)?;
        let tags = self.check_tags(by, wanted, &had)?;
        let changed = self.put_item_tags(kind, project, item, &tags)?;
        Ok(Tagged { tags, changed })
    }

    /// The tags of every sheet or every page of a project, by its name.
    pub fn project_item_tags(
        &self,
        kind: &str,
        project: &str,
    ) -> Result<std::collections::HashMap<String, Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT item, tag FROM item_tags WHERE kind = ?1 AND project = ?2
                 ORDER BY item, position, tag",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![kind, project], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql)?;
        let mut found: std::collections::HashMap<String, Vec<String>> = Default::default();
        for row in rows {
            let (item, tag) = row.map_err(sql)?;
            found.entry(item).or_default().push(tag);
        }
        Ok(found)
    }

    /// The sheets or pages, as (project, name), that carry every one of
    /// these tags.
    pub fn items_with_tags(&self, kind: &str, tags: &[String]) -> Result<Vec<(String, String)>> {
        if tags.is_empty() {
            return Ok(Vec::new());
        }
        let mut stmt = self
            .conn
            .prepare(
                "SELECT project, item, tag FROM item_tags WHERE kind = ?1
                 ORDER BY project, item",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([kind], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(sql)?;
        let mut carried: std::collections::BTreeMap<(String, String), Vec<String>> =
            Default::default();
        for row in rows {
            let (project, item, tag) = row.map_err(sql)?;
            carried.entry((project, item)).or_default().push(tag);
        }
        Ok(carried
            .into_iter()
            .filter(|(_, has)| tags.iter().all(|t| has.contains(t)))
            .map(|(key, _)| key)
            .collect())
    }

    pub(super) fn all_task_tags(&self) -> Result<std::collections::HashMap<i64, Vec<String>>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT item, tag FROM item_tags WHERE kind = 'task' ORDER BY item, position, tag",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(sql)?;
        let mut found: std::collections::HashMap<i64, Vec<String>> = Default::default();
        for row in rows {
            let (item, tag) = row.map_err(sql)?;
            if let Ok(id) = item.parse() {
                found.entry(id).or_default().push(tag);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::Db;

    fn db() -> (tempfile::TempDir, Db, Actor) {
        let tmp = tempfile::tempdir().unwrap();
        let db = Db::open(&tmp.path().join("server.sqlite")).unwrap();
        let ana = db.add_person("Ana").unwrap();
        let actor = Actor::person(ana.id, "Ana");
        (tmp, db, actor)
    }

    fn names(tags: &[&str]) -> Vec<String> {
        tags.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn a_person_adds_describes_and_lists_tags() {
        let (_tmp, db, ana) = db();
        let tag = db.add_tag(&ana, "#MacOS", "Apple macOS machines").unwrap();
        assert_eq!(tag.name, "macos");
        assert_eq!(tag.state, TagState::Approved);
        assert!(db.add_tag(&ana, "macos", "again").is_err());
        assert!(db.add_tag(&ana, "rust", "").is_err());
        db.describe_tag(&ana, "macos", "macOS setup").unwrap();
        db.alias_tag(&ana, "mac", "macos").unwrap();
        let tags = db.tags().unwrap();
        assert_eq!(tags.len(), 1);
        assert_eq!(tags[0].description, "macOS setup");
        assert_eq!(tags[0].aliases, ["mac"]);
    }

    #[test]
    fn writes_save_aliases_as_their_tag_and_refuse_unknown_ones() {
        let (_tmp, db, ana) = db();
        db.add_tag(&ana, "macos", "Apple macOS").unwrap();
        db.add_tag(&ana, "rust", "The Rust language").unwrap();
        db.alias_tag(&ana, "mac", "macos").unwrap();
        let saved = db
            .check_tags(&ana, &names(&["Mac", "rust", "#macos"]), &[])
            .unwrap();
        assert_eq!(saved, ["macos", "rust"]);
        let e = db
            .check_tags(&ana, &names(&["macso", "pyton"]), &[])
            .unwrap_err()
            .to_string();
        assert!(
            e.contains("#macso is not a tag; #macos is the closest one"),
            "{e}"
        );
        assert!(e.contains("#pyton is not a tag."), "{e}");
        assert!(e.contains("ag tags propose"), "{e}");
    }

    #[test]
    fn a_retired_tag_stays_where_it_was_and_takes_no_new_uses() {
        let (_tmp, db, ana) = db();
        db.add_tag(&ana, "old", "Old things").unwrap();
        db.retire_tag(&ana, "old").unwrap();
        let e = db.check_tags(&ana, &names(&["old"]), &[]).unwrap_err();
        assert!(e.to_string().contains("retired"), "{e}");
        let kept = db
            .check_tags(&ana, &names(&["old"]), &names(&["old"]))
            .unwrap();
        assert_eq!(kept, ["old"]);
        // Adding it again brings it back.
        let back = db.add_tag(&ana, "old", "Old things again").unwrap();
        assert_eq!(back.state, TagState::Approved);
    }

    #[test]
    fn a_name_that_is_no_tag_stays_where_it_was_and_takes_no_new_uses() {
        let (_tmp, db, ana) = db();
        db.add_tag(&ana, "rust", "The Rust language").unwrap();
        let before = names(&["Old_Notes", "n+1", "rust"]);
        assert_eq!(db.check_tags(&ana, &before, &before).unwrap(), before);
        assert_eq!(
            db.check_tags(&ana, &names(&["n+1"]), &before).unwrap(),
            ["n+1"]
        );
        // Another spelling of a name saves the item's own, once.
        assert_eq!(
            db.check_tags(
                &ana,
                &names(&["old\nnotes", "OLD notes", "n+1", "n+1"]),
                &before
            )
            .unwrap(),
            ["Old_Notes", "n+1"]
        );
        let e = db
            .check_tags(&ana, &names(&["Old_Notes", "n+1", "n+2", "fresh"]), &before)
            .unwrap_err()
            .to_string();
        assert!(e.contains("#fresh is not a tag"), "{e}");
        assert!(e.contains("`n+2` is not a tag name"), "{e}");
        assert!(!e.contains("n+1"), "{e}");
        assert!(!e.contains("old-notes"), "{e}");
        // Once a person adds the name, the item carries the tag.
        db.add_tag(&ana, "old-notes", "Notes from before").unwrap();
        assert_eq!(
            db.check_tags(&ana, &before, &before).unwrap(),
            ["old-notes", "n+1", "rust"]
        );
    }

    #[test]
    fn an_alias_is_never_a_tag_and_a_tag_never_an_alias() {
        let (_tmp, db, ana) = db();
        db.add_tag(&ana, "macos", "Apple macOS").unwrap();
        db.add_tag(&ana, "mac", "Macs").unwrap();
        let e = db.alias_tag(&ana, "mac", "macos").unwrap_err().to_string();
        assert!(e.contains("rename it"), "{e}");
        db.alias_tag(&ana, "osx", "macos").unwrap();
        assert!(db.add_tag(&ana, "osx", "Old name").is_err());
        assert!(db.alias_tag(&ana, "osx", "mac").is_err());
        db.remove_alias(&ana, "osx").unwrap();
        assert_eq!(db.resolve_tag("osx").unwrap(), None);
    }

    #[test]
    fn a_rename_moves_items_and_keeps_the_old_name_as_an_alias() {
        let (_tmp, db, ana) = db();
        db.add_tag(&ana, "macos", "Apple macOS").unwrap();
        db.alias_tag(&ana, "mac", "macos").unwrap();
        db.put_item_tags("task", "demo", "1", &names(&["macos"]))
            .unwrap();
        let renamed = db.rename_tag(&ana, "macos", "mac-os").unwrap();
        assert!(!renamed.merged);
        assert_eq!(db.item_tags("task", "demo", "1").unwrap(), ["mac-os"]);
        assert_eq!(db.resolve_tag("macos").unwrap().as_deref(), Some("mac-os"));
        assert_eq!(db.resolve_tag("mac").unwrap().as_deref(), Some("mac-os"));
        let tag = db.tag("mac-os").unwrap().unwrap();
        assert_eq!(tag.description, "Apple macOS");
        assert_eq!(tag.aliases, ["mac", "macos"]);
        assert!(db.tag("macos").unwrap().is_none());
    }

    #[test]
    fn a_rename_onto_a_tag_merges_them() {
        let (_tmp, db, ana) = db();
        db.add_tag(&ana, "macos", "Apple macOS").unwrap();
        db.add_tag(&ana, "osx", "Old macOS").unwrap();
        db.put_item_tags("task", "demo", "1", &names(&["osx"]))
            .unwrap();
        db.put_item_tags("task", "demo", "2", &names(&["osx", "macos"]))
            .unwrap();
        let renamed = db.rename_tag(&ana, "osx", "macos").unwrap();
        assert!(renamed.merged);
        assert_eq!(db.item_tags("task", "demo", "1").unwrap(), ["macos"]);
        assert_eq!(db.item_tags("task", "demo", "2").unwrap(), ["macos"]);
        assert_eq!(db.tags().unwrap().len(), 1);
        assert_eq!(db.resolve_tag("osx").unwrap().as_deref(), Some("macos"));
    }

    #[test]
    fn agents_never_shape_the_vocabulary() {
        let (_tmp, db, ana) = db();
        let agent = Actor {
            agent: Some(crate::server::actor::AgentSeat {
                name: "codex".into(),
                machine: "dev".into(),
                session: "s1".into(),
                harness_session: None,
            }),
            ..ana.clone()
        };
        let e = db.add_tag(&agent, "macos", "Apple").unwrap_err();
        assert!(e.to_string().contains("an agent never adds a tag"), "{e}");
        db.add_tag(&ana, "macos", "Apple").unwrap();
        assert!(db.retire_tag(&agent, "macos").is_err());
        assert!(db.rename_tag(&agent, "macos", "mac").is_err());
        assert!(db.alias_tag(&agent, "mac", "macos").is_err());
        // An agent puts an approved tag on an item.
        assert_eq!(
            db.check_tags(&agent, &names(&["macos"]), &[]).unwrap(),
            ["macos"]
        );
    }
}
