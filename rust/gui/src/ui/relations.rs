//! The relation list and relation editor windows.
//!
//! Both are plain egui windows over [`RosmApp`]: the list browses every live
//! relation, the editor shows one relation's member table with add / remove /
//! reorder / role editing. Every table action goes through a core command, so
//! each is one undo step.

use egui::{Button, RichText, ScrollArea, TextEdit};

use crate::app::RosmApp;
use crate::osm::{Member, PrimitiveRef, Relation, Tags};
use crate::relations::{MemberNode, MemberOrder, relation_tree};
use crate::ui::docks::relation_row_label;

/// Draws both relation windows; call from the shell after the docks.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    editor_window(app, ui);
    list_window(app, ui);
    delete_confirmation_window(app, ui);
    add_to_relation_window(app, ui, tr);
    new_relation_window(app, ui, tr);
    remove_from_relation_window(app, ui, tr);
}

/// JOSM's `DeleteFromRelationConfirmationDialog`: the selected objects are
/// still relation members, so deleting them also removes those memberships.
fn delete_confirmation_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let Some(confirm) = app.shell.delete_confirm.clone() else {
        return;
    };
    let mut open = true;
    let mut delete = false;
    let mut detach = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "delete_from_relations",
        tr.t("Delete from relations"),
        egui::vec2(480.0, 320.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(tr.tf(
                "{0} selected object(s) are still members of these relations:",
                &[&confirm.pending.len()],
            ));
            ui.separator();
            // A long relation list must not push the buttons off the screen.
            ScrollArea::vertical()
                .max_height(240.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (id, name) in &confirm.relations {
                        ui.monospace(format!("Relation {id}: {name}"));
                    }
                });
            ui.separator();
            ui.label(
                RichText::new(tr.t(
                    "Deleting removes the objects and their membership from these \
                     relations; the relations themselves stay.",
                ))
                .weak()
                .size(11.5),
            );
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui
                    .button(tr.t("Delete anyway"))
                    .on_hover_text(tr.t("Delete the objects and remove their members"))
                    .clicked()
                {
                    delete = true;
                }
                if ui
                    .button(tr.t("Remove from relations only"))
                    .on_hover_text(tr.t("Keep the objects and drop their memberships"))
                    .clicked()
                {
                    detach = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.cancel_delete_relations();
                }
            });
        });
    if delete {
        app.confirm_delete_relations();
    } else if detach {
        app.remove_pending_from_relations();
    } else if !open {
        app.shell.delete_confirm = None;
    }
}

fn list_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.relation_list {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    crate::ui::windows::window(
        app,
        &ctx,
        "relations",
        tr.t("Relations"),
        egui::vec2(380.0, 460.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui
                    .button(tr.t("New relation from selection"))
                    .on_hover_text(tr.t("Put the selected primitives in a new relation"))
                    .clicked()
                {
                    app.create_relation_from_selection();
                }
                ui.add(
                    TextEdit::singleline(&mut app.shell.relation_filter)
                        .desired_width(150.0)
                        .hint_text(tr.t("filter")),
                );
            });
            crate::ui::rtl::horizontal(ui, |ui| {
                ui.checkbox(&mut app.shell.relation_only_selected, tr.t("Only relations with the selection"),
                )
                .on_hover_text(tr.t("List relations that contain any selected object as a member"));
            });
            let recent: Vec<i64> = app
                .shell
                .recent_relations
                .iter()
                .copied()
                .filter(|id| {
                    app.data()
                        .relation(*id)
                        .is_some_and(|relation| !relation.deleted)
                })
                .take(5)
                .collect();
            if !recent.is_empty() {
                crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                    ui.label(RichText::new(tr.t("Recent:")).weak());
                    for id in recent {
                        if ui
                            .small_button(format!("Relation {id}"))
                            .on_hover_text(tr.t("Open this recently edited relation"))
                            .clicked()
                        {
                            app.open_relation_editor(id);
                        }
                    }
                });
            }
            ui.separator();
            let filter = app.shell.relation_filter.trim().to_ascii_lowercase();
            let selected = app.shell.selection.items().to_vec();
            let only_selected = app.shell.relation_only_selected;
            let rows: Vec<(i64, String, bool)> = app
                .data()
                .relations
                .values()
                .filter(|relation| !relation.deleted)
                .filter(|relation| {
                    !only_selected
                        || relation
                            .members
                            .iter()
                            .any(|member| selected.contains(&member_primitive(member)))
                })
                .map(|relation| {
                    (
                        relation.id,
                        relation_label(relation, tr),
                        app.shell.relation_editor.target == Some(relation.id),
                    )
                })
                .filter(|(id, label, _)| {
                    filter.is_empty()
                        || label.to_ascii_lowercase().contains(&filter)
                        || id.to_string().contains(&filter)
                })
                .collect();
            if rows.is_empty() {
                ui.label(RichText::new(tr.t("No matching relations in the data.")).weak());
            }
            ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (id, label, editing) in rows {
                        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
                            if ui
                                .add(
                                    egui::Button::new(label)
                                        .selected(editing)
                                        .frame(false)
                                        .truncate(),
                                )
                                .clicked()
                            {
                                app.open_relation_editor(id);
                            }
                            if ui.small_button(tr.t("Edit")).clicked() {
                                app.open_relation_editor(id);
                            }
                            if ui
                                .small_button(tr.t("Duplicate"))
                                .on_hover_text(tr.t("Copy this relation's tags and members"))
                                .clicked()
                            {
                                app.duplicate_relation(id);
                            }
                            if ui
                                .small_button(tr.t("Delete"))
                                .on_hover_text(tr.t("Delete the relation and detach it from its parents"))
                                .clicked()
                            {
                                app.delete_relation(id);
                            }
                        });
                    }
                });
        });
    if !open {
        app.shell.relation_list = false;
    }
}

/// What the relation editor asks the app to do after drawing. The widgets
/// only record here, so one frame never mutates the data set in the middle of
/// a layout pass.
#[derive(Default)]
struct EditorActions {
    remove: Option<usize>,
    move_member: Option<(usize, usize)>,
    role_edit: Option<(usize, String)>,
    type_change: Option<(usize, String)>,
    sort_members: Option<MemberOrder>,
    sort_route: bool,
    add_members: bool,
    add_by_id: bool,
    select_members: bool,
    download_members: bool,
    download_selected: bool,
    download_all: bool,
    edit_tags: bool,
    export_gpx: bool,
    zoom_relation: bool,
    zoom_member: Option<PrimitiveRef>,
    linked_select: Option<PrimitiveRef>,
    switch_relation: Option<i64>,
}

/// The fixed column widths of the member table. Everything but the member
/// and role cells is fixed; those two share what is left, so the table fits
/// narrow windows and long locale strings without pushing a column off.
#[derive(Clone, Copy)]
struct MemberColumns {
    handle: f32,
    tick: f32,
    icon: f32,
    member: f32,
    role: f32,
    actions: f32,
}

fn member_columns(ui: &egui::Ui) -> MemberColumns {
    let gap = ui.spacing().item_spacing.x;
    let width = ui.available_width().max(260.0);
    let handle = 12.0;
    let tick = 18.0;
    let icon = 26.0;
    let actions = 96.0;
    let rest = (width - handle - tick - icon - actions - gap * 5.0).max(120.0);
    let role = (rest * 0.28).clamp(56.0, 160.0);
    let member = (rest - role).max(64.0);
    MemberColumns {
        handle,
        tick,
        icon,
        member,
        role,
        actions,
    }
}

fn editor_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    let Some(id) = app.shell.relation_editor.target else {
        return;
    };
    let Some(relation) = app
        .data()
        .relation(id)
        .filter(|relation| !relation.deleted)
        .cloned()
    else {
        app.shell.relation_editor.close();
        return;
    };
    app.shell.relation_editor.sync(&relation);
    app.ensure_presets();

    // The roles the matching JOSM presets expect, offered in the footer menu
    // for the draft role of a new member.
    let preset_roles: Vec<(String, String)> = app
        .presets
        .relation_roles(&relation.tags)
        .into_iter()
        .map(|role| {
            (
                role.key.clone(),
                role.localized_label(&crate::preset_text::PresetTr::new(tr)),
            )
        })
        .collect();
    let tree = relation_tree(&app.editor.data, id);
    // Relations that refer to this one: JOSM's "referring relations" browser.
    let parents = app.parent_relations(&[PrimitiveRef::Relation(id)]);
    let member_states: Vec<crate::relations::MemberState> = relation
        .members
        .iter()
        .map(|member| crate::relations::member_state(&app.editor.data, member_primitive(member)))
        .collect();
    let missing = member_states
        .iter()
        .filter(|state| **state == crate::relations::MemberState::Missing)
        .count();
    let incomplete = member_states
        .iter()
        .filter(|state| **state == crate::relations::MemberState::Incomplete)
        .count();
    let connections = crate::route::way_connections(&app.editor.data, &relation);
    let summary = crate::route::route_summary(&connections);

    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut actions = EditorActions::default();
    // Kept between frames so the map highlight follows the pointer without
    // flickering; a row overwrites it and leaving the window clears it.
    let mut hover_member: Option<PrimitiveRef> = app.shell.relation_editor.hover_member;

    let window = crate::ui::windows::window(
        app,
        &ctx,
        &format!("relation_editor_{id}"),
        format!("{} {id}", tr.t("Relation")),
        egui::vec2(760.0, 620.0),
    )
    .open(&mut open)
    .min_width(360.0)
    .min_height(260.0)
    .show(&ctx, |ui| {
        // Esc closes the editor unless a text field or a popup owns it.
        if ui.input(|input| input.key_pressed(egui::Key::Escape))
            && ctx.memory(|memory| memory.focused().is_none())
            && !ctx.any_popup_open()
        {
            app.shell.relation_editor.close();
        }
        egui::Panel::bottom(("relation_editor_footer", id))
            .resizable(false)
            .show(ui, |ui| {
                editor_footer(app, ui, &relation, &preset_roles, &mut actions);
            });
        egui::CentralPanel::default().show(ui, |ui| {
            editor_header(
                app,
                ui,
                id,
                &relation,
                missing,
                incomplete,
                &summary,
                &mut actions,
            );
            editor_parents(app, ui, id, &parents, &mut actions);
            editor_tags(app, ui, id);
            editor_filter(app, ui, &relation);
            editor_tree(app, ui, id, &relation, &tree, &mut actions);
            editor_members(
                app,
                ui,
                id,
                &relation,
                &member_states,
                &connections,
                &mut actions,
                &mut hover_member,
            );
        });
    });

    // Leaving the editor window drops the hover highlight; inside it the last
    // hovered row stays until another row is hovered.
    if let Some(window) = &window
        && ctx
            .pointer_hover_pos()
            .is_some_and(|pos| !window.response.rect.contains(pos))
    {
        hover_member = None;
    }
    if app.shell.relation_editor.hover_member != hover_member {
        app.shell.relation_editor.hover_member = hover_member;
        // The map painted before this window; ask for the frame that shows
        // the new hover highlight.
        ctx.request_repaint();
    }
    if !open {
        app.shell.relation_editor.close();
    }
    if let Some(index) = actions.remove {
        if index == usize::MAX {
            let indices = app.shell.relation_editor.selected.clone();
            app.remove_relation_members(&indices);
        } else {
            app.remove_relation_members(&[index]);
        }
    }
    if let Some((from, to)) = actions.move_member {
        app.move_relation_member(from, to);
    }
    if let Some((index, role)) = actions.role_edit {
        app.set_relation_member_role(index, &role);
    }
    if let Some((index, kind)) = actions.type_change {
        app.set_relation_member_type(index, &kind);
    }
    if let Some(ordering) = actions.sort_members {
        app.order_relation_members(ordering);
    }
    if actions.sort_route {
        app.sort_route_members();
    }
    if actions.add_members {
        app.add_selection_to_relation();
    }
    if actions.add_by_id {
        app.add_relation_member_by_id();
    }
    if actions.select_members {
        app.select_relation_members();
    }
    if actions.download_members {
        app.download_relation_members();
    }
    if actions.download_selected {
        app.download_selected_relation_members();
    }
    if actions.download_all {
        app.refresh_relation_members();
    }
    if actions.edit_tags
        && app.select_primitive(PrimitiveRef::Relation(id))
    {
        app.shell
            .set_status(app.shell.tf("Editing tags of relation {0}", &[&id]));
    }
    if actions.export_gpx {
        app.pick_relation_gpx_file(id);
    }
    if actions.zoom_relation {
        let refs: Vec<PrimitiveRef> = relation
            .members
            .iter()
            .map(member_primitive)
            .filter(|primitive| crate::osm::is_live(&app.editor.data, *primitive))
            .collect();
        if refs.is_empty() {
            app.shell
                .set_status(app.shell.t("The relation has no downloaded members to zoom to"));
        } else {
            app.fit_primitives(&refs);
        }
    }
    if let Some(primitive) = actions.zoom_member {
        app.fit_primitives(&[primitive]);
    }
    if let Some(primitive) = actions.linked_select {
        app.select_primitive(primitive);
    }
    if let Some(parent) = actions.switch_relation {
        app.open_relation_editor(parent);
    }
}

/// The relation title, completeness badges, quick actions and route order
/// summary.
fn editor_header(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    id: i64,
    relation: &Relation,
    missing: usize,
    incomplete: usize,
    summary: &crate::route::RouteSummary,
    actions: &mut EditorActions,
) {
    let tr = app.shell.language;
    let label = relation_label(relation, tr);
    ui.add(egui::Label::new(RichText::new(label).strong()).truncate())
        .on_hover_text(format!("{} {id}", tr.t("Relation")));
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if missing > 0 {
            ui.label(
                RichText::new(format!("{missing} {}", tr.t("missing")))
                    .color(ui.visuals().error_fg_color),
            )
            .on_hover_text(tr.t("Members that are not in the data set"));
        }
        if incomplete > 0 {
            ui.label(
                RichText::new(format!("{incomplete} {}", tr.t("incomplete")))
                    .color(ui.visuals().warn_fg_color),
            )
            .on_hover_text(tr.t("Members that are only partly downloaded"));
        }
        if missing + incomplete > 0 {
            if ui
                .small_button(tr.t("Download members"))
                .on_hover_text(tr.t("Fetch the missing and incomplete member objects"))
                .clicked()
            {
                actions.download_members = true;
            }
        }
    });
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .small_button(tr.t("Select members"))
            .on_hover_text(tr.t("Select every downloaded member in the map"))
            .clicked()
        {
            actions.select_members = true;
        }
        if ui
            .small_button(tr.t("Zoom to relation"))
            .on_hover_text(tr.t("Frame every downloaded member"))
            .clicked()
        {
            actions.zoom_relation = true;
        }
        if ui
            .small_button(tr.t("Edit relation tags"))
            .on_hover_text(tr.t("Select the relation itself so the Tags inspector edits it"))
            .clicked()
        {
            actions.edit_tags = true;
        }
        if ui
            .small_button(tr.t("Export GPX…"))
            .on_hover_text(tr.t("Write the relation's member ways as GPX tracks"))
            .clicked()
        {
            actions.export_gpx = true;
        }
    });
    if !relation.tags.is_empty() {
        let tags = relation
            .tags
            .iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect::<Vec<_>>()
            .join(", ");
        ui.add(
            egui::Label::new(RichText::new(format!("{} {tags}", tr.t("Tags:"))).weak())
                .truncate(),
        )
        .on_hover_text(tags);
    }
    if summary.ways > 0 && route_like_relation(relation) {
        crate::ui::rtl::horizontal_wrapped(ui, |ui| {
            if summary.is_sorted() {
                ui.label(
                    RichText::new("✓")
                        .strong()
                        .color(ui.visuals().selection.stroke.color),
                )
                .on_hover_text(tr.t("Every way member connects to its neighbours"));
                ui.label(tr.t("Route order is correct"));
            } else {
                ui.label(
                    RichText::new("!")
                        .strong()
                        .color(ui.visuals().warn_fg_color),
                );
                ui.label(tr.tf(
                    "Route has {0} break(s) and {1} wrong oneway direction(s)",
                    &[&summary.breaks, &summary.wrong_oneway],
                ));
                if ui.small_button(tr.t("Sort members")).clicked() {
                    actions.sort_route = true;
                }
            }
            if summary.loops > 0 {
                ui.label(
                    RichText::new(tr.tf("{0} loop way(s)", &[&summary.loops])).weak(),
                );
            }
        });
    }
    ui.separator();
}

/// Whether the route order summary makes sense: multipolygons and boundaries
/// are polygons, not routes, and their way order is not a travel direction.
fn route_like_relation(relation: &Relation) -> bool {
    !matches!(
        relation.tags.get("type"),
        Some("multipolygon" | "boundary")
    )
}

fn editor_parents(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    id: i64,
    parents: &[(i64, String)],
    actions: &mut EditorActions,
) {
    let tr = app.shell.language;
    egui::CollapsingHeader::new(format!("{} ({})", tr.t("Parent relations"), parents.len()))
        .id_salt(("relation_parents", id))
        .default_open(false)
        .show(ui, |ui| {
            if parents.is_empty() {
                ui.label(RichText::new(tr.t("No parent relation contains this one.")).weak());
            }
            for (parent, name) in parents {
                if ui
                    .selectable_label(false, format!("Relation {parent}: {name}"))
                    .on_hover_text(tr.t("Open this parent relation"))
                    .clicked()
                {
                    actions.switch_relation = Some(*parent);
                }
            }
        });
}

/// The inline tags table while the relation itself is the selection.
fn editor_tags(app: &mut RosmApp, ui: &mut egui::Ui, id: i64) {
    if app.shell.selection.single() != Some(PrimitiveRef::Relation(id)) {
        return;
    }
    app.ensure_tags();
    egui::ScrollArea::vertical()
        .id_salt(("relation-tags-scroll", id))
        .max_height(180.0)
        .auto_shrink([false, true])
        .show(ui, |ui| {
            crate::ui::docks::tag_editor_salted(app, ui, "relation-tags");
        });
    ui.separator();
}

fn editor_filter(app: &mut RosmApp, ui: &mut egui::Ui, relation: &Relation) {
    let tr = app.shell.language;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.label(RichText::new(tr.t("Filter members")).weak());
        ui.add(
            TextEdit::singleline(&mut app.shell.relation_editor.member_filter)
                .desired_width(150.0)
                .hint_text(tr.t("type:way role:outer n123")),
        );
        let shown = relation
            .members
            .iter()
            .filter(|member| app.shell.relation_editor.member_visible(member))
            .count();
        ui.label(
            RichText::new(format!("{shown}/{} shown", relation.members.len()))
                .weak()
                .size(11.0),
        );
    });
}

fn editor_tree(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    id: i64,
    relation: &Relation,
    tree: &[MemberNode],
    actions: &mut EditorActions,
) {
    let tr = app.shell.language;
    let selected = app.shell.selection.items().to_vec();
    let mut flat = Vec::new();
    flatten_tree(tree, 0, ui.ctx(), &mut flat);
    egui::CollapsingHeader::new(format!(
        "{} ({} member(s))",
        tr.t("Relation tree"),
        relation.members.len()
    ))
    .id_salt(("relation_tree", id))
    .default_open(false)
    .show(ui, |ui| {
        if tree.is_empty() {
            ui.label(RichText::new(tr.t("The relation has no members.")).weak());
        }
        // Only the rows in the viewport are laid out: a country-sized
        // relation has thousands of members.
        egui::ScrollArea::vertical()
            .id_salt(("relation_tree_scroll", id))
            .max_height(110.0)
            .auto_shrink([false, true])
            .show_rows(ui, ui.spacing().interact_size.y, flat.len(), |ui, range| {
                for (node, depth) in &flat[range] {
                    tree_row(
                        ui,
                        node,
                        *depth,
                        tr,
                        &selected,
                        &mut actions.linked_select,
                    );
                }
            });
    });
}

fn editor_members(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    id: i64,
    relation: &Relation,
    member_states: &[crate::relations::MemberState],
    connections: &[crate::route::WayConnection],
    actions: &mut EditorActions,
    hover_member: &mut Option<PrimitiveRef>,
) {
    let tr = app.shell.language;
    let columns = member_columns(ui);
    let row_height = ui.spacing().interact_size.y + 4.0;
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.add_space(columns.handle);
        ui.add_sized(
            [columns.tick, row_height],
            egui::Label::new(RichText::new("#").strong()),
        );
        ui.add_sized(
            [columns.icon, row_height],
            egui::Label::new(RichText::new(tr.t("Dir")).strong()),
        )
        .on_hover_text(tr.t("Member direction and whether the order connects"));
        ui.add_sized(
            [columns.member, row_height],
            egui::Label::new(RichText::new(tr.t("Member")).strong()),
        );
        ui.add_sized(
            [columns.role, row_height],
            egui::Label::new(RichText::new(tr.t("Role")).strong()),
        );
        ui.add_sized(
            [columns.actions, row_height],
            egui::Label::new(RichText::new(tr.t("Order")).strong()),
        );
    });
    let visible: Vec<(usize, &Member)> = relation
        .members
        .iter()
        .enumerate()
        .filter(|(_, member)| app.shell.relation_editor.member_visible(member))
        .collect();
    let valid_ways = connections.iter().filter(|connection| connection.valid).count();
    let list_height = (ui.available_height() - 2.0).max(80.0);
    egui::ScrollArea::vertical()
        .id_salt(("relation_members_scroll", id))
        .max_height(list_height)
        .auto_shrink([false, false])
        .show_rows(ui, row_height, visible.len(), |ui, range| {
            for &(index, member) in &visible[range] {
                editor_member_row(
                    app,
                    ui,
                    id,
                    relation,
                    index,
                    member,
                    member_states[index],
                    connections[index],
                    valid_ways,
                    columns,
                    row_height,
                    actions,
                    hover_member,
                );
            }
        });
}

#[allow(clippy::too_many_arguments)]
fn editor_member_row(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    id: i64,
    relation: &Relation,
    index: usize,
    member: &Member,
    state: crate::relations::MemberState,
    connection: crate::route::WayConnection,
    valid_ways: usize,
    columns: MemberColumns,
    row_height: f32,
    actions: &mut EditorActions,
    hover_member: &mut Option<PrimitiveRef>,
) {
    let tr = app.shell.language;
    let reference = member_primitive(member);
    let linked = app.shell.selection.contains(reference);
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.dnd_drag_source(
            egui::Id::unique(("relation_member_drag", id, index)),
            index,
            |ui| {
                ui.add_sized(
                    [columns.handle, row_height],
                    egui::Label::new(RichText::new("::").weak()),
                )
                .on_hover_text(tr.t("Drag to reorder"));
            },
        );
        let mut ticked = app.shell.relation_editor.is_selected(index);
        if ui
            .add_sized(
                [columns.tick, row_height],
                egui::Checkbox::without_text(&mut ticked),
            )
            .changed()
        {
            app.shell.relation_editor.toggle(index);
        }
        connection_marker(
            ui,
            tr,
            member,
            connection,
            valid_ways,
            columns.icon,
            row_height,
        );
        let name = member_label(app, member);
        let state_text = if state == crate::relations::MemberState::Present {
            String::new()
        } else {
            format!(" ({})", tr.t(state.label()))
        };
        let text = match state {
            crate::relations::MemberState::Present => RichText::new(name).monospace(),
            crate::relations::MemberState::Incomplete => {
                RichText::new(format!("{name}{state_text}"))
                    .monospace()
                    .color(ui.visuals().warn_fg_color)
            }
            crate::relations::MemberState::Missing => RichText::new(format!("{name}{state_text}"))
                .monospace()
                .weak()
                .italics(),
        };
        let text = if linked { text.strong() } else { text };
        let label = ui
            .add_sized(
                [columns.member, row_height],
                egui::Label::new(text).truncate().sense(egui::Sense::click()),
            )
            .on_hover_text(tr.t("Select this member in the map"));
        if label.dnd_hover_payload::<usize>().is_some() {
            // Show where the dragged row would land.
            ui.painter().hline(
                label.rect.x_range(),
                label.rect.top(),
                egui::Stroke::new(2.0, ui.visuals().selection.stroke.color),
            );
        }
        if let Some(from) = label.dnd_release_payload::<usize>() {
            actions.move_member = crate::relations::drop_move(*from, index, relation.members.len());
        }
        if label.hovered() {
            *hover_member = Some(reference);
        }
        if label.clicked() {
            // A click selects the member and frames it on the map (JOSM's
            // double-click zoom).
            actions.linked_select = Some(reference);
            actions.zoom_member = Some(reference);
        }
        if let Some(role) = app.shell.relation_editor.roles.get_mut(index) {
            let response = ui.add_sized(
                [columns.role, row_height],
                TextEdit::singleline(role).font(egui::TextStyle::Monospace),
            );
            if response.lost_focus()
                && let Some(edit) = app.shell.relation_editor.role_edit(index, relation)
            {
                actions.role_edit = Some(edit);
            }
        }
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui
                .add_sized([20.0, row_height], Button::new("↑"))
                .on_hover_text(tr.t("Move up"))
                .clicked()
                && index > 0
            {
                actions.move_member = Some((index, index - 1));
            }
            if ui
                .add_sized([20.0, row_height], Button::new("↓"))
                .on_hover_text(tr.t("Move down"))
                .clicked()
                && index + 1 < relation.members.len()
            {
                actions.move_member = Some((index, index + 1));
            }
            if ui
                .add_sized([20.0, row_height], Button::new("×"))
                .on_hover_text(tr.t("Remove this member"))
                .clicked()
            {
                actions.remove = Some(index);
            }
            ui.menu_button("⋯", |ui| {
                if ui.button(tr.t("Top")).clicked() {
                    actions.move_member = Some((index, 0));
                    ui.close();
                }
                if ui.button(tr.t("Bottom")).clicked() {
                    actions.move_member = Some((index, relation.members.len() - 1));
                    ui.close();
                }
                if ui.button(tr.t("Zoom")).clicked() {
                    actions.zoom_member = Some(reference);
                    ui.close();
                }
                ui.separator();
                let mut kind = member.kind.clone();
                for option in ["node", "way", "relation"] {
                    ui.selectable_value(&mut kind, option.to_owned(), option);
                }
                if kind != member.kind {
                    actions.type_change = Some((index, kind));
                }
            })
            .response
            .on_hover_text(tr.t("More member actions"));
        });
    });
}

/// The direction / connection cell: a forward or backward role arrow plus the
/// chain marker, coloured like JOSM's connection column (green when linked,
/// amber for a wrong oneway, red when the chain breaks).
fn connection_marker(
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
    member: &Member,
    connection: crate::route::WayConnection,
    valid_ways: usize,
    width: f32,
    height: f32,
) {
    let mut glyph = String::new();
    if member.role == "forward" {
        glyph.push('→');
    } else if member.role == "backward" {
        glyph.push('←');
    }
    let marker = match connection.direction {
        crate::route::Direction::RoundaboutLeft => "↺",
        crate::route::Direction::RoundaboutRight => "↻",
        crate::route::Direction::Forward => "↓",
        crate::route::Direction::Backward => "↑",
        crate::route::Direction::None => {
            if connection.is_loop {
                "o"
            } else {
                "•"
            }
        }
    };
    let color = if !connection.valid {
        ui.visuals().weak_text_color()
    } else if !connection.oneway_follows_previous || !connection.oneway_follows_next {
        ui.visuals().warn_fg_color
    } else if connection.is_loop {
        ui.visuals().hyperlink_color
    } else if !connection.link_prev && !connection.link_next && valid_ways > 1 {
        ui.visuals().error_fg_color
    } else {
        ui.visuals().selection.stroke.color
    };
    glyph.push_str(marker);
    let response = ui.add_sized(
        [width, height],
        egui::Label::new(RichText::new(glyph).monospace().color(color)),
    );
    let tooltip = connection.tooltip_msgid();
    if !tooltip.is_empty() {
        response.on_hover_text(tr.t(tooltip));
    }
}

/// The pinned bottom bar: every action that must stay reachable however long
/// the member list or the locale strings are. Close comes first so it is
/// always in the first wrapped row.
fn editor_footer(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    relation: &Relation,
    preset_roles: &[(String, String)],
    actions: &mut EditorActions,
) {
    let tr = app.shell.language;
    let ticks = app.shell.relation_editor.selected.len();
    ui.add_space(2.0);
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        if ui
            .button(tr.t("Close"))
            .on_hover_text(tr.t(
                "Close the relation editor (Esc); every change is already applied",
            ))
            .clicked()
        {
            app.shell.relation_editor.close();
        }
        if ui
            .button(tr.t("Download members"))
            .on_hover_text(tr.t(
                "Fetch every missing or incomplete member; the whole relation in one request",
            ))
            .clicked()
        {
            actions.download_members = true;
        }
        if ui
            .add_enabled(ticks > 0, Button::new(tr.t("Download selected")))
            .on_hover_text(tr.t("Fetch the ticked members"))
            .clicked()
        {
            actions.download_selected = true;
        }
        if ui
            .small_button(tr.t("Download all members"))
            .on_hover_text(tr.t("Fetch the whole relation again, even members already here"))
            .clicked()
        {
            actions.download_all = true;
        }
        ui.menu_button(tr.t("Sort members"), |ui| {
            for ordering in [
                MemberOrder::TypeIdRole,
                MemberOrder::RoleId,
                MemberOrder::Id,
                MemberOrder::Reverse,
            ] {
                if ui.button(tr.t(ordering.label())).clicked() {
                    actions.sort_members = Some(ordering);
                    ui.close();
                }
            }
            ui.separator();
            if ui.button(tr.t("by connectivity")).clicked() {
                actions.sort_route = true;
                ui.close();
            }
        });
        if ui
            .add_enabled(
                ticks > 0,
                Button::new(tr.tf("Remove {0} ticked", &[&ticks])),
            )
            .clicked()
        {
            actions.remove = Some(usize::MAX);
        }
    });
    crate::ui::rtl::horizontal_wrapped(ui, |ui| {
        ui.label(tr.t("New member role"));
        ui.add(
            TextEdit::singleline(&mut app.shell.relation_editor.new_role)
                .desired_width(90.0)
                .hint_text(tr.t("outer")),
        );
        if !preset_roles.is_empty() {
            ui.menu_button(tr.t("Preset roles"), |ui| {
                for (key, label) in preset_roles {
                    if ui.button(label).on_hover_text(format!("{key:?}")).clicked() {
                        app.shell.relation_editor.new_role = key.clone();
                        ui.close();
                    }
                }
            });
        }
        if ui
            .button(tr.t("Add selected primitives"))
            .on_hover_text(tr.t("Append the current selection with that role"))
            .clicked()
        {
            actions.add_members = true;
        }
        ui.separator();
        ui.label(tr.t("Add by id"));
        let field = ui.add(
            TextEdit::singleline(&mut app.shell.relation_editor.add_id)
                .desired_width(90.0)
                .hint_text(tr.t("n123, w123, r123")),
        );
        let submitted = field.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        if ui
            .button(tr.t("Add member"))
            .on_hover_text(tr.t("Add even when the object is not downloaded"))
            .clicked()
            || submitted
        {
            actions.add_by_id = true;
        }
        if relation.members.is_empty() {
            ui.label(RichText::new(tr.t("The relation has no members.")).weak());
        }
    });
    ui.add_space(2.0);
}

/// The add-to-relation picker shared by the tags memberships block and the
/// Relations dock panel.
fn add_to_relation_window(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
) {
    if !app.relations_panel.add_open {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut add = false;
    let mut cancel = false;
    crate::ui::windows::window(
        app,
        &ctx,
        "add_to_relation",
        tr.t("Add to relation"),
        egui::vec2(420.0, 440.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
        ui.label(tr.tf(
            "{0} selected object(s) will be added.",
            &[&app.shell.selection.len()],
        ));
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Filter"));
            ui.add(
                TextEdit::singleline(&mut app.relations_panel.add_filter)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr.t("name or id")),
            );
        });
        let filter = app.relations_panel.add_filter.trim().to_ascii_lowercase();
        let rows: Vec<(i64, String)> = app
            .data()
            .relations
            .values()
            .filter(|relation| !relation.deleted)
            .map(|relation| (relation.id, relation_label(relation, tr)))
            .filter(|(id, label)| {
                filter.is_empty()
                    || label.to_ascii_lowercase().contains(&filter)
                    || id.to_string().contains(&filter)
            })
            .collect();
        if rows.is_empty() {
            ui.label(
                RichText::new(tr.t("No matching relations in the data."))
                    .weak()
                    .size(11.5),
            );
        }
        ScrollArea::vertical()
            .max_height(220.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (id, label) in rows {
                    if ui
                        .selectable_label(
                            app.relations_panel.add_target == Some(id),
                            label,
                        )
                        .clicked()
                    {
                        app.relations_panel.add_target = Some(id);
                    }
                }
            });
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Role"));
            ui.add(
                TextEdit::singleline(&mut app.relations_panel.add_role)
                    .desired_width(140.0)
                    .hint_text(tr.t("outer")),
            );
        });
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui
                .add_enabled(
                    app.relations_panel.add_target.is_some(),
                    Button::new(tr.t("Add")),
                )
                .clicked()
            {
                add = true;
            }
            if ui.button(tr.t("Cancel")).clicked() {
                cancel = true;
            }
        });
    });
    if add {
        if let Some(id) = app.relations_panel.add_target {
            let role = app.relations_panel.add_role.clone();
            if app.add_selection_to_relation_id(id, &role) {
                app.relations_panel.close_add();
                app.relations_panel.target = Some(id);
            }
        }
    } else if cancel || !open {
        app.relations_panel.close_add();
    }
}

/// The "new relation" dialog of the panel: with a selection it asks for the
/// members' role; the tags block creates one directly.
fn new_relation_window(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
) {
    if !app.relations_panel.new_open {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut create = false;
    let mut cancel = false;
    crate::ui::windows::window(
        app,
        &ctx,
        "new_relation",
        tr.t("New relation"),
        egui::vec2(380.0, 180.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
        ui.label(tr.tf(
            "{0} selected object(s) become the members of the new relation.",
            &[&app.shell.selection.len()],
        ));
        crate::ui::rtl::horizontal(ui, |ui| {
            ui.label(tr.t("Role"));
            ui.add(
                TextEdit::singleline(&mut app.relations_panel.new_role)
                    .desired_width(140.0)
                    .hint_text(tr.t("outer")),
            );
        });
        crate::ui::rtl::horizontal(ui, |ui| {
            if ui.button(tr.t("Create")).clicked() {
                create = true;
            }
            if ui.button(tr.t("Cancel")).clicked() {
                cancel = true;
            }
        });
    });
    if create {
        let role = app.relations_panel.new_role.clone();
        app.create_relation_with_selection(&role);
        app.relations_panel.close_new();
    } else if cancel || !open {
        app.relations_panel.close_new();
    }
}

/// Chooses the relation whose membership of the selection is removed.
fn remove_from_relation_window(
    app: &mut RosmApp,
    ui: &mut egui::Ui,
    tr: crate::i18n::Language,
) {
    if !app.relations_panel.remove_open {
        return;
    }
    let selection = app.shell.selection.items().to_vec();
    let mut candidates: Vec<(i64, String)> = Vec::new();
    for group in app.parent_groups(&selection) {
        for role in group.roles() {
            candidates.push((group.relation, role));
        }
    }
    if let Some(target) = app.relations_panel.target
        && let Some(relation) = app.editor.data.relation(target)
    {
        for member in &relation.members {
            let primitive = member_primitive(member);
            let row = (target, member.role.clone());
            if selection.contains(&primitive) && !candidates.contains(&row) {
                candidates.push(row);
            }
        }
    }
    candidates.sort();
    candidates.dedup();
    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut remove: Option<(i64, String)> = None;
    let mut cancel = false;
    crate::ui::windows::window(
        app,
        &ctx,
        "remove_from_relation",
        tr.t("Remove selection from relation"),
        egui::vec2(420.0, 340.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
        ui.label(tr.t(
            "Only the memberships are removed; the selected objects stay in the data.",
        ));
        if candidates.is_empty() {
            ui.label(
                RichText::new(tr.t("The selection is not a member of any relation."))
                    .weak()
                    .size(11.5),
            );
        }
        ScrollArea::vertical()
            .max_height(240.0)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for (id, role) in &candidates {
                    let summary = app.relation_summary(*id);
                    let label = relation_row_label(*id, summary.as_ref(), tr, true);
                    let role_text = if role.is_empty() {
                        tr.t("no role").to_owned()
                    } else {
                        role.clone()
                    };
                    if ui
                        .selectable_label(false, format!("{label} ({role_text})"))
                        .on_hover_text(tr.t("Remove these memberships"))
                        .clicked()
                    {
                        remove = Some((*id, role.clone()));
                    }
                }
            });
        if ui.button(tr.t("Cancel")).clicked() {
            cancel = true;
        }
    });
    if let Some((id, role)) = remove {
        app.remove_selection_memberships(id, Some(&role));
        app.relations_panel.remove_open = false;
    } else if cancel || !open {
        app.relations_panel.remove_open = false;
    }
}

fn member_primitive(member: &Member) -> PrimitiveRef {
    match member.kind.as_str() {
        "node" => PrimitiveRef::Node(member.id),
        "way" => PrimitiveRef::Way(member.id),
        _ => PrimitiveRef::Relation(member.id),
    }
}

/// The rows a relation tree shows when the stored collapse state is applied:
/// every node, and its children only while it is open. A country-sized
/// relation has thousands of members, so the tree is rendered from this flat
/// list with only the viewport's rows laid out.
fn flatten_tree<'a>(
    nodes: &'a [MemberNode],
    depth: usize,
    ctx: &egui::Context,
    out: &mut Vec<(&'a MemberNode, usize)>,
) {
    for node in nodes {
        out.push((node, depth));
        if node.children.is_empty() {
            continue;
        }
        let id = tree_node_id(node);
        if egui::collapsing_header::CollapsingState::load_with_default_open(ctx, id, true)
            .is_open()
        {
            flatten_tree(&node.children, depth + 1, ctx, out);
        }
    }
}

fn tree_node_id(node: &MemberNode) -> egui::Id {
    egui::Id::unique(("relation_tree_node", node.kind.as_str(), node.id))
}

fn tree_row(
    ui: &mut egui::Ui,
    node: &MemberNode,
    depth: usize,
    tr: crate::i18n::Language,
    selected: &[PrimitiveRef],
    linked_select: &mut Option<PrimitiveRef>,
) {
    let primitive = node.primitive();
    let linked = selected.contains(&primitive);
    crate::ui::rtl::horizontal(ui, |ui| {
        ui.add_space(depth as f32 * 14.0);
        if node.children.is_empty() {
            ui.add_space(14.0);
            let label = if node.present {
                RichText::new(node.label()).monospace()
            } else {
                RichText::new(format!("{} ({})", node.label(), tr.t("not downloaded")))
                    .monospace()
                    .weak()
            };
            if ui
                .selectable_label(linked, label)
                .on_hover_text(tr.t("Select this member in the map"))
                .clicked()
                && node.present
            {
                *linked_select = Some(primitive);
            }
            return;
        }
        let state = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            tree_node_id(node),
            true,
        );
        let header = state.show_header(ui, |ui| {
            let label = if node.present {
                RichText::new(node.label()).monospace()
            } else {
                RichText::new(format!("{} ({})", node.label(), tr.t("not downloaded")))
                    .monospace()
                    .weak()
            };
            if ui
                .selectable_label(linked, label)
                .on_hover_text(tr.t("Select this member in the map"))
                .clicked()
                && node.present
            {
                *linked_select = Some(primitive);
            }
        });
        // The body is virtualised, so store the header's toggle here instead
        // of letting `body` lay it out (indenting needs a vertical layout).
        let open = header.is_open();
        drop(header);
        let mut persisted = egui::collapsing_header::CollapsingState::load_with_default_open(
            ui.ctx(),
            tree_node_id(node),
            true,
        );
        persisted.set_open(open);
        persisted.store(ui.ctx());
    });
}

fn member_label(app: &RosmApp, member: &Member) -> String {
    let reference = member_primitive(member);
    if let Some(name) = super::presets::preset_display_name(
        &app.editor.data,
        &app.presets,
        reference,
        app.shell.language,
    ) {
        return name;
    }
    format!("{} {}", member.kind, member.id)
}

fn relation_label(relation: &Relation, tr: crate::i18n::Language) -> String {
    let tags = tag_summary(&relation.tags);
    if tags.is_empty() {
        format!("{} {} ({} {})", tr.t("Relation"), relation.id, relation.members.len(), tr.t("members"))
    } else {
        format!(
            "{} {} ({} {})  {tags}",
            tr.t("Relation"),
            relation.id,
            relation.members.len(),
            tr.t("members")
        )
    }
}

fn tag_summary(tags: &Tags) -> String {
    tags.iter()
        .take(2)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ")
}
