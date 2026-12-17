mod common;

use common::*;

#[test]
fn check_and_export_work_outside_git_without_a_store() {
    let s = Sandbox::new();
    let config = s.root.join("ag.toml");
    let child = s.root.join("child");
    std::fs::create_dir(&child).unwrap();
    let valid = "version=1\n[project]\nname='alpha'\n[team]\ndate=2026-01-01\nrate=nan\n";
    write(&config, valid);
    let out = s.az("east", &child, &["config", "check"]);
    assert_ok(&out);
    assert_eq!(
        std::fs::canonicalize(stdout(&out).trim()).unwrap(),
        config.canonicalize().unwrap()
    );
    assert_eq!(std::fs::read_to_string(&config).unwrap(), valid);

    write(
        &child.join("ag.toml"),
        "[project]\nname='alpha'\n[workflow]\nbase=7\n",
    );
    let out = s.az("east", &child, &["config", "check"]);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("base"), "{}", stderr(&out));
    let out = s.az("east", &child, &["config", "check", "--file", "../ag.toml"]);
    assert_ok(&out);
    assert!(!s.cache_home("east").exists());

    let out = s
        .command(
            env!("CARGO_BIN_EXE_ag"),
            "east",
            &child,
            &["config", "schema"],
        )
        .env_remove("HOME")
        .env_remove("AG_HOME")
        .output()
        .unwrap();
    assert_ok(&out);
    assert_eq!(
        out.stdout,
        include_bytes!("../../../docs/specs/ag-toml/ag.schema.json")
    );
}

#[test]
fn check_reports_constraints_without_echoing_input_values() {
    let s = Sandbox::new();
    let path = s.root.join("sample.toml");
    for (text, expected) in [
        ("", "sample.toml: missing required field \"project\""),
        ("version=99\n[project]\nname='alpha'", "99"),
        ("version=1.0\n[project]\nname='alpha'", "integer"),
        ("version='TRACE_MARKER'\n[project]\nname='alpha'", "integer"),
        ("[project]\nname=2026-01-01", "name"),
        ("[project]\nname='TRACE_MARKER!'", "name"),
        ("[project]\nname='alpha'\nstore=7", "store"),
        (
            "version=1\n[project]\nname='alpha'\nstore=7",
            "/project/store",
        ),
        (
            "[project]\nname='alpha'\n[workflow]\nbase=2026-01-01",
            "string",
        ),
        (
            "[project]\nname='alpha'\n[workflow]\nworktre='TRACE_MARKER'",
            "worktre",
        ),
        (
            "[project]\nname='alpha'\n[secrets]\nglobal=['TRACE_MARKER!']",
            "global",
        ),
        ("[project]\nname='alpha'\nbad=?TRACE_MARKER", ":3:"),
    ] {
        write(&path, text);
        let out = s.az(
            "east",
            &s.root,
            &["config", "check", "--file", "sample.toml"],
        );
        assert!(!out.status.success(), "{text}");
        assert!(out.stdout.is_empty());
        let err = stderr(&out);
        assert!(
            err.contains("sample.toml") && err.contains(expected),
            "{err}"
        );
        assert!(!err.contains("TRACE_MARKER"));
    }
}

#[test]
fn check_accepts_legacy_and_format_one_settings() {
    let s = Sandbox::new();
    for text in [
        "[project]\nname='alpha'\nstore='a3t'\n",
        "version=1\n[project]\nname='alpha'\nstore='a3t'\n[workflow]\nworktree=true\n[secrets]\nglobal=['EXAMPLE_TOKEN']\n",
    ] {
        write(&s.root.join("ag.toml"), text);
        assert_ok(&s.az("east", &s.root, &["config", "check"]));
    }
}

#[test]
fn check_rejects_the_retired_review_setting() {
    let s = Sandbox::new();
    for version in ["", "version=1\n"] {
        for value in ["'owner'", "['owner']"] {
            let text = format!("{version}[project]\nname='alpha'\n[workflow]\nreview={value}");
            write(&s.root.join("ag.toml"), &text);
            let out = s.az("east", &s.root, &["config", "check"]);
            assert!(!out.status.success(), "{text}");
            assert!(
                stderr(&out).contains("unknown field(s): review"),
                "{}",
                stderr(&out)
            );
        }
    }
}

#[test]
fn get_rejects_the_retired_review_setting() {
    let s = Sandbox::new();
    for workflow in ["", "[workflow]\nreview=['owner']"] {
        write(
            &s.root.join("ag.toml"),
            &format!("[project]\nname='alpha'\n{workflow}"),
        );
        let out = s.az("east", &s.root, &["config", "get", "review"]);
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("unknown key: review"),
            "{}",
            stderr(&out)
        );
        assert!(out.stdout.is_empty());
    }
}

#[test]
fn check_takes_the_worktree_slim_table_and_rejects_a_bad_age() {
    let s = Sandbox::new();
    let good = "[project]\nname='alpha'\n[git.worktree.slim]\nolder_than='7d'\nextra=['dist']\nexclude=['.venv']\nwarm=['cargo fetch']\n";
    write(&s.root.join("ag.toml"), good);
    assert_ok(&s.az("east", &s.root, &["config", "check"]));
    for (text, word) in [
        (
            "[project]\nname='alpha'\n[git.worktree.slim]\nolder_than='soon'\n",
            "older_than",
        ),
        (
            "[project]\nname='alpha'\n[git.worktree.slim]\nkeep=['x']\n",
            "keep",
        ),
    ] {
        write(&s.root.join("ag.toml"), text);
        let out = s.az("east", &s.root, &["config", "check"]);
        assert!(!out.status.success(), "{text}");
        assert!(stderr(&out).contains(word), "{}", stderr(&out));
    }
}
