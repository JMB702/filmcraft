//! Fork: the markers of a clip, drawn along its top: its master clip's (or nested sequence's) inside the part it plays,
//! then its own, in the marker colours, with a tooltip. A range marker also gets a band.

use std::cell::RefCell;

use craft::ui::primitives::ContentPainterCx;
use egui::{Color32, Rect, Shape, Stroke, pos2, vec2};
use filmcraft_project::{Sequence, TrackItem};
use filmcraft_time::Tick;

use crate::FilmcraftApp;

/// A marker as a clip draws it.
struct Mark {
    /// Its automation id, `timeline.clipMarker.<clip>.<marker>`.
    id: String,
    /// Where the pointer finds it.
    area: Rect,
    /// The part of `area` on show.
    visible: Rect,
    name: String,
    tooltip: String,
}

/// The clip markers a pass drew: the painter only has `&FilmcraftApp`, so it lists them here for [`after`].
#[derive(Default)]
pub(crate) struct ClipMarks(RefCell<Vec<Mark>>);

/// Draws the markers of clip `it` of `seq`: `x_of` is where a sequence time shows, `(body, visible)` the clip's body and
/// the part of it on show. The `ghost` of a copying drag draws its markers but has no tooltips or ids of its own.
pub(super) fn paint(
    app: &FilmcraftApp,
    cx: &ContentPainterCx<'_>,
    seq: &Sequence,
    it: &TrackItem,
    (body, visible): (Rect, Rect),
    x_of: impl Fn(Tick) -> f32,
    ghost: bool,
) {
    if it.duration <= Tick::ZERO || body.width() < 4.0 {
        return;
    }
    for shown in filmcraft_engine::clip_markers::clip_markers(&app.session.project, seq, it) {
        let m = &shown.marker;
        let [r, g, b] = m.custom_color.map_or_else(|| app.session.prefs.labels.rgb(m.color), |c| c.0);
        let color = Color32::from_rgb(r, g, b);
        let x = x_of(shown.start);
        if shown.duration > Tick::ZERO {
            let band = Rect::from_min_max(pos2(x, body.min.y + 1.0), pos2(x_of(shown.start + shown.duration), body.min.y + 4.0));
            cx.data_shapes([Shape::rect_filled(band, 0.0, color.gamma_multiply(0.6))]);
        }
        let flag = Rect::from_min_size(pos2(x - 3.5, body.min.y + 1.0), vec2(7.0, 9.0));
        let point = flag.max.y - 3.5;
        let outline = vec![flag.left_top(), flag.right_top(), pos2(flag.max.x, point), pos2(x, flag.max.y), pos2(flag.min.x, point)];
        cx.data_shapes([Shape::convex_polygon(outline, color, Stroke::new(1.0, Color32::BLACK))]);
        let area = flag.expand(1.0);
        let on_show = area.intersect(visible);
        if !ghost && on_show.is_positive() {
            let says = !(m.name.trim().is_empty() && m.comment.trim().is_empty());
            app.tl.clip_marks.0.borrow_mut().push(Mark {
                id: format!("timeline.clipMarker.{}.{}", it.id.0, m.id.0),
                area,
                visible: on_show,
                name: m.name.clone(),
                tooltip: if says { crate::panels::markers_panel::marker_tooltip(m) } else { String::new() },
            });
        }
    }
}

/// Gives the markers drawn their automation ids, and the one under the pointer its tooltip.
pub(super) fn after(app: &FilmcraftApp, ui: &egui::Ui) {
    let pointer = ui.ctx().pointer_hover_pos().filter(|p| ui.clip_rect().contains(*p) && ui.ctx().dragged_id().is_none());
    for mark in app.tl.clip_marks.0.take() {
        crate::automation::access_region(ui, &mark.id, mark.area, &mark.name);
        if !mark.tooltip.is_empty() && pointer.is_some_and(|p| mark.visible.contains(p)) {
            egui::Tooltip::always_open(ui.ctx().clone(), ui.layer_id(), egui::Id::unique(("clip-marker", &mark.id)), egui::PopupAnchor::Pointer)
                .show(|ui| ui.label(&mark.tooltip));
        }
    }
}
