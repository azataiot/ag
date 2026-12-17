// The tasks of a project: work that a person or an agent session claims,
// hands to someone else and finishes. A task is open until someone claims
// it, and a hand-off opens it again for the one it names, so the board
// always shows who works on what, and the steps say how it got there.

use super::{Db, Level, Tagged, now, sql};
use crate::server::Actor;
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

const MAX_TITLE: usize = 200;
const MAX_BODY: usize = 20_000;
const MAX_NOTE: usize = 4_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TaskState {
    Open,
    Claimed,
    Done,
}

impl TaskState {
    pub fn as_str(self) -> &'static str {
        match self {
            TaskState::Open => "open",
            TaskState::Claimed => "claimed",
            TaskState::Done => "done",
        }
    }

    fn parse(text: &str) -> TaskState {
        match text {
            "claimed" => TaskState::Claimed,
            "done" => TaskState::Done,
            _ => TaskState::Open,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Task {
    pub id: i64,
    pub project: String,
    pub title: String,
    #[serde(default)]
    pub body: String,
    pub state: TaskState,
    // Who added it, as the history names actors.
    pub created_by: String,
    pub created_at: i64,
    pub updated_at: i64,
    // Who works on it now: the actor, the person behind it, and the agent
    // session when an agent claimed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_person: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder_session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claimed_at: Option<i64>,
    // The person a hand-off named. Only they, or their agents, may claim
    // it; a task with no one named is anyone's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handed_to: Option<String>,
    // The note of the last hand-off, release or finish.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done_at: Option<i64>,
    // Its tags, such as `macos`, in the order they were written.
    #[serde(default)]
    pub tags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskStep {
    pub at: i64,
    pub actor: String,
    pub action: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

// Which tasks a list holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TaskFilter {
    // Open and claimed: the work still to do.
    #[default]
    Active,
    Only(TaskState),
    All,
}

impl TaskFilter {
    pub fn parse(text: &str) -> Result<TaskFilter> {
        match text {
            "" | "active" => Ok(TaskFilter::Active),
            "open" => Ok(TaskFilter::Only(TaskState::Open)),
            "claimed" => Ok(TaskFilter::Only(TaskState::Claimed)),
            "done" => Ok(TaskFilter::Only(TaskState::Done)),
            "all" => Ok(TaskFilter::All),
            other => Err(Error::invalid(format!(
                "{other:?} is not a task state: use active, open, claimed, done or all"
            ))),
        }
    }

    fn admits(self, state: TaskState) -> bool {
        match self {
            TaskFilter::Active => state != TaskState::Done,
            TaskFilter::Only(want) => state == want,
            TaskFilter::All => true,
        }
    }
}

fn text(value: &str, what: &str, max: usize, may_be_empty: bool) -> Result<()> {
    if (!may_be_empty && value.trim().is_empty()) || value.len() > max {
        return Err(Error::invalid(format!(
            "a task's {what} takes {}at most {max} bytes",
            if may_be_empty { "" } else { "some text and " }
        )));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err(Error::invalid(format!(
            "a task's {what} may not hold control characters"
        )));
    }
    Ok(())
}

// A step's note when a lead acted for its crew, so the history says so.
fn as_lead(room: Option<&str>, note: Option<&str>) -> Option<String> {
    match (room, note) {
        (Some(room), Some(note)) => Some(format!("as lead of {room}: {note}")),
        (Some(room), None) => Some(format!("as lead of {room}")),
        (None, note) => note.map(str::to_string),
    }
}

fn check_note(note: Option<&str>) -> Result<()> {
    match note {
        Some(note) => text(note, "note", MAX_NOTE, true),
        None => Ok(()),
    }
}

const TASK_SELECT: &str = "SELECT t.id, t.project, t.title, t.body, t.state, t.created_by,
    t.created_at, t.updated_at, t.holder, hp.name, t.holder_session, t.claimed_at,
    fp.name, t.note, t.done_at
    FROM tasks t
    LEFT JOIN people hp ON hp.id = t.holder_person_id
    LEFT JOIN people fp ON fp.id = t.for_person_id";

fn task_row(row: &Row) -> rusqlite::Result<Task> {
    Ok(Task {
        id: row.get(0)?,
        project: row.get(1)?,
        title: row.get(2)?,
        body: row.get(3)?,
        state: TaskState::parse(&row.get::<_, String>(4)?),
        created_by: row.get(5)?,
        created_at: row.get(6)?,
        updated_at: row.get(7)?,
        holder: row.get(8)?,
        holder_person: row.get(9)?,
        holder_session: row.get(10)?,
        claimed_at: row.get(11)?,
        handed_to: row.get(12)?,
        note: row.get(13)?,
        done_at: row.get(14)?,
        tags: Vec::new(),
    })
}

// The ids of the person and session that hold a task, to compare with an
// actor's.
struct Holding {
    person: Option<i64>,
    session: Option<String>,
    for_person: Option<i64>,
}

impl Holding {
    // An agent holds only what its own session claimed; a person holds what
    // they claimed and what their agents claimed, so they can take it back.
    fn held_by(&self, by: &Actor) -> bool {
        self.person == Some(by.person_id)
            && match by.session_id() {
                Some(session) => self.session.as_deref() == Some(session),
                None => true,
            }
    }

    fn open_to(&self, by: &Actor) -> bool {
        self.for_person.is_none_or(|p| p == by.person_id)
    }
}

impl Db {
    pub fn add_task(&self, by: &Actor, project: &str, title: &str, body: &str) -> Result<Task> {
        crate::docs::check_part(project)?;
        text(title, "title", MAX_TITLE, false)?;
        if title.contains('\n') {
            return Err(Error::invalid("a task's title is one line"));
        }
        text(body, "body", MAX_BODY, true)?;
        let at = now();
        self.conn
            .execute(
                "INSERT INTO tasks (project, title, body, state, created_by, creator_id,
                 created_at, updated_at) VALUES (?1, ?2, ?3, 'open', ?4, ?5, ?6, ?6)",
                params![
                    project,
                    title.trim(),
                    body,
                    by.to_string(),
                    by.person_id,
                    at
                ],
            )
            .map_err(sql)?;
        let id = self.conn.last_insert_rowid();
        self.task_step(by, id, "add", None)?;
        self.task(id)
    }

    pub fn task(&self, id: i64) -> Result<Task> {
        let mut task = self
            .conn
            .query_row(&format!("{TASK_SELECT} WHERE t.id = ?1"), [id], task_row)
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no task {id}")))?;
        task.tags = self.item_tags("task", &task.project, &id.to_string())?;
        Ok(task)
    }

    // Fills in the tags of tasks read from a list.
    fn with_tags(&self, mut tasks: Vec<Task>) -> Result<Vec<Task>> {
        if tasks.is_empty() {
            return Ok(tasks);
        }
        let mut tags = self.all_task_tags()?;
        for task in &mut tasks {
            task.tags = tags.remove(&task.id).unwrap_or_default();
        }
        Ok(tasks)
    }

    // Sets a task's tags, checked as every tag write is: the task keeps a
    // tag it had even when that tag is retired now. The task's steps say
    // what changed.
    pub fn set_task_tags(&self, by: &Actor, id: i64, wanted: &[String]) -> Result<Tagged> {
        let task = self.task(id)?;
        let tags = self.check_tags(by, wanted, &task.tags)?;
        let item = id.to_string();
        let changed = self.put_item_tags("task", &task.project, &item, &tags)?;
        if changed {
            let shown = |list: &[String]| {
                list.iter()
                    .map(|t| format!("#{t}"))
                    .collect::<Vec<_>>()
                    .join(" ")
            };
            let note = if tags.is_empty() {
                "no tags".to_string()
            } else {
                shown(&tags)
            };
            self.conn
                .execute(
                    "UPDATE tasks SET updated_at = ?2 WHERE id = ?1",
                    params![id, now()],
                )
                .map_err(sql)?;
            self.task_step(by, id, "tag", Some(&note))?;
        }
        Ok(Tagged { tags, changed })
    }

    // The tasks of some projects, or of all when `projects` is None, the
    // newest change first.
    pub fn tasks(&self, projects: Option<&[String]>, filter: TaskFilter) -> Result<Vec<Task>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{TASK_SELECT} ORDER BY t.updated_at DESC, t.id DESC"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], task_row).map_err(sql)?;
        let mut found = Vec::new();
        for task in rows {
            let task = task.map_err(sql)?;
            let wanted = projects.is_none_or(|p| p.contains(&task.project));
            if wanted && filter.admits(task.state) {
                found.push(task);
            }
        }
        self.with_tags(found)
    }

    // At most `limit` tasks whose title or text holds every word of
    // `text`, from the projects the actor reads: work still to do first,
    // then the newest change.
    /// The tasks the actor may read that hold every word, newest first and
    /// done ones last. Each `#tag` in the text, or an alias of one, keeps
    /// only the tasks that carry it.
    pub fn search_tasks(&self, by: &Actor, text: &str, limit: usize) -> Result<Vec<Task>> {
        let (words, tags) = crate::search::query_tags(text);
        let tags = self.search_tags(&tags)?;
        let mut params = super::like_words(&words);
        if (params.is_empty() && tags.is_empty()) || limit == 0 {
            return Ok(Vec::new());
        }
        let reach = self.reach(by)?;
        let mut clauses = Vec::new();
        if !params.is_empty() {
            clauses.push(super::like_clause(params.len(), &["t.title", "t.body"]));
        }
        for tag in tags {
            params.push(tag);
            clauses.push(format!(
                "EXISTS (SELECT 1 FROM item_tags i WHERE i.kind = 'task' \
                 AND i.project = t.project AND i.item = CAST(t.id AS TEXT) AND i.tag = ?{})",
                params.len()
            ));
        }
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{TASK_SELECT} WHERE {}
                 ORDER BY t.state = 'done', t.updated_at DESC, t.id DESC",
                clauses.join(" AND ")
            ))
            .map_err(sql)?;
        let mut rows = stmt
            .query(rusqlite::params_from_iter(params.iter()))
            .map_err(sql)?;
        let mut found = Vec::new();
        while let Some(row) = rows.next().map_err(sql)? {
            let task = task_row(row).map_err(sql)?;
            if reach.reads(&task.project) {
                found.push(task);
                if found.len() == limit {
                    break;
                }
            }
        }
        self.with_tags(found)
    }

    pub fn task_steps(&self, id: i64) -> Result<Vec<TaskStep>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT at, actor, action, note FROM task_steps WHERE task_id = ?1 ORDER BY id",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([id], |row| {
                Ok(TaskStep {
                    at: row.get(0)?,
                    actor: row.get(1)?,
                    action: row.get(2)?,
                    note: row.get(3)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    fn holding(&self, id: i64) -> Result<(Task, Holding)> {
        let task = self.task(id)?;
        let holding = self
            .conn
            .query_row(
                "SELECT holder_person_id, holder_session, for_person_id FROM tasks WHERE id = ?1",
                [id],
                |row| {
                    Ok(Holding {
                        person: row.get(0)?,
                        session: row.get(1)?,
                        for_person: row.get(2)?,
                    })
                },
            )
            .map_err(sql)?;
        Ok((task, holding))
    }

    fn task_step(&self, by: &Actor, id: i64, action: &str, note: Option<&str>) -> Result<()> {
        self.conn
            .execute(
                "INSERT INTO task_steps (task_id, at, actor, action, note) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![id, now(), by.to_string(), action, note],
            )
            .map_err(sql)?;
        let task = self.task(id)?;
        self.record(
            by,
            &format!("task.{action}"),
            &format!("{}#{id}", task.project),
            None,
        )
    }

    // The room an agent leads when it manages a task for its crew: a room
    // the task was handed out in, or one where the agent session that holds
    // it sits. A lead claims, takes over, releases, hands off and finishes
    // its crew's tasks, even when the crew's sessions have stopped. Never a
    // task a person claimed themselves: that stays theirs. The lead's person
    // must write in the project, as for any change.
    fn crew_lead(&self, by: &Actor, task: &Task) -> Result<Option<String>> {
        if by.agent.is_none()
            || (task.state == TaskState::Claimed && task.holder_session.is_none())
            || self.check_access(by, &task.project, Level::Write).is_err()
        {
            return Ok(None);
        }
        for room in self.task_rooms(task)? {
            if self.steers(by, &room).unwrap_or(false) {
                return Ok(Some(room.name));
            }
        }
        Ok(None)
    }

    // Who may act on a task, for a refusal: whoever holds it or was handed
    // it, the person behind an agent that holds it, and the leads of its
    // crew's rooms.
    fn who_may(&self, task: &Task) -> Result<String> {
        let mut who = Vec::new();
        match (&task.holder, &task.handed_to) {
            (Some(holder), _) if task.state == TaskState::Claimed => {
                who.push(holder.clone());
                if task.holder_session.is_some()
                    && let Some(person) = &task.holder_person
                {
                    who.push(person.clone());
                }
            }
            (_, Some(person)) => who.push(format!("{person} or their agents")),
            _ => {}
        }
        if task.state != TaskState::Claimed || task.holder_session.is_some() {
            for room in self.task_rooms(task)? {
                for lead in room.leads() {
                    who.push(format!("{lead} (lead of {})", room.name));
                }
            }
        }
        who.dedup();
        Ok(match who.as_slice() {
            [] => "someone else".to_string(),
            [one] => one.clone(),
            [rest @ .., last] => format!("{} or {last}", rest.join(", ")),
        })
    }

    // An actor takes an open task. Claiming one's own claim again is fine.
    // A lead takes its crew's task even while another session holds it.
    pub fn claim_task(&self, by: &Actor, id: i64) -> Result<Task> {
        let (task, holding) = self.holding(id)?;
        let mut lead = None;
        match task.state {
            TaskState::Done => {
                return Err(Error::conflict(format!(
                    "task {id} is done: reopen it first"
                )));
            }
            TaskState::Claimed
                if holding.held_by(by) && by.session_id() == holding.session.as_deref() =>
            {
                return Ok(task);
            }
            TaskState::Claimed => {
                lead = self.crew_lead(by, &task)?;
                if lead.is_none() {
                    return Err(Error::conflict(format!(
                        "task {id} is claimed by {}: only {} may take it over",
                        task.holder.clone().unwrap_or_default(),
                        self.who_may(&task)?
                    )));
                }
            }
            TaskState::Open if !holding.open_to(by) => {
                lead = self.crew_lead(by, &task)?;
                if lead.is_none() {
                    return Err(Error::conflict(format!(
                        "task {id} was handed to {}: only {} may claim it",
                        task.handed_to.clone().unwrap_or_default(),
                        self.who_may(&task)?
                    )));
                }
            }
            TaskState::Open => {}
        }
        let step_note = lead.as_deref().map(|room| match &task.holder {
            Some(holder) if task.state == TaskState::Claimed => {
                format!("from {holder}, as lead of {room}")
            }
            _ => format!("as lead of {room}"),
        });
        let at = now();
        self.conn
            .execute(
                "UPDATE tasks SET state = 'claimed', holder = ?2, holder_person_id = ?3,
                 holder_session = ?4, claimed_at = ?5, updated_at = ?5, for_person_id = NULL
                 WHERE id = ?1",
                params![id, by.to_string(), by.person_id, by.session_id(), at],
            )
            .map_err(sql)?;
        self.task_step(by, id, "claim", step_note.as_deref())?;
        self.task(id)
    }

    // The holder lets a task go, back to anyone.
    pub fn release_task(&self, by: &Actor, id: i64, note: Option<&str>) -> Result<Task> {
        self.hand_task(by, id, None, note, "release")
    }

    // The holder, or anyone while the task is open, hands it to a person,
    // or to anyone with no person named. The task is open again, for them.
    pub fn hand_off_task(
        &self,
        by: &Actor,
        id: i64,
        to: Option<&str>,
        note: Option<&str>,
    ) -> Result<Task> {
        self.hand_task(by, id, to, note, "hand")
    }

    fn hand_task(
        &self,
        by: &Actor,
        id: i64,
        to: Option<&str>,
        note: Option<&str>,
        action: &str,
    ) -> Result<Task> {
        check_note(note)?;
        let (task, holding) = self.holding(id)?;
        let mut lead = None;
        match task.state {
            TaskState::Done => {
                return Err(Error::conflict(format!(
                    "task {id} is done: reopen it first"
                )));
            }
            TaskState::Claimed if !holding.held_by(by) => {
                lead = self.crew_lead(by, &task)?;
                if lead.is_none() {
                    return Err(Error::conflict(format!(
                        "task {id} is claimed by {}: only {} may let it go",
                        task.holder.clone().unwrap_or_default(),
                        self.who_may(&task)?
                    )));
                }
            }
            TaskState::Open if action == "release" => {
                return Err(Error::conflict(format!("task {id} is not claimed")));
            }
            _ => {}
        }
        let for_person = match to {
            Some(name) => {
                let person = self.person(name)?;
                let target = Actor::person(person.id, &person.name);
                self.check_access(&target, &task.project, Level::Write)?;
                Some(person.id)
            }
            None => None,
        };
        self.conn
            .execute(
                "UPDATE tasks SET state = 'open', holder = NULL, holder_person_id = NULL,
                 holder_session = NULL, claimed_at = NULL, for_person_id = ?2, note = ?3,
                 updated_at = ?4 WHERE id = ?1",
                params![id, for_person, note, now()],
            )
            .map_err(sql)?;
        let step_note = match (to, note) {
            (Some(name), Some(note)) => Some(format!("to {name}: {note}")),
            (Some(name), None) => Some(format!("to {name}")),
            (None, note) => note.map(str::to_string),
        };
        let step_note = as_lead(lead.as_deref(), step_note.as_deref());
        self.task_step(by, id, action, step_note.as_deref())?;
        self.task(id)
    }

    // The holder finishes a task. An open task that the actor could claim
    // is claimed and finished at once. A lead finishes its crew's task,
    // which keeps its holder, and the step says the lead did it.
    pub fn finish_task(&self, by: &Actor, id: i64, note: Option<&str>) -> Result<Task> {
        let (task, rooms) = self.finish_unsettled(by, id, note)?;
        // A closing room archives itself once its last task is done.
        for room in rooms {
            self.settle_room(by, room.id)?;
        }
        Ok(task)
    }

    // The same, leaving the task's closing rooms open, for a finish by mail
    // that still answers in its room before the room settles.
    pub(in crate::server::db) fn finish_unsettled(
        &self,
        by: &Actor,
        id: i64,
        note: Option<&str>,
    ) -> Result<(Task, Vec<super::Room>)> {
        check_note(note)?;
        let (task, holding) = self.holding(id)?;
        let may = match task.state {
            TaskState::Done => {
                return Err(Error::conflict(format!("task {id} is already done")));
            }
            TaskState::Claimed => holding.held_by(by),
            TaskState::Open => holding.open_to(by),
        };
        let lead = if may {
            None
        } else {
            self.crew_lead(by, &task)?
        };
        if !may && lead.is_none() {
            return Err(Error::conflict(format!(
                "task {id} is not yours to finish: only {} may finish it",
                self.who_may(&task)?
            )));
        }
        let rooms = self.task_rooms(&task)?;
        let at = now();
        self.conn
            .execute(
                "UPDATE tasks SET state = 'done', holder = COALESCE(holder, ?2),
                 holder_person_id = COALESCE(holder_person_id, ?3),
                 holder_session = CASE WHEN holder IS NULL THEN ?4 ELSE holder_session END,
                 claimed_at = COALESCE(claimed_at, ?5), for_person_id = NULL, note = ?6,
                 done_at = ?5, updated_at = ?5 WHERE id = ?1",
                params![id, by.to_string(), by.person_id, by.session_id(), at, note],
            )
            .map_err(sql)?;
        self.task_step(by, id, "done", as_lead(lead.as_deref(), note).as_deref())?;
        Ok((self.task(id)?, rooms))
    }

    // Anyone who may write in the project opens a finished task again.
    pub fn reopen_task(&self, by: &Actor, id: i64, note: Option<&str>) -> Result<Task> {
        check_note(note)?;
        let task = self.task(id)?;
        if task.state != TaskState::Done {
            return Err(Error::conflict(format!("task {id} is not done")));
        }
        self.conn
            .execute(
                "UPDATE tasks SET state = 'open', holder = NULL, holder_person_id = NULL,
                 holder_session = NULL, claimed_at = NULL, done_at = NULL, note = ?2,
                 updated_at = ?3 WHERE id = ?1",
                params![id, note, now()],
            )
            .map_err(sql)?;
        self.task_step(by, id, "reopen", note)?;
        self.task(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::db::NewSession;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn agent(db: &Db, by: &Actor) -> Actor {
        let new = NewSession {
            agent: "claude".into(),
            machine: "dev".into(),
            ..Default::default()
        };
        let (_, token) = db.start_session(by, &new).unwrap();
        db.authenticate(&token).unwrap().unwrap()
    }

    #[test]
    fn a_task_is_claimed_handed_off_and_finished() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        let claude = agent(&db, &ana);

        let task = db
            .add_task(&ana, "demo", "Fix the login", "It loops.")
            .unwrap();
        assert_eq!(task.state, TaskState::Open);
        assert_eq!(task.created_by, "Ana");

        let claimed = db.claim_task(&claude, task.id).unwrap();
        assert_eq!(claimed.state, TaskState::Claimed);
        assert_eq!(
            claimed.holder.as_deref(),
            Some("claude, started by Ana, on dev")
        );
        assert_eq!(claimed.holder_person.as_deref(), Some("Ana"));
        assert!(db.claim_task(&claude, task.id).is_ok());
        let taken = db.claim_task(&sam, task.id).unwrap_err();
        assert!(taken.to_string().contains("claimed by claude"), "{taken}");
        assert!(db.release_task(&sam, task.id, None).is_err());

        // The agent hands it to Sam; only Sam may take it now.
        let handed = db
            .hand_off_task(&claude, task.id, Some("Sam"), Some("needs a review"))
            .unwrap();
        assert_eq!(handed.state, TaskState::Open);
        assert_eq!(handed.handed_to.as_deref(), Some("Sam"));
        assert_eq!(handed.note.as_deref(), Some("needs a review"));
        assert!(db.claim_task(&ana, task.id).is_err());
        assert!(db.claim_task(&sam, task.id).is_ok());

        let done = db.finish_task(&sam, task.id, Some("reviewed")).unwrap();
        assert_eq!(done.state, TaskState::Done);
        assert_eq!(done.holder.as_deref(), Some("Sam"));
        assert!(db.finish_task(&sam, task.id, None).is_err());
        assert!(db.tasks(None, TaskFilter::Active).unwrap().is_empty());
        assert_eq!(db.tasks(None, TaskFilter::All).unwrap().len(), 1);

        let reopened = db
            .reopen_task(&ana, task.id, Some("it loops again"))
            .unwrap();
        assert_eq!(reopened.state, TaskState::Open);
        assert!(reopened.holder.is_none());

        let steps: Vec<String> = db
            .task_steps(task.id)
            .unwrap()
            .into_iter()
            .map(|s| s.action)
            .collect();
        assert_eq!(steps, ["add", "claim", "hand", "claim", "done", "reopen"]);
    }

    #[test]
    fn a_person_takes_back_what_their_agent_claimed() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let claude = agent(&db, &ana);
        let other = agent(&db, &ana);
        let task = db.add_task(&ana, "demo", "Write the docs", "").unwrap();
        db.claim_task(&claude, task.id).unwrap();
        // Another session of the same person is someone else.
        assert!(db.claim_task(&other, task.id).is_err());
        assert!(db.release_task(&other, task.id, None).is_err());
        let released = db.release_task(&ana, task.id, Some("taking it")).unwrap();
        assert_eq!(released.state, TaskState::Open);
        assert!(db.release_task(&ana, task.id, None).is_err());
    }

    #[test]
    fn a_hand_off_names_someone_who_may_write_there() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        person(&db, "Sam");
        db.grant("Ana", "demo", Level::Write).unwrap();
        let task = db.add_task(&ana, "demo", "Ship it", "").unwrap();
        let refused = db
            .hand_off_task(&ana, task.id, Some("Sam"), None)
            .unwrap_err();
        assert!(refused.to_string().contains("may not write"), "{refused}");
        assert!(db.hand_off_task(&ana, task.id, Some("Lee"), None).is_err());
        assert!(db.add_task(&ana, "demo", "", "").is_err());
        assert!(db.add_task(&ana, "demo", "two\nlines", "").is_err());
        assert!(db.add_task(&ana, "../x", "x", "").is_err());
    }
}
