//! Feedback about the FilmCraft Review phone app, sent from inside it: what should change, a picture of
//! the screen with marks on it, and what the app was doing.
//!
//! Reports are kept as folders any tool on this machine can read (`docs/review-links.md` § Feedback on
//! the phone app). Several programs change them, so a new report appears in one rename and a change
//! holds the report's `.lock` folder. Fields this version doesn't know are kept.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use regex::Regex;
use serde_json::{Map, Value, json};

use crate::server::http::form_pairs;
use crate::store::{private_dir, read_json, write_atomic};
use crate::text::clean;

/// Largest request with a report in it: the picture in base64, and the words.
pub const MAX_BODY: usize = 3_500_000;
const MAX_SHOT: usize = 2_500_000;
const MAX_WORDS: usize = 3000;
const MAX_REPLY: usize = 4000;
const MAX_STATE: usize = 8000;
/// A lock this old was left by a program that died.
const LOCK_STALE: Duration = Duration::from_secs(10);
const LOCK_WAIT: Duration = Duration::from_secs(20);

type Report = Map<String, Value>;

/// A "no" with a sentence for the person. `status` is the HTTP status.
#[derive(Debug, PartialEq, Eq)]
pub struct Refused {
    pub status: u16,
    pub message: String,
}

fn no(status: u16, message: impl Into<String>) -> Refused {
    Refused { status, message: message.into() }
}

impl From<io::Error> for Refused {
    fn from(e: io::Error) -> Self {
        match e.kind() {
            io::ErrorKind::TimedOut => no(503, "Another program is changing this report. Try again in a moment."),
            io::ErrorKind::StorageFull => no(507, "There is no room left on the computer that keeps the reports."),
            _ => no(500, format!("The server could not save that: {e}")),
        }
    }
}

fn now() -> String {
    DateTime::<Utc>::from(std::time::SystemTime::now()).to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn text<'a>(r: &'a Report, k: &str) -> &'a str {
    r.get(k).and_then(Value::as_str).unwrap_or("")
}

fn cut(v: Option<&Value>, max: usize) -> String {
    v.and_then(Value::as_str).and_then(|s| clean(s, max, false)).unwrap_or_default()
}

fn number(v: Option<&Value>, max: f64) -> f64 {
    v.and_then(Value::as_f64).unwrap_or(0.0).clamp(0.0, max)
}

/// The last `max` entries of a list.
fn last(v: Option<&Value>, max: usize) -> &[Value] {
    let all = v.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    all.get(all.len().saturating_sub(max)..).unwrap_or_default()
}

/// Keys, emails and phone numbers, in text nobody typed on purpose (errors, addresses).
static PRIVATE: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    [
        (r"(?i)\b(?:sk|pk|rk|ghp|gho|xox[abprs]|aik|key|tok|whsec)[-_][\w-]{8,}", "[key]"),
        (r"(?i)\bBearer\s+\S+", "Bearer [key]"),
        (r"\beyJ[\w-]{10,}\.[\w-]+\.[\w-]+", "[key]"),
        (r"[\w.+-]+@[\w-]+\.[\w.]+", "[email]"),
        (r"(?:\+?1[\s.-]*)?\(?\b\d{3}\)?[\s.-]+\d{3}[\s.-]+\d{4}\b|\+\d{10,15}\b", "[phone]"),
    ]
    .into_iter()
    .filter_map(|(re, with)| Some((Regex::new(re).ok()?, with)))
    .collect()
});

fn scrub(s: &str) -> String {
    PRIVATE.iter().fold(s.to_string(), |s, (re, with)| re.replace_all(&s, *with).into_owned())
}

fn scrub_all(v: &Value) -> Value {
    match v {
        Value::String(s) => scrub(s).into(),
        Value::Array(a) => a.iter().map(scrub_all).collect(),
        Value::Object(o) => o.iter().map(|(k, v)| (scrub(k), scrub_all(v))).collect::<Report>().into(),
        _ => v.clone(),
    }
}

/// The screen a report is about: a plain path, with at most three plain ids from its query.
fn clean_route(v: Option<&Value>) -> String {
    let all = cut(v, 500);
    let all = all.split('#').next().unwrap_or("");
    let (path, query) = all.split_once('?').unwrap_or((all, ""));
    let plain = path.starts_with('/') && !path[1..].starts_with(['/', '\\']) && !path.contains(|c: char| c.is_whitespace() || "\"'<>\\".contains(c));
    if !plain || path.chars().count() > 300 {
        return "/".into();
    }
    let secret = ["token", "key", "secret", "code", "email", "phone", "name"];
    let id = |s: &str, max: usize, more: &str| !s.is_empty() && s.len() <= max && s.chars().all(|c| c.is_ascii_alphabetic() || more.contains(c));
    let keep: Vec<String> = form_pairs(query.as_bytes())
        .into_iter()
        .filter(|(k, v)| {
            let k = k.to_ascii_lowercase();
            id(&k, 20, "_") && k != "q" && !secret.iter().any(|s| k.contains(s)) && id(v, 40, "_-0123456789")
        })
        .take(3)
        .map(|(k, v)| format!("{k}={v}"))
        .collect();
    scrub(path) + if keep.is_empty() { "" } else { "?" } + &keep.join("&")
}

fn clean_context(c: Option<&Value>) -> Value {
    let at = |k: &str| c.and_then(|c| c.get(k));
    let mut out = Report::new();
    for k in ["app_version", "device", "os", "browser", "locale"] {
        let v = cut(at(k), 300);
        if !v.is_empty() {
            out.insert(k.into(), v.into());
        }
    }
    if let Some(v) = at("viewport").filter(|v| v.is_object()) {
        out.insert("viewport".into(), json!({ "w": number(v.get("w"), 20_000.0), "h": number(v.get("h"), 20_000.0), "scale": number(v.get("scale"), 10.0) }));
    }
    if let Some(v) = at("touch").filter(|v| v.is_boolean()) {
        out.insert("touch".into(), v.clone());
    }
    out.insert("trail".into(), last(at("trail"), 12).iter().map(|v| clean_route(Some(v))).collect());
    out.insert("errors".into(), last(at("errors"), 5).iter().map(|v| scrub(&cut(Some(v), 400))).filter(|s| !s.is_empty()).collect());
    if let Some(v) = at("state").filter(|v| v.is_object()) {
        let size = v.to_string().chars().count();
        out.insert("state".into(), if size <= MAX_STATE { scrub_all(v) } else { json!({ "too_big": size }) });
    }
    out.into()
}

fn clean_pin(p: &Value) -> Value {
    let f = |k: &str| number(p.get(k), 1.0);
    json!({ "x": f("x"), "y": f("y"), "w": f("w"), "h": f("h"), "target": cut(p.get("target"), 600), "text": scrub(&cut(p.get("text"), 200)) })
}

/// The picture of a report and its file ending; `None` when there is none, or it can't be one.
fn read_shot(v: Option<&Value>) -> Option<(&'static str, Vec<u8>)> {
    let data = base64::engine::general_purpose::STANDARD.decode(v?.as_str()?).ok()?;
    let kind = if data.starts_with(&[0xff, 0xd8]) {
        "jpg"
    } else if data.starts_with(b"\x89PNG") {
        "png"
    } else if data.get(8..12) == Some(b"WEBP") {
        "webp"
    } else {
        return None;
    };
    (data.len() <= MAX_SHOT).then_some((kind, data))
}

/// What a report says about itself on top of its file.
fn shown(mut r: Report) -> Value {
    let label = label(text(&r, "status"));
    r.insert("status_label".into(), label.into());
    r.remove("from");
    r.into()
}

fn label(status: &str) -> &'static str {
    match status {
        "triage" => "Waiting for a yes",
        "working" => "Being worked on",
        "check" => "Ready to check",
        "done" => "Fixed",
        "declined" => "Not changing",
        _ => "Open",
    }
}

/// What a person does to a report: `reply`, `fixed` or `wrong`. Agents on this machine work on the
/// files themselves.
fn act(r: &mut Report, args: &Value, who: &str) -> Result<(), Refused> {
    let status = text(r, "status").to_string();
    let closed = matches!(status.as_str(), "done" | "declined");
    let said = cut(args.get("text"), MAX_REPLY);
    let at = now();
    let is = format!("#{} is \"{}\"", r.get("n").and_then(Value::as_u64).unwrap_or(0), label(&status));
    let mut set = |k: &str, v: Value| r.insert(k.into(), v);
    match args.get("do").and_then(Value::as_str).unwrap_or("") {
        "reply" if said.is_empty() => return Err(no(400, "Write the reply first.")),
        "reply" => {
            let asked = set("waiting_on", Value::Null).unwrap_or(Value::Null);
            // an answer clears the question; a fix that needs checking stays with the person until they check it
            let answered = !matches!(status.as_str(), "check" | "triage") && (asked == who || asked == "anyone");
            if !answered {
                set("waiting_on", asked);
            }
        }
        "fixed" if closed => return Err(no(409, format!("{is} already."))),
        "fixed" => {
            let outcome = r.get("fix_summary").filter(|v| v.is_string()).cloned();
            r.insert("outcome".into(), outcome.unwrap_or_else(|| if said.is_empty() { "Fixed".into() } else { said.clone().into() }));
            r.insert("status".into(), "done".into());
            r.insert("waiting_on".into(), Value::Null);
            r.insert("closed_at".into(), at.clone().into());
        }
        "wrong" if !closed && status != "check" => return Err(no(409, format!("{is}, so it's open already."))),
        "wrong" if said.is_empty() => return Err(no(400, "Say what is still wrong, so the next try can fix it.")),
        "wrong" => {
            for k in ["waiting_on", "outcome", "closed_at", "claimed_by", "claimed_at"] {
                set(k, Value::Null);
            }
            set("status", "open".into());
            let times = r.get("reopened").and_then(Value::as_u64).unwrap_or(0);
            r.insert("reopened".into(), times.saturating_add(1).into());
        }
        other => return Err(no(400, format!("There is no \"{}\".", clean(other, 40, true).unwrap_or_default()))),
    }
    if !said.is_empty() {
        let reply = json!({ "author": who, "author_kind": "team", "body": said, "at": at });
        match r.get_mut("replies").and_then(Value::as_array_mut) {
            Some(all) => all.push(reply),
            None => _ = r.insert("replies".into(), json!([reply])),
        }
    }
    r.insert("updated_at".into(), at.into());
    Ok(())
}

/// The reports of one app: `<dir>/items/0012/{report.json, shot.jpg}`.
pub struct Reports {
    items: PathBuf,
    app: String,
    /// One new report at a time, so one sent twice at once is saved once.
    adding: Mutex<()>,
}

/// Held while a report changes; the folder goes when it is dropped.
struct Locked(PathBuf);

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir(&self.0);
    }
}

impl Reports {
    /// The reports in `dir`, a folder named after the app.
    pub fn new(dir: &Path) -> Self {
        let app = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        Self { items: dir.join("items"), app, adding: Mutex::new(()) }
    }

    /// The folder shared by every app on this Mac (`FEEDBACK_HOME` moves it); elsewhere, one beside
    /// the reviews.
    pub fn shared_dir(review: &Path) -> PathBuf {
        let set = |k: &str| std::env::var_os(k).filter(|v| !v.is_empty()).map(PathBuf::from);
        let mac = || set("HOME").filter(|_| cfg!(target_os = "macos")).map(|h| h.join("Library/Application Support/feedback"));
        set("FEEDBACK_HOME").or_else(mac).unwrap_or_else(|| review.join("feedback")).join("filmcraft-review")
    }

    fn folder(&self, n: u64) -> PathBuf {
        self.items.join(format!("{n:04}"))
    }

    fn numbers(&self) -> Vec<u64> {
        let name = |e: std::fs::DirEntry| e.file_name().to_str().filter(|s| s.len() >= 4 && s.bytes().all(|b| b.is_ascii_digit()))?.parse().ok();
        let mut all: Vec<u64> = std::fs::read_dir(&self.items).into_iter().flatten().flatten().filter_map(name).collect();
        all.sort_unstable();
        all
    }

    fn read(&self, n: u64) -> Option<Report> {
        let r: Report = read_json(&self.folder(n).join("report.json")).ok()?;
        (r.get("gone") != Some(&Value::Bool(true))).then_some(r)
    }

    fn write(dir: &Path, r: &Report) -> io::Result<()> {
        write_atomic(&dir.join("report.json"), &serde_json::to_vec_pretty(r).map_err(io::Error::other)?)
    }

    pub fn list(&self) -> Vec<Value> {
        self.numbers().into_iter().filter_map(|n| self.read(n)).map(shown).collect()
    }

    pub fn get(&self, n: u64) -> Option<Value> {
        self.read(n).map(shown)
    }

    /// The picture of a report and its type.
    pub fn shot(&self, n: u64) -> Option<(PathBuf, &'static str)> {
        self.read(n)?;
        let types = [("jpg", "image/jpeg"), ("png", "image/png"), ("webp", "image/webp")];
        types.into_iter().map(|(end, mime)| (self.folder(n).join(format!("shot.{end}")), mime)).find(|(p, _)| p.is_file())
    }

    /// Save what `who` sent and return its number. The same `id` again gives the same number.
    pub fn submit(&self, sent: &Value, who: &str) -> Result<u64, Refused> {
        let body = cut(sent.get("body"), MAX_WORDS);
        if body.chars().count() < 3 {
            return Err(no(400, "Say what should change first."));
        }
        let id = sent.get("id").and_then(Value::as_str).unwrap_or("");
        if !(12..=64).contains(&id.len()) || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
            return Err(no(400, "The report needs an id."));
        }
        let _one = self.adding.lock().unwrap_or_else(PoisonError::into_inner);
        let numbers = self.numbers();
        if let Some(n) = numbers.iter().rev().find(|n| self.read(**n).is_some_and(|r| text(&r, "id") == id)) {
            return Ok(*n);
        }
        let at = now();
        let report = json!({
            "v": 1, "id": id, "app": self.app, "status": "open", "body": body, "route": clean_route(sent.get("route")),
            "reporter": who, "reporter_kind": "team", "pins": last(sent.get("pins"), 12).iter().map(clean_pin).collect::<Vec<_>>(),
            "context": clean_context(sent.get("context")), "waiting_on": null, "reopened": 0, "replies": [], "created_at": at, "updated_at": at,
        });
        let Value::Object(mut report) = report else { return Err(no(500, "The report could not be put together.")) };
        private_dir(&self.items)?;
        let new = self.items.join(format!(".new-{id}"));
        let _ = std::fs::remove_dir_all(&new);
        let saved = private_dir(&new).and_then(|()| self.place(&new, &mut report, read_shot(sent.get("shot")), numbers.last().copied().unwrap_or(0)));
        if saved.is_err() {
            let _ = std::fs::remove_dir_all(&new);
        }
        Ok(saved?)
    }

    /// Fill the folder `new` and move it to the first free number after `after`.
    fn place(&self, new: &Path, report: &mut Report, shot: Option<(&str, Vec<u8>)>, after: u64) -> io::Result<u64> {
        // a picture that can't be stored never costs the words
        let has_shot = shot.is_some_and(|(end, data)| write_atomic(&new.join(format!("shot.{end}")), &data).is_ok());
        report.insert("has_shot".into(), has_shot.into());
        let mut n = after;
        loop {
            n = n.saturating_add(1);
            report.insert("n".into(), n.into());
            Self::write(new, report)?;
            // a numbered folder is never empty, so moving onto one fails and the next number is tried
            match std::fs::rename(new, self.folder(n)) {
                Ok(()) => return Ok(n),
                Err(e) if matches!(e.kind(), io::ErrorKind::DirectoryNotEmpty | io::ErrorKind::AlreadyExists) => {}
                Err(e) => return Err(e),
            }
        }
    }

    fn lock(&self, n: u64) -> io::Result<Locked> {
        let path = self.folder(n).join(".lock");
        let start = Instant::now();
        loop {
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(Locked(path)),
                Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
                Err(_) if start.elapsed() > LOCK_WAIT => return Err(io::ErrorKind::TimedOut.into()),
                Err(_) => {}
            }
            let age = std::fs::metadata(&path).and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            if age.is_some_and(|a| a > LOCK_STALE) {
                let _ = std::fs::remove_dir(&path);
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    /// Do what `args` asks (`{"do": "wrong", "text": "…"}`) in `who`'s name. `Ok(None)`: no such report.
    pub fn change(&self, n: u64, args: &Value, who: &str) -> Result<Option<Value>, Refused> {
        if self.read(n).is_none() {
            return Ok(None);
        }
        let _lock = self.lock(n)?;
        let Some(mut r) = self.read(n) else { return Ok(None) };
        act(&mut r, args, who)?;
        Self::write(&self.folder(n), &r)?;
        Ok(Some(shown(r)))
    }

    /// Delete a report and its picture. What stays says only that the number is taken, so it never
    /// means another report. `Ok(false)`: no such report.
    pub fn delete(&self, n: u64) -> Result<bool, Refused> {
        if self.read(n).is_none() {
            return Ok(false);
        }
        let _lock = self.lock(n)?;
        if self.read(n).is_none() {
            return Ok(false);
        }
        while let Some((picture, _)) = self.shot(n) {
            std::fs::remove_file(picture)?;
        }
        let gone = Report::from_iter([("n".into(), n.into()), ("gone".into(), true.into())]);
        Self::write(&self.folder(n), &gone)?;
        Ok(true)
    }
}
