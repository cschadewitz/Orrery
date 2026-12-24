/**
 * The publication gates of feedback-triggered workflows (#1852, experimental flag `feedback-triggers`;
 * design 9.3): deterministic checks that must all hold before a candidate is pushed. The first
 * that fails names the reason; the caller then holds the effect (`GitPublisher.hold`), which
 * writes `held` with that reason to the outbox, where the trigger read model raises Attention.
 * Nothing is pushed.
 *
 * In order:
 *
 * 1. `verify-failed`: for each verify vector of the binding, in order, one receipt the run's own
 *    command step recorded (never the agent's words, never the report's summary): the exact argv
 *    of that vector, exit code 0. A missing, extra, reordered or changed check is held.
 *    `verify-provisional`: and the run's receipts and candidate are publication authority
 *    (`inputsBound`). Only the bound verify path (#2150) records that, and `feedbackRunEvidence`
 *    says so only for receipts and a candidate that path's own steps recorded; a receipt of the
 *    checkout path is `provisional` (a writable checkout, ignored inputs not bound), and its
 *    candidate is held here.
 *    `verify-failed` again: every receipt also states the explicit assurance `input-bound`
 *    (`FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE`) and the digest of the inputs it ran on, one digest
 *    for all of them. A receipt whose assurance is missing, unknown or `provisional`, or without
 *    that digest or with another, is held, whatever an upstream reader made of it (including
 *    `inputsBound`).
 * 2. `no-candidate`, `candidate-mismatch`: the run recorded a candidate; the intent pushes exactly
 *    it over exactly the batch's head; in git the candidate is a commit with exactly one parent,
 *    that head; and every verify receipt names the candidate's own tree, so what was verified is
 *    exactly what is pushed. Nothing else can ride along.
 * 3. `protected-ref`: the intent's ref is the pull request's own head branch, which is neither
 *    the default branch nor a protected pattern.
 * 4. `protected-path`: no changed path (either side of a rename, which git reports as a delete
 *    and an add) matches a protected pattern: `FEEDBACK_PROTECTED_PATHS` and the binding's own.
 *    A change that makes a symbolic link or a submodule is held the same way.
 * 5. `diff-too-large`: at most `maxFiles` changed paths, and the changed files' new content at
 *    most `maxBytes` in all.
 * 6. `secret-in-diff`: no value of a secret the daemon can read appears, byte for byte, in the new
 *    content of a changed file, in a changed path, or in the commit object (message, author).
 *    Only exact values: a secret Orrery does not know, or one encoded otherwise, is not caught.
 * 7. `binding-not-current` and the router's pull request reasons: the binding is the batch's, at
 *    the batch's revision, and enabled; its profile digest is the batch's and today's; and the
 *    pull request (as just read from the provider) is the batch's, still open and eligible
 *    (`feedbackPublicationRefusal`, which the publishers' authority reads again at the effect
 *    boundary).
 *
 * Any git answer that cannot be read whole (a failure, a timeout, output past its bound) fails
 * the gate it was for: there is no "probably fine".
 */
import type { FeedbackBatch, FeedbackBinding, FeedbackReasonCode } from "@orrery/core";
import { feedbackPullRequestIneligibility, protectedBranchMatches, type FeedbackPullRequestFacts } from "../router.js";
import {
  publisherGitEnv,
  spawnGit,
  withScratchRepository,
  PUBLISHER_REFS,
  type FeedbackPushIntent,
  type GitResult,
  type GitRunner,
} from "./git-publisher.js";

/**
 * Paths a published diff may never touch: CI and repository automation, Orrery's config and
 * store, agent permission files, and git attributes and submodules (which can name commands).
 * Matched case-insensitively, so a variant spelling is protected too.
 */
export const FEEDBACK_PROTECTED_PATHS: readonly string[] = [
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

export const FEEDBACK_GATE_DEFAULTS = { maxFiles: 300, maxBytes: 4 * 1024 * 1024 } as const;

/**
 * The only verify assurance the gates accept: evidence bound to the exact inputs the command
 * consumed, which only the bound verify path records (#2150).
 */
export const FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE = "input-bound";

/** One verify command's result, as the run's command step recorded it. */
export interface FeedbackVerifyReceipt {
  /** The exact argv that ran. */
  argv: readonly string[];
  /** The tree object of the checkout the command ran against. */
  tree: string;
  exitCode: number;
  /**
   * What the receipt proves, as its producer recorded it. Only
   * `FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE` passes; missing, unknown or `provisional` is held.
   */
  assurance?: string;
  /** With `input-bound`: the digest of the inputs it ran on (`FeedbackVerifyInputs.work`). */
  inputs?: string;
}

/** What the run recorded, read from its artifacts by the caller. */
export interface FeedbackPublicationEvidence {
  /** One receipt per verify command that ran in the run, in the order they ran. */
  verify: readonly FeedbackVerifyReceipt[];
  /** The commit the `candidate` node made, and the parent it made it on. Absent when none. */
  candidate?: { commit: string; parent: string };
  /**
   * The verify receipts and the candidate were made from independently bound inputs (read-only
   * snapshot inputs, isolated scratch outputs), so they are publication authority. False holds the
   * push (`verify-provisional`). `feedbackRunEvidence` says true only for the bound verify path's
   * own receipts and candidate (#2150); a `provisional` or unmarked one is not.
   */
  inputsBound: boolean;
}

export interface FeedbackGateInput {
  intent: FeedbackPushIntent;
  batch: Pick<FeedbackBatch, "batchId" | "headSha" | "bindingId" | "bindingRevision" | "profileDigest" | "lane">;
  /** The binding as stored now. */
  binding: FeedbackBinding;
  /** The execution profile's digest, recomputed now from the current generation. */
  profileDigest: string;
  /** The pull request as just read from the provider. */
  pr: FeedbackPullRequestFacts;
  evidence: FeedbackPublicationEvidence;
  /**
   * The values of the secrets the daemon can read, read now. Called only for gate 6, once gates 1
   * to 5 have passed, so a push held before then opens no secret. Empty values are ignored; a
   * read that fails holds the push (`secret-in-diff`), since the scan cannot run.
   */
  secrets: () => Promise<readonly string[]>;
  /** The object directory that holds the candidate. */
  objectsDir: string;
}

export interface FeedbackGateOptions {
  scratchRoot: string;
  git?: GitRunner;
  timeoutMs?: number;
  maxFiles?: number;
  maxBytes?: number;
}

export type FeedbackGateResult = { ok: true } | { ok: false; reason: FeedbackReasonCode };

const ZERO = /^0+$/;
const OBJECT_ID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
const LINK_MODES = new Set(["120000", "160000"]);
const held = (reason: FeedbackReasonCode): FeedbackGateResult => ({ ok: false, reason });

/** `**` any run of path segments, `*` within one segment, `?` one character; case-insensitive. */
export function protectedPathMatches(path: string, pattern: string): boolean {
  let source = "";
  for (let i = 0; i < pattern.length; i++) {
    const c = pattern[i]!;
    if (pattern.startsWith("**/", i)) {
      source += "(?:.*/)?";
      i += 2;
    } else if (pattern.startsWith("/**", i) && i + 3 === pattern.length) {
      source += "(?:/.*)?";
      i += 2;
    } else if (pattern.startsWith("**", i)) {
      source += ".*";
      i += 1;
    } else if (c === "*") source += "[^/]*";
    else if (c === "?") source += "[^/]";
    else source += c.replace(/[.+^${}()|[\]\\]/g, "\\$&");
  }
  return new RegExp(`^${source}$`, "is").test(path);
}

interface DiffEntry {
  dstMode: string;
  dstBlob: string;
  path: string;
}

/** `git diff-tree -z --raw` output: `:<srcmode> <dstmode> <src> <dst> <status>\0<path>\0`... */
function parseRawDiff(raw: Buffer): DiffEntry[] | undefined {
  const fields = raw.toString("utf8").split("\0");
  if (fields.at(-1) === "") fields.pop();
  if (fields.length % 2 !== 0) return undefined;
  const entries: DiffEntry[] = [];
  for (let i = 0; i < fields.length; i += 2) {
    const m = /^:(\d{6}) (\d{6}) ([0-9a-f]+) ([0-9a-f]+) ([ACDMRTUX])\d*$/.exec(fields[i]!);
    const path = fields[i + 1]!;
    if (!m || path === "") return undefined;
    entries.push({ dstMode: m[2]!, dstBlob: m[4]!, path });
  }
  return entries;
}

/**
 * Gate 1 alone: why `evidence` is not verify authority for a binding whose verify vectors are
 * `vectors`, or `undefined` when it is. One passing receipt per vector, by its exact argv, in
 * order (`verify-failed`); the run's inputs bound (`verify-provisional`); and every receipt
 * stating `FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE` with one inputs digest (`verify-failed`). The gates use it for a new
 * intent, and publication uses it again before an open push is ever sent a second time.
 */
export function feedbackVerifyRefusal(
  evidence: FeedbackPublicationEvidence,
  vectors: readonly (readonly string[])[],
): FeedbackReasonCode | undefined {
  const sameArgv = (a: readonly string[], b: readonly string[]) =>
    a.length === b.length && a.every((arg, i) => arg === b[i]);
  if (
    evidence.verify.length !== vectors.length ||
    evidence.verify.some((v, i) => v.exitCode !== 0 || !sameArgv(v.argv, vectors[i]!))
  )
    return "verify-failed";
  // A passing receipt that is provisional is not proof of what the check read.
  if (evidence.inputsBound !== true) return "verify-provisional";
  // And each receipt must itself say it is input-bound, independently of the reader's `inputsBound`.
  if (evidence.verify.some((v) => v.assurance !== FEEDBACK_PUBLISHABLE_VERIFY_ASSURANCE)) return "verify-failed";
  // All on the same bound inputs, which each receipt names.
  const inputs = evidence.verify[0]?.inputs;
  if (!inputs || evidence.verify.some((v) => v.inputs !== inputs)) return "verify-failed";
  return undefined;
}

export async function checkFeedbackPublicationGates(
  input: FeedbackGateInput,
  options: FeedbackGateOptions,
): Promise<FeedbackGateResult> {
  const { intent, batch, binding, pr, evidence } = input;
  const maxFiles = options.maxFiles ?? FEEDBACK_GATE_DEFAULTS.maxFiles;
  const maxBytes = options.maxBytes ?? FEEDBACK_GATE_DEFAULTS.maxBytes;

  // 1. Verify: one passing, input-bound receipt per approved check, by its exact argv, in order.
  const verifyRefusal = feedbackVerifyRefusal(evidence, binding.verify);
  if (verifyRefusal) return held(verifyRefusal);

  // 2. The candidate, as recorded and as intended.
  if (!evidence.candidate) return held("no-candidate");
  if (
    intent.batchId !== batch.batchId ||
    intent.candidate !== evidence.candidate.commit ||
    evidence.candidate.parent !== batch.headSha ||
    intent.expectedHead !== batch.headSha
  )
    return held("candidate-mismatch");

  // 3. The ref: the pull request's own head branch, never the default or a protected one.
  const branch = intent.ref.slice("refs/heads/".length);
  if (
    intent.ref !== `refs/heads/${pr.headBranch}` ||
    branch === pr.defaultBranch ||
    binding.protectedBranches.some((pattern) => protectedBranchMatches(branch, pattern))
  )
    return held("protected-ref");

  // Full object ids only. They reach git through stdin, as the scratch repository's fixed refs,
  // which are all that its argv names.
  if (!OBJECT_ID.test(intent.candidate) || !OBJECT_ID.test(batch.headSha)) return held("candidate-mismatch");

  const git = options.git ?? spawnGit;
  const env = publisherGitEnv();
  const run = (repo: string, args: string[], maxOutputBytes?: number, stdin?: string): Promise<GitResult> =>
    git({
      args,
      cwd: repo,
      env,
      timeoutMs: options.timeoutMs ?? 120_000,
      ...(maxOutputBytes === undefined ? {} : { maxOutputBytes }),
      ...(stdin === undefined ? {} : { input: stdin }),
    });
  const whole = (r: GitResult) => r.code === 0 && !r.truncated;

  const content = await withScratchRepository(
    {
      scratchRoot: options.scratchRoot,
      objectsDir: input.objectsDir,
      git,
      ...(options.timeoutMs ? { timeoutMs: options.timeoutMs } : {}),
    },
    async (repo): Promise<FeedbackGateResult> => {
      // `update-ref` refuses an object the repository lacks: a missing commit is not published.
      const pinned = await run(
        repo,
        ["update-ref", "--stdin"],
        undefined,
        `update ${PUBLISHER_REFS.candidate} ${intent.candidate}\nupdate ${PUBLISHER_REFS.expected} ${batch.headSha}\n`,
      );
      if (pinned.code !== 0) return held("candidate-mismatch");
      // 2, in git: a commit with exactly the one parent.
      const commit = await run(repo, ["cat-file", "commit", PUBLISHER_REFS.candidate], 1024 * 1024);
      if (!whole(commit)) return held("candidate-mismatch");
      const header = commit.raw.subarray(0, Math.max(commit.raw.indexOf("\n\n"), 0)).toString("utf8");
      const parents = header
        .split("\n")
        .filter((line) => line.startsWith("parent "))
        .map((line) => line.slice("parent ".length));
      if (parents.length !== 1 || parents[0] !== batch.headSha) return held("candidate-mismatch");
      // 2: what was verified is what is pushed: every receipt names the candidate's tree.
      const tree = /^tree ([0-9a-f]+)$/m.exec(header)?.[1];
      if (!tree || !OBJECT_ID.test(tree) || evidence.verify.some((v) => v.tree !== tree))
        return held("candidate-mismatch");

      // 4 and 5: what changed.
      const diff = await run(
        repo,
        [
          "diff-tree",
          "-r",
          "-z",
          "--raw",
          "--no-renames",
          "--no-commit-id",
          "--no-ext-diff",
          PUBLISHER_REFS.expected,
          PUBLISHER_REFS.candidate,
        ],
        4 * 1024 * 1024,
      );
      const entries = whole(diff) ? parseRawDiff(diff.raw) : undefined;
      if (!entries) return held("candidate-mismatch");
      const patterns = [...FEEDBACK_PROTECTED_PATHS, ...binding.protectedPaths];
      for (const entry of entries) {
        if (patterns.some((pattern) => protectedPathMatches(entry.path, pattern))) return held("protected-path");
        if (LINK_MODES.has(entry.dstMode)) return held("protected-path");
      }
      if (entries.length > maxFiles) return held("diff-too-large");
      const blobs = entries.filter((entry) => !ZERO.test(entry.dstBlob));
      let total = 0;
      for (const blob of blobs) {
        const size = await run(repo, ["cat-file", "-s", blob.dstBlob]);
        const bytes = Number(size.stdout.trim());
        if (!whole(size) || !Number.isSafeInteger(bytes)) return held("diff-too-large");
        total += bytes;
        if (total > maxBytes) return held("diff-too-large");
      }

      // 6: secret values, byte for byte. Read only now; a scan that cannot run holds the push.
      let values: readonly string[];
      try {
        values = await input.secrets();
      } catch {
        return held("secret-in-diff");
      }
      const secrets = [...new Set(values.filter((s) => s !== ""))].map((s) => Buffer.from(s, "utf8"));
      const leaks = (bytes: Buffer) => secrets.some((secret) => bytes.includes(secret));
      if (secrets.length === 0) return { ok: true };
      if (leaks(commit.raw) || entries.some((entry) => leaks(Buffer.from(entry.path, "utf8"))))
        return held("secret-in-diff");
      for (const blob of blobs) {
        const body = await run(repo, ["cat-file", "blob", blob.dstBlob], maxBytes + 1);
        if (!whole(body)) return held("secret-in-diff");
        if (leaks(body.raw)) return held("secret-in-diff");
      }
      return { ok: true };
    },
  );
  if (!content.ok) return content;

  // 7. The binding and the pull request, as they are now.
  const refusal = feedbackPublicationRefusal({ batch, binding, profileDigest: input.profileDigest, pr });
  return refusal ? held(refusal) : { ok: true };
}

/**
 * Why the binding and the pull request, as they are now, no longer allow publishing `batch`, or
 * `undefined` when they do: the binding is the batch's, at its revision, enabled, with the batch's
 * profile digest also recomputed today; the pull request is the batch's and still eligible. Gate
 * 7, and what the publishers' authority checks again immediately before each write.
 */
export function feedbackPublicationRefusal(input: {
  batch: Pick<FeedbackBatch, "bindingId" | "bindingRevision" | "profileDigest" | "lane">;
  binding: FeedbackBinding | undefined;
  /** The execution profile's digest, recomputed now. */
  profileDigest: string;
  pr: FeedbackPullRequestFacts;
}): FeedbackReasonCode | undefined {
  const { batch, binding, pr } = input;
  if (
    !binding ||
    binding.bindingId !== batch.bindingId ||
    binding.revision !== batch.bindingRevision ||
    binding.repositoryId !== batch.lane.repositoryId ||
    binding.state !== "enabled" ||
    binding.profileDigest !== batch.profileDigest ||
    input.profileDigest !== batch.profileDigest
  )
    return "binding-not-current";
  if (pr.repositoryId !== batch.lane.repositoryId || pr.prNumber !== batch.lane.prNumber) return "binding-not-current";
  return feedbackPullRequestIneligibility(binding, pr);
}
