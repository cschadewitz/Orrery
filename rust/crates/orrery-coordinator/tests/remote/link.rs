//! A dialled link: a daemon, the ssh tunnel that reaches it, and this daemon's side of both. The ssh hop
//! is a stand-in: its streams are pipes to the daemon there, and its commands act on that daemon's
//! credentials as `orrery auth` there would.

use std::cell::{Cell, RefCell};
use std::convert::Infallible;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use async_trait::async_trait;
use bytes::Bytes;
use http::{Request, Response, StatusCode};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use orrery_auth::Permission;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::PresetName;
use orrery_base::{Clock, Json, LocalBoxFuture, OrreryError, Promise, Resolver, Result, json, spawn, system_clock};
use orrery_coordinator::linked_daemons::{LinkedDaemons, LinkedDaemonsConfig, LinkedDaemonsOptions};
use orrery_delegation::enrollment::{
    EnrollCredential, EnrollOptions, Enrollment, IssueRequest, enroll_remote, enrollment_file, read_enrollment,
};
use orrery_delegation::purposes::EnrollmentPurpose;
use orrery_delegation::remote::remote_profile;
use orrery_js::json::{parse_slice, stringify};
use orrery_js::{date, regexp};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::remote_access::{Connection, RemoteResult, RemoteTunnel, TunnelState};
use orrery_schema::Parse;
use tempfile::TempDir;
use tokio::io::{AsyncRead, AsyncWrite, DuplexStream, ReadBuf, duplex};
use tokio::sync::watch;

use crate::app::{WORKSPACE, relay_principal};
use crate::daemon::RemoteDaemon;

pub const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0";
const PURPOSE: EnrollmentPurpose = EnrollmentPurpose::Coordinator;

/// The principal on this daemon who enrolls a link, and so owns it (#1899).
pub const OWNER: &str = "owner";

type Rewrite = Box<dyn Fn(&str, &mut Json)>;

/// A linked daemon, and the ssh stand-in that reaches it.
pub struct Linked {
    pub daemon: Rc<RemoteDaemon>,
    /// Where the streams go; `None` ends each as it opens.
    pub answers: RefCell<Option<Rc<RemoteDaemon>>>,
    /// Changes what it answers to a method, as another release there would.
    pub rewrite: RefCell<Option<Rewrite>>,
    pub reachable: Cell<bool>,
    /// The tunnels opened, so a test can see that a refused daemon was never dialled.
    pub opened: Cell<usize>,
    /// The commands run there.
    pub commands: RefCell<Vec<Vec<String>>>,
    /// Its CLI ignores `--expires-at`.
    pub ignores_expiry: Cell<bool>,
}

pub async fn linked() -> Rc<Linked> {
    let daemon = RemoteDaemon::start().await;
    Rc::new(Linked {
        answers: RefCell::new(Some(daemon.clone())),
        daemon,
        rewrite: RefCell::default(),
        reachable: Cell::new(true),
        opened: Cell::new(0),
        commands: RefCell::default(),
        ignores_expiry: Cell::new(false),
    })
}

impl Linked {
    pub fn tunnel(self: &Rc<Self>) -> Rc<dyn RemoteTunnel> {
        Rc::new(Tunnel {
            to: self.clone(),
            links: None,
        })
    }

    /// Serves one stream.
    fn serve(self: &Rc<Self>, far: DuplexStream) {
        let Some(daemon) = self.answers.borrow().clone() else {
            return;
        };
        let link = self.clone();
        let service = hyper::service::service_fn(move |request: Request<Incoming>| {
            let (link, daemon) = (link.clone(), daemon.clone());
            async move { Ok::<_, Infallible>(link.respond(&daemon, request).await) }
        });
        let served = hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(far), service);
        spawn(served);
    }

    async fn respond(&self, daemon: &RemoteDaemon, request: Request<Incoming>) -> Response<Full<Bytes>> {
        assert_eq!((request.method().as_str(), request.uri().path()), ("POST", "/rpc"));
        let bearer = request.headers()["authorization"].to_str().unwrap();
        let token = bearer.strip_prefix("Bearer ").unwrap().to_owned();
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let envelope = parse_slice(&body).unwrap();
        let method = envelope["method"].as_str().unwrap().to_owned();
        let (status, mut answer) = daemon.answer(&token, envelope).await;
        if let Some(rewrite) = &*self.rewrite.borrow()
            && status == StatusCode::OK
            && answer["ok"] == json!(true)
        {
            rewrite(&method, &mut answer["result"]);
        }
        Response::builder()
            .status(status)
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(stringify(&answer))))
            .unwrap()
    }

    /// `orrery auth <args>`, there.
    async fn auth(&self, args: &[String]) -> Option<Json> {
        let after = |flag: &str| {
            let at = args.iter().position(|arg| arg == flag)?;
            args.get(at + 1)
        };
        let credentials = &self.daemon.credentials;
        match args[1].as_str() {
            "issue" => {
                let named = args.iter().zip(&args[1..]).filter(|(flag, _)| *flag == "--permission");
                let expires_at = after("--expires-at").map(|at| date::parse(at).unwrap());
                let issued = credentials
                    .issue(IssueOptions {
                        principal: args[2].clone(),
                        preset: Some(PresetName::Coordinator),
                        permissions: Some(named.map(|(_, name)| Permission::parse(name).unwrap()).collect()),
                        label: after("--label").cloned(),
                        expires_at: expires_at.filter(|_| !self.ignores_expiry.get()),
                        ..IssueOptions::default()
                    })
                    .await
                    .unwrap();
                Some(json!({ "token": issued.token, "credential": issued.credential }))
            }
            "list" => Some(json!(credentials.list())),
            "revoke" => {
                let id = after("--").unwrap();
                let revoked = credentials.revoke(id).await.unwrap();
                revoked.then(|| json!({ "id": id, "revoked": true }))
            }
            _ => None,
        }
    }
}

struct Tunnel {
    to: Rc<Linked>,
    /// The links that opened it, which watch what it does.
    links: Option<Rc<Dialled>>,
}

#[async_trait(?Send)]
impl RemoteTunnel for Tunnel {
    fn state(&self) -> TunnelState {
        TunnelState::Open
    }

    fn pinned_keys(&self) -> Option<String> {
        Some(KEY.to_owned())
    }

    async fn open(&self) -> Result<()> {
        let gate = self.links.as_ref().and_then(|links| links.gate.borrow().clone());
        if let Some(gate) = gate {
            gate.pass().await;
        }
        self.to.opened.set(self.to.opened.get() + 1);
        if !self.to.reachable.get() {
            return Err(OrreryError::plain("connection refused"));
        }
        if let Some(links) = &self.links {
            let after = links.after_open.borrow().as_ref().map(|after| after(links));
            if let Some(after) = after {
                after.await;
            }
        }
        Ok(())
    }

    fn connect(&self) -> Result<Box<dyn Connection>> {
        let (near, far) = duplex(64 * 1024);
        self.to.serve(far);
        Ok(match &self.links {
            Some(links) => Box::new(Overheard {
                stream: near,
                links: links.clone(),
            }),
            None => Box::new(near),
        })
    }

    async fn exec(&self, command: &[String], _timeout_ms: u64) -> Result<RemoteResult> {
        self.to.commands.borrow_mut().push(command.to_vec());
        let answer = match &command[1..] {
            args if args[0] == "auth" => self.to.auth(args).await,
            _ => None,
        };
        Ok(RemoteResult {
            code: if answer.is_some() { 0 } else { 2 },
            stdout: answer.as_ref().map(stringify).unwrap_or_default(),
            server_lines: Vec::new(),
            ran_as: None,
        })
    }

    async fn close(&self) {}
}

/// This daemon's end of a stream, which notes every bearer credential written to it.
struct Overheard {
    stream: DuplexStream,
    links: Rc<Dialled>,
}

impl AsyncRead for Overheard {
    fn poll_read(mut self: Pin<&mut Self>, cx: &mut Context<'_>, into: &mut ReadBuf<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_read(cx, into)
    }
}

impl AsyncWrite for Overheard {
    fn poll_write(mut self: Pin<&mut Self>, cx: &mut Context<'_>, bytes: &[u8]) -> Poll<io::Result<usize>> {
        let written = Pin::new(&mut self.stream).poll_write(cx, bytes);
        if written.is_ready() {
            let text = String::from_utf8_lossy(bytes);
            let bearers = regexp!(r"authorization: Bearer (\S+)", "gi").match_all(&text);
            let bearers = bearers.iter().map(|bearer| bearer.get(1).unwrap().to_owned());
            self.links.sent.borrow_mut().extend(bearers);
        }
        written
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Pin::new(&mut self.stream).poll_shutdown(cx)
    }
}

/// This daemon's side: a config directory with `box` pinned, and its `remotes[]` entry.
pub struct Here {
    dir: TempDir,
    pub spec: RemoteDaemonSpec,
    /// The coordinator's enrollment of `box`.
    pub file: String,
}

pub fn here() -> Here {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("auth/remotes")).unwrap();
    let spec = json!({
        "id": "box",
        "name": "Build box",
        "destination": "me@127.0.0.1",
        "remotePort": 6722,
    });
    let here = Here {
        spec: RemoteDaemonSpec::parse(&spec).unwrap(),
        file: enrollment_file(dir.path().to_str().unwrap(), "box", PURPOSE),
        dir,
    };
    std::fs::write(here.remotes("box.known_hosts"), format!("127.0.0.1 {KEY}\n")).unwrap();
    here
}

/// How a link is enrolled.
pub struct Enroll {
    pub rotate: bool,
    pub expires_at: Option<i64>,
    pub spec: Option<RemoteDaemonSpec>,
    /// Who enrolls it (#1899).
    pub enrolled_by: Option<&'static str>,
    /// What it warned of.
    pub warnings: Rc<RefCell<Vec<String>>>,
}

impl Default for Enroll {
    fn default() -> Self {
        Enroll {
            rotate: false,
            expires_at: None,
            spec: None,
            enrolled_by: Some(OWNER),
            warnings: Rc::default(),
        }
    }
}

impl Enroll {
    pub fn rotating() -> Self {
        Enroll {
            rotate: true,
            ..Enroll::default()
        }
    }
}

impl Here {
    pub fn config_dir(&self) -> String {
        self.dir.path().to_str().unwrap().to_owned()
    }

    /// A file beside the enrollment.
    pub fn remotes(&self, name: &str) -> String {
        let file = self.dir.path().join("auth/remotes").join(name);
        file.to_str().unwrap().to_owned()
    }

    /// `box` on another port.
    pub fn moved(&self) -> RemoteDaemonSpec {
        RemoteDaemonSpec {
            remote_port: Some(6723),
            ..self.spec.clone()
        }
    }

    pub fn enrollment(&self) -> Option<Enrollment> {
        read_enrollment(&self.file, PURPOSE).unwrap()
    }

    /// The coordinator credential on file for `box` now.
    pub fn token(&self) -> String {
        let name = self.enrollment().unwrap().token_file.unwrap();
        std::fs::read_to_string(self.remotes(&name)).unwrap().trim().to_owned()
    }

    /// The record as a release from before #1899 wrote it: everything but `enrolledBy`.
    pub fn forget_owner(&self) {
        let mut record = parse_slice(&std::fs::read(&self.file).unwrap()).unwrap();
        record.as_object_mut().unwrap().shift_remove("enrolledBy").unwrap();
        std::fs::write(&self.file, stringify(&record)).unwrap();
    }

    pub async fn enroll(&self, linked: &Rc<Linked>, enroll: Enroll) -> Result<Enrollment> {
        let spec = enroll.spec.unwrap_or_else(|| self.spec.clone());
        let warnings = enroll.warnings;
        let linked = linked.clone();
        enroll_remote(EnrollOptions {
            profile: remote_profile(&spec)?,
            remote: spec,
            known_hosts_file: self.remotes("box.known_hosts"),
            purpose: PURPOSE,
            file: self.file.clone(),
            workflows: Vec::new(),
            receipts_dir: format!("{}/.orrery/delegations", self.config_dir()),
            parent_active: None,
            credential: EnrollCredential::Issue(IssueRequest {
                principal: relay_principal(),
                rotate: enroll.rotate,
                expires_at: enroll.expires_at,
                enrolled_by: enroll.enrolled_by.map(str::to_owned),
            }),
            warn: Rc::new(move |warning| warnings.borrow_mut().push(warning.to_owned())),
            host_keys: Vec::new(),
            jump_host_keys: Vec::new(),
            locked: None,
            tunnel: Some(Rc::new(move |_, _| linked.tunnel())),
            before_commit: None,
            after_commit: None,
        })
        .await
    }

    /// The links of this daemon, `box` alone, probed at every list.
    pub fn links(&self, linked: &Rc<Linked>) -> Links {
        self.links_fresh_for(0, linked)
    }

    /// The same, where a probe answers again for a minute.
    pub fn cached(&self, linked: &Rc<Linked>) -> Links {
        self.links_fresh_for(60_000, linked)
    }

    fn links_fresh_for(&self, fresh_ms: i64, linked: &Rc<Linked>) -> Links {
        let dialled = Rc::new(Dialled {
            to: linked.clone(),
            moved_to: RefCell::default(),
            remotes: RefCell::new(vec![self.spec.clone()]),
            linked: RefCell::new(vec!["box".to_owned()]),
            workspace_id: RefCell::new(WORKSPACE.to_owned()),
            offset: Cell::new(0),
            gate: RefCell::default(),
            after_open: RefCell::default(),
            sent: RefCell::default(),
        });
        let config = {
            let dialled = dialled.clone();
            Rc::new(move || LinkedDaemonsConfig {
                linked: dialled.linked.borrow().clone(),
                remotes: dialled.remotes.borrow().iter().cloned().map(Rc::new).collect(),
            })
        };
        let workspace_id = {
            let dialled = dialled.clone();
            Rc::new(move || {
                let id = dialled.workspace_id.borrow().clone();
                Box::pin(async { Ok(id) }) as _
            })
        };
        let mut options = LinkedDaemonsOptions::new(self.config_dir(), config, workspace_id);
        options.fresh_ms = fresh_ms;
        options.timeout_ms = 2000;
        options.clock = dialled.clone();
        options.tunnel = Some({
            let dialled = dialled.clone();
            Rc::new(move |remote, _| dialled.tunnel(remote))
        });
        Links {
            daemons: LinkedDaemons::new(options),
            dialled,
        }
    }
}

pub struct Links {
    pub daemons: LinkedDaemons,
    pub dialled: Rc<Dialled>,
}

type AfterOpen = Box<dyn Fn(&Rc<Dialled>) -> LocalBoxFuture<'static, ()>>;

/// The configuration, workspace and clock the links are read under, which a test changes as it goes,
/// and what was sent on them.
pub struct Dialled {
    to: Rc<Linked>,
    /// What `box` reaches once it is on another port.
    pub moved_to: RefCell<Option<Rc<Linked>>>,
    pub remotes: RefCell<Vec<RemoteDaemonSpec>>,
    pub linked: RefCell<Vec<String>>,
    pub workspace_id: RefCell<String>,
    /// How far this daemon's clock is ahead.
    pub offset: Cell<i64>,
    pub gate: RefCell<Option<Rc<Gate>>>,
    /// Runs once a tunnel has opened and before anything is sent on it.
    pub after_open: RefCell<Option<AfterOpen>>,
    /// Every bearer credential written to any stream, in order.
    pub sent: RefCell<Vec<String>>,
}

impl Dialled {
    fn tunnel(self: &Rc<Self>, remote: &RemoteDaemonSpec) -> Rc<dyn RemoteTunnel> {
        let moved = self.moved_to.borrow().clone();
        let moved = moved.filter(|_| remote.remote_port == Some(6723));
        Rc::new(Tunnel {
            to: moved.unwrap_or_else(|| self.to.clone()),
            links: Some(self.clone()),
        })
    }
}

impl Clock for Dialled {
    fn now(&self) -> i64 {
        system_clock().now() + self.offset.get()
    }
}

/// A hold on each tunnel as it opens, after the local checks and before anything is sent: a probe waits
/// there until released, so a test can change what is configured while it runs.
pub struct Gate {
    pub hold: Cell<bool>,
    held: RefCell<Vec<Resolver<()>>>,
    arrived: watch::Sender<usize>,
}

pub fn gate() -> Rc<Gate> {
    Rc::new(Gate {
        hold: Cell::new(true),
        held: RefCell::default(),
        arrived: watch::Sender::new(0),
    })
}

impl Gate {
    async fn pass(&self) {
        if !self.hold.get() {
            return;
        }
        let (released, release) = Promise::with_resolver();
        self.held.borrow_mut().push(release);
        self.arrived.send_modify(|arrived| *arrived += 1);
        released.await;
    }

    /// Waits until `n` probes in all have reached the hold.
    pub async fn arrivals(&self, n: usize) {
        let mut arrived = self.arrived.subscribe();
        arrived.wait_for(|arrived| *arrived >= n).await.unwrap();
    }

    /// Lets every probe held now go on; later ones are held again unless `hold` is off.
    pub fn release(&self) {
        for held in self.held.take() {
            held.resolve(());
        }
    }
}
