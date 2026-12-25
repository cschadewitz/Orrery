//! `packages/daemon/test/dashboard-signin-changed-2018.test.ts`: `dashboard.signin.changed` on the socket of
//! a running daemon. When the table of waiting sign-ins says it moved is tested in orrery-dashboard.

use std::time::Duration;

use http::Method;
use orrery_auth::credentials::IssueOptions;
use orrery_auth::principal::{Grant, Permission, PresetName, ResourceScope, RunScope};
use orrery_base::{Json, json};
use orrery_js::json::stringify;
use orrery_model::features::only_features;
use orrery_protocol::{DASHBOARD_SIGNIN_CHANGED, PROTOCOL_VERSION};
use orrery_server::DaemonHandle;
use pretty_assertions::assert_eq;

use super::fleet_fixture::daemon_for;
use crate::dashboard::{Browser, WORKSPACE, dashboard_on, flag_on, with_dashboard};
use crate::harness::Harness;
use crate::support::{Answered, Client, run};

/// A browser asks to be signed in, as the page does.
async fn ask(browser: &Browser) -> Answered {
    browser.send(Method::POST, "/dashboard/api/signin", "{}").await
}

/// A connection with one subscription.
async fn subscribed(daemon: &DaemonHandle, token: &str, params: Json) -> Client {
    let mut client = Client::open_as(daemon, token).await;
    client.subscribe(params).await;
    client
}

/// How many changes the connection has been sent by now.
async fn told(client: &mut Client) -> usize {
    // A frame the daemon would send is out by the time a fresh request answers.
    tokio::time::sleep(Duration::from_millis(50)).await;
    let hello = json!({ "client": "test", "protocol": PROTOCOL_VERSION });
    client.call("hello", hello).await;
    let methods = client.methods();
    methods
        .iter()
        .filter(|method| **method == DASHBOARD_SIGNIN_CHANGED)
        .count()
}

async fn issue(h: &Harness, options: IssueOptions) -> String {
    let principal = "synthetic".to_owned();
    h.credentials
        .issue(IssueOptions { principal, ..options })
        .await
        .unwrap()
        .token
}

#[test]
fn tells_each_store_wide_subscriber_holding_config_read_and_nobody_else() {
    run(async {
        let _flag = flag_on();
        let h = with_dashboard().await;
        let reads_config = IssueOptions {
            permissions: Some(vec![Permission::ConfigRead]),
            scope: Some(ResourceScope {
                workflows: Grant::All,
                runs: RunScope::All,
                plans: None,
            }),
            ..IssueOptions::default()
        };
        let panel = IssueOptions {
            preset: Some(PresetName::Dashboard),
            ..IssueOptions::default()
        };
        let mut owner = subscribed(&h.daemon, &h.tokens.owner, json!({})).await;
        let mut reader = subscribed(&h.daemon, &issue(&h, reads_config).await, json!({})).await;
        let mut viewer = subscribed(&h.daemon, &h.tokens.viewer, json!({})).await;
        let mut panel = subscribed(&h.daemon, &issue(&h, panel).await, json!({})).await;
        let of_a_run = json!({ "runId": h.runs.alice });
        let mut of_a_run = subscribed(&h.daemon, &h.tokens.owner, of_a_run).await;
        let of_others = json!({ "methods": ["run.changed"] });
        let mut of_others = subscribed(&h.daemon, &h.tokens.owner, of_others).await;

        let asked = ask(&Browser::new(&h.daemon)).await;
        assert_eq!(asked.status, 200);
        let code = asked.json()["code"].as_str().unwrap().to_owned();
        reader.wait_for(DASHBOARD_SIGNIN_CHANGED, 1).await;
        let frame = owner.wait_for(DASHBOARD_SIGNIN_CHANGED, 1).await.remove(0);
        // When, and to which subscription: no code, listener or address.
        let mut members: Vec<_> = frame.as_object().unwrap().keys().collect();
        members.sort();
        assert_eq!(members, ["at", "subscriptionId"]);
        for secret in [&code, &code.replace('-', ""), "127.0.0.1", "main"] {
            assert!(!stringify(&frame).contains(secret), "{frame}");
        }

        // Denying it is a change too.
        let denied = h.result(&h.tokens.owner, "dashboard.signin.deny", json!({ "code": code }));
        assert_eq!(denied.await, json!({ "denied": true }));
        owner.wait_for(DASHBOARD_SIGNIN_CHANGED, 2).await;
        for (client, count) in [
            (&mut owner, 2),
            (&mut reader, 2),
            (&mut viewer, 0),
            (&mut panel, 0),
            (&mut of_a_run, 0),
            (&mut of_others, 0),
        ] {
            assert_eq!(told(client).await, count);
        }

        // It ends with the subscription.
        let subscription = json!({ "subscriptionId": frame["subscriptionId"] });
        owner.call("unsubscribe", subscription).await;
        assert_eq!(ask(&Browser::new(&h.daemon)).await.status, 200);
        reader.wait_for(DASHBOARD_SIGNIN_CHANGED, 3).await;
        assert_eq!(told(&mut owner).await, 2);
        h.close().await;
    });
}

#[test]
fn is_never_sent_with_the_flag_off_or_by_a_read_only_daemon() {
    run(async {
        let off = only_features(&[]);
        let h = with_dashboard().await;
        drop(off);
        let _flag = flag_on();
        let read_only = daemon_for(WORKSPACE, 0, |options| {
            options.dashboard = Some(dashboard_on(&[orrery_protocol::DashboardListenerName::Main]));
        })
        .await;
        let owner = IssueOptions {
            principal: "owner".to_owned(),
            preset: Some(PresetName::Owner),
            ..IssueOptions::default()
        };
        let owner = read_only.credentials.issue(owner).await.unwrap().token;
        for (daemon, token) in [(&h.daemon, &h.tokens.owner), (&read_only.daemon, &owner)] {
            let mut client = subscribed(daemon, token, json!({})).await;
            assert_eq!(ask(&Browser::new(daemon)).await.status, 404);
            assert_eq!(told(&mut client).await, 0);
            daemon.close().await.unwrap();
        }
    });
}
