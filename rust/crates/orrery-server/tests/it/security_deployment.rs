//! `packages/daemon/test/security-deployment.test.ts`: unsafe deployments fail closed. No policy, the
//! unauthenticated mode off loopback, a remote bind with no TLS-terminating proxy. Behind a proxy, only
//! that proxy may connect, it must say the request was https, and forwarded headers from anyone else are
//! ignored.

use std::rc::Rc;

use http::{Method, StatusCode};
use orrery_auth::DaemonAuthOptions;
use orrery_auth::audit::MemoryAuditSink;
use orrery_auth::credentials::CredentialStore;
use orrery_auth::ownership::OwnershipStore;
use orrery_auth::principal::PresetName;
use orrery_auth::transport::{DaemonSecurityError, TokenAuthOptions, validate_deployment};
use orrery_base::Result;
use orrery_js::json::stringify;
use orrery_server::{DaemonHandle, DaemonOptions, MethodSources, start_daemon};

use crate::security_harness::issue;
use crate::support::{NoResources, fetch, hello as hello_message, loopback, run};

fn token() -> TokenAuthOptions {
    TokenAuthOptions::new(
        Rc::new(CredentialStore::in_memory().unwrap()),
        OwnershipStore::in_memory(),
        Rc::new(NoResources),
    )
}

fn proxied(trusted: &str) -> TokenAuthOptions {
    TokenAuthOptions {
        trusted_proxies: vec![trusted.to_owned()],
        ..token()
    }
}

fn from_origin(origin: &str) -> TokenAuthOptions {
    TokenAuthOptions {
        allowed_origins: vec![origin.to_owned()],
        ..token()
    }
}

fn validate(auth: TokenAuthOptions, host: &str) -> Result<()> {
    validate_deployment(Some(&DaemonAuthOptions::Token(auth)), host).map(drop)
}

/// The message of a deployment that is refused.
#[track_caller]
fn refused<T>(outcome: Result<T>) -> String {
    let error = outcome.err().expect("a refusal");
    assert!(error.downcast_ref::<DaemonSecurityError>().is_some(), "{error:?}");
    error.message().to_owned()
}

mod validate_deployment {
    use super::*;

    #[test]
    fn refuses_to_start_without_a_policy() {
        run(async {
            refused(super::validate_deployment(None, "127.0.0.1"));
            let mut options = DaemonOptions::new(MethodSources::new("0", vec![]), loopback());
            options.auth = None;
            refused(start_daemon(options).await);
        });
    }

    #[test]
    fn keeps_the_unauthenticated_mode_on_loopback() {
        for host in ["127.0.0.1", "::1", "localhost"] {
            super::validate_deployment(Some(&loopback()), host).unwrap();
        }
        for host in ["0.0.0.0", "::", "192.168.1.10"] {
            let message = refused(super::validate_deployment(Some(&loopback()), host));
            assert!(message.contains("loopback-only"), "{message}");
        }
    }

    #[test]
    fn needs_a_tls_terminating_proxy_for_a_remote_bind_and_well_formed_settings() {
        let message = refused(validate(token(), "0.0.0.0"));
        assert!(message.contains("trustedProxies"), "{message}");
        validate(proxied("10.0.0.5"), "0.0.0.0").unwrap();
        let message = refused(validate(proxied("proxy.internal"), "0.0.0.0"));
        assert!(message.contains("IP"), "{message}");
        let message = refused(validate(from_origin("https://ok.example/path"), "127.0.0.1"));
        assert!(message.contains("origin"), "{message}");
        validate(from_origin("https://ok.example"), "127.0.0.1").unwrap();
    }
}

mod behind_a_trusted_proxy {
    use pretty_assertions::assert_eq;

    use super::*;

    async fn start(auth: TokenAuthOptions) -> DaemonHandle {
        let sources = MethodSources::new("0", vec![]);
        start_daemon(DaemonOptions::new(sources, DaemonAuthOptions::Token(auth)))
            .await
            .unwrap()
    }

    async fn hello(daemon: &DaemonHandle, headers: &[(&str, &str)]) -> StatusCode {
        let body = stringify(&hello_message(1));
        fetch(daemon, Method::POST, "/rpc", headers, &body).await.status
    }

    /// Why the last request was refused, and who sent it.
    fn last(audit: &MemoryAuditSink) -> (Option<String>, Option<String>) {
        let records = audit.records.borrow();
        let last = records.last().unwrap();
        (last.reason.clone(), last.remote.clone())
    }

    fn missing_from(remote: &str) -> (Option<String>, Option<String>) {
        (Some("missing".to_owned()), Some(remote.to_owned()))
    }

    #[test]
    fn refuses_a_request_that_bypasses_the_proxy() {
        run(async {
            let auth = proxied("10.9.9.9");
            let bearer = format!(
                "Bearer {}",
                issue(&auth.credentials, "o", PresetName::Owner).await.token
            );
            let daemon = start(auth).await;
            let headers = [("authorization", bearer.as_str()), ("x-forwarded-proto", "https")];
            assert_eq!(hello(&daemon, &headers).await, 403);
            daemon.close().await.unwrap();
        });
    }

    #[test]
    fn requires_https_from_the_proxy_and_records_the_client_it_forwarded() {
        run(async {
            let audit = Rc::new(MemoryAuditSink::default());
            let auth = TokenAuthOptions {
                audit: Some(audit.clone()),
                ..proxied("127.0.0.1")
            };
            let bearer = format!(
                "Bearer {}",
                issue(&auth.credentials, "o", PresetName::Owner).await.token
            );
            let authorization = ("authorization", bearer.as_str());
            let daemon = start(auth).await;
            assert_eq!(hello(&daemon, &[authorization]).await, 403);
            assert_eq!(
                hello(&daemon, &[authorization, ("x-forwarded-proto", "http")]).await,
                403
            );
            assert_eq!(
                hello(&daemon, &[authorization, ("x-forwarded-proto", "https")]).await,
                200
            );
            let forwarded = [
                ("x-forwarded-proto", "https"),
                ("x-forwarded-for", "198.51.100.1, 203.0.113.9"),
            ];
            hello(&daemon, &forwarded).await;
            assert_eq!(last(&audit), missing_from("203.0.113.9"));
            daemon.close().await.unwrap();
        });
    }

    #[test]
    fn ignores_forwarded_headers_from_a_peer_that_is_not_a_trusted_proxy() {
        run(async {
            let audit = Rc::new(MemoryAuditSink::default());
            let daemon = start(TokenAuthOptions {
                audit: Some(audit.clone()),
                ..token()
            })
            .await;
            let forwarded = [("x-forwarded-for", "203.0.113.9"), ("x-forwarded-proto", "https")];
            hello(&daemon, &forwarded).await;
            assert_eq!(last(&audit), missing_from("127.0.0.1"));
            daemon.close().await.unwrap();
        });
    }
}
