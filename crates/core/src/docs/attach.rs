// Puts files into a doc's folder beside its index.md, as the ag server does
// for an agent on another machine: the images, HTML views and small data
// that the doc's text links. A doc's text reaches the server through
// `ag docs put` and `write_doc`; these files reach it here, so a link such
// as `![map](maps/o1.png)` shows on the doc's page.
//
// Each file is written whole and replaces one of the same path. Paths are
// checked part by part before anything is written, so no file lands outside
// the folder, on a symlink, or over a name that ag owns.

use super::{
    Doc, INDEX, Scope, TOOL_FOLDERS, case_twin, check_part, entry_names, find, is_link, is_reserved,
};
use crate::{Error, ErrorKind, Home, Result};
use std::path::Path;

/// One file for a doc's folder: its path there, with `/` between parts, and
/// its bytes. It travels to the server as a page's files do.
pub type AttachFile = crate::pages::PageFile;

/// The most bytes one attach may carry, all its files together.
pub const ATTACH_LIMIT: u64 = 25 * 1024 * 1024;

#[derive(Debug)]
pub struct Attached {
    pub doc: Doc,
    pub files: Vec<AttachedFile>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachedFile {
    pub path: String,
    pub bytes: u64,
    // False when the folder already held these very bytes.
    pub changed: bool,
}

/// Whether `path` may name a file of a doc's folder: plain parts between
/// `/`, none hidden, not `index.md`, `comments/` or `provenance/`, and no
/// tool folder such as `node_modules`.
pub fn check_file_path(path: &str) -> Result<()> {
    let plain = !path.is_empty() && path.split('/').all(|part| check_part(part).is_ok());
    if !plain {
        return Err(Error::invalid(format!(
            "{path:?} cannot be a doc's file: use letters, digits, `.`, `_` and `-` between `/`, with no part starting with `.`"
        )));
    }
    let first = path.split('/').next().unwrap_or(path);
    if is_reserved(first) {
        return Err(Error::invalid(format!(
            "{path:?} is ag's own: index.md is the doc's text, and comments/ and provenance/ hold its comments and records"
        )));
    }
    if let Some(tool) = path.split('/').find(|part| TOOL_FOLDERS.contains(part)) {
        return Err(Error::invalid(format!(
            "{path:?} is inside {tool}/, which a doc's page never serves"
        )));
    }
    Ok(())
}

pub fn attach(home: &Home, scope: Scope, name: &str, files: &[AttachFile]) -> Result<Attached> {
    check_part(name)?;
    let doc = find(home, scope, name).map_err(|e| {
        if e.kind() == ErrorKind::NotFound {
            Error::not_found(format!(
                "there is no doc {name}: write its text first with `ag docs put` or write_doc"
            ))
        } else {
            e
        }
    })?;
    let dir = doc.dir().to_path_buf();
    if doc.path.file_name().and_then(|n| n.to_str()) != Some(INDEX) {
        return Err(Error::invalid(format!(
            "{name} is a single file, not a folder: run `ag server fold` where the server runs, then attach again"
        )));
    }
    if is_link(&doc.path) || is_link(&dir) {
        return Err(Error::permission(format!(
            "{} is a symlink, which the server does not write through",
            dir.display()
        )));
    }
    if files.is_empty() {
        return Err(Error::invalid("no file to attach"));
    }
    let total: u64 = files.iter().map(|f| f.bytes.len() as u64).sum();
    if total > ATTACH_LIMIT {
        return Err(Error::invalid(format!(
            "these files hold {total} bytes, more than the {} MiB one attach takes: send them in several",
            ATTACH_LIMIT / 1024 / 1024
        )));
    }
    let mut seen: Vec<&str> = Vec::new();
    for file in files {
        check_file_path(&file.path)?;
        case_twin(&file.path, seen.iter().copied())?;
        if seen.contains(&file.path.as_str()) {
            return Err(Error::invalid(format!("{:?} is sent twice", file.path)));
        }
        seen.push(&file.path);
        check_target(&dir, &file.path)?;
    }
    let mut written = Vec::new();
    for file in files {
        let target = dir.join(&file.path);
        let same = std::fs::read(&target).is_ok_and(|old| old == file.bytes);
        if !same {
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            }
            crate::fs_util::write_atomic(&target, &file.bytes, None, true)?;
        }
        written.push(AttachedFile {
            path: file.path.clone(),
            bytes: file.bytes.len() as u64,
            changed: !same,
        });
    }
    Ok(Attached {
        doc,
        files: written,
    })
}

// Walks `rel` from the doc's folder: no part may be a symlink or differ
// from an entry there only in case, each folder on the way must be one,
// and the file itself must not be a folder.
fn check_target(dir: &Path, rel: &str) -> Result<()> {
    let parts: Vec<&str> = rel.split('/').collect();
    let mut at = dir.to_path_buf();
    for (i, part) in parts.iter().enumerate() {
        let names = entry_names(&at)?;
        case_twin(part, names.iter().map(String::as_str))
            .map_err(|e| Error::invalid(format!("{rel}: {e}")))?;
        at.push(part);
        let meta = match std::fs::symlink_metadata(&at) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(Error::io(&at, e)),
        };
        if meta.file_type().is_symlink() {
            return Err(Error::permission(format!(
                "{rel}: {part} is a symlink, which the server does not write through"
            )));
        }
        let last = i + 1 == parts.len();
        if last && meta.is_dir() {
            return Err(Error::invalid(format!("{rel} is a folder in the doc")));
        }
        if !last && !meta.is_dir() {
            return Err(Error::invalid(format!(
                "{rel}: {part} is a file in the doc, not a folder"
            )));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::docs::{Base, put};

    fn home() -> (tempfile::TempDir, Home) {
        let tmp = tempfile::tempdir().unwrap();
        let home = Home {
            root: tmp.path().to_path_buf(),
        };
        std::fs::create_dir_all(home.project("demo").join("docs")).unwrap();
        (tmp, home)
    }

    fn file(path: &str, bytes: &[u8]) -> AttachFile {
        AttachFile {
            path: path.to_string(),
            bytes: bytes.to_vec(),
        }
    }

    #[test]
    fn files_land_beside_the_docs_text_and_replace_their_old_bytes() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        put(&home, scope, "plan", "![map](maps/o1.png)\n", Base::New).unwrap();
        let first = attach(
            &home,
            scope,
            "plan",
            &[file("maps/o1.png", b"PNG1"), file("data.csv", b"a,b\n")],
        )
        .unwrap();
        assert!(first.files.iter().all(|f| f.changed));
        let folder = home.project("demo").join("docs/plan");
        assert_eq!(std::fs::read(folder.join("maps/o1.png")).unwrap(), b"PNG1");
        assert_eq!(
            std::fs::read_to_string(folder.join("index.md")).unwrap(),
            "![map](maps/o1.png)\n"
        );
        let again = attach(
            &home,
            scope,
            "plan",
            &[file("maps/o1.png", b"PNG2"), file("data.csv", b"a,b\n")],
        )
        .unwrap();
        assert_eq!(
            again
                .files
                .iter()
                .map(|f| (f.path.as_str(), f.changed))
                .collect::<Vec<_>>(),
            vec![("maps/o1.png", true), ("data.csv", false)]
        );
        assert_eq!(std::fs::read(folder.join("maps/o1.png")).unwrap(), b"PNG2");
        let user = {
            put(&home, Scope::User, "notes", "x", Base::New).unwrap();
            attach(&home, Scope::User, "notes", &[file("p.png", b"P")]).unwrap()
        };
        assert!(user.files[0].changed);
    }

    #[test]
    fn a_file_never_lands_outside_the_folder_or_over_ags_own_names() {
        let (_tmp, home) = home();
        let scope = Scope::Project("demo");
        put(&home, scope, "plan", "# Plan\n", Base::New).unwrap();
        for bad in [
            "index.md",
            "INDEX.md",
            "comments/c-1.json",
            "provenance/x.json",
            "../other/x.png",
            "a/../../x.png",
            "/etc/passwd",
            ".hidden.png",
            "sub/.git/config",
            "node_modules/x.js",
            "",
            "a//b.png",
            "sp ace.png",
        ] {
            let err = attach(&home, scope, "plan", &[file(bad, b"x")]).unwrap_err();
            assert_eq!(err.kind(), ErrorKind::Invalid, "{bad}: {err}");
        }
        let missing = attach(&home, scope, "nope", &[file("a.png", b"x")]).unwrap_err();
        assert_eq!(missing.kind(), ErrorKind::NotFound);
        assert!(missing.to_string().contains("ag docs put"), "{missing}");
        let none = attach(&home, scope, "plan", &[]).unwrap_err();
        assert_eq!(none.kind(), ErrorKind::Invalid);
        let twice = attach(
            &home,
            scope,
            "plan",
            &[file("a.png", b"1"), file("a.png", b"2")],
        )
        .unwrap_err();
        assert!(twice.to_string().contains("twice"), "{twice}");
        let big = vec![0u8; ATTACH_LIMIT as usize + 1];
        let over = attach(&home, scope, "plan", &[file("big.bin", &big)]).unwrap_err();
        assert!(over.to_string().contains("MiB"), "{over}");
        assert!(!home.project("demo").join("docs/plan/big.bin").exists());
    }

    #[test]
    fn a_file_does_not_go_through_a_symlink_or_trip_over_a_case_twin() {
        let (tmp, home) = home();
        let scope = Scope::Project("demo");
        put(&home, scope, "plan", "# Plan\n", Base::New).unwrap();
        let folder = home.project("demo").join("docs/plan");
        std::fs::write(folder.join("Map.png"), b"old").unwrap();
        let twin = attach(&home, scope, "plan", &[file("map.png", b"new")]).unwrap_err();
        assert!(twin.to_string().contains("only in case"), "{twin}");
        let outside = tmp.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&outside, folder.join("out")).unwrap();
            let through = attach(&home, scope, "plan", &[file("out/x.png", b"x")]).unwrap_err();
            assert_eq!(through.kind(), ErrorKind::Permission);
            assert!(!outside.join("x.png").exists());
        }
        std::fs::write(folder.join("flat"), b"f").unwrap();
        let under_file = attach(&home, scope, "plan", &[file("flat/x.png", b"x")]).unwrap_err();
        assert!(
            under_file.to_string().contains("not a folder"),
            "{under_file}"
        );
        // Nothing of a refused attach is written, even its good files.
        let mixed = attach(
            &home,
            scope,
            "plan",
            &[file("good.png", b"g"), file("index.md", b"x")],
        );
        assert!(mixed.is_err());
        assert!(!folder.join("good.png").exists());
    }
}
