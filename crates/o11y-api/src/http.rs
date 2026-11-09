//! Host-owned transport for the generated public application client.

use std::time::Duration;

use reqwest::redirect::Policy;
use reqwest_middleware::{ClientBuilder, ClientWithMiddleware, RequestBuilder};
use spiral_contract::retry::{EnforceRetries, RetryPolicy};

pub(crate) fn default_http_client() -> Result<ClientWithMiddleware, reqwest::Error> {
    let http = reqwest::Client::builder()
        .redirect(Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(60))
        .user_agent(concat!("o11y-rust/", env!("CARGO_PKG_VERSION")))
        .build()?;
    Ok(ClientBuilder::new(http)
        .with_init(|mut request: RequestBuilder| {
            request.extensions().get_or_insert(RetryPolicy::default());
            request
        })
        .with(EnforceRetries)
        .build())
}
