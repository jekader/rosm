//! Fallback reporting for `rust-anything app replay`.
//!
//! The front door answers every command in Rust, so it never hands a case to the original. It
//! still touches the fallback log the replay tool asks for, so replay can report a rate (0%)
//! instead of "not reported".

/// Tells `rust-anything app replay` this build counts its fallbacks, even when it makes none.
pub fn report() {
    if let Some(path) = std::env::var_os("RUST_ANYTHING_FALLBACK_LOG") {
        let _ = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path);
    }
}
