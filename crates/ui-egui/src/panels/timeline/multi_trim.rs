//! Fork: trimming several selected clips at once. Dragging the edge of one of several selected clips
//! (or of one of several picked edit points) trims that edge of all of them by the same amount, in
//! one undo step, and the drag stops for all of them at the first limit any of them reaches.

use craft::timeline::{ClipEdge, ClipEdit, TrimKind};
use filmcraft_edit::TrimMode;
use filmcraft_project::{ClipId, Sequence, TrackId};
use filmcraft_time::Tick;

use crate::FilmcraftApp;

/// The trim `edit` makes: the clip, its edge, the mode and whether its linked partners trim along; `None` for
/// another edit or a kind of trim that takes one clip.
fn trim(edit: &ClipEdit) -> Option<(ClipId, filmcraft_edit::Edge, TrimMode, bool, Tick)> {
    let ClipEdit::Trim { clip, edge, kind, delta, linked } = edit else { return None };
    let mode = match kind {
        TrimKind::Trim => TrimMode::Regular,
        TrimKind::Ripple => TrimMode::Ripple,
        _ => return None,
    };
    let edge = if *edge == ClipEdge::In { filmcraft_edit::Edge::In } else { filmcraft_edit::Edge::Out };
    Some((ClipId(clip.0), edge, mode, *linked, *delta))
}

/// The other clips whose edge a drag's `edit` trims along.
pub(super) fn others(app: &FilmcraftApp, edit: &ClipEdit) -> Vec<ClipId> {
    let (Some((clip, edge, mode, linked, _)), Some(seq)) = (trim(edit), app.session.active_sequence()) else { return Vec::new() };
    trim_others(&app.session, seq, clip, edge, mode, linked)
}

/// The delta every edge of a drag's `edit` with `others` can take; `None` when it trims one clip, whose limits the
/// Timeline keeps.
pub(super) fn delta(app: &FilmcraftApp, edit: &ClipEdit, others: &[ClipId]) -> Option<Tick> {
    let (clip, edge, mode, linked, delta) = trim(edit)?;
    if others.is_empty() {
        return None;
    }
    filmcraft_engine::commands::trim_delta_group(&app.session, clip, others, edge, mode, delta, linked).ok()
}

/// The other clips whose `edge` trims along when `clip`'s edge is dragged: the other selected
/// clips when `clip` is selected, and the other selected edit points of the same side and kind when
/// `clip`'s edge is one of them. Not `clip`'s own linked partners (`linked` decides those), nor
/// clips on locked tracks. A ripple keeps one edge per track: a clip whose track (or whose linked
/// partner's track) already ripples is left out.
fn trim_others(
    session: &filmcraft_engine::Session,
    seq: &Sequence,
    clip: ClipId,
    edge: filmcraft_edit::Edge,
    mode: filmcraft_edit::TrimMode,
    linked: bool,
) -> Vec<ClipId> {
    use filmcraft_engine::commands::{trim_members, with_links};
    use filmcraft_engine::trim::TrimKind;
    let st = &session.state;
    let mut picked: Vec<ClipId> = Vec::new();
    if st.selection.contains(&clip) {
        picked.extend(st.selection.iter().copied());
    }
    let out = edge == filmcraft_edit::Edge::Out;
    let kind = if mode == filmcraft_edit::TrimMode::Ripple { TrimKind::Ripple } else { TrimKind::Trim };
    if st.edit_points.iter().any(|e| e.clip == clip && e.out == out) {
        picked.extend(st.edit_points.iter().filter(|e| e.out == out && e.kind == kind).map(|e| e.clip));
    }
    let own = with_links(session, &[clip]);
    let unlocked = |c: &ClipId| seq.find_item(*c).is_some_and(|(t, _)| seq.track(t).is_some_and(|tr| !tr.locked));
    let mut others: Vec<ClipId> = Vec::new();
    for c in picked {
        if !own.contains(&c) && !others.contains(&c) && unlocked(&c) {
            others.push(c);
        }
    }
    if mode != filmcraft_edit::TrimMode::Ripple {
        return others;
    }
    let tracks_of = |cs: &[ClipId]| -> Vec<TrackId> { cs.iter().filter_map(|c| seq.find_item(*c).map(|(t, _)| t)).collect() };
    let mut used = tracks_of(&trim_members(session, clip, &[], linked));
    let mut kept = Vec::new();
    for c in others {
        // already rippling as a partner of a kept clip
        if trim_members(session, clip, &kept, linked).contains(&c) {
            continue;
        }
        let tracks = tracks_of(&trim_members(session, c, &[], linked));
        if tracks.iter().enumerate().any(|(i, t)| used.contains(t) || tracks[..i].contains(t)) {
            continue;
        }
        used.extend(tracks);
        kept.push(c);
    }
    kept
}
