//! OSM services: the API client and the download/upload dialogs.
//!
//! The dialogs are plain state (testable without a window); the operations on
//! [`RosmApp`] call the `rosm_core::api` client and apply the result through
//! the core editor, so a download or upload is undoable like any other edit.

use rosm_core::api::{ApiError, Bounds, Changeset, Note, PrimitiveKind, UploadConflict};
use rosm_core::model::DataSet;

use crate::app::RosmApp;
use crate::osm::PrimitiveRef;

/// The bounding-box download dialog.
#[derive(Clone, Debug, Default)]
pub struct DownloadDialog {
    pub open: bool,
    pub min_lat: String,
    pub min_lon: String,
    pub max_lat: String,
    pub max_lon: String,
    pub error: Option<String>,
}

impl DownloadDialog {
    pub fn set_bounds(&mut self, bounds: Bounds) {
        self.min_lat = format!("{:.7}", bounds.min_lat);
        self.min_lon = format!("{:.7}", bounds.min_lon);
        self.max_lat = format!("{:.7}", bounds.max_lat);
        self.max_lon = format!("{:.7}", bounds.max_lon);
    }

    /// Parses the four fields, normalising the corners.
    pub fn bounds(&self) -> Result<Bounds, String> {
        let parse = |text: &str, what: &str| -> Result<f64, String> {
            text.trim()
                .parse()
                .map_err(|_| format!("{what} is not a number"))
        };
        let min_lat = parse(&self.min_lat, "min latitude")?;
        let min_lon = parse(&self.min_lon, "min longitude")?;
        let max_lat = parse(&self.max_lat, "max latitude")?;
        let max_lon = parse(&self.max_lon, "max longitude")?;
        let bounds = Bounds::new((min_lat, min_lon), (max_lat, max_lon));
        if bounds.is_empty() {
            return Err("The download area is empty".to_owned());
        }
        Ok(bounds)
    }
}

/// The changeset-tags upload dialog.
#[derive(Clone, Debug, Default)]
pub struct UploadDialog {
    pub open: bool,
    pub comment: String,
    pub source: String,
    pub error: Option<String>,
}

/// What the user chose for one conflicting primitive.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConflictChoice {
    KeepMine,
    KeepTheirs,
}

impl ConflictChoice {
    pub fn label(self) -> &'static str {
        match self {
            Self::KeepMine => "Keep mine",
            Self::KeepTheirs => "Keep theirs",
        }
    }
}

/// One primitive the server disagreed about.
#[derive(Clone, Debug)]
pub struct ConflictItem {
    pub primitive: PrimitiveRef,
    /// The server's version of the primitive, when it still exists there.
    pub server: Option<DataSet>,
    /// The version the server has (or had, when it is deleted).
    pub server_version: u32,
    /// The local version that was uploaded.
    pub my_version: u32,
    pub choice: Option<ConflictChoice>,
}

impl ConflictItem {
    /// A short description of the server's side.
    pub fn server_summary(&self) -> String {
        match &self.server {
            Some(server) => match primitive_data(server, self.primitive) {
                Some(summary) => summary,
                None => "not in the server response".to_owned(),
            },
            None => "deleted on the server".to_owned(),
        }
    }
}

/// The version and a tag/coordinate summary of one primitive in a data set.
fn primitive_data(data: &DataSet, primitive: PrimitiveRef) -> Option<String> {
    let (version, tags) = match primitive {
        PrimitiveRef::Node(id) => {
            let node = data.node(id)?;
            (
                node.meta.version,
                format!(
                    "{:.7}, {:.7}  {}",
                    node.lat,
                    node.lon,
                    tag_summary(&node.tags)
                ),
            )
        }
        PrimitiveRef::Way(id) => {
            let way = data.way(id)?;
            (
                way.meta.version,
                format!("{} nodes  {}", way.nodes.len(), tag_summary(&way.tags)),
            )
        }
        PrimitiveRef::Relation(id) => {
            let relation = data.relation(id)?;
            (
                relation.meta.version,
                format!(
                    "{} members  {}",
                    relation.members.len(),
                    tag_summary(&relation.tags)
                ),
            )
        }
    };
    Some(format!("version {version}: {tags}"))
}

fn tag_summary(tags: &rosm_core::model::Tags) -> String {
    let text = tags
        .sorted()
        .iter()
        .take(4)
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join(", ");
    if tags.len() > 4 {
        format!("{text}, ...")
    } else {
        text
    }
}

/// The conflict resolution window.
#[derive(Default)]
pub struct ConflictDialog {
    pub open: bool,
    /// The changeset kept open for the retry.
    pub changeset: Option<i64>,
    pub items: Vec<ConflictItem>,
    pub error: Option<String>,
}

/// The read-only changeset manager window.
#[derive(Default)]
pub struct ChangesetManager {
    pub open: bool,
    /// The id field; prefilled with the last uploaded changeset.
    pub id_input: String,
    pub info: Option<Changeset>,
    /// The primitives the changeset contains, as the server returns them.
    pub contents: Option<DataSet>,
    pub error: Option<String>,
}

impl ChangesetManager {
    /// The id typed in the field.
    pub fn id(&self) -> Result<i64, String> {
        self.id_input
            .trim()
            .parse()
            .map_err(|_| "The changeset id is not a number".to_owned())
    }
}

/// The notes list and the notes map layer.
#[derive(Default)]
pub struct NotesState {
    pub open: bool,
    /// Whether note markers are drawn on the map.
    pub visible: bool,
    pub notes: Vec<Note>,
    pub selected: Option<i64>,
    /// Text of a new note to create at the map centre.
    pub new_text: String,
    /// Text of the comment/close/reopen action on the selected note.
    pub comment_text: String,
    pub error: Option<String>,
}

/// Download/upload dialog state.
#[derive(Default)]
pub struct Services {
    pub download: DownloadDialog,
    pub upload: UploadDialog,
    pub conflicts: ConflictDialog,
    pub changesets: ChangesetManager,
    pub notes: NotesState,
}

impl RosmApp {
    /// Bounds of the current data, when there is any.
    pub fn data_bounds(&self) -> Option<Bounds> {
        crate::map::data_bounds(&self.editor.data).map(
            |(min_lat, min_lon, max_lat, max_lon)| Bounds {
                min_lat,
                min_lon,
                max_lat,
                max_lon,
            },
        )
    }

    /// Bounds of the visible map, from the last canvas rectangle.
    pub fn view_bounds(&self) -> Option<Bounds> {
        let rect = self.last_map_rect?;
        if rect.width() < 1.0 || rect.height() < 1.0 {
            return None;
        }
        // Screen y grows downwards: the bottom-left corner has the minimum
        // latitude, the top-right the maximum.
        let (min_lat, min_lon) = self
            .map
            .lat_lon_at(rect, egui::pos2(rect.min.x, rect.max.y));
        let (max_lat, max_lon) = self
            .map
            .lat_lon_at(rect, egui::pos2(rect.max.x, rect.min.y));
        let bounds = Bounds::new((min_lat, min_lon), (max_lat, max_lon));
        (!bounds.is_empty()).then_some(bounds)
    }

    /// Opens the download dialog prefilled with the current view (or the
    /// loaded data).
    pub fn open_download_dialog(&mut self) {
        if let Some(bounds) = self.view_bounds().or_else(|| self.data_bounds()) {
            self.services.download.set_bounds(bounds.padded(0.01));
        }
        self.services.download.error = None;
        self.services.download.open = true;
        self.shell
            .set_status("Download from OSM: choose the area and download");
    }

    /// Fills the download box from the current view.
    pub fn download_current_view(&mut self) {
        match self.view_bounds() {
            Some(bounds) => {
                self.services.download.set_bounds(bounds);
                self.services.download.error = None;
            }
            None => {
                self.services.download.error = Some("The map view is not known yet".to_owned());
            }
        }
    }

    /// Downloads the area in the dialog and merges it into the document.
    pub fn download_from_osm(&mut self) {
        let bounds = match self.services.download.bounds() {
            Ok(bounds) => bounds,
            Err(error) => {
                self.services.download.error = Some(error);
                return;
            }
        };
        match self.api.download(bounds) {
            Ok(data) => {
                let count = data.nodes.len() + data.ways.len() + data.relations.len();
                match self.editor.merge_download(&data) {
                    Ok(report) => {
                        self.invalidate_caches();
                        self.services.download.open = false;
                        self.services.download.error = None;
                        self.request_fit();
                        self.shell.set_status(format!(
                            "Downloaded {count} primitive(s): {} added, {} updated, {} with local edits kept",
                            report.added,
                            report.updated,
                            report.kept_local.len()
                        ));
                    }
                    Err(error) => self.services.download.error = Some(error.to_string()),
                }
            }
            Err(error) => self.services.download.error = Some(error.to_string()),
        }
    }

    /// How many primitives the next upload would send.
    pub fn pending_upload_count(&self) -> usize {
        let data = &self.editor.data;
        data.nodes
            .values()
            .filter(|node| node.modified || node.deleted)
            .count()
            + data
                .ways
                .values()
                .filter(|way| way.modified || way.deleted)
                .count()
            + data
                .relations
                .values()
                .filter(|relation| relation.modified || relation.deleted)
                .count()
    }

    /// Opens the upload dialog. A missing token is shown in the dialog, not
    /// raised as a panic.
    pub fn open_upload_dialog(&mut self) {
        self.services.upload.error = if self.api.has_token() {
            None
        } else {
            Some(
                "No OSM token configured: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE"
                    .to_owned(),
            )
        };
        self.services.upload.open = true;
        let pending = self.pending_upload_count();
        self.shell
            .set_status(format!("Upload: {pending} change(s) to send"));
    }

    /// The changeset tags for the upload dialog.
    pub fn changeset_tags(&self) -> Result<Vec<(String, String)>, String> {
        let comment = self.services.upload.comment.trim();
        if comment.is_empty() {
            return Err("Enter a changeset comment first".to_owned());
        }
        let mut tags = vec![("comment".to_owned(), comment.to_owned())];
        let source = self.services.upload.source.trim();
        if !source.is_empty() {
            tags.push(("source".to_owned(), source.to_owned()));
        }
        tags.push((
            "created_by".to_owned(),
            format!("ROSM {}", env!("CARGO_PKG_VERSION")),
        ));
        Ok(tags)
    }

    /// Uploads the pending changes as one changeset.
    pub fn upload_changes(&mut self) {
        if !self.api.has_token() {
            self.services.upload.error = Some(
                "No OSM token configured: set ROSM_OSM_TOKEN or ROSM_OSM_TOKEN_FILE"
                    .to_owned(),
            );
            return;
        }
        let tags = match self.changeset_tags() {
            Ok(tags) => tags,
            Err(error) => {
                self.services.upload.error = Some(error);
                return;
            }
        };
        if self.pending_upload_count() == 0 {
            self.services.upload.error = Some("There is nothing to upload".to_owned());
            return;
        }
        match self.api.upload(&self.editor.data, &tags) {
            Ok(result) => self.finish_upload(result.changeset, &result.diff),
            Err(error) => self.upload_failed(error),
        }
    }

    fn finish_upload(&mut self, changeset: i64, diff: &rosm_core::api::DiffResult) {
        match self.editor.apply_upload(diff) {
            Ok(count) => {
                self.invalidate_caches();
                self.dirty = false;
                self.services.upload.open = false;
                self.services.upload.error = None;
                self.services.changesets.id_input = changeset.to_string();
                self.shell.set_status(format!(
                    "Uploaded {count} primitive(s) in changeset {changeset}"
                ));
            }
            Err(error) => {
                self.services.upload.error =
                    Some(format!("Uploaded changeset {changeset}, but applying it failed: {error}"));
            }
        }
    }

    fn upload_failed(&mut self, error: ApiError) {
        match error {
            ApiError::Conflict(conflict) => self.open_conflict_dialog(conflict),
            error => self.services.upload.error = Some(error.to_string()),
        }
    }

    // ------------------------------------------------------------------
    // Notes
    // ------------------------------------------------------------------

    /// Opens the notes window and turns the notes layer on.
    pub fn open_notes_dialog(&mut self) {
        self.services.notes.open = true;
        self.services.notes.visible = true;
        self.shell
            .set_status("Notes: download them for the current view");
    }

    /// Downloads the notes of the current view (or of the loaded data).
    pub fn download_notes(&mut self) {
        let Some(bounds) = self.view_bounds().or_else(|| self.data_bounds()) else {
            self.services.notes.error = Some("The map view is not known yet".to_owned());
            return;
        };
        match self.api.notes(bounds.padded(0.01)) {
            Ok(notes) => {
                let count = notes.len();
                self.services.notes.notes = notes;
                self.services.notes.error = None;
                self.services.notes.visible = true;
                self.shell.set_status(format!("Downloaded {count} note(s)"));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Selects a note and centres the map on it.
    pub fn select_note(&mut self, id: i64) {
        let Some(note) = self
            .services
            .notes
            .notes
            .iter()
            .find(|note| note.id == id)
            .cloned()
        else {
            return;
        };
        self.services.notes.selected = Some(id);
        self.map.center_lat = note.lat;
        self.map.center_lon = note.lon;
        self.shell
            .set_status(format!("Note {id}: {}", note.last_text()));
    }

    /// Replaces (or adds) one note from a server answer and selects it.
    fn update_note(&mut self, note: Note) {
        match self
            .services
            .notes
            .notes
            .iter_mut()
            .find(|existing| existing.id == note.id)
        {
            Some(existing) => *existing = note.clone(),
            None => self.services.notes.notes.push(note.clone()),
        }
        self.services.notes.selected = Some(note.id);
        self.services.notes.error = None;
    }

    /// Creates a note at the map centre with the composed text.
    pub fn create_note_at_center(&mut self) {
        let text = self.services.notes.new_text.trim().to_owned();
        if text.is_empty() {
            self.services.notes.error = Some("Enter the note text first".to_owned());
            return;
        }
        match self
            .api
            .create_note(self.map.center_lat, self.map.center_lon, &text)
        {
            Ok(note) => {
                let id = note.id;
                self.services.notes.new_text.clear();
                self.update_note(note);
                self.shell.set_status(format!("Created note {id}"));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Adds the composed comment to the selected note.
    pub fn comment_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        let text = self.services.notes.comment_text.trim().to_owned();
        if text.is_empty() {
            self.services.notes.error = Some("Enter the comment text first".to_owned());
            return;
        }
        match self.api.comment_note(id, &text) {
            Ok(note) => {
                self.services.notes.comment_text.clear();
                self.update_note(note);
                self.shell.set_status(format!("Commented on note {id}"));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Closes the selected note, with the composed text as the reason.
    pub fn close_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        let text = self.services.notes.comment_text.trim().to_owned();
        match self.api.close_note(id, &text) {
            Ok(note) => {
                self.services.notes.comment_text.clear();
                self.update_note(note);
                self.shell.set_status(format!("Closed note {id}"));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// Reopens the selected note, with the composed text as the reason.
    pub fn reopen_selected_note(&mut self) {
        let Some(id) = self.services.notes.selected else {
            self.services.notes.error = Some("Select a note first".to_owned());
            return;
        };
        let text = self.services.notes.comment_text.trim().to_owned();
        match self.api.reopen_note(id, &text) {
            Ok(note) => {
                self.services.notes.comment_text.clear();
                self.update_note(note);
                self.shell.set_status(format!("Reopened note {id}"));
            }
            Err(error) => self.services.notes.error = Some(error.to_string()),
        }
    }

    /// The open note that is selected, for the action buttons.
    pub fn selected_note(&self) -> Option<&Note> {
        self.services
            .notes
            .notes
            .iter()
            .find(|note| Some(note.id) == self.services.notes.selected)
    }

    // ------------------------------------------------------------------
    // Changeset manager
    // ------------------------------------------------------------------

    /// Opens the read-only changeset manager.
    pub fn open_changeset_manager(&mut self) {
        self.services.changesets.open = true;
        self.services.changesets.error = None;
        if self.services.changesets.id_input.is_empty()
            && let Some(changeset) = self.services.conflicts.changeset
        {
            self.services.changesets.id_input = changeset.to_string();
        }
        self.shell
            .set_status("Changeset manager: load a changeset by id");
    }

    /// Fetches the changeset's metadata and its uploaded contents.
    pub fn load_changeset(&mut self) {
        let id = match self.services.changesets.id() {
            Ok(id) => id,
            Err(error) => {
                self.services.changesets.error = Some(error);
                return;
            }
        };
        match self.api.changeset(id) {
            Ok(info) => {
                self.services.changesets.info = Some(info);
                self.services.changesets.error = None;
            }
            Err(error) => {
                self.services.changesets.info = None;
                self.services.changesets.contents = None;
                self.services.changesets.error = Some(error.to_string());
                return;
            }
        }
        match self.api.changeset_download(id) {
            Ok(contents) => self.services.changesets.contents = Some(contents),
            Err(error) => {
                self.services.changesets.contents = None;
                self.services.changesets.error = Some(error.to_string());
            }
        }
    }

    // ------------------------------------------------------------------
    // Conflict resolution
    // ------------------------------------------------------------------

    /// Fills the conflict window from a 409: every conflicting primitive is
    /// fetched from the server so both versions can be shown.
    pub fn open_conflict_dialog(&mut self, conflict: UploadConflict) {
        self.services.upload.open = false;
        let mut items = Vec::new();
        let mut fetch_error = None;
        for (kind, id) in conflict.primitives() {
            let primitive = primitive_ref(kind, id);
            let error_version = conflict
                .errors
                .iter()
                .find(|error| error.primitive() == Some((kind, id)))
                .and_then(|error| error.server_version);
            let (server, server_version) = match self.api.primitive(kind, id) {
                Ok(data) => {
                    let version = primitive_version(&data, primitive)
                        .or(error_version)
                        .unwrap_or(0);
                    let live = crate::osm::is_live(&data, primitive);
                    (live.then_some(data), version)
                }
                Err(error) => {
                    fetch_error = Some(error.to_string());
                    (None, error_version.unwrap_or(0))
                }
            };
            items.push(ConflictItem {
                primitive,
                server,
                server_version,
                my_version: self.local_version(primitive),
                choice: None,
            });
        }
        if items.is_empty() {
            self.services.upload.error = Some(
                "The upload was rejected as a conflict but named no primitive".to_owned(),
            );
            return;
        }
        self.services.conflicts = ConflictDialog {
            open: true,
            changeset: conflict.changeset,
            items,
            error: fetch_error,
        };
        self.shell
            .set_status("Upload conflict: choose keep mine or keep theirs for each primitive");
    }

    fn local_version(&self, primitive: PrimitiveRef) -> u32 {
        match primitive {
            PrimitiveRef::Node(id) => self.editor.data.node(id).map(|node| node.meta.version),
            PrimitiveRef::Way(id) => self.editor.data.way(id).map(|way| way.meta.version),
            PrimitiveRef::Relation(id) => {
                self.editor.data.relation(id).map(|relation| relation.meta.version)
            }
        }
        .unwrap_or(0)
    }

    pub fn set_conflict_choice(&mut self, index: usize, choice: ConflictChoice) {
        if let Some(item) = self.services.conflicts.items.get_mut(index) {
            item.choice = Some(choice);
        }
    }

    pub fn choose_all_conflicts(&mut self, choice: ConflictChoice) {
        for item in &mut self.services.conflicts.items {
            item.choice = Some(choice);
        }
    }

    pub fn conflicts_chosen(&self) -> bool {
        !self.services.conflicts.items.is_empty()
            && self
                .services
                .conflicts
                .items
                .iter()
                .all(|item| item.choice.is_some())
    }

    /// Applies every chosen resolution through the undo stack (keep mine
    /// adopts the server version, keep theirs replaces the primitive) and
    /// retries the upload in the same changeset.
    pub fn resolve_conflicts(&mut self) {
        let items = self.services.conflicts.items.clone();
        if let Some(item) = items.iter().find(|item| item.choice.is_none()) {
            self.services.conflicts.error = Some(format!(
                "Choose keep mine or keep theirs for {}",
                item.primitive.label()
            ));
            return;
        }
        for item in &items {
            let result = match item.choice {
                Some(ConflictChoice::KeepMine) => {
                    if item.server_version == 0 {
                        Err("the server version is unknown".to_owned())
                    } else {
                        self.editor
                            .adopt_server_version(item.primitive.into(), item.server_version)
                            .map_err(|error| error.to_string())
                    }
                }
                Some(ConflictChoice::KeepTheirs) => self
                    .editor
                    .replace_with_server(
                        item.primitive.into(),
                        item.server.as_ref().unwrap_or(&DataSet::default()),
                    )
                    .map_err(|error| error.to_string()),
                None => Err("no choice".to_owned()),
            };
            if let Err(error) = result {
                self.services.conflicts.error =
                    Some(format!("{}: {error}", item.primitive.label()));
                return;
            }
        }
        self.invalidate_caches();
        let changeset = self.services.conflicts.changeset;
        self.services.conflicts.open = false;
        if self.pending_upload_count() == 0 {
            if let Some(changeset) = changeset {
                let _ = self.api.close_changeset(changeset);
            }
            self.shell
                .set_status("Conflicts resolved: nothing left to upload");
            return;
        }
        match changeset {
            Some(changeset) => {
                let change = rosm_core::api::build_osm_change(&self.editor.data);
                match self.api.upload_diff(changeset, &change) {
                    Ok(diff) => {
                        let _ = self.api.close_changeset(changeset);
                        self.finish_upload(changeset, &diff);
                    }
                    Err(ApiError::Conflict(conflict)) => self.open_conflict_dialog(conflict),
                    Err(error) => self.services.conflicts.error = Some(error.to_string()),
                }
            }
            None => self.upload_changes(),
        }
    }
}

fn primitive_ref(kind: PrimitiveKind, id: i64) -> PrimitiveRef {
    match kind {
        PrimitiveKind::Node => PrimitiveRef::Node(id),
        PrimitiveKind::Way => PrimitiveRef::Way(id),
        PrimitiveKind::Relation => PrimitiveRef::Relation(id),
    }
}

fn primitive_version(data: &DataSet, primitive: PrimitiveRef) -> Option<u32> {
    match primitive {
        PrimitiveRef::Node(id) => data.node(id).map(|node| node.meta.version),
        PrimitiveRef::Way(id) => data.way(id).map(|way| way.meta.version),
        PrimitiveRef::Relation(id) => data.relation(id).map(|relation| relation.meta.version),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use rosm_core::api::{ApiConfig, HttpRequest, HttpResponse, OsmApi, Transport};

    use super::*;

    struct MockTransport {
        requests: RefCell<Vec<HttpRequest>>,
        responses: RefCell<Vec<HttpResponse>>,
    }

    struct Shared(Rc<MockTransport>);

    impl Transport for Shared {
        fn send(&self, request: &HttpRequest) -> Result<HttpResponse, ApiError> {
            self.0.requests.borrow_mut().push(request.clone());
            if self.0.responses.borrow().is_empty() {
                return Err(ApiError::Http("no canned response".to_owned()));
            }
            Ok(self.0.responses.borrow_mut().remove(0))
        }
    }

    fn app_with(responses: Vec<HttpResponse>) -> (RosmApp, Rc<MockTransport>) {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' lat='52.9' lon='8.4'/></osm>",
        ));
        let transport = Rc::new(MockTransport {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(responses),
        });
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(Shared(transport.clone())),
        );
        (app, transport)
    }

    #[test]
    fn download_bounds_parse_and_normalize() {
        let mut dialog = DownloadDialog {
            min_lat: "52.9".to_owned(),
            min_lon: "8.4".to_owned(),
            max_lat: "52.8".to_owned(),
            max_lon: "8.2".to_owned(),
            ..DownloadDialog::default()
        };
        let bounds = dialog.bounds().unwrap();
        assert_eq!(bounds.min_lat, 52.8);
        assert_eq!(bounds.max_lon, 8.4);
        dialog.min_lat = "north".to_owned();
        assert!(dialog.bounds().unwrap_err().contains("min latitude"));
    }

    #[test]
    fn download_merges_the_server_data() {
        let (mut app, transport) = app_with(vec![HttpResponse::ok(
            "<osm version='0.6'><node id='1' lat='52.95' lon='8.45'/>\
             <node id='2' lat='52.96' lon='8.46'/></osm>",
        )]);
        app.open_download_dialog();
        app.download_from_osm();
        assert!(!app.services.download.open);
        assert_eq!(app.data().node(1).unwrap().lat, 52.95);
        assert!(app.data().node(2).is_some());
        assert!(app.editor.can_undo());
        assert_eq!(transport.requests.borrow().len(), 1);
    }

    #[test]
    fn a_failed_download_keeps_the_dialog_open_with_the_error() {
        let (mut app, _) = app_with(vec![HttpResponse::status(500, "boom")]);
        app.open_download_dialog();
        app.download_from_osm();
        assert!(app.services.download.open);
        assert!(
            app.services
                .download
                .error
                .as_deref()
                .unwrap()
                .contains("500")
        );
    }

    #[test]
    fn the_missing_token_is_a_dialog_message_not_a_panic() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.api = OsmApi::offline(ApiConfig::new("", None), Box::new(Shared(Rc::new(
            MockTransport {
                requests: RefCell::new(Vec::new()),
                responses: RefCell::new(Vec::new()),
            },
        ))));
        app.open_upload_dialog();
        assert!(app.services.upload.open);
        assert!(
            app.services
                .upload
                .error
                .as_deref()
                .unwrap()
                .contains("ROSM_OSM_TOKEN")
        );
        app.upload_changes();
        assert!(!app.api.has_token());
    }

    #[test]
    fn upload_applies_the_diff_and_clears_the_dirty_flag() {
        let (mut app, transport) = app_with(vec![
            HttpResponse::ok("42"),
            HttpResponse::ok(
                "<diffResult><node old_id='-1' new_id='100' new_version='1'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.draw_node_at(52.5, 8.5);
        app.dirty = true;
        app.services.upload.comment = "Added a node".to_owned();
        app.upload_changes();
        assert_eq!(app.services.upload.error, None);
        assert!(!app.services.upload.open);
        assert!(!app.dirty);
        assert!(app.data().node(100).is_some());
        assert_eq!(transport.requests.borrow().len(), 3);
    }

    fn conflict_app(responses: Vec<HttpResponse>) -> (RosmApp, Rc<MockTransport>) {
        let mut app = RosmApp::new(rosm_core::xml::parse_str(
            "<osm version='0.6'><node id='1' version='1' lat='1' lon='2'>\
             <tag k='name' v='mine'/></node></osm>",
        ));
        app.move_node_to(1, 1.5, 2.5);
        let transport = Rc::new(MockTransport {
            requests: RefCell::new(Vec::new()),
            responses: RefCell::new(responses),
        });
        app.api = OsmApi::offline(
            ApiConfig::new("https://example.test/api/0.6", Some("token".to_owned())),
            Box::new(Shared(transport.clone())),
        );
        app.services.upload.comment = "Edit".to_owned();
        (app, transport)
    }

    fn conflict_409() -> HttpResponse {
        HttpResponse::status(
            409,
            "<diffResult><node old_id='1' new_id='1' new_version='3'>\
               <error>Version mismatch: Provided 1, server had: 3 of Node 1</error>\
             </node></diffResult>",
        )
    }

    #[test]
    fn a_409_opens_the_conflict_window_with_both_versions() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
        ]);
        app.upload_changes();
        assert!(app.services.conflicts.open);
        assert_eq!(app.services.conflicts.changeset, Some(42));
        assert_eq!(app.services.conflicts.items.len(), 1);
        let item = &app.services.conflicts.items[0];
        assert_eq!(item.server_version, 3);
        assert_eq!(item.my_version, 1);
        assert!(item.server_summary().contains("theirs"));
    }

    #[test]
    fn keep_mine_adopts_the_server_version_and_retries_the_upload() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
            HttpResponse::ok(
                "<diffResult><node old_id='1' new_id='1' new_version='4'/></diffResult>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        app.set_conflict_choice(0, ConflictChoice::KeepMine);
        app.resolve_conflicts();
        assert!(!app.services.conflicts.open);
        let node = app.data().node(1).unwrap();
        assert_eq!(node.meta.version, 4);
        assert_eq!(node.tags.get("name"), Some("mine"));
        assert_eq!(transport.requests.borrow().len(), 5);
        assert!(transport.requests.borrow()[3].url.ends_with("/changeset/42/upload"));
    }

    #[test]
    fn keep_theirs_replaces_the_primitive_and_closes_the_changeset() {
        let (mut app, transport) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok(
                "<osm><node id='1' version='3' lat='9' lon='9'>\
                   <tag k='name' v='theirs'/></node></osm>",
            ),
            HttpResponse::ok(""),
        ]);
        app.upload_changes();
        app.set_conflict_choice(0, ConflictChoice::KeepTheirs);
        app.resolve_conflicts();
        let node = app.data().node(1).unwrap();
        assert_eq!(node.meta.version, 3);
        assert_eq!(node.lat, 9.0);
        assert_eq!(node.tags.get("name"), Some("theirs"));
        // Nothing left to upload: the changeset is closed without a second upload.
        assert!(transport.requests.borrow()[3].url.ends_with("/changeset/42/close"));
    }

    #[test]
    fn resolving_needs_a_choice_for_every_conflict() {
        let (mut app, _) = conflict_app(vec![
            HttpResponse::ok("42"),
            conflict_409(),
            HttpResponse::ok("<osm><node id='1' version='3' lat='9' lon='9'/></osm>"),
        ]);
        app.upload_changes();
        app.resolve_conflicts();
        assert!(app.services.conflicts.open);
        assert!(
            app.services
                .conflicts
                .error
                .as_deref()
                .unwrap()
                .contains("Choose")
        );
    }

    #[test]
    fn notes_download_into_the_layer_and_can_be_selected() {
        let (mut app, _) = app_with(vec![HttpResponse::ok(
            "<osm><note id='7' lat='52.9' lon='8.4' status='open'>\
               <comment action='opened'><text>Hello</text></comment></note></osm>",
        )]);
        app.download_notes();
        assert_eq!(app.services.notes.notes.len(), 1);
        assert!(app.services.notes.visible);
        assert_eq!(app.services.notes.notes[0].first_text(), "Hello");
        app.select_note(7);
        assert_eq!(app.services.notes.selected, Some(7));
        assert_eq!(app.map.center_lat, 52.9);
    }

    #[test]
    fn changeset_manager_loads_metadata_and_contents() {
        let (mut app, _) = app_with(vec![
            HttpResponse::ok(
                "<osm><changeset id='9' open='true' user='me'>\
                   <tag k='comment' v='Hi'/></changeset></osm>",
            ),
            HttpResponse::ok("<osm><node id='1' version='2' lat='1' lon='2'/></osm>"),
        ]);
        app.services.changesets.id_input = "9".to_owned();
        app.load_changeset();
        let info = app.services.changesets.info.as_ref().unwrap();
        assert_eq!(info.tag("comment"), Some("Hi"));
        assert!(info.open);
        assert!(
            app.services
                .changesets
                .contents
                .as_ref()
                .unwrap()
                .node(1)
                .is_some()
        );
    }

    #[test]
    fn changeset_manager_needs_a_numeric_id() {
        let (mut app, _) = app_with(Vec::new());
        app.services.changesets.id_input = "abc".to_owned();
        app.load_changeset();
        assert!(
            app.services
                .changesets
                .error
                .as_deref()
                .unwrap()
                .contains("not a number")
        );
    }

    #[test]
    fn upload_needs_a_comment() {
        let (mut app, transport) = app_with(Vec::new());
        app.draw_node_at(52.5, 8.5);
        app.open_upload_dialog();
        app.upload_changes();
        assert!(
            app.services
                .upload
                .error
                .as_deref()
                .unwrap()
                .contains("comment")
        );
        assert!(transport.requests.borrow().is_empty());
    }

    fn note_response(id: i64, status: &str, action: &str, text: &str) -> HttpResponse {
        HttpResponse::ok(format!(
            "<osm><note id='{id}' lat='52.9' lon='8.4' status='{status}' comments='1'>\
               <comment action='{action}' timestamp='2026-01-01' user='u'>\
                 <text>{text}</text>\
               </comment>\
             </note></osm>"
        ))
    }

    #[test]
    fn creating_a_note_adds_it_to_the_list() {
        let (mut app, transport) = app_with(vec![note_response(55, "open", "opened", "hello")]);
        app.services.notes.new_text = " hello ".to_owned();
        app.create_note_at_center();
        assert_eq!(app.services.notes.selected, Some(55));
        assert_eq!(app.services.notes.notes.len(), 1);
        assert_eq!(app.services.notes.notes[0].first_text(), "hello");
        assert!(app.services.notes.new_text.is_empty());
        let requests = transport.requests.borrow();
        assert!(requests[0].url.contains("notes?lat=0&lon=0&text=hello"), "{}", requests[0].url);
    }

    #[test]
    fn commenting_then_closing_the_selected_note_updates_it() {
        let (mut app, transport) = app_with(vec![
            note_response(7, "open", "commented", "done"),
            note_response(7, "closed", "closed", "fixed"),
        ]);
        app.services.notes.notes = vec![Note {
            id: 7,
            lat: 52.9,
            lon: 8.4,
            status: "open".to_owned(),
            comments: vec![rosm_core::api::NoteComment {
                action: "opened".to_owned(),
                text: "problem".to_owned(),
                user: None,
                timestamp: None,
            }],
        }];
        app.services.notes.selected = Some(7);
        app.services.notes.comment_text = "done".to_owned();
        app.comment_selected_note();
        assert_eq!(app.services.notes.notes[0].comments.len(), 1);
        assert_eq!(app.services.notes.notes[0].last_text(), "done");
        assert!(app.services.notes.comment_text.is_empty());

        app.close_selected_note();
        assert!(!app.services.notes.notes[0].is_open());
        let requests = transport.requests.borrow();
        assert_eq!(requests.len(), 2);
        assert!(requests[0].url.contains("notes/7/comment?text=done"));
        assert!(requests[1].url.contains("notes/7/close"));
    }

    #[test]
    fn note_actions_report_a_missing_token_and_empty_text() {
        let mut app = RosmApp::new(crate::osm::DataSet::default());
        app.api = OsmApi::offline(
            ApiConfig::new("", None),
            Box::new(Shared(Rc::new(MockTransport {
                requests: RefCell::new(Vec::new()),
                responses: RefCell::new(Vec::new()),
            }))),
        );
        app.services.notes.new_text = "x".to_owned();
        app.create_note_at_center();
        assert!(
            app.services
                .notes
                .error
                .as_deref()
                .unwrap()
                .contains("ROSM_OSM_TOKEN")
        );

        let (mut app, transport) = app_with(Vec::new());
        app.services.notes.new_text = "  ".to_owned();
        app.create_note_at_center();
        assert!(
            app.services
                .notes
                .error
                .as_deref()
                .unwrap()
                .contains("note text")
        );
        assert!(transport.requests.borrow().is_empty());
    }
}
