//! From packages/daemon/test/ui-tools-wire-1973.test.ts.
//!
//! #1973, the wire half: how a revision arrived, and which coordinator thread a view belongs to.
//!
//! Both are the daemon's own record of the call it verified (ADR 0016, "Authority"). An agent's
//! revision carries the route (`credential`, `coordinator`), and the thread only when the daemon's
//! coordinator gateway made the call for that thread's session. No request field names a surface,
//! a route, a thread or an approval, so a caller cannot make a view belong to a thread, and a
//! thread is never read as proof that anything was approved. Synthetic credentials only.

use orrery_auth::RequestMeta;
use orrery_auth::audit::AuditTransport;
use orrery_auth::guard::CoordinatorCall;
use orrery_auth::principal::{UI_PERMISSIONS, UI_PROPOSER_PERMISSIONS};
use orrery_base::{Json, json};
use orrery_core::ids::{IdPrefix, new_id};
use orrery_core::ui_view::seal_ui_spec;
use orrery_js::json::to_value;
use orrery_model::generated::model_ui_view::UI_VIEW_AUTHOR_SCHEMA;
use orrery_model::{UiViewAuthorAgent, UiViewAuthorAgentVia, UiViewEventInput, UiViewEventViewCreated};
use orrery_protocol::PROTOCOL_VERSION;
use orrery_protocol::generated::agent_ui::*;
use orrery_store::UiViewAppendOptions;
use orrery_testkit::assert_includes;
use orrery_ui::caller::{UiAuthority, UiCaller, UiCallerVia};
use orrery_ui::view_service::{UiViewSaveOptions, UiViewService};
use pretty_assertions::assert_eq;

use crate::support::*;

const THREAD_A: &str = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00A";
const THREAD_B: &str = "thr_01JF2Q8ZK4M7N9P3R5T7V9X00B";

/// Verified callers as `ui_caller` builds them, beside the person (`as_person`): an outside agent,
/// and a thread's session.
fn agent(principal_id: &str) -> UiCaller {
    proposer(principal_id, "cred_agent001", UiCallerVia::Credential)
}

fn session(principal_id: &str, thread_id: &str) -> UiCaller {
    let via = UiCallerVia::Coordinator {
        thread_id: Some(thread_id.to_owned()),
        action_id: None,
    };
    proposer(principal_id, "cred_owner001", via)
}

fn proposer(principal_id: &str, credential_id: &str, via: UiCallerVia) -> UiCaller {
    let mut actor = as_proposer(principal_id).actor;
    actor.credential_id = Some(credential_id.to_owned());
    UiCaller {
        actor,
        authority: UiAuthority::Proposer,
        via: Some(via),
    }
}

/// `views.save(params, caller)`, and the view it answers.
async fn save(views: &UiViewService, new: Json, caller: UiCaller) -> Json {
    let new = params(&UI_VIEWS_SAVE_PARAMS_SCHEMA, new);
    let saved = views.save(new, Some(&caller), UiViewSaveOptions::default()).await;
    to_value(&saved.unwrap().view)
}

fn id_of(view: &Json) -> String {
    view["id"].as_str().unwrap().to_owned()
}

// describe("how a revision arrived (#1973)")

#[test]
fn is_read_from_the_guards_binding_the_route_always_a_thread_only_from_the_coordinators_gateway() {
    let proposer = || principal("casey", "cred_x001", UI_PROPOSER_PERMISSIONS);
    let owner = || principal("casey", "cred_x001", UI_PERMISSIONS);
    let of = RequestMeta::of;

    // The person's own call has no route: it is not a proposal.
    assert_eq!(bound_caller(owner(), of(AuditTransport::Http)).via, None);
    assert_eq!(bound_caller(owner(), of(AuditTransport::Socket)).via, None);
    // A credential that may only propose, over either transport: the route, and never a thread.
    let actor = json!({ "principalId": "casey", "credentialId": "cred_x001" });
    for transport in [AuditTransport::Http, AuditTransport::Socket] {
        let caller = bound_caller(proposer(), of(transport));
        assert_eq!(to_value(&caller.actor), actor);
        assert_eq!(caller.authority, UiAuthority::Proposer);
        assert_eq!(caller.via, Some(UiCallerVia::Credential));
    }
    // The gateway, for a thread's session: the thread it bound, whatever the principal holds.
    for who in [owner(), proposer()] {
        let meta = RequestMeta {
            coordinator: Some(CoordinatorCall {
                thread_id: THREAD_A.to_owned(),
                action_id: None,
            }),
            ..of(AuditTransport::Coordinator)
        };
        let caller = bound_caller(who, meta);
        assert_eq!(to_value(&caller.actor), actor);
        assert_eq!(caller.authority, UiAuthority::Proposer);
        let via = UiCallerVia::Coordinator {
            thread_id: Some(THREAD_A.to_owned()),
            action_id: None,
        };
        assert_eq!(caller.via, Some(via));
    }
    // The gateway with no session behind the call binds no thread.
    let via = UiCallerVia::Coordinator {
        thread_id: None,
        action_id: None,
    };
    assert_eq!(
        bound_caller(owner(), of(AuditTransport::Coordinator)).via,
        Some(via.clone())
    );
    assert_eq!(UI_VIEW_ROUTES, ["credential", "coordinator"]);
    assert_eq!([UiCallerVia::Credential.route(), via.route()], UI_VIEW_ROUTES);
}

#[test]
fn records_the_verified_route_and_thread_on_the_revisions_author_and_the_view_follows_the_thread() {
    orrery_testkit::local(async {
        let views = service();
        let first = save(&views, json!({ "spec": example() }), agent("casey")).await;
        let outside = json!({
            "kind": "agent",
            "principal": "casey",
            "credentialId": "cred_agent001",
            "via": { "route": "credential" },
        });
        assert_eq!(first["latest"]["author"], outside);
        // An outside agent's proposal belongs to no thread.
        assert_eq!(first.get("threadId"), None);

        let revision = json!({ "viewId": first["id"], "expectedRevision": 1, "spec": titled("Second") });
        let proposed = save(&views, revision, session("casey", THREAD_A)).await;
        let from_thread = json!({
            "kind": "agent",
            "principal": "casey",
            "credentialId": "cred_owner001",
            "via": { "route": "coordinator", "threadId": THREAD_A },
        });
        assert_eq!(proposed["latest"]["author"], from_thread);
        // It belongs to the thread now, and the proposal still did not become current.
        assert_includes(
            &proposed,
            json!({ "threadId": THREAD_A, "currentRevision": 1, "latestRevision": 2 }),
        );
        let second = json!({ "viewId": first["id"], "revision": 2 });
        let got = views
            .get(
                params(&UI_VIEWS_GET_PARAMS_SCHEMA, second),
                Some(&as_person("casey").actor),
            )
            .await;
        let got = read(&UI_VIEWS_GET_RESULT_SCHEMA, &to_value(&got.unwrap()));
        assert_eq!(got["revision"]["author"], from_thread);
        assert_eq!(each(&got["history"], "author"), [&outside, &from_thread]);
        assert!(UI_VIEW_SUMMARY_SCHEMA.accepts(&proposed));

        // A person's own save says nothing about a route.
        let mine = save(&views, json!({ "spec": titled("Mine") }), as_person("casey")).await;
        assert_eq!(
            mine["latest"]["author"],
            json!({ "kind": "person", "principal": "casey" })
        );
        assert_eq!(mine.get("threadId"), None);
    });
}

#[test]
fn takes_no_surface_route_thread_author_or_approval_from_a_saves_params() {
    for extra in [
        json!({ "surface": "tool" }),
        json!({ "surface": "person" }),
        json!({ "via": { "route": "coordinator" } }),
        json!({ "via": { "route": "coordinator", "threadId": THREAD_A } }),
        json!({ "via": { "route": "coordinator", "threadId": THREAD_A, "actionId": "act_7" } }),
        json!({ "via": { "route": "credential" } }),
        json!({ "surface": "tool", "via": { "route": "coordinator", "threadId": THREAD_A } }),
        json!({ "threadId": THREAD_A }),
        json!({ "actionId": "act_7" }),
        json!({ "approved": true }),
        json!({ "author": { "kind": "agent", "principal": "casey", "via": { "route": "coordinator", "threadId": THREAD_A } } }),
        json!({ "author": { "kind": "person", "principal": "casey" } }),
    ] {
        let params = with(&json!({ "spec": example() }), extra.clone());
        assert!(!UI_VIEWS_SAVE_PARAMS_SCHEMA.accepts(&params), "{extra}");
        // The tool's own arguments are the same strict shape: a model cannot say it either.
        assert!(!UI_PROPOSE_VIEW_PARAMS_SCHEMA.accepts(&params), "{extra}");
    }
    // Without any of it, both take the spec.
    let params = json!({ "spec": example() });
    assert!(UI_VIEWS_SAVE_PARAMS_SCHEMA.accepts(&params) && UI_PROPOSE_VIEW_PARAMS_SCHEMA.accepts(&params));
    // A reader takes a route it does not know, so a later route does not break an older client.
    let by = |route: &str| json!({ "kind": "agent", "principal": "casey", "via": { "route": route } });
    assert!(UI_VIEW_AUTHOR_SCHEMA.accepts(&by("peer-agent")));
    assert!(!UI_VIEW_AUTHOR_SCHEMA.accepts(&by("Not A Route")));
}

async fn listed(views: &UiViewService, thread_id: Option<&str>, principal_id: &str) -> Vec<String> {
    let mut named = json!({});
    if let Some(thread_id) = thread_id {
        named["threadId"] = json!(thread_id);
    }
    let actor = as_person(principal_id).actor;
    let listed = views
        .list(params(&UI_VIEWS_LIST_PARAMS_SCHEMA, named), Some(&actor))
        .await;
    let listed = read(&UI_VIEWS_LIST_RESULT_SCHEMA, &to_value(&listed.unwrap()));
    sorted(ids(&listed["views"]))
}

#[test]
fn lists_the_views_of_one_thread_the_callers_own_only_by_the_newest_revision_the_gateway_saved() {
    orrery_testkit::local(async {
        let journal = memory_journal();
        let views = service_over(&journal);
        let new = |title: &str, caller: UiCaller| {
            let (views, new) = (views.clone(), json!({ "spec": titled(title) }));
            async move { id_of(&save(&views, new, caller).await) }
        };
        let a = new("A", session("casey", THREAD_A)).await;
        let b = new("B", session("casey", THREAD_B)).await;
        let plain = new("Plain", as_person("casey")).await;
        let outside = new("Outside", agent("casey")).await;
        let theirs = new("Theirs", session("robin", THREAD_A)).await;
        let none: [String; 0] = [];
        assert_eq!(listed(&views, Some(THREAD_A), "casey").await, [a.as_str()]);
        assert_eq!(listed(&views, Some(THREAD_B), "casey").await, [b.as_str()]);
        assert_eq!(listed(&views, Some("thr_none"), "casey").await, none);
        assert_eq!(
            listed(&views, None, "casey").await,
            sorted(vec![a.clone(), b.clone(), plain, outside])
        );
        // Naming a thread shows nothing of another principal's, whoever's thread id it is.
        assert_eq!(listed(&views, Some(THREAD_A), "robin").await, [theirs]);

        // Another thread's session revises A: the view follows the newest revision a gateway saved.
        let revise =
            |expected: i64, title: &str| json!({ "viewId": a, "expectedRevision": expected, "spec": titled(title) });
        save(&views, revise(1, "A2"), session("casey", THREAD_B)).await;
        assert_eq!(listed(&views, Some(THREAD_A), "casey").await, none);
        let both = sorted(vec![a.clone(), b]);
        assert_eq!(listed(&views, Some(THREAD_B), "casey").await, both);
        // A person's own revision, and an outside agent's, leave it where it was and move no other view.
        save(&views, revise(2, "A3"), as_person("casey")).await;
        save(&views, revise(3, "A4"), agent("casey")).await;
        assert_eq!(listed(&views, Some(THREAD_B), "casey").await, both);
        // A thread a journal names by any other route is not a binding: only the gateway's is read.
        // `UiCallerVia` has no such caller, so it is written to the journal, and read by a service
        // started after.
        let forged = new_id(IdPrefix::UiView);
        let sealed = seal_ui_spec(&titled("Forged")).unwrap();
        let author = UiViewAuthorAgent {
            principal: "casey".to_owned(),
            credential_id: Some("cred_agent001".to_owned()),
            via: Some(UiViewAuthorAgentVia {
                route: Some("credential".to_owned()),
                thread_id: Some(THREAD_A.to_owned()),
                action_id: None,
            }),
        };
        let created = UiViewEventViewCreated {
            view_id: forged.clone(),
            owner: "casey".to_owned(),
            title: "Forged".to_owned(),
            spec: sealed.spec,
            digest: sealed.digest,
            note: None,
        };
        journal
            .append(
                &forged,
                UiViewEventInput::new(author, created),
                UiViewAppendOptions::default(),
            )
            .await
            .unwrap();
        let views = service_over(&journal);
        let named = params(&UI_VIEWS_GET_PARAMS_SCHEMA, json!({ "viewId": forged }));
        let got = views.get(named, Some(&as_person("casey").actor)).await.unwrap();
        assert_eq!(got.view.thread_id, None);
        assert_eq!(listed(&views, Some(THREAD_A), "casey").await, none);
        assert_eq!(listed(&views, Some(THREAD_B), "casey").await, both);
        assert!(!UI_VIEWS_LIST_PARAMS_SCHEMA.accepts(&json!({ "threadId": "thr a" })));
        assert!(UI_VIEWS_LIST_PARAMS_SCHEMA.accepts(&json!({ "threadId": THREAD_B, "status": "draft" })));
    });
}

// describe("over the daemon's own transports (#1973)")

#[test]
fn a_proposer_cannot_bind_a_thread_name_a_route_or_claim_an_approval_the_daemon_records_what_it_saw() {
    with_the_flag(async {
        let (daemon, tokens) = setup(SetupOptions::default()).await;
        let (owner, proposer) = (tokens.owner.as_str(), tokens.proposer.as_str());
        const { assert!(PROTOCOL_VERSION.minor >= 144) };
        // Every attempt to say where a proposal came from is refused whole; nothing is written.
        for extra in [
            json!({ "via": { "route": "coordinator", "threadId": THREAD_A } }),
            json!({ "via": { "route": "coordinator", "threadId": THREAD_A, "actionId": "act_7" } }),
            json!({ "surface": "tool", "via": { "route": "coordinator", "threadId": THREAD_A } }),
            json!({ "threadId": THREAD_A }),
            json!({ "actionId": "act_7" }),
            json!({ "approved": true }),
            json!({ "surface": "person" }),
            json!({ "author": { "kind": "person", "principal": "casey" } }),
        ] {
            for token in [proposer, owner] {
                let params = with(&json!({ "spec": example() }), extra.clone());
                let answer = daemon.call(token, "ui.views.save", params).await;
                assert_eq!(code(&answer), "PROTOCOL_MESSAGE", "{extra}");
            }
        }
        assert_eq!(daemon.list(owner, json!({})).await, json!([]));

        // What it may do: propose. The record says an agent, the credential, the route, and no thread.
        let saved = daemon.save(proposer, json!({ "spec": example() })).await;
        assert_eq!(
            saved["view"]["latest"]["author"],
            json!({
                "kind": "agent",
                "principal": "casey",
                "credentialId": credential_of(proposer),
                "via": { "route": "credential" },
            })
        );
        assert_eq!(saved["view"].get("threadId"), None);
        // So the view is in no thread's list, for the proposer or for the person.
        for token in [proposer, owner] {
            assert_eq!(daemon.list(token, json!({ "threadId": THREAD_A })).await, json!([]));
            assert_eq!(ids(&daemon.list(token, json!({})).await).len(), 1);
        }
        // The person's own save over the same transport is a person's, with no route at all.
        let mine = daemon.save(owner, json!({ "spec": titled("Mine") })).await;
        assert_eq!(
            mine["view"]["latest"]["author"],
            json!({ "kind": "person", "principal": "casey", "credentialId": credential_of(owner) })
        );
        assert_eq!(mine["view"].get("threadId"), None);
        daemon.close().await;
    });
}
