//! Workflow runner: applies an edit script to an OSM XML fixture and prints the canonical
//! dump. The Java oracle harness (`rust/workflow-cases/java/WorkflowOracle.java`) prints the
//! same format after running the script through JOSM's classes.

use std::path::PathBuf;
use std::process::ExitCode;

use rosm_core::dump;
use rosm_core::workflow::run_file;

fn main() -> ExitCode {
    let mut args = std::env::args_os().skip(1);
    let Some(input) = args.next().map(PathBuf::from) else {
        eprintln!("usage: rosm-workflow <input.osm> <script.txt>");
        return ExitCode::from(2);
    };
    let Some(script) = args.next().map(PathBuf::from) else {
        eprintln!("usage: rosm-workflow <input.osm> <script.txt>");
        return ExitCode::from(2);
    };
    if args.next().is_some() {
        eprintln!("usage: rosm-workflow <input.osm> <script.txt>");
        return ExitCode::from(2);
    }
    match run_file(&input, &script) {
        Ok(editor) => {
            print!("{}", dump::dump(&editor));
            ExitCode::SUCCESS
        }
        Err(error) => {
            eprintln!("workflow error: {error}");
            ExitCode::FAILURE
        }
    }
}
