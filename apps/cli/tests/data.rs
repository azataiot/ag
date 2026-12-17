mod common;

use common::*;
use std::io::{Read, Write};
use std::path::PathBuf;

const TOKEN: &str = "hf_stub_token_value_1234567890";
const SHA: &str = "9f356859e2f33095b0361ea71369d7c65edd53ca";
const UPLOADED: &str = "1111111111111111111111111111111111111111";
const TOML: &str = "[project]\nname = \"myapp\"\n\n[secrets]\nglobal = [\"HUB_TOKEN\"]\n";

// The hub answers the head of a repo from `heads/<kind>s/<repo>`, which the
// stub client writes on every upload, as a real hub would.
fn hub(heads: PathBuf) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let mut stream = stream;
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let authed = request
                .to_lowercase()
                .contains(&format!("authorization: bearer {}", TOKEN.to_lowercase()));
            let head = request
                .strip_prefix("GET /api/")
                .and_then(|r| r.split_once("/revision/main "))
                .and_then(|(repo, _)| std::fs::read_to_string(heads.join(repo)).ok());
            let (status, body) = match (authed, head) {
                (false, _) => ("401 Unauthorized", "{}".to_string()),
                (true, Some(sha)) => ("200 OK", format!("{{\"sha\":\"{}\"}}", sha.trim())),
                (true, None) => ("404 Not Found", "{}".to_string()),
            };
            let _ = write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
        }
    });
    format!("http://{addr}")
}

fn set_head(s: &Sandbox, kind: &str, repo: &str, sha: &str) {
    write(&s.root.join(format!("heads/{kind}s/{repo}")), sha);
}

fn stub_hf(s: &Sandbox) -> PathBuf {
    let path = s.root.join("hf-stub");
    let log = s.root.join("hf.log");
    write(
        &path,
        &format!(
            r#"#!/bin/sh
if [ "$HF_TOKEN" = "{token}" ]; then t=match; else t=wrong; fi
{{ printf 'args:'; for a in "$@"; do printf ' [%s]' "$a"; done; printf '\n'; printf 'token:%s endpoint:%s staging:%s\n' "$t" "$HF_ENDPOINT" "${{HUGGINGFACE_CO_STAGING:-}}"; }} >> {log}
if [ -n "${{HF_STUB_FAIL:-}}" ]; then echo "request failed with token $HF_TOKEN" >&2; exit 3; fi
if [ "$1" = upload ]; then
  repo="$2"; commit="${{STUB_COMMIT:-{uploaded}}}"
  while [ $# -gt 0 ]; do [ "$1" = --repo-type ] && kind="$2"; shift; done
  mkdir -p "$(dirname "{heads}/${{kind}}s/$repo")" && printf '%s' "$commit" > "{heads}/${{kind}}s/$repo"
  printf 'Uploaded\n  url: %s/datasets/%s/commit/%s\n' "$HF_ENDPOINT" "$repo" "$commit"
fi
if [ "$1" = download ]; then
  while [ $# -gt 0 ]; do [ "$1" = --local-dir ] && dir="$2"; [ "$1" = --revision ] && rev="$2"; shift; done
  [ -n "${{STUB_SERVE_REV:-}}" ] && rev="$STUB_SERVE_REV"
  mkdir -p "$dir/.cache/huggingface/download" && printf 'row\n' > "$dir/a.txt"
  printf '%s\netag\n1.0\n' "$rev" > "$dir/.cache/huggingface/download/a.txt.metadata"
  if [ -n "${{STUB_LOCKED_DIR:-}}" ]; then
    mkdir -p "$dir/.cache/huggingface/download/sub"
    printf 'other\netag\n1.0\n' > "$dir/.cache/huggingface/download/sub/b.txt.metadata"
    chmod 000 "$dir/.cache/huggingface/download/sub"
  fi
  if [ -n "${{STUB_LOCKED_ROOT:-}}" ]; then chmod 000 "$dir/.cache/huggingface"; fi
  if [ -n "${{STUB_PLANT_LINK:-}}" ]; then ln -s /nonexistent "$STUB_PLANT_LINK"; fi
fi
exit 0
"#,
            log = log.display(),
            heads = s.root.join("heads").display(),
            token = TOKEN,
            uploaded = UPLOADED,
        ),
    );
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}

fn hf_log(s: &Sandbox) -> String {
    std::fs::read_to_string(s.root.join("hf.log")).unwrap_or_default()
}

struct Setup {
    s: Sandbox,
    server: TestServer,
    repo: PathBuf,
    stub: PathBuf,
}

// A server with the project myapp and its hub, the machine alpha with its
// keys and the hub token, and a checkout of myapp.
fn setup() -> Setup {
    let s = Sandbox::new();
    let server =
        s.server_seeded(|data| std::fs::create_dir_all(data.join("projects/myapp/docs")).unwrap());
    s.connect(&server, "alpha");
    assert_ok(&s.az("alpha", &s.root, &["key", "init"]));
    let repo = s.repo("work", TOML);
    assert_ok(&s.az_input(
        "alpha",
        &repo,
        &["secrets", "set", "--global", "HUB_TOKEN"],
        TOKEN,
    ));
    set_head(&s, "model", "acme/myapp-ocr-model", SHA);
    let endpoint = hub(s.root.join("heads"));
    assert_ok(&s.az(
        "alpha",
        &repo,
        &[
            "data",
            "hub",
            "--endpoint",
            &endpoint,
            "--namespace",
            "acme",
            "--token-name",
            "HUB_TOKEN",
        ],
    ));
    let stub = stub_hf(&s);
    Setup {
        s,
        server,
        repo,
        stub,
    }
}

// A pointer file as the server keeps it.
fn pointer_file(t: &Setup, name: &str) -> PathBuf {
    t.server
        .data
        .join(format!("projects/myapp/datasets/{name}.toml"))
}

fn run_with(t: &Setup, args: &[&str], vars: &[(&str, &str)]) -> std::process::Output {
    let full = [&["data"], args].concat();
    let mut cmd =
        t.s.command(env!("CARGO_BIN_EXE_ag"), "alpha", &t.repo, &full);
    cmd.env("A3T_HF_COMMAND", &t.stub);
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

fn run_data(t: &Setup, args: &[&str], fail: bool) -> std::process::Output {
    let vars: &[(&str, &str)] = if fail { &[("HF_STUB_FAIL", "1")] } else { &[] };
    run_with(t, args, vars)
}

fn data(t: &Setup, args: &[&str]) -> std::process::Output {
    run_data(t, args, false)
}

fn kept(t: &Setup) -> PathBuf {
    let dir = t.s.root.join("datasets/ocr-lines");
    write(&dir.join("a.txt"), "row\n");
    write(&dir.join("sub/b.txt"), "more\n");
    dir
}

fn pointer(t: &Setup, name: &str) -> String {
    std::fs::read_to_string(pointer_file(t, name)).unwrap()
}

#[test]
fn push_uploads_with_the_token_in_the_environment_and_pins_the_revision() {
    let t = setup();
    let dir = kept(&t);
    let d = dir.display().to_string();
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert_ok(&out);
    let log = hf_log(&t.s);
    assert!(log.contains("[upload] [acme/myapp-ocr-lines]"), "{log}");
    assert!(
        log.contains(&format!("[{d}] [.]")) && log.contains("[--repo-type] [dataset]"),
        "{log}"
    );
    assert!(
        log.contains("token:match") && !log.contains("token:wrong"),
        "{log}"
    );
    assert!(log.contains("[--delete] [*]"), "{log}");
    let p = pointer(&t, "ocr-lines");
    assert!(
        p.contains(&format!("revision = \"{UPLOADED}\"")),
        "the uploaded commit: {p}"
    );
    assert!(
        p.contains("machine = \"alpha\"") && p.contains("files = 2") && p.contains("bytes = 9"),
        "{p}"
    );
    assert!(!stdout(&out).contains(TOKEN) && !stderr(&out).contains(TOKEN));
}

#[test]
fn push_without_a_real_kept_copy_is_refused_and_uploads_nothing() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let none = data(&t, &["push", "ocr-lines", &d]);
    assert!(!none.status.success());
    assert!(stderr(&none).contains("--keep"), "{}", stderr(&none));
    let missing = t.s.root.join("nowhere").display().to_string();
    let bad = data(&t, &["push", "ocr-lines", &d, "--keep", &missing]);
    assert!(!bad.status.success());
    assert_eq!(hf_log(&t.s), "");
    assert_ok(&t.s.az("alpha", &t.repo, &["data", "hub", "--second-copy", "true"]));
    assert_ok(&data(&t, &["push", "ocr-lines", &d]));
}

#[test]
fn pull_downloads_the_pinned_revision_into_an_ignored_folder() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    assert_ok(&data(&t, &["pull", "ocr-lines"]));
    let log = hf_log(&t.s);
    let target = t.repo.canonicalize().unwrap().join("data/ocr-lines");
    let want = format!(
        "[download] [acme/myapp-ocr-lines] [--repo-type] [dataset] [--revision] [{UPLOADED}] [--local-dir] ["
    );
    assert!(log.contains(&want), "{log}");
    assert!(target.join("a.txt").is_file());
    write(&target.join("stale.txt"), "old\n");
    let wrong = run_with(&t, &["pull", "ocr-lines"], &[("STUB_SERVE_REV", SHA)]);
    assert!(
        !wrong.status.success(),
        "a pull that got another revision must fail"
    );
    assert!(
        target.join("stale.txt").is_file(),
        "a failed pull keeps the old folder"
    );
    assert_ok(&data(&t, &["pull", "ocr-lines"]));
    assert!(
        !target.join("stale.txt").exists(),
        "a pull replaces the folder whole"
    );
    let status = git_env(
        &t.s.root,
        &t.repo,
        &["status", "--porcelain", "--untracked-files=all"],
    );
    assert!(!status.contains("data/"), "{status}");
}

#[test]
fn add_pins_the_head_revision_never_main() {
    let t = setup();
    assert_ok(&data(
        &t,
        &[
            "add",
            "ocr-model",
            "acme/myapp-ocr-model",
            "--kind",
            "model",
            "--keep-note",
            "rebuilt by train.py",
        ],
    ));
    let p = pointer(&t, "ocr-model");
    assert!(
        p.contains(&format!("revision = \"{SHA}\"")) && p.contains("kind = \"model\""),
        "{p}"
    );
    assert!(!p.contains("\"main\""), "{p}");
}

#[test]
fn a_failing_client_never_shows_the_token() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let out = run_data(&t, &["push", "ocr-lines", &d, "--keep", &d], true);
    assert!(!out.status.success());
    let all = format!("{}{}", stdout(&out), stderr(&out));
    assert!(
        all.contains("request failed") && !all.contains(TOKEN),
        "{all}"
    );
}

#[test]
fn list_checks_the_kept_copy_on_its_machine() {
    let t = setup();
    let dir = kept(&t);
    let d = dir.display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let list = stdout(&data(&t, &["list"]));
    assert!(
        list.contains("ocr-lines")
            && list.contains("111111111111")
            && list.contains("kept copy ok"),
        "{list}"
    );
    std::fs::remove_file(dir.join("sub/b.txt")).unwrap();
    assert!(stdout(&data(&t, &["list"])).contains("kept copy changed"));
    let doctor = stdout(&t.s.az("alpha", &t.repo, &["doctor"]));
    assert!(
        doctor.contains("dataset ocr-lines: kept copy changed"),
        "{doctor}"
    );
    std::fs::rename(&dir, t.s.root.join("moved")).unwrap();
    assert!(stdout(&data(&t, &["list"])).contains("kept copy missing"));
}

#[test]
fn another_machine_sees_the_dataset_unverified() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    t.s.connect(&t.server, "beta");
    let beta = t.s.repo("work-beta", TOML);
    let list = stdout(&t.s.az("beta", &beta, &["data", "list"]));
    assert!(
        list.contains("ocr-lines") && list.contains("kept copy unverified"),
        "{list}"
    );
}

#[test]
fn the_project_page_lists_datasets() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let (_, html) = t.server.get("/p/myapp");
    assert!(
        html.contains("<h2>Datasets</h2>")
            && html.contains("acme/myapp-ocr-lines")
            && html.contains("111111111111"),
        "{html}"
    );
}

#[test]
fn a_project_without_the_token_opt_in_is_told_what_to_add() {
    let t = setup();
    std::fs::write(t.repo.join("az.toml"), "[project]\nname = \"myapp\"\n").unwrap();
    let d = kept(&t).display().to_string();
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("ag secrets allow HUB_TOKEN"),
        "{}",
        stderr(&out)
    );
    assert_eq!(hf_log(&t.s), "");

    assert_ok(&t.s.az("alpha", &t.repo, &["secrets", "allow", "HUB_TOKEN"]));
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    assert!(hf_log(&t.s).contains("token:match"), "{}", hf_log(&t.s));
}

#[test]
fn review_round_one_holes_are_closed() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let same = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert_ok(&same);
    assert!(
        stdout(&same).contains("nothing changed"),
        "{}",
        stdout(&same)
    );

    assert_ok(&data(
        &t,
        &[
            "add",
            "base",
            "acme/myapp-ocr-model",
            "--kind",
            "model",
            "--keep-note",
            "recipe",
        ],
    ));
    let switch = data(&t, &["push", "base", &d, "--kind", "dataset", "--keep", &d]);
    assert!(!switch.status.success(), "a push must not change the kind");

    let dash = t.s.root.join("--help");
    write(&dash, "x\n");
    let dash_arg = dash.display().to_string();
    let out = data(&t, &["push", "lines", &dash_arg, "--keep", &dash_arg]);
    assert!(!out.status.success());

    let long = "a".repeat(41);
    for (repo, rev) in [("acme/myapp-ocr-lines", long.as_str()), ("acme/..", SHA)] {
        let out = data(
            &t,
            &["add", "bad", repo, "--revision", rev, "--keep-note", "x"],
        );
        assert!(!out.status.success(), "{repo} {rev}");
    }

    let linked = t.s.root.join("linked");
    std::fs::create_dir_all(&linked).unwrap();
    write(&t.s.root.join("shard.bin"), "abc");
    std::os::unix::fs::symlink(t.s.root.join("shard.bin"), linked.join("shard.bin")).unwrap();
    let l = linked.display().to_string();
    assert_ok(&data(&t, &["push", "linked", &l, "--keep", &l]));
    std::fs::remove_file(t.s.root.join("shard.bin")).unwrap();
    let list = stdout(&data(&t, &["list"]));
    assert!(
        list.lines()
            .any(|x| x.starts_with("linked") && !x.contains("kept copy ok")),
        "{list}"
    );

    let data_dir = t.repo.join("data");
    std::fs::create_dir_all(data_dir.join("other")).unwrap();
    std::os::unix::fs::symlink(data_dir.join("other"), data_dir.join("ocr-lines")).unwrap();
    let out = data(&t, &["pull", "ocr-lines"]);
    assert!(!out.status.success());
    assert!(!data_dir.join("other/a.txt").exists());

    let ptr = pointer_file(&t, "ocr-lines");
    std::fs::write(&ptr, "<<<<<<< ours\nrepo = \"x\"\n").unwrap();
    let list = stdout(&data(&t, &["list"]));
    assert!(
        list.contains("ocr-lines") && list.contains("unreadable"),
        "{list}"
    );
    let doctor = stdout(&t.s.az("alpha", &t.repo, &["doctor"]));
    assert!(doctor.contains("dataset ocr-lines: unreadable"), "{doctor}");
}

#[test]
fn pull_never_replaces_a_folder_it_did_not_make() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let mine = t.repo.join("data/ocr-lines");
    write(&mine.join("notes.txt"), "mine\n");
    let out = data(&t, &["pull", "ocr-lines"]);
    assert!(!out.status.success(), "a folder a3t did not pull is kept");
    assert!(mine.join("notes.txt").is_file());
    let root = t.repo.display().to_string();
    let out = data(&t, &["pull", "ocr-lines", "--to", &root]);
    assert!(!out.status.success(), "the checkout is never a target");
    assert!(t.repo.join(".git").is_dir() && t.repo.join("az.toml").is_file());
    let empty = t.s.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let e = empty.display().to_string();
    assert_ok(&data(&t, &["pull", "ocr-lines", "--to", &e]));
    assert_ok(&data(&t, &["pull", "ocr-lines", "--to", &e]));
    assert!(empty.join("a.txt").is_file());
}

#[test]
fn the_hub_client_never_inherits_the_staging_override() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let out = run_with(
        &t,
        &["push", "ocr-lines", &d, "--keep", &d],
        &[("HUGGINGFACE_CO_STAGING", "1")],
    );
    assert_ok(&out);
    let log = hf_log(&t.s);
    assert!(
        log.contains("staging:\n") && !log.contains("staging:1"),
        "{log}"
    );
}

#[test]
fn a_first_push_onto_an_existing_hub_repo_is_refused() {
    let t = setup();
    set_head(&t.s, "dataset", "acme/myapp-taken", SHA);
    let d = kept(&t).display().to_string();
    let out = data(&t, &["push", "taken", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ag data add"), "{}", stderr(&out));
    assert_eq!(hf_log(&t.s), "");
    assert_ok(&data(
        &t,
        &["add", "taken", "acme/myapp-taken", "--keep", &d],
    ));
    assert_ok(&data(&t, &["push", "taken", &d, "--keep", &d]));
}

#[test]
fn a_folder_push_refuses_a_linked_folder_the_client_would_skip() {
    let t = setup();
    let dir = kept(&t);
    let shards = t.s.root.join("shards");
    write(&shards.join("s1.bin"), "abc");
    std::os::unix::fs::symlink(&shards, dir.join("shards")).unwrap();
    let d = dir.display().to_string();
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("shards"), "{}", stderr(&out));
    assert_eq!(hf_log(&t.s), "");
}

#[test]
fn a_pointer_that_does_not_parse_blocks_a_push() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let ptr = pointer_file(&t, "ocr-lines");
    let conflicted = "<<<<<<< ours\nkind = \"model\"\n";
    write(&ptr, conflicted);
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ocr-lines.toml"), "{}", stderr(&out));
    assert_eq!(hf_log(&t.s), "");
    assert_eq!(std::fs::read_to_string(&ptr).unwrap(), conflicted);
}

#[test]
fn a_pointer_with_a_bad_revision_is_unreadable_not_a_crash() {
    let t = setup();
    let ptr = pointer_file(&t, "odd");
    write(
        &ptr,
        "repo = \"acme/myapp-odd\"\nkind = \"dataset\"\nrevision = \"aaaaaaaaaaa\u{e9}\"\npushed_at = \"x\"\n",
    );
    let list = data(&t, &["list"]);
    assert_ok(&list);
    assert!(stdout(&list).contains("odd") && stdout(&list).contains("unreadable"));
    let (_, html) = t.server.get("/p/myapp");
    assert!(html.contains("<h2>"), "{html}");
}

#[test]
fn a_linked_pointer_or_datasets_folder_is_never_written_through() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let outside = t.s.root.join("outside.toml");
    write(&outside, "keep me\n");
    let datasets = t.server.data.join("projects/myapp/datasets");
    std::fs::create_dir_all(&datasets).unwrap();
    std::os::unix::fs::symlink(&outside, datasets.join("ocr-lines.toml")).unwrap();
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "keep me\n");
    assert_eq!(hf_log(&t.s), "");
    std::fs::remove_file(datasets.join("ocr-lines.toml")).unwrap();
    std::fs::remove_dir(&datasets).unwrap();
    let elsewhere = t.s.root.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::os::unix::fs::symlink(&elsewhere, &datasets).unwrap();
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert!(std::fs::read_dir(&elsewhere).unwrap().next().is_none());
    assert_eq!(hf_log(&t.s), "");
}

#[test]
fn pull_keeps_every_existing_exclude_rule() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let exclude = t.repo.join(".git/info/exclude");
    let mut before = std::fs::read(&exclude).unwrap_or_default();
    before.extend_from_slice(b"caf\xe9.log\n");
    std::fs::write(&exclude, &before).unwrap();
    assert_ok(&data(&t, &["pull", "ocr-lines"]));
    let after = std::fs::read(&exclude).unwrap();
    assert!(after.starts_with(&before), "old rules kept");
    assert!(String::from_utf8_lossy(&after).contains("/data/ocr-lines"));
}

#[test]
fn add_refuses_repo_ids_the_client_rejects() {
    let t = setup();
    for repo in [
        "acme/a..b",
        "acme/a--b",
        "acme/ab-",
        "acme/ab.",
        "acme/ab.git",
    ] {
        let out = data(
            &t,
            &["add", "bad", repo, "--revision", SHA, "--keep-note", "x"],
        );
        assert!(!out.status.success(), "{repo}");
    }
    let long = format!("acme/{}", "a".repeat(97));
    let out = data(
        &t,
        &["add", "bad", &long, "--revision", SHA, "--keep-note", "x"],
    );
    assert!(!out.status.success());
}

#[test]
fn pull_checks_metadata_it_cannot_read() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let out = run_with(&t, &["pull", "ocr-lines"], &[("STUB_LOCKED_DIR", "1")]);
    let data_dir = t.repo.join("data");
    for e in std::fs::read_dir(&data_dir).into_iter().flatten().flatten() {
        let locked = e.path().join(".cache/huggingface/download/sub");
        if locked.exists() {
            std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o755))
                .unwrap();
        }
    }
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(!data_dir.join("ocr-lines").exists());
}

#[test]
fn the_pull_mark_stays_outside_the_dataset() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    assert_ok(&data(&t, &["pull", "ocr-lines"]));
    let target = t.repo.join("data/ocr-lines");
    let mut stack = vec![target.clone()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap().flatten() {
            assert!(
                !e.file_name().to_string_lossy().contains("a3t"),
                "{}",
                e.path().display()
            );
            if e.file_type().unwrap().is_dir() {
                stack.push(e.path());
            }
        }
    }
    assert_ok(&data(&t, &["pull", "ocr-lines"]));
    let other = t.s.root.join("other");
    write(&other.join("notes.txt"), "mine\n");
    std::os::unix::fs::symlink(target.join(".cache"), other.join(".cache")).unwrap();
    let o = other.display().to_string();
    let out = data(&t, &["pull", "ocr-lines", "--to", &o]);
    assert!(!out.status.success());
    assert!(other.join("notes.txt").is_file());
}

#[test]
fn pull_refuses_a_target_with_parent_steps() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let name = t.repo.file_name().unwrap().to_string_lossy().to_string();
    let sneaky = t.s.root.join("missing").join("..").join(&name);
    let out = data(
        &t,
        &["pull", "ocr-lines", "--to", &sneaky.display().to_string()],
    );
    assert!(!out.status.success());
    assert!(t.repo.join(".git").is_dir() && t.repo.join("az.toml").is_file());
}

#[test]
fn a_refused_first_model_push_names_the_kind_to_add() {
    let t = setup();
    set_head(&t.s, "model", "acme/myapp-taken", SHA);
    let d = kept(&t).display().to_string();
    let out = data(&t, &["push", "taken", &d, "--kind", "model", "--keep", &d]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("--kind model"), "{}", stderr(&out));
}

#[test]
fn add_never_overwrites_a_pointer_that_does_not_parse() {
    let t = setup();
    let ptr = pointer_file(&t, "ocr-lines");
    let conflicted = "<<<<<<< ours\nkind = \"model\"\n";
    write(&ptr, conflicted);
    let out = data(
        &t,
        &[
            "add",
            "ocr-lines",
            "acme/myapp-ocr-lines",
            "--revision",
            SHA,
            "--keep-note",
            "x",
        ],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ocr-lines.toml"), "{}", stderr(&out));
    assert_eq!(std::fs::read_to_string(&ptr).unwrap(), conflicted);
}

#[test]
fn pull_reports_a_metadata_folder_it_cannot_open() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let out = run_with(&t, &["pull", "ocr-lines"], &[("STUB_LOCKED_ROOT", "1")]);
    for e in std::fs::read_dir(t.repo.join("data"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let locked = e.path().join(".cache/huggingface");
        let _ =
            std::fs::set_permissions(&locked, std::os::unix::fs::PermissionsExt::from_mode(0o755));
    }
    assert!(!out.status.success());
    assert!(stderr(&out).contains("cannot check"), "{}", stderr(&out));
}

#[test]
fn an_exclude_rule_with_a_crlf_ending_counts_as_present() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let exclude = t.repo.join(".git/info/exclude");
    std::fs::write(&exclude, b"/data/ocr-lines\r\n!/data/ocr-lines\r\n").unwrap();
    let before = std::fs::read(&exclude).unwrap();
    assert_ok(&data(&t, &["pull", "ocr-lines"]));
    let after = std::fs::read(&exclude).unwrap();
    assert!(after.starts_with(&before));
    let added = String::from_utf8_lossy(&after[before.len()..]).to_string();
    assert!(!added.lines().any(|l| l == "/data/ocr-lines"), "{added}");
}

#[test]
fn a_mark_left_by_a_moved_folder_does_not_cover_a_new_one() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let out = t.s.root.join("out");
    let o = out.display().to_string();
    assert_ok(&data(&t, &["pull", "ocr-lines", "--to", &o]));
    std::fs::rename(&out, t.s.root.join("archive")).unwrap();
    write(&out.join("notes.txt"), "mine\n");
    let res = data(&t, &["pull", "ocr-lines", "--to", &o]);
    assert!(!res.status.success());
    assert!(out.join("notes.txt").is_file());
}

#[test]
fn a_link_that_appears_during_the_download_is_never_replaced() {
    let t = setup();
    let d = kept(&t).display().to_string();
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let out = t.s.root.join("out");
    let o = out.display().to_string();
    let res = run_with(
        &t,
        &["pull", "ocr-lines", "--to", &o],
        &[("STUB_PLANT_LINK", &o)],
    );
    assert!(!res.status.success());
    assert!(
        std::fs::symlink_metadata(&out)
            .unwrap()
            .file_type()
            .is_symlink()
    );
}

#[test]
fn push_refuses_a_kept_copy_that_differs_from_the_source() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let fewer = t.s.root.join("fewer");
    write(&fewer.join("a.txt"), "row\n");
    let bigger = t.s.root.join("bigger");
    write(&bigger.join("a.txt"), "row and more\n");
    write(&bigger.join("sub/b.txt"), "more\n");
    let empty = t.s.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    for other in [&fewer, &bigger, &empty] {
        let k = other.display().to_string();
        let out = data(&t, &["push", "ocr-lines", &d, "--keep", &k]);
        assert!(!out.status.success(), "{k}: {}", stdout(&out));
        let hint = if other == &empty {
            "empty"
        } else {
            "--keep-any"
        };
        assert!(stderr(&out).contains(hint), "{}", stderr(&out));
    }
    assert_eq!(hf_log(&t.s), "");
}

#[test]
fn a_kept_copy_in_another_form_is_never_ok_and_still_measured() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let archive = t.s.root.join("ocr-lines.tar.zst");
    write(&archive, "compressed bytes\n");
    let a = archive.display().to_string();
    let no_note = data(&t, &["push", "ocr-lines", &d, "--keep", &a, "--keep-any"]);
    assert!(!no_note.status.success());
    assert!(
        stderr(&no_note).contains("--keep-note"),
        "{}",
        stderr(&no_note)
    );
    let empty = t.s.root.join("empty.tar.zst");
    write(&empty, "");
    let e = empty.display().to_string();
    let hollow = data(
        &t,
        &[
            "push",
            "ocr-lines",
            &d,
            "--keep",
            &e,
            "--keep-any",
            "--keep-note",
            "an archive",
        ],
    );
    assert!(!hollow.status.success());
    assert_eq!(hf_log(&t.s), "");
    assert_ok(&data(
        &t,
        &[
            "push",
            "ocr-lines",
            &d,
            "--keep",
            &a,
            "--keep-any",
            "--keep-note",
            "an archive",
        ],
    ));
    assert!(pointer(&t, "ocr-lines").contains("other_form = true"));
    let list = stdout(&data(&t, &["list"]));
    assert!(list.contains("kept copy unverified (other form)"), "{list}");
    write(&archive, "compressed bytes, changed\n");
    assert!(stdout(&data(&t, &["list"])).contains("kept copy changed"));
    std::fs::rename(&archive, t.s.root.join("moved.tar.zst")).unwrap();
    assert!(stdout(&data(&t, &["list"])).contains("kept copy missing"));
}

#[test]
fn doctor_names_a_kept_copy_it_cannot_verify() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let archive = t.s.root.join("lines.tar.zst");
    write(&archive, "compressed bytes\n");
    let a = archive.display().to_string();
    assert_ok(&data(
        &t,
        &[
            "push",
            "lines",
            &d,
            "--keep",
            &a,
            "--keep-any",
            "--keep-note",
            "an archive",
        ],
    ));
    assert_ok(&data(
        &t,
        &["push", "rebuilt", &d, "--keep-note", "rebuilt by export.py"],
    ));
    assert_ok(&data(&t, &["push", "ocr-lines", &d, "--keep", &d]));
    let doctor = stdout(&t.s.az("alpha", &t.repo, &["doctor"]));
    assert!(
        doctor.contains("dataset lines: kept copy unverified (other form)"),
        "{doctor}"
    );
    assert!(
        doctor.contains("dataset rebuilt: kept copy unverified (a note)"),
        "{doctor}"
    );
    assert!(!doctor.contains("dataset ocr-lines"), "{doctor}");
}

#[test]
fn add_refuses_an_empty_kept_copy() {
    let t = setup();
    let empty = t.s.root.join("empty");
    std::fs::create_dir_all(&empty).unwrap();
    let e = empty.display().to_string();
    let out = data(
        &t,
        &[
            "add",
            "model",
            "acme/myapp-ocr-model",
            "--kind",
            "model",
            "--keep",
            &e,
        ],
    );
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("empty"), "{}", stderr(&out));
}

#[test]
fn a_blank_keep_note_is_refused() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let archive = t.s.root.join("lines.tar.zst");
    write(&archive, "compressed bytes\n");
    let a = archive.display().to_string();
    for args in [
        vec![
            "push",
            "lines",
            &d,
            "--keep",
            &a,
            "--keep-any",
            "--keep-note",
            "",
        ],
        vec!["push", "lines", &d, "--keep-note", "   "],
    ] {
        let out = data(&t, &args);
        assert!(!out.status.success(), "{args:?}: {}", stdout(&out));
        assert!(stderr(&out).contains("--keep-note"), "{}", stderr(&out));
    }
    assert_eq!(hf_log(&t.s), "");
}

#[test]
fn data_without_hub_settings_names_the_setup_flags() {
    let t = setup();
    assert_ok(&t.s.az("alpha", &t.repo, &["data", "hub", "--endpoint", ""]));
    let d = kept(&t).display().to_string();
    let out = data(&t, &["push", "ocr-lines", &d, "--keep", &d]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("ag data hub --endpoint"),
        "{}",
        stderr(&out)
    );
    assert_eq!(hf_log(&t.s), "");
    // The list needs no hub, so a web host shows it.
    assert_ok(&data(&t, &["list"]));
}

#[test]
fn data_add_refuses_a_repo_of_another_namespace() {
    let t = setup();
    let d = kept(&t).display().to_string();
    let out = data(&t, &["add", "base", "other/base", "--keep", &d]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("acme/<name>"), "{}", stderr(&out));
}

// A store machine with no server, for what `ag sync` does with a doc
// folder that a dataset keeps. The hub work needs the token from the ag
// server, so the pointer is written as `ag data push` wrote it.
fn store_machine() -> (Sandbox, PathBuf) {
    let s = Sandbox::new();
    s.setup("alpha");
    let repo = s.repo("work", TOML);
    assert_ok(&s.az("alpha", &repo, &["init"]));
    (s, repo)
}

fn kept_by_pointer(s: &Sandbox, name: &str, kept: &std::path::Path) {
    write(
        &s.a3t_home("alpha")
            .join(format!("projects/myapp/datasets/{name}.toml")),
        &format!(
            "repo = \"acme/myapp-{name}\"\nkind = \"dataset\"\nrevision = \"{UPLOADED}\"\npushed_at = \"20261201T000000Z\"\n\n[keep]\nmachine = \"alpha\"\npath = \"{}\"\n",
            kept.display()
        ),
    );
}

#[test]
fn a_large_file_in_a_doc_folder_stays_in_place_as_the_kept_copy_of_its_push() {
    let (s, repo) = store_machine();
    let folder = repo.join("a3t/docs/study");
    write(
        &folder.join("index.md"),
        "---\ntitle: Study\ndata: [prices]\n---\n\nx\n",
    );
    write(&folder.join("prices.csv"), &"1,2\n".repeat(800_000));
    let sync = || {
        let out = s.az("alpha", &repo, &["sync"]);
        assert_ok(&out);
        stdout(&out)
    };
    let before = sync();
    assert!(
        before.contains("held back projects/myapp/docs/study/prices.csv"),
        "{before}"
    );

    kept_by_pointer(&s, "prices", &folder.join("prices.csv"));
    let after = sync();
    assert!(!after.contains("held back"), "{after}");
    assert!(folder.join("prices.csv").is_file());
    let tracked = git(
        &s.root.join("store.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(
        tracked.contains("projects/myapp/docs/study/index.md"),
        "{tracked}"
    );
    assert!(
        tracked.contains("projects/myapp/datasets/prices.toml"),
        "{tracked}"
    );
    assert!(!tracked.contains("prices.csv"), "{tracked}");
}

#[test]
fn a_doc_folder_kept_as_a_whole_still_syncs_its_text_and_comments() {
    let (s, repo) = store_machine();
    let folder = repo.join("a3t/docs/study");
    write(
        &folder.join("index.md"),
        "---\ntitle: Study\n---\n\nfirst\n",
    );
    write(&folder.join("rows.csv"), "1,2\n");
    kept_by_pointer(&s, "study", &folder.canonicalize().unwrap());
    write(
        &folder.join("index.md"),
        "---\ntitle: Study\n---\n\nsecond\n",
    );
    write(&folder.join("comments/c-0000000001.json"), "{}");
    let out = s.az("alpha", &repo, &["sync"]);
    assert_ok(&out);
    let store = s.root.join("store.git");
    let tracked = git(&store, &["ls-tree", "-r", "--name-only", "main"]);
    assert!(
        tracked.contains("projects/myapp/docs/study/comments/c-0000000001.json"),
        "{tracked}"
    );
    assert!(!tracked.contains("rows.csv"), "{tracked}");
    assert!(git(&store, &["show", "main:projects/myapp/docs/study/index.md"]).contains("second"));
}
