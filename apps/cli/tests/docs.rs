mod common;

use common::*;
use std::path::PathBuf;

// A server whose data folder `seed` fills, and the machine alpha that uses
// it.
fn serve(s: &Sandbox, seed: impl FnOnce(&std::path::Path)) -> TestServer {
    let server = s.server_seeded(|data| {
        std::fs::create_dir_all(data.join("projects/myapp/docs")).unwrap();
        seed(data);
    });
    s.connect(&server, "alpha");
    s.cache("alpha");
    server
}

fn docs_dir(server: &TestServer) -> PathBuf {
    server.data.join("projects/myapp/docs")
}

#[test]
fn search_reads_the_index_of_a_doc_and_no_other_file() {
    let s = Sandbox::new();
    let _server = serve(&s, |data| {
        let doc = data.join("projects/myapp/docs/report");
        write(
            &doc.join("index.md"),
            "---\ntitle: Report\n---\n\nThe zebra.\n",
        );
        write(&doc.join("notes.md"), "The giraffe.\n");
        write(&doc.join("sync.py"), "# the okapi\n");
    });
    let search = |q: &str| stdout(&s.az("alpha", &s.root, &["search", q]));
    assert!(search("zebra").contains("myapp/report"));
    assert_eq!(search("giraffe").trim(), "No matches");
    assert_eq!(search("okapi").trim(), "No matches");
}

#[test]
fn status_and_work_take_a_value_of_their_set_and_change_one_line() {
    let s = Sandbox::new();
    let server = serve(&s, |data| {
        write(
            &data.join("projects/myapp/docs/plan/index.md"),
            "---\ntitle: Plan\nstatus: draft\n---\n\nShip it.\n",
        );
    });
    let doc = docs_dir(&server).join("plan").join("index.md");
    let run = |args: &[&str]| s.az("alpha", &s.root, args);
    let out = run(&[
        "docs",
        "status",
        "plan",
        "in_discussion",
        "--project",
        "myapp",
    ]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("plan is now in discussion"),
        "{}",
        stdout(&out)
    );
    let out = run(&["docs", "work", "plan", "in_review", "--project", "myapp"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("the work of plan is now in review"),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(&doc).unwrap(),
        "---\ntitle: Plan\nstatus: in_discussion\nwork: in_review\n---\n\nShip it.\n"
    );
    let out = run(&["docs", "work", "plan", "shipped", "--project", "myapp"]);
    assert!(!out.status.success());
    let out = run(&["docs", "status", "plan", "approved", "--project", "myapp"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("only the owner's Approve"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn docs_fold_points_to_the_server_s_own_fold() {
    let s = Sandbox::new();
    let _server = serve(&s, |_| {});
    let out = s.az("alpha", &s.root, &["docs", "fold"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("ag server fold"), "{}", stderr(&out));
}
