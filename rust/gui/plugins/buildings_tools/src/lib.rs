//! JOSM's Buildings tools as a ROSM WASM plugin (ABI v2).
//!
//! The plugin offers one map mode, `buildings`, that draws rectangular or
//! circular buildings with two or three clicks and returns each as one
//! `add_way` op - plus an `insert_node` when a corner landed on a way - the
//! host applies as a single undoable command (ADR-032). It implements the
//! corner/wall/depth rectangle workflow and its drag alternative, circle mode,
//! big-buildings diagonal mode, corner snapping to nodes and ways, angle
//! snapping to a selected way, a fixed width (the diameter for circles), a
//! length step, tags, auto-select, Alt+Z/Alt+R shape switching (ABI v2.3 key
//! events), the rotated crosshair (`cursor_angle`), Escape, the address
//! fields with house-number stepping, and the merge of one address node under
//! the new building (ABI v2.4).
//!
//! The crate is its own workspace under `rust/gui/plugins/buildings_tools/`;
//! `README.md` documents the build command that regenerates the committed
//! `rust/gui/plugins/buildings_tools.wasm`.

pub mod geometry;
pub mod host;
pub mod mode;
pub mod protocol;

#[cfg(target_arch = "wasm32")]
mod wasm;
