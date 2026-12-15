//! View navigation dialogs: jump to a coordinate, JOSM's
//! `JumpToPositionAction`.

use egui::RichText;

use crate::app::RosmApp;

/// Parses the dialog's latitude and longitude fields.
pub fn parse_position(lat: &str, lon: &str) -> Result<(f64, f64), String> {
    let lat: f64 = lat
        .trim()
        .parse()
        .map_err(|_| "Enter a latitude between -90 and 90".to_owned())?;
    let lon: f64 = lon
        .trim()
        .parse()
        .map_err(|_| "Enter a longitude between -180 and 180".to_owned())?;
    if !(-90.0..=90.0).contains(&lat) || !lat.is_finite() {
        return Err("Enter a latitude between -90 and 90".to_owned());
    }
    if !(-180.0..=180.0).contains(&lon) || !lon.is_finite() {
        return Err("Enter a longitude between -180 and 180".to_owned());
    }
    Ok((lat, lon))
}

pub fn windows(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    jump_window(app, ui);
}

fn jump_window(app: &mut RosmApp, ui: &mut egui::Ui) {
    let tr = app.shell.language;
    if !app.shell.jump_dialog {
        return;
    }
    let mut open = true;
    let mut jump = false;
    crate::ui::windows::window(
        app,
        ui.ctx(),
        "jump_to_position",
        tr.t("Jump to position"),
        egui::vec2(360.0, 220.0),
    )
    .resizable(false)
    .open(&mut open)
    .show(ui.ctx(), |ui| {
            ui.label(tr.t("Centre the map on a latitude/longitude without moving the zoom."));
            egui::Grid::new("jump_position_grid")
                .num_columns(2)
                .spacing([10.0, 4.0])
                .show(ui, |ui| {
                    ui.label(tr.t("Latitude"));
                    let lat = ui.add(
                        egui::TextEdit::singleline(&mut app.shell.jump_lat)
                            .desired_width(180.0)
                            .hint_text(tr.t("52.5163")),
                    );
                    ui.end_row();
                    ui.label(tr.t("Longitude"));
                    let lon = ui.add(
                        egui::TextEdit::singleline(&mut app.shell.jump_lon)
                            .desired_width(180.0)
                            .hint_text(tr.t("13.3777")),
                    );
                    ui.end_row();
                    let submitted = (lat.lost_focus() || lon.lost_focus())
                        && ui.input(|input| input.key_pressed(egui::Key::Enter));
                    if submitted {
                        jump = true;
                    }
                });
            if let Some(error) = &app.shell.jump_error {
                ui.add_space(4.0);
                ui.label(RichText::new(error).color(ui.visuals().error_fg_color));
            }
            crate::ui::rtl::horizontal(ui, |ui| {
                if ui.button(tr.t("Jump")).clicked() {
                    jump = true;
                }
                if ui.button(tr.t("Cancel")).clicked() {
                    app.shell.jump_dialog = false;
                }
            });
            ui.label(
                RichText::new(tr.t("Ctrl+J reopens this dialog; the current zoom is kept."))
                    .weak()
                    .size(11.0),
            );
        });
    if !open {
        app.shell.jump_dialog = false;
    }
    if jump {
        app.jump_to_position();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_are_parsed_and_range_checked() {
        assert_eq!(parse_position("52.5", "8.4").unwrap(), (52.5, 8.4));
        assert_eq!(parse_position(" -90 ", " 180 ").unwrap(), (-90.0, 180.0));
        assert!(parse_position("91", "0").is_err());
        assert!(parse_position("0", "-181").is_err());
        assert!(parse_position("north", "0").is_err());
        assert!(parse_position("NaN", "0").is_err());
    }

    #[test]
    fn jumping_centres_the_map_and_keeps_the_zoom() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.map.zoom = 1234.0;
        app.open_jump_dialog();
        assert!(app.shell.jump_dialog);
        assert_eq!(app.shell.jump_lat, "0.0000000");
        app.shell.jump_lat = "52.5".to_owned();
        app.shell.jump_lon = "8.4".to_owned();
        app.jump_to_position();
        assert!((app.map.center_lat - 52.5).abs() < 1e-9);
        assert!((app.map.center_lon - 8.4).abs() < 1e-9);
        assert!((app.map.zoom - 1234.0).abs() < 1e-9);
        assert!(!app.shell.jump_dialog);
        assert!(app.shell.status.contains("52.5"));

        app.shell.jump_lat = "not a number".to_owned();
        app.jump_to_position();
        assert!(app.shell.jump_error.is_some());
        assert!(app.shell.jump_dialog);
    }
}
