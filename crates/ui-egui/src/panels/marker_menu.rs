//! The one builder for the Timeline's and the monitors' marker menus.

use craft::keymap::CommandRef;
use craft::menu::{Item, Node};
use filmcraft_project::Label;
use serde_json::json;

use super::marker_properties::Owner;
use super::{custom_colors, labels, markers_panel};
use crate::FilmcraftApp;

/// The nodes of a marker's menu (the Label submenu, Edit Marker…, Delete Marker) for `owner`, keyed under `prefix`.
pub fn owned_nodes(app: &FilmcraftApp, marker: &filmcraft_project::Marker, owner: Owner, prefix: &str) -> Vec<Node> {
    let params = || {
        let mut p = owner.params();
        p["marker"] = json!(marker.id.0);
        p
    };
    let color_params = |color: &str| {
        let mut p = params();
        p["color"] = json!(color);
        p
    };
    let prefs = &app.session.prefs.labels;
    let mut children: Vec<Node> = Label::ALL
        .into_iter()
        .map(|color| {
            Node::from(
                Item::new(
                    CommandRef::with_params("markers.edit", color_params(color.name())),
                    crate::i18n::I18N.t(crate::i18n::lang(), color.name()).to_string(),
                )
                .radio(marker.custom_color.is_none() && color == marker.color)
                .swatch(labels::rgba(prefs, color, None))
                .key(format!("{prefix}.color.{}", color.name())),
            )
        })
        .collect();
    children.push(Node::Separator);
    for color in custom_colors::available(app) {
        let hex = color.hex();
        children.push(Node::from(
            Item::new(CommandRef::with_params("markers.edit", color_params(&hex)), custom_colors::name(app, color))
                .radio(marker.custom_color == Some(color))
                .swatch(labels::rgba(prefs, marker.color, Some(color)))
                .key(format!("{prefix}.custom.{hex}")),
        ));
    }
    let mut custom = params();
    custom["customColor"] = json!(true);
    children.push(Node::from(
        Item::new(CommandRef::with_params("markers.properties", custom), tl!("Custom Color…").to_string()).key(format!("{prefix}.customColor")),
    ));
    // The top of the menu says which marker it is for: its title and, under it, its comment.
    let mut nodes = vec![Node::Heading(markers_panel::clip_text(markers_panel::display_title(marker), 80, 1))];
    let comment = marker.comment.trim();
    if !comment.is_empty() {
        nodes.push(Node::Heading(markers_panel::clip_text(comment, 80, 1)));
    }
    nodes.push(Node::Separator);
    if let Owner::Sequence(sequence) = owner
        && markers_panel::can_mark(app, owner, marker)
    {
        let done = filmcraft_engine::review::is_done(marker);
        let mark = CommandRef::with_params("review.markDone", json!({"sequence": sequence, "markers": [marker.id.0], "done": !done}));
        let text = if done { tl!("Mark Not Done") } else { tl!("Mark Done") };
        nodes.push(Node::from(Item::new(mark, text.to_string()).key(format!("{prefix}.markDone"))));
        nodes.push(Node::Separator);
    }
    nodes.extend([
        Node::submenu(tl!("Label").to_string(), children).keyed(format!("{prefix}.label")),
        Node::from(Item::new(CommandRef::with_params("markers.properties", params()), tl!("Edit Marker…").to_string()).key(format!("{prefix}.properties"))),
        Node::from(Item::new(CommandRef::with_params("markers.delete", params()), tl!("Delete Marker").to_string()).key(format!("{prefix}.delete"))),
    ]);
    nodes
}
