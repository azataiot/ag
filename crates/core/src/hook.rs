use crate::{Home, Project, Store, init, rules, skills, sync};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

// One stamp for each project, so the stop of one project never takes the
// turn of another.
const STAMPS: &str = "a3t-hook-sync-stamps";
const STOP_INTERVAL: Duration = Duration::from_secs(300);

// A hook never fails a session: each problem becomes one line for the agent
// to pass on, and the session goes on with the local state.
pub fn session_start(home: &Home, cwd: &Path, file_pane_hint: bool) -> Vec<String> {
    session_start_with(home, cwd, file_pane_hint, false)
}

// The same, on a machine that uses an ag server when `server` is true. The
// server is then the source of truth: the store is not synced with git, and
// the rules and skill links come from the server's copy instead, which the
// caller links.
pub fn session_start_with(
    home: &Home,
    cwd: &Path,
    file_pane_hint: bool,
    server: bool,
) -> Vec<String> {
    let (project, mut lines) = owned(cwd);
    let Some(project) = project else {
        return lines;
    };
    let mut step = |what: &str, result: crate::Result<()>| {
        if let Err(e) = result {
            lines.push(format!("a3t: {what} failed: {e}"));
        }
    };
    let linked = init::init(home, &project, server).map(drop);
    let has_link = linked.is_ok();
    step("the ./a3t link", linked);
    let mut held = Vec::new();
    if !server {
        step(
            "sync",
            sync::sync_project(home, &project.name).map(|report| held = held_lines(report)),
        );
    }
    // The links go through ./a3t, and come after the sync so that rules and
    // skills another machine just pushed are linked in this session.
    if has_link && !server {
        step("the rules link", rules::link(home, &project).map(drop));
        step(
            "the worktree include link",
            crate::worktree_include::link(home, &project).map(drop),
        );
        step(
            "the skill links",
            skills::link(home, &project.name, &project.root).map(drop),
        );
    }
    if !server {
        step(
            "the hub skill links",
            crate::home::user_home().and_then(|user_home| {
                skills::install_global(home, &crate::hooks_install::AGENTS, &user_home).map(drop)
            }),
        );
    }
    lines.extend(held);
    lines.extend(flat_doc_lines(home, &project.name));
    if file_pane_hint {
        lines.push(file_pane_line(home));
    }
    lines
}

// On a machine that uses an ag server: fetches the global rules, the hub
// skills and the project's rules and skills into this machine's copy, then
// links them as a store's session would. With no project here, only the hub
// skills are linked.
pub fn server_links(remote: &crate::remote::Remote, cwd: &Path) -> Vec<String> {
    let (project, mut lines) = owned(cwd);
    let name = project.as_ref().map(|p| p.name.as_str());
    match remote.fetch_kit(name) {
        Ok(found) => lines.extend(found),
        Err(e) => {
            // The links stay as the last fetch left them.
            lines.push(format!(
                "ag: cannot fetch the rules and skills from {}: {e}",
                remote.url
            ));
        }
    }
    // The project's docs, so they can still be read if the server goes
    // away during the session. Only changed docs are fetched.
    if let Some(name) = name {
        // A project the server has no docs folder for has nothing to keep.
        if let Err(e) = remote.fetch_docs(Some(name)).or_else(|e| match e.kind() {
            crate::ErrorKind::NotFound => Ok(Default::default()),
            _ => Err(e),
        }) {
            lines.push(format!(
                "ag: cannot fetch {name}'s docs from {}: {e}",
                remote.url
            ));
        }
    }
    let mirror = remote.mirror();
    if let Some(project) = &project {
        match crate::kit::link_project(&mirror, project) {
            Ok(found) => lines.extend(found.into_iter().map(|l| format!("ag: {l}"))),
            Err(e) => lines.push(format!("ag: the rules and skill links failed: {e}")),
        }
    }
    let hub = crate::home::user_home().and_then(|user_home| {
        skills::install_global(&mirror, &crate::hooks_install::AGENTS, &user_home)
    });
    if let Err(e) = hub {
        lines.push(format!("ag: the hub skill links failed: {e}"));
    }
    lines
}

// On a machine that uses an ag server, the agents' memory goes through the
// server at the start of a session: what changed here is written back and
// what other machines wrote is fetched into the cache. The ./a3t link is
// made first, by session_start_with.
pub fn server_memory_start(home: &Home, remote: &crate::remote::Remote, cwd: &Path) -> Vec<String> {
    // A project that cannot be read was already named by session_start_with.
    match owned(cwd).0 {
        Some(project) => crate::memory::served::session_start(home, remote, &project),
        None => Vec::new(),
    }
}

// The same at a stop: changed notes are written back, at most once in
// five minutes for each project.
pub fn server_memory_stop(home: &Home, remote: &crate::remote::Remote, cwd: &Path) -> Vec<String> {
    match owned(cwd).0 {
        Some(project) => crate::memory::served::stop(home, remote, &project),
        None => Vec::new(),
    }
}

// On a machine that uses an ag server (`server`), the server is the source
// of truth, so stop does not sync the store with git.
pub fn stop(home: &Home, cwd: &Path, server: bool) -> Vec<String> {
    let (project, mut lines) = owned(cwd);
    let Some(project) = project else {
        return lines;
    };
    if server || !due(home, &project.name) {
        return lines;
    }
    match sync::sync_project(home, &project.name) {
        Ok(report) => lines.extend(held_lines(report)),
        Err(e) => lines.push(format!("a3t: sync failed: {e}")),
    }
    lines
}

// The desktop app can start a session in a worktree and run its hooks in the
// main checkout. The hook input names the session's own folder.
pub fn session_folder(input: &[u8], start: PathBuf) -> PathBuf {
    serde_json::from_slice::<serde_json::Value>(input)
        .ok()
        .and_then(|event| Some(PathBuf::from(event.get("cwd")?.as_str()?)))
        .filter(|cwd| cwd.is_absolute() && cwd.is_dir())
        .unwrap_or(start)
}

// A file that sync holds back stays on this machine only, so the agent
// hears of it in every session.
fn held_lines(report: Vec<String>) -> Vec<String> {
    report
        .into_iter()
        .filter(|l| l.starts_with(crate::screen::HELD_PREFIX))
        .map(|l| format!("a3t: {l}"))
        .collect()
}

// The flat docs of this project and of the user scope.
fn flat_doc_lines(home: &Home, project: &str) -> Vec<String> {
    [
        crate::docs::Scope::Project(project),
        crate::docs::Scope::User,
    ]
    .into_iter()
    .flat_map(|scope| crate::docs::flat_docs(home, scope).unwrap_or_default())
    .map(|path| format!("a3t: {}", crate::docs::flat_doc_line(&path)))
    .collect()
}

// The project of a repo that a3t owns. Any other repo, and a folder outside
// any project, give nothing and no line.
fn owned(cwd: &Path) -> (Option<Project>, Vec<String>) {
    let project = match Project::find_optional(cwd) {
        Ok(Some(project)) => project,
        Ok(None) => return (None, Vec::new()),
        Err(e) => return (None, vec![format!("a3t: {e}")]),
    };
    match project.store() {
        Ok(Store::A3t) => (Some(project), Vec::new()),
        Ok(Store::Other(_)) => (None, Vec::new()),
        Err(e) => (None, vec![format!("a3t: {e}")]),
    }
}

// Stop fires after every answer, so it syncs each project at most once per
// interval.
fn due(home: &Home, project: &str) -> bool {
    let Ok(git_dir) = sync::git_dir(&home.root) else {
        return false;
    };
    let stamps = git_dir.join(STAMPS);
    if std::fs::create_dir_all(&stamps).is_err() {
        return false;
    }
    let stamp = stamps.join(project);
    let recent = std::fs::metadata(&stamp)
        .and_then(|m| m.modified())
        .is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age < STOP_INTERVAL)
        });
    !recent && std::fs::write(&stamp, "").is_ok()
}

// The desktop app's File Pane refuses a file behind a link that leaves the
// session's folders, until the user grants the folder once.
fn file_pane_line(home: &Home) -> String {
    let store = home.projects();
    format!(
        "ag: ./a3t links into {store}, outside this repo. In the Claude desktop app the File Pane cannot open files behind that link until the store is granted. The tool mcp__ccd_directory__request_directory exists only in the desktop app. If it exists and {store} is not yet an additional working directory, call it once with path {store} before other work. It shows one approval dialog.",
        store = store.display()
    )
}
