use crate::{Home, Project, Store, init, skills};
use std::path::{Path, PathBuf};

// The fetch before the links has waited for the same lock already.
const LINK_WAIT: std::time::Duration = std::time::Duration::from_secs(2);

// A hook never fails a session: each problem becomes one line for the agent
// to pass on, and the session goes on. The server is the source of truth:
// the rules and skill links come from its copy, which `server_links` links,
// and this only makes the ./.ag link to this machine's cache.
pub fn session_start(home: &Home, cwd: &Path, file_pane_hint: bool) -> Vec<String> {
    let (project, mut lines) = owned(cwd);
    let Some(project) = project else {
        return lines;
    };
    if let Err(e) = init::init(home, &project) {
        lines.push(format!("ag: the ./.ag link failed: {e}"));
    }
    if file_pane_hint {
        lines.push(file_pane_line(home));
    }
    lines
}

// On a machine that uses an ag server: fetches the global rules, the hub
// skills and the project's rules and skills into this machine's copy, then
// links them as a store's session would. With no project here, only the hub
// skills are linked. A project file that cannot be read is said by
// `session_start`, which runs after this.
pub fn server_links(remote: &crate::remote::Remote, cwd: &Path) -> Vec<String> {
    let (project, _) = owned(cwd);
    let mut lines = Vec::new();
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
    // A link goes when its copy is absent, so no one may write one meanwhile.
    // Without the lock, the links are made all the same.
    let _lock = crate::kit::lock_mirror(&mirror, LINK_WAIT);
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
// what other machines wrote is fetched into the cache. The ./.ag link is
// made first, by session_start_with.
pub fn server_memory_start(home: &Home, remote: &crate::remote::Remote, cwd: &Path) -> Vec<String> {
    // A project that cannot be read was already named by session_start.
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

// The desktop app can start a session in a worktree and run its hooks in the
// main checkout. The hook input names the session's own folder.
pub fn session_folder(input: &[u8], start: PathBuf) -> PathBuf {
    serde_json::from_slice::<serde_json::Value>(input)
        .ok()
        .and_then(|event| Some(PathBuf::from(event.get("cwd")?.as_str()?)))
        .filter(|cwd| cwd.is_absolute() && cwd.is_dir())
        .unwrap_or(start)
}

// The project of a repo that ag owns. Any other repo, and a folder outside
// any project, give nothing and no line.
fn owned(cwd: &Path) -> (Option<Project>, Vec<String>) {
    let project = match Project::find_optional(cwd) {
        Ok(Some(project)) => project,
        Ok(None) => return (None, Vec::new()),
        Err(e) => return (None, vec![format!("ag: {e}")]),
    };
    match project.store() {
        Ok(Store::Ag) => (Some(project), Vec::new()),
        Ok(Store::Other(_)) => (None, Vec::new()),
        Err(e) => (None, vec![format!("ag: {e}")]),
    }
}

// The desktop app's File Pane refuses a file behind a link that leaves the
// session's folders, until the user grants the folder once.
fn file_pane_line(home: &Home) -> String {
    let store = home.projects();
    format!(
        "ag: ./.ag links into {store}, outside this repo. In the Claude desktop app the File Pane cannot open files behind that link until that folder is granted. The tool mcp__ccd_directory__request_directory exists only in the desktop app. If it exists and {store} is not yet an additional working directory, call it once with path {store} before other work. It shows one approval dialog.",
        store = store.display()
    )
}
