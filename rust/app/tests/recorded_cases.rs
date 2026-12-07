//! Runs every recorded CLI case in `rust/app-cases` with trycmd on `cargo test`.
//!
//! The cases are recorded with `fs.sandbox = true` and share one fixture tree
//! (`rust/app-cases/files`), but the recording must not be edited with per-case `.in`
//! directories or `fs.base` fields (replay treats either as a hand-edited case). So the
//! cases are copied to a temporary directory and given an absolute `fs.base` there; the
//! recording itself stays byte-for-byte as `app record` wrote it.

use std::path::Path;

#[test]
fn recorded_cases() {
    let manifest = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cases = manifest.join("../app-cases");
    let files = cases.join("files");
    let dir = std::env::temp_dir().join(format!("rosm-app-cases-{}", std::process::id()));
    std::fs::remove_dir_all(&dir).ok();
    std::fs::create_dir_all(&dir).expect("create the case directory");

    for entry in std::fs::read_dir(&cases).expect("read rust/app-cases") {
        let path = entry.expect("case entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("toml") {
            continue;
        }
        let name = path.file_name().expect("case name");
        let stem = path.file_stem().expect("case stem");
        let mut case = std::fs::read_to_string(&path).expect("read the case");
        case.push_str(&format!("\nfs.base = {:?}\n", files.display().to_string()));
        std::fs::write(dir.join(name), case).expect("write the case");
        for extension in ["stdin", "stdout", "stderr"] {
            let side = cases.join(stem).with_extension(extension);
            if side.exists() {
                std::fs::copy(&side, dir.join(stem).with_extension(extension))
                    .expect("copy the expected output");
            }
        }
    }

    trycmd::TestCases::new()
        .register_bin("rosm", std::path::Path::new(env!("CARGO_BIN_EXE_rosm")))
        .case(dir.join("*.toml"));

    std::fs::remove_dir_all(&dir).ok();
}
