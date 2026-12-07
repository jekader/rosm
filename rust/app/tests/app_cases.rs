//! Runs the recorded CLI cases in `rust/app-cases` with trycmd on `cargo test`.
//!
//! Every case names the shared fixture tree (`fs.base = "files"`), so trycmd gives it a fresh
//! sandbox without changing the recording.

#[test]
fn recorded_cases() {
    trycmd::TestCases::new()
        .register_bin("rosm", std::path::Path::new(env!("CARGO_BIN_EXE_rosm")))
        .case("../app-cases/*.toml");
}
