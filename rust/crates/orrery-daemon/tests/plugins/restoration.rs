//! What a pinned plugin's restoration may not do, and what is refused before any of it runs. From
//! packages/engine/test/restoration-acceptance/corrected-contract.test.ts, whose trusted verifier is here
//! an installed release.

use orrery_base::{Json, json};
use orrery_js::json::{stringify, to_value};
use orrery_run::orchestrator::Orchestrator as _;

use crate::installation::{Installation, TELL, admit, answer, data, resume, run, with_plugins};
use crate::release::{assert_refused, installation, pin, with_model};

/// Synthetic: no real credential.
const CANARY: &str = "fixture-credential-canary";

/// A plugin that can be restored, tells when it is, and does what the environment's `FAULT` says.
/// `NAME` is the name of its file.
const SOURCE: &str = r#"
const type = "NAME" === "plugin" ? "custom:release" : "custom:NAME";
const { FAULT: fault, ORRERY_RELEASE_FIXTURE_MODEL: model = "default" } = process.env;
const executor = (type, model) => ({
  type, execute: async () => ({ kind: "completed", result: { artifactIds: [], data: { model } } }),
});
const unsupported = {
  "host-exec": (api) => { api.agents.host("local").exec = async () => ({ code: 0, stdout: "", stderr: "" }); },
  "host-fs": (api) => { api.agents.host("local").fs.readFile = async () => ""; },
  workspace: (api) => api.setWorkspaceProvider({
    name: "fixture", async provision() { return { hostId: "local", cwd: "/nowhere", provider: "fixture" }; },
  }),
  signals: (api) => api.plan.addSignalExtractor(() => []),
  "built-in": (api) => { api.executors.get("end").execute = async () => { throw new Error("never"); }; },
  "human-input": (api) => api.setHumanInput({ ask: async () => "go" }),
};
const plugin = {
  name: "NAME",
  register(api) {
    api.executors.register(executor(type, model));
    unsupported[fault]?.(api);
    plugin.restoration = {
      identity: api.restorationIdentity,
      capture() {
        if (fault === "capture-secret") return { model, apiKey: "CANARY" };
        if (fault === "capture-closure") return { model: () => "CANARY" };
        return { model };
      },
      validate(data) {
        if (fault === "validate-throw") throw new Error("CANARY");
        return Object.keys(data).join() === "model" && typeof data.model === "string";
      },
      restore(data, api) {
        tell("restored", "NAME");
        const faulty = "NAME" === "second" && fault;
        if (faulty === "throw") throw new Error("CANARY");
        if (faulty === "omit") return;
        api.executors.register(executor(type, data.model));
        if (faulty === "duplicate") api.executors.register(executor(type, data.model));
      },
    };
  },
};
export default plugin;
"#;

fn source(name: &str) -> String {
    let source = SOURCE.replace("CANARY", CANARY).replace("NAME", name);
    format!("{TELL}{source}")
}

fn one_plugin() -> Installation {
    installation(&source("plugin"))
}

fn two_plugins() -> Installation {
    let files = one_plugin();
    files.files.write("second.mjs", &source("second"));
    files.set("plugins", json!(["./plugin.mjs", "./second.mjs"]));
    pin(&files, &["plugin", "second"]);
    files
}

/// Each starts from a generation that is whole, which the last restore shows.
#[test]
fn refuses_a_recorded_descriptor_that_is_not_whole_before_it_makes_anything() {
    with_plugins(&[], async || {
        let files = one_plugin();
        let first = files.boot().await;
        let snapshot = to_value(&*first.generations.current().snapshot);
        let store = &first.orchestrator.stores().execution;
        let put = async |id: &str, record: Json| {
            let mut snapshot = snapshot.clone();
            snapshot["id"] = json!(id);
            snapshot["pluginRestoration"] = record;
            store.put_generation(id, snapshot).await.unwrap();
        };
        let record = snapshot["pluginRestoration"][0].clone();
        let with = |field: &str, value: Json| {
            let mut record = record.clone();
            record[field] = value;
            json!([record])
        };
        let faults = [
            ("future-contract", with("contractVersion", json!(2))),
            ("zero-contract", with("contractVersion", json!(0))),
            ("malformed", json!({})),
            ("future-data", with("data", json!({ "model": "m", "schema": 2 }))),
            ("extra-data", with("data", json!({ "model": "m", "apiKey": CANARY }))),
            ("duplicate-record", json!([record, record])),
            (
                "duplicate-type",
                with("executors", json!(["custom:release", "custom:release"])),
            ),
            ("wrong-spec", with("spec", json!("./missing.mjs"))),
            ("wrong-digest", with("entryDigest", json!("f".repeat(64)))),
        ];
        let second = files.boot().await;
        for (fault, records) in faults {
            put(fault, records).await;
            let error = second.generations.restore(fault).await.err().expect(fault);
            assert_eq!(error.code().as_str(), "RUN_STATE", "{fault}");
            assert!(!stringify(&json!([error.message(), error.details()])).contains(CANARY));
        }
        assert!(files.told("restored").is_empty());
        put("whole", json!([record])).await;
        assert!(second.generations.restore("whole").await.is_ok());
        assert_eq!(files.told("restored"), ["plugin"]);
        first.close().await;
        second.close().await;
    });
}

/// The first plugin's executors were made when the second plugin fails.
#[test]
fn uses_nothing_of_a_generation_that_was_made_only_in_part() {
    with_plugins(&[], async || {
        let files = two_plugins();
        with_model(&files, "old");
        let first = files.boot().await;
        let historical = first.generations.current().snapshot.id.clone();
        let parked = admit(&first, "tiny").await;
        assert_eq!(run(&first, &parked).await, "paused");
        first.close().await;
        with_model(&files, "new");
        for fault in ["throw", "omit", "duplicate"] {
            files.set_env("FAULT", fault);
            let second = files.boot().await;
            let refused = second.generations.restore(&historical).await;
            let error = refused.as_ref().err().expect(fault);
            assert!(!stringify(&json!([error.message(), error.details()])).contains(CANARY));
            assert_refused(refused, "reconstruction_failed");
            // Nothing of it reached what new runs use.
            let id = admit(&second, "tiny").await;
            assert_eq!(run(&second, &id).await, "paused");
            answer(&second, &id, "go").await;
            assert_eq!(resume(&second, &id).await, "completed");
            assert!(data(&second, &id).await.contains(&json!({ "model": "new" })));
            second.close().await;
        }
        assert_eq!(files.told("restored").len(), 6);
        // The run is as it was, for a daemon that can restore it.
        files.set_env("FAULT", "");
        let last = files.boot().await;
        answer(&last, &parked, "go").await;
        assert_eq!(resume(&last, &parked).await, "completed");
        assert!(data(&last, &parked).await.contains(&json!({ "model": "old" })));
        last.close().await;
    });
}

#[test]
fn refuses_to_start_with_a_capture_that_cannot_be_recorded() {
    with_plugins(&[], async || {
        for fault in ["validate-throw", "capture-secret", "capture-closure"] {
            let files = one_plugin();
            files.set_env("FAULT", fault);
            let refused = files.try_boot().await;
            let error = refused.as_ref().err().expect(fault);
            assert!(!stringify(&json!([error.message(), error.details()])).contains(CANARY));
            assert_refused(refused, "invalid_descriptor");
        }
    });
}

#[test]
fn records_no_restoration_with_a_callback_that_it_cannot_cover() {
    with_plugins(&[], async || {
        let files = one_plugin();
        for callback in [
            "host-exec",
            "host-fs",
            "workspace",
            "signals",
            "built-in",
            "human-input",
        ] {
            files.set_env("FAULT", callback);
            let first = files.boot().await;
            let snapshot = first.generations.current().snapshot.clone();
            assert_eq!(snapshot.plugin_restoration, None, "{callback}");
            let second = files.boot().await;
            assert_refused(second.generations.restore(&snapshot.id).await, "legacy_generation");
            first.close().await;
            second.close().await;
        }
        assert!(files.told("restored").is_empty());
    });
}
