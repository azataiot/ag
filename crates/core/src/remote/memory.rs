// Agents' memory notes written through the server's API, so that a machine
// with no store keeps its agents' memory on the server. The answer is the
// server's own, which it builds from this type.

use super::{Remote, notes_path};
use crate::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NoteWritten {
    pub revision: String,
    pub created: bool,
    pub changed: bool,
}

impl Remote {
    // Writes one note whole. `base` is the revision the text was based on,
    // or "new" for a note that must not be there yet, so a note another
    // machine changed meanwhile is refused as a conflict, never overwritten.
    pub fn put_note(
        &self,
        project: Option<&str>,
        path: &str,
        text: &str,
        base: Option<&str>,
    ) -> Result<NoteWritten> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
        }
        self.send(
            "PUT",
            &notes_path(project, Some(path))?,
            &Body { text, base },
        )
    }
}
