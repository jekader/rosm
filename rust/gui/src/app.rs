//! The eframe application: shell state around the OSM data and map viewport.

use std::io;
use std::path::Path;

use crate::map::{MapView, data_bounds};
use crate::osm::{DataSet, PrimitiveRef, parse_file};
use crate::ui::shortcuts::{self, Command};
use crate::ui::{Shell, ThemeMode, canvas, docks, menu, status, theme, toolbar};

/// The whole GUI state. Everything except [`RosmApp::show`] is window-free.
pub struct RosmApp {
    pub data: DataSet,
    pub map: MapView,
    /// Last cursor position over the map, in degrees.
    pub cursor: Option<(f64, f64)>,
    /// File the data came from, shown in the layer list.
    pub source: Option<String>,
    /// Menus, docks, selection and status message.
    pub shell: Shell,
    needs_fit: bool,
    applied_theme: Option<ThemeMode>,
}

impl RosmApp {
    pub fn new(data: DataSet) -> Self {
        Self {
            data,
            map: MapView::default(),
            cursor: None,
            source: None,
            shell: Shell::default(),
            needs_fit: true,
            applied_theme: None,
        }
    }

    /// Reads an OSM XML file and prepares an app for it.
    pub fn open(path: &Path) -> io::Result<Self> {
        let data = parse_file(path)?;
        let mut app = Self::new(data);
        app.set_source(path);
        Ok(app)
    }

    fn set_source(&mut self, path: &Path) {
        let source = path.display().to_string();
        self.shell.path_input = source.clone();
        self.source = Some(source);
    }

    /// Replaces the current data with another OSM XML file.
    pub fn open_path(&mut self, path: &Path) -> io::Result<()> {
        let data = parse_file(path)?;
        self.data = data;
        self.set_source(path);
        self.shell.selection = None;
        self.map.show_nodes = true;
        self.map.show_ways = true;
        self.request_fit();
        self.shell.set_status(format!("Opened {}", path.display()));
        Ok(())
    }

    /// Selects a primitive if it exists; returns whether it did.
    pub fn select_primitive(&mut self, primitive: PrimitiveRef) -> bool {
        let exists = match primitive {
            PrimitiveRef::Node(id) => self.data.node(id).is_some(),
            PrimitiveRef::Way(id) => self.data.way(id).is_some(),
            PrimitiveRef::Relation(id) => self.data.relation(id).is_some(),
        };
        if exists {
            self.shell.selection = Some(primitive);
            self.shell
                .set_status(format!("Selected {}", primitive.label()));
        }
        exists
    }

    pub fn request_fit(&mut self) {
        self.needs_fit = true;
    }

    /// Frames the data once; the canvas calls this before painting.
    pub fn fit_if_needed(&mut self, rect: egui::Rect) {
        if !self.needs_fit {
            return;
        }
        if let Some((min_lat, min_lon, max_lat, max_lon)) = data_bounds(&self.data) {
            self.map
                .fit_bounds(rect, min_lat, min_lon, max_lat, max_lon);
        }
        self.needs_fit = false;
    }

    /// Runs a menu/toolbar/shortcut command. Editing commands are honest stubs.
    pub fn run_command(&mut self, command: Command, ctx: &egui::Context) {
        match command {
            Command::Open => {
                self.shell.open_dialog = true;
                if self.shell.path_input.is_empty() {
                    if let Some(source) = &self.source {
                        self.shell.path_input = source.clone();
                    }
                }
                self.shell.set_status("Enter a path to an OSM file");
            }
            Command::Save => self
                .shell
                .set_status("Save is coming in M1 - no file is written yet"),
            Command::Quit => ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            Command::Undo => self
                .shell
                .set_status("Undo is coming in M1 - there are no edits yet"),
            Command::Redo => self
                .shell
                .set_status("Redo is coming in M1 - there are no edits yet"),
            Command::Delete => self
                .shell
                .set_status("Delete is coming in M1 - editing is not enabled"),
            Command::Fit => self.request_fit(),
        }
    }

    /// Draws one frame of the whole shell.
    pub fn show(&mut self, ui: &mut egui::Ui) {
        if self.applied_theme != Some(self.shell.theme) {
            theme::apply(ui.ctx(), self.shell.theme);
            self.applied_theme = Some(self.shell.theme);
        }
        shortcuts::handle(self, ui.ctx());
        menu::show(self, ui);
        toolbar::show(self, ui);
        status::show(self, ui);
        docks::show_left(self, ui);
        docks::show_right(self, ui);
        canvas::show(self, ui);
        menu::windows(self, ui);
    }
}

impl eframe::App for RosmApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }
}
