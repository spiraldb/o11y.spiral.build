//! Opt-in public SDK mechanics qualification in an explicitly owned disposable fixture.
//! No provisioning: reuse the shared spans binding only after its owner releases writes.
//! Reads use explicit renewable installation authority for this fixture proof only; this
//! does NOT qualify delegated-user authorization or change interactive app credentials.
use std::env;
use std::fs;
use std::process::exit;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use o11y_model::{
    ClientId, ContractVersion, InstallationScope, OrgId, ProcessingRevision, Signal,
    SignalDestination, SinkId, SinkReference, SinkRevision, SinkSnapshot, TableId,
};
use o11y_storage::{
    SearchTracesRequest, SpiralTracesSearcher, SpiralTracesWriter, TraceSearchLimit,
    TraceSelection, traces_schema,
};
use o11y_telemetry::{
    Traces,
    otlp::{
        collector::trace::v1::ExportTraceServiceRequest,
        common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
        resource::v1::Resource,
        trace::v1::{
            ResourceSpans, ScopeSpans, Span, Status,
            span::{Event, Link},
        },
    },
};
use prost::Message;
use reqwest::Url;
use serde::Deserialize;
use spiral::auth::{CredentialChain, PrivateKeyCredentials, PrivateKeyJwtProvider, TokenSource};
use spiral::http::default_http_client;
use spiral::{Client, ScanOptions};
use tokio::time::timeout;
use uuid::Uuid;

const SERVICE: &str = "o11y-trace-storage-proof";
const NOISE_SPANS: usize = 128;
#[derive(Deserialize)]
struct Fixture {
    version: u32,
    run_id: String,
    organization_id: String,
    api_url: String,
    auth_url: String,
    sink_id: Uuid,
    resources: Resources,
    provisioned: bool,
}
#[derive(Deserialize)]
struct Resources {
    project_id: String,
    application_id: String,
    installation_id: String,
}
fn client(fixture: &Fixture, key: &str, scandal: &str) -> Result<Client, &'static str> {
    let auth: Url = fixture
        .auth_url
        .parse()
        .map_err(|_| "invalid auth endpoint")?;
    let credentials =
        PrivateKeyCredentials::from_jwk(fixture.resources.application_id.clone(), key)
            .map_err(|_| "invalid app key")?;
    let provider = PrivateKeyJwtProvider::new(
        default_http_client().map_err(|_| "HTTP client setup failed")?,
        &auth,
    )
    .map_err(|_| "app provider setup failed")?
    .with_credentials(credentials);
    let source: TokenSource = CredentialChain::new(vec![provider.into()]).into();
    Client::builder()
        .api_url(&fixture.api_url)
        .auth_url(&fixture.auth_url)
        .scandal_url(scandal)
        .trusted_issuer(&fixture.resources.installation_id, source)
        .build()
        .map_err(|_| "installation client setup failed")
}
fn export(spans: Vec<Span>) -> Result<Traces, &'static str> {
    let message = ExportTraceServiceRequest {
        resource_spans: vec![ResourceSpans {
            resource: Some(Resource {
                attributes: vec![KeyValue {
                    key: "service.name".into(),
                    value: Some(AnyValue {
                        value: Some(Value::StringValue(SERVICE.into())),
                    }),
                    key_strindex: 0,
                }],
                ..Default::default()
            }),
            scope_spans: vec![ScopeSpans {
                scope: Some(InstrumentationScope {
                    name: "o11y-traces-qualification".into(),
                    version: "v1".into(),
                    ..Default::default()
                }),
                spans,
                schema_url: "scope-schema".into(),
            }],
            schema_url: "resource-schema".into(),
        }],
    };
    Traces::decode(message.encode_to_vec()).map_err(|_| "official export encoding failed")
}
fn query(selection: TraceSelection, max_spans: usize) -> SearchTracesRequest {
    SearchTracesRequest {
        selection,
        max_spans,
        max_response_bytes: 4 * 1024 * 1024,
        deadline: Instant::now() + Duration::from_secs(20),
    }
}
async fn qualify() -> Result<(), &'static str> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    if args.len() != 7 {
        return Err(
            "usage: qualify_traces OWNED_FIXTURE_MANIFEST PRIVATE_APP_JWK REMOTE_SCANDAL_URL SPANS_PATH SINK_REVISION SCHEMA_UUID PROCESSOR_UUID",
        );
    }
    let fixture: Fixture =
        serde_json::from_slice(&fs::read(&args[0]).map_err(|_| "fixture file unavailable")?)
            .map_err(|_| "invalid fixture manifest")?;
    if fixture.version != 1
        || !fixture.provisioned
        || !fixture.resources.project_id.starts_with("o11y-fixture-")
        || fixture.run_id.len() != 32
    {
        return Err("not an explicitly provisioned fixture Project");
    }
    let revision = args[4]
        .parse::<u64>()
        .map_err(|_| "invalid configured sink revision")?;
    if revision == 0 {
        return Err("configured revision must be positive");
    }
    let schema = Uuid::parse_str(&args[5]).map_err(|_| "invalid configured schema UUID")?;
    let processor = Uuid::parse_str(&args[6]).map_err(|_| "invalid configured processor UUID")?;
    let key = fs::read_to_string(&args[1]).map_err(|_| "app key file unavailable")?;
    let writer_client = client(&fixture, &key, &args[2])?;
    let project = writer_client
        .project(&fixture.resources.project_id)
        .map_err(|_| "fixture Project ID invalid")?;
    let table = project
        .table("main", &args[3])
        .await
        .map_err(|_| "existing spans binding unavailable")?;
    let scan = table
        .scan(ScanOptions {
            limit: Some(1),
            ..Default::default()
        })
        .await
        .map_err(|_| "existing spans schema unavailable")?;
    if scan.schema().fields() != traces_schema().fields() {
        return Err("existing binding is not the fixed spans schema");
    }
    let table_id = TableId(table.identity().resource_id);
    println!(
        "owned Project={} branch=main spansTable={} path={}",
        fixture.resources.project_id, table_id, args[3]
    );
    let installation = InstallationScope {
        organization_id: OrgId::from(fixture.organization_id.clone()),
        installation_id: ClientId::from(fixture.resources.installation_id.clone()),
    };
    let snapshot = SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(fixture.sink_id),
            revision: SinkRevision(revision.into()),
        },
        installation: installation.clone(),
        destinations: vec![SignalDestination {
            signal: Signal::Traces,
            table_id: table_id.clone(),
            processing: ProcessingRevision { schema, processor },
        }],
        allowed_producer_ids: vec![],
    };
    let writer = SpiralTracesWriter::new(
        project,
        "main".into(),
        args[3].clone(),
        installation.clone(),
        table_id.clone(),
    )
    .map_err(|_| "resolved spans target invalid")?;
    let start = u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_err(|_| "clock unavailable")?
            .as_nanos(),
    )
    .map_err(|_| "clock out of range")?;
    let trace_id = *Uuid::new_v4().as_bytes();
    let root = Span {
        trace_id: trace_id.to_vec(),
        span_id: vec![1; 8],
        name: format!("{}-root", fixture.run_id),
        start_time_unix_nano: start,
        end_time_unix_nano: start + 1_000_000,
        status: Some(Status {
            code: 1,
            message: String::new(),
        }),
        ..Default::default()
    };
    let mut first = (0..NOISE_SPANS)
        .map(|index| Span {
            trace_id: Uuid::new_v4().as_bytes().to_vec(),
            span_id: (index as u64 + 1).to_be_bytes().to_vec(),
            name: "noise".into(),
            start_time_unix_nano: start,
            end_time_unix_nano: start + 100,
            ..Default::default()
        })
        .collect::<Vec<_>>();
    first.push(root.clone());
    writer
        .publish(&snapshot, &export(first)?)
        .await
        .map_err(|_| "noise/root publication failed or ambiguous")?;
    // Separate renewable client/HTTP pool: no in-memory write handle or cached branch reuse.
    let reader_client = client(&fixture, &key, &args[2])?;
    let reader_project = reader_client
        .project(&fixture.resources.project_id)
        .map_err(|_| "reader Project invalid")?;
    let searcher = SpiralTracesSearcher::new(
        reader_project,
        "main".into(),
        args[3].clone(),
        installation,
        table_id.clone(),
    )
    .map_err(|_| "reader target invalid")?;
    let first = searcher
        .search(&snapshot, query(TraceSelection::TraceId(trace_id), 1))
        .await
        .map_err(|_| "exact binary trace lookup failed")?;
    if first.table_id != table_id
        || first.spans.len() != 1
        || first.truncation.is_some()
        || first.spans[0].span_id != root.span_id
    {
        return Err("predicate-before-limit root lookup mismatch");
    }
    let child = Span {
        trace_id: trace_id.to_vec(),
        span_id: vec![2; 8],
        parent_span_id: root.span_id.clone(),
        name: "late-child".into(),
        start_time_unix_nano: start + 10,
        end_time_unix_nano: start + 100,
        events: vec![Event {
            time_unix_nano: start + 50,
            name: "late-child-event".into(),
            attributes: vec![KeyValue {
                key: "precise".into(),
                value: Some(AnyValue {
                    value: Some(Value::IntValue(9_007_199_254_740_993)),
                }),
                key_strindex: 0,
            }],
            dropped_attributes_count: 0,
        }],
        links: vec![Link {
            trace_id: vec![3; 16],
            span_id: vec![4; 8],
            trace_state: "linked=value".into(),
            attributes: vec![],
            dropped_attributes_count: 0,
            flags: 3,
        }],
        ..Default::default()
    };
    writer
        .publish(&snapshot, &export(vec![child.clone()])?)
        .await
        .map_err(|_| "late child publication failed or ambiguous")?;
    let after = searcher
        .search(&snapshot, query(TraceSelection::TraceId(trace_id), 10))
        .await
        .map_err(|_| "late child lookup failed")?;
    if after.table_id != table_id
        || after.version_id == first.version_id
        || after.spans.len() != 2
        || after.truncation.is_some()
    {
        return Err("late child exact-version lookup mismatch");
    }
    let expected_context = export(vec![])?;
    let expected_resource = expected_context.message().resource_spans[0]
        .resource
        .as_ref()
        .ok_or("fixture Resource absent")?;
    let expected_scope = expected_context.message().resource_spans[0].scope_spans[0]
        .scope
        .as_ref()
        .ok_or("fixture Scope absent")?;
    for (expected, row) in [&root, &child].into_iter().zip(&after.spans) {
        if row.trace_id != expected.trace_id
            || row.span_id != expected.span_id
            || row.parent_span_id != expected.parent_span_id
            || row.start_time_unix_nanos != expected.start_time_unix_nano
            || row.end_time_unix_nanos != expected.end_time_unix_nano
            || row.service_name.as_deref() != Some(SERVICE)
        {
            return Err("native span projection mismatch");
        }
        let decoded =
            Span::decode(row.span_proto.as_slice()).map_err(|_| "stored official Span invalid")?;
        if decoded.encode_to_vec() != expected.encode_to_vec() {
            return Err("official Span/event/link roundtrip mismatch");
        }
        let scope =
            InstrumentationScope::decode(row.scope_proto.as_deref().ok_or("stored Scope absent")?)
                .map_err(|_| "stored Scope invalid")?;
        let resource = Resource::decode(
            row.resource_proto
                .as_deref()
                .ok_or("stored Resource absent")?,
        )
        .map_err(|_| "stored Resource invalid")?;
        if scope != *expected_scope
            || resource != *expected_resource
            || row.resource_schema_url != "resource-schema"
            || row.scope_schema_url != "scope-schema"
        {
            return Err("stored span context mismatch");
        }
    }
    let truncated = searcher
        .search(&snapshot, query(TraceSelection::TraceId(trace_id), 1))
        .await
        .map_err(|_| "bounded trace lookup failed")?;
    if truncated.spans.len() != 1 || truncated.truncation != Some(TraceSearchLimit::Spans) {
        return Err("span lookahead truncation mismatch");
    }
    let window = searcher
        .search(
            &snapshot,
            query(
                TraceSelection::Window {
                    conversation_id: None,
                    start_time_unix_nanos: start,
                    end_time_unix_nanos: start + 1_000_001,
                    service_name: Some(SERVICE.into()),
                },
                3,
            ),
        )
        .await
        .map_err(|_| "native service/time search failed")?;
    if window.spans.len() != 3 || window.truncation != Some(TraceSearchLimit::Spans) {
        return Err("service/time window truncation mismatch");
    }
    println!(
        "qualified stableTable={} exactTrace={} beyond{}noise, late child/event/link and immutable bounded reads",
        table_id,
        Uuid::from_bytes(trace_id).simple(),
        NOISE_SPANS
    );
    Ok(())
}
#[tokio::main]
async fn main() {
    match timeout(Duration::from_secs(120), qualify()).await {
        Ok(Ok(())) => {}
        Ok(Err(stage)) => {
            eprintln!("qualification failed: {stage}");
            exit(1);
        }
        Err(_) => {
            eprintln!("qualification deadline exceeded; publication may be ambiguous");
            exit(1);
        }
    }
}
