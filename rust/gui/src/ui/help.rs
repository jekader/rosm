//! The Help → Help window: a topic list, a search field and the rendered
//! Markdown of the bundled topics.

use egui::{RichText, TextEdit};

use crate::app::RosmApp;
use crate::help::{parse_markdown, Block, Span, TOPICS};

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.help.open {
        return;
    }
    let ctx = ui.ctx().clone();
    let mut open = true;
    crate::ui::windows::window(
        app,
        &ctx,
        "help",
        tr.t("Help"),
        egui::vec2(900.0, 640.0),
    )
    .open(&mut open)
    .show(&ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(tr.t("Search"));
                let response = ui.add(
                    TextEdit::singleline(&mut app.shell.help.query)
                        .desired_width(320.0)
                        .hint_text(tr.t("topic, title or words in the text")),
                );
                if response.changed() {
                    app.shell.help.scroll_to_top = true;
                }
                if ui.button(tr.t("Clear")).clicked() {
                    app.shell.help.query.clear();
                    app.shell.help.scroll_to_top = true;
                }
                ui.label(
                    RichText::new(format!("{} {}", TOPICS.len(), tr.t("topic(s)")))
                        .weak()
                        .size(11.0),
                );
            });
            ui.separator();
            let results = app.shell.help.filtered(tr);
            if results.is_empty() {
                ui.label(
                    RichText::new(tr.t("No topic matches the search."))
                        .weak()
                        .size(12.0),
                );
                ui.add_space(4.0);
                ui.label(
                    RichText::new(tr.t("Clear the search to list every topic again."))
                        .weak()
                        .size(11.0),
                );
                return;
            }
            if !results.contains(&app.shell.help.selected) {
                app.shell.help.selected = results[0];
                app.shell.help.scroll_to_top = true;
            }
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(
                    // The help body scrolls; a scroll area reports an unbounded
                    // height, so cap the topic list instead of asking for it.
                    egui::vec2(190.0, ui.available_height().min(520.0)),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("help_topic_list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                for index in &results {
                                    let topic = &TOPICS[*index];
                                    if ui
                                        .selectable_label(
                                            app.shell.help.selected == *index,
                                            tr.t(topic.title),
                                        )
                                        .clicked()
                                    {
                                        app.shell.help.selected = *index;
                                        app.shell.help.scroll_to_top = true;
                                    }
                                }
                            });
                    },
                );
                ui.separator();
                ui.vertical(|ui| {
                    let mut area = egui::ScrollArea::vertical()
                        .id_salt("help_topic_content")
                        .auto_shrink([false, false]);
                    if app.shell.help.scroll_to_top {
                        area = area.vertical_scroll_offset(0.0);
                        app.shell.help.scroll_to_top = false;
                    }
                    let topic = app.shell.help.current();
                    let blocks = parse_markdown(tr.t(topic.body));
                    area.show(ui, |ui| {
                        ui.set_min_width((ui.available_width() - 12.0).max(200.0));
                        for block in &blocks {
                            render_block(ui, block);
                        }
                        ui.add_space(8.0);
                        ui.label(
                            RichText::new(app.shell.tf(
                                "Offline help bundled with ROSM {0} · \
                                 the JOSM wiki has the complete manual",
                                &[&env!("CARGO_PKG_VERSION")],
                            ))
                            .weak()
                            .size(10.5),
                        );
                    });
                });
            });
        });
    if !open {
        app.shell.help.open = false;
    }
}

fn render_block(ui: &mut egui::Ui, block: &Block) {
    match block {
        Block::Heading(level, spans) => {
            ui.add_space(if *level <= 1 { 2.0 } else { 8.0 });
            let size = match level {
                1 => 20.0,
                2 => 16.0,
                _ => 14.0,
            };
            ui.horizontal_wrapped(|ui| {
                for span in spans {
                    let mut text = RichText::new(span_text(span)).strong().size(size);
                    if matches!(span, Span::Code(_)) {
                        text = text.monospace();
                    }
                    ui.label(text);
                }
            });
            ui.add_space(3.0);
        }
        Block::Paragraph(spans) => {
            ui.horizontal_wrapped(|ui| {
                for span in spans {
                    render_span(ui, span);
                }
            });
            ui.add_space(4.0);
        }
        Block::Bullet(spans) => {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new("•").strong());
                ui.horizontal_wrapped(|ui| {
                    for span in spans {
                        render_span(ui, span);
                    }
                });
            });
            ui.add_space(2.0);
        }
        Block::Numbered(number, spans) => {
            ui.horizontal_top(|ui| {
                ui.label(RichText::new(format!("{number}.")).strong());
                ui.horizontal_wrapped(|ui| {
                    for span in spans {
                        render_span(ui, span);
                    }
                });
            });
            ui.add_space(2.0);
        }
        Block::Code(text) => {
            egui::Frame::new()
                .fill(ui.visuals().extreme_bg_color)
                .inner_margin(egui::Margin::symmetric(6, 4))
                .corner_radius(3.0)
                .show(ui, |ui| {
                    ui.add(egui::Label::new(
                        RichText::new(text).monospace().size(12.0),
                    ));
                });
            ui.add_space(4.0);
        }
    }
}

fn span_text(span: &Span) -> &str {
    match span {
        Span::Text(text) | Span::Bold(text) | Span::Code(text) => text,
    }
}

fn render_span(ui: &mut egui::Ui, span: &Span) {
    match span {
        Span::Text(text) => {
            ui.label(RichText::new(text));
        }
        Span::Bold(text) => {
            ui.label(RichText::new(text).strong());
        }
        Span::Code(text) => {
            ui.label(RichText::new(text).monospace().background_color(
                ui.visuals().extreme_bg_color,
            ));
        }
    }
}
