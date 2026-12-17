use crate::home::{LOCAL_FOLDER, PROJECT_FOLDERS};
use crate::{Error, Home, Project, Result, git};
use std::path::{Path, PathBuf};

pub const LINK_NAME: &str = "a3t";

// What `ag init` writes as a new project's skills.toml.
pub const MANIFEST_START: &str = "# Hub skills this project's repo gets on top of the global ones.\n# `ag skills enable <skill>` adds one.\ninstall = []\n";

// Makes the project's folder in the a3t home and links it into the repo as
// ./a3t. A machine that uses an ag server (`server`) needs no store: the
// folder is then only this machine's cache, as for the agents' memory.
pub fn init(home: &Home, project: &Project, server: bool) -> Result<PathBuf> {
    if !server {
        home.settings()?;
        if !home.root.join(".git").exists() {
            return Err(Error::new(format!(
                "{} has no store clone: run `ag setup` again",
                home.root.display()
            )));
        }
    }
    let projects = home.projects();
    let dir = home.project(&project.name);
    for path in [&projects, &dir] {
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_symlink()) {
            return Err(Error::new(format!(
                "{} is a symlink: ag keeps project data inside {}",
                path.display(),
                home.root.display()
            )));
        }
    }
    for folder in PROJECT_FOLDERS.into_iter().chain([LOCAL_FOLDER]) {
        std::fs::create_dir_all(dir.join(folder))?;
    }
    // The project's list of hub skills, empty until `ag skills enable`.
    let manifest = dir.join(crate::hub::MANIFEST);
    if std::fs::symlink_metadata(&manifest).is_err() {
        std::fs::write(&manifest, MANIFEST_START)?;
    }
    let link = project.root.join(LINK_NAME);
    let already_linked = match std::fs::symlink_metadata(&link) {
        Ok(meta) if meta.file_type().is_symlink() => {
            if std::fs::read_link(&link).ok().as_deref() == Some(dir.as_path()) {
                true
            } else {
                std::fs::remove_file(&link)?;
                false
            }
        }
        Ok(_) => {
            return Err(Error::new(format!(
                "{} exists and is not a link: move it away first",
                link.display()
            )));
        }
        Err(_) => false,
    };
    if !already_linked {
        match std::os::unix::fs::symlink(&dir, &link) {
            Ok(()) => {}
            Err(e)
                if e.kind() == std::io::ErrorKind::AlreadyExists
                    && std::fs::read_link(&link).ok().as_deref() == Some(dir.as_path()) => {}
            Err(e) => return Err(e.into()),
        }
    }
    ignore_link(&project.root, LINK_NAME)?;
    Ok(dir)
}

// The global `/a3t` rule covers a link at a repo's root. Any other link, and
// a project whose az.toml sits in a subfolder, gets its exact path in the
// repo's own exclude file.
pub(crate) fn ignore_link(project_root: &Path, name: &str) -> Result<()> {
    if git::succeeds(project_root, &["check-ignore", "-q", name]) {
        return Ok(());
    }
    if git::run(project_root, &["rev-parse", "--show-toplevel"]).is_err() {
        return Ok(());
    }
    crate::ignore::add_repo_exclude(project_root, name)
}
