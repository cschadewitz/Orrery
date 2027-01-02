//! What `serve` composes for hooks, in this process: a workspace whose configuration declares hooks, the
//! owner's acts on them, and runs written to the store. The Rust orchestrator cannot drive a run yet,
//! so a test appends the records that a run would.

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt as _;
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::audit::{AuditTransport, MemoryAuditSink};
use orrery_auth::principal::local_principal;
use orrery_auth::{Permission, Principal};
use orrery_base::{Json, Result, json};
use orrery_control::hooks_model::{HookActor, HooksModel};
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_daemon::bootstrap::{App, bootstrap};
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::hook_dispatch_serve::{ServeHookDispatch, ServeHookDispatchOptions, serve_hook_dispatch};
use orrery_daemon::hook_trust_serve::{DaemonHookTrust, daemon_hook_trust};
use orrery_daemon::launch::Launch;
use orrery_daemon::store_opening::StoreOpening;
use orrery_hooks::hook_runner::{HookCompletion, HookContainmentChoice, HookSecretUse};
use orrery_js::json::{from_value, to_value};
use orrery_protocol::{
    HelloResultIdentity, HookDeliveryView, HooksDeliveriesListParams, HooksTestParams, HooksTestResult,
    HooksTrustParams,
};
use orrery_run::orchestrator::Orchestrator as _;
use orrery_store::StoreBackend;
use orrery_testkit::{Lines, TempWorkspace};

use crate::sink::Sink;

/// Synthetic: no real credential.
pub const SIGNING: &str = "SYNTHETIC-SIGNING-1950-serve-k3vQ9pZ2";
/// What the store keeps of hooks.
pub const HOOK_FILES: [&str; 4] = ["hooks", "hook-journal", "hook-effects", "hook-mcp-effects"];

/// The hooks that a host's configuration declares.
pub const HOOKS: [&str; 4] = ["daemon/notify", "daemon/sink", "daemon/admit", "daemon/guard"];

const WORKFLOW: &str = r#"
id: gated
name: gated
version: "1"
start: s
nodes:
  s: { type: start }
  done: { type: end }
edges:
  - { from: s, to: done }
"#;

/// This host's containment, held together by the daemon's own program: the program that runs these
/// tests, which `hook_containment` would name, is not one.
#[cfg(target_os = "linux")]
async fn containment() -> HookContainmentChoice {
    use orrery_guards::codex_exec_isolation::system_bubblewrap;
    use orrery_hooks::hook_runner::{
        HOOK_CONTAINMENT_ORDER, HOOK_HOLDER_ARGUMENT, HookContainmentKind, HookHolder, choose_hook_containment,
        own_hook_cgroup, probe_hook_cgroup, probe_hook_pid_namespace,
    };
    let holder = || HookHolder {
        file: env!("CARGO_BIN_EXE_orrery-daemon").to_owned(),
        args: vec![HOOK_HOLDER_ARGUMENT.to_owned()],
    };
    let probe = async |kind| match kind {
        HookContainmentKind::Cgroup => probe_hook_cgroup(own_hook_cgroup(), holder()),
        HookContainmentKind::PidNamespace => probe_hook_pid_namespace(system_bubblewrap(), holder()).await,
        HookContainmentKind::JobObject => Err("not Windows".to_owned()),
    };
    choose_hook_containment("linux", &HOOK_CONTAINMENT_ORDER, probe).await
}

#[cfg(not(target_os = "linux"))]
async fn containment() -> HookContainmentChoice {
    orrery_hooks::hook_runner::hook_containment().await
}

/// What a host makes of a command hook's end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Route {
    /// It is seen to end, so its answer counts.
    Verified,
    /// It runs, and its end is only observed.
    Observed,
    /// No containment: nothing starts.
    Refused,
}

/// What stays when the daemon restarts.
pub struct Host {
    pub workspace: TempWorkspace,
    /// Outside every workspace: the workflow, the hooks' programs, their secret and what they write.
    pub own: TempWorkspace,
    pub sink: Sink,
    pub containment: HookContainmentChoice,
    /// Each use of a secret that the owner was asked about.
    pub uses: Rc<RefCell<Vec<HookSecretUse>>>,
    _flag: OnlyFeatures,
}

impl Host {
    pub async fn new() -> Self {
        Self::with_features(&["hooks"]).await
    }

    pub async fn with_features(features: &[&str]) -> Self {
        let own = TempWorkspace::new();
        own.write("wf/gated.yaml", WORKFLOW);
        own.script("hooks/notify.sh", "cat >> \"$1\"\necho >> \"$1\"");
        for (name, decision) in [("admit", "block"), ("guard", "deny")] {
            let answer = format!("cat > /dev/null\nprintf '%s' '{{\"decision\":\"{decision}\"}}'");
            own.script(&format!("hooks/{name}.sh"), &answer);
        }
        let key = own.write("signing-key", SIGNING);
        fs::set_permissions(key, fs::Permissions::from_mode(0o600)).unwrap();
        Host {
            workspace: TempWorkspace::new(),
            own,
            sink: Sink::new().await,
            containment: containment().await,
            uses: Rc::default(),
            _flag: only_features(features),
        }
    }

    pub fn route(&self) -> Route {
        match self.containment.as_ref().map(|containment| containment.best()) {
            Ok(HookCompletion::Verified) => Route::Verified,
            Ok(_) => Route::Observed,
            Err(_) => Route::Refused,
        }
    }

    fn program(&self, name: &str) -> String {
        self.own
            .join(&format!("hooks/{name}.sh"))
            .to_string_lossy()
            .into_owned()
    }

    /// Two observe hooks on a run's end, a gate on its admission, and one on its agents' tool calls.
    fn hooks(&self) -> Json {
        let notify = json!({
            "program": self.program("notify"),
            "interpreter": "/bin/sh",
            "args": [self.own.join("notified.jsonl").to_string_lossy()],
        });
        let gate = |name| json!({ "program": self.program(name), "interpreter": "/bin/sh" });
        let sink = json!({ "url": format!("{}/hook", self.sink.origin), "signingKey": { "secret": "sign" } });
        json!({
            "http": { "allowedUrls": [format!("{}/*", self.sink.origin)] },
            "list": [
                { "id": "notify", "event": "run.finished", "command": notify },
                { "id": "sink", "event": "run.finished", "http": sink },
                { "id": "admit", "event": "run.admit", "command": gate("admit") },
                { "id": "guard", "event": "tool.pre", "command": gate("guard") },
            ],
        })
    }

    /// The configuration, as its file would say it.
    pub fn config(&self, hooks: bool) -> Json {
        let workflows = self.own.join("wf/*.yaml");
        let mut config = json!({ "workflows": [workflows.to_string_lossy()], "templates": [] });
        if hooks {
            let key = self.own.join("signing-key");
            config["version"] = json!(3);
            config["experimental"] = json!({ "hooks": true });
            config["secrets"] = json!({
                "sign": { "provider": "file", "path": key.to_string_lossy(), "host": "local" },
            });
            config["hooks"] = self.hooks();
        }
        config
    }

    pub async fn bootstrapped(&self, hooks: bool, lines: &Rc<Lines>) -> (App, String) {
        let loaded = LoadedConfig {
            config: parse_config(&self.config(hooks)).unwrap(),
            config_dir: self.workspace.path().to_string_lossy().into_owned(),
            config_file: None,
        };
        let store = StoreOpening {
            backend: StoreBackend::File,
            read_only: false,
            writer: None,
            registration: None,
            status: None,
        };
        let app = bootstrap(&loaded, &Launch::default(), &store, lines.clone())
            .await
            .unwrap();
        (app, loaded.store_dir())
    }

    /// The options `serve` gives, with this host's containment and an owner who allows every use.
    pub fn options(&self, store_dir: &str, trust: &DaemonHookTrust) -> ServeHookDispatchOptions {
        let identity = HelloResultIdentity {
            workspace_id: "ws".to_owned(),
            instance_id: "daemon-1".to_owned(),
        };
        let uses = self.uses.clone();
        ServeHookDispatchOptions {
            authorize: Some(Rc::new(move |asked| {
                uses.borrow_mut().extend(asked);
                Box::pin(async { Ok(()) })
            })),
            containment: Some(self.containment.clone()),
            ..ServeHookDispatchOptions::new(store_dir, trust, &identity, "0.0.0")
        }
    }

    pub async fn start(&self) -> Daemon {
        self.start_with(|_| {}).await
    }

    /// `start`, with `change` made to the engine before anything of hooks is wired.
    pub async fn start_with(&self, change: impl FnOnce(&App)) -> Daemon {
        let lines = Lines::new();
        let (app, store_dir) = self.bootstrapped(true, &lines).await;
        change(&app);
        let trust = daemon_hook_trust(&app, &store_dir).unwrap().unwrap();
        trust.start();
        let options = self.options(&store_dir, &trust);
        let dispatch = serve_hook_dispatch(&app, options).await.unwrap().unwrap();
        let hooks = Rc::new(HooksModel::new(trust.hooks_source(Some(dispatch.test.clone()))));
        trust.follow(&hooks);
        dispatch.start().unwrap().await;
        Daemon {
            app,
            trust,
            dispatch,
            hooks,
            lines,
        }
    }

    /// The lines `notify` wrote: one for each time it ran.
    pub fn notified(&self) -> Vec<Json> {
        let text = fs::read_to_string(self.own.join("notified.jsonl")).unwrap_or_default();
        let lines = text.lines().filter(|line| !line.is_empty());
        lines.map(|line| orrery_js::json::parse(line).unwrap()).collect()
    }

    /// Everything the store keeps in `directory`, but a writer's lock, which comes and goes.
    pub fn stored(&self, directory: &str) -> String {
        let directory = format!(".orrery/{directory}");
        if !self.workspace.join(&directory).exists() {
            return String::new();
        }
        let names = self.workspace.list(&directory).into_iter();
        let files = names.filter(|name| !name.contains(".lock"));
        files
            .filter_map(|name| fs::read_to_string(self.workspace.join(&format!("{directory}/{name}"))).ok())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// `orrery serve`'s hooks over a host's store.
pub struct Daemon {
    pub app: App,
    pub trust: DaemonHookTrust,
    pub dispatch: ServeHookDispatch,
    pub hooks: Rc<HooksModel>,
    pub lines: Rc<Lines>,
}

impl Daemon {
    /// The owner's two acts: the review, then trust exactly what it showed.
    pub async fn trust(&self, hook_ref: &str) {
        let actor = || HookActor {
            principal: Principal {
                permissions: [Permission::HooksTrust].into_iter().collect(),
                ..local_principal()
            },
            audit: Rc::new(MemoryAuditSink::default()),
            transport: AuditTransport::Http,
        };
        let params = HooksTrustParams::new(hook_ref.to_owned());
        let answer = to_value(&self.hooks.trust(params.clone(), actor()).await.unwrap());
        let review = &answer["review"];
        let mut reviewed = json!({ "definitionDigest": review["definitionDigest"] });
        for key in ["programDigest", "interpreterPath"] {
            if !review[key].is_null() {
                reviewed[key] = review[key].clone();
            }
        }
        let params = HooksTrustParams {
            reviewed: Some(from_value(reviewed).unwrap()),
            ..params
        };
        let answer = to_value(&self.hooks.trust(params, actor()).await.unwrap());
        assert_eq!(answer["trusted"], json!(true), "{answer}");
    }

    pub async fn trust_all(&self) {
        for hook in HOOKS {
            self.trust(hook).await;
        }
    }

    /// Activate `config`, as `config.apply` does.
    pub async fn apply(&self, config: &Json) {
        let generations = &self.app.generations;
        let active = generations.current().snapshot.id.clone();
        let applied = generations.apply(Some(config), "rev-2", &active, false, &|| Box::pin(async { Ok(()) }));
        assert_eq!(applied.await.unwrap().outcome.as_str(), "applied");
    }

    /// Append one record to a run's log, and give its place there.
    pub async fn append(&self, run_id: &str, kind: &str, payload: Json) -> i64 {
        let input = json!({ "runId": run_id, "type": kind, "payload": payload });
        let events = &self.app.orchestrator.stores().events;
        events.append(from_value(input).unwrap()).await.unwrap().seq
    }

    /// The first record of a run, admitted under the active generation.
    pub async fn admit(&self, run_id: &str) {
        let generation = &self.app.generations.current().snapshot.id;
        let created = json!({
            "workflowId": "gated",
            "workflowVersion": "1",
            "workspace": { "hostId": "local", "cwd": self.app.config_dir },
            "vars": {},
            "provenance": {
                "configGeneration": generation,
                "workflow": { "id": "gated", "version": "1", "revision": "r" },
                "inputs": [],
                "selections": [],
            },
        });
        self.append(run_id, "run.created", created).await;
    }

    /// A whole run; the place of the record that ends it.
    pub async fn run_to_end(&self, run_id: &str) -> i64 {
        self.admit(run_id).await;
        self.append(run_id, "run.started", json!({})).await;
        self.append(run_id, "run.completed", json!({ "outcome": "success" }))
            .await
    }

    pub async fn deliveries(&self, run_id: &str) -> Vec<HookDeliveryView> {
        let params = HooksDeliveriesListParams {
            hook_ref: None,
            run_id: Some(run_id.to_owned()),
            state: None,
            limit: None,
            assurance: false,
        };
        let mut deliveries = self.hooks.deliveries(params, None).await.unwrap().deliveries;
        deliveries.sort_by(|a, b| a.hook_ref.cmp(&b.hook_ref));
        deliveries
    }

    /// The run's deliveries by hook, once the ones to `notify` and `sink` have ended.
    pub async fn settled(&self, run_id: &str) -> [HookDeliveryView; 2] {
        let settling = async {
            loop {
                let deliveries = self.deliveries(run_id).await;
                let ended =
                    |delivery: &HookDeliveryView| ["succeeded", "failed", "skipped"].contains(&delivery.state.as_str());
                if deliveries.len() >= 2 && deliveries.iter().all(ended) {
                    return deliveries;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        };
        let deliveries = tokio::time::timeout(Duration::from_secs(60), settling).await;
        deliveries.expect("the deliveries end").try_into().expect("one of each")
    }

    pub async fn test(&self, params: HooksTestParams) -> Result<HooksTestResult> {
        self.hooks.test(params, None).await
    }

    pub async fn stop(self) {
        self.dispatch.close().await;
        self.app.close().await;
    }
}
