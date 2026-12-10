//! "The project changed on disk": another program wrote the open project's file while this window
//! has unsaved changes, or Save found a newer file than the one it would replace. Nothing is
//! dropped without the user choosing it: Reload from Disk (discard mine), Keep Mine (the next save
//! replaces the file's version), or Save Mine as a Copy (beside the project, then reload).
//!
//! Automation ids: `diskConflict.reload`, `diskConflict.keep`, `diskConflict.copy`.

use crate::FilmcraftApp;
use craft::ui::dialog::{DialogId, DialogResult, PromptChoice, StandardPrompt};
use serde_json::json;

fn from_save_key() -> egui::Id {
    egui::Id::unique("diskConflict.fromSave")
}

/// The question comes from a refused Save: Keep Mine then saves.
pub(crate) fn opened_by_save(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(from_save_key(), true));
}

/// What the user chose.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Choice {
    Reload,
    KeepMine,
    SaveCopy,
}

/// Carry out `choice` (the buttons, and tests).
pub fn answer(app: &mut FilmcraftApp, ctx: &egui::Context, choice: Choice) {
    let from_save = ctx.data_mut(|d| d.remove_temp::<bool>(from_save_key())).unwrap_or(false);
    let name = app.session.project.name.clone();
    let r = match choice {
        Choice::Reload => app.session.execute("file.revert", json!({})).map(|_| tlf!("Reloaded “{name}” from disk", name)),
        Choice::KeepMine => app.session.execute("file.keepMine", json!({})).and_then(|_| {
            if from_save {
                app.session.execute("file.save", json!({})).map(|_| tlf!("Saved your version of “{name}” over the newer file", name))
            } else {
                Ok(tl!("Kept your version; saving will replace the file's newer version").to_string())
            }
        }),
        Choice::SaveCopy => app.session.execute("file.saveConflictCopy", json!({})).map(|v| {
            let copy = v["copy"].as_str().unwrap_or_default().to_string();
            tlf!("Saved your version as “{copy}” and reloaded the project from disk", copy)
        }),
    };
    match r {
        Ok(msg) => {
            app.session.disk.conflict = None;
            app.status(msg);
        }
        // the question stays, with the reason
        Err(e) => app.ui.status = e.to_string(),
    }
}

fn prompt_key() -> egui::Id {
    egui::Id::unique("diskConflict.prompt")
}

/// The dialog, while a question is open.
pub fn show(app: &mut FilmcraftApp, ctx: &egui::Context) {
    let host = super::dialogs::host(ctx);
    let open: Option<DialogId> = ctx.data(|d| d.get_temp(prompt_key()));
    if app.session.disk.conflict.is_none() {
        if let Some(id) = open {
            ctx.data_mut(|d| d.remove::<DialogId>(prompt_key()));
            host.with(|host| {
                host.cancel_by_id(ctx, id);
                host.take_by_id::<StandardPrompt>(id);
            });
        }
        return;
    }
    if let Some(id) = open {
        let Some(result) = host.with(|host| host.take_by_id::<StandardPrompt>(id)) else { return };
        ctx.data_mut(|d| d.remove::<DialogId>(prompt_key()));
        if let DialogResult::Ok(chosen) = result {
            let choice = match chosen.choice {
                PromptChoice::Proceed => Choice::KeepMine,
                PromptChoice::Alternate => Choice::Reload,
                // Escape and the close button take the answer that keeps everyone's changes, never one that drops them.
                _ => Choice::SaveCopy,
            };
            answer(app, ctx, choice);
        }
        // a failed or dismissed answer leaves the question: the next pass asks again
        ctx.request_repaint();
        return;
    }
    let name = app.session.project.name.clone();
    let path = app.session.path.clone().unwrap_or_default();
    let from_save: bool = ctx.data(|d| d.get_temp(from_save_key())).unwrap_or(false);
    let keep = if from_save { tl!("Save Mine (Replace File)") } else { tl!("Keep Mine") };
    let prompt = StandardPrompt::custom(tlf!("Another program changed “{name}” since you opened or saved it here, and you have unsaved changes.", name))
        .title(tl!("Project Changed on Disk"))
        .paragraph(path)
        .paragraph(tl!("Reload from Disk discards your unsaved changes. Keep Mine replaces the newer file when you save. Save Mine as a Copy keeps both: yours in a new file next to the project, then the project reloads."))
        .button(PromptChoice::Cancel, tl!("Save Mine as a Copy"))
        .button(PromptChoice::Proceed, keep)
        .button(PromptChoice::Alternate, tl!("Reload from Disk"))
        .default_choice(PromptChoice::Cancel)
        .automation_key("diskConflict")
        .answer_key(PromptChoice::Cancel, "copy")
        .answer_key(PromptChoice::Proceed, "keep")
        .answer_key(PromptChoice::Alternate, "reload")
        .instance("diskConflict");
    let id = host.with(|host| host.open(prompt));
    ctx.data_mut(|d| d.insert_temp(prompt_key(), id));
}
