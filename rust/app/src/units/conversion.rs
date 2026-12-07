//! The `project` command: convert coordinates between CRSes (manual Rust port of ProjectionCLI).

use std::ffi::OsString;
use std::io::{Read, Write};
use std::process::ExitCode;

use clap::ArgMatches;

use crate::proj;

/// Front-door entry: answers `project` with the `conversion-rs` unit's coordinate parser.
pub fn run(command: &str, matches: &ArgMatches) -> ExitCode {
    match run_project(matches) {
        Some(code) => code,
        None => crate::cli::no_handler(command),
    }
}

fn run_project(matches: &ArgMatches) -> Option<ExitCode> {
    // `--help`.
    if matches.get_count("help") > 0 {
        print!("{}", crate::help::project_help());
        return Some(ExitCode::SUCCESS);
    }

    let inverse = matches.get_count("short-I") > 0;
    let switch_input = matches.get_count("short-r") > 0;
    let switch_output = matches.get_count("short-s") > 0;

    let positionals: Vec<String> = matches
        .get_many::<OsString>("args")
        .map(|vals| vals.map(|v| v.to_string_lossy().into_owned()).collect())
        .unwrap_or_default();

    // An empty argument is an uncaught IllegalArgumentException in the original: the JVM prints a
    // stack trace to stderr, not the CLI's "Error: …" line.
    if positionals.iter().any(|p| p.is_empty()) {
        eprintln!(
            "Exception in thread \"main\" java.lang.IllegalArgumentException: non-empty argument expected"
        );
        eprintln!(
            "\tat org.openstreetmap.josm.data.projection.ProjectionCLI.processArguments(ProjectionCLI.java:62)"
        );
        eprintln!("\tat org.openstreetmap.josm.gui.MainApplication.main(MainApplication.java:758)");
        return Some(ExitCode::from(1));
    }

    let args = match proj::parse_cli_args(&positionals) {
        Ok(a) => a,
        Err(e) => return Some(fail(&e)),
    };

    let mut from = match proj::build_projection(&args.from) {
        Ok(p) => p,
        Err(e) => return Some(fail(&e)),
    };
    let mut to = match proj::build_projection(&args.to) {
        Ok(p) => p,
        Err(e) => return Some(fail(&e)),
    };
    if inverse {
        std::mem::swap(&mut from, &mut to);
    }

    let process =
        |from: &proj::Projection, to: &proj::Projection, input: &[u8]| -> Result<(), String> {
            let text = String::from_utf8_lossy(input);
            for line in text.lines() {
                let line = line.trim();
                if line.is_empty() || line.starts_with('#') {
                    continue;
                }
                let parts = proj::split_two(line);
                if parts.len() != 2 {
                    return Err(format!(
                        "Expected two coordinates, separated by white space, found {} in '{line}'",
                        parts.len()
                    ));
                }
                let (east_in, north_in) = if from.is_geographic() {
                    (
                        proj::parse_coordinate_cli(parts[0])?,
                        proj::parse_coordinate_cli(parts[1])?,
                    )
                } else {
                    (
                        proj::parse_double_cli(parts[0])?,
                        proj::parse_double_cli(parts[1])?,
                    )
                };
                let (east, north) = if switch_input {
                    (north_in, east_in)
                } else {
                    (east_in, north_in)
                };
                let (lat, lon) = from.east_north2latlon(east, north);
                let (e, n) = to.latlon2east_north(lat, lon);
                let (c1, c2) = if switch_output { (n, e) } else { (e, n) };
                println!(
                    "{} {}",
                    proj::java_double_to_string(c1),
                    proj::java_double_to_string(c2)
                );
                std::io::stdout().flush().ok();
            }
            Ok(())
        };

    if args.files.is_empty() || args.files[0] == "-" {
        let mut stdin = Vec::new();
        std::io::stdin().read_to_end(&mut stdin).ok();
        if let Err(e) = process(&from, &to, &stdin) {
            return Some(fail(&e));
        }
    } else {
        for file in &args.files {
            let content = match std::fs::read(file) {
                Ok(c) => c,
                Err(e) => {
                    // Java's `Files.newBufferedReader` throws NoSuchFileException whose message is
                    // the path itself; reproduce that for a missing file.
                    if e.kind() == std::io::ErrorKind::NotFound {
                        return Some(fail(file));
                    }
                    return Some(fail(&e.to_string()));
                }
            };
            if let Err(e) = process(&from, &to, &content) {
                return Some(fail(&e));
            }
        }
    }
    Some(ExitCode::SUCCESS)
}

fn fail(message: &str) -> ExitCode {
    eprintln!("Error: {message}");
    ExitCode::from(1)
}
