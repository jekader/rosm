//! Routing from the front door to the ported units.

use std::process::ExitCode;

use clap::ArgMatches;

use crate::help;

mod edit;
mod project;
mod validate;

pub fn dispatch(command: &str, matches: &ArgMatches) -> Option<ExitCode> {
    match command {
        "edit" => edit::run(matches),
        "project" => project::run(matches),
        "validate" => validate::run(matches),
        crate::cli::ROOT => root(matches),
        _ => None,
    }
}

/// The root command (`rosm` with no subcommand): `--version` and `--help`.
fn root(matches: &ArgMatches) -> Option<ExitCode> {
    if matches.get_count("version") > 0 {
        print!("{}", help::version());
        return Some(ExitCode::SUCCESS);
    }
    if matches.get_count("help") > 0 {
        print!("{}", help::help());
        return Some(ExitCode::SUCCESS);
    }
    None
}
