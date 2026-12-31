//! A whole run with hooks (#1948, #1947): Claude on the Claude Agent SDK route, opened by the daemon's own
//! session factory, with the scripted stand-in for Claude Code; the hook gates and the dispatcher that
//! `serve` composes; the real trust store, journal and runner. No account, key or spend.
//!
//! From packages/cli/test/hooks-acceptance-e2e.test.ts and hooks-tool-pre-ssh-1947.test.ts. The route that
//! a hook's processes run in is synthetic, so that all of its ends are seen on every host. The host's own
//! routes are in tests/hooks and orrery-hooks.
#![cfg(unix)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use async_trait::async_trait;
use orrery_admission::launch::{LaunchSelection, Launches as _};
use orrery_base::{Json, ProcessExit, Promise, Signal, json};
use orrery_contracts::agents::AgentHost as _;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::{HookOrigin, HookRefusedRoot, PathFlavour, hook_command_variables};
use orrery_daemon::bootstrap::bootstrap;
use orrery_daemon::config_file::{LoadedConfig, parse_config};
use orrery_daemon::hook_dispatch_serve::{ServeHookDispatchOptions, serve_hook_dispatch};
use orrery_daemon::hook_trust_serve::daemon_hook_trust;
use orrery_daemon::launch::{CliHost, Launch};
use orrery_daemon::store_opening::StoreOpening;
use orrery_hooks::hook_runner::{
    ChildOpen, HOOK_CGROUP_OBSERVED_REASON, HOOK_JOB_OBSERVED_REASON, HookCommandLine, HookCompletion, HookContainment,
    HookContainmentChoice, HookContainmentKind, HookContainmentRefusal, HookContainmentRefusalCode, HookEndSeen,
    HookEnv, HookLaunch, HookLaunchControl, HookLaunchSettled, HookStdio, hook_end_completion,
};
use orrery_js::json::{parse, stringify, to_value};
use orrery_model::{HookAssurance, HookEventName};
use orrery_protocol::HelloResultIdentity;
use orrery_run::orchestrator::{Orchestrator as _, StartRunOptions};
use orrery_store::{HookDelivery, HookDeliveryState, HookJournal as _, StoreBackend, open_hook_journal};
use orrery_sys::spawn::{ChildHandle, SpawnOptions, spawn};
use orrery_testkit::{Lines, TempWorkspace, assert_includes, local, repository};
use pretty_assertions::assert_eq;

use crate::hook_trust::{declared, trust_reviewed};
use crate::sink::Sink;
use crate::sshd::LoopbackSshd;

/// Synthetic: no real credential.
const SIGNING: &str = "SYNTHETIC-SIGNING-1948-e2e-q7uL2iO9lX4u";

/// Runs a hook's program on this host, with no kernel containment behind it, and says of its end what the
/// route it stands for would.
struct Supervisor {
    seen: HookEndSeen,
    /// The environment of each program it started.
    started: Rc<RefCell<Vec<HookEnv>>>,
}

struct Supervised {
    child: ChildHandle,
    exit: Rc<Cell<ProcessExit>>,
}

#[async_trait(?Send)]
impl HookLaunchControl for Supervised {
    fn exit(&self) -> ProcessExit {
        self.exit.get()
    }

    async fn stop(&self) -> HookCompletion {
        self.child.kill(9);
        HookCompletion::Unknown
    }

    async fn dispose(&self) {}
}

impl HookContainment for Supervisor {
    fn kind(&self) -> HookContainmentKind {
        match self.seen {
            HookEndSeen::Cgroup { .. } => HookContainmentKind::Cgroup,
            HookEndSeen::PidNamespace { .. } => HookContainmentKind::PidNamespace,
            HookEndSeen::JobObject { .. } => HookContainmentKind::JobObject,
        }
    }

    fn best(&self) -> HookCompletion {
        hook_end_completion(self.seen)
    }

    fn completion_reason(&self) -> Option<&'static str> {
        match self.kind() {
            HookContainmentKind::Cgroup => Some(HOOK_CGROUP_OBSERVED_REASON),
            HookContainmentKind::JobObject => Some(HOOK_JOB_OBSERVED_REASON),
            HookContainmentKind::PidNamespace => None,
        }
    }

    fn assurance(&self) -> Option<HookAssurance> {
        (self.kind() == HookContainmentKind::JobObject).then_some(HookAssurance::Job)
    }

    fn launch(&self, line: &HookCommandLine, cwd: &str, env: &HookEnv) -> HookLaunch {
        self.started.borrow_mut().push(env.clone());
        let options = SpawnOptions {
            cwd: Some(cwd.into()),
            env: Some(env.iter().map(|(name, value)| (name.into(), value.into())).collect()),
            ..SpawnOptions::default()
        };
        let child = spawn(&line.file, &line.args, options).unwrap();
        let (open, closed) = ChildOpen::new();
        let stdio = HookStdio {
            stdin: Box::new(child.stdin.unwrap()),
            stdout: open.output(Box::new(child.stdout.unwrap())),
            stderr: open.output(Box::new(child.stderr.unwrap())),
        };
        let exit = Rc::new(Cell::new(ProcessExit {
            code: None,
            signal: None,
        }));
        let (exited, ended, completion) = (exit.clone(), child.handle.exited(), hook_end_completion(self.seen));
        HookLaunch {
            stdio: Some(stdio),
            settled: Promise::spawn(async move {
                let end = ended.await;
                exited.set(ProcessExit {
                    code: end.code,
                    signal: end.signal.and_then(Signal::from_number),
                });
                drop(open);
                closed.await;
                HookLaunchSettled::Ended { completion }
            }),
            control: Rc::new(Supervised {
                child: child.handle,
                exit,
            }),
        }
    }
}

/// What a host can see of a hook's end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    /// A pid namespace: nothing that the hook starts can leave it.
    Verified,
    /// A Job Object, whose end counts though it is only observed.
    Job,
    /// A cgroup leaf, which shows only what stayed in it.
    Observed,
    /// None, so no program starts.
    Refused,
}

const ROUTES: [Route; 4] = [Route::Verified, Route::Job, Route::Observed, Route::Refused];

/// The Node that runs the stand-in, for a `claude` that is started with a PATH of its own.
fn node() -> String {
    let path = std::env::var_os("PATH").unwrap();
    let mut nodes = std::env::split_paths(&path).map(|dir| dir.join("node"));
    let node = nodes.find(|node| node.exists()).expect("node");
    node.to_str().unwrap().to_owned()
}

/// The owner's places on the daemon's host, apart from every directory that an agent may write.
struct Owner {
    own: TempWorkspace,
    config: TempWorkspace,
    _flags: OnlyFeatures,
}

/// What a run left.
struct Ran {
    events: Vec<Json>,
    /// What the `tool.pre` hook read from its input, when it ran, as text.
    asked: Option<String>,
    /// The environment of each hook's program.
    started: Vec<HookEnv>,
    /// Every delivery to an observe hook, from the journal.
    deliveries: Vec<HookDelivery>,
}

impl Ran {
    fn payloads(&self, kind: &str) -> Vec<&Json> {
        let events = self.events.iter().filter(|event| event["type"] == json!(kind));
        events.map(|event| &event["payload"]).collect()
    }

    /// The one decision on the agent's one call.
    fn permission(&self) -> &Json {
        let permissions = self.payloads("agent.permission");
        assert_eq!(permissions.len(), 1, "{permissions:?}");
        permissions[0]
    }

    fn envelope(&self) -> Json {
        parse(self.asked.as_ref().expect("the hook ran")).unwrap()
    }
}

impl Owner {
    fn new() -> Self {
        let own = TempWorkspace::new();
        own.write("signing-key", SIGNING);
        std::fs::set_permissions(
            own.join("signing-key"),
            std::os::unix::fs::PermissionsExt::from_mode(0o600),
        )
        .unwrap();
        // Writes what it is asked, then answers what it was told to.
        own.script("hooks/guard.sh", "cat > \"$1\"\nprintf '%s' \"$2\"");
        Owner {
            own,
            config: TempWorkspace::new(),
            _flags: only_features(&["hooks", "claude-agent-sdk"]),
        }
    }

    fn at(&self, name: &str) -> String {
        self.own.join(name).to_str().unwrap().to_owned()
    }

    /// The person's Claude Code: the stand-in, signed in.
    fn claude(&self) -> String {
        let stand_in = repository().join("packages/agents/test/fixtures/claude-sdk-stand-in.mjs");
        let text = format!(
            r#"if [ "$1" = "--version" ]; then echo "2.1.357 (Claude Code)"; exit 0; fi
if [ "$1" = "auth" ]; then echo '{{"loggedIn":true,"authMethod":"claude.ai","apiProvider":"firstParty"}}'; exit 0; fi
exec "{}" "{}" "$@""#,
            node(),
            stand_in.display(),
        );
        let program = self.own.script("claude", &text);
        program.to_str().unwrap().to_owned()
    }

    /// A `tool.pre` hook that answers this.
    fn guard(&self, answer: &Json, more: Json) -> Json {
        let mut guard = json!({
            "id": "guard",
            "event": "tool.pre",
            "command": {
                "program": self.at("hooks/guard.sh"),
                "interpreter": "/bin/sh",
                "args": [self.at("asked.json"), stringify(answer)],
            },
        });
        guard.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        guard
    }

    /// One run of a one-step workflow whose agent plays `script`, with `more` in the configuration and
    /// `hooks` reviewed and trusted by the owner.
    async fn run(&self, script: &str, agent: Json, more: Json, hooks: &[Json], route: Route) -> Ran {
        let workflow = "id: gated\nname: Gated\nversion: '1'\nstart: s\nnodes:\n  s: { type: start }\n  \
                        build: { type: agent, agent: { id: claude }, prompt: go }\n  \
                        e: { type: end, outcome: success }\nedges:\n  - { from: s, to: build }\n  \
                        - { from: build, to: e }\n";
        let workflow = self.own.write("wf/gated.yaml", workflow);
        let mut claude = json!({
            "id": "claude",
            "driver": "claude-agent-sdk",
            "command": self.claude(),
            "env": { "STAND_IN_SCRIPT": script },
        });
        let allowed: Vec<_> = hooks.iter().filter_map(|hook| hook["http"]["url"].as_str()).collect();
        let mut config = json!({
            "version": 3,
            "experimental": { "hooks": true, "claude-agent-sdk": true },
            "workflows": [workflow],
            "templates": [],
            "secrets": { "sign": { "provider": "file", "path": self.at("signing-key"), "host": "local" } },
            "hooks": { "http": { "allowedUrls": allowed }, "list": hooks },
        });
        for (whole, more) in [(&mut claude, agent), (&mut config, more)] {
            let more = more.as_object().unwrap().clone();
            whole.as_object_mut().unwrap().extend(more);
        }
        config["agents"] = json!([claude]);
        let loaded = LoadedConfig {
            config: parse_config(&config).unwrap(),
            config_dir: self.config.path().to_str().unwrap().to_owned(),
            config_file: None,
        };
        let cli = repository();
        let launch = Launch {
            host: Some(CliHost {
                node: node(),
                node_args: Vec::new(),
                cli: cli.join("packages/cli/src/main.ts").to_str().unwrap().to_owned(),
                plugin_host: String::new(),
                assets: cli.to_str().unwrap().to_owned(),
                version: "0.0.0".to_owned(),
                owned_fs_addon: None,
            }),
            ..Launch::default()
        };
        let store = StoreOpening {
            backend: StoreBackend::File,
            read_only: false,
            writer: None,
            registration: None,
            status: None,
        };
        let app = bootstrap(&loaded, &launch, &store, Lines::new()).await.unwrap();

        let store_dir = loaded.store_dir();
        let trust = daemon_hook_trust(&app, &store_dir).unwrap().unwrap();
        let variables = hook_command_variables(&loaded.config_dir, PathFlavour::Posix);
        let roots = [HookRefusedRoot {
            source: "workspace.root".to_owned(),
            path: loaded.config_dir.clone(),
        }];
        for hook in hooks {
            let hook = declared(HookOrigin::Daemon, hook);
            trust_reviewed(&trust.store, &hook, &variables, &roots).await.unwrap();
        }
        let started: Rc<RefCell<Vec<HookEnv>>> = Rc::default();
        let identity = HelloResultIdentity {
            workspace_id: "ws-1".to_owned(),
            instance_id: "daemon-1".to_owned(),
        };
        let options = ServeHookDispatchOptions {
            authorize: Some(Rc::new(|_| Box::pin(async { Ok(()) }))),
            containment: Some(containment(route, &started)),
            ..ServeHookDispatchOptions::new(&store_dir, &trust, &identity, "0.0.0")
        };
        let dispatch = serve_hook_dispatch(&app, options).await.unwrap().unwrap();
        dispatch.start().unwrap().await;

        let launch = app.generations.capture_launch(LaunchSelection::workflow("gated"));
        let run_id = launch
            .await
            .unwrap()
            .start_run(StartRunOptions::default())
            .await
            .unwrap();
        app.orchestrator.run(&run_id).await.unwrap();
        // It lets what it was told of settle first.
        dispatch.close().await;
        let events = app.orchestrator.stores().events.read(&run_id).await.unwrap();
        app.close().await;
        let journal = open_hook_journal(&store_dir, None);
        let mut deliveries = Vec::new();
        for id in journal.list().await.unwrap() {
            deliveries.extend(journal.deliveries(&id).await.unwrap());
        }
        Ran {
            events: events.iter().map(to_value).collect(),
            asked: std::fs::read_to_string(self.at("asked.json")).ok(),
            started: started.take(),
            deliveries,
        }
    }
}

fn containment(route: Route, started: &Rc<RefCell<Vec<HookEnv>>>) -> HookContainmentChoice {
    let seen = match route {
        Route::Verified => HookEndSeen::PidNamespace {
            started: true,
            holder_ended: true,
        },
        Route::Job => HookEndSeen::JobObject {
            started: true,
            job_empty: true,
            pipes_closed: true,
        },
        Route::Observed => HookEndSeen::Cgroup {
            started: true,
            leaf_empty: true,
            pipes_closed: true,
        },
        Route::Refused => {
            return Err(HookContainmentRefusal {
                code: HookContainmentRefusalCode::Unavailable,
                message: "none".to_owned(),
            });
        }
    };
    let started = started.clone();
    Ok(Rc::new(Supervisor { seen, started }))
}

/// How the stand-in takes the call that Orrery's gate did not stop.
#[derive(Clone, Copy)]
enum Then {
    /// It runs it: the marker is written.
    Runs,
    /// Claude's own check asks first, as Claude Code's does about a Bash call.
    Asks,
}

/// The model asks for a Bash call that writes a marker, which the policy allows, so the hook decides. A
/// second hook is posted the run's end, signed.
async fn marked(answer: &Json, route: Route, then: Then) -> (Ran, bool) {
    let owner = Owner::new();
    let sink = Sink::new().await;
    let marker = owner.config.join("orrery-1948-marker.txt");
    let script = match then {
        Then::Runs => format!(
            "shell {}",
            stringify(&json!({ "path": marker, "content": "orrery-1948" }))
        ),
        Then::Asks => {
            let command = format!("echo orrery-1948 > {}", marker.display());
            let call = json!({ "name": "Bash", "input": { "command": command }, "asks": true });
            format!("call {}", stringify(&call))
        }
    };
    let rule = json!({ "match": { "kind": "execute", "titlePattern": "orrery-1948" }, "decision": "allow" });
    let notify = json!({
        "id": "notify",
        "event": "run.finished",
        "http": { "url": format!("{}/hook", sink.origin), "signingKey": { "secret": "sign" } },
    });
    let hooks = [owner.guard(answer, json!({})), notify];
    let agent = json!({ "permissions": { "rules": [rule] } });
    let ran = owner.run(&script, agent, json!({}), &hooks, route).await;

    // Whatever became of the call, the run's end is told once, signed, and that is on record.
    let [request] = &sink.received()[..] else {
        panic!("{} requests", sink.received().len());
    };
    let envelope = request.envelope();
    assert_eq!(envelope["event"], json!("run.finished"));
    assert_eq!(json!(request.headers["orrery-delivery"]), envelope["deliveryId"]);
    assert_eq!(request.headers["orrery-signature"], request.signature(SIGNING));
    let ends = ran
        .deliveries
        .iter()
        .filter(|one| one.event == HookEventName::RunFinished);
    let ends: Vec<_> = ends
        .map(|one| (one.state, one.attempts, json!(one.delivery_id)))
        .collect();
    let told = (HookDeliveryState::Succeeded, 1, envelope["deliveryId"].clone());
    assert_eq!(ends, [told]);
    (ran, marker.exists())
}

#[test]
fn a_hooks_deny_stops_the_agents_call_and_the_hook_is_named() {
    for route in ROUTES {
        local(async {
            let denies = json!({ "decision": "deny", "reason": "not here" });
            let (ran, marker) = marked(&denies, route, Then::Runs).await;
            assert!(!marker, "{route:?}");
            // The SDK route decides in Claude's PreToolUse gate.
            let permission = ran.permission();
            assert_eq!(permission["decision"], json!("gate:deny:hook"), "{route:?}");
            let by = json!([{ "hookRef": "daemon/guard", "hookId": "guard", "decision": "deny" }]);
            assert_eq!(permission["rule"]["hooks"], by, "{route:?}");
            assert_eq!(ran.payloads("hook.ran").len(), 1);
            if route == Route::Refused {
                assert!(ran.asked.is_none() && ran.started.is_empty());
                return;
            }
            // It read the call from its input.
            let asked = json!({ "event": "tool.pre", "payload": { "tool": "Bash" } });
            assert_includes(&ran.envelope(), asked);
        });
    }
}

#[test]
fn a_hooks_continue_lets_the_call_run_only_where_its_end_counts() {
    let continues = json!({ "decision": "continue" });
    for route in ROUTES {
        let counts = matches!(route, Route::Verified | Route::Job);
        local(async {
            let (ran, marker) = marked(&continues, route, Then::Runs).await;
            assert_eq!(marker, counts, "{route:?}");
            assert_eq!(ran.payloads("hook.ran").len(), 1, "{route:?}");
            let (ran, _) = marked(&continues, route, Then::Asks).await;
            let decision = ran.permission()["decision"].as_str().unwrap();
            if counts {
                assert_eq!(decision, "allow");
            } else {
                assert_eq!(decision, "gate:deny:hook", "{route:?}");
            }
        });
    }
}

/// This machine as an SSH host with Claude Code. Orrery starts it only on a Linux one (`supported.sh`).
fn ssh_host() -> Option<LoopbackSshd> {
    if cfg!(target_os = "linux") {
        LoopbackSshd::start()
    } else {
        None
    }
}

/// One run whose agent is on an SSH host, where it reads `path`; the hook, which is shown all it may be,
/// denies it. Both ends are on this machine: only `claude` runs under sshd.
async fn read_on_the_ssh_host(sshd: &LoopbackSshd, remote: &TempWorkspace, path: &str) -> Ran {
    let owner = Owner::new();
    let workspace = remote.path();
    let call = json!({ "name": "Read", "input": { "file_path": path }, "cwd": workspace });
    let mut ssh = to_value(sshd.host().spec());
    ssh["id"] = json!("box");
    let more = json!({
        "hosts": [{ "id": "local", "type": "local" }, ssh],
        "workspace": { "provider": "local", "root": workspace, "hostId": "box" },
    });
    let guard = owner.guard(&json!({ "decision": "deny" }), json!({ "payload": "full" }));
    let script = format!("call {}", stringify(&call));
    let agent = json!({ "hostId": "box" });
    owner.run(&script, agent, more, &[guard], Route::Verified).await
}

#[test]
fn a_hook_for_an_agent_on_an_ssh_host_runs_here_with_paths_relative_to_the_workspace_there() {
    let Some(sshd) = ssh_host() else { return };
    local(async {
        let remote = TempWorkspace::new();
        remote.write("src/a.ts", "");
        let workspace = remote.path().to_str().unwrap();
        let ran = read_on_the_ssh_host(&sshd, &remote, &format!("{workspace}/src/a.ts")).await;
        // Asked once, by this process, which has the SDK and the permission bridge too.
        let [started] = &ran.started[..] else {
            panic!("{} programs", ran.started.len());
        };
        // No directory of this host's is claimed for an agent that is not on it.
        assert!(!started.contains_key("ORRERY_WORKSPACE_DIR"), "{started:?}");
        let shown = json!({
            "event": "tool.pre",
            "payload": { "tool": "Read", "paths": ["src/a.ts"] },
            "step": { "hostId": "box" },
        });
        assert_includes(&ran.envelope(), shown);
        let user = to_value(sshd.host().spec())["user"].as_str().unwrap().to_owned();
        for leak in [workspace, "127.0.0.1", &format!("{user}@")] {
            assert!(!ran.asked.as_ref().unwrap().contains(leak), "{leak}");
            assert!(started.values().all(|value| !value.contains(leak)), "{leak}");
        }
        // Its deny reached Claude on the SSH host.
        assert_eq!(ran.permission()["decision"], json!("gate:deny:hook"));
        let by = json!([{ "hookRef": "daemon/guard", "hookId": "guard", "decision": "deny" }]);
        assert_eq!(ran.permission()["rule"]["hooks"], by);
        let record = ran.payloads("hook.ran");
        assert_eq!(record.len(), 1);
        assert_includes(record[0], json!({ "hookId": "guard", "decision": "deny" }));
    });
}

#[test]
fn a_path_outside_the_ssh_hosts_workspace_is_shown_as_outside_even_to_a_hook_that_sees_all() {
    let Some(sshd) = ssh_host() else { return };
    local(async {
        let (remote, elsewhere) = (TempWorkspace::new(), TempWorkspace::new());
        let outside = elsewhere.join("notes.txt").to_str().unwrap().to_owned();
        let ran = read_on_the_ssh_host(&sshd, &remote, &outside).await;
        assert_eq!(ran.started.len(), 1);
        // The call's title names its path as the paths do.
        let payload = &ran.envelope()["payload"];
        assert_eq!(payload["paths"], json!(["<outside>"]));
        assert_eq!(payload["title"]["text"], json!("Read <outside>"));
        assert!(!ran.asked.unwrap().contains(elsewhere.path().to_str().unwrap()));
    });
}
