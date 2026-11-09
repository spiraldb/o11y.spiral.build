//! Generated application API values, interface, and HTTP adapters.

#[expect(
    clippy::result_large_err,
    reason = "Generated clients use the platform's typed CallError; their signatures are defined by the shared generator"
)]
pub mod client;
mod http;
pub mod objects;
pub mod server;
pub mod service;

pub use client::O11yClient;
pub use service::O11yApi;
