//! The git publisher of feedback-triggered workflows (#1852, experimental flag `feedback-triggers`;
//! design section 9.4): pushes a tested candidate commit to a pull request's own branch, once,
//! through the effect outbox.
//!
//! - **Intent before effect.** The push intent is synced to the outbox before git runs. A replayed
//!   intent that is already settled returns its outcome and runs nothing.
//! - **Exact lease, never forced.** `git push --force-with-lease -- origin`, pushing the candidate
//!   to the branch, with the scratch repository's remote-tracking ref for the branch set to exactly
//!   `expected_head`: the remote moves the ref only while it still names `expected_head`, a
//!   compare-and-swap at the write boundary. The lease is git's only way to name an exact expected
//!   value, and it would also allow a non-fast-forward, so the push runs only when `expected_head`
//!   is an ancestor of `candidate`; anything else is `held` (`candidate-mismatch`) and nothing is
//!   sent. No `+` refspec, no `--force`, one branch ref.
//! - **No caller value on argv.** The intent's object ids are written to fixed refs of the scratch
//!   repository through `update-ref --stdin`; the remote's URL and the push and fetch refspecs are
//!   in the child's config. Every git argument is a constant.
//! - **The token only through a one-shot credential helper.** Every process gets a fixed, small
//!   environment: no system or global config, no stored credential helper, no askpass, no hooks, no
//!   fsmonitor, no prompts, no redirects. The token is read from the caller's resolver only for a
//!   network remote, only right before a push (after the authority and the lease were checked
//!   again, and they are checked once more after it is read) or the read of an open push, and only
//!   for that call's git processes. It reaches git on
//!   a pipe at descriptor 3 of each such process, read by an inline helper that answers only a
//!   `get` for exactly the remote's protocol, host and path and ignores `store` and `erase`: never
//!   in argv, a URL, the environment, git config on disk or the repository, and any copy in git's
//!   output is replaced before the result is returned. With none, only a `file:` remote is pushed
//!   to: a push to any other is held (`publisher-secret-unavailable`) before anything is sent, and
//!   an open one is only read, without a credential.
//! - **Own scratch repository.** Git runs in a new bare repository that borrows the source's
//!   objects through `objects/info/alternates`, so no command runs under the source repository's
//!   config (its hooks, helpers or `insteadOf` rewrites), and two publishes share no state.
//! - **Reconciled by object identity.** After a failed or unacknowledged push, and for an intent
//!   found pending or uncertain, the remote ref is read: the candidate means `success`; a commit
//!   that has the candidate as an ancestor means `success` (someone pushed on top); the expected
//!   head means not applied, so the intent is pushed again (and stays `uncertain` if that fails);
//!   anything else, a deleted branch included, is `failed` with `head-moved`, never overwritten or
//!   rebased. A read that fails leaves the effect `uncertain`.
//! - **Bound to the intent's destination, checked at the boundary.** The remote is never the
//!   caller's to name: `GitPushTarget::authority` is read from the current binding before the remote
//!   is contacted, and again immediately before each push. It must name the intent's own
//!   repository (by provider id) for any contact; for a push also the batch's binding revision and
//!   the intent's ref, with no refusal, and the same remote as the first read. A new intent that
//!   fails it is `held` and nothing is sent; an open one stays open (`blocked`), read but never
//!   retried. Right before each push the publisher lease is checked again too: the outbox fence
//!   (the intent replayed under the outbox's lock) and the caller's guard. A lease lost after that
//!   check cannot be seen by git; the exact lease on the remote ref bounds what a late push can do
//!   to the same candidate over the same head.
//!
//! Whether the push may happen at all (verify results, protected paths, the binding) is decided
//! before this runs, by the publisher gates; the authority re-reads only what can change between.

use std::rc::Rc;
use std::time::Duration;

use indexmap::IndexMap;
use orrery_base::{Clock, ErrorCode, LocalBoxFuture, OrreryError, Result, node_path};
use orrery_js::{buffer, json as js, regexp, uri};
use orrery_model::{
    FEEDBACK_EFFECT_INTENT_SCHEMA, FeedbackEffectIntent, FeedbackEffectIntentPush, FeedbackEffectOutcome,
    FeedbackEffectOutcomeKind, FeedbackEffectOutcomePush, FeedbackReasonCode,
};
use orrery_store::{EffectState, FeedbackEffectOutbox, InboxWriteOptions};
use orrery_sys::fs::{self, RmOptions};
use orrery_sys::spawn::{SpawnOptions, spawn};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};
use url::Url;

use super::{may_have_been_sent, no_intent, refused};

pub type FeedbackPushIntent = FeedbackEffectIntentPush;

/// The whole environment of a git process.
pub type GitEnv = IndexMap<String, String>;

/// One git process to run. Not `Debug`: it may hold the publish token.
#[derive(Clone)]
pub struct GitInvocation {
    pub args: Vec<String>,
    pub cwd: String,
    pub env: GitEnv,
    pub timeout_ms: u64,
    /// Stdout kept, in bytes; more is dropped and `truncated` set. Default 64 KiB.
    pub max_output_bytes: Option<usize>,
    /// Written to the child's stdin, which is otherwise closed.
    pub input: Option<String>,
    /// The publish token for this one process: written, with a newline, to a pipe at the child's
    /// descriptor 3 (`PUBLISHER_CREDENTIAL_FD`), which the credential helper in its environment
    /// reads, then closed. Never in argv or the environment. A runner replaces any copy of it in
    /// stdout and stderr.
    pub credential: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct GitResult {
    /// `None` when the process was killed or could not start.
    pub code: Option<i32>,
    pub stdout: String,
    /// Stdout as bytes, for content that is not text.
    pub raw: Vec<u8>,
    /// Stdout went past `max_output_bytes`: what was kept is a prefix.
    pub truncated: bool,
    pub stderr: String,
    pub timed_out: bool,
}

impl GitResult {
    pub fn ok(&self) -> bool {
        self.code == Some(0)
    }
}

/// Runs one git process. Injected by tests; the default, `spawn_git`, starts `git` with no shell.
pub type GitRunner = Rc<dyn Fn(GitInvocation) -> LocalBoxFuture<'static, GitResult>>;

/// Where an intent may go, as trusted composition reads it now from the current binding and the
/// pull request (never from the run). Read again at every effect boundary: before the remote is
/// contacted and immediately before each push.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackPushAuthority {
    /// The provider repository the binding names now; `remote_url` was resolved for it.
    pub repository_id: i64,
    /// The binding's revision now.
    pub binding_revision: i64,
    /// `https://…` (or `file:` for a local remote) of `repository_id`. Never carries credentials.
    pub remote_url: String,
    /// The branch ref this lane may be pushed to now: the pull request's head, eligible.
    pub r#ref: Option<String>,
    /// Why nothing may be pushed now (a disabled binding, an ineligible pull request).
    pub refusal: Option<FeedbackReasonCode>,
}

pub type PushAuthorityReader =
    Rc<dyn Fn(FeedbackPushIntent) -> LocalBoxFuture<'static, Result<Option<FeedbackPushAuthority>>>>;
pub type PublishTokenReader = Rc<dyn Fn(String) -> LocalBoxFuture<'static, Result<Option<String>>>>;

/// What a push may use. Chosen by trusted composition from the binding and the sealed batch.
#[derive(Clone)]
pub struct GitPushTarget {
    /// The object directory that holds the candidate (the run's repository's `objects`).
    pub objects_dir: String,
    /// The binding revision the intent was decided under: the sealed batch's.
    pub binding_revision: i64,
    /// The current authority for an intent, or `None` when there is none (the binding is gone).
    /// A push needs it to name the intent's repository, `binding_revision` and ref with no refusal;
    /// a remote read needs it to name the intent's repository. Anything else fails closed.
    pub authority: PushAuthorityReader,
    /// Reads the publisher token for a remote URL (the authority's remote), at the moment of use:
    /// right before a push, once its authority and lease were checked again, and before an open
    /// push's remote is read. Never asked for a `file:` remote, which needs none. None, a resolver
    /// that fails, or a value that is empty or spans lines is the same: a push is held
    /// (`publisher-secret-unavailable`) with nothing sent, and an open one is only read, without one.
    pub credential: Option<PublishTokenReader>,
}

/// The fence and guard of every outbox write: the publisher lease.
pub type EffectWriteOptions = Rc<dyn Fn() -> InboxWriteOptions>;

pub struct GitPublisherOptions {
    pub outbox: FeedbackEffectOutbox,
    pub outbox_id: String,
    /// A directory the daemon owns; each publish makes and removes its own scratch repository in it.
    pub scratch_root: String,
    pub write_options: Option<EffectWriteOptions>,
    pub clock: Rc<dyn Clock>,
    pub git: GitRunner,
    /// Per git process; past it the process is killed and its outcome is unknown.
    pub timeout_ms: u64,
}

impl GitPublisherOptions {
    /// Git itself, the system's clock, no lease and two minutes for a git process.
    pub fn new(outbox: FeedbackEffectOutbox, outbox_id: impl Into<String>, scratch_root: impl Into<String>) -> Self {
        GitPublisherOptions {
            outbox,
            outbox_id: outbox_id.into(),
            scratch_root: scratch_root.into(),
            write_options: None,
            clock: orrery_base::system_clock(),
            git: spawn_git(),
            timeout_ms: GIT_TIMEOUT_MS,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct PublishResult {
    pub state: EffectState,
    /// The settled outcome, or the `uncertain` record. Absent only while `pending`.
    pub outcome: Option<FeedbackEffectOutcome>,
    /// Set when an open effect was left open because its authority failed at the effect boundary:
    /// the remote was not read (another repository, no binding) or the push was not retried.
    pub blocked: Option<FeedbackReasonCode>,
}

impl PublishResult {
    /// An effect whose record is `outcome`.
    pub(super) fn recorded(outcome: FeedbackEffectOutcome) -> Self {
        let state = match outcome.outcome() {
            FeedbackEffectOutcomeKind::Success => EffectState::Success,
            FeedbackEffectOutcomeKind::Failed => EffectState::Failed,
            FeedbackEffectOutcomeKind::Uncertain => EffectState::Uncertain,
            FeedbackEffectOutcomeKind::Held => EffectState::Held,
        };
        PublishResult {
            state,
            outcome: Some(outcome),
            blocked: None,
        }
    }
}

/// How the remote may be contacted for one intent.
struct Contact {
    remote_url: String,
    /// Why it may only be read; `None` when it may be pushed to.
    refusal: Option<FeedbackReasonCode>,
}

/// What the current authority allows for one intent. `Err` when the remote may not be contacted.
type Access = std::result::Result<Contact, FeedbackReasonCode>;

const OUTPUT_LIMIT: usize = 64 * 1024;
/// How long one git process may take unless its caller says otherwise.
pub const GIT_TIMEOUT_MS: u64 = 120_000;
/// Remote branches listed at most (`ls-remote`), in bytes of output; more is a read that failed.
const LISTING_LIMIT: usize = 8 * 1024 * 1024;

/// `devNull` of `node:os`.
const DEV_NULL: &str = if cfg!(windows) { r"\\.\nul" } else { "/dev/null" };

fn is_object_id(value: &str) -> bool {
    regexp!("^(?:[0-9a-f]{40}|[0-9a-f]{64})$").test(value)
}

/// The scratch repository's fixed refs: what git's argv names instead of the intent's values.
pub struct PublisherRefs {
    pub candidate: &'static str,
    pub expected: &'static str,
    pub remote: &'static str,
}

pub const PUBLISHER_REFS: PublisherRefs = PublisherRefs {
    candidate: "refs/publisher/candidate",
    expected: "refs/publisher/expected",
    remote: "refs/publisher/remote",
};

/// The child's descriptor the credential helper reads the token from (`GitInvocation::credential`).
pub const PUBLISHER_CREDENTIAL_FD: usize = 3;

/// The one-shot credential helper, inline (`!`: no file anywhere). For a `get` whose protocol, host
/// and path are exactly the remote's (`ORRERY_PUBLISH_*`, never the token) it answers with the line
/// on descriptor 3; for anything else, and for `store` and `erase`, it answers nothing, so git
/// fails without a credential. `read`, `test` and `printf` are shell builtins: the token is on no
/// process's argv.
const CREDENTIAL_HELPER: &str = concat!(
    r#"!f() { test "$1" = get || exit 0; p= h= q=; "#,
    r#"while IFS= read -r l && test -n "$l"; do case "$l" in "#,
    r#"protocol=*) p=${l#protocol=};; host=*) h=${l#host=};; path=*) q=${l#path=};; esac; done; "#,
    r#"test "$p" = "$ORRERY_PUBLISH_PROTOCOL" && test "$h" = "$ORRERY_PUBLISH_HOST" && test "$q" = "$ORRERY_PUBLISH_PATH" || exit 0; "#,
    r#"IFS= read -r t <&3 && test -n "$t" || exit 0; "#,
    r#"printf 'username=x-access-token\npassword=%s\n' "$t"; }; f"#,
);

/// Config every publisher git process runs with, on top of an empty system and global config.
const CONTAINED_CONFIG: [(&str, &str); 12] = [
    ("credential.helper", ""),
    ("core.hooksPath", DEV_NULL),
    ("core.fsmonitor", "false"),
    ("core.askPass", ""),
    ("http.followRedirects", "false"),
    ("push.recurseSubmodules", "no"),
    ("submodule.recurse", "false"),
    ("fetch.recurseSubmodules", "false"),
    ("transfer.credentialsInUrl", "die"),
    ("protocol.ext.allow", "never"),
    ("maintenance.auto", "false"),
    ("gc.auto", "0"),
];

/// The runner that starts the system's `git`.
pub fn spawn_git() -> GitRunner {
    Rc::new(|call| Box::pin(run_git(call)))
}

async fn run_git(call: GitInvocation) -> GitResult {
    const SIGKILL: i32 = 9;
    let secret = call.credential;
    let env = call.env.iter().map(|(name, value)| (name.into(), value.into()));
    let options = SpawnOptions {
        cwd: Some(call.cwd.into()),
        env: Some(env.collect()),
        extra_pipes: usize::from(secret.is_some()),
        ..SpawnOptions::default()
    };
    let Ok(mut child) = spawn("git", &call.args, options) else {
        return GitResult::default();
    };
    // Stdin carries `input` and is closed after it, so git never waits on it. A git that ends without
    // reading it is answered by its exit code.
    let stdin = child.stdin.take();
    let input = call.input.unwrap_or_default();
    let feed = async move {
        if let Some(mut stdin) = stdin {
            let _ = stdin.write_all(input.as_bytes()).await;
        }
    };
    // The token, on its own pipe: buffered there until the helper reads it, or dropped unread.
    #[cfg(unix)]
    let hand_over = {
        let line = secret.as_ref().map(|secret| format!("{secret}\n"));
        let pipe = child.extra.pop();
        async move {
            if let (Some(line), Some(mut pipe)) = (line, pipe) {
                let _ = pipe.write_all(line.as_bytes()).await;
                let _ = pipe.shutdown().await;
            }
        }
    };
    #[cfg(not(unix))]
    let hand_over = async {};
    let limit = call.max_output_bytes.unwrap_or(OUTPUT_LIMIT);
    let handle = child.handle.clone();
    let ended = async {
        tokio::join!(
            read_prefix(child.stdout.take(), limit),
            read_chunks(child.stderr.take(), OUTPUT_LIMIT),
            child.handle.exited(),
            feed,
            hand_over,
        )
    };
    let mut ended = std::pin::pin!(ended);
    let mut timed_out = false;
    let ((out, truncated), err, exit, (), ()) = tokio::select! {
        biased;
        ended = &mut ended => ended,
        () = tokio::time::sleep(Duration::from_millis(call.timeout_ms)) => {
            timed_out = true;
            handle.kill(SIGKILL);
            ended.await
        }
    };
    let scrub = |text: String| match &secret {
        Some(secret) if !secret.is_empty() => text.replace(secret, "[redacted]"),
        _ => text,
    };
    let stdout = scrub(buffer::to_utf8(&out));
    GitResult {
        code: if timed_out { None } else { exit.code },
        raw: if secret.is_none() {
            out
        } else {
            stdout.clone().into_bytes()
        },
        stdout,
        truncated,
        stderr: scrub(buffer::to_utf8(&err)),
        timed_out,
    }
}

/// The first `limit` bytes of a stream, read to its end, and whether there were more.
pub(crate) async fn read_prefix(stream: Option<impl AsyncRead + Unpin>, limit: usize) -> (Vec<u8>, bool) {
    let (mut kept, mut truncated) = (Vec::new(), false);
    let Some(mut stream) = stream else {
        return (kept, truncated);
    };
    let mut chunk = vec![0; OUTPUT_LIMIT];
    while let Ok(size @ 1..) = stream.read(&mut chunk).await {
        let room = limit - kept.len();
        truncated |= size > room;
        kept.extend_from_slice(&chunk[..size.min(room)]);
    }
    (kept, truncated)
}

/// The chunks of a stream until they are more than `limit` bytes together, read to its end.
async fn read_chunks(stream: Option<impl AsyncRead + Unpin>, limit: usize) -> Vec<u8> {
    let (mut kept, mut total) = (Vec::new(), 0);
    let Some(mut stream) = stream else { return kept };
    let mut chunk = vec![0; OUTPUT_LIMIT];
    while let Ok(size @ 1..) = stream.read(&mut chunk).await {
        total += size;
        if total <= limit {
            kept.extend_from_slice(&chunk[..size]);
        }
    }
    kept
}

/// `process.env.PATH`. Bytes that are not UTF-8 are replaced, as Node replaces them.
pub(crate) fn own_path() -> Option<String> {
    std::env::var_os("PATH").map(|path| path.to_string_lossy().into_owned())
}

/// The environment of one publisher git process: no credential (see `credential_env`).
pub fn publisher_git_env(remote_url: Option<&str>) -> Result<GitEnv> {
    let fixed = [
        ("PATH", own_path().unwrap_or_default().as_str()),
        ("HOME", DEV_NULL),
        ("LANG", "C"),
        ("LC_ALL", "C"),
        ("GIT_CONFIG_NOSYSTEM", "1"),
        ("GIT_CONFIG_GLOBAL", DEV_NULL),
        ("GIT_TERMINAL_PROMPT", "0"),
        ("GCM_INTERACTIVE", "never"),
        ("GIT_SSH_COMMAND", "false"),
    ]
    .map(|(name, value)| (name.to_owned(), value.to_owned()));
    let contained = append_config(&GitEnv::from(fixed), &CONTAINED_CONFIG);
    let Some(remote_url) = remote_url else {
        return Ok(contained);
    };
    check_remote_url(remote_url)?;
    let remote = [
        ("remote.origin.url", remote_url),
        ("remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"),
    ];
    Ok(append_config(&contained, &remote))
}

/// `env` with the one-shot credential helper for `remote_url` (already checked), after the contained
/// config's reset of `credential.helper`: it answers only that remote's protocol, host and path, as
/// git names them (the path decoded, with no leading or trailing slash).
pub fn credential_env(env: &GitEnv, remote_url: &str) -> Result<GitEnv> {
    let url = Url::parse(remote_url).map_err(OrreryError::foreign)?;
    let helper = [
        ("credential.helper", CREDENTIAL_HELPER),
        ("credential.useHttpPath", "true"),
    ];
    let mut next = append_config(env, &helper);
    let port = url.port().map(|port| format!(":{port}")).unwrap_or_default();
    let path = uri::decode_component(url.path()).ok_or_else(|| OrreryError::plain("URI malformed"))?;
    let entries = [
        ("ORRERY_PUBLISH_PROTOCOL", url.scheme().to_owned()),
        (
            "ORRERY_PUBLISH_HOST",
            format!("{}{port}", url.host_str().unwrap_or_default()),
        ),
        ("ORRERY_PUBLISH_PATH", path.trim_matches('/').to_owned()),
    ];
    next.extend(entries.map(|(name, value)| (name.to_owned(), value)));
    Ok(next)
}

fn config_count(env: &GitEnv) -> usize {
    env.get("GIT_CONFIG_COUNT").and_then(|n| n.parse().ok()).unwrap_or(0)
}

/// `env` with more config, each entry after what is there.
fn append_config(env: &GitEnv, entries: &[(&str, &str)]) -> GitEnv {
    let mut next = env.clone();
    let count = config_count(env);
    for (i, (key, value)) in (count..).zip(entries) {
        next.insert(format!("GIT_CONFIG_KEY_{i}"), (*key).to_owned());
        next.insert(format!("GIT_CONFIG_VALUE_{i}"), (*value).to_owned());
    }
    next.insert("GIT_CONFIG_COUNT".to_owned(), (count + entries.len()).to_string());
    next
}

/// Refuses a remote that could carry credentials or reach git by another transport.
fn check_remote_url(url: &str) -> Result<()> {
    let Ok(parsed) = Url::parse(url) else {
        return Err(refused(
            ErrorCode::ConfigInvalid,
            "the publish remote is not a URL",
            "remote-url",
        ));
    };
    let some = |part: Option<&str>| part.is_some_and(|part| !part.is_empty());
    let plain_path = uri::decode_component(parsed.path()).is_some_and(|path| !path.chars().any(|c| c < ' '));
    if url.starts_with('-')
        || !matches!(parsed.scheme(), "https" | "file")
        || !parsed.username().is_empty()
        || some(parsed.password())
        || some(parsed.query())
        || some(parsed.fragment())
        || !plain_path
    {
        let message = "the publish remote must be an https or file URL with no credentials";
        return Err(refused(ErrorCode::ConfigInvalid, message, "remote-url"));
    }
    Ok(())
}

/// The intent's values that reach git, checked before any git runs: full object ids and a
/// `refs/heads/` branch, none of which can read as an option. Callers may hand in anything.
fn check_push_intent(intent: &FeedbackPushIntent) -> Result<()> {
    let value = js::to_value(&FeedbackEffectIntent::Push(intent.clone()));
    if !FEEDBACK_EFFECT_INTENT_SCHEMA.accepts(&value)
        || !is_object_id(&intent.candidate)
        || !is_object_id(&intent.expected_head)
        || !intent.r#ref.starts_with("refs/heads/")
    {
        let message = "not a push intent the publisher accepts";
        return Err(refused(ErrorCode::InboxInvalid, message, "push-intent"));
    }
    Ok(())
}

/// The publish token for one call's contacts with one network remote, as the resolver gave it.
struct Credential {
    token: String,
    remote_url: String,
}

/// What a contact with the remote may present.
enum Token {
    /// A `file:` remote: it needs none and is never asked for one.
    NotNeeded,
    /// A network remote with none.
    Unavailable,
    Read(Credential),
}

impl Token {
    fn credential(&self) -> Option<&Credential> {
        match self {
            Token::Read(credential) => Some(credential),
            Token::NotNeeded | Token::Unavailable => None,
        }
    }
}

/// What the remote ref said of an open push.
enum Decided {
    Settled(PublishResult),
    /// The remote still names the expected head.
    NotApplied,
}

/// What one git process gets beyond its arguments.
#[derive(Default)]
struct Extra<'a> {
    input: Option<String>,
    max_output_bytes: Option<usize>,
    credential: Option<&'a Credential>,
}

/// Which publish this is, for a refusal at the push boundary.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Attempt {
    /// This call recorded the intent, so nothing was sent under it, and a refusal is `held`.
    First,
    /// The intent was there already; a refusal leaves the effect open.
    Again,
}

pub struct GitPublisher {
    o: GitPublisherOptions,
}

impl GitPublisher {
    pub fn new(options: GitPublisherOptions) -> Self {
        GitPublisher { o: options }
    }

    /// Publish `intent` once. A new intent is checked against the current authority and pushed; one
    /// already in the outbox is returned when settled and reconciled when not (`reconcile`).
    pub async fn publish(&self, intent: &FeedbackPushIntent, target: &GitPushTarget) -> Result<PublishResult> {
        check_push_intent(intent)?;
        if self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await?.is_some() {
            return self.reconcile(intent, target, None).await;
        }
        let contact = match self.access(intent, target).await? {
            // Nothing was sent: a refusal before the intent is a held effect, visible as such.
            Err(reason)
            | Ok(Contact {
                refusal: Some(reason), ..
            }) => return self.hold(intent, reason).await,
            Ok(contact) => contact,
        };
        // No token yet: it is read at the push, once everything before it passed (`push`).
        self.in_scratch(target, async |repo| {
            let env = publisher_git_env(Some(&contact.remote_url))?;
            let fits = self.fast_forward(repo, &env, intent).await?;
            if !self.record(intent, self.write()).await? {
                return self.reconcile_in(repo, &env, intent, target, &contact, None).await;
            }
            if !fits {
                return self
                    .refuse(intent, Attempt::First, FeedbackReasonCode::CandidateMismatch)
                    .await;
            }
            self.push(repo, &env, intent, target, &contact, Attempt::First).await
        })
        .await
    }

    /// Record `intent` as refused by a publication gate or its authority, before anything is sent:
    /// the intent and a `held` outcome with `reason`. An intent already settled is returned as it
    /// is; one already recorded and not settled may have been pushed, so it is refused
    /// (`REVISION_STALE`).
    pub async fn hold(&self, intent: &FeedbackPushIntent, reason: FeedbackReasonCode) -> Result<PublishResult> {
        check_push_intent(intent)?;
        if self.record(intent, self.write()).await? {
            return self.refuse(intent, Attempt::First, reason).await;
        }
        // An intent that was already there may have been pushed: only a reconcile can say.
        let view = self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await?;
        view.and_then(|view| view.outcome)
            .map(PublishResult::recorded)
            .ok_or_else(|| may_have_been_sent(&intent.effect_id))
    }

    /// Decide an intent the outbox holds as pending or uncertain, by reading the remote ref; push it
    /// again only when the remote still names the expected head and the current authority still
    /// allows exactly this push. The stored intent is decided, never the caller's copy. A settled
    /// intent is returned as is; one whose authority failed is returned open, with `blocked`.
    ///
    /// `resend_refusal`: the caller's reason this exact candidate may not be sent again (its
    /// evidence no longer passes the verify gate, say). Reconciliation still reads the remote and
    /// records what it finds, so an earlier push is reported as it happened; but where nothing was
    /// applied, the effect is left open with that reason as `blocked`, and nothing is pushed.
    pub async fn reconcile(
        &self,
        intent: &FeedbackPushIntent,
        target: &GitPushTarget,
        resend_refusal: Option<FeedbackReasonCode>,
    ) -> Result<PublishResult> {
        let Some(view) = self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await? else {
            return Err(no_intent(&intent.effect_id));
        };
        if let Some(outcome) = view.outcome {
            return Ok(PublishResult::recorded(outcome));
        }
        let FeedbackEffectIntent::Push(stored) = view.intent else {
            let message = format!("effect {} is not a push", intent.effect_id);
            return Err(refused(ErrorCode::InboxInvalid, message, "effect-kind"));
        };
        check_push_intent(&stored)?;
        let contact = match self.access(&stored, target).await? {
            Ok(contact) => contact,
            Err(reason) => return self.open(&stored, reason).await,
        };
        self.in_scratch(target, async |repo| {
            let env = publisher_git_env(Some(&contact.remote_url))?;
            self.reconcile_in(repo, &env, &stored, target, &contact, resend_refusal)
                .await
        })
        .await
    }

    async fn reconcile_in(
        &self,
        repo: &str,
        env: &GitEnv,
        intent: &FeedbackPushIntent,
        target: &GitPushTarget,
        contact: &Contact,
        resend_refusal: Option<FeedbackReasonCode>,
    ) -> Result<PublishResult> {
        let view = self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await?;
        if let Some(outcome) = view.and_then(|view| view.outcome) {
            return Ok(PublishResult::recorded(outcome));
        }
        // The open push's remote is read with the publish token, read now; with none, it is read
        // without one and never sent again.
        let token = self.credential(target, &contact.remote_url).await;
        self.pin(repo, env, intent).await?;
        if let Decided::Settled(result) = self.decide(repo, env, intent, token.credential()).await? {
            return Ok(result);
        }
        // Not applied, and the caller refuses a resend: read only, left open with why.
        let no_token = matches!(token, Token::Unavailable).then_some(FeedbackReasonCode::PublisherSecretUnavailable);
        // Not applied: a retry is a new write, and needs the authority a first push would.
        if let Some(refusal) = resend_refusal.or(no_token).or(contact.refusal) {
            return self.open(intent, refusal).await;
        }
        if !self.fast_forward(repo, env, intent).await? {
            return self
                .refuse(intent, Attempt::First, FeedbackReasonCode::CandidateMismatch)
                .await;
        }
        self.push(repo, env, intent, target, contact, Attempt::Again).await
    }

    /// The current authority for `intent`, compared with the intent's own identity: its repository
    /// (any remote contact), and for a push also the batch's binding revision and its ref.
    async fn access(&self, intent: &FeedbackPushIntent, target: &GitPushTarget) -> Result<Access> {
        let Some(now) = (target.authority)(intent.clone()).await? else {
            return Ok(Err(FeedbackReasonCode::BindingNotCurrent));
        };
        if now.repository_id != intent.lane.repository_id {
            return Ok(Err(FeedbackReasonCode::RepositoryMismatch));
        }
        check_remote_url(&now.remote_url)?;
        let refusal = if now.refusal.is_some() {
            now.refusal
        } else if now.binding_revision != target.binding_revision {
            Some(FeedbackReasonCode::BindingNotCurrent)
        } else if now.r#ref.as_ref() != Some(&intent.r#ref) {
            Some(FeedbackReasonCode::ProtectedRef)
        } else {
            None
        };
        Ok(Ok(Contact {
            remote_url: now.remote_url,
            refusal,
        }))
    }

    /// An open effect left open, with why its authority failed.
    async fn open(&self, intent: &FeedbackPushIntent, blocked: FeedbackReasonCode) -> Result<PublishResult> {
        let view = self.o.outbox.get(&self.o.outbox_id, &intent.effect_id).await?;
        Ok(match view {
            Some(view) if view.outcome.is_none() => PublishResult {
                state: view.state,
                outcome: view.uncertain,
                blocked: Some(blocked),
            },
            Some(view) => PublishResult {
                state: view.state,
                outcome: view.outcome,
                blocked: None,
            },
            None => PublishResult {
                state: EffectState::Pending,
                outcome: None,
                blocked: Some(blocked),
            },
        })
    }

    /// At the push boundary: the authority read again, unchanged and still allowing this push, and
    /// the publisher lease still held: the outbox fence (checked by replaying the intent under the
    /// outbox's lock) and the caller's guard. A refusal fails or returns why; nothing is sent.
    async fn may_not_push(
        &self,
        intent: &FeedbackPushIntent,
        target: &GitPushTarget,
        granted: &Contact,
    ) -> Result<Option<FeedbackReasonCode>> {
        let now = match self.access(intent, target).await? {
            Err(reason)
            | Ok(Contact {
                refusal: Some(reason), ..
            }) => return Ok(Some(reason)),
            Ok(now) => now,
        };
        if now.remote_url != granted.remote_url {
            return Ok(Some(FeedbackReasonCode::RepositoryMismatch));
        }
        let options = self.write();
        let guard = options.guard.clone();
        self.record(intent, options).await?;
        if let Some(guard) = guard {
            guard().await?;
        }
        Ok(None)
    }

    /// The publish token for this call's contacts with `remote_url`, read now from the target's
    /// resolver. Unavailable for a network remote when the resolver gave none or failed (its error
    /// is dropped: it may name what it read), or gave a value git's helper could not be handed, or
    /// the platform cannot hand one.
    async fn credential(&self, target: &GitPushTarget, remote_url: &str) -> Token {
        if remote_url.starts_with("file:") {
            return Token::NotNeeded;
        }
        // On Windows a child's extra descriptor is no pipe the helper's shell can read: none, and
        // nothing is opened (the v1 profile is Linux only).
        if cfg!(windows) {
            return Token::Unavailable;
        }
        let Some(read) = &target.credential else {
            return Token::Unavailable;
        };
        match read(remote_url.to_owned()).await {
            Ok(Some(token)) if !token.is_empty() && !token.contains(['\0', '\r', '\n']) => Token::Read(Credential {
                token,
                remote_url: remote_url.to_owned(),
            }),
            _ => Token::Unavailable,
        }
    }

    /// Push `intent` with the exact lease. The token is read only here, after the authority and the
    /// lease were checked again (a push refused there opens no secret), and both are checked a last
    /// time after it is read, before git starts.
    async fn push(
        &self,
        repo: &str,
        env: &GitEnv,
        intent: &FeedbackPushIntent,
        target: &GitPushTarget,
        granted: &Contact,
        attempt: Attempt,
    ) -> Result<PublishResult> {
        // The lease's expected value is the remote-tracking ref of the scratch repository's only
        // remote, set to exactly the expected head: no caller value is ever an option on argv.
        let branch = intent.r#ref.strip_prefix("refs/heads/").unwrap_or_default();
        let set = self
            .update_ref(
                repo,
                env,
                &format!("refs/remotes/origin/{branch}"),
                &intent.expected_head,
            )
            .await?;
        if !set.ok() {
            return Err(refused(
                ErrorCode::Internal,
                "could not set the publisher's lease",
                "scratch",
            ));
        }
        if let Some(refusal) = self.may_not_push(intent, target, granted).await? {
            return self.refuse(intent, attempt, refusal).await;
        }
        let token = self.credential(target, &granted.remote_url).await;
        match &token {
            Token::NotNeeded => {}
            // A push to a network remote with no credential is never sent.
            Token::Unavailable => {
                return self
                    .refuse(intent, attempt, FeedbackReasonCode::PublisherSecretUnavailable)
                    .await;
            }
            // The token was read while nothing held the authority still: the binding revision, the
            // ref, the remote and the lease are checked once more before git starts, and the token
            // dropped if any changed.
            Token::Read(_) => {
                if let Some(changed) = self.may_not_push(intent, target, granted).await? {
                    return self.refuse(intent, attempt, changed).await;
                }
            }
        }
        let refspec = format!("{}:{}", PUBLISHER_REFS.candidate, intent.r#ref);
        let args = [
            "push",
            "--porcelain",
            "--no-verify",
            "--no-follow-tags",
            "--no-signed",
            "--force-with-lease",
            "--",
            "origin",
        ];
        let extra = Extra {
            credential: token.credential(),
            ..Extra::default()
        };
        let result = self
            .run(repo, &refspec_env(env, "remote.origin.push", &refspec), &args, extra)
            .await?;
        if result.ok() {
            return self.succeeded(intent, intent.candidate.clone()).await;
        }
        // Refused, failed or unacknowledged: what happened is read from the remote, never guessed.
        match self.decide(repo, env, intent, token.credential()).await? {
            Decided::Settled(result) => Ok(result),
            Decided::NotApplied => self.unknown(intent).await,
        }
    }

    /// The remote ref, by object identity.
    async fn decide(
        &self,
        repo: &str,
        env: &GitEnv,
        intent: &FeedbackPushIntent,
        credential: Option<&Credential>,
    ) -> Result<Decided> {
        let settled = |result: Result<PublishResult>| result.map(Decided::Settled);
        // Every branch: a pattern would put the caller's ref on argv. Too many to read is a failed read.
        let extra = Extra {
            max_output_bytes: Some(LISTING_LIMIT),
            credential,
            ..Extra::default()
        };
        let list = ["ls-remote", "--refs", "--heads", "--", "origin"];
        let listed = self.run(repo, env, &list, extra).await?;
        if !listed.ok() || listed.truncated {
            return settled(self.unknown(intent).await);
        }
        let mut named = listed.stdout.split('\n').filter_map(|line| {
            let mut fields = line.split('\t');
            let id = fields.next()?;
            (fields.next() == Some(intent.r#ref.as_str())).then_some(id)
        });
        let (remote, second) = (named.next(), named.next());
        if second.is_some() || remote.is_some_and(|id| !is_object_id(id)) {
            return settled(self.unknown(intent).await);
        }
        let Some(remote) = remote else {
            return settled(self.moved(intent).await);
        };
        if remote == intent.candidate {
            return settled(self.succeeded(intent, remote.to_owned()).await);
        }
        if remote == intent.expected_head {
            return Ok(Decided::NotApplied);
        }
        // Something else: the candidate may be under it (pushed, then built on). Fetch it to see.
        let refspec = format!("+{}:{}", intent.r#ref, PUBLISHER_REFS.remote);
        let fetch = [
            "fetch",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--",
            "origin",
        ];
        let extra = Extra {
            credential,
            ..Extra::default()
        };
        let fetched = self
            .run(repo, &refspec_env(env, "remote.origin.fetch", &refspec), &fetch, extra)
            .await?;
        if !fetched.ok() {
            return settled(self.unknown(intent).await);
        }
        let commit = format!("{}^{{commit}}", PUBLISHER_REFS.remote);
        let named = ["rev-parse", "--verify", "--quiet", &commit];
        let named = self.run(repo, env, &named, Extra::default()).await?;
        // The ref may have moved again since the read: decide on the commit fetched, whatever it is.
        let head = named.stdout.trim();
        if !named.ok() || !is_object_id(head) {
            return settled(self.unknown(intent).await);
        }
        if head == intent.candidate {
            return settled(self.succeeded(intent, head.to_owned()).await);
        }
        if head == intent.expected_head {
            return Ok(Decided::NotApplied);
        }
        let under = [
            "merge-base",
            "--is-ancestor",
            PUBLISHER_REFS.candidate,
            PUBLISHER_REFS.remote,
        ];
        settled(match self.run(repo, env, &under, Extra::default()).await?.code {
            Some(0) => self.succeeded(intent, head.to_owned()).await,
            Some(1) => self.moved(intent).await,
            _ => self.unknown(intent).await,
        })
    }

    /// Name the intent's commits in the scratch repository's fixed refs, which every later command
    /// reads instead of the values. `update-ref` refuses an object the repository lacks: that ref is
    /// then missing, and whatever reads it fails.
    async fn pin(&self, repo: &str, env: &GitEnv, intent: &FeedbackPushIntent) -> Result<()> {
        self.update_ref(repo, env, PUBLISHER_REFS.candidate, &intent.candidate)
            .await?;
        self.update_ref(repo, env, PUBLISHER_REFS.expected, &intent.expected_head)
            .await?;
        Ok(())
    }

    /// Whether pushing `candidate` over `expected_head` is a fast-forward of commits we hold.
    async fn fast_forward(&self, repo: &str, env: &GitEnv, intent: &FeedbackPushIntent) -> Result<bool> {
        self.pin(repo, env, intent).await?;
        let commit = format!("{}^{{commit}}", PUBLISHER_REFS.candidate);
        let present = self
            .run(repo, env, &["cat-file", "-e", &commit], Extra::default())
            .await?;
        if !present.ok() {
            return Ok(false);
        }
        let under = [
            "merge-base",
            "--is-ancestor",
            PUBLISHER_REFS.expected,
            PUBLISHER_REFS.candidate,
        ];
        let under = self.run(repo, env, &under, Extra::default()).await?;
        Ok(under.ok() && intent.expected_head != intent.candidate)
    }

    async fn update_ref(&self, repo: &str, env: &GitEnv, name: &str, object: &str) -> Result<GitResult> {
        let extra = Extra {
            input: Some(format!("update {name} {object}\n")),
            ..Extra::default()
        };
        self.run(repo, env, &["update-ref", "--stdin"], extra).await
    }

    /// One git process. Private: argv is only ever built here from the constants the publisher's own
    /// steps name. A credential goes to the process's helper only.
    async fn run(&self, cwd: &str, env: &GitEnv, args: &[&str], extra: Extra<'_>) -> Result<GitResult> {
        let env = match extra.credential {
            Some(credential) => credential_env(env, &credential.remote_url)?,
            None => env.clone(),
        };
        let call = GitInvocation {
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: cwd.to_owned(),
            env,
            timeout_ms: self.o.timeout_ms,
            max_output_bytes: extra.max_output_bytes,
            input: extra.input,
            credential: extra.credential.map(|credential| credential.token.clone()),
        };
        Ok((self.o.git)(call).await)
    }

    /// `reason` why nothing was sent: `held` at the first attempt, else the effect stays open.
    async fn refuse(
        &self,
        intent: &FeedbackPushIntent,
        attempt: Attempt,
        reason: FeedbackReasonCode,
    ) -> Result<PublishResult> {
        match attempt {
            Attempt::First => {
                self.settle(intent, FeedbackEffectOutcomeKind::Held, Some(reason), None)
                    .await
            }
            Attempt::Again => self.open(intent, reason).await,
        }
    }

    async fn succeeded(&self, intent: &FeedbackPushIntent, remote_head: String) -> Result<PublishResult> {
        self.settle(intent, FeedbackEffectOutcomeKind::Success, None, Some(remote_head))
            .await
    }

    async fn moved(&self, intent: &FeedbackPushIntent) -> Result<PublishResult> {
        let reason = Some(FeedbackReasonCode::HeadMoved);
        self.settle(intent, FeedbackEffectOutcomeKind::Failed, reason, None)
            .await
    }

    async fn unknown(&self, intent: &FeedbackPushIntent) -> Result<PublishResult> {
        let reason = Some(FeedbackReasonCode::EffectUncertain);
        self.settle(intent, FeedbackEffectOutcomeKind::Uncertain, reason, None)
            .await
    }

    async fn settle(
        &self,
        intent: &FeedbackPushIntent,
        outcome: FeedbackEffectOutcomeKind,
        reason: Option<FeedbackReasonCode>,
        remote_head: Option<String>,
    ) -> Result<PublishResult> {
        let record = FeedbackEffectOutcomePush {
            effect_id: intent.effect_id.clone(),
            outcome,
            reason,
            at: self.o.clock.iso_now(),
            remote_head,
        };
        let stored = self
            .o
            .outbox
            .record_outcome(&self.o.outbox_id, record.into(), self.write())
            .await?;
        Ok(PublishResult::recorded(stored.outcome))
    }

    /// Make the intent durable, or replay it: whether this call stored it.
    async fn record(&self, intent: &FeedbackPushIntent, options: InboxWriteOptions) -> Result<bool> {
        let recorded = self
            .o
            .outbox
            .record_intent(&self.o.outbox_id, intent.clone().into(), options)
            .await?;
        Ok(recorded.fresh)
    }

    fn write(&self) -> InboxWriteOptions {
        self.o
            .write_options
            .as_ref()
            .map(|options| options())
            .unwrap_or_default()
    }

    async fn in_scratch<T>(&self, target: &GitPushTarget, work: impl AsyncFnOnce(&str) -> Result<T>) -> Result<T> {
        let scratch = ScratchOptions {
            scratch_root: &self.o.scratch_root,
            objects_dir: &target.objects_dir,
            git: self.o.git.clone(),
            timeout_ms: self.o.timeout_ms,
        };
        with_scratch_repository(scratch, work).await
    }
}

/// `env` with one of the remote's refspecs replaced: refspecs never go on argv.
fn refspec_env(env: &GitEnv, name: &str, value: &str) -> GitEnv {
    let at = (0..config_count(env)).find(|i| env.get(&format!("GIT_CONFIG_KEY_{i}")).is_some_and(|key| key == name));
    match at {
        Some(i) => {
            let mut next = env.clone();
            next.insert(format!("GIT_CONFIG_VALUE_{i}"), value.to_owned());
            next
        }
        None => append_config(env, &[(name, value)]),
    }
}

/// Where a scratch repository is made, and whose objects it borrows.
pub struct ScratchOptions<'a> {
    pub scratch_root: &'a str,
    pub objects_dir: &'a str,
    pub git: GitRunner,
    pub timeout_ms: u64,
}

/// Run `work` in a new bare repository under `scratch_root` that borrows `objects_dir` through
/// `objects/info/alternates`, and remove it afterwards. Nothing runs under the source's config.
pub async fn with_scratch_repository<T>(o: ScratchOptions<'_>, work: impl AsyncFnOnce(&str) -> Result<T>) -> Result<T> {
    if o.objects_dir.contains(['\r', '\n']) {
        let message = "the source object directory spans lines";
        return Err(refused(ErrorCode::ConfigInvalid, message, "objects-dir"));
    }
    fs::mkdir_all_mode(o.scratch_root, 0o700).await?;
    let repo = fs::mkdtemp(node_path::join(&[o.scratch_root, "git-"])).await?;
    let result = async {
        let init = GitInvocation {
            args: ["init", "--bare", "--quiet", "--template="].map(str::to_owned).into(),
            cwd: repo.clone(),
            env: publisher_git_env(None)?,
            timeout_ms: o.timeout_ms,
            max_output_bytes: None,
            input: None,
            credential: None,
        };
        if !(o.git)(init).await.ok() {
            let message = "could not prepare the publisher's scratch repository";
            return Err(refused(ErrorCode::Internal, message, "scratch"));
        }
        let info = node_path::join(&[&repo, "objects", "info"]);
        fs::mkdir_all(&info).await?;
        fs::write_file(node_path::join(&[&info, "alternates"]), format!("{}\n", o.objects_dir)).await?;
        work(&repo).await
    }
    .await;
    let options = RmOptions {
        max_retries: 3,
        ..RmOptions::all()
    };
    fs::rm(&repo, options).await?;
    result
}

// git for Windows takes no `\\.\nul` (`os.devNull`) for its settings, so nothing is published there.
#[cfg(all(test, unix))]
mod tests;
