//! `packages/daemon/test/socket-lifecycle.test.ts`: pending subscription authorization cannot outlive
//! its authenticated connection.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::FutureExt;
use orrery_auth::credentials::{CredentialStore, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{
    Authorizer, AuthorizerOptions, DaemonAuthOptions, MethodContext, MethodTable, SubscriptionSource, TransportGate,
};
use orrery_base::{Promise, Resolver, Result, Subscription, json};
use orrery_js::json::stringify;
use orrery_model::OrreryEvent;
use orrery_protocol::DaemonCapability;
use orrery_server::MethodSources;
use orrery_server::http::{Acceptor, HttpServer, listen_tcp};
use orrery_server::socket::{CLOSE_AUTH_INVALID, SocketEndpoint, SocketOptions};
use orrery_testkit::settle;
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::security_harness::issue_only;
use crate::support::{Arrived, Client, request, run};

/// Holds the look at the run that authorizes the subscription. The decision is the real one: the reader
/// may see its own runs only, and `run-1` is one of them.
struct Held {
    entered: Cell<Option<Resolver<()>>>,
    release: Promise<()>,
}

#[async_trait(?Send)]
impl ResourceResolver for Held {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        assert_eq!(run_id, "run-1");
        if let Some(entered) = self.entered.take() {
            entered.resolve(());
        }
        self.release.clone().await;
        Ok(Some(RunFacts {
            workflow_id: "gated".to_owned(),
            parent_run_id: None,
            dry_run: false,
            started_by: None,
            audience_run_id: None,
        }))
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, _: &str) -> bool {
        false
    }
}

/// Counts who listens, and remembers what was asked of it.
#[derive(Default)]
struct Source {
    listeners: Rc<Cell<usize>>,
    subscribed: Cell<usize>,
    reads: RefCell<Vec<(String, Option<i64>, Option<i64>)>>,
}

#[async_trait(?Send)]
impl SubscriptionSource for Source {
    fn subscribe(&self, _: Rc<dyn Fn(&OrreryEvent)>, _: Option<&str>) -> Subscription {
        self.subscribed.set(self.subscribed.get() + 1);
        self.listeners.set(self.listeners.get() + 1);
        let listeners = self.listeners.clone();
        Subscription::new(move || listeners.set(listeners.get() - 1))
    }

    async fn events_range(&self, run_id: &str, after: Option<i64>, limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        self.reads.borrow_mut().push((run_id.to_owned(), after, limit));
        Ok(Vec::new())
    }
}

impl Source {
    fn assert_untouched(&self) {
        assert_eq!(self.listeners.get(), 0);
        assert_eq!(self.subscribed.get(), 0);
        assert_eq!(*self.reads.borrow(), []);
    }
}

struct Pending {
    credentials: Rc<CredentialStore>,
    issued: Issued,
    source: Rc<Source>,
    client: Client,
    release: Resolver<()>,
    url: String,
    endpoint: Rc<SocketEndpoint>,
    server: HttpServer,
}

/// A connection whose `subscribe` waits for its authorization.
async fn pending_subscribe() -> Pending {
    let credentials = Rc::new(CredentialStore::in_memory().unwrap());
    let issued = issue_only(&credentials, "reader", &[Permission::RunsRead], RunScope::Owned).await;
    let ownership = OwnershipStore::in_memory();
    ownership.record("run-1", "reader").unwrap();
    let (entered, enter) = Promise::with_resolver();
    let (released, release) = Promise::with_resolver();
    let resolver = Rc::new(Held {
        entered: Cell::new(Some(enter)),
        release: released,
    });
    let authorizer = Authorizer::new(AuthorizerOptions::new(resolver.clone(), ownership.clone()));
    let auth = DaemonAuthOptions::Token(TokenAuthOptions {
        revalidate_ms: Some(60_000),
        ..TokenAuthOptions::new(credentials.clone(), ownership, resolver)
    });
    let source = Rc::<Source>::default();
    let capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe];
    let endpoint = SocketEndpoint::new(SocketOptions {
        methods: Rc::new(MethodTable::new()),
        ctx: MethodContext::default(),
        source: source.clone(),
        gate: Rc::new(TransportGate::new(auth, "127.0.0.1", authorizer.clone()).unwrap()),
        authorizer,
        models: Rc::new(MethodSources::new("0.0.0-test", capabilities)),
        dashboard_watches: None,
        dashboard_sign_ins: None,
        batch_ms: None,
        mobile_interval_ms: None,
    });
    let acceptor = Acceptor::Tcp(listen_tcp("127.0.0.1", 0).await.unwrap());
    let url = format!("ws://127.0.0.1:{}/socket", acceptor.port().unwrap());
    let upgrades = endpoint.clone();
    let server = HttpServer::serve(
        acceptor,
        Rc::new(move |request| {
            let reply = upgrades.upgrade(request);
            Box::pin(async move { reply })
        }),
    );
    let bearer = format!("Bearer {}", issued.token);
    let headers = [
        ("authorization", bearer.as_str()),
        ("sec-websocket-protocol", "orrery.v1"),
    ];
    let mut client = Client::connect(&url, &headers).await;
    let subscribe = request(1, "subscribe", json!({ "runId": "run-1", "since": 0 }));
    client.send(Message::text(stringify(&subscribe))).await;
    entered.await;
    source.assert_untouched();
    Pending {
        credentials,
        issued,
        source,
        client,
        release,
        url,
        endpoint,
        server,
    }
}

impl Pending {
    /// Reads until the daemon has let go of the connection, which is after its own cleanup.
    async fn ended(&mut self) {
        while !matches!(self.client.next().await, Arrived::Closed(None)) {}
    }

    async fn stop(self) {
        self.endpoint.close().await;
        self.server.close().await;
    }
}

#[test]
fn does_not_attach_a_source_listener_after_the_socket_closes_during_authorization() {
    run(async {
        let mut pending = pending_subscribe().await;
        pending.client.send(Message::Close(None)).await;
        pending.ended().await;
        pending.release.resolve(());
        // Drain the released authorization continuation before checking for retained listeners.
        settle().await;
        pending.source.assert_untouched();
        pending.stop().await;
    });
}

/// The daemon's own closing cuts the connection as surely as the client does. The TypeScript has this
/// from `ws.terminate()`.
#[test]
fn does_not_attach_a_source_listener_after_the_endpoint_closes_during_authorization() {
    run(async {
        let mut pending = pending_subscribe().await;
        pending.endpoint.close().await;
        pending.ended().await;
        pending.release.resolve(());
        settle().await;
        pending.source.assert_untouched();
        pending.stop().await;
    });
}

/// The listener of a closing daemon may still hand it an upgrade that was on its way.
#[test]
fn takes_no_upgrade_once_the_endpoint_is_closed() {
    run(async {
        let pending = pending_subscribe().await;
        pending.endpoint.close().await;
        let bearer = format!("Bearer {}", pending.issued.token);
        let headers = [("authorization", bearer.as_str())];
        assert!(Client::try_connect(&pending.url, &headers).await.is_err());
        pending.stop().await;
    });
}

#[test]
fn rechecks_revocation_after_authorization_before_attaching_or_replaying() {
    run(async {
        let mut pending = pending_subscribe().await;
        pending.credentials.revoke(&pending.issued.credential.id).await.unwrap();
        // The idle timer has not fired: registration itself must recheck the credential.
        settle().await;
        assert!(pending.client.next().now_or_never().is_none(), "the socket is open");
        pending.release.resolve(());
        settle().await;
        pending.source.assert_untouched();
        assert_eq!(pending.client.closed().await, Some(CLOSE_AUTH_INVALID));
        pending.ended().await;
        pending.stop().await;
    });
}

#[test]
fn registers_an_authorized_subscription_and_detaches_its_listener_on_close() {
    run(async {
        let mut pending = pending_subscribe().await;
        pending.release.resolve(());
        let answer = pending.client.response().await;
        assert_eq!(answer["id"], json!(1));
        assert_eq!(answer["ok"], json!(true));
        assert!(answer["result"]["subscriptionId"].is_string());
        assert_eq!(answer["result"]["replayed"], json!(0));
        assert_eq!(pending.source.subscribed.get(), 1);
        assert_eq!(*pending.source.reads.borrow(), [("run-1".to_owned(), Some(0), None)]);
        assert_eq!(pending.source.listeners.get(), 1);
        pending.client.send(Message::Close(None)).await;
        pending.ended().await;
        assert_eq!(pending.source.listeners.get(), 0);
        pending.stop().await;
    });
}
