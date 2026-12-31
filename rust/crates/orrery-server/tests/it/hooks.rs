//! What `hooks-reads-1938.test.ts` and `hooks-acts-1944.test.ts` ask of the server itself: which hook
//! methods a daemon offers, that the caller, the runs it may read and the audit log reach the model,
//! who is told `hooks.changed`, and `hook.ran` withheld from an older reader. The model's own answers
//! are tested in `orrery-control`. Synthetic credentials, ids and programs only.

use std::os::unix::fs::PermissionsExt as _;
use std::rc::Rc;

use async_trait::async_trait;
use orrery_auth::DaemonAuthOptions;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::engine::EngineSource;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::{Permission, PresetName, unrestricted};
use orrery_auth::transport::TokenAuthOptions;
use orrery_base::{Json, OrreryError, Result, json, system_clock};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions};
use orrery_control::control::{ControlModel, ControlModelOptions};
use orrery_control::hooks_model::{HooksActsSource, HooksModel, HooksModelOptions, HooksTestSource};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::HookDecisionValue;
use orrery_core::template::TemplateRegistry;
use orrery_engine::orchestrator::{Orchestrator, OrchestratorOptions};
use orrery_hooks::hook_runner::{
    HookCommandLine, HookCommandOutcome, HookCommandResult, HookCompletion, HookContainment, HookContainmentKind,
    HookEnv, HookLaunch, HookProcessSlots,
};
use orrery_hooks::hooks::{HookEnvelopeDaemon, HookSetup, HookTestRoots};
use orrery_js::json::{from_value, stringify, to_value};
use orrery_protocol::{
    DaemonCapability, HOOK_ACT_METHODS, HOOK_READ_METHODS, HOOKS_CHANGED, HOOKS_DELIVERIES_LIST_METHOD,
    PROTOCOL_VERSION,
};
use orrery_reads::read_model::ReadModel;
use orrery_run::generation::GenerationMaterial;
use orrery_run::model::{AgentRegistry, WorkflowRegistry};
use orrery_run::orchestrator::{Orchestrator as _, SessionFactory, SessionOrigin};
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};
use orrery_store::{
    HookDeliveryHook, HookDeliveryOpen, HookDeliverySettle, HookFailureReason, HookJournal, HookJournalCursor,
    HookJournalCursorSource, HookJournalWriteOptions, HookTrustStoreOptions, InMemoryHookJournal, hook_journal_id,
    memory_stores, open_hook_trust_store,
};
use orrery_testkit::TempWorkspace;

use crate::support::{Client, TokenAuth, hello, request, rpc_as, run};

const RUN: &str = "run-hooks";
const RUN_DELIVERY: &str = "hd_01JFZ0000000000000000000AB";
const DAEMON_DELIVERY: &str = "hd_01JFZ0000000000000000000AC";
const AT: &str = "2026-12-11T00:00:00.000Z";

struct NoAgents;

#[async_trait(?Send)]
impl SessionFactory for NoAgents {
    async fn open(&self, _: OpenSessionOptions, _: Option<SessionOrigin>) -> Result<Rc<dyn AgentSession>> {
        Err(OrreryError::plain("no agent runs here"))
    }
}

struct Contained;

impl HookContainment for Contained {
    fn kind(&self) -> HookContainmentKind {
        HookContainmentKind::PidNamespace
    }

    fn best(&self) -> HookCompletion {
        HookCompletion::Verified
    }

    fn launch(&self, _: &HookCommandLine, _: &str, _: &HookEnv) -> HookLaunch {
        unreachable!("the test's runner never launches")
    }
}

fn lifecycle() -> Json {
    json!({ "version": 1, "name": "daemon.started", "at": AT, "payload": {} })
}

fn notify() -> Json {
    json!({ "hookRef": "daemon/notify" })
}

fn a_test() -> Json {
    json!({ "hookRef": "daemon/notify", "fixture": { "event": lifecycle() } })
}

/// The acts, each with params that name something.
fn acts() -> [(&'static str, Json); 4] {
    [
        ("hooks.trust", notify()),
        ("hooks.revoke", notify()),
        ("hooks.test", a_test()),
        ("hooks.deliveries.retry", json!({ "deliveryId": RUN_DELIVERY })),
    ]
}

fn error(answer: &Json) -> &str {
    answer["error"]["code"].as_str().unwrap_or_else(|| panic!("{answer}"))
}

fn offered(hello: &Json) -> Vec<&str> {
    let methods = hello["result"]["methods"]
        .as_array()
        .unwrap_or_else(|| panic!("{hello}"));
    methods.iter().map(|method| method.as_str().unwrap()).collect()
}

/// A failed delivery of the run's, and a pending one of the daemon's own.
async fn journal() -> InMemoryHookJournal {
    let journal = InMemoryHookJournal::new(None);
    let once = HookJournalWriteOptions::default;
    let opened = |delivery_id: &str, id: &str, event: &str, source, key: &str| HookDeliveryOpen {
        delivery_id: delivery_id.to_owned(),
        hook: HookDeliveryHook {
            r#ref: format!("daemon/{id}"),
            id: id.to_owned(),
        },
        event: from_value(json!(event)).unwrap(),
        cursor: HookJournalCursor {
            source,
            key: key.to_owned(),
            seq: 1,
            index: 0,
        },
        run_id: None,
        step_run_id: None,
        lifecycle: None,
        skipped: None,
    };
    let of_run = HookJournalCursorSource::Run;
    let id = hook_journal_id(of_run, RUN);
    let delivery = HookDeliveryOpen {
        run_id: Some(RUN.to_owned()),
        ..opened(RUN_DELIVERY, "notify", "run.started", of_run, RUN)
    };
    journal.open(&id, delivery, once()).await.unwrap();
    journal.start(&id, RUN_DELIVERY, 1, once()).await.unwrap();
    let failed = HookDeliverySettle::Failed {
        reason: HookFailureReason::CompletionUnverified,
        outcome: None,
    };
    journal.settle(&id, RUN_DELIVERY, 1, failed, once()).await.unwrap();
    let of_daemon = HookJournalCursorSource::Daemon;
    let delivery = HookDeliveryOpen {
        lifecycle: Some(from_value(lifecycle()).unwrap()),
        ..opened(DAEMON_DELIVERY, "webhook", "daemon.started", of_daemon, "daemon")
    };
    let id = hook_journal_id(of_daemon, "daemon");
    journal.open(&id, delivery, once()).await.unwrap();
    journal
}

/// The model of a configuration that declares `daemon/notify` and `daemon/webhook`, with a runner that
/// answers as a verified run would. Needs the `hooks` flag on.
async fn model(place: &TempWorkspace, roots: Option<HookTestRoots>) -> HooksModel {
    let path = |relative: &str| place.join(relative).to_str().unwrap().to_owned();
    std::fs::create_dir_all(place.join("workspace")).unwrap();
    let program = place.write("config/hooks/notify.sh", "#!/bin/sh\necho notify\n");
    std::fs::set_permissions(program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let raw = json!({
        "version": 3,
        "experimental": { "hooks": true },
        "workspace": { "provider": "local", "root": path("workspace") },
        "hooks": {
            "http": { "allowedUrls": ["https://hooks.example.test/*"] },
            "list": [
                {
                    "id": "notify",
                    "event": ["daemon.started", "run.finished"],
                    "command": {
                        "program": "${ORRERY_HOOKS_DIR}/notify.sh",
                        "interpreter": "/bin/sh",
                        "args": ["--arg-canary"],
                    },
                },
                { "id": "webhook", "event": "run.started", "http": { "url": "https://hooks.example.test/in" } },
            ],
        },
    });
    let snapshot = json!({
        "id": "gen-1",
        "savedRevision": "",
        "config": parse_orrery_config(&raw).unwrap(),
        "workflows": [],
        "templates": [],
    });
    let generation = Rc::new(GenerationMaterial {
        snapshot: Rc::new(from_value(snapshot).unwrap()),
        agents: Rc::default(),
        workflows: Rc::default(),
        templates: Rc::default(),
        executors: None,
    });
    let store = Rc::new(open_hook_trust_store(&path("store"), HookTrustStoreOptions::default()).unwrap());
    let daemon = HookEnvelopeDaemon {
        instance_id: "instance-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        orrery_version: "test".to_owned(),
        protocol: "2.134".to_owned(),
    };
    let slots = HookProcessSlots::new(1).unwrap();
    let mut setup = HookSetup::new(store.clone(), daemon, path("workspace"), slots);
    setup.runner = Some(Rc::new(|_, _| {
        let (ok, on) = (HookCommandOutcome::Ok, HookDecisionValue::Continue);
        let ran = HookCommandResult::new(ok, on, HookCompletion::Verified);
        Box::pin(async move { Ok(ran) })
    }));
    let journal: Rc<dyn HookJournal> = Rc::new(journal().await);
    HooksModel::new(HooksModelOptions {
        generation: Rc::new(move || generation.clone()),
        config_dir: path("config"),
        trust: store.clone(),
        journal: Some(journal.clone()),
        acts: Some(HooksActsSource {
            store,
            journal: Some(journal),
            test: Some(HooksTestSource {
                setup,
                roots,
                recorded: None,
                containment: Some(Rc::new(|| Ok(Rc::new(Contained)))),
                signal: None,
                workspace_root: None,
            }),
        }),
        clock: None,
    })
}

/// How the daemon under test differs from one that drives runs, with the `hooks` flag on.
struct Setup {
    /// `--read-only`: no control model.
    read_only: bool,
    flag: bool,
    /// Whether it is given a hooks model.
    hooks: bool,
    /// The authoritative writable roots that a hook test needs.
    roots: bool,
}

const DRIVING: Setup = Setup {
    read_only: false,
    flag: true,
    hooks: true,
    roots: true,
};

struct Served {
    daemon: DaemonHandle,
    model: Rc<HooksModel>,
    auth: TokenAuth,
    owner: String,
    /// Every read, configuration and runs, and some writes, but not `hooks.trust`.
    config_all: String,
    /// Reads configuration, and no run: hook definitions yes, run activity no.
    config_only: String,
    /// Reads runs, and no configuration.
    reader: String,
    _place: TempWorkspace,
    _flag: OnlyFeatures,
}

impl Served {
    /// A daemon over a store with one run, whose third record is a `hook.ran`.
    async fn new(setup: Setup) -> Self {
        let place = TempWorkspace::new();
        let model = {
            let _flag = only_features(&["hooks"]);
            let roots: Option<HookTestRoots> = setup.roots.then_some(Rc::new(|| Box::pin(async { Ok(Vec::new()) })));
            Rc::new(model(&place, roots).await)
        };
        let orchestrator = Orchestrator::new(OrchestratorOptions::new(
            memory_stores(None),
            Rc::new(AgentRegistry::new(system_clock())),
            Rc::new(WorkflowRegistry::default()),
            Rc::new(TemplateRegistry::default()),
            Rc::new(NoAgents),
        ));
        let engine = EngineSource::new(orchestrator.clone());
        for (event_type, payload) in log() {
            let input = json!({ "type": event_type, "runId": RUN, "payload": payload });
            let events = &orchestrator.stores().events;
            events.append(from_value(input).unwrap()).await.unwrap();
        }
        let reads = Rc::new(ReadModel::new(orchestrator.clone(), None));
        let capabilities = vec![DaemonCapability::RunsRead, DaemonCapability::RunsSubscribe];
        let mut sources = MethodSources::new("test", capabilities);
        if !setup.read_only {
            sources.control = Some(Rc::new(ControlModel::new(ControlModelOptions {
                orchestrator,
                reads: reads.clone(),
                generations: None,
                permissions_file: None,
                config: None,
                clock: None,
            })));
        }
        sources.reads = Some(reads);
        sources.source = Some(engine.clone());

        let auth = TokenAuth::new();
        let ownership = OwnershipStore::in_memory();
        ownership.record(RUN, "laptop").unwrap();
        let mode = DaemonAuthOptions::Token(TokenAuthOptions {
            audit: Some(auth.audit.clone()),
            ..TokenAuthOptions::new(auth.credentials.clone(), ownership, engine)
        });
        let mut options = DaemonOptions::new(sources, mode);
        options.hooks = setup.hooks.then(|| model.clone());
        let flag = only_features(if setup.flag { &["hooks"] } else { &[] });
        let daemon = start_daemon(options).await.unwrap();
        let granted = async |principal: &str, permissions: &[Permission]| {
            let options = IssueOptions {
                principal: principal.to_owned(),
                permissions: Some(permissions.to_vec()),
                scope: Some(unrestricted()),
                ..IssueOptions::default()
            };
            auth.credentials.issue(options).await.unwrap().token
        };
        use Permission::*;
        Served {
            daemon,
            model,
            owner: auth.token("laptop", PresetName::Owner).await,
            config_all: granted("all-reader", &[ConfigRead, RunsRead, ConfigWrite, RunsControl]).await,
            config_only: granted("config-reader", &[ConfigRead]).await,
            reader: granted("reader", &[RunsRead]).await,
            auth,
            _place: place,
            _flag: flag,
        }
    }

    async fn call(&self, token: &str, method: &str, params: Json) -> Json {
        rpc_as(&self.daemon, token, &request(1, method, params)).await
    }

    /// The result of a call that must succeed.
    async fn ask(&self, token: &str, method: &str, params: Json) -> Json {
        let answer = self.call(token, method, params).await;
        assert_eq!(answer["ok"], json!(true), "{answer}");
        answer["result"].clone()
    }

    async fn hello(&self) -> Json {
        rpc_as(&self.daemon, &self.owner, &hello(1)).await
    }

    /// Review the hook, then trust exactly what the review showed.
    async fn trust(&self) -> Json {
        let answer = self.ask(&self.owner, "hooks.trust", notify()).await;
        assert_eq!(answer["trusted"], json!(false));
        let mut reviewed = answer["review"].as_object().unwrap().clone();
        reviewed.shift_remove("hookRef");
        reviewed.shift_remove("programPath");
        let params = json!({ "hookRef": "daemon/notify", "reviewed": reviewed });
        let answer = self.ask(&self.owner, "hooks.trust", params).await;
        assert_eq!(answer["trusted"], json!(true));
        answer
    }

    async fn revoke(&self) -> bool {
        let answer = self.ask(&self.owner, "hooks.revoke", notify()).await;
        answer["revoked"].as_bool().unwrap()
    }

    /// The audit lines, as they are written.
    fn audited(&self) -> Vec<Json> {
        self.auth.audit.records.borrow().iter().map(to_value).collect()
    }
}

fn log() -> [(&'static str, Json); 4] {
    let workspace = json!({ "hostId": "local", "cwd": "/work/hooks", "repo": "hooks", "branch": "main" });
    let ran = json!({
        "hookRef": "daemon/notify",
        "hookId": "notify",
        "event": "run.started",
        "deliveryId": RUN_DELIVERY,
        "handler": "command",
        "outcome": "failed",
        "reasonCode": "completion-unverified",
        "attempts": 1,
    });
    [
        (
            "run.created",
            json!({ "workflowId": "build-app", "workflowVersion": "1", "workspace": workspace, "vars": {} }),
        ),
        ("run.started", json!({})),
        ("hook.ran", ran),
        ("run.completed", json!({ "outcome": "success" })),
    ]
}

/// Each hook's last delivery that `listed` shows.
fn outcomes(listed: &Json) -> Vec<(&str, Option<&str>)> {
    let hooks = listed["hooks"].as_array().unwrap().iter();
    hooks
        .map(|hook| {
            let last = hook.get("lastOutcome").map(|last| last["deliveryId"].as_str().unwrap());
            (hook["hookRef"].as_str().unwrap(), last)
        })
        .collect()
}

mod methods {
    use super::*;

    #[test]
    fn are_offered_by_a_daemon_that_drives_runs_with_the_flag_on() {
        run(async {
            let served = Served::new(DRIVING).await;
            let hello = served.hello().await;
            assert_eq!(hello["result"]["protocol"], to_value(&PROTOCOL_VERSION));
            let hooks: Vec<_> = offered(&hello)
                .into_iter()
                .filter(|name| name.starts_with("hooks."))
                .collect();
            let mut all = [HOOK_READ_METHODS, HOOK_ACT_METHODS, &[HOOKS_DELIVERIES_LIST_METHOD]].concat();
            all.sort_unstable();
            let mut sorted = hooks.clone();
            sorted.sort_unstable();
            assert_eq!(sorted, all);
        });
    }

    #[test]
    fn that_read_are_offered_by_a_read_only_daemon_and_none_that_acts() {
        run(async {
            let served = Served::new(Setup {
                read_only: true,
                ..DRIVING
            });
            let served = served.await;
            let hello = served.hello().await;
            let methods = offered(&hello);
            for method in HOOK_READ_METHODS.iter().chain([&HOOKS_DELIVERIES_LIST_METHOD]) {
                assert!(methods.contains(method), "{method}");
            }
            assert!(!methods.contains(&"runs.cancel"));
            for (method, params) in acts() {
                assert!(!methods.contains(&method), "{method}");
                assert_eq!(
                    error(&served.call(&served.owner, method, params).await),
                    "PROTOCOL_METHOD"
                );
            }
            let listed = served.ask(&served.owner, "hooks.deliveries.list", json!({})).await;
            assert_eq!(listed["deliveries"].as_array().unwrap().len(), 2);
        });
    }

    #[test]
    fn are_unknown_with_the_flag_off_and_in_a_daemon_without_a_hooks_model() {
        run(async {
            let without = [
                Setup { flag: false, ..DRIVING },
                Setup {
                    hooks: false,
                    ..DRIVING
                },
            ];
            for setup in without {
                let served = Served::new(setup).await;
                let hello = served.hello().await;
                assert!(!offered(&hello).iter().any(|name| name.starts_with("hooks.")));
                let deliveries = [("hooks.list", json!({})), ("hooks.deliveries.list", json!({}))];
                let named = [("hooks.get", notify())];
                for (method, params) in acts().into_iter().chain(deliveries).chain(named) {
                    let answer = served.call(&served.owner, method, params).await;
                    assert_eq!(error(&answer), "PROTOCOL_METHOD", "{method}");
                }
            }
        });
    }

    #[test]
    fn offer_no_test_without_an_authoritative_answer_of_the_writable_roots() {
        run(async {
            let served = Served::new(Setup {
                roots: false,
                ..DRIVING
            });
            let served = served.await;
            let hello = served.hello().await;
            let methods = offered(&hello);
            assert!(methods.contains(&"hooks.trust"));
            assert!(!methods.contains(&"hooks.test"));
            served.trust().await;
            let answer = served.call(&served.owner, "hooks.test", a_test()).await;
            assert_eq!(error(&answer), "PROTOCOL_METHOD");
        });
    }
}

mod reads {
    use super::*;

    #[test]
    fn give_a_last_outcome_and_a_delivery_of_a_run_only_to_a_caller_that_may_read_the_run() {
        run(async {
            let served = Served::new(DRIVING).await;
            let caller = &served.config_only;
            let listed = served.ask(caller, "hooks.list", json!({})).await;
            // Definitions stay visible; the run's delivery, its id and its activity do not.
            assert_eq!(
                outcomes(&listed),
                [("daemon/notify", None), ("daemon/webhook", Some(DAEMON_DELIVERY))]
            );
            let got = served.ask(caller, "hooks.get", notify()).await;
            assert_eq!(got["hook"]["hookId"], json!("notify"));
            assert_eq!(got["hook"].get("lastOutcome"), None);
            let deliveries = served.ask(caller, "hooks.deliveries.list", json!({})).await;
            for answer in [&listed, &got, &deliveries] {
                let text = stringify(answer);
                assert!(!text.contains(RUN) && !text.contains(RUN_DELIVERY), "{text}");
            }

            for caller in [&served.config_all, &served.owner] {
                let listed = served.ask(caller, "hooks.list", json!({})).await;
                assert_eq!(
                    outcomes(&listed),
                    [
                        ("daemon/notify", Some(RUN_DELIVERY)),
                        ("daemon/webhook", Some(DAEMON_DELIVERY))
                    ]
                );
                assert!(!stringify(&listed).contains("--arg-canary"));
                let got = served.ask(caller, "hooks.get", notify()).await;
                assert_eq!(got["hook"]["lastOutcome"]["runId"], json!(RUN));
                let deliveries = served
                    .ask(caller, "hooks.deliveries.list", json!({ "runId": RUN }))
                    .await;
                assert_eq!(deliveries["deliveries"][0]["deliveryId"], json!(RUN_DELIVERY));
            }
        });
    }

    #[test]
    fn need_the_permission_to_read_the_configuration() {
        run(async {
            let served = Served::new(DRIVING).await;
            for (method, params) in [
                ("hooks.list", json!({})),
                ("hooks.get", notify()),
                ("hooks.deliveries.list", json!({})),
            ] {
                let answer = served.call(&served.reader, method, params).await;
                assert_eq!(error(&answer), "AUTH_FORBIDDEN", "{method}");
            }
        });
    }
}

mod acts {
    use super::*;

    #[test]
    fn are_the_callers_own_in_the_audit_log() {
        run(async {
            let served = Served::new(DRIVING).await;
            let trusted = served.trust().await;
            let got = served.ask(&served.owner, "hooks.get", notify()).await;
            assert_eq!(got["hook"]["trust"], json!({ "state": "trusted" }));
            let tested = served.ask(&served.owner, "hooks.test", a_test()).await;
            assert_eq!(tested["decision"], json!("continue"));
            assert!(served.revoke().await);

            let lines = served.audited();
            let of = |operation: &str| {
                let lines = lines.iter().filter(|line| line["operation"] == json!(operation));
                let [line] = lines.collect::<Vec<_>>()[..] else {
                    panic!("one line of {operation}: {lines:?}", lines = served.audited());
                };
                line
            };
            for operation in ["hooks.trust", "hooks.revoke"] {
                let line = of(operation);
                assert_eq!(line["event"], json!("operation"));
                assert_eq!(line["outcome"], json!("succeeded"));
                assert_eq!(line["actor"]["principal"], json!("laptop"));
                assert_eq!(line["transport"], json!("http"));
            }
            assert_eq!(of("hooks.trust")["target"]["trustHash"], trusted["trustHash"]);
        });
    }

    #[test]
    fn are_refused_to_whoever_does_not_hold_the_permission_and_each_refusal_is_audited() {
        run(async {
            let served = Served::new(DRIVING).await;
            for token in [&served.config_all, &served.config_only] {
                for (method, params) in acts() {
                    let answer = served.call(token, method, params).await;
                    assert_eq!(error(&answer), "AUTH_FORBIDDEN", "{method}");
                }
            }
            let denied = served
                .audited()
                .into_iter()
                .filter(|line| line["event"] == json!("authz.denied"));
            let reasons: Vec<_> = denied.map(|line| line["reason"].clone()).collect();
            assert_eq!(reasons, vec![json!("missing-permission:hooks.trust"); 8]);
            // Nothing changed.
            let listed = served.ask(&served.owner, "hooks.list", json!({})).await;
            assert_eq!(listed["hooks"][0]["trust"]["state"], json!("untrusted"));
            let failed = json!({ "state": "failed" });
            let deliveries = served.ask(&served.owner, "hooks.deliveries.list", failed).await;
            assert_eq!(deliveries["deliveries"][0]["deliveryId"], json!(RUN_DELIVERY));
        });
    }
}

mod changes {
    use super::*;

    /// A client that listens to `params`, and its subscription.
    async fn listening(served: &Served, token: &str, params: Json) -> (Client, String) {
        let mut client = Client::open_as(&served.daemon, token).await;
        let (id, _) = client.subscribe(params).await;
        (client, id)
    }

    #[test]
    fn are_pushed_to_a_store_wide_subscriber_that_may_read_the_configuration_and_to_no_other() {
        run(async {
            let served = Served::new(DRIVING).await;
            let (mut owner, subscription) = listening(&served, &served.owner, json!({})).await;
            let (mut reader, _) = listening(&served, &served.reader, json!({})).await;
            let (mut of_run, _) = listening(&served, &served.owner, json!({ "runId": RUN })).await;
            served.model.changed_at(AT);
            let told = owner.wait_for(HOOKS_CHANGED, 1).await;
            assert_eq!(told, [json!({ "subscriptionId": subscription, "at": AT })]);
            // An answer comes after everything that was sent before it.
            for client in [&mut reader, &mut of_run] {
                client.call("hello", hello(1)["params"].clone()).await;
                assert!(!client.methods().contains(&HOOKS_CHANGED));
            }
        });
    }

    #[test]
    fn are_told_of_each_act_that_changed_something() {
        run(async {
            let served = Served::new(DRIVING).await;
            let (mut client, _) = listening(&served, &served.config_only, json!({})).await;
            served.trust().await;
            client.wait_for(HOOKS_CHANGED, 1).await;
            assert!(served.revoke().await);
            client.wait_for(HOOKS_CHANGED, 2).await;
            // A revoke that changed nothing says nothing: the next change is the third notification.
            assert!(!served.revoke().await);
            let retry = json!({ "deliveryId": RUN_DELIVERY });
            let retried = served.ask(&served.owner, "hooks.deliveries.retry", retry).await;
            assert_eq!(retried["delivery"]["reopened"], json!(1));
            assert_eq!(client.wait_for(HOOKS_CHANGED, 3).await.len(), 3);
            client.call("hello", hello(1)["params"].clone()).await;
            assert_eq!(client.methods(), [HOOKS_CHANGED; 3]);
        });
    }
}

mod the_record_of_a_hook_that_ran {
    use super::*;

    fn seqs(events: &Json) -> Vec<i64> {
        let events = events.as_array().unwrap().iter();
        events.map(|event| event["seq"].as_i64().unwrap()).collect()
    }

    #[test]
    fn is_withheld_from_an_older_reader_whose_cursors_stay() {
        run(async {
            let served = Served::new(DRIVING).await;
            let page = async |params: Json| {
                let mut asked = json!({ "runId": RUN });
                let more = params.as_object().unwrap().clone();
                asked.as_object_mut().unwrap().extend(more);
                served.ask(&served.owner, "runs.events", asked).await
            };
            let current = page(json!({ "protocol": PROTOCOL_VERSION })).await;
            assert_eq!(seqs(&current["events"]), [0, 1, 2, 3]);
            assert_eq!(current["events"][2]["type"], json!("hook.ran"));
            for minor in [77, 130] {
                let old = page(json!({ "protocol": { "major": 2, "minor": minor } })).await;
                assert_eq!(seqs(&old["events"]), [0, 1, 3], "2.{minor}");
                assert_eq!(old["nextCursor"], current["nextCursor"]);
                assert_eq!(old["lastSeq"], current["lastSeq"]);
            }
            // Paging on from the cursor past the withheld event loses nothing.
            let after = page(json!({ "after": 1, "protocol": { "major": 2, "minor": 77 } })).await;
            assert_eq!(seqs(&after["events"]), [3]);
        });
    }

    #[test]
    fn is_not_replayed_to_an_older_subscriber_and_the_next_event_keeps_its_place() {
        run(async {
            let served = Served::new(DRIVING).await;
            let mut client = Client::open_as(&served.daemon, &served.owner).await;
            let params = json!({
                "runId": RUN,
                "since": 0,
                "methods": ["event.appended"],
                "protocol": { "major": 2, "minor": 77 },
            });
            client.subscribe(params).await;
            let told = client.wait_for("event.appended", 2).await;
            let told: Vec<_> = told.iter().map(|params| &params["event"]).collect();
            let places: Vec<_> = told.iter().map(|event| event["seq"].as_i64().unwrap()).collect();
            assert_eq!(places, [1, 3]);
            assert_eq!(told[1]["type"], json!("run.completed"));
        });
    }
}
