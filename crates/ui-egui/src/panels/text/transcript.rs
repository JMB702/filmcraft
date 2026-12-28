//! Transcript search, selection and editing.

use craft::behavior::IconId;
use craft::behavior::fit::FitKeep;
use craft::keymap::CommandRef;
use craft::menu::{Item, Node};
use craft::theme::Srgba;
use craft::theme::variant::Tone;
use craft::ui::bars::{Bar, BarItem, BarItems, BarKind};
use craft::ui::choice::Swatch;
use craft::ui::contract::Politeness;
use craft::ui::contract::{Bind, Gap, Lazy, Pad, Props as _, Scroll, Show as _, ShowContainer as _};
use craft::ui::display::Progress;
use craft::ui::display::{Shade, Text};
use craft::ui::layout_components::{Row, Stack};
use craft::ui::menu::Menu;
use craft::ui::notices::{Notice, NoticeAction, NoticeIcon, NoticeLayout};
use craft::ui::primitives::IconSpec;
use craft::ui::runtime::env::Env as UiEnv;
use craft::ui::style::{Span, SurfaceKind, TypeRole};
use craft::ui::text::{RunWord, TextField, WordRange, WordRun, WordState};
use serde_json::json;

use crate::FilmcraftApp;
use crate::dock::PanelKind;

/// Whether speech generation is available, including a held availability value.
pub(crate) fn filmcraft_speech_available(app: &FilmcraftApp) -> bool {
    app.holds.speech_available.unwrap_or_else(|| app.session.transcriber.is_some() || filmcraft_engine::transcript::speech_available())
}

/// The transcript selection (`app.ui.transcript_sel`), dropped once another sequence or document is shown: its word
/// indices are the sequence's it was made in, and would pick other words of another.
pub(crate) fn selection(app: &mut FilmcraftApp) -> Option<(usize, usize)> {
    let now = (app.session.document_epoch, app.session.state.active_sequence);
    if app.ui.transcript_sel_of.is_some_and(|of| of != now) {
        app.ui.transcript_sel = None;
    }
    app.ui.transcript_sel_of = Some(now);
    app.ui.transcript_sel
}

/// A speaker's colour: a hue from the name, so a voice keeps its colour wherever it speaks.
fn speaker_color(name: &str) -> Srgba {
    // FNV-1a: stable across runs and platforms (the std hasher is not)
    let h = name.bytes().fold(0x811c_9dc5u32, |h, b| (h ^ u32::from(b)).wrapping_mul(0x0100_0193));
    // twelve well-separated hues, then a lighter or darker variant
    let hue = (h % 12) as f32 / 12.0 + 0.02;
    let value = if (h / 12).is_multiple_of(2) { 0.92 } else { 0.78 };
    let [r, g, b] = egui::ecolor::Hsva::new(hue, 0.55, value, 1.0).to_srgb();
    Srgba::rgb(f32::from(r) / 255.0, f32::from(g) / 255.0, f32::from(b) / 255.0)
}

/// The right-click menu of a paragraph's speaker: rename it (the project remembers the voice, so later transcriptions
/// name it), merge it into another speaker, or give this paragraph (words `para`) to another speaker. Automation ids
/// `text.transcript.paragraph.<n>.rename|merge|merge.<name>|assign|assign.<name>`.
fn speaker_menu(pi: usize, speaker: Option<&str>, para: (usize, usize), speakers: &[String]) -> Vec<Node> {
    let pre = format!("text.transcript.paragraph.{pi}");
    let item = |key: String, command: &'static str, params: serde_json::Value, label: &str| {
        Node::from(Item::new(CommandRef::with_params(command, params), label.to_owned()).key(key))
    };
    let mut nodes = Vec::new();
    if let Some(name) = speaker {
        nodes.push(item(format!("{pre}.rename"), "transcript.renameSpeaker", json!({"speaker": name}), tl!("Rename Speaker…")));
    }
    let others: Vec<&String> = speakers.iter().filter(|s| Some(s.as_str()) != speaker).collect();
    if others.is_empty() {
        return nodes;
    }
    if let Some(name) = speaker {
        let into = others.iter().map(|o| item(format!("{pre}.merge.{o}"), "transcript.mergeSpeakers", json!({"from": name, "into": o}), o)).collect();
        nodes.push(Node::Separator);
        nodes.push(Node::submenu(tl!("Merge Into").to_string(), into).keyed(format!("{pre}.merge")));
    }
    let to =
        others.iter().map(|o| item(format!("{pre}.assign.{o}"), "transcript.assignSpeaker", json!({"from": para.0, "to": para.1, "speaker": o}), o)).collect();
    nodes.push(Node::submenu(tl!("Give This Paragraph To").to_string(), to).keyed(format!("{pre}.assign")));
    nodes
}

/// A transcription running in the background: what it is doing, how far it is, and Cancel. Automation ids:
/// `text.transcribing` (the notice; its label says what it is doing), `text.transcribing.progress`,
/// `text.transcribing.cancel`.
fn transcribing(app: &mut FilmcraftApp, ui: &mut egui::Ui, id: u64) {
    use std::sync::atomic::Ordering;
    let Some(job) = app.session.jobs.iter().find(|j| j.id == id) else { return };
    let (done, total) = (job.progress.done.load(Ordering::Relaxed), job.progress.total.load(Ordering::Relaxed));
    let direct = app.session.transcribe_jobs.iter().any(|pending| pending.job == id);
    let reported = job.progress.status.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
    let status = match app.session.transcribe_jobs.iter().find(|pending| pending.job == id).and_then(|pending| pending.stage()) {
        // the dialog's jobs say what they are doing in their own words
        None if !direct && !reported.is_empty() => reported,
        None => tl!("Loading the speech model").to_owned(),
        Some((name, step)) if step == "reading the audio" => tlf!("Reading the audio of {name}", name),
        Some((name, step)) => {
            let action = match step.as_str() {
                "Analysing audio" => tl!("Analysing audio"),
                "Labelling speakers" => tl!("Labelling speakers"),
                "Done" => tl!("Done"),
                "Transcribing" => tl!("Transcribing"),
                other => other,
            };
            if let Some(percent) = step.strip_prefix("Transcribing ").and_then(|s| s.strip_suffix('%')) {
                tlf!("{name}: Transcribing {percent}%", name, percent)
            } else {
                tlf!("{name}: {action}", name, action)
            }
        }
    };
    let stopping = job.progress.cancel.load(Ordering::Relaxed);
    let fraction = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
    let shown = Notice::new(Tone::Neutral, status)
        .layout(NoticeLayout::Inline)
        .title(tl!("Transcribing…"))
        // what it is doing changes away from focus: screen readers hear it
        .announce(Politeness::Polite)
        .content(Progress::new(fraction).automation_key("text.transcribing.progress"), |_| {})
        .action(NoticeAction::new(if stopping { tl!("Stopping…") } else { tl!("Cancel") }).enabled(!stopping).part("cancel"))
        .automation_key("text.transcribing")
        .show(ui);
    if shown.action == Some(0) {
        super::run(app, ui, vec![("jobs.cancel".into(), json!({"job": id}))]);
    }
    // the progress moves without input: keep drawing while it runs
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
}

/// Shows the transcript and its editing actions.
pub(super) fn show(app: &mut FilmcraftApp, ui: &mut egui::Ui, rect: egui::Rect) {
    let selected = selection(app);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect).id_salt("text-transcript"));
    if app.session.active_sequence().is_none() {
        crate::panels::empty_state(tl!("Open a sequence to see its transcript")).show(&mut child);
        return;
    }
    // A transcription running in the background, or Transcribe without the speech model asking to download it (G19):
    // the notice stands above the transcript, in place of the invitation to transcribe while there is none
    let running = filmcraft_engine::transcript::running_job(&app.session);
    if running.is_some() || app.ui.speech_download.is_some() {
        Stack::new().pad(Pad::Regular).fill_width().gap(Gap::Item).show(&mut child, |ui, _| {
            if let Some(id) = running {
                transcribing(app, ui, id);
            }
            crate::panels::speech_model::show(app, ui);
        });
        if app.transcript_cache.content(&app.session).words().is_empty() {
            return;
        }
    }
    let content = app.transcript_cache.content(&app.session);
    let words = content.words();
    if words.is_empty() {
        let note = if filmcraft_speech_available(app) {
            tl!("Speech-to-text turns the dialogue into editable text.")
        } else {
            tl!("This build has no speech-to-text; import a transcript with transcript.set.")
        };
        let notice = crate::panels::empty_state(note)
            .icon(NoticeIcon::Custom(IconSpec::svg(IconId::new("captions"))))
            .title(tl!("Transcribe sequence"))
            .action(NoticeAction::command("transcript.generate").part("generate"))
            .automation_key("text.transcript");
        crate::panels::show_feature_empty_state(notice, &mut child);
        return;
    }
    let mut range = selected.filter(|(a, b)| *a < words.len() && *b < words.len()).map(|(anchor, end)| WordRange::new(anchor, end));
    let mut actions = Vec::new();
    Stack::new().fill().show(&mut child, |ui, _| {
        Bar::new(tl!("Transcript"), BarKind::Tool).show(ui, |ui, _| {
            // Select Find Box focuses the shown tab's search field by the Text panel's find key.
            let mut search = TextField::search(tl!("Search transcript"), Bind::bound(&mut app.ui.transcript_search))
                .placeholder(tl!("Search"))
                .automation_key("text.transcript.search");
            if let Some(key) = crate::panels::keyboard::find_key(PanelKind::Text) {
                search = search.doc_key(key);
            }
            search.show(ui);
            let params = range.as_ref().map_or_else(|| json!({}), |r| json!({"from": r.first(), "to": r.last()}));
            let items = [
                ("transcribe", "transcript.generate", false),
                ("extract", "transcript.extract", true),
                ("lift", "transcript.lift", true),
                ("removeFillers", "transcript.removeFillers", false),
                ("removePauses", "transcript.removePauses", false),
                ("createCaptions", "transcript.createCaptions", false),
                ("export", "transcript.export", false),
            ]
            .into_iter()
            .map(|(part, command, needs_range)| {
                let command = CommandRef::with_params(command, if needs_range { params.clone() } else { json!({}) });
                // The selection actions stay on the strip beside the search field; the rest may move into "More".
                let keep = if needs_range { FitKeep::Pinned } else { FitKeep::Free };
                let enabled = if part == "transcribe" { filmcraft_speech_available(app) } else { !needs_range || range.is_some() };
                BarItem::new(command).keep(keep).automation_key(format!("text.transcript.{part}")).enabled(enabled)
            })
            .collect();
            BarItems::new(items).show(ui);
        });
        let highlights = app.transcript_cache.highlights(&app.ui.transcript_search);
        let current = content.word_at(app.session.playhead());
        let rate = app.session.sequence_rate();
        let clock = app.session.active_sequence().map_or_else(|| filmcraft_project::TimeClock::plain(rate, false), |seq| seq.clock());
        // The words sit in a sunken well under the toolbar, as production set them apart from the panel.
        Stack::new().fill().surface(SurfaceKind::Sunken).pad(Pad::Control).gap(Gap::Item).scroll(Scroll::vertical()).show(ui, |ui, _| {
            // A paragraph out of view does not run: it keeps the size of its last run, and a paragraph never shown takes
            // an upper estimate from its type roles' line heights and its word count.
            let (heading_line, body_line, body_size) = {
                let type_env = UiEnv::of(ui);
                let type_tokens = &type_env.tokens.typography;
                (type_tokens.get(TypeRole::Caption).line_height, type_tokens.get(TypeRole::Body).line_height, type_tokens.get(TypeRole::Body).size)
            };
            let speakers: Vec<String> = words.iter().filter_map(|w| w.speaker.clone()).collect::<std::collections::BTreeSet<_>>().into_iter().collect();
            for (pi, paragraph) in content.paragraphs.iter().enumerate() {
                let characters: usize = paragraph.clone().map(|i| words[i].text.chars().count() + 1).sum();
                let lines = (characters as f32 * body_size / ui.available_width().max(body_size)).ceil().max(1.0);
                Lazy::new(pi, heading_line + lines * body_line).show(ui, |ui| {
                    let first = &words[paragraph.start];
                    let speaker = first.speaker.as_deref();
                    let heading = format!("{}  {}", speaker.unwrap_or(tl!("Speaker")), clock.timecode(first.start));
                    // The speaker line reads muted, not bold, as production drew it, after a dot in the speaker's own
                    // colour: the same in every clip and session.
                    let line = Row::new()
                        .show(ui, |ui, _| {
                            if let Some(name) = speaker {
                                Swatch::new(name.to_owned(), speaker_color(name)).dot().show(ui);
                            }
                            Text::styled(vec![Span::new(heading.clone())])
                                .role(TypeRole::Caption)
                                .shade(Shade::Muted)
                                .automation_key(format!("text.transcript.paragraph.{pi}.heading"))
                                .show(ui);
                        })
                        .output;
                    // a run that only measures the paragraph stands elsewhere: the line takes the pointer in the real one
                    if !craft::ui::runtime::measure::active(ui.ctx()) {
                        let line = ui.interact(line.rect, egui::Id::unique(("transcript-speaker", pi)), egui::Sense::click());
                        let nodes = speaker_menu(pi, speaker, (paragraph.start, paragraph.end.saturating_sub(1)), &speakers);
                        if !nodes.is_empty() {
                            Menu::context(tl!("Speaker"), &line).show(ui, |ui, _| craft::menu::context::rows(ui, &nodes));
                        }
                    }
                    let run: Vec<_> = paragraph
                        .clone()
                        .map(|i| RunWord {
                            key: i,
                            text: words[i].text.clone(),
                            state: if highlights.get(i).copied().unwrap_or(false) { WordState::Match } else { WordState::Normal },
                        })
                        .collect();
                    let out = WordRun::new(tl!("Transcript words"), &run, Bind::bound(&mut range))
                        .current(current)
                        .automation_key(format!("text.transcript.paragraph.{pi}"))
                        // production's word keys, by the word's place in the whole transcript
                        .word_keys("text.transcript.word")
                        .show(ui);
                    match out.edit.value() {
                        Some(Some(picked)) => {
                            app.ui.transcript_sel = Some((picked.anchor, picked.end));
                            actions.push(("transcript.select".into(), json!({"from": picked.first(), "to": picked.last()})));
                        }
                        // The run cleared its range (a click off the words, or Escape): Extract and Lift go with it.
                        Some(None) => app.ui.transcript_sel = None,
                        None => {}
                    }
                });
            }
        });
    });
    super::run(app, ui, actions);
}
