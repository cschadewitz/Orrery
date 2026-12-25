//! coordinator-preset-1897.test.ts, what needs a remote daemon: a coordinator enrollment has the remote
//! issue a read-only credential into this purpose's own record and generation file, proven against the
//! remote's own API, and leaves delegation's enrollment alone. The preset itself is in `tests/calls`.
//!
//! Two real daemons' worth of files, one daemon: the remote is a daemon with token authentication, and the
//! ssh hop is a stand-in, whose streams reach that daemon and whose commands act on its credential store as
//! `orrery auth` there would. `linked_daemons` uses both too. Synthetic credentials only.
//!
//! `unenrollRemote` is the CLI's alone, so what the TypeScript cases ask of it has no Rust.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::convert::Infallible;
use std::path::Path;
use std::rc::Rc;

use async_trait::async_trait;
use bytes::Bytes;
use http::{Request, Response};
use http_body_util::{BodyExt, Full};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use orrery_auth::credentials::{CredentialInfo, IssueOptions};
use orrery_auth::principal::{Permission, PresetName, ResourceScope, coordinator_preset_permissions, unrestricted};
use orrery_base::{ErrorCode, Json, Result, iso_from_ms, json, spawn, system_clock};
use orrery_delegation::enrollment::{
    EnrollCredential, EnrollOptions, Enrollment, IssueRequest, enroll_remote, enrollment_file, pending_revoke_file,
    read_enrollment, read_pending_revokes,
};
use orrery_delegation::purposes::EnrollmentPurpose;
use orrery_delegation::remote::remote_profile;
use orrery_js::json::{parse_slice, stringify, to_value};
use orrery_js::{date, regexp};
use orrery_model::RemoteDaemonSpec;
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_protocol::generated::operator_reads::OperatorDiscovery;
use orrery_protocol::operator_reads::discovered_operations;
use orrery_protocol::remote_access::{Connection, RemoteResult, RemoteTunnel, TunnelState};
use orrery_schema::Parse;
use orrery_server::{DaemonOptions, OperatorSources};
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::{assert_eq, assert_ne};
use tokio::io::duplex;

use crate::daemon::{Answer, Daemon, Parts};
use crate::fixture::Fixture;
use crate::support::typed;

pub const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIFixtureKeyFixtureKeyFixtureKeyFixtureKey0";
/// The coordinator's workspace.
pub const WORKSPACE: &str = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";
/// Who a remote issues this workspace's coordinator credential to.
pub const PRINCIPAL: &str = "coordinator-0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";
/// The principal on this daemon who enrolls the link, and so owns it (#1899).
pub const OWNER: &str = "owner";

/// The write grants the preset does not hold until the member enforces an approved action itself.
const WRITES: [Permission; 3] = [Permission::RunsStart, Permission::RunsControl, Permission::InputsAnswer];
/// A method each write grant guards, on the member's own API.
const WRITE_METHODS: [&str; 3] = ["runs.admit", "runs.cancel", "inputs.answer"];

const COORDINATOR: EnrollmentPurpose = EnrollmentPurpose::Coordinator;
const DELEGATION: EnrollmentPurpose = EnrollmentPurpose::Delegation;

/// The coordinator's features, remote use among them.
pub fn remote_on() -> OnlyFeatures {
    only_features(&["coordinator", "coordinator-remote"])
}

/// The operator reads beside what the rig serves.
pub fn reads_for_operators(options: &mut DaemonOptions) {
    options.operator = Some(OperatorSources::default());
}

/// How the remote's `auth issue --preset coordinator` answers.
pub enum IssueAs {
    /// As `orrery auth issue` there would, with `--permission` naming exactly what to hold.
    Coordinator,
    /// Another preset, whatever was asked.
    Preset(PresetName),
    Refuse,
    /// Exactly these under the coordinator preset's scope, whatever was asked: a release that ignores
    /// `--permission`.
    Exactly(Vec<Permission>),
    /// These, but honouring `--permission` as this CLI does: an older release whose preset means more.
    Meaning(Vec<Permission>),
}

/// A remote daemon with token authentication, and an ssh stand-in that reaches it.
pub struct Remote {
    pub daemon: Daemon,
    pub issue_as: RefCell<IssueAs>,
    /// The tunnels opened, so a test can see that a refused daemon was never dialled.
    pub opened: Cell<usize>,
    /// The commands run there.
    pub commands: RefCell<Vec<Vec<String>>>,
}

impl Remote {
    pub async fn start() -> Rc<Self> {
        let parts = Parts {
            with: Some(Box::new(reads_for_operators)),
            ..Parts::over(Fixture::empty())
        };
        Rc::new(Remote {
            daemon: Daemon::start(parts).await,
            issue_as: RefCell::new(IssueAs::Coordinator),
            opened: Cell::new(0),
            commands: RefCell::default(),
        })
    }

    pub fn tunnel(self: &Rc<Self>) -> Rc<dyn RemoteTunnel> {
        Rc::new(Tunnel(self.clone()))
    }

    async fn call(&self, token: &str, method: &str) -> Answer {
        self.daemon.call(token, method, json!({})).await
    }

    fn credentials(&self) -> Vec<CredentialInfo> {
        self.daemon.credentials.list()
    }

    #[track_caller]
    fn credential(&self, id: &str) -> CredentialInfo {
        let mut held = self.credentials().into_iter();
        held.find(|held| held.id == id).expect("a credential of the remote")
    }

    /// One request of the stream a tunnel gave, as the daemon answers it.
    async fn respond(&self, request: Request<Incoming>) -> Response<Full<Bytes>> {
        assert_eq!((request.method().as_str(), request.uri().path()), ("POST", "/rpc"));
        let bearer = request.headers()["authorization"].to_str().unwrap();
        let token = bearer.strip_prefix("Bearer ").unwrap().to_owned();
        let body = request.into_body().collect().await.unwrap().to_bytes();
        let asked = parse_slice(&body).unwrap();
        let method = asked["method"].as_str().unwrap();
        let answer = match self.daemon.call(&token, method, asked["params"].clone()).await {
            Ok(result) => json!({ "kind": "response", "id": asked["id"], "ok": true, "result": result }),
            Err(error) => json!({ "kind": "response", "id": asked["id"], "ok": false, "error": error }),
        };
        Response::builder()
            .header("content-type", "application/json")
            .body(Full::new(Bytes::from(stringify(&answer))))
            .unwrap()
    }

    /// `orrery auth <args>`, there.
    async fn auth(&self, args: &[String]) -> Result<Json, &'static str> {
        let every = |flag: &str| -> Vec<&String> {
            let pairs = args.iter().zip(&args[1..]);
            pairs
                .filter(|(name, _)| *name == flag)
                .map(|(_, value)| value)
                .collect()
        };
        let after = |flag: &str| every(flag).into_iter().next().cloned();
        let credentials = &self.daemon.credentials;
        match args[1].as_str() {
            "issue" => {
                assert_eq!(after("--preset").as_deref(), Some("coordinator"));
                let named: Vec<_> = every("--permission")
                    .into_iter()
                    .map(|name| Permission::parse(name).unwrap())
                    .collect();
                let named = Some(named).filter(|named| !named.is_empty());
                let mut options = IssueOptions {
                    principal: args[2].clone(),
                    label: after("--label"),
                    expires_at: after("--expires-at").map(|at| date::parse(&at).unwrap()),
                    ..IssueOptions::default()
                };
                match &*self.issue_as.borrow() {
                    IssueAs::Coordinator => {
                        options.preset = Some(PresetName::Coordinator);
                        options.permissions = named;
                    }
                    IssueAs::Preset(preset) => options.preset = Some(*preset),
                    IssueAs::Refuse => return Err("--preset must be one of …"),
                    IssueAs::Exactly(held) => {
                        options.permissions = Some(held.clone());
                        options.scope = Some(unrestricted());
                    }
                    IssueAs::Meaning(preset) => {
                        options.permissions = named.or_else(|| Some(preset.clone()));
                        options.scope = Some(unrestricted());
                    }
                }
                let issued = credentials.issue(options).await.unwrap();
                Ok(json!({ "token": issued.token, "credential": issued.credential }))
            }
            "list" => Ok(json!(credentials.list())),
            "revoke" => {
                let id = after("--").unwrap();
                let revoked = credentials.revoke(&id).await.unwrap();
                revoked.then(|| json!({ "id": id, "revoked": true })).ok_or("")
            }
            _ => Err(""),
        }
    }
}

struct Tunnel(Rc<Remote>);

#[async_trait(?Send)]
impl RemoteTunnel for Tunnel {
    fn state(&self) -> TunnelState {
        TunnelState::Open
    }

    fn pinned_keys(&self) -> Option<String> {
        Some(KEY.to_owned())
    }

    async fn open(&self) -> Result<()> {
        self.0.opened.set(self.0.opened.get() + 1);
        Ok(())
    }

    fn connect(&self) -> Result<Box<dyn Connection>> {
        let (near, far) = duplex(64 * 1024);
        let remote = self.0.clone();
        let service = hyper::service::service_fn(move |request: Request<Incoming>| {
            let remote = remote.clone();
            async move { Ok::<_, Infallible>(remote.respond(request).await) }
        });
        spawn(hyper::server::conn::http1::Builder::new().serve_connection(TokioIo::new(far), service));
        Ok(Box::new(near))
    }

    async fn exec(&self, command: &[String], _timeout_ms: u64) -> Result<RemoteResult> {
        self.0.commands.borrow_mut().push(command.to_vec());
        let answer = match &command[1..] {
            args if args[0] == "auth" => self.0.auth(args).await,
            _ => Err(""),
        };
        let (code, stdout, said) = match answer {
            Ok(value) => (0, stringify(&value), ""),
            Err(said) => (2, String::new(), said),
        };
        Ok(RemoteResult {
            code,
            stdout,
            server_lines: Some(said.to_owned())
                .filter(|said| !said.is_empty())
                .into_iter()
                .collect(),
            ran_as: None,
        })
    }

    async fn close(&self) {}
}

/// This daemon's side: a config directory with the remote pinned, as an earlier enrollment left it, and
/// its `remotes[]` entry.
pub struct Here {
    dir: TempWorkspace,
    pub spec: RemoteDaemonSpec,
    /// The coordinator's enrollment of `box`.
    pub file: String,
}

pub fn here() -> Here {
    let dir = TempWorkspace::new();
    dir.write("auth/remotes/box.known_hosts", &format!("127.0.0.1 {KEY}\n"));
    let spec = json!({ "id": "box", "name": "Box", "destination": "me@127.0.0.1", "remotePort": 6722 });
    Here {
        spec: RemoteDaemonSpec::parse(&spec).unwrap(),
        file: enrollment_file(dir.path().to_str().unwrap(), "box", COORDINATOR),
        dir,
    }
}

/// What a test asks of an enrollment, and what it was warned of.
#[derive(Default)]
struct Enroll {
    rotate: bool,
    warnings: Rc<RefCell<Vec<String>>>,
}

impl Here {
    pub fn config_dir(&self) -> String {
        self.dir.path().to_str().unwrap().to_owned()
    }

    fn remotes(&self, name: &str) -> String {
        let file = self.dir.join("auth/remotes").join(name);
        file.to_str().unwrap().to_owned()
    }

    fn delegation_file(&self) -> String {
        enrollment_file(&self.config_dir(), "box", DELEGATION)
    }

    /// The names of the files beside the enrollments, in order.
    fn files(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.remotes("")).unwrap();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn token_files(&self) -> Vec<String> {
        let files = self.files().into_iter();
        files.filter(|name| name.ends_with(".token")).collect()
    }

    /// Every delegation file of the remote, by name, with its bytes.
    fn delegation_files(&self) -> BTreeMap<String, Vec<u8>> {
        let files = self.files().into_iter();
        let files = files.filter(|name| !name.contains(".coordinator.") && !name.ends_with(".known_hosts"));
        files
            .map(|name| {
                let bytes = std::fs::read(self.remotes(&name)).unwrap();
                (name, bytes)
            })
            .collect()
    }

    fn token(&self, record: &Enrollment) -> String {
        let file = self.remotes(record.token_file.as_ref().unwrap());
        std::fs::read_to_string(file).unwrap().trim().to_owned()
    }

    /// Enrolls the remote for the coordinator, as [`OWNER`].
    pub async fn enroll(&self, remote: &Rc<Remote>) -> Result<Enrollment> {
        self.enroll_with(remote, Enroll::default()).await
    }

    async fn enroll_with(&self, remote: &Rc<Remote>, enroll: Enroll) -> Result<Enrollment> {
        let remote = remote.clone();
        enroll_remote(EnrollOptions {
            profile: remote_profile(&self.spec)?,
            remote: self.spec.clone(),
            known_hosts_file: self.remotes("box.known_hosts"),
            purpose: COORDINATOR,
            file: self.file.clone(),
            workflows: Vec::new(),
            receipts_dir: format!("{}/.orrery/delegations", self.config_dir()),
            credential: EnrollCredential::Issue(IssueRequest {
                principal: PRINCIPAL.to_owned(),
                rotate: enroll.rotate,
                expires_at: None,
                enrolled_by: Some(OWNER.to_owned()),
            }),
            warn: Rc::new(move |warning| enroll.warnings.borrow_mut().push(warning.to_owned())),
            host_keys: Vec::new(),
            jump_host_keys: Vec::new(),
            locked: None,
            tunnel: Some(Rc::new(move |_, _| remote.tunnel())),
            before_commit: None,
            after_commit: None,
        })
        .await
    }

    /// The record and the generation file an enrollment of `purpose` left for a credential the remote has
    /// issued with `options`.
    async fn left_enrolled(&self, remote: &Remote, purpose: EnrollmentPurpose, options: IssueOptions) -> Held {
        let (principal, label) = (options.principal.clone(), options.label.clone());
        let issued = remote.daemon.credentials.issue(options).await.unwrap();
        let (id, infix) = (
            issued.credential.id,
            if purpose == COORDINATOR { ".coordinator" } else { "" },
        );
        let token_file = format!("box{infix}.{id}.token");
        let mut record = json!({
            "version": 1,
            "profile": "box",
            "route": {
                "destination": "me@127.0.0.1",
                "sshPort": null,
                "jump": null,
                "remotePort": 6722,
                "serverCommand": null,
                "serverConfig": null,
            },
            "keys": KEY,
            "workspaceId": remote.daemon.target.workspace_id,
            "principalId": principal,
            "credentialId": id,
            "enrolledAt": iso_from_ms(system_clock().now()),
            "issued": true,
            "tokenFile": token_file,
            "label": label,
        });
        if purpose == COORDINATOR {
            record["purpose"] = json!(purpose);
        }
        write_private(&self.remotes(&token_file), &format!("{}\n", issued.token));
        let file = enrollment_file(&self.config_dir(), "box", purpose);
        std::fs::write(&file, stringify(&record)).unwrap();
        let read = read_enrollment(&file, purpose).unwrap().unwrap();
        assert_eq!(read.credential_id, id);
        Held {
            token: issued.token,
            id,
        }
    }

    /// A delegation enrollment of the same remote, as `orrery remote enroll box --issue` leaves it: a
    /// client credential the remote issued under a delegation label, its own generation file and record.
    async fn delegation_enrolled(&self, remote: &Remote) -> Held {
        let scope: ResourceScope = typed(json!({ "workflows": ["remote-task"], "runs": "owned" }));
        let options = IssueOptions {
            principal: "delegate-ws".to_owned(),
            preset: Some(PresetName::Client),
            label: Some(format!("orrery-delegation-box-{}", "a1".repeat(8))),
            scope: Some(scope),
            ..IssueOptions::default()
        };
        self.left_enrolled(remote, DELEGATION, options).await
    }

    /// A coordinator enrollment as a build that issued write grants would have left it: a credential the
    /// remote holds with the reads and the writes, in this purpose's own record and generation file.
    async fn write_credential_enrolled(&self, remote: &Remote) -> Held {
        let options = IssueOptions {
            principal: PRINCIPAL.to_owned(),
            permissions: Some(reads_and(&WRITES)),
            scope: Some(unrestricted()),
            label: Some(format!("orrery-coordinator-box-{}", "b2".repeat(8))),
            ..IssueOptions::default()
        };
        self.left_enrolled(remote, COORDINATOR, options).await
    }
}

/// A credential the remote issued.
struct Held {
    token: String,
    id: String,
}

fn write_private(file: &str, text: &str) {
    std::fs::write(file, text).unwrap();
    #[cfg(unix)]
    std::fs::set_permissions(file, std::os::unix::fs::PermissionsExt::from_mode(0o600)).unwrap();
}

fn exists(file: &str) -> bool {
    Path::new(file).exists()
}

/// The preset's permissions and these.
fn reads_and(more: &[Permission]) -> Vec<Permission> {
    [&coordinator_preset_permissions(), more].concat()
}

/// The names of these permissions, in order.
fn names(permissions: &[Permission]) -> Vec<String> {
    let mut names: Vec<String> = typed(to_value(&permissions));
    names.sort();
    names
}

fn preset_names() -> Vec<String> {
    names(&coordinator_preset_permissions())
}

/// It refused as delegation refuses, and says why.
#[track_caller]
fn refusal(enrolled: Result<Enrollment>) -> String {
    let error = enrolled.unwrap_err();
    assert_eq!(*error.code(), ErrorCode::DelegationRefused, "{error}");
    error.message().to_owned()
}

// Coordinator enrollment (#1897)

#[test]
fn has_the_remote_issue_a_coordinator_preset_credential_proven_in_its_own_record_and_generation_file() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        let record = here.enroll(&remote).await.unwrap();
        assert_eq!(record.purpose, COORDINATOR);
        assert!(record.issued);
        assert_eq!(record.principal_id, PRINCIPAL);
        assert_eq!(record.workspace_id, remote.daemon.target.workspace_id);
        let token_file = format!("box.coordinator.{}.token", record.credential_id);
        assert_eq!(record.token_file.as_ref(), Some(&token_file));
        let label = record.label.as_ref().unwrap();
        assert!(regexp!("^orrery-coordinator-box-[0-9a-f]{16}$").test(label), "{label}");

        // The remote was asked for the coordinator preset, narrowed by name to its reads, and no workflow
        // scope.
        {
            let commands = remote.commands.borrow();
            let issue = commands.iter().find(|args| args[1..3] == ["auth", "issue"]).unwrap();
            for asked in ["--preset", "coordinator", "--label", label] {
                assert!(issue.iter().any(|arg| arg == asked), "{asked}");
            }
            assert!(!issue.iter().any(|arg| arg == "--workflow-scope"));
            let pairs = issue.iter().zip(&issue[1..]);
            let named = pairs.filter(|(flag, _)| *flag == "--permission");
            let mut named: Vec<_> = named.map(|(_, name)| name.clone()).collect();
            named.sort();
            assert_eq!(named, preset_names());
            for write in names(&WRITES) {
                assert!(!issue.contains(&write), "{write}");
            }
        }

        // Its own record and generation file, 0600; nothing of delegation's was written.
        assert_eq!(read_enrollment(&here.file, COORDINATOR).unwrap(), Some(record.clone()));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let held = std::fs::metadata(here.remotes(&token_file)).unwrap();
            assert_eq!(held.permissions().mode() & 0o777, 0o600);
        }
        assert!(!exists(&here.delegation_file()));
        assert!(!exists(&pending_revoke_file(&here.file)));

        // The remote reads it as exactly the preset: it reads runs, and refuses configuration, secrets and
        // memory.
        let token = here.token(&record);
        let discovery = remote.call(&token, "operator.discover").await.unwrap();
        let discovery = OperatorDiscovery::parse(&discovery).unwrap();
        let scope = to_value(&discovery.scope);
        assert_eq!(
            names(&typed::<Vec<Permission>>(scope["permissions"].clone())),
            preset_names()
        );
        let operations = discovered_operations(&discovery);
        assert!(operations.iter().any(|name| name == "runs.list"));
        let refused = ["config.get", "secrets.list", "memory.list"]
            .into_iter()
            .chain(WRITE_METHODS);
        for method in refused.clone().chain(["config.set", "daemon.maintenance"]) {
            assert!(!operations.iter().any(|name| name == method), "{method}");
        }
        remote.call(&token, "runs.list").await.unwrap();
        for method in refused {
            assert!(remote.call(&token, method).await.is_err(), "{method}");
        }
    });
}

#[test]
fn asks_for_nothing_with_the_coordinator_flag_off() {
    local(async {
        let _off = only_features(&[]);
        let (remote, here) = (Remote::start().await, here());
        refusal(here.enroll(&remote).await);
        assert!(remote.commands.borrow().is_empty());
        assert_eq!(here.files(), ["box.known_hosts"]);
    });
}

/// Nothing was saved, and the remote no longer accepts the one credential it issued.
#[track_caller]
fn assert_taken_back(remote: &Remote, here: &Here) {
    assert!(!exists(&here.file));
    assert_eq!(here.token_files(), [""; 0]);
    let held = remote.credentials();
    assert_eq!(held.len(), 1);
    assert!(held[0].revoked_at.is_some());
    assert_eq!(read_pending_revokes(&here.file, COORDINATOR).unwrap(), []);
}

#[test]
fn refuses_and_has_the_remote_revoke_a_credential_the_remote_reads_as_broader_than_the_preset() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        // A remote whose `coordinator` means more (an operator credential): never saved, and revoked.
        remote.issue_as.replace(IssueAs::Preset(PresetName::Operator));
        let message = refusal(here.enroll(&remote).await);
        assert!(message.contains("is read-only until"), "{message}");
        assert_taken_back(&remote, &here);
    });
}

#[test]
fn refuses_a_credential_the_remote_reads_with_a_non_write_grant_beyond_the_preset() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        remote
            .issue_as
            .replace(IssueAs::Exactly(reads_and(&[Permission::ConfigRead])));
        let message = refusal(here.enroll(&remote).await);
        let says = regexp!(r"config\.read.*not the coordinator preset");
        assert!(says.test(&message), "{message}");
        assert!(!exists(&here.file));
        assert!(remote.credentials()[0].revoked_at.is_some());
    });
}

#[test]
fn refuses_a_remote_whose_release_has_no_coordinator_preset_keeping_its_label_journaled() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        remote.issue_as.replace(IssueAs::Refuse);
        let message = refusal(here.enroll(&remote).await);
        assert!(message.contains("coordinator preset"), "{message}");
        assert!(!exists(&here.file));
        // The answer was a refusal, so nothing holds the label; it stays listed, never assumed gone.
        let pending = read_pending_revokes(&here.file, COORDINATOR).unwrap();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].label.starts_with("orrery-coordinator-box-"));
        assert!(pending[0].unresolved.is_some());
    });
}

#[test]
fn is_never_read_as_a_delegation_enrollment_nor_the_reverse() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        here.delegation_enrolled(&remote).await;
        here.enroll(&remote).await.unwrap();
        let read = |file: &str, purpose| read_enrollment(file, purpose).unwrap_err().to_string();
        let refused = read(&here.file, DELEGATION);
        assert!(
            refused.contains("coordinator enrollment, not a delegation one"),
            "{refused}"
        );
        let refused = read(&here.delegation_file(), COORDINATOR);
        assert!(
            refused.contains("delegation enrollment, not a coordinator one"),
            "{refused}"
        );
    });
}

/// The half of "rotates and unenrolls without touching delegation" that the daemon does.
#[test]
fn rotates_without_touching_delegation_delegations_credential_keeps_working() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        let delegation = here.delegation_enrolled(&remote).await;
        let before = here.delegation_files();
        assert_eq!(before.len(), 2);

        let first = here.enroll(&remote).await.unwrap();
        let rotating = Enroll {
            rotate: true,
            ..Enroll::default()
        };
        let second = here.enroll_with(&remote, rotating).await.unwrap();
        assert_ne!(second.credential_id, first.credential_id);
        assert!(remote.credential(&first.credential_id).revoked_at.is_some());
        assert!(!exists(&here.remotes(first.token_file.as_ref().unwrap())));

        // Delegation: the same files, byte for byte, and a credential the remote still accepts.
        assert_eq!(here.delegation_files(), before);
        assert_eq!(remote.credential(&delegation.id).revoked_at, None);
        remote.call(&delegation.token, "runs.list").await.unwrap();
    });
}

#[test]
fn keeps_the_coordinator_working_when_delegations_credential_is_revoked() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        let delegation = here.delegation_enrolled(&remote).await;
        let record = here.enroll(&remote).await.unwrap();
        remote.daemon.credentials.revoke(&delegation.id).await.unwrap();
        assert!(remote.call(&delegation.token, "runs.list").await.is_err());
        remote.call(&here.token(&record), "runs.list").await.unwrap();
        assert_eq!(read_enrollment(&here.file, COORDINATOR).unwrap(), Some(record.clone()));
        // And a re-enrollment reuses it as it is, proven again.
        let again = here.enroll(&remote).await.unwrap();
        assert_eq!(again.credential_id, record.credential_id);
    });
}

// A coordinator credential is read-only until the member enforces an approved action (#1897 review)

/// A member that ignores `--permission` and issues these writes under the preset: refused, and revoked
/// there.
fn refuses_and_has_the_remote_revoke_a_credential_an_older_member_issues_with(writes: &'static [Permission]) {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        remote.issue_as.replace(IssueAs::Exactly(reads_and(writes)));
        let message = refusal(here.enroll(&remote).await);
        let says = "is read-only until the remote can check an approved action itself";
        assert!(message.contains(says), "{message}");
        for write in names(writes) {
            assert!(message.contains(&write), "{write}: {message}");
        }
        assert_taken_back(&remote, &here);
    });
}

#[test]
fn refuses_and_has_the_remote_revoke_a_credential_an_older_member_issues_with_the_old_write_set() {
    refuses_and_has_the_remote_revoke_a_credential_an_older_member_issues_with(&WRITES);
}

#[test]
fn refuses_and_has_the_remote_revoke_a_credential_an_older_member_issues_with_the_reads_and_one_write() {
    for write in &WRITES {
        refuses_and_has_the_remote_revoke_a_credential_an_older_member_issues_with(std::slice::from_ref(write));
    }
}

#[test]
fn has_an_older_member_whose_coordinator_preset_holds_writes_issue_only_the_reads_which_its_own_api_enforces() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        // That member's `--preset coordinator` alone would mean the writes too; `--permission` narrows it.
        remote.issue_as.replace(IssueAs::Meaning(reads_and(&WRITES)));
        let record = here.enroll(&remote).await.unwrap();
        assert_eq!(
            names(&remote.credential(&record.credential_id).permissions),
            preset_names()
        );
        // The member's own API, not a promise on this side, refuses every write.
        let token = here.token(&record);
        for method in WRITE_METHODS {
            let refused = remote.call(&token, method).await.unwrap_err();
            assert!(refused.code.starts_with("AUTH_"), "{method}: {refused:?}");
        }
        remote.call(&token, "runs.list").await.unwrap();
    });
}

#[test]
fn does_not_reuse_a_write_credential_an_earlier_enrollment_saved_it_issues_a_read_only_one_and_revokes_the_old() {
    local(async {
        let _on = remote_on();
        let (remote, here) = (Remote::start().await, here());
        let old = here.write_credential_enrolled(&remote).await;
        let enroll = Enroll::default();
        let warnings = enroll.warnings.clone();
        let record = here.enroll_with(&remote, enroll).await.unwrap();
        assert_ne!(record.credential_id, old.id);
        // Not reused at all (#1898): a coordinator credential with no recorded expiry is always replaced.
        let warned = warnings.borrow().join("\n");
        assert!(warned.contains("has no recorded expiry; issuing a new one"), "{warned}");
        assert!(remote.credential(&old.id).revoked_at.is_some());
        assert!(remote.call(&old.token, "runs.list").await.is_err());
        assert_eq!(
            names(&remote.credential(&record.credential_id).permissions),
            preset_names()
        );
    });
}
