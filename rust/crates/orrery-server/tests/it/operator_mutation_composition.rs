//! The case of `packages/daemon/test/operator-mutation-composition.test.ts` that is about the operator's reads. The
//! others are in orrery-control's tests.

use orrery_base::json;
use orrery_js::json::stringify;
use orrery_run::live_input::LiveExecution as _;

use crate::runtime_fixture::{Options, runtime_fixture};
use crate::runtime_work::{assert_ok, start};
use crate::support::run;

#[test]
fn live_snapshot_metadata_is_opaque_stable_and_invalidated_by_actual_port_movement() {
    run(async {
        let f = runtime_fixture(Options {
            gated: true,
            operator: true,
            ..Options::default()
        });
        let f = f.await;
        let started = start(&f).await;
        assert_ok(&started);
        let run_id = &started["result"]["runId"];
        let listed = f.call("inputs.list", json!({ "runId": run_id })).await;
        assert_eq!(listed["result"]["inputs"].as_array().unwrap().len(), 1, "{listed}");

        let target = json!({ "workspaceId": f.identity.workspace_id, "instanceId": f.identity.instance_id });
        let page = async || {
            let params = json!({ "target": target, "collection": "inputs", "runId": run_id });
            let page = f.call("operator.page", params).await;
            assert_ok(&page);
            page["result"].clone()
        };
        let port = f.runtime.port();
        let raw = port.observation_revision();
        let first = page().await;
        assert_eq!(first["items"].as_array().unwrap().len(), 1, "{first}");
        assert!(!stringify(&first).contains(&raw));
        assert!(!first["revision"].as_str().unwrap().contains(port.instance_id()));
        let again = page().await;
        assert_eq!(again["revision"], first["revision"]);
        assert_eq!(again["restartRequired"], json!(false));

        let moved = port.clone();
        f.hooks.stores.questions.once(move || {
            moved.close();
            async { Ok(()) }
        });
        let during = page().await;
        assert_eq!(during["items"], json!([]));
        assert_eq!(during["restartRequired"], json!(true));
        let changed = page().await;
        assert_ne!(changed["revision"], first["revision"]);
        assert_eq!(changed["restartRequired"], json!(false));
        assert!(!stringify(&changed).contains(&port.observation_revision()));
        f.close().await;
    });
}
