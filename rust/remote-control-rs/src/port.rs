//! The Rust port of `src/org/openstreetmap/josm/io/remotecontrol/RemoteControl.java`.
//!
//! `getVersion`: the RemoteControl HTTP protocol version, from its major/minor constants.

#![forbid(unsafe_code)]

/// `protocolMajorVersion`.
const PROTOCOL_MAJOR_VERSION: i32 = 1;
/// `protocolMinorVersion`.
const PROTOCOL_MINOR_VERSION: i32 = 13;

/// Port of `getVersion` (`src/org/openstreetmap/josm/io/remotecontrol/RemoteControl.java:106`).
pub fn get_version() -> Result<String, String> {
    Ok(format!("{PROTOCOL_MAJOR_VERSION}.{PROTOCOL_MINOR_VERSION}"))
}
