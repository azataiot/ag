// The vault on the ag server: devices, `ag migrate --vault`, runs that read
// from the server, trust between devices, rotation, the read log and the
// offline copy.

mod common;

use common::*;
use std::path::Path;

const SECRET: &str = "s3cr3t-value-never-printed";
const NEWER: &str = "n3wer-value-never-printed";

fn ok(out: &std::process::Output) -> String {
    assert_ok(out);
    stdout(out)
}

fn run_print(
    s: &Sandbox,
    machine: &str,
    repo: &Path,
    args: &[&str],
    var: &str,
) -> std::process::Output {
    let out_file = s.root.join(format!("out-{machine}-{var}"));
    let _ = std::fs::remove_file(&out_file);
    let script = format!("printf %s \"${var}\" > {}", out_file.display());
    let mut full: Vec<&str> = vec!["secrets", "run"];
    full.extend(args);
    full.extend(["--", "sh", "-c", &script]);
    s.az(machine, repo, &full)
}

fn printed(s: &Sandbox, machine: &str, var: &str) -> String {
    std::fs::read_to_string(s.root.join(format!("out-{machine}-{var}"))).unwrap_or_default()
}

// The id and fingerprint of a device, from `ag devices` on any machine.
fn device(s: &Sandbox, on: &str, label: &str) -> (String, String) {
    let list = ok(&s.az(on, &s.root, &["devices"]));
    let line = list
        .lines()
        .find(|l| l.split_whitespace().nth(1) == Some(label))
        .unwrap_or_else(|| panic!("no {label} in: {list}"));
    let id = line.split_whitespace().next().unwrap().to_string();
    let print = line
        .split_whitespace()
        .find(|w| w.starts_with("SHA256:"))
        .unwrap()
        .to_string();
    (id, print)
}

#[test]
fn secrets_move_to_the_server_and_run_from_it_on_trusted_devices() {
    let s = Sandbox::new();
    let (east_store, east) = s.old_machine("east");
    let data_dir = s.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let host = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        s.az("host", &s.root, &all)
    };
    ok(&host(&["init"]));
    let added = ok(&host(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/app/docs")).unwrap();
    let server = start(&s, data);

    east_store.secret("projects/app/base", "DATABASE_URL", SECRET);
    let login = |machine: &str| {
        ok(&s.az(
            machine,
            &s.root,
            &["remote", "set", &server.base, "--machine", machine],
        ));
        ok(&s.az_input(
            machine,
            &s.root,
            &["remote", "login"],
            &format!("{token}\n"),
        ));
    };
    login("east");

    // Without --yes it only says what it would do.
    let plan = ok(&s.az("east", &s.root, &["migrate", "--vault"]));
    assert!(plan.contains("register this machine (east)"), "{plan}");
    assert!(plan.contains("nothing changed yet"), "{plan}");
    let moved = ok(&s.az("east", &s.root, &["migrate", "--vault", "--yes"]));
    assert!(moved.contains("copied 1 version(s)"), "{moved}");
    let again = ok(&s.az("east", &s.root, &["migrate", "--vault", "--yes"]));
    assert!(
        again.contains("copied 0 version(s) to the server, 1 were there already"),
        "{again}"
    );

    // The run reads from the server, and the vault's git repo is no longer
    // written.
    assert_ok(&run_print(&s, "east", &east, &[], "DATABASE_URL"));
    assert_eq!(printed(&s, "east", "DATABASE_URL"), SECRET);
    let explained = ok(&s.az("east", &east, &["secrets", "run", "--explain"]));
    assert!(
        explained.contains("DATABASE_URL  base  Value"),
        "{explained}"
    );
    let vault_item = s
        .cache_home("east")
        .join("vault/projects/app/base/DATABASE_URL");
    let before = std::fs::read_dir(&vault_item).unwrap().count();
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "DATABASE_URL"], NEWER));
    assert_eq!(std::fs::read_dir(&vault_item).unwrap().count(), before);
    assert_ok(&run_print(&s, "east", &east, &[], "DATABASE_URL"));
    assert_eq!(printed(&s, "east", "DATABASE_URL"), NEWER);
    let history = ok(&s.az("east", &east, &["secrets", "history", "DATABASE_URL"]));
    assert_eq!(history.lines().count(), 2, "{history}");
    assert!(history.contains("by Ana/east"), "{history}");
    let oldest = history
        .lines()
        .find(|l| !l.starts_with('*'))
        .and_then(|l| l.split_whitespace().next())
        .unwrap()
        .to_string();
    ok(&s.az("east", &east, &["secrets", "use", "DATABASE_URL", &oldest]));
    assert_ok(&run_print(&s, "east", &east, &[], "DATABASE_URL"));
    assert_eq!(printed(&s, "east", "DATABASE_URL"), SECRET);
    ok(&s.az_input("east", &east, &["secrets", "set", "DATABASE_URL"], NEWER));

    // A second machine of Ana's joins: until a trusted device vouches for
    // it, and someone rotates, it cannot read.
    let (_west_store, west) = s.old_machine("west");
    login("west");
    ok(&s.az("west", &s.root, &["migrate", "--vault", "--yes"]));
    let refused = run_print(&s, "west", &west, &[], "DATABASE_URL");
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("does not trust"),
        "{}",
        stderr(&refused)
    );
    let (west_id, west_print) = device(&s, "west", "Ana/west");
    let (east_id, east_print) = device(&s, "east", "Ana/east");
    let wrong = s.az(
        "east",
        &s.root,
        &["devices", "trust", &west_id, "--fingerprint", &east_print],
    );
    assert!(!wrong.status.success());
    ok(&s.az(
        "east",
        &s.root,
        &["devices", "trust", &west_id, "--fingerprint", &west_print],
    ));
    ok(&s.az(
        "west",
        &s.root,
        &["devices", "trust", &east_id, "--fingerprint", &east_print],
    ));
    let rotated = ok(&s.az("east", &east, &["secrets", "rotate"]));
    assert!(rotated.contains("re-encrypted"), "{rotated}");
    assert_ok(&run_print(&s, "west", &west, &[], "DATABASE_URL"));
    assert_eq!(printed(&s, "west", "DATABASE_URL"), NEWER);

    // Every read of ciphertext is in the log, with the machine.
    let reads = ureq::get(format!("{}/api/v1/p/app/secrets-reads", server.base))
        .header("Authorization", &format!("Bearer {token}"))
        .call()
        .unwrap()
        .body_mut()
        .read_to_string()
        .unwrap();
    assert!(reads.contains("\"machine\":\"west\""), "{reads}");
    assert!(reads.contains("DATABASE_URL"), "{reads}");
    assert!(!reads.contains(SECRET) && !reads.contains(NEWER));

    // The console shows names, readers and devices, never a value.
    let http: ureq::Agent = ureq::Agent::config_builder()
        .max_redirects(0)
        .http_status_as_error(false)
        .build()
        .into();
    let signed = http
        .post(format!("{}/sign-in", server.base))
        .header("Origin", &server.base)
        .send_form([("token", token.as_str()), ("next", "/secrets")])
        .unwrap();
    let cookie = signed
        .headers()
        .get("set-cookie")
        .unwrap()
        .to_str()
        .unwrap();
    let cookie = cookie.split(';').next().unwrap().to_string();
    let page = |path: &str| {
        let mut got = http
            .get(format!("{}{path}", server.base))
            .header("Cookie", &cookie)
            .call()
            .unwrap();
        assert_eq!(got.status().as_u16(), 200, "{path}");
        got.body_mut().read_to_string().unwrap()
    };
    let secrets = page("/secrets");
    assert!(secrets.contains("DATABASE_URL"), "{secrets}");
    assert!(secrets.contains("Read lately"), "{secrets}");
    assert!(secrets.contains("on west"), "{secrets}");
    assert!(!secrets.contains(SECRET) && !secrets.contains(NEWER));
    let admin = page("/admin");
    assert!(
        admin.contains("Ana/east") && admin.contains("Ana/west"),
        "{admin}"
    );
    assert!(admin.contains(&west_print), "{admin}");
    assert!(admin.contains("Vouched for by Ana/east"), "{admin}");
    assert!(admin.contains("secret.rotate"), "{admin}");
    assert!(!admin.contains(SECRET) && !admin.contains(NEWER));

    // An agent lists the names over MCP, and gets no value.
    let mcp = format!("{}/mcp?machine=east", server.base);
    let bearer = format!("Bearer {token}");
    let post = |session: Option<&str>, body: serde_json::Value| {
        let mut request = ureq::http::Request::builder()
            .method("POST")
            .uri(&mcp)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream")
            .header("Authorization", &bearer);
        if let Some(session) = session {
            request = request.header("Mcp-Session-Id", session);
        }
        http.run(request.body(body.to_string()).unwrap()).unwrap()
    };
    let opened = post(
        None,
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-06-18", "capabilities": {},
            "clientInfo": {"name": "claude-code", "version": "1"}}}),
    );
    let session = opened
        .headers()
        .get("mcp-session-id")
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    post(
        Some(&session),
        serde_json::json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
    );
    let listed = post(
        Some(&session),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call",
            "params": {"name": "list_secrets", "arguments": {"project": "app"}}}),
    )
    .body_mut()
    .read_to_string()
    .unwrap();
    assert!(listed.contains("DATABASE_URL"), "{listed}");
    assert!(!listed.contains(SECRET) && !listed.contains(NEWER) && !listed.contains("ciphertext"));

    // After the rotation east still reads, and that read refreshes its copy.
    assert_ok(&run_print(&s, "east", &east, &[], "DATABASE_URL"));
    assert_eq!(printed(&s, "east", "DATABASE_URL"), NEWER);

    // With the server down, an unguarded layer runs from the copy.
    drop(server);
    let offline = run_print(&s, "east", &east, &[], "DATABASE_URL");
    assert_ok(&offline);
    assert!(
        stderr(&offline).contains("running from this machine's copy"),
        "{}",
        stderr(&offline)
    );
    assert_eq!(printed(&s, "east", "DATABASE_URL"), NEWER);
    let never = run_print(&s, "east", &east, &["--env", "prod"], "DATABASE_URL");
    assert!(!never.status.success());

    // No file of the copy holds a value in plain text.
    let mut stack = vec![s.root.join("home/ag-east")];
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let bytes = std::fs::read(&path).unwrap();
                let text = String::from_utf8_lossy(&bytes);
                assert!(
                    !text.contains(SECRET) && !text.contains(NEWER),
                    "{}",
                    path.display()
                );
            }
        }
    }
}

#[test]
fn an_expiry_with_no_server_says_where_secrets_live() {
    let s = Sandbox::new();
    s.cache("east");
    let east = s.repo("app-east", "[project]\nname = \"app\"\n");
    let refused = s.az_input(
        "east",
        &east,
        &["secrets", "set", "API_TOKEN", "--expires-in", "30"],
        SECRET,
    );
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("secrets and machine keys live on an ag server"),
        "{}",
        stderr(&refused)
    );
}

#[test]
fn secrets_on_the_server_carry_an_expiry_that_lists_and_runs_show() {
    let s = Sandbox::new();
    let (east_store, east) = s.old_machine("east");
    let data_dir = s.root.join("server-data");
    let data = data_dir.to_str().unwrap();
    let host = |args: &[&str]| {
        let mut all = vec!["server", "--data", data];
        all.extend_from_slice(args);
        s.az("host", &s.root, &all)
    };
    ok(&host(&["init"]));
    let added = ok(&host(&["person", "add", "Ana"]));
    let token = added.lines().nth(1).unwrap().to_string();
    std::fs::create_dir_all(data_dir.join("projects/app/docs")).unwrap();
    let server = start(&s, data);

    east_store.secret("projects/app/base", "DATABASE_URL", SECRET);
    ok(&s.az(
        "east",
        &s.root,
        &["remote", "set", &server.base, "--machine", "east"],
    ));
    ok(&s.az_input("east", &s.root, &["remote", "login"], &format!("{token}\n")));
    ok(&s.az("east", &s.root, &["migrate", "--vault", "--yes"]));

    // Relative input becomes a date at write time.
    let set = ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "API_TOKEN", "--expires-in", "30"],
        SECRET,
    ));
    assert!(set.contains("API_TOKEN expires"), "{set}");
    assert!(set.contains("(in 30 days)"), "{set}");
    let list = ok(&s.az("east", &east, &["secrets", "list"]));
    let line = list.lines().find(|l| l.starts_with("API_TOKEN")).unwrap();
    assert!(
        line.contains("expires") && line.contains("(in 30 days)"),
        "{list}"
    );
    let plain = list
        .lines()
        .find(|l| l.starts_with("DATABASE_URL"))
        .unwrap();
    assert!(!plain.contains("expires"), "{list}");
    let shown = ok(&s.az("east", &east, &["secrets", "expiry", "API_TOKEN"]));
    assert!(shown.contains("API_TOKEN in base expires"), "{shown}");
    let none = ok(&s.az("east", &east, &["secrets", "expiry", "DATABASE_URL"]));
    assert!(none.contains("has no expiry"), "{none}");

    // A past date marks it expired, and a run still gets the value, with a
    // note that names it.
    let moved = ok(&s.az(
        "east",
        &east,
        &["secrets", "expiry", "API_TOKEN", "--expires", "2020-01-01"],
    ));
    assert!(moved.contains("EXPIRED 2020-01-01"), "{moved}");
    let ran = run_print(&s, "east", &east, &[], "API_TOKEN");
    assert_ok(&ran);
    assert_eq!(printed(&s, "east", "API_TOKEN"), SECRET);
    assert!(
        stderr(&ran).contains("API_TOKEN (base) expired on 2020-01-01"),
        "{}",
        stderr(&ran)
    );
    assert!(!stderr(&ran).contains("DATABASE_URL"), "{}", stderr(&ran));
    let explained = ok(&s.az("east", &east, &["secrets", "run", "--explain"]));
    assert!(explained.contains("EXPIRED 2020-01-01"), "{explained}");
    let history = ok(&s.az("east", &east, &["secrets", "history", "API_TOKEN"]));
    assert!(history.contains("EXPIRED 2020-01-01"), "{history}");

    // A new value starts with no expiry of its own.
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_TOKEN"], NEWER));
    let renewed = ok(&s.az("east", &east, &["secrets", "expiry", "API_TOKEN"]));
    assert!(renewed.contains("has no expiry"), "{renewed}");

    // An exact time with an offset is kept in UTC, and --never clears it.
    let exact = ok(&s.az(
        "east",
        &east,
        &[
            "secrets",
            "expiry",
            "API_TOKEN",
            "--expires",
            "2099-03-01T09:30:00+03:00",
        ],
    ));
    assert!(exact.contains("2099-03-01 06:30 UTC"), "{exact}");
    let cleared = ok(&s.az(
        "east",
        &east,
        &["secrets", "expiry", "API_TOKEN", "--never"],
    ));
    assert!(cleared.contains("no longer expires"), "{cleared}");
    let ran = run_print(&s, "east", &east, &[], "API_TOKEN");
    assert_ok(&ran);
    assert!(!stderr(&ran).contains("expire"), "{}", stderr(&ran));

    // Global secrets take one too, and bad input changes nothing.
    let global = ok(&s.az_input(
        "east",
        &east,
        &[
            "secrets",
            "set",
            "--global",
            "GH_TOKEN",
            "--expires",
            "2099-01-01",
        ],
        SECRET,
    ));
    assert!(global.contains("expires 2099-01-01"), "{global}");
    for bad in [
        vec![
            "secrets",
            "expiry",
            "GH_TOKEN",
            "--global",
            "--expires-in",
            "0",
        ],
        vec![
            "secrets",
            "expiry",
            "GH_TOKEN",
            "--global",
            "--expires",
            "soon",
        ],
        vec![
            "secrets",
            "expiry",
            "GH_TOKEN",
            "--global",
            "--expires",
            "2099-01-01",
            "--never",
        ],
        vec!["secrets", "expiry", "MISSING", "--expires-in", "5"],
    ] {
        assert!(!s.az("east", &east, &bad).status.success(), "{bad:?}");
    }
    let still = ok(&s.az(
        "east",
        &east,
        &["secrets", "expiry", "GH_TOKEN", "--global"],
    ));
    assert!(still.contains("expires 2099-01-01"), "{still}");
}

#[test]
fn a_machine_may_copy_secrets_to_a_new_name_only_once_the_server_staged_it() {
    for staged in [false, true] {
        let s = Sandbox::new();
        let server = s.server_seeded(|data| {
            std::fs::create_dir_all(data.join("projects/app/docs")).unwrap();
            if staged {
                assert_ok(&s.server_cmd(data, &["project", "stage", "app", "gamma"]));
            }
        });
        s.machine(&server, "east");
        let gamma = s.repo("gamma-east", "[project]\nname = \"gamma\"\n");
        let checked = s.az("east", &gamma, &["secrets", "copy-check", "app"]);
        let said = String::from_utf8_lossy(&checked.stdout).to_string();
        if staged {
            assert!(checked.status.success(), "{}", stderr(&checked));
            assert_eq!(said.trim(), "ready to copy from app to gamma: yes");
        } else {
            assert_eq!(checked.status.code(), Some(1), "{}", stderr(&checked));
            assert!(
                said.starts_with("ready to copy from app to gamma: no: gamma is not staged"),
                "{said}"
            );
        }
    }
}

#[test]
fn the_old_name_takes_only_deletes_once_a_rename_is_staged() {
    let s = Sandbox::new();
    let data = s.server_data();
    std::fs::create_dir_all(data.data.join("projects/app/docs")).unwrap();
    let server = data.start(&s);
    let app = s.machine(&server, "east");
    let gamma = s.repo("gamma-east", "[project]\nname = \"gamma\"\n");
    assert_ok(&s.az_input(
        "east",
        &app,
        &["secrets", "set", "FIXTURE_TOKEN"],
        "fixture-before",
    ));
    drop(server);
    assert_ok(&s.server_cmd(&data.data, &["project", "stage", "app", "gamma"]));
    let server = data.start(&s);
    s.connect(&server, "east");

    let changed = s.az_input(
        "east",
        &app,
        &["secrets", "set", "FIXTURE_TOKEN"],
        "fixture-after",
    );
    assert!(!changed.status.success());
    assert!(
        stderr(&changed).contains(
            "app has a staged rename to gamma, so it takes only a delete until the rename ends: write the value after the rename ends"
        ),
        "{}",
        stderr(&changed)
    );
    assert_ok(&s.az_input(
        "east",
        &gamma,
        &["secrets", "set", "FIXTURE_TOKEN"],
        "fixture-before",
    ));
    assert_ok(&s.az("east", &app, &["secrets", "delete", "FIXTURE_TOKEN"]));
    let listed = ok(&s.az("east", &app, &["secrets", "list", "FIXTURE_TOKEN"]));
    assert_eq!(listed, "FIXTURE_TOKEN  base  Deleted  2 version(s)");
}
