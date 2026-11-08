use super::*;
use async_trait::async_trait;
use axum::http::{Extensions, Request as HttpRequest, StatusCode};
use axum::routing::post;
use o11y_model::{
    ContractVersion, CurrentSink, InstallationScope, OrgId, ProcessingRevision, SignalDestination,
    SinkId, SinkLifecycle, SinkReference, SinkRevision, WorkloadId,
};
use reqwest::{Request as OutboundRequest, Response as OutboundResponse};
use reqwest_middleware::{
    ClientBuilder as HttpClientBuilder, Middleware, Next as HttpNext, Result as HttpResult,
};
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt as _;
use uuid::Uuid;
#[cfg(unix)]
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{method, path},
};

struct CountOutboundRequests(Arc<AtomicUsize>);
#[async_trait]
impl Middleware for CountOutboundRequests {
    async fn handle(
        &self,
        request: OutboundRequest,
        extensions: &mut Extensions,
        next: HttpNext<'_>,
    ) -> HttpResult<OutboundResponse> {
        self.0.fetch_add(1, Ordering::SeqCst);
        next.run(request, extensions).await
    }
}

fn configured() -> HashMap<&'static str, OsString> {
    HashMap::from([
        ("O11Y_APP_CLIENT_ID", "client_runtime".into()),
        ("O11Y_PUBLIC_ORIGIN", "https://runtime.example".into()),
        ("O11Y_APP_JWK_FILE", "/private/operator/app.jwk.json".into()),
        (
            "O11Y_DATABASE_URL",
            "host=127.0.0.1 user=local dbname=o11y".into(),
        ),
    ])
}
fn config(values: &HashMap<&str, OsString>) -> Result<Option<RuntimeConfig>, RuntimeError> {
    RuntimeConfig::read(|key| values.get(key).cloned())
}

#[test]
fn absent_partial_and_invalid_configuration_fail_closed() {
    let unrelated = HashMap::from([
        ("O11Y_BIND", OsString::from("127.0.0.1:8080")),
        (
            "SPIRAL_TOKEN",
            OsString::from("personal-credential-not-used"),
        ),
    ]);
    assert!(config(&unrelated).unwrap().is_none());
    assert!(config(&configured()).unwrap().is_some());
    for key in [
        "O11Y_APP_CLIENT_ID",
        "O11Y_PUBLIC_ORIGIN",
        "O11Y_APP_JWK_FILE",
        "O11Y_DATABASE_URL",
    ] {
        let mut values = configured();
        values.remove(key);
        assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    }
    for origin in [
        "http://runtime.example",
        "https://runtime.example/",
        "https://runtime.example/sinks",
        "https://user:secret@runtime.example",
        "https://runtime.example?token=secret",
    ] {
        let mut values = configured();
        values.insert("O11Y_PUBLIC_ORIGIN", origin.into());
        assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    }
}

#[test]
fn plaintext_database_is_restricted_to_loopback_or_unix_socket() {
    for dsn in [
        "host=database.example user=local",
        "host=127.0.0.1 hostaddr=203.0.113.1",
        "host=127.0.0.1 sslmode=require",
        "user=local",
    ] {
        let mut values = configured();
        values.insert("O11Y_DATABASE_URL", dsn.into());
        assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    }
    for dsn in [
        "host=localhost user=local",
        "host=::1 user=local",
        "hostaddr=127.0.0.1 user=local",
    ] {
        let mut values = configured();
        values.insert("O11Y_DATABASE_URL", dsn.into());
        assert!(config(&values).unwrap().is_some());
    }
    #[cfg(unix)]
    {
        let mut values = configured();
        values.insert("O11Y_DATABASE_URL", "host=/private/tmp user=local".into());
        assert!(config(&values).unwrap().is_some());
    }
}

fn snapshot() -> SinkSnapshot {
    SinkSnapshot {
        version: ContractVersion::V1,
        reference: SinkReference {
            id: SinkId(Uuid::new_v4()),
            revision: SinkRevision(1u64.into()),
        },
        installation: InstallationScope {
            organization_id: OrgId::from("org_runtime"),
            installation_id: ClientId::from("inst_runtime"),
        },
        destinations: vec![SignalDestination {
            signal: Signal::Logs,
            table_id: TableId(Uuid::new_v4()),
            processing: ProcessingRevision {
                schema: Uuid::new_v4(),
                processor: Uuid::new_v4(),
            },
        }],
        allowed_producer_ids: vec![WorkloadId::from("work_runtime")],
    }
}
#[test]
fn routing_requires_exact_admitted_revision_and_retained_locator() {
    let snapshot = snapshot();
    let retained = NamedSink {
        log_resource_columns: vec![],
        traces_binding: None,
        metrics_binding: None,
        name: "runtime".into(),
        sink: CurrentSink {
            snapshot: snapshot.clone(),
            lifecycle: SinkLifecycle::Active,
        },
        logs_binding: Some(LogsBinding::new("project", "main", "logs/retained").unwrap()),
    };
    let target = checked_target(&snapshot, retained.clone(), Signal::Logs).unwrap();
    assert_eq!(target.binding.path, "logs/retained");
    assert_eq!(target.table_id, snapshot.destinations[0].table_id);
    let mut wrong = retained.clone();
    wrong.sink.snapshot.reference.revision = SinkRevision(2u64.into());
    assert!(matches!(
        checked_target(&snapshot, wrong, Signal::Logs),
        Err(PublishError::NotFound)
    ));
    let mut wrong = retained.clone();
    wrong.sink.snapshot.destinations[0].table_id = TableId(Uuid::new_v4());
    assert!(matches!(
        checked_target(&snapshot, wrong, Signal::Logs),
        Err(PublishError::NotFound)
    ));
    let mut missing = retained;
    missing.logs_binding = None;
    assert!(matches!(
        checked_target(&snapshot, missing, Signal::Logs),
        Err(PublishError::NotFound)
    ));
}

#[test]
fn renewable_client_cache_is_bounded_without_caching_admission() {
    let cache = InstallationClients {
        application_id: ClientId::from("client_runtime"),
        api: Url::parse("https://api.example").unwrap(),
        auth: Url::parse("https://auth.example").unwrap(),
        scandal: Url::parse("https://scandal.example").unwrap(),
        http: default_http_client().unwrap(),
        // Construction only: this non-working test credential is never sent anywhere.
        app_source: TokenSource::fixed("test-credential-never-sent".into()),
        clients: Mutex::new(HashMap::new()),
    };
    for index in 0..CACHE_CAPACITY + 10 {
        cache
            .client(&ClientId::from(format!("inst_{index}")))
            .unwrap();
    }
    assert_eq!(cache.clients.lock().len(), CACHE_CAPACITY);
}

#[tokio::test]
async fn api_body_and_header_limits_return_canonical_errors_before_handler() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler_calls = Arc::clone(&calls);
    let app = bounded_api(Router::new().route(
        "/api/test",
        post(move || {
            let calls = Arc::clone(&handler_calls);
            async move {
                calls.fetch_add(1, Ordering::SeqCst);
                StatusCode::OK
            }
        }),
    ));
    let response = app
        .clone()
        .oneshot(
            HttpRequest::post("/api/test")
                .body(Body::from(vec![0; API_BODY_LIMIT + 1]))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    assert!(
        String::from_utf8(body.to_vec())
            .unwrap()
            .contains("O11Y:InvalidArgument")
    );
    let response = app
        .oneshot(
            HttpRequest::post("/api/test")
                .header("x-over-limit", "x".repeat(16 * 1024 + 1))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
}

#[cfg(unix)]
#[test]
fn key_file_permissions_are_checked_before_private_content_is_used() {
    let path = env::temp_dir().join(format!("o11y-runtime-key-mode-{}.json", Uuid::new_v4()));
    fs::write(&path, "not a private key").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(private_key(&path).err(), Some(RuntimeError::PrivateKey));
    fs::remove_file(path).unwrap();
    assert!(!format!("{:?}", RuntimeError::PrivateKey).contains("not a private key"));
}

#[cfg(unix)]
#[tokio::test]
async fn rejected_application_credentials_never_fall_back_to_database_or_personal_auth() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&server)
        .await;
    // Published upstream test fixture, not an operator/user key.
    let mut key: serde_json::Value = serde_json::from_str(include_str!("../../../../.upstream/spiraldb/lang/rust/spiral-auth/src/providers/testdata/rsa-private.jwk.json")).unwrap();
    key["kid"] = "runtime-test-only".into();
    let file_path =
        env::temp_dir().join(format!("o11y-runtime-rejected-key-{}.json", Uuid::new_v4()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&file_path)
        .unwrap();
    file.write_all(serde_json::to_string(&key).unwrap().as_bytes())
        .unwrap();
    drop(file);
    let mut values = configured();
    values.insert("O11Y_APP_JWK_FILE", file_path.clone().into_os_string());
    values.insert(
        "O11Y_DATABASE_URL",
        "host=127.0.0.1 port=1 user=unused".into(),
    );
    values.insert("O11Y_PLATFORM_API_URL", server.uri().into());
    values.insert("O11Y_PLATFORM_AUTH_URL", server.uri().into());
    let observed = Arc::new(AtomicUsize::new(0));
    let supplied = HttpClientBuilder::from_client(default_http_client().unwrap())
        .with(CountOutboundRequests(Arc::clone(&observed)))
        .build();
    for transport in [None, Some(supplied)] {
        let config = config(&values).unwrap().unwrap();
        let result = match transport {
            None => build(config).await,
            Some(http) => build_with_http(config, http).await,
        };
        assert!(matches!(result, Err(RuntimeError::Platform)));
    }
    fs::remove_file(file_path).unwrap();
    assert_eq!(observed.load(Ordering::SeqCst), 1);
    assert_eq!(server.received_requests().await.unwrap().len(), 2);
}

#[test]
fn trace_routing_uses_the_retained_signal_binding_and_expected_table_identity() {
    let mut snapshot = snapshot();
    let trace_table = TableId(Uuid::new_v4());
    snapshot.destinations.push(SignalDestination {
        signal: Signal::Traces,
        table_id: trace_table.clone(),
        processing: snapshot.destinations[0].processing.clone(),
    });
    let retained = NamedSink {
        log_resource_columns: vec![],
        metrics_binding: None,
        name: "signals".into(),
        logs_binding: Some(LogsBinding::new("project", "main", "logs/retained").unwrap()),
        traces_binding: Some(LogsBinding::new("project", "main", "spans/retained").unwrap()),
        sink: CurrentSink {
            snapshot: snapshot.clone(),
            lifecycle: SinkLifecycle::Active,
        },
    };
    let target = checked_target(&snapshot, retained.clone(), Signal::Traces).unwrap();
    assert_eq!(target.binding.path, "spans/retained");
    assert_eq!(target.table_id, trace_table);
    assert_eq!(
        checked_target(&snapshot, retained.clone(), Signal::Logs)
            .unwrap()
            .binding
            .path,
        "logs/retained"
    );
    let mut missing = retained;
    missing.traces_binding = None;
    assert!(matches!(
        checked_target(&snapshot, missing, Signal::Traces),
        Err(PublishError::NotFound)
    ));
}

#[test]
fn metrics_routing_requires_exact_retained_revision_and_does_not_reload_current_locator() {
    let mut snapshot = snapshot();
    snapshot.reference.revision = SinkRevision(2.into());
    let metric_table = TableId(Uuid::new_v4());
    snapshot.destinations.push(SignalDestination {
        signal: Signal::Metrics,
        table_id: metric_table.clone(),
        processing: snapshot.destinations[0].processing.clone(),
    });
    let retained = NamedSink {
        log_resource_columns: vec![],
        name: "historical metrics".into(),
        logs_binding: Some(LogsBinding::new("project", "main", "logs/old").unwrap()),
        traces_binding: None,
        metrics_binding: Some(LogsBinding::new("project", "main", "points/retained").unwrap()),
        sink: CurrentSink {
            snapshot: snapshot.clone(),
            lifecycle: SinkLifecycle::Active,
        },
    };
    let target = checked_target(&snapshot, retained.clone(), Signal::Metrics).unwrap();
    assert_eq!(target.binding.path, "points/retained");
    assert_eq!(target.table_id, metric_table);
    let mut newer = retained.clone();
    newer.sink.snapshot.reference.revision = SinkRevision(3.into());
    newer.metrics_binding = Some(LogsBinding::new("project", "main", "points/current").unwrap());
    assert!(matches!(
        checked_target(&snapshot, newer, Signal::Metrics),
        Err(PublishError::NotFound)
    ));
    let mut missing = retained.clone();
    missing.metrics_binding = None;
    assert!(matches!(
        checked_target(&snapshot, missing, Signal::Metrics),
        Err(PublishError::NotFound)
    ));
    let mut wrong = retained;
    wrong.sink.snapshot.destinations[1].table_id = TableId(Uuid::new_v4());
    assert!(matches!(
        checked_target(&snapshot, wrong, Signal::Metrics),
        Err(PublishError::NotFound)
    ));
}

#[test]
fn prometheus_worker_is_an_explicit_optional_executable_path() {
    assert!(
        config(&configured())
            .unwrap()
            .unwrap()
            .prometheus_worker
            .is_none()
    );
    for value in ["", "relative/worker", "/definitely/missing/o11y-prometheus"] {
        let mut values = configured();
        values.insert("O11Y_PROMETHEUS_WORKER", value.into());
        assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    }
    let values = HashMap::from([("O11Y_PROMETHEUS_WORKER", OsString::from("/bin/echo"))]);
    assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    #[cfg(unix)]
    {
        let mut values = configured();
        values.insert("O11Y_PROMETHEUS_WORKER", "/bin/echo".into());
        assert_eq!(
            config(&values).unwrap().unwrap().prometheus_worker,
            Some(PathBuf::from("/bin/echo"))
        );
    }
}
