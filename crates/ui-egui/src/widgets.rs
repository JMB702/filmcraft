//! UI widget modules.

pub mod color_picker;

/// How the shared components show the times `clock` counts: its rate, drop-frame, display and Start Time.
pub fn time_format(clock: &filmcraft_project::TimeClock) -> craft::timeline::TimeFormat {
    let mut format = craft::timeline::TimeFormat::timecode(clock.rate.sane()).drop_frame(clock.drop_frame).display(clock.display).start(clock.start);
    format.sample_rate = craft::timeline::SampleRate::new(u32::try_from(clock.sample_rate).unwrap_or(48_000));
    format
}
