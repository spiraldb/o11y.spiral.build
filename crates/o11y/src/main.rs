use std::env;
use std::error::Error;

use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> Result<(), Box<dyn Error + Send + Sync>> {
    let provider = o11y::self_trace::init()?;
    let result = run().await;
    if let Some(provider) = provider
        && provider
            .shutdown_with_timeout(std::time::Duration::from_secs(3))
            .is_err()
    {
        eprintln!("self tracing shutdown incomplete");
    }
    result
}

async fn run() -> Result<(), Box<dyn Error + Send + Sync>> {
    let mut arguments = env::args_os().skip(1);
    if let Some(mode) = arguments.next() {
        match mode.to_str().filter(|_| arguments.next().is_none()) {
            Some("rules-worker") => o11y::runtime::run_configured_rules_worker(shutdown()).await?,
            _ => return Err("usage: o11y [rules-worker]".into()),
        }
        return Ok(());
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
    let interrupt = async {
        if let Err(error) = tokio::signal::ctrl_c().await {
            eprintln!("could not listen for shutdown: {error}");
        }
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut signal) => {
                signal.recv().await;
            }
            Err(error) => eprintln!("could not listen for SIGTERM: {error}"),
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = interrupt => {},
        _ = terminate => {},
    }
}
