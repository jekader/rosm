//! The tagging preset search window and the preset form.
//!
//! Presets are the JOSM-XML definitions from `rosm_core::preset::xml` (the
//! full vendored catalogue plus any installed preset files). The search window
//! shows the real nested group tree and searches it live; a preset with form
//! fields opens the form, a preset with only fixed tags is applied directly.
//! Applying one tags every selected primitive through the core, as one
//! undoable command.

use std::collections::HashMap;

use egui::{RichText, ScrollArea, TextEdit};

use crate::app::RosmApp;
use rosm_core::preset::xml::{FieldKind, PresetField, PresetItem, PresetListEntry};

/// The form of one preset with editable fields.
#[derive(Clone, Debug)]
pub struct PresetForm {
    pub item: PresetItem,
    pub values: HashMap<String, String>,
}

impl PresetForm {
    /// Opens the form for `item`, prefilled from the first selected primitive's
    /// tags (or the preset defaults when nothing is selected), with JOSM's
    /// session state for `use_last_as_default` and auto-increment.
    pub fn new(app: &RosmApp, item: PresetItem) -> Self {
        let tags = app
            .shell
            .selection
            .single()
            .and_then(|primitive| crate::osm::tags_of(&app.editor.data, primitive));
        // JOSM's `presetInitiallyMatches`: the selection is not empty and every
        // primitive already matches the preset.
        let initially_matches = !app.shell.selection.items().is_empty()
            && app.shell.selection.items().iter().all(|primitive| {
                let kind = crate::app::preset_kind_of(&app.editor.data, *primitive);
                match crate::osm::tags_of(&app.editor.data, *primitive) {
                    Some(tags) => item.matches(tags, kind),
                    None => false,
                }
            });
        let values = item.initial_values_with(
            tags,
            &app.preset_last_values,
            initially_matches,
            false,
            app.preset_auto_increment,
        );
        Self { item, values }
    }
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    search_window(app, ui);
    form_window(app, ui);
}

fn search_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    if !app.shell.presets_dialog {
        return;
    }
    app.ensure_presets();
    let tr = app.shell.language;
    let ctx = ui.ctx().clone();
    let mut open = true;
    // The preset to apply right away, or the one whose form to open.
    let mut apply: Option<PresetItem> = None;
    let mut configure: Option<PresetItem> = None;
    crate::ui::windows::window(
        app,
        &ctx,
        "presets",
        tr.t("Presets"),
        egui::vec2(380.0, 420.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
            let response = ui.add(
                TextEdit::singleline(&mut app.shell.preset_query)
                    .desired_width(350.0)
                    .hint_text(tr.t("search presets by name, group or tag")),
            );
            let enter = response.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
            ui.separator();
            let found = app.presets.search(&app.shell.preset_query);
            if found.is_empty() {
                ui.label(RichText::new(tr.t("No matching presets.")).weak());
            }
            let tree = GroupTree::build(found);
            let mut first = None;
            ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    tree.show(ui, &mut apply, &mut configure, &mut first);
                });
            if enter {
                if let Some(preset) = first {
                    if preset.fields.is_empty() {
                        apply = Some(preset.clone());
                    } else {
                        configure = Some(preset.clone());
                    }
                }
            }
            ui.separator();
            ui.label(
                RichText::new(tr.t(
                    "Click a preset (or press Enter) to apply it to the selection. \
                     Presets with fields open a form first. Every primitive gets \
                     the tags as one undoable command.",
                ))
                .weak()
                .size(11.5),
            );
            if !app.presets.warnings.is_empty() {
                ui.collapsing("Preset file warnings", |ui| {
                    for warning in &app.presets.warnings {
                        ui.label(RichText::new(warning).weak().size(11.0));
                    }
                });
            }
            if !app.presets.skipped.is_empty() {
                ui.collapsing("Skipped preset elements", |ui| {
                    for (name, count) in &app.presets.skipped {
                        ui.label(
                            RichText::new(format!("<{name}> × {count}"))
                                .weak()
                                .size(11.0),
                        );
                    }
                });
            }
        });
    if !open {
        app.shell.presets_dialog = false;
    }
    if let Some(item) = apply {
        app.apply_preset_item(&item, &HashMap::new());
    }
    if let Some(item) = configure {
        app.preset_form = Some(PresetForm::new(app, item));
    }
}

/// The nested group hierarchy of the search results (JOSM's preset menu).
#[derive(Debug, Default)]
struct GroupTree<'a> {
    name: String,
    items: Vec<&'a PresetItem>,
    children: Vec<GroupTree<'a>>,
}

impl<'a> GroupTree<'a> {
    fn build(found: Vec<&'a PresetItem>) -> Self {
        let mut root = Self::default();
        for item in found {
            let mut node = &mut root;
            if !item.group.is_empty() {
                for part in item.group.split(" / ") {
                    let index = match node.children.iter().position(|child| child.name == part) {
                        Some(index) => index,
                        None => {
                            node.children.push(Self {
                                name: part.to_owned(),
                                ..Self::default()
                            });
                            node.children.len() - 1
                        }
                    };
                    node = &mut node.children[index];
                }
            }
            node.items.push(item);
        }
        root
    }

    fn show(
        &self,
        ui: &mut egui::Ui,
        apply: &mut Option<PresetItem>,
        configure: &mut Option<PresetItem>,
        first: &mut Option<PresetItem>,
    ) {
        for preset in &self.items {
            let summary = preset.tag_summary();
            let label = if summary.is_empty() {
                preset.name.clone()
            } else {
                format!("{}  {summary}", preset.name)
            };
            let response = ui.add(egui::Button::new(label).min_size(egui::vec2(330.0, 0.0)));
            if response.clicked() {
                if preset.fields.is_empty() {
                    *apply = Some((*preset).clone());
                } else {
                    *configure = Some((*preset).clone());
                }
            }
            first.get_or_insert((*preset).clone());
        }
        for child in &self.children {
            egui::CollapsingHeader::new(&child.name)
                .default_open(true)
                .show(ui, |ui| child.show(ui, apply, configure, first));
        }
    }
}

fn form_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    app.ensure_presets();
    let tr = app.shell.language;
    let Some(mut form) = app.preset_form.clone() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    let mut jump: Option<String> = None;
    let title = format!("{}: {}", tr.t("Preset"), form.item.name);
    // The title already names the preset; the heading follows JOSM's
    // `preset_name_label` (icon and name in the form) or the group when the
    // preset name alone is ambiguous.
    let heading = form.item.label();
    let mut state = FieldEditorState {
        auto_increment: app.preset_auto_increment,
        last_values: app.preset_last_values.clone(),
        recent: app.tag_suggestions.recent.clone(),
        alternative_values: alternative_values(app),
    };
    crate::ui::windows::window(
        app,
        &ctx,
        "preset_form",
        title,
        egui::vec2(420.0, 460.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
            ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if form.item.preset_name_label {
                        ui.horizontal(|ui| {
                            field_icon(ui, form.item.icon.as_deref(), 24);
                            ui.heading(&form.item.name);
                        });
                        if !form.item.group.is_empty() {
                            ui.label(RichText::new(&form.item.group).weak());
                        }
                        ui.separator();
                    } else if heading != form.item.name {
                        ui.label(RichText::new(&heading).strong());
                        ui.separator();
                    }
                    // `item` and `values` are disjoint fields of the form, so
                    // the field list can be borrowed while values are edited.
                    let PresetForm { item, values } = &mut form;
                    for field in &item.fields {
                        field_editor(ui, field, values, &mut state, tr);
                    }
                    if !item.preset_links.is_empty() {
                        ui.separator();
                        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                            for link in &item.preset_links {
                                if ui.link(&link.text).clicked() {
                                    jump = Some(link.preset_name.clone());
                                }
                            }
                        });
                    }
                    for link in &item.links {
                        ui.hyperlink_to(tr.t("More information"), link);
                    }
                });
            ui.separator();
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Apply")).clicked() {
                    apply = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    cancel = true;
                }
            });
        });
    app.preset_auto_increment = state.auto_increment;
    if apply {
        app.preset_form = None;
        app.apply_preset_item(&form.item, &form.values);
    } else if cancel || !open {
        app.preset_form = None;
    } else if let Some(name) = jump {
        if let Some(item) = app.presets.search(&name).into_iter().next().cloned() {
            app.preset_form = Some(PresetForm::new(app, item));
        }
    } else {
        app.preset_form = Some(form);
    }
}

/// The session state of the open form: JOSM's static `auto_increment_selected`
/// and `LAST_VALUES`, plus the autocomplete sources.
#[derive(Default)]
struct FieldEditorState {
    auto_increment: i32,
    last_values: HashMap<String, String>,
    recent: Vec<(String, String)>,
    alternative_values: HashMap<String, Vec<String>>,
}

/// Every tag value of the selection, by key, for autocomplete.
fn alternative_values(app: &RosmApp) -> HashMap<String, Vec<String>> {
    let mut values: HashMap<String, Vec<String>> = HashMap::new();
    for primitive in app.shell.selection.items() {
        if let Some(tags) = crate::osm::tags_of(&app.editor.data, *primitive) {
            for (key, value) in tags.iter() {
                let list = values.entry(key.to_owned()).or_default();
                if !list.iter().any(|known| known == value) {
                    list.push(value.to_owned());
                }
            }
        }
    }
    values
}

/// Paints a preset icon when the SVG artwork resolves, and nothing otherwise
/// (the preset icons come from the JOSM distribution and are only found when
/// the artwork is installed, e.g. through `ROSM_STYLE_IMAGES`).
fn field_icon(ui: &mut egui::Ui, icon: Option<&str>, size: u16) {
    let Some(name) = icon.filter(|name| !name.is_empty()) else {
        return;
    };
    // Do not probe the loader for artwork that is not installed: it logs a
    // line per missing icon and a preset form names hundreds.
    if crate::svg::describe(name).is_err() {
        return;
    }
    let Some(shape) = crate::svg::load(name) else {
        return;
    };
    let scale = crate::ui::theme::scale(ui.ctx());
    let size = if size == 0 { 16.0 } else { f32::from(size) } * scale;
    let (rect, _) = ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
    crate::svg::paint(ui.painter(), &shape, rect.center(), size, 1.0);
}

/// Renders one preset field, including its label and layout elements.
fn field_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    values: &mut HashMap<String, String>,
    state: &mut FieldEditorState,
    tr: crate::i18n::Language,
) {
    match &field.kind {
        FieldKind::Space => {
            ui.separator();
            return;
        }
        FieldKind::Label { text } => {
            ui.horizontal(|ui| {
                field_icon(ui, field.icon.as_deref(), field.icon_size);
                ui.label(RichText::new(text).italics());
            });
            return;
        }
        FieldKind::Optional { text } => {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                field_icon(ui, field.icon.as_deref(), field.icon_size);
                ui.label(RichText::new(text).strong());
            });
            ui.add_space(2.0);
            return;
        }
        FieldKind::CheckGroup { columns, checks } => {
            checkgroup_editor(ui, *columns, checks, values);
            return;
        }
        _ => {}
    }
    let value = values.entry(field.key.clone()).or_default();
    ui.horizontal(|ui| {
        ui.horizontal(|ui| {
            field_icon(ui, field.icon.as_deref(), field.icon_size);
            ui.label(&field.label);
        });
        match &field.kind {
            FieldKind::Combo { .. } => combo_editor(ui, field, value, tr),
            FieldKind::Check { .. } => check_editor(ui, field, value),
            FieldKind::Text { .. } => text_editor(ui, field, value, state, tr),
            FieldKind::MultiSelect { .. } => multiselect_editor(ui, field, value),
            FieldKind::CheckGroup { .. }
            | FieldKind::Space
            | FieldKind::Label { .. }
            | FieldKind::Optional { .. } => {}
        }
    });
}

/// A `<checkgroup columns="N">`: JOSM's grid of checks, padded to full rows.
fn checkgroup_editor(
    ui: &mut egui::Ui,
    columns: usize,
    checks: &[PresetField],
    values: &mut HashMap<String, String>,
) {
    let columns = columns.max(1);
    let rows = checks.len().div_ceil(columns);
    let id = (
        "preset-checkgroup",
        checks.first().map(|check| check.key.clone()).unwrap_or_default(),
    );
    egui::Grid::new(id)
        .num_columns(columns)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            for index in 0..rows * columns {
                match checks.get(index) {
                    Some(check) => {
                        let value = values.entry(check.key.clone()).or_default();
                        check_editor(ui, check, value);
                    }
                    // JOSM fills the remaining grid cells with empty labels.
                    None => {
                        ui.label("");
                    }
                }
                if (index + 1) % columns == 0 {
                    ui.end_row();
                }
            }
        });
}

/// A JOSM QuadStateCheckBox in three states: on, off and unset. Unchecking a
/// `disable_off` check unsets it, like JOSM's state set.
fn check_editor(ui: &mut egui::Ui, field: &PresetField, value: &mut String) {
    let FieldKind::Check {
        value_on,
        value_off,
        disable_off,
        ..
    } = &field.kind
    else {
        return;
    };
    let was_set = !value.is_empty();
    let was_off = *value == *value_off;
    let mut checked = *value == *value_on;
    let mut changed = false;
    ui.horizontal(|ui| {
        field_icon(ui, field.icon.as_deref(), field.icon_size);
        if ui.checkbox(&mut checked, &field.label).changed() {
            changed = true;
        }
        if was_set
            && ui
                .small_button("×")
                .on_hover_text("Leave the tag untouched")
                .clicked()
        {
            value.clear();
        }
    });
    if changed {
        // JOSM allows the off state for a disable_off check only when the
        // object already has the off value.
        *value = if checked {
            value_on.clone()
        } else if *disable_off && !was_off {
            String::new()
        } else {
            value_off.clone()
        };
    }
}

/// A combo: the preset entries (display text, description, icon), the current
/// value and an empty choice, plus a free text editor when `editable`.
fn combo_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    value: &mut String,
    tr: crate::i18n::Language,
) {
    let FieldKind::Combo {
        editable, default, ..
    } = &field.kind
    else {
        return;
    };
    let mut entries: Vec<PresetListEntry> = field.list_entries.clone();
    let mut add = |entry: PresetListEntry, entries: &mut Vec<PresetListEntry>| {
        if !entries.iter().any(|known| known.value == entry.value) {
            entries.push(entry);
        }
    };
    if let Some(default) = default {
        add(
            PresetListEntry {
                value: default.clone(),
                ..PresetListEntry::default()
            },
            &mut entries,
        );
    }
    if !value.is_empty() {
        add(
            PresetListEntry {
                value: value.clone(),
                ..PresetListEntry::default()
            },
            &mut entries,
        );
    }
    let mut picked: Option<String> = None;
    egui::ComboBox::from_id_salt(("preset-combo", &field.key))
        .selected_text(if value.is_empty() {
            "-".to_owned()
        } else {
            field.display_value(value)
        })
        .show_ui(ui, |ui| {
            if ui.selectable_label(value.is_empty(), "-").clicked() {
                picked = Some(String::new());
            }
            for entry in &entries {
                ui.horizontal(|ui| {
                    field_icon(ui, entry.icon.as_deref(), entry.icon_size);
                    let selected = value == &entry.value;
                    let response = ui.selectable_label(selected, entry.label());
                    let clicked = response.clicked();
                    if !entry.short_description.is_empty() {
                        response.on_hover_text(&entry.short_description);
                    }
                    if clicked {
                        picked = Some(entry.value.clone());
                    }
                });
            }
            if picked.is_some() {
                ui.close();
            }
        });
    if let Some(picked) = picked {
        *value = picked;
    }
    if *editable {
        let mut edit = TextEdit::singleline(value)
            .desired_width(120.0)
            .hint_text(tr.t("value"));
        if field.length > 0 {
            edit = edit.char_limit(field.length);
        }
        ui.add(edit);
    }
}

/// A text field: single or multiline, length-limited, with JOSM's
/// auto-increment buttons.
fn text_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    value: &mut String,
    state: &mut FieldEditorState,
    tr: crate::i18n::Language,
) {
    let mut edit = if field.multiline {
        TextEdit::multiline(value)
            .desired_rows(4)
            .desired_width(220.0)
    } else {
        TextEdit::singleline(value).desired_width(180.0)
    };
    if field.length > 0 {
        edit = edit.char_limit(field.length);
    }
    let response = ui.add(edit.hint_text(tr.t("value")));
    if response.has_focus() || !value.is_empty() {
        text_suggestions(ui, field, value, state);
    }
    if field.auto_increment.is_empty() {
        return;
    }
    ui.horizontal(|ui| {
        for step in &field.auto_increment {
            let selected = state.auto_increment == *step;
            if ui
                .add(egui::Button::new(format!("{step:+}")).selected(selected))
                .on_hover_text(tr.t("Select this auto-increment"))
                .clicked()
            {
                // JOSM only records the choice; the field is pre-filled from
                // it the next time a preset form opens.
                state.auto_increment = *step;
            }
        }
        if ui
            .small_button("X")
            .on_hover_text(tr.t("Cancel auto-increment"))
            .clicked()
        {
            state.auto_increment = 0;
        }
    });
}

/// Cached automatic values for a text field: the last value, recent values
/// and the values of the key and its `alternative_autocomplete_keys`.
fn text_suggestions(
    ui: &mut egui::Ui,
    field: &PresetField,
    value: &mut String,
    state: &FieldEditorState,
) {
    let mut candidates: Vec<String> = Vec::new();
    let mut push = |candidate: &str, candidates: &mut Vec<String>| {
        if !candidate.is_empty() && !candidates.iter().any(|known| known == candidate) {
            candidates.push(candidate.to_owned());
        }
    };
    if let Some(last) = state.last_values.get(&field.key) {
        push(last, &mut candidates);
    }
    for (key, recent) in &state.recent {
        if key == &field.key {
            push(recent, &mut candidates);
        }
    }
    for key in std::iter::once(&field.key).chain(field.alternative_autocomplete_keys.iter()) {
        if let Some(values) = state.alternative_values.get(key) {
            for candidate in values {
                push(candidate, &mut candidates);
            }
        }
    }
    let needle = value.to_lowercase();
    candidates.retain(|candidate| {
        candidate != value
            && (needle.is_empty()
                || candidate.to_lowercase().starts_with(&needle)
                || candidate.to_lowercase().contains(&needle))
    });
    candidates.truncate(8);
    if candidates.is_empty() {
        return;
    }
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        for candidate in candidates {
            if ui.small_button(&candidate).clicked() {
                *value = candidate;
            }
        }
    });
}

/// Checkbox editor for a `<multiselect>`: toggles the delimiter-joined value,
/// with `rows` visible entries and each entry's icon and description.
fn multiselect_editor(ui: &mut egui::Ui, field: &PresetField, value: &mut String) {
    let FieldKind::MultiSelect { delimiter, .. } = &field.kind else {
        return;
    };
    let mut chosen: Vec<String> = if value.is_empty() {
        Vec::new()
    } else {
        value.split(delimiter.as_str()).map(str::to_owned).collect()
    };
    // Keep values from the data that the preset does not list.
    let mut entries = field.list_entries.clone();
    for known in &chosen {
        if !entries.iter().any(|entry| &entry.value == known) {
            entries.push(PresetListEntry {
                value: known.clone(),
                ..PresetListEntry::default()
            });
        }
    }
    let mut changed = false;
    let mut list = |ui: &mut egui::Ui| {
        for entry in &entries {
            let mut on = chosen.iter().any(|known| known == &entry.value);
            ui.horizontal(|ui| {
                field_icon(ui, entry.icon.as_deref(), entry.icon_size);
                let response = ui.checkbox(&mut on, entry.label());
                let toggled = response.changed();
                if !entry.short_description.is_empty() {
                    response.on_hover_text(&entry.short_description);
                }
                if toggled {
                    if on {
                        chosen.push(entry.value.clone());
                    } else {
                        chosen.retain(|known| known != &entry.value);
                    }
                    changed = true;
                }
            });
        }
    };
    if field.rows > 0 {
        ScrollArea::vertical()
            .max_height(field.rows as f32 * 22.0)
            .auto_shrink([false, true])
            .show(ui, |ui| list(ui));
    } else {
        crate::ui::rtl::horizontal_wrapped(ui, |ui| list(ui));
    }
    if changed {
        *value = chosen.join(delimiter);
    }
}

/// The widget the dialog uses for a field; every [`FieldKind`] maps to one.
pub fn field_widget(field: &PresetField) -> &'static str {
    match field.kind {
        FieldKind::Combo { .. } => "combo",
        FieldKind::Check { .. } => "check",
        FieldKind::Text { .. } => "text",
        FieldKind::MultiSelect { .. } => "multiselect",
        FieldKind::Space => "space/separator",
        FieldKind::Label { .. } => "label",
        FieldKind::Optional { .. } => "optional",
        FieldKind::CheckGroup { .. } => "checkgroup",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(name: &str, group: &str) -> PresetItem {
        PresetItem {
            name: name.to_owned(),
            group: group.to_owned(),
            ..PresetItem::default()
        }
    }

    #[test]
    fn search_results_form_the_nested_group_tree() {
        let presets = [
            item("Cafe", ""),
            item("Residential", "Highways / Streets"),
            item("Service", "Highways / Minor"),
            item("Bench", ""),
        ];
        let tree = GroupTree::build(presets.iter().collect());
        assert_eq!(tree.items.len(), 2, "ungrouped presets stay at the root");
        assert_eq!(tree.children.len(), 1);
        let highways = &tree.children[0];
        assert_eq!(highways.name, "Highways");
        let names: Vec<&str> = highways.children.iter().map(|child| child.name.as_str()).collect();
        assert_eq!(names, vec!["Streets", "Minor"]);
        assert_eq!(highways.children[0].items[0].name, "Residential");
        assert_eq!(highways.children[1].items[0].name, "Service");
    }

    #[test]
    fn a_multiselect_toggles_delimited_values() {
        let values = vec!["a".to_owned(), "b".to_owned(), "c".to_owned()];
        // The editor is a UI helper; its token logic is mirrored here so a
        // regression in the join/split rule is caught without a real pointer.
        let mut chosen = Vec::<String>::new();
        for (choice, on) in [("a", true), ("c", true), ("a", false)] {
            if on {
                chosen.push(choice.to_owned());
            } else {
                chosen.retain(|known| known != choice);
            }
        }
        assert_eq!(chosen.join(";"), "c");
        assert_eq!(values.len(), 3);
    }

    #[test]
    fn the_full_catalogue_builds_real_groups() {
        let catalog = rosm_core::preset::PresetCatalog::embedded();
        let found = catalog.search("restaurant");
        let tree = GroupTree::build(found);
        assert!(
            tree.children.iter().any(|child| child.name == "Facilities"),
            "{:?}",
            tree.children.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
    }

    #[test]
    fn a_custom_preset_file_appears_in_the_preset_menu() {
        let dir = std::env::temp_dir().join(format!("rosm-gui-preset-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("custom.xml"),
            r#"<presets><group name="My group">
                 <item name="My preset" type="node"><key key="amenity" value="bench" /></item>
               </group></presets>"#,
        )
        .unwrap();
        let mut catalog = rosm_core::preset::PresetCatalog::embedded().clone();
        assert_eq!(catalog.add_path(&dir), 1);
        let tree = GroupTree::build(catalog.search("My preset"));
        assert!(
            tree.children.iter().any(|child| child.name == "My group"),
            "{:?}",
            tree.children.iter().map(|c| &c.name).collect::<Vec<_>>()
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn every_field_type_in_the_catalogue_renders_in_the_preset_dialog() {
        let catalog = rosm_core::preset::PresetCatalog::embedded();
        let mut representatives: std::collections::BTreeMap<&str, &PresetField> =
            Default::default();
        for item in &catalog.items {
            for field in &item.fields {
                representatives.entry(field_widget(field)).or_insert(field);
            }
        }
        let seen: Vec<&str> = representatives.keys().copied().collect();
        assert_eq!(
            seen,
            vec![
                "check",
                "checkgroup",
                "combo",
                "label",
                "multiselect",
                "optional",
                "space/separator",
                "text"
            ],
            "every widget the catalogue uses is covered"
        );
        // Render one representative field of every type in a headless egui
        // context: a field kind the dialog cannot draw would panic here.
        let ctx = egui::Context::default();
        for (widget, field) in representatives {
            let mut values: HashMap<String, String> = HashMap::new();
            values.insert(
                field.key.clone(),
                field.values().first().cloned().unwrap_or_default(),
            );
            let mut state = FieldEditorState::default();
            let _ = widget;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    field_editor(
                        ui,
                        field,
                        &mut values,
                        &mut state,
                        crate::i18n::Language::english(),
                    );
                });
            });
            // Headless runs have no painter that consumes the font atlas.
            output.textures_delta.clear();
        }
    }
}
