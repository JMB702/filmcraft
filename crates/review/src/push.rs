//! Notifications to the paired phones when a cut is ready to watch, and when someone else first
//! comments on it.
//!
//! The server looks at its folder every few seconds, so a cut is announced however it got there
//! (File ▸ Submit for Review…, `review.share`, or a script that writes the share itself). Apple's
//! push service wants HTTP/2 and a signed ES256 token: the token is made here and the request is
//! sent with the system's `curl`, which gets it on standard input, never in its arguments. The
//! signing key comes from this Mac's Keychain and is never written to disk.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::io::{self, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use p256::ecdsa::{Signature, SigningKey, signature::Signer};
use p256::pkcs8::DecodePrivateKey;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::model::{Comment, ShareRecord, fold};
use crate::phone::{self, Phone};
use crate::store::{ReviewDir, now_unix};

/// The Keychain item holding the signing key: base64 of the JSON of [`Key`].
pub const KEYCHAIN_ITEM: &str = "FilmCraft Review notifications key";
/// A cut older than this is no longer news (the Mac was off, or no phone could be reached).
const NEWS_SECONDS: i64 = 12 * 3600;
/// After a failed send, wait this long before the next try.
const RETRY: Duration = Duration::from_secs(60);
/// Apple takes a signed token for up to an hour and refuses new ones made too often.
const TOKEN_LIFE: i64 = 40 * 60;
/// Longest notification text sent.
const MAX_BODY: usize = 400;

/// Apple's notifications key.
#[derive(Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Key {
    pub key_id: String,
    pub team_id: String,
    /// The app's bundle id.
    pub topic: String,
    /// The text of the `.p8` file.
    pub p8: String,
}

/// What became of one notification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Sent {
    Ok,
    /// Apple no longer knows this phone's address.
    Gone,
    /// Worth another try later.
    Failed(String),
}

/// How a notification leaves this Mac; tests put their own in.
pub trait Service: Send {
    /// Whether notifications are set up on this Mac.
    fn ready(&mut self) -> bool;
    fn send(&mut self, phone: &Phone, collapse: &str, payload: &Value) -> Sent;
}

/// Apple's push service.
#[derive(Default)]
pub struct Apple {
    key: Option<Key>,
    looked: Option<Instant>,
    token: Option<(String, i64)>,
}

/// Read the key from the Keychain. `None`: there is none, or it isn't readable.
#[cfg(target_os = "macos")]
fn keychain() -> Option<Key> {
    let out = Command::new("/usr/bin/security")
        .args(["find-generic-password", "-s", KEYCHAIN_ITEM, "-w"])
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    let raw = STANDARD.decode(String::from_utf8(out.stdout).ok()?.trim()).ok()?;
    serde_json::from_slice(&raw).ok()
}

#[cfg(not(target_os = "macos"))]
fn keychain() -> Option<Key> {
    None
}

/// The signed token Apple asks for with each request.
fn signed_token(k: &Key, now: i64) -> Result<String, String> {
    let key = SigningKey::from_pkcs8_pem(k.p8.trim()).map_err(|_| "the notifications key can't be read".to_string())?;
    let part = |v: Value| URL_SAFE_NO_PAD.encode(v.to_string());
    let head = format!("{}.{}", part(json!({ "alg": "ES256", "kid": k.key_id })), part(json!({ "iss": k.team_id, "iat": now })));
    let sig: Signature = key.sign(head.as_bytes());
    Ok(format!("{head}.{}", URL_SAFE_NO_PAD.encode(sig.to_bytes())))
}

/// A value inside double quotes in a curl config file.
fn quoted(v: &str) -> String {
    let mut s = String::with_capacity(v.len() + 2);
    s.push('"');
    for c in v.chars() {
        match c {
            '"' | '\\' => {
                s.push('\\');
                s.push(c);
            }
            c if c.is_control() => s.push(' '),
            c => s.push(c),
        }
    }
    s.push('"');
    s
}

/// What Apple's answer means: the reply's body, then its status on a line of its own.
fn verdict(out: &str) -> Sent {
    let (body, status) = out.trim_end().rsplit_once('\n').unwrap_or(("", out.trim()));
    let reason = serde_json::from_str::<Value>(body).ok().and_then(|v| v.get("reason")?.as_str().map(str::to_string)).unwrap_or_default();
    match (status, reason.as_str()) {
        ("200", _) => Sent::Ok,
        ("410", _) | ("400", "BadDeviceToken" | "DeviceTokenNotForTopic") => Sent::Gone,
        _ => Sent::Failed(format!("Apple answered {status} {reason}")),
    }
}

impl Service for Apple {
    fn ready(&mut self) -> bool {
        // a key added later is found without a restart
        if self.key.is_none() && self.looked.is_none_or(|t| t.elapsed() > Duration::from_secs(60)) {
            self.looked = Some(Instant::now());
            self.key = keychain();
        }
        self.key.is_some()
    }

    fn send(&mut self, phone: &Phone, collapse: &str, payload: &Value) -> Sent {
        let Some(key) = self.key.clone() else { return Sent::Failed("no notifications key".into()) };
        let now = now_unix();
        if self.token.as_ref().is_none_or(|(_, at)| now - at > TOKEN_LIFE) {
            match signed_token(&key, now) {
                Ok(t) => self.token = Some((t, now)),
                Err(e) => return Sent::Failed(e),
            }
        }
        let Some((jwt, _)) = &self.token else { return Sent::Failed("no token".into()) };
        let host = if phone.sandbox { "api.sandbox.push.apple.com" } else { "api.push.apple.com" };
        let mut cfg = format!("url = {}\n", quoted(&format!("https://{host}/3/device/{}", phone.push)));
        for h in [
            format!("authorization: bearer {jwt}"),
            format!("apns-topic: {}", key.topic),
            "apns-push-type: alert".into(),
            "apns-priority: 10".into(),
            format!("apns-expiration: {}", now + NEWS_SECONDS),
            format!("apns-collapse-id: {collapse}"),
            "content-type: application/json".into(),
        ] {
            cfg.push_str(&format!("header = {}\n", quoted(&h)));
        }
        cfg.push_str(&format!("data-binary = {}\n", quoted(&payload.to_string())));
        match curl(&cfg) {
            Ok(out) => {
                let v = verdict(&out);
                if matches!(&v, Sent::Failed(why) if why.contains("ProviderToken")) {
                    // refused: read the key and sign again next time
                    (self.key, self.token) = (None, None);
                }
                v
            }
            Err(e) => Sent::Failed(e.to_string()),
        }
    }
}

fn curl(config: &str) -> io::Result<String> {
    let mut c = Command::new("/usr/bin/curl")
        .args(["-q", "--http2", "--silent", "--show-error", "--max-time", "20", "--write-out", "\n%{http_code}", "--config", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut i) = c.stdin.take() {
        i.write_all(config.as_bytes())?;
    }
    let out = c.wait_with_output()?;
    if !out.status.success() {
        return Err(io::Error::other(String::from_utf8_lossy(&out.stderr).trim().to_string()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The notification for a cut that is ready.
pub fn payload(d: &ReviewDir, s: &ShareRecord) -> Value {
    let body = if !s.message.trim().is_empty() {
        s.message.trim().chars().take(MAX_BODY).collect()
    } else if s.revision == 0 {
        "New version, ready to watch.".to_string()
    } else {
        let notes = fold(&d.read_events(&s.id).unwrap_or_default());
        match notes.iter().filter(|c| !c.done).count() {
            _ if notes.is_empty() => "Updated, ready to watch.".to_string(),
            0 => format!("Updated, ready to watch. All {} notes done.", notes.len()),
            open => format!("Updated, ready to watch. {} of {} notes done.", notes.len() - open, notes.len()),
        }
    };
    json!({
        // content-available wakes the app, so it can fetch the video and drop the old one at once
        "aps": { "alert": { "title": s.title, "body": body }, "sound": "default", "thread-id": phone::lineage(&s.title).0, "content-available": 1 },
        "review": s.id,
        "revision": s.revision,
    })
}

/// The full name of the person whose Mac this is; empty: not known.
#[cfg(target_os = "macos")]
pub fn owner() -> String {
    let out = Command::new("/usr/bin/id").arg("-F").stdin(Stdio::null()).stderr(Stdio::null()).output();
    out.ok().and_then(|o| String::from_utf8(o.stdout).ok()).unwrap_or_default().trim().to_string()
}

#[cfg(not(target_os = "macos"))]
pub fn owner() -> String {
    String::new()
}

/// Whether a comment signed `author` is the owner's own: their full or first name. The phones are
/// the owner's, and what they wrote themselves (there or in a browser) is not news to them.
fn own(author: &str, owner: &str) -> bool {
    let (a, o) = (author.trim().to_lowercase(), owner.trim().to_lowercase());
    !o.is_empty() && (a == o || o.split_whitespace().next() == Some(a.as_str()))
}

/// The first standing comment on a share that somebody else wrote since `after`.
fn first_comment(d: &ReviewDir, id: &str, owner: &str, after: i64) -> Option<Comment> {
    let all = fold(&d.read_events(id).unwrap_or_default());
    all.into_iter().filter(|c| c.at_unix > after && !own(&c.author, owner)).min_by_key(|c| c.at_unix)
}

/// The notification for the first comment on a share. It doesn't wake the app: there is nothing to fetch.
fn comment_payload(s: &ShareRecord, c: &Comment) -> Value {
    let body: String = format!("{} commented: {}", c.author, c.text).chars().take(MAX_BODY).collect();
    json!({
        "aps": { "alert": { "title": s.title, "body": body }, "sound": "default", "thread-id": phone::lineage(&s.title).0 },
        "review": s.id,
        "revision": s.revision,
    })
}

/// Tells the phones about each cut once, and once about the comments on each share.
pub struct Announcer<S> {
    service: S,
    owner: String,
    /// Which phones each notification (its collapse id, the revision) has reached: none gets it twice
    /// while another phone is tried again, or when the lists on disk can't be written.
    reached: HashSet<(String, u32, String)>,
    wait_until: Option<Instant>,
}

impl<S: Service> Announcer<S> {
    /// `owner`: whose phones these are ([`owner`]); their own comments are not announced.
    pub fn new(service: S, owner: String) -> Self {
        Self { service, owner, reached: HashSet::new(), wait_until: None }
    }

    /// Announce what is new in the folder. Returns the failures worth logging.
    pub fn tick(&mut self, d: &ReviewDir) -> Vec<String> {
        if self.wait_until.is_some_and(|t| Instant::now() < t) {
            return Vec::new();
        }
        self.wait_until = None;
        let ready: Vec<ShareRecord> = phone::reviews(d).into_iter().map(|(s, _)| s).collect();
        let mut failed = Vec::new();
        self.cuts(d, &ready, &mut failed);
        self.comments(d, &ready, &mut failed);
        failed
    }

    fn cuts(&mut self, d: &ReviewDir, ready: &[ShareRecord], failed: &mut Vec<String>) {
        let Some(old) = phone::announced(d) else {
            // the first run on this Mac: what is there now is not news
            let all: BTreeMap<String, u32> = ready.iter().map(|s| (s.id.clone(), s.revision)).collect();
            failed.extend(phone::save_announced(d, &all).err().map(|e| e.to_string()));
            return;
        };
        let mut now: BTreeMap<String, u32> = old.clone();
        // forget links that are gone; one still rendering keeps its place
        now.retain(|id, _| d.share_dir(id).is_some_and(|p| p.is_dir()));
        for s in ready.iter().rev().filter(|s| old.get(&s.id).is_none_or(|r| *r < s.revision)) {
            let fresh = now_unix() - s.submitted() < NEWS_SECONDS;
            if !fresh || self.tell(d, s, &s.id, || payload(d, s), failed) {
                now.insert(s.id.clone(), s.revision);
            }
        }
        if now != old {
            failed.extend(phone::save_announced(d, &now).err().map(|e| e.to_string()));
        }
    }

    /// One notification per share, at the first comment by somebody else; the ones after it, and
    /// those on a later cut under the same link, stay quiet.
    fn comments(&mut self, d: &ReviewDir, ready: &[ShareRecord], failed: &mut Vec<String>) {
        let Some(old) = phone::commented(d) else {
            // the first run on this Mac: shares already commented on are not news
            let all: BTreeSet<String> = ready.iter().filter(|s| first_comment(d, &s.id, &self.owner, i64::MIN).is_some()).map(|s| s.id.clone()).collect();
            failed.extend(phone::save_commented(d, &all).err().map(|e| e.to_string()));
            return;
        };
        let mut now = old.clone();
        now.retain(|id| d.share_dir(id).is_some_and(|p| p.is_dir()));
        for s in ready.iter().filter(|s| !old.contains(&s.id)) {
            let Some(c) = first_comment(d, &s.id, &self.owner, now_unix() - NEWS_SECONDS) else { continue };
            // an id of its own, so it doesn't take the place of "ready to watch"
            if self.tell(d, s, &format!("{}.comment", s.id), || comment_payload(s, &c), failed) {
                now.insert(s.id.clone());
            }
        }
        if now != old {
            failed.extend(phone::save_commented(d, &now).err().map(|e| e.to_string()));
        }
    }

    /// Send one notification to every phone. `false`: a phone is still to be tried again.
    fn tell(&mut self, d: &ReviewDir, s: &ShareRecord, collapse: &str, body: impl FnOnce() -> Value, failed: &mut Vec<String>) -> bool {
        let phones: Vec<Phone> = phone::phones(d).into_iter().filter(|p| !p.push.is_empty()).collect();
        if phones.is_empty() {
            return true;
        }
        if !self.service.ready() {
            failed.push(format!("{}: no notification sent, there is no “{KEYCHAIN_ITEM}” in the Keychain", s.title));
            return true;
        }
        let body = body();
        let mut settled = true;
        for p in phones {
            let mark = (collapse.to_string(), s.revision, p.id.clone());
            if self.reached.contains(&mark) {
                continue;
            }
            let mut body = body.clone();
            // a cut, not a comment: it counts on the app's icon
            let unseen = if collapse == s.id { phone::unseen_with(d, &p, &s.id) } else { None };
            if let Some(u) = &unseen {
                body["aps"]["badge"] = json!(u.len());
            }
            match self.service.send(&p, collapse, &body) {
                Sent::Ok => {
                    if unseen.is_some() {
                        failed.extend(phone::announced_to(d, &p.id, &s.id).err().map(|e| e.to_string()));
                    }
                    self.reached.insert(mark);
                }
                Sent::Gone => {
                    let _ = phone::drop_push(d, &p.id, &p.push);
                    failed.push(format!("{}: {} no longer takes notifications", s.title, p.name));
                }
                Sent::Failed(e) => {
                    failed.push(format!("{}: {}: {e}", s.title, p.name));
                    self.wait_until = Some(Instant::now() + RETRY);
                    settled = false;
                }
            }
        }
        settled
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CommentEvent, EventKind, Rendition};
    use crate::store::tests::share;

    /// Answers from a list, then `Ok`; records what was sent.
    #[derive(Default)]
    struct Fake {
        answers: Vec<Sent>,
        sent: Vec<(String, Value)>,
    }

    impl Service for Fake {
        fn ready(&mut self) -> bool {
            true
        }
        fn send(&mut self, phone: &Phone, _: &str, payload: &Value) -> Sent {
            self.sent.push((phone.name.clone(), payload.clone()));
            if self.answers.is_empty() { Sent::Ok } else { self.answers.remove(0) }
        }
    }

    fn announcer(f: Fake) -> Announcer<Fake> {
        Announcer::new(f, "Jo Park".into())
    }

    fn comment(d: &ReviewDir, share: &str, author: &str, text: &str) {
        let id = crate::token::new_id().unwrap();
        let (author, text, at_unix) = (author.into(), text.into(), now_unix());
        d.append_event(share, &CommentEvent { id: id.clone(), kind: EventKind::Add, comment: id, author, text, frame: 1, device: "d".into(), at_unix })
            .unwrap();
    }

    fn put(d: &ReviewDir, id: &str, title: &str, revision: u32) {
        let mut s = share(id);
        (s.title, s.revision, s.created_unix) = (title.into(), revision, now_unix());
        s.renditions = vec![Rendition { name: "hd".into(), width: 2, height: 2, bitrate_kbps: 1 }];
        d.save_share(&s).unwrap();
        std::fs::write(d.media_path(id, "hd", revision).unwrap(), b"x").unwrap();
    }

    fn with_phone() -> (tempfile::TempDir, ReviewDir) {
        let t = tempfile::tempdir().unwrap();
        let d = ReviewDir::new(t.path());
        let key = phone::pair(&d, &phone::start_pairing(&d).unwrap(), "Phone").unwrap().unwrap();
        let p = phone::phone_of(&d, &key).unwrap();
        assert!(phone::set_push(&d, &p.id, &"ab".repeat(32), false).unwrap());
        (t, d)
    }

    #[test]
    fn each_new_cut_is_announced_once_and_old_ones_never() {
        let (_t, d) = with_phone();
        put(&d, "00000000000000a1", "Day 05 v1", 0);
        let mut a = announcer(Fake::default());
        a.tick(&d);
        assert!(a.service.sent.is_empty(), "what was there before notifications were set up is not news");
        put(&d, "00000000000000a2", "Day 05 v2", 0);
        a.tick(&d);
        a.tick(&d);
        assert_eq!(a.service.sent.len(), 1);
        assert_eq!(a.service.sent[0].1["review"], "00000000000000a2");
        // the same link with an updated cut is news; so it stays after the server restarts
        put(&d, "00000000000000a1", "Day 05 v1", 1);
        a.tick(&d);
        assert_eq!(a.service.sent[1].1["revision"], 1);
        let mut again = announcer(Fake::default());
        again.tick(&d);
        assert!(again.service.sent.is_empty());
    }

    #[test]
    fn a_new_cut_counts_on_the_icon_of_a_phone_that_keeps_count() {
        let (_t, d) = with_phone();
        let id = phone::phones(&d)[0].id.clone();
        put(&d, "00000000000000a1", "Day 05 v1", 0);
        let mut a = announcer(Fake::default());
        a.tick(&d);
        put(&d, "00000000000000b1", "Day 06 v1", 0);
        a.tick(&d);
        assert!(a.service.sent[0].1["aps"]["badge"].is_null(), "an app that never said what it has seen");
        phone::set_unseen(&d, &id, &["00000000000000a1".into(), "gone".into()]).unwrap();
        put(&d, "00000000000000c1", "Day 07 v1", 0);
        a.tick(&d);
        assert_eq!(a.service.sent[1].1["aps"]["badge"], 2);
        // the phone is off and says nothing; a version takes the place of one it hasn't opened
        put(&d, "00000000000000c2", "Day 07 v2", 0);
        a.tick(&d);
        assert_eq!(a.service.sent[2].1["aps"]["badge"], 2);
        put(&d, "00000000000000e1", "Day 08 v1", 0);
        a.tick(&d);
        assert_eq!(a.service.sent[3].1["aps"]["badge"], 3);
        comment(&d, "00000000000000e1", "Ana", "hi");
        a.tick(&d);
        assert!(a.service.sent[4].1["aps"]["badge"].is_null(), "a comment leaves the number alone");
        phone::set_unseen(&d, &id, &[]).unwrap();
        put(&d, "00000000000000e1", "Day 08 v1", 1);
        a.tick(&d);
        assert_eq!(a.service.sent[5].1["aps"]["badge"], 1, "an updated cut of one that was opened");
    }

    #[test]
    fn a_failed_send_is_tried_again_and_a_dead_address_dropped() {
        let (_t, d) = with_phone();
        let mut a = announcer(Fake { answers: vec![Sent::Failed("offline".into()), Sent::Ok, Sent::Gone], ..Default::default() });
        a.tick(&d);
        put(&d, "00000000000000a1", "Day 05 v1", 0);
        assert_eq!(a.tick(&d).len(), 1);
        a.tick(&d);
        assert_eq!(a.service.sent.len(), 1, "not again at once");
        a.wait_until = None;
        a.tick(&d);
        a.tick(&d);
        assert_eq!(a.service.sent.len(), 2);
        put(&d, "00000000000000a2", "Day 05 v2", 0);
        a.tick(&d);
        assert!(phone::phones(&d)[0].push.is_empty());
    }

    #[test]
    fn a_video_is_announced_at_somebody_elses_first_comment_and_never_again() {
        let (_t, d) = with_phone();
        put(&d, "00000000000000a1", "Day 05 v1", 0);
        put(&d, "00000000000000a2", "Day 05 v2", 0);
        comment(&d, "00000000000000a1", "Ana", "from before");
        let mut a = announcer(Fake::default());
        a.tick(&d);
        comment(&d, "00000000000000a1", "Ana", "more");
        for own in ["Jo", " jo park"] {
            comment(&d, "00000000000000a2", own, "mine");
        }
        a.tick(&d);
        assert!(a.service.sent.is_empty(), "comments from before and the owner's own are not news");
        a.service.answers = vec![Sent::Failed("offline".into())];
        comment(&d, "00000000000000a2", "Ana", "first");
        a.tick(&d);
        comment(&d, "00000000000000a2", "Ana", "second");
        a.wait_until = None;
        a.tick(&d);
        assert_eq!(a.service.sent.len(), 2, "tried again after a failure");
        let sent = &a.service.sent[1].1;
        assert_eq!(sent["review"], "00000000000000a2");
        assert!(sent["aps"]["alert"]["body"].as_str().unwrap().contains("first"));
        // more comments, another person, a restart: quiet
        comment(&d, "00000000000000a2", "Rob", "third");
        a.tick(&d);
        assert_eq!(a.service.sent.len(), 2);
        let mut again = announcer(Fake::default());
        again.tick(&d);
        // an updated cut is announced itself, the comments on it are not
        put(&d, "00000000000000a2", "Day 05 v2", 1);
        comment(&d, "00000000000000a2", "Ana", "fourth");
        again.tick(&d);
        again.tick(&d);
        assert_eq!(again.service.sent.len(), 1);
        assert_eq!(again.service.sent[0].1["revision"], 1);
    }

    #[test]
    fn apples_answers_are_told_apart() {
        assert_eq!(verdict("\n200"), Sent::Ok);
        assert_eq!(verdict("{\"reason\":\"Unregistered\"}\n410"), Sent::Gone);
        assert_eq!(verdict("{\"reason\":\"BadDeviceToken\"}\n400"), Sent::Gone);
        assert!(matches!(verdict("{\"reason\":\"ExpiredProviderToken\"}\n403"), Sent::Failed(w) if w.contains("ProviderToken")));
        assert!(matches!(verdict("\n000"), Sent::Failed(_)));
    }

    #[test]
    fn the_token_verifies_with_the_public_key() {
        use p256::ecdsa::{VerifyingKey, signature::Verifier};
        use p256::pkcs8::{EncodePrivateKey, LineEnding};
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let p8 = key.to_pkcs8_pem(LineEnding::LF).unwrap().to_string();
        let t = signed_token(&Key { key_id: "K".into(), team_id: "T".into(), topic: "x".into(), p8 }, 1).unwrap();
        let (head, sig) = t.rsplit_once('.').unwrap();
        let sig = Signature::from_slice(&URL_SAFE_NO_PAD.decode(sig).unwrap()).unwrap();
        VerifyingKey::from(&key).verify(head.as_bytes(), &sig).unwrap();
    }

    #[test]
    fn nothing_escapes_a_curl_config_value() {
        assert_eq!(quoted("a\"b\\c\nurl = x"), "\"a\\\"b\\\\c url = x\"");
    }
}
