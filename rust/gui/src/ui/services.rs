//! OSM service windows: download from OSM and upload changes.

use egui::{Button, RichText, TextEdit};

use crate::app::RosmApp;
use crate::services::{
    BBoxDragMode, ConflictChoice, DownloadSize, DownloadTab, TagDiff, UploadStrategy,
    UploadTarget, bbox_drag_mode, bbox_screen_rect, move_bounds, resize_bounds, tag_summary,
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
    note_detail_window(app, ui);
    geocode_window(app, ui);
    settings_window(app, ui);
}

fn geocode_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.geocode.open {
        return;
    }
    let mut open = true;
    let mut go_to: Option<usize> = None;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "go_to_place",
        tr.t("Go to place"),
        egui::vec2(420.0, 300.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            crate::ui::rtl::horizontal(ui, |ui| {
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.geocode.query)
                        .desired_width(300.0)
                        .hint_text(tr.t("place, address or postcode")),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button(tr.t("Search")).clicked() || submitted {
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
tr.t(
                    "Place search uses Nominatim; set ROSM_NOMINATIM_URL to use a mirror.",
                ),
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
    let tr = app.shell.language;
    if !app.services.notes.open {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "notes",
        tr.t("Notes"),
        egui::vec2(460.0, 420.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                if ui
                    .button(tr.t("Download notes in view"))
                    .on_hover_text(tr.t("Fetch the OSM notes of the visible map"))
                    .clicked()
                {
                    app.download_notes();
                }
                if ui
                    .button(tr.t("Box…"))
                    .on_hover_text(tr.t("Drag a box on the map and download its notes"))
                    .clicked()
                {
                    app.start_notes_box();
                }
                ui.checkbox(&mut app.services.notes.visible, tr.t("Show on map"));
                if ui.button(tr.t("Clear")).clicked() {
                    app.services.notes.notes.clear();
                    app.services.notes.bounds = None;
                    app.services.notes.selected = None;
                    app.services.notes.detail_open = false;
                }
            });
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                ui.label(tr.t("Limit"));
                ui.add(
                    egui::DragValue::new(&mut app.services.notes.limit)
                        .range(1..=rosm_core::api::gui::NOTES_MAX_LIMIT),
                )
                .on_hover_text(tr.t("The notes API returns at most 10,000"));
                ui.label(tr.t("Closed days"));
                ui.add(egui::DragValue::new(&mut app.services.notes.closed_days).range(-1..=3650))
                    .on_hover_text(tr.t("-1 includes every closed note, 0 only open ones"));
            });
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                let hint = match app.services.notes.new_position {
                    Some((lat, lon)) => format!("{} {lat:.5}, {lon:.5}", tr.t("New note at")),
                    None => tr.t("New note at the map centre").to_owned(),
                };
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.notes.new_text)
                        .desired_width(260.0)
                        .hint_text(hint),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button(tr.t("Create note")).clicked() || submitted {
                    app.create_note_at_center();
                }
            });
            if let Some(error) = &app.services.notes.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.separator();
            if app.services.notes.notes.is_empty() {
                ui.label(RichText::new(tr.t("No notes loaded yet.")).weak());
                return;
            }
            super::docks::notes_list(app, ui, 240.0);
        });
    if !open {
        app.services.notes.open = false;
    }
}

/// The note detail window: every comment with author and date, the status and
/// id, and the comment/resolve/reopen actions.
fn note_detail_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.notes.detail_open {
        return;
    }
    let Some(note) = app.services.notes.selected_note().cloned() else {
        app.services.notes.detail_open = false;
        return;
    };
    let age = app
        .services
        .notes
        .age_label(&note, crate::services::now_secs());
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "note_detail",
        tr.tf("Note {0}", &[&note.id]),
        egui::vec2(420.0, 380.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            crate::ui::rtl::horizontal(ui, |ui| {
                let (color, state) = if note.is_open() {
                    (crate::map::NOTE_OPEN_COLOR, tr.t("open"))
                } else {
                    (crate::map::NOTE_CLOSED_COLOR, tr.t("closed"))
                };
                ui.label(RichText::new(state).color(color).strong());
                ui.label(
                    RichText::new(format!("{:.5}, {:.5} · {age}", note.lat, note.lon))
                        .weak(),
                );
            });
            if ui
                .small_button(tr.t("Reload"))
                .on_hover_text(tr.t("Fetch this note again, including new comments"))
                .clicked()
            {
                app.reload_selected_note();
            }
            ui.separator();
            egui::ScrollArea::vertical()
                .id_salt("note_detail_comments")
                .max_height(260.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (index, comment) in note.comments.iter().enumerate() {
                        let who = comment
                            .user
                            .clone()
                            .unwrap_or_else(|| tr.t("anonymous").to_owned());
                        let when = comment.timestamp.as_deref().unwrap_or("");
                        ui.label(RichText::new(format!("{who} · {when}")).strong().size(12.0));
                        ui.label(
                            RichText::new(format!("[{}]", comment.action))
                                .weak()
                                .size(11.0),
                        );
                        ui.label(&comment.text);
                        if index + 1 < note.comments.len() {
                            ui.separator();
                        }
                    }
                });
            ui.separator();
            ui.add(
                TextEdit::multiline(&mut app.services.notes.comment_text)
                    .desired_width(f32::INFINITY)
                    .desired_rows(2)
                    .hint_text(tr.t("Comment or resolution text")),
            );
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                if ui
                    .button(tr.t("Comment"))
                    .on_hover_text(tr.t("Add the text as a comment"))
                    .clicked()
                {
                    app.comment_selected_note();
                }
                if note.is_open() {
                    if ui
                        .button(tr.t("Resolve"))
                        .on_hover_text(tr.t("Close the note as resolved"))
                        .clicked()
                    {
                        app.close_selected_note();
                    }
                } else if ui
                    .button(tr.t("Reopen"))
                    .on_hover_text(tr.t("Reopen the closed note"))
                    .clicked()
                {
                    app.reopen_selected_note();
                }
            });
            ui.label(
                RichText::new(tr.t(
                    "Creating, commenting, closing and reopening need an OSM token \
                     (ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE).",
                ))
                .weak()
                .size(11.5),
            );
        });
    if !open {
        app.services.notes.detail_open = false;
    }
}

pub(crate) fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        text.to_owned()
    } else {
        format!("{}…", text.chars().take(max).collect::<String>())
    }
}

fn close_changeset_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.close_changeset.open {
        return;
    }
    let mut open = true;
    let mut close = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "close_changeset",
        tr.t("Close changeset"),
        egui::vec2(420.0, 300.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(
tr.t(
                    "Close an open changeset so its changes are visible to everyone.",
                ),
                )
                .weak(),
            );
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(tr.t("Changeset"));
                let response = ui.add(
                    TextEdit::singleline(&mut app.services.close_changeset.id_input)
                        .desired_width(110.0)
                        .hint_text(tr.t("id")),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button(tr.t("Load")).clicked() || submitted {
                    app.load_close_changeset();
                }
                if ui
                    .add_enabled(
                        app.api.has_token(),
                        Button::new(tr.t("Close")),
                    )
                    .on_hover_text(tr.t("POST /changeset/{id}/close"))
                    .clicked()
                {
                    close = true;
                }
            });
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.close_changeset.user)
                        .desired_width(140.0)
                        .hint_text(tr.t("user")),
                );
                if ui.button(tr.t("Find open changesets")).clicked() {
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
                crate::ui::rtl::horizontal(ui, |ui| {
                    ui.label(RichText::new(format!("Changeset {}", info.id)).strong());
                    ui.label(
                        RichText::new(if info.open { "open" } else { "closed" }).weak(),
                    );
                    if let Some(user) = &info.user {
                        ui.label(RichText::new(format!("{} {user}", tr.t("by"))).weak());
                    }
                });
                if let Some(count) = info.changes_count {
                    ui.label(format!("{count} {}", tr.t("primitive(s) changed")));
                }
                if let Some(created) = &info.created_at {
                    ui.label(RichText::new(format!("{} {created}", tr.t("Created"))).weak());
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
                    ui.label(RichText::new(tr.t("This changeset is already closed.")).weak());
                }
            }
            if !app.api.has_token() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
tr.t(
                        "Closing a changeset needs a token: set ROSM_OSM_TOKEN or \
                         use the OAuth flow in Preferences -> Server.",
                ),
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
    let tr = app.shell.language;
    if !app.services.changesets.open {
        return;
    }
    let mut open = true;
    let mut remove_tag: Option<String> = None;
    let mut save_tag = false;
    let mut ask_close = false;
    let mut open_browser = false;
    let mut download_layer = false;
    let mut merge_contents = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "changeset_manager",
        tr.t("Changeset manager"),
        egui::vec2(520.0, 460.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                ui.label(tr.t("Changeset"));
                let response = ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.id_input)
                        .desired_width(110.0)
                        .hint_text(tr.t("id")),
                );
                let submitted =
                    response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
                if ui.button(tr.t("Load")).clicked() || submitted {
                    app.load_changeset();
                }
            });
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_user)
                        .desired_width(120.0)
                        .hint_text(tr.t("user")),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_uid)
                        .desired_width(64.0)
                        .hint_text(tr.t("uid")),
                );
                ui.checkbox(&mut app.services.changesets.search_open_only, tr.t("open only"));
                ui.checkbox(&mut app.services.changesets.search_closed_only, tr.t("closed only"));
                ui.checkbox(&mut app.services.changesets.search_in_view, tr.t("in view"));
                if ui.button(tr.t("Search")).clicked() {
                    app.find_changesets();
                }
                if ui
                    .button(tr.t("Mine"))
                    .on_hover_text(tr.t("Search the changesets of the configured OSM user"))
                    .clicked()
                {
                    app.find_my_changesets();
                }
            });
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                ui.label(RichText::new(tr.t("from")).weak());
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_date_from)
                        .desired_width(92.0)
                        .hint_text(tr.t("YYYY-MM-DD")),
                );
                ui.label(RichText::new(tr.t("to")).weak());
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_date_to)
                        .desired_width(92.0)
                        .hint_text(tr.t("YYYY-MM-DD")),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut app.services.changesets.search_url)
                        .desired_width(170.0)
                        .hint_text(tr.t("changeset URL")),
                );
                if ui.button(tr.t("Load URL")).clicked() {
                    app.load_changeset_from_url();
                }
            });
            if let Some(error) = &app.services.changesets.error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            if !app.services.changesets.results.is_empty() {
                let mut load = None;
                let page: Vec<rosm_core::api::Changeset> =
                    app.services.changesets.page_slice().to_vec();
                let current_page = app.services.changesets.current_page();
                let page_count = app.services.changesets.page_count();
                let total = app.services.changesets.results.len();
                let per_page = app.services.changesets.per_page();
                egui::CollapsingHeader::new(format!(
                    "Search results ({total})"
                ))
                .default_open(true)
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("changeset_results")
                        .max_height(180.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for changeset in &page {
                                if ui
                                    .selectable_label(
                                        false,
                                        crate::services::changeset_label(changeset),
                                    )
                                    .clicked()
                                {
                                    load = Some(changeset.id);
                                }
                            }
                        });
                    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                        if ui
                            .add_enabled(current_page > 0, egui::Button::new("<"))
                            .on_hover_text(tr.t("Previous page"))
                            .clicked()
                        {
                            app.services.changesets.previous_page();
                        }
                        let first = current_page * per_page + 1;
                        let last = (first + page.len() - 1).min(total);
                        ui.label(
                            RichText::new(tr.tf(
                                "page {0} of {1} ({2}-{3} of {4})",
                                &[
                                    &(current_page + 1),
                                    &page_count,
                                    &first,
                                    &last,
                                    &total,
                                ],
                            ))
                            .weak(),
                        );
                        if ui
                            .add_enabled(current_page + 1 < page_count, egui::Button::new(">"))
                            .on_hover_text(tr.t("Next page"))
                            .clicked()
                        {
                            app.services.changesets.next_page();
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
                crate::ui::rtl::horizontal(ui, |ui| {
                    ui.label(RichText::new(format!("Changeset {}", info.id)).strong());
                    ui.label(
                        RichText::new(if info.open { "open" } else { "closed" }).weak(),
                    );
                    if let Some(user) = &info.user {
                        ui.label(RichText::new(format!("{} {user}", tr.t("by"))).weak());
                    }
                });
                if let Some(created) = &info.created_at {
                    ui.label(RichText::new(format!("{} {created}", tr.t("Created"))).weak());
                }
                if let Some(closed) = &info.closed_at {
                    ui.label(RichText::new(format!("{} {closed}", tr.t("Closed"))).weak());
                }
                if let Some(bounds) = info.bounds {
                    ui.label(
                        RichText::new(format!(
                            "{:.5}, {:.5} – {:.5}, {:.5}",
                            bounds.min_lat, bounds.min_lon, bounds.max_lat, bounds.max_lon
                        ))
                        .weak(),
                    );
                }
                if let Some(count) = info.changes_count {
                    ui.label(format!("{count} {}", tr.t("primitive(s) changed")));
                }
                if info.tags.is_empty() {
                    ui.label(RichText::new(tr.t("No tags")).weak());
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
                                    .small_button(tr.t("×"))
                                    .on_hover_text(tr.t("Remove this tag"))
                                    .clicked()
                                {
                                    remove_tag = Some(key.clone());
                                }
                                ui.end_row();
                            }
                        });
                }
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.changesets.tag_key)
                            .desired_width(120.0)
                            .hint_text(tr.t("key")),
                    );
                    ui.add(
                        egui::TextEdit::singleline(&mut app.services.changesets.tag_value)
                            .desired_width(150.0)
                            .hint_text(tr.t("value (empty removes)")),
                    );
                    if ui.button(tr.t("Set tag")).clicked() {
                        save_tag = true;
                    }
                    if ui
                        .button(tr.t("Open in browser"))
                        .on_hover_text(tr.t("Open this changeset on osm.org"))
                        .clicked()
                    {
                        open_browser = true;
                    }
                    if info.open && ui.button(tr.t("Close changeset")).clicked() {
                        ask_close = true;
                    }
                });
                if !info.comments.is_empty() {
                    ui.separator();
                    ui.label(RichText::new(tr.t("Discussion")).strong());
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
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    ui.label(format!("{total} {}", tr.t("primitive(s) in the changeset")));
                    if ui
                        .small_button(tr.t("Merge into data"))
                        .on_hover_text(tr.t(
                            "Add the changeset's primitives to the edited data as one undoable step",
                        ))
                        .clicked()
                    {
                        merge_contents = true;
                    }
                    if ui
                        .small_button(tr.t("Download into a layer"))
                        .on_hover_text(tr.t("Add the changeset's objects as a new data layer"))
                        .clicked()
                    {
                        download_layer = true;
                    }
                });
                egui::CollapsingHeader::new(format!(
                    "{} ({total} {})",
                    tr.t("Uploaded contents"),
                    tr.t("primitives")
                ))
                .default_open(true)
                .show(ui, |ui| {
                    let mut clicked = None;
                    egui::ScrollArea::vertical()
                        .id_salt("changeset_contents")
                        .max_height(260.0)
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            let mut group = |ui: &mut egui::Ui,
                                             title: &str,
                                             entries: Vec<(crate::osm::PrimitiveRef, String)>| {
                                if entries.is_empty() {
                                    return;
                                }
                                egui::CollapsingHeader::new(format!(
                                    "{title} ({})",
                                    entries.len()
                                ))
                                .default_open(true)
                                .show(ui, |ui| {
                                    for (primitive, label) in entries {
                                        let live = crate::osm::is_live(
                                            &app.editor.data,
                                            primitive,
                                        );
                                        let response = ui.add_enabled(
                                            live,
                                            egui::Button::selectable(false, label),
                                        );
                                        let response = if live {
                                            response.on_hover_text(tr.t(
                                                "Select and zoom to this object",
                                            ))
                                        } else {
                                            response.on_disabled_hover_text(tr.t(
                                                "Not in the edited data: merge the changeset or download it into a layer first",
                                            ))
                                        };
                                        if response.clicked() {
                                            clicked = Some(primitive);
                                        }
                                    }
                                });
                            };
                            let nodes = contents
                                .nodes
                                .values()
                                .map(|node| {
                                    (
                                        crate::osm::PrimitiveRef::Node(node.id),
                                        format!(
                                            "node {}  {:.7}, {:.7}  {}",
                                            node.id,
                                            node.lat,
                                            node.lon,
                                            tag_summary(&node.tags, 4)
                                        ),
                                    )
                                })
                                .collect();
                            group(ui, tr.t("Nodes"), nodes);
                            let ways = contents
                                .ways
                                .values()
                                .map(|way| {
                                    (
                                        crate::osm::PrimitiveRef::Way(way.id),
                                        format!(
                                            "{} {}  {} {}  {}",
                                            tr.t("way"),
                                            way.id,
                                            way.nodes.len(),
                                            tr.t("nodes"),
                                            tag_summary(&way.tags, 4)
                                        ),
                                    )
                                })
                                .collect();
                            group(ui, tr.t("Ways"), ways);
                            let relations = contents
                                .relations
                                .values()
                                .map(|relation| {
                                    (
                                        crate::osm::PrimitiveRef::Relation(relation.id),
                                        format!(
                                            "relation {}  {} {}  {}",
                                            relation.id,
                                            relation.members.len(),
                                            tr.t("members"),
                                            tag_summary(&relation.tags, 4)
                                        ),
                                    )
                                })
                                .collect();
                            group(ui, tr.t("Relations"), relations);
                        });
                    if let Some(primitive) = clicked {
                        if app.select_primitive(primitive) {
                            app.fit_primitives(&[primitive]);
                        }
                    }
                });
            }
            ui.separator();
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.changesets.comment)
                        .desired_width(260.0)
                        .hint_text(tr.t("Comment on this changeset")),
                );
                if ui.button(tr.t("Comment")).clicked() {
                    app.comment_changeset();
                }
            });
            ui.label(
                RichText::new(tr.t("Commenting needs an OSM token (ROSM_OSM_TOKEN or OAuth in settings)."))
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
    if ask_close {
        app.request_close_changeset();
    }
    if open_browser {
        app.open_changeset_in_browser();
    }
    if download_layer {
        app.download_changeset_into_layer();
    }
    if merge_contents {
        app.merge_changeset_contents();
    }
    close_changeset_confirmation(app, ui);
}

/// The "really close this changeset?" confirmation, showing its size.
fn close_changeset_confirmation(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.changesets.confirm_close {
        return;
    }
    let info = app.services.changesets.info.clone();
    let size = info
        .as_ref()
        .and_then(|info| info.changes_count)
        .or_else(|| {
            app.services.changesets.contents.as_ref().map(|contents| {
                (contents.nodes.len() + contents.ways.len() + contents.relations.len()) as u64
            })
        });
    let mut confirm = false;
    let mut cancel = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "close_changeset_confirm",
        tr.t("Close changeset?"),
        egui::vec2(400.0, 200.0),
    )
    .resizable(false)
    .show(ui.ctx(), |ui| {
            let id = info.as_ref().map(|info| info.id).unwrap_or_default();
            let message = match size {
                Some(size) => tr.tf(
                    "Close changeset {0} with {1} changed primitive(s)? This cannot be undone.",
                    &[&id, &size],
                ),
                None => tr.tf(
                    "Close changeset {0}? This cannot be undone.",
                    &[&id],
                ),
            };
            ui.label(message);
            ui.add_space(4.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Close changeset")).clicked() {
                    confirm = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
    if confirm {
        app.confirm_close_changeset();
    } else if cancel {
        app.services.changesets.confirm_close = false;
    }
}

fn conflict_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.conflicts.open {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "resolve_conflicts",
        tr.t("Resolve upload conflicts"),
        egui::vec2(780.0, 520.0),
    )
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            let total = app.services.conflicts.items.len();
            let unresolved = app.services.conflicts.unresolved();
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{total} {}, {unresolved} {}",
                        tr.t("conflict(s)"),
                        tr.t("unresolved")
                    ))
                    .strong(),
                );
                let mut only_unresolved = app.services.conflicts.show_unresolved_only;
                if ui
                    .checkbox(&mut only_unresolved, tr.t("Only unresolved"))
                    .changed()
                {
                    app.services.conflicts.show_unresolved_only = only_unresolved;
                }
                ui.separator();
                if ui.button(format!("< {}", tr.t("Previous"))).clicked() {
                    app.previous_conflict();
                }
                if ui.button(format!("{} >", tr.t("Next"))).clicked() {
                    app.next_conflict();
                }
                ui.separator();
                ui.label(RichText::new(format!("{}:", tr.t("Set all"))).weak());
                for option in [
                    ConflictChoice::KeepMine,
                    ConflictChoice::KeepTheirs,
                    ConflictChoice::UseMerged,
                ] {
                    if ui.small_button(tr.t(option.label())).clicked() {
                        app.choose_all_conflicts(option);
                    }
                }
            });
            if let Some(changeset) = app.services.conflicts.changeset {
                ui.label(
                    RichText::new(format!(
                        "{} {changeset} {}",
                        tr.t("Changeset"),
                        tr.t("stays open for the retry.")
                    ))
                    .weak(),
                );
            }
            ui.separator();
            let visible = app.services.conflicts.visible_indices();
            if visible.is_empty() {
                ui.label(RichText::new(tr.t("No conflict matches the filter.")).weak());
            } else {
                if !visible.contains(&app.services.conflicts.current) {
                    app.services.conflicts.current = visible[0];
                }
                let index = app.services.conflicts.current;
                conflict_item_panel(app, ui, index, tr);
            }
            ui.separator();
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                let all_resolved = app.services.conflicts.all_resolved();
                let retry = ui
                    .add_enabled(all_resolved, Button::new(tr.t("Retry upload")))
                    .on_disabled_hover_text(tr.t("Resolve every conflict first"));
                if retry.clicked() {
                    app.resolve_conflicts();
                }
                if ui.button(tr.t("Close")).clicked() {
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

/// The merge panes of one conflict: my version, the server's and the merged
/// result, with tag-level highlighting and per-field decisions.
fn conflict_item_panel(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    index: usize,
    tr: crate::i18n::Language,
) {
    const MINE_COLOR: egui::Color32 = egui::Color32::from_rgb(90, 170, 90);
    const THEIRS_COLOR: egui::Color32 = egui::Color32::from_rgb(80, 140, 220);
    const CHANGED_COLOR: egui::Color32 = egui::Color32::from_rgb(220, 140, 40);

    let item = app.services.conflicts.items[index].clone();
    let rows = app.conflict_tag_table(index);
    let tag_choices: Vec<ConflictChoice> = rows
        .iter()
        .map(|row| app.services.conflicts.items[index].tag_choice(&row.key))
        .collect();
    let merged_values: Vec<Option<String>> = rows
        .iter()
        .map(|row| app.conflict_merged_tag(index, &row.key))
        .collect();
    let geometry = app.conflict_geometry(index);
    let geometry_choice = app.services.conflicts.items[index].geometry_choice();
    let membership = app.conflict_membership(index);
    let members = app.conflict_members(index);
    let member_choices: Vec<ConflictChoice> = members
        .iter()
        .map(|(member, _, _)| app.services.conflicts.items[index].member_choice(*member))
        .collect();
    let shown_default = item.choice.unwrap_or(ConflictChoice::UseMerged);

    let mut new_choice = None;
    let mut new_tag = None;
    let mut new_geometry = None;
    let mut new_member = None;
    let mut apply = None;

    egui::Frame::group(ui.style()).show(ui, |ui| {
        crate::ui::rtl::horizontal(ui, |ui| {
            let primitive_label = super::presets::preset_display_name(
                &app.editor.data,
                &app.presets,
                item.primitive,
                tr,
            )
            .unwrap_or_else(|| item.primitive.label());
            ui.label(RichText::new(primitive_label).strong());
            ui.label(RichText::new(item.kind.label()).weak());
            if item.resolved {
                ui.label(RichText::new(format!("OK {}", tr.t("resolved"))).color(MINE_COLOR));
            }
            ui.label(
                RichText::new(format!(
                    "{} v{} / {} v{}",
                    tr.t("mine"),
                    item.my_version,
                    tr.t("server"),
                    item.server_version
                ))
                .weak(),
            );
        });
        ui.label(
            RichText::new(format!("{}: {}", tr.t("Server"), item.server_summary())).weak(),
        );
        if item.mine.is_none() {
            ui.label(RichText::new(format!("{}: {}", tr.t("Mine"), item.mine_summary())).weak());
        }
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(RichText::new(format!("{}:", tr.t("Default"))).weak());
            for option in [
                ConflictChoice::KeepMine,
                ConflictChoice::KeepTheirs,
                ConflictChoice::UseMerged,
            ] {
                if ui
                    .radio(shown_default == option, tr.t(option.label()))
                    .on_hover_text(match option {
                        ConflictChoice::UseMerged => {
                            tr.t("Merge the two versions with JOSM's rules")
                        }
                        _ => tr.t(option.label()),
                    })
                    .clicked()
                {
                    new_choice = Some(option);
                }
            }
        });
        if !rows.is_empty() {
            egui::Grid::new(("conflict_tags", index))
                .num_columns(5)
                .spacing([10.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    ui.label(RichText::new(tr.t("Tag")).strong());
                    ui.label(RichText::new(tr.t("Mine")).strong());
                    ui.label(RichText::new(tr.t("Server")).strong());
                    ui.label(RichText::new(tr.t("Merged")).strong());
                    ui.label(RichText::new(tr.t("Keep")).strong());
                    ui.end_row();
                    for (row_index, row) in rows.iter().enumerate() {
                        let color = match row.diff {
                            TagDiff::Same => None,
                            TagDiff::MineOnly => Some(MINE_COLOR),
                            TagDiff::TheirOnly => Some(THEIRS_COLOR),
                            TagDiff::Changed => Some(CHANGED_COLOR),
                        };
                        let cell = |value: Option<&str>| match color {
                            Some(color) => RichText::new(value.unwrap_or("-")).color(color),
                            None => RichText::new(value.unwrap_or("-")),
                        };
                        ui.label(&row.key).on_hover_text(row.diff.label());
                        ui.label(cell(row.mine.as_deref()));
                        ui.label(cell(row.theirs.as_deref()));
                        ui.label(cell(merged_values.get(row_index).and_then(|value| value.as_deref())));
                        if !row.needs_decision() {
                            ui.label("");
                        } else {
                            crate::ui::rtl::horizontal(ui, |ui| {
                                for option in
                                    [ConflictChoice::KeepMine, ConflictChoice::KeepTheirs]
                                {
                                    if ui
                                        .radio(tag_choices[row_index] == option, "")
                                        .on_hover_text(option.label())
                                        .clicked()
                                    {
                                        new_tag = Some((row.key.clone(), option));
                                    }
                                }
                            });
                        }
                        ui.end_row();
                    }
                });
        }
        if let Some((mine, theirs)) = &geometry {
            crate::ui::rtl::horizontal(ui, |ui| {
                let label = match item.primitive {
                    crate::osm::PrimitiveRef::Node(_) => "Position",
                    crate::osm::PrimitiveRef::Way(_) => "Nodes",
                    crate::osm::PrimitiveRef::Relation(_) => "Members",
                };
                ui.label(RichText::new(format!("{label}:")).weak());
                ui.label(mine);
                ui.label(RichText::new("->").weak());
                ui.label(theirs);
                for option in [ConflictChoice::KeepMine, ConflictChoice::KeepTheirs] {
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
        if let Some(membership) = &membership {
            ui.label(
                RichText::new(format!(
                    "{}: {}",
                    tr.t("Merged membership"),
                    membership.summary()
                ))
                .weak(),
            );
        }
        if members.iter().any(|(_, mine, theirs)| mine != theirs) {
            egui::Grid::new(("conflict_members", index))
                .num_columns(4)
                .spacing([8.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    ui.label(RichText::new(tr.t("Member")).strong());
                    ui.label(RichText::new(tr.t("Mine")).strong());
                    ui.label(RichText::new(tr.t("Server")).strong());
                    ui.label(RichText::new(tr.t("Keep")).strong());
                    ui.end_row();
                    for (row, (member, mine, theirs)) in members.iter().enumerate() {
                        ui.label(format!("#{member}"));
                        ui.label(mine.as_deref().unwrap_or("-"));
                        ui.label(theirs.as_deref().unwrap_or("-"));
                        if mine == theirs {
                            ui.label("");
                        } else {
                            crate::ui::rtl::horizontal(ui, |ui| {
                                for option in
                                    [ConflictChoice::KeepMine, ConflictChoice::KeepTheirs]
                                {
                                    if ui
                                        .radio(member_choices[row] == option, "")
                                        .on_hover_text(option.label())
                                        .clicked()
                                    {
                                        new_member = Some((*member, option));
                                    }
                                }
                            });
                        }
                        ui.end_row();
                    }
                });
        }
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            for option in [
                ConflictChoice::KeepMine,
                ConflictChoice::KeepTheirs,
                ConflictChoice::UseMerged,
            ] {
                if ui
                    .add_enabled(!item.resolved, Button::new(tr.t(option.label())))
                    .clicked()
                {
                    apply = Some((option, false));
                }
            }
        });
        if !item.resolved && item.choice.is_some() {
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(
                    RichText::new(format!(
                        "{} ({}):",
                        tr.t("Apply to all identical cases"),
                        item.kind.case()
                    ))
                    .weak(),
                );
                for option in [
                    ConflictChoice::KeepMine,
                    ConflictChoice::KeepTheirs,
                    ConflictChoice::UseMerged,
                ] {
                    if ui.small_button(tr.t(option.label())).clicked() {
                        apply = Some((option, true));
                    }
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
    if let Some((choice, all)) = apply {
        if all {
            app.apply_to_all_identical(index, choice);
        } else {
            match app.apply_conflict_choice(index, choice) {
                Ok(()) => app.next_conflict(),
                Err(error) => {
                    app.services.conflicts.error =
                        Some(format!("{}: {error}", item.primitive.label()));
                }
            }
        }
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
    let tr = app.shell.language;
    if !app.services.download_along.open {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "download_along_way",
        tr.t("Download along way"),
        egui::vec2(420.0, 240.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(
                RichText::new(
tr.t(
                    "Download the area covered by the selected ways, buffered on \
                     both sides. The result is merged into the active layer.",
                ),
                )
                .weak()
                .size(11.5),
            );
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(tr.t("Distance"));
                ui.add(
                    TextEdit::singleline(&mut app.services.download_along.distance)
                        .desired_width(70.0)
                        .hint_text(tr.t("100")),
                );
                ui.label(tr.t("metres"));
            });
            if let Some(error) = &app.services.download_along.error {
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            ui.separator();
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui
                    .add_enabled(app.api.has_token(), Button::new(tr.t("Download")))
                    .on_hover_text(tr.t("Fetch the buffered area from the OSM API"))
                    .clicked()
                {
                    app.download_along_ways();
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.services.download_along.open = false;
                }
            });
            if !app.api.has_token() {
                ui.label(
                    RichText::new(tr.t("A token is required to download from OSM.")).weak(),
                );
            }
        });
    if !open {
        app.services.download_along.open = false;
    }
}

fn download_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.download.open {
        return;
    }
    // The active layer's downloaded extent masks the overview map: everything
    // outside it is shaded, the downloaded areas stay clear.
    let active_extent: Vec<rosm_core::model::Bounds> = app
        .data_layers
        .items
        .get(app.data_layers.active)
        .map(|layer| layer.extent.areas().to_vec())
        .unwrap_or_default();
    let mut actions = DownloadActions::default();
    let id = egui::Id::unique("download_from_osm");
    let area = egui::Modal::default_area(id).fade_in(false);
    egui::Modal::new(id).area(area).show(ui.ctx(), |ui| {
        ui.set_min_width(560.0);
        ui.heading(tr.t("Download from OSM"));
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

        crate::ui::rtl::horizontal(ui, |ui| {
            for tab in [
                DownloadTab::SlippyMap,
                DownloadTab::Places,
                DownloadTab::Coordinates,
            ] {
                ui.selectable_value(&mut dialog.tab, tab, tr.t(tab.label()));
            }
        });
        ui.separator();

        match dialog.tab {
            DownloadTab::SlippyMap => slippy_map_tab(dialog, ui, tr, &active_extent),
            DownloadTab::Places => places_tab(dialog, ui, tr, &mut actions),
            DownloadTab::Coordinates => coordinates_tab(dialog, ui, tr, &mut actions),
        }

        ui.separator();
        let size = DownloadSize::of(dialog.selection);
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(RichText::new(size.summary()).monospace());
            if size.is_too_large() {
                ui.label(RichText::new(tr.t("too large")).color(ui.visuals().error_fg_color));
            }
        });
        if let Some(warning) = size.warning() {
            ui.label(RichText::new(warning).color(ui.visuals().error_fg_color));
        }

        ui.add_space(4.0);
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.checkbox(&mut dialog.new_layer, tr.t("Download to new layer"))
                .on_hover_text(tr.t(
                    "Create a new OSM data layer for the download instead of merging \
                 into the active one",
                ));
        });

        ui.add_space(4.0);
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui
                .button(tr.t("Use current view"))
                .on_hover_text(tr.t("Fill the box from the visible map"))
                .clicked()
            {
                actions.use_view = true;
            }
            let label = if size.is_too_large() {
                tr.t("Download anyway")
            } else {
                tr.t("Download")
            };
            if ui.button(label).clicked() {
                actions.download = true;
            }
            if ui.button(tr.t("Cancel")).clicked() {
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
tr.t(
                "Drag to pan (right-drag pans too) and use the wheel to zoom. \
                 Shift+drag draws a new box, drag a corner to resize it and \
                 Alt+drag inside the box to move it. A successful download \
                 frames the downloaded area.",
                ),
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

/// The parts of the download overview map that the extent mask shades:
/// everything outside the union of the active layer's downloaded areas.
fn extent_mask_bands(rect: egui::Rect, areas: &[egui::Rect]) -> Vec<egui::Rect> {
    crate::map::outside_union_bands(rect, areas)
}

/// Tab (a): the OSM tile map with the draggable/resizable bbox.
fn slippy_map_tab(
    dialog: &mut crate::services::DownloadDialog,
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
    active_extent: &[rosm_core::model::Bounds],
) {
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
    // Shade what lies outside the active layer's downloaded extent, leaving
    // the union of its areas fully transparent so the map shows through.
    if !active_extent.is_empty() {
        let areas: Vec<egui::Rect> = active_extent
            .iter()
            .map(|bounds| {
                let first = dialog.map.screen_pos(rect, bounds.min_lat, bounds.min_lon);
                let second = dialog.map.screen_pos(rect, bounds.max_lat, bounds.max_lon);
                egui::Rect::from_two_pos(first, second)
            })
            .collect();
        let shade = egui::Color32::from_black_alpha(90);
        for band in extent_mask_bands(rect, &areas) {
            painter.rect_filled(band, 0.0, shade);
        }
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
            secondary: input.pointer.secondary_down(),
        });
        let mode = bbox_drag_mode(&dialog.map, rect, dialog.selection, pos, 10.0, modifiers);
        let (lat, lon) = dialog.map.lat_lon_at(rect, pos);
        if mode == BBoxDragMode::NewSelection {
            // Clicking outside the box deletes it before the new drag starts.
            dialog.set_bounds(crate::services::drag_bounds(lat, lon, lat, lon));
        }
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

    // The selected bounding box. Its edges stay resizable; no corner handles.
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

    ui.add_space(2.0);
    ui.label(
        RichText::new(
tr.t(
            "Preselected from the current view; drag outside the box to draw a new one, \
             drag the box to move it, its edge to resize it, Alt-drag to pan.",
                ),
        )
        .weak()
        .size(11.5),
    );
}

/// Tab (b): a Nominatim place search and a radius that becomes the bbox.
fn places_tab(
    dialog: &mut crate::services::DownloadDialog,
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
    actions: &mut DownloadActions,
) {
    crate::ui::rtl::horizontal(ui, |ui| {
        let response = ui.add(
            egui::TextEdit::singleline(&mut dialog.place_query)
                .desired_width(400.0)
                .hint_text(tr.t("city, address or postcode")),
        );
        let submitted =
            response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if ui.button(tr.t("Search")).clicked() || submitted {
            actions.search_places = true;
        }
    });
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Area size:"));
        ui.add(egui::TextEdit::singleline(&mut dialog.place_radius_km).desired_width(60.0));
        ui.label(tr.t("km around the place"));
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
tr.t(
                "Search a place, pick it in the list, then set how much area around it \
                 to download.",
                ),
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
        RichText::new(tr.t("Place search uses Nominatim; set ROSM_NOMINATIM_URL to use a mirror."))
            .weak()
            .size(11.5),
    );
}

/// Tab (c): direct min/max fields and a primitive id.
fn coordinates_tab(
    dialog: &mut crate::services::DownloadDialog,
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
    actions: &mut DownloadActions,
) {
    ui.label(tr.t("Bounding box to download (degrees):"));
    egui::Grid::new("download_bbox")
        .num_columns(4)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            ui.label(tr.t("Min lat"));
            ui.add(egui::TextEdit::singleline(&mut dialog.min_lat).desired_width(120.0));
            ui.label(tr.t("Min lon"));
            ui.add(egui::TextEdit::singleline(&mut dialog.min_lon).desired_width(120.0));
            ui.end_row();
            ui.label(tr.t("Max lat"));
            ui.add(egui::TextEdit::singleline(&mut dialog.max_lat).desired_width(120.0));
            ui.label(tr.t("Max lon"));
            ui.add(egui::TextEdit::singleline(&mut dialog.max_lon).desired_width(120.0));
            ui.end_row();
        });
    crate::ui::rtl::horizontal(ui, |ui| {
        if ui.button(tr.t("Use current view")).clicked() {
            actions.use_view = true;
        }
        ui.label(
            RichText::new(tr.t("The Download button below fetches this box."))
                .weak()
                .size(11.5),
        );
    });

    ui.add_space(6.0);
    ui.separator();
    ui.label(tr.t("Download one object by id:"));
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.add(
            egui::TextEdit::singleline(&mut dialog.object_id)
                .desired_width(220.0)
                .hint_text(tr.t("node 123, way 456 or relation 789")),
        );
        if ui.button(tr.t("Download object")).clicked() {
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
                RichText::new(tr.t("Bare ids are nodes; add a type for ways and relations."))
                    .weak()
                    .size(11.5),
            );
        }
    }
}

fn upload_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.services.upload.open {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "upload_changes",
        tr.t("Upload changes"),
        egui::vec2(460.0, 360.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            let pending = app.pending_upload_count();
            let selected_changes = app.selection_upload_count();
            let summary = app.upload_summary();
            ui.label(format!(
                "{pending} {}",
                tr.t("primitive(s) changed since the last upload.")
            ));
            ui.checkbox(
                &mut app.services.upload.selection_only,
                format!(
                    "{} ({selected_changes} {})",
                    tr.t("Upload selection only"),
                    tr.t("selected change(s)")
                ),
            )
            .on_hover_text(tr.t(
                "Send only the selected primitives and the members they reference",
            ));
            ui.add_space(4.0);
            ui.label(RichText::new(tr.t("Objects to upload")).strong());
            egui::Grid::new("upload_summary")
                .num_columns(5)
                .spacing([12.0, 3.0])
                .striped(true)
                .show(ui, |ui| {
                    for heading in ["", "Created", "Modified", "Deleted", "Total"] {
                        ui.label(RichText::new(tr.t(heading)).strong());
                    }
                    ui.end_row();
                    for (name, counts) in [
                        ("Nodes", summary.nodes),
                        ("Ways", summary.ways),
                        ("Relations", summary.relations),
                    ] {
                        ui.label(tr.t(name));
                        ui.monospace(counts.created.to_string());
                        ui.monospace(counts.modified.to_string());
                        ui.monospace(counts.deleted.to_string());
                        ui.monospace(counts.total().to_string());
                        ui.end_row();
                    }
                    ui.label(RichText::new(tr.t("All")).strong());
                    ui.label("");
                    ui.label("");
                    ui.label("");
                    ui.monospace(RichText::new(summary.total().to_string()).strong());
                    ui.end_row();
                });
            ui.add_space(4.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.label(tr.t("Upload strategy"));
                egui::ComboBox::from_id_salt("upload_strategy")
                    .width(150.0)
                    .selected_text(tr.t(app.services.upload.strategy.label()))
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
                                    tr.t(strategy.label()),
                                )
                                .on_hover_text(tr.t(strategy.description()))
                                .changed()
                            {
                                app.services.upload.error = None;
                            }
                        }
                    });
                if app.services.upload.strategy == UploadStrategy::Chunked {
                    ui.label(tr.t("Chunk size"));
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
            ui.label(RichText::new(tr.t("Upload into")).strong());
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.radio_value(
                    &mut app.services.upload.target,
                    UploadTarget::New,
                    tr.t("New changeset"),
                );
                ui.radio_value(
                    &mut app.services.upload.target,
                    UploadTarget::Existing,
                    tr.t("Existing open changeset"),
                );
            });
            if app.services.upload.target.is_existing() {
                crate::ui::rtl::horizontal(ui, |ui| {
                    let candidates = app.services.upload.open_changesets.clone();
                    if !candidates.is_empty() {
                        let selected = candidates
                            .iter()
                            .find(|changeset| {
                                changeset.id.to_string()
                                    == app.services.upload.existing_id.trim()
                            })
                            .map(|changeset| {
                                format!(
                                    "#{} {}",
                                    changeset.id,
                                    changeset.tag("comment").unwrap_or("")
                                )
                            })
                            .unwrap_or_else(|| tr.t("pick one").to_owned());
                        egui::ComboBox::from_id_salt("upload_existing_changeset")
                            .selected_text(selected)
                            .width(240.0)
                            .show_ui(ui, |ui| {
                                for changeset in &candidates {
                                    let label = format!(
                                        "#{} {} {}",
                                        changeset.id,
                                        changeset.user.as_deref().unwrap_or(""),
                                        changeset.tag("comment").unwrap_or("")
                                    );
                                    if ui
                                        .selectable_label(
                                            app.services.upload.existing_id.trim()
                                                == changeset.id.to_string(),
                                            label,
                                        )
                                        .clicked()
                                    {
                                        app.services.upload.existing_id =
                                            changeset.id.to_string();
                                    }
                                }
                            });
                    }
                    ui.label(tr.t("Changeset"));
                    ui.add(
                        TextEdit::singleline(&mut app.services.upload.existing_id)
                            .desired_width(90.0)
                            .hint_text("id"),
                    );
                });
                ui.label(
                    RichText::new(tr.t(
                        "The existing changeset stays open and keeps its tags; the diff carries its id.",
                    ))
                    .weak()
                    .size(11.5),
                );
            }
            ui.add_space(4.0);
            if !app.services.upload.target.is_existing() {
                ui.label(tr.t("Changeset tags:"));
                egui::Grid::new("upload_tags")
                    .num_columns(2)
                    .spacing([8.0, 4.0])
                    .show(ui, |ui| {
                        ui.label(tr.t("Comment"));
                        ui.add(
                            egui::TextEdit::singleline(&mut app.services.upload.comment)
                                .desired_width(300.0)
                                .hint_text(tr.t("What did you change?")),
                        );
                        ui.end_row();
                        ui.label(tr.t("Source"));
                        ui.add(
                            egui::TextEdit::singleline(&mut app.services.upload.source)
                                .desired_width(300.0)
                                .hint_text(tr.t("survey, Bing, ... (optional)")),
                        );
                        ui.end_row();
                    });
            }
            ui.add_space(4.0);
            crate::ui::rtl::horizontal(ui, |ui| {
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
                    .on_hover_text(if app.services.upload.target.is_existing() {
                        tr.t("Send the changes into the existing changeset")
                    } else {
                        tr.t("Create a changeset and send the changes")
                    })
                    .clicked()
                {
                    app.upload_changes();
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.services.upload.open = false;
                }
            });
            if !app.api.has_token() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(
tr.t(
                        "No token: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE \
                         (ROSM_OSM_API_URL changes the server).",
                ),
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
tr.t(
                    "A 409 answer opens the conflict window; the changeset stays open \
                     until every conflict is resolved.",
                ),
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
    let tr = app.shell.language;
    if !app.services.settings.open {
        return;
    }
    let mut open = true;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "osm_account",
        tr.t("OSM account"),
        egui::vec2(460.0, 360.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| oauth_body(app, ui));
    if !open {
        app.services.settings.open = false;
    }
}

/// The whole Preferences → Server tab: the OSM API server (the single
/// normal setting), authentication, Overpass, proxy and the advanced OAuth
/// application fields.
/// Shows one authorization URL as read-only selectable text next to a Copy
/// button. A text edit (not a label) owns the text: clicking it focuses the
/// widget, which both enables egui's native Ctrl+C copy and keeps the app's
/// global Ctrl+C shortcut (copy map selection) from swallowing the key while
/// it is focused. Returns whether the Copy button was clicked.
fn auth_url_row(ui: &mut egui::Ui, tr: crate::i18n::Language, link: &str) -> bool {
    let mut copied = false;
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        ui.label(RichText::new(tr.t("URL:")).weak());
        let mut text: &str = link;
        ui.add(
            TextEdit::singleline(&mut text)
                .id(egui::Id::unique("oauth_authorize_url"))
                .font(egui::TextStyle::Monospace)
                .desired_width(360.0),
        );
        if ui.button(tr.t("Copy")).clicked() {
            copied = true;
        }
    });
    copied
}

pub(crate) fn server_body(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("Authentication")).strong());
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Method"));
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
                crate::ui::rtl::field(ui, tr.t("User name"), |ui| {
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.auth_user)
                            .desired_width(260.0),
                    );
                });
                ui.end_row();
                crate::ui::rtl::field(ui, tr.t("Password"), |ui| {
                    ui.add(
                        TextEdit::singleline(&mut app.services.settings.auth_password)
                            .desired_width(260.0)
                            .password(true),
                    );
                });
                ui.end_row();
            });
        ui.label(
            RichText::new(tr.t(
                "Credentials are kept in the owner-only config file, one account \
                 for this installation.",
            ))
            .weak()
            .size(11.5),
        );
    } else {
        ui.label(
            RichText::new(tr.t("OAuth2 keeps the token below; no password is stored."))
                .weak()
                .size(11.5),
        );
    }

    ui.separator();
    oauth_body(app, ui);

    ui.separator();
    ui.label(RichText::new(tr.t("Overpass server")).strong());
    ui.add(
        TextEdit::singleline(&mut app.services.settings.overpass_url)
            .desired_width(380.0)
            .hint_text(tr.t("https://overpass-api.de/api/interpreter")),
    );
    ui.label(
        RichText::new(tr.t("Overpass queries use this interpreter endpoint."))
            .weak()
            .size(11.5),
    );

    ui.separator();
    ui.label(RichText::new(tr.t("Proxy")).strong());
    egui::Grid::new("settings_proxy")
        .num_columns(2)
        .spacing([10.0, 4.0])
        .show(ui, |ui| {
            crate::ui::rtl::field(ui, tr.t("Host"), |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.proxy_host)
                        .desired_width(220.0)
                        .hint_text(tr.t("proxy.example.org")),
                );
            });
            ui.end_row();
            crate::ui::rtl::field(ui, tr.t("Port"), |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.proxy_port)
                        .desired_width(70.0),
                );
            });
            ui.end_row();
            crate::ui::rtl::field(ui, tr.t("User name"), |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.proxy_user)
                        .desired_width(220.0),
                );
            });
            ui.end_row();
            crate::ui::rtl::field(ui, tr.t("Password"), |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.proxy_password)
                        .desired_width(220.0)
                        .password(true),
                );
            });
            ui.end_row();
            crate::ui::rtl::field(ui, tr.t("No proxy for"), |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.proxy_noproxy)
                        .desired_width(220.0)
                        .hint_text(tr.t("localhost, 127.0.0.1")),
                );
            });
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
    if ui.button(tr.t("Clear proxy")).clicked() {
        app.services.settings.proxy_host.clear();
        app.services.settings.proxy_user.clear();
        app.services.settings.proxy_password.clear();
    }
}

/// The server preset label shown in the API selector.
fn server_preset_label(tr: crate::i18n::Language, id: &str) -> &'static str {
    match id {
        "osm" => tr.t("OpenStreetMap"),
        "osm-dev" => tr.t("OSM development server"),
        _ => tr.t("Custom server"),
    }
}

/// The OAuth2/API fields, shared by the standalone account window and the
/// Preferences dialog's Server tab.
///
/// Normal users see only the OSM API server, the browser authorization button
/// and the token status: the OAuth endpoints and built-in application are
/// derived from the API URL. Client ID/secret/endpoints and token-refresh
/// details live under the collapsed Advanced OAuth settings section.
pub(crate) fn oauth_body(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    ui.label(RichText::new(tr.t("OSM API")).strong());
    let current_root =
        rosm_core::api::canonical_api_url(&app.services.settings.api_url);
    let preset = rosm_core::api::SERVER_PRESETS
        .iter()
        .find(|preset| preset.api_url == current_root);
    let selected_label = preset
        .map(|preset| server_preset_label(tr, preset.id))
        .unwrap_or_else(|| tr.t("Custom server"));
    let mut chosen_url: Option<String> = None;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(tr.t("Server"));
        egui::ComboBox::from_id_salt("osm_api_server_preset")
            .selected_text(selected_label)
            .show_ui(ui, |ui| {
                for preset in rosm_core::api::SERVER_PRESETS {
                    let label = server_preset_label(tr, preset.id);
                    if ui
                        .selectable_label(
                            current_root == preset.api_url,
                            label,
                        )
                        .clicked()
                    {
                        chosen_url = Some(preset.api_url.to_owned());
                    }
                }
            });
    });
    let remote = ui.add(
        TextEdit::singleline(&mut app.services.settings.api_url)
            .desired_width(380.0)
            .hint_text(rosm_core::api::OSM_API_PRODUCTION),
    );
    let apply_enter = remote.lost_focus()
        && ui.input(|input| input.key_pressed(egui::Key::Enter));
    if remote.lost_focus() || apply_enter {
        let raw = app.services.settings.api_url.clone();
        match app.apply_api_url(&raw) {
            Ok(canonical) => {
                app.services.settings.api_url = canonical;
                app.remember_ui_settings();
            }
            Err(error) => app.services.settings.error = Some(error),
        }
    }
    if let Some(url) = chosen_url {
        match app.apply_api_url(&url) {
            Ok(canonical) => {
                app.services.settings.api_url = canonical;
                app.remember_ui_settings();
            }
            Err(error) => app.services.settings.error = Some(error),
        }
    }
    ui.label(
        RichText::new(format!(
            "Token: {}",
            if app.api.has_token() {
                "configured"
            } else {
                "not configured"
            }
        ))
        .weak()
        .size(11.5),
    );

    ui.separator();
    ui.label(RichText::new(tr.t("OAuth2")).strong());
    ui.label(
        RichText::new(tr.t(
            "Authorize in the browser; the authorization code is captured \
             automatically when the redirect arrives.",
        ))
        .weak()
        .size(11.5),
    );
    let oauth = app.services.settings.effective_oauth();
    let has_client = !oauth.client_id.is_empty();
    if ui
        .add_enabled(has_client, Button::new(tr.t("Open authorization page")))
        .clicked()
    {
        app.start_oauth_authorization();
    }
    if !has_client && app.services.settings.oauth_use_defaults {
        ui.label(
            RichText::new(tr.t(
                "This server has no built-in OAuth application. Open Advanced \
                 OAuth settings and enter your own client ID.",
            ))
            .weak()
            .size(11.5),
        );
    }
    if app.services.settings.redirect.is_some() {
        ui.label(
            RichText::new(tr.t(
                "Listening on the redirect URI for the authorization code…",
            ))
            .weak()
            .size(11.5),
        );
    }
    if let Some(link) = app.services.settings.authorize_link.clone() {
        if auth_url_row(ui, tr, &link) {
            ui.ctx().copy_text(link);
            app.services.settings.message =
                Some(tr.t("URL copied to the clipboard").to_owned());
        }
    }
    if app.services.settings.authorize_link.is_some()
        || !app.services.settings.code.is_empty()
    {
        crate::ui::rtl::horizontal(ui, |ui| {
            let response = ui.add(
                TextEdit::singleline(&mut app.services.settings.code)
                    .desired_width(240.0)
                    .hint_text(tr.t("Authorization code")),
            );
            let submitted =
                response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
            if ui.button(tr.t("Exchange code")).clicked() || submitted {
                app.exchange_oauth_code();
            }
        });
    }
    if ui.button(tr.t("Save settings")).clicked() {
        app.save_oauth_settings();
    }
    if let Some(message) = &app.services.settings.message {
        ui.add_space(4.0);
        ui.label(RichText::new(message).color(ui.visuals().hyperlink_color));
    }
    if let Some(error) = &app.services.settings.error {
        ui.add_space(4.0);
        ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
    }

    ui.add_space(4.0);
    egui::CollapsingHeader::new(tr.t("Advanced OAuth settings"))
        .id_salt("advanced_oauth_settings")
        .default_open(false)
        .show(ui, |ui| {
            let was_defaults = app.services.settings.oauth_use_defaults;
            let response = ui
                .checkbox(
                    &mut app.services.settings.oauth_use_defaults,
                    tr.t("Use default settings"),
                )
                .on_hover_text(tr.t(
                    "Use the built-in OAuth application for this server; untick \
                     to enter your own client ID, secret and endpoints.",
                ));
            if response.changed()
                && was_defaults
                && !app.services.settings.oauth_use_defaults
            {
                app.services.settings.seed_custom_oauth_fields();
            }
            if !app.services.settings.oauth_use_defaults {
                egui::Grid::new("settings_oauth_custom")
                    .num_columns(2)
                    .spacing([10.0, 4.0])
                    .show(ui, |ui| {
                        crate::ui::rtl::field(ui, tr.t("Authorize URL"), |ui| {
                            ui.add(
                                TextEdit::singleline(
                                    &mut app.services.settings.authorize_url,
                                )
                                .desired_width(320.0),
                            );
                        });
                        ui.end_row();
                        crate::ui::rtl::field(ui, tr.t("Token URL"), |ui| {
                            ui.add(
                                TextEdit::singleline(
                                    &mut app.services.settings.token_url,
                                )
                                .desired_width(320.0),
                            );
                        });
                        ui.end_row();
                        crate::ui::rtl::field(ui, tr.t("Client id"), |ui| {
                            ui.add(
                                TextEdit::singleline(
                                    &mut app.services.settings.client_id,
                                )
                                .desired_width(320.0),
                            )
                            .on_hover_text(tr.t(
                                "Client ID of an OAuth 2 application you registered on this server.",
                            ));
                        });
                        ui.end_row();
                        crate::ui::rtl::field(ui, tr.t("Client secret"), |ui| {
                            ui.add(
                                TextEdit::singleline(
                                    &mut app.services.settings.client_secret,
                                )
                                .desired_width(320.0)
                                .password(true),
                            )
                            .on_hover_text(tr.t(
                                "Only needed if your own application is registered as confidential; \
                                 the built-in OSM applications need no secret.",
                            ));
                        });
                        ui.end_row();
                        crate::ui::rtl::field(ui, tr.t("Redirect URI"), |ui| {
                            ui.add(
                                TextEdit::singleline(
                                    &mut app.services.settings.redirect_uri,
                                )
                                .desired_width(320.0),
                            );
                        });
                        ui.end_row();
                        crate::ui::rtl::field(ui, tr.t("Scope"), |ui| {
                            ui.add(
                                TextEdit::singleline(
                                    &mut app.services.settings.scope,
                                )
                                .desired_width(320.0),
                            );
                        });
                        ui.end_row();
                    });
                ui.label(
                    RichText::new(tr.tf(
                        "Register this exact redirect URI with your OAuth 2 application on the server: {0}",
                        &[&format!(
                            "{}/oauth2/applications",
                            oauth.website.trim_end_matches('/')
                        )],
                    ))
                    .weak()
                    .size(11.5),
                );
            }
            ui.separator();
            crate::ui::rtl::field(ui, tr.t("Refresh token"), |ui| {
                ui.add(
                    TextEdit::singleline(&mut app.services.settings.refresh_token)
                        .desired_width(320.0)
                        .password(true),
                );
            });
            if ui.button(tr.t("Refresh token")).clicked() {
                app.refresh_oauth_token();
            }
        });
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_extent_mask_shades_only_outside_the_downloaded_union() {
        let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(560.0, 300.0));
        let a = egui::Rect::from_min_max(egui::pos2(100.0, 80.0), egui::pos2(220.0, 180.0));
        let b = egui::Rect::from_min_max(egui::pos2(200.0, 140.0), egui::pos2(320.0, 240.0));
        let bands = super::extent_mask_bands(canvas, &[a, b]);
        let shaded = |point: egui::Pos2| bands.iter().any(|band| band.contains(point));
        // Inside either downloaded rectangle, or in their overlap: clear.
        assert!(!shaded(a.center()));
        assert!(!shaded(b.center()));
        assert!(!shaded(egui::pos2(210.0, 160.0)));
        // Outside the union: shaded.
        assert!(shaded(egui::pos2(10.0, 10.0)));
        assert!(shaded(egui::pos2(550.0, 290.0)));
        assert!(shaded(egui::pos2(150.0, 250.0)));
        // A single area covering the canvas shades nothing.
        assert!(super::extent_mask_bands(canvas, &[canvas]).is_empty());
    }

    #[test]
    fn the_authorization_url_is_selectable_and_copies_with_ctrl_c() {
        let link = "https://www.openstreetmap.org/oauth2/authorize?client_id=test&state=abc";
        let ctx = egui::Context::default();
        let render = |ctx: &egui::Context, input: egui::RawInput| {
            let mut output = ctx.run_ui(input, |ui| {
                super::auth_url_row(ui, crate::i18n::Language::english(), link);
            });
            output.textures_delta.clear();
            output.platform_output.commands
        };
        // Lay the row out once, then focus the URL field like a click would.
        assert!(render(&ctx, egui::RawInput::default()).is_empty());
        ctx.memory_mut(|memory| memory.request_focus(egui::Id::unique("oauth_authorize_url")));
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            // The OS fills `command` in as ctrl on Linux/Windows, cmd on Mac.
            modifiers: egui::Modifiers::CTRL | egui::Modifiers::COMMAND,
        });
        input.events.push(egui::Event::Copy);
        let mut output = ctx.run_ui(input, |ui| {
            super::auth_url_row(ui, crate::i18n::Language::english(), link);
        });
        output.textures_delta.clear();
        let commands = output.platform_output.commands;
        assert!(
            commands.contains(&egui::OutputCommand::CopyText(link.to_owned())),
            "Ctrl+C copies the whole URL: {commands:?}"
        );
    }

    #[test]
    fn dialog_strings_follow_the_catalog() {
        let de = crate::i18n::Language::from_code("de").unwrap();
        assert_eq!(de.t("Download from OSM"), "Von OSM herunterladen");
        assert_eq!(de.t("Cancel"), "Abbrechen");
        assert_eq!(de.t("Close"), "Schließen");
        assert_eq!(de.t("No such dialog string"), "No such dialog string");
    }
}
