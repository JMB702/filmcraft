//! Fork: the keys of the user's shortcut set reach their commands, once a press, wherever the last click was. The
//! canvas framework's own key tables (a tool's opacity on the number keys, the timeline view's zoom keys) are unbound,
//! so they no longer outrank the set, and the character a taken press typed does not run its key a second time.

use crate::support::{Drive, Launch, driver};
use egui::{Event, Key, Modifiers};
use serde_json::json;

driver!(Driver);

/// A key pressed and released through the window's raw input as the OS keyboard delivers it: the press, then the
/// character it types. Then frames run only while the app asks for them, as the real event loop draws.
fn press(d: &mut Driver, key: Key) {
    for pressed in [true, false] {
        d.parts().0.event(Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers: Modifiers::NONE });
        if pressed && let Some(text) = typed(key) {
            d.parts().0.event(Event::Text(text.to_string()));
        }
        d.parts().0.step();
    }
    d.parts().0.run_ok();
}

/// The character a key types, for the keys these tests press.
fn typed(key: Key) -> Option<&'static str> {
    match key {
        Key::Backslash => Some("\\"),
        Key::Num2 => Some("2"),
        Key::Num3 => Some("3"),
        Key::Space => Some(" "),
        _ => None,
    }
}

fn click_at(d: &mut Driver, at: egui::Pos2) {
    let h = &mut d.parts().0;
    h.event(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    d.frames(5);
}

fn center(r: [f64; 4], fy: f64) -> egui::Pos2 {
    egui::pos2((r[0] + r[2] * 0.6) as f32, (r[1] + r[3] * fy) as f32)
}

/// The Timeline's zoom (points a second) and scroll, checked against the zoom and scroll it shows once its ease
/// has settled: the zoom bar follows the first, the tracks and the ruler the second.
fn view(d: &mut Driver) -> (f64, f64) {
    let v = d.app().ui.timeline.time;
    let shown = d.app().tl.axis.expect("a Timeline is shown").view;
    let (pps, start) = (v.points_per_second, v.start.seconds());
    assert!(
        (shown.points_per_second - pps).abs() <= pps * 1e-3 && (shown.start.seconds() - start).abs() < 1e-3,
        "the Timeline shows the zoom it holds: holds {pps} at {start}, shows {} at {}",
        shown.points_per_second,
        shown.start.seconds()
    );
    (pps, start)
}

// A number key runs what the set binds it to, also after a click in a monitor. With the camera keys cleared and the
// digits given to other commands, a digit used to pick camera N there.
#[test]
fn number_keys_follow_the_shortcut_set() {
    let mut d = Driver::demo();
    for n in 1..=4 {
        d.exec("shortcuts.clear", json!({"command": format!("multicam.selectCamera{n}")}));
    }
    d.exec("shortcuts.set", json!({"command": "playhead.end", "keys": "2"}));
    d.exec("shortcuts.set", json!({"command": "playhead.start", "keys": "3"}));
    d.frames(5);
    let picture = d.expect_rect("program.picture");
    for what in ["nothing", "the Program picture"] {
        if what != "nothing" {
            click_at(&mut d, center(picture, 0.5));
        }
        press(&mut d, Key::Num3);
        let start = d.app().session.playhead();
        press(&mut d, Key::Num2);
        assert!(d.app().session.playhead() > start, "2 runs the set's Go to End after a click on {what}");
        press(&mut d, Key::Num3);
        assert_eq!(d.app().session.playhead(), start, "3 runs the set's Go to Start after a click on {what}");
    }
}

// Zoom to Sequence's key (\) toggles between the whole sequence and the zoom before it, once a press, also while the
// Timeline has focus. The character the press typed used to run it again (fit, then straight back), and the timeline
// view's own \ fitted without the way back.
#[test]
fn zoom_to_sequence_key_toggles_with_or_without_the_timeline_focused() {
    let mut d = Driver::demo();
    let timeline = d.expect_rect("panel.Timeline");
    for what in ["nothing", "the Timeline's tracks"] {
        if what != "nothing" {
            click_at(&mut d, center(timeline, 0.3));
            assert!(d.parts().0.ctx.memory(|m| m.focused()).is_some(), "the click on {what} focused it");
        }
        // Option + wheel over the tracks zooms in about the pointer
        let at = center(timeline, 0.6);
        for _ in 0..4 {
            d.ok("ui.scroll", json!({"x": at.x, "y": at.y, "dx": 0.0, "dy": 120.0, "alt": true}));
        }
        d.frames(60);
        let (zoomed, scrolled) = view(&mut d);
        press(&mut d, Key::Backslash);
        let (fit, fit_scroll) = view(&mut d);
        assert!(fit < zoomed * 0.75 && fit_scroll.abs() < 1e-9, "\\ fits after a click on {what}: {zoomed} -> {fit}, scroll {fit_scroll}");
        press(&mut d, Key::Backslash);
        let (back, back_scroll) = view(&mut d);
        assert!(
            (back - zoomed).abs() <= zoomed * 1e-6 && (back_scroll - scrolled).abs() < 1e-6,
            "\\ again goes back to {zoomed} {scrolled} after a click on {what}: {back} {back_scroll}"
        );
        press(&mut d, Key::Backslash);
        assert!((view(&mut d).0 - fit).abs() <= fit * 1e-3, "and fits again after a click on {what}");
        assert!(d.app().ui.status.is_empty(), "no error after a click on {what}: {}", d.app().ui.status);
    }
}
