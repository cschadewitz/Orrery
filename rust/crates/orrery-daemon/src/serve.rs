//! `serve`: compose the daemon and run it until it is told to stop, from `serveDaemon` in
//! packages/cli/src/commands/index.ts.

use std::path::Path;
use std::rc::Rc;

use orrery_auth::bootstrap::{AuthDirectory, bootstrap_local_owner, open_auth_directory};
use orrery_auth::transport::{LoopbackAuthOptions, TokenAuthOptions, validate_deployment};
use orrery_auth::{DaemonAuthOptions, EngineSource};
use orrery_base::{
    ErrorCode, LogLevel, Logger, OrreryError, Result, console_logger, json, node_path as path, system_clock,
};
use orrery_core::features::FeatureContext;
use orrery_protocol::tailnet::{TailscaleClient, tailnet_https_enabled};
use orrery_protocol::{DaemonCapability, HelloResultIdentity, PROTOCOL_VERSION, format_protocol_version};
use orrery_reads::ReadModel;
use orrery_run::orchestrator::OrchestratorControl;
use orrery_server::{
    DaemonHandle, DaemonOptions, MethodSources, ProxySocketOptions, TailnetIngressOptions, start_daemon,
};
use orrery_store::workspace_identity;
use orrery_sys::crypto::random_uuid;
use tokio::sync::Notify;

use crate::bootstrap::{App, bootstrap};
use crate::config_file::{LoadedConfig, load_config};
use crate::hook_daemon_records::publish_daemon_lifecycle;
use crate::hook_dispatch_serve::{ServeHookDispatchOptions, serve_hook_dispatch};
use crate::hook_trust_serve::daemon_hook_trust;
use crate::launcher_watch::{self, LauncherWatch, LauncherWatchOptions, port_given_up};
use crate::managed_deployment::launch_deployment;
use crate::pending;
use crate::program::Context;
use crate::proxy_socket::proxy_socket_request;
use crate::stop_signals::StopSignals;
use crate::store_opening::{StoreOpening, settle_store};
use crate::tailnet_ingress::{HTTPS_WARNING, TailnetIngressRequest, tailnet_ingress_request};
use crate::update_bootstrap::UpdateBootstrap;

const DEFAULT_PORT: u16 = 6722;

pub async fn serve(context: Rc<Context>) -> Result<()> {
    let flags = &context.args.flags;
    let update = UpdateBootstrap::new(&context.launch);
    update.assert_closed_command("serve", flags)?;
    let port = port(flags.text("port"))?;
    let host = flags.text("host").unwrap_or("127.0.0.1");
    // A managed Windows daemon ends with its scheduled task, and starts once the one before it has.
    let launcher = context
        .launch
        .stop_with_launcher
        .then(|| LauncherWatch::new(launcher_watch::parent(), LauncherWatchOptions::default()));
    if let Some(launcher) = &launcher {
        let waiting = || {
            context.out(&format!(
                "port {port} is in use; waiting for the daemon before this one to give it up"
            ));
        };
        port_given_up(host, port, waiting).await;
        launcher.look();
    }
    let version = context.launch.version();
    let loaded = load_config(&context.cwd, flags.text("config"), &update, version).await?;
    let logger = console_logger(LogLevel::Info);
    if !pending::LEFT_OUT.is_empty() {
        logger.warn(
            "this build of the daemon is not complete",
            json!({ "without": pending::LEFT_OUT }),
        );
    }
    let store = settle_store(&loaded, &context.launch, &update, &*logger).await?;
    let served = serve_store(&context, &update, launcher.as_ref(), &loaded, &store, logger).await;
    match &store.registration {
        Some(registration) => served.and(registration.release()),
        None => served,
    }
}

/// Everything that reads or writes the store, from here until it is closed.
async fn serve_store(
    context: &Context,
    update: &UpdateBootstrap,
    launcher: Option<&LauncherWatch>,
    loaded: &LoadedConfig,
    store: &StoreOpening,
    logger: Rc<dyn Logger>,
) -> Result<()> {
    let app = bootstrap(loaded, store, logger).await?;
    let served = serve_app(context, update, launcher, loaded, store, &app).await;
    app.close();
    served
}

async fn serve_app(
    context: &Context,
    update: &UpdateBootstrap,
    launcher: Option<&LauncherWatch>,
    loaded: &LoadedConfig,
    store: &StoreOpening,
    app: &App,
) -> Result<()> {
    let flags = &context.args.flags;
    let host = flags.text("host").unwrap_or("127.0.0.1");
    let read_only = flags.on("read-only");
    let store_dir = loaded.store_dir();
    let hook_trust = daemon_hook_trust(app, &store_dir)?;
    let orchestrator: Rc<dyn OrchestratorControl> = app.orchestrator.clone();
    let engine = EngineSource::new(orchestrator.clone());
    let auth_dir = if flags.on("unauthenticated-loopback") {
        None
    } else {
        Some(open_auth_directory(Path::new(&path::resolve(&[
            &loaded.config_dir,
            "auth",
        ])))?)
    };
    let auth = auth_options(context, auth_dir.as_ref(), engine.clone());
    if let Some(hook_trust) = &hook_trust {
        hook_trust.start();
    }
    // Refuse an unsafe bind before rotating the credential local clients already use.
    validate_deployment(Some(&auth), host)?;
    let proxy_socket = proxy_socket_request(flags)?;
    let tailnet_client = TailscaleClient::default();
    let https = tailnet_https_enabled(&FeatureContext::default());
    let tailnet_ingress = tailnet_ingress_request(flags, https, &tailnet_client).await?;
    let workspace_id = workspace_identity(&store_dir).await?;
    let identity = HelloResultIdentity {
        workspace_id: workspace_id.clone(),
        instance_id: random_uuid(),
    };
    // Hooks (#1950, experimental flag `hooks`): live dispatch and the hook gates, only with the flag on
    // and only where this daemon drives runs (never --read-only).
    let hook_dispatch = match &hook_trust {
        Some(trust) if !read_only => {
            let options = ServeHookDispatchOptions::new(&store_dir, trust, &identity, context.launch.version());
            serve_hook_dispatch(app, options).await?
        }
        _ => None,
    };
    // Start-up may have kept the watch's timer from running: a stopped task's daemon never listens.
    if let Some(launcher) = launcher {
        launcher.look();
    }
    let mut capabilities = vec![
        DaemonCapability::RunsRead,
        DaemonCapability::RunsSubscribe,
        DaemonCapability::WorkflowsValidateInputs,
    ];
    if !read_only {
        capabilities.push(DaemonCapability::RunsControl);
    }
    let sources = MethodSources {
        store_dir: Some(store_dir.clone()),
        store: store.status.clone(),
        deployment: launch_deployment(&|name| std::env::var(name).ok()),
        reads: Some(Rc::new(ReadModel::new(orchestrator, None))),
        source: Some(engine),
        identity: Some(identity),
        ..MethodSources::new(context.launch.version(), capabilities)
    };
    let daemon = start_daemon(DaemonOptions {
        host: Some(host.to_owned()),
        port: port(flags.text("port"))?,
        workspace_id: Some(workspace_id),
        proxy_socket: proxy_socket.map(|socket_path| ProxySocketOptions {
            socket_path: socket_path.to_owned(),
        }),
        tailnet_ingress: tailnet_ingress.as_ref().map(|ingress| TailnetIngressOptions {
            socket_path: ingress.socket_path.clone(),
            app_capability: ingress.app_capability.clone(),
        }),
        ..DaemonOptions::new(sources, auth)
    })
    .await?;
    if let Some(auth_dir) = &auth_dir
        && !update.is_closed()
        && let Err(error) = bootstrap_local_owner(auth_dir).await
    {
        daemon.close().await?;
        return Err(error);
    }
    // Live dispatch subscribes before `daemon.started` is published, and delivers nothing live until
    // the journal's recovery is done.
    if let Some(hook_dispatch) = &hook_dispatch {
        hook_dispatch.start()?;
    }
    let daemon_records = publish_daemon_lifecycle(app.lifecycle.as_ref(), app.generations.clone(), system_clock());
    announce(context, &daemon, loaded, tailnet_ingress.as_ref(), auth_dir.as_ref());
    stopped(launcher).await?;
    if let Some(daemon_records) = &daemon_records {
        daemon_records.stopping();
    }
    // Let running deliveries finish (bounded), then stop: what is pending stays in the journal.
    if let Some(hook_dispatch) = &hook_dispatch {
        hook_dispatch.close().await;
    }
    daemon.close().await
}

/// How callers sign in: with a token from the workspace's auth directory, or not at all when the
/// owner asked for that.
fn auth_options(context: &Context, auth_dir: Option<&AuthDirectory>, engine: Rc<EngineSource>) -> DaemonAuthOptions {
    let list = |name| context.args.flags.list(name).unwrap_or_default().to_vec();
    match auth_dir {
        Some(auth_dir) => DaemonAuthOptions::Token(TokenAuthOptions {
            allowed_origins: list("allow-origin"),
            audit: Some(auth_dir.audit.clone()),
            trusted_proxies: list("trusted-proxy"),
            ..TokenAuthOptions::new(auth_dir.credentials.clone(), auth_dir.ownership.clone(), engine)
        }),
        None => DaemonAuthOptions::LoopbackUnauthenticated(LoopbackAuthOptions {
            allowed_origins: list("allow-origin"),
            audit: None,
        }),
    }
}

/// What the daemon says once it listens. The app and the tests read the first line for the address.
fn announce(
    context: &Context,
    daemon: &DaemonHandle,
    loaded: &LoadedConfig,
    tailnet_ingress: Option<&TailnetIngressRequest>,
    auth_dir: Option<&AuthDirectory>,
) {
    context.out(&format!(
        "orrery daemon {} listening on {} (protocol {})",
        context.launch.version(),
        daemon.url,
        format_protocol_version(&PROTOCOL_VERSION)
    ));
    match (&daemon.ingress_socket, tailnet_ingress) {
        (Some(socket), Some(ingress)) => {
            context.out(&format!("tailnet ingress listening on {socket}"));
            context.out(&format!(
                "point tailscale serve at it once, as root: {}",
                ingress.serve_command
            ));
            if ingress.cert_domain.is_none() {
                context.err(&format!("warning: {HTTPS_WARNING}"));
            }
        }
        (Some(socket), None) => context.out(&format!(
            "proxy socket listening on {socket}; a TLS sidecar sharing its directory fronts it"
        )),
        (None, _) => {}
    }
    context.out(&format!("serving {}", loaded.store_dir()));
    context.out(&match auth_dir {
        Some(auth_dir) => format!(
            "authentication: token; local token file: {}",
            auth_dir.token_file.display()
        ),
        None => "authentication: explicit unauthenticated loopback compatibility mode; any local process may call \
                 this daemon"
            .to_owned(),
    });
}

/// Until a signal, or the end of the program this one ends with.
async fn stopped(launcher: Option<&LauncherWatch>) -> Result<()> {
    let mut signals = StopSignals::listen()?;
    let launcher_gone = Rc::new(Notify::new());
    if let Some(launcher) = launcher {
        let gone = launcher_gone.clone();
        launcher.serving(move || gone.notify_one());
    }
    tokio::select! {
        () = signals.told() => {}
        () = launcher_gone.notified() => {}
    }
    Ok(())
}

/// `--port`, read as JavaScript's `Number` reads it.
fn port(given: Option<&str>) -> Result<u16> {
    let Some(text) = given else { return Ok(DEFAULT_PORT) };
    let number = orrery_js::number::from_string(text);
    if number.fract() == 0.0 && (0.0..=65535.0).contains(&number) {
        #[expect(
            clippy::cast_possible_truncation,
            clippy::cast_sign_loss,
            reason = "a whole number in range"
        )]
        return Ok(number as u16);
    }
    Err(OrreryError::new(
        ErrorCode::ConfigInvalid,
        format!("--port must be a port number, got '{text}'"),
    ))
}

/// The loopback URL of a listener on `host`, or `None` when it does not listen on loopback.
pub fn loopback_endpoint(host: &str, port: u16) -> Option<String> {
    match host.trim_start_matches('[').trim_end_matches(']') {
        "127.0.0.1" | "localhost" | "0.0.0.0" => Some(format!("http://127.0.0.1:{port}")),
        "::1" | "::" => Some(format!("http://[::1]:{port}")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_port_as_javascript_does() {
        for (text, number) in [
            ("0", 0),
            ("65535", 65535),
            ("", 0),
            (" 80 ", 80),
            ("0x10", 16),
            ("8e3", 8000),
            ("-0", 0),
        ] {
            assert_eq!(port(Some(text)).unwrap(), number, "{text:?}");
        }
        assert_eq!(port(None).unwrap(), DEFAULT_PORT);
        for text in ["65536", "-1", "1.5", "x", "NaN", "Infinity"] {
            assert_eq!(
                port(Some(text)).unwrap_err().message(),
                format!("--port must be a port number, got '{text}'")
            );
        }
    }

    #[test]
    fn names_only_loopback_listeners() {
        assert_eq!(loopback_endpoint("0.0.0.0", 1).as_deref(), Some("http://127.0.0.1:1"));
        assert_eq!(loopback_endpoint("[::1]", 2).as_deref(), Some("http://[::1]:2"));
        assert_eq!(loopback_endpoint("192.168.1.4", 3), None);
    }
}
