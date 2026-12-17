// `ag tasks`: the tasks on the ag server. Each project's tasks are claimed,
// handed off and finished by people and their agents, and only a server
// keeps them, so every action here goes to it.

use ag_core::remote::Remote;
use ag_core::server::db::{Task, TaskState};
use ag_core::{Error, Project, Result};
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum TasksAction {
    /// The tasks still to do: of this folder's project, or of every project
    List {
        /// active (open and claimed, the default), open, claimed, done or all
        #[arg(long, default_value = "active")]
        state: String,
        #[arg(long)]
        project: Option<String>,
        /// Every project, even inside one
        #[arg(long, conflicts_with = "project")]
        everywhere: bool,
    },
    /// Add an open task to this folder's project
    Add {
        title: String,
        /// What to do, and how to tell it is done
        #[arg(long, default_value = "")]
        body: String,
        /// A tag to put on it, such as macos; repeat it for more
        #[arg(long = "tag")]
        tags: Vec<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Put tags on a task and take some off: `ag tasks tag 42 +macos -rust`
    Tag {
        id: i64,
        /// +name puts a tag on, -name takes one off; a bare name puts it on
        #[arg(required = true, allow_hyphen_values = true)]
        tags: Vec<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// One task, with every step it took
    Show {
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Take an open task, so the board shows you work on it. A room's lead
    /// takes over its crew's task, even one another session holds
    Claim {
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Let go of a task you hold, or that your room's crew holds, back to
    /// anyone
    Release {
        id: i64,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Hand a task to a person, or to anyone, with a note on where it stands
    Hand {
        id: i64,
        /// The person's name on the server; leave it out for anyone
        #[arg(long)]
        to: Option<String>,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Mark a task you hold done, or one your room's crew holds when you
    /// lead the room
    Done {
        id: i64,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Open a finished task again
    Reopen {
        id: i64,
        #[arg(long)]
        note: Option<String>,
        #[arg(long)]
        project: Option<String>,
    },
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("tasks live on an ag server: set one with `ag remote set <url>`")
    })
}

pub(crate) fn here(cwd: &Path) -> Option<String> {
    Project::find_optional(cwd).ok().flatten().map(|p| p.name)
}

// The project of a task: the one named, else the one the server knows it
// by, so a task is reached by its number from anywhere.
pub(crate) fn project_of(remote: &Remote, id: i64, named: Option<String>) -> Result<String> {
    if let Some(project) = named {
        return Ok(project);
    }
    remote
        .tasks(None, "all")?
        .into_iter()
        .find(|t| t.id == id)
        .map(|t| t.project)
        .ok_or_else(|| Error::not_found(format!("no task {id} that you can read")))
}

pub fn run(cwd: &Path, action: TasksAction) -> Result<Vec<String>> {
    let remote = server()?;
    let lines = match action {
        TasksAction::List {
            state,
            project,
            everywhere,
        } => {
            let project = if everywhere {
                None
            } else {
                project.or_else(|| here(cwd))
            };
            let tasks = remote.tasks(project.as_deref(), &state)?;
            if tasks.is_empty() {
                vec!["no tasks".to_string()]
            } else {
                tasks.iter().map(line).collect()
            }
        }
        TasksAction::Add {
            title,
            body,
            tags,
            project,
        } => {
            let project = project.or_else(|| here(cwd)).ok_or_else(|| {
                Error::invalid("name the task's project with --project, or run this in a project")
            })?;
            let task = remote.add_task(&project, &title, &body, &tags)?;
            vec![format!("added task {} to {}", task.id, task.project)]
        }
        TasksAction::Tag { id, tags, project } => {
            let (tags, project, _) = crate::tags_cmd::split_flags(tags, project, false)?;
            let change = ag_core::tags::Change::parse(&tags)?;
            let project = project_of(&remote, id, project)?;
            let tagged = remote.tag_task(&project, id, &change.add, &change.remove)?;
            vec![tags_line(
                &format!("task {id}"),
                &tagged.tags,
                tagged.changed,
            )]
        }
        TasksAction::Show { id, project } => {
            let project = project_of(&remote, id, project)?;
            let shown = remote.task(&project, id)?;
            let mut lines = vec![line(&shown.task)];
            if !shown.task.body.is_empty() {
                lines.push(String::new());
                lines.extend(shown.task.body.lines().map(str::to_string));
                lines.push(String::new());
            }
            for step in &shown.steps {
                let note = step
                    .note
                    .as_deref()
                    .map(|n| format!(": {n}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "{}\t{} {}{note}",
                    ag_core::server::utc(step.at),
                    step.actor,
                    step.action
                ));
            }
            lines
        }
        TasksAction::Claim { id, project } => {
            let project = project_of(&remote, id, project)?;
            done(remote.task_action(&project, id, "claim", None, None)?)
        }
        TasksAction::Release { id, note, project } => {
            let project = project_of(&remote, id, project)?;
            done(remote.task_action(&project, id, "release", None, note.as_deref())?)
        }
        TasksAction::Hand {
            id,
            to,
            note,
            project,
        } => {
            let project = project_of(&remote, id, project)?;
            done(remote.task_action(&project, id, "hand", to.as_deref(), note.as_deref())?)
        }
        TasksAction::Done { id, note, project } => {
            let project = project_of(&remote, id, project)?;
            done(remote.task_action(&project, id, "done", None, note.as_deref())?)
        }
        TasksAction::Reopen { id, note, project } => {
            let project = project_of(&remote, id, project)?;
            done(remote.task_action(&project, id, "reopen", None, note.as_deref())?)
        }
    };
    Ok(lines)
}

fn done(task: Task) -> Vec<String> {
    vec![line(&task)]
}

// "12  claimed  demo  Fix the login  claude, started by Ana, on dev"
pub(crate) fn line(task: &Task) -> String {
    let who = match (task.state, &task.holder, &task.handed_to) {
        (TaskState::Open, _, Some(to)) => format!("for {to}"),
        (TaskState::Open, _, None) => "anyone".to_string(),
        (_, Some(holder), _) => holder.clone(),
        _ => "-".to_string(),
    };
    let tags: String = task.tags.iter().map(|t| format!(" #{t}")).collect();
    format!(
        "{}\t{}\t{}\t{}{tags}\t{who}",
        task.id,
        task.state.as_str(),
        task.project,
        task.title
    )
}

// "task 42: #macos #rust", or that nothing changed.
pub(crate) fn tags_line(what: &str, tags: &[String], changed: bool) -> String {
    let shown = if tags.is_empty() {
        "no tags".to_string()
    } else {
        tags.iter()
            .map(|t| format!("#{t}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    if changed {
        format!("{what}: {shown}")
    } else {
        format!("{what}: {shown} (unchanged)")
    }
}
