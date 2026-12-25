//! `fetch`: the trait code takes so that a test can answer for the network, and [`HttpFetch`],
//! which does what Node's own `fetch` does.
//!
//! The signal covers the whole exchange, as in JavaScript: the wait for the answer and every read
//! of its body.
//!
//! Piece: TRIGGERS. See rust/PORTING.md.

mod certificates;
mod client;
mod connect;
mod decoding;
mod ending;
mod headers;
mod message;
mod node_options;
mod proxies;
mod roots;
#[cfg(test)]
mod testing;

pub use certificates::client_config;
pub use client::HttpFetch;
pub use ending::EndsAsClosed;
pub use headers::Headers;
pub use message::{Body, BodySource, FetchError, Redirect, Request, Response};
pub use roots::{Trusted, trusted_roots};
pub use url::Url;

use async_trait::async_trait;
use orrery_base::Result;
use std::rc::Rc;

/// `typeof fetch`.
#[async_trait(?Send)]
pub trait Fetch {
    /// Fails with the signal's reason when it was aborted, and with a [`FetchError`] when no
    /// answer came. Any answer, `500` included, is a success.
    async fn fetch(&self, request: Request) -> Result<Response>;
}

/// A closure is a `fetch`, for tests.
#[async_trait(?Send)]
impl<F: AsyncFn(Request) -> Result<Response>> Fetch for F {
    async fn fetch(&self, request: Request) -> Result<Response> {
        self(request).await
    }
}

thread_local! {
    static SYSTEM: Rc<HttpFetch> = Rc::new(HttpFetch::new());
}

/// `globalThis.fetch`: one client, so its connections are used again.
pub fn system_fetch() -> Rc<dyn Fetch> {
    SYSTEM.with(Rc::clone)
}
