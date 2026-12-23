use crate::{Error, Result};
use std::path::Path;
use std::process::{Command, Output};

// a3t names its repo with `-C`. A variable inherited from a git hook or a
// `rebase --exec` would send every call to another repo instead. The list is
// what `git rev-parse --local-env-vars` prints, plus GIT_NAMESPACE.
const REPO_VARS: [&str; 16] = [
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
    "GIT_CONFIG",
    "GIT_CONFIG_PARAMETERS",
    "GIT_CONFIG_COUNT",
    "GIT_OBJECT_DIRECTORY",
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_IMPLICIT_WORK_TREE",
    "GIT_GRAFT_FILE",
    "GIT_INDEX_FILE",
    "GIT_NO_REPLACE_OBJECTS",
    "GIT_REPLACE_REF_BASE",
    "GIT_PREFIX",
    "GIT_SHALLOW_FILE",
    "GIT_COMMON_DIR",
    "GIT_NAMESPACE",
];

fn git() -> Command {
    let mut cmd = Command::new("git");
    for var in REPO_VARS {
        cmd.env_remove(var);
    }
    cmd
}

fn output_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<Output> {
    git()
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .envs(env.iter().copied())
        .output()
        .map_err(|e| Error::new(format!("cannot run git: {e}")))
}

fn output(dir: &Path, args: &[&str]) -> Result<Output> {
    output_with(dir, args, &[])
}

fn stdout_of(dir: &Path, args: &[&str], out: Output) -> Result<String> {
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).to_string());
    }
    Err(Error::new(format!(
        "git {} failed in {}: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

pub fn run_raw(dir: &Path, args: &[&str]) -> Result<String> {
    stdout_of(dir, args, output(dir, args)?)
}

// A read for a web page never reaches the network: in a partial clone, git
// would otherwise fetch a missing object while the page waits. It reads only
// `dir/.git`, so a store without one never falls back to a repo above it,
// also when `dir` is a symlink.
fn output_offline(dir: &Path, args: &[&str]) -> Result<Output> {
    let git_dir = dir.join(".git");
    let git_dir = git_dir.to_string_lossy();
    output_with(
        dir,
        args,
        &[("GIT_NO_LAZY_FETCH", "1"), ("GIT_DIR", &git_dir)],
    )
}

// A git that reads the history of `dir` exactly as it was written, for a
// caller that talks to it over pipes: no replaced objects, no network, and no
// lock or index that git would refresh by the way.
pub(crate) fn reader(dir: &Path, args: &[&str]) -> Command {
    let mut cmd = git();
    cmd.arg("-C")
        .arg(dir)
        // Git otherwise maps a whole pack of the history into memory.
        .args(["-c", "core.packedGitWindowSize=8m"])
        .args(["-c", "core.packedGitLimit=32m"])
        .args(["-c", "core.deltaBaseCacheLimit=16m"])
        .args(args)
        .env("GIT_DIR", dir.join(".git"))
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_NO_REPLACE_OBJECTS", "1")
        .env("GIT_OPTIONAL_LOCKS", "0");
    cmd
}

pub fn run_offline(dir: &Path, args: &[&str]) -> Result<String> {
    stdout_of(dir, args, output_offline(dir, args)?)
}

// `rev-parse --verify --quiet` exits 1 when HEAD has no commit yet, and 128
// when git itself fails, so a broken repo is never taken for a new one.
pub fn head_id(dir: &Path) -> Result<Option<String>> {
    let args = ["rev-parse", "--verify", "--quiet", "HEAD"];
    let out = output_offline(dir, &args)?;
    match out.status.code() {
        Some(1) => Ok(None),
        _ => stdout_of(dir, &args, out).map(|s| Some(s.trim().to_string())),
    }
}

pub fn head_exists(dir: &Path) -> Result<bool> {
    head_id(dir).map(|id| id.is_some())
}

// The bytes of the file at `path` in `commit`, or None when the commit holds
// no file there.
pub fn blob(dir: &Path, commit: &str, path: &str) -> Result<Option<Vec<u8>>> {
    let spec = format!("{commit}:{path}");
    if !succeeds(dir, &["cat-file", "-e", &spec]) {
        return Ok(None);
    }
    let args = ["cat-file", "blob", &spec];
    let out = output(dir, &args)?;
    if out.status.success() {
        return Ok(Some(out.stdout));
    }
    stdout_of(dir, &args, out).map(|_| None)
}

// A three-way merge of one text file. `git merge-file` exits with the number
// of conflicts it marked, capped at 127, so a status from 1 to 127 is a
// result, not a failure. True when the merge is clean.
pub fn merge_file(
    dir: &Path,
    ours: &Path,
    base: &Path,
    theirs: &Path,
    labels: [&str; 3],
    union: bool,
) -> Result<(Vec<u8>, bool)> {
    let (ours, base, theirs) = (
        ours.to_string_lossy(),
        base.to_string_lossy(),
        theirs.to_string_lossy(),
    );
    let mut args = vec!["merge-file", "-p"];
    if union {
        args.push("--union");
    }
    args.extend([
        "-L", labels[0], "-L", labels[1], "-L", labels[2], &ours, &base, &theirs,
    ]);
    let out = output(dir, &args)?;
    match out.status.code() {
        Some(0) => Ok((out.stdout, true)),
        Some(n) if (1..=127).contains(&n) => Ok((out.stdout, false)),
        _ => stdout_of(dir, &args, out).map(|_| (Vec::new(), false)),
    }
}

pub fn run(dir: &Path, args: &[&str]) -> Result<String> {
    run_with(dir, args, &[])
}

pub fn run_with(dir: &Path, args: &[&str], env: &[(&str, &str)]) -> Result<String> {
    let out = output_with(dir, args, env)?;
    if out.status.success() {
        return Ok(String::from_utf8_lossy(&out.stdout).trim_end().to_string());
    }
    Err(Error::new(format!(
        "git {} failed in {}: {}",
        args.join(" "),
        dir.display(),
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

// One SSH connection serves every command of a sync, and the next sync in
// the ten minutes after it. A new connection for each command is most of
// the time of a sync.
const SHARED_SSH: &str = "ssh -o ControlMaster=auto -o ControlPersist=600 -o ControlPath=";

// The folder for the socket of the shared connection. OpenSSH stops when it
// cannot make the socket, so the folder must take a new file from this user:
// a file is made there and removed. A socket path holds 103 bytes on macOS,
// and the name that OpenSSH makes first takes 62 of them: `/a3t-`, 40 of
// `%C`, and a suffix of 17. Git gives the command to a shell, so the path
// has only characters that a shell reads as they are. SSH starts in another
// folder, so the path is a full one.
fn socket_folder() -> Option<String> {
    let folder = Path::new(&std::env::var_os("HOME")?).join(".ssh");
    let name = folder.to_str()?;
    let plain = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"/._-".contains(&b));
    if !folder.is_absolute() || !plain || name.len() > 40 {
        return None;
    }
    let probe = folder.join(format!("a3t-probe-{}", std::process::id()));
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
        .ok()?;
    let _ = std::fs::remove_file(&probe);
    Some(name.to_string())
}

// A command that reaches the remote. An SSH command that the owner chose, in
// the environment or in the git config, stays as it is.
pub fn run_remote(dir: &Path, args: &[&str]) -> Result<String> {
    let owner_chose = ["GIT_SSH_COMMAND", "GIT_SSH"]
        .iter()
        .any(|name| std::env::var_os(name).is_some())
        || succeeds(dir, &["config", "--get", "core.sshCommand"]);
    // The socket path names the folder that was examined. OpenSSH reads `~`
    // from the user database, which can differ from HOME.
    let shared = socket_folder()
        .filter(|_| !owner_chose)
        .map(|folder| format!("{SHARED_SSH}{folder}/a3t-%C"));
    let env: Vec<(&str, &str)> = shared
        .iter()
        .map(|command| ("GIT_SSH_COMMAND", command.as_str()))
        .collect();
    let out = output_with(dir, args, &env)?;
    stdout_of(dir, args, out).map(|text| text.trim_end().to_string())
}

// A command that reads its input, such as a pathspec list too long for the
// command line.
pub fn run_input(dir: &Path, args: &[&str], input: &[u8]) -> Result<String> {
    use std::io::Write;
    let mut child = git()
        .arg("-C")
        .arg(dir)
        .args(["-c", "core.quotePath=false"])
        .args(args)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
    let mut stdin = child.stdin.take().expect("piped stdin");
    let input = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&input));
    let out = child
        .wait_with_output()
        .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
    let _ = writer.join();
    stdout_of(dir, args, out).map(|text| text.trim_end().to_string())
}

pub fn succeeds(dir: &Path, args: &[&str]) -> bool {
    output(dir, args)
        .map(|o| o.status.success())
        .unwrap_or(false)
}

pub fn clone(remote: &str, dest: &Path) -> Result<()> {
    let out = git()
        .arg("clone")
        .arg("--quiet")
        .arg("--")
        .arg(remote)
        .arg(dest)
        .output()
        .map_err(|e| Error::new(format!("cannot run git: {e}")))?;
    if out.status.success() {
        return Ok(());
    }
    Err(Error::new(format!(
        "git clone {remote} failed: {}",
        String::from_utf8_lossy(&out.stderr).trim()
    )))
}

pub fn has_commits(dir: &Path) -> bool {
    succeeds(dir, &["rev-parse", "--verify", "--quiet", "HEAD"])
}

// The short form of git changes when a tag has the name of the branch.
pub fn branch(dir: &Path) -> Result<String> {
    let head = run(dir, &["symbolic-ref", "HEAD"])?;
    match head.strip_prefix("refs/heads/") {
        Some(branch) => Ok(branch.to_string()),
        None => Err(Error::new(format!(
            "HEAD of {} is {head}, not a branch",
            dir.display()
        ))),
    }
}

pub fn origin(dir: &Path) -> Option<String> {
    run(dir, &["remote", "get-url", "origin"]).ok()
}

#[cfg(test)]
mod tests {
    use super::{clone, merge_file};

    #[test]
    fn merge_file_reports_markers_past_the_capped_conflict_count() {
        let root = std::env::temp_dir().join(format!(
            "a3t-git-merge-file-test-{}",
            crate::fs_util::unique_tag()
        ));
        std::fs::create_dir_all(&root).unwrap();
        // 300 conflicts, more than the 127 that `git merge-file` counts.
        let side = |tag: &str| -> String {
            (0..300)
                .map(|i| {
                    let context: String = (0..8).map(|j| format!("ctx{i}-{j}\n")).collect();
                    format!("{tag}{i}\n{context}")
                })
                .collect()
        };
        for name in ["ours", "base", "theirs"] {
            std::fs::write(root.join(name), side(name)).unwrap();
        }
        let (merged, clean) = merge_file(
            &root,
            &root.join("ours"),
            &root.join("base"),
            &root.join("theirs"),
            ["ours", "base", "theirs"],
            false,
        )
        .unwrap();
        assert!(!clean);
        let marked = String::from_utf8(merged).unwrap();
        assert_eq!(marked.matches("<<<<<<< ours").count(), 300);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn clone_treats_leading_dash_remote_as_positional_not_option() {
        let root = std::env::temp_dir().join(format!(
            "a3t-git-clone-test-{}",
            crate::fs_util::unique_tag()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let dest = root.join("dest");
        let remote = "--not-a-git-clone-option";
        let err = clone(remote, &dest).unwrap_err().to_string();
        assert!(
            err.contains("does not exist") && !err.contains("unknown option"),
            "git parsed leading-dash remote as an option: {err}"
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
