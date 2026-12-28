//! Review links (File ▸ Submit for Review…): render a sequence for the web, share it as a private
//! link served by the review server, and turn reviewers' comments into markers on that sequence.
//! File ▸ Resubmit for Review… puts a new render of the same sequence on the same link, with its
//! comments ([`resubmit`]).
//!
//! The server (`filmcraft-review`, its own process) only writes comments to disk. This module
//! reads them: [`sync`] applies every comment event not yet in the share's ledger to the open
//! project, one undo step each, so a remote marker can be undone and auto-save covers it. Comments
//! for a project that is not open wait on disk and are applied when it opens. The marker's web
//! address is the comment's link (`…#c=<comment id>`), which is how later edits and deletes find it.
//!
//! A note is done or not done. The comment log holds which (the page and [`mark_done`] both write
//! it there), and its marker shows it: red until it is done, then green with a check in its name.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use filmcraft_export::{ExportSettings, Format, GpuRendering, HardwareEncoding, SizeCopy};
use filmcraft_project::{HexColor, ItemId, Label, Marker, MarkerId, MarkerKind};
use filmcraft_review::model::{Comment, CommentEvent, EventKind, Rendition, SHARE_FORMAT, ShareRecord, fold};
pub use filmcraft_review::store::ReviewDir;
use filmcraft_review::store::{Bind, ReviewConfig, now_unix};
use filmcraft_review::{phone, text, timing, token};
use filmcraft_time::{Tick, TimeRange};
use serde_json::{Value, json};

use crate::commands::{bad, bool_p, str_p, u64_p};
use crate::export_tools::spawn_export;
use crate::panels::Level;
use crate::{EngineError, Event, Result, Session};

const CMD: &str = "review.share";
const RESUBMIT: &str = "review.resubmit";
const MARK: &str = "review.markDone";

/// The colour of a note that is not done (red), and of one that is (green). The review page uses
/// the same pair.
pub const TODO: HexColor = HexColor([0xff, 0x5c, 0x5c]);
pub const DONE: HexColor = HexColor([0x3e, 0xcf, 0x7a]);
/// What a done note's marker name starts with, so colour is not the only sign.
const CHECK: &str = "✓ ";

/// Starts the review server (or finds it running) for a Review folder. Installed by the desktop
/// app, which knows its own executable.
pub type Launcher = Arc<dyn Fn(&ReviewDir) -> std::result::Result<(), String> + Send + Sync>;

/// Runs the read-only `tailscale status --json` and `tailscale funnel status --json` (with
/// `--socket` when the argument is not empty). Installed by the desktop app.
pub type TunnelProbe = Arc<dyn Fn(&str) -> filmcraft_review::tunnel::ProbeOutput + Send + Sync>;

/// Review-link state of a session.
#[derive(Default)]
pub struct ReviewRuntime {
    /// `<data dir>/Review` (None: review links are off, e.g. in the browser build).
    pub dir: Option<ReviewDir>,
    pub launcher: Option<Launcher>,
    pub tunnel: Option<TunnelProbe>,
    /// Renders still to make, one at a time.
    renders: Vec<PendingRender>,
    /// Events applied in this session whose ledger could not be written yet.
    applied_unsaved: HashSet<String>,
    /// Shares whose sequence is missing, reported once.
    reported: HashSet<String>,
}

struct PendingRender {
    share: String,
    renditions: Vec<Rendition>,
    /// The export that writes them all.
    job: u64,
    sequence: ItemId,
    /// A resubmit: the share as it will be once every file is rendered. Until then the link keeps
    /// showing the cut it has.
    next: Option<ShareRecord>,
}

impl ReviewRuntime {
    /// Whether renders of any share are still running.
    pub fn rendering(&self) -> bool {
        !self.renders.is_empty()
    }
}

fn dir(s: &Session, cmd: &str) -> Result<ReviewDir> {
    s.review.dir.clone().ok_or_else(|| bad(cmd, "review links are not available in this build"))
}

/// The renditions for a sequence of `w`×`h`, smallest first: `low` within 640×360 for a weak phone signal,
/// `small` within 960×540 for phones, `mid` within 1920×1080 at a weight a home connection behind a
/// tunnel carries, `hd` the same at full weight. Sizes the sequence is too small for
/// are left out.
pub fn renditions(w: u32, h: u32) -> Vec<Rendition> {
    fn fit(w: u32, h: u32, mw: u32, mh: u32) -> (u32, u32) {
        let (w, h) = (w.max(2), h.max(2));
        let s = (f64::from(mw) / f64::from(w)).min(f64::from(mh) / f64::from(h)).min(1.0);
        let even = |v: f64| ((v / 2.0).round() as u32 * 2).max(2);
        (even(f64::from(w) * s), even(f64::from(h) * s))
    }
    let mut out: Vec<Rendition> = Vec::new();
    for (name, mw, mh, kbps) in [("low", 640, 360, 500), ("small", 960, 540, 1400), ("mid", 1920, 1080, 3000), ("hd", 1920, 1080, 6000)] {
        let (rw, rh) = fit(w, h, mw, mh);
        // `hd` is `mid`'s picture at twice the weight; a sequence too small for `mid` needs neither
        if out.last().is_none_or(|l| (l.width, l.height) != (rw, rh) || l.name == "mid") {
            out.push(Rendition { name: name.into(), width: rw, height: rh, bitrate_kbps: kbps });
        }
    }
    out
}

/// The base of review links: the public URL (tunnel) when set, else this Mac's LAN address.
pub fn link_base(cfg: &ReviewConfig) -> String {
    let public = cfg.public_base_url.trim().trim_end_matches('/');
    if !public.is_empty() {
        return public.to_string();
    }
    let host = match cfg.bind {
        Bind::Local => "localhost".to_string(),
        Bind::Lan => filmcraft_review::server::lan_ipv4().map(|ip| ip.to_string()).unwrap_or_else(|| "localhost".into()),
    };
    format!("http://{host}:{}", cfg.port)
}

/// The link of a share.
pub fn link(cfg: &ReviewConfig, share: &ShareRecord) -> String {
    format!("{}/r/{}/", link_base(cfg), share.token)
}

fn same_file(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => false,
    }
}

fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// The share record for the sequence and range a command names, without an id or a token.
fn plan(s: &Session, p: &Value, cmd: &str, seq: ItemId) -> Result<(ShareRecord, TimeRange)> {
    let project_path = s.path.clone().ok_or_else(|| bad(cmd, "save the project first: review comments come back to its file"))?;
    let project = s.project.clone();
    let q = project.sequence(seq).ok_or_else(|| bad(cmd, "no such sequence"))?;
    let title = project.item(seq).map(|i| i.name.clone()).unwrap_or_else(|| "Sequence".into());
    let rate = q.settings.frame_rate;
    let fd = rate.frame_duration();
    let range = match str_p(p, "range") {
        None | Some("entire") => TimeRange::from_bounds(Tick::ZERO, q.duration().max(fd)),
        Some("inOut") => filmcraft_export::export_range(&project, seq, &filmcraft_export::ExportSettings::default()).map_err(|e| bad(cmd, e.to_string()))?,
        Some(other) => return Err(bad(cmd, format!("range `{other}`: entire | inOut"))),
    };
    let end = range.start.0.checked_add(range.duration.0).ok_or_else(|| bad(cmd, "the sequence is too long"))?;
    let frames = rate.frame_at(Tick(end.saturating_sub(1))).saturating_sub(rate.frame_at(range.start)).saturating_add(1).max(1);
    let days = u64_p(p, "expiresDays").map(|v| v.min(3650) as u32).unwrap_or(dir(s, cmd)?.config().expire_days);
    let now = now_unix();
    let record = ShareRecord {
        format: SHARE_FORMAT,
        id: String::new(),
        token: String::new(),
        title,
        project: project_path,
        sequence: seq.0,
        rate_num: rate.num,
        rate_den: rate.den,
        drop_frame: q.settings.drop_frame,
        start_timecode: q.start_timecode,
        range_start: range.start.0,
        duration_frames: frames,
        width: q.settings.width,
        height: q.settings.height,
        renditions: renditions(q.settings.width, q.settings.height),
        created_unix: now,
        expires_unix: (days > 0).then(|| now.saturating_add(i64::from(days) * 86_400)),
        revoked: false,
        revision: 0,
        submitted_unix: None,
        message: str_p(p, "message").and_then(|m| text::clean(m, text::MAX_COMMENT, false)).unwrap_or_default(),
    };
    Ok((record, range))
}

fn sequence_p(s: &Session, p: &Value) -> Result<ItemId> {
    match u64_p(p, "sequence") {
        Some(id) => Ok(ItemId(id)),
        None => s.state.active_sequence.ok_or(EngineError::NoSequence),
    }
}

/// Make sure the review server runs. Returns what to report.
fn launch(s: &mut Session, d: &ReviewDir) -> String {
    match s.review.launcher.clone() {
        Some(l) => match l(d) {
            Ok(()) => "running".to_string(),
            Err(e) => {
                s.log.push(Level::Error, "review", format!("The review server did not start: {e}"));
                format!("not running: {e}")
            }
        },
        None => "not started (no server in this host)".into(),
    }
}

/// `review.share`: render the sequence for the web and make a link.
pub fn share(s: &mut Session, p: &Value) -> Result<Value> {
    let d = dir(s, CMD)?;
    let seq = sequence_p(s, p)?;
    let (mut record, range) = plan(s, p, CMD, seq)?;
    record.token = token::new_token().map_err(|e| bad(CMD, format!("no random source: {e}")))?;
    record.id = token::new_id().map_err(|e| bad(CMD, format!("no random source: {e}")))?;
    let id = record.id.clone();
    d.ensure().map_err(|e| bad(CMD, format!("{}: {e}", d.root().display())))?;
    d.save_share(&record).map_err(|e| bad(CMD, format!("could not save the share: {e}")))?;
    let job = render(s, &d, &record, range, false)?;
    let server = launch(s, &d);
    let url = link(&d.config(), &record);
    s.events.push(Event::CopyText(url.clone()));
    s.events.push(Event::Toast { message: format!("Review link copied. Rendering {} for the web…", record.title), error: false });
    s.log.push(Level::Info, "review", format!("Submitted {} for review: {url}", record.title));
    Ok(json!({
        "link": url,
        "share": id,
        "sequence": seq.0,
        "frames": record.duration_frames,
        "renditions": record.renditions,
        "revision": 0,
        "job": job,
        "server": server,
        "expiresUnix": record.expires_unix,
        "copied": true,
    }))
}

/// `review.resubmit`: render the sequence again and put it on the link it already has. The link,
/// its comments and which of them are done stay; the cut on it changes when every file is
/// rendered, and the comments move to where their markers are now.
pub fn resubmit(s: &mut Session, p: &Value) -> Result<Value> {
    let d = dir(s, RESUBMIT)?;
    let path = s.path.clone().ok_or_else(|| bad(RESUBMIT, "save the project first"))?;
    let old = match str_p(p, "share") {
        Some(id) => d.load_share(id).map_err(|e| bad(RESUBMIT, format!("share {id}: {e}")))?,
        None => {
            let seq = sequence_p(s, p)?;
            d.shares()
                .into_iter()
                .rfind(|sh| !sh.revoked && sh.sequence == seq.0 && same_file(&sh.project, &path))
                .ok_or_else(|| bad(RESUBMIT, "this sequence has no review link yet; use Submit for Review"))?
        }
    };
    if old.revoked {
        return Err(bad(RESUBMIT, "that review link was revoked; use Submit for Review"));
    }
    if !same_file(&old.project, &path) {
        return Err(bad(RESUBMIT, format!("that review link belongs to {}, which is not the open project", old.project)));
    }
    if s.review.renders.iter().any(|r| r.share == old.id) {
        return Err(bad(RESUBMIT, "this link is still rendering"));
    }
    let seq = ItemId(old.sequence);
    let (fresh, range) = plan(s, p, RESUBMIT, seq)?;
    let next = ShareRecord {
        id: old.id.clone(),
        token: old.token.clone(),
        created_unix: old.created_unix,
        revision: old.revision.saturating_add(1),
        submitted_unix: Some(fresh.created_unix),
        ..fresh
    };
    let job = render(s, &d, &next, range, true)?;
    let server = launch(s, &d);
    let url = link(&d.config(), &next);
    s.events.push(Event::CopyText(url.clone()));
    s.events.push(Event::Toast { message: format!("Rendering {} again for the same review link…", next.title), error: false });
    s.log.push(Level::Info, "review", format!("Resubmitting {} for review: {url}", next.title));
    let comments = fold(&d.read_events(&next.id).unwrap_or_default());
    Ok(json!({
        "link": url,
        "share": next.id,
        "sequence": seq.0,
        "frames": next.duration_frames,
        "renditions": next.renditions,
        "revision": next.revision,
        "comments": comments.len(),
        "open": comments.iter().filter(|c| !c.done).count(),
        "job": job,
        "server": server,
        "expiresUnix": next.expires_unix,
        "copied": true,
    }))
}

/// Every file of a resubmit is rendered: put the new cut on the link, move the comments to where
/// their markers are in it, and remove the old cut's files.
fn publish(s: &mut Session, d: &ReviewDir, r: &PendingRender, next: &ShareRecord) -> std::io::Result<()> {
    let old = d.load_share(&r.share)?;
    // a link revoked while it rendered stays revoked
    d.save_share(&ShareRecord { revoked: old.revoked, ..next.clone() })?;
    for rend in &old.renditions {
        if let Some(p) = d.media_path(&old.id, &rend.name, old.revision) {
            let _ = std::fs::remove_file(p);
        }
    }
    let Some(rate) = timing::rate(next.rate_num, next.rate_den) else { return Ok(()) };
    let open = s.path.as_deref().is_some_and(|p| same_file(p, &next.project));
    let markers = s.project.sequence(r.sequence).filter(|_| open).map(|q| q.markers.clone()).unwrap_or_default();
    let last = next.duration_frames.saturating_sub(1).max(0);
    for c in fold(&d.read_events(&next.id)?) {
        let tag = comment_tag(&c.id);
        let at = markers.iter().find(|m| m.url.ends_with(&tag)).map(|m| rate.frame_at(Tick(m.start.0.saturating_sub(next.range_start))));
        let frame = at.unwrap_or(c.frame).clamp(0, last);
        if frame != c.frame {
            append(d, &next.id, EventKind::Move, &c.id, "", frame)?;
        }
    }
    Ok(())
}

/// Add an event of the app's own to a share's log.
fn append(d: &ReviewDir, share: &str, kind: EventKind, comment: &str, author: &str, frame: i64) -> std::io::Result<()> {
    let id = token::new_id().map_err(std::io::Error::other)?;
    let ev = CommentEvent {
        id,
        kind,
        comment: comment.to_string(),
        author: author.to_string(),
        text: String::new(),
        frame,
        device: String::new(),
        at_unix: now_unix(),
    };
    d.append_event(share, &ev)
}

/// Render every rendition of `share` in one export: the largest is rendered, on the GPU where it
/// can be, and the smaller ones are scaled from the same frames. A `resubmit` goes on the link
/// once it is done. Returns the job id.
fn render(s: &mut Session, d: &ReviewDir, share: &ShareRecord, range: TimeRange, resubmit: bool) -> Result<u64> {
    let mut sizes = Vec::with_capacity(share.renditions.len());
    for r in &share.renditions {
        let path = d.partial_media_path(&share.id, &r.name).ok_or_else(|| bad(CMD, "bad share id"))?;
        let _ = std::fs::remove_file(&path);
        sizes.push(SizeCopy { path: path_str(&path), width: r.width, height: r.height, bitrate_kbps: r.bitrate_kbps });
    }
    let main = sizes.pop().ok_or_else(|| bad(CMD, "nothing to render"))?;
    let settings = ExportSettings {
        format: Format::H264,
        path: main.path,
        frame_size: Some((main.width, main.height)),
        bitrate_kbps: main.bitrate_kbps,
        range: Some(range),
        hardware_encoding: HardwareEncoding::Auto,
        gpu_rendering: GpuRendering::Auto,
        copies: sizes,
        ..Default::default()
    };
    let sequence = ItemId(share.sequence);
    let project = s.project.clone();
    let (job, _) = spawn_export(s, project, sequence, settings, format!("Review {}", share.title), crate::JobKind::Export, false)?;
    let next = resubmit.then(|| share.clone());
    s.review.renders.push(PendingRender { share: share.id.clone(), renditions: share.renditions.clone(), job, sequence, next });
    Ok(job)
}

/// The files of a finished render take their names, and a resubmit goes on its link.
fn finished(s: &mut Session, d: &ReviewDir, r: &PendingRender) -> std::io::Result<()> {
    let revision = r.next.as_ref().map_or(0, |n| n.revision);
    for rend in &r.renditions {
        let (Some(from), Some(to)) = (d.partial_media_path(&r.share, &rend.name), d.media_path(&r.share, &rend.name, revision)) else {
            return Err(std::io::Error::other("bad share id"));
        };
        std::fs::rename(&from, &to)?;
        s.log.push(Level::Info, "review", format!("Review video ready ({} {}×{})", rend.name, rend.width, rend.height));
    }
    match &r.next {
        Some(next) => publish(s, d, r, next),
        None => Ok(()),
    }
}

/// Follow review renders: when one is finished its files are moved into place.
/// Called with the other background polls (cheap when nothing renders).
pub fn poll(s: &mut Session) {
    if s.review.renders.is_empty() {
        return;
    }
    let Some(d) = s.review.dir.clone() else { return };
    let mut renders = std::mem::take(&mut s.review.renders);
    renders.retain(|r| {
        let Some(j) = s.jobs.iter().find(|j| j.id == r.job) else { return false };
        let result = j.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        match result {
            None => return true,
            Some(Ok(_)) => match finished(s, &d, r) {
                Ok(()) => {
                    let message = if r.next.is_some() { "The review link has the new cut" } else { "Review video ready" };
                    s.events.push(Event::Toast { message: message.into(), error: false });
                }
                Err(e) => {
                    s.log.push(Level::Error, "review", format!("The review render could not be put on its link: {e}"));
                    s.events.push(Event::Toast { message: format!("Review render failed: {e}"), error: true });
                }
            },
            Some(Err(e)) => {
                for rend in &r.renditions {
                    if let Some(p) = d.partial_media_path(&r.share, &rend.name) {
                        let _ = std::fs::remove_file(p);
                    }
                }
                s.log.push(Level::Error, "review", format!("Review render failed: {e}"));
                s.events.push(Event::Toast { message: format!("Review render failed: {e}"), error: true });
            }
        }
        false
    });
    renders.append(&mut s.review.renders);
    s.review.renders = renders;
}

/// The marker a comment makes: a note that is not done yet.
fn marker_for(id: MarkerId, at: Tick, ev: &CommentEvent, url: String) -> Marker {
    Marker {
        url,
        author: ev.author.clone(),
        custom_color: Some(TODO),
        id,
        start: at,
        duration: Tick::ZERO,
        name: text::marker_name(&ev.author, &ev.text),
        comment: ev.text.clone(),
        kind: MarkerKind::Comment,
        color: Label::Rose,
    }
}

fn comment_tag(comment: &str) -> String {
    format!("#c={comment}")
}

/// The comment a marker came from, if it is a review comment's.
fn comment_of(m: &Marker) -> Option<&str> {
    m.url.rsplit_once("#c=").map(|(_, id)| id).filter(|id| text::is_hex(id, token::ID_HEX))
}

/// How a note's marker looks, done or not: its colour and name. `None`: it already looks so.
fn look(m: &Marker, done: bool) -> Option<(HexColor, String)> {
    let bare = m.name.strip_prefix(CHECK).unwrap_or(&m.name);
    let name = if done && !bare.is_empty() { format!("{CHECK}{bare}") } else { bare.to_string() };
    let color = if done { DONE } else { TODO };
    (m.custom_color != Some(color) || m.name != name).then_some((color, name))
}

/// Whether a marker is a note that has been marked done.
pub fn is_done(m: &Marker) -> bool {
    m.custom_color == Some(DONE)
}

/// Give a sequence's markers the look of their notes (`done`: which markers are notes, and
/// whether each is done). One undo step, shared by notes marked one after another.
fn paint(s: &mut Session, seq: ItemId, done: impl Fn(&Marker) -> Option<bool>) -> Result<()> {
    let Some(q) = s.project.sequence(seq) else { return Ok(()) };
    let looks: HashMap<MarkerId, (HexColor, String)> = q.markers.iter().filter_map(|m| Some((m.id, look(m, done(m)?)?))).collect();
    if looks.is_empty() {
        return Ok(());
    }
    s.edit_merged("Review Notes Marked", "review.marks", |p, _| {
        let q = p.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
        for m in &mut q.markers {
            if let Some((color, name)) = looks.get(&m.id) {
                m.custom_color = Some(*color);
                m.name = name.clone();
            }
        }
        Ok(())
    })
}

/// [`paint`] for the notes of a share.
fn paint_notes(s: &mut Session, seq: ItemId, notes: &[Comment]) -> Result<()> {
    let done: HashMap<String, bool> = notes.iter().map(|c| (c.id.clone(), c.done)).collect();
    paint(s, seq, |m| done.get(comment_of(m)?).copied())
}

/// Apply one comment event to the sequence. `Ok(false)`: nothing to do (already there, or its
/// marker is gone).
fn apply(s: &mut Session, share: &ShareRecord, seq: ItemId, ev: &CommentEvent, url: &str) -> Result<bool> {
    let tag = comment_tag(&ev.comment);
    let q = s.project.sequence(seq).ok_or(EngineError::NoSequence)?;
    let existing = q.markers.iter().position(|m| m.url.ends_with(&tag));
    let who = if ev.author.is_empty() { "a reviewer".to_string() } else { ev.author.clone() };
    match ev.kind {
        EventKind::Add => {
            if existing.is_some() {
                return Ok(false);
            }
            let rate = timing::rate(share.rate_num, share.rate_den).ok_or_else(|| bad("review.sync", "the share has no frame rate"))?;
            let Some(at) = timing::frame_to_tick(rate, Tick(share.range_start), share.duration_frames, ev.frame) else {
                s.log.push(Level::Warning, "review", format!("A comment from {who} is outside the shared video; skipped"));
                return Ok(false);
            };
            let url = format!("{url}{tag}");
            s.edit(&format!("Review Comment from {who}"), |p, _| {
                let id = MarkerId(p.next_id);
                p.next_id = p.next_id.checked_add(1).ok_or_else(|| EngineError::Other("out of ids".into()))?;
                let q = p.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                q.markers.push(marker_for(id, at, ev, url));
                q.markers.sort_by_key(|m| m.start);
                Ok(())
            })?;
            let tc = timing::timecode(rate, share.drop_frame, timing::tc_base(rate, share.start_timecode, Tick(share.range_start)), ev.frame);
            s.events.push(Event::Toast { message: format!("{who} commented at {tc}: {}", text::marker_name("", &ev.text)), error: false });
            Ok(true)
        }
        EventKind::Edit => {
            let Some(i) = existing else { return Ok(false) };
            s.edit(&format!("Review Comment Edited by {who}"), |p, _| {
                let q = p.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                if let Some(m) = q.markers.get_mut(i) {
                    m.comment = ev.text.clone();
                    m.name = text::marker_name(&m.author, &ev.text);
                }
                Ok(())
            })?;
            Ok(true)
        }
        EventKind::Delete => {
            let Some(i) = existing else { return Ok(false) };
            s.edit(&format!("Review Comment Deleted by {who}"), |p, _| {
                let q = p.sequence_mut(seq).ok_or(EngineError::NoSequence)?;
                if i < q.markers.len() {
                    q.markers.remove(i);
                }
                Ok(())
            })?;
            Ok(true)
        }
        // `sync` gives the markers their notes' look once the events are in
        EventKind::Done | EventKind::Reopen => Ok(existing.is_some()),
        // the note's marker is where it was found
        EventKind::Move => Ok(false),
    }
}

/// Apply the comments waiting for the open project (`review.sync`). Cheap when there are none:
/// it lists the shares and reads the logs of this project's shares.
pub fn sync(s: &mut Session) -> Result<Value> {
    let Some(d) = s.review.dir.clone() else { return Ok(json!({"applied": 0})) };
    let Some(path) = s.path.clone() else { return Ok(json!({"applied": 0})) };
    let cfg = d.config();
    let mut applied_n = 0u64;
    let mut waiting = 0u64;
    for share in d.shares().into_iter().filter(|sh| same_file(&sh.project, &path)) {
        let events = match d.read_events(&share.id) {
            Ok(e) => e,
            Err(e) => {
                s.log.push(Level::Error, "review", format!("Review comments of {}: {e}", share.title));
                continue;
            }
        };
        let mut ledger: BTreeSet<String> = d.applied(&share.id);
        // applied earlier in this session, but the ledger could not be written then
        let unsaved: Vec<String> =
            events.iter().filter(|e| s.review.applied_unsaved.contains(&e.id) && !ledger.contains(&e.id)).map(|e| e.id.clone()).collect();
        let todo: Vec<CommentEvent> = events.iter().filter(|e| !ledger.contains(&e.id) && !s.review.applied_unsaved.contains(&e.id)).cloned().collect();
        if todo.is_empty() && unsaved.is_empty() {
            continue;
        }
        let seq = ItemId(share.sequence);
        if !todo.is_empty() && s.project.sequence(seq).is_none() {
            waiting += todo.len() as u64;
            if s.review.reported.insert(share.id.clone()) {
                s.log.push(
                    Level::Warning,
                    "review",
                    format!("{} review comments wait for sequence “{}”, which is not in this project", todo.len(), share.title),
                );
            }
            continue;
        }
        let url = link(&cfg, &share);
        for ev in &todo {
            match apply(s, &share, seq, ev, &url) {
                Ok(done) => applied_n += u64::from(done),
                Err(e) => s.log.push(Level::Error, "review", format!("Review comment: {e}")),
            }
            ledger.insert(ev.id.clone());
        }
        if !todo.is_empty()
            && let Err(e) = paint_notes(s, seq, &fold(&events))
        {
            s.log.push(Level::Error, "review", format!("Review notes: {e}"));
        }
        ledger.extend(unsaved.iter().cloned());
        match d.save_applied(&share.id, &ledger) {
            Ok(()) => s.review.applied_unsaved.retain(|e| !ledger.contains(e)),
            Err(e) => {
                s.log.push(Level::Error, "review", format!("Could not record applied review comments: {e}"));
                s.review.applied_unsaved.extend(todo.iter().map(|e| e.id.clone()));
            }
        }
    }
    Ok(json!({"applied": applied_n, "waiting": waiting}))
}

/// A note as `review.notes` reports it.
fn note_json(s: &Session, sh: &ShareRecord, c: &Comment, marker: Option<&Marker>) -> Value {
    let rate = timing::rate(sh.rate_num, sh.rate_den);
    let base = rate.map(|r| timing::tc_base(r, sh.start_timecode, Tick(sh.range_start)));
    json!({
        "note": c.id,
        "share": sh.id,
        "sequence": sh.sequence,
        "title": sh.title,
        "author": c.author,
        "text": c.text,
        "frame": c.frame,
        "timecode": rate.zip(base).map(|(r, b)| timing::timecode(r, sh.drop_frame, b, c.frame)),
        "done": c.done,
        "doneBy": c.done_by,
        "atUnix": c.at_unix,
        "marker": marker.map(|m| m.id.0),
        "time": marker.map(|m| m.start.0),
        "inProject": s.path.as_deref().is_some_and(|p| same_file(&sh.project, p)),
    })
}

/// `review.notes`: the notes on a sequence (the active one; `sequence`, `share` or `project: true`
/// for every sequence of the project) and which are done: the comments of its links, and the
/// comment markers placed by hand.
pub fn notes(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "review.notes";
    let d = dir(s, cmd)?;
    let status = match str_p(p, "status") {
        None | Some("all") => None,
        Some("open") => Some(false),
        Some("done") => Some(true),
        Some(other) => return Err(bad(cmd, format!("status `{other}`: all | open | done"))),
    };
    let share = str_p(p, "share");
    let whole = bool_p(p, "project").unwrap_or(false);
    let seq = if share.is_some() || whole { None } else { Some(sequence_p(s, p)?) };
    let path = s.path.clone();
    let mut out = Vec::new();
    let (mut open, mut done) = (0u64, 0u64);
    let mut count = |is: bool| {
        if is {
            done += 1
        } else {
            open += 1
        }
        status.is_none_or(|want| want == is)
    };
    for sh in d.shares() {
        let wanted = match (share, seq) {
            (Some(id), _) => sh.id == id,
            (None, Some(q)) => sh.sequence == q.0 && path.as_deref().is_some_and(|p| same_file(&sh.project, p)),
            (None, None) => path.as_deref().is_some_and(|p| same_file(&sh.project, p)),
        };
        if !wanted {
            continue;
        }
        let markers = s.project.sequence(ItemId(sh.sequence)).map(|q| q.markers.clone()).unwrap_or_default();
        for c in fold(&d.read_events(&sh.id).unwrap_or_default()) {
            if count(c.done) {
                out.push(note_json(s, &sh, &c, markers.iter().find(|m| comment_of(m) == Some(c.id.as_str()))));
            }
        }
    }
    if let Some(q) = seq.and_then(|id| s.project.sequence(id)) {
        let clock = q.clock();
        for m in q.markers.iter().filter(|m| m.kind == MarkerKind::Comment && comment_of(m).is_none()) {
            let is = is_done(m);
            if count(is) {
                out.push(json!({
                    "marker": m.id.0,
                    "sequence": seq.map(|q| q.0),
                    "author": m.author,
                    "name": m.name,
                    "text": m.comment,
                    "time": m.start.0,
                    "timecode": clock.timecode(m.start),
                    "done": is,
                }));
            }
        }
    }
    Ok(json!({ "notes": out, "open": open, "done": done }))
}

fn ids_p<'a>(p: &'a Value, one: &str, many: &str) -> Vec<&'a Value> {
    let list = p.get(many).and_then(Value::as_array).map(|a| a.iter().collect::<Vec<_>>()).unwrap_or_default();
    p.get(one).filter(|v| !v.is_null()).into_iter().chain(list).collect()
}

/// `review.markDone`: mark notes done (or, with `done: false`, not done after all). It is written
/// to the comment log, so the review page shows it, and the notes' markers turn green (or red). A
/// marker placed by hand has no comment and only changes its look.
pub fn mark_done(s: &mut Session, p: &Value) -> Result<Value> {
    let d = dir(s, MARK)?;
    let done = bool_p(p, "done").unwrap_or(true);
    let by = str_p(p, "by").and_then(|b| text::clean(b, text::MAX_NAME, true)).unwrap_or_default();
    let mut ids = BTreeSet::new();
    for v in ids_p(p, "note", "notes") {
        let id = v.as_str().filter(|id| text::is_hex(id, token::ID_HEX)).ok_or_else(|| bad(MARK, format!("note {v}: not a note id (see review.notes)")))?;
        ids.insert(id.to_string());
    }
    let mut by_hand = BTreeSet::new();
    let marker_ids = ids_p(p, "marker", "markers");
    let seq = if marker_ids.is_empty() { None } else { Some(sequence_p(s, p)?) };
    if let Some(seq) = seq {
        let q = s.project.sequence(seq).ok_or_else(|| bad(MARK, "no such sequence"))?;
        for v in marker_ids {
            let m = v.as_u64().and_then(|id| q.markers.iter().find(|m| m.id.0 == id)).ok_or_else(|| bad(MARK, format!("no marker {v} in that sequence")))?;
            match comment_of(m) {
                Some(id) => ids.insert(id.to_string()),
                None => by_hand.insert(m.id),
            };
        }
    }
    if ids.is_empty() && by_hand.is_empty() {
        return Err(bad(MARK, "need `note`, `notes`, `marker` or `markers`"));
    }
    // every note is found before any is written
    let mut found: Vec<(ShareRecord, Comment)> = Vec::new();
    for sh in d.shares() {
        for c in fold(&d.read_events(&sh.id).unwrap_or_default()) {
            if ids.contains(&c.id) {
                found.push((sh.clone(), c));
            }
        }
    }
    let missing: Vec<&String> = ids.iter().filter(|id| !found.iter().any(|(_, c)| c.id == **id)).collect();
    if !missing.is_empty() {
        return Err(bad(MARK, format!("no such note: {missing:?}")));
    }
    let kind = if done { EventKind::Done } else { EventKind::Reopen };
    let mut changed = 0u64;
    for (sh, c) in found.iter().filter(|(_, c)| c.done != done) {
        append(&d, &sh.id, kind, &c.id, &by, 0).map_err(|e| bad(MARK, format!("could not save: {e}")))?;
        changed += 1;
    }
    sync(s)?;
    // a note whose marker was recoloured (or undone) since gets its look back
    if let Some(path) = s.path.clone() {
        let shares: BTreeSet<&str> = found.iter().filter(|(sh, _)| same_file(&sh.project, &path)).map(|(sh, _)| sh.id.as_str()).collect();
        for (sh, _) in &found {
            if shares.contains(sh.id.as_str()) {
                paint_notes(s, ItemId(sh.sequence), &fold(&d.read_events(&sh.id).unwrap_or_default()))?;
            }
        }
    }
    if let Some(seq) = seq {
        paint(s, seq, |m| by_hand.contains(&m.id).then_some(done))?;
    }
    Ok(json!({ "done": done, "notes": ids, "markers": by_hand.iter().map(|m| m.0).collect::<Vec<_>>(), "changed": changed }))
}

fn share_json(cfg: &ReviewConfig, d: &ReviewDir, sh: &ShareRecord, now: i64) -> Value {
    let events = d.read_events(&sh.id).unwrap_or_default();
    let comments = fold(&events);
    let applied = d.applied(&sh.id);
    let ready: Vec<&str> =
        sh.renditions.iter().filter(|r| d.media_path(&sh.id, &r.name, sh.revision).is_some_and(|p| p.is_file())).map(|r| r.name.as_str()).collect();
    json!({
        "share": sh.id,
        "title": sh.title,
        "link": link(cfg, sh),
        "project": sh.project,
        "sequence": sh.sequence,
        "createdUnix": sh.created_unix,
        "expiresUnix": sh.expires_unix,
        "revoked": sh.revoked,
        "live": sh.is_live(now),
        "comments": comments.len(),
        "open": comments.iter().filter(|c| !c.done).count(),
        "revision": sh.revision,
        "submittedUnix": sh.submitted(),
        "pending": events.iter().filter(|e| !applied.contains(&e.id)).count(),
        "ready": ready,
    })
}

/// `review.list`: the shares of the open project (`all`: every share).
pub fn list(s: &mut Session, p: &Value) -> Result<Value> {
    let d = dir(s, "review.list")?;
    let cfg = d.config();
    let all = bool_p(p, "all").unwrap_or(false);
    let now = now_unix();
    let path = s.path.clone();
    let mut v: Vec<Value> =
        d.shares().iter().filter(|sh| all || path.as_deref().is_some_and(|p| same_file(&sh.project, p))).map(|sh| share_json(&cfg, &d, sh, now)).collect();
    for sh in &mut v {
        sh["rendering"] = json!(s.review.renders.iter().any(|r| sh["share"] == r.share.as_str()));
    }
    Ok(json!({ "shares": v, "folder": path_str(d.root()) }))
}

/// `review.revoke`: the link stops working at once.
pub fn revoke(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "review.revoke";
    let d = dir(s, cmd)?;
    let id = str_p(p, "share").ok_or_else(|| bad(cmd, "need `share`"))?;
    let mut sh = d.load_share(id).map_err(|e| bad(cmd, format!("share {id}: {e}")))?;
    sh.revoked = true;
    d.save_share(&sh).map_err(|e| bad(cmd, e.to_string()))?;
    s.log.push(Level::Info, "review", format!("Revoked the review link of {}", sh.title));
    Ok(json!({"share": id, "revoked": true}))
}

/// `review.pairPhone`: a one-time link that pairs the FilmCraft Review phone app with this Mac.
pub fn pair_phone(s: &mut Session, _: &Value) -> Result<Value> {
    let cmd = "review.pairPhone";
    let d = dir(s, cmd)?;
    let code = phone::start_pairing(&d).map_err(|e| bad(cmd, e.to_string()))?;
    let server = launch(s, &d);
    let url = format!("{}/app/pair/{code}", link_base(&d.config()));
    s.events.push(Event::CopyText(url.clone()));
    s.events.push(Event::Toast { message: "Pairing link copied. Open it on the iPhone within a day; it works once.".into(), error: false });
    Ok(json!({ "link": url, "expiresUnix": now_unix().saturating_add(phone::PAIR_SECONDS), "server": server, "copied": true }))
}

/// `review.phones`: the paired phones.
pub fn phones(s: &mut Session, _: &Value) -> Result<Value> {
    let d = dir(s, "review.phones")?;
    let list: Vec<Value> = phone::phones(&d)
        .into_iter()
        .map(|p| json!({ "phone": p.id, "name": p.name, "pairedUnix": p.paired_unix, "seenUnix": p.seen_unix, "notifications": !p.push.is_empty() }))
        .collect();
    Ok(json!({ "phones": list }))
}

/// `review.removePhone`: the phone's key stops working at once.
pub fn remove_phone(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "review.removePhone";
    let d = dir(s, cmd)?;
    let id = str_p(p, "phone").ok_or_else(|| bad(cmd, "need `phone` (see review.phones)"))?;
    if !phone::remove(&d, id).map_err(|e| bad(cmd, e.to_string()))? {
        return Err(bad(cmd, format!("no paired phone {id}")));
    }
    Ok(json!({ "phone": id, "removed": true }))
}

/// Check a public base URL: `http(s)://host[:port][/path]`, no credentials, query or fragment.
fn public_base(v: &str) -> std::result::Result<String, String> {
    let v = v.trim().trim_end_matches('/');
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.len() > 200 || v.chars().any(|c| c.is_whitespace() || c.is_control()) || v.contains(['?', '#', '@', '\\', '"', '<', '>']) {
        return Err("publicBaseUrl: a plain http(s) address, like https://review.example.net".into());
    }
    let rest = v.strip_prefix("https://").or_else(|| v.strip_prefix("http://")).ok_or("publicBaseUrl must start with https:// or http://")?;
    if rest.is_empty() || rest.starts_with('/') {
        return Err("publicBaseUrl needs a host".into());
    }
    Ok(v.to_string())
}

/// `review.config`: read, or change, where the server listens and what links look like.
pub fn config(s: &mut Session, p: &Value) -> Result<Value> {
    let cmd = "review.config";
    let d = dir(s, cmd)?;
    let mut cfg = d.config();
    let mut changed = false;
    if let Some(port) = u64_p(p, "port") {
        cfg.port = u16::try_from(port).ok().filter(|p| *p >= 1024).ok_or_else(|| bad(cmd, "port: 1024–65535"))?;
        changed = true;
    }
    if let Some(b) = str_p(p, "bind") {
        cfg.bind = match b {
            "lan" => Bind::Lan,
            "local" => Bind::Local,
            _ => return Err(bad(cmd, "bind: lan | local")),
        };
        changed = true;
    }
    if let Some(u) = str_p(p, "publicBaseUrl") {
        cfg.public_base_url = public_base(u).map_err(|e| bad(cmd, e))?;
        changed = true;
    }
    if let Some(days) = u64_p(p, "expireDays") {
        cfg.expire_days = days.min(3650) as u32;
        changed = true;
    }
    if changed {
        d.save_config(&cfg).map_err(|e| bad(cmd, e.to_string()))?;
    }
    Ok(json!({
        "port": cfg.port,
        "bind": cfg.bind,
        "publicBaseUrl": cfg.public_base_url,
        "expireDays": cfg.expire_days,
        "linkBase": link_base(&cfg),
        "folder": path_str(d.root()),
        "changed": changed,
        "note": if changed { "a running server keeps its port and bind until it restarts" } else { "" },
    }))
}

fn socket_path(v: &str) -> std::result::Result<String, String> {
    let v = v.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.len() > 300 || !v.starts_with('/') || v.chars().any(char::is_control) {
        return Err("socket: an absolute path to a tailscaled socket, or \"\" for Tailscale's default".into());
    }
    Ok(v.to_string())
}

/// `review.funnel`: whether reviewers off this network can reach the links through Tailscale
/// Funnel, and the steps still to do. Read-only towards Tailscale: it never signs in, turns Funnel
/// on or changes the tailnet. `socket` sets the tailscaled socket to ask; `use: true` sets
/// `publicBaseUrl` to the Funnel address once Funnel forwards to the review server.
pub fn funnel(s: &mut Session, p: &Value) -> Result<Value> {
    use filmcraft_review::tunnel;
    let cmd = "review.funnel";
    let d = dir(s, cmd)?;
    let probe = s.review.tunnel.clone().ok_or_else(|| bad(cmd, "Tailscale status is not available in this build"))?;
    let mut cfg = d.config();
    let mut changed = false;
    if let Some(sock) = str_p(p, "socket") {
        cfg.tailscale_socket = socket_path(sock).map_err(|e| bad(cmd, e))?;
        changed = true;
    }
    let out = probe(&cfg.tailscale_socket);
    let st = tunnel::read(&out, cfg.port);
    if bool_p(p, "use") == Some(true) {
        let base = st.base_url().ok_or_else(|| bad(cmd, "Funnel does not forward to the review server yet; do the steps first"))?;
        cfg.public_base_url = base;
        changed = true;
    }
    if changed {
        d.save_config(&cfg).map_err(|e| bad(cmd, e.to_string()))?;
    }
    let steps = tunnel::steps(&st, cfg.port, &cfg.tailscale_socket, &cfg.public_base_url);
    let funnel_base = st.base_url();
    Ok(json!({
        "tool": out.tool,
        "state": st.state,
        "dnsName": st.dns_name,
        "httpsCertificates": st.https_certs,
        "funnelAllowed": st.funnel_allowed,
        "funnelPorts": st.funnel_ports,
        "portsInUse": st.taken,
        "serving": st.serving,
        "tailnetOnly": st.tailnet_only,
        "funnelBaseUrl": funnel_base,
        "socket": cfg.tailscale_socket,
        "port": cfg.port,
        "publicBaseUrl": cfg.public_base_url,
        "linkBase": link_base(&cfg),
        "ready": steps.is_empty() && funnel_base.is_some(),
        "steps": steps,
        "changed": changed,
        "stop": st.serving.map(|port| format!("{} funnel --https={port} off", tunnel::command(&cfg.tailscale_socket))),
    }))
}

/// Start the review server if a live share needs it (the desktop app calls this at start, so
/// links work again after the Mac restarts and FilmCraft opens).
pub fn ensure_server_for_live_shares(s: &mut Session) {
    let (Some(d), Some(l)) = (s.review.dir.clone(), s.review.launcher.clone()) else { return };
    let now = now_unix();
    if d.shares().iter().any(|sh| sh.is_live(now))
        && let Err(e) = l(&d)
    {
        s.log.push(Level::Error, "review", format!("The review server did not start: {e}"));
    }
}

/// The folder a session's review data lives in, for a data folder.
pub fn dir_for(data_dir: &Path) -> PathBuf {
    data_dir.join("Review")
}
