//! Hooks (#1943, experimental flag `hooks`; docs/hooks.md "The `mcp` and `orrery` handlers"): what
//! `orrery serve` gives `mcp` hooks (`HookMcpSettings`): the decision whether the principal that
//! trusted the hook may use the catalog server, and the call itself. From
//! packages/cli/src/hook-mcp-serve.ts.
//!
//! `grant`, afresh for every attempt, in order:
//!
//! 1. The server as the active generation's catalog defines it now. One no longer there is refused,
//!    and so is one defined otherwise than the hook's trust covers.
//! 2. Its executable on the daemon's own host (`resolve_mcp_server_command`): an absolute command, or a
//!    bare name found on `PATH`. A relative path is refused: a hook has no directory it could mean.
//! 3. That program, and every argument that is an absolute path, must lie outside every directory
//!    agents can write now, by real path, as a command hook's program must.
//! 4. One credential of the trusting principal covers the server and every secret its `env` names
//!    (`HookServerUseAuthority`, audited), and the call is held to that credential.
//! 5. The secrets are read, on this host.
//!
//! All of it is decided from one generation, the one active when `grant` was asked, and holds only
//! while that very generation is active: after any applied configuration, even an unrelated one,
//! `still` is `Stale` and nothing is started or called. It is `Stale` too once a session opened since
//! step 3 can write where the program or an argument is. A later attempt prepares afresh.
//!
//! `call` starts that program with those values (`call_hook_mcp_tool`) and asks the binding again before
//! the server starts and before the tool call leaves. What step 2 or 5 could not get (not installed, a
//! secret missing) is found out here as `HookToolNotSent`, so it is tried again later.
//!
//! Every refusal is logged by hook, server and fixed reason: never a path, an argument or a value.

use std::cell::RefCell;
use std::rc::Rc;

use orrery_auth::hook_credential::{HookServerGrant, HookServerSecret, HookServerUse, HookServerUseAuthority};
use orrery_base::{LocalBoxFuture, Logger, OrreryError, Promise, Result, json, node_path as path};
use orrery_core::hooks::{
    HookPathError, HookPathRules, HookRefusedRoot, NativeRealPath, hook_path_contains, hook_real_path,
};
use orrery_guards::capability_use::{McpServerContext, mcp_server_definition_digest, resolve_mcp_server_command};
use orrery_guards::secrets::secret_host_binding;
use orrery_hooks::hook_runner::{
    HookEnv, HookMcpClient, HookMcpFailure, HookMcpToolOptions, HookMcpToolRequest, HookProcessSlots, HookSecrets,
    call_hook_mcp_tool, resolve_hook_secret_env,
};
use orrery_hooks::hooks::{
    HookGrantHeld, HookGrantStands, HookMcpCall, HookMcpSettings, HookMcpUse, HookToolGrant, hook_tool_not_sent,
};
use orrery_hosts::LocalHost;
use orrery_model::{Env, EnvValue, HookEventName, HostSpec, OrreryConfig};
use orrery_run::generation::GenerationMaterial;

pub struct ServeHookMcpOptions {
    /// The active generation: the same one until another is activated.
    pub generation: Rc<dyn Fn() -> Rc<GenerationMaterial>>,
    /// Every directory agents can write now, with the given generation's configuration; with a run's
    /// id, under that run's admitted generation too.
    pub writable_roots: WritableRoots,
    /// The directories of every agent session open now.
    pub session_directories: Rc<dyn Fn() -> Vec<String>>,
    /// Decides, on the trusting principal's credentials, and audits.
    pub authority: HookServerUseAuthority,
    pub slots: HookProcessSlots,
    pub logger: Rc<dyn Logger>,
    pub client_info: HookMcpClient,
}

pub type WritableRoots =
    Rc<dyn Fn(Rc<GenerationMaterial>, Option<String>) -> LocalBoxFuture<'static, Result<Vec<HookRefusedRoot>>>>;

/// Exactly what `call` starts.
struct Start {
    command: String,
    args: Vec<String>,
    env: HookEnv,
    run_id: Option<String>,
    event: HookEventName,
}

/// What a grant was decided for; `None` when the program or a secret could not be had.
type Prepared = Option<Start>;

/// The digest of catalog server `server` in `config`, which an `mcp` hook's trust covers.
pub fn hook_server_definition(config: &OrreryConfig, server: &str) -> Option<String> {
    let defined = config.capabilities.as_ref()?.mcp_servers.get(server)?;
    Some(mcp_server_definition_digest(
        &defined.command,
        &defined.args,
        &defined.env,
    ))
}

/// The catalog servers that `mcp` hooks call in `serve`. Clones share them.
#[derive(Clone)]
pub struct ServeHookMcp {
    options: Rc<ServeHookMcpOptions>,
    /// The end of each server started that may still be going.
    running: Rc<RefCell<Vec<Promise<()>>>>,
}

impl ServeHookMcp {
    pub fn new(options: ServeHookMcpOptions) -> Self {
        ServeHookMcp {
            options: Rc::new(options),
            running: Rc::default(),
        }
    }

    pub fn settings(&self) -> HookMcpSettings {
        let (granting, calling) = (self.clone(), self.clone());
        HookMcpSettings {
            grant: Rc::new(move |use_| {
                let mcp = granting.clone();
                Box::pin(async move { mcp.grant(use_).await })
            }),
            call: Rc::new(move |call| {
                let mcp = calling.clone();
                Box::pin(async move { mcp.call(call).await })
            }),
        }
    }

    /// Resolves once every server started so far has ended.
    pub async fn settled(&self) {
        let running = self.running.borrow().clone();
        for ended in running {
            ended.await;
        }
    }

    async fn grant(&self, use_: HookMcpUse) -> Result<HookToolGrant> {
        let warn = |reason: &str| {
            let fields = json!({ "hookRef": use_.hook_ref, "server": use_.server, "reason": reason });
            self.options.logger.warn("mcp hook: the server was not used", fields);
        };
        let refuse = |reason: &str| {
            warn(reason);
            Ok(HookToolGrant::Refused)
        };
        // One generation for every input below, and for as long as the grant is used.
        let active = (self.options.generation)();
        let config = &active.snapshot.config;
        let servers = config
            .capabilities
            .as_ref()
            .map(|capabilities| &capabilities.mcp_servers);
        let server = servers.and_then(|servers| servers.get(&use_.server));
        let local = config.hosts.iter().find_map(|host| match host {
            HostSpec::Local(spec) => Some((host, spec)),
            HostSpec::Ssh(_) => None,
        });
        let (Some(server), Some((host, spec))) = (server, local) else {
            warn("not in the catalog");
            return Ok(HookToolGrant::NotGranted);
        };
        let definition = mcp_server_definition_digest(&server.command, &server.args, &server.env);
        if use_.server_definition.as_deref() != Some(definition.as_str()) {
            return refuse("it is not defined as it was when the hook was trusted");
        }
        if server.command.contains(['\\', '/']) && !path::is_absolute(&server.command) {
            return refuse("its command is a relative path");
        }
        let nowhere = McpServerContext {
            cwd: "/",
            agent_env: &Env::new(),
        };
        let local = LocalHost::new(spec.clone());
        let found = resolve_mcp_server_command(&local, &server.command, &server.env, nowhere).await;
        let program = found.ok();
        let absolute = server.args.iter().filter(|arg| path::is_absolute(arg));
        let paths = program.iter().map(|program| &program.path).chain(absolute);
        let roots = (self.options.writable_roots)(active.clone(), use_.run_id.clone()).await?;
        let Some(real) = real_paths_outside(paths, &roots).await else {
            return refuse("its program or an argument is where agents can write");
        };

        let catalog = config.secrets.clone().unwrap_or_default();
        let mut secrets = Vec::new();
        for value in server.env.values() {
            let EnvValue::SecretRef(named) = value else { continue };
            let Some(secret) = catalog.get(&named.secret) else {
                return refuse("its env names a secret that is not defined");
            };
            secrets.push(HookServerSecret {
                secret: named.secret.clone(),
                provider: secret.provider(),
            });
        }
        let decision = self.options.authority.decide(HookServerUse {
            principal_id: use_.principal_id.clone(),
            hook_ref: use_.hook_ref.clone(),
            delivery_id: use_.delivery_id.clone(),
            server: use_.server.clone(),
            host_id: host.id().to_owned(),
            host_binding: secret_host_binding(host),
            definition,
            trusted_executable: program.as_ref().is_some_and(|program| program.trusted),
            secrets,
            run_id: use_.run_id.clone(),
        });
        let Some(decision) = decision else {
            warn("not granted to the principal that trusted the hook");
            return Ok(HookToolGrant::NotGranted);
        };
        let still = self.standing(decision, active.clone(), &roots, real);
        let held = |prepared: Prepared| {
            Ok(HookToolGrant::Granted(HookGrantHeld {
                still: still.clone(),
                prepared: Rc::new(prepared),
            }))
        };
        let Some(program) = program else {
            warn("its command was not found");
            return held(None);
        };
        let secrets = HookSecrets {
            catalog,
            host_id: host.id().to_owned(),
            // Decided and audited above, with the server, on one credential; held to it here.
            authorize: {
                let still = still.clone();
                Rc::new(move |_| {
                    let stands = still() == HookGrantStands::Yes;
                    Box::pin(async move {
                        let gone = || OrreryError::plain("no longer granted");
                        stands.then_some(()).ok_or_else(gone)
                    })
                })
            },
            read: None,
        };
        let resolved = resolve_hook_secret_env(&server.env, &use_.hook_ref, &use_.delivery_id, Some(&secrets)).await;
        let Ok(resolved) = resolved else {
            warn("a secret its env names could not be read");
            return held(None);
        };
        held(Some(Start {
            command: program.path,
            args: server.args.clone(),
            env: resolved.env,
            run_id: use_.run_id.clone(),
            event: use_.event,
        }))
    }

    /// Whether what a grant was decided from still holds.
    fn standing(
        &self,
        decision: HookServerGrant,
        active: Rc<GenerationMaterial>,
        roots: &[HookRefusedRoot],
        real: Vec<String>,
    ) -> Rc<dyn Fn() -> HookGrantStands> {
        let options = self.options.clone();
        let checked: Vec<String> = roots.iter().map(|root| root.path.clone()).collect();
        Rc::new(move || {
            if !decision.still() {
                return HookGrantStands::No;
            }
            if !Rc::ptr_eq(&(options.generation)(), &active) {
                return HookGrantStands::Stale;
            }
            let open = (options.session_directories)();
            let mut opened = open.iter().filter(|directory| !checked.contains(directory));
            if opened.any(|directory| may_contain(directory, &real)) {
                HookGrantStands::Stale
            } else {
                HookGrantStands::Yes
            }
        })
    }

    async fn call(&self, call: HookMcpCall) -> Result<orrery_hooks::hook_runner::HookMcpAnswer> {
        let prepared = call.grant.prepared.downcast_ref::<Prepared>();
        let Some(start) = prepared.and_then(Option::as_ref) else {
            return Err(hook_tool_not_sent());
        };
        let hook_id = call.hook_ref.rsplit('/').next().unwrap_or_default().to_owned();
        let request = HookMcpToolRequest {
            command: start.command.clone(),
            args: start.args.clone(),
            env: start.env.clone(),
            tool: call.tool,
            arguments: call.arguments,
            event: start.event,
            hook_id,
            delivery_id: call.delivery_id,
            run_id: start.run_id.clone(),
        };
        let running = self.running.clone();
        let options = HookMcpToolOptions {
            slots: self.options.slots.clone(),
            confirm: call.confirm,
            signal: call.signal,
            client_info: self.options.client_info.clone(),
            on_started: Some(Box::new(move |ended| {
                let mut running = running.borrow_mut();
                running.retain(|ended| !ended.is_settled());
                running.push(ended);
            })),
            scratch_root: None,
            exit_grace: None,
        };
        call_hook_mcp_tool(request, options).await.map_err(|failure| {
            let HookMcpFailure::NotSent(reason) = failure else {
                return OrreryError::foreign(failure);
            };
            let fields = json!({ "hookRef": call.hook_ref, "server": call.server, "reason": reason });
            self.options.logger.warn("mcp hook: the tool was not called", fields);
            hook_tool_not_sent()
        })
    }
}

/// The real paths of `paths`, or `None` when one is inside a directory agents can write or is unknown.
async fn real_paths_outside(paths: impl Iterator<Item = &String>, roots: &[HookRefusedRoot]) -> Option<Vec<String>> {
    let rules = HookPathRules::default();
    let read = async {
        let mut real = Vec::new();
        for path in paths {
            real.push(hook_real_path(path, rules, &NativeRealPath).await?);
        }
        for root in roots {
            let directory = hook_real_path(&root.path, rules, &NativeRealPath).await?;
            if real.iter().any(|path| hook_path_contains(&directory, path, rules)) {
                return Ok(None);
            }
        }
        Ok::<_, HookPathError>(Some(real))
    };
    read.await.ok().flatten()
}

/// Synchronous, for a directory opened since the check: whether it may contain one of the real paths `real`.
fn may_contain(directory: &str, real: &[String]) -> bool {
    if real.is_empty() {
        return false;
    }
    let rules = HookPathRules::default();
    match orrery_sys::fs::sync::realpath_native(directory) {
        Ok(at) => real.iter().any(|path| hook_path_contains(&at, path, rules)),
        Err(_) => true,
    }
}
