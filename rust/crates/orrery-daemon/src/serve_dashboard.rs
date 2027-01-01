//! What `serveDaemon` in packages/cli/src/commands/index.ts does for the daemon dashboard, its hub and the
//! mobile companion: [`dashboard_parts`] before the daemon starts, and [`announce_dashboard`] once it
//! listens.
//!
//! A person's agent-designed views (#1967) have no part here: `serveDaemon` passes nothing for them.
//! `start_daemon` keeps them in the store that it is given, and closes them itself.

use std::path::{Path, PathBuf};
use std::rc::Rc;

use orrery_auth::bootstrap::AuthDirectory;
use orrery_auth::devices::{DEVICE_PUSH_FILE, DEVICES_FILE, DeviceRegistry};
use orrery_base::{Logger, Result, json};
use orrery_core::features::{FeatureContext, feature_enabled};
use orrery_dashboard::dashboard::hub::{ConfiguredMembers, DashboardHubOptions};
use orrery_dashboard::dashboard::hub_links::EnrolledMembers;
use orrery_dashboard::push::{PushProvider, configured_push_provider};
use orrery_js::date;
use orrery_model::OrreryConfigMobile;
use orrery_protocol::MOBILE_COMPANION_FLAG;
use orrery_protocol::tailnet::TailscaleClient;
use orrery_server::{DaemonHandle, DashboardLan, DevicePush, DevicesSource};

use crate::bootstrap::App;
use crate::config_file::{LoadedConfig, saved_dashboard_members};
use crate::dashboard::{
    DASHBOARD_SIGN_IN_HINTS, DashboardAddress, DashboardServe, DashboardStatusFile, DashboardStatusRecord, LanSetup,
    dashboard_addresses, serve_dashboard_option, write_dashboard_status,
};
use crate::program::Context;
use crate::tailnet_ingress::{TailnetIngressRequest, funnel_warning};
use crate::web_bundle::find_web_bundle;

/// What goes into `DaemonOptions`.
pub struct DashboardParts {
    /// With `--dashboard`: `option` is `DaemonOptions.dashboard`, and `announce_dashboard` reads the rest.
    pub dashboard: Option<DashboardServe>,
    /// The dashboard hub (#2012): the members this daemon reads for `dashboard.fleet`, read at start.
    /// Used only where the dashboard's reads are mounted (the experimental flag on); each member's route
    /// is read again at every read, so a changed route is refused, not followed.
    pub hub: Option<DashboardHubOptions>,
    /// Device pairing, inventory and revocation (#472), only with the `mobile-companion` flag on and only
    /// on a token daemon: a pairing is a credential.
    pub companion: Option<MobileCompanion>,
}

/// What [`devices_source`] gives the daemon.
pub struct MobileCompanion {
    pub registry: Rc<DeviceRegistry>,
    /// The push address file an enrollment's entry is deleted from when it is revoked.
    pub push_file: PathBuf,
    /// The push provider attention alerts go through (#475). `None`: phones can register an address, and
    /// nothing is sent.
    pub push: Option<Rc<dyn PushProvider>>,
}

/// Resolve what the flags and the configuration ask for, before anything starts. `--dashboard` is refused
/// here when it cannot be honoured. `auth_dir` is `None` for a daemon without token authentication.
pub fn dashboard_parts(
    context: &Context,
    loaded: &LoadedConfig,
    app: &App,
    auth_dir: Option<&AuthDirectory>,
    tailnet_ingress: Option<&TailnetIngressRequest>,
) -> Result<DashboardParts> {
    let auth_path = auth_dir.map(|auth_dir| auth_dir.dir.to_string_lossy());
    let assets = context.launch.host.as_ref().map(|host| host.assets.as_str());
    let dashboard = serve_dashboard_option(
        &context.args.flags,
        tailnet_ingress,
        &FeatureContext::default(),
        || find_web_bundle(assets),
        LanSetup {
            auth_dir: auth_path.as_deref(),
            ..LanSetup::default()
        },
    )?;
    let companion = match auth_dir {
        Some(auth_dir) if feature_enabled(MOBILE_COMPANION_FLAG) => {
            let mobile = app
                .generations
                .current()
                .snapshot
                .config
                .mobile
                .clone()
                .unwrap_or_default();
            Some(mobile_companion(
                &mobile,
                &loaded.config_dir,
                &auth_dir.dir,
                &*app.logger,
            )?)
        }
        _ => None,
    };
    Ok(DashboardParts {
        dashboard,
        hub: hub(loaded, app),
        companion,
    })
}

fn hub(loaded: &LoadedConfig, app: &App) -> Option<DashboardHubOptions> {
    let config = &app.generations.current().snapshot.config;
    let members = config.dashboard.as_ref()?.members.clone();
    if members.is_empty() {
        return None;
    }
    let generations = app.generations.clone();
    let remotes = move || generations.current().snapshot.config.remotes.clone();
    let links = EnrolledMembers {
        config_dir: loaded.config_dir.clone(),
    };
    // The file as it is now, only to say that a restart is pending (#2331).
    let configured = loaded.config_file.clone().map(|file| -> ConfiguredMembers {
        Rc::new(move || {
            let file = file.clone();
            Box::pin(async move { saved_dashboard_members(&file).await })
        })
    });
    Some(DashboardHubOptions {
        configured,
        ..DashboardHubOptions::new(Rc::new(remotes), members, Rc::new(links))
    })
}

/// The push provider comes from `mobile.push`. One that cannot be built is reported and left out: phones
/// still register, and nothing is sent.
fn mobile_companion(
    mobile: &OrreryConfigMobile,
    config_dir: &str,
    auth_dir: &Path,
    logger: &dyn Logger,
) -> Result<MobileCompanion> {
    let push = configured_push_provider(mobile.push.as_ref(), Path::new(config_dir)).unwrap_or_else(|error| {
        logger.warn(
            "mobile alerts are off: the push provider could not be set up",
            json!({ "error": error.message() }),
        );
        None
    });
    Ok(MobileCompanion {
        registry: Rc::new(DeviceRegistry::open(auth_dir.join(DEVICES_FILE))?),
        push_file: auth_dir.join(DEVICE_PUSH_FILE),
        push,
    })
}

/// `DaemonOptions::devices`
pub fn devices_source(companion: MobileCompanion) -> DevicesSource {
    DevicesSource {
        registry: companion.registry,
        push_file: Some(companion.push_file),
        outbox_file: None,
        push: companion.push.map(DevicePush::new),
    }
}

/// Say where the dashboard is and how to sign in, and write the status file that `orrery dashboard status`
/// reads. Clear the file once the daemon was told to stop. Does nothing without `--dashboard`.
pub async fn announce_dashboard(
    context: &Context,
    daemon: &DaemonHandle,
    dashboard: Option<&DashboardServe>,
    auth_dir: Option<&AuthDirectory>,
    tailnet: &TailscaleClient,
) -> Result<Option<DashboardStatusFile>> {
    let (Some(dashboard), Some(auth_dir)) = (dashboard, auth_dir) else {
        return Ok(None);
    };
    let lan = daemon.dashboard_lan.as_ref();
    let addresses = dashboard_addresses(&daemon.url, dashboard, lan);
    for line in lines(dashboard, &addresses, lan) {
        context.out(&line);
    }
    if let Some(name) = &dashboard.cert_domain
        && let Some(funnel) = funnel_warning(name, tailnet).await
    {
        context.err(&format!("warning: {funnel}"));
    }
    let record = DashboardStatusRecord {
        pid: std::process::id().into(),
        started_at: date::now_iso(),
        daemon_url: daemon.url.clone(),
        listeners: addresses,
    };
    write_dashboard_status(&auth_dir.dir.to_string_lossy(), &record).map(Some)
}

fn lines(dashboard: &DashboardServe, addresses: &[DashboardAddress], lan: Option<&DashboardLan>) -> Vec<String> {
    let mut lines: Vec<String> = addresses
        .iter()
        .map(|address| format!("dashboard ({}): {}", address.listener, address.url))
        .collect();
    if let Some(lan) = lan {
        lines.push(format!("dashboard (lan): certificate SHA-256 {}", lan.fingerprint));
        if dashboard.lan.is_some_and(|certificate| certificate.generated) {
            lines.push("dashboard (lan): the daemon made this certificate itself; compare the fingerprint with the one your browser shows before you accept it".to_owned());
        }
        if dashboard.lan.is_some_and(|certificate| certificate.in_memory) {
            lines.push("dashboard (lan): its key is kept in memory only, because it cannot be kept private here, so the fingerprint changes on every restart; name your own with --dashboard-tls-cert and --dashboard-tls-key to keep one".to_owned());
        }
        lines.push(format!("dashboard (lan): peers allowed from {}", lan.peers.join(", ")));
    }
    lines.extend(DASHBOARD_SIGN_IN_HINTS.map(str::to_owned));
    lines
}

#[cfg(test)]
mod tests {
    use orrery_base::LogLevel;
    use orrery_dashboard::dashboard::options::{DashboardListener, DashboardOptions, GivenSessionLimits};
    use orrery_testkit::{Line, Lines, TempWorkspace};
    use pretty_assertions::assert_eq;

    use super::*;
    use crate::dashboard::{LanCertificateOrigin, NoWebBundle};

    fn served(lan: Option<LanCertificateOrigin>) -> DashboardServe {
        DashboardServe {
            option: DashboardOptions {
                assets: Rc::new(NoWebBundle),
                listeners: vec![DashboardListener::Main],
                sessions: GivenSessionLimits::default(),
                ingress_origin: None,
                lan: None,
            },
            cert_domain: None,
            lan,
        }
    }

    #[test]
    fn says_where_the_dashboard_is_and_how_to_sign_in() {
        let url = "http://127.0.0.1:6722";
        let hints = DASHBOARD_SIGN_IN_HINTS.map(str::to_owned);
        let main = "dashboard (main): http://127.0.0.1:6722/dashboard/";
        let serve = served(None);
        let said = lines(&serve, &dashboard_addresses(url, &serve, None), None);
        assert_eq!(said, [&[main.to_owned()], &hints[..]].concat());

        let lan = DashboardLan {
            url: "https://192.168.1.20:6723/dashboard/".to_owned(),
            fingerprint: "AB:CD".to_owned(),
            peers: vec!["192.168.1.0/24".to_owned(), "10.0.0.0/8".to_owned()],
        };
        let own = "dashboard (lan): the daemon made this certificate itself; compare the fingerprint with the one your browser shows before you accept it";
        let in_memory = "dashboard (lan): its key is kept in memory only, because it cannot be kept private here, so the fingerprint changes on every restart; name your own with --dashboard-tls-cert and --dashboard-tls-key to keep one";
        for (certificate, notes) in [
            ((false, false), &[][..]),
            ((true, false), &[own]),
            ((true, true), &[own, in_memory]),
        ] {
            let serve = served(Some(LanCertificateOrigin {
                generated: certificate.0,
                in_memory: certificate.1,
            }));
            let said = lines(&serve, &dashboard_addresses(url, &serve, Some(&lan)), Some(&lan));
            let expected = [
                &[
                    main,
                    "dashboard (lan): https://192.168.1.20:6723/dashboard/",
                    "dashboard (lan): certificate SHA-256 AB:CD",
                ],
                notes,
                &["dashboard (lan): peers allowed from 192.168.1.0/24, 10.0.0.0/8"],
                &DASHBOARD_SIGN_IN_HINTS,
            ]
            .concat();
            assert_eq!(said, expected);
        }
    }

    /// One that cannot be built is reported and left out: phones still register, and nothing is sent.
    #[test]
    fn sets_up_the_push_provider_that_the_configuration_names() {
        let workspace = TempWorkspace::new();
        let config_dir = workspace.path().to_str().unwrap();
        let logger = Lines::new();
        let companion = |mobile| {
            let mobile = orrery_js::json::from_value(mobile).unwrap();
            mobile_companion(&mobile, config_dir, &workspace.join("auth"), &*logger).unwrap()
        };
        let relay = json!({
            "push": { "provider": "relay", "url": "https://relay.example.com", "credentialFile": "relay.token" },
        });
        workspace.write("relay.token", &format!("{}\n", "a".repeat(32)));
        let provider = companion(relay.clone()).push.unwrap();
        assert_eq!(provider.name(), "relay");
        assert!(companion(json!({})).push.is_none());
        assert!(companion(json!({ "push": { "provider": "none" } })).push.is_none());
        assert_eq!(logger.take(), []);

        workspace.write("relay.token", "PASSWORD=hunter2\n");
        let companion = companion(relay);
        assert!(companion.push.is_none());
        assert_eq!(companion.push_file, workspace.join("auth/device-push.json"));
        assert!(companion.registry.read().unwrap().devices.is_empty());
        let [warning]: [Line; 1] = logger.take().try_into().unwrap();
        assert_eq!(warning.level, LogLevel::Warn);
        assert_eq!(
            warning.message,
            "mobile alerts are off: the push provider could not be set up"
        );
        let error = "mobile.push.credentialFile: the file must hold one relay token and nothing else";
        assert_eq!(json!(warning.fields), json!({ "error": error }));
    }

    #[test]
    fn a_malformed_device_registry_stops_the_start() {
        let workspace = TempWorkspace::new();
        workspace.write("auth/devices.json", "{");
        let auth_dir = workspace.join("auth");
        let companion = mobile_companion(&OrreryConfigMobile::default(), "/", &auth_dir, &*Lines::new());
        assert!(companion.is_err());
    }
}
