mod moved;
mod replaced;

use super::*;
use crate::server::actor::AgentSeat;

#[test]
fn a_commit_names_the_chain() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    git::run(root, &["init", "--quiet"]).unwrap();
    let first = commit(root, &Author::Server, "init").unwrap();
    assert!(first.is_some());
    assert_eq!(commit(root, &Author::Server, "again").unwrap(), None);
    std::fs::write(root.join("note.md"), "hi").unwrap();
    let actor = Actor {
        person_id: 1,
        person: "Ana".into(),
        agent: Some(AgentSeat {
            name: "claude".into(),
            machine: "dev".into(),
            session: "s-1".into(),
            harness_session: None,
        }),
    };
    let id = commit(root, &Author::Actor(&actor), "edit note\nForged: yes")
        .unwrap()
        .unwrap();
    let body = git::run(root, &["log", "-1", "--format=%an%n%B", &id]).unwrap();
    assert!(body.starts_with("claude, started by Ana, on dev\nedit note Forged: yes"));
    assert!(body.contains("Session: s-1"));

    std::fs::write(root.join("note.md"), "hello").unwrap();
    let ana = Actor {
        agent: None,
        ..actor.clone()
    };
    let accepted = Author::Accepted {
        proposer: &actor.to_string(),
        by: &ana,
    };
    let id = commit(root, &accepted, "note.accept").unwrap().unwrap();
    let body = git::run(root, &["log", "-1", "--format=%an%n%B", &id]).unwrap();
    assert!(body.starts_with("claude, started by Ana, on dev, accepted by Ana\n"));
    assert!(body.contains("Proposed-by: claude, started by Ana, on dev"));
}
