// Reads the git history that an ag server kept before its database held it.
// Every answer is git's own bytes: what cannot be kept whole, such as a name
// that is not UTF-8 or a merge, is an error that names it.

use super::{Entry, Kind};
use crate::{Error, Result, git};
use std::collections::{BTreeMap, HashMap};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

pub(super) struct Repo {
    root: PathBuf,
}

pub(super) struct Commit {
    pub id: String,
    pub tree: String,
    pub parent: Option<String>,
    pub at: i64,
    pub author: String,
    pub subject: String,
    // The commit object as git holds it, with its trailers and both times.
    pub object: Vec<u8>,
}

// One path that a commit changed, None being no file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileChange {
    pub path: String,
    pub before: Option<Entry>,
    pub after: Option<Entry>,
    pub moved_from: Option<String>,
}

// What git prints of a commit: %ct, %an and %s.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Summary {
    pub at: i64,
    pub author: String,
    pub subject: String,
}

impl Repo {
    // Refuses a history that is cut short or that the tables cannot name.
    pub fn open(root: &Path) -> Result<Repo> {
        let repo = Repo {
            root: root.to_path_buf(),
        };
        let format = repo.line(&["rev-parse", "--show-object-format"])?;
        if format != "sha1" {
            return Err(Error::invalid(format!(
                "the git history uses {format} ids, and the import reads only sha1"
            )));
        }
        if repo.line(&["rev-parse", "--is-shallow-repository"])? != "false" {
            return Err(Error::invalid(
                "the git history is a shallow one: its first commits are not here",
            ));
        }
        Ok(repo)
    }

    // The branch that HEAD names, also before its first commit.
    pub fn head(&self) -> Result<String> {
        self.line(&["symbolic-ref", "HEAD"])
    }

    // Each ref with the commit it names, by name. Git leaves out a ref that it
    // cannot read, and ends well, so its list has to be that of the files.
    pub fn refs(&self) -> Result<BTreeMap<String, String>> {
        let git = self.root.join(".git");
        no_worktrees(&git)?;
        let stored = stored_refs(&git)?;
        let listed = self.listed_refs()?;
        let differs = |name: &&String| stored.get(*name) != listed.get(*name);
        if let Some(name) = stored.keys().chain(listed.keys()).find(differs) {
            let say = |id: Option<&String>| id.map_or("nothing", String::as_str).to_string();
            return Err(Error::conflict(format!(
                "git lists the ref {name} as {}, and its file says {}",
                say(listed.get(name)),
                say(stored.get(name))
            )));
        }
        Ok(listed)
    }

    fn listed_refs(&self) -> Result<BTreeMap<String, String>> {
        let listed = self.text(&[
            "for-each-ref",
            "--format=%(refname) %(objecttype) %(objectname)",
        ])?;
        let mut refs = BTreeMap::new();
        for line in listed.lines() {
            let mut parts = line.rsplitn(3, ' ');
            let (Some(id), Some(kind), Some(name)) = (parts.next(), parts.next(), parts.next())
            else {
                return Err(Error::new(format!("git listed a ref as {line:?}")));
            };
            if kind != "commit" {
                return Err(Error::invalid(format!(
                    "the ref {name} names a {kind}, not a commit"
                )));
            }
            refs.insert(name.to_string(), id.to_string());
        }
        Ok(refs)
    }

    // The commits from the first one to `tip`, in order. Two parents would
    // leave no one order.
    pub fn commits(&self, tip: &str) -> Result<Vec<String>> {
        let listed = self.text(&[
            "rev-list",
            "--topo-order",
            "--reverse",
            "--parents",
            tip,
            "--",
        ])?;
        let mut commits = Vec::new();
        for line in listed.lines() {
            let mut ids = line.split(' ');
            let id = ids.next().unwrap_or_default();
            if ids.count() > 1 {
                return Err(Error::invalid(format!("commit {id} has two parents")));
            }
            commits.push(id.to_string());
        }
        Ok(commits)
    }

    pub fn summaries(&self, tip: &str) -> Result<HashMap<String, Summary>> {
        let out = self.text(&[
            "log",
            "-z",
            "--no-show-signature",
            "--no-color",
            "--encoding=UTF-8",
            "--format=%H%x00%ct%x00%an%x00%s",
            tip,
            "--",
        ])?;
        let fields: Vec<&str> = out.strip_suffix('\0').unwrap_or(&out).split('\0').collect();
        let mut found = HashMap::new();
        for commit in fields.chunks(4) {
            let [id, at, author, subject] = commit else {
                return Err(Error::new("git log ended inside a commit"));
            };
            let at = at
                .parse()
                .map_err(|_| Error::new(format!("git gave commit {id} the time {at:?}")))?;
            found.insert(
                id.to_string(),
                Summary {
                    at,
                    author: author.to_string(),
                    subject: subject.to_string(),
                },
            );
        }
        Ok(found)
    }

    // The commits that `git log --follow` shows for a file, which also goes
    // on through a copy.
    pub fn followed(&self, tip: &str, path: &str) -> Result<Vec<String>> {
        Ok(self
            .text(&[
                "log",
                "--follow",
                "--no-show-signature",
                "--format=%H",
                tip,
                "--",
                path,
            ])?
            .lines()
            .map(str::to_string)
            .collect())
    }

    // The complete file tree of a commit.
    pub fn tree(&self, commit: &str) -> Result<BTreeMap<String, Entry>> {
        let listed = self.bytes(&["ls-tree", "-r", "-z", "--full-tree", commit])?;
        let mut files = BTreeMap::new();
        for line in listed.split(|b| *b == 0).filter(|l| !l.is_empty()) {
            let at = line
                .iter()
                .position(|b| *b == b'\t')
                .ok_or_else(|| Error::new("git listed a file with no name"))?;
            let path = utf8(&line[at + 1..], "a path", commit)?;
            let meta = utf8(&line[..at], "a mode", commit)?;
            let mut meta = meta.split(' ');
            let mode = meta.next().unwrap_or_default();
            let id = meta.nth(1).unwrap_or_default();
            if let Some(entry) = entry(mode, id, &path, commit)? {
                files.insert(path, entry);
            }
        }
        Ok(files)
    }

    pub fn objects(&self) -> Result<Objects> {
        let mut child = git::reader(&self.root, &["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
        let ask = child.stdin.take().expect("piped stdin");
        let answer = BufReader::new(child.stdout.take().expect("piped stdout"));
        Ok(Objects {
            child,
            ask: Some(ask),
            answer,
        })
    }

    // Calls `each` with what every one of `commits` changed against its
    // parent, in the order given, also for a commit that changed nothing. A
    // move is a file that went away in the commit that brought one like it.
    pub fn changes(
        &self,
        commits: &[String],
        mut each: impl FnMut(&str, Vec<FileChange>) -> Result<()>,
    ) -> Result<()> {
        let mut child = git::reader(
            &self.root,
            &[
                "diff-tree",
                "--stdin",
                "--always",
                "--root",
                "--raw",
                "-r",
                "-z",
                "-M",
                "-l0",
                "--no-abbrev",
                "--ignore-submodules=none",
            ],
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
        let mut ask = child.stdin.take().expect("piped stdin");
        let mut lines = Vec::with_capacity(commits.len() * 41);
        for id in commits {
            lines.extend_from_slice(id.as_bytes());
            lines.push(b'\n');
        }
        let writer = std::thread::spawn(move || ask.write_all(&lines));
        let mut out = BufReader::new(child.stdout.take().expect("piped stdout"));
        let read = read_changes(&mut out, commits, &mut each);
        if read.is_err() {
            let _ = child.kill();
        }
        let status = child
            .wait()
            .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
        let _ = writer.join();
        read?;
        if !status.success() {
            return Err(Error::new("git diff-tree failed: its message is above"));
        }
        Ok(())
    }

    fn bytes(&self, args: &[&str]) -> Result<Vec<u8>> {
        let out = git::reader(&self.root, args)
            .output()
            .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
        if !out.status.success() {
            return Err(Error::new(format!(
                "git {} failed in {}: {}",
                args.join(" "),
                self.root.display(),
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        Ok(out.stdout)
    }

    fn text(&self, args: &[&str]) -> Result<String> {
        String::from_utf8(self.bytes(args)?)
            .map_err(|_| Error::invalid(format!("git {} gave text that is not UTF-8", args[0])))
    }

    fn line(&self, args: &[&str]) -> Result<String> {
        Ok(self.text(args)?.trim_end().to_string())
    }
}

// A linked worktree has a HEAD and refs of its own, which no list of the refs
// here names, also when its folder is gone.
fn no_worktrees(git: &Path) -> Result<()> {
    let dir = git.join("worktrees");
    let entries = match std::fs::read_dir(&dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        read => read.map_err(|e| Error::io(&dir, e))?,
    };
    let mut found = Vec::new();
    for entry in entries {
        let path = entry.map_err(|e| Error::io(&dir, e))?.path();
        let at = std::fs::read_to_string(path.join("gitdir")).unwrap_or_default();
        let at = at.trim_end().trim_end_matches("/.git");
        found.push(format!("{} at {at}", path.display()));
    }
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    Err(Error::conflict(format!(
        "the git history has linked worktrees, whose commits may be nowhere else: keep what they hold, then remove them with `git worktree remove`:\n{}",
        found.join("\n")
    )))
}

// Every ref as the files of a git folder hold it: packed-refs, and over it a
// file for each ref that was written since.
fn stored_refs(git: &Path) -> Result<BTreeMap<String, String>> {
    let mut refs = BTreeMap::new();
    let packed = git.join("packed-refs");
    let text = match std::fs::read_to_string(&packed) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        read => read.map_err(|e| Error::io(&packed, e))?,
    };
    // A line with `^` is the commit that the tag above it names.
    for line in text.lines().filter(|l| !l.starts_with(['#', '^'])) {
        match line.split_once(' ') {
            Some((id, name)) if is_id(id) => refs.insert(name.to_string(), id.to_string()),
            _ => {
                return Err(Error::invalid(format!(
                    "{} has the line {line:?}, which names no ref",
                    packed.display()
                )));
            }
        };
    }
    loose_refs(git, "refs", &mut refs)?;
    let names: Vec<String> = refs.keys().cloned().collect();
    for name in names {
        let mut value = refs[&name].clone();
        // Git follows five of them.
        for _ in 0..5 {
            let Some(to) = value.strip_prefix("ref: ") else {
                break;
            };
            value = refs.get(to).cloned().ok_or_else(|| {
                Error::invalid(format!("the ref {name} leads to {to}, which is not there"))
            })?;
        }
        refs.insert(name, value);
    }
    Ok(refs)
}

fn loose_refs(git: &Path, folder: &str, refs: &mut BTreeMap<String, String>) -> Result<()> {
    let dir = git.join(folder);
    for entry in std::fs::read_dir(&dir).map_err(|e| Error::io(&dir, e))? {
        let path = entry.map_err(|e| Error::io(&dir, e))?.path();
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .map(|n| format!("{folder}/{n}"))
            .ok_or_else(|| Error::invalid(format!("{} is not UTF-8", path.display())))?;
        let kind = std::fs::symlink_metadata(&path).map_err(|e| Error::io(&path, e))?;
        if kind.is_dir() {
            loose_refs(git, &name, refs)?;
            continue;
        }
        let text = match kind.is_file() {
            true => std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?,
            false => String::new(),
        };
        let value = text.trim_end();
        if !is_id(value) && !value.starts_with("ref: refs/") {
            return Err(Error::invalid(format!(
                "{} is among the refs and names no commit",
                path.display()
            )));
        }
        refs.insert(name, value.to_string());
    }
    Ok(())
}

fn is_id(text: &str) -> bool {
    text.len() == 40 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

// One git that hands out objects for as long as it is held.
pub(super) struct Objects {
    child: Child,
    ask: Option<ChildStdin>,
    answer: BufReader<ChildStdout>,
}

impl Objects {
    pub fn commit(&mut self, id: &str) -> Result<Commit> {
        let object = self.read(id, "commit")?;
        parse_commit(id, object)
    }

    pub fn text(&mut self, id: &str) -> Result<Vec<u8>> {
        self.read(id, "blob")
    }

    fn read(&mut self, id: &str, wanted: &str) -> Result<Vec<u8>> {
        let failed = |e: std::io::Error| Error::new(format!("git cat-file stopped: {e}"));
        let ask = self.ask.as_mut().expect("open until dropped");
        ask.write_all(format!("{id}\n").as_bytes())
            .and_then(|()| ask.flush())
            .map_err(failed)?;
        let mut head = String::new();
        self.answer.read_line(&mut head).map_err(failed)?;
        let fields: Vec<&str> = head.trim_end().split(' ').collect();
        let size = match fields[..] {
            [_, kind, size] if kind == wanted => size
                .parse::<usize>()
                .map_err(|_| Error::new(format!("git gave {id} the size {size:?}")))?,
            [_, "missing"] => {
                return Err(Error::not_found(format!(
                    "the git history lacks its {wanted} {id}: `git fsck` in the data folder names what else is gone"
                )));
            }
            _ => {
                return Err(Error::new(format!(
                    "git answered {:?} for the {wanted} {id}",
                    head.trim_end()
                )));
            }
        };
        let mut bytes = vec![0; size];
        self.answer.read_exact(&mut bytes).map_err(failed)?;
        let mut end = [0];
        self.answer.read_exact(&mut end).map_err(failed)?;
        Ok(bytes)
    }
}

impl Drop for Objects {
    fn drop(&mut self) {
        self.ask = None;
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn utf8(bytes: &[u8], what: &str, commit: &str) -> Result<String> {
    String::from_utf8(bytes.to_vec()).map_err(|_| {
        Error::invalid(format!(
            "{what} in commit {commit} is not UTF-8: {}",
            String::from_utf8_lossy(bytes)
        ))
    })
}

// What a tree says of a path, None being the mode of no file.
fn entry(mode: &str, id: &str, path: &str, commit: &str) -> Result<Option<Entry>> {
    let kind = match mode {
        "000000" => return Ok(None),
        "100644" => Kind::File { executable: false },
        "100755" => Kind::File { executable: true },
        "120000" => Kind::Link,
        "160000" => {
            return Err(Error::invalid(format!(
                "{path} in commit {commit} is a git repo of its own, whose files the history never held"
            )));
        }
        other => {
            return Err(Error::invalid(format!(
                "{path} in commit {commit} has the mode {other}, which the history cannot hold"
            )));
        }
    };
    Ok(Some(Entry {
        kind,
        text: id.to_string(),
    }))
}

fn read_changes(
    out: &mut impl BufRead,
    commits: &[String],
    each: &mut impl FnMut(&str, Vec<FileChange>) -> Result<()>,
) -> Result<()> {
    let mut wanted = commits.iter();
    let mut current: Option<&String> = None;
    let mut files: Vec<FileChange> = Vec::new();
    while let Some(field) = field(out)? {
        if let Some(meta) = field.strip_prefix(b":") {
            let commit = current.ok_or_else(|| Error::new("git named a file with no commit"))?;
            let meta = utf8(meta, "a mode", commit)?;
            let [old_mode, new_mode, old, new, status] = meta.split(' ').collect::<Vec<_>>()[..]
            else {
                return Err(Error::new(format!("git described a change as {meta:?}")));
            };
            let mut path = || -> Result<String> {
                let bytes = self::field(out)?
                    .ok_or_else(|| Error::new("git diff-tree ended before a path"))?;
                utf8(&bytes, "a path", commit)
            };
            let first = path()?;
            let before = entry(old_mode, old, &first, commit)?;
            if status.starts_with('R') {
                let to = path()?;
                let after = entry(new_mode, new, &to, commit)?;
                files.push(FileChange {
                    path: first.clone(),
                    before,
                    after: None,
                    moved_from: None,
                });
                files.push(FileChange {
                    path: to,
                    before: None,
                    after,
                    moved_from: Some(first),
                });
            } else {
                let after = entry(new_mode, new, &first, commit)?;
                files.push(FileChange {
                    path: first,
                    before,
                    after,
                    moved_from: None,
                });
            }
            continue;
        }
        if let Some(done) = current {
            each(done, std::mem::take(&mut files))?;
        }
        current = wanted.next();
        if current.map(|c| c.as_bytes()) != Some(&field[..]) {
            return Err(Error::new(format!(
                "git diff-tree answered {:?} where commit {} was next",
                String::from_utf8_lossy(&field),
                current.map_or("none", |c| c)
            )));
        }
    }
    if let Some(done) = current {
        each(done, files)?;
    }
    match wanted.next() {
        None => Ok(()),
        Some(left) => Err(Error::new(format!(
            "git diff-tree stopped before commit {left}"
        ))),
    }
}

fn field(out: &mut impl BufRead) -> Result<Option<Vec<u8>>> {
    let mut bytes = Vec::new();
    out.read_until(0, &mut bytes)
        .map_err(|e| Error::new(format!("cannot read from git: {e}")))?;
    match bytes.pop() {
        None => Ok(None),
        Some(0) => Ok(Some(bytes)),
        Some(_) => Err(Error::new("git diff-tree ended inside a field")),
    }
}

fn parse_commit(id: &str, object: Vec<u8>) -> Result<Commit> {
    let broken = |what: &str| Error::invalid(format!("commit {id} has {what}"));
    let text = std::str::from_utf8(&object).map_err(|_| broken("text that is not UTF-8"))?;
    let (head, message) = text.split_once("\n\n").unwrap_or((text, ""));
    let mut tree = None;
    let mut parent = None;
    let mut author = None;
    let mut at = None;
    for line in head.lines() {
        let Some((name, value)) = line.split_once(' ') else {
            continue;
        };
        match name {
            "tree" => tree = Some(value.to_string()),
            "parent" if parent.is_some() => return Err(broken("two parents")),
            "parent" => parent = Some(value.to_string()),
            "author" => {
                author = value.split_once('<').map(|(n, _)| n.trim().to_string());
            }
            "committer" => at = value.rsplit(' ').nth(1).and_then(|t| t.parse().ok()),
            _ => {}
        }
    }
    let subject = message
        .lines()
        .map(str::trim_end)
        .skip_while(|l| l.is_empty())
        .take_while(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    Ok(Commit {
        id: id.to_string(),
        tree: tree.ok_or_else(|| broken("no tree"))?,
        parent,
        at: at.ok_or_else(|| broken("no time"))?,
        author: author.ok_or_else(|| broken("no author"))?,
        subject,
        object,
    })
}
