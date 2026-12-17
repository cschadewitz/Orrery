// The hooks contract (#1931, experimental flag `hooks`; docs/hooks.md): flag, catalogue, decisions,
// the strictest() lattice, matchers, definitions, envelopes and lifecycle events. No behaviour.
import { readFileSync, readdirSync } from "node:fs";
import { join, relative } from "node:path";
import { describe, expect, it } from "vitest";
import {
  FEATURES,
  HOOK_DECISION_VALUES,
  HOOK_ENVELOPE_SCHEMAS,
  HOOK_EVENT_CONTEXT,
  HOOK_EVENTS,
  HOOK_FIXED_EVENTS,
  HOOK_FULL_PAYLOAD_SCHEMAS,
  HOOK_GATE_EVENTS,
  HOOK_OBSERVE_EVENTS,
  HOOK_PAYLOAD_SCHEMAS,
  HOOK_SUMMARY_PAYLOAD_SCHEMAS,
  HookDefinitionSchema,
  HookEnvelopeSchema,
  HookEventNameSchema,
  HookMemoryKindSchema,
  HookMemoryLevelSchema,
  HookMemoryOwnerSchema,
  HookMemoryPlaceSchema,
  HookPermissionBasisSchema,
  LifecycleEventSchema,
  MemoryKindSchema,
  MemoryLevelSchema,
  MemoryOwnerSchema,
  MemoryPlaceSchema,
  OrreryEventSchema,
  RESERVED_LIFECYCLE_EVENT_NAMES,
  RESERVED_LIFECYCLE_EVENT_PREFIXES,
  atLeastAsStrict,
  featureEnabled,
  hookDecisionOrder,
  hookDecisionSchema,
  hookFailureDecision,
  hookMatchSchema,
  hookTimeoutSeconds,
  isReservedLifecycleEventName,
  strictest,
  strongestHookDecision,
  type HookEventDecision,
  type HookEventName,
} from "../src/index.js";

const FIXTURES = new URL("./fixtures/hooks/", import.meta.url);
const fixture = (event: string): Record<string, unknown> =>
  JSON.parse(readFileSync(new URL(`${event}.json`, FIXTURES), "utf8")) as Record<string, unknown>;

const messages = (result: { success: boolean; error?: { issues: { message: string }[] } }): string =>
  (result.error?.issues ?? []).map((issue) => issue.message).join("; ");

describe("the hooks flag", () => {
  it("is experimental under the tracking issue: off by default, on only by an owner opt-in, with a warning", () => {
    const flag = FEATURES.find((entry) => entry.name === "hooks");
    expect(flag).toMatchObject({ stage: "experimental", issue: 1950 });
    expect(flag?.warning).toMatch(/^Hooks are experimental\./);
    expect(flag?.warning).toMatch(/daemon's own account and outside any agent sandbox/);
    expect(flag?.warning).toMatch(/only make Orrery's decision stricter/);
    expect(featureEnabled("hooks", { env: {} })).toBe(false);
    expect(featureEnabled("hooks", { env: { ORRERY_EXPERIMENTAL: "hooks" } })).toBe(true);
    expect(featureEnabled("hooks", { env: {}, optIns: { hooks: true } })).toBe(true);
    // The incubating switch no longer reaches it, not even `all`; nor does `all` as an opt-in.
    expect(featureEnabled("hooks", { env: { ORRERY_INCUBATING: "hooks" } })).toBe(false);
    expect(featureEnabled("hooks", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    expect(featureEnabled("hooks", { env: { ORRERY_EXPERIMENTAL: "all" } })).toBe(false);
  });
});

describe("the event catalogue", () => {
  it("lists seven gates and twenty-one observe events, each once", () => {
    expect(HOOK_GATE_EVENTS).toHaveLength(7);
    expect(HOOK_OBSERVE_EVENTS).toHaveLength(21);
    expect(new Set(HOOK_EVENTS).size).toBe(HOOK_EVENTS.length);
    expect(HOOK_FIXED_EVENTS).toEqual(["tool.pre", "permission.request"]);
  });

  it("holds the reserved prefixes for other features and publishes no name under them", () => {
    for (const name of HOOK_EVENTS) expect(isReservedLifecycleEventName(name)).toBe(false);
    for (const name of RESERVED_LIFECYCLE_EVENT_NAMES) {
      expect(RESERVED_LIFECYCLE_EVENT_PREFIXES.some((prefix) => name.startsWith(prefix))).toBe(true);
      const result = HookEventNameSchema.safeParse(name);
      expect(result.success).toBe(false);
      expect(messages(result)).toMatch(/reserved for another feature's events/);
    }
    expect(messages(HookEventNameSchema.safeParse("peer.anything"))).toMatch(/reserved/);
    expect(messages(HookEventNameSchema.safeParse("run.done"))).toMatch(/not a hook event/);
  });

  it("never gives an event a step without a run", () => {
    for (const event of HOOK_EVENTS) {
      const { run, step } = HOOK_EVENT_CONTEXT[event];
      if (step !== "absent") expect(run).not.toBe("absent");
      if (step === "required") expect(run).toBe("required");
    }
  });

  it("bounds timeouts by event kind", () => {
    expect(hookTimeoutSeconds("tool.pre")).toEqual({ default: 5, max: 30 });
    expect(hookTimeoutSeconds("permission.request")).toEqual({ default: 5, max: 30 });
    expect(hookTimeoutSeconds("step.pre")).toEqual({ default: 30, max: 600 });
    expect(hookTimeoutSeconds("run.finished")).toEqual({ default: 30, max: 600 });
  });
});

describe("hook decisions", () => {
  it("have no allow value, for any event", () => {
    expect(HOOK_DECISION_VALUES).not.toContain("allow");
    for (const event of HOOK_EVENTS) {
      expect(hookDecisionOrder(event)).not.toContain("allow");
      expect(hookDecisionSchema(event).safeParse({ decision: "allow" }).success).toBe(false);
    }
  });

  it("take each event's own chain from continue, and nothing outside it", () => {
    for (const event of HOOK_EVENTS) {
      const order = hookDecisionOrder(event) as readonly string[];
      expect(order[0]).toBe("continue");
      for (const value of HOOK_DECISION_VALUES) {
        const ok = hookDecisionSchema(event).safeParse({ decision: value, reason: "because" }).success;
        expect(ok, `${event}: ${value}`).toBe(order.includes(value));
      }
      expect(hookDecisionSchema(event).safeParse({}).success).toBe(true);
    }
    for (const event of HOOK_OBSERVE_EVENTS) expect(hookDecisionOrder(event)).toEqual(["continue"]);
    expect(hookDecisionOrder("tool.pre")).toEqual(["continue", "ask", "deny"]);
    expect(hookDecisionOrder("permission.request")).toEqual(["continue", "deny"]);
    expect(hookDecisionOrder("step.completing")).toEqual(["continue", "retry", "fail"]);
    expect(hookDecisionOrder("memory.admitting")).toEqual(["continue", "hold"]);
  });

  it("refuse unknown fields and fields that belong to another event", () => {
    expect(hookDecisionSchema("tool.pre").safeParse({ decision: "deny", updatedInput: {} }).success).toBe(false);
    expect(hookDecisionSchema("tool.pre").safeParse({ context: "x" }).success).toBe(false);
    expect(hookDecisionSchema("tool.pre").safeParse({ note: "x" }).success).toBe(false);
    expect(hookDecisionSchema("prompt.pre").safeParse({ context: "x" }).success).toBe(true);
    expect(hookDecisionSchema("permission.request").safeParse({ note: "x" }).success).toBe(true);
  });

  it("bound reason, note and context", () => {
    const prompt = hookDecisionSchema("prompt.pre");
    expect(prompt.safeParse({ context: "a".repeat(4096) }).success).toBe(true);
    expect(prompt.safeParse({ context: "a".repeat(4097) }).success).toBe(false);
    // 4 KiB is bytes of UTF-8, not characters.
    expect(prompt.safeParse({ context: "é".repeat(2048) }).success).toBe(true);
    expect(prompt.safeParse({ context: "é".repeat(2049) }).success).toBe(false);
    expect(hookDecisionSchema("permission.request").safeParse({ note: "n".repeat(501) }).success).toBe(false);
    expect(hookDecisionSchema("run.admit").safeParse({ decision: "block", reason: "r".repeat(2001) }).success).toBe(
      false,
    );
  });

  it("need a reason for a retry", () => {
    const completing = hookDecisionSchema("step.completing");
    expect(completing.safeParse({ decision: "retry" }).success).toBe(false);
    expect(completing.safeParse({ decision: "retry", reason: "  " }).success).toBe(false);
    expect(completing.safeParse({ decision: "retry", reason: "add tests" }).success).toBe(true);
    expect(completing.safeParse({ decision: "fail" }).success).toBe(true);
  });

  it("resolve a failed hook to its event's failure decision, never to no objection on tool.pre", () => {
    const expected: Record<string, [string, string]> = {
      // [default, with onFailure: continue]
      "run.admit": ["block", "continue"],
      "step.pre": ["block", "continue"],
      "prompt.pre": ["block", "continue"],
      "tool.pre": ["deny", "deny"],
      "permission.request": ["continue", "continue"],
      "step.completing": ["fail", "continue"],
      "memory.admitting": ["hold", "continue"],
    };
    for (const event of HOOK_GATE_EVENTS) {
      expect([hookFailureDecision(event), hookFailureDecision(event, "continue")]).toEqual(expected[event]);
      expect(hookFailureDecision(event, "block")).toBe(expected[event]![0]);
    }
    for (const event of HOOK_OBSERVE_EVENTS) expect(hookFailureDecision(event)).toBe("continue");
    // Exit 2 is the strongest value, which on permission.request is a deny.
    expect(strongestHookDecision("permission.request")).toBe("deny");
    expect(strongestHookDecision("run.finished")).toBe("continue");
  });
});

describe("strictest() is the join of each event's decision lattice", () => {
  // Every pair and triple, exhaustively: each event's decision set is finite and small.
  for (const event of HOOK_EVENTS) {
    const values = hookDecisionOrder(event) as readonly HookEventDecision<HookEventName>[];
    const join = (...d: HookEventDecision<HookEventName>[]) => strictest(event, ...d);
    const geq = (a: HookEventDecision<HookEventName>, b: HookEventDecision<HookEventName>) =>
      atLeastAsStrict(event, a, b);

    it(`${event}: commutative, idempotent and never weaker than either input`, () => {
      for (const a of values) {
        expect(join(a, a)).toBe(a);
        for (const b of values) {
          expect(join(a, b)).toBe(join(b, a));
          expect(geq(join(a, b), a)).toBe(true);
          expect(geq(join(a, b), b)).toBe(true);
          expect([a, b]).toContain(join(a, b));
        }
      }
    });

    it(`${event}: associative over every triple, and continue is its identity`, () => {
      for (const a of values)
        for (const b of values)
          for (const c of values) {
            expect(join(join(a, b), c)).toBe(join(a, join(b, c)));
            expect(join(a, b, c)).toBe(join(join(a, b), c));
          }
      expect(join()).toBe("continue");
      for (const a of values) expect(join("continue", a)).toBe(a);
    });
  }

  it("throws on a value the event does not take", () => {
    expect(() => strictest("tool.pre", "hold" as never)).toThrow(/not a decision of the hook event "tool.pre"/);
    expect(() => strictest("run.finished", "deny" as never)).toThrow();
  });
});

describe("matchers", () => {
  const toolPre = hookMatchSchema("tool.pre");

  it("accept exact strings, lists and * globs", () => {
    expect(toolPre.safeParse({ tool: "Bash" }).success).toBe(true);
    expect(toolPre.safeParse({ tool: ["Bash", "Edit"] }).success).toBe(true);
    expect(toolPre.safeParse({ tool: "*psql*", kind: "execute" }).success).toBe(true);
    expect(toolPre.safeParse({ tool: "mcp__github__*" }).success).toBe(true);
    expect(toolPre.safeParse({}).success).toBe(true);
    // `.` is literal, so `.*` is a glob: a dot, then anything.
    expect(hookMatchSchema("artifact.recorded").safeParse({ name: "report.*" }).success).toBe(true);
  });

  it.each(["^Bash$", "Bash|Edit", "mcp__.+", "(Bash)", "[BE]dit", "Ba{2}sh", "Bash?", "\\w+", "a$"])(
    "refuse the regular expression %s",
    (pattern) => {
      const result = toolPre.safeParse({ tool: pattern });
      expect(result.success).toBe(false);
      expect(messages(result)).toMatch(/regular expressions are not supported/);
      expect(toolPre.safeParse({ tool: ["Bash", pattern] }).success).toBe(false);
    },
  );

  it("refuse empty patterns, empty lists and fields the event does not have", () => {
    expect(toolPre.safeParse({ tool: "" }).success).toBe(false);
    expect(toolPre.safeParse({ tool: [] }).success).toBe(false);
    expect(toolPre.safeParse({ outcome: "failure" }).success).toBe(false);
    expect(hookMatchSchema("permission.request").safeParse({ decision: "ask" }).success).toBe(false);
    expect(hookMatchSchema("config.applied").safeParse({ workflow: "x" }).success).toBe(false);
  });

  it("take values from a fixed set exactly, without globs", () => {
    const finished = hookMatchSchema("run.finished");
    expect(finished.safeParse({ outcome: ["failure", "cancelled"] }).success).toBe(true);
    expect(finished.safeParse({ outcome: "fail*" }).success).toBe(false);
    expect(finished.safeParse({ outcome: "failed" }).success).toBe(false);
    expect(hookMatchSchema("prompt.pre").safeParse({ followUp: true }).success).toBe(true);
    expect(hookMatchSchema("prompt.pre").safeParse({ followUp: "true" }).success).toBe(false);
  });
});

describe("hook definitions", () => {
  const command = { program: "${ORRERY_HOOKS_DIR}/deny-prod.mjs", interpreter: "node" };
  const parse = (hook: Record<string, unknown>) => HookDefinitionSchema.safeParse(hook);

  it("accept the documented examples", () => {
    for (const hook of [
      {
        id: "notify-failures",
        event: "run.finished",
        match: { outcome: ["failure", "cancelled"] },
        http: { url: "https://hooks.example.com/orrery", signingKey: { secret: "hook-signing" } },
        timeout: 10,
      },
      { id: "no-prod-psql", event: "tool.pre", match: { kind: "execute", tool: "*psql*" }, command, timeout: 5 },
      {
        id: "page-on-ask",
        event: "input.opened",
        match: { kind: "permission" },
        command: { program: "${ORRERY_HOOKS_DIR}/page.sh" },
        env: { PAGER_TOKEN: { secret: "pager-token" } },
      },
      {
        id: "review-needs-tests",
        event: "step.completing",
        match: { node: "review", artifactKind: "review" },
        command: { program: "${ORRERY_HOOKS_DIR}/review-has-tests.py", interpreter: "python3" },
        onFailure: "continue",
      },
      { id: "build-context", event: "prompt.pre", command: { program: "${ORRERY_HOOKS_DIR}/build-context.sh" } },
    ])
      expect(parse(hook).success, hook.id).toBe(true);
  });

  it("need exactly one handler, of the kinds this version defines", () => {
    expect(messages(parse({ id: "a", event: "run.started" }))).toMatch(/needs a handler/);
    expect(messages(parse({ id: "a", event: "run.started", command, http: { url: "https://example.com/" } }))).toMatch(
      /exactly one handler/,
    );
    // #1943 added `mcp` and `orrery`; an orrery tool outside the registry's allowed set is still refused.
    expect(parse({ id: "a", event: "run.started", mcp: { server: "x", tool: "y" } }).success).toBe(true);
    expect(parse({ id: "a", event: "run.started", orrery: { tool: "notify_user" } }).success).toBe(false);
    expect(parse({ id: "a", event: "run.started", sql: { query: "x" } }).success).toBe(false);
  });

  it("refuse onFailure on the fixed gates and on observe events", () => {
    expect(messages(parse({ id: "a", event: "tool.pre", command, onFailure: "continue" }))).toMatch(/fixed/);
    expect(messages(parse({ id: "a", event: "permission.request", command, onFailure: "block" }))).toMatch(/fixed/);
    expect(messages(parse({ id: "a", event: "run.finished", command, onFailure: "continue" }))).toMatch(/observe/);
    expect(parse({ id: "a", event: "step.pre", command, onFailure: "continue" }).success).toBe(true);
  });

  it("bound the timeout by every named event", () => {
    expect(parse({ id: "a", event: "tool.pre", command, timeout: 30 }).success).toBe(true);
    expect(messages(parse({ id: "a", event: "tool.pre", command, timeout: 31 }))).toMatch(/at most 30 seconds/);
    expect(parse({ id: "a", event: ["step.pre", "tool.pre"], command, timeout: 60 }).success).toBe(false);
    expect(parse({ id: "a", event: "step.pre", command, timeout: 601 }).success).toBe(false);
    expect(parse({ id: "a", event: "step.pre", command, timeout: 1.5 }).success).toBe(false);
  });

  it("check the matcher against every named event, and refuse reserved or repeated events", () => {
    expect(parse({ id: "a", event: ["step.pre", "prompt.pre"], match: { node: "build" }, command }).success).toBe(true);
    expect(parse({ id: "a", event: ["step.pre", "prompt.pre"], match: { followUp: true }, command }).success).toBe(
      false,
    );
    expect(parse({ id: "a", event: "tool.pre", match: { tool: "^psql$" }, command }).success).toBe(false);
    expect(messages(parse({ id: "a", event: "peer.message.admitted", command }))).toMatch(/reserved/);
    expect(messages(parse({ id: "a", event: ["step.pre", "effect.settled"], command }))).toMatch(/reserved/);
    expect(messages(parse({ id: "a", event: "run.done", command }))).toMatch(/not a hook event/);
    expect(parse({ id: "a", event: [], command }).success).toBe(false);
    expect(messages(parse({ id: "a", event: ["step.pre", "step.pre"], command }))).toMatch(/named twice/);
  });

  it("allow coverage: required on tool.pre only", () => {
    expect(parse({ id: "a", event: "tool.pre", command, coverage: "required" }).success).toBe(true);
    expect(parse({ id: "a", event: "permission.request", command, coverage: "required" }).success).toBe(false);
  });

  it("refuse command words that would interpolate anything but the two hook directories", () => {
    expect(parse({ id: "a", event: "run.started", command: { ...command, args: ["${ORRERY_RUN_ID}"] } }).success).toBe(
      false,
    );
    expect(parse({ id: "a", event: "run.started", command: { program: "${HOME}/x.sh" } }).success).toBe(false);
    expect(
      parse({ id: "a", event: "run.started", command: { ...command, args: ["${ORRERY_CONFIG_DIR}/x"] } }).success,
    ).toBe(true);
    expect(
      parse({ id: "a", event: "run.started", command: { ...command, args: ["${ORRERY_HOOKS_DIR"] } }).success,
    ).toBe(false);
  });

  it("refuse a relative program, a relative interpreter path, an interpreter with a shell, and a Windows script without its shell", () => {
    expect(parse({ id: "a", event: "run.started", command: { program: "hooks/x.sh" } }).success).toBe(false);
    expect(parse({ id: "a", event: "run.started", command: { program: "/opt/hooks/x.sh" } }).success).toBe(true);
    expect(
      parse({ id: "a", event: "run.started", command: { program: "C:\\hooks\\x.cmd", shell: "cmd" } }).success,
    ).toBe(true);
    expect(parse({ id: "a", event: "run.started", command: { ...command, interpreter: "./node" } }).success).toBe(
      false,
    );
    expect(parse({ id: "a", event: "run.started", command: { ...command, shell: "bash" } }).success).toBe(false);
    const program = (path: string, shell?: string) =>
      parse({ id: "a", event: "run.started", command: { program: path, ...(shell ? { shell } : {}) } }).success;
    expect(program("C:\\hooks\\x.bat")).toBe(false);
    expect(program("C:\\hooks\\x.BAT", "cmd")).toBe(true);
    expect(program("C:\\hooks\\x.cmd", "bash")).toBe(false);
    expect(program("${ORRERY_HOOKS_DIR}/x.ps1")).toBe(false);
    expect(program("${ORRERY_HOOKS_DIR}/x.ps1", "pwsh")).toBe(true);
    expect(program("${ORRERY_HOOKS_DIR}/x.sh", "sh")).toBe(true);
  });

  it("refuse Orrery's own environment variables and headers, and literal ids that are not kebab-case", () => {
    expect(parse({ id: "a", event: "run.started", command, env: { ORRERY_RUN_ID: "x" } }).success).toBe(false);
    expect(parse({ id: "a", event: "run.started", command, env: { orrery_x: "x" } }).success).toBe(false);
    expect(parse({ id: "a", event: "run.started", command, env: { REGION: "eu" } }).success).toBe(true);
    const http = (headers: Record<string, unknown>) => ({ url: "https://example.com/hook", headers });
    expect(parse({ id: "a", event: "run.started", http: http({ "Orrery-Signature": "x" }) }).success).toBe(false);
    expect(parse({ id: "a", event: "run.started", http: http({ Authorization: { secret: "t" } }) }).success).toBe(true);
    expect(parse({ id: "a", event: "run.started", http: { url: "ftp://example.com/" } }).success).toBe(false);
    expect(parse({ id: "No_Prod", event: "run.started", command }).success).toBe(false);
  });
});

describe("envelope fixtures", () => {
  const files = readdirSync(FIXTURES).filter((name) => name.endsWith(".json"));

  it("exist for exactly the catalogue's events", () => {
    expect(files.map((name) => name.slice(0, -".json".length)).sort()).toEqual([...HOOK_EVENTS].sort());
  });

  it.each([...HOOK_EVENTS])("%s: parses unchanged as a version 1 envelope", (event) => {
    const envelope = fixture(event);
    expect(HookEnvelopeSchema.parse(envelope)).toEqual(envelope);
    expect(HOOK_ENVELOPE_SCHEMAS[event].parse(envelope)).toEqual(envelope);
    const { run, step } = HOOK_EVENT_CONTEXT[event];
    if (run === "required") expect(envelope.run).toBeDefined();
    if (run === "absent") expect(envelope).not.toHaveProperty("run");
    if (step === "required") expect(envelope.step).toBeDefined();
    if (step === "absent") expect(envelope).not.toHaveProperty("step");
  });

  it.each([...HOOK_EVENTS])("%s: refuses a field the contract does not list, anywhere", (event) => {
    const envelope = fixture(event);
    const payload = envelope.payload as Record<string, unknown>;
    for (const extra of [
      { ...envelope, config: "hooks: []" },
      { ...envelope, payload: { ...payload, token: "secret" } },
      { ...envelope, daemon: { ...(envelope.daemon as object), credentialId: "cred_1" } },
      { ...envelope, version: 2 },
      { ...envelope, payloadMode: "metadata" },
    ])
      expect(HookEnvelopeSchema.safeParse(extra).success).toBe(false);
  });

  it("refuses an envelope missing its required run or step, or carrying one its event has none of", () => {
    const { run: _run, ...noRun } = fixture("tool.pre");
    expect(HookEnvelopeSchema.safeParse(noRun).success).toBe(false);
    const { step: _step, ...noStep } = fixture("tool.pre");
    expect(HookEnvelopeSchema.safeParse(noStep).success).toBe(false);
    const daemon = fixture("daemon.started");
    expect(HookEnvelopeSchema.safeParse({ ...daemon, run: fixture("tool.pre").run }).success).toBe(false);
  });

  it("carries prompt and tool output as length and digest, with text only under payload: full", () => {
    const prompt = fixture("prompt.pre");
    expect(prompt.payloadMode).toBe("summary");
    expect((prompt.payload as { prompt: object }).prompt).not.toHaveProperty("text");
    const withText = {
      ...prompt,
      payload: { followUp: 0, prompt: { length: 2, digest: `sha256:${"0".repeat(64)}`, text: "hi" } },
    };
    expect(HookEnvelopeSchema.safeParse(withText).success).toBe(false);
    expect(HookEnvelopeSchema.safeParse({ ...withText, payloadMode: "full" }).success).toBe(true);
  });
});

describe("lifecycle events", () => {
  /** The store's digest of an artifact: a lifecycle event's, never in a golden envelope. */
  const STORE_DIGEST = `sha256:${"c".repeat(64)}`;
  const fromFixture = (event: HookEventName) => {
    const envelope = fixture(event) as { at: string; payload: object; run?: { id: string }; step?: { id: string } };
    return {
      version: 1,
      name: event,
      at: envelope.at,
      ...(envelope.run ? { runId: envelope.run.id } : {}),
      ...(envelope.step ? { stepRunId: envelope.step.id } : {}),
      payload: event === "artifact.recorded" ? { ...envelope.payload, digest: STORE_DIGEST } : envelope.payload,
    };
  };

  it.each([...HOOK_EVENTS])("%s: parses as version 1 with the envelope's payload", (event) => {
    const lifecycle = fromFixture(event);
    expect(LifecycleEventSchema.parse(lifecycle)).toEqual(lifecycle);
  });

  it("keeps artifact.recorded's store digest on the lifecycle event, and leaves it optional on an envelope", () => {
    const lifecycle = fromFixture("artifact.recorded");
    const { digest: _digest, ...withoutDigest } = lifecycle.payload as { digest: string };
    expect(LifecycleEventSchema.safeParse({ ...lifecycle, payload: withoutDigest }).success).toBe(false);
    expect(HOOK_PAYLOAD_SCHEMAS["artifact.recorded"].safeParse(withoutDigest).success).toBe(false);
    expect(HOOK_FULL_PAYLOAD_SCHEMAS["artifact.recorded"].safeParse(withoutDigest).success).toBe(true);
    expect(HOOK_SUMMARY_PAYLOAD_SCHEMAS["artifact.recorded"].safeParse(withoutDigest).success).toBe(true);
    const envelope = fixture("artifact.recorded");
    expect(envelope.payload).not.toHaveProperty("digest");
    for (const payloadMode of ["summary", "full"])
      expect(HookEnvelopeSchema.safeParse({ ...envelope, payloadMode }).success, payloadMode).toBe(true);
  });

  it("refuses reserved names, unknown versions and unknown fields", () => {
    const base = fromFixture("run.started");
    for (const name of RESERVED_LIFECYCLE_EVENT_NAMES)
      expect(LifecycleEventSchema.safeParse({ ...base, name }).success).toBe(false);
    expect(LifecycleEventSchema.safeParse({ ...base, version: 2 }).success).toBe(false);
    expect(LifecycleEventSchema.safeParse({ ...base, stepRunId: "step_1" }).success).toBe(false);
    expect(LifecycleEventSchema.safeParse({ ...base, cursor: 1 }).success).toBe(false);
  });
});

describe("payload vocabularies", () => {
  it("names the same permission bases as agent.permission", () => {
    const permission = OrreryEventSchema.options.find((option) => option.shape.type.value === "agent.permission");
    const payload = permission?.shape.payload as unknown as {
      shape: { rule: { unwrap(): { shape: { basis: { options: string[] } } } } };
    };
    expect(HookPermissionBasisSchema.options).toEqual(payload.shape.rule.unwrap().shape.basis.options);
  });

  it("spells memory kinds, levels, owners and places as project memory does", () => {
    const kinds = (schema: { options: readonly { shape: { kind: { value: string } } }[] }) =>
      schema.options.map((option) => option.shape.kind.value);
    expect(HookMemoryKindSchema.options).toEqual(MemoryKindSchema.options);
    expect(HookMemoryLevelSchema.options).toEqual(MemoryLevelSchema.options);
    expect(HookMemoryOwnerSchema.options).toEqual(kinds(MemoryOwnerSchema));
    expect(HookMemoryPlaceSchema.options).toEqual(kinds(MemoryPlaceSchema));
  });
});

describe("who reads the contract", () => {
  // #1933 adds the configuration and workflow readers; anything else still goes through a barrel.
  it("is imported in core only by the barrels, the configuration and the workflow model", () => {
    const src = join(import.meta.dirname, "../src");
    const files = (dir: string): string[] =>
      readdirSync(dir, { withFileTypes: true }).flatMap((entry) =>
        entry.isDirectory() ? files(join(dir, entry.name)) : entry.name.endsWith(".ts") ? [join(dir, entry.name)] : [],
      );
    const importers = files(src)
      .map((file) => relative(src, file).replaceAll("\\", "/"))
      .filter((file) => !file.startsWith("hooks/"))
      .filter((file) => /from "\.{1,2}\/(?:[\w-]+\/)*hooks\/[\w-]+\.js"/.test(readFileSync(join(src, file), "utf8")));
    expect(importers).toEqual(["config.ts", "index.ts", "model/workflow.ts", "schemas.ts"]);
  });
});
