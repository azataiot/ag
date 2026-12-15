// Web Push: notifications a person turns on in a browser of theirs, on a
// computer or a phone, so a message or a question reaches them while no
// page of the web view is open.
//
// The server signs each push with its own VAPID key (RFC 8292), made the
// first time a browser asks for it and kept in the server's database, never
// in a file of the store. Each notice is encrypted for the one browser that
// subscribed (RFC 8291, aes128gcm), so the push service carries it without
// reading it. A subscription the push service says is gone is dropped.

use super::{App, Viewer};
use ag_core::server::db::{Db, NoticeCursor};
use ag_core::server::{Actor, db::now};
use ag_core::{Error, Result};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{self, EcdsaKeyPair, KeyPair};
use ring::{aead, agreement, hkdf};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::Duration;

const VAPID_KEY: &str = "push.vapid";
const SUB_PREFIX: &str = "push.sub.";
// A person rarely has more browsers than this; the oldest goes first.
const MAX_PER_PERSON: usize = 20;
// How many browsers are sent to at once.
const PARALLEL: usize = 16;
// How long a push service keeps a notice for a browser that is away.
const TTL_SECONDS: u32 = 24 * 60 * 60;
// How long a signed push token is good for (the most RFC 8292 allows is a day).
const JWT_SECONDS: i64 = 12 * 60 * 60;
// Writes come in bursts: a reply and its receipts, a question and its rows.
const SETTLE: Duration = Duration::from_millis(400);

fn crypto(what: &str) -> Error {
    Error::new(format!("web push: {what}"))
}

// The server's own key for signing pushes.
pub(super) struct Vapid {
    pair: EcdsaKeyPair,
}

impl Vapid {
    // The key in the database, or a new one kept there.
    pub(super) fn load(db: &Db) -> Result<Vapid> {
        let rng = SystemRandom::new();
        let alg = &signature::ECDSA_P256_SHA256_FIXED_SIGNING;
        if let Some(stored) = db.setting(VAPID_KEY)? {
            let pkcs8 = B64
                .decode(stored.trim())
                .map_err(|_| crypto("the stored VAPID key is not base64"))?;
            let pair = EcdsaKeyPair::from_pkcs8(alg, &pkcs8, &rng)
                .map_err(|_| crypto("the stored VAPID key does not parse"))?;
            return Ok(Vapid { pair });
        }
        let pkcs8 = EcdsaKeyPair::generate_pkcs8(alg, &rng)
            .map_err(|_| crypto("cannot make a VAPID key"))?;
        let pair = EcdsaKeyPair::from_pkcs8(alg, pkcs8.as_ref(), &rng)
            .map_err(|_| crypto("cannot read the new VAPID key"))?;
        db.set_setting(VAPID_KEY, Some(&B64.encode(pkcs8.as_ref())))?;
        Ok(Vapid { pair })
    }

    // The public key a browser subscribes with, as base64url.
    pub(super) fn public_key(&self) -> String {
        B64.encode(self.pair.public_key().as_ref())
    }

    // A signed token for one push service (`aud` is its origin).
    fn jwt(&self, aud: &str, sub: &str, at: i64) -> Result<String> {
        let header = B64.encode(br#"{"typ":"JWT","alg":"ES256"}"#);
        let claims = serde_json::json!({"aud": aud, "exp": at + JWT_SECONDS, "sub": sub});
        let claims = B64.encode(claims.to_string());
        let input = format!("{header}.{claims}");
        let sig = self
            .pair
            .sign(&SystemRandom::new(), input.as_bytes())
            .map_err(|_| crypto("cannot sign a push token"))?;
        Ok(format!("{input}.{}", B64.encode(sig.as_ref())))
    }
}

// One browser that turned notifications on, as the browser gave it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Subscription {
    pub(super) endpoint: String,
    pub(super) p256dh: String,
    pub(super) auth: String,
    // The page's own origin, named in the push token as who sends.
    #[serde(default)]
    pub(super) origin: String,
    #[serde(default)]
    pub(super) person_id: i64,
    #[serde(default)]
    pub(super) created_at: i64,
}

// What a browser posts: the JSON of its PushSubscription.
#[derive(Debug, Deserialize)]
pub(super) struct NewSubscription {
    pub(super) endpoint: String,
    pub(super) keys: SubscriptionKeys,
}

#[derive(Debug, Deserialize)]
pub(super) struct SubscriptionKeys {
    pub(super) p256dh: String,
    pub(super) auth: String,
}

// Browsers send base64url, some with padding; read either.
fn decode(text: &str) -> Option<Vec<u8>> {
    let clean: String = text
        .trim()
        .trim_end_matches('=')
        .chars()
        .map(|c| match c {
            '+' => '-',
            '/' => '_',
            c => c,
        })
        .collect();
    B64.decode(clean).ok()
}

// A push service's address: https, on a name, never an address of a
// machine inside the network the server runs in.
fn check_endpoint(endpoint: &str) -> Result<url::Url> {
    let refused = || Error::invalid("a push endpoint must be an https address of a push service");
    let url = url::Url::parse(endpoint).map_err(|_| refused())?;
    if url.scheme() != "https" || !url.username().is_empty() || url.password().is_some() {
        return Err(refused());
    }
    match url.host() {
        Some(url::Host::Domain(name)) => {
            let name = name.trim_end_matches('.').to_ascii_lowercase();
            if !name.contains('.')
                || name == "localhost"
                || name.ends_with(".localhost")
                || name.ends_with(".local")
                || name.ends_with(".internal")
            {
                return Err(refused());
            }
        }
        _ => return Err(refused()),
    }
    Ok(url)
}

fn endpoint_hash(endpoint: &str) -> String {
    let digest = Sha256::digest(endpoint.as_bytes());
    let mut hex = String::new();
    for byte in &digest[..12] {
        use std::fmt::Write as _;
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn key_for(person_id: i64, endpoint: &str) -> String {
    format!("{SUB_PREFIX}{person_id}.{}", endpoint_hash(endpoint))
}

// Whether every address a push service's name resolves to is on the public
// internet. A name that resolves into the server's own network is refused,
// so a subscription cannot make the server reach inside it.
fn resolves_public(url: &url::Url) -> Result<()> {
    use std::net::ToSocketAddrs;
    let refused = || Error::invalid("a push endpoint must be an address on the public internet");
    let host = url.host_str().ok_or_else(refused)?;
    let port = url.port_or_known_default().unwrap_or(443);
    let found: Vec<std::net::SocketAddr> = (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::new(format!("cannot find the push service {host}: {e}")))?
        .collect();
    if found.is_empty() || found.iter().any(|a| !public_ip(a.ip())) {
        return Err(refused());
    }
    Ok(())
}

fn public_ip(ip: std::net::IpAddr) -> bool {
    use std::net::IpAddr;
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_private()
                || v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_documentation()
                || v4.is_multicast()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..20).contains(&b))
                || (a == 192 && b == 0 && v4.octets()[2] == 0))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public_ip(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80
                || (first == 0x2001 && v6.segments()[1] == 0x0db8)
                || first == 0x0064)
        }
    }
}

fn person_prefix(person_id: i64) -> String {
    format!("{SUB_PREFIX}{person_id}.")
}

// Keeps a browser's subscription for `by`.
pub(super) fn subscribe(db: &Db, by: &Actor, new: NewSubscription, origin: &str) -> Result<()> {
    check_endpoint(&new.endpoint)?;
    let p256dh = decode(&new.keys.p256dh).filter(|k| k.len() == 65 && k[0] == 4);
    let auth = decode(&new.keys.auth).filter(|k| k.len() == 16);
    let (Some(p256dh), Some(auth)) = (p256dh, auth) else {
        return Err(Error::invalid(
            "a subscription needs the browser's p256dh and auth keys",
        ));
    };
    let sub = Subscription {
        endpoint: new.endpoint.clone(),
        p256dh: B64.encode(p256dh),
        auth: B64.encode(auth),
        origin: origin.to_string(),
        person_id: by.person_id,
        created_at: now(),
    };
    let key = key_for(by.person_id, &sub.endpoint);
    // One browser belongs to one person: when someone else signs in on it
    // and turns notifications on, the one before stops hearing there.
    let hash = format!(".{}", endpoint_hash(&sub.endpoint));
    for (other, _) in db.settings_with_prefix(SUB_PREFIX)? {
        if other != key && other.ends_with(&hash) {
            db.set_setting(&other, None)?;
        }
    }
    let mut mine = db.settings_with_prefix(&person_prefix(by.person_id))?;
    mine.retain(|(k, _)| *k != key);
    if mine.len() >= MAX_PER_PERSON {
        let mut dated: Vec<(i64, String)> = mine
            .iter()
            .map(|(k, v)| {
                let at = serde_json::from_str::<Subscription>(v).map_or(0, |s| s.created_at);
                (at, k.clone())
            })
            .collect();
        dated.sort();
        for (_, old) in dated.iter().take(mine.len() + 1 - MAX_PER_PERSON) {
            db.set_setting(old, None)?;
        }
    }
    let value = serde_json::to_string(&sub).map_err(|e| Error::new(e.to_string()))?;
    db.set_setting(&key, Some(&value))
}

// Forgets a browser of `by`'s. Forgetting one that is not kept is no error.
pub(super) fn unsubscribe(db: &Db, by: &Actor, endpoint: &str) -> Result<()> {
    db.set_setting(&key_for(by.person_id, endpoint), None)
}

// The browsers that turned notifications on, of one person or of all.
pub(super) fn subscriptions(
    db: &Db,
    person_id: Option<i64>,
) -> Result<Vec<(String, Subscription)>> {
    let prefix = person_id.map_or_else(|| SUB_PREFIX.to_string(), person_prefix);
    Ok(db
        .settings_with_prefix(&prefix)?
        .into_iter()
        .filter_map(|(k, v)| serde_json::from_str(&v).ok().map(|s| (k, s)))
        .collect())
}

// Forgets one browser of `by`'s by the id the notifications page shows.
pub(super) fn forget(db: &Db, by: &Actor, id: &str) -> Result<()> {
    if id.len() != 24 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(Error::invalid("no such browser"));
    }
    db.set_setting(&format!("{}{id}", person_prefix(by.person_id)), None)
}

pub(super) fn is_subscribed(db: &Db, by: &Actor, endpoint: &str) -> Result<bool> {
    Ok(db.setting(&key_for(by.person_id, endpoint))?.is_some())
}

struct Len(usize);

impl hkdf::KeyType for Len {
    fn len(&self) -> usize {
        self.0
    }
}

fn hkdf_bytes(salt: &[u8], ikm: &[u8], info: &[u8], len: usize) -> Result<Vec<u8>> {
    let prk = hkdf::Salt::new(hkdf::HKDF_SHA256, salt).extract(ikm);
    let info = [info];
    let okm = prk
        .expand(&info, Len(len))
        .map_err(|_| crypto("cannot derive a key"))?;
    let mut out = vec![0; len];
    okm.fill(&mut out)
        .map_err(|_| crypto("cannot derive a key"))?;
    Ok(out)
}

// The body of one push, encrypted for one browser as RFC 8291 says: a
// header with the salt, the record size and this push's own public key,
// then the one record.
fn encrypt(sub: &Subscription, payload: &[u8]) -> Result<Vec<u8>> {
    let rng = SystemRandom::new();
    let ua_public = decode(&sub.p256dh).ok_or_else(|| crypto("a bad p256dh key"))?;
    let auth = decode(&sub.auth).ok_or_else(|| crypto("a bad auth secret"))?;
    let mine = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng)
        .map_err(|_| crypto("cannot make a key"))?;
    let as_public = mine
        .compute_public_key()
        .map_err(|_| crypto("cannot make a key"))?
        .as_ref()
        .to_vec();
    let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, &ua_public);
    let shared = agreement::agree_ephemeral(mine, &peer, |secret| secret.to_vec())
        .map_err(|_| crypto("the browser's key does not work"))?;
    let mut salt = [0u8; 16];
    rng.fill(&mut salt)
        .map_err(|_| crypto("cannot make a salt"))?;
    seal(&shared, &ua_public, &as_public, &auth, &salt, payload)
}

// The steps of RFC 8291 after the key agreement.
fn seal(
    shared: &[u8],
    ua_public: &[u8],
    as_public: &[u8],
    auth: &[u8],
    salt: &[u8; 16],
    payload: &[u8],
) -> Result<Vec<u8>> {
    let mut key_info = b"WebPush: info\0".to_vec();
    key_info.extend_from_slice(ua_public);
    key_info.extend_from_slice(as_public);
    let ikm = hkdf_bytes(auth, shared, &key_info, 32)?;
    let cek = hkdf_bytes(salt, &ikm, b"Content-Encoding: aes128gcm\0", 16)?;
    let nonce = hkdf_bytes(salt, &ikm, b"Content-Encoding: nonce\0", 12)?;
    let key = aead::LessSafeKey::new(
        aead::UnboundKey::new(&aead::AES_128_GCM, &cek).map_err(|_| crypto("a bad key"))?,
    );
    let nonce =
        aead::Nonce::try_assume_unique_for_key(&nonce).map_err(|_| crypto("a bad nonce"))?;
    let mut record = payload.to_vec();
    // The last (and only) record ends with the delimiter 2 and no padding.
    record.push(2);
    key.seal_in_place_append_tag(nonce, aead::Aad::empty(), &mut record)
        .map_err(|_| crypto("cannot encrypt"))?;
    let mut body = Vec::with_capacity(16 + 4 + 1 + as_public.len() + record.len());
    body.extend_from_slice(salt);
    body.extend_from_slice(&4096u32.to_be_bytes());
    body.push(as_public.len() as u8);
    body.extend_from_slice(as_public);
    body.extend_from_slice(&record);
    Ok(body)
}

// What a push said about the browser.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Sent {
    Delivered,
    // The push service no longer knows the browser: forget it.
    Gone,
    // Busy or out of reach for now: worth another try soon.
    Busy(String),
    Failed(String),
}

fn http() -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        // A redirect would lead past the endpoint checks: none is followed.
        .max_redirects(0)
        .https_only(true)
        .timeout_connect(Some(Duration::from_secs(5)))
        .timeout_global(Some(Duration::from_secs(10)))
        .user_agent(format!("ag/{}", env!("CARGO_PKG_VERSION")))
        .build()
        .new_agent()
}

// Who sends, as the push token names it: the web view's https origin, or a
// mail address of no one when the page was plain http.
fn subject(sub: &Subscription) -> String {
    if sub.origin.starts_with("https://") {
        sub.origin.clone()
    } else {
        "mailto:push@ag.invalid".to_string()
    }
}

pub(super) fn send(
    http: &ureq::Agent,
    vapid: &Vapid,
    sub: &Subscription,
    payload: &serde_json::Value,
) -> Sent {
    let url = match check_endpoint(&sub.endpoint) {
        Ok(url) => url,
        Err(e) => return Sent::Failed(e.to_string()),
    };
    if let Err(e) = resolves_public(&url) {
        return Sent::Failed(e.to_string());
    }
    let aud = url.origin().ascii_serialization();
    let token = match vapid.jwt(&aud, &subject(sub), now()) {
        Ok(token) => token,
        Err(e) => return Sent::Failed(e.to_string()),
    };
    let body = match encrypt(sub, payload.to_string().as_bytes()) {
        Ok(body) => body,
        Err(e) => return Sent::Failed(e.to_string()),
    };
    let answer = http
        .post(&sub.endpoint)
        .header("TTL", TTL_SECONDS.to_string())
        .header("Urgency", "high")
        .header("Content-Encoding", "aes128gcm")
        .header("Content-Type", "application/octet-stream")
        .header(
            "Authorization",
            format!("vapid t={token}, k={}", vapid.public_key()),
        )
        .send(&body[..]);
    match answer {
        Ok(response) => {
            let status = response.status().as_u16();
            match status {
                200..=299 => Sent::Delivered,
                404 | 410 => Sent::Gone,
                429 | 500 | 502 | 503 | 504 => {
                    Sent::Busy(format!("the push service answered {status}"))
                }
                300..=399 => Sent::Failed(format!(
                    "the push service answered {status}, a redirect, which is not followed"
                )),
                _ => {
                    let text = response
                        .into_body()
                        .read_to_string()
                        .unwrap_or_default()
                        .chars()
                        .take(200)
                        .collect::<String>();
                    Sent::Failed(format!("the push service answered {status} {text}"))
                }
            }
        }
        Err(e) => Sent::Busy(e.to_string()),
    }
}

// Sends, and tries a busy push service twice more, a little later each time.
fn send_retrying(
    http: &ureq::Agent,
    vapid: &Vapid,
    sub: &Subscription,
    payload: &serde_json::Value,
) -> Sent {
    let mut wait = Duration::from_secs(1);
    for _ in 0..2 {
        match send(http, vapid, sub, payload) {
            Sent::Busy(_) => std::thread::sleep(wait),
            done => return done,
        }
        wait *= 3;
    }
    match send(http, vapid, sub, payload) {
        Sent::Busy(why) => Sent::Failed(why),
        done => done,
    }
}

fn payload(title: &str, body: &str, path: &str, tag: &str) -> serde_json::Value {
    serde_json::json!({"title": title, "body": body, "url": path, "tag": tag})
}

// Sends a test notice to every browser of `by`'s. Answers how many got it.
pub(super) fn test(app: &App, by: &Actor) -> Result<usize> {
    let mode = app
        .server
        .as_ref()
        .ok_or_else(|| Error::not_found("notifications come from an ag server"))?;
    let (vapid, subs) = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        (Vapid::load(&db)?, subscriptions(&db, Some(by.person_id))?)
    };
    if subs.is_empty() {
        return Err(Error::invalid(
            "no browser of yours has notifications on: turn them on first",
        ));
    }
    let message = payload(
        "ag notifications work",
        "New mail to you and questions for you will show like this.",
        "/notifications",
        "ag-test",
    );
    let http = http();
    let mut delivered = 0;
    let mut failed = Vec::new();
    for (key, sub) in subs {
        match send(&http, &vapid, &sub, &message) {
            Sent::Delivered => delivered += 1,
            Sent::Gone => {
                let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
                db.set_setting(&key, None)?;
            }
            Sent::Busy(why) | Sent::Failed(why) => failed.push(why),
        }
    }
    if delivered == 0 && !failed.is_empty() {
        return Err(Error::new(failed.join("; ")));
    }
    Ok(delivered)
}

// Watches the server's writes and pushes each new notice to the browsers of
// the person it is for, by that person's settings.
pub(super) fn spawn(app: Arc<App>) {
    let Some(mode) = app.server.clone() else {
        return;
    };
    let mut changed = mode.changed.subscribe();
    tokio::spawn(async move {
        let start = {
            let mode = mode.clone();
            tokio::task::spawn_blocking(move || {
                let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
                db.notice_cursor()
            })
            .await
        };
        let Ok(Ok(mut last)) = start else {
            eprintln!("ag: web push is off: cannot read where notices stand");
            return;
        };
        while changed.changed().await.is_ok() {
            tokio::time::sleep(SETTLE).await;
            changed.borrow_and_update();
            let app = app.clone();
            let from = last;
            match tokio::task::spawn_blocking(move || deliver(&app, from)).await {
                Ok(Ok(now)) => last = now,
                Ok(Err(e)) => eprintln!("ag: web push: {e}"),
                Err(e) => eprintln!("ag: web push: {e}"),
            }
        }
    });
}

// Pushes what came after `after`, and answers where notices stand now.
fn deliver(app: &App, after: NoticeCursor) -> Result<NoticeCursor> {
    let Some(mode) = &app.server else {
        return Ok(after);
    };
    let (now, subs, people) = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        let now = db.notice_cursor()?;
        if now == after {
            return Ok(now);
        }
        (now, subscriptions(&db, None)?, db.people()?)
    };
    if subs.is_empty() {
        return Ok(now);
    }
    let vapid = {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        Vapid::load(&db)?
    };
    let http = http();
    let mut ids: Vec<i64> = subs.iter().map(|(_, s)| s.person_id).collect();
    ids.sort_unstable();
    ids.dedup();
    // Each browser with what it should show.
    let mut work: Vec<(&str, &Subscription, String, Vec<serde_json::Value>)> = Vec::new();
    for id in ids {
        // A person removed from the server hears nothing more.
        let Some(person) = people.iter().find(|p| p.id == id) else {
            continue;
        };
        let by = Actor::person(person.id, &person.name);
        let viewer = Viewer(Some(by.clone()));
        let prefs = {
            let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
            db.notify_prefs(&by)?
        };
        let notices = match super::notify::between(app, &viewer, &by, prefs, after, now) {
            Ok(notices) => notices,
            Err(e) => {
                eprintln!("ag: web push for {}: {e}", by.person);
                continue;
            }
        };
        if notices.is_empty() {
            continue;
        }
        let messages: Vec<serde_json::Value> = notices
            .iter()
            .map(|notice| {
                payload(
                    &notice.title,
                    &notice.body,
                    &notice.path,
                    &format!("ag-{}-{}", notice.kind, notice.id),
                )
            })
            .collect();
        for (key, sub) in subs.iter().filter(|(_, s)| s.person_id == id) {
            work.push((key.as_str(), sub, person.name.clone(), messages.clone()));
        }
    }
    // Browsers are sent to side by side, a batch at a time, so one slow push
    // service holds up only its own browser's notices.
    let mut gone = Vec::new();
    for batch in work.chunks(PARALLEL) {
        std::thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|(key, sub, name, messages)| {
                    let (http, vapid) = (&http, &vapid);
                    scope.spawn(move || {
                        for message in messages {
                            match send_retrying(http, vapid, sub, message) {
                                Sent::Delivered => {}
                                Sent::Gone => return Some((*key).to_string()),
                                Sent::Busy(why) | Sent::Failed(why) => {
                                    eprintln!("ag: web push for {name}: {why}");
                                }
                            }
                        }
                        None
                    })
                })
                .collect();
            for handle in handles {
                if let Ok(Some(key)) = handle.join() {
                    gone.push(key);
                }
            }
        });
    }
    if !gone.is_empty() {
        let db = mode.db.lock().unwrap_or_else(|e| e.into_inner());
        for key in gone {
            db.set_setting(&key, None)?;
        }
    }
    Ok(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    // The browser's side of RFC 8291: decrypt what `encrypt` made.
    fn open(
        body: &[u8],
        ua: agreement::EphemeralPrivateKey,
        ua_public: &[u8],
        auth: &[u8],
    ) -> Vec<u8> {
        let salt = &body[..16];
        assert_eq!(u32::from_be_bytes(body[16..20].try_into().unwrap()), 4096);
        let idlen = body[20] as usize;
        assert_eq!(idlen, 65);
        let as_public = &body[21..21 + idlen];
        let record = &body[21 + idlen..];
        let peer = agreement::UnparsedPublicKey::new(&agreement::ECDH_P256, as_public);
        let shared = agreement::agree_ephemeral(ua, &peer, |s| s.to_vec()).unwrap();
        let mut key_info = b"WebPush: info\0".to_vec();
        key_info.extend_from_slice(ua_public);
        key_info.extend_from_slice(as_public);
        let ikm = hkdf_bytes(auth, &shared, &key_info, 32).unwrap();
        let cek = hkdf_bytes(salt, &ikm, b"Content-Encoding: aes128gcm\0", 16).unwrap();
        let nonce = hkdf_bytes(salt, &ikm, b"Content-Encoding: nonce\0", 12).unwrap();
        let key = aead::LessSafeKey::new(aead::UnboundKey::new(&aead::AES_128_GCM, &cek).unwrap());
        let mut data = record.to_vec();
        let plain = key
            .open_in_place(
                aead::Nonce::try_assume_unique_for_key(&nonce).unwrap(),
                aead::Aad::empty(),
                &mut data,
            )
            .unwrap();
        assert_eq!(plain.last(), Some(&2), "the last record ends with 2");
        plain[..plain.len() - 1].to_vec()
    }

    #[test]
    fn a_push_opens_with_the_browsers_keys() {
        let rng = SystemRandom::new();
        let ua = agreement::EphemeralPrivateKey::generate(&agreement::ECDH_P256, &rng).unwrap();
        let ua_public = ua.compute_public_key().unwrap().as_ref().to_vec();
        let mut auth = [0u8; 16];
        rng.fill(&mut auth).unwrap();
        let sub = Subscription {
            endpoint: "https://push.example.com/send/abc".into(),
            // Padded standard base64, as some browsers send it.
            p256dh: base64::engine::general_purpose::STANDARD.encode(&ua_public),
            auth: B64.encode(auth),
            origin: String::new(),
            person_id: 1,
            created_at: 0,
        };
        let text = br#"{"title":"Mail from @lead","body":"Look at PR 71"}"#;
        let body = encrypt(&sub, text).unwrap();
        assert_eq!(open(&body, ua, &ua_public, &auth), text);
    }

    // The worked example of RFC 8291, appendix A.
    #[test]
    fn a_push_matches_the_rfc_example() {
        let d = |t: &str| B64.decode(t).unwrap();
        let salt: [u8; 16] = d("DGv6ra1nlYgDCS1FRnbzlw").try_into().unwrap();
        let body = seal(
            &d("kyrL1jIIOHEzg3sM2ZWRHDRB62YACZhhSlknJ672kSs"),
            &d("BCVxsr7N_eNgVRqvHtD0zTZsEc6-VV-JvLexhqUzORcxaOzi6-AYWXvTBHm4bjyPjs7Vd8pZGH6SRpkNtoIAiw4"),
            &d("BP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A8"),
            &d("BTBZMqHH6r4Tts7J_aSIgg"),
            &salt,
            b"When I grow up, I want to be a watermelon",
        )
        .unwrap();
        assert_eq!(
            B64.encode(body),
            "DGv6ra1nlYgDCS1FRnbzlwAAEABBBP4z9KsN6nGRTbVYI_c7VJSPQTBtkgcy27mlmlMoZIIgDll6e3vCYLocInmYWAmS6TlzAC8wEqKK6PBru3jl7A_yl95bQpu6cVPTpK4Mqgkf1CXztLVBSt2Ks3oZwbuwXPXLWyouBWLVWGNWQexSgSxsj_Qulcy4a-fN"
        );
    }

    #[test]
    fn a_push_token_is_signed_by_the_server_key() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("server.db")).unwrap();
        let vapid = Vapid::load(&db).unwrap();
        // The same key comes back from the database.
        assert_eq!(Vapid::load(&db).unwrap().public_key(), vapid.public_key());
        let token = vapid
            .jwt("https://push.example.com", "https://ag.example.com", 1000)
            .unwrap();
        let parts: Vec<&str> = token.split('.').collect();
        assert_eq!(parts.len(), 3);
        let claims: serde_json::Value =
            serde_json::from_slice(&B64.decode(parts[1]).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://push.example.com");
        assert_eq!(claims["exp"], 1000 + JWT_SECONDS);
        let public = B64.decode(vapid.public_key()).unwrap();
        assert_eq!(public.len(), 65);
        signature::UnparsedPublicKey::new(&signature::ECDSA_P256_SHA256_FIXED, &public)
            .verify(
                format!("{}.{}", parts[0], parts[1]).as_bytes(),
                &B64.decode(parts[2]).unwrap(),
            )
            .unwrap();
    }

    #[test]
    fn only_a_push_service_on_the_internet_is_an_endpoint() {
        assert!(check_endpoint("https://fcm.googleapis.com/fcm/send/x").is_ok());
        assert!(check_endpoint("https://web.push.apple.com/abc").is_ok());
        for bad in [
            "http://fcm.googleapis.com/x",
            "https://127.0.0.1/x",
            "https://[::1]/x",
            "https://localhost/x",
            "https://router.local/x",
            "https://intranet/x",
            "https://user:pw@push.example.com/x",
            "not a url",
        ] {
            assert!(check_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_public_addresses_are_reached() {
        for ip in ["142.250.80.10", "17.253.144.10", "2607:f8b0:4005:80b::200a"] {
            assert!(public_ip(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.169.254",
            "100.64.0.1",
            "0.0.0.0",
            "::1",
            "fd00::1",
            "fe80::1",
            "::ffff:127.0.0.1",
        ] {
            assert!(!public_ip(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn a_browser_belongs_to_whoever_turned_it_on_last() {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("server.db")).unwrap();
        let new = || NewSubscription {
            endpoint: "https://push.example.com/send/one".into(),
            keys: SubscriptionKeys {
                p256dh: B64.encode([4u8; 65]),
                auth: B64.encode([7u8; 16]),
            },
        };
        let (ana, ben) = (Actor::person(1, "ana"), Actor::person(2, "ben"));
        subscribe(&db, &ana, new(), "https://ag.example.com").unwrap();
        subscribe(&db, &ben, new(), "https://ag.example.com").unwrap();
        assert!(subscriptions(&db, Some(1)).unwrap().is_empty());
        assert_eq!(subscriptions(&db, Some(2)).unwrap().len(), 1);
        // Turning it on again for the same person keeps one.
        subscribe(&db, &ben, new(), "https://ag.example.com").unwrap();
        assert_eq!(subscriptions(&db, None).unwrap().len(), 1);
    }
}
