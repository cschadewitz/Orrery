/**
 * `orrery hooks` (#1934, #1945; experimental flag `hooks`; docs/hooks.md "The `orrery hooks` CLI"):
 * list, show, trust, revoke, test, logs and validate hooks from a terminal, with or without a
 * running daemon.
 *
 * Each subcommand uses the daemon's hook method (protocol 2.130-2.134) when the daemon offers it,
 * and otherwise this workspace's store, as the OS user who owns it (`hooks-client.ts` says exactly
 * when). `test` is the daemon's only. `validate` is offline: it reads a configuration file and
 * names each problem by its path.
 *
 * Trust is two steps, so that what is trusted is exactly what the owner looked at. `hooks trust
 * <ref>` alone, and `hooks pending` (or `hooks trust --pending`) for every hook not trusted now,
 * show the review (the definition digest, the program's real path and digest, the interpreter's
 * path). At a terminal each review asks for a yes before it trusts exactly those digests; anywhere
 * else nothing is trusted and the command that trusts exactly that is printed. That command names
 * the digests (`--definition`, `--program`, `--interpreter`), and the store refuses it
 * (`REVISION_STALE`) if the definition or the program's bytes have changed since. Nothing trusts
 * several hooks at once.
 *
 * Everything printed is parsed from the protocol's strict schemas first: ids, references, states,
 * attempt numbers, times, digests and fixed codes. Never an envelope, a hook's stdout or stderr, or
 * a reason a hook wrote; an answer carrying anything else is refused, not shown.
 */
import { readFile } from "node:fs/promises";
import { isAbsolute, resolve } from "node:path";
import readline from "node:readline/promises";
import { parse as parseYaml } from "yaml";
import {
  daemonHooks,
  featureEnabled,
  formatValidationIssues,
  HOOK_TIMEOUT_SECONDS,
  hookLoadIssues,
  loadWorkflows,
  OrreryError,
  workflowHooks,
  HOOKS_OFF_MESSAGE,
  setProcessOptIns,
} from "@orrery/core";
import {
  HOOK_DELIVERIES_LIMIT,
  HOOKS_DELIVERIES_LIST_METHOD,
  HOOKS_GET_METHOD,
  HOOKS_LIST_METHOD,
  HOOKS_REVOKE_METHOD,
  HOOKS_TEST_METHOD,
  hooksJobObjectKnown,
  PROTOCOL_VERSION,
  HOOKS_TRUST_METHOD,
  HookTestFixtureSchema,
  HooksDeliveriesListParamsSchema,
  HooksDeliveriesListResultSchema,
  HooksGetParamsSchema,
  HooksGetResultSchema,
  HooksListParamsSchema,
  HooksListResultSchema,
  HooksRevokeParamsSchema,
  HooksRevokeResultSchema,
  HooksTestParamsSchema,
  HooksTestResultSchema,
  HooksTrustParamsSchema,
  HooksTrustResultSchema,
  type HookDeliveryView,
  type HookTrustReviewView,
  type HookTrustView,
  type HookView,
  type HooksTrustParams,
  type ProtocolVersion,
} from "@orrery/protocol";
import { loadConfig, releaseAssets, workspaceOptIns } from "../bootstrap.js";
import { connectHooks, httpTransport, type DaemonTransport, type HooksBackend } from "./hooks-client.js";
import type { CommandContext } from "./index.js";

export const HOOKS_HELP =
  "hooks list|show|pending|trust|revoke|test|logs|validate ...  Manage and debug hooks (experimental, flag hooks): through the daemon, or on this workspace's store when none answers.";

export const HOOKS_USAGE = `Experimental: needs "experimental: { hooks: true }" in orrery.config.yaml (or
ORRERY_EXPERIMENTAL=hooks).

  hooks list [--event e] [--scope daemon|workflow|node] [--workflow id] [--json]
                           every declared hook: trust state and last delivery
  hooks show <ref> [--json]
  hooks pending [--json]   review every hook not trusted now (also: hooks trust --pending)
  hooks trust <ref> [--json]
                           review one hook; at a terminal, asks before trusting exactly that
  hooks trust <ref> --definition <digest> [--program <digest>] [--interpreter <path>]
                           trust exactly what the review showed; refused if it has changed since
  hooks revoke <ref> [--json]
                           end trust in a hook; every run sees it at its next hook call
  hooks test <ref> (--fixture <file> | --from-run <runId> --seq <n> [--index <i>]) [--yes] [--json]
                           run a trusted hook once through the daemon and report its decision;
                           nothing is applied or recorded, but the real program runs and may have
                           external effects. Asks first unless --yes.
  hooks logs [--run id] [--hook ref] [--state s] [--limit n] [--follow] [--json]
                           deliveries: ids, states, attempts, fixed codes and times only.
                           --follow polls until Ctrl-C.
  hooks validate [file] [--json]
                           check a configuration file offline; each problem by its path

A reference is daemon/<id>, workflow/<workflowId>/<id> or node/<workflowId>/<nodeId>/<id>.
--host/--port or ORRERY_DAEMON_URL choose the daemon (default 127.0.0.1:6722). With no daemon
at the default address (or one with hooks off), list, show, pending, trust, revoke and logs act
on this workspace's store as its owner; --local does so always. A named daemon is the only
target: if it does not answer or lacks hooks, the command fails. test needs a daemon that offers it.
Saving or applying a configuration never trusts a hook. Trusting copies the program's bytes
into the store; that copy is what runs. Each trust and revoke is audited.
`;

/** What the command takes from outside: the daemon, the terminal and the clock. Tests replace them. */
export interface HooksDeps {
  /** The daemon's address. */
  readonly url: string;
  /** The address was named (`--host`, `--port`, `ORRERY_DAEMON_URL`). */
  readonly explicit?: boolean;
  readonly transport?: DaemonTransport;
  /** Opens this workspace's store side (default: the real store). Tests replace it. */
  readonly openStore?: (ctx: CommandContext) => Promise<HooksBackend>;
  /** Asks a yes/no question at a terminal; `null` when there is none (nothing is ever assumed yes). */
  readonly confirm?: ((question: string) => Promise<boolean>) | null;
  /** Ends `logs --follow` (default: Ctrl-C or SIGTERM). */
  readonly signal?: AbortSignal;
  /** `logs --follow`'s poll interval. */
  readonly pollMs?: number;
}

/** A yes/no question at a terminal, or `null` when stdin or stdout is not one. */
function terminalConfirm(): ((question: string) => Promise<boolean>) | null {
  if (!process.stdin.isTTY || !process.stdout.isTTY) return null;
  return async (question) => {
    const rl = readline.createInterface({ input: process.stdin, output: process.stdout });
    try {
      return /^y(es)?$/i.test((await rl.question(`${question} [y/N] `)).trim());
    } finally {
      rl.close();
    }
  };
}

const str = (ctx: CommandContext, flag: string): string | undefined =>
  typeof ctx.flags[flag] === "string" ? ctx.flags[flag] : undefined;

/** A protocol schema, as far as this file uses one. */
interface Schema<T> {
  safeParse(value: unknown): { success: true; data: T } | { success: false; error: unknown };
}

/** Parameters checked against the method's schema; problems by path, never by value. */
function params<T>(schema: Schema<T>, value: unknown, what: string): T {
  const parsed = schema.safeParse(value);
  if (parsed.success) return parsed.data;
  const issues = formatValidationIssues(parsed.error) ?? [];
  throw new OrreryError(
    "CONFIG_INVALID",
    `${what}: ${issues.map((issue) => `${issue.path || "(top)"}: ${issue.message}`).join("; ")}`,
  );
}

/** An answer read through the protocol's strict schema: anything it does not define is refused, unseen. */
async function ask<T>(
  backend: HooksBackend,
  method: string,
  value: unknown,
  schema: Schema<T>,
  options?: { timeoutMs?: number },
): Promise<T> {
  const answer = await backend.call(method, value, options);
  const parsed = schema.safeParse(answer);
  if (!parsed.success)
    throw new OrreryError(
      "NOT_SUPPORTED",
      `the answer to '${method}' from ${backend.where} is not one this CLI reads; nothing of it is shown`,
    );
  return parsed.data;
}

function trustWords(trust: HookTrustView): string {
  if (trust.state === "trusted") return "trusted";
  if (trust.state === "unknown") return "not trusted (unknown: the trust store could not be read)";
  return `not trusted (${trust.reason})`;
}

/** The review of one hook, and the command that trusts exactly it. */
function showReview(out: (line: string) => void, review: HookTrustReviewView, command: boolean): void {
  out(`  definition   ${review.definitionDigest}`);
  if (review.programPath) out(`  program      ${review.programPath}  ${review.programDigest ?? ""}`.trimEnd());
  if (review.interpreterPath) out(`  interpreter  ${review.interpreterPath}`);
  if (!command) return;
  const words = [
    "orrery hooks trust",
    review.hookRef,
    `--definition ${review.definitionDigest}`,
    ...(review.programDigest ? [`--program ${review.programDigest}`] : []),
    ...(review.interpreterPath ? [`--interpreter ${JSON.stringify(review.interpreterPath)}`] : []),
  ];
  out(`  to trust it: ${words.join(" ")}`);
}

/** The digests a trust request names, or `undefined` when it names none (a review). */
function reviewedFlags(ctx: CommandContext): HooksTrustParams["reviewed"] {
  const definitionDigest = str(ctx, "definition");
  const programDigest = str(ctx, "program");
  const interpreterPath = str(ctx, "interpreter");
  if (definitionDigest === undefined) {
    if (programDigest !== undefined || interpreterPath !== undefined)
      throw new OrreryError("CONFIG_INVALID", "--program and --interpreter go with the --definition that was reviewed");
    return undefined;
  }
  return {
    definitionDigest,
    ...(programDigest !== undefined ? { programDigest } : {}),
    ...(interpreterPath !== undefined ? { interpreterPath } : {}),
  };
}

function reviewedOf(review: HookTrustReviewView): NonNullable<HooksTrustParams["reviewed"]> {
  return {
    definitionDigest: review.definitionDigest,
    ...(review.programDigest ? { programDigest: review.programDigest } : {}),
    ...(review.interpreterPath ? { interpreterPath: review.interpreterPath } : {}),
  };
}

function undeclared(ctx: CommandContext, backend: HooksBackend, ref: string): number {
  ctx.err(
    backend.kind === "store"
      ? `no hook ${ref} is declared in this workspace's configuration or workflows`
      : `no hook ${ref} is declared in the configuration ${backend.where} runs`,
  );
  return 1;
}

/** An `OrreryError` as one line; anything else propagates. */
function refusal(error: unknown): OrreryError {
  if (error instanceof OrreryError) return error;
  throw error;
}

class HooksCli {
  private readonly json: boolean;
  private readonly confirm: ((question: string) => Promise<boolean>) | null;
  private readonly transport: DaemonTransport;

  constructor(
    private readonly ctx: CommandContext,
    private readonly deps: HooksDeps,
  ) {
    this.json = ctx.flags.json === true;
    // Never a prompt in --json mode: its output is for a program.
    this.confirm = this.json ? null : deps.confirm === undefined ? terminalConfirm() : deps.confirm;
    this.transport = deps.transport ?? httpTransport(ctx, deps.url);
  }

  private connect(methods: string[], storeAllowed = true): Promise<HooksBackend> {
    return connectHooks(
      this.ctx,
      methods,
      {
        transport: this.transport,
        explicit: this.deps.explicit === true,
        local: this.ctx.flags.local === true,
        note: (line) => this.ctx.err(line),
        openStore: this.deps.openStore,
      },
      { storeAllowed },
    );
  }

  private print(value: unknown): void {
    this.ctx.out(JSON.stringify(value, null, 2));
  }

  async list(): Promise<number> {
    const query = params(
      HooksListParamsSchema,
      {
        ...(str(this.ctx, "event") ? { event: str(this.ctx, "event") } : {}),
        ...(str(this.ctx, "scope") ? { scope: str(this.ctx, "scope") } : {}),
        ...(str(this.ctx, "workflow") ? { workflowId: str(this.ctx, "workflow") } : {}),
      },
      "hooks list",
    );
    const backend = await this.connect([HOOKS_LIST_METHOD]);
    const result = await ask(backend, HOOKS_LIST_METHOD, query, HooksListResultSchema);
    if (this.json) {
      this.print(result);
      return 0;
    }
    if (!result.hooks.length) {
      this.ctx.out(Object.keys(query).length ? "no declared hook matches" : "no hook is declared");
      return 0;
    }
    const width = Math.max(...result.hooks.map((hook) => hook.hookRef.length));
    for (const hook of result.hooks) this.ctx.out(listLine(hook, width));
    return 0;
  }

  async show(ref: string): Promise<number> {
    const query = params(HooksGetParamsSchema, { hookRef: ref }, "hooks show");
    const backend = await this.connect([HOOKS_GET_METHOD]);
    const result = await ask(backend, HOOKS_GET_METHOD, query, HooksGetResultSchema);
    if (this.json) {
      this.print(result);
      return result.hook ? 0 : 1;
    }
    if (!result.hook) return undeclared(this.ctx, backend, ref);
    for (const line of showLines(result.hook)) this.ctx.out(line);
    return 0;
  }

  /** One hook's review, or the refusal that says why it cannot be trusted. */
  private async review(backend: HooksBackend, ref: string): Promise<HookTrustReviewView | OrreryError> {
    try {
      const result = await ask(
        backend,
        HOOKS_TRUST_METHOD,
        params(HooksTrustParamsSchema, { hookRef: ref }, "hooks trust"),
        HooksTrustResultSchema,
      );
      if (result.trusted)
        // A daemon that trusted without `reviewed` broke the two-step contract: say so, show nothing.
        throw new OrreryError("NOT_SUPPORTED", `${backend.where} answered a review with a trust`);
      return result.review;
    } catch (error) {
      return refusal(error);
    }
  }

  /** Trust exactly `reviewed`. `shown`, when there is one, is the review the owner just saw. */
  private async trustExactly(
    backend: HooksBackend,
    ref: string,
    reviewed: NonNullable<HooksTrustParams["reviewed"]>,
    shown: HookTrustReviewView | undefined,
  ): Promise<number> {
    let result;
    try {
      result = await ask(
        backend,
        HOOKS_TRUST_METHOD,
        params(HooksTrustParamsSchema, { hookRef: ref, reviewed }, "hooks trust"),
        HooksTrustResultSchema,
      );
    } catch (error) {
      const refused = refusal(error);
      this.ctx.err(`not trusted ${ref}: ${refused.message}`);
      if (refused.code === "REVISION_STALE")
        this.ctx.err(`  it changed since it was reviewed; review it again: orrery hooks trust ${ref}`);
      return 1;
    }
    if (!result.trusted) {
      this.ctx.err(`not trusted ${ref}: ${backend.where} answered with a review`);
      return 1;
    }
    if (this.json) {
      this.print(result);
      return 0;
    }
    this.ctx.out(`trusted ${result.hookRef}`);
    if (result.programDigest) {
      const path = shown && shown.programDigest === result.programDigest ? shown.programPath : undefined;
      this.ctx.out(`  program      ${path ? `${path}  ` : ""}${result.programDigest}`);
    }
    if (reviewed.interpreterPath) this.ctx.out(`  interpreter  ${reviewed.interpreterPath}`);
    return 0;
  }

  async trust(ref: string): Promise<number> {
    const reviewed = reviewedFlags(this.ctx);
    params(HooksGetParamsSchema, { hookRef: ref }, "hooks trust");
    if (reviewed) {
      // The flags are the confirmation. The review is read only to name the program's path.
      const backend = await this.connect([HOOKS_TRUST_METHOD]);
      const shown = await this.review(backend, ref);
      return this.trustExactly(backend, ref, reviewed, shown instanceof OrreryError ? undefined : shown);
    }
    const backend = await this.connect([HOOKS_GET_METHOD, HOOKS_TRUST_METHOD]);
    const { hook } = await ask(backend, HOOKS_GET_METHOD, { hookRef: ref }, HooksGetResultSchema);
    if (!hook) return undeclared(this.ctx, backend, ref);
    const review = await this.review(backend, ref);
    if (this.json) {
      this.print(
        review instanceof OrreryError
          ? { hook, error: { code: review.code, message: review.message } }
          : { hook, review },
      );
      return 1;
    }
    this.ctx.out(`${hook.hookRef}  ${trustWords(hook.trust)}`);
    return (await this.offer(backend, hook, review)) === "trusted" ? 0 : 1;
  }

  /** Shows a review and, at a terminal, asks before trusting exactly it. */
  private async offer(
    backend: HooksBackend,
    hook: HookView,
    review: HookTrustReviewView | OrreryError,
  ): Promise<"trusted" | "not"> {
    if (review instanceof OrreryError) {
      this.ctx.out(`  cannot be trusted: ${review.message}`);
      return "not";
    }
    showReview(this.ctx.out, review, this.confirm === null);
    if (!this.confirm) return "not";
    if (!(await this.confirm(`Trust ${hook.hookRef}: exactly the definition and program above?`))) {
      this.ctx.out(`  trusted nothing`);
      return "not";
    }
    return (await this.trustExactly(backend, hook.hookRef, reviewedOf(review), review)) === 0 ? "trusted" : "not";
  }

  async pending(): Promise<number> {
    const backend = await this.connect([HOOKS_LIST_METHOD, HOOKS_TRUST_METHOD]);
    const { hooks, asOf } = await ask(backend, HOOKS_LIST_METHOD, {}, HooksListResultSchema);
    const waiting = hooks.filter((hook) => hook.trust.state !== "trusted");
    if (this.json) {
      const entries = [];
      for (const hook of waiting) {
        const review = await this.review(backend, hook.hookRef);
        entries.push(
          review instanceof OrreryError
            ? { hook, error: { code: review.code, message: review.message } }
            : { hook, review },
        );
      }
      this.print({ hooks: entries, asOf });
      return 0;
    }
    if (!waiting.length) {
      this.ctx.out("no hook is waiting for trust");
      return 0;
    }
    for (const hook of waiting) {
      this.ctx.out(`${hook.hookRef}  ${trustWords(hook.trust)}`);
      await this.offer(backend, hook, await this.review(backend, hook.hookRef));
    }
    return 0;
  }

  async revoke(ref: string): Promise<number> {
    const query = params(HooksRevokeParamsSchema, { hookRef: ref }, "hooks revoke");
    const backend = await this.connect([HOOKS_REVOKE_METHOD]);
    const result = await ask(backend, HOOKS_REVOKE_METHOD, query, HooksRevokeResultSchema);
    if (this.json) this.print(result);
    else if (result.revoked) this.ctx.out(`revoked ${ref}`);
    else this.ctx.err(`${ref} was not trusted`);
    return result.revoked ? 0 : 1;
  }

  async test(ref: string): Promise<number> {
    const fixtureFile = str(this.ctx, "fixture");
    const fromRun = str(this.ctx, "from-run");
    if ((fixtureFile === undefined) === (fromRun === undefined))
      throw new OrreryError(
        "CONFIG_INVALID",
        "hooks test needs exactly one of --fixture <file> and --from-run <runId>",
      );
    let query;
    if (fixtureFile !== undefined) {
      const file = isAbsolute(fixtureFile) ? fixtureFile : resolve(this.ctx.cwd, fixtureFile);
      let raw: unknown;
      try {
        const text = await readFile(file, "utf8");
        raw = /\.ya?ml$/i.test(file) ? parseYaml(text) : JSON.parse(text);
      } catch {
        // Not the parser's message: it can quote the file.
        throw new OrreryError("CONFIG_INVALID", `--fixture ${fixtureFile} cannot be read as JSON or YAML`);
      }
      const fixture = params(HookTestFixtureSchema, raw, `--fixture ${fixtureFile}`);
      query = params(HooksTestParamsSchema, { hookRef: ref, fixture }, "hooks test");
    } else {
      const number = (flag: string): number | undefined => {
        const value = str(this.ctx, flag);
        if (value === undefined) return undefined;
        if (!/^\d+$/.test(value)) throw new OrreryError("CONFIG_INVALID", `--${flag} must be a whole number`);
        return Number(value);
      };
      const seq = number("seq");
      if (seq === undefined)
        throw new OrreryError("CONFIG_INVALID", "--from-run needs --seq <n>: the event's place in the run's log");
      const index = number("index");
      query = params(
        HooksTestParamsSchema,
        { hookRef: ref, recorded: { runId: fromRun, seq, ...(index === undefined ? {} : { index }) } },
        "hooks test",
      );
    }
    let backend: HooksBackend;
    try {
      backend = await this.connect([HOOKS_TEST_METHOD], false);
    } catch (error) {
      const refused = refusal(error);
      throw new OrreryError(
        refused.code,
        `${refused.message}. A hook test runs only through a daemon that offers hooks.test; there is no ` +
          "test on the store alone. When it runs, it runs the hook's real program, which may have external effects.",
      );
    }
    this.ctx.err(
      `A test runs ${ref}'s real program on the daemon's host, outside any agent sandbox. It may have ` +
        "external effects (files, the network, other services). Its decision is reported, never applied, " +
        "and nothing is recorded.",
    );
    if (this.ctx.flags.yes !== true) {
      if (!this.confirm)
        throw new OrreryError(
          "CONFIG_INVALID",
          "hooks test runs the real program: pass --yes to run it without asking",
        );
      if (!(await this.confirm(`Run ${ref} now?`))) {
        this.ctx.err("nothing was run");
        return 1;
      }
    }
    query = forReader(backend, query);
    let result;
    try {
      result = await ask(backend, HOOKS_TEST_METHOD, query, HooksTestResultSchema, {
        // The longest a hook may run, and time to wait for a slot and start it.
        timeoutMs: (HOOK_TIMEOUT_SECONDS.gate.max + 60) * 1000,
      });
    } catch (error) {
      const refused = refusal(error);
      this.ctx.err(`not run ${ref}: ${refused.message}`);
      return 1;
    }
    if (this.json) this.print(result);
    else {
      this.ctx.out(
        `tested ${result.hookRef} on ${result.event}${result.matched ? "" : " (its matcher would not take this event)"}`,
      );
      this.ctx.out(`  outcome      ${result.outcome}${result.reasonCode ? ` (${result.reasonCode})` : ""}`);
      if (result.decision) this.ctx.out(`  decision     ${result.decision} (reported, not applied)`);
      this.ctx.out(`  completion   ${completionWords(result)}${result.containment ? ` (${result.containment})` : ""}`);
      this.ctx.out(`  exit code    ${result.exitCode ?? "none"}`);
      this.ctx.out(`  duration     ${result.durationMs}ms`);
      this.ctx.out(`  delivery     ${result.deliveryId} (the test's own; nothing was recorded)`);
    }
    return result.outcome === "ok" ? 0 : 2;
  }

  async logs(): Promise<number> {
    const limit = str(this.ctx, "limit");
    if (limit !== undefined && !/^\d+$/.test(limit))
      throw new OrreryError("CONFIG_INVALID", `--limit must be a whole number from 1 to ${HOOK_DELIVERIES_LIMIT}`);
    const listed = params(
      HooksDeliveriesListParamsSchema,
      {
        ...(str(this.ctx, "hook") ? { hookRef: str(this.ctx, "hook") } : {}),
        ...(str(this.ctx, "run") ? { runId: str(this.ctx, "run") } : {}),
        ...(str(this.ctx, "state") ? { state: str(this.ctx, "state") } : {}),
        ...(limit !== undefined ? { limit: Number(limit) } : {}),
      },
      "hooks logs",
    );
    const backend = await this.connect([HOOKS_DELIVERIES_LIST_METHOD]);
    const query = forReader(backend, listed);
    const follow = this.ctx.flags.follow === true;
    if (!follow) {
      const result = await ask(backend, HOOKS_DELIVERIES_LIST_METHOD, query, HooksDeliveriesListResultSchema);
      if (this.json) {
        this.print(result);
        return 0;
      }
      if (!result.deliveries.length) this.ctx.out("no delivery");
      // Oldest first, as a log reads.
      for (const delivery of [...result.deliveries].reverse()) this.ctx.out(deliveryLine(delivery));
      if (result.truncated)
        this.ctx.err(`note: more deliveries match; these are the ${result.deliveries.length} most recent (--limit)`);
      return 0;
    }
    return this.follow(backend, query);
  }

  /** Polls until Ctrl-C (or SIGTERM, or the injected signal), printing each delivery that changed. */
  private async follow(backend: HooksBackend, query: object): Promise<number> {
    const controller = new AbortController();
    const stop = () => controller.abort();
    const signal = this.deps.signal ?? controller.signal;
    if (!this.deps.signal) {
      process.on("SIGINT", stop);
      process.on("SIGTERM", stop);
    }
    const stopped = new Promise<"stopped">((resolve) => {
      if (signal.aborted) resolve("stopped");
      else signal.addEventListener("abort", () => resolve("stopped"), { once: true });
    });
    const seen = new Map<string, string>();
    try {
      while (!signal.aborted) {
        const answer = await Promise.race([
          ask(backend, HOOKS_DELIVERIES_LIST_METHOD, query, HooksDeliveriesListResultSchema),
          stopped,
        ]);
        if (answer === "stopped") break;
        for (const delivery of [...answer.deliveries].reverse()) {
          const key = `${delivery.updatedAt}\u0000${delivery.state}\u0000${delivery.attempts}\u0000${delivery.reopened ?? 0}`;
          if (seen.get(delivery.deliveryId) === key) continue;
          seen.set(delivery.deliveryId, key);
          this.ctx.out(this.json ? JSON.stringify(delivery) : deliveryLine(delivery));
        }
        let timer: NodeJS.Timeout | undefined;
        await Promise.race([
          new Promise((resolve) => (timer = setTimeout(resolve, this.deps.pollMs ?? 2000))),
          stopped,
        ]);
        clearTimeout(timer);
      }
      return 0;
    } finally {
      if (!this.deps.signal) {
        process.off("SIGINT", stop);
        process.off("SIGTERM", stop);
      }
    }
  }

  /** Offline: the configuration file's schema, then the hooks' load checks, each problem by its path. */
  async validate(file: string | undefined): Promise<number> {
    const configPath =
      file !== undefined ? (isAbsolute(file) ? file : resolve(this.ctx.cwd, file)) : this.ctx.configPath;
    const report = (errors: { path: string; message: string }[], declared?: number) => {
      if (this.json) this.print({ ok: !errors.length, ...(declared === undefined ? {} : { hooks: declared }), errors });
      else if (errors.length) {
        this.ctx.out(declared === undefined ? "FAIL configuration" : "FAIL hooks");
        for (const issue of errors) this.ctx.out(`     error   ${issue.path}: ${issue.message}`);
      } else this.ctx.out(`OK   hooks (${declared} declared)`);
      return errors.length ? 1 : 0;
    };
    let loaded: Awaited<ReturnType<typeof loadConfig>>;
    try {
      loaded = await loadConfig(this.ctx.cwd, configPath);
    } catch (error) {
      if (!(error instanceof OrreryError) && !(error instanceof SyntaxError) && !isYamlError(error)) throw error;
      const issues = error instanceof OrreryError ? error.details?.issues : undefined;
      if (Array.isArray(issues)) return report(issues as { path: string; message: string }[]);
      if (error instanceof OrreryError && error.code !== "CONFIG_INVALID") throw error;
      // A parser's message can quote the file: name the file only.
      return report([
        { path: configPath ?? "orrery.config.yaml", message: "not a readable YAML or JSON configuration" },
      ]);
    }
    const { config, configDir } = loaded;
    const workflows = (await loadWorkflows((await releaseAssets(config)).workflows, configDir)).list();
    const declared = [...daemonHooks(config), ...workflows.flatMap((workflow) => workflowHooks(workflow))].length;
    return report(await hookLoadIssues({ config, workflows, configDir: resolve(configDir) }), declared);
  }
}

function isYamlError(error: unknown): boolean {
  return error instanceof Error && /^YAML/.test(error.name);
}

function listLine(hook: HookView, width: number): string {
  const marks = [...(hook.enabled ? [] : ["disabled"]), ...(hook.counted ? [] : ["not counted"])];
  const last = hook.lastOutcome
    ? `last ${hook.lastOutcome.state}${hook.lastOutcome.reasonCode ? ` (${hook.lastOutcome.reasonCode})` : ""} ${hook.lastOutcome.at}`
    : "never delivered";
  return [hook.hookRef.padEnd(width), hook.events.join(","), hook.handler, trustWords(hook.trust), ...marks, last].join(
    "  ",
  );
}

function showLines(hook: HookView): string[] {
  const last = hook.lastOutcome;
  return [
    hook.hookRef,
    `  id           ${hook.hookId}`,
    `  scope        ${hook.scope} (${hook.source})${hook.counted ? "" : ", not counted by hooks.sources: never runs"}`,
    `  events       ${hook.events.join(", ")}`,
    ...(hook.match
      ? Object.entries(hook.match).map(
          ([field, pattern]) => `  match        ${field}: ${Array.isArray(pattern) ? pattern.join(" | ") : pattern}`,
        )
      : []),
    `  handler      ${hook.handler}`,
    `  enabled      ${hook.enabled ? "yes" : "no"}`,
    `  trust        ${trustWords(hook.trust)}`,
    last
      ? `  last         ${last.state}${last.reasonCode ? ` (${last.reasonCode})` : ""}, ${last.attempts} attempt${last.attempts === 1 ? "" : "s"}, ${last.event}, at ${last.at}, delivery ${last.deliveryId}${last.runId ? `, run ${last.runId}` : ""}${last.stepRunId ? `, step ${last.stepRunId}` : ""}`
      : "  last         never delivered",
  ];
}

/**
 * `query`, and to a daemon that takes it the protocol this client reads, so that the daemon may name
 * a Windows run's route and assurance.
 */
function forReader<T extends object>(backend: HooksBackend, query: T): T & { protocol?: ProtocolVersion } {
  return hooksJobObjectKnown(backend.protocol) ? { ...query, protocol: PROTOCOL_VERSION } : query;
}

/** `observed, assurance job`: what was shown of a hook's end, and what that still assures. */
function completionWords(seen: { completion?: string | undefined; assurance?: string | undefined }): string {
  return `${seen.completion}${seen.assurance ? `, assurance ${seen.assurance}` : ""}`;
}

/** One delivery: fixed codes, ids, state, attempts and times only. */
export function deliveryLine(delivery: HookDeliveryView): string {
  const parts = [
    delivery.updatedAt,
    `${delivery.state}${delivery.reasonCode ? ` (${delivery.reasonCode})` : ""}`,
    delivery.hookRef,
    delivery.event,
    `attempt${delivery.attempts === 1 ? "" : "s"} ${delivery.attempts}${delivery.reopened ? `, retried ${delivery.reopened}` : ""}`,
    `delivery ${delivery.deliveryId}`,
    ...(delivery.runId ? [`run ${delivery.runId}${delivery.stepRunId ? ` step ${delivery.stepRunId}` : ""}`] : []),
    ...(delivery.notBefore ? [`not before ${delivery.notBefore}`] : []),
    ...(delivery.completion ? [`completion ${completionWords(delivery)}`] : []),
    ...(delivery.exitCode !== undefined ? [`exit ${delivery.exitCode ?? "none"}`] : []),
    ...(delivery.durationMs !== undefined ? [`${delivery.durationMs}ms`] : []),
  ];
  return parts.join("  ");
}

export async function hooksCommand(ctx: CommandContext, deps: HooksDeps): Promise<number> {
  // Hooks are experimental: on where this workspace's configuration opts in
  // (`experimental: { hooks: true }`), or `ORRERY_EXPERIMENTAL` names them.
  setProcessOptIns(await workspaceOptIns(ctx.cwd, ctx.configPath));
  if (!featureEnabled("hooks")) throw new OrreryError("NOT_SUPPORTED", HOOKS_OFF_MESSAGE);
  const [sub, ref, ...rest] = ctx.positionals;
  const cli = new HooksCli(ctx, deps);
  if (rest.length) return usage(ctx);
  switch (sub) {
    case "list":
      return ref === undefined ? cli.list() : usage(ctx);
    case "show":
      return ref !== undefined ? cli.show(ref) : usage(ctx);
    case "pending":
      return ref === undefined ? cli.pending() : usage(ctx);
    case "trust":
      if (ctx.flags.pending === true) return ref === undefined && !reviewedFlags(ctx) ? cli.pending() : usage(ctx);
      return ref !== undefined ? cli.trust(ref) : usage(ctx);
    case "revoke":
      return ref !== undefined ? cli.revoke(ref) : usage(ctx);
    case "test":
      return ref !== undefined ? cli.test(ref) : usage(ctx);
    case "logs":
      return ref === undefined ? cli.logs() : usage(ctx);
    case "validate":
      return cli.validate(ref);
    default:
      return usage(ctx);
  }
}

function usage(ctx: CommandContext): number {
  ctx.err(HOOKS_USAGE);
  return 1;
}
