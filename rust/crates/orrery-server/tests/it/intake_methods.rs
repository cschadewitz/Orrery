//! The intake journal over the daemon (#1852, protocol 2.80): `intake.list` and `intake.get` through
//! the real transport and guard, over an in-memory journal. Envelopes never carry the text or where it
//! is kept; the text needs `artifacts.read` beside `triggers.read`, as the caller's credential stands
//! at the call. Synthetic credentials only. (packages/daemon/test/intake-methods-1852.test.ts)

use std::cell::Cell;
use std::rc::Rc;

use orrery_auth::MethodContext;
use orrery_auth::credentials::Issued;
use orrery_auth::principal::{Permission, PresetName};
use orrery_base::{ErrorCode, Json, json};
use orrery_core::features::only_features;
use orrery_protocol::generated::intake::{
    INTAKE_GET_RESULT_SCHEMA, INTAKE_LIST_RESULT_SCHEMA, INTAKE_READ_METHODS, IntakeGetParams,
};
use orrery_schema::Parse;
use orrery_server::methods::TriggerSources;
use orrery_testkit::assert_includes;
use orrery_triggers::intake_model::{IntakeModel, IntakePayload};
use pretty_assertions::assert_eq;

use crate::support::{hello, rpc_as, run};
use crate::triggers_fixture::{FakeIntake, HeldRead, Served, digest, observation, result};

const TEXT: &str = "please rename this helper";

fn payload(body: &str) -> IntakePayload {
    IntakePayload {
        content_digest: digest("e"),
        body: body.to_owned(),
        path: None,
        line: None,
    }
}

fn journal() -> Rc<FakeIntake> {
    let other = json!({ "provider": "github", "bindingId": "fb_other", "repositoryId": 7002 });
    FakeIntake::new(
        &[("fb_widgets", 7001), ("fb_empty", 7005)],
        vec![
            observation(0, json!({ "state": "baseline", "payloadRef": null })),
            observation(1, json!({})),
            observation(
                2,
                json!({
                    "kind": "review_comment",
                    "reviewId": 900_001,
                    "reviewState": null,
                    "payloadRef": "payloads/fev_2",
                }),
            ),
            observation(
                3,
                json!({
                    "state": "suppressed", "reason": "own-effect", "kind": "issue_comment", "reviewState": null,
                }),
            ),
            observation(
                4,
                json!({ "state": "tombstoned", "reason": "event-deleted", "payloadRef": "payloads/compacted" }),
            ),
            observation(0, json!({ "eventId": "fev_other", "source": other })),
        ],
        vec![
            ("payloads/fev_1", payload(TEXT)),
            (
                "payloads/fev_2",
                IntakePayload {
                    path: Some("src/a.ts".to_owned()),
                    line: Some(12),
                    ..payload("and here")
                },
            ),
        ],
    )
}

struct Setup {
    served: Served,
    fake: Rc<FakeIntake>,
    owner: String,
    viewer: String,
    /// Envelopes, but not the text.
    reader: String,
    coordinator: Issued,
}

impl Setup {
    async fn new() -> Self {
        let fake = journal();
        let served = Served::over(TriggerSources {
            intake: Some(fake.clone()),
            ..TriggerSources::default()
        })
        .await;
        Setup {
            owner: served.preset("laptop", PresetName::Owner).await,
            viewer: served.preset("viewer", PresetName::Viewer).await,
            reader: served.issue("reader", &[Permission::TriggersRead]).await.token,
            coordinator: served
                .issue("coordinator", &[Permission::TriggersRead, Permission::ArtifactsRead])
                .await,
            served,
            fake,
        }
    }

    async fn list(&self, token: &str, params: Json) -> Json {
        self.served.call(token, "intake.list", params).await
    }

    /// `intake.get` of an event of `fb_widgets`.
    async fn get(&self, token: &str, event_id: &str, with_payload: bool) -> Json {
        let mut params = json!({ "bindingId": "fb_widgets", "eventId": event_id });
        if with_payload {
            params["payload"] = json!(true);
        }
        self.served.call(token, "intake.get", params).await
    }

    async fn revoke_coordinator(&self) {
        let id = &self.coordinator.credential.id;
        assert!(self.served.auth.credentials.revoke(id).await.unwrap());
    }

    async fn close(self) {
        self.served.daemon.close().await.unwrap();
    }
}

#[track_caller]
fn refused(answer: &Json, code: &str) {
    assert_includes(answer, json!({ "ok": false, "error": { "code": code } }));
}

#[test]
fn list_pages_one_bindings_observations_in_journal_order_envelopes_only() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        let answer = rpc_as(&ctx.served.daemon, &ctx.owner, &hello(1)).await;
        let methods = answer["result"]["methods"].as_array().unwrap();
        for name in INTAKE_READ_METHODS {
            assert!(methods.contains(&json!(name)), "{name}");
        }

        let first = ctx
            .list(&ctx.reader, json!({ "bindingId": "fb_widgets", "limit": 2 }))
            .await;
        let first = result(&first, &INTAKE_LIST_RESULT_SCHEMA);
        assert_includes(
            first,
            json!({
                "events": [
                    {
                        "observationSeq": 0,
                        "state": "baseline",
                        "hasPayload": false,
                        "actor": { "id": 5001, "login": "reviewer-one" },
                    },
                    {
                        "observationSeq": 1,
                        "state": "accepted",
                        "hasPayload": true,
                        "kind": "review",
                        "reviewState": "CHANGES_REQUESTED",
                    },
                ],
                "next": 1,
            }),
        );

        let page = json!({ "bindingId": "fb_widgets", "after": first["next"], "limit": 3 });
        let rest = ctx.list(&ctx.reader, page).await;
        let rest = result(&rest, &INTAKE_LIST_RESULT_SCHEMA);
        assert_includes(
            &rest["events"],
            json!([
                { "observationSeq": 2, "kind": "review_comment", "state": "accepted" },
                { "observationSeq": 3, "kind": "issue_comment", "state": "suppressed", "reason": "own-effect" },
                { "observationSeq": 4, "kind": "review", "state": "tombstoned", "reason": "event-deleted" },
            ]),
        );
        assert_eq!(rest["events"][0].get("reason"), None);
        // A page that reached the end offers no next cursor, even when it is exactly full.
        assert_eq!(rest.get("next"), None);
        let text = format!("{first}{rest}");
        for hidden in ["payloads/", TEXT, "fev_other"] {
            assert!(!text.contains(hidden), "{hidden}");
        }
        ctx.close().await;
    });
}

#[test]
fn list_answers_an_empty_journal_an_unknown_binding_and_a_caller_without_triggers_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        let empty = ctx.list(&ctx.reader, json!({ "bindingId": "fb_empty" })).await;
        assert_includes(&empty, json!({ "ok": true, "result": { "events": [] } }));
        let unknown = ctx.list(&ctx.reader, json!({ "bindingId": "fb_nope" })).await;
        refused(&unknown, "TRIGGER_NOT_FOUND");
        let forbidden = ctx.list(&ctx.viewer, json!({ "bindingId": "fb_widgets" })).await;
        refused(&forbidden, "AUTH_FORBIDDEN");
        ctx.close().await;
    });
}

#[test]
fn get_returns_one_envelope_and_the_text_only_with_artifacts_read_too() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        let envelope = ctx.get(&ctx.reader, "fev_1", false).await;
        let envelope = result(&envelope, &INTAKE_GET_RESULT_SCHEMA);
        assert_includes(
            &envelope["event"],
            json!({ "eventId": "fev_1", "observationSeq": 1, "hasPayload": true }),
        );
        assert_eq!(envelope.get("payload"), None);

        ctx.fake.calls.borrow_mut().clear();
        refused(&ctx.get(&ctx.reader, "fev_1", true).await, "AUTH_FORBIDDEN");
        // Refused before the journal or protected storage was opened.
        assert_eq!(*ctx.fake.calls.borrow(), [""; 0]);

        let owner = ctx.get(&ctx.owner, "fev_2", true).await;
        let owner = result(&owner, &INTAKE_GET_RESULT_SCHEMA);
        let shown = json!({ "state": "present", "body": "and here", "path": "src/a.ts", "line": 12 });
        assert_eq!(owner["payload"], shown);
        ctx.close().await;
    });
}

#[test]
fn get_says_when_the_text_is_gone_and_when_there_was_none() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        for event_id in ["fev_0", "fev_4"] {
            let answer = ctx.get(&ctx.owner, event_id, true).await;
            assert_includes(&answer, json!({ "result": { "payload": { "state": "gone" } } }));
        }
        ctx.close().await;
    });
}

#[test]
fn get_stops_showing_the_text_the_moment_artifacts_read_is_no_longer_held() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        let shown = ctx.get(&ctx.coordinator.token, "fev_1", true).await;
        assert_includes(
            &shown,
            json!({ "result": { "payload": { "state": "present", "body": TEXT } } }),
        );
        ctx.revoke_coordinator().await;
        let after = ctx.get(&ctx.coordinator.token, "fev_1", true).await;
        assert_eq!(after["ok"], json!(false));
        ctx.close().await;
    });
}

/// Start a text read, wait until protected storage is being read, change something, then let it
/// finish.
async fn racing(change: impl AsyncFnOnce(&Setup)) -> Json {
    let ctx = Setup::new().await;
    let gate = ctx.fake.hold(HeldRead::Payload);
    let changing = async {
        gate.entered().await;
        change(&ctx).await;
        gate.release();
    };
    let (answer, ()) = tokio::join!(ctx.get(&ctx.coordinator.token, "fev_1", true), changing);
    ctx.close().await;
    assert!(!answer.to_string().contains(TEXT));
    answer
}

/// Read the text, then hold the final disclosure snapshot (the read after the payload) and change
/// something while it is pending: the change lands after every earlier check passed.
async fn racing_final(change: impl AsyncFnOnce(&Setup)) -> Json {
    let ctx = Setup::new().await;
    let payload = ctx.fake.hold(HeldRead::Payload);
    let changing = async {
        payload.entered().await;
        let last = ctx.fake.hold(HeldRead::Current);
        payload.release();
        last.entered().await;
        // The text is in hand and the observation was read; only the final snapshot is pending.
        assert_eq!(*ctx.fake.calls.borrow(), ["current", "payload", "current"]);
        change(&ctx).await;
        last.release();
    };
    let (answer, ()) = tokio::join!(ctx.get(&ctx.coordinator.token, "fev_1", true), changing);
    ctx.close().await;
    assert!(!answer.to_string().contains(TEXT));
    answer
}

fn tombstone(ctx: &Setup) {
    let deleted = json!({ "state": "tombstoned", "reason": "event-deleted", "payloadRef": null });
    ctx.fake.replace(observation(1, deleted));
}

#[test]
fn sends_nothing_once_the_credential_is_revoked_during_the_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let answer = racing(async |ctx| ctx.revoke_coordinator().await).await;
        refused(&answer, "AUTH_FORBIDDEN");
    });
}

#[test]
fn sends_nothing_once_the_binding_is_unenrolled_or_bound_to_another_repository_during_the_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let answer = racing(async |ctx| ctx.fake.unbind("fb_widgets")).await;
        refused(&answer, "TRIGGER_NOT_FOUND");
        let answer = racing(async |ctx| ctx.fake.rebind("fb_widgets", 7999)).await;
        refused(&answer, "TRIGGER_NOT_FOUND");
    });
}

#[test]
fn sends_nothing_once_the_observation_changed_during_the_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        refused(&racing(async |ctx| tombstone(ctx)).await, "REVISION_STALE");
    });
}

#[test]
fn sends_nothing_when_the_binding_changes_while_the_final_snapshot_is_pending() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        // Unenrolled, or bound to another repository.
        let answer = racing_final(async |ctx| ctx.fake.unbind("fb_widgets")).await;
        refused(&answer, "TRIGGER_NOT_FOUND");
        let answer = racing_final(async |ctx| ctx.fake.rebind("fb_widgets", 7999)).await;
        refused(&answer, "TRIGGER_NOT_FOUND");
        // Removed and enrolled again under the same id and repository: another binding.
        let answer = racing_final(async |ctx| ctx.fake.rebind("fb_widgets", 7001)).await;
        refused(&answer, "REVISION_STALE");
        // Any other change to it, such as a pause.
        let answer = racing_final(async |ctx| ctx.fake.change("fb_widgets")).await;
        refused(&answer, "REVISION_STALE");
    });
}

#[test]
fn sends_nothing_when_the_observation_or_the_credential_changes_while_the_final_snapshot_is_pending() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        refused(&racing_final(async |ctx| tombstone(ctx)).await, "REVISION_STALE");
        let answer = racing_final(async |ctx| ctx.revoke_coordinator().await).await;
        refused(&answer, "AUTH_FORBIDDEN");
    });
}

#[test]
fn sends_nothing_once_the_binding_is_re_enrolled_under_the_same_id_during_the_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let answer = racing(async |ctx| ctx.fake.rebind("fb_widgets", 7001)).await;
        refused(&answer, "REVISION_STALE");
    });
}

#[test]
fn answers_the_text_when_nothing_moved_and_envelopes_never_wait_on_protected_storage() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        let gate = ctx.fake.hold(HeldRead::Payload);
        let token = &ctx.coordinator.token;
        let meanwhile = async {
            gate.entered().await;
            // An envelope read meanwhile neither opens protected storage nor waits for it.
            ctx.fake.calls.borrow_mut().clear();
            let envelope = ctx.get(token, "fev_1", false).await;
            assert_includes(&envelope, json!({ "result": { "event": { "eventId": "fev_1" } } }));
            assert!(!ctx.fake.calls.borrow().contains(&"payload"));
            gate.release();
        };
        let (answer, ()) = tokio::join!(ctx.get(token, "fev_1", true), meanwhile);
        assert_includes(
            &answer,
            json!({ "result": { "payload": { "state": "present", "body": TEXT } } }),
        );
        ctx.close().await;
    });
}

fn asked(event_id: &str, payload: bool) -> IntakeGetParams {
    IntakeGetParams::parse(&json!({ "bindingId": "fb_widgets", "eventId": event_id, "payload": payload })).unwrap()
}

#[test]
fn refuses_text_verified_against_another_digest_and_an_observation_of_another_repository() {
    run(async {
        let elsewhere = json!({ "provider": "github", "bindingId": "fb_widgets", "repositoryId": 7002 });
        let forged = IntakePayload {
            content_digest: digest("0"),
            ..payload(TEXT)
        };
        let fake = FakeIntake::new(
            &[("fb_widgets", 7001)],
            vec![
                observation(1, json!({})),
                observation(2, json!({ "source": elsewhere })),
            ],
            vec![("payloads/fev_1", forged)],
        );
        let model = IntakeModel::new(fake, Rc::new(|_| true), None);
        let ctx = MethodContext::default();
        let refused = model.get(&asked("fev_1", true), &ctx).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::StoreFormat);
        assert_eq!(refused.details().unwrap()["reason"], json!("identity-mismatch"));
        let refused = model.get(&asked("fev_2", false), &ctx).await.unwrap_err();
        assert_eq!(*refused.code(), ErrorCode::StoreFormat);
    });
}

#[test]
fn asks_for_the_grant_again_after_the_text_is_read_with_nothing_awaited_after_it() {
    run(async {
        let asks = Rc::new(Cell::new(0));
        let fake = journal();
        // Allowed when the call arrives, revoked by the time the text is in hand.
        let may_read_payload = {
            let asks = asks.clone();
            Rc::new(move |_: &MethodContext| asks.replace(asks.get() + 1) == 0)
        };
        let model = IntakeModel::new(fake.clone(), may_read_payload, None);
        let refused = model.get(&asked("fev_1", true), &MethodContext::default()).await;
        assert_eq!(
            refused.unwrap_err().message(),
            orrery_auth::errors::AUTH_FORBIDDEN_MESSAGE
        );
        assert!(fake.calls.borrow().contains(&"payload"));
        assert_eq!(asks.get(), 2);
    });
}

#[test]
fn answers_an_event_of_another_binding_as_not_found() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let ctx = Setup::new().await;
        let answer = ctx.get(&ctx.owner, "fev_other", false).await;
        assert_includes(
            &answer,
            json!({ "ok": false, "error": { "code": "TRIGGER_NOT_FOUND", "details": { "eventId": "fev_other" } } }),
        );
        ctx.close().await;
    });
}
