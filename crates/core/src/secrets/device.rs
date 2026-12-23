// A device's public keys and the signatures that make a client trust them.
//
// On an ag server a device is a machine's age recipient and SSH signing key,
// sent in a card that the machine signs with that key. The server keeps the
// cards but its word counts for nothing: a client trusts a device only when
// a key it already trusts signed the card. The keys it trusts from the start
// are its own and the ones the former `ag key approve` put in approved_signers, so the
// machines that the git vault trusted keep that trust. Another device
// becomes trusted when a trusted device signs its card, with
// `ag devices trust`. A recovery key has no signing key of its own: the
// device that adds it signs its card, and it is trusted when that device is.
//
// Every version of a secret is signed the same way, over its scope, name,
// version and the SHA-256 of its ciphertext, so a server cannot forge a
// value or move one to another place.

use super::keys;
use crate::server::db::{Device, DeviceKind};
use crate::{Error, Result};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

// The SSH signature namespaces, so a signature made for one purpose never
// passes for another, nor for a git commit.
pub const CARD: &str = "ag-device";
pub const VOUCH: &str = "ag-device-trust";
pub const SECRET: &str = "ag-secret";

// The text a device card's signature covers.
pub fn card_text(device: &DeviceCard<'_>) -> String {
    format!(
        "ag device v1\nperson: {}\nname: {}\nkind: {}\nrecipient: {}\nsigner: {}\n",
        device.person,
        device.name,
        device.kind.as_str(),
        device.recipient,
        device.signer
    )
}

// The text that one device signs to vouch for another's card.
pub fn vouch_text(card: &str) -> String {
    format!("ag device trust v1\n{card}")
}

// The parts of a card, borrowed from a device or a new one.
pub struct DeviceCard<'a> {
    pub person: &'a str,
    pub name: &'a str,
    pub kind: DeviceKind,
    pub recipient: &'a str,
    pub signer: &'a str,
}

impl<'a> From<&'a Device> for DeviceCard<'a> {
    fn from(d: &'a Device) -> Self {
        DeviceCard {
            person: &d.person,
            name: &d.name,
            kind: d.kind,
            recipient: &d.recipient,
            signer: &d.signer,
        }
    }
}

// The text one version of a secret's signature covers. A pin names the
// version it points at; the others name the SHA-256 of their ciphertext.
#[allow(clippy::too_many_arguments)]
pub fn version_text(
    scope: &str,
    env: &str,
    name: &str,
    version: &str,
    kind: &str,
    target: Option<&str>,
    ciphertext: Option<&[u8]>,
) -> String {
    use sha2::{Digest, Sha256};
    let digest = ciphertext
        .map(|c| hex(&Sha256::digest(c)))
        .unwrap_or_default();
    format!(
        "ag secret v1\nscope: {scope}\nenv: {env}\nname: {name}\nversion: {version}\nkind: {kind}\ntarget: {}\nsha256: {digest}\n",
        target.unwrap_or_default()
    )
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

// "ssh-ed25519 AAAA...": the kind and blob of an SSH public key line,
// whatever comes before or after them.
pub fn key_of(line: &str) -> Option<String> {
    let tokens: Vec<&str> = line.split_whitespace().collect();
    let at = tokens.iter().position(|t| {
        !t.contains('=')
            && (t.starts_with("ssh-") || t.starts_with("ecdsa-") || t.starts_with("sk-"))
    })?;
    let blob = tokens.get(at + 1)?;
    Some(format!("{} {blob}", tokens[at]))
}

// The SHA256 fingerprint of a device's signing key, as `ag devices`
// and `ssh-keygen -l` show it, for a person to compare out of band.
pub fn fingerprint(signer: &str) -> Result<String> {
    let key = key_of(signer).ok_or_else(|| Error::new("not an SSH public key"))?;
    keys::signer_fingerprint(&format!("device {key}"))
}

// This machine's signing key, as "kind blob".
pub fn own_signer() -> Result<String> {
    let path = keys::signing_key_path()?.with_extension("pub");
    if !keys::key_file_there(&path)? {
        return Err(Error::new(format!(
            "no signing key at {}: run `ag key init`",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(&path).map_err(|e| Error::io(&path, e))?;
    key_of(&text).ok_or_else(|| Error::new("the signing public key is malformed"))
}

// The keys this machine trusts without a signature: its own and the ones
// in approved_signers.
pub fn roots() -> Result<HashSet<String>> {
    let mut roots = HashSet::new();
    if let Ok(own) = own_signer() {
        roots.insert(own);
    }
    if let Ok(text) = std::fs::read_to_string(keys::approved_signers_path()?) {
        roots.extend(text.lines().filter_map(key_of));
    }
    Ok(roots)
}

// Signs text with this machine's signing key, in a namespace.
pub fn sign(namespace: &str, text: &str) -> Result<String> {
    let key = keys::signing_key_path()?;
    if !keys::key_file_there(&key)? {
        return Err(Error::new(format!(
            "no signing key at {}: run `ag key init`",
            key.display()
        )));
    }
    let mut child = Command::new("ssh-keygen")
        .args(["-q", "-Y", "sign", "-n", namespace, "-f"])
        .arg(&key)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| Error::new(format!("cannot run ssh-keygen: {e}")))?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    let out = child.wait_with_output()?;
    if !out.status.success() {
        return Err(Error::new(format!(
            "ssh-keygen could not sign: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    String::from_utf8(out.stdout)
        .map_err(|_| Error::new("ssh-keygen gave a signature ag cannot read"))
}

// True when `signature` is the signature of `signer` over `text` in this
// namespace. Anything else, a malformed signature included, is false.
pub fn verify(namespace: &str, signer: &str, text: &str, signature: &str) -> bool {
    let Some(key) = key_of(signer) else {
        return false;
    };
    let dir = std::env::temp_dir().join(format!("ag-verify-{}", crate::fs_util::unique_tag()));
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let ok = verify_in(&dir, namespace, &key, text, signature).unwrap_or(false);
    let _ = std::fs::remove_dir_all(&dir);
    ok
}

fn verify_in(dir: &Path, namespace: &str, key: &str, text: &str, signature: &str) -> Result<bool> {
    let allowed = dir.join("allowed");
    let sig = dir.join("sig");
    std::fs::write(
        &allowed,
        format!("signer namespaces=\"{namespace}\" {key}\n"),
    )?;
    std::fs::write(&sig, signature)?;
    let mut child = Command::new("ssh-keygen")
        .args(["-Y", "verify", "-I", "signer", "-n", namespace, "-f"])
        .arg(&allowed)
        .arg("-s")
        .arg(&sig)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(text.as_bytes())?;
    }
    Ok(child.wait()?.success())
}

// The devices this machine trusts, by id, out of the ones a server listed.
// A device counts when its own card is signed by its key and that key is a
// root, or when a trusted device of anyone vouched for its card. A recovery
// key counts when a trusted device of the same person signed its card.
// Revoked devices never count.
pub fn trusted(devices: &[Device], roots: &HashSet<String>) -> HashSet<i64> {
    let live: Vec<&Device> = devices.iter().filter(|d| d.revoked_at.is_none()).collect();
    // Each card's own signature is checked once.
    let sound: HashMap<i64, String> = live
        .iter()
        .filter_map(|d| {
            let card = card_text(&DeviceCard::from(*d));
            verify(CARD, &d.signer, &card, &d.signature).then_some((d.id, card))
        })
        .collect();
    let mut trusted: HashSet<i64> = HashSet::new();
    loop {
        let before = trusted.len();
        for d in &live {
            if trusted.contains(&d.id) {
                continue;
            }
            let Some(card) = sound.get(&d.id) else {
                continue;
            };
            let ok = match d.kind {
                DeviceKind::Recovery => live.iter().any(|t| {
                    trusted.contains(&t.id)
                        && t.kind == DeviceKind::Device
                        && t.person == d.person
                        && key_of(&t.signer) == key_of(&d.signer)
                }),
                DeviceKind::Device => {
                    key_of(&d.signer).is_some_and(|k| roots.contains(&k))
                        || d.vouched.iter().any(|v| {
                            live.iter().any(|t| {
                                t.id == v.by
                                    && trusted.contains(&t.id)
                                    && t.kind == DeviceKind::Device
                                    && verify(VOUCH, &t.signer, &vouch_text(card), &v.signature)
                            })
                        })
                }
            };
            if ok {
                trusted.insert(d.id);
            }
        }
        if trusted.len() == before {
            return trusted;
        }
    }
}
