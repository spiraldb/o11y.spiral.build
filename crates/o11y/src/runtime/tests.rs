use super::*;
use crate::testing::Database;
use crate::testing::mount_oauth_discovery;
use arrow_array::{Array, BinaryArray, StringArray, UInt64Array};
use async_trait::async_trait;
use axum::http::{Extensions, Request as HttpRequest, StatusCode};
use axum::routing::post;
use o11y_model::{
    ContractVersion, CurrentSink, InstallationScope, OrgId, ProcessingRevision, SignalDestination,
    SinkId, SinkLifecycle, SinkReference, SinkRevision, WorkloadId, logs_processor_revision,
};
use o11y_storage::{logs_schema, project_logs_for_schema, resource_string_column};
use o11y_telemetry::otlp::{
    collector::logs::v1::ExportLogsServiceRequest,
    common::v1::{AnyValue, InstrumentationScope, KeyValue, any_value::Value},
    logs::v1::{LogRecord, ResourceLogs, ScopeLogs},
    resource::v1::Resource,
};
use prost::Message;
use reqwest::{Request as OutboundRequest, Response as OutboundResponse};
use reqwest_middleware::{
    ClientBuilder as HttpClientBuilder, Middleware, Next as HttpNext, Result as HttpResult,
};
use spiral::api::apps::objects::InstallationProjects;
#[cfg(unix)]
use spiral::api::apps::objects::{Application as PlatformApplication, ApplicationConfiguration};
#[cfg(unix)]
use spiral::auth::{OAuth2TokenResponse, Token};
#[cfg(unix)]
use spiral_contract::error::ErrorEnvelope;
#[cfg(unix)]
use std::fs;
#[cfg(unix)]
use std::fs::OpenOptions;
#[cfg(unix)]
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt as _;
use std::slice::from_ref;
use std::sync::atomic::{AtomicUsize, Ordering};
use tower::ServiceExt as _;
use uuid::Uuid;
use wiremock::MockServer;
#[cfg(unix)]
use wiremock::{
    Mock, ResponseTemplate,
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
        (
            "O11Y_BROWSER_COOKIE_KEY",
            base64::Engine::encode(&base64::engine::general_purpose::STANDARD, [1u8; 64]).into(),
        ),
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

#[tokio::test]
async fn serving_browser_requests_requires_a_sealing_key() {
    let mut values = configured();
    values.remove("O11Y_BROWSER_COOKIE_KEY");
    assert!(matches!(
        build(config(&values).unwrap().unwrap()).await,
        Err(RuntimeError::Configuration)
    ));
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
fn app_audience_defaults_to_the_assigned_stack_url() {
    let mut values = configured();
    assert_eq!(
        config(&values).unwrap().unwrap().app_audience,
        "https://api.spiraldb.dev/apps/client_runtime"
    );
    values.insert("O11Y_PLATFORM_API_URL", "https://api.example/".into());
    assert_eq!(
        config(&values).unwrap().unwrap().app_audience,
        "https://api.example/apps/client_runtime"
    );
    values.insert(
        "O11Y_APP_AUDIENCE",
        "https://stack.example/apps/client_runtime".into(),
    );
    assert_eq!(
        config(&values).unwrap().unwrap().app_audience,
        "https://stack.example/apps/client_runtime"
    );
    for invalid in [
        "",
        "http://stack.example/apps/client_runtime",
        "https://stack.example/apps/client_runtime?x=1",
        "https://user@stack.example/apps/client_runtime",
        "https://STACK.example/apps/client_runtime",
    ] {
        values.insert("O11Y_APP_AUDIENCE", invalid.into());
        assert!(
            matches!(config(&values), Err(RuntimeError::Configuration)),
            "{invalid}"
        );
    }
}

#[test]
fn application_key_requires_one_explicit_bounded_source() {
    let mut values = configured();
    values.insert("O11Y_APP_JWK_JSON", "{}".into());
    assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    values.remove("O11Y_APP_JWK_FILE");
    assert!(matches!(
        config(&values).unwrap().unwrap().application_key,
        ApplicationKey::Json(_)
    ));
    values.insert("O11Y_APP_JWK_JSON", "".into());
    assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
    values.insert(
        "O11Y_APP_JWK_JSON",
        "x".repeat(MAX_PRIVATE_KEY_BYTES + 1).into(),
    );
    assert!(matches!(config(&values), Err(RuntimeError::PrivateKey)));
}

#[test]
fn plaintext_database_requires_one_loopback_endpoint_or_unix_socket() {
    for dsn in [
        "host=database.example user=local",
        "host=127.0.0.1 hostaddr=203.0.113.1",
        "host=127.0.0.1,127.0.0.1 port=5432,5433 load_balance_hosts=random",
        "hostaddr=127.0.0.1,127.0.0.2 user=local",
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
        "host=localhost hostaddr=127.0.0.1 user=local",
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

#[test]
fn database_pool_size_defaults_and_rejects_unbounded_or_invalid_values() {
    let mut values = configured();
    assert_eq!(
        config(&values).unwrap().unwrap().database_pool_size.get(),
        4
    );
    for (value, expected) in [("1", 1), ("16", 16)] {
        values.insert("O11Y_DATABASE_POOL_SIZE", value.into());
        assert_eq!(
            config(&values).unwrap().unwrap().database_pool_size.get(),
            expected
        );
    }
    for value in ["", "0", "17", "10000000000", "four"] {
        values.insert("O11Y_DATABASE_POOL_SIZE", value.into());
        assert!(matches!(config(&values), Err(RuntimeError::Configuration)));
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

/// Actual retained PostgreSQL lookup plus real projection coverage. No outbound platform
/// write or held authenticated in-flight request is exercised by this test.
#[tokio::test]
async fn retained_resource_mapping_projects_old_snapshot_against_new_additive_schema() {
    let a = ResourceStringPromotion {
        column_name: "attr_a".into(),
        attribute_key: "retained.a".into(),
    };
    let b = ResourceStringPromotion {
        column_name: "attr_b".into(),
        attribute_key: "current.b".into(),
    };
    let mut admitted = snapshot();
    admitted.destinations[0].processing.processor = logs_processor_revision(from_ref(&a)).unwrap();
    let original_snapshot = admitted.clone();
    let retained = NamedSink {
        log_resource_columns: vec![a.clone()],
        traces_binding: None,
        metrics_binding: None,
        name: "retained resource mapping".into(),
        sink: CurrentSink {
            snapshot: admitted.clone(),
            lifecycle: SinkLifecycle::Active,
        },
        logs_binding: Some(LogsBinding::new("project", "main", "logs/stable").unwrap()),
    };
    let pg = Database::start().await;
    let database = PostgresSinkDatabase::open(pg.client().await).await.unwrap();
    let store = database.installation(admitted.installation.clone());
    store.create(retained.clone()).await.unwrap();
    let mut proposed = retained;
    proposed.log_resource_columns.push(b.clone());
    proposed.sink.snapshot.destinations[0].processing.processor =
        logs_processor_revision(&proposed.log_resource_columns).unwrap();
    let current = store.replace(proposed).await.unwrap();
    assert_eq!(
        current.sink.snapshot.reference.revision,
        SinkRevision(2_u64.into())
    );
    assert_eq!(
        store.named(admitted.reference.id.clone()).await.unwrap(),
        current
    );
    let platform = MockServer::start().await;
    mount_oauth_discovery(&platform).await;
    let observed = Arc::new(AtomicUsize::new(0));
    let publisher = DynamicPublisher {
        folds: Arc::new(TableFolds::new(Arc::new(database.directory()))),
        directory: database.directory(),
        clients: Arc::new(InstallationClients {
            admission: SpiralInstallationAdmission::new(
                Client::builder()
                    .api_url(platform.uri())
                    .bearer_token("test-credential-never-sent")
                    .build()
                    .unwrap(),
                ClientId::from("client_runtime"),
            ),
            api: platform.uri().parse().unwrap(),
            auth: platform.uri().parse().unwrap(),
            scandal: platform.uri().parse().unwrap(),
            http: HttpClientBuilder::from_client(default_http_client().unwrap())
                .with(CountOutboundRequests(Arc::clone(&observed)))
                .build(),
            // This test constructs Project handles only; no credential discovery/exchange.
            app_source: CredentialChain::new(vec![]).into(),
            clients: Mutex::new(HashMap::new()),
        }),
    };
    assert_ne!(
        admitted.destinations[0].processing.processor,
        current.sink.snapshot.destinations[0].processing.processor
    );
    assert!(matches!(
        checked_target(&admitted, current.clone(), Signal::Logs),
        Err(PublishError::NotFound)
    ));
    let (project, target) = publisher.target(&admitted, Signal::Logs).await.unwrap();
    assert_eq!(project.id().as_str(), "project");
    assert_eq!(target.log_resource_columns, vec![a.clone()]);
    assert_eq!(
        target.table_id,
        current.sink.snapshot.destinations[0].table_id
    );
    assert_eq!(target.binding.path, "logs/stable");

    let resource = Resource {
        attributes: vec![
            KeyValue {
                key: a.attribute_key.clone(),
                value: Some(AnyValue {
                    value: Some(Value::StringValue(" retained value ".into())),
                }),
                ..Default::default()
            },
            KeyValue {
                key: b.attribute_key.clone(),
                value: Some(AnyValue {
                    value: Some(Value::StringValue("current value".into())),
                }),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let scope = InstrumentationScope {
        name: "retained-mapping-regression".into(),
        ..Default::default()
    };
    let record = LogRecord {
        time_unix_nano: 17,
        observed_time_unix_nano: 18,
        body: Some(AnyValue {
            value: Some(Value::IntValue(i64::MAX)),
        }),
        ..Default::default()
    };
    let logs = Logs::decode(
        ExportLogsServiceRequest {
            resource_logs: vec![ResourceLogs {
                resource: Some(resource.clone()),
                scope_logs: vec![ScopeLogs {
                    scope: Some(scope.clone()),
                    log_records: vec![record.clone()],
                    ..Default::default()
                }],
                ..Default::default()
            }],
        }
        .encode_to_vec(),
    )
    .unwrap();
    let mut schema = logs_schema().as_ref().clone();
    let mut fields = schema.fields().to_vec();
    for definition in &current.log_resource_columns {
        fields.push(Arc::new(resource_string_column(definition).unwrap()));
    }
    schema.fields = fields.into();
    let schema = Arc::new(schema);
    let projected =
        project_logs_for_schema(&logs, &admitted, 19, &schema, &target.log_resource_columns)
            .unwrap();
    assert_eq!(projected.num_rows(), 1);
    let strings = |name| {
        projected
            .column_by_name(name)
            .unwrap()
            .as_any()
            .downcast_ref::<StringArray>()
            .unwrap()
    };
    assert_eq!(strings("attr_a").value(0), " retained value ");
    assert_eq!(strings("attr_b").len(), 1);
    assert_eq!(strings("attr_b").null_count(), 1);
    assert_eq!(
        strings("attr_b").data_type(),
        resource_string_column(&b).unwrap().data_type()
    );
    assert!(
        projected
            .schema()
            .field_with_name("attr_b")
            .unwrap()
            .is_nullable()
    );
    let revisions = projected
        .column_by_name("sink_revision")
        .unwrap()
        .as_any()
        .downcast_ref::<UInt64Array>()
        .unwrap();
    assert_eq!(revisions.value(0), 1);
    assert_eq!(
        strings("processor_revision").value(0),
        admitted.destinations[0].processing.processor.to_string()
    );
    assert_eq!(
        strings("schema_revision").value(0),
        admitted.destinations[0].processing.schema.to_string()
    );
    for (name, expected) in [
        ("log_record_proto", record.encode_to_vec()),
        ("resource_proto", resource.encode_to_vec()),
        ("scope_proto", scope.encode_to_vec()),
    ] {
        let values = projected
            .column_by_name(name)
            .unwrap()
            .as_any()
            .downcast_ref::<BinaryArray>()
            .unwrap();
        assert_eq!(values.value(0), expected);
    }
    assert_eq!(admitted, original_snapshot);

    // The same source value is available under the newer definition; null above is not
    // an accidentally missing source attribute or an unsupported projection.
    let (_, current_target) = publisher
        .target(&current.sink.snapshot, Signal::Logs)
        .await
        .unwrap();
    let new_rows = project_logs_for_schema(
        &logs,
        &current.sink.snapshot,
        19,
        &schema,
        &current_target.log_resource_columns,
    )
    .unwrap();
    let current_b = new_rows
        .column_by_name("attr_b")
        .unwrap()
        .as_any()
        .downcast_ref::<StringArray>()
        .unwrap();
    assert!(!current_b.is_null(0));
    assert_eq!(current_b.value(0), "current value");
    assert_eq!(observed.load(Ordering::SeqCst), 0);
    assert!(platform.received_requests().await.unwrap().is_empty());
}

#[test]
fn segment_ingest_requires_the_destination_and_table_write_scopes() {
    let mut grant = InstallationGrant {
        projects: InstallationProjects {
            all: false,
            project_ids: vec!["logs-project".into()],
        },
        scopes: ["catalog:read", "tables:read", "tables:write"]
            .map(String::from)
            .to_vec(),
    };
    assert!(check_ingest_grant(Some(&grant), "logs-project").is_ok());
    assert!(matches!(
        check_ingest_grant(Some(&grant), "different-project"),
        Err(PublishError::NotFound)
    ));
    assert!(matches!(
        check_ingest_grant(None, "logs-project"),
        Err(PublishError::NotFound)
    ));

    grant.projects.all = true;
    grant.projects.project_ids.clear();
    assert!(check_ingest_grant(Some(&grant), "different-project").is_ok());
    for removed_scope in grant.scopes.clone() {
        let mut narrowed = grant.clone();
        narrowed.scopes.retain(|scope| *scope != removed_scope);
        assert!(matches!(
            check_ingest_grant(Some(&narrowed), "logs-project"),
            Err(PublishError::NotFound)
        ));
    }
}

#[test]
fn renewable_client_cache_is_bounded_without_caching_admission() {
    let cache = InstallationClients {
        admission: SpiralInstallationAdmission::new(
            Client::builder()
                .api_url("https://api.example")
                .bearer_token("test-credential-never-sent")
                .build()
                .unwrap(),
            ClientId::from("client_runtime"),
        ),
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
async fn api_forwards_more_than_32_concurrent_requests_to_the_handler() {
    const REQUESTS: usize = 33;
    let barrier = Arc::new(tokio::sync::Barrier::new(REQUESTS));
    let app = bounded_api(Router::new().route(
        "/api/test",
        post(move || {
            let barrier = Arc::clone(&barrier);
            async move {
                barrier.wait().await;
                StatusCode::OK
            }
        }),
    ));
    let requests = (0..REQUESTS).map(|_| {
        let app = app.clone();
        async move {
            let response = app
                .oneshot(HttpRequest::post("/api/test").body(Body::empty()).unwrap())
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        }
    });
    timeout(Duration::from_secs(5), futures::future::join_all(requests))
        .await
        .expect("all requests should enter the handler concurrently");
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
struct ApplicationKeyFixture(PathBuf);

#[cfg(unix)]
// Generated with Node's crypto.generateKeyPairSync for these tests. Never registered with Spiral.
const APPLICATION_TEST_JWK: &str = include_str!("testdata/application-test-only.jwk.json");

#[cfg(unix)]
impl ApplicationKeyFixture {
    fn create() -> Self {
        let path = env::temp_dir().join(format!("o11y-runtime-test-key-{}.json", Uuid::new_v4()));
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)
            .unwrap();
        let fixture = Self(path);
        file.write_all(APPLICATION_TEST_JWK.as_bytes()).unwrap();
        fixture
    }
}

#[cfg(unix)]
impl Drop for ApplicationKeyFixture {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
#[tokio::test]
async fn configured_readiness_tracks_database_fault_without_platform_requests() {
    let pg = Database::start().await;
    // Unpooled, because the test counts its requests.
    let platform = MockServer::builder().start().await;
    mount_oauth_discovery(&platform).await;
    let mut values = configured();
    values.remove("O11Y_APP_JWK_FILE");
    values.insert("O11Y_APP_JWK_JSON", APPLICATION_TEST_JWK.into());
    values.insert("O11Y_DATABASE_URL", pg.dsn().into());
    for name in [
        "O11Y_PLATFORM_API_URL",
        "O11Y_PLATFORM_AUTH_URL",
        "O11Y_SCANDAL_URL",
    ] {
        values.insert(name, platform.uri().into());
    }
    let application_id = config(&values).unwrap().unwrap().application_id;

    // The loopback platform accepts this synthetic token for Application self only.
    // Its JWT payload has exp=4102444800 for the SDK's token lifetime parser.
    let token = Token::from("eyJhbGciOiJub25lIn0.eyJleHAiOjQxMDI0NDQ4MDB9.");
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(OAuth2TokenResponse {
                access_token: token,
                token_type: "Bearer".into(),
                expires_in: Some(300),
                refresh_token: None,
                resource: None,
            }),
        )
        .mount(&platform)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/apps/self"))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(PlatformApplication {
                id: application_id.to_string(),
                organization_id: "org_runtime".into(),
                project_id: "project_runtime".into(),
                status: ApplicationStatus::Active,
                logo_url: None,
                configuration: ApplicationConfiguration {
                    allowed_cors_origins: None,
                    audiences: None,
                    background_identity: None,
                    enabled: true,
                    install_on_sign_in: None,
                    jwks: None,
                    jwt_bearer_issuers: None,
                    meters: None,
                    name: "Runtime test".into(),
                    redirect_on_update: None,
                    redirect_uris: None,
                    revision: None,
                    scopes: vec![],
                    setup_url: None,
                    token_endpoint_auth_method: None,
                    visibility: None,
                },
            }),
        )
        .mount(&platform)
        .await;

    values.insert("O11Y_DATABASE_MIGRATIONS", "verify".into());
    assert!(matches!(
        build(config(&values).unwrap().unwrap()).await,
        Err(RuntimeError::Database)
    ));
    let client = pg.client().await;
    let ledger: Option<String> = client
        .query_one("SELECT to_regclass('o11y_state_migrations')::text", &[])
        .await
        .unwrap()
        .get(0);
    assert!(ledger.is_none());

    values.remove("O11Y_DATABASE_MIGRATIONS");
    drop(build(config(&values).unwrap().unwrap()).await.unwrap());
    values.insert("O11Y_DATABASE_MIGRATIONS", "verify".into());
    let app = build(config(&values).unwrap().unwrap()).await.unwrap();
    // Token endpoint discovery is cached per process, so it is not counted.
    let platform_requests = platform
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() != "/.well-known/openid-configuration")
        .count();
    assert_eq!(platform_requests, 6);
    let probe = |path| {
        app.clone()
            .oneshot(HttpRequest::get(path).body(Body::empty()).unwrap())
    };
    let ready = probe("/api/readiness").await.unwrap();
    assert_eq!(ready.status(), StatusCode::OK);
    assert_eq!(to_bytes(ready.into_body(), 32).await.unwrap(), "null");

    // This lock conflicts with the readiness query's AccessShareLock. A separate
    // session holds it past the configured operation lock timeout.
    let mut blocker = pg.client().await;
    let transaction = blocker.transaction().await.unwrap();
    transaction
        .batch_execute("LOCK TABLE o11y_state_migrations IN ACCESS EXCLUSIVE MODE")
        .await
        .unwrap();
    let unavailable = timeout(Duration::from_secs(3), probe("/api/readiness"))
        .await
        .expect("readiness must return while the ledger is locked")
        .unwrap();
    assert_eq!(unavailable.status(), StatusCode::SERVICE_UNAVAILABLE);
    let error: ErrorEnvelope =
        serde_json::from_slice(&to_bytes(unavailable.into_body(), 4096).await.unwrap()).unwrap();
    assert!(!error.error_instance_id.is_empty());
    assert_eq!(
        error,
        O11yError::Unavailable {}.envelope(error.error_instance_id.clone())
    );
    assert_eq!(probe("/api/health").await.unwrap().status(), StatusCode::OK);

    transaction.rollback().await.unwrap();
    let ready_again = probe("/api/readiness").await.unwrap();
    assert_eq!(ready_again.status(), StatusCode::OK);
    assert_eq!(to_bytes(ready_again.into_body(), 32).await.unwrap(), "null");
    let platform_requests = platform
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() != "/.well-known/openid-configuration")
        .count();
    assert_eq!(platform_requests, 6);
}

#[cfg(unix)]
#[tokio::test]
async fn rejected_application_credentials_never_fall_back_to_database_or_personal_auth() {
    let server = MockServer::start().await;
    mount_oauth_discovery(&server).await;
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .respond_with(ResponseTemplate::new(401))
        .expect(2)
        .mount(&server)
        .await;
    let key = ApplicationKeyFixture::create();
    let mut values = configured();
    values.insert("O11Y_APP_JWK_FILE", key.0.clone().into_os_string());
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
    assert_eq!(observed.load(Ordering::SeqCst), 1);
    // One token request per build; token endpoint discovery is cached across builds.
    let token_requests = server
        .received_requests()
        .await
        .unwrap()
        .into_iter()
        .filter(|request| request.url.path() == "/oauth/token")
        .count();
    assert_eq!(token_requests, 2);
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

#[cfg(unix)]
#[tokio::test]
async fn project_sinks_write_with_the_presented_or_exchanged_token_and_never_the_platform_token() {
    use super::project_sinks::HostedProjectSinks;
    use o11y_ingest::{
        ProducerCredential, ProjectSinkRequest, ProjectSinks, PublishError, Telemetry,
    };
    use wiremock::matchers::body_string_contains;

    let server = MockServer::start().await;
    let exp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 3600;
    let part = |value: serde_json::Value| {
        base64::Engine::encode(
            &base64::engine::general_purpose::URL_SAFE_NO_PAD,
            value.to_string(),
        )
    };
    let exchanged = format!(
        "{}.{}.sig",
        part(serde_json::json!({"alg": "EdDSA"})),
        part(serde_json::json!({"exp": exp}))
    );
    let token = |assertion: &str| {
        Mock::given(method("POST"))
            .and(path("/oauth/token"))
            .and(body_string_contains(format!("assertion={assertion}")))
    };
    token("platform-token")
        .and(body_string_contains("client_id=wl_collector"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token": exchanged, "token_type": "Bearer", "expires_in": 3600,
        })))
        .mount(&server)
        .await;
    token("untrusted")
        .respond_with(
            ResponseTemplate::new(400).set_body_json(serde_json::json!({"error": "invalid_grant"})),
        )
        .mount(&server)
        .await;
    let mut values = configured();
    for key in [
        "O11Y_PLATFORM_API_URL",
        "O11Y_PLATFORM_AUTH_URL",
        "O11Y_SCANDAL_URL",
    ] {
        values.insert(key, server.uri().into());
    }
    let config = config(&values).unwrap().unwrap();
    let sinks = HostedProjectSinks::new(&config, reqwest::Client::new().into()).unwrap();
    let logs = || {
        Telemetry::Logs(
            Logs::decode(include_bytes!("../../../../fixtures/otel/logs.pb").to_vec()).unwrap(),
        )
    };
    let open = |credential| {
        sinks.open(ProjectSinkRequest {
            project: "proj_sink".into(),
            tag: "a1b2".parse().unwrap(),
            credential,
        })
    };

    // Nothing else is mounted: each write stops at its first Spiral read, as for a missing Project.
    for credential in [
        ProducerCredential::Platform {
            workload: "wl_collector".into(),
            token: "platform-token".into(),
        },
        ProducerCredential::Spiral {
            token: "spiral-token".into(),
        },
    ] {
        let writer = open(credential).await.unwrap();
        assert_eq!(writer.write(logs()).await, Err(PublishError::NotFound));
    }
    assert_eq!(
        open(ProducerCredential::Platform {
            workload: "wl_collector".into(),
            token: "untrusted".into(),
        })
        .await
        .err(),
        Some(PublishError::Unauthorized)
    );

    let bearers: Vec<String> = server
        .received_requests()
        .await
        .unwrap()
        .iter()
        .filter(|request| request.url.path() != "/oauth/token")
        .filter_map(|request| request.headers.get("authorization"))
        .map(|value| value.to_str().unwrap().to_owned())
        .collect();
    assert!(
        bearers.contains(&format!("Bearer {exchanged}")),
        "{bearers:?}"
    );
    assert!(
        bearers.contains(&"Bearer spiral-token".to_owned()),
        "{bearers:?}"
    );
    assert!(
        !bearers
            .iter()
            .any(|bearer| bearer.contains("platform-token"))
    );
}
#[cfg(unix)]
#[tokio::test]
async fn forwarder_settings_http_requires_a_platform_assertion_and_prevents_shared_caching() {
    use crate::control::forwarder::Forwarder;
    use wiremock::matchers::{body_string_contains, header};

    let pg = Database::start().await;
    let server = MockServer::start().await;
    let mut values = configured();
    values.insert(
        "O11Y_OTLP_FORWARDER",
        serde_json::json!({
            "readerWorkload":"work_reader",
            "routes":[{"project":"proj_A","sink":"a0bc","workload":"work_A",
                       "signals":["logs"],"keyIds":["test-key"]}]
        })
        .to_string()
        .into(),
    );
    let cfg = config(&values).unwrap().unwrap();
    let (origin, key) = cfg.cookie.as_ref().unwrap();
    let browser = browser_session::Sessions::new(origin.clone(), key.clone(), &cfg).unwrap();
    let delegated =
        DelegatedAuthenticator::new(cfg.application_id, cfg.api, cfg.auth, Some(cfg.scandal))
            .unwrap();
    let database = PostgresSinkDatabase::open(pg.client().await).await.unwrap();
    let mut control = ControlPlane::new(delegated, database);
    control.forwarder = Some(
        Forwarder::new(
            cfg.forwarder.unwrap(),
            default_http_client().unwrap(),
            &server.uri(),
            server.uri(),
            cfg.oauth_resource,
        )
        .unwrap(),
    );
    let app = bounded_api(browser.router(api_router(Arc::new(control))));
    let endpoint = "/api/otlp-forwarder/settings";
    let missing = app
        .clone()
        .oneshot(HttpRequest::get(endpoint).body(Body::empty()).unwrap())
        .await
        .unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);
    assert!(server.received_requests().await.unwrap().is_empty());

    let token = "eyJhbGciOiJub25lIn0.eyJleHAiOjQxMDI0NDQ4MDB9.";
    Mock::given(method("POST"))
        .and(path("/oauth/token"))
        .and(body_string_contains("client_id=work_reader"))
        .and(body_string_contains("assertion=platform-proof"))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "access_token":token, "token_type":"Bearer","expires_in":3600
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/workloads/work_A"))
        .and(header("authorization", format!("Bearer {token}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "projectId":"proj_A","id":"work_A","revision":"1","audiences":{"type":"all","all":{}}
        })))
        .expect(1)
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path("/api/workloads/work_A/keys"))
        .and(header("authorization", format!("Bearer {token}")))
        .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
            "items":[{"kid":"test-key","workloadId":"work_A","jwk":{
                "kid":"test-key","kty":"EC","crv":"P-256",
                "x":"axfR8uEsQkf4vOblY6RA8ncDfYEt6zOg9KE5RdiYwpY",
                "y":"T-NC4v4af5uO5-tKfA-eFivOM1drMV7Oy7ZAaDe_UfU"
            }}]
        })))
        .expect(1)
        .mount(&server)
        .await;
    let response = app
        .oneshot(
            HttpRequest::get(endpoint)
                .header("authorization", "Bearer platform-proof")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(response.headers()["cache-control"], "private, no-store");
    let body = to_bytes(response.into_body(), 4096).await.unwrap();
    let settings: o11y_api::objects::ForwarderSettings = serde_json::from_slice(&body).unwrap();
    assert_eq!(settings.routes.len(), 1);
    assert_eq!(settings.routes[0].keys[0].kid, "test-key");
    assert_eq!(settings.routes[0].keys[0].alg, "ES256");
}
