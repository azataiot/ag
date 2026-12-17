// A person's notes, read and written through the server's API. The server
// answers with the notes of the person whose token comes with the call; an
// agent session's token is refused.

use super::{Remote, encode};
use crate::Result;
use crate::notes::index::{Hit, Row};
use crate::notes::{Change, Note, check_name};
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
}
