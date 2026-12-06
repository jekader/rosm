//! The `edit` command: open an OSM file, apply a workflow script with `rosm-core`, save it.
//!
//! This is a ROSM utility command (no JOSM CLI counterpart): it wires the app front door to
//! the editor core's XML reader, workflow runner and XML writer.

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::ArgMatches;

pub fn run(matches: &ArgMatches) -> Option<ExitCode> {
    // Kill switch: send this unit back to the original.
    if std::env::var("RUST_ANYTHING_UNIT_EDIT").as_deref() == Ok("original") {
        return None;
    }
    if matches.get_count("help") > 0 {
        print!("{}", crate::help::edit_help());
        return Some(ExitCode::SUCCESS);
    }
    let path = |name: &str| -> Option<PathBuf> {
        matches
            .get_one::<OsString>(name)
            .map(|value| PathBuf::from(value.as_os_str()))
    };
    let (Some(input), Some(script), Some(output)) =
        (path("input"), path("script"), path("output"))
    else {
        eprintln!("edit: --input, --script and --output are required");
        return Some(ExitCode::from(2));
    };
    let editor = match rosm_core::workflow::run_file(&input, &script) {
        Ok(editor) => editor,
        Err(error) => {
            eprintln!("edit error: {error}");
            return Some(ExitCode::from(1));
        }
    };
    if let Err(error) = rosm_core::xml::write_file(&output, &editor.data) {
        eprintln!("edit error: could not write {}: {error}", output.display());
        return Some(ExitCode::from(1));
    }
    Some(ExitCode::SUCCESS)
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
        assert!(run(sub).is_some());
        let text = std::fs::read_to_string(&output).unwrap();
        assert!(text.contains("lat='3.0' lon='4.0'"), "{text}");
        std::fs::remove_dir_all(&dir).ok();
    }
}
