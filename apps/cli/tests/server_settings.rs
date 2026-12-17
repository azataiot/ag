// Settings that live on the ag server: each person's lists of the global
// secrets a project may use, and the hub that datasets go to.

mod common;

use common::*;
use std::io::{Read, Write};
use std::path::Path;

const GH: &str = "gh-value-never-printed";
const OTHER: &str = "other-value-never-printed";
const HUB_TOKEN: &str = "hf_stub_token_value_1234567890";

fn ok(out: &std::process::Output) -> String {
    assert_ok(out);
    stdout(out)
}

// Runs a command with the project's secrets that writes one variable to a
// file, and returns what it wrote.
fn seen(s: &Sandbox, machine: &str, repo: &Path, var: &str) -> String {
    let out_file = s.root.join(format!("out-{machine}-{var}"));
    let _ = std::fs::remove_file(&out_file);
    let script = format!("printf %s \"${var}\" > {}", out_file.display());
    assert_ok(&s.az(
        machine,
        repo,
        &["secrets", "run", "--", "sh", "-c", &script],
    ));
    std::fs::read_to_string(out_file).unwrap()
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

fn api(
    server: &TestServer,
    method: &str,
    path: &str,
    token: &str,
    body: Option<&str>,
) -> (u16, String) {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .http_status_as_error(false)
        .build()
        .into();
    let request = ureq::http::Request::builder()
        .method(method)
        .uri(format!("{}/api/v1{path}", server.base))
        .header("Authorization", format!("Bearer {token}"))
        .header("Content-Type", "application/json")
        .body(body.unwrap_or_default().to_string())
        .unwrap();
    let mut answer = agent.run(request).unwrap();
    let status = answer.status().as_u16();
    (
        status,
        answer.body_mut().read_to_string().unwrap_or_default(),
    )
}

// A person added on the host, with their token.
fn add_person(s: &Sandbox, server: &TestServer, name: &str) -> String {
    let added = ok(&s.server_cmd(&server.data, &["person", "add", name]));
    added.lines().nth(1).unwrap().to_string()
}

#[test]
fn allow_lists_live_on_the_server_for_each_machine_of_a_person() {
    let s = Sandbox::new();
    let server = s.server();
    std::fs::create_dir_all(server.data.join("projects/app/docs")).unwrap();
    let dev = s.machine("dev");

    // A list in the store moves with the vault.
    assert_ok(&s.az_input("dev", &dev, &["secrets", "set", "--global", "GH_TOKEN"], GH));
    assert_ok(&s.az_input(
        "dev",
        &dev,
        &["secrets", "set", "--global", "OTHER_TOKEN"],
        OTHER,
    ));
    ok(&s.az("dev", &dev, &["secrets", "allow", "GH_TOKEN"]));
    s.connect(&server, "dev");
    let plan = ok(&s.az("dev", &s.root, &["migrate", "--vault"]));
    assert!(
        plan.contains("add the store's lists of the global secrets that app may use"),
        "{plan}"
    );
    let moved = ok(&s.az("dev", &s.root, &["migrate", "--vault", "--yes"]));
    assert!(
        moved.contains("added the store's allow lists of app to your own lists on the server"),
        "{moved}"
    );
    let again = ok(&s.az("dev", &s.root, &["migrate", "--vault", "--yes"]));
    assert!(
        again.contains("the store's allow lists were on the server already"),
        "{again}"
    );
    // The store's own list no longer counts on this machine.
    let settings = s.a3t_home("dev").join("user/settings.toml");
    std::fs::write(&settings, "[secrets.allow]\napp = [\"OTHER_TOKEN\"]\n").unwrap();
    assert_eq!(seen(&s, "dev", &dev, "GH_TOKEN"), GH);
    assert_eq!(seen(&s, "dev", &dev, "OTHER_TOKEN"), "");

    let allowed = ok(&s.az("dev", &dev, &["secrets", "allow", "OTHER_TOKEN"]));
    assert!(allowed.contains("on the ag server"), "{allowed}");
    let list = ok(&s.az("dev", &dev, &["secrets", "list"]));
    let line = list.lines().find(|l| l.starts_with("OTHER_TOKEN")).unwrap();
    assert!(line.ends_with("allowed"), "{list}");
    assert_eq!(seen(&s, "dev", &dev, "OTHER_TOKEN"), OTHER);
    let explained = ok(&s.az("dev", &dev, &["secrets", "run", "--explain"]));
    assert!(explained.contains("OTHER_TOKEN"), "{explained}");
    let off = ok(&s.az("dev", &dev, &["secrets", "disallow", "OTHER_TOKEN"]));
    assert!(off.contains("app no longer uses OTHER_TOKEN"), "{off}");
    assert_eq!(seen(&s, "dev", &dev, "OTHER_TOKEN"), "");
    let unset = s.az("dev", &dev, &["secrets", "allow", "MISSING_TOKEN"]);
    assert!(!unset.status.success());
    assert!(stderr(&unset).contains("not set in the global layer"));

    // A second machine of Ana's, whose store holds no list, uses the same.
    let laptop = s.machine("laptop");
    s.connect(&server, "laptop");
    ok(&s.az("laptop", &s.root, &["migrate", "--vault", "--yes"]));
    let (laptop_id, laptop_print) = device(&s, "laptop", "Ana/laptop");
    let (dev_id, dev_print) = device(&s, "dev", "Ana/dev");
    ok(&s.az(
        "dev",
        &s.root,
        &[
            "devices",
            "trust",
            &laptop_id,
            "--fingerprint",
            &laptop_print,
        ],
    ));
    ok(&s.az(
        "laptop",
        &s.root,
        &["devices", "trust", &dev_id, "--fingerprint", &dev_print],
    ));
    ok(&s.az("dev", &dev, &["secrets", "rotate"]));
    assert_eq!(seen(&s, "laptop", &laptop, "GH_TOKEN"), GH);
    assert_eq!(seen(&s, "laptop", &laptop, "OTHER_TOKEN"), "");

    // Each change is in the server's log, with who made it.
    let logged = ok(&s.server_cmd(&server.data, &["log"]));
    assert!(logged.contains("secrets.allow"), "{logged}");

    // Without the server, the run keeps the list it read last.
    drop(server);
    assert_eq!(seen(&s, "laptop", &laptop, "GH_TOKEN"), GH);
}

#[test]
fn a_person_who_may_not_write_in_a_project_cannot_change_their_list_of_it() {
    let s = Sandbox::new();
    let server = s.server();
    let sam_token = add_person(&s, &server, "Sam");
    ok(&s.server_cmd(&server.data, &["access", "grant", "Ana", "app"]));
    let repo = s.machine("sam");
    s.connect_with(&server, "sam", &sam_token);
    ok(&s.az("sam", &s.root, &["migrate", "--vault", "--yes"]));
    assert_ok(&s.az_input(
        "sam",
        &repo,
        &["secrets", "set", "--global", "GH_TOKEN"],
        GH,
    ));
    let refused = s.az("sam", &repo, &["secrets", "allow", "GH_TOKEN"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("Sam may not write in the project app"),
        "{}",
        stderr(&refused)
    );
    let change = r#"{"add":["GH_TOKEN"]}"#;
    let (status, _) = api(
        &server,
        "POST",
        "/p/app/secrets-allow",
        &sam_token,
        Some(change),
    );
    assert_eq!(status, 403);
    let (status, _) = api(&server, "GET", "/p/app/secrets-allow", &sam_token, None);
    assert_eq!(status, 403);

    // Ana's list is her own: Sam, who may read, sees his own empty list.
    ok(&s.server_cmd(&server.data, &["access", "grant", "Sam", "app", "--read"]));
    let (status, _) = api(
        &server,
        "POST",
        "/p/app/secrets-allow",
        &server.token,
        Some(change),
    );
    assert_eq!(status, 200);
    let (status, body) = api(&server, "GET", "/p/app/secrets-allow", &sam_token, None);
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("\"names\":[]"), "{body}");
    let (status, _) = api(
        &server,
        "POST",
        "/p/app/secrets-allow",
        &sam_token,
        Some(change),
    );
    assert_eq!(status, 403);
}

#[test]
fn an_import_adds_the_store_lists_to_their_person_on_the_server() {
    let s = Sandbox::new();
    let server = s.server();
    s.setup("host");
    write(
        &s.a3t_home("host").join("user/settings.toml"),
        "[secrets.allow]\napp = [\"GH_TOKEN\"]\n",
    );
    let (status, _) = api(
        &server,
        "POST",
        "/p/app/secrets-allow",
        &server.token,
        Some(r#"{"add":["OTHER_TOKEN"]}"#),
    );
    assert_eq!(status, 200);

    // With two people, the import asks whose store it is.
    add_person(&s, &server, "Sam");
    let asked = ok(&s.server_cmd(&server.data, &["import"]));
    assert!(asked.contains("--person"), "{asked}");
    let imported = ok(&s.server_cmd(&server.data, &["import", "--person", "Ana"]));
    assert!(
        imported.contains("added the store's lists of allowed global secrets of app to Ana's"),
        "{imported}"
    );
    let (_, body) = api(&server, "GET", "/p/app/secrets-allow", &server.token, None);
    assert!(
        body.contains(r#""names":["GH_TOKEN","OTHER_TOKEN"]"#),
        "{body}"
    );
    let again = ok(&s.server_cmd(&server.data, &["import", "--person", "Ana"]));
    assert!(again.contains("on the server already"), "{again}");
}

// The hub answers the head of a repo from `heads/<kind>s/<repo>`, which the
// stub client writes on every upload, as a real hub would.
fn fake_hub(heads: std::path::PathBuf) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap_or(0);
            let request = String::from_utf8_lossy(&buf[..n]).to_string();
            let head = request
                .strip_prefix("GET /api/")
                .and_then(|r| r.split_once("/revision/main "))
                .and_then(|(repo, _)| std::fs::read_to_string(heads.join(repo)).ok());
            let (status, body) = match head {
                Some(sha) => ("200 OK", format!("{{\"sha\":\"{}\"}}", sha.trim())),
                None => ("404 Not Found", "{}".to_string()),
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

// A hub client that logs its arguments and whether it got the token.
fn stub_hf(s: &Sandbox) -> std::path::PathBuf {
    let path = s.root.join("hf-stub");
    write(
        &path,
        &format!(
            r#"#!/bin/sh
if [ "$HF_TOKEN" = "{token}" ]; then t=match; else t=wrong; fi
{{ printf 'args:'; for a in "$@"; do printf ' [%s]' "$a"; done; printf '\n'; printf 'token:%s\n' "$t"; }} >> {log}
if [ "$1" = upload ]; then
  repo="$2"
  while [ $# -gt 0 ]; do [ "$1" = --repo-type ] && kind="$2"; shift; done
  commit=1111111111111111111111111111111111111111
  mkdir -p "$(dirname "{heads}/${{kind}}s/$repo")" && printf '%s' "$commit" > "{heads}/${{kind}}s/$repo"
  printf 'Uploaded\n  url: %s/datasets/%s/commit/%s\n' "$HF_ENDPOINT" "$repo" "$commit"
fi
exit 0
"#,
            token = HUB_TOKEN,
            log = s.root.join("hf.log").display(),
            heads = s.root.join("heads").display(),
        ),
    );
    std::fs::set_permissions(&path, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    path
}

#[test]
fn an_admin_sets_the_hub_on_the_server_and_every_machine_uses_it() {
    let s = Sandbox::new();
    let server = s.server();
    let sam_token = add_person(&s, &server, "Sam");
    let repo = s.machine("dev");
    s.connect(&server, "dev");
    // The dataset pointer the push records lives in the project on the server.
    std::fs::create_dir_all(server.data.join("projects/app")).unwrap();

    let unset = ok(&s.az("dev", &repo, &["data", "hub"]));
    assert!(unset.contains("no hub for datasets yet"), "{unset}");
    let endpoint = fake_hub(s.root.join("heads"));
    let set = ok(&s.az(
        "dev",
        &repo,
        &[
            "data",
            "hub",
            "--endpoint",
            &endpoint,
            "--namespace",
            "team",
            "--token-name",
            "HUB_TOKEN",
            "--second-copy",
            "true",
        ],
    ));
    assert!(set.contains("namespace    team"), "{set}");
    assert!(set.contains("second copy  true"), "{set}");

    // Sam reads it and may not change it.
    s.connect_with(&server, "sam", &sam_token);
    let read = ok(&s.az("sam", &s.root, &["data", "hub"]));
    assert!(read.contains("namespace    team"), "{read}");
    let refused = s.az("sam", &s.root, &["data", "hub", "--namespace", "mine"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("Sam is not an admin"),
        "{}",
        stderr(&refused)
    );
    let (status, _) = api(
        &server,
        "PUT",
        "/settings/hub",
        &sam_token,
        Some(r#"{"namespace":"mine"}"#),
    );
    assert_eq!(status, 403);
    // The host makes Sam an admin, and then he may.
    ok(&s.server_cmd(&server.data, &["admin", "add", "Sam"]));
    let admins = ok(&s.server_cmd(&server.data, &["admin", "list"]));
    assert_eq!(admins, "Ana\nSam");
    let (status, body) = api(
        &server,
        "PUT",
        "/settings/hub",
        &sam_token,
        Some(r#"{"namespace":"team"}"#),
    );
    assert_eq!(status, 200, "{body}");
    let logged = ok(&s.server_cmd(&server.data, &["log"]));
    assert!(logged.contains("hub.settings"), "{logged}");

    // A push goes to the server's namespace, not to the one in this
    // machine's config.toml, which `ag setup` set to acme.
    ok(&s.az("dev", &s.root, &["migrate", "--vault", "--yes"]));
    assert_ok(&s.az_input(
        "dev",
        &repo,
        &["secrets", "set", "--global", "HUB_TOKEN"],
        HUB_TOKEN,
    ));
    ok(&s.az("dev", &repo, &["secrets", "allow", "HUB_TOKEN"]));
    ok(&s.az("dev", &repo, &["init"]));
    let folder = s.root.join("lines");
    write(&folder.join("a.txt"), "row\n");
    let stub = stub_hf(&s);
    let mut push = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "dev",
        &repo,
        &["data", "push", "lines", folder.to_str().unwrap()],
    );
    push.env("A3T_HF_COMMAND", &stub);
    let pushed = push.output().unwrap();
    assert_ok(&pushed);
    let log = std::fs::read_to_string(s.root.join("hf.log")).unwrap();
    assert!(log.contains("[upload] [team/app-lines]"), "{log}");
    assert!(log.contains("token:match"), "{log}");
}
