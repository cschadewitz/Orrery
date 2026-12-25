//! The same calls over both ways to ask a daemon: what the TypeScript tests do with
//! `it.each(["http", "socket"])`.

use orrery_base::{Json, json};
use orrery_server::DaemonHandle;

use super::support::{Client, request, rpc_as};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transport {
    Http,
    Socket,
}

pub const BOTH: [Transport; 2] = [Transport::Http, Transport::Socket];

impl Transport {
    pub fn other(self) -> Transport {
        match self {
            Transport::Http => Transport::Socket,
            Transport::Socket => Transport::Http,
        }
    }

    /// The calls of the credential `token`.
    pub async fn open<'a>(self, daemon: &'a DaemonHandle, token: &str) -> Calls<'a> {
        match self {
            Transport::Http => Calls::Http(daemon, token.to_owned()),
            Transport::Socket => Calls::Socket(Box::new(Client::open_as(daemon, token).await)),
        }
    }
}

pub enum Calls<'a> {
    Http(&'a DaemonHandle, String),
    Socket(Box<Client>),
}

impl Calls<'_> {
    pub async fn call(&mut self, method: &str, params: &Json) -> Json {
        match self {
            Calls::Http(daemon, token) => rpc_as(daemon, token, &request(1, method, params.clone())).await,
            Calls::Socket(client) => client.call(method, params.clone()).await,
        }
    }

    /// What a call answers that succeeds.
    pub async fn ok(&mut self, method: &str, params: &Json) -> Json {
        result(self.call(method, params).await)
    }

    /// The error of a call that is refused.
    pub async fn refused(&mut self, method: &str, params: &Json) -> Json {
        refusal(self.call(method, params).await)
    }
}

#[track_caller]
pub fn result(answer: Json) -> Json {
    assert_eq!(answer["ok"], json!(true), "{answer:?}");
    answer["result"].clone()
}

#[track_caller]
pub fn refusal(answer: Json) -> Json {
    assert_eq!(answer["ok"], json!(false), "{answer:?}");
    answer["error"].clone()
}
