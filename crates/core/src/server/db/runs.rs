// Runs: work that an actor asks an agent to do on one of the person's
// machines. A runner on that machine claims the run, starts the harness in a
// worktree of its own with a fresh agent session, sends the output back and
// says how it ended. The run's session is started by the person who owns the
// runner, so everything the agent writes names the harness, the machine and
// that person.

use super::{Db, Level, NewSession, Task, TaskState, now, sql};
use crate::server::Actor;
use crate::server::actor::{self, AgentSeat};
use crate::{Error, Result};
use rusqlite::{OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

const MAX_PROMPT: usize = 20_000;
const MAX_NOTE: usize = 4_000;
// A list of runs has the newest ones, at most this many.
pub const MOST_RUNS: usize = 50;
// A runner that was not heard for longer than this is not online.
const ONLINE: i64 = 120;
// Output comes each second, so it marks its runner as seen only this often.
const SEEN_EVERY: i64 = 30;
// The server keeps the last part of a run's output, and counts the rest.
pub const MAX_OUTPUT: usize = 256 * 1024;
// One push of output from a runner.
pub const MAX_CHUNK: usize = 64 * 1024;
const MAX_SLOTS: i64 = 16;
// The setting that names the shared browser pool.
pub const BROWSER: &str = "browser";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunState {
    Queued,
    Running,
    Done,
    Failed,
    Stopped,
}

impl RunState {
    pub fn as_str(self) -> &'static str {
        match self {
            RunState::Queued => "queued",
            RunState::Running => "running",
            RunState::Done => "done",
            RunState::Failed => "failed",
            RunState::Stopped => "stopped",
        }
    }

    fn parse(text: &str) -> RunState {
        match text {
            "running" => RunState::Running,
            "done" => RunState::Done,
            "failed" => RunState::Failed,
            "stopped" => RunState::Stopped,
            _ => RunState::Queued,
        }
    }

    pub fn ended(self) -> bool {
        matches!(self, RunState::Done | RunState::Failed | RunState::Stopped)
    }
}

// Which runs a list holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum RunFilter {
    // Queued and running: the runs that still go on.
    #[default]
    Active,
    Only(RunState),
    // The runs that are over.
    Ended,
    All,
}

impl RunFilter {
    pub fn parse(text: &str) -> Result<RunFilter> {
        match text {
            "" | "active" => Ok(RunFilter::Active),
            "all" => Ok(RunFilter::All),
            "queued" => Ok(RunFilter::Only(RunState::Queued)),
            "running" => Ok(RunFilter::Only(RunState::Running)),
            "done" => Ok(RunFilter::Only(RunState::Done)),
            "failed" => Ok(RunFilter::Only(RunState::Failed)),
            "stopped" => Ok(RunFilter::Only(RunState::Stopped)),
            other => Err(Error::invalid(format!(
                "{other:?} is not a run state: use active, queued, running, done, failed, stopped or all"
            ))),
        }
    }

    // Few runs still go on, so the index on the state finds them. The ended
    // ones are read from the newest, and a list of them stops early.
    fn narrowed(self) -> &'static str {
        match self {
            RunFilter::Active => "WHERE r.state IN ('queued', 'running')",
            RunFilter::Only(RunState::Queued) => "WHERE r.state = 'queued'",
            RunFilter::Only(RunState::Running) => "WHERE r.state = 'running'",
            _ => "",
        }
    }

    fn admits(self, state: RunState) -> bool {
        match self {
            RunFilter::Active => !state.ended(),
            RunFilter::Only(want) => state == want,
            RunFilter::Ended => state.ended(),
            RunFilter::All => true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Runner {
    pub id: i64,
    pub person: String,
    // The machine it runs on, which names it among the person's runners.
    pub name: String,
    pub harnesses: Vec<String>,
    pub projects: Vec<String>,
    pub slots: i64,
    pub started_at: i64,
    pub last_seen_at: i64,
}

impl Runner {
    // Whether it asked for a run or sent output lately.
    pub fn is_online(&self, now: i64) -> bool {
        now - self.last_seen_at <= ONLINE
    }

    // Whether it may take a run that is queued.
    pub fn takes(&self, run: &Run) -> bool {
        // A wake run works in the agent's own folder or pane, so it needs no
        // repo of the project.
        let place = run.wake.is_some() || self.projects.contains(&run.project);
        run.person == self.person
            && run.machine.as_ref().is_none_or(|m| *m == self.name)
            && self.harnesses.contains(&run.harness)
            && place
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRunner {
    pub name: String,
    #[serde(default)]
    pub harnesses: Vec<String>,
    #[serde(default)]
    pub projects: Vec<String>,
    #[serde(default)]
    pub slots: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Run {
    pub id: i64,
    pub project: String,
    // Whose run it is: the person whose runner does it.
    pub person: String,
    // Who asked for it, as the history names actors.
    pub asked_by: String,
    pub harness: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<i64>,
    // The machine it was asked for; none means any of the person's runners.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    // The runner that took it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
    pub state: RunState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    pub created_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ended_at: Option<i64>,
    #[serde(default)]
    pub stop_requested: bool,
    // How many bytes of output the run sent in all.
    #[serde(default)]
    pub output_bytes: i64,
    // A run that mail asked for, to wake an agent that cannot hear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<RunWake>,
}

// How a wake run reaches its agent: by resuming the agent's closed session
// with its harness, or by typing a nudge into its live Rex pane. Either
// way the prompt names a message id, never the message's text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunWake {
    // resume or nudge.
    pub kind: String,
    // The agent's name in the project, without its @.
    pub agent: String,
    // The message that asked for the wake.
    pub mail: i64,
    // The harness session to resume.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resume: Option<String>,
    // The folder the agent's session worked in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    // The Rex block (pane) to type into.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rex_block: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRun {
    pub project: String,
    #[serde(default)]
    pub prompt: Option<String>,
    #[serde(default)]
    pub task: Option<i64>,
    #[serde(default)]
    pub harness: Option<String>,
    #[serde(default)]
    pub machine: Option<String>,
}

// What a runner gets when it claims a run: the run, and the token of the
// agent session that the harness works with.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Claimed {
    pub run: Run,
    pub token: String,
    pub expires_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunEnd {
    #[serde(default)]
    pub exit_code: Option<i64>,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub worktree: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
}

// A part of a run's output: the text from byte `from` on, and the byte the
// next read starts at.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunLog {
    pub from: i64,
    pub next: i64,
    pub text: String,
    pub state: RunState,
}

const RUN_SELECT: &str = "SELECT r.id, r.project, p.name, r.asked_by, r.harness, r.prompt,
    r.task_id, r.machine, rn.name, r.session_id, r.branch, r.worktree, r.state, r.exit_code,
    r.note, r.created_at, r.started_at, r.ended_at, r.stop_requested_at, r.output_total,
    r.wake, r.wake_agent, r.wake_mail, r.resume, r.folder, r.rex_block
    FROM runs r
    JOIN people p ON p.id = r.person_id
    LEFT JOIN runners rn ON rn.id = r.runner_id";

fn run_row(row: &Row) -> rusqlite::Result<Run> {
    Ok(Run {
        id: row.get(0)?,
        project: row.get(1)?,
        person: row.get(2)?,
        asked_by: row.get(3)?,
        harness: row.get(4)?,
        prompt: row.get(5)?,
        task: row.get(6)?,
        machine: row.get(7)?,
        runner: row.get(8)?,
        session: row.get(9)?,
        branch: row.get(10)?,
        worktree: row.get(11)?,
        state: RunState::parse(&row.get::<_, String>(12)?),
        exit_code: row.get(13)?,
        note: row.get(14)?,
        created_at: row.get(15)?,
        started_at: row.get(16)?,
        ended_at: row.get(17)?,
        stop_requested: row.get::<_, Option<i64>>(18)?.is_some(),
        output_bytes: row.get(19)?,
        wake: match row.get::<_, Option<String>>(20)? {
            Some(kind) => Some(RunWake {
                kind,
                agent: row.get::<_, Option<String>>(21)?.unwrap_or_default(),
                mail: row.get::<_, Option<i64>>(22)?.unwrap_or_default(),
                resume: row.get(23)?,
                folder: row.get(24)?,
                rex_block: row.get(25)?,
            }),
            None => None,
        },
    })
}

const RUNNER_SELECT: &str = "SELECT rn.id, p.name, rn.name, rn.harnesses, rn.projects, rn.slots,
    rn.started_at, rn.last_seen_at FROM runners rn JOIN people p ON p.id = rn.person_id";

fn list_of(text: String) -> Vec<String> {
    text.split(',')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn runner_row(row: &Row) -> rusqlite::Result<Runner> {
    Ok(Runner {
        id: row.get(0)?,
        person: row.get(1)?,
        name: row.get(2)?,
        harnesses: list_of(row.get(3)?),
        projects: list_of(row.get(4)?),
        slots: row.get(5)?,
        started_at: row.get(6)?,
        last_seen_at: row.get(7)?,
    })
}

fn check_text(value: &str, what: &str, max: usize) -> Result<()> {
    if value.len() > max {
        return Err(Error::invalid(format!(
            "a run's {what} takes at most {max} bytes"
        )));
    }
    if value
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\t' | '\r'))
    {
        return Err(Error::invalid(format!(
            "a run's {what} may not hold control characters"
        )));
    }
    Ok(())
}

// Runners and their runs answer to a person's own token: an agent session
// may ask for a run, but only the person's runner does one.
fn person_only(by: &Actor, what: &str) -> Result<()> {
    if by.agent.is_some() {
        return Err(Error::permission(format!(
            "{what} takes a person's token, not an agent session's"
        )));
    }
    Ok(())
}

fn task_prompt(task: &Task) -> String {
    if task.body.trim().is_empty() {
        format!("Task {} in {}: {}", task.id, task.project, task.title)
    } else {
        format!(
            "Task {} in {}: {}\n\n{}",
            task.id, task.project, task.title, task.body
        )
    }
}

// The shared browser pool's address: a ws, wss, http or https URL with no
// user, password or query, since the server keeps no secret. Each runner
// adds its own token to it.
pub fn check_browser_endpoint(endpoint: &str) -> Result<String> {
    let endpoint = endpoint.trim();
    let url = url::Url::parse(endpoint)
        .map_err(|e| Error::invalid(format!("{endpoint:?} is not a URL: {e}")))?;
    if !matches!(url.scheme(), "ws" | "wss" | "http" | "https") || url.host_str().is_none() {
        return Err(Error::invalid(
            "the browser pool's address is a ws, wss, http or https URL",
        ));
    }
    if !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        return Err(Error::invalid(
            "the browser pool's address holds no user, password, query or token: \
             each runner adds its own token from AG_BROWSER_TOKEN",
        ));
    }
    Ok(endpoint.to_string())
}

impl Db {
    // A person's runner says it is up, with what it can run. A runner that
    // starts again lost the runs it had: they end as failed.
    pub fn register_runner(&self, by: &Actor, new: &NewRunner) -> Result<Runner> {
        person_only(by, "a runner")?;
        actor::check_machine_name(&new.name)?;
        for harness in &new.harnesses {
            actor::check_agent_name(harness)?;
        }
        for project in &new.projects {
            crate::docs::check_part(project)?;
        }
        let slots = new.slots.unwrap_or(1);
        if !(1..=MAX_SLOTS).contains(&slots) {
            return Err(Error::invalid(format!(
                "a runner runs between 1 and {MAX_SLOTS} runs at once"
            )));
        }
        let at = now();
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM runners WHERE person_id = ?1 AND name = ?2",
                params![by.person_id, new.name],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        let id = match existing {
            Some(id) => {
                let lost: Vec<i64> = self.ids(
                    "SELECT id FROM runs WHERE runner_id = ?1 AND state = 'running'",
                    id,
                )?;
                for run in lost {
                    self.close_run(
                        by,
                        run,
                        RunState::Failed,
                        None,
                        Some("the runner started again before this run ended"),
                    )?;
                }
                self.conn
                    .execute(
                        "UPDATE runners SET harnesses = ?2, projects = ?3, slots = ?4,
                         started_at = ?5, last_seen_at = ?5 WHERE id = ?1",
                        params![
                            id,
                            new.harnesses.join(","),
                            new.projects.join(","),
                            slots,
                            at
                        ],
                    )
                    .map_err(sql)?;
                id
            }
            None => {
                self.conn
                    .execute(
                        "INSERT INTO runners (person_id, name, harnesses, projects, slots,
                         started_at, last_seen_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6)",
                        params![
                            by.person_id,
                            new.name,
                            new.harnesses.join(","),
                            new.projects.join(","),
                            slots,
                            at
                        ],
                    )
                    .map_err(sql)?;
                self.conn.last_insert_rowid()
            }
        };
        self.record(by, "runner.start", &new.name, None)?;
        self.runner_by_id(id)
    }

    fn ids(&self, query: &str, param: i64) -> Result<Vec<i64>> {
        let mut stmt = self.conn.prepare(query).map_err(sql)?;
        let rows = stmt.query_map([param], |row| row.get(0)).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    fn runner_by_id(&self, id: i64) -> Result<Runner> {
        self.conn
            .query_row(
                &format!("{RUNNER_SELECT} WHERE rn.id = ?1"),
                [id],
                runner_row,
            )
            .map_err(sql)
    }

    fn own_runner(&self, by: &Actor, name: &str) -> Result<Runner> {
        self.conn
            .query_row(
                &format!("{RUNNER_SELECT} WHERE rn.person_id = ?1 AND rn.name = ?2"),
                params![by.person_id, name],
                runner_row,
            )
            .optional()
            .map_err(sql)?
            .ok_or_else(|| {
                Error::not_found(format!(
                    "{} has no runner {name}: start it with `ag runner start`",
                    by.person
                ))
            })
    }

    // Every runner of the server, the most recently seen first.
    pub fn runners(&self) -> Result<Vec<Runner>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{RUNNER_SELECT} ORDER BY rn.last_seen_at DESC, rn.id"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], runner_row).map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    // An actor who writes in a project asks for a run there, on one of the
    // person's own runners. A run for a task works from the task's text when
    // no prompt is given.
    pub fn start_run(&self, by: &Actor, new: &NewRun) -> Result<Run> {
        crate::docs::check_part(&new.project)?;
        self.check_access(by, &new.project, Level::Write)?;
        let harness = new.harness.as_deref().unwrap_or("claude");
        actor::check_agent_name(harness)?;
        if let Some(machine) = &new.machine {
            actor::check_machine_name(machine)?;
        }
        let task = match new.task {
            Some(id) => {
                let task = self.task(id)?;
                if task.project != new.project {
                    return Err(Error::invalid(format!(
                        "task {id} is in {}, not in {}",
                        task.project, new.project
                    )));
                }
                if task.state == TaskState::Done {
                    return Err(Error::conflict(format!(
                        "task {id} is done: reopen it first"
                    )));
                }
                Some(task)
            }
            None => None,
        };
        let prompt = match (new.prompt.as_deref().map(str::trim), &task) {
            (Some(prompt), _) if !prompt.is_empty() => prompt.to_string(),
            (_, Some(task)) => task_prompt(task),
            _ => return Err(Error::invalid("a run needs a prompt or a task")),
        };
        check_text(&prompt, "prompt", MAX_PROMPT)?;
        self.conn
            .execute(
                "INSERT INTO runs (project, person_id, asked_by, harness, prompt, task_id,
                 machine, state, created_at) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'queued', ?8)",
                params![
                    new.project,
                    by.person_id,
                    by.to_string(),
                    harness,
                    prompt,
                    new.task,
                    new.machine,
                    now()
                ],
            )
            .map_err(sql)?;
        let id = self.conn.last_insert_rowid();
        self.record(by, "run.ask", &format!("{}/run-{id}", new.project), None)?;
        self.run(id)
    }

    pub fn run(&self, id: i64) -> Result<Run> {
        self.conn
            .query_row(&format!("{RUN_SELECT} WHERE r.id = ?1"), [id], run_row)
            .optional()
            .map_err(sql)?
            .ok_or_else(|| Error::not_found(format!("no run {id}")))
    }

    // The runs of some projects, or of all when `projects` is None, the
    // newest first, at most fifty.
    pub fn runs(&self, projects: Option<&[String]>, filter: RunFilter) -> Result<Vec<Run>> {
        self.runs_where(filter, MOST_RUNS, |project| {
            projects.is_none_or(|all| all.iter().any(|p| p == project))
        })
    }

    // The newest runs of the projects that `wanted` takes, at most `most` of
    // them. What it leaves out does not count toward that.
    pub fn runs_where(
        &self,
        filter: RunFilter,
        most: usize,
        wanted: impl Fn(&str) -> bool,
    ) -> Result<Vec<Run>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{RUN_SELECT} {} ORDER BY r.id DESC",
                filter.narrowed()
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], run_row).map_err(sql)?;
        let mut found = Vec::new();
        for run in rows {
            let run = run.map_err(sql)?;
            if filter.admits(run.state) && wanted(&run.project) {
                if found.len() == most {
                    break;
                }
                found.push(run);
            }
        }
        Ok(found)
    }

    // The runs that a person's runner may take, the oldest first.
    fn waiting_for(&self, runner: &Runner, person_id: i64) -> Result<Vec<Run>> {
        let mut stmt = self
            .conn
            .prepare(&format!(
                "{RUN_SELECT} WHERE r.state = 'queued' AND r.person_id = ?1
                 AND (r.machine IS NULL OR r.machine = ?2) ORDER BY r.id"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![person_id, runner.name], run_row)
            .map_err(sql)?;
        let mut found = Vec::new();
        for run in rows {
            let run = run.map_err(sql)?;
            if runner.takes(&run) {
                found.push(run);
            }
        }
        Ok(found)
    }

    // A runner is there. It is marked when the last mark is older than `after`
    // seconds, and the mark alone gives no page anything to fetch.
    fn runner_seen(&self, id: i64, after: i64) -> Result<()> {
        let marked = self
            .conn
            .execute(
                "UPDATE runners SET last_seen_at = ?2 WHERE id = ?1 AND last_seen_at < ?2 - ?3",
                params![id, now(), after],
            )
            .map_err(sql)?;
        self.unseen.set(self.unseen.get() + marked as u64);
        Ok(())
    }

    // A runner takes the oldest run it can do, if any. The run gets an agent
    // session, started by the runner's person, and claims its task with it.
    pub fn claim_run(&self, by: &Actor, runner: &str) -> Result<Option<Claimed>> {
        person_only(by, "a runner")?;
        let runner = self.own_runner(by, runner)?;
        self.runner_seen(runner.id, 0)?;
        for run in self.waiting_for(&runner, by.person_id)? {
            let resume = run.wake.as_ref().and_then(|w| w.resume.clone());
            let (session, token) = self.start_session(
                by,
                &NewSession {
                    agent: run.harness.clone(),
                    machine: runner.name.clone(),
                    harness_session: resume,
                    project: Some(run.project.clone()),
                    ttl: None,
                },
            )?;
            if let Some(wake) = &run.wake {
                self.woken(&run.project, wake, &session.id)?;
            }
            let expires_at: i64 = self
                .conn
                .query_row(
                    "SELECT expires_at FROM tokens WHERE session_id = ?1",
                    [&session.id],
                    |row| row.get(0),
                )
                .map_err(sql)?;
            self.conn
                .execute(
                    "UPDATE runs SET state = 'running', runner_id = ?2, session_id = ?3,
                     started_at = ?4 WHERE id = ?1",
                    params![run.id, runner.id, session.id, now()],
                )
                .map_err(sql)?;
            if let Some(task) = run.task {
                let agent = Actor {
                    person_id: by.person_id,
                    person: by.person.clone(),
                    agent: Some(AgentSeat {
                        name: run.harness.clone(),
                        machine: runner.name.clone(),
                        session: session.id.clone(),
                        harness_session: None,
                    }),
                };
                if let Err(e) = self.claim_task(&agent, task) {
                    let note = format!("could not claim task {task}: {e}");
                    self.close_run(by, run.id, RunState::Failed, None, Some(&note))?;
                    continue;
                }
            }
            self.record(
                by,
                "run.claim",
                &format!("{}/run-{} on {}", run.project, run.id, runner.name),
                None,
            )?;
            return Ok(Some(Claimed {
                run: self.run(run.id)?,
                token,
                expires_at,
                browser: self.setting(BROWSER)?,
            }));
        }
        Ok(None)
    }

    // A run that `by` may follow and stop: one of their own, asked by them
    // or by their agents.
    fn own_run(&self, by: &Actor, id: i64) -> Result<(Run, i64)> {
        let run = self.run(id)?;
        let person_id: i64 = self
            .conn
            .query_row("SELECT person_id FROM runs WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .map_err(sql)?;
        if person_id != by.person_id {
            return Err(Error::permission(format!(
                "run {id} is {}'s: only they and their agents follow it",
                run.person
            )));
        }
        Ok((run, person_id))
    }

    // The runner sends more of a run's output. The answer says whether
    // someone asked the run to stop.
    pub fn add_run_output(&self, by: &Actor, id: i64, chunk: &[u8]) -> Result<bool> {
        person_only(by, "a runner")?;
        let (run, _) = self.own_run(by, id)?;
        if run.state != RunState::Running {
            return Err(Error::conflict(format!(
                "run {id} is {}",
                run.state.as_str()
            )));
        }
        if chunk.len() > MAX_CHUNK {
            return Err(Error::invalid(format!(
                "a run's output comes in parts of at most {MAX_CHUNK} bytes"
            )));
        }
        // A runner with no free slot asks for no run, and is there all the same.
        let runner: Option<i64> = self
            .conn
            .query_row("SELECT runner_id FROM runs WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .map_err(sql)?;
        if let Some(runner) = runner {
            self.runner_seen(runner, SEEN_EVERY)?;
        }
        if !chunk.is_empty() {
            let mut kept: Vec<u8> = self
                .conn
                .query_row("SELECT output FROM runs WHERE id = ?1", [id], |row| {
                    row.get(0)
                })
                .map_err(sql)?;
            kept.extend_from_slice(chunk);
            if kept.len() > MAX_OUTPUT {
                kept.drain(..kept.len() - MAX_OUTPUT);
            }
            self.conn
                .execute(
                    "UPDATE runs SET output = ?2, output_total = output_total + ?3 WHERE id = ?1",
                    params![id, kept, chunk.len() as i64],
                )
                .map_err(sql)?;
        }
        Ok(run.stop_requested)
    }

    // The output of a run from byte `from` on. The server keeps only the
    // last part of a long output, so a read may start later than asked.
    pub fn run_log(&self, by: &Actor, id: i64, from: i64) -> Result<RunLog> {
        let (run, _) = self.own_run(by, id)?;
        let kept: Vec<u8> = self
            .conn
            .query_row("SELECT output FROM runs WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .map_err(sql)?;
        let total = run.output_bytes;
        let first = total - kept.len() as i64;
        let from = from.clamp(first, total);
        let text = String::from_utf8_lossy(&kept[(from - first) as usize..]).into_owned();
        Ok(RunLog {
            from,
            next: total,
            text,
            state: run.state,
        })
    }

    // The runner says how a run ended. A run that someone asked to stop
    // ends as stopped, whatever the harness answered.
    pub fn end_run(&self, by: &Actor, id: i64, end: &RunEnd) -> Result<Run> {
        person_only(by, "a runner")?;
        let (run, _) = self.own_run(by, id)?;
        if run.state != RunState::Running {
            return Err(Error::conflict(format!(
                "run {id} is {}",
                run.state.as_str()
            )));
        }
        if let Some(note) = &end.note {
            check_text(note, "note", MAX_NOTE)?;
        }
        for (what, value) in [("branch", &end.branch), ("worktree", &end.worktree)] {
            if let Some(value) = value {
                check_text(value, what, 1000)?;
            }
        }
        self.conn
            .execute(
                "UPDATE runs SET branch = COALESCE(?2, branch), worktree = COALESCE(?3, worktree),
                 exit_code = ?4 WHERE id = ?1",
                params![id, end.branch, end.worktree, end.exit_code],
            )
            .map_err(sql)?;
        let state = if run.stop_requested {
            RunState::Stopped
        } else if end.exit_code == Some(0) {
            RunState::Done
        } else {
            RunState::Failed
        };
        self.close_run(by, id, state, end.exit_code, end.note.as_deref())?;
        self.run(id)
    }

    // Someone stops a run: a queued run ends at once, and a running one is
    // asked to stop, which its runner hears with its next push of output.
    pub fn stop_run(&self, by: &Actor, id: i64) -> Result<Run> {
        let (run, _) = self.own_run(by, id)?;
        match run.state {
            RunState::Queued => {
                self.close_run(
                    by,
                    id,
                    RunState::Stopped,
                    None,
                    Some("stopped before it started"),
                )?;
            }
            RunState::Running => {
                self.conn
                    .execute(
                        "UPDATE runs SET stop_requested_at = ?2 WHERE id = ?1 AND stop_requested_at IS NULL",
                        params![id, now()],
                    )
                    .map_err(sql)?;
                self.record(by, "run.stop", &format!("{}/run-{id}", run.project), None)?;
            }
            state => {
                return Err(Error::conflict(format!("run {id} is {}", state.as_str())));
            }
        }
        self.run(id)
    }

    // A run ends: its session ends, and a task that the session still holds
    // goes back to anyone, with a note.
    fn close_run(
        &self,
        by: &Actor,
        id: i64,
        state: RunState,
        exit_code: Option<i64>,
        note: Option<&str>,
    ) -> Result<()> {
        let run = self.run(id)?;
        self.conn
            .execute(
                "UPDATE runs SET state = ?2, exit_code = COALESCE(?3, exit_code),
                 note = COALESCE(?4, note), ended_at = ?5 WHERE id = ?1",
                params![id, state.as_str(), exit_code, note, now()],
            )
            .map_err(sql)?;
        if let Some(session) = &run.session {
            let seat = self.session(session)?;
            let agent = Actor {
                person_id: by.person_id,
                person: run.person.clone(),
                agent: Some(AgentSeat {
                    name: seat.agent.clone(),
                    machine: seat.machine.clone(),
                    session: session.clone(),
                    harness_session: None,
                }),
            };
            if let Some(task) = run.task
                && self.task(task)?.holder_session.as_deref() == Some(session.as_str())
                && self.task(task)?.state == TaskState::Claimed
            {
                let note = format!(
                    "run {id} ended ({}) before the task was done",
                    state.as_str()
                );
                self.release_task(&agent, task, Some(&note))?;
            }
            let owner = Actor {
                agent: None,
                ..agent
            };
            self.end_session(&owner, session)?;
            // A resumed session that ended is gone again, until mail
            // wakes it once more.
            if run.wake.as_ref().is_some_and(|w| w.kind == "resume") {
                self.conn
                    .execute(
                        "UPDATE agent_names SET state = 'gone', state_note = NULL, state_at = ?2
                         WHERE session_id = ?1",
                        params![session, now()],
                    )
                    .map_err(sql)?;
            }
        }
        self.record(
            by,
            &format!("run.{}", state.as_str()),
            &format!("{}/run-{id}", run.project),
            None,
        )
    }

    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        self.conn
            .query_row("SELECT value FROM settings WHERE key = ?1", [key], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql)
    }

    // Every setting whose key starts with `prefix`, in key order.
    pub fn settings_with_prefix(&self, prefix: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT key, value FROM settings WHERE substr(key, 1, length(?1)) = ?1 ORDER BY key",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([prefix], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?;
        rows.collect::<std::result::Result<_, _>>().map_err(sql)
    }

    pub fn set_setting(&self, key: &str, value: Option<&str>) -> Result<()> {
        match value {
            Some(value) => self.conn.execute(
                "INSERT INTO settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            ),
            None => self
                .conn
                .execute("DELETE FROM settings WHERE key = ?1", [key]),
        }
        .map(drop)
        .map_err(sql)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn person(db: &Db, name: &str) -> Actor {
        db.add_person(name).unwrap();
        db.authenticate(&db.add_person_token(name, "").unwrap())
            .unwrap()
            .unwrap()
    }

    fn runner(db: &Db, by: &Actor, name: &str) -> Runner {
        db.register_runner(
            by,
            &NewRunner {
                name: name.into(),
                harnesses: vec!["claude".into()],
                projects: vec!["demo".into()],
                slots: None,
            },
        )
        .unwrap()
    }

    fn ask(db: &Db, by: &Actor, prompt: &str) -> Run {
        db.start_run(
            by,
            &NewRun {
                project: "demo".into(),
                prompt: Some(prompt.into()),
                ..Default::default()
            },
        )
        .unwrap()
    }

    #[test]
    fn a_runner_takes_a_run_with_a_session_of_its_own() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        runner(&db, &ana, "dev");
        let run = ask(&db, &ana, "Fix the login");
        assert_eq!(run.state, RunState::Queued);
        assert_eq!(run.harness, "claude");
        assert_eq!(run.asked_by, "Ana");

        let claimed = db.claim_run(&ana, "dev").unwrap().unwrap();
        assert_eq!(claimed.run.state, RunState::Running);
        assert_eq!(claimed.run.runner.as_deref(), Some("dev"));
        let agent = db.authenticate(&claimed.token).unwrap().unwrap();
        assert_eq!(agent.to_string(), "claude, started by Ana, on dev");
        assert!(db.claim_run(&ana, "dev").unwrap().is_none());

        assert!(!db.add_run_output(&ana, run.id, b"hello ").unwrap());
        db.add_run_output(&ana, run.id, b"world").unwrap();
        let log = db.run_log(&agent, run.id, 6).unwrap();
        assert_eq!((log.from, log.next, log.text.as_str()), (6, 11, "world"));

        let ended = db
            .end_run(
                &ana,
                run.id,
                &RunEnd {
                    exit_code: Some(0),
                    branch: Some("ag/run-1".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(ended.state, RunState::Done);
        assert_eq!(ended.branch.as_deref(), Some("ag/run-1"));
        assert!(db.authenticate(&claimed.token).unwrap().is_none());
    }

    // A runner with every slot in use asks for no run. Its output says that it
    // is there, and a run that still looks open does not.
    #[test]
    fn a_full_runner_is_online_and_one_that_stopped_during_its_run_is_not() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        runner(&db, &ana, "dev");
        let run = ask(&db, &ana, "Fix the login");
        db.claim_run(&ana, "dev").unwrap().unwrap();
        let silent_for = |seconds: i64| {
            db.conn
                .execute("UPDATE runners SET last_seen_at = ?1", [now() - seconds])
                .unwrap();
        };
        let online = || db.runners().unwrap()[0].is_online(now());

        silent_for(3600);
        assert!(!online());
        db.add_run_output(&ana, run.id, b"").unwrap();
        assert!(online());

        silent_for(ONLINE + 1);
        assert_eq!(db.run(run.id).unwrap().state, RunState::Running);
        assert!(!online());
    }

    #[test]
    fn runs_go_only_to_the_persons_own_runner_that_can_do_them() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        runner(&db, &sam, "lab");
        runner(&db, &ana, "dev");
        ask(&db, &ana, "one");
        let other = db
            .start_run(
                &ana,
                &NewRun {
                    project: "demo".into(),
                    prompt: Some("two".into()),
                    harness: Some("codex".into()),
                    ..Default::default()
                },
            )
            .unwrap();
        assert!(db.claim_run(&sam, "lab").unwrap().is_none());
        let first = db.claim_run(&ana, "dev").unwrap().unwrap();
        assert_eq!(first.run.prompt, "one");
        // The dev runner does not run codex.
        assert!(db.claim_run(&ana, "dev").unwrap().is_none());
        assert_eq!(db.run(other.id).unwrap().state, RunState::Queued);
        // Sam neither follows nor stops Ana's runs.
        assert!(db.run_log(&sam, first.run.id, 0).is_err());
        assert!(db.stop_run(&sam, first.run.id).is_err());
        // An agent session asks for runs, but takes none.
        let agent = db.authenticate(&first.token).unwrap().unwrap();
        assert!(db.claim_run(&agent, "dev").is_err());
    }

    #[test]
    fn a_run_for_a_task_claims_it_and_gives_it_back_if_it_fails() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        runner(&db, &ana, "dev");
        let task = db
            .add_task(&ana, "demo", "Fix the login", "It loops.")
            .unwrap();
        let run = db
            .start_run(
                &ana,
                &NewRun {
                    project: "demo".into(),
                    task: Some(task.id),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(run.prompt, "Task 1 in demo: Fix the login\n\nIt loops.");
        db.claim_run(&ana, "dev").unwrap().unwrap();
        let held = db.task(task.id).unwrap();
        assert_eq!(
            held.holder.as_deref(),
            Some("claude, started by Ana, on dev")
        );

        let ended = db
            .end_run(
                &ana,
                run.id,
                &RunEnd {
                    exit_code: Some(1),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(ended.state, RunState::Failed);
        let back = db.task(task.id).unwrap();
        assert_eq!(back.state, TaskState::Open);
        assert_eq!(
            back.note.as_deref(),
            Some("run 1 ended (failed) before the task was done")
        );
    }

    #[test]
    fn a_stop_ends_a_queued_run_and_asks_a_running_one() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        runner(&db, &ana, "dev");
        let queued = ask(&db, &ana, "one");
        let running = ask(&db, &ana, "two");
        assert_eq!(
            db.stop_run(&ana, queued.id).unwrap().state,
            RunState::Stopped
        );
        db.claim_run(&ana, "dev").unwrap().unwrap();
        assert!(db.stop_run(&ana, running.id).unwrap().stop_requested);
        assert!(db.add_run_output(&ana, running.id, b"").unwrap());
        let ended = db
            .end_run(
                &ana,
                running.id,
                &RunEnd {
                    exit_code: Some(0),
                    ..Default::default()
                },
            )
            .unwrap();
        assert_eq!(ended.state, RunState::Stopped);
        assert!(db.stop_run(&ana, running.id).is_err());
    }

    #[test]
    fn a_runner_that_starts_again_fails_its_lost_runs() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        runner(&db, &ana, "dev");
        let run = ask(&db, &ana, "one");
        db.claim_run(&ana, "dev").unwrap().unwrap();
        runner(&db, &ana, "dev");
        let lost = db.run(run.id).unwrap();
        assert_eq!(lost.state, RunState::Failed);
        assert_eq!(
            lost.note.as_deref(),
            Some("the runner started again before this run ended")
        );
    }

    #[test]
    fn a_long_output_keeps_its_last_part() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        runner(&db, &ana, "dev");
        let run = ask(&db, &ana, "one");
        db.claim_run(&ana, "dev").unwrap().unwrap();
        let chunk = vec![b'a'; MAX_CHUNK];
        for _ in 0..5 {
            db.add_run_output(&ana, run.id, &chunk).unwrap();
        }
        db.add_run_output(&ana, run.id, b"end").unwrap();
        let log = db.run_log(&ana, run.id, 0).unwrap();
        let total = (5 * MAX_CHUNK + 3) as i64;
        assert_eq!(log.next, total);
        assert_eq!(log.from, total - MAX_OUTPUT as i64);
        assert!(log.text.ends_with("aend"));
    }

    #[test]
    fn the_browser_pool_address_holds_no_secret() {
        assert_eq!(
            check_browser_endpoint(" wss://pool.example/chromium ").unwrap(),
            "wss://pool.example/chromium"
        );
        for bad in [
            "wss://pool.example/?token=abc",
            "wss://ana:pw@pool.example/",
            "ftp://pool.example/",
            "pool.example",
        ] {
            assert!(check_browser_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_run_needs_write_access_and_some_work() {
        let db = Db::in_memory();
        let ana = person(&db, "Ana");
        let sam = person(&db, "Sam");
        db.grant("Ana", "demo", Level::Write).unwrap();
        let none = NewRun {
            project: "demo".into(),
            ..Default::default()
        };
        assert!(db.start_run(&ana, &none).is_err());
        let asked = NewRun {
            prompt: Some("go".into()),
            ..none
        };
        assert!(db.start_run(&sam, &asked).is_err());
        assert!(db.start_run(&ana, &asked).is_ok());
    }
}
