//! The Transcribe dialog (Text panel, timeline and Project context menus, Sequence ▸ Transcribe Sequence…) and
//! Rename Speaker.
//!
//! Automation: `engine.execute transcript.generate` runs the job directly; these dialogs are for people.

use std::sync::{Arc, Mutex, PoisonError, atomic::Ordering};

use craft::ui::contract::Bind;
use craft::ui::patterns::form_dialogs::{DialogFields, FieldValue, HostedParamDialog, Param, ParamDialog, ParamKind, ParamResult};
use serde_json::{Value, json};

use super::command_forms::{self, Accepted, ActionDone, FormOwner};
use crate::FilmcraftApp;

/// Open the Transcribe dialog. `preset` may name `scope` (`clips` | `items` | `track` | `sequence`) and `track` (`"A2"`).
pub fn open(app: &mut FilmcraftApp, ctx: &egui::Context, preset: &Value) -> Result<Value, String> {
    if let Err(e) = super::menu_commands::enabled(app, "transcript.generate") {
        app.ui.status = e.clone();
        return Err(e);
    }
    let (params, info) = defaults(&mut app.session, preset)?;
    let mut fields = DialogFields::new();
    for (k, v) in params.as_object().into_iter().flatten() {
        if let Ok(value) = serde_json::from_value::<FieldValue>(v.clone()) {
            fields.set(k, value);
        }
    }
    let info = Arc::new(Mutex::new(info));
    let shown = Arc::clone(&info);
    let form = HostedParamDialog::command(ctx, "transcribe", fields, move |fields| {
        let info = shown.lock().unwrap_or_else(PoisonError::into_inner);
        let needed: u64 = needs(&values(fields), &info).iter().map(|(_, b)| b).sum();
        let ok = if needed > 0 { tlf!("Download {size} and Transcribe", size = size_text(needed)) } else { tl!("Transcribe").to_owned() };
        let rows = rows(fields, &info);
        ParamDialog::command("transcribe", tl!("Transcribe"), rows)
            .ok_label(ok.into())
            .values(Bind::bound(fields))
            .shaped(command_forms::width(command_forms::MENU_DIALOG))
    });
    command_forms::open(app, ctx, form, Box::new(TranscribeForm { info, download: None, error: String::new() }))
}

/// The dialog's values as JSON.
fn values(fields: &DialogFields) -> Value {
    serde_json::to_value(fields).unwrap_or_else(|_| json!({}))
}

/// The dialog's parameters (from Settings ▸ Media Analysis & Transcription) and what it shows: the models
/// (`transcript.models`), the audio tracks, the selection counts and whether the sequence has an Out point.
fn defaults(s: &mut filmcraft_engine::Session, preset: &Value) -> Result<(Value, Value), String> {
    let mut info = s.execute("transcript.models", json!({})).map_err(|e| e.to_string())?;
    let q = s.active_sequence();
    let tracks: Vec<String> = q.map(|q| (1..=q.audio_tracks.len()).map(|i| format!("A{i}")).collect()).unwrap_or_default();
    let in_out = q.is_some_and(|q| q.mark_out.is_some());
    let has_seq = q.is_some();
    let clips = if has_seq { s.state.selection.len() } else { 0 };
    let items = s.state.project_selection.len();
    let scope = match preset.get("scope").and_then(Value::as_str) {
        Some(x @ ("clips" | "items" | "track" | "sequence")) => x,
        _ if clips > 0 => "clips",
        _ if items > 0 => "items",
        _ => "sequence",
    };
    let track = preset.get("track").and_then(Value::as_str).map(str::to_string).or_else(|| tracks.first().cloned()).unwrap_or_default();
    let ma = &s.prefs.media_analysis;
    let model = if ma.speech_engine == "whisper" { &ma.whisper_model } else { &ma.parakeet_model };
    let language = if ma.language_auto_detect || ma.default_language.is_empty() { "auto" } else { ma.default_language.as_str() };
    let params = json!({
        "scope": scope, "track": track, "range": "all", "engine": ma.speech_engine, "model": model, "language": language,
        "diarize": ma.speaker_labeling != "off", "speakers": "auto", "replace": true,
    });
    info["tracks"] = json!(tracks);
    info["inOut"] = json!(in_out);
    info["clips"] = json!(clips);
    info["items"] = json!(items);
    info["sequence"] = json!(has_seq);
    // a host's own recogniser (tests, embedders) needs no downloads
    info["host"] = json!(s.transcriber.is_some());
    Ok((params, info))
}

const LANGUAGES: [&str; 25] =
    ["en", "es", "fr", "de", "it", "pt", "nl", "pl", "ru", "uk", "cs", "sv", "da", "fi", "el", "hu", "ro", "bg", "tr", "ja", "ko", "zh", "ar", "hi", "id"];

fn options(list: Vec<(String, String)>) -> Vec<(String, craft::ui::runtime::env::Label)> {
    list.into_iter().map(|(k, v)| (k, v.into())).collect()
}

fn radio(key: &str, label: &str, list: Vec<(String, String)>) -> Param {
    Param::new(key, label.to_owned(), ParamKind::radio(options(list), None)).stacked_options()
}

fn choice(key: &str, label: &str, list: Vec<(String, String)>) -> Param {
    Param::new(key, label.to_owned(), ParamKind::choice(options(list), None))
}

/// The speech models of `engine`.
fn models_of<'a>(info: &'a Value, engine: &str) -> Vec<&'a Value> {
    info["models"].as_array().map(|a| a.iter().filter(|m| m["engine"] == engine && m["kind"] != "speakers").collect()).unwrap_or_default()
}

/// The languages the chosen model knows; empty: all of them, or not said.
fn known_languages<'a>(info: &'a Value, engine: &str, model: &str) -> Vec<&'a str> {
    models_of(info, engine)
        .iter()
        .find(|m| m["id"] == model)
        .and_then(|m| m["languages"].as_array())
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

fn rows(fields: &DialogFields, info: &Value) -> Vec<Param> {
    let count = |k: &str| info[k].as_u64().unwrap_or(0);
    let pair = |k: &str, v: &str| (k.to_owned(), v.to_owned());
    let tracks: Vec<&str> = info["tracks"].as_array().map(|a| a.iter().filter_map(Value::as_str).collect()).unwrap_or_default();
    let mut scopes = Vec::new();
    if count("clips") > 0 {
        scopes.push(("clips".to_owned(), tlf!("Selected clips ({n})", n = count("clips"))));
    }
    if count("items") > 0 {
        scopes.push(("items".to_owned(), tlf!("Selected Project items ({n})", n = count("items"))));
    }
    if !tracks.is_empty() {
        scopes.push(pair("track", tl!("One audio track")));
    }
    if info["sequence"] == json!(true) {
        scopes.push(pair("sequence", tl!("The whole sequence")));
    }
    let engine = fields.text("engine").unwrap_or("parakeet").to_owned();
    let model = fields.text("model").unwrap_or_default().to_owned();
    let engines = [("parakeet", tl!("Parakeet (English, fastest)")), ("whisper", tl!("Whisper (many languages)"))]
        .into_iter()
        .filter(|(k, _)| info["engines"][*k] != json!(false))
        .map(|(k, v)| pair(k, v))
        .collect();
    let models = models_of(info, &engine)
        .iter()
        .map(|m| {
            let id = m["id"].as_str().unwrap_or_default().to_string();
            let missing = m["missingBytes"].as_u64().unwrap_or(0);
            let name = m["name"].as_str().unwrap_or(&id).to_string();
            (id, if missing > 0 { tlf!("{name} (download {size})", name, size = size_text(missing)) } else { name })
        })
        .collect();
    let known = known_languages(info, &engine, &model);
    let mut languages = vec![pair("auto", tl!("Detect automatically"))];
    languages.extend(LANGUAGES.iter().filter(|l| known.is_empty() || known.contains(l) || engine == "parakeet").map(|l| pair(l, l)));
    // a language Settings names that the list lacks stays choosable
    if let Some(l) = fields.text("language").filter(|l| !languages.iter().any(|(k, _)| k == l)) {
        languages.push(pair(l, l));
    }
    let mut speakers = vec![pair("auto", tl!("Auto"))];
    speakers.extend((1..=10).map(|i| (i.to_string(), i.to_string())));
    vec![
        radio("scope", tl!("Transcribe"), scopes),
        choice("track", tl!("Track"), tracks.iter().map(|t| pair(t, t)).collect()).visible_when("scope", "track"),
        radio("range", tl!("Range"), vec![pair("all", tl!("All of it")), pair("inOut", tl!("Inside In/Out"))])
            .visible_when_in("scope", ["track", "sequence"])
            .shown(info["inOut"] == json!(true)),
        radio("engine", tl!("Engine"), engines),
        choice("model", tl!("Model"), models),
        choice("language", tl!("Language"), languages),
        Param::new("diarize", tl!("Detect speakers"), ParamKind::bool(true)),
        choice("speakers", tl!("Number of speakers"), speakers).visible_when("diarize", true),
        Param::new("replace", tl!("Replace existing transcripts (off: skip media that has one)"), ParamKind::bool(true)),
    ]
}

pub(super) fn size_text(bytes: u64) -> String {
    if bytes >= 1_000_000_000 { format!("{:.1} GB", bytes as f64 / 1e9) } else { format!("{:.0} MB", (bytes as f64 / 1e6).max(1.0)) }
}

/// The models the dialog's choices still need: `(id, bytes)`.
pub(super) fn needs(p: &Value, info: &Value) -> Vec<(String, u64)> {
    if info["host"] == json!(true) {
        return Vec::new();
    }
    let mut ids = vec![p["model"].as_str().unwrap_or_default()];
    if p["diarize"] == json!(true) {
        ids.push(info["speakerModel"].as_str().unwrap_or_default());
    }
    info["models"]
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter(|m| m["available"] == json!(true) && m["id"].as_str().is_some_and(|id| ids.contains(&id)))
        .filter_map(|m| {
            let bytes = m["missingBytes"].as_u64().unwrap_or(0);
            (bytes > 0).then(|| (m["id"].as_str().unwrap_or_default().to_string(), bytes))
        })
        .collect()
}

struct TranscribeForm {
    /// What the rows show (`defaults`); read again after a download.
    info: Arc<Mutex<Value>>,
    /// The running model download; transcription starts when it is in.
    download: Option<u64>,
    error: String,
}

impl TranscribeForm {
    fn info(&self) -> Value {
        self.info.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Whether the download finished and transcription should start now.
    fn downloaded(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, p: &Value) -> bool {
        let Some(id) = self.download else { return false };
        let state = app
            .session
            .jobs
            .iter()
            .find(|j| j.id == id)
            .map(|j| (j.progress.finished.load(Ordering::Acquire), j.result.lock().unwrap_or_else(PoisonError::into_inner).clone()));
        if let Some((false, _)) = state {
            ctx.request_repaint_after(std::time::Duration::from_millis(250));
            return false;
        }
        self.download = None;
        match state {
            Some((_, Some(Ok(_)))) => match app.session.execute("transcript.models", json!({})) {
                Ok(v) => {
                    self.info.lock().unwrap_or_else(PoisonError::into_inner)["models"] = v["models"].clone();
                    return needs(p, &self.info()).is_empty();
                }
                Err(e) => self.error = e.to_string(),
            },
            Some((_, Some(Err(e)))) => self.error = e,
            _ => self.error = tl!("The download stopped.").into(),
        }
        false
    }

    fn notes(&self, p: &Value) -> Vec<craft::ui::runtime::env::Label> {
        let info = self.info();
        let mut notes = Vec::new();
        let engine = p["engine"].as_str().unwrap_or_default();
        let known = known_languages(&info, engine, p["model"].as_str().unwrap_or_default());
        if engine == "parakeet" && !known.is_empty() && p["language"].as_str().is_some_and(|l| l != "auto" && !known.contains(&l)) {
            notes.push(tl!("This model does not know that language: Whisper transcribes it instead.").into());
        }
        let needed = needs(p, &info);
        if self.download.is_some() {
            notes.push(tl!("Downloading the models (see Progress); transcription starts when they are in.").into());
        } else if !needed.is_empty() {
            let names: Vec<&str> = needed.iter().map(|(id, _)| id.as_str()).collect();
            let total: u64 = needed.iter().map(|(_, b)| b).sum();
            notes.push(tlf!("First use downloads {size} once ({names}) into the models folder.", size = size_text(total), names = names.join(", ")).into());
        }
        if !self.error.is_empty() {
            notes.push(self.error.clone().into());
        }
        notes
    }
}

impl FormOwner for TranscribeForm {
    fn edited(&mut self, app: &mut FilmcraftApp, form: &mut HostedParamDialog, keys: &[String]) {
        let _ = app;
        self.error.clear();
        // another engine's model was chosen: that engine's default
        if keys.iter().any(|k| k == "engine") {
            let info = self.info();
            let engine = form.fields().text("engine").unwrap_or("parakeet").to_owned();
            let model = form.fields().text("model").unwrap_or_default().to_owned();
            if !models_of(&info, &engine).iter().any(|m| m["id"] == model.as_str())
                && let Some(id) = info[if engine == "whisper" { "whisperModel" } else { "parakeetModel" }].as_str()
            {
                form.set_field("model", FieldValue::Text(id.to_owned()));
            }
        }
    }

    fn each_pass(&mut self, app: &mut FilmcraftApp, ctx: &egui::Context, form: &mut HostedParamDialog) -> ActionDone {
        let p = values(form.fields());
        if self.downloaded(app, ctx, &p) {
            match generate(app, &p) {
                Ok(()) => return ActionDone::Close,
                Err(e) => self.error = e,
            }
        }
        form.set_notes(self.notes(&p));
        ActionDone::Stay
    }

    /// Download what is missing first, then start the job.
    fn accept(&mut self, app: &mut FilmcraftApp, _ctx: &egui::Context, result: &ParamResult) -> Accepted {
        let p = values(&result.fields);
        if self.download.is_some() {
            return Accepted::KeepOpen(tl!("Downloading speech models (see Progress)").into());
        }
        self.error.clear();
        let needed = needs(&p, &self.info());
        if needed.is_empty() {
            return match generate(app, &p) {
                Ok(()) => Accepted::Close,
                Err(e) => Accepted::Refused(e),
            };
        }
        let ids: Vec<&str> = needed.iter().map(|(id, _)| id.as_str()).collect();
        match app.session.execute("transcript.downloadModel", json!({"models": ids})) {
            Ok(r) => {
                self.download = r["job"].as_u64();
                let status = tl!("Downloading speech models (see Progress)");
                app.ui.status = status.into();
                Accepted::KeepOpen(status.into())
            }
            Err(e) => Accepted::Refused(e.to_string()),
        }
    }
}

/// Start the job of the dialog's choices.
fn generate(app: &mut FilmcraftApp, p: &Value) -> Result<(), String> {
    let q = generate_params(app, p);
    let r = app.session.execute("transcript.generate", q).map_err(|e| e.to_string())?;
    let n = r["items"].as_array().map_or(0, Vec::len);
    app.ui.status = tlf!("Transcribing {n} media item(s) in the background (see Progress)", n);
    Ok(())
}

/// `transcript.generate` parameters of the dialog's choices.
fn generate_params(app: &FilmcraftApp, p: &Value) -> Value {
    let s = &app.session;
    let mut q = json!({"engine": p["engine"], "language": p["language"], "diarize": p["diarize"], "replace": p["replace"]});
    if let Some(m) = p["model"].as_str().filter(|m| !m.is_empty()) {
        q["model"] = json!(m);
    }
    q["speakers"] = match p["speakers"].as_str().and_then(|x| x.parse::<u64>().ok()) {
        Some(n) => json!(n),
        None => json!("auto"),
    };
    match p["scope"].as_str().unwrap_or_default() {
        "clips" => q["clips"] = json!(s.state.selection.iter().map(|c| c.0).collect::<Vec<_>>()),
        "items" => q["items"] = json!(s.state.project_selection.iter().map(|i| i.0).collect::<Vec<_>>()),
        "track" => {
            q["track"] = p["track"].clone();
            q["range"] = p["range"].clone();
        }
        _ => {
            q["sequence"] = json!(true);
            q["range"] = p["range"].clone();
        }
    }
    q
}

/// Open Rename Speaker for `speaker`: the project remembers the voice, so later transcriptions name it.
pub fn open_rename(app: &mut FilmcraftApp, ctx: &egui::Context, speaker: &str) -> Result<Value, String> {
    let mut fields = DialogFields::new();
    fields.set("name", speaker);
    let form = HostedParamDialog::command(ctx, "renameSpeaker", fields, |fields| {
        ParamDialog::command("renameSpeaker", tl!("Rename Speaker"), vec![Param::new("name", tl!("Speaker name"), ParamKind::text(""))])
            .ok_label(tl!("Rename Speaker").into())
            .values(Bind::bound(fields))
    });
    command_forms::open(app, ctx, form, Box::new(RenameSpeaker(speaker.to_owned())))
}

struct RenameSpeaker(String);

impl FormOwner for RenameSpeaker {
    fn accept(&mut self, app: &mut FilmcraftApp, _ctx: &egui::Context, result: &ParamResult) -> Accepted {
        let name = result.fields.text("name").unwrap_or_default().trim();
        if name.is_empty() {
            return Accepted::Refused(tl!("Type the speaker's name.").into());
        }
        if name == self.0 {
            return Accepted::Close;
        }
        match app.session.execute("transcript.renameSpeaker", json!({"speaker": self.0, "name": name})) {
            Ok(_) => Accepted::Close,
            Err(e) => Accepted::Refused(e.to_string()),
        }
    }
}
