use std::ffi::OsString;
use std::process::ExitCode;

use clap::{Arg, ArgAction, Command, value_parser};

/// The command `units::dispatch` gets when argv names no subcommand.
pub const ROOT: &str = "rosm";

/// What a command does when no unit answers it. The lifted front door has no Java fallback,
/// so this is the one error path for a command nothing implements.
pub fn no_handler(command: &str) -> ExitCode {
    eprintln!("{}: no handler for `{command}`", ROOT);
    ExitCode::from(2)
}

fn rest() -> Arg {
    Arg::new("args")
        .num_args(0..)
        .trailing_var_arg(true)
        .allow_hyphen_values(true)
        .value_parser(value_parser!(OsString))
}

/// Routes argv to a command. Anything this parser rejects runs the original, so it never
/// has to match every way the original accepts its arguments.
pub fn command() -> Command {
    Command::new(ROOT)
        .disable_help_flag(true)
        .disable_version_flag(true)
        .disable_help_subcommand(true)
        .args_conflicts_with_subcommands(true)
        .arg(Arg::new("help").long("help").action(ArgAction::Count))
        .arg(Arg::new("version").long("version").action(ArgAction::Count))
        .arg(rest())
        .subcommand(
            Command::new("project")
                .disable_help_flag(true)
                .arg(Arg::new("help").long("help").action(ArgAction::Count))
                .arg(Arg::new("short-I").short('I').action(ArgAction::Count))
                .arg(Arg::new("short-r").short('r').action(ArgAction::Count))
                .arg(Arg::new("short-s").short('s').action(ArgAction::Count))
                .arg(rest()),
        )
        .subcommand(
            Command::new("validate")
                .disable_help_flag(true)
                .arg(Arg::new("help").long("help").action(ArgAction::Count))
                .arg(Arg::new("short-h").short('h').action(ArgAction::Count))
                .arg(rest()),
        )
        .subcommand(
            Command::new("edit")
                .disable_help_flag(true)
                .arg(Arg::new("help").long("help").action(ArgAction::Count))
                .arg(
                    Arg::new("input")
                        .long("input")
                        .short('i')
                        .value_parser(value_parser!(OsString)),
                )
                .arg(
                    Arg::new("script")
                        .long("script")
                        .short('s')
                        .value_parser(value_parser!(OsString)),
                )
                .arg(
                    Arg::new("output")
                        .long("output")
                        .short('o')
                        .value_parser(value_parser!(OsString)),
                )
                .arg(
                    Arg::new("download")
                        .long("download")
                        .value_name("minlat,minlon,maxlat,maxlon")
                        .allow_hyphen_values(true),
                )
                .arg(
                    Arg::new("download-url")
                        .long("download-url")
                        .value_name("URL")
                        .allow_hyphen_values(true),
                )
                .arg(Arg::new("upload").long("upload").action(ArgAction::SetTrue))
                .arg(
                    Arg::new("changeset-tag")
                        .long("changeset-tag")
                        .value_name("k=v")
                        .action(ArgAction::Append),
                ),
        )
}
