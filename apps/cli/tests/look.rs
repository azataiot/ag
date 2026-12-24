// What every page of the web view shares: its address, a way to it, one
// light look and a width that fits a phone.
mod common;

use common::{OldStore, Sandbox, TestServer, assert_ok, stdout, write};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime};

const DAY: u64 = 24 * 3600;

// The pages a person goes to by themselves.
const PAGES: [(&str, &str); 20] = [
    ("inbox", "/"),
    ("work", "/work"),
    ("tasks", "/work/tasks"),
    ("sessions", "/work/sessions"),
    ("runs", "/work/runs"),
    ("approvals", "/approvals"),
    ("mail", "/mail"),
    ("project", "/p/alpha"),
    ("docs", "/search"),
    ("skills", "/skills"),
    ("notes", "/notes"),
    ("memory", "/memory"),
    ("tags", "/tags"),
    ("legacy", "/legacy"),
    ("secrets", "/secrets"),
    ("notifications", "/notifications"),
    ("admin", "/admin"),
    ("feedback", "/feedback"),
    ("ui-feedback", "/ui-feedback"),
    ("settings", "/settings"),
];

// The pages that open from a row of another.
const INNER: [(&str, &str); 18] = [
    ("inbox-item", "/?on=p/alpha/docs/search"),
    ("approval", "/approvals/1"),
    ("approvals-answered", "/approvals?show=answered"),
    ("approvals-rules", "/approvals/rules"),
    ("doc", "/p/alpha/docs/search"),
    ("sheet", "/p/alpha/sheets/sizes"),
    ("task", "/p/alpha/tasks/1"),
    ("run", "/p/alpha/runs/1"),
    ("mail-reading", "/mail?m=1"),
    ("mail-room", "/p/alpha/mail?room=build-room"),
    ("mail-log", "/p/alpha/mail/rooms/build-room/log"),
    ("note", "/notes/review-prompt"),
    ("memory-file", "/p/alpha/memory/lead/plan.md"),
    ("skill", "/p/alpha/skills/release"),
    ("search-results", "/search?q=export"),
    ("missing", "/p/alpha/docs/nothing-here"),
    ("project-mixed", "/p/beta"),
    ("project-mixed-any", "/p/beta?status=any"),
];

// An address that carries a filter, and the choice its page must show.
const FILTERED: [(&str, &str, &str); 7] = [
    ("work-alpha", "/work?project=alpha", "alpha"),
    ("tasks-alpha", "/work/tasks?project=alpha", "alpha"),
    ("sessions-alpha", "/work/sessions?project=alpha", "alpha"),
    ("runs-alpha", "/work/runs?project=alpha", "alpha"),
    ("mail-alpha", "/mail?project=alpha", "alpha"),
    ("feedback-handled", "/feedback?state=handled", "Handled"),
    ("project-plans", "/p/alpha?type=plan", "plan"),
];

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

fn call(server: &TestServer, method: &str, path: &str, token: &str, body: Value) -> Value {
    let request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{}/api/v1{path}", server.base))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .body(body.to_string())
        .unwrap();
    let mut response = agent().run(request).unwrap();
    let status = response.status().as_u16();
    let text = response.body_mut().read_to_string().unwrap();
    assert!(
        (200..300).contains(&status),
        "{method} {path}: {status} {text}"
    );
    serde_json::from_str(&text).unwrap_or(Value::String(text))
}

fn doc(data: &Path, project: &str, name: &str, title: &str, status: &str) {
    write(
        &data.join(format!("projects/{project}/docs/{name}/index.md")),
        &format!(
            "---\ntitle: {title}\ntype: plan\nstatus: {status}\n---\n\n# {title}\n\nRead the index once.\n\n## Steps\n\nMeasure, then build.\n"
        ),
    );
}

// Dates a doc that the server's history does not hold yet, so its time is
// its file's.
fn age(data: &Path, project: &str, name: &str, seconds: u64) {
    std::fs::File::options()
        .write(true)
        .open(data.join(format!("projects/{project}/docs/{name}/index.md")))
        .unwrap()
        .set_modified(SystemTime::now() - Duration::from_secs(seconds))
        .unwrap();
}

struct Store {
    _sb: Sandbox,
    server: TestServer,
}

impl Store {
    // Three projects, with something to show on every page.
    fn full() -> Store {
        let sb = Sandbox::new();
        let data = sb.server_data();
        let old = OldStore::at(&sb, "old", sb.root.join("old-store"));
        old.file(
            "projects/alpha/docs/roadmap/index.md",
            "---\ntitle: The old roadmap\ntype: plan\nstatus: approved\n---\n\nText.\n",
        )
        .commit();
        write(
            &data.data.join("config.toml"),
            &format!("[legacy]\nstores = [{:?}]\n", old.root.to_str().unwrap()),
        );
        let added = sb.server_cmd(&data.data, &["person", "add", "Sam"]);
        assert_ok(&added);
        let sam = stdout(&added).lines().nth(1).unwrap().to_string();
        for project in ["alpha", "beta", "gamma"] {
            std::fs::create_dir_all(data.data.join(format!("projects/{project}/docs"))).unwrap();
        }
        let server = data.start(&sb);
        seed_files(&server.data);
        assert_ok(&sb.server_cmd(&server.data, &["reindex"]));
        seed_work(&server, &sam);
        Store { _sb: sb, server }
    }

    fn in_a_browser(&self, script: &str, more: &[&str]) {
        let scripts = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser");
        let status = std::process::Command::new("node")
            .arg(scripts.join(script))
            .args([&self.server.base, &self.server.token])
            .args(more)
            .status()
            .unwrap();
        assert!(status.success(), "{script}");
    }

    fn page(&self, path: &str) -> (u16, String) {
        let mut got = agent()
            .get(&format!("{}{path}", self.server.base))
            .header("Authorization", &self.server.bearer())
            .call()
            .unwrap();
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap())
    }
}

fn seed_files(at: &Path) {
    let waits = "awaiting_approval";
    doc(at, "alpha", "search", "Plan for faster search", waits);
    age(at, "alpha", "search", 2 * 3600);
    doc(
        at,
        "alpha",
        "long",
        "A plan with a title that is long enough to need a second and even a third line on a phone",
        waits,
    );
    age(at, "alpha", "long", 4 * 3600);
    doc(
        at,
        "alpha",
        "uyghur",
        "ئۇيغۇرچە ئىزدەشنى تېزلىتىش پىلانى",
        waits,
    );
    age(at, "alpha", "uyghur", 5 * 3600);
    doc(at, "beta", "import", "Import notes", "draft");
    for (name, days) in [("colors", 20), ("names", 21), ("limits", 22)] {
        let title = format!("The {name} of an export");
        doc(at, "beta", name, &title, waits);
        age(at, "beta", name, days * DAY);
    }
    for (name, fields) in [
        ("shipped", "type: plan\nstatus: approved\nwork: done"),
        (
            "building",
            "type: chain\nstatus: approved\nwork: in_progress",
        ),
        ("glossary", "type: domain"),
        ("former", "type: archive\nstatus: waiting for a reply"),
    ] {
        write(
            &at.join(format!("projects/beta/docs/{name}/index.md")),
            &format!("---\ntitle: The {name} doc\n{fields}\n---\n\nText.\n"),
        );
    }
    write(
        &at.join("projects/beta/docs/import/comments/c-20261204T090000000-a.json"),
        r#"{"kind":"comment","id":"c-20261204T090000000-a","at":"20261204T090000.000Z","author":"agent@helper","quote":"Measure","body":"Is this right?"}"#,
    );
    write(
        &at.join("projects/alpha/sheets/sizes/first.csv"),
        "name,size,note\nsmall,1,fits one screen\nlarge,900,needs more than one screen to read\n",
    );
    write(
        &at.join("projects/alpha/sheets/sizes/sheet.toml"),
        "title = \"Sizes of an export\"\ntabs = [\"first\"]\n",
    );
    write(
        &at.join("projects/alpha/pages/report/index.html"),
        "<h1>Report</h1>\n",
    );
    write(
        &at.join("projects/alpha/skills/release/SKILL.md"),
        "---\nname: release\ndescription: How to make a release of the export tool. Use when a release is due.\n---\n\n# Release\n\nTag it.\n",
    );
}

fn seed_work(server: &TestServer, sam: &str) {
    let ana = server.token.as_str();
    let post = |path: &str, token: &str, body: Value| call(server, "POST", path, token, body);
    let put = |path: &str, token: &str, body: Value| call(server, "PUT", path, token, body);
    let session = |name: &str, project: &str, room: Option<&str>, state: Value| {
        let body = json!({"agent": "claude", "machine": "laptop"});
        let started = post("/sessions", ana, body);
        let token = started["token"].as_str().unwrap().to_string();
        put(
            &format!("/p/{project}/agents/{name}"),
            &token,
            json!({"description": "Works on the export", "room": room}),
        );
        post("/agents/state", &token, state);
        token
    };
    for (project, room) in [("alpha", "build-room"), ("beta", "export-room")] {
        let body = json!({"name": room, "purpose": "Ship the export"});
        post(&format!("/p/{project}/rooms"), sam, body);
    }
    post(
        "/p/alpha/mail",
        sam,
        json!({"room": "build-room", "to": ["Ana"], "body": "The build is green\n\nAll checks passed on the export fix."}),
    );
    post(
        "/p/beta/mail",
        sam,
        json!({"room": "export-room", "to": ["Ana"], "body": "Which size should an export have when a file is very large?\n\n:::question mode=single key=size\nWhich size?\n- [ ] Small (Recommended)\n- [ ] Large\n:::\n"}),
    );
    for (project, title) in [
        ("alpha", "Ship the export fix"),
        (
            "alpha",
            "Test the export on old files with names that are longer than a phone is wide",
        ),
        ("beta", "Add the CSV format"),
    ] {
        let body = json!({"title": title, "body": "It must open in a sheet."});
        post(&format!("/p/{project}/tasks"), ana, body);
    }
    let blocked =
        json!({"state": "blocked", "note": "Claude needs your permission to run git push"});
    let working = json!({"state": "working"});
    let lead = session("lead", "alpha", Some("build-room"), blocked);
    let writer = session("writer", "beta", None, json!({"state": "blocked"}));
    let builder = session("builder", "alpha", Some("build-room"), working.clone());
    let importer = session("importer", "beta", None, working.clone());
    session("tester", "alpha", None, working);
    post("/p/alpha/tasks/1/claim", &lead, json!({}));
    post("/p/alpha/tasks/2/claim", &builder, json!({}));
    post("/p/beta/tasks/3/claim", &importer, json!({}));
    post(
        "/runners",
        ana,
        json!({"name": "laptop", "harnesses": ["claude"], "projects": ["alpha"]}),
    );
    let run = |prompt: &str, machine: Option<&str>| {
        let body = json!({"project": "alpha", "prompt": prompt, "machine": machine});
        post("/runs", ana, body);
    };
    run("Fix the export", None);
    post("/runners/laptop/claim?wait=1", ana, json!({}));
    run("Test the export", Some("tower"));
    post(
        "/feedback",
        &writer,
        json!({"kind": "bug", "title": "The export command says too little", "body": "It prints nothing."}),
    );
    put(
        "/u/notes/review-prompt",
        ana,
        json!({"text": "Read the diff twice.", "title": "Review prompt", "base": "new"}),
    );
    put(
        "/p/alpha/memory/lead/plan.md",
        &lead,
        json!({"text": "# Plan\n\nShip on Friday.\n"}),
    );
    put(
        "/u/memory/codex/laptop/notes.md",
        ana,
        json!({"text": "# Mine\n"}),
    );
    post(
        "/p/alpha/approvals",
        &lead,
        json!({"kind": "step", "subject": "Merge the export fix into main"}),
    );
}

#[test]
fn every_page_answers_at_its_address() {
    let store = Store::full();
    for (name, path) in PAGES.iter().chain(&INNER) {
        let expected = if *name == "missing" { 404 } else { 200 };
        assert_eq!(store.page(path).0, expected, "{path}");
    }
}

// Each page at a phone's width and a desktop's: nothing scrolls sideways.
// With AG_SCREENSHOTS set it saves a picture of each.
#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn every_page_fits_a_phone_and_a_desktop_in_a_browser() {
    let mut pages: Vec<Value> = PAGES.iter().chain(&INNER).map(|p| json!(p)).collect();
    pages.extend(FILTERED.iter().map(|p| json!(p)));
    let store = Store::full();
    let (_, work) = store.page("/work");
    let lead = &work[..work.find(">@lead</a>").unwrap()];
    let session = links(lead).pop().unwrap();
    pages.push(json!(("session", session)));
    pages.push(json!(("session-end", format!("{session}/end"))));
    store.in_a_browser("pages.cjs", &[&json!(pages).to_string()]);
}

#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn the_page_says_when_it_is_cut_off_and_the_sidebar_comes_back_in_a_browser() {
    Store::full().in_a_browser("shell.cjs", &[]);
}

// The addresses that the links of a page lead to.
fn links(html: &str) -> Vec<&str> {
    html.split(" href=\"")
        .skip(1)
        .map(|rest| &rest[..rest.find('"').unwrap()])
        .collect()
}

// Every page is one of the sidebar, or one step from it: a page of
// Settings, or a tab of Work.
#[test]
fn every_page_is_at_most_two_steps_from_the_sidebar() {
    let store = Store::full();
    let (_, start) = store.page("/");
    let side = &start[start.find("<aside").unwrap()..start.find("</aside>").unwrap()];
    let (settings, work) = (store.page("/settings").1, store.page("/work").1);
    let near: Vec<&str> = [side, &settings, &work]
        .into_iter()
        .flat_map(links)
        .collect();
    for (name, path) in PAGES {
        assert!(near.contains(&path), "nothing leads to {name}: {near:?}");
    }
    for (name, path) in PAGES {
        let (_, html) = store.page(path);
        let side = &html[html.find("<aside").unwrap()..html.find("</aside>").unwrap()];
        assert!(
            side.contains("aria-current"),
            "{name} is nowhere in the sidebar"
        );
    }
}

fn side(html: &str) -> &str {
    &html[html.find("<aside").unwrap()..html.find("</aside>").unwrap()]
}

#[test]
fn approvals_is_an_item_of_the_main_menu_right_below_the_inbox() {
    let store = Store::full();
    let (_, html) = store.page("/approvals");
    let menu = side(&html).split("</div>").nth(1).unwrap();
    assert_eq!(links(menu), ["/", "/approvals", "/work", "/mail"]);
    let marked: Vec<&str> = side(&html)
        .split("<a ")
        .filter(|a| a.split('>').next().unwrap().contains("aria-current"))
        .flat_map(|a| a.split('"').skip_while(|w| !w.ends_with("href=")).nth(1))
        .collect();
    assert_eq!(marked, ["/approvals"], "one item is the page");
    let (_, settings) = store.page("/settings");
    let main = &settings[settings.find("<main").unwrap()..];
    assert!(!main.contains(r#"href="/approvals""#), "{main}");
}

// These lead to a page with a slash at its end, and lay one out themselves
// only to say no.
#[test]
fn a_page_name_that_is_none_shows_the_whole_sidebar() {
    let store = Store::full();
    let (_, old) = store.page("/legacy");
    let label = old.split(r#"href="/legacy/"#).nth(1).expect(&old);
    let label = label.split(['/', '"']).next().unwrap();
    for path in [
        "/p/alpha/pages/.none",
        "/legacy/none/p/alpha/pages/report",
        &format!("/legacy/{label}/p/alpha/pages/.none"),
    ] {
        let (status, html) = store.page(path);
        assert_eq!(status, 404, "{path}");
        assert!(side(&html).contains(r#"href="/p/alpha""#), "{path}: {html}");
    }
}

#[test]
fn the_pages_with_a_pane_are_seen_with_an_item_in_it() {
    let store = Store::full();
    for path in [
        "/",
        "/?on=p/alpha/docs/search",
        "/approvals",
        "/approvals/1",
    ] {
        let (status, html) = store.page(path);
        assert_eq!(status, 200, "{path}");
        let pane = html.split("data-pane").nth(1).expect(path);
        assert!(pane.contains("data-item="), "{path}: {pane}");
    }
}

#[test]
fn every_item_of_the_sidebar_has_its_icon_or_its_letter() {
    let store = Store::full();
    let (_, html) = store.page("/");
    let mut icons = std::collections::HashSet::new();
    for item in side(&html).split(r#"<a class="side-link""#).skip(1) {
        let item = &item[..item.find("</a>").unwrap()];
        let start = &item[item.find('>').unwrap() + 1..];
        if item.contains(r#"href="/p/"#) {
            let name = links(item)[0].strip_prefix("/p/").unwrap();
            let letter = name[..1].to_uppercase();
            assert!(start.starts_with(r#"<span class="side-dot k"#), "{item}");
            assert!(start.contains(&format!(">{letter}</span>")), "{item}");
        } else {
            assert!(start.starts_with("<svg "), "{item}");
            let icon = &start[..start.find("</svg>").unwrap()];
            assert!(icons.insert(icon.to_string()), "an icon twice: {item}");
        }
    }
    assert_eq!(icons.len(), 9);
}

// The palette of the web view, from the tables of Flexoki's README.
fn palette() -> HashMap<&'static str, &'static str> {
    include_str!("flexoki.txt")
        .lines()
        .map(|line| line.split_once(' ').unwrap())
        .collect()
}

// The part of the stylesheet that names every value, and the rules.
fn style() -> (&'static str, String) {
    let css = include_str!("../templates/style.css");
    let (root, rules) = css.split_once("\n* {").unwrap();
    let comment = regex::Regex::new(r"(?s)/\*.*?\*/").unwrap();
    (root, comment.replace_all(rules, "").into_owned())
}

fn tokens() -> HashMap<&'static str, &'static str> {
    style()
        .0
        .lines()
        .filter_map(|l| l.trim().strip_prefix("--")?.split_once(':'))
        .map(|(name, value)| (name, value.trim().trim_end_matches(';')))
        .collect()
}

fn contrast(a: &str, b: &str) -> f64 {
    let light = |hex: &str| {
        let part = |at: usize| {
            let v = f64::from(u8::from_str_radix(&hex[at..at + 2], 16).unwrap()) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(1) + 0.7152 * part(3) + 0.0722 * part(5)
    };
    let (a, b) = (light(a), light(b));
    (a.max(b) + 0.05) / (a.min(b) + 0.05)
}

#[test]
fn every_color_token_is_of_the_palette_and_only_a_shadow_or_a_scrim_is_see_through() {
    let palette = palette();
    assert_eq!(palette.len(), 119);
    let solid: Vec<&str> = palette.values().copied().collect();
    let clear: Vec<String> = solid
        .iter()
        .map(|hex| {
            let part = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
            format!("rgba({}, {}, {}, ", part(1), part(3), part(5))
        })
        .collect();
    let mut colors = 0;
    for (name, value) in tokens() {
        if value.starts_with('#') {
            assert!(solid.contains(&value), "--{name}: {value}");
            colors += 1;
        }
        for (at, _) in value.match_indices("rgb") {
            assert!(
                name.starts_with("shadow") || name.starts_with("scrim") || name == "top-bg",
                "--{name} is see-through"
            );
            assert!(
                clear.iter().any(|c| value[at..].starts_with(c)),
                "--{name}: {value}"
            );
        }
    }
    assert!(colors > 50, "{colors}");
}

// The grounds that text of a page stands on, and the softer ones of a
// callout, a mark or a change, where links and body text stand too.
#[test]
fn every_text_token_is_readable_on_each_ground_it_stands_on() {
    let tokens = tokens();
    let plain = ["bg", "surface", "surface-2", "sunk", "here"];
    let soft = [
        "accent-soft",
        "accent-wash",
        "attn-wash",
        "no-wash",
        "ok-wash",
        "k4-wash",
        "quote-bg",
        "code-head",
        "hl",
        "mark",
        "mark-on",
        "mark-strike",
        "diff-add",
        "diff-del",
    ];
    let mut pairs: Vec<(String, String)> = Vec::new();
    let mut cross = |inks: &[&str], papers: &[&str]| {
        for ink in inks {
            pairs.extend(papers.iter().map(|p| (ink.to_string(), p.to_string())));
        }
    };
    let body = ["ink", "ink-2", "muted", "accent", "accent-ink"];
    cross(&body, &plain);
    cross(&["attn", "no", "ok"], &plain);
    cross(&body, &soft);
    // Code in a block, in a change and under a comment's mark.
    let code = [
        "muted", "attn", "no", "ok", "k0", "k1", "k2", "k3", "k4", "k6",
    ];
    cross(&code, &plain);
    cross(
        &code,
        &["diff-add", "diff-del", "mark", "mark-on", "mark-strike"],
    );
    for (ink, wash) in [
        ("attn", "attn-wash"),
        ("ok", "ok-wash"),
        ("no", "no-wash"),
        ("k4", "k4-wash"),
        ("ok-on-ink", "ink"),
        ("no-on-ink", "ink"),
        ("on-ink", "accent-ink"),
        ("on-ink", "ink-hover"),
        ("on-ink", "ok-hover"),
    ] {
        pairs.push((ink.into(), wash.into()));
    }
    // Each rule that sets both.
    let rule = regex::Regex::new(r"\{([^{}]*)\}").unwrap();
    let ink = regex::Regex::new(r"(?:^|[;\s])color:\s*var\(--([\w-]+)\)").unwrap();
    let paper = regex::Regex::new(r"background(?:-color)?:\s*var\(--([\w-]+)\)").unwrap();
    let rules = style().1;
    let before = pairs.len();
    for found in rule.captures_iter(&rules) {
        if let (Some(a), Some(b)) = (ink.captures(&found[1]), paper.captures(&found[1])) {
            pairs.push((a[1].to_string(), b[1].to_string()));
        }
    }
    assert!(pairs.len() > before + 40, "the rules were not read");
    // The top bar shows a little of the page under it, so its own test is the
    // one in a browser.
    pairs.retain(|(_, paper)| paper != "top-bg");
    pairs.sort();
    pairs.dedup();
    let pale: Vec<String> = pairs
        .iter()
        .map(|(a, b)| (a, b, contrast(tokens[a.as_str()], tokens[b.as_str()])))
        .filter(|(_, _, ratio)| *ratio < 4.5)
        .map(|(a, b, ratio)| format!("--{a} on --{b}: {ratio:.2}"))
        .collect();
    assert!(pale.is_empty(), "{pale:#?}");
}

// --faint is for marks: a dot between details, an icon, a line.
#[test]
fn no_text_has_the_color_of_the_marks() {
    let rules = style().1;
    let rule = regex::Regex::new(r"([^{}]+)\{([^{}]*)\}").unwrap();
    for found in rule.captures_iter(&rules) {
        let sets = found[2]
            .split(';')
            .any(|d| d.trim() == "color: var(--faint)");
        let mark = |s: &str| {
            ["::before", "::after", ".sep", ".h-anchor", " svg"]
                .iter()
                .any(|end| s.trim().ends_with(end))
        };
        assert!(!sets || mark(&found[1]), "{}", &found[0]);
    }
    assert!(!include_str!("../templates/skill-editor.js").contains("color: \"var(--faint)\""));
}

// The look has one source. The files that cannot read a variable of the
// stylesheet take the two constants of view.rs, which a test there checks.
#[test]
fn no_color_is_written_outside_of_the_stylesheets_root() {
    let cli = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut files = Vec::new();
    let mut folders = vec![
        cli.join("templates"),
        cli.join("src"),
        cli.join("codemirror"),
        cli.join("pierre"),
    ];
    while let Some(folder) = folders.pop() {
        for entry in std::fs::read_dir(folder).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() && !path.ends_with("node_modules") {
                folders.push(path);
            } else if path
                .extension()
                .is_some_and(|e| ["html", "js", "css", "rs"].iter().any(|k| e == *k))
            {
                files.push(path);
            }
        }
    }
    files.push(cli.join("../../crates/core/src/highlight.rs"));
    files.push(cli.join("../../crates/core/src/docs/render.rs"));
    assert!(files.len() > 60, "{}", files.len());
    let hex = regex::Regex::new(r"(?:#|%23)([0-9a-fA-F]{3,8})(?:[^\w-]|$)").unwrap();
    let call = regex::Regex::new(r"\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(\s*[\d.]").unwrap();
    let named = regex::Regex::new(
        r#"(?:color|background|fill|stroke|border)["']?\s*[:=]\s*["']?(?:white|black|gr[ae]y|red|green|blue|yellow|orange|purple|pink|brown|navy|teal|silver)\b"#,
    )
    .unwrap();
    let painted = regex::Regex::new(
        r##"(?:color|background|fill|stroke|border|shadow)["']?\s*[:=][^;]*#[0-9a-fA-F]{3,4}\b"##,
    )
    .unwrap();
    let mix = regex::Regex::new(r"color-mix\(in srgb, var\(--([\w-]+)\) \d+%, ([^)]*)\)").unwrap();
    let mut found = Vec::new();
    for file in files {
        let text = std::fs::read_to_string(&file).unwrap();
        let text = match file.file_name().unwrap().to_str().unwrap() {
            "style.css" => style().1,
            name if name.ends_with(".rs") => text.split("#[cfg(test)]").next().unwrap().to_string(),
            _ => text,
        };
        for line in text.lines() {
            let constant = file.ends_with("src/view.rs")
                && (line.starts_with("pub const PAPER:") || line.starts_with("pub const INK:"));
            // "#412" names a mail.
            let color = |digits: &str| {
                matches!(digits.len(), 6 | 8)
                    || painted.is_match(line)
                    || matches!(digits.len(), 3 | 4)
                        && digits.chars().any(|c| c.is_ascii_alphabetic())
            };
            let literal = hex.captures_iter(line).any(|c| color(&c[1]))
                || call.is_match(line)
                || named.is_match(line);
            // Only the base colors keep their hue when they are thinned.
            let blend = mix
                .captures_iter(line)
                .any(|c| !["bg", "on-ink"].contains(&&c[1]) || &c[2] != "transparent");
            if (literal && !constant) || blend {
                found.push(format!("{}: {}", file.display(), line.trim()));
            }
        }
    }
    assert!(found.is_empty(), "{found:#?}");
}

#[test]
fn the_app_icon_and_the_browsers_frame_have_the_colors_of_the_page() {
    let store = Store::full();
    let tokens = tokens();
    let (_, page) = store.page("/");
    let frame = format!(r#"<meta name="theme-color" content="{}">"#, tokens["bg"]);
    assert!(page.contains(&frame), "{page}");
    assert!(
        page.contains(r#"<link rel="icon" href="/icon.svg""#),
        "{page}"
    );
    let manifest: Value = serde_json::from_str(&store.page("/manifest.webmanifest").1).unwrap();
    assert_eq!(manifest["background_color"], tokens["bg"]);
    assert_eq!(manifest["theme_color"], tokens["bg"]);
    let (_, icon) = store.page("/icon.svg");
    for token in ["ink", "on-ink"] {
        assert!(
            icon.contains(&format!("fill='{}'", tokens[token])),
            "{icon}"
        );
    }
}

// Everything that draws color with a script of its own: a diagram, code, a
// patch and the skill editor. With AG_SCREENSHOTS set it saves the doc.
#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn every_color_on_a_page_is_of_the_palette_in_a_browser() {
    let store = Store::full();
    write(
        &store
            .server
            .data
            .join("projects/alpha/docs/colors/index.md"),
        include_str!("colors.md"),
    );
    assert_ok(&store._sb.server_cmd(&store.server.data, &["reindex"]));
    call(
        &store.server,
        "POST",
        "/p/alpha/docs/colors/comments",
        &store.server.token,
        json!({"quote": "a sentence that gets a comment", "body": "Which one?"}),
    );
    let old = "# Notes\n\nStart here.\n\nThe [old way](/search) had `one` step.\n\nMeasure it.\n\nStop at two.\n";
    let put = |text: &str, base: Value| {
        call(
            &store.server,
            "PUT",
            "/p/alpha/docs/changed",
            &store.server.token,
            json!({"text": text, "base": base}),
        )
    };
    let first = put(old, json!("new"));
    put(
        "# Notes\n\nStart here.\n\nMeasure it.\n\nStop at three.\n\nThen [go on](/work).\n",
        first["revision"].clone(),
    );
    let (_, html) = store.page("/p/alpha/docs/changed");
    let from = html
        .rfind("/p/alpha/docs/changed?revision=")
        .unwrap_or_else(|| panic!("no revision: {html}"));
    let changed = html[from..].split('"').next().unwrap();
    let pages: Vec<&str> = PAGES.iter().chain(&INNER).map(|(_, path)| *path).collect();
    store.in_a_browser(
        "colors.cjs",
        &[
            &json!(palette()).to_string(),
            "/p/alpha/docs/colors",
            &json!(pages).to_string(),
            changed,
        ],
    );
}

// Text that fades with its ground is paler than its color says, and leaves
// the palette. Only a mark without text may be see-through.
#[test]
fn no_rule_fades_text() {
    let css = include_str!("../templates/style.css");
    let mut faded = Vec::new();
    for (at, _) in css.match_indices("opacity:") {
        let value = css[at + 8..].split([';', '}']).next().unwrap().trim();
        if matches!(value.parse::<f32>(), Ok(v) if v == 0.0 || v == 1.0) {
            continue;
        }
        let rule = css[..at].rfind('{').unwrap();
        let from = css[..rule].rfind(['}', '/']).map_or(0, |i| i + 1);
        faded.push(css[from..rule].trim());
    }
    let marks = [
        ".toc-line",
        ".toc-bar[data-dist=\"2\"] .toc-line",
        ".toc-bar[data-dist=\"1\"] .toc-line",
        ".file-tree a::before",
    ];
    assert_eq!(faded, marks);
}

// The start page listed the docs before the Docs page did, and its links to
// older ones may be kept.
#[test]
fn an_address_of_the_older_start_page_leads_to_the_docs() {
    let store = Store::full();
    for query in ["before=1:%2Fnone", "through=1:%2Fnone"] {
        let got = agent()
            .get(&format!("{}/?{query}", store.server.base))
            .header("Authorization", &store.server.bearer())
            .call()
            .unwrap();
        assert!(got.status().is_redirection(), "{query}: {}", got.status());
        let to = got.headers().get("location").unwrap().to_str().unwrap();
        assert!(to.starts_with("/search?"), "{query}: {to}");
        assert_eq!(store.page(to).0, 200, "{to}");
    }
}

#[test]
fn no_page_or_asset_knows_a_dark_theme() {
    let store = Store::full();
    let mut seen = std::collections::HashSet::new();
    for (name, path) in PAGES.iter().chain(&INNER) {
        let (_, html) = store.page(path);
        for asset in links(&html)
            .into_iter()
            .chain(
                html.split(" src=\"")
                    .skip(1)
                    .map(|r| r.split('"').next().unwrap()),
            )
            .filter(|a| a.starts_with("/assets/") && (a.ends_with(".css") || a.ends_with(".js")))
        {
            seen.insert(asset.to_string());
        }
        for word in ["data-theme", "ag.theme", "prefers-color-scheme", "Shift+T"] {
            assert!(!html.contains(word), "{name} has {word}");
        }
    }
    assert!(seen.iter().any(|a| a.contains("/style-")), "{seen:?}");
    // The viewers of others know a dark theme that nothing here turns on.
    let own = [
        "style-",
        "shell-",
        "base-",
        "doc-",
        "mail-",
        "skills-",
        "ui-feedback-",
    ];
    for asset in &seen {
        let file = asset.rsplit('/').next().unwrap();
        if !own.iter().any(|o| file.starts_with(o)) {
            continue;
        }
        let (_, text) = store.page(asset);
        for word in ["dark", "data-theme", "ag.theme", "prefers-color-scheme"] {
            assert!(!text.contains(word), "{asset} has {word}");
        }
    }
}

// The look has one place: the variables at the top of the stylesheet. A
// color anywhere else escapes it, and an unknown name silently draws nothing.
#[test]
fn every_color_is_a_variable_that_is_defined_once_and_used() {
    let css = include_str!("../templates/style.css");
    let (root, rest) = css.split_once("\n* {").unwrap();
    let hex = |line: &str| {
        line.split('#').skip(1).any(|after| {
            let word: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric())
                .collect();
            matches!(word.len(), 3 | 4 | 6 | 8) && word.chars().all(|c| c.is_ascii_hexdigit())
        })
    };
    for line in rest.lines() {
        let value = line.split_once(':').map_or("", |(_, v)| v);
        assert!(
            !hex(value) && !value.contains("rgb(") && !value.contains("rgba("),
            "a color of its own: {line}"
        );
    }
    let mut defined: Vec<&str> = root
        .lines()
        .filter_map(|l| l.trim().strip_prefix("--")?.split_once(':'))
        .map(|(name, _)| name)
        .collect();
    let all = defined.len();
    defined.sort_unstable();
    defined.dedup();
    assert_eq!(defined.len(), all, "a variable is defined twice");
    let used: std::collections::HashSet<&str> = css
        .split("var(--")
        .skip(1)
        .map(|r| r.split([')', ',', ' ']).next().unwrap())
        .collect();
    for name in &defined {
        assert!(used.contains(name), "--{name} is not used");
    }
    for name in used {
        assert!(defined.contains(&name), "--{name} is not defined");
    }
}
