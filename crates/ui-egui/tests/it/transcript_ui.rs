//! Headless UI test of the Text panel's Transcript tab: the Transcribe button, the word view,
//! clicking words (In/Out from the selection) and extracting the selected text.
//!
//! Set `FILMCRAFT_UI_SNAPSHOT_DIR=<dir>` to also render the window offscreen with wgpu and write
//! `transcript-*.png` there; without it no GPU is needed.

use crate::support::{Drive, Launch, builder, demo_session, driver, save_snapshot, with_snapshots};
use egui_kittest::kittest::Queryable as _;
use serde_json::{Value, json};

driver!(Driver);

impl Driver {
    fn demo() -> Self {
        Self::open(demo_session(), with_snapshots(builder()))
    }
    fn snapshot(&mut self, name: &str) {
        save_snapshot(self, 2, &format!("transcript-{name}.png"));
    }
}

fn show_transcript_with_words(d: &mut Driver) {
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    let probe = demo_session();
    let a = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let words = ["Hello", "world."]
        .iter()
        .enumerate()
        .map(|(i, w)| json!({"text": w, "start": a.source_in.0 + (i as i64 * filmcraft_time::TICKS_PER_SECOND / 2), "end": a.source_in.0 + (i as i64 * filmcraft_time::TICKS_PER_SECOND / 2) + 1000, "speaker": 0}))
        .collect::<Vec<_>>();
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": a.item.0, "transcript": {"language": "en", "words": words}}}));
    d.frames(3);
}

#[test]
fn transcript_tab_selects_and_extracts_words() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    assert_eq!(d.ids("text.transcript.generate"), vec!["text.transcript.generate".to_string()], "empty state offers Transcribe");

    // bring a transcript for the first A1 clip's media (as an agent without a speech model would)
    let probe = demo_session();
    let a = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| a.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let words: Vec<Value> = ["Hello", "um", "there", "friend."]
        .iter()
        .enumerate()
        .map(|(i, w)| json!({"text": w, "start": tk(0.5 + i as f64 * 0.5), "end": tk(0.9 + i as f64 * 0.5), "speaker": 0}))
        .collect();
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": a.item.0, "transcript": {"language": "en", "words": words}}}));
    d.frames(3);
    let export = d
        .ok("ui.elements", json!({"prefix": "text.transcript.export"}))
        .as_array()
        .and_then(|items| items.iter().find(|item| item["id"] == "text.transcript.export"))
        .cloned()
        .expect("Export Transcript toolbar button");
    assert_ne!(export["label"], "transcript.export", "the toolbar uses the command title");
    assert!(export["rect"][2].as_f64().is_some_and(|width| width < 60.0), "the command renders as an icon-sized button: {export}");
    let ids = d.ids("text.transcript.word.");
    assert_eq!(ids.len(), 4, "{ids:?}");
    d.snapshot("words");

    d.ok("ui.click", json!({"id": "text.transcript.word.1"}));
    d.frames(3);
    d.ok("ui.click", json!({"id": "text.transcript.extract"}));
    d.frames(3);
    let r = d.ok("engine.execute", json!({"command": "transcript.inspect", "params": {}}));
    let left: Vec<&str> = r["words"].as_array().unwrap().iter().filter_map(|w| w["text"].as_str()).collect();
    assert_eq!(left, ["Hello", "there", "friend."]);
    assert_eq!(d.ids("text.transcript.word.").len(), 3);
}

/// The Transcript toolbar's Remove Pauses action applies the same edit as the engine command.
#[test]
fn transcript_toolbar_removes_pauses() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    let probe = demo_session();
    let item = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| item.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let words = json!([
        {"text": "Hello", "start": tk(0.5), "end": tk(0.9)},
        {"text": "there.", "start": tk(3.0), "end": tk(3.4)}
    ]);
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": item.item.0, "transcript": {"language": "en", "words": words}}}));
    d.frames(3);
    let gap = |d: &mut Driver| {
        let r = d.ok("engine.execute", json!({"command": "transcript.inspect", "params": {}}));
        let words = r["words"].as_array().unwrap();
        words[1]["start"].as_f64().unwrap() - words[0]["end"].as_f64().unwrap()
    };
    let before = gap(&mut d);
    assert!(before > 2.0, "the fixture starts with a long gap: {before}");
    assert!(d.ids("text.transcript.removePauses").iter().any(|id| id == "text.transcript.removePauses"), "the toolbar offers Remove Pauses");
    let _ = d.harness.get_by_role_and_label(egui::accesskit::Role::Button, "Remove Pauses");
    d.ok("ui.click", json!({"id": "text.transcript.removePauses"}));
    d.frames(3);
    let after = gap(&mut d);
    assert!(after < before / 2.0, "the pause was removed: {before} -> {after}");
}

/// #5614: Remove Pauses and Create captions both remain available in a narrow Text panel.
#[test]
fn transcript_toolbar_keeps_captions_and_remove_pauses_in_a_narrow_panel() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    let probe = demo_session();
    let item = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| item.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let words = json!([
        {"text": "Hello", "start": tk(0.5), "end": tk(0.9)},
        {"text": "there.", "start": tk(3.0), "end": tk(3.4)}
    ]);
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": item.item.0, "transcript": {"language": "en", "words": words}}}));
    d.frames(3);
    d.harness.set_size(egui::vec2(737.0, 980.0));
    d.frames(3);
    let panel = d.expect_rect("panel.Text");
    assert!((panel[2] - 230.0).abs() < 1.0, "the test uses a 230 pt Text panel: {panel:?}");
    let ids = d.ids("text.transcript.");
    assert!(ids.iter().any(|id| id == "text.transcript.removePauses"), "Remove Pauses must remain reachable at 230 pt: {ids:?}");
    assert!(ids.iter().any(|id| id == "text.transcript.createCaptions"), "Create captions must remain reachable at 230 pt: {ids:?}");
}

/// A transcript selection belongs to its sequence: showing another sequence drops it, so Extract and Lift never take
/// the other sequence's words at the same indices.
#[test]
fn another_sequence_drops_the_transcript_selection() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    let probe = demo_session();
    let a = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| a.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let words: Vec<Value> = ["One", "two", "three", "four", "five", "six", "seven"]
        .iter()
        .enumerate()
        .map(|(i, w)| json!({"text": w, "start": tk(0.5 + i as f64 * 0.5), "end": tk(0.9 + i as f64 * 0.5), "speaker": 0}))
        .collect();
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": a.item.0, "transcript": {"language": "en", "words": words}}}));
    d.frames(3);
    d.ok("ui.click", json!({"id": "text.transcript.word.1"}));
    d.frames(3);
    assert!(d.app().ui.transcript_sel.is_some(), "a word is selected");
    // a second sequence of the same clip: its transcript has as many words
    d.ok("engine.execute", json!({"command": "file.newSequenceFromClip", "params": {"items": [a.item.0]}}));
    d.frames(3);
    assert!(d.app().ui.transcript_sel.is_none(), "the other sequence starts with no selection");
}

/// #2402: when speech-to-text is unavailable, Transcribe is disabled.
#[test]
fn transcribe_is_disabled_without_speech_to_text() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics", "speechAvailable": false}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    let els = d.ok("ui.elements", json!({"prefix": "text.transcript.generate"}));
    let button = els.as_array().unwrap().iter().find(|e| e["id"] == "text.transcript.generate").expect("the Transcribe button").clone();
    assert_eq!(button["enabled"], json!(false), "{button}");
}

/// A long transcript runs only the paragraphs in view: out-of-view paragraphs keep their size and add no nodes, and
/// scrolling to the end brings the last paragraph in.
#[test]
fn long_transcript_runs_only_the_paragraphs_in_view() {
    let mut d = Driver::demo();
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);
    let probe = demo_session();
    let a = probe.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| a.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let paragraphs = 60usize;
    let words: Vec<Value> = (0..paragraphs * 3)
        .map(|i| json!({"text": format!("w{i}"), "start": tk(0.5 + i as f64 * 0.02), "end": tk(0.51 + i as f64 * 0.02), "speaker": (i / 3) % 2}))
        .collect();
    d.ok("engine.execute", json!({"command": "transcript.set", "params": {"item": a.item.0, "transcript": {"language": "en", "words": words}}}));
    d.frames(4);
    let headings = |d: &mut Driver| d.ids("text.transcript.paragraph.").into_iter().filter(|id| id.ends_with(".heading")).collect::<Vec<_>>();
    let shown = headings(&mut d);
    assert!(!shown.is_empty(), "the first paragraphs are in view");
    assert!(shown.len() < paragraphs / 2, "a long transcript runs far fewer paragraphs than it has: {} of {paragraphs}", shown.len());
    let last = format!("text.transcript.paragraph.{}.heading", paragraphs - 1);
    assert!(!shown.contains(&last), "the last paragraph is out of view");

    let first = d.ok("ui.elements", json!({"prefix": "text.transcript.paragraph.0.heading"}));
    let rect = first[0]["rect"].as_array().expect("the first heading has a rect").iter().filter_map(Value::as_f64).collect::<Vec<_>>();
    for _ in 0..40 {
        d.ok("ui.scroll", json!({"x": rect[0] + rect[2] / 2.0, "y": rect[1] + rect[3] / 2.0, "dy": -2000.0}));
        d.frames(3);
        if headings(&mut d).contains(&last) {
            break;
        }
    }
    assert!(headings(&mut d).contains(&last), "scrolling to the end brings the last paragraph in");
}

/// The Transcribe dialog opens from the Text panel, the timeline's clip and track menus and the
/// Project panel (each preset to its scope), runs the job in the background, and the Transcript
/// tab then shows each speaker in its colour with a menu to rename, merge and reassign.
/// `engine.execute transcript.generate` (automation) never opens the dialog.
#[test]
fn transcribe_dialog_runs_a_background_job_and_speakers_can_be_renamed() {
    use filmcraft_project::{Transcript, Word};
    use filmcraft_time::Tick;
    let mut d = Driver::demo();
    let mut t = Transcript { language: "en".into(), ..Default::default() };
    t.words.push(Word::new("Hello", Tick::from_seconds_f64(0.1), Tick::from_seconds_f64(0.4)));
    d.harness.state_mut().session.transcriber = Some(std::sync::Arc::new(filmcraft_speech::FixedTranscriber { transcript: t, id: "fixed".into() }));
    d.ok("ui.set", json!({"workspace": "Captions and Graphics"}));
    d.frames(2);
    d.ok("ui.click", json!({"id": "text.tab.Transcript"}));
    d.frames(3);

    // the empty state's button opens the dialog (the whole sequence: nothing is selected)
    d.ok("ui.click", json!({"id": "text.transcript.generate"}));
    d.frames(3);
    // the fields of the open dialog `key`
    let dialog = |d: &mut Driver, key: &str| {
        let open = d.ok("ui.inspect", json!({}))["dialogs"].clone();
        open.as_array().unwrap().iter().find(|dialog| dialog["key"] == key).map(|dialog| dialog["fields"].clone())
    };
    let open = dialog(&mut d, "transcribe").expect("the Transcribe dialog");
    assert_eq!(open["scope"], "sequence", "{open}");
    assert_eq!(open["diarize"], json!(true), "speaker detection is on by default");
    assert_eq!(open["replace"], json!(true));
    for id in ["transcribe.ok", "transcribe.cancel", "transcribe.scope.sequence", "transcribe.scope.track", "transcribe.diarize", "transcribe.replace"] {
        assert_eq!(d.ids(id), vec![id.to_string()], "{id}");
    }
    d.ok("ui.click", json!({"id": "transcribe.cancel"}));
    d.frames(2);
    assert!(dialog(&mut d, "transcribe").is_none());

    // a track header's menu presets one track; the Project panel's item menu, the items
    d.ok("ui.menu.invoke", json!({"id": "transcript.generate", "params": {"dialog": {"scope": "track", "track": "A1"}}}));
    d.frames(2);
    let open = dialog(&mut d, "transcribe").unwrap();
    assert_eq!((open["scope"].as_str(), open["track"].as_str()), (Some("track"), Some("A1")));
    d.ok("ui.click", json!({"id": "transcribe.cancel"}));
    d.frames(2);

    // automation runs the job directly; the dialog stays closed
    let undo = d.harness.state().session.history.undo.len();
    let r = d.ok("engine.execute", json!({"command": "transcript.generate", "params": {"track": "A1", "diarize": false}}));
    assert!(r["job"].is_u64(), "{r}");
    assert!(dialog(&mut d, "transcribe").is_none());
    for _ in 0..600 {
        if d.harness.state().session.history.undo.len() > undo {
            break;
        }
        d.frames(1);
    }
    assert_eq!(d.harness.state().session.history.undo.len(), undo + 1, "one undo step");
    let words = d.ok("engine.execute", json!({"command": "transcript.inspect", "params": {}}));
    // every media item of A1 has a transcript by the fake recogniser
    assert!(!words["items"].as_array().unwrap().is_empty() && words["items"].as_array().unwrap().iter().all(|i| i["source"] == "fixed"), "{words}");

    // the dialog's own OK runs the job too (sequence scope, replacing what is there)
    d.ok("ui.menu.invoke", json!({"id": "sequence.transcribe", "params": {}}));
    d.frames(2);
    assert_eq!(dialog(&mut d, "transcribe").unwrap()["scope"], "sequence");
    d.ok("ui.click", json!({"id": "transcribe.ok"}));
    d.frames(2);
    let left = dialog(&mut d, "transcribe");
    assert!(left.is_none(), "OK closes the dialog: {left:?}");
    for _ in 0..600 {
        if d.harness.state().session.history.undo.len() > undo + 1 {
            break;
        }
        d.frames(1);
    }
    assert_eq!(d.harness.state().session.history.undo.len(), undo + 2);

    // two named speakers: their paragraphs have a menu that renames one (remembering the voice)
    let a = d.harness.state().session.active_sequence().unwrap().audio_tracks[0].items[0].clone();
    let tk = |s: f64| a.source_in.0 + (s * filmcraft_time::TICKS_PER_SECOND as f64) as i64;
    let words: Vec<Value> = ["One", "two", "three", "four"]
        .iter()
        .enumerate()
        .map(|(i, w)| json!({"text": w, "start": tk(0.5 + i as f64 * 0.5), "end": tk(0.9 + i as f64 * 0.5), "speaker": i / 2}))
        .collect();
    d.ok(
        "engine.execute",
        json!({"command": "transcript.set", "params": {"item": a.item.0, "transcript": {"language": "en", "speakers": [{"name": "Speaker 1"}, {"name": "Speaker 2"}], "words": words}}}),
    );
    d.frames(3);
    let els = d.ok("ui.elements", json!({"prefix": "text.transcript.paragraph.0.heading"}));
    let head = els.as_array().unwrap().iter().find(|e| e["id"] == "text.transcript.paragraph.0.heading").expect("paragraph header").clone();
    assert!(head["label"].as_str().is_some_and(|l| l.starts_with("Speaker 1")), "{head}");
    let rect = head["rect"].as_array().unwrap().iter().map(|v| v.as_f64().unwrap()).collect::<Vec<_>>();
    d.ok("ui.click", json!({"x": rect[0] + 10.0, "y": rect[1] + rect[3] / 2.0, "button": "right"}));
    d.frames(3);
    for id in ["text.transcript.paragraph.0.rename", "text.transcript.paragraph.0.merge", "text.transcript.paragraph.0.assign"] {
        assert_eq!(d.ids(id).first().map(String::as_str), Some(id), "the speaker menu offers {id}");
    }
    d.ok("ui.click", json!({"id": "text.transcript.paragraph.0.rename"}));
    d.frames(3);
    // the dialog starts with the current name
    assert_eq!(dialog(&mut d, "renameSpeaker").expect("Rename Speaker")["name"], "Speaker 1");
    d.ok("ui.dialog.set", json!({"dialog": "top", "field": "name", "value": "Ada"}));
    d.ok("ui.dialog.confirm", json!({"dialog": "top"}));
    d.frames(3);
    assert!(dialog(&mut d, "renameSpeaker").is_none());
    let sp = d.ok("engine.execute", json!({"command": "transcript.speakers", "params": {}}));
    assert!(sp.to_string().contains("Ada"), "{sp}");
}

/// An agent's `engine.execute` without a `path` gets the engine's error; the menu opens the dialog.
#[test]
fn transcript_export_without_a_path_errors_for_agents_and_opens_the_dialog_from_the_menu() {
    let mut d = Driver::demo();
    show_transcript_with_words(&mut d);
    let v = d.call("engine.execute", json!({"command": "transcript.export", "params": {}}));
    assert_eq!(v["ok"], json!(false), "{v}");
    assert!(d.ids("transcriptExport.ok").is_empty(), "no dialog for an agent call");
    let opened = d.ok("ui.menu.invoke", json!({"id": "transcript.export", "params": {}}));
    assert_eq!(opened["dialog"], "transcriptExport", "the menu command opens the export dialog: {opened}");
}
