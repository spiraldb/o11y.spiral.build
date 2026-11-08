//! Application service composition. Only process liveness is implemented at this stage.

use std::sync::Arc;

use async_trait::async_trait;
use axum::Router;
use o11y_api::O11yApi;
use o11y_api::objects::{HealthResponse, HealthStatus, O11yError};
use o11y_api::server;
use spiral_contract::call::CallError;

struct Application;

#[async_trait]
impl O11yApi for Application {
    async fn get_health(&self) -> Result<HealthResponse, CallError<O11yError>> {
        Ok(HealthResponse {
            status: HealthStatus::Alive,
            version: env!("CARGO_PKG_VERSION").to_owned(),
        })
    }
}

/// Compose generated resource routers. Authentication and data routes are deliberately absent.
pub fn router() -> Router {
    server::router(Arc::new(Application))
}

#[cfg(test)]
mod tests {
    use axum::body::{Body, to_bytes};
    use axum::http::{Request, StatusCode};
    use o11y_api::objects::HealthStatus;
    use o11y_api::{O11yApi as _, O11yClient};
    use tokio::net::TcpListener;
    use tower::ServiceExt as _;

    use super::router;

    #[tokio::test]
    async fn generated_client_reads_liveness_over_http() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let server = tokio::spawn(async move { axum::serve(listener, router()).await.unwrap() });
        let client = O11yClient::new(&format!("http://{address}")).unwrap();
        let response = client.get_health().await.unwrap();
        assert_eq!(response.status, HealthStatus::Alive);
        assert_eq!(response.version, env!("CARGO_PKG_VERSION"));
        server.abort();
    }

    #[tokio::test]
    async fn unimplemented_tenant_routes_do_not_claim_success() {
        let response = router()
            .oneshot(Request::get("/api/sinks").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert!(
            to_bytes(response.into_body(), 1024)
                .await
                .unwrap()
                .is_empty()
        );
    }
}
