// `ag mail log`: the captain's log of a room. The lead and people add
// short typed entries, close open items, supersede and summarize; only
// people strike, pin and confirm. Entries are named L17, apart from a
// mail's #412.

use crate::mail_cmd::{body_of, mail_number, project, server};
use ag_core::Result;
use ag_core::remote::Remote;
use ag_core::server::db::{
    LogEntry, LogKind, LogState, NewLogEntry, RoomLog, SUMMARIZE_AT, log_entry_number,
    parse_log_entry_number,
};
use clap::Subcommand;
use std::path::Path;

#[derive(Subcommand)]
pub enum LogAction {
    /// Add an entry: decision, rule, open or summary. An agent's rule binds
    /// only once a person confirms it
    Add {
        room: String,
        /// decision, rule, open or summary
        kind: String,
        /// The entry, short; `-` reads it from stdin. Detail goes in a
        /// mail, which the entry cites
        text: Vec<String>,
        /// Mails it rests on: 412, or '#412'
        #[arg(long, value_parser = mail_number)]
        cite: Vec<i64>,
        #[arg(long)]
        project: Option<String>,
    },
    /// End an open item, with how it ended
    Close {
        /// The entry: 17 or L17
        #[arg(value_parser = entry_number)]
        id: i64,
        #[arg(long, default_value = "")]
        note: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Replace an entry with a new one; the old one stays in the history
    Supersede {
        /// The entry: 17 or L17
        #[arg(value_parser = entry_number)]
        id: i64,
        /// The new entry; `-` reads it from stdin
        text: Vec<String>,
        /// Another kind for the new entry: decision, rule, open or summary
        #[arg(long)]
        kind: Option<String>,
        #[arg(long, value_parser = mail_number)]
        cite: Vec<i64>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Fold decisions and summaries into one summary entry
    Summarize {
        room: String,
        /// The entries it folds: 3-31, or L3,L5,L9; rules and open items stay
        #[arg(long, value_parser = entry_list, required = true)]
        replaces: Vec<Vec<i64>>,
        /// The summary; `-` reads it from stdin
        text: Vec<String>,
        #[arg(long)]
        project: Option<String>,
    },
    /// Strike an entry as wrong, with why (people)
    Strike {
        #[arg(value_parser = entry_number)]
        id: i64,
        #[arg(long)]
        reason: String,
        #[arg(long)]
        project: Option<String>,
    },
    /// Pin an entry, so it always loads first (people)
    Pin {
        #[arg(value_parser = entry_number)]
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Unpin an entry (people)
    Unpin {
        #[arg(value_parser = entry_number)]
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
    /// Confirm an agent's rule, so it binds the room (people)
    Confirm {
        #[arg(value_parser = entry_number)]
        id: i64,
        #[arg(long)]
        project: Option<String>,
    },
}

// An entry's number from the command line: `17` or `L17`.
fn entry_number(text: &str) -> std::result::Result<i64, String> {
    parse_log_entry_number(text)
        .ok_or_else(|| format!("{text:?} is not a log entry: give it as 17 or L17"))
}

// `3-31`, `L3,L5`, `3-9,12`: the entries a summary folds.
fn entry_list(text: &str) -> std::result::Result<Vec<i64>, String> {
    let mut ids = Vec::new();
    for part in text.split([',', ' ']).filter(|p| !p.trim().is_empty()) {
        let bad = || format!("{part:?} is not an entry or a range: give 3-31 or L3,L5");
        match part.split_once('-') {
            Some((from, to)) => {
                let from = parse_log_entry_number(from).ok_or_else(bad)?;
                let to = parse_log_entry_number(to).ok_or_else(bad)?;
                if to < from || to - from >= 1_000 {
                    return Err(bad());
                }
                ids.extend(from..=to);
            }
            None => ids.push(parse_log_entry_number(part).ok_or_else(bad)?),
        }
    }
    if ids.is_empty() {
        return Err("name the entries it folds, such as 3-31".to_string());
    }
    Ok(ids)
}

// `ag mail log <room>`: the log as you may read it.
pub fn show(cwd: &Path, room: &str, all: bool, named: Option<String>) -> Result<Vec<String>> {
    let project = project(cwd, named)?;
    Ok(log_lines(&server()?.room_log(&project, room, all)?, all))
}

pub fn run(cwd: &Path, action: LogAction) -> Result<Vec<String>> {
    let remote = server()?;
    Ok(match action {
        LogAction::Add {
            room,
            kind,
            text,
            cite,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let entry = remote.add_log_entry(
                &project,
                &room,
                &NewLogEntry {
                    kind,
                    text: body_of(text)?,
                    cites: cite,
                },
            )?;
            written(&remote, &project, &entry)
        }
        LogAction::Close {
            id,
            note,
            project: named,
        } => {
            let project = project(cwd, named)?;
            entry_lines(&remote.log_entry_action(&project, id, "close", &note)?)
        }
        LogAction::Supersede {
            id,
            text,
            kind,
            cite,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let entry = remote.supersede_log_entry(
                &project,
                id,
                &NewLogEntry {
                    kind: kind.unwrap_or_default(),
                    text: body_of(text)?,
                    cites: cite,
                },
            )?;
            written(&remote, &project, &entry)
        }
        LogAction::Summarize {
            room,
            replaces,
            text,
            project: named,
        } => {
            let project = project(cwd, named)?;
            let replaces: Vec<i64> = replaces.into_iter().flatten().collect();
            let entry = remote.summarize_log(&project, &room, &replaces, &body_of(text)?)?;
            let mut lines = entry_lines(&entry);
            lines.push(format!("folds {} entries", entry.supersedes.len()));
            lines
        }
        LogAction::Strike {
            id,
            reason,
            project: named,
        } => one(&remote, cwd, named, id, "strike", &reason)?,
        LogAction::Pin { id, project: named } => one(&remote, cwd, named, id, "pin", "")?,
        LogAction::Unpin { id, project: named } => one(&remote, cwd, named, id, "unpin", "")?,
        LogAction::Confirm { id, project: named } => one(&remote, cwd, named, id, "confirm", "")?,
    })
}

fn one(
    remote: &Remote,
    cwd: &Path,
    named: Option<String>,
    id: i64,
    action: &str,
    note: &str,
) -> Result<Vec<String>> {
    let project = project(cwd, named)?;
    Ok(entry_lines(
        &remote.log_entry_action(&project, id, action, note)?,
    ))
}

// A new entry, and a word when the room should be summarized.
fn written(remote: &Remote, project: &str, entry: &LogEntry) -> Vec<String> {
    let mut lines = entry_lines(entry);
    if entry.kind == LogKind::Rule && entry.confirmed_by.is_none() {
        lines.push(
            "the rule waits for a person's Confirm on the web; until then it does not bind"
                .to_string(),
        );
    }
    if let Ok(log) = remote.room_log(project, &entry.room, false)
        && log.active >= SUMMARIZE_AT
    {
        lines.push(summarize_hint(&log));
    }
    lines
}

fn summarize_hint(log: &RoomLog) -> String {
    format!(
        "{} has {} active entries: fold old decisions with `ag mail log summarize {} --replaces <from>-<to> <summary>`",
        log.room, log.active, log.room
    )
}

pub fn log_lines(log: &RoomLog, all: bool) -> Vec<String> {
    let mut lines = vec![format!(
        "log of {} in {}: {} active entries",
        log.room, log.project, log.active
    )];
    if log.partial {
        lines.push("as crew you read its rules and decisions".to_string());
    }
    if log.entries.is_empty() {
        lines.push("no entries yet".to_string());
    }
    let mut history = false;
    for entry in &log.entries {
        if !entry.active() && !history {
            history = true;
            lines.push("history:".to_string());
        }
        lines.extend(entry_lines(entry));
    }
    if log.active >= SUMMARIZE_AT && log.may_write {
        lines.push(summarize_hint(log));
    }
    if !all {
        lines.push(format!(
            "`ag mail log {} --all` adds the closed, superseded and struck entries",
            log.room
        ));
    }
    lines
}

// "L17  rule, pinned  Azat  Never deploy on Fridays  (#412)", then the
// rest of the text indented.
pub fn entry_lines(entry: &LogEntry) -> Vec<String> {
    let mut label = entry.kind.as_str().to_string();
    if entry.pinned {
        label.push_str(", pinned");
    }
    if entry.kind == LogKind::Rule && entry.confirmed_by.is_none() && entry.active() {
        label.push_str(", waits for a person's Confirm");
    }
    match entry.state {
        LogState::Active => {}
        LogState::Superseded => match entry.superseded_by {
            Some(by) => label.push_str(&format!(", superseded by {}", log_entry_number(by))),
            None => label.push_str(", superseded"),
        },
        state => label.push_str(&format!(", {}", state.as_str())),
    }
    let author = match (&entry.person, entry.author_kind.as_str()) {
        (Some(person), "agent") => format!("{}, started by {person}", entry.author),
        _ => entry.author.clone(),
    };
    let mut text = entry.text.lines();
    let mut line = format!(
        "{}\t{label}\t{author}\t{}",
        log_entry_number(entry.id),
        text.next().unwrap_or("")
    );
    if !entry.cites.is_empty() {
        let cites: Vec<String> = entry.cites.iter().map(|n| format!("#{n}")).collect();
        line.push_str(&format!("  ({})", cites.join(" ")));
    }
    let mut lines = vec![line];
    lines.extend(text.map(|l| format!("  {l}")));
    if let (Some(by), Some(note)) = (&entry.state_by, &entry.state_note) {
        lines.push(format!("  {} by {by}: {note}", entry.state.as_str()));
    }
    lines
}
