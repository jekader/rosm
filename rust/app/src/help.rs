//! Static text the front door prints for `--version` and `--help`, byte-for-byte as recorded.
//!
//! NOTE: environment-specific. The version string carries this machine's OS, and the help text
//! carries the user's home directory in the `-Djosm.*` defaults. A later step should compute
//! these dynamically (OS from `/etc/os-release`, home from the environment) instead of embedding
//! the recorded snapshot.

pub fn version() -> &'static str {
    include_str!("text/version.txt")
}

pub fn help() -> &'static str {
    include_str!("text/help.txt")
}

pub fn project_help() -> &'static str {
    include_str!("text/project-help.txt")
}

pub fn validate_help() -> &'static str {
    include_str!("text/validate-help.txt")
}

pub fn edit_help() -> &'static str {
    include_str!("text/edit-help.txt")
}
