use crate::docs::{self, Route, Scope};
use crate::{Error, Home, Result, comments, provenance, sheets};
use std::path::Path;

// What a new agent needs to join the work on a doc or a sheet: the file, the
// state of the review and the commands to go on. It reads the local store
// and writes nothing.
pub struct Brief {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
}

pub fn brief(home: &Home, address: &str) -> Result<Brief> {
    of_route(home, &doc_or_sheet(address)?, Seen::Store)
}

// Who reads the brief: a machine with its own store, or an ag server that
// answers a machine that has none. The server's files are not on that
// machine, so its brief names the ag commands that fetch them in place of
// paths, and leaves the address to the machine, which knows the server's.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    Store,
    Server,
}

// The route of an address that names a doc or a sheet.
pub fn doc_or_sheet(address: &str) -> Result<Route> {
    match Route::parse(address)? {
        route @ (Route::Doc { .. } | Route::Sheet { .. }) => Ok(route),
        other => Err(Error::invalid(format!(
            "{} is not the address of a doc or a sheet",
            other.path()
        ))),
    }
}

pub fn of_route(home: &Home, route: &Route, seen: Seen) -> Result<Brief> {
    match route {
        Route::Doc { project, name } => doc(home, project.as_deref(), name, seen),
        Route::Sheet { project, name } => sheet(home, project, name, seen),
        other => Err(Error::invalid(format!(
            "{} is not the address of a doc or a sheet",
            other.path()
        ))),
    }
}

pub fn line(label: &str, value: impl std::fmt::Display) -> String {
    format!("{label:<10}{value}")
}

// A value from a file that another machine wrote must not break a line or
// send a control sequence to the terminal.
pub fn plain(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

fn count(n: usize, what: &str) -> String {
    format!("{n} {what}{}", if n == 1 { "" } else { "s" })
}

fn shown(path: &Path) -> String {
    match crate::home::user_home().ok().filter(|h| h.is_dir()) {
        Some(home) => provenance::tilde(path, Some(&home)),
        None => path.display().to_string(),
    }
}

fn in_repo(home: &Home, project: &str, path: &Path, folder: bool) -> Option<String> {
    let rel = path.strip_prefix(home.project(project)).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().into_owned())
        .collect();
    let slash = if folder { "/" } else { "" };
    Some(line(
        "in repo",
        format!(
            "./a3t/{}{slash} in a checkout of {project}, after `ag init`",
            parts.join("/")
        ),
    ))
}

fn address(home: &Home, route: &Route, brief: &mut Brief) {
    match home.web_url() {
        Ok(Some(base)) => brief
            .lines
            .push(line("address", format!("{base}{}", route.path()))),
        Ok(None) => {}
        Err(e) => brief.warnings.push(plain(&e.to_string())),
    }
}

fn doc(home: &Home, project: Option<&str>, name: &str, seen: Seen) -> Result<Brief> {
    let scope = project.map_or(Scope::User, Scope::Project);
    let found = docs::find(home, scope, name)?;
    let (project, name) = docs::stored_names(home, &found);
    let mut brief = Brief {
        lines: Vec::new(),
        warnings: Vec::new(),
    };
    let facts: Vec<String> = ["type", "status"]
        .into_iter()
        .filter_map(|key| {
            let value = found.meta.get(key)?.trim();
            (!value.is_empty()).then(|| format!("{key} {}", plain(value)))
        })
        .collect();
    let title = plain(&found.title());
    brief.lines.push(line(
        "doc",
        if facts.is_empty() {
            title
        } else {
            format!("{title} ({})", facts.join(", "))
        },
    ));
    let route = Route::Doc {
        project: project.clone(),
        name: name.clone(),
    };
    let flag = match &project {
        Some(p) => format!("--project {p}"),
        None => "--user".to_string(),
    };
    if seen == Seen::Store {
        address(home, &route, &mut brief);
        brief.lines.push(line("file", shown(&found.path)));
        if let Some(p) = &project {
            brief.lines.extend(in_repo(home, p, &found.path, false));
        }
    } else {
        brief
            .lines
            .push(line("fetch", format!("ag docs get {name} {flag}")));
    }

    let loaded = comments::load(&found.comments_dir())?;
    brief.warnings.extend(
        loaded
            .unreadable
            .iter()
            .map(|bad| plain(&format!("cannot read {bad}"))),
    );
    let text = docs::read(&found)?;
    let questions = docs::document_questions(&text).blocks;
    let unanswered = questions
        .iter()
        .filter(|q| !loaded.questions.iter().any(|a| a.question == q.key))
        .count();
    let open_round = crate::review::open_for(home, &found, &loaded);
    let round = match open_round {
        Some(open) => {
            let number = loaded.rounds.iter().position(|r| r.id == open.id);
            format!(
                "{} sent to agents, not answered",
                number.map_or(loaded.rounds.len(), |n| n + 1)
            )
        }
        None if loaded.rounds.is_empty() => "none sent".to_string(),
        None => format!("{} answered", loaded.rounds.len()),
    };
    let open = loaded.threads.iter().filter(|t| t.is_open()).count();
    brief.lines.push(line(
        "round",
        format!(
            "{round}. {}, {}",
            count(open, "open comment"),
            count(unanswered, "unanswered question")
        ),
    ));

    let records = provenance::latest(&found.provenance_dir())?;
    brief.warnings.extend(
        records
            .unreadable
            .iter()
            .map(|bad| plain(&format!("cannot read {bad}"))),
    );
    match records.latest {
        None => brief.lines.push(line("hand-off", "none")),
        Some(r) => {
            let machine = plain(&r.machine);
            let mut parts = vec![match &r.agent {
                Some(agent) => format!("{} on {machine}", plain(agent)),
                None => format!("an agent on {machine}"),
            }];
            let commit = r
                .commit
                .as_ref()
                .map(|c| plain(&c.chars().take(12).collect::<String>()));
            match (r.branch.as_deref().map(plain), commit) {
                (Some(branch), Some(commit)) => parts.push(format!("{branch} @ {commit}")),
                (Some(one), None) | (None, Some(one)) => parts.push(one),
                (None, None) => {}
            }
            if let Some(n) = r.uncommitted.filter(|n| *n > 0) {
                parts.push(format!("{n} uncommitted"));
            }
            if docs::content_id(home, &found).is_ok_and(|id| id != r.blob) {
                parts.push("doc changed since".to_string());
            }
            brief.lines.push(line("hand-off", parts.join(", ")));
            if let Some(worktree) = &r.worktree {
                let kind = if r.linked { "linked" } else { "main" };
                brief
                    .lines
                    .push(line("", format!("worktree {} ({kind})", plain(worktree))));
            }
        }
    }

    let mut next = vec![
        format!("ag comments {name} {flag}"),
        format!("ag comments {name} {flag} reply --status done <id> \"<text>\""),
    ];
    if open_round.is_some() {
        next.push(format!("ag review {name} {flag} --done"));
    }
    next.push(format!("ag review {name} {flag}"));
    for (i, command) in next.into_iter().enumerate() {
        brief
            .lines
            .push(line(if i == 0 { "next" } else { "" }, command));
    }
    Ok(brief)
}

fn sheet(home: &Home, project: &str, name: &str, seen: Seen) -> Result<Brief> {
    let found = sheets::find(home, project, name)?;
    let (project, name) = sheets::stored_names(home, project, name);
    let dir = home.project(&project).join("sheets").join(&name);
    let mut brief = Brief {
        lines: vec![line("sheet", plain(&found.title))],
        warnings: Vec::new(),
    };
    let route = Route::Sheet {
        project: project.clone(),
        name: name.clone(),
    };
    if seen == Seen::Store {
        address(home, &route, &mut brief);
        brief.lines.extend(in_repo(home, &project, &dir, true));
    } else {
        brief.lines.push(line(
            "fetch",
            format!("ag sheets get {name} --tab <tab>, in a checkout of {project}"),
        ));
    }
    let width = found.tabs.iter().map(String::len).max().unwrap_or(0);
    if found.tabs.is_empty() {
        brief.lines.push(line("tabs", "none"));
    }
    for (i, tab) in found.tabs.iter().enumerate() {
        let file = match sheets::tab_file(home, &project, &name, tab) {
            Ok(path) => {
                let stored = docs::stored_path(home, &path);
                if !std::fs::symlink_metadata(&stored).is_ok_and(|m| m.is_file()) {
                    "refused: no regular file for this tab".to_string()
                } else if seen == Seen::Store {
                    shown(&stored)
                } else {
                    // The server's path means nothing on the reader's
                    // machine: the fetch line says how to read the tab.
                    String::new()
                }
            }
            Err(e) => format!("refused: {}", plain(&e.to_string())),
        };
        let shown_tab = format!("{tab:<width$}  {file}");
        brief
            .lines
            .push(line(if i == 0 { "tabs" } else { "" }, shown_tab.trim_end()));
    }
    Ok(brief)
}
