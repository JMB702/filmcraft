//! Keyboard traversal reaches actual controls and preserves document/playback state.

use std::sync::Arc;

use crate::support::demo_session;
use egui::{Event, Key, Modifiers, vec2};
use egui_kittest::Harness;
use egui_kittest::kittest::{By, NodeT, Queryable};
use filmcraft_ui_egui::{FilmcraftApp, dock::PanelKind, state::Tool};

fn key(h: &mut Harness<'_, FilmcraftApp>, key: Key, modifiers: Modifiers) {
    for pressed in [true, false] {
        h.event(Event::Key { key, physical_key: None, pressed, repeat: false, modifiers });
        h.step();
    }
    h.run_steps(2);
    assert!(h.state().ui_error.is_none());
}

#[test]
fn tool_shortcuts_pick_tools_and_traversal_changes_nothing() {
    let session = demo_session();
    let project = session.project.clone();
    let playheads = session.state.playheads.clone();
    let app = FilmcraftApp::new(session, &egui::Context::default());
    let mut h = crate::support::harness().with_size(vec2(1200.0, 800.0)).build_eframe(move |cc| {
        filmcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
        app
    });
    h.run_steps(4);
    h.state_mut().ui.dock = craft::behavior::dock::Layout::new(Some(craft::behavior::dock::Node::tabs(vec![PanelKind::Tools], 0)), Vec::new());
    h.run_steps(3);
    // The tool shortcuts choose a tool from the keyboard.
    key(&mut h, Key::B, Modifiers::NONE);
    assert_eq!(h.state().ui.tool, Tool::Ripple, "B chooses the Ripple Edit tool");
    key(&mut h, Key::V, Modifiers::NONE);
    assert_eq!(h.state().ui.tool, Tool::Selection, "V chooses the Selection tool");
    // Tab moves focus between the framework's stops; neither it nor Space on what it reached changes
    // the tool, starts playback or edits the project.
    for _ in 0..6 {
        key(&mut h, Key::Tab, Modifiers::NONE);
    }
    let reached = h.ctx.memory(|m| m.focused());
    assert!(reached.is_some(), "Tab gives some control the keyboard focus");
    key(&mut h, Key::Space, Modifiers::NONE);
    assert_eq!(h.state().ui.tool, Tool::Selection, "traversal does not activate a tool");
    assert!(!h.state().playback.playing, "Space belongs to the focused control");
    assert_eq!(h.state().session.state.playheads, playheads);
    assert!(Arc::ptr_eq(&h.state().session.project, &project));
}

/// The shortcuts come first, as in Premiere: after a click on a workspace tab, a bin in the Project panel or a track
/// header or a clip (each takes the keyboard focus), and with nothing focused over the monitors (whose canvases read the arrows
/// as nudges), Space plays and stops, the arrows step the playhead and End goes to the end. A control the keyboard
/// reached keeps its keys (the test above).
#[test]
fn shortcuts_run_after_a_click_on_a_control() {
    let app = FilmcraftApp::new(demo_session(), &egui::Context::default());
    let mut h = crate::support::harness().with_size(vec2(1600.0, 1000.0)).build_eframe(move |cc| {
        filmcraft_ui_egui::framework::install_headless(&cc.egui_ctx);
        app
    });
    h.run_steps(6);
    shortcuts_act(&mut h, "nothing");
    for what in ["a bin", "a track header", "a clip", "a workspace tab"] {
        let rect = match what {
            "a workspace tab" => rect_of(h.get_by_role_and_label(egui::accesskit::Role::Tab, "Edit")),
            // a clip on V1: its key is `timeline.clip.<id>`, with no part after the id
            "a clip" => {
                let v1 = &h.state().session.active_sequence().expect("the demo sequence is open").video_tracks[0];
                let id = format!("timeline.clip.{}", v1.items[0].id.0);
                rect_of(h.get(By::new().predicate(move |n| n.author_id() == Some(id.as_str()))))
            }
            "a bin" => rect_of(h.get_by_label("Footage, 6 items")),
            _ => rect_of(h.get_by_role_and_label(egui::accesskit::Role::Row, "V1")),
        };
        click(&mut h, rect.center());
        assert!(h.ctx.memory(|m| m.focused()).is_some(), "the click on {what} focused it");
        shortcuts_act(&mut h, what);
        if matches!(what, "a track header" | "a clip") {
            key(&mut h, Key::Home, Modifiers::NONE);
            let start = h.state().session.playhead();
            key(&mut h, Key::ArrowDown, Modifiers::NONE);
            assert!(h.state().session.playhead() > start, "Down goes to the next edit point after a click on {what}");
        }
    }
}

fn rect_of(node: egui_kittest::Node<'_>) -> egui::Rect {
    let b = node.accesskit_node().bounding_box().expect("the node is laid out");
    egui::Rect::from_min_max(egui::pos2(b.x0 as f32, b.y0 as f32), egui::pos2(b.x1 as f32, b.y1 as f32))
}

fn click(h: &mut Harness<'_, FilmcraftApp>, at: egui::Pos2) {
    h.event(Event::PointerMoved(at));
    for pressed in [true, false] {
        h.event(Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed, modifiers: Modifiers::NONE });
        h.step();
    }
    h.run_steps(3);
}

/// Space plays and stops, Right and Left step the playhead a frame, End goes to the end of the sequence, with what
/// `after` names last clicked.
fn shortcuts_act(h: &mut Harness<'_, FilmcraftApp>, after: &str) {
    key(h, Key::Space, Modifiers::NONE);
    assert!(h.state().playback.playing, "Space plays after a click on {after}");
    key(h, Key::Space, Modifiers::NONE);
    assert!(!h.state().playback.playing, "Space stops after a click on {after}");
    key(h, Key::Home, Modifiers::NONE);
    let start = h.state().session.playhead();
    key(h, Key::ArrowRight, Modifiers::NONE);
    let stepped = h.state().session.playhead();
    assert!(stepped > start, "Right steps forward after a click on {after}");
    key(h, Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(h.state().session.playhead(), start, "Left steps back after a click on {after}");
    key(h, Key::End, Modifiers::NONE);
    assert!(h.state().session.playhead() > stepped, "End goes to the end after a click on {after}");
}
