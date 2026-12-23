// What every page of the web view shares: its address, a way to it, one
// light look and a width that fits a phone.
mod common;

use common::{OldStore, Sandbox, TestServer, assert_ok, stdout, write};
use serde_json::{Value, json};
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
const INNER: [(&str, &str); 12] = [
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

// The letter marks are too small to count as large text.
#[test]
fn every_letter_mark_has_the_contrast_of_small_text() {
    let css = include_str!("../templates/style.css");
    let light = |name: &str| {
        let hex = css.split(&format!("  --{name}: #")).nth(1).unwrap();
        let part = |at: usize| {
            let v = f64::from(u8::from_str_radix(&hex[at..at + 2], 16).unwrap()) / 255.0;
            if v <= 0.04045 {
                v / 12.92
            } else {
                ((v + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * part(0) + 0.7152 * part(2) + 0.0722 * part(4)
    };
    let marks = (0..7).map(|k| (format!("k{k}"), format!("k{k}-bg")));
    for (ink, paper) in marks.chain([("on-ink".into(), "ink".into())]) {
        let (a, b) = (light(&ink), light(&paper));
        let ratio = (a.max(b) + 0.05) / (a.min(b) + 0.05);
        assert!(ratio >= 4.5, "--{ink} on --{paper}: {ratio:.2}");
    }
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
