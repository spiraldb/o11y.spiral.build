//! Group commit of log segments. The SDK writes one segment of an ingest writer at a time, so
//! requests that arrive while a segment is being written wait and are written together as the
//! next segment, and a write's cost is shared by every request in it.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use arrow_array::RecordBatch;
use spiral::Table;
use tokio::sync::oneshot;

use crate::{LogWriteSize, MAX_LOG_WRITES, StorageError};

/// A segment write: its outcome, which every request in the segment shares.
pub(crate) type SegmentWrite = Pin<Box<dyn Future<Output = Result<(), StorageError>> + Send>>;

/// Writes one segment of the Table holding the rows of the batches, which share one schema.
pub(crate) type WriteSegment = Box<dyn Fn(Table, Vec<RecordBatch>) -> SegmentWrite + Send + Sync>;

/// Requests waiting for a segment, written one group at a time by a task that runs while any
/// request waits.
pub(crate) struct GroupCommit {
    queue: Mutex<Queue>,
    write: WriteSegment,
}

#[derive(Default)]
struct Queue {
    waiting: VecDeque<Waiting>,
    /// Whether a task is writing groups. It stops when nothing waits.
    is_writing: bool,
}

struct Waiting {
    table: Table,
    batch: RecordBatch,
    size: LogWriteSize,
    done: oneshot::Sender<Result<(), StorageError>>,
}

/// Requests written together: the oldest waiting ones for one Table version and schema, within
/// the limits of one write.
struct Group {
    table: Table,
    batches: Vec<RecordBatch>,
    done: Vec<oneshot::Sender<Result<(), StorageError>>>,
}

impl GroupCommit {
    pub(crate) fn new(write: WriteSegment) -> Self {
        Self {
            queue: Mutex::default(),
            write,
        }
    }

    /// Store `batch`, a request's rows of `table` of `size`, in the next segment, and return
    /// that segment's outcome. A request dropped before its group is written is not written.
    pub(crate) async fn write(
        self: &Arc<Self>,
        table: Table,
        batch: RecordBatch,
        size: LogWriteSize,
    ) -> Result<(), StorageError> {
        let (done, outcome) = oneshot::channel();
        let start_writing = {
            let mut queue = self.lock();
            queue.waiting.push_back(Waiting {
                table,
                batch,
                size,
                done,
            });
            !std::mem::replace(&mut queue.is_writing, true)
        };
        if start_writing {
            tokio::spawn(Arc::clone(self).write_groups());
        }
        // No outcome arrives only when the writing task ended before writing this request.
        outcome.await.unwrap_or(Err(StorageError::Unavailable))
    }

    /// Write groups until nothing waits.
    async fn write_groups(self: Arc<Self>) {
        let mut writing = Writing {
            groups: &self,
            is_done: false,
        };
        while let Some(group) = self.next_group() {
            let outcome = (self.write)(group.table, group.batches).await;
            for done in group.done {
                let _ = done.send(outcome);
            }
        }
        writing.is_done = true;
    }

    /// The next group to write, or `None` once nothing waits, after which a new request starts
    /// another task.
    fn next_group(&self) -> Option<Group> {
        let mut queue = self.lock();
        queue.waiting.retain(|waiting| !waiting.done.is_closed());
        let Some(first) = queue.waiting.pop_front() else {
            queue.is_writing = false;
            return None;
        };
        let mut size = first.size;
        let mut group = Group {
            table: first.table,
            batches: vec![first.batch],
            done: vec![first.done],
        };
        while group.batches.len() < MAX_LOG_WRITES {
            let Some(next) = queue.waiting.front() else {
                break;
            };
            let joins = next.table.identity() == group.table.identity()
                && next.batch.schema() == group.batches[0].schema();
            if !joins {
                break;
            }
            let Ok(total) = size.checked_add(next.size) else {
                break;
            };
            size = total;
            let next = queue.waiting.pop_front().expect("a request waits");
            group.batches.push(next.batch);
            group.done.push(next.done);
        }
        Some(group)
    }

    /// The queue holds no invariant a panic could break, so a poisoned lock is still usable.
    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// The writing task. If it ends before nothing waits, from a panic or a dropped runtime, the
/// requests still waiting fail, and the next request starts another task.
struct Writing<'a> {
    groups: &'a GroupCommit,
    is_done: bool,
}

impl Drop for Writing<'_> {
    fn drop(&mut self) {
        if self.is_done {
            return;
        }
        let mut queue = self.groups.lock();
        queue.is_writing = false;
        for waiting in queue.waiting.drain(..) {
            let _ = waiting.done.send(Err(StorageError::Unavailable));
        }
    }
}

#[cfg(test)]
mod tests {
    use arrow_array::{ArrayRef, Int32Array};
    use spiral::Client;
    use tokio::sync::Semaphore;
    use tokio::task::JoinHandle;
    use uuid::Uuid;

    use super::*;

    /// A segment writer that records each segment's row counts. Writes wait until the test
    /// opens it, so requests queue behind the first.
    struct Segments {
        written: Mutex<Vec<Vec<usize>>>,
        opened: Semaphore,
        /// The writes after this many fail with this error.
        fail_after: Option<(usize, StorageError)>,
    }

    impl Segments {
        fn group_commit() -> (Arc<GroupCommit>, Arc<Self>) {
            Self::failing_after(None)
        }

        fn failing_after(
            fail_after: Option<(usize, StorageError)>,
        ) -> (Arc<GroupCommit>, Arc<Self>) {
            let segments = Arc::new(Self {
                written: Mutex::default(),
                opened: Semaphore::new(0),
                fail_after,
            });
            let writer = Arc::clone(&segments);
            let write: WriteSegment = Box::new(move |_, batches| {
                let writer = Arc::clone(&writer);
                Box::pin(async move {
                    writer.opened.acquire().await.unwrap().forget();
                    let mut written = writer.written.lock().unwrap();
                    written.push(batches.iter().map(RecordBatch::num_rows).collect());
                    match writer.fail_after {
                        Some((succeeded, error)) if written.len() > succeeded => Err(error),
                        _ => Ok(()),
                    }
                })
            });
            (Arc::new(GroupCommit::new(write)), segments)
        }

        fn open(&self) {
            self.opened.add_permits(1_000);
        }

        fn written(&self) -> Vec<Vec<usize>> {
            self.written.lock().unwrap().clone()
        }
    }

    fn table(version: Uuid) -> Table {
        Client::builder()
            .api_url("https://api.example")
            .scandal_url("https://scandal.example")
            .build()
            .unwrap()
            .table_by_id(Uuid::nil(), version)
    }

    fn rows(rows: usize) -> RecordBatch {
        let column: ArrayRef = Arc::new(Int32Array::from(vec![0; rows]));
        RecordBatch::try_from_iter([("value", column)]).unwrap()
    }

    fn size(rows: usize) -> LogWriteSize {
        LogWriteSize {
            rows,
            ..LogWriteSize::default()
        }
    }

    /// Start a request and let it reach the queue.
    async fn send(
        groups: &Arc<GroupCommit>,
        table: Table,
        batch: RecordBatch,
        size: LogWriteSize,
    ) -> JoinHandle<Result<(), StorageError>> {
        let groups = Arc::clone(groups);
        let request = tokio::spawn(async move { groups.write(table, batch, size).await });
        settle().await;
        request
    }

    /// Let every task the test's single-threaded runtime can run reach its next wait.
    async fn settle() {
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn requests_that_arrive_during_a_write_share_the_next_segment() {
        let (groups, segments) = Segments::group_commit();
        let version = Uuid::now_v7();
        let first = send(&groups, table(version), rows(1), size(1)).await;
        let mut waiting = Vec::new();
        for n in 2..=4 {
            waiting.push(send(&groups, table(version), rows(n), size(n)).await);
        }

        segments.open();
        assert_eq!(first.await.unwrap(), Ok(()));
        for request in waiting {
            assert_eq!(request.await.unwrap(), Ok(()));
        }
        assert_eq!(segments.written(), vec![vec![1], vec![2, 3, 4]]);
    }

    #[tokio::test]
    async fn a_segment_holds_one_table_version_within_one_writes_limits() {
        let (groups, segments) = Segments::group_commit();
        let (version, next_version) = (Uuid::now_v7(), Uuid::now_v7());
        let mut requests = vec![send(&groups, table(version), rows(1), size(1)).await];
        // 6,000 rows each: two pass the 10,000 rows of one write.
        for _ in 0..2 {
            requests.push(send(&groups, table(version), rows(6_000), size(6_000)).await);
        }
        requests.push(send(&groups, table(next_version), rows(2), size(2)).await);
        for _ in 0..MAX_LOG_WRITES {
            requests.push(send(&groups, table(next_version), rows(1), size(1)).await);
        }

        segments.open();
        for request in requests {
            assert_eq!(request.await.unwrap(), Ok(()));
        }
        let written = segments.written();
        let lengths: Vec<_> = written.iter().map(Vec::len).collect();
        assert_eq!(lengths, vec![1, 1, 1, MAX_LOG_WRITES, 1]);
        assert_eq!(written[1], vec![6_000]);
        assert_eq!(written[3][0], 2, "a new version starts a segment");
    }

    #[tokio::test]
    async fn a_failed_write_fails_every_request_in_its_segment() {
        let (groups, segments) = Segments::failing_after(Some((1, StorageError::Ambiguous)));
        let version = Uuid::now_v7();
        let first = send(&groups, table(version), rows(1), size(1)).await;
        let second = send(&groups, table(version), rows(2), size(2)).await;
        let third = send(&groups, table(version), rows(3), size(3)).await;

        segments.open();
        assert_eq!(first.await.unwrap(), Ok(()));
        assert_eq!(second.await.unwrap(), Err(StorageError::Ambiguous));
        assert_eq!(third.await.unwrap(), Err(StorageError::Ambiguous));
        assert_eq!(segments.written(), vec![vec![1], vec![2, 3]]);
    }

    #[tokio::test]
    async fn a_request_dropped_while_waiting_is_not_written() {
        let (groups, segments) = Segments::group_commit();
        let version = Uuid::now_v7();
        let first = send(&groups, table(version), rows(1), size(1)).await;
        let dropped = send(&groups, table(version), rows(2), size(2)).await;
        let kept = send(&groups, table(version), rows(3), size(3)).await;
        dropped.abort();
        assert!(dropped.await.unwrap_err().is_cancelled());

        segments.open();
        assert_eq!(first.await.unwrap(), Ok(()));
        assert_eq!(kept.await.unwrap(), Ok(()));
        assert_eq!(segments.written(), vec![vec![1], vec![3]]);
    }

    #[tokio::test]
    async fn a_request_after_the_queue_empties_starts_another_writer() {
        let (groups, segments) = Segments::group_commit();
        let version = Uuid::now_v7();
        segments.open();
        let first = send(&groups, table(version), rows(1), size(1)).await;
        assert_eq!(first.await.unwrap(), Ok(()));
        let second = send(&groups, table(version), rows(2), size(2)).await;
        assert_eq!(second.await.unwrap(), Ok(()));
        assert_eq!(segments.written(), vec![vec![1], vec![2]]);
    }
}
