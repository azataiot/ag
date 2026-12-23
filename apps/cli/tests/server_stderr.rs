// What a test server writes to stderr belongs to the output of the test that
// started it, and only when that test fails.
mod common;

use common::{Sandbox, TestServer, write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

const CASES: &str = "AG_TEST_STDERR_CASES";
static ARRIVED: AtomicUsize = AtomicUsize::new(0);

// Waits until the three cases are here. One that never comes is a failure
// and not a test that hangs.
fn together(meeting: usize) {
    ARRIVED.fetch_add(1, Ordering::SeqCst);
    let end = Instant::now() + Duration::from_secs(60);
    while ARRIVED.load(Ordering::SeqCst) < 3 * meeting {
        assert!(Instant::now() < end, "a case did not come");
        std::thread::sleep(Duration::from_millis(5));
    }
}

// A server that says at its start how many docs it found, which tells the
// servers of the cases apart. It stays up until every case has its own.
fn server_with(s: &Sandbox, docs: usize) -> TestServer {
    let server = s.server_seeded(|data| {
        for n in 0..docs {
            write(
                &data.join(format!("projects/demo/docs/note-{n}/index.md")),
                "---\ntitle: Note\n---\n\n# Note\n",
            );
        }
    });
    together(1);
    let (status, _) = server.get("/");
    assert_eq!(status, 200);
    together(2);
    server
}

// The cases run only in the processes that the tests below start.
fn is_case() -> bool {
    std::env::var_os(CASES).is_some()
}

fn cases(flags: &[&str]) -> Command {
    let mut command = Command::new(std::env::current_exe().unwrap());
    command
        .args(["case_", "--test-threads=3"])
        .args(flags)
        .env(CASES, "1")
        .env_remove("RUST_TEST_NOCAPTURE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    command
}

#[test]
fn case_fails_with_one_doc() {
    if !is_case() {
        return;
    }
    let s = Sandbox::new();
    let server = server_with(&s, 1);
    panic!("on purpose at {}", server.base);
}

// The server is gone before the test fails: its stderr still counts.
#[test]
fn case_fails_with_two_docs_after_the_server_ended() {
    if !is_case() {
        return;
    }
    let s = Sandbox::new();
    let server = server_with(&s, 2);
    let base = server.base.clone();
    drop(server);
    panic!("on purpose at {base}");
}

#[test]
fn case_passes_with_three_docs() {
    if !is_case() {
        return;
    }
    let s = Sandbox::new();
    server_with(&s, 3);
}

// Runs the three cases above side by side in a process of their own.
#[test]
fn a_failed_test_shows_the_stderr_of_its_own_servers_only() {
    let out = cases(&[]).output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(said.contains("1 passed; 2 failed"), "{said}");

    let part = |name: &str| {
        let from = said
            .split(&format!("---- {name} stdout ----"))
            .nth(1)
            .unwrap_or_else(|| panic!("{said}"));
        let to = from
            .find("\n---- case_")
            .or(from.find("\nfailures:"))
            .unwrap();
        from[..to].to_string()
    };
    for (name, own, others) in [
        (
            "case_fails_with_one_doc",
            "indexed 1 docs",
            ["indexed 2", "indexed 3"],
        ),
        (
            "case_fails_with_two_docs_after_the_server_ended",
            "indexed 2 docs",
            ["indexed 1", "indexed 3"],
        ),
    ] {
        let part = part(name);
        assert!(part.contains(own), "{name}: {said}");
        for other in others {
            assert!(!part.contains(other), "{name}: {said}");
        }
        // The heading of the output names the server in the failure.
        let port = part
            .split("on purpose at http://127.0.0.1:")
            .nth(1)
            .unwrap();
        let port = port.lines().next().unwrap();
        assert!(
            part.contains(&format!("stderr of the server 127.0.0.1:{port}")),
            "{said}"
        );
    }
    assert!(!said.contains("indexed 3"), "{said}");
}

// As in `cargo test -- --nocapture 2>&1 | head`: the lines have no reader, and
// the run still goes to its end.
#[test]
fn a_closed_stderr_does_not_end_the_test_run() {
    let mut run = cases(&["--nocapture"]).spawn().unwrap();
    drop(run.stderr.take());
    let out = run.wait_with_output().unwrap();
    let said = String::from_utf8_lossy(&out.stdout);
    assert_eq!(out.status.code(), Some(101), "{:?} {said}", out.status);
    assert!(said.contains("1 passed; 2 failed"), "{said}");
}
