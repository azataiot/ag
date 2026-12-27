use crate::docs::{self, Route, Scope};
use crate::{Error, Home, Result, comments, provenance, sheets};

// What a new agent needs to join the work on a doc or a sheet: the state of
// the review and the commands to go on. The ag server reads its own folder
// for it, writes nothing, and answers a machine that has none of the files,
// so the brief names the ag commands that fetch them in place of paths, and
// leaves the address to the machine, which knows the server's.
pub struct Brief {
    pub lines: Vec<String>,
    pub warnings: Vec<String>,
    // The web path of the doc or sheet as stored, which can differ in case
    // from the one asked for on a case-insensitive disk.
    pub path: String,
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

pub fn of_route(home: &Home, route: &Route) -> Result<Brief> {
    match route {
        Route::Doc { project, name } => doc(home, project.as_deref(), name),
        Route::Sheet { project, name } => sheet(home, project, name),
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

fn doc(home: &Home, project: Option<&str>, name: &str) -> Result<Brief> {
    let scope = project.map_or(Scope::User, Scope::Project);
    let found = docs::find(home, scope, name)?;
    let (project, name) = docs::stored_names(home, &found);
    let mut brief = Brief {
        lines: Vec::new(),
        warnings: Vec::new(),
        path: Route::Doc {
            project: project.clone(),
            name: name.clone(),
        }
        .path(),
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
    let flag = match &project {
        Some(p) => format!("--project {p}"),
        None => "--user".to_string(),
    };
    brief
        .lines
        .push(line("fetch", format!("ag docs get {name} {flag}")));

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
    let open_round = crate::review::open_for(&found, &loaded);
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
            if docs::blob(&found).is_ok_and(|id| id != r.blob) {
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
    if let Some(open) = open_round {
        next.push(format!("ag review {name} {flag} --done {}", open.id));
    }
    next.push(format!("ag review {name} {flag}"));
    for (i, command) in next.into_iter().enumerate() {
        brief
            .lines
            .push(line(if i == 0 { "next" } else { "" }, command));
    }
    Ok(brief)
}

fn sheet(home: &Home, project: &str, name: &str) -> Result<Brief> {
    let found = sheets::find(home, project, name)?;
    let (project, name) = sheets::stored_names(home, project, name);
    let mut brief = Brief {
        lines: vec![line("sheet", plain(&found.title))],
        warnings: Vec::new(),
        path: Route::Sheet {
            project: project.clone(),
            name: name.clone(),
        }
        .path(),
    };
    brief.lines.push(line(
        "fetch",
        format!("ag sheets get {name} --tab <tab>, in a checkout of {project}"),
    ));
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
