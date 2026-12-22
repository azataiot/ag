// Agents' memory files written through the server's API, so that a machine
// with no store keeps its agents' memory on the server. The answer is the
// server's own, which it builds from this type.

use super::{Remote, encode, memory_path};
use crate::Result;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemoryWritten {
    pub revision: String,
    pub created: bool,
    pub changed: bool,
}

impl Remote {
    // Writes one memory file whole. `base` is the revision the text was based on,
    // or "new" for a memory file that must not be there yet, so a memory file another
    // machine changed meanwhile is refused as a conflict, never overwritten.
    pub fn put_memory_file(
        &self,
        project: Option<&str>,
        path: &str,
        text: &str,
        base: Option<&str>,
    ) -> Result<MemoryWritten> {
        #[derive(Serialize)]
        struct Body<'a> {
            text: &'a str,
            #[serde(skip_serializing_if = "Option::is_none")]
            base: Option<&'a str>,
        }
        self.send(
            "PUT",
            &memory_path(project, Some(path))?,
            &Body { text, base },
        )
    }

    // Deletes one memory file at the revision `base`. One that changed since is
    // refused as a conflict, and the server's history keeps the text.
    pub fn delete_memory_file(&self, project: Option<&str>, path: &str, base: &str) -> Result<()> {
        let path = memory_path(project, Some(path))?;
        let _: Option<serde_json::Value> =
            self.call("DELETE", &format!("{path}?base={}", encode(base)), None)?;
        Ok(())
    }
}
