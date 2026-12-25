//! `packages/daemon/test/dashboard-serve-2010.test.ts`: a daemon serving the dashboard as `serve
//! --dashboard` mounts it, on loopback and behind what speaks as `tailscale serve`, and the
//! `dashboard` credential preset. With them, from dashboard-security-2016.test.ts, what the page's
//! cookies are not: a credential on `/rpc` or `/socket`. Synthetic credentials and hosts only.

use http::Method;
use orrery_auth::credentials::{CredentialStore, IssueOptions};
use orrery_auth::daemon_identity::create_daemon_identity;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_base::{Json, json};
use orrery_dashboard::dashboard::options::DashboardListener::{self, Main};
use orrery_dashboard::dashboard::options::DashboardOptions;
use orrery_js::json::stringify;
use orrery_js::regexp;
use orrery_protocol::{DASHBOARD_EVENTS_PATH, DASHBOARD_SIGNIN_PATH};
use orrery_server::TailnetIngressOptions;
use orrery_testkit::TempWorkspace;
use pretty_assertions::assert_eq;
use tempfile::TempDir;

use super::ask::{Ask, BOTH, INGRESS_ORIGIN, LINUX, cookie_of, private_dir};
use crate::dashboard::{RPC, SHELL, WORKSPACE, dashboard_on, flag_on};
use crate::harness::{Harness, harness_with};
use crate::host_readings::HostReadings;
use crate::support::{Answered, hello, request, run};

/// The harness's daemon with the dashboard on every listener this system has but the local network's.
struct Deployed {
    h: Harness,
    listeners: &'static [DashboardListener],
    _dir: TempDir,
}

impl Deployed {
    async fn start() -> Self {
        Self::on("healthy").await
    }

    /// On the machine that this host resource fixture describes.
    async fn on(machine: &'static str) -> Self {
        let _flag = flag_on();
        let dir = private_dir();
        let listeners = if LINUX { BOTH } else { &[Main] };
        let h = harness_with(|_, options| {
            let identity = create_daemon_identity(WORKSPACE);
            options.host_resources = Some(HostReadings::of_machine(machine, &identity));
            options.sources.identity = Some(identity);
            options.dashboard = Some(DashboardOptions {
                ingress_origin: Some(INGRESS_ORIGIN.to_owned()),
                ..dashboard_on(listeners)
            });
            options.tailnet_ingress = LINUX.then(|| TailnetIngressOptions {
                socket_path: dir.path().join("ingress.sock").to_str().unwrap().to_owned(),
                app_capability: None,
            });
        });
        Deployed {
            h: h.await,
            listeners,
            _dir: dir,
        }
    }

    /// The token of a credential from the `dashboard` preset.
    async fn browser_token(&self) -> String {
        let options = IssueOptions {
            principal: "browser".to_owned(),
            preset: Some(PresetName::Dashboard),
            ..IssueOptions::default()
        };
        self.h.credentials.issue(options).await.unwrap().token
    }

    async fn sign_in(&self, listener: DashboardListener, token: &str) -> Answered {
        let answer = Ask::sign_in(&self.h.daemon, listener, token).send(&self.h.daemon).await;
        assert_eq!(answer.status, 200, "{listener}: {:?}", answer.body);
        answer
    }

    /// The data of one of the page's reads.
    async fn read(&self, listener: DashboardListener, cookie: &str, method: &str) -> Json {
        let ask = Ask::page(&self.h.daemon, listener, Method::POST, RPC)
            .with("cookie", cookie)
            .body(&stringify(&request(3, method, json!({}))));
        let answer = ask.send(&self.h.daemon).await.json();
        assert_eq!(answer["ok"], json!(true), "{listener} {method}: {answer}");
        answer["result"]["data"].clone()
    }
}

#[test]
fn a_browser_reaches_the_page_and_signs_in_on_every_listener() {
    run(async {
        let deployed = Deployed::start().await;
        let token = deployed.browser_token().await;
        for &listener in deployed.listeners {
            let page = Ask::get(listener, "/dashboard/")
                .with("sec-fetch-site", "none")
                .with("sec-fetch-mode", "navigate")
                .with("sec-fetch-dest", "document");
            let page = page.send(&deployed.h.daemon).await;
            assert_eq!((page.status.as_u16(), &page.body[..]), (200, SHELL.as_bytes()));
            let answer = deployed.sign_in(listener, &token).await;
            let who = answer.json();
            assert_eq!(
                (&who["principal"], &who["listener"]),
                (&json!("browser"), &json!(listener))
            );
            let name = if listener == Main {
                "orrery-dash="
            } else {
                "__Host-orrery-dash="
            };
            assert!(cookie_of(&answer).starts_with(name), "{listener}");
        }
    });
}

#[cfg(target_os = "linux")]
#[test]
fn the_ingress_signs_nobody_in_through_funnel_over_http_or_from_another_name() {
    run(async {
        let deployed = Deployed::start().await;
        let token = deployed.browser_token().await;
        let (daemon, ingress) = (&deployed.h.daemon, DashboardListener::TailnetIngress);
        let changes: [fn(Ask) -> Ask; 4] = [
            |ask| ask.with("tailscale-funnel-request", "?1"),
            |ask| ask.without("x-forwarded-proto"),
            |ask| ask.with("origin", "https://localhost"),
            |ask| ask.with("x-forwarded-host", "localhost"),
        ];
        for (at, change) in changes.into_iter().enumerate() {
            let page = Ask::page(daemon, ingress, Method::GET, "/dashboard/");
            for ask in [page, Ask::sign_in(daemon, ingress, &token)] {
                assert_eq!(change(ask).send(daemon).await.status, 403, "change {at}");
            }
        }
    });
}

#[test]
fn the_dashboard_preset_may_see_host_resources_and_the_viewers_may_not() {
    run(async {
        let deployed = Deployed::start().await;
        let browser = deployed.browser_token().await;
        for &listener in deployed.listeners {
            for (token, host) in [(&deployed.h.tokens.viewer, "forbidden"), (&browser, "ok")] {
                let cookie = cookie_of(&deployed.sign_in(listener, token).await);
                let session = deployed.read(listener, &cookie, "dashboard.session").await;
                assert_eq!(session["sections"]["host"], host, "{listener}");
                let overview = deployed.read(listener, &cookie, "dashboard.overview").await;
                assert_eq!(overview["host"]["state"], host, "{listener}");
            }
        }
    });
}

/// #1819: the page reads a source it does not know; any other caller says which protocol it reads.
#[test]
fn a_windows_machines_cpu_and_memory_reach_the_page_and_a_caller_that_names_2_200() {
    run(async {
        let deployed = Deployed::on("windows").await;
        let token = deployed.browser_token().await;
        for &listener in deployed.listeners {
            let cookie = cookie_of(&deployed.sign_in(listener, &token).await);
            let host = deployed.read(listener, &cookie, "dashboard.overview").await["host"].clone();
            assert_eq!(host["value"]["cpu"]["source"], "node-os-cpus", "{listener}");
            assert_eq!(host["value"]["memory"]["source"], "node-os-memory", "{listener}");
        }
        for (protocol, status, capabilities) in [
            (json!({}), "unsupported", json!(["storage"])),
            (
                json!({ "protocol": { "major": 2, "minor": 199 } }),
                "unsupported",
                json!(["storage"]),
            ),
            (
                json!({ "protocol": { "major": 2, "minor": 200 } }),
                "available",
                json!(["cpu", "memory", "storage"]),
            ),
        ] {
            let packet = deployed.h.result(&token, "dashboard.overview", protocol.clone()).await;
            let host = &packet["data"]["host"]["value"];
            assert_eq!(host["cpu"]["status"], status, "{protocol}");
            assert_eq!(host["capabilities"], capabilities, "{protocol}");
        }
    });
}

#[test]
fn an_upgrade_to_a_dashboard_path_is_not_a_socket() {
    run(async {
        let deployed = Deployed::start().await;
        let cookie = cookie_of(&deployed.sign_in(Main, &deployed.h.tokens.owner).await);
        for path in ["/dashboard/", DASHBOARD_EVENTS_PATH, "/dashboard/socket"] {
            let ask = Ask::upgrade(path).with("cookie", &cookie);
            assert_eq!(ask.until_closed(&deployed.h.daemon).await, "", "{path}");
        }
    });
}

/// From dashboard-security-2016.test.ts, with the pre-session cookie of approve-in-app sign-in (#2018).
#[test]
fn no_cookie_of_the_dashboards_is_a_credential_on_rpc_or_the_socket() {
    run(async {
        let deployed = Deployed::start().await;
        let daemon = &deployed.h.daemon;
        for &listener in deployed.listeners {
            let session = cookie_of(&deployed.sign_in(listener, &deployed.h.tokens.owner).await);
            let asked = Ask::page(daemon, listener, Method::POST, DASHBOARD_SIGNIN_PATH).body("{}");
            let pending = cookie_of(&asked.send(daemon).await);
            for cookie in [session, pending] {
                let bearer = format!("Bearer {}", cookie.split_once('=').unwrap().1);
                for (name, value, code) in [
                    ("cookie", &cookie, "AUTH_REQUIRED"),
                    ("authorization", &bearer, "AUTH_INVALID"),
                ] {
                    let rpc = Ask::new(listener, Method::POST, "/rpc").body(&stringify(&hello(1)));
                    let answer = rpc.with(name, value).send(daemon).await;
                    let refused = (answer.status.as_u16(), answer.json()["error"]["code"].clone());
                    assert_eq!(refused, (401, json!(code)), "{listener} {name}");
                    if listener == Main {
                        let upgrade = Ask::upgrade("/socket").with(name, value);
                        let answered = upgrade.until_closed(daemon).await;
                        assert!(answered.starts_with("HTTP/1.1 401 "), "{name}: {answered}");
                    }
                }
            }
        }
    });
}

// ---------------------------------------------------------------- the credential a browser signs in with

#[test]
fn the_dashboard_preset_is_the_viewers_grants_and_host_telemetry_over_every_workflow_and_run() {
    let sorted = |mut permissions: Vec<Permission>| {
        permissions.sort_unstable();
        permissions
    };
    let mut viewers = PresetName::Viewer.permissions();
    viewers.push(Permission::HostTelemetryRead);
    let preset = PresetName::Dashboard;
    assert_eq!(sorted(preset.permissions()), sorted(viewers));
    let everything = ResourceScope {
        workflows: Grant::All,
        runs: RunScope::All,
        plans: None,
    };
    assert_eq!(preset.scope(), everything);
    assert!(preset.secrets().is_none() && preset.capabilities().is_none());
}

/// The records of a credentials file, as the 0.8.2 release reads them: its permission names and its
/// record's schema, frozen here.
#[track_caller]
fn read_by_the_previous_release(text: &str) -> Vec<Json> {
    const PERMISSIONS: [&str; 19] = [
        "host.telemetry.read",
        "runs.read",
        "artifacts.read",
        "workflows.read",
        "runs.start",
        "runs.control",
        "inputs.answer",
        "permissions.grant",
        "claims.release",
        "plan.read",
        "plan.write",
        "agents.read",
        "agents.ping",
        "config.read",
        "config.write",
        "daemon.maintenance",
        "secrets.read",
        "secrets.use",
        "capabilities.use",
    ];
    let file = orrery_js::json::parse(text).unwrap();
    assert_eq!(file["version"], json!(1));
    let records = file["credentials"].as_array().unwrap();
    for record in records {
        let text = |name: &str| record[name].as_str().unwrap_or_default();
        assert!(regexp!(r"^[A-Za-z0-9_-]{12}$").test(text("id")), "{record}");
        assert!(
            regexp!(r"^[A-Za-z0-9][A-Za-z0-9._@-]{0,63}$").test(text("principal")),
            "{record}"
        );
        assert!(regexp!(r"^[0-9a-f]{64}$").test(text("secretSha256")), "{record}");
        assert!(record["createdAt"].is_string(), "{record}");
        for optional in ["label", "expiresAt", "revokedAt"] {
            assert!(record.get(optional).is_none_or(Json::is_string), "{record}");
        }
        assert!(
            record.get("bootstrap").is_none_or(|made| *made == json!(true)),
            "{record}"
        );
        let mut permissions = record["permissions"].as_array().unwrap().iter();
        assert!(
            permissions.all(|name| PERMISSIONS.contains(&name.as_str().unwrap())),
            "{record}"
        );
        let scope = &record["scope"];
        assert!(
            scope["workflows"] == json!("*") || scope["workflows"].is_array(),
            "{record}"
        );
        assert!(["all", "owned"].contains(&scope["runs"].as_str().unwrap()), "{record}");
    }
    records.clone()
}

#[test]
fn a_credential_of_the_preset_is_a_record_the_previous_release_reads() {
    run(async {
        let workspace = TempWorkspace::new();
        let credentials = CredentialStore::open(workspace.join("credentials.json")).unwrap();
        for (principal, preset) in [("browser", PresetName::Dashboard), ("watcher", PresetName::Viewer)] {
            let options = IssueOptions {
                principal: principal.to_owned(),
                preset: Some(preset),
                label: (principal == "browser").then(|| "phone".to_owned()),
                ..IssueOptions::default()
            };
            credentials.issue(options).await.unwrap();
        }
        let records = read_by_the_previous_release(&workspace.read("credentials.json"));
        let granted = PresetName::Dashboard.permissions();
        assert_eq!(records[0]["permissions"], json!(granted));
        // The record names permissions, never the preset it came from.
        assert!(!records[0].to_string().contains("\"dashboard\""));
        // `auth list` shows it as any other credential.
        let listed: Vec<_> = credentials.list().into_iter().map(|held| held.principal).collect();
        assert_eq!(listed, ["browser", "watcher"]);
    });
}
