//! The Rust port of `src/org/openstreetmap/josm/gui/io/UploadDialogModel.java`.
//!
//! One function: `isCommentOrSource`, which says whether an upload dialog key is the
//! comment or the source field. Pure string equality.

#![forbid(unsafe_code)]

/// The `comment` key (`UploadDialogModel.COMMENT`).
const COMMENT: &str = "comment";
/// The `source` key (`UploadDialogModel.SOURCE`).
const SOURCE: &str = "source";

/// Port of `isCommentOrSource` (`src/org/openstreetmap/josm/gui/io/UploadDialogModel.java:182`).
pub fn is_comment_or_source(key: String) -> Result<bool, String> {
    Ok(key == COMMENT || key == SOURCE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_two_keys() {
        assert!(is_comment_or_source("comment".into()).unwrap());
        assert!(is_comment_or_source("source".into()).unwrap());
        for other in ["Comment", " comment", "comment ", "hashtags", ""] {
            assert!(!is_comment_or_source(other.into()).unwrap(), "{other:?}");
        }
    }
}
