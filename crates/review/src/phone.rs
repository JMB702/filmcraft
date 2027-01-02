//! The FilmCraft Review phone app: pairing a phone with this Mac, and the list of reviews it shows.
//!
//! A phone is paired with a one-time link (`review.pairPhone`), which it trades for a key of its
//! own. Only hashes of the code and the keys are on disk. A paired phone sees every live share, so
//! it can list new versions by itself; a browser with one link still sees only that link's share.

use std::collections::{BTreeMap, BTreeSet};
use std::io;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::folders::folders;
use crate::model::{ShareRecord, fold};
use crate::store::{ReviewDir, now_unix, read_json, write_atomic};
use crate::{text, timing, token};

/// How long a pairing link works.
pub const PAIR_SECONDS: i64 = 24 * 3600;
/// Most paired phones; pairing one more drops the one unused the longest.
const MAX_PHONES: usize = 10;
/// Longest device address Apple gives, in hex digits (theirs are 64 today).
const MAX_PUSH_HEX: usize = 200;

/// One paired phone (`phones.json`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Phone {
    pub id: String,
    pub name: String,
    /// SHA-256 of the phone's key.
    pub key_hash: String,
    pub paired_unix: i64,
    #[serde(default)]
    pub seen_unix: i64,
    /// Apple's address of the app on this phone; empty: it gets no notifications.
    #[serde(default)]
    pub push: String,
    /// The address belongs to Apple's test service (a build run from Xcode).
    #[serde(default)]
    pub sandbox: bool,
    /// The reviews not opened on this phone yet, as it said itself and with the cuts announced since.
    /// `None`: its app doesn't put their number on its icon.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unseen: Option<BTreeSet<String>>,
}

/// `pairing.json`: the one pairing link that is open.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pairing {
    code_hash: String,
    expires_unix: i64,
}

fn save<T: Serialize>(d: &ReviewDir, name: &str, v: &T) -> io::Result<()> {
    d.ensure()?;
    write_atomic(&d.root().join(name), &serde_json::to_vec_pretty(v).map_err(io::Error::other)?)
}

/// The paired phones.
pub fn phones(d: &ReviewDir) -> Vec<Phone> {
    read_json(&d.root().join("phones.json")).unwrap_or_default()
}

/// Hold the lock on the phone files. The server and FilmCraft are separate processes and both rewrite
/// them: without it, a phone removed in one could come back with the other's write.
fn lock(d: &ReviewDir) -> io::Result<std::fs::File> {
    d.ensure()?;
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(d.root().join("phones.lock"))?;
    f.lock()?;
    Ok(f)
}

fn save_phones(d: &ReviewDir, v: &[Phone]) -> io::Result<()> {
    save(d, "phones.json", &v)
}

/// Open a pairing link: returns its one-time code. An earlier unused code stops working.
pub fn start_pairing(d: &ReviewDir) -> io::Result<String> {
    let code = token::random_hex(token::DEVICE_HEX / 2)?;
    let code_hash = token::device_hash(&code).ok_or_else(|| io::Error::other("bad code"))?;
    save(d, "pairing.json", &Pairing { code_hash, expires_unix: now_unix().saturating_add(PAIR_SECONDS) })?;
    Ok(code)
}

/// Whether `code` is the open pairing code.
pub fn code_opens(d: &ReviewDir, code: &str) -> bool {
    let Ok(p) = read_json::<Pairing>(&d.root().join("pairing.json")) else { return false };
    now_unix() < p.expires_unix && token::device_hash(code).is_some_and(|h| token::same_secret(&h, &p.code_hash))
}

/// Trade a pairing code for a new phone's key. The code works once. `Ok(None)`: not the open code.
pub fn pair(d: &ReviewDir, code: &str, name: &str) -> io::Result<Option<String>> {
    let _lock = lock(d)?;
    if !code_opens(d, code) {
        return Ok(None);
    }
    std::fs::remove_file(d.root().join("pairing.json"))?;
    let key = token::new_token()?;
    let now = now_unix();
    let mut v = phones(d);
    v.push(Phone {
        id: token::new_id()?,
        name: text::clean(name, text::MAX_NAME, true).unwrap_or_else(|| "iPhone".into()),
        key_hash: token::device_hash(&key).ok_or_else(|| io::Error::other("bad key"))?,
        paired_unix: now,
        seen_unix: now,
        push: String::new(),
        sandbox: false,
        unseen: None,
    });
    v.sort_by_key(|p| std::cmp::Reverse(p.seen_unix));
    v.truncate(MAX_PHONES);
    save_phones(d, &v)?;
    Ok(Some(key))
}

/// The phone a key belongs to.
pub fn phone_of(d: &ReviewDir, key: &str) -> Option<Phone> {
    let h = token::is_token(key).then(|| token::device_hash(key))??;
    // compare with every phone, without stopping early
    phones(d).into_iter().fold(None, |found, p| if token::same_secret(&p.key_hash, &h) { Some(p) } else { found })
}

/// This server's answer to a phone's challenge: only a server that knows the phone's key hash can
/// give it, so the phone can tell this Mac from another machine at the same address.
pub fn proof(d: &ReviewDir, id: &str, nonce: &str) -> Option<String> {
    let hex = nonce.len() == token::DEVICE_HEX && nonce.bytes().all(|b| b.is_ascii_hexdigit());
    let p = phones(d).into_iter().find(|p| hex && p.id == id)?;
    token::device_hash(&format!("{}{nonce}", p.key_hash))
}

fn change(d: &ReviewDir, id: &str, f: impl FnOnce(&mut Phone)) -> io::Result<()> {
    let _lock = lock(d)?;
    let mut v = phones(d);
    let Some(p) = v.iter_mut().find(|p| p.id == id) else { return Ok(()) };
    let was = p.clone();
    f(p);
    if *p == was { Ok(()) } else { save_phones(d, &v) }
}

/// Note that a phone was here (to the hour, so the list isn't rewritten at every request).
pub fn seen(d: &ReviewDir, id: &str) -> io::Result<()> {
    let now = now_unix();
    change(d, id, |p| {
        if now - p.seen_unix >= 3600 {
            p.seen_unix = now;
        }
    })
}

/// Set a phone's notification address (empty: none). `false`: that isn't an address.
pub fn set_push(d: &ReviewDir, id: &str, push: &str, sandbox: bool) -> io::Result<bool> {
    if push.len() > MAX_PUSH_HEX || !push.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Ok(false);
    }
    let push = push.to_ascii_lowercase();
    let _lock = lock(d)?;
    let mut v = phones(d);
    for p in &mut v {
        if p.id == id {
            (p.push, p.sandbox) = (push.clone(), sandbox);
        } else if p.push == push {
            // the same app on the same phone, paired again: one notification, not two
            p.push.clear();
        }
    }
    save_phones(d, &v)?;
    Ok(true)
}

/// What a phone says is still to be opened on it. Only reviews there are count, so the list stays short.
pub fn set_unseen(d: &ReviewDir, id: &str, ids: &[String]) -> io::Result<()> {
    let live: BTreeSet<String> = reviews(d).into_iter().map(|(s, _)| s.id).collect();
    let unseen = ids.iter().filter(|i| live.contains(*i)).cloned().collect();
    change(d, id, |p| p.unseen = Some(unseen))
}

/// The reviews a phone hasn't opened once the cut of `share` is announced to it: a version that a newer
/// one took the place of no longer counts. `None`: the phone doesn't keep count.
pub fn unseen_with(d: &ReviewDir, p: &Phone, share: &str) -> Option<BTreeSet<String>> {
    let old = p.unseen.as_ref()?;
    Some(reviews(d).into_iter().filter(|(s, current)| *current && (s.id == share || old.contains(&s.id))).map(|(s, _)| s.id).collect())
}

/// A cut was announced to a phone.
pub fn announced_to(d: &ReviewDir, id: &str, share: &str) -> io::Result<()> {
    change(d, id, |p| {
        if let Some(u) = &mut p.unseen {
            u.insert(share.to_string());
        }
    })
}

/// Apple says this address is no longer in use.
pub fn drop_push(d: &ReviewDir, id: &str, push: &str) -> io::Result<()> {
    change(d, id, |p| {
        if p.push == push {
            p.push.clear();
        }
    })
}

/// Unpair a phone. `false`: no such phone.
pub fn remove(d: &ReviewDir, id: &str) -> io::Result<bool> {
    let _lock = lock(d)?;
    let mut v = phones(d);
    let n = v.len();
    v.retain(|p| p.id != id);
    if v.len() == n {
        return Ok(false);
    }
    save_phones(d, &v)?;
    Ok(true)
}

/// A title split into what stays the same between versions and the version number: "Day 05 v11"
/// is ("day 05", 11). A title without a number is version 0 of itself.
pub fn lineage(title: &str) -> (String, u32) {
    let t = title.trim();
    if let Some((stem, last)) = t.rsplit_once(char::is_whitespace)
        && let Some(digits) = last.strip_prefix(['v', 'V'])
        && !digits.is_empty()
        && digits.bytes().all(|b| b.is_ascii_digit())
        && let Ok(n) = digits.parse()
    {
        return (stem.trim_end().to_lowercase(), n);
    }
    (t.to_lowercase(), 0)
}

/// Whether every file of a share's cut is there.
pub fn complete(d: &ReviewDir, s: &ShareRecord) -> bool {
    !s.renditions.is_empty() && s.renditions.iter().all(|r| d.media_path(&s.id, &r.name, s.revision).is_some_and(|p| p.is_file()))
}

/// Whether `b` takes the place of `a`: a later version of the same edit, submitted after it.
fn replaces(b: &ShareRecord, a: &ShareRecord) -> bool {
    if a.id == b.id || a.project != b.project {
        return false;
    }
    let ((sa, va), (sb, vb)) = (lineage(&a.title), lineage(&b.title));
    sa == sb && (vb > va && b.submitted() >= a.submitted() || vb == va && (b.created_unix, &b.id) > (a.created_unix, &a.id))
}

/// The live, finished shares, newest first, each with whether it is the current version.
pub fn reviews(d: &ReviewDir) -> Vec<(ShareRecord, bool)> {
    let now = now_unix();
    let live: Vec<ShareRecord> = d.shares().into_iter().filter(|s| s.is_live(now) && complete(d, s)).collect();
    let mut v: Vec<(ShareRecord, bool)> = live.iter().map(|a| (a.clone(), !live.iter().any(|b| replaces(b, a)))).collect();
    v.sort_by_key(|(s, _)| std::cmp::Reverse(s.submitted()));
    v
}

/// `GET /app/reviews`: what the phone app lists.
pub fn reviews_json(d: &ReviewDir) -> Value {
    let all = reviews(d);
    let mut folders = folders(d, &all.iter().map(|(s, _)| s.clone()).collect::<Vec<_>>());
    let list: Vec<Value> = all
        .into_iter()
        .map(|(s, current)| {
            let notes = fold(&d.read_events(&s.id).unwrap_or_default());
            let (stem, version) = lineage(&s.title);
            let files: Vec<Value> = s
                .renditions
                .iter()
                .map(|r| {
                    let bytes = d.media_path(&s.id, &r.name, s.revision).and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len());
                    json!({ "name": r.name, "width": r.width, "height": r.height, "bitrateKbps": r.bitrate_kbps, "bytes": bytes })
                })
                .collect();
            json!({
                "id": s.id,
                "token": s.token,
                "title": s.title,
                "folder": folders.remove(&s.id).unwrap_or_default(),
                "edit": stem,
                "version": version,
                "current": current,
                "revision": s.revision,
                "message": s.message,
                "submittedUnix": s.submitted(),
                "expiresUnix": s.expires_unix,
                "width": s.width,
                "height": s.height,
                "durationFrames": s.duration_frames,
                "rateNum": s.rate_num,
                "rateDen": s.rate_den,
                "dropFrame": s.drop_frame,
                "tcBase": timing::rate(s.rate_num, s.rate_den).map_or(0, |r| timing::tc_base(r, s.start_timecode, filmcraft_time::Tick(s.range_start))),
                "files": files,
                "notes": notes.len(),
                "open": notes.iter().filter(|c| !c.done).count(),
            })
        })
        .collect();
    json!({ "reviews": list })
}

/// The cuts already announced to the phones: share id and revision (`announced.json`). `None`: no
/// list yet, so nothing on the disk now is news.
pub fn announced(d: &ReviewDir) -> Option<BTreeMap<String, u32>> {
    read_json(&d.root().join("announced.json")).ok()
}

pub fn save_announced(d: &ReviewDir, v: &BTreeMap<String, u32>) -> io::Result<()> {
    save(d, "announced.json", v)
}

/// The shares whose comments the phones were told about (`commented.json`). `None`: no list yet, so
/// the comments there now are not news.
pub fn commented(d: &ReviewDir) -> Option<BTreeSet<String>> {
    read_json(&d.root().join("commented.json")).ok()
}

pub fn save_commented(d: &ReviewDir, v: &BTreeSet<String>) -> io::Result<()> {
    save(d, "commented.json", v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::tests::share;

    #[test]
    fn versions_of_an_edit_are_told_apart_from_other_edits() {
        assert_eq!(lineage("car Thoughts Day 05 v11"), lineage("Car Thoughts Day 05  V11"));
        assert_eq!(lineage("Day 05 v11").0, lineage("Day 05 v9").0);
        assert_ne!(lineage("Day 05 Alt V1").0, lineage("Day 05 v1").0);
        assert_eq!(lineage("Day 05 Alt V1 test"), ("day 05 alt v1 test".into(), 0));
        assert_eq!(lineage("v3"), ("v3".into(), 0));
    }

    #[test]
    fn a_code_pairs_one_phone_and_the_key_opens_only_its_own() {
        let t = tempfile::tempdir().unwrap();
        let d = ReviewDir::new(t.path());
        let old = start_pairing(&d).unwrap();
        let code = start_pairing(&d).unwrap();
        assert!(pair(&d, &old, "A").unwrap().is_none(), "a newer link replaces the older one");
        let key = pair(&d, &code, "Phone").unwrap().unwrap();
        assert!(pair(&d, &code, "Thief").unwrap().is_none(), "a code works once");
        let p = phone_of(&d, &key).unwrap();
        assert_eq!(p.name, "Phone");
        assert!(phone_of(&d, &"a".repeat(64)).is_none());
        let disk = std::fs::read_to_string(d.root().join("phones.json")).unwrap();
        assert!(!disk.contains(&key), "only the key's hash is stored");
        assert!(remove(&d, &p.id).unwrap());
        assert!(phone_of(&d, &key).is_none());
    }

    #[test]
    fn writers_in_turn_never_bring_a_removed_phone_back() {
        let t = tempfile::tempdir().unwrap();
        let d = ReviewDir::new(t.path());
        for _ in 0..20 {
            let [a, b] = [(); 2].map(|()| {
                let key = pair(&d, &start_pairing(&d).unwrap(), "Phone").unwrap().unwrap();
                phone_of(&d, &key).unwrap().id
            });
            std::thread::scope(|s| {
                s.spawn(|| (0..20).for_each(|i| assert!(set_push(&d, &a, &format!("{i:064x}"), false).unwrap())));
                s.spawn(|| assert!(remove(&d, &b).unwrap()));
            });
            assert!(phones(&d).iter().all(|p| p.id != b));
            assert!(remove(&d, &a).unwrap());
        }
    }

    #[test]
    fn a_proof_needs_the_phones_key() {
        // the same key and nonce as in the phone app's test
        let t = tempfile::tempdir().unwrap();
        let d = ReviewDir::new(t.path());
        let (key, nonce) = ("ab".repeat(32), "0c".repeat(16));
        let phone = |id: &str, key: &str| Phone {
            id: id.into(),
            name: "Phone".into(),
            key_hash: token::device_hash(key).unwrap(),
            paired_unix: 0,
            seen_unix: 0,
            push: String::new(),
            sandbox: false,
            unseen: None,
        };
        save_phones(&d, &[phone("a1", &key), phone("b2", &"cd".repeat(32))]).unwrap();
        assert_eq!(proof(&d, "a1", &nonce).unwrap(), "ae8aac5e96f85a580b2f2245eb26c1395d7c49f159374d539c472d7679deb784");
        assert_ne!(proof(&d, "b2", &nonce), proof(&d, "a1", &nonce));
        assert!(proof(&d, "c3", &nonce).is_none() && proof(&d, "a1", "0c").is_none());
    }

    #[test]
    fn a_later_version_takes_the_place_of_an_earlier_one() {
        let t = tempfile::tempdir().unwrap();
        let d = ReviewDir::new(t.path());
        let put = |id: &str, title: &str, at: i64, ready: bool| {
            let mut s = share(id);
            (s.title, s.created_unix, s.token) = (title.into(), at, id.repeat(4));
            s.renditions = vec![crate::model::Rendition { name: "hd".into(), width: 2, height: 2, bitrate_kbps: 1 }];
            d.save_share(&s).unwrap();
            if ready {
                std::fs::write(d.media_path(id, "hd", 0).unwrap(), b"x").unwrap();
            }
        };
        put("00000000000000a1", "Day 05 v1", 10, true);
        put("00000000000000a2", "Day 05 v2", 20, true);
        put("00000000000000a3", "Day 05 v3", 30, false);
        put("00000000000000b1", "Day 05 Alt V1", 15, true);
        let now: BTreeMap<String, bool> = reviews(&d).into_iter().map(|(s, c)| (s.title, c)).collect();
        // v3 is still rendering: it isn't listed and v2 stays the current one
        assert_eq!(now, BTreeMap::from([("Day 05 v1".into(), false), ("Day 05 v2".into(), true), ("Day 05 Alt V1".into(), true)]));
        // v1 updated after v2 landed is news again
        let mut s = d.load_share("00000000000000a1").unwrap();
        s.submitted_unix = Some(40);
        d.save_share(&s).unwrap();
        assert!(reviews(&d).iter().all(|(_, current)| *current));
    }
}
