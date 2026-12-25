//! `hello` of a daemon that only reads, from packages/daemon/test/workflow-methods.test.ts. What the
//! methods answer is compared with the TypeScript in orrery-reads.

use std::rc::Rc;

use orrery_base::{Json, json, system_clock};
use orrery_js::json::{stringify, to_value};
use orrery_protocol::generated::handshake::READ_METHODS;
use orrery_reads::ReadModel;
use orrery_server::{MethodSources, dispatch, methods_for};
use orrery_store::memory_stores;
use pretty_assertions::assert_eq;

use crate::support::{hello, request, run, sources};
use crate::world::bare_engine;

#[test]
fn a_daemon_that_only_reads_advertises_and_answers_the_workflow_methods() {
    run(async {
        // Without a control model, which is what `orrery serve --read-only` builds.
        let engine = bare_engine(memory_stores(None), system_clock());
        let table = methods_for(&Rc::new(MethodSources {
            reads: Some(Rc::new(ReadModel::new(engine, None))),
            ..sources()
        }));
        let answered = async |envelope: Json| {
            let answer = dispatch(&stringify(&envelope), &table, Default::default(), None).await;
            to_value(&answer)
        };
        let told = answered(hello(1)).await;
        assert_eq!(told["result"]["capabilities"], json!(["runs.read"]));
        let methods = told["result"]["methods"].as_array().unwrap();
        for method in ["workflows.list", "workflows.get"] {
            assert!(methods.contains(&json!(method)), "{method}");
            assert!(READ_METHODS.contains(&method), "{method}");
        }
        assert!(!methods.contains(&json!("runs.start")));
        let listed = answered(request(2, "workflows.list", json!({}))).await;
        assert_eq!(listed["result"]["workflows"], json!([]));
        let sought = answered(request(3, "workflows.get", json!({ "id": "nope" }))).await;
        assert_eq!(sought["error"]["code"], json!("WORKFLOW_NOT_FOUND"));
        let started = answered(request(4, "runs.start", json!({ "workflowId": "nope" }))).await;
        assert_eq!(started["error"]["code"], json!("PROTOCOL_METHOD"));
    });
}
