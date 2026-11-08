//! Opt-in configured Linux intake proof; exact historical live source remains in f7849f2.
#[path = "support/runtime_fixture.rs"]
mod runtime_fixture;
use std::{env, time::Duration};
#[tokio::main]
async fn main() {
    match tokio::time::timeout(
        Duration::from_secs(180),
        runtime_fixture::command(env::args().skip(1).collect(), runtime_fixture::Kind::Linux),
    )
    .await
    {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            eprintln!("Linux qualification failed: {error}");
            std::process::exit(1)
        }
        Err(_) => {
            eprintln!("Linux qualification deadline; publication may be ambiguous");
            std::process::exit(1)
        }
    }
}
