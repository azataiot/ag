#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::sync::atomic::{AtomicUsize, Ordering};

static COUNTER: AtomicUsize = AtomicUsize::new(0);

pub struct Sandbox {
    pub root: PathBuf,
}

impl Sandbox {
    pub fn new() -> Sandbox {
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let root = std::env::temp_dir().join(format!("a3t-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("home")).unwrap();
        std::fs::write(
            root.join("gitconfig"),
            format!(
                "[user]\n\tname = t\n\temail = t@example.invalid\n[core]\n\texcludesfile = {}\n[init]\n\tdefaultBranch = main\n",
                root.join("global-ignore").display()
            ),
        )
        .unwrap();
        // The remotes that an old store and its vault name, as `ag setup`
        // left them, for `ag server import` and the legacy reader.
        for remote in ["store.git", "vault.git"] {
            git(
                &root,
                &["init", "--quiet", "--bare", "--initial-branch=main", remote],
            );
        }
        Sandbox { root }
    }

    pub fn remote(&self, name: &str) -> String {
        self.root.join(name).display().to_string()
    }

    pub fn cache_home(&self, machine: &str) -> PathBuf {
        self.root.join("home").join(format!("store-{machine}"))
    }

    pub fn az(&self, machine: &str, cwd: &Path, args: &[&str]) -> Output {
        self.run_as(env!("CARGO_BIN_EXE_ag"), machine, cwd, args)
    }

    pub fn run_as(&self, bin: &str, machine: &str, cwd: &Path, args: &[&str]) -> Output {
        self.command(bin, machine, cwd, args).output().unwrap()
    }

    pub fn command(&self, bin: &str, machine: &str, cwd: &Path, args: &[&str]) -> Command {
        let mut cmd = Command::new(bin);
        cmd.args(args)
            .current_dir(cwd)
            .env("HOME", self.root.join("home"))
            .env("AG_HOME", self.cache_home(machine))
            .env("TMPDIR", self.tmp())
            .env(
                "AG_CONFIG_DIR",
                self.root.join("home").join(format!("config-{machine}")),
            )
            .env(
                "AG_RECOVERY_FILE",
                self.root.join("home").join(format!("recovery-{machine}")),
            )
            .env("AG_IDENTITY_KEYCHAIN_FILE", self.identity_file(machine))
            .env("GIT_CONFIG_GLOBAL", self.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env_remove("XDG_CONFIG_HOME")
            .env_remove("CODEX_HOME")
            .env_remove("CLAUDE_CONFIG_DIR")
            .env(
                "AG_CLIENT_HOME",
                self.root.join("home").join(format!("ag-{machine}")),
            )
            .env_remove("AG_SERVER_URL")
            .env_remove("AG_TOKEN")
            .env_remove("AG_SERVER_HOME");
        // A variable that the shell of the test sets under its former name
        // must not reach the command.
        for var in LEGACY_VARS {
            cmd.env_remove(var);
        }
        for var in REPO_VARS.iter().chain(&AGENT_VARS) {
            cmd.env_remove(var);
        }
        cmd
    }

    pub fn git(&self, dir: &Path, args: &[&str]) -> String {
        git_env(&self.root, dir, args)
    }

    pub fn repo(&self, name: &str, toml: &str) -> PathBuf {
        let dir = self.root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git_env(&self.root, &dir, &["init", "--quiet"]);
        std::fs::write(dir.join("ag.toml"), toml).unwrap();
        dir
    }
}

impl Sandbox {
    // Each server of this sandbox writes its stderr to a file of its own here.
    fn server_stderr(&self) -> PathBuf {
        self.root.join("server-stderr")
    }

    // Runs while the test fails, on its thread, so the lines land in the
    // output of that test.
    fn show_server_stderr(&self) {
        let Ok(files) = std::fs::read_dir(self.server_stderr()) else {
            return;
        };
        let mut files: Vec<PathBuf> = files.flatten().map(|f| f.path()).collect();
        files.sort();
        for file in files {
            let name = file.file_name().unwrap_or_default().to_string_lossy();
            let server = name.split_once(' ').map_or(&*name, |(_, addr)| addr);
            match std::fs::read(&file) {
                Ok(said) => eprintln!(
                    "---- stderr of the server {server}\n{}\n----",
                    String::from_utf8_lossy(&said).trim_end()
                ),
                Err(e) => eprintln!("---- stderr of the server {server} cannot be read: {e}"),
            }
        }
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // A panic that leaves here would end the whole test process, and
            // `eprintln!` panics when stderr is closed.
            let show = std::panic::AssertUnwindSafe(|| self.show_server_stderr());
            let _ = std::panic::catch_unwind(show);
        }
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

// A test may run under a git hook or `rebase --exec`, which export these.
// Inherited, they send the sandbox's git calls to the real repo. The list is
// what `git rev-parse --local-env-vars` prints, plus GIT_NAMESPACE.
pub const REPO_VARS: [&str; 16] = [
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

// A test may run inside an agent shell, which exports these. Inherited, they
// give every reply and record the name of that agent.
pub const AGENT_VARS: [&str; 8] = [
    "CLAUDE_PID",
    "AG_AGENT",
    "A3T_AGENT",
    "CODEX_THREAD_ID",
    "GROK_SESSION_ID",
    "ANTIGRAVITY_CONVERSATION_ID",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDECODE",
];

// The former names of the variables ag reads, which still work for one
// release.
pub const LEGACY_VARS: [&str; 12] = [
    "A3T_HOME",
    "A3T_CONFIG_DIR",
    "A3T_RECOVERY_FILE",
    "A3T_IDENTITY_KEYCHAIN_FILE",
    "A3T_KEYCHAIN_WAIT_MS",
    "A3T_HF_COMMAND",
    "A3T_RELEASE_REPO",
    "A3T_RELEASE_API",
    "A3T_WT_PATH",
    "A3T_WT_FORMAT",
    "A3T_WT_BASE",
    "A3T_WT_INCLUDE",
];

pub fn git_command() -> Command {
    let mut cmd = Command::new("git");
    for var in REPO_VARS {
        cmd.env_remove(var);
    }
    // A test commit must not need the git identity of the machine it runs on.
    for who in ["AUTHOR", "COMMITTER"] {
        cmd.env(format!("GIT_{who}_NAME"), "t");
        cmd.env(format!("GIT_{who}_EMAIL"), "t@example.invalid");
    }
    cmd
}

pub fn git(dir: &Path, args: &[&str]) -> String {
    let out = git_command()
        .arg("-C")
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn git_env(sandbox_root: &Path, dir: &Path, args: &[&str]) -> String {
    let out = git_command()
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", sandbox_root.join("gitconfig"))
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn assert_ok(out: &Output) {
    assert!(
        out.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

pub fn stdout(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).to_string()
}

pub fn which(name: &str) -> Result<PathBuf, ()> {
    std::env::var_os("PATH")
        .and_then(|paths| {
            std::env::split_paths(&paths)
                .map(|p| p.join(name))
                .find(|p| p.is_file())
        })
        .ok_or(())
}

pub fn page_of(s: &Sandbox, machine: &str, path: &str) -> String {
    let (status, body) = served(s, machine, path);
    assert_eq!(status, 200, "{path}: {body}");
    body
}

// A page of a machine's home as the web view shows it, which is the ag
// server's only: a fresh server holds the home's doc folders as they are
// on disk, and Ana reads the page there.
pub fn served(s: &Sandbox, machine: &str, path: &str) -> (u16, String) {
    static SERVED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = SERVED.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let data = s.root.join(format!("served-{n}"));
    assert_ok(&s.server_cmd(&data, &["init"]));
    let added = s.server_cmd(&data, &["person", "add", "Ana"]);
    assert_ok(&added);
    let token = stdout(&added).lines().nth(1).unwrap().to_string();
    let home = s.cache_home(machine);
    for folder in ["projects", "user"] {
        if home.join(folder).exists() {
            let copied = std::process::Command::new("cp")
                .arg("-a")
                .arg(home.join(folder))
                .arg(&data)
                .status()
                .unwrap();
            assert!(copied.success(), "cannot copy {folder}");
        }
    }
    let server = ServerData { data, token }.start(s);
    server.get(path)
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

impl Sandbox {
    pub fn az_input(&self, machine: &str, cwd: &Path, args: &[&str], input: &str) -> Output {
        use std::io::Write;
        let mut child = self
            .command(env!("CARGO_BIN_EXE_ag"), machine, cwd, args)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(input.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    }

    pub fn tmp(&self) -> PathBuf {
        let dir = self.root.join("tmp");
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn config_dir(&self, machine: &str) -> PathBuf {
        self.root.join("home").join(format!("config-{machine}"))
    }

    // Stands in for the keychain item that holds the machine key.
    pub fn identity_file(&self, machine: &str) -> PathBuf {
        self.root
            .join("home")
            .join(format!("keychain-identity-{machine}"))
    }

    // A machine as it was before the ag server: its old store with a vault
    // that holds its key, and a checkout of the project app.
    pub fn old_machine(&self, machine: &str) -> (OldStore, PathBuf) {
        let old = OldStore::new(self, machine).with_vault(self);
        old.project("app").commit();
        let repo = self.repo(&format!("app-{machine}"), "[project]\nname = \"app\"\n");
        (old, repo)
    }

    // A machine of Ana's on the server: connected, its keys made and its
    // device registered by `ag key init`, and a checkout of the project app.
    pub fn machine(&self, server: &TestServer, machine: &str) -> PathBuf {
        self.connect(server, machine);
        assert_ok(&self.az(machine, &self.root, &["key", "init"]));
        self.repo(&format!("app-{machine}"), "[project]\nname = \"app\"\n")
    }

    // A server with Ana and the project app on it.
    pub fn app_server(&self) -> TestServer {
        self.server_seeded(|data| std::fs::create_dir_all(data.join("projects/app/docs")).unwrap())
    }
}

// A `git` in front of the real one that logs each command that opens a
// connection to the remote. With BEFORE_FIRST_PUSH it runs that script one
// time, right before the first push.
pub fn counting_git(s: &Sandbox) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let real = which("git").unwrap();
    let bin = s.root.join("counting-bin");
    let log = s.root.join("network.log");
    write(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in ls-remote|fetch|push) echo \"$a\" >> \"{log}\"; if [ \"$a\" = push ] && [ -n \"$BEFORE_FIRST_PUSH\" ] && [ ! -e \"{log}.raced\" ]; then : > \"{log}.raced\"; sh \"$BEFORE_FIRST_PUSH\"; fi; break;; esac; done\nexec \"{real}\" \"$@\"\n",
            log = log.display(),
            real = real.display(),
        ),
    );
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

pub fn path_with(bin: &Path) -> std::ffi::OsString {
    std::env::join_paths(
        std::iter::once(bin.to_path_buf())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap()
}

// A `gh` that serves `release download` from <root>/releases/<tag>/, where
// <root>/releases/latest names the latest tag. It logs each call, and the
// mode of each --dir in <root>/gh-dirs.log. With FAKE_GH_NO_LOGIN, `auth
// status` and each download fail. FAKE_GH_DURING_ARCHIVE names a script that
// it runs before it serves an archive.
pub fn fake_gh(s: &Sandbox) -> (PathBuf, PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = s.root.join("gh-bin");
    let log = s.root.join("gh.log");
    write(
        &bin.join("gh"),
        &format!(
            r#"#!/bin/sh
echo "$*" >> "{log}"
if [ "$1 $2" = "auth status" ]; then
  [ -z "$FAKE_GH_NO_LOGIN" ] || {{ echo "You are not logged into any GitHub hosts." >&2; exit 1; }}
  exit 0
fi
[ "$1 $2" = "release download" ] || {{ echo "fake gh: unknown command: $*" >&2; exit 2; }}
[ -z "$FAKE_GH_NO_LOGIN" ] || {{ echo "HTTP 404: Not Found" >&2; exit 1; }}
shift 2
tag= pattern= dir=.
while [ $# -gt 0 ]; do
  case "$1" in
    --repo) shift ;;
    --pattern) pattern=$2; shift ;;
    --dir) dir=$2; shift ;;
    -*) echo "fake gh: unknown flag $1" >&2; exit 2 ;;
    *) tag=$1 ;;
  esac
  shift
done
[ -n "$tag" ] || tag=$(cat "{releases}/latest")
[ -d "{releases}/$tag" ] || {{ echo "release not found" >&2; exit 1; }}
mkdir -p "$dir"
{{ stat -c %a "$dir" 2>/dev/null || stat -f %Lp "$dir"; }} >> "{dirs}"
case "$pattern" in
  *.tar.gz) [ -z "$FAKE_GH_DURING_ARCHIVE" ] || sh "$FAKE_GH_DURING_ARCHIVE" || exit 1 ;;
esac
found=
for f in "{releases}/$tag"/$pattern; do
  [ -e "$f" ] || continue
  cp "$f" "$dir/" || exit 1
  found=1
done
[ -n "$found" ] || {{ echo "no assets match the file pattern" >&2; exit 1; }}
"#,
            log = log.display(),
            dirs = s.root.join("gh-dirs.log").display(),
            releases = s.root.join("releases").display(),
        ),
    );
    std::fs::set_permissions(bin.join("gh"), std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

// A stand-in for the GitHub release API and its downloads, over plain HTTP
// on 127.0.0.1, serving <root>/releases/<tag>/ as fake_gh does. Each asset
// URL redirects once, as GitHub's do. It logs the path of each request to
// <root>/http.log. When <root>/http-status holds a status code, it answers
// each API call with that code, and <root>/download-status does the same
// for each file. When <root>/during-archive.sh exists, it
// runs that script before it serves an archive, and answers 500 if the
// script cannot run or fails. Dropping the server stops its thread.
pub struct ReleaseServer {
    pub url: String,
    addr: std::net::SocketAddr,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for ReleaseServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so that it sees the stop.
        let _ = std::net::TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

pub fn fake_release_server(s: &Sandbox) -> ReleaseServer {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{addr}");
    let root = s.root.clone();
    let served = url.clone();
    let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let stopped = stop.clone();
    let thread = std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            if stopped.load(Ordering::SeqCst) {
                break;
            }
            // A request that stalls fails the test instead of hanging it.
            let timeout = Some(std::time::Duration::from_secs(30));
            let _ = stream.set_read_timeout(timeout);
            let _ = stream.set_write_timeout(timeout);
            if let Err(e) = serve_release(&root, &served, stream) {
                eprintln!("fake release server: {e}");
            }
        }
    });
    ReleaseServer {
        url,
        addr,
        stop,
        thread: Some(thread),
    }
}

fn serve_release(root: &Path, base: &str, stream: std::net::TcpStream) -> std::io::Result<()> {
    use std::io::{BufRead, Write};
    let mut reader = std::io::BufReader::new(stream.try_clone()?);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    loop {
        let mut line = String::new();
        if reader.read_line(&mut line)? == 0 || line.trim().is_empty() {
            break;
        }
    }
    let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
    let mut log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(root.join("http.log"))?;
    writeln!(log, "{path}")?;
    let releases = root.join("releases");
    let safe = |part: &str| !part.is_empty() && part != "." && part != ".." && !part.contains('/');
    let parts: Vec<&str> = path.trim_start_matches('/').split('/').collect();
    let (status, headers, body): (u16, String, Vec<u8>) = match parts[..] {
        ["repos", _, _, "releases", ..] => {
            let forced = std::fs::read_to_string(root.join("http-status")).ok();
            let tag = match parts[4..] {
                ["latest"] => std::fs::read_to_string(releases.join("latest"))
                    .map(|t| t.trim().to_string())
                    .ok(),
                ["tags", tag] if safe(tag) => Some(tag.to_string()),
                _ => None,
            };
            match (forced, tag) {
                (Some(code), _) => (
                    code.trim().parse().unwrap_or(500),
                    String::new(),
                    b"{}".to_vec(),
                ),
                (None, Some(tag)) if releases.join(&tag).is_dir() => {
                    let mut names: Vec<String> = std::fs::read_dir(releases.join(&tag))?
                        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                        .collect();
                    names.sort();
                    let assets: Vec<serde_json::Value> = names
                        .iter()
                        .map(|n| {
                            serde_json::json!({
                                "name": n,
                                "browser_download_url": format!("{base}/download/{tag}/{n}"),
                            })
                        })
                        .collect();
                    let json = serde_json::json!({"tag_name": tag, "assets": assets});
                    (200, String::new(), json.to_string().into_bytes())
                }
                _ => (404, String::new(), br#"{"message":"Not Found"}"#.to_vec()),
            }
        }
        ["download", tag, name] if safe(tag) && safe(name) => (
            302,
            format!("Location: {base}/files/{tag}/{name}\r\n"),
            Vec::new(),
        ),
        ["files", tag, name] if safe(tag) && safe(name) => {
            let script = root.join("during-archive.sh");
            if name.ends_with(".tar.gz") && script.exists() {
                let ran = std::process::Command::new("sh").arg(&script).status();
                if !matches!(ran, Ok(status) if status.success()) {
                    let why = format!("during-archive.sh failed: {ran:?}");
                    eprintln!("fake release server: {why}");
                    return respond(stream, 500, "", why.as_bytes());
                }
            }
            let forced = std::fs::read_to_string(root.join("download-status")).ok();
            if let Some(code) = forced {
                let code = code.trim().parse().unwrap_or(500);
                return respond(stream, code, "", b"");
            }
            match std::fs::read(releases.join(tag).join(name)) {
                Ok(bytes) => (200, String::new(), bytes),
                Err(_) => (404, String::new(), b"Not Found".to_vec()),
            }
        }
        _ => (404, String::new(), b"Not Found".to_vec()),
    };
    respond(stream, status, &headers, &body)
}

fn respond(
    mut out: std::net::TcpStream,
    status: u16,
    headers: &str,
    body: &[u8],
) -> std::io::Result<()> {
    use std::io::Write;
    write!(
        out,
        "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n{headers}\r\n",
        body.len()
    )?;
    out.write_all(body)?;
    out.flush()
}

pub fn release_target() -> &'static str {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        other => panic!("no release build for {other:?}"),
    }
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

// Release v<version>: an `az` script that leaves <root>/ran-<version> and
// prints `prints`, packed with tar,
// and a checksum file in the form of sha256sum, with a line for the other
// target first.
pub fn release(s: &Sandbox, version: &str, prints: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = s.root.join("releases").join(format!("v{version}"));
    let staging = s.root.join("staging").join(version);
    write(
        &staging.join("az"),
        &format!(
            "#!/bin/sh\n: > \"{}\"\necho \"{prints}\"\n",
            s.root.join(format!("ran-{version}")).display()
        ),
    );
    std::fs::set_permissions(staging.join("az"), std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    let archive = format!("az-{}.tar.gz", release_target());
    let out = Command::new("tar")
        .arg("-czf")
        .arg(dir.join(&archive))
        .arg("-C")
        .arg(&staging)
        .arg("az")
        .output()
        .unwrap();
    assert_ok(&out);
    let other = if release_target() == "aarch64-apple-darwin" {
        "x86_64-unknown-linux-gnu"
    } else {
        "aarch64-apple-darwin"
    };
    let hash = sha256_hex(&std::fs::read(dir.join(&archive)).unwrap());
    std::fs::write(
        dir.join(format!("az_{version}_checksums.txt")),
        format!("{}  az-{other}.tar.gz\n{hash}  {archive}\n", "1".repeat(64)),
    )
    .unwrap();
    dir
}

pub fn latest(s: &Sandbox, version: &str) {
    write(&s.root.join("releases/latest"), &format!("v{version}\n"));
}

// A running `ag server`, killed when dropped.
pub struct Running {
    pub child: std::process::Child,
    pub base: String,
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

// Starts the server of a data folder on a free port, as the machine "host".
pub fn start(sb: &Sandbox, data: &str) -> Running {
    start_with(sb, data, &[])
}

// Starts the server with more `ag server start` flags, such as --allow-host.
pub fn start_with(sb: &Sandbox, data: &str, flags: &[&str]) -> Running {
    start_with_env(sb, data, flags, &[])
}

pub fn start_with_env(sb: &Sandbox, data: &str, flags: &[&str], env: &[(&str, &str)]) -> Running {
    use std::io::BufRead;
    let mut args = vec!["server", "--data", data, "start", "--listen", "127.0.0.1:0"];
    args.extend_from_slice(flags);
    let logs = sb.server_stderr();
    std::fs::create_dir_all(&logs).unwrap();
    let number = format!("{:06}", COUNTER.fetch_add(1, Ordering::SeqCst));
    let log = logs.join(format!("{number} that did not start"));
    let mut child = sb
        .command(env!("CARGO_BIN_EXE_ag"), "host", &sb.root, &args)
        .envs(env.iter().copied())
        .stdout(std::process::Stdio::piped())
        .stderr(std::fs::File::create(&log).unwrap())
        .spawn()
        .unwrap();
    let mut line = String::new();
    std::io::BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let addr = line
        .trim()
        .strip_prefix("listening on ")
        .unwrap()
        .to_string();
    std::fs::rename(&log, logs.join(format!("{number} {addr}"))).unwrap();
    Running {
        child,
        base: format!("http://{addr}"),
    }
}

// A server data folder with Ana in it, before the server starts.
#[derive(Clone)]
pub struct ServerData {
    pub data: PathBuf,
    // Ana's token.
    pub token: String,
}

impl ServerData {
    pub fn start(&self, sb: &Sandbox) -> TestServer {
        self.start_with(sb, &[])
    }

    pub fn start_with(&self, sb: &Sandbox, flags: &[&str]) -> TestServer {
        let running = start_with(sb, self.data.to_str().unwrap(), flags);
        TestServer {
            base: running.base.clone(),
            running,
            data: self.data.clone(),
            token: self.token.clone(),
        }
    }
}

// A test server: a data folder with one person, Ana, and the server running
// on it.
pub struct TestServer {
    pub running: Running,
    pub base: String,
    pub data: PathBuf,
    // Ana's token.
    pub token: String,
}

impl Sandbox {
    // Runs `ag server --data <dir> ARGS` as the machine "host".
    pub fn server_cmd(&self, data: &Path, args: &[&str]) -> Output {
        let data = data.to_str().unwrap();
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        self.az("host", &self.root, &all)
    }

    // A server in `server-data` with Ana as its first person, started.
    pub fn server(&self) -> TestServer {
        self.server_data().start(self)
    }

    // A server data folder with Ana as its first person, not started yet:
    // what a test writes there by hand before `start` the server indexes
    // at its start.
    pub fn server_data(&self) -> ServerData {
        let data = self.root.join("server-data");
        assert_ok(&self.server_cmd(&data, &["init"]));
        let added = self.server_cmd(&data, &["person", "add", "Ana"]);
        assert_ok(&added);
        let token = stdout(&added).lines().nth(1).unwrap().to_string();
        ServerData { data, token }
    }

    // A server whose data folder `seed` fills by hand before it starts.
    pub fn server_seeded(&self, seed: impl FnOnce(&Path)) -> TestServer {
        let data = self.server_data();
        seed(&data.data);
        data.start(self)
    }

    // Points a machine at the server and logs it in with a token.
    pub fn connect_with(&self, server: &TestServer, machine: &str, token: &str) {
        assert_ok(&self.az(
            machine,
            &self.root,
            &["remote", "set", &server.base, "--machine", machine],
        ));
        assert_ok(&self.az_input(
            machine,
            &self.root,
            &["remote", "login"],
            &format!("{token}\n"),
        ));
    }

    // Points a machine at the server as Ana.
    pub fn connect(&self, server: &TestServer, machine: &str) {
        self.connect_with(server, machine, &server.token);
    }
}

fn web_agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

// The web view as Ana sees it: each request carries her token as a bearer
// header, as a signed-in browser carries its cookie.
impl TestServer {
    pub fn bearer(&self) -> String {
        format!("Bearer {}", self.token)
    }

    // A page: its status and its text.
    pub fn get(&self, path: &str) -> (u16, String) {
        let (status, _, body) = self.fetch(path);
        (status, body)
    }

    // A page: its status, its headers and its text.
    pub fn fetch(&self, path: &str) -> (u16, Vec<(String, String)>, String) {
        let mut resp = web_agent()
            .get(&format!("{}{path}", self.base))
            .header("Authorization", &self.bearer())
            .call()
            .unwrap();
        let status = resp.status().as_u16();
        let headers = resp
            .headers()
            .iter()
            .map(|(k, v)| (k.as_str().to_string(), v.to_str().unwrap_or("").to_string()))
            .collect();
        (
            status,
            headers,
            resp.body_mut().read_to_string().unwrap_or_default(),
        )
    }

    // A form sent from a page of the server itself.
    pub fn post(&self, path: &str, form: &[(&str, &str)]) -> u16 {
        self.post_from(&self.base, path, form)
    }

    // A form sent from a page of `origin`.
    pub fn post_from(&self, origin: &str, path: &str, form: &[(&str, &str)]) -> u16 {
        web_agent()
            .post(&format!("{}{path}", self.base))
            .header("Origin", origin)
            .header("Authorization", &self.bearer())
            .send_form(form.iter().copied())
            .unwrap()
            .status()
            .as_u16()
    }

    // Reads into the index what a test wrote by hand after the start.
    pub fn reindex(&self, sb: &Sandbox) {
        assert_ok(&sb.server_cmd(&self.data, &["reindex"]));
    }
}

impl Sandbox {
    // The home folders of a machine that keeps no store: what a command
    // needs to know the machine, and nothing that a sync would share.
    pub fn cache(&self, machine: &str) -> PathBuf {
        let home = self.cache_home(machine);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::write(
            home.join("config.toml"),
            format!("machine = \"{machine}\"\n\n[remotes]\nstore = \"\"\n"),
        )
        .unwrap();
        std::fs::create_dir_all(self.root.join("home").join(format!("ag-{machine}"))).unwrap();
        home
    }
}

// A store as a machine kept it before the ag server, made on disk without
// `ag setup`: a git repo with the config.toml, the ignores and the folders
// that setup gives a store, at the machine's AG_HOME. For `ag server
// import`, the legacy reader and `ag migrate --vault`.
pub struct OldStore {
    pub root: PathBuf,
    pub machine: String,
    sandbox_root: PathBuf,
}

impl OldStore {
    pub fn new(sb: &Sandbox, machine: &str) -> OldStore {
        OldStore::at(sb, machine, sb.cache_home(machine))
    }

    // An old store of a machine in another folder, as a server's `[legacy]
    // stores` may name one.
    pub fn at(sb: &Sandbox, machine: &str, root: PathBuf) -> OldStore {
        std::fs::create_dir_all(&root).unwrap();
        let store = OldStore {
            root,
            machine: machine.to_string(),
            sandbox_root: sb.root.clone(),
        };
        store.git(&["init", "--quiet", "-b", "main"]);
        store.git(&["remote", "add", "origin", &sb.remote("store.git")]);
        for folder in ["projects", "user", "skills", "memory"] {
            std::fs::create_dir_all(store.root.join(folder)).unwrap();
        }
        // What `ag setup` wrote in the machine's own config folder.
        let settings = sb.config_dir(machine).join("config.toml");
        if !settings.exists() {
            write(
                &settings,
                "[owner]\nname = \"sam\"\n\n[hub]\nnamespace = \"acme\"\ntoken = \"HUB_TOKEN\"\n",
            );
        }
        let mut ignore = ag_core::home::STORE_IGNORES.join("\n");
        ignore.push('\n');
        std::fs::write(store.root.join(".gitignore"), ignore).unwrap();
        std::fs::write(
            store.root.join("config.toml"),
            format!(
                "machine = \"{machine}\"\n\n[remotes]\nstore = \"{}\"\n",
                sb.remote("store.git")
            ),
        )
        .unwrap();
        store
    }

    pub fn git(&self, args: &[&str]) -> String {
        git_env(&self.sandbox_root, &self.root, args)
    }

    // A file at a path inside the store.
    pub fn file(&self, rel: &str, body: &str) -> &Self {
        write(&self.root.join(rel), body);
        self
    }

    // A project's folders, as `ag init` makes them in a store.
    pub fn project(&self, name: &str) -> &Self {
        for folder in ag_core::home::PROJECT_FOLDERS {
            std::fs::create_dir_all(self.root.join("projects").join(name).join(folder)).unwrap();
        }
        self
    }

    // The global secrets that each project may use, kept in the store's
    // settings as `ag secrets allow` kept them.
    pub fn allowed_globals(&self, lists: &[(&str, &[&str])]) -> &Self {
        let mut text = String::from("[secrets.allow]\n");
        for (project, names) in lists {
            let names: Vec<String> = names.iter().map(|n| format!("\"{n}\"")).collect();
            text.push_str(&format!("{project} = [{}]\n", names.join(", ")));
        }
        self.file("user/settings.toml", &text)
    }

    // Commits all as a sync of this machine did.
    pub fn commit(&self) -> &Self {
        self.git(&["add", "-A"]);
        let subject = format!("{}{}", ag_core::docs::COMMIT_PREFIX, self.machine);
        self.git(&["commit", "--quiet", "--allow-empty", "-m", &subject]);
        self
    }

    pub fn vault(&self) -> PathBuf {
        self.root.join("vault")
    }

    // The vault as `ag key init` leaves it: a git repo of its own, with this
    // machine's public key in recipients/ and its signer in signers/. The
    // machine key goes where the sandbox keeps it in place of the keychain,
    // and the signing key into the machine's config folder.
    pub fn with_vault(self, sb: &Sandbox) -> Self {
        use age::secrecy::ExposeSecret;
        let vault = self.vault();
        std::fs::create_dir_all(&vault).unwrap();
        git_env(
            &self.sandbox_root,
            &vault,
            &["init", "--quiet", "-b", "main"],
        );
        git_env(
            &self.sandbox_root,
            &vault,
            &["remote", "add", "origin", &sb.remote("vault.git")],
        );
        let mut ignore = ag_core::home::VAULT_IGNORES.join("\n");
        ignore.push('\n');
        std::fs::write(vault.join(".gitignore"), ignore).unwrap();

        let identity = age::pq::Identity::generate();
        write(
            &sb.identity_file(&self.machine),
            &format!("{}\n", identity.to_string().expose_secret()),
        );
        let tag: String = self
            .machine
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect::<String>()
            .to_lowercase();
        write(
            &vault.join("recipients").join(&tag),
            &format!("{}\n", identity.to_public()),
        );
        let config = sb.config_dir(&self.machine);
        std::fs::create_dir_all(&config).unwrap();
        let signing = config.join("signing");
        let out = Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C"])
            .arg(format!("{}@a3t", self.machine))
            .arg("-f")
            .arg(&signing)
            .output()
            .unwrap();
        assert_ok(&out);
        let public = std::fs::read_to_string(signing.with_extension("pub")).unwrap();
        let mut fields = public.split_whitespace();
        let (kind, blob) = (fields.next().unwrap(), fields.next().unwrap());
        write(
            &vault.join("signers").join(&tag),
            &format!("{}@a3t namespaces=\"git\" {kind} {blob}\n", self.machine),
        );
        self.commit_vault("key init");

        let config_toml = self.root.join("config.toml");
        let mut text = std::fs::read_to_string(&config_toml).unwrap();
        text.push_str(&format!("vault = \"{}\"\n", sb.remote("vault.git")));
        std::fs::write(config_toml, text).unwrap();
        self
    }

    // A version of a secret in a layer of the vault: `global`, or
    // `projects/<project>/<env>`. It is sealed to the vault's recipients
    // and named as `ag secrets set` names it, then committed.
    pub fn secret(&self, layer: &str, name: &str, value: &str) -> &Self {
        use std::str::FromStr;
        let vault = self.vault();
        let mut recipients = Vec::new();
        for file in ag_core::secrets::keys::files_in(&vault.join("recipients")) {
            let line = std::fs::read_to_string(file).unwrap();
            recipients.push(age::pq::Recipient::from_str(line.trim()).unwrap());
        }
        let item = vault.join(layer).join(name);
        std::fs::create_dir_all(&item).unwrap();
        let last = ag_core::secrets::store::versions(&item)
            .unwrap()
            .last()
            .and_then(|v| v.file.split_once('-').map(|(s, _)| s.to_string()));
        let stamp = ag_core::secrets::stamp::now_after(last.as_deref());
        let file = format!(
            "{stamp}-{}.value.age",
            ag_core::secrets::store::machine_tag(&self.machine)
        );
        let payload = ag_core::secrets::crypto::Payload::value(value.as_bytes().to_vec());
        let sealed = ag_core::secrets::crypto::seal(&recipients, &payload).unwrap();
        std::fs::write(item.join(file), sealed).unwrap();
        self.commit_vault(&format!("set {name}"));
        self
    }

    fn commit_vault(&self, subject: &str) {
        let vault = self.vault();
        git_env(&self.sandbox_root, &vault, &["add", "-A"]);
        git_env(
            &self.sandbox_root,
            &vault,
            &["commit", "--quiet", "--allow-empty", "-m", subject],
        );
    }
}

/// What the first hidden field with this name holds on a page.
pub fn field<'a>(html: &'a str, name: &str) -> &'a str {
    let rest = html
        .split_once(&format!("name=\"{name}\" value=\""))
        .unwrap_or_else(|| panic!("no field {name} in {html}"))
        .1;
    rest.split_once('"').unwrap().0
}
