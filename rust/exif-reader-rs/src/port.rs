//! The Rust port of `src/org/openstreetmap/josm/tools/ExifReader.java`.
//!
//! The two pure EXIF-orientation predicates: which orientations swap the image's
//! dimensions, and which ones need the pixels corrected at all.

#![forbid(unsafe_code)]

/// Port of `orientationSwitchesDimensions` (`src/org/openstreetmap/josm/tools/ExifReader.java:726`).
pub fn orientation_switches_dimensions(orientation: i64) -> Result<bool, String> {
    Ok(orientation == 6 || orientation == 8)
}

/// Port of `orientationNeedsCorrection` (`src/org/openstreetmap/josm/tools/ExifReader.java:738`).
pub fn orientation_needs_correction(orientation: i64) -> Result<bool, String> {
    Ok(orientation == 3 || orientation == 6 || orientation == 8)
}
