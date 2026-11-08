use std::env;
use std::error::Error;

use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    if env::args_os().nth(1).is_some() {
        return Err("no command-line modes are implemented; run o11y without arguments".into());
    }
    let bind = env::var("O11Y_BIND").unwrap_or_else(|_| "127.0.0.1:8080".to_owned());
    let router = o11y::runtime::configured_router()
        .await?
        .unwrap_or_else(o11y::router);
    let listener = TcpListener::bind(&bind).await?;
    eprintln!("o11y listening on {}", listener.local_addr()?);
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown())
        .await?;
    Ok(())
}

async fn shutdown() {
    if let Err(error) = tokio::signal::ctrl_c().await {
        eprintln!("could not listen for shutdown: {error}");
    }
}
