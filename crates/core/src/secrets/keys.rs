use super::config_dir;
use super::crypto::{self, Payload};
use crate::{Error, Home, Result, git};
use age::pq::{Identity, Recipient};
use age::secrecy::ExposeSecret;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::str::FromStr;
use std::time::Duration;
use zeroize::Zeroizing;

pub const RECOVERY_TAG: &str = "recovery";

// How long a command waits for the keychain, `ag doctor` too: time enough
// to see the terminal line and answer the dialog at the Mac, as through
// Screen Sharing on a Mac with no monitor.
const KEY_WAIT: Duration = Duration::from_secs(60);

// Tests set A3T_KEYCHAIN_WAIT_MS; release builds ignore it.
fn key_wait(default: Duration) -> Duration {
    if cfg!(debug_assertions)
        && let Some(ms) = std::env::var("A3T_KEYCHAIN_WAIT_MS")
            .ok()
            .and_then(|v| v.parse().ok())
    {
        return Duration::from_millis(ms);
    }
    default
}

fn waiting_notice(place: &str, wait: Duration) -> String {
    format!(
        "ag: waiting on {place} for the machine key. macOS may be asking on the Mac's own screen whether this build of ag may read it: answer there with Always Allow. ag gives up after {}s",
        whole_seconds(wait)
    )
}

fn whole_seconds(wait: Duration) -> u64 {
    wait.as_secs_f32().ceil() as u64
}

fn no_answer(place: &str, wait: Duration) -> String {
    format!(
        "{place} gave no answer in {}s. macOS is likely waiting on a dialog on the Mac's own screen that asks to let ag read the key, which it asks after each new build of ag and which nobody sees over SSH. Answer it at the Mac with Always Allow, then run the command again",
        whole_seconds(wait)
    )
}

pub fn identity_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("identity"))
}

pub fn signing_key_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("signing"))
}

pub fn approved_signers_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("approved_signers"))
}

// On macOS the machine key lives in the keychain. A key that is still a
// file from an older a3t moves there the first time a command needs it.
// Without a keychain (Linux) the key stays a 0600 file.
pub fn load_identity() -> Result<Identity> {
    let file = identity_path()?;
    let Some(slot) = identity_slot()? else {
        return read_identity_file(&file);
    };
    match slot.find() {
        Ok(Some(text)) => parse_identity(&text, &slot.describe()),
        Ok(None) if file.exists() => {
            // A failed move keeps the file, so the command still works and
            // `ag doctor` reports the key as a file. Another process may
            // have moved it meanwhile, so the keychain is read again first.
            let _ = migrate_identity(&slot, &file);
            match slot.find() {
                Ok(Some(text)) => parse_identity(&text, &slot.describe()),
                _ => read_identity_file(&file),
            }
        }
        Ok(None) => Err(Error::new(format!(
            "no key in {}: run `ag key init`",
            slot.describe()
        ))),
        // A locked keychain, as over SSH, must not hide a key that is
        // still a file.
        Err(_) if file.exists() => read_identity_file(&file),
        Err(e) => Err(e),
    }
}

fn read_identity_file(path: &Path) -> Result<Identity> {
    let text = Zeroizing::new(
        std::fs::read_to_string(path)
            .map_err(|_| Error::new(format!("no key at {}: run `ag key init`", path.display())))?,
    );
    parse_identity(&text, &path.display().to_string())
}

fn parse_identity(text: &str, place: &str) -> Result<Identity> {
    Identity::from_str(text.trim()).map_err(|e| Error::new(format!("{place} holds no ag key: {e}")))
}

#[cfg(target_os = "macos")]
const IDENTITY_SERVICE: &str = "a3t machine key";

// The one place that holds a secret key: the macOS keychain, or a file that
// stands in for it in debug builds.
#[derive(Clone)]
enum KeySlot {
    #[cfg(target_os = "macos")]
    Keychain {
        account: String,
    },
    StandIn(PathBuf),
}

impl KeySlot {
    fn describe(&self) -> String {
        match self {
            #[cfg(target_os = "macos")]
            KeySlot::Keychain { .. } => "the keychain".to_string(),
            KeySlot::StandIn(path) => format!("the keychain stand-in {}", path.display()),
        }
    }

    // None only when no key is stored. Any other error is an error, so an
    // unreadable keychain never counts as an empty one.
    fn find(&self) -> Result<Option<Zeroizing<String>>> {
        self.find_within(key_wait(KEY_WAIT))
    }

    // A keychain read can wait without end: for a build of ag that the item
    // does not trust yet, macOS asks on the Mac's own screen, which nobody
    // sees over SSH. So the read runs aside and gives up after `wait`.
    fn find_within(&self, wait: Duration) -> Result<Option<Zeroizing<String>>> {
        let slot = self.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(slot.find_now());
        });
        // A read that answers at once prints nothing. One that waits says
        // so in the terminal where the command runs, since the dialog it
        // waits on may be on a screen nobody looks at.
        let notice_after = (wait / 3).min(Duration::from_secs(1));
        if let Ok(found) = rx.recv_timeout(notice_after) {
            return found;
        }
        eprintln!("{}", waiting_notice(&self.describe(), wait));
        match rx.recv_timeout(wait.saturating_sub(notice_after)) {
            Ok(found) => found,
            Err(_) => Err(Error::new(no_answer(&self.describe(), wait))),
        }
    }

    fn find_now(&self) -> Result<Option<Zeroizing<String>>> {
        match self {
            #[cfg(target_os = "macos")]
            KeySlot::Keychain { account } => {
                Ok(keychain_get(IDENTITY_SERVICE, account)?.map(Zeroizing::new))
            }
            KeySlot::StandIn(path) => match std::fs::read_to_string(path) {
                Ok(text) => Ok(Some(Zeroizing::new(text))),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(e.into()),
            },
        }
    }

    fn store(&self, secret: &str) -> Result<()> {
        match self {
            #[cfg(target_os = "macos")]
            KeySlot::Keychain { account } => keychain_add(IDENTITY_SERVICE, account, secret)
                .map_err(|e| {
                    Error::new(format!("cannot add the machine key to the keychain: {e}"))
                }),
            KeySlot::StandIn(path) => write_private(path, format!("{secret}\n").as_bytes()),
        }
    }

    // Stores the key, then reads it back, so a key is only ever counted as
    // stored once it can be read.
    fn store_checked(&self, secret: &str) -> Result<()> {
        self.store(secret)?;
        match self.find()? {
            Some(back) if back.trim() == secret.trim() => Ok(()),
            _ => Err(Error::new(format!(
                "the key read back from {} does not match the key that was stored",
                self.describe()
            ))),
        }
    }
}

// Tests and machines without a keychain set A3T_IDENTITY_KEYCHAIN_FILE to a
// file that stands in for the keychain item. Release builds ignore that
// variable, as they ignore A3T_RECOVERY_FILE. The account is the config
// folder, so two config folders on one Mac keep two keys.
fn identity_slot() -> Result<Option<KeySlot>> {
    if cfg!(debug_assertions)
        && let Some(path) = std::env::var_os("A3T_IDENTITY_KEYCHAIN_FILE")
    {
        return Ok(Some(KeySlot::StandIn(PathBuf::from(path))));
    }
    #[cfg(target_os = "macos")]
    {
        Ok(Some(KeySlot::Keychain {
            account: config_dir()?.display().to_string(),
        }))
    }
    #[cfg(not(target_os = "macos"))]
    {
        Ok(None)
    }
}

// Moves the key file into the slot. The file is removed only after the slot
// gives back the same key. A slot that already holds another key stops the
// move with nothing changed.
fn migrate_identity(slot: &KeySlot, file: &Path) -> Result<String> {
    let text = Zeroizing::new(std::fs::read_to_string(file)?);
    parse_identity(&text, &file.display().to_string())?;
    match slot.find()? {
        Some(existing) if existing.trim() == text.trim() => {
            std::fs::remove_file(file)?;
            Ok(format!(
                "removed {}: {} already holds the same key",
                file.display(),
                slot.describe()
            ))
        }
        Some(_) => Err(Error::new(format!(
            "{} and {} hold different keys. Nothing was changed: keep the key whose public key is in vault/recipients, and delete the other",
            slot.describe(),
            file.display()
        ))),
        None => {
            slot.store_checked(text.trim())?;
            std::fs::remove_file(file)?;
            Ok(format!(
                "key moved from {} into {}",
                file.display(),
                slot.describe()
            ))
        }
    }
}

// For `ag doctor`. It names where the key is, never the key.
pub fn identity_line() -> String {
    let file = match identity_path() {
        Ok(file) => file,
        Err(e) => return format!("machine key: {e}"),
    };
    let slot = match identity_slot() {
        Ok(Some(slot)) => slot,
        Ok(None) if file.exists() => {
            return format!(
                "machine key: a file at {}, as there is no keychain here",
                file.display()
            );
        }
        Ok(None) => return "machine key: none, run `ag key init`".to_string(),
        Err(e) => return format!("machine key: {e}"),
    };
    match (slot.find(), file.exists()) {
        (Ok(Some(_)), false) => format!("machine key: in {}", slot.describe()),
        (Ok(Some(stored)), true) => {
            let same = std::fs::read_to_string(&file)
                .map(Zeroizing::new)
                .is_ok_and(|text| text.trim() == stored.trim());
            if same {
                format!(
                    "machine key: in {}, and the same key is still a file at {}. Run `ag key init` to delete the file",
                    slot.describe(),
                    file.display()
                )
            } else {
                format!(
                    "machine key: in {}, and a different key is a file at {}. Keep the key whose public key is in vault/recipients, and delete the other",
                    slot.describe(),
                    file.display()
                )
            }
        }
        (Ok(None), true) => format!(
            "machine key: a file at {}. Run `ag key init` to move it into {}",
            file.display(),
            slot.describe()
        ),
        (Ok(None), false) => "machine key: none, run `ag key init`".to_string(),
        (Err(e), true) => format!(
            "machine key: cannot read {}: {e}. Commands use the file at {} until it can be read",
            slot.describe(),
            file.display()
        ),
        (Err(e), false) => format!("machine key: cannot read {}: {e}", slot.describe()),
    }
}

// One file per Mac in vault/recipients and vault/signers, so two Macs that
// join at the same time never edit the same file.
pub fn recipients(vault: &Path) -> Result<Vec<Recipient>> {
    let mut text = String::new();
    for file in files_in(&vault.join("recipients")) {
        text.push_str(&std::fs::read_to_string(file)?);
        text.push('\n');
    }
    let keys: Vec<Recipient> = text
        .lines()
        .filter_map(|l| l.split('#').next().map(str::trim))
        .filter(|l| !l.is_empty())
        .map(|l| {
            Recipient::from_str(l)
                .map_err(|e| Error::new(format!("bad recipient in vault/recipients: {e}")))
        })
        .collect::<Result<_>>()?;
    if keys.is_empty() {
        return Err(Error::new("vault/recipients is empty: run `ag key init`"));
    }
    Ok(keys)
}

pub fn init(home: &Home, machine: &str) -> Result<Vec<String>> {
    let vault = vault_of(home)?;
    let dir = config_dir()?;
    crate::fs_util::ensure_private_dir(&dir)?;
    let mut report = Vec::new();

    let path = identity_path()?;
    match identity_slot()? {
        None if !path.exists() => {
            write_private(
                &path,
                format!("{}\n", Identity::generate().to_string().expose_secret()).as_bytes(),
            )?;
            report.push(format!("key created at {}", path.display()));
        }
        None => {}
        Some(slot) if path.exists() => report.push(migrate_identity(&slot, &path)?),
        Some(slot) if slot.find()?.is_none() => {
            match slot.store_checked(Identity::generate().to_string().expose_secret()) {
                Ok(()) => report.push(format!("key created in {}", slot.describe())),
                // Another ag stored its key between the check and the add.
                // The keychain keeps one item per account, so use that key.
                Err(_) if slot.find()?.is_some() => {}
                Err(e) => return Err(e),
            }
        }
        Some(_) => {}
    }
    let tag = file_tag(machine)?;
    let public = load_identity()?.to_public().to_string();
    if put_file(&vault.join("recipients").join(&tag), &format!("{public}\n"))? {
        report.push(format!("{machine} added to vault/recipients. Run `ag secrets rotate` so old secrets open here too"));
    }

    let signing = signing_key_path()?;
    if !signing.exists() {
        let out = std::process::Command::new("ssh-keygen")
            .args(["-q", "-t", "ed25519", "-N", "", "-C"])
            .arg(format!("{machine}@a3t"))
            .arg("-f")
            .arg(&signing)
            .output()?;
        if !out.status.success() {
            return Err(Error::new(format!(
                "ssh-keygen failed: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            )));
        }
        report.push(format!("signing key created at {}", signing.display()));
    }
    let signer = signer_line(machine, &signing)?;
    if put_file(&vault.join("signers").join(&tag), &format!("{signer}\n"))? {
        report.push(format!("{machine} added to vault/signers"));
    }
    let fp = signer_fingerprint(&signer)?;
    if report.is_empty() {
        report.push(format!("{machine} already has its keys ({fp})"));
    } else {
        report.push(format!("signing key fingerprint: {fp}"));
    }
    Ok(report)
}

pub struct PendingSigner {
    pub line: String,
    pub fingerprint: String,
}

// Fetches into FETCH_HEAD without updating tracking refs or tags so an
// unverified remote tip never enters refs/remotes/origin/* or refs/tags/*.
pub fn pending_signer(home: &Home, machine: &str) -> Result<PendingSigner> {
    let vault = vault_of(home)?;
    let branch = git::branch(&vault)?;
    git::run(
        &vault,
        &[
            "fetch",
            "--quiet",
            "--no-tags",
            "--refmap=",
            "origin",
            &branch,
        ],
    )?;
    let spec = format!("FETCH_HEAD:signers/{}", file_tag(machine)?);
    let theirs = git::run(&vault, &["show", &spec])
        .map_err(|_| Error::new(format!("no signer for {machine} in the remote vault")))?;
    let prefix = format!("{machine}@a3t ");
    let raw = theirs
        .lines()
        .find(|l| l.starts_with(&prefix))
        .ok_or_else(|| Error::new(format!("signers/{machine} holds no signer for {machine}")))?;
    let (kind, blob) = ssh_public_key(raw)?;
    let fingerprint = key_fingerprint(kind, blob)?;
    let line = format!("{machine}@a3t namespaces=\"git\" {kind} {blob}");
    Ok(PendingSigner { line, fingerprint })
}

pub fn approve(home: &Home, machine: &str, expected_fingerprint: &str) -> Result<String> {
    let pending = pending_signer(home, machine)?;
    let expected = expected_fingerprint.trim();
    if pending.fingerprint != expected {
        return Err(Error::new(format!(
            "fingerprint mismatch for {machine}: remote has {}, expected {expected}. Nothing was approved",
            pending.fingerprint
        )));
    }
    crate::fs_util::ensure_private_dir(&config_dir()?)?;
    add_line(&approved_signers_path()?, &pending.line, &pending.line)?;
    Ok(format!(
        "approved {machine} ({}): its vault commits are now trusted on this machine",
        pending.fingerprint
    ))
}

fn ssh_public_key(line: &str) -> Result<(&str, &str)> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let key_idx = tokens
        .iter()
        .enumerate()
        .skip(1)
        .find(|(_, t)| {
            !t.contains('=')
                && (t.starts_with("ssh-") || t.starts_with("ecdsa-") || t.starts_with("sk-"))
        })
        .map(|(i, _)| i)
        .ok_or_else(|| Error::new("signer line holds no SSH public key"))?;
    let (Some(kind), Some(blob)) = (tokens.get(key_idx), tokens.get(key_idx + 1)) else {
        return Err(Error::new("signer line holds an incomplete SSH public key"));
    };
    Ok((*kind, *blob))
}

fn key_fingerprint(kind: &str, blob: &str) -> Result<String> {
    let mut child = std::process::Command::new("ssh-keygen")
        .args(["-lf", "-", "-E", "sha256"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::new(format!("cannot run ssh-keygen: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        writeln!(stdin, "{kind} {blob}")?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(Error::new(format!(
            "ssh-keygen fingerprint failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    stdout
        .split_whitespace()
        .find(|tok| tok.starts_with("SHA256:"))
        .map(str::to_string)
        .ok_or_else(|| Error::new("ssh-keygen returned no SHA256 fingerprint"))
}

pub fn signer_fingerprint(line: &str) -> Result<String> {
    let (kind, blob) = ssh_public_key(line)?;
    key_fingerprint(kind, blob)
}

pub fn recovery(home: &Home) -> Result<Vec<String>> {
    let vault = vault_of(home)?;
    let slot = vault.join("recipients").join(RECOVERY_TAG);
    if slot.exists() || find_recovery()?.is_some() {
        return Err(Error::new(
            "a recovery key already exists, in the vault or in the keychain. It is never replaced",
        ));
    }
    let identity = Identity::generate();
    put_file(&slot, &format!("{}\n", identity.to_public()))?;
    let cleanup = || {
        let _ = std::fs::remove_file(&slot);
    };
    let probe = b"a3t recovery check".to_vec();
    let sealed = match recipients(&vault)
        .and_then(|recs| crypto::seal(&recs, &Payload::value(probe.clone())))
    {
        Ok(sealed) => sealed,
        Err(e) => {
            cleanup();
            return Err(e);
        }
    };
    if let Err(e) = store_recovery(identity.to_string().expose_secret()) {
        cleanup();
        return Err(e);
    }

    let stored = Identity::from_str(read_recovery()?.trim())
        .map_err(|e| Error::new(format!("the stored recovery key does not parse: {e}")))?;
    match crypto::open(&stored, &sealed)? {
        Payload::Value(bytes) if bytes.as_slice() == probe.as_slice() => {}
        _ => return Err(Error::new("the recovery key failed its test decrypt")),
    }
    Ok(vec![
        "recovery key stored and proven by a test decrypt".to_string(),
        "run `ag secrets rotate` so every secret also opens with it".to_string(),
    ])
}

fn vault_of(home: &Home) -> Result<PathBuf> {
    let vault = home.vault();
    if !vault.join(".git").exists() {
        return Err(Error::new(format!(
            "no vault at {}: run `ag setup`",
            vault.display()
        )));
    }
    Ok(vault)
}

pub(crate) fn signer_line(machine: &str, key: &Path) -> Result<String> {
    let public = std::fs::read_to_string(key.with_extension("pub"))?;
    let mut fields = public.split_whitespace();
    let (Some(kind), Some(blob)) = (fields.next(), fields.next()) else {
        return Err(Error::new("the signing public key is malformed"));
    };
    Ok(format!("{machine}@a3t namespaces=\"git\" {kind} {blob}"))
}

pub fn files_in(dir: &Path) -> Vec<PathBuf> {
    let mut files: Vec<PathBuf> = std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_file())
                .collect()
        })
        .unwrap_or_default();
    files.sort();
    files
}

fn file_tag(machine: &str) -> Result<String> {
    let tag: String = machine
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>()
        .to_lowercase();
    if tag.is_empty() || tag == RECOVERY_TAG {
        return Err(Error::new(format!(
            "machine name {machine:?} cannot name a key file"
        )));
    }
    Ok(tag)
}

fn put_file(path: &Path, text: &str) -> Result<bool> {
    if std::fs::read_to_string(path).is_ok_and(|t| t == text) {
        return Ok(false);
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, text)?;
    Ok(true)
}

fn add_line(path: &Path, needle: &str, line: &str) -> Result<bool> {
    let existing = std::fs::read_to_string(path).unwrap_or_default();
    if existing.lines().any(|l| l.contains(needle)) {
        return Ok(false);
    }
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    if !existing.is_empty() && !existing.ends_with('\n') {
        file.write_all(b"\n")?;
    }
    writeln!(file, "{line}")?;
    Ok(true)
}

fn write_private(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

#[cfg(target_os = "macos")]
const KEYCHAIN_SERVICE: &str = "a3t recovery key";
#[cfg(target_os = "macos")]
const KEYCHAIN_ACCOUNT: &str = "a3t";

// Tests and machines without a keychain store the recovery key in a file
// named by A3T_RECOVERY_FILE instead. Release builds ignore that variable,
// so a real recovery key only ever lands in the keychain.
fn recovery_file() -> Option<std::ffi::OsString> {
    if cfg!(debug_assertions) {
        std::env::var_os("A3T_RECOVERY_FILE")
    } else {
        None
    }
}

fn store_recovery(secret: &str) -> Result<()> {
    if let Some(path) = recovery_file() {
        return write_private(Path::new(&path), format!("{secret}\n").as_bytes());
    }
    keychain_store(secret)
}

fn read_recovery() -> Result<String> {
    find_recovery()?.ok_or_else(|| Error::new("no recovery key is stored"))
}

// None only when no key is stored. Any other read error stops recovery,
// so an unreadable keychain never counts as an empty one.
fn find_recovery() -> Result<Option<String>> {
    if let Some(path) = recovery_file() {
        return match std::fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        };
    }
    keychain_find()
}

#[cfg(target_os = "macos")]
fn keychain_store(secret: &str) -> Result<()> {
    keychain_add(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, secret).map_err(|e| {
        Error::new(format!(
            "cannot add the recovery key to the keychain, it is never replaced: {e}"
        ))
    })
}

#[cfg(target_os = "macos")]
fn keychain_find() -> Result<Option<String>> {
    keychain_get(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
}

#[cfg(target_os = "macos")]
fn keychain_add(service: &str, account: &str, secret: &str) -> std::result::Result<(), String> {
    use security_framework::os::macos::keychain::SecKeychain;
    SecKeychain::default()
        .and_then(|k| k.add_generic_password(service, account, secret.as_bytes()))
        .map(|_| ())
        .map_err(|e| keychain_failure(e.code(), &e.to_string()))
}

#[cfg(target_os = "macos")]
fn keychain_get(service: &str, account: &str) -> Result<Option<String>> {
    const NOT_FOUND: i32 = -25300;
    match security_framework::passwords::get_generic_password(service, account) {
        Ok(bytes) => String::from_utf8(bytes)
            .map(Some)
            .map_err(|_| Error::new("the keychain item is not text")),
        Err(e) if e.code() == NOT_FOUND => Ok(None),
        Err(e) => Err(Error::new(format!(
            "cannot read the keychain: {}",
            keychain_failure(e.code(), &e.to_string())
        ))),
    }
}

// What a keychain error means, and for a locked keychain how to unlock it.
// Over SSH macOS cannot show the password dialog, so a locked login
// keychain answers "user interaction is not allowed". The key never moves
// out of the keychain for that: the person unlocks it in the shell.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn keychain_failure(code: i32, message: &str) -> String {
    // errSecInteractionNotAllowed, errSecAuthFailed, errSecNoDefaultKeychain
    // and errSecNotAvailable.
    const LOCKED: [i32; 4] = [-25308, -25293, -25307, -25291];
    if LOCKED.contains(&code) {
        format!(
            "the login keychain is locked, as it is over SSH, and macOS cannot ask for its password here ({message}). Unlock it in this shell with `security unlock-keychain ~/Library/Keychains/login.keychain-db`, then run the command again. An agent started from this shell after that reads the key too"
        )
    } else {
        format!("{message} (error {code})")
    }
}

#[cfg(not(target_os = "macos"))]
fn keychain_store(_: &str) -> Result<()> {
    Err(Error::new(
        "recovery key storage uses the macOS keychain. Run `ag key recovery` on macOS",
    ))
}

#[cfg(not(target_os = "macos"))]
fn keychain_find() -> Result<Option<String>> {
    Err(Error::new(
        "recovery key storage uses the macOS keychain. Run `ag key recovery` on macOS",
    ))
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_command_waits_a_minute_for_the_keychain() {
        let notice = super::waiting_notice("the keychain", super::KEY_WAIT);
        assert!(notice.contains("gives up after 60s"), "{notice}");
        let given_up = super::no_answer("the keychain", super::KEY_WAIT);
        assert!(given_up.contains("no answer in 60s"), "{given_up}");
    }

    #[test]
    fn a_locked_keychain_says_how_to_unlock_it() {
        let locked = super::keychain_failure(-25308, "User interaction is not allowed.");
        assert!(locked.contains("security unlock-keychain"), "{locked}");
        assert!(
            locked.contains("User interaction is not allowed."),
            "{locked}"
        );
        let other = super::keychain_failure(-34018, "A required entitlement isn't present.");
        assert!(!other.contains("unlock"), "{other}");
        assert!(other.contains("-34018"), "{other}");
    }

    use super::{KeySlot, migrate_identity, ssh_public_key};
    use age::pq::Identity;
    use age::secrecy::ExposeSecret;
    use std::path::PathBuf;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("a3t-keys-{name}-{}", crate::fs_util::unique_tag()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn new_key() -> String {
        Identity::generate().to_string().expose_secret().to_string()
    }

    #[test]
    fn migrate_moves_the_file_into_an_empty_slot() {
        let dir = scratch("move");
        let file = dir.join("identity");
        let key = new_key();
        std::fs::write(&file, format!("{key}\n")).unwrap();
        let slot = KeySlot::StandIn(dir.join("keychain"));

        let report = migrate_identity(&slot, &file).unwrap();
        assert!(report.contains("key moved"), "{report}");
        assert!(!file.exists());
        assert_eq!(slot.find().unwrap().unwrap().trim(), key);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrate_removes_a_file_that_repeats_the_stored_key() {
        let dir = scratch("same");
        let file = dir.join("identity");
        let key = new_key();
        std::fs::write(&file, &key).unwrap();
        let slot = KeySlot::StandIn(dir.join("keychain"));
        slot.store(&key).unwrap();

        let report = migrate_identity(&slot, &file).unwrap();
        assert!(report.contains("already holds the same key"), "{report}");
        assert!(!file.exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrate_changes_nothing_when_the_keys_differ() {
        let dir = scratch("differ");
        let file = dir.join("identity");
        let (stored, other) = (new_key(), new_key());
        std::fs::write(&file, &other).unwrap();
        let slot = KeySlot::StandIn(dir.join("keychain"));
        slot.store(&stored).unwrap();

        let err = migrate_identity(&slot, &file).unwrap_err().to_string();
        assert!(err.contains("different keys"), "{err}");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), other);
        assert_eq!(slot.find().unwrap().unwrap().trim(), stored);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrate_keeps_the_file_when_the_slot_cannot_store() {
        let dir = scratch("nostore");
        let file = dir.join("identity");
        let key = new_key();
        std::fs::write(&file, &key).unwrap();
        let slot = KeySlot::StandIn(dir.join("missing-folder/keychain"));

        assert!(migrate_identity(&slot, &file).is_err());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), key);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn migrate_refuses_a_file_that_holds_no_key() {
        let dir = scratch("bad");
        let file = dir.join("identity");
        std::fs::write(&file, "not a key\n").unwrap();
        let slot = KeySlot::StandIn(dir.join("keychain"));

        assert!(migrate_identity(&slot, &file).is_err());
        assert!(file.exists());
        assert!(slot.find().unwrap().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn ssh_public_key_skips_principal_and_options_with_key_prefixes() {
        let blob = "AAAAC3NzaC1lZDI1NTE5AAAAIMockKeyBlobForUnitTestOnly";
        for (line, expected_kind) in [
            (
                format!("ssh-box@a3t namespaces=\"git\" ssh-ed25519 {blob}"),
                "ssh-ed25519",
            ),
            (
                format!("ecdsa-mac@a3t namespaces=\"git\" ecdsa-sha2-nistp256 {blob}"),
                "ecdsa-sha2-nistp256",
            ),
            (
                format!("sk-mac@a3t namespaces=\"ssh-git\" sk-ssh-ed25519@openssh.com {blob}"),
                "sk-ssh-ed25519@openssh.com",
            ),
            (format!("ssh-box@a3t ssh-ed25519 {blob}"), "ssh-ed25519"),
        ] {
            let (kind, parsed_blob) = ssh_public_key(&line).unwrap();
            assert_eq!(kind, expected_kind, "line: {line}");
            assert_eq!(parsed_blob, blob, "line: {line}");
        }
    }
}
