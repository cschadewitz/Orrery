//! An installation whose plugins are pinned by a manifest that a trusted launcher names: its plugins get
//! a verified identity, and runs they were part of go on after a restart, with the inputs they were
//! admitted with. From packages/cli/test/plugin-release-bootstrap.test.ts and
//! plugin-restoration-runtime.test.ts (their tests of the bootstrap; what a descriptor may hold is
//! checked in the plugin host, by code that the TypeScript tests run).

use std::process::Command;
use std::rc::Rc;
use std::sync::OnceLock;

use orrery_base::{Json, json};
use orrery_core::util::hash::sha256;
use orrery_daemon::bootstrap::App;
use orrery_daemon::launch::InstalledPluginRelease;
use orrery_js::json::{parse, stringify, to_value};
use orrery_run::orchestrator::Orchestrator as _;

use crate::installation::{Installation, admit, answer, data, events, node, reason, resume, run, with_plugins};

/// An executor that says the model it was made with, which is all that a restoration records.
pub const SOURCE: &str = r#"const implementation = "v1";
const executor = (model) => ({ type: "custom:release", execute: async () => ({
  kind: "completed", result: { artifactIds: [], data: { model, implementation } }
}) });
const plugin = {
  name: "release-fixture",
  register(api) {
    const model = process.env.ORRERY_RELEASE_FIXTURE_MODEL || "default";
    api.executors.register(executor(model));
    const identity = api.restorationIdentity;
    if (!identity) { delete plugin.restoration; return; }
    const property = Object.getOwnPropertyDescriptor(api, "restorationIdentity");
    if (!Object.isFrozen(identity) || property.writable || property.configurable)
      throw new Error("unprotected mounting");
    plugin.restoration = {
      identity,
      capture() { return { model }; },
      validate(data) { return data && Object.keys(data).join() === "model" && typeof data.model === "string"; },
      restore(data, api) { api.executors.register(executor(data.model)); }
    };
  }
};
export default plugin;
"#;

const WORKFLOW: &str = "id: tiny
name: Release fixture
start: s
nodes:
  s: { type: start }
  gate: { type: gate, question: Go?, options: [go] }
  custom: { type: custom:release }
  done: { type: end }
edges:
  - { from: s, to: gate }
  - { from: gate, to: custom }
  - { from: custom, to: done }
";

/// `process.versions.node`, `process.platform` and `process.arch` of the Node that runs the plugins.
fn runtime() -> &'static Json {
    static RUNTIME: OnceLock<Json> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        let script = "const { versions, platform, arch } = process; \
                      process.stdout.write(JSON.stringify({ node: versions.node, platform, arch }));";
        let output = Command::new(node()).args(["-e", script]).output().unwrap();
        parse(str::from_utf8(&output.stdout).unwrap()).unwrap()
    })
}

/// An installation with `plugin.mjs`, pinned with the plugins it is given.
pub fn installation(source: &str) -> Installation {
    let files = Installation::new(source, WORKFLOW);
    files.set("humanInput", json!({ "mode": "pause" }));
    pin(&files, &["plugin"]);
    files
}

/// Approve the plugins as they are now.
pub fn pin(files: &Installation, plugins: &[&str]) {
    let plugin = |name: &&str| {
        json!({
            "spec": format!("./{name}.mjs"), "id": name, "schemaVersion": 1,
            "closure": "closed-node-esm-bundle-v1", "path": format!("{name}.mjs"),
            "sha256": sha256(&files.files.read(&format!("{name}.mjs"))), "externalImports": [],
        })
    };
    let plugins: Vec<Json> = plugins.iter().map(plugin).collect();
    let manifest = stringify(&json!({ "contractVersion": 1, "runtime": runtime(), "plugins": plugins }));
    files.files.write("plugin-release.json", &manifest);
    files.release.replace(Some(InstalledPluginRelease {
        root: files.dir(),
        manifest_path: "plugin-release.json".to_owned(),
        manifest_sha256: sha256(&manifest),
    }));
}

pub fn with_model(files: &Installation, model: &str) {
    files.set_env("ORRERY_RELEASE_FIXTURE_MODEL", model);
}

/// A run that waits before its custom step.
async fn park(app: &App) -> String {
    let id = admit(app, "tiny").await;
    assert_eq!(run(app, &id).await, "paused");
    id
}

/// Answer its question, and what its custom step then said.
async fn finish(app: &App, id: &str) -> Json {
    answer(app, id, "go").await;
    assert_eq!(resume(app, id).await, "completed");
    let said = data(app, id).await;
    let said = said.into_iter().find(|data| data.get("implementation").is_some());
    said.expect("a custom step")
}

fn restoration(app: &App) -> Option<Vec<Json>> {
    app.generations.current().snapshot.plugin_restoration.clone()
}

pub fn assert_refused<T>(refused: orrery_base::Result<T>, because: &str) {
    assert_eq!(reason(refused), ("RUN_STATE".to_owned(), json!(because)));
}

#[test]
fn restores_the_admitted_inputs_while_new_runs_use_the_current_ones() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        with_model(&files, "admitted");
        let first = files.boot().await;
        let parked = park(&first).await;
        let generation = first.generations.current().snapshot.id.clone();
        let record = &restoration(&first).unwrap()[0];
        let version = format!("sha256:{}", sha256(SOURCE));
        assert_eq!(record["identity"]["codeVersion"], json!(version));
        first.close().await;

        with_model(&files, "current");
        let second = files.boot().await;
        let fresh = park(&second).await;
        assert_eq!(finish(&second, &fresh).await["model"], json!("current"));
        assert_eq!(finish(&second, &parked).await["model"], json!("admitted"));
        let historical = second.generations.restore(&generation).await.unwrap();
        let executors = historical.executors.as_ref().unwrap();
        assert!(!Rc::ptr_eq(executors, &second.orchestrator.executors));
        assert_eq!(restoration(&second).unwrap()[0]["data"], json!({ "model": "current" }));
        // Plugin inputs stay in protected generations; what the run's public log says of them is only
        // what is on its list.
        let created = stringify(&events(&second, &parked).await[0]);
        for private in ["restorationIdentity", "pluginRestoration", "dependencyIdentity"] {
            assert!(!created.contains(private), "{created}");
        }
        second.close().await;
    });
}

#[test]
fn refuses_bad_evidence_before_it_imports_a_plugin() {
    with_plugins(&[], async || {
        let files = installation("throw new Error(\"PLUGIN_IMPORTED\");\n");
        let imported = files.try_boot().await.err().unwrap();
        assert!(imported.message().contains("PLUGIN_IMPORTED"), "{}", imported.message());
        let release = files.release.take().unwrap();
        files.release.replace(Some(InstalledPluginRelease {
            manifest_sha256: "0".repeat(64),
            ..release
        }));
        assert_refused(files.try_boot().await, "identity_unverified");
    });
}

/// Also when the configuration names no plugin at all.
#[test]
fn refuses_a_release_of_plugins_that_the_configuration_does_not_name() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        files.set("plugins", json!([]));
        assert_refused(files.try_boot().await, "identity_unverified");
    });
}

#[test]
fn does_not_run_the_code_of_before_when_an_approved_bundle_replaces_it() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        let first = files.boot().await;
        let historical = first.generations.current().snapshot.id.clone();
        let id = park(&first).await;
        assert_eq!(finish(&first, &id).await["implementation"], json!("v1"));
        let replacement = SOURCE.replace("implementation = \"v1\"", "implementation = \"v2\"");
        files.files.write("plugin.mjs", &replacement);
        pin(&files, &["plugin"]);
        let second = files.boot().await;
        let id = park(&second).await;
        assert_eq!(finish(&second, &id).await["implementation"], json!("v2"));
        assert_refused(second.generations.restore(&historical).await, "incompatible_identity");
        first.close().await;
        second.close().await;
    });
}

/// The generation of a start with this installation cannot be restored by the next.
async fn assert_bound_to_its_process(files: &Installation) {
    let first = files.boot().await;
    assert_eq!(restoration(&first), None);
    let second = files.boot().await;
    let historical = &first.generations.current().snapshot.id;
    assert_refused(second.generations.restore(historical).await, "legacy_generation");
    first.close().await;
    second.close().await;
}

#[test]
fn keeps_an_installation_without_a_pin_bound_to_its_process() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        files.release.take();
        assert_bound_to_its_process(&files).await;
    });
}

#[test]
fn keeps_an_installation_with_a_plugin_that_cannot_be_restored_bound_to_its_process() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        files
            .files
            .write("legacy.mjs", "export default { name: \"legacy\", register() {} };\n");
        files.set("plugins", json!(["./plugin.mjs", "./legacy.mjs"]));
        pin(&files, &["plugin", "legacy"]);
        assert_bound_to_its_process(&files).await;
    });
}

/// `source` with more at the start of its `register`, which only runs when the test says so.
fn installation_that_may(registration: &str) -> Installation {
    let may = format!("register(api) {{ if (process.env.ORRERY_FIXTURE_UNSUPPORTED === \"yes\") {{ {registration} }}");
    installation(&SOURCE.replace("register(api) {", &may))
}

#[test]
fn refuses_what_cannot_be_restored_even_when_every_plugin_says_how() {
    with_plugins(&[], async || {
        for (historical, because) in [(true, "legacy_generation"), (false, "unsupported_registration")] {
            let files = installation_that_may(
                r#"api.agents.host("local").fs.readTextFile = async () => "unrecorded ambient callback";"#,
            );
            let unsupported = |yes| files.set_env("ORRERY_FIXTURE_UNSUPPORTED", if yes { "yes" } else { "no" });
            unsupported(historical);
            let first = files.boot().await;
            assert_eq!(restoration(&first).is_some(), !historical);
            unsupported(!historical);
            let second = files.boot().await;
            let id = &first.generations.current().snapshot.id;
            assert_refused(second.generations.restore(id).await, because);
            first.close().await;
            second.close().await;
        }
    });
}

/// The TypeScript daemon lets a plugin replace a method of its plan service, and binds the generation
/// to the process for it. Here that service is in another process, which would never see the change.
#[test]
fn refuses_to_start_a_plugin_that_replaces_a_method_of_the_plan_service() {
    with_plugins(&[], async || {
        let files = installation_that_may("api.plan.listPlans = async () => [];");
        files.boot().await.close().await;
        files.set_env("ORRERY_FIXTURE_UNSUPPORTED", "yes");
        let error = files.try_boot().await.err().unwrap();
        assert_eq!(error.code().as_str(), "NOT_SUPPORTED");
        assert!(error.message().contains("api.plan"), "{}", error.message());
    });
}

/// The first generation of `app` with a change, under an id of its own.
async fn put_changed(app: &App, id: &str, change: impl FnOnce(&mut Json)) -> String {
    let mut snapshot = to_value(&*app.generations.current().snapshot);
    snapshot["id"] = json!(id);
    change(&mut snapshot);
    let store = &app.orchestrator.stores().execution;
    store.put_generation(id, snapshot).await.unwrap();
    id.to_owned()
}

#[test]
fn refuses_a_generation_without_its_descriptor_instead_of_using_the_current_executors() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        let first = files.boot().await;
        let whole = put_changed(&first, "whole", |_| ()).await;
        let without = put_changed(&first, "without", |snapshot| {
            snapshot.as_object_mut().unwrap().remove("pluginRestoration");
        });
        let without = without.await;
        let second = files.boot().await;
        assert!(second.generations.restore(&whole).await.is_ok());
        assert_refused(second.generations.restore(&without).await, "legacy_generation");
        first.close().await;
        second.close().await;
    });
}

/// In the process that admitted it too, where the descriptor would not be used.
#[test]
fn refuses_a_descriptor_that_is_too_large_or_too_deep() {
    with_plugins(&[], async || {
        let files = installation(SOURCE);
        let app = files.boot().await;
        let whole = put_changed(&app, "whole", |_| ()).await;
        assert!(app.generations.restore(&whole).await.is_ok());
        let deep = (0..33).fold(json!({ "model": "admitted" }), |data, _| json!({ "nested": data }));
        for (id, data) in [
            ("bytes", json!({ "model": "x".repeat(65537) })),
            ("values", json!({ "values": vec![Json::Null; 4096] })),
            ("depth", deep),
        ] {
            let id = put_changed(&app, id, |snapshot| snapshot["pluginRestoration"][0]["data"] = data);
            let refused = app.generations.restore(&id.await).await;
            assert_eq!(reason(refused).0, "RUN_STATE");
        }
        app.close().await;
    });
}
