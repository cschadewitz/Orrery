//! The fake GitHub, which the daemon's tests use too, and what a client of this crate needs for it.

use std::future::ready;
use std::rc::Rc;

pub use orrery_testkit::fake_github::*;

use crate::github::{GitHubToken, GitHubTransportOptions};

/// A token source that always gives `token`.
pub fn fixed_token(token: impl Into<String>) -> GitHubToken {
    let token = token.into();
    Rc::new(move |_| Box::pin(ready(Ok(token.clone()))))
}

/// `github.options(token)`: options for a client of the fake, on its clock.
pub trait ClientOptions {
    fn options(&self, token: &str) -> GitHubTransportOptions;
}

impl ClientOptions for Rc<FakeGitHub> {
    fn options(&self, token: &str) -> GitHubTransportOptions {
        let clock = self.clone();
        GitHubTransportOptions {
            base_url: Some(self.url()),
            fetch: Some(self.clone()),
            now: Some(Rc::new(move || clock.now())),
            ..GitHubTransportOptions::new(fixed_token(token))
        }
    }
}
