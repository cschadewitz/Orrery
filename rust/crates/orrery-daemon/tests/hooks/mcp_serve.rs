//! `hooks-mcp-stale-1943.test.ts` (`ServeHookMcp`): a prepared `mcp` call is bound to the configuration
//! generation it was prepared from, and to the directories agents could write then. When either changes
//! while the call waits, for a process slot or for its started server, neither the server nor the tool
//! call is started. The server is a real process; the calls go through the engine's own `run_hook_mcp`.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use orrery_auth::hook_credential::HookServerUseAuthority;
use orrery_auth::principal::{Permission, Principal, PrincipalKind, local_principal};
use orrery_base::{AbortSignal, Json, Promise, json, silent_logger};
use orrery_core::config::parse_orrery_config;
use orrery_core::features::{OnlyFeatures, only_features};
use orrery_core::hooks::HookRefusedRoot;
use orrery_daemon::hook_mcp_serve::{ServeHookMcp, ServeHookMcpOptions, hook_server_definition};
use orrery_hooks::hook_runner::{HookHttpSent, HookMcpClient, HookProcessSlots};
use orrery_hooks::hooks::{
    HookMcpRequest, HookToolCallOptions, HookToolFailure, HookToolOutcome, HookToolResult, run_hook_mcp,
};
use orrery_model::{HookEventName, WorkspaceProviderConfig};
use orrery_run::generation::{GenerationMaterial, GenerationSnapshot};
use orrery_testkit::{TempWorkspace, local, repository, until};

fn fixtures() -> PathBuf {
    // Whole, with its drive: the server starts in a directory that may be on another.
    std::path::absolute(repository().join("packages/agents/test/fixtures/hook-runner")).unwrap()
}

fn node() -> String {
    let path = std::env::var_os("PATH").unwrap();
    let mut programs = std::env::split_paths(&path)
        .map(|directory| directory.join("node").with_extension(std::env::consts::EXE_EXTENSION));
    let node = programs.find(|node| node.is_file());
    let node = node.expect("the fixture is a program for Node: put `node` on the PATH");
    node.to_str().unwrap().to_owned()
}

fn alice() -> Principal {
    let mut alice = Principal {
        id: "alice".to_owned(),
        kind: PrincipalKind::Credential,
        credential_id: Some("c1".to_owned()),
        ..local_principal()
    };
    alice.permissions.insert(Permission::HooksTrust);
    alice
}

/// What a test changes: the active generation, and the sessions open now.
struct State {
    active: RefCell<Rc<GenerationMaterial>>,
    sessions: RefCell<Vec<String>>,
}

struct World {
    _flag: OnlyFeatures,
    dir: TempWorkspace,
    state: Rc<State>,
    slots: HookProcessSlots,
    mcp: ServeHookMcp,
    trusted: Option<String>,
}

/// A fresh generation: its agents write in `workspace`, its server's token is `secret`.
struct Applied<'a> {
    workspace: PathBuf,
    secret: &'a str,
    args: &'a [&'a str],
}

impl World {
    fn new() -> Self {
        let flag = only_features(&["hooks"]);
        let dir = TempWorkspace::new();
        std::fs::write(dir.join("token"), "SYNTHETIC-TOKEN-1943-stale").unwrap();
        let state = Rc::new(State {
            active: RefCell::new(generation(&dir, &applied(&dir))),
            sessions: RefCell::default(),
        });
        let trusted = hook_server_definition(&state.active.borrow().snapshot.config, "pager");
        let slots = HookProcessSlots::new(1).unwrap();
        let (active, sessions, open) = (state.clone(), state.clone(), state.clone());
        let mcp = ServeHookMcp::new(ServeHookMcpOptions {
            generation: Rc::new(move || active.active.borrow().clone()),
            session_directories: Rc::new(move || sessions.sessions.borrow().clone()),
            writable_roots: Rc::new(move |active, _| {
                let root = |source: &str, path: &str| HookRefusedRoot {
                    source: source.to_owned(),
                    path: path.to_owned(),
                };
                let WorkspaceProviderConfig::Local(workspace) = &active.snapshot.config.workspace else {
                    unreachable!("every generation here has a local workspace")
                };
                let mut roots = vec![root("workspace.root", workspace.root.as_deref().unwrap())];
                roots.extend(open.sessions.borrow().iter().map(|path| root("session", path)));
                Box::pin(async move { Ok(roots) })
            }),
            authority: HookServerUseAuthority {
                principals: Rc::new(|_| vec![alice()]),
                audit: None,
            },
            slots: slots.clone(),
            logger: silent_logger(),
            client_info: HookMcpClient {
                name: "orrery".to_owned(),
                version: "0".to_owned(),
            },
        });
        World {
            _flag: flag,
            dir,
            state,
            slots,
            mcp,
            trusted,
        }
    }

    fn apply(&self, change: impl FnOnce(&mut Applied<'_>)) {
        let mut next = applied(&self.dir);
        change(&mut next);
        self.state.active.replace(generation(&self.dir, &next));
    }

    /// One attempt; `confirmed` is told each time the binding is asked, just before it is read.
    fn attempt(self: &Rc<Self>, confirmed: impl Fn(&World, usize) + 'static) -> Promise<HookToolResult> {
        let world = self.clone();
        let asked = Cell::new(0);
        let request = HookMcpRequest {
            hook_ref: "daemon/page".to_owned(),
            event: HookEventName::RunFinished,
            delivery_id: "hd_0123456789ABCDEFGHJKMNPQRS".to_owned(),
            server: "pager".to_owned(),
            tool: "page".to_owned(),
            input: orrery_base::JsonObject::new(),
            principal_id: "alice".to_owned(),
            server_definition: self.trusted.clone(),
            run_id: None,
            timeout_seconds: 20,
        };
        let options = HookToolCallOptions {
            confirm_trust: Rc::new(move || {
                asked.set(asked.get() + 1);
                confirmed(&world, asked.get());
                Ok(())
            }),
            before_send: None,
            signal: None,
        };
        let settings = self.mcp.settings();
        Promise::spawn(async move { run_hook_mcp(request, &settings, options).await })
    }

    /// How many of `what` the server's own log has: `started` or `call`.
    fn seen(&self, what: &str) -> usize {
        let log = std::fs::read_to_string(self.dir.join("server.jsonl")).unwrap_or_default();
        let line = |line: &str| orrery_js::json::parse(line).unwrap();
        log.lines().filter(|text| line(text).get(what).is_some()).count()
    }
}

fn applied(dir: &TempWorkspace) -> Applied<'static> {
    Applied {
        workspace: dir.join("ws"),
        secret: "token",
        args: &[],
    }
}

fn generation(dir: &TempWorkspace, applied: &Applied<'_>) -> Rc<GenerationMaterial> {
    let text = |path: PathBuf| path.to_str().unwrap().to_owned();
    let mut args = vec![
        text(fixtures().join("mcp-server.mjs")),
        text(dir.join("server.jsonl")),
        "ok".to_owned(),
    ];
    args.extend(applied.args.iter().map(|arg| (*arg).to_owned()));
    let config: Json = json!({
        "version": 3,
        "experimental": { "hooks": true },
        "workspace": { "provider": "local", "root": text(applied.workspace.clone()) },
        "workflows": [],
        "templates": [],
        "agents": [{ "id": "a", "command": "true" }],
        "secrets": { "token": { "provider": "file", "path": text(dir.join(applied.secret)), "host": "local" } },
        "capabilities": {
            "mcpServers": { "pager": { "command": node(), "args": args, "env": { "TOKEN": { "secret": "token" } } } },
        },
    });
    let snapshot = GenerationSnapshot {
        id: "generation".to_owned(),
        saved_revision: String::new(),
        config: parse_orrery_config(&config).unwrap(),
        workflows: Vec::new(),
        workflow_definitions: None,
        templates: Vec::new(),
        workspace_inputs: None,
        runtime_binding: None,
        runtime_fingerprint: None,
        runtime_bootstrap_bound: None,
        runtime_hosts: None,
        effective_agents: None,
        effective_roles: None,
        plugin_restoration: None,
    };
    Rc::new(GenerationMaterial {
        snapshot: Rc::new(snapshot),
        agents: Rc::default(),
        workflows: Rc::default(),
        templates: Rc::default(),
        executors: None,
    })
}

type Change = fn(&World);

const CHANGES: [(&str, Change); 4] = [
    ("an unrelated configuration is applied", |world| world.apply(|_| {})),
    ("agents may now write where the server's script is", |world| {
        world.apply(|next| next.workspace = fixtures());
    }),
    ("the secret's binding changes", |world| {
        world.apply(|next| next.secret = "another");
    }),
    ("a session opens where the server's script is", |world| {
        let there = fixtures().to_str().unwrap().to_owned();
        world.state.sessions.borrow_mut().push(there);
    }),
];

#[track_caller]
fn not_called(result: &HookToolResult, failure: HookToolFailure, name: &str) {
    assert_eq!(
        (result.outcome, result.failure, result.sent),
        (HookToolOutcome::Failed, Some(failure), HookHttpSent::No),
        "{name}"
    );
}

#[test]
fn starts_no_server_when_something_changes_while_it_waits_for_a_slot() {
    for (name, change) in CHANGES {
        local(async move {
            let world = Rc::new(World::new());
            let held = AbortSignal::timeout(Duration::from_secs(20));
            let held = world.slots.acquire(&held, HookEventName::ToolPre).await.unwrap();
            let attempt = world.attempt(|_, _| {});
            // Prepared and confirmed once: the call now waits for the slot held here.
            until(|| world.slots.waiting() == 1).await;
            change(&world);
            drop(held);
            not_called(&attempt.await, HookToolFailure::Connect, name);
            world.mcp.settled().await;
            assert_eq!(world.seen("started"), 0, "{name}");
        });
    }
}

#[test]
fn calls_no_tool_when_something_changes_while_its_server_starts() {
    for (name, change) in CHANGES {
        local(async move {
            let world = Rc::new(World::new());
            // Asked before the call, before the start, and (the third time) before `tools/call`.
            let attempt = world.attempt(move |world, time| {
                if time == 3 {
                    change(world);
                }
            });
            not_called(&attempt.await, HookToolFailure::Connect, name);
            world.mcp.settled().await;
            assert_eq!((world.seen("started"), world.seen("call")), (1, 0), "{name}");
        });
    }
}

#[test]
fn prepares_afresh_at_the_next_attempt_under_the_configuration_active_then() {
    local(async {
        let world = Rc::new(World::new());
        let attempt = world.attempt(|world, time| {
            if time == 2 {
                world.apply(|_| {});
            }
        });
        not_called(&attempt.await, HookToolFailure::Connect, "changed before the start");
        assert_eq!(world.seen("started"), 0);
        assert_eq!(world.attempt(|_, _| {}).await.outcome, HookToolOutcome::Ok);
        world.mcp.settled().await;
        assert_eq!(world.seen("call"), 1);

        world.apply(|next| next.workspace = fixtures());
        let refused = world.attempt(|_, _| {}).await;
        not_called(
            &refused,
            HookToolFailure::Refused,
            "its script is where agents can write",
        );
        assert_eq!(world.seen("started"), 1);
    });
}

#[test]
fn never_starts_a_server_defined_otherwise_than_the_hooks_trust_covers_whatever_the_grant() {
    local(async {
        let world = Rc::new(World::new());
        world.apply(|next| next.args = &["--other"]);
        let refused = world.attempt(|_, _| {}).await;
        not_called(&refused, HookToolFailure::Refused, "defined otherwise");
        assert_eq!(world.seen("started"), 0);
    });
}

#[test]
fn goes_on_when_a_session_opens_elsewhere() {
    local(async {
        let world = Rc::new(World::new());
        std::fs::create_dir(world.dir.join("elsewhere")).unwrap();
        let attempt = world.attempt(|world, time| {
            if time == 2 {
                let elsewhere = world.dir.join("elsewhere").to_str().unwrap().to_owned();
                world.state.sessions.borrow_mut().push(elsewhere);
            }
        });
        assert_eq!(attempt.await.outcome, HookToolOutcome::Ok);
        world.mcp.settled().await;
        assert_eq!(world.seen("call"), 1);
    });
}

#[test]
fn a_secret_that_cannot_be_read_calls_nothing_and_is_tried_again_later() {
    local(async {
        let world = Rc::new(World::new());
        std::fs::remove_file(world.dir.join("token")).unwrap();
        let unread = world.attempt(|_, _| {}).await;
        not_called(&unread, HookToolFailure::Connect, "no secret");
        std::fs::write(world.dir.join("token"), "SYNTHETIC-TOKEN-1943-stale").unwrap();
        assert_eq!(world.attempt(|_, _| {}).await.outcome, HookToolOutcome::Ok);
        world.mcp.settled().await;
        assert_eq!((world.seen("started"), world.seen("call")), (1, 1));
    });
}
