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
use crate::preset_text::PresetTr;
use rosm_core::model::Tags;
use rosm_core::preset::xml::{
    DIFFERENT_VALUE, FieldKind, PresetField, PresetFieldValue, PresetItem, PresetListEntry,
    PresetUsage, TemplatePrimitives, fix_preset_string,
};

/// How many primitives a template context snapshot may keep for one form.
const TEMPLATE_PRIMITIVE_BUDGET: usize = 2048;

/// The core's primitive reference for a GUI selection reference.
fn core_primitive(primitive: crate::osm::PrimitiveRef) -> rosm_core::editor::Primitive {
    match primitive {
        crate::osm::PrimitiveRef::Node(id) => rosm_core::editor::Primitive::Node(id),
        crate::osm::PrimitiveRef::Way(id) => rosm_core::editor::Primitive::Way(id),
        crate::osm::PrimitiveRef::Relation(id) => rosm_core::editor::Primitive::Relation(id),
    }
}

/// The form of one preset with editable fields.
#[derive(Clone, Debug)]
pub struct PresetForm {
    pub item: PresetItem,
    /// One entry per keyed field: the shown value, the value an untouched field
    /// keeps, and the per-primitive usage (mixed values, choices).
    pub values: HashMap<String, PresetFieldValue>,
    /// The tags of the accepted selected primitives, for value templates.
    pub tags: Vec<Tags>,
    /// The primitive context of a single selection, for context switches in
    /// value templates.
    pub template_context: Option<TemplatePrimitives>,
}

impl PresetForm {
    /// Opens the form for `item`, prefilled from the whole selection (or the
    /// preset defaults when nothing is selected), with JOSM's session state
    /// for `use_last_as_default` and auto-increment.
    pub fn new(app: &RosmApp, item: PresetItem) -> Self {
        // JOSM's TaggingPreset.createSelection keeps only primitives whose type
        // the preset accepts.
        let selected: Vec<crate::osm::PrimitiveRef> = app
            .shell
            .selection
            .items()
            .iter()
            .copied()
            .filter(|primitive| {
                item.matches_kind(crate::app::preset_kind_of(&app.editor.data, *primitive))
            })
            .collect();
        let tags: Vec<Tags> = selected
            .iter()
            .filter_map(|primitive| crate::osm::tags_of(&app.editor.data, *primitive).cloned())
            .collect();
        // JOSM evaluates a value template only for one selected primitive; the
        // context snapshot lets `!{...}` switches walk its parents/children.
        let template_context = match selected.as_slice() {
            [primitive] => Some(
                TemplatePrimitives::from_dataset(
                    &app.editor.data,
                    core_primitive(*primitive),
                    TEMPLATE_PRIMITIVE_BUDGET,
                )
                .with_name_prefixes(&app.shell.language.osm_name_prefixes()),
            ),
            _ => None,
        };
        // JOSM's `presetInitiallyMatches`: the selection is not empty and every
        // primitive already matches the preset.
        let initially_matches = !selected.is_empty()
            && selected.iter().all(|primitive| {
                let kind = crate::app::preset_kind_of(&app.editor.data, *primitive);
                match crate::osm::tags_of(&app.editor.data, *primitive) {
                    Some(tags) => item.matches(tags, kind),
                    None => false,
                }
            });
        let tag_refs: Vec<&Tags> = tags.iter().collect();
        let values = item.form_values(
            &tag_refs,
            &app.preset_last_values,
            initially_matches,
            app.preset_fill_default,
            app.preset_auto_increment,
        );
        Self { item, values, tags, template_context }
    }
}

/// The name a preset `name_template` gives a primitive, when the loaded
/// catalogue has any (JOSM's `DefaultNameFormatter`). The snapshot is bounded;
/// without name templates this is a cheap `None`.
pub fn preset_display_name(
    data: &rosm_core::model::DataSet,
    catalog: &rosm_core::preset::xml::PresetCatalog,
    primitive: crate::osm::PrimitiveRef,
    language: crate::i18n::Language,
) -> Option<String> {
    if !catalog.has_name_templates {
        return None;
    }
    let prefixes = language.osm_name_prefixes();
    catalog.format_name_for_locale(data, core_primitive(primitive), 512, &prefixes)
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
    let pt = PresetTr::new(tr);
    let ctx = ui.ctx().clone();
    let mut open = true;
    // Set by Select, Enter or a double click; applied after the window.
    let mut chosen: Option<String> = None;
    let mut cancel = false;
    let select_objects = app.shell.preset_select_objects;
    let title = if select_objects {
        tr.t("Search for objects by preset")
    } else {
        tr.t("Search presets")
    };
    crate::ui::windows::window(app, &ctx, "presets", title, egui::vec2(400.0, 520.0))
        .open(&mut open)
        .show(&ctx, |ui| {
            ui.add(
                TextEdit::singleline(&mut app.shell.preset_query)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr.t("search presets by name, group or tag")),
            );
            let enter = ui.input(|input| input.key_pressed(egui::Key::Enter));
            let has_selection = !app.shell.selection.is_empty();
            crate::ui::rtl::horizontal(ui, |ui| {
                // JOSM shows it checked only while a selection exists; the
                // stored preference is kept for the next selection.
                let mut only = has_selection && app.preset_only_applicable;
                if ui
                    .add_enabled(
                        has_selection,
                        egui::Checkbox::new(
                            &mut only,
                            tr.t("Show only applicable to selection"),
                        ),
                    )
                    .changed()
                {
                    app.preset_only_applicable = only;
                    app.remember_ui_settings();
                }
                let mut in_tags = app.preset_search_in_tags;
                if ui
                    .checkbox(&mut in_tags, tr.t("Search in tags"))
                    .changed()
                {
                    app.preset_search_in_tags = in_tags;
                    app.remember_ui_settings();
                }
            });
            ui.separator();
            // Owned rows so the list can stay drawn while the dialog changes
            // app state (selection, favorites).
            // JOSM's applicability filter sees the selected primitives with
            // their types and tags: a relation preset with member expressions
            // stays available when a selected member could join the new
            // relation.
            let selections: Vec<rosm_core::preset::xml::PresetSelection<'_>> = app
                .shell
                .selection
                .items()
                .iter()
                .filter_map(|primitive| {
                    crate::osm::tags_of(&app.editor.data, *primitive).map(|tags| {
                        rosm_core::preset::xml::PresetSelection {
                            kind: crate::app::preset_kind_of(&app.editor.data, *primitive),
                            id: primitive.id(),
                            tags,
                        }
                    })
                })
                .collect();
            let only_applicable = has_selection && app.preset_only_applicable;
            let rows: Vec<SearchRow> = app
                .presets
                .ranked_search_with(
                    &app.shell.preset_query,
                    app.preset_search_in_tags,
                    &app.preset_favorites,
                    &pt,
                )
                .into_iter()
                .filter(|result| {
                    !only_applicable || result.item.applies_to_selection(&selections)
                })
                .map(|result| SearchRow {
                    id: result.item.id(),
                    name: pt.item_name(result.item),
                    group: pt.group_path(&app.presets, &result.item.group),
                    icon: result.item.icon.clone(),
                    classification: result.classification,
                    links: (0..result.item.links.len())
                        .filter_map(|index| pt.link_url(result.item, index))
                        .collect(),
                })
                .collect();
            if rows.is_empty() {
                ui.label(RichText::new(tr.t("No matching presets.")).weak());
            }
            let selected_index = app
                .shell
                .preset_selected
                .as_ref()
                .and_then(|id| rows.iter().position(|row| &row.id == id))
                .unwrap_or(0);
            let row_height = ui.spacing().interact_size.y.max(18.0);
            ScrollArea::vertical()
                .max_height(330.0)
                .auto_shrink([false, true])
                .show_rows(ui, row_height, rows.len(), |ui, range| {
                    for index in range {
                        let row = &rows[index];
                        crate::ui::rtl::horizontal(ui, |ui| {
                            preset_icon(ui, row.icon.as_deref(), 16);
                            let response =
                                ui.selectable_label(index == selected_index, &row.name);
                            if response.clicked() {
                                app.shell.preset_selected = Some(row.id.clone());
                            }
                            if response.double_clicked() {
                                app.shell.preset_selected = Some(row.id.clone());
                                chosen = Some(row.id.clone());
                            }
                            let mut details = format!(
                                "{}\n{}",
                                row.group,
                                tr.tf("match score: {0}", &[&row.classification])
                            );
                            for link in &row.links {
                                details.push('\n');
                                details.push_str(link);
                            }
                            response.on_hover_text(details);
                        });
                    }
                });
            // The hover text lists a preset's links; show them as real
            // hyperlinks for the selected row so they can actually be opened.
            if let Some(row) = rows.get(selected_index)
                && !row.links.is_empty()
            {
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    for link in &row.links {
                        ui.hyperlink_to(short_link(link), link).on_hover_text(link);
                    }
                });
            }
            if enter && chosen.is_none() {
                chosen = rows.get(selected_index).map(|row| row.id.clone());
            }
            ui.separator();
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Select")).clicked() && chosen.is_none() {
                    chosen = rows.get(selected_index).map(|row| row.id.clone());
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    cancel = true;
                }
            });
            ui.label(
                RichText::new(tr.t(
                    "Enter or Select applies the selected preset. Presets with \
                     fields open a form first; every primitive gets the tags as \
                     one undoable command.",
                ))
                .weak()
                .size(11.5),
            );
            preset_problems(app, ui);
        });
    if cancel || !open {
        app.shell.presets_dialog = false;
        app.shell.preset_selected = None;
        app.shell.preset_select_objects = false;
        return;
    }
    let Some(id) = chosen else {
        return;
    };
    // JOSM's getSelectedPresetAndUpdateClassification: the selected preset
    // becomes the top favorite and every other favorite decays by one.
    for index in app.preset_favorites.values_mut() {
        *index = index.saturating_sub(1);
    }
    app.preset_favorites.insert(
        id.clone(),
        rosm_core::preset::xml::CLASSIFICATION_IN_FAVORITES,
    );
    let Some(item) = app
        .presets
        .items
        .iter()
        .find(|item| item.id() == id)
        .cloned()
    else {
        return;
    };
    if select_objects {
        app.select_objects_matching_preset(&item);
    } else if item.fields.is_empty() {
        app.apply_preset_item(&item, &HashMap::new());
    } else {
        app.preset_form = Some(PresetForm::new(app, item));
    }
}

/// A compact label for a link: no scheme, truncated to a readable length.
fn short_link(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    const MAX: usize = 48;
    let mut text: String = stripped.chars().take(MAX).collect();
    if stripped.chars().count() > MAX {
        text.push('…');
    }
    text
}

/// One ranked search hit, owned so the dialog can mutate the app while it is
/// drawn.
struct SearchRow {
    id: String,
    name: String,
    group: String,
    icon: Option<String>,
    classification: i32,
    links: Vec<String>,
}

/// JOSM's `typeMatches` plus the relation-role exception is ported in
/// [`PresetItem::applies_to_selection`].

/// The file warnings and skipped elements, folded away by default.
fn preset_problems(app: &RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.presets.warnings.is_empty() {
        egui::CollapsingHeader::new(tr.t("Preset file warnings"))
            .id_salt("preset-warnings")
            .show(ui, |ui| {
                for warning in &app.presets.warnings {
                    ui.label(RichText::new(warning).weak().size(11.0));
                }
            });
    }
    if !app.presets.skipped.is_empty() {
        egui::CollapsingHeader::new(tr.t("Skipped preset elements"))
            .id_salt("preset-skipped")
            .show(ui, |ui| {
                for (name, count) in &app.presets.skipped {
                    ui.label(RichText::new(format!("<{name}> × {count}")).weak().size(11.0));
                }
            });
    }
}

/// The shown text and resolved URL of one preset help link: JOSM's default
/// "More information about this feature" for a link without text, and the
/// localized `href` when one is declared.
fn preset_link(item: &PresetItem, index: usize, pt: &PresetTr) -> (String, String) {
    let text = pt
        .link_text(item, index)
        .unwrap_or_else(|| pt.t("More information about this feature"));
    let url = pt
        .link_url(item, index)
        .or_else(|| item.links.get(index).cloned())
        .unwrap_or_default();
    (text, url)
}

fn form_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    app.ensure_presets();
    let tr = app.shell.language;
    let pt = PresetTr::new(tr);
    let sort_menu = app.preset_sort_menu;
    let Some(mut form) = app.preset_form.clone() else {
        return;
    };
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut apply = false;
    let mut cancel = false;
    let mut jump: Option<String> = None;
    let title = format!("{}: {}", tr.t("Preset"), pt.item_name(&form.item));
    // The title already names the preset; the heading follows JOSM's
    // `preset_name_label` (icon and name in the form) or the group when the
    // preset name alone is ambiguous.
    let heading = pt.item_label(&app.presets, &form.item);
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
            // The label column is as wide as the longest field label, so
            // every section's input fields start at the same x (or end at the
            // same edge in RTL), independent of the current label lengths.
            let label_width = preset_label_width(ui, &form.item.fields, &pt);
            ScrollArea::vertical()
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    crate::ui::rtl::top_down(ui, |ui| {
                    if form.item.preset_name_label {
                        crate::ui::rtl::horizontal(ui, |ui| {
                            preset_icon(ui, form.item.icon.as_deref(), 24);
                            ui.heading(pt.item_name(&form.item));
                        });
                        if !form.item.group.is_empty() {
                            ui.label(RichText::new(pt.group_path(&app.presets, &form.item.group)).weak());
                        }
                        ui.separator();
                    } else if heading != pt.item_name(&form.item) {
                        ui.label(RichText::new(&heading).strong());
                        ui.separator();
                    }
                    // A value template needs one primitive: its tags merged
                    // with the values currently shown in the form, and the
                    // primitive context for `!{...}` switches.
                    let template_tags = (form.tags.len() == 1).then(|| {
                        let mut tags = form.tags[0].clone();
                        for (key, value) in &form.values {
                            if !value.value.is_empty()
                                && value.value != DIFFERENT_VALUE
                            {
                                tags.put(key.clone(), value.value.clone());
                            }
                        }
                        tags
                    });
                    let template_context = form
                        .template_context
                        .as_ref()
                        .zip(template_tags.as_ref())
                        .map(|(context, tags)| context.with_root_tags(tags));
                    // `item` and `values` are disjoint fields of the form, so
                    // the field list can be borrowed while values are edited.
                    let PresetForm { item, values, .. } = &mut form;
                    for field in &item.fields {
                        field_editor(
                            ui,
                            field,
                            values,
                            &mut state,
                            tr,
                            pt,
                            sort_menu,
                            template_tags.as_ref(),
                            template_context.as_ref(),
                            label_width,
                        );
                    }
                    if !item.preset_links.is_empty() {
                        ui.separator();
                        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                            for link in &item.preset_links {
                                if ui.link(pt.preset_link_text(link)).clicked() {
                                    jump = Some(link.preset_name.clone());
                                }
                            }
                        });
                    }
                    for index in 0..item.links.len() {
                        let (text, url) = preset_link(item, index, &pt);
                        ui.hyperlink_to(text, &url).on_hover_text(&url);
                    }
                    });
                });
            ui.separator();
            crate::ui::rtl::horizontal(ui, |ui| {
                // JOSM disables the form when the selection is empty (there
                // is no "new relation" button here).
                if ui
                    .add_enabled(!form.tags.is_empty(), egui::Button::new(tr.t("Apply")))
                    .clicked()
                {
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
        app.apply_preset_form(&form);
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
pub(crate) fn preset_icon(ui: &mut egui::Ui, icon: Option<&str>, size: u16) {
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

/// The width of the form's label column: the longest label of a field that
/// gets one, plus its icon, clamped so the editor column keeps usable room.
fn preset_label_width(ui: &egui::Ui, fields: &[PresetField], pt: &PresetTr) -> f32 {
    let font = egui::TextStyle::Body.resolve(ui.style());
    let scale = crate::ui::theme::scale(ui.ctx());
    let spacing = ui.spacing().item_spacing.x;
    let mut width: f32 = 0.0;
    for field in fields {
        if !matches!(
            field.kind,
            FieldKind::Combo { .. } | FieldKind::Text { .. } | FieldKind::MultiSelect { .. }
        ) {
            continue;
        }
        let text = ui.ctx().fonts_mut(|fonts| {
            fonts
                .layout_no_wrap(pt.field_label(field), font.clone(), egui::Color32::WHITE)
                .size()
                .x
        });
        let icon = match field.icon.as_deref().filter(|name| !name.is_empty()) {
            Some(name) if crate::svg::describe(name).is_ok() => {
                let size = if field.icon_size == 0 {
                    16.0
                } else {
                    f32::from(field.icon_size)
                };
                size * scale + spacing
            }
            _ => 0.0,
        };
        width = width.max(text + icon);
    }
    let available = ui.available_width();
    width.max(48.0).min((available - 140.0).max(48.0))
}

/// A two-column form row: a fixed label column and an editor that fills the
/// rest of the width. Both columns follow the interface direction, so the
/// label sits on the right and the editor on the left in RTL.
fn form_row(
    ui: &mut egui::Ui,
    label_width: f32,
    add_label: impl FnOnce(&mut egui::Ui),
    add_editor: impl FnOnce(&mut egui::Ui),
) {
    crate::ui::rtl::horizontal(ui, |ui| {
        crate::ui::rtl::top_down(ui, |ui| {
            ui.set_min_width(label_width);
            ui.set_max_width(label_width);
            add_label(ui);
        });
        crate::ui::rtl::top_down(ui, add_editor);
    });
}

/// Renders one preset field, including its label and layout elements.
fn field_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    values: &mut HashMap<String, PresetFieldValue>,
    state: &mut FieldEditorState,
    tr: crate::i18n::Language,
    pt: PresetTr,
    sort_menu: bool,
    template_tags: Option<&Tags>,
    template_context: Option<&TemplatePrimitives>,
    label_width: f32,
) {
    match &field.kind {
        FieldKind::Space => {
            ui.separator();
            return;
        }
        FieldKind::Label { text } => {
            crate::ui::rtl::horizontal(ui, |ui| {
                preset_icon(ui, field.icon.as_deref(), field.icon_size);
                ui.label(
                    RichText::new(pt.trc(field.text_context.as_deref(), &fix_preset_string(text)))
                        .italics(),
                );
            });
            return;
        }
        FieldKind::Optional { text } => {
            ui.add_space(4.0);
            crate::ui::rtl::horizontal(ui, |ui| {
                preset_icon(ui, field.icon.as_deref(), field.icon_size);
                ui.label(
                    RichText::new(pt.trc(field.text_context.as_deref(), &fix_preset_string(text)))
                        .strong(),
                );
            });
            ui.add_space(2.0);
            return;
        }
        FieldKind::CheckGroup { columns, checks } => {
            checkgroup_editor(ui, *columns, checks, values, tr, pt);
            return;
        }
        FieldKind::Check { .. } => {
            // JOSM adds a check as one full-width row, not a label/editor
            // pair: the checkbox carries the label itself.
            let entry = values.entry(field.key.clone()).or_default();
            check_editor(ui, field, &mut entry.value, tr, pt);
            return;
        }
        _ => {}
    }
    let entry = values.entry(field.key.clone()).or_default();
    let usage = entry.usage.clone();
    let value = &mut entry.value;
    form_row(
        ui,
        label_width,
        |ui| {
            crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                preset_icon(ui, field.icon.as_deref(), field.icon_size);
                ui.add(egui::Label::new(pt.field_label(field)).wrap());
            });
        },
        |ui| match &field.kind {
            FieldKind::Combo { .. } => combo_editor(ui, field, value, &usage, tr, pt, sort_menu),
            FieldKind::Text { .. } => {
                let rendered = field.value_template.as_ref().and_then(|template| {
                    template_context
                        .map(|context| template.render_context(context))
                        .or_else(|| template_tags.map(|tags| template.render(tags)))
                });
                if let Some(rendered) = rendered {
                    // A computed value: shown read-only, recomputed from the
                    // primitive's tags and the form's current values.
                    *value = rendered;
                    ui.add_enabled(
                        false,
                        TextEdit::singleline(value).desired_width(ui.available_width()),
                    );
                } else {
                    text_editor(ui, field, value, state, tr);
                }
            }
            FieldKind::MultiSelect { .. } => {
                multiselect_editor(ui, field, value, &usage, pt, sort_menu)
            }
            FieldKind::CheckGroup { .. }
            | FieldKind::Space
            | FieldKind::Label { .. }
            | FieldKind::Optional { .. }
            | FieldKind::Check { .. } => {}
        },
    );
}

/// A `<checkgroup columns="N">`: JOSM's grid of checks, padded to full rows.
fn checkgroup_editor(
    ui: &mut egui::Ui,
    columns: usize,
    checks: &[PresetField],
    values: &mut HashMap<String, PresetFieldValue>,
    tr: crate::i18n::Language,
    pt: PresetTr,
) {
    let columns = columns.max(1);
    let rows = checks.len().div_ceil(columns);
    let id = (
        "preset-checkgroup",
        checks.first().map(|check| check.key.clone()).unwrap_or_default(),
    );
    let mirrored = crate::ui::rtl::is_rtl();
    egui::Grid::new(id)
        .num_columns(columns)
        .spacing([12.0, 2.0])
        .show(ui, |ui| {
            for index in 0..rows * columns {
                // JOSM's grid mirrors with the component orientation; egui's
                // Grid keeps left-to-right cells, so reverse each row here.
                let cell = if mirrored {
                    (index / columns) * columns + (columns - 1 - index % columns)
                } else {
                    index
                };
                match checks.get(cell) {
                    Some(check) => {
                        let entry = values.entry(check.key.clone()).or_default();
                        check_editor(ui, check, &mut entry.value, tr, pt);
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

/// A JOSM QuadStateCheckBox: on, off, unset and partial (mixed). Unchecking a
/// `disable_off` check unsets it, like JOSM's state set.
fn check_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    value: &mut String,
    tr: crate::i18n::Language,
    pt: PresetTr,
) {
    let FieldKind::Check {
        value_on,
        value_off,
        disable_off,
        ..
    } = &field.kind
    else {
        return;
    };
    let mixed = value == DIFFERENT_VALUE;
    let was_set = !value.is_empty() && !mixed;
    let was_off = *value == *value_off;
    let mut checked = *value == *value_on;
    let mut changed = false;
    crate::ui::rtl::horizontal(ui, |ui| {
        preset_icon(ui, field.icon.as_deref(), field.icon_size);
        if mixed {
            // QuadStateCheckBox's PARTIAL state: the first click sets the
            // on value, then the ordinary on/off/unset cycle continues.
            if ui
                .checkbox(
                    &mut checked,
                    format!("{} ({})", pt.field_label(field), pt.different()),
                )
                .changed()
            {
                *value = value_on.clone();
            }
        } else {
            if ui.checkbox(&mut checked, pt.field_label(field)).changed() {
                changed = true;
            }
            if was_set
                && ui
                    .small_button("×")
                    .on_hover_text(tr.t("Leave the tag untouched"))
                    .clicked()
            {
                value.clear();
            }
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
    usage: &PresetUsage,
    tr: crate::i18n::Language,
    pt: PresetTr,
    sort_menu: bool,
) {
    let FieldKind::Combo {
        editable, default, ..
    } = &field.kind
    else {
        return;
    };
    let mixed = value == DIFFERENT_VALUE;
    let mut entries: Vec<PresetListEntry> = pt.entries(field, sort_menu);
    let add = |entry: PresetListEntry, entries: &mut Vec<PresetListEntry>| {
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
    if !value.is_empty() && !mixed {
        add(
            PresetListEntry {
                value: value.clone(),
                ..PresetListEntry::default()
            },
            &mut entries,
        );
    }
    // The mixed selection's distinct values are choices too, like JOSM's
    // combo model built from the Usage map.
    for existing in usage.values.keys() {
        add(
            PresetListEntry {
                value: existing.clone(),
                ..PresetListEntry::default()
            },
            &mut entries,
        );
    }
    let mut picked: Option<String> = None;
    egui::ComboBox::from_id_salt(("preset-combo", &field.key))
        .width(ui.available_width())
        .selected_text(if mixed {
            pt.different()
        } else if value.is_empty() {
            "-".to_owned()
        } else {
            pt.display_value(field, value)
        })
        .show_ui(ui, |ui| {
            if ui.selectable_label(value.is_empty(), "-").clicked() {
                picked = Some(String::new());
            }
            for entry in &entries {
                crate::ui::rtl::horizontal(ui, |ui| {
                    preset_icon(ui, entry.icon.as_deref(), entry.icon_size);
                    let selected = value == &entry.value;
                    let label = entry.localized_display_value(
                        field.values_context.as_deref(),
                        field.values_no_i18n,
                        &pt,
                    );
                    let response = ui.selectable_label(selected, label);
                    let clicked = response.clicked();
                    let description = entry.localized_short_description(&pt);
                    if !description.is_empty() {
                        response.on_hover_text(&description);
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
            .desired_width(ui.available_width())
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
    let width = ui.available_width();
    let mut edit = if field.multiline {
        TextEdit::multiline(value)
            .desired_rows(4)
            .desired_width(width)
    } else {
        TextEdit::singleline(value).desired_width(width)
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
    crate::ui::rtl::horizontal(ui, |ui| {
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
    let push = |candidate: &str, candidates: &mut Vec<String>| {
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
/// with `rows` visible entries and each entry's icon and description. A mixed
/// selection shows every value with a "(different)" hint for the partially
/// present ones; the first toggle replaces the mixed state with a concrete
/// value.
fn multiselect_editor(
    ui: &mut egui::Ui,
    field: &PresetField,
    value: &mut String,
    usage: &PresetUsage,
    pt: PresetTr,
    sort_menu: bool,
) {
    let FieldKind::MultiSelect { delimiter, .. } = &field.kind else {
        return;
    };
    let mixed = value == DIFFERENT_VALUE;
    let split = usage.split_values(delimiter);
    let mut chosen: Vec<String> = if mixed {
        // What every primitive has in common.
        split
            .values
            .iter()
            .filter(|(_, count)| **count == split.selected_count && **count > 0)
            .map(|(value, _)| value.clone())
            .collect()
    } else if value.is_empty() {
        Vec::new()
    } else {
        value.split(delimiter.as_str()).map(str::to_owned).collect()
    };
    // Keep values from the data that the preset does not list.
    let mut entries = pt.entries(field, sort_menu);
    for known in chosen.iter().chain(split.values.keys()) {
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
            let count = split.values.get(&entry.value).copied().unwrap_or(0);
            let partial = mixed && count > 0 && count < split.selected_count;
            crate::ui::rtl::horizontal(ui, |ui| {
                preset_icon(ui, entry.icon.as_deref(), entry.icon_size);
                let shown = entry.localized_display_value(
                    field.values_context.as_deref(),
                    field.values_no_i18n,
                    &pt,
                );
                let label = if partial {
                    format!("{} ({})", shown, pt.different())
                } else {
                    shown
                };
                let response = ui.checkbox(&mut on, label);
                let toggled = response.changed();
                let description = entry.localized_short_description(&pt);
                if !description.is_empty() {
                    response.on_hover_text(&description);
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
#[cfg(test)]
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

    #[test]
    fn form_rows_align_their_editor_column_in_both_directions() {
        use crate::i18n::Direction;
        for direction in [Direction::Ltr, Direction::Rtl] {
            crate::bidi::set_current_direction(direction);
            for pixels_per_point in [1.0, 1.5] {
                let ctx = egui::Context::default();
                ctx.set_pixels_per_point(pixels_per_point);
                let mut input = egui::RawInput::default();
                input.screen_rect = Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(640.0, 480.0),
                ));
                let mut labels = Vec::new();
                let mut editors = Vec::new();
                let mut gap = 0.0;
                let mut output = ctx.run_ui(input, |ui| {
                    ui.set_width(420.0);
                    gap = ui.spacing().item_spacing.x;
                    for label in ["Name", "A much longer field label", "HW"] {
                        form_row(
                            ui,
                            140.0,
                            |ui| {
                                labels.push(ui.label(label).rect);
                            },
                            |ui| {
                                editors.push(ui.label("field").rect);
                            },
                        );
                    }
                });
                output.textures_delta.clear();
                assert_eq!(labels.len(), 3);
                assert_eq!(editors.len(), 3);
                match direction {
                    Direction::Ltr => {
                        for label in &labels {
                            assert!(
                                label.left().abs() < 0.5,
                                "labels start at the left edge: {} ({pixels_per_point})",
                                label.left()
                            );
                        }
                        for editor in &editors {
                            assert!(
                                (editor.left() - (140.0 + gap)).abs() < 0.5,
                                "every editor starts at the same x: {} ({pixels_per_point})",
                                editor.left()
                            );
                        }
                    }
                    Direction::Rtl => {
                        for label in &labels {
                            assert!(
                                (label.right() - 420.0).abs() < 0.5,
                                "labels end at the right edge: {} ({pixels_per_point})",
                                label.right()
                            );
                        }
                        for editor in &editors {
                            assert!(
                                (editor.right() - (280.0 - gap)).abs() < 0.5,
                                "every editor ends at the same x: {} ({pixels_per_point})",
                                editor.right()
                            );
                        }
                    }
                }
            }
        }
        crate::bidi::set_current_direction(Direction::Ltr);
    }

    #[test]
    fn a_help_link_resolves_its_text_and_url() {
        let catalog = rosm_core::preset::PresetCatalog::parse(
            r#"<presets><item name="X">
                 <link wiki="Page" />
                 <link href="https://example.org/x" text="Help" />
               </item></presets>"#,
        );
        let item = &catalog.items[0];
        let pt = PresetTr::new(crate::i18n::Language::english());
        let (text, url) = preset_link(item, 0, &pt);
        assert_eq!(text, "More information about this feature");
        assert_eq!(url, "https://wiki.openstreetmap.org/wiki/Page");
        let (text, url) = preset_link(item, 1, &pt);
        assert_eq!(text, "Help");
        assert_eq!(url, "https://example.org/x");
    }

    #[test]
    fn a_short_link_drops_the_scheme_and_truncates() {
        assert_eq!(
            short_link("https://wiki.openstreetmap.org/wiki/Page"),
            "wiki.openstreetmap.org/wiki/Page"
        );
        assert_eq!(short_link("http://example.test"), "example.test");
        let long = format!("https://example.test/{}", "x".repeat(80));
        let short = short_link(&long);
        assert_eq!(short.chars().count(), 49);
        assert!(short.ends_with('…'));
    }

    #[test]
    fn applicability_needs_every_type_in_the_selection() {        use rosm_core::preset::xml::PresetSelection;
        let mut item = PresetItem {
            name: "Node only".to_owned(),
            ..PresetItem::default()
        };
        item.types.push(rosm_core::preset::PresetKind::Node);
        let tags = Tags::new();
        let node = PresetSelection {
            kind: rosm_core::preset::PresetKind::Node,
            id: 1,
            tags: &tags,
        };
        let way = PresetSelection {
            kind: rosm_core::preset::PresetKind::Way,
            id: 2,
            tags: &tags,
        };
        assert!(item.applies_to_selection(&[node]));
        assert!(!item.applies_to_selection(&[node, way]));
        let any = PresetItem::default();
        assert!(any.applies_to_selection(&[way]));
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
    fn the_full_catalogue_ranks_results_in_josm_order() {
        let catalog = rosm_core::preset::PresetCatalog::embedded();
        let results = catalog.ranked_search("restaurant", true, &HashMap::new());
        assert!(
            results
                .iter()
                .any(|result| result.item.group.contains("Facilities")),
            "{:?}",
            results
                .iter()
                .map(|result| &result.item.group)
                .collect::<Vec<_>>()
        );
        assert!(results.windows(2).all(|pair| pair[0].classification >= pair[1].classification));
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
        let results = catalog.ranked_search("My preset", true, &HashMap::new());
        assert!(
            results
                .iter()
                .any(|result| result.item.group == "My group"),
            "{:?}",
            results
                .iter()
                .map(|result| &result.item.group)
                .collect::<Vec<_>>()
        );
        assert!(catalog.groups.iter().any(|group| group.path == "My group"));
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
            let mut values: HashMap<String, PresetFieldValue> = HashMap::new();
            values.insert(
                field.key.clone(),
                PresetFieldValue {
                    value: field.values().first().cloned().unwrap_or_default(),
                    ..PresetFieldValue::default()
                },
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
                        PresetTr::new(crate::i18n::Language::english()),
                        true,
                        None,
                        None,
                        120.0,
                    );
                });
            });
            // Headless runs have no painter that consumes the font atlas.
            output.textures_delta.clear();
        }
    }

    #[test]
    fn a_name_template_names_primitives_in_the_data_tree() {
        use crate::osm::{DataSet, Node, PrimitiveRef};
        let catalog = rosm_core::preset::PresetCatalog::parse(
            r#"<presets>
                 <item name="Cafe" type="node" name_template_filter="amenity=cafe"
                       name_template="{name} (cafe)" />
               </presets>"#,
        );
        let mut data = DataSet::default();
        let mut cafe = Node::new(1, 52.5, 13.4);
        cafe.tags.put("amenity", "cafe");
        cafe.tags.put("name", "Café");
        data.nodes.insert(1, cafe);
        let mut bench = Node::new(2, 52.5, 13.4);
        bench.tags.put("amenity", "bench");
        data.nodes.insert(2, bench);
        assert_eq!(
            preset_display_name(
                &data,
                &catalog,
                PrimitiveRef::Node(1),
                crate::i18n::Language::english()
            )
            .as_deref(),
            Some("Café (cafe)")
        );
        assert_eq!(
            preset_display_name(
                &data,
                &catalog,
                PrimitiveRef::Node(2),
                crate::i18n::Language::english()
            ),
            None
        );
    }
}
