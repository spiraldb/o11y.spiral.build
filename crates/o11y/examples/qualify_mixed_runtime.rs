//! Bounded owned mixed-signal mechanics; independent installation reads are not human OAuth.
#[path = "support/runtime_fixture.rs"]
mod runtime_fixture;
#[path = "support/runtime_host.rs"]
mod runtime_host;
use std::{env, time::Duration};
#[tokio::main]
async fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.first().is_some_and(|v| v == "serve") {
        if let Err(error) = runtime_host::serve(&args[1..]).await {
            eprintln!("Mixed qualification failed: {error}");
            std::process::exit(1);
        }
        return;
    }
    match tokio::time::timeout(
        Duration::from_secs(300),
        runtime_fixture::command(args, runtime_fixture::Kind::Mixed),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("Mixed qualification failed: {error}");
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("Mixed qualification deadline; publication may be ambiguous");
            std::process::exit(1)
        }
    }
}
