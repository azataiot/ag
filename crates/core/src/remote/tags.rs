// Tags through the server's API: the vocabulary, which a person shapes,
// and the tags on docs and tasks. Names are normalized here first, so a
// path never carries a name the server would read another way.

use super::{Remote, doc_path, encode, scope_path};
use crate::Result;
use crate::server::db::{Tag, Tagged};
use crate::tags::normalize;
use serde::{Deserialize, Serialize};

// What a rename did, and how many docs now carry the new name.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagRenamed {
    pub from: String,
    pub to: String,
    pub merged: bool,
    pub docs: usize,
}

// A doc's tags after a change, and its revision.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocTagged {
    pub tags: Vec<String>,
    pub revision: String,
    pub changed: bool,
}

#[derive(Serialize)]
struct Change<'a> {
    add: &'a [String],
    remove: &'a [String],
}

fn tag_path(name: &str) -> Result<String> {
    Ok(format!("/tags/{}", encode(&normalize(name)?)))
}

impl Remote {
    pub fn tags(&self) -> Result<Vec<Tag>> {
        self.get("/tags")
    }

    pub fn add_tag(&self, name: &str, description: &str) -> Result<Tag> {
        self.send(
            "POST",
            "/tags",
            &serde_json::json!({"name": name, "description": description}),
        )
    }

    pub fn describe_tag(&self, name: &str, description: &str) -> Result<Tag> {
        self.send(
            "PUT",
            &tag_path(name)?,
            &serde_json::json!({"description": description}),
        )
    }

    pub fn alias_tag(&self, alias: &str, tag: &str) -> Result<Tag> {
        self.send(
            "POST",
            &format!("{}/aliases", tag_path(tag)?),
            &serde_json::json!({"alias": alias}),
        )
    }

    pub fn remove_alias(&self, alias: &str) -> Result<Tag> {
        let alias = encode(&normalize(alias)?);
        self.call("DELETE", &format!("/tags/{alias}/aliases/{alias}"), None)
    }

    pub fn rename_tag(&self, from: &str, to: &str) -> Result<TagRenamed> {
        self.send(
            "POST",
            &format!("{}/rename", tag_path(from)?),
            &serde_json::json!({"to": to}),
        )
    }

    pub fn retire_tag(&self, name: &str) -> Result<Tag> {
        self.send(
            "POST",
            &format!("{}/retire", tag_path(name)?),
            &serde_json::json!({}),
        )
    }

    // Puts tags on a doc and takes some off; only its `tags:` line changes.
    pub fn tag_doc(
        &self,
        project: Option<&str>,
        doc: &str,
        add: &[String],
        remove: &[String],
    ) -> Result<DocTagged> {
        let path = format!("{}/tags", doc_path(project, doc)?);
        self.send("PUT", &path, &Change { add, remove })
    }

    pub fn tag_task(
        &self,
        project: &str,
        id: i64,
        add: &[String],
        remove: &[String],
    ) -> Result<Tagged> {
        let path = format!("{}/tasks/{id}/tags", scope_path(Some(project))?);
        self.send("PUT", &path, &Change { add, remove })
    }
}
