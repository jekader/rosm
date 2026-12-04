//! Routing from the front door to the ported units.

use std::process::ExitCode;

use clap::ArgMatches;

mod project;

pub fn dispatch(command: &str, matches: &ArgMatches) -> Option<ExitCode> {
    match command {
        "project" => project::run(matches),
        _ => None,
    }
}
