//! Editor-facing API session tests: download into the editor, upload through the undo
//! stack, conflict classification and the gated real dev-API check.
//!
//! The mock server is the one from `api_mock.rs` (`tests/support/mock.rs`).

#[path = "support/mock.rs"]
mod support;

use support::{MockResponse, MockServer};

use rosm_core::api::{
    ApiConfig, ApiError, Bbox, ChangesetTags, ConflictKind, ConflictSummary, OsmApi, download,
    upload,
};
use rosm_core::editor::{Editor, Primitive};
use rosm_core::model::{DataSet, Node, Way};

fn authenticated(server: &MockServer) -> OsmApi {
    OsmApi::new(ApiConfig::new(server.url()).with_token("test-token"))
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("rosm-api-editor-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

const MAP: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="openstreetmap-website">
  <bounds minlat="1" minlon="2" maxlat="1.5" maxlon="2.5"/>
  <node id="1" version="1" lat="1.1" lon="2.1"><tag k="name" v="A"/></node>
  <node id="2" version="1" lat="1.2" lon="2.2"/>
  <way id="3" version="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>
</osm>"#;

#[test]
fn downloads_into_the_editor_and_writes_xml() {
    let server = MockServer::start(vec![MockResponse::xml(MAP)]);
    let api = OsmApi::new(ApiConfig::new(server.url()));
    let bbox = Bbox::parse("1,2,1.5,2.5").unwrap();
    let data = download(&api, bbox).unwrap();
    let editor = Editor::from_data(data);
    assert_eq!(editor.data.nodes.len(), 2);
    assert_eq!(editor.data.way(3).unwrap().nodes, vec![1, 2]);
    assert!(!editor.can_undo());

    let dir = temp_dir("download");
    let path = dir.join("out.osm");
    rosm_core::xml::write_file(&path, &editor.data).unwrap();
    let reread = rosm_core::xml::read_file(&path).unwrap();
    assert_eq!(reread.node(1).unwrap().tags.get("name"), Some("A"));
    assert_eq!(reread.way(3).unwrap().nodes, vec![1, 2]);
    std::fs::remove_dir_all(dir).ok();

    assert_eq!(server.requests()[0].path, "/api/0.6/map?bbox=2,1,2.5,1.5");
}

#[test]
fn upload_applies_the_diff_result_as_one_undo_step() {
    let diff = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="-1" new_id="101" new_version="1"/>
  <way old_id="-2" new_id="202" new_version="1"/>
</diffResult>"#;
    let server = MockServer::start(vec![
        MockResponse::ok("12345"),
        MockResponse::xml(diff),
        MockResponse::ok(""),
    ]);

    let mut data = DataSet::default();
    data.insert_node(Node::new(-1, 1.0, 2.0));
    let mut way = Way::new(-2);
    way.nodes.push(-1);
    data.insert_way(way);
    let mut editor = Editor::from_data(data);
    assert!(!editor.can_undo());

    let tags = ChangesetTags::from_editor_state("mock upload");
    let outcome = upload(&mut editor, &authenticated(&server), &tags).unwrap();
    assert_eq!(outcome.changeset_id, 12345);
    assert!(outcome.close_error.is_none());
    assert_eq!(outcome.diff.entries.len(), 2);

    // The server's answer was applied ...
    assert!(editor.data.node(-1).is_none());
    assert!(editor.data.way(-2).is_none());
    assert_eq!(editor.data.node(101).unwrap().meta.version, 1);
    assert_eq!(editor.data.way(202).unwrap().nodes, vec![101]);
    // ... as exactly one undoable step.
    assert_eq!(editor.undo_len(), 1);
    assert_eq!(editor.undo_label(), Some("Upload changes"));
    assert!(editor.undo());
    assert_eq!(editor.data.way(-2).unwrap().nodes, vec![-1]);
    assert!(editor.data.node(101).is_none());
    assert!(editor.redo());
    assert_eq!(editor.data.way(202).unwrap().nodes, vec![101]);

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(requests[0].path, "/api/0.6/changeset/create");
    assert_eq!(requests[1].path, "/api/0.6/changeset/12345/upload");
    assert_eq!(requests[2].path, "/api/0.6/changeset/12345/close");
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer test-token")
    );
}

#[test]
fn upload_purges_uploaded_tombstones() {
    let diff = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="5" new_version="2"/>
</diffResult>"#;
    let server = MockServer::start(vec![
        MockResponse::ok("12345"),
        MockResponse::xml(diff),
        MockResponse::ok(""),
    ]);

    let mut data = DataSet::default();
    let mut node = Node::new(5, 1.0, 2.0);
    node.meta.version = 1;
    node.deleted = true;
    node.modified = true;
    data.insert_node(node);
    let mut editor = Editor::from_data(data);
    let outcome = upload(
        &mut editor,
        &authenticated(&server),
        &ChangesetTags::from_editor_state("mock upload"),
    )
    .unwrap();
    assert_eq!(outcome.diff.entries.len(), 1);
    // The uploaded tombstone is gone from the data set ...
    assert!(editor.data.node(5).is_none());
    // ... and the whole upload is still one undoable step that restores it.
    assert_eq!(editor.undo_len(), 1);
    assert!(editor.undo());
    assert!(editor.data.node(5).unwrap().deleted);
}

#[test]
fn conflict_keeps_the_typed_error_and_changes_nothing() {
    let body = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="5" new_version="2"/>
  <node old_id="-1" new_id="101" new_version="1"/>
</diffResult>"#;
    let server = MockServer::start(vec![
        MockResponse::ok("12345"),
        MockResponse::status(409, body),
        MockResponse::ok(""),
    ]);

    let mut data = DataSet::default();
    let mut node = Node::new(5, 1.0, 2.0);
    node.meta.version = 1;
    node.modified = true;
    data.insert_node(node);
    data.insert_node(Node::new(-1, 3.0, 4.0));
    let mut editor = Editor::from_data(data);
    let before = editor.data.clone();

    let error = upload(
        &mut editor,
        &authenticated(&server),
        &ChangesetTags::from_editor_state("conflict"),
    )
    .unwrap_err();

    // The typed error survives with its diffResult.
    let ApiError::Conflict { diff, .. } = &error else {
        panic!("expected a conflict, got {error:?}");
    };
    assert_eq!(diff.entries.len(), 2);
    // Nothing was applied, and no undo step was recorded.
    assert_eq!(format!("{:?}", editor.data), format!("{:?}", before));
    assert!(!editor.can_undo());

    let summary = ConflictSummary::from_error(&error, &editor.data).unwrap();
    assert_eq!(summary.conflicts.len(), 1);
    assert_eq!(summary.conflicts[0].id, 5);
    assert_eq!(
        summary.conflicts[0].conflict,
        ConflictKind::VersionMismatch {
            local: 1,
            server: 2
        }
    );
    assert_eq!(summary.accepted.len(), 1);
    let text = summary.to_string();
    assert!(
        text.contains("node 5: version mismatch (local 1, server 2)"),
        "{text}"
    );
    assert!(
        text.contains("accepted by the server but not applied: node -1 -> 101"),
        "{text}"
    );
}

#[test]
fn missing_token_is_an_error_before_any_request() {
    let server = MockServer::start(vec![]);
    let api = OsmApi::new(ApiConfig::new(server.url()));
    let mut data = DataSet::default();
    data.insert_node(Node::new(-1, 1.0, 2.0));
    let mut editor = Editor::from_data(data);
    let error = upload(
        &mut editor,
        &api,
        &ChangesetTags::from_editor_state("no token"),
    )
    .unwrap_err();
    assert_eq!(error, ApiError::MissingToken);
    assert!(server.requests().is_empty());
    assert!(!editor.can_undo());
}

#[test]
fn upload_without_changes_does_not_touch_the_server() {
    let server = MockServer::start(vec![]);
    let mut editor = Editor::from_data(DataSet::default());
    let error = upload(
        &mut editor,
        &authenticated(&server),
        &ChangesetTags::from_editor_state("empty"),
    )
    .unwrap_err();
    assert!(matches!(error, ApiError::InvalidArgument(_)));
    assert!(server.requests().is_empty());
}

fn real_token_is_configured() -> bool {
    ["ROSM_OSM_TOKEN", "ROSM_OSM_TOKEN_FILE"]
        .iter()
        .any(|name| {
            std::env::var(name)
                .map(|value| !value.trim().is_empty())
                .unwrap_or(false)
        })
}

/// Real dev-API session check: download a tiny empty area, create and upload a disposable
/// node through a changeset, apply the answer through undo, then undo/redo it.
/// Skipped (passes) unless a token is configured; the token itself is never printed.
#[test]
fn real_dev_api_download_upload_and_undo_when_a_token_is_set() {
    if !real_token_is_configured() {
        eprintln!(
            "skipping real dev-API session test: ROSM_OSM_TOKEN / ROSM_OSM_TOKEN_FILE is not set"
        );
        return;
    }
    let api = OsmApi::from_env().expect("API config from the environment");
    let bbox = Bbox::parse("-0.001,-30.001,0.001,-29.999").unwrap();
    let mut editor = Editor::from_data(download(&api, bbox).expect("dev API download"));
    let node = editor.add_node(-0.0005, -30.0).unwrap();
    editor
        .set_tag(Primitive::Node(node), "name", Some("ROSM M2 session test"))
        .unwrap();

    let tags = ChangesetTags::from_editor_state("ROSM M2 download-upload session test");
    let outcome = upload(&mut editor, &api, &tags).expect("dev API upload");
    assert!(outcome.changeset_id > 0);
    assert!(
        outcome.close_error.is_none(),
        "changeset close failed: {:?}",
        outcome.close_error
    );
    let entry = outcome
        .diff
        .entries
        .iter()
        .find(|entry| entry.old_id == node)
        .expect("the new node in the diffResult");
    let server_id = entry.new_id.expect("a server id for the new node");
    assert_eq!(editor.data.node(server_id).unwrap().meta.version, 1);

    assert!(editor.undo());
    assert!(editor.data.node(node).is_some());
    assert!(editor.data.node(server_id).is_none());
    assert!(editor.redo());
    assert!(editor.data.node(server_id).is_some());
}
