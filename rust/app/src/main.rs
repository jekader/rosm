// The port keeps the manual ports' test-only and not-yet-wired helpers (search settings,
// multipolygon assembly, projection variants) in the binary crate; they are exercised by the
// unit tests and stay available to the remaining wiring work.
#![allow(dead_code)]

mod cli;
mod fallback;
mod geojson;
mod help;
mod log;
mod multipolygon;
mod osm;
mod proj;
mod search;
mod session;
mod units;
mod validate;
mod xmltree;
mod zip;

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    fallback::report();
    let argv: Vec<OsString> = std::env::args_os().collect();
    let matches = match cli::command().try_get_matches_from(&argv) {
        Ok(matches) => matches,
        Err(error) => {
            eprint!("{error}");
            return ExitCode::from(2);
        }
    };
    let (command, sub) = matches.subcommand().unwrap_or((cli::ROOT, &matches));
    units::dispatch(command, sub).unwrap_or_else(|| cli::no_handler(command))
}
