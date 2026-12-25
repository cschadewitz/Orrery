//! The session factory installs Orrery's pre-tool hook (#704, #705): it hands every local session of an
//! opted-in agent a `session_meta` that, once the agent turns out to be the adapter at a verified version,
//! puts the hook in force. Every opted-in session it cannot guard is refused, never opened without the
//! hook. The real adapters and agents are in the acceptance suites; this is the wiring around them.
//!
//! From packages/cli/test/claude-hook-wiring-704.test.ts and hook-telemetry-wiring-1000.test.ts.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_base::{ErrorCode, Json, OrreryError, Result, json};
use orrery_contracts::agents::{AgentSession, OpenSessionOptions, RelayMcpServers};
use orrery_core::features::only_features;
use orrery_daemon::config_file::orrery_protected_paths;
use orrery_daemon::session_factory::{HookInstall, IpcInventory, NATIVE_TOOL_HOOK_EXPERIMENTAL};
use orrery_guards::host_ipc_inventory::{HostIpcEndpoint, HostIpcInventory, HostIpcKind};
use orrery_guards::native_tool_hook_session::{
    CLAUDE_HOOK_VERIFIED_PAIRS, CODEX_HOOK_VERIFIED_PAIRS, HookEnvironment, HookShell, NativeToolHookChecks,
};
use orrery_guards::permissions::permission_policy_path;
use orrery_guards::pre_tool_hook_program::PRE_TOOL_HOOK_ENTRY;
use orrery_js::json::{from_value, parse, to_value};
use orrery_testkit::{Lines, local, until};

use super::{AGENT_PID, Agent, Factory, claude, codex, ssh_box};

const RUNTIME_PID: u32 = 4343;
const CODEX_PID: u32 = 4444;
const PROGRAM: &str = "/opt/orrery/orrery-daemon";

type Found<T> = std::result::Result<T, String>;

/// What Orrery finds out about the machine and its processes, faked.
struct Machine {
    program: String,
    platform: &'static str,
    /// The image that the process named by the session-start hook runs.
    claude: Found<String>,
    /// The Codex process under the agent, and the image it runs.
    codex: Found<(u32, Found<String>)>,
    /// The environment read off the Codex process.
    environment: Found<HookEnvironment>,
    shell: Found<HookShell>,
    deadline_ms: Option<u64>,
    ipc_inventory: IpcInventory,
    /// The processes whose environment was read.
    asked: Rc<RefCell<Vec<u32>>>,
}

impl Machine {
    fn that_runs(program: &str) -> Self {
        let pinned = |images: &[(&str, &str)]| {
            let (_, digest) = images.iter().find(|(target, _)| *target == "linux-x64").unwrap();
            Ok((*digest).to_owned())
        };
        Machine {
            program: program.to_owned(),
            platform: "linux",
            claude: pinned(CLAUDE_HOOK_VERIFIED_PAIRS[0].images),
            codex: Ok((CODEX_PID, pinned(CODEX_HOOK_VERIFIED_PAIRS[0].images))),
            environment: Ok(std::env::vars().collect()),
            shell: Ok(HookShell {
                program: "/bin/sh".to_owned(),
                args: vec!["-c".to_owned()],
            }),
            deadline_ms: None,
            ipc_inventory: nothing_found(),
            asked: Rc::default(),
        }
    }

    fn installs(self) -> HookInstall {
        let codex = self.codex.clone();
        let image = move |pid: u32, agent: Option<u32>| {
            let of_codex = codex.as_ref().ok().filter(|(process, _)| *process == pid);
            match of_codex {
                _ if agent != Some(AGENT_PID) => Err("not under the agent".to_owned()),
                Some((_, image)) => image.clone(),
                None if pid == RUNTIME_PID => self.claude.clone(),
                None => Err("not under the agent".to_owned()),
            }
        };
        let (codex, environment, shell, asked) = (self.codex, self.environment, self.shell, self.asked);
        let checks = NativeToolHookChecks {
            platform: Some(self.platform.to_owned()),
            arch: Some("x64".to_owned()),
            image_digest: Some(Rc::new(move |pid, agent| {
                let image = image(pid, agent);
                Box::pin(async { image })
            })),
            codex_process: Some(Rc::new(move |agent| {
                assert_eq!(agent, Some(AGENT_PID));
                let found = codex.clone().map(|(pid, _)| pid);
                Box::pin(async { found })
            })),
            codex_shell: Some(Rc::new(move || shell.clone())),
            codex_environment: Some(Rc::new(move |pid| {
                asked.borrow_mut().push(pid);
                let environment = environment.clone();
                Box::pin(async { environment })
            })),
            codex_admission_deadline_ms: self.deadline_ms,
        };
        HookInstall {
            program: Some(self.program),
            checks,
            ipc_inventory: self.ipc_inventory,
        }
    }
}

fn nothing_found() -> IpcInventory {
    Rc::new(|_, _| Box::pin(async { Ok(inventory(&[])) }))
}

fn inventory(sockets: &[&str]) -> HostIpcInventory {
    HostIpcInventory {
        endpoints: (sockets.iter())
            .map(|name| HostIpcEndpoint {
                kind: HostIpcKind::UnixSocket,
                name: (*name).to_owned(),
            })
            .collect(),
        pipes_searched: vec!["/tmp".to_owned()],
        incomplete: Vec::new(),
    }
}

/// An opted-in agent and the factory that opens it.
struct Hooked {
    factory: Factory,
    /// What else its configuration says.
    agent: Json,
    lines: Rc<Lines>,
}

impl Hooked {
    fn new(played: Agent, machine: Machine, agent: Json) -> Self {
        Hooked {
            factory: Factory::playing(played, json!({}), machine.installs()),
            agent,
            lines: Lines::new(),
        }
    }

    fn options(&self) -> OpenSessionOptions {
        let mut agent = json!({
            "id": "claude",
            "command": "claude-agent-acp",
            "nativeToolHook": "experimental",
            "permissions": { "rules": [{ "match": { "kind": "execute", "titlePattern": "^ls$" }, "decision": "allow" }] },
        });
        let more = self.agent.as_object().unwrap().clone();
        agent.as_object_mut().unwrap().extend(more);
        let mut options = self.factory.options(agent);
        options.logger = Some(self.lines.clone());
        options
    }

    async fn open(&self) -> Result<Rc<dyn AgentSession>> {
        self.factory.open(self.options()).await
    }

    async fn refused(&self) -> OrreryError {
        let Err(refused) = self.open().await else {
            panic!("it opened");
        };
        assert!(refused.is(ErrorCode::NotSupported), "{refused:?}");
        refused
    }

    fn dir(&self) -> &str {
        self.factory.workspace.path().to_str().unwrap()
    }

    fn hook_dir(&self) -> std::path::PathBuf {
        self.factory.workspace.join(".orrery/private-execution/tool-hooks")
    }

    /// The files the hook left; none, once a session is refused or closed.
    fn left(&self) -> Vec<String> {
        let entries = std::fs::read_dir(self.hook_dir()).into_iter().flatten();
        let mut names: Vec<_> = entries
            .map(|entry| entry.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    fn opened(&self) -> bool {
        self.factory.seen.borrow().options.is_some()
    }

    fn warnings(&self) -> Vec<(String, Json)> {
        let lines = self.lines.all().into_iter();
        lines.map(|line| (line.message, Json::Object(line.fields))).collect()
    }
}

fn says(refused: &OrreryError, parts: &[&str]) {
    let mut rest = refused.message();
    for part in parts {
        let at = rest.find(part);
        rest = &rest[at.unwrap_or_else(|| panic!("no {part:?} in {refused:?}"))..];
    }
}

mod in_claude {
    use super::*;

    pub(super) fn agent(info: Option<Json>) -> Agent {
        Agent {
            runtime: Some(RUNTIME_PID),
            ..Agent::that_says(info)
        }
    }

    pub(super) fn installed(info: Option<Json>) -> Hooked {
        Hooked::new(agent(info), Machine::that_runs(PROGRAM), json!({}))
    }

    #[test]
    fn writes_a_private_context_file_and_hands_the_adapter_the_settings_that_run_the_hook_with_it() {
        local(async {
            let _features = only_features(&[]);
            let t = installed(Some(claude()));
            let session = t.open().await.unwrap();
            // Every hooked session says the hook is experimental and not guard-qualified.
            assert_eq!(
                t.warnings(),
                [(NATIVE_TOOL_HOOK_EXPERIMENTAL.to_owned(), json!({ "agent": "claude" }))]
            );
            let [context, record] = <[String; 2]>::try_from(t.left()).unwrap();
            assert_eq!(record, format!("{context}.runtime.json"));
            let file = t.hook_dir().join(&context);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                assert_eq!(std::fs::metadata(&file).unwrap().permissions().mode() & 0o777, 0o600);
            }
            let protected = orrery_protected_paths(t.dir(), ".orrery", None);
            let mut context = parse(&std::fs::read_to_string(&file).unwrap()).unwrap();
            // A fresh key per session, for the Codex startup probe's receipt.
            let key = context.as_object_mut().unwrap().remove("probeKey").unwrap();
            assert_eq!(key.as_str().unwrap().len(), 64);
            // The hook program itself is read-only to the agent's native tools.
            let mut read_only = protected.read_only.clone();
            read_only.push(PROGRAM.to_owned());
            assert_eq!(
                context,
                json!({
                    "version": 1,
                    "agentId": "claude",
                    "permissions": {
                        "rules": [{ "match": { "kind": "execute", "titlePattern": "^ls$" }, "decision": "allow" }],
                    },
                    "permissionFiles": [permission_policy_path(t.dir())],
                    "workspaceCwd": t.factory.workspace.join("work"),
                    "protectedPaths": {
                        "readOnly": read_only,
                        "noAccess": protected.no_access,
                        "agentAreas": protected.agent_areas,
                    },
                })
            );
            // The context lives under a directory no agent may read (C4-01).
            let private = t.factory.workspace.join(".orrery/private-execution");
            assert!(protected.no_access.contains(&private.to_str().unwrap().to_owned()));
            let attest = json!({
                "type": "command", "command": PROGRAM, "args": [PRE_TOOL_HOOK_ENTRY, "--attest", file], "timeout": 10,
            });
            let decide = json!({
                "type": "command", "command": PROGRAM, "args": [PRE_TOOL_HOOK_ENTRY, file], "timeout": 10,
                "onFailure": "block",
            });
            let hooks = json!({
                "SessionStart": [{ "hooks": [attest] }],
                "PreToolUse": [{ "matcher": "*", "hooks": [decide] }],
            });
            assert_eq!(
                t.factory.meta(),
                Some(json!({ "claudeCode": { "options": { "settings": { "hooks": hooks } } } }))
            );
            // Orrery serves a Claude session's MCP servers itself (#704); a Codex session keeps its own.
            {
                let seen = t.factory.seen.borrow();
                let options = seen.options.as_ref().unwrap();
                let Some(RelayMcpServers::When(relay)) = &options.relay_mcp_servers else {
                    panic!("the relay does not ask who the agent is");
                };
                let relayed = |info: Json| relay(Some(&from_value(info).unwrap()));
                assert_eq!((relayed(claude()), relayed(codex()), relay(None)), (true, false, false));
                // The session's host services wait on the factory's admission.
                assert!(options.admission.as_ref().unwrap().peek().unwrap().is_ok());
            }
            session.close().await.unwrap();
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn removes_the_context_file_when_the_agents_connection_ends_without_a_close() {
        local(async {
            let _features = only_features(&[]);
            let t = installed(Some(claude()));
            let _session = t.open().await.unwrap();
            assert_eq!(t.left().len(), 2);
            t.factory.session.session.close().await.unwrap();
            until(|| t.left().is_empty()).await;
        });
    }

    /// What the session did stands. That something stayed behind is for the log.
    #[test]
    fn closes_well_and_says_so_when_a_file_of_the_hook_cannot_be_removed() {
        local(async {
            let _features = only_features(&[]);
            let t = installed(Some(claude()));
            let session = t.open().await.unwrap();
            for name in t.left() {
                std::fs::remove_file(t.hook_dir().join(&name)).unwrap();
                std::fs::create_dir(t.hook_dir().join(&name)).unwrap();
            }
            session.close().await.unwrap();
            let failed = || {
                let lines = t.warnings().into_iter();
                lines
                    .filter(|(line, _)| line == "a session's pre-tool hook could not be taken away")
                    .collect::<Vec<_>>()
            };
            until(|| !failed().is_empty()).await;
            assert_eq!(failed().len(), 1);
            assert_eq!(failed()[0].1["agent"], json!("claude"));
        });
    }

    #[test]
    fn refuses_an_agent_it_is_not_verified_with_writes_nothing_and_says_how_to_opt_out() {
        local(async {
            let _features = only_features(&[]);
            let adapter = |version: &str| json!({ "name": claude()["name"], "version": version });
            for (info, why) in [
                (
                    Some(json!({ "name": "orrery-scripted-agent", "version": "1.0.0" })),
                    "does not take Orrery's hook",
                ),
                (None, "did not say"),
                (Some(adapter("0.95.0")), "verified the hook only with"),
                (Some(adapter("9.0.0")), "verified the hook only with"),
            ] {
                let t = installed(info);
                says(&t.refused().await, &[why, "remove nativeToolHook"]);
                assert_eq!(t.left(), [""; 0]);
                let seen = t.factory.seen.borrow();
                let admission = seen.options.as_ref().unwrap().admission.clone().unwrap();
                assert!(admission.peek().unwrap().is_err(), "the held requests are refused");
            }
        });
    }

    #[test]
    fn refuses_the_started_session_before_any_work_when_its_runtime_is_not_the_verified_one() {
        local(async {
            let _features = only_features(&[]);
            let gone = "process 4343 is not running under the agent Orrery started";
            for (runtime, image, why) in [
                (None, Ok("0".repeat(64)), "did not report itself"),
                (Some(RUNTIME_PID), Ok("0".repeat(64)), "is not the one Orrery verified"),
                (Some(RUNTIME_PID), Err(gone.to_owned()), "could not attest"),
            ] {
                let mut machine = Machine::that_runs(PROGRAM);
                machine.claude = image;
                let played = Agent {
                    runtime,
                    ..Agent::that_says(Some(claude()))
                };
                let t = Hooked::new(played, machine, json!({}));
                says(&t.refused().await, &[why]);
                assert!(t.opened() && t.factory.session.closed.get());
                assert_eq!(t.left(), [""; 0]);
            }
        });
    }

    #[test]
    fn refuses_a_platform_the_acceptance_test_does_not_cover() {
        local(async {
            let _features = only_features(&[]);
            let mut machine = Machine::that_runs(PROGRAM);
            machine.platform = "win32";
            let t = Hooked::new(agent(Some(claude())), machine, json!({}));
            says(&t.refused().await, &["not win32"]);
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn refuses_a_session_when_orrery_has_no_hook_program_before_anything_starts() {
        local(async {
            let _features = only_features(&[]);
            let install = HookInstall {
                program: None,
                ..Machine::that_runs(PROGRAM).installs()
            };
            let mut t = installed(Some(claude()));
            t.factory = Factory::playing(agent(Some(claude())), json!({}), install);
            t.refused().await;
            assert!(!t.opened());
        });
    }

    #[test]
    fn refuses_an_opted_in_agent_on_another_host_before_anything_starts() {
        local(async {
            let _features = only_features(&[]);
            let t = installed(Some(claude()));
            let mut options = t.options();
            options.host = ssh_box();
            let refused = t.factory.refused(options, ErrorCode::NotSupported).await;
            says(&refused, &["nativeToolHook: experimental"]);
        });
    }

    /// `on` predates the shipped hook and is kept for a guard-qualified one (#704 review): a config
    /// written while it was refused must not start running the unqualified hook.
    #[test]
    fn leaves_a_config_that_set_the_hook_on_inactive_until_it_opts_in_again_with_experimental() {
        local(async {
            let _features = only_features(&[]);
            let machine = Machine::that_runs(PROGRAM);
            let old = Hooked::new(agent(Some(claude())), machine, json!({ "nativeToolHook": "on" }));
            let refused = old.refused().await;
            says(
                &refused,
                &[
                    "nativeToolHook: on, which is kept for a guard-qualified hook",
                    "set nativeToolHook: experimental",
                ],
            );
            assert!(!old.opened());
            assert_eq!((old.left(), old.warnings()), (vec![], vec![]));
        });
    }

    #[test]
    fn installs_nothing_and_refuses_nothing_unless_the_agent_opts_in() {
        local(async {
            let _features = only_features(&[]);
            let scripted = json!({ "name": "orrery-scripted-agent", "version": "1.0.0" });
            for (info, host) in [
                (Some(claude()), None),
                (Some(scripted), None),
                (None, None),
                (Some(claude()), Some(ssh_box())),
            ] {
                let machine = Machine::that_runs(PROGRAM);
                let off = Hooked::new(agent(info), machine, json!({ "nativeToolHook": "off" }));
                let mut options = off.options();
                options.host = host.unwrap_or(options.host);
                off.factory.open(options).await.unwrap();
                // Only the mode pin's note of which agent it is: no metadata reaches the agent.
                assert_eq!((off.factory.meta(), off.left()), (None, vec![]));
            }
        });
    }

    #[test]
    fn sets_claude_codes_memory_switch_beside_the_hooks_settings_with_project_memory_on() {
        local(async {
            let _features = only_features(&["project-memory"]);
            let t = installed(Some(claude()));
            let session = t.open().await.unwrap();
            let settings = t.factory.meta().unwrap()["claudeCode"]["options"]["settings"].take();
            assert!(settings["hooks"].is_object());
            assert_eq!(settings["autoMemoryEnabled"], false);
            assert_eq!(settings["env"], json!({ "CLAUDE_CODE_DISABLE_AUTO_MEMORY": "1" }));
            let memory = to_value(session.own_memory().unwrap());
            assert_eq!(
                [&memory["asked"], &memory["switch"], &memory["sent"], &memory["effect"]],
                ["off", "claude-code-settings", "off", "unknown"]
            );
            session.close().await.unwrap();
        });
    }
}

/// The spools of kept tool calls, which only Unix has.
#[cfg(unix)]
mod telemetry {
    use orrery_guards::hook_telemetry::record_hook_telemetry;
    use orrery_js::json::stringify;
    use orrery_model::HookTelemetryLine;

    use super::in_claude::{agent, installed};
    use super::*;

    #[test]
    fn makes_a_telemetry_spool_only_when_the_agent_keeps_it_and_reads_it_to_the_end() {
        local(async {
            let _features = only_features(&[]);
            let spool = |t: &Hooked| t.left().iter().any(|name| name.ends_with(".spool"));
            let plain = installed(Some(claude()));
            let session = plain.open().await.unwrap();
            assert!(session.hook_telemetry().is_none() && !spool(&plain));
            session.close().await.unwrap();

            let keeps = json!({ "diagnostics": { "toolCalls": "keep" } });
            let t = Hooked::new(agent(Some(claude())), Machine::that_runs(PROGRAM), keeps);
            let session = t.open().await.unwrap();
            let telemetry = session.hook_telemetry().unwrap();
            assert!(spool(&t));
            // The hook is told of it in its context.
            let left = t.left();
            let context = left
                .iter()
                .find(|name| name.ends_with(".json") && !name.ends_with(".runtime.json"));
            let context = std::fs::read_to_string(t.hook_dir().join(context.unwrap())).unwrap();
            let target = from_value(parse(&context).unwrap()["telemetry"].take()).unwrap();
            let got: Rc<RefCell<Vec<HookTelemetryLine>>> = Rc::default();
            let lines = got.clone();
            telemetry.attach(Rc::new(move |some| {
                lines.borrow_mut().extend(some);
                Box::pin(async { Ok(()) })
            }));
            let line = telemetry_line();
            assert!(record_hook_telemetry(&target, &line));
            session.close().await.unwrap();
            assert_eq!(to_value(&*got.borrow()), json!([line]));
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn discards_the_spools_a_stopped_process_left_behind_before_the_first_hooked_session() {
        use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _};
        local(async {
            let _features = only_features(&[]);
            let t = installed(Some(claude()));
            let mut private = std::fs::DirBuilder::new();
            private.recursive(true).mode(0o700).create(t.hook_dir()).unwrap();
            // A pid no process has: the highest Linux allows is far below this.
            let stale = "tool-calls-99999999-00000000-0000-4000-8000-000000000000.spool";
            let mut options = std::fs::OpenOptions::new();
            let file = options.write(true).create_new(true).mode(0o600);
            let mut file = file.open(t.hook_dir().join(stale)).unwrap();
            std::io::Write::write_all(&mut file, format!("{}\n", stringify(&telemetry_line())).as_bytes()).unwrap();
            let session = t.open().await.unwrap();
            assert!(!t.left().contains(&stale.to_owned()));
            session.close().await.unwrap();
        });
    }

    fn telemetry_line() -> Json {
        json!({ "v": 1, "at": "2026-11-23T10:00:00.000Z", "tool": "Bash", "decision": "allow", "latencyMs": 1 })
    }
}

/// #705. The hook runs here: it is the daemon's own program.
#[cfg(unix)]
mod in_codex {
    use std::cell::Cell;
    use std::future::pending;
    use std::time::{Duration, Instant};

    use orrery_base::{AbortController, AbortSignal, spawn};
    use orrery_guards::codex_hook_list::CODEX_HOOK_KEY;
    use orrery_guards::host_ipc_inventory::host_ipc_caveat;
    use orrery_guards::native_tool_hook_session::{codex_hook_trust_hash, codex_pre_tool_hook_command};
    use orrery_run::orchestrator::{SessionFactory as _, SessionOrigin};
    use orrery_testkit::has_timeout;

    use super::*;

    const DAEMON: &str = env!("CARGO_BIN_EXE_orrery-daemon");
    const NO_SUCH_PROGRAM: &str = "/tmp/orrery-705-no-such-hook";

    fn machine() -> Machine {
        Machine::that_runs(DAEMON)
    }

    /// The `CODEX_CONFIG` the factory handed the adapter.
    fn config(options: Option<&OpenSessionOptions>) -> Json {
        parse(&options.unwrap().env.as_ref().unwrap()["CODEX_CONFIG"]).unwrap()
    }

    /// An adapter that lists the hook as Codex would for the `CODEX_CONFIG` it was handed, but for
    /// `change`.
    fn lists(change: Json) -> Agent {
        Agent {
            ext: Rc::new(move |seen, method, params| {
                assert_eq!(method, "_codex/hooks/list");
                let options = seen.options.as_ref();
                assert_eq!(Json::Object(params), json!({ "cwd": options.unwrap().cwd }));
                let mut hook = json!({
                    "key": CODEX_HOOK_KEY,
                    "eventName": "preToolUse",
                    "command": config(options)["hooks"]["PreToolUse"][0]["hooks"][0]["command"],
                    "matcher": "*",
                    "enabled": true,
                    "trustStatus": "trusted",
                });
                let change = change.as_object().unwrap().clone();
                hook.as_object_mut().unwrap().extend(change);
                Box::pin(async move { Ok(json!({ "hooks": [hook] })) })
            }),
            ..Agent::that_says(Some(codex()))
        }
    }

    /// An adapter that never answers.
    fn silent() -> Agent {
        Agent {
            ext: Rc::new(|_, _, _| Box::pin(pending())),
            ..Agent::that_says(Some(codex()))
        }
    }

    fn hooked(played: Agent, machine: Machine) -> Hooked {
        let agent = json!({ "id": "codex", "command": "codex-acp", "env": { "CODEX_CONFIG": r#"{"model":"m"}"# } });
        let t = Hooked::new(played, machine, agent);
        std::fs::create_dir(t.factory.workspace.join("work")).unwrap();
        t
    }

    #[test]
    fn is_handed_over_at_spawn_and_opens_once_codex_lists_it_and_it_blocks_when_run() {
        if !has_timeout() {
            return;
        }
        local(async {
            let _features = only_features(&[]);
            let asked: Rc<RefCell<Vec<Option<String>>>> = Rc::default();
            let mut machine = machine();
            let asking = asked.clone();
            machine.ipc_inventory = Rc::new(move |env, _| {
                asking.borrow_mut().push(env.get("CODEX_CONFIG").cloned());
                Box::pin(async { Ok(inventory(&["/run/user/1000/bus"])) })
            });
            let t = hooked(lists(json!({})), machine);
            let session = t.open().await.unwrap();
            assert_eq!(t.factory.meta(), None);
            // Said beside the opt-in, after the session is admitted and off its path: experimental, then
            // the potential endpoints, read from the environment the agent was started with.
            until(|| t.warnings().len() == 2).await;
            assert_eq!(
                t.warnings(),
                [
                    (NATIVE_TOOL_HOOK_EXPERIMENTAL.to_owned(), json!({ "agent": "codex" })),
                    (
                        host_ipc_caveat(&inventory(&["/run/user/1000/bus"])),
                        json!({ "agent": "codex", "ipcEndpoints": 1, "ipcIncomplete": 0 })
                    ),
                ]
            );
            assert!(matches!(&asked.borrow()[..], [Some(_)]));
            let config = config(t.factory.seen.borrow().options.as_ref());
            assert_eq!(config["model"], "m");
            let file = t.hook_dir().join(&t.left()[0]);
            let command = codex_pre_tool_hook_command(DAEMON, PRE_TOOL_HOOK_ENTRY, file.to_str().unwrap());
            let mut state = json!({});
            state[CODEX_HOOK_KEY] = json!({ "trusted_hash": codex_hook_trust_hash(&command, 30) });
            assert_eq!(
                config["hooks"],
                json!({
                    "PreToolUse": [
                        { "matcher": "*", "hooks": [{ "type": "command", "command": command, "timeout": 30 }] },
                    ],
                    "state": state,
                })
            );
            session.close().await.unwrap();
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn opens_and_closes_whatever_the_ipc_inventory_does_and_says_when_it_failed() {
        if !has_timeout() {
            return;
        }
        local(async {
            let _features = only_features(&[]);
            // One that never answers: the session opens, closes and cleans up all the same, and the
            // inventory is told the session ended.
            let told: Rc<RefCell<Option<AbortSignal>>> = Rc::default();
            let mut hangs = machine();
            let telling = told.clone();
            hangs.ipc_inventory = Rc::new(move |_, signal| {
                telling.replace(Some(signal));
                Box::pin(pending())
            });
            let hangs = hooked(lists(json!({})), hangs);
            let session = hangs.open().await.unwrap();
            assert_eq!(
                hangs.warnings(),
                [(NATIVE_TOOL_HOOK_EXPERIMENTAL.to_owned(), json!({ "agent": "codex" }))]
            );
            session.close().await.unwrap();
            assert_eq!(hangs.left(), [""; 0]);
            until(|| told.borrow().as_ref().is_some_and(AbortSignal::aborted)).await;

            // One that fails: the session is unaffected, and the warning says the check is incomplete.
            let mut fails = machine();
            fails.ipc_inventory = Rc::new(|_, _| Box::pin(async { Err(OrreryError::plain("boom")) }));
            let fails = hooked(lists(json!({})), fails);
            let session = fails.open().await.unwrap();
            until(|| fails.warnings().len() == 2).await;
            let (said, fields) = fails.warnings().remove(1);
            assert!(
                said.starts_with("None detected at startup; isolation has not been verified. ")
                    && said.ends_with(" The check was incomplete: the inventory failed (boom)."),
                "{said}"
            );
            assert_eq!(
                fields,
                json!({ "agent": "codex", "ipcEndpoints": 0, "ipcIncomplete": 1 })
            );
            session.close().await.unwrap();
            assert_eq!(fails.left(), [""; 0]);

            // With nowhere to say it, it is not looked for at all.
            let looked = Rc::new(Cell::new(false));
            let mut quiet = machine();
            let looking = looked.clone();
            quiet.ipc_inventory = Rc::new(move |_, _| {
                looking.set(true);
                Box::pin(async { Ok(inventory(&[])) })
            });
            let quiet = hooked(lists(json!({})), quiet);
            let mut options = quiet.options();
            options.logger = None;
            quiet.factory.open(options).await.unwrap().close().await.unwrap();
            assert!(!looked.get());
        });
    }

    #[test]
    fn is_refused_unless_codex_lists_the_hook_in_force() {
        local(async {
            let _features = only_features(&[]);
            for change in [
                json!({ "trustStatus": "untrusted" }),
                json!({ "enabled": false }),
                json!({ "command": "something else" }),
                json!({ "key": "other" }),
            ] {
                let t = hooked(lists(change), machine());
                says(&t.refused().await, &["nativeToolHook: experimental"]);
                assert_eq!(t.left(), [""; 0]);
            }
        });
    }

    /// The fail-closed line turns the missing program into a block (#1026), but one without the hook's
    /// receipt, so the probe still refuses the session, and says how it failed.
    #[test]
    fn is_refused_when_the_hook_does_not_block_as_codex_would_run_it() {
        local(async {
            let _features = only_features(&[]);
            let t = hooked(lists(json!({})), Machine::that_runs(NO_SUCH_PROGRAM));
            let refused = t.refused().await;
            says(&refused, &["did not block", "receipt"]);
            let probe = &refused.details().unwrap()["probe"];
            assert_eq!(
                (&probe["outcome"], &probe["exitCode"], &probe["receipt"]),
                (&json!("no-receipt"), &json!(2), &json!("absent"))
            );
            assert!(probe["shell"].is_string());
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn runs_its_startup_check_in_the_environment_read_off_the_codex_process_not_the_daemons() {
        if !has_timeout() {
            return;
        }
        local(async {
            let _features = only_features(&[]);
            let dir = orrery_testkit::TempWorkspace::new();
            let seen = dir.join("seen");
            // A shell that notes the variable only Codex's environment has, and the arguments it was
            // given, then runs the real one.
            let shell = dir.script(
                "sh",
                &format!(
                    "printf '%s %s' \"$ONLY_IN_CODEX\" \"$1\" > '{}'\nexec /bin/sh \"$@\"",
                    seen.display()
                ),
            );
            let mut machine = machine();
            let environment = machine.environment.as_mut().unwrap();
            environment.insert("ONLY_IN_CODEX".to_owned(), "from-codex".to_owned());
            machine.shell.as_mut().unwrap().program = shell.to_str().unwrap().to_owned();
            let asked = machine.asked.clone();
            let t = hooked(lists(json!({})), machine);
            let session = t.open().await.unwrap();
            assert_eq!(*asked.borrow(), [CODEX_PID]);
            assert_eq!(std::fs::read_to_string(seen).unwrap(), "from-codex -c");
            session.close().await.unwrap();
        });
    }

    #[test]
    fn stops_its_startup_checks_when_the_session_ends_while_they_run() {
        local(async {
            let _features = only_features(&[]);
            let agent = AbortController::new();
            let played = Agent {
                ended: agent.signal(),
                ..silent()
            };
            let t = hooked(played, machine());
            let started = Instant::now();
            spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                agent.abort_default();
            });
            let why = "session ended before Orrery's startup checks of the hook finished";
            says(&t.refused().await, &[why]);
            assert!(started.elapsed() < Duration::from_secs(5));
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn stops_its_startup_checks_when_the_run_is_cancelled() {
        local(async {
            let _features = only_features(&[]);
            let run = AbortController::new();
            let origin = SessionOrigin {
                run_id: "run-1".to_owned(),
                generation_id: None,
                remotes: None,
                pool: None,
                check_pick: None,
                review: None,
                incoming: None,
                signal: Some(run.signal()),
            };
            let t = hooked(silent(), machine());
            let started = Instant::now();
            spawn(async move {
                tokio::time::sleep(Duration::from_millis(100)).await;
                run.abort_default();
            });
            let Err(refused) = t.factory.sessions.open(t.options(), Some(origin)).await else {
                panic!("it opened");
            };
            assert!(refused.is(ErrorCode::Cancelled), "{refused:?}");
            says(&refused, &["run was cancelled while Orrery checked the agent's hook"]);
            assert!(started.elapsed() < Duration::from_secs(5));
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn stops_its_startup_checks_at_one_deadline_for_all_of_them() {
        local(async {
            let _features = only_features(&[]);
            let mut machine = machine();
            machine.deadline_ms = Some(200);
            let t = hooked(silent(), machine);
            let started = Instant::now();
            let why = "startup checks of the hook did not finish within their deadline";
            says(&t.refused().await, &[why]);
            assert!(started.elapsed() < Duration::from_secs(5));
            assert_eq!(t.left(), [""; 0]);
        });
    }

    #[test]
    fn is_refused_when_the_startup_check_cannot_run_as_codex_would_run_the_hook() {
        local(async {
            let _features = only_features(&[]);
            let mut fish = machine();
            fish.shell = Err("this account's login shell is /usr/bin/fish".to_owned());
            let mut unreadable = machine();
            unreadable.environment = Err("the Codex process's environment cannot be read (EACCES)".to_owned());
            for (machine, why) in [(fish, "fish"), (unreadable, "EACCES")] {
                let t = hooked(lists(json!({})), machine);
                let refused = t.refused().await;
                says(
                    &refused,
                    &["could not run its startup check", why, "remove nativeToolHook"],
                );
                assert_eq!(t.left(), [""; 0]);
            }
        });
    }

    #[test]
    fn is_refused_when_the_codex_the_adapter_runs_is_not_the_verified_one() {
        local(async {
            let _features = only_features(&[]);
            let gone = "process 4444 is not running under the agent Orrery started";
            for (codex, why) in [
                (
                    Ok((CODEX_PID, Ok("0".repeat(64)))),
                    "is not the one Orrery verified with adapter",
                ),
                (Ok((CODEX_PID, Err(gone.to_owned()))), "could not attest"),
                (
                    Err("no Codex app-server runs under the adapter".to_owned()),
                    "could not tell which Codex",
                ),
            ] {
                let mut machine = machine();
                machine.codex = codex;
                let t = hooked(lists(json!({})), machine);
                says(&t.refused().await, &[why, "remove nativeToolHook"]);
                assert_eq!(t.left(), [""; 0]);
            }
        });
    }

    #[test]
    fn is_refused_at_an_adapter_version_the_acceptance_test_does_not_run() {
        local(async {
            let _features = only_features(&[]);
            let info = json!({ "name": codex()["name"], "version": "2.8.0" });
            let t = hooked(Agent::that_says(Some(info)), machine());
            says(&t.refused().await, &["verified the hook only with"]);
        });
    }

    #[test]
    fn is_handed_its_memories_switch_in_the_same_codex_config_as_the_hook_with_project_memory_on() {
        if !has_timeout() {
            return;
        }
        local(async {
            let _features = only_features(&["project-memory"]);
            let t = hooked(lists(json!({})), machine());
            let session = t.open().await.unwrap();
            let config = config(t.factory.seen.borrow().options.as_ref());
            assert_eq!(config["model"], "m");
            assert_eq!(config["features"], json!({ "memories": false }));
            assert!(config["hooks"].is_object());
            assert_eq!(
                super::super::record(&session),
                Some(json!({
                    "asked": "off",
                    "switch": "codex-config",
                    "sent": "off",
                    "effect": "unknown",
                    "acceptanceCoveredAdapter": true,
                    "agentInfo": codex(),
                }))
            );
            session.close().await.unwrap();
        });
    }
}
