//! Explicit configured local/proxy runtime. No fixtures or personal credential discovery.
use std::env;
use std::error::Error;

use o11y::runtime::{RuntimeError, configured_router};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let router = configured_router()
        .await?
        .ok_or(RuntimeError::Configuration)?;
    let listener =
        TcpListener::bind(env::var("O11Y_BIND").unwrap_or_else(|_| "127.0.0.1:8080".into()))
            .await?;
    axum::serve(listener, router)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
