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

fn fingerprint(s: &Sandbox, machine: &str) -> String {
    let out = s.az(machine, &s.root, &["key", "init"]);
    assert_ok(&out);
    stdout(&out)
        .split_whitespace()
        .map(|w| w.trim_matches(['(', ')']))
        .find(|w| w.starts_with("SHA256:"))
        .unwrap_or_else(|| panic!("no SHA256 fingerprint in: {}", stdout(&out)))
        .to_string()
}

fn approve(s: &Sandbox, who: &str, target: &str) {
    let fp = fingerprint(s, target);
    assert_ok(&s.az(
        who,
        &s.root,
        &["key", "approve", target, "--fingerprint", &fp],
    ));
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

#[test]
fn a_secret_set_on_one_mac_runs_on_the_other_after_approve_and_rotate() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "DATABASE_URL"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));

    let west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let refused = s.az("east", &s.root, &["sync"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("ag key approve"),
        "{}",
        stderr(&refused)
    );
    approve(&s, "east", "west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));

    assert_eq!(run_print(&s, "west", &west, &[], "DATABASE_URL"), SECRET);
    let item = s
        .a3t_home("west")
        .join("vault/projects/app/base/DATABASE_URL");
    assert!(open_with(&s.identity_file("west"), &newest(&item)).is_some());
}

#[test]
fn the_recovery_key_alone_opens_every_secret() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["key", "recovery"]));
    assert!(!s.az("east", &s.root, &["key", "recovery"]).status.success());
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    let item = s.a3t_home("east").join("vault/projects/app/base/API_KEY");
    let plain = open_with(&s.root.join("home/recovery-east"), &newest(&item)).unwrap();
    assert!(String::from_utf8_lossy(&plain).ends_with(SECRET));
}

#[test]
fn offline_writes_on_two_macs_keep_both_versions_and_the_newer_wins() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    approve(&s, "east", "west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    approve(&s, "west", "east");
    assert_ok(&s.az("west", &s.root, &["sync"]));

    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "from-east"));
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_ok(&s.az_input("west", &west, &["secrets", "set", "TOKEN"], "from-west"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));

    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    assert_eq!(history.lines().count(), 2, "{history}");
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "from-west");
}

#[test]
fn use_pins_an_older_version_and_history_lists_all() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "two"));
    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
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
    assert!(
        stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]))
            .lines()
            .next()
            .unwrap()
            .starts_with('*')
    );
}

#[test]
fn a_file_secret_arrives_as_a_path_and_its_folder_is_gone_after_the_command() {
    let s = Sandbox::new();
    let east = s.machine("east");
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
fn no_output_or_git_object_holds_a_value_in_plain_text() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let mut outputs = vec![s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET)];
    outputs.push(s.az("east", &east, &["secrets", "list"]));
    outputs.push(s.az("east", &east, &["secrets", "history", "API_KEY"]));
    outputs.push(s.az("east", &east, &["secrets", "run", "--explain"]));
    outputs.push(s.az("east", &s.root, &["sync"]));
    for out in &outputs {
        assert_ok(out);
        assert!(!stdout(out).contains(SECRET) && !stderr(out).contains(SECRET));
    }
    let objects = git(
        &s.root.join("vault.git"),
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectname)",
        ],
    );
    for object in objects.lines() {
        let body = git_command()
            .args(["cat-file", "-p", object])
            .current_dir(s.root.join("vault.git"))
            .output()
            .unwrap();
        assert!(!String::from_utf8_lossy(&body.stdout).contains(SECRET));
    }
}

#[test]
fn an_unsigned_vault_commit_stops_sync_before_anything_is_pulled() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let intruder = s.root.join("intruder");
    git(
        &s.root,
        &[
            "clone",
            "--quiet",
            &s.remote("vault.git"),
            intruder.to_str().unwrap(),
        ],
    );
    write(&intruder.join("recipients/forged"), "age1pq1forged\n");
    s.git(&intruder, &["add", "recipients/forged"]);
    s.git(&intruder, &["commit", "--quiet", "-m", "forged"]);
    s.git(&intruder, &["push", "--quiet", "origin", "main"]);
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("no trusted signature"),
        "{}",
        stderr(&out)
    );
    assert!(!s.a3t_home("east").join("vault/recipients/forged").exists());
}

#[test]
fn an_unsigned_vault_commit_stops_the_sync_of_a_machine_with_its_own_commit() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let intruder = s.root.join("intruder");
    git(
        &s.root,
        &[
            "clone",
            "--quiet",
            &s.remote("vault.git"),
            intruder.to_str().unwrap(),
        ],
    );
    write(&intruder.join("recipients/forged"), "age1pq1forged\n");
    s.git(&intruder, &["add", "recipients/forged"]);
    s.git(&intruder, &["commit", "--quiet", "-m", "forged"]);
    s.git(&intruder, &["push", "--quiet", "origin", "main"]);
    let forged = s.git(&intruder, &["rev-parse", "HEAD"]);

    assert_ok(&s.az_input("east", &east, &["secrets", "set", "OTHER_KEY"], SECRET));
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("no trusted signature"),
        "{}",
        stderr(&out)
    );
    assert!(!s.a3t_home("east").join("vault/recipients/forged").exists());
    let remote = s.root.join("vault.git");
    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), forged);
}

#[test]
fn the_vault_never_pushes_before_it_fetched() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    // `secrets set` sends its secret at once, so the change for this sync to
    // push is written by hand.
    write(
        &s.a3t_home("east")
            .join("vault/global/OTHER_KEY/20261203T000000.000Z-east.value.age"),
        "cipher\n",
    );

    let bin = s.root.join("seen-bin");
    let seen = s.root.join("seen.log");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in fetch|push) echo \"$*\" >> '{seen}'; break;; esac; done\nexec '{real}' \"$@\"\n",
        seen = seen.display(),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());

    let seen = std::fs::read_to_string(&seen).unwrap();
    let vault: Vec<&str> = seen.lines().filter(|l| l.contains("/vault ")).collect();
    assert!(vault.iter().any(|l| l.contains(" push ")), "{seen}");
    assert!(vault[0].contains(" fetch "), "{seen}");
    assert!(
        !vault.iter().any(|l| l.contains("force-with-lease")),
        "{seen}"
    );
}

#[test]
fn a_vault_with_no_signed_commits_never_pushes_before_it_fetched() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    s.setup("east");
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ONE/1.age"), "one\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&vault.join("global/TWO/1.age"), "two\n");

    let bin = s.root.join("seen-bin");
    let seen = s.root.join("seen.log");
    let script = format!(
        "#!/bin/sh\nfor a in \"$@\"; do case \"$a\" in fetch|push) echo \"$*\" >> '{seen}'; break;; esac; done\nexec '{real}' \"$@\"\n",
        seen = seen.display(),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    assert_ok(&cmd.output().unwrap());

    let seen = std::fs::read_to_string(&seen).unwrap();
    let vault: Vec<&str> = seen.lines().filter(|l| l.contains("/vault ")).collect();
    assert!(vault.iter().any(|l| l.contains(" push ")), "{seen}");
    assert!(
        !vault.iter().any(|l| l.contains("force-with-lease")),
        "{seen}"
    );
}

#[test]
fn rotate_after_removing_a_mac_leaves_nothing_it_can_open() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let _west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    approve(&s, "east", "west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    let item = s.a3t_home("east").join("vault/projects/app/base/API_KEY");
    let west_key = s.identity_file("west");
    assert!(open_with(&west_key, &newest(&item)).is_some());

    std::fs::remove_file(s.a3t_home("east").join("vault/recipients/west")).unwrap();
    let out = s.az("east", &s.root, &["secrets", "rotate"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("API_KEY"));
    assert!(open_with(&west_key, &newest(&item)).is_none());
}

#[test]
fn guard_refuses_the_key_and_run_folders_and_allows_secrets_run() {
    let s = Sandbox::new();
    s.machine("east");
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
    let east = s.machine("east");
    std::fs::write(
        east.join("az.toml"),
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
fn a_delete_stays_deleted_after_the_other_mac_syncs() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    approve(&s, "east", "west");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], "v1"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    approve(&s, "west", "east");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("west", &west, &["secrets", "delete", "API_KEY"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let explain = stdout(&s.az("east", &east, &["secrets", "run", "--explain"]));
    assert!(!explain.contains("API_KEY"), "{explain}");
    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), "");
}

fn joined(s: &Sandbox) -> (std::path::PathBuf, std::path::PathBuf) {
    let east = s.machine("east");
    let west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    approve(s, "east", "west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    approve(s, "west", "east");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    (east, west)
}

#[test]
fn a_plain_file_inside_the_vault_never_reaches_git() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let plain = s.a3t_home("east").join("vault/global/vision.json");
    write(&plain, "{\"private_key\":\"plain\"}");
    assert_ok(&s.az(
        "east",
        &east,
        &[
            "secrets",
            "set",
            "VISION",
            "--global",
            "--file",
            plain.to_str().unwrap(),
        ],
    ));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("global/VISION/"), "{remote}");
    assert!(!remote.contains("vision.json"), "{remote}");
}

#[test]
fn an_offline_pin_does_not_bring_back_a_deleted_secret() {
    let s = Sandbox::new();
    let (east, west) = joined(&s);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "two"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("west", &west, &["secrets", "delete", "TOKEN"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    let oldest = history
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert_ok(&s.az("east", &east, &["secrets", "use", "TOKEN", &oldest]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "");
}

#[test]
fn rotate_keeps_the_order_and_the_pin() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "v1"));
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "v2"));
    let history = stdout(&s.az("east", &east, &["secrets", "history", "TOKEN"]));
    let lines: Vec<String> = history
        .lines()
        .map(|l| l.split_whitespace().last().map(|_| l.to_string()).unwrap())
        .collect();
    let first = lines[0].split_whitespace().next().unwrap().to_string();
    let second = lines[1]
        .trim_start_matches('*')
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    assert_ok(&s.az("east", &east, &["secrets", "use", "TOKEN", &first]));
    assert_ok(&s.az("east", &s.root, &["secrets", "rotate"]));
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
fn approve_takes_only_the_named_macs_signer_and_drops_it_once_settled() {
    let s = Sandbox::new();
    let _east = s.machine("east");
    let _west = s.machine("west");
    let west_signer = s.a3t_home("west").join("vault/signers/west");
    let own = std::fs::read_to_string(&west_signer).unwrap();
    std::fs::write(
        &west_signer,
        format!("{own}evil@a3t namespaces=\"git\" ssh-ed25519 AAAAforged\n"),
    )
    .unwrap();
    assert_ok(&s.az("west", &s.root, &["sync"]));
    approve(&s, "east", "west");
    let approved = std::fs::read_to_string(s.config_dir("east").join("approved_signers")).unwrap();
    assert_eq!(approved.lines().count(), 1, "{approved}");
    assert!(approved.starts_with("west@a3t "));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let after = std::fs::read_to_string(s.config_dir("east").join("approved_signers")).unwrap();
    assert!(after.trim().is_empty(), "{after}");
}

#[test]
fn approve_writes_canonical_signer_line_and_fetches_no_tags() {
    let s = Sandbox::new();
    let _east = s.machine("east");
    let _west = s.machine("west");
    let west_vault = s.a3t_home("west").join("vault");
    let west_signer = west_vault.join("signers/west");
    let own = std::fs::read_to_string(&west_signer).unwrap();
    let smuggled = own.replace("namespaces=\"git\"", "cert-authority,namespaces=\"git\"");
    assert_ne!(smuggled, own);
    std::fs::write(&west_signer, smuggled).unwrap();
    assert_ok(&s.az("west", &s.root, &["sync"]));
    git(&west_vault, &["tag", "v-untrusted"]);
    git(
        &west_vault,
        &["push", "-q", "origin", "refs/tags/v-untrusted"],
    );

    // Approve before key init on a fresh machine still creates config_dir and
    // strips smuggled options without fetching remote tags.
    std::fs::remove_dir_all(s.config_dir("east")).unwrap();
    let fp = fingerprint(&s, "west");
    assert_ok(&s.az(
        "east",
        &s.root,
        &["key", "approve", "west", "--fingerprint", &fp],
    ));
    let approved = std::fs::read_to_string(s.config_dir("east").join("approved_signers")).unwrap();
    assert!(!approved.contains("cert-authority"), "{approved}");
    assert!(approved.contains("namespaces=\"git\""), "{approved}");
    let tags = git(&s.a3t_home("east").join("vault"), &["tag", "-l"]);
    assert!(tags.is_empty(), "remote tag was fetched: {tags}");
}

#[test]
fn recovery_never_replaces_an_existing_key() {
    let s = Sandbox::new();
    s.machine("east");
    assert_ok(&s.az("east", &s.root, &["key", "recovery"]));
    std::fs::remove_file(s.a3t_home("east").join("vault/recipients/recovery")).unwrap();
    let before = std::fs::read_to_string(s.root.join("home/recovery-east")).unwrap();
    let out = s.az("east", &s.root, &["key", "recovery"]);
    assert!(!out.status.success());
    assert_eq!(
        std::fs::read_to_string(s.root.join("home/recovery-east")).unwrap(),
        before
    );
}

#[test]
fn a_nested_run_drops_a_name_deleted_in_its_environment() {
    let s = Sandbox::new();
    let east = s.machine("east");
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
fn an_unreadable_environment_is_an_error_not_a_fall_through() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let east = s.machine("east");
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
    let staging = s.a3t_home("east").join("vault/projects/app/staging");
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o000)).unwrap();
    let out = s.az(
        "east",
        &east,
        &["secrets", "run", "--env", "staging", "--", "true"],
    );
    std::fs::set_permissions(&staging, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("cannot read"), "{}", stderr(&out));
}

#[test]
fn use_refuses_an_ambiguous_version_prefix() {
    let s = Sandbox::new();
    let east = s.machine("east");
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
    let east = s.machine("east");
    let out = s.az_input("east", &east, &["secrets", "set", "TOKEN"], "a\0b");
    assert!(!out.status.success());
    assert!(stderr(&out).contains("NUL"));
    assert_ok(&s.az("east", &east, &["secrets", "run", "--", "true"]));
}

#[test]
fn a_revoked_macs_later_commit_is_refused_even_in_the_same_pull() {
    let s = Sandbox::new();
    let (_east, _west) = joined(&s);
    let _mini = s.machine("mini");
    approve(&s, "mini", "east");
    approve(&s, "mini", "west");
    assert_ok(&s.az("mini", &s.root, &["sync"]));
    approve(&s, "east", "mini");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    approve(&s, "west", "mini");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("mini", &s.root, &["sync"]));

    let vault = s.a3t_home("east").join("vault");
    std::fs::remove_file(vault.join("signers/west")).unwrap();
    std::fs::remove_file(vault.join("recipients/west")).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    write(
        &s.a3t_home("west")
            .join("vault/global/EVIL/1-west.value.age"),
        "x\n",
    );
    assert_ok(&s.az("west", &s.root, &["sync"]));

    let out = s.az("mini", &s.root, &["sync"]);
    assert!(!out.status.success(), "a revoked Mac's commit was pulled");
    assert!(
        stderr(&out).contains("no trusted signature"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn an_older_vault_gets_the_ignore_rules_at_sync() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let vault = s.a3t_home("east").join("vault");
    std::fs::write(vault.join(".gitignore"), "!a3t\n!a3t/\n").unwrap();
    let plain = vault.join("global/vision.json");
    write(&plain, "{\"k\":\"plain\"}");
    assert_ok(&s.az(
        "east",
        &east,
        &[
            "secrets",
            "set",
            "VISION",
            "--global",
            "--file",
            plain.to_str().unwrap(),
        ],
    ));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(!remote.contains("vision.json"), "{remote}");
}

#[test]
fn use_refuses_a_version_that_a_newer_delete_hides() {
    let s = Sandbox::new();
    let east = s.machine("east");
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
fn an_unreadable_item_is_an_error_for_run_and_rotate() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    let item = s.a3t_home("east").join("vault/projects/app/base/TOKEN");
    std::fs::set_permissions(&item, std::fs::Permissions::from_mode(0o000)).unwrap();
    let run = s.az("east", &east, &["secrets", "run", "--", "true"]);
    let rotate = s.az("east", &s.root, &["secrets", "rotate"]);
    std::fs::set_permissions(&item, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert!(
        !run.status.success() && stderr(&run).contains("cannot read"),
        "{}",
        stderr(&run)
    );
    assert!(
        !rotate.status.success() && stderr(&rotate).contains("cannot read"),
        "{}",
        stderr(&rotate)
    );
}

#[test]
fn a_value_that_is_not_utf8_is_refused() {
    use std::io::Write;
    let s = Sandbox::new();
    let east = s.machine("east");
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

#[test]
fn a_rewritten_vault_history_is_refused() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let before = git(&s.root.join("vault.git"), &["rev-parse", "main"]);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "two"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let other = s.root.join("rewriter");
    git(
        &s.root,
        &[
            "clone",
            "--quiet",
            &s.remote("vault.git"),
            other.to_str().unwrap(),
        ],
    );
    s.git(&other, &["reset", "--quiet", "--hard", &before]);
    s.git(&other, &["push", "--quiet", "--force", "origin", "main"]);
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("rewritten"), "{}", stderr(&out));
}

#[test]
fn a_refused_commit_stays_refused_on_the_next_sync() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "one"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let intruder = s.root.join("intruder2");
    git(
        &s.root,
        &[
            "clone",
            "--quiet",
            &s.remote("vault.git"),
            intruder.to_str().unwrap(),
        ],
    );
    write(&intruder.join("global/EVIL/1-x.value.age"), "x\n");
    s.git(&intruder, &["add", "global"]);
    s.git(&intruder, &["commit", "--quiet", "-m", "unsigned"]);
    s.git(&intruder, &["push", "--quiet", "origin", "main"]);
    for _ in 0..2 {
        let out = s.az("east", &s.root, &["sync"]);
        assert!(
            !out.status.success(),
            "an unsigned commit got through on a retry"
        );
        assert!(
            stderr(&out).contains("no trusted signature"),
            "{}",
            stderr(&out)
        );
    }
    assert!(!s.a3t_home("east").join("vault/global/EVIL").exists());
}

#[test]
fn doctor_reports_a_key_list_that_differs_from_the_vault() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    let list = s.a3t_home("east").join("projects/app/secrets.txt");
    assert!(!list.exists(), "only a sync writes the key list");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(std::fs::read_to_string(&list).unwrap(), "API_KEY\n");
    let fine = stdout(&s.az("east", &east, &["doctor"]));
    assert!(fine.contains("secret names: 1 in the key list"), "{fine}");

    std::fs::write(&list, "OTHER\n").unwrap();
    let drift = stdout(&s.az("east", &east, &["doctor"]));
    assert!(
        drift.contains("differs from the vault")
            && drift.contains("missing API_KEY")
            && drift.contains("extra OTHER")
            && drift.contains("`ag sync`"),
        "{drift}"
    );

    std::fs::write(&list, "API_KEY=leaked\n API_KEY \n").unwrap();
    let bad = stdout(&s.az("east", &east, &["doctor"]));
    assert!(
        bad.contains("2 lines in the key list are not secret names") && bad.contains("Delete"),
        "{bad}"
    );
    assert!(!bad.contains(SECRET) && !bad.contains("leaked"), "{bad}");
}

#[test]
fn sync_refuses_a_bad_key_list_in_a_folder_that_is_no_project_name() {
    let s = Sandbox::new();
    s.machine("east");
    let list = s.a3t_home("east").join("projects/old app/secrets.txt");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(&list, "API_KEY=leaked\n").unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("projects/old app/secrets.txt") && !stderr(&out).contains("leaked"),
        "{}",
        stderr(&out)
    );
    assert!(!git(&s.root.join("store.git"), &["log", "-p", "--all"]).contains("leaked"));
}

#[test]
fn sync_refuses_an_unpushed_commit_that_holds_a_bad_key_list() {
    let s = Sandbox::new();
    s.machine("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let home = s.a3t_home("east");
    let list = home.join("projects/app/secrets.txt");
    std::fs::create_dir_all(list.parent().unwrap()).unwrap();
    std::fs::write(&list, "API_KEY=leaked\n").unwrap();
    git(&home, &["add", "projects/app/secrets.txt"]);
    git(&home, &["commit", "-q", "-m", "an older sync"]);
    std::fs::remove_file(&list).unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("projects/app/secrets.txt") && !stderr(&out).contains("leaked"),
        "{}",
        stderr(&out)
    );
    assert!(!git(&s.root.join("store.git"), &["log", "-p", "--all"]).contains("leaked"));
}

fn refuses_without_leaking(s: &Sandbox, path: &str) {
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains(path) && !stderr(&out).contains("leaked"),
        "{}",
        stderr(&out)
    );
    assert!(!git(&s.root.join("store.git"), &["log", "-p", "--all"]).contains("leaked"));
}

#[test]
fn sync_refuses_a_bad_key_list_that_only_a_merged_branch_holds() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let home = s.a3t_home("east");
    let list = home.join("projects/app/secrets.txt");
    let main = git(&home, &["branch", "--show-current"]);
    let main = main.trim();
    git(&home, &["checkout", "-q", "-b", "side"]);
    std::fs::write(&list, "API_KEY=leaked\n").unwrap();
    git(&home, &["commit", "-q", "-am", "side"]);
    git(&home, &["checkout", "-q", main]);
    git(&home, &["merge", "-q", "-s", "ours", "-m", "merge", "side"]);
    git(&home, &["branch", "-q", "-D", "side"]);
    refuses_without_leaking(&s, "projects/app/secrets.txt");
}

#[test]
fn sync_refuses_a_bad_key_list_whose_name_differs_only_in_case() {
    let s = Sandbox::new();
    s.machine("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let home = s.a3t_home("east");
    std::fs::create_dir_all(home.join("projects/app")).unwrap();
    std::fs::write(home.join("projects/app/Secrets.txt"), "API_KEY=leaked\n").unwrap();
    git(&home, &["add", "projects/app/Secrets.txt"]);
    git(&home, &["commit", "-q", "-m", "older"]);
    git(&home, &["rm", "-q", "projects/app/Secrets.txt"]);
    git(&home, &["commit", "-q", "-m", "gone"]);
    refuses_without_leaking(&s, "projects/app/Secrets.txt");

    git(&home, &["reset", "-q", "--hard", "HEAD~2"]);
    std::fs::create_dir_all(home.join("Projects/app")).unwrap();
    std::fs::write(home.join("Projects/app/Secrets.txt"), "API_KEY=leaked\n").unwrap();
    git(&home, &["add", "Projects/app/Secrets.txt"]);
    git(&home, &["commit", "-q", "-m", "older"]);
    git(&home, &["rm", "-q", "Projects/app/Secrets.txt"]);
    git(&home, &["commit", "-q", "-m", "gone"]);
    refuses_without_leaking(&s, "Projects/app/Secrets.txt");
}

#[test]
fn sync_refuses_a_key_list_with_a_line_that_is_not_a_name_and_pushes_nothing() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let list = s.a3t_home("east").join("projects/app/secrets.txt");
    std::fs::write(&list, "API_KEY=leaked\n").unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("projects/app/secrets.txt") && !stderr(&out).contains("leaked"),
        "{}",
        stderr(&out)
    );
    let history = git(&s.root.join("store.git"), &["log", "-p", "--all"]);
    assert!(!history.contains("leaked"));

    std::fs::remove_file(&list).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(std::fs::read_to_string(&list).unwrap(), "API_KEY\n");
}

fn key_list(s: &Sandbox, machine: &str) -> String {
    std::fs::read_to_string(s.a3t_home(machine).join("projects/app/secrets.txt"))
        .unwrap_or_default()
}

#[test]
fn two_macs_add_first_keys_offline_and_both_lists_hold_both() {
    let s = Sandbox::new();
    let (east, west) = joined(&s);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az_input("west", &west, &["secrets", "set", "B_KEY"], "b"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(key_list(&s, "east"), "A_KEY\nB_KEY\n");
    assert_eq!(key_list(&s, "west"), "A_KEY\nB_KEY\n");
}

#[test]
fn two_macs_pushing_different_key_lists_end_with_the_merged_list() {
    let s = Sandbox::new();
    let (east, west) = joined(&s);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));

    // West wrote its list, but its push lost the race to east.
    assert_ok(&s.az_input("west", &west, &["secrets", "set", "B_KEY"], "b"));
    let home = s.a3t_home("west");
    std::fs::write(home.join("projects/app/secrets.txt"), "A_KEY\nB_KEY\n").unwrap();
    git(&home, &["commit", "-q", "-am", "a3t: sync"]);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "C_KEY"], "c"));
    assert_ok(&s.az("east", &s.root, &["sync"]));

    let out = s.az("west", &s.root, &["sync"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("projects/app/secrets.txt"),
        "{}",
        stdout(&out)
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(key_list(&s, "west"), "A_KEY\nB_KEY\nC_KEY\n");
    assert_eq!(key_list(&s, "east"), "A_KEY\nB_KEY\nC_KEY\n");
}

#[test]
fn a_conflict_in_a_key_list_and_another_file_still_stops() {
    let s = Sandbox::new();
    let (east, _west) = joined(&s);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let west = s.a3t_home("west");
    let note = "projects/app/docs/note.md";
    std::fs::create_dir_all(west.join("projects/app/docs")).unwrap();
    std::fs::write(west.join(note), "west\n").unwrap();
    std::fs::write(west.join("projects/app/secrets.txt"), "A_KEY\nB_KEY\n").unwrap();
    git(&west, &["add", "projects/app"]);
    git(&west, &["commit", "-q", "-m", "a3t: sync"]);
    let home = s.a3t_home("east");
    std::fs::create_dir_all(home.join("projects/app/docs")).unwrap();
    std::fs::write(home.join(note), "east\n").unwrap();
    std::fs::write(home.join("projects/app/secrets.txt"), "A_KEY\nC_KEY\n").unwrap();
    git(&home, &["add", "projects/app"]);
    git(&home, &["commit", "-q", "-m", "a3t: sync"]);
    git(&home, &["push", "-q", "origin", "HEAD"]);
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("note.md"), "{}", stderr(&out));
}

#[test]
fn a_doc_file_renamed_to_a_key_list_stops_and_keeps_the_local_edit() {
    let s = Sandbox::new();
    let (_east, _west) = joined(&s);
    let west = s.a3t_home("west");
    let asset = "projects/web/keys.txt";
    std::fs::create_dir_all(west.join("projects/web")).unwrap();
    std::fs::write(west.join(asset), "A_KEY\nB_KEY\nC_KEY\nD_KEY\n").unwrap();
    git(&west, &["add", asset]);
    git(&west, &["commit", "-q", "-m", "a3t: sync"]);
    git(&west, &["push", "-q", "origin", "HEAD"]);
    let east = s.a3t_home("east");
    git(&east, &["pull", "-q", "--rebase", "origin", "HEAD"]);
    git(&east, &["mv", asset, "projects/web/secrets.txt"]);
    std::fs::write(
        east.join("projects/web/secrets.txt"),
        "A_KEY\nB_KEY\nC_KEY\nE_KEY\n",
    )
    .unwrap();
    git(&east, &["commit", "-q", "-am", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);
    std::fs::write(west.join(asset), "A_KEY\nB_KEY\nC_KEY\nD_KEY_NOTE\n").unwrap();
    git(&west, &["commit", "-q", "-am", "a3t: sync"]);

    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("conflict in"), "{}", stderr(&out));
    assert!(git(&west, &["show", &format!("HEAD:{asset}")]).contains("D_KEY_NOTE"));
}

#[test]
fn a_doc_file_renamed_to_a_key_list_against_a_new_list_stops() {
    let s = Sandbox::new();
    let (_east, _west) = joined(&s);
    let west = s.a3t_home("west");
    let asset = "projects/web/keys.txt";
    let list = "projects/web/secrets.txt";
    std::fs::create_dir_all(west.join("projects/web")).unwrap();
    std::fs::write(west.join(asset), "A_KEY\nB_KEY\nC_KEY\nD_KEY\nE_KEY\n").unwrap();
    git(&west, &["add", asset]);
    git(&west, &["commit", "-q", "-m", "a3t: sync"]);
    git(&west, &["push", "-q", "origin", "HEAD"]);
    let east = s.a3t_home("east");
    git(&east, &["pull", "-q", "--rebase", "origin", "HEAD"]);
    git(&east, &["rm", "-q", asset]);
    std::fs::create_dir_all(east.join("projects/web")).unwrap();
    std::fs::write(east.join(list), "P_KEY\nQ_KEY\n").unwrap();
    git(&east, &["add", list]);
    git(&east, &["commit", "-q", "-m", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);
    git(&west, &["mv", asset, list]);
    std::fs::write(west.join(list), "A_KEY\nB_KEY\nC_KEY\nD_KEY\nE_KEY_NOTE\n").unwrap();
    git(&west, &["commit", "-q", "-am", "a3t: sync"]);

    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("conflict in"), "{}", stderr(&out));
    assert!(git(&west, &["show", &format!("HEAD:{list}")]).contains("E_KEY_NOTE"));
}

#[test]
fn a_list_merged_cleanly_from_a_newer_vault_is_rebuilt_from_it() {
    let s = Sandbox::new();
    let (east_repo, west_repo) = joined(&s);
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "X_KEY"], "x"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));

    // West deletes a key. East sets it again and adds another, and pushes
    // between west's vault pass and west's push of its own list.
    let west = s.a3t_home("west");
    let marker = s.root.join("race-once");
    std::fs::write(&marker, "").unwrap();
    let hook = race_hook(
        &s,
        &east_repo,
        &marker,
        "! echo \"$list\" | grep -q A_KEY",
        "printf a2 | AZ secrets set A_KEY && printf z | AZ secrets set Z_KEY && AZ sync",
    );
    install_pre_push(&west, &hook);
    assert_ok(&s.az("west", &west_repo, &["secrets", "delete", "A_KEY"]));
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!marker.exists(), "the race never ran");
    assert_ok(&out);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(key_list(&s, "west"), "A_KEY\nX_KEY\nZ_KEY\n");
    assert_eq!(key_list(&s, "east"), "A_KEY\nX_KEY\nZ_KEY\n");
}

#[test]
fn a_vault_pass_after_the_first_signer_arrives_refuses_without_a_signing_key() {
    let s = Sandbox::new();
    s.setup("west");
    let east_repo = s.machine("east");
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let east = s.a3t_home("east");
    git(&east, &["rm", "-q", "projects/app/secrets.txt"]);
    git(&east, &["commit", "-q", "-m", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);

    // West writes the list again. An unsigned vault commit lands between
    // west's two vault passes.
    let west = s.a3t_home("west");
    let vault = s.a3t_home("east").join("vault");
    let marker = s.root.join("race-once");
    std::fs::write(&marker, "").unwrap();
    let hook = race_hook(
        &s,
        &vault,
        &marker,
        "echo \"$list\" | grep -q A_KEY",
        "printf x > projects/app/unsigned.note && EAST git add -f projects/app/unsigned.note && EAST git -c commit.gpgsign=false commit -qm unsigned && EAST git push -q origin HEAD",
    );
    install_pre_push(&west, &hook);
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!marker.exists(), "the race never ran");
    let pushed = git(&vault, &["ls-remote", "origin", "HEAD"]);
    assert!(
        pushed.starts_with(&git(&vault, &["rev-parse", "HEAD"])),
        "{pushed}"
    );
    assert_eq!(git(&vault, &["log", "-1", "--format=%s"]), "unsigned");
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("no signing key"), "{}", stderr(&out));
    let log = git(&west.join("vault"), &["log", "--format=%s"]);
    assert!(!log.contains("unsigned"), "{log}");
}

// East has no signing key and has not seen a signer yet. West's first
// signed commit lands on the remote right before east's push, after the
// commands that run first as east, so east's push loses the race and the
// sync tries again. Returns the output of that sync.
fn first_signer_in_a_lost_push(s: &Sandbox, first: &str) -> std::process::Output {
    s.setup("east");
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ZERO/1.age"), "zero\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = s.root.join("vault.git");
    let before = s.git(&remote, &["rev-parse", "refs/heads/main"]);
    let _west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let signer = s.git(&remote, &["rev-parse", "refs/heads/main"]);
    s.git(&remote, &["update-ref", "refs/heads/main", &before]);

    write(&vault.join("global/ONE/1.age"), "one\n");
    let marker = s.root.join("race-once");
    std::fs::write(&marker, "").unwrap();
    let west_vault = s.a3t_home("west").join("vault");
    let push = format!("EAST git -C '{}' push -q origin main", west_vault.display());
    let commands = [first, &push].join(" && ");
    install_pre_push(&vault, &race_hook(s, &vault, &marker, "true", &commands));
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!marker.exists(), "the race never ran");
    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), signer);
    assert!(!out.status.success(), "{}", stdout(&out));
    out
}

#[test]
fn a_retried_push_after_the_first_signer_arrives_refuses_without_a_signing_key() {
    let s = Sandbox::new();
    let out = first_signer_in_a_lost_push(&s, "true");
    assert!(stderr(&out).contains("no signing key"), "{}", stderr(&out));
    let vault = s.a3t_home("east").join("vault");
    let remote = s.root.join("vault.git");
    let signer = s.git(&remote, &["rev-parse", "refs/heads/main"]);
    assert_eq!(git(&vault, &["rev-parse", "HEAD^"]), signer);
    assert_eq!(git(&vault, &["status", "--porcelain", "--", "global"]), "");
}

#[test]
fn a_retried_push_after_the_first_signer_arrives_verifies_the_next_pull() {
    let s = Sandbox::new();
    let out = first_signer_in_a_lost_push(&s, "AZ key init");
    assert!(
        stderr(&out).contains("no trusted signature"),
        "{}",
        stderr(&out)
    );
    let vault = s.a3t_home("east").join("vault");
    assert!(!vault.join("signers/west").exists());
}

// A pre-push hook on one clone that runs commands as east once, when the
// pushed $list meets the condition, to make a race between two Macs
// repeatable. EAST in the commands is east's clean environment, AZ is az.
fn race_hook(s: &Sandbox, repo: &Path, marker: &Path, when: &str, commands: &str) -> String {
    let mut env = String::from("env -i PATH=\"$PATH\"");
    let east = s.command(env!("CARGO_BIN_EXE_ag"), "east", repo, &[]);
    for (key, value) in east.get_envs() {
        if let Some(value) = value {
            env.push_str(&format!(
                " {}='{}'",
                key.to_string_lossy(),
                value.to_string_lossy()
            ));
        }
    }
    let commands = commands
        .replace("AZ", &format!("{env} '{}'", env!("CARGO_BIN_EXE_ag")))
        .replace("EAST", &env);
    format!(
        "#!/bin/sh\nread local_ref sha rest\n[ -f '{marker}' ] || exit 0\n\
         list=$(git cat-file -p \"$sha:projects/app/secrets.txt\")\n\
         {when} || exit 0\n\
         rm '{marker}'\ncd '{repo}'\n{{ {commands}; }} >/dev/null 2>&1\nexit 0\n",
        marker = marker.display(),
        repo = repo.display(),
    )
}

fn install_pre_push(clone: &Path, hook: &str) {
    use std::os::unix::fs::PermissionsExt;
    let path = clone.join(".git/hooks/pre-push");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, hook).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn taking_the_remote_side_of_a_deleted_list_deletes_only_that_list() {
    let s = Sandbox::new();
    let (east_repo, _west) = joined(&s);
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let east = s.a3t_home("east");
    let star = "projects/*/secrets.txt";
    let demo = "projects/app/pages/demo/secrets.txt";
    std::fs::create_dir_all(east.join("projects/*")).unwrap();
    std::fs::create_dir_all(east.join("projects/app/pages/demo")).unwrap();
    std::fs::write(east.join(star), "A_KEY\n").unwrap();
    std::fs::write(east.join(demo), "demo\n").unwrap();
    git(&east, &["add", "--", &format!(":(literal){star}"), demo]);
    git(&east, &["commit", "-q", "-m", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);
    let west = s.a3t_home("west");
    git(&west, &["pull", "-q", "--rebase", "origin", "HEAD"]);
    std::fs::write(west.join(star), "A_KEY\nB_KEY\n").unwrap();
    git(&west, &["commit", "-q", "-am", "a3t: sync"]);
    git(&east, &["rm", "-q", "--", &format!(":(literal){star}")]);
    git(&east, &["commit", "-q", "-m", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);

    let out = s.az("west", &s.root, &["sync"]);
    assert!(stdout(&out).contains(star), "{}", stdout(&out));
    git(&east, &["fetch", "-q", "origin"]);
    let files = git(&east, &["ls-tree", "-r", "--name-only", "FETCH_HEAD"]);
    assert!(files.contains(demo), "{files}");
}

#[test]
fn a_list_taken_from_a_newer_vault_is_not_written_back_from_an_older_one() {
    let s = Sandbox::new();
    let (east_repo, west_repo) = joined(&s);
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "X_KEY"], "x"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));

    // East sets a key and pushes its list between west's vault pass and
    // west's push of its own list.
    let west = s.a3t_home("west");
    let marker = s.root.join("race-once");
    std::fs::write(&marker, "").unwrap();
    let hook = race_hook(
        &s,
        &east_repo,
        &marker,
        "echo \"$list\" | grep -q A_KEY",
        "printf b | AZ secrets set B_KEY && AZ sync",
    );
    install_pre_push(&west, &hook);
    assert_ok(&s.az_input("west", &west_repo, &["secrets", "set", "A_KEY"], "a"));
    let out = s.az("west", &s.root, &["sync"]);
    assert!(!marker.exists(), "the race never ran");
    assert_ok(&out);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(key_list(&s, "east"), "A_KEY\nB_KEY\nX_KEY\n");
    assert_eq!(key_list(&s, "west"), "A_KEY\nB_KEY\nX_KEY\n");
}

#[test]
fn a_failed_continue_after_a_list_conflict_names_its_own_cause() {
    let s = Sandbox::new();
    let (east_repo, _west) = joined(&s);
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let west = s.a3t_home("west");
    let note = "projects/app/docs/note.md";
    std::fs::create_dir_all(west.join("projects/app/docs")).unwrap();
    std::fs::write(west.join(note), "west\n").unwrap();
    std::fs::write(west.join("projects/app/secrets.txt"), "A_KEY\nB_KEY\n").unwrap();
    git(&west, &["add", "projects/app"]);
    git(&west, &["commit", "-q", "-m", "a3t: sync"]);
    let east = s.a3t_home("east");
    std::fs::write(east.join("projects/app/secrets.txt"), "A_KEY\nC_KEY\n").unwrap();
    git(&east, &["commit", "-q", "-am", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);
    git(&west, &["config", "commit.gpgsign", "true"]);
    git(&west, &["config", "gpg.format", "openpgp"]);
    git(&west, &["config", "gpg.program", "false"]);

    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("failed to sign"), "{}", stderr(&out));
    assert!(
        !stderr(&out).contains("could not apply"),
        "{}",
        stderr(&out)
    );
}

#[test]
fn sync_continues_a_list_conflict_when_git_editor_is_false() {
    let s = Sandbox::new();
    let (east_repo, _west) = joined(&s);
    assert_ok(&s.az_input("east", &east_repo, &["secrets", "set", "A_KEY"], "a"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let west = s.a3t_home("west");
    let note = "projects/app/docs/note.md";
    std::fs::create_dir_all(west.join("projects/app/docs")).unwrap();
    std::fs::write(west.join(note), "west\n").unwrap();
    std::fs::write(west.join("projects/app/secrets.txt"), "A_KEY\nB_KEY\n").unwrap();
    git(&west, &["add", "projects/app"]);
    git(&west, &["commit", "-q", "-m", "a3t: sync"]);
    let east = s.a3t_home("east");
    std::fs::write(east.join("projects/app/secrets.txt"), "A_KEY\nC_KEY\n").unwrap();
    git(&east, &["commit", "-q", "-am", "a3t: sync"]);
    git(&east, &["push", "-q", "origin", "HEAD"]);

    let out = s
        .command(env!("CARGO_BIN_EXE_ag"), "west", &s.root, &["sync"])
        .env("GIT_EDITOR", "false")
        .output()
        .unwrap();
    assert_ok(&out);
    assert_eq!(std::fs::read_to_string(west.join(note)).unwrap(), "west\n");
}

#[test]
fn approve_refuses_missing_or_wrong_fingerprint_and_leaves_tracking_refs_alone() {
    let s = Sandbox::new();
    let _east = s.machine("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let _west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));

    let east_vault = s.a3t_home("east").join("vault");
    let before_tracking = git(&east_vault, &["rev-parse", "refs/remotes/origin/main"]);

    let no_fp = s.az("east", &s.root, &["key", "approve", "west"]);
    assert!(!no_fp.status.success());
    assert!(
        stderr(&no_fp).contains("--fingerprint"),
        "{}",
        stderr(&no_fp)
    );

    let wrong = s.az(
        "east",
        &s.root,
        &["key", "approve", "west", "--fingerprint", "SHA256:wrong"],
    );
    assert!(!wrong.status.success());
    assert!(
        stderr(&wrong).contains("fingerprint mismatch"),
        "{}",
        stderr(&wrong)
    );
    assert!(!s.config_dir("east").join("approved_signers").exists());
    assert_eq!(
        git(&east_vault, &["rev-parse", "refs/remotes/origin/main"]),
        before_tracking
    );
}

#[test]
fn sync_refuses_an_incoming_merge_commit_in_the_vault() {
    let s = Sandbox::new();
    let (_east, _west) = joined(&s);
    let east_vault = s.a3t_home("east").join("vault");
    let base = git(&east_vault, &["rev-parse", "HEAD"]);
    let signing = s.config_dir("east").join("signing");
    let sign_cfg = [
        "-c",
        "gpg.format=ssh",
        "-c",
        &format!("user.signingkey={}", signing.display()),
        "-c",
        "commit.gpgsign=true",
    ];
    git(&east_vault, &["checkout", "-q", "-b", "side", &base]);
    write(&east_vault.join("global/A/1-east.value.age"), "a");
    git(&east_vault, &["add", "global"]);
    let mut args = sign_cfg.to_vec();
    args.extend(["commit", "-q", "-m", "side"]);
    git(&east_vault, &args);
    git(&east_vault, &["checkout", "-q", "main"]);
    write(&east_vault.join("global/B/1-east.value.age"), "b");
    git(&east_vault, &["add", "global"]);
    let mut args = sign_cfg.to_vec();
    args.extend(["commit", "-q", "-m", "main"]);
    git(&east_vault, &args);
    let mut args = sign_cfg.to_vec();
    args.extend(["merge", "--no-ff", "-q", "-m", "merge", "side"]);
    git(&east_vault, &args);
    git(&east_vault, &["push", "-q", "origin", "main"]);

    let out = s.az("west", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("merge commit"), "{}", stderr(&out));
}

#[test]
fn a_delete_on_one_mac_and_a_newer_set_on_the_other_keep_the_name_listed() {
    let s = Sandbox::new();
    let (east, west) = joined(&s);
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "TOKEN"], "v1"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &east, &["secrets", "delete", "TOKEN"]));
    std::thread::sleep(std::time::Duration::from_millis(20));
    assert_ok(&s.az_input("west", &west, &["secrets", "set", "TOKEN"], "v2"));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(run_print(&s, "east", &east, &[], "TOKEN"), "v2");
    assert_eq!(key_list(&s, "east"), "TOKEN\n");
    assert_eq!(key_list(&s, "west"), "TOKEN\n");
}

#[test]
fn a_store_with_no_vault_leaves_the_key_list_alone() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let store = s.remote("store.git");
    assert_ok(&s.az(
        "air",
        &s.root,
        &["setup", "--store-remote", &store, "--no-vault"],
    ));
    let air = s.repo("app-air", "[project]\nname = \"app\"\n");
    let _ = s.az("air", &air, &["secrets", "delete", "UNUSED"]);
    assert_ok(&s.az("air", &s.root, &["sync"]));
    assert_eq!(key_list(&s, "air"), "API_KEY\n");
    let doctor = stdout(&s.az("air", &air, &["doctor"]));
    assert!(!doctor.contains("secret names"), "{doctor}");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(key_list(&s, "east"), "API_KEY\n");
}

// A `git` in front of the real one that logs the arguments of each call.
fn logging_git(s: &Sandbox) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::os::unix::fs::PermissionsExt;
    let bin = s.root.join("logging-bin");
    let log = s.root.join("git-calls.log");
    write(
        &bin.join("git"),
        &format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{log}'\nexec '{real}' \"$@\"\n",
            log = log.display(),
            real = which("git").unwrap().display(),
        ),
    );
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    (bin, log)
}

// The logged calls that ran in `repo` and in no other folder.
fn calls_in(log: &Path, repo: &Path) -> Vec<String> {
    let prefix = format!("-C {} ", repo.display());
    std::fs::read_to_string(log)
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.strip_prefix(&prefix))
        .map(str::to_string)
        .collect()
}

// Two Macs that trust each other and a sync of east that settled every ref.
fn settled(s: &Sandbox) -> (std::path::PathBuf, std::path::PathBuf) {
    let (_east, _west) = joined(s);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let home = s.a3t_home("east");
    (home.join("vault"), home)
}

#[test]
fn a_sync_with_nothing_new_runs_few_git_commands_in_each_repo() {
    let s = Sandbox::new();
    let (vault, store) = settled(&s);
    let (bin, log) = logging_git(&s);
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    let out = cmd.output().unwrap();
    assert_ok(&out);
    assert!(stdout(&out).contains("vault: nothing new and in sync with origin/main"));
    let vault_calls = calls_in(&log, &vault);
    let store_calls = calls_in(&log, &store);
    assert!(vault_calls.len() <= 20, "{}", vault_calls.join("\n"));
    assert!(store_calls.len() <= 20, "{}", store_calls.join("\n"));
}

#[test]
fn a_sync_with_nothing_new_writes_a_missing_verified_tip() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    s.git(&vault, &["update-ref", "-d", "refs/a3t/verified/main"]);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(
        s.git(&vault, &["rev-parse", "refs/a3t/verified/main"]),
        s.git(&vault, &["rev-parse", "HEAD"])
    );
}

#[test]
fn a_verified_tip_outside_the_history_stops_a_sync_with_nothing_new() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    let orphan = s.git(&vault, &["commit-tree", "HEAD^{tree}", "-m", "orphan"]);
    s.git(&vault, &["update-ref", "refs/a3t/verified/main", &orphan]);
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("rewritten"), "{}", stderr(&out));
}

#[test]
fn a_sync_with_nothing_new_drops_an_approval_that_the_vault_settled() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    let approved = s.config_dir("east").join("approved_signers");
    let signer = std::fs::read_to_string(vault.join("signers/west")).unwrap();
    std::fs::write(&approved, &signer).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let left = std::fs::read_to_string(&approved).unwrap();
    assert!(left.trim().is_empty(), "{left}");
}

#[test]
fn an_unsigned_commit_put_on_the_branch_and_the_remote_by_hand_stops_the_sync() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    write(&vault.join("recipients/manual"), "age1pq1manual\n");
    s.git(&vault, &["add", "recipients/manual"]);
    s.git(&vault, &["commit", "-q", "-m", "manual"]);
    s.git(&vault, &["push", "-q", "origin", "HEAD"]);
    let before = s.git(&vault, &["rev-parse", "refs/a3t/verified/main"]);
    assert_ne!(before, s.git(&vault, &["rev-parse", "HEAD"]));
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("no trusted signature"),
        "{}",
        stderr(&out)
    );
    assert_eq!(
        s.git(&vault, &["rev-parse", "refs/a3t/verified/main"]),
        before
    );
}

#[test]
fn a_machine_with_no_signing_key_never_pushes_over_the_first_signer() {
    let s = Sandbox::new();
    s.setup("east");
    let _west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = s.root.join("vault.git");
    let signer = s.git(&remote, &["rev-parse", "refs/heads/main"]);
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ONE/1.age"), "one\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("ag key init"), "{}", stderr(&out));
    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), signer);
    assert_ok(&s.az("west", &s.root, &["sync"]));
}

// Every commit on the vault remote after `base` carries a good signature
// of a signer that the remote tip lists.
fn assert_signed_after(s: &Sandbox, base: &str) {
    let remote = s.root.join("vault.git");
    let mut signers = String::new();
    for path in s
        .git(&remote, &["ls-tree", "--name-only", "main", "signers/"])
        .lines()
    {
        signers.push_str(&s.git(&remote, &["show", &format!("main:{path}")]));
        signers.push('\n');
    }
    let file = s.root.join("allowed-signers");
    std::fs::write(&file, signers).unwrap();
    let config = format!("gpg.ssh.allowedSignersFile={}", file.display());
    let commits = s.git(&remote, &["rev-list", &format!("{base}..main")]);
    assert!(!commits.is_empty());
    for commit in commits.lines() {
        let out = git_command()
            .arg("-C")
            .arg(&remote)
            .args(["-c", &config, "verify-commit", commit])
            .env("GIT_CONFIG_GLOBAL", s.root.join("gitconfig"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{commit} has no good signature: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}

// East has no signing key and has not seen a signer yet. West's signed
// commit names the first signer. Returns west's commit.
fn first_signer_unseen_by_east(s: &Sandbox) -> String {
    s.setup("east");
    let _west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    s.git(&s.root.join("vault.git"), &["rev-parse", "refs/heads/main"])
}

#[test]
fn a_machine_with_no_signing_key_keeps_its_commit_here_until_it_has_a_key() {
    let s = Sandbox::new();
    let signer = first_signer_unseen_by_east(&s);
    let remote = s.root.join("vault.git");
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ONE/1.age"), "one\n");
    assert!(!s.az("east", &s.root, &["sync"]).status.success());

    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), signer);
    assert_eq!(git(&vault, &["rev-parse", "HEAD^"]), signer);
    assert_eq!(git(&vault, &["show", "HEAD:global/ONE/1.age"]), "one");
    assert_ok(&s.az("east", &s.root, &["key", "init"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(s.git(&remote, &["show", "main:global/ONE/1.age"]), "one");
    assert_signed_after(&s, &signer);
}

#[test]
fn a_signing_key_made_during_a_sync_signs_the_commit_before_it_leaves() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let signer = first_signer_unseen_by_east(&s);
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ONE/1.age"), "one\n");

    let bin = s.root.join("key-bin");
    let marker = s.root.join("key-once");
    std::fs::write(&marker, "").unwrap();
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\"/vault \"*\" fetch \"*) if [ -e '{marker}' ]; then rm '{marker}'; '{az}' key init >/dev/null 2>&1; fi;; esac\nexec '{real}' \"$@\"\n",
        marker = marker.display(),
        az = env!("CARGO_BIN_EXE_ag"),
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    let out = cmd.output().unwrap();
    assert!(!marker.exists(), "the key was never made");
    assert!(s.config_dir("east").join("signing").exists());

    assert_ok(&out);
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_signed_after(&s, &signer);
}

#[test]
fn an_unsigned_commit_below_the_tip_is_signed_before_it_leaves() {
    let s = Sandbox::new();
    let signer = first_signer_unseen_by_east(&s);
    let remote = s.root.join("vault.git");
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ONE/1.age"), "one\n");
    assert!(!s.az("east", &s.root, &["sync"]).status.success());
    write(&vault.join("global/TWO/1.age"), "two\n");
    git(&vault, &["add", "-f", "global"]);
    git(
        &vault,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "by hand"],
    );
    let range = format!("{signer}..HEAD");
    let made = git(&vault, &["log", "--reverse", "--format=%T %s", &range]);

    assert_ok(&s.az("east", &s.root, &["key", "init"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_signed_after(&s, &signer);
    let sent = s.git(
        &remote,
        &[
            "log",
            "--reverse",
            "--format=%T %s",
            &format!("{signer}..main"),
        ],
    );
    assert!(sent.starts_with(&made), "{made}\n---\n{sent}");
    assert_eq!(sent.lines().count(), made.lines().count() + 1, "{sent}");
}

#[test]
fn a_keyless_machine_that_deletes_the_signers_commits_nothing() {
    let s = Sandbox::new();
    let signer = first_signer_unseen_by_east(&s);
    let remote = s.root.join("vault.git");
    let vault = s.a3t_home("east").join("vault");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_eq!(git(&vault, &["rev-parse", "HEAD"]), signer);

    std::fs::remove_dir_all(vault.join("signers")).unwrap();
    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("ag key init"), "{}", stderr(&out));
    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), signer);
    assert_eq!(git(&vault, &["rev-parse", "HEAD"]), signer);
    assert_eq!(
        git(&vault, &["status", "--porcelain", "--", "signers"]),
        "D signers/west"
    );
}

#[test]
fn a_delete_made_without_a_signing_key_reaches_the_other_machine_after_key_init() {
    let s = Sandbox::new();
    s.setup("east");
    let east_repo = s.repo("app-east", "[project]\nname = \"app\"\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let west_repo = s.machine("west");
    assert_ok(&s.az_input("west", &west_repo, &["secrets", "set", "API_KEY"], SECRET));
    let ignore = s.a3t_home("west").join("vault/.gitignore");
    let mut rules = std::fs::read_to_string(&ignore).unwrap();
    rules.push_str("/projects/app/base/API_KEY/*.deleted\n");
    std::fs::write(&ignore, rules).unwrap();
    assert_ok(&s.az("west", &s.root, &["sync"]));
    std::thread::sleep(std::time::Duration::from_millis(20));

    assert_ok(&s.az("east", &east_repo, &["secrets", "delete", "API_KEY"]));
    assert!(!s.az("east", &s.root, &["sync"]).status.success());
    assert_ok(&s.az("east", &s.root, &["key", "init"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    approve(&s, "west", "east");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert!(
        run_print(&s, "west", &west_repo, &[], "API_KEY").is_empty(),
        "west still has API_KEY"
    );
}

#[test]
fn an_unsigned_commit_is_signed_before_it_makes_a_missing_remote_branch_again() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    let verified = s.git(&vault, &["rev-parse", "refs/a3t/verified/main"]);
    s.git(
        &s.root.join("vault.git"),
        &["update-ref", "-d", "refs/heads/main"],
    );
    write(&vault.join("global/ONE/1.age"), "one\n");
    s.git(&vault, &["add", "-f", "global/ONE/1.age"]);
    s.git(
        &vault,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "by hand"],
    );

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_signed_after(&s, &verified);
}

#[test]
fn an_unsigned_commit_after_the_first_signer_commit_is_signed_before_it_leaves() {
    let s = Sandbox::new();
    s.setup("east");
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ZERO/1.age"), "zero\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = s.root.join("vault.git");
    let before = s.git(&remote, &["rev-parse", "refs/heads/main"]);
    assert_ok(&s.az("east", &s.root, &["key", "init"]));
    let marker = s.root.join("refuse-once");
    std::fs::write(&marker, "").unwrap();
    install_pre_push(
        &vault,
        &format!(
            "#!/bin/sh\n[ -f '{m}' ] || exit 0\nrm '{m}'\nexit 1\n",
            m = marker.display()
        ),
    );
    assert!(!s.az("east", &s.root, &["sync"]).status.success());
    assert!(!marker.exists(), "the push was never refused");
    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), before);
    write(&vault.join("global/TWO/1.age"), "two\n");
    s.git(&vault, &["add", "-f", "global/TWO/1.age"]);
    s.git(
        &vault,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "by hand"],
    );

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_signed_after(&s, &before);
}

#[test]
fn a_pull_with_nothing_to_send_needs_no_public_signing_key() {
    let s = Sandbox::new();
    let (_vault, _store) = settled(&s);
    write(&s.a3t_home("west").join("vault/global/ONE/1.age"), "one\n");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    std::fs::remove_file(s.config_dir("east").join("signing.pub")).unwrap();

    assert_ok(&s.az("east", &s.root, &["sync"]));
}

#[test]
fn a_failed_read_of_the_signer_list_pushes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    let verified = s.git(&vault, &["rev-parse", "refs/a3t/verified/main"]);
    write(&vault.join("global/ONE/1.age"), "one\n");
    s.git(&vault, &["add", "-f", "global/ONE/1.age"]);
    s.git(
        &vault,
        &["-c", "commit.gpgsign=false", "commit", "-qm", "by hand"],
    );

    let bin = s.root.join("broken-bin");
    let script = format!(
        "#!/bin/sh\ncase \" $* \" in *\"/vault \"*\" ls-tree \"*\" signers/ \"*) echo 'fatal: broken' >&2; exit 128;; esac\nexec '{real}' \"$@\"\n",
        real = which("git").unwrap().display(),
    );
    write(&bin.join("git"), &script);
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &s.root, &["sync"]);
    cmd.env("PATH", path_with(&bin));
    let out = cmd.output().unwrap();
    assert_eq!(
        s.git(&s.root.join("vault.git"), &["rev-parse", "refs/heads/main"]),
        verified
    );
    assert!(!out.status.success(), "{}", stdout(&out));

    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_signed_after(&s, &verified);
}

#[test]
fn a_vault_stays_signed_after_its_last_signer_is_removed() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    std::fs::remove_dir_all(vault.join("signers")).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let remote = s.root.join("vault.git");
    let removed = s.git(&remote, &["rev-parse", "refs/heads/main"]);
    for half in ["signing", "signing.pub"] {
        std::fs::remove_file(s.config_dir("east").join(half)).unwrap();
    }

    write(&vault.join("global/ONE/1.age"), "one\n");
    let out = s.az("east", &s.root, &["sync"]);
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("ag key init"), "{}", stderr(&out));
    assert_eq!(s.git(&remote, &["rev-parse", "refs/heads/main"]), removed);
    assert_eq!(git(&vault, &["rev-parse", "HEAD"]), removed);
}

#[test]
fn a_merge_with_a_parent_under_signing_is_never_pushed() {
    let s = Sandbox::new();
    let (vault, _store) = settled(&s);
    std::fs::remove_dir_all(vault.join("signers")).unwrap();
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let removed = s.git(&vault, &["rev-parse", "refs/a3t/verified/main"]);
    let empty = s.git(&vault, &["hash-object", "-w", "-t", "tree", "/dev/null"]);
    let unsigned = s.git(&vault, &["commit-tree", &empty, "-m", "before any signer"]);
    let tree = format!("{removed}^{{tree}}");
    let merge = s.git(
        &vault,
        &[
            "commit-tree",
            &tree,
            "-p",
            &unsigned,
            "-p",
            &removed,
            "-m",
            "merge",
        ],
    );
    s.git(&vault, &["update-ref", "refs/heads/main", &merge]);
    let remote = s.root.join("vault.git");
    s.git(&remote, &["update-ref", "-d", "refs/heads/main"]);

    let out = s.az("east", &s.root, &["sync"]);
    assert_eq!(s.git(&remote, &["for-each-ref", "refs/heads/main"]), "");
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("merge commit"), "{}", stderr(&out));
}

#[test]
fn a_deleted_file_named_signers_leaves_a_vault_unsigned() {
    let s = Sandbox::new();
    s.setup("east");
    let vault = s.a3t_home("east").join("vault");
    write(&vault.join("global/ZERO/1.age"), "zero\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    write(&vault.join("signers"), "a file, not the folder\n");
    s.git(&vault, &["add", "signers"]);
    s.git(&vault, &["commit", "-qm", "a file named signers"]);
    s.git(&vault, &["rm", "-q", "signers"]);
    s.git(&vault, &["commit", "-qm", "the file is gone"]);

    write(&vault.join("global/ONE/1.age"), "one\n");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = s.root.join("vault.git");
    assert_eq!(s.git(&remote, &["show", "main:global/ONE/1.age"]), "one");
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
    let east = s.machine("east");
    std::fs::write(
        east.join("az.toml"),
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

#[test]
fn import_stores_what_python_dotenv_reads_and_proves_each_value() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let file = s.root.join("myapp.env");
    std::fs::write(&file, DOTENV).unwrap();
    let path = file.to_str().unwrap();

    let out = s.az("east", &east, &["secrets", "import", path]);
    assert_ok(&out);
    assert_no_value(&out);
    assert!(
        stdout(&out).contains("read 19, skipped 1, set 19, unchanged 0, proven 19"),
        "{}",
        stdout(&out)
    );
    for (name, value) in DOTENV_VALUES {
        assert_eq!(run_print(&s, "east", &east, &[], name), value, "{name}");
    }

    let again = s.az("east", &east, &["secrets", "import", path]);
    assert_ok(&again);
    assert!(
        stdout(&again).contains("set 0, unchanged 19, proven 19"),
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
    assert!(
        s.a3t_home("east")
            .join("vault/projects/app/staging/ALPHA_LAST")
            .is_dir()
    );
    assert_ok(&s.az("east", &east, &["secrets", "import", path, "--global"]));
    assert!(s.a3t_home("east").join("vault/global/ALPHA_LAST").is_dir());
}

#[test]
fn import_check_compares_and_writes_nothing() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let file = s.root.join("myapp.env");
    std::fs::write(&file, DOTENV).unwrap();
    let path = file.to_str().unwrap();
    let project = s.a3t_home("east").join("vault/projects/app");

    let fresh = s.az("east", &east, &["secrets", "import", path, "--check"]);
    assert_eq!(fresh.status.code(), Some(1), "{}", stderr(&fresh));
    assert_no_value(&fresh);
    assert!(stdout(&fresh).contains("differ 19"), "{}", stdout(&fresh));
    assert!(!project.exists());

    assert_ok(&s.az("east", &east, &["secrets", "import", path]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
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
    assert_eq!(
        s.git(
            &s.a3t_home("east").join("vault"),
            &["status", "--porcelain"]
        ),
        ""
    );
    assert_eq!(
        run_print(&s, "east", &east, &[], "ALPHA_PLAIN"),
        "plain value"
    );
}

#[test]
fn import_refuses_a_file_that_would_change_a_value_in_silence() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let project = s.a3t_home("east").join("vault/projects/app");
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
        assert!(!project.exists(), "{text}");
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
    let east = s.machine("east");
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
    let east = s.machine("east");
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
    let east = s.machine("east");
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
    let east = s.machine("east");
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
fn an_unsigned_commit_after_the_first_signer_is_refused_before_pull_without_a_key() {
    let s = Sandbox::new();
    s.setup("east");
    let _west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));

    // An unsigned commit lands on the remote after west's first signer commit.
    let west_vault = s.a3t_home("west").join("vault");
    write(&west_vault.join("global/EVIL/1.age"), "evil\n");
    git(&west_vault, &["add", "-f", "global"]);
    git(
        &west_vault,
        &[
            "-c",
            "commit.gpgsign=false",
            "commit",
            "-qm",
            "unsigned-after-signer",
        ],
    );
    git(&west_vault, &["push", "-q", "origin", "HEAD"]);

    let out = s.az("east", &s.root, &["sync"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        stderr(&out).contains("no trusted signature"),
        "{}",
        stderr(&out)
    );
    let east_vault = s.a3t_home("east").join("vault");
    let log = git(&east_vault, &["log", "--format=%s"]);
    assert!(!log.contains("unsigned-after-signer"), "{log}");
}

#[test]
fn secrets_set_strips_crlf_and_rejects_empty_crlf_input() {
    let s = Sandbox::new();
    let east = s.machine("east");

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

#[test]
fn recovery_does_not_wedge_when_vault_or_store_fails() {
    let s = Sandbox::new();
    let east = s.machine("east");
    let vault = s.a3t_home("east").join("vault");
    let recovery_file = s.root.join("recovery-key");

    // Case 1: vault recipients fail to parse; recovery storage must stay untouched.
    let broken = vault.join("recipients/broken");
    write(&broken, "not-a-valid-age-recipient\n");
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "east",
        &east,
        &["key", "recovery"],
    );
    cmd.env("A3T_RECOVERY_FILE", &recovery_file);
    let out = cmd.output().unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        !recovery_file.exists(),
        "recovery storage must not be written when vault validation fails"
    );
    assert!(
        !vault.join("recipients/recovery").exists(),
        "recipient slot must be cleaned up on failure"
    );
    std::fs::remove_file(&broken).unwrap();

    // Case 2: recovery storage fails; recipient slot must be cleaned up.
    let bad_path = s.root.join("missing-dir/recovery-key");
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "east",
        &east,
        &["key", "recovery"],
    );
    cmd.env("A3T_RECOVERY_FILE", &bad_path);
    let out = cmd.output().unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(
        !vault.join("recipients/recovery").exists(),
        "recipient slot must be cleaned up when recovery storage fails"
    );

    // Retry with valid vault and valid recovery target now succeeds cleanly.
    let mut cmd = s.command(
        env!("CARGO_BIN_EXE_ag"),
        "east",
        &east,
        &["key", "recovery"],
    );
    cmd.env("A3T_RECOVERY_FILE", &recovery_file);
    assert_ok(&cmd.output().unwrap());
    assert!(recovery_file.exists());
    assert!(vault.join("recipients/recovery").exists());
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

#[test]
fn key_init_moves_a_key_file_into_the_keychain() {
    let s = Sandbox::new();
    s.setup("east");
    let key = new_age_key();
    let file = write_key_file(&s, "east", &key);

    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(doctor.contains("machine key: a file at"), "{doctor}");
    assert!(doctor.contains("Run `ag key init` to move it"), "{doctor}");

    let out = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("key moved from"), "{}", stdout(&out));
    assert!(!file.exists(), "the key file must be gone after the move");
    let stored = std::fs::read_to_string(s.identity_file("east")).unwrap();
    assert_eq!(stored.trim(), key);
    let recipient = s.a3t_home("east").join("vault/recipients/east");
    let public = age::pq::Identity::from_str(&key).unwrap().to_public();
    assert_eq!(
        std::fs::read_to_string(recipient).unwrap().trim(),
        public.to_string()
    );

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

#[test]
fn the_first_command_that_needs_the_key_moves_a_key_file() {
    let s = Sandbox::new();
    let east = s.machine("east");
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
    let east = s.machine("east");
    let slot = s.identity_file("east");
    std::fs::remove_file(&slot).unwrap();
    let made = std::process::Command::new("mkfifo")
        .arg(&slot)
        .status()
        .unwrap();
    assert!(made.success());

    let mut cmd = s.command(env!("CARGO_BIN_EXE_ag"), "east", &east, &["doctor"]);
    cmd.env("A3T_KEYCHAIN_WAIT_MS", "300")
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
    assert!(doctor.starts_with("home: "), "{doctor}");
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
    let east = s.machine("east");
    let stored = std::fs::read_to_string(s.identity_file("east")).unwrap();
    let other = new_age_key();
    let file = write_key_file(&s, "east", &other);

    let out = s.az("east", &s.root, &["key", "init"]);
    assert!(!out.status.success(), "{}", stdout(&out));
    let said = format!("{}{}", stdout(&out), stderr(&out));
    assert!(said.contains("hold different keys"), "{said}");
    assert!(
        !said.contains(&other) && !said.contains(stored.trim()),
        "{said}"
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap().trim(), other);
    assert_eq!(
        std::fs::read_to_string(s.identity_file("east")).unwrap(),
        stored
    );

    let doctor = stdout(&s.az("east", &east, &["doctor"]));
    assert!(doctor.contains("a different key is a file at"), "{doctor}");
}

#[test]
fn key_init_removes_a_file_that_repeats_the_keychain_key() {
    let s = Sandbox::new();
    s.machine("east");
    let stored = std::fs::read_to_string(s.identity_file("east")).unwrap();
    let file = write_key_file(&s, "east", stored.trim());
    let doctor = stdout(&s.az("east", &s.root, &["doctor"]));
    assert!(
        doctor.contains("the same key is still a file at"),
        "{doctor}"
    );

    let out = s.az("east", &s.root, &["key", "init"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("already holds the same key"),
        "{}",
        stdout(&out)
    );
    assert!(!file.exists());
}

// The real keychain is never touched by a test, so this case runs only where
// there is none.
#[cfg(not(target_os = "macos"))]
#[test]
fn without_a_keychain_the_machine_key_stays_a_file() {
    let s = Sandbox::new();
    s.setup("east");
    let bin = env!("CARGO_BIN_EXE_ag");
    let no_keychain = |args: &[&str]| {
        let mut cmd = s.command(bin, "east", &s.root, args);
        cmd.env_remove("A3T_IDENTITY_KEYCHAIN_FILE");
        cmd.output().unwrap()
    };

    let out = no_keychain(&["key", "init"]);
    assert_ok(&out);
    assert!(stdout(&out).contains("key created at"), "{}", stdout(&out));
    assert!(s.config_dir("east").join("identity").is_file());
    assert!(!s.identity_file("east").exists());

    let doctor = stdout(&no_keychain(&["doctor"]));
    assert!(doctor.contains("as there is no keychain here"), "{doctor}");
}

#[test]
fn an_unreadable_keychain_falls_back_to_a_key_file_that_is_still_there() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    let slot = s.identity_file("east");
    let key = std::fs::read_to_string(&slot).unwrap();
    std::fs::remove_file(&slot).unwrap();
    write_key_file(&s, "east", key.trim());
    // A folder in place of the stand-in makes every read of it fail, as a
    // locked keychain does.
    std::fs::create_dir(&slot).unwrap();

    assert_eq!(run_print(&s, "east", &east, &[], "API_KEY"), SECRET);
    let doctor = stdout(&s.az("east", &east, &["doctor"]));
    assert!(doctor.contains("Commands use the file at"), "{doctor}");
}

#[test]
fn setting_a_secret_sends_that_secret_and_only_that_secret() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    // A change made by hand in the vault waits for a full sync.
    write(
        &s.a3t_home("east")
            .join("vault/global/WAITING/20261203T000000.000Z-east.value.age"),
        "cipher\n",
    );
    let out = s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("vault: committed"),
        "{}",
        stdout(&out)
    );
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("/API_KEY/"), "{remote}");
    assert!(!remote.contains("WAITING"), "{remote}");

    // Another machine sees it after its own sync, with no sync on east.
    let west = s.machine("west");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    approve(&s, "east", "west");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("WAITING"), "{remote}");
    assert_ok(&s.az("west", &s.root, &["sync"]));
    let listed = s.az("west", &west, &["secrets", "list"]);
    assert!(stdout(&listed).contains("API_KEY"), "{}", stdout(&listed));
}

#[test]
fn a_secret_that_cannot_be_sent_stays_and_the_next_sync_sends_it() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let vault = s.a3t_home("east").join("vault");
    s.git(&vault, &["remote", "set-url", "origin", "../missing.git"]);
    let out = s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("vault: not sent yet"),
        "{}",
        stdout(&out)
    );
    assert!(stdout(&out).contains("API_KEY set"), "{}", stdout(&out));
    s.git(
        &vault,
        &["remote", "set-url", "origin", &s.remote("vault.git")],
    );
    assert_ok(&s.az("east", &s.root, &["sync"]));
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains("/API_KEY/"), "{remote}");
}

#[test]
fn deleting_a_secret_sends_the_delete() {
    let s = Sandbox::new();
    let east = s.machine("east");
    assert_ok(&s.az_input("east", &east, &["secrets", "set", "API_KEY"], SECRET));
    let out = s.az("east", &east, &["secrets", "delete", "API_KEY"]);
    assert_ok(&out);
    let remote = git(
        &s.root.join("vault.git"),
        &["ls-tree", "-r", "--name-only", "main"],
    );
    assert!(remote.contains(".deleted"), "{remote}");
}

// The project of `s.machine`, with its project file under the current name.
fn ag_project(repo: &Path, toml: &str) {
    let _ = std::fs::remove_file(repo.join("az.toml"));
    std::fs::write(repo.join("ag.toml"), toml).unwrap();
}

fn store_settings(s: &Sandbox, machine: &str) -> String {
    std::fs::read_to_string(s.a3t_home(machine).join("user/settings.toml")).unwrap_or_default()
}

#[test]
fn allow_keeps_the_list_in_the_store_and_out_of_the_repo() {
    let s = Sandbox::new();
    let east = s.machine("east");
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

    assert_ok(&s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]));
    assert_ok(&s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]));
    assert_eq!(
        std::fs::read_to_string(east.join("ag.toml")).unwrap(),
        "[project]\nname = \"app\"\n"
    );
    assert_eq!(git_env(&s.root, &east, &["status", "--porcelain"]), before);
    let settings = store_settings(&s, "east");
    assert!(settings.contains("[secrets.allow]"), "{settings}");
    assert_eq!(settings.matches("SHARED_TOKEN").count(), 1, "{settings}");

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
    assert!(!store_settings(&s, "east").contains("MISSING_TOKEN"));

    assert_ok(&s.az("east", &east, &["secrets", "disallow", "SHARED_TOKEN"]));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "");
    assert!(!store_settings(&s, "east").contains("SHARED_TOKEN"));
}

#[test]
fn an_allowed_global_reaches_the_other_mac_with_the_store() {
    let s = Sandbox::new();
    let (east, west) = joined(&s);
    ag_project(&east, "[project]\nname = \"app\"\n");
    ag_project(&west, "[project]\nname = \"app\"\n");
    assert_ok(&s.az_input(
        "east",
        &east,
        &["secrets", "set", "SHARED_TOKEN", "--global"],
        "shared",
    ));
    assert_ok(&s.az("east", &east, &["secrets", "allow", "SHARED_TOKEN"]));
    assert_ok(&s.az("east", &s.root, &["sync"]));
    assert_ok(&s.az("west", &s.root, &["sync"]));
    assert_eq!(run_print(&s, "west", &west, &[], "SHARED_TOKEN"), "shared");
}

#[test]
fn a_list_in_the_project_file_still_works_and_warns() {
    let s = Sandbox::new();
    let east = s.machine("east");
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

    // Also on the store list: taking it off there still leaves the file.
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
    assert!(!store_settings(&s, "east").contains("SHARED_TOKEN"));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "shared");
}

#[test]
fn migrate_moves_the_list_to_the_store_and_keeps_the_rest_of_the_file() {
    let s = Sandbox::new();
    let east = s.machine("east");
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
    assert!(!store_settings(&s, "east").contains("SHARED_TOKEN"));

    assert_ok(&s.az("east", &east, &["migrate", "--yes"]));
    assert_eq!(
        std::fs::read_to_string(east.join("ag.toml")).unwrap(),
        "# the project of the app\n[project]\nname = \"app\"\n\n[workflow]\nbranch = \"pr\" # land by PR\n"
    );
    let settings = store_settings(&s, "east");
    assert!(
        settings.contains("OTHER_GLOBAL") && settings.contains("SHARED_TOKEN"),
        "{settings}"
    );
    let out = s.az("east", &east, &["secrets", "run", "--", "true"]);
    assert_ok(&out);
    assert!(!stderr(&out).contains("ag migrate"), "{}", stderr(&out));
    assert_eq!(run_print(&s, "east", &east, &[], "OTHER_GLOBAL"), "shared");
}

#[test]
fn migrate_renames_a_former_project_file_and_then_moves_its_list() {
    let s = Sandbox::new();
    let east = s.machine("east");
    std::fs::write(
        east.join("az.toml"),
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
    assert!(!east.join("az.toml").exists());
    assert_eq!(
        std::fs::read_to_string(east.join("ag.toml")).unwrap(),
        "[project]\nname = \"app\"\n"
    );
    assert!(store_settings(&s, "east").contains("SHARED_TOKEN"));
    assert_eq!(run_print(&s, "east", &east, &[], "SHARED_TOKEN"), "shared");
}
