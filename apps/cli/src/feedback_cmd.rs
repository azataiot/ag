// `ag feedback`: feedback on ag itself. An agent that finds a bug, a missing
// command or a gap in the docs while it uses ag sends it here, with the
// command it is about; the server records who sent it, from where and with
// which ag. People list it here or in the web view and mark it handled.

use ag_core::remote::Remote;
use ag_core::server::db::{Feedback, FeedbackState, NewFeedback};
use ag_core::{Error, Result};
use clap::Subcommand;
use std::path::{Path, PathBuf};

use crate::tasks_cmd::here;

#[derive(Subcommand)]
pub enum FeedbackAction {
    /// Report a bug, a missing command or wrong docs in ag itself, as you
    /// hit it. Not for your own task's problems
    Send {
        /// One line: what is wrong or missing
        summary: String,
        /// bug (ag does not do what it says), missing (a command, option or
        /// tool the work needed), docs (help, a skill or the docs are wrong
        /// or silent), or other
        #[arg(long)]
        kind: String,
        /// The command or tool it is about, such as "ag docs put"
        #[arg(long, default_value = "")]
        about: String,
        /// What you did, what happened, what you expected
        #[arg(long, conflicts_with = "body_file")]
        body: Option<String>,
        /// The same from a file, or from stdin with `-`
        #[arg(long, value_name = "FILE")]
        body_file: Option<PathBuf>,
        /// The project you worked in (default: this folder's)
        #[arg(long)]
        project: Option<String>,
    },
    /// The feedback sent so far, newest first
    List {
        /// open (the default), handled, dismissed or all
        #[arg(long, default_value = "open")]
        state: String,
        /// bug, missing, docs or other
        #[arg(long)]
        kind: Option<String>,
        /// Only feedback from this project
        #[arg(long)]
        project: Option<String>,
    },
    /// One item, whole
    Show { id: i64 },
    /// Mark an item handled: fixed, or decided (people only, not agents)
    Handle {
        id: i64,
        /// What came of it
        #[arg(long)]
        note: Option<String>,
    },
    /// Mark an item dismissed: nothing to do in ag (people only, not agents)
    Dismiss {
        id: i64,
        #[arg(long)]
        note: Option<String>,
    },
    /// Open a handled or dismissed item again (people only, not agents)
    Reopen {
        id: i64,
        #[arg(long)]
        note: Option<String>,
    },
}

fn server() -> Result<Remote> {
    Remote::configured()?.ok_or_else(|| {
        Error::invalid("feedback goes to an ag server: set one with `ag remote set <url>`")
    })
}

fn body_of(body: Option<String>, file: Option<PathBuf>) -> Result<String> {
    match (body, file) {
        (Some(body), _) => Ok(body),
        (None, Some(file)) if file.as_os_str() == "-" => {
            let mut text = String::new();
            std::io::Read::read_to_string(&mut std::io::stdin(), &mut text)?;
            Ok(text)
        }
        (None, Some(file)) => std::fs::read_to_string(&file).map_err(|e| Error::io(&file, e)),
        (None, None) => Ok(String::new()),
    }
}

pub fn run(cwd: &Path, action: FeedbackAction) -> Result<Vec<String>> {
    let remote = server()?;
    let lines = match action {
        FeedbackAction::Send {
            summary,
            kind,
            about,
            body,
            body_file,
            project,
        } => {
            let sent = remote.send_feedback(&NewFeedback {
                kind: Some(kind),
                title: summary,
                body: body_of(body, body_file)?,
                about,
                project: project.or_else(|| here(cwd)),
                version: env!("CARGO_PKG_VERSION").to_string(),
            })?;
            if sent.count > 1 {
                vec![format!(
                    "feedback {} was already open: counted again, {} times now",
                    sent.id, sent.count
                )]
            } else {
                vec![format!("sent feedback {}", sent.id)]
            }
        }
        FeedbackAction::List {
            state,
            kind,
            project,
        } => {
            let found = remote.feedback(&state, kind.as_deref(), project.as_deref())?;
            if found.is_empty() {
                vec!["no feedback".to_string()]
            } else {
                found.iter().map(line).collect()
            }
        }
        FeedbackAction::Show { id } => whole(&remote.feedback_item(id)?),
        FeedbackAction::Handle { id, note } => {
            vec![line(&remote.feedback_action(
                id,
                "handle",
                note.as_deref(),
            )?)]
        }
        FeedbackAction::Dismiss { id, note } => {
            vec![line(&remote.feedback_action(
                id,
                "dismiss",
                note.as_deref(),
            )?)]
        }
        FeedbackAction::Reopen { id, note } => {
            vec![line(&remote.feedback_action(
                id,
                "reopen",
                note.as_deref(),
            )?)]
        }
    };
    Ok(lines)
}

// "7  open  missing  ag docs  No way to mark a doc done  (3x)  claude, started by Ana, on dev"
fn line(item: &Feedback) -> String {
    let times = if item.count > 1 {
        format!("  ({}x)", item.count)
    } else {
        String::new()
    };
    let about = if item.about.is_empty() {
        "-"
    } else {
        item.about.as_str()
    };
    format!(
        "{}\t{}\t{}\t{}\t{}{times}\t{}",
        item.id,
        item.state.as_str(),
        item.kind.as_str(),
        about,
        item.title,
        item.sent_by
    )
}

fn whole(item: &Feedback) -> Vec<String> {
    let mut lines = vec![
        format!("#{} {}", item.id, item.title),
        format!("kind:    {}", item.kind.as_str()),
        format!("state:   {}", item.state.as_str()),
    ];
    if !item.about.is_empty() {
        lines.push(format!("about:   {}", item.about));
    }
    if let Some(project) = &item.project {
        lines.push(format!("project: {project}"));
    }
    lines.push(format!("from:    {}", item.sent_by));
    if !item.version.is_empty() {
        lines.push(format!(
            "ag:      {} (via {})",
            item.version,
            item.via.as_str()
        ));
    }
    lines.push(format!(
        "sent:    {}{}",
        ag_core::server::utc(item.created_at),
        if item.count > 1 {
            format!(
                ", {} times, last {}",
                item.count,
                ag_core::server::utc(item.last_at)
            )
        } else {
            String::new()
        }
    ));
    if item.state != FeedbackState::Open {
        lines.push(format!(
            "{}: {}{}",
            item.state.as_str(),
            item.handled_by.as_deref().unwrap_or("-"),
            item.handled_at
                .map(|at| format!(", {}", ag_core::server::utc(at)))
                .unwrap_or_default()
        ));
    }
    if let Some(note) = &item.note {
        lines.push(format!("note:    {note}"));
    }
    if !item.body.is_empty() {
        lines.push(String::new());
        lines.extend(item.body.lines().map(str::to_string));
    }
    lines
}
