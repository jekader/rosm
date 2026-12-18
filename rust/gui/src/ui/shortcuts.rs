//! Keyboard shortcuts and the command they run.
//!
//! The mapping is plain data so it can be tested without a window, and the
//! menus show the same labels through [`Command::shortcut_label`].

use egui::{Context, Key, KeyboardShortcut, Modifiers};

use crate::app::RosmApp;

/// A user-level action, whether it comes from a menu, the toolbar, a shortcut
/// or (later) a command palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Command {
    Open,
    Save,
    DownloadReferrers,
    UpdateSelection,
    UpdateModified,
    Quit,
    Undo,
    Redo,
    SelectAll,
    InvertSelection,
    SelectNonBranchingWaySequences,
    SelectionList,
    ZoomToSelection,
    ZoomToLayer,
    ZoomToConflict,
    ZoomToDownload,
    ZoomToProblem,
    ZoomPrevious,
    ZoomNext,
    JumpToPosition,
    Fullscreen,
    ToggleDialogs,
    Copy,
    CopyCoordinates,
    CopyUrl,
    Paste,
    PasteAtSource,
    PasteTags,
    Duplicate,
    Delete,
    DeleteWithReferences,
    Purge,
    SplitWay,
    CombineWays,
    ReverseWay,
    MergeNodes,
    MergeSelection,
    JoinNodeToWay,
    MoveNodeOntoWay,
    UnglueNode,
    UnjoinNodeFromWay,
    Search,
    Filter,
    FilterEnable,
    FilterHide,
    Presets,
    PresetsSearchObjects,
    FollowLine,
    AlignInLine,
    AlignInCircle,
    CreateCircle,
    Orthogonalize,
    CreateMultipolygon,
    UpdateMultipolygon,
    JoinAreas,
    SimplifyWay,
    DistributeNodes,
    Mirror,
    History,
    ObjectHistory,
    Inspect,
    InfoWeb,
    HistoryWeb,
    CloseWay,
    Fit,
    ZoomIn,
    ZoomOut,
    Finish,
    Preferences,
    ToolbarPreferences,
    MenuSearch,
    Help,
    ToolSelect,
    ToolAdd,
    ToolImprove,
    ToolSplit,
    ToolExtrude,
    Escape,
}

impl Command {
    pub const ALL: [Self; 78] = [
        Self::Open,
        Self::Save,
        Self::DownloadReferrers,
        Self::UpdateSelection,
        Self::UpdateModified,
        Self::Quit,
        Self::Undo,
        Self::Redo,
        Self::SelectAll,
        Self::InvertSelection,
        Self::SelectNonBranchingWaySequences,
        Self::SelectionList,
        Self::ZoomToSelection,
        Self::ZoomToLayer,
        Self::ZoomToConflict,
        Self::ZoomToDownload,
        Self::ZoomToProblem,
        Self::ZoomPrevious,
        Self::ZoomNext,
        Self::JumpToPosition,
        Self::Fullscreen,
        Self::ToggleDialogs,
        Self::Copy,
        Self::CopyCoordinates,
        Self::CopyUrl,
        Self::Paste,
        Self::PasteAtSource,
        Self::PasteTags,
        Self::Duplicate,
        Self::Delete,
        Self::DeleteWithReferences,
        Self::Purge,
        Self::SplitWay,
        Self::CombineWays,
        Self::ReverseWay,
        Self::MergeNodes,
        Self::MergeSelection,
        Self::JoinNodeToWay,
        Self::MoveNodeOntoWay,
        Self::UnglueNode,
        Self::UnjoinNodeFromWay,
        Self::Search,
        Self::Filter,
        Self::FilterEnable,
        Self::FilterHide,
        Self::Presets,
        Self::PresetsSearchObjects,
        Self::FollowLine,
        Self::AlignInLine,
        Self::AlignInCircle,
        Self::CreateCircle,
        Self::Orthogonalize,
        Self::CreateMultipolygon,
        Self::UpdateMultipolygon,
        Self::JoinAreas,
        Self::SimplifyWay,
        Self::DistributeNodes,
        Self::Mirror,
        Self::History,
        Self::ObjectHistory,
        Self::Inspect,
        Self::InfoWeb,
        Self::HistoryWeb,
        Self::CloseWay,
        Self::Fit,
        Self::ZoomIn,
        Self::ZoomOut,
        Self::Finish,
        Self::Preferences,
        Self::ToolbarPreferences,
        Self::MenuSearch,
        Self::Help,
        Self::ToolSelect,
        Self::ToolAdd,
        Self::ToolImprove,
        Self::ToolSplit,
        Self::ToolExtrude,
        Self::Escape,
    ];

    #[cfg(test)]
    pub fn shortcut(self) -> KeyboardShortcut {
        self.default_shortcut()
    }

    /// The map tool this command activates, if any. The tool strip uses it to
    /// show the tool's live key binding in the tooltip.
    pub fn tool(self) -> Option<super::Tool> {
        match self {
            Self::ToolSelect => Some(super::Tool::Select),
            Self::ToolAdd => Some(super::Tool::Add),
            Self::ToolImprove => Some(super::Tool::Improve),
            Self::ToolSplit => Some(super::Tool::Split),
            Self::ToolExtrude => Some(super::Tool::Extrude),
            _ => None,
        }
    }

    /// Stable id persisted in the config file.
    pub fn key(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Save => "save",
            Self::DownloadReferrers => "download_referrers",
            Self::UpdateSelection => "update_selection",
            Self::UpdateModified => "update_modified",
            Self::Quit => "quit",
            Self::Undo => "undo",
            Self::Redo => "redo",
            Self::SelectAll => "select_all",
            Self::InvertSelection => "invert_selection",
            Self::SelectNonBranchingWaySequences => "select_non_branching_way_sequences",
            Self::SelectionList => "selection_list",
            Self::ZoomToSelection => "zoom_to_selection",
            Self::ZoomToLayer => "zoom_to_layer",
            Self::ZoomToConflict => "zoom_to_conflict",
            Self::ZoomToDownload => "zoom_to_download",
            Self::ZoomToProblem => "zoom_to_problem",
            Self::ZoomPrevious => "zoom_previous",
            Self::ZoomNext => "zoom_next",
            Self::JumpToPosition => "jump_to_position",
            Self::Fullscreen => "fullscreen",
            Self::ToggleDialogs => "toggle_dialogs",
            Self::Copy => "copy",
            Self::CopyCoordinates => "copy_coordinates",
            Self::CopyUrl => "copy_url",
            Self::Paste => "paste",
            Self::PasteAtSource => "paste_at_source",
            Self::PasteTags => "paste_tags",
            Self::Duplicate => "duplicate",
            Self::Delete => "delete",
            Self::DeleteWithReferences => "delete_with_references",
            Self::Purge => "purge",
            Self::SplitWay => "split_way",
            Self::CombineWays => "combine_ways",
            Self::ReverseWay => "reverse_way",
            Self::MergeNodes => "merge_nodes",
            Self::MergeSelection => "merge_selection",
            Self::JoinNodeToWay => "join_node_to_way",
            Self::MoveNodeOntoWay => "move_node_onto_way",
            Self::UnglueNode => "unglue_node",
            Self::UnjoinNodeFromWay => "unjoin_node_from_way",
            Self::Search => "search",
            Self::Filter => "filter",
            Self::FilterEnable => "filter_enable",
            Self::FilterHide => "filter_hide",
            Self::Presets => "presets",
            Self::PresetsSearchObjects => "presets_search_objects",
            Self::FollowLine => "follow_line",
            Self::AlignInLine => "align_in_line",
            Self::AlignInCircle => "align_in_circle",
            Self::CreateCircle => "create_circle",
            Self::Orthogonalize => "orthogonalize",
            Self::CreateMultipolygon => "create_multipolygon",
            Self::UpdateMultipolygon => "update_multipolygon",
            Self::JoinAreas => "join_areas",
            Self::SimplifyWay => "simplify_way",
            Self::DistributeNodes => "distribute_nodes",
            Self::Mirror => "mirror",
            Self::History => "history",
            Self::ObjectHistory => "object_history",
            Self::Inspect => "inspect",
            Self::InfoWeb => "info_web",
            Self::HistoryWeb => "history_web",
            Self::CloseWay => "close_way",
            Self::Fit => "fit",
            Self::ZoomIn => "zoom_in",
            Self::ZoomOut => "zoom_out",
            Self::Finish => "finish",
            Self::Preferences => "preferences",
            Self::ToolbarPreferences => "toolbar_preferences",
            Self::MenuSearch => "menu_search",
            Self::Help => "help",
            Self::ToolSelect => "tool_select",
            Self::ToolAdd => "tool_add",
            Self::ToolImprove => "tool_improve",
            Self::ToolSplit => "tool_split",
            Self::ToolExtrude => "tool_extrude",
            Self::Escape => "escape",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|command| command.key() == key.trim())
    }

    /// The fixed binding documented for this command.
    pub fn default_shortcut(self) -> KeyboardShortcut {
        match self {
            Self::Open => KeyboardShortcut::new(Modifiers::CTRL, Key::O),
            Self::Save => KeyboardShortcut::new(Modifiers::CTRL, Key::S),
            Self::DownloadReferrers => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::D,
            ),
            Self::UpdateSelection => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::U,
            ),
            Self::UpdateModified => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::M,
            ),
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
            Self::SelectNonBranchingWaySequences => KeyboardShortcut::new(
                Modifiers {
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::W,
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
            Self::JumpToPosition => KeyboardShortcut::new(Modifiers::CTRL, Key::J),
            Self::Fullscreen => KeyboardShortcut::new(Modifiers::NONE, Key::F11),
            Self::ToggleDialogs => KeyboardShortcut::new(Modifiers::NONE, Key::Tab),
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
            Self::PasteAtSource => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::V,
            ),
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
            Self::Purge => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::P,
            ),
            Self::SplitWay => KeyboardShortcut::new(Modifiers::NONE, Key::P),
            Self::CombineWays => KeyboardShortcut::new(Modifiers::NONE, Key::C),
            Self::ReverseWay => KeyboardShortcut::new(Modifiers::NONE, Key::R),
            Self::MergeNodes => KeyboardShortcut::new(Modifiers::NONE, Key::M),
            Self::MergeSelection => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::M,
            ),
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
            Self::PresetsSearchObjects => KeyboardShortcut::new(Modifiers::SHIFT, Key::F3),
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
            Self::UpdateMultipolygon => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::B,
            ),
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
            Self::InfoWeb => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::I,
            ),
            Self::HistoryWeb => KeyboardShortcut::new(
                Modifiers {
                    ctrl: true,
                    shift: true,
                    ..Modifiers::NONE
                },
                Key::H,
            ),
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
            Self::ToolbarPreferences => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::T,
            ),
            Self::Help => KeyboardShortcut::new(Modifiers::NONE, Key::F1),
            Self::MenuSearch => KeyboardShortcut::new(
                Modifiers {
                    alt: true,
                    ctrl: true,
                    ..Modifiers::NONE
                },
                Key::F,
            ),
            Self::ToolSelect => KeyboardShortcut::new(Modifiers::NONE, Key::S),
            Self::ToolAdd => KeyboardShortcut::new(Modifiers::NONE, Key::A),
            Self::ToolImprove => KeyboardShortcut::new(Modifiers::NONE, Key::W),
            Self::ToolSplit => KeyboardShortcut::new(Modifiers::NONE, Key::T),
            Self::ToolExtrude => KeyboardShortcut::new(Modifiers::NONE, Key::X),
            Self::Escape => KeyboardShortcut::new(Modifiers::NONE, Key::Escape),
        }
    }

    pub fn shortcut_label(self) -> &'static str {
        match self {
            Self::Open => "Ctrl+O",
            Self::Save => "Ctrl+S",
            Self::DownloadReferrers => "Ctrl+Alt+D",
            Self::UpdateSelection => "Ctrl+Alt+U",
            Self::UpdateModified => "Ctrl+Alt+M",
            Self::Quit => "Ctrl+Q",
            Self::Undo => "Ctrl+Z",
            Self::Redo => "Ctrl+Y",
            Self::SelectAll => "Ctrl+A",
            Self::InvertSelection => "Ctrl+Shift+A",
            Self::SelectNonBranchingWaySequences => "Shift+W",
            Self::SelectionList => "Alt+Shift+T",
            Self::ZoomToSelection => "3",
            Self::ZoomToLayer => "2",
            Self::ZoomToConflict => "4",
            Self::ZoomToDownload => "5",
            Self::ZoomToProblem => "6",
            Self::ZoomPrevious => "8",
            Self::ZoomNext => "9",
            Self::JumpToPosition => "Ctrl+J",
            Self::Fullscreen => "F11",
            Self::ToggleDialogs => "Tab",
            Self::Copy => "Ctrl+C",
            Self::CopyCoordinates => "Ctrl+Shift+C",
            Self::CopyUrl => "Ctrl+Shift+U",
            Self::Paste => "Ctrl+V",
            Self::PasteAtSource => "Ctrl+Alt+V",
            Self::PasteTags => "Ctrl+Shift+V",
            Self::Duplicate => "Ctrl+D",
            Self::Delete => "Del",
            Self::DeleteWithReferences => "Ctrl+Del",
            Self::Purge => "Ctrl+Alt+P",
            Self::SplitWay => "P",
            Self::CombineWays => "C",
            Self::ReverseWay => "R",
            Self::MergeNodes => "M",
            Self::MergeSelection => "Ctrl+Shift+M",
            Self::JoinNodeToWay => "J",
            Self::MoveNodeOntoWay => "N",
            Self::UnglueNode => "G",
            Self::UnjoinNodeFromWay => "Alt+J",
            Self::Search => "Ctrl+F",
            Self::Filter => "Alt+Shift+F",
            Self::FilterEnable => "Ctrl+Alt+E",
            Self::FilterHide => "Ctrl+Alt+H",
            Self::Presets => "F3",
            Self::PresetsSearchObjects => "Shift+F3",
            Self::FollowLine => "Shift+F",
            Self::AlignInLine => "L",
            Self::AlignInCircle => "Shift+L",
            Self::CreateCircle => "Shift+O",
            Self::Orthogonalize => "Q",
            Self::CreateMultipolygon => "Ctrl+B",
            Self::UpdateMultipolygon => "Ctrl+Shift+B",
            Self::JoinAreas => "Shift+J",
            Self::SimplifyWay => "Shift+Y",
            Self::DistributeNodes => "Shift+B",
            Self::Mirror => "Shift+M",
            Self::History => "Alt+Shift+O",
            Self::ObjectHistory => "Ctrl+H",
            Self::Inspect => "Ctrl+I",
            Self::InfoWeb => "Ctrl+Shift+I",
            Self::HistoryWeb => "Ctrl+Shift+H",
            Self::CloseWay => "Shift+C",
            Self::Fit => "F",
            Self::ZoomIn => "+",
            Self::ZoomOut => "-",
            Self::Finish => "Enter",
            Self::Preferences => "F12",
            Self::ToolbarPreferences => "Ctrl+Alt+T",
            Self::MenuSearch => "Ctrl+Alt+F",
            Self::Help => "F1",
            Self::ToolSelect => "S",
            Self::ToolAdd => "A",
            Self::ToolImprove => "W",
            Self::ToolSplit => "T",
            Self::ToolExtrude => "X",
            Self::Escape => "Esc",
        }
    }

    /// The top-level menu family, used to group the keyboard cheat sheet.
    pub fn category(self) -> &'static str {
        match self {
            Self::Open
            | Self::Save
            | Self::DownloadReferrers
            | Self::UpdateSelection
            | Self::UpdateModified
            | Self::Quit => "File",
            Self::ZoomToSelection
            | Self::ZoomToLayer
            | Self::ZoomToConflict
            | Self::ZoomToDownload
            | Self::ZoomToProblem
            | Self::ZoomPrevious
            | Self::ZoomNext
            | Self::JumpToPosition
            | Self::Fullscreen
            | Self::Inspect
            | Self::InfoWeb
            | Self::HistoryWeb
            | Self::Filter
            | Self::FilterEnable
            | Self::FilterHide
            | Self::Fit
            | Self::ZoomIn
            | Self::ZoomOut
            | Self::ToolbarPreferences
            | Self::ToggleDialogs
            | Self::ToolSelect
            | Self::ToolAdd
            | Self::ToolImprove
            | Self::ToolSplit
            | Self::ToolExtrude => "View",
            Self::MenuSearch | Self::Help => "Help",
            _ => "Edit",
        }
    }

    /// Long name for the shortcut window and command palette.
    pub fn title(self) -> &'static str {
        match self {
            Self::Open => "Open file",
            Self::Save => "Save file",
            Self::DownloadReferrers => "Download parent ways and relations",
            Self::UpdateSelection => "Update the selection from the server",
            Self::UpdateModified => "Update modified objects from the server",
            Self::Quit => "Quit ROSM",
            Self::Undo => "Undo",
            Self::Redo => "Redo",
            Self::SelectAll => "Select all",
            Self::InvertSelection => "Invert selection",
            Self::SelectNonBranchingWaySequences => "Select non-branching way sequences",
            Self::SelectionList => "Open the selection list",
            Self::ZoomToSelection => "Zoom to the selection",
            Self::ZoomToLayer => "Zoom to the active layer",
            Self::ZoomToConflict => "Zoom to the first conflict",
            Self::ZoomToDownload => "Zoom to the downloaded areas",
            Self::ZoomToProblem => "Zoom to the selected validator problem",
            Self::ZoomPrevious => "Zoom to the previous view",
            Self::ZoomNext => "Zoom to the next view",
            Self::JumpToPosition => "Jump to position",
            Self::Fullscreen => "Toggle fullscreen",
            Self::ToggleDialogs => "Toggle the dialogs panel",
            Self::Copy => "Copy selection",
            Self::CopyCoordinates => "Copy the selected nodes' coordinates",
            Self::CopyUrl => "Copy the selection's server URLs",
            Self::Paste => "Paste",
            Self::PasteAtSource => "Paste at the copied objects' source position",
            Self::PasteTags => "Paste tags onto the selection",
            Self::Duplicate => "Duplicate selection",
            Self::Delete => "Delete selection",
            Self::DeleteWithReferences => "Delete selection and its referrers",
            Self::Purge => "Purge deleted objects",
            Self::SplitWay => "Split way at selected nodes",
            Self::CombineWays => "Combine selected ways",
            Self::ReverseWay => "Reverse selected ways",
            Self::MergeNodes => "Merge selected nodes",
            Self::MergeSelection => "Merge the selection into another layer",
            Self::JoinNodeToWay => "Join node to nearest way",
            Self::MoveNodeOntoWay => "Move node onto nearest way",
            Self::UnglueNode => "Unglue node from the ways sharing it",
            Self::UnjoinNodeFromWay => "Disconnect node from way",
            Self::Search => "Search the data set",
            Self::Filter => "Filter, hide or disable objects",
            Self::FilterEnable => "Enable/disable a filter by its number",
            Self::FilterHide => "Toggle a filter between hide and disable by its number",
            Self::Presets => "Search tagging presets",
            Self::PresetsSearchObjects => "Search for objects by preset",
            Self::FollowLine => "Continue the draft along a selected way",
            Self::AlignInLine => "Align selected nodes in a line",
            Self::AlignInCircle => "Align selected nodes in a circle",
            Self::CreateCircle => "Create a circle through the selection",
            Self::Orthogonalize => "Square up the selected ways",
            Self::CreateMultipolygon => "Create a multipolygon from the selected ways",
            Self::UpdateMultipolygon => "Recompute the selected multipolygon's roles",
            Self::JoinAreas => "Join the selected areas into their union",
            Self::SimplifyWay => "Simplify the selected ways",
            Self::DistributeNodes => "Distribute the selected nodes evenly",
            Self::Mirror => "Mirror the selection east-west",
            Self::History => "Open the command history",
            Self::ObjectHistory => "Open the object history of the selection",
            Self::Inspect => "Show advanced info for the selection",
            Self::InfoWeb => "Open the selection's OSM page in the browser",
            Self::HistoryWeb => "Open the selection's OSM history in the browser",
            Self::CloseWay => "Close the selected open way",
            Self::Fit => "Fit map to data",
            Self::ZoomIn => "Zoom in",
            Self::ZoomOut => "Zoom out",
            Self::Finish => "Finish drawing a way",
            Self::Preferences => "Open Preferences",
            Self::ToolbarPreferences => "Customize the toolbar",
            Self::MenuSearch => "Search menu items",
            Self::Help => "Open the help browser",
            Self::ToolSelect => "Select/move mode",
            Self::ToolAdd => "Add mode",
            Self::ToolImprove => "Improve geometry mode",
            Self::ToolSplit => "Split mode",
            Self::ToolExtrude => "Extrude mode",
            Self::Escape => "Cancel drawing / clear selection",
        }
    }
}

/// A key combination, independent of egui's platform modifier bits so it can
/// be persisted and compared with what a key event carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct KeyBinding {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub key: Key,
}

impl KeyBinding {
    pub fn new(ctrl: bool, alt: bool, shift: bool, key: Key) -> Self {
        Self {
            ctrl,
            alt,
            shift,
            key,
        }
    }

    pub fn from_shortcut(shortcut: KeyboardShortcut) -> Self {
        Self {
            ctrl: shortcut.modifiers.ctrl,
            alt: shortcut.modifiers.alt,
            shift: shortcut.modifiers.shift,
            key: shortcut.logical_key,
        }
    }

    pub fn shortcut(self) -> KeyboardShortcut {
        KeyboardShortcut::new(
            Modifiers {
                ctrl: self.ctrl,
                alt: self.alt,
                shift: self.shift,
                ..Modifiers::NONE
            },
            self.key,
        )
    }

    /// The JOSM-style text (`Ctrl+Shift+O`, `Del`, `F3`).
    pub fn label(self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        parts.push(match self.key {
            Key::Delete => "Del".to_owned(),
            Key::Escape => "Esc".to_owned(),
            Key::Minus => "-".to_owned(),
            Key::Plus => "+".to_owned(),
            Key::Equals => "=".to_owned(),
            key => key.name().to_owned(),
        });
        parts.join("+")
    }

    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        if text.is_empty() {
            return None;
        }
        if text == "+" {
            return Some(Self::new(false, false, false, Key::Plus));
        }
        let mut ctrl = false;
        let mut alt = false;
        let mut shift = false;
        let mut key = None;
        for raw in text.split('+') {
            let token = raw.trim();
            if token.is_empty() {
                continue;
            }
            match token.to_lowercase().as_str() {
                "ctrl" | "control" => ctrl = true,
                "alt" => alt = true,
                "shift" => shift = true,
                "cmd" | "command" | "meta" | "super" => ctrl = true,
                _ => {
                    key = match token {
                        "Del" | "DEL" => Some(Key::Delete),
                        "Esc" | "ESC" => Some(Key::Escape),
                        _ => Key::from_name(token)
                            .or_else(|| Key::from_name(&token.to_uppercase()))
                            .or_else(|| {
                                let mut chars = token.chars();
                                match (chars.next(), chars.next()) {
                                    (Some(ch), None) => Key::from_name(&ch.to_string()),
                                    _ => None,
                                }
                            }),
                    };
                    if key.is_none() {
                        return None;
                    }
                }
            }
        }
        Some(Self {
            ctrl,
            alt,
            shift,
            key: key?,
        })
    }
}

/// The user's shortcut table: every command has a binding, and a few may be
/// rebound from the Preferences → Shortcuts tab.
#[derive(Clone, Debug)]
pub struct ShortcutBindings {
    bindings: std::collections::BTreeMap<Command, KeyBinding>,
}

impl Default for ShortcutBindings {
    fn default() -> Self {
        Self {
            bindings: Command::ALL
                .into_iter()
                .map(|command| {
                    (command, KeyBinding::from_shortcut(command.default_shortcut()))
                })
                .collect(),
        }
    }
}

impl ShortcutBindings {
    pub fn binding(&self, command: Command) -> KeyBinding {
        self.bindings
            .get(&command)
            .copied()
            .unwrap_or_else(|| KeyBinding::from_shortcut(command.default_shortcut()))
    }

    pub fn shortcut(&self, command: Command) -> KeyboardShortcut {
        self.binding(command).shortcut()
    }

    pub fn label(&self, command: Command) -> String {
        self.binding(command).label()
    }

    pub fn set(&mut self, command: Command, binding: KeyBinding) {
        self.bindings.insert(command, binding);
    }

    pub fn reset(&mut self, command: Command) {
        self.bindings
            .insert(command, KeyBinding::from_shortcut(command.default_shortcut()));
    }

    pub fn reset_all(&mut self) {
        *self = Self::default();
    }

    pub fn is_default(&self, command: Command) -> bool {
        self.binding(command) == KeyBinding::from_shortcut(command.default_shortcut())
    }

    /// The other command already using `binding`.
    pub fn conflict(&self, command: Command, binding: KeyBinding) -> Option<Command> {
        Command::ALL
            .into_iter()
            .find(|other| *other != command && self.binding(*other) == binding)
    }

    /// Only the commands that differ from their default, as `key=Ctrl+O`.
    pub fn overrides(&self) -> Vec<String> {
        Command::ALL
            .into_iter()
            .filter(|command| !self.is_default(*command))
            .map(|command| format!("{}={}", command.key(), self.label(command)))
            .collect()
    }

    /// Restores the overrides from the config file, ignoring unknown commands
    /// and unparsable bindings.
    pub fn restore(&mut self, overrides: &[String]) {
        *self = Self::default();
        for line in overrides {
            let Some((key, binding)) = line.split_once('=') else {
                continue;
            };
            let Some(command) = Command::from_key(key) else {
                continue;
            };
            let Some(binding) = KeyBinding::parse(binding) else {
                continue;
            };
            self.bindings.insert(command, binding);
        }
    }
}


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
    // The Shortcuts tab is recording a new key combination: the next key
    // press becomes the binding (Escape cancels) and runs nothing else.
    if let Some(command) = app.shell.preferences.rebinding {
        let captured = ctx.input_mut(|input| {
            let index = input.events.iter().position(|event| {
                matches!(event, egui::Event::Key { pressed: true, .. })
            });
            index.and_then(|index| match input.events.remove(index) {
                egui::Event::Key {
                    key, modifiers, ..
                } => Some((key, modifiers)),
                _ => None,
            })
        });
        if let Some((key, modifiers)) = captured {
            app.finish_shortcut_rebind(command, key, modifiers);
        }
        return;
    }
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
                    app.shell.set_status(app.shell.t("Filter action cancelled"));
                } else if let Some(index) = multikey_index(key) {
                    app.apply_filter_multikey(action, index);
                } else {
                    app.shell.set_status(app.shell.t("Type a filter number to apply the action"));
                }
                return;
            }
        }
        return;
    }
    // While a widget has keyboard focus, Escape leaves it first: the field
    // gives up focus and the next Escape reaches the map commands (end the
    // draft, clear the selection) instead of being swallowed forever.
    if typing && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        ctx.memory_mut(|memory| {
            if let Some(focused) = memory.focused() {
                memory.surrender_focus(focused);
            }
        });
    }
    // A plugin map mode owns Escape and its own shortcut while it is active,
    // so the built-in Escape command does not also clear the selection.
    if !typing
        && app.plugin_mode.is_some()
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        app.escape_plugin_map_mode();
        return;
    }
    if !typing {
        let modes = app.plugin_map_modes.clone();
        for (plugin_id, mode) in modes {
            let Some(binding) = mode.shortcut.as_deref().and_then(KeyBinding::parse) else {
                continue;
            };
            if ctx.input_mut(|input| input.consume_shortcut(&binding.shortcut())) {
                app.toggle_plugin_map_mode(&plugin_id, &mode.id);
                return;
            }
        }
    }
    // A plugin map mode receives the keys it may use (ABI v2.3): letters,
    // Backspace and Enter. Escape and the mode's own shortcut were handled
    // above; consuming these keeps the built-in commands (Enter = Finish,
    // Backspace, plain letters) from also running.
    if !typing && app.plugin_mode.is_some() {
        let pressed = ctx.input_mut(|input| {
            let mut pressed = Vec::new();
            input.events.retain(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } => match plugin_key_name(*key) {
                    Some(name) => {
                        pressed.push((name, *modifiers, *repeat));
                        false
                    }
                    None => true,
                },
                _ => true,
            });
            pressed
        });
        for (key, modifiers, repeat) in pressed {
            app.dispatch_plugin_map_mode_key(
                key,
                rosm_core::plugin::Modifiers::new(
                    modifiers.shift,
                    modifiers.ctrl,
                    modifiers.alt,
                ),
                repeat,
            );
        }
    }
    for command in Command::ALL {
        if typing && command != Command::Quit {
            continue;
        }
        // Tab would toggle the dialogs panel behind a modal window; leave it
        // to the modal's own focus handling instead.
        if command == Command::ToggleDialogs && app.modal_open() {
            continue;
        }
        if ctx.input_mut(|input| input.consume_shortcut(&app.shell.shortcuts.shortcut(command))) {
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

/// The key name a plugin map mode receives (ABI v2.3), or `None` for a key the
/// host keeps to itself or does not forward this round.
fn plugin_key_name(key: Key) -> Option<&'static str> {
    match key {
        Key::A => Some("a"),
        Key::B => Some("b"),
        Key::C => Some("c"),
        Key::D => Some("d"),
        Key::E => Some("e"),
        Key::F => Some("f"),
        Key::G => Some("g"),
        Key::H => Some("h"),
        Key::I => Some("i"),
        Key::J => Some("j"),
        Key::K => Some("k"),
        Key::L => Some("l"),
        Key::M => Some("m"),
        Key::N => Some("n"),
        Key::O => Some("o"),
        Key::P => Some("p"),
        Key::Q => Some("q"),
        Key::R => Some("r"),
        Key::S => Some("s"),
        Key::T => Some("t"),
        Key::U => Some("u"),
        Key::V => Some("v"),
        Key::W => Some("w"),
        Key::X => Some("x"),
        Key::Y => Some("y"),
        Key::Z => Some("z"),
        Key::Backspace => Some("backspace"),
        Key::Enter => Some("enter"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn plugin_keys_are_forwarded_by_name_and_escape_is_not() {
        assert_eq!(plugin_key_name(Key::Z), Some("z"));
        assert_eq!(plugin_key_name(Key::A), Some("a"));
        assert_eq!(plugin_key_name(Key::Backspace), Some("backspace"));
        assert_eq!(plugin_key_name(Key::Enter), Some("enter"));
        assert_eq!(plugin_key_name(Key::Escape), None, "the host owns Escape");
        assert_eq!(plugin_key_name(Key::F5), None, "not forwarded this round");
    }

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
    fn bindings_round_trip_through_their_labels() {
        let bindings = ShortcutBindings::default();
        for command in Command::ALL {
            let binding = bindings.binding(command);
            let label = binding.label();
            assert_eq!(
                KeyBinding::parse(&label),
                Some(binding),
                "{} ({label})",
                command.title()
            );
        }
        assert_eq!(KeyBinding::parse("Ctrl+Shift+O").unwrap().key, Key::O);
        assert_eq!(KeyBinding::parse("Del").unwrap().key, Key::Delete);
        assert_eq!(KeyBinding::parse("not-a-key"), None);
    }

    #[test]
    fn overrides_persist_and_restore() {
        let mut bindings = ShortcutBindings::default();
        bindings.set(
            Command::Open,
            KeyBinding::new(true, true, false, Key::J),
        );
        assert_eq!(bindings.label(Command::Open), "Ctrl+Alt+J");
        assert_eq!(bindings.conflict(Command::Open, bindings.binding(Command::Open)), None);
        assert_eq!(
            bindings.conflict(Command::Save, bindings.binding(Command::Open)),
            Some(Command::Open)
        );
        let overrides = bindings.overrides();
        assert_eq!(overrides, vec!["open=Ctrl+Alt+J"]);
        let mut restored = ShortcutBindings::default();
        restored.restore(&overrides);
        assert_eq!(restored.label(Command::Open), "Ctrl+Alt+J");
        assert_eq!(restored.label(Command::Save), "Ctrl+S");
        restored.reset_all();
        assert_eq!(restored.label(Command::Open), "Ctrl+O");
    }

    #[test]
    fn rebinding_open_moves_the_live_shortcut() {
        let ctx = egui::Context::default();
        let mut app = crate::app::RosmApp::new(crate::osm::DataSet::default());
        app.start_shortcut_rebind(Command::Open);
        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::J,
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
        assert_eq!(app.shell.shortcuts.label(Command::Open), "Ctrl+Alt+J");
        assert_eq!(app.shell.preferences.rebinding, None);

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
        assert_eq!(
            app.file_dialog_target, None,
            "Ctrl+O no longer opens the file dialog"
        );

        let mut input = egui::RawInput::default();
        input.events.push(egui::Event::Key {
            key: Key::J,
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
            app.file_dialog_target,
            Some(crate::app::FileDialogTarget::OpenOsm),
            "the new binding runs Open"
        );
    }

    #[test]
    fn a_conflicting_rebind_keeps_the_old_binding() {
        let ctx = egui::Context::default();
        let mut app = crate::app::RosmApp::new(crate::osm::DataSet::default());
        app.start_shortcut_rebind(Command::Undo);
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
        assert_eq!(app.shell.shortcuts.label(Command::Undo), "Ctrl+Z");
        assert!(app.shell.preferences.error.as_deref().unwrap().contains("Open file"));
        assert_eq!(app.shell.preferences.rebinding, Some(Command::Undo));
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
    fn ctrl_o_opens_the_file_dialog_through_egui() {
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
        assert_eq!(
            app.file_dialog_target,
            Some(crate::app::FileDialogTarget::OpenOsm)
        );
        assert_eq!(app.shell.status, "Choose an OSM file to open");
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
