//! The relation editor window.
//!
//! It is a plain egui window over [`RosmApp`]: one relation's member table with
//! add / remove / reorder / role editing. Every table action goes through a
//! core command, so each is one undo step.

use egui::{Button, RichText, TextEdit};

use crate::app::RosmApp;
use crate::osm::Member;

/// Draws both relation windows; call from the shell after the docks.
pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    editor_window(app, ui);
}

fn editor_window(app: &mut RosmApp, ui: &mut egui::Ui) {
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

    let ctx = ui.ctx().clone();
    let mut open = true;
    let mut remove: Option<usize> = None;
    let mut move_member: Option<(usize, usize)> = None;
    let mut role_edit: Option<(usize, String)> = None;
    let mut add_members = false;

    egui::Window::new(format!("Relation {id}"))
        .open(&mut open)
        .default_width(600.0)
        .resizable(true)
        .show(&ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} members - tick rows to remove, edit roles, reorder with the arrows",
                        relation.members.len()
                    ))
                    .weak(),
                );
            });
            ui.separator();
            egui::ScrollArea::vertical()
                .max_height(320.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    egui::Grid::new(format!("relation_members_{id}"))
                        .num_columns(4)
                        .spacing([8.0, 4.0])
                        .striped(true)
                        .show(ui, |ui| {
                            ui.label(RichText::new("#").strong());
                            ui.label(RichText::new("Member").strong());
                            ui.label(RichText::new("Role").strong());
                            ui.label(RichText::new("Order").strong());
                            ui.end_row();
                            for (index, member) in relation.members.iter().enumerate() {
                                let mut ticked = app.shell.relation_editor.is_selected(index);
                                if ui.checkbox(&mut ticked, "").changed() {
                                    app.shell.relation_editor.toggle(index);
                                }
                                ui.label(RichText::new(member_label(member)).monospace());
                                if let Some(role) =
                                    app.shell.relation_editor.roles.get_mut(index)
                                {
                                    let response = ui.add(
                                        TextEdit::singleline(role).desired_width(110.0),
                                    );
                                    if response.lost_focus() {
                                        if let Some(edit) = app
                                            .shell
                                            .relation_editor
                                            .role_edit(index, &relation)
                                        {
                                            role_edit = Some(edit);
                                        }
                                    }
                                }
                                ui.horizontal(|ui| {
                                    if ui
                                        .add_enabled(index > 0, Button::new("↑"))
                                        .on_hover_text("Move up")
                                        .clicked()
                                    {
                                        move_member = Some((index, index - 1));
                                    }
                                    if ui
                                        .add_enabled(
                                            index + 1 < relation.members.len(),
                                            Button::new("↓"),
                                        )
                                        .on_hover_text("Move down")
                                        .clicked()
                                    {
                                        move_member = Some((index, index + 1));
                                    }
                                    if ui
                                        .small_button("×")
                                        .on_hover_text("Remove this member")
                                        .clicked()
                                    {
                                        remove = Some(index);
                                    }
                                });
                                ui.end_row();
                            }
                        });
                });
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("New member role");
                ui.add(
                    TextEdit::singleline(&mut app.shell.relation_editor.new_role)
                        .desired_width(110.0)
                        .hint_text("outer"),
                );
                if ui
                    .button("Add selected primitives")
                    .on_hover_text("Append the current selection with that role")
                    .clicked()
                {
                    add_members = true;
                }
            });
            ui.horizontal(|ui| {
                let ticks = app.shell.relation_editor.selected.len();
                if ui
                    .add_enabled(ticks > 0, Button::new(format!("Remove {ticks} ticked")))
                    .clicked()
                {
                    remove = Some(usize::MAX);
                }
                if ui.button("Close").clicked() {
                    app.shell.relation_editor.close();
                }
            });
        });

    if !open {
        app.shell.relation_editor.close();
    }
    if let Some(index) = remove {
        if index == usize::MAX {
            let indices = app.shell.relation_editor.selected.clone();
            app.remove_relation_members(&indices);
        } else {
            app.remove_relation_members(&[index]);
        }
    }
    if let Some((from, to)) = move_member {
        app.move_relation_member(from, to);
    }
    if let Some((index, role)) = role_edit {
        app.set_relation_member_role(index, &role);
    }
    if add_members {
        app.add_selection_to_relation();
    }
}

fn member_label(member: &Member) -> String {
    format!("{} {}", member.kind, member.id)
}
