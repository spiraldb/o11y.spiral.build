use super::grpc_tests::serve;
use super::*;
use o11y_telemetry::otlp::collector::logs::v1::{
    ExportLogsServiceRequest, logs_service_client::LogsServiceClient,
};

/// Project sinks that record each request and what was written for it.
#[derive(Clone, Default)]
struct Sinks {
    opened: Arc<Mutex<Vec<(String, ProducerCredential)>>>,
    written: Arc<Mutex<Vec<(String, Signal)>>>,
    error: Option<PublishError>,
}
struct Writer {
    project: String,
    written: Arc<Mutex<Vec<(String, Signal)>>>,
}
impl ProjectSinks for Sinks {
    fn open(
        &self,
        request: ProjectSinkRequest,
    ) -> BoxFuture<'_, Result<Arc<dyn ProjectSinkWrite>, PublishError>> {
        Box::pin(async move {
            if let Some(error) = self.error {
                return Err(error);
            }
            self.opened
                .lock()
                .push((request.project.clone(), request.credential));
            Ok(Arc::new(Writer {
                project: request.project,
                written: self.written.clone(),
            }) as Arc<dyn ProjectSinkWrite>)
        })
    }
}
impl ProjectSinkWrite for Writer {
    fn write(&self, telemetry: Telemetry) -> BoxFuture<'_, Result<(), PublishError>> {
        let signal = match telemetry {
            Telemetry::Logs(_) => Signal::Logs,
            Telemetry::Traces(_) => Signal::Traces,
            Telemetry::Metrics(_) => Signal::Metrics,
        };
        self.written.lock().push((self.project.clone(), signal));
        Box::pin(async { Ok(()) })
    }
}

async fn project_fixture(sinks: Sinks) -> Fixture {
    let mut fixture =
        Fixture::with_traces(Publisher::default(), IntakeLimits::default(), true).await;
    let auth = ProducerAuthenticator::new(
        "https://o11y.example",
        AppTokenVerifier::new(
            reqwest::Client::new(),
            "https://o11y.example",
            fixture._server.uri().parse().unwrap(),
        ),
        fixture.repository.clone(),
        fixture.installation.clone(),
    )
    .unwrap();
    fixture.router = intake_router(
        auth,
        fixture.publisher.clone(),
        fixture.publisher.clone(),
        DisabledMetrics,
        Arc::new(sinks),
        IntakeLimits::default(),
    );
    fixture
}
fn project_request(path: &str, body: &'static [u8]) -> HttpRequest<Body> {
    HttpRequest::post(path)
        .header(header::CONTENT_TYPE, "application/x-protobuf")
        .header(header::AUTHORIZATION, "Bearer presented-token")
        .body(Body::from(body))
        .unwrap()
}

#[tokio::test]
async fn project_routes_write_with_the_presented_credential_for_the_named_project() {
    let sinks = Sinks::default();
    let fixture = project_fixture(sinks.clone()).await;
    for (path, body) in [
        ("/projects/proj_a/workloads/wl_collector/v1/logs", payload()),
        (
            "/projects/proj_b/v1/traces",
            super::grpc_tests::trace_payload(),
        ),
    ] {
        let response = fixture.send(project_request(path, body)).await;
        assert_eq!(response.status(), StatusCode::OK, "{path}");
    }
    assert_eq!(
        *sinks.opened.lock(),
        [
            (
                "proj_a".to_owned(),
                ProducerCredential::Platform {
                    workload: "wl_collector".into(),
                    token: "presented-token".into(),
                }
            ),
            (
                "proj_b".to_owned(),
                ProducerCredential::Spiral {
                    token: "presented-token".into(),
                }
            ),
        ]
    );
    assert_eq!(
        *sinks.written.lock(),
        [
            ("proj_a".to_owned(), Signal::Logs),
            ("proj_b".to_owned(), Signal::Traces)
        ]
    );
    // App sinks are untouched by Project sink requests.
    assert!(fixture.publisher.captured.lock().is_empty());
}

#[tokio::test]
async fn refused_credentials_mismatched_tables_and_unknown_signals_are_not_retried() {
    let refused = project_fixture(Sinks {
        error: Some(PublishError::Unauthorized),
        ..Sinks::default()
    })
    .await;
    status(
        refused
            .send(project_request(
                "/projects/proj_a/workloads/wl_collector/v1/logs",
                payload(),
            ))
            .await,
        StatusCode::UNAUTHORIZED,
    )
    .await;
    let unavailable = project_fixture(Sinks {
        error: Some(PublishError::Unavailable),
        ..Sinks::default()
    })
    .await;
    status(
        unavailable
            .send(project_request("/projects/proj_a/v1/logs", payload()))
            .await,
        StatusCode::SERVICE_UNAVAILABLE,
    )
    .await;
    let mismatched = project_fixture(Sinks {
        error: Some(PublishError::Mismatched),
        ..Sinks::default()
    })
    .await;
    let refusal = status(
        mismatched
            .send(project_request("/projects/proj_a/v1/logs", payload()))
            .await,
        StatusCode::UNPROCESSABLE_ENTITY,
    )
    .await;
    assert_eq!(refusal.code, Code::FailedPrecondition as i32);
    let sinks = Sinks::default();
    let fixture = project_fixture(sinks.clone()).await;
    status(
        fixture
            .send(project_request("/projects/proj_a/v1/profiles", payload()))
            .await,
        StatusCode::NOT_FOUND,
    )
    .await;
    assert!(sinks.opened.lock().is_empty());
}

#[tokio::test]
async fn grpc_names_the_project_in_metadata_and_never_with_an_app_sink() {
    let sinks = Sinks::default();
    let fixture = project_fixture(sinks.clone()).await;
    let (_server, channel) = serve(fixture.router.clone()).await;
    let request = |metadata: &[(&'static str, &str)]| {
        let mut request = tonic::Request::new(ExportLogsServiceRequest::decode(payload()).unwrap());
        request
            .metadata_mut()
            .insert("authorization", "Bearer presented-token".parse().unwrap());
        for (name, value) in metadata {
            request.metadata_mut().insert(*name, value.parse().unwrap());
        }
        request
    };
    LogsServiceClient::new(channel.clone())
        .export(request(&[
            ("x-o11y-project", "proj_a"),
            ("x-o11y-workload", "wl_collector"),
        ]))
        .await
        .unwrap();
    let both = LogsServiceClient::new(channel)
        .export(request(&[
            ("x-o11y-project", "proj_a"),
            ("x-o11y-sink-id", &fixture.snapshot.reference.id.to_string()),
        ]))
        .await
        .unwrap_err();
    assert_eq!(both.code(), tonic::Code::InvalidArgument);
    assert_eq!(
        *sinks.opened.lock(),
        [(
            "proj_a".to_owned(),
            ProducerCredential::Platform {
                workload: "wl_collector".into(),
                token: "presented-token".into(),
            }
        )]
    );
    assert_eq!(*sinks.written.lock(), [("proj_a".to_owned(), Signal::Logs)]);
}
