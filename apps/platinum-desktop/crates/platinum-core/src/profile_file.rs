//! Reading one JSON document from the profile folder so that a damaged file neither stops
//! a launch nor loses its bytes.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::de::DeserializeOwned;

/// A profile file that could not be read, moved aside so a fresh document stands in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuarantinedFile {
    /// Where the file was.
    pub original: PathBuf,
    /// Where its bytes are kept, beside it, for diagnosis. When it could not be moved,
    /// this is `original` and [`Self::reason`] says so.
    pub kept_at: PathBuf,
    /// Why it could not be read.
    pub reason: String,
}

impl std::fmt::Display for QuarantinedFile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {}. Its contents were kept at {} and a fresh one was started.",
            self.original.display(),
            self.reason,
            self.kept_at.display()
        )
    }
}

/// The document at `path`, or `T::default()` when there is no file yet.
///
/// A file that cannot be read as `T` (truncated, not JSON, a known field of the wrong
/// type, unreadable) is renamed to `<name>.corrupt-<unix-ms>-<id>` beside it and
/// reported, and the default stands in. Saving that default then writes a new file and
/// never overwrites the damaged bytes.
pub fn load_or_quarantine<T: DeserializeOwned + Default>(
    path: &Path,
) -> (T, Option<QuarantinedFile>) {
    let reason = match fs::read(path) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => return (T::default(), None),
        Err(err) => format!("could not be read ({err})"),
        Ok(bytes) => match serde_json::from_slice(&bytes) {
            Ok(document) => return (document, None),
            Err(err) => format!("is not a valid document ({err})"),
        },
    };
    (T::default(), Some(quarantine(path, reason)))
}

fn quarantine(path: &Path, reason: String) -> QuarantinedFile {
    let name = path.file_name().map_or_else(
        || "profile-file".into(),
        |n| n.to_string_lossy().into_owned(),
    );
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_millis());
    let id = uuid::Uuid::new_v4().simple().to_string();
    let kept_at = path.with_file_name(format!("{name}.corrupt-{stamp}-{}", &id[..8]));
    match fs::rename(path, &kept_at) {
        Ok(()) => QuarantinedFile {
            original: path.to_path_buf(),
            kept_at,
            reason,
        },
        Err(err) => QuarantinedFile {
            original: path.to_path_buf(),
            kept_at: path.to_path_buf(),
            reason: format!("{reason}; it could not be moved aside ({err})"),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde::Deserialize;
    use tempfile::tempdir;

    #[derive(Debug, Default, PartialEq, Deserialize)]
    struct Doc {
        #[serde(default)]
        names: Vec<String>,
    }

    #[test]
    fn a_missing_file_reads_as_the_default() {
        let dir = tempdir().expect("tempdir");
        let (doc, quarantined) = load_or_quarantine::<Doc>(&dir.path().join("doc.json"));
        assert_eq!(doc, Doc::default());
        assert_eq!(quarantined, None);
    }

    #[test]
    fn a_valid_file_reads_as_its_document() {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("doc.json");
        fs::write(&path, br#"{"names":["a"]}"#).expect("write");
        let (doc, quarantined) = load_or_quarantine::<Doc>(&path);
        assert_eq!(doc.names, vec!["a".to_string()]);
        assert_eq!(quarantined, None);
        assert!(path.exists(), "a valid file stays where it is");
    }

    #[test]
    fn a_damaged_file_is_kept_aside_byte_for_byte_and_the_default_stands_in() {
        for damaged in [&br#"{"names":["a""#[..], &br#"{"names":"not a list"}"#[..]] {
            let dir = tempdir().expect("tempdir");
            let path = dir.path().join("doc.json");
            fs::write(&path, damaged).expect("write");

            let (doc, quarantined) = load_or_quarantine::<Doc>(&path);

            assert_eq!(doc, Doc::default());
            let quarantined = quarantined.expect("reported");
            assert!(
                !path.exists(),
                "the damaged file no longer stands in the way"
            );
            assert_ne!(quarantined.kept_at, path);
            assert!(
                quarantined
                    .kept_at
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("doc.json.corrupt-"))
            );
            assert_eq!(fs::read(&quarantined.kept_at).expect("kept"), damaged);
            assert!(quarantined.reason.contains("not a valid document"));
        }
    }
}
