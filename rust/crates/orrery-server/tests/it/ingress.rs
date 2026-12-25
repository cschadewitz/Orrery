//! #1644, #1863: the tailnet ingress listener and the proxy socket. A second listener on a Unix socket
//! that only `tailscale serve` or a sidecar reaches: token mode only, https required, Funnel refused, an
//! optional app capability gate, the loopback Host rule not applied, and the credential still the
//! identity. Its socket directory must be private and a leftover socket is replaced only when it is a
//! dead socket of the daemon's own user.
//!
//! From tailnet-ingress.test.ts and proxy-socket-1863.test.ts.

use orrery_auth::transport::{DaemonSecurityError, TailnetIngressProfile, validate_ingress};
use orrery_base::OrreryError;
use orrery_server::{DaemonOptions, ProxySocketOptions, TailnetIngressOptions, start_daemon};

use crate::support::{TokenAuth, loopback, run, sources};

fn ingress(socket_path: &str) -> Option<TailnetIngressOptions> {
    Some(TailnetIngressOptions {
        socket_path: socket_path.to_owned(),
        app_capability: None,
    })
}

fn proxy(socket_path: &str) -> Option<ProxySocketOptions> {
    Some(ProxySocketOptions {
        socket_path: socket_path.to_owned(),
    })
}

#[track_caller]
fn is_security_error(error: &OrreryError, says: &str) {
    assert!(error.downcast_ref::<DaemonSecurityError>().is_some(), "{error:?}");
    assert!(error.message().contains(says), "{}", error.message());
}

async fn refused(options: DaemonOptions) -> OrreryError {
    match start_daemon(options).await {
        Ok(_) => panic!("the daemon started"),
        Err(error) => error,
    }
}

#[test]
fn needs_token_authentication_and_a_well_formed_capability_name() {
    let token = TokenAuth::new().options();
    let named = |capability: &str| TailnetIngressProfile {
        app_capability: Some(capability.to_owned()),
        ..TailnetIngressProfile::default()
    };
    let error = validate_ingress(&loopback(), &TailnetIngressProfile::default()).unwrap_err();
    is_security_error(&error, "token authentication");
    validate_ingress(&token, &TailnetIngressProfile::default()).unwrap();
    validate_ingress(&token, &named("example.com/cap/daemon")).unwrap();
    for bad in ["daemon", "example.com", "/cap/daemon", "Example .com/cap"] {
        is_security_error(&validate_ingress(&token, &named(bad)).unwrap_err(), "capability");
    }
}

#[test]
fn refuses_to_start_an_unauthenticated_daemon_with_a_second_listener() {
    run(async {
        let error = refused(DaemonOptions {
            tailnet_ingress: ingress("/nowhere/ingress.sock"),
            ..DaemonOptions::new(sources(), loopback())
        });
        is_security_error(&error.await, "token authentication");
        let error = refused(DaemonOptions {
            proxy_socket: proxy("/nowhere/proxy.sock"),
            ..DaemonOptions::new(sources(), loopback())
        });
        is_security_error(&error.await, "proxy socket listener needs token authentication");
    });
}

#[test]
fn takes_the_ingress_or_the_proxy_socket_but_not_both() {
    run(async {
        let error = refused(DaemonOptions {
            tailnet_ingress: ingress("/nowhere/ingress.sock"),
            proxy_socket: proxy("/nowhere/proxy.sock"),
            ..DaemonOptions::new(sources(), TokenAuth::new().options())
        });
        is_security_error(&error.await, "give one of them");
    });
}

#[cfg(not(target_os = "linux"))]
#[test]
fn is_for_linux_hosts_only() {
    use orrery_server::tailnet_ingress::{IngressSocketChecks, prepare_ingress_socket};
    run(async {
        let error = prepare_ingress_socket("/tmp/s.sock", IngressSocketChecks::default());
        is_security_error(&error.await.unwrap_err(), "Linux");
    });
}

#[cfg(target_os = "linux")]
mod linux {
    use std::fs;
    use std::os::unix::fs::{FileTypeExt, PermissionsExt, symlink};
    use std::path::Path;
    use std::time::Duration;

    use http::{Method, StatusCode};
    use orrery_auth::link_proof::link_proof_nonce;
    use orrery_auth::principal::PresetName;
    use orrery_base::{NodeError, Result, json};
    use orrery_js::json::stringify;
    use orrery_model::features::only_features;
    use orrery_protocol::generated::remotes::{LINK_PROOF_CREDENTIAL_HEADER, LINK_PROOF_NONCE_HEADER, LINK_PROOF_PATH};
    use orrery_server::DaemonHandle;
    use orrery_server::tailnet_ingress::{IngressSocketChecks, prepare_ingress_socket};
    use pretty_assertions::assert_eq;
    use tempfile::TempDir;
    use tokio::net::{TcpListener, TcpStream, UnixListener, UnixStream};

    use super::*;
    use crate::support::{fetch, fetch_over, hello};

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn private_dir() -> TempDir {
        let dir = tempfile::Builder::new().prefix("orrery-ingress-").tempdir().unwrap();
        chmod(dir.path(), 0o700);
        dir
    }

    fn text(path: &Path) -> String {
        path.to_str().unwrap().to_owned()
    }

    fn uid() -> u32 {
        orrery_sys::process::getuid().unwrap()
    }

    async fn prepare(path: &Path) -> Result<String> {
        prepare_ingress_socket(&text(path), IngressSocketChecks::default()).await
    }

    #[track_caller]
    fn refuses(answer: Result<String>, says: &str) {
        is_security_error(&answer.unwrap_err(), says);
    }

    #[test]
    fn needs_an_absolute_short_path() {
        run(async {
            let dir = private_dir();
            refuses(prepare(Path::new("relative.sock")).await, "absolute");
            let long = dir.path().join("x".repeat(120) + ".sock");
            refuses(prepare(&long).await, "longer");
        });
    }

    #[test]
    fn refuses_a_directory_that_is_missing_shared_a_symlink_or_another_users() {
        run(async {
            let dir = private_dir();
            let at = |name: &str| dir.path().join(name);
            refuses(prepare(&at("missing/s.sock")).await, "existing directory");
            fs::create_dir(at("shared")).unwrap();
            chmod(&at("shared"), 0o755);
            refuses(prepare(&at("shared/s.sock")).await, "private");
            fs::create_dir(at("real")).unwrap();
            chmod(&at("real"), 0o700);
            symlink(at("real"), at("link")).unwrap();
            refuses(prepare(&at("link/s.sock")).await, "existing directory");
            let another = IngressSocketChecks {
                uid: Some(uid() + 1),
                ..IngressSocketChecks::default()
            };
            let path = text(&at("real/s.sock"));
            refuses(prepare_ingress_socket(&path, another).await, "owned");
            assert_eq!(prepare(&at("real/s.sock")).await.unwrap(), path);
        });
    }

    #[test]
    fn refuses_a_private_directory_under_a_directory_others_can_write() {
        run(async {
            let dir = private_dir();
            let open = dir.path().join("open");
            fs::create_dir(&open).unwrap();
            chmod(&open, 0o777);
            let inner = open.join("inner");
            fs::create_dir(&inner).unwrap();
            chmod(&inner, 0o700);
            refuses(prepare(&inner.join("s.sock")).await, "writable by other users");
        });
    }

    #[test]
    fn never_replaces_a_file_a_symlink_or_a_live_socket() {
        run(async {
            let dir = private_dir();
            let file = dir.path().join("file.sock");
            fs::write(&file, "").unwrap();
            refuses(prepare(&file).await, "not a socket");
            let link = dir.path().join("link.sock");
            symlink(&file, &link).unwrap();
            refuses(prepare(&link).await, "not a socket");
            assert!(fs::symlink_metadata(&file).unwrap().is_file());

            let path = dir.path().join("live.sock");
            let live = UnixListener::bind(&path).unwrap();
            refuses(prepare(&path).await, "in use");
            drop(live);
        });
    }

    /// A daemon killed outright leaves its socket file behind.
    #[test]
    fn replaces_a_dead_socket_of_the_daemons_own_user() {
        run(async {
            let dir = private_dir();
            let path = dir.path().join("stale.sock");
            // Dropping a listener closes it and leaves its file, as a killed process does.
            drop(std::os::unix::net::UnixListener::bind(&path).unwrap());
            assert!(fs::symlink_metadata(&path).unwrap().file_type().is_socket());
            assert_eq!(prepare(&path).await.unwrap(), text(&path));
            assert!(!path.exists());
        });
    }

    #[test]
    fn names_the_proxy_socket_in_a_refusal_of_its_directory() {
        run(async {
            let dir = private_dir();
            chmod(dir.path(), 0o750);
            let checks = IngressSocketChecks {
                label: Some("proxy socket"),
                ..IngressSocketChecks::default()
            };
            let path = text(&dir.path().join("proxy.sock"));
            let error = prepare_ingress_socket(&path, checks).await.unwrap_err();
            is_security_error(&error, "proxy socket directory '");
            is_security_error(&error, "must be private (mode 0700)");

            let error = refused(DaemonOptions {
                proxy_socket: proxy(&path),
                ..DaemonOptions::new(sources(), TokenAuth::new().options())
            });
            is_security_error(&error.await, "must be private (mode 0700)");
            assert!(!Path::new(&path).exists());
        });
    }

    struct Started {
        dir: TempDir,
        auth: TokenAuth,
        daemon: DaemonHandle,
        bearer: String,
    }

    /// A daemon with a second listener, and a client's token.
    async fn started(options: impl FnOnce(&Path) -> DaemonOptions, auth: TokenAuth, dir: TempDir) -> Started {
        let token = auth.token("phone", PresetName::Client).await;
        let daemon = start_daemon(options(dir.path())).await.unwrap();
        Started {
            dir,
            auth,
            daemon,
            bearer: format!("Bearer {token}"),
        }
    }

    async fn with_ingress(app_capability: Option<&str>) -> Started {
        let (auth, dir) = (TokenAuth::new(), private_dir());
        let options = DaemonOptions::new(sources(), auth.options());
        let app_capability = app_capability.map(str::to_owned);
        let options = |dir: &Path| DaemonOptions {
            tailnet_ingress: Some(TailnetIngressOptions {
                socket_path: text(&dir.join("ingress.sock")),
                app_capability,
            }),
            ..options
        };
        started(options, auth, dir).await
    }

    impl Started {
        /// The status of a `hello` sent over the socket with these headers.
        async fn over_socket(&self, headers: &[(&str, &str)]) -> StatusCode {
            let stream = UnixStream::connect(self.daemon.ingress_socket.as_ref().unwrap())
                .await
                .unwrap();
            // As Node's client does for a socket path, unless the test names a host.
            let mut all = headers.to_vec();
            if !headers.iter().any(|(name, _)| *name == "host") {
                all.push(("host", "localhost"));
            }
            fetch_over(stream, Method::POST, "/rpc", &all, &stringify(&hello(1)))
                .await
                .status
        }

        fn last(&self) -> (Option<String>, Option<String>) {
            self.auth.last()
        }
    }

    fn reason(text: &str) -> Option<String> {
        Some(text.to_owned())
    }

    #[test]
    fn listens_on_a_0600_socket_beside_the_unchanged_loopback_listener_and_removes_it_on_close() {
        run(async {
            let started = with_ingress(None).await;
            let socket = started.dir.path().join("ingress.sock");
            assert_eq!(started.daemon.ingress_socket, Some(text(&socket)));
            let mode = fs::symlink_metadata(&socket).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let headers = [("authorization", started.bearer.as_str())];
            let body = stringify(&hello(1));
            let loopback = fetch(&started.daemon, Method::POST, "/rpc", &headers, &body).await;
            assert_eq!(loopback.status, 200);
            started.daemon.close().await.unwrap();
            assert!(!socket.exists());
        });
    }

    #[test]
    fn needs_https_and_a_credential_ignores_host_and_records_the_tailnet_client() {
        run(async {
            let started = with_ingress(None).await;
            let bearer = ("authorization", started.bearer.as_str());
            let https = ("x-forwarded-proto", "https");
            assert_eq!(started.over_socket(&[bearer]).await, 403);
            assert_eq!(started.last().0, reason("ingress-not-https"));
            assert_eq!(started.over_socket(&[bearer, ("x-forwarded-proto", "http")]).await, 403);
            assert_eq!(started.over_socket(&[bearer, https]).await, 200);
            let host = ("host", "box.tail1234.ts.net");
            assert_eq!(started.over_socket(&[bearer, https, host]).await, 200);
            let client = ("x-forwarded-for", "100.64.0.7");
            assert_eq!(started.over_socket(&[https, client]).await, 401);
            assert_eq!(started.last(), (reason("missing"), reason("100.64.0.7")));
            let unknown = ("authorization", "Bearer orca1.nope.nope");
            assert_eq!(started.over_socket(&[unknown, https]).await, 401);
        });
    }

    #[test]
    fn refuses_funnel_requests_and_disallowed_origins() {
        run(async {
            let started = with_ingress(None).await;
            let ok = [
                ("authorization", started.bearer.as_str()),
                ("x-forwarded-proto", "https"),
            ];
            let funnel = ("tailscale-funnel-request", "?1");
            assert_eq!(started.over_socket(&[ok[0], ok[1], funnel]).await, 403);
            assert_eq!(started.last().0, reason("ingress-funnel"));
            let origin = ("origin", "https://evil.example");
            assert_eq!(started.over_socket(&[ok[0], ok[1], origin]).await, 403);
        });
    }

    #[test]
    fn requires_the_configured_app_capability_when_one_is_set() {
        run(async {
            let started = with_ingress(Some("example.com/cap/daemon")).await;
            let bearer = ("authorization", started.bearer.as_str());
            let https = ("x-forwarded-proto", "https");
            assert_eq!(started.over_socket(&[bearer, https]).await, 403);
            assert_eq!(started.last().0, reason("ingress-app-capability"));
            for capabilities in ["{}", r#"{"example.com/cap/other":[{}]}"#, "not json"] {
                let capabilities = ("tailscale-app-capabilities", capabilities);
                assert_eq!(started.over_socket(&[bearer, https, capabilities]).await, 403);
            }
            let granted = ("tailscale-app-capabilities", r#"{"example.com/cap/daemon":[{}]}"#);
            assert_eq!(started.over_socket(&[bearer, https, granted]).await, 200);
            // The capability never stands in for the credential.
            assert_eq!(started.over_socket(&[https, granted]).await, 401);
        });
    }

    #[test]
    fn leaves_no_listener_behind_when_a_step_after_binding_the_socket_fails() {
        run(async {
            let dir = private_dir();
            let free = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let port = free.local_addr().unwrap().port();
            drop(free);
            let socket_path = text(&dir.path().join("ingress.sock"));
            let failing = socket_path.clone();
            let guard = orrery_sys::fs::faults::on(move |call| {
                (call.syscall == "chmod" && call.path == failing).then(|| NodeError::of("EPERM", "chmod"))
            });
            let error = refused(DaemonOptions {
                port,
                tailnet_ingress: ingress(&socket_path),
                ..DaemonOptions::new(sources(), TokenAuth::new().options())
            });
            let error = error.await;
            drop(guard);
            assert!(error.message().contains("EPERM"), "{}", error.message());
            assert!(UnixStream::connect(&socket_path).await.is_err());
            assert!(!Path::new(&socket_path).exists());
            assert!(TcpStream::connect(("127.0.0.1", port)).await.is_err());
        });
    }

    #[test]
    fn does_not_start_when_the_socket_path_is_taken_by_something_else() {
        run(async {
            let dir = private_dir();
            let path = dir.path().join("ingress.sock");
            fs::write(&path, "").unwrap();
            let error = refused(DaemonOptions {
                tailnet_ingress: ingress(&text(&path)),
                ..DaemonOptions::new(sources(), TokenAuth::new().options())
            });
            is_security_error(&error.await, "not a socket");
        });
    }

    #[test]
    fn serves_a_sidecars_https_requests_with_a_credential_and_nothing_else() {
        run(async {
            let (auth, dir) = (TokenAuth::new(), private_dir());
            let options = DaemonOptions::new(sources(), auth.options());
            let options = |dir: &Path| DaemonOptions {
                proxy_socket: proxy(&text(&dir.join("proxy.sock"))),
                ..options
            };
            let started = started(options, auth, dir).await;
            let socket = started.dir.path().join("proxy.sock");
            assert_eq!(started.daemon.ingress_socket, Some(text(&socket)));
            let mode = fs::symlink_metadata(&socket).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
            let bearer = ("authorization", started.bearer.as_str());
            // Caddy forwards the client's Host and sets X-Forwarded-Proto and X-Forwarded-For.
            let https = ("x-forwarded-proto", "https");
            let client = ("x-forwarded-for", "192.0.2.10");
            let host = ("host", "orrery.example.test");
            assert_eq!(started.over_socket(&[bearer, https, client, host]).await, 200);
            let http = ("x-forwarded-proto", "http");
            assert_eq!(started.over_socket(&[bearer, http, client, host]).await, 403);
            assert_eq!(started.last().0, reason("ingress-not-https"));
            assert_eq!(started.over_socket(&[https, client, host]).await, 401);
            assert_eq!(started.last(), (reason("missing"), reason("192.0.2.10")));
            let funnel = ("tailscale-funnel-request", "?1");
            assert_eq!(started.over_socket(&[bearer, https, client, host, funnel]).await, 403);
            assert_eq!(started.last().0, reason("ingress-funnel"));
            // No app capability gate: a header a non-Tailscale proxy passes through is not trusted or needed.
            let capabilities = ("tailscale-app-capabilities", "{}");
            assert_eq!(
                started.over_socket(&[bearer, https, client, host, capabilities]).await,
                200
            );
            started.daemon.close().await.unwrap();
            assert!(!socket.exists());
        });
    }

    #[test]
    fn does_not_replace_a_socket_that_does_not_answer_in_time() {
        run(async {
            let dir = private_dir();
            let path = dir.path().join("slow.sock");
            let _live = UnixListener::bind(&path).unwrap();
            let checks = IngressSocketChecks {
                probe_deadline: Some(Duration::ZERO),
                ..IngressSocketChecks::default()
            };
            let answer = prepare_ingress_socket(&text(&path), checks).await;
            // The connection may win even so, and then the socket is in use. Neither replaces it.
            assert!(answer.is_err());
            assert!(path.exists());
        });
    }

    /// `link-proof-2011.test.ts`: the workspace proof is the TCP listener's alone.
    #[test]
    fn does_not_answer_the_workspace_proof_while_the_tcp_listener_beside_it_does() {
        run(async {
            let _flag = only_features(&["daemon-dashboard"]);
            let (auth, dir) = (TokenAuth::new(), private_dir());
            let options = DaemonOptions::new(sources(), auth.options());
            let options = |dir: &Path| DaemonOptions {
                workspace_id: Some("11111111-1111-4111-8111-111111111111".to_owned()),
                tailnet_ingress: ingress(&text(&dir.join("ingress.sock"))),
                ..options
            };
            let started = started(options, auth, dir).await;
            let nonce = link_proof_nonce().unwrap();
            let headers = [
                (LINK_PROOF_CREDENTIAL_HEADER, "AAAAAAAAAAAA"),
                (LINK_PROOF_NONCE_HEADER, nonce.as_str()),
            ];
            let answered = fetch(&started.daemon, Method::POST, LINK_PROOF_PATH, &headers, "").await;
            assert_eq!(answered.status, 200);
            let mut relayed = headers.to_vec();
            relayed.extend([("x-forwarded-proto", "https"), ("host", "localhost")]);
            let stream = UnixStream::connect(started.daemon.ingress_socket.as_ref().unwrap())
                .await
                .unwrap();
            let answered = fetch_over(stream, Method::POST, LINK_PROOF_PATH, &relayed, "").await;
            assert_eq!(answered.status, 404);
            assert_eq!(answered.json()["error"]["message"], json!("not found"));
            started.daemon.close().await.unwrap();
        });
    }
}
