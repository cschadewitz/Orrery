//! The JEV evaluation plugin (packages/integrations/src/jev), restored after a restart: with the model and
//! endpoint that a run was admitted with, and with a credential that is asked for again. Its requests end
//! in the plugin itself, so nothing reaches a network. From
//! packages/engine/test/restoration-acceptance/corrected-contract.test.ts and corrected-contract-jev.test.ts.

use orrery_base::{Json, json};
use orrery_daemon::bootstrap::App;
use orrery_js::json::{stringify, to_value};
use orrery_run::orchestrator::Orchestrator as _;

use crate::installation::{Installation, TELL, admit, answer, events, repository, resume, run, with_plugins};
use crate::release::installation;

/// Synthetic: no real credential.
const CANARY: &str = "fixture-credential-canary-396";

/// `ERA` says which defaults the plugin has now, `FAILURE` what goes wrong.
const SOURCE: &str = r#"
import { createRestorableJevEvalPlugin } from "JEV_PLUGIN";
const { ERA: era = "old", FAILURE: failure = "none" } = process.env;
const endpoints = { old: "https://old-provider.example.invalid", new: "https://new-provider.example.invalid" };
const models = { old: "jev-1.13.0", new: "jev-2.0.0" };
const credentialBinding = { provider: "typesafe", account: "synthetic-account-396", reference: "fixture:credential-396" };
globalThis.fetch = async (url, init) => {
  const request = JSON.parse(String(init?.body));
  if (!Object.values(endpoints).some((endpoint) => String(url) === endpoint + "/v1/systemone"))
    throw new Error("unexpected synthetic endpoint");
  if (init?.headers?.authorization !== "Bearer CANARY") throw new Error("synthetic credential mismatch");
  tell("asked", { endpoint: String(url), model: request.model });
  if (failure === "response-lost") throw new Error("synthetic response lost after the provider's effect");
  if (failure === "transport-echo") throw new Error("CANARY");
  const model = failure === "success-echo" ? "CANARY" : request.model;
  return Response.json({ model, answers: { accepted: { type: "noul", noul: 0.93 } } });
};
const raises = (name) => ({ get [name]() { throw new Error("CANARY"); } });
async function resolveCredential(recorded, { signal }) {
  signal.throwIfAborted();
  tell("resolved", failure);
  if (failure === "revoked") throw new Error("CANARY");
  if (failure === "key-accessor") return Object.defineProperties(raises("apiKey"), { binding: { value: recorded } });
  if (failure === "binding-accessor") return Object.defineProperties(raises("binding"), { apiKey: { value: "CANARY" } });
  const changed = /^(reference|provider|account)-changed$/.exec(failure)?.[1];
  const binding = changed ? { ...recorded, [changed]: `different-${changed}` } : recorded;
  return { binding, apiKey: failure === "absent" ? "" : "CANARY" };
}
const plugin = {
  name: "jev-eval",
  register(api) {
    const identity = api.restorationIdentity;
    const options = { model: models[era], baseUrl: endpoints[era], env: {} };
    if (failure === "injected-provider") options.provider = { evaluate: async () => { throw new Error("never"); } };
    if (failure === "inline-key") options.apiKey = "CANARY";
    const { codeVersion: codeIdentity, dependencyIdentity } = identity;
    const context = { codeIdentity, dependencyIdentity, credentialBinding, resolveCredential };
    const jev = createRestorableJevEvalPlugin(options, context);
    jev.register(api);
    plugin.restoration = { ...jev.restoration, identity };
  },
};
export default plugin;
"#;

const OLD: &str = "https://old-provider.example.invalid/v1/systemone";
const NEW: &str = "https://new-provider.example.invalid/v1/systemone";

/// A question before the evaluation, or after it, and one at the end.
fn workflow(evaluated_first: bool, model: Option<&str>) -> String {
    let model = model.map(|model| format!("    model: {model}\n")).unwrap_or_default();
    let [one, two] = if evaluated_first {
        ["jev", "first"]
    } else {
        ["first", "jev"]
    };
    format!(
        "id: tiny
name: JEV workflow
start: s
nodes:
  s: {{ type: start }}
  first: {{ type: gate, question: Continue?, options: [go] }}
  jev:
    type: custom:jev-eval
    inputs: [{{ kind: review, required: false }}]
    rubric: {{ id: fixture/restoration-396, version: 1 }}
    questions: {{ accepted: {{ type: noul, instructions: Is it accepted? }} }}
{model}  second: {{ type: gate, question: Finish?, options: [go] }}
  done: {{ type: end }}
edges:
  - {{ from: s, to: {one} }}
  - {{ from: {one}, to: {two} }}
  - {{ from: {two}, to: second }}
  - {{ from: second, to: done }}
"
    )
}

fn workspace(workflow: &str) -> Installation {
    let jev = repository().join("packages/integrations/src/jev/plugin.ts");
    let source = SOURCE
        .replace("JEV_PLUGIN", &jev.to_string_lossy())
        .replace("CANARY", CANARY);
    let files = installation(&format!("{TELL}{source}"));
    files.files.write("flow.yaml", workflow);
    files
}

/// The daemon that admits a run, which then waits, and is gone.
async fn park(files: &Installation) -> String {
    let app = files.boot().await;
    assert!(app.generations.current().snapshot.plugin_restoration.is_some());
    let id = admit(&app, "tiny").await;
    assert_eq!(run(&app, &id).await, "paused");
    app.close().await;
    id
}

/// The daemon of later: it has other defaults, and maybe a failure.
async fn later(files: &Installation, failure: &str) -> App {
    files.set_env("ERA", "new");
    files.set_env("FAILURE", failure);
    files.boot().await
}

async fn go_on(app: &App, id: &str) -> String {
    answer(app, id, "go").await;
    resume(app, id).await
}

/// Neither the run's public record nor the daemon's log says the credential.
async fn assert_no_leaks(files: &Installation, app: &App, id: &str) {
    let state = to_value(&app.orchestrator.get_state(id).await.unwrap());
    let logged = files.lines.all();
    let logged = logged
        .iter()
        .map(|line| format!("{} {}", line.message, stringify(&json!(line.fields))));
    let logged: Vec<String> = logged.collect();
    for said in [
        stringify(&state),
        stringify(&json!(events(app, id).await)),
        logged.join("\n"),
    ] {
        assert!(!said.contains(CANARY), "{said}");
    }
}

/// The artifacts that the run's completed steps made, as the store has them.
async fn artifacts(app: &App, id: &str) -> Vec<Json> {
    let mut found = Vec::new();
    for event in events(app, id).await {
        if event["type"] != json!("step.completed") {
            continue;
        }
        for id in event["payload"]["result"]["artifactIds"].as_array().unwrap() {
            let artifact = app
                .orchestrator
                .stores()
                .artifacts
                .get(id.as_str().unwrap())
                .await
                .unwrap();
            found.push(to_value(&artifact.expect("an artifact")));
        }
    }
    found
}

#[test]
fn evaluates_with_the_defaults_of_then_and_a_model_that_a_step_names() {
    with_plugins(&[], async || {
        for own in [None, Some("jev-3.0.0")] {
            let files = workspace(&workflow(false, own));
            let parked = park(&files).await;
            let second = later(&files, "none").await;
            let generation = second.orchestrator.get_state(&parked).await.unwrap().run.provenance;
            let generation = to_value(&generation)["configGeneration"].as_str().unwrap().to_owned();
            second.generations.restore(&generation).await.unwrap();
            // To make the plugin again takes no credential, and asks for nothing.
            assert_eq!((files.told("resolved").len(), files.told("asked").len()), (0, 0));
            assert_eq!(go_on(&second, &parked).await, "paused");
            let of_then = json!({ "endpoint": OLD, "model": own.unwrap_or("jev-1.13.0") });
            assert_eq!(files.told("asked"), std::slice::from_ref(&of_then));
            assert_no_leaks(&files, &second, &parked).await;

            let fresh = admit(&second, "tiny").await;
            assert_eq!(run(&second, &fresh).await, "paused");
            assert_eq!(go_on(&second, &fresh).await, "paused");
            let of_now = json!({ "endpoint": NEW, "model": own.unwrap_or("jev-2.0.0") });
            assert_eq!(files.told("asked"), [of_then, of_now]);
            assert_no_leaks(&files, &second, &fresh).await;
            second.close().await;
        }
    });
}

#[test]
fn asks_nothing_without_the_credential_that_was_recorded() {
    with_plugins(&[], async || {
        let files = workspace(&workflow(false, None));
        for failure in [
            "absent",
            "revoked",
            "account-changed",
            "reference-changed",
            "provider-changed",
            "key-accessor",
            "binding-accessor",
        ] {
            files.set_env("ERA", "old");
            files.set_env("FAILURE", "none");
            let parked = park(&files).await;
            let second = later(&files, failure).await;
            assert_eq!(go_on(&second, &parked).await, "failed", "{failure}");
            assert_eq!(files.told("resolved").last(), Some(&json!(failure)));
            assert_eq!(files.told("asked"), Vec::<Json>::new(), "{failure}");
            assert_no_leaks(&files, &second, &parked).await;
            second.close().await;
        }
    });
}

#[test]
fn keeps_an_evaluation_that_ended_and_does_not_ask_again() {
    with_plugins(&[], async || {
        let files = workspace(&workflow(true, None));
        let parked = park(&files).await;
        let second = later(&files, "revoked").await;
        let before = artifacts(&second, &parked).await;
        assert_eq!(before.len(), 1);
        assert!(!stringify(&before[0]).contains(CANARY));
        assert_eq!(go_on(&second, &parked).await, "paused");
        assert_eq!(artifacts(&second, &parked).await, before);
        assert_eq!(files.told("asked").len(), 1);
        assert_no_leaks(&files, &second, &parked).await;
        second.close().await;
    });
}

/// The provider may have acted. The run says that it failed, and nobody asks again on its behalf.
#[test]
fn fails_a_run_whose_answer_was_lost_and_does_not_ask_again() {
    with_plugins(&[], async || {
        let files = workspace(&workflow(false, None));
        let parked = park(&files).await;
        let second = later(&files, "response-lost").await;
        assert_eq!(go_on(&second, &parked).await, "failed");
        assert_no_leaks(&files, &second, &parked).await;
        let ended = events(&second, &parked).await;
        second.close().await;

        let third = later(&files, "none").await;
        assert_eq!(resume(&third, &parked).await, "failed");
        assert_eq!(events(&third, &parked).await, ended);
        assert_eq!(files.told("asked").len(), 1);
        third.close().await;
    });
}

#[test]
fn does_not_start_with_options_that_it_could_not_restore() {
    with_plugins(&[], async || {
        for failure in ["injected-provider", "inline-key"] {
            let files = workspace(&workflow(false, None));
            files.set_env("FAILURE", failure);
            let error = files.try_boot().await.err().expect(failure);
            assert!(
                error.message().contains("JEV restoration options-unsupported:"),
                "{}",
                error.message()
            );
            assert!(!stringify(&json!([error.message(), error.details()])).contains(CANARY));
        }
    });
}

#[test]
fn does_not_say_a_credential_that_the_provider_said() {
    with_plugins(&[], async || {
        for failure in ["success-echo", "transport-echo"] {
            let files = workspace(&workflow(false, None));
            let parked = park(&files).await;
            let second = later(&files, failure).await;
            assert_eq!(go_on(&second, &parked).await, "failed", "{failure}");
            assert_eq!(files.told("asked").len(), 1);
            assert_no_leaks(&files, &second, &parked).await;
            second.close().await;
        }
    });
}
