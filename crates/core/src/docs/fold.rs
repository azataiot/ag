use super::{
    COMMENTS, INDEX, PROVENANCE, Scope, check_part, doc_files, docs_dir, entry_names, projects,
    real_dir,
};
use crate::{Error, Home, Result};
use std::path::Path;

// The scopes of the store: the user scope, then each project.
fn scopes(home: &Home) -> Result<Vec<Option<String>>> {
    let mut out = vec![None];
    out.extend(projects(home)?.into_iter().map(Some));
    Ok(out)
}

fn scope_of(project: &Option<String>) -> Scope<'_> {
    project.as_deref().map_or(Scope::User, Scope::Project)
}

fn store_rel(home: &Home, path: &Path) -> String {
    path.strip_prefix(&home.root)
        .unwrap_or(path)
        .display()
        .to_string()
}

// A `<name>.md` file directly in a docs folder is left from before every doc
// was a folder. It is no doc: no list shows it, and `ag docs fold` moves it.
pub fn flat_docs(home: &Home, scope: Scope) -> Result<Vec<String>> {
    let dir = docs_dir(home, scope)?;
    if !real_dir(&dir)? {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let names = entry_names(&dir)?;
    for name in &names {
        let path = dir.join(name);
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            continue;
        };
        // A comment log or record folder that a fold left behind, with no
        // flat doc that it belongs to. A folder with its own `index.md` is a
        // doc whose name only ends the same way.
        let leftover = [".comments", ".provenance"].iter().any(|suffix| {
            name.strip_suffix(suffix)
                .is_some_and(|doc| !names.contains(&format!("{doc}.md")))
        }) && !path.join("index.md").is_file();
        if name.ends_with(".md") && meta.is_file() || leftover && meta.is_dir() {
            out.push(store_rel(home, &path));
        }
    }
    out.sort();
    Ok(out)
}

// One flat doc and the folders that belong to it.
struct Flat {
    name: String,
    comments: bool,
    provenance: bool,
}

// Turns each flat doc of the store into a folder: `<name>.md` becomes
// `<name>/index.md`, and `<name>.comments/` and `<name>.provenance/` move
// into it. Every target is checked before the first move. Each scope gets
// one commit, which moves what git holds and leaves a local edit to the
// next sync and its screen.
// The fold, with the commit of each scope's moves left to `commit`: the
// server records every move in its history, as itself.
pub fn fold_with(home: &Home, commit: &dyn Fn(&str) -> Result<()>) -> Result<Vec<String>> {
    let _turn = super::take_turn(&home.root)?;
    let in_git = home.root.join(".git").exists();
    if in_git && !crate::git::succeeds(&home.root, &["diff", "--cached", "--quiet"]) {
        return Err(Error::new(
            "the folder has staged changes: commit or unstage them first, then fold",
        ));
    }
    let mut plan = Vec::new();
    let mut blocked = Vec::new();
    for project in scopes(home)? {
        let dir = docs_dir(home, scope_of(&project))?;
        if !real_dir(&dir)? {
            continue;
        }
        let names = entry_names(&dir)?;
        let mut flats = Vec::new();
        for file in &names {
            let Some(name) = file.strip_suffix(".md") else {
                continue;
            };
            let path = dir.join(file);
            if !std::fs::symlink_metadata(&path).is_ok_and(|m| m.is_file()) {
                continue;
            }
            check_part(name).map_err(|_| {
                Error::new(format!(
                    "{} has a name that cannot be a doc folder: rename it, then fold",
                    store_rel(home, &path)
                ))
            })?;
            let own = [
                format!("{name}.md"),
                format!("{name}.comments"),
                format!("{name}.provenance"),
            ];
            if let Some(taken) = names
                .iter()
                .find(|n| !own.contains(n) && n.eq_ignore_ascii_case(name))
            {
                blocked.push(store_rel(home, &dir.join(taken)));
                continue;
            }
            let is_dir = |suffix: &str| {
                std::fs::symlink_metadata(dir.join(format!("{name}.{suffix}")))
                    .is_ok_and(|m| m.is_dir())
            };
            flats.push(Flat {
                name: name.to_string(),
                comments: is_dir("comments"),
                provenance: is_dir("provenance"),
            });
        }
        if !flats.is_empty() {
            plan.push((project, dir, flats));
        }
    }
    if !blocked.is_empty() {
        return Err(Error::new(format!(
            "nothing was moved: these names are taken, so a flat doc cannot become a folder there. Rename one side, then fold again: {}",
            blocked.join(", ")
        )));
    }
    if plan.is_empty() {
        return Ok(vec!["no flat docs: every doc is a folder".to_string()]);
    }
    let mut report = Vec::new();
    for (project, dir, flats) in plan {
        let scope = scope_of(&project);
        let before = doc_files(home, scope)?.items.len();
        for flat in &flats {
            let folder = dir.join(&flat.name);
            std::fs::create_dir(&folder).map_err(|e| Error::io(&folder, e))?;
            let mut moves = vec![(format!("{}.md", flat.name), INDEX)];
            if flat.comments {
                moves.push((format!("{}.comments", flat.name), COMMENTS));
            }
            if flat.provenance {
                moves.push((format!("{}.provenance", flat.name), PROVENANCE));
            }
            for (from, to) in moves {
                let from = dir.join(from);
                let to = folder.join(to);
                let (from_rel, to_rel) = (store_rel(home, &from), store_rel(home, &to));
                let tracked = in_git
                    && !crate::git::run(
                        &home.root,
                        &["--literal-pathspecs", "ls-files", "--", &from_rel],
                    )?
                    .trim()
                    .is_empty();
                if tracked {
                    crate::git::run(
                        &home.root,
                        &["--literal-pathspecs", "mv", "--", &from_rel, &to_rel],
                    )?;
                }
                if std::fs::symlink_metadata(&from).is_ok() {
                    std::fs::rename(&from, &to).map_err(|e| Error::io(&from, e))?;
                }
            }
        }
        let after = doc_files(home, scope)?.items.len();
        let label = project.as_deref().unwrap_or("user");
        if after != before + flats.len() {
            return Err(Error::new(format!(
                "{label}: {before} folder docs and {} flat docs became {after} docs. Check the docs folder by hand",
                flats.len()
            )));
        }
        let count = |n: usize, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
        let line = format!(
            "{label}: folded {}, {}, {}",
            count(flats.len(), "doc"),
            count(flats.iter().filter(|f| f.comments).count(), "comment log"),
            count(
                flats.iter().filter(|f| f.provenance).count(),
                "provenance folder"
            ),
        );
        if in_git {
            commit(&format!("az: fold the flat docs of {label}"))?;
        }
        report.push(line);
    }
    Ok(report)
}
