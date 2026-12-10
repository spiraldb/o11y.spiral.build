use super::*;
use aws_lc_rs::rand::SystemRandom;
use aws_lc_rs::rsa::KeySize;
use aws_lc_rs::signature::{
    ECDSA_P256_SHA256_FIXED_SIGNING, EcdsaKeyPair, KeyPair as _, RSA_PKCS1_SHA256, RsaKeyPair,
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use o11y_model::{
    ClientId, ContractVersion, CurrentSink, OrgId, ProcessingRevision, Signal, SignalDestination,
    SinkReference, SinkRevision, TableId,
};
use serde_json::{Value, json};
use spiral::api::apps::objects::{
    Installation as PlatformInstallation, InstallationDetails, InstallationGrant,
    InstallationProjects, InstallationStatus,
};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicUsize, Ordering},
};
use uuid::Uuid;
use wiremock::{
    Mock, MockServer, ResponseTemplate,
    matchers::{header, method, path},
};

/// The audience Spiral assigns the app: `<stack API>/apps/<app_id>`.
const APP_AUDIENCE: &str = "https://api.example/apps/client_o11y";

#[derive(Clone)]
struct Repository(Arc<Mutex<CurrentSink>>);
impl SinkRepository for Repository {
    fn current(&self, _: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        let result = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(result) })
    }
    fn retained(&self, _: SinkReference) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        Box::pin(async { Err(DomainError::Unsupported) })
    }
}
#[derive(Clone)]
struct Installation(Arc<Mutex<Result<InstallationPermit, AdmissionError>>>);
impl InstallationAdmission for Installation {
    fn current<'a>(
        &'a self,
        _: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>> {
        let result = self.0.lock().unwrap().clone();
        Box::pin(async move { result })
    }
}
struct Fixture {
    server: MockServer,
    rsa: RsaKeyPair,
    ec: EcdsaKeyPair,
    repo: Repository,
    installation: Installation,
    auth: ProducerAuthenticator<Repository, Installation>,
    sink: SinkId,
}
impl Fixture {
    async fn new() -> Self {
        let server = MockServer::start().await;
        let rsa = RsaKeyPair::generate(KeySize::Rsa2048).unwrap();
        let ec = EcdsaKeyPair::generate(&ECDSA_P256_SHA256_FIXED_SIGNING).unwrap();
        let point = ec.public_key().as_ref();
        Mock::given(method("GET"))
            .and(path("/.well-known/openid-configuration"))
            .respond_with(ResponseTemplate::new(200).set_body_json(
                json!({"issuer":server.uri(),"jwks_uri":format!("{}/keys",server.uri()),"token_endpoint":format!("{}/oauth/token",server.uri())}),
            ))
            .mount(&server)
            .await;
        Mock::given(method("GET")).and(path("/keys"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys":[
                {"kty":"RSA","kid":"rsa","alg":"RS256","n":URL_SAFE_NO_PAD.encode(rsa.public_key().modulus().big_endian_without_leading_zero()),"e":URL_SAFE_NO_PAD.encode(rsa.public_key().exponent().big_endian_without_leading_zero())},
                {"kty":"EC","kid":"ec","crv":"P-256","x":URL_SAFE_NO_PAD.encode(&point[1..33]),"y":URL_SAFE_NO_PAD.encode(&point[33..])}
            ]}))).mount(&server).await;
        let scope = InstallationScope {
            organization_id: OrgId::from("org_fixture"),
            installation_id: ClientId::from("inst_fixture"),
        };
        let sink = SinkId(Uuid::new_v4());
        let repo = Repository(Arc::new(Mutex::new(CurrentSink {
            lifecycle: SinkLifecycle::Active,
            snapshot: SinkSnapshot {
                version: ContractVersion::V1,
                reference: SinkReference {
                    id: sink.clone(),
                    revision: SinkRevision(1u64.into()),
                },
                installation: scope.clone(),
                allowed_producer_ids: vec![WorkloadId::from("work_fixture")],
                destinations: vec![SignalDestination {
                    signal: Signal::Logs,
                    table_id: TableId(Uuid::new_v4()),
                    processing: ProcessingRevision {
                        schema: Uuid::new_v4(),
                        processor: Uuid::new_v4(),
                    },
                }],
            },
        })));
        let installation = Installation(Arc::new(Mutex::new(Ok(InstallationPermit {
            scope,
            approved: None,
            expires_at_unix_nanos: now().unwrap() + 600_000_000_000,
        }))));
        let verifier = AppTokenVerifier::new(
            reqwest::Client::new(),
            "https://o11y.example",
            Url::parse(&server.uri()).unwrap(),
        );
        let assigned = AppTokenVerifier::new(
            reqwest::Client::new(),
            APP_AUDIENCE,
            Url::parse(&server.uri()).unwrap(),
        );
        let auth = ProducerAuthenticator::new(
            "https://o11y.example",
            verifier,
            repo.clone(),
            installation.clone(),
        )
        .unwrap()
        .with_app_audience(assigned)
        .unwrap();
        Self {
            server,
            rsa,
            ec,
            repo,
            installation,
            auth,
            sink,
        }
    }
    fn claims(&self) -> Value {
        json!({"iss":self.server.uri(),"sub":"work_fixture","client_id":"work_fixture","org_id":"org_fixture","aud":"https://o11y.example","exp":now().unwrap()/1_000_000_000+300})
    }
    fn token(&self, claims: &Value, ec: bool) -> String {
        self.token_named(claims, ec, if ec { "ec" } else { "rsa" })
    }
    fn token_named(&self, claims: &Value, ec: bool, kid: &str) -> String {
        let header = json!({"alg":if ec {"ES256"} else {"RS256"},"kid":kid});
        let input = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature = if ec {
            self.ec
                .sign(&SystemRandom::new(), input.as_bytes())
                .unwrap()
                .as_ref()
                .to_vec()
        } else {
            let mut signature = vec![0; self.rsa.public_modulus_len()];
            self.rsa
                .sign(
                    &RSA_PKCS1_SHA256,
                    &SystemRandom::new(),
                    input.as_bytes(),
                    &mut signature,
                )
                .unwrap();
            signature
        };
        format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature))
    }
    async fn check(&self, claims: &Value) -> Result<VerifiedProducer, AdmissionError> {
        self.auth
            .authenticate(self.sink.clone(), &self.token(claims, false))
            .await
    }
}

#[tokio::test]
async fn real_sdk_verifies_both_algorithms_and_renewed_tokens() {
    let f = Fixture::new().await;
    for ec in [false, true] {
        let verified = f
            .auth
            .authenticate(f.sink.clone(), &f.token(&f.claims(), ec))
            .await
            .unwrap();
        assert_eq!(
            verified.audience().producer_id,
            WorkloadId::from("work_fixture")
        );
    }
    let mut renewed = f.claims();
    renewed["exp"] = json!(now().unwrap() / 1_000_000_000 + 500);
    f.check(&renewed).await.unwrap();
}

#[tokio::test]
async fn exact_audience_identity_and_strict_expiry() {
    let f = Fixture::new().await;
    let base = f.claims();
    let audience = base["aud"].as_str().unwrap();
    for invalid in [
        format!("https://o11y.example/sinks/{}", f.sink),
        format!("{audience}/child"),
        format!("{audience}?query=1"),
        format!("{audience}#fragment"),
        format!("{audience}suffix"),
        format!("{audience}/"),
        "https://other.example/sinks/a".into(),
    ] {
        let mut claims = base.clone();
        claims["aud"] = json!(invalid);
        assert_eq!(f.check(&claims).await, Err(AdmissionError::Unauthorized));
    }
    for (key, value) in [
        ("sub", json!("user_fixture")),
        ("client_id", json!("work_other")),
        ("iss", json!("https://wrong.example")),
        ("exp", json!(now().unwrap() / 1_000_000_000 - 1)),
        ("aud", json!([audience, "https://other.example"])),
    ] {
        let mut claims = base.clone();
        claims[key] = value;
        assert_eq!(f.check(&claims).await, Err(AdmissionError::Unauthorized));
    }
    let mut claims = base.clone();
    claims.as_object_mut().unwrap().remove("org_id");
    assert_eq!(f.check(&claims).await, Err(AdmissionError::NotFound));
    claims["org_id"] = json!("org_other");
    assert_eq!(f.check(&claims).await, Err(AdmissionError::NotFound));
    let mut claims = base.clone();
    claims["sub"] = json!("work_other");
    claims["client_id"] = json!("work_other");
    assert_eq!(f.check(&claims).await, Err(AdmissionError::NotFound));
    let mut token = f.token(&base, false);
    token.push('x');
    assert_eq!(
        f.auth.authenticate(f.sink.clone(), &token).await,
        Err(AdmissionError::Unauthorized)
    );
}

#[tokio::test]
async fn assigned_app_audience_or_legacy_origin_but_only_one() {
    let f = Fixture::new().await;
    for audience in [
        json!(APP_AUDIENCE),
        json!([APP_AUDIENCE]),
        json!("https://o11y.example"),
    ] {
        let mut claims = f.claims();
        claims["aud"] = audience;
        f.check(&claims).await.unwrap();
    }
    for invalid in [
        json!("https://api.example/apps/client_other"),
        json!("https://other.example/apps/client_o11y"),
        json!("https://api.example/apps/client_o11y/mcp"),
        json!(format!("{APP_AUDIENCE}/")),
        json!(format!("{APP_AUDIENCE}?query=1")),
        json!("https://api.example"),
        json!([APP_AUDIENCE, "https://o11y.example"]),
        json!([APP_AUDIENCE, "https://api.example/apps/client_other"]),
    ] {
        let mut claims = f.claims();
        claims["aud"] = invalid;
        assert_eq!(f.check(&claims).await, Err(AdmissionError::Unauthorized));
    }
    // Every other check still applies to the assigned audience.
    let mut claims = f.claims();
    claims["aud"] = json!(APP_AUDIENCE);
    claims["sub"] = json!("work_other");
    claims["client_id"] = json!("work_other");
    assert_eq!(f.check(&claims).await, Err(AdmissionError::NotFound));
    claims["sub"] = json!("user_fixture");
    claims["client_id"] = json!("user_fixture");
    assert_eq!(f.check(&claims).await, Err(AdmissionError::Unauthorized));
}

#[test]
fn assigned_app_audience_must_be_an_exact_app_url() {
    let verifier = |audience: &str| {
        AppTokenVerifier::new(
            reqwest::Client::new(),
            audience,
            Url::parse("https://auth.example").unwrap(),
        )
    };
    let installation = Installation(Arc::new(Mutex::new(Err(AdmissionError::NotFound))));
    let repository = Repository(Arc::new(Mutex::new(CurrentSink {
        lifecycle: SinkLifecycle::Deleted,
        snapshot: SinkSnapshot {
            version: ContractVersion::V1,
            reference: SinkReference {
                id: SinkId(Uuid::new_v4()),
                revision: SinkRevision(1u64.into()),
            },
            installation: InstallationScope {
                organization_id: OrgId::from("org_fixture"),
                installation_id: ClientId::from("inst_fixture"),
            },
            allowed_producer_ids: vec![],
            destinations: vec![],
        },
    })));
    let base = || {
        ProducerAuthenticator::new(
            "https://o11y.example",
            verifier("https://o11y.example"),
            repository.clone(),
            installation.clone(),
        )
        .unwrap()
    };
    base().with_app_audience(verifier(APP_AUDIENCE)).unwrap();
    for invalid in [
        "https://o11y.example",
        "https://api.example",
        "https://api.example/apps/",
        "https://api.example/apps/client_o11y/",
        "https://api.example/apps/client_o11y/mcp",
        "https://api.example/apps/client_o11y?x=1",
        "https://user@api.example/apps/client_o11y",
        "ftp://api.example/apps/client_o11y",
        "not a url",
    ] {
        assert!(
            base().with_app_audience(verifier(invalid)).is_err(),
            "{invalid}"
        );
    }
}

#[tokio::test]
async fn fresh_lifecycle_and_installation_admission_conceal_denials() {
    let f = Fixture::new().await;
    let claims = f.claims();
    assert!(claims.get("inst").is_none());
    f.check(&claims).await.unwrap();
    for lifecycle in [
        SinkLifecycle::Suspended,
        SinkLifecycle::Deleted,
        SinkLifecycle::Uninstalled,
    ] {
        f.repo.0.lock().unwrap().lifecycle = lifecycle;
        assert_eq!(f.check(&claims).await, Err(AdmissionError::NotFound));
    }
    f.repo.0.lock().unwrap().lifecycle = SinkLifecycle::Active;
    for denial in [AdmissionError::NotFound, AdmissionError::Unavailable] {
        *f.installation.0.lock().unwrap() = Err(denial);
        assert_eq!(f.check(&claims).await, Err(denial));
    }
    let scope = f.repo.0.lock().unwrap().snapshot.installation.clone();
    *f.installation.0.lock().unwrap() = Ok(InstallationPermit {
        scope,
        approved: None,
        expires_at_unix_nanos: 1,
    });
    assert_eq!(f.check(&claims).await, Err(AdmissionError::NotFound));
}

#[tokio::test]
async fn unavailable_keys_are_distinct_and_errors_are_opaque() {
    let f = Fixture::new().await;
    f.server.reset().await;
    assert_eq!(f.check(&f.claims()).await, Err(AdmissionError::Unavailable));
    assert_eq!(AdmissionError::Unavailable.http_status(), 503);
    assert_eq!(
        format!("{:?}", AdmissionError::Unauthorized),
        "Unauthorized"
    );
}

#[tokio::test]
async fn unknown_rotated_key_is_refetched_after_sdk_rate_limit() {
    let f = Fixture::new().await;
    let claims = f.claims();
    f.check(&claims).await.unwrap();
    let rotated = f.token_named(&claims, false, "rotated");
    // A cached verifier will not hammer discovery for every unknown kid.
    assert_eq!(
        f.auth.authenticate(f.sink.clone(), &rotated).await,
        Err(AdmissionError::Unauthorized)
    );
    Mock::given(method("GET")).and(path("/keys"))
        .respond_with(ResponseTemplate::new(200).set_body_json(json!({"keys":[{
            "kty":"RSA","kid":"rotated","alg":"RS256",
            "n":URL_SAFE_NO_PAD.encode(f.rsa.public_key().modulus().big_endian_without_leading_zero()),
            "e":URL_SAFE_NO_PAD.encode(f.rsa.public_key().exponent().big_endian_without_leading_zero())
        }]})))
        .with_priority(1).mount(&f.server).await;
    tokio::time::sleep(std::time::Duration::from_secs(10)).await;
    f.auth.authenticate(f.sink.clone(), &rotated).await.unwrap();
}

struct CountingRepository {
    repo: Repository,
    reads: Arc<AtomicUsize>,
}
impl SinkRepository for CountingRepository {
    fn current(&self, sink: SinkId) -> BoxFuture<'_, Result<CurrentSink, DomainError>> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        self.repo.current(sink)
    }
    fn retained(
        &self,
        reference: SinkReference,
    ) -> BoxFuture<'_, Result<SinkSnapshot, DomainError>> {
        self.repo.retained(reference)
    }
}
struct UpdatingInstallation {
    repo: Repository,
    checked: Arc<Mutex<Option<SinkSnapshot>>>,
}
impl InstallationAdmission for UpdatingInstallation {
    fn current<'a>(
        &'a self,
        snapshot: &'a SinkSnapshot,
    ) -> BoxFuture<'a, Result<InstallationPermit, AdmissionError>> {
        Box::pin(async move {
            *self.checked.lock().unwrap() = Some(snapshot.clone());
            let mut current = self.repo.0.lock().unwrap();
            current.snapshot.reference.revision = SinkRevision(2u64.into());
            current.snapshot.destinations[0].table_id = TableId(Uuid::new_v4());
            Ok(InstallationPermit {
                scope: snapshot.installation.clone(),
                approved: None,
                expires_at_unix_nanos: now()? + 60_000_000_000,
            })
        })
    }
}

#[tokio::test]
async fn admission_preserves_checked_snapshot_when_current_changes_during_gate() {
    let f = Fixture::new().await;
    let original = f.repo.0.lock().unwrap().snapshot.clone();
    let reads = Arc::new(AtomicUsize::new(0));
    let checked = Arc::new(Mutex::new(None));
    let auth = ProducerAuthenticator::new(
        "https://o11y.example",
        AppTokenVerifier::new(
            reqwest::Client::new(),
            "https://o11y.example",
            Url::parse(&f.server.uri()).unwrap(),
        ),
        CountingRepository {
            repo: f.repo.clone(),
            reads: reads.clone(),
        },
        UpdatingInstallation {
            repo: f.repo.clone(),
            checked: checked.clone(),
        },
    )
    .unwrap();
    let admitted = auth
        .authenticate_sink(f.sink.clone(), &f.token(&f.claims(), false))
        .await
        .unwrap();
    assert_eq!(reads.load(Ordering::SeqCst), 1);
    assert_eq!(*checked.lock().unwrap(), Some(original.clone()));
    assert_eq!(admitted.snapshot(), &original);
    assert_eq!(
        admitted.producer().audience().sink_id,
        original.reference.id
    );
    let newer = &f.repo.0.lock().unwrap().snapshot;
    assert_ne!(admitted.snapshot().reference, newer.reference);
    assert_ne!(admitted.snapshot().destinations, newer.destinations);
}

const FIXTURE_INSTALLATION_PATH: &str = "/api/apps/self/installations/inst_fixture";
const FIXTURE_APPLICATION_BEARER: &str = "local-application-fixture";

fn live_provider(server: &MockServer) -> SpiralInstallationAdmission {
    SpiralInstallationAdmission::new(
        spiral::Client::builder()
            .api_url(server.uri())
            .bearer_token(FIXTURE_APPLICATION_BEARER)
            .build()
            .unwrap(),
        ClientId::from("client_o11y"),
    )
}
fn installation_details(snapshot: &SinkSnapshot) -> InstallationDetails {
    let grant = InstallationGrant {
        projects: InstallationProjects {
            all: false,
            project_ids: vec![],
        },
        scopes: vec!["tables:write".into()],
    };
    InstallationDetails {
        api_url: "https://api.example".into(),
        configuration_url: None,
        installation: PlatformInstallation {
            id: snapshot.installation.installation_id.to_string(),
            organization_id: snapshot.installation.organization_id.to_string(),
            application_id: "client_o11y".into(),
            status: InstallationStatus::Active,
            approved: Some(grant.clone()),
            requested: grant,
            logo_url: None,
        },
    }
}
async fn mount_installation(server: &MockServer, details: InstallationDetails) {
    Mock::given(method("GET"))
        .and(path(FIXTURE_INSTALLATION_PATH))
        .and(header(
            "authorization",
            format!("Bearer {FIXTURE_APPLICATION_BEARER}"),
        ))
        .respond_with(ResponseTemplate::new(200).set_body_json(details))
        .expect(1)
        .mount(server)
        .await;
}
#[tokio::test]
async fn live_provider_uses_generated_clients_and_rechecks_revocation() {
    let f = Fixture::new().await;
    let mut snapshot = f.repo.0.lock().unwrap().snapshot.clone();
    // Admission does not preflight resource grants; the synchronous writer does that.
    let mut metrics = snapshot.destinations[0].clone();
    metrics.signal = Signal::Metrics;
    metrics.table_id = TableId(Uuid::new_v4());
    snapshot.destinations.push(metrics);
    let server = MockServer::start().await;
    let provider = live_provider(&server);
    let mut active = installation_details(&snapshot);
    active
        .installation
        .requested
        .scopes
        .push("catalog:write".into());
    let approved = active.installation.approved.clone();
    mount_installation(&server, active).await;
    let before = now().unwrap();
    let permit = provider.current(&snapshot).await.unwrap();
    assert_eq!(permit.scope, snapshot.installation);
    assert_eq!(permit.approved, approved);
    assert!(permit.expires_at_unix_nanos >= before + 5_000_000_000);
    assert!(permit.expires_at_unix_nanos <= now().unwrap() + 5_000_000_000);
    assert_eq!(server.received_requests().await.unwrap().len(), 1);
    server.reset().await;
    let mut inactive = installation_details(&snapshot);
    inactive.installation.status = InstallationStatus::Suspended;
    mount_installation(&server, inactive).await;
    assert_eq!(
        provider.current(&snapshot).await,
        Err(AdmissionError::NotFound)
    );
}

#[tokio::test]
async fn live_provider_conceals_inactive_or_mismatched_installations() {
    let f = Fixture::new().await;
    let snapshot = f.repo.0.lock().unwrap().snapshot.clone();
    let server = MockServer::start().await;
    let provider = live_provider(&server);
    for mode in 0..6 {
        server.reset().await;
        let mut details = installation_details(&snapshot);
        match mode {
            0 => details.installation.status = InstallationStatus::Suspended,
            1 => details.installation.status = InstallationStatus::Requested,
            2 => details.installation.id = "inst_other".into(),
            3 => details.installation.organization_id = "org_other".into(),
            4 => details.installation.application_id = "client_other".into(),
            _ => details.installation.status = InstallationStatus::Unknown("removed".into()),
        }
        mount_installation(&server, details).await;
        assert_eq!(
            provider.current(&snapshot).await,
            Err(AdmissionError::NotFound)
        );
        assert_eq!(server.received_requests().await.unwrap().len(), 1);
    }
}

#[tokio::test]
async fn live_provider_maps_missing_denied_and_dependency_failures_without_details() {
    let f = Fixture::new().await;
    let snapshot = f.repo.0.lock().unwrap().snapshot.clone();
    let server = MockServer::start().await;
    let provider = live_provider(&server);
    for status in [401, 403, 404, 429, 500, 503] {
        server.reset().await;
        Mock::given(method("GET"))
            .and(path(FIXTURE_INSTALLATION_PATH))
            .respond_with(
                ResponseTemplate::new(status).set_body_string("sensitive upstream diagnostic"),
            )
            .mount(&server)
            .await;
        let expected = if status < 429 {
            AdmissionError::NotFound
        } else {
            AdmissionError::Unavailable
        };
        assert_eq!(provider.current(&snapshot).await, Err(expected));
    }
}

#[tokio::test]
async fn static_token_requires_each_sinks_current_producer_grant() {
    let f = Fixture::new().await;
    let token = f.token(&f.claims(), true);
    let other = SinkId(Uuid::new_v4());
    {
        let mut current = f.repo.0.lock().unwrap();
        current.snapshot.reference.id = other.clone();
        current.snapshot.allowed_producer_ids = vec![WorkloadId::from("work_other")];
    }
    assert!(matches!(
        f.auth.authenticate_sink(other.clone(), &token).await,
        Err(AdmissionError::NotFound)
    ));
    f.repo.0.lock().unwrap().snapshot.allowed_producer_ids = vec![WorkloadId::from("work_fixture")];
    let admitted = f
        .auth
        .authenticate_sink(other.clone(), &token)
        .await
        .unwrap();
    assert_eq!(admitted.snapshot().reference.id, other);
}
