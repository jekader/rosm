//! ROSM headless editor core.
//!
//! M1 "open-edit-save": an OSM data model with undoable edit commands, OSM XML read/write,
//! and a workflow runner used to diff behavior against the Java JOSM oracle.

pub mod align;
pub mod api;
pub mod distribute;
pub mod dump;
pub mod editor;
pub mod inflate;
pub mod join_areas;
pub mod model;
pub mod orthogonalize;
pub mod pbf;
pub mod simplify;
pub mod workflow;
pub mod xml;

pub use editor::{EditError, Editor, Primitive};
pub use model::{DataSet, IdGenerator};
