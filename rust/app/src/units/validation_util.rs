//! The `validate` command: read OSM data, run the validator, write MapRoulette GeoJSON.
//!
//! Ports the observable behaviour of `ValidatorCLI` for plain `.osm` inputs: argument
//! handling, the progress/log lines, the per-test error stream and the default output name.
//! MapCSS *style* files, change files, language/preference options and the capability fetch
//! are not ported yet; those inputs are handed back to the original.

use std::ffi::OsString;
use std::path::Path;
use std::process::ExitCode;
use std::time::Instant;

use clap::ArgMatches;

use crate::geojson;
use crate::log;
use crate::osm;
use crate::validate;

/// Front-door entry: answers `validate` with the `validation-util-rs` unit's entity decoder.
pub fn run(command: &str, matches: &ArgMatches) -> ExitCode {
    match run_validate(matches) {
        Some(code) => code,
        None => crate::cli::no_handler(command),
    }
}

fn run_validate(matches: &ArgMatches) -> Option<ExitCode> {
    if matches.get_count("help") > 0 || matches.get_count("short-h") > 0 {
        print!("{}", crate::help::validate_help());
        return Some(ExitCode::SUCCESS);
    }

    let arguments: Vec<String> = matches
        .get_many::<OsString>("args")
        .map(|values| {
            values
                .map(|value| value.to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();

    let options = parse_arguments(&arguments)?;
    if options.help {
        print!("{}", crate::help::validate_help());
        return Some(ExitCode::SUCCESS);
    }
    if options.unsupported {
        // MapCSS files, change files, language/preferences: not ported yet.
        return None;
    }
    if options.inputs.is_empty() {
        missing_input();
        return Some(ExitCode::from(1));
    }

    let started = Instant::now();
    for input in &options.inputs {
        if process_file(input, options.output_for(input)).is_err() {
            return Some(ExitCode::from(1));
        }
    }
    log::info(&format!(
        "Finishing task : Processing files... ({})",
        log::duration(started.elapsed())
    ));
    Some(ExitCode::SUCCESS)
}

struct Options {
    inputs: Vec<String>,
    outputs: Vec<(String, String)>,
    help: bool,
    unsupported: bool,
}

impl Options {
    fn output_for(&self, input: &str) -> String {
        self.outputs
            .iter()
            .rev()
            .find(|(source, _)| source == input)
            .map(|(_, output)| output.clone())
            .unwrap_or_else(|| default_output_name(input))
    }
}

fn parse_arguments(arguments: &[String]) -> Option<Options> {
    let mut options = Options {
        inputs: Vec::new(),
        outputs: Vec::new(),
        help: false,
        unsupported: false,
    };
    let mut current_input: Option<String> = None;
    let mut index = 0;
    while index < arguments.len() {
        let argument = &arguments[index];
        index += 1;
        let (name, inline) = match argument.split_once('=') {
            Some((name, value)) => (name, Some(value.to_string())),
            None => (argument.as_str(), None),
        };
        let take_value = |inline: Option<String>, index: &mut usize| -> Option<String> {
            if let Some(value) = inline {
                return Some(value);
            }
            let value = arguments.get(*index)?.clone();
            *index += 1;
            Some(value)
        };
        match name {
            "--help" | "-h" => options.help = true,
            "--input" | "-i" => {
                let value = take_value(inline, &mut index)?;
                options.inputs.push(value.clone());
                current_input = Some(value);
            }
            "--output" | "-o" => {
                let value = take_value(inline, &mut index)?;
                if let Some(input) = &current_input {
                    options.outputs.push((input.clone(), value));
                } else {
                    return None;
                }
            }
            "--change-file" | "-c" | "--language" | "-l" | "--load-preferences" | "-p"
            | "--set" | "-s" => {
                options.unsupported = true;
            }
            "--warn" | "--debug" | "--trace" => {}
            _ => return None,
        }
    }
    Some(options)
}

/// Validates one input and writes its GeoJSON. `Err` means the CLI must exit non-zero:
/// the message has already been logged.
fn process_file(input: &str, output: String) -> Result<(), ()> {
    let input_path = Path::new(input);
    let absolute = std::path::absolute(input_path).map_err(|error| {
        log::info(&format!("Could not load input file: {input}: {error}"));
    })?;
    let size = std::fs::metadata(input_path)
        .map_err(|error| {
            log::info(&format!("Could not load input file: {input}: {error}"));
        })?
        .len();
    log::info(&format!(
        "Open file: {} ({} bytes)",
        absolute.display(),
        size
    ));
    let import_started = Instant::now();
    log::info(&format!(
        "Finishing task : Rendering data set... ({})",
        log::duration(import_started.elapsed())
    ));
    log::info(&format!(
        "Open file: {} ({} bytes) completed in {}",
        absolute.display(),
        size,
        log::duration(import_started.elapsed())
    ));
    log::info(&format!("Validating {input}, saving output to {output}"));

    let dataset = osm::open_file(input_path).map_err(|error| {
        log::info(&format!("Could not load input file: {input}: {error}"));
    })?;
    let errors = validate::run_all(&dataset);

    log::info(&format!(
        "Finishing task : Updating ignored errors .../ ({})",
        log::duration(import_started.elapsed())
    ));

    // Build the whole document first: a failed validation must not leave a partial or
    // empty output file behind, and the output path is only touched once the data is ready.
    let mut document = Vec::new();
    if let Err(error) = geojson::write_errors(&mut document, &dataset, &errors) {
        log::info(&format!("Could not write output file: {output}: {error}"));
        return Err(());
    }
    if let Err(error) = std::fs::write(&output, &document) {
        log::info(&format!("Could not write output file: {output}: {error}"));
        return Err(());
    }

    log::info(&format!(
        "Validating {input}, saving output to {output} completed in {}",
        log::duration(import_started.elapsed())
    ));
    Ok(())
}

/// `ValidatorCLI.getDefaultOutputName`.
fn default_output_name(input: &str) -> String {
    let (prefix, extension) = split_extension(input);
    match extension {
        "geojson" => format!("{prefix}.validated.geojson"),
        _ => format!("{prefix}.geojson"),
    }
}

/// `ValidatorCLI.getFileParts`: split at the last `.`, unless a path separator comes after it.
fn split_extension(input: &str) -> (&str, &str) {
    let split = input.rfind('.');
    let path = input.rfind(std::path::MAIN_SEPARATOR);
    match split {
        Some(split) if path.is_none_or(|path| path < split) => {
            (&input[..split], &input[split + 1..])
        }
        _ => (input, ""),
    }
}

fn missing_input() {
    const MESSAGE: &str = "Missing argument - input data file (--input|-i)";
    log::info(&format!("java.lang.IllegalArgumentException: {MESSAGE}"));
    println!("java.lang.IllegalArgumentException: {MESSAGE}");
    println!(
        "\tat org.openstreetmap.josm.data.validation.ValidatorCLI.processArguments(ValidatorCLI.java:176)"
    );
    println!("\tat org.openstreetmap.josm.gui.MainApplication.main(MainApplication.java:758)");
    println!();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_output_names() {
        assert_eq!(default_output_name("a/b.osm"), "a/b.geojson");
        assert_eq!(default_output_name("a/b.osm.bz"), "a/b.osm.geojson");
        assert_eq!(default_output_name("a/b.geojson"), "a/b.validated.geojson");
        assert_eq!(default_output_name("a/b"), "a/b.geojson");
    }
}
