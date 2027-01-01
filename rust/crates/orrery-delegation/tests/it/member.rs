//! A member daemon, scripted: its credential store, its `orrery auth` CLI and its daemon's answers. From
//! packages/daemon/test/enrollment-purposes-2011.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialInfo, CredentialStore, IssueOptions};
use orrery_auth::link_proof::{LINK_PROOF_PATH, answer_link_proof};
use orrery_auth::operations::OPERATIONS;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope};
use orrery_auth::transport::IncomingRequest;
use orrery_base::{Clock, Json, OrreryError, Result, SystemClock, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_delegation::daemon_session::DELEGATION_METHODS;
use orrery_delegation::enrollment::*;
use orrery_delegation::purposes::{EnrollmentPurpose, issuing_principal};
use orrery_delegation::remote::remote_profile;
use orrery_delegation::remote_client::StreamConnect;
use orrery_js::json::{from_value, parse, stringify};
use orrery_js::{buffer, date};
use orrery_model::RemoteDaemonSpec;
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::remote_access::{
    Connection, PinState, RemoteResult, RemoteTunnel, TunnelRefusal, TunnelRefusalCode, TunnelState, pin_state,
    tunnel_key_identity,
};
use orrery_sys::crypto;
use orrery_testkit::TempWorkspace;
use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

pub const WORKSPACE: &str = "11111111-1111-4111-8111-111111111111";
pub const OTHER_WORKSPACE: &str = "33333333-3333-4333-8333-333333333333";
const HUB_WORKSPACE: &str = "44444444-4444-4444-8444-444444444444";
pub const DAY: i64 = 24 * 60 * 60 * 1000;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Release {
    Current,
    /// Its release has no `dashboard` preset.
    BeforeDashboard,
    /// Its CLI runs without the flag.
    FlagOff,
}

/// How its daemon answers the workspace proof.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Proof {
    Current,
    /// The path is not found, as on a release from before the proof or one without the flag.
    None,
    /// No more proofs for now.
    TooMany,
    /// The first proof it ever gave, again.
    Replays,
    /// An answer of the right shape and no meaning.
    Garbage,
    /// The proof, and then the connection is closed.
    Closes,
}

/// A request its daemon received, on any path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Received {
    pub path: String,
    /// The public id of the credential it carried, if it carried one.
    pub credential_id: Option<String>,
    pub connection: usize,
}

pub struct Member {
    pub credentials: CredentialStore,
    /// A host key, as a known_hosts line would hold it.
    pub host_key: String,
    pub workspace_id: RefCell<String>,
    /// The workspace its `hello` names, when that is not the one it proves.
    pub hello_names: RefCell<Option<String>>,
    /// The principal its discovery names, when that is not the credential's.
    pub answers_for: RefCell<Option<String>>,
    pub release: Cell<Release>,
    /// Issue from this preset whatever was asked for: a member that hands out more than a read.
    pub issues_as: Cell<Option<PresetName>>,
    /// Refuse `auth revoke`.
    pub refuses_revoke: Cell<bool>,
    /// What the ssh user's shell prints before every command's output.
    pub shell_noise: Cell<&'static str>,
    /// The connection is lost under `auth issue`, before the member has issued anything.
    pub loses_issue: Cell<bool>,
    pub proof: Cell<Proof>,
    /// Permissions its daemon grants every credential beyond what the record holds: widened after issue.
    pub also_holds: RefCell<Vec<Permission>>,
    /// Methods its daemon lists as callable by every credential, whatever its permissions.
    pub also_answers: RefCell<Vec<String>>,
    /// Every `auth` command its CLI was run with.
    pub commands: RefCell<Vec<Vec<String>>>,
    /// Every call its daemon received, with the public id of the credential it carried.
    pub calls: RefCell<Vec<(String, Option<String>)>>,
    pub requests: RefCell<Vec<Received>>,
    first_proof: RefCell<Option<String>>,
    connections: Cell<usize>,
}

impl Member {
    pub fn start() -> Rc<Self> {
        let key = crypto::random_bytes::<51>();
        Rc::new(Member {
            credentials: CredentialStore::in_memory().unwrap(),
            host_key: format!("ssh-ed25519 {}", buffer::to_base64(&key)),
            workspace_id: RefCell::new(WORKSPACE.to_owned()),
            hello_names: RefCell::default(),
            answers_for: RefCell::default(),
            release: Cell::new(Release::Current),
            issues_as: Cell::default(),
            refuses_revoke: Cell::default(),
            shell_noise: Cell::default(),
            loses_issue: Cell::default(),
            proof: Cell::new(Proof::Current),
            also_holds: RefCell::default(),
            also_answers: RefCell::default(),
            commands: RefCell::default(),
            calls: RefCell::default(),
            requests: RefCell::default(),
            first_proof: RefCell::default(),
            connections: Cell::default(),
        })
    }

    pub fn fingerprint(&self) -> String {
        let key = buffer::from_base64(self.host_key.split(' ').nth(1).unwrap());
        let digest = buffer::to_base64(&crypto::sha256(&key));
        format!("SHA256:{}", digest.trim_end_matches('='))
    }

    pub fn issued_to(&self, credential_id: &str) -> Option<CredentialInfo> {
        self.credentials
            .list()
            .into_iter()
            .find(|held| held.id == credential_id)
    }

    pub fn revoked(&self, credential_id: &str) -> bool {
        self.issued_to(credential_id).unwrap().revoked_at.is_some()
    }

    /// What its daemon was asked, by method.
    pub fn asked(&self) -> Vec<String> {
        self.calls.borrow().iter().map(|(method, _)| method.clone()).collect()
    }

    /// Every request it received, as its path and the credential it carried.
    pub fn received(&self) -> Vec<(String, Option<String>)> {
        let requests = self.requests.borrow();
        requests
            .iter()
            .map(|r| (r.path.clone(), r.credential_id.clone()))
            .collect()
    }

    pub fn forget(&self) {
        self.calls.borrow_mut().clear();
        self.requests.borrow_mut().clear();
        self.commands.borrow_mut().clear();
    }

    pub fn reached_by_nothing(&self) -> bool {
        self.calls.borrow().is_empty() && self.requests.borrow().is_empty() && self.commands.borrow().is_empty()
    }

    /// No request it ever received carried a credential.
    pub fn never_sent_a_credential(&self) -> bool {
        self.calls.borrow().is_empty() && self.requests.borrow().iter().all(|r| r.credential_id.is_none())
    }

    pub fn connect(self: &Rc<Self>) -> StreamConnect {
        let member = self.clone();
        Rc::new(move || Ok(member.dial()))
    }

    fn dial(self: &Rc<Self>) -> Box<dyn Connection> {
        let (near, far) = tokio::io::duplex(256 * 1024);
        let connection = self.connections.replace(self.connections.get() + 1);
        tokio::task::spawn_local(self.clone().serve(far, connection));
        Box::new(near)
    }

    async fn serve(self: Rc<Self>, mut stream: DuplexStream, connection: usize) {
        while let Some((request, body)) = read_request(&mut stream).await {
            let bearer = request
                .header("authorization")
                .and_then(|value| value.strip_prefix("Bearer "));
            let credential_id = bearer.map(|token| credential_id_of(token).to_owned());
            self.requests.borrow_mut().push(Received {
                path: request.url.clone(),
                credential_id: credential_id.clone(),
                connection,
            });
            let proving = request.url == LINK_PROOF_PATH;
            let (status, answer) = if proving {
                self.prove(&request)
            } else {
                let call = parse(&body).unwrap();
                let method = call["method"].as_str().unwrap().to_owned();
                let answer = self.answer(&method, bearer.unwrap_or_default());
                self.calls.borrow_mut().push((method, credential_id));
                let mut message = json!({ "kind": "response", "id": call["id"] });
                message
                    .as_object_mut()
                    .unwrap()
                    .extend(answer.as_object().unwrap().clone());
                (200, message)
            };
            let closes = proving && self.proof.get() == Proof::Closes;
            let answer = stringify(&answer);
            let connection = if closes { "connection: close\r\n" } else { "" };
            let head = format!(
                "HTTP/1.1 {status} Answer\r\ncontent-type: application/json\r\n{connection}content-length: {}\r\n\r\n",
                answer.len()
            );
            let sent = stream.write_all(format!("{head}{answer}").as_bytes()).await;
            if sent.is_err() || closes {
                return;
            }
        }
    }

    fn prove(&self, request: &IncomingRequest) -> (u16, Json) {
        let proved = match self.proof.get() {
            Proof::None => Err(404),
            Proof::TooMany => Err(429),
            _ => answer_link_proof(request, &self.credentials, &self.workspace_id.borrow()),
        };
        let proof = match proved {
            Err(status) => return (status, json!({ "kind": "response", "id": 0, "ok": false })),
            Ok(proof) => proof,
        };
        let first = self
            .first_proof
            .borrow_mut()
            .get_or_insert_with(|| proof.clone())
            .clone();
        let proof = match self.proof.get() {
            Proof::Replays => first,
            Proof::Garbage => buffer::to_base64url(&crypto::random_bytes::<32>()),
            _ => proof,
        };
        (200, json!({ "proof": proof }))
    }

    fn answer(&self, method: &str, token: &str) -> Json {
        let refused =
            |code: &str, message: String| json!({ "ok": false, "error": { "code": code, "message": message } });
        let Ok(principal) = self.credentials.authenticate(token) else {
            return refused("AUTH_INVALID", "invalid credential".to_owned());
        };
        let mut holds: Vec<Permission> = principal.permissions.iter().copied().collect();
        holds.extend(
            self.also_holds
                .borrow()
                .iter()
                .filter(|p| !principal.permissions.contains(*p)),
        );
        let identity =
            |workspace: &str| json!({ "workspaceId": workspace, "instanceId": "22222222-2222-4222-8222-222222222222" });
        let workspace = self.workspace_id.borrow();
        match method {
            "hello" => {
                let named = self.hello_names.borrow();
                let mut methods = vec!["hello", "operator.discover"];
                methods.extend(DELEGATION_METHODS);
                json!({ "ok": true, "result": {
                    "protocol": PROTOCOL_VERSION,
                    "orreryVersion": "0.0.0",
                    "capabilities": [],
                    "methods": methods,
                    "identity": identity(named.as_ref().unwrap_or(&workspace)),
                }})
            }
            "operator.discover" => {
                let also = self.also_answers.borrow();
                let operations: Vec<&str> = OPERATIONS
                    .iter()
                    .filter(|(name, spec)| {
                        let needed = spec.permission.iter().chain(spec.additional_permissions);
                        also.iter().any(|method| method == name)
                            // A mobile operation is a device credential's alone, never listed here.
                            || (spec.mobile.is_none() && needed.into_iter().all(|p| holds.contains(p)))
                    })
                    .map(|(name, _)| *name)
                    .collect();
                let mut scope = json!(principal.scope);
                scope["permissions"] = json!(holds.iter().take(32).collect::<Vec<_>>());
                json!({ "ok": true, "result": {
                    "target": identity(&workspace),
                    "protocol": PROTOCOL_VERSION,
                    "orreryVersion": "0.0.0",
                    "principalId": self.answers_for.borrow().as_ref().unwrap_or(&principal.id),
                    "authentication": "credential",
                    "scope": scope,
                    "operations": operations.iter().take(100).collect::<Vec<_>>(),
                    "allOperations": operations,
                    "collections": [],
                    "asOf": SystemClock.iso_now(),
                }})
            }
            _ => refused("PROTOCOL_METHOD", format!("unknown method {method}")),
        }
    }

    /// What `orrery auth …` over ssh would answer.
    async fn cli(&self, command: &[String]) -> RemoteResult {
        // ssh takes a while: others get to run.
        tokio::task::yield_now().await;
        self.commands.borrow_mut().push(command.to_vec());
        let done = |code, stdout: String, line: &str| RemoteResult {
            code,
            stdout: format!("{}{stdout}", self.shell_noise.get()),
            server_lines: if line.is_empty() { vec![] } else { vec![line.to_owned()] },
            ran_as: None,
        };
        let refused = |line: &str| done(1, String::new(), line);
        let words: Vec<&str> = command.iter().map(String::as_str).collect();
        let [_, "auth", verb, rest @ ..] = &words[..] else {
            return refused("unknown command");
        };
        let after = |flag: &str| {
            let at = rest.iter().position(|word| *word == flag)?;
            rest.get(at + 1).copied()
        };
        match *verb {
            "issue" if self.loses_issue.get() => done(255, String::new(), ""),
            "issue" => {
                let asked = PresetName::parse(after("--preset").unwrap()).unwrap();
                match self.release.get() {
                    Release::BeforeDashboard if asked == PresetName::Dashboard => {
                        return refused("CONFIG_INVALID: --preset must be one of owner, operator, viewer, client");
                    }
                    Release::FlagOff if asked == PresetName::Dashboard => {
                        return refused(
                            "CONFIG_INVALID: --preset dashboard needs the experimental 'daemon-dashboard' flag: set experimental: { daemon-dashboard: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=daemon-dashboard",
                        );
                    }
                    _ => {}
                }
                let preset = self.issues_as.get().unwrap_or(asked);
                let workflows: Vec<String> = rest
                    .windows(2)
                    .filter(|pair| pair[0] == "--workflow-scope")
                    .map(|pair| pair[1].to_owned())
                    .collect();
                let issued = self
                    .credentials
                    .issue(IssueOptions {
                        principal: rest[0].to_owned(),
                        preset: Some(preset),
                        label: after("--label").map(str::to_owned),
                        scope: Some(ResourceScope {
                            workflows: if workflows.is_empty() {
                                preset.scope().workflows
                            } else {
                                Grant::Only(workflows)
                            },
                            ..preset.scope()
                        }),
                        expires_at: after("--expires-at").map(|at| date::parse(at).unwrap()),
                        ..Default::default()
                    })
                    .await
                    .unwrap();
                let issued = json!({ "token": issued.token, "credential": issued.credential });
                done(0, stringify(&issued), "")
            }
            "list" => done(0, stringify(&self.credentials.list()), ""),
            "revoke" if !self.refuses_revoke.get() && self.credentials.revoke(rest.last().unwrap()).await.unwrap() => {
                done(0, "{}".to_owned(), "")
            }
            _ => refused("refused"),
        }
    }
}

/// A request's head and its body, or `None` once the client has closed the connection.
pub async fn read_request(stream: &mut DuplexStream) -> Option<(IncomingRequest, String)> {
    let mut text = Vec::new();
    loop {
        let mut buffer = [0; 4096];
        let n = stream.read(&mut buffer).await.ok().filter(|n| *n > 0)?;
        text.extend_from_slice(&buffer[..n]);
        let read = std::str::from_utf8(&text).unwrap();
        let Some((head, body)) = read.split_once("\r\n\r\n") else {
            continue;
        };
        let mut lines = head.lines();
        let first: Vec<&str> = lines.next().unwrap().split(' ').collect();
        let headers = lines.filter_map(|line| line.split_once(": "));
        let request = IncomingRequest::new(first[0], first[1], headers, None);
        let length: usize = request.header("content-length").unwrap_or("0").parse().unwrap();
        if body.len() >= length {
            return Some((request, body.to_owned()));
        }
    }
}

/// The enrolling tunnel: pins the member's key on first use, and reaches its CLI and daemon.
pub struct TunnelTo {
    pub member: Rc<Member>,
    pin_file: String,
    pinned_only: bool,
    sealed: RefCell<Option<String>>,
    /// ssh cannot reach the machine.
    pub down: bool,
    /// Another program there, which has the daemon's port from the second connection on.
    pub taker: Option<Rc<Member>>,
    dialled: Cell<bool>,
}

impl TunnelTo {
    pub fn new(member: &Rc<Member>, pin_file: &str, pinned_only: bool) -> Self {
        TunnelTo {
            member: member.clone(),
            pin_file: pin_file.to_owned(),
            pinned_only,
            sealed: RefCell::default(),
            down: false,
            taker: None,
            dialled: Cell::default(),
        }
    }
}

#[async_trait(?Send)]
impl RemoteTunnel for TunnelTo {
    fn state(&self) -> TunnelState {
        TunnelState::Open
    }

    fn pinned_keys(&self) -> Option<String> {
        self.sealed.borrow().clone()
    }

    async fn open(&self) -> Result<()> {
        if self.down {
            return Err(OrreryError::plain(
                "ssh: connect to host member.example port 22: Connection refused",
            ));
        }
        if pin_state(&self.pin_file) == PinState::None {
            if self.pinned_only {
                return Err(OrreryError::foreign(TunnelRefusal(TunnelRefusalCode::HostKeyMissing)));
            }
            let pin = std::path::Path::new(&self.pin_file);
            std::fs::create_dir_all(pin.parent().unwrap()).unwrap();
            std::fs::write(pin, format!("member.example {}\n", self.member.host_key)).unwrap();
        }
        *self.sealed.borrow_mut() = Some(tunnel_key_identity(&self.pin_file, false));
        Ok(())
    }

    fn connect(&self) -> Result<Box<dyn Connection>> {
        let again = self.dialled.replace(true);
        Ok(self.taker.as_ref().filter(|_| again).unwrap_or(&self.member).dial())
    }

    async fn exec(&self, command: &[String], _timeout_ms: u64) -> Result<RemoteResult> {
        Ok(self.member.cli(command).await)
    }

    async fn close(&self) {}
}

pub fn spec(more: Json) -> RemoteDaemonSpec {
    let mut spec = json!({
        "id": "member",
        "name": "Member",
        "destination": "ops@member.example",
        "serverCommand": "orrery",
    });
    spec.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    from_value(spec).unwrap()
}

pub fn principal_for(purpose: EnrollmentPurpose) -> String {
    issuing_principal(purpose, HUB_WORKSPACE, "hub-box.example")
}

/// This daemon's side: its config directory, with the flags the tests need on.
pub struct Hub {
    pub work: TempWorkspace,
    pub warnings: Rc<RefCell<Vec<String>>>,
    _flags: OnlyFeatures,
}

impl Hub {
    pub fn new() -> Self {
        Hub {
            work: TempWorkspace::new(),
            warnings: Rc::default(),
            _flags: only_features(&["daemon-dashboard", "coordinator", "coordinator-remote"]),
        }
    }

    pub fn dir(&self) -> String {
        self.work.path().display().to_string()
    }

    /// A file under `auth/remotes`.
    pub fn file(&self, name: &str) -> String {
        self.work.join(&format!("auth/remotes/{name}")).display().to_string()
    }

    pub fn has(&self, name: &str) -> bool {
        std::fs::exists(self.file(name)).unwrap()
    }

    pub fn files(&self) -> Vec<String> {
        if self.has("") {
            self.work.list("auth/remotes")
        } else {
            vec![]
        }
    }

    pub fn read(&self, name: &str) -> String {
        std::fs::read_to_string(self.file(name)).unwrap()
    }

    /// As `orrery remote enroll` and `remotes.enroll` ask for it. Tests change what they are about.
    pub fn options(&self, member: &Rc<Member>, purpose: EnrollmentPurpose) -> EnrollOptions {
        let remote = spec(json!({}));
        let warnings = self.warnings.clone();
        let to = member.clone();
        EnrollOptions {
            profile: remote_profile(&remote).unwrap(),
            known_hosts_file: self.file("member.known_hosts"),
            purpose,
            file: enrollment_file(&self.dir(), "member", purpose),
            workflows: if purpose == EnrollmentPurpose::Delegation {
                vec!["build".to_owned()]
            } else {
                vec![]
            },
            receipts_dir: self.work.join(".orrery/delegations").display().to_string(),
            parent_active: None,
            credential: EnrollCredential::Issue(IssueRequest {
                principal: principal_for(purpose),
                ..Default::default()
            }),
            warn: Rc::new(move |message| warnings.borrow_mut().push(message.to_owned())),
            host_keys: vec![member.fingerprint()],
            jump_host_keys: vec![],
            locked: None,
            tunnel: Some(Rc::new(move |pin_file, pinned_only| {
                Rc::new(TunnelTo::new(&to, pin_file, pinned_only))
            })),
            before_commit: None,
            after_commit: None,
            remote,
        }
    }

    pub async fn enroll(&self, member: &Rc<Member>, purpose: EnrollmentPurpose) -> Result<Enrollment> {
        enroll_remote(self.options(member, purpose)).await
    }

    /// Enroll again over the pins that are there, with a change to the request.
    pub async fn enroll_again(
        &self,
        member: &Rc<Member>,
        purpose: EnrollmentPurpose,
        change: impl FnOnce(&mut IssueRequest),
    ) -> Result<Enrollment> {
        let mut options = self.options(member, purpose);
        options.host_keys.clear();
        let mut request = IssueRequest {
            principal: principal_for(purpose),
            ..Default::default()
        };
        change(&mut request);
        options.credential = EnrollCredential::Issue(request);
        enroll_remote(options).await
    }

    pub fn warned(&self) -> String {
        self.warnings.borrow().join("\n")
    }
}

/// A refusal's code, `details.reason` and message.
pub fn refusal<T: std::fmt::Debug>(result: Result<T>) -> (String, Json, String) {
    let error = result.unwrap_err();
    let reason = error.details().and_then(|details| details.get("reason").cloned());
    (
        error.code().as_str().to_owned(),
        reason.unwrap_or_default(),
        error.message().to_owned(),
    )
}
