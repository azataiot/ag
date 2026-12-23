// The scripts that give a macOS build its one stable signature. The keychain
// trusts that signature, so a build without it must never be installed or
// released as signed.
mod common;

use common::*;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn script(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.github/scripts")
        .join(name)
}

fn files_in(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

struct Install {
    s: Sandbox,
    built: PathBuf,
    installed: PathBuf,
}

fn install() -> Install {
    let s = Sandbox::new();
    let built = s.root.join("built/ag");
    let installed = s.root.join("bin/ag");
    write(&built, "the build");
    write(&installed, "the old ag");
    Install {
        s,
        built,
        installed,
    }
}

impl Install {
    fn sign(&self, identity: &str, team: &str, path: &str) -> Output {
        Command::new(script("sign-macos.sh"))
            .arg(&self.built)
            .arg(&self.installed)
            .env("AG_CODESIGN_IDENTITY", identity)
            .env("APPLE_TEAM_ID", team)
            .env("PATH", path)
            .output()
            .unwrap()
    }

    fn assert_unchanged(&self) {
        assert_eq!(
            std::fs::read_to_string(&self.installed).unwrap(),
            "the old ag"
        );
        assert_eq!(files_in(self.installed.parent().unwrap()), ["ag"]);
    }
}

const TEAM: &str = "ABCDE12345";

// Stands in for codesign with a certificate of `team`: it logs each call,
// and a requirement that names another team fails.
fn fake_codesign(s: &Sandbox, team: &str) -> (String, PathBuf) {
    let log = s.root.join("codesign.log");
    let bin = s.root.join("fake");
    write(
        &bin.join("codesign"),
        &format!(
            r#"#!/bin/sh
echo "$*" >> '{}'
case "$1" in
    --force) for last; do :; done; printf ' signed' >> "$last" ;;
    --verify) case "$*" in *'subject.OU] = "{team}"'*) exit 0 ;; *) exit 3 ;; esac ;;
    -d*) printf '%s\n' 'Identifier=ag-cli' 'flags=0x10000(runtime)' 'Timestamp=now' 'TeamIdentifier={team}' >&2 ;;
esac
"#,
            log.display()
        ),
    );
    let codesign = bin.join("codesign");
    std::fs::set_permissions(
        &codesign,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    (format!("{}:/usr/bin:/bin", bin.display()), log)
}

#[test]
fn a_signed_build_replaces_the_installed_one() {
    let i = install();
    let (path, log) = fake_codesign(&i.s, TEAM);
    let out = i.sign("0123ABCD", TEAM, &path);
    assert_ok(&out);
    assert_eq!(
        std::fs::read_to_string(&i.installed).unwrap(),
        "the build signed"
    );
    assert_eq!(files_in(i.installed.parent().unwrap()), ["ag"]);
    // The build output keeps its bytes, so cargo still knows it.
    assert_eq!(std::fs::read_to_string(&i.built).unwrap(), "the build");
    let calls = std::fs::read_to_string(log).unwrap();
    assert!(
        calls.starts_with(
            "--force --identifier ag-cli --options runtime --timestamp --sign 0123ABCD "
        ),
        "{calls}"
    );
    assert!(calls.contains("identifier \"ag-cli\""), "{calls}");
    assert!(calls.contains("subject.OU] = \"ABCDE12345\""), "{calls}");
}

#[test]
fn a_build_signed_by_another_team_is_not_installed() {
    let i = install();
    let (path, _) = fake_codesign(&i.s, "ZYXWV98765");
    let out = i.sign("0123ABCD", TEAM, &path);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("FAIL"), "{}", stderr(&out));
    i.assert_unchanged();
}

#[test]
fn signing_needs_an_identity() {
    let i = install();
    let (path, log) = fake_codesign(&i.s, TEAM);
    let out = i.sign("", TEAM, &path);
    assert!(!out.status.success());
    assert!(
        stderr(&out).contains("AG_CODESIGN_IDENTITY"),
        "{}",
        stderr(&out)
    );
    assert!(!log.exists());
    i.assert_unchanged();
}

#[test]
fn signing_needs_the_expected_team() {
    let i = install();
    let (path, log) = fake_codesign(&i.s, TEAM);
    let out = i.sign("0123ABCD", "", &path);
    assert!(!out.status.success());
    assert!(stderr(&out).contains("APPLE_TEAM_ID"), "{}", stderr(&out));
    assert!(!log.exists());
    i.assert_unchanged();
}

// Stands in for the Apple tools of a release: a keychain with `identities`
// certificates, and a notary service that answers `status`.
fn release(identities: usize, status: &str) -> (Install, Command) {
    let i = install();
    let (path, _) = fake_codesign(&i.s, TEAM);
    let bin = i.s.root.join("fake");
    let log = i.s.root.join("release.log");
    let log = log.display();
    let listed: String = (1..=identities)
        .map(|n| format!("  {n}) {n:040} \"Developer ID Application: Example\"\n"))
        .collect();
    let tool = |name: &str, body: &str| {
        let file = bin.join(name);
        write(
            &file,
            &format!("#!/bin/sh\necho \"{name} $*\" >> '{log}'\n{body}\n"),
        );
        std::fs::set_permissions(&file, std::os::unix::fs::PermissionsExt::from_mode(0o755))
            .unwrap();
    };
    tool(
        "security",
        &format!(
            "case $1 in\n    import) cat \"$2\" >> '{log}' ;;\n    find-identity) printf '%s' '{listed}' ;;\nesac"
        ),
    );
    tool("ditto", "for last; do :; done; echo zip > \"$last\"");
    // notarytool ends with 0 for a refused build too.
    tool(
        "xcrun",
        &format!(
            "case $2 in\n    submit) echo '{{\"id\":\"42\",\"status\":\"{status}\"}}' ;;\n    log) echo 'the reasons of the notary' ;;\nesac"
        ),
    );
    let mut command = Command::new(script("sign-release.sh"));
    command
        .arg(&i.built)
        .args(["aarch64-apple-darwin"])
        .arg(i.s.root.join("dist"))
        .env("PATH", path)
        .env("TMPDIR", i.s.root.join("tmp"))
        .env("GITHUB_ACTIONS", "true")
        .env("APPLE_TEAM_ID", TEAM)
        .env("MACOS_SIGNING_P12", "dGhlIGNlcnRpZmljYXRl")
        .env("MACOS_SIGNING_P12_PASSWORD", "example-password")
        .env("NOTARY_KEY_P8", "example-key")
        .env("NOTARY_KEY_ID", "KEYID")
        .env("NOTARY_ISSUER_ID", "ISSUER");
    std::fs::create_dir_all(i.s.root.join("tmp")).unwrap();
    (i, command)
}

fn release_log(i: &Install) -> String {
    std::fs::read_to_string(i.s.root.join("release.log")).unwrap_or_default()
}

fn assert_nothing_released(i: &Install) {
    assert!(!i.s.root.join("dist").exists());
    assert!(files_in(&i.s.root.join("tmp")).is_empty());
    assert!(release_log(i).contains("security delete-keychain"));
}

#[test]
fn a_release_is_signed_notarized_and_packed_under_both_names() {
    let (i, mut command) = release(1, "Accepted");
    assert_ok(&command.output().unwrap());
    let dist = i.s.root.join("dist");
    assert_eq!(
        files_in(&dist),
        [
            "ag-aarch64-apple-darwin.tar.gz",
            "az-aarch64-apple-darwin.tar.gz"
        ]
    );
    for archive in files_in(&dist) {
        let to = i.s.root.join("unpacked").join(&archive);
        std::fs::create_dir_all(&to).unwrap();
        let tar = Command::new("tar")
            .arg("-xzf")
            .arg(dist.join(&archive))
            .arg("-C")
            .arg(&to)
            .output()
            .unwrap();
        assert_ok(&tar);
        assert_eq!(files_in(&to), ["THIRD_PARTY_NOTICES", "ag", "az"]);
        for name in ["ag", "az"] {
            let file = std::fs::read_to_string(to.join(name)).unwrap();
            assert_eq!(file, "the build signed");
        }
    }
    let log = release_log(&i);
    assert!(log.contains("the certificate"), "{log}");
    assert!(log.contains("security delete-keychain"), "{log}");
    assert!(files_in(&i.s.root.join("tmp")).is_empty());
}

#[test]
fn a_build_that_the_notary_refuses_is_not_packed() {
    let (i, mut command) = release(1, "Invalid");
    let out = command.output().unwrap();
    assert!(!out.status.success());
    assert!(stderr(&out).contains("Invalid"), "{}", stderr(&out));
    assert!(
        stderr(&out).contains("the reasons of the notary"),
        "{}",
        stderr(&out)
    );
    assert_nothing_released(&i);
}

#[test]
fn a_release_needs_exactly_one_certificate() {
    for identities in [0, 2] {
        let (i, mut command) = release(identities, "Accepted");
        let out = command.output().unwrap();
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains(&format!("found {identities}")),
            "{}",
            stderr(&out)
        );
        assert_nothing_released(&i);
    }
}

#[test]
fn a_release_by_another_team_is_not_sent_to_the_notary() {
    let (i, mut command) = release(1, "Accepted");
    let out = command.env("APPLE_TEAM_ID", "ZYXWV98765").output().unwrap();
    assert!(!out.status.success());
    assert!(!release_log(&i).contains("notarytool"));
    assert_nothing_released(&i);
}

#[test]
fn a_release_needs_every_secret_before_it_touches_a_keychain() {
    for name in [
        "APPLE_TEAM_ID",
        "MACOS_SIGNING_P12",
        "MACOS_SIGNING_P12_PASSWORD",
        "NOTARY_KEY_P8",
        "NOTARY_KEY_ID",
        "NOTARY_ISSUER_ID",
    ] {
        let (i, mut command) = release(1, "Accepted");
        let out = command.env(name, "").output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{name}");
        assert!(stderr(&out).contains(name), "{}", stderr(&out));
        assert_eq!(release_log(&i), "");
    }
}

// The script changes the keychain search list, so it must not run on a Mac
// that someone works on.
#[test]
fn a_release_is_signed_only_in_ci() {
    let (i, mut command) = release(1, "Accepted");
    let out = command.env_remove("GITHUB_ACTIONS").output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(release_log(&i), "");
}

// From here on the real codesign runs. No test has a certificate, so each
// case is one that must fail.
#[cfg(target_os = "macos")]
mod real_codesign {
    use super::*;

    const PATH: &str = "/usr/bin:/bin";

    fn check(file: &Path) -> Output {
        Command::new(script("check-signature.sh"))
            .arg(file)
            .args(["ag-cli", TEAM])
            .env("PATH", PATH)
            .output()
            .unwrap()
    }

    #[test]
    fn a_plain_build_has_no_stable_signature() {
        let out = check(Path::new(env!("CARGO_BIN_EXE_ag")));
        assert_eq!(out.status.code(), Some(1), "{}", stderr(&out));
        assert!(stderr(&out).contains("FAIL"), "{}", stderr(&out));
    }

    #[test]
    fn an_ad_hoc_signature_with_the_right_name_is_not_enough() {
        let i = install();
        std::fs::copy(env!("CARGO_BIN_EXE_ag"), &i.built).unwrap();
        let out = i.sign("-", TEAM, PATH);
        assert!(!out.status.success());
        assert!(stderr(&out).contains("FAIL"), "{}", stderr(&out));
        i.assert_unchanged();
    }

    #[test]
    fn an_unknown_identity_leaves_the_installed_ag() {
        let i = install();
        std::fs::copy(env!("CARGO_BIN_EXE_ag"), &i.built).unwrap();
        let out = i.sign("0000000000000000000000000000000000000000", TEAM, PATH);
        assert!(!out.status.success());
        assert!(
            stderr(&out).contains("no identity found"),
            "{}",
            stderr(&out)
        );
        i.assert_unchanged();
    }
}
