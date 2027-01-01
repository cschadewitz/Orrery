//! packages/engine/test/config-generation.test.ts, hooks-generation-1933.test.ts, and the two cases
//! of peers-collaboration.test.ts that go through a generation.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;

use async_trait::async_trait;
use futures_util::future::join;
use orrery_admission::configuration_generation::*;
use orrery_admission::configuration_provenance::{configured_generation_secrets, launch_provenance};
use orrery_admission::launch::{CapturedLaunch, LaunchCheck, LaunchPurpose, LaunchSelection, Launches, RecordedLaunch};
use orrery_base::{ErrorCode, Json, JsonObject, LocalBoxFuture, OrreryError, Result, json};
use orrery_contracts::agents::{AgentRegistry, AgentRegistryConfig};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::only_features;
use orrery_core::hooks::run_hooks;
use orrery_core::template::{PromptTemplate, parse_prompt_template};
use orrery_core::workflow::parse_workflow;
use orrery_js::json::to_value;
use orrery_model::{
    AgentSelector, AgentSelectorRole, OrreryConfig, RunOverrides, RunOverridesModel, WorkflowDefinition, WorkflowGraph,
};
use orrery_peers::collaboration::workflow_collaboration;
use orrery_protocol::generated::config::{ConfigApplyResult, ConfigApplyResultOutcome, ConfigGenerationStatusState};
use orrery_run::generation::{GenerationMaterial, WorkflowIdentity, WorkspaceInputs};
use orrery_run::orchestrator::{InlineWorkflow, StartRunOptions};
use orrery_schema::Parse as _;
use orrery_store::{InMemoryWorkflowVersionStore, WorkflowVersionStore};
use orrery_testkit::local;
use pretty_assertions::assert_eq;

use ConfigApplyResultOutcome as Outcome;

fn definition(version: &str, prompt: &str) -> WorkflowDefinition {
    let text = format!(
        "
id: flow
name: Flow
version: '{version}'
start: start
nodes:
  start: {{type: start}}
  agent: {{type: agent, agent: {{role: builder}}, prompt: '{prompt}'}}
  done: {{type: end}}
edges:
  - {{from: start, to: agent}}
  - {{from: agent, to: done}}
"
    );
    parse_workflow(&text, "<inline>").unwrap()
}

fn first() -> WorkflowDefinition {
    definition("1", "initial")
}

fn named(id: &str) -> WorkflowDefinition {
    WorkflowDefinition {
        id: id.to_owned(),
        ..first()
    }
}

/// The configuration's text as `config()` of the TypeScript tests has it: parsed, defaults filled in.
fn config() -> Json {
    let raw = json!({
        "agents": [
            { "id": "a", "command": "test", "roles": ["builder"], "env": { "TOKEN": "credential-canary" }, "defaultModel": "first" },
            { "id": "b", "command": "test", "defaultModel": "second" },
        ],
        "roles": { "builder": "a" },
        "program": { "workflow": "flow", "itemWorkflow": "flow" },
    });
    to_value(&typed(&raw))
}

fn with(changes: Json) -> Json {
    let mut config = config();
    for (field, value) in changes.as_object().unwrap() {
        config[field] = value.clone();
    }
    config
}

fn typed(raw: &Json) -> OrreryConfig {
    parse_orrery_config(raw).unwrap()
}

fn registry(config: &OrreryConfig) -> Rc<AgentRegistry> {
    let config = AgentRegistryConfig {
        hosts: config.hosts.clone(),
        agents: config.agents.clone(),
        roles: config.roles.clone(),
        capabilities: config.capabilities.clone(),
        secrets: config.secrets.clone(),
    };
    let clock = orrery_base::system_clock();
    Rc::new(AgentRegistry::from_config(config, clock, None, orrery_hosts::create_host).unwrap())
}

fn assets(workflows: impl IntoIterator<Item = WorkflowDefinition>) -> GenerationAssets {
    GenerationAssets {
        workflows: workflows.into_iter().collect(),
        ..GenerationAssets::default()
    }
}

/// A store, a loader and an admission in one, each of which a test can look into.
#[derive(Default)]
struct World {
    records: RefCell<HashMap<String, Json>>,
    writes: Cell<usize>,
    fail_next_write: Cell<bool>,
    workflows: InMemoryWorkflowVersionStore,
    assets: RefCell<GenerationAssets>,
    calls: RefCell<Vec<(StartRunOptions, Rc<GenerationMaterial>)>>,
}

struct Seams(Rc<World>);

#[async_trait(?Send)]
impl GenerationStore for Seams {
    async fn get_generation(&self, id: &str) -> Result<Option<Json>> {
        Ok(self.0.records.borrow().get(id).cloned())
    }

    async fn put_generation(&self, id: &str, snapshot: Json) -> Result<()> {
        if self.0.fail_next_write.take() {
            return Err(OrreryError::plain("disk full"));
        }
        self.0.writes.set(self.0.writes.get() + 1);
        self.0.records.borrow_mut().insert(id.to_owned(), snapshot);
        Ok(())
    }
}

#[async_trait(?Send)]
impl GenerationAdmission for Seams {
    async fn validate_start_run(
        &self,
        options: StartRunOptions,
        generation: Rc<GenerationMaterial>,
    ) -> Result<LaunchCheck> {
        self.0.calls.borrow_mut().push((options, generation));
        Ok(LaunchCheck::default())
    }

    async fn start_run(&self, options: StartRunOptions, generation: Rc<GenerationMaterial>) -> Result<String> {
        self.0.calls.borrow_mut().push((options, generation));
        Ok("run".to_owned())
    }
}

impl World {
    fn new(assets: GenerationAssets) -> Rc<World> {
        Rc::new(World {
            assets: RefCell::new(assets),
            ..World::default()
        })
    }

    async fn boot(self: &Rc<Self>, config: &Json, saved_revision: &str) -> Result<ConfigurationGenerations> {
        let world = self.clone();
        let options = GenerationOptions {
            store: Rc::new(Seams(self.clone())),
            workflows: Rc::new(self.workflows.clone()),
            load_assets: Rc::new(move |_| {
                let assets = world.assets.borrow().clone();
                Box::pin(async move { Ok(assets) })
            }),
            admission: Rc::new(Seams(self.clone())),
            validate_custom_node: None,
            node_types: None,
            restore_plugin_executors: None,
        };
        ConfigurationGenerations::boot(options, &typed(config), saved_revision, None).await
    }

    async fn restart(self: &Rc<Self>) -> ConfigurationGenerations {
        self.boot(&with(json!({ "roles": { "builder": "b" } })), "two")
            .await
            .unwrap()
    }

    fn set_assets(&self, assets: GenerationAssets) {
        self.assets.replace(assets);
    }

    fn call(&self, index: usize) -> StartRunOptions {
        self.calls.borrow()[index].0.clone()
    }

    fn last_call(&self) -> StartRunOptions {
        self.calls.borrow().last().unwrap().0.clone()
    }

    /// The agent each call's generation gives the role `builder`.
    fn builders(&self) -> Vec<String> {
        self.calls
            .borrow()
            .iter()
            .map(|(_, material)| builder(material))
            .collect()
    }

    fn edit(&self, id: &str, edit: impl FnOnce(&mut Json)) {
        edit(self.records.borrow_mut().get_mut(id).unwrap());
    }
}

async fn fixture() -> (Rc<World>, ConfigurationGenerations) {
    fixture_with(assets([first()])).await
}

async fn fixture_with(assets: GenerationAssets) -> (Rc<World>, ConfigurationGenerations) {
    let world = World::new(assets);
    let generations = world.boot(&config(), "one").await.unwrap();
    (world, generations)
}

fn builder(material: &GenerationMaterial) -> String {
    let role = AgentSelector::Role(AgentSelectorRole {
        role: "builder".to_owned(),
    });
    material.agents.resolve(&role).unwrap().agent.id.clone()
}

fn id(generations: &ConfigurationGenerations) -> String {
    generations.current().snapshot.id.clone()
}

fn unchanged() -> LocalBoxFuture<'static, Result<()>> {
    Box::pin(async { Ok(()) })
}

async fn apply(
    generations: &ConfigurationGenerations,
    raw: &Json,
    revision: &str,
    expected: &str,
) -> Result<ConfigApplyResult> {
    generations
        .apply(Some(raw), revision, expected, false, &unchanged)
        .await
}

/// `apply` that only validates.
async fn validated(generations: &ConfigurationGenerations, raw: &Json, revision: &str) -> ConfigApplyResult {
    let expected = id(generations);
    let result = generations.apply(Some(raw), revision, &expected, true, &unchanged);
    result.await.unwrap()
}

async fn applied(generations: &ConfigurationGenerations, raw: &Json, revision: &str) -> ConfigApplyResult {
    let result = apply(generations, raw, revision, &id(generations)).await.unwrap();
    assert_eq!(result.outcome, Outcome::Applied, "{:?}", result.validation);
    result
}

fn vars(vars: Json) -> StartRunOptions {
    StartRunOptions {
        vars: Some(vars.as_object().unwrap().clone()),
        ..StartRunOptions::default()
    }
}

fn error<T>(result: Result<T>) -> ErrorCode {
    result.err().expect("a refusal").code().clone()
}

fn paths(result: &ConfigApplyResult) -> Vec<&str> {
    let errors = result.validation.errors.iter();
    errors.map(|error| error.path.as_str()).collect()
}

fn recorded(launch: &Rc<dyn CapturedLaunch>) -> RecordedLaunch {
    RecordedLaunch {
        generation_id: launch.generation_id().to_owned(),
        workflow: launch.workflow().clone(),
    }
}

#[test]
fn only_an_injected_item_workflow_is_called_the_configurations() {
    local(async {
        let (world, generations) = fixture().await;
        let launch = generations.capture_launch(LaunchSelection::request()).await.unwrap();
        launch.validate_start_run(vars(json!({}))).await.unwrap();
        assert_eq!(world.last_call().vars, vars(json!({ "itemWorkflow": "flow" })).vars);
        assert!(world.last_call().item_workflow_from_config);
        let own = vars(json!({ "itemWorkflow": "flow" }));
        launch.validate_start_run(own.clone()).await.unwrap();
        assert_eq!(world.last_call().vars, own.vars);
        assert!(!world.last_call().item_workflow_from_config);
        let missing = vars(json!({ "itemWorkflow": "missing" }));
        let refused = launch.validate_start_run(missing.clone()).await;
        assert_eq!(error(refused), ErrorCode::WorkflowNotFound);
        assert_eq!(error(launch.start_run(missing).await), ErrorCode::WorkflowNotFound);
        assert_eq!(world.calls.borrow().len(), 2);
        let direct = generations
            .capture_launch(LaunchSelection::workflow("flow"))
            .await
            .unwrap();
        let caller = vars(json!({ "itemWorkflow": "caller" }));
        direct.validate_start_run(caller).await.unwrap();
        assert!(!world.last_call().item_workflow_from_config);
    });
}

#[test]
fn saved_validated_activated_and_restart_only_changes_differ() {
    local(async {
        let (world, generations) = fixture().await;
        let initial = id(&generations);
        let candidate = with(json!({ "roles": { "builder": "b" } }));
        let status = generations.status(Some(&candidate), "two");
        assert_eq!(status.state, ConfigGenerationStatusState::Pending);
        assert_eq!(status.active_generation, initial);
        assert_eq!(
            validated(&generations, &candidate, "two").await.outcome,
            Outcome::Validated
        );
        assert_eq!(world.writes.get(), 1);
        assert_eq!(id(&generations), initial);
        let status = applied(&generations, &candidate, "two").await.status;
        assert_eq!(status.state, ConfigGenerationStatusState::Active);
        assert_eq!(status.active_revision, "two");
        assert_ne!(status.active_generation, initial);
        let again = apply(&generations, &candidate, "two", &status.active_generation).await;
        assert_eq!(again.unwrap().outcome, Outcome::Unchanged);
        let elsewhere = with(json!({ "roles": { "builder": "b" }, "storeDir": "elsewhere" }));
        let restart = apply(&generations, &elsewhere, "three", &status.active_generation).await;
        let restart = restart.unwrap();
        assert_eq!(restart.outcome, Outcome::RestartRequired);
        assert_eq!(restart.status.restart_required, ["storeDir"]);
        assert_eq!(id(&generations), status.active_generation);
    });
}

#[test]
fn new_settings_and_security_and_transport_changes_need_a_restart() {
    let before = json!({ "roles": {}, "agents": [], "hosts": [] });
    let after = json!({ "roles": { "builder": "x" }, "agents": ["x"], "hosts": ["y"], "auth": {} });
    assert_eq!(restart_required(&before, &after), ["agents", "auth", "hosts"]);
}

#[test]
fn unknown_fields_are_refused_and_not_lost() {
    local(async {
        let (_, generations) = fixture().await;
        let raw = with(json!({ "network": { "token": "credential-canary" } }));
        let result = apply(&generations, &raw, "two", &id(&generations)).await.unwrap();
        assert_eq!(result.outcome, Outcome::RestartRequired);
        assert_eq!(result.status.restart_required, ["network"]);
        assert!(!to_value(&result).to_string().contains("credential-canary"));
    });
}

#[test]
fn a_generation_cannot_be_changed_and_nested_unknown_settings_are_refused() {
    local(async {
        let (_, generations) = fixture().await;
        let current = generations.current();
        let refused = current.agents.map_role("builder".to_owned(), "b".to_owned());
        assert_eq!(
            refused.err().unwrap().message(),
            "configuration generation registries are immutable"
        );
        let mut raw = config();
        raw["program"]["futureSetting"] = json!("credential-canary");
        let status = generations.status(Some(&raw), "two");
        assert_eq!(status.restart_required, ["program.futureSetting"]);
        let raw = with(json!({ "roles": { "builder": "missing" } }));
        let invalid = apply(&generations, &raw, "two", &id(&generations)).await.unwrap();
        assert_eq!(invalid.outcome, Outcome::Invalid);
        assert_eq!(paths(&invalid), ["roles.builder"]);
    });
}

#[test]
fn a_failed_validation_or_a_version_used_again_activates_nothing() {
    local(async {
        let (world, generations) = fixture().await;
        let initial = id(&generations);
        let bad = json!({ "agents": "credential-canary" });
        let result = apply(&generations, &bad, "bad", &initial).await.unwrap();
        assert_eq!(result.outcome, Outcome::Invalid);
        assert_eq!(paths(&result), ["agents"]);
        world.set_assets(assets([definition("1", "changed")]));
        let result = apply(&generations, &config(), "one", &initial).await.unwrap();
        assert_eq!(result.outcome, Outcome::Invalid);
        assert_eq!(paths(&result), ["workflows.flow.version"]);
        assert!(!to_value(&result).to_string().contains("credential-canary"));
        assert_eq!(id(&generations), initial);
    });
}

#[test]
fn a_launch_keeps_its_generation_across_an_apply() {
    local(async {
        let (world, generations) = fixture().await;
        let old = generations.capture_launch(LaunchSelection::request()).await.unwrap();
        assert_eq!(world.writes.get(), 1);
        world.set_assets(assets([definition("2", "initial")]));
        applied(&generations, &with(json!({ "roles": { "builder": "b" } })), "two").await;
        old.validate_start_run(vars(json!({ "input": "x" }))).await.unwrap();
        old.start_run(vars(json!({ "input": "x" }))).await.unwrap();
        let next = generations
            .capture_launch(LaunchSelection::workflow("flow"))
            .await
            .unwrap();
        next.start_run(StartRunOptions::default()).await.unwrap();
        assert_eq!(world.builders(), ["a", "a", "b"]);
        let call = world.call(0);
        assert_eq!(call.workflow_id.as_deref(), Some("flow"));
        assert_eq!(call.workflow_version.as_deref(), Some("1"));
        assert_eq!(call.expected_workflow_revision, Some(old.workflow().revision.clone()));
        assert_eq!(next.workflow().version, "2");
        assert_ne!(next.generation_id(), old.generation_id());
    });
}

/// The generation a start that names `before` is captured from.
async fn started(generations: &ConfigurationGenerations, before: &str) -> Result<String> {
    started_by(generations, before, true).await
}

async fn started_by(generations: &ConfigurationGenerations, before: &str, across_restart: bool) -> Result<String> {
    let selection = LaunchSelection {
        expected_config_generation: Some(before.to_owned()),
        across_restart,
        ..LaunchSelection::workflow("flow")
    };
    let launch = generations.capture_launch(selection).await?;
    Ok(launch.generation_id().to_owned())
}

#[test]
fn a_start_proposed_before_a_restart_is_captured_from_the_same_configuration_in_use_now() {
    local(async {
        let (world, generations) = fixture().await;
        let before = generations.current().snapshot.id.clone();
        let next = world.boot(&config(), "one").await.unwrap();
        let now = next.current().snapshot.id.clone();
        assert_ne!(now, before);
        assert_eq!(started(&next, &before).await.unwrap(), now);
        // Only for a start that says it may be from before a restart: anyone else reads the one in use first.
        let refused = started_by(&next, &before, false).await;
        assert_eq!(error(refused), ErrorCode::ConfigStale);
    });
}

#[test]
fn a_start_proposed_before_a_restart_is_refused_once_anything_recorded_changed() {
    local(async {
        let (world, generations) = fixture().await;
        let before = generations.current().snapshot.id.clone();
        let refused = async |next: ConfigurationGenerations| {
            assert_eq!(error(started(&next, &before).await), ErrorCode::ConfigStale);
        };
        let again = async || world.boot(&config(), "one").await.unwrap();
        refused(world.restart().await).await;
        world.set_assets(assets([definition("2", "initial")]));
        refused(again().await).await;
        let added = parse_prompt_template("---\nid: added\n---\nhello", None).unwrap();
        world.set_assets(GenerationAssets {
            templates: vec![added],
            ..assets([first()])
        });
        refused(again().await).await;
        world.set_assets(assets([first()]));
        world.records.borrow_mut().get_mut(&before).unwrap()["savedRevision"] = json!("edited");
        refused(again().await).await;
        world.records.borrow_mut().remove(&before);
        refused(again().await).await;
    });
}

#[test]
fn a_start_proposed_before_a_restart_needs_the_same_runtime_as_its_loader_reports_it() {
    local(async {
        for (first_told, second_told, same) in [
            (Some("sha-a"), Some("sha-a"), true),
            (Some("sha-a"), Some("sha-b"), false),
            (None, None, false),
        ] {
            let agents = registry(&typed(&config()));
            let loaded = |told: Option<&str>| GenerationAssets {
                agents: Some(agents.clone()),
                runtime_fingerprint: told.map(str::to_owned),
                ..assets([first()])
            };
            let world = World::new(loaded(first_told));
            let before = world
                .boot(&config(), "one")
                .await
                .unwrap()
                .current()
                .snapshot
                .id
                .clone();
            world.set_assets(loaded(second_told));
            let next = world.boot(&config(), "one").await.unwrap();
            let answer = started(&next, &before).await;
            match same {
                true => assert_eq!(answer.unwrap(), next.current().snapshot.id),
                false => assert_eq!(error(answer), ErrorCode::ConfigStale),
            }
        }
    });
}

#[test]
fn stale_guards_are_refused_and_no_other_workflow_gets_in() {
    local(async {
        let (world, generations) = fixture().await;
        let flow = LaunchSelection::workflow("flow");
        let stale = LaunchSelection {
            expected_config_generation: Some("stale".to_owned()),
            ..flow.clone()
        };
        assert_eq!(error(generations.capture_launch(stale).await), ErrorCode::ConfigStale);
        let changed = LaunchSelection {
            expected_workflow_revision: Some("stale".to_owned()),
            ..flow.clone()
        };
        let changed = generations.capture_launch(changed).await;
        assert_eq!(error(changed), ErrorCode::WorkflowInvalid);
        let unnamed = LaunchSelection {
            workflow_id: None,
            ..flow
        };
        let unnamed = generations.capture_launch(unnamed).await;
        assert_eq!(error(unnamed), ErrorCode::WorkflowNotFound);
        let captured = generations.capture_launch(LaunchSelection::request()).await.unwrap();
        let other = named("other");
        let smuggled = StartRunOptions {
            workflow_id: Some("other".to_owned()),
            inline: Some(InlineWorkflow {
                graph: Rc::new(WorkflowGraph {
                    start: other.start,
                    nodes: other.nodes,
                    edges: other.edges,
                }),
                id: other.id,
                version: None,
                capabilities: None,
            }),
            ..vars(json!({}))
        };
        captured.start_run(smuggled).await.unwrap();
        assert!(world.call(0).inline.is_none());
        assert_eq!(world.call(0).workflow_id.as_deref(), Some("flow"));
    });
}

#[test]
fn a_requests_own_item_workflow_wins_over_the_default() {
    local(async {
        let (world, generations) = fixture().await;
        world.set_assets(assets([first(), named("caller-choice")]));
        applied(&generations, &config(), "registered-choice").await;
        let captured = generations.capture_launch(LaunchSelection::request()).await.unwrap();
        captured.start_run(StartRunOptions::default()).await.unwrap();
        let own = vars(json!({ "itemWorkflow": "caller-choice" }));
        captured.start_run(own.clone()).await.unwrap();
        assert_eq!(world.call(0).vars, vars(json!({ "itemWorkflow": "flow" })).vars);
        assert_eq!(world.call(1).vars, own.vars);
    });
}

#[test]
fn one_of_two_applies_at_once_wins() {
    local(async {
        let (_, generations) = fixture().await;
        let initial = id(&generations);
        let config = config();
        let (one, other) = join(
            apply(&generations, &config, "two", &initial),
            apply(&generations, &config, "three", &initial),
        )
        .await;
        assert_eq!([one.is_ok(), other.is_ok()].iter().filter(|won| **won).count(), 1);
        assert_eq!(error(if one.is_ok() { other } else { one }), ErrorCode::ConfigStale);
    });
}

#[test]
fn listeners_hear_of_an_activation_and_of_changed_and_removed_workflows() {
    local(async {
        let (world, generations) = fixture().await;
        let heard: Rc<RefCell<Vec<GenerationChange>>> = Rc::default();
        let log = heard.clone();
        let subscription = generations.on_change(move |change| log.borrow_mut().push(change.clone()));
        validated(&generations, &config(), "one").await;
        assert_eq!(*heard.borrow(), []);
        let change = |id: &str, version: &str, removed| WorkflowChange {
            id: id.to_owned(),
            version: version.to_owned(),
            removed,
        };
        world.set_assets(assets([definition("2", "initial")]));
        let result = applied(&generations, &config(), "one").await;
        assert_eq!(
            *heard.borrow(),
            [GenerationChange {
                status: result.status,
                workflows: vec![change("flow", "2", false)],
            }]
        );
        world.set_assets(assets([named("replacement")]));
        let program = json!({ "program": { "workflow": "replacement", "itemWorkflow": "replacement" } });
        applied(&generations, &with(program), "one").await;
        assert_eq!(
            heard.borrow()[1].workflows,
            [change("replacement", "1", false), change("flow", "2", true)]
        );
        drop(subscription);
        world.set_assets(assets([first()]));
        applied(&generations, &config(), "two").await;
        assert_eq!(heard.borrow().len(), 2);
    });
}

#[test]
fn restoring_fails_without_the_generation_or_its_workflow() {
    local(async {
        let (world, generations) = fixture().await;
        let id = id(&generations);
        assert_eq!(builder(&generations.restore(&id).await.unwrap()), "a");
        world.edit(&id, |record| {
            record["workflows"] = json!([{ "id": "missing", "version": "1", "revision": "missing" }]);
        });
        assert_eq!(error(generations.restore(&id).await), ErrorCode::RunState);
        world.records.borrow_mut().remove(&id);
        assert_eq!(error(generations.restore(&id).await), ErrorCode::RunState);
        assert!(world.workflows.versions("flow").await.unwrap().is_empty());
    });
}

#[test]
fn a_failed_write_or_an_edit_meanwhile_replaces_nothing() {
    local(async {
        let (world, generations) = fixture().await;
        let initial = id(&generations);
        world.fail_next_write.set(true);
        let failed = apply(&generations, &config(), "two", &initial).await;
        assert_eq!(failed.err().unwrap().message(), "disk full");
        assert_eq!(id(&generations), initial);
        let edited =
            || -> LocalBoxFuture<'static, Result<()>> { Box::pin(async { Err(OrreryError::plain("external edit")) }) };
        let failed = generations
            .apply(Some(&config()), "two", &initial, false, &edited)
            .await;
        assert_eq!(failed.err().unwrap().message(), "external edit");
        assert_eq!(id(&generations), initial);
    });
}

fn template(text: &str) -> PromptTemplate {
    parse_prompt_template(text, None).unwrap()
}

fn object(value: Json) -> JsonObject {
    value.as_object().unwrap().clone()
}

#[test]
fn provenance_says_where_each_choice_came_from_and_withholds_every_value() {
    local(async {
        let (world, generations) = fixture().await;
        world.set_assets(GenerationAssets {
            templates: vec![template("---\nid: pack/prompt\n---\ncredential-canary")],
            ..assets([definition("2", "initial")])
        });
        applied(&generations, &config(), "two").await;
        let overrides = RunOverrides {
            roles: Some([("builder".to_owned(), "b".to_owned())].into_iter().collect()),
            model: Some(RunOverridesModel::String("chosen".to_owned())),
            template_pack: Some("pack".to_owned()),
            ..RunOverrides::default()
        };
        let provenance = launch_provenance(
            &generations.current(),
            &first(),
            &object(json!({ "secret": "credential-canary", "artifact": "art_inaccessible" })),
            &object(json!({ "secret": "credential-canary" })),
            Some(&overrides),
            false,
        );
        let provenance = to_value(&provenance.unwrap());
        let selection = &provenance["selections"][0];
        assert_eq!(
            selection["agent"],
            json!({ "value": "b", "source": "run.overrides.roles" })
        );
        assert_eq!(
            selection["model"],
            json!({ "value": "chosen", "source": "run.overrides.model" })
        );
        assert_eq!(selection["host"], json!({ "value": "local", "source": "agent.hostId" }));
        assert_eq!(
            provenance["inputs"],
            json!([
                { "name": "secret", "source": "caller", "value": "[REDACTED]" },
                { "name": "artifact", "source": "workflow", "value": "[REDACTED]" },
            ])
        );
        let text = provenance.to_string();
        assert!(!text.contains("credential-canary") && !text.contains("art_inaccessible"));
    });
}

/// Each template that a prompt includes, and those they include, by content.
#[test]
fn provenance_names_a_prompts_template_and_every_partial_once() {
    local(async {
        let (world, generations) = fixture().await;
        let mut workflow = to_value(&definition("2", "initial"));
        workflow["nodes"]["agent"] = json!({ "type": "agent", "agent": { "role": "builder" }, "template": "prompt" });
        let workflow = WorkflowDefinition::parse(&workflow).unwrap();
        world.set_assets(GenerationAssets {
            templates: vec![
                template("---\nid: prompt\n---\n{{> one}} {{> two}}"),
                template("---\nid: one\n---\n{{> two}}"),
                template("---\nid: two\n---\nbody"),
            ],
            ..assets([workflow.clone()])
        });
        applied(&generations, &config(), "two").await;
        let nothing = JsonObject::new();
        let provenance = launch_provenance(&generations.current(), &workflow, &nothing, &nothing, None, false);
        let template = provenance.unwrap().selections.remove(0).template.unwrap();
        assert_eq!(
            (template.value.as_str(), template.source.as_str()),
            ("prompt", "workflow.template")
        );
        assert_eq!(template.revision.unwrap().len(), 64);
        let partials: Vec<String> = template
            .partials
            .unwrap()
            .into_iter()
            .map(|partial| partial.id)
            .collect();
        assert_eq!(partials, ["one", "two"]);
    });
}

#[test]
fn a_program_workflow_cannot_be_taken_away() {
    local(async {
        for (field, other) in [("workflow", "itemWorkflow"), ("itemWorkflow", "workflow")] {
            let (world, generations) = fixture().await;
            let initial = generations.current();
            world.set_assets(assets([named("replacement")]));
            let mut candidate = with(json!({ "workflows": [] }));
            candidate["program"][other] = json!("replacement");
            for validate_only in [true, false] {
                let expected = &initial.snapshot.id;
                let result = generations.apply(Some(&candidate), "two", expected, validate_only, &unchanged);
                let result = result.await.unwrap();
                assert_eq!(result.outcome, Outcome::Invalid);
                assert_eq!(paths(&result), [format!("program.{field}")]);
                assert!(Rc::ptr_eq(&generations.current(), &initial));
                assert_eq!(world.writes.get(), 1);
            }
        }
    });
}

#[test]
fn a_requests_admission_is_recovered_after_a_restart() {
    local(async {
        let (world, generations) = fixture().await;
        let original = generations.capture_launch(LaunchSelection::request()).await.unwrap();
        let next = world.restart().await;
        let guarded = LaunchSelection {
            expected_config_generation: Some(original.generation_id().to_owned()),
            ..LaunchSelection::request()
        };
        assert_eq!(error(next.capture_launch(guarded).await), ErrorCode::ConfigStale);
        let recovered = next.restore_launch(recorded(&original), "req-original").await.unwrap();
        recovered.validate_start_run(StartRunOptions::default()).await.unwrap();
        recovered.start_run(StartRunOptions::default()).await.unwrap();
        assert_eq!(world.builders(), ["a", "a"]);
        assert_eq!(world.call(1).request_id.as_deref(), Some("req-original"));
        assert_eq!(
            world.call(1).workflow_version,
            Some(original.workflow().version.clone())
        );
        let other = StartRunOptions {
            request_id: Some("other".to_owned()),
            ..StartRunOptions::default()
        };
        assert_eq!(error(recovered.start_run(other).await), ErrorCode::RunState);
        let corrupt = RecordedLaunch {
            workflow: WorkflowIdentity {
                revision: "corrupt".to_owned(),
                ..original.workflow().clone()
            },
            ..recorded(&original)
        };
        let corrupt = next.restore_launch(corrupt, "req-original").await;
        assert_eq!(error(corrupt), ErrorCode::WorkflowInvalid);
        world.records.borrow_mut().remove(original.generation_id());
        let gone = next.restore_launch(recorded(&original), "req-original").await;
        assert_eq!(error(gone), ErrorCode::RunState);
    });
}

fn bound(agents: &Rc<AgentRegistry>, fingerprint: Option<&str>) -> GenerationAssets {
    GenerationAssets {
        agents: Some(agents.clone()),
        runtime_fingerprint: fingerprint.map(str::to_owned),
        ..assets([first()])
    }
}

#[test]
fn a_plugins_registrations_stay_and_another_provider_cannot_restore_them() {
    local(async {
        let agents = registry(&typed(&config()));
        agents.map_role("builder".to_owned(), "b".to_owned()).unwrap();
        let (world, generations) = fixture_with(bound(&agents, None)).await;
        let id = id(&generations);
        agents.map_role("builder".to_owned(), "a".to_owned()).unwrap();
        let mut changed = typed(&config()).agents.remove(1);
        changed.command = "changed-after-capture".to_owned();
        agents.add_agent(changed).unwrap();
        let restored = generations.restore(&id).await.unwrap();
        let agent = restored
            .agents
            .resolve(&AgentSelector::String("b".to_owned()))
            .unwrap()
            .agent;
        assert_eq!((builder(&restored).as_str(), agent.command.as_str()), ("b", "test"));
        let current = generations.current().agents.host("local").unwrap();
        assert!(Rc::ptr_eq(&current, &agents.host("local").unwrap()));
        let next = world.restart().await;
        assert_eq!(error(next.restore(&id).await), ErrorCode::RunState);
        world.edit(&id, |record| {
            record.as_object_mut().unwrap().shift_remove("effectiveAgents");
        });
        assert_eq!(error(generations.restore(&id).await), ErrorCode::RunState);
    });
}

#[test]
fn a_later_provider_restores_plugin_material_only_for_the_same_runtime() {
    local(async {
        let own = registry(&typed(&config()));
        let (world, generations) = fixture_with(bound(&own, Some("plugins-a"))).await;
        let id = id(&generations);
        let same = registry(&typed(&config()));
        same.map_role("builder".to_owned(), "b".to_owned()).unwrap();
        world.set_assets(bound(&same, Some("plugins-a")));
        let restored = world.restart().await.restore(&id).await.unwrap();
        // Executable hosts come from the matching boot; recorded specs and roles still win.
        assert_eq!(builder(&restored), "a");
        let host = restored.agents.host("local").unwrap();
        assert!(Rc::ptr_eq(&host, &same.host("local").unwrap()));
        let extra = registry(&typed(&config()));
        let host = orrery_js::json::from_value(json!({ "id": "plugin-host", "type": "local" })).unwrap();
        extra.add_host(orrery_hosts::create_host(host)).unwrap();
        for other in [
            bound(&registry(&typed(&config())), Some("plugins-b")),
            bound(&registry(&typed(&config())), None),
            bound(&extra, Some("plugins-a")),
        ] {
            world.set_assets(other);
            let later = world.restart().await;
            assert_eq!(error(later.restore(&id).await), ErrorCode::RunState);
        }
    });
}

#[test]
fn a_boot_takes_a_workflow_edited_in_place_and_keeps_each_catalog() {
    local(async {
        let (world, generations) = fixture().await;
        let original = id(&generations);
        world.set_assets(assets([definition("1", "edited")]));
        let next = world.restart().await;
        assert!(world.workflows.versions("flow").await.unwrap().is_empty());
        let flow =
            |material: Rc<GenerationMaterial>| WorkflowDefinition::clone(material.workflows.get("flow").unwrap());
        assert_eq!(flow(next.restore(&original).await.unwrap()), first());
        assert_eq!(flow(next.restore(&id(&next)).await.unwrap()), definition("1", "edited"));
        let latest = LaunchSelection::workflow("flow");
        next.capture_launch(latest.clone()).await.unwrap();
        // An actual earlier launch's version pin changes admission, never boot/recovery.
        world.workflows.put(&first()).await.unwrap();
        let again = world.restart().await;
        assert_eq!(
            error(again.capture_launch(latest.clone()).await),
            ErrorCode::WorkflowInvalid
        );
        let pinned = LaunchSelection {
            workflow_version: Some("1".to_owned()),
            ..latest
        };
        again.capture_launch(pinned).await.unwrap();
        assert_eq!(flow(again.restore(&original).await.unwrap()), first());
    });
}

#[test]
fn a_snapshot_without_definitions_uses_the_version_store_and_a_changed_one_is_refused() {
    local(async {
        let (world, generations) = fixture().await;
        let id = id(&generations);
        let original = world.records.borrow()[&id].clone();
        world.edit(&id, |record| {
            record.as_object_mut().unwrap().shift_remove("workflowDefinitions");
        });
        assert_eq!(error(generations.restore(&id).await), ErrorCode::RunState);
        world.workflows.put(&first()).await.unwrap();
        let restored = generations.restore(&id).await.unwrap();
        assert_eq!(**restored.workflows.get("flow").unwrap(), first());
        for definitions in [vec![], vec![definition("1", "tampered")], vec![named("other")]] {
            let mut changed = original.clone();
            changed["workflowDefinitions"] = to_value(&definitions);
            world.records.borrow_mut().insert(id.clone(), changed);
            assert_eq!(error(generations.restore(&id).await), ErrorCode::RunState);
        }
    });
}

/// The needles of one agent's configuration.
async fn needles(agent: Json) -> Vec<String> {
    let (_, generations) = fixture().await;
    let material = GenerationMaterial {
        agents: registry(&typed(&json!({ "agents": [agent] }))),
        ..(*generations.current()).clone()
    };
    configured_generation_secrets(&material)
}

#[test]
fn configured_credentials_are_collected_and_transport_words_are_not() {
    local(async {
        let secrets = needles(json!({
            "id": "worker",
            "command": "agent",
            "args": ["acp", "--api-key=arg-canary", "--password", "pass-canary", "ghp_1234567890abcdefghij"],
            "env": {
                "FORCE_COLOR": "1",
                "MODE": "mcp",
                "API_TOKEN": "env-canary",
                "URL": "https://user:url-canary@example.com/?api_key=query-canary",
            },
            "mcpServers": [{
                "name": "tools",
                "command": "tool",
                "args": [
                    "mcp",
                    "--auth-token",
                    "mcp-arg-canary",
                    "Authorization: Bearer bearer-canary",
                    "X-Api-Key: header-canary",
                ],
                "env": { "SECRET": "mcp-env-canary", "FORCE_COLOR": "1" },
            }],
        }))
        .await;
        // As packages/engine/src/configuration-provenance.ts gives them for this agent.
        assert_eq!(
            secrets,
            [
                "env-canary",
                "https://user:url-canary@example.com/?api_key=query-canary",
                "url-canary",
                "query-canary",
                "arg-canary",
                "pass-canary",
                "ghp_1234567890abcdefghij",
                "mcp-env-canary",
                "mcp-arg-canary",
                "bearer-canary",
                "Bearer bearer-canary",
                "header-canary",
            ]
        );
    });
}

#[test]
fn a_name_that_describes_a_credential_is_no_needle_and_a_short_credential_is() {
    local(async {
        let secrets = needles(json!({
            "id": "worker",
            "command": "agent",
            "args": [
                "--no-auth",
                "serve",
                "--token-file",
                "/home/u/x.json",
                "--name",
                "basic worker",
                "--password",
                "tiny",
                "Basic dXNlcjpwYXNz",
                "--api-token",
                "/actual/credential",
            ],
            "env": {
                "AUTH_MODE": "oauth",
                "PASSWORD_PROMPT": "true",
                "AUTH_ENABLED": "false",
                "TOKEN": "1",
                "TOKEN_FILE": "ghp_1234567890abcdefghij",
            },
        }))
        .await;
        let mut sorted = secrets;
        sorted.sort();
        assert_eq!(
            sorted,
            [
                "/actual/credential",
                "1",
                "dXNlcjpwYXNz",
                "ghp_1234567890abcdefghij",
                "tiny"
            ]
        );
    });
}

/// Hooks are part of the generation (#1933).
mod hooks {
    use pretty_assertions::assert_eq;

    use super::*;

    struct Dirs {
        temp: tempfile::TempDir,
        base: String,
    }

    impl Dirs {
        fn new() -> Self {
            let temp = tempfile::tempdir().unwrap();
            let base = orrery_testkit::real_path(temp.path());
            for (dir, file) in [("workspace", "inside.sh"), ("hooks", "a.sh")] {
                std::fs::create_dir(base.join(dir)).unwrap();
                std::fs::write(base.join(dir).join(file), "#!/bin/sh\n").unwrap();
            }
            let base = base.to_str().unwrap().to_owned();
            Dirs { temp, base }
        }

        fn config(&self, id: &str, program: &str) -> Json {
            json!({
                "version": 3,
                "experimental": { "hooks": true },
                "program": { "workflow": "flow", "itemWorkflow": "flow" },
                "hooks": {
                    "http": { "allowedUrls": ["https://hooks.example.com/*"] },
                    "list": [{ "id": id, "event": "run.finished", "command": { "program": format!("{}/{program}", self.base) } }],
                },
            })
        }

        async fn boot(&self, id: &str) -> (Rc<World>, ConfigurationGenerations) {
            let world = World::new(GenerationAssets {
                workspace_inputs: Some(WorkspaceInputs {
                    config_dir: format!("{}/workspace", self.base),
                    kepler_task_dir: None,
                }),
                ..assets([workflow()])
            });
            let generations = world.boot(&self.config(id, "hooks/a.sh"), "one").await.unwrap();
            (world, generations)
        }
    }

    fn workflow() -> WorkflowDefinition {
        let text = r#"
id: flow
name: Flow
version: '1'
capabilities: { hooks: true }
hooks:
  - { id: flow-finished, event: run.finished, http: { url: "https://hooks.example.com/flow" } }
start: start
nodes:
  start: {type: start}
  set:
    type: set
    vars: { a: 1 }
    hooks:
      - { id: set-started, event: step.started, http: { url: "https://hooks.example.com/set" } }
  done: {type: end}
edges:
  - {from: start, to: set}
  - {from: set, to: done}
"#;
        parse_workflow(text, "<inline>").unwrap()
    }

    fn refs(material: &GenerationMaterial) -> Vec<String> {
        let hooks = material.snapshot.config.hooks.as_ref();
        let hooks = run_hooks(hooks, material.workflows.get("flow").unwrap());
        hooks.into_iter().map(|hook| hook.r#ref).collect()
    }

    #[test]
    fn a_run_keeps_the_hooks_of_its_own_generation() {
        local(async {
            let _on = only_features(&["hooks"]);
            let dirs = Dirs::new();
            let (world, generations) = dirs.boot("before").await;
            let earlier = generations
                .capture_launch(LaunchSelection::workflow("flow"))
                .await
                .unwrap();
            applied(&generations, &dirs.config("after", "hooks/a.sh"), "two").await;
            earlier.start_run(StartRunOptions::default()).await.unwrap();
            let later = generations
                .capture_launch(LaunchSelection::workflow("flow"))
                .await
                .unwrap();
            later.start_run(StartRunOptions::default()).await.unwrap();
            let own = ["workflow/flow/flow-finished", "node/flow/set/set-started"];
            let before = ["daemon/before", own[0], own[1]];
            assert_eq!(refs(&world.calls.borrow()[0].1), before);
            assert_eq!(refs(&world.calls.borrow()[1].1), ["daemon/after", own[0], own[1]]);
            // Recovery restores the recorded generation, never the current one.
            let restored = generations.restore(earlier.generation_id()).await.unwrap();
            assert_eq!(refs(&restored), before);
        });
    }

    #[test]
    fn a_program_inside_the_workspace_is_refused() {
        local(async {
            let _on = only_features(&["hooks"]);
            let dirs = Dirs::new();
            let (_, generations) = dirs.boot("a").await;
            let raw = dirs.config("a", "workspace/inside.sh");
            let result = validated(&generations, &raw, "two").await;
            assert_eq!(result.outcome, Outcome::Invalid);
            assert_eq!(paths(&result), ["hooks.list[0].command.program"]);
            assert!(result.validation.errors[0].message.contains("inside workspace.root"));
            assert!(!to_value(&result).to_string().contains(&dirs.base));
            drop(dirs.temp);
        });
    }

    #[test]
    fn a_generation_with_hooks_is_not_restored_with_the_flag_off() {
        local(async {
            let dirs = Dirs::new();
            let on = only_features(&["hooks"]);
            let (_, generations) = dirs.boot("a").await;
            drop(on);
            let _off = only_features(&[]);
            assert_eq!(error(generations.restore(&id(&generations)).await), ErrorCode::RunState);
        });
    }
}

/// Peer collaboration's resolver at load and in the provenance (#373).
mod collaboration {
    use pretty_assertions::assert_eq;

    use super::*;

    fn team(group: &str) -> WorkflowDefinition {
        let text = format!(
            "
id: team
name: Team
version: '1'
start: start
nodes:
  start: {{type: start}}
  api: {{type: agent, agent: {{role: builder}}, prompt: api, collaboration: {{group: {group}, can: [discover, send, receive]}}}}
  fan:
    type: parallel
    branches:
      ui:
        graph:
          start: start
          nodes:
            start: {{type: start}}
            web: {{type: agent, agent: {{role: builder}}, prompt: web, collaboration: {{group: [build-team, reviewers], can: [receive], inboxTurns: 0}}}}
            done: {{type: end}}
          edges: [{{from: start, to: web}}, {{from: web, to: done}}]
  done: {{type: end}}
edges:
  - {{from: start, to: api}}
  - {{from: api, to: fan}}
  - {{from: fan, to: done}}
"
        );
        parse_workflow(&text, "<inline>").unwrap()
    }

    fn config() -> Json {
        json!({
            "agents": [{ "id": "a", "command": "test", "roles": ["builder"] }],
            "roles": { "builder": "a" },
            "collaboration": {
                "groups": { "build-team": { "maxParticipants": 5 }, "reviewers": {} },
                "limits": { "mailboxDepth": 32 },
            },
        })
    }

    #[test]
    fn provenance_records_the_digest_and_each_nodes_selection() {
        local(async {
            let _on = only_features(&["peer-collaboration"]);
            let world = World::new(assets([team("build-team")]));
            let generations = world.boot(&config(), "one").await.unwrap();
            let nothing = JsonObject::new();
            let team = team("build-team");
            let provenance = launch_provenance(&generations.current(), &team, &nothing, &nothing, None, false);
            let settled = typed(&config()).collaboration;
            let digest = workflow_collaboration(&team, settled.as_ref()).unwrap().unwrap().digest;
            assert_eq!(
                to_value(&provenance.unwrap().collaboration),
                json!({
                    "digest": digest,
                    "nodes": [
                        { "nodeId": "api", "groups": ["build-team"], "can": ["discover", "send", "receive"], "inboxTurns": 1, "steer": false },
                        { "nodeId": "fan::ui::web", "groups": ["build-team", "reviewers"], "can": ["receive"], "inboxTurns": 0, "steer": false },
                    ],
                })
            );
            assert!(generations.validation_context().check_collaboration.is_some());
        });
    }

    #[test]
    fn a_group_that_the_configuration_does_not_have_is_refused_at_load() {
        local(async {
            let _on = only_features(&["peer-collaboration"]);
            let world = World::new(assets([team("ghosts")]));
            assert_eq!(error(world.boot(&config(), "one").await), ErrorCode::ConfigInvalid);
        });
    }
}

/// A launch's purpose decides the default workflow (`program.workflow`), and nothing else does.
#[test]
fn a_request_launches_the_programs_workflow() {
    local(async {
        let (_, generations) = fixture().await;
        let launch = generations.capture_launch(LaunchSelection::request()).await.unwrap();
        assert_eq!(launch.workflow().id, "flow");
        assert_eq!(LaunchSelection::request().purpose, LaunchPurpose::Request);
    });
}
