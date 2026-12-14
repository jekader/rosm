//! The window sweep as a gate: every documented window is rendered headlessly
//! with `--check-layout`, so a UI change that clips a row or a fixture script
//! that names a primitive its fixture lacks fails `cargo test`.
//!
//! The default test runs `tools/sweep-windows.py --subset`, the short list of
//! cases that used to fail on fixture state plus the windows whose layout the
//! check has caught before. The full sweep (every case at both desktop
//! widths) is slower; run it with
//! `cargo test --test window_sweep -- --ignored`, or directly with
//! `python3 tools/sweep-windows.py` from `rust/gui`.

use std::path::PathBuf;
use std::process::Command;

fn sweep(args: &[&str]) {
    if Command::new("python3").arg("--version").output().is_err() {
        eprintln!("skipping the window sweep: python3 is not available");
        return;
    }
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let output = Command::new("python3")
        .arg("tools/sweep-windows.py")
        .arg("--binary")
        .arg(env!("CARGO_BIN_EXE_rosm-gui"))
        .args(args)
        .current_dir(&root)
        .output()
        .expect("run the window sweep");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the window sweep reported failures\n{stdout}\n{stderr}"
    );
}

#[test]
fn the_window_sweep_subset_has_no_failures() {
    sweep(&["--subset", "--out", "target/sweep-gate"]);
}

#[test]
#[ignore = "renders every window at both sizes (minutes); run with --ignored"]
fn the_full_window_sweep_has_no_failures() {
    sweep(&["--out", "target/sweep-gate"]);
}
