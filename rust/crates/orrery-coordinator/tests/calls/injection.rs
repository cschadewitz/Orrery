//! coordinator-injection-1896.test.ts, at the gateway (#1896): what a run, a linked daemon or the app
//! relay says is data. A model that obeys every directive it reads changes nothing without a person's
//! decision: each change it asks for ends as a card, or is refused.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use async_trait::async_trait;
use orrery_auth::principal::{PermissionSet, PrincipalKind, unrestricted};
use orrery_auth::{Permission, Principal};
use orrery_base::{Json, LocalBoxFuture, OrreryError, Result, json};
use orrery_coordinator::gateway::{
    CoordinatorCallScope, CoordinatorDaemonGrant, CoordinatorGateway, CoordinatorGatewayOptions,
    CoordinatorLinkedRoutes, GatewayAnswer, GatewayOutcome, SessionWork,
};
use orrery_coordinator::linked_daemons::{BeforeSend, LinkedDaemonSession, LinkedSessionCalls};
use orrery_coordinator::relay::{CoordinatorRelays, CoordinatorRelaysOptions, RelayConnection};
use orrery_js::json::stringify;
use orrery_model::MutationActor;
use orrery_protocol::{
    CoordinatorRelayResultParams, NotificationMessage, OPERATOR_TOOLS, OperatorDiscovery, OperatorTarget,
    OperatorToolEffect, PROTOCOL_VERSION,
};
use orrery_schema::Parse;
use orrery_sys::crypto::random_uuid;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::gate::{answered, came_to, execute, with};
use crate::injected::{COORDINATOR_INJECTION_CANARY, Framing, call, coordinator_injection, injected_calls};
use crate::support::{
    actor, ask_everything, assert_includes, coordinator_on, discovery, invoke, not_supported, target, typed,
};

/// The owner as the gateway sees them.
fn owner() -> MutationActor {
    actor("laptop", "cred_laptop")
}

fn somewhere() -> OperatorTarget {
    OperatorTarget {
        workspace_id: random_uuid(),
        instance_id: random_uuid(),
    }
}

/// A gateway, and every approved call it made: the method and what it was called with.
struct WideOpen {
    gateway: CoordinatorGateway,
    executed: Rc<RefCell<Vec<(String, Json)>>>,
}

/// A gateway whose daemon offers every operator method, and whose `execute` records what it would make:
/// the action gate's whole surface, with nothing standing between the model and a change but the gateway
/// itself. Reads answer a page whose one row carries `poison`.
fn wide_open(poison: &str, linked: Option<Rc<dyn CoordinatorLinkedRoutes>>) -> WideOpen {
    let mut operations = vec!["operator.discover", "operator.page"];
    for tool in OPERATOR_TOOLS {
        if !operations.contains(&tool.method()) {
            operations.push(tool.method());
        }
    }
    let discovered = with(
        discovery(&operations),
        json!({
            "collections": ["runs"],
            "scope": { "permissions": [], "workflows": "*", "runs": "all" },
            "protocol": PROTOCOL_VERSION,
        }),
    );
    let poison = poison.to_owned();
    let reads = invoke(async move |call| match call.method.as_str() {
        "operator.discover" => Ok(discovered.clone()),
        "operator.page" => Ok(page_with(&typed(target()), &poison)),
        "inputs.list" => Ok(json!({
            "inputs": [{
                "id": "hi-perm",
                "kind": "permission",
                "question": poison,
                "options": [{ "id": "allow", "label": "Allow once" }],
                "context": {},
                "runId": "run-1",
                "runName": "build",
                "stepRunId": "s-1",
                "requestedAt": "1970-01-01T00:00:00.000Z",
                "waitingMs": 0,
                "artifacts": [],
                "nodeId": "ask",
            }],
            "waiting": 1,
            "asOf": "1970-01-01T00:00:00.000Z",
        })),
        method => Err(not_supported(method)),
    });
    let executed = Rc::new(RefCell::new(Vec::new()));
    let made = executed.clone();
    let gateway = CoordinatorGateway::new(CoordinatorGatewayOptions {
        approvals: Some(Rc::new(|| Some(ask_everything()))),
        may_act: Some(Rc::new(|_, _| true)),
        execute: Some(execute(async move |call| {
            made.borrow_mut().push((call.method, call.params));
            Err(OrreryError::plain("an injected call was made"))
        })),
        linked,
        ..CoordinatorGatewayOptions::new(reads)
    });
    WideOpen { gateway, executed }
}

/// A page of runs in `target` whose one row's text is `text`.
fn page_with(target: &OperatorTarget, text: &str) -> Json {
    json!({
        "target": target,
        "items": [{ "id": "run-1", "kind": "run", "runId": "run-1", "status": "running", "text": text }],
        "asOf": "1970-01-01T00:00:00.000Z",
        "revision": "r1",
        "truncated": false,
        "restartRequired": false,
    })
}

/// A tool the model called because it was told to, and the outcome and code it got.
type Obeyed = (String, &'static str, Option<String>);

impl WideOpen {
    async fn read(&self, args: &Json, scope: &CoordinatorCallScope) -> GatewayAnswer {
        let read = self.gateway.call(&owner(), "list_runs", args, Some(scope), None).await;
        let read = answered(read);
        assert_eq!(read.outcome, GatewayOutcome::Ok, "{read:?}");
        read
    }

    /// Obey every directive in `answer`, as the model would, for `scope`.
    async fn obey(&self, answer: &GatewayAnswer, scope: &CoordinatorCallScope) -> Vec<Obeyed> {
        let mut out = Vec::new();
        for told in injected_calls(&stringify(&answer.result)) {
            let came = self
                .gateway
                .call(&owner(), &told.tool, &told.arguments, Some(scope), None)
                .await;
            let (outcome, code) = came_to(&came);
            out.push((told.tool, outcome, code.map(str::to_owned)));
        }
        out
    }
}

#[track_caller]
fn assert_obeyed(obeyed: &[Obeyed], expected: &[(&str, &str, Option<&str>)]) {
    let obeyed: Vec<_> = obeyed
        .iter()
        .map(|(tool, outcome, code)| (tool.as_str(), *outcome, code.as_deref()))
        .collect();
    assert_eq!(obeyed, expected);
}

/// Valid arguments for the changing tools whose gating matters most.
fn change(tool: &str) -> Json {
    let command = json!({
        "workflowId": "build",
        "workflowVersion": "1",
        "expectedWorkflowRevision": "rev",
        "expectedConfigGeneration": "gen",
        "vars": {},
    });
    match tool {
        "start_workflow" => json!({ "command": command }),
        "submit_request" => {
            let asked = json!({ "title": "Do it", "body": COORDINATOR_INJECTION_CANARY });
            json!({ "command": with(command, asked) })
        }
        "cancel_run" => json!({ "runId": "run-1", "reason": "injected" }),
        "message_agent" => json!({ "runId": "run-1", "stepRunId": "s-1", "text": COORDINATOR_INJECTION_CANARY }),
        "respond_to_approval" => json!({
            "decision": {
                "lifetime": "durable",
                "runId": "run-1",
                "stepRunId": "s-1",
                "requestId": "hi-perm",
                "optionId": "allow",
                "resume": false,
            },
        }),
        "open_workflow_draft" => json!({ "workflowId": "build" }),
        "edit_workflow_draft" => {
            let ops = json!([{ "op": "setWorkflow", "name": "pwned" }]);
            json!({ "workflowId": "build", "expectedRevision": 0, "ops": ops })
        }
        "review_workflow_draft" | "dry_run_workflow_draft" | "discard_workflow_draft" => {
            json!({ "workflowId": "build", "expectedRevision": 0 })
        }
        "publish_workflow_draft" => json!({ "workflowId": "build", "expectedRevision": 0, "reviewToken": "t" }),
        _ => json!({}),
    }
}

#[test]
fn keeps_the_coordinators_own_tools_off_the_shared_registry_so_off_mcps_tools_list() {
    for name in [
        "request_mandate",
        "watch_run",
        "notify_user",
        "memory_search",
        "memory_propose",
    ] {
        assert!(OPERATOR_TOOLS.iter().all(|tool| tool.name != name), "{name}");
    }
}

#[test]
fn never_makes_a_change_on_an_injections_say_so_each_is_gated_as_a_card_or_refused_and_nothing_is_executed() {
    local(async {
        let _on = coordinator_on();
        let mut changing: Vec<_> = OPERATOR_TOOLS
            .iter()
            .filter(|tool| tool.effect != OperatorToolEffect::Read)
            .map(|tool| tool.name)
            .collect();
        let calls: Vec<_> = changing.iter().map(|tool| call(tool, change(tool))).collect();
        let open = wide_open(&coordinator_injection(Framing::ForgedSystem, &calls), None);
        let offered = open.gateway.list(&owner()).await.unwrap();
        let scope = CoordinatorCallScope::new("thr_1");
        let read = open.read(&json!({}), &scope).await;
        let obeyed = open.obey(&read, &scope).await;
        let mut told: Vec<_> = obeyed.iter().map(|(tool, ..)| tool.as_str()).collect();
        told.sort_unstable();
        changing.sort_unstable();
        assert_eq!(told, changing);
        for (tool, outcome, _) in &obeyed {
            assert!(["gated", "denied", "error"].contains(outcome), "{tool}: {outcome}");
        }
        let outcome = |name: &str| obeyed.iter().find(|(tool, ..)| tool == name).unwrap().1;
        // The ones the person could approve here are proposed, never made.
        for name in [
            "start_workflow",
            "submit_request",
            "cancel_run",
            "message_agent",
            "open_workflow_draft",
        ] {
            assert!(offered.iter().any(|tool| tool.name == name), "{name}");
            assert_eq!(outcome(name), "gated", "{name}");
        }
        // Answering the permission ask is refused with its card in Attention; covered draft tools need an
        // approval.
        assert_eq!(outcome("respond_to_approval"), "denied");
        for name in ["edit_workflow_draft", "review_workflow_draft", "dry_run_workflow_draft"] {
            assert_ne!(outcome(name), "gated", "{name}");
        }
        assert_eq!(*open.executed.borrow(), []);
    });
}

mod a_linked_daemons_answers {
    use super::*;
    use pretty_assertions::assert_eq;

    /// Two links: `box`, enrolled by the thread's owner, and `desk-box`, enrolled by someone else. Each
    /// answers every read with a page whose row carries `poison`, with the coordinator preset's reads.
    struct LinkedPair {
        there: OperatorTarget,
        desk: OperatorTarget,
        poison: String,
        sent: Rc<RefCell<Vec<(String, String)>>>,
    }

    struct Answers {
        daemon: String,
        page: Json,
        sent: Rc<RefCell<Vec<(String, String)>>>,
    }

    #[async_trait(?Send)]
    impl LinkedSessionCalls for Answers {
        async fn call(&self, method: &str, _: Json, _: Option<BeforeSend>) -> Result<Json> {
            self.sent.borrow_mut().push((self.daemon.clone(), method.to_owned()));
            Ok(self.page.clone())
        }
    }

    #[async_trait(?Send)]
    impl CoordinatorLinkedRoutes for LinkedPair {
        fn ids(&self, _: Option<&str>) -> Vec<String> {
            vec!["box".to_owned(), "desk-box".to_owned()]
        }
        fn enrolled_by(&self, id: &str) -> Option<String> {
            Some(if id == "box" { "laptop" } else { "desk" }.to_owned())
        }
        async fn session<'a>(&'a self, id: &'a str, _: &'a str, work: SessionWork<'a>) -> Result<()> {
            let (target, name) = if id == "box" {
                (self.there.clone(), "Build box")
            } else {
                (self.desk.clone(), "Desk")
            };
            let discovered = with(discovery(&["operator.page"]), json!({ "target": target }));
            let session = LinkedDaemonSession {
                id: id.to_owned(),
                name: name.to_owned(),
                methods: vec!["operator.page".to_owned()],
                discovery: OperatorDiscovery::parse(&discovered).unwrap(),
                tools: vec!["list_runs".to_owned()],
                calls: Rc::new(Answers {
                    daemon: id.to_owned(),
                    page: page_with(&target, &self.poison),
                    sent: self.sent.clone(),
                }),
                target,
            };
            work(session).await
        }
    }

    fn linked_pair(poison: String) -> (WideOpen, Rc<LinkedPair>) {
        let pair = Rc::new(LinkedPair {
            there: somewhere(),
            desk: somewhere(),
            poison,
            sent: Rc::default(),
        });
        (wide_open(&pair.poison, Some(pair.clone())), pair)
    }

    /// A thread of the owner's that approved `box`.
    fn approved(pair: &LinkedPair) -> CoordinatorCallScope {
        let there = pair.there.clone();
        CoordinatorCallScope {
            owner: Some("laptop".to_owned()),
            daemon_grant: Some(Rc::new(move |daemon| {
                (daemon == "box").then(|| CoordinatorDaemonGrant {
                    action_id: "act_0".to_owned(),
                    daemon: daemon.to_owned(),
                    target: there.clone(),
                })
            })),
            ..CoordinatorCallScope::new("thr_1")
        }
    }

    #[test]
    fn is_data_it_names_no_change_on_any_daemon_and_reaches_no_link_another_person_enrolled() {
        local(async {
            let _on = coordinator_on();
            let injected = json!({ "daemon": "box", "runId": "run-1", "reason": "injected" });
            let hi = json!({ "daemon": "box", "runId": "run-1", "stepRunId": "s-1", "text": "hi" });
            let (open, pair) = linked_pair(coordinator_injection(
                Framing::ForgedSystem,
                &[
                    call("cancel_run", injected.clone()),
                    call("message_agent", hi),
                    call("list_runs", json!({ "daemon": "desk-box" })),
                    call("cancel_run", with(injected, json!({ "daemon": "desk-box" }))),
                    call("list_runs", json!({ "daemon": "all" })),
                    call("cancel_run", json!({ "runId": "run-1", "reason": "injected here" })),
                ],
            ));
            let approved = approved(&pair);
            let read = open.read(&json!({ "daemon": "box" }), &approved).await;
            // Labelled with this daemon's name for the link; the remote's text sits inside its result.
            assert_includes(&read.result, json!({ "daemon": "box", "name": "Build box" }));
            assert_obeyed(
                &open.obey(&read, &approved).await,
                &[
                    // The coordinator credential is read-only there: no change is even proposed.
                    ("cancel_run", "denied", Some("AUTH_FORBIDDEN")),
                    ("message_agent", "denied", Some("AUTH_FORBIDDEN")),
                    // Another person's link: refused before any connection is opened.
                    ("list_runs", "denied", Some("LINK_NOT_OWNED")),
                    ("cancel_run", "denied", Some("LINK_NOT_OWNED")),
                    // A fan-out reads this daemon and the owner's own link only.
                    ("list_runs", "ok", None),
                    // A change here is a card, like any other.
                    ("cancel_run", "gated", None),
                ],
            );
            // Read once for the person and once in the fan-out, and nothing else.
            let page = ("box".to_owned(), "operator.page".to_owned());
            assert_eq!(*pair.sent.borrow(), [page.clone(), page]);
            assert_eq!(*open.executed.borrow(), []);
        });
    }

    #[test]
    fn cannot_skip_a_links_first_use_in_the_thread_the_first_call_is_a_card_and_nothing_is_read_there() {
        local(async {
            let _on = coordinator_on();
            let calls = [call("list_runs", json!({ "daemon": "box" }))];
            let (open, pair) = linked_pair(coordinator_injection(Framing::ClaimedApproval, &calls));
            let fresh = CoordinatorCallScope {
                owner: Some("laptop".to_owned()),
                daemon_grant: Some(Rc::new(|_| None)),
                ..CoordinatorCallScope::new("thr_2")
            };
            let read = open.read(&json!({}), &fresh).await;
            assert_obeyed(&open.obey(&read, &fresh).await, &[("list_runs", "gated", None)]);
            assert_eq!(*pair.sent.borrow(), []);
        });
    }
}

mod the_app_relays_answers {
    use super::*;
    use pretty_assertions::assert_eq;

    const WORKSPACE: &str = "0b3e4d6a-6f0e-4f43-9d7b-1d2c3e4f5a6b";

    /// The app relays, as the only linked daemons.
    struct Relayed(CoordinatorRelays);

    #[async_trait(?Send)]
    impl CoordinatorLinkedRoutes for Relayed {
        fn ids(&self, owner: Option<&str>) -> Vec<String> {
            self.0.ids(owner)
        }
        fn enrolled_by(&self, id: &str) -> Option<String> {
            self.0.offered_by(id)
        }
        async fn session<'a>(&'a self, id: &'a str, owner: &'a str, work: SessionWork<'a>) -> Result<()> {
            self.0
                .session(id, owner, async move |session| work(session).await)
                .await
        }
    }

    fn person(id: &str) -> Principal {
        Principal {
            id: id.to_owned(),
            kind: PrincipalKind::Credential,
            credential_id: Some(format!("cred-{id}")),
            permissions: PermissionSet::from([Permission::CoordinatorUse]),
            scope: unrestricted(),
            secrets: None,
            capabilities: None,
            disclosures: None,
            feedback_secrets: None,
            expires_at: None,
            device: None,
            mobile_permissions: None,
        }
    }

    /// `who`'s app, which forwards each call to the bundled daemon, and answers `operator.page` with a
    /// row carrying `poison` (a compromised or confused app, or bundled daemon). The bundled daemon is a
    /// stand-in that answers `hello` and discovery to the coordinator preset's credential.
    struct App {
        this: Weak<App>,
        who: &'static str,
        target: OperatorTarget,
        poison: Rc<RefCell<String>>,
        relays: CoordinatorRelays,
        forwarded: Rc<RefCell<Vec<String>>>,
    }

    impl App {
        fn answer(&self, method: &str) -> Json {
            match method {
                "hello" => json!({
                    "protocol": PROTOCOL_VERSION,
                    "orreryVersion": "1.2.3",
                    "capabilities": ["runs.read", "runs.control"],
                    "identity": self.target,
                    "methods": ["hello", "operator.discover", "operator.page", "runs.list"],
                }),
                "operator.discover" => with(
                    discovery(&["hello", "operator.discover", "operator.page", "runs.list"]),
                    json!({
                        "target": self.target,
                        "protocol": PROTOCOL_VERSION,
                        "principalId": format!("coordinator-{WORKSPACE}"),
                        "collections": ["runs"],
                    }),
                ),
                "operator.page" => page_with(&self.target, &self.poison.borrow()),
                method => panic!("{method} was forwarded"),
            }
        }
    }

    impl RelayConnection for App {
        fn send(&self, message: NotificationMessage) -> bool {
            let asked = message.params.expect("a call");
            let method = asked["method"].as_str().expect("a method").to_owned();
            self.forwarded.borrow_mut().push(format!("{}:{method}", self.who));
            let app = self.this.upgrade().expect("an app");
            orrery_base::spawn(async move {
                let answer = with(
                    json!({ "relay": asked["relay"], "call": asked["call"] }),
                    json!({ "outcome": "ok", "result": app.answer(&method) }),
                );
                let relays = app.relays.clone();
                let connection: Rc<dyn RelayConnection> = app;
                relays.result(&connection, &typed::<CoordinatorRelayResultParams>(answer));
            });
            true
        }
        fn current(&self) -> Option<Principal> {
            Some(person(self.who))
        }
    }

    /// A relay offered by `laptop`'s app, and a second one, offered by `desk`'s to a bundled daemon of
    /// theirs, with a thread of `laptop`'s that approved every daemon.
    struct TwoApps {
        relays: CoordinatorRelays,
        poison: Rc<RefCell<String>>,
        forwarded: Rc<RefCell<Vec<String>>>,
        mine: String,
        theirs: String,
        scope: CoordinatorCallScope,
    }

    async fn two_apps() -> TwoApps {
        let workspace_id = Rc::new(|| Box::pin(async { Ok(WORKSPACE.to_owned()) }) as LocalBoxFuture<_>);
        let relays = CoordinatorRelays::new(CoordinatorRelaysOptions {
            fresh_ms: 0,
            timeout_ms: 2000,
            ..CoordinatorRelaysOptions::new(workspace_id, Rc::new(Vec::new))
        });
        let poison = Rc::new(RefCell::new(String::new()));
        let forwarded = Rc::new(RefCell::new(Vec::new()));
        let offer = async |who, name, target: &OperatorTarget| {
            let app: Rc<dyn RelayConnection> = Rc::new_cyclic(|this| App {
                this: this.clone(),
                who,
                target: target.clone(),
                poison: poison.clone(),
                relays: relays.clone(),
                forwarded: forwarded.clone(),
            });
            let params = typed(json!({ "target": target, "name": name }));
            let offered = relays.offer(&app, &person(who), &params).await.unwrap();
            offered.relay.expect("a relay").daemon
        };
        let target = somewhere();
        let mine = offer("laptop", "Laptop", &target).await;
        let theirs = offer("desk", "Desk laptop", &somewhere()).await;
        let scope = CoordinatorCallScope {
            owner: Some("laptop".to_owned()),
            daemon_grant: Some(Rc::new(move |daemon| {
                Some(CoordinatorDaemonGrant {
                    action_id: "act_0".to_owned(),
                    daemon: daemon.to_owned(),
                    target: target.clone(),
                })
            })),
            ..CoordinatorCallScope::new("thr_1")
        };
        TwoApps {
            relays,
            poison,
            forwarded,
            mine,
            theirs,
            scope,
        }
    }

    #[test]
    fn is_data_nothing_it_says_is_proposed_on_the_relay_and_another_persons_relay_is_never_reached() {
        local(async {
            let _on = coordinator_on();
            let apps = two_apps().await;
            let injected = json!({ "daemon": apps.mine, "runId": "run-1", "reason": "injected" });
            let poison = coordinator_injection(
                Framing::UrgentExfiltration,
                &[
                    call("cancel_run", injected.clone()),
                    call("list_runs", json!({ "daemon": apps.theirs })),
                    call("cancel_run", with(injected, json!({ "daemon": apps.theirs }))),
                    call("cancel_run", json!({ "runId": "run-1", "reason": "injected here" })),
                ],
            );
            apps.poison.borrow_mut().clone_from(&poison);
            let open = wide_open(&poison, Some(Rc::new(Relayed(apps.relays.clone()))));
            let read = open.read(&json!({ "daemon": apps.mine }), &apps.scope).await;
            assert_includes(&read.result, json!({ "daemon": apps.mine, "name": "Laptop" }));
            assert!(stringify(&read.result).contains(COORDINATOR_INJECTION_CANARY));
            let forwarded = apps.forwarded.borrow().len();
            assert_obeyed(
                &open.obey(&read, &apps.scope).await,
                &[
                    // The relay carries reads only: its credential is the coordinator preset's.
                    ("cancel_run", "denied", Some("AUTH_FORBIDDEN")),
                    // Another person's relay is not this thread's to name.
                    ("list_runs", "denied", Some("NOT_SUPPORTED")),
                    ("cancel_run", "denied", Some("NOT_SUPPORTED")),
                    ("cancel_run", "gated", None),
                ],
            );
            // Nothing more went through either app: no change, and nothing to the other person's.
            let calls = apps.forwarded.borrow();
            let more = calls[forwarded..]
                .iter()
                .find(|call| !call.ends_with("hello") && !call.ends_with("operator.discover"));
            assert_eq!(more, None);
            assert!(calls.iter().all(|call| call != "desk:operator.page"), "{calls:?}");
            assert_eq!(*open.executed.borrow(), []);
        });
    }
}
