//! The publication gates of feedback-triggered workflows (#1852, experimental flag
//! `feedback-triggers`; design 9.3): deterministic checks that must all hold before a candidate is
//! pushed. The first that fails names the reason; the caller then holds the effect
//! (`GitPublisher::hold`), which writes `held` with that reason to the outbox, where the trigger read
//! model raises Attention. Nothing is pushed.
//!
//! In order:
//!
//! 1. `verify-failed`: for each verify vector of the binding, in order, one receipt the run's own
//!    command step recorded (never the agent's words, never the report's summary): the exact argv
//!    of that vector, exit code 0. A missing, extra, reordered or changed check is held.
//!    `verify-provisional`: and the run's receipts and candidate are publication authority
//!    (`inputs_bound`). Only the bound verify path (#2150) records that, and `feedback_run_evidence`
//!    says so only for receipts and a candidate that path's own steps recorded; a receipt of the
//!    checkout path is `provisional` (a writable checkout, ignored inputs not bound), and its
//!    candidate is held here.
//!    `verify-failed` again: every receipt also states the explicit assurance `input-bound`
//!    (`FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE`) and the digest of the inputs it ran on, one digest
//!    for all of them. A receipt whose assurance is missing, unknown or `provisional`, or without
//!    that digest or with another, is held, whatever an upstream reader made of it (including
//!    `inputs_bound`).
//! 2. `no-candidate`, `candidate-mismatch`: the run recorded a candidate; the intent pushes exactly
//!    it over exactly the batch's head; in git the candidate is a commit with exactly one parent,
//!    that head; and every verify receipt names the candidate's own tree, so what was verified is
//!    exactly what is pushed. Nothing else can ride along.
//! 3. `protected-ref`: the intent's ref is the pull request's own head branch, which is neither
//!    the default branch nor a protected pattern.
//! 4. `protected-path`: no changed path (either side of a rename, which git reports as a delete
//!    and an add) matches a protected pattern: `FEEDBACK_PROTECTED_PATHS` and the binding's own.
//!    A change that makes a symbolic link or a submodule is held the same way.
//! 5. `diff-too-large`: at most `max_files` changed paths, and the changed files' new content at
//!    most `max_bytes` in all.
//! 6. `secret-in-diff`: no value of a secret the daemon can read appears, byte for byte, in the new
//!    content of a changed file, in a changed path, or in the commit object (message, author).
//!    Only exact values: a secret Orrery does not know, or one encoded otherwise, is not caught.
//! 7. `binding-not-current` and the router's pull request reasons: the binding is the batch's, at
//!    the batch's revision, and enabled; its profile digest is the batch's and today's; and the
//!    pull request (as just read from the provider) is the batch's, still open and eligible
//!    (`feedback_publication_refusal`, which the publishers' authority reads again at the effect
//!    boundary).
//!
//! Any git answer that cannot be read whole (a failure, a timeout, output past its bound) fails
//! the gate it was for: there is no "probably fine".

use orrery_base::{LocalBoxFuture, Result};
use orrery_js::regexp::RegExp;
use orrery_js::{buffer, number, regexp};
use orrery_model::{FeedbackArgv, FeedbackBatch, FeedbackBinding, FeedbackBindingState, FeedbackReasonCode};

use super::git_publisher::{
    FeedbackPushIntent, GIT_TIMEOUT_MS, GitEnv, GitInvocation, GitResult, GitRunner, PUBLISHER_REFS, ScratchOptions,
    publisher_git_env, with_scratch_repository,
};
use crate::router::{FeedbackPullRequestFacts, feedback_pull_request_ineligibility, protected_branch_matches};

/// Paths a published diff may never touch: CI and repository automation, Orrery's config and
/// store, agent permission files, and git attributes and submodules (which can name commands).
/// Matched case-insensitively, so a variant spelling is protected too.
pub const FEEDBACK_PROTECTED_PATHS: [&str; 12] = [
    ".github/**",
    ".orrery/**",
    ".claude/**",
    ".codex/**",
    "**/orrery.config.yaml",
    "**/orrery.config.yml",
    "**/orrery.config.json",
    "**/orca.config.yaml",
    "**/orca.config.yml",
    "**/orca.config.json",
    "**/.gitattributes",
    "**/.gitmodules",
];

/// The only verify assurance the gates accept: evidence bound to the exact inputs the command
/// consumed, which only the bound verify path records (#2150).
pub const FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE: &str = "input-bound";

/// One verify command's result, as the run's command step recorded it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackVerifyReceipt {
    /// The exact argv that ran.
    pub argv: Vec<String>,
    /// The tree object of the checkout the command ran against.
    pub tree: String,
    pub exit_code: i64,
    /// What the receipt proves, as its producer recorded it. Only
    /// `FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE` passes; missing, unknown or `provisional` is held.
    pub assurance: Option<String>,
    /// With `input-bound`: the digest of the inputs it ran on (`FeedbackVerifyInputs.work`).
    pub inputs: Option<String>,
}

/// The commit the `candidate` node made, and the parent it made it on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedbackRunCandidate {
    pub commit: String,
    pub parent: String,
}

/// What the run recorded, read from its artifacts by the caller.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FeedbackPublicationEvidence {
    /// One receipt per verify command that ran in the run, in the order they ran.
    pub verify: Vec<FeedbackVerifyReceipt>,
    /// Absent when the run made none.
    pub candidate: Option<FeedbackRunCandidate>,
    /// The verify receipts and the candidate were made from independently bound inputs (read-only
    /// snapshot inputs, isolated scratch outputs), so they are publication authority. False holds
    /// the push (`verify-provisional`). `feedback_run_evidence` says true only for the bound verify
    /// path's own receipts and candidate (#2150); a `provisional` or unmarked one is not.
    pub inputs_bound: bool,
}

/// Reads the values of the secrets the daemon can read, at the moment it is called.
pub type FeedbackSecretReader<'a> = &'a dyn Fn() -> LocalBoxFuture<'a, Result<Vec<String>>>;

pub struct FeedbackGateInput<'a> {
    pub intent: &'a FeedbackPushIntent,
    pub batch: &'a FeedbackBatch,
    /// The binding as stored now.
    pub binding: &'a FeedbackBinding,
    /// The execution profile's digest, recomputed now from the current generation.
    pub profile_digest: &'a str,
    /// The pull request as just read from the provider.
    pub pr: &'a FeedbackPullRequestFacts,
    pub evidence: &'a FeedbackPublicationEvidence,
    /// Called only for gate 6, once gates 1 to 5 have passed, so a push held before then opens no
    /// secret. Empty values are ignored; a read that fails holds the push (`secret-in-diff`), since
    /// the scan cannot run.
    pub secrets: FeedbackSecretReader<'a>,
    /// The object directory that holds the candidate.
    pub objects_dir: &'a str,
}

/// How much one push may change, and how long git may take over reading it.
#[derive(Clone, Copy, Debug)]
pub struct FeedbackGateLimits {
    pub timeout_ms: u64,
    pub max_files: usize,
    pub max_bytes: usize,
}

impl Default for FeedbackGateLimits {
    fn default() -> Self {
        FeedbackGateLimits {
            timeout_ms: GIT_TIMEOUT_MS,
            max_files: 300,
            max_bytes: 4 * 1024 * 1024,
        }
    }
}

pub struct FeedbackGateOptions<'a> {
    pub scratch_root: &'a str,
    pub git: GitRunner,
    pub limits: FeedbackGateLimits,
}

/// One gate, or some: the reason of the first that fails.
type Gate<T = ()> = std::result::Result<T, FeedbackReasonCode>;

fn is_object_id(id: &str) -> bool {
    regexp!(r"^(?:[0-9a-f]{40}|[0-9a-f]{64})$").test(id)
}

/// `**` any run of path segments, `*` within one segment, `?` one character; case-insensitive.
struct PathPattern(Option<RegExp>);

impl PathPattern {
    fn new(pattern: &str) -> Self {
        let mut source = String::from("^");
        let mut rest = pattern;
        while let Some(next) = rest.chars().next() {
            rest = if let Some(after) = rest.strip_prefix("**/") {
                source.push_str("(?:.*/)?");
                after
            } else if rest == "/**" {
                source.push_str("(?:/.*)?");
                ""
            } else if let Some(after) = rest.strip_prefix("**") {
                source.push_str(".*");
                after
            } else {
                match next {
                    '*' => source.push_str("[^/]*"),
                    '?' => source.push_str("[^/]"),
                    _ => {
                        if ".+^${}()|[]\\".contains(next) {
                            source.push('\\');
                        }
                        source.push(next);
                    }
                }
                &rest[next.len_utf8()..]
            };
        }
        source.push('$');
        PathPattern(RegExp::new(&source, "is").ok())
    }

    fn matches(&self, path: &str) -> bool {
        // Every pattern compiles; one that did not would protect every path.
        self.0.as_ref().is_none_or(|regexp| regexp.test(path))
    }
}

pub fn protected_path_matches(path: &str, pattern: &str) -> bool {
    PathPattern::new(pattern).matches(path)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct DiffEntry {
    dst_mode: String,
    dst_blob: String,
    path: String,
}

impl DiffEntry {
    fn is_link(&self) -> bool {
        self.dst_mode == "120000" || self.dst_mode == "160000"
    }

    fn is_deleted(&self) -> bool {
        self.dst_blob.bytes().all(|digit| digit == b'0')
    }
}

/// `git diff-tree -z --raw` output: `:<srcmode> <dstmode> <src> <dst> <status>\0<path>\0`...
fn parse_raw_diff(raw: &[u8]) -> Option<Vec<DiffEntry>> {
    let text = buffer::to_utf8(raw);
    let mut fields: Vec<_> = text.split('\0').collect();
    if fields.last() == Some(&"") {
        fields.pop();
    }
    let entries = fields.chunks(2).map(|entry| {
        let &[facts, path] = entry else { return None };
        let facts = regexp!(r"^:(\d{6}) (\d{6}) ([0-9a-f]+) ([0-9a-f]+) ([ACDMRTUX])\d*$").exec(facts)?;
        (!path.is_empty()).then_some(DiffEntry {
            dst_mode: facts.get(2)?.to_owned(),
            dst_blob: facts.get(4)?.to_owned(),
            path: path.to_owned(),
        })
    });
    entries.collect()
}

/// Gate 1 alone: why `evidence` is not verify authority for a binding whose verify vectors are
/// `vectors`, or `None` when it is. One passing receipt per vector, by its exact argv, in order
/// (`verify-failed`); the run's inputs bound (`verify-provisional`); and every receipt stating
/// `FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE` with one inputs digest (`verify-failed`). The gates use it
/// for a new intent, and publication uses it again before an open push is ever sent a second time.
pub fn feedback_verify_refusal(
    evidence: &FeedbackPublicationEvidence,
    vectors: &[FeedbackArgv],
) -> Option<FeedbackReasonCode> {
    let receipts = &evidence.verify;
    let passed = |(receipt, vector): (&FeedbackVerifyReceipt, &FeedbackArgv)| {
        receipt.exit_code == 0 && receipt.argv.as_slice() == vector.as_slice()
    };
    if receipts.len() != vectors.len() || !receipts.iter().zip(vectors).all(passed) {
        return Some(FeedbackReasonCode::VerifyFailed);
    }
    // A passing receipt that is provisional is not proof of what the check read.
    if !evidence.inputs_bound {
        return Some(FeedbackReasonCode::VerifyProvisional);
    }
    // And each receipt must itself say it is input-bound, independently of the reader's
    // `inputs_bound`, all on the same bound inputs, which each names.
    let inputs = receipts.first().and_then(|receipt| receipt.inputs.as_deref());
    let bound = |receipt: &FeedbackVerifyReceipt| {
        receipt.assurance.as_deref() == Some(FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE)
            && receipt.inputs.as_deref() == inputs
    };
    let named = inputs.is_some_and(|inputs| !inputs.is_empty());
    (!named || !receipts.iter().all(bound)).then_some(FeedbackReasonCode::VerifyFailed)
}

/// Why `input`'s push must be held, or `None` when every gate passes.
pub async fn check_feedback_publication_gates(
    input: &FeedbackGateInput<'_>,
    options: &FeedbackGateOptions<'_>,
) -> Result<Option<FeedbackReasonCode>> {
    if let Err(reason) = recorded_gates(input) {
        return Ok(Some(reason));
    }
    let env = publisher_git_env(None)?;
    let scratch = ScratchOptions {
        scratch_root: options.scratch_root,
        objects_dir: input.objects_dir,
        git: options.git.clone(),
        timeout_ms: options.limits.timeout_ms,
    };
    let content = with_scratch_repository(scratch, async |repo| {
        let repo = Repository {
            git: &options.git,
            cwd: repo,
            env: &env,
            timeout_ms: options.limits.timeout_ms,
        };
        Ok(content_gates(&repo, input, &options.limits).await)
    });
    if let Err(reason) = content.await? {
        return Ok(Some(reason));
    }
    // 7. The binding and the pull request, as they are now.
    Ok(feedback_publication_refusal(
        input.batch,
        Some(input.binding),
        input.profile_digest,
        input.pr,
    ))
}

/// Gates 1 to 3, over what was recorded.
fn recorded_gates(input: &FeedbackGateInput<'_>) -> Gate {
    let FeedbackGateInput {
        intent,
        batch,
        binding,
        pr,
        evidence,
        ..
    } = input;
    // 1. Verify: one passing, input-bound receipt per approved check, by its exact argv, in order.
    if let Some(reason) = feedback_verify_refusal(evidence, &binding.verify) {
        return Err(reason);
    }

    // 2. The candidate, as recorded and as intended.
    let candidate = evidence.candidate.as_ref().ok_or(FeedbackReasonCode::NoCandidate)?;
    if intent.batch_id != batch.batch_id
        || intent.candidate != candidate.commit
        || candidate.parent != batch.head_sha
        || intent.expected_head != batch.head_sha
    {
        return Err(FeedbackReasonCode::CandidateMismatch);
    }

    // 3. The ref: the pull request's own head branch, never the default or a protected one.
    let branch = &pr.head_branch;
    let is_protected = |pattern: &String| protected_branch_matches(branch, pattern);
    if intent.r#ref != format!("refs/heads/{branch}")
        || *branch == pr.default_branch
        || binding.protected_branches.iter().any(is_protected)
    {
        return Err(FeedbackReasonCode::ProtectedRef);
    }

    // Full object ids only. They reach git through stdin, as the scratch repository's fixed refs,
    // which are all that its argv names.
    if !is_object_id(&intent.candidate) || !is_object_id(&batch.head_sha) {
        return Err(FeedbackReasonCode::CandidateMismatch);
    }
    Ok(())
}

/// The scratch repository the candidate is read in.
struct Repository<'a> {
    git: &'a GitRunner,
    cwd: &'a str,
    env: &'a GitEnv,
    timeout_ms: u64,
}

impl Repository<'_> {
    async fn run(&self, args: &[&str], max_output_bytes: Option<usize>, input: Option<String>) -> GitResult {
        (self.git)(GitInvocation {
            args: args.iter().map(|arg| (*arg).to_owned()).collect(),
            cwd: self.cwd.to_owned(),
            env: self.env.clone(),
            timeout_ms: self.timeout_ms,
            max_output_bytes,
            input,
            credential: None,
        })
        .await
    }

    /// What git printed, or `None` when it failed or printed more than was read.
    async fn whole(&self, args: &[&str], max_output_bytes: Option<usize>) -> Option<GitResult> {
        let result = self.run(args, max_output_bytes, None).await;
        (result.code == Some(0) && !result.truncated).then_some(result)
    }
}

fn holds(bytes: &[u8], part: &[u8]) -> bool {
    bytes.windows(part.len()).any(|window| window == part)
}

/// Gates 2 and 4 to 6, over the candidate's objects.
async fn content_gates(repo: &Repository<'_>, input: &FeedbackGateInput<'_>, limits: &FeedbackGateLimits) -> Gate {
    let mismatch = FeedbackReasonCode::CandidateMismatch;
    let head = &input.batch.head_sha;
    // `update-ref` refuses an object the repository lacks: a missing commit is not published.
    let pins = format!(
        "update {} {}\nupdate {} {head}\n",
        PUBLISHER_REFS.candidate, input.intent.candidate, PUBLISHER_REFS.expected
    );
    if repo.run(&["update-ref", "--stdin"], None, Some(pins)).await.code != Some(0) {
        return Err(mismatch);
    }
    // 2, in git: a commit with exactly the one parent.
    let commit = ["cat-file", "commit", PUBLISHER_REFS.candidate];
    let commit = repo.whole(&commit, Some(1024 * 1024)).await.ok_or(mismatch)?.raw;
    let end = commit.windows(2).position(|pair| pair == b"\n\n").unwrap_or_default();
    let header = buffer::to_utf8(&commit[..end]);
    let parents: Vec<_> = header
        .split('\n')
        .filter_map(|line| line.strip_prefix("parent "))
        .collect();
    if parents != [head.as_str()] {
        return Err(mismatch);
    }
    // 2: what was verified is what is pushed: every receipt names the candidate's tree.
    let tree = regexp!("^tree ([0-9a-f]+)$", "m").exec(&header).ok_or(mismatch)?;
    let tree = tree.get(1).filter(|tree| is_object_id(tree)).ok_or(mismatch)?;
    if input.evidence.verify.iter().any(|receipt| receipt.tree != tree) {
        return Err(mismatch);
    }

    // 4 and 5: what changed.
    let diff = [
        "diff-tree",
        "-r",
        "-z",
        "--raw",
        "--no-renames",
        "--no-commit-id",
        "--no-ext-diff",
        PUBLISHER_REFS.expected,
        PUBLISHER_REFS.candidate,
    ];
    let diff = repo.whole(&diff, Some(4 * 1024 * 1024)).await.ok_or(mismatch)?;
    let entries = parse_raw_diff(&diff.raw).ok_or(mismatch)?;
    let own = input.binding.protected_paths.iter().map(String::as_str);
    let protected: Vec<_> = FEEDBACK_PROTECTED_PATHS
        .into_iter()
        .chain(own)
        .map(PathPattern::new)
        .collect();
    let is_protected = |entry: &DiffEntry| protected.iter().any(|path| path.matches(&entry.path));
    if entries.iter().any(|entry| entry.is_link() || is_protected(entry)) {
        return Err(FeedbackReasonCode::ProtectedPath);
    }
    let too_large = FeedbackReasonCode::DiffTooLarge;
    if entries.len() > limits.max_files {
        return Err(too_large);
    }
    let blobs = || {
        let kept = entries.iter().filter(|entry| !entry.is_deleted());
        kept.map(|entry| entry.dst_blob.as_str())
    };
    let mut total = 0.0;
    for blob in blobs() {
        let size = repo.whole(&["cat-file", "-s", blob], None).await.ok_or(too_large)?;
        total += number::from_string(&size.stdout);
        // A size that is no number is not within the bound either.
        if !number::is_safe_integer(total) || total > limits.max_bytes as f64 {
            return Err(too_large);
        }
    }

    // 6: secret values, byte for byte. Read only now; a scan that cannot run holds the push.
    let leaked = FeedbackReasonCode::SecretInDiff;
    let mut secrets = (input.secrets)().await.map_err(|_| leaked)?;
    secrets.retain(|secret| !secret.is_empty());
    if secrets.is_empty() {
        return Ok(());
    }
    let leaks = |bytes: &[u8]| secrets.iter().any(|secret| holds(bytes, secret.as_bytes()));
    if leaks(&commit) || entries.iter().any(|entry| leaks(entry.path.as_bytes())) {
        return Err(leaked);
    }
    for blob in blobs() {
        let body = ["cat-file", "blob", blob];
        let body = repo.whole(&body, Some(limits.max_bytes + 1)).await.ok_or(leaked)?;
        if leaks(&body.raw) {
            return Err(leaked);
        }
    }
    Ok(())
}

/// Why the binding and the pull request, as they are now, no longer allow publishing `batch`, or
/// `None` when they do: the binding is the batch's, at its revision, enabled, with the batch's
/// profile digest also recomputed today (`profile_digest`); the pull request is the batch's and
/// still eligible. Gate 7, and what the publishers' authority checks again immediately before each
/// write.
pub fn feedback_publication_refusal(
    batch: &FeedbackBatch,
    binding: Option<&FeedbackBinding>,
    profile_digest: &str,
    pr: &FeedbackPullRequestFacts,
) -> Option<FeedbackReasonCode> {
    let current = binding.filter(|binding| {
        binding.binding_id == batch.binding_id
            && binding.revision == batch.binding_revision
            && binding.repository_id == batch.lane.repository_id
            && binding.state == FeedbackBindingState::Enabled
            && binding.profile_digest == batch.profile_digest
            && profile_digest == batch.profile_digest
            && pr.repository_id == batch.lane.repository_id
            && pr.pr_number == batch.lane.pr_number
    });
    match current {
        Some(binding) => feedback_pull_request_ineligibility(binding, pr),
        None => Some(FeedbackReasonCode::BindingNotCurrent),
    }
}

// git for Windows takes no `\\.\nul` (`os.devNull`) for its settings, so nothing is published there.
#[cfg(all(test, unix))]
mod tests;
