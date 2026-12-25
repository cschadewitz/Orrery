//! Who hears over the socket that a question an agent waits on has gone: the run and the methods that a
//! subscription asked for, and what its credential may read. From
//! packages/daemon/test/live-input-notifications.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Grant, PresetName, ResourceScope, RunScope};
use orrery_auth::resources::{ResourceResolver, RunFacts};
use orrery_auth::transport::TokenAuthOptions;
use orrery_auth::{DaemonAuthOptions, Permission, SubscriptionSource};
use orrery_base::{AbortController, AbortSignal, Json, JsonObject, OrreryError, Result, Subscription, Work, json};
use orrery_control::live_input_authority::LiveExecutionAuthorities;
use orrery_js::json::stringify;
use orrery_model::{GateOption, MutationActor, OrreryEvent};
use orrery_protocol::DaemonCapability;
use orrery_run::human_input::{HumanAnswer, HumanInputKind, HumanInputPort as _, HumanInputQuery};
use orrery_run::live_input::{
    LiveDecisionIdentity, LiveDecisionTarget, LiveHumanInput, LiveInputBinding, LiveInputOwner, LiveInputState,
};
use orrery_run::model::EventDraft;
use orrery_server::socket::CLOSE_AUTH_INVALID;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use tokio_tungstenite::tungstenite::Message;

use super::support::{Client, loopback, request, run};
use super::watched_stores::Held;

const INVALIDATED: &str = "input.invalidated";

fn target() -> LiveDecisionTarget {
    LiveDecisionTarget {
        identity: LiveDecisionIdentity {
            instance_id: "boot".to_owned(),
            session_id: "session".to_owned(),
            turn_id: "turn".to_owned(),
            invocation_id: "invocation".to_owned(),
        },
        run_id: "run".to_owned(),
        step_run_id: "step".to_owned(),
        request_id: "ask".to_owned(),
    }
}

fn wire_target() -> Json {
    json!({
        "instanceId": "boot",
        "sessionId": "session",
        "turnId": "turn",
        "invocationId": "invocation",
        "runId": "run",
        "stepRunId": "step",
        "requestId": "ask",
    })
}

/// The run that waits. Nothing may be written to it when its question lapses.
struct Untouched;

#[async_trait(?Send)]
impl LiveInputOwner for Untouched {
    async fn with_ownership(&self, operation: Work<'_>) -> Result<()> {
        operation().await
    }
    async fn emit_owned(&self, event: EventDraft) -> Result<OrreryEvent> {
        Err(OrreryError::plain(format!("wrote {event:?}")))
    }
}

/// A question that lives as long as `signal`.
fn ask(port: &Rc<LiveHumanInput>, signal: AbortSignal) -> HumanAnswer {
    let LiveDecisionTarget {
        identity,
        run_id,
        step_run_id,
        request_id,
    } = target();
    let live = LiveInputBinding {
        identity,
        signal,
        owner: Rc::new(Untouched),
    };
    let query = HumanInputQuery {
        run_id,
        step_run_id,
        request_id,
        kind: HumanInputKind::Permission,
        question: "Execute?".to_owned(),
        options: vec![GateOption::new("allow".to_owned(), "Allow".to_owned())],
        permission_options: None,
        elicitation: None,
        context: JsonObject::new(),
        presentation: RefCell::default(),
        signal: None,
        answer_note: RefCell::default(),
        live: RefCell::new(Some(live)),
        on_note: None,
    };
    port.ask(Rc::new(query)).unwrap()
}

/// A feed of no events. A replay waits until the test lets it finish.
#[derive(Default)]
struct Silent {
    replay: Option<Held>,
}

#[async_trait(?Send)]
impl SubscriptionSource for Silent {
    fn subscribe(&self, _: Rc<dyn Fn(&OrreryEvent)>, _: Option<&str>) -> Subscription {
        Subscription::default()
    }
    async fn events_range(&self, _: &str, _: Option<i64>, _: Option<i64>) -> Result<Vec<OrreryEvent>> {
        if let Some(replay) = &self.replay {
            replay.entered.release();
            replay.finish.passed().await;
        }
        Ok(Vec::new())
    }
}

async fn serve(port: &Rc<LiveHumanInput>, source: Silent, auth: DaemonAuthOptions) -> DaemonHandle {
    let mut sources = MethodSources::new("test", vec![DaemonCapability::RunsSubscribe]);
    sources.source = Some(Rc::new(source));
    sources.live_inputs = Some(port.clone());
    start_daemon(DaemonOptions::new(sources, auth)).await.unwrap()
}

fn port() -> Rc<LiveHumanInput> {
    Rc::new(LiveHumanInput::new("boot").unwrap())
}

/// Every notification that was sent before this call was answered.
async fn heard(client: &mut Client) -> &[Json] {
    client.call("unsubscribe", json!({ "subscriptionId": "none" })).await;
    &client.notifications
}

#[test]
fn honors_run_and_method_filters_sends_no_fake_cursor_and_detaches_without_consuming_work() {
    run(async {
        let port = port();
        let daemon = serve(&port, Silent::default(), loopback()).await;
        let abort = AbortController::new();
        let pending = ask(&port, abort.signal());
        let start = async |params: Json| {
            let mut client = Client::open(&daemon).await;
            let (id, _) = client.subscribe(params).await;
            (client, id)
        };
        let (mut global, global_id) = start(json!({})).await;
        let (mut exact, exact_id) = start(json!({ "runId": "run", "methods": [INVALIDATED] })).await;
        let (mut other, _) = start(json!({ "runId": "other" })).await;
        let (mut answers_only, _) = start(json!({ "methods": ["input.answered"] })).await;
        let (mut detached, detached_id) = start(json!({})).await;
        detached
            .call("unsubscribe", json!({ "subscriptionId": detached_id }))
            .await;
        assert_eq!(port.inspect(&target()), LiveInputState::Pending);
        abort.abort("lease lost");
        assert_eq!(pending.await.unwrap(), None);
        for (client, id) in [(&mut global, global_id), (&mut exact, exact_id)] {
            let told = client.wait_for(INVALIDATED, 1).await;
            assert_eq!(heard(client).await.len(), 1);
            assert_eq!(told[0]["subscriptionId"], json!(id));
            assert_eq!(told[0]["runId"], json!("run"));
            assert_eq!(told[0]["target"], wire_target());
            assert_eq!(told[0].get("seq"), None);
        }
        for client in [&mut other, &mut answers_only, &mut detached] {
            assert_eq!(heard(client).await, [] as [Json; 0]);
        }
        daemon.close().await.unwrap();
    });
}

#[test]
fn attaches_invalidations_before_the_replay_completes_and_never_replays_an_expired_identity() {
    run(async {
        let (port, replay) = (port(), Held::default());
        let source = Silent {
            replay: Some(replay.clone()),
        };
        let daemon = serve(&port, source, loopback()).await;
        let abort = AbortController::new();
        let pending = ask(&port, abort.signal());
        let from_the_start = json!({ "runId": "run", "since": 0 });
        let mut client = Client::open(&daemon).await;
        let subscribe = request(1, "subscribe", from_the_start.clone());
        client.send(Message::text(stringify(&subscribe))).await;
        replay.entered.passed().await;
        abort.abort("timeout");
        client.wait_for(INVALIDATED, 1).await;
        // It came before the answer, which the replay still holds.
        assert_eq!(client.frames.len(), 1);
        replay.finish.release();
        let answer = client.response().await;
        assert_eq!(answer["result"]["replayed"], json!(0), "{answer:?}");
        assert_eq!(pending.await.unwrap(), None);

        let mut reconnected = Client::open(&daemon).await;
        reconnected.subscribe(from_the_start).await;
        assert_eq!(heard(&mut reconnected).await, [] as [Json; 0]);
        assert_eq!(port.inspect(&target()), LiveInputState::Expired);
        daemon.close().await.unwrap();
    });
}

/// One run, of the workflow `visible`.
struct OneRun;

#[async_trait(?Send)]
impl ResourceResolver for OneRun {
    async fn run(&self, run_id: &str) -> Result<Option<RunFacts>> {
        Ok((run_id == "run").then(|| RunFacts {
            workflow_id: "visible".to_owned(),
            ..RunFacts::default()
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

/// The end of a run's authority reaches an observer that may read the run. Whoever may not, or may no
/// longer, hears nothing.
#[test]
fn pushes_the_revocation_of_an_execution_to_an_authorized_observer_and_to_nobody_else() {
    run(async {
        let port = port();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let issue = async |principal: &str, permission: Permission, workflows: Grant<String>| {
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
        let preset = async |principal: &str, preset: PresetName| -> Issued {
            let options = IssueOptions {
                principal: principal.to_owned(),
                preset: Some(preset),
                ..IssueOptions::default()
            };
            credentials.issue(options).await.unwrap()
        };
        let only = |workflow: &str| Grant::Only(vec![workflow.to_owned()]);
        let allowed = issue("observer", Permission::RunsRead, only("visible")).await;
        let hidden = issue("hidden", Permission::RunsRead, only("other")).await;
        let denied = issue("denied", Permission::AgentsRead, Grant::All).await;
        let revoked = preset("revoked", PresetName::Viewer).await;
        let initiator = preset("initiator", PresetName::Client).await;
        let auth = DaemonAuthOptions::Token(TokenAuthOptions {
            revalidate_ms: Some(60_000),
            ..TokenAuthOptions::new(credentials.clone(), OwnershipStore::in_memory(), Rc::new(OneRun))
        });
        let daemon = serve(&port, Silent::default(), auth).await;
        let start = async |credential: &Issued| {
            let mut client = Client::open_as(&daemon, &credential.token).await;
            client.subscribe(json!({})).await;
            client
        };
        let mut observer = start(&allowed).await;
        let mut other = start(&hidden).await;
        let mut no_read = start(&denied).await;
        let mut revoked_reader = start(&revoked).await;

        let known = credentials.clone();
        let is_current =
            move |actor: &MutationActor, _: &str| Ok(known.current(actor.credential_id.as_deref().unwrap()).is_ok());
        let executions = LiveExecutionAuthorities::new(is_current, Some(60_000.0)).unwrap();
        let actor = MutationActor {
            principal_id: "initiator".to_owned(),
            credential_id: Some(initiator.credential.id.clone()),
            via: None,
        };
        executions.bind("run", &actor).unwrap();
        let pending = ask(&port, executions.signal_for("run").unwrap());
        assert!(credentials.revoke(&revoked.credential.id).await.unwrap());
        assert!(credentials.revoke(&initiator.credential.id).await.unwrap());
        executions.revalidate();
        assert_eq!(pending.await.unwrap(), None);

        let told = observer.wait_for(INVALIDATED, 1).await;
        assert_eq!(told[0]["target"], wire_target());
        assert_eq!(heard(&mut observer).await.len(), 1);
        assert_eq!(revoked_reader.closed().await, Some(CLOSE_AUTH_INVALID));
        assert_eq!(revoked_reader.notifications, [] as [Json; 0]);
        for client in [&mut other, &mut no_read] {
            assert_eq!(heard(client).await, [] as [Json; 0]);
        }
        daemon.close().await.unwrap();
    });
}
