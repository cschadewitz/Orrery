//! What an approved start is refused for. Nothing is made then, and nothing is used up.

use std::rc::Rc;

use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Permission, unrestricted};
use orrery_base::{Json, OrreryError, json};
use orrery_coordinator::one_off_start::{ONE_OFF_START_PERMISSIONS, OneOffStartInput};
use orrery_core::features::only_features;
use orrery_core::workflow::one_off_workflow_id;
use orrery_run::orchestrator::Orchestrator as _;
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use crate::enabled;
use crate::world::{World, configuration, over_child, quick, via, workflow};

/// Refused for `code` once it is changed like this, and started as it was approved.
async fn is_refused(graph: Json, change: impl FnOnce(&mut OneOffStartInput), code: &str) {
    let world = World::new(&configuration()).await;
    let approved = world.approved(&world.owner().await.1, &graph);
    let mut changed = approved.clone();
    change(&mut changed);
    let answer = world.start(&changed).await;
    assert_eq!(
        (&answer["state"], &answer["code"]),
        (&json!("refused"), &json!(code)),
        "{answer}"
    );
    assert_eq!(world.runs().await, [""; 0]);
    let id = one_off_workflow_id(&via().action, &approved.graph_revision);
    let recorded = world.app.orchestrator.stores().workflows.versions(&id).await.unwrap();
    assert_eq!(recorded, [""; 0]);
    // Nothing was used up: the approved start still works.
    world.started(&approved).await;
}

#[test]
fn a_changed_graph_a_wrong_one_and_an_input_it_does_not_take() {
    let _on = enabled();
    local(async {
        let more = |input: &mut OneOffStartInput| drop(input.graph.insert("vars".to_owned(), json!({ "more": 1 })));
        is_refused(quick(), more, "WORKFLOW_INVALID").await;
        let hooks = |input: &mut OneOffStartInput| drop(input.graph.insert("hooks".to_owned(), json!([])));
        is_refused(quick(), hooks, "WORKFLOW_INVALID").await;
        let area = |input: &mut OneOffStartInput| drop(input.inputs.insert("area".to_owned(), json!(3)));
        is_refused(quick(), area, "WORKFLOW_INVALID").await;
    });
}

#[test]
fn another_configuration_generation_and_a_lapsed_approval() {
    let _on = enabled();
    local(async {
        let earlier = |input: &mut OneOffStartInput| "earlier".clone_into(&mut input.config_generation);
        is_refused(quick(), earlier, "CONFIG_STALE").await;
        let lapsed = |input: &mut OneOffStartInput| {
            input.check = Rc::new(|| Err(OrreryError::new("lapsed", "the approval lapsed")));
        };
        is_refused(quick(), lapsed, "lapsed").await;
    });
}

#[test]
fn a_published_workflow_nobody_approved_and_one_below_another_at_a_different_revision() {
    let _on = enabled();
    local(async {
        let nobody = |input: &mut OneOffStartInput| drop(input.workflows.remove(0));
        is_refused(over_child(), nobody, "WORKFLOW_INVALID").await;
        let different = |input: &mut OneOffStartInput| {
            let inner = input.workflows.iter_mut().find(|workflow| workflow.id == "inner");
            "old".clone_into(&mut inner.unwrap().revision);
        };
        is_refused(over_child(), different, "WORKFLOW_INVALID").await;
    });
}

#[test]
fn a_nested_published_workflow_edited_after_the_approval() {
    let _on = enabled();
    local(async {
        let dir = configuration();
        let world = World::new(&dir).await;
        let old = world.approved(&world.owner().await.1, &over_child());
        let edited = workflow("inner", "{ type: set, vars: { inner: 2 } }").replace("\"1\"", "\"2\"");
        dir.write("inner.yaml", &edited);
        let now = World::new(&dir).await;
        let answer = now.start(&old).await;
        assert_eq!(
            (&answer["state"], &answer["code"]),
            (&json!("refused"), &json!("CONFIG_STALE"))
        );
        let stale = OneOffStartInput {
            config_generation: now.app.generations.current().snapshot.id.clone(),
            ..old
        };
        let answer = now.start(&stale).await;
        assert_eq!(
            (&answer["state"], &answer["code"]),
            (&json!("refused"), &json!("WORKFLOW_INVALID"))
        );
        assert!(
            answer["message"].as_str().unwrap().contains("published workflow"),
            "{answer}"
        );
        assert_eq!(now.runs().await, [""; 0]);
    });
}

#[test]
fn an_approver_who_lacks_a_grant() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        for missing in ONE_OFF_START_PERMISSIONS {
            let mut permissions = vec![Permission::RunsRead];
            permissions.extend(ONE_OFF_START_PERMISSIONS.into_iter().filter(|own| *own != missing));
            let issued = world.issue(IssueOptions {
                principal: missing.as_str().to_owned(),
                permissions: Some(permissions),
                scope: Some(unrestricted()),
                ..IssueOptions::default()
            });
            let input = world.approved(&issued.await.1, &quick());
            let answer = world.start(&input).await;
            assert_eq!(
                (&answer["state"], &answer["code"]),
                (&json!("refused"), &json!("AUTH_FORBIDDEN")),
                "{missing:?}: {answer}"
            );
        }
        assert_eq!(world.runs().await, [""; 0]);
    });
}

#[test]
fn it_is_not_called_refused_when_the_action_already_has_a_run_its_approver_may_no_longer_read() {
    let _on = enabled();
    local(async {
        let world = World::new(&configuration()).await;
        let (_, approver) = world.owner().await;
        let input = world.approved(&approver, &quick());
        world.started(&input).await;
        world.drives(1).await;
        let credentials = &world.auth.credentials;
        assert!(
            credentials
                .revoke(approver.credential_id.as_deref().unwrap())
                .await
                .unwrap()
        );
        // Neither the run nor its receipt is named to someone who may not read them.
        let answer = world.start(&input).await;
        assert_eq!(answer["state"], json!("unknown"));
        assert_eq!(
            answer.as_object().unwrap().keys().collect::<Vec<_>>(),
            ["state", "message"]
        );
        assert_eq!(world.runs().await.len(), 1);
        // An action that never started anything is refused, whoever asks.
        let mut other = input;
        "act_2".clone_into(&mut other.via.action);
        let answer = world.start(&other).await;
        assert_eq!(
            (&answer["state"], &answer["code"]),
            (&json!("refused"), &json!("AUTH_INVALID"))
        );
    });
}

#[test]
fn while_either_flag_is_off() {
    local(async {
        let world = World::new(&configuration()).await;
        let input = {
            let _on = enabled();
            world.approved(&world.owner().await.1, &quick())
        };
        for flags in [["coordinator"], ["one-off-workflows"]] {
            let _some = only_features(&flags);
            let answer = world.start(&input).await;
            assert_eq!(answer["state"], json!("refused"), "{flags:?}: {answer}");
        }
        assert_eq!(world.runs().await, [""; 0]);
    });
}
