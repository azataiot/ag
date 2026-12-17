// The server's history: after each write, git records the changed files in
// one commit whose author is who made the change. The repo has no remote;
// it answers "who changed this, and when" and keeps old versions for the
// review rounds that compare them.

use super::actor::Actor;
use crate::{Result, git};
use std::path::Path;
use std::sync::Mutex;

// One commit at a time in this process. Another process that commits in the
// same folder meets git's own index lock and fails, as it should.
static TURN: Mutex<()> = Mutex::new(());

pub enum Author<'a> {
    // The server itself, for its own changes such as init and import.
    Server,
    Actor(&'a Actor),
    // A person who accepted what an agent proposed, such as a change to
    // their note: "claude, started by Ana, on dev, accepted by Ana".
    Accepted { proposer: &'a str, by: &'a Actor },
}

impl Author<'_> {
    fn name(&self) -> String {
        match self {
            Author::Server => "ag server".to_string(),
            Author::Actor(actor) => actor.to_string(),
            Author::Accepted { proposer, by } => {
                format!("{}, accepted by {}", one_line(proposer), by.person)
            }
        }
    }

    fn trailers(&self) -> String {
        match self {
            Author::Server => String::new(),
            Author::Actor(actor) => {
                let mut lines = format!("\n\nPerson: {}", actor.person);
                if let Some(seat) = &actor.agent {
                    lines.push_str(&format!(
                        "\nAgent: {}\nMachine: {}\nSession: {}",
                        seat.name, seat.machine, seat.session
                    ));
                }
                lines
            }
            Author::Accepted { proposer, by } => format!(
                "\n\nPerson: {}\nProposed-by: {}",
                by.person,
                one_line(proposer)
            ),
        }
    }
}

// Commits every change in the folder, and returns the commit's id, or None
// when nothing changed.
pub fn commit(root: &Path, author: &Author, subject: &str) -> Result<Option<String>> {
    let _turn = TURN.lock().unwrap_or_else(|e| e.into_inner());
    git::run(root, &["add", "--all"])?;
    if git::succeeds(root, &["diff", "--cached", "--quiet"]) && git::head_exists(root)? {
        return Ok(None);
    }
    let name = author.name();
    let message = format!("{}{}", one_line(subject), author.trailers());
    let env = [
        ("GIT_AUTHOR_NAME", name.as_str()),
        ("GIT_AUTHOR_EMAIL", "ag@server"),
        ("GIT_COMMITTER_NAME", "ag server"),
        ("GIT_COMMITTER_EMAIL", "ag@server"),
    ];
    git::run_with(
        root,
        &[
            "-c",
            "commit.gpgSign=false",
            "-c",
            "core.hooksPath=/dev/null",
            "commit",
            "--quiet",
            "--allow-empty",
            "--no-verify",
            "-m",
            &message,
        ],
        &env,
    )?;
    git::head_id(root)
}

// A subject is one line: a path or a name that holds a line break cannot add
// lines that read as trailers.
fn one_line(subject: &str) -> String {
    subject
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::actor::AgentSeat;

    #[test]
    fn a_commit_names_the_chain() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        git::run(root, &["init", "--quiet"]).unwrap();
        let first = commit(root, &Author::Server, "init").unwrap();
        assert!(first.is_some());
        assert_eq!(commit(root, &Author::Server, "again").unwrap(), None);
        std::fs::write(root.join("note.md"), "hi").unwrap();
        let actor = Actor {
            person_id: 1,
            person: "Ana".into(),
            agent: Some(AgentSeat {
                name: "claude".into(),
                machine: "dev".into(),
                session: "s-1".into(),
                harness_session: None,
            }),
        };
        let id = commit(root, &Author::Actor(&actor), "edit note\nForged: yes")
            .unwrap()
            .unwrap();
        let body = git::run(root, &["log", "-1", "--format=%an%n%B", &id]).unwrap();
        assert!(body.starts_with("claude, started by Ana, on dev\nedit note Forged: yes"));
        assert!(body.contains("Session: s-1"));

        std::fs::write(root.join("note.md"), "hello").unwrap();
        let ana = Actor {
            agent: None,
            ..actor.clone()
        };
        let accepted = Author::Accepted {
            proposer: &actor.to_string(),
            by: &ana,
        };
        let id = commit(root, &accepted, "note.accept").unwrap().unwrap();
        let body = git::run(root, &["log", "-1", "--format=%an%n%B", &id]).unwrap();
        assert!(body.starts_with("claude, started by Ana, on dev, accepted by Ana\n"));
        assert!(body.contains("Proposed-by: claude, started by Ana, on dev"));
    }
}
