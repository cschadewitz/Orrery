//! Eval trials over a real token daemon (#2465, protocol 2.173): out of every store-wide list, count
//! and search, for an unrestricted caller and a restricted one, and there when asked for or named.
//! A caller cannot mark a run itself. From packages/daemon/test/eval-trials-2465.test.ts.

use orrery_base::{Json, json};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_model::EVAL_TRIAL_SCHEMA;
use orrery_protocol::{ArtifactsListParams, RUN_SUMMARY_VIEW_SCHEMA};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::StartRunOptions;
use pretty_assertions::assert_eq;

use crate::security_harness::{Harness, harness};
use crate::support::run;

fn mark() -> Json {
    json!({ "experimentId": "exp_1", "trialId": "trial_1", "caseId": "null-check", "variantId": "baseline", "repeat": 1 })
}

struct Trials {
    h: Harness,
    trial: String,
    /// The same trial tried again: a trial id is not unique among runs.
    failed: String,
    _flags: OnlyFeatures,
}

impl Trials {
    async fn new() -> Self {
        let _flags = only_features(&["evals"]);
        let h = harness().await;
        let trial = start(&h).await;
        let failed = start(&h).await;
        let error = json!({ "error": { "code": "X", "message": "trial broke" } });
        h.append("run.failed", &failed, error).await;
        h.put_artifact("art-trial", &trial, "# needle in a trial\n").await;
        h.put_artifact("art-real", &h.runs.alice, "# needle in real work\n")
            .await;
        Trials {
            h,
            trial,
            failed,
            _flags,
        }
    }

    async fn ask(&self, token: &str, method: &str, params: Json) -> Json {
        let body = self.h.rpc(token, method, params).await;
        assert_eq!(body["ok"], json!(true), "{method}: {body}");
        body["result"].clone()
    }

    /// The owner, and a caller who sees only their own runs.
    fn callers(&self) -> [&str; 2] {
        [&self.h.tokens.owner, &self.h.tokens.alice]
    }
}

async fn start(h: &Harness) -> String {
    let options = StartRunOptions {
        workflow_id: Some("gated".to_owned()),
        eval_trial: Some(EVAL_TRIAL_SCHEMA.read(&mark()).unwrap()),
        ..StartRunOptions::default()
    };
    let run_id = h.orchestrator.start_run(options, None).await.unwrap();
    // Alice's, so a restricted caller would see it were it an ordinary run.
    h.ownership.record(&run_id, "alice").unwrap();
    h.orchestrator.run(&run_id).await.unwrap();
    run_id
}

/// One field of each row of a list, in the list's order.
fn each(result: &Json, list: &str, field: &str) -> Vec<String> {
    let rows = result[list].as_array().unwrap().iter();
    rows.map(|row| row[field].as_str().unwrap().to_owned()).collect()
}

fn sorted(mut ids: Vec<String>) -> Vec<String> {
    ids.sort();
    ids
}

#[test]
fn leaves_trials_out_of_runs_list_and_its_total_unless_asked_for_or_named() {
    run(async {
        let t = Trials::new().await;
        let trial = &t.trial;
        for token in t.callers() {
            let plain = t.ask(token, "runs.list", json!({})).await;
            let ids = each(&plain, "runs", "id");
            assert!(ids.contains(&t.h.runs.alice));
            assert!(!ids.contains(trial));
            let total = plain["total"].as_i64().unwrap();
            assert_eq!(total, ids.len() as i64);
            let failed = t.ask(token, "runs.list", json!({ "status": ["failed"] })).await;
            assert_eq!(failed["total"], json!(0));

            let only = t.ask(token, "runs.list", json!({ "evalTrials": "only" })).await;
            assert_eq!(
                sorted(each(&only, "runs", "id")),
                sorted(vec![trial.clone(), t.failed.clone()])
            );
            assert_eq!(
                RUN_SUMMARY_VIEW_SCHEMA.parse(&only["runs"][0]).unwrap()["evalTrial"],
                mark()
            );
            let all = t.ask(token, "runs.list", json!({ "evalTrials": "include" })).await;
            assert_eq!(all["total"], json!(total + 2));
            let named = t.ask(token, "runs.list", json!({ "runIds": [trial] })).await;
            assert_eq!(each(&named, "runs", "id"), [trial.as_str()]);
            let got = t.ask(token, "runs.get", json!({ "runId": trial })).await;
            assert_eq!(got["run"]["evalTrial"], mark());
        }
        // An ordinary row is what it was.
        let plain = t.ask(&t.h.tokens.owner, "runs.list", json!({})).await;
        for row in plain["runs"].as_array().unwrap() {
            assert_eq!(row.get("evalTrial"), None);
        }
        t.h.close().await;
    });
}

#[test]
fn neither_lists_nor_counts_what_a_trial_asks() {
    run(async {
        let t = Trials::new().await;
        let trial = &t.trial;
        for token in t.callers() {
            let plain = t.ask(token, "inputs.list", json!({})).await;
            let asking = each(&plain, "inputs", "runId");
            assert!(asking.contains(&t.h.runs.alice));
            assert!(!asking.contains(trial));
            assert_eq!(plain["waiting"], json!(asking.len()));
            let named = t.ask(token, "inputs.list", json!({ "runId": trial })).await;
            assert_eq!(named["waiting"], json!(1));
            let params = json!({ "runId": trial, "evalTrials": "exclude" });
            assert_eq!(t.ask(token, "inputs.list", params).await["waiting"], json!(0));
            let only = t.ask(token, "inputs.list", json!({ "evalTrials": "only" })).await;
            assert_eq!(each(&only, "inputs", "runId"), [trial.as_str()]);
        }
        t.h.close().await;
    });
}

#[test]
fn keeps_trials_out_of_store_wide_search_and_artifacts_and_answers_for_a_named_one() {
    run(async {
        let t = Trials::new().await;
        let (owner, trial) = (&t.h.tokens.owner, &t.trial);
        let found = t.ask(owner, "search", json!({ "query": "needle" })).await;
        assert_eq!(each(&found, "hits", "runId"), [t.h.runs.alice.as_str()]);
        let broke = t.ask(owner, "search", json!({ "query": "trial broke" })).await;
        assert_eq!(broke["hits"], json!([]));
        let named = json!({ "query": "needle", "runId": trial });
        assert_eq!(each(&t.ask(owner, "search", named).await, "hits", "runId").len(), 1);

        let reads = ReadModel::new(t.h.orchestrator.clone(), None);
        let direct = async |run_id: Option<&String>| {
            let mut params: ArtifactsListParams = from_value(json!({ "limit": 200, "offset": 0 })).unwrap();
            params.run_id = run_id.cloned();
            to_value(&reads.artifacts_list(&params, None).await.unwrap())
        };
        for (all, of_trial) in [
            (
                t.ask(owner, "artifacts.list", json!({})).await,
                t.ask(owner, "artifacts.list", json!({ "runId": trial })).await,
            ),
            (
                t.ask(&t.h.tokens.alice, "artifacts.list", json!({})).await,
                t.ask(&t.h.tokens.alice, "artifacts.list", json!({ "runId": trial }))
                    .await,
            ),
            (direct(None).await, direct(Some(trial)).await),
        ] {
            assert_eq!(each(&all, "artifacts", "id"), ["art-real"]);
            assert_eq!(all["total"], json!(1));
            assert_eq!(each(&of_trial, "artifacts", "id"), ["art-trial"]);
        }
        t.h.close().await;
    });
}

/// "refuses a launch that carries the mark, and starts nothing"
#[test]
fn refuses_a_launch_that_carries_the_mark_and_starts_nothing() {
    run(async {
        let t = Trials::new().await;
        let owner = &t.h.tokens.owner;
        let before = t.h.orchestrator.list_runs().await.unwrap();
        let launch = json!({ "workflowId": "gated", "evalTrial": mark() });
        for method in ["runs.start", "runs.admit"] {
            let body = t.h.rpc(owner, method, launch.clone()).await;
            assert_eq!(body["ok"], json!(false), "{method}");
        }
        let body = t.h.rpc(owner, "runs.start", launch).await;
        let error = stringify(&body["error"]);
        assert!(error.contains("cannot mark a run as an eval trial"), "{error}");
        assert_eq!(t.h.orchestrator.list_runs().await.unwrap(), before);
        t.h.close().await;
    });
}
