//! OSM API client tests against a local mock HTTP server (std `TcpListener`).
//!
//! Every request is recorded (method, path, headers, body) so tests can assert the
//! wire format, including the bearer header. The one real dev-API test is skipped
//! unless `ROSM_OSM_TOKEN` is set.

#[path = "support/mock.rs"]
mod support;

use support::{MockResponse, MockServer};

use std::net::TcpListener;

use rosm_core::api::{ApiConfig, ApiError, ChangesetTags, DiffResult, OsmApi, PrimitiveKind};
use rosm_core::model::{DataSet, Node, Tags, Way};

fn anonymous(server: &MockServer) -> OsmApi {
    OsmApi::new(ApiConfig::new(server.url()))
}

fn authenticated(server: &MockServer) -> OsmApi {
    OsmApi::new(ApiConfig::new(server.url()).with_token("test-token"))
}

const CAPABILITIES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="openstreetmap-website">
  <api>
    <version minimum="0.6" maximum="0.6"/>
    <area maximum="0.25"/>
    <waynodes maximum="2000"/>
    <relationmembers maximum="32000"/>
    <changesets maximum_elements="10000"/>
    <timeout seconds="300"/>
    <status database="online" api="online" gpx="online"/>
  </api>
</osm>"#;

#[test]
fn capabilities_are_fetched_and_parsed() {
    let server = MockServer::start(vec![MockResponse::xml(CAPABILITIES)]);
    let capabilities = anonymous(&server).capabilities().unwrap();
    assert_eq!(capabilities.maximum_api_version.as_deref(), Some("0.6"));
    assert_eq!(capabilities.maximum_way_nodes, Some(2000));
    assert_eq!(capabilities.maximum_changeset_elements, Some(10000));

    let requests = server.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/0.6/capabilities");
    assert!(requests[0].header("authorization").is_none());
}

#[test]
fn download_map_parses_osm_xml() {
    let body = r#"<?xml version="1.0" encoding="UTF-8"?>
<osm version="0.6" generator="openstreetmap-website">
  <bounds minlat="1" minlon="2" maxlat="1.5" maxlon="2.5"/>
  <node id="1" version="1" lat="1.1" lon="2.1"><tag k="name" v="A"/></node>
  <node id="2" version="1" lat="1.2" lon="2.2"/>
  <way id="3" version="1"><nd ref="1"/><nd ref="2"/><tag k="highway" v="path"/></way>
</osm>"#;
    let server = MockServer::start(vec![MockResponse::xml(body)]);
    let data = anonymous(&server).download_map(1.0, 2.0, 1.5, 2.5).unwrap();
    assert_eq!(data.nodes.len(), 2);
    assert_eq!(data.way(3).unwrap().nodes, vec![1, 2]);
    assert_eq!(data.node(1).unwrap().tags.get("name"), Some("A"));
    assert_eq!(server.requests()[0].path, "/api/0.6/map?bbox=2,1,2.5,1.5");
}

#[test]
fn download_map_rejects_a_bad_bbox_before_requesting() {
    let server = MockServer::start(vec![]);
    let error = anonymous(&server)
        .download_map(2.0, 1.0, 1.0, 2.0)
        .unwrap_err();
    assert!(matches!(error, ApiError::InvalidArgument(_)));
}

#[test]
fn download_map_reads_a_body_larger_than_the_string_limit() {
    // Over 10 MiB: ureq's `Response::into_string` refuses this size, which is
    // exactly the failure the owner hit at zoom 18. The bytes path must parse
    // it instead.
    let mut body =
        String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<osm version=\"0.6\">\n");
    let note = "x".repeat(700);
    let mut id = 0usize;
    while body.len() < 10 * 1024 * 1024 + 512 * 1024 {
        id += 1;
        body.push_str(&format!(
            "<node id=\"{id}\" version=\"1\" lat=\"{}.5\" lon=\"{}.5\">\
             <tag k=\"note\" v=\"{note}\"/></node>\n",
            id % 80,
            id % 80
        ));
    }
    body.push_str("</osm>");
    assert!(body.len() > 10 * 1024 * 1024, "{} bytes", body.len());

    let server = MockServer::start(vec![MockResponse::xml(&body)]);
    let data = anonymous(&server)
        .download_map(-80.0, -170.0, 80.0, 170.0)
        .expect("a large map body must not hit the into_string limit");
    assert_eq!(data.nodes.len(), id);
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn download_map_reports_a_server_refusal_with_its_body() {
    let server = MockServer::start(vec![MockResponse::status(
        400,
        "The maximum bbox size is 0.25, but your bbox is 0.4",
    )]);
    let error = anonymous(&server)
        .download_map(-80.0, -170.0, 80.0, 170.0)
        .unwrap_err();
    match error {
        ApiError::Api { status, message } => {
            assert_eq!(status, 400);
            assert!(message.contains("maximum bbox"), "{message}");
        }
        other => panic!("expected an API status error, got {other:?}"),
    }
}

#[test]
fn creates_and_closes_a_changeset() {
    let server = MockServer::start(vec![MockResponse::ok("12345"), MockResponse::ok("")]);
    let api = authenticated(&server);
    let tags = ChangesetTags::from_editor_state("mock changeset").to_tags();
    let id = api.create_changeset(&tags).unwrap();
    assert_eq!(id, 12345);
    api.close_changeset(id).unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "PUT");
    assert_eq!(requests[0].path, "/api/0.6/changeset/create");
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer test-token")
    );
    assert!(
        requests[0]
            .body
            .contains("<tag k='comment' v='mock changeset' />")
    );
    assert_eq!(requests[1].method, "PUT");
    assert_eq!(requests[1].path, "/api/0.6/changeset/12345/close");
}

#[test]
fn write_calls_require_a_token() {
    let server = MockServer::start(vec![]);
    let error = anonymous(&server)
        .create_changeset(&Tags::new())
        .unwrap_err();
    assert_eq!(error, ApiError::MissingToken);
    assert!(server.requests().is_empty());
}

#[test]
fn uploads_a_diff_and_applies_the_diff_result() {
    let diff = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="-1" new_id="101" new_version="1"/>
  <way old_id="-2" new_id="202" new_version="1"/>
  <node old_id="5" new_id="5" new_version="3"/>
</diffResult>"#;
    let server = MockServer::start(vec![MockResponse::xml(diff)]);

    let mut data = DataSet::default();
    data.insert_node(Node::new(-1, 1.0, 2.0));
    let mut way = Way::new(-2);
    way.nodes.push(-1);
    data.insert_way(way);
    let mut modified = Node::new(5, 1.5, 2.5);
    modified.meta.version = 2;
    modified.modified = true;
    data.insert_node(modified);

    let result: DiffResult = authenticated(&server).upload_diff(12345, &data).unwrap();
    assert_eq!(result.entries.len(), 3);
    assert_eq!(result.entries[0].kind, PrimitiveKind::Node);
    assert_eq!(result.entries[0].new_id, Some(101));

    let request = &server.requests()[0];
    assert_eq!(request.method, "POST");
    assert_eq!(request.path, "/api/0.6/changeset/12345/upload");
    assert_eq!(request.header("authorization"), Some("Bearer test-token"));
    assert!(request.body.contains("<create>"));
    assert!(request.body.contains("<modify>"));
    assert!(
        request
            .body
            .contains("<node id='-1' changeset='12345' lat='1.0' lon='2.0' />")
    );
    assert!(request.body.contains("<way id='-2' changeset='12345'>"));
    assert!(request.body.contains("<nd ref='-1' />"));

    result.apply(&mut data);
    assert!(data.node(-1).is_none());
    assert_eq!(data.way(202).unwrap().nodes, vec![101]);
    assert_eq!(data.node(5).unwrap().meta.version, 3);
    assert!(!data.node(5).unwrap().modified);
}

#[test]
fn upload_conflict_carries_the_diff_result() {
    let body = r#"<diffResult version="0.6" generator="openstreetmap-website">
  <node old_id="-1" new_version="4"/>
  <way old_id="-2" new_id="202" new_version="2"/>
</diffResult>"#;
    let server = MockServer::start(vec![MockResponse::status(409, body)]);
    let mut data = DataSet::default();
    data.insert_node(Node::new(-1, 1.0, 2.0));
    let error = authenticated(&server)
        .upload_diff(12345, &data)
        .unwrap_err();
    match error {
        ApiError::Conflict { message, diff } => {
            assert!(message.is_none());
            assert_eq!(diff.entries.len(), 2);
            assert_eq!(diff.entries[0].old_id, -1);
            assert_eq!(diff.entries[0].new_id, None);
            assert_eq!(diff.entries[0].new_version, Some(4));
            assert_eq!(diff.entries[1].new_id, Some(202));
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[test]
fn upload_conflict_keeps_a_plain_text_detail() {
    let server = MockServer::start(vec![MockResponse::status(
        409,
        "Version mismatch: Provided 1, server had: 2 of Node 123",
    )]);
    let mut data = DataSet::default();
    data.insert_node(Node::new(123, 1.0, 2.0));
    data.node_mut(123).unwrap().meta.version = 1;
    data.node_mut(123).unwrap().modified = true;
    let error = authenticated(&server)
        .upload_diff(12345, &data)
        .unwrap_err();
    match error {
        ApiError::Conflict { message, diff } => {
            assert_eq!(
                message.as_deref(),
                Some("Version mismatch: Provided 1, server had: 2 of Node 123")
            );
            assert!(diff.entries.is_empty());
        }
        other => panic!("expected a conflict, got {other:?}"),
    }
}

#[test]
fn unauthorized_is_distinct_from_forbidden() {
    let server = MockServer::start(vec![
        MockResponse::status(401, "Unauthorized"),
        MockResponse::status(403, "Forbidden"),
    ]);
    let api = authenticated(&server);
    let tags = Tags::new();
    assert!(matches!(
        api.create_changeset(&tags).unwrap_err(),
        ApiError::Unauthorized { .. }
    ));
    assert!(matches!(
        api.create_changeset(&tags).unwrap_err(),
        ApiError::Forbidden { .. }
    ));
}

#[test]
fn network_errors_are_distinct() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    drop(listener);
    let api = OsmApi::new(ApiConfig::new(format!("http://{addr}/api")));
    assert!(matches!(
        api.capabilities().unwrap_err(),
        ApiError::Network(_)
    ));
}

#[test]
fn server_errors_keep_the_status_and_message() {
    let server = MockServer::start(vec![MockResponse::status(500, "database offline")]);
    match anonymous(&server).capabilities().unwrap_err() {
        ApiError::Api { status, message } => {
            assert_eq!(status, 500);
            assert_eq!(message, "database offline");
        }
        other => panic!("expected an API error, got {other:?}"),
    }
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

/// Real dev-API read-only check. Skipped (passes) unless a token is configured;
/// the token itself is never printed.
#[test]
fn real_dev_api_read_only_when_a_token_is_set() {
    if !real_token_is_configured() {
        eprintln!("skipping real dev-API test: ROSM_OSM_TOKEN / ROSM_OSM_TOKEN_FILE is not set");
        return;
    }
    let api = OsmApi::from_env().expect("API config from the environment");
    let capabilities = api.capabilities().expect("dev API capabilities");
    assert!(
        capabilities.maximum_api_version.is_some(),
        "dev API did not report an API version"
    );
    // Empty ocean bbox: exercises the real map endpoint without loading a city.
    let data = api
        .download_map(-0.001, -30.001, 0.001, -29.999)
        .expect("small dev API download");
    assert!(data.nodes.len() < 1000, "unexpectedly large download");
}

/// Real dev-API changeset create/upload/close cycle. Opt in with
/// `ROSM_OSM_WRITE_TEST=1` (plus a token) so a normal test run never writes.
#[test]
fn real_dev_api_disposable_changeset_cycle() {
    let write_enabled = std::env::var("ROSM_OSM_WRITE_TEST")
        .map(|value| value == "1")
        .unwrap_or(false);
    if !real_token_is_configured() || !write_enabled {
        eprintln!("skipping real dev-API write test: set ROSM_OSM_WRITE_TEST=1 and a token");
        return;
    }
    let api = OsmApi::from_env().expect("API config from the environment");
    let mut tags = Tags::new();
    tags.put("comment", "ROSM M2 disposable API client test");
    tags.put("created_by", "ROSM test");
    let changeset = api.create_changeset(&tags).expect("create changeset");

    let outcome = (|| -> Result<(i64, u32), ApiError> {
        let mut data = DataSet::default();
        let mut node = Node::new(-1, -0.0005, -30.0);
        node.tags.put("name", "ROSM M2 disposable test");
        data.insert_node(node);
        let diff = api.upload_diff(changeset, &data)?;
        diff.apply(&mut data);

        let id =
            *data.nodes.keys().next().ok_or_else(|| {
                ApiError::InvalidArgument("no uploaded node in the data set".into())
            })?;
        let node = data
            .node_mut(id)
            .ok_or_else(|| ApiError::InvalidArgument("uploaded node missing".into()))?;
        node.tags.put("note", "second upload in the same changeset");
        node.modified = true;

        let diff = api.upload_diff(changeset, &data)?;
        diff.apply(&mut data);
        let version = data.node(id).map(|node| node.meta.version).unwrap_or(0);
        Ok((id, version))
    })();
    let closed = api.close_changeset(changeset);

    let (id, version) = outcome.expect("disposable changeset upload cycle");
    closed.expect("close disposable changeset");
    assert!(id > 0);
    assert_eq!(version, 2);
}

// ---------------------------------------------------------------------------------------
// OAuth2 token refresh
// ---------------------------------------------------------------------------------------

fn oauth_config(server: &MockServer) -> ApiConfig {
    ApiConfig::new(server.url()).with_oauth(
        rosm_core::api::OAuthSession::new("old-refresh")
            .with_access_token("old-access")
            .with_client("client-id", Some("client-secret".to_string())),
    )
}

const TOKEN_RESPONSE: &str = r#"{"access_token":"new-access","refresh_token":"new-refresh","expires_in":3600,"token_type":"bearer"}"#;

#[test]
fn expired_oauth_token_is_refreshed_before_the_request() {
    let server = MockServer::start(vec![
        MockResponse::ok(TOKEN_RESPONSE),
        MockResponse::xml(CAPABILITIES),
    ]);
    let session = rosm_core::api::OAuthSession::new("old-refresh")
        .with_access_token("old-access")
        .with_expires_at(1);
    let api = OsmApi::new(ApiConfig::new(server.url()).with_oauth(session));
    api.capabilities().unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert_eq!(requests[0].path, "/oauth2/token");
    assert_eq!(
        requests[0].header("content-type"),
        Some("application/x-www-form-urlencoded")
    );
    assert!(requests[0].body.contains("grant_type=refresh_token"));
    assert!(requests[0].body.contains("refresh_token=old-refresh"));
    assert_eq!(requests[1].path, "/api/0.6/capabilities");
    assert_eq!(
        requests[1].header("authorization"),
        Some("Bearer new-access")
    );
}

#[test]
fn unauthorized_response_triggers_refresh_and_retry() {
    let server = MockServer::start(vec![
        MockResponse::status(401, "expired"),
        MockResponse::ok(TOKEN_RESPONSE),
        MockResponse::xml(CAPABILITIES),
    ]);
    let api = OsmApi::new(oauth_config(&server));
    api.capabilities().unwrap();

    let requests = server.requests();
    assert_eq!(requests.len(), 3);
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer old-access")
    );
    assert_eq!(requests[1].path, "/oauth2/token");
    assert_eq!(
        requests[2].header("authorization"),
        Some("Bearer new-access")
    );
}

#[test]
fn refresh_rotates_the_refresh_token() {
    let server = MockServer::start(vec![
        MockResponse::status(401, "expired"),
        MockResponse::ok(TOKEN_RESPONSE),
        MockResponse::xml(CAPABILITIES),
    ]);
    let config = oauth_config(&server);
    let session = config.oauth().unwrap().clone();
    let api = OsmApi::new(config);
    api.capabilities().unwrap();
    assert_eq!(session.access_token().as_deref(), Some("new-access"));
    assert_eq!(session.refresh_token().as_deref(), Some("new-refresh"));
}

#[test]
fn failed_refresh_surfaces_the_server_error() {
    let server = MockServer::start(vec![
        MockResponse::status(401, "expired"),
        MockResponse::status(400, "invalid refresh token"),
    ]);
    let api = OsmApi::new(oauth_config(&server));
    let error = api.capabilities().unwrap_err();
    assert!(
        matches!(error, ApiError::Api { status: 400, .. }),
        "{error:?}"
    );
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn bearer_token_is_still_used_without_oauth() {
    let server = MockServer::start(vec![MockResponse::xml(CAPABILITIES)]);
    let api = authenticated(&server);
    api.capabilities().unwrap();
    let requests = server.requests();
    assert_eq!(
        requests[0].header("authorization"),
        Some("Bearer test-token")
    );
    assert_eq!(requests.len(), 1);
}
