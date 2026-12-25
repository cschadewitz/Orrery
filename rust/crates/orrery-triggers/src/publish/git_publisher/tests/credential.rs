//! packages/engine/test/feedback-git-credential-1852.test.ts: the publish token reaches git only
//! through the one-shot credential helper, on a pipe of the one git process that contacts the remote,
//! read at the push once every check before it passed, and never in argv, the environment, a URL, git
//! config on disk, the outbox or git's returned output.
//!
//! A real git talks to a local smart-HTTP stand-in (`git http-backend` behind a Basic-auth check) that
//! serves the fixture's bare remote. The publisher only accepts an `https:` remote; the runner below
//! reaches that one as plain `http:` on loopback, and changes nothing else.

use std::cell::RefCell;
use std::convert::Infallible;
use std::process::Stdio;

use bytes::Bytes;
use http_body_util::{BodyExt as _, Full};
use hyper::body::Incoming;
use hyper::{Request, Response, StatusCode};
use hyper_util::rt::TokioIo;
use pretty_assertions::assert_eq;
use tokio::net::TcpListener;

use super::*;

const TOKEN: &str = "ghp_publishTokenCanary0123456789";
const REPO_PATH: &str = "/acme/widgets.git";

fn encoded() -> String {
    buffer::to_base64(format!("x-access-token:{TOKEN}").as_bytes())
}

fn basic() -> Option<String> {
    Some(format!("Basic {}", encoded()))
}

#[derive(Clone, Debug)]
struct Seen {
    service: String,
    authorization: Option<String>,
}

type Answer = Response<Full<Bytes>>;

fn empty(status: StatusCode) -> Answer {
    let mut answer = Answer::default();
    *answer.status_mut() = status;
    answer
}

/// `git http-backend` for the fixture's remote, at `REPO_PATH`, behind Basic auth for exactly `TOKEN`.
async fn answer(f: &PublishFixture, seen: &RefCell<Vec<Seen>>, request: Request<Incoming>) -> Answer {
    let (parts, body) = request.into_parts();
    let (path, query) = (parts.uri.path(), parts.uri.query().unwrap_or_default());
    let asked = query.strip_prefix("service=").or(path.rsplit('/').next());
    let header = |name: &str| {
        let value = parts.headers.get(name).and_then(|value| value.to_str().ok());
        value.map(str::to_owned)
    };
    let authorization = header("authorization");
    seen.borrow_mut().push(Seen {
        service: asked.unwrap_or_default().to_owned(),
        authorization: authorization.clone(),
    });
    let Some(rest) = path.strip_prefix(REPO_PATH).filter(|rest| rest.starts_with('/')) else {
        return empty(StatusCode::NOT_FOUND);
    };
    if authorization != basic() {
        let mut refused = empty(StatusCode::UNAUTHORIZED);
        let challenge = "Basic realm=\"stand-in\"".parse().unwrap();
        refused.headers_mut().insert("www-authenticate", challenge);
        return refused;
    }
    let body = body.collect().await.unwrap().to_bytes();
    let mut cgi = tokio::process::Command::new("git")
        .arg("http-backend")
        .env_clear()
        .envs(&f.remote.env)
        .env("GIT_PROJECT_ROOT", f.remote.dir.parent().unwrap())
        .env("GIT_HTTP_EXPORT_ALL", "1")
        .env("PATH_INFO", format!("/remote.git{rest}"))
        .env("QUERY_STRING", query)
        .env("REQUEST_METHOD", parts.method.as_str())
        .env("CONTENT_TYPE", header("content-type").unwrap_or_default())
        .env("HTTP_CONTENT_ENCODING", header("content-encoding").unwrap_or_default())
        .env("REMOTE_USER", "x-access-token")
        .env("REMOTE_ADDR", "127.0.0.1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = cgi.stdin.take().unwrap();
    let feed = async move { stdin.write_all(&body).await };
    let (_, output) = tokio::join!(feed, cgi.wait_with_output());
    let output = output.unwrap().stdout;
    let end = output.windows(4).position(|four| four == b"\r\n\r\n").unwrap_or(0);
    let content = output.get(end + 4..).unwrap_or_default();
    let mut answer = Answer::new(Bytes::copy_from_slice(content).into());
    for line in String::from_utf8_lossy(&output[..end]).lines() {
        let (name, value) = line.split_once(": ").unwrap();
        if name == "Status" {
            *answer.status_mut() = value.split(' ').next().unwrap().parse().unwrap();
        } else {
            let name = hyper::header::HeaderName::from_bytes(name.as_bytes()).unwrap();
            answer.headers_mut().insert(name, value.parse().unwrap());
        }
    }
    answer
}

struct Http {
    world: World,
    https: String,
    seen: Rc<RefCell<Vec<Seen>>>,
    calls: Rc<RefCell<Vec<GitInvocation>>>,
    /// The publisher lease, as the caller's guard sees it.
    leased: Rc<Cell<bool>>,
    asked: Rc<RefCell<Vec<String>>>,
}

impl Http {
    async fn start() -> Self {
        let leased = Rc::new(Cell::new(true));
        let lost = || OrreryError::new(ErrorCode::RevisionStale, "the lease was lost");
        let mut world = World::with(memory_outbox(), Some(guarded(&leased, lost)));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Rc::<RefCell<Vec<Seen>>>::default();
        let (f, log) = (world.f.clone(), seen.clone());
        tokio::task::spawn_local(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let (f, log) = (f.clone(), log.clone());
                let service = hyper::service::service_fn(move |request| {
                    let (f, log) = (f.clone(), log.clone());
                    async move { Ok::<_, Infallible>(answer(&f, &log, request).await) }
                });
                let connection = hyper::server::conn::http1::Builder::new();
                tokio::task::spawn_local(connection.serve_connection(TokioIo::new(stream), service));
            }
        });
        let https = format!("https://127.0.0.1:{port}{REPO_PATH}");
        let calls = Rc::<RefCell<Vec<GitInvocation>>>::default();
        let (recorded, network) = (calls.clone(), https.clone());
        // The one substitution: this `https:` remote is reached as `http:` on loopback.
        world.publisher.o.git = Rc::new(move |mut call| {
            recorded.borrow_mut().push(call.clone());
            for (name, value) in &mut call.env {
                if *value == network {
                    *value = value.replacen("https:", "http:", 1);
                } else if name == "ORRERY_PUBLISH_PROTOCOL" {
                    *value = "http".to_owned();
                }
            }
            spawn_git()(call)
        });
        Http {
            world,
            https,
            seen,
            calls,
            leased,
            asked: Rc::default(),
        }
    }

    /// The network remote under the authority `now` makes, with `credential` as the token's reader.
    fn target_under(
        &self,
        now: impl Fn(FeedbackPushAuthority) -> Option<FeedbackPushAuthority> + 'static,
        credential: impl Fn() -> Result<Option<String>> + 'static,
    ) -> GitPushTarget {
        let asked = self.asked.clone();
        GitPushTarget {
            credential: Some(Rc::new(move |url| {
                asked.borrow_mut().push(url);
                let answer = credential();
                Box::pin(async move { answer })
            })),
            ..push_target(&self.https, &self.world.f.objects_dir, now)
        }
    }

    fn target(&self) -> GitPushTarget {
        self.target_under(Some, || Ok(Some(TOKEN.to_owned())))
    }

    async fn publish(&self, id: &str, target: &GitPushTarget) -> PublishResult {
        let intent = push_intent(&self.world.f.head, &self.world.f.candidate, id);
        self.world.publisher.publish(&intent, target).await.unwrap()
    }

    /// The subcommands of the git processes that got the token.
    fn given(&self) -> Vec<String> {
        let calls = self.calls.borrow();
        let given = calls.iter().filter(|call| call.credential.is_some());
        given.map(|call| call.args[0].clone()).collect()
    }

    fn pushes(&self) -> usize {
        let calls = self.calls.borrow();
        calls.iter().filter(|call| call.args[0] == "push").count()
    }

    /// The `Authorization` of every request for one service.
    fn requests(&self, service: &str) -> Vec<Option<String>> {
        let seen = self.seen.borrow();
        let of_service = seen.iter().filter(|request| request.service == service);
        of_service.map(|request| request.authorization.clone()).collect()
    }

    /// Nothing of the token is anywhere a git process could show it but the helper's pipe.
    fn assert_no_leak(&self) {
        for call in self.calls.borrow().iter() {
            let visible = format!("{:?} {:?} {:?} {}", call.args, call.env, call.input, call.cwd);
            assert!(!visible.contains(TOKEN) && !visible.contains(&encoded()));
        }
    }

    async fn stored(&self) -> String {
        format!("{:?}", self.world.outbox.list(OUTBOX).await.unwrap())
    }

    /// Nothing was asked of the remote, no git had the token, and the branch is where it was.
    fn assert_untouched(&self) {
        assert_eq!(self.seen.borrow().len(), 0);
        assert_eq!(self.given(), Vec::<String>::new());
        assert_eq!(self.world.f.feature().as_ref(), Some(&self.world.f.head));
    }
}

#[tokio::test(flavor = "local")]
async fn pushes_over_http_one_read_at_the_push_sent_only_after_the_remote_asks() {
    let http = Http::start().await;
    let candidate = &http.world.f.candidate;
    let result = http.publish("push-1", &http.target()).await;
    assert_eq!(&pushed(&result), candidate);
    assert_eq!(http.world.f.feature().as_ref(), Some(candidate));
    // Read once, for the authority's own remote.
    assert_eq!(*http.asked.borrow(), std::slice::from_ref(&http.https));
    // Only the process that contacts the remote has it, on its pipe, never on argv or in env.
    assert_eq!(http.given(), ["push"]);
    http.assert_no_leak();
    // The remote saw it only as the answer to its challenge, and only for this repository.
    let pushes = http.requests("git-receive-pack");
    assert_eq!(pushes[0], None);
    assert!(pushes.contains(&basic()));
    let known = |request: &Seen| request.authorization.is_none() || request.authorization == basic();
    assert!(http.seen.borrow().iter().all(known));
    // Nothing on disk: the outbox and the scratch repository (removed).
    assert!(!http.stored().await.contains(TOKEN));
    assert_eq!(std::fs::read_dir(http.world.scratch.path()).unwrap().count(), 0);
}

#[tokio::test(flavor = "local")]
async fn a_push_held_before_it_opens_no_secret() {
    let http = Http::start().await;
    let f = &http.world.f;
    let publisher = &http.world.publisher;
    // Not a descendant of the expected head.
    let stray = push_intent(&f.head, &f.commit(&f.remote.seed, "stray.txt"), "push-stray");
    let result = publisher.publish(&stray, &http.target()).await.unwrap();
    assert_eq!(verdict(&result), (EffectState::Held, Some(Reason::CandidateMismatch)));
    // The authority read again at the push refuses it.
    let refusing = GitPushTarget {
        authority: push_target(&http.https, &f.objects_dir, from_the_second_read(DISABLED)).authority,
        ..http.target()
    };
    let result = http.publish("push-refused", &refusing).await;
    assert_eq!(verdict(&result), (EffectState::Held, Some(Reason::BindingDisabled)));
    // A gate's hold.
    let gated = push_intent(&f.head, &f.candidate, "push-gated");
    publisher.hold(&gated, Reason::VerifyProvisional).await.unwrap();
    assert_eq!(http.asked.borrow().len(), 0);
    http.assert_untouched();
}

#[tokio::test(flavor = "local")]
async fn holds_with_publisher_secret_unavailable_for_no_token_a_failing_read_or_one_git_cannot_be_handed() {
    let http = Http::start().await;
    let resolvers: [fn() -> Result<Option<String>>; 4] = [
        || Ok(None),
        || Err(OrreryError::plain(format!("refused {TOKEN}"))),
        || Ok(Some(String::new())),
        || Ok(Some(format!("{TOKEN}\nprotocol=https"))),
    ];
    for (i, credential) in resolvers.into_iter().enumerate() {
        let target = http.target_under(Some, credential);
        let result = http.publish(&format!("push-{i}"), &target).await;
        let held = (EffectState::Held, Some(Reason::PublisherSecretUnavailable));
        assert_eq!(verdict(&result), held);
    }
    http.assert_untouched();
    assert!(!http.stored().await.contains(TOKEN));
}

#[tokio::test(flavor = "local")]
async fn reads_an_open_pushs_remote_with_the_token_and_sends_it_again_only_when_the_caller_allows() {
    let http = Http::start().await;
    let (world, target) = (&http.world, http.target());
    world.recorded().await;
    // Provisional evidence: read, never sent again.
    let provisional = Some(Reason::VerifyProvisional);
    let read = world.publisher.reconcile(&world.f.intent, &target, provisional).await;
    let read = read.unwrap();
    assert_eq!((read.state, read.blocked), (EffectState::Pending, provisional));
    assert!(http.requests("git-upload-pack").contains(&basic()));
    assert_eq!(http.requests("git-receive-pack").len(), 0);
    assert_eq!(http.given(), ["ls-remote"]);
    // No token to read with: read without one, which this remote refuses, so the outcome is unknown
    // (`uncertain`, still open), and nothing is sent.
    let none = http.target_under(Some, || Ok(None));
    let unknown = (EffectState::Uncertain, Some(Reason::EffectUncertain));
    assert_eq!(verdict(&world.reconcile(&none).await), unknown);
    assert_eq!(http.requests("git-receive-pack").len(), 0);
    // Allowed: read, then pushed with a token read again at the push.
    assert_eq!(pushed(&world.reconcile(&target).await), world.f.candidate);
    assert_eq!(world.f.feature().as_ref(), Some(&world.f.candidate));
    http.assert_no_leak();
}

// ------------------------------------ the authority and lease are checked again after the token is read

#[tokio::test(flavor = "local")]
async fn holds_a_new_push_when_the_binding_its_ref_or_its_remote_changed_while_the_token_was_read() {
    let http = Http::start().await;
    let changes: [(Change, Reason); 4] = [
        (OTHER_REVISION, Reason::BindingNotCurrent),
        (RENAMED, Reason::ProtectedRef),
        (DISABLED, Reason::BindingDisabled),
        (OTHER_REMOTE, Reason::RepositoryMismatch),
    ];
    for (i, (change, reason)) in changes.into_iter().enumerate() {
        let read = Rc::new(Cell::new(false));
        let reading = read.clone();
        let target = http.target_under(
            move |now| Some(if read.get() { change(now) } else { now }),
            // The update lands while the secret is being read.
            move || {
                reading.set(true);
                Ok(Some(TOKEN.to_owned()))
            },
        );
        let result = http.publish(&format!("push-{i}"), &target).await;
        assert_eq!(verdict(&result), (EffectState::Held, Some(reason)));
    }
    assert_eq!(http.pushes(), 0);
    http.assert_untouched();
}

#[tokio::test(flavor = "local")]
async fn sends_nothing_when_the_lease_is_lost_while_the_token_was_read() {
    let http = Http::start().await;
    let leased = http.leased.clone();
    let lose = http.target_under(Some, move || {
        leased.set(false);
        Ok(Some(TOKEN.to_owned()))
    });
    let error = http.world.publish(&lose).await.unwrap_err();
    assert!(error.is(ErrorCode::RevisionStale), "{error}");
    assert_eq!(http.pushes(), 0);
    http.assert_untouched();
    // Recorded before the push and never sent: open, for the next holder to read.
    assert_eq!(http.world.states().await, [EffectState::Pending]);
}

#[tokio::test(flavor = "local")]
async fn leaves_an_open_push_open_unsent_when_the_binding_changed_while_the_token_for_its_resend_was_read() {
    let http = Http::start().await;
    http.world.recorded().await;
    let reads = Rc::new(Cell::new(0));
    let (reading, changed) = (reads.clone(), reads.clone());
    let target = http.target_under(
        // The first read is for reading the remote; the second, for the resend.
        move |now| Some(if changed.get() < 2 { now } else { OTHER_REVISION(now) }),
        move || {
            reading.set(reading.get() + 1);
            Ok(Some(TOKEN.to_owned()))
        },
    );
    let result = http.world.reconcile(&target).await;
    let open = (EffectState::Pending, Some(Reason::BindingNotCurrent));
    assert_eq!((result.state, result.blocked), open);
    assert_eq!((reads.get(), http.pushes()), (2, 0));
    assert_eq!(http.requests("git-receive-pack").len(), 0);
    assert_eq!(http.world.f.feature().as_ref(), Some(&http.world.f.head));
}

// ------------------------------------ the one-shot credential helper

async fn ask(action: &str, request: &str, credential: Option<&str>) -> GitResult {
    let cwd = tempfile::tempdir().unwrap();
    spawn_git()(GitInvocation {
        args: vec!["credential".to_owned(), action.to_owned()],
        cwd: cwd.path().to_str().unwrap().to_owned(),
        env: credential_env(&publisher_git_env(Some(HTTPS)).unwrap(), HTTPS).unwrap(),
        timeout_ms: 30_000,
        max_output_bytes: None,
        input: Some(format!("{request}\n\n")),
        credential: credential.map(str::to_owned),
    })
    .await
}

const EXACT: &str = "protocol=https\nhost=github.test\npath=acme/widgets.git";

#[tokio::test(flavor = "local")]
async fn the_helper_answers_a_get_for_exactly_the_remote_and_gits_output_is_scrubbed() {
    let answered = ask("fill", EXACT, Some(TOKEN)).await;
    assert_eq!(answered.code, Some(0));
    let line = "username=x-access-token\npassword=[redacted]\n";
    assert!(answered.stdout.contains(line), "{}", answered.stdout);
    assert!(!answered.stdout.contains(TOKEN) && !answered.stderr.contains(TOKEN));
    assert_eq!(answered.raw, answered.stdout.as_bytes());
}

#[tokio::test(flavor = "local")]
async fn the_helper_answers_nothing_for_another_host_path_or_protocol_or_with_no_token_on_its_pipe() {
    for request in [
        "protocol=https\nhost=evil.test\npath=acme/widgets.git",
        "protocol=https\nhost=github.test\npath=acme/other.git",
        "protocol=http\nhost=github.test\npath=acme/widgets.git",
        "protocol=https\nhost=github.test",
    ] {
        let refused = ask("fill", request, Some(TOKEN)).await;
        assert_ne!(refused.code, Some(0), "{request}");
        assert!(!refused.stdout.contains("password="));
    }
    assert!(!ask("fill", EXACT, None).await.stdout.contains("password="));
}

#[tokio::test(flavor = "local")]
async fn the_helper_keeps_nothing_and_the_config_names_only_it() {
    for action in ["approve", "reject"] {
        let given = format!("{EXACT}\nusername=x\npassword={TOKEN}");
        assert_eq!(ask(action, &given, Some(TOKEN)).await.code, Some(0));
    }
    let env = credential_env(&publisher_git_env(Some(HTTPS)).unwrap(), HTTPS).unwrap();
    let configured = config(&env);
    let helpers = configured.iter().filter(|(key, _)| *key == "credential.helper");
    // Reset first (no stored helper is consulted), then the inline helper alone.
    let helpers: Vec<_> = helpers.map(|(_, value)| *value).collect();
    assert_eq!(helpers, ["", CREDENTIAL_HELPER]);
    assert!(CREDENTIAL_HELPER.starts_with("!f()"));
    let named = ["PROTOCOL", "HOST", "PATH"].map(|name| env[&format!("ORRERY_PUBLISH_{name}")].as_str());
    assert_eq!(named, ["https", "github.test", "acme/widgets.git"]);
    let ported = credential_env(&env, "https://github.test:8443/a%20b/").unwrap();
    let named = ["HOST", "PATH"].map(|name| ported[&format!("ORRERY_PUBLISH_{name}")].as_str());
    assert_eq!(named, ["github.test:8443", "a b"]);
}
