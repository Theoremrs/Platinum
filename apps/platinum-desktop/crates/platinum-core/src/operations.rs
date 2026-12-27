//! The journal of owner operations whose answer has not arrived.
//!
//! An operation id is a UUID chosen before the first attempt and kept, with the
//! exact body sent, until the owner answers. Asking for the same thing again,
//! even after a crash, replays that operation instead of starting a second one.

use crate::profile_file::{QuarantinedFile, load_or_quarantine};
use crate::settings::atomic_write;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingOperation {
    pub operation_id: String,
    pub body: Value,
}

#[derive(Debug, Default)]
pub struct OperationJournal {
    path: Option<PathBuf>,
    quarantined: Option<QuarantinedFile>,
    pending: BTreeMap<String, PendingOperation>,
}

impl OperationJournal {
    pub fn open(path: impl AsRef<Path>) -> Self {
        let path = path.as_ref().to_path_buf();
        let (pending, quarantined) = load_or_quarantine(&path);
        Self {
            path: Some(path),
            quarantined,
            pending,
        }
    }

    pub fn quarantined(&self) -> Option<&QuarantinedFile> {
        self.quarantined.as_ref()
    }

    /// The operation for `intent`: the unanswered one if there is one, otherwise a
    /// new one saved to disk before it is returned. `body` receives the new id.
    pub fn begin(
        &mut self,
        intent: &str,
        operation_id: String,
        body: impl FnOnce(&str) -> Value,
    ) -> io::Result<PendingOperation> {
        if let Some(pending) = self.pending.get(intent) {
            return Ok(pending.clone());
        }
        let pending = PendingOperation {
            body: body(&operation_id),
            operation_id,
        };
        self.pending.insert(intent.to_string(), pending.clone());
        if let Err(err) = self.flush() {
            self.pending.remove(intent);
            return Err(err);
        }
        Ok(pending)
    }

    /// The owner answered: the next request for `intent` is a new operation.
    pub fn settle(&mut self, intent: &str) -> io::Result<()> {
        if self.pending.remove(intent).is_some() {
            self.flush()?;
        }
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(&self.pending).map_err(io::Error::other)?;
        atomic_write(path, &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn an_unanswered_operation_is_replayed_after_reopening() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("memory_ops.json");
        let body = |id: &str| json!({ "operationId": id, "command": "pause" });
        let first = OperationJournal::open(&path)
            .begin("pause:s1", "id-1".into(), body)
            .expect("saved");

        let mut reopened = OperationJournal::open(&path);
        let again = reopened
            .begin("pause:s1", "id-2".into(), body)
            .expect("replayed");
        assert_eq!(again, first);

        reopened.settle("pause:s1").expect("settled");
        let next = reopened
            .begin("pause:s1", "id-3".into(), body)
            .expect("new");
        assert_eq!(next.operation_id, "id-3");
    }
}
