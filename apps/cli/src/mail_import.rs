// `ag mail import`: copy a file mailroom (an `.agent-mail/` folder, one
// inbox folder per agent, a task or reply per Markdown file) into a room on
// the ag server, so its history sits beside the mail that replaces it.
//
// Every file becomes a message written by whoever imports, in the room's
// general channel and addressed to no one, so nothing is pushed to an agent.
// Each message opens with the file it came from and who wrote it there; a
// reply follows the task it answers. The room is archived at the end, so it
// reads as history and takes no new mail.

use ag_core::remote::Remote;
use ag_core::server::db::{Message, NewMessage, NewRoom};
use ag_core::{Error, Result};
use std::path::{Path, PathBuf};

// Room for the header a message gets, under the server's 20,000.
const MAX_TEXT: usize = 19_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    // The roster and protocol, README.md.
    Readme,
    // A task in an agent's inbox: to-<agent>/NNN-slug.md.
    Task { agent: String, number: Option<u32> },
    // A reply in the lead's inbox: to-<lead>/<agent>-NNN-slug.md.
    Reply { agent: String, number: Option<u32> },
}

#[derive(Debug, Clone)]
pub struct Item {
    // Relative to the mailroom, with forward slashes.
    pub path: String,
    pub kind: Kind,
    pub text: String,
    pub modified: std::time::SystemTime,
}

impl Item {
    // A reply ends with a line that is just END.
    fn finished(&self) -> bool {
        self.text
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .map(str::trim)
            == Some("END")
    }

    fn header(&self, lead: &str) -> String {
        let place = format!("`{}`", self.path);
        match &self.kind {
            Kind::Readme => {
                format!("Imported from the file mailroom: {place}, its roster and protocol.")
            }
            Kind::Task { agent, .. } => format!(
                "Imported from the file mailroom: {place}, a task for @{agent} from the lead (@{lead})."
            ),
            Kind::Reply { agent, .. } => format!(
                "Imported from the file mailroom: {place}, the reply of @{agent} to the lead ({}).",
                if self.finished() {
                    "finished: it ends with END"
                } else {
                    "not finished: no END line"
                }
            ),
        }
    }

    pub fn body(&self, lead: &str) -> String {
        let mut text = self.text.trim_end().to_string();
        if text.len() > MAX_TEXT {
            let mut at = MAX_TEXT;
            while !text.is_char_boundary(at) {
                at -= 1;
            }
            text.truncate(at);
            text.push_str(&format!(
                "\n\n… cut here: the file has {} bytes, the rest is in the file",
                self.text.len()
            ));
        }
        format!("{}\n\n{text}", self.header(lead))
    }
}

fn number(name: &str) -> Option<u32> {
    let digits: String = name.chars().take_while(char::is_ascii_digit).collect();
    digits.parse().ok()
}

// A reply is named <agent>-NNN-slug.md. An agent's name may hold a hyphen,
// so the longest inbox name that fits wins; with none, the agent is what
// comes before the first number.
fn reply_kind(name: &str, owners: &[String]) -> Kind {
    let stem = name.trim_end_matches(".md");
    let known = owners
        .iter()
        .filter(|o| {
            stem.strip_prefix(o.as_str())
                .and_then(|rest| rest.strip_prefix('-'))
                .is_some_and(|rest| number(rest).is_some())
        })
        .max_by_key(|o| o.len());
    if let Some(agent) = known {
        return Kind::Reply {
            agent: agent.clone(),
            number: number(&stem[agent.len() + 1..]),
        };
    }
    let parts: Vec<&str> = stem.split('-').collect();
    match parts.iter().position(|p| number(p).is_some()) {
        Some(at) if at > 0 => Kind::Reply {
            agent: parts[..at].join("-"),
            number: number(parts[at]),
        },
        _ => Kind::Reply {
            agent: parts[0].to_string(),
            number: None,
        },
    }
}

// Read the mailroom: the README, then every Markdown file of every `to-*`
// inbox, in the order they were written. Drafts and tools are left out.
pub fn scan(dir: &Path, lead: &str) -> Result<Vec<Item>> {
    let read = |path: &Path| -> Result<(String, std::time::SystemTime)> {
        let text = std::fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
        let modified = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .map_err(|e| Error::io(path, e))?;
        Ok((text, modified))
    };
    if !dir.is_dir() {
        return Err(Error::not_found(format!(
            "{} is not a folder: name the mailroom, such as .agent-mail",
            dir.display()
        )));
    }
    let mut items = Vec::new();
    let readme = dir.join("README.md");
    if readme.is_file() {
        let (text, modified) = read(&readme)?;
        items.push(Item {
            path: "README.md".into(),
            kind: Kind::Readme,
            text,
            modified,
        });
    }
    let mut inboxes: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| Error::io(dir, e))?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("to-") && n.len() > 3)
        })
        .collect();
    inboxes.sort();
    let owners: Vec<String> = inboxes
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy()[3..].to_string())
        .filter(|o| o != lead)
        .collect();
    let mut mail = Vec::new();
    for inbox in inboxes {
        let owner = inbox.file_name().unwrap().to_string_lossy()[3..].to_string();
        let mut files: Vec<PathBuf> = std::fs::read_dir(&inbox)
            .map_err(|e| Error::io(&inbox, e))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.is_file() && p.extension().is_some_and(|x| x == "md"))
            .collect();
        files.sort();
        for file in files {
            let name = file.file_name().unwrap().to_string_lossy().to_string();
            let kind = if owner == lead {
                reply_kind(&name, &owners)
            } else {
                Kind::Task {
                    agent: owner.clone(),
                    number: number(&name),
                }
            };
            let (text, modified) = read(&file)?;
            mail.push(Item {
                path: format!("to-{owner}/{name}"),
                kind,
                text,
                modified,
            });
        }
    }
    // Oldest first; a task before a reply written in the same second.
    mail.sort_by(|a, b| {
        let reply = |i: &Item| matches!(i.kind, Kind::Reply { .. });
        (a.modified, reply(a), &a.path).cmp(&(b.modified, reply(b), &b.path))
    });
    items.extend(mail);
    Ok(items)
}

// Which earlier task a reply answers: the same agent and number.
fn answers(items: &[Item], posted: &[Option<i64>], reply: &Item) -> Option<i64> {
    let Kind::Reply {
        agent,
        number: Some(n),
    } = &reply.kind
    else {
        return None;
    };
    items
        .iter()
        .zip(posted)
        .filter_map(|(item, id)| match (&item.kind, id) {
            (
                Kind::Task {
                    agent: a,
                    number: Some(m),
                },
                Some(id),
            ) if a == agent && m == n => Some(*id),
            _ => None,
        })
        .next_back()
}

pub struct Import<'a> {
    pub dir: &'a Path,
    pub project: &'a str,
    pub room: &'a str,
    pub lead: &'a str,
    pub keep_open: bool,
    pub dry_run: bool,
}

pub fn run(remote: Option<&Remote>, import: Import) -> Result<Vec<String>> {
    let items = scan(import.dir, import.lead)?;
    let tasks = items
        .iter()
        .filter(|i| matches!(i.kind, Kind::Task { .. }))
        .count();
    let replies = items
        .iter()
        .filter(|i| matches!(i.kind, Kind::Reply { .. }))
        .count();
    if items.is_empty() {
        return Err(Error::not_found(format!(
            "{} holds no README.md and no to-<agent>/ folder with Markdown files",
            import.dir.display()
        )));
    }
    if import.dry_run {
        let mut lines: Vec<String> = items
            .iter()
            .map(|i| match &i.kind {
                Kind::Readme => format!("roster\t{}", i.path),
                Kind::Task { agent, .. } => format!("task for @{agent}\t{}", i.path),
                Kind::Reply { agent, .. } => format!(
                    "reply of @{agent}{}\t{}",
                    if i.finished() { "" } else { " (no END)" },
                    i.path
                ),
            })
            .collect();
        lines.push(format!(
            "would import {tasks} tasks and {replies} replies into the room {} of {}",
            import.room, import.project
        ));
        return Ok(lines);
    }
    let remote = remote.ok_or_else(|| Error::invalid("importing needs an ag server"))?;
    remote.open_room(
        import.project,
        &NewRoom {
            name: import.room.to_string(),
            purpose: format!("Imported from the file mailroom {}", import.dir.display()),
            members: Vec::new(),
            as_name: None,
        },
    )?;
    let mut posted: Vec<Option<i64>> = Vec::with_capacity(items.len());
    for item in &items {
        let reply_to = answers(&items, &posted, item);
        let message = NewMessage {
            room: Some(import.room.to_string()),
            channel: reply_to.is_none().then(|| "general".to_string()),
            body: item.body(import.lead),
            reply_to,
            ..NewMessage::default()
        };
        let sent: Message = remote.mail_send(import.project, &message)?;
        posted.push(Some(sent.id));
    }
    let state = if import.keep_open {
        "left open".to_string()
    } else {
        remote.room_action(import.project, import.room, "archive")?;
        "archived".to_string()
    };
    Ok(vec![format!(
        "imported {tasks} tasks and {replies} replies into the room {} of {} ({state})",
        import.room, import.project
    )])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(dir: &Path, path: &str, text: &str) {
        let file = dir.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, text).unwrap();
    }

    #[test]
    fn a_mailroom_reads_as_tasks_then_their_replies() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        write(dir, "README.md", "# Roster\n");
        write(
            dir,
            "to-codex/003-review.md",
            "Review PR 71.\n## Done when\nverdict\n",
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
        write(
            dir,
            "to-claude/codex-003-review.md",
            "FAIL: two findings.\nEND\n",
        );
        write(dir, "to-claude/sonnet-2-001-doc.md", "Half done.\n");
        write(dir, "to-sonnet-2/001-doc.md", "Write the doc.\n");
        write(dir, "drafts/plan.md", "not mail\n");
        write(dir, "to-codex/notes.txt", "not markdown\n");

        let items = scan(dir, "claude").unwrap();
        let paths: Vec<&str> = items.iter().map(|i| i.path.as_str()).collect();
        assert_eq!(paths[0], "README.md");
        assert_eq!(items.len(), 5, "{paths:?}");
        assert!(
            !paths
                .iter()
                .any(|p| p.contains("drafts") || p.ends_with(".txt"))
        );
        let review = items
            .iter()
            .position(|i| i.path == "to-codex/003-review.md")
            .unwrap();
        let answer = items
            .iter()
            .position(|i| i.path == "to-claude/codex-003-review.md")
            .unwrap();
        assert!(review < answer, "{paths:?}");
        assert_eq!(
            items[answer].kind,
            Kind::Reply {
                agent: "codex".into(),
                number: Some(3)
            }
        );
        let sonnet = items
            .iter()
            .find(|i| i.path == "to-claude/sonnet-2-001-doc.md")
            .unwrap();
        assert_eq!(
            sonnet.kind,
            Kind::Reply {
                agent: "sonnet-2".into(),
                number: Some(1)
            }
        );
        assert!(items[answer].body("claude").starts_with(
            "Imported from the file mailroom: `to-claude/codex-003-review.md`, the reply of @codex to the lead (finished: it ends with END)."
        ));
        assert!(sonnet.body("claude").contains("not finished: no END line"));
        assert!(
            items[review]
                .body("claude")
                .contains("a task for @codex from the lead (@claude)")
        );

        // A reply finds the task with the same agent and number.
        let posted: Vec<Option<i64>> = (1..=items.len() as i64).map(Some).collect();
        assert_eq!(
            answers(&items, &posted, &items[answer]),
            Some(review as i64 + 1)
        );
        assert_eq!(answers(&items, &posted, &items[review]), None);
    }

    #[test]
    fn a_long_file_is_cut_with_a_note() {
        let item = Item {
            path: "to-codex/001-big.md".into(),
            kind: Kind::Task {
                agent: "codex".into(),
                number: Some(1),
            },
            text: "é".repeat(15_000),
            modified: std::time::SystemTime::UNIX_EPOCH,
        };
        let body = item.body("claude");
        assert!(body.len() < 20_000, "{}", body.len());
        assert!(body.ends_with("the file has 30000 bytes, the rest is in the file"));
    }

    #[test]
    fn a_dry_run_lists_what_it_would_import() {
        let tmp = tempfile::tempdir().unwrap();
        write(tmp.path(), "to-codex/001-a.md", "Do a.\n");
        let lines = run(
            None,
            Import {
                dir: tmp.path(),
                project: "demo",
                room: "old-crew",
                lead: "claude",
                keep_open: false,
                dry_run: true,
            },
        )
        .unwrap();
        assert_eq!(lines[0], "task for @codex\tto-codex/001-a.md");
        assert_eq!(
            lines[1],
            "would import 1 tasks and 0 replies into the room old-crew of demo"
        );
        let empty = tempfile::tempdir().unwrap();
        assert!(
            run(
                None,
                Import {
                    dir: empty.path(),
                    project: "demo",
                    room: "old-crew",
                    lead: "claude",
                    keep_open: false,
                    dry_run: true,
                },
            )
            .is_err()
        );
    }
}
