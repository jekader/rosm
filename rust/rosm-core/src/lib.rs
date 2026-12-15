//! ROSM headless editor core.
//!
//! M1 "open-edit-save": an OSM data model with undoable edit commands, OSM
//! XML/PBF I/O and GPX import/export (with transparent gzip/bzip2), and a
//! workflow runner used to diff behavior against the Java JOSM oracle.

pub mod align;
pub mod agent;
pub mod api;
pub mod distribute;
pub mod dump;
pub mod editor;
pub mod formats;
pub mod gpx;
pub mod hash;
pub mod inflate;
pub mod join_areas;
pub mod model;
pub mod opening_hours;
pub mod orthogonalize;
pub mod pbf;
pub mod plugin;
pub mod pmap;
pub mod preset;
pub mod preset_xml;
pub mod relation_index;
pub mod search;
pub mod simplify;
pub mod validation;
pub mod workflow;
pub mod xml;

pub use editor::{Clipboard, DeleteReport, EditError, Editor, Primitive};
pub use model::{DataSet, IdGenerator};
pub use preset::Preset;
pub use search::SearchQuery;
