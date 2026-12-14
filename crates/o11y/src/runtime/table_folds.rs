//! Which Tables intake writes through ingest segments: those whose fold an approved Spiral
//! Action recorded in the state database. A recorded fold is never removed, so once found it
//! routes the Table for the process lifetime; its absence is read again after
//! [`FOLD_LOOKUP_REUSE`], so a newly approved fold reaches intake within that window.
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use o11y_model::{DomainError, TableId};
use o11y_state::PostgresSinkDirectory;
use o11y_storage::IngestTable;
use parking_lot::Mutex;
use uuid::Uuid;

/// The same window in which a held ingest Table serves writes before it is resolved again.
const FOLD_LOOKUP_REUSE: Duration = Duration::from_secs(60);
/// Tables without a fold whose lookups are kept; expired ones are dropped beyond this.
const MAX_UNFOLDED_LOOKUPS: usize = 4096;

/// The recorded-fold fact, abstracted so the cache can be tested without PostgreSQL.
pub(super) trait FoldDirectory: Send + Sync {
    fn has_table_fold<'a>(&'a self, table: &'a TableId)
    -> BoxFuture<'a, Result<bool, DomainError>>;
}

impl FoldDirectory for PostgresSinkDirectory {
    fn has_table_fold<'a>(
        &'a self,
        table: &'a TableId,
    ) -> BoxFuture<'a, Result<bool, DomainError>> {
        Box::pin(PostgresSinkDirectory::has_table_fold(self, table))
    }
}

enum Lookup {
    /// One ingest Table per folded Table, kept for the process lifetime: it owns the Table's
    /// segment group commit and held resolution.
    Folded(Arc<IngestTable>),
    Unfolded {
        checked_at: Instant,
    },
}

pub(super) struct TableFolds {
    directory: Arc<dyn FoldDirectory>,
    lookups: Mutex<HashMap<Uuid, Lookup>>,
}

impl TableFolds {
    pub(super) fn new(directory: Arc<dyn FoldDirectory>) -> Self {
        Self {
            directory,
            lookups: Mutex::new(HashMap::new()),
        }
    }

    /// The ingest Table for `table` if its fold is recorded.
    pub(super) async fn ingest_table(
        &self,
        table: &TableId,
    ) -> Result<Option<Arc<IngestTable>>, DomainError> {
        let now = Instant::now();
        match self.lookups.lock().get(&table.0) {
            Some(Lookup::Folded(ingest)) => return Ok(Some(Arc::clone(ingest))),
            Some(Lookup::Unfolded { checked_at })
                if now.saturating_duration_since(*checked_at) < FOLD_LOOKUP_REUSE =>
            {
                return Ok(None);
            }
            _ => {}
        }
        let has_fold = self.directory.has_table_fold(table).await?;
        let mut lookups = self.lookups.lock();
        if let Some(Lookup::Folded(ingest)) = lookups.get(&table.0) {
            return Ok(Some(Arc::clone(ingest)));
        }
        if !has_fold {
            if lookups.len() >= MAX_UNFOLDED_LOOKUPS {
                lookups.retain(|_, lookup| match lookup {
                    Lookup::Folded(_) => true,
                    Lookup::Unfolded { checked_at } => {
                        now.saturating_duration_since(*checked_at) < FOLD_LOOKUP_REUSE
                    }
                });
            }
            lookups.insert(table.0, Lookup::Unfolded { checked_at: now });
            return Ok(None);
        }
        let ingest = Arc::new(IngestTable::new(table.clone()));
        lookups.insert(table.0, Lookup::Folded(Arc::clone(&ingest)));
        Ok(Some(ingest))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    #[derive(Default)]
    struct Directory {
        has_fold: AtomicBool,
        lookups: AtomicUsize,
    }

    impl FoldDirectory for Directory {
        fn has_table_fold<'a>(
            &'a self,
            _: &'a TableId,
        ) -> BoxFuture<'a, Result<bool, DomainError>> {
            self.lookups.fetch_add(1, Ordering::SeqCst);
            let has_fold = self.has_fold.load(Ordering::SeqCst);
            Box::pin(async move { Ok(has_fold) })
        }
    }

    #[tokio::test]
    async fn a_recorded_fold_routes_its_table_through_one_ingest_table() {
        let directory = Arc::new(Directory::default());
        let folds = TableFolds::new(directory.clone());
        let table = TableId(Uuid::new_v4());
        assert!(folds.ingest_table(&table).await.unwrap().is_none());
        // Absence is reused within the window rather than read on every request.
        assert!(folds.ingest_table(&table).await.unwrap().is_none());
        assert_eq!(directory.lookups.load(Ordering::SeqCst), 1);

        directory.has_fold.store(true, Ordering::SeqCst);
        folds.lookups.lock().insert(
            table.0,
            Lookup::Unfolded {
                checked_at: Instant::now() - FOLD_LOOKUP_REUSE,
            },
        );
        let first = folds.ingest_table(&table).await.unwrap().unwrap();
        let second = folds.ingest_table(&table).await.unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.matches(&table, "main"));
        assert_eq!(directory.lookups.load(Ordering::SeqCst), 2);
    }
}
