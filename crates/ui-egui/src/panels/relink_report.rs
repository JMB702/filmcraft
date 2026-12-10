//! File ▸ Relink Report…: what the automatic relink linked and from where, what waits for the user, and the iCloud
//! downloads. Undo Automatic Relink puts the links back.
//!
//! `UiState::relink_report` asks for it: an automatic relink that linked something sets it, and so do the menu and
//! Link Media's Relink Report… button.
//!
//! Automation ids: `relinkReport.row.<n>`, `relinkReport.download.<item>`, `relinkReport.undo`,
//! `relinkReport.linkMedia`, `relinkReport.ok` (Close).

use std::sync::{Arc, Mutex, PoisonError};

use craft::ui::contract::{Bind, LeastWidth};
use craft::ui::patterns::form_dialogs::{DialogFields, HostedParamDialog, Param, ParamDialog, ParamResult};
use craft::ui::sections::{DialogRole, FooterButton};
use filmcraft_engine::relink_auto::Report;
use filmcraft_engine::relink_cloud::{DlState, Download};
use serde_json::{Value, json};

use super::command_forms::{self, Accepted, ActionDone, FormOwner};
use crate::FilmcraftApp;

pub(crate) const KEY: &str = "relinkReport";

fn gb(bytes: u64) -> String {
    format!("{:.1} GB", bytes as f64 / 1e9)
}

/// What a download is doing, in the user's words.
pub(crate) fn download_state(x: &Download) -> String {
    let why = || x.error.clone().unwrap_or_default();
    match x.state {
        DlState::Downloading => tlf!("Downloading… {m}:{s}", m = x.seconds / 60, s = format!("{:02}", x.seconds % 60)),
        DlState::NeedsSpace => tlf!("Waiting: {why}", why = why()),
        DlState::Failed => tlf!("Failed: {why}", why = why()),
        DlState::Rejected => tl!("Downloaded, but not the clip's media").into(),
        DlState::Done => tl!("Online").into(),
    }
}

/// What the dialog shows, read again each pass: downloads move on and Undo takes the links back.
#[derive(Clone, Default)]
struct Shown {
    report: Report,
    downloads: Vec<Download>,
    can_undo: bool,
}

impl Shown {
    fn of(app: &FilmcraftApp) -> Option<Self> {
        let report = app.session.offline.report.clone()?;
        let can_undo = !report.undone && !app.session.relink_auto.before.is_empty();
        Some(Self { report, downloads: app.session.offline.downloads.clone(), can_undo })
    }

    fn rows(&self) -> Vec<Param> {
        let r = &self.report;
        let mut rows = vec![Param::content_line("summary", r.summary()).full_width()];
        if r.undone {
            rows.push(Param::content_line("undone", tl!("The automatic links were undone.")).full_width());
        }
        if r.truncated {
            rows.push(Param::content_line("truncated", tl!("The search stopped at its limit; Link Media can search other folders.")).full_width());
        }
        if !r.linked.is_empty() {
            rows.push(Param::section(tl!("Linked automatically")));
        }
        for (k, row) in r.linked.iter().enumerate() {
            let line = tlf!(
                "{name}: {to} (found: {via}; matched on {signals})",
                name = row.name,
                to = row.to,
                via = crate::i18n::t(row.via.label()),
                signals = row.signals.join(", ")
            );
            rows.push(Param::content_line(format!("row.{k}"), line).tooltip(tlf!("Was: {from}", from = row.from)).full_width());
        }
        if !self.downloads.is_empty() {
            rows.push(Param::section(tl!("iCloud")));
        }
        for x in &self.downloads {
            let row = Param::read_only_text(format!("state.{}", x.item), x.name.clone(), format!("{} · {}", gb(x.size), download_state(x)));
            let waits = matches!(x.state, DlState::NeedsSpace | DlState::Failed);
            rows.push(if waits { row.action(format!("download.{}", x.item), tl!("Download")) } else { row });
        }
        rows
    }

    fn buttons(&self) -> Vec<(String, FooterButton)> {
        let button = |label: String| FooterButton::new(label, DialogRole::Other).stays_open(true);
        let mut buttons = Vec::new();
        let waiting = self.report.need_you.len() + self.report.not_found.len();
        if waiting > 0 {
            buttons.push(("linkMedia".to_owned(), button(tlf!("Link Media… ({n} need you)", n = waiting))));
        }
        buttons.push(("undo".to_owned(), button(tl!("Undo Automatic Relink").to_owned()).enabled(self.can_undo)));
        buttons
    }
}

struct Owner(Arc<Mutex<Shown>>);

impl FormOwner for Owner {
    fn each_pass(&mut self, app: &mut FilmcraftApp, _: &egui::Context, _: &mut HostedParamDialog) -> ActionDone {
        // Another project, or one with no report, has nothing to show; a caller that closes it clears the flag.
        match Shown::of(app).filter(|_| app.ui.relink_report) {
            Some(shown) => {
                *self.0.lock().unwrap_or_else(PoisonError::into_inner) = shown;
                ActionDone::Stay
            }
            None => ActionDone::Close,
        }
    }

    fn action(&mut self, app: &mut FilmcraftApp, _: &mut HostedParamDialog, id: &str) -> ActionDone {
        match id {
            "undo" => {
                app.ui.status = match app.session.execute("media.undoAutoRelink", json!({})) {
                    Ok(v) => tlf!("Put {n} clip(s) back offline", n = v["restored"].as_array().map_or(0, Vec::len)),
                    Err(e) => e.to_string(),
                };
                ActionDone::Stay
            }
            "linkMedia" => {
                app.session.offline.prompt = true;
                ActionDone::Close
            }
            other => {
                if let Some(item) = other.strip_prefix("download.").and_then(|n| n.parse::<u64>().ok()) {
                    app.ui.status = match app.session.execute("media.downloadFromCloud", json!({"items": [item], "force": true})) {
                        Ok(_) => tl!("Downloading from iCloud…").into(),
                        Err(e) => e.to_string(),
                    };
                }
                ActionDone::Stay
            }
        }
    }

    fn accept(&mut self, _: &mut FilmcraftApp, _: &egui::Context, _: &ParamResult) -> Accepted {
        Accepted::Close
    }

    fn closed(&mut self, app: &mut FilmcraftApp, _: bool) {
        app.ui.relink_report = false;
    }
}

/// Run `media.relinkReport` and ask for the dialog.
pub(crate) fn invoke(app: &mut FilmcraftApp) -> Result<Value, String> {
    let report = app.session.execute("media.relinkReport", json!({})).map_err(|e| e.to_string())?;
    if app.session.offline.report.is_some() {
        app.ui.relink_report = true;
    } else {
        app.ui.status = tl!("No automatic relink has run for this project.").into();
    }
    Ok(report)
}

/// Every frame: open the report when it is asked for.
pub(crate) fn poll(app: &mut FilmcraftApp, ctx: &egui::Context) {
    if !app.ui.relink_report || app.forms.is_open(KEY) {
        return;
    }
    let Some(shown) = Shown::of(app) else {
        app.ui.relink_report = false;
        app.ui.status = tl!("No automatic relink has run for this project.").into();
        return;
    };
    let shown = Arc::new(Mutex::new(shown));
    let seen = Arc::clone(&shown);
    let form = HostedParamDialog::new(ctx, KEY, DialogFields::new(), move |fields| {
        let shown = seen.lock().unwrap_or_else(PoisonError::into_inner).clone();
        ParamDialog::new(KEY, tl!("Relink Report"), shown.rows())
            .read_only(true)
            .ok_label(tl!("Close").into())
            .extra_buttons(shown.buttons())
            .values(Bind::bound(fields))
            .shaped(command_forms::width(LeastWidth::TableDialog))
    });
    if let Err(error) = command_forms::open(app, ctx, form, Box::new(Owner(shown))) {
        app.ui.relink_report = false;
        app.ui.status = error;
    }
}
