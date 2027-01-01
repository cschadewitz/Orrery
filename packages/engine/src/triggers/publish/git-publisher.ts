/**
 * The git publisher of feedback-triggered workflows (#1852, experimental flag `feedback-triggers`;
 * design section 9.4): pushes a tested candidate commit to a pull request's own branch, once,
 * through the effect outbox.
 *
 * - **Intent before effect.** The push intent is synced to the outbox before git runs. A replayed
 *   intent that is already settled returns its outcome and runs nothing.
 * - **Exact lease, never forced.** `git push --force-with-lease -- origin`, pushing the candidate
 *   to the branch, with the scratch repository's remote-tracking ref for the branch set to exactly
 *   `expectedHead`: the remote moves the ref only while it still names `expectedHead`, a
 *   compare-and-swap at the write boundary. The lease is git's only way to name an exact expected
 *   value, and it would also allow a non-fast-forward, so the push runs only when `expectedHead`
 *   is an ancestor of `candidate`; anything else is `held` (`candidate-mismatch`) and nothing is
 *   sent. No `+` refspec, no `--force`, one branch ref.
 * - **No caller value on argv.** The intent's object ids are written to fixed refs of the scratch
 *   repository through `update-ref --stdin`; the remote's URL and the push and fetch refspecs are
 *   in the child's config. Every git argument is a constant.
 * - **The token only through a one-shot credential helper.** Every process gets a fixed, small
 *   environment: no system or global config, no stored credential helper, no askpass, no hooks, no
 *   fsmonitor, no prompts, no redirects. The token is read from the caller's resolver only for a
 *   network remote, only right before a push (after the authority and the lease were checked
 *   again, and they are checked once more after it is read) or the read of an open push, and only
 *   for that call's git processes. It reaches git on
 *   a pipe at descriptor 3 of each such process, read by an inline helper that answers only a
 *   `get` for exactly the remote's protocol, host and path and ignores `store` and `erase`: never
 *   in argv, a URL, the environment, git config on disk or the repository, and any copy in git's
 *   output is replaced before the result is returned. With none, only a `file:` remote is pushed
 *   to: a push to any other is held (`publisher-secret-unavailable`) before anything is sent, and
 *   an open one is only read, without a credential.
 * - **Own scratch repository.** Git runs in a new bare repository that borrows the source's
 *   objects through `objects/info/alternates`, so no command runs under the source repository's
 *   config (its hooks, helpers or `insteadOf` rewrites), and two publishes share no state.
 * - **Reconciled by object identity.** After a failed or unacknowledged push, and for an intent
 *   found pending or uncertain, the remote ref is read: the candidate means `success`; a commit
 *   that has the candidate as an ancestor means `success` (someone pushed on top); the expected
 *   head means not applied, so the intent is pushed again (and stays `uncertain` if that fails);
 *   anything else, a deleted branch included, is `failed` with `head-moved`, never overwritten or
 *   rebased. A read that fails leaves the effect `uncertain`.
 *
 * - **Bound to the intent's destination, checked at the boundary.** The remote is never the
 *   caller's to name: `GitPushTarget.authority` is read from the current binding before the remote
 *   is contacted, and again immediately before each push. It must name the intent's own
 *   repository (by provider id) for any contact; for a push also the batch's binding revision and
 *   the intent's ref, with no refusal, and the same remote as the first read. A new intent that
 *   fails it is `held` and nothing is sent; an open one stays open (`blocked`), read but never
 *   retried. Right before each push the publisher lease is checked again too: the outbox fence
 *   (the intent replayed under the outbox's lock) and the caller's guard. A lease lost after that
 *   check cannot be seen by git; the exact lease on the remote ref bounds what a late push can do
 *   to the same candidate over the same head.
 *
 * Whether the push may happen at all (verify results, protected paths, the binding) is decided
 * before this runs, by the publisher gates; the authority re-reads only what can change between.
 */
import { spawn } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { devNull } from "node:os";
import { join } from "node:path";
import type { Writable } from "node:stream";
import {
  FeedbackEffectIntentSchema,
  OrreryError,
  systemClock,
  type Clock,
  type FeedbackEffectIntent,
  type FeedbackEffectOutcome,
  type FeedbackReasonCode,
} from "@orrery/core";
import type { EffectState, FeedbackEffectOutbox, InboxWriteOptions } from "@orrery/store";

export type FeedbackPushIntent = Extract<FeedbackEffectIntent, { kind: "push" }>;
type PushOutcome = Extract<FeedbackEffectOutcome, { kind: "push" }>;

export interface GitInvocation {
  args: readonly string[];
  cwd: string;
  env: Readonly<Record<string, string>>;
  timeoutMs: number;
  /** Stdout kept, in bytes; more is dropped and `truncated` set. Default 64 KiB. */
  maxOutputBytes?: number;
  /** Written to the child's stdin, which is otherwise closed. */
  input?: string;
  /**
   * The publish token for this one process: written, with a newline, to a pipe at the child's
   * descriptor 3 (`PUBLISHER_CREDENTIAL_FD`), which the credential helper in its environment
   * reads, then closed. Never in argv or the environment. A runner replaces any copy of it in
   * stdout and stderr.
   */
  credential?: string;
}
export interface GitResult {
  /** `null` when the process was killed or could not start. */
  code: number | null;
  stdout: string;
  /** Stdout as bytes, for content that is not text. */
  raw: Buffer;
  /** Stdout went past `maxOutputBytes`: what was kept is a prefix. */
  truncated: boolean;
  stderr: string;
  timedOut: boolean;
}
/** Runs one git process. Injected by tests; the default spawns `git` with no shell. */
export type GitRunner = (call: GitInvocation) => Promise<GitResult>;

/**
 * Where an intent may go, as trusted composition reads it now from the current binding and the
 * pull request (never from the run). Read again at every effect boundary: before the remote is
 * contacted and immediately before each push.
 */
export interface FeedbackPushAuthority {
  /** The provider repository the binding names now; `remoteUrl` was resolved for it. */
  repositoryId: number;
  /** The binding's revision now. */
  bindingRevision: number;
  /** `https://…` (or `file:` for a local remote) of `repositoryId`. Never carries credentials. */
  remoteUrl: string;
  /** The branch ref this lane may be pushed to now: the pull request's head, eligible. */
  ref?: string;
  /** Why nothing may be pushed now (a disabled binding, an ineligible pull request). */
  refusal?: FeedbackReasonCode;
}

/** What a push may use. Chosen by trusted composition from the binding and the sealed batch. */
export interface GitPushTarget {
  /** The object directory that holds the candidate (the run's repository's `objects`). */
  objectsDir: string;
  /** The binding revision the intent was decided under: the sealed batch's. */
  bindingRevision: number;
  /**
   * The current authority for `intent`, or `undefined` when there is none (the binding is gone).
   * A push needs it to name the intent's repository, `bindingRevision` and ref with no refusal;
   * a remote read needs it to name the intent's repository. Anything else fails closed.
   */
  authority: (intent: FeedbackPushIntent) => Promise<FeedbackPushAuthority | undefined>;
  /**
   * Reads the publisher token for `remoteUrl` (the authority's remote), at the moment of use: right
   * before a push, once its authority and lease were checked again, and before an open push's
   * remote is read. Never asked for a `file:` remote, which needs none. None, a resolver that
   * fails, or a value that is empty or spans lines is the same: a push is held
   * (`publisher-secret-unavailable`) with nothing sent, and an open one is only read, without one.
   */
  credential?: (remoteUrl: string) => Promise<string | undefined>;
}

export interface GitPublisherOptions {
  outbox: FeedbackEffectOutbox;
  outboxId: string;
  /** A directory the daemon owns; each publish makes and removes its own scratch repository in it. */
  scratchRoot: string;
  /** The fence and guard of every outbox write: the publisher lease. */
  writeOptions?: () => InboxWriteOptions;
  clock?: Clock;
  git?: GitRunner;
  /** Per git process; past it the process is killed and its outcome is unknown. Default 120 s. */
  timeoutMs?: number;
}

export interface PublishResult {
  state: EffectState;
  /** The settled outcome, or the `uncertain` record. Absent only while `pending`. */
  outcome?: FeedbackEffectOutcome;
  /**
   * Set when an open effect was left open because its authority failed at the effect boundary:
   * the remote was not read (another repository, no binding) or the push was not retried.
   */
  blocked?: FeedbackReasonCode;
}

/** What the current authority allows for one intent. */
type Access =
  | { level: "none"; reason: FeedbackReasonCode }
  | { level: "read"; remoteUrl: string; reason: FeedbackReasonCode }
  | { level: "write"; remoteUrl: string };

const OUTPUT_LIMIT = 64 * 1024;
const DEFAULT_TIMEOUT_MS = 120_000;
const OBJECT_ID = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/;
/** Remote branches listed at most (`ls-remote`), in bytes of output; more is a read that failed. */
const LISTING_LIMIT = 8 * 1024 * 1024;

/** The scratch repository's fixed refs: what git's argv names instead of the intent's values. */
export const PUBLISHER_REFS = {
  candidate: "refs/publisher/candidate",
  expected: "refs/publisher/expected",
  remote: "refs/publisher/remote",
} as const;

/** The child's descriptor the credential helper reads the token from (`GitInvocation.credential`). */
export const PUBLISHER_CREDENTIAL_FD = 3;

/**
 * The one-shot credential helper, inline (`!`: no file anywhere). For a `get` whose protocol, host
 * and path are exactly the remote's (`ORRERY_PUBLISH_*`, never the token) it answers with the line
 * on descriptor 3; for anything else, and for `store` and `erase`, it answers nothing, so git
 * fails without a credential. `read`, `test` and `printf` are shell builtins: the token is on no
 * process's argv.
 */
const CREDENTIAL_HELPER = [
  `!f() { test "$1" = get || exit 0; p= h= q=;`,
  `while IFS= read -r l && test -n "$l"; do case "$l" in`,
  `protocol=*) p=\${l#protocol=};; host=*) h=\${l#host=};; path=*) q=\${l#path=};; esac; done;`,
  `test "$p" = "$ORRERY_PUBLISH_PROTOCOL" && test "$h" = "$ORRERY_PUBLISH_HOST" && test "$q" = "$ORRERY_PUBLISH_PATH" || exit 0;`,
  `IFS= read -r t <&${PUBLISHER_CREDENTIAL_FD} && test -n "$t" || exit 0;`,
  `printf 'username=x-access-token\\npassword=%s\\n' "$t"; }; f`,
].join(" ");

/** Config every publisher git process runs with, on top of an empty system and global config. */
const CONTAINED_CONFIG: readonly (readonly [string, string])[] = [
  ["credential.helper", ""],
  ["core.hooksPath", devNull],
  ["core.fsmonitor", "false"],
  ["core.askPass", ""],
  ["http.followRedirects", "false"],
  ["push.recurseSubmodules", "no"],
  ["submodule.recurse", "false"],
  ["fetch.recurseSubmodules", "false"],
  ["transfer.credentialsInUrl", "die"],
  ["protocol.ext.allow", "never"],
  ["maintenance.auto", "false"],
  ["gc.auto", "0"],
];

export const spawnGit: GitRunner = (call) =>
  new Promise((resolve) => {
    const secret = call.credential;
    const child = spawn("git", call.args, {
      cwd: call.cwd,
      env: call.env,
      stdio: secret === undefined ? ["pipe", "pipe", "pipe"] : ["pipe", "pipe", "pipe", "pipe"],
    });
    // Stdin carries `input` and is closed after it, so git never waits on it.
    child.stdin.on("error", () => undefined);
    child.stdin.end(call.input ?? "");
    // The token, on its own pipe: buffered there until the helper reads it, or dropped unread.
    if (secret !== undefined) {
      const pipe = child.stdio[PUBLISHER_CREDENTIAL_FD] as Writable;
      pipe.on("error", () => undefined);
      pipe.end(`${secret}\n`);
    }
    const scrub = (text: string) => (secret ? text.split(secret).join("[redacted]") : text);
    const out: Buffer[] = [];
    const err: Buffer[] = [];
    const limit = call.maxOutputBytes ?? OUTPUT_LIMIT;
    let outSize = 0;
    let errSize = 0;
    let truncated = false;
    child.stdout.on("data", (chunk: Buffer) => {
      const room = limit - outSize;
      if (chunk.length > room) truncated = true;
      if (room > 0) out.push(chunk.subarray(0, room));
      outSize += Math.min(chunk.length, Math.max(room, 0));
    });
    child.stderr.on("data", (chunk: Buffer) => {
      if ((errSize += chunk.length) <= OUTPUT_LIMIT) err.push(chunk);
    });
    let timedOut = false;
    const timer = setTimeout(() => {
      timedOut = true;
      child.kill("SIGKILL");
    }, call.timeoutMs);
    const done = (code: number | null) => {
      clearTimeout(timer);
      const stdout = scrub(Buffer.concat(out).toString("utf8"));
      resolve({
        code: timedOut ? null : code,
        stdout,
        raw: secret === undefined ? Buffer.concat(out) : Buffer.from(stdout, "utf8"),
        truncated,
        stderr: scrub(Buffer.concat(err).toString("utf8")),
        timedOut,
      });
    };
    child.on("error", () => done(null));
    child.on("close", done);
  });

/** The environment of one publisher git process: no credential (see `credentialEnv`). */
export function publisherGitEnv(remoteUrl?: string): Record<string, string> {
  const config: (readonly [string, string])[] = [...CONTAINED_CONFIG];
  if (remoteUrl !== undefined)
    config.push(
      ["remote.origin.url", checkRemoteUrl(remoteUrl)],
      ["remote.origin.fetch", "+refs/heads/*:refs/remotes/origin/*"],
    );
  const env: Record<string, string> = {
    PATH: process.env.PATH ?? "",
    HOME: devNull,
    LANG: "C",
    LC_ALL: "C",
    GIT_CONFIG_NOSYSTEM: "1",
    GIT_CONFIG_GLOBAL: devNull,
    GIT_TERMINAL_PROMPT: "0",
    GCM_INTERACTIVE: "never",
    GIT_SSH_COMMAND: "false",
    GIT_CONFIG_COUNT: String(config.length),
  };
  config.forEach(([key, value], i) => {
    env[`GIT_CONFIG_KEY_${i}`] = key;
    env[`GIT_CONFIG_VALUE_${i}`] = value;
  });
  return env;
}

/**
 * `env` with the one-shot credential helper for `remoteUrl` (already checked), after the contained
 * config's reset of `credential.helper`: it answers only that remote's protocol, host and path, as
 * git names them (the path decoded, with no leading or trailing slash).
 */
export function credentialEnv(env: Readonly<Record<string, string>>, remoteUrl: string): Record<string, string> {
  const url = new URL(remoteUrl);
  const next = appendConfig(env, [
    ["credential.helper", CREDENTIAL_HELPER],
    ["credential.useHttpPath", "true"],
  ]);
  next.ORRERY_PUBLISH_PROTOCOL = url.protocol.slice(0, -1);
  next.ORRERY_PUBLISH_HOST = url.host;
  next.ORRERY_PUBLISH_PATH = decodeURIComponent(url.pathname).replace(/^\/+|\/+$/g, "");
  return next;
}

function appendConfig(
  env: Readonly<Record<string, string>>,
  entries: readonly (readonly [string, string])[],
): Record<string, string> {
  const next = { ...env };
  let count = Number(env.GIT_CONFIG_COUNT ?? "0");
  for (const [key, value] of entries) {
    next[`GIT_CONFIG_KEY_${count}`] = key;
    next[`GIT_CONFIG_VALUE_${count++}`] = value;
  }
  next.GIT_CONFIG_COUNT = String(count);
  return next;
}

/** Refuses a remote that could carry credentials or reach git by another transport. */
function checkRemoteUrl(url: string): string {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    throw new OrreryError("CONFIG_INVALID", "the publish remote is not a URL", { reason: "remote-url" });
  }
  let path: string | undefined;
  try {
    path = decodeURIComponent(parsed.pathname);
  } catch {
    path = undefined;
  }
  if (
    url.startsWith("-") ||
    (parsed.protocol !== "https:" && parsed.protocol !== "file:") ||
    parsed.username ||
    parsed.password ||
    parsed.search ||
    parsed.hash ||
    path === undefined ||
    [...path].some((c) => c.charCodeAt(0) < 0x20)
  )
    throw new OrreryError("CONFIG_INVALID", "the publish remote must be an https or file URL with no credentials", {
      reason: "remote-url",
    });
  return url;
}

/**
 * The intent's values that reach git's argv, checked before any git runs: full object ids and a
 * `refs/heads/` branch, none of which can read as an option. Callers may hand in anything.
 */
function checkPushIntent(intent: FeedbackPushIntent): FeedbackPushIntent {
  const parsed = FeedbackEffectIntentSchema.safeParse(intent);
  const values = [intent.candidate, intent.expectedHead, intent.ref];
  if (
    !parsed.success ||
    parsed.data.kind !== "push" ||
    values.some((value) => typeof value !== "string" || value.startsWith("-")) ||
    !OBJECT_ID.test(intent.candidate) ||
    !OBJECT_ID.test(intent.expectedHead) ||
    !intent.ref.startsWith("refs/heads/")
  )
    throw new OrreryError("INBOX_INVALID", "not a push intent the publisher accepts", { reason: "push-intent" });
  return parsed.data;
}

interface Runner {
  git: GitRunner;
  timeoutMs: number;
}

/** The publish token for one call's contacts with one network remote, as the resolver gave it. */
interface Credential {
  token: string;
  remoteUrl: string;
}

/**
 * One git process. Module-private, and kept off the class: argv is only ever built here from
 * the constants the publisher's own steps name. A credential goes to the process's helper only.
 */
function run(
  runner: Runner,
  cwd: string,
  env: Record<string, string>,
  args: string[],
  extra: { input?: string; maxOutputBytes?: number; credential?: Credential | undefined } = {},
): Promise<GitResult> {
  const { input, maxOutputBytes, credential } = extra;
  return runner.git({
    args,
    cwd,
    env: credential ? credentialEnv(env, credential.remoteUrl) : env,
    timeoutMs: runner.timeoutMs,
    ...(input === undefined ? {} : { input }),
    ...(maxOutputBytes === undefined ? {} : { maxOutputBytes }),
    ...(credential ? { credential: credential.token } : {}),
  });
}

export class GitPublisher {
  private readonly clock: Clock;
  private readonly runner: Runner;

  constructor(private readonly o: GitPublisherOptions) {
    this.clock = o.clock ?? systemClock;
    this.runner = { git: o.git ?? spawnGit, timeoutMs: o.timeoutMs ?? DEFAULT_TIMEOUT_MS };
  }

  /**
   * Publish `intent` once. A new intent is checked against the current authority and pushed; one
   * already in the outbox is returned when settled and reconciled when not (`reconcile`).
   */
  async publish(input: FeedbackPushIntent, target: GitPushTarget): Promise<PublishResult> {
    const intent = checkPushIntent(input);
    const existing = await this.o.outbox.get(this.o.outboxId, intent.effectId);
    if (existing) return this.reconcile(intent, target);
    const access = await this.access(intent, target);
    // Nothing was sent: a refusal before the intent is a held effect, visible as such.
    if (access.level !== "write") return this.hold(intent, access.reason);
    // No token yet: it is read at the push, once everything before it passed (`push`).
    return this.inScratch(target, async (repo) => {
      const env = publisherGitEnv(access.remoteUrl);
      const fits = await this.fastForward(repo, env, intent);
      const { fresh } = await this.o.outbox.recordIntent(this.o.outboxId, intent, this.write());
      if (!fresh) return this.reconcileIn(repo, env, intent, target, access);
      if (!fits) return this.settle(intent, "held", "candidate-mismatch");
      return this.push(repo, env, intent, target, access, true);
    });
  }

  /**
   * Record `intent` as refused by a publication gate or its authority, before anything is sent: the intent and a
   * `held` outcome with `reason`. An intent already settled is returned as it is; one already
   * recorded and not settled may have been pushed, so it is refused (`REVISION_STALE`).
   */
  async hold(input: FeedbackPushIntent, reason: FeedbackReasonCode): Promise<PublishResult> {
    const intent = checkPushIntent(input);
    const { fresh } = await this.o.outbox.recordIntent(this.o.outboxId, intent, this.write());
    if (!fresh) {
      // An intent that was already there may have been pushed: only a reconcile can say.
      const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
      if (view?.outcome) return { state: view.state, outcome: view.outcome };
      throw new OrreryError("REVISION_STALE", `effect ${intent.effectId} may have been sent; reconcile it`, {
        reason: "effect-unsettled",
      });
    }
    return this.settle(intent, "held", reason);
  }

  /**
   * Decide an intent the outbox holds as pending or uncertain, by reading the remote ref; push it
   * again only when the remote still names the expected head and the current authority still
   * allows exactly this push. The stored intent is decided, never the caller's copy. A settled
   * intent is returned as is; one whose authority failed is returned open, with `blocked`.
   *
   * `resendRefusal`: the caller's reason this exact candidate may not be sent again (its evidence
   * no longer passes the verify gate, say). Reconciliation still reads the remote and records what
   * it finds, so an earlier push is reported as it happened; but where nothing was applied, the
   * effect is left open with that reason as `blocked`, and nothing is pushed.
   */
  async reconcile(
    intent: FeedbackPushIntent,
    target: GitPushTarget,
    options: { resendRefusal?: FeedbackReasonCode | undefined } = {},
  ): Promise<PublishResult> {
    const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
    if (!view)
      throw new OrreryError("INBOX_INVALID", `no intent for effect ${intent.effectId}`, { reason: "effect-unknown" });
    if (view.outcome) return { state: view.state, outcome: view.outcome };
    if (view.intent.kind !== "push")
      throw new OrreryError("INBOX_INVALID", `effect ${intent.effectId} is not a push`, { reason: "effect-kind" });
    const stored = checkPushIntent(view.intent);
    const access = await this.access(stored, target);
    if (access.level === "none") return this.open(stored, access.reason);
    return this.inScratch(target, (repo) =>
      this.reconcileIn(repo, publisherGitEnv(access.remoteUrl), stored, target, access, options.resendRefusal),
    );
  }

  private async reconcileIn(
    repo: string,
    env: Record<string, string>,
    intent: FeedbackPushIntent,
    target: GitPushTarget,
    access: Exclude<Access, { level: "none" }>,
    resendRefusal?: FeedbackReasonCode,
  ): Promise<PublishResult> {
    const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
    if (view?.outcome) return { state: view.state, outcome: view.outcome };
    // The open push's remote is read with the publish token, read now; with none, it is read
    // without one and never sent again.
    const read = await this.credential(target, access.remoteUrl);
    await this.pin(repo, env, intent);
    const decided = await this.decide(repo, env, intent, read === "unavailable" ? undefined : read);
    if (decided !== "not-applied") return decided;
    // Not applied, and the caller refuses a resend: read only, left open with why.
    const refusal = resendRefusal ?? (read === "unavailable" ? "publisher-secret-unavailable" : undefined);
    if (refusal) return this.open(intent, refusal);
    // Not applied: a retry is a new write, and needs the authority a first push would.
    if (access.level !== "write") return this.open(intent, access.reason);
    if (!(await this.fastForward(repo, env, intent))) return this.settle(intent, "held", "candidate-mismatch");
    return this.push(repo, env, intent, target, access, false);
  }

  /**
   * The current authority for `intent`, compared with the intent's own identity: its repository
   * (any remote contact), and for a push also the batch's binding revision and its ref.
   */
  private async access(intent: FeedbackPushIntent, target: GitPushTarget): Promise<Access> {
    const now = await target.authority(intent);
    if (!now) return { level: "none", reason: "binding-not-current" };
    if (now.repositoryId !== intent.lane.repositoryId) return { level: "none", reason: "repository-mismatch" };
    const remoteUrl = checkRemoteUrl(now.remoteUrl);
    if (now.refusal) return { level: "read", remoteUrl, reason: now.refusal };
    if (now.bindingRevision !== target.bindingRevision)
      return { level: "read", remoteUrl, reason: "binding-not-current" };
    if (now.ref !== intent.ref) return { level: "read", remoteUrl, reason: "protected-ref" };
    return { level: "write", remoteUrl };
  }

  /** An open effect left open, with why its authority failed. */
  private async open(intent: FeedbackPushIntent, blocked: FeedbackReasonCode): Promise<PublishResult> {
    const view = await this.o.outbox.get(this.o.outboxId, intent.effectId);
    if (view?.outcome) return { state: view.state, outcome: view.outcome };
    return { state: view?.state ?? "pending", ...(view?.uncertain ? { outcome: view.uncertain } : {}), blocked };
  }

  /**
   * At the push boundary: the authority read again, unchanged and still allowing this push, and
   * the publisher lease still held: the outbox fence (checked by replaying the intent under the
   * outbox's lock) and the caller's guard. A refusal throws or returns why; nothing is sent.
   */
  private async mayPush(
    intent: FeedbackPushIntent,
    target: GitPushTarget,
    granted: Extract<Access, { level: "write" }>,
  ): Promise<FeedbackReasonCode | undefined> {
    const now = await this.access(intent, target);
    if (now.level !== "write") return now.reason;
    if (now.remoteUrl !== granted.remoteUrl) return "repository-mismatch";
    const options = this.write();
    await this.o.outbox.recordIntent(this.o.outboxId, intent, options);
    await options.guard?.();
    return undefined;
  }

  /**
   * The publish token for this call's contacts with `remoteUrl`, read now from the target's
   * resolver. `undefined` for a `file:` remote, which needs none and is never asked for one.
   * `unavailable` for a network remote with none: the resolver gave none or failed (its error is
   * dropped: it may name what it read), or gave a value git's helper could not be handed, or the
   * platform cannot hand one.
   */
  private async credential(target: GitPushTarget, remoteUrl: string): Promise<Credential | undefined | "unavailable"> {
    if (remoteUrl.startsWith("file:")) return undefined;
    // On Windows a child's extra descriptor is no pipe the helper's shell can read: none, and
    // nothing is opened (the v1 profile is Linux only).
    if (process.platform === "win32") return "unavailable";
    let token: string | undefined;
    try {
      token = await target.credential?.(remoteUrl);
    } catch {
      return "unavailable";
    }
    if (typeof token !== "string" || token === "" || /[\0\r\n]/.test(token)) return "unavailable";
    return { token, remoteUrl };
  }

  /**
   * Push `intent` with the exact lease. `fresh`: this call recorded the intent, so nothing was
   * sent under it, and a refusal at the boundary is `held`; otherwise the effect stays open. The
   * token is read only here, after the authority and the lease were checked again (a push refused
   * there opens no secret), and both are checked a last time after it is read, before git starts.
   */
  private async push(
    repo: string,
    env: Record<string, string>,
    intent: FeedbackPushIntent,
    target: GitPushTarget,
    granted: Extract<Access, { level: "write" }>,
    fresh: boolean,
  ): Promise<PublishResult> {
    // The lease's expected value is the remote-tracking ref of the scratch repository's only
    // remote, set to exactly the expected head: no caller value is ever an option on argv.
    const tracking = `refs/remotes/origin/${intent.ref.slice("refs/heads/".length)}`;
    const set = await run(this.runner, repo, env, ["update-ref", "--stdin"], {
      input: `update ${tracking} ${intent.expectedHead}\n`,
    });
    if (set.code !== 0) throw new OrreryError("INTERNAL", "could not set the publisher's lease", { reason: "scratch" });
    const refused = await this.mayPush(intent, target, granted);
    if (refused) return fresh ? this.settle(intent, "held", refused) : this.open(intent, refused);
    const credential = await this.credential(target, granted.remoteUrl);
    // A push to a network remote with no credential is never sent.
    if (credential === "unavailable") {
      const reason = "publisher-secret-unavailable" as const;
      return fresh ? this.settle(intent, "held", reason) : this.open(intent, reason);
    }
    // The token was read while nothing held the authority still: the binding revision, the ref,
    // the remote and the lease are checked once more before git starts, and the token dropped if
    // any changed.
    if (credential !== undefined) {
      const changed = await this.mayPush(intent, target, granted);
      if (changed) return fresh ? this.settle(intent, "held", changed) : this.open(intent, changed);
    }
    const result = await run(
      this.runner,
      repo,
      this.refspecEnv(env, { push: `${PUBLISHER_REFS.candidate}:${intent.ref}` }),
      ["push", "--porcelain", "--no-verify", "--no-follow-tags", "--no-signed", "--force-with-lease", "--", "origin"],
      { credential },
    );
    if (result.code === 0) return this.settle(intent, "success", undefined, intent.candidate);
    // Refused, failed or unacknowledged: what happened is read from the remote, never guessed.
    const decided = await this.decide(repo, env, intent, credential);
    return decided === "not-applied" ? this.settle(intent, "uncertain", "effect-uncertain") : decided;
  }

  /** The remote ref, by object identity. `not-applied` while it still names the expected head. */
  private async decide(
    repo: string,
    env: Record<string, string>,
    intent: FeedbackPushIntent,
    credential: Credential | undefined,
  ): Promise<PublishResult | "not-applied"> {
    // Every branch: a pattern would put the caller's ref on argv. Too many to read is a failed read.
    const listed = await run(this.runner, repo, env, ["ls-remote", "--refs", "--heads", "--", "origin"], {
      maxOutputBytes: LISTING_LIMIT,
      credential,
    });
    if (listed.code !== 0 || listed.truncated) return this.settle(intent, "uncertain", "effect-uncertain");
    const lines = listed.stdout.split("\n").filter(Boolean);
    const match = lines.map((line) => line.split("\t")).filter(([, name]) => name === intent.ref);
    if (match.length > 1 || (match[0] && !OBJECT_ID.test(match[0][0] ?? "")))
      return this.settle(intent, "uncertain", "effect-uncertain");
    const remote = match[0]?.[0];
    if (remote === intent.candidate) return this.settle(intent, "success", undefined, remote);
    if (remote === intent.expectedHead) return "not-applied";
    if (remote === undefined) return this.settle(intent, "failed", "head-moved");
    // Something else: the candidate may be under it (pushed, then built on). Fetch it to see.
    const fetched = await run(
      this.runner,
      repo,
      this.refspecEnv(env, { fetch: `+${intent.ref}:${PUBLISHER_REFS.remote}` }),
      ["fetch", "--no-tags", "--no-write-fetch-head", "--no-recurse-submodules", "--", "origin"],
      { credential },
    );
    if (fetched.code !== 0) return this.settle(intent, "uncertain", "effect-uncertain");
    const named = await run(this.runner, repo, env, [
      "rev-parse",
      "--verify",
      "--quiet",
      `${PUBLISHER_REFS.remote}^{commit}`,
    ]);
    // The ref may have moved again since the read: decide on the commit fetched, whatever it is.
    const head = named.stdout.trim();
    if (named.code !== 0 || !OBJECT_ID.test(head)) return this.settle(intent, "uncertain", "effect-uncertain");
    if (head === intent.candidate) return this.settle(intent, "success", undefined, head);
    if (head === intent.expectedHead) return "not-applied";
    const under = await run(this.runner, repo, env, [
      "merge-base",
      "--is-ancestor",
      PUBLISHER_REFS.candidate,
      PUBLISHER_REFS.remote,
    ]);
    if (under.code === 0) return this.settle(intent, "success", undefined, head);
    if (under.code === 1) return this.settle(intent, "failed", "head-moved");
    return this.settle(intent, "uncertain", "effect-uncertain");
  }

  /**
   * Name the intent's commits in the scratch repository's fixed refs, which every later command
   * reads instead of the values. `update-ref` refuses an object the repository lacks: that ref is
   * then missing, and whatever reads it fails.
   */
  private async pin(repo: string, env: Record<string, string>, intent: FeedbackPushIntent): Promise<void> {
    await run(this.runner, repo, env, ["update-ref", "--stdin"], {
      input: `update ${PUBLISHER_REFS.candidate} ${intent.candidate}\n`,
    });
    await run(this.runner, repo, env, ["update-ref", "--stdin"], {
      input: `update ${PUBLISHER_REFS.expected} ${intent.expectedHead}\n`,
    });
  }

  /** Whether pushing `candidate` over `expectedHead` is a fast-forward of commits we hold. */
  private async fastForward(repo: string, env: Record<string, string>, intent: FeedbackPushIntent): Promise<boolean> {
    await this.pin(repo, env, intent);
    const present = await run(this.runner, repo, env, ["cat-file", "-e", `${PUBLISHER_REFS.candidate}^{commit}`]);
    if (present.code !== 0) return false;
    const under = await run(this.runner, repo, env, [
      "merge-base",
      "--is-ancestor",
      PUBLISHER_REFS.expected,
      PUBLISHER_REFS.candidate,
    ]);
    return under.code === 0 && intent.expectedHead !== intent.candidate;
  }

  /** `env` with the remote's fetch or push refspec replaced: refspecs never go on argv. */
  private refspecEnv(env: Record<string, string>, refspecs: { fetch?: string; push?: string }): Record<string, string> {
    const next = { ...env };
    const count = Number(env.GIT_CONFIG_COUNT ?? "0");
    let added = count;
    for (const [key, value] of Object.entries(refspecs)) {
      if (value === undefined) continue;
      const name = `remote.origin.${key}`;
      const at = [...Array(count).keys()].find((i) => env[`GIT_CONFIG_KEY_${i}`] === name);
      const i = at ?? added++;
      next[`GIT_CONFIG_KEY_${i}`] = name;
      next[`GIT_CONFIG_VALUE_${i}`] = value;
    }
    next.GIT_CONFIG_COUNT = String(added);
    return next;
  }

  private async settle(
    intent: FeedbackPushIntent,
    outcome: PushOutcome["outcome"],
    reason?: FeedbackReasonCode,
    remoteHead?: string,
  ): Promise<PublishResult> {
    const record: PushOutcome = {
      v: 1,
      kind: "push",
      effectId: intent.effectId,
      outcome,
      ...(reason === undefined ? {} : { reason }),
      ...(remoteHead === undefined ? {} : { remoteHead }),
      at: this.clock.isoNow(),
    };
    const stored = await this.o.outbox.recordOutcome(this.o.outboxId, record, this.write());
    if (stored.outcome.outcome === "uncertain") return { state: "uncertain", outcome: stored.outcome };
    return { state: stored.outcome.outcome, outcome: stored.outcome };
  }

  private write(): InboxWriteOptions {
    return this.o.writeOptions?.() ?? {};
  }

  private inScratch<T>(target: GitPushTarget, work: (repo: string) => Promise<T>): Promise<T> {
    return withScratchRepository(
      {
        scratchRoot: this.o.scratchRoot,
        objectsDir: target.objectsDir,
        git: this.runner.git,
        timeoutMs: this.runner.timeoutMs,
      },
      work,
    );
  }
}

/**
 * Run `work` in a new bare repository under `scratchRoot` that borrows `objectsDir` through
 * `objects/info/alternates`, and remove it afterwards. Nothing runs under the source's config.
 */
export async function withScratchRepository<T>(
  o: { scratchRoot: string; objectsDir: string; git?: GitRunner; timeoutMs?: number },
  work: (repo: string) => Promise<T>,
): Promise<T> {
  if (/[\r\n]/.test(o.objectsDir))
    throw new OrreryError("CONFIG_INVALID", "the source object directory spans lines", { reason: "objects-dir" });
  await mkdir(o.scratchRoot, { recursive: true, mode: 0o700 });
  const repo = await mkdtemp(join(o.scratchRoot, "git-"));
  try {
    const init = await (o.git ?? spawnGit)({
      args: ["init", "--bare", "--quiet", "--template="],
      cwd: repo,
      env: publisherGitEnv(),
      timeoutMs: o.timeoutMs ?? DEFAULT_TIMEOUT_MS,
    });
    if (init.code !== 0)
      throw new OrreryError("INTERNAL", "could not prepare the publisher's scratch repository", { reason: "scratch" });
    await mkdir(join(repo, "objects", "info"), { recursive: true });
    await writeFile(join(repo, "objects", "info", "alternates"), `${o.objectsDir}\n`);
    return await work(repo);
  } finally {
    await rm(repo, { recursive: true, force: true, maxRetries: 3 });
  }
}
