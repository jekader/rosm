//! Editor-facing OSM API sessions.
//!
//! These functions are the glue between the API client and the editor core:
//! [`download`] fetches map data into a data set, [`upload`] sends an editor's changes in a
//! changeset and applies the server's diffResult as **one undoable step**, and
//! [`ConflictSummary`] turns a 409 into the per-primitive list the CLI prints. The typed
//! [`ApiError`] is kept: a conflict still returns [`ApiError::Conflict`] with the server's
//! diffResult, it is never flattened to a string.

use std::fmt;

use crate::editor::Editor;
use crate::model::DataSet;

use super::changes::{DiffEntry, has_changes};
use super::{ApiError, ChangesetTags, DiffResult, OsmApi, PrimitiveKind};

/// A geographic bounding box in degrees, written `minlat,minlon,maxlat,maxlon` (latitude
/// first, as `--download` takes it; the API client reorders it for the map query).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Bbox {
    pub minlat: f64,
    pub minlon: f64,
    pub maxlat: f64,
    pub maxlon: f64,
}

impl Bbox {
    /// Parses `minlat,minlon,maxlat,maxlon`; range/order checks happen when downloading.
    pub fn parse(text: &str) -> Result<Self, ApiError> {
        let parts: Vec<&str> = text.split(',').map(str::trim).collect();
        if parts.len() != 4 {
            return Err(ApiError::InvalidArgument(format!(
                "bbox must be minlat,minlon,maxlat,maxlon (four numbers), got {text:?}"
            )));
        }
        let mut values = [0.0f64; 4];
        for (slot, part) in values.iter_mut().zip(&parts) {
            *slot = part.parse().map_err(|_| {
                ApiError::InvalidArgument(format!("bbox value {part:?} is not a number"))
            })?;
        }
        Ok(Self {
            minlat: values[0],
            minlon: values[1],
            maxlat: values[2],
            maxlon: values[3],
        })
    }
}

impl fmt::Display for Bbox {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{},{},{},{}",
            self.minlat, self.minlon, self.maxlat, self.maxlon
        )
    }
}

/// Downloads the map data for `bbox`.
pub fn download(api: &OsmApi, bbox: Bbox) -> Result<DataSet, ApiError> {
    api.download_map(bbox.minlat, bbox.minlon, bbox.maxlat, bbox.maxlon)
}

/// The result of a successful upload.
#[derive(Clone, Debug)]
pub struct UploadOutcome {
    pub changeset_id: i64,
    /// The server's answer, already applied to the editor.
    pub diff: DiffResult,
    /// Closing the changeset failed after the upload succeeded; the changes are still applied.
    pub close_error: Option<ApiError>,
}

/// Creates a changeset, uploads the editor's changes, applies the server's diffResult through
/// the undo stack as one step, and closes the changeset.
///
/// On an upload error nothing is applied and the editor keeps its state. A 409 is returned as
/// [`ApiError::Conflict`] carrying the server's diffResult (use [`ConflictSummary::from_error`]
/// to print it). The changeset is closed on a best-effort basis on failure, but that error is
/// never allowed to mask the upload error.
pub fn upload(
    editor: &mut Editor,
    api: &OsmApi,
    tags: &ChangesetTags,
) -> Result<UploadOutcome, ApiError> {
    if !has_changes(&editor.data) {
        return Err(ApiError::InvalidArgument(
            "nothing to upload: no primitive was created, modified or deleted".into(),
        ));
    }
    let changeset_id = api.create_changeset(&tags.to_tags())?;
    let diff = match api.upload_diff(changeset_id, &editor.data) {
        Ok(diff) => diff,
        Err(error) => {
            let _ = api.close_changeset(changeset_id);
            return Err(error);
        }
    };
    editor.apply_undoable("Upload changes", |data| {
        diff.apply(data);
        // `OsmDataLayer.cleanupAfterUpload`: uploaded tombstones are really deleted.
        data.purge_deleted();
    });
    let close_error = api.close_changeset(changeset_id).err();
    Ok(UploadOutcome {
        changeset_id,
        diff,
        close_error,
    })
}

/// Why one primitive was rejected in a 409.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictKind {
    /// The local and server versions differ.
    VersionMismatch { local: u32, server: u32 },
    /// The primitive is locally marked deleted (the server still has a version of it).
    DeletedLocally { server: Option<u32> },
    /// The diff names a primitive the local data set does not contain.
    MissingLocally,
    /// No more specific reason (for example a rejected new primitive).
    Rejected,
}

impl fmt::Display for ConflictKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConflictKind::VersionMismatch { local, server } => {
                write!(f, "version mismatch (local {local}, server {server})")
            }
            ConflictKind::DeletedLocally {
                server: Some(server),
            } => {
                write!(f, "deleted locally (server version {server})")
            }
            ConflictKind::DeletedLocally { server: None } => write!(f, "deleted locally"),
            ConflictKind::MissingLocally => write!(f, "missing from the local data"),
            ConflictKind::Rejected => write!(f, "rejected by the server"),
        }
    }
}

/// One rejected primitive in a conflict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConflictItem {
    pub kind: PrimitiveKind,
    pub id: i64,
    pub conflict: ConflictKind,
}

/// A readable summary of an upload conflict: the server's message, the rejected primitives
/// and the primitives the server did accept (which are deliberately **not** applied).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConflictSummary {
    pub message: Option<String>,
    pub conflicts: Vec<ConflictItem>,
    /// Entries with a `new_id`: the server accepted them, but a 409 means nothing is applied.
    pub accepted: Vec<DiffEntry>,
}

impl ConflictSummary {
    /// Classifies a 409 against the local data set; `None` for any other error.
    pub fn from_error(error: &ApiError, data: &DataSet) -> Option<Self> {
        let ApiError::Conflict { message, diff } = error else {
            return None;
        };
        let mut conflicts = Vec::new();
        let mut accepted = Vec::new();
        for entry in &diff.entries {
            if entry.new_id.is_some() {
                accepted.push(entry.clone());
            } else {
                conflicts.push(ConflictItem {
                    kind: entry.kind,
                    id: entry.old_id,
                    conflict: classify(entry, data),
                });
            }
        }
        Some(Self {
            message: message.clone(),
            conflicts,
            accepted,
        })
    }
}

fn classify(entry: &DiffEntry, data: &DataSet) -> ConflictKind {
    let local = match entry.kind {
        PrimitiveKind::Node => data
            .node(entry.old_id)
            .map(|primitive| (primitive.meta.version, primitive.deleted)),
        PrimitiveKind::Way => data
            .way(entry.old_id)
            .map(|primitive| (primitive.meta.version, primitive.deleted)),
        PrimitiveKind::Relation => data
            .relation(entry.old_id)
            .map(|primitive| (primitive.meta.version, primitive.deleted)),
    };
    let server = entry.new_version;
    match local {
        None => ConflictKind::MissingLocally,
        Some((_, true)) => ConflictKind::DeletedLocally { server },
        Some((local, false)) => match server {
            Some(server) if server != local => ConflictKind::VersionMismatch { local, server },
            _ => ConflictKind::Rejected,
        },
    }
}

impl fmt::Display for ConflictSummary {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let detail = self
            .message
            .as_deref()
            .unwrap_or("the server rejected the upload");
        writeln!(f, "upload conflict (409): {detail}")?;
        writeln!(f, "conflicting primitives (nothing was applied):")?;
        if self.conflicts.is_empty() {
            writeln!(f, "  no per-primitive details were returned by the server")?;
        }
        for item in &self.conflicts {
            writeln!(f, "  {} {}: {}", item.kind.as_str(), item.id, item.conflict)?;
        }
        if !self.accepted.is_empty() {
            write!(f, "accepted by the server but not applied:")?;
            for (index, entry) in self.accepted.iter().enumerate() {
                if index > 0 {
                    write!(f, ",")?;
                }
                write!(f, " {} {}", entry.kind.as_str(), entry.old_id)?;
                match entry.new_id {
                    Some(new_id) if new_id != entry.old_id => write!(f, " -> {new_id}")?,
                    _ => {}
                }
                if let Some(version) = entry.new_version {
                    write!(f, " (version {version})")?;
                }
            }
            writeln!(f)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{DataSet, Node, Way};

    fn versioned_node(id: i64, version: u32) -> Node {
        let mut node = Node::new(id, 1.0, 2.0);
        node.meta.version = version;
        node
    }

    #[test]
    fn parses_a_bbox_in_website_order() {
        let bbox = Bbox::parse("1.5, -2, 3, 4.25").unwrap();
        assert_eq!(
            bbox,
            Bbox {
                minlat: 1.5,
                minlon: -2.0,
                maxlat: 3.0,
                maxlon: 4.25
            }
        );
        assert!(Bbox::parse("1,2,3").is_err());
        assert!(Bbox::parse("1,2,3,east").is_err());
    }

    #[test]
    fn classifies_a_conflict_against_local_data() {
        let mut data = DataSet::default();
        data.insert_node(versioned_node(5, 1));
        let mut deleted = versioned_node(6, 2);
        deleted.deleted = true;
        data.insert_node(deleted);
        data.insert_way(Way::new(7));

        let error = ApiError::Conflict {
            message: Some("Version mismatch".into()),
            diff: DiffResult::parse(
                r#"<diffResult version="0.6">
                    <node old_id="5" new_version="2"/>
                    <node old_id="6" new_version="3"/>
                    <way old_id="7" new_version="1"/>
                    <node old_id="8" new_version="1"/>
                    <node old_id="-1" new_id="101" new_version="1"/>
                </diffResult>"#,
            )
            .unwrap(),
        };
        let summary = ConflictSummary::from_error(&error, &data).unwrap();
        assert_eq!(summary.conflicts.len(), 4);
        assert_eq!(
            summary.conflicts[0].conflict,
            ConflictKind::VersionMismatch {
                local: 1,
                server: 2
            }
        );
        assert_eq!(
            summary.conflicts[1].conflict,
            ConflictKind::DeletedLocally { server: Some(3) }
        );
        assert_eq!(
            summary.conflicts[2].conflict,
            ConflictKind::VersionMismatch {
                local: 0,
                server: 1
            }
        );
        assert_eq!(summary.conflicts[3].conflict, ConflictKind::MissingLocally);
        assert_eq!(summary.accepted.len(), 1);

        let text = summary.to_string();
        assert!(
            text.contains("node 5: version mismatch (local 1, server 2)"),
            "{text}"
        );
        assert!(
            text.contains("node 6: deleted locally (server version 3)"),
            "{text}"
        );
        assert!(
            text.contains("node 8: missing from the local data"),
            "{text}"
        );
        assert!(
            text.contains("accepted by the server but not applied: node -1 -> 101"),
            "{text}"
        );
    }

    #[test]
    fn only_conflicts_are_classified() {
        let data = DataSet::default();
        assert!(ConflictSummary::from_error(&ApiError::MissingToken, &data).is_none());
    }
}
