//! The methods of delegation: `remotes.*`, from packages/daemon/test/remotes-binding-1229.test.ts, and what
//! the peer bridge's remote end reads of this daemon's runs.

use std::rc::Rc;

use orrery_base::{Json, json};
use orrery_core::features::only_features;
use orrery_delegation::peer_bridge_remote::BridgedRuns;
use orrery_delegation::remotes_model::{RemotesModel, RemotesSource};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::OrreryConfig;
use orrery_schema::Parse;
use orrery_server::{LoggedRuns, MethodSources, dispatch, methods_for};
use pretty_assertions::assert_eq;

use crate::support::{Feed, request, run, sources};

fn enrolling() -> MethodSources {
    let config = json!({ "remotes": [{ "id": "member", "destination": "ops@member.example" }] });
    let config = Rc::new(OrreryConfig::parse(&config).unwrap());
    let mut sources = sources();
    sources.remotes = Some(RemotesModel::new(RemotesSource {
        config_dir: "/nowhere".to_owned(),
        config: Rc::new(move || config.clone()),
        receipts_dir: "/nowhere/delegations".to_owned(),
        parent_active: None,
        principal: Rc::new(|_| Box::pin(async { Ok("delegate-hub".to_owned()) })),
        admitted: Rc::new(|| false),
        tunnel: None,
        on_credential_check: None,
    }));
    sources
}

fn remotes_methods(sources: MethodSources) -> Vec<String> {
    let table = methods_for(&Rc::new(sources));
    table
        .keys()
        .filter(|name| name.starts_with("remotes."))
        .cloned()
        .collect()
}

#[test]
fn lists_the_tailnet_binding_only_with_the_tailnet_hosts_flag() {
    {
        let _flag = only_features(&["tailnet-hosts"]);
        assert_eq!(
            remotes_methods(enrolling()),
            [
                "remotes.list",
                "remotes.binding",
                "remotes.tailnetBinding",
                "remotes.enroll"
            ]
        );
    }
    let _flag = only_features(&[]);
    assert_eq!(
        remotes_methods(enrolling()),
        ["remotes.list", "remotes.binding", "remotes.enroll"]
    );
    assert!(remotes_methods(sources()).is_empty());
}

#[test]
fn answers_what_the_remotes_model_says() {
    run(async {
        let _flag = only_features(&[]);
        let table = methods_for(&Rc::new(enrolling()));
        let answered = async |method: &str, params: Json| {
            let text = stringify(&request(1, method, params));
            to_value(&dispatch(&text, &table, Default::default(), None).await)
        };
        let listed = answered("remotes.list", json!({})).await;
        assert_eq!(listed["result"]["remotes"][0]["id"], json!("member"));
        let bound = answered("remotes.binding", json!({ "id": "member" })).await;
        assert_eq!(bound["result"]["remote"], listed["result"]["remotes"][0]);
        let refused = answered("remotes.enroll", json!({ "id": "member" })).await;
        assert_eq!(refused["error"]["code"], json!("DELEGATION_REFUSED"));
        assert_eq!(
            answered("remotes.binding", json!({})).await["error"]["code"],
            json!("PROTOCOL_MESSAGE")
        );
    });
}

async fn created(feed: &Feed, run_id: &str, more: Json) {
    let mut payload = json!({
        "workflowId": "build", "workflowVersion": "1", "vars": {},
        "workspace": { "hostId": "local", "cwd": "/work" },
    });
    payload
        .as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    feed.append("run.created", run_id, payload).await;
}

#[test]
fn finds_a_runs_root_and_what_that_was_admitted_with() {
    run(async {
        let feed = Feed::new();
        let collaboration = json!({ "group": "reviewers", "workspaceId": "ws_parent", "scopeId": "scope_1" });
        created(&feed, "run_root", json!({ "collaboration": collaboration })).await;
        created(&feed, "run_child", json!({ "parentRunId": "run_root" })).await;
        created(&feed, "run_grandchild", json!({ "parentRunId": "run_child" })).await;
        created(&feed, "run_orphan", json!({ "parentRunId": "run_gone" })).await;
        created(&feed, "run_loop", json!({ "parentRunId": "run_loop" })).await;
        let runs = LoggedRuns(Some(feed));
        for (run_id, root) in [
            ("run_root", Some("run_root")),
            ("run_grandchild", Some("run_root")),
            ("run_orphan", Some("run_gone")),
            ("run_loop", None),
            ("run_gone", None),
        ] {
            assert_eq!(runs.root_of(run_id).await.unwrap().as_deref(), root, "{run_id}");
        }
        let admitted = runs.collaboration_of("run_root").await.unwrap();
        assert_eq!(admitted, from_value(collaboration).unwrap());
        assert_eq!(runs.collaboration_of("run_child").await.unwrap(), None);
        assert_eq!(runs.collaboration_of("run_gone").await.unwrap(), None);
    });
}
