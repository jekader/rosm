//! OSM service windows: download from OSM and upload changes.

use egui::{Button, RichText, TextEdit};

use crate::app::RosmApp;
use crate::services::{
    BBoxDragMode, ConflictChoice, DownloadSize, DownloadTab, UploadStrategy, bbox_drag_mode,
    bbox_screen_rect, move_bounds, resize_bounds,
};
use rosm_core::api::gui::PrimitiveKind;

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    download_window(app, ui);
    download_along_window(app, ui);
    upload_window(app, ui);
    conflict_window(app, ui);
    changeset_window(app, ui);
    close_changeset_window(app, ui);
    notes_window(app, ui);
    geocode_window(app, ui);
    settings_window(app, ui);
}

fn geocode_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.geocode.open {
        return;
    }
    let mut open = true;
    let mut go_to: Option<usize> = None;
    egui::Window::new("Go to place")
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.geocode.query)
                        .desired_width(300.0)
                        .hint_text("place, address or postcode"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Search").clicked() || submitted {
                    app.search_places();
                }
            });
            if let Some(error) = &app.services.geocode.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            if !app.services.geocode.results.is_empty() {
                ui.separator();
                egui::ScrollArea::vertical()
                    .id_salt("geocode_results")
                    .max_height(260.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for (index, result) in
                            app.services.geocode.results.iter().enumerate()
                        {
                            let label = match &result.kind {
                                Some(kind) => format!("{} [{}]", result.display_name, kind),
                                None => result.display_name.clone(),
                            };
                            if ui.selectable_label(false, label).clicked() {
                                go_to = Some(index);
                            }
                        }
                    });
            }
            ui.separator();
            ui.label(
                RichText::new(
                    "Place search uses Nominatim; set ROSM_NOMINATIM_URL to use a mirror.",
                )
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.services.geocode.open = false;
    }
    if let Some(index) = go_to {
        app.go_to_place(index);
    }
}

fn notes_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.notes.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Notes")
        .collapsible(false)
        .resizable(true)
        .default_width(440.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                if ui
                    .button("Download notes in view")
                    .on_hover_text("Fetch the OSM notes of the visible map")
                    .clicked()
                {
                    app.download_notes();
                }
                ui.checkbox(&mut app.services.notes.visible, "Show on map");
                ui.checkbox(&mut app.services.notes.hide_closed, "Hide closed");
                if ui.button("Clear").clicked() {
                    app.services.notes.notes.clear();
                    app.services.notes.selected = None;
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.notes.filter)
                        .desired_width(220.0)
                        .hint_text("filter notes and comments"),
                );
                let total = app.services.notes.notes.len();
                let shown = app.services.notes.visible_notes().len();
                ui.label(RichText::new(format!("{shown} of {total}")).weak());
            });
            ui.horizontal(|ui| {
                let hint = match app.services.notes.new_position {
                    Some((lat, lon)) => format!("New note at {lat:.5}, {lon:.5}"),
                    None => "New note at the map centre".to_owned(),
                };
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.notes.new_text)
                        .desired_width(260.0)
                        .hint_text(hint),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Create note").clicked() || submitted {
                    app.create_note_at_center();
                }
            });
            if let Some(error) = &app.services.notes.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.separator();
            if app.services.notes.notes.is_empty() {
                ui.label(RichText::new("No notes loaded yet.").weak());
                return;
            }
            let rows: Vec<(i64, String)> = app
                .services
                .notes
                .visible_notes()
                .into_iter()
                .map(|note| {
                    let state = if note.is_open() { "open" } else { "closed" };
                    let text = truncate(note.first_text(), 60);
                    (
                        note.id,
                        format!(
                            "note {} ({state}, {} comment(s)): {text}",
                            note.id,
                            note.comments.len()
                        ),
                    )
                })
                .collect();
            let mut clicked = None;
            if rows.is_empty() {
                ui.label(RichText::new("No notes match the filter.").weak());
            }
            egui::ScrollArea::vertical()
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (id, label) in rows {
                        if ui
                            .selectable_label(
                                app.services.notes.selected == Some(id),
                                label,
                            )
                            .clicked()
                        {
                            clicked = Some(id);
                        }
                    }
                });
            if let Some(id) = clicked {
                app.select_note(id);
            }
            if let Some(note) = app
                .services
                .notes
                .notes
                .iter()
                .find(|note| Some(note.id) == app.services.notes.selected)
                .cloned()
            {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Note {}", note.id)).strong());
                    if ui
                        .small_button("Reload")
                        .on_hover_text("Fetch this note again, including new comments")
                        .clicked()
                    {
                        app.reload_selected_note();
                    }
                });
                for comment in &note.comments {
                    let who = comment.user.as_deref().unwrap_or("anonymous");
                    let when = comment.timestamp.as_deref().unwrap_or("");
                    ui.label(
                        RichText::new(format!("{who} {when} [{}]: {}", comment.action, comment.text))
                            .weak(),
                    );
                }
                ui.horizontal(|ui| {
                    ui.add(
                        TextEdit::singleline(&mut app.services.notes.comment_text)
                            .desired_width(240.0)
                            .hint_text("Comment or resolution text"),
                    );
                    if ui.button("Comment").clicked() {
                        app.comment_selected_note();
                    }
                    if note.is_open() {
                        if ui.button("Close note").clicked() {
                            app.close_selected_note();
                        }
                    } else if ui.button("Reopen note").clicked() {
                        app.reopen_selected_note();
                    }
                });
                ui.label(
                    RichText::new(
                        "Creating, commenting, closing and reopening need an OSM token \
                         (ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE).",
                    )
                    .weak()
                    .size(11.5),
                );
            }
        });
    if !open {
        app.services.notes.open = false;
    }
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn close_changeset_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.close_changeset.open {
        return;
    }
    let mut open = true;
    let mut close = false;
    egui::Window::new("Close changeset")
        .collapsible(false)
        .resizable(true)
        .default_width(420.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(
                    "Close an open changeset so its changes are visible to everyone.",
                )
                .weak(),
            );
            ui.horizontal(|ui| {
                ui.label("Changeset");
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.close_changeset.id_input)
                        .desired_width(110.0)
                        .hint_text("id"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Load").clicked() || submitted {
                    app.load_close_changeset();
                }
                if ui
                    .add_enabled(
                        app.api.has_token(),
                        Button::new("Close"),
                    )
                    .on_hover_text("POST /changeset/{id}/close")
                    .clicked()
                {
                    close = true;
                }
            });
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.close_changeset.user)
                        .desired_width(140.0)
                        .hint_text("user"),
                );
                if ui.button("Find open changesets").clicked() {
                    app.find_open_changesets();
                }
            });
            if let Some(error) = &app.services.close_changeset.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            if !app.services.close_changeset.results.is_empty() {
                ui.separator();
                ui.label(
                    RichText::new(format!(
                        "{} open changeset(s)",
                        app.services.close_changeset.results.len()
                    ))
                    .strong(),
                );
                let mut load = None;
                egui::ScrollArea::vertical()
                    .id_salt("close_changeset_results")
                    .max_height(150.0)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        for changeset in &app.services.close_changeset.results {
                            let comment = changeset.tag("comment").unwrap_or("");
                            let label = format!(
                                "{} {} {}",
                                changeset.id,
                                changeset.user.as_deref().unwrap_or("anonymous"),
                                truncate(comment, 42)
                            );
                            if ui.selectable_label(false, label).clicked() {
                                load = Some(changeset.id);
                            }
                        }
                    });
                if let Some(id) = load {
                    app.services.close_changeset.id_input = id.to_string();
                    app.load_close_changeset();
                }
            }
            if let Some(info) = &app.services.close_changeset.info {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Changeset {}", info.id)).strong());
                    ui.label(
                        RichText::new(if info.open { "open" } else { "closed" }).weak(),
                    );
                    if let Some(user) = &info.user {
                        ui.label(RichText::new(format!("by {user}")).weak());
                    }
                });
                if let Some(count) = info.changes_count {
                    ui.label(format!("{count} primitive(s) changed"));
                }
                if let Some(created) = &info.created_at {
                    ui.label(RichText::new(format!("Created {created}")).weak());
                }
                egui::Grid::new("close_changeset_tags")
                    .num_columns(2)
                    .striped(true)
                    .spacing([12.0, 3.0])
                    .show(ui, |ui| {
                        for (key, value) in &info.tags {
                            ui.label(RichText::new(key).monospace());
                            ui.label(truncate(value, 60));
                            ui.end_row();
                        }
                    });
                if !info.open {
                    ui.label(RichText::new("This changeset is already closed.").weak());
                }
            }
            if !app.api.has_token() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "Closing a changeset needs a token: set ROSM_OSM_TOKEN or \
                         use the OAuth flow in Preferences → Server.",
                    )
                    .weak()
                    .size(11.0),
                );
            }
        });
    if !open {
        app.services.close_changeset.open = false;
    }
    if close {
        app.close_dialog_changeset();
    }
}

fn changeset_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.changesets.open {
        return;
    }
    let mut open = true;
    let mut remove_tag: Option<String> = None;
    let mut save_tag = false;
    let mut close_changeset = false;
    let mut merge_contents = false;
    egui::Window::new("Changeset manager")
        .collapsible(false)
        .resizable(true)
        .default_width(520.0)
        .fade_in(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.horizontal(|ui| {
                ui.label("Changeset");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.id_input)
                        .desired_width(110.0)
                        .hint_text("id"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Load").clicked() || submitted {
                    app.load_changeset();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_user)
                        .desired_width(120.0)
                        .hint_text("user"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_uid)
                        .desired_width(64.0)
                        .hint_text("uid"),
                );
                ui.checkbox(&mut app.services.changesets.search_open_only, "open only");
                ui.checkbox(&mut app.services.changesets.search_closed_only, "closed only");
                ui.checkbox(&mut app.services.changesets.search_in_view, "in view");
                if ui.button("Search").clicked() {
                    app.find_changesets();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("from").weak());
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_date_from)
                        .desired_width(92.0)
                        .hint_text("YYYY-MM-DD"),
                );
                ui.label(RichText::new("to").weak());
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_date_to)
                        .desired_width(92.0)
                        .hint_text("YYYY-MM-DD"),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_url)
                        .desired_width(170.0)
                        .hint_text("changeset URL"),
                );
                if ui.button("Load URL").clicked() {
                    app.load_changeset_from_url();
                }
            });
            if let Some(error) = &app.services.changesets.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            if !app.services.changesets.results.is_empty() {
                let mut load = None;
                egui::CollapsingHeader::new(format!(
                    "Search results ({})",
                    app.services.changesets.results.len()
                ))
                .default_open(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("changeset_results")
                        .max_height(140.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for changeset in &app.services.changesets.results {
                                let comment = changeset.tag("comment").unwrap_or("");
                                let label = format!(
                                    "{} [{}] {} {}",
                                    changeset.id,
                                    if changeset.open { "open" } else { "closed" },
                                    changeset.user.as_deref().unwrap_or("anonymous"),
                                    truncate(comment, 40)
                                );
                                if ui.selectable_label(false, label).clicked() {
                                    load = Some(changeset.id);
                                }
                            }
                        });
                });
                if let Some(id) = load {
                    app.services.changesets.id_input = id.to_string();
                    app.load_changeset();
                }
            }
            if let Some(info) = &app.services.changesets.info {
                ui.separator();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Changeset {}", info.id)).strong());
                    ui.label(
                        RichText::new(if info.open { "open" } else { "closed" }).weak(),
                    );
                    if let Some(user) = &info.user {
                        ui.label(RichText::new(format!("by {user}")).weak());
                    }
                });
                if let Some(created) = &info.created_at {
                    ui.label(RichText::new(format!("Created {created}")).weak());
                }
                if let Some(count) = info.changes_count {
                    ui.label(format!("{count} primitive(s) changed"));
                }
                if info.tags.is_empty() {
                    ui.label(RichText::new("No tags").weak());
                } else {
                    egui::Grid::new("changeset_tags")
                        .num_columns(3)
                        .striped(true)
                        .spacing([12.0, 3.0])
                        .show(ui, |ui| {
                            for (key, value) in &info.tags {
                                ui.label(RichText::new(key).monospace());
                                ui.label(value);
                                if ui
                                    .small_button("×")
                                    .on_hover_text("Remove this tag")
                                    .clicked()
                                {
                                    remove_tag = Some(key.clone());
                                }
                                ui.end_row();
                            }
                        });
                }
                ui.horizontal(|ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.changesets.tag_key)
                            .desired_width(120.0)
                            .hint_text("key"),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.changesets.tag_value)
                            .desired_width(150.0)
                            .hint_text("value (empty removes)"),
                    );
                    if ui.button("Set tag").clicked() {
                        save_tag = true;
                    }
                    if info.open && ui.button("Close changeset").clicked() {
                        close_changeset = true;
                    }
                });
                if !info.comments.is_empty() {
                    ui.separator();
                    ui.label(RichText::new("Discussion").strong());
                    for comment in &info.comments {
                        let who = comment.user.as_deref().unwrap_or("anonymous");
                        let when = comment.date.as_deref().unwrap_or("");
                        ui.label(
                            RichText::new(format!("{who} {when}: {}", comment.text)).weak(),
                        );
                    }
                }
            }
            if let Some(contents) = app.services.changesets.contents.clone() {
                ui.separator();
                let total =
                    contents.nodes.len() + contents.ways.len() + contents.relations.len();
                ui.horizontal(|ui| {
                    ui.label(format!("{total} primitive(s) in the changeset"));
                    if ui
                        .small_button("Merge into data")
                        .on_hover_text(
                            "Add the changeset's primitives to the edited data as one undoable step",
                        )
                        .clicked()
                    {
                        merge_contents = true;
                    }
                });
                egui::CollapsingHeader::new(format!("Uploaded contents ({total} primitives)"))
                    .default_open(true)
                    .show(ui, |ui| {
                        let mut clicked = None;
                        egui::ScrollArea::vertical()
                            .max_height(240.0)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                for node in contents.nodes.values() {
                                    let label = format!(
                                        "node {}  {:.7}, {:.7}",
                                        node.id, node.lat, node.lon
                                    );
                                    if ui.selectable_label(false, label).clicked() {
                                        clicked = Some(crate::osm::PrimitiveRef::Node(node.id));
                                    }
                                }
                                for way in contents.ways.values() {
                                    let label =
                                        format!("way {}  {} nodes", way.id, way.nodes.len());
                                    if ui.selectable_label(false, label).clicked() {
                                        clicked = Some(crate::osm::PrimitiveRef::Way(way.id));
                                    }
                                }
                                for relation in contents.relations.values() {
                                    let label = format!(
                                        "relation {}  {} members",
                                        relation.id,
                                        relation.members.len()
                                    );
                                    if ui.selectable_label(false, label).clicked() {
                                        clicked = Some(crate::osm::PrimitiveRef::Relation(
                                            relation.id,
                                        ));
                                    }
                                }
                            });
                        if let Some(primitive) = clicked {
                            app.select_primitive(primitive);
                        }
                    });
            }
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.changesets.comment)
                        .desired_width(260.0)
                        .hint_text("Comment on this changeset"),
                );
                if ui.button("Comment").clicked() {
                    app.comment_changeset();
                }
            });
            ui.label(
                RichText::new("Commenting needs an OSM token (ROSM_OSM_TOKEN or OAuth in settings).")
                    .weak()
                    .size(11.5),
            );
        });
    if !open {
        app.services.changesets.open = false;
    }
    if let Some(key) = remove_tag {
        app.remove_changeset_tag(&key);
    }
    if save_tag {
        app.save_changeset_tag();
    }
    if close_changeset {
        app.close_loaded_changeset();
    }
    if merge_contents {
        app.merge_changeset_contents();
    }
}

fn conflict_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.conflicts.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Resolve upload conflicts")
        .collapsible(false)
        .resizable(true)
        .default_width(560.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                "The server has newer versions of these primitives. Choose what to keep \
                 for each one; the resolution goes through the undo stack.",
            );
            if let Some(changeset) = app.services.conflicts.changeset {
                ui.label(RichText::new(format!("Changeset {changeset} stays open for the retry.")).weak());
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for index in 0..app.services.conflicts.items.len() {
                        let (primitive, my_version, server_version, server_summary, choice, has_server) = {
                            let item = &app.services.conflicts.items[index];
                            (
                                item.primitive,
                                item.my_version,
                                item.server_version,
                                item.server_summary(),
                                item.choice,
                                item.server.is_some(),
                            )
                        };
                        let rows = app.conflict_tag_rows(index);
                        let tag_choices: Vec<ConflictChoice> = rows
                            .iter()
                            .map(|(key, _, _)| {
                                app.services.conflicts.items[index].tag_choice(key)
                            })
                            .collect();
                        let geometry = app.conflict_geometry(index);
                        let geometry_choice = app.services.conflicts.items[index].geometry_choice();
                        let members = app.conflict_members(index);
                        let member_choices: Vec<ConflictChoice> = members
                            .iter()
                            .map(|(member, _, _)| {
                                app.services.conflicts.items[index].member_choice(*member)
                            })
                            .collect();
                        let mut new_choice = None;
                        let mut new_tag = None;
                        let mut new_geometry = None;
                        let mut new_member = None;
                        egui::Frame::group(ui.style()).show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(primitive.label()).strong());
                                ui.label(
                                    RichText::new(format!(
                                        "mine v{my_version} / server v{server_version}"
                                    ))
                                    .weak(),
                                );
                            });
                            ui.label(RichText::new(format!("Server: {server_summary}")).weak());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("Default:").weak());
                                for option in
                                    [ConflictChoice::KeepMine, ConflictChoice::KeepTheirs]
                                {
                                    if ui.radio(choice == Some(option), option.label()).clicked() {
                                        new_choice = Some(option);
                                    }
                                }
                            });
                            if !has_server {
                                ui.label(
                                    RichText::new(
                                        "The server deleted it; keep mine or keep theirs.",
                                    )
                                    .weak(),
                                );
                                return;
                            }
                            if !rows.is_empty() {
                                egui::Grid::new(("conflict_fields", index))
                                    .num_columns(4)
                                    .spacing([8.0, 3.0])
                                    .striped(true)
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Tag").strong());
                                        ui.label(RichText::new("Mine").strong());
                                        ui.label(RichText::new("Server").strong());
                                        ui.label(RichText::new("Keep").strong());
                                        ui.end_row();
                                        for (row_index, (key, mine, theirs)) in
                                            rows.iter().enumerate()
                                        {
                                            ui.label(key);
                                            ui.label(mine.as_deref().unwrap_or("-"));
                                            ui.label(theirs.as_deref().unwrap_or("-"));
                                            if mine == theirs {
                                                ui.label("");
                                            } else {
                                                ui.horizontal(|ui| {
                                                    for option in [
                                                        ConflictChoice::KeepMine,
                                                        ConflictChoice::KeepTheirs,
                                                    ] {
                                                        if ui
                                                            .radio(
                                                                tag_choices[row_index] == option,
                                                                "",
                                                            )
                                                            .on_hover_text(option.label())
                                                            .clicked()
                                                        {
                                                            new_tag =
                                                                Some((key.clone(), option));
                                                        }
                                                    }
                                                });
                                            }
                                            ui.end_row();
                                        }
                                    });
                            }
                            if let Some((mine, theirs)) = &geometry {
                                ui.horizontal(|ui| {
                                    let label = match primitive {
                                        crate::osm::PrimitiveRef::Node(_) => "Position",
                                        crate::osm::PrimitiveRef::Way(_) => "Nodes",
                                        crate::osm::PrimitiveRef::Relation(_) => "Members",
                                    };
                                    ui.label(RichText::new(format!("{label}:")).weak());
                                    ui.label(mine);
                                    ui.label(RichText::new("→").weak());
                                    ui.label(theirs);
                                    for option in
                                        [ConflictChoice::KeepMine, ConflictChoice::KeepTheirs]
                                    {
                                        if ui
                                            .radio(geometry_choice == option, "")
                                            .on_hover_text(option.label())
                                            .clicked()
                                        {
                                            new_geometry = Some(option);
                                        }
                                    }
                                });
                            }
                            if members
                                .iter()
                                .any(|(_, mine, theirs)| mine != theirs)
                            {
                                egui::Grid::new(("conflict_members", index))
                                    .num_columns(4)
                                    .spacing([8.0, 3.0])
                                    .striped(true)
                                    .show(ui, |ui| {
                                        ui.label(RichText::new("Member").strong());
                                        ui.label(RichText::new("Mine").strong());
                                        ui.label(RichText::new("Server").strong());
                                        ui.label(RichText::new("Keep").strong());
                                        ui.end_row();
                                        for (row, (member, mine, theirs)) in
                                            members.iter().enumerate()
                                        {
                                            ui.label(format!("#{member}"));
                                            ui.label(mine.as_deref().unwrap_or("-"));
                                            ui.label(theirs.as_deref().unwrap_or("-"));
                                            if mine == theirs {
                                                ui.label("");
                                            } else {
                                                ui.horizontal(|ui| {
                                                    for option in [
                                                        ConflictChoice::KeepMine,
                                                        ConflictChoice::KeepTheirs,
                                                    ] {
                                                        if ui
                                                            .radio(
                                                                member_choices[row] == option,
                                                                "",
                                                            )
                                                            .on_hover_text(option.label())
                                                            .clicked()
                                                        {
                                                            new_member =
                                                                Some((*member, option));
                                                        }
                                                    }
                                                });
                                            }
                                            ui.end_row();
                                        }
                                    });
                            }
                        });
                        if let Some(choice) = new_choice {
                            app.set_conflict_choice(index, choice);
                        }
                        if let Some((key, choice)) = new_tag {
                            app.set_conflict_tag_choice(index, &key, choice);
                        }
                        if let Some(choice) = new_geometry {
                            app.set_conflict_geometry_choice(index, choice);
                        }
                        if let Some((member, choice)) = new_member {
                            app.set_conflict_member_choice(index, member, choice);
                        }
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Keep mine for all").clicked() {
                    app.choose_all_conflicts(ConflictChoice::KeepMine);
                }
                if ui.button("Keep theirs for all").clicked() {
                    app.choose_all_conflicts(ConflictChoice::KeepTheirs);
                }
                if ui
                    .add_enabled(
                        app.conflicts_chosen(),
                        Button::new("Apply and retry upload"),
                    )
                    .clicked()
                {
                    app.resolve_conflicts();
                }
                if ui.button("Cancel").clicked() {
                    app.services.conflicts.open = false;
                }
            });
            if let Some(error) = &app.services.conflicts.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
        });
    if !open {
        app.services.conflicts.open = false;
    }
}

/// Buttons the download modal's tabs ask for, applied after the modal closure
/// so it never borrows the app twice.
#[derive(Default)]
struct DownloadActions {
    search_places: bool,
    select_place: Option<usize>,
    use_view: bool,
    download: bool,
    download_object: bool,
    cancel: bool,
}

fn download_along_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.download_along.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Download along way")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(
                    "Download the area covered by the selected ways, buffered on \
                     both sides. The result is merged into the active layer.",
                )
                .weak()
                .size(11.5),
            );
            ui.horizontal(|ui| {
                ui.label("Distance");
                ui.add(
                    TextEdit::singleline(&mut app.services.download_along.distance)
                        .desired_width(70.0)
                        .hint_text("100"),
                );
                ui.label("metres");
            });
            if let Some(error) = &app.services.download_along.error {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.separator();
            ui.horizontal(|ui| {
                if ui
                    .add_enabled(app.api.has_token(), Button::new("Download"))
                    .on_hover_text("Fetch the buffered area from the OSM API")
                    .clicked()
                {
                    app.download_along_ways();
                }
                if ui.button("Cancel").clicked() {
                    app.services.download_along.open = false;
                }
            });
            if !app.api.has_token() {
                ui.label(
                    RichText::new("A token is required to download from OSM.").weak(),
                );
            }
        });
    if !open {
        app.services.download_along.open = false;
    }
}

fn download_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.download.open {
        return;
    }
    let mut actions = DownloadActions::default();
    let id = egui::Id::new("download_from_osm");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(560.0);
        ui.heading("Download from OSM");
        ui.add_space(2.0);

        // Keep the box drawn on the map in step with the text fields.
        let dialog = &mut app.services.download;
        if let Ok(bounds) = dialog.bounds()
            && bounds != dialog.selection
            && dialog.drag.is_none()
        {
            dialog.selection = bounds;
            dialog.confirm_large = false;
        }

        ui.horizontal(|ui| {
            for tab in [
                DownloadTab::SlippyMap,
                DownloadTab::Places,
                DownloadTab::Coordinates,
            ] {
                ui.selectable_value(&mut dialog.tab, tab, tab.label());
            }
        });
        ui.separator();

        match dialog.tab {
            DownloadTab::SlippyMap => slippy_map_tab(dialog, ui),
            DownloadTab::Places => places_tab(dialog, ui, &mut actions),
            DownloadTab::Coordinates => coordinates_tab(dialog, ui, &mut actions),
        }

        ui.separator();
        let size = DownloadSize::of(dialog.selection);
        ui.horizontal(|ui| {
            ui.label(RichText::new(size.summary()).monospace());
            if size.is_too_large() {
                ui.label(RichText::new("too large").color(ui.visuals().error_fg_color));
            }
        });
        if let Some(warning) = size.warning() {
            ui.label(RichText::new(warning).color(ui.visuals().error_fg_color));
        }

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            ui.checkbox(&mut dialog.new_layer, "Download to new layer")
                .on_hover_text(
                    "Create a new OSM data layer for the download instead of merging \
                 into the active one",
                );
        });

        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if ui
                .button("Use current view")
                .on_hover_text("Fill the box from the visible map")
                .clicked()
            {
                actions.use_view = true;
            }
            let label = if size.is_too_large() {
                "Download anyway"
            } else {
                "Download"
            };
            if ui.button(label).clicked() {
                actions.download = true;
            }
            if ui.button("Cancel").clicked() {
                actions.cancel = true;
            }
        });

        if let Some(error) = &dialog.error {
            ui.add_space(4.0);
            ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
        }
        ui.add_space(2.0);
        ui.label(
            RichText::new(
                "Drag to pan and use the wheel to zoom. Shift+drag draws a new box, \
                 drag a corner to resize it and Alt+drag inside the box to move it. \
                 A successful download frames the downloaded area.",
            )
            .weak()
            .size(11.5),
        );
    });

    if actions.cancel {
        app.services.download.open = false;
        return;
    }
    if actions.use_view {
        app.download_current_view();
    }
    if actions.search_places {
        app.search_download_places();
    }
    if let Some(index) = actions.select_place {
        app.select_download_place(index);
    }
    if actions.download_object {
        app.download_object();
    }
    if actions.download {
        app.download_from_osm();
    }
}

/// Tab (a): the OSM tile map with the draggable/resizable bbox.
fn slippy_map_tab(dialog: &mut crate::services::DownloadDialog, ui: &mut egui::Ui) {
    let map_height = (ui.ctx().content_rect().height() * 0.45).clamp(220.0, 320.0);
    let map_size = egui::vec2(560.0, map_height);
    let (rect, response) = ui.allocate_exact_size(map_size, egui::Sense::click_and_drag());
    if dialog.needs_fit {
        let bounds = dialog.selection;
        dialog.map.fit_bounds(
            rect,
            bounds.min_lat,
            bounds.min_lon,
            bounds.max_lat,
            bounds.max_lon,
        );
        dialog.needs_fit = false;
    }
    dialog.ensure_background();
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 0.0, crate::map::MAP_BACKGROUND);
    if let Some(background) = &mut dialog.background {
        // Reuse the imagery layer's tile cache and fetching.
        background.paint(ui.ctx(), &painter, rect, &dialog.map, 8);
    }

    // The wheel zooms around the pointer.
    if let Some(pos) = response.hover_pos() {
        let scroll = ui.input(|input| input.smooth_scroll_delta.y);
        if scroll != 0.0 {
            dialog
                .map
                .zoom_at(rect, pos, (f64::from(scroll) * 0.002).exp());
        }
    }
    // Drag a corner to resize, Shift-drag to draw a new box, Alt-drag inside
    // the box to move it, and a plain drag anywhere to pan the map.
    if response.drag_started()
        && let Some(pos) = response.interact_pointer_pos()
    {
        let modifiers = ui.input(|input| crate::services::DragModifiers {
            shift: input.modifiers.shift,
            alt: input.modifiers.alt,
        });
        let mode = bbox_drag_mode(&dialog.map, rect, dialog.selection, pos, 10.0, modifiers);
        let (lat, lon) = dialog.map.lat_lon_at(rect, pos);
        dialog.drag = Some(crate::services::BBoxDrag {
            mode,
            start: dialog.selection,
            start_lat: lat,
            start_lon: lon,
        });
    }
    if response.dragged()
        && let (Some(drag), Some(pos)) = (dialog.drag, response.interact_pointer_pos())
    {
        match drag.mode {
            BBoxDragMode::Pan => dialog.map.pan(response.drag_delta()),
            BBoxDragMode::Move => {
                let (lat, lon) = dialog.map.lat_lon_at(rect, pos);
                dialog.set_bounds(move_bounds(
                    drag.start,
                    lat - drag.start_lat,
                    lon - drag.start_lon,
                ));
            }
            BBoxDragMode::Resize(corner) => {
                let (lat, lon) = dialog.map.lat_lon_at(rect, pos);
                dialog.set_bounds(resize_bounds(drag.start, corner, lat, lon));
            }
            BBoxDragMode::NewSelection => {
                let (lat, lon) = dialog.map.lat_lon_at(rect, pos);
                dialog.set_bounds(crate::services::drag_bounds(
                    drag.start_lat,
                    drag.start_lon,
                    lat,
                    lon,
                ));
            }
        }
    }
    if response.drag_stopped() {
        dialog.drag = None;
    }

    // The selected bounding box and its corner handles.
    let box_rect = bbox_screen_rect(&dialog.map, rect, dialog.selection);
    painter.rect_filled(
        box_rect,
        2.0,
        egui::Color32::from_rgba_unmultiplied(255, 170, 60, 38),
    );
    painter.rect_stroke(
        box_rect,
        2.0,
        egui::Stroke::new(2.0, egui::Color32::from_rgb(255, 170, 60)),
        egui::StrokeKind::Inside,
    );
    for point in [
        box_rect.left_top(),
        box_rect.right_top(),
        box_rect.left_bottom(),
        box_rect.right_bottom(),
    ] {
        painter.rect_filled(
            egui::Rect::from_center_size(point, egui::vec2(10.0, 10.0)),
            1.0,
            egui::Color32::from_rgb(255, 190, 80),
        );
    }

    ui.add_space(2.0);
    ui.label(
        RichText::new(
            "Preselected from the current view; drag empty map to draw a new box, \
             the box to move it, a corner to resize it, Alt-drag to pan.",
        )
        .weak()
        .size(11.5),
    );
}

/// Tab (b): a Nominatim place search and a radius that becomes the bbox.
fn places_tab(
    dialog: &mut crate::services::DownloadDialog,
    ui: &mut egui::Ui,
    actions: &mut DownloadActions,
) {
    ui.horizontal(|ui| {
        let response = ui.add(
            egui::TextEdit::singleline(&mut dialog.place_query)
                .desired_width(400.0)
                .hint_text("city, address or postcode"),
        );
        let submitted =
            response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if ui.button("Search").clicked() || submitted {
            actions.search_places = true;
        }
    });
    ui.horizontal(|ui| {
        ui.label("Area size:");
        ui.add(egui::TextEdit::singleline(&mut dialog.place_radius_km).desired_width(60.0));
        ui.label("km around the place");
        match dialog.place_radius() {
            Ok(radius) => {
                ui.label(
                    RichText::new(format!(
                        "≈ {:.2}° × {:.2}°",
                        2.0 * radius / 111.32,
                        2.0 * radius / (111.32 * 0.5)
                    ))
                    .weak()
                    .size(11.5),
                );
            }
            Err(error) => {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
        }
    });
    if !dialog.place_results.is_empty() {
        ui.add_space(4.0);
        egui::ScrollArea::vertical()
            .id_salt("download_place_results")
            .max_height(240.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (index, result) in dialog.place_results.iter().enumerate() {
                    let label = match &result.kind {
                        Some(kind) => format!("{} [{}]", result.display_name, kind),
                        None => result.display_name.clone(),
                    };
                    if ui
                        .selectable_label(dialog.place_selected == Some(index), label)
                        .clicked()
                    {
                        actions.select_place = Some(index);
                    }
                }
            });
    } else {
        ui.add_space(4.0);
        ui.label(
            RichText::new(
                "Search a place, pick it in the list, then set how much area around it \
                 to download.",
            )
            .weak()
            .size(11.5),
        );
    }
    if let Some(index) = dialog.place_selected
        && let Some(result) = dialog.place_results.get(index)
    {
        ui.add_space(4.0);
        ui.label(format!("Selected: {}", result.short_name()));
    }
    ui.add_space(2.0);
    ui.label(
        RichText::new("Place search uses Nominatim; set ROSM_NOMINATIM_URL to use a mirror.")
            .weak()
            .size(11.5),
    );
}

/// Tab (c): direct min/max fields and a primitive id.
fn coordinates_tab(
    dialog: &mut crate::services::DownloadDialog,
    ui: &mut egui::Ui,
    actions: &mut DownloadActions,
) {
    ui.label("Bounding box to download (degrees):");
    egui::Grid::new("download_bbox")
        .num_columns(4)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label("Min lat");
            ui.add(egui::TextEdit::singleline(&mut dialog.min_lat).desired_width(120.0));
            ui.label("Min lon");
            ui.add(egui::TextEdit::singleline(&mut dialog.min_lon).desired_width(120.0));
            ui.end_row();
            ui.label("Max lat");
            ui.add(egui::TextEdit::singleline(&mut dialog.max_lat).desired_width(120.0));
            ui.label("Max lon");
            ui.add(egui::TextEdit::singleline(&mut dialog.max_lon).desired_width(120.0));
            ui.end_row();
        });
    ui.horizontal(|ui| {
        if ui.button("Use current view").clicked() {
            actions.use_view = true;
        }
        ui.label(
            RichText::new("The Download button below fetches this box.")
                .weak()
                .size(11.5),
        );
    });

    ui.add_space(6.0);
    ui.separator();
    ui.label("Download one object by id:");
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut dialog.object_id)
                .desired_width(220.0)
                .hint_text("node 123, way 456 or relation 789"),
        );
        if ui.button("Download object").clicked() {
            actions.download_object = true;
        }
    });
    match dialog.object_primitive() {
        Ok((kind, id)) => {
            ui.label(
                RichText::new(format!(
                    "{} {id} with its referenced geometry",
                    match kind {
                        PrimitiveKind::Node => "node",
                        PrimitiveKind::Way => "way",
                        PrimitiveKind::Relation => "relation",
                    }
                ))
                .weak()
                .size(11.5),
            );
        }
        Err(_) if !dialog.object_id.trim().is_empty() => {}
        Err(_) => {
            ui.label(
                RichText::new("Bare ids are nodes; add a type for ways and relations.")
                    .weak()
                    .size(11.5),
            );
        }
    }
}

fn upload_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.upload.open {
        return;
    }
    let mut open = true;
    egui::Window::new("Upload changes")
        .collapsible(false)
        .resizable(false)
        .open(&mut open)
        .show(ui.ctx(), |ui| {
            let pending = app.pending_upload_count();
            let selected_changes = app.selection_upload_count();
            let summary = app.upload_summary();
            ui.label(format!(
                "{pending} primitive(s) changed since the last upload."
            ));
            ui.checkbox(
                &mut app.services.upload.selection_only,
                format!("Upload selection only ({selected_changes} selected change(s))"),
            )
            .on_hover_text(
                "Send only the selected primitives and the members they reference",
            );
            ui.add_space(4.0);
            ui.label(RichText::new("Objects to upload").strong());
            egui::Grid::new("upload_summary")
                .num_columns(5)
                .spacing([12.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    for heading in ["", "Created", "Modified", "Deleted", "Total"] {
                        ui.label(RichText::new(heading).strong());
                    }
                    ui.end_row();
                    for (name, counts) in [
                        ("Nodes", summary.nodes),
                        ("Ways", summary.ways),
                        ("Relations", summary.relations),
                    ] {
                        ui.label(name);
                        ui.monospace(counts.created.to_string());
                        ui.monospace(counts.modified.to_string());
                        ui.monospace(counts.deleted.to_string());
                        ui.monospace(counts.total().to_string());
                        ui.end_row();
                    }
                    ui.label(RichText::new("All").strong());
                    ui.label("");
                    ui.label("");
                    ui.label("");
                    ui.monospace(RichText::new(summary.total().to_string()).strong());
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label("Upload strategy");
                egui::ComboBox::from_id_salt("upload_strategy")
                    .width(150.0)
                    .selected_text(app.services.upload.strategy.label())
                    .show_ui(ui, |ui| {
                        for strategy in [
                            UploadStrategy::SingleRequest,
                            UploadStrategy::Chunked,
                            UploadStrategy::IndividualObjects,
                        ] {
                            if ui
                                .selectable_value(
                                    &mut app.services.upload.strategy,
                                    strategy,
                                    strategy.label(),
                                )
                                .on_hover_text(strategy.description())
                                .changed()
                            {
                                app.services.upload.error = None;
                            }
                        }
                    });
                if app.services.upload.strategy == UploadStrategy::Chunked {
                    ui.label("Chunk size");
                    ui.add(
                        TextEdit::singleline(&mut app.services.upload.chunk_size)
                            .desired_width(60.0)
                            .hint_text("1000"),
                    );
                    let chunks = app.services.upload.chunk_size.trim().parse::<usize>();
                    if let Ok(size) = chunks {
                        if size > 0 {
                            let requests = summary.total().div_ceil(size.max(1));
                            ui.label(
                                RichText::new(format!("{requests} request(s)")).weak(),
                            );
                        }
                    }
                }
            });
            ui.add_space(4.0);
            ui.label("Changeset tags:");
            egui::Grid::new("upload_tags")
                .num_columns(2)
                .spacing([8.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Comment");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.upload.comment)
                            .desired_width(300.0)
                            .hint_text("What did you change?"),
                    );
                    ui.end_row();
                    ui.label("Source");
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.upload.source)
                            .desired_width(300.0)
                            .hint_text("survey, Bing, ... (optional)"),
                    );
                    ui.end_row();
                });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let can_upload = if app.services.upload.selection_only {
                    selected_changes > 0
                } else {
                    pending > 0
                };
                if ui
                    .add_enabled(
                        can_upload && app.api.has_token(),
                        Button::new(if app.services.upload.selection_only {
                            "Upload selection"
                        } else {
                            "Upload"
                        }),
                    )
                    .on_hover_text("Create a changeset and send the changes")
                    .clicked()
                {
                    app.upload_changes();
                }
                if ui.button("Cancel").clicked() {
                    app.services.upload.open = false;
                }
            });
            if !app.api.has_token() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
                        "No token: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE \
                         (ROSM_OSM_API_URL changes the server).",
                    )
                    .weak(),
                );
            }
            if let Some(error) = &app.services.upload.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new(
                    "A 409 answer opens the conflict window; the changeset stays open \
                     until every conflict is resolved.",
                )
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.services.upload.open = false;
    }
}

fn settings_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.services.settings.open {
        return;
    }
    let mut open = true;
    egui::Window::new("OSM account")
        .collapsible(false)
        .resizable(false)
        .default_width(460.0)
        .open(&mut open)
        .show(ui.ctx(), |ui| oauth_body(app, ui));
    if !open {
        app.services.settings.open = false;
    }
}

/// The whole Preferences → Server tab: authentication, proxy, the Overpass
/// endpoint and the OAuth2 account.
pub(crate) fn server_body(app: &mut RosmApp, ui: &mut egui::Ui) {
    ui.label(RichText::new("Authentication").strong());
    ui.horizontal(|ui| {
        ui.label("Method");
        ui.selectable_value(
            &mut app.services.settings.auth_method,
            "oauth2".to_owned(),
            "OAuth2",
        );
        ui.selectable_value(
            &mut app.services.settings.auth_method,
            "basic".to_owned(),
            "User name and password",
        );
    });
    if app.services.settings.auth_method.eq_ignore_ascii_case("basic") {
        egui::Grid::new("settings_basic_auth")
            .num_columns(2)
            .spacing([10.0, 4.0])
            .show(ui, |ui| {
                ui.label("User name");
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.auth_user)
                        .desired_width(260.0),
                );
                ui.end_row();
                ui.label("Password");
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.auth_password)
                        .desired_width(260.0)
                        .password(true),
                );
                ui.end_row();
            });
        ui.label(
            RichText::new(
                "Credentials are kept in the owner-only config file, one account \
                 for this installation.",
            )
            .weak()
            .size(11.5),
        );
    } else {
        ui.label(
            RichText::new("OAuth2 keeps the token below; no password is stored.")
                .weak()
                .size(11.5),
        );
    }

    ui.separator();
    ui.label(RichText::new("Overpass server").strong());
    ui.add(
        TextEdit::singleline(&mut app.services.settings.overpass_url)
            .desired_width(380.0)
            .hint_text("https://overpass-api.de/api/interpreter"),
    );
    ui.label(
        RichText::new("Overpass queries use this interpreter endpoint.")
            .weak()
            .size(11.5),
    );

    ui.separator();
    ui.label(RichText::new("Proxy").strong());
    egui::Grid::new("settings_proxy")
        .num_columns(2)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            ui.label("Host");
            ui.add(
                TextEdit::singleline(&mut app.services.settings.proxy_host)
                    .desired_width(220.0)
                    .hint_text("proxy.example.org"),
            );
            ui.end_row();
            ui.label("Port");
            ui.add(
                TextEdit::singleline(&mut app.services.settings.proxy_port)
                    .desired_width(70.0),
            );
            ui.end_row();
            ui.label("User name");
            ui.add(
                TextEdit::singleline(&mut app.services.settings.proxy_user)
                    .desired_width(220.0),
            );
            ui.end_row();
            ui.label("Password");
            ui.add(
                TextEdit::singleline(&mut app.services.settings.proxy_password)
                    .desired_width(220.0)
                    .password(true),
            );
            ui.end_row();
            ui.label("No proxy for");
            ui.add(
                TextEdit::singleline(&mut app.services.settings.proxy_noproxy)
                    .desired_width(220.0)
                    .hint_text("localhost, 127.0.0.1"),
            );
            ui.end_row();
        });
    let proxy = crate::settings::SavedSettings::from_dialog(
        &app.services.settings,
        None,
    )
    .proxy_url();
    ui.label(
        RichText::new(match proxy {
            Some(url) => format!("HTTP proxy: {url}"),
            None => "No HTTP proxy (direct connection)".to_owned(),
        })
        .weak()
        .size(11.0),
    );
    if ui.button("Clear proxy").clicked() {
        app.services.settings.proxy_host.clear();
        app.services.settings.proxy_user.clear();
        app.services.settings.proxy_password.clear();
    }

    ui.separator();
    oauth_body(app, ui);
}

/// The OAuth2/API fields, shared by the standalone account window and the
/// Preferences dialog's Server tab.
pub(crate) fn oauth_body(app: &mut RosmApp, ui: &mut egui::Ui) {
            ui.label(RichText::new("OSM API").strong());
            ui.label(format!("Endpoint: {}", app.api.config().base_url));
            ui.label(format!(
                "Token: {}",
                if app.api.has_token() {
                    "configured"
                } else {
                    "not configured"
                }
            ));
            ui.separator();
            ui.label(RichText::new("OAuth2").strong());
            ui.label(
                RichText::new(
                    "Authorize in the browser, paste the code back and exchange it; the \
                     access token then replaces the current one for this session. The \
                     refresh token renews it later.",
                )
                .weak()
                .size(11.5),
            );
            egui::Grid::new("settings_oauth")
                .num_columns(2)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    ui.label("Authorize URL");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.authorize_url)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                    ui.label("Token URL");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.token_url)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                    ui.label("Client id");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.client_id)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                    ui.label("Client secret");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.client_secret)
                            .desired_width(320.0)
                            .password(true),
                    );
                    ui.end_row();
                    ui.label("Redirect URI");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.redirect_uri)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                    ui.label("Scope");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.scope)
                            .desired_width(320.0),
                    );
                    ui.end_row();
                    ui.label("Refresh token");
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.refresh_token)
                            .desired_width(320.0)
                            .password(true),
                    );
                    ui.end_row();
                });
            if ui.button("Open authorization page").clicked() {
                app.start_oauth_authorization();
            }
            if app.services.settings.redirect.is_some() {
                ui.label(
                    RichText::new(
                        "Listening on the redirect URI for the authorization code…",
                    )
                    .weak()
                    .size(11.5),
                );
            }
            if let Some(link) = app.services.settings.authorize_link.clone() {
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("URL:").weak());
                    ui.add(
                        egui::Label::new(RichText::new(link).monospace().size(11.0)).wrap(),
                    );
                });
            }
            ui.horizontal(|ui| {
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.settings.code)
                        .desired_width(240.0)
                        .hint_text("Authorization code"),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button("Exchange code").clicked() || submitted {
                    app.exchange_oauth_code();
                }
            });
            ui.horizontal(|ui| {
                if ui.button("Refresh token").clicked() {
                    app.refresh_oauth_token();
                }
                if ui.button("Save settings").clicked() {
                    app.save_oauth_settings();
                }
            });
            if let Some(message) = &app.services.settings.message {
                ui.add_space(4.0);
                ui.label(RichText::new(message).color(ui.visuals().hyperlink_color));
            }
            if let Some(error) = &app.services.settings.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
}
