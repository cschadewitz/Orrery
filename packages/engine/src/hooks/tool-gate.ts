/**
 * Hooks (#1939, experimental flag `hooks`; docs/hooks.md "Layering and coverage"): the owner's
 * `tool.pre` and `permission.request` hooks as one session's `ToolHooks` (`@orrery/agents`).
 *
 * A route asks it about a tool call after Orrery's policy and judge decided it, and only when they
 * did not deny (`gateToolPre` enforces that, and every other safety rule, on its own side as well).
 * For each call it builds the gate's lifecycle event, keeps the hooks whose events, scope and
 * matcher take it, and asks them in scope and declaration order through `runGates`, which never
 * returns a weaker decision and stops once one denies. Each hook:
 *
 * 1. is launched only after `hookLaunch` passes it now: trusted (afresh, its pinned copy and digest
 *    only), its program and interpreter outside every directory agents can write;
 * 2. is given only `buildHookEnvelope`'s bytes (redacted by the run's redaction, bounded);
 * 3. counts only through `requireAcceptedCompletion` (an `http` hook, #1942: only a whole answer
 *    its event takes, `judgeHookHttpGateResult`): a result whose end was not accepted
 *    (neither `verified` nor a Windows Job Object's `observed` with `assurance: job`), a hook
 *    that could not run, an untrusted hook, a timeout or an error all count as the event's fixed
 *    failure decision: `deny` at `tool.pre`, `continue` at
 *    `permission.request` (the ask reaches the person unchanged; it is never answered);
 * 4. is recorded as `hook.ran` in the run log, awaited, before its answer is applied. A record that
 *    cannot be written counts as the hook's failure.
 *
 * Nothing a hook wrote is kept but one thing: no reason, no stdout or stderr. What leaves here is
 * ids and `ask` or `deny` (`agent.permission.rule.hooks`, a permission ask's `context.hook`), and
 * (#2251, protocol 2.163) the `note` a `permission.request` hook answered with `continue`, for the
 * card of the ask that then reaches the person (`context.hookNotes`): redacted by the run's
 * redaction after the runner's own, cut to `HOOK_LIMITS.noteChars`, at most 8, and only from a
 * hook whose answer was taken (an accepted end, a whole `http` answer). A deny carries none.
 *
 * Constructed only with the flag on; with it off the constructor refuses.
 */
import { randomUUID } from "node:crypto";
import {
  expandHookWord,
  featureEnabled,
  HOOK_OUTSIDE_PATH,
  hookEvents,
  hookFailureDecision,
  hookHandlerKind,
  hookTimeoutSeconds,
  HOOK_LIMITS,
  HookRanPayloadSchema,
  OrreryError,
  systemClock,
  type Clock,
  type DeclaredHook,
  type HookCommandVariables,
  type HookEventDecision,
  type HookPathRules,
  type HookRanPayload,
  type HookRefusedRoot,
  type RealPathOf,
  workspaceRelativePath,
  HOOKS_OFF_MESSAGE,
} from "@orrery/core";
import {
  HookCompletionNotAccepted,
  requireAcceptedCompletion,
  runHookCommand,
  runHookHttp,
  type HookHttpResult,
  type HookCommandRequest,
  type HookCommandResult,
  type HookProcessSlots,
  type HookSecrets,
  type PermissionRequestAnswer,
  type PermissionRequestQuery,
  type ToolHookCall,
  type ToolHookEntry,
  type ToolHookName,
  type ToolHooks,
  type ToolPreAnswer,
  type ToolPreQuery,
} from "@orrery/agents";
import { gateEvent, hookText, type LifecycleEventOf } from "../lifecycle/event.js";
import { runGates, type Gate } from "../lifecycle/gates.js";
import { hookDeliveryId } from "./delivery-id.js";
import type { HookCommandRunner } from "./dispatcher.js";
import { buildHookEnvelope, type HookEnvelopeContext, type HookEnvelopeDaemon } from "./envelope.js";
import {
  hookHttpLaunch,
  hookHttpRequest,
  judgeHookHttpGateResult,
  type HookHttpSettings,
  type HookTrustReader,
} from "./http.js";
import { askHookTool, type HookMcpSettings, type HookOrrerySettings } from "./tools.js";
import { hookLaunch } from "./launch.js";
import { hookMatches } from "./match.js";

/** The two gates this serves. */
type ToolGateEvent = "tool.pre" | "permission.request";

/** The grace past a hook's own timeout before its gate gives up on it (docs/hooks.md: "timeout plus 3 s"). */
export const HOOK_GATE_GRACE_MS = 3_000;
/** How many asks a session remembers the `tool.pre` hooks of, for the ask's `context.hook`. */
const ASK_NOTES = 256;

/**
 * What a permission ask's context carries from the hooks: `hooks`, its `context.hook`
 * (`HookAskNoteSchema`, protocol 2.131), when `tool.pre` hooks turned an allowed call into the ask;
 * `notes`, its `context.hookNotes` (`HookAskNotesSchema`, 2.163), when `permission.request` hooks
 * answered `continue` with a note. Either may be absent, never both.
 */
export interface ToolHookAskNote {
  readonly hooks?: readonly { readonly hookRef: string; readonly hookId: string; readonly decision: "ask" }[];
  readonly notes?: readonly ToolHookNote[];
}

/** A `permission.request` hook's note for the ask's card: the hook by reference and id, and its text. */
export interface ToolHookNote {
  readonly hookRef: string;
  readonly hookId: string;
  readonly note: string;
}

export interface HookToolGateOptions {
  /** The run's admitted hooks (`runHooks`), in scope then declaration order. */
  readonly hooks: readonly DeclaredHook[];
  readonly variables: HookCommandVariables;
  /**
   * The run and step a call is made in now, with the run's redaction; asked at every call, since a
   * pooled session moves from step to step. `undefined` when it cannot be found: every hook fails.
   */
  readonly context: () => NonNullable<HookEnvelopeContext["run"]> | undefined;
  readonly trust: HookTrustReader;
  /** Every directory agents can write now for the run. Asked at every launch. */
  readonly writableRoots: () => Promise<readonly HookRefusedRoot[]>;
  readonly daemon: HookEnvelopeDaemon;
  /** The run's workspace on this daemon's host. */
  readonly workspaceRoot: string;
  /**
   * The session's agent runs on another host (#1947: an SSH host), in `workspaceRoot` there (the
   * session's own working directory on that host). The hooks still run here, on the daemon's host;
   * the calls' paths are made relative to the workspace on the agent's host, a path outside it is
   * `<outside>` in every payload mode, and a command hook is given no `ORRERY_WORKSPACE_DIR`: that
   * directory is not on this host. Absent: the agent runs on this host, in `workspaceRoot`.
   */
  readonly agentHost?: { readonly kind: "remote"; readonly workspaceRoot: string } | undefined;
  readonly slots: HookProcessSlots;
  readonly secrets?: HookSecrets | undefined;
  readonly runner?: HookCommandRunner | undefined;
  /** `hooks.http.allowedUrls` of the run's admitted configuration (#1942); nothing is allowed when absent. */
  readonly allowedUrls?: readonly string[] | undefined;
  /** How `http` hooks are posted (#1942): the runner and trust anchors. */
  readonly http?: HookHttpSettings | undefined;
  /** How `mcp` hooks are called (#1943). Without it they fail, which this gate counts as `deny`. */
  readonly mcp?: HookMcpSettings | undefined;
  /** How `orrery` hooks are called (#1943). Without it they fail likewise. */
  readonly orrery?: HookOrrerySettings | undefined;
  readonly clock?: Clock | undefined;
  readonly rules?: HookPathRules | undefined;
  readonly realPathOf?: RealPathOf | undefined;
  /** Appends `hook.ran` to the run's log, durably, before the hook's answer is applied. */
  readonly ran: (runId: string, payload: HookRanPayload) => Promise<void>;
}

/** One hook run's answer: what it counts as, and whether it failed. Never anything it wrote. */
interface HookRun {
  readonly decision: string;
  readonly failed: boolean;
  /** `permission.request` only: the note its taken answer carried, as the runner redacted it. */
  readonly note?: string | undefined;
}

class HookGateFailed extends Error {}

/**
 * A hook's note as an ask's card shows it: redacted by the run's redaction (after the runner's
 * own), trimmed, and cut to `HOOK_LIMITS.noteChars` at a character boundary. Empty: no note.
 */
function askCardNote(text: string, context: NonNullable<HookEnvelopeContext["run"]>): string {
  let redacted: string;
  try {
    redacted = context.secrets.redactSecrets(text);
  } catch {
    return "";
  }
  if (typeof redacted !== "string") return "";
  // Bounded as the protocol counts it (`HookAskNotesSchema`, JavaScript string length, so UTF-16
  // units), after redaction, which may lengthen it; whole characters only, never half a pair.
  let note = "";
  for (const char of redacted.trim()) {
    if (note.length + char.length > HOOK_LIMITS.noteChars) break;
    note += char;
  }
  return note;
}

/** The owner's `tool.pre` and `permission.request` hooks for one session. */
export class HookToolGate implements ToolHooks {
  readonly deadlineMs: number;
  readonly requiredCoverage: readonly ToolHookName[];
  private readonly clock: Clock;
  private readonly notes = new Map<string, ToolHookAskNote>();

  constructor(private readonly options: HookToolGateOptions) {
    if (!featureEnabled("hooks")) throw new OrreryError("NOT_SUPPORTED", HOOKS_OFF_MESSAGE);
    this.clock = options.clock ?? systemClock;
    const budget = (event: ToolGateEvent) =>
      this.declared(event).reduce((sum, hook) => sum + timeoutHookMs(hook, event) + HOOK_GATE_GRACE_MS, 1_000);
    this.deadlineMs = Math.max(budget("tool.pre"), budget("permission.request"));
    this.requiredCoverage = this.declared("tool.pre")
      .filter((hook) => hook.definition.coverage === "required")
      .map((hook) => ({ hookRef: hook.ref, hookId: hook.definition.id }));
  }

  /** Whether any enabled hook is declared for either gate: a session with none need not be given this. */
  get active(): boolean {
    return this.declared("tool.pre").length > 0 || this.declared("permission.request").length > 0;
  }

  /**
   * The hooks whose `tool.pre` answer turned a call Orrery would have allowed into an ask, for the
   * ask's `context.hook`; taken once.
   */
  askNote(toolCallId: string | undefined): ToolHookAskNote | undefined {
    if (toolCallId === undefined) return undefined;
    const note = this.notes.get(toolCallId);
    this.notes.delete(toolCallId);
    return note;
  }

  async toolPre(query: ToolPreQuery, signal: AbortSignal): Promise<ToolPreAnswer> {
    const payload = { ...this.callPayload(query), decision: query.decision, basis: query.basis };
    const verdict = await this.ask("tool.pre", payload, signal);
    const decision = verdict.decision as "continue" | "ask" | "deny";
    const hooks = verdict.entries.filter((e): e is ToolHookEntry => e.decision === "ask" || e.decision === "deny");
    if (decision === "ask" && query.decision === "allow" && query.toolCallId !== undefined) {
      const asked = hooks.filter((e) => e.decision === "ask").slice(0, 8);
      if (asked.length > 0) this.remember(query.toolCallId, { hooks: asked.map((e) => ({ ...e, decision: "ask" })) });
    }
    return { decision, ...(hooks.length ? { hooks } : {}) };
  }

  async permissionRequest(query: PermissionRequestQuery, signal: AbortSignal): Promise<PermissionRequestAnswer> {
    const payload = {
      ...this.callPayload(query),
      basis: query.basis,
      options: query.options.map((o) => ({ id: o.id || "option", label: o.label })),
    };
    const verdict = await this.ask("permission.request", payload, signal);
    if (verdict.decision !== "deny") {
      if (query.toolCallId !== undefined && verdict.notes.length > 0)
        this.remember(query.toolCallId, { notes: verdict.notes });
      return { decision: "continue" };
    }
    const hooks = verdict.entries.filter((e) => e.decision === "deny");
    return { decision: "deny", ...(hooks.length ? { hooks } : {}) };
  }

  /** Keep what an ask's card is to carry, merged with what an earlier gate kept for the same call. */
  private remember(toolCallId: string, note: ToolHookAskNote): void {
    const earlier = this.notes.get(toolCallId);
    this.notes.delete(toolCallId);
    while (this.notes.size >= ASK_NOTES) this.notes.delete(this.notes.keys().next().value!);
    this.notes.set(toolCallId, { ...earlier, ...note });
  }

  /**
   * A call's title as a hook is shown it. For an agent on another host (#1947) the call's own paths
   * and the workspace's root there are written in it as the envelope's `paths` has them (relative,
   * or `<outside>`), so that host's layout is not in the title either. The rest of a title is the
   * agent's own text, as on this host.
   */
  private title(call: ToolHookCall): string {
    const remote = this.options.agentHost;
    if (!remote) return call.title;
    const root = remote.workspaceRoot.replace(/\/+$/, "");
    let title = call.title;
    for (const path of [...call.paths].filter((p) => p !== "").sort((a, b) => b.length - a.length)) {
      const relative = workspaceRelativePath(path, root);
      title = title.replaceAll(path, relative === undefined ? HOOK_OUTSIDE_PATH : relative === "" ? "." : relative);
    }
    return root === "" ? title : title.replaceAll(`${root}/`, "").replaceAll(root, ".");
  }

  /** The workspace the calls' paths are relative to, and whether it is on another host (#1947). */
  private paths(): { workspaceRoot: string; remotePaths?: true } {
    const remote = this.options.agentHost;
    return remote
      ? { workspaceRoot: remote.workspaceRoot, remotePaths: true }
      : { workspaceRoot: this.options.workspaceRoot };
  }

  private declared(event: ToolGateEvent): DeclaredHook[] {
    return this.options.hooks.filter(
      (hook) => hook.definition.enabled !== false && hookEvents(hook.definition).includes(event),
    );
  }

  private callPayload(call: ToolHookCall) {
    return {
      ...(call.toolCallId !== undefined && call.toolCallId !== "" ? { toolCallId: call.toolCallId } : {}),
      tool: call.tool || call.kind || "tool",
      ...(call.kind ? { kind: call.kind } : {}),
      title: hookText(this.title(call)),
      paths: call.paths.filter((p) => p !== ""),
    };
  }

  /** Ask every hook of `event` that takes this call; the strictest answer, by `runGates`. */
  private async ask(
    name: ToolGateEvent,
    payload: object,
    signal: AbortSignal,
  ): Promise<{ decision: string; entries: ToolHookEntry[]; notes: ToolHookNote[] }> {
    const context = this.options.context();
    const failure = hookFailureDecision(name);
    if (!context?.step) {
      // No run or step to show a hook: every hook that could apply counts as failed.
      return this.declared(name).length > 0
        ? {
            decision: failure,
            entries:
              failure === "deny"
                ? this.declared(name)
                    .slice(0, 8)
                    .map((h) => entry(h, "deny"))
                : [],
            notes: [],
          }
        : { decision: "continue", entries: [], notes: [] };
    }
    const at = new Date(this.clock.now()).toISOString();
    const event = gateEvent(name, at, { runId: context.run.id, stepRunId: context.step.id }, payload as never);
    const matched = this.declared(name).filter((hook) => hookMatches(hook, event, context));
    if (matched.length === 0) return { decision: "continue", entries: [], notes: [] };
    const byRef = new Map(matched.map((hook) => [hook.ref, hook]));
    const told = new Set<string>();
    const written = new Map<string, string>();
    const gates: Gate<ToolGateEvent>[] = matched.map((hook) => ({
      id: hook.ref,
      gate: async (e, _current, s) => {
        const ran = await this.runOne(hook, e, context, s);
        told.add(hook.ref);
        if (ran.failed) throw new HookGateFailed();
        if (ran.note !== undefined) written.set(hook.ref, ran.note);
        return { decision: ran.decision } as never;
      },
    }));
    const timeoutMs = Math.max(...matched.map((hook) => timeoutHookMs(hook, name))) + HOOK_GATE_GRACE_MS;
    const verdict = await runGates(event, "continue", gates, {
      timeoutMs,
      signal,
      // A hook its gate gave up on before the runner returned: recorded as a timeout, best effort.
      failed: (f) => {
        if (f.reason !== "timeout" || told.has(f.gateId)) return;
        const hook = byRef.get(f.gateId);
        if (hook)
          void this.record(hook, name, context, {
            outcome: "timeout",
            decision: failure,
            reasonCode: "timeout",
            attempts: 1,
          }).catch(() => undefined);
      },
    });
    const entries: ToolHookEntry[] = [];
    for (const answer of verdict.answers) {
      const hook = byRef.get(answer.gateId);
      const d = answer.answer.decision;
      if (hook && (d === "ask" || d === "deny")) entries.push(entry(hook, d));
    }
    for (const f of verdict.failures) {
      const hook = byRef.get(f.gateId);
      if (hook && (f.counted === "ask" || f.counted === "deny")) entries.push(entry(hook, f.counted));
    }
    // Notes only from answers taken, and only for an ask that still reaches the person.
    const notes: ToolHookNote[] = [];
    if (name === "permission.request" && verdict.decision === "continue")
      for (const answer of verdict.answers) {
        const hook = byRef.get(answer.gateId);
        const text = written.get(answer.gateId);
        if (!hook || text === undefined) continue;
        const note = askCardNote(text, context);
        if (note !== "") notes.push({ hookRef: hook.ref, hookId: hook.definition.id, note });
      }
    return { decision: verdict.decision, entries: entries.slice(0, 8), notes: notes.slice(0, 8) };
  }

  /** Run one hook once, record `hook.ran`, and say what it counts as. Never throws for the hook's own reasons. */
  private async runOne(
    hook: DeclaredHook,
    event: LifecycleEventOf<ToolGateEvent>,
    context: NonNullable<HookEnvelopeContext["run"]>,
    signal: AbortSignal,
  ): Promise<HookRun> {
    const name = event.name;
    const failure = hookFailureDecision(name);
    // One id for this run of this hook: in its envelope and its `hook.ran`.
    const deliveryId = hookDeliveryId(hook.ref, { source: "run", key: `gate:${randomUUID()}`, seq: 0, index: 0 });
    const failed = async (
      reasonCode: string,
      result?: HookCommandResult,
      outcome: "failed" | "timeout" = "failed",
    ): Promise<HookRun> => {
      await this.record(hook, name, context, {
        deliveryId,
        outcome,
        decision: failure,
        reasonCode,
        attempts: result && result.completion !== "not-started" ? 1 : 0,
        ...(result ? resultFields(result) : {}),
      });
      return { decision: failure, failed: true };
    };
    if (hook.definition.http) return this.runHttp(hook, event, context, deliveryId, signal, failed);
    if (hook.definition.mcp || hook.definition.orrery) {
      // A tool hook's answer is never a decision: a call that succeeded is no objection (#1943).
      const answered = await askHookTool(hook, event, {
        trust: this.options.trust,
        variables: this.options.variables,
        daemon: this.options.daemon,
        ...this.paths(),
        run: context,
        mcp: this.options.mcp,
        orrery: this.options.orrery,
        deliveryId,
        seconds: hook.definition.timeout ?? hookTimeoutSeconds(name).default,
        signal,
      });
      if (!answered.ok) return failed(answered.reason);
      await this.record(hook, name, context, { deliveryId, outcome: "ok", decision: "continue", attempts: 1 });
      return { decision: "continue", failed: false };
    }
    const command = hook.definition.command;
    if (!command) return failed("handler-unavailable");
    const launch = await hookLaunch(hook, {
      trust: this.options.trust,
      variables: this.options.variables,
      roots: this.options.writableRoots,
      rules: this.options.rules,
      realPathOf: this.options.realPathOf,
    });
    // An untrusted, revoked or edited hook, or one an agent could have written: a failed hook.
    if (!launch.ok) return failed("skip" in launch ? launch.skip : launch.failure);
    let bytes: Uint8Array;
    let args: string[] | undefined;
    try {
      const built = buildHookEnvelope(event, {
        hook: { id: hook.definition.id, payload: hook.definition.payload },
        delivery: { id: deliveryId, redelivery: false },
        daemon: this.options.daemon,
        ...this.paths(),
        run: context,
      });
      if (!built.ok) return failed("envelope-too-large");
      bytes = built.bytes;
      args = command.args?.map((word) => expandHookWord(word, this.options.variables));
    } catch {
      return failed("context-unavailable");
    }
    const request: HookCommandRequest<ToolGateEvent> = {
      hookId: hook.definition.id,
      event: name,
      deliveryId,
      program: launch.program,
      ...(launch.interpreter !== undefined ? { interpreter: launch.interpreter } : {}),
      ...(command.shell !== undefined ? { shell: command.shell } : {}),
      ...(args !== undefined ? { args } : {}),
      ...(hook.definition.env !== undefined ? { env: hook.definition.env } : {}),
      envelope: bytes,
      timeoutSeconds: hook.definition.timeout ?? hookTimeoutSeconds(name).default,
      run: {
        id: context.run.id,
        stepRunId: context.step!.id,
        // Only a workspace on this host: a hook never sees the agent host's paths (#1947).
        ...(this.options.agentHost ? {} : { workspaceDir: this.options.workspaceRoot }),
      },
    };
    let result: HookCommandResult<ToolGateEvent>;
    try {
      result = await (this.options.runner ?? runHookCommand)(request, {
        slots: this.options.slots,
        secrets: this.options.secrets,
        signal,
      });
    } catch {
      return failed("handler-error");
    }
    // The one place the answer is read: only an accepted end counts.
    let accepted;
    try {
      accepted = requireAcceptedCompletion(result);
    } catch (error) {
      if (!(error instanceof HookCompletionNotAccepted)) throw error;
      return failed(
        result.completion === "not-started" ? (result.failure ?? "refused") : "completion-unverified",
        result,
      );
    }
    if (accepted.outcome === "failed" || accepted.outcome === "timeout")
      return failed(accepted.failure ?? "decision-invalid", accepted, accepted.outcome);
    const decision = accepted.decision as HookEventDecision<ToolGateEvent>;
    await this.record(hook, name, context, {
      deliveryId,
      outcome: accepted.outcome === "blocked" ? "blocked" : "ok",
      decision,
      attempts: 1,
      ...resultFields(accepted),
    });
    const note = name === "permission.request" ? (accepted as { note?: string }).note : undefined;
    return { decision, failed: false, ...(note !== undefined ? { note } : {}) };
  }

  /** One `http` hook, once (#1942): trusted afresh, the allow-list at the send, a whole answer only. */
  private async runHttp(
    hook: DeclaredHook,
    event: LifecycleEventOf<ToolGateEvent>,
    context: NonNullable<HookEnvelopeContext["run"]>,
    deliveryId: string,
    signal: AbortSignal,
    failed: (reasonCode: string, result?: HookCommandResult, outcome?: "failed" | "timeout") => Promise<HookRun>,
  ): Promise<HookRun> {
    const name = event.name;
    const launch = await hookHttpLaunch(hook, { trust: this.options.trust, variables: this.options.variables });
    if (!launch.ok) return failed("skip" in launch ? launch.skip : launch.failure);
    let bytes: Uint8Array;
    try {
      const built = buildHookEnvelope(event, {
        hook: { id: hook.definition.id, payload: hook.definition.payload },
        delivery: { id: deliveryId, redelivery: false },
        daemon: this.options.daemon,
        ...this.paths(),
        run: context,
      });
      if (!built.ok) return failed("envelope-too-large");
      bytes = built.bytes;
    } catch {
      return failed("context-unavailable");
    }
    let result: HookHttpResult<ToolGateEvent>;
    try {
      result = await (this.options.http?.runner ?? runHookHttp)(
        hookHttpRequest(hook, {
          event: name,
          deliveryId,
          envelope: bytes,
          timeoutSeconds: hook.definition.timeout ?? hookTimeoutSeconds(name).default,
          allowedUrls: this.options.allowedUrls,
        }),
        {
          secrets: this.options.secrets,
          signal,
          confirmTrust: launch.confirmTrust,
          ...(this.options.http?.tls !== undefined ? { tls: this.options.http.tls } : {}),
        },
      );
    } catch {
      return failed("handler-error");
    }
    const durationMs = Math.max(0, Math.round(result.durationMs));
    const judged = judgeHookHttpGateResult(result);
    if (!judged.ok) {
      const failure = hookFailureDecision(name);
      await this.record(hook, name, context, {
        deliveryId,
        outcome: result.outcome === "timeout" ? "timeout" : "failed",
        decision: failure,
        reasonCode: judged.reason,
        attempts: result.sent === "no" ? 0 : 1,
        durationMs,
      });
      return { decision: failure, failed: true };
    }
    const decision = (judged.answer.decision ?? "continue") as HookEventDecision<ToolGateEvent>;
    await this.record(hook, name, context, {
      deliveryId,
      outcome: decision === "continue" ? "ok" : "blocked",
      decision,
      attempts: 1,
      durationMs,
    });
    const note = name === "permission.request" ? (judged.answer as { note?: string }).note : undefined;
    return { decision, failed: false, ...(note !== undefined ? { note } : {}) };
  }

  private async record(
    hook: DeclaredHook,
    name: ToolGateEvent,
    context: NonNullable<HookEnvelopeContext["run"]>,
    fields: Pick<HookRanPayload, "outcome" | "attempts"> & Partial<HookRanPayload>,
  ): Promise<void> {
    const payload = HookRanPayloadSchema.parse({
      hookRef: hook.ref,
      hookId: hook.definition.id,
      event: name,
      deliveryId:
        fields.deliveryId ?? hookDeliveryId(hook.ref, { source: "run", key: `gate:${randomUUID()}`, seq: 0, index: 0 }),
      ...(context.step ? { stepRunId: context.step.id } : {}),
      handler: hookHandlerKind(hook.definition),
      ...fields,
    });
    await this.options.ran(context.run.id, payload);
  }
}

function entry(hook: DeclaredHook, decision: "ask" | "deny"): ToolHookEntry {
  return { hookRef: hook.ref, hookId: hook.definition.id, decision };
}

function timeoutHookMs(hook: DeclaredHook, event: ToolGateEvent): number {
  return (hook.definition.timeout ?? hookTimeoutSeconds(event).default) * 1_000;
}

function resultFields(result: HookCommandResult): Partial<HookRanPayload> {
  return {
    completion: result.completion,
    ...(result.assurance === undefined ? {} : { assurance: result.assurance }),
    exitCode: result.exitCode,
    durationMs: Math.max(0, Math.round(result.durationMs)),
  };
}
