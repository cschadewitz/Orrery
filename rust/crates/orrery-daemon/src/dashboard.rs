//! `orrery serve --dashboard` (#2010), from packages/cli/src/dashboard.ts: what `serve` gives
//! `start_daemon` for the daemon dashboard, the addresses it prints, and the status file
//! `orrery dashboard status` reads.
//!
//! Nothing is served unless the owner passes `--dashboard`, and `--dashboard` is refused unless the
//! experimental `daemon-dashboard` flag is on and the daemon authenticates by credential (never with
//! `--unauthenticated-loopback`). With it, the routes are mounted on:
//!
//! - the main listener, which must be loopback-only: bound to a loopback address with no
//!   `--trusted-proxy`. Anything else is refused here, before the daemon starts, and again by the daemon
//!   itself (`dashboard_mount`).
//! - the `--tailnet-ingress` listener, when one is open. Its browser origin is `https://<CertDomains[0]>`,
//!   the tailnet HTTPS name `tailscale status --json` lists; without one the start is refused, because no
//!   browser origin could be checked.
//! - the local network listener (#2015), only with `--dashboard-lan <address>:<port>` beside
//!   `--dashboard`: its own TLS listener on one private address of this machine, dashboard routes only.
//!   `--dashboard-name`, `--dashboard-allow`, `--dashboard-tls-cert` and `--dashboard-tls-key` refine it
//!   and are refused without it. With no certificate named, the daemon's own is made, or reused, in the
//!   auth directory, and its fingerprint printed. These are start-up flags and never workspace
//!   configuration, so `config.set` cannot open the listener.
//!
//! The web bundle is the one `web_bundle.rs` finds. A build without one has an empty source, and the
//! daemon then answers 503 under `/dashboard/` and serves everything else as usual.

use std::path::Path;
use std::rc::Rc;

use orrery_auth::private_file;
use orrery_auth::transport::is_loopback_address;
use orrery_base::{ErrorCode, Json, OrreryError, Result, json, node_path as path};
use orrery_core::features::{FeatureContext, feature_enabled_in, feature_turn_on};
use orrery_dashboard::dashboard::lan::{
    DashboardLanBind, DashboardLanOptions, DashboardLanPlatform, parse_lan_bind, resolve_lan_binding,
};
use orrery_dashboard::dashboard::lan_certificate::{
    LanCertificateSubject, LanKeyKept, LanKeyStorage, LanTls, lan_certificate,
};
use orrery_dashboard::dashboard::options::{
    AssetSource, DASHBOARD_FLAG, DashboardAsset, DashboardListener, DashboardOptions, GivenSessionLimits,
};
use orrery_js::number::MAX_SAFE_INTEGER;
use orrery_js::{date, json};
use orrery_server::DashboardLan;
use orrery_sys::fs::{RmOptions, sync as fs};
use serde::Serialize;

/// Whether a process with this id is running (one owned by another user counts).
pub use orrery_sys::process::alive as process_alive;

use crate::args::Flags;
use crate::tailnet_ingress::TailnetIngressRequest;

/// An asset source with no files: the daemon answers 503 for every static path.
pub struct NoWebBundle;

impl AssetSource for NoWebBundle {
    fn get(&self, _path: &str) -> Option<DashboardAsset> {
        None
    }
}

/// The web bundle `load` finds, or [`NoWebBundle`] when this build has none.
pub fn embedded_web_bundle(load: impl FnOnce() -> Option<Rc<dyn AssetSource>>) -> Rc<dyn AssetSource> {
    load().unwrap_or_else(|| Rc::new(NoWebBundle))
}

/// What `--dashboard` resolved to before the daemon starts.
#[derive(Clone)]
pub struct DashboardServe {
    pub option: DashboardOptions,
    /// The tailnet HTTPS name the ingress answers on, when the ingress carries the dashboard.
    pub cert_domain: Option<String>,
    /// When `--dashboard-lan` was given. The daemon reports the fingerprint.
    pub lan: Option<LanCertificateOrigin>,
}

/// Where the local network listener's certificate comes from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LanCertificateOrigin {
    /// It is the daemon's own (made or reused in the auth directory) rather than the owner's files.
    pub generated: bool,
    /// It was made in memory for this start only, not kept on file (Windows, where its key's privacy
    /// cannot be checked).
    pub in_memory: bool,
}

/// What `--dashboard-lan` needs besides the flags.
#[derive(Clone, Default)]
pub struct LanSetup<'a> {
    pub auth_dir: Option<&'a str>,
    pub platform: Option<Rc<dyn DashboardLanPlatform>>,
    /// Tests only: how the daemon's own key is kept private, instead of this machine's.
    pub key_storage: Option<LanKeyStorage>,
}

fn invalid(message: impl AsRef<str>) -> OrreryError {
    OrreryError::new(ErrorCode::ConfigInvalid, message)
}

/// `DashboardOptions.lan` from the flags, or `None` without `--dashboard-lan`. The address, names and
/// ranges are checked first (`resolve_lan_binding`), so a bind the daemon would refuse makes and reads
/// no certificate.
fn lan_option(flags: &Flags, setup: LanSetup<'_>) -> Result<Option<(DashboardLanOptions, LanCertificateOrigin)>> {
    let Some(bind) = flags.text("dashboard-lan") else {
        return Ok(None);
    };
    let (address, port) = parse_lan_bind(bind)?;
    let strings = |name| flags.list(name).unwrap_or_default().to_vec();
    let bind = DashboardLanBind {
        address,
        port,
        names: strings("dashboard-name"),
        allow: strings("dashboard-allow"),
        platform: setup.platform,
    };
    let binding = resolve_lan_binding(&bind)?;
    let (tls, origin) = match (flags.text("dashboard-tls-cert"), flags.text("dashboard-tls-key")) {
        (Some(cert), Some(key)) => (
            LanTls {
                cert: fs::read_text(cert)?,
                key: fs::read_text(key)?,
            },
            LanCertificateOrigin {
                generated: false,
                in_memory: false,
            },
        ),
        (None, None) => {
            let auth_dir = setup
                .auth_dir
                .ok_or_else(|| invalid("--dashboard-lan needs token authentication and its auth directory"))?;
            let subject = LanCertificateSubject {
                addresses: vec![binding.address],
                names: binding.names,
            };
            let storage = setup.key_storage.unwrap_or_else(LanKeyStorage::system);
            let made = lan_certificate(auth_dir, &subject, date::now(), &storage)?;
            let origin = LanCertificateOrigin {
                generated: true,
                in_memory: made.kept == LanKeyKept::Memory,
            };
            (made.tls, origin)
        }
        _ => return Err(invalid("--dashboard-tls-cert and --dashboard-tls-key go together")),
    };
    Ok(Some((DashboardLanOptions { bind, tls }, origin)))
}

/// `DaemonOptions.dashboard` for `serve`, or `None` without `--dashboard`. Fails, naming what is
/// missing, when `--dashboard` cannot be honoured; it never narrows silently.
pub fn serve_dashboard_option(
    flags: &Flags,
    tailnet: Option<&TailnetIngressRequest>,
    context: &FeatureContext<'_>,
    load: impl FnOnce() -> Option<Rc<dyn AssetSource>>,
    lan: LanSetup<'_>,
) -> Result<Option<DashboardServe>> {
    let lan_given = flags.text("dashboard-lan").is_some();
    // The flags that refine `--dashboard-lan`, refused without it.
    let refinements = [
        ("dashboard-name", flags.list("dashboard-name").is_some()),
        ("dashboard-allow", flags.list("dashboard-allow").is_some()),
        ("dashboard-tls-cert", flags.text("dashboard-tls-cert").is_some()),
        ("dashboard-tls-key", flags.text("dashboard-tls-key").is_some()),
    ];
    for (flag, given) in refinements {
        if given && !lan_given {
            return Err(invalid(format!(
                "--{flag} refines --dashboard-lan, which was not given"
            )));
        }
    }
    if lan_given && !flags.on("dashboard") {
        return Err(invalid(
            "--dashboard-lan serves the dashboard, so it needs --dashboard too",
        ));
    }
    if !flags.on("dashboard") {
        return Ok(None);
    }
    if !feature_enabled_in(DASHBOARD_FLAG, context) {
        return Err(invalid(format!(
            "--dashboard needs {}",
            feature_turn_on(DASHBOARD_FLAG)
        )));
    }
    if flags.on("unauthenticated-loopback") {
        return Err(invalid(
            "--dashboard signs browsers in with a credential, so it needs token authentication, not --unauthenticated-loopback",
        ));
    }
    let host = flags.text("host").unwrap_or("127.0.0.1");
    let proxied = flags.list("trusted-proxy").is_some_and(|proxies| !proxies.is_empty());
    if !is_loopback_address(Some(host)) || proxied {
        return Err(invalid(
            "--dashboard is served on the loopback listener and the tailnet ingress only: drop --host off loopback and --trusted-proxy, or reach the dashboard through --tailnet-ingress",
        ));
    }
    let mut listeners = vec![DashboardListener::Main];
    let mut cert_domain = None;
    if let Some(tailnet) = tailnet {
        let Some(name) = &tailnet.cert_domain else {
            return Err(invalid(
                "--dashboard with --tailnet-ingress needs the tailnet's HTTPS name, and this tailnet lists no HTTPS certificate domain yet; turn on MagicDNS and HTTPS certificates, then start serve again",
            ));
        };
        cert_domain = Some(name.clone());
        listeners.push(DashboardListener::TailnetIngress);
    }
    // Checked last, after every refusal above: a certificate is made only for a start that can go on.
    let (lan, lan_origin) = lan_option(flags, lan)?.unzip();
    if lan.is_some() {
        listeners.push(DashboardListener::Lan);
    }
    Ok(Some(DashboardServe {
        option: DashboardOptions {
            assets: embedded_web_bundle(load),
            listeners,
            sessions: GivenSessionLimits::default(),
            ingress_origin: cert_domain.as_ref().map(|name| format!("https://{name}")),
            lan,
        },
        cert_domain,
        lan: lan_origin,
    }))
}

/// One listener carrying the dashboard, and where a browser opens it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DashboardAddress {
    pub listener: DashboardListener,
    pub url: String,
    /// The SHA-256 fingerprint of the certificate the listener serves (the local network one).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fingerprint: Option<String>,
}

/// The dashboard's addresses on a daemon listening on `main_url` (`http://127.0.0.1:6722`), with the
/// local network listener's when the daemon opened one (`DaemonHandle.dashboard_lan`).
pub fn dashboard_addresses(
    main_url: &str,
    serve: &DashboardServe,
    lan: Option<&DashboardLan>,
) -> Vec<DashboardAddress> {
    let at = |listener, url| DashboardAddress {
        listener,
        url,
        fingerprint: None,
    };
    let main_url = main_url.strip_suffix('/').unwrap_or(main_url);
    let mut addresses = vec![at(DashboardListener::Main, format!("{main_url}/dashboard/"))];
    if let Some(name) = &serve.cert_domain {
        addresses.push(at(
            DashboardListener::TailnetIngress,
            format!("https://{name}/dashboard/"),
        ));
    }
    if let Some(lan) = lan {
        addresses.push(DashboardAddress {
            fingerprint: Some(lan.fingerprint.clone()),
            ..at(DashboardListener::Lan, lan.url.clone())
        });
    }
    addresses
}

/// What `serve --dashboard` prints after the addresses. It names the least credential that signs in
/// (`viewer`), and `dashboard` only for the host panel: that preset's token is an ordinary bearer
/// credential with viewer rights over every run plus host telemetry, on any daemon API.
pub const DASHBOARD_SIGN_IN_HINTS: [&str; 2] = [
    "dashboard: sign in with a viewer credential: 'orrery auth issue <name> --preset viewer'",
    "dashboard: '--preset dashboard' adds host telemetry for the host panel; its token is a bearer credential on every daemon API, not only the dashboard",
];

/// The status file `serve --dashboard` writes beside the credentials (`auth/`, mode 0700) and removes
/// when it stops: which process serves the dashboard, and where. It holds no credential.
pub const DASHBOARD_STATUS_FILE: &str = "dashboard.json";

/// What the status file says, but for its `version`, which is 1.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DashboardStatusRecord {
    pub pid: i64,
    pub started_at: String,
    /// The main listener's URL, where `dashboard status` asks the daemon for its role.
    pub daemon_url: String,
    pub listeners: Vec<DashboardAddress>,
}

/// A status record as written, or `None` for anything else.
fn status_record(value: &Json) -> Option<DashboardStatusRecord> {
    let text = |value: &Json, name: &str| Some(value.get(name)?.as_str()?.to_owned());
    if value.get("version")?.as_i64()? != 1 {
        return None;
    }
    let listeners = value.get("listeners")?.as_array()?.iter().map(|entry| {
        Some(DashboardAddress {
            listener: DashboardListener::parse(entry.get("listener")?.as_str()?)?,
            url: text(entry, "url")?,
            fingerprint: match entry.get("fingerprint") {
                None => None,
                Some(_) => Some(text(entry, "fingerprint")?),
            },
        })
    });
    Some(DashboardStatusRecord {
        pid: value
            .get("pid")?
            .as_i64()
            .filter(|pid| (1..=MAX_SAFE_INTEGER).contains(pid))?,
        started_at: text(value, "startedAt")?,
        daemon_url: text(value, "daemonUrl")?,
        listeners: listeners.collect::<Option<_>>()?,
    })
}

/// The status file this process wrote, until it is cleared.
#[must_use = "the file stays until it is cleared"]
pub struct DashboardStatusFile {
    auth_dir: String,
    pid: i64,
}

impl DashboardStatusFile {
    pub fn clear(self) {
        // Only this process's own record: a later serve may have replaced it.
        if read_dashboard_status(&self.auth_dir).is_some_and(|record| record.pid == self.pid) {
            // Best effort: `dashboard status` also checks that the process is alive.
            _ = fs::rm(status_file(&self.auth_dir), RmOptions::force());
        }
    }
}

fn status_file(auth_dir: &str) -> String {
    path::join(&[auth_dir, DASHBOARD_STATUS_FILE])
}

pub fn write_dashboard_status(auth_dir: &str, record: &DashboardStatusRecord) -> Result<DashboardStatusFile> {
    let written = json!({
        "version": 1,
        "pid": record.pid,
        "startedAt": record.started_at,
        "daemonUrl": record.daemon_url,
        "listeners": record.listeners,
    });
    let text = format!("{}\n", json::stringify_indent(&written, 2));
    private_file::write(Path::new(&status_file(auth_dir)), &text)?;
    Ok(DashboardStatusFile {
        auth_dir: auth_dir.to_owned(),
        pid: record.pid,
    })
}

pub fn read_dashboard_status(auth_dir: &str) -> Option<DashboardStatusRecord> {
    let text = fs::read_text(status_file(auth_dir)).ok()?;
    status_record(&json::parse(&text).ok()?)
}

/// From packages/cli/test/{dashboard-serve-2010,dashboard-lan-2015,dashboard-bundle-2008}.test.ts. What
/// those say of the `auth` and `dashboard` commands stays with the TypeScript.
#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use async_trait::async_trait;
    use orrery_auth::transport::DaemonSecurityError;
    use orrery_core::features::OptIns;
    use orrery_dashboard::dashboard::lan::InterfaceAddress;
    use orrery_dashboard::dashboard::lan_certificate::{LanKeyPlatform, make_lan_certificate};
    use orrery_protocol::tailnet::{TailscaleClient, TailscaleRun};
    use orrery_testkit::{TempWorkspace, local};
    use pretty_assertions::assert_eq;
    use tokio::net::TcpListener;
    use x509_parser::extensions::GeneralName;
    use x509_parser::pem::parse_x509_pem;

    use super::*;
    use crate::tailnet_ingress::funnel_warning;

    const ON: &str = "daemon-dashboard";
    const OFF: &str = "";

    fn tailnet() -> TailnetIngressRequest {
        TailnetIngressRequest {
            socket_path: "/srv/orrery/run/ingress.sock".to_owned(),
            app_capability: None,
            serve_command: "sudo tailscale serve --bg --https=443 unix:/srv/orrery/run/ingress.sock".to_owned(),
            cert_domain: Some("box.tail1234.ts.net".to_owned()),
        }
    }

    fn no_bundle() -> Option<Rc<dyn AssetSource>> {
        None
    }

    /// `serve` with these words, and `ORRERY_EXPERIMENTAL` as given.
    fn with(
        words: &[&str],
        tailnet: Option<&TailnetIngressRequest>,
        experimental: &str,
        load: impl FnOnce() -> Option<Rc<dyn AssetSource>>,
        lan: LanSetup<'_>,
    ) -> Result<Option<DashboardServe>> {
        let args = crate::args::parse(words.iter().map(|word| (*word).to_owned())).unwrap();
        let env = |name: &str| (name == "ORRERY_EXPERIMENTAL").then(|| experimental.to_owned());
        let opt_ins = OptIns::new();
        let context = FeatureContext {
            env: Some(&env),
            opt_ins: Some(&opt_ins),
        };
        serve_dashboard_option(&args.flags, tailnet, &context, load, lan)
    }

    fn serve(words: &[&str], tailnet: Option<&TailnetIngressRequest>, experimental: &str) -> Result<DashboardServe> {
        let words = [&["--dashboard"], words].concat();
        with(&words, tailnet, experimental, no_bundle, LanSetup::default()).map(Option::unwrap)
    }

    fn refusal<T>(served: Result<T>) -> OrreryError {
        served.err().expect("it is refused")
    }

    /// Refused with `CONFIG_INVALID`, in words that have `says` in them.
    #[track_caller]
    fn assert_refused<T>(served: Result<T>, says: &str) {
        let error = refusal(served);
        assert!(error.is(ErrorCode::ConfigInvalid), "{error}");
        assert!(error.message().contains(says), "{error}");
    }

    fn address(listener: DashboardListener, url: &str, fingerprint: Option<&str>) -> DashboardAddress {
        DashboardAddress {
            listener,
            url: url.to_owned(),
            fingerprint: fingerprint.map(str::to_owned),
        }
    }

    const MAIN: &str = "http://127.0.0.1:6722/dashboard/";

    #[test]
    fn passes_nothing_without_the_flag_and_loads_no_bundle() {
        let loaded = Cell::new(false);
        for (tailnet, experimental) in [(Some(tailnet()), ON), (None, OFF)] {
            let watch = || {
                loaded.set(true);
                no_bundle()
            };
            let served = with(&[], tailnet.as_ref(), experimental, watch, LanSetup::default());
            assert!(served.unwrap().is_none());
        }
        assert!(!loaded.get());
    }

    #[test]
    fn is_refused_without_the_experimental_flag_naming_it() {
        assert_refused(
            serve(&[], None, OFF),
            "--dashboard needs the experimental 'daemon-dashboard' flag: set experimental: { daemon-dashboard: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=daemon-dashboard",
        );
    }

    #[test]
    fn is_refused_with_unauthenticated_loopback() {
        assert_refused(
            serve(&["--unauthenticated-loopback"], None, ON),
            "not --unauthenticated-loopback",
        );
    }

    /// No LAN or proxied listener carries it.
    #[test]
    fn is_refused_off_loopback_or_behind_a_proxy() {
        for words in [
            &["--host", "0.0.0.0"][..],
            &["--host", "192.0.2.10"],
            &["--host", "127.0.0.1", "--trusted-proxy", "127.0.0.1"],
            &["--host="],
        ] {
            assert_refused(serve(words, None, ON), "loopback listener and the tailnet ingress only");
        }
    }

    #[test]
    fn mounts_on_loopback_alone_without_a_tailnet_ingress() {
        let given: Rc<dyn AssetSource> = Rc::new(NoWebBundle);
        let bundle = given.clone();
        let words = ["--dashboard", "--host", "::1"];
        let served = with(&words, None, ON, || Some(bundle), LanSetup::default());
        let served = served.unwrap().unwrap();
        assert_eq!(served.option.listeners, [DashboardListener::Main]);
        assert_eq!(served.option.ingress_origin, None);
        assert!(Rc::ptr_eq(&served.option.assets, &given));
        for url in ["http://127.0.0.1:6722", "http://127.0.0.1:6722/"] {
            assert_eq!(
                dashboard_addresses(url, &served, None),
                [address(DashboardListener::Main, MAIN, None)]
            );
        }
    }

    #[test]
    fn has_a_source_without_files_when_the_build_has_no_web_bundle() {
        let served = serve(&[], None, ON).unwrap();
        assert_eq!(served.option.assets.get("index.html"), None);
    }

    #[test]
    fn adds_the_tailnet_ingress_with_the_cert_domains_name_as_its_expected_origin() {
        let served = serve(&[], Some(&tailnet()), ON).unwrap();
        assert_eq!(
            served.option.listeners,
            [DashboardListener::Main, DashboardListener::TailnetIngress]
        );
        assert_eq!(
            served.option.ingress_origin.as_deref(),
            Some("https://box.tail1234.ts.net")
        );
        assert_eq!(
            dashboard_addresses("http://127.0.0.1:6722", &served, None),
            [
                address(DashboardListener::Main, MAIN, None),
                address(
                    DashboardListener::TailnetIngress,
                    "https://box.tail1234.ts.net/dashboard/",
                    None
                ),
            ]
        );
    }

    /// The viewer preset comes first, and `dashboard` is named as the wider bearer option.
    #[test]
    fn points_sign_in_at_the_viewer_preset_first() {
        let [first, second] = DASHBOARD_SIGN_IN_HINTS;
        assert!(first.contains("--preset viewer"));
        assert!(!first.contains("--preset dashboard"));
        let mut rest = second;
        for part in [
            "--preset dashboard",
            "host telemetry",
            "bearer credential on every daemon API",
        ] {
            (_, rest) = rest.split_once(part).expect(part);
        }
    }

    #[test]
    fn is_refused_with_a_tailnet_ingress_whose_tailnet_lists_no_https_name() {
        let nameless = TailnetIngressRequest {
            cert_domain: None,
            ..tailnet()
        };
        assert_refused(serve(&[], Some(&nameless), ON), "lists no HTTPS certificate domain");
    }

    fn funnel(body: Json, code: i32) -> Option<String> {
        let client = TailscaleClient {
            run: Rc::new(move |_, args| {
                assert_eq!(args, ["serve", "status", "--json"]);
                let stdout = json::stringify(&body);
                Box::pin(async move { TailscaleRun::Exited { code, stdout } })
            }),
            ..TailscaleClient::on("linux")
        };
        local(funnel_warning("box.tail1234.ts.net", &client))
    }

    #[test]
    fn warns_when_serve_shows_funnel_on_for_the_names_port_443() {
        let on = json!({ "AllowFunnel": { "box.tail1234.ts.net:443": true } });
        let warning = funnel(on.clone(), 0).unwrap();
        let (_, rest) = warning.split_once("Funnel on for box.tail1234.ts.net:443").unwrap();
        assert!(rest.contains("refuses every Funnel request"), "{warning}");
        // Another port, Funnel off, or a serve that does not answer.
        for (body, code) in [
            (json!({ "AllowFunnel": { "box.tail1234.ts.net:8443": true } }), 0),
            (json!({ "AllowFunnel": { "box.tail1234.ts.net:443": false } }), 0),
            (json!({}), 0),
            (on, 1),
        ] {
            assert_eq!(funnel(body, code), None);
        }
    }

    /// A machine whose `eth0` holds 192.168.1.20.
    struct Machine {
        netmask: &'static str,
        cidr: &'static str,
    }

    #[async_trait(?Send)]
    impl DashboardLanPlatform for Machine {
        fn network_interfaces(&self) -> Vec<InterfaceAddress> {
            vec![InterfaceAddress {
                name: "eth0".to_owned(),
                address: "192.168.1.20".to_owned(),
                netmask: self.netmask.to_owned(),
                cidr: Some(self.cidr.to_owned()),
                internal: false,
                scope_id: None,
            }]
        }

        async fn listen(&self, _host: &str, _port: u16) -> std::io::Result<TcpListener> {
            panic!("nothing here listens")
        }
    }

    const LAN: &str = "--dashboard-lan=192.168.1.20:6723";

    /// An auth directory, and the daemon started with it on [`Machine`].
    struct Lan {
        workspace: TempWorkspace,
        auth_dir: String,
    }

    impl Lan {
        fn new() -> Self {
            let workspace = TempWorkspace::new();
            let auth_dir = workspace.join("auth");
            private_file::create_dir(&auth_dir).unwrap();
            Lan {
                workspace,
                auth_dir: auth_dir.to_str().unwrap().to_owned(),
            }
        }

        fn setup(&self) -> LanSetup<'_> {
            LanSetup {
                auth_dir: Some(&self.auth_dir),
                platform: Some(Rc::new(Machine {
                    netmask: "255.255.255.0",
                    cidr: "192.168.1.20/24",
                })),
                key_storage: None,
            }
        }

        fn with(&self, words: &[&str], setup: LanSetup<'_>) -> Result<DashboardServe> {
            let words = [&["--dashboard"], words].concat();
            with(&words, None, ON, no_bundle, setup).map(Option::unwrap)
        }

        fn serve(&self, words: &[&str]) -> Result<DashboardServe> {
            self.with(words, self.setup())
        }

        fn files(&self) -> Vec<String> {
            self.workspace.list("auth")
        }
    }

    fn assert_security<T>(served: Result<T>, of: &str) {
        let error = refusal(served);
        assert!(error.downcast_ref::<DaemonSecurityError>().is_some(), "{of}: {error}");
    }

    #[test]
    fn the_local_network_is_refused_without_dashboard_and_its_refinements_without_it() {
        let lan = Lan::new();
        assert_refused(
            with(&[LAN], None, ON, no_bundle, lan.setup()),
            "--dashboard-lan serves the dashboard, so it needs --dashboard too",
        );
        for (flag, value) in [
            ("dashboard-name", "x"),
            ("dashboard-allow", "x"),
            ("dashboard-tls-cert", "f"),
            ("dashboard-tls-key", "f"),
        ] {
            assert_refused(
                lan.serve(&[&format!("--{flag}={value}")]),
                &format!("--{flag} refines --dashboard-lan"),
            );
        }
        // Without the experimental flag, or with --unauthenticated-loopback, as --dashboard is.
        assert_refused(serve(&[LAN], None, OFF), "experimental 'daemon-dashboard' flag");
        assert_refused(
            lan.serve(&[LAN, "--unauthenticated-loopback"]),
            "not --unauthenticated-loopback",
        );
        // An embedder without an auth directory.
        let homeless = LanSetup {
            auth_dir: None,
            ..lan.setup()
        };
        assert_refused(lan.with(&[LAN], homeless), "and its auth directory");
        assert_eq!(lan.files(), [""; 0]);
    }

    #[test]
    fn refuses_a_bad_bind_before_it_makes_a_certificate() {
        let lan = Lan::new();
        for bind in [
            "0.0.0.0:6723",
            "[::]:6723",
            "203.0.113.5:6723",
            "100.101.102.103:6723",
            "192.168.9.9:6723",
        ] {
            assert_security(lan.serve(&["--dashboard-lan", bind]), bind);
        }
        assert_refused(lan.serve(&["--dashboard-lan", "192.168.1.20"]), "<address>:<port>");
        assert_security(lan.serve(&[LAN, "--dashboard-allow", "0.0.0.0/0"]), "0.0.0.0/0");
        assert_eq!(lan.files(), [""; 0]);
    }

    #[test]
    fn makes_the_daemons_own_certificate_in_the_auth_directory_and_reuses_it() {
        let lan = Lan::new();
        let words = [LAN, "--dashboard-name", "orrery.lan"];
        let first = lan.serve(&words).unwrap();
        assert_eq!(
            first.option.listeners,
            [DashboardListener::Main, DashboardListener::Lan]
        );
        let origin = first.lan.unwrap();
        assert!(origin.generated);
        // Windows keeps a key only below directories that nobody else can change. Here that is the machine's
        // temporary directory, so either is right.
        assert!(cfg!(windows) || !origin.in_memory);
        let made = first.option.lan.unwrap();
        assert_eq!((made.bind.address.as_str(), made.bind.port), ("192.168.1.20", 6723));
        assert_eq!(made.bind.names, ["orrery.lan"]);
        assert_eq!(made.bind.allow, [""; 0]);
        let (_, pem) = parse_x509_pem(made.tls.cert.as_bytes()).unwrap();
        let certificate = pem.parse_x509().unwrap();
        assert_eq!(
            certificate
                .subject_alternative_name()
                .unwrap()
                .unwrap()
                .value
                .general_names,
            [
                GeneralName::DNSName("orrery.lan"),
                GeneralName::IPAddress(&[192, 168, 1, 20])
            ]
        );
        #[cfg(unix)]
        assert_eq!(mode(&lan.workspace.join("auth/dashboard-lan.key.pem")), 0o600);
        if !origin.in_memory {
            let again = lan.serve(&words).unwrap().option.lan.unwrap();
            assert_eq!(again.tls.cert, made.tls.cert);
        }
    }

    #[cfg(unix)]
    fn mode(file: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::metadata(file).unwrap().permissions().mode() & 0o777
    }

    #[test]
    fn refuses_an_interface_subnet_wider_than_one_private_range_before_it_makes_a_certificate() {
        let lan = Lan::new();
        for cidr in ["192.168.1.20/8", "192.168.1.20/0"] {
            let broad = LanSetup {
                platform: Some(Rc::new(Machine {
                    netmask: "255.0.0.0",
                    cidr,
                })),
                ..lan.setup()
            };
            assert_security(lan.with(&[LAN], broad), cidr);
        }
        assert_eq!(lan.files(), [""; 0]);
    }

    #[cfg(unix)]
    #[test]
    fn refuses_to_reuse_a_key_others_can_read() {
        use std::fs::{Permissions, set_permissions};
        use std::os::unix::fs::PermissionsExt as _;
        let lan = Lan::new();
        lan.serve(&[LAN]).unwrap();
        let key = lan.workspace.join("auth/dashboard-lan.key.pem");
        set_permissions(key, Permissions::from_mode(0o644)).unwrap();
        let error = refusal(lan.serve(&[LAN]));
        assert!(error.message().contains("is not private"), "{error}");
    }

    /// Windows without the native layer.
    #[test]
    fn keeps_the_key_in_memory_only_where_it_cannot_be_kept_private() {
        let lan = Lan::new();
        let setup = LanSetup {
            key_storage: Some(LanKeyStorage {
                platform: LanKeyPlatform::Windows(None),
                ..LanKeyStorage::system()
            }),
            ..lan.setup()
        };
        assert_eq!(
            lan.with(&[LAN], setup).unwrap().lan,
            Some(LanCertificateOrigin {
                generated: true,
                in_memory: true
            })
        );
        assert_eq!(lan.files(), [""; 0]);
    }

    fn own_pair() -> LanTls {
        let subject = LanCertificateSubject {
            addresses: vec!["192.168.1.20".to_owned()],
            names: vec![],
        };
        make_lan_certificate(&subject, date::now()).unwrap()
    }

    #[test]
    fn uses_the_owners_certificate_and_key_files_both_or_neither() {
        let lan = Lan::new();
        let pair = own_pair();
        let cert = format!(
            "--dashboard-tls-cert={}",
            lan.workspace.write("auth/c.pem", &pair.cert).display()
        );
        let key = format!(
            "--dashboard-tls-key={}",
            lan.workspace.write("auth/k.pem", &pair.key).display()
        );
        let own = lan.serve(&[LAN, &cert, &key]).unwrap();
        assert_eq!(
            own.lan,
            Some(LanCertificateOrigin {
                generated: false,
                in_memory: false
            })
        );
        let tls = own.option.lan.unwrap().tls;
        assert_eq!((tls.cert, tls.key), (pair.cert, pair.key));
        for one in [&cert, &key] {
            assert_refused(lan.serve(&[LAN, one]), "go together");
        }
        assert_eq!(lan.files(), ["c.pem", "k.pem"]);
        // A file that is not there is named, as Node names it.
        let error = refusal(lan.serve(&[LAN, "--dashboard-tls-cert=/none/c.pem", &key]));
        assert_eq!(error.message(), "ENOENT: no such file or directory, open '/none/c.pem'");
    }

    #[test]
    fn lists_the_local_network_listener_with_its_fingerprint() {
        let served = Lan::new().serve(&[LAN]).unwrap();
        let lan = DashboardLan {
            url: "https://192.168.1.20:6723/dashboard/".to_owned(),
            fingerprint: "AB:CD".to_owned(),
            peers: vec!["192.168.1.0/24".to_owned()],
        };
        assert_eq!(
            dashboard_addresses("http://127.0.0.1:6722", &served, Some(&lan)),
            [
                address(DashboardListener::Main, MAIN, None),
                address(DashboardListener::Lan, &lan.url, Some("AB:CD")),
            ]
        );
    }

    fn record(pid: i64) -> DashboardStatusRecord {
        DashboardStatusRecord {
            pid,
            started_at: "2026-12-10T00:00:00.000Z".to_owned(),
            daemon_url: "http://127.0.0.1:9".to_owned(),
            listeners: vec![
                address(DashboardListener::Main, MAIN, None),
                address(
                    DashboardListener::TailnetIngress,
                    "https://box.tail1234.ts.net/dashboard/",
                    None,
                ),
                address(
                    DashboardListener::Lan,
                    "https://192.168.1.20:6723/dashboard/",
                    Some("AB:CD"),
                ),
            ],
        }
    }

    #[test]
    fn the_status_file_says_who_serves_and_where_until_it_is_cleared() {
        let dir = TempWorkspace::new();
        let auth_dir = dir.path().to_str().unwrap();
        assert_eq!(read_dashboard_status(auth_dir), None);
        let status = write_dashboard_status(auth_dir, &record(4_000_000)).unwrap();
        // The bytes that the TypeScript writes.
        assert_eq!(
            dir.read(DASHBOARD_STATUS_FILE),
            r#"{
  "version": 1,
  "pid": 4000000,
  "startedAt": "2026-12-10T00:00:00.000Z",
  "daemonUrl": "http://127.0.0.1:9",
  "listeners": [
    {
      "listener": "main",
      "url": "http://127.0.0.1:6722/dashboard/"
    },
    {
      "listener": "tailnet-ingress",
      "url": "https://box.tail1234.ts.net/dashboard/"
    },
    {
      "listener": "lan",
      "url": "https://192.168.1.20:6723/dashboard/",
      "fingerprint": "AB:CD"
    }
  ]
}
"#
        );
        #[cfg(unix)]
        assert_eq!(mode(&dir.join(DASHBOARD_STATUS_FILE)), 0o600);
        assert_eq!(read_dashboard_status(auth_dir), Some(record(4_000_000)));
        status.clear();
        assert_eq!(dir.list("."), [""; 0]);
    }

    #[test]
    fn a_status_file_that_a_later_serve_replaced_stays() {
        let dir = TempWorkspace::new();
        let auth_dir = dir.path().to_str().unwrap();
        let earlier = write_dashboard_status(auth_dir, &record(1)).unwrap();
        let later = write_dashboard_status(auth_dir, &record(2)).unwrap();
        earlier.clear();
        assert_eq!(read_dashboard_status(auth_dir), Some(record(2)));
        later.clear();
        assert_eq!(read_dashboard_status(auth_dir), None);
        // Clearing one that is gone already does nothing.
        DashboardStatusFile {
            auth_dir: auth_dir.to_owned(),
            pid: 2,
        }
        .clear();
    }

    #[test]
    fn reads_nothing_but_a_status_record() {
        let good = json!({
            "version": 1, "pid": 7, "startedAt": "s", "daemonUrl": "u", "more": true,
            "listeners": [{ "listener": "main", "url": "m", "more": true }],
        });
        let read = status_record(&good).unwrap();
        assert_eq!(
            (read.pid, read.listeners),
            (7, vec![address(DashboardListener::Main, "m", None)])
        );
        for (field, value) in [
            ("version", json!(2)),
            ("version", json!("1")),
            ("pid", json!(0)),
            ("pid", json!(-7)),
            ("pid", json!(1.5)),
            ("pid", json!(9_007_199_254_740_992_i64)),
            ("pid", json!("7")),
            ("startedAt", json!(null)),
            ("daemonUrl", json!(5)),
            ("listeners", json!({})),
            ("listeners", json!([null])),
            ("listeners", json!([{ "listener": "main" }])),
            ("listeners", json!([{ "listener": "public", "url": "m" }])),
            (
                "listeners",
                json!([{ "listener": "lan", "url": "m", "fingerprint": null }]),
            ),
        ] {
            let mut bad = good.clone();
            bad[field] = value;
            assert_eq!(status_record(&bad), None, "{bad}");
        }
        for other in [json!(null), json!([]), json!("x"), json!(1)] {
            assert_eq!(status_record(&other), None, "{other}");
        }
    }

    #[test]
    fn knows_which_processes_run() {
        assert!(process_alive(std::process::id()));
        assert!(!process_alive(i32::MAX));
    }
}
