//! Project sinks as the intake writes them: each request's own credential, a Spiral token or a
//! platform token exchanged for the sink's producer Workload, writes its sink's Tables.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use o11y_auth::{AdmissionError, WorkloadTokens};
use o11y_ingest::{
    ProducerCredential, ProjectSinkRequest, ProjectSinkWrite, ProjectSinks, PublishError, Telemetry,
};
use o11y_model::SinkTag;
use o11y_storage::{ProjectSinkWriter, SinkTelemetry};
use parking_lot::Mutex;
use reqwest_middleware::ClientWithMiddleware;
use sha2::{Digest, Sha256};
use spiral::Client;
use spiral::auth::{Token, TokenSource};
use spiral::scandal::wire::CAPABILITY_AUDIENCE;
use url::Url;

use super::{RuntimeConfig, RuntimeError, publish_error};

/// The most sink writers held at once, each one credential's view of one Project sink.
const MAX_WRITERS: usize = 1024;
/// When the cache is full, writers unused this long go first; their credentials have likely
/// been renewed.
const WRITER_IDLE: Duration = Duration::from_secs(10 * 60);

/// The intake's Project sinks. Writers are held per (Project, sink tag, Spiral token), so a
/// request is only ever served with the authority it brought.
pub(super) struct HostedProjectSinks {
    tokens: WorkloadTokens,
    api: Url,
    auth: Url,
    scandal: Url,
    http: ClientWithMiddleware,
    writers: Mutex<HashMap<[u8; 32], HeldWriter>>,
}

struct HeldWriter {
    writer: Arc<ProjectSinkWriter>,
    used_at: Instant,
}

impl HostedProjectSinks {
    pub(super) fn new(
        config: &RuntimeConfig,
        http: ClientWithMiddleware,
    ) -> Result<Self, RuntimeError> {
        // Ingest resolves Tables through the stack API and writes segments through ScanDAL,
        // whose capability is narrowed from this token, so the token names both.
        let tokens = WorkloadTokens::new(
            http.clone(),
            &config.oauth_issuer,
            vec![
                CAPABILITY_AUDIENCE.to_owned(),
                config.oauth_resource.clone(),
            ],
        )
        .map_err(|_| RuntimeError::Configuration)?;
        Ok(Self {
            tokens,
            api: config.api.clone(),
            auth: config.auth.clone(),
            scandal: config.scandal.clone(),
            http,
            writers: Mutex::new(HashMap::new()),
        })
    }

    async fn spiral_token(&self, credential: ProducerCredential) -> Result<Token, PublishError> {
        match credential {
            ProducerCredential::Spiral { token } => Ok(Token::from(token)),
            ProducerCredential::Platform { workload, token } => self
                .tokens
                .token(&workload, &token)
                .await
                .map_err(|error| match error {
                    AdmissionError::Unauthorized => PublishError::Unauthorized,
                    _ => PublishError::Unavailable,
                }),
        }
    }

    fn writer(
        &self,
        project: &str,
        tag: &SinkTag,
        token: Token,
    ) -> Result<Arc<ProjectSinkWriter>, PublishError> {
        let mut key = Sha256::new();
        key.update(project.as_bytes());
        key.update([0]);
        key.update(tag.as_str().as_bytes());
        key.update([0]);
        key.update(token.expose_secret().as_bytes());
        let key: [u8; 32] = key.finalize().into();
        let now = Instant::now();
        if let Some(held) = self.writers.lock().get_mut(&key) {
            held.used_at = now;
            return Ok(Arc::clone(&held.writer));
        }
        let client = Client::builder()
            .api_url(self.api.as_str())
            .auth_url(self.auth.as_str())
            .scandal_url(self.scandal.as_str())
            .http_client(self.http.clone())
            .token_source(TokenSource::fixed(token))
            .wait_for_usage_on_drop(false)
            .build()
            .map_err(|_| PublishError::Unavailable)?;
        let project = client
            .project(project)
            .map_err(|_| PublishError::NotFound)?;
        let built = Arc::new(ProjectSinkWriter::new(project, tag.clone()));
        // No Client is dropped inside the lock: evicted writers leave it first.
        let (selected, evicted) = {
            let mut writers = self.writers.lock();
            let mut evicted = Vec::new();
            if writers.len() >= MAX_WRITERS {
                let idle = writers
                    .iter()
                    .filter(|(_, held)| now.saturating_duration_since(held.used_at) >= WRITER_IDLE)
                    .map(|(key, _)| *key)
                    .collect::<Vec<_>>();
                evicted.extend(idle.iter().filter_map(|key| writers.remove(key)));
                if writers.len() >= MAX_WRITERS {
                    let oldest = writers
                        .iter()
                        .min_by_key(|(_, held)| held.used_at)
                        .map(|(key, _)| *key);
                    evicted.extend(oldest.and_then(|key| writers.remove(&key)));
                }
            }
            let held = writers.entry(key).or_insert(HeldWriter {
                writer: built,
                used_at: now,
            });
            (Arc::clone(&held.writer), evicted)
        };
        drop(evicted);
        Ok(selected)
    }
}

impl ProjectSinks for HostedProjectSinks {
    fn open(
        &self,
        request: ProjectSinkRequest,
    ) -> BoxFuture<'_, Result<Arc<dyn ProjectSinkWrite>, PublishError>> {
        Box::pin(async move {
            let token = self.spiral_token(request.credential).await?;
            let writer = self.writer(&request.project, &request.tag, token)?;
            Ok(Arc::new(SinkWriter(writer)) as Arc<dyn ProjectSinkWrite>)
        })
    }
}

struct SinkWriter(Arc<ProjectSinkWriter>);

impl ProjectSinkWrite for SinkWriter {
    fn write(&self, telemetry: Telemetry) -> BoxFuture<'_, Result<(), PublishError>> {
        Box::pin(async move {
            let telemetry = match &telemetry {
                Telemetry::Logs(logs) => SinkTelemetry::Logs(logs),
                Telemetry::Traces(traces) => SinkTelemetry::Traces(traces),
                Telemetry::Metrics(metrics) => SinkTelemetry::Metrics(metrics),
            };
            self.0.write(telemetry).await.map_err(publish_error)
        })
    }
}
