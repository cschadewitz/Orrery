//! coordinator-actions-e2e-1885.test.ts: the action gate end to end (#1885). The scripted coordinator agent
//! asks for `cancel_run` through the real daemon, transport, gateway and guard; the owner decides over the
//! wire; the run is cancelled as the approver, with `via` on its event and on the audit record. Synthetic
//! credentials.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, unrestricted};
use orrery_base::{Json, json};
use orrery_js::json::to_value;
use orrery_store::{CoordinatorJournalOptions, InMemoryCoordinatorJournal};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::coordinated::{Coordinated, Service};
use crate::daemon::{Answer, refused};
use crate::scripted::{call, say};
use crate::support::{ask_everything, assert_includes, coordinator_on};
use crate::workflow_drafts::Talk;

/// A thread whose agent asks for the cancel of `run-gate`, then takes note.
struct Cancelling {
    talk: Talk,
    journal: Rc<InMemoryCoordinatorJournal>,
    /// The same person, through a credential that may look and use the coordinator but not control runs.
    looker: String,
}

impl std::ops::Deref for Cancelling {
    type Target = Talk;
    fn deref(&self) -> &Talk {
        &self.talk
    }
}

impl Cancelling {
    async fn start() -> Self {
        let turns = vec![
            vec![
                call("cancel_run", json!({ "runId": "run-gate", "reason": "stale" })),
                say("Asked to cancel."),
            ],
            vec![say("Noted.")],
        ];
        let options = CoordinatorJournalOptions::default();
        let journal = Rc::new(InMemoryCoordinatorJournal::in_memory(options));
        let mut service = Service {
            journal: journal.clone(),
            ..Service::playing(turns)
        };
        service.section.approvals = Some(ask_everything());
        let script = service.script.clone();
        let section = Rc::new(RefCell::new(service.section.clone()));
        let on = Coordinated::start(service).await;
        let looker = IssueOptions {
            principal: "laptop".to_owned(),
            permissions: Some(vec![
                Permission::RunsRead,
                Permission::WorkflowsRead,
                Permission::CoordinatorUse,
            ]),
            scope: Some(unrestricted()),
            ..IssueOptions::default()
        };
        let looker = on.daemon.credentials.issue(looker).await.unwrap().token;
        Cancelling {
            talk: Talk {
                thread: on.open().await,
                on,
                script,
                journal: journal.clone(),
                section,
            },
            journal,
            looker,
        }
    }

    /// Decide the action through the credential `token`, with what `decision` adds.
    async fn decide(&self, token: &str, action: &str, decision: Json) -> Answer {
        let mut params = json!({ "threadId": self.thread, "actionId": action });
        params
            .as_object_mut()
            .unwrap()
            .extend(decision.as_object().unwrap().clone());
        self.on.daemon.call(token, "coordinator.actions.decide", params).await
    }

    /// The payload of each cancel of the run.
    async fn cancelled(&self) -> Vec<Json> {
        let events = self.on.daemon.fixture.stores.events.read("run-gate").await.unwrap();
        let events = events.iter().map(to_value);
        let cancels = events.filter(|event| event["type"] == "run.cancelled");
        cancels.map(|mut event| event["payload"].take()).collect()
    }

    /// The audited records of `operation`.
    fn audited(&self, operation: &str) -> Vec<Json> {
        let records = to_value(&*self.on.daemon.audit.records.borrow());
        let records = records.as_array().unwrap().iter();
        let of = records.filter(|record| record["operation"] == operation);
        of.cloned().collect()
    }

    fn prompt(&self, n: usize) -> String {
        self.script.record(0).prompts.borrow()[n].clone()
    }
}

#[test]
fn a_changing_tool_answers_waiting_and_approval_makes_the_call_once_as_the_approver_with_via() {
    local(async {
        let _on = coordinator_on();
        let s = Cancelling::start().await;
        let tools = s.call("coordinator.tools.list", json!({ "threadId": s.thread })).await;
        let tools = tools.unwrap();
        let mut tools = tools["tools"].as_array().unwrap().iter();
        let cancel = tools.find(|tool| tool["name"] == "cancel_run").expect("cancel_run");
        assert_includes(cancel, json!({ "effect": "mutate" }));
        // The daemon fills in the target; the model never types it.
        assert_eq!(cancel["inputSchema"]["properties"].get("target"), None);

        s.turn("cancel run-gate").await;
        let waits = s.waits(0);
        assert_eq!(s.cancelled().await, Vec::<Json>::new());

        let action = s.actions().await.remove(0);
        assert_includes(
            &action,
            json!({
                "id": waits,
                "status": "proposed",
                "tool": "cancel_run",
                "effect": "mutate",
                "args": { "runId": "run-gate", "reason": "stale" },
            }),
        );
        // The thread page carries the action without its arguments.
        let paged = to_value(&s.on.thread(&s.thread).await.actions[0]);
        assert_eq!(paged["id"], json!(action.id));
        assert_eq!(paged.get("args"), None);
        let flushed = s.journal.flushed();
        let proposed = format!("{}/action.proposed", action.id);
        assert!(flushed.contains(&proposed), "{flushed:?}");

        // Not the owner's method permission: refused, and nothing recorded.
        let approve = json!({ "decision": "approve", "argsDigest": action.args_digest });
        let looked = s.decide(&s.looker, &action.id, approve.clone()).await;
        assert_eq!(refused(&looked).0, "AUTH_FORBIDDEN");
        assert_includes(&s.actions().await[0], json!({ "status": "proposed" }));
        // A digest of other arguments cannot ride this approval.
        let other = json!({ "decision": "approve", "argsDigest": format!("sha256:{}", "0".repeat(64)) });
        let changed = s.decide(&s.on.owner, &action.id, other).await;
        assert_eq!(refused(&changed), ("COORDINATOR_INVALID", Some("args-changed")));

        let approved = s.decide(&s.on.owner, &action.id, approve.clone()).await.unwrap();
        assert_includes(
            &approved["action"],
            json!({
                "status": "executed",
                "outcome": "ok",
                "decidedBy": "laptop",
                "idempotencyKey": format!("coordinator:{}", action.id),
            }),
        );
        let via = json!({ "coordinator": s.thread, "action": action.id });
        let cancels = s.cancelled().await;
        assert_eq!(cancels.len(), 1);
        assert_includes(&cancels[0], json!({ "actor": { "principalId": "laptop", "via": via } }));
        // Audited as the approver, with the route.
        let cancels = s.audited("operator.cancel");
        let succeeded = cancels.iter().find(|record| record["outcome"] == "succeeded");
        assert_includes(
            succeeded.expect("an audited cancel"),
            json!({ "event": "operation", "transport": "coordinator", "actor": { "principal": "laptop" } }),
        );
        assert_eq!(succeeded.unwrap()["via"], via);
        let decisions = s.audited("coordinator.actions.decide");
        let succeeded = decisions.iter().find(|record| record["outcome"] == "succeeded");
        assert_includes(
            succeeded.expect("an audited decision"),
            json!({ "target": { "threadId": s.thread, "actionId": action.id } }),
        );
        // The looker's refusal was audited too, and named no via (it made no call).
        let mut refusals = decisions
            .iter()
            .filter(|record| record["outcome"] == "failed" && record["code"] == "AUTH_FORBIDDEN");
        assert_eq!(refusals.next().expect("an audited refusal").get("via"), None);

        // Never again: a second approval is refused and the run is cancelled once.
        let again = s.decide(&s.on.owner, &action.id, approve).await;
        assert_eq!(refused(&again).1, Some("not-pending"));
        assert_eq!(s.cancelled().await.len(), 1);

        // The agent hears how it came out at the start of its next turn.
        s.turn("anything else?").await;
        let prompt = s.prompt(1);
        let named = format!("Action {} (cancel_run", action.id);
        assert!(prompt.contains(&named), "{prompt}");
        assert!(prompt.contains("approved and made as the person: ok"), "{prompt}");
        let called = to_value(&s.state().await.tool_calls);
        assert_includes(
            &called[&action.call_id],
            json!({ "result": { "outcome": "ok" }, "delivery": { "outcome": "delivered" } }),
        );
        s.talk.on.daemon.close().await;
    });
}

#[test]
fn a_denial_is_the_calls_result_with_the_persons_note_and_nothing_happens() {
    local(async {
        let _on = coordinator_on();
        let s = Cancelling::start().await;
        s.turn("cancel run-gate").await;
        let action = s.actions().await.remove(0);
        let deny = json!({ "decision": "deny", "note": "not tonight" });
        let denied = s.decide(&s.on.owner, &action.id, deny).await.unwrap();
        assert_includes(&denied["action"], json!({ "status": "denied", "note": "not tonight" }));
        assert_eq!(s.cancelled().await, Vec::<Json>::new());
        s.turn("ok?").await;
        let prompt = s.prompt(1);
        assert!(prompt.contains("denied by the person"), "{prompt}");
        assert!(prompt.contains("Their note: \"not tonight\""), "{prompt}");
        s.talk.on.daemon.close().await;
    });
}
