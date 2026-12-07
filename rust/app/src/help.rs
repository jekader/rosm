//! Static text the front door prints for `--version` and `--help`, byte-for-byte as recorded.
//!
//! The text is marked for translation through the `i18n-rs` unit (`I18n.marktr`); this build
//! ships no translation catalog, so the unit returns the source text unchanged.
//!
//! NOTE: environment-specific. The version string carries this machine's OS, and the help text
//! carries the user's home directory in the `-Djosm.*` defaults. A later step should compute
//! these dynamically (OS from `/etc/os-release`, home from the environment) instead of embedding
//! the recorded snapshot.

fn translated(text: &'static str) -> String {
    i18n_rs::port::marktr(text.to_string()).unwrap_or_else(|_| text.to_string())
}

pub fn version() -> String {
    translated(include_str!("text/version.txt"))
}

pub fn help() -> String {
    translated(include_str!("text/help.txt"))
}

pub fn project_help() -> String {
    translated(include_str!("text/project-help.txt"))
}

pub fn validate_help() -> String {
    translated(include_str!("text/validate-help.txt"))
}

pub fn edit_help() -> String {
    translated(include_str!("text/edit-help.txt"))
}
