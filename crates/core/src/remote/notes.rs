// A person's notes, read and written through the server's API. The server
// answers with the notes of the person whose token comes with the call; an
// agent session's token is refused.

use super::{Remote, encode};
use crate::Result;
use crate::notes::diff::Piece;
use crate::notes::index::{Hit, Row};
use crate::notes::{Change, Note, check_name};
use crate::server::db::NoteProposal;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteWritten {
    pub name: String,
    pub revision: String,
    pub created: bool,
    pub changed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteRenamed {
    pub from: String,
    pub to: String,
}

/// A note a text referenced, as the server expanded it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExpandedNote {
    pub name: String,
    pub revision: String,
    pub referenced: String,
}

/// A text with its references expanded. `text` is the text and then every
/// envelope; `context` is the envelopes alone, after a line that tells an
/// agent what they are, or empty when the text referenced no note.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Expansion {
    pub text: String,
    pub context: String,
    pub notes: Vec<ExpandedNote>,
}

/// An agent's proposal: new text for a note it read at `base`, or with no
/// base a new note. The question waits in `project`'s approvals queue.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewNoteProposal {
    pub project: String,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base: Option<String>,
    pub reason: String,
}

/// A proposal as its person reads it: the note as it is now, whether it
/// changed since the agent read it, and the word diff from the note now to
/// the proposed text. An agent session reads its own proposal alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteProposalView {
    pub proposal: NoteProposal,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Note>,
    // The note changed since the agent read it, or a new note's name is
    // taken now: accepting replaces that text only when confirmed.
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub diff: Vec<Piece>,
}

/// How a person accepts a proposal: as proposed, or with their own `text`;
/// `confirm` replaces a note that changed since the agent read it.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct NoteAcceptance {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub confirm: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

fn note_path(name: &str) -> Result<String> {
    check_name(name)?;
    Ok(format!("/u/notes/{}", encode(name)))
}

impl Remote {
    // The person's notes, the last changed first, only those with `tag`
    // when one is given.
    pub fn notes(&self, tag: Option<&str>) -> Result<Vec<Row>> {
        #[derive(Deserialize)]
        struct Listed {
            notes: Vec<Row>,
        }
        let path = match tag {
            Some(tag) => format!("/u/notes?tag={}", encode(tag)),
            None => "/u/notes".to_string(),
        };
        Ok(self.get::<Listed>(&path)?.notes)
    }

    pub fn search_notes(&self, text: &str) -> Result<Vec<Hit>> {
        #[derive(Deserialize)]
        struct Found {
            hits: Vec<Hit>,
        }
        Ok(self
            .get::<Found>(&format!("/u/notes?q={}", encode(text)))?
            .hits)
    }

    // A note now, or as it was at a commit of its history.
    pub fn note(&self, name: &str, at: Option<&str>) -> Result<Note> {
        let mut path = note_path(name)?;
        if let Some(at) = at {
            path.push_str(&format!("?at={}", encode(at)));
        }
        self.get(&path)
    }

    // Writes a note whole. `base` is the revision the text was based on, or
    // "new" for a note that must not be there yet.
    pub fn put_note(&self, name: &str, text: &str, base: Option<&str>) -> Result<NoteWritten> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
        }
        self.send("PUT", &note_path(name)?, &Body { text, base })
    }

    pub fn remove_note(&self, name: &str) -> Result<NoteWritten> {
        self.call("DELETE", &note_path(name)?, None)
    }

    pub fn rename_note(&self, from: &str, to: &str) -> Result<NoteRenamed> {
        check_name(to)?;
        #[derive(Serialize)]
        struct Body<'a> {
            to: &'a str,
        }
        self.send(
            "POST",
            &format!("{}/rename", note_path(from)?),
            &Body { to },
        )
    }

    pub fn note_history(&self, name: &str) -> Result<Vec<Change>> {
        #[derive(Deserialize)]
        struct History {
            changes: Vec<Change>,
        }
        Ok(self
            .get::<History>(&format!("{}/history", note_path(name)?))?
            .changes)
    }

    pub fn restore_note(&self, name: &str, at: &str) -> Result<NoteWritten> {
        #[derive(Serialize)]
        struct Body<'a> {
            at: &'a str,
        }
        self.send(
            "POST",
            &format!("{}/restore", note_path(name)?),
            &Body { at },
        )
    }

    // Expands the references to notes in a text. From an agent's session
    // it also lets that session read the notes it referenced until the
    // session ends.
    pub fn expand_notes(&self, text: &str) -> Result<Expansion> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
        }
        self.send("POST", "/notes/expand", &Body { text })
    }

    // An agent session proposes new text for a note it read, or a new note.
    pub fn propose_note(&self, name: &str, proposal: &NewNoteProposal) -> Result<NoteProposal> {
        self.send("POST", &format!("{}/proposals", note_path(name)?), proposal)
    }

    // The proposals on the person's notes, the newest first: those that
    // wait, or every one with `all`.
    pub fn note_proposals(&self, all: bool) -> Result<Vec<NoteProposal>> {
        #[derive(Deserialize)]
        struct Listed {
            proposals: Vec<NoteProposal>,
        }
        let path = if all {
            "/u/note-proposals?all=true"
        } else {
            "/u/note-proposals"
        };
        Ok(self.get::<Listed>(path)?.proposals)
    }

    pub fn note_proposal(&self, id: i64) -> Result<NoteProposalView> {
        self.get(&format!("/u/note-proposals/{id}"))
    }

    // The proposal of a `note` question in the approvals queue.
    pub fn note_proposal_of(&self, approval: i64) -> Result<NoteProposalView> {
        self.get(&format!("/u/note-proposals/approval/{approval}"))
    }

    pub fn accept_note_proposal(&self, id: i64, how: &NoteAcceptance) -> Result<NoteProposal> {
        self.send("POST", &format!("/u/note-proposals/{id}/accept"), how)
    }

    pub fn decline_note_proposal(&self, id: i64, note: Option<&str>) -> Result<NoteProposal> {
        #[derive(Serialize)]
        struct Body<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            note: Option<&'a str>,
        }
        self.send(
            "POST",
            &format!("/u/note-proposals/{id}/decline"),
            &Body { note },
        )
    }
}
