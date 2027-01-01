//! Saving a one-off run as a workflow (#2446).

use std::rc::Rc;

use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Grant, Permission, ResourceScope, RunScope};
use orrery_base::{Json, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_core::workflow::one_off_workflow_id;
use orrery_js::json::to_value;
use orrery_js::regexp;
use orrery_protocol::generated::version::PROTOCOL_VERSION;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_testkit::{assert_includes, local};
use pretty_assertions::assert_eq;

use crate::enabled;
use crate::start::{files, graph, listed};
use crate::world::{Served, World, configuration, over_child, quick, via};

fn save(run_id: &str) -> Json {
    json!({
        "workflowId": "tidy",
        "name": "Tidy: the area",
        "from": { "kind": "run", "runId": run_id },
    })
}

/// A daemon that answers clients, over a one-off run of `graph` that ended or waits.
struct Paused {
    world: World,
    daemon: Served,
    token: String,
    run_id: String,
    /// The recorded workflow's.
    id: String,
}

async fn paused(graph: &Json) -> Paused {
    let dir = configuration();
    let world = World::new(&dir).await;
    let (token, approver) = world.owner().await;
    let input = world.approved(&approver, graph);
    let run_id = world.started(&input).await;
    world.drives(1).await;
    let config = ConfigModel::new(ConfigModelOptions {
        generations: Some(Rc::new(ActiveGenerations(world.app.generations.clone()))),
        config_dir: dir.path().to_str().unwrap().to_owned(),
        config_file: Some(dir.join("orrery.config.yml").to_str().unwrap().to_owned()),
        ..ConfigModelOptions::default()
    });
    Paused {
        daemon: world.serve_with(|options| options.sources.config = Some(config)).await,
        id: one_off_workflow_id(&via().action, &input.graph_revision),
        world,
        token,
        run_id,
    }
}

#[test]
fn makes_a_draft_of_the_whole_graph_which_publishes_and_leaves_the_run_alone() {
    let _on = enabled();
    local(async {
        let Paused {
            world,
            daemon,
            token,
            run_id,
            id,
        } = paused(&graph()).await;
        let stores = world.app.orchestrator.stores();
        let recorded = stores.workflows.get(&id, "1").await.unwrap().unwrap();
        let events = stores.events.read(&run_id).await.unwrap();
        let before = files(&world.dir);

        // No name shows the id Orrery made: the run has its task's, and a graph inside it its place.
        let runs = daemon.call(&token, "runs.list", json!({})).await.unwrap();
        let runs = runs["runs"].as_array().unwrap();
        let mut names: Vec<_> = runs.iter().map(|run| run["name"].as_str().unwrap()).collect();
        names.sort_unstable();
        assert_eq!(names, ["Tidy up", "both::a", "child", "inner"]);

        let created = daemon.call(&token, "workflowDrafts.create", save(&run_id)).await;
        assert_includes(
            &created.unwrap(),
            json!({
                "workflowId": "tidy",
                "revision": 0,
                "base": { "version": "0" },
                "layout": { "graphs": {} },
            }),
        );
        // Saving is not publishing: no workflow file and no workflow yet.
        assert_eq!(files(&world.dir), before);

        let at = json!({ "workflowId": "tidy", "expectedRevision": 0 });
        let review = daemon.call(&token, "workflowDrafts.review", at.clone()).await.unwrap();
        // What a load fills in is not written out, at any depth.
        let text = review["text"].as_str().unwrap();
        assert!(
            !regexp!(r"completion|concurrency|failFast|inputs: \[\]|vars: \{\}").test(text),
            "{text}"
        );
        let mut publish = at;
        publish["reviewToken"] = review["reviewToken"].clone();
        let published = daemon.call(&token, "workflowDrafts.publish", publish).await.unwrap();
        assert_includes(&published, json!({ "version": "1", "apply": { "outcome": "applied" } }));
        let mut expected = to_value(&recorded);
        expected["id"] = json!("tidy");
        expected["name"] = json!("Tidy: the area");
        let generation = world.app.generations.current();
        assert_eq!(to_value(&**generation.workflows.get("tidy").unwrap()), expected);
        assert!(!listed(&world).contains(&id));
        assert_eq!(stores.events.read(&run_id).await.unwrap(), events);
        assert_eq!(stores.workflows.get(&id, "1").await.unwrap(), Some(recorded));
        daemon.close().await;
    });
}

#[test]
fn refuses_a_run_that_is_not_one_off_one_below_it_and_one_that_is_not_there() {
    let _on = enabled();
    local(async {
        let Paused {
            world,
            daemon,
            token,
            run_id,
            ..
        } = paused(&over_child()).await;
        let runs = world.runs().await;
        let below = runs.into_iter().find(|run| *run != run_id).unwrap();
        let plain = StartRunOptions {
            workflow_id: Some("child".to_owned()),
            ..StartRunOptions::default()
        };
        let plain = world.app.orchestrator.start_run(plain, None).await.unwrap();
        for other in [below, plain] {
            let refused = daemon.refusal(&token, "workflowDrafts.create", save(&other)).await;
            assert_eq!(refused.code, "CONFIG_INVALID");
            assert_eq!(
                refused.message,
                "Only a one-off run's graph can be saved as a workflow."
            );
        }
        let absent = save("run_00000000-0000-4000-8000-000000000009");
        let refused = daemon.refusal(&token, "workflowDrafts.create", absent).await;
        assert_eq!(refused.code, "RUN_NOT_FOUND");
        daemon.close().await;
    });
}

#[test]
fn needs_the_grants_a_new_draft_needs_and_the_run() {
    let _on = enabled();
    local(async {
        let Paused {
            world,
            daemon,
            token,
            run_id,
            ..
        } = paused(&quick()).await;
        let issue = async |principal: &str, permissions: &[Permission]| {
            let options = IssueOptions {
                principal: principal.to_owned(),
                permissions: Some(permissions.to_vec()),
                scope: Some(ResourceScope {
                    workflows: Grant::All,
                    runs: RunScope::All,
                    plans: None,
                }),
                ..IssueOptions::default()
            };
            world.issue(options).await.0
        };
        use Permission::{ConfigRead, ConfigWrite, RunsRead};
        for (principal, permissions, code) in [
            ("a", vec![RunsRead, ConfigRead], "AUTH_FORBIDDEN"),
            ("b", vec![RunsRead, ConfigWrite], "AUTH_FORBIDDEN"),
            // A run the caller may not read answers as one that is not there.
            ("c", vec![ConfigRead, ConfigWrite], "RUN_NOT_FOUND"),
        ] {
            let token = issue(principal, &permissions).await;
            let refused = daemon.refusal(&token, "workflowDrafts.create", save(&run_id)).await;
            assert_eq!(refused.code, code, "{principal}");
        }
        let listed = daemon.call(&token, "workflowDrafts.listNew", json!({})).await.unwrap();
        assert_includes(&listed, json!({ "target": { "folder": "." }, "drafts": [] }));
        assert!(listed["sources"].as_array().unwrap().contains(&json!("run")));
        // `hello` lists no create for someone who may only look, which is what the app says it from.
        let reader = issue("r", &[RunsRead, ConfigRead]).await;
        for (token, creates) in [(&token, true), (&reader, false)] {
            let hello = json!({ "protocol": PROTOCOL_VERSION, "client": "test" });
            let hello = daemon.call(token, "hello", hello).await.unwrap();
            let methods = hello["methods"].as_array().unwrap();
            assert_eq!(methods.contains(&json!("workflowDrafts.create")), creates);
        }
        // It is called what it was asked to do, not the id Orrery made.
        let run = daemon
            .call(&token, "runs.get", json!({ "runId": run_id }))
            .await
            .unwrap();
        assert_eq!(run["run"]["name"], json!("Tidy up"));
        let some = issue("d", &[RunsRead, ConfigRead, ConfigWrite]).await;
        daemon
            .call(&some, "workflowDrafts.create", save(&run_id))
            .await
            .unwrap();
        daemon.close().await;
    });
}
