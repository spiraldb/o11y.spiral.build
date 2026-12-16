//! The columns every signal row carries about where and how it was written.
use std::iter::repeat_n;
use std::sync::Arc;

use arrow_array::{ArrayRef, StringArray, UInt64Array};
use o11y_model::{ProcessingRevision, Signal, SinkSnapshot};

use crate::StorageError;

/// A row's sink, sink revision and projection revisions: `sink_id`, `sink_revision`,
/// `schema_revision` and `processor_revision`, in that column order.
pub(crate) struct Provenance {
    sink_id: String,
    /// Null for a Project sink, which has no revisioned record of its own.
    sink_revision: Option<u64>,
    processing: ProcessingRevision,
}

impl Provenance {
    /// An app sink's rows: its ID and revision, and `signal`'s processing in this snapshot.
    pub(crate) fn of(snapshot: &SinkSnapshot, signal: &Signal) -> Result<Self, StorageError> {
        snapshot.validate().map_err(|_| StorageError::Invalid)?;
        let destination = snapshot
            .destinations
            .iter()
            .find(|destination| destination.signal == *signal)
            .ok_or(StorageError::Invalid)?;
        Ok(Self {
            sink_id: snapshot.reference.id.to_string(),
            sink_revision: Some(snapshot.reference.revision.0.0),
            processing: destination.processing.clone(),
        })
    }

    /// A Project sink's rows, which carry the Project ID as their sink.
    pub(crate) fn project_sink(project_id: &str, processing: ProcessingRevision) -> Self {
        Self {
            sink_id: project_id.to_owned(),
            sink_revision: None,
            processing,
        }
    }

    /// The four provenance columns for `rows` rows.
    pub(crate) fn columns(&self, rows: usize) -> [ArrayRef; 4] {
        let schema = self.processing.schema.to_string();
        let processor = self.processing.processor.to_string();
        [
            Arc::new(StringArray::from_iter_values(repeat_n(
                self.sink_id.as_str(),
                rows,
            ))),
            Arc::new(UInt64Array::from_iter(repeat_n(self.sink_revision, rows))),
            Arc::new(StringArray::from_iter_values(repeat_n(
                schema.as_str(),
                rows,
            ))),
            Arc::new(StringArray::from_iter_values(repeat_n(
                processor.as_str(),
                rows,
            ))),
        ]
    }
}
