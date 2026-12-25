//! `judge.status` (#701) over RPC. The other cases of packages/daemon/test/judge-status-701.test.ts need no
//! server, and are in orrery-control's tests.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use indexmap::IndexMap;
use orrery_auth::credentials::{CredentialStore, IssueOptions, Issued};
use orrery_auth::principal::{DisclosureGrantEntry, Permission, PresetName, ReviewJudge, RunScope};
use orrery_base::{Json, LocalBoxFuture, Result, json};
use orrery_config::SecretsReadModel;
use orrery_config::secrets_model::SecretsSource;
use orrery_contracts::agents::host::AgentHost;
use orrery_control::judge_budget::JudgeBudgetInspection;
use orrery_control::judge_status::{JudgeStatusMachine, judge_key_status};
use orrery_core::config::parse_orrery_config;
use orrery_js::json::{from_value, to_value};
use orrery_judge::judge_budget::JudgeBudgetState;
use orrery_judge::plain_rule::PlainRuleActionClass;
use orrery_judge::plain_rule_connection::plain_rule_disclosure_query;
use orrery_model::{OrreryConfig, SecretDefinition};
use orrery_protocol::{JUDGE_STATUS_RESULT_SCHEMA, JudgeStatusResult, PROTOCOL_VERSION};
use orrery_server::{DaemonHandle, DaemonOptions, JudgeStatusSource, start_daemon};
use orrery_testkit::assert_includes;
use pretty_assertions::assert_eq;

use crate::security_harness::{issue, issue_only};
use crate::support::{TokenAuth, hello, request, rpc_as, run, sources};

const DESTINATION: &str = "https://judge.invalid/v1/messages";

fn judge() -> Json {
    json!({ "provider": { "kind": "anthropic" }, "destination": DESTINATION, "credential": "judge-key" })
}

/// A configuration with this judge and these agents. Its key is in a variable that Cargo sets for every
/// test, so that no test changes the environment.
fn configured(judge: Json, agents: Json) -> Rc<OrreryConfig> {
    let config = json!({
        "agents": agents,
        "secrets": {
            "judge-key": {
                "host": "local", "provider": "env", "name": "CARGO_PKG_NAME", "destination": DESTINATION,
            },
        },
        "review": { "plainRules": { "judge": judge } },
    });
    Rc::new(parse_orrery_config(&config).unwrap())
}

/// The catalog of that configuration.
struct Catalog(Rc<OrreryConfig>);

impl SecretsSource for Catalog {
    fn secrets(&self) -> IndexMap<String, SecretDefinition> {
        let secrets = self.0.secrets.iter().flatten();
        secrets.map(|(id, secret)| (id.clone(), secret.clone())).collect()
    }
    fn has_host(&self, id: &str) -> bool {
        id == "local"
    }
    fn host(&self, _: &str) -> Result<Rc<dyn AgentHost>> {
        Ok(orrery_hosts::create_host(self.0.hosts[0].clone()))
    }
}

fn ready() -> JudgeBudgetInspection {
    JudgeBudgetInspection::Eligible {
        store_dir: "/s".into(),
        anchor_dir: "/a".into(),
        anchor_created: true,
        budget: JudgeBudgetState::Ready {
            day: "2026-11-24".into(),
            initialized_day: "2026-11-24".into(),
            first_day_spent: true,
        },
    }
}

/// What a test does while the budget is read.
type OnBudget = RefCell<Option<LocalBoxFuture<'static, ()>>>;

struct Setup {
    daemon: DaemonHandle,
    credentials: Rc<CredentialStore>,
    owner: Issued,
    viewer: Issued,
    /// Reads config, but holds no grant for the judge's key reference.
    reader: Issued,
    on_budget: Rc<OnBudget>,
    budget_reads: Rc<Cell<usize>>,
    probes: Rc<Cell<usize>>,
}

impl Setup {
    async fn new() -> Self {
        Self::with(configured(judge(), json!([])), JudgeStatusMachine::default()).await
    }

    async fn with(config: Rc<OrreryConfig>, machine: JudgeStatusMachine<'static>) -> Self {
        let auth = TokenAuth::new();
        let credentials = auth.credentials.clone();
        let query = plain_rule_disclosure_query(Some(&judge()), PlainRuleActionClass::Read, &[]).unwrap();
        let owner = credentials.issue(IssueOptions {
            principal: "casey".to_owned(),
            preset: Some(PresetName::Owner),
            disclosures: Some(vec![DisclosureGrantEntry {
                purpose: ReviewJudge::ReviewJudge,
                destination: query.destination,
                provider_version: query.provider_version,
                request_schema: query.request_schema,
            }]),
            ..IssueOptions::default()
        });
        let owner = owner.await.unwrap();
        let viewer = issue(&credentials, "viewer", PresetName::Viewer).await;
        let read = [Permission::ConfigRead, Permission::SecretsRead];
        let reader = issue_only(&credentials, "reader", &read, RunScope::All).await;

        let (on_budget, budget_reads, probes) = (Rc::<OnBudget>::default(), Rc::default(), Rc::default());
        let status = {
            let (config, on_budget) = (config.clone(), on_budget.clone());
            let (reads, probed): (Rc<Cell<usize>>, Rc<Cell<usize>>) = (Rc::clone(&budget_reads), Rc::clone(&probes));
            let budget = move || {
                reads.set(reads.get() + 1);
                let meanwhile = on_budget.take();
                Box::pin(async move {
                    if let Some(meanwhile) = meanwhile {
                        meanwhile.await;
                    }
                    ready()
                }) as _
            };
            JudgeStatusSource {
                key: Rc::new(move |config| {
                    probed.set(probed.get() + 1);
                    Box::pin(async move { judge_key_status((&*config).into(), |name| std::env::var_os(name)).await })
                }),
                machine,
                ..JudgeStatusSource::new(move || config.clone(), budget)
            }
        };
        let daemon = start_daemon(DaemonOptions {
            secrets: Some(Rc::new(SecretsReadModel::new(move || Rc::new(Catalog(config.clone()))))),
            judge_status: Some(status),
            ..DaemonOptions::new(sources(), auth.options())
        });
        Setup {
            daemon: daemon.await.unwrap(),
            credentials,
            owner,
            viewer,
            reader,
            on_budget,
            budget_reads,
            probes,
        }
    }

    async fn call(&self, caller: &Issued, params: Json) -> Json {
        rpc_as(&self.daemon, &caller.token, &request(1, "judge.status", params)).await
    }

    /// The answer, which its schema takes.
    async fn status(&self, caller: &Issued) -> JudgeStatusResult {
        let answer = self.call(caller, json!({})).await;
        assert_eq!(answer["ok"], json!(true), "{answer}");
        from_value(JUDGE_STATUS_RESULT_SCHEMA.safe_parse(&answer["result"]).unwrap()).unwrap()
    }

    /// The answer's `config`.
    async fn config(&self, caller: &Issued, params: Json) -> Json {
        self.call(caller, params).await["result"]["config"].clone()
    }
}

#[test]
fn answers_an_owner_with_its_own_grants_and_the_key_and_refuses_a_caller_without_config_read() {
    run(async {
        let made = Setup::new().await;
        let hello = rpc_as(&made.daemon, &made.owner.token, &hello(1)).await;
        let methods = hello["result"]["methods"].as_array().unwrap();
        assert!(methods.contains(&json!("judge.status")), "{methods:?}");
        let status = to_value(&made.status(&made.owner).await);
        assert_includes(
            &status,
            json!({
                "auth": "token",
                "principal": "casey",
                "config": { "state": "configured", "key": "present" },
                "budget": { "state": "ready" },
            }),
        );
        assert_eq!(
            status["grants"][0],
            json!({ "kind": "reads", "enabled": true, "granted": true })
        );
        assert_eq!(made.probes.get(), 1);
        let refused = made.call(&made.viewer, json!({})).await;
        assert_includes(&refused, json!({ "ok": false, "error": { "code": "AUTH_FORBIDDEN" } }));
        let refused = made.call(&made.owner, json!({ "extra": 1 })).await;
        assert_eq!(refused["ok"], json!(false));
        made.daemon.close().await.unwrap();
    });
}

#[test]
fn sends_an_older_client_the_2_169_answer_and_says_where_the_agent_cannot_run_to_one_that_reads_it() {
    run(async {
        let provider = json!({ "kind": "codex-app-server", "agent": "codex", "model": "gpt-6-luna" });
        let agents = json!([{ "id": "codex", "driver": "codex-app-server", "command": "codex" }]);
        let machine = JudgeStatusMachine {
            platform: "win32",
            arch: "x64",
        };
        let made = Setup::with(configured(json!({ "provider": provider }), agents), machine).await;
        // The agent shape as the 2.169 desktop parses it: strict, so any other field fails the whole answer.
        let shape_169 = |config: &Json| {
            let known = ["state", "route", "agent", "model", "routeOn", "mayAllowReads"];
            let fields = config.as_object().unwrap();
            fields.keys().all(|name| known.contains(&name.as_str()))
        };
        // It sends no parameters; one that names an earlier protocol gets the same.
        let old = made.config(&made.owner, json!({})).await;
        assert!(shape_169(&old), "{old}");
        assert_includes(&old, json!({ "state": "agent", "agent": "codex" }));
        let named = json!({ "protocol": { "major": 2, "minor": 169 } });
        assert_eq!(made.config(&made.owner, named).await, old);
        let now = made.config(&made.owner, json!({ "protocol": PROTOCOL_VERSION })).await;
        let mut expected = old;
        expected["platformUnsupported"] = json!(true);
        assert_eq!(now, expected);
        assert!(!shape_169(&now));
        made.daemon.close().await.unwrap();
    });
}

#[test]
fn withholds_the_key_from_a_config_reader_whose_secrets_grant_does_not_name_it_without_probing() {
    run(async {
        let made = Setup::new().await;
        let status = to_value(&made.status(&made.reader).await);
        assert_includes(&status["config"], json!({ "state": "configured", "key": "withheld" }));
        assert_eq!(made.probes.get(), 0);
        let mut grants = status["grants"].as_array().unwrap().iter();
        assert!(grants.all(|grant| grant["granted"] == json!(false)), "{status}");
        made.daemon.close().await.unwrap();
    });
}

#[test]
fn refuses_a_caller_revoked_while_the_status_was_being_read_and_one_revoked_before() {
    run(async {
        let made = Setup::new().await;
        let (credentials, id) = (made.credentials.clone(), made.owner.credential.id.clone());
        made.on_budget.replace(Some(Box::pin(async move {
            credentials.revoke(&id).await.unwrap();
        })));
        assert_eq!(made.call(&made.owner, json!({})).await["ok"], json!(false));
        // Revoked during the budget read: the key was never probed for it.
        assert_eq!(made.probes.get(), 0);
        let reads = made.budget_reads.get();
        assert_eq!(reads, 1);
        assert_eq!(made.call(&made.owner, json!({})).await["ok"], json!(false));
        assert_eq!(made.budget_reads.get(), reads);
        made.daemon.close().await.unwrap();
    });
}
