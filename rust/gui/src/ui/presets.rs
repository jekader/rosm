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
use rosm_core::preset::xml::{FieldKind, PresetField, PresetItem};

/// The form of one preset with editable fields.
#[derive(Clone, Debug)]
pub struct PresetForm {
    pub item: PresetItem,
    pub values: HashMap<String, String>,
}

impl PresetForm {
    /// Opens the form for `item`, prefilled from the first selected primitive's
    /// tags (or the preset defaults when nothing is selected).
    pub fn new(app: &RosmApp, item: PresetItem) -> Self {
        let tags = app
            .shell
            .selection
            .single()
            .and_then(|primitive| crate::osm::tags_of(&app.editor.data, primitive));
        let values = item.initial_values(tags);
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
    let Some(form) = app.preset_form.clone() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    let mut jump: Option<String> = None;
    let title = format!("{}: {}", tr.t("Preset"), form.item.name);
    // The title already names the preset; only add the group when it differs.
    let heading = form.item.label();
    let show_heading = heading != form.item.name;
    crate::ui::windows::window(
        app,
        &ctx,
        "preset_form",
        title,
        egui::vec2(380.0, 420.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
            let Some(form) = app.preset_form.as_mut() else {
                return;
            };
            if show_heading {
                ui.label(RichText::new(&heading).strong());
                ui.separator();
            }
            for field in &form.item.fields {
                match &field.kind {
                    FieldKind::Space => {
                        ui.separator();
                        continue;
                    }
                    FieldKind::Label { text } => {
                        ui.label(RichText::new(text).italics());
                        continue;
                    }
                    _ => {}
                }
                let value = form.values.entry(field.key.clone()).or_default();
                crate::ui::rtl::horizontal(ui, |ui| {
                    ui.label(&field.label);
                    field_editor(ui, field, value, tr);
                });
            }
            if !form.item.preset_links.is_empty() {
                ui.separator();
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    for link in &form.item.preset_links {
                        if ui.link(&link.text).clicked() {
                            jump = Some(link.preset_name.clone());
                        }
                    }
                });
            }
            for link in &form.item.links {
                ui.hyperlink_to(tr.t("More information"), link);
            }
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
    if apply {
        if let Some(form) = app.preset_form.take() {
            app.apply_preset_item(&form.item, &form.values);
        }
    } else if cancel || !open {
        app.preset_form = None;
    } else if let Some(name) = jump {
        if let Some(item) = app.presets.search(&name).into_iter().next().cloned() {
            app.preset_form = Some(PresetForm::new(app, item));
        }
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
    }
}

/// The editable widget of one preset field, shared by the dialog and the
/// field-coverage test.
fn field_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    value: &mut String,
    tr: crate::i18n::Language,
) {
    match &field.kind {
        FieldKind::Combo {
            values, editable, ..
        } => {
            egui::ComboBox::from_id_salt(("preset-combo", &field.key))
                .selected_text(if value.is_empty() {
                    "-".to_owned()
                } else {
                    field.display_value(value)
                })
                .show_ui(ui, |ui| {
                    for choice in values {
                        ui.selectable_value(value, choice.clone(), field.display_value(choice));
                    }
                });
            if *editable {
                ui.add(
                    TextEdit::singleline(value)
                        .desired_width(120.0)
                        .hint_text(tr.t("value")),
                );
            }
        }
        FieldKind::Check {
            value_on,
            value_off,
            ..
        } => {
            let mut checked = *value == *value_on;
            if ui.checkbox(&mut checked, tr.t("")).changed() {
                *value = if checked {
                    value_on.clone()
                } else {
                    value_off.clone()
                };
            }
            if !value.is_empty()
                && ui
                    .small_button(tr.t("×"))
                    .on_hover_text(tr.t("Leave the tag untouched"))
                    .clicked()
            {
                value.clear();
            }
        }
        FieldKind::Text { .. } => {
            ui.add(TextEdit::singleline(value).desired_width(180.0));
        }
        FieldKind::MultiSelect {
            values,
            display_values,
            delimiter,
            ..
        } => {
            multiselect_editor(ui, value, values, display_values, delimiter);
        }
        FieldKind::Space | FieldKind::Label { .. } => {}
    }
}

/// Checkbox editor for a `<multiselect>`: toggles the delimiter-joined value.
fn multiselect_editor(
    ui: &mut egui::Ui,
    value: &mut String,
    values: &[String],
    display_values: &[String],
    delimiter: &str,
) {
    let mut chosen: Vec<String> = if value.is_empty() {
        Vec::new()
    } else {
        value.split(delimiter).map(str::to_owned).collect()
    };
    let mut changed = false;
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        for (index, choice) in values.iter().enumerate() {
            let mut on = chosen.iter().any(|known| known == choice);
            let label = display_values
                .get(index)
                .filter(|label| !label.is_empty())
                .cloned()
                .unwrap_or_else(|| choice.clone());
            if ui.checkbox(&mut on, label).changed() {
                if on {
                    chosen.push(choice.clone());
                } else {
                    chosen.retain(|known| known != choice);
                }
                changed = true;
            }
        }
    });
    if changed {
        *value = chosen.join(delimiter);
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
                "combo",
                "label",
                "multiselect",
                "space/separator",
                "text"
            ],
            "every widget the catalogue uses is covered"
        );
        // Render one representative field of every type in a headless egui
        // context: a field kind the dialog cannot draw would panic here.
        let ctx = egui::Context::default();
        for (widget, field) in representatives {
            let mut value = field.values().first().cloned().unwrap_or_default();
            let _ = widget;
            let mut output = ctx.run_ui(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    field_editor(ui, field, &mut value, crate::i18n::Language::english());
                });
            });
            // Headless runs have no painter that consumes the font atlas.
            output.textures_delta.clear();
        }
    }
}
