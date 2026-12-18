//! The Imagery menu and the provider picker.
//!
//! The menu is the front door: "Add imagery…" opens the picker, every
//! catalogue category is a submenu that adds a provider directly,
//! "Imagery preferences" goes to Preferences → Imagery and the two list
//! actions refresh the cached JOSM index or show where it came from. The Add
//! imagery dialog in the Layers dock stays as the custom-URL editor.

use egui::{Button, RichText};

use crate::app::RosmApp;
use crate::imagery_catalogue::{
    self, Entry, Catalogue, age_text, category_ids, category_label, format_unix_utc,
};

/// The top-level Imagery menu, drawn before Plugins.
pub fn menu(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let entries = app.layers.imagery_catalogue.catalogue.entries.clone();
    let extent = app.downloaded_extent_rects();
    let zoom = crate::layers::tile_zoom(app.map.zoom);
    // The menu has no override toggle: it follows the downloaded area and the
    // current zoom.
    let groups = imagery_catalogue::available_groups(&entries, &extent, false);
    let hidden = hidden_at_zoom(&entries, &groups, zoom);
    let enabled: Vec<bool> = entries
        .iter()
        .map(|entry| {
            app.layers
                .imagery_provider_enabled(&entry.name, entry.default)
        })
        .collect();
    let response = ui.menu_button(tr.t("Imagery"), |ui| {
        if ui.button(tr.t("Add imagery…")).clicked() {
            app.open_imagery_picker();
            ui.close();
        }
        if !groups.is_empty() {
            ui.separator();
        } else {
            ui.label(
                RichText::new(tr.t("No provider is available for the downloaded area"))
                    .weak()
                    .size(11.0),
            );
        }
        for (category, indices) in &groups {
            ui.menu_button(category_label(category), |ui| {
                for &index in indices {
                    let entry = &entries[index];
                    if !listable(entry, zoom) {
                        continue;
                    }
                    let available = entry.availability();
                    let is_enabled = enabled[index];
                    let mut button = ui.add_enabled(
                        available.is_ok() && is_enabled,
                        Button::new(&entry.name).min_size(egui::vec2(220.0, 0.0)),
                    );
                    button = match (&available, is_enabled) {
                        (Err(reason), _) => button.on_hover_text(reason),
                        (Ok(()), false) => {
                            button.on_hover_text(tr.t("Disabled in Imagery preferences"))
                        }
                        (Ok(()), true) => button.on_hover_text(entry_hover(entry)),
                    };
                    if button.clicked() {
                        app.add_imagery_catalogue_entry(index);
                        ui.close();
                    }
                }
            });
        }
        if !hidden.is_empty() {
            ui.label(RichText::new(tr.tf(
                "{0} hidden at this zoom",
                &[&hidden.len()],
            ))
            .weak()
            .size(11.0))
            .on_hover_text(hidden.join("\n"));
        }
        ui.separator();
        let adjusting = app.layers.imagery_adjust.is_some();
        let has_imagery = app.layers.topmost_imagery_index().is_some();
        if ui
            .add_enabled(
                has_imagery,
                Button::new(tr.t("Adjust imagery offset")).selected(adjusting),
            )
            .on_hover_text(tr.t(
                "Drag the map to move only the active imagery layer; Enter commits, Esc cancels",
            ))
            .clicked()
        {
            app.toggle_imagery_adjust(None);
            ui.close();
        }
        if ui.button(tr.t("Imagery offset bookmarks…")).clicked() {
            if !has_imagery {
                app.shell
                    .set_status(app.shell.t("Open an imagery layer first"));
            } else {
                app.layers.imagery_offset_dialog = true;
            }
            ui.close();
        }
        let mut tile_info = app.layers.tile_info_visible;
        if ui
            .checkbox(&mut tile_info, tr.t("Show tile info"))
            .on_hover_text(tr.t(
                "While the pointer is over the map, show the imagery tile under it",
            ))
            .changed()
        {
            app.set_tile_info_visible(tile_info);
            ui.close();
        }
        let mut tile_bounds = app.layers.tile_bounds_visible;
        if ui
            .checkbox(&mut tile_bounds, tr.t("Show tile bounds"))
            .on_hover_text(tr.t("Draw the imagery tile edges and the visible tile count"))
            .changed()
        {
            app.set_tile_bounds_visible(tile_bounds);
            ui.close();
        }
        if ui.button(tr.t("Imagery preferences")).clicked() {
            app.open_imagery_preferences();
            ui.close();
        }
        if ui.button(tr.t("Imagery cache…")).clicked() {
            app.layers.refresh_tile_cache_stats();
            app.layers.imagery_cache_dialog = true;
            app.layers.imagery_cache_message = None;
            ui.close();
        }
        if ui
            .button(app.layers.imagery_catalogue.update_label())
            .on_hover_text(tr.t("Download JOSM's imagery index again"))
            .clicked()
        {
            app.update_imagery_catalogue();
            ui.close();
        }
        if ui.button(tr.t("Show imagery list source")).clicked() {
            app.layers.imagery_catalogue.source_dialog = true;
            ui.close();
        }
    });
    // Screenshot hook: the first pass opens the menu, the second paints it.
    if std::mem::take(&mut app.shell.open_imagery_menu) {
        let popup = egui::Popup::menu(&response.response);
        egui::Popup::open_id(ui.ctx(), popup.get_id());
    }
}

/// A provider's tooltip: attribution, country scope, zoom range and URL.
fn entry_hover(entry: &Entry) -> String {
    let mut text = entry.name.clone();
    if let Some(attribution) = &entry.attribution {
        text.push_str("\n");
        text.push_str(attribution);
    }
    if !entry.country_codes.is_empty() {
        text.push_str(&format!("\nCountry: {}", entry.country_codes.join(", ")));
    }
    if let Some(range) = entry.zoom_range() {
        text.push_str(&format!("\nZoom: {range}"));
    }
    text.push_str(&format!("\n{}", entry.rosm_url()));
    text
}

/// The names and reasons of the providers in `groups` that are hidden at the
/// current zoom: outside their zoom range or not usable at all (an unsupported
/// type, a missing key). The picker's override can reveal them greyed.
fn hidden_at_zoom(entries: &[Entry], groups: &[(String, Vec<usize>)], zoom: u32) -> Vec<String> {
    groups
        .iter()
        .flat_map(|(_, indices)| indices.iter())
        .filter_map(|index| {
            let entry = &entries[*index];
            entry
                .zoom_availability(zoom)
                .err()
                .or_else(|| entry.availability().err())
                .map(|reason| format!("{}: {reason}", entry.name))
        })
        .collect()
}

/// Whether a provider is listed at all: inside its zoom range and usable
/// (unless the picker's override is on, which lists it greyed).
fn listable(entry: &Entry, zoom: u32) -> bool {
    entry.available_at_zoom(zoom) && entry.availability().is_ok()
}

/// Whether an entry matches the picker's search text.
fn matches_query(entry: &Entry, query: &str) -> bool {
    let query = query.trim().to_ascii_lowercase();
    if query.is_empty() {
        return true;
    }
    entry.name.to_ascii_lowercase().contains(&query)
        || entry.id.to_ascii_lowercase().contains(&query)
        || entry.kind.to_ascii_lowercase().contains(&query)
        || entry
            .categories
            .iter()
            .any(|category| category.to_ascii_lowercase().contains(&query))
        || entry
            .country_codes
            .iter()
            .any(|code| code.to_ascii_lowercase().contains(&query))
        || entry
            .attribution
            .as_deref()
            .is_some_and(|attribution| attribution.to_ascii_lowercase().contains(&query))
}

/// The picker and source windows, drawn after the panels.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    picker_window(app, ui);
    source_window(app, ui);
    imagery_offset_window(app, ui);
    imagery_cache_window(app, ui);
}

fn picker_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.layers.imagery_catalogue.picker_open {
        return;
    }
    app.refresh_imagery_suggestions();
    let tr = app.shell.language;
    let entries = app.layers.imagery_catalogue.catalogue.entries.clone();
    let catalogue = app.layers.imagery_catalogue.catalogue.clone();
    let suggested = app.layers.imagery_catalogue.picker_suggested.clone();
    let country = app.layers.imagery_catalogue.picker_country.clone();
    let extent = app.layers.imagery_catalogue.picker_extent.clone();
    let show_all = app.layers.imagery_catalogue.picker_show_all;
    let scroll_end = app.layers.imagery_catalogue.picker_scroll_end;
    let zoom = crate::layers::tile_zoom(app.map.zoom);
    let enabled: Vec<bool> = entries
        .iter()
        .map(|entry| {
            app.layers
                .imagery_provider_enabled(&entry.name, entry.default)
        })
        .collect();
    let groups = imagery_catalogue::available_groups(&entries, &extent, show_all);
    let hidden = hidden_at_zoom(&entries, &groups, zoom);
    let categories: Vec<String> = groups.iter().map(|(category, _)| category.clone()).collect();
    let available_count = entries
        .iter()
        .filter(|entry| entry.available_for(&extent, show_all) && listable(entry, zoom))
        .count();
    let no_extent = extent.is_empty();
    let local_match = imagery_catalogue::has_country_match(&entries, country.as_deref());
    let mut open = true;
    let mut chosen: Option<usize> = None;
    let mut open_custom = false;
    let mut update = false;
    let mut preferences = false;
    // The footer (separator, action row and count line) is reserved first so
    // the provider list, not the action row, is what scrolls away.
    const FOOTER_HEIGHT: f32 = 78.0;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "imagery_picker",
        tr.t("Add imagery"),
        egui::vec2(620.0, 640.0),
    )
    .resizable(true)
    // The list scrolls inside the window; the window itself never does, so
    // the action row stays visible.
    .scroll([false, false])
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        ui.label(RichText::new(tr.t("Suggested for this location")).strong());
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            match &country {
                Some(code) => {
                    let name = crate::territories::country_name(code).unwrap_or_else(|| code.clone());
                    ui.label(RichText::new(format!("{name} ({code})")).weak());
                }
                None => {
                    ui.label(RichText::new(tr.t("No country under the map centre")).weak());
                }
            }
            if !local_match {
                ui.label(
                    RichText::new(tr.t("No local suggestion"))
                        .color(ui.visuals().warn_fg_color),
                );
            }
        });
        if suggested.is_empty() {
            ui.label(RichText::new(tr.t("No provider is suggested here")).weak());
        } else {
            let suggested_height = (ui.available_height() * 0.25).clamp(60.0, 110.0);
            egui::ScrollArea::vertical()
                .id_salt("imagery_suggested")
                .max_height(suggested_height)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for index in &suggested {
                        let entry = &entries[*index];
                        let available = entry.availability();
                        let is_enabled = enabled[*index];
                        let mut button = ui.add_enabled(
                            available.is_ok() && is_enabled,
                            Button::new(&entry.name)
                                .min_size(egui::vec2(ui.available_width() - 8.0, 0.0)),
                        );
                        button = match (&available, is_enabled) {
                            (Err(reason), _) => button.on_hover_text(reason),
                            (Ok(()), false) => {
                                button.on_hover_text(tr.t("Disabled in Imagery preferences"))
                            }
                            (Ok(()), true) => button.on_hover_text(entry_hover(entry)),
                        };
                        if button.clicked() {
                            chosen = Some(*index);
                        }
                    }
                });
        }
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Find"));
            ui.add(
                egui::TextEdit::singleline(&mut app.layers.imagery_catalogue.picker_query)
                    .desired_width(260.0)
                    .hint_text(tr.t("provider, country or category")),
            );
            if !app.layers.imagery_catalogue.picker_query.is_empty()
                && ui.button(tr.t("Clear")).clicked()
            {
                app.layers.imagery_catalogue.picker_query.clear();
            }
        });
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            let mut filter = app.layers.imagery_catalogue.picker_category.clone();
            if ui.selectable_label(filter.is_none(), tr.t("All")).clicked() {
                filter = None;
            }
            for category in &categories {
                if ui
                    .selectable_label(filter.as_deref() == Some(category.as_str()), category_label(category))
                    .clicked()
                {
                    filter = Some(category.clone());
                }
            }
            app.layers.imagery_catalogue.picker_category = filter;
        });
        if no_extent {
            if show_all {
                ui.label(
                    RichText::new(tr.t(
                        "Showing all providers, including ones with no downloaded area",
                    ))
                    .strong(),
                );
            } else {
                ui.label(
                    RichText::new(tr.t(
                        "No downloaded area - showing worldwide coverage only",
                    ))
                    .strong(),
                );
                ui.label(RichText::new(tr.t("Download an area to see local providers")).weak());
            }
        }
        if !hidden.is_empty() {
            ui.label(
                RichText::new(tr.tf("{0} hidden at this zoom", &[&hidden.len()]))
                    .weak()
                    .size(11.0),
            )
            .on_hover_text(hidden.join("\n"));
        }
        if no_extent || !hidden.is_empty() {
            if ui
                .checkbox(
                    &mut app.layers.imagery_catalogue.picker_show_all,
                    tr.t("Show all providers anyway"),
                )
                .on_hover_text(tr.t(
                    "Reveals providers outside the downloaded area; providers outside their zoom \
                     range stay greyed with the reason",
                ))
                .changed()
            {
                // The suggestion list was filtered with the old override.
                app.layers.imagery_catalogue.picker_center = None;
            }
            if show_all && !hidden.is_empty() {
                ui.label(
                    RichText::new(tr.t(
                        "Providers outside their zoom range stay greyed with the reason",
                    ))
                    .weak()
                    .size(11.0),
                );
            }
        }
        if catalogue.fallback {
            ui.label(
                RichText::new(tr.t(
                    "No cached imagery list: showing the built-in providers. Update the list when online.",
                ))
                .weak()
                .size(11.5),
            );
        }
        ui.separator();
        let query = app.layers.imagery_catalogue.picker_query.clone();
        let filter = app.layers.imagery_catalogue.picker_category.clone();
        let list_height = (ui.available_height() - FOOTER_HEIGHT).max(40.0);
        let mut list = egui::ScrollArea::vertical()
            .id_salt("imagery_picker_list")
            .max_height(list_height)
            .auto_shrink([false, true])
            // A scrollbar the user can see and grab, not one that only
            // appears on hover.
            .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible);
        if scroll_end {
            list = list.vertical_scroll_offset(f32::MAX);
        }
        list.show(ui, |ui| {
            let mut shown = 0;
            for (category, indices) in &groups {
                if filter.as_deref().is_some_and(|filter| filter != category) {
                    continue;
                }
                let matching: Vec<usize> = indices
                    .iter()
                    .copied()
                    .filter(|index| matches_query(&entries[*index], &query))
                    // An unusable provider or one outside its zoom range is
                    // hidden; the override still shows it, greyed with the
                    // reason.
                    .filter(|index| show_all || listable(&entries[*index], zoom))
                    .collect();
                if matching.is_empty() {
                    continue;
                }
                egui::CollapsingHeader::new(category_label(category))
                    .default_open(true)
                    .show(ui, |ui| {
                        for index in matching {
                            let entry = &entries[index];
                            let available = match entry.zoom_availability(zoom) {
                                Err(reason) => Err(reason),
                                Ok(()) => entry.availability(),
                            };
                            let is_enabled = enabled[index];
                            let mut button = ui.add_enabled(
                                available.is_ok() && is_enabled,
                                Button::new(&entry.name)
                                    .min_size(egui::vec2(ui.available_width() - 8.0, 0.0)),
                            );
                            button = match (&available, is_enabled) {
                                (Err(reason), _) => button.on_hover_text(reason),
                                (Ok(()), false) => {
                                    button.on_hover_text(tr.t("Disabled in Imagery preferences"))
                                }
                                (Ok(()), true) => button.on_hover_text(entry_hover(entry)),
                            };
                            if button.clicked() {
                                chosen = Some(index);
                            }
                            let meta = match &available {
                                Ok(()) => entry.short_meta(),
                                Err(reason) => format!("{} · {reason}", entry.short_meta()),
                            };
                            ui.label(RichText::new(meta).weak().size(10.5));
                            shown += 1;
                        }
                    });
            }
            if shown == 0 {
                ui.label(RichText::new(tr.t("No provider matches")).weak());
            }
        });
        if catalogue.malformed > 0 {
            ui.label(
                RichText::new(format!(
                    "{} malformed entr{} skipped",
                    catalogue.malformed,
                    if catalogue.malformed == 1 { "y" } else { "ies" }
                ))
                .weak()
                .size(11.0),
            );
        }
        if let Some(error) = &app.layers.imagery_catalogue.error {
            ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
        }
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Custom URL…")).clicked() {
                open_custom = true;
            }
            if ui.button(tr.t("Update imagery list")).clicked() {
                update = true;
            }
            if ui.button(tr.t("Imagery preferences")).clicked() {
                preferences = true;
            }
        });
        let count = if show_all {
            format!(
                "{} provider(s), cached {}",
                catalogue.entries.len(),
                catalogue.age_label(imagery_catalogue::unix_now())
            )
        } else {
            tr.tf(
                "{0} of {1} providers available for this area",
                &[&available_count, &catalogue.entries.len()],
            )
        };
        ui.label(RichText::new(count).weak());
    });
    if !open {
        app.layers.imagery_catalogue.picker_open = false;
    }
    if let Some(index) = chosen {
        app.add_imagery_catalogue_entry(index);
        app.layers.imagery_catalogue.picker_open = false;
    }
    if open_custom {
        app.layers.imagery_catalogue.picker_open = false;
        app.layers.imagery_dialog = true;
        app.layers.error = None;
    }
    if update {
        app.update_imagery_catalogue();
    }
    if preferences {
        app.open_imagery_preferences();
    }
}

/// The offset drag mode's window: the live offset, Reset, Save bookmark and
/// the bookmark list (apply/delete). It stays usable outside the drag mode as
/// the bookmark manager.
fn imagery_offset_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.layers.imagery_offset_dialog {
        return;
    }
    let tr = app.shell.language;
    let adjusting = app.layers.imagery_adjust.is_some();
    let Some(index) = app.layers.offset_target(None) else {
        app.layers.imagery_offset_dialog = false;
        return;
    };
    let Some(crate::layers::Layer::Imagery(imagery)) = app.layers.items.get(index) else {
        app.layers.imagery_offset_dialog = false;
        return;
    };
    let name = imagery.name.clone();
    let provider = imagery.provider_id.clone();
    let offset = imagery.offset;
    let bookmarks: Vec<(String, crate::layers::ImageryOffset)> = app
        .layers
        .imagery_bookmarks
        .iter()
        .map(|(key, value)| (key.clone(), *value))
        .collect();
    let mut open = true;
    let mut commit = false;
    let mut cancel = false;
    let mut reset = false;
    let mut save = false;
    let mut apply: Option<String> = None;
    let mut delete: Option<String> = None;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "imagery_offset",
        tr.t("Imagery offset"),
        egui::vec2(440.0, 460.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        ui.label(format!("{}: {name}", tr.t("Layer")));
        ui.label(format!("{}: {provider}", tr.t("Provider")));
        ui.label(format!(
            "{}: E {:+.1} m, N {:+.1} m",
            tr.t("Offset"),
            offset.east,
            offset.north
        ));
        if adjusting {
            ui.label(
                RichText::new(tr.t(
                    "Drag the map to move only this imagery layer. Enter commits, Esc cancels.",
                ))
                .weak(),
            );
        }
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            if ui
                .button(tr.t("Reset offset"))
                .on_hover_text(tr.t("Put the imagery back at its tile coordinates"))
                .clicked()
            {
                reset = true;
            }
            if ui
                .button(tr.t("Save bookmark"))
                .on_hover_text(tr.t("Save this offset under the provider's catalogue id"))
                .clicked()
            {
                save = true;
            }
            if adjusting {
                if ui.button(tr.t("Done")).clicked() {
                    commit = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    cancel = true;
                }
            }
        });
        ui.separator();
        ui.label(RichText::new(tr.t("Bookmarks")).strong());
        if bookmarks.is_empty() {
            ui.label(RichText::new(tr.t("No saved offsets")).weak());
        }
        egui::ScrollArea::vertical()
            .id_salt("imagery_offset_bookmarks")
            .max_height(200.0)
            .show(ui, |ui| {
                for (key, value) in &bookmarks {
                    crate::ui::rtl::horizontal(ui, |ui| {
                        ui.label(format!(
                            "{key}: E {:+.1} m, N {:+.1} m",
                            value.east, value.north
                        ));
                        if ui.small_button(tr.t("Apply")).clicked() {
                            apply = Some(key.clone());
                        }
                        if ui.small_button(tr.t("Delete")).clicked() {
                            delete = Some(key.clone());
                        }
                    });
                }
            });
    });
    if reset {
        app.reset_imagery_offset(None);
    }
    if save {
        app.save_imagery_offset_bookmark(None);
    }
    if let Some(key) = apply {
        app.apply_imagery_offset_bookmark(&key);
    }
    if let Some(key) = delete {
        app.delete_imagery_offset_bookmark(&key);
    }
    if cancel {
        app.cancel_imagery_adjust();
        app.layers.imagery_offset_dialog = false;
    }
    if commit {
        app.commit_imagery_adjust();
        app.layers.imagery_offset_dialog = false;
    }
    if !open {
        if adjusting {
            app.cancel_imagery_adjust();
        }
        app.layers.imagery_offset_dialog = false;
    }
}

/// The on-disk imagery cache: path, tile count and size, Refresh, Clear and
/// the tiles in the current view.
fn imagery_cache_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.layers.imagery_cache_dialog {
        return;
    }
    let tr = app.shell.language;
    let cache_path = app
        .layers
        .tile_cache
        .as_ref()
        .map(|cache| cache.root().display().to_string());
    let stats = app.layers.tile_cache_stats;
    let confirming = app.layers.imagery_cache_confirm_clear;
    let message = app.layers.imagery_cache_message.clone();
    let view = app.last_map_rect.and_then(|rect| {
        let z = crate::layers::tile_zoom(app.map.zoom);
        crate::tile_info::visible_tile_range(&app.map, rect, z)
    });
    let mut open = true;
    let mut refresh = false;
    let mut ask_clear = false;
    let mut clear = false;
    let mut cancel = false;
    let mut clear_view = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "imagery_cache",
        tr.t("Imagery cache"),
        egui::vec2(560.0, 330.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        egui::Grid::new("imagery_cache_rows")
            .num_columns(2)
            .spacing([12.0, 5.0])
            .show(ui, |ui| {
                ui.label(tr.t("Cache directory"));
                match &cache_path {
                    Some(path) => truncated_value(ui, path.clone()),
                    None => {
                        ui.label(
                            RichText::new(tr.t("none (no config directory)")).weak(),
                        );
                    }
                }
                ui.end_row();

                ui.label(tr.t("Cached tiles"));
                ui.label(format!(
                    "{} ({})",
                    stats.files,
                    crate::tile_cache::byte_text(stats.bytes)
                ));
                ui.end_row();

                ui.label(tr.t("Current view"));
                match view {
                    Some(range) => ui.label(format!(
                        "z{} · {} × {} tiles",
                        range.z,
                        range.x1 - range.x0 + 1,
                        range.y1 - range.y0 + 1
                    )),
                    None => ui.label(RichText::new(tr.t("not known yet")).weak()),
                };
                ui.end_row();
            });
        ui.separator();
        if confirming {
            ui.label(
                RichText::new(tr.t(
                    "Delete every cached tile file? The config and plugins are not touched.",
                ))
                .strong(),
            );
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Clear cache")).clicked() {
                    clear = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    cancel = true;
                }
            });
        } else {
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Refresh")).clicked() {
                    refresh = true;
                }
                if ui
                    .add_enabled(cache_path.is_some(), egui::Button::new(tr.t("Clear cache")))
                    .clicked()
                {
                    ask_clear = true;
                }
                let can_view = cache_path.is_some() && view.is_some();
                if ui
                    .add_enabled(
                        can_view,
                        egui::Button::new(tr.t("Clear tiles in current view")),
                    )
                    .on_hover_text(tr.t("Remove the cached tiles of what the map shows now"))
                    .clicked()
                {
                    clear_view = true;
                }
            });
        }
        if let Some(message) = &message {
            ui.label(RichText::new(message).weak());
        }
    });
    if refresh {
        app.layers.refresh_tile_cache_stats();
    }
    if ask_clear {
        app.layers.imagery_cache_confirm_clear = true;
    }
    if clear {
        app.layers.imagery_cache_confirm_clear = false;
        app.layers.clear_tile_cache();
    }
    if cancel {
        app.layers.imagery_cache_confirm_clear = false;
    }
    if clear_view
        && let Some(range) = view
    {
        app.layers
            .clear_tile_cache_view(range.z, range.x0, range.y0, range.x1, range.y1);
    }
    if !open {
        app.layers.imagery_cache_dialog = false;
        app.layers.imagery_cache_confirm_clear = false;
    }
}

fn source_window(app: &mut RosmApp, ui: &mut egui::Ui) {    if !app.layers.imagery_catalogue.source_dialog {
        return;
    }
    let tr = app.shell.language;
    let catalogue = app.layers.imagery_catalogue.catalogue.clone();
    let cache_path = app.layers.imagery_catalogue.cache_path.clone();
    let zoom = crate::layers::tile_zoom(app.map.zoom);
    let mut open = true;
    let mut update = false;
    let mut picker = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "imagery_list_source",
        tr.t("Imagery list source"),
        egui::vec2(560.0, 320.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
        source_rows(ui, &catalogue, cache_path.as_deref(), tr, zoom);
        ui.separator();
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Update now")).clicked() {
                update = true;
            }
            if ui.button(tr.t("Add imagery…")).clicked() {
                picker = true;
            }
            if ui.button(tr.t("Close")).clicked() {
                app.layers.imagery_catalogue.source_dialog = false;
            }
        });
    });
    if !open {
        app.layers.imagery_catalogue.source_dialog = false;
    }
    if update {
        app.update_imagery_catalogue();
    }
    if picker {
        app.layers.imagery_catalogue.source_dialog = false;
        app.open_imagery_picker();
    }
}

fn source_rows(
    ui: &mut egui::Ui,
    catalogue: &Catalogue,
    cache_path: Option<&std::path::Path>,
    tr: crate::i18n::Language,
    zoom: u32,
) {
    let now = imagery_catalogue::unix_now();
    egui::Grid::new("imagery_source_rows")
        .num_columns(2)
        .spacing([12.0, 5.0])
        .show(ui, |ui| {
            ui.label(tr.t("Source"));
            ui.label(if catalogue.fallback {
                tr.t("Built-in service list (no cached JOSM catalogue)")
            } else {
                tr.t("JOSM imagery index (cached)")
            });
            ui.end_row();

            ui.label(tr.t("Cache file"));
            match cache_path {
                Some(path) => {
                    truncated_value(ui, path.display().to_string());
                }
                None => {
                    ui.label(RichText::new(tr.t("none (no config directory)")).weak());
                }
            }
            ui.end_row();

            ui.label(tr.t("Fetched"));
            match catalogue.fetched_at {
                Some(fetched) => {
                    truncated_value(
                        ui,
                        format!(
                            "{} ({})",
                            format_unix_utc(fetched),
                            age_text(now.saturating_sub(fetched))
                        ),
                    );
                }
                None => {
                    ui.label(RichText::new(tr.t("never")).weak());
                }
            }
            ui.end_row();

            ui.label(tr.t("ETag"));
            truncated_value(ui, catalogue.etag.clone().unwrap_or_else(|| "-".to_owned()));
            ui.end_row();

            ui.label(tr.t("Last-Modified"));
            truncated_value(
                ui,
                catalogue.last_modified.clone().unwrap_or_else(|| "-".to_owned()),
            );
            ui.end_row();

            ui.label(tr.t("Providers"));
            ui.label(format!(
                "{} ({} usable)",
                catalogue.entries.len(),
                catalogue.usable_count()
            ));
            ui.end_row();

            ui.label(tr.t("Unknown types"));
            ui.label(catalogue.unknown_type_count().to_string());
            ui.end_row();

            ui.label(tr.t("Current zoom"));
            let hidden: Vec<&Entry> = catalogue
                .entries
                .iter()
                .filter(|entry| !entry.available_at_zoom(zoom))
                .collect();
            ui.label(tr.tf(
                "{0} ({1} provider(s) outside their zoom range)",
                &[&zoom.to_string(), &hidden.len().to_string()],
            ))
            .on_hover_text(
                hidden
                    .iter()
                    .map(|entry| {
                        format!(
                            "{}: {}",
                            entry.name,
                            entry.zoom_availability(zoom).unwrap_err()
                        )
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            );
            ui.end_row();

            ui.label(tr.t("Categories"));
            truncated_value(ui, category_ids(&catalogue.entries).join(", "));
            ui.end_row();

            ui.label(tr.t("Skipped entries"));
            ui.label(catalogue.malformed.to_string());
            ui.end_row();
        });
}

/// A value that may be longer than the row: truncate it and keep the full
/// text in the tooltip.
fn truncated_value(ui: &mut egui::Ui, text: String) {
    ui.add(egui::Label::new(text.clone()).truncate())
        .on_hover_text(text);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &str = include_str!("../../fixtures/imagery-catalogue.json");

    fn entries() -> Vec<Entry> {
        Catalogue::from_body(FIXTURE, Some(1_700_000_000), None, None)
            .unwrap()
            .entries
    }

    #[test]
    fn the_picker_search_matches_names_countries_and_categories() {
        let entries = entries();
        let osm = entries.iter().find(|entry| entry.id == "standard").unwrap();
        assert!(matches_query(osm, "openstreetmap"));
        assert!(matches_query(osm, "map"));
        assert!(!matches_query(osm, "cadastre"));
        let brandenburg = entries
            .iter()
            .find(|entry| entry.id == "Brandenburg-DOP20c")
            .unwrap();
        assert!(matches_query(brandenburg, "de"));
        assert!(matches_query(brandenburg, "photo"));
        assert!(matches_query(brandenburg, "geobasis"));
        assert!(matches_query(brandenburg, ""));
    }

    #[test]
    fn adding_a_catalogue_provider_opens_an_imagery_layer() {
        let mut app = crate::app::RosmApp::new(rosm_core::model::DataSet::default());
        app.layers
            .imagery_catalogue
            .install_body(FIXTURE, 1_700_000_000)
            .unwrap();
        let index = app
            .layers
            .imagery_catalogue
            .catalogue
            .entries
            .iter()
            .position(|entry| entry.id == "standard")
            .unwrap();
        app.add_imagery_catalogue_entry(index);
        assert!(
            app.layers
                .items
                .iter()
                .any(|layer| matches!(layer, crate::layers::Layer::Imagery(imagery) if imagery.name == "OpenStreetMap Carto (Standard)"))
        );
        let imagery = app
            .layers
            .items
            .iter()
            .find_map(|layer| match layer {
                crate::layers::Layer::Imagery(imagery) => Some(imagery),
                _ => None,
            })
            .unwrap();
        assert_eq!(imagery.attribution, "© OpenStreetMap contributors");
    }

    #[test]
    fn an_unsupported_provider_is_refused_with_its_reason() {
        let mut app = crate::app::RosmApp::new(rosm_core::model::DataSet::default());
        app.layers
            .imagery_catalogue
            .install_body(FIXTURE, 1_700_000_000)
            .unwrap();
        let index = app
            .layers
            .imagery_catalogue
            .catalogue
            .entries
            .iter()
            .position(|entry| entry.id == "Bing")
            .unwrap();
        app.add_imagery_catalogue_entry(index);
        assert!(app.layers.error.as_deref().unwrap().contains("bing"));
        assert!(
            !app.layers
                .items
                .iter()
                .any(|layer| matches!(layer, crate::layers::Layer::Imagery(_)))
        );
    }

    #[test]
    fn suggestions_follow_the_view_centre() {        let mut app = crate::app::RosmApp::new(rosm_core::model::DataSet::default());
        app.layers
            .imagery_catalogue
            .install_body(FIXTURE, 1_700_000_000)
            .unwrap();
        // The country/suggestion ordering is what this test checks; the
        // coverage filter has its own tests in imagery_catalogue.
        app.layers.imagery_catalogue.picker_show_all = true;
        let first_suggestion = |app: &crate::app::RosmApp| {
            let state = &app.layers.imagery_catalogue;
            let index = *state.picker_suggested.first().unwrap();
            state.catalogue.entries[index].name.clone()
        };
        app.set_view(52.52, 13.405, 12.0);
        app.refresh_imagery_suggestions();
        assert_eq!(app.layers.imagery_catalogue.picker_country.as_deref(), Some("DE"));
        assert_eq!(
            first_suggestion(&app),
            "Brandenburg GeoBasis-DE/LGB (2025): DOP20c"
        );

        app.set_view(41.9028, 12.4964, 12.0);
        app.refresh_imagery_suggestions();
        assert_eq!(app.layers.imagery_catalogue.picker_country.as_deref(), Some("IT"));
        assert_eq!(first_suggestion(&app), "Lombardia - Italy (CTR)");

        // A small pan inside the same country keeps the cached list.
        let cached = app.layers.imagery_catalogue.picker_center;
        app.set_view(41.9028, 12.4964, 14.0);
        app.refresh_imagery_suggestions();
        assert_eq!(app.layers.imagery_catalogue.picker_center, cached);
    }

    /// One text shape of a frame: its clip rectangle, its text and the tight
    /// rectangle around the painted glyphs.
    type TextShape = (egui::Rect, String, egui::Rect);

    fn collect_texts(shapes: &[egui::epaint::ClippedShape], out: &mut Vec<TextShape>) {
        fn walk(shape: &egui::epaint::Shape, clip: egui::Rect, out: &mut Vec<TextShape>) {
            match shape {
                egui::epaint::Shape::Text(text) => {
                    let rect = text.galley.mesh_bounds.translate(text.pos.to_vec2());
                    out.push((clip, text.galley.text().to_owned(), rect));
                }
                egui::epaint::Shape::Vec(items) => {
                    for item in items {
                        walk(item, clip, out);
                    }
                }
                _ => {}
            }
        }
        for clipped in shapes {
            walk(&clipped.shape, clipped.clip_rect, out);
        }
    }

    /// Runs the whole shell for three frames at one size, with the picker
    /// open, and returns the context and the second frame's text shapes.
    fn run_picker(
        width: f32,
        height: f32,
        every_provider: bool,
        extent: Option<[f64; 4]>,
    ) -> (egui::Context, Vec<TextShape>) {
        let mut app = crate::app::RosmApp::new(rosm_core::model::DataSet::default());
        app.layers
            .imagery_catalogue
            .install_body(FIXTURE, 1_700_000_000)
            .unwrap();
        if let Some([min_lat, min_lon, max_lat, max_lon]) = extent {
            app.data_layers.items[0]
                .extent
                .add(rosm_core::model::Bounds {
                    min_lat,
                    min_lon,
                    max_lat,
                    max_lon,
                });
        } else {
            // A fresh empty layer: no downloaded area at all.
            app.add_data_layer();
        }
        if every_provider {
            let entries = app.layers.imagery_catalogue.catalogue.entries.clone();
            app.layers.enable_all_catalogue_imagery(&entries);
        }
        app.open_imagery_picker();
        if every_provider {
            app.layers.imagery_catalogue.picker_show_all = true;
            app.layers.imagery_catalogue.picker_scroll_end = true;
        }
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, height));
        let mut texts = Vec::new();
        for _ in 0..3 {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            let mut output = ctx.run_ui(input, |ui| app.show(ui));
            output.textures_delta.clear();
            texts.clear();
            collect_texts(&output.shapes, &mut texts);
        }
        (ctx, texts)
    }

    fn has_text(texts: &[TextShape], wanted: &str) -> bool {
        texts.iter().any(|(_, text, _)| text == wanted)
    }

    /// Two worldwide providers: one serves zoom 5-12, the other stops at 8.
    const ZOOM_FIXTURE: &str = r#"{"type":"FeatureCollection","features":[
        {"type":"Feature","properties":{"id":"in","name":"Inside Range","type":"tms",
         "url":"https://in.test/{z}/{x}/{y}.png","min_zoom":5,"max_zoom":12},"geometry":null},
        {"type":"Feature","properties":{"id":"out","name":"Too High","type":"tms",
         "url":"https://out.test/{z}/{x}/{y}.png","max_zoom":8},"geometry":null}
    ]}"#;

    /// Runs the shell with the picker open on a custom catalogue and returns
    /// the last frame's texts.
    fn run_picker_body(body: &str, zoom: f64, show_all: bool) -> Vec<TextShape> {
        let mut app = crate::app::RosmApp::new(rosm_core::model::DataSet::default());
        app.layers
            .imagery_catalogue
            .install_body(body, 1_700_000_000)
            .unwrap();
        app.map.zoom = zoom;
        app.open_imagery_picker();
        app.layers.imagery_catalogue.picker_show_all = show_all;
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let mut texts = Vec::new();
        for _ in 0..3 {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            let mut output = ctx.run_ui(input, |ui| app.show(ui));
            output.textures_delta.clear();
            texts.clear();
            collect_texts(&output.shapes, &mut texts);
        }
        texts
    }

    #[test]
    fn the_picker_hides_providers_outside_their_zoom_range() {
        // tile_zoom(728) is 10: Inside Range serves it, Too High stops at 8.
        let texts = run_picker_body(ZOOM_FIXTURE, 728.0, false);
        assert!(has_text(&texts, "Inside Range"), "{texts:?}");
        assert!(!has_text(&texts, "Too High"), "the provider above its max_zoom is hidden");
        assert!(has_text(&texts, "1 hidden at this zoom"), "{texts:?}");

        // The override reveals it, greyed with the reason, never enabled.
        let texts = run_picker_body(ZOOM_FIXTURE, 728.0, true);
        assert!(has_text(&texts, "Too High"), "{texts:?}");
        assert!(
            texts
                .iter()
                .any(|(_, text, _)| text.contains("Only available up to zoom 8")),
            "{texts:?}"
        );
        assert!(has_text(
            &texts,
            "Providers outside their zoom range stay greyed with the reason"
        ));
        // Inside the range the provider is listed without a hidden line.
        let texts = run_picker_body(ZOOM_FIXTURE, 100.0, false);
        assert!(has_text(&texts, "Too High"), "tile_zoom(100) is 7, inside 0-8");
        assert!(!has_text(&texts, "1 hidden at this zoom"));
    }

    #[test]
    fn the_imagery_menu_counts_providers_hidden_at_this_zoom() {
        let mut app = crate::app::RosmApp::new(rosm_core::model::DataSet::default());
        app.layers
            .imagery_catalogue
            .install_body(ZOOM_FIXTURE, 1_700_000_000)
            .unwrap();
        // tile_zoom(728) is 10; Too High stops at 8.
        app.map.zoom = 728.0;
        app.shell.open_imagery_menu = true;
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 800.0));
        let mut texts = Vec::new();
        for _ in 0..3 {
            let mut input = egui::RawInput::default();
            input.screen_rect = Some(screen);
            let mut output = ctx.run_ui(input, |ui| app.show(ui));
            output.textures_delta.clear();
            texts.clear();
            collect_texts(&output.shapes, &mut texts);
        }
        assert!(has_text(&texts, "1 hidden at this zoom"), "{texts:?}");
        assert!(has_text(&texts, "Add imagery…"), "{texts:?}");
    }

    #[test]
    fn the_picker_keeps_its_action_row_visible_at_desktop_sizes() {
        // Bremen-sized downloaded area: only worldwide providers cover it in
        // the fixture, and the unsupported Bing type is hidden, so 2 of 13
        // remain.
        let extent = [52.8, 8.3, 53.0, 8.5];
        let cases = [
            (1280.0_f32, 800.0_f32, false, Some(extent)),
            (1024.0, 700.0, false, Some(extent)),
            (1280.0, 800.0, true, Some(extent)),
            (1024.0, 700.0, true, Some(extent)),
            // No downloaded area: the worldwide-only note and the override.
            (1280.0, 800.0, false, None),
            (1024.0, 700.0, false, None),
        ];
        for (width, height, every_provider, extent) in cases {
            let (ctx, texts) = run_picker(width, height, every_provider, extent);
            let window = ctx
                .memory(|memory| {
                    memory.area_rect(egui::Id::unique(("floating-window", "imagery_picker")))
                })
                .unwrap_or_else(|| panic!("the picker window is shown at {width}x{height}"));
            assert!(
                window.bottom() <= height + 1.0,
                "{window:?} is outside {width}x{height}"
            );
            for label in ["Custom URL…", "Update imagery list", "Imagery preferences"] {
                let (_, _, rect) = texts
                    .iter()
                    .find(|(_, text, _)| text == label)
                    .unwrap_or_else(|| {
                        panic!("{label:?} is not painted at {width}x{height}")
                    });
                assert!(
                    rect.bottom() <= window.bottom() + 1.0,
                    "{label:?} at {rect:?} is below the window {window:?} at {width}x{height} \
                     (every provider: {every_provider})"
                );
                assert!(rect.top() >= window.top() - 1.0, "{label:?} above the window");
                assert!(rect.bottom() <= height + 1.0, "{label:?} below the screen");
            }
            if every_provider {
                assert!(
                    texts.iter().any(|(_, text, _)| text.starts_with("13 provider(s)")),
                    "the count line with the override on at {width}x{height}"
                );
            } else {
                assert!(
                    has_text(&texts, "2 of 13 providers available for this area"),
                    "the filtered count line at {width}x{height}"
                );
            }
            if extent.is_none() {
                assert!(has_text(
                    &texts,
                    "No downloaded area - showing worldwide coverage only"
                ));
                assert!(has_text(&texts, "Show all providers anyway"));
            } else {
                assert!(!has_text(
                    &texts,
                    "No downloaded area - showing worldwide coverage only"
                ));
            }
        }
    }
}
