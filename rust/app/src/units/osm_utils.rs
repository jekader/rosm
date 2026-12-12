//! The `edit` command: open/download OSM data, edit it, upload changes, save it.
//!
//! Three modes:
//! - script: `--input <file> --script <file> --output <file>` (the original utility mode);
//! - download: `--download <minlat,minlon,maxlat,maxlon>` or `--download-url <url>`, plus
//!   `--output <file>`;
//! - upload: `--upload --input <file> [--output <file>] [--changeset-tag k=v]...`.
//!
//! This is a ROSM utility command (no JOSM CLI counterpart): it wires the app front door to the
//! editor core and the OSM API client.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::ArgMatches;
use rosm_core::api::{self as osm_api, ApiError, Bbox, ChangesetTags, ConflictSummary, OsmApi};
use rosm_core::editor::Editor;

/// Bad command line.
const USAGE: u8 = 2;
/// I/O or API error.
const FAILED: u8 = 1;
/// Upload conflict: nothing was applied.
const CONFLICT: u8 = 3;

/// Front-door entry: answers `edit` with the editor core, which reads OSM booleans through
/// the `osm-utils-rs` unit.
pub fn run(command: &str, matches: &ArgMatches) -> ExitCode {
    match run_edit(matches) {
        Some(code) => code,
        None => crate::cli::no_handler(command),
    }
}

fn run_edit(matches: &ArgMatches) -> Option<ExitCode> {
    if matches.get_count("help") > 0 {
        print!("{}", crate::help::edit_help());
        return Some(ExitCode::SUCCESS);
    }

    let download = matches.get_one::<String>("download");
    let download_url = matches.get_one::<String>("download-url");
    let upload = matches.get_flag("upload");

    if (download.is_some() || download_url.is_some()) && upload {
        return Some(usage("--download and --upload cannot be combined"));
    }
    if download.is_some() && download_url.is_some() {
        return Some(usage("use either --download or --download-url"));
    }
    if download.is_some() || download_url.is_some() {
        return Some(run_download(matches, download, download_url));
    }
    if upload {
        return Some(run_upload(matches));
    }
    Some(run_script(matches))
}

fn path(matches: &ArgMatches, name: &str) -> Option<PathBuf> {
    matches
        .get_one::<OsString>(name)
        .map(|value| PathBuf::from(value.as_os_str()))
}

fn api_from_env() -> Result<OsmApi, ExitCode> {
    OsmApi::from_env().map_err(|error| fail(&error))
}

/// The API client for read-only modes. A download is anonymous, so an unreadable token
/// file must not block it; a valid token is still sent when one is configured.
fn api_for_read() -> Result<OsmApi, ExitCode> {
    match OsmApi::from_env() {
        Ok(api) => Ok(api),
        Err(ApiError::Config(message)) => {
            eprintln!("edit warning: ignoring OSM API token for download: {message}");
            let base_url = std::env::var(osm_api::BASE_URL_ENV)
                .unwrap_or_else(|_| osm_api::DEFAULT_BASE_URL.to_string());
            Ok(OsmApi::new(osm_api::ApiConfig::new(base_url)))
        }
        Err(error) => Err(fail(&error)),
    }
}

/// `--download <bbox>` / `--download-url <url>`: fetch map data and write it to `--output`.
fn run_download(matches: &ArgMatches, bbox: Option<&String>, url: Option<&String>) -> ExitCode {
    let Some(output) = path(matches, "output") else {
        return usage("download needs --output <file>");
    };
    if path(matches, "input").is_some() || path(matches, "script").is_some() {
        return usage("--input/--script cannot be combined with --download");
    }
    if matches.get_many::<String>("changeset-tag").is_some() {
        return usage("--changeset-tag is only valid with --upload");
    }
    let api = match api_for_read() {
        Ok(api) => api,
        Err(code) => return code,
    };
    let data = match (bbox, url) {
        (Some(text), None) => Bbox::parse(text).and_then(|bbox| osm_api::download(&api, bbox)),
        (None, Some(url)) => api.download_url(url),
        _ => return usage("download needs exactly one of --download or --download-url"),
    };
    let data = match data {
        Ok(data) => data,
        Err(error) => return fail(&error),
    };
    // Put the download into the editor core (empty undo history) and save it.
    let editor = Editor::from_data(data);
    if let Err(error) = rosm_core::formats::write_osm_file(&output, &editor.data) {
        eprintln!("edit error: could not write {}: {error}", output.display());
        return ExitCode::from(FAILED);
    }
    eprintln!(
        "downloaded {} nodes, {} ways, {} relations to {}",
        editor.data.nodes.len(),
        editor.data.ways.len(),
        editor.data.relations.len(),
        output.display()
    );
    ExitCode::SUCCESS
}

/// `--upload`: send the input file's changes in a changeset and apply the server's answer
/// through the undo stack as one step.
fn run_upload(matches: &ArgMatches) -> ExitCode {
    let Some(input) = path(matches, "input") else {
        return usage("upload needs --input <file>");
    };
    if path(matches, "script").is_some() {
        return usage("--script cannot be combined with --upload");
    }
    let tags = match changeset_tags(matches) {
        Ok(tags) => tags,
        Err(message) => return usage(&message),
    };
    let api = match api_from_env() {
        Ok(api) => api,
        Err(code) => return code,
    };
    // A missing token is a clear error before anything is read or sent; never a panic.
    if !api.config().has_auth() {
        return missing_upload_token();
    }
    let data = match rosm_core::formats::read_osm_file(&input) {
        Ok(data) => data,
        Err(error) => {
            eprintln!("edit error: could not read {}: {error}", input.display());
            return ExitCode::from(FAILED);
        }
    };
    let mut editor = Editor::from_data(data);
    match osm_api::upload(&mut editor, &api, &tags) {
        Ok(outcome) => {
            if let Some(error) = &outcome.close_error {
                eprintln!(
                    "edit warning: uploaded to changeset {} but closing it failed: {error}",
                    outcome.changeset_id
                );
            }
            if let Some(output) = path(matches, "output")
                && let Err(error) = rosm_core::formats::write_osm_file(&output, &editor.data)
            {
                eprintln!("edit error: could not write {}: {error}", output.display());
                return ExitCode::from(FAILED);
            }
            eprintln!(
                "uploaded changeset {}: {} primitives acknowledged by the server",
                outcome.changeset_id,
                outcome.diff.entries.len()
            );
            ExitCode::SUCCESS
        }
        Err(error) => match ConflictSummary::from_error(&error, &editor.data) {
            Some(summary) => {
                eprintln!("{summary}");
                ExitCode::from(CONFLICT)
            }
            None => fail(&error),
        },
    }
}

/// The original utility mode: run a workflow script over an input file and save the result.
fn run_script(matches: &ArgMatches) -> ExitCode {
    if matches.get_many::<String>("changeset-tag").is_some() {
        return usage("--changeset-tag is only valid with --upload");
    }
    let (Some(input), Some(script), Some(output)) = (
        path(matches, "input"),
        path(matches, "script"),
        path(matches, "output"),
    ) else {
        return usage(
            "local editing needs --input, --script and --output (no network or token); \
             or use --download/--download-url/--upload",
        );
    };
    let editor = match rosm_core::workflow::run_file(&input, &script) {
        Ok(editor) => editor,
        Err(error) => {
            eprintln!("edit error: {error}");
            return ExitCode::from(FAILED);
        }
    };
    if let Err(error) = rosm_core::formats::write_osm_file(&output, &editor.data) {
        eprintln!("edit error: could not write {}: {error}", output.display());
        return ExitCode::from(FAILED);
    }
    ExitCode::SUCCESS
}

fn changeset_tags(matches: &ArgMatches) -> Result<ChangesetTags, String> {
    let mut tags = ChangesetTags::from_editor_state("ROSM upload");
    if let Some(values) = matches.get_many::<String>("changeset-tag") {
        for raw in values {
            let Some((key, value)) = raw.split_once('=') else {
                return Err(format!("--changeset-tag expects k=v, got '{raw}'"));
            };
            let key = key.trim();
            if key.is_empty() {
                return Err(format!("--changeset-tag has an empty key: '{raw}'"));
            }
            tags.extra.push((key.to_string(), value.trim().to_string()));
        }
    }
    Ok(tags)
}

fn usage(message: &str) -> ExitCode {
    eprintln!("edit: {message}");
    eprintln!(
        "local editing (--input/--script/--output) needs no network and no token; \
         only --download/--download-url/--upload contact the OSM API"
    );
    eprintln!("try 'rosm edit --help'");
    ExitCode::from(USAGE)
}

/// The only missing-token case in this command: `--upload` is the one mode that needs
/// credentials. Local editing and downloads keep working without one.
fn missing_upload_token() -> ExitCode {
    eprintln!(
        "edit error: OSM API token is missing: --upload is the only mode that needs a \
         token (--download/--download-url and local editing do not). Set ROSM_OSM_TOKEN \
         or ROSM_OSM_TOKEN_FILE."
    );
    ExitCode::from(FAILED)
}

fn fail(error: &ApiError) -> ExitCode {
    eprintln!("edit error: {error}");
    ExitCode::from(FAILED)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edits_and_saves_through_the_core() {
        let dir = std::env::temp_dir().join(format!("rosm-edit-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let input = dir.join("in.osm");
        std::fs::write(&input, "<osm><node id='1' lat='1' lon='2'/></osm>").unwrap();
        let script = dir.join("script.txt");
        std::fs::write(&script, "move_node n1 3 4\n").unwrap();
        let output = dir.join("out.osm");
        let matches = crate::cli::command()
            .try_get_matches_from([
                "rosm",
                "edit",
                "-i",
                input.to_str().unwrap(),
                "-s",
                script.to_str().unwrap(),
                "-o",
                output.to_str().unwrap(),
            ])
            .unwrap();
        let (_, sub) = matches.subcommand().unwrap();
        assert!(run_edit(sub).is_some());
        let text = std::fs::read_to_string(&output).unwrap();
        assert!(text.contains("lat='3.0' lon='4.0'"), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn changeset_tags_parse_repeated_kv_pairs() {
        let matches = crate::cli::command()
            .try_get_matches_from([
                "rosm",
                "edit",
                "--upload",
                "-i",
                "in.osm",
                "--changeset-tag",
                "comment=survey",
                "--changeset-tag",
                "source=GPS",
            ])
            .unwrap();
        let (_, sub) = matches.subcommand().unwrap();
        let tags = changeset_tags(sub).unwrap();
        assert_eq!(tags.comment.as_deref(), Some("ROSM upload"));
        assert!(tags.extra.contains(&("comment".into(), "survey".into())));
        assert!(tags.extra.contains(&("source".into(), "GPS".into())));
        let wire = tags.to_tags();
        assert_eq!(wire.get("comment"), Some("survey"));
        assert_eq!(wire.get("source"), Some("GPS"));
    }

    #[test]
    fn malformed_changeset_tag_is_rejected() {
        let matches = crate::cli::command()
            .try_get_matches_from(["rosm", "edit", "--upload", "--changeset-tag", "nope"])
            .unwrap();
        let (_, sub) = matches.subcommand().unwrap();
        assert!(changeset_tags(sub).is_err());
    }
}
