use crate::docs::{
    Listed, case_twin, check_part, entry_names, file_in, is_link, kind_dir, real_dir,
};
use crate::{Error, Home, Result};
use std::path::{Path, PathBuf};

pub struct Page {
    pub name: String,
    pub bytes: u64,
}

fn page_dir(home: &Home, project: &str, name: &str) -> Result<PathBuf> {
    check_part(name)?;
    let pages = kind_dir(home, project, "pages")?;
    if is_link(&pages) {
        return Err(Error::not_found(format!(
            "{} is a symlink",
            pages.display()
        )));
    }
    Ok(pages.join(name))
}

// A file becomes the page's index.html. A folder must hold an index.html
// and is copied whole. An earlier page of the same name is replaced, so no
// stale asset survives.
pub fn add(home: &Home, project: &str, name: &str, source: &Path) -> Result<()> {
    let dest = page_dir(home, project, name)?;
    let meta = std::fs::symlink_metadata(source)
        .map_err(|e| Error::new(format!("{}: {e}", source.display())))?;
    if meta.file_type().is_symlink() {
        return Err(Error::new(format!("{} is a symlink", source.display())));
    }
    if meta.is_dir() && !source.join("index.html").is_file() {
        return Err(Error::new(format!(
            "{} has no index.html",
            source.display()
        )));
    }
    if is_link(&dest) {
        return Err(Error::new(format!("{} is a symlink", dest.display())));
    }
    let pages = dest.parent().unwrap_or(&dest).to_path_buf();
    if let (Ok(src), Ok(root)) = (source.canonicalize(), pages.canonicalize())
        && src.starts_with(&root)
    {
        return Err(Error::new(
            "the source is inside the pages folder: copy it out first",
        ));
    }
    let existing = entry_names(&pages)?;
    case_twin(name, existing.iter().map(String::as_str))?;
    let tag = crate::fs_util::unique_tag();
    let staging = pages.join(format!(".{name}.new-{tag}"));
    let old = pages.join(format!(".{name}.old-{tag}"));
    std::fs::create_dir_all(&staging)?;
    let copied = if meta.is_dir() {
        copy_tree(source, &staging)
    } else {
        std::fs::copy(source, staging.join("index.html"))
            .map(|_| ())
            .map_err(Into::into)
    };
    if let Err(e) = copied {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if let Err(e) = crate::fs_util::replace_dir_atomic(&staging, &dest, &old) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    Ok(())
}

// One file of a page as it travels to the ag server: its path in the page,
// with `/` between parts, and its bytes.
pub struct PageFile {
    pub path: String,
    pub bytes: Vec<u8>,
}

// The most bytes one page may hold when it goes to the ag server, which
// takes the whole page in one request.
pub const UPLOAD_LIMIT: u64 = 40 * 1024 * 1024;

// The files of a page source, read with the same checks that `add` makes
// on a copy: no symlink, names a page can serve, no two names that differ
// only in case, and a folder must hold an index.html. A file becomes the
// page's index.html.
pub fn read_source(source: &Path) -> Result<Vec<PageFile>> {
    let meta = std::fs::symlink_metadata(source)
        .map_err(|e| Error::new(format!("{}: {e}", source.display())))?;
    if meta.file_type().is_symlink() {
        return Err(Error::new(format!("{} is a symlink", source.display())));
    }
    let mut files = Vec::new();
    if meta.is_dir() {
        if !source.join("index.html").is_file() {
            return Err(Error::new(format!(
                "{} has no index.html",
                source.display()
            )));
        }
        read_tree(source, "", &mut files)?;
    } else {
        let bytes = std::fs::read(source).map_err(|e| Error::io(source, e))?;
        files.push(PageFile {
            path: "index.html".to_string(),
            bytes,
        });
    }
    let total: u64 = files.iter().map(|f| f.bytes.len() as u64).sum();
    if total > UPLOAD_LIMIT {
        return Err(Error::new(format!(
            "{} holds {total} bytes, more than the {} MiB the ag server takes for one page: leave large assets out of it",
            source.display(),
            UPLOAD_LIMIT / 1024 / 1024
        )));
    }
    Ok(files)
}

fn read_tree(from: &Path, prefix: &str, out: &mut Vec<PageFile>) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let file = entry.file_name().to_string_lossy().to_string();
        case_twin(&file, seen.iter().map(String::as_str))
            .map_err(|e| Error::new(format!("{}: {e}", from.display())))?;
        seen.push(file.clone());
        if check_part(&file).is_err() {
            return Err(Error::new(format!(
                "{} cannot be served: use letters, digits, `.`, `_` and `-`",
                entry.path().display()
            )));
        }
        let kind = entry.file_type()?;
        let path = format!("{prefix}{file}");
        if kind.is_symlink() {
            return Err(Error::new(format!(
                "{} is a symlink, which a page may not hold",
                entry.path().display()
            )));
        } else if kind.is_dir() {
            read_tree(&entry.path(), &format!("{path}/"), out)?;
        } else {
            let bytes = std::fs::read(entry.path()).map_err(|e| Error::io(&entry.path(), e))?;
            out.push(PageFile { path, bytes });
        }
    }
    Ok(())
}

// Writes a page from files that a machine sent, as the ag server does for
// `ag pages add`. The files land in a fresh folder that then replaces the
// page whole, as `add` does, so no stale asset survives. Each path is
// checked part by part, so no file lands outside the page.
pub fn add_files(home: &Home, project: &str, name: &str, files: &[PageFile]) -> Result<PathBuf> {
    let dest = page_dir(home, project, name)?;
    if !files.iter().any(|f| f.path == "index.html") {
        return Err(Error::invalid(format!("page {name} has no index.html")));
    }
    if is_link(&dest) {
        return Err(Error::new(format!("{} is a symlink", dest.display())));
    }
    let pages = dest.parent().unwrap_or(&dest).to_path_buf();
    let existing = entry_names(&pages)?;
    case_twin(name, existing.iter().map(String::as_str))?;
    let mut paths: Vec<&str> = Vec::new();
    for file in files {
        for part in file.path.split('/') {
            check_part(part).map_err(|_| {
                Error::invalid(format!(
                    "{:?} cannot be served: use letters, digits, `.`, `_` and `-` between `/`",
                    file.path
                ))
            })?;
        }
        case_twin(&file.path, paths.iter().copied())?;
        if paths.contains(&file.path.as_str()) {
            return Err(Error::invalid(format!("{:?} is sent twice", file.path)));
        }
        paths.push(&file.path);
    }
    let tag = crate::fs_util::unique_tag();
    let staging = pages.join(format!(".{name}.new-{tag}"));
    let old = pages.join(format!(".{name}.old-{tag}"));
    std::fs::create_dir_all(&staging)?;
    let written = files.iter().try_for_each(|file| -> Result<()> {
        let target = staging.join(&file.path);
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)?;
        }
        // A folder and a file of the same name cannot both be written.
        std::fs::write(&target, &file.bytes).map_err(|e| Error::io(&target, e))
    });
    if let Err(e) = written {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    if let Err(e) = crate::fs_util::replace_dir_atomic(&staging, &dest, &old) {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(e);
    }
    Ok(dest)
}

fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    let mut seen: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let lossy = entry.file_name().to_string_lossy().to_string();
        case_twin(&lossy, seen.iter().map(String::as_str))
            .map_err(|e| Error::new(format!("{}: {e}", from.display())))?;
        seen.push(lossy);
        let kind = entry.file_type()?;
        let file = entry.file_name();
        let target = to.join(&file);
        let file = file.to_string_lossy();
        if check_part(&file).is_err() {
            return Err(Error::new(format!(
                "{} cannot be served: use letters, digits, `.`, `_` and `-`",
                entry.path().display()
            )));
        }
        if kind.is_symlink() {
            return Err(Error::new(format!(
                "{} is a symlink, which a page may not hold",
                entry.path().display()
            )));
        } else if kind.is_dir() {
            std::fs::create_dir_all(&target)?;
            copy_tree(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

pub fn list(home: &Home, project: &str) -> Result<Listed<Page>> {
    let dir = kind_dir(home, project, "pages")?;
    if !real_dir(&dir)? {
        return Ok(Listed::default());
    }
    let mut out = Listed::default();
    let read = |e: std::io::Error| format!("{}: {e}", dir.display());
    for entry in std::fs::read_dir(&dir).map_err(|e| Error::new(read(e)))? {
        let entry = match entry {
            Ok(entry) => entry,
            Err(e) => {
                out.unreadable.push(read(e));
                continue;
            }
        };
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let path = entry.path();
        if check_part(&name).is_err() {
            continue;
        }
        match real_dir(&path).and_then(|dir| if dir { size(&path).map(Some) } else { Ok(None) }) {
            Ok(None) => {}
            Ok(Some(bytes)) => out.items.push(Page { name, bytes }),
            Err(e) => out.unreadable.push(e.to_string()),
        }
    }
    out.items.sort_by(|a, b| a.name.cmp(&b.name));
    out.unreadable.sort();
    Ok(out)
}

fn size(dir: &Path) -> Result<u64> {
    let mut total = 0;
    let read = |e: std::io::Error| Error::new(format!("{}: {e}", dir.display()));
    for entry in std::fs::read_dir(dir).map_err(read)? {
        let entry = entry.map_err(read)?;
        let kind = entry.file_type().map_err(read)?;
        if kind.is_dir() {
            total += size(&entry.path())?;
        } else if kind.is_file() {
            total += entry.metadata().map_err(read)?.len();
        }
    }
    Ok(total)
}

pub fn resolve(home: &Home, project: &str, name: &str, asset: &str) -> Result<PathBuf> {
    let dir = page_dir(home, project, name)?;
    if !real_dir(&dir)? {
        return Err(Error::not_found(format!("{project} has no page {name:?}")));
    }
    let asset = if asset.is_empty() {
        "index.html"
    } else {
        asset
    };
    file_in(&dir, asset).map_err(|e| match e.kind() {
        crate::ErrorKind::NotFound => Error::not_found(format!("page {name}: {e}")),
        _ => Error::new(format!("page {name}: {e}")),
    })
}
