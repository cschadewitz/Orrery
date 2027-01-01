//! `packages/integrations/test/mcp-host-resources.test.ts`, the daemon's half that
//! `host_resources_mount` does not have: what `operator.hostResources` answers over HTTP and over the
//! socket while the caller's rights, its runs or the host change under it. The MCP server and its client
//! are TypeScript's, and reach the daemon over HTTP.
//!
//! TypeScript refuses a fence that answers with a promise as one that says no. Here a fence answers at
//! once: it holds, says no, or fails.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::FutureExt;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, Principal, ResourceScope, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{AbortSignal, Json, OrreryError, Result, json};
use orrery_dashboard::operator_host_resources::{
    AuthorizedWorkstreamProjection, HostResourceReadSource, WorkstreamSource,
};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::{DaemonCapability, HelloResultIdentity, OPERATOR_HOST_RESOURCES_METHOD, PROTOCOL_VERSION};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_testkit::until;
use pretty_assertions::assert_eq;
use tokio::sync::Notify;

use crate::harness::rpc;
use crate::host_readings::host_resource_fixtures::{
    HOST_RESOURCE_FIXTURES, host_resource_fixture, workstream_summary_fixture,
};
use crate::support::{Client, Feed, run};

const WORKSPACE: &str = "20000000-0000-4000-8000-000000000001";
const CALLER: &str = "test-caller";
const RUNS: [&str; 4] = ["root", "child", "parked", "uncertain"];
const FENCE_FAILURE: &str = "SYNTHETIC_FENCE_PROVIDER_FAILURE";

/// Every run is of the workflow `allowed`, but one that is another's and one that is not there.
struct Runs;

#[async_trait(?Send)]
impl ResourceResolver for Runs {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        let workflow = if run_id == "hidden" {
            "private-workflow"
        } else {
            "allowed"
        };
        Ok((run_id != "missing").then(|| RunFacts {
            workflow_id: workflow.to_owned(),
            ..RunFacts::default()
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
        true
    }
}

type Fence = Rc<dyn Fn(usize) -> Result<bool>>;

/// The runs a caller is told of, and when their summary may still go out.
#[derive(Clone)]
struct Index {
    run_ids: Vec<&'static str>,
    /// Whether the summary holds, asked with how often it was asked before.
    publishable: Fence,
    asked: Rc<Cell<usize>>,
    read: Rc<Cell<bool>>,
}

impl Index {
    fn of(run_ids: &[&'static str], publishable: impl Fn(usize) -> Result<bool> + 'static) -> Self {
        Index {
            run_ids: run_ids.to_vec(),
            publishable: Rc::new(publishable),
            asked: Rc::default(),
            read: Rc::default(),
        }
    }
}

#[async_trait(?Send)]
impl AuthorizedWorkstreamProjection for Index {
    fn run_ids(&self) -> Vec<String> {
        self.run_ids.iter().map(|id| (*id).to_owned()).collect()
    }
    async fn read(&self, _: &AbortSignal) -> Result<String> {
        self.read.set(true);
        Ok(stringify(&workstream_summary_fixture("active")))
    }
    async fn current(&self, _: &AbortSignal) -> Result<bool> {
        Ok(true)
    }
    fn publishable(&self) -> Result<bool> {
        let before = self.asked.replace(self.asked.get() + 1);
        (self.publishable)(before)
    }
}

/// The daemon's machine: one of the protocol's fixtures.
#[derive(Default)]
struct Machine {
    kind: Cell<&'static str>,
    taken: Cell<usize>,
    /// Holds the next snapshot until it is released.
    held: RefCell<Option<Rc<Notify>>>,
    index: RefCell<Option<Index>>,
}

#[async_trait(?Send)]
impl HostResourceReadSource for Machine {
    async fn snapshot(&self, _: &AbortSignal) -> Result<String> {
        self.taken.set(self.taken.get() + 1);
        let held = self.held.take();
        if let Some(held) = held {
            held.notified().await;
        }
        Ok(stringify(&host_resource_fixture(self.kind.get())))
    }
    fn workstream_source(&self) -> Option<&dyn WorkstreamSource> {
        self.index.borrow().is_some().then_some(self)
    }
}

#[async_trait(?Send)]
impl WorkstreamSource for Machine {
    async fn workstreams(&self, _: &Principal, _: &AbortSignal) -> Result<Rc<dyn AuthorizedWorkstreamProjection>> {
        Ok(Rc::new(self.index.borrow().clone().expect("an index")))
    }
}

struct Site {
    daemon: DaemonHandle,
    machine: Rc<Machine>,
    credentials: Rc<CredentialStore>,
    ownership: OwnershipStore,
    target: Json,
    /// May read the machine, and nothing else.
    host: Issued,
    /// May read the machine and its own runs of `allowed`.
    scoped: Issued,
}

#[derive(Clone, Copy, Debug)]
enum Over {
    Http,
    Socket,
}

const TRANSPORTS: [Over; 2] = [Over::Http, Over::Socket];

impl Site {
    async fn start() -> Self {
        let machine = Rc::new(Machine::default());
        machine.kind.set("healthy");
        let identity = HelloResultIdentity {
            workspace_id: WORKSPACE.to_owned(),
            instance_id: host_resource_fixture("healthy").daemon_instance_id,
        };
        let target = to_value(&identity);
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let ownership = OwnershipStore::in_memory();
        let sources = MethodSources {
            identity: Some(identity),
            source: Some(Feed::new()),
            ..MethodSources::new("fixture", vec![DaemonCapability::OperatorHostResources])
        };
        let auth = TokenAuthOptions::new(credentials.clone(), ownership.clone(), Rc::new(Runs));
        let options = DaemonOptions {
            host_resources: Some(machine.clone()),
            ..DaemonOptions::new(sources, DaemonAuthOptions::Token(auth))
        };
        let issue = async |permissions: &[Permission]| {
            let options = IssueOptions {
                principal: CALLER.to_owned(),
                permissions: Some(permissions.to_vec()),
                scope: Some(ResourceScope {
                    workflows: Grant::Only(vec!["allowed".to_owned()]),
                    runs: RunScope::Owned,
                    plans: None,
                }),
                ..IssueOptions::default()
            };
            credentials.issue(options).await.unwrap()
        };
        Site {
            daemon: start_daemon(options).await.unwrap(),
            machine,
            host: issue(&[Permission::HostTelemetryRead]).await,
            scoped: issue(&[Permission::HostTelemetryRead, Permission::RunsRead]).await,
            credentials,
            ownership,
            target,
        }
    }

    /// One whose caller owns the runs of `index`.
    async fn telling(index: &Index) -> Self {
        let site = Self::start().await;
        for run in RUNS {
            site.ownership.record(run, CALLER).unwrap();
        }
        site.machine.index.replace(Some(index.clone()));
        site
    }

    async fn ask(&self, over: Over, token: &str, params: Json) -> Json {
        match over {
            Over::Http => {
                let answered = rpc(&self.daemon, Some(token), OPERATOR_HOST_RESOURCES_METHOD, params).await;
                answered.json()
            }
            Over::Socket => {
                let mut client = Client::open_as(&self.daemon, token).await;
                client.call(OPERATOR_HOST_RESOURCES_METHOD, params).await
            }
        }
    }

    /// What the MCP server's client asks, once `operator.discover` has listed the read with its protocol.
    async fn read(&self, over: Over, token: &str) -> Json {
        let params = json!({ "target": self.target, "protocol": PROTOCOL_VERSION });
        self.ask(over, token, params).await
    }

    async fn close(self) {
        self.daemon.close().await.unwrap();
    }
}

#[track_caller]
fn assert_refused(answer: &Json, code: &str) {
    assert_eq!(answer["ok"], false, "{answer}");
    assert_eq!(answer["error"]["code"], code, "{answer}");
}

#[test]
fn answers_the_exact_snapshot_of_every_fixture_over_http_and_the_socket() {
    run(async {
        for kind in HOST_RESOURCE_FIXTURES {
            for over in TRANSPORTS {
                let site = Site::start().await;
                site.machine.kind.set(kind);
                let answer = site.read(over, &site.host.token).await;
                assert_eq!(
                    answer["result"],
                    to_value(&host_resource_fixture(kind)),
                    "{kind} over {over:?}"
                );
                assert_eq!(site.machine.taken.get(), 1);
                site.close().await;
            }
        }
    });
}

/// #1819. A client of before is told of a Windows machine what it can read, by the names it knows.
#[test]
fn a_client_that_names_no_protocol_is_sent_a_windows_machine_without_a_source_it_does_not_know() {
    run(async {
        let site = Site::start().await;
        site.machine.kind.set("windows");
        let params = json!({ "target": site.target });
        let answer = site.ask(Over::Http, &site.host.token, params).await;
        assert_eq!(
            answer["result"]["storage"],
            to_value(&host_resource_fixture("windows").storage)
        );
        assert!(!answer.to_string().contains("node-os-"), "{answer}");
        site.close().await;
    });
}

#[test]
fn a_caller_without_the_grant_is_refused_over_the_socket_before_the_machine_is_read() {
    run(async {
        let site = Site::start().await;
        let viewer = IssueOptions {
            principal: "viewer".to_owned(),
            preset: Some(PresetName::Viewer),
            ..IssueOptions::default()
        };
        let viewer = site.credentials.issue(viewer).await.unwrap();
        assert_refused(&site.read(Over::Socket, &viewer.token).await, "AUTH_FORBIDDEN");
        assert_eq!(site.machine.taken.get(), 0);
        site.close().await;
    });
}

#[test]
fn a_snapshot_is_discarded_when_the_credential_is_revoked_while_it_is_taken() {
    run(async {
        let site = Site::start().await;
        site.machine.kind.set("pressure");
        let held = Rc::new(Notify::new());
        site.machine.held.replace(Some(held.clone()));
        let revoked = async {
            until(|| site.machine.taken.get() == 1).await;
            assert!(site.credentials.revoke(&site.host.credential.id).await.unwrap());
            held.notify_one();
        };
        let (answer, ()) = tokio::join!(site.read(Over::Http, &site.host.token), revoked);
        assert_refused(&answer, "AUTH_INVALID");
        assert!(!answer.to_string().contains("cpu-pressure"), "{answer}");
        site.close().await;
    });
}

#[test]
fn no_summary_is_read_for_hidden_or_missing_work_and_the_refusal_does_not_name_it() {
    run(async {
        for run_id in ["hidden", "missing"] {
            let index = Index::of(&[run_id], |_| Ok(true));
            let site = Site::telling(&index).await;
            let answer = site.read(Over::Http, &site.scoped.token).await;
            assert_refused(&answer, "AUTH_FORBIDDEN");
            assert_eq!(answer["error"]["message"], "not permitted");
            assert!(!index.read.get());
            assert!(!answer.to_string().contains(run_id), "{answer}");
            site.close().await;
        }
    });
}

#[test]
fn a_stale_target_and_a_selector_are_refused_before_the_machine_is_read() {
    run(async {
        let site = Site::start().await;
        let selector = json!({ "target": site.target, "path": "/SECRET" });
        let answer = site.ask(Over::Http, &site.host.token, selector).await;
        assert_refused(&answer, "PROTOCOL_MESSAGE");
        assert!(!answer.to_string().contains("SECRET"), "{answer}");
        let mut stale = site.target.clone();
        stale["instanceId"] = json!("10000000-0000-4000-8000-00000000000f");
        let answer = site.ask(Over::Http, &site.host.token, json!({ "target": stale })).await;
        assert_refused(&answer, "RUN_STATE");
        assert_eq!(site.machine.taken.get(), 0);
        site.close().await;
    });
}

#[test]
fn a_fence_that_says_no_or_fails_refuses_the_answer_without_its_diagnostics() {
    run(async {
        for over in TRANSPORTS {
            for holds_until in [0, 1] {
                for (fails, code) in [(false, "RUN_STATE"), (true, "NOT_SUPPORTED")] {
                    let index = Index::of(&RUNS, move |before| {
                        if before < holds_until {
                            return Ok(true);
                        }
                        if fails {
                            Err(OrreryError::plain(FENCE_FAILURE))
                        } else {
                            Ok(false)
                        }
                    });
                    let site = Site::telling(&index).await;
                    let answer = site.read(over, &site.scoped.token).await;
                    assert_refused(&answer, code);
                    assert_eq!(index.asked.get(), holds_until + 1);
                    let answer = answer.to_string();
                    assert!(!answer.contains(FENCE_FAILURE), "{answer}");
                    assert!(!answer.contains("activeRoots"), "{answer}");
                    site.close().await;
                }
            }
        }
    });
}

#[test]
fn an_answer_is_not_written_when_the_owner_or_the_credential_changed_after_the_model_returned_it() {
    run(async {
        for over in TRANSPORTS {
            for (change, code, asked) in [("ownership", "RUN_STATE", 2), ("credential", "AUTH_INVALID", 1)] {
                let changed: Rc<RefCell<Box<dyn Fn()>>> = Rc::new(RefCell::new(Box::new(|| ())));
                let owned: Rc<RefCell<Box<dyn Fn() -> bool>>> = Rc::new(RefCell::new(Box::new(|| true)));
                let (then, now) = (changed.clone(), owned.clone());
                let index = Index::of(&RUNS, move |before| {
                    let publishable = (now.borrow())();
                    if before == 0 {
                        (then.borrow())();
                    }
                    Ok(publishable)
                });
                let site = Site::telling(&index).await;
                let ownership = site.ownership.clone();
                *owned.borrow_mut() = Box::new(move || {
                    let owner = |run: &&str| ownership.owner(run).unwrap().as_deref() == Some(CALLER);
                    RUNS.iter().all(owner)
                });
                let (ownership, credentials) = (site.ownership.clone(), site.credentials.clone());
                let credential = site.scoped.credential.id.clone();
                *changed.borrow_mut() = Box::new(move || {
                    if change == "ownership" {
                        ownership.forget("root", CALLER).unwrap();
                    } else {
                        let revoked = credentials.revoke(&credential).now_or_never();
                        assert!(revoked.expect("a store in memory").unwrap());
                    }
                });
                let answer = site.read(over, &site.scoped.token).await;
                assert_refused(&answer, code);
                assert!(!answer.to_string().contains("activeRoots"), "{answer}");
                assert_eq!(index.asked.get(), asked, "{change} over {over:?}");
                site.close().await;
            }
        }
    });
}
