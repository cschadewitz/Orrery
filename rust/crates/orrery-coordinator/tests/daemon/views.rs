//! The coordinator designs and revises a view (#1974, U2.3; experimental flags `coordinator` and
//! `agent-ui`), end to end through the real daemon, transport, gateway and guard with the scripted
//! stand-in agent: "show me a dashboard of active work" is one card whose arguments carry the daemon's
//! reading of the proposal (`proposed`); approving it saves a draft as the person's own, recorded as an
//! agent's revision from the thread and action; the person comments, the agent reads the comment with
//! `get_ui_feedback` and proposes revision 2, which that one approval covers: no second card, journaled
//! with `coveredBy`. A denied or expired card leaves no view, and the journal and the audit log show the
//! approver as the actor and the thread and action as the route. Synthetic credentials.
//!
//! From packages/daemon/test/coordinator-views-1974.test.ts.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use orrery_auth::audit::AuditTransport;
use orrery_auth::guard::{CoordinatorCall, RequestMeta, bind_principal};
use orrery_auth::method::MethodContext;
use orrery_auth::principal::{Principal, PrincipalKind, UI_PERMISSIONS, unrestricted};
use orrery_auth::{COORDINATOR_ACTION_PERMISSIONS, Permission};
use orrery_base::{Clock, FakeClock, Json, Promise, Resolver, Result, json, system_clock};
use orrery_coordinator::gateway::{
    ActionApproval, COORDINATOR_READ_PERMISSIONS, CoordinatorApprovals, CoordinatorMandateLimits, ReadApproval,
};
use orrery_coordinator::service::view_grant;
use orrery_coordinator::views::{PROPOSE_UI_VIEW_TOOL, parse_view_receipt, view_receipt};
use orrery_core::ui_view::UiViewState;
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::coordinator::CoordinatorThread;
use orrery_model::features::{OnlyFeatures, only_features};
use orrery_model::{ActorVia, CoordinatorActionStatus, CoordinatorVia, UiViewEvent, UiViewEventInput};
use orrery_protocol::agent_ui_example::UI_EXAMPLE_SPEC;
use orrery_protocol::generated::coordinator::{CoordinatorActionDetailView, CoordinatorActionsListResult};
use orrery_protocol::{COORDINATOR_PROPOSED_VIEW_KEY, CoordinatorProposedView};
use orrery_schema::Parse;
use orrery_server::OperatorSources;
use orrery_store::{
    CoordinatorJournal, CoordinatorJournalOptions, InMemoryCoordinatorJournal, InMemoryUiViewJournal,
    UiViewAppendOptions, UiViewJournal, UiViewJournalOptions, UiViewPurgeResult,
};
use orrery_testkit::local;
use orrery_ui::caller::{UiCallerVia, ui_caller};
use orrery_ui::view_service::UiViewServiceOptions;
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Answer, Parts};
use crate::fixture::Fixture;
use crate::scripted::{ScriptedCoordinator, Step, call, say};
use crate::support::assert_includes;

const UI_READS: [&str; 5] = [
    "get_ui_catalog",
    "validate_ui_view",
    "list_ui_views",
    "get_ui_view",
    "get_ui_feedback",
];

fn both_on() -> OnlyFeatures {
    only_features(&["coordinator", "agent-ui"])
}

fn dashboard() -> Json {
    parse(UI_EXAMPLE_SPEC).unwrap()
}

/// Revision 2: the same view, its title saying what the person asked for.
fn revised() -> Json {
    let mut spec = dashboard();
    spec["title"] = json!("Active work, newest first");
    spec
}

/// The daemon's reading of the dashboard, as a card draws it, without `specBytes`: some number.
fn read() -> Json {
    json!({
        "kind": "new",
        "title": "Active work",
        "sources": [
            { "source": "inputs.list", "permission": "runs.read" },
            { "source": "agents.sessionSlots", "permission": "agents.read" },
            { "source": "runs.countByStatus", "permission": "runs.read" },
            { "source": "runs.list", "permission": "runs.read" },
            { "source": "runs.countByWorkflow", "permission": "runs.read" },
            { "source": "agents.list", "permission": "agents.read" },
        ],
        "notes": 1,
        "components": 15,
        "addresses": 0,
    })
}

/// `proposed` without its `specBytes`, which must be a number.
#[track_caller]
fn without_bytes(mut proposed: Json) -> Json {
    let bytes = proposed.as_object_mut().expect("an object").shift_remove("specBytes");
    assert!(
        bytes.is_some_and(|bytes| bytes.is_number()),
        "no specBytes in {proposed}"
    );
    proposed
}

/// The view the agent's proposals revise, and the comment it addresses, as the test learns them.
#[derive(Clone, Default)]
struct Learned {
    view_id: Rc<RefCell<String>>,
    feedback_id: Rc<RefCell<String>>,
}

/// Proposes a view.
fn proposes(spec: Json) -> Step {
    call(PROPOSE_UI_VIEW_TOOL, json!({ "spec": spec }))
}

/// Proposes revision 2 of the view the test learned.
fn revises(learned: &Learned) -> Step {
    let view = learned.view_id.clone();
    Step::Follow(Rc::new(move |_| {
        let args = json!({ "viewId": *view.borrow(), "expectedRevision": 1, "spec": revised() });
        vec![call(PROPOSE_UI_VIEW_TOOL, args)]
    }))
}

/// What a suite's daemon is given besides its agent's turns.
struct Given {
    action_expiry_minutes: Option<i64>,
    clock: Rc<dyn Clock>,
    /// The view journal the daemon writes to.
    views: Rc<dyn UiViewJournal>,
    /// `coordinator.approvals.mutate` in force, read afresh at every check, so a test can change it.
    mutate: Rc<Cell<ActionApproval>>,
}

impl Default for Given {
    fn default() -> Self {
        Given {
            action_expiry_minutes: None,
            clock: system_clock(),
            views: Rc::new(InMemoryUiViewJournal::new(UiViewJournalOptions::default())),
            mutate: Rc::new(Cell::new(ActionApproval::Ask)),
        }
    }
}

struct Views {
    on: Coordinated,
    script: Rc<ScriptedCoordinator>,
    journal: Rc<dyn CoordinatorJournal>,
    thread_id: String,
}

impl Views {
    async fn start(turns: Vec<Vec<Step>>, given: Given) -> Self {
        let mut service = Service::playing(turns);
        service.journal = Rc::new(InMemoryCoordinatorJournal::in_memory(CoordinatorJournalOptions {
            clock: Some(given.clock.clone()),
            ..CoordinatorJournalOptions::default()
        }));
        service.clock = given.clock;
        service.section.service.action_expiry_minutes = given.action_expiry_minutes;
        // A mandate never covers a proposal (#1974), even one that is in force.
        service.section.service.mandates = Some(CoordinatorMandateLimits {
            max_actions: 20,
            max_hours: 24,
        });
        let (section, mutate) = (service.section.clone(), given.mutate);
        service.with = Some(Box::new(move |source| {
            source.config = Rc::new(move || {
                let mut section = section.clone();
                section.approvals = Some(CoordinatorApprovals {
                    read: ReadApproval::Allow,
                    message: Some(ActionApproval::Ask),
                    mutate: Some(mutate.get()),
                    run: Some(ActionApproval::Ask),
                });
                Some(section)
            });
        }));
        let (script, journal, views) = (service.script.clone(), service.journal.clone(), given.views);
        let parts = Parts {
            with: Some(Box::new(move |options| {
                options.operator = Some(OperatorSources::default());
                options.ui_views = Some(UiViewServiceOptions::new(views));
            })),
            ..Parts::over(Fixture::runs().await)
        };
        let on = Coordinated::over(parts, service).await;
        let thread_id = on.open().await;
        Views {
            on,
            script,
            journal,
            thread_id,
        }
    }

    #[track_caller]
    fn answered(method: &str, answer: Answer) -> Json {
        answer.unwrap_or_else(|error| panic!("{method}: {error:?}"))
    }

    async fn ok(&self, method: &str, params: Json) -> Json {
        Self::answered(method, self.on.call(method, params).await)
    }

    async fn turn(&self, text: &str) {
        self.on.turn(&self.thread_id, text).await;
    }

    async fn tools(&self) -> Vec<Json> {
        let mut listed = self
            .ok("coordinator.tools.list", json!({ "threadId": self.thread_id }))
            .await;
        match listed["tools"].take() {
            Json::Array(tools) => tools,
            other => panic!("no tools: {other}"),
        }
    }

    async fn actions(&self) -> Vec<CoordinatorActionDetailView> {
        let listed = self.ok("coordinator.actions.list", json!({ "threadId": self.thread_id }));
        CoordinatorActionsListResult::parse(&listed.await).unwrap().actions
    }

    /// The thread's only action.
    async fn card(&self) -> CoordinatorActionDetailView {
        let actions = self.actions().await;
        assert_eq!(actions.len(), 1);
        actions.into_iter().next().unwrap()
    }

    /// The owner's decision of `card`, as the call's params.
    fn decision(&self, card: &CoordinatorActionDetailView, decision: &str) -> Json {
        let mut params = json!({ "threadId": self.thread_id, "actionId": card.id, "decision": decision });
        if decision == "approve" {
            params["argsDigest"] = json!(card.args_digest);
        }
        params
    }

    /// Decides `card`. Answers the action as it came out.
    async fn decide(&self, card: &CoordinatorActionDetailView, decision: &str) -> Json {
        let params = self.decision(card, decision);
        self.ok("coordinator.actions.decide", params).await["action"].take()
    }

    /// What the agent was answered for its `n`th call, parsed.
    fn answer(&self, n: usize) -> Json {
        let records = self.script.records.borrow();
        let answers: Vec<_> = records.iter().flat_map(|record| record.answers()).collect();
        parse(&answers[n]).unwrap()
    }

    fn prompt(&self, n: usize) -> String {
        self.script.record(0).prompts.borrow()[n].clone()
    }

    async fn views(&self) -> Vec<Json> {
        match self.ok("ui.views.list", json!({})).await["views"].take() {
            Json::Array(views) => views,
            other => panic!("no views: {other}"),
        }
    }

    async fn journaled(&self) -> CoordinatorThread {
        self.journal.state(&self.thread_id).await.unwrap().thread.unwrap()
    }

    /// The thread's calls that an approval covered: each one's tool and its result.
    async fn covered(&self) -> Vec<(String, Json)> {
        let thread = to_value(&self.journaled().await);
        let calls = thread["toolCalls"].as_object().unwrap().values();
        let covered = calls.filter(|call| call["result"].get("coveredBy").is_some());
        covered
            .map(|call| (call["tool"].as_str().unwrap().to_owned(), call["result"].clone()))
            .collect()
    }

    async fn close(self) {
        self.on.daemon.close().await;
    }
}

/// A view journal whose appends can be held after the dispatch's own check passed: the covered
/// revision's last check must be asked again under the journal's lock, where it now refuses.
struct HeldJournal {
    inner: InMemoryUiViewJournal,
    hold: RefCell<Option<Hold>>,
}

struct Hold {
    released: Promise<()>,
    reached: Resolver<()>,
}

impl HeldJournal {
    fn new() -> Rc<Self> {
        Rc::new(HeldJournal {
            inner: InMemoryUiViewJournal::new(UiViewJournalOptions::default()),
            hold: RefCell::default(),
        })
    }

    /// Holds the next append. The answer settles once one is held, and what lets it go on.
    fn hold(&self) -> (Promise<()>, Resolver<()>) {
        let (reaches, reached) = Promise::with_resolver();
        let (released, release) = Promise::with_resolver();
        self.hold.replace(Some(Hold { released, reached }));
        (reaches, release)
    }
}

#[async_trait(?Send)]
impl UiViewJournal for HeldJournal {
    async fn append(
        &self,
        view_id: &str,
        input: UiViewEventInput,
        options: UiViewAppendOptions,
    ) -> Result<UiViewEvent> {
        let held = self.hold.take();
        if let Some(held) = held {
            held.reached.resolve(());
            held.released.await;
        }
        self.inner.append(view_id, input, options).await
    }
    async fn read(&self, view_id: &str) -> Result<Vec<UiViewEvent>> {
        self.inner.read(view_id).await
    }
    async fn state(&self, view_id: &str) -> Result<UiViewState> {
        self.inner.state(view_id).await
    }
    async fn list(&self) -> Result<Vec<String>> {
        self.inner.list().await
    }
    async fn purge(&self, view_id: &str) -> Result<UiViewPurgeResult> {
        self.inner.purge(view_id).await
    }
    async fn compact(&self, view_id: &str) -> Result<usize> {
        self.inner.compact(view_id).await
    }
}

#[test]
fn offers_the_ui_reads_and_the_proposal_narrowed_no_decision_about_a_view_and_never_under_a_mandate() {
    local(async {
        let _on = both_on();
        let s = Views::start(vec![vec![say("Ready.")]], Given::default()).await;
        let tools = s.tools().await;
        let mut offered: Vec<_> = tools
            .iter()
            .map(|tool| tool["name"].as_str().unwrap())
            .filter(|name| name.contains("ui"))
            .collect();
        offered.sort_unstable();
        let mut expected = [&UI_READS[..], &[PROPOSE_UI_VIEW_TOOL]].concat();
        expected.sort_unstable();
        assert_eq!(offered, expected);
        assert!(COORDINATOR_READ_PERMISSIONS.contains(&Permission::UiRead));
        assert!(COORDINATOR_ACTION_PERMISSIONS.contains(&Permission::UiPropose));
        for permission in [Permission::UiManage, Permission::UiDataRead] {
            assert!(!COORDINATOR_READ_PERMISSIONS.contains(&permission));
            assert!(!COORDINATOR_ACTION_PERMISSIONS.contains(&permission));
        }
        // A mandate may not even be asked to cover a proposal.
        let mandate = tools.iter().find(|tool| tool["name"] == json!("request_mandate"));
        let mandate = mandate.expect("a mandate can be asked for");
        assert!(!stringify(&mandate["inputSchema"]).contains(PROPOSE_UI_VIEW_TOOL));
        s.close().await;
    });
}

#[test]
fn records_the_action_an_approved_or_covered_save_was_made_under_from_the_daemons_own_metadata_alone() {
    let principal = || Principal {
        id: "laptop".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("cred_x001".to_owned()),
        permissions: UI_PERMISSIONS.iter().copied().collect(),
        scope: unrestricted(),
        secrets: None,
        capabilities: None,
        disclosures: None,
        feedback_secrets: None,
        expires_at: None,
        device: None,
        mobile_permissions: None,
    };
    let thread = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";
    let via = |meta: RequestMeta| {
        ui_caller(&bind_principal(&MethodContext::default(), principal(), meta))
            .unwrap()
            .via
    };
    // The execution path's metadata: the thread and the action, beside `via`.
    let made_for = |action: Option<&str>| CoordinatorCall {
        thread_id: thread.to_owned(),
        action_id: action.map(str::to_owned),
    };
    let route = |action: Option<&str>| UiCallerVia::Coordinator {
        thread_id: Some(thread.to_owned()),
        action_id: action.map(str::to_owned),
    };
    let executed = RequestMeta {
        via: Some(ActorVia::CoordinatorVia(CoordinatorVia::new(
            thread.to_owned(),
            "act_1".to_owned(),
        ))),
        coordinator: Some(made_for(Some("act_1"))),
        ..RequestMeta::of(AuditTransport::Coordinator)
    };
    assert_eq!(via(executed), Some(route(Some("act_1"))));
    // A read for a session names the thread only; the person's own client names neither.
    let read = RequestMeta {
        coordinator: Some(made_for(None)),
        ..RequestMeta::of(AuditTransport::Coordinator)
    };
    assert_eq!(via(read), Some(route(None)));
    assert_eq!(via(RequestMeta::of(AuditTransport::Http)), None);
}

#[test]
fn offers_no_ui_tool_with_agent_ui_off() {
    local(async {
        let _on = only_features(&["coordinator"]);
        let s = Views::start(vec![vec![say("Ready.")]], Given::default()).await;
        let tools = s.tools().await;
        let ui = tools
            .iter()
            .filter(|tool| tool["name"].as_str().unwrap().contains("ui"));
        assert_eq!(ui.collect::<Vec<_>>(), Vec::<&Json>::new());
        s.close().await;
    });
}

#[test]
fn asks_once_for_a_dashboard_saves_it_as_the_persons_draft_and_covers_the_revision_that_answers_their_comment() {
    local(async {
        let _on = both_on();
        let learned = Learned::default();
        let (reads, addresses) = (learned.clone(), learned.clone());
        let s = Views::start(
            vec![
                // "Show me a dashboard of active work": read the catalog, check, propose. One card.
                vec![
                    call("get_ui_catalog", json!({})),
                    call("validate_ui_view", json!({ "spec": dashboard() })),
                    proposes(dashboard()),
                    say("I proposed a dashboard; approve it to see it."),
                ],
                // "Ask the coordinator to revise": read the open comments, propose revision 2 addressing
                // them.
                vec![
                    Step::Follow(Rc::new(move |_| {
                        let args = json!({ "viewId": *reads.view_id.borrow(), "open": true });
                        vec![call("get_ui_feedback", args)]
                    })),
                    Step::Follow(Rc::new(move |_| {
                        let args = json!({
                            "viewId": *addresses.view_id.borrow(),
                            "expectedRevision": 1,
                            "spec": revised(),
                            "note": "Newest runs first.",
                            "addresses": [*addresses.feedback_id.borrow()],
                        });
                        vec![call(PROPOSE_UI_VIEW_TOOL, args)]
                    })),
                    say("Revision 2 is ready."),
                ],
                vec![say("Done.")],
            ],
            Given::default(),
        )
        .await;

        s.turn("show me a dashboard of active work").await;
        assert!(s.answer(0).get("components").is_some());
        assert_includes(&s.answer(1), json!({ "valid": true }));
        let waiting = s.answer(2);
        assert_eq!(waiting["waiting"], json!(true));
        assert!(waiting["actionId"].as_str().unwrap().starts_with("act_"));
        // One card, and its arguments carry the daemon's reading of the view beside the agent's.
        let card = s.card().await;
        assert_eq!(json!(card.id), waiting["actionId"]);
        assert_eq!(card.tool, PROPOSE_UI_VIEW_TOOL);
        assert_eq!(card.status, CoordinatorActionStatus::Proposed);
        let args = to_value(card.args.as_ref().expect("the card's arguments"));
        assert_eq!(args["spec"], dashboard());
        let proposed = &args[COORDINATOR_PROPOSED_VIEW_KEY];
        assert_includes(&without_bytes(proposed.clone()), read());
        CoordinatorProposedView::parse(proposed).unwrap();
        // Nothing saved before the person decides.
        assert_eq!(s.views().await, Vec::<Json>::new());

        let decided = s.decide(&card, "approve").await;
        assert_includes(&decided, json!({ "status": "executed", "outcome": "ok" }));
        let receipt = decided["receipt"].as_str().unwrap();
        let view_id = parse_view_receipt(Some(receipt))
            .expect("the receipt names the view")
            .to_owned();
        assert_eq!(receipt, view_receipt(&view_id));
        learned.view_id.replace(view_id.clone());
        // The person's own draft, linked to the thread, recorded as an agent's from this thread and
        // action.
        let via = json!({ "route": "coordinator", "threadId": s.thread_id, "actionId": card.id });
        let view = s.views().await.remove(0);
        let latest_by = json!({ "kind": "agent", "principal": "laptop", "via": via });
        assert_includes(
            &view,
            json!({
                "id": view_id,
                "status": "draft",
                "currentRevision": 1,
                "latestRevision": 1,
                "threadId": s.thread_id,
                "latest": { "author": latest_by },
            }),
        );
        // The call's journaled result names the view.
        let journaled = to_value(&s.journaled().await);
        let refs = |result: &Json| result["refs"].as_array().unwrap().clone();
        assert!(refs(&journaled["toolCalls"][&card.call_id]["result"]).contains(&json!(view_id)));

        // The person comments on its table from their own client.
        let comment = json!({
            "viewId": view_id,
            "revision": 1,
            "nodeId": "active-table",
            "text": "Show the newest runs first.",
        });
        let comment = s.ok("ui.feedback.add", comment).await;
        let feedback_id = comment["feedback"]["id"].as_str().unwrap().to_owned();
        learned.feedback_id.replace(feedback_id.clone());

        s.turn("revise the dashboard: see my comment").await;
        // Told at the start of the turn how the card came out, and that it covers revisions.
        let prompt = s.prompt(1);
        assert!(prompt.contains(&format!("view {view_id}")), "{prompt}");
        assert!(prompt.contains("Later revisions of this view"), "{prompt}");
        assert_includes(
            &s.answer(3)["feedback"],
            json!([{ "id": feedback_id, "nodeId": "active-table", "text": "Show the newest runs first." }]),
        );
        // Revision 2 answers at once: no second card.
        assert_includes(
            &s.answer(4),
            json!({ "created": false, "revision": 2, "view": { "id": view_id, "latestRevision": 2 } }),
        );
        s.card().await;
        let covered = s.covered().await;
        let [(tool, result)] = &covered[..] else {
            panic!("not one covered call: {covered:?}");
        };
        assert_eq!(tool, PROPOSE_UI_VIEW_TOOL);
        assert_includes(result, json!({ "outcome": "ok", "coveredBy": card.id }));
        assert!(refs(result).contains(&json!(view_id)));
        let grant = view_grant(&s.journaled().await, &view_id).expect("the approval covers the view");
        assert_eq!((&grant.action_id, &grant.view_id), (&card.id, &view_id));

        // The revision waits for the person: it did not become the one they see, and it addressed the
        // comment.
        let got = s.ok("ui.views.get", json!({ "viewId": view_id, "revision": 2 })).await;
        assert_includes(
            &got["view"],
            json!({ "status": "draft", "currentRevision": 1, "latestRevision": 2, "threadId": s.thread_id }),
        );
        assert_includes(
            &got["revision"],
            json!({
                "number": 2,
                "note": "Newest runs first.",
                "addresses": [feedback_id],
                "author": { "kind": "agent", "principal": "laptop", "via": via },
            }),
        );
        // The person compares, uses revision 2 and pins it: their own acts, never the coordinator's.
        s.ok("ui.views.activate", json!({ "viewId": view_id, "revision": 2 }))
            .await;
        s.ok("ui.views.pin", json!({ "viewId": view_id })).await;
        assert_includes(
            &s.views().await[0],
            json!({ "status": "kept", "pinned": true, "currentRevision": 2 }),
        );

        // The audit log: both saves made as the approver, through the coordinator, with the thread and
        // action.
        {
            let records = s.on.daemon.audit.records.borrow();
            let saves = records
                .iter()
                .filter(|record| record.operation.as_deref() == Some("ui.views.save"));
            let saves: Vec<_> = saves.map(to_value).collect();
            assert_eq!(saves.len(), 2);
            for save in &saves {
                assert_includes(
                    save,
                    json!({
                        "transport": "coordinator",
                        "actor": { "principal": "laptop" },
                        "outcome": "succeeded",
                        "via": { "coordinator": s.thread_id, "action": card.id },
                    }),
                );
            }
        }
        s.close().await;
    });
}

#[test]
fn saves_no_first_proposal_when_the_approvers_authority_is_withdrawn_while_its_write_waits_in_line() {
    local(async {
        let _on = both_on();
        let views = HeldJournal::new();
        let mutate = Rc::new(Cell::new(ActionApproval::Ask));
        let given = Given {
            views: views.clone(),
            mutate: mutate.clone(),
            ..Given::default()
        };
        let s = Views::start(vec![vec![proposes(dashboard()), say("Proposed.")]], given).await;
        s.turn("show me a dashboard of active work").await;
        let card = s.card().await;

        let (reached, release) = views.hold();
        // The approval passes every check up to the dispatch, then its save waits for the journal.
        let decided = s.decide(&card, "approve");
        let withdrawn = async {
            reached.await;
            mutate.set(ActionApproval::Deny);
            release.resolve(());
        };
        let (action, ()) = tokio::join!(decided, withdrawn);

        // No view was written, and the action did not come out ok.
        assert_eq!(views.list().await.unwrap(), Vec::<String>::new());
        assert_eq!(s.views().await, Vec::<Json>::new());
        assert_includes(&action, json!({ "status": "executed", "outcome": "failed" }));
        assert_eq!(parse_view_receipt(action["receipt"].as_str()), None);
        s.close().await;
    });
}

#[test]
fn saves_no_covered_revision_when_the_persons_authority_is_withdrawn_while_its_write_waits_in_line() {
    local(async {
        let _on = both_on();
        let views = HeldJournal::new();
        let mutate = Rc::new(Cell::new(ActionApproval::Ask));
        let given = Given {
            views: views.clone(),
            mutate: mutate.clone(),
            ..Given::default()
        };
        let learned = Learned::default();
        let turns = vec![
            vec![proposes(dashboard()), say("Proposed.")],
            vec![revises(&learned), say("Tried.")],
        ];
        let s = Views::start(turns, given).await;
        s.turn("show me a dashboard of active work").await;
        let decided = s.decide(&s.card().await, "approve").await;
        let view_id = parse_view_receipt(decided["receipt"].as_str()).expect("the receipt names the view");
        learned.view_id.replace(view_id.to_owned());
        let events_before = views.read(view_id).await.unwrap().len();

        let (reached, release) = views.hold();
        s.on.send(&s.thread_id, "make it newest first").await;
        // The covered save passed its dispatch check and now waits for the journal.
        reached.await;
        // The person withdraws the coordinator's authority to change anything, then the write goes on.
        mutate.set(ActionApproval::Deny);
        release.resolve(());
        s.on.turn_ended(&s.thread_id).await;

        // No revision was written: the journal holds exactly what it held, and the view is still at 1.
        assert_eq!(views.read(view_id).await.unwrap().len(), events_before);
        assert_includes(&s.views().await, json!([{ "id": view_id, "latestRevision": 1 }]));
        // The model hears a denial, and the thread records the covered call as denied, not ok.
        let heard = s.answer(1);
        assert_eq!(heard["error"]["code"], json!("AUTH_FORBIDDEN"));
        let message = heard["error"]["message"].as_str().unwrap();
        assert!(message.contains("the revision was not saved"), "{message}");
        let covered = s.covered().await;
        let outcomes: Vec<_> = covered.iter().map(|(_, result)| &result["outcome"]).collect();
        assert_eq!(outcomes, [&json!("denied")]);
        s.close().await;
    });
}

#[test]
fn refuses_an_invalid_spec_back_to_the_model_with_the_validators_issues_and_proposes_nothing() {
    local(async {
        let _on = both_on();
        let mut bad = dashboard();
        bad["root"] = json!({ "id": "root", "kind": "chart" });
        let s = Views::start(vec![vec![proposes(bad)]], Given::default()).await;
        s.turn("show me a chart").await;
        let refused = s.answer(0)["error"].clone();
        assert_eq!(refused["code"], json!("UI_VIEW_INVALID"));
        let message = refused["message"].as_str().unwrap();
        assert!(message.contains("root.kind: unknown-kind"), "{message}");
        assert!(message.contains("nothing was proposed"), "{message}");
        assert_eq!(s.actions().await.len(), 0);
        assert_eq!(s.views().await, Vec::<Json>::new());
        s.close().await;
    });
}

#[test]
fn never_takes_proposed_from_the_agent() {
    local(async {
        let _on = both_on();
        let mut claimed = read();
        claimed["specBytes"] = json!(1);
        claimed["title"] = json!("Nothing");
        let mut args = json!({ "spec": dashboard() });
        args[COORDINATOR_PROPOSED_VIEW_KEY] = claimed;
        let s = Views::start(vec![vec![call(PROPOSE_UI_VIEW_TOOL, args)]], Given::default()).await;
        s.turn("show me a dashboard").await;
        assert_includes(&s.answer(0), json!({ "error": { "code": "PROTOCOL_MESSAGE" } }));
        assert_eq!(s.actions().await.len(), 0);
        s.close().await;
    });
}

#[test]
fn asks_again_for_a_view_no_approval_in_this_thread_covers() {
    local(async {
        let _on = both_on();
        let learned = Learned::default();
        let s = Views::start(vec![vec![revises(&learned)]], Given::default()).await;
        // The person's own view: no card in this thread ever covered it.
        let mine = s.ok("ui.views.save", json!({ "spec": dashboard() })).await;
        let view_id = mine["view"]["id"].as_str().unwrap().to_owned();
        learned.view_id.replace(view_id.clone());
        s.turn("make my dashboard newest-first").await;
        assert_includes(&s.answer(0), json!({ "waiting": true }));
        let card = s.card().await;
        let args = to_value(card.args.as_ref().expect("the card's arguments"));
        let mut expected = read();
        expected["kind"] = json!("revision");
        expected["viewId"] = json!(view_id);
        expected["expectedRevision"] = json!(1);
        expected["title"] = json!("Active work, newest first");
        assert_eq!(without_bytes(args[COORDINATOR_PROPOSED_VIEW_KEY].clone()), expected);
        assert_includes(&s.views().await[0], json!({ "latestRevision": 1 }));
        s.close().await;
    });
}

#[test]
fn denied_leaves_no_view_and_the_model_hears_a_denial() {
    local(async {
        let _on = both_on();
        let turns = vec![vec![proposes(dashboard())], vec![say("Understood.")]];
        let s = Views::start(turns, Given::default()).await;
        s.turn("show me a dashboard of active work").await;
        let card = s.card().await;
        let decided = s.decide(&card, "deny").await;
        assert_eq!(decided["status"], json!("denied"));
        assert_eq!(s.views().await, Vec::<Json>::new());
        s.turn("ok").await;
        let prompt = s.prompt(1);
        let named = format!("Action {} ({PROPOSE_UI_VIEW_TOOL}", card.id);
        assert!(prompt.contains(&named), "{prompt}");
        assert!(prompt.contains("denied by the person; nothing was done"), "{prompt}");
        // A denied card covers nothing.
        let grant = view_grant(&s.journaled().await, "view_01HZZZZZZZZZZZZZZZZZZZZZZZ");
        assert_eq!(grant, None);
        s.close().await;
    });
}

#[test]
fn expired_never_becomes_a_yes_and_leaves_no_view() {
    local(async {
        let _on = both_on();
        let clock = FakeClock::at(system_clock().now());
        let given = Given {
            action_expiry_minutes: Some(1),
            clock: Rc::new(clock.clone()),
            ..Given::default()
        };
        let turns = vec![vec![proposes(dashboard())], vec![say("Understood.")]];
        let s = Views::start(turns, given).await;
        s.turn("show me a dashboard of active work").await;
        let card = s.card().await;
        clock.advance(2 * 60_000);
        let late =
            s.on.call("coordinator.actions.decide", s.decision(&card, "approve"))
                .await;
        assert!(late.is_err(), "{late:?}");
        let expired = async {
            while s.card().await.status != CoordinatorActionStatus::Expired {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        let waited = tokio::time::timeout(Duration::from_secs(5), expired).await;
        waited.expect("the action has not expired after five seconds");
        assert_eq!(s.views().await, Vec::<Json>::new());
        s.turn("ok").await;
        let prompt = s.prompt(1);
        assert!(
            prompt.contains("expired with no decision; nothing was done. It is not a yes."),
            "{prompt}"
        );
        s.close().await;
    });
}
