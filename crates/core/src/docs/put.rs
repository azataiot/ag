// Writes a doc's whole text, as the ag server does for a client that edits
// a doc away from the store. A writer names the revision it read, so two
// writers who started from the same text cannot both win: the second one
// is told that the doc changed and reads it again.

use super::{Doc, INDEX, Scope, check_part, docs_dir, find, is_link, real_dir, write_atomic};
use crate::{Error, ErrorKind, Home, Result};
use sha2::{Digest, Sha256};

// A doc's revision: the SHA-256 of its text, so a client can name what it
// read without the server keeping a counter.
pub fn revision(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Base<'a> {
    // The doc must not exist yet.
    New,
    // The doc must still have this revision.
    Revision(&'a str),
    // Write whatever is there.
    Any,
}

impl Base<'_> {
    // Whether a write with this base goes over a doc that has this text.
    pub fn allows(&self, current: &str) -> bool {
        match self {
            Base::New => false,
            Base::Revision(want) => *want == revision(current),
            Base::Any => true,
        }
    }
}

#[derive(Debug)]
pub struct Put {
    pub doc: Doc,
    pub created: bool,
    pub revision: String,
    // False when the text was already the doc's, so nothing was written.
    pub changed: bool,
}

pub fn put(home: &Home, scope: Scope, name: &str, text: &str, base: Base) -> Result<Put> {
    check_part(name)?;
    let existing = match find(home, scope, name) {
        Ok(doc) => Some(doc),
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let new_revision = revision(text);
    let Some(doc) = existing else {
        super::status::check(name, text, None)?;
        if let Base::Revision(_) = base {
            return Err(Error::conflict(format!(
                "{name} is not there any more: read it again"
            )));
        }
        let dir = docs_dir(home, scope)?;
        if dir.exists() && !real_dir(&dir)? {
            return Err(Error::new(format!("{} is not a folder", dir.display())));
        }
        let folder = dir.join(name);
        std::fs::create_dir_all(&folder).map_err(|e| Error::io(&folder, e))?;
        let path = folder.join(INDEX);
        write_atomic(&path, text)?;
        let doc = find(home, scope, name)?;
        return Ok(Put {
            doc,
            created: true,
            revision: new_revision,
            changed: true,
        });
    };
    if is_link(&doc.path) || is_link(doc.dir()) {
        return Err(Error::permission(format!(
            "{} is a symlink, which the server does not write through",
            doc.path.display()
        )));
    }
    let current = super::read(&doc)?;
    let current_revision = revision(&current);
    match base {
        Base::New => {
            return Err(Error::conflict(format!("{name} is there already")));
        }
        Base::Revision(want) if want != current_revision => {
            return Err(Error::conflict(format!(
                "{name} changed since you read it: read it again"
            )));
        }
        _ => {}
    }
    super::status::check(name, text, Some(&current))?;
    if current == text {
        return Ok(Put {
            doc,
            created: false,
            revision: current_revision,
            changed: false,
        });
    }
    write_atomic(&doc.path, text)?;
    let doc = find(home, scope, name)?;
    Ok(Put {
        doc,
        created: false,
        revision: new_revision,
        changed: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> (tempfile::TempDir, Home) {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home {
            root: tmp.path().to_path_buf(),
        };
        std::fs::create_dir_all(home.project("demo").join("docs")).unwrap();
        (tmp, home)
    }

    #[test]
    fn a_writer_names_the_revision_it_read() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        let first = put(&home, scope, "plan", "# Plan\n", Base::New).unwrap();
        assert!(first.created && first.changed);
        assert_eq!(first.revision, revision("# Plan\n"));
        let again = put(&home, scope, "plan", "# Plan\n", Base::New).unwrap_err();
        assert_eq!(again.kind(), ErrorKind::Conflict);
        let second = put(
            &home,
            scope,
            "plan",
            "# Plan\n\nMore.\n",
            Base::Revision(&first.revision),
        )
        .unwrap();
        assert!(!second.created && second.changed);
        let stale = put(
            &home,
            scope,
            "plan",
            "# Old\n",
            Base::Revision(&first.revision),
        )
        .unwrap_err();
        assert_eq!(stale.kind(), ErrorKind::Conflict);
        let same = put(&home, scope, "plan", "# Plan\n\nMore.\n", Base::Any).unwrap();
        assert!(!same.changed);
        assert_eq!(
            std::fs::read_to_string(home.project("demo").join("docs/plan/index.md")).unwrap(),
            "# Plan\n\nMore.\n"
        );
    }

    #[test]
    fn a_doc_needs_a_project_that_is_there() {
        let (_tmp, home) = home();
        let err = put(&home, Scope::Project("other"), "plan", "x", Base::Any).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::NotFound);
        let user = put(&home, Scope::User, "notes", "x", Base::Any).unwrap();
        assert!(user.created);
    }
}
