//! Feedback triggers' reads over the daemon (#1852, protocol 2.79): `triggers.list` and `triggers.get`
//! through the real transport and guard, over an in-memory read source. The permissions
//! `triggers.read` and `triggers.manage`: who holds them, and how a credential stores them so an older
//! release grants neither. Synthetic credentials only. (packages/daemon/test/triggers-methods-1852.test.ts)

use std::collections::HashSet;
use std::rc::Rc;

use orrery_auth::credentials::{CredentialRecord, CredentialStore, IssueOptions, granted_permissions};
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_base::{FakeClock, Json, json};
use orrery_core::features::only_features;
use orrery_js::json::{from_value, to_value};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::subscriptions::TriggersChangedParamsKind;
use orrery_protocol::generated::triggers::{
    TRIGGERS_GET_RESULT_SCHEMA, TRIGGERS_LIST_RESULT_SCHEMA, TRIGGERS_READ_METHODS, TriggersGetParams,
    TriggersListParams,
};
use orrery_schema::Parse;
use orrery_server::methods::TriggerSources;
use orrery_testkit::assert_includes;
use orrery_triggers::triggers_model::{TriggerChange, TriggersModel};
use pretty_assertions::assert_eq;

use crate::support::{Client, hello, rpc_as, run};
use crate::triggers_fixture::{AT, FakeTriggers, NEVER_SHOWN, Served, digest, each, result, workspace_records};

/// [`AT`], in milliseconds.
const AT_MS: i64 = 1_796_904_000_000;

async fn setup() -> Served {
    let reads = FakeTriggers::new(workspace_records());
    Served::over(TriggerSources {
        reads: Some(reads),
        ..TriggerSources::default()
    })
    .await
}

/// `triggers.get` of `fb_widgets` with these params, as the owner.
async fn detail(served: &Served, owner: &str, mut params: Json) -> Json {
    params["bindingId"] = json!("fb_widgets");
    let answer = served.call(owner, "triggers.get", params).await;
    result(&answer, &TRIGGERS_GET_RESULT_SCHEMA)["trigger"].clone()
}

async fn offered(served: &Served, token: &str) -> Vec<String> {
    let answer = rpc_as(&served.daemon, token, &hello(1)).await;
    let methods = answer["result"]["methods"].as_array().unwrap().iter();
    methods.map(|name| name.as_str().unwrap().to_owned()).collect()
}

#[test]
fn lists_every_binding_with_its_source_health_intake_counts_and_lane_counts() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let served = setup().await;
        let owner = served.preset("laptop", PresetName::Owner).await;
        let methods = offered(&served, &owner).await;
        for name in TRIGGERS_READ_METHODS {
            assert!(methods.iter().any(|offered| offered == name), "{name}");
        }

        let answer = served.call(&owner, "triggers.list", json!({})).await;
        let page = result(&answer, &TRIGGERS_LIST_RESULT_SCHEMA);
        assert_eq!(page.get("nextCursor"), None);
        // By binding id, whose place never moves; a client sorts by name to show them.
        assert_includes(
            &page["triggers"],
            json!([
                {
                    "bindingId": "fb_gadgets",
                    "state": "suspended",
                    "reason": "profile-changed",
                    "source": { "state": "unknown" },
                },
                {
                    "bindingId": "fb_widgets",
                    "repositoryId": 7001,
                    "state": "enabled",
                    "reviewers": [{ "id": 5001, "login": "reviewer-one" }],
                    "omittedReviewers": 0,
                    "source": {
                        "state": "saturated",
                        "reason": "scan-saturated",
                        "dropped": 3,
                        "saturatedPrs": 1,
                        "lastCompleteScanAt": AT,
                    },
                    "events": { "baseline": 10, "accepted": 4, "suppressed": 2, "superseded": 1, "tombstoned": 0 },
                    "lanes": { "idle": 1, "running": 1, "held": 1, "accumulating": 1, "uncertain": 1 },
                },
            ]),
        );
        // What a client raises attention for: nothing is held or uncertain under the suspended one.
        assert_eq!(page["triggers"][0]["lanes"], json!({}));
        served.daemon.close().await.unwrap();
    });
}

/// The chain from batch to run to effect.
#[test]
fn shows_one_bindings_lanes_batches_dispatch_receipts_and_effects() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let served = setup().await;
        let owner = served.preset("laptop", PresetName::Owner).await;
        let trigger = detail(&served, &owner, json!({})).await;
        assert_includes(
            &trigger,
            json!({
                "profileDigest": digest("d"),
                "protectedBranches": ["main", "release/*"],
                "limits": { "runsPerPr": 1, "runsPerRepository": 2, "batchesPerPrPerDay": 6, "rounds": 3 },
                "baseline": { "maxPrNumber": 40 },
                "omittedProtectedBranches": 0,
                "lanesTotal": 5,
            }),
        );
        assert_eq!(trigger.get("nextLaneCursor"), None);
        let lanes = &trigger["laneViews"];
        // By pull request number, highest first: a lane's place never moves.
        assert_eq!(each(lanes, "prNumber"), [45, 44, 43, 42, 41]);
        let (accumulating, held, running) = (&lanes[1], &lanes[2], &lanes[3]);
        assert_eq!(running["olderBatches"], json!(false));
        assert_includes(
            &running["batches"],
            json!([
                {
                    "sequence": 2,
                    "events": [{ "eventId": "fev_1", "kind": "review", "nativeId": 900_002 }],
                    "omittedEvents": 0,
                    "omittedEffects": 0,
                    "dispatch": { "operationId": "op-2", "admissionId": "adm-2", "runId": "run-2" },
                },
                { "sequence": 1, "dispatch": { "runId": "run-1" } },
            ]),
        );
        assert_includes(held, json!({ "state": "held", "reason": "protected-path" }));
        assert_eq!(held["batches"][0]["dispatch"], json!({ "createdAt": AT }));
        let effects = &held["batches"][0]["effects"];
        assert_includes(
            effects,
            json!([{ "kind": "push", "runId": "run-held", "ref": "refs/heads/feature/x" }, {}]),
        );
        let decided = json!({ "outcome": "held", "reason": "protected-path", "at": AT });
        assert_eq!(effects[0]["outcome"], decided);
        // An intent with no outcome yet is shown as exactly that: no outcome.
        assert_eq!(effects[1].get("outcome"), None);
        assert_includes(accumulating, json!({ "pending": 2, "pendingFirstAt": AT }));
        served.daemon.close().await.unwrap();
    });
}

#[test]
fn never_shows_a_secret_id_a_command_line_or_reviewer_text() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let served = setup().await;
        let owner = served.preset("laptop", PresetName::Owner).await;
        let list = served.call(&owner, "triggers.list", json!({})).await;
        let trigger = detail(&served, &owner, json!({})).await;
        assert_eq!(list["ok"], json!(true));
        let text = format!("{list}{trigger}");
        for word in NEVER_SHOWN {
            assert!(!text.contains(word), "{word}");
        }
        served.daemon.close().await.unwrap();
    });
}

/// Held and uncertain ones, say.
#[test]
fn pages_only_the_lanes_asked_for() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let served = setup().await;
        let owner = served.preset("laptop", PresetName::Owner).await;
        let states = ["held", "uncertain"];
        let first = detail(&served, &owner, json!({ "laneStates": states, "laneLimit": 1 })).await;
        assert_includes(
            &first,
            json!({
                "laneViews": [{ "prNumber": 45, "state": "uncertain" }],
                "lanesTotal": 2,
                "nextLaneCursor": 45,
                "lanes": { "idle": 1, "running": 1 },
            }),
        );
        let next = json!({ "laneStates": states, "laneCursor": first["nextLaneCursor"] });
        let rest = detail(&served, &owner, next).await;
        assert_includes(&rest, json!({ "laneViews": [{ "prNumber": 43, "state": "held" }] }));
        assert_eq!(rest.get("nextLaneCursor"), None);
        served.daemon.close().await.unwrap();
    });
}

#[test]
fn answers_an_unknown_binding_as_not_found() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let served = setup().await;
        let owner = served.preset("laptop", PresetName::Owner).await;
        let answer = served
            .call(&owner, "triggers.get", json!({ "bindingId": "fb_nope" }))
            .await;
        assert_includes(
            &answer,
            json!({ "ok": false, "error": { "code": "TRIGGER_NOT_FOUND", "details": { "bindingId": "fb_nope" } } }),
        );
        served.daemon.close().await.unwrap();
    });
}

/// The source is asked nothing but reads. It has no records to change: it only ever hands out copies.
#[test]
fn reads_only() {
    run(async {
        let fake = FakeTriggers::new(workspace_records());
        let clock = FakeClock::at(AT_MS);
        let model = TriggersModel::new(fake.clone(), Some(Rc::new(clock)));
        let widgets = TriggersGetParams::parse(&json!({ "bindingId": "fb_widgets" })).unwrap();
        let first = model.get(&widgets).await.unwrap();
        let everything = TriggersListParams::parse(&json!({})).unwrap();
        model.list(&everything).await.unwrap();
        assert_eq!(model.get(&widgets).await.unwrap(), first);
        let asked: HashSet<_> = fake.calls.borrow().iter().copied().collect();
        let reads = [
            "binding",
            "bindings",
            "lanes",
            "batches",
            "dispatch",
            "effects",
            "health",
            "eventCounts",
        ];
        assert_eq!(asked, HashSet::from(reads));
        // On the day the quota was counted, it shows; a lane counted another day shows zero.
        let batches_today = |pr_number| {
            let mut lanes = first.trigger.lane_views.iter();
            lanes.find(|lane| lane.pr_number == pr_number).unwrap().batches_today
        };
        assert_eq!(batches_today(44), 2);
        assert_eq!(batches_today(43), 0);
    });
}

#[test]
fn with_the_flag_off_or_without_a_source_the_methods_are_unknown() {
    run(async {
        let (plain, owner) = {
            let _flag = only_features(&["feedback-triggers"]);
            let plain = Served::over(TriggerSources::default()).await;
            let owner = plain.preset("laptop", PresetName::Owner).await;
            (plain, owner)
        };
        let answer = plain.call(&owner, "triggers.list", json!({})).await;
        assert_includes(&answer, json!({ "ok": false }));
        plain.daemon.close().await.unwrap();

        let _flag = only_features(&[]);
        let off = setup().await;
        let owner = off.preset("laptop", PresetName::Owner).await;
        assert!(!offered(&off, &owner).await.iter().any(|name| name == "triggers.list"));
        let answer = off.call(&owner, "triggers.list", json!({})).await;
        assert!(answer["error"]["code"].is_string(), "{answer}");
        off.daemon.close().await.unwrap();
    });
}

/// The bounded presets do not hold it.
#[test]
fn only_a_holder_of_triggers_read_may_call_the_reads() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let served = setup().await;
        let reader = served.issue("reader", &[Permission::TriggersRead]).await.token;
        let answer = served.call(&reader, "triggers.list", json!({})).await;
        assert_eq!(answer["ok"], json!(true), "{answer}");
        for (principal, preset) in [("ops", PresetName::Operator), ("viewer", PresetName::Viewer)] {
            let token = served.preset(principal, preset).await;
            let answer = served.call(&token, "triggers.list", json!({})).await;
            assert_includes(&answer, json!({ "ok": false, "error": { "code": "AUTH_FORBIDDEN" } }));
        }
        served.daemon.close().await.unwrap();
    });
}

/// A reader that does not know them grants neither.
#[test]
fn stores_the_grants_apart() {
    run(async {
        let owner = |principal: &str| IssueOptions {
            principal: principal.to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let store = CredentialStore::in_memory().unwrap();
        let grants = [Permission::TriggersRead, Permission::TriggersManage];
        {
            let _flag = only_features(&["feedback-triggers"]);
            let credential = store.issue(owner("laptop")).await.unwrap().credential;
            assert!(!credential.permissions.contains(&Permission::TriggersRead));
            assert_eq!(credential.trigger_permissions.as_deref(), Some(&grants[..]));
            let mut record = to_value(&credential);
            record["secretSha256"] = json!("0".repeat(64));
            let held = granted_permissions(&from_value::<CredentialRecord>(record.clone()).unwrap());
            assert!(grants.iter().all(|grant| held.contains(grant)), "{held:?}");
            // A release from before them strips the unknown key and parses the rest of the record.
            record.as_object_mut().unwrap().remove("triggerPermissions");
            let older = granted_permissions(&from_value::<CredentialRecord>(record).unwrap());
            assert!(!older.contains(&Permission::TriggersRead));
        }
        // With the flag off, the owner preset does not get them at all.
        let _flag = only_features(&[]);
        let off = store.issue(owner("laptop2")).await.unwrap().credential;
        assert_eq!(off.trigger_permissions, None);
        let mut record = to_value(&off);
        record["secretSha256"] = json!("0".repeat(64));
        let held = granted_permissions(&from_value::<CredentialRecord>(record).unwrap());
        assert!(!held.contains(&Permission::TriggersRead));
    });
}

#[test]
fn refuses_the_grants_to_a_restricted_scope() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let store = CredentialStore::in_memory().unwrap();
        let owned = IssueOptions {
            principal: "bot".to_owned(),
            permissions: Some(vec![Permission::TriggersRead]),
            scope: Some(ResourceScope {
                workflows: Grant::All,
                runs: RunScope::Owned,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        let refused = store.issue(owned).await.unwrap_err();
        assert!(refused.message().contains("whole workspace"), "{refused:?}");
    });
}

/// Ids only, and nobody else hears it.
#[test]
fn a_change_reaches_a_store_wide_subscriber_holding_triggers_read() {
    run(async {
        let _flag = only_features(&["feedback-triggers"]);
        let fake = FakeTriggers::new(workspace_records());
        let served = Served::over(TriggerSources {
            reads: Some(fake.clone()),
            ..TriggerSources::default()
        })
        .await;
        let listen = async |principal, preset| {
            let token = served.preset(principal, preset).await;
            let mut client = Client::open_as(&served.daemon, &token).await;
            client.subscribe(json!({})).await;
            client
        };
        let mut owner = listen("laptop", PresetName::Owner).await;
        let mut viewer = listen("viewer", PresetName::Viewer).await;
        let effect = TriggerChange {
            pr_number: Some(43),
            batch_id: Some(digest("3")),
            effect_id: Some("eff_push_1".to_owned()),
            ..TriggerChange::new("fb_widgets", TriggersChangedParamsKind::Effect, AT)
        };
        fake.listeners.emit(&effect);
        let mut heard = owner.wait_for("triggers.changed", 1).await.remove(0);
        let subscription = heard.as_object_mut().unwrap().remove("subscriptionId").unwrap();
        assert!(subscription.is_string());
        assert_eq!(
            heard,
            json!({
                "bindingId": "fb_widgets",
                "kind": "effect",
                "prNumber": 43,
                "batchId": digest("3"),
                "effectId": "eff_push_1",
                "at": AT,
            })
        );
        // The viewer's socket got nothing; one more frame to the owner proves the order held.
        fake.listeners.emit(&TriggerChange::new(
            "fb_widgets",
            TriggersChangedParamsKind::Binding,
            AT,
        ));
        owner.wait_for("triggers.changed", 2).await;
        let answer = viewer
            .call("hello", json!({ "client": "test/1", "protocol": PROTOCOL_VERSION }))
            .await;
        assert_eq!(answer["ok"], json!(true));
        assert_eq!(viewer.methods(), [""; 0]);
        served.daemon.close().await.unwrap();
        // The listeners end with their connections.
        assert!(fake.listeners.is_empty());
    });
}
