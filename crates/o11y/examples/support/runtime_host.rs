//! Trusted test-host composition only. Canonical platform origins and credentials are unchanged.
use std::{
    env,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    time::{SystemTime, UNIX_EPOCH},
};

use async_trait::async_trait;
use axum::http::{Extensions, Response as HttpResponse, StatusCode};
use parking_lot::Mutex;
use reqwest::{Method, Request, Response};
use reqwest_middleware::{ClientBuilder, Middleware, Next};
use spiral::http::default_http_client;
use spiral_contract::retry::RetryPolicy;
use tokio::net::TcpListener;

struct PublicationFault {
    project: String,
    toggle: PathBuf,
    evidence: Mutex<fs::File>,
}
impl PublicationFault {
    fn record(&self, event: &str) {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        // Static event name and timestamp only: never headers, payloads or upstream errors.
        let _ = writeln!(
            self.evidence.lock(),
            "{{\"{event}\":true,\"time_unix_nanos\":\"{time}\"}}"
        );
    }
    fn matches(&self, request: &Request) -> bool {
        request.method() == Method::POST
            && request.url().scheme() == "https"
            && request.url().host_str() == Some("api.spiraldb.dev")
            && request.url().port_or_known_default() == Some(443)
            && request.url().query().is_none()
            && request.url().path()
                == format!("/api/catalog/projects/{}/operations/publish", self.project)
    }
}
#[async_trait]
impl Middleware for PublicationFault {
    async fn handle(
        &self,
        request: Request,
        extensions: &mut Extensions,
        next: Next<'_>,
    ) -> reqwest_middleware::Result<Response> {
        if self.matches(&request) && self.toggle.is_file() {
            let lose_response_after_commit =
                fs::read(&self.toggle).is_ok_and(|value| value == b"after");
            if lose_response_after_commit {
                let response = next.run(request, extensions).await?;
                if response.status() != StatusCode::OK {
                    return Ok(response);
                }
                self.record("catalog_response_lost_after_200");
            } else {
                self.record("catalog_publish_rejected");
            }
            let mut response = HttpResponse::new(Vec::<u8>::new());
            *response.status_mut() = StatusCode::SERVICE_UNAVAILABLE;
            return Ok(response.into());
        }
        next.run(request, extensions).await
    }
}

pub(super) async fn serve(args: &[String]) -> Result<(), &'static str> {
    if args.len() != 3
        || !args[0].starts_with("o11y-fixture-")
        || !args[0]
            .bytes()
            .all(|v| v.is_ascii_alphanumeric() || v == b'-')
    {
        return Err("serve requires exact owned Project, private toggle and event path");
    }
    let evidence = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&args[2])
        .map_err(|_| "event file unavailable")?;
    let fault = PublicationFault {
        project: args[0].clone(),
        toggle: PathBuf::from(&args[1]),
        evidence: Mutex::new(evidence),
    };
    let http = ClientBuilder::from_client(default_http_client().map_err(|_| "HTTP setup failed")?)
        // Test phase has one SDK transport attempt per app request. Collector owns bounded retries.
        .with_init(|mut request: reqwest_middleware::RequestBuilder| {
            request.extensions().insert(RetryPolicy::no_retries());
            request
        })
        .with(fault)
        .build();
    let router = o11y::runtime::configured_router_with_http(http)
        .await
        .map_err(|_| "host runtime setup failed")?
        .ok_or("explicit configuration required")?;
    let bind = env::var("O11Y_BIND").map_err(|_| "explicit loopback bind required")?;
    let address: std::net::SocketAddr = bind.parse().map_err(|_| "invalid bind")?;
    if !address.ip().is_loopback() {
        return Err("loopback bind required");
    }
    let listener = TcpListener::bind(address)
        .await
        .map_err(|_| "host bind failed")?;
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            if let Ok(mut signal) =
                tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            {
                signal.recv().await;
            }
        })
        .await
        .map_err(|_| "host serve failed")
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;
    #[test]
    fn only_exact_public_owned_catalog_publish_matches() {
        let path = env::temp_dir().join(format!("o11y-publication-fault-{}", Uuid::new_v4()));
        let file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .unwrap();
        let fault = PublicationFault {
            project: "o11y-fixture-test".into(),
            toggle: path.clone(),
            evidence: Mutex::new(file),
        };
        for (method, url, expected) in [
            (
                Method::POST,
                "https://api.spiraldb.dev/api/catalog/projects/o11y-fixture-test/operations/publish",
                true,
            ),
            (
                Method::GET,
                "https://api.spiraldb.dev/api/catalog/projects/o11y-fixture-test/operations/publish",
                false,
            ),
            (
                Method::POST,
                "https://api.spiraldb.dev/api/catalog/projects/other/operations/publish",
                false,
            ),
            (
                Method::POST,
                "https://evil.invalid/api/catalog/projects/o11y-fixture-test/operations/publish",
                false,
            ),
            (
                Method::POST,
                "http://api.spiraldb.dev/api/catalog/projects/o11y-fixture-test/operations/publish",
                false,
            ),
            (
                Method::POST,
                "https://api.spiraldb.dev/api/catalog/projects/o11y-fixture-test/operations/publish?x=1",
                false,
            ),
        ] {
            assert_eq!(
                fault.matches(&Request::new(method, url.parse().unwrap())),
                expected
            );
        }
        fs::remove_file(path).unwrap();
    }
}
