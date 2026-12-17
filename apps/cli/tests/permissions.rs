mod common;

use common::*;
use serde_json::Value;
use std::path::{Path, PathBuf};

fn user_file(s: &Sandbox, path: &str) -> PathBuf {
    s.root.join("home").join(path)
}

fn json(path: &Path) -> Value {
    serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
}

fn list(settings: &Value, key: &str) -> Vec<String> {
    settings["permissions"][key]
        .as_array()
        .unwrap_or(&Vec::new())
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

fn store_root(s: &Sandbox) -> String {
    s.cache_home("alpha").display().to_string()
}

// Codex may write the folders that agents work in, never the vault.
fn store_roots(s: &Sandbox) -> Vec<String> {
    ["projects", "user", "skills", "memory"]
        .iter()
        .map(|f| s.cache_home("alpha").join(f).display().to_string())
        .collect()
}

// A server whose global rules are "# Rules\n", and the machine alpha that
// uses it. The rules link to this machine's copy of them, which the
// install fetches: the path this returns.
fn rules_server(s: &Sandbox) -> (TestServer, PathBuf) {
    let server = s.server_seeded(|data| write(&data.join("user/AGENTS.md"), "# Rules\n"));
    s.connect(&server, "alpha");
    s.cache("alpha");
    let source = s.root.join("home/ag-alpha/mirror/user/AGENTS.md");
    (server, source)
}

fn writable_roots(path: &Path) -> Vec<String> {
    let table: toml::Table = std::fs::read_to_string(path).unwrap().parse().unwrap();
    table["sandbox_workspace_write"]["writable_roots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect()
}

#[test]
fn install_claude_adds_the_entries_and_keeps_the_owners_rules() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".claude/settings.json");
    write(
        &file,
        "{\n  \"permissions\": {\n    \"allow\": [\"Bash(just:*)\"],\n    \"deny\": [\"Read(~/.ssh/**)\"]\n  },\n  \"theme\": \"auto\"\n}\n",
    );

    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions"],
    );
    assert_ok(&out);
    let settings = json(&file);
    let allow = list(&settings, "allow");
    for entry in [
        "Bash(just:*)",
        "Bash(az *)",
        "Bash(a3t *)",
        "Read(~/store-alpha/**)",
        "Edit(~/store-alpha/**)",
    ] {
        assert!(allow.contains(&entry.to_string()), "{entry}: {allow:?}");
    }
    assert_eq!(allow[0], "Bash(just:*)");
    let ask = list(&settings, "ask");
    for bin in ["az", "a3t"] {
        for verb in ["set", "delete", "rotate", "import", "use"] {
            let entry = format!("Bash({bin} secrets {verb} *)");
            assert!(ask.contains(&entry), "{entry}: {ask:?}");
        }
    }
    let deny = list(&settings, "deny");
    assert!(deny.contains(&"Read(~/.ssh/**)".to_string()), "{deny:?}");
    assert!(
        deny.contains(&"Edit(~/store-alpha/vault/**)".to_string()),
        "{deny:?}"
    );
    assert_eq!(
        list(&settings, "additionalDirectories"),
        vec!["~/store-alpha".to_string()]
    );
    assert_eq!(settings["theme"], "auto");
    assert!(
        settings["hooks"]["PreToolUse"].is_array(),
        "the hooks are written too"
    );
}

#[test]
fn install_twice_changes_nothing_the_second_time() {
    let s = Sandbox::new();
    s.cache("alpha");
    let args = ["hooks", "install", "--all", "--permissions"];
    assert_ok(&s.az("alpha", &s.root, &args));
    let files = [
        ".claude/settings.json",
        ".codex/config.toml",
        ".codex/rules/a3t.rules",
        ".codex/hooks.json",
    ];
    let first: Vec<String> = files
        .iter()
        .map(|f| std::fs::read_to_string(user_file(&s, f)).unwrap())
        .collect();

    let out = s.az("alpha", &s.root, &args);
    assert_ok(&out);
    for (f, before) in files.iter().zip(&first) {
        assert_eq!(
            &std::fs::read_to_string(user_file(&s, f)).unwrap(),
            before,
            "{f}"
        );
    }
    let report = stdout(&out);
    assert!(
        report.contains("claude: permission rules already present"),
        "{report}"
    );
    assert!(
        report.contains("codex: permission rules already present"),
        "{report}"
    );
}

#[test]
fn install_refuses_a_settings_file_that_is_not_json_and_writes_nothing() {
    let s = Sandbox::new();
    s.cache("alpha");
    for (agent, path, text) in [
        ("claude", ".claude/settings.json", "{ not json"),
        ("claude", ".claude/settings.json", "{\"permissions\": []}"),
        (
            "claude",
            ".claude/settings.json",
            "{\"permissions\": {\"allow\": \"Bash\"}}",
        ),
        ("codex", ".codex/config.toml", "model = "),
        (
            "codex",
            ".codex/config.toml",
            "sandbox_workspace_write = { network_access = true }\n",
        ),
    ] {
        let file = user_file(&s, path);
        write(&file, text);
        let out = s.az(
            "alpha",
            &s.root,
            &["hooks", "install", agent, "--permissions"],
        );
        assert!(!out.status.success(), "{text}");
        assert!(stderr(&out).contains(path), "{}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
        assert!(
            std::fs::symlink_metadata(user_file(&s, ".codex/hooks.json")).is_err(),
            "{text}: no hook entries after a refusal"
        );
        assert!(
            std::fs::symlink_metadata(user_file(&s, ".codex/rules/a3t.rules")).is_err(),
            "{text}"
        );
        std::fs::remove_file(&file).unwrap();
    }
}

#[test]
fn install_codex_adds_the_root_to_an_existing_sandbox_table_and_keeps_comments() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    let before = "# my settings\nmodel = \"x\"\n\n[sandbox_workspace_write]\n# reach the network\nnetwork_access = true\n\n[features]\nmemories = true\n";
    write(&file, before);

    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let after = std::fs::read_to_string(&file).unwrap();
    let mut rest = after.as_str();
    for line in before.lines().filter(|l| !l.is_empty()) {
        let at = rest
            .find(line)
            .unwrap_or_else(|| panic!("lost or moved: {line}\n{after}"));
        rest = &rest[at + line.len()..];
    }
    assert_eq!(writable_roots(&file), store_roots(&s));
    let table_at = after.find("[sandbox_workspace_write]").unwrap();
    let root_at = after.find("writable_roots").unwrap();
    assert!(
        table_at < root_at && root_at < after.find("[features]").unwrap(),
        "{after}"
    );

    write(
        &file,
        "[sandbox_workspace_write]\nwritable_roots = [\n  \"/opt/data\", # shared\n]\nnetwork_access = true\n",
    );
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    assert_eq!(
        writable_roots(&file),
        [store_roots(&s), vec!["/opt/data".to_string()]].concat()
    );
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(after.contains("network_access = true"), "{after}");
    assert!(after.contains("\"/opt/data\", # shared"), "{after}");
}

#[test]
fn install_codex_keeps_crlf_and_a_missing_last_newline() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    write(
        &file,
        "model = \"x\"\r\n\r\n[sandbox_workspace_write]\r\nnetwork_access = true",
    );
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let after = std::fs::read_to_string(&file).unwrap();
    assert_eq!(
        after.matches('\n').count(),
        after.matches("\r\n").count(),
        "{after:?}"
    );
    assert!(!after.ends_with('\n'), "{after:?}");
    assert_eq!(writable_roots(&file), store_roots(&s));
}

#[test]
fn install_codex_skips_a_header_inside_a_string() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    let before = "notes = \"\"\"\n[sandbox_workspace_write]\n\"\"\"\n\n[sandbox_workspace_write]\nnetwork_access = true\n";
    write(&file, before);
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let table: toml::Table = std::fs::read_to_string(&file).unwrap().parse().unwrap();
    assert_eq!(table["notes"].as_str(), Some("[sandbox_workspace_write]\n"));
    assert_eq!(writable_roots(&file), store_roots(&s));
}

#[test]
fn install_refuses_a_link_to_a_missing_file() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let target = s.root.join("dotfiles/missing.toml");
    std::os::unix::fs::symlink(&target, &file).unwrap();
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains(".codex/config.toml"),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_link(&file).unwrap(), target);
}

#[test]
fn a_refusal_in_any_agent_writes_nothing_for_any_agent() {
    let s = Sandbox::new();
    s.cache("alpha");
    let claude = user_file(&s, ".claude/settings.json");
    write(&claude, "{\"hooks\": []}");
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions"],
    );
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&claude).unwrap(), "{\"hooks\": []}");

    std::fs::remove_file(&claude).unwrap();
    write(&user_file(&s, ".codex/config.toml"), "model = ");
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "--all", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(
        std::fs::symlink_metadata(&claude).is_err(),
        "claude was written"
    );
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/hooks.json")).is_err());
}

#[test]
fn install_refuses_a_store_path_with_a_pattern_character() {
    let s = Sandbox::new();
    let store = s.root.join("home/st*re");
    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &s.root,
            &["hooks", "install", "claude", "--permissions"],
        )
        .env("AG_HOME", &store)
        .output()
        .unwrap();
    assert!(!out.status.success(), "{}", stdout(&out));
    assert!(stderr(&out).contains("st*re"), "{}", stderr(&out));
    assert!(std::fs::symlink_metadata(user_file(&s, ".claude/settings.json")).is_err());
}

#[test]
fn install_codex_adds_the_sandbox_table_when_it_is_missing() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    assert_eq!(writable_roots(&file), store_roots(&s));

    let before = "model = \"x\"\n\n[features]\nmemories = true\n";
    write(&file, before);
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(after.starts_with(before), "{after}");
    assert_eq!(writable_roots(&file), store_roots(&s));
}

#[test]
fn install_writes_through_a_linked_settings_file() {
    let s = Sandbox::new();
    s.cache("alpha");
    let real = s.root.join("dotfiles/claude-settings.json");
    write(&real, "{\"theme\": \"auto\"}\n");
    let file = user_file(&s, ".claude/settings.json");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(&real, &file).unwrap();

    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions"],
    ));
    assert_eq!(std::fs::read_link(&file).unwrap(), real);
    assert!(list(&json(&real), "allow").contains(&"Bash(az *)".to_string()));
}

#[test]
fn doctor_names_the_agent_whose_permissions_are_missing() {
    let s = Sandbox::new();
    s.cache("alpha");
    let before = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        before.contains(
            "claude permissions: missing store, az, secrets, run `ag hooks install claude --permissions`"
        ),
        "{before}"
    );
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions"],
    ));
    let after = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        after.contains("claude permissions: store, az, secrets"),
        "{after}"
    );
    assert!(
        after.contains(
            "codex permissions: missing store, az, run `ag hooks install codex --permissions`"
        ),
        "{after}"
    );
    assert!(!after.contains("grok permissions"), "{after}");
}

#[test]
fn hooks_install_without_a_flag_writes_no_permission_rules() {
    let s = Sandbox::new();
    s.cache("alpha");
    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "--all"]));
    let settings = json(&user_file(&s, ".claude/settings.json"));
    assert!(settings.get("permissions").is_none(), "{settings}");
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/config.toml")).is_err());
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/rules/a3t.rules")).is_err());

    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "grok", "--permissions"],
    );
    assert_ok(&out);
    assert!(
        stdout(&out).contains("grok: no permission rules for this agent yet"),
        "{}",
        stdout(&out)
    );
}

#[test]
fn hooks_install_with_rules_links_the_rules_as_rules_install_does() {
    let s = Sandbox::new();
    let (_server, source) = rules_server(&s);
    std::fs::create_dir_all(user_file(&s, ".codex")).unwrap();

    assert_ok(&s.az("alpha", &s.root, &["hooks", "install", "codex", "--rules"]));
    assert_eq!(
        std::fs::read_link(user_file(&s, ".codex/AGENTS.md")).unwrap(),
        source
    );
    assert!(user_file(&s, ".codex/hooks.json").exists());
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/config.toml")).is_err());
}

#[test]
fn install_codex_owns_its_rules_file_and_leaves_the_owners_file_alone() {
    let s = Sandbox::new();
    s.cache("alpha");
    let mine = user_file(&s, ".codex/rules/default.rules");
    let text = "prefix_rule(pattern=[\"git\", \"push\"], decision=\"allow\")\n";
    write(&mine, text);

    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    assert_eq!(std::fs::read_to_string(&mine).unwrap(), text);
    let file = user_file(&s, ".codex/rules/a3t.rules");
    let ours = std::fs::read_to_string(&file).unwrap();
    assert!(
        ours.contains("prefix_rule(pattern = [\"az\"], decision = \"allow\")"),
        "{ours}"
    );
    assert!(
        ours.contains(
            "prefix_rule(pattern = [\"az\", \"secrets\", [\"set\", \"delete\", \"rotate\", \"import\", \"use\"]], decision = \"prompt\")"
        ),
        "{ours}"
    );
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ours);

    write(&file, &format!("{ours}# a line by hand\n"));
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(doctor.contains("codex permissions: missing az"), "{doctor}");
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    assert_eq!(std::fs::read_to_string(&file).unwrap(), ours);

    write(
        &file,
        "prefix_rule(pattern=[\"rm\"], decision=\"forbidden\")\n",
    );
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("a3t.rules"), "{}", stderr(&out));
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        "prefix_rule(pattern=[\"rm\"], decision=\"forbidden\")\n"
    );
}

#[test]
fn a_rules_link_that_cannot_be_made_stops_every_write() {
    let s = Sandbox::new();
    let server = s.server();
    s.connect(&server, "alpha");
    s.cache("alpha");
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions", "--rules"],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("user/AGENTS.md"), "{}", stderr(&out));
    assert!(std::fs::symlink_metadata(user_file(&s, ".claude/settings.json")).is_err());
}

#[test]
fn two_names_for_one_file_are_judged_as_one_file() {
    let s = Sandbox::new();
    s.cache("alpha");
    let shared = s.root.join("dotfiles/shared");
    write(&shared, "");
    std::fs::create_dir_all(user_file(&s, ".codex")).unwrap();
    std::os::unix::fs::symlink(&shared, user_file(&s, ".codex/config.toml")).unwrap();
    std::os::unix::fs::symlink(&shared, user_file(&s, ".codex/hooks.json")).unwrap();
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    );
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "");
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/rules/a3t.rules")).is_err());
}

#[test]
fn a_pattern_character_above_the_home_folder_is_no_problem() {
    let s = Sandbox::new();
    let home = s.root.join("h[1]");
    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &s.root,
            &["hooks", "install", "claude", "--permissions"],
        )
        .env("HOME", &home)
        .env("AG_HOME", home.join("store"))
        .output()
        .unwrap();
    assert_ok(&out);
    let settings = json(&home.join(".claude/settings.json"));
    assert!(
        list(&settings, "allow").contains(&"Read(~/store/**)".to_string()),
        "{settings}"
    );
}

#[test]
fn install_codex_keeps_each_line_end_as_it_was() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    write(
        &file,
        "model = \"x\"\n\n[sandbox_workspace_write]\r\nnetwork_access = true\r\n",
    );
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(
        after.starts_with("model = \"x\"\n\n[sandbox_workspace_write]\r\nwritable_roots = ["),
        "{after:?}"
    );
    assert!(after.ends_with("network_access = true\r\n"), "{after:?}");
}

#[test]
fn a_rules_file_whose_first_line_only_starts_like_ours_is_the_owners() {
    let s = Sandbox::new();
    s.cache("alpha");
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let file = user_file(&s, ".codex/rules/a3t.rules");
    let head = std::fs::read_to_string(&file)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .to_string();
    let theirs = format!(
        "{head} Local copy only.\nprefix_rule(pattern=[\"git\", \"push\"], decision=\"forbidden\")\n"
    );
    write(&file, &theirs);
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    );
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), theirs);
}

#[test]
fn two_agents_that_share_a_folder_are_refused() {
    let s = Sandbox::new();
    s.cache("alpha");
    std::fs::create_dir_all(user_file(&s, ".codex")).unwrap();
    std::os::unix::fs::symlink(user_file(&s, ".codex"), user_file(&s, ".grok")).unwrap();
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "--all", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains("one file"), "{}", stderr(&out));
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/config.toml")).is_err());
    assert!(std::fs::symlink_metadata(user_file(&s, ".claude/settings.json")).is_err());
}

#[test]
fn settings_that_are_one_file_for_two_agents_are_refused() {
    let s = Sandbox::new();
    s.cache("alpha");
    let shared = s.root.join("dotfiles/hooks.json");
    write(&shared, "{}\n");
    for name in [".claude/settings.json", ".codex/hooks.json"] {
        let file = user_file(&s, name);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(&shared, &file).unwrap();
    }
    let out = s.az("alpha", &s.root, &["hooks", "install", "--all"]);
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&shared).unwrap(), "{}\n");
}

#[test]
fn settings_that_are_the_rules_link_are_refused() {
    let s = Sandbox::new();
    let (_server, _source) = rules_server(&s);
    let rules = user_file(&s, ".claude/CLAUDE.md");
    write(&rules, "");
    std::os::unix::fs::symlink(&rules, user_file(&s, ".claude/settings.json")).unwrap();
    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions", "--rules"],
    );
    assert!(!out.status.success());
    assert_eq!(std::fs::read_to_string(&rules).unwrap(), "");
    assert!(std::fs::symlink_metadata(user_file(&s, ".claude/CLAUDE.md.before-a3t")).is_err());
}

#[test]
fn a_new_sandbox_table_keeps_a_missing_last_newline() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    write(&file, "model = \"x\"");
    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    ));
    let after = std::fs::read_to_string(&file).unwrap();
    assert!(!after.ends_with('\n'), "{after:?}");
    assert_eq!(writable_roots(&file), store_roots(&s));
}

#[test]
fn doctor_warns_when_a_writable_root_reaches_the_vault() {
    let s = Sandbox::new();
    // The vault must exist for its path to resolve on macOS, where the temp
    // folder is behind a link.
    let store = s.cache("alpha");
    std::fs::create_dir_all(store.join("vault")).unwrap();
    let vault = store.join("vault").display().to_string();
    let parent = store.parent().unwrap().display().to_string();
    for root in [store_root(&s), vault, parent] {
        let file = user_file(&s, ".codex/config.toml");
        write(
            &file,
            &format!("[sandbox_workspace_write]\nwritable_roots = [\"{root}\"]\n"),
        );
        assert_ok(&s.az(
            "alpha",
            &s.root,
            &["hooks", "install", "codex", "--permissions"],
        ));
        let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
        assert!(
            doctor.contains(&format!(
                "codex permissions: writable_roots holds {root}, which reaches the vault. Remove it from"
            )),
            "{root}: {doctor}"
        );
    }
}

#[test]
fn a_link_to_a_missing_folder_stops_every_write() {
    let s = Sandbox::new();
    s.cache("alpha");
    let rules = user_file(&s, ".codex/rules");
    std::fs::create_dir_all(rules.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(s.root.join("dotfiles/missing"), &rules).unwrap();

    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "--all", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(stderr(&out).contains(".codex/rules"), "{}", stderr(&out));
    for path in [
        ".claude/settings.json",
        ".codex/config.toml",
        ".codex/hooks.json",
    ] {
        assert!(
            std::fs::symlink_metadata(user_file(&s, path)).is_err(),
            "{path} was written"
        );
    }
}

#[test]
fn codex_home_names_the_profile_that_install_and_doctor_use() {
    let s = Sandbox::new();
    let (_server, source) = rules_server(&s);
    let profile = s.root.join("profile");
    std::fs::create_dir_all(&profile).unwrap();
    let az = |args: &[&str]| {
        s.command(env!("CARGO_BIN_EXE_ag"), "alpha", &s.root, args)
            .env("CODEX_HOME", &profile)
            .output()
            .unwrap()
    };

    assert_ok(&az(&[
        "hooks",
        "install",
        "codex",
        "--permissions",
        "--rules",
    ]));
    assert_eq!(
        writable_roots(&profile.join("config.toml")),
        store_roots(&s)
    );
    assert!(profile.join("hooks.json").is_file());
    assert!(profile.join("rules/a3t.rules").is_file());
    assert_eq!(
        std::fs::read_link(profile.join("AGENTS.md")).unwrap(),
        source
    );
    assert!(
        std::fs::symlink_metadata(user_file(&s, ".codex")).is_err(),
        "the default profile was written"
    );
    let doctor = stdout(&az(&["doctor"]));
    assert!(doctor.contains("codex permissions: store, az"), "{doctor}");
}

#[test]
fn a_codex_permissions_profile_is_refused_and_named_by_doctor() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".codex/config.toml");
    let text = "default_permissions = \":workspace\"\n";
    write(&file, text);

    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("default_permissions"),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_to_string(&file).unwrap(), text);
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/hooks.json")).is_err());

    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains(
            "codex permissions: default_permissions selects a permissions profile, and Codex ignores writable_roots there"
        ),
        "{doctor}"
    );
}

#[test]
fn turned_off_hooks_stop_the_permissions_and_show_in_doctor() {
    for (agent, path, text, setting) in [
        (
            "claude",
            ".claude/settings.json",
            "{\"disableAllHooks\": true}\n",
            "disableAllHooks",
        ),
        (
            "codex",
            ".codex/config.toml",
            "[features]\nhooks = false\n",
            "features.hooks",
        ),
        (
            "codex",
            ".codex/config.toml",
            "[features]\ncodex_hooks = false\n",
            "features.hooks",
        ),
    ] {
        let s = Sandbox::new();
        s.cache("alpha");
        let file = user_file(&s, path);
        write(&file, text);

        let out = s.az(
            "alpha",
            &s.root,
            &["hooks", "install", agent, "--permissions"],
        );
        assert!(!out.status.success(), "{agent}");
        assert!(stderr(&out).contains(setting), "{}", stderr(&out));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), text);

        let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
        assert!(
            doctor.contains(&format!(
                "{agent} hooks: turned off by {setting} in {}",
                file.display()
            )),
            "{doctor}"
        );
    }
}

#[test]
fn claude_config_dir_names_the_profile_that_install_and_doctor_use() {
    let s = Sandbox::new();
    let (_server, source) = rules_server(&s);
    let profile = s.root.join("claude-work");
    std::fs::create_dir_all(&profile).unwrap();
    let az = |args: &[&str]| {
        s.command(env!("CARGO_BIN_EXE_ag"), "alpha", &s.root, args)
            .env("CLAUDE_CONFIG_DIR", &profile)
            .output()
            .unwrap()
    };

    assert_ok(&az(&[
        "hooks",
        "install",
        "claude",
        "--permissions",
        "--rules",
    ]));
    let settings = json(&profile.join("settings.json"));
    assert!(
        list(&settings, "allow").contains(&"Bash(az *)".to_string()),
        "{settings}"
    );
    assert_eq!(
        std::fs::read_link(profile.join("CLAUDE.md")).unwrap(),
        source
    );
    assert!(
        std::fs::symlink_metadata(user_file(&s, ".claude")).is_err(),
        "the default profile was written"
    );
    let doctor = stdout(&az(&["doctor"]));
    assert!(
        doctor.contains("claude permissions: store, az, secrets"),
        "{doctor}"
    );
    assert!(doctor.contains("claude hooks: "), "{doctor}");
    assert!(!doctor.contains("claude hooks: none"), "{doctor}");
}

#[test]
fn a_store_folder_that_links_into_the_vault_is_refused() {
    let s = Sandbox::new();
    let store = s.cache("alpha");
    std::fs::create_dir_all(store.join("vault")).unwrap();
    let skills = store.join("skills");
    if skills.exists() {
        std::fs::remove_dir_all(&skills).unwrap();
    }
    std::os::unix::fs::symlink(store.join("vault"), &skills).unwrap();

    let out = s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "codex", "--permissions"],
    );
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("reaches the vault"),
        "{}",
        stderr(&out)
    );
    assert!(std::fs::symlink_metadata(user_file(&s, ".codex/config.toml")).is_err());
}

#[test]
fn a_rules_link_onto_its_own_source_is_refused() {
    let s = Sandbox::new();
    let (_server, source) = rules_server(&s);
    let user = source.parent().unwrap().to_path_buf();
    // The install fetches the rules before it links them; the folder is
    // there before, as an agent's own folder would be.
    write(&source, "# Rules\n");

    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "alpha",
            &s.root,
            &["hooks", "install", "codex", "--rules"],
        )
        .env("CODEX_HOME", &user)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("is the rules file itself"),
        "{}",
        stderr(&out)
    );
    assert_eq!(std::fs::read_to_string(&source).unwrap(), "# Rules\n");
    assert!(std::fs::symlink_metadata(user.join("AGENTS.md.before-a3t")).is_err());
}

#[test]
fn doctor_guides_the_owner_to_trust_the_codex_hooks() {
    let s = Sandbox::new();
    s.cache("alpha");
    let out = s.az("alpha", &s.root, &["hooks", "install", "codex"]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains("run /hooks in Codex and trust the ag hooks"),
        "{}",
        stdout(&out)
    );
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains(
            "codex hooks: not trusted yet: session-start, stop, guard. Run /hooks in Codex and trust them, they do not run until then"
        ),
        "{doctor}"
    );

    let hooks = user_file(&s, ".codex/hooks.json");
    let mut config = String::new();
    for event in ["session_start", "stop", "pre_tool_use"] {
        config.push_str(&format!(
            "[hooks.state.\"{}:{event}:0:0\"]\ntrusted_hash = \"sha256:00\"\n",
            hooks.display()
        ));
    }
    write(&user_file(&s, ".codex/config.toml"), &config);
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(!doctor.contains("not trusted yet"), "{doctor}");
    assert!(
        doctor.contains("codex hooks: session-start, stop, guard"),
        "{doctor}"
    );
}

#[test]
fn install_claude_emits_exact_ask_rules_for_zero_arg_secret_rotate() {
    let s = Sandbox::new();
    s.cache("alpha");
    let file = user_file(&s, ".claude/settings.json");

    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions"],
    ));
    let ask = list(&json(&file), "ask");
    for bin in ["az", "a3t"] {
        assert!(
            ask.contains(&format!("Bash({bin} secrets rotate)")),
            "missing exact rotate ask rule for {bin}: {ask:?}"
        );
        assert!(
            ask.contains(&format!("Bash({bin} secrets rotate *)")),
            "missing wildcard rotate ask rule for {bin}: {ask:?}"
        );
    }

    // Removing the exact rotate rule while keeping the wildcard rule must be flagged by doctor.
    let mut settings = json(&file);
    settings["permissions"]["ask"]
        .as_array_mut()
        .unwrap()
        .retain(|v| v.as_str() != Some("Bash(az secrets rotate)"));
    write(&file, &serde_json::to_string_pretty(&settings).unwrap());

    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains("claude permissions: missing secrets"),
        "{doctor}"
    );

    assert_ok(&s.az(
        "alpha",
        &s.root,
        &["hooks", "install", "claude", "--permissions"],
    ));
    let doctor = stdout(&s.az("alpha", &s.root, &["doctor"]));
    assert!(
        doctor.contains("claude permissions: store, az, secrets"),
        "{doctor}"
    );
}
