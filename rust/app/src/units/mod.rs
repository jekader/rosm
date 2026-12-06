//! Routing from the front door to the ported units.

use std::ffi::OsString;
use std::process::ExitCode;

use clap::ArgMatches;

use crate::help;

mod edit;
mod project;
mod runjosm;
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

/// The root command: `runjosm` (explicit or default), `--version`, `--help`, and the Java
/// fallback for the commands this build has not ported.
fn root(matches: &ArgMatches) -> Option<ExitCode> {
    if matches.get_count("version") > 0 {
        print!("{}", help::version());
        return Some(ExitCode::SUCCESS);
    }
    if matches.get_count("help") > 0 {
        print!("{}", help::help());
        return Some(ExitCode::SUCCESS);
    }
    let positionals: Vec<OsString> = matches
        .get_many::<OsString>("args")
        .map(|vals| vals.cloned().collect())
        .unwrap_or_default();
    // The original dispatches on the first argument only; anything but a known command is
    // `runjosm`. `render` is the one JOSM command this build has not ported.
    if positionals.first().is_some_and(|arg| arg == "render") {
        return None;
    }
    Some(runjosm::start(&positionals))
}
