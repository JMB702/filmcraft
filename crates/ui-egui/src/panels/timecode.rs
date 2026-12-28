//! Timecode readouts for the active, program and source monitors.

use craft::timeline::ui::{TimecodePanel, TimecodePanelSettings, TimecodeShown, TimecodeSource, TimecodeText};
use craft::ui::contract::Bind;
use egui::Rect;
use filmcraft_engine::clip_ops::source_view;
use filmcraft_project::{TimeClock, marked_end};
use filmcraft_time::{Tick, TimeDisplay};

use crate::FilmcraftApp;
use crate::dock::PanelKind;
use crate::panels::panel_state::{TcMode, TcSource, TimecodeRow};

/// Resolves the monitor and media under its playhead for one readout.
pub fn row_text(app: &FilmcraftApp, row: &TimecodeRow) -> TimecodeShown {
    let s = &app.session;
    let source = match row.source {
        TcSource::Active if matches!(app.ui.focused, PanelKind::Source) && s.state.source_item.is_some() => TcSource::Source,
        TcSource::Active => TcSource::Program,
        x => x,
    };
    struct View {
        name: String,
        /// The panel's own times: the sequence's Start Time, or the source clip's timecode.
        clock: TimeClock,
        t: Tick,
        dur: Tick,
        marks: (Option<Tick>, Option<Tick>),
        /// Where a missing In and Out stand: the ends of the monitor's time ruler.
        span: (Tick, Tick),
        /// The time in the media at `t`, in that media's clock.
        media: Option<(Tick, TimeClock)>,
    }
    let display = row.display.unwrap_or_else(|| s.active_sequence().map_or(TimeDisplay::Timecode, |q| q.settings.display));
    let view = match source {
        // The rows read what the Source monitor shows (`source_view`): a subclip's rate is its media's, and its marks and
        // ruler are its range of that media; its timecode and sound are those of the media its chain of subclips ends in.
        TcSource::Source => s.state.source_item.and_then(|i| Some((s.project.item(i)?, source_view(s, i)?))).map(|(it, shown)| {
            let media = s.project.resolve_media(it.id).map(|(_, m, _)| m);
            let sr = media.and_then(|m| m.info.audio()).map(|a| a.sample_rate as i64).unwrap_or(48000);
            let clock = filmcraft_engine::panels::item_clock(&s.project, it)
                .filter(|clock| clock.rate == shown.rate)
                .unwrap_or_else(|| TimeClock::plain(shown.rate, false));
            let clock = TimeClock { display, sample_rate: sr, ..clock };
            View {
                name: it.name.clone(),
                clock,
                t: s.state.source_playhead,
                dur: it.duration(),
                marks: (shown.mark_in, shown.mark_out),
                span: (shown.start, shown.end),
                media: Some((s.state.source_playhead, clock)),
            }
        }),
        _ => s.active_sequence().map(|q| {
            let t = s.playhead();
            let media = q.video_tracks.iter().rev().find_map(|tr| tr.item_at(t).filter(|c| c.enabled)).and_then(|c| {
                // a clip of a subclip plays the media its chain of subclips ends in, in that media's time
                let (_, m, _) = s.project.resolve_media(c.item)?;
                Some((c.source_time_at(t), m.clock().with_display(display)))
            });
            View {
                name: s.state.active_sequence.and_then(|i| s.project.item(i)).map(|i| i.name.clone()).unwrap_or_default(),
                clock: q.clock().with_display(display),
                t,
                dur: q.duration(),
                marks: (q.mark_in, q.mark_out),
                span: (Tick::ZERO, q.duration()),
                media,
            }
        }),
    };
    let Some(v) = view else {
        // Nothing to read: an Active row names no monitor, only what is missing.
        let shown = TimecodeShown::new("--:--:--:--").subject(if source == TcSource::Source { tl!("no clip") } else { tl!("no sequence") });
        return if row.source == TcSource::Active { shown.monitor(None) } else { shown };
    };
    let monitor = if source == TcSource::Source { TimecodeSource::Source } else { TimecodeSource::Program };
    let (a, b) = (v.marks.0.unwrap_or(v.span.0), marked_end(v.marks.1, v.clock.rate).unwrap_or(v.span.1));
    let value = match row.mode {
        TcMode::Current => v.clock.format(v.t),
        // the media's own timecode, counted as the media counts it (drop-frame when it does)
        TcMode::Media => v.media.map_or_else(|| "--:--:--:--".into(), |(t, clock)| clock.format(t)),
        TcMode::Duration => v.clock.duration(v.dur),
        TcMode::InOut => v.clock.duration((b - a).max(Tick::ZERO)),
        TcMode::Remaining => v.clock.duration((b - v.t).max(Tick::ZERO)),
    };
    TimecodeShown::new(value).subject(v.name).monitor(Some(monitor))
}

/// Shows and saves the timecode panel's settings.
pub fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: Rect) {
    let mut settings = TimecodePanelSettings::new(app.ui.panels.timecode.rows.iter().copied().map(Into::into).collect());
    settings.captions = app.ui.panels.timecode.show_name;
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    let output = TimecodePanel::new(tl!("Timecode"), Bind::bound(&mut settings), TimecodeText::new(|row| row_text(app, &(*row).into())))
        .automation_key("timecode")
        // Production's first row fills the panel's width.
        .scale(craft::timeline::ui::TimecodeScale::FillWidth)
        .show(&mut child);
    if output.settings_changed {
        app.ui.panels.timecode.rows = settings.rows.into_iter().map(Into::into).collect();
        app.ui.panels.timecode.show_name = settings.captions;
    }
}
