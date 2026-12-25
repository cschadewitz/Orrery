//! `hooks-acts-1944.test.ts` (protocol 2.132-2.134): `hooks.trust`, `hooks.revoke`, `hooks.test`,
//! `hooks.deliveries.list` and `hooks.deliveries.retry` behind the real guard: owner-only acts,
//! exactly-reviewed trust (`REVISION_STALE` otherwise), revocation, test runs that refuse what a
//! delivery would not run and change no byte of the store, no test without an authoritative
//! writable-roots resolver, deliveries filtered by run visibility, and a change said on trust and
//! revoke. Synthetic credentials, ids and programs only.

use std::cell::RefCell;
use std::fs;
use std::rc::Rc;

use orrery_auth::Principal;
use orrery_base::{ErrorCode, Json, OrreryError, json};
use orrery_control::hooks_model::{HooksActsSource, HooksModelOptions, HooksTestSource};
use orrery_core::hooks::HookDecisionValue;
use orrery_hooks::hook_runner::{
    HookCommandLine, HookCommandOutcome, HookCommandRequest, HookCommandResult, HookCompletion, HookContainment,
    HookContainmentChoice, HookContainmentKind, HookContainmentRefusal, HookContainmentRefusalCode, HookEnv,
    HookLaunch, HookProcessSlots,
};
use orrery_hooks::hooks::{HookEnvelopeDaemon, HookSetup, HookTestContainment, HookTestRoots};
use orrery_js::json::{parse_slice, stringify, to_value};
use orrery_model::{HookEventName, LifecycleEvent, OrreryConfig};
use orrery_protocol::generated::hooks::HooksTrustResultTrusted;
use orrery_protocol::{
    HOOKS_TEST_RESULT_SCHEMA, HooksDeliveriesListResult, HooksDeliveriesRetryResult, HooksGetResult, HooksRevokeResult,
    HooksTestParams, HooksTrustResult,
};
use orrery_schema::Parse as _;
use orrery_store::{
    HookAttemptOutcome, HookAttemptOutcomeCompletion, HookDeliveryHook, HookDeliveryOpen, HookDeliverySettle,
    HookFailureReason, HookJournal, HookJournalCursor, HookJournalCursorSource, HookJournalWriteOptions,
    HookTrustStoreOptions, InMemoryHookJournal, hook_journal_id, open_hook_trust_store,
};
use orrery_testkit::{assert_includes, local};

use crate::harness::{Place, RUN, Served, generation};

const RUN_DELIVERY: &str = "hd_01JFZ0000000000000000000AB";
const DAEMON_DELIVERY: &str = "hd_01JFZ0000000000000000000AC";
const PENDING_DELIVERY: &str = "hd_01JFZ0000000000000000000AD";
const STDERR_CANARY: &str = "hook-stderr-canary";
const REASON_CANARY: &str = "hook-reason-canary";

fn fixture() -> Json {
    json!({ "version": 1, "name": "daemon.started", "at": "2026-12-11T00:00:00.000Z", "payload": {} })
}

/// A `hooks.test` of `hook_ref` with the fixture.
fn test_of(hook_ref: &str) -> Json {
    json!({ "hookRef": hook_ref, "fixture": { "event": fixture() } })
}

fn notify() -> Json {
    json!({ "hookRef": "daemon/notify" })
}

fn config(place: &Place) -> OrreryConfig {
    place.config(json!([
        {
            "id": "notify",
            "event": ["daemon.started", "run.finished"],
            "command": {
                "program": "${ORRERY_HOOKS_DIR}/notify.sh",
                "interpreter": "/bin/sh",
                "args": ["--arg-canary"],
            },
        },
        {
            "id": "off",
            "event": "daemon.started",
            "command": { "program": "${ORRERY_HOOKS_DIR}/notify.sh" },
            "enabled": false,
        },
    ]))
}

/// A containment that would run a hook.
struct Contained;

impl HookContainment for Contained {
    fn kind(&self) -> HookContainmentKind {
        HookContainmentKind::PidNamespace
    }

    fn best(&self) -> HookCompletion {
        HookCompletion::Verified
    }

    fn launch(&self, _: &HookCommandLine, _: &str, _: &HookEnv) -> HookLaunch {
        unreachable!("the test's runner never launches")
    }
}

fn contained() -> HookContainmentChoice {
    Ok(Rc::new(Contained))
}

fn uncontained() -> HookContainmentChoice {
    Err(HookContainmentRefusal {
        code: HookContainmentRefusalCode::Platform,
        message: "not here".to_owned(),
    })
}

/// What a run in a containment gives, with text of the hook's own in every place it can write.
fn ran(completion: HookCompletion) -> HookCommandResult {
    HookCommandResult {
        reason: Some(REASON_CANARY.to_owned()),
        exit_code: Some(0),
        containment: Some(HookContainmentKind::PidNamespace),
        stderr: STDERR_CANARY.to_owned(),
        scratch_removed: true,
        duration_ms: 7,
        ..HookCommandResult::new(HookCommandOutcome::Ok, HookDecisionValue::Continue, completion)
    }
}

async fn journal_with_deliveries() -> InMemoryHookJournal {
    let journal = InMemoryHookJournal::new(None);
    let once = HookJournalWriteOptions::default;
    let opened = |delivery_id: &str, event, source, key: &str, seq| HookDeliveryOpen {
        delivery_id: delivery_id.to_owned(),
        hook: HookDeliveryHook {
            r#ref: "daemon/notify".to_owned(),
            id: "notify".to_owned(),
        },
        event,
        cursor: HookJournalCursor {
            source,
            key: key.to_owned(),
            seq,
            index: 0,
        },
        run_id: None,
        step_run_id: None,
        lifecycle: None,
        skipped: None,
    };
    let of_run = |delivery_id, seq| HookDeliveryOpen {
        run_id: Some(RUN.to_owned()),
        ..opened(
            delivery_id,
            HookEventName::RunFinished,
            HookJournalCursorSource::Run,
            RUN,
            seq,
        )
    };
    let run_journal = hook_journal_id(HookJournalCursorSource::Run, RUN);
    journal
        .open(&run_journal, of_run(RUN_DELIVERY, 3), once())
        .await
        .unwrap();
    journal.start(&run_journal, RUN_DELIVERY, 1, once()).await.unwrap();
    let failed = HookDeliverySettle::Failed {
        reason: HookFailureReason::CompletionUnverified,
        outcome: Some(HookAttemptOutcome {
            completion: Some(HookAttemptOutcomeCompletion::Observed),
            exit_code: Some(Some(0)),
            duration_ms: Some(4),
            ..HookAttemptOutcome::default()
        }),
    };
    journal
        .settle(&run_journal, RUN_DELIVERY, 1, failed, once())
        .await
        .unwrap();
    journal
        .open(&run_journal, of_run(PENDING_DELIVERY, 4), once())
        .await
        .unwrap();
    let source = HookJournalCursorSource::Daemon;
    let of_daemon = HookDeliveryOpen {
        lifecycle: Some(LifecycleEvent::parse(&fixture()).unwrap()),
        ..opened(DAEMON_DELIVERY, HookEventName::DaemonStarted, source, "boot-1", 1)
    };
    journal
        .open(&hook_journal_id(source, "daemon"), of_daemon, once())
        .await
        .unwrap();
    journal
}

/// What `hooks.test` runs with in a test of it.
struct Host {
    completion: HookCompletion,
    containment: HookTestContainment,
    roots: Option<HookTestRoots>,
}

impl Host {
    /// With a containment, a verified end and the authoritative writable-roots answer that a daemon
    /// must give for a test to run.
    fn new() -> Self {
        Host {
            completion: HookCompletion::Verified,
            containment: Rc::new(contained),
            roots: Some(Rc::new(|| Box::pin(async { Ok(Vec::new()) }))),
        }
    }
}

struct Acts {
    place: Place,
    served: Served,
    journal: Rc<InMemoryHookJournal>,
    /// What the runner was asked to run.
    ran: Rc<RefCell<Vec<HookCommandRequest>>>,
}

impl Acts {
    async fn new() -> Self {
        Self::on(Host::new()).await
    }

    async fn on(host: Host) -> Self {
        let place = Place::new();
        let store = open_hook_trust_store(&place.path("store"), HookTrustStoreOptions::default());
        let store = Rc::new(store.unwrap());
        let journal = Rc::new(journal_with_deliveries().await);
        let ran: Rc<RefCell<Vec<HookCommandRequest>>> = Rc::default();
        let daemon = HookEnvelopeDaemon {
            instance_id: "instance-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            orrery_version: "test".to_owned(),
            protocol: "2.134".to_owned(),
        };
        let slots = HookProcessSlots::new(1).unwrap();
        let mut setup = HookSetup::new(store.clone(), daemon, place.path("workspace"), slots);
        let asked = ran.clone();
        let completion = host.completion;
        setup.runner = Some(Rc::new(move |request, _| {
            asked.borrow_mut().push(request);
            Box::pin(async move { Ok(self::ran(completion)) })
        }));
        let test = HooksTestSource {
            setup,
            roots: host.roots,
            recorded: None,
            containment: Some(host.containment),
            signal: None,
            workspace_root: None,
        };
        let active = generation(&config(&place));
        let served = Served::new(HooksModelOptions {
            generation: Rc::new(move || active.clone()),
            config_dir: place.config_dir(),
            trust: store.clone(),
            journal: Some(journal.clone()),
            acts: Some(HooksActsSource {
                store,
                journal: Some(journal.clone()),
                test: Some(test),
            }),
            clock: None,
        });
        Acts {
            served: served.await,
            place,
            journal,
            ran,
        }
    }

    /// What the daemon answers the owner.
    async fn call(&self, method: &str, params: Json) -> Result<Json, Json> {
        self.served.call(&self.served.who.owner, method, params).await
    }

    async fn refusal(&self, method: &str, params: Json) -> Json {
        self.served.refusal(&self.served.who.owner, method, params).await
    }

    /// The trust that `hooks.get` shows of `daemon/notify`.
    async fn trust_shown(&self) -> Json {
        let owner = &self.served.who.owner;
        let got: HooksGetResult = self.served.ask(owner, "hooks.get", notify()).await;
        to_value(&got.hook.unwrap().trust)
    }

    async fn revoke(&self) -> HooksRevokeResult {
        let owner = &self.served.who.owner;
        self.served.ask(owner, "hooks.revoke", notify()).await
    }

    /// Trust `daemon/notify` as the owner reviewed it.
    async fn trust(&self) -> HooksTrustResultTrusted {
        let answer = self.served.trust("daemon/notify").await.unwrap();
        match HooksTrustResult::parse(&answer).unwrap() {
            HooksTrustResult::Trusted(trusted) => trusted,
            HooksTrustResult::NotTrusted(_) => panic!("only reviewed: {answer}"),
        }
    }

    /// Every file of the store, with its bytes.
    fn stored(&self) -> Vec<(String, Vec<u8>)> {
        let files = self.place.dir.list("store").into_iter();
        let read = files.filter_map(|file| {
            let path = self.place.dir.join("store").join(&file);
            path.is_file().then(|| (file, fs::read(path).unwrap()))
        });
        read.collect()
    }

    /// Every record of the journal.
    async fn recorded(&self) -> String {
        let mut text = String::new();
        for id in self.journal.list().await.unwrap() {
            text += &format!("{id} {}\n", stringify(&self.journal.read(&id).await.unwrap()));
        }
        text
    }

    fn times_ran(&self) -> usize {
        self.ran.borrow().len()
    }
}

/// `text` starts as a digest does.
fn is_digest(text: &Json) -> bool {
    text.as_str().is_some_and(|text| text.starts_with("sha256:"))
}

mod trust_and_revoke {
    use super::*;

    #[test]
    fn trust_in_two_steps_exactly_what_was_reviewed_audited_by_reference_and_digests() {
        local(async {
            let acts = Acts::new().await;
            // Step one trusts nothing.
            let answer = acts.call("hooks.trust", notify()).await.unwrap();
            assert!(matches!(
                HooksTrustResult::parse(&answer),
                Ok(HooksTrustResult::NotTrusted(_))
            ));
            assert_eq!(answer["trusted"], json!(false));
            let review = &answer["review"];
            assert_eq!(review["hookRef"], "daemon/notify");
            assert!(is_digest(&review["definitionDigest"]), "{review}");
            assert_eq!(review["programPath"], json!(acts.place.path("config/hooks/notify.sh")));
            assert!(is_digest(&review["programDigest"]), "{review}");
            let shell = fs::canonicalize("/bin/sh").unwrap();
            assert_eq!(review["interpreterPath"], json!(shell.to_str().unwrap()));
            assert_eq!(
                acts.trust_shown().await,
                json!({ "state": "untrusted", "reason": "untrusted" })
            );

            let record = acts.trust().await;
            assert_eq!(record.hook_ref, "daemon/notify");
            assert!(record.trust_hash.starts_with("sha256:"));
            assert_eq!(acts.trust_shown().await, json!({ "state": "trusted" }));

            let lines = acts.served.audited("hooks.trust");
            assert_eq!(lines.len(), 1);
            let line = to_value(&lines[0]);
            assert_includes(
                &line,
                json!({ "event": "operation", "outcome": "succeeded", "actor": { "principal": "laptop" } }),
            );
            assert_eq!(
                line["target"],
                json!({
                    "ref": "daemon/notify",
                    "trustHash": record.trust_hash,
                    "programDigest": review["programDigest"],
                })
            );
            // Ids and digests only: no path, argument or interpreter.
            assert!(!acts.served.audit_text().contains("--arg-canary"));
            assert!(!line.to_string().contains(&acts.place.config_dir()));
        });
    }

    #[test]
    fn trust_refuses_a_program_changed_since_the_review_and_trusts_nothing() {
        local(async {
            let acts = Acts::new().await;
            let reviewed = acts.served.review("daemon/notify").await;
            acts.place.program("notify.sh", "#!/bin/sh\necho changed\n");
            let params = json!({ "hookRef": "daemon/notify", "reviewed": reviewed });
            assert_eq!(acts.refusal("hooks.trust", params).await["code"], "REVISION_STALE");
            assert_eq!(acts.trust_shown().await["state"], "untrusted");
            let lines = acts.served.audited("hooks.trust");
            assert_eq!(lines.len(), 1);
            assert_includes(&lines[0], json!({ "outcome": "failed", "code": "REVISION_STALE" }));
            assert_eq!(to_value(&lines[0])["target"], json!({ "ref": "daemon/notify" }));
            // A hook the generation does not declare is refused by fixed code.
            assert_includes(
                &acts.refusal("hooks.trust", json!({ "hookRef": "daemon/nope" })).await,
                json!({ "code": "HOOK_REFUSED", "details": { "reason": "not-declared" } }),
            );
        });
    }

    #[test]
    fn revoke_ends_trust_at_once_and_a_revoked_hook_does_not_run_in_a_test() {
        local(async {
            let acts = Acts::new().await;
            acts.trust().await;
            let revoked = acts.revoke().await;
            assert_eq!((&*revoked.hook_ref, revoked.revoked), ("daemon/notify", true));
            assert_eq!(
                acts.trust_shown().await,
                json!({ "state": "untrusted", "reason": "untrusted" })
            );
            assert!(!acts.revoke().await.revoked);
            assert_includes(
                &acts.refusal("hooks.test", test_of("daemon/notify")).await,
                json!({
                    "code": "HOOK_UNTRUSTED",
                    "details": { "hookRef": "daemon/notify", "reason": "untrusted" },
                }),
            );
            let lines = acts.served.audited("hooks.revoke");
            let told: Vec<Json> = lines
                .iter()
                .map(|line| json!([line.outcome, to_value(line)["target"]]))
                .collect();
            assert_eq!(
                told,
                [
                    json!(["succeeded", { "ref": "daemon/notify" }]),
                    json!(["failed", { "ref": "daemon/notify" }]),
                ]
            );
        });
    }

    #[test]
    fn a_principal_without_the_permission_is_refused_and_audited_and_nothing_changes() {
        local(async {
            let acts = Acts::new().await;
            let records = acts.recorded().await;
            let who = &acts.served.who;
            for principal in [&who.config_all, &who.config_only] {
                for (method, params) in [
                    ("hooks.trust", notify()),
                    ("hooks.revoke", notify()),
                    ("hooks.test", test_of("daemon/notify")),
                    ("hooks.deliveries.retry", json!({ "deliveryId": RUN_DELIVERY })),
                ] {
                    let refusal = acts.served.refusal(principal, method, params).await;
                    assert_eq!(refusal["code"], "AUTH_FORBIDDEN", "{method}");
                }
            }
            let lines = to_value(&*acts.served.audit.records.borrow());
            let lines = lines.as_array().unwrap();
            let denied: Vec<_> = lines.iter().filter(|line| line["event"] == "authz.denied").collect();
            assert_eq!(denied.len(), 8);
            // Refused before the params are read: the method and the missing grant, nothing else.
            for line in denied {
                assert_eq!(line["reason"], "missing-permission:hooks.trust");
            }
            assert_eq!(acts.recorded().await, records);
        });
    }

    #[test]
    fn each_that_changes_something_says_so_once() {
        local(async {
            let acts = Acts::new().await;
            let said = || acts.served.changes.borrow().len();
            acts.trust().await;
            assert_eq!(said(), 1);
            assert!(acts.revoke().await.revoked);
            assert_eq!(said(), 2);
            // A revoke that changed nothing says nothing.
            assert!(!acts.revoke().await.revoked);
            assert_eq!(said(), 2);
            acts.trust().await;
            assert_eq!(said(), 3);
        });
    }
}

mod test {
    use super::*;

    #[test]
    fn runs_a_trusted_hook_once_and_reports_its_decision_and_no_byte_of_the_store_changes() {
        local(async {
            let acts = Acts::new().await;
            acts.trust().await;
            let (stored, recorded) = (acts.stored(), acts.recorded().await);
            assert!(!stored.is_empty());
            let answer = acts.call("hooks.test", test_of("daemon/notify")).await.unwrap();
            HOOKS_TEST_RESULT_SCHEMA.parse(&answer).unwrap();
            let id = answer["deliveryId"].as_str().unwrap();
            assert!(id.starts_with("hd_"), "{id}");
            assert!(answer["asOf"].is_string());
            assert_eq!(
                answer,
                json!({
                    "hookRef": "daemon/notify",
                    "deliveryId": id,
                    "event": "daemon.started",
                    "matched": true,
                    "outcome": "ok",
                    "decision": "continue",
                    "completion": "verified",
                    "containment": "pid-namespace",
                    "exitCode": 0,
                    "durationMs": 7,
                    "asOf": answer["asOf"],
                })
            );
            // The runner got the pinned copy and the envelope's bytes; the answer holds nothing it wrote.
            assert_eq!(acts.times_ran(), 1);
            {
                let ran = acts.ran.borrow();
                let program = &ran[0].program.path;
                assert!(program.starts_with(&acts.place.path("store")), "{program}");
                assert_eq!(parse_slice(&ran[0].envelope).unwrap()["event"], "daemon.started");
            }
            let text = answer.to_string();
            for leak in [STDERR_CANARY, REASON_CANARY, "--arg-canary", &*acts.place.config_dir()] {
                assert!(!text.contains(leak), "{leak}");
            }
            // Not a delivery's id, and nothing recorded.
            assert!(![RUN_DELIVERY, DAEMON_DELIVERY, PENDING_DELIVERY].contains(&id));
            assert_eq!(acts.stored(), stored);
            assert_eq!(acts.recorded().await, recorded);
        });
    }

    #[test]
    fn gives_no_decision_from_an_end_that_was_only_observed() {
        local(async {
            let acts = Acts::on(Host {
                completion: HookCompletion::Observed,
                ..Host::new()
            });
            let acts = acts.await;
            acts.trust().await;
            let answer = acts.call("hooks.test", test_of("daemon/notify")).await.unwrap();
            HOOKS_TEST_RESULT_SCHEMA.parse(&answer).unwrap();
            assert_includes(
                &answer,
                json!({ "outcome": "failed", "reasonCode": "completion-unverified", "completion": "observed" }),
            );
            assert_eq!(answer.get("decision"), None);
        });
    }

    #[test]
    fn refuses_an_untrusted_hook_a_host_with_no_containment_a_disabled_hook_and_a_recorded_event() {
        local(async {
            let acts = Acts::on(Host {
                containment: Rc::new(uncontained),
                ..Host::new()
            });
            let acts = acts.await;
            // Untrusted first: nothing about the host is asked.
            assert_includes(
                &acts.refusal("hooks.test", test_of("daemon/notify")).await,
                json!({ "code": "HOOK_UNTRUSTED", "details": { "reason": "untrusted" } }),
            );
            acts.trust().await;
            assert_includes(
                &acts.refusal("hooks.test", test_of("daemon/notify")).await,
                json!({
                    "code": "HOOK_REFUSED",
                    "details": { "reason": "no-containment", "refusal": "HOOK_CONTAINMENT_PLATFORM" },
                }),
            );
            assert_includes(
                &acts.refusal("hooks.test", test_of("daemon/off")).await,
                json!({ "code": "HOOK_REFUSED", "details": { "reason": "disabled" } }),
            );
            let recorded = json!({ "hookRef": "daemon/notify", "recorded": { "runId": RUN, "seq": 0 } });
            assert_includes(
                &acts.refusal("hooks.test", recorded).await,
                json!({ "code": "HOOK_REFUSED", "details": { "reason": "event-unavailable" } }),
            );
            assert_eq!(acts.times_ran(), 0);
            // Exactly one of fixture and recorded.
            acts.refusal("hooks.test", notify()).await;
        });
    }

    #[test]
    fn is_refused_without_an_authoritative_writable_roots_resolver_and_the_runner_is_never_asked() {
        local(async {
            let missing = Acts::on(Host {
                roots: None,
                ..Host::new()
            });
            let missing = missing.await;
            missing.trust().await;
            // The other acts stay. The model fails closed: no fallback to the configuration's roots.
            assert!(missing.served.model.acting());
            assert!(!missing.served.model.testing());
            let params = HooksTestParams::parse(&test_of("daemon/notify")).unwrap();
            let error = missing.served.model.test(params, None).await.unwrap_err();
            assert_eq!(*error.code(), ErrorCode::HookRefused);
            assert_eq!(
                to_value(error.details().unwrap()),
                json!({ "hookRef": "daemon/notify", "reason": "writable-roots-unavailable" })
            );
            assert_eq!(missing.times_ran(), 0);

            // A resolver that fails: offered, refused the same way, its message not passed on.
            let failing = Acts::on(Host {
                roots: Some(Rc::new(|| Box::pin(async { Err(OrreryError::plain("roots-canary")) }))),
                ..Host::new()
            });
            let failing = failing.await;
            failing.trust().await;
            assert!(failing.served.model.testing());
            let refusal = failing.refusal("hooks.test", test_of("daemon/notify")).await;
            assert_includes(
                &refusal,
                json!({ "code": "HOOK_REFUSED", "details": { "reason": "writable-roots-unavailable" } }),
            );
            assert!(!refusal.to_string().contains("roots-canary"));
            assert_eq!(failing.times_ran(), 0);
        });
    }
}

mod deliveries {
    use super::*;

    /// The deliveries `who` is given, in the order of their ids, whether there were more, and the
    /// answer's text.
    async fn listed(acts: &Acts, who: &Principal, params: Json) -> (Vec<String>, HooksDeliveriesListResult, String) {
        let answer = acts.served.call(who, "hooks.deliveries.list", params).await.unwrap();
        let result = HooksDeliveriesListResult::parse(&answer).unwrap();
        let mut ids: Vec<_> = result.deliveries.iter().map(|seen| seen.delivery_id.clone()).collect();
        ids.sort();
        (ids, result, answer.to_string())
    }

    #[test]
    fn of_a_run_are_listed_only_to_a_caller_that_may_read_the_run_with_ids_and_codes_only() {
        local(async {
            let acts = Acts::new().await;
            let who = &acts.served.who;
            let (ids, _, text) = listed(&acts, &who.config_only, json!({})).await;
            assert_eq!(ids, [DAEMON_DELIVERY]);
            assert!(!text.contains(RUN));
            let (ids, ..) = listed(&acts, &who.config_only, json!({ "runId": RUN })).await;
            assert_eq!(ids, [""; 0]);

            let (ids, all, text) = listed(&acts, &who.config_all, json!({})).await;
            assert_eq!(ids, [RUN_DELIVERY, DAEMON_DELIVERY, PENDING_DELIVERY]);
            let of_run = all
                .deliveries
                .iter()
                .find(|seen| seen.delivery_id == RUN_DELIVERY)
                .unwrap();
            assert_eq!(
                to_value(of_run),
                json!({
                    "deliveryId": RUN_DELIVERY,
                    "hookRef": "daemon/notify",
                    "hookId": "notify",
                    "event": "run.finished",
                    "source": "run",
                    "state": "failed",
                    "reasonCode": "completion-unverified",
                    "attempts": 1,
                    "runId": RUN,
                    "openedAt": of_run.opened_at,
                    "updatedAt": of_run.updated_at,
                    "completion": "observed",
                    "exitCode": 0,
                    "durationMs": 4,
                })
            );
            // A daemon delivery keeps its event whole in the journal; the view carries none of it, nor
            // the boot id.
            assert!(!text.contains("boot-1"));
            assert!(!text.contains("\"payload\""));
            let (ids, ..) = listed(&acts, &who.config_all, json!({ "state": "pending" })).await;
            assert_eq!(ids, [DAEMON_DELIVERY, PENDING_DELIVERY]);
            let (ids, limited, _) = listed(&acts, &who.config_all, json!({ "limit": 1 })).await;
            assert_eq!((ids.len(), limited.truncated), (1, true));
        });
    }

    #[test]
    fn that_failed_are_retried_under_their_own_id_and_anything_else_is_refused() {
        local(async {
            let acts = Acts::new().await;
            let retry = json!({ "deliveryId": RUN_DELIVERY });
            let owner = &acts.served.who.owner;
            let retried: HooksDeliveriesRetryResult =
                acts.served.ask(owner, "hooks.deliveries.retry", retry.clone()).await;
            assert_includes(
                &retried.delivery,
                json!({ "deliveryId": RUN_DELIVERY, "state": "pending", "attempts": 1, "reopened": 1 }),
            );
            assert_eq!(acts.served.changes.borrow().len(), 1);
            // Pending now: not failed.
            assert_eq!(
                acts.refusal("hooks.deliveries.retry", retry).await["code"],
                "REVISION_STALE"
            );
            let unknown = json!({ "deliveryId": "hd_01JFZ0000000000000000000ZZ" });
            assert_includes(
                &acts.refusal("hooks.deliveries.retry", unknown).await,
                json!({ "code": "HOOK_REFUSED", "details": { "reason": "delivery-unknown" } }),
            );
        });
    }
}

#[test]
fn without_its_acts_a_model_reads_deliveries_and_refuses_to_act() {
    local(async {
        let acts = Acts::new().await;
        let active = generation(&config(&acts.place));
        let store = open_hook_trust_store(&acts.place.path("store"), HookTrustStoreOptions::default());
        let reads = Served::new(HooksModelOptions {
            generation: Rc::new(move || active.clone()),
            config_dir: acts.place.config_dir(),
            trust: Rc::new(store.unwrap()),
            journal: Some(acts.journal.clone()),
            acts: None,
            clock: None,
        });
        let reads = reads.await;
        assert!(!reads.model.acting());
        assert!(!reads.model.testing());
        let owner = &reads.who.owner;
        let listed: HooksDeliveriesListResult = reads.ask(owner, "hooks.deliveries.list", json!({})).await;
        assert_eq!(listed.deliveries.len(), 3);
        for (method, params) in [
            ("hooks.trust", notify()),
            ("hooks.revoke", notify()),
            ("hooks.test", test_of("daemon/notify")),
            ("hooks.deliveries.retry", json!({ "deliveryId": RUN_DELIVERY })),
        ] {
            let refusal = reads.refusal(owner, method, params).await;
            assert_eq!(refusal["code"], "NOT_SUPPORTED", "{method}");
        }
    });
}
