//! Runs every recorded workflow case through the Rust runner and diffs it against the
//! JOSM oracle output in `rust/workflow-cases`.

use std::path::{Path, PathBuf};
use std::process::Command;

fn cases_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crate lives under rust/")
        .join("workflow-cases")
        .join("cases")
}

#[test]
fn recorded_workflow_cases_match_java_oracle() {
    let root = cases_root();
    let binary = env!("CARGO_BIN_EXE_rosm-workflow");
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&root)
        .expect("workflow-cases/cases exists")
        .map(|entry| entry.expect("readable directory entry").path())
        .filter(|path| path.is_dir())
        .collect();
    cases.sort();
    assert!(!cases.is_empty(), "no workflow cases found");

    for case in cases {
        let name = case.file_name().unwrap().to_string_lossy().into_owned();
        let expected_dump =
            std::fs::read_to_string(case.join("expected.dump")).expect("expected.dump");
        let saved = case.join("saved.osm");
        let _ = std::fs::remove_file(&saved);

        let output = Command::new(binary)
            .current_dir(&case)
            .args(["input.osm", "script.txt"])
            .output()
            .expect("run rosm-workflow");
        assert!(
            output.status.success(),
            "case {name} failed: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual = String::from_utf8(output.stdout).expect("utf-8 dump");
        assert_eq!(
            actual, expected_dump,
            "case {name}: dump differs from JOSM oracle"
        );

        let expected_osm = case.join("expected.osm");
        if expected_osm.exists() {
            let expected = std::fs::read_to_string(&expected_osm).expect("expected.osm");
            let actual = std::fs::read_to_string(&saved)
                .unwrap_or_else(|_| panic!("case {name} did not write saved.osm"));
            assert_eq!(
                actual, expected,
                "case {name}: saved XML differs from JOSM output"
            );
        }
        let _ = std::fs::remove_file(&saved);
    }
}
