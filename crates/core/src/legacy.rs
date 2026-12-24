//! Old stores, read and never written.
//!
//! Before docs lived on an ag server they lived in a git store: `~/.a3t`
//! (now moved to `~/.ag/store` by `ag migrate`), or the store behind a
//! checkout's `./a3t` link (now `./.ag`). The legacy reader shows the
//! docs, pages and sheets of such a store beside the server's, and always
//! apart from them: a legacy doc never fills in for a server doc of the same
//! name, and nothing here writes to the old store. Its search index lives in
//! the reader's own folder, outside the store.

use crate::docs::{self, Doc, Listed, Scope};
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

/// The `[legacy]` table of an ag server's `config.toml`.
pub const SECTION: &str = "legacy";
const STORES: &str = "stores";

/// One old store, mounted read-only under a short label.
#[derive(Debug, Clone)]
pub struct Store {
    pub label: String,
    pub home: Home,
}

/// A legacy doc and the scope it sits in.
#[derive(Debug)]
pub struct OldDoc {
    pub project: Option<String>,
    pub doc: Doc,
}

impl Store {
    fn new(label: String, root: PathBuf) -> Store {
        Store {
            label,
            home: Home { root },
        }
    }

    /// Where the page of a legacy doc is served.
    pub fn web_path(&self, project: Option<&str>, name: &str) -> String {
        match project {
            Some(p) => format!("/legacy/{}/p/{p}/docs/{name}", self.label),
            None => format!("/legacy/{}/u/docs/{name}", self.label),
        }
    }
}

/// The old stores an ag server mounts: `[legacy] stores` in the
/// `config.toml` of its data folder, a list of folders. A folder that is
/// not there, or that holds the data folder, is named in the second list
/// and left out.
pub fn configured(server_root: &Path) -> Result<(Vec<Store>, Vec<String>)> {
    let file = server_root.join("config.toml");
    let text = match std::fs::read_to_string(&file) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Default::default()),
        Err(e) => return Err(Error::io(&file, e)),
    };
    let table: toml::Table =
        toml::from_str(&text).map_err(|e| Error::invalid(format!("{}: {e}", file.display())))?;
    let Some(section) = table.get(SECTION) else {
        return Ok(Default::default());
    };
    let listed = section
        .get(STORES)
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            Error::invalid(format!(
                "{}: [{SECTION}] {STORES} must be a list of folders",
                file.display()
            ))
        })?;
    let mut folders = Vec::new();
    for value in listed {
        let raw = value.as_str().ok_or_else(|| {
            Error::invalid(format!(
                "{}: each of [{SECTION}] {STORES} must be a folder, such as \"~/.a3t\"",
                file.display()
            ))
        })?;
        folders.push(expand(raw)?);
    }
    let server = std::fs::canonicalize(server_root).unwrap_or_else(|_| server_root.into());
    Ok(mount(folders, Some(&server)))
}

/// The old stores of this machine: this machine's cache (`~/.ag/store`, or
/// `AG_HOME`), the store at the former place `~/.a3t` when it is still
/// there, and the store behind the `./.ag` or `./a3t` link of the checkout
/// `cwd` is in, when it is another one. Only folders that are there count.
pub fn on_this_machine(cwd: &Path) -> Result<Vec<Store>> {
    let mut folders = vec![Home::locate()?.root];
    if let Ok(user_home) = crate::home::user_home() {
        folders.push(user_home.join(crate::home::LEGACY_FOLDER));
    }
    if let Some(project) = crate::Project::find_optional(cwd)? {
        for name in [crate::init::LINK_NAME, crate::init::LEGACY_LINK_NAME] {
            let Ok(target) = std::fs::canonicalize(project.root.join(name)) else {
                continue;
            };
            // The link names the project's folder: projects/<name>.
            let store = target.parent().filter(|p| p.ends_with("projects"));
            if let Some(store) = store.and_then(Path::parent) {
                folders.push(store.to_path_buf());
            }
        }
    }
    let (stores, _) = mount(folders, None);
    Ok(stores)
}

// Each folder that is there becomes a store, once, with a label made from
// its name: `~/.a3t` is `a3t`. Two folders of one name get `-2`, `-3`.
fn mount(folders: Vec<PathBuf>, server: Option<&Path>) -> (Vec<Store>, Vec<String>) {
    let mut stores: Vec<Store> = Vec::new();
    let mut seen: Vec<PathBuf> = Vec::new();
    let mut problems = Vec::new();
    for folder in folders {
        let real = match std::fs::canonicalize(&folder) {
            Ok(real) if real.is_dir() => real,
            Ok(_) => {
                problems.push(format!("{} is not a folder", folder.display()));
                continue;
            }
            Err(e) => {
                problems.push(format!("{}: {e}", folder.display()));
                continue;
            }
        };
        if server.is_some_and(|s| s.starts_with(&real) || real.starts_with(s)) {
            problems.push(format!(
                "{} holds the server's data folder or sits in it, so it is not an old store",
                folder.display()
            ));
            continue;
        }
        if seen.contains(&real) {
            continue;
        }
        seen.push(real.clone());
        let base = real
            .file_name()
            .map(|n| n.to_string_lossy().trim_start_matches('.').to_string())
            .filter(|n| docs::check_part(n).is_ok())
            .unwrap_or_else(|| "store".to_string());
        let mut label = base.clone();
        let mut n = 2;
        while stores.iter().any(|s| s.label == label) {
            label = format!("{base}-{n}");
            n += 1;
        }
        stores.push(Store::new(label, real));
    }
    (stores, problems)
}

fn expand(raw: &str) -> Result<PathBuf> {
    match raw.strip_prefix("~/") {
        Some(rest) => Ok(crate::home::user_home()?.join(rest)),
        None if raw == "~" => crate::home::user_home(),
        None => Ok(PathBuf::from(raw)),
    }
}

/// One scope's docs in an old store, or with `None` the docs of every scope:
/// the user scope first, then each project.
pub fn docs(store: &Store, scope: Option<Scope>) -> Result<Listed<OldDoc>> {
    let scopes: Vec<Option<String>> = match scope {
        Some(Scope::User) => vec![None],
        Some(Scope::Project(p)) => vec![Some(p.to_string())],
        None => std::iter::once(None)
            .chain(docs::projects(&store.home)?.into_iter().map(Some))
            .collect(),
    };
    let mut out = Listed::default();
    for project in scopes {
        let scope = project.as_deref().map_or(Scope::User, Scope::Project);
        let listed = match docs::docs(&store.home, scope) {
            Ok(listed) => listed,
            // A project the old store does not have has no docs there.
            Err(e) if e.kind() == crate::ErrorKind::NotFound => continue,
            Err(e) => {
                out.unreadable.push(format!("{}: {e}", scope.label()));
                continue;
            }
        };
        out.unreadable.extend(listed.unreadable);
        out.items.extend(listed.items.into_iter().map(|doc| OldDoc {
            project: project.clone(),
            doc,
        }));
    }
    Ok(out)
}

/// A doc of an old store, by scope and name.
pub fn find(store: &Store, scope: Scope, name: &str) -> Result<Doc> {
    docs::find(&store.home, scope, name).map_err(|e| {
        if e.kind() == crate::ErrorKind::NotFound {
            Error::not_found(format!(
                "the old store {} has no doc {name:?} in {}",
                store.label,
                scope.label()
            ))
        } else {
            e
        }
    })
}

/// The first old store that has the doc, for a message that says where a
/// name lives when the server lacks it. It never stands in for the server's
/// doc.
pub fn find_anywhere<'a>(
    stores: &'a [Store],
    scope: Scope,
    name: &str,
) -> Option<(&'a Store, Doc)> {
    stores
        .iter()
        .find_map(|s| docs::find(&s.home, scope, name).ok().map(|d| (s, d)))
}

/// Copies one legacy doc's folder into `target` (an ag server's data
/// folder), for the web view's Import button, and returns the path of the
/// new doc's text. The old copy stays as it is. A doc the server already has,
/// or a project the server lacks, is refused; nothing is written then. The
/// caller records the write.
pub fn copy_doc(store: &Store, target: &Home, scope: Scope, name: &str) -> Result<PathBuf> {
    let old = find(store, scope, name)?;
    let folder = old
        .path
        .parent()
        .filter(|_| old.path.file_name().is_some_and(|n| n == "index.md"))
        .ok_or_else(|| Error::invalid(format!("{name} is not a doc folder")))?
        .to_path_buf();
    match docs::find(target, scope, name) {
        Ok(_) => {
            return Err(Error::conflict(format!(
                "the server already has a doc {name:?} in {}, so the old copy is not imported over it",
                scope.label()
            )));
        }
        Err(e) if e.kind() == crate::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let docs_dir = docs::docs_dir(target, scope).map_err(|e| {
        if e.kind() == crate::ErrorKind::NotFound {
            Error::not_found(format!(
                "the server has no project {}: make it first, then import",
                scope.label()
            ))
        } else {
            e
        }
    })?;
    let (_, stored) = docs::stored_names(&store.home, &old);
    let to = docs_dir.join(&stored);
    let mut files = Vec::new();
    collect_files(&folder, Path::new(""), &mut files)?;
    for rel in &files {
        let from = folder.join(rel);
        let dest = to.join(rel);
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| Error::io(parent, e))?;
            if docs::is_link(parent) {
                return Err(Error::conflict(format!(
                    "{} is a link: import does not write through it",
                    parent.display()
                )));
            }
        }
        let mut bytes = std::fs::read(&from).map_err(|e| Error::io(&from, e))?;
        if rel == Path::new(docs::INDEX)
            && let Ok(text) = std::str::from_utf8(&bytes)
            && let Some(text) = crate::server::statuses::migration(&store.home, &old, text)?.text
        {
            bytes = text.into_bytes();
        }
        crate::fs_util::write_atomic(&dest, &bytes, None, true)?;
    }
    Ok(to.join("index.md"))
}

// Every plain file under `dir`, by path relative to it. Links are skipped,
// so a copy never reads outside the old store.
fn collect_files(dir: &Path, rel: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    let here = dir.join(rel);
    for entry in std::fs::read_dir(&here).map_err(|e| Error::io(&here, e))? {
        let entry = entry.map_err(|e| Error::io(&here, e))?;
        let kind = entry.file_type().map_err(|e| Error::io(&here, e))?;
        let next = rel.join(entry.file_name());
        if kind.is_dir() {
            collect_files(dir, &next, out)?;
        } else if kind.is_file() {
            out.push(next);
        }
    }
    out.sort();
    Ok(())
}

/// A search over an old store, with its index kept in `index_dir`, never in
/// the store.
pub fn search(
    store: &Store,
    index_dir: &Path,
    text: &str,
    limit: usize,
    filter: &crate::search::Filter,
) -> Result<Vec<crate::search::Hit>> {
    let index = index_dir.join(format!("{}.sqlite", store.label));
    let mut hits = crate::search::search_outside(&store.home, &index, text, limit, filter)?;
    for hit in &mut hits {
        hit.url = store.web_path(hit.project.as_deref(), &hit.name);
    }
    Ok(hits)
}

/// Where an ag server keeps the indexes of the old stores it mounts: inside
/// `.git`, so no history ever holds them.
pub fn index_dir(server_root: &Path) -> PathBuf {
    server_root.join(".git").join("ag-legacy")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn a_configured_store_is_read_and_never_written() {
        let tmp = tempfile::tempdir().unwrap();
        let old = tmp.path().join(".a3t");
        write(
            &old.join("projects/alpha/docs/plan/index.md"),
            "---\ntitle: The plan\ntype: bugfix\nstatus: implementing\n---\nwalrus\n",
        );
        write(&old.join("user/docs/notes/index.md"), "walrus notes\n");
        let server = tmp.path().join("server");
        write(
            &server.join("config.toml"),
            &format!(
                "machine = \"server\"\n\n[legacy]\nstores = [{:?}, {:?}]\n",
                old.display(),
                tmp.path().join("missing").display()
            ),
        );
        let before = listing(&old);
        let (stores, problems) = configured(&server).unwrap();
        assert_eq!(stores.len(), 1);
        assert_eq!(stores[0].label, "a3t");
        assert_eq!(problems.len(), 1, "{problems:?}");
        let all = docs(&stores[0], None).unwrap();
        let names: Vec<_> = all
            .items
            .iter()
            .map(|d| (d.project.clone(), d.doc.name.clone()))
            .collect();
        assert_eq!(
            names,
            vec![
                (None, "notes".into()),
                (Some("alpha".into()), "plan".into())
            ]
        );
        let doc = find(&stores[0], Scope::Project("alpha"), "plan").unwrap();
        assert_eq!(doc.title(), "The plan");
        assert!(find(&stores[0], Scope::Project("alpha"), "other").is_err());
        let hits = search(
            &stores[0],
            &index_dir(&server),
            "walrus",
            10,
            &crate::search::Filter::default(),
        )
        .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(
            hits.iter()
                .any(|h| h.url == "/legacy/a3t/p/alpha/docs/plan")
        );
        assert!(hits.iter().any(|h| h.url == "/legacy/a3t/u/docs/notes"));
        assert_eq!(listing(&old), before, "the old store is never written");
        assert!(index_dir(&server).join("a3t.sqlite").is_file());

        // Import copies the folder; the server's doc is never overwritten.
        let target = Home {
            root: server.clone(),
        };
        let refused = copy_doc(&stores[0], &target, Scope::Project("alpha"), "plan");
        assert!(refused.unwrap_err().to_string().contains("no project"));
        std::fs::create_dir_all(server.join("projects/alpha")).unwrap();
        write(&old.join("projects/alpha/docs/plan/pic.png"), "png");
        let before = listing(&old);
        let made = copy_doc(&stores[0], &target, Scope::Project("alpha"), "plan").unwrap();
        assert_eq!(made, server.join("projects/alpha/docs/plan/index.md"));
        assert_eq!(
            std::fs::read_to_string(&made).unwrap(),
            "---\ntitle: The plan\ntype: plan\nwork: in_progress\n_status: implementing\n---\nwalrus\n"
        );
        assert!(server.join("projects/alpha/docs/plan/pic.png").is_file());
        let again = copy_doc(&stores[0], &target, Scope::Project("alpha"), "plan");
        assert!(again.unwrap_err().to_string().contains("already has"));
        assert_eq!(listing(&old), before, "the old store is never written");
    }

    #[test]
    fn a_store_that_holds_the_server_is_refused() {
        let tmp = tempfile::tempdir().unwrap();
        let server = tmp.path().join("server");
        write(
            &server.join("config.toml"),
            &format!("[legacy]\nstores = [{:?}]\n", tmp.path().display()),
        );
        let (stores, problems) = configured(&server).unwrap();
        assert!(stores.is_empty());
        assert!(problems[0].contains("data folder"), "{problems:?}");
    }

    fn listing(root: &Path) -> Vec<String> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    out.push(format!(
                        "{} {}",
                        path.display(),
                        std::fs::read_to_string(&path).unwrap_or_default()
                    ));
                }
            }
        }
        out.sort();
        out
    }
}
