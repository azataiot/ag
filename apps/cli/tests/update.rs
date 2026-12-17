mod common;

use common::*;
use std::path::PathBuf;
use std::process::Output;

const CURRENT: &str = env!("CARGO_PKG_VERSION");

struct Installed {
    real: PathBuf,
    links: PathBuf,
    gh: PathBuf,
    log: PathBuf,
    server: ReleaseServer,
    http_log: PathBuf,
    bytes: Vec<u8>,
}

// A copy of the built az, so that no update ever touches the build output.
fn installed(s: &Sandbox) -> Installed {
    let bin = s.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_ag"), bin.join("az")).unwrap();
    let links = s.root.join("links");
    std::fs::create_dir_all(&links).unwrap();
    for name in ["az", "a3t"] {
        std::os::unix::fs::symlink(bin.join("az"), links.join(name)).unwrap();
    }
    let (gh, log) = fake_gh(s);
    Installed {
        real: bin.join("az").canonicalize().unwrap(),
        bytes: std::fs::read(bin.join("az")).unwrap(),
        links,
        gh,
        log,
        server: fake_release_server(s),
        http_log: s.root.join("http.log"),
    }
}

fn run(s: &Sandbox, inst: &Installed, name: &str, args: &[&str]) -> std::process::Command {
    let link = inst.links.join(name);
    prepared(
        inst,
        s.command(link.to_str().unwrap(), "alpha", &s.root, args),
    )
}

fn update_under_umask(s: &Sandbox, inst: &Installed, umask: &str, args: &[&str]) -> Output {
    let script = format!("umask {umask}; exec \"$0\" \"$@\"");
    let link = inst.links.join("az");
    let mut all = vec!["-c", &script, link.to_str().unwrap(), "update"];
    all.extend_from_slice(args);
    prepared(inst, s.command("/bin/sh", "alpha", &s.root, &all))
        .output()
        .unwrap()
}

fn prepared(inst: &Installed, mut cmd: std::process::Command) -> std::process::Command {
    cmd.env("PATH", path_with(&inst.gh))
        .env("A3T_RELEASE_REPO", "acme/myapp")
        .env("A3T_RELEASE_API", &inst.server.url)
        .env_remove("FAKE_GH_NO_LOGIN");
    cmd
}

fn update(s: &Sandbox, inst: &Installed, args: &[&str]) -> Output {
    let mut all = vec!["update"];
    all.extend_from_slice(args);
    run(s, inst, "az", &all).output().unwrap()
}

fn version(s: &Sandbox, inst: &Installed, name: &str) -> String {
    let out = run(s, inst, name, &["--version"]).output().unwrap();
    assert_ok(&out);
    stdout(&out)
}

fn names(dir: &std::path::Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn assert_unchanged(inst: &Installed) {
    assert_eq!(std::fs::read(&inst.real).unwrap(), inst.bytes);
    assert_eq!(names(inst.real.parent().unwrap()), ["az"]);
}

fn assert_fails_with(out: &Output, message: &str) {
    assert!(!out.status.success(), "stdout: {}", stdout(out));
    assert_eq!(stdout(out), "");
    assert!(stderr(out).contains(message), "stderr: {}", stderr(out));
}

fn gh_log(inst: &Installed) -> String {
    std::fs::read_to_string(&inst.log).unwrap_or_default()
}

fn http_log(inst: &Installed) -> String {
    std::fs::read_to_string(&inst.http_log).unwrap_or_default()
}

// A PATH with tar and gzip, and no gh.
fn path_without_gh(s: &Sandbox) -> PathBuf {
    let bin = s.root.join("no-gh-bin");
    std::fs::create_dir_all(&bin).unwrap();
    for tool in ["tar", "gzip"] {
        if let Ok(path) = which(tool) {
            std::os::unix::fs::symlink(path, bin.join(tool)).unwrap();
        }
    }
    bin
}

fn gh_dir_modes(s: &Sandbox) -> Vec<String> {
    std::fs::read_to_string(s.root.join("gh-dirs.log"))
        .unwrap_or_default()
        .lines()
        .map(str::to_string)
        .collect()
}

fn mode(path: &std::path::Path) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn version_prints_az_and_the_crate_version_under_both_names() {
    let s = Sandbox::new();
    let inst = installed(&s);
    assert_eq!(version(&s, &inst, "az"), format!("az {CURRENT}"));
    assert_eq!(version(&s, &inst, "a3t"), format!("az {CURRENT}"));
}

#[test]
fn an_update_replaces_the_real_file_and_keeps_the_old_bytes_as_az_previous() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = inst.real.parent().unwrap();
    std::fs::write(dir.join("az.previous"), "stale\n").unwrap();
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &[]);
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        format!(
            "updated ag {CURRENT} -> 99.0.0 in {real} (previous kept as az.previous)\n\
             no ag beside {real}: run az migrate to add it\n\
             next: ag hooks install --all --permissions, ag rules install --all, ag skills install --all, then ag doctor\n\
             restart ag server start if it runs from this binary",
            real = inst.real.display()
        )
    );
    assert_eq!(std::fs::read(dir.join("az.previous")).unwrap(), inst.bytes);
    assert_eq!(version(&s, &inst, "az"), "az 99.0.0");
    assert_eq!(version(&s, &inst, "a3t"), "az 99.0.0");
    assert_eq!(names(dir), [".az.update.lock", "az", "az.previous"]);

    assert_eq!(gh_log(&inst), "");
    let archive = format!("az-{}.tar.gz", release_target());
    assert_eq!(
        http_log(&inst).lines().collect::<Vec<_>>(),
        [
            "/repos/acme/myapp/releases/latest".to_string(),
            "/download/v99.0.0/az_99.0.0_checksums.txt".to_string(),
            "/files/v99.0.0/az_99.0.0_checksums.txt".to_string(),
            format!("/download/v99.0.0/{archive}"),
            format!("/files/v99.0.0/{archive}"),
        ]
    );
}

#[test]
fn an_update_needs_no_gh_on_path() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = run(&s, &inst, "az", &["update"])
        .env("PATH", path_without_gh(&s))
        .output()
        .unwrap();
    assert_ok(&out);
    assert!(
        stdout(&out).starts_with(&format!("updated ag {CURRENT} -> 99.0.0 in ")),
        "{}",
        stdout(&out)
    );
    assert_eq!(version(&s, &inst, "az"), "az 99.0.0");
}

#[test]
fn with_gh_an_update_downloads_with_gh() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &["--gh"]);
    assert_ok(&out);
    assert_eq!(version(&s, &inst, "az"), "az 99.0.0");
    assert_eq!(http_log(&inst), "");
    let log = gh_log(&inst);
    let downloads: Vec<&str> = log.lines().filter(|l| l.contains("download")).collect();
    // The ag archive first; a release from before the rename has only az.
    assert_eq!(downloads.len(), 3, "{log}");
    assert!(
        downloads.iter().all(|l| l.contains("--repo acme/myapp")),
        "{log}"
    );
    assert!(
        downloads[1].starts_with("release download v99.0.0 ")
            && downloads[1].contains("--pattern ag-"),
        "{log}"
    );
    assert!(downloads[2].contains("--pattern az-"), "{log}");
    assert!(!log.contains("view"), "{log}");
}

#[test]
fn with_gh_a_wrong_hash_leaves_the_binary() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    let archive = format!("az-{}.tar.gz", release_target());
    std::fs::write(
        dir.join("az_99.0.0_checksums.txt"),
        format!("{}  {archive}\n", "0".repeat(64)),
    )
    .unwrap();

    let out = update(&s, &inst, &["--gh"]);
    assert_fails_with(
        &out,
        &format!("{archive} does not match its checksum: ag is unchanged"),
    );
    assert_unchanged(&inst);
}

#[test]
fn a_release_with_no_archive_for_this_platform_leaves_the_binary() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    let archive = format!("az-{}.tar.gz", release_target());
    std::fs::remove_file(dir.join(&archive)).unwrap();

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        &format!(
            "release v99.0.0 has no ag-{target}.tar.gz or {archive}",
            target = release_target()
        ),
    );
    assert_unchanged(&inst);
}

#[test]
fn a_release_with_two_checksum_files_is_refused() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    std::fs::copy(
        dir.join("az_99.0.0_checksums.txt"),
        dir.join("az_98.0.0_checksums.txt"),
    )
    .unwrap();

    let out = update(&s, &inst, &[]);
    assert_fails_with(&out, "the release holds 2 checksum files, not one");
    assert_unchanged(&inst);
}

#[test]
fn a_missing_tag_names_the_gh_option_for_a_private_repo() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &["v42.0.0"]);
    assert_fails_with(
        &out,
        "release v42.0.0 is not in acme/myapp: for a private release repo, run ag update --gh",
    );
    assert_unchanged(&inst);
}

#[test]
fn a_repo_with_no_release_names_the_gh_option() {
    let s = Sandbox::new();
    let inst = installed(&s);

    let out = update(&s, &inst, &["--check"]);
    assert_fails_with(
        &out,
        "acme/myapp has no release: for a private release repo, run ag update --gh",
    );
    assert_unchanged(&inst);
}

#[test]
fn a_refused_download_asks_to_try_again_later() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    write(&s.root.join("download-status"), "429\n");

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        "GitHub refused the download of az_99.0.0_checksums.txt (429), often a rate limit: try again later",
    );
    assert_unchanged(&inst);
}

#[test]
fn a_failed_download_names_the_status() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    write(&s.root.join("during-archive.sh"), "exit 1\n");

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        &format!(
            "cannot download az-{}.tar.gz: the server answered 500",
            release_target()
        ),
    );
    assert_unchanged(&inst);
}

#[test]
fn a_rate_limit_names_the_gh_option() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    write(&s.root.join("http-status"), "403\n");

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        "GitHub refused the release lookup (403), often a rate limit: try again later, or run ag update --gh",
    );
    assert_unchanged(&inst);
}

#[test]
fn check_prints_both_versions_and_changes_no_file() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &["--check"]);
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        format!("ag {CURRENT} is installed, the latest release is 99.0.0")
    );
    assert_unchanged(&inst);
    assert!(!http_log(&inst).contains(".tar.gz"), "{}", http_log(&inst));
    assert_eq!(gh_log(&inst), "");
}

#[test]
fn no_tag_and_no_newer_release_changes_nothing() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, CURRENT, &format!("az {CURRENT}"));
    latest(&s, CURRENT);

    let out = update(&s, &inst, &[]);
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        format!(
            "ag {CURRENT} is the latest release\nno ag beside {}: run az migrate to add it",
            inst.real.display()
        )
    );
    assert_unchanged(&inst);
}

#[test]
fn an_older_tag_installs() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "0.0.1", "az 0.0.1");
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &["v0.0.1"]);
    assert_ok(&out);
    assert!(
        stdout(&out).starts_with(&format!("updated ag {CURRENT} -> 0.0.1 in ")),
        "{}",
        stdout(&out)
    );
    // An older release can lack the newer flags, so the advice names none.
    assert!(
        stdout(&out).contains(
            "\nnext: ag hooks install --all, ag rules install --all, ag skills install --all, then ag doctor\n"
        ),
        "{}",
        stdout(&out)
    );
    assert_eq!(version(&s, &inst, "az"), "az 0.0.1");
}

#[test]
fn the_current_tag_changes_nothing() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, CURRENT, &format!("az {CURRENT}"));
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &[&format!("v{CURRENT}")]);
    assert_ok(&out);
    assert_eq!(stdout(&out), format!("ag {CURRENT} is already installed"));
    assert_unchanged(&inst);
}

#[test]
fn a_wrong_hash_leaves_the_binary_and_no_temp_folder() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    let sums = dir.join("az_99.0.0_checksums.txt");
    let text = std::fs::read_to_string(&sums).unwrap();
    let archive = format!("az-{}.tar.gz", release_target());
    let wrong: String = text
        .lines()
        .map(|l| {
            if l.ends_with(&archive) {
                format!("{}  {archive}\n", "0".repeat(64))
            } else {
                format!("{l}\n")
            }
        })
        .collect();
    std::fs::write(&sums, wrong).unwrap();

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        &format!("{archive} does not match its checksum: ag is unchanged"),
    );
    assert_unchanged(&inst);
    assert!(!s.root.join("ran-99.0.0").exists());
}

#[test]
fn a_binary_that_prints_another_version_leaves_the_binary_and_no_temp_folder() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 98.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        "the new az printed az 98.0.0, not az 99.0.0: ag is unchanged",
    );
    assert_unchanged(&inst);
}

#[test]
fn a_release_with_no_checksum_file_leaves_the_binary_and_no_temp_folder() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = release(&s, "0.0.1", "az 0.0.1");
    std::fs::remove_file(dir.join("az_0.0.1_checksums.txt")).unwrap();
    latest(&s, "0.0.1");

    let out = update(&s, &inst, &["v0.0.1"]);
    assert_fails_with(&out, "release v0.0.1 has no checksum file");
    assert_unchanged(&inst);

    let out = update(&s, &inst, &[]);
    assert_fails_with(&out, "the latest release has no checksum file");
    assert_unchanged(&inst);
}

#[test]
fn with_gh_and_no_gh_names_its_install() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let empty = s.root.join("empty-bin");
    std::fs::create_dir_all(&empty).unwrap();

    let out = run(&s, &inst, "az", &["update", "--gh"])
        .env("PATH", &empty)
        .output()
        .unwrap();
    assert_fails_with(
        &out,
        "install gh from https://cli.github.com, then run gh auth login",
    );
    assert_unchanged(&inst);
}

#[test]
fn with_gh_and_no_gh_login_names_gh_auth_login() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = run(&s, &inst, "az", &["update", "--gh"])
        .env("FAKE_GH_NO_LOGIN", "1")
        .output()
        .unwrap();
    assert_fails_with(&out, "run gh auth login");
    assert_unchanged(&inst);
    assert!(gh_log(&inst).contains("auth status"), "{}", gh_log(&inst));
}

#[test]
fn a_folder_that_is_not_writable_names_the_owner() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    let dir = inst.real.parent().unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let out = update(&s, &inst, &[]);
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_fails_with(
        &out,
        &format!(
            "cannot write {}: run ag update as the owner of {}",
            dir.display(),
            inst.real.display()
        ),
    );
    assert_unchanged(&inst);
    assert_eq!(gh_log(&inst), "");
    assert_eq!(http_log(&inst), "");
}

#[test]
fn a_source_build_names_just_update() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = run(&s, &inst, "az", &["update"])
        .env_remove("A3T_RELEASE_REPO")
        .output()
        .unwrap();
    assert_fails_with(
        &out,
        "this ag is a source build: run just update in the checkout, or set A3T_RELEASE_REPO",
    );
    assert_unchanged(&inst);
    assert_eq!(gh_log(&inst), "");
    assert_eq!(http_log(&inst), "");
}

#[test]
fn with_gh_the_folder_for_downloads_is_private_under_a_group_umask() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update_under_umask(&s, &inst, "0002", &["--gh"]);
    assert_ok(&out);
    assert_eq!(gh_dir_modes(&s), ["700", "700", "700"]);
}

#[test]
fn an_update_under_a_strict_umask_keeps_the_mode_of_the_installed_file() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let inst = installed(&s);
    std::fs::set_permissions(&inst.real, std::fs::Permissions::from_mode(0o755)).unwrap();
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");

    let out = update_under_umask(&s, &inst, "0077", &[]);
    assert_ok(&out);
    assert_eq!(version(&s, &inst, "az"), "az 99.0.0");
    assert_eq!(format!("{:o}", mode(&inst.real)), "755");
}

#[test]
fn a_second_update_during_the_download_stops_and_keeps_az_previous() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    let dir = inst.real.parent().unwrap();
    let other = s.root.join("other-az");
    write(&other, "#!/bin/sh\necho \"az 98.0.0\"\n");
    std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
    let second = s.root.join("second-update.sh");
    write(
        &second,
        &format!(
            "ln -f '{real}' '{previous}' && mv '{other}' '{real}'\n",
            real = inst.real.display(),
            previous = dir.join("az.previous").display(),
            other = other.display(),
        ),
    );

    std::fs::copy(&second, s.root.join("during-archive.sh")).unwrap();

    let out = update(&s, &inst, &[]);
    assert_fails_with(
        &out,
        &format!(
            "another update replaced {} while this one ran: run ag --version to see the installed version",
            inst.real.display()
        ),
    );
    assert_eq!(std::fs::read(dir.join("az.previous")).unwrap(), inst.bytes);
    assert_eq!(
        std::fs::read_to_string(&inst.real).unwrap(),
        "#!/bin/sh\necho \"az 98.0.0\"\n"
    );
    assert!(
        names(dir).iter().all(|n| !n.starts_with(".az.update-")),
        "{:?}",
        names(dir)
    );
}

#[test]
fn check_works_in_a_folder_that_is_not_writable() {
    use std::os::unix::fs::PermissionsExt;
    let s = Sandbox::new();
    let inst = installed(&s);
    release(&s, "99.0.0", "az 99.0.0");
    latest(&s, "99.0.0");
    let dir = inst.real.parent().unwrap();
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();

    let out = update_under_umask(&s, &inst, "0002", &["--check"]);
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_ok(&out);
    assert_eq!(
        stdout(&out),
        format!("ag {CURRENT} is installed, the latest release is 99.0.0")
    );
    assert_unchanged(&inst);
    assert_eq!(names(&s.tmp()), Vec::<String>::new());
}

#[test]
fn a_tag_with_a_leading_zero_is_refused() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = release(&s, "1.2.3", "az 1.2.3");
    std::fs::rename(&dir, s.root.join("releases/v01.2.3")).unwrap();
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &["v01.2.3"]);
    assert_fails_with(&out, "not a version of the form X.Y.Z: 01.2.3");
    assert_unchanged(&inst);
    assert_eq!(gh_log(&inst), "");
    assert_eq!(http_log(&inst), "");
}

// Release v<version> as built from the rename on: `ag-<target>.tar.gz` holds
// `ag` and `az`, and the same files also ship as `az-<target>.tar.gz` for
// an `az update` from before the rename.
fn release_with_ag(s: &Sandbox, version: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let dir = s.root.join("releases").join(format!("v{version}"));
    let staging = s.root.join("staging").join(format!("ag-{version}"));
    for name in ["ag", "az"] {
        write(
            &staging.join(name),
            &format!("#!/bin/sh\necho \"{name} {version}\"\n"),
        );
        std::fs::set_permissions(staging.join(name), std::fs::Permissions::from_mode(0o755))
            .unwrap();
    }
    std::fs::create_dir_all(&dir).unwrap();
    let mut sums = String::new();
    for prefix in ["ag", "az"] {
        let archive = format!("{prefix}-{}.tar.gz", release_target());
        let out = std::process::Command::new("tar")
            .arg("-czf")
            .arg(dir.join(&archive))
            .arg("-C")
            .arg(&staging)
            .args(["ag", "az"])
            .output()
            .unwrap();
        assert_ok(&out);
        let hash = sha256_hex(&std::fs::read(dir.join(&archive)).unwrap());
        sums.push_str(&format!("{hash}  {archive}\n"));
    }
    std::fs::write(dir.join(format!("az_{version}_checksums.txt")), sums).unwrap();
    dir
}

#[test]
fn version_names_the_command_by_the_name_it_was_called_by() {
    let s = Sandbox::new();
    let inst = installed(&s);
    std::os::unix::fs::symlink(&inst.real, inst.links.join("ag")).unwrap();
    assert_eq!(version(&s, &inst, "ag"), format!("ag {CURRENT}"));
    assert_eq!(version(&s, &inst, "az"), format!("az {CURRENT}"));
}

#[test]
fn an_az_install_takes_the_ag_binary_of_a_release_with_both() {
    let s = Sandbox::new();
    let inst = installed(&s);
    release_with_ag(&s, "99.0.0");
    latest(&s, "99.0.0");

    let out = update(&s, &inst, &[]);
    assert_ok(&out);
    assert!(
        stdout(&out).contains(&format!(
            "no ag beside {}: run az migrate to add it",
            inst.real.display()
        )),
        "{}",
        stdout(&out)
    );
    assert_eq!(
        std::fs::read_to_string(&inst.real).unwrap(),
        "#!/bin/sh\necho \"ag 99.0.0\"\n"
    );
    let archive = format!("ag-{}.tar.gz", release_target());
    assert!(
        http_log(&inst).contains(&format!("/download/v99.0.0/{archive}")),
        "{}",
        http_log(&inst)
    );
}

#[test]
fn an_older_copy_beside_the_updated_binary_becomes_a_link_to_it() {
    let s = Sandbox::new();
    let inst = installed(&s);
    let dir = inst.real.parent().unwrap().to_path_buf();
    // An install from the ag archive: `ag` and a copy named `az`.
    std::fs::rename(&inst.real, dir.join("ag")).unwrap();
    std::fs::copy(dir.join("ag"), &inst.real).unwrap();
    std::os::unix::fs::symlink(dir.join("ag"), inst.links.join("ag")).unwrap();
    release_with_ag(&s, "99.0.0");
    latest(&s, "99.0.0");

    let out = run(&s, &inst, "ag", &["update"]).output().unwrap();
    assert_ok(&out);
    assert!(
        stdout(&out).contains(&format!("{} now links to ag", inst.real.display())),
        "{}",
        stdout(&out)
    );
    assert_eq!(std::fs::read_link(&inst.real).unwrap(), PathBuf::from("ag"));
    assert_eq!(
        std::fs::read_to_string(dir.join("ag")).unwrap(),
        "#!/bin/sh\necho \"ag 99.0.0\"\n"
    );
}
