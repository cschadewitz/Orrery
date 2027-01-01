//! Reading the user's own tailnet: the parts of packages/protocol/test/tailnet.test.ts,
//! tailnet-https-flag-2448.test.ts and tailnet-ingress-version.test.ts that the daemon reaches, and the
//! answers recorded from the TypeScript (rust/vectors/protocol/tailnet.rec.mjs).

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use orrery_core::features::{FeatureContext, OptIns, only_features};
use orrery_protocol::remote_access::TailnetBinding;
use orrery_protocol::tailnet::*;
use orrery_testkit::local;
use orrery_vectors::{Answer, load};
use serde::Deserialize;
use serde_json::json;

type Calls = Rc<RefCell<Vec<(String, Vec<String>)>>>;

/// A client whose every run ends as `run`, and the runs it was asked for.
fn client(run: TailscaleRun) -> (TailscaleClient, Calls) {
    let calls = Calls::default();
    let asked = calls.clone();
    let client = TailscaleClient {
        exists: Rc::new(|_| true),
        run: Rc::new(move |file, args| {
            let args = args.iter().map(|&arg| arg.to_owned()).collect();
            asked.borrow_mut().push((file.to_owned(), args));
            Box::pin(std::future::ready(run.clone()))
        }),
        ..TailscaleClient::on("linux")
    };
    (client, calls)
}

fn printed(stdout: &str) -> TailscaleRun {
    TailscaleRun::Exited {
        code: 0,
        stdout: stdout.to_owned(),
    }
}

fn running() -> String {
    json!({
        "BackendState": "Running",
        "Peer": { "nodekey:0": { "ID": "nBuild1", "DNSName": "build-1.example-tailnet.ts.net.", "Online": true } },
    })
    .to_string()
}

fn unavailable(why: TailnetUnavailable) -> &'static str {
    match why {
        TailnetUnavailable::Off => "off",
        TailnetUnavailable::Absent => "absent",
        TailnetUnavailable::Stopped => "stopped",
        TailnetUnavailable::SignedOut => "signed-out",
        TailnetUnavailable::Error => "error",
    }
}

#[test]
fn reads_a_status_as_the_typescript_does() {
    load("protocol/tailnet.status").check(|case| match parse_tailnet_status(&case.input::<String>()) {
        Ok(snapshot) => {
            let peers = snapshot.peers.iter().map(|peer| {
                json!({
                    "nodeId": peer.node_id,
                    "dnsName": peer.dns_name,
                    "online": peer.online,
                    "addresses": peer.addresses,
                })
            });
            Answer::json(&peers.collect::<Vec<_>>())
        }
        Err(why) => Answer::json(&unavailable(why)),
    });
}

#[test]
fn finds_a_bound_machine_as_the_typescript_does() {
    #[derive(Deserialize)]
    struct Input {
        status: String,
        node: String,
        name: String,
    }
    let _on = only_features(&["tailnet-hosts"]);
    load("protocol/tailnet.host").check(|case| {
        let Input { status, node, name } = case.input();
        let resolve = tailnet_host_resolver(TailnetBinding { node, name }, client(printed(&status)).0);
        Answer::json(&match local(resolve()) {
            Ok(host) => json!(host),
            Err(refusal) => json!({ "refused": refusal.0.as_str() }),
        })
    });
}

#[test]
fn trusts_the_same_control_planes_approval_pages() {
    load("protocol/tailnet.origins")
        .check(|case| Answer::json(&tailnet_login_origins(case.input::<Option<String>>().as_deref())));
}

#[test]
fn vets_the_same_tailscale_releases() {
    load("protocol/tailnet.versions").check(|case| {
        let text: String = case.input();
        let TailscaleVersions { cli, daemon } = parse_tailscale_versions(&text);
        let (client, _) = client(printed(&text));
        let check = match local(async move { check_ingress_tailscale(&client).await }) {
            Ok(release) => json!({ "release": release }),
            Err(detail) => json!({ "refused": detail }),
        };
        Answer::json(&json!({ "cli": cli, "daemon": daemon, "check": check }))
    });
}

#[test]
fn prints_the_same_serve_command() {
    #[derive(Deserialize)]
    struct Input {
        socket: String,
        capability: Option<String>,
    }
    load("protocol/tailnet.serve").check(|case| {
        let input: Input = case.input();
        Answer::json(&tailscale_serve_args(&input.socket, input.capability.as_deref()))
    });
}

#[test]
fn turns_tailnet_https_on_for_the_same_owners() {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Input {
        env: HashMap<String, String>,
        opt_ins: OptIns,
    }
    load("protocol/tailnet.https").check(|case| {
        let input: Input = case.input();
        let context = FeatureContext {
            env: Some(&|name| input.env.get(name).cloned()),
            opt_ins: Some(&input.opt_ins),
        };
        Answer::json(&tailnet_https_enabled(&context))
    });
}

#[test]
fn never_starts_the_cli_while_the_flag_is_off() {
    local(async {
        let (client, calls) = client(printed(&running()));
        // With `tailnet-https` alone only the app reads, for its saved HTTPS connections (#1811).
        for features in [&[][..], &["tailnet-https"]] {
            let _on = only_features(features);
            assert_eq!(read_tailnet(&client).await, Err(TailnetUnavailable::Off));
            assert_eq!(calls.borrow().len(), 0);
        }
        let _on = only_features(&["tailnet-hosts"]);
        assert_eq!(read_tailnet(&client).await.unwrap().peers.len(), 1);
    });
}

#[test]
fn runs_only_the_fixed_install_path() {
    local(async {
        let _on = only_features(&["tailnet-hosts"]);
        let (client, calls) = client(printed(&running()));
        let windows = TailscaleClient {
            cli: tailscale_cli("win32").map(str::to_owned),
            exists: Rc::new(|path| path == TAILSCALE_CLI.win32),
            ..client.clone()
        };
        assert!(read_tailnet(&windows).await.is_ok());
        assert!(check_ingress_tailscale(&client).await.is_err());
        let calls = json!(*calls.borrow());
        let expected = json!([
            ["C:\\Program Files\\Tailscale\\tailscale.exe", ["status", "--json"]],
            ["/usr/bin/tailscale", ["version", "--daemon", "--json"]],
        ]);
        assert_eq!(calls, expected);
    });
}

#[test]
fn is_absent_with_no_cli_file_no_path_for_the_platform_or_a_missing_executable() {
    local(async {
        let _on = only_features(&["tailnet-hosts"]);
        let (installed, _) = client(printed(&running()));
        let not_there = TailscaleClient {
            exists: Rc::new(|_| false),
            ..installed.clone()
        };
        let elsewhere = TailscaleClient {
            cli: TailscaleClient::on("darwin").cli,
            ..installed
        };
        for client in [&not_there, &elsewhere] {
            assert_eq!(read_tailnet(client).await, Err(TailnetUnavailable::Absent));
            let refused = check_ingress_tailscale(client).await.unwrap_err();
            assert_eq!(refused, "the Tailscale client is not installed at its standard path");
        }
        let (vanished, _) = client(TailscaleRun::Missing);
        assert_eq!(read_tailnet(&vanished).await, Err(TailnetUnavailable::Absent));
    });
}

#[test]
fn believes_nothing_from_a_run_that_did_not_exit_0_whatever_it_printed() {
    local(async {
        let _on = only_features(&["tailnet-hosts"]);
        let failed = |stdout: String| client(TailscaleRun::Exited { code: 1, stdout }).0;
        let stopped = read_tailnet(&failed(running())).await;
        assert_eq!(stopped, Err(TailnetUnavailable::Stopped));
        let (killed, _) = client(TailscaleRun::Failed);
        assert_eq!(read_tailnet(&killed).await, Err(TailnetUnavailable::Error));

        let version = json!({
            "majorMinorPatch": "1.104.5",
            "short": "1.104.5",
            "daemonLong": "1.104.5-tabc1234def",
        })
        .to_string();
        let (vetted, _) = client(printed(&version));
        assert_eq!(check_ingress_tailscale(&vetted).await.unwrap(), "1.104.5");
        for client in [failed(version), killed] {
            let refused = check_ingress_tailscale(&client).await.unwrap_err();
            assert!(refused.starts_with("could not verify the running"), "{refused}");
        }
    });
}

/// The runner the product uses, against real programs.
#[cfg(unix)]
#[test]
fn the_products_runner_tells_an_exit_from_a_failure() {
    local(async {
        let run = TailscaleClient::default().run;
        let exited = |code, stdout: &str| TailscaleRun::Exited {
            code,
            stdout: stdout.to_owned(),
        };
        assert_eq!(run("/bin/sh", &["-c", "echo '{}'"]).await, exited(0, "{}\n"));
        assert_eq!(run("/bin/sh", &["-c", "echo no; exit 3"]).await, exited(3, "no\n"));
        assert_eq!(run("/bin/sh", &["-c", "kill -9 $$"]).await, TailscaleRun::Failed);
        assert_eq!(run("/no/such/tailscale", &[]).await, TailscaleRun::Missing);
        let endless = "while :; do echo xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx; done";
        assert_eq!(run("/bin/sh", &["-c", endless]).await, TailscaleRun::Failed);
    });
}
