//! Converts OSM data between XML and PBF (M1 I/O check).
//!
//! ```text
//! rosm-pbf input.osm output.pbf
//! rosm-pbf input.pbf output.osm
//! rosm-pbf --dump input.pbf
//! ```

use std::path::PathBuf;
use std::process::ExitCode;

use rosm_core::{dump, pbf, xml};

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.len() == 2 && args[0] == "--dump" {
        return match pbf::read_file(&PathBuf::from(&args[1])) {
            Ok(data) => {
                print!("{}", dump::dump_data(&data));
                ExitCode::SUCCESS
            }
            Err(error) => {
                eprintln!("pbf error: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if args.len() != 2 {
        eprintln!("usage: rosm-pbf <input.osm|input.pbf> <output.pbf|output.osm>");
        eprintln!("       rosm-pbf --dump <input.pbf>");
        return ExitCode::from(2);
    }
    let input = PathBuf::from(&args[0]);
    let output = PathBuf::from(&args[1]);
    let is_pbf_input = input
        .extension()
        .is_some_and(|extension| extension == "pbf");
    let is_pbf_output = output
        .extension()
        .is_some_and(|extension| extension == "pbf");

    let data = if is_pbf_input {
        pbf::read_file(&input)
    } else {
        xml::read_file(&input)
    };
    let data = match data {
        Ok(data) => data,
        Err(error) => {
            eprintln!("read error: {error}");
            return ExitCode::FAILURE;
        }
    };
    let result = if is_pbf_output {
        pbf::write_file(&output, &data)
    } else {
        xml::write_file(&output, &data)
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("write error: {error}");
            ExitCode::FAILURE
        }
    }
}
