use super::history::doc_folder_key;
use super::render::doc_link;
use super::*;

#[test]
fn typed_questions_report_bad_declarations_and_keep_literal_examples() {
    let block =
        ":::question key=ready mode=boolean\nReady?\n- [ ] Yes (Recommended)\n- [ ] No\n:::\n";
    for (invalid, message) in [
        (block.replace(" (Recommended)", ""), "exactly one"),
        (block.replace("No\n", "Yes\n"), "distinct"),
        (block.replace("boolean", "other"), "choose mode"),
        (block.replace("boolean", "single multi"), "one mode"),
        (block.replace("No\n", "Later\n"), "Yes and No"),
        (format!("{block}\n{block}"), "unique key"),
    ] {
        assert!(
            document_questions(&invalid)
                .errors
                .join(" ")
                .contains(message)
        );
    }
    let literal = block
        .lines()
        .map(|line| format!("    {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let source = format!("~~~markdown\n{block}~~~\n\n{literal}\n\n{block}");
    let parsed = document_questions(&source);
    assert_eq!(parsed.blocks.len(), 1);
    assert!(parsed.errors.is_empty());
}

#[test]
fn frontmatter_supports_crlf_single_quotes_and_multiline_lists() {
    let md = "---\r\ntitle: 'My Plan'\r\nstatus: \"draft\"\r\nprojects:\r\n  - alpha\r\n  - 'beta' # note\r\n---\r\n\r\nBody line\r\n---\r\nMore\r\n";
    let meta = frontmatter(md);
    assert_eq!(meta.get("title").map(String::as_str), Some("My Plan"));
    assert_eq!(meta.get("status").map(String::as_str), Some("draft"));
    let doc = Doc {
        name: "plan".to_string(),
        path: PathBuf::from("plan.md"),
        meta,
    };
    assert_eq!(linked_projects(&doc), vec!["alpha", "beta"]);
    assert_eq!(body(md), "Body line\r\n---\r\nMore\r\n");
}

#[test]
fn doc_link_rewrites_file_and_folder_docs() {
    assert_eq!(
        doc_link("other.md".into(), "/p/app/docs").as_ref(),
        "/p/app/docs/other"
    );
    assert_eq!(
        doc_link("other/index.md#s1".into(), "/p/app/docs").as_ref(),
        "/p/app/docs/other#s1"
    );
    assert_eq!(
        doc_link("./other/index.md".into(), "/p/app/docs").as_ref(),
        "/p/app/docs/other"
    );
    assert_eq!(
        doc_link("index.md".into(), "/p/app/docs").as_ref(),
        "/p/app/docs/index"
    );
}

fn git_in(dir: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn a_signed_commit_counts_one_revision_when_git_shows_signatures() {
    let root = std::env::temp_dir().join(format!(
        "a3t-signed-{}-{}",
        std::process::id(),
        crate::comments::new_id()
    ));
    let work = root.join("work");
    let docs = work.join("projects/myapp/docs");
    std::fs::create_dir_all(&docs).unwrap();
    let key = root.join("key");
    let made = std::process::Command::new("ssh-keygen")
        .args(["-q", "-t", "ed25519", "-N", "", "-f"])
        .arg(&key)
        .output()
        .unwrap();
    assert!(made.status.success());
    let public = format!("{}.pub", key.display());
    std::fs::write(
        root.join("signers"),
        format!(
            "t@example.invalid {}",
            std::fs::read_to_string(&public).unwrap()
        ),
    )
    .unwrap();
    git_in(&root, &["init", "-q", "-b", "main", "work"]);
    for (name, value) in [
        ("gpg.format", "ssh"),
        ("user.signingkey", public.as_str()),
        (
            "gpg.ssh.allowedSignersFile",
            &root.join("signers").display().to_string(),
        ),
        ("log.showSignature", "true"),
    ] {
        git_in(&work, &["config", name, value]);
    }
    std::fs::write(docs.join("plan.md"), "a\n").unwrap();
    git_in(&work, &["add", "."]);
    git_in(&work, &["commit", "-qS", "-m", "az: sync from east"]);
    let home = Home { root: work };
    let doc = Doc {
        name: "plan".to_string(),
        path: home.root.join("projects/myapp/docs/plan.md"),
        meta: BTreeMap::new(),
    };
    let history = history(&home, &doc).unwrap();
    std::fs::remove_dir_all(&root).ok();
    assert_eq!(history.revisions, 1);
    assert_eq!(history.first_machine.as_deref(), Some("east"));
}

// A web host can hold a clone with no file contents, and its reads never
// fetch. A doc that moved with an edit must still give its history there.
#[test]
fn the_history_of_a_moved_doc_reads_in_a_clone_without_contents_and_follow_set() {
    let root = std::env::temp_dir().join(format!(
        "a3t-history-{}-{}",
        std::process::id(),
        crate::comments::new_id()
    ));
    let work = root.join("work");
    let docs = work.join("projects/myapp/docs");
    std::fs::create_dir_all(&docs).unwrap();
    git_in(&root, &["init", "-q", "--bare", "-b", "main", "store.git"]);
    git_in(
        &root.join("store.git"),
        &["config", "uploadpack.allowFilter", "true"],
    );
    git_in(&root, &["init", "-q", "-b", "main", "work"]);
    std::fs::write(docs.join("draft.md"), "a\nb\nc\nd\n").unwrap();
    git_in(&work, &["add", "."]);
    git_in(&work, &["commit", "-qm", "az: sync from east"]);
    git_in(
        &work,
        &[
            "mv",
            "projects/myapp/docs/draft.md",
            "projects/myapp/docs/plan.md",
        ],
    );
    std::fs::write(docs.join("plan.md"), "a\nb\nc\nd\ne\n").unwrap();
    git_in(&work, &["add", "-A"]);
    git_in(&work, &["commit", "-qm", "az: sync from west"]);
    git_in(&work, &["push", "-q", "../store.git", "main"]);
    let url = format!("file://{}", root.join("store.git").display());
    git_in(
        &root,
        &[
            "clone",
            "-q",
            "--no-checkout",
            "--filter=blob:none",
            &url,
            "host",
        ],
    );
    git_in(&root.join("host"), &["config", "log.follow", "true"]);
    let home = Home {
        root: root.join("host"),
    };
    let doc = Doc {
        name: "plan".to_string(),
        path: home.root.join("projects/myapp/docs/plan.md"),
        meta: BTreeMap::new(),
    };
    let history = history(&home, &doc).unwrap();
    assert_eq!(history.revisions, 1);
    assert_eq!(history.first_machine.as_deref(), Some("west"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_doc_path_takes_the_spelling_on_disk() {
    let dir = std::env::temp_dir().join(format!(
        "a3t-spelling-{}-{}",
        std::process::id(),
        crate::comments::new_id()
    ));
    std::fs::create_dir_all(dir.join("spec")).unwrap();
    std::fs::write(dir.join("plan.md"), "x").unwrap();
    std::fs::write(dir.join("spec/index.md"), "x").unwrap();
    assert_eq!(
        stored_spelling(&dir, &dir.join("PLAN.md")),
        dir.join("plan.md")
    );
    assert_eq!(
        stored_spelling(&dir, &dir.join("Spec/INDEX.md")),
        dir.join("spec/index.md")
    );
    assert_eq!(
        stored_spelling(&dir, &dir.join("plan.md")),
        dir.join("plan.md")
    );
    assert_eq!(
        stored_spelling(&dir, &dir.join("gone.md")),
        dir.join("gone.md")
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_doc_asked_with_another_project_case_takes_the_spelling_on_disk() {
    let root = std::env::temp_dir().join(format!(
        "a3t-project-spelling-{}-{}",
        std::process::id(),
        crate::comments::new_id()
    ));
    let docs = root.join("projects/myapp/docs");
    std::fs::create_dir_all(&docs).unwrap();
    std::fs::write(docs.join("plan.md"), "x").unwrap();
    let home = Home { root: root.clone() };
    let asked = home.project("MYAPP").join("docs/PLAN.md");
    assert_eq!(stored_path(&home, &asked), docs.join("plan.md"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn a_route_comes_from_a_web_path_or_a_full_address() {
    let doc = |project: Option<&str>, name: &str| Route::Doc {
        project: project.map(str::to_string),
        name: name.to_string(),
    };
    for (input, route) in [
        ("/p/myapp/docs/plan", doc(Some("myapp"), "plan")),
        (
            "https://a3t.example/p/myapp/docs/plan",
            doc(Some("myapp"), "plan"),
        ),
        (
            "http://a3t.example:8443/p/myapp/docs/plan/",
            doc(Some("myapp"), "plan"),
        ),
        (
            "/p/myapp/docs/plan#c-20261204T090000000-a",
            doc(Some("myapp"), "plan"),
        ),
        ("/p/myapp/docs/plan?x=1#top", doc(Some("myapp"), "plan")),
        (
            "  /u/docs/ui-feedback#a3t_comments\n",
            doc(None, "ui-feedback"),
        ),
        ("/u/docs/ui-feedback#a3t_comments", doc(None, "ui-feedback")),
        ("/u/docs/plan?source=https://example.org", doc(None, "plan")),
        ("/p/myapp/docs/plan#see=ftp://x", doc(Some("myapp"), "plan")),
        (
            "https://a3t.example/p/myapp/docs/plan?next=ftp://x/y",
            doc(Some("myapp"), "plan"),
        ),
        (
            "https://a3t.example/p/myapp/sheets/runs?tab=results",
            Route::Sheet {
                project: "myapp".to_string(),
                name: "runs".to_string(),
            },
        ),
        ("/p/myapp", Route::Project("myapp".to_string())),
        ("/", Route::Home),
        ("https://a3t.example", Route::Home),
        ("https://a3t.example?next=/p/myapp/docs/plan", Route::Home),
        ("https://a3t.example#/p/myapp/docs/plan", Route::Home),
        ("/search?q=x", Route::Search),
        ("/ui-feedback", Route::UiFeedback),
    ] {
        assert_eq!(Route::parse(input).ok(), Some(route), "{input}");
    }
}

#[test]
fn a_route_path_is_its_canonical_web_path() {
    for path in [
        "/",
        "/search",
        "/ui-feedback",
        "/p/myapp",
        "/u/docs/plan",
        "/p/myapp/docs/plan",
        "/p/myapp/sheets/runs",
    ] {
        assert_eq!(Route::parse(path).unwrap().path(), path);
    }
}

#[test]
fn a_route_that_could_leave_the_store_or_names_no_page_is_refused() {
    for input in [
        "",
        "plan",
        "p/myapp/docs/plan",
        "a3t.example/p/myapp/docs/plan",
        "/p/myapp/../x",
        "/p/myapp/docs/..",
        "/p/../docs/plan",
        "/p//docs/plan",
        "/p/myapp/docs/plan//",
        "/p/myapp/docs/%2e%2e",
        "/p/myapp/docs/a\\b",
        "/p/.git/docs/plan",
        "/p/myapp/pages/site",
        "/p/myapp/docs",
        "/p/myapp/docs/plan/extra",
        "/u/sheets/runs",
        "ftp://a3t.example/p/myapp/docs/plan",
        "file:///etc/passwd",
    ] {
        let refused = Route::parse(input);
        assert!(refused.is_err(), "{input:?}: {refused:?}");
        assert!(!refused.unwrap_err().to_string().is_empty());
    }
    let parent = Route::parse("/p/myapp/../x").unwrap_err().to_string();
    assert!(parent.contains("\"..\""), "{parent}");
}

#[test]
fn set_status_if_in_review_handles_crlf_and_single_quotes() {
    let root =
        std::env::temp_dir().join(format!("a3t-docs-status-{}", crate::fs_util::unique_tag()));
    std::fs::create_dir_all(&root).unwrap();
    let path = root.join("index.md");
    std::fs::write(
        &path,
        "---\r\ntitle: 'Plan'\r\nstatus: 'draft'\r\n---\r\nBody\r\n",
    )
    .unwrap();
    let doc = Doc {
        name: "plan".to_string(),
        path: path.clone(),
        meta: BTreeMap::new(),
    };
    assert!(set_status_if_in_review(&doc, "approved").unwrap());
    let after = std::fs::read_to_string(&path).unwrap();
    assert!(after.contains("status: approved"), "got: {after:?}");
    assert!(after.contains("\r\nBody\r\n"), "got: {after:?}");
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn callout_highlights_code_blocks_and_slugs_headings() {
    let doc = Doc {
        name: "plan".to_string(),
        path: PathBuf::from("/tmp/plan/index.md"),
        meta: BTreeMap::new(),
    };
    let md = "> [!NOTE]\n> Watch out.\n>\n> ### Inner Heading\n>\n> ```rust\n> let x = 1;\n> ```\n";
    let rendered = render_rich(md, "/p/myapp/docs", &doc);
    assert!(
        rendered.html.contains("callout-note"),
        "missing callout wrapper: {}",
        rendered.html
    );
    assert!(
        rendered.html.contains("id=\"inner-heading\""),
        "missing heading slug in callout: {}",
        rendered.html
    );
    assert!(
        rendered.html.contains("code-block"),
        "missing highlighted code block in callout: {}",
        rendered.html
    );
    assert!(
        rendered.headings.iter().any(|h| h.id == "inner-heading"),
        "missing callout heading in toc: {:?}",
        rendered.headings
    );

    let spaced = render_rich(
        ">  [!NOTE]\n>\n> Body after blank line.\n",
        "/p/myapp/docs",
        &doc,
    );
    assert!(spaced.html.contains("callout-note"), "{}", spaced.html);
    assert!(
        !spaced.html.contains("<p></p>"),
        "unexpected empty paragraph: {}",
        spaced.html
    );
}

#[test]
fn callout_keeps_footnote_numbering_reserves_heading_ids_and_bounds_depth() {
    let doc = Doc {
        name: "plan".to_string(),
        path: PathBuf::from("/tmp/plan/index.md"),
        meta: BTreeMap::new(),
    };

    // Footnote numbering stays in the document-wide stream.
    let footnotes = "Intro[^a]\n\n> [!NOTE]\n> Body[^b]\n\n[^a]: Intro note.\n[^b]: Body note.\n";
    let rendered = render_rich(footnotes, "/p/myapp/docs", &doc);
    assert!(rendered.html.contains("callout-note"), "{}", rendered.html);
    assert!(
        rendered.html.contains("<a href=\"#b\">2</a>"),
        "callout footnote should be numbered 2, got: {}",
        rendered.html
    );

    // Generated heading IDs are reserved so later headings never collide.
    let headings_md = "# Topic\n\n> [!NOTE]\n> ## Topic\n\n## Topic-2\n";
    let rendered = render_rich(headings_md, "/p/myapp/docs", &doc);
    let ids: Vec<&str> = rendered.headings.iter().map(|h| h.id.as_str()).collect();
    let unique: std::collections::BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(ids.len(), 3, "ids: {ids:?}");
    assert_eq!(unique.len(), 3, "duplicate heading ids: {ids:?}");

    // Deeply nested callouts stay bounded without overflowing the stack.
    let mut deep = String::new();
    for level in 1..=128 {
        deep.push_str(&"> ".repeat(level));
        deep.push_str("[!NOTE]\n");
    }
    deep.push_str(&"> ".repeat(128));
    deep.push_str("Leaf text.\n");
    let rendered = render_rich(&deep, "/p/myapp/docs", &doc);
    assert!(rendered.html.contains("Leaf text."), "{}", rendered.html);
}

#[test]
fn find_returns_error_on_unreadable_index() {
    use std::os::unix::fs::PermissionsExt;
    let root = std::env::temp_dir().join(format!(
        "a3t-docs-find-err-{}",
        crate::fs_util::unique_tag()
    ));
    let home = Home { root: root.clone() };
    let index = root.join("projects/myapp/docs/plan/index.md");
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, "---\ntitle: Plan\n---\n").unwrap();
    std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o000)).unwrap();

    let res = find(&home, Scope::Project("myapp"), "plan");
    let _ = std::fs::set_permissions(&index, std::fs::Permissions::from_mode(0o644));
    let _ = std::fs::remove_dir_all(&root);
    assert!(res.is_err(), "unreadable index.md must return an error");
}

#[test]
fn doc_folder_key_aggregates_doc_trees_and_skips_other_paths() {
    assert_eq!(
        doc_folder_key("projects/alpha/docs/plan/index.md"),
        Some("projects/alpha/docs/plan")
    );
    assert_eq!(
        doc_folder_key("projects/alpha/docs/plan/.comments/c1.json"),
        Some("projects/alpha/docs/plan")
    );
    assert_eq!(
        doc_folder_key("user/docs/notes/files/diagram.png"),
        Some("user/docs/notes")
    );
    assert_eq!(doc_folder_key("user/docs/notes"), Some("user/docs/notes"));
    assert_eq!(doc_folder_key("user/docs/"), None);
    assert_eq!(doc_folder_key("user/AGENTS.md"), None);
    assert_eq!(doc_folder_key("projects/alpha/pages/demo/index.html"), None);
    assert_eq!(doc_folder_key("projects//docs/plan/index.md"), None);
    assert_eq!(doc_folder_key("projects/alpha/docs/"), None);
}

#[test]
fn commit_times_aggregates_max_timestamp_per_doc_folder() {
    let root = std::env::temp_dir().join(format!(
        "a3t-docs-commit-times-{}",
        crate::fs_util::unique_tag()
    ));
    std::fs::create_dir_all(&root).unwrap();
    let run = |args: &[&str], date: Option<&str>| {
        let mut cmd = std::process::Command::new("git");
        cmd.arg("-C")
            .arg(&root)
            .args(args)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.invalid")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE");
        if let Some(d) = date {
            cmd.env("GIT_AUTHOR_DATE", d).env("GIT_COMMITTER_DATE", d);
        }
        let out = cmd.output().unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    };
    run(&["init"], None);

    let plan = root.join("projects/alpha/docs/plan/index.md");
    let comment = root.join("projects/alpha/docs/plan/comments/c1.json");
    let notes = root.join("user/docs/notes/index.md");
    let page = root.join("projects/alpha/pages/demo/index.html");
    std::fs::create_dir_all(comment.parent().unwrap()).unwrap();
    std::fs::create_dir_all(notes.parent().unwrap()).unwrap();
    std::fs::create_dir_all(page.parent().unwrap()).unwrap();

    std::fs::write(&plan, "# Plan\n").unwrap();
    std::fs::write(&notes, "# Notes\n").unwrap();
    std::fs::write(&page, "<h1>Demo</h1>\n").unwrap();
    run(&["add", "projects", "user"], None);
    run(&["commit", "-m", "initial"], Some("1700000100 +0000"));

    std::fs::write(&comment, "{}\n").unwrap();
    run(&["add", "projects"], None);
    run(&["commit", "-m", "comment"], Some("1700000500 +0000"));

    let home = Home { root: root.clone() };
    let times = commit_times(&home).unwrap();
    assert_eq!(times.len(), 2, "only doc folders should be keys: {times:?}");
    assert_eq!(times.get("projects/alpha/docs/plan"), Some(&1_700_000_500));
    assert_eq!(times.get("user/docs/notes"), Some(&1_700_000_100));

    let plan_doc = find(&home, Scope::Project("alpha"), "plan").unwrap();
    let notes_doc = find(&home, Scope::User, "notes").unwrap();
    assert_eq!(changed_at(&home, &plan_doc, &times), 1_700_000_500);
    assert_eq!(changed_at(&home, &notes_doc, &times), 1_700_000_100);

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn markdown_link_cache_parses_and_reuses_outside_lock() {
    let root = std::env::temp_dir().join(format!(
        "a3t-docs-link-cache-{}",
        crate::fs_util::unique_tag()
    ));
    let index = root.join("user/docs/source/index.md");
    std::fs::create_dir_all(index.parent().unwrap()).unwrap();
    std::fs::write(&index, "See [other](other.md) and ![pic](pic.png).\n").unwrap();
    let doc = Doc {
        name: "source".into(),
        path: index.clone(),
        meta: BTreeMap::new(),
    };
    let mut cache = MarkdownLinkCache::default();
    let id = MarkdownLinkCache::identity(&doc).unwrap();
    assert!(cache.get(&doc.path, id).is_none());

    let parsed = MarkdownLinkCache::parse(&doc).unwrap();
    cache.insert(doc.path.clone(), parsed);
    let hit = cache.get(&doc.path, id).expect("cache hit");
    let resolved = hit.resolve(&doc, "/u/docs");
    assert!(
        resolved.iter().any(|u| u == "/u/docs/other"),
        "{resolved:?}"
    );
    assert!(
        resolved.iter().any(|u| u == "/u/docs/source/files/pic.png"),
        "{resolved:?}"
    );

    std::fs::write(&index, "Updated link [next](next.md) with longer text.\n").unwrap();
    let new_id = MarkdownLinkCache::identity(&doc).unwrap();
    assert_ne!(id, new_id);
    assert!(cache.get(&doc.path, new_id).is_none());

    let symlink_path = root.join("user/docs/linked/index.md");
    std::fs::create_dir_all(symlink_path.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&index, &symlink_path).unwrap();
    let linked = Doc {
        name: "linked".into(),
        path: symlink_path,
        meta: BTreeMap::new(),
    };
    assert!(MarkdownLinkCache::identity(&linked).is_err());
    assert!(MarkdownLinkCache::parse(&linked).is_err());

    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn render_marks_blocks_dir_auto_and_flags_arabic_headings() {
    let doc = Doc {
        name: "uyghur".into(),
        path: PathBuf::from("/tmp/uyghur/index.md"),
        meta: BTreeMap::new(),
    };
    let md = "\
# ئۇيغۇرچە تېما

## Guide to ئۇيغۇرچە

## Plain heading

بۇ بىر ئۇيغۇرچە جۈملە.

- بىرىنچى
- ئىككىنچى

3. ئۈچىنچى

> نەقىل سۆز

> [!NOTE]
> ئۇيغۇرچە ئىزاھات

| تۈر | قىممەت |
| --- | --- |
| ئاتى | ئۇيغۇرچە |

<p>literal</p>

```html
<p>code</p>
```

:::question key=choice mode=boolean
ئۇيغۇرچە سوئال؟
- [ ] ھەئە (Recommended)
- [ ] ياق
:::
";
    let rendered = render_rich(md, "/p/myapp/docs", &doc);
    let html = render_questions_into_html(&rendered.html, &rendered.questions, &[], "/q");

    assert!(
        html.contains("<h1 id=\"section\" dir=\"auto\" class=\"has-arabic\">ئۇيغۇرچە تېما</h1>"),
        "{html}"
    );
    assert!(
        html.contains(
            "<h2 id=\"guide-to\" dir=\"auto\" class=\"has-arabic\">Guide to ئۇيغۇرچە</h2>"
        ),
        "{html}"
    );
    assert!(
        html.contains("<h2 id=\"plain-heading\" dir=\"auto\">Plain heading</h2>"),
        "{html}"
    );
    assert!(
        html.contains("<p dir=\"auto\">بۇ بىر ئۇيغۇرچە جۈملە.</p>"),
        "{html}"
    );
    assert!(html.contains("<ul>"), "{html}");
    assert!(html.contains("<li dir=\"auto\">بىرىنچى</li>"), "{html}");
    assert!(html.contains("<ol start=\"3\">"), "{html}");
    assert!(html.contains("<blockquote>"), "{html}");
    assert!(
        html.contains("<p class=\"callout-title\">Note</p>"),
        "{html}"
    );
    assert!(
        html.contains("<p dir=\"auto\">ئۇيغۇرچە ئىزاھات</p>"),
        "{html}"
    );
    assert!(html.contains("<table>"), "{html}");
    assert!(html.contains("<th dir=\"auto\">تۈر</th>"), "{html}");
    assert!(html.contains("<td dir=\"auto\">ئۇيغۇرچە</td>"), "{html}");
    assert!(html.contains("&lt;p&gt;literal&lt;/p&gt;"), "{html}");
    assert!(!html.contains("<p dir=\"auto\">literal"), "{html}");
    assert!(!html.contains("<p dir=\"auto\">code"), "{html}");
    assert!(
        html.contains("<legend class=\"q-prompt\" dir=\"auto\">ئۇيغۇرچە سوئال؟</legend>"),
        "{html}"
    );
    assert!(
        html.contains("<span class=\"q-opt-label\" dir=\"auto\">ھەئە</span>"),
        "{html}"
    );
}

#[test]
fn markdown_outside_a_doc_keeps_its_links_and_runs_nothing() {
    let md = "---\nname: greet\ndescription: Greets.\n---\n\n# Greet\n\n\
See [the reference](reference.md), [a site](https://example.com) and [a trick](javascript:alert(1)).\n\n\
<script>alert(1)</script>\n\n![chart](chart.png) ![remote](https://example.com/a.png)\n\n\
> [!TIP]\n> Use their first name.\n";
    let html = render_markdown(md);
    assert!(!html.contains("name: greet"), "frontmatter shown: {html}");
    assert!(html.contains("<h1 id=\"greet\""), "{html}");
    assert!(html.contains("href=\"reference.md\""), "{html}");
    assert!(
        html.contains("href=\"https://example.com\" target=\"_blank\" rel=\"noopener noreferrer\""),
        "{html}"
    );
    assert!(!html.contains("javascript:"), "{html}");
    assert!(!html.contains("<script"), "{html}");
    assert!(html.contains("&lt;script&gt;"), "{html}");
    assert!(html.contains("src=\"\" alt=\"chart\""), "{html}");
    assert!(html.contains("src=\"https://example.com/a.png\""), "{html}");
    assert!(html.contains("callout-tip"), "{html}");
}

#[test]
fn landed_or_dropped_work_finishes_a_doc_and_so_does_an_approved_doc_with_none() {
    assert!(is_finished("approved", "done", ""));
    assert!(is_finished("", "dropped", ""));
    assert!(is_finished("approved", "none", ""));
    assert!(is_finished("final", "", ""));
    assert!(!is_finished("approved", "in_review", ""));
    assert!(!is_finished("approved", "", ""));
    assert!(!is_finished("in_discussion", "none", ""));
}
