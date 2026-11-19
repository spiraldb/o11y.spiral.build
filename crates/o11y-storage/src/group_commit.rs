//! Group commit of log segments. The SDK writes one segment of an ingest writer at a time, so
//! requests that arrive while a segment is being written wait and are written together as the
//! next segment, and a write's cost is shared by every request in it.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use arrow_array::RecordBatch;
use opentelemetry::{
    Context,
    trace::{FutureExt as _, SpanContext, TraceContextExt as _},
};
use spiral::Table;
use tokio::sync::oneshot;
use tracing::{Instrument as _, Span};
use tracing_opentelemetry::OpenTelemetrySpanExt as _;

use crate::{IngestBinding, LogWriteSize, MAX_LOG_WRITES, StorageError};

/// A segment write: its outcome, which every request in the segment shares.
pub(crate) type SegmentWrite = Pin<Box<dyn Future<Output = Result<(), StorageError>> + Send>>;

/// Writes one segment of the Table holding the rows of the batches, which share one schema.
pub(crate) type WriteSegment = Box<dyn Fn(Table, Vec<RecordBatch>) -> SegmentWrite + Send + Sync>;

type Done = oneshot::Sender<Result<(), StorageError>>;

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
    binding: IngestBinding,
    table: Table,
    batch: RecordBatch,
    size: LogWriteSize,
    done: Done,
    selected: oneshot::Sender<()>,
    parent: SpanContext,
}

/// Requests written together: the oldest waiting ones of one binding, Table version and schema,
/// within the limits of one write. The binding carries the authority the write uses, so a
/// request's rows are written only with a Table its own binding resolved.
struct Group {
    binding: IngestBinding,
    table: Table,
    batches: Vec<RecordBatch>,
    done: Vec<Done>,
    parents: Vec<SpanContext>,
}

impl GroupCommit {
    pub(crate) fn new(write: WriteSegment) -> Self {
        Self {
            queue: Mutex::default(),
            write,
        }
    }

    /// Store `batch`, a request's rows of `table` of `size`, which `binding` resolved, in the
    /// next segment, and return that segment's outcome. A request dropped before its group is
    /// written is not written, and a write whose requests have all been dropped is cancelled.
    pub(crate) async fn write(
        self: &Arc<Self>,
        binding: IngestBinding,
        table: Table,
        batch: RecordBatch,
        size: LogWriteSize,
    ) -> Result<(), StorageError> {
        let parent = if Context::is_current_telemetry_suppressed() {
            SpanContext::NONE
        } else {
            Span::current().context().span().span_context().clone()
        };
        let queued = tracing::info_span!(target: "o11y::self_trace", "o11y.logs.group_queue");
        let (selected, selection) = oneshot::channel();
        let (done, outcome) = oneshot::channel();
        let start_writing = {
            let mut queue = self.lock();
            queue.waiting.push_back(Waiting {
                binding,
                table,
                batch,
                size,
                done,
                selected,
                parent,
            });
            !std::mem::replace(&mut queue.is_writing, true)
        };
        if start_writing {
            tokio::spawn(Arc::clone(self).write_groups());
        }
        let _ = selection.instrument(queued).await;
        // No outcome arrives only when the writing task ended before writing this request.
        outcome.await.unwrap_or(Err(StorageError::Unavailable))
    }

    /// Write groups until nothing waits. A group whose requests have all gone away, as when
    /// their deadlines pass, stops writing, so a stalled write holds the queue no longer than
    /// its requests wait for it.
    async fn write_groups(self: Arc<Self>) {
        let mut writing = Writing {
            groups: &self,
            is_done: false,
        };
        while let Some(mut group) = self.next_group() {
            let context = group.parents.first().map_or_else(
                || Context::new().with_telemetry_suppressed(),
                |parent| Context::new().with_remote_span_context(parent.clone()),
            );
            let write = {
                let _guard = context.clone().attach();
                let span = tracing::info_span!(target: "o11y::self_trace", parent: None,
                    "o11y.logs.segment_ingest", group.request_count = group.batches.len() as i64);
                let _ = span.set_parent(context.clone());
                for parent in group.parents.iter().skip(1) {
                    span.add_link(parent.clone());
                }
                (self.write)(group.table, group.batches)
                    .instrument(span)
                    .with_context(context.clone())
            };
            let outcome = tokio::select! {
                outcome = write => outcome,
                () = abandoned(&mut group.done) => continue,
            };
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
        let _ = first.selected.send(());
        let mut size = first.size;
        let mut group = Group {
            binding: first.binding,
            table: first.table,
            batches: vec![first.batch],
            done: vec![first.done],
            parents: first
                .parent
                .is_valid()
                .then_some(first.parent)
                .into_iter()
                .collect(),
        };
        while group.batches.len() < MAX_LOG_WRITES {
            let Some(next) = queue.waiting.front() else {
                break;
            };
            let joins = next.binding == group.binding
                && next.table.identity() == group.table.identity()
                && next.batch.schema() == group.batches[0].schema();
            if !joins {
                break;
            }
            let Ok(total) = size.checked_add(next.size) else {
                break;
            };
            size = total;
            let next = queue.waiting.pop_front().expect("a request waits");
            let _ = next.selected.send(());
            if next.parent.is_valid() {
                group.parents.push(next.parent);
            }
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

/// Wait until every request of a group has gone away.
async fn abandoned(done: &mut [Done]) {
    for done in done {
        done.closed().await;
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
    use o11y_model::{ClientId, InstallationScope, OrgId};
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
                    let _probe =
                        tracing::info_span!(target: "o11y::self_trace", "test.group_downstream");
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

    fn binding(installation: &str) -> IngestBinding {
        IngestBinding {
            installation: InstallationScope {
                organization_id: OrgId::from("org_test"),
                installation_id: ClientId::from(installation),
            },
            project_id: "project".into(),
            branch: "main".into(),
            path: "telemetry.logs".into(),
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

    /// Start a request of `rows` rows of `version`, resolved by `binding`, and let it reach the
    /// queue.
    async fn send(
        groups: &Arc<GroupCommit>,
        binding: &IngestBinding,
        version: Uuid,
        rows: usize,
    ) -> JoinHandle<Result<(), StorageError>> {
        let groups = Arc::clone(groups);
        let column: ArrayRef = Arc::new(Int32Array::from(vec![0; rows]));
        let batch = RecordBatch::try_from_iter([("value", column)]).unwrap();
        let size = LogWriteSize {
            rows,
            ..LogWriteSize::default()
        };
        let (binding, table) = (binding.clone(), table(version));
        let request = tokio::spawn(
            async move { groups.write(binding, table, batch, size).await }
                .in_current_span()
                .with_context(Context::current()),
        );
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
        let (sink, version) = (binding("inst_a"), Uuid::now_v7());
        let first = send(&groups, &sink, version, 1).await;
        let mut waiting = Vec::new();
        for rows in 2..=4 {
            waiting.push(send(&groups, &sink, version, rows).await);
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
        let sink = binding("inst_a");
        let (version, next_version) = (Uuid::now_v7(), Uuid::now_v7());
        let mut requests = vec![send(&groups, &sink, version, 1).await];
        // 6,000 rows each: two pass the 10,000 rows of one write.
        for _ in 0..2 {
            requests.push(send(&groups, &sink, version, 6_000).await);
        }
        requests.push(send(&groups, &sink, next_version, 2).await);
        for _ in 0..MAX_LOG_WRITES {
            requests.push(send(&groups, &sink, next_version, 1).await);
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
    async fn a_segment_holds_the_requests_of_one_binding() {
        let (groups, segments) = Segments::group_commit();
        let (a, b, version) = (binding("inst_a"), binding("inst_b"), Uuid::now_v7());
        let mut requests = vec![send(&groups, &a, version, 1).await];
        for (sink, rows) in [(&a, 2), (&b, 3), (&a, 4)] {
            requests.push(send(&groups, sink, version, rows).await);
        }

        segments.open();
        for request in requests {
            assert_eq!(request.await.unwrap(), Ok(()));
        }
        assert_eq!(segments.written(), vec![vec![1], vec![2], vec![3], vec![4]]);
    }

    #[tokio::test]
    async fn a_failed_write_fails_every_request_in_its_segment() {
        let (groups, segments) = Segments::failing_after(Some((1, StorageError::Ambiguous)));
        let (sink, version) = (binding("inst_a"), Uuid::now_v7());
        let first = send(&groups, &sink, version, 1).await;
        let second = send(&groups, &sink, version, 2).await;
        let third = send(&groups, &sink, version, 3).await;

        segments.open();
        assert_eq!(first.await.unwrap(), Ok(()));
        assert_eq!(second.await.unwrap(), Err(StorageError::Ambiguous));
        assert_eq!(third.await.unwrap(), Err(StorageError::Ambiguous));
        assert_eq!(segments.written(), vec![vec![1], vec![2, 3]]);
    }

    #[tokio::test]
    async fn a_request_dropped_while_waiting_is_not_written() {
        let (groups, segments) = Segments::group_commit();
        let (sink, version) = (binding("inst_a"), Uuid::now_v7());
        let first = send(&groups, &sink, version, 1).await;
        let dropped = send(&groups, &sink, version, 2).await;
        let kept = send(&groups, &sink, version, 3).await;
        dropped.abort();
        assert!(dropped.await.unwrap_err().is_cancelled());

        segments.open();
        assert_eq!(first.await.unwrap(), Ok(()));
        assert_eq!(kept.await.unwrap(), Ok(()));
        assert_eq!(segments.written(), vec![vec![1], vec![3]]);
    }

    #[tokio::test]
    async fn a_write_whose_requests_all_went_away_stops_and_frees_the_queue() {
        let (groups, segments) = Segments::group_commit();
        let (sink, version) = (binding("inst_a"), Uuid::now_v7());
        let stalled = send(&groups, &sink, version, 1).await;
        let next = send(&groups, &sink, version, 2).await;
        stalled.abort();
        assert!(stalled.await.unwrap_err().is_cancelled());
        settle().await;

        segments.open();
        assert_eq!(next.await.unwrap(), Ok(()));
        assert_eq!(segments.written(), vec![vec![2]]);
    }

    #[tokio::test]
    async fn a_request_after_the_queue_empties_starts_another_writer() {
        let (groups, segments) = Segments::group_commit();
        let (sink, version) = (binding("inst_a"), Uuid::now_v7());
        segments.open();
        let first = send(&groups, &sink, version, 1).await;
        assert_eq!(first.await.unwrap(), Ok(()));
        let second = send(&groups, &sink, version, 2).await;
        assert_eq!(second.await.unwrap(), Ok(()));
        assert_eq!(segments.written(), vec![vec![1], vec![2]]);
    }
    #[tokio::test]
    async fn diagnostic_spans_separate_queueing_and_one_linked_write_and_suppress_background_work()
    {
        use opentelemetry::trace::{SpanId, TraceFlags, TraceId, TraceState};
        use opentelemetry_sdk::{
            error::OTelSdkResult,
            trace::{Sampler, SdkTracerProvider, SpanData, SpanExporter},
        };
        #[derive(Debug, Clone, Default)]
        struct Capture(Arc<Mutex<Vec<SpanData>>>);
        impl SpanExporter for Capture {
            async fn export(&self, batch: Vec<SpanData>) -> OTelSdkResult {
                self.0
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .extend(batch.into_iter().filter(|span| {
                        (1..=4)
                            .any(|id| span.span_context.trace_id() == TraceId::from_bytes([id; 16]))
                            || span.name == "test.group_downstream"
                    }));
                Ok(())
            }
        }
        let capture = Capture::default();
        let provider = SdkTracerProvider::builder()
            .with_sampler(Sampler::AlwaysOn)
            .with_simple_exporter(capture.clone())
            .build();
        tracing::subscriber::set_global_default(o11y_telemetry::self_trace::subscriber(&provider))
            .unwrap();
        // Enable this callsite before using it under a suppressed worker context.
        let probe = tracing::info_span!(target: "o11y::self_trace", "test.group_downstream");
        drop(probe);
        let roots: Vec<_> = (1..=4)
            .map(|id| {
                let span =
                    tracing::info_span!(target: "o11y::self_trace", parent: None, "test.request");
                let context = Context::new().with_remote_span_context(SpanContext::new(
                    TraceId::from_bytes([id; 16]),
                    SpanId::from_bytes([id; 8]),
                    TraceFlags::default(),
                    true,
                    TraceState::from_key_value([("vendor", "fixture")]).unwrap(),
                ));
                span.set_parent(context).unwrap();
                span
            })
            .collect();
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .respond_with(wiremock::ResponseTemplate::new(404))
            .mount(&server)
            .await;
        let http = o11y_telemetry::self_trace::http(spiral::http::default_http_client().unwrap());
        let client = Client::builder()
            .api_url(server.uri())
            .scandal_url(server.uri())
            .bearer_token("local-fixture")
            .http_client(http)
            .build()
            .unwrap();
        let project = client.project("project").unwrap();
        let _ = project.branch("main").instrument(roots[0].clone()).await;
        let _ = project
            .branch("main")
            .with_context(roots[0].context().with_telemetry_suppressed())
            .instrument(roots[0].clone())
            .await;
        let requests = server.received_requests().await.unwrap();
        assert_eq!(requests.len(), 2);
        assert!(
            requests[0].headers["traceparent"]
                .to_str()
                .unwrap()
                .starts_with("00-01010101010101010101010101010101-")
        );
        assert_eq!(requests[0].headers["tracestate"], "vendor=fixture");
        assert!(!requests[0].headers.contains_key("baggage"));
        assert!(!requests[1].headers.contains_key("traceparent"));
        assert!(!requests[1].headers.contains_key("tracestate"));
        let (groups, segments) = Segments::group_commit();
        let (sink, version) = (binding("inst_a"), Uuid::now_v7());
        let first = send(&groups, &sink, version, 1)
            .instrument(roots[0].clone())
            .await;
        let second = send(&groups, &sink, version, 2)
            .instrument(roots[1].clone())
            .await;
        let third = send(&groups, &sink, version, 3)
            .instrument(roots[2].clone())
            .await;
        assert_eq!(
            capture
                .0
                .lock()
                .unwrap()
                .iter()
                .filter(|s| s.name == "o11y.logs.group_queue")
                .count(),
            1
        );
        segments.opened.add_permits(1);
        assert_eq!(first.await.unwrap(), Ok(()));
        settle().await;
        let spans = capture.0.lock().unwrap().clone();
        assert_eq!(
            spans
                .iter()
                .filter(|s| s.name == "o11y.logs.group_queue")
                .count(),
            3
        );
        assert_eq!(
            spans
                .iter()
                .filter(|s| s.name == "o11y.logs.segment_ingest")
                .count(),
            1
        );
        assert!(
            !second.is_finished() && !third.is_finished(),
            "selection does not acknowledge publication"
        );
        segments.opened.add_permits(1);
        assert_eq!(second.await.unwrap(), Ok(()));
        assert_eq!(third.await.unwrap(), Ok(()));
        let spans = capture.0.lock().unwrap().clone();
        let group = spans
            .iter()
            .find(|s| {
                s.name == "o11y.logs.segment_ingest"
                    && s.span_context.trace_id() == TraceId::from_bytes([2; 16])
            })
            .unwrap();
        assert_eq!(
            group.parent_span_id,
            roots[1].context().span().span_context().span_id()
        );
        assert_eq!(group.links.links.len(), 1);
        assert_eq!(
            group.links.links[0].span_context,
            roots[2].context().span().span_context().clone()
        );
        assert!(
            group
                .attributes
                .iter()
                .any(|a| a.key.as_str() == "group.request_count"
                    && a.value == opentelemetry::Value::I64(2))
        );
        assert_eq!(
            spans
                .iter()
                .filter(|s| s.name == "o11y.logs.segment_ingest")
                .count(),
            2
        );
        let before = spans.len();
        let hidden = send(&groups, &sink, version, 4)
            .with_context(roots[3].context().with_telemetry_suppressed())
            .await;
        segments.opened.add_permits(1);
        assert_eq!(hidden.await.unwrap(), Ok(()));
        assert_eq!(
            capture.0.lock().unwrap().len(),
            before,
            "suppression reaches spawned work after await"
        );
        assert_eq!(segments.written(), vec![vec![1], vec![2, 3], vec![4]]);
    }
}
