//! A daemon's dashboard on each of its three listeners, without a socket: a request goes through the
//! listener's own gate and then to the routes, as `start_daemon` sends it. It says itself which peer it
//! comes from, and every clock is the paused runtime's.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use async_trait::async_trait;
use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use orrery_auth::audit::{AuditEvent, AuditRecord, AuditTransport, MemoryAuditSink};
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::errors::code_of;
use orrery_auth::guard::{Authorizer, AuthorizerOptions, RequestMeta, bind_principal};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{PresetName, Principal};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::{DaemonAuthOptions, TailnetIngressProfile, TokenAuthOptions, TransportGate};
use orrery_auth::{Method, MethodContext, MethodTable, SubscriptionSource};
use orrery_base::{Json, JsonObject, LocalBoxFuture, Result, Subscription, json};
use orrery_core::util::hash::sha256_bytes;
use orrery_js::buffer::to_base64;
use orrery_js::{date, json as js};
use orrery_model::OrreryEvent;
use orrery_protocol::envelope::{Message, ResponseMessage, ResponseMessageNotOk, ResponseMessageOk};
use orrery_protocol::{
    DASHBOARD_EVENTS_PATH, FILES_READ_PARAMS_SCHEMA, FILES_STAT_PARAMS_SCHEMA, HELLO_PARAMS_SCHEMA, PROTOCOL_VERSION,
    parse_message, wire_error,
};
use orrery_reads::run_media::RunMediaList;
use orrery_sys::crypto::sha256_hex;

use super::daemon::{DashboardDaemon, DashboardDaemonOptions, mount_dashboard};
use super::facade::{DashboardIdentity, ListRunMedia};
use super::facade_testing::{INSTANCE, WORKSPACE};
use super::http::{BodyAborted, HttpResponse, RequestBody};
use super::lan::{DashboardLanBind, DashboardLanOptions};
use super::lan_certificate::{LanCertificateSubject, LanTls, make_lan_certificate};
use super::lan_test::{ADDRESS, linux};
use super::options::{
    DASHBOARD_LISTENERS, DashboardBindings, DashboardListener, DashboardOptions, GivenSessionLimits, MainBinding,
};
use super::routes::{Clamp, DashboardDispatch, DispatchedAnswer};
use super::testing::{Bundle, PausedClock, Reply};
use super::watch_testing::Listeners;

pub use DashboardListener::{Lan, Main, TailnetIngress};

pub const START: &str = "2026-12-11T00:00:00.000Z";
pub const MAIN_ORIGIN: &str = "http://127.0.0.1:6722";
pub const INGRESS_ORIGIN: &str = "https://daemon.example.ts.net";
pub const INGRESS_HOST: &str = "daemon.example.ts.net";
pub const LAN_PORT: u16 = 6724;
/// The tailnet peer `tailscale serve` names in `X-Forwarded-For`.
pub const TAILNET_PEER: &str = "100.64.0.7";
/// A peer on the local network listener's own subnet.
pub const NEIGHBOUR: &str = "192.168.1.33";

pub const SHELL: &str = "<!doctype html><html lang=\"en\"><head><title>Orrery dashboard</title></head></html>\n";
pub const ASSET: &str = "assets/app.0123abcd.js";

/// The design's policy, written out here rather than read from `headers.rs`, so a weakened policy in the
/// source fails instead of moving the expectation with it.
const PINNED_CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; font-src 'self'; \
    img-src 'self' data:; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

pub fn lan_host() -> String {
    format!("{ADDRESS}:{LAN_PORT}")
}

pub struct SiteOptions {
    pub listeners: Vec<DashboardListener>,
    pub sessions: GivenSessionLimits,
    /// The daemon drives runs; not `--read-only`.
    pub writes: bool,
    /// It knows its workspace, so the reads are mounted.
    pub identity: bool,
    /// The flag `remote-files` is on too, and the run [`FILED_RUN`] has one file (#2547).
    pub files: bool,
    /// The credentials file; none keeps them in memory.
    pub file: Option<PathBuf>,
    pub revalidate_ms: u64,
}

impl Default for SiteOptions {
    fn default() -> Self {
        SiteOptions {
            listeners: DASHBOARD_LISTENERS.to_vec(),
            sessions: GivenSessionLimits::default(),
            writes: true,
            identity: true,
            files: false,
            file: None,
            revalidate_ms: 5000,
        }
    }
}

/// The runs a resolver finds: id and workflow.
#[derive(Default)]
struct Runs(RefCell<HashMap<String, String>>);

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let workflow_id = self.0.borrow().get(run_id).cloned();
        Ok(workflow_id.map(|workflow_id| RunFacts {
            workflow_id,
            parent_run_id: None,
            dry_run: false,
            started_by: None,
            audience_run_id: None,
        }))
    }
    async fn input_run(&self, _request_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn artifact_run(&self, artifact_id: &str) -> Result<Option<String>> {
        Ok((artifact_id == FILED).then(|| FILED_RUN.to_owned()))
    }
    async fn claim_run(&self, _work_item_id: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, workflow_id: &str) -> bool {
        self.0.borrow().values().any(|held| held == workflow_id)
    }
}

/// The engine's feed: what a test announces.
struct Feed(Listeners<dyn Fn(&OrreryEvent)>);

#[async_trait(?Send)]
impl SubscriptionSource for Feed {
    fn subscribe(&self, listener: Rc<dyn Fn(&OrreryEvent)>, _run_id: Option<&str>) -> Subscription {
        self.0.attach(listener)
    }
    async fn events_range(&self, _run_id: &str, _after: Option<i64>, _limit: Option<i64>) -> Result<Vec<OrreryEvent>> {
        Ok(vec![])
    }
}

pub struct Site {
    pub dashboard: DashboardDaemon,
    pub clock: Rc<PausedClock>,
    pub credentials: Rc<CredentialStore>,
    pub audit: Rc<MemoryAuditSink>,
    pub authorizer: Rc<Authorizer>,
    pub ownership: OwnershipStore,
    /// What reached the browser's rpc route's dispatch, by method.
    pub dispatched: Rc<RefCell<Vec<String>>>,
    /// Every reply so far.
    replies: RefCell<Vec<(String, Reply)>>,
    /// Every token issued.
    tokens: RefCell<Vec<String>>,
    methods: Rc<MethodTable>,
    runs: Rc<Runs>,
    feed: Rc<Feed>,
    gates: [(DashboardListener, TransportGate); 3],
}

/// A table that answers `hello` and nothing else a store would.
fn plain_methods() -> MethodTable {
    let hello = Method::json(&HELLO_PARAMS_SCHEMA, |_, _| async {
        Ok(json!({ "protocol": PROTOCOL_VERSION, "orreryVersion": "0.0.0-test" }))
    });
    MethodTable::from_iter([("hello".to_owned(), hello)])
}

/// A daemon whose runs had no file returned to them.
fn no_media() -> ListRunMedia {
    Rc::new(|_, _| Box::pin(async { Ok(RunMediaList::default()) }))
}

/// The one file, and the run that made it.
pub const FILED: &str = "art_filed";
pub const FILED_RUN: &str = "run-filed";
pub const FILED_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n, or so it says";

/// `files.stat` and `files.read` of a daemon that has [`FILED`].
fn file_methods() -> MethodTable {
    let content_hash = sha256_bytes(FILED_BYTES);
    let stat = {
        let content_hash = content_hash.clone();
        Method::json(&FILES_STAT_PARAMS_SCHEMA, move |params, _| {
            let file = json!({
                "ref": params["ref"],
                "name": "plot.png",
                "mediaType": "image/png",
                "size": FILED_BYTES.len(),
                "contentHash": content_hash,
            });
            async move { Ok(json!({ "file": file })) }
        })
    };
    let read = Method::json(&FILES_READ_PARAMS_SCHEMA, move |params, _| {
        let at = |name: &str| params[name].as_u64().unwrap() as usize;
        let (offset, length) = (at("offset"), at("length"));
        let answer = json!({
            "contentHash": content_hash,
            "offset": offset,
            "data": to_base64(&FILED_BYTES[offset..offset + length]),
            "size": FILED_BYTES.len(),
        });
        async move { Ok(answer) }
    });
    MethodTable::from_iter([("files.stat".to_owned(), stat), ("files.read".to_owned(), read)])
}

fn certificate() -> LanTls {
    thread_local!(static MADE: LanTls = {
        let subject = LanCertificateSubject { addresses: vec![ADDRESS.to_owned()], names: vec![] };
        make_lan_certificate(&subject, date::parse(START).unwrap()).unwrap()
    });
    MADE.with(Clone::clone)
}

impl Site {
    /// A daemon with the flag on, serving. Its principals are the test's to issue.
    pub fn new(options: SiteOptions) -> Rc<Self> {
        let _flag = orrery_core::features::only_features(&["daemon-dashboard"]);
        let clock = Rc::new(PausedClock::at(START));
        let credentials = Rc::new(CredentialStore::with(options.file, clock.clone()).unwrap());
        let (ownership, audit) = (OwnershipStore::in_memory(), Rc::<MemoryAuditSink>::default());
        let runs = Rc::<Runs>::default();
        let authorizer = Authorizer::new(AuthorizerOptions {
            audit: Some(audit.clone()),
            clock: clock.clone(),
            ..AuthorizerOptions::new(runs.clone(), ownership.clone())
        });
        let given = DashboardOptions {
            assets: Bundle::of(&[
                ("index.html", SHELL, "text/html; charset=utf-8"),
                (ASSET, "console.log(1)\n", "text/javascript; charset=utf-8"),
            ]),
            listeners: options.listeners.clone(),
            sessions: options.sessions,
            ingress_origin: Some(INGRESS_ORIGIN.to_owned()),
            lan: options.listeners.contains(&Lan).then(|| DashboardLanOptions {
                bind: DashboardLanBind {
                    address: ADDRESS.to_owned(),
                    port: LAN_PORT,
                    names: vec![],
                    allow: vec![],
                    platform: Some(linux()),
                },
                tls: certificate(),
            }),
        };
        let bindings = DashboardBindings {
            main: MainBinding {
                host: "127.0.0.1".to_owned(),
                trusted_proxies: vec![],
            },
            tailnet_ingress: true,
        };
        let feed = Rc::new(Feed(Listeners::new()));
        let dashboard = DashboardDaemon::new(DashboardDaemonOptions {
            mount: mount_dashboard(Some(&given), &bindings, true).unwrap(),
            identity: options.identity.then(|| DashboardIdentity {
                workspace_id: WORKSPACE.to_owned(),
                instance_id: INSTANCE.to_owned(),
            }),
            credentials: credentials.clone(),
            authorizer: authorizer.clone(),
            hub: None,
            writes: options.writes,
            draining: Rc::new(|| Ok(false)),
            source: Some(feed.clone()),
            agents: None,
            live_inputs: None,
            run_media: options.files.then(no_media),
            revalidate_ms: options.revalidate_ms,
            clock: clock.clone(),
        })
        .unwrap();
        let mut table = plain_methods();
        if options.files {
            table.extend(file_methods());
        }
        table.extend(dashboard.methods());
        let methods = Rc::new(authorizer.guard(&table));
        let dispatched = Rc::<RefCell<Vec<String>>>::default();
        dashboard.serve(
            methods.clone(),
            Rc::new(Dispatch {
                methods: methods.clone(),
                authorizer: authorizer.clone(),
                dispatched: dispatched.clone(),
            }),
        );
        dashboard.main_listening(MAIN_ORIGIN);
        dashboard.lan_listening(LAN_PORT);
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(audit.clone()),
            ..TokenAuthOptions::new(credentials.clone(), ownership.clone(), runs.clone())
        });
        let gate =
            |ingress, lan| TransportGate::with(auth.clone(), "127.0.0.1", authorizer.clone(), ingress, lan).unwrap();
        let gates = [
            (Main, gate(None, None)),
            (TailnetIngress, gate(Some(TailnetIngressProfile::default()), None)),
            (Lan, gate(None, dashboard.lan_profile())),
        ];
        Rc::new(Site {
            dashboard,
            clock,
            credentials,
            audit,
            authorizer,
            ownership,
            dispatched,
            replies: RefCell::default(),
            tokens: RefCell::default(),
            methods,
            runs,
            feed,
            gates,
        })
    }

    pub async fn issue(&self, principal: &str, preset: PresetName) -> Issued {
        self.issue_with(IssueOptions {
            principal: principal.to_owned(),
            preset: Some(preset),
            ..IssueOptions::default()
        })
        .await
    }

    pub async fn issue_with(&self, options: IssueOptions) -> Issued {
        let issued = self.credentials.issue(options).await.unwrap();
        self.tokens.borrow_mut().push(issued.token.clone());
        issued
    }

    /// A run of `workflow_id`, that `owner` started.
    pub fn run(&self, run_id: &str, workflow_id: &str, owner: &str) {
        let mut runs = self.runs.0.borrow_mut();
        runs.insert(run_id.to_owned(), workflow_id.to_owned());
        self.ownership.record(run_id, owner).unwrap();
    }

    pub fn announce(&self, event: &OrreryEvent) {
        for listener in self.feed.0.all() {
            listener(event);
        }
    }

    /// The answer to `ask`, its body not read. `None`: no route claimed it.
    pub async fn open(&self, ask: Ask) -> Option<HttpResponse> {
        let (_, gate) = self.gates.iter().find(|(name, _)| *name == ask.listener).unwrap();
        assert!(self.dashboard.carries(ask.listener), "{} carries none", ask.listener);
        let headers = ask.headers.iter().map(|(name, value)| (name.as_str(), value.as_str()));
        let head = orrery_auth::IncomingRequest::new(ask.method, ask.path, headers, ask.peer);
        self.dashboard.answer(gate, ask.listener, head, ask.body).await
    }

    pub async fn send(&self, ask: Ask) -> Reply {
        let what = format!("{} {} {}", ask.listener, ask.method, ask.path);
        let reply = match self.open(ask).await {
            Some(answer) => Reply::read(answer).await,
            None => Reply::not_found(),
        };
        self.replies.borrow_mut().push((what, reply.clone()));
        reply
    }

    /// A browser's cookie once it signed in on `listener` with `token`.
    pub async fn sign_in(&self, listener: DashboardListener, token: &str) -> String {
        let reply = self.send(sign_in(listener, token)).await;
        assert_eq!(reply.status, 200, "{listener} sign-in: {}", reply.body);
        reply.cookie().expect("a session cookie")
    }

    /// One call as `/rpc` makes it, with the credential `token` names.
    pub async fn rpc(&self, token: &str, method: &str, params: Json) -> std::result::Result<Json, String> {
        let principal = self.credentials.authenticate(token).expect("a credential");
        let meta = RequestMeta::of(AuditTransport::Http);
        let called = async {
            let known = self.methods.get(method);
            self.authorizer
                .check_operation(&principal, method, known.is_some(), &meta)?;
            let Some(known) = known else {
                return Ok(Err("PROTOCOL_METHOD".to_owned()));
            };
            let Ok(params) = known.params.parse(&params) else {
                return Ok(Err("PROTOCOL_MESSAGE".to_owned()));
            };
            let ctx = bind_principal(&MethodContext::default(), principal.clone(), meta.clone());
            (known.handle)(params, ctx).await.map(Ok)
        };
        let called: Result<_> = called.await;
        called.unwrap_or_else(|error| Err(code_of(&error)))
    }

    pub fn answers(&self, method: &str) -> bool {
        self.methods.contains_key(method)
    }

    /// The audit records so far, as they are written.
    pub fn records(&self) -> Vec<AuditRecord> {
        self.audit.records.borrow().clone()
    }

    /// The newest record of `event`.
    pub fn last_of(&self, event: AuditEvent) -> AuditRecord {
        let mut records = self.records();
        records.retain(|record| record.event == event);
        records.pop().expect("a record")
    }

    /// An event stream `cookie`'s session opened.
    pub async fn stream(&self, listener: DashboardListener, cookie: &str) -> Reading {
        let ask = Ask::new(listener, "GET", DASHBOARD_EVENTS_PATH).cookie(cookie);
        let answer = self.open(ask).await.expect("a route");
        assert_eq!(answer.status(), 200, "{listener} events");
        Reading::of(answer)
    }

    /// What holds of every answer and record so far: the strict policy on each, no way in from another
    /// site, and no token, secret, cookie or hash of one anywhere but in the cookie itself.
    pub fn sweep(&self) {
        let replies = self.replies.borrow();
        let mut hidden = Vec::new();
        for token in self.tokens.borrow().iter() {
            let secret = token.split('.').nth(2).unwrap();
            hidden.extend([token.clone(), secret.to_owned(), sha256_hex(secret)]);
        }
        for value in replies.iter().flat_map(|(_, reply)| reply.cookies()) {
            let value = value.split(';').next().unwrap().split_once('=').unwrap().1;
            if !value.is_empty() {
                hidden.extend([value.to_owned(), sha256_hex(value)]);
            }
        }
        for (what, reply) in replies.iter().filter(|(_, reply)| !reply.headers.is_empty()) {
            let is = |name: &str, value: &str| assert_eq!(reply.header(name), Some(value), "{name} of {what}");
            is("content-security-policy", PINNED_CSP);
            is("x-content-type-options", "nosniff");
            is("referrer-policy", "no-referrer");
            is("x-frame-options", "DENY");
            is("cross-origin-opener-policy", "same-origin");
            is("cross-origin-resource-policy", "same-origin");
            let kept = reply.header("cache-control").unwrap();
            let asset = what.contains("/assets/") && reply.status == 200;
            assert!(asset || kept.starts_with("no-store"), "{what}: {kept}");
            assert!(reply.header("strict-transport-security").is_none(), "{what}");
            let named = |name: &http::HeaderName| name.as_str().starts_with("access-control-");
            assert!(!reply.headers.keys().any(named), "{what}");
            let mut headers = reply.headers.clone();
            headers.remove("set-cookie");
            let seen = format!("{}\n{headers:?}", reply.body);
            assert!(!hidden.iter().any(|one| seen.contains(one)), "{what} echoes a secret");
        }
        let audited = js::stringify(&js::to_value(&self.records()));
        assert!(
            !hidden.iter().any(|one| audited.contains(one)),
            "a record holds a secret"
        );
    }

    pub fn last(&self) -> AuditRecord {
        self.records().pop().expect("a record")
    }

    /// How many records say `event` for `reason`.
    pub fn count(&self, event: AuditEvent, reason: Option<&str>) -> usize {
        let records = self.audit.records.borrow();
        let matching = records.iter().filter(|record| {
            record.event == event && reason.is_none_or(|reason| record.reason.as_deref() == Some(reason))
        });
        matching.count()
    }

    pub fn denials(&self, reason: &str) -> usize {
        self.count(AuditEvent::AuthnDenied, Some(reason))
    }
}

/// `dispatch` of orrery-server, for the browser's rpc route.
struct Dispatch {
    methods: Rc<MethodTable>,
    authorizer: Rc<Authorizer>,
    dispatched: Rc<RefCell<Vec<String>>>,
}

impl DashboardDispatch for Dispatch {
    fn dispatch<'a>(
        &'a self,
        body: String,
        principal: Principal,
        meta: RequestMeta,
        clamp: Clamp<'a>,
    ) -> LocalBoxFuture<'a, DispatchedAnswer> {
        Box::pin(async move {
            let request = match parse_message(&body) {
                Some(Message::Request(request)) => request,
                _ => {
                    let error = js::from_value(json!({ "code": "PROTOCOL_MESSAGE", "message": "not a request" }));
                    let id = js::from_value(json!(0)).unwrap();
                    let error = error.unwrap();
                    let answer = ResponseMessage::NotOk(ResponseMessageNotOk { id, error });
                    return Box::new(move || answer) as DispatchedAnswer;
                }
            };
            let called = async {
                clamp(&request.method)?;
                let method = self.methods.get(&request.method);
                self.authorizer
                    .check_operation(&principal, &request.method, method.is_some(), &meta)?;
                self.dispatched.borrow_mut().push(request.method.clone());
                let method = method.expect("an allowed method the table answers");
                let given = request
                    .params
                    .clone()
                    .unwrap_or_else(|| Json::Object(JsonObject::new()));
                let ctx = bind_principal(&MethodContext::default(), principal.clone(), meta.clone());
                (method.handle)(method.params.parse(&given)?, ctx).await
            };
            let answered: Result<Json> = called.await;
            let id = request.id;
            let answer = match answered {
                Ok(result) => ResponseMessage::Ok(ResponseMessageOk { id, result }),
                Err(error) => ResponseMessage::NotOk(ResponseMessageNotOk {
                    id,
                    error: wire_error(&error),
                }),
            };
            Box::new(move || answer) as DispatchedAnswer
        })
    }
}

/// One request, as a page of the listener's own origin sends it until the test says otherwise.
pub struct Ask {
    pub listener: DashboardListener,
    pub method: &'static str,
    pub path: String,
    headers: Vec<(String, String)>,
    peer: Option<String>,
    body: RequestBody,
}

pub fn body(text: &str) -> RequestBody {
    Box::pin(Full::new(Bytes::from(text.to_owned())).map_err(|never| match never {}))
}

/// A body the test ends, or does not.
pub fn held_body() -> (BodyWriter, RequestBody) {
    let (writer, reader) = tokio::sync::mpsc::unbounded_channel::<Bytes>();
    let frames = futures_util::stream::unfold(reader, |mut reader| async {
        let chunk = reader.recv().await?;
        Some((Ok::<_, BodyAborted>(hyper::body::Frame::data(chunk)), reader))
    });
    (BodyWriter(writer), Box::pin(http_body_util::StreamBody::new(frames)))
}

/// Dropped, the body has ended.
pub struct BodyWriter(tokio::sync::mpsc::UnboundedSender<Bytes>);

impl BodyWriter {
    /// `false`: nobody reads the body any more.
    pub fn write(&self, text: &str) -> bool {
        self.0.send(Bytes::from(text.to_owned())).is_ok()
    }
}

/// What a page of `listener`'s own origin sends with a data request.
fn page_headers(listener: DashboardListener) -> Vec<(String, String)> {
    let lan_origin = format!("https://{}", lan_host());
    let lan_host = lan_host();
    let own: &[(&str, &str)] = match listener {
        Main => &[("host", "127.0.0.1:6722"), ("origin", MAIN_ORIGIN)],
        // What `tailscale serve` adds in front of a Unix socket backend (it sends `Host: localhost`).
        TailnetIngress => &[
            ("host", "localhost"),
            ("origin", INGRESS_ORIGIN),
            ("x-forwarded-proto", "https"),
            ("x-forwarded-host", INGRESS_HOST),
            ("x-forwarded-for", TAILNET_PEER),
        ],
        Lan => &[("host", &lan_host), ("origin", &lan_origin)],
    };
    let page = [
        ("x-orrery-dashboard", "1"),
        ("content-type", "application/json"),
        ("sec-fetch-site", "same-origin"),
    ];
    let all = own.iter().chain(&page);
    all.map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
        .collect()
}

impl Ask {
    pub fn new(listener: DashboardListener, method: &'static str, path: impl Into<String>) -> Self {
        Ask {
            listener,
            method,
            path: path.into(),
            headers: page_headers(listener),
            peer: match listener {
                Main => Some("127.0.0.1".to_owned()),
                TailnetIngress => None,
                Lan => Some(NEIGHBOUR.to_owned()),
            },
            body: body(""),
        }
    }

    pub fn with(mut self, name: &str, value: impl Into<String>) -> Self {
        self = self.without(name);
        self.headers.push((name.to_owned(), value.into()));
        self
    }
    pub fn without(mut self, name: &str) -> Self {
        self.headers.retain(|(held, _)| held != name);
        self
    }
    pub fn cookie(self, cookie: &str) -> Self {
        self.with("cookie", cookie)
    }
    pub fn peer(mut self, peer: &str) -> Self {
        self.peer = Some(peer.to_owned());
        self
    }
    pub fn body(mut self, text: &str) -> Self {
        self.body = body(text);
        self
    }
    /// What a route is given of it, had the main listener's gate let it through.
    pub fn admitted(self) -> (RequestMeta, orrery_auth::IncomingRequest, RequestBody) {
        let headers = self.headers.iter().map(|(name, value)| (name.as_str(), value.as_str()));
        let head = orrery_auth::IncomingRequest::new(self.method, self.path, headers, self.peer.clone());
        let meta = RequestMeta {
            remote: self.peer,
            ..RequestMeta::of(AuditTransport::Dashboard)
        };
        (meta, head, self.body)
    }
    pub fn streamed(mut self, body: RequestBody) -> Self {
        self.body = body;
        self
    }
}

pub const SESSION: &str = "/dashboard/api/session";
pub const RPC: &str = "/dashboard/api/rpc";

pub fn sign_in(listener: DashboardListener, token: &str) -> Ask {
    let credential = js::stringify(&json!({ "credential": token }));
    Ask::new(listener, "POST", SESSION).body(&credential)
}
pub fn who_is(listener: DashboardListener, cookie: &str) -> Ask {
    Ask::new(listener, "GET", SESSION).cookie(cookie)
}
pub fn sign_out(listener: DashboardListener, cookie: &str) -> Ask {
    Ask::new(listener, "DELETE", SESSION).cookie(cookie)
}
pub fn rpc_body(method: &str, params: Json) -> String {
    js::stringify(&json!({ "kind": "request", "id": 9, "method": method, "params": params }))
}
pub fn rpc(listener: DashboardListener, cookie: &str, method: &str) -> Ask {
    rpc_with(listener, cookie, method, json!({}))
}
pub fn rpc_with(listener: DashboardListener, cookie: &str, method: &str, params: Json) -> Ask {
    Ask::new(listener, "POST", RPC)
        .cookie(cookie)
        .body(&rpc_body(method, params))
}

/// The text of an answer's body so far, read as it comes.
pub struct Reading {
    text: Rc<RefCell<String>>,
    ended: Rc<Cell<bool>>,
    task: tokio::task::JoinHandle<()>,
}

impl Reading {
    pub fn of(answer: HttpResponse) -> Self {
        let (text, ended) = (Rc::<RefCell<String>>::default(), Rc::<Cell<bool>>::default());
        let (into, done) = (text.clone(), ended.clone());
        let mut body = answer.into_body();
        let task = tokio::task::spawn_local(async move {
            while let Some(Ok(frame)) = body.frame().await {
                if let Ok(data) = frame.into_data() {
                    into.borrow_mut().push_str(std::str::from_utf8(&data).unwrap());
                }
            }
            done.set(true);
        });
        Reading { text, ended, task }
    }
    pub fn text(&self) -> String {
        self.text.borrow().clone()
    }
    pub fn ended(&self) -> bool {
        self.ended.get()
    }
    /// The browser goes away.
    pub fn close(self) {
        self.task.abort();
    }
    /// The params of every event so far.
    pub fn events(&self) -> Vec<Json> {
        let text = self.text();
        let data = text.lines().filter_map(|line| line.strip_prefix("data: "));
        data.map(|data| js::parse(data).unwrap()).collect()
    }
}
