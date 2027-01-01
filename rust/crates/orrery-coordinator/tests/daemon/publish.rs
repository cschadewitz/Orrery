//! coordinator-publish-1892.test.ts, what needs a daemon: the scripted coordinator opens, edits and reviews
//! the person's draft under the draft's one approval (#1891), then asks to publish it with the review's
//! token. That is an `ask-always` action whose stored arguments carry the daemon's own review, the diff the
//! card shows. The person approves the exact digest over the wire; publish runs as the person, through the
//! real draft service, configuration model and configuration generations, and is refused at its effect
//! boundary, writing nothing, unless the draft and its review are the ones approved and the approver may
//! still publish. What needs no daemon is in ../calls/publish.rs.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use async_trait::async_trait;
use futures_util::FutureExt;
use orrery_admission::configuration_generation::{
    ConfigurationGenerations, GenerationAdmission, GenerationAssets, GenerationOptions,
};
use orrery_admission::launch::{LaunchCheck, LaunchSelection, Launches, RecordedLaunch};
use orrery_base::{Json, Result, Subscription, json};
use orrery_config::config_model::ChangedWorkflow;
use orrery_config::{Check, ConfigGenerationProvider, ConfigModel, ConfigModelOptions};
use orrery_control::reads::ActiveGenerations;
use orrery_coordinator::publish::{PublishReceipt, parse_publish_receipt};
use orrery_core::config::parse_orrery_config;
use orrery_core::workflow::{ValidationContext, parse_workflow};
use orrery_js::json::{parse, to_value};
use orrery_model::WorkflowDefinition;
use orrery_protocol::generated::coordinator::{
    CoordinatorReviewedPublishWrites, CoordinatorReviewedPublishWritesLayout,
};
use orrery_protocol::{
    COORDINATOR_REVIEWED_KEY, ConfigApplyResult, ConfigGenerationStatus, CoordinatorReviewedPublish,
    WorkflowDraftGetResult, WorkflowDraftView,
};
use orrery_run::generation::GenerationMaterial;
use orrery_run::orchestrator::StartRunOptions;
use orrery_schema::Parse;
use orrery_server::DaemonOptions;
use orrery_store::memory_stores;
use orrery_testkit::{TempWorkspace, local};
use pretty_assertions::{assert_eq, assert_ne};

use crate::daemon::Parts;
use crate::scripted::{Step, call, say};
use crate::support::{assert_includes, coordinator_on};
use crate::workflow_drafts::{Talk, denying_changes, knowing};

const CONFIG: &str = "workflows: ['workflows/*.yaml']\ntemplates: []\n";
const GATED: &str = r#"id: gated
name: Gated
version: "1"
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
"#;
const RENAMED: &str = "Gated, renamed by the coordinator";

/// The orchestrator of the generations: it accepts every launch, and none is started.
struct Unstarted;

#[async_trait(?Send)]
impl GenerationAdmission for Unstarted {
    async fn validate_start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<LaunchCheck> {
        Ok(LaunchCheck::default())
    }
    async fn start_run(&self, _: StartRunOptions, _: Rc<GenerationMaterial>) -> Result<String> {
        Ok("unused".to_owned())
    }
}

/// The daemon's generations, with something that happens while the next command waits for them.
struct Interrupted {
    own: ActiveGenerations,
    meanwhile: RefCell<Option<Box<dyn FnOnce()>>>,
}

#[async_trait(?Send)]
impl ConfigGenerationProvider for Interrupted {
    fn effective_config(&self) -> Json {
        self.own.effective_config()
    }
    fn status(&self, raw: Option<&Json>, revision: &str) -> Result<ConfigGenerationStatus> {
        let meanwhile = self.meanwhile.take();
        if let Some(happens) = meanwhile {
            happens();
        }
        self.own.status(raw, revision)
    }
    async fn apply(
        &self,
        raw: Option<Json>,
        revision: &str,
        expected_generation: &str,
        validate_only: bool,
        recheck: Check,
    ) -> Result<ConfigApplyResult> {
        let applied = self
            .own
            .apply(raw, revision, expected_generation, validate_only, recheck);
        applied.await
    }
    fn on_change(&self, listener: Box<dyn Fn(&ConfigGenerationStatus, &[ChangedWorkflow])>) -> Subscription {
        self.own.on_change(listener)
    }
    fn validation_context(&self) -> Option<ValidationContext<'static>> {
        self.own.validation_context()
    }
    fn custom_node_types(&self) -> Option<Vec<String>> {
        self.own.custom_node_types()
    }
}

/// The workflows of a workspace, as its generations load them.
fn load(folder: &std::path::Path) -> Vec<WorkflowDefinition> {
    let files = std::fs::read_dir(folder.join("workflows")).unwrap();
    let paths = files.map(|file| file.unwrap().path());
    let yaml = paths.filter(|path| path.extension().is_some_and(|extension| extension == "yaml"));
    let read = |path: std::path::PathBuf| parse_workflow(&std::fs::read_to_string(path).unwrap(), "<inline>").unwrap();
    yaml.map(read).collect()
}

/// A coordinator over a workspace whose drafts can be published.
struct Publishing {
    talk: Talk,
    generations: Rc<ConfigurationGenerations>,
    provider: Rc<Interrupted>,
    workspace: TempWorkspace,
}

impl std::ops::Deref for Publishing {
    type Target = Talk;
    fn deref(&self) -> &Talk {
        &self.talk
    }
}

impl Publishing {
    async fn playing(turns: Vec<Vec<Step>>) -> Self {
        Self::configured(CONFIG, turns).await
    }

    async fn configured(config: &str, turns: Vec<Vec<Step>>) -> Self {
        let workspace = TempWorkspace::new();
        workspace.write("orrery.config.yaml", config);
        workspace.write("workflows/gated.yaml", GATED);
        let options = ConfigModelOptions {
            config_dir: workspace.path().to_str().unwrap().to_owned(),
            ..ConfigModelOptions::default()
        };
        let saved = ConfigModel::new(options.clone()).get(None, true).await.unwrap();
        let stores = memory_stores(None);
        let folder = workspace.path().to_owned();
        let booted = json!({ "workflows": ["workflows/*.yaml"], "templates": [] });
        let booted = parse_orrery_config(&booted).unwrap();
        let generations = ConfigurationGenerations::boot(
            GenerationOptions {
                store: Rc::new(stores.execution),
                workflows: stores.workflows,
                load_assets: Rc::new(move |_| {
                    let workflows = load(&folder);
                    Box::pin(async move {
                        Ok(GenerationAssets {
                            workflows,
                            ..GenerationAssets::default()
                        })
                    })
                }),
                admission: Rc::new(Unstarted),
                validate_custom_node: None,
                node_types: None,
                restore_plugin_executors: None,
            },
            &booted,
            &saved.config.revision,
            None,
        );
        let generations = Rc::new(generations.await.unwrap());
        let provider = Rc::new(Interrupted {
            own: ActiveGenerations(generations.clone()),
            meanwhile: RefCell::default(),
        });
        let config = ConfigModel::new(ConfigModelOptions {
            generations: Some(provider.clone()),
            ..options
        });
        let parts = Parts {
            with: Some(Box::new(move |options: &mut DaemonOptions| {
                options.sources.config = Some(config);
            })),
            ..Parts::over(knowing(GATED, |events| events))
        };
        Publishing {
            talk: Talk::over(parts, turns).await,
            generations,
            provider,
            workspace,
        }
    }

    /// `happens` while the next publish waits inside the method: past the guard's own checks and publish's
    /// first check of the caller, before it reads the draft.
    fn while_publish_waits(&self, happens: impl FnOnce() + 'static) {
        self.provider.meanwhile.replace(Some(Box::new(happens)));
    }

    /// The action's own review: what its card shows.
    async fn stored(&self, action: &str) -> CoordinatorReviewedPublish {
        let args = self.action(action).await.args.expect("the arguments");
        CoordinatorReviewedPublish::parse(&args[COORDINATOR_REVIEWED_KEY]).unwrap()
    }

    async fn draft(&self) -> Option<WorkflowDraftView> {
        let read = self.call("workflowDrafts.get", json!({ "workflowId": "gated" })).await;
        WorkflowDraftGetResult::parse(&read.unwrap()).unwrap().draft
    }

    fn file(&self) -> String {
        self.workspace.read("workflows/gated.yaml")
    }

    fn layout(&self) -> String {
        self.workspace.read("workflows/.layout/gated.json")
    }

    /// The published version in the active generation.
    fn active(&self) -> WorkflowDefinition {
        let current = self.generations.current();
        (**current.workflows.get("gated").unwrap()).clone()
    }

    /// Opens, edits once and reviews: the first turn, then the approval of the open.
    async fn reviewed(&self) -> Json {
        self.turn("open gated").await;
        self.approve(&self.waits(0)).await;
        self.turn("rename it and review").await;
        let review = self.answer(2);
        let expected = json!({ "revision": 1, "baseVersion": "1", "nextVersion": "2", "baseText": GATED });
        assert_includes(&review, expected);
        review
    }

    /// Ask, as the agent's next turn, for the publish that `review` is of. Its action is its `n`th call.
    async fn ask_to_publish(&self, workflow: &str, review: &Json, n: usize) -> String {
        let publish = json!({
            "workflowId": workflow,
            "expectedRevision": review["revision"],
            "reviewToken": review["reviewToken"],
        });
        self.then(vec![call("publish_workflow_draft", publish)]);
        self.turn("publish it").await;
        self.waits(n)
    }

    /// Up to a proposed publish of the reviewed draft: the session, its review and the action.
    async fn proposed() -> (Self, Json, String) {
        let s = Self::playing(vec![vec![open()], edit_and_review(rename())]).await;
        let review = s.reviewed().await;
        let action = s.ask_to_publish("gated", &review, 3).await;
        (s, review, action)
    }

    /// Gated with a published layout, opened and changed in its layout alone, then proposed: the session, the
    /// action and the layout file as it was.
    async fn layout_only() -> (Self, String, String) {
        let s = Self::playing(vec![vec![open()], edit_and_review(place())]).await;
        let before = r#"{
  "v": 1,
  "workflowId": "gated",
  "graphs": {
    "": {
      "s": {
        "x": 1,
        "y": 2
      }
    }
  }
}
"#;
        s.workspace.write("workflows/.layout/gated.json", before);
        s.turn("open gated").await;
        assert_includes(&s.approve(&s.waits(0)).await, json!({ "outcome": "ok" }));
        s.turn("move a node and review").await;
        let action = s.ask_to_publish("gated", &s.answer(2), 3).await;
        (s, action, before.to_owned())
    }

    /// The thread's record of the action.
    async fn recorded(&self, action: &str) -> Json {
        to_value(&self.state().await.actions[action])
    }
}

fn open() -> Step {
    call("open_workflow_draft", json!({ "workflowId": "gated" }))
}

fn rename() -> Json {
    json!({ "op": "setWorkflow", "name": RENAMED })
}

fn place() -> Json {
    json!({ "op": "place", "id": "done", "x": 120, "y": 40 })
}

fn edit_and_review(op: Json) -> Vec<Step> {
    let edit = json!({ "workflowId": "gated", "expectedRevision": 0, "ops": [op] });
    let review = json!({ "workflowId": "gated", "expectedRevision": 1 });
    vec![call("edit_workflow_draft", edit), call("review_workflow_draft", review)]
}

#[test]
fn asks_always_shows_the_reviewed_diff_and_publishes_it_as_the_person_into_a_new_generation_admitted_launches_keep_theirs()
 {
    let _coordinator = coordinator_on();
    local(async {
        let s = Publishing::playing(vec![vec![open()], edit_and_review(rename())]).await;
        let review = s.reviewed().await;
        let action = s.ask_to_publish("gated", &review, 3).await;

        // The card's arguments: the agent's call, and the daemon's own review of the draft under `reviewed`.
        let card = s.action(&action).await;
        let expected = json!({
            "tool": "publish_workflow_draft",
            "status": "proposed",
            "effect": "mutate",
            "args": { "workflowId": "gated", "expectedRevision": 1, "reviewToken": review["reviewToken"] },
        });
        assert_includes(&card, expected);
        let stored = s.stored(&action).await;
        let layout = stored.writes.layout.after.clone();
        assert!(layout.contains("\"gated\""), "{layout}");
        let text = review["text"].as_str().unwrap();
        let expected = CoordinatorReviewedPublish {
            workflow_id: "gated".to_owned(),
            revision: 1,
            draft_created_at: s.draft().await.unwrap().created_at,
            base_version: "1".to_owned(),
            next_version: "2".to_owned(),
            base_text: GATED.to_owned(),
            text: text.to_owned(),
            review_token: review["reviewToken"].as_str().unwrap().to_owned(),
            // Every other file publish writes: here the layout sidecar alone, which does not exist yet.
            writes: CoordinatorReviewedPublishWrites {
                path: "workflows/gated.yaml".to_owned(),
                templates: Vec::new(),
                layout: CoordinatorReviewedPublishWritesLayout {
                    path: "workflows/.layout/gated.json".to_owned(),
                    before: None,
                    after: layout,
                },
            },
        };
        assert_eq!(stored, expected);
        // Nothing is published until the person decides.
        assert_eq!(s.file(), GATED);

        // A launch admitted before the publish: it captured generation 1 and version 1.
        let before = s.generations.current().snapshot.id.clone();
        let admitted = s
            .generations
            .capture_launch(LaunchSelection::workflow("gated"))
            .await
            .unwrap();
        assert_eq!(admitted.generation_id(), before);
        let workflow = admitted.workflow().clone();
        assert_eq!((workflow.id.as_str(), workflow.version.as_str()), ("gated", "1"));

        let executed = s.approve(&action).await;
        assert_includes(&executed, json!({ "status": "executed", "outcome": "ok" }));

        // A new configuration generation is active, with the published version; the draft is gone.
        let after = s.generations.current().snapshot.id.clone();
        assert_ne!(after, before);
        assert_eq!(s.active().version, "2");
        assert_eq!(s.active().name, RENAMED);
        assert_eq!(s.file(), text);
        assert_eq!(s.draft().await, None);
        let receipt = PublishReceipt {
            workflow_id: "gated".to_owned(),
            version: "2".to_owned(),
            activation: "applied".to_owned(),
            generation: after.clone(),
        };
        assert_eq!(parse_publish_receipt(executed["receipt"].as_str()), Some(receipt));

        // The launch admitted before keeps its generation and version.
        let recorded = RecordedLaunch {
            generation_id: before.clone(),
            workflow: workflow.clone(),
        };
        let kept = s.generations.restore_direct_launch(recorded).await.unwrap();
        assert_eq!((kept.generation_id(), kept.workflow()), (before.as_str(), &workflow));

        // Made as the person, with `via` naming the publish action.
        let audited = to_value(&*s.on.daemon.audit.records.borrow());
        let mut audited = audited.as_array().unwrap().iter();
        let made = audited.find(|record| record["operation"] == "workflowDrafts.publish");
        let expected = json!({
            "transport": "coordinator",
            "outcome": "succeeded",
            "via": { "coordinator": s.thread, "action": action },
        });
        assert_includes(made.expect("the publish's record"), expected);
        // The agent hears what was published and that the generation is active.
        s.then(vec![say("Done.")]);
        s.turn("go on").await;
        let prompt = s.script.record(0).prompts.borrow().last().unwrap().clone();
        assert!(prompt.contains("workflow gated published as version 2"), "{prompt}");
        let active = format!("configuration generation {after} is active");
        assert!(prompt.contains(&active), "{prompt}");
    });
}

#[test]
fn refuses_with_nothing_proposed_a_publish_with_no_approved_draft_or_with_a_token_that_is_not_the_reviews_now() {
    let _coordinator = coordinator_on();
    local(async {
        let publish = |revision: i64| {
            let args = json!({ "workflowId": "gated", "expectedRevision": revision, "reviewToken": "x" });
            call("publish_workflow_draft", args)
        };
        let s = Publishing::playing(vec![vec![publish(0)], vec![open()]]).await;
        s.turn("publish gated").await;
        let error = s.answer(0)["error"].clone();
        assert_eq!(error["code"], "AUTH_FORBIDDEN");
        let message = error["message"].as_str().unwrap();
        assert!(message.contains("open_workflow_draft"), "{message}");
        assert_eq!(s.actions().await, []);

        s.turn("open gated").await;
        assert_includes(&s.approve(&s.waits(1)).await, json!({ "outcome": "ok" }));
        // A token from no review.
        let mut steps = edit_and_review(rename());
        steps.push(publish(1));
        s.then(steps);
        s.turn("rename, review, publish").await;
        let stale = s.answer(4)["error"].clone();
        assert_eq!(stale["code"], "CONFIG_STALE");
        let message = stale["message"].as_str().unwrap();
        assert!(message.contains("review_workflow_draft again"), "{message}");
        // Only the open was ever an action; nothing was written to the workflow.
        let asked: Vec<String> = s.actions().await.into_iter().map(|action| action.tool).collect();
        assert_eq!(asked, ["open_workflow_draft"]);
        assert_eq!(s.file(), GATED);
    });
}

#[test]
fn refuses_at_approval_writing_nothing_a_draft_edited_since_the_review() {
    let _coordinator = coordinator_on();
    local(async {
        let (s, _, action) = Publishing::proposed().await;
        let ops = json!([{ "op": "setWorkflow", "name": "Edited by hand" }]);
        let edit = json!({ "workflowId": "gated", "expectedRevision": 1, "ops": ops });
        s.call("workflowDrafts.apply", edit).await.unwrap();
        let refused = s.approve(&action).await;
        assert_includes(&refused, json!({ "outcome": "failed", "code": "CONFIG_STALE" }));
        assert_eq!(s.file(), GATED);
        assert_eq!(s.draft().await.unwrap().revision, 2);
    });
}

#[test]
fn refuses_at_the_effect_boundary_a_draft_discarded_and_made_again_to_the_same_bytes_not_the_draft_reviewed() {
    let _coordinator = coordinator_on();
    local(async {
        let (s, review, action) = Publishing::proposed().await;
        // Discarded, opened again and edited to the same revision and bytes: the same review token, but
        // not the draft the person reviewed.
        let at = |revision: i64| json!({ "workflowId": "gated", "expectedRevision": revision });
        s.call("workflowDrafts.discard", at(1)).await.unwrap();
        tokio::time::sleep(Duration::from_millis(5)).await;
        s.call("workflowDrafts.open", json!({ "workflowId": "gated" }))
            .await
            .unwrap();
        let edit = json!({ "workflowId": "gated", "expectedRevision": 0, "ops": [rename()] });
        s.call("workflowDrafts.apply", edit).await.unwrap();
        let again = s.call("workflowDrafts.review", at(1)).await.unwrap();
        assert_eq!(again["reviewToken"], review["reviewToken"]);
        let refused = s.approve(&action).await;
        let expected = json!({ "outcome": "failed", "code": "DRAFT_REPLACED", "attempted": false });
        assert_includes(&refused, expected);
        // The agent hears that nothing was published, and why.
        s.then(vec![say("Understood.")]);
        s.turn("what happened?").await;
        let prompt = s.script.record(0).prompts.borrow().last().unwrap().clone();
        let told = "approved, but not published: the draft is not the one the person reviewed";
        assert!(prompt.contains(told), "{prompt}");
        assert_eq!(s.file(), GATED);
        assert_eq!(s.draft().await.unwrap().revision, 1);
        let audited = to_value(&*s.on.daemon.audit.records.borrow());
        let mut audited = audited.as_array().unwrap().iter();
        assert!(
            audited.all(|record| record["operation"] != "workflowDrafts.publish" || record["outcome"] != "succeeded")
        );
    });
}

#[test]
fn refuses_inside_publish_writing_nothing_when_the_approvers_credential_is_revoked_while_it_waits() {
    let _coordinator = coordinator_on();
    local(async {
        let (s, _, action) = Publishing::proposed().await;
        let credentials = s.on.daemon.credentials.clone();
        let approver = credentials.authenticate(&s.on.owner).unwrap().credential_id.unwrap();
        s.while_publish_waits(move || {
            // These credentials are in memory: nothing is awaited.
            let revoked = credentials.revoke(&approver).now_or_never();
            assert!(revoked.expect("a credential in memory").unwrap());
        });
        // The answer is refused too: the approver's credential is gone.
        let params = json!({
            "threadId": s.thread,
            "actionId": action,
            "decision": "approve",
            "argsDigest": s.action(&action).await.args_digest,
        });
        _ = s.call("coordinator.actions.decide", params).await;
        // The guard's own authority check inside publish refuses before anything is written.
        let expected = json!({
            "status": "executed", "outcome": "failed", "code": "AUTH_INVALID", "attempted": false,
        });
        assert_includes(&s.recorded(&action).await, expected);
        assert_eq!(s.file(), GATED);
        assert_eq!(s.active().version, "1");
    });
}

#[test]
fn refuses_at_the_effect_boundary_writing_nothing_when_the_approvals_stop_offering_it_while_publish_waits() {
    let _coordinator = coordinator_on();
    local(async {
        let (s, _, action) = Publishing::proposed().await;
        let section = s.section.clone();
        s.while_publish_waits(move || section.borrow_mut().approvals = Some(denying_changes()));
        s.approve(&action).await;
        let expected = json!({
            "status": "executed", "outcome": "failed", "code": "AUTH_FORBIDDEN", "attempted": false,
        });
        assert_includes(&s.recorded(&action).await, expected);
        assert_eq!(s.file(), GATED);
        assert_eq!(s.draft().await.unwrap().revision, 1);
    });
}

#[test]
fn shows_and_binds_a_starters_new_template_and_its_layout_and_writes_exactly_those() {
    const HELLO: &str = "---\nid: mine/hello\n---\nHello from the starter.\n";
    let _coordinator = coordinator_on();
    local(async {
        let starter = json!({
            "kind": "starter",
            "starterId": "hello-starter",
            "text": GATED.replace("id: gated", "id: hello-starter"),
            "templates": [{ "id": "mine/hello", "text": HELLO }],
        });
        let create = json!({ "workflowId": "fresh", "name": "Fresh", "from": starter });
        let edit = json!({ "workflowId": "fresh", "expectedRevision": 0, "ops": [place()] });
        let review = json!({ "workflowId": "fresh", "expectedRevision": 1 });
        let turns = vec![
            vec![call("create_workflow_draft", create)],
            vec![call("edit_workflow_draft", edit), call("review_workflow_draft", review)],
        ];
        let config = "workflows: ['workflows/*.yaml']\ntemplates: ['templates/**/*.md']\n";
        let s = Publishing::configured(config, turns).await;
        s.turn("make it from the starter").await;
        assert_includes(&s.approve(&s.waits(0)).await, json!({ "outcome": "ok" }));
        s.turn("place a node and review").await;
        let review = s.answer(2);
        let action = s.ask_to_publish("fresh", &review, 3).await;
        let stored = s.stored(&action).await;
        // The card's arguments hold the template's whole text and the layout it writes; the approval
        // binds them by digest.
        let after = &stored.writes.layout.after;
        assert!(after.contains("\"x\": 120"), "{after}");
        let expected = json!({
            "path": "workflows/fresh.yaml",
            "templates": [{ "id": "mine/hello", "path": "templates/mine/hello.md", "text": HELLO }],
            "layout": { "path": "workflows/.layout/fresh.json", "before": null, "after": after },
        });
        assert_eq!(to_value(&stored.writes), expected);
        assert_eq!(review["writes"], expected);
        assert!(!s.workspace.join("templates").exists());

        let executed = s.approve(&action).await;
        assert_includes(&executed, json!({ "status": "executed", "outcome": "ok" }));
        // Exactly what the card showed, and nothing else.
        assert_eq!(s.workspace.read("workflows/fresh.yaml"), stored.text);
        assert_eq!(s.workspace.read("templates/mine/hello.md"), HELLO);
        assert_eq!(s.workspace.read("workflows/.layout/fresh.json"), *after);
        let made = std::fs::read_dir(s.workspace.join("templates/mine")).unwrap();
        let made: Vec<_> = made.map(|file| file.unwrap().file_name()).collect();
        assert_eq!(made, ["hello.md"]);
    });
}

#[test]
fn shows_and_binds_a_layout_only_change_the_layout_file_now_and_as_publish_writes_it() {
    let _coordinator = coordinator_on();
    local(async {
        let (s, action, before) = Publishing::layout_only().await;
        let stored = s.stored(&action).await;
        // The workflow's text changes only in its version; the layout is what the person approves.
        assert_eq!(stored.text, GATED.replace("version: \"1\"", "version: \"2\""));
        assert_eq!(stored.writes.templates, []);
        let layout = &stored.writes.layout;
        assert_eq!(layout.path, "workflows/.layout/gated.json");
        assert_eq!(layout.before, Some(before));
        let placed = json!({ "s": { "x": 1, "y": 2 }, "done": { "x": 120, "y": 40 } });
        let expected = json!({ "v": 1, "workflowId": "gated", "graphs": { "": placed } });
        assert_eq!(parse(&layout.after).unwrap(), expected);
        assert_includes(&s.approve(&action).await, json!({ "outcome": "ok" }));
        assert_eq!(s.layout(), layout.after);
    });
}

#[test]
fn refuses_overwriting_nothing_when_the_layout_file_changed_since_the_card_showed_it() {
    let _coordinator = coordinator_on();
    local(async {
        let (s, action, before) = Publishing::layout_only().await;
        let theirs = before.replace("\"x\": 1", "\"x\": 999");
        s.workspace.write("workflows/.layout/gated.json", &theirs);
        let refused = s.approve(&action).await;
        assert_includes(&refused, json!({ "outcome": "failed", "code": "CONFIG_STALE" }));
        assert_eq!(s.layout(), theirs);
        assert_eq!(s.file(), GATED);
    });
}

#[test]
fn refuses_a_new_workflow_at_the_effect_boundary_leaving_its_previously_absent_folder_absent() {
    let _coordinator = coordinator_on();
    local(async {
        let from = json!({ "kind": "workflow", "workflowId": "gated" });
        let create = json!({ "workflowId": "fresh", "name": "Fresh", "from": from });
        let review = json!({ "workflowId": "fresh", "expectedRevision": 0 });
        let turns = vec![
            vec![call("create_workflow_draft", create)],
            vec![call("review_workflow_draft", review)],
        ];
        // A new workflow goes in the first pattern's folder, which does not exist yet.
        let config = "workflows: ['flows/new/*.yaml', 'workflows/*.yaml']\ntemplates: []\n";
        let s = Publishing::configured(config, turns).await;
        s.turn("copy gated").await;
        assert_includes(&s.approve(&s.waits(0)).await, json!({ "outcome": "ok" }));
        s.turn("review it").await;
        let review = s.answer(1);
        assert_eq!(review["writes"]["path"], "flows/new/fresh.yaml");
        let action = s.ask_to_publish("fresh", &review, 2).await;
        // The approvals stop offering it while publish waits, past the guard's own checks.
        let section = s.section.clone();
        s.while_publish_waits(move || section.borrow_mut().approvals = Some(denying_changes()));
        s.approve(&action).await;
        let expected = json!({
            "status": "executed", "outcome": "failed", "code": "AUTH_FORBIDDEN", "attempted": false,
        });
        assert_includes(&s.recorded(&action).await, expected);
        assert!(!s.workspace.join("flows").exists());
    });
}
