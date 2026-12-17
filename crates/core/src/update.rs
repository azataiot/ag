use crate::fs_util::unique_tag;
use crate::{Error, Result};
use sha2::{Digest, Sha256};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::Duration;

const CURRENT: &str = env!("CARGO_PKG_VERSION");
const GITHUB_API: &str = "https://api.github.com";
// Caps on what one answer may hold, so that a wrong server cannot fill
// the memory.
const API_LIMIT: u64 = 8 << 20;
const CHECKSUMS_LIMIT: u64 = 1 << 20;
const ARCHIVE_LIMIT: u64 = 512 << 20;

// The command's name. Releases before the rename hold only `az`.
pub const NAME: &str = "ag";
pub const LEGACY_NAME: &str = "az";

// `with_gh` downloads with `gh`, which also reads a private release repo.
// Without it, ag reads the public release API and downloads over HTTPS.
//
// A release holds `ag-<target>.tar.gz` with `ag` and `az` in it, and the
// same archive as `az-<target>.tar.gz`, which an older `az update` asks for.
// A release from before the rename holds only `az-<target>.tar.gz`.
pub fn update(tag: Option<&str>, check: bool, with_gh: bool) -> Result<Vec<String>> {
    let source = source()?;
    let target = target()?;
    let via = if with_gh {
        Via::Gh
    } else {
        Via::Https(Https::new(&source))
    };
    let wanted = tag.map(tag_version).transpose()?;
    let current = parse_version(CURRENT)?;
    if check {
        let temp = std::env::temp_dir();
        let scratch = Scratch::create(&temp, NAME).map_err(|e| Error::io(&temp, e))?;
        let (version, ..) = fetch_checksums(&via, &source, tag, wanted, &scratch.0)?;
        return Ok(vec![format!(
            "{NAME} {CURRENT} is installed, the latest release is {version}"
        )]);
    }
    let real = std::env::current_exe()?
        .canonicalize()
        .map_err(|e| Error::new(format!("cannot find this {NAME}: {e}")))?;
    let started = identity(&real)?;
    let scratch = Scratch::beside(&real)?;
    let (version, parsed, sums, assets) = fetch_checksums(&via, &source, tag, wanted, &scratch.0)?;
    match tag {
        None if parsed <= current => {
            let mut lines = vec![format!("{NAME} {CURRENT} is the latest release")];
            lines.extend(sibling_hint(&real));
            return Ok(lines);
        }
        Some(_) if parsed == current => {
            return Ok(vec![format!("{NAME} {CURRENT} is already installed")]);
        }
        _ => {}
    }

    let release = format!("v{version}");
    let (member, archive, bytes) =
        fetch_archive(&via, &source, &release, target, &assets, &scratch.0)?;
    let unchanged = format!("{NAME} is unchanged");
    let expected = sums
        .lines()
        .find_map(|line| {
            let (hash, name) = line.split_once(char::is_whitespace)?;
            let name = name.trim_start().trim_start_matches('*');
            (name == archive).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| {
            Error::new(format!(
                "the checksum file of {release} has no line for {archive}: {unchanged}"
            ))
        })?;
    if hex(&Sha256::digest(&bytes)) != expected {
        return Err(Error::new(format!(
            "{archive} does not match its checksum: {unchanged}"
        )));
    }

    let fresh = unpack(&bytes, &scratch.0, &archive, member)?;
    let installed = std::fs::metadata(&real).map_err(|e| Error::io(&real, e))?;
    std::fs::set_permissions(
        &fresh,
        std::fs::Permissions::from_mode(installed.permissions().mode() & 0o777),
    )
    .map_err(|e| Error::io(&fresh, e))?;
    // A binary names itself after the file it runs from, and a release from
    // before the rename always says az.
    let want = format!("{member} {version}");
    let out = Command::new(&fresh)
        .arg("--version")
        .output()
        .map_err(|e| Error::new(format!("the new {member} does not start: {e}: {unchanged}")))?;
    if !out.status.success() {
        return Err(Error::new(format!(
            "the new {member} does not start: {}: {unchanged}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let printed = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if printed != want {
        return Err(Error::new(format!(
            "the new {member} printed {printed}, not {want}: {unchanged}"
        )));
    }

    let name = real
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| NAME.to_string());
    let previous = real.with_file_name(format!("{name}.previous"));
    let lock_path = real.with_file_name(format!(".{name}.update.lock"));
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&lock_path)
        .map_err(|e| Error::io(&lock_path, e))?;
    lock.lock().map_err(|e| Error::io(&lock_path, e))?;
    if identity(&real)? != started {
        return Err(Error::new(format!(
            "another update replaced {} while this one ran: run {NAME} --version to see the installed version",
            real.display()
        )));
    }
    let link = scratch.0.join("previous");
    std::fs::hard_link(&real, &link).map_err(|e| Error::io(&link, e))?;
    std::fs::rename(&link, &previous).map_err(|e| Error::io(&previous, e))?;
    std::fs::File::open(&fresh)
        .and_then(|f| f.sync_all())
        .map_err(|e| Error::io(&fresh, e))?;
    std::fs::rename(&fresh, &real).map_err(|e| Error::io(&real, e))?;
    let mut lines = vec![format!(
        "updated {NAME} {CURRENT} -> {version} in {} (previous kept as {name}.previous)",
        real.display()
    )];
    lines.extend(refresh_sibling(&real, &scratch.0));
    lines.extend(sibling_hint(&real));
    lines.push(next_steps(parsed >= current).to_string());
    lines.push(format!(
        "restart {NAME} server start if it runs from this binary"
    ));
    Ok(lines)
}

// The other name of the command, beside the file that runs.
fn other_name(real: &Path) -> Option<&'static str> {
    match real.file_name()?.to_str()? {
        NAME => Some(LEGACY_NAME),
        LEGACY_NAME => Some(NAME),
        _ => None,
    }
}

// A copy of the command under its other name, unpacked from an archive,
// would keep the old version after this update. It becomes a link to the
// file that was just updated. A link, or a file that is no copy of this
// command, stays as it is.
fn refresh_sibling(real: &Path, scratch: &Path) -> Option<String> {
    let other = other_name(real)?;
    let sibling = real.with_file_name(other);
    let meta = std::fs::symlink_metadata(&sibling).ok()?;
    if !meta.is_file() || identity(&sibling).ok()? == identity(real).ok()? {
        return None;
    }
    let out = Command::new(&sibling).arg("--version").output().ok()?;
    let printed = String::from_utf8_lossy(&out.stdout);
    let version = printed
        .trim()
        .strip_prefix(NAME)
        .or_else(|| printed.trim().strip_prefix(LEGACY_NAME))?
        .strip_prefix(' ')?;
    if !out.status.success() || parse_version(version).is_err() {
        return None;
    }
    let target = real.file_name()?;
    let staged = scratch.join("sibling");
    let linked = std::os::unix::fs::symlink(target, &staged)
        .and_then(|()| std::fs::rename(&staged, &sibling));
    Some(match linked {
        Ok(()) => format!(
            "{} now links to {}",
            sibling.display(),
            target.to_string_lossy()
        ),
        Err(e) => format!(
            "{} keeps version {version}: cannot link it to {}: {e}",
            sibling.display(),
            target.to_string_lossy()
        ),
    })
}

// An install from before the rename has only `az`.
fn sibling_hint(real: &Path) -> Option<String> {
    let folder = real.parent()?;
    let ag = folder.join(NAME);
    (std::fs::symlink_metadata(&ag).is_err()
        && std::fs::symlink_metadata(real.with_file_name(LEGACY_NAME)).is_ok())
    .then(|| {
        format!(
            "no {NAME} beside {}: run {LEGACY_NAME} migrate to add it",
            real.display()
        )
    })
}

// The archive of `target` in `release`: the ag archive, or for a release
// from before the rename the az archive. Returns the binary to take from it,
// the archive name and its bytes.
fn fetch_archive(
    via: &Via,
    source: &str,
    release: &str,
    target: &str,
    assets: &[Asset],
    dir: &Path,
) -> Result<(&'static str, String, Vec<u8>)> {
    let names = [NAME, LEGACY_NAME].map(|member| (member, format!("{member}-{target}.tar.gz")));
    let missing = format!("release {release} has no {} or {}", names[0].1, names[1].1);
    match via {
        Via::Gh => {
            for (member, archive) in &names {
                let none = format!("release {release} has no {archive}");
                match download(source, Some(release), archive, dir, none.clone()) {
                    Ok(()) => {
                        let path = dir.join(archive);
                        let bytes = std::fs::read(&path).map_err(|e| Error::io(&path, e))?;
                        return Ok((member, archive.clone(), bytes));
                    }
                    // Only a release without this archive moves on; a
                    // missing gh is its own error.
                    Err(e)
                        if matches!(e.kind(), crate::ErrorKind::NotFound)
                            && e.to_string().contains(&none) =>
                    {
                        continue;
                    }
                    Err(e) => return Err(e),
                }
            }
            Err(Error::not_found(missing))
        }
        Via::Https(https) => {
            let (member, archive, url) = names
                .iter()
                .find_map(|(member, archive)| {
                    let asset = assets.iter().find(|a| &a.name == archive)?;
                    Some((*member, archive.clone(), asset.url.as_str()))
                })
                .ok_or_else(|| Error::not_found(missing))?;
            let bytes = https.download(url, &archive, ARCHIVE_LIMIT)?;
            Ok((member, archive, bytes))
        }
    }
}

// The rules link is its own step: it stops on a store with no global
// rules, and the hooks must still install. An older release can lack the
// newer flags, so its advice names none.
fn next_steps(newer: bool) -> &'static str {
    if newer {
        "next: ag hooks install --all --permissions, ag rules install --all, ag skills install --all, then ag doctor"
    } else {
        "next: ag hooks install --all, ag rules install --all, ag skills install --all, then ag doctor"
    }
}

fn source() -> Result<String> {
    let runtime = crate::env::var("AG_RELEASE_REPO");
    source_from(
        cfg!(debug_assertions),
        runtime.as_deref(),
        // The release workflow sets the name at build time. A3T_RELEASE_REPO
        // is its former name.
        option_env!("AG_RELEASE_REPO").or(option_env!("A3T_RELEASE_REPO")),
    )
}

fn source_from(
    allow_runtime: bool,
    runtime: Option<&str>,
    compiled: Option<&str>,
) -> Result<String> {
    let runtime = allow_runtime
        .then_some(runtime)
        .flatten()
        .filter(|r| !r.is_empty());
    let repo = runtime
        .or_else(|| compiled.filter(|r| !r.is_empty()))
        .ok_or_else(|| {
            if allow_runtime {
                Error::new(
                    "this ag is a source build: run just update in the checkout, or set AG_RELEASE_REPO",
                )
            } else {
                Error::new("this ag is a source build: run just update in the checkout")
            }
        })?;
    let parts: Vec<&str> = repo.split('/').collect();
    if parts.len() != 2 || parts.iter().any(|p| p.is_empty() || p.starts_with('-')) {
        return Err(Error::invalid(format!(
            "AG_RELEASE_REPO must be owner/name, not {repo}"
        )));
    }
    Ok(repo.to_string())
}

// The release API. A debug build reads AG_RELEASE_API at run time, so
// that the tests can serve releases over plain HTTP. A release build
// always asks GitHub, and over HTTPS only, redirects included.
fn api() -> (String, bool) {
    let runtime = crate::env::var("AG_RELEASE_API");
    api_from(cfg!(debug_assertions), runtime.as_deref())
}

fn api_from(allow_runtime: bool, runtime: Option<&str>) -> (String, bool) {
    match allow_runtime
        .then_some(runtime)
        .flatten()
        .filter(|r| !r.is_empty())
    {
        Some(url) => (url.trim_end_matches('/').to_string(), false),
        None => (GITHUB_API.to_string(), true),
    }
}

fn target() -> Result<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => Ok("aarch64-apple-darwin"),
        ("linux", "x86_64") => Ok("x86_64-unknown-linux-gnu"),
        ("linux", "aarch64") => Ok("aarch64-unknown-linux-gnu"),
        (os, arch) => Err(Error::new(format!("no release build for {os} {arch}"))),
    }
}

fn parse_version(text: &str) -> Result<(u64, u64, u64)> {
    let bad = || Error::invalid(format!("not a version of the form X.Y.Z: {text}"));
    let parts = text
        .split('.')
        .map(|p| {
            let digits = !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
            if digits && (p == "0" || !p.starts_with('0')) {
                p.parse::<u64>().map_err(|_| bad())
            } else {
                Err(bad())
            }
        })
        .collect::<Result<Vec<u64>>>()?;
    match parts[..] {
        [major, minor, patch] => Ok((major, minor, patch)),
        _ => Err(bad()),
    }
}

fn tag_version(tag: &str) -> Result<(u64, u64, u64)> {
    tag.strip_prefix('v')
        .ok_or_else(|| Error::invalid(format!("a release tag looks like v0.2.0, not {tag}")))
        .and_then(parse_version)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn identity(path: &Path) -> Result<(u64, u64)> {
    let meta = std::fs::metadata(path).map_err(|e| Error::io(path, e))?;
    Ok((meta.dev(), meta.ino()))
}

// Removes the temp folder on every return, the error paths included.
struct Scratch(PathBuf);

impl Scratch {
    fn create(parent: &Path, name: &str) -> std::io::Result<Scratch> {
        let path = parent.join(format!(".{name}.update-{}", unique_tag()));
        std::fs::DirBuilder::new().mode(0o700).create(&path)?;
        Ok(Scratch(path))
    }

    fn beside(real: &Path) -> Result<Scratch> {
        let dir = real
            .parent()
            .ok_or_else(|| Error::new(format!("{} has no folder", real.display())))?;
        let name = real
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| NAME.to_string());
        match Scratch::create(dir, &name) {
            Ok(scratch) => Ok(scratch),
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                Err(Error::permission(format!(
                    "cannot write {}: run {NAME} update as the owner of {}",
                    dir.display(),
                    real.display()
                )))
            }
            Err(e) => Err(Error::io(dir, e)),
        }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn gh(cmd: &mut Command) -> Result<Output> {
    cmd.output().map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => {
            Error::not_found("install gh from https://cli.github.com, then run gh auth login")
        }
        _ => Error::new(format!("cannot run gh: {e}")),
    })
}

fn download(
    source: &str,
    tag: Option<&str>,
    pattern: &str,
    dir: &Path,
    missing: String,
) -> Result<()> {
    let mut cmd = Command::new("gh");
    cmd.args(["release", "download"]);
    if let Some(t) = tag {
        cmd.arg(t);
    }
    cmd.args(["--repo", source, "--pattern", pattern, "--dir"])
        .arg(dir);
    let out = gh(&mut cmd)?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
    // gh prints these when the release exists but holds no asset that the
    // pattern names.
    if err.contains("no assets match the file pattern") || err.contains("no assets to download") {
        return Err(Error::not_found(missing));
    }
    if !gh(Command::new("gh").args(["auth", "status"]))?
        .status
        .success()
    {
        return Err(Error::new(format!(
            "cannot download from {source}: run gh auth login"
        )));
    }
    Err(Error::new(format!("gh release download failed: {err}")))
}

enum Via {
    Gh,
    Https(Https),
}

// One asset of a release, as the release API lists it.
struct Asset {
    name: String,
    url: String,
}

struct Https {
    agent: ureq::Agent,
    api: String,
}

impl Https {
    fn new(source: &str) -> Https {
        let (api, https_only) = api();
        let agent = ureq::Agent::config_builder()
            .https_only(https_only)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_global(Some(Duration::from_secs(600)))
            .user_agent(format!("{NAME}/{CURRENT}"))
            .build()
            .new_agent();
        let api = format!("{api}/repos/{source}/releases");
        Https { agent, api }
    }

    // The assets of the release of `tag`, or of the latest release.
    fn assets(&self, source: &str, tag: Option<&str>) -> Result<Vec<Asset>> {
        let url = match tag {
            Some(t) => format!("{}/tags/{t}", self.api),
            None => format!("{}/latest", self.api),
        };
        let mut resp = self
            .agent
            .get(&url)
            .header("Accept", "application/vnd.github+json")
            .call()
            .map_err(|e| Error::new(format!("cannot reach the releases of {source}: {e}")))?;
        match resp.status().as_u16() {
            200 => {}
            404 => {
                let what = match tag {
                    Some(t) => format!("release {t} is not in {source}"),
                    None => format!("{source} has no release"),
                };
                return Err(Error::not_found(format!(
                    "{what}: for a private release repo, run {NAME} update --gh"
                )));
            }
            status @ (403 | 429) => {
                return Err(refused(
                    "the release lookup",
                    status,
                    &format!(": try again later, or run {NAME} update --gh"),
                ));
            }
            status => {
                return Err(Error::new(format!(
                    "GitHub answered {status} for the releases of {source}"
                )));
            }
        }
        let body = resp
            .body_mut()
            .with_config()
            .limit(API_LIMIT)
            .read_to_string()
            .map_err(|e| Error::new(format!("cannot read the release list of {source}: {e}")))?;
        let bad = || Error::new(format!("the release API of {source} gave no asset list"));
        let json: serde_json::Value = serde_json::from_str(&body).map_err(|_| bad())?;
        json.get("assets")
            .and_then(|a| a.as_array())
            .ok_or_else(bad)?
            .iter()
            .map(|a| {
                let name = a.get("name").and_then(|v| v.as_str());
                let url = a.get("browser_download_url").and_then(|v| v.as_str());
                match (name, url) {
                    (Some(name), Some(url)) => Ok(Asset {
                        name: name.to_string(),
                        url: url.to_string(),
                    }),
                    _ => Err(bad()),
                }
            })
            .collect()
    }

    fn download(&self, url: &str, name: &str, limit: u64) -> Result<Vec<u8>> {
        let mut resp = self
            .agent
            .get(url)
            .header("Accept", "application/octet-stream")
            .call()
            .map_err(|e| Error::new(format!("cannot download {name}: {e}")))?;
        match resp.status().as_u16() {
            200 => {}
            status @ (403 | 429) => {
                // gh downloads from the same asset host, so --gh is no way
                // around a refusal here.
                return Err(refused(
                    &format!("the download of {name}"),
                    status,
                    ": try again later",
                ));
            }
            status => {
                return Err(Error::new(format!(
                    "cannot download {name}: the server answered {status}"
                )));
            }
        }
        resp.body_mut()
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|e| Error::new(format!("cannot download {name}: {e}")))
    }
}

// GitHub answers 403 or 429 to an unauthenticated client past its hourly
// limit. A gh login raises the API limit, so only the lookup names --gh.
fn refused(what: &str, status: u16, advice: &str) -> Error {
    Error::new(format!(
        "GitHub refused {what} ({status}), often a rate limit{advice}"
    ))
}

type Checksums = (String, (u64, u64, u64), String, Vec<Asset>);

fn fetch_checksums(
    via: &Via,
    source: &str,
    tag: Option<&str>,
    wanted: Option<(u64, u64, u64)>,
    dir: &Path,
) -> Result<Checksums> {
    let missing = match tag {
        Some(t) => format!("release {t} has no checksum file"),
        None => "the latest release has no checksum file".to_string(),
    };
    let (version, sums, assets) = match via {
        Via::Gh => {
            download(source, tag, "az_*_checksums.txt", dir, missing)?;
            let (version, sums) = checksums(dir)?;
            (version, sums, Vec::new())
        }
        Via::Https(https) => {
            let assets = https.assets(source, tag)?;
            let found: Vec<(&str, &Asset)> = assets
                .iter()
                .filter_map(|a| Some((checksum_version(&a.name)?, a)))
                .collect();
            let (version, asset) = match &found[..] {
                [] => return Err(Error::not_found(missing)),
                [one] => *one,
                _ => {
                    return Err(Error::new(format!(
                        "the release holds {} checksum files, not one",
                        found.len()
                    )));
                }
            };
            let bytes = https.download(&asset.url, &asset.name, CHECKSUMS_LIMIT)?;
            let sums = String::from_utf8(bytes)
                .map_err(|_| Error::new(format!("{} is not text", asset.name)))?;
            (version.to_string(), sums, assets)
        }
    };
    let parsed = parse_version(&version)?;
    if let (Some(t), Some(w)) = (tag, wanted)
        && w != parsed
    {
        return Err(Error::new(format!(
            "release {t} holds the checksum file of {version}"
        )));
    }
    Ok((version, parsed, sums, assets))
}

fn checksum_version(name: &str) -> Option<&str> {
    name.strip_prefix("az_")?.strip_suffix("_checksums.txt")
}

fn checksums(dir: &Path) -> Result<(String, String)> {
    let found: Vec<(String, PathBuf)> = std::fs::read_dir(dir)
        .map_err(|e| Error::io(dir, e))?
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            let version = checksum_version(&name)?;
            Some((version.to_string(), entry.path()))
        })
        .collect();
    match &found[..] {
        [(version, path)] => {
            let text = std::fs::read_to_string(path).map_err(|e| Error::io(path, e))?;
            Ok((version.clone(), text))
        }
        _ => Err(Error::new(format!(
            "the release holds {} checksum files, not one",
            found.len()
        ))),
    }
}

fn unpack(archive: &[u8], scratch: &Path, name: &str, member: &str) -> Result<PathBuf> {
    let into = scratch.join("unpacked");
    std::fs::create_dir(&into).map_err(|e| Error::io(&into, e))?;
    let mut child = Command::new("tar")
        .args(["-xzf", "-", "-C"])
        .arg(&into)
        .arg(member)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::new(format!("cannot run tar: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        // A tar that stops early closes the pipe. Its exit status reports it.
        let _ = stdin.write_all(archive);
    }
    let out = child
        .wait_with_output()
        .map_err(|e| Error::new(format!("cannot run tar: {e}")))?;
    if !out.status.success() {
        return Err(Error::new(format!(
            "cannot unpack {name}: {}: {NAME} is unchanged",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let fresh = into.join(member);
    if !std::fs::symlink_metadata(&fresh).is_ok_and(|m| m.is_file()) {
        return Err(Error::new(format!(
            "{name} holds no {member} file: {NAME} is unchanged"
        )));
    }
    Ok(fresh)
}

#[cfg(test)]
mod tests {
    use super::{api_from, checksum_version, source_from};

    #[test]
    fn release_builds_ask_github_over_https_only() {
        assert_eq!(
            api_from(false, Some("http://127.0.0.1:9")),
            ("https://api.github.com".to_string(), true)
        );
        assert_eq!(
            api_from(false, None),
            ("https://api.github.com".to_string(), true)
        );
        assert_eq!(
            api_from(true, Some("http://127.0.0.1:9/")),
            ("http://127.0.0.1:9".to_string(), false)
        );
        assert_eq!(
            api_from(true, Some("")),
            ("https://api.github.com".to_string(), true)
        );
    }

    #[test]
    fn checksum_file_names_give_their_version() {
        assert_eq!(checksum_version("az_0.7.1_checksums.txt"), Some("0.7.1"));
        assert_eq!(checksum_version("az-x86_64-unknown-linux-gnu.tar.gz"), None);
    }

    #[test]
    fn release_builds_ignore_runtime_release_repo_override() {
        assert_eq!(
            source_from(false, Some("other/repo"), Some("owner/app")).unwrap(),
            "owner/app"
        );
        assert!(source_from(false, Some("other/repo"), None).is_err());
        assert_eq!(
            source_from(true, Some("acme/myapp"), None).unwrap(),
            "acme/myapp"
        );
    }
}
