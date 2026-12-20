//! The embedded help browser's content and its small Markdown reader.
//!
//! JOSM's `gui/help/HelpBrowser` loads HTML pages from the JOSM wiki. ROSM
//! ships a short set of help topics with the binary instead, so Help -> Help
//! works offline without a web engine. The topics are plain Markdown; this
//! module parses the subset used by them (headings, bullets, paragraphs,
//! emphasis and inline code) into blocks the UI can lay out.

/// One shipped help topic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HelpTopic {
    /// Stable identifier used by scripts and internal links.
    pub id: &'static str,
    pub title: &'static str,
    pub body: &'static str,
}

/// The help topics bundled with the application.
pub const TOPICS: &[HelpTopic] = &[
    HelpTopic {
        id: "overview",
        title: "ROSM overview",
        body: "\
# ROSM overview

ROSM is a pure-Rust OpenStreetMap editor. The map canvas, the tag inspector
and every window drive the same `rosm_core::Editor`, so **every change is one
undoable command** and Ctrl+Z is always exact.

- File -> Open opens OSM XML or PBF files; File -> Save writes OSM XML.
- File -> Download from OSM… fetches the current view from the API.
- Edit -> Preferences (F12) changes the theme, map style, server and shortcuts.
- View -> Style -> Area fill opacity scales polygon fills (0.6 by default) so
  imagery shows through; lines, labels and selections stay fully opaque.
- View -> Follow the pointer pans toward the pointer while it stays near an
  edge of the map; View -> Downloaded data boundaries shows or hides the hatch
  outside the downloaded areas. Both are saved in the config file.
- Help -> Search menu items (Ctrl+Alt+F) finds any command by name or shortcut.

The status bar shows the current action and the cursor position. Press Esc to
cancel a draft, then again to clear the selection.
",
    },
    HelpTopic {
        id: "getting-started",
        title: "Getting started",
        body: "\
# Getting started

1. Open a file with Ctrl+O, or download an area with File -> Download from OSM…
2. Pan by dragging the map, zoom with the wheel, and press **F** to fit the
   data or **3** to frame the selection.
3. In the Select/move mode click a way or node. Shift-click adds to the
   selection, dragging an object moves it, dragging empty space selects
   everything fully inside the box, right-drag pans and middle-click shows
   the properties. Clicking the same spot again cycles through the overlapping objects there (after the last one it wraps); moving the pointer, panning, zooming, pressing Esc, changing the selection elsewhere or changing a layer's visibility or the filter restarts the cycle. S/A/W/T switch between the four editing modes.
   The pointer is JOSM's own cursor: a dashed box over empty space, a node
   or way marker over an object (Shift shows the add variant; Ctrl adds an
   unselected object and removes a selected one), a move hand while dragging
   and a rope while lassoing. In Add mode a crosshair gains the join glyph
   over a node or way.
4. Edit tags in the Tags panel on the right. F3 searches the tagging presets.
5. Press Ctrl+S to save, or File -> Upload changes… to send a changeset.

A new object is not uploaded until it is selected and uploaded; new objects
have negative ids until then.
",
    },
    HelpTopic {
        id: "server",
        title: "Server and OAuth",
        body: "\
# Server and OAuth

Choose the OSM server under Preferences -> Server: OpenStreetMap by default,
or the OSM development server. The OAuth endpoints and the built-in
application are derived from the API URL, so normal use only needs the
authorization button. The built-in production client is JOSM's OAuth
application, so the OSM site shows JOSM's name for it.

Custom servers and your own OAuth 2 application belong in Advanced OAuth
settings. To authorize ROSM under its own name, register an OAuth 2
application on the server's website (openstreetmap.org:
https://www.openstreetmap.org/oauth2/applications) with exactly the redirect
URI shown there and the scopes you request, then enter its client ID and
secret. The application name on the authorized-apps page comes from that
registration, not from ROSM's authorization request. Local files never need
a token or a network connection.
",
    },
    HelpTopic {
        id: "drawing",
        title: "Drawing and editing",
        body: "\
# Drawing and editing

- **Add** is one mode: clicking empty space adds a node, clicking a way
  inserts a node at the nearest point and branches the new way from it, and
  clicking a node continues the way that ends there (or starts a new way).
  Click the first node to close a way.
- Enter or a double-click finishes a way; Esc ends it and keeps what is drawn.
- Click a segment with the Insert tool to add a node there.
- **P** splits a way at the selected nodes, **C** combines ways, **R** reverses
  them, **M** merges nodes and **Q** squares up a shape.
- Shift-click with the Delete tool removes only a segment.
- Ctrl+Delete deletes the selected object and everything that refers to it.

Hover a toolbar button to see its name and shortcut. The complete list is in
Help -> Keyboard shortcuts.
",
    },
    HelpTopic {
        id: "presets",
        title: "Presets and tags",
        body: "\
# Presets and tags

Press **F3** (Edit -> Presets…) to search the bundled and installed tagging
presets by name, group, tag or field value. Applying a preset tags every
selected object in one undo step.

The Tags panel is a spreadsheet: click a row to edit the value, press Enter to
commit, and clear the value to remove the tag. Multiple selected objects show
the union of their keys; a value shown in grey is shared.

Key and value fields complete from the data set and the recently used tags.
Presets with fields open a small form before they are applied.

With an object history open (Ctrl+H), tick tag rows in the history window and
press Restore selected tags in the inspector to copy exactly those tags onto
the object as one undoable step.
",
    },
    HelpTopic {
        id: "search",
        title: "Search and filter",
        body: "\
# Search and filter

Ctrl+F opens the search dialog. Terms are combined with spaces (and) or `or`,
and can be negated with `-` and grouped with parentheses.

- `type:node`, `type:way`, `type:relation`
- `highway=residential`, `name~Main`, `building` (any value), `-name`
- `id:123`, `selected`, `modified`, `untagged`
- `user:name`, `uid:42`, `role:outer`

Alt+Shift+F edits filters. A filter can hide or disable (grey out) matching
objects; show-only filters keep the rest. Ctrl+Alt+E and Ctrl+Alt+H followed by
a row number toggle a filter and its hide mode.
",
    },
    HelpTopic {
        id: "agent-api",
        title: "Agent API (MCP and HTTP)",
        body: "\
# Agent API (MCP and HTTP)

ROSM can be driven by an AI agent, headless, over MCP or HTTP:

- `rosm-gui --mcp [map.osm]` speaks MCP JSON-RPC on stdin/stdout.
- `rosm-gui --agent-http 8112 --token secret` serves the JSON API on
  127.0.0.1 only; every request needs `Authorization: Bearer secret`.
- `--allow-write-dir DIR` lets an agent save under DIR; without it only a
  file the session opened can be saved.

The same commands read state and objects, apply one undoable edit batch,
undo/redo, save/open, set the view, search, validate, screenshot and manage
imagery. See `rust/gui/AGENT-API.md` for the endpoints, op list, error codes
and MCP tools.
",
    },
    HelpTopic {
        id: "relations",
        title: "Relations",
        body: "\
# Relations

Edit -> Relations… lists every relation with a filter, creates one from the
selection and opens the editor.

The editor can add the selection, set and reorder member roles, filter the
member table and download missing members as one undoable step. A relation
tree shows nested relations; click a row to select it on the map.

Ctrl+B creates a multipolygon from the selected closed ways and Shift+J joins
selected areas into their union.
",
    },
    HelpTopic {
        id: "imagery",
        title: "Imagery, GPX and photos",
        body: "\
# Imagery, GPX and photos

The Layers panel lists the OSM data, imagery and GPX layers. The Imagery menu
is the front door: Add imagery… opens the provider picker with the providers
suggested for the current location first, each category is a submenu, Imagery
preferences manages the providers and Update imagery list refreshes JOSM's
cached catalogue (Show imagery list source shows the cache). The Layers dock's
Add imagery dialog still takes a custom URL. Import GPX tracks from
File -> Import GPX…. A newly added layer joins the stack at its usual place:
data layers on top, imagery above the existing imagery (so under the data) and
GPX under the lowest data row; drag a row to reorder the stack. The ...
menu of a row has an Opacity slider for every layer kind (0% hides the
painting, the row stays visible). Providers outside their zoom range (or
not usable at all) are hidden at the current zoom, with a count line saying
how many; Show all providers anyway reveals them greyed with the reason. Imagery -> Adjust
imagery offset drags only the active imagery layer: Enter commits, Esc puts
the old offset back, and the offset window resets it or saves, applies and
deletes per-provider bookmarks.

Imagery -> Show tile info (persisted as `[imagery] tile_info`) shows the tile
under the pointer in a corner overlay: zoom and x/y, the tile's pixel size,
the URL template with the numbers filled in and the attribution line. It
draws only while the pointer is over the map and an imagery layer is
visible. Show tile bounds (persisted as `[imagery] tile_bounds`, off by
default) dashes the edges of the visible tiles at the current zoom and adds
the visible tile count to the same overlay; only the on-screen tile range is
walked, so it stays cheap. Imagery -> Imagery cache… (also in Preferences ->
Imagery) reports the on-disk cache: its directory, cached tile count and
total size, with Refresh, Clear cache (confirmed, and it removes only the
cached tile files, never the config or plugins) and Clear tiles in current
view (the `<z>/<x>/<y>-<hash>.tile` layout makes that one zoom level's
columns). A tile cleared while a fetch runs is simply fetched again on the
next request.

File -> Export GPX… writes the active data layer (every node as a waypoint,
every way as a track) or a chosen GPX layer as a GPX 1.1 file with the bounds,
creator ROSM and the tags kept in extensions; the relation editor's Export
GPX… writes one relation's member ways as a single track. The GPX layer's
Save to file uses the same writer.

File -> Photos/audio… imports geotagged JPEG photos and audio recordings. Photo
positions come from EXIF; a file without a position can be placed on a GPX
track by time with Correlate with GPX. Photo markers show a thumbnail and open
the photo on click. Audio files play through the system player (paplay for
WAV, FLAC and OGG; aplay for WAV only) from the audio window, which also has a
sync offset and a play head that follows the GPX track. MP3 and other formats
the external players cannot decode are rejected with a message; there is no
waveform display and no recording.
",
    },
    HelpTopic {
        id: "validator",
        title: "Validating",
        body: "\
# Validating

Edit -> Validator… runs every check over the data and lists errors and warnings
by severity and test. Click an entry to select the object; entries with a fix
offer Fix, and Fix all repairs every repairable entry.

Preferences -> Validator turns checks on or off, changes their severity and
manages the MapCSS tag checker. Edit -> Validator list management edits the
ignored errors and the same per-check switches.
",
    },
    HelpTopic {
        id: "uploading",
        title: "Uploading and conflicts",
        body: "\
# Uploading and conflicts

File -> Upload changes… sends the pending creates, modifications and deletions
as one osmChange request. Add a changeset comment and source, then choose a
single request, chunked uploads or one request per object.

A 409 keeps the changeset open and opens the merge window. Every conflicting
primitive keeps three versions: mine, the server's and the merged result. The
merged default follows JOSM's rules: a tag I changed keeps my value, a tag only
the server has is taken over, way nodes and relation members are merged, and a
primitive the server deleted is a delete-vs-modify conflict. Decide per
primitive with Keep mine, Keep theirs or Use merged (or per tag and for the
geometry), apply the same decision to identical cases, then retry the upload
in the same changeset. A second 409 reopens the window with the fresh state.
Every decision is one undoable command.

Uploading needs an OAuth token from Preferences -> Server or the
`ROSM_OSM_TOKEN` environment variable.
",
    },
    HelpTopic {
        id: "shortcuts",
        title: "Keyboard shortcuts",
        body: "\
# Keyboard shortcuts

The full table is in Help -> Keyboard shortcuts. The common ones:

- `Ctrl+O` / `Ctrl+S` open and save; `Ctrl+Q` quits.
- `Ctrl+Z` / `Ctrl+Y` undo and redo; `Ctrl+F` searches.
- `F` fits the data, `3` frames the selection, `F11` toggles fullscreen.
- `Ctrl+I` shows advanced info; `Ctrl+H` opens the object history.
- `Ctrl+Shift+I` and `Ctrl+Shift+H` open the selected object in the browser.
- `F1` opens this help; `Ctrl+Alt+F` searches the menu commands.

Rebind any command in Preferences -> Shortcuts.
",
    },
];

/// One run of inline text with a single style.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Span {
    Text(String),
    Bold(String),
    Code(String),
}

/// A parsed Markdown block.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Block {
    Heading(u8, Vec<Span>),
    Paragraph(Vec<Span>),
    Bullet(Vec<Span>),
    Numbered(u32, Vec<Span>),
    /// A fenced or indented code block, kept verbatim.
    Code(String),
}

/// Parses the Markdown subset used by the bundled topics.
pub fn parse_markdown(text: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut paragraph: Vec<String> = Vec::new();
    let mut fenced = false;
    let mut code = String::new();
    let flush_paragraph = |paragraph: &mut Vec<String>, blocks: &mut Vec<Block>| {
        if !paragraph.is_empty() {
            let joined = paragraph.join(" ");
            blocks.push(Block::Paragraph(parse_spans(&joined)));
            paragraph.clear();
        }
    };
    for raw in text.lines() {
        let line = raw.trim_end();
        if fenced {
            if line.trim_start().starts_with("```") {
                if !code.is_empty() {
                    blocks.push(Block::Code(code.trim_end().to_owned()));
                    code.clear();
                }
                fenced = false;
            } else {
                code.push_str(line);
                code.push('\n');
            }
            continue;
        }
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            flush_paragraph(&mut paragraph, &mut blocks);
            fenced = true;
            continue;
        }
        if trimmed.is_empty() {
            flush_paragraph(&mut paragraph, &mut blocks);
            continue;
        }
        let heading = trimmed
            .strip_prefix("###")
            .map(|rest| (3, rest))
            .or_else(|| trimmed.strip_prefix("##").map(|rest| (2, rest)))
            .or_else(|| trimmed.strip_prefix('#').map(|rest| (1, rest)));
        if let Some((level, rest)) = heading {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(Block::Heading(level, parse_spans(rest.trim())));
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(Block::Bullet(parse_spans(rest.trim())));
            continue;
        }
        if let Some((number, rest)) = ordered_item(trimmed) {
            flush_paragraph(&mut paragraph, &mut blocks);
            blocks.push(Block::Numbered(number, parse_spans(rest)));
            continue;
        }
        if trimmed.starts_with('|') {
            // The topics deliberately avoid real tables; keep a row readable.
            flush_paragraph(&mut paragraph, &mut blocks);
            let cells: Vec<&str> = trimmed
                .trim_matches('|')
                .split('|')
                .map(str::trim)
                .filter(|cell| !cell.is_empty() && !cell.chars().all(|ch| ch == '-'))
                .collect();
            if !cells.is_empty() {
                blocks.push(Block::Paragraph(parse_spans(&cells.join("  "))));
            }
            continue;
        }
        paragraph.push(trimmed.to_owned());
    }
    if fenced && !code.is_empty() {
        blocks.push(Block::Code(code.trim_end().to_owned()));
    }
    flush_paragraph(&mut paragraph, &mut blocks);
    blocks
}

/// Recognises `1. text` ordered-list items.
fn ordered_item(line: &str) -> Option<(u32, &str)> {
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let rest = line.get(digits..)?;
    let rest = rest.strip_prefix(". ")?;
    Some((line[..digits].parse().ok()?, rest.trim()))
}

/// Parses `**bold**` and `` `code` `` spans; unmatched markers stay literal.
pub fn parse_spans(text: &str) -> Vec<Span> {
    let mut spans = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let bold = rest.find("**");
        let code = rest.find('`');
        let next = match (bold, code) {
            (Some(b), Some(c)) if b <= c => Some((b, "**", true)),
            (Some(b), None) => Some((b, "**", true)),
            (Some(_), Some(c)) => Some((c, "`", false)),
            (None, Some(c)) => Some((c, "`", false)),
            (None, None) => None,
        };
        let Some((start, marker, is_bold)) = next else {
            spans.push(Span::Text(rest.to_owned()));
            break;
        };
        let after = &rest[start + marker.len()..];
        match after.find(marker) {
            Some(end) => {
                if start > 0 {
                    spans.push(Span::Text(rest[..start].to_owned()));
                }
                let content = &after[..end];
                spans.push(if is_bold {
                    Span::Bold(content.to_owned())
                } else {
                    Span::Code(content.to_owned())
                });
                rest = &after[end + marker.len()..];
            }
            None => {
                // No closing marker: the opener is literal text.
                spans.push(Span::Text(rest.to_owned()));
                break;
            }
        }
    }
    spans
}

/// The help browser state; the UI lives in [`crate::ui::help`].
#[derive(Clone, Debug)]
pub struct Help {
    pub open: bool,
    /// Index into [`TOPICS`].
    pub selected: usize,
    pub query: String,
    /// Ask the content pane to jump back to the top on the next frame.
    pub scroll_to_top: bool,
}

impl Default for Help {
    fn default() -> Self {
        Self {
            open: false,
            selected: 0,
            query: String::new(),
            scroll_to_top: false,
        }
    }
}

impl Help {
    /// Opens the browser on `topic` (or the current topic when it is unknown).
    pub fn open_topic(&mut self, topic: &str) {
        let id = topic.trim();
        if !id.is_empty()
            && let Some(index) = TOPICS.iter().position(|topic| topic.id == id)
        {
            self.selected = index;
            self.scroll_to_top = true;
        }
        self.open = true;
    }

    /// The topic shown in the content pane.
    pub fn current(&self) -> &'static HelpTopic {
        TOPICS
            .get(self.selected)
            .unwrap_or(&TOPICS[0])
    }

    /// Topic indices matching the search field, in bundle order.
    pub fn filtered(&self, tr: crate::i18n::Language) -> Vec<usize> {
        search_topics(&self.query, tr)
    }
}

/// Case-insensitive topic search over the (translated) title and body.
pub fn search_topics(query: &str, tr: crate::i18n::Language) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    TOPICS
        .iter()
        .enumerate()
        .filter(|(_, topic)| {
            query.is_empty()
                || tr.t(topic.title).to_lowercase().contains(&query)
                || tr.t(topic.body).to_lowercase().contains(&query)
                || topic.id.contains(&query)
        })
        .map(|(index, _)| index)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_help_topic_is_in_the_english_catalog() {
        let catalog = crate::i18n::Language::english().catalog();
        for topic in TOPICS {
            assert!(
                catalog.get(topic.title).is_some(),
                "help topic title missing from lang/en.lang: {:?}",
                topic.title
            );
            assert!(
                catalog.get(topic.body).is_some(),
                "help topic body missing from lang/en.lang: {}",
                topic.id
            );
        }
    }

    #[test]
    fn topics_have_unique_ids_and_non_empty_bodies() {
        let mut ids = std::collections::HashSet::new();
        for topic in TOPICS {
            assert!(ids.insert(topic.id), "duplicate topic id {}", topic.id);
            assert!(!topic.title.is_empty());
            assert!(topic.body.contains('#'), "{} has no heading", topic.id);
        }
        assert!(TOPICS.len() >= 8);
    }

    #[test]
    fn markdown_parses_headings_bullets_and_paragraphs() {
        let blocks = parse_markdown(
            "# Title\n\nA paragraph with **bold** and `code`.\n\n- first\n- second\n",
        );
        assert_eq!(blocks[0], Block::Heading(1, vec![Span::Text("Title".to_owned())]));
        assert_eq!(
            blocks[1],
            Block::Paragraph(vec![
                Span::Text("A paragraph with ".to_owned()),
                Span::Bold("bold".to_owned()),
                Span::Text(" and ".to_owned()),
                Span::Code("code".to_owned()),
                Span::Text(".".to_owned()),
            ])
        );
        assert_eq!(
            blocks[2],
            Block::Bullet(vec![Span::Text("first".to_owned())])
        );
        assert_eq!(
            blocks[3],
            Block::Bullet(vec![Span::Text("second".to_owned())])
        );
    }

    #[test]
    fn markdown_paragraphs_join_their_lines_and_keep_code_verbatim() {
        let blocks = parse_markdown("one\ntwo\n\n```\nplain  text\n```\n");
        assert_eq!(
            blocks[0],
            Block::Paragraph(vec![Span::Text("one two".to_owned())])
        );
        assert_eq!(blocks[1], Block::Code("plain  text".to_owned()));
    }

    #[test]
    fn markdown_parses_ordered_lists() {
        let blocks = parse_markdown("1. first\n2. second\n");
        assert_eq!(
            blocks[0],
            Block::Numbered(1, vec![Span::Text("first".to_owned())])
        );
        assert_eq!(
            blocks[1],
            Block::Numbered(2, vec![Span::Text("second".to_owned())])
        );
        assert_eq!(parse_markdown("2026 was a year"), vec![Block::Paragraph(
            vec![Span::Text("2026 was a year".to_owned())]
        )]);
    }

    #[test]
    fn unmatched_markers_stay_literal() {
        assert_eq!(
            parse_spans("a ** b and `c"),
            vec![Span::Text("a ** b and `c".to_owned())]
        );
        assert_eq!(
            parse_spans("**bold"),
            vec![Span::Text("**bold".to_owned())]
        );
    }

    #[test]
    fn search_matches_titles_bodies_and_ids() {
        assert_eq!(
            search_topics("", crate::i18n::Language::english()),
            (0..TOPICS.len()).collect::<Vec<_>>()
        );
        assert!(
            search_topics("VALIDATOR", crate::i18n::Language::english())
                .contains(&TOPICS.iter().position(|t| t.id == "validator").unwrap())
        );
        assert!(
            search_topics("geotagged", crate::i18n::Language::english())
                .iter()
                .any(|index| TOPICS[*index].id == "imagery")
        );
        assert!(
            search_topics("no such topic anywhere", crate::i18n::Language::english()).is_empty()
        );
    }
}
