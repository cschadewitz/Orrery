//! Starting `codex app-server`: the checks before the start, the process, and what binds the two.

use std::rc::Rc;

use orrery_base::{AbortController, AbortSignal, ErrorCode, OrreryError, ProcessExit, Result};
use orrery_contracts::agents::{AgentSecretDelivery as _, SpawnAgentOptions, SshTransport, with_startup_termination};
use orrery_guards::codex_image::{
    CODEX_IMAGE_CHECK_TIMEOUT_MS, CODEX_VERIFIED_PACKAGE_FILES, ImageIdentity, RealFs, SealedInstall, bounded_check,
    check_codex_install_sealed, check_codex_package, check_system_bwrap, codex_version_for_image, file_image_identity,
    own_child_image_digest,
};
use orrery_guards::process_cleanup::process_cleanup;
use orrery_guards::secrets::{EnvSecretDelivery, fill_mcp_secrets, redact_error};
use orrery_model::secrets::literal_env;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::codex_app_server_mcp::codex_mcp_servers_config;
use crate::codex_app_server_remote::{CodexSshLaunchOptions, codex_ssh_launch};
use crate::start::start;

use super::options::{CodexLaunchSeal, CodexPackageCheckAsk};
use super::outcomes::{STARTUP_EXIT_WAIT_MS, codex_image_refusal, codex_startup_failure, exited_within};
use super::state::{Connection, Session};

/// Why a start must not go on: the session stopped, or the prompt it is for was cancelled.
pub(super) type Stopped<'a> = &'a dyn Fn() -> Option<OrreryError>;

fn go_on(stopped: Stopped<'_>) -> Result<()> {
    stopped().map_or(Ok(()), Err)
}

/// `token` as an abort signal. A check's token always fires in the end: at its deadline, or once it
/// is done.
fn signal_of(token: &CancellationToken) -> AbortSignal {
    let (controller, token) = (AbortController::new(), token.clone());
    let signal = controller.signal();
    orrery_base::spawn(async move {
        token.cancelled().await;
        controller.abort_default();
    });
    signal
}

impl Session {
    fn image_refusal(&self, why: &str, details: Value) -> OrreryError {
        codex_image_refusal(self.agent_id(), &self.setup.image_target, why, Some(details))
    }

    /// A refusal on a restart ends the session: nothing is tried again.
    fn refused_start(self: &Rc<Self>, replacement: bool, refusal: OrreryError) -> OrreryError {
        if replacement {
            self.break_session(refusal.clone());
        }
        refusal
    }

    fn own(&self, c: &Rc<Connection>, replacement: bool) {
        self.owned.borrow_mut().push(c.clone());
        if replacement {
            *self.starting.borrow_mut() = Some(c.clone());
        }
    }

    /// Start `codex app-server`, handshake and check the login. The session owns the process from
    /// its spawn (`owned`, and `starting` for a replacement), so a close or cancel can stop it at any
    /// step; `stopped` says why it must not go on. The process is stopped on any failure.
    pub async fn connect(self: &Rc<Self>, replacement: bool, stopped: Stopped<'_>) -> Result<Rc<Connection>> {
        match &self.setup.remote {
            Some(host) => self.connect_remote(host.clone(), replacement, stopped).await,
            None => self.connect_local(replacement, stopped).await,
        }
    }

    /// Start `codex app-server` on the SSH host (#1166): the host checks the file it finds against
    /// Orrery's pins and binds the process it starts to it before Orrery speaks to it, and the launch
    /// is owned from the spawn, so a close or cancel stops it there at any step.
    async fn connect_remote(
        self: &Rc<Self>,
        host: Rc<dyn SshTransport>,
        replacement: bool,
        stopped: Stopped<'_>,
    ) -> Result<Rc<Connection>> {
        go_on(stopped)?;
        let (setup, opts, agent_id) = (&self.setup, self.opts(), self.agent_id().to_owned());
        let host_id = host.id().to_owned();
        // Before the launch: nothing may fail between its start and the session owning it.
        let mcp_servers = codex_mcp_servers_config(
            self.agent_id(),
            &fill_mcp_secrets(&setup.secret_plan, &indexmap::IndexMap::new()),
        )?;
        let mut env = literal_env(&setup.spec.env);
        env.extend(opts.env.clone().unwrap_or_default());
        let launch = codex_ssh_launch(CodexSshLaunchOptions {
            host,
            agent_id: agent_id.clone(),
            command: setup.spec.command.clone(),
            args: setup.spec.args.clone(),
            cwd: opts.cwd.clone(),
            env,
            withheld: setup.secret_plan.withheld_env.clone(),
            image_refusal: Rc::new(move |target, why, details| codex_image_refusal(&agent_id, target, why, details)),
            heartbeat: opts.overrides.remote_heartbeat,
            pins: opts.overrides.remote_pins.clone(),
            start_timeout_ms: None,
        })?;
        let stop = {
            let launch = launch.clone();
            Box::new(move || {
                let launch = launch.clone();
                start(async move { launch.cleanup().await })
            })
        };
        let c = Connection::new(launch.handle(), stop, mcp_servers);
        self.own(&c, replacement);
        let started = match launch.ready().await {
            Ok(started) => started,
            Err(error) => {
                // The launch's `exited` settles only once the host confirmed nothing of it runs there,
                // not when ssh here ends: it is what the failure carries, so a caller holding the
                // session's slot keeps it until then. A stop the host cannot confirm is the failure
                // itself, and on a restart it ends the session: no replacement starts beside what may
                // still run there.
                let exited = c.proc.exited();
                if let Err(unconfirmed) = c.cleanup().await {
                    let failure = if unconfirmed.is_orrery() {
                        unconfirmed
                    } else {
                        OrreryError::new(
                            ErrorCode::AgentTransport,
                            format!(
                                "agent {}: Orrery could not confirm the launch on host {host_id} stopped",
                                self.agent_id()
                            ),
                        )
                        .with_details(json!({ "reason": "remote-cleanup-unconfirmed" }))
                    };
                    let failure = self.refused_start(replacement, failure);
                    return Err(with_startup_termination(failure, exited));
                }
                let why = stopped();
                let given_up = why.is_some();
                let failure = why.unwrap_or_else(|| redact_error(error, &self.values()));
                let refused = !given_up && failure.is_orrery() && failure.is(ErrorCode::NotSupported);
                let failure = self.refused_start(replacement && refused, failure);
                return Err(with_startup_termination(failure, exited));
            }
        };
        *c.image_version.borrow_mut() = Some(started.version.clone());
        *self.remote_start.borrow_mut() = Some(started);
        self.handshake(&c, replacement, stopped).await?;
        Ok(c)
    }

    /// The seal check (#1286) under its own deadline: what it found, or why not.
    async fn seal_check(&self) -> std::result::Result<SealedInstall, String> {
        let overrides = &self.opts().overrides;
        let command = &self.setup.spec.command;
        let mut found = None;
        let slot = &mut found;
        let timeout_ms = overrides
            .package_check_timeout_ms
            .unwrap_or(CODEX_IMAGE_CHECK_TIMEOUT_MS);
        let problem = bounded_check(timeout_ms, async move |stop| {
            let checked = match &overrides.install_seal_check {
                Some(check) => check(command.clone(), signal_of(&stop)).await?,
                None => check_codex_install_sealed(
                    command,
                    &self.setup.image_target,
                    Some(&stop),
                    CODEX_VERIFIED_PACKAGE_FILES,
                    &RealFs,
                )
                .await
                .map_err(OrreryError::foreign)?,
            };
            match checked {
                Ok(install) => {
                    *slot = Some(install);
                    Ok::<_, OrreryError>(None)
                }
                Err(problem) => Ok(Some(problem)),
            }
        })
        .await;
        match problem {
            Some(problem) => Err(problem),
            None => found.ok_or_else(|| "Orrery's seal check gave no result".to_owned()),
        }
    }

    /// The rest of the package Codex runs from it (its sandbox, code-mode host and rg), and any
    /// bubblewrap on its PATH that Codex would run instead of its own (#1286). One deadline for the
    /// whole check.
    async fn package_problem(&self, version: &str) -> Option<String> {
        let overrides = &self.opts().overrides;
        let command = &self.setup.spec.command;
        let path = self.setup.child_path.as_deref();
        let timeout_ms = overrides
            .package_check_timeout_ms
            .unwrap_or(CODEX_IMAGE_CHECK_TIMEOUT_MS);
        bounded_check(timeout_ms, async move |stop| {
            if let Some(check) = &overrides.package_check {
                let asked = CodexPackageCheckAsk {
                    command: command.clone(),
                    version: version.to_owned(),
                    signal: signal_of(&stop),
                    path: path.map(str::to_owned),
                };
                return check(asked).await;
            }
            let target = &self.setup.image_target;
            let pins = CODEX_VERIFIED_PACKAGE_FILES;
            let package = check_codex_package(command, version, target, Some(&stop), pins).await;
            match package.map_err(OrreryError::foreign)? {
                Some(problem) => Ok(Some(problem)),
                None => check_system_bwrap(path, Some(&stop), &RealFs)
                    .await
                    .map_err(OrreryError::foreign),
            }
        })
        .await
    }

    /// Codex's own file, checked before it is started, on every start: nothing it is not runs, and no
    /// secret is read for it (the host reads them as it starts the process). A restart onto another
    /// build ends the session (#1162).
    async fn check_file(
        self: &Rc<Self>,
        replacement: bool,
        stopped: Stopped<'_>,
    ) -> Result<(ImageIdentity, &'static str)> {
        let command = &self.setup.spec.command;
        let file = match &self.opts().overrides.image_file {
            Some(check) => check(command.clone()).await,
            None => file_image_identity(command, CODEX_IMAGE_CHECK_TIMEOUT_MS, None).await,
        };
        // A close or cancel during the check wins: nothing is started, and no secret resolved, after
        // it.
        go_on(stopped)?;
        let (why, details) = match file {
            Ok(file) => match codex_version_for_image(&file.sha256, &self.setup.image_target) {
                Some(version) => return Ok((file, version)),
                None => (
                    "the Codex at its command is not a build Orrery verified. Set the agent's command to the native \
                     codex binary of a verified version (an npm install's codex command is a Node script, which then \
                     starts that binary)"
                        .to_owned(),
                    json!({ "sha256": file.sha256 }),
                ),
            },
            Err(error) => (
                format!("Orrery could not check the Codex at its command before starting it: {error}"),
                Value::Null,
            ),
        };
        Err(self.refused_start(replacement, self.image_refusal(&why, details)))
    }

    /// Why the start is not sealed, given what was found before any digest was read. Sealed only if
    /// the install was protected then, is the same files now, and the entrypoint's digest came from
    /// that protected inode (#1286).
    async fn unsealed(
        &self,
        before: &std::result::Result<SealedInstall, String>,
        file: &ImageIdentity,
        stopped: Stopped<'_>,
    ) -> Result<Option<String>> {
        let before = match before {
            Ok(before) => before,
            Err(problem) => return Ok(Some(problem.clone())),
        };
        let after = self.seal_check().await;
        go_on(stopped)?;
        Ok(match after {
            Err(problem) => Some(problem),
            Ok(after) if !after.files.iter().eq(before.files.iter()) => {
                Some("the protected install changed while Orrery checked it".to_owned())
            }
            Ok(_) if before.files.get(&self.setup.spec.command) != Some(&format!("{}:{}", file.dev, file.ino)) => {
                Some("the Codex Orrery read for its digest is not the file its protected lookup reaches".to_owned())
            }
            Ok(_) => None,
        })
    }

    async fn connect_local(self: &Rc<Self>, replacement: bool, stopped: Stopped<'_>) -> Result<Rc<Connection>> {
        let opts = self.opts();
        // Whether the install is protected from the user's own processes (#1286), checked before any
        // digest is read, so the digests below can be bound to it. Under `require` an install that is
        // not is refused here, before anything else is read or started.
        let sealed_before = self.seal_check().await;
        go_on(stopped)?;
        let seal_refusal = |why: &str| {
            let refusal = self.image_refusal(
                &format!(
                    "the start would not be sealed: {why}. Install Codex where only root can change it (every \
                     directory on the way, and its package files, owned by root and writable by no one else)"
                ),
                json!({ "check": "codex-install-seal", "reason": "codex-install-not-sealed" }),
            );
            self.refused_start(replacement, refusal)
        };
        let must_be_sealed = opts.launch_seal == CodexLaunchSeal::Require;
        if let Err(problem) = &sealed_before
            && must_be_sealed
        {
            return Err(seal_refusal(problem));
        }
        let (checked, version) = self.check_file(replacement, stopped).await?;
        // A result that arrives after the deadline, or after a close or cancel, never lets the start
        // go on.
        let package_problem = self.package_problem(version).await;
        go_on(stopped)?;
        if let Some(problem) = package_problem {
            let refusal = self.image_refusal(&problem, json!({ "check": "codex-package" }));
            return Err(self.refused_start(replacement, refusal));
        }
        match self.unsealed(&sealed_before, &checked, stopped).await? {
            Some(why) if must_be_sealed => return Err(seal_refusal(&why)),
            Some(why) => self.logger().warn(
                "Codex start is not sealed: it holds only while no process of the user's own changes the install",
                json!({ "reason": why }),
            ),
            None => self.logger().info(
                "Codex start is sealed: its install is root's alone",
                json!({ "command": self.setup.spec.command }),
            ),
        }
        let proc = opts.host.spawn_agent(&self.setup.spec, self.spawn_options()).await?;
        let secrets = proc.secret_values();
        if let Some(secrets) = &secrets {
            self.setup.values.borrow_mut().extend(secrets.values().cloned());
        }
        let cleanup = process_cleanup(proc.clone(), opts.overrides.exit_grace_ms);
        let given = secrets.as_deref().cloned().unwrap_or_default();
        let mcp_servers =
            codex_mcp_servers_config(self.agent_id(), &fill_mcp_secrets(&self.setup.secret_plan, &given))?;
        let c = Connection::new(proc.clone(), Box::new(move || cleanup.run()), mcp_servers);
        self.own(&c, replacement);
        // Before the handshake, and once the process is owned: nothing it says reaches the run before
        // its values do. A run that cannot take them cannot redact this process's output, so the open,
        // or the whole session on a restart, stops; the callback's own error is not repeated.
        if let Some(take) = opts.on_secret_values.as_ref().filter(|_| !given.is_empty())
            && take(&self.values()).is_err()
        {
            let refusal = self.refusal(
                ErrorCode::AgentTransport,
                "Orrery could not register the Codex app-server's secret values for redaction, so it stops the \
                 app-server",
                json!({ "reason": "codex-secret-redaction" }),
            );
            return Err(self.fail(&c, self.refused_start(replacement, refusal)).await);
        }
        self.attest(&c, &checked, replacement).await?;
        *c.image_version.borrow_mut() = Some(version.to_owned());
        self.handshake(&c, replacement, stopped).await?;
        Ok(c)
    }

    fn spawn_options(&self) -> SpawnAgentOptions {
        let (setup, opts) = (&self.setup, self.opts());
        let secrets = EnvSecretDelivery.spawn_options(&setup.secret_plan);
        let mut withheld_env = secrets.withheld_env;
        let mut env = opts.env.clone();
        match &setup.child_path {
            Some(path) => {
                env.get_or_insert_default().insert("PATH".to_owned(), path.clone());
            }
            None => {
                let names = withheld_env.get_or_insert_default();
                if !names.iter().any(|name| name == "PATH") {
                    names.push("PATH".to_owned());
                }
            }
        }
        SpawnAgentOptions {
            cwd: opts.cwd.clone(),
            env,
            secrets: secrets.secrets,
            withheld_env,
        }
    }

    /// Corroboration, before Orrery sends it anything: the process Orrery just started runs the very
    /// file checked before (same inode, same digest), read from the kernel's view of the child, never
    /// from a path or a version the process reports. Otherwise it is stopped before any thread
    /// starts, and a restart ends the session (#1162).
    async fn attest(self: &Rc<Self>, c: &Connection, checked: &ImageIdentity, replacement: bool) -> Result<()> {
        let pid = c.proc.pid();
        let image = match &self.opts().overrides.image_digest {
            Some(check) => check(pid).await,
            None => own_child_image_digest(pid, CODEX_IMAGE_CHECK_TIMEOUT_MS).await,
        };
        let (why, details) = match image {
            Ok(image) if image == *checked => return Ok(()),
            Ok(image) => (
                "the process Orrery started does not run the Codex file Orrery checked before starting it".to_owned(),
                json!({ "sha256": image.sha256 }),
            ),
            Err(error) => {
                // A process that exited before its image could be read gets the startup diagnosis it
                // would have had at the handshake (a restart counts it as a crash, as before): Orrery
                // never talks to it either way.
                if let Some(exit) = exited_within(c.proc.exited(), STARTUP_EXIT_WAIT_MS).await {
                    return Err(self.fail_at_startup(c, Some(exit)).await);
                }
                (
                    format!("Orrery could not attest the Codex it started: {error}"),
                    Value::Null,
                )
            }
        };
        let refusal = self.refused_start(replacement, self.image_refusal(&why, details));
        Err(self.fail(c, refusal).await)
    }

    /// Stop `c`'s process; the failure to report, with the process's exit attached.
    pub async fn fail(&self, c: &Connection, error: OrreryError) -> OrreryError {
        // Whether it could be stopped is on the exit the failure carries.
        let _ = c.cleanup().await;
        with_startup_termination(redact_error(error, &self.values()), c.proc.exited())
    }

    /// `fail` for a process that stopped answering before the handshake finished: worded once the
    /// stop was attempted, from whether the process was then seen gone.
    pub async fn fail_at_startup(&self, c: &Connection, exit: Option<ProcessExit>) -> OrreryError {
        let _ = c.cleanup().await;
        let stopped = exited_within(c.proc.exited(), 0).await.is_some();
        let error = codex_startup_failure(self.agent_id(), exit.as_ref(), stopped, &c.proc.stderr_tail());
        with_startup_termination(redact_error(error, &self.values()), c.proc.exited())
    }
}
