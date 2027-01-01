//! From packages/daemon/test/ui-views-1967.test.ts.
//!
//! A person's own agent-designed views over the daemon (#1967): the eight `ui.views.*` methods
//! and `ui.changed` through the real transports and guard, behind the incubating flag `agent-ui`.
//! Who owns a view is decided from the credential and nothing else. Synthetic credentials only.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::audit::AuditTransport;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::operations::{AuditKind, ResourceKind, operation};
use orrery_auth::principal::{
    Permission, PresetName, UI_OWNER_PERMISSIONS, UI_PERMISSIONS, UI_PROPOSER_PERMISSIONS, owner_preset_permissions,
};
use orrery_auth::{MethodContext, RequestMeta};
use orrery_base::{Clock, FakeClock, Json, LogLevel, json};
use orrery_core::ui_view::seal_ui_spec;
use orrery_js::date;
use orrery_js::json::{stringify, to_value};
use orrery_model::features::only_features;
use orrery_model::{
    MutationActor, UI_VIEW_LIMITS, UiViewAuthorPerson, UiViewEventInput, UiViewEventViewDeleted, UiViewEventViewRevised,
};
use orrery_protocol::generated::agent_ui::*;
use orrery_protocol::{DISCOVERY_ADDED_AFTER_2_36, NOTIFICATION_METHODS, UI_CHANGED, UI_CHANGED_PARAMS_SCHEMA};
use orrery_store::{
    InMemoryUiViewJournal, JsonlUiViewJournal, UI_VIEW_JOURNAL_DIR, UiViewAppendOptions, UiViewJournal,
    UiViewJournalOptions,
};
use orrery_testkit::{Lines, TempWorkspace, assert_includes, until};
use orrery_ui::caller::{UiAuthority, ui_caller};
use orrery_ui::view_service::{UiViewOwnerQuotas, UiViewSaveOptions, UiViewService, UiViewServiceOptions};
use pretty_assertions::assert_eq;

use crate::support::*;

/// A view's journal, as a path in the store.
pub fn journal_file(view_id: &str) -> String {
    format!("{UI_VIEW_JOURNAL_DIR}/{view_id}.jsonl")
}

fn dir(store: &TempWorkspace) -> Option<&str> {
    store.path().to_str()
}

fn on_disk(store: &TempWorkspace) -> SetupOptions<'_> {
    SetupOptions {
        store_dir: dir(store),
        ..SetupOptions::default()
    }
}

fn actor(principal_id: &str) -> MutationActor {
    as_person(principal_id).actor
}

fn save_params(params: Json) -> orrery_protocol::UiViewsSaveParams {
    crate::support::params(&UI_VIEWS_SAVE_PARAMS_SCHEMA, params)
}

/// `views.save(params, caller)`.
async fn save(
    views: &UiViewService,
    params: Json,
    caller: &orrery_ui::caller::UiCaller,
) -> orrery_base::Result<orrery_protocol::UiViewsSaveResult> {
    views
        .save(save_params(params), Some(caller), UiViewSaveOptions::default())
        .await
}

async fn list(views: &UiViewService, params: Json, principal_id: &str) -> Vec<orrery_protocol::UiViewSummary> {
    let params = crate::support::params(&UI_VIEWS_LIST_PARAMS_SCHEMA, params);
    views.list(params, Some(&actor(principal_id))).await.unwrap().views
}

macro_rules! read_as {
    ($schema:expr, $($params:tt)+) => {
        crate::support::params(&$schema, json!($($params)+))
    };
}

// describe("with the agent-ui flag off")

#[test]
fn lists_no_view_method_answers_none_and_makes_no_ui_views_directory() {
    without_the_flag(async {
        let store = TempWorkspace::new();
        let (daemon, tokens) = setup(on_disk(&store)).await;
        let methods = daemon.methods_of(&tokens.owner).await;
        for method in UI_METHODS {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
        }
        for method in UI_METHODS {
            let params = json!({ "viewId": NEVER_VIEW, "spec": example() });
            let answer = daemon.call(&tokens.owner, method, params).await;
            assert_eq!(answer["ok"], json!(false), "{method}");
        }
        // A credential that holds the grants by name meets methods that do not exist.
        let listed = daemon.call(&tokens.other, "ui.views.list", json!({})).await;
        assert_eq!(code(&listed), "PROTOCOL_METHOD");
        let saved = daemon
            .call(&tokens.other, "ui.views.save", json!({ "spec": example() }))
            .await;
        assert_eq!(code(&saved), "PROTOCOL_METHOD");
        assert_eq!(std::fs::read_dir(store.path()).unwrap().count(), 0);
        daemon.close().await;
    });
}

#[test]
fn issues_an_owner_credential_with_none_of_the_grants() {
    {
        let _off = only_features(&[]);
        for grant in UI_PERMISSIONS {
            assert!(!owner_preset_permissions().contains(grant), "{}", grant.as_str());
        }
    }
    let _on = only_features(&["agent-ui"]);
    for grant in UI_PERMISSIONS {
        assert!(owner_preset_permissions().contains(grant), "{}", grant.as_str());
    }
    for preset in [
        PresetName::Owner,
        PresetName::Operator,
        PresetName::Viewer,
        PresetName::Client,
    ] {
        for grant in UI_PERMISSIONS {
            assert!(!preset.permissions().contains(grant), "{preset:?} {}", grant.as_str());
        }
    }
}

// describe("with the flag on, before anything is saved")

#[test]
fn lists_the_methods_and_still_makes_no_ui_views_directory() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let (daemon, tokens) = setup(on_disk(&store)).await;
        let methods = daemon.methods_of(&tokens.owner).await;
        for method in UI_METHODS {
            assert!(methods.iter().any(|listed| listed == method), "{method}");
        }
        assert_eq!(daemon.list(&tokens.owner, json!({})).await, json!([]));
        assert!(!store.join(UI_VIEW_JOURNAL_DIR).exists());
        daemon.close().await;
    });
}

#[test]
fn keeps_no_views_on_a_daemon_that_does_not_authenticate_its_callers() {
    with_the_flag(async {
        let daemon = unauthenticated().await;
        let methods = methods_of(&daemon, None).await;
        // A view needs an owner, and nobody here is anybody: the service is not constructed.
        assert!(methods.iter().any(|listed| listed == "runs.list"));
        for method in UI_VIEW_READ_METHODS.iter().chain(UI_WRITE_METHODS) {
            assert!(!methods.iter().any(|listed| listed == method), "{method}");
        }
        daemon.close().await.unwrap();
    });
}

// describe("an owner's views")

#[test]
fn saves_a_spec_reads_it_back_revises_twice_activates_pins_renames_and_deletes_over_http() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let (daemon, tokens) = setup(on_disk(&store)).await;
        let owner = tokens.owner.as_str();
        let spec = example();

        let created = daemon.save(owner, json!({ "spec": spec, "note": "First cut." })).await;
        assert_includes(&created, json!({ "created": true, "revision": 1, "warnings": [] }));
        assert_includes(
            &created["view"],
            json!({
                "title": spec["title"],
                "status": "draft",
                "pinned": false,
                "currentRevision": 1,
                "latestRevision": 1,
                "seq": 0,
                "latest": { "author": { "kind": "person", "principal": "casey" } },
            }),
        );
        let view_id = created["view"]["id"].as_str().unwrap();
        assert!(
            orrery_js::regexp!(r"^view_[0-9A-HJKMNP-TV-Z]{26}$").test(view_id),
            "{view_id}"
        );
        // A draft says when it goes unless it is kept.
        let time = |name: &str| date::parse(created["view"][name].as_str().unwrap()).unwrap();
        assert_eq!(
            time("expiresAt") - time("updatedAt"),
            UI_VIEW_QUOTAS.draft_days * 24 * 60 * 60 * 1000
        );
        let file = journal_file(view_id);
        assert!(store.join(&file).exists());

        let first = daemon.get(owner, view_id, None).await;
        assert_eq!(first["revision"]["spec"], spec);
        assert_includes(
            &first["revision"],
            json!({ "number": 1, "note": "First cut.", "author": { "kind": "person" } }),
        );
        assert_eq!(first["revision"].get("issues"), None);
        assert_eq!(first["revision"]["digest"], json!(seal_ui_spec(&spec).unwrap().digest));
        assert_eq!(each(&first["history"], "number"), [&json!(1)]);

        let revise = |expected: i64, title: &str| json!({ "viewId": view_id, "expectedRevision": expected, "spec": titled(title) });
        let second = daemon.save(owner, revise(1, "Active work, v2")).await;
        let third = daemon.save(owner, revise(2, "Active work, v3")).await;
        assert_includes(&second, json!({ "created": false, "revision": 2 }));
        // A save never moves what the person sees, and never keeps a draft.
        assert_includes(
            &third["view"],
            json!({ "status": "draft", "currentRevision": 1, "latestRevision": 3, "seq": 2 }),
        );
        // The view keeps the title it was created with until its owner renames it.
        assert_eq!(third["view"]["title"], spec["title"]);
        assert_eq!(daemon.get(owner, view_id, None).await["revision"]["number"], json!(1));
        assert_eq!(
            daemon.get(owner, view_id, Some(3)).await["revision"]["spec"],
            titled("Active work, v3")
        );
        assert_eq!(
            each(&daemon.get(owner, view_id, None).await["history"], "number"),
            [&json!(1), &json!(2), &json!(3)]
        );

        // Activating the first revision changes no number and keeps the draft.
        let at = |revision: i64| json!({ "viewId": view_id, "revision": revision });
        let named = || json!({ "viewId": view_id });
        let kept = daemon.view(owner, "ui.views.activate", at(1)).await;
        assert_includes(
            &kept,
            json!({ "status": "kept", "currentRevision": 1, "latestRevision": 3 }),
        );
        assert_eq!(kept.get("expiresAt"), None);
        refused(&daemon.call(owner, "ui.views.activate", at(1)).await, "unchanged");
        let moved = daemon.view(owner, "ui.views.activate", at(3)).await;
        assert_eq!(moved["currentRevision"], json!(3));
        refused(
            &daemon.call(owner, "ui.views.activate", at(9)).await,
            "revision-missing",
        );
        refused(&daemon.call(owner, "ui.views.get", at(9)).await, "revision-missing");

        assert_eq!(daemon.view(owner, "ui.views.pin", named()).await["pinned"], json!(true));
        refused(&daemon.call(owner, "ui.views.pin", named()).await, "unchanged");
        assert_eq!(ids(&daemon.list(owner, json!({ "pinned": true })).await).len(), 1);
        assert_eq!(ids(&daemon.list(owner, json!({ "status": "draft" })).await).len(), 0);
        assert_eq!(
            daemon.view(owner, "ui.views.unpin", named()).await["pinned"],
            json!(false)
        );

        let rename = || json!({ "viewId": view_id, "title": "What is running" });
        let renamed = daemon.view(owner, "ui.views.rename", rename()).await;
        assert_eq!(renamed["title"], "What is running");
        refused(&daemon.call(owner, "ui.views.rename", rename()).await, "unchanged");

        assert!(store.read(&file).contains("What is running"));
        let deleted = daemon.good(owner, "ui.views.delete", named()).await;
        let deleted = read(&UI_VIEWS_DELETE_RESULT_SCHEMA, &deleted);
        assert_includes(
            &deleted,
            json!({ "viewId": view_id, "remains": ["backups", "exported-copies"] }),
        );
        assert!(deleted["purged"].as_i64().unwrap() > 0);
        assert_eq!(daemon.list(owner, json!({})).await, json!([]));
        // Deleted answers as never there, and its text is gone from the store.
        refused(&daemon.call(owner, "ui.views.get", named()).await, "missing");
        refused(&daemon.call(owner, "ui.views.delete", named()).await, "missing");
        let left = store.read(&file);
        for text in ["What is running", "Active work", "First cut.", "runs.list"] {
            assert!(!left.contains(text), "{text}");
        }
        daemon.close().await;
    });
}

#[test]
fn does_the_same_over_the_socket() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let mut socket = daemon.connect(&tokens.owner).await;
        let created = socket.request("ui.views.save", json!({ "spec": note() })).await;
        assert_eq!(created["ok"], json!(true), "{created:#}");
        let saved = read(&UI_VIEWS_SAVE_RESULT_SCHEMA, &created["result"]);
        let view_id = saved["view"]["id"].as_str().unwrap();
        for (expected, spec) in [(1, example()), (2, titled("Third"))] {
            let params = json!({ "viewId": view_id, "expectedRevision": expected, "spec": spec });
            assert_eq!(socket.request("ui.views.save", params).await["ok"], json!(true));
        }
        let got = socket.request("ui.views.get", json!({ "viewId": view_id })).await;
        let got = read(&UI_VIEWS_GET_RESULT_SCHEMA, &got["result"]);
        assert_eq!(got["revision"]["spec"], note());
        assert_includes(
            &got["view"],
            json!({ "currentRevision": 1, "latestRevision": 3, "status": "draft" }),
        );
        for (method, params) in [
            ("ui.views.activate", json!({ "viewId": view_id, "revision": 1 })),
            ("ui.views.pin", json!({ "viewId": view_id })),
            ("ui.views.rename", json!({ "viewId": view_id, "title": "Notes" })),
        ] {
            assert_eq!(socket.request(method, params).await["ok"], json!(true), "{method}");
        }
        let listed = socket.request("ui.views.list", json!({})).await;
        let listed = read(&UI_VIEWS_LIST_RESULT_SCHEMA, &listed["result"]);
        assert_includes(
            &listed["views"],
            json!([{ "id": view_id, "title": "Notes", "pinned": true, "status": "kept" }]),
        );
        assert_eq!(
            listed["quotas"],
            json!({ "views": 100, "drafts": 20, "revisions": 50, "draftDays": 14 })
        );
        let deleted = socket.request("ui.views.delete", json!({ "viewId": view_id })).await;
        assert_eq!(deleted["ok"], json!(true));
        let listed = socket.request("ui.views.list", json!({})).await;
        assert_eq!(
            read(&UI_VIEWS_LIST_RESULT_SCHEMA, &listed["result"])["views"],
            json!([])
        );
        daemon.close().await;
    });
}

#[test]
fn refuses_a_stale_expected_revision_and_says_where_the_view_is() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = tokens.owner.as_str();
        let view_id = daemon.saved(owner, example()).await;
        let revise = |expected: i64, title: &str| json!({ "viewId": view_id, "expectedRevision": expected, "spec": titled(title) });
        daemon.save(owner, revise(1, "Second")).await;
        for expected in [1, 3, 40] {
            let answer = daemon.call(owner, "ui.views.save", revise(expected, "Late")).await;
            let error = refused(&answer, "revision-stale");
            assert_includes(
                &error["details"],
                json!({ "viewId": view_id, "latestRevision": 2, "currentRevision": 1 }),
            );
        }
        assert_eq!(
            daemon.get(owner, &view_id, None).await["view"]["latestRevision"],
            json!(2)
        );
        // The same spec again is nothing to save.
        refused(
            &daemon.call(owner, "ui.views.save", revise(2, "Second")).await,
            "unchanged",
        );
        // A view and the revision it follows are named together or not at all.
        for params in [
            json!({ "viewId": view_id, "spec": example() }),
            json!({ "expectedRevision": 1, "spec": example() }),
        ] {
            assert_eq!(
                code(&daemon.call(owner, "ui.views.save", params).await),
                "PROTOCOL_MESSAGE"
            );
        }
        daemon.close().await;
    });
}

#[test]
fn refuses_a_spec_that_does_not_validate_with_the_validators_issues_and_writes_nothing() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let (daemon, tokens) = setup(on_disk(&store)).await;
        let owner = tokens.owner.as_str();
        let bad = with(
            &example(),
            json!({ "root": { "id": "root", "kind": "button", "onClick": "fetch('https://example.invalid')" } }),
        );
        let error = refused(
            &daemon.call(owner, "ui.views.save", json!({ "spec": bad })).await,
            "spec",
        );
        let codes = each(&error["details"]["issues"], "code");
        assert!(codes.contains(&&json!("unknown-kind")), "{codes:?}");
        assert!(error["message"].as_str().unwrap().contains("does not validate"));
        assert_eq!(daemon.list(owner, json!({})).await, json!([]));
        assert!(!store.join(UI_VIEW_JOURNAL_DIR).exists());

        let view_id = daemon.saved(owner, example()).await;
        let file = journal_file(&view_id);
        let before = store.read(&file);
        for spec in [
            bad,
            Json::Null,
            json!("{}"),
            titled(&"x".repeat(81)),
            with(&example(), json!({ "style": "color:red" })),
        ] {
            let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": spec });
            refused(&daemon.call(owner, "ui.views.save", params).await, "spec");
        }
        assert_eq!(store.read(&file), before);
        assert_eq!(
            daemon.get(owner, &view_id, None).await["view"]["latestRevision"],
            json!(1)
        );
        // A title or a note that breaks the text rules never reaches the journal either.
        for title in ["", " padded ", "two\nlines", "bidi \u{202e} override", &"x".repeat(81)] {
            let params = json!({ "viewId": view_id, "title": title });
            assert_eq!(
                code(&daemon.call(owner, "ui.views.rename", params).await),
                "PROTOCOL_MESSAGE",
                "{title:?}"
            );
        }
        let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": note(), "note": "a\u{200b}b" });
        assert_eq!(
            code(&daemon.call(owner, "ui.views.save", params).await),
            "PROTOCOL_MESSAGE"
        );
        assert_eq!(store.read(&file), before);
        daemon.close().await;
    });
}

#[test]
fn records_a_save_as_the_persons_only_with_owner_authority_and_nothing_in_the_request_says_otherwise() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, proposer) = (tokens.owner.as_str(), tokens.proposer.as_str());
        // The person's own view, kept, then a proposal from their agent's credential.
        let view_id = daemon.saved(owner, example()).await;
        daemon
            .good(owner, "ui.views.activate", json!({ "viewId": view_id, "revision": 1 }))
            .await;
        let params = json!({
            "viewId": view_id,
            "expectedRevision": 1,
            "spec": titled("Proposed"),
            "note": "Adds a column.",
        });
        let proposed = daemon.save(proposer, params).await;
        assert_includes(
            &proposed["view"],
            json!({ "status": "kept", "currentRevision": 1, "latestRevision": 2 }),
        );
        // The author is what the daemon verified: the grants and the credential the call came through.
        assert_eq!(
            proposed["view"]["latest"]["author"],
            json!({
                "kind": "agent",
                "principal": "casey",
                "credentialId": credential_of(proposer),
                // From 2.144 the route the daemon verified is recorded too (#1973).
                "via": { "route": "credential" },
            })
        );
        let current = daemon.get(owner, &view_id, None).await;
        assert_includes(
            &current["revision"],
            json!({
                "number": 1,
                "author": { "kind": "person", "principal": "casey", "credentialId": credential_of(owner) },
            }),
        );
        assert_includes(
            &current["history"][1],
            json!({ "number": 2, "author": { "kind": "agent" }, "note": "Adds a column." }),
        );

        // A view a proposer created is a draft of the person's, and stays one until they keep it.
        let draft = daemon.save(proposer, json!({ "spec": note() })).await;
        assert_includes(&draft["view"], json!({ "status": "draft", "currentRevision": 1 }));
        assert_includes(
            &draft["view"]["latest"]["author"],
            json!({ "kind": "agent", "principal": "casey" }),
        );
        let drafts = daemon.list(owner, json!({ "status": "draft" })).await;
        assert_eq!(each(&drafts, "id"), [&draft["view"]["id"]]);

        // No field names an author, a surface, a route or an authority: the params refuse each, for
        // the proposer and for the owner alike, and nothing is written.
        for extra in [
            json!({ "surface": "tool" }),
            json!({ "surface": "person" }),
            json!({ "author": { "kind": "person", "principal": "casey" } }),
            json!({ "authority": "owner" }),
            json!({ "via": { "route": "coordinator", "threadId": "thr_1" } }),
            json!({ "credentialId": credential_of(owner) }),
            json!({ "owner": "robin" }),
        ] {
            let claimed = with(&json!({ "spec": note() }), extra.clone());
            assert!(!UI_VIEWS_SAVE_PARAMS_SCHEMA.accepts(&claimed), "{extra}");
            for token in [proposer, owner] {
                let params = with(&json!({ "spec": titled("Claimed") }), extra.clone());
                let answer = daemon.call(token, "ui.views.save", params).await;
                assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{extra}");
            }
        }
        let all = daemon.list(owner, json!({})).await;
        assert!(!each(&all, "title").contains(&&json!("Claimed")));
        // The owner's own save after an agent's is the person's again.
        let params = json!({ "viewId": view_id, "expectedRevision": 2, "spec": titled("Mine") });
        let mine = daemon.save(owner, params).await;
        assert_includes(
            &mine["view"]["latest"]["author"],
            json!({ "kind": "person", "credentialId": credential_of(owner) }),
        );
        daemon.close().await;
    });
}

#[test]
fn refuses_a_proposer_every_decision_at_the_guard_it_can_save_and_can_keep_nothing() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, proposer) = (tokens.owner.as_str(), tokens.proposer.as_str());
        // What a proposer is told it may call: the reads and the save, and not one decision.
        let methods = daemon.methods_of(proposer).await;
        let lists = |method: &str| methods.iter().any(|listed| listed == method);
        for method in granted("ui.read").iter().chain(UI_PROPOSE_METHODS) {
            assert!(lists(method), "{method}");
        }
        for method in UI_MANAGE_METHODS.iter().chain(&granted("ui.data.read")) {
            assert!(!lists(method), "{method}");
        }

        let view_id = daemon.saved(owner, example()).await;
        daemon
            .good(owner, "ui.views.activate", json!({ "viewId": view_id, "revision": 1 }))
            .await;
        let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": titled("Proposed") });
        daemon.save(proposer, params).await;
        let own = daemon.saved(proposer, note()).await;
        let before = daemon.get(owner, &view_id, None).await;

        // Its own proposal, the person's view, its own draft, a view that never existed: one answer.
        let decisions = [
            ("ui.views.activate", json!({ "revision": 2 })),
            ("ui.views.pin", json!({})),
            ("ui.views.unpin", json!({})),
            ("ui.views.rename", json!({ "title": "Mine now" })),
            ("ui.views.delete", json!({})),
        ];
        // Every decision about a view; a person's comments are tested with the feedback methods.
        assert_eq!(
            decisions.each_ref().map(|(method, _)| *method).to_vec(),
            UI_MANAGE_METHODS
                .iter()
                .copied()
                .filter(|method| method.starts_with("ui.views."))
                .collect::<Vec<_>>()
        );
        for (method, params) in decisions {
            for id in [view_id.as_str(), own.as_str(), NEVER_VIEW] {
                let from = daemon.audit.records.borrow().len();
                let answer = daemon
                    .call(proposer, method, with(&json!({ "viewId": id }), params.clone()))
                    .await;
                assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{method} {id}");
                assert!(!stringify(&answer["error"]).contains(id));
                let since = records(&daemon.audit, from);
                let denial = since.iter().find(|record| record["event"] == "authz.denied").unwrap();
                assert_includes(
                    denial,
                    json!({
                        "operation": method,
                        "outcome": "denied",
                        "reason": "missing-permission:ui.manage",
                        "actor": { "principal": "casey", "credential": credential_of(proposer) },
                    }),
                );
            }
        }
        // Nothing moved: the person still sees revision 1, unpinned, under its own title.
        let after = daemon.get(owner, &view_id, None).await;
        assert_eq!(after["view"], before["view"]);
        assert_includes(
            &after["view"],
            json!({ "currentRevision": 1, "latestRevision": 2, "pinned": false, "title": example()["title"] }),
        );
        assert_includes(
            &daemon.get(owner, &own, None).await["view"],
            json!({ "status": "draft", "pinned": false }),
        );

        // The grants are the table the guard reads, and a proposer's are the two the protocol names.
        assert_eq!(names(UI_PROPOSER_PERMISSIONS), UI_PROPOSER_GRANTS);
        assert_eq!(names(UI_OWNER_PERMISSIONS), ["ui.manage", "ui.data.read"]);
        for (grant, methods) in method_grants() {
            for method in methods {
                let needs = operation(method).unwrap().permission.unwrap();
                assert_eq!(needs.as_str(), grant, "{method}");
            }
        }
        daemon.close().await;
    });
}

#[test]
fn refuses_again_in_the_service_no_decision_is_written_without_owner_authority_whatever_the_grants() {
    orrery_testkit::local(async {
        let journal = memory_journal();
        let views = service_over(&journal);
        let created = save(&views, json!({ "spec": example() }), &as_person("casey")).await;
        let view_id = created.unwrap().view.id;
        let proposer = as_proposer("casey");
        let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": titled("Proposed") });
        save(&views, params, &proposer).await.unwrap();
        let get = || async {
            let params = read_as!(UI_VIEWS_GET_PARAMS_SCHEMA, { "viewId": view_id });
            views.get(params, Some(&actor("casey"))).await.unwrap().view
        };
        let seq = get().await.seq;
        let who = Some(&proposer);
        let forbidden = |result| rejects(result, "AUTH_FORBIDDEN", json!({}));
        let activate = read_as!(UI_VIEWS_ACTIVATE_PARAMS_SCHEMA, { "viewId": view_id, "revision": 2 });
        forbidden(views.activate(activate, who).await);
        let pin = || read_as!(UI_VIEWS_PIN_PARAMS_SCHEMA, { "viewId": view_id });
        forbidden(views.pin(pin(), who).await);
        forbidden(views.unpin(pin(), who).await);
        let rename = read_as!(UI_VIEWS_RENAME_PARAMS_SCHEMA, { "viewId": view_id, "title": "Mine now" });
        forbidden(views.rename(rename, who).await);
        let delete = read_as!(UI_VIEWS_DELETE_PARAMS_SCHEMA, { "viewId": view_id });
        rejects(views.delete(delete, who).await, "AUTH_FORBIDDEN", json!({}));
        assert_includes(&get().await, json!({ "seq": seq, "currentRevision": 1 }));
        let events = to_value(&journal.read(&view_id).await.unwrap());
        let kinds: Vec<&Json> = each(&events, "author").iter().map(|author| &author["kind"]).collect();
        assert_eq!(kinds, [&json!("person"), &json!("agent")]);

        // The caller is read from the guard's binding. The coordinator's gateway is never the person,
        // even for a principal that holds every grant; a person's own transport with `ui.manage` is.
        let bound = |permissions: &[Permission], transport| {
            bound_caller(
                principal("casey", "cred_owner001", permissions),
                RequestMeta::of(transport),
            )
        };
        let person = bound(UI_PERMISSIONS, AuditTransport::Http);
        assert_eq!(
            to_value(&person.actor),
            json!({ "principalId": "casey", "credentialId": "cred_owner001" })
        );
        assert_eq!((person.authority, person.via), (UiAuthority::Owner, None));
        assert_eq!(
            bound(UI_PERMISSIONS, AuditTransport::Socket).authority,
            UiAuthority::Owner
        );
        assert_eq!(
            bound(UI_PERMISSIONS, AuditTransport::Coordinator).authority,
            UiAuthority::Proposer
        );
        assert_eq!(
            bound(UI_PROPOSER_PERMISSIONS, AuditTransport::Http).authority,
            UiAuthority::Proposer
        );
        // An invocation the guard never bound is nobody.
        rejects(ui_caller(&MethodContext::default()), "AUTH_REQUIRED", json!({}));
    });
}

#[test]
fn answers_a_stored_spec_this_daemon_no_longer_accepts_with_its_issues() {
    orrery_testkit::local(async {
        let journal = memory_journal();
        let views = service_over(&journal);
        let created = save(&views, json!({ "spec": example() }), &as_person("casey")).await;
        let view_id = created.unwrap().view.id;
        // A revision as a build with a newer catalog would have written it: sealed, not valid here.
        let newer = with(
            &example(),
            json!({ "root": { "id": "root", "kind": "heatmap", "data": "runs" } }),
        );
        let sealed = seal_ui_spec(&newer).unwrap();
        let author = UiViewAuthorPerson {
            principal: "casey".to_owned(),
            credential_id: None,
        };
        let revised = UiViewEventViewRevised {
            number: 2,
            spec: sealed.spec,
            digest: sealed.digest,
            note: None,
            addresses: None,
        };
        let input = UiViewEventInput::new(author, revised);
        journal
            .append(&view_id, input, UiViewAppendOptions::default())
            .await
            .unwrap();
        let reopened = service_over(&journal);
        let casey = actor("casey");
        let get = |params: Json| {
            let params = crate::support::params(&UI_VIEWS_GET_PARAMS_SCHEMA, params);
            let (reopened, casey) = (reopened.clone(), casey.clone());
            async move {
                let got = reopened.get(params, Some(&casey)).await.unwrap();
                read(&UI_VIEWS_GET_RESULT_SCHEMA, &to_value(&got))
            }
        };
        let got = get(json!({ "viewId": view_id, "revision": 2 })).await;
        assert_eq!(got["revision"]["spec"], newer);
        let codes = each(&got["revision"]["issues"], "code");
        assert!(codes.contains(&&json!("unknown-kind")), "{codes:?}");
        let got = get(json!({ "viewId": view_id })).await;
        assert_eq!(got["revision"].get("issues"), None);

        // What acts on a spec as the caller is handed one only when it validates here, and only theirs.
        let usable = reopened.validated(&view_id, 1, Some(&casey)).await.unwrap();
        assert_eq!((usable.view_id.as_str(), usable.revision), (view_id.as_str(), 1));
        assert_eq!(usable.digest, seal_ui_spec(&example()).unwrap().digest);
        assert_eq!(to_value(&usable.spec), example());
        rejects(
            reopened.validated(&view_id, 2, Some(&casey)).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "spec" }),
        );
        rejects(
            reopened.validated(&view_id, 3, Some(&casey)).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "revision-missing" }),
        );
        rejects(
            reopened.validated(&view_id, 1, Some(&actor("robin"))).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "missing", "viewId": view_id }),
        );
        rejects(reopened.validated(&view_id, 1, None).await, "NOT_SUPPORTED", json!({}));
    });
}

// describe("ownership")

#[test]
fn is_the_credentials_principal_a_second_person_cannot_list_read_change_or_detect_a_view() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, other) = (tokens.owner.as_str(), tokens.other.as_str());
        let view_id = daemon.saved(owner, example()).await;

        assert_eq!(daemon.list(other, json!({})).await, json!([]));
        for (method, params) in [
            ("ui.views.get", json!({})),
            ("ui.views.get", json!({ "revision": 1 })),
            ("ui.views.save", json!({ "expectedRevision": 1, "spec": note() })),
            ("ui.views.save", json!({ "expectedRevision": 7, "spec": note() })),
            ("ui.views.activate", json!({ "revision": 1 })),
            ("ui.views.pin", json!({})),
            ("ui.views.unpin", json!({})),
            ("ui.views.rename", json!({ "title": "Mine now" })),
            ("ui.views.delete", json!({})),
        ] {
            let on = |id: &str| with(&json!({ "viewId": id }), params.clone());
            let theirs = daemon.call(other, method, on(&view_id)).await;
            let nobodys = daemon.call(other, method, on(NEVER_VIEW)).await;
            let error = refused(&theirs, "missing");
            // The same answer as for a view that never existed, apart from the id the caller sent.
            assert_eq!(
                stringify(&error).replace(&view_id, NEVER_VIEW),
                stringify(&nobodys["error"]),
                "{method}"
            );
            assert_eq!(error["details"], json!({ "reason": "missing", "viewId": view_id }));
        }
        // Nothing the second person tried changed it.
        assert_includes(
            &daemon.get(owner, &view_id, None).await["view"],
            json!({
                "title": example()["title"],
                "status": "draft",
                "pinned": false,
                "latestRevision": 1,
                "seq": 0,
            }),
        );

        // Their own view is theirs alone, and the first person cannot see it either.
        let theirs = daemon.save(other, json!({ "spec": note() })).await;
        assert_eq!(
            theirs["view"]["latest"]["author"],
            json!({ "kind": "person", "principal": "robin", "credentialId": credential_of(other) })
        );
        assert_eq!(
            each(&daemon.list(other, json!({})).await, "id"),
            [&theirs["view"]["id"]]
        );
        assert_eq!(ids(&daemon.list(owner, json!({})).await), [view_id]);
        let params = json!({ "viewId": theirs["view"]["id"] });
        refused(&daemon.call(owner, "ui.views.get", params).await, "missing");
        daemon.close().await;
    });
}

#[test]
fn takes_no_owner_from_the_params_of_any_method() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        for method in UI_VIEW_READ_METHODS.iter().chain(UI_WRITE_METHODS) {
            for extra in [
                json!({ "owner": "robin" }),
                json!({ "principal": "robin" }),
                json!({ "principalId": "robin" }),
            ] {
                let params = with(&json!({ "spec": note() }), extra);
                let answer = daemon.call(&tokens.owner, method, params).await;
                assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{method}");
            }
        }
        daemon.close().await;
    });
}

#[test]
fn refuses_every_write_without_its_grant_audits_each_denial_and_lets_ui_read_read() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let reader = tokens.reader.as_str();
        let view_id = daemon.saved(&tokens.owner, example()).await;
        let methods = daemon.methods_of(reader).await;
        let lists = |method: &str| methods.iter().any(|listed| listed == method);
        for method in granted("ui.read") {
            assert!(lists(method), "{method}");
        }
        for method in UI_WRITE_METHODS.iter().chain(&granted("ui.data.read")) {
            assert!(!lists(method), "{method}");
        }
        assert_eq!(daemon.list(reader, json!({})).await, json!([]));

        for method in UI_WRITE_METHODS {
            let before = daemon.audit.records.borrow().len();
            let params = json!({ "viewId": view_id, "revision": 1, "title": "x", "spec": note() });
            let answer = daemon.call(reader, method, params).await;
            assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{method}");
            let since = records(&daemon.audit, before);
            let denial = since.iter().find(|record| record["event"] == "authz.denied").unwrap();
            let needs = if *method == "ui.views.save" {
                "ui.propose"
            } else {
                "ui.manage"
            };
            assert_includes(
                denial,
                json!({
                    "operation": method,
                    "outcome": "denied",
                    "reason": format!("missing-permission:{needs}"),
                    "actor": { "principal": "reader" },
                }),
            );
        }
        // No bounded preset reaches a view at all.
        for token in [&tokens.viewer, &tokens.client] {
            for method in UI_VIEW_READ_METHODS.iter().chain(UI_WRITE_METHODS) {
                let answer = daemon.call(token, method, json!({ "viewId": view_id })).await;
                assert_eq!(code(&answer), "AUTH_FORBIDDEN", "{method}");
            }
        }
        daemon.close().await;
    });
}

#[test]
fn audits_every_write_as_a_mutation_naming_the_view_and_never_its_content() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let owner = tokens.owner.as_str();
        let created = daemon
            .save(owner, json!({ "spec": example(), "note": "A private note." }))
            .await;
        let view_id = created["view"]["id"].as_str().unwrap();
        let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": titled("Second") });
        daemon.save(owner, params).await;
        for (method, more) in [
            ("ui.views.activate", json!({ "revision": 2 })),
            ("ui.views.pin", json!({})),
            ("ui.views.unpin", json!({})),
            ("ui.views.rename", json!({ "title": "Renamed" })),
            ("ui.views.delete", json!({})),
        ] {
            daemon
                .good(owner, method, with(&json!({ "viewId": view_id }), more))
                .await;
        }
        let all = records(&daemon.audit, 0);
        let operations: Vec<&Json> = all.iter().filter(|record| record["event"] == "operation").collect();
        let called: Vec<&str> = operations
            .iter()
            .map(|record| record["operation"].as_str().unwrap())
            .collect();
        assert_eq!(
            called,
            [
                "ui.views.save",
                "ui.views.save",
                "ui.views.activate",
                "ui.views.pin",
                "ui.views.unpin",
                "ui.views.rename",
                "ui.views.delete",
            ]
        );
        for record in &operations[1..] {
            assert_includes(&record["target"], json!({ "viewId": view_id }));
        }
        let log = stringify(&all);
        for text in ["A private note.", "Renamed", "Second", "runs.list"] {
            assert!(!log.contains(text), "{text}");
        }
        for (methods, permission, audit) in [
            (UI_PROPOSE_METHODS, Permission::UiPropose, Some(AuditKind::Mutation)),
            (UI_MANAGE_METHODS, Permission::UiManage, Some(AuditKind::Mutation)),
            (UI_VIEW_READ_METHODS, Permission::UiRead, None),
        ] {
            for method in methods {
                assert_operation(method, permission, audit);
            }
        }
        for method in UI_METHODS {
            assert!(DISCOVERY_ADDED_AFTER_2_36.contains(method), "{method}");
        }
        daemon.close().await;
    });
}

/// `expect(OPERATIONS[method]).toEqual({ permission, resource: "none", audit })`.
#[track_caller]
pub fn assert_operation(method: &str, permission: Permission, audit: Option<AuditKind>) {
    let spec = operation(method).unwrap();
    assert_eq!(spec.permission, Some(permission), "{method}");
    assert_eq!(spec.resource, ResourceKind::Nothing, "{method}");
    assert_eq!(spec.audit, audit, "{method}");
    assert_eq!(spec.additional_permissions, [], "{method}");
    assert_eq!(
        (spec.param, spec.reserved, spec.mobile),
        (None, false, None),
        "{method}"
    );
}

// describe("a restart")

#[test]
fn keeps_the_views_their_current_revision_and_their_pins() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let options = || SetupOptions {
            credentials: Some(credentials.clone()),
            ..on_disk(&store)
        };
        let (first, tokens) = setup(options()).await;
        let owner = tokens.owner.as_str();
        let pinned = first.saved(owner, example()).await;
        for (expected, title) in [(1, "Second"), (2, "Third")] {
            let params = json!({ "viewId": pinned, "expectedRevision": expected, "spec": titled(title) });
            first.save(owner, params).await;
        }
        first
            .good(owner, "ui.views.activate", json!({ "viewId": pinned, "revision": 2 }))
            .await;
        first.good(owner, "ui.views.pin", json!({ "viewId": pinned })).await;
        let draft = first.saved(&tokens.proposer, note()).await;
        let gone = first.saved(owner, titled("Gone")).await;
        first.good(owner, "ui.views.delete", json!({ "viewId": gone })).await;
        let theirs = first.saved(&tokens.other, note()).await;
        let before = first.list(owner, json!({})).await;
        first.close().await;

        let (second, _) = setup(options()).await;
        let after = second.list(owner, json!({})).await;
        assert_eq!(after, before);
        let by_id = |id: &str| after.as_array().unwrap().iter().find(|view| view["id"] == id);
        assert_includes(
            by_id(&pinned).unwrap(),
            json!({ "status": "kept", "pinned": true, "currentRevision": 2, "latestRevision": 3 }),
        );
        assert_includes(
            by_id(&draft).unwrap(),
            json!({ "status": "draft", "latest": { "author": { "kind": "agent" } } }),
        );
        assert_eq!(by_id(&gone), None);
        assert_eq!(by_id(&theirs), None);
        assert_eq!(
            second.get(owner, &pinned, None).await["revision"]["spec"],
            titled("Second")
        );
        assert_eq!(ids(&second.list(&tokens.other, json!({})).await), [theirs]);
        // And the journal goes on from where it was.
        let params = json!({ "viewId": pinned, "expectedRevision": 3, "spec": titled("Fourth") });
        let next = second.save(owner, params).await;
        assert_includes(&next["view"], json!({ "currentRevision": 2, "latestRevision": 4 }));
        second.close().await;
    });
}

#[test]
fn is_read_and_never_written_by_a_read_only_daemon_over_the_same_store() {
    with_the_flag(async {
        let store = TempWorkspace::new();
        let credentials = Rc::new(CredentialStore::in_memory().unwrap());
        let options = |read_only| SetupOptions {
            read_only,
            credentials: Some(credentials.clone()),
            ..on_disk(&store)
        };
        let (writer, tokens) = setup(options(false)).await;
        let owner = tokens.owner.as_str();
        let view_id = writer.saved(owner, example()).await;
        let (reader, _) = setup(options(true)).await;
        let methods = reader.methods_of(owner).await;
        let lists = |method: &str| methods.iter().any(|listed| listed == method);
        for method in UI_READ_METHODS {
            assert!(lists(method), "{method}");
        }
        for method in UI_WRITE_METHODS {
            assert!(!lists(method), "{method}");
        }
        assert_eq!(ids(&reader.list(owner, json!({})).await), [view_id.as_str()]);
        assert_eq!(reader.get(owner, &view_id, None).await["revision"]["spec"], example());
        let file = journal_file(&view_id);
        let before = store.read(&file);
        for method in UI_WRITE_METHODS {
            let params = json!({ "viewId": view_id, "revision": 1, "title": "x", "spec": note() });
            let answer = reader.call(owner, method, params).await;
            assert_eq!(code(&answer), "PROTOCOL_METHOD", "{method}");
        }
        assert_eq!(store.read(&file), before);
        reader.close().await;
        writer.close().await;
    });
}

// describe("ui.changed")

#[test]
fn reaches_the_owners_subscription_and_nobody_elses_naming_the_view_and_its_sequence_only() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let token = tokens.owner.as_str();
        let owner = daemon.subscribe(token, json!({})).await;
        let other = daemon.subscribe(&tokens.other, json!({})).await;
        let reader = daemon.subscribe(&tokens.reader, json!({})).await;
        let viewer = daemon.subscribe(&tokens.viewer, json!({})).await;

        let created = daemon
            .save(token, json!({ "spec": example(), "note": "A private note." }))
            .await;
        let view_id = &created["view"]["id"];
        // The save's `ui.changed`.
        until(|| owner.changed().len() == 1).await;
        let params = json!({ "viewId": view_id, "expectedRevision": 1, "spec": titled("Second") });
        daemon.save(&tokens.proposer, params).await;
        for (method, more) in [
            ("ui.views.activate", json!({ "revision": 2 })),
            ("ui.views.pin", json!({})),
            ("ui.views.rename", json!({ "title": "Renamed" })),
            ("ui.views.delete", json!({})),
        ] {
            daemon
                .good(token, method, with(&json!({ "viewId": view_id }), more))
                .await;
        }
        // One `ui.changed` for each change.
        until(|| owner.changed().len() == 6).await;

        let changed = to_value(&owner.changed());
        assert_eq!(to_value(&each(&changed, "seq")), json!([0, 1, 2, 3, 4, 5]));
        for params in owner.changed() {
            assert_includes(&read(&UI_CHANGED_PARAMS_SCHEMA, &params), json!({ "viewId": view_id }));
            // The view, where its journal is and when: no title, spec, note, owner or author.
            assert_changed_fields(&params);
            let id = params["subscriptionId"].as_str().unwrap();
            assert!(orrery_js::regexp!(r"^sub-\d+$").test(id), "{id}");
        }
        // The summary's `seq` is what the frame names.
        assert_eq!(created["view"]["seq"], owner.changed()[0]["seq"]);

        // The second person's own change reaches them and not the first.
        let theirs = daemon.save(&tokens.other, json!({ "spec": note() })).await;
        until(|| other.changed().len() == 1).await;
        assert_includes(&other.changed()[0], json!({ "viewId": theirs["view"]["id"], "seq": 0 }));
        quiet().await;
        assert_eq!(owner.changed().len(), 6);
        assert_eq!(other.changed().len(), 1);
        // Holding ui.read is not owning the view; holding neither is nothing at all.
        assert_eq!(reader.changed(), [] as [Json; 0]);
        assert_eq!(viewer.changed(), [] as [Json; 0]);
        daemon.close().await;
    });
}

#[track_caller]
pub fn assert_changed_fields(params: &Json) {
    let mut fields: Vec<&str> = params.as_object().unwrap().keys().map(String::as_str).collect();
    fields.sort();
    assert_eq!(fields, ["at", "seq", "subscriptionId", "viewId"]);
}

#[test]
fn is_store_wide_only_and_can_be_asked_for_by_name() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        assert!(NOTIFICATION_METHODS.contains(&UI_CHANGED));
        let named = daemon
            .subscribe(&tokens.owner, json!({ "methods": [UI_CHANGED] }))
            .await;
        let silent = daemon
            .subscribe(&tokens.owner, json!({ "methods": ["run.changed"] }))
            .await;
        daemon.save(&tokens.owner, json!({ "spec": example() })).await;
        // `ui.changed` by name.
        until(|| named.changed().len() == 1).await;
        quiet().await;
        assert_eq!(silent.changed(), [] as [Json; 0]);
        assert_eq!(named.others(), [] as [String; 0]);
        daemon.close().await;
    });
}

// describe("quotas and drafts")

fn numbered(n: i64) -> Json {
    titled(&format!("View {n} of many"))
}

#[test]
fn holds_an_owner_to_the_views_and_drafts_a_person_keeps_each_owner_apart() {
    orrery_testkit::local(async {
        let views = UiViewService::new(UiViewServiceOptions {
            quotas: UiViewOwnerQuotas {
                views: 4,
                drafts: 2,
                ..UiViewOwnerQuotas::default()
            },
            ..UiViewServiceOptions::new(memory_journal())
        });
        let (person, other_person) = (as_person("casey"), as_person("robin"));
        let new = |n: i64| save(&views, json!({ "spec": numbered(n) }), &person);
        let pin = |id: String| views.pin(read_as!(UI_VIEWS_PIN_PARAMS_SCHEMA, { "viewId": id }), Some(&person));
        let first = new(1).await.unwrap().view.id;
        let second = new(2).await.unwrap().view.id;
        rejects(
            new(3).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "quota", "quota": "drafts", "limit": 2 }),
        );
        // Another owner's drafts are not counted against this one, nor this one's against them.
        for n in [1, 2] {
            save(&views, json!({ "spec": numbered(n) }), &other_person)
                .await
                .unwrap();
        }
        // Keeping a draft makes room for another.
        pin(first.clone()).await.unwrap();
        let activate = read_as!(UI_VIEWS_ACTIVATE_PARAMS_SCHEMA, { "viewId": second, "revision": 1 });
        views.activate(activate, Some(&person)).await.unwrap();
        new(3).await.unwrap();
        new(4).await.unwrap();
        rejects(
            new(5).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "quota", "quota": "views", "limit": 4 }),
        );
        // A revision of a view the owner already has is not a new view.
        let params = json!({ "viewId": first, "expectedRevision": 1, "spec": numbered(9) });
        save(&views, params, &person).await.unwrap();
        let delete = read_as!(UI_VIEWS_DELETE_PARAMS_SCHEMA, { "viewId": first });
        views.delete(delete, Some(&person)).await.unwrap();
        // Room for one more view, and still two drafts: the drafts bound answers first.
        rejects(
            new(5).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "quota", "quota": "drafts" }),
        );
        let drafts = list(&views, json!({ "status": "draft" }), "casey").await;
        pin(drafts[0].id.clone()).await.unwrap();
        new(5).await.unwrap();
        assert_eq!(list(&views, json!({}), "casey").await.len(), 4);
        assert_eq!(list(&views, json!({}), "robin").await.len(), 2);
        let quotas = UI_VIEW_QUOTAS;
        assert_eq!(
            (quotas.views, quotas.drafts, quotas.revisions, quotas.draft_days),
            (100, 20, 50, 14)
        );
    });
}

#[test]
fn keeps_the_newest_revisions_of_a_view_with_the_current_one_and_empties_the_rest() {
    orrery_testkit::local(async {
        let journal = memory_journal();
        let views = service_over(&journal);
        let created = save(&views, json!({ "spec": numbered(1) }), &as_person("casey")).await;
        let view_id = created.unwrap().view.id;
        let total = UI_VIEW_LIMITS.revisions + 3;
        for n in 2..=total {
            let params = json!({ "viewId": view_id, "expectedRevision": n - 1, "spec": numbered(n) });
            save(&views, params, &as_proposer("casey")).await.unwrap();
        }
        let casey = actor("casey");
        let got = views
            .get(
                read_as!(UI_VIEWS_GET_PARAMS_SCHEMA, { "viewId": view_id }),
                Some(&casey),
            )
            .await
            .unwrap();
        assert_includes(&got.view, json!({ "currentRevision": 1, "latestRevision": total }));
        assert_eq!(got.history.len() as i64, UI_VIEW_LIMITS.revisions);
        // Revision 1 is current, so it stays; the oldest of the others went.
        let numbers: Vec<i64> = got.history.iter().map(|revision| revision.number).collect();
        assert_eq!(numbers[..3], [1, 5, 6]);
        let second = read_as!(UI_VIEWS_GET_PARAMS_SCHEMA, { "viewId": view_id, "revision": 2 });
        rejects(
            views.get(second, Some(&casey)).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "revision-missing" }),
        );
        // The journal no longer carries a dropped revision's spec.
        let log = stringify(&journal.read(&view_id).await.unwrap());
        assert!(!log.contains("View 2 of many"));
        assert!(log.contains("View 5 of many"));
    });
}

#[test]
fn removes_a_draft_nobody_kept_14_days_after_it_last_changed_and_never_a_kept_view() {
    orrery_testkit::local(async {
        let clock = Rc::new(FakeClock::at(date::parse("2026-01-01T00:00:00.000Z").unwrap()));
        let journal: Rc<dyn UiViewJournal> = Rc::new(InMemoryUiViewJournal::new(UiViewJournalOptions {
            clock: Some(clock.clone()),
            logger: None,
        }));
        let on_the_clock = |read_only| {
            UiViewService::new(UiViewServiceOptions {
                clock: clock.clone() as Rc<dyn Clock>,
                read_only: Some(read_only),
                ..UiViewServiceOptions::new(journal.clone())
            })
        };
        let views = on_the_clock(false);
        let person = as_person("casey");
        let changes = Rc::<RefCell<Vec<String>>>::default();
        let told = changes.clone();
        let _listening = views.on_change(move |change| {
            told.borrow_mut()
                .push(format!("{}:{}:{}", change.owner, change.view_id, change.seq));
        });
        let day = 24 * 60 * 60 * 1000;
        let listed = |views: UiViewService| async move {
            let views = list(&views, json!({}), "casey").await;
            sorted(views.into_iter().map(|view| view.id).collect())
        };

        let params = json!({ "spec": numbered(1), "note": "Forgotten." });
        let stale = save(&views, params, &person).await.unwrap().view;
        let kept = save(&views, json!({ "spec": numbered(2) }), &person)
            .await
            .unwrap()
            .view
            .id;
        let pin = read_as!(UI_VIEWS_PIN_PARAMS_SCHEMA, { "viewId": kept });
        views.pin(pin, Some(&person)).await.unwrap();
        assert_eq!(stale.expires_at.as_deref(), Some("2026-01-15T00:00:00.000Z"));
        clock.advance(10 * day);
        // Touched on day 10: its fortnight starts again.
        let touched = save(&views, json!({ "spec": numbered(3) }), &person)
            .await
            .unwrap()
            .view
            .id;
        let params = json!({ "viewId": touched, "expectedRevision": 1, "spec": numbered(4) });
        save(&views, params, &person).await.unwrap();
        clock.advance(4 * day - 1);
        assert_eq!(views.sweep().await.unwrap(), 0);
        clock.advance(1);
        changes.borrow_mut().clear();
        assert_eq!(views.sweep().await.unwrap(), 1);
        assert_eq!(*changes.borrow(), [format!("casey:{}:1", stale.id)]);
        assert_eq!(listed(views.clone()).await, sorted(vec![kept.clone(), touched]));
        let get = read_as!(UI_VIEWS_GET_PARAMS_SCHEMA, { "viewId": stale.id });
        rejects(
            views.get(get, Some(&actor("casey"))).await,
            "UI_VIEW_INVALID",
            json!({ "reason": "missing" }),
        );
        // Removed by the daemon, said so in the journal, and its text emptied.
        let events = journal.read(&stale.id).await.unwrap();
        assert_includes(
            events.last().unwrap(),
            json!({
                "type": "view.deleted",
                "author": { "kind": "system" },
                "payload": { "reason": "expired" },
            }),
        );
        assert!(!stringify(&events).contains("Forgotten."));
        clock.advance(400 * day);
        assert_eq!(views.sweep().await.unwrap(), 1);
        assert_eq!(listed(views.clone()).await, [kept.as_str()]);

        // Not in the TypeScript's test: a daemon that closes as soon as it started waits for its sweep.
        save(&views, json!({ "spec": numbered(7) }), &person).await.unwrap();
        clock.advance(400 * day);
        let restarted = on_the_clock(false);
        restarted.start();
        restarted.close().await;
        assert_eq!(listed(restarted).await, [kept.as_str()]);
        views.sweep().await.unwrap();

        // A service that may not write removes nothing, and refuses a write it is handed.
        let draft = save(&views, json!({ "spec": numbered(5) }), &person)
            .await
            .unwrap()
            .view
            .id;
        clock.advance(400 * day);
        let read_only = on_the_clock(true);
        assert_eq!(read_only.sweep().await.unwrap(), 0);
        assert_eq!(listed(read_only.clone()).await, sorted(vec![draft.clone(), kept]));
        let refused = save(&read_only, json!({ "spec": numbered(6) }), &person).await;
        rejects(refused, "NOT_SUPPORTED", json!({}));
        let delete = read_as!(UI_VIEWS_DELETE_PARAMS_SCHEMA, { "viewId": draft });
        rejects(
            read_only.delete(delete, Some(&person)).await,
            "NOT_SUPPORTED",
            json!({}),
        );
    });
}

#[test]
fn finishes_a_delete_that_stopped_before_its_purge_and_skips_a_journal_that_does_not_replay() {
    orrery_testkit::local(async {
        let store = TempWorkspace::new();
        let journal: Rc<dyn UiViewJournal> = Rc::new(JsonlUiViewJournal::new(
            dir(&store).unwrap(),
            UiViewJournalOptions::default(),
        ));
        let views = service_over(&journal);
        let person = as_person("casey");
        let view_id = save(&views, json!({ "spec": numbered(1) }), &person)
            .await
            .unwrap()
            .view
            .id;
        let fine = save(&views, json!({ "spec": numbered(2) }), &person)
            .await
            .unwrap()
            .view
            .id;
        // Deleted, and the process stopped before the purge.
        let author = UiViewAuthorPerson {
            principal: "casey".to_owned(),
            credential_id: None,
        };
        let deleted = UiViewEventInput::new(author, UiViewEventViewDeleted { reason: None });
        journal
            .append(&view_id, deleted, UiViewAppendOptions::default())
            .await
            .unwrap();
        let file = journal_file(&view_id);
        assert!(store.read(&file).contains("View 1 of many"));
        let lines = Lines::new();
        let reopened = UiViewService::new(UiViewServiceOptions {
            logger: Some(lines.clone()),
            ..UiViewServiceOptions::new(journal)
        });
        let left: Vec<String> = list(&reopened, json!({}), "casey")
            .await
            .into_iter()
            .map(|view| view.id)
            .collect();
        assert_eq!(left, [fine]);
        assert!(!store.read(&file).contains("View 1 of many"));
        assert_eq!(lines.at(LogLevel::Warn), [] as [String; 0]);
    });
}

#[test]
fn needs_a_caller_to_own_a_view() {
    orrery_testkit::local(async {
        let views = service();
        let params = read_as!(UI_VIEWS_LIST_PARAMS_SCHEMA, {});
        rejects(views.list(params, None).await, "NOT_SUPPORTED", json!({}));
        let params = save_params(json!({ "spec": example() }));
        let saved = views.save(params, None, UiViewSaveOptions::default()).await;
        rejects(saved, "NOT_SUPPORTED", json!({}));
    });
}
