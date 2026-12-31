//! `permissions.saveJudgedRule` (#701) in the method table. The other cases of
//! packages/daemon/test/save-judged-rule-701.test.ts need only the configuration model, and are in
//! orrery-config's tests.

use std::rc::Rc;

use orrery_auth::MethodContext;
use orrery_base::{FakeClock, Json, json};
use orrery_config::{ConfigModel, ConfigModelOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::{DaemonCapability, PERMISSIONS_SAVE_JUDGED_RULE_METHOD, PROTOCOL_VERSION};
use orrery_reads::ReadModel;
use orrery_server::{MethodSources, dispatch, methods_for};
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;

use crate::security_harness::{Harness, harness};
use crate::support::{request, run};

const CONFIG: &str = "version: 1
agents:
  - id: claude
    command: claude-code
    permissions:
      default: ask
";

/// What a daemon over this configuration answers from. Only one that writes has the control model.
fn sources(world: &Harness, config: &Rc<ConfigModel>, read_only: bool) -> Rc<MethodSources> {
    use DaemonCapability::{RunsControl, RunsRead};
    let reads = Rc::new(ReadModel::new(world.orchestrator.clone(), None));
    let capabilities = if read_only {
        vec![RunsRead]
    } else {
        vec![RunsRead, RunsControl]
    };
    let mut sources = MethodSources::new("0.1.0-test", capabilities);
    sources.reads = Some(reads.clone());
    sources.config = Some(config.clone());
    if !read_only {
        sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
            orchestrator: world.orchestrator.clone(),
            reads,
            generations: None,
            permissions_file: None,
            config: Some(config.clone()),
            clock: None,
        })));
    }
    Rc::new(sources)
}

async fn call(sources: &Rc<MethodSources>, method: &str, params: Json) -> Json {
    let text = stringify(&request(1, method, params));
    to_value(&dispatch(&text, &methods_for(sources), MethodContext::default(), None).await)
}

/// Whether `hello` offers the method.
async fn advertised(sources: &Rc<MethodSources>) -> bool {
    let hello = call(
        sources,
        "hello",
        json!({ "client": "test", "protocol": PROTOCOL_VERSION }),
    )
    .await;
    let methods = hello["result"]["methods"].as_array().expect("the methods");
    methods.iter().any(|name| name == PERMISSIONS_SAVE_JUDGED_RULE_METHOD)
}

#[test]
fn is_advertised_only_by_a_daemon_that_writes_and_is_unknown_on_a_read_only_one() {
    run(async {
        let world = harness().await;
        let dir = TempWorkspace::with_config(CONFIG);
        // 2026-11-23T12:00:00.000Z
        let clock = FakeClock::at(1_795_435_200_000);
        let config = ConfigModel::new(ConfigModelOptions {
            config_dir: dir.path().to_str().unwrap().to_owned(),
            config_file: Some(dir.join("orrery.config.yaml").to_str().unwrap().to_owned()),
            clock: Some(Rc::new(clock)),
            ..Default::default()
        });
        let writes = sources(&world, &config, false);
        let read_only = sources(&world, &config, true);
        assert!(advertised(&writes).await);
        assert!(!advertised(&read_only).await);

        let rule = json!({
            "agentId": "claude",
            "match": { "kind": "read", "scope": "workspace" },
            "criterion": "Reading source, tests and docs, but never .env files.",
        });
        let refused = call(&read_only, PERMISSIONS_SAVE_JUDGED_RULE_METHOD, rule.clone()).await;
        assert_eq!(refused["error"]["code"], json!("PROTOCOL_METHOD"));
        let saved = call(&writes, PERMISSIONS_SAVE_JUDGED_RULE_METHOD, rule).await;
        assert_eq!(saved["ok"], json!(true), "{saved}");
        assert_eq!(saved["result"]["ruleId"], json!("sidecar:0"));
        assert_eq!(saved["result"]["outcome"], json!("added"));
        world.close().await;
    });
}
