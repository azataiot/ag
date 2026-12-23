use super::config_dir;
use super::crypto::{self, Payload};
use crate::{Error, Result};
use age::pq::Identity;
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

// Tests set AG_KEYCHAIN_WAIT_MS; release builds ignore it.
fn key_wait(default: Duration) -> Duration {
    if cfg!(debug_assertions)
        && let Some(ms) = crate::env::var("AG_KEYCHAIN_WAIT_MS").and_then(|v| v.parse().ok())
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

// Whether a key file is there. A link that leads nowhere is there, and a file
// that cannot be looked up is an error: taken as absent, either would lead to
// a second key, and what is sealed to the first one would stop opening.
pub(crate) fn key_file_there(file: &Path) -> Result<bool> {
    match std::fs::symlink_metadata(file) {
        Ok(_) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(Error::new(format!(
            "cannot tell whether a key file is at {}: {e}. Make it readable for your user, then run the command again",
            file.display()
        ))),
    }
}

// On macOS the machine key lives in the keychain. A key that is still a
// file from an older a3t moves there the first time a command needs it.
// Without a keychain (Linux) the key stays a 0600 file.
pub fn load_identity() -> Result<Identity> {
    load_from(identity_slot()?.as_ref(), &identity_path()?)
}

fn load_from(slot: Option<&KeySlot>, file: &Path) -> Result<Identity> {
    let Some(slot) = slot else {
        return read_identity_file(file);
    };
    match slot.find() {
        Ok(Some(text)) => parse_identity(&text, &slot.describe()),
        Ok(None) if key_file_there(file)? => {
            // A failed move keeps the file, so the command still works and
            // `ag doctor` reports the key as a file. Another process may
            // have moved it meanwhile, so the keychain is read again first.
            let _ = migrate_identity(slot, file);
            match slot.find() {
                Ok(Some(text)) => parse_identity(&text, &slot.describe()),
                _ => read_identity_file(file),
            }
        }
        Ok(None) => Err(Error::new(format!(
            "no key in {}: run `ag key init`",
            slot.describe()
        ))),
        // A locked keychain, as over SSH, must not hide a key that is
        // still a file.
        Err(locked) => match key_file_there(file) {
            Ok(true) => read_identity_file(file),
            Ok(false) => Err(locked),
            Err(hidden) => Err(Error::new(format!("{locked}. Also, {hidden}"))),
        },
    }
}

fn read_identity_file(path: &Path) -> Result<Identity> {
    if !key_file_there(path)? {
        return Err(Error::new(format!(
            "no key at {}: run `ag key init`",
            path.display()
        )));
    }
    let text =
        Zeroizing::new(std::fs::read_to_string(path).map_err(|e| unreadable_key_file(path, &e))?);
    parse_identity(&text, &path.display().to_string())
}

fn unreadable_key_file(path: &Path, e: &std::io::Error) -> Error {
    Error::new(format!(
        "cannot read the key file at {}: {e}. Keep it and make it readable for your user",
        path.display()
    ))
}

fn parse_identity(text: &str, place: &str) -> Result<Identity> {
    Identity::from_str(text.trim()).map_err(|e| Error::new(format!("{place} holds no ag key: {e}")))
}

#[cfg(target_os = "macos")]
const IDENTITY_SERVICE: &str = "ag machine key";
// The name an older ag stored the key under. It is still read for one
// release.
#[cfg(target_os = "macos")]
const LEGACY_IDENTITY_SERVICE: &str = "a3t machine key";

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
            KeySlot::Keychain { account } => Ok(keychain_get_or_former(
                (IDENTITY_SERVICE, account.as_str()),
                (LEGACY_IDENTITY_SERVICE, account.as_str()),
            )?
            .map(Zeroizing::new)),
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

// Tests and machines without a keychain set AG_IDENTITY_KEYCHAIN_FILE to a
// file that stands in for the keychain item. Release builds ignore that
// variable, as they ignore AG_RECOVERY_FILE. The account is the config
// folder, so two config folders on one Mac keep two keys.
fn identity_slot() -> Result<Option<KeySlot>> {
    if cfg!(debug_assertions)
        && let Some(path) = crate::env::var_os("AG_IDENTITY_KEYCHAIN_FILE")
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
    let text =
        Zeroizing::new(std::fs::read_to_string(file).map_err(|e| unreadable_key_file(file, &e))?);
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
            "{} and {} hold different keys. Nothing was changed. Keep both: each can be the only key that opens a secret. `ag doctor` compares each with the device that this machine registered",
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

// What `ag doctor` says of the machine key. It names where the key is, never
// the key. A key file beside a keychain is a failure: any program of the
// user can read it.
pub struct IdentityCheck {
    pub line: String,
    pub failed: bool,
    // The public parts of the two keys, when the keychain and the file hold
    // different ones. None for a text that is no ag key.
    differ: Option<[Option<String>; 2]>,
}

impl IdentityCheck {
    // The line, and for two different keys which one the registered device of
    // this machine has. That does not show that the other has no use.
    pub fn compared(self, registered: Option<&str>) -> String {
        let Some([keychain, file]) = self.differ else {
            return self.line;
        };
        let Some(registered) = registered else {
            return format!(
                "{} This machine's device is not known now: when the ag server answers, run `ag doctor` again to compare the public part of each key with it",
                self.line
            );
        };
        let says = |public: Option<String>| match public {
            Some(public) if public == registered.trim() => "matches",
            Some(_) => "does not match",
            None => "holds no ag key",
        };
        format!(
            "{} The public part of each key against the device that this machine registered: keychain: {}, file: {}",
            self.line,
            says(keychain),
            says(file)
        )
    }
}

// None when there is nothing to say. With no server and no key file, the
// keychain is not read, as macOS can answer a read with a dialog.
pub fn check_identity(with_server: bool) -> Option<IdentityCheck> {
    let places = identity_path().and_then(|file| Ok((file, identity_slot()?)));
    let check = match places {
        Ok((file, _)) if !with_server && matches!(key_file_there(&file), Ok(false)) => return None,
        Ok((file, slot)) => check_places(slot.as_ref(), &file),
        Err(e) => IdentityCheck {
            line: format!("machine key: {e}"),
            failed: false,
            differ: None,
        },
    };
    Some(check).filter(|c| with_server || c.failed)
}

fn public_part(text: &str) -> Option<String> {
    Some(
        Identity::from_str(text.trim())
            .ok()?
            .to_public()
            .to_string(),
    )
}

fn check_places(slot: Option<&KeySlot>, file: &Path) -> IdentityCheck {
    let fine = |text: String| IdentityCheck {
        line: format!("machine key: {text}"),
        failed: false,
        differ: None,
    };
    let wrong = |text: String| IdentityCheck {
        line: format!("error: machine key: {text}"),
        failed: true,
        differ: None,
    };
    let at = file.display();
    let there = match key_file_there(file) {
        Ok(there) => there,
        Err(e) => return wrong(e.to_string()),
    };
    let Some(slot) = slot else {
        return fine(if there {
            format!("a file at {at}, as there is no keychain here")
        } else {
            "none, run `ag key init`".to_string()
        });
    };
    let place = slot.describe();
    match (slot.find(), there) {
        (Ok(Some(_)), false) => fine(format!("in {place}")),
        (Ok(Some(stored)), true) => match std::fs::read_to_string(file).map(Zeroizing::new) {
            Ok(text) if text.trim() == stored.trim() => wrong(format!(
                "in {place}, and the same key is still a file at {at}. Run `ag key init` to delete the file"
            )),
            Ok(text) => IdentityCheck {
                differ: Some([public_part(&stored), public_part(&text)]),
                ..wrong(format!(
                    "in {place}, and a different key is a file at {at}. Commands use the one in {place}. Keep both: each can be the only key that opens a secret, such as one of another environment or an older version."
                ))
            },
            Err(e) => wrong(format!(
                "in {place}, and the file at {at} cannot be read: {e}. Keep it, make it readable for your user, then run `ag doctor` again"
            )),
        },
        (Ok(None), true) => wrong(format!(
            "a file at {at}. Run `ag key init` to move it into {place}"
        )),
        (Ok(None), false) => fine("none, run `ag key init`".to_string()),
        (Err(e), true) => wrong(format!(
            "cannot read {place}: {e}. Commands use the file at {at} until it can be read. Then run `ag key init`: it moves the key, or deletes the file when the keychain holds the same key"
        )),
        (Err(e), false) => fine(format!("cannot read {place}: {e}")),
    }
}

// This machine's key and signing key, made where they are missing: the key
// in the keychain (a 0600 file without one) and the signing key beside the
// config. Registering the machine on the ag server is the caller's.
pub fn init(machine: &str) -> Result<Vec<String>> {
    let dir = config_dir()?;
    crate::fs_util::ensure_private_dir(&dir)?;
    let mut report = Vec::new();

    report.extend(ensure_identity(
        identity_slot()?.as_ref(),
        &identity_path()?,
    )?);
    // The key must load before anything is registered with it.
    load_identity()?;

    let signing = signing_key_path()?;
    if !key_file_there(&signing)? {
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
    let fp = signer_fingerprint(&signer_line(machine, &signing)?)?;
    if report.is_empty() {
        report.push(format!("{machine} already has its keys ({fp})"));
    } else {
        report.push(format!("signing key fingerprint: {fp}"));
    }
    Ok(report)
}

// Makes the machine key where there is none, and moves a key file into the
// slot. Says what it did.
fn ensure_identity(slot: Option<&KeySlot>, path: &Path) -> Result<Option<String>> {
    let there = key_file_there(path)?;
    Ok(match slot {
        None if !there => {
            write_private(
                path,
                format!("{}\n", Identity::generate().to_string().expose_secret()).as_bytes(),
            )?;
            Some(format!("key created at {}", path.display()))
        }
        None => None,
        Some(slot) if there => Some(migrate_identity(slot, path)?),
        Some(slot) if slot.find()?.is_none() => {
            match slot.store_checked(Identity::generate().to_string().expose_secret()) {
                Ok(()) => Some(format!("key created in {}", slot.describe())),
                // Another ag stored its key between the check and the add.
                // The keychain keeps one item per account, so use that key.
                Err(_) if slot.find()?.is_some() => None,
                Err(e) => return Err(e),
            }
        }
        Some(_) => None,
    })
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

// A new offline recovery key, stored in the keychain and proven there by a
// test decrypt. An existing key is never replaced. Registering its public
// half on the ag server is the caller's.
pub fn recovery() -> Result<Vec<String>> {
    if find_recovery()?.is_some() {
        return Err(Error::new(
            "a recovery key already exists in the keychain. It is never replaced: run `ag devices recovery` to register it",
        ));
    }
    let identity = Identity::generate();
    let probe = b"a3t recovery check".to_vec();
    let sealed = crypto::seal(&[identity.to_public()], &Payload::value(probe.clone()))?;
    store_recovery(identity.to_string().expose_secret())?;

    let stored = Identity::from_str(read_recovery()?.trim())
        .map_err(|e| Error::new(format!("the stored recovery key does not parse: {e}")))?;
    match crypto::open(&stored, &sealed)? {
        Payload::Value(bytes) if bytes.as_slice() == probe.as_slice() => {}
        _ => return Err(Error::new("the recovery key failed its test decrypt")),
    }
    Ok(vec![
        "recovery key stored and proven by a test decrypt".to_string(),
    ])
}

// The public half of the stored recovery key, or None when none is stored.
pub fn recovery_public() -> Result<Option<String>> {
    let Some(text) = find_recovery()? else {
        return Ok(None);
    };
    let text = Zeroizing::new(text);
    let identity = Identity::from_str(text.trim())
        .map_err(|e| Error::new(format!("the stored recovery key does not parse: {e}")))?;
    Ok(Some(identity.to_public().to_string()))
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
const KEYCHAIN_SERVICE: &str = "ag recovery key";
#[cfg(target_os = "macos")]
const KEYCHAIN_ACCOUNT: &str = "ag";
// The names an older ag stored the recovery key under, still read for one
// release.
#[cfg(target_os = "macos")]
const LEGACY_KEYCHAIN_SERVICE: &str = "a3t recovery key";
#[cfg(target_os = "macos")]
const LEGACY_KEYCHAIN_ACCOUNT: &str = "a3t";

// Tests and machines without a keychain store the recovery key in a file
// named by AG_RECOVERY_FILE instead. Release builds ignore that variable,
// so a real recovery key only ever lands in the keychain.
fn recovery_file() -> Option<std::ffi::OsString> {
    if cfg!(debug_assertions) {
        crate::env::var_os("AG_RECOVERY_FILE")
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
    keychain_get_or_former(
        (KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT),
        (LEGACY_KEYCHAIN_SERVICE, LEGACY_KEYCHAIN_ACCOUNT),
    )
}

// An item under its current name, else under the name an older ag gave it.
// An item found only under the former name is copied under the current one,
// so that a later release, which reads only that, still finds it. The
// former item stays, so a copy that fails loses nothing.
#[cfg(target_os = "macos")]
fn keychain_get_or_former(
    (service, account): (&str, &str),
    (former_service, former_account): (&str, &str),
) -> Result<Option<String>> {
    if let Some(found) = keychain_get(service, account)? {
        return Ok(Some(found));
    }
    let Some(found) = keychain_get(former_service, former_account)? else {
        return Ok(None);
    };
    let _ = keychain_add(service, account, &found);
    Ok(Some(found))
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

    use super::{
        KeySlot, check_places, ensure_identity, load_from, migrate_identity, ssh_public_key,
    };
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
    fn a_key_file_is_fine_where_there_is_no_keychain() {
        let dir = scratch("nokeychain");
        let file = dir.join("identity");
        let none = check_places(None, &file);
        assert_eq!(none.line, "machine key: none, run `ag key init`");
        assert!(!none.failed);

        std::fs::write(&file, new_key()).unwrap();
        let found = check_places(None, &file);
        assert_eq!(
            found.line,
            format!(
                "machine key: a file at {}, as there is no keychain here",
                file.display()
            )
        );
        assert!(!found.failed);
        std::fs::remove_dir_all(dir).unwrap();
    }

    // Runs `with` while the folder of a key file cannot be searched.
    fn hidden(name: &str, with: impl Fn(&KeySlot, &std::path::Path)) {
        use std::os::unix::fs::PermissionsExt;
        let dir = scratch(name);
        let folder = dir.join("config");
        std::fs::create_dir(&folder).unwrap();
        let file = folder.join("identity");
        let key = new_key();
        std::fs::write(&file, &key).unwrap();
        let slot = KeySlot::StandIn(dir.join("keychain"));
        let mode = |m| std::fs::set_permissions(&folder, PermissionsExt::from_mode(m)).unwrap();
        mode(0o400);
        let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| with(&slot, &file)));
        mode(0o700);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), key);
        std::fs::remove_dir_all(dir).unwrap();
        if let Err(panic) = ran {
            std::panic::resume_unwind(panic);
        }
    }

    #[test]
    fn doctor_does_not_take_a_hidden_key_file_as_absent() {
        hidden("hidden-doctor", |slot, file| {
            for slot in [Some(slot), None] {
                let found = check_places(slot, file);
                assert!(found.failed, "{}", found.line);
                assert!(found.line.contains("cannot tell"), "{}", found.line);
            }
        });
    }

    #[test]
    fn a_hidden_key_file_never_leads_to_a_second_key() {
        hidden("hidden-init", |slot, file| {
            for with in [Some(slot), None] {
                let err = ensure_identity(with, file).unwrap_err().to_string();
                assert!(err.contains("cannot tell"), "{err}");
                assert!(slot.find().unwrap().is_none(), "a second key was stored");
            }
        });
    }

    #[test]
    fn a_command_says_that_it_cannot_look_up_the_key_file() {
        hidden("hidden-load", |slot, file| {
            for slot in [Some(slot), None] {
                let err = load_from(slot, file).err().unwrap().to_string();
                assert!(err.contains("cannot"), "{err}");
                assert!(!err.contains("run `ag key init`"), "{err}");
            }
        });
    }

    #[test]
    fn a_locked_keychain_and_a_hidden_key_file_are_both_named() {
        hidden("hidden-locked", |_, file| {
            let locked = scratch("locked");
            let err = load_from(Some(&KeySlot::StandIn(locked.clone())), file)
                .err()
                .unwrap()
                .to_string();
            std::fs::remove_dir_all(locked).unwrap();
            assert!(err.contains("cannot tell"), "{err}");
            assert!(err.contains("directory"), "{err}");
        });
    }

    // Such as a key kept on a volume that is not mounted now.
    #[test]
    fn a_link_that_leads_nowhere_never_leads_to_a_second_key() {
        let dir = scratch("dangling");
        let file = dir.join("identity");
        std::os::unix::fs::symlink(dir.join("volume/identity"), &file).unwrap();
        let slot = KeySlot::StandIn(dir.join("keychain"));

        let err = ensure_identity(Some(&slot), &file).unwrap_err().to_string();
        assert!(slot.find().unwrap().is_none(), "{err}");
        assert!(check_places(Some(&slot), &file).failed);
        assert!(load_from(Some(&slot), &file).is_err());
        std::fs::remove_dir_all(dir).unwrap();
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
