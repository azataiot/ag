// Secrets on the ag server, as each machine sees them: `ag key init` and
// `ag key recovery`, the layers a run reads, import, the allow lists and
// the machine key in the keychain.

mod common;

use common::*;
use std::path::Path;
use std::str::FromStr;

const SECRET: &str = "s3cr3t-value-never-printed";

fn open_with(identity_file: &Path, ciphertext: &Path) -> Option<Vec<u8>> {
    let text = std::fs::read_to_string(identity_file).unwrap();
    let identity = age::pq::Identity::from_str(text.trim()).unwrap();
    age::decrypt(&identity, &std::fs::read(ciphertext).unwrap()).ok()
}

fn newest(dir: &Path) -> std::path::PathBuf {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "age"))
        .collect();
    files.sort();
    files.pop().unwrap()
}

// Where a machine keeps the ciphertext that its runs read: the item of a
// secret of the project app in the base layer.
fn cached(s: &Sandbox, machine: &str, name: &str) -> std::path::PathBuf {
    s.root
        .join("home")
        .join(format!("ag-{machine}"))
        .join("vault-cache/vault/projects/app/base")
        .join(name)
}

fn run_print(s: &Sandbox, machine: &str, repo: &Path, args: &[&str], var: &str) -> String {
    let out_file = s.root.join(format!("out-{machine}-{var}"));
    let script = format!("printf %s \"${var}\" > {}", out_file.display());
    let mut full: Vec<&str> = vec!["secrets", "run"];
    full.extend(args);
    full.extend(["--", "sh", "-c", &script]);
    let out = s.az(machine, repo, &full);
    assert_ok(&out);
    std::fs::read_to_string(out_file).unwrap()
}

// The id and fingerprint of a device, from `ag devices` on any machine.
fn device(s: &Sandbox, on: &str, label: &str) -> (String, String) {
    let out = s.az(on, &s.root, &["devices"]);
    assert_ok(&out);
    let list = stdout(&out);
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

// `who` checks the fingerprint of `whom` and trusts that device.
fn trust(s: &Sandbox, who: &str, whom: &str) {
    let (id, print) = device(s, who, &format!("Ana/{whom}"));
    assert_ok(&s.az(
        who,
        &s.root,
        &["devices", "trust", &id, "--fingerprint", &print],
    ));
}

// Two machines of Ana's that trust each other, with every secret sealed to
// both.
fn joined(s: &Sandbox, server: &TestServer) -> (std::path::PathBuf, std::path::PathBuf) {
    let east = s.machine(server, "east");
    let west = s.machine(server, "west");
    trust(s, "east", "west");
    trust(s, "west", "east");
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    (east, west)
}

// The one message of every secrets command on a machine with no ag server.
const NO_SERVER: &str = "secrets and machine keys live on an ag server: set one with `ag remote set <url>`, or run `ag server init` on this machine";

#[test]
fn a_secret_set_on_one_mac_runs_on_the_other_after_trust_and_rotate() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "DATABASE_URL"], SECRET));

    s.connect(&server, "west");
    let joined = s.az("west", &s.root, &["key", "init"]);
    assert_ok(&joined);
    let said = stdout(&joined);
    assert!(
        said.contains("this machine is device 2 (Ana/west)"),
        "{said}"
    );
    assert!(
        said.contains("your other devices do not trust this machine yet"),
        "{said}"
    );
    assert!(
        said.contains("this machine does not trust Ana/east (device 1) yet"),
        "{said}"
    );
    let west = s.repo("app-west", "[project]\nname = \"app\"\n");

    trust(&s, "east", "west");
    trust(&s, "west", "east");
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    assert_eq!(run_print(&s, "west", &west, &[], "DATABASE_URL"), SECRET);
    let item = cached(&s, "west", "DATABASE_URL");
    assert!(open_with(&s.identity_file("west"), &newest(&item)).is_some());
}

#[test]
fn the_recovery_key_alone_opens_every_secret() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["key", "recovery"]));
    assert!(!s.az("east", &s.root, &["key", "recovery"]).status.success());
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    let item = cached(&s, "east", "API_KEY");
    let plain = open_with(&s.root.join("home/recovery-east"), &newest(&item)).unwrap();
    assert!(String::from_utf8_lossy(&plain).ends_with(SECRET));
}

#[test]
fn writes_on_two_macs_keep_both_versions_and_the_newer_wins() {
    let s = Sandbox::new();
    let server = s.app_server();
    let (east, west) = joined(&s, &server);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "from-east"));
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_ok(&s.az_input("west", &west, &["secrets", "set", "TOKEN"], "from-west"));

    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    assert_eq!(history.lines().count(), 2, "{history}");
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "from-west");
}

#[test]
fn use_pins_an_older_version_and_history_lists_all() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "two"));
    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    assert_eq!(history.lines().count(), 2, "{history}");
    let first = history
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert_ok(&s.az("east", &east, &["secrets", "use", "TOKEN", &first]));
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "one");
    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    assert_eq!(history.lines().count(), 2, "{history}");
    let pinned = history.lines().find(|l| l.contains(&first)).unwrap();
    assert!(pinned.starts_with('*'), "{history}");
}

#[test]
fn no_output_or_saved_file_holds_a_value_in_plain_text() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let mut outputs = vec![s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET)];
    outputs.push(s.az("east", &east, &["secrets", "list"]));
    outputs.push(s.az("east", &east, &["secrets", "history", "API_KEY"]));
    outputs.push(s.az("east", &east, &["secrets", "run", "--explain"]));
    outputs.push(s.az("east", &east, &["secrets", "run", "--", "true"]));
    for out in &outputs {
        assert_ok(out);
        assert!(!stdout(out).contains(SECRET) && !stderr(out).contains(SECRET));
    }
    // Neither the server's data nor the machine's copy of what it read
    // holds the value as it was typed.
    let mut dirs = vec![server.data.clone(), s.root.join("home/ag-east")];
    let mut seen = 0;
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                dirs.push(path);
            } else {
                seen += 1;
                let bytes = std::fs::read(&path).unwrap();
                assert!(
                    !bytes.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()),
                    "{}",
                    path.display()
                );
            }
        }
    }
    assert!(seen > 0);
}

#[test]
fn rotate_after_revoking_a_mac_leaves_nothing_it_can_open() {
    let s = Sandbox::new();
    let server = s.app_server();
    let (east, _west) = joined(&s, &server);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    let item = cached(&s, "east", "API_KEY");
    let west_key = s.identity_file("west");
    assert!(open_with(&west_key, &newest(&item)).is_some());

    let (west_id, _) = device(&s, "east", "Ana/west");
    assert_ok(&s.az("east", &s.root, &["devices", "revoke", &west_id]));
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    assert!(open_with(&west_key, &newest(&item)).is_none());
}

#[test]
fn a_delete_on_one_mac_holds_on_the_other() {
    let s = Sandbox::new();
    let server = s.app_server();
    let (east, west) = joined(&s, &server);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], "v1"));
    assert_ok(&s.az("west", &west, &["secrets", "delete", "API_KEY"]));
    let explain = stdout(&s.az("east", &east, &["secrets", "run", "--explain"]));
    assert!(!explain.contains("API_KEY"), "{explain}");
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), "");
}

#[test]
fn rotate_keeps_the_order_and_the_pin() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "v1"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "v2"));
    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    let version = |line: &str| {
        line.trim_start_matches('*')
            .split_whitespace()
            .next()
            .unwrap()
            .to_string()
    };
    let lines: Vec<&str> = history.lines().collect();
    let (first, second) = (version(lines[0]), version(lines[1]));
    assert_ok(&s.az("east", &east, &["secrets", "use", "TOKEN", &first]));
    // A new device of Ana's leaves every version to seal again.
    assert_ok(&s.az("east", &s.root, &["key", "recovery"]));
    let rotated = s.az("east", &s.root, &["secrets", "rotate"]);
    assert_ok(&rotated);
    assert!(
        stdout(&rotated).contains("re-encrypted 2 version(s)"),
        "{}",
        stdout(&rotated)
    );
    assert_eq!(
        stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]))
            .lines()
            .count(),
        2
    );
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "v1");
    assert_ok(&s.az("east", &east, &["secrets", "use", "TOKEN", &second]));
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "v2");
}

#[test]
fn recovery_never_replaces_an_existing_key() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.machine(&server, "east");
    assert_ok(&s.az("east", &s.root, &["key", "recovery"]));
    let before = std::fs::read_to_string(s.root.join("home/recovery-east")).unwrap();
    let out = s.az("east", &s.root, &["key", "recovery"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("ag devices recovery"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        std::fs::read_to_string(s.root.join("home/recovery-east")).unwrap(),
        before
    );
    let devices = stdout(&s.az("east", &s.root, &["devices"]));
    assert_eq!(devices.matches("Ana/recovery").count(), 1, "{devices}");
}

#[test]
fn a_recovery_key_that_cannot_be_stored_registers_nothing() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let recovery = |file: &Path| {
        let mut cmd = s.command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &east,
            &["key", "recovery"],
        );
        cmd.env("AG_RECOVERY_FILE", file);
        cmd.output().unwrap()
    };

    let out = recovery(&s.root.join("missing-dir/recovery-key"));
    assert!(!out.status.success(), "{}", stdout(&out));
    let devices = stdout(&s.az("east", &s.root, &["devices"]));
    assert!(!devices.contains("Ana/recovery"), "{devices}");

    // A retry with a place to store it registers it.
    let file = s.root.join("recovery-key");
    assert_ok(&recovery(&file));
    assert!(file.exists());
    let devices = stdout(&s.az("east", &s.root, &["devices"]));
    assert!(devices.contains("Ana/recovery"), "{devices}");
}

#[test]
fn key_init_on_a_machine_with_no_store_registers_it_and_its_secrets_run() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.connect(&server, "east");
    let out = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&out);
    let said = stdout(&out);
    assert!(said.contains("key created in the keychain"), "{said}");
    assert!(said.contains("signing key fingerprint: SHA256:"), "{said}");
    assert!(
        said.contains(&format!(
            "this machine is device 1 (Ana/east) on {}",
            server.base
        )),
        "{said}"
    );
    assert!(!said.contains("trust"), "{said}");
    assert!(!s.cache_home("east").join("vault").exists());
    assert!(!s.cache_home("east").join(".git").exists());

    let east = s.repo("app-east", "[project]\nname = \"app\"\n");
    let set = s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET);
    assert_ok(&set);
    assert!(
        stdout(&set).contains("on the ag server"),
        "{}",
        stdout(&set)
    );
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);

    // Again, it keeps its keys and its device.
    let again = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&again);
    let said = stdout(&again);
    assert!(said.contains("east already has its keys"), "{said}");
    assert!(
        said.contains("this machine is device 1 (Ana/east)"),
        "{said}"
    );
    let devices = stdout(&s.az("east", &s.root, &["devices"]));
    assert_eq!(devices.lines().count(), 1, "{devices}");
    assert!(devices.contains("(this machine)"), "{devices}");
}

#[test]
fn key_recovery_registers_the_recovery_key_as_a_device() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.machine(&server, "east");
    let out = s.az("east", &s.root, &["key", "recovery"]);
    assert_ok(&out);
    let said = stdout(&out);
    assert!(said.contains("proven by a test decrypt"), "{said}");
    assert!(
        said.contains("the recovery key is device 2 of Ana"),
        "{said}"
    );
    assert!(said.contains("ag secrets rotate"), "{said}");
    let devices = stdout(&s.az("east", &s.root, &["devices"]));
    let line = devices
        .lines()
        .find(|l| l.contains("Ana/recovery"))
        .unwrap_or_else(|| panic!("no recovery key in: {devices}"));
    assert!(
        line.contains("recovery key") && line.contains("trusted"),
        "{devices}"
    );
    let key = std::fs::read_to_string(s.root.join("home/recovery-east")).unwrap();
    assert!(!said.contains(key.trim()) && !devices.contains(key.trim()));
}

#[test]
fn secrets_and_keys_without_a_server_say_where_they_live() {
    let s = Sandbox::new();
    s.cache("east");
    let east = s.repo("app-east", "[project]\nname = \"app\"\n");
    let commands: [&[&str]; 8] = [
        &["secrets", "list"],
        &["secrets", "run", "--", "true"],
        &["secrets", "history", "API_KEY"],
        &["secrets", "allow", "API_KEY"],
        &["key", "init"],
        &["key", "recovery"],
        &["devices"],
        &["devices", "recovery"],
    ];
    for args in commands {
        let out = s.az("east", &east, args);
        assert!(!out.status.success(), "{args:?}: {}", stdout(&out));
        assert!(
            stderr(&out).contains(NO_SERVER),
            "{args:?}: {}",
            stderr(&out)
        );
    }
    let set = s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET);
    assert!(!set.status.success());
    assert!(stderr(&set).contains(NO_SERVER), "{}", stderr(&set));
    assert!(!stderr(&set).contains(SECRET));
    // Nothing was made on the way to the message.
    assert!(!s.identity_file("east").exists());
    assert!(!s.root.join("home/recovery-east").exists());
    assert!(!s.config_dir("east").join("signing").exists());
}

#[test]
fn import_stores_what_python_dotenv_reads() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let file = s.root.join("myapp.env");
    std::fs::write(&file, DOTENV).unwrap();
    let path = file.to_str().unwrap();

    let out = s.az("east", &east, &["secrets", "import", path]);
    assert_ok(&out);
    assert_no_value(&out);
    assert!(
        stdout(&out).contains("read 19, skipped 1, set 19, unchanged 0, on the ag server"),
        "{}",
        stdout(&out)
    );
    for (name, value) in DOTENV_VALUES {
        assert_eq!(run_print(&s, "east", &east, &[], name), value, "{name}");
    }

    let again = s.az("east", &east, &["secrets", "import", path]);
    assert_ok(&again);
    assert!(
        stdout(&again).contains("set 0, unchanged 19"),
        "{}",
        stdout(&again)
    );
    let history = stdout(&s.az("east", &east, &["secrets", "history", "ALPHA_PLAIN"]));
    assert_eq!(history.lines().count(), 1, "{history}");

    let staging = s.az(
        "east",
        &east,
        &["secrets", "import", path, "--env", "staging"],
    );
    assert_ok(&staging);
    assert_ok(&s.az("east", &east, &["secrets", "import", path, "--global"]));
    let listed = stdout(&s.az("east", &east, &["secrets", "list", "ALPHA_LAST"]));
    for layer in ["base", "staging", "global"] {
        assert!(
            listed
                .lines()
                .any(|l| l.starts_with(&format!("ALPHA_LAST  {layer} "))),
            "{listed}"
        );
    }
}

#[test]
fn import_check_compares_and_writes_nothing() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let file = s.root.join("myapp.env");
    std::fs::write(&file, DOTENV).unwrap();
    let path = file.to_str().unwrap();

    let fresh = s.az("east", &east, &["secrets", "import", path, "--check"]);
    assert_eq!(fresh.status.code(), Some(1), "{}", stderr(&fresh));
    assert_no_value(&fresh);
    assert!(stdout(&fresh).contains("differ 19"), "{}", stdout(&fresh));
    let listed = stdout(&s.az("east", &east, &["secrets", "list"]));
    assert!(!listed.contains("ALPHA"), "{listed}");

    assert_ok(&s.az("east", &east, &["secrets", "import", path]));
    let same = s.az("east", &east, &["secrets", "import", path, "--check"]);
    assert_ok(&same);
    assert!(
        stdout(&same).contains("unchanged 19, differ 0"),
        "{}",
        stdout(&same)
    );

    std::fs::write(&file, DOTENV.replace("plain value", "other value")).unwrap();
    let changed = s.az("east", &east, &["secrets", "import", path, "--check"]);
    assert_eq!(changed.status.code(), Some(1));
    assert_no_value(&changed);
    assert!(!stdout(&changed).contains("other value"));
    assert!(
        stdout(&changed).contains("ALPHA_PLAIN differs"),
        "{}",
        stdout(&changed)
    );
    let history = stdout(&s.az("east", &east, &["secrets", "history", "ALPHA_PLAIN"]));
    assert_eq!(history.lines().count(), 1, "{history}");
    assert_eq!(
        run_print(&s, "east", &east, &[], "ALPHA_PLAIN"),
        "plain value"
    );
}

#[test]
fn import_refuses_a_file_that_would_change_a_value_in_silence() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let cases = [
        ("ALPHA_ONE=one\nALPHA_REF='a-${HOME}-b'\n", "line 2"),
        ("ALPHA_REF=\"${HOME:-x}\"\n", "line 1"),
        ("ALPHA_ONE=one\n\nALPHA_ONE=two\n", "line 3"),
        ("ALPHA_ONE=one\nALPHA_OPEN=\"never closed\n", "line 2"),
        ("ALPHA_ONE=\"one\" trailing\n", "line 1"),
        ("ALPHA_ONE=one\nalpha_lower=one\n", "line 2"),
        ("ALPHA_ONE=one\nsecond-line-of-a-value\n", "line 2"),
        ("# only a comment\nALPHA_BARE\n", "no value"),
    ];
    for (text, expected) in cases {
        let file = s.root.join("refused.env");
        std::fs::write(&file, text).unwrap();
        let out = s.az(
            "east",
            &east,
            &["secrets", "import", file.to_str().unwrap()],
        );
        assert_eq!(out.status.code(), Some(1), "{text}: {}", stdout(&out));
        let said = format!("{}{}", stdout(&out), stderr(&out));
        assert!(said.contains(expected), "{text}: {said}");
        for secret in [
            "never closed",
            "trailing",
            "a-${HOME}-b",
            "second-line",
            "alpha_lower",
        ] {
            assert!(!said.contains(secret), "{text}: {said}");
        }
        let listed = stdout(&s.az("east", &east, &["secrets", "list"]));
        assert!(!listed.contains("ALPHA"), "{text}: {listed}");
    }
}

#[test]
fn a_file_secret_arrives_as_a_path_and_its_folder_is_gone_after_the_command() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let source = s.root.join("vision.json");
    std::fs::write(&source, "{\"k\":\"v\"}").unwrap();
    assert_ok(&s.az(
        "east",
        &east,
        &[
            "secrets",
            "set",
            "GOOGLE_APPLICATION_CREDENTIALS",
            "--file",
            source.to_str().unwrap(),
        ],
    ));
    let path = run_print(&s, "east", &east, &[], "GOOGLE_APPLICATION_CREDENTIALS");
    assert!(path.ends_with("vision.json"), "{path}");
    assert!(
        !Path::new(&path).exists(),
        "the temp file outlived the command"
    );

    let failing = s.az(
        "east",
        &east,
        &["secrets", "run", "--", "sh", "-c", "exit 3"],
    );
    assert_eq!(failing.status.code(), Some(3));
    let leftovers: Vec<_> = std::fs::read_dir(s.tmp())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
}

#[test]
fn guard_refuses_the_key_and_run_folders_and_allows_secrets_run() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.machine(&server, "east");
    let repo = s.repo(
        "guarded",
        "[project]\nname = \"guarded\"\nstore = \"a3t\"\n",
    );
    let key = s.config_dir("east").join("identity");
    let refuse = [
        format!(
            "{{\"tool_name\":\"Read\",\"tool_input\":{{\"file_path\":\"{}\"}}}}",
            key.display()
        ),
        format!(
            "{{\"tool_name\":\"Bash\",\"tool_input\":{{\"command\":\"cat {}\"}}}}",
            key.display()
        ),
        "{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"cat /tmp/a3t-run-123/X/x.json\"}}"
            .to_string(),
    ];
    for input in refuse {
        let out = s.az_input("east", &repo, &["guard"], &input);
        assert_eq!(out.status.code(), Some(2), "{input}");
    }
    let allow =
        "{\"tool_name\":\"Bash\",\"tool_input\":{\"command\":\"az secrets run -- just test\"}}";
    assert_eq!(
        s.az_input("east", &repo, &["guard"], allow).status.code(),
        Some(0)
    );
}

#[test]
fn environments_fall_through_to_base_and_listed_globals_only() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    std::fs::write(
        east.join("ag.toml"),
        "[project]\nname = \"app\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n",
    )
    .unwrap();
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "DATABASE_URL"],
        "base-db",
    ));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "DATABASE_URL", "--env", "staging"],
        "staging-db",
    ));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "SMTP_HOST"], "mail"));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "SHARED_TOKEN", "--global"],
        "shared",
    ));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "OTHER_GLOBAL", "--global"],
        "other",
    ));

    assert_eq!(
        run_print(&s, "east", &east, &["--env", "staging"], "DATABASE_URL"),
        "staging-db"
    );
    assert_eq!(
        run_print(&s, "east", &east, &["--env", "staging"], "SMTP_HOST"),
        "mail"
    );
    assert_eq!(
        run_print(&s, "east", &east, &["--env", "staging"], "SHARED_TOKEN"),
        "shared"
    );
    assert_eq!(run_print(&s, "east", &east, &[], "OTHER_GLOBAL"), "");

    let explain = stdout(&s.az(
        "east",
        &east,
        &["secrets", "run", "--env", "staging", "--explain"],
    ));
    assert!(explain.contains("DATABASE_URL  staging"), "{explain}");
    assert!(explain.contains("SMTP_HOST  base"), "{explain}");
    assert!(explain.contains("SHARED_TOKEN  global"), "{explain}");
    assert!(!explain.contains("staging-db"));

    let typo = s.az(
        "east",
        &east,
        &["secrets", "run", "--env", "stagin", "--", "true"],
    );
    assert!(!typo.status.success());
    assert!(stderr(&typo).contains("stagin"));
    assert_eq!(
        stdout(&s.az("east", &east, &["secrets", "list", "SMTP_*"]))
            .lines()
            .count(),
        1
    );
}

#[test]
fn a_nested_run_drops_a_name_deleted_in_its_environment() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "base-token"));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "OTHER", "--env", "staging"],
        "x",
    ));
    assert_ok(&s.az(
        "east",
        &east,
        &["secrets", "delete", "TOKEN", "--env", "staging"],
    ));
    let out_file = s.root.join("nested-out");
    let inner = format!("printf %s \"$TOKEN\" > {}", out_file.display());
    let az = env!("CARGO_BIN_EXE_ag");
    assert_ok(&s.az(
        "east",
        &east,
        &[
            "secrets", "run", "--", az, "secrets", "run", "--env", "staging", "--", "sh", "-c",
            &inner,
        ],
    ));
    assert_eq!(std::fs::read_to_string(out_file).unwrap(), "");
}

#[test]
fn use_refuses_an_ambiguous_version_prefix() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "two"));
    let out = s.az("east", &east, &["secrets", "use", "TOKEN", "2"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("matches 2 versions"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn a_value_with_a_nul_byte_is_refused() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let out = s.az_input("east", &east, &["secrets", "set", "TOKEN"], "a\0b");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("NUL"));
    assert_ok(&s.az("east", &east, &["secrets", "run", "--", "true"]));
}

#[test]
fn use_refuses_a_version_that_a_newer_delete_hides() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    let first = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]))
        .lines()
        .next()
        .unwrap()
        .trim_start_matches('*')
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert_ok(&s.az("east", &east, &["secrets", "delete", "TOKEN"]));
    let out = s.az("east", &east, &["secrets", "use", "TOKEN", &first]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("deleted"), "{}", stderr(&out));
}

#[test]
fn a_value_that_is_not_utf8_is_refused() {
    use std::io::Write;
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let mut child = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &east,
            &["secrets", "set", "TOKEN"],
        )
        .stdin(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(&[b'a', 0xff, b'b'])
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("UTF-8"));
}

fn run_from_shell(
    s: &Sandbox,
    repo: &Path,
    flags: &[&str],
    var: &str,
    caller: Option<&str>,
) -> String {
    let out_file = s.root.join(format!("shell-out-{var}"));
    let _ = std::fs::remove_file(&out_file);
    let script = format!("printf %s \"${var}\" > {}", out_file.display());
    let mut args: Vec<&str> = vec!["secrets", "run"];
    args.extend(flags);
    args.extend(["--", "sh", "-c", &script]);
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", repo, &args);
    match caller {
        Some(value) => cmd.env(var, value),
        None => cmd.env_remove(var),
    };
    assert_ok(&cmd.output().unwrap());
    std::fs::read_to_string(out_file).unwrap()
}

#[test]
fn keep_existing_lets_a_name_the_caller_set_win_over_every_layer() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    std::fs::write(
        east.join("ag.toml"),
        "[project]\nname = \"app\"\n\n[secrets]\nglobal = [\"ALPHA_SHARED\"]\n",
    )
    .unwrap();
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "ALPHA_TOKEN"],
        "store-token",
    ));
    let source = s.root.join("alpha.json");
    std::fs::write(&source, "{}").unwrap();
    assert_ok(&s.az(
        "east",
        &east,
        &[
            "secrets",
            "set",
            "ALPHA_CERT",
            "--file",
            source.to_str().unwrap(),
        ],
    ));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "ALPHA_SHARED", "--global"],
        "store-shared",
    ));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "ALPHA_GONE"],
        "store-gone",
    ));
    assert_ok(&s.az(
        "east",
        &east,
        &["secrets", "delete", "ALPHA_GONE", "--env", "staging"],
    ));

    let keep = ["--keep-existing"];
    assert_eq!(
        run_from_shell(&s, &east, &[], "ALPHA_TOKEN", Some("shell-token")),
        "store-token"
    );
    assert_eq!(
        run_from_shell(&s, &east, &keep, "ALPHA_TOKEN", Some("shell-token")),
        "shell-token"
    );
    assert_eq!(
        run_from_shell(&s, &east, &keep, "ALPHA_TOKEN", None),
        "store-token"
    );
    assert_eq!(
        run_from_shell(&s, &east, &keep, "ALPHA_CERT", Some("shell-cert")),
        "shell-cert"
    );
    assert!(run_from_shell(&s, &east, &keep, "ALPHA_CERT", None).ends_with("alpha.json"));
    assert_eq!(
        run_from_shell(&s, &east, &[], "ALPHA_SHARED", Some("shell-shared")),
        "store-shared"
    );
    assert_eq!(
        run_from_shell(&s, &east, &keep, "ALPHA_SHARED", Some("shell-shared")),
        "shell-shared"
    );
    assert_eq!(
        run_from_shell(
            &s,
            &east,
            &["--env", "staging"],
            "ALPHA_GONE",
            Some("shell-gone")
        ),
        ""
    );
    assert_eq!(
        run_from_shell(
            &s,
            &east,
            &["--env", "staging", "--keep-existing"],
            "ALPHA_GONE",
            Some("shell-gone")
        ),
        "shell-gone"
    );

    let explain = |flags: &[&str]| {
        let mut args = vec!["secrets", "run", "--env", "staging", "--explain"];
        args.extend(flags);
        let out = s
            .command(env!("CARGO_BIN_EXE_ag"), "east", &east, &args)
            .env("ALPHA_TOKEN", "shell-token")
            .env("ALPHA_GONE", "shell-gone")
            .env_remove("ALPHA_CERT")
            .env_remove("ALPHA_SHARED")
            .output()
            .unwrap();
        assert_ok(&out);
        let text = stdout(&out);
        assert!(
            !text.contains("shell-") && !text.contains("store-"),
            "{text}"
        );
        text
    };
    let plain = explain(&[]);
    assert!(plain.contains("ALPHA_TOKEN  base  Value"), "{plain}");
    assert!(!plain.contains("ALPHA_GONE"), "{plain}");
    let kept = explain(&keep);
    assert!(kept.contains("ALPHA_TOKEN  shell  Value"), "{kept}");
    assert!(kept.contains("ALPHA_GONE  shell  Deleted"), "{kept}");
    assert!(kept.contains("ALPHA_CERT  base  File"), "{kept}");
    assert!(kept.contains("ALPHA_SHARED  global  Value"), "{kept}");
}

// Each rule of the python-dotenv parser, in one file.
const DOTENV: &str = concat!(
    "# a comment line\n",
    "export ALPHA_EXPORTED=exported\n",
    "  ALPHA_INDENTED=indented\n",
    "ALPHA_PLAIN=plain value\n",
    "ALPHA_SPACED = spaced  \n",
    "ALPHA_EMPTY=\n",
    "\n",
    "ALPHA_HASH=a#b\n",
    "ALPHA_COMMENT=a # c\n",
    "ALPHA_SINGLE='single $HOME \\n \\' \\\\ end'\n",
    "ALPHA_DOUBLE=\"tab\\there \\\"q\\\" \\\\ \\x \\$\"\n",
    "ALPHA_MULTI=\"line one\nline two\"\n",
    "ALPHA_BARE\n",
    "ALPHA_DOLLAR=$NOT_EXPANDED\n",
    "ALPHA_QUOTED_COMMENT=\"q\" # trailing\n",
    "'ALPHA_QKEY'=qkey\n",
    "ALPHA_UNCLOSED=${NOT_A_VAR\n",
    "ALPHA_WIN=\"one\r\ntwo\"\r\n",
    "ALPHA_OLD_MAC=mac\r",
    "ALPHA_LAST=last\n",
    "ALPHA_PATH=\"C:\\\\\" # \"\n",
    "ALPHA_TAIL=\"end\\\\\"",
);

// The values that python-dotenv 1.2.2 `dotenv_values` gives for DOTENV.
const DOTENV_VALUES: [(&str, &str); 19] = [
    ("ALPHA_EXPORTED", "exported"),
    ("ALPHA_INDENTED", "indented"),
    ("ALPHA_PLAIN", "plain value"),
    ("ALPHA_SPACED", "spaced"),
    ("ALPHA_EMPTY", ""),
    ("ALPHA_HASH", "a#b"),
    ("ALPHA_COMMENT", "a"),
    ("ALPHA_SINGLE", "single $HOME \\n ' \\ end"),
    ("ALPHA_DOUBLE", "tab\there \"q\" \\ \\x \\$"),
    ("ALPHA_MULTI", "line one\nline two"),
    ("ALPHA_DOLLAR", "$NOT_EXPANDED"),
    ("ALPHA_QUOTED_COMMENT", "q"),
    ("ALPHA_QKEY", "qkey"),
    ("ALPHA_UNCLOSED", "${NOT_A_VAR"),
    ("ALPHA_WIN", "one\ntwo"),
    ("ALPHA_OLD_MAC", "mac"),
    ("ALPHA_LAST", "last"),
    ("ALPHA_PATH", "C:\\\" # "),
    ("ALPHA_TAIL", "end\\"),
];

fn assert_no_value(out: &std::process::Output) {
    let text = format!("{}{}", stdout(out), stderr(out));
    for (_, value) in DOTENV_VALUES {
        if value.len() > 3 {
            assert!(!text.contains(value), "{text}");
        }
    }
}

// A command under `ag secrets run`, with the pid that the command wrote.
struct Wrapped {
    az: std::process::Child,
    command_pid: String,
}

impl Wrapped {
    fn signal(&self, name: &str) {
        let out = std::process::Command::new("kill")
            .args([&format!("-{name}"), &self.az.id().to_string()])
            .output()
            .unwrap();
        assert_ok(&out);
    }

    fn command_alive(&self) -> bool {
        std::process::Command::new("kill")
            .args(["-0", &self.command_pid])
            .output()
            .unwrap()
            .status
            .success()
    }

    fn wait(&mut self) -> std::process::ExitStatus {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            if let Some(status) = self.az.try_wait().unwrap() {
                return status;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "az did not end after the signal"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

impl Drop for Wrapped {
    fn drop(&mut self) {
        let _ = std::process::Command::new("kill")
            .args(["-KILL", &self.command_pid])
            .output();
        let _ = self.az.kill();
        let _ = self.az.wait();
    }
}

// Each script is a part that runs before the pid is written, then the rest.
const WAITS: (&str, &str) = ("", "exec sleep 30");
const EXITS_7_ON_A_SIGNAL: (&str, &str) =
    ("trap 'exit 7' TERM INT HUP", "while :; do sleep 0.05; done");

// Starts the script under `ag secrets run` and returns when the script has
// written the value of ALPHA_FILE and then its pid.
fn wrapped(s: &Sandbox, repo: &Path, (first, rest): (&str, &str)) -> (Wrapped, String) {
    let pid_file = s.root.join("command.pid");
    let path_file = s.root.join("command.path");
    let _ = std::fs::remove_file(&pid_file);
    let script = format!(
        "{first}\nprintf %s \"$ALPHA_FILE\" > {}; echo $$ > {}; {rest}",
        path_file.display(),
        pid_file.display()
    );
    use std::os::unix::process::CommandExt;
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "east",
        repo,
        &["secrets", "run", "--", "sh", "-c", &script],
    );
    // Non-interactive shells inherit SIG_IGN for SIGINT/SIGHUP, which stops
    // POSIX sh from trapping or terminating on those signals.
    unsafe {
        cmd.pre_exec(|| {
            use nix::sys::signal::{SigHandler, Signal, signal};
            for sig in [Signal::SIGINT, Signal::SIGHUP, Signal::SIGTERM] {
                let _ = signal(sig, SigHandler::SigDfl);
            }
            Ok(())
        });
    }
    let az = cmd.spawn().unwrap();
    let mut run = Wrapped {
        az,
        command_pid: String::new(),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        let text = std::fs::read_to_string(&pid_file).unwrap_or_default();
        if let Some(pid) = text.strip_suffix('\n') {
            run.command_pid = pid.to_string();
            break;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the command did not start"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    (run, std::fs::read_to_string(path_file).unwrap())
}

fn set_file_secret(s: &Sandbox, repo: &Path) {
    let source = s.root.join("alpha.json");
    std::fs::write(&source, "{\"k\":\"v\"}").unwrap();
    assert_ok(&s.az(
        "east",
        repo,
        &[
            "secrets",
            "set",
            "ALPHA_FILE",
            "--file",
            source.to_str().unwrap(),
        ],
    ));
}

fn run_folders(s: &Sandbox) -> Vec<std::ffi::OsString> {
    std::fs::read_dir(s.tmp())
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect()
}

const SIGNALS: [(&str, i32); 3] = [("TERM", 15), ("INT", 2), ("HUP", 1)];

#[test]
fn a_signal_to_run_ends_the_command() {
    use std::os::unix::process::ExitStatusExt;
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    for (name, number) in SIGNALS {
        let (mut run, _) = wrapped(&s, &east, WAITS);
        run.signal(name);
        let status = run.wait();
        assert!(!run.command_alive(), "{name}: the command outlived az");
        assert!(
            status.signal() == Some(number) || status.code() == Some(128 + number),
            "{name}: {status:?}"
        );
    }
}

#[test]
fn a_signal_to_run_with_a_file_secret_ends_the_command_and_removes_the_file() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    set_file_secret(&s, &east);
    for (name, number) in SIGNALS {
        let (mut run, path) = wrapped(&s, &east, WAITS);
        assert!(Path::new(&path).is_file(), "{name}: no file at {path}");
        run.signal(name);
        let status = run.wait();
        assert!(
            !Path::new(&path).exists(),
            "{name}: the temp file outlived az"
        );
        assert!(!run.command_alive(), "{name}: the command outlived az");
        assert_eq!(run_folders(&s), Vec::<std::ffi::OsString>::new(), "{name}");
        assert_eq!(status.code(), Some(128 + number), "{name}");
    }
}

#[test]
fn run_exits_with_the_code_of_a_command_that_handles_the_signal() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    for with_file in [false, true] {
        if with_file {
            set_file_secret(&s, &east);
        }
        for (name, _) in SIGNALS {
            let (mut run, path) = wrapped(&s, &east, EXITS_7_ON_A_SIGNAL);
            assert_eq!(Path::new(&path).is_file(), with_file, "{name}");
            run.signal(name);
            let status = run.wait();
            assert_eq!(status.code(), Some(7), "{name}, file secret: {with_file}");
            assert!(!run.command_alive(), "{name}: the command outlived az");
            assert_eq!(run_folders(&s), Vec::<std::ffi::OsString>::new(), "{name}");
        }
    }
}

#[test]
fn run_exits_with_the_code_of_a_command_that_ends_by_itself() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let run = |script: &str| {
        s.az("east", &east, &["secrets", "run", "--", "sh", "-c", script])
            .status
            .code()
    };
    assert_eq!(run("exit 3"), Some(3));
    assert_eq!(run("exit 0"), Some(0));
    set_file_secret(&s, &east);
    assert_eq!(run("exit 4"), Some(4));
    assert_eq!(run("exit 0"), Some(0));
    assert_eq!(run("kill -TERM $$"), Some(143));
    assert_eq!(run_folders(&s), Vec::<std::ffi::OsString>::new());
}

#[test]
fn secrets_set_strips_crlf_and_rejects_empty_crlf_input() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");

    let empty = s.az_input("east", &east, &["secrets", "set", "EMPTY_KEY"], "\r\n");
    assert!(!empty.status.success(), "{}", stdout(&empty));
    assert!(
        stderr(&empty).contains("no value on stdin"),
        "{}",
        stderr(&empty)
    );

    assert_ok(&s.az_input("east", &east, &["secrets", "set", "CRLF_KEY"], "hello\r\n"));
    let out = s.az(
        "east",
        &east,
        &[
            "secrets",
            "run",
            "--",
            "python3",
            "-c",
            "import os; print(repr(os.environ['CRLF_KEY']))",
        ],
    );
    assert_ok(&out);
    assert_eq!(stdout(&out).trim(), "'hello'");
}

fn new_age_key() -> String {
    use age::secrecy::ExposeSecret;
    age::pq::Identity::generate()
        .to_string()
        .expose_secret()
        .to_string()
}

fn write_key_file(s: &Sandbox, machine: &str, key: &str) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = s.config_dir(machine);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("identity");
    std::fs::write(&file, format!("{key}\n")).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    file
}

// A key that is still a file beside a keychain makes `ag doctor` fail.
fn doctor_fails(s: &Sandbox, machine: &str, cwd: &Path) -> String {
    let out = s.az(machine, cwd, &["doctor"]);
    let doctor = stdout(&out);
    assert_eq!(out.status.code(), Some(1), "{doctor}");
    assert!(doctor.contains("error: machine key: "), "{doctor}");
    doctor
}

#[test]
fn the_first_command_that_needs_the_key_moves_a_key_file() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));

    // The layout of an older a3t: the key is a file and the keychain is empty.
    let slot = s.identity_file("east");
    let key = std::fs::read_to_string(&slot).unwrap();
    std::fs::remove_file(&slot).unwrap();
    let file = write_key_file(&s, "east", key.trim());

    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    assert!(!file.exists());
    assert_eq!(std::fs::read_to_string(&slot).unwrap().trim(), key.trim());
}

// A keychain read that never answers, as when macOS waits on a dialog that
// nobody sees over SSH, must not stop `ag doctor`. A FIFO with no writer
// blocks its reader the same way.
#[test]
fn doctor_finishes_when_the_keychain_never_answers() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let slot = s.identity_file("east");
    std::fs::remove_file(&slot).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&slot)
        .status()
        .unwrap();
    assert!(made.success());

    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &east, &["doctor"]);
    cmd.env("AG_KEYCHAIN_WAIT_MS", "300")
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    let mut child = cmd.spawn().unwrap();
    let started = std::time::Instant::now();
    while child.try_wait().unwrap().is_none() {
        if started.elapsed() > std::time::Duration::from_secs(60) {
            child.kill().unwrap();
            panic!("ag doctor still waits on the keychain after a minute");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    let out = child.wait_with_output().unwrap();
    assert_ok(&out);
    let doctor = stdout(&out);
    assert!(doctor.starts_with("server: "), "{doctor}");
    assert!(
        doctor.contains("machine key: cannot read the keychain stand-in"),
        "{doctor}"
    );
    assert!(doctor.contains("gave no answer in 1s"), "{doctor}");
    assert!(doctor.contains("Always Allow"), "{doctor}");
    // The person at the terminal hears of the wait while it lasts.
    let said = stderr(&out);
    assert!(
        said.contains("ag: waiting on the keychain stand-in"),
        "{said}"
    );
    assert!(said.contains("ag gives up after 1s"), "{said}");
}

#[test]
fn key_init_changes_nothing_when_the_keychain_and_the_file_differ() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let stored = std::fs::read_to_string(s.identity_file("east")).unwrap();
    let other = new_age_key();
    let file = write_key_file(&s, "east", &other);

    let out = s.az("east", &s.root, &["key", "init"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert!(said.contains("hold different keys"), "{said}");
    keeps_both(&said);
    assert!(said.contains("`ag doctor`"), "{said}");
    assert!(
        !said.contains(&other) && !said.contains(stored.trim()),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), other);
    assert_eq!(
        std::fs::read_to_string(s.identity_file("east")).unwrap(),
        stored
    );

    let doctor = doctor_fails(&s, "east", &east);
    assert!(doctor.contains("a different key is a file at"), "{doctor}");
    keeps_both(key_line(&doctor));
    assert!(
        !doctor.contains(&other) && !doctor.contains(stored.trim()),
        "{doctor}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), other);
}

// No text says which key is old or tells a person to delete one: either can
// be the only key that opens a secret somewhere.
fn keeps_both(said: &str) {
    assert!(said.contains("Keep both"), "{said}");
    for word in ["delete the", "delete it", "remove", "likely", "old key"] {
        assert!(!said.contains(word), "{word}: {said}");
    }
}

fn key_line(doctor: &str) -> &str {
    doctor
        .lines()
        .find(|l| l.contains("machine key: "))
        .unwrap_or_else(|| panic!("{doctor}"))
}

#[test]
fn doctor_compares_two_different_keys_with_the_registered_device() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let slot = s.identity_file("east");
    let registered = std::fs::read_to_string(&slot).unwrap();
    // Only another environment holds a secret, so a run in the base one
    // succeeds with any key and proves nothing.
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "API_KEY", "--env", "dev"],
        SECRET,
    ));

    write_key_file(&s, "east", &new_age_key());
    let doctor = doctor_fails(&s, "east", &east);
    let line = key_line(&doctor);
    assert!(line.contains("keychain: matches"), "{line}");
    assert!(line.contains("file: does not match"), "{line}");
    keeps_both(line);

    let other = new_age_key();
    write_key_file(&s, "east", registered.trim());
    std::fs::write(&slot, &other).unwrap();
    assert_ok(&s.az("east", &east, &["secrets", "run", "--", "true"]));
    let doctor = doctor_fails(&s, "east", &east);
    let line = key_line(&doctor);
    assert!(line.contains("keychain: does not match"), "{line}");
    assert!(line.contains("file: matches"), "{line}");
    assert!(
        !doctor.contains(&other) && !doctor.contains(registered.trim()),
        "{doctor}"
    );
    keeps_both(line);

    write_key_file(&s, "east", "not a key");
    let doctor = doctor_fails(&s, "east", &east);
    let line = key_line(&doctor);
    assert!(line.contains("file: holds no ag key"), "{line}");
    keeps_both(line);
}

#[test]
fn doctor_names_the_next_step_when_no_device_can_be_compared() {
    let s = Sandbox::new();
    std::fs::write(s.identity_file("east"), new_age_key()).unwrap();
    write_key_file(&s, "east", &new_age_key());
    let doctor = doctor_fails(&s, "east", &s.root);
    let line = key_line(&doctor);
    assert!(line.contains("run `ag doctor` again"), "{line}");
    keeps_both(line);
}

// With no server and no key file there is nothing to report, so macOS is not
// asked for the key: a FIFO with no writer would make that read wait.
#[test]
fn doctor_leaves_the_keychain_alone_with_no_server_and_no_file() {
    let s = Sandbox::new();
    let slot = s.identity_file("east");
    std::fs::create_dir_all(slot.parent().unwrap()).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&slot)
        .status()
        .unwrap();
    assert!(made.success());
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["doctor"]);
    let out = cmd.env("AG_KEYCHAIN_WAIT_MS", "300").output().unwrap();
    assert_ok(&out);
    assert!(
        !stderr(&out).contains("waiting on the keychain"),
        "{}",
        stderr(&out)
    );
    assert!(!stdout(&out).contains("machine key"), "{}", stdout(&out));
}

#[test]
fn key_init_makes_no_new_signing_key_behind_a_link_that_leads_nowhere() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let signing = s.config_dir("east").join("signing");
    let away = s.root.join("volume");
    std::fs::create_dir(&away).unwrap();
    std::fs::rename(&signing, away.join("signing")).unwrap();
    std::os::unix::fs::symlink(away.join("signing"), &signing).unwrap();
    let public = std::fs::read_to_string(signing.with_extension("pub")).unwrap();
    std::fs::rename(away.join("signing"), away.join("elsewhere")).unwrap();

    let _ = s.az("east", &s.root, &["key", "init"]);
    assert!(
        !away.join("signing").exists(),
        "a second signing key was made"
    );
    let now = std::fs::read_to_string(signing.with_extension("pub")).unwrap();
    assert_eq!(now, public);

    let set = s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET);
    assert!(!set.status.success());
    assert!(
        !stderr(&set).contains("run `ag key init`"),
        "{}",
        stderr(&set)
    );
}

#[test]
fn key_init_removes_a_file_that_repeats_the_keychain_key() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.machine(&server, "east");
    let stored = std::fs::read_to_string(s.identity_file("east")).unwrap();
    let file = write_key_file(&s, "east", stored.trim());
    let doctor = doctor_fails(&s, "east", &s.root);
    assert!(
        doctor.contains("the same key is still a file at"),
        "{doctor}"
    );
    assert!(doctor.contains("Run `ag key init`"), "{doctor}");

    let out = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("already holds the same key"),
        "{}",
        stdout(&out)
    );
    assert!(!file.exists());
    assert_ok(&s.az("east", &s.root, &["doctor"]));
}

#[test]
fn doctor_fails_on_a_key_file_with_no_server_too() {
    let s = Sandbox::new();
    write_key_file(&s, "east", &new_age_key());
    let doctor = doctor_fails(&s, "east", &s.root);
    assert!(doctor.contains("machine key: a file at"), "{doctor}");
}

#[test]
fn an_unreadable_keychain_falls_back_to_a_key_file_that_is_still_there() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    let slot = s.identity_file("east");
    let key = std::fs::read_to_string(&slot).unwrap();
    std::fs::remove_file(&slot).unwrap();
    write_key_file(&s, "east", key.trim());
    // A folder in place of the stand-in makes every read of it fail, as a
    // locked keychain does.
    std::fs::create_dir(&slot).unwrap();

    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    let doctor = doctor_fails(&s, "east", &east);
    assert!(doctor.contains("Commands use the file at"), "{doctor}");
    assert!(doctor.contains("run `ag key init`"), "{doctor}");
}

// The project of `s.machine`, with its project file under the current name.
fn ag_project(repo: &Path, toml: &str) {
    let _ = std::fs::remove_file(repo.join("ag.toml"));
    std::fs::write(repo.join("ag.toml"), toml).unwrap();
}

#[test]
fn key_init_moves_a_key_file_into_the_keychain() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.connect(&server, "east");
    let key = new_age_key();
    let file = write_key_file(&s, "east", &key);

    let doctor = doctor_fails(&s, "east", &s.root);
    assert!(doctor.contains("machine key: a file at"), "{doctor}");
    assert!(doctor.contains("Run `ag key init` to move it"), "{doctor}");

    let out = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("key moved from"), "{}", stdout(&out));
    assert!(!file.exists(), "the key file must be gone after the move");
    let stored = std::fs::read_to_string(s.identity_file("east")).unwrap();
    assert_eq!(stored.trim(), key);

    // The device it registered holds that key: what is sealed to it opens
    // with the key.
    let east = s.repo("app-east", "[project]\nname = \"app\"\n");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    let moved = s.root.join("moved-key");
    std::fs::write(&moved, &key).unwrap();
    assert!(open_with(&moved, &newest(&cached(&s, "east", "API_KEY"))).is_some());

    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(doctor.contains("machine key: in the keychain"), "{doctor}");

    let again = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&again);
    assert!(
        stdout(&again).contains("already has its keys"),
        "{}",
        stdout(&again)
    );
}

// The real keychain is never touched by a test, so this case runs only where
// there is none.
#[cfg(not(target_os = "macos"))]
#[test]
fn without_a_keychain_the_machine_key_stays_a_file() {
    let s = Sandbox::new();
    let server = s.app_server();
    s.connect(&server, "east");
    let bin = env!("CARGO_BIN_EXE_ag");
    let no_keychain = |args: &[&str]| {
        let mut cmd = s.command(bin, "east", &s.root, args);
        cmd.env_remove("AG_IDENTITY_KEYCHAIN_FILE");
        cmd.output().unwrap()
    };

    let out = no_keychain(&["key", "init"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("key created at"), "{}", stdout(&out));
    assert!(
        stdout(&out).contains("this machine is device 1"),
        "{}",
        stdout(&out)
    );
    assert!(s.config_dir("east").join("identity").is_file());
    assert!(!s.identity_file("east").exists());

    let out = no_keychain(&["doctor"]);
    assert_ok(&out);
    let doctor = stdout(&out);
    assert!(doctor.contains("as there is no keychain here"), "{doctor}");
}

// Ana's list of the global secrets that app may use, as the server keeps it.
fn allow_list(server: &TestServer) -> String {
    let (status, body) = server.get("/api/v1/p/app/secrets-allow");
    assert_eq!(status, 200, "{body}");
    body
}

#[test]
fn allow_keeps_the_list_on_the_server_and_out_of_the_repo() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    ag_project(&east, "[project]\nname = \"app\"\n");
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "SHARED_TOKEN", "--global"],
        "shared",
    ));
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "OTHER_GLOBAL", "--global"],
        "other",
    ));
    let before = git_env(&s.root, &east, &["status", "--porcelain"]);

    let first = s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]);
    assert_ok(&first);
    assert!(
        stdout(&first).contains("on the ag server"),
        "{}",
        stdout(&first)
    );
    let second = s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]);
    assert_ok(&second);
    assert!(
        stdout(&second).contains("nothing changed"),
        "{}",
        stdout(&second)
    );
    assert_eq!(
        std::fs::read_to_string(east.join("ag.toml")).unwrap(),
        "[project]\nname = \"app\"\n"
    );
    assert_eq!(git_env(&s.root, &east, &["status", "--porcelain"]), before);
    let list = allow_list(&server);
    assert_eq!(list.matches("\"SHARED_TOKEN\"").count(), 1, "{list}");
    assert!(!list.contains("OTHER_GLOBAL"), "{list}");

    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "shared");
    assert_eq!(run_print(&s, "east", &east, &[], "OTHER_GLOBAL"), "");

    let listed = stdout(&s.az("east", &east, &["secrets", "list"]));
    let line = |name: &str| {
        listed
            .lines()
            .find(|l| l.starts_with(&format!("{name} ")))
            .unwrap_or_else(|| panic!("no {name} in {listed}"))
            .to_string()
    };
    assert!(line("SHARED_TOKEN").ends_with("  allowed"), "{listed}");
    assert!(!line("OTHER_GLOBAL").contains("allowed"), "{listed}");

    let unset = s.az("east", &east, &["secrets", "allow", "MISSING_TOKEN"]);
    assert!(!unset.status.success());
    assert!(stderr(&unset).contains("not set"), "{}", stderr(&unset));
    assert!(!allow_list(&server).contains("MISSING_TOKEN"));

    assert_ok(&s.az("east", &east, &["secrets", "disallow", "SHARED_TOKEN"]));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "");
    assert!(!allow_list(&server).contains("SHARED_TOKEN"));
}

#[test]
fn an_allowed_global_reaches_the_other_mac() {
    let s = Sandbox::new();
    let server = s.app_server();
    let (east, west) = joined(&s, &server);
    ag_project(&east, "[project]\nname = \"app\"\n");
    ag_project(&west, "[project]\nname = \"app\"\n");
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "SHARED_TOKEN", "--global"],
        "shared",
    ));
    assert_ok(&s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]));
    assert_eq!(run_print(&s, "west", &west, &[], "SHARED_TOKEN"), "shared");
}

#[test]
fn a_list_in_the_project_file_still_works_and_warns() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    ag_project(
        &east,
        "[project]\nname = \"app\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n",
    );
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "SHARED_TOKEN", "--global"],
        "shared",
    ));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "shared");
    let out = s.az("east", &east, &["secrets", "run", "--", "true"]);
    assert_ok(&out);
    assert!(stderr(&out).contains("ag migrate"), "{}", stderr(&out));
    assert_eq!(stdout(&out), "");
    let doctor = stdout(&s.az("east", &east, &["doctor"]));
    assert!(doctor.contains("ag migrate"), "{doctor}");

    // Also on the server's list: taking it off there still leaves the file.
    assert_ok(&s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]));
    for _ in 0..2 {
        let off = s.az("east", &east, &["secrets", "disallow", "SHARED_TOKEN"]);
        assert!(!off.status.success());
        assert!(
            stdout(&off).contains("app still uses SHARED_TOKEN"),
            "{}",
            stdout(&off)
        );
        assert!(!stdout(&off).contains("no longer uses"), "{}", stdout(&off));
    }
    assert!(!allow_list(&server).contains("SHARED_TOKEN"));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "shared");
}

#[test]
fn migrate_moves_the_list_to_the_server_and_keeps_the_rest_of_the_file() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    ag_project(
        &east,
        "# the project of the app\n[project]\nname = \"app\"\n\n[secrets]\n# shared keys\nglobal = [\"SHARED_TOKEN\", \"OTHER_GLOBAL\"]\n\n[workflow]\nbranch = \"pr\" # land by PR\n",
    );
    for name in ["SHARED_TOKEN", "OTHER_GLOBAL"] {
        assert_ok(&s.az_input(
            "east",
            &east,
            &["secrets", "set", name, "--global"],
            "shared",
        ));
    }
    let dry = s.az("east", &east, &["migrate"]);
    assert_ok(&dry);
    assert!(
        stdout(&dry).contains("[secrets] global"),
        "{}",
        stdout(&dry)
    );
    assert!(
        stdout(&dry).contains("on the ag server"),
        "{}",
        stdout(&dry)
    );
    assert!(!allow_list(&server).contains("SHARED_TOKEN"));

    assert_ok(&s.az("east", &east, &["migrate", "--yes"]));
    assert_eq!(
        std::fs::read_to_string(east.join("ag.toml")).unwrap(),
        "# the project of the app\n[project]\nname = \"app\"\n\n[workflow]\nbranch = \"pr\" # land by PR\n"
    );
    let list = allow_list(&server);
    assert!(
        list.contains("OTHER_GLOBAL") && list.contains("SHARED_TOKEN"),
        "{list}"
    );
    let out = s.az("east", &east, &["secrets", "run", "--", "true"]);
    assert_ok(&out);
    assert!(!stderr(&out).contains("ag migrate"), "{}", stderr(&out));
    assert_eq!(run_print(&s, "east", &east, &[], "OTHER_GLOBAL"), "shared");
}

#[test]
fn migrate_moves_the_list_out_of_the_project_file() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    std::fs::write(
        east.join("ag.toml"),
        "[project]\nname = \"app\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n",
    )
    .unwrap();
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "SHARED_TOKEN", "--global"],
        "shared",
    ));
    assert_ok(&s.az("east", &east, &["migrate", "--yes"]));
    assert_eq!(
        std::fs::read_to_string(east.join("ag.toml")).unwrap(),
        "[project]\nname = \"app\"\n"
    );
    assert!(allow_list(&server).contains("SHARED_TOKEN"));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "shared");
}

#[test]
fn migrate_leaves_a_list_in_place_on_a_machine_with_no_server() {
    let s = Sandbox::new();
    s.cache("east");
    let east = s.repo("app-east", "[project]\nname = \"app\"\n");
    let toml = "[project]\nname = \"app\"\n\n[secrets]\nglobal = [\"SHARED_TOKEN\"]\n";
    ag_project(&east, toml);
    let out = s.az("east", &east, &["migrate", "--yes"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("ag remote set"), "{}", stdout(&out));
    assert_eq!(std::fs::read_to_string(east.join("ag.toml")).unwrap(), toml);
}

// A value of `len` letters, different for each `seed`.
fn long_value(seed: usize, len: usize) -> String {
    let letters = b"abcdefghijklmnopqrstuvwxyz";
    (0..len)
        .map(|i| letters[(i * 7 + seed * 13) % letters.len()] as char)
        .collect()
}

#[test]
fn a_rotation_over_two_megabytes_passes() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    // Each set fits one request; the four of them sealed again do not.
    // They live in an environment of their own, too long for a run's
    // variables.
    let names = ["BLOB_A", "BLOB_B", "BLOB_C", "BLOB_D"];
    for (i, name) in names.iter().enumerate() {
        let value = long_value(i, 700 * 1024);
        let args = ["secrets", "set", name, "--env", "bulk"];
        assert_ok(&s.az_input("east", &east, &args, &value));
    }
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], SECRET));
    // A new device of Ana's leaves every version to seal again.
    assert_ok(&s.az("east", &s.root, &["key", "recovery"]));
    let rotated = s.az("east", &s.root, &["secrets", "rotate"]);
    assert_ok(&rotated);
    assert!(
        stdout(&rotated).contains("re-encrypted 5 version(s)"),
        "{}",
        stdout(&rotated)
    );
    let again = s.az("east", &s.root, &["secrets", "rotate"]);
    assert_ok(&again);
    assert!(
        stdout(&again).contains("nothing to rotate"),
        "{}",
        stdout(&again)
    );
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), SECRET);
}

// One request of 3 MB: the rotate route reads and judges it, where a route
// with the default limit refuses it as too large before reading it.
#[test]
fn the_rotate_route_takes_more_than_two_megabytes() {
    let s = Sandbox::new();
    let server = s.app_server();
    let body = format!(
        r#"{{"device":999999,"versions":[{{"env":"base","name":"X","version":"v1","signature":"none","device":999999,"ciphertext":"{}"}}]}}"#,
        "A".repeat(3 * 1024 * 1024)
    );
    let send = |method: &str, path: &str| {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .build()
            .new_agent();
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(format!("{}/api/v1{path}", server.base))
            .header("Authorization", server.bearer())
            .header("Content-Type", "application/json")
            .header("Expect", "100-continue")
            .body(body.clone())
            .unwrap();
        let mut response = agent.run(request).unwrap();
        let status = response.status().as_u16();
        (
            status,
            response.body_mut().read_to_string().unwrap_or_default(),
        )
    };
    let (status, text) = send("POST", "/u/secrets-rotate");
    assert_ne!(status, 413, "{text}");
    assert!((400..500).contains(&status), "{status} {text}");
    let (status, text) = send("PUT", "/u/secrets/base/X");
    assert_eq!(status, 413, "{text}");
    assert!(text.contains("over the 2.0 MB"), "{text}");
}

#[test]
fn a_request_too_large_shows_the_servers_answer() {
    let s = Sandbox::new();
    let server = s.app_server();
    let east = s.machine(&server, "east");
    let value = long_value(0, 2560 * 1024);
    let out = s.az_input("east", &east, &["secrets", "set", "HUGE"], &value);
    assert!(!out.status.success());
    let err = stderr(&out);
    assert!(err.contains("too large (413)"), "{err}");
    assert!(err.contains("over the 2.0 MB"), "{err}");
    assert!(!err.to_lowercase().contains("broken pipe"), "{err}");
}
