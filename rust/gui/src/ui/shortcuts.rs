//! Keyboard shortcuts and the command they run.
//!
//! The mapping is plain data so it can be tested without a window, and the
//! menus show the same labels through [`Command::shortcut_label`].

use egui::{Context, Key, KeyboardShortcut, Modifiers};

use crate::app::RosmApp;

/// A user-level action, whether it comes from a menu, the toolbar, a shortcut
/// or (later) a command palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Command {
    Open,
    Save,
    Quit,
    Undo,
    Redo,
    SelectAll,
    InvertSelection,
    SelectionList,
    ZoomToSelection,
    ZoomToLayer,
    ZoomToConflict,
    ZoomToDownload,
    ZoomToProblem,
    ZoomPrevious,
    ZoomNext,
    Copy,
    CopyCoordinates,
    CopyUrl,
    Paste,
    PasteTags,
    Duplicate,
    Delete,
    DeleteWithReferences,
    SplitWay,
    CombineWays,
    ReverseWay,
    MergeNodes,
    JoinNodeToWay,
    MoveNodeOntoWay,
    UnglueNode,
    UnjoinNodeFromWay,
    Search,
    Filter,
    FilterEnable,
    FilterHide,
    Presets,
    FollowLine,
    AlignInLine,
    AlignInCircle,
    CreateCircle,
    Orthogonalize,
    CreateMultipolygon,
    JoinAreas,
    SimplifyWay,
    DistributeNodes,
    Mirror,
    History,
    ObjectHistory,
    Inspect,
    CloseWay,
    Fit,
    ZoomIn,
    ZoomOut,
    Finish,
    Preferences,
    Escape,
}

impl Command {
    pub const ALL: [Self; 56] = [
        Self::Open,
        Self::Save,
        Self::Quit,
        Self::Undo,
        Self::Redo,
        Self::SelectAll,
        Self::InvertSelection,
        Self::SelectionList,
        Self::ZoomToSelection,
        Self::ZoomToLayer,
        Self::ZoomToConflict,
        Self::ZoomToDownload,
        Self::ZoomToProblem,
        Self::ZoomPrevious,
        Self::ZoomNext,
        Self::Copy,
        Self::CopyCoordinates,
        Self::CopyUrl,
        Self::Paste,
        Self::PasteTags,
        Self::Duplicate,
        Self::Delete,
        Self::DeleteWithReferences,
        Self::SplitWay,
        Self::CombineWays,
        Self::ReverseWay,
        Self::MergeNodes,
        Self::JoinNodeToWay,
        Self::MoveNodeOntoWay,
        Self::UnglueNode,
        Self::UnjoinNodeFromWay,
        Self::Search,
        Self::Filter,
        Self::FilterEnable,
        Self::FilterHide,
        Self::Presets,
        Self::FollowLine,
        Self::AlignInLine,
        Self::AlignInCircle,
        Self::CreateCircle,
        Self::Orthogonalize,
        Self::CreateMultipolygon,
        Self::JoinAreas,
        Self::SimplifyWay,
        Self::DistributeNodes,
        Self::Mirror,
        Self::History,
        Self::ObjectHistory,
        Self::Inspect,
        Self::CloseWay,
        Self::Fit,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::Finish,
        Self::Preferences,
        Self::Escape,
    ];

    pub fn shortcut(self) -> KeyboardShortcut {
        match self {
            Self::Open => KeyboardShortcut::new(Modifiers::CTRL, Key::O),
            Self::Save => KeyboardShortcut::new(Modifiers::CTRL, Key::S),
            Self::Quit => KeyboardShortcut::new(Modifiers::CTRL, Key::Q),
            Self::Undo => KeyboardShortcut::new(Modifiers::CTRL, Key::Z),
            Self::Redo => KeyboardShortcut::new(Modifiers::CTRL, Key::Y),
            Self::SelectAll => KeyboardShortcut::new(Modifiers::CTRL, Key::A),
            Self::InvertSelection => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::A,
            ),
            Self::SelectionList => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::T,
            ),
            Self::ZoomToSelection => KeyboardShortcut::new(Modifiers::NONE, Key::Num3),
            Self::ZoomToLayer => KeyboardShortcut::new(Modifiers::NONE, Key::Num2),
            Self::ZoomToConflict => KeyboardShortcut::new(Modifiers::NONE, Key::Num4),
            Self::ZoomToDownload => KeyboardShortcut::new(Modifiers::NONE, Key::Num5),
            Self::ZoomToProblem => KeyboardShortcut::new(Modifiers::NONE, Key::Num6),
            Self::ZoomPrevious => KeyboardShortcut::new(Modifiers::NONE, Key::Num8),
            Self::ZoomNext => KeyboardShortcut::new(Modifiers::NONE, Key::Num9),
            Self::Copy => KeyboardShortcut::new(Modifiers::CTRL, Key::C),
            Self::CopyCoordinates => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::C,
            ),
            Self::CopyUrl => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::U,
            ),
            Self::Paste => KeyboardShortcut::new(Modifiers::CTRL, Key::V),
            Self::PasteTags => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::V,
            ),
            Self::Duplicate => KeyboardShortcut::new(Modifiers::CTRL, Key::D),
            Self::Delete => KeyboardShortcut::new(Modifiers::NONE, Key::Delete),
            Self::DeleteWithReferences => KeyboardShortcut::new(Modifiers::CTRL, Key::Delete),
            Self::SplitWay => KeyboardShortcut::new(Modifiers::NONE, Key::P),
            Self::CombineWays => KeyboardShortcut::new(Modifiers::NONE, Key::C),
            Self::ReverseWay => KeyboardShortcut::new(Modifiers::NONE, Key::R),
            Self::MergeNodes => KeyboardShortcut::new(Modifiers::NONE, Key::M),
            Self::JoinNodeToWay => KeyboardShortcut::new(Modifiers::NONE, Key::J),
            Self::MoveNodeOntoWay => KeyboardShortcut::new(Modifiers::NONE, Key::N),
            Self::UnglueNode => KeyboardShortcut::new(Modifiers::NONE, Key::G),
            Self::UnjoinNodeFromWay => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ..Modifiers::NONE
                },
                Key::J,
            ),
            Self::Search => KeyboardShortcut::new(Modifiers::CTRL, Key::F),
            Self::Filter => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::F,
            ),
            Self::FilterEnable => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::E,
            ),
            Self::FilterHide => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::H,
            ),
            Self::Presets => KeyboardShortcut::new(Modifiers::NONE, Key::F3),
            Self::FollowLine => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::F,
            ),
            Self::AlignInLine => KeyboardShortcut::new(Modifiers::NONE, Key::L),
            Self::AlignInCircle => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::L,
            ),
            Self::CreateCircle => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::O,
            ),
            Self::Orthogonalize => KeyboardShortcut::new(Modifiers::NONE, Key::Q),
            Self::CreateMultipolygon => KeyboardShortcut::new(Modifiers::CTRL, Key::B),
            Self::JoinAreas => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::J,
            ),
            Self::SimplifyWay => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::Y,
            ),
            Self::DistributeNodes => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::B,
            ),
            Self::Mirror => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::M,
            ),
            Self::History => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::O,
            ),
            Self::ObjectHistory => KeyboardShortcut::new(Modifiers::CTRL, Key::H),
            Self::Inspect => KeyboardShortcut::new(Modifiers::CTRL, Key::I),
            Self::CloseWay => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::C,
            ),
            Self::Fit => KeyboardShortcut::new(Modifiers::NONE, Key::F),
            Self::ZoomIn => KeyboardShortcut::new(Modifiers::NONE, Key::Plus),
            Self::ZoomOut => KeyboardShortcut::new(Modifiers::NONE, Key::Minus),
            Self::Finish => KeyboardShortcut::new(Modifiers::NONE, Key::Enter),
            Self::Preferences => KeyboardShortcut::new(Modifiers::NONE, Key::F12),
            Self::Escape => KeyboardShortcut::new(Modifiers::NONE, Key::Escape),
        }
    }

    pub fn shortcut_label(self) -> &'static str {
        match self {
            Self::Open => "Ctrl+O",
            Self::Save => "Ctrl+S",
            Self::Quit => "Ctrl+Q",
            Self::Undo => "Ctrl+Z",
            Self::Redo => "Ctrl+Y",
            Self::SelectAll => "Ctrl+A",
            Self::InvertSelection => "Ctrl+Shift+A",
            Self::SelectionList => "Alt+Shift+T",
            Self::ZoomToSelection => "3",
            Self::ZoomToLayer => "2",
            Self::ZoomToConflict => "4",
            Self::ZoomToDownload => "5",
            Self::ZoomToProblem => "6",
            Self::ZoomPrevious => "8",
            Self::ZoomNext => "9",
            Self::Copy => "Ctrl+C",
            Self::CopyCoordinates => "Ctrl+Shift+C",
            Self::CopyUrl => "Ctrl+Shift+U",
            Self::Paste => "Ctrl+V",
            Self::PasteTags => "Ctrl+Shift+V",
            Self::Duplicate => "Ctrl+D",
            Self::Delete => "Del",
            Self::DeleteWithReferences => "Ctrl+Del",
            Self::SplitWay => "P",
            Self::CombineWays => "C",
            Self::ReverseWay => "R",
            Self::MergeNodes => "M",
            Self::JoinNodeToWay => "J",
            Self::MoveNodeOntoWay => "N",
            Self::UnglueNode => "G",
            Self::UnjoinNodeFromWay => "Alt+J",
            Self::Search => "Ctrl+F",
            Self::Filter => "Alt+Shift+F",
            Self::FilterEnable => "Ctrl+Alt+E",
            Self::FilterHide => "Ctrl+Alt+H",
            Self::Presets => "F3",
            Self::FollowLine => "Shift+F",
            Self::AlignInLine => "L",
            Self::AlignInCircle => "Shift+L",
            Self::CreateCircle => "Shift+O",
            Self::Orthogonalize => "Q",
            Self::CreateMultipolygon => "Ctrl+B",
            Self::JoinAreas => "Shift+J",
            Self::SimplifyWay => "Shift+Y",
            Self::DistributeNodes => "Shift+B",
            Self::Mirror => "Shift+M",
            Self::History => "Alt+Shift+O",
            Self::ObjectHistory => "Ctrl+H",
            Self::Inspect => "Ctrl+I",
            Self::CloseWay => "Shift+C",
            Self::Fit => "F",
            Self::ZoomIn => "+",
            Self::ZoomOut => "-",
            Self::Finish => "Enter",
            Self::Preferences => "F12",
            Self::Escape => "Esc",
        }
    }

    /// Long name for the shortcut window and command palette.
    pub fn title(self) -> &'static str {
        match self {
            Self::Open => "Open file",
            Self::Save => "Save file",
            Self::Quit => "Quit ROSM",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::SelectAll => "Select all",
            Self::InvertSelection => "Invert selection",
            Self::SelectionList => "Open the selection list",
            Self::ZoomToSelection => "Zoom to the selection",
            Self::ZoomToLayer => "Zoom to the active layer",
            Self::ZoomToConflict => "Zoom to the first conflict",
            Self::ZoomToDownload => "Zoom to the downloaded areas",
            Self::ZoomToProblem => "Zoom to the selected validator problem",
            Self::ZoomPrevious => "Zoom to the previous view",
            Self::ZoomNext => "Zoom to the next view",
            Self::Copy => "Copy selection",
            Self::CopyCoordinates => "Copy the selected nodes' coordinates",
            Self::CopyUrl => "Copy the selection's server URLs",
            Self::Paste => "Paste",
            Self::PasteTags => "Paste tags onto the selection",
            Self::Duplicate => "Duplicate selection",
            Self::Delete => "Delete selection",
            Self::DeleteWithReferences => "Delete selection and its referrers",
            Self::SplitWay => "Split way at selected nodes",
            Self::CombineWays => "Combine selected ways",
            Self::ReverseWay => "Reverse selected ways",
            Self::MergeNodes => "Merge selected nodes",
            Self::JoinNodeToWay => "Join node to nearest way",
            Self::MoveNodeOntoWay => "Move node onto nearest way",
            Self::UnglueNode => "Unglue node from the ways sharing it",
            Self::UnjoinNodeFromWay => "Disconnect node from way",
            Self::Search => "Search the data set",
            Self::Filter => "Filter, hide or disable objects",
            Self::FilterEnable => "Enable/disable a filter by its number",
            Self::FilterHide => "Toggle a filter between hide and disable by its number",
            Self::Presets => "Search tagging presets",
            Self::FollowLine => "Continue the draft along a selected way",
            Self::AlignInLine => "Align selected nodes in a line",
            Self::AlignInCircle => "Align selected nodes in a circle",
            Self::CreateCircle => "Create a circle through the selection",
            Self::Orthogonalize => "Square up the selected ways",
            Self::CreateMultipolygon => "Create a multipolygon from the selected ways",
            Self::JoinAreas => "Join the selected areas into their union",
            Self::SimplifyWay => "Simplify the selected ways",
            Self::DistributeNodes => "Distribute the selected nodes evenly",
            Self::Mirror => "Mirror the selection east-west",
            Self::History => "Open the command history",
            Self::ObjectHistory => "Open the object history of the selection",
            Self::Inspect => "Show advanced info for the selection",
            Self::CloseWay => "Close the selected open way",
            Self::Fit => "Fit map to data",
            Self::ZoomIn => "Zoom in",
            Self::ZoomOut => "Zoom out",
            Self::Finish => "Finish drawing a way",
            Self::Preferences => "Open Preferences",
            Self::Escape => "Cancel drawing / clear selection",
        }
    }
}

/// The row JOSM maps to a pressed key: 1–9, 0, then A–Z.
pub fn multikey_index(key: Key) -> Option<usize> {
    use Key::*;
    Some(match key {
        Num1 => 0,
        Num2 => 1,
        Num3 => 2,
        Num4 => 3,
        Num5 => 4,
        Num6 => 5,
        Num7 => 6,
        Num8 => 7,
        Num9 => 8,
        Num0 => 9,
        A => 10,
        B => 11,
        C => 12,
        D => 13,
        E => 14,
        F => 15,
        G => 16,
        H => 17,
        I => 18,
        J => 19,
        K => 20,
        L => 21,
        M => 22,
        N => 23,
        O => 24,
        P => 25,
        Q => 26,
        R => 27,
        S => 28,
        T => 29,
        U => 30,
        V => 31,
        W => 32,
        X => 33,
        Y => 34,
        Z => 35,
        _ => return None,
    })
}

/// Runs every shortcut pressed this frame. While a text field has focus only
/// Quit is honoured, so typing a path never triggers Open or Delete.
pub fn handle(app: &mut RosmApp, ctx: &Context) {
    let typing = ctx.egui_wants_keyboard_input();
    // A filter multikey action swallows the next key press: its row number
    // applies the action, Escape cancels.
    if let Some(action) = app.shell.filter_multikey {
        if !typing {
            let pressed = ctx.input_mut(|input| {
                let index = input.events.iter().position(|event| {
                    matches!(event, egui::Event::Key { pressed: true, .. })
                });
                index.and_then(|index| match input.events.remove(index) {
                    egui::Event::Key { key, .. } => Some(key),
                    _ => None,
                })
            });
            if let Some(key) = pressed {
                app.shell.filter_multikey = None;
                if key == Key::Escape {
                    app.shell.set_status("Filter action cancelled");
                } else if let Some(index) = multikey_index(key) {
                    app.apply_filter_multikey(action, index);
                } else {
                    app.shell.set_status("Type a filter number to apply the action");
                }
                return;
            }
        }
        return;
    }
    for command in Command::ALL {
        if typing && command != Command::Quit {
            continue;
        }
        if ctx.input_mut(|input| input.consume_shortcut(&command.shortcut())) {
            app.run_command(command, ctx);
        }
    }
    // On common layouts '+' is Shift+=; JOSM binds plain '=' to Zoom in too.
    if !typing
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Equals))
    {
        app.run_command(Command::ZoomIn, ctx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn maps_commands_to_the_documented_keys() {
        assert_eq!(
            Command::Open.shortcut(),
            KeyboardShortcut::new(Modifiers::CTRL, Key::O)
        );
        assert_eq!(
            Command::Quit.shortcut(),
            KeyboardShortcut::new(Modifiers::CTRL, Key::Q)
        );
        assert_eq!(
            Command::Undo.shortcut(),
            KeyboardShortcut::new(Modifiers::CTRL, Key::Z)
        );
        assert_eq!(
            Command::Redo.shortcut(),
            KeyboardShortcut::new(Modifiers::CTRL, Key::Y)
        );
        assert_eq!(
            Command::Delete.shortcut(),
            KeyboardShortcut::new(Modifiers::NONE, Key::Delete)
        );
        assert_eq!(
            Command::DeleteWithReferences.shortcut(),
            KeyboardShortcut::new(Modifiers::CTRL, Key::Delete)
        );
        assert_eq!(
            Command::Fit.shortcut(),
            KeyboardShortcut::new(Modifiers::NONE, Key::F)
        );
        assert_eq!(
            Command::Finish.shortcut(),
            KeyboardShortcut::new(Modifiers::NONE, Key::Enter)
        );
        assert_eq!(
            Command::Escape.shortcut(),
            KeyboardShortcut::new(Modifiers::NONE, Key::Escape)
        );
    }

    #[test]
    fn every_command_has_a_unique_shortcut_and_label() {
        let shortcuts: HashSet<_> = Command::ALL.iter().map(|c| c.shortcut()).collect();
        let labels: HashSet<_> = Command::ALL.iter().map(|c| c.shortcut_label()).collect();
        assert_eq!(shortcuts.len(), Command::ALL.len());
        assert_eq!(labels.len(), Command::ALL.len());
    }

    #[test]
    fn multikey_numbers_map_to_rows() {
        assert_eq!(multikey_index(Key::Num1), Some(0));
        assert_eq!(multikey_index(Key::Num0), Some(9));
        assert_eq!(multikey_index(Key::A), Some(10));
        assert_eq!(multikey_index(Key::Z), Some(35));
        assert_eq!(multikey_index(Key::Escape), None);
    }

    #[test]
    fn ctrl_alt_e_then_a_number_toggles_a_filter() {
        let ctx = egui::Context::default();
        let mut app = crate::app::RosmApp::new(crate::osm::DataSet::default());
        app.filters.entries = vec![
            crate::filter::FilterEntry::new("building", crate::filter::FilterMode::Hide),
            crate::filter::FilterEntry::new("highway", crate::filter::FilterMode::Hide),
        ];
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::E,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers {
                ctrl: true,
                alt: true,
                ..Modifiers::NONE
            },
        });
        let mut output = ctx.run_ui(input, |ui| handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(
            app.shell.filter_multikey,
            Some(crate::filter::FilterAction::Enable)
        );

        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::Num2,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::NONE,
        });
        let mut output = ctx.run_ui(input, |ui| handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(app.filters.entries[0].enabled);
        assert!(!app.filters.entries[1].enabled);
        assert_eq!(app.shell.filter_multikey, None);
    }

    #[test]
    fn ctrl_o_opens_the_open_dialog_through_egui() {
        let ctx = egui::Context::default();
        let mut app = crate::app::RosmApp::new(crate::osm::DataSet::default());
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::O,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL,
        });
        let mut output = ctx.run_ui(input, |ui| handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert!(app.shell.open_dialog);
        assert_eq!(app.shell.status, "Enter a path to an OSM file");
    }

    #[test]
    fn ctrl_a_selects_all_through_egui() {
        let ctx = egui::Context::default();
        let mut app = crate::app::RosmApp::new(rosm_core::xml::parse_str(
            r#"<osm version='0.6'>
              <node id='1' lat='1' lon='2'/>
              <node id='2' lat='3' lon='4'/>
              <way id='10'><nd ref='1'/><nd ref='2'/></way>
            </osm>"#,
        ));
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::CTRL,
        });
        let mut output = ctx.run_ui(input, |ui| handle(&mut app, ui.ctx()));
        output.textures_delta.clear();
        assert_eq!(app.shell.selection.len(), 3);
    }
}
