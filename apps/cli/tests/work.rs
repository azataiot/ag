// Work: the blocked sessions first, then who works on what, the tasks and
// the runs, in four views of one page that says when a part of it could not
// be read.
mod common;

use common::{Sandbox, TestServer, assert_ok, stdout};
use serde_json::{Value, json};

const VIEWS: [(&str, &str, &str); 4] = [
    ("/board", "/work", "Overview"),
    ("/tasks", "/work/tasks", "Tasks"),
    ("/agents", "/work/sessions", "Sessions"),
    ("/runs", "/work/runs", "Runs"),
];

fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .max_redirects(0)
        .build()
        .new_agent()
}

struct Agent {
    token: String,
    id: String,
}

struct Events(std::sync::mpsc::Receiver<String>);

impl Events {
    // What came up to the line that is wanted.
    fn until(&self, want: &str) -> Vec<String> {
        let mut heard: Vec<String> = Vec::new();
        while heard.last().is_none_or(|l| l != want) {
            match self.0.recv_timeout(std::time::Duration::from_secs(40)) {
                Ok(line) => heard.push(line),
                Err(e) => panic!("no {want}: {e} after {heard:?}"),
            }
        }
        heard
    }
}

struct Store {
    _sb: Sandbox,
    server: TestServer,
    ana: String,
    sam: String,
}

impl Store {
    // Two projects that Ana and Sam read, and one that is Ana's alone.
    fn new() -> Store {
        let sb = Sandbox::new();
        let data = sb.server_data();
        let added = sb.server_cmd(&data.data, &["person", "add", "Sam"]);
        assert_ok(&added);
        let sam = stdout(&added).lines().nth(1).unwrap().to_string();
        for project in ["alpha", "beta", "closed"] {
            std::fs::create_dir_all(data.data.join(format!("projects/{project}/docs"))).unwrap();
        }
        let server = data.start(&sb);
        assert_ok(&sb.server_cmd(&data.data, &["access", "grant", "Ana", "closed"]));
        let ana = server.token.clone();
        Store {
            _sb: sb,
            server,
            ana,
            sam,
        }
    }

    fn call(&self, method: &str, path: &str, token: &str, body: Value) -> Value {
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", self.server.base))
            .header("Authorization", format!("Bearer {token}"))
            .header("Content-Type", "application/json")
            .body(body.to_string())
            .unwrap();
        let mut response = http().run(request).unwrap();
        let status = response.status().as_u16();
        let text = response.body_mut().read_to_string().unwrap();
        assert!(status < 300, "{method} {path}: {status} {text}");
        serde_json::from_str(&text).unwrap_or(Value::String(text))
    }

    fn session(&self, person: &str, machine: &str, project: &str) -> Agent {
        let body = json!({"agent": "claude", "machine": machine, "project": project});
        let started = self.call("POST", "/sessions", person, body);
        Agent {
            token: started["token"].as_str().unwrap().to_string(),
            id: started["session"].as_str().unwrap().to_string(),
        }
    }

    // A session with a name in a project, or in one room of it.
    fn named(&self, person: &str, project: &str, name: &str, room: Option<&str>) -> Agent {
        let agent = self.session(person, "laptop", project);
        let body = room.map_or(json!({}), |r| json!({"room": r}));
        let path = format!("/p/{project}/agents/{name}");
        self.call("PUT", &path, &agent.token, body);
        agent
    }

    fn says(&self, agent: &Agent, state: &str, note: Option<&str>) {
        let body = json!({"state": state, "note": note});
        self.call("POST", "/agents/state", &agent.token, body);
    }

    fn room(&self, project: &str, name: &str) {
        let body = json!({"name": name, "purpose": "Ship it"});
        self.call("POST", &format!("/p/{project}/rooms"), &self.sam, body);
    }

    fn task(&self, project: &str, title: &str, holder: Option<&Agent>) -> i64 {
        let body = json!({"title": title});
        let task = self.call("POST", &format!("/p/{project}/tasks"), &self.ana, body);
        let id = task["id"].as_i64().unwrap();
        if let Some(agent) = holder {
            let path = format!("/p/{project}/tasks/{id}/claim");
            self.call("POST", &path, &agent.token, json!({}));
        }
        id
    }

    fn runner(&self, person: &str, name: &str) {
        self.runner_for(person, name, &["alpha"]);
    }

    fn runner_for(&self, person: &str, name: &str, projects: &[&str]) {
        let body = json!({"name": name, "harnesses": ["claude"], "projects": projects});
        self.call("POST", "/runners", person, body);
    }

    fn run(&self, prompt: &str) -> i64 {
        self.run_in("alpha", prompt, None)
    }

    fn run_in(&self, project: &str, prompt: &str, machine: Option<&str>) -> i64 {
        let body = json!({"project": project, "prompt": prompt, "machine": machine});
        self.call("POST", "/runs", &self.ana, body)["id"]
            .as_i64()
            .unwrap()
    }

    fn sql(&self, text: &str) {
        rusqlite::Connection::open(self.server.data.join("server.sqlite"))
            .unwrap()
            .execute_batch(text)
            .unwrap();
    }

    fn get(&self, path: &str, token: &str) -> (u16, String, Option<String>) {
        let mut got = http()
            .get(&format!("{}{path}", self.server.base))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        let to = got
            .headers()
            .get("location")
            .map(|l| l.to_str().unwrap().to_string());
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap(), to)
    }

    // The live events of one reader, line by line as they come.
    fn events(&self, token: &str) -> Events {
        use std::io::BufRead;
        let mut stream = http()
            .get(&format!("{}/events", self.server.base))
            .header("Authorization", &format!("Bearer {token}"))
            .call()
            .unwrap();
        assert_eq!(stream.status().as_u16(), 200);
        let (send, lines) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = std::io::BufReader::new(stream.body_mut().as_reader());
            for line in reader.lines().map_while(Result::ok) {
                if send.send(line).is_err() {
                    return;
                }
            }
        });
        Events(lines)
    }

    fn page(&self, path: &str) -> String {
        self.page_as(path, &self.ana)
    }

    fn page_as(&self, path: &str, token: &str) -> String {
        let (status, html, _) = self.get(path, token);
        assert_eq!(status, 200, "{path}: {html}");
        let main = html.find("<main").unwrap();
        html[main..html.find("</main>").unwrap()].to_string()
    }

    fn post(&self, path: &str, origin: &str, fields: &[(&str, &str)]) -> (u16, String) {
        let mut got = http()
            .post(&format!("{}{path}", self.server.base))
            .header("Authorization", &format!("Bearer {}", self.ana))
            .header("Origin", origin)
            .send_form(fields.iter().copied())
            .unwrap();
        let status = got.status().as_u16();
        (status, got.body_mut().read_to_string().unwrap())
    }

    fn lives(&self, agent: &Agent) -> bool {
        let got = http()
            .get(&format!("{}/api/v1/whoami", self.server.base))
            .header("Authorization", &format!("Bearer {}", agent.token))
            .call()
            .unwrap();
        got.status().as_u16() == 200
    }
}

// The section of a page that a heading names.
fn section<'a>(html: &'a str, id: &str) -> &'a str {
    let mark = format!(r#"aria-labelledby="{id}""#);
    let from = html
        .find(&mark)
        .unwrap_or_else(|| panic!("no {id}: {html}"));
    let rest = &html[from..];
    &rest[..rest.find("</section>").unwrap()]
}

fn row<'a>(html: &'a str, id: &str) -> &'a str {
    let from = html
        .find(&format!(r#"data-ui-item="{id}""#))
        .unwrap_or_else(|| panic!("no row {id}: {html}"));
    let rest = &html[from..];
    &rest[..rest.find("</li>").unwrap()]
}

fn at(html: &str, text: &str) -> usize {
    html.find(text)
        .unwrap_or_else(|| panic!("no {text}: {html}"))
}

#[test]
fn an_older_address_opens_its_view_and_keeps_its_project() {
    let store = Store::new();
    for (old, new, tab) in VIEWS {
        for query in ["", "?project=alpha"] {
            let (status, _, to) = store.get(&format!("{old}{query}"), &store.ana);
            assert!((300..400).contains(&status), "{old}: {status}");
            assert_eq!(to.unwrap(), format!("{new}{query}"));
            let html = store.page(&format!("{new}{query}"));
            let on = format!(r#"href="{new}{query}" class="on" aria-current="page">{tab}"#);
            assert!(html.contains(&on), "{on}: {html}");
        }
        assert_eq!(
            store.get(&format!("{new}?project=closed"), &store.sam).0,
            403
        );
    }
}

#[test]
fn blocked_sessions_come_first_with_their_reason() {
    let store = Store::new();
    store.room("alpha", "build-room");
    let busy = store.named(&store.ana, "alpha", "writer", None);
    store.task("alpha", "Write the docs", Some(&busy));
    let told = store.named(&store.ana, "alpha", "lead", Some("build-room"));
    store.task("alpha", "Ship the fix", Some(&told));
    store.says(&told, "blocked", Some("Claude needs <your> permission"));
    let silent = store.named(&store.ana, "beta", "scout", None);
    store.says(&silent, "blocked", None);
    let asks = store.named(&store.ana, "beta", "asker", None);
    store.says(&asks, "blocked", Some("waits for a permission"));
    let body = json!({"kind": "step", "subject": "publish the notes"});
    store.call("POST", "/p/beta/approvals", &asks.token, body);

    let html = store.page("/work");
    let blocked = section(&html, "blocked");
    assert!(at(&html, r#"id="blocked""#) < at(&html, "@writer"));
    assert!(!blocked.contains("@writer"), "{blocked}");
    let lead = row(blocked, &told.id);
    assert!(
        lead.contains("Claude needs &#60;your&#62; permission"),
        "{lead}"
    );
    assert!(lead.contains("Ship the fix"), "{lead}");
    assert!(lead.contains("build-room"), "{lead}");
    assert!(lead.contains(">blocked</span>"), "{lead}");
    assert!(lead.contains("seen now"), "{lead}");
    let scout = row(blocked, &silent.id);
    assert!(scout.contains("no reason given"), "{scout}");
    let asker = row(blocked, &asks.id);
    assert!(asker.contains("publish the notes"), "{asker}");
    assert!(asker.contains(r#"href="/approvals/1""#), "{asker}");
    // Each session shows once.
    for agent in [&busy, &told, &silent, &asks] {
        let mark = format!(r#"data-ui-item="{}""#, agent.id);
        assert_eq!(html.matches(&mark).count(), 1, "{html}");
    }
}

#[test]
fn the_other_sessions_stand_by_project_then_room_and_idle_ones_fold() {
    let store = Store::new();
    for room in ["build-room", "test-room"] {
        store.room("alpha", room);
    }
    let of = |project: &str, name: &str, room: Option<&str>| {
        let agent = store.named(&store.ana, project, name, room);
        store.task(project, &format!("Work of {name}"), Some(&agent));
        agent
    };
    of("beta", "importer", None);
    of("alpha", "tester", Some("test-room"));
    of("alpha", "builder", Some("build-room"));
    of("alpha", "loner", None);
    let idle = store.named(&store.ana, "alpha", "idler", None);
    store.session(&store.ana, "tower", "beta");
    let stops = store.named(&store.ana, "alpha", "stopper", Some("build-room"));
    store.says(&stops, "blocked", None);

    let html = store.page("/work");
    let others = &html[at(&html, r#"id="project-alpha""#)..];
    let order = [
        "<h2>alpha</h2>",
        "build-room, test-room · 4 sessions, 1 blocked",
        ">build-room</a>",
        "@builder",
        ">test-room</a>",
        "@tester",
        "@loner",
        "<h2>beta</h2>",
        ">1 session<",
        "@importer",
        r#"id="no-task""#,
        "2 sessions without a task",
        "@idler",
    ];
    let places: Vec<usize> = order.iter().map(|t| at(others, t)).collect();
    assert!(places.is_sorted(), "{places:?} {html}");
    assert!(row(&html, &idle.id).contains("alpha"), "{html}");

    let alpha = store.page("/work?project=alpha");
    assert!(!alpha.contains("@importer"), "{alpha}");
    assert!(alpha.contains("1 session without a task"), "{alpha}");
}

// The answer to a block may not reach ag, so its age shows, and an agent
// that never tells of a block is named.
#[test]
fn an_old_block_shows_its_age_and_a_harness_that_tells_of_none_is_named() {
    let store = Store::new();
    let old = store.named(&store.ana, "alpha", "lead", None);
    store.says(&old, "blocked", None);
    store.sql("UPDATE sessions SET state_at = state_at - 7200");
    let html = store.page("/work");
    assert!(row(&html, &old.id).contains(">for 2h</span>"), "{html}");
    store.sql("UPDATE sessions SET state_at = state_at + 6720");
    let html = store.page("/work");
    assert!(row(&html, &old.id).contains(">for 8 min</span>"), "{html}");
    // In the first minute the time it was seen says enough.
    store.says(&old, "blocked", None);
    let html = store.page("/work");
    assert!(!row(&html, &old.id).contains("work-age"), "{html}");
    assert!(!html.contains("not tell ag"), "{html}");
    let body = json!({"agent": "codex", "machine": "laptop", "project": "alpha"});
    store.call("POST", "/sessions", &store.ana, body);
    let html = store.page("/work");
    assert!(
        html.contains("codex does not tell ag when a session is blocked."),
        "{html}"
    );
}

// The Inbox counts what Work lists, for each viewer.
#[test]
fn the_inbox_counts_the_sessions_that_work_lists_as_blocked() {
    let store = Store::new();
    for (project, name) in [("alpha", "one"), ("beta", "two"), ("closed", "three")] {
        let agent = store.named(&store.ana, project, name, None);
        store.says(&agent, "blocked", None);
    }
    let ended = store.named(&store.ana, "alpha", "four", None);
    store.says(&ended, "blocked", None);
    store.call("DELETE", "/sessions/current", &ended.token, json!({}));
    let went_on = store.named(&store.sam, "alpha", "five", None);
    store.says(&went_on, "blocked", None);
    store.says(&went_on, "working", None);
    for (token, blocked) in [(&store.ana, 3), (&store.sam, 2)] {
        let inbox = store.page_as("/", token);
        let line = &inbox[at(&inbox, r#"class="blocked""#)..];
        assert!(line.contains(&format!("{blocked} blocked")), "{line}");
        assert!(line.contains(r#"href="/work#blocked""#), "{line}");
        let html = store.page_as("/work", token);
        let rows = section(&html, "blocked").matches("data-ui-item=").count();
        assert_eq!(rows, blocked, "{html}");
        assert_eq!(html.contains("@three"), blocked == 3, "{html}");
    }
}

#[test]
fn two_agents_of_one_name_stay_apart() {
    let store = Store::new();
    let first = store.session(&store.ana, "laptop", "alpha");
    let second = store.session(&store.ana, "tower", "alpha");
    let third = store.session(&store.sam, "tower", "alpha");
    let fourth = store.session(&store.sam, "tower", "alpha");
    for agent in [&first, &second, &third, &fourth] {
        store.task("alpha", "Work", Some(agent));
    }
    for path in ["/work", "/work/sessions"] {
        let html = store.page(path);
        assert!(row(&html, &first.id).contains("on laptop"), "{html}");
        assert!(row(&html, &second.id).contains("on tower"), "{html}");
        assert!(row(&html, &third.id).contains("started by Sam"), "{html}");
        // Nothing but the session tells these two apart.
        for agent in [&third, &fourth] {
            let row = row(&html, &agent.id);
            assert!(row.contains(&format!(">{}</code>", agent.id)), "{row}");
        }
    }
}

#[test]
fn a_session_ends_only_with_a_confirmation_that_names_it() {
    let store = Store::new();
    store.room("alpha", "build-room");
    let mine = store.named(&store.ana, "alpha", "lead", Some("build-room"));
    let task = store.task("alpha", "Ship the fix", Some(&mine));
    let theirs = store.named(&store.sam, "alpha", "helper", None);
    let here = store.server.base.as_str();

    // No page has a button that ends a session at once.
    let details = format!("/work/sessions/{}", mine.id);
    let ask = format!("{details}/end");
    for path in ["/work", "/work/sessions", details.as_str()] {
        let html = store.page(path);
        assert!(!html.contains(r#"method="post""#), "{path}: {html}");
        assert!(html.contains(&details), "{path}: {html}");
    }
    let to_ask = format!(r#"href="{ask}""#);
    assert!(store.page(&details).contains(&to_ask));
    let other = store.page(&format!("/work/sessions/{}", theirs.id));
    assert!(!other.contains(r#"/end""#), "{other}");

    let html = store.page(&ask);
    for said in [
        "@lead",
        "build-room",
        "laptop",
        "Its token stops working",
        "Ship the fix",
        &format!("/tasks/{task}"),
        "except those about notes and tags",
        "come back as a new session without this name",
    ] {
        assert!(html.contains(said), "{said}: {html}");
    }
    assert!(html.contains(&format!(r#"name="confirm" value="{}""#, mine.id)));

    // The server refuses an End that nobody confirmed, at the old address too.
    let old = format!("/agents/{}/end", mine.id);
    for path in [&ask, &old] {
        for fields in [
            &[][..],
            &[("confirm", "yes")],
            &[("confirm", theirs.id.as_str())],
        ] {
            let (status, html) = store.post(path, here, fields);
            assert_eq!(status, 400, "{path} {fields:?}: {html}");
            assert!(html.contains(r#"name="confirm""#), "{html}");
        }
    }
    let yes = [("confirm", mine.id.as_str())];
    assert_eq!(store.post(&ask, "https://elsewhere.example", &yes).0, 403);
    assert!(store.lives(&mine));
    let not_mine = format!("/work/sessions/{}/end", theirs.id);
    assert_eq!(store.get(&not_mine, &store.ana).0, 403);
    let confirmed = [("confirm", theirs.id.as_str())];
    assert_eq!(store.post(&not_mine, here, &confirmed).0, 403);
    assert!(store.lives(&theirs));

    assert_eq!(store.post(&ask, here, &yes).0, 303);
    assert!(!store.lives(&mine));
    let html = store.page(&details);
    assert!(html.contains("ended"), "{html}");
    assert!(!html.contains(&to_ask), "{html}");
}

#[test]
fn a_session_shows_only_to_those_who_read_its_project() {
    let store = Store::new();
    let hidden = store.named(&store.ana, "closed", "lead", None);
    let details = format!("/work/sessions/{}", hidden.id);
    assert_eq!(store.get(&details, &store.ana).0, 200);
    for path in [details.clone(), format!("{details}/end")] {
        let (status, html, _) = store.get(&path, &store.sam);
        assert_eq!(status, 404, "{html}");
        assert!(!html.contains("@lead"), "{html}");
    }
    assert_eq!(store.get("/work/sessions/s-none", &store.ana).0, 404);
}

#[test]
fn runs_that_no_runner_can_take_are_a_fault() {
    const FAULT: &str = "no runner is online";
    let store = Store::new();
    let faults = |yes: bool, why: &str| {
        for path in ["/work", "/work/runs"] {
            let html = store.page(path);
            assert_eq!(html.contains(FAULT), yes, "{why}, {path}: {html}");
        }
    };
    let quiet = |seconds: i64| {
        store.sql(&format!(
            "UPDATE runners SET last_seen_at = strftime('%s','now') - {seconds}"
        ));
    };
    store.runner(&store.ana, "laptop");
    quiet(3600);
    faults(false, "nothing is queued");
    let first = store.run("Fix the export");
    store.run("Test the export");
    faults(true, "the runner is away");
    let html = store.page("/work");
    assert!(
        html.contains("2 runs are queued and no runner is online"),
        "{html}"
    );
    assert!(html.contains(r#"href="/work/runs#going""#), "{html}");
    assert!(!store.page("/work?project=beta").contains(FAULT));

    // Someone else's runner does not take Ana's runs.
    store.runner(&store.sam, "tower");
    let html = store.page("/work");
    assert!(
        html.contains("2 runs are queued and none of the runners online can take them"),
        "{html}"
    );

    let claim = "/runners/laptop/claim?wait=0";
    store.call("POST", claim, &store.ana, json!({}));
    faults(false, "the runner is back");

    // A runner with no free slot asks for nothing, and is still there.
    quiet(3600);
    faults(true, "the runner went silent");
    let output = format!("/runs/{first}/output");
    store.call("POST", &output, &store.ana, json!(""));
    faults(false, "the runner sent output");

    // One that stopped is away, though its run still looks open.
    quiet(125);
    let run = store.call("GET", &format!("/runs/{first}"), &store.ana, json!({}));
    assert_eq!(run["state"], "running", "{run}");
    faults(true, "the runner stopped during its run");
}

// A runner may serve projects that a reader may not know of.
#[test]
fn a_runner_names_no_project_that_the_reader_may_not_read() {
    let store = Store::new();
    store.runner_for(&store.ana, "laptop", &["alpha", "closed"]);
    assert!(store.page("/work/runs").contains("alpha, closed"));
    for path in ["/work", "/work/runs"] {
        let html = store.page_as(path, &store.sam);
        assert!(!html.contains("closed"), "{path}: {html}");
    }
    assert!(store.page_as("/work/runs", &store.sam).contains(">laptop<"));
    let known = store.call("GET", "/runners", &store.sam, json!({}));
    assert!(!known.to_string().contains("closed"), "{known}");

    // One that serves only such projects changes nothing for them.
    let store = Store::new();
    store.run("Fix the export");
    let seen = |path: &str| store.page_as(path, &store.sam);
    let before = [seen("/work"), seen("/work/runs")];
    assert!(before[0].contains("no runner is online"), "{}", before[0]);
    store.runner_for(&store.ana, "vault", &["closed"]);
    assert_eq!(before, [seen("/work"), seen("/work/runs")]);
    let known = store.call("GET", "/runners", &store.sam, json!({}));
    assert_eq!(known, json!([]));
}

// More runs than a list shows, in projects that a reader knows and does not
// know, some for a runner that is online and one for none.
#[test]
fn every_run_that_waits_counts_whatever_a_list_leaves_out() {
    let store = Store::new();
    let over = store.run("Ship the export");
    store.call("POST", &format!("/runs/{over}/stop"), &store.ana, json!({}));
    store.runner(&store.ana, "laptop");
    let alone = store.run_in("alpha", "Test the export", Some("tower"));
    for _ in 0..51 {
        store.run_in("closed", "Keep the plan", Some("tower"));
    }
    const ONE: &str = "1 run is queued and none of the runners online can take it";
    let mark = |id: i64| format!(r#"href="/p/alpha/runs/{id}""#);
    let check = |why: &str| {
        for path in ["/work", "/work/runs"] {
            let html = store.page_as(path, &store.sam);
            assert!(html.contains(ONE), "{why}, {path}: {html}");
            assert!(!html.contains("Keep the plan"), "{why}, {path}: {html}");
        }
        let html = store.page_as("/work/runs", &store.sam);
        assert!(html.contains(&mark(alone)), "{why}: {html}");
        let ended = &html[at(&html, r#"id="ended""#)..];
        assert!(ended.contains(&mark(over)), "{why}: {html}");
        let html = store.page("/work");
        assert!(html.contains("52 runs are queued"), "{why}: {html}");
    };
    check("behind runs of a closed project");
    let listed = store.call("GET", "/runs", &store.sam, json!({}));
    assert_eq!(listed.as_array().unwrap().len(), 1, "{listed}");

    let first = store.run("Fix the export");
    for _ in 0..50 {
        store.run("Fix the export");
    }
    check("behind runs that a runner takes");
    assert!(
        store
            .page_as("/work/runs", &store.sam)
            .contains(&mark(first))
    );
}

// A runner that stops writes nothing, so the time alone tells an open page.
// It tells only the readers whose page differs.
#[test]
fn a_runner_that_goes_away_reaches_only_those_who_may_know_of_it() {
    let store = Store::new();
    store.runner_for(&store.ana, "vault", &["closed"]);
    store.sql("UPDATE runners SET last_seen_at = strftime('%s','now') - 115");
    let whole = |token: &str| {
        ["/work", "/work/runs", "/work?project=alpha", "/nav"].map(|path| {
            let (status, text, _) = store.get(path, token);
            assert_eq!(status, 200, "{path}: {text}");
            text
        })
    };
    let (ana, sam) = (store.events(&store.ana), store.events(&store.sam));
    let (ana_saw, sam_saw) = (whole(&store.ana), whole(&store.sam));
    assert!(ana_saw[1].contains("<span>online</span>"), "{}", ana_saw[1]);

    let changed = ana.until("event: changed");
    assert!(whole(&store.ana)[1].contains("<span>away</span>"));
    assert_ne!(ana_saw[3], whole(&store.ana)[3], "{changed:?}");
    assert_eq!(sam_saw, whole(&store.sam));
    let heard = sam.until("event: still");
    assert!(!heard.iter().any(|l| l == "event: changed"), "{heard:?}");
    let state = serde_json::from_str::<Value>(&sam_saw[3]).unwrap()["state"].clone();
    let ids: Vec<&str> = heard
        .iter()
        .filter_map(|l| l.strip_prefix("id: "))
        .collect();
    assert_eq!(ids, [state.as_str().unwrap()], "{heard:?}");
}

// A question that lapses writes nothing either. The pages of the person who
// may answer it change, and those of a person who does not read it stay as
// they are.
#[test]
fn a_question_that_lapses_reaches_nobody_who_does_not_read_it() {
    let store = Store::new();
    let agent = store.session(&store.ana, "laptop", "closed");
    let body = json!({"kind": "secret", "subject": "DEPLOY_KEY"});
    store.call("POST", "/p/closed/approvals", &agent.token, body);
    store.sql("UPDATE approvals SET expires_at = strftime('%s','now') + 8");
    let nav = |token: &str| {
        let (status, text, _) = store.get("/nav", token);
        assert_eq!(status, 200, "{text}");
        serde_json::from_str::<Value>(&text).unwrap()
    };
    let readers = [&store.ana, &store.sam];
    let (ana, sam) = (store.events(&store.ana), store.events(&store.sam));
    let before = readers.map(|token| nav(token));
    assert_eq!(before[0]["counts"]["approvals"], 1);
    assert_eq!(before[1]["counts"]["approvals"], 0);
    assert_eq!(before, readers.map(|token| nav(token)));

    std::thread::sleep(std::time::Duration::from_secs(9));
    let after = readers.map(|token| nav(token));
    assert_eq!(after[0]["counts"]["approvals"], 0);
    assert_ne!(before[0]["state"], after[0]["state"]);
    let heard = ana.until("event: changed");
    let id = format!("id: {}", after[0]["state"].as_str().unwrap());
    assert!(heard.contains(&id), "{id}: {heard:?}");
    assert!(
        heard.iter().any(|l| l.contains(r#""approvals":0"#)),
        "{heard:?}"
    );
    assert_eq!(before[1], after[1]);
    let heard = sam.until("event: still");
    assert!(!heard.iter().any(|l| l == "event: changed"), "{heard:?}");
}

// A runner says that it is there every half minute, and an open page has
// nothing to fetch for that.
#[test]
fn a_runner_that_only_says_it_is_there_moves_no_page() {
    let store = Store::new();
    let nav = |token: &str| store.get("/nav", token).1;
    let quiet = || store.sql("UPDATE runners SET last_seen_at = last_seen_at - 60");
    let seen = || {
        let all = store.call("GET", "/runners", &store.ana, json!({}));
        all[0]["last_seen_at"].as_i64().unwrap()
    };
    store.runner(&store.ana, "laptop");
    let run = store.run("Fix the export");
    let claim = "/runners/laptop/claim?wait=0";
    store.call("POST", claim, &store.ana, json!({}));
    let output = format!("/runs/{run}/output");
    for path in [output.as_str(), claim] {
        quiet();
        let (before, at) = ([nav(&store.ana), nav(&store.sam)], seen());
        let pushed = http()
            .post(&format!("{}/api/v1{path}", store.server.base))
            .header("Authorization", &format!("Bearer {}", store.ana))
            .send_empty()
            .unwrap();
        assert!(pushed.status().is_success(), "{path}: {}", pushed.status());
        assert!(seen() > at, "{path}");
        assert_eq!(before, [nav(&store.ana), nav(&store.sam)], "{path}");
    }

    let before = nav(&store.ana);
    let ended = json!({"exit_code": 0});
    store.call("POST", &format!("/runs/{run}/end"), &store.ana, ended);
    assert_ne!(before, nav(&store.ana));
}

// A wake run needs no project of its runner, so one that a reader may not
// know of keeps the red line away until it stops.
#[test]
fn a_hidden_runner_that_goes_away_shows_only_as_a_red_line() {
    let store = Store::new();
    store.runner_for(&store.ana, "vault", &["closed"]);
    store.run("Answer the mail");
    store.sql(
        "UPDATE runs SET wake = 'resume';
         UPDATE runners SET last_seen_at = strftime('%s','now') - 117",
    );
    let state = || {
        let (_, nav, _) = store.get("/nav", &store.sam);
        serde_json::from_str::<Value>(&nav).unwrap()["state"].clone()
    };
    const FAULT: &str = "1 run is queued and no runner is online";
    let online = state();
    assert!(!store.page_as("/work", &store.sam).contains(FAULT));
    std::thread::sleep(std::time::Duration::from_secs(6));
    let html = store.page_as("/work", &store.sam);
    assert!(html.contains(FAULT), "{html}");
    let away = state();
    assert_ne!(online, away);
    assert_eq!(away, state());
}

// The line speaks of the runners that its page lists.
#[test]
fn the_red_line_of_one_project_speaks_of_its_own_runners() {
    let store = Store::new();
    store.runner_for(&store.ana, "laptop", &["beta"]);
    store.run("Fix the export");
    for path in ["/work", "/work/runs"] {
        let html = store.page(path);
        assert!(
            html.contains("none of the runners online"),
            "{path}: {html}"
        );
        let html = store.page(&format!("{path}?project=alpha"));
        assert!(html.contains("no runner is online"), "{path}: {html}");
    }
    let html = store.page("/work/runs?project=alpha");
    assert!(html.contains("No runner works for alpha"), "{html}");
}

// A session whose hooks have said nothing has no state to show.
#[test]
fn a_session_of_unknown_state_never_passes_for_a_working_one() {
    let store = Store::new();
    let nameless = store.session(&store.ana, "laptop", "alpha");
    let other = store.session(&store.ana, "tower", "beta");
    let busy = store.named(&store.ana, "alpha", "busy", None);
    for path in ["/work", "/work/sessions"] {
        let html = store.page(path);
        for agent in [&nameless, &other] {
            let row = row(&html, &agent.id);
            assert!(row.contains(">state not known</span>"), "{path}: {row}");
            assert!(!row.contains(">working</span>"), "{path}: {row}");
        }
        let busy = row(&html, &busy.id);
        assert!(busy.contains(">working</span>"), "{path}: {busy}");
    }
    let html = store.page("/work");
    assert!(
        html.contains("No session is known to be blocked."),
        "{html}"
    );
    assert!(
        html.contains("The state of 2 sessions is not known."),
        "{html}"
    );
    let html = store.page("/work?project=alpha");
    assert!(
        html.contains("The state of 1 session is not known."),
        "{html}"
    );
}

#[test]
fn a_session_without_a_name_shows_what_its_hooks_said() {
    let store = Store::new();
    let nameless = store.session(&store.ana, "laptop", "alpha");
    store.says(&nameless, "blocked", Some("waits for a permission"));
    let html = store.page("/work");
    let blocked = section(&html, "blocked");
    assert!(
        row(blocked, &nameless.id).contains("waits for a permission"),
        "{blocked}"
    );
    assert!(!html.contains("is not known."), "{html}");
    let inbox = store.page("/");
    assert!(inbox.contains("1 blocked"), "{inbox}");
    store.says(&nameless, "idle", None);
    let html = store.page("/work");
    assert!(row(&html, &nameless.id).contains(">idle</span>"), "{html}");

    // A name takes its state from the session that holds it now.
    let first = store.named(&store.ana, "alpha", "lead", None);
    store.says(&first, "blocked", Some("asks a question"));
    store.says(&first, "gone", None);
    let next = store.named(&store.ana, "alpha", "lead", None);
    let html = store.page("/work");
    assert!(row(&html, &next.id).contains(">working</span>"), "{html}");
    assert!(row(&html, &first.id).contains(">gone</span>"), "{html}");
    store.says(&next, "idle", None);
    store.says(&first, "blocked", Some("asks a question"));
    let html = store.page("/work");
    assert!(row(&html, &next.id).contains(">idle</span>"), "{html}");
    assert!(row(&html, &first.id).contains(">blocked</span>"), "{html}");
}

// A session may hold a name only in a project that a reader may not read.
// They see its state, and not the words that its agent gave with it.
#[test]
fn the_note_of_a_session_named_in_a_closed_project_stays_there() {
    let store = Store::new();
    let agent = store.session(&store.ana, "laptop", "alpha");
    store.call("PUT", "/p/closed/agents/keeper", &agent.token, json!({}));
    store.says(&agent, "blocked", Some("reads the closed plan"));
    assert!(store.page("/work").contains("reads the closed plan"));
    let html = store.page_as("/work", &store.sam);
    let row = row(&html, &agent.id);
    assert!(row.contains(">blocked</span>"), "{row}");
    assert!(row.contains("no reason given"), "{row}");
    assert!(!html.contains("closed plan"), "{html}");
}

// The question that blocks a session shows only to those who may read it.
#[test]
fn a_question_of_a_closed_project_is_no_reason_for_others() {
    let store = Store::new();
    let asks = store.named(&store.ana, "alpha", "asker", None);
    store.says(&asks, "blocked", Some("waits for a permission"));
    let body = json!({"kind": "step", "subject": "publish the plan"});
    store.call("POST", "/p/closed/approvals", &asks.token, body);
    let path = format!("/work/sessions/{}", asks.id);
    for path in ["/work", "/work/sessions", &path] {
        assert!(store.page(path).contains("publish the plan"), "{path}");
        let html = store.page_as(path, &store.sam);
        assert!(!html.contains("publish the plan"), "{path}: {html}");
        assert!(html.contains("waits for a permission"), "{path}: {html}");
    }
}

#[test]
fn a_part_that_cannot_be_read_is_named_and_never_counts_as_none() {
    let cases = [
        (
            "agent_names",
            "Sessions",
            "/work/sessions",
            "No session is blocked",
        ),
        ("tasks", "Tasks", "/work/tasks", "No task waits"),
        ("runs", "Runs", "/work/runs", "No run is queued"),
        ("approvals", "Approvals", "/work", "Nothing waits for a yes"),
    ];
    for (table, source, view, none) in cases {
        let store = Store::new();
        store.named(&store.ana, "alpha", "lead", None);
        assert!(!store.page("/work").contains("could not be read"));
        store.sql(&format!("ALTER TABLE {table} RENAME TO lost_{table}"));
        for path in ["/work", view] {
            let html = store.page(path);
            let said = format!("{source} could not be read");
            assert!(html.contains(&said), "{path}: {html}");
            assert!(!html.contains(none), "{path}: {html}");
        }
        // Without the tasks, no one can say who has none.
        let html = store.page("/work");
        let folds = !matches!(table, "tasks" | "agent_names");
        assert_eq!(html.contains("without a task"), folds, "{table}: {html}");
    }
}

#[test]
fn a_title_stands_as_it_was_written_in_its_own_direction() {
    let store = Store::new();
    let agent = store.named(&store.ana, "alpha", "lead", None);
    let title = "ئۇيغۇرچە <b>ئىزدەش</b>  (v2)";
    store.task("alpha", title, Some(&agent));
    let html = store.page("/work");
    let row = row(&html, &agent.id);
    let shown = title.replace('<', "&#60;").replace('>', "&#62;");
    let from = at(row, &shown);
    let tag = &row[row[..from].rfind('<').unwrap()..from];
    assert!(tag.contains(r#"dir="auto""#), "{tag}");
}

// A project that the person folded stays so while the page updates itself,
// and a session of it that gets blocked still comes to the top.
#[test]
#[ignore = "needs Node with Playwright and Chromium; CI's browser job runs it"]
fn a_folded_project_stays_so_and_its_blocked_session_shows_in_a_browser() {
    let store = Store::new();
    let agent = store.named(&store.ana, "alpha", "builder", None);
    store.task("alpha", "Fix the export", Some(&agent));
    for (project, name) in [("alpha", "tester"), ("beta", "importer")] {
        let other = store.named(&store.ana, project, name, None);
        store.task(project, &format!("Work of {name}"), Some(&other));
    }
    store.runner(&store.ana, "laptop");
    store.run("Fix the export");
    store.sql("UPDATE runners SET last_seen_at = strftime('%s','now') - 100");
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/browser/work.cjs");
    let status = std::process::Command::new("node")
        .arg(script)
        .args([&store.server.base, &store.ana, &agent.token])
        .status()
        .unwrap();
    assert!(status.success());
}
