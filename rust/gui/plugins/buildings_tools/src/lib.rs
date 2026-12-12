//! JOSM's Buildings tools as a ROSM WASM plugin (ABI v2).
//!
//! The plugin offers one map mode, `buildings`, that draws rectangular
//! buildings from pointer events and returns them as one `add_way` op the host
//! applies as a single undoable command (ADR-032). This round is the core:
//! rectangle mode with drag-a-wall, two-click diagonal, angle snapping to a
//! selected way, a fixed width, a length step, tags, auto-select and Escape.
//! Circle mode, the address dialog, big buildings, the rotate crosshair and
//! the address-node merge are the next item.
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
