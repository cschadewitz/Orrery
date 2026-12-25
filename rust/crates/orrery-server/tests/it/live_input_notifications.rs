//! `packages/daemon/test/live-input-notifications.test.ts`: who hears that a waiting question has gone, over the
//! connections of a daemon. What the port itself tells its observers is tested with orrery-control.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, SubscriptionSource};
use orrery_base::{
    AbortController, AbortSignal, ErrorCode, Json, OrreryError, Promise, Resolver, Result, Subscription, Work, json,
};
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_js::json::stringify;
use orrery_model::{GateOption, MutationActor, OrreryEvent};
use orrery_protocol::generated::subscriptions::{INPUT_ANSWERED, INPUT_INVALIDATED};
use orrery_protocol::{DaemonCapability, PROTOCOL_VERSION};
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort, HumanInputQuery};
use orrery_run::live_input::{
    LiveDecisionIdentity, LiveDecisionTarget, LiveHumanInput, LiveInputBinding, LiveInputOwner, LiveInputState,
};
use orrery_run::model::EventDraft;
use orrery_server::{DaemonHandle, DaemonOptions, start_daemon};
use pretty_assertions::assert_eq;
use tokio_tungstenite::tungstenite::Message;

use crate::security_harness::issue;
use crate::support::{Client, Feed, loopback, request, run, sources};

/// The run that asks: counts what is written through it.
#[derive(Default)]
struct Owner(Cell<usize>);

#[async_trait(?Send)]
impl LiveInputOwner for Owner {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        operation().await
    }
    async fn emit_owned(&self, _: EventDraft) -> Result<OrreryEvent> {
        self.0.set(self.0.get() + 1);
        Err(OrreryError::new(
            ErrorCode::ConfigInvalid,
            "nothing is written of these questions",
        ))
    }
}

struct Ask {
    target: LiveDecisionTarget,
    result: HumanAnswer,
    owner: Rc<Owner>,
}

impl Ask {
    /// The question ended without an answer, and nothing was written of it.
    async fn expired(self) {
        assert_eq!(self.result.await.unwrap(), None);
        assert_eq!(self.owner.0.get(), 0);
    }
}

/// A permission of the run `run` that is asked for as long as `signal` lasts.
fn ask(port: &Rc<LiveHumanInput>, signal: AbortSignal) -> Ask {
    let owner = Rc::<Owner>::default();
    let identity = LiveDecisionIdentity {
        instance_id: "boot".to_owned(),
        session_id: "session".to_owned(),
        turn_id: "turn".to_owned(),
        invocation_id: "invocation".to_owned(),
    };
    let target = LiveDecisionTarget {
        identity: identity.clone(),
        run_id: "run".to_owned(),
        step_run_id: "step".to_owned(),
        request_id: "ask".to_owned(),
    };
    let live = LiveInputBinding {
        identity,
        signal,
        owner: owner.clone(),
    };
    let query = HumanInputQuery {
        run_id: target.run_id.clone(),
        step_run_id: target.step_run_id.clone(),
        request_id: target.request_id.clone(),
        kind: HumanInputKind::Permission,
        question: "Execute?".to_owned(),
        options: vec![GateOption::new("allow".to_owned(), "Allow".to_owned())],
        permission_options: None,
        elicitation: None,
        needs_person: false,
        context: Default::default(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::new(Some(live)),
        on_note: None,
    };
    Ask {
        target,
        result: port.ask(Rc::new(query)).unwrap(),
        owner,
    }
}

/// The question that `ask` asks, as the frames name it.
fn target() -> Json {
    json!({
        "instanceId": "boot", "sessionId": "session", "turnId": "turn", "invocationId": "invocation",
        "runId": "run", "stepRunId": "step", "requestId": "ask",
    })
}

async fn daemon(
    port: &Rc<LiveHumanInput>,
    source: Rc<dyn SubscriptionSource>,
    auth: DaemonAuthOptions,
) -> DaemonHandle {
    let mut sources = sources();
    sources.capabilities = vec![DaemonCapability::RunsSubscribe];
    sources.source = Some(source);
    sources.live_inputs = Some(port.clone());
    start_daemon(DaemonOptions::new(sources, auth)).await.unwrap()
}

/// `client` was told once that the question of `ask` has gone, and of no place in a log.
fn assert_told(client: &Client) {
    assert_eq!(client.methods(), [INPUT_INVALIDATED]);
    let params = &client.notifications[0]["params"];
    assert_eq!(params["runId"], json!("run"));
    assert_eq!(params["target"], target());
    assert_eq!(params.get("seq"), None);
}

/// Whatever the daemon had to send to `client` has come: it answers a later call after that.
async fn settled(client: &mut Client) {
    let params = json!({ "client": "test/1", "protocol": PROTOCOL_VERSION });
    let answer = client.call("hello", params).await;
    assert_eq!(answer["ok"], json!(true), "{answer:?}");
}

#[test]
fn honors_run_and_method_filters_sends_no_fake_cursor_and_detaches_without_consuming_work() {
    run(async {
        let port = Rc::new(LiveHumanInput::new("boot").unwrap());
        let abort = AbortController::new();
        let pending = ask(&port, abort.signal());
        let daemon = daemon(&port, Feed::new(), loopback()).await;
        let start = async |params: Json| {
            let mut client = Client::open(&daemon).await;
            let (id, _) = client.subscribe(params).await;
            (client, id)
        };
        let (mut global, _) = start(json!({})).await;
        let (mut exact, _) = start(json!({ "runId": "run", "methods": [INPUT_INVALIDATED] })).await;
        let (mut other, _) = start(json!({ "runId": "other" })).await;
        let (mut answers_only, _) = start(json!({ "methods": [INPUT_ANSWERED] })).await;
        let (mut detached, id) = start(json!({})).await;
        let answer = detached.call("unsubscribe", json!({ "subscriptionId": id })).await;
        assert_eq!(answer["ok"], json!(true), "{answer:?}");
        assert_eq!(port.inspect(&pending.target), LiveInputState::Pending);
        abort.abort("lease lost");
        pending.expired().await;
        for client in [&mut global, &mut exact] {
            client.wait_for(INPUT_INVALIDATED, 1).await;
        }
        for client in [&mut global, &mut exact, &mut other, &mut answers_only, &mut detached] {
            settled(client).await;
        }
        assert_told(&global);
        assert_told(&exact);
        for client in [other, answers_only, detached] {
            assert_eq!(client.notifications, Vec::<Json>::new());
        }
        daemon.close().await.unwrap();
    });
}

/// A log whose first read waits.
struct Slow {
    entered: Cell<Option<Resolver<()>>>,
    complete: Promise<()>,
}

#[async_trait(?Send)]
impl SubscriptionSource for Slow {
    fn subscribe(&self, _: Rc<dyn Fn(&OrreryEvent)>, _: Option<&str>) -> Subscription {
        Subscription::new(|| {})
    }
    async fn events_range(&self, _: &str, _: Option<i64>, _: Option<i64>) -> Result<Vec<OrreryEvent>> {
        if let Some(entered) = self.entered.take() {
            entered.resolve(());
            self.complete.clone().await;
        }
        Ok(Vec::new())
    }
}

#[test]
fn attaches_invalidations_before_replay_completes_and_never_replays_an_expired_identity() {
    run(async {
        let port = Rc::new(LiveHumanInput::new("boot").unwrap());
        let abort = AbortController::new();
        let pending = ask(&port, abort.signal());
        let expired = pending.target.clone();
        let (entered, enter) = Promise::with_resolver();
        let (completed, complete) = Promise::with_resolver();
        let source = Rc::new(Slow {
            entered: Cell::new(Some(enter)),
            complete: completed,
        });
        let daemon = daemon(&port, source, loopback()).await;
        let from_the_start = json!({ "runId": "run", "since": 0 });
        let mut client = Client::open(&daemon).await;
        let subscribe = stringify(&request(1, "subscribe", from_the_start.clone()));
        client.send(Message::text(subscribe)).await;
        entered.await;
        abort.abort("timeout");
        // The replay still reads the log.
        client.wait_for(INPUT_INVALIDATED, 1).await;
        complete.resolve(());
        assert_eq!(client.response().await["result"]["replayed"], json!(0));
        assert_told(&client);
        pending.expired().await;

        let mut reconnected = Client::open(&daemon).await;
        reconnected.subscribe(from_the_start).await;
        settled(&mut reconnected).await;
        assert_eq!(reconnected.notifications, Vec::<Json>::new());
        assert_eq!(port.inspect(&expired), LiveInputState::Expired);
        daemon.close().await.unwrap();
    });
}

/// One run, of the workflow `visible`.
struct Visible;

#[async_trait(?Send)]
impl ResourceResolver for Visible {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        Ok((run_id == "run").then(|| RunFacts {
            workflow_id: "visible".to_owned(),
            parent_run_id: None,
            dry_run: false,
            started_by: None,
            audience_run_id: None,
        }))
    }
    async fn input_run(&self, _: &str) -> Result<Option<String>> {
        Ok(Some("run".to_owned()))
    }
    async fn artifact_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    async fn claim_run(&self, _: &str) -> Result<Option<String>> {
        Ok(None)
    }
    fn workflow_exists(&self, workflow_id: &str) -> bool {
        workflow_id == "visible"
    }
}

#[test]
fn pushes_execution_revocation_to_an_authorized_observer_while_filtering_hidden_runs_and_revoked_readers() {
    run(async {
        let port = Rc::new(LiveHumanInput::new("boot").unwrap());
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let reader = async |principal: &str, permission: Permission, workflows: Grant<String>| {
            let options = IssueOptions {
                principal: principal.to_owned(),
                permissions: Some(vec![permission]),
                scope: Some(ResourceScope {
                    workflows,
                    runs: RunScope::All,
                    plans: None,
                }),
                ..IssueOptions::default()
            };
            credentials.issue(options).await.unwrap()
        };
        let allowed = reader(
            "observer",
            Permission::RunsRead,
            Grant::Only(vec!["visible".to_owned()]),
        )
        .await;
        let hidden = reader("hidden", Permission::RunsRead, Grant::Only(vec!["other".to_owned()])).await;
        let denied = reader("denied", Permission::AgentsRead, Grant::All).await;
        let revoked = issue(&credentials, "revoked", PresetName::Viewer).await;
        let initiator = issue(&credentials, "initiator", PresetName::Client).await;
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            revalidate_ms: Some(60_000),
            ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), Rc::new(Visible))
        });
        let daemon = daemon(&port, Feed::new(), auth).await;
        let connect = async |token: &str| {
            let mut client = Client::open_as(&daemon, token).await;
            client.subscribe(json!({})).await;
            client
        };
        let mut observer = connect(&allowed.token).await;
        let mut other = connect(&hidden.token).await;
        let mut no_read = connect(&denied.token).await;
        let mut revoked_reader = connect(&revoked.token).await;

        let current = credentials.clone();
        let is_current = move |actor: &MutationActor, _: &str| {
            let id = actor.credential_id.as_ref();
            Ok(id.is_some_and(|id| current.current(id).is_ok()))
        };
        let executions = LiveExecutionAuthorities::new(is_current, Some(60_000.0)).unwrap();
        let actor = MutationActor {
            credential_id: Some(initiator.credential.id.clone()),
            ..MutationActor::new("initiator".to_owned())
        };
        executions.bind("run", &actor).unwrap();
        let pending = ask(&port, executions.signal_for("run").unwrap());
        credentials.revoke(&revoked.credential.id).await.unwrap();
        credentials.revoke(&initiator.credential.id).await.unwrap();
        executions.revalidate();
        pending.expired().await;
        observer.wait_for(INPUT_INVALIDATED, 1).await;
        assert_told(&observer);
        assert_eq!(revoked_reader.closed().await, Some(4401));
        for client in [&mut other, &mut no_read] {
            settled(client).await;
        }
        for client in [other, no_read, revoked_reader] {
            assert_eq!(client.notifications, Vec::<Json>::new());
        }
        executions.close();
        daemon.close().await.unwrap();
    });
}
