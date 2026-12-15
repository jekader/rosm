//! The headless renderer behind the agent API's `screenshot` command.
//!
//! The agent command surface lives in `rosm-core`, which has no painter. This
//! implementation builds a throwaway [`RosmApp`] from the session's document,
//! applies the view and selection, and reuses the offscreen wgpu renderer that
//! `--screenshot` uses. It is only invoked when an agent actually asks for an
//! image, so a text-only MCP session never touches the GPU.

use rosm_core::agent::{AgentRenderer, AgentView};
use rosm_core::editor::Primitive;
use rosm_core::model::DataSet;

use crate::app::RosmApp;
use crate::osm::PrimitiveRef;

/// Renders one PNG per call into a temporary file the renderer already knows
/// how to write, then returns its bytes.
pub struct GuiAgentRenderer {
    counter: u64,
}

impl GuiAgentRenderer {
    pub fn new() -> Self {
        Self { counter: 0 }
    }
}

impl AgentRenderer for GuiAgentRenderer {
    fn render_png(
        &mut self,
        data: &DataSet,
        view: &AgentView,
        selection: &[Primitive],
        width: u32,
        height: u32,
    ) -> Result<Vec<u8>, String> {
        let mut app = RosmApp::new(data.clone());
        app.set_view(view.center.lat, view.center.lon, view.zoom);
        app.clear_selection();
        for primitive in selection {
            let primitive = match primitive {
                Primitive::Node(id) => PrimitiveRef::Node(*id),
                Primitive::Way(id) => PrimitiveRef::Way(*id),
                Primitive::Relation(id) => PrimitiveRef::Relation(*id),
            };
            app.select_primitive(primitive);
        }
        self.counter += 1;
        let path = std::env::temp_dir().join(format!(
            "rosm-agent-screenshot-{}-{}.png",
            std::process::id(),
            self.counter
        ));
        crate::screenshot::render_frame_report(&mut app, width, height, &path)
            .map_err(|error| error.to_string())?;
        let bytes = std::fs::read(&path).map_err(|error| error.to_string())?;
        std::fs::remove_file(&path).ok();
        Ok(bytes)
    }
}
