use super::*;
use crate::ErrorKind;

fn home() -> (tempfile::TempDir, Home) {
    let tmp = tempfile::tempdir().unwrap();
    let home = Home {
        root: tmp.path().to_path_buf(),
    };
    (tmp, home)
}

fn commit(home: &Home, subject: &str) -> String {
    crate::server::history::commit(&home.root, &crate::server::history::Author::Server, subject)
        .unwrap()
        .unwrap()
}

#[test]
fn a_note_name_is_lowercase_words_of_any_script() {
    for good in ["standup", "q3-plan", "2026", "заметки", "naïve-idea", "a"] {
        assert!(check_name(good).is_ok(), "{good}");
    }
    let long = "a".repeat(61);
    for bad in [
        "", "Plan", "-plan", "plan-", "my plan", "a/b", "..", "plan.md", &long,
    ] {
        assert_eq!(
            check_name(bad).unwrap_err().kind(),
            ErrorKind::Invalid,
            "{bad}"
        );
    }
}

#[test]
fn a_note_keeps_only_its_own_frontmatter() {
    let meta = meta(
        "---\ntitle: Standup ideas\nsource: https://example.com/post\nsource_author: Ada\ntags: [work, ideas]\nprojects: demo\n---\nBody.\n",
    )
    .unwrap();
    assert_eq!(meta.title, "Standup ideas");
    assert_eq!(meta.source_author, "Ada");
    assert_eq!(meta.tags, ["work", "ideas"]);
    assert_eq!(meta.projects, ["demo"]);
    let status = super::meta("---\nstatus: done\n---\nx\n").unwrap_err();
    assert!(status.to_string().contains("that is for docs"));
    assert!(super::meta("---\ncolor: red\n---\nx\n").is_err());
    assert!(super::meta("---\ntags: Big Tag\n---\nx\n").is_err());
    assert!(super::meta("No frontmatter.\n").is_ok());
}

#[test]
fn a_note_is_per_person_and_written_against_its_revision() {
    let (_tmp, home) = home();
    let first = put(&home, 1, "plan", "One.\n", Base::New).unwrap();
    assert!(first.created && first.changed);
    assert_eq!(
        put(&home, 1, "plan", "x\n", Base::New).unwrap_err().kind(),
        ErrorKind::Conflict
    );
    assert_eq!(
        put(&home, 1, "plan", "x\n", Base::Revision("abc"))
            .unwrap_err()
            .kind(),
        ErrorKind::Conflict
    );
    let second = put(&home, 1, "plan", "Two.\n", Base::Revision(&first.revision)).unwrap();
    assert!(!second.created);
    let same = put(&home, 1, "plan", "Two.\n", Base::Any).unwrap();
    assert!(!same.changed);
    assert_eq!(read(&home, 1, "plan").unwrap().text, "Two.\n");
    // Another person has no such note, and writes their own beside it.
    assert_eq!(
        read(&home, 2, "plan").unwrap_err().kind(),
        ErrorKind::NotFound
    );
    put(&home, 2, "plan", "Theirs.\n", Base::New).unwrap();
    assert_eq!(read(&home, 1, "plan").unwrap().text, "Two.\n");
    assert_eq!(names(&home, 1).unwrap(), ["plan"]);
}

#[test]
fn a_note_refuses_credentials_and_large_text() {
    let (_tmp, home) = home();
    let secret = "token: ghp_0123456789abcdefghijklmnopqrstuvwxyz\n";
    let refused = put(&home, 1, "keys", secret, Base::New).unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Invalid);
    assert!(!refused.to_string().contains("ghp_"));
    let big = "x".repeat(MAX_NOTE + 1);
    assert!(put(&home, 1, "big", &big, Base::New).is_err());
}

#[test]
fn a_renamed_note_keeps_its_old_name_as_an_alias() {
    let (_tmp, home) = home();
    put(&home, 1, "draft", "Idea.\n", Base::New).unwrap();
    rename(&home, 1, "draft", "idea").unwrap();
    assert_eq!(read(&home, 1, "draft").unwrap().name, "idea");
    assert_eq!(names(&home, 1).unwrap(), ["idea"]);
    // A second rename moves the first alias along.
    rename(&home, 1, "idea", "big-idea").unwrap();
    assert_eq!(alias_of(&home, 1, "draft").as_deref(), Some("big-idea"));
    assert_eq!(read(&home, 1, "draft").unwrap().name, "big-idea");
    // Writing through an alias writes the note it leads to.
    let written = put(&home, 1, "draft", "Better.\n", Base::Any).unwrap();
    assert_eq!(written.name, "big-idea");
    // A new note takes an alias's name over.
    put(&home, 1, "draft", "Fresh.\n", Base::New).unwrap();
    assert_eq!(read(&home, 1, "draft").unwrap().text, "Fresh.\n");
    assert_eq!(names(&home, 1).unwrap(), ["big-idea", "draft"]);
    assert_eq!(
        rename(&home, 1, "big-idea", "draft").unwrap_err().kind(),
        ErrorKind::Conflict
    );
}

#[test]
fn a_note_has_a_history_through_renames_and_removal() {
    let (_tmp, home) = home();
    crate::git::run(&home.root, &["init", "--quiet"]).unwrap();
    put(&home, 7, "draft", "One.\n", Base::New).unwrap();
    let first = commit(&home, "note.create draft");
    put(&home, 7, "draft", "Two.\n", Base::Any).unwrap();
    commit(&home, "note.write draft");
    rename(&home, 7, "draft", "plan").unwrap();
    commit(&home, "note.rename draft");
    let changes = history(&home, 7, "plan", 10).unwrap();
    assert_eq!(changes.len(), 3);
    assert_eq!(changes[2].commit, first);
    assert_eq!(changes[2].name, "draft");
    assert_eq!(changes[0].name, "plan");
    assert_eq!(read_at(&home, 7, "plan", &first).unwrap().text, "One.\n");

    remove(&home, 7, "plan", None).unwrap();
    commit(&home, "note.remove plan");
    let gone = read(&home, 7, "plan").unwrap_err();
    assert_eq!(gone.kind(), ErrorKind::NotFound);
    assert!(gone.to_string().contains("ag note restore"));
    let back = restore(&home, 7, "plan", &first).unwrap();
    assert!(back.created);
    assert_eq!(read(&home, 7, "plan").unwrap().text, "One.\n");
    assert_eq!(
        read_at(&home, 7, "plan", "nope").unwrap_err().kind(),
        ErrorKind::Invalid
    );
    // Another person's history of the same name is empty.
    assert!(history(&home, 8, "plan", 10).unwrap().is_empty());
}

#[test]
fn a_removed_note_is_refused_when_it_changed_since_it_was_read() {
    let (_tmp, home) = home();
    let written = put(&home, 1, "plan", "One.\n", Base::New).unwrap();
    assert_eq!(
        remove(&home, 1, "plan", Some("abc")).unwrap_err().kind(),
        ErrorKind::Conflict
    );
    remove(&home, 1, "plan", Some(&written.revision)).unwrap();
    assert!(names(&home, 1).unwrap().is_empty());
}

#[cfg(unix)]
#[test]
fn a_note_is_never_written_through_a_symlink() {
    let (_tmp, home) = home();
    let outside = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.root.join("notes")).unwrap();
    std::os::unix::fs::symlink(outside.path(), home.root.join("notes").join("1")).unwrap();
    assert_eq!(
        put(&home, 1, "plan", "x\n", Base::New).unwrap_err().kind(),
        ErrorKind::Permission
    );
    assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
}

#[test]
fn the_index_lists_and_searches_only_the_owners_notes() {
    let (_tmp, home) = home();
    put(
        &home,
        1,
        "standup",
        "---\ntitle: Standup ideas\ntags: work, ideas\n---\nKeep it to fifteen minutes.\n",
        Base::New,
    )
    .unwrap();
    put(&home, 1, "garden", "Plant tulips in autumn.\n", Base::New).unwrap();
    put(&home, 2, "theirs", "Fifteen minutes too.\n", Base::New).unwrap();
    assert_eq!(index::rebuild(&home).unwrap(), 3);
    let mine = index::list(&home, 1, &[]).unwrap();
    assert_eq!(mine.len(), 2);
    let tagged = index::list(&home, 1, &["work".to_string()]).unwrap();
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0].meta.title, "Standup ideas");
    assert!(
        index::list(&home, 1, &["wor".to_string()])
            .unwrap()
            .is_empty()
    );
    let hits = index::search(&home, 1, "fifteen", &[], 10).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].row.name, "standup");
    assert!(hits[0].snippet.contains("fifteen"));
    let work = ["work".to_string()];
    assert_eq!(
        index::search(&home, 1, "fifteen", &work, 10).unwrap().len(),
        1
    );
    let garden = ["garden".to_string()];
    assert!(
        index::search(&home, 1, "fifteen", &garden, 10)
            .unwrap()
            .is_empty()
    );
    let tagged = index::search(&home, 1, "", &work, 10).unwrap();
    assert_eq!(tagged.len(), 1);
    assert_eq!(tagged[0].row.name, "standup");
    assert!(tagged[0].snippet.is_empty());
    assert_eq!(owners(&home).unwrap(), vec![1, 2]);

    rename(&home, 1, "garden", "tulips").unwrap();
    index::update(&home, 1, "garden").unwrap();
    index::update(&home, 1, "tulips").unwrap();
    let names: Vec<String> = index::list(&home, 1, &[])
        .unwrap()
        .into_iter()
        .map(|r| r.name)
        .collect();
    assert!(names.contains(&"tulips".to_string()));
    assert!(!names.contains(&"garden".to_string()));
    remove(&home, 1, "tulips", None).unwrap();
    index::update(&home, 1, "tulips").unwrap();
    assert_eq!(index::list(&home, 1, &[]).unwrap().len(), 1);
}

#[test]
fn owner_of_reads_a_notes_path() {
    let (_tmp, home) = home();
    let path = home.root.join("notes/3/plan/index.md");
    assert_eq!(owner_of(&home, &path), Some((3, "plan".to_string())));
    assert_eq!(owner_of(&home, &home.root.join("user/docs/x")), None);
}

#[test]
fn a_text_finds_each_of_its_owners_notes_once_by_name_or_alias() {
    let (_tmp, home) = home();
    put(&home, 1, "garden", "Plant tulips.\n", Base::New).unwrap();
    put(&home, 1, "plan", "Ship it.\n", Base::New).unwrap();
    put(&home, 2, "theirs", "Not Ana's.\n", Base::New).unwrap();
    rename(&home, 1, "garden", "tulips").unwrap();
    let found = refs::find(
        &home,
        1,
        "[[garden]] [[tulips]] [[plan]] [[theirs]] [[missing]] [[Bad Name]]",
    )
    .unwrap();
    let names: Vec<(&str, &str)> = found
        .iter()
        .map(|f| (f.referenced.as_str(), f.note.name.as_str()))
        .collect();
    assert_eq!(names, [("garden", "tulips"), ("plan", "plan")]);
    assert!(refs::find(&home, 2, "[[plan]]").unwrap().is_empty());
}
