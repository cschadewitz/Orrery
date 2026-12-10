// The hook envelope builder (#1936, incubating flag `hooks`; docs/hooks.md): golden envelopes for
// every event, redaction with the run's own secrets, size bounds that leave values out whole and
// say so, canonical bytes, and nothing outside the contract.
import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { beforeAll, describe, expect, it } from "vitest";
import {
  FakeClock,
  HOOK_ENVELOPE_SCHEMAS,
  checkDeliverableHookEnvelope,
  HOOK_EVENTS,
  HOOK_LIMITS,
  parseWorkflow,
  silentLogger,
  type HookEventName,
  type LifecycleEvent,
} from "@orrery/core";
import {
  RunContext,
  buildHookEnvelope,
  hookEnvelopeBound,
  type HookEnvelopeContext,
  type HookEnvelopeResult,
} from "@orrery/engine";
import { memoryStores } from "@orrery/store";

const FIXTURES = new URL("../../core/test/fixtures/hooks/", import.meta.url);
type Fixture = {
  event: HookEventName;
  payloadMode: "summary" | "full";
  hookId: string;
  deliveryId: string;
  redelivery: boolean;
  at: string;
  daemon: HookEnvelopeContext["daemon"];
  run?: NonNullable<HookEnvelopeContext["run"]>["run"];
  step?: NonNullable<HookEnvelopeContext["run"]>["step"];
  payload: Record<string, unknown>;
  limits: { truncated: string[]; redacted: boolean };
};
const fixture = (event: HookEventName): Fixture =>
  JSON.parse(readFileSync(new URL(`${event}.json`, FIXTURES), "utf8")) as Fixture;

const ROOT = "/home/dev/project";
/** A sensitive launch input, and a value a session of the run resolved. */
const INPUT_SECRET = "pw-7Hq2LmZx9";
const SESSION_SECRET = "ghp_R4nd0mT0k3nV4lu3";
const SECRETS = [INPUT_SECRET, SESSION_SECRET];

const WORKFLOW = `
id: ai-sdlc
name: ai-sdlc
version: "3"
start: s
nodes:
  s: { type: start }
  e: { type: end }
edges:
  - { from: s, to: e }
`;

/** A real RunContext whose redaction knows both secrets, the way a live run's does. */
let runContext: RunContext;
beforeAll(async () => {
  const stores = memoryStores();
  const runId = fixture("tool.pre").run!.id;
  await stores.execution.putInputs({
    runId,
    workflowId: "ai-sdlc",
    workflowVersion: "3",
    vars: { password: INPUT_SECRET },
    sensitiveNames: ["password"],
    secrets: [INPUT_SECRET],
  });
  await stores.events.append({
    type: "run.created",
    runId,
    payload: {
      workflowId: "ai-sdlc",
      workflowVersion: "3",
      workspace: { hostId: "local", cwd: ROOT },
      vars: { password: "[REDACTED]" },
      executionInputsStored: true,
    },
  });
  runContext = await RunContext.load(runId, parseWorkflow(WORKFLOW), {
    stores,
    clock: new FakeClock(),
    logger: silentLogger,
    loadState: () => Promise.reject(new Error("no other runs")),
  });
  runContext.addRuntimeSecrets([SESSION_SECRET]);
});

/** The lifecycle event a fixture's envelope was built from, with `payload` replaced if given. */
function lifecycle(source: Fixture, payload: Record<string, unknown> = source.payload): LifecycleEvent {
  return {
    version: 1,
    name: source.event,
    at: source.at,
    ...(source.run ? { runId: source.run.id } : {}),
    ...(source.step ? { stepRunId: source.step.id } : {}),
    payload,
  };
}

function contextOf(source: Fixture, overrides: Partial<HookEnvelopeContext> = {}): HookEnvelopeContext {
  return {
    hook: { id: source.hookId },
    delivery: { id: source.deliveryId, redelivery: source.redelivery },
    daemon: source.daemon,
    workspaceRoot: ROOT,
    ...(source.run ? { run: { run: source.run, step: source.step, secrets: runContext } } : {}),
    ...overrides,
  };
}

function built(result: HookEnvelopeResult) {
  if (!result.ok) throw new Error(`expected an envelope, got ${result.problem} at ${result.bytes} bytes`);
  const text = new TextDecoder().decode(result.bytes);
  return { ...result, text, parsed: JSON.parse(text) as Fixture };
}

/** Canonical JSON, written independently of the builder's: sorted keys, no whitespace. */
function canonical(value: unknown): string {
  if (Array.isArray(value)) return `[${value.map(canonical).join(",")}]`;
  if (value && typeof value === "object")
    return `{${Object.keys(value)
      .sort()
      .map((key) => `${JSON.stringify(key)}:${canonical((value as Record<string, unknown>)[key])}`)
      .join(",")}}`;
  return JSON.stringify(value);
}

const sha = (text: string) => `sha256:${createHash("sha256").update(text, "utf8").digest("hex")}`;

/** The fixture's paths as a producer would hand them over: absolute. */
function absolutePaths(payload: Record<string, unknown>): Record<string, unknown> {
  if (!Array.isArray(payload.paths)) return payload;
  return {
    ...payload,
    paths: (payload.paths as string[]).map((path) => (path === "<outside>" ? "/etc/hosts" : `${ROOT}/${path}`)),
  };
}

describe("golden envelopes", () => {
  it.each([...HOOK_EVENTS])("%s: builds exactly its fixture, as canonical JSON", (event) => {
    const source = fixture(event);
    const result = built(buildHookEnvelope(lifecycle(source, absolutePaths(source.payload)), contextOf(source)));
    expect(result.parsed).toEqual(source);
    expect(result.text).toBe(canonical(source));
    expect(result.envelope).toEqual(source);
    expect(HOOK_ENVELOPE_SCHEMAS[event].parse(result.parsed)).toEqual(source);
  });

  it("gives the same bytes for the same event on every call, however its keys were ordered", () => {
    const source = fixture("permission.request");
    const reversed = Object.fromEntries(Object.entries(absolutePaths(source.payload)).reverse());
    const a = built(buildHookEnvelope(lifecycle(source, absolutePaths(source.payload)), contextOf(source)));
    const b = built(buildHookEnvelope(lifecycle(source, reversed), contextOf(source)));
    const again = built(buildHookEnvelope(lifecycle(source, absolutePaths(source.payload)), contextOf(source)));
    expect(Buffer.from(b.bytes).equals(Buffer.from(a.bytes))).toBe(true);
    expect(Buffer.from(again.bytes).equals(Buffer.from(a.bytes))).toBe(true);
    expect(a.text).toBe(canonical(a.parsed));
  });
});

describe("payload mode and the delivery-ready check", () => {
  it.each([...HOOK_EVENTS])(
    "%s: names the hook's payload mode, and its bytes pass the delivery check as they are",
    (event) => {
      const source = fixture(event);
      for (const payload of [undefined, "summary", "full"] as const) {
        const result = built(
          buildHookEnvelope(
            lifecycle(source, absolutePaths(source.payload)),
            contextOf(source, { hook: { id: source.hookId, ...(payload ? { payload } : {}) } }),
          ),
        );
        expect(result.parsed.payloadMode).toBe(payload ?? "summary");
        const check = checkDeliverableHookEnvelope(result.bytes);
        expect(check.ok).toBe(true);
        expect(check.ok && check.bytes).toBe(result.bytes);
        expect(result.envelope).toEqual(result.parsed);
      }
    },
  );

  it("builds a summary payload with nowhere to put content text, and a full one with it", () => {
    const source = fixture("tool.post");
    const output = { length: 0, digest: sha(""), text: "rows: 3" };
    const event = lifecycle(source, { ...source.payload, output });
    const summary = built(buildHookEnvelope(event, contextOf(source)));
    expect(summary.parsed.payloadMode).toBe("summary");
    expect(summary.parsed.payload.output).not.toHaveProperty("text");
    const full = built(buildHookEnvelope(event, contextOf(source, { hook: { id: "h", payload: "full" } })));
    expect(full.parsed.payloadMode).toBe("full");
    expect(full.parsed.payload.output).toMatchObject({ text: "rows: 3" });
  });

  it("returns no bytes for an envelope the contract refuses after redaction", () => {
    // A redaction that turned a summary path absolute would put the envelope outside its mode.
    const source = fixture("tool.pre");
    const context = contextOf(source);
    const secrets = { redactSecrets: <T>(value: T): T => (value === "src/a.ts" ? "/src/a.ts" : value) as T };
    expect(() =>
      buildHookEnvelope(lifecycle(source, { ...source.payload, paths: [`${ROOT}/src/a.ts`] }), {
        ...context,
        run: { ...context.run!, secrets },
      }),
    ).toThrow(/payload\.paths\.0/);
  });
});

describe("redaction", () => {
  const leaks = (text: string) => SECRETS.filter((secret) => text.includes(secret));

  /** One event per place a run secret can reach: titles, prompts, paths, artifact names and more. */
  const carriers: { event: HookEventName; payload: (secret: string) => Record<string, unknown> }[] = [
    {
      event: "tool.pre",
      payload: (s) => ({
        toolCallId: `toolu_${s}`,
        tool: "Bash",
        kind: "execute",
        title: { text: `psql postgres://app:${s}@db`, length: 26 + s.length },
        paths: [`${ROOT}/${s}/a.ts`, `/tmp/${s}`],
        decision: "allow",
        basis: "rule",
      }),
    },
    {
      event: "permission.request",
      payload: (s) => ({
        tool: "Edit",
        title: { text: `Edit ${s}.env`, length: 9 + s.length },
        paths: [`${ROOT}/config/${s}.env`],
        basis: "default",
        options: [{ id: "allow-once", label: `Allow ${s}` }],
      }),
    },
    {
      event: "prompt.pre",
      payload: (s) => ({ followUp: 0, prompt: { length: 0, digest: sha(""), text: `Use the token ${s} to deploy.` } }),
    },
    {
      event: "tool.post",
      payload: (s) => ({
        title: { text: `cat ${s}`, length: 4 + s.length },
        status: "completed",
        output: { length: 0, digest: sha(""), text: `token=${s}\n` },
      }),
    },
    {
      event: "artifact.recorded",
      payload: (s) => ({ artifactId: "art_1", kind: "review", name: `review-${s}`, size: 10, digest: "d" }),
    },
    {
      event: "input.opened",
      payload: (s) => ({
        requestId: "hi_1",
        kind: "question",
        question: { text: `Is ${s} right?`, length: 10 + s.length },
        options: [{ id: "yes", label: `Yes, ${s}` }],
      }),
    },
    { event: "run.paused", payload: (s) => ({ reason: { text: `paused: ${s}`, length: 8 + s.length } }) },
    { event: "node.transition", payload: (s) => ({ from: "build", to: "review", label: `via ${s}` }) },
  ];

  it.each(carriers.flatMap((carrier) => SECRETS.map((secret) => ({ ...carrier, secret }))))(
    "$event: a run secret never appears, in summary or full",
    ({ event, payload, secret }) => {
      const source = fixture(event);
      for (const mode of ["summary", "full"] as const) {
        const result = built(
          buildHookEnvelope(
            lifecycle(source, payload(secret)),
            contextOf(source, { hook: { id: source.hookId, payload: mode } }),
          ),
        );
        expect(leaks(result.text)).toEqual([]);
        // A summary prompt carries no text at all, only its length and digest.
        if (mode === "full" || event !== "prompt.pre") expect(result.text).toContain("[REDACTED]");
        expect(result.parsed.limits.redacted).toBe(true);
      }
    },
  );

  it("redacts the run and step context", () => {
    const source = fixture("step.started");
    const run = { ...source.run!, workflowId: `wf-${INPUT_SECRET}` };
    const step = { ...source.step!, nodeId: `node-${SESSION_SECRET}` };
    const result = built(
      buildHookEnvelope(lifecycle(source), contextOf(source, { run: { run, step, secrets: runContext } })),
    );
    expect(leaks(result.text)).toEqual([]);
    expect(result.parsed.run?.workflowId).toBe("wf-[REDACTED]");
    expect(result.parsed.step?.nodeId).toBe("node-[REDACTED]");
  });

  it("gives content as the length and digest of its redacted text, and the text only with payload: full", () => {
    const source = fixture("prompt.pre");
    const raw = `deploy with ${SESSION_SECRET}`;
    const event = lifecycle(source, { followUp: 1, prompt: { length: raw.length, digest: sha(raw), text: raw } });
    const summary = built(buildHookEnvelope(event, contextOf(source)));
    expect(summary.parsed.payload).toEqual({
      followUp: 1,
      prompt: { length: "deploy with [REDACTED]".length, digest: sha("deploy with [REDACTED]") },
    });
    const full = built(buildHookEnvelope(event, contextOf(source, { hook: { id: "h", payload: "full" } })));
    expect(full.parsed.payload.prompt).toEqual({
      ...(summary.parsed.payload.prompt as object),
      text: "deploy with [REDACTED]",
    });
    expect(full.parsed.limits.truncated).toEqual([]);
  });

  it("leaves fixed vocabulary alone even when a secret spells it, so the envelope stays valid", async () => {
    const stores = memoryStores();
    const source = fixture("tool.pre");
    const runId = source.run!.id;
    await stores.events.append({
      type: "run.created",
      runId,
      payload: { workflowId: "ai-sdlc", workflowVersion: "3", workspace: { hostId: "local", cwd: ROOT }, vars: {} },
    });
    const context = await RunContext.load(runId, parseWorkflow(WORKFLOW), {
      stores,
      clock: new FakeClock(),
      logger: silentLogger,
      loadState: () => Promise.reject(new Error("no other runs")),
    });
    context.addRuntimeSecrets(["allow", "rule", "execute"]);
    const result = built(
      buildHookEnvelope(lifecycle(source), contextOf(source, { run: { ...contextOf(source).run!, secrets: context } })),
    );
    expect(result.parsed.payload).toMatchObject({ decision: "allow", basis: "rule", kind: "[REDACTED]" });
    expect(result.parsed.payload.title).toEqual(source.payload.title);
  });
});

describe("paths", () => {
  const source = fixture("tool.pre");
  const pathsOf = (paths: string[], payload?: "summary" | "full") =>
    built(
      buildHookEnvelope(
        lifecycle(source, { ...source.payload, paths }),
        contextOf(source, { hook: { id: "h", ...(payload ? { payload } : {}) } }),
      ),
    ).parsed.payload.paths;

  it("are workspace-relative inside the workspace, and <outside> outside it", () => {
    expect(
      pathsOf([`${ROOT}/src/a.ts`, ROOT, "src/b.ts", "./src/../c.ts", `${ROOT}-other/x`, "../up.ts", "/etc/hosts"]),
    ).toEqual(["src/a.ts", ".", "src/b.ts", "c.ts", "<outside>", "<outside>", "<outside>"]);
  });

  it("keep an outside path whole, with / separators, under payload: full", () => {
    expect(pathsOf(["/etc/hosts", "C:\\Users\\dev\\x.txt", `${ROOT}/src/a.ts`], "full")).toEqual([
      "/etc/hosts",
      "C:/Users/dev/x.txt",
      "src/a.ts",
    ]);
  });
});

describe("text fields", () => {
  const source = fixture("tool.pre");
  const titled = (title: { text: string; length: number }) =>
    built(buildHookEnvelope(lifecycle(source, { ...source.payload, title }), contextOf(source))).parsed;

  it("are cut to the run log's bound, keep their length, and are listed in limits.truncated", () => {
    const envelope = titled({ text: "x".repeat(5_000), length: 5_000 });
    expect(envelope.payload.title).toEqual({ text: "x".repeat(HOOK_LIMITS.textChars), length: 5_000 });
    expect(envelope.limits.truncated).toEqual(["payload.title"]);
  });

  it("are listed when their producer had already cut them, and keep what it cut in their length", () => {
    const envelope = titled({ text: "y".repeat(100), length: 9_000 });
    expect(envelope.payload.title).toEqual({ text: "y".repeat(100), length: 9_000 });
    expect(envelope.limits.truncated).toEqual(["payload.title"]);
  });

  it("are redacted whole before the cut, and count the redacted length", () => {
    const text = `${"a".repeat(1_995)}${SESSION_SECRET}tail`;
    const envelope = titled({ text, length: text.length });
    const redacted = `${"a".repeat(1_995)}[REDACTED]tail`;
    expect(envelope.payload.title).toEqual({ text: redacted.slice(0, 2_000), length: redacted.length });
    expect(JSON.stringify(envelope)).not.toContain(SESSION_SECRET.slice(0, 5));
  });

  it("never split a character at the cut", () => {
    const text = `${"a".repeat(1_999)}😀b`;
    const envelope = titled({ text, length: text.length });
    expect(envelope.payload.title).toEqual({ text: "a".repeat(1_999), length: 2_002 });
    expect(envelope.limits.truncated).toEqual(["payload.title"]);
  });

  it("that fit are not listed", () => {
    expect(titled({ text: "z".repeat(2_000), length: 2_000 }).limits.truncated).toEqual([]);
  });
});

describe("the envelope's size bound", () => {
  const bytesOf = (result: HookEnvelopeResult) => (result.ok ? result.bytes.length : Infinity);

  it("cuts a list at the longest prefix that fits, and names the items left out", () => {
    const source = fixture("permission.request");
    const paths = Array.from({ length: 5_000 }, (_, i) => `${ROOT}/src/module-${String(i).padStart(5, "0")}/index.ts`);
    const result = buildHookEnvelope(lifecycle(source, { ...source.payload, paths }), contextOf(source));
    const { parsed } = built(result);
    const kept = (parsed.payload.paths as string[]).length;
    expect(kept).toBeGreaterThan(0);
    expect(kept).toBeLessThan(5_000);
    expect(parsed.payload.paths).toEqual(paths.slice(0, kept).map((path) => path.slice(ROOT.length + 1)));
    expect(parsed.limits.truncated).toEqual([`payload.paths[${kept}:5000]`]);
    expect(bytesOf(result)).toBeLessThanOrEqual(HOOK_LIMITS.envelopeBytes);
    // One more item would not have fitted.
    const next = Buffer.byteLength(JSON.stringify(paths[kept]!.slice(ROOT.length + 1))) + 1;
    expect(bytesOf(result) + next + 1).toBeGreaterThan(HOOK_LIMITS.envelopeBytes);
    expect(HOOK_ENVELOPE_SCHEMAS["permission.request"].safeParse(parsed).success).toBe(true);
  });

  it("leaves content text out whole under payload: full, keeping its length and digest", () => {
    const source = fixture("tool.post");
    const output = "o".repeat(2 * 1024 * 1024);
    const event = lifecycle(source, { ...source.payload, output: { length: 0, digest: sha(""), text: output } });
    const result = buildHookEnvelope(event, contextOf(source, { hook: { id: "h", payload: "full" } }));
    const { parsed } = built(result);
    expect(parsed.payload.output).toEqual({ length: output.length, digest: sha(output) });
    expect(parsed.limits.truncated).toEqual(["payload.output.text"]);
    expect(bytesOf(result)).toBeLessThanOrEqual(HOOK_LIMITS.envelopeFullBytes);
  });

  it("keeps content text that fits the 1 MiB bound under payload: full", () => {
    const source = fixture("tool.post");
    const output = "o".repeat(512 * 1024);
    const event = lifecycle(source, { ...source.payload, output: { length: 0, digest: sha(""), text: output } });
    const { parsed } = built(buildHookEnvelope(event, contextOf(source, { hook: { id: "h", payload: "full" } })));
    expect(parsed.payload.output).toEqual({ length: output.length, digest: sha(output), text: output });
    expect(parsed.limits.truncated).toEqual([]);
    expect(hookEnvelopeBound("full")).toBe(1024 * 1024);
    expect(hookEnvelopeBound(undefined)).toBe(64 * 1024);
  });

  it("cuts lists before it leaves a text field out, and leaves the text out only if they were not enough", () => {
    const source = fixture("input.opened");
    // Each character is six bytes once escaped, so the question alone is about 12 KB.
    const question = { text: "\u0001".repeat(2_000), length: 2_000 };
    const options = Array.from({ length: 3_000 }, (_, i) => ({ id: `option-${i}`, label: `Option number ${i}` }));
    const cut = built(
      buildHookEnvelope(lifecycle(source, { ...source.payload, question, options }), contextOf(source)),
    );
    const kept = (cut.parsed.payload.options as unknown[]).length;
    expect(cut.parsed.payload.question).toEqual(question);
    expect(cut.parsed.limits.truncated).toEqual([`payload.options[${kept}:3000]`]);

    // A daemon whose identity alone takes most of the bound leaves no room for the question.
    const daemon = { ...source.daemon, orreryVersion: "v".repeat(55 * 1024) };
    const left = built(
      buildHookEnvelope(lifecycle(source, { ...source.payload, question, options }), contextOf(source, { daemon })),
    );
    expect(left.parsed.payload.options).toEqual([]);
    expect(left.parsed.payload.question).toEqual({ text: "", length: 2_000 });
    expect(left.parsed.limits.truncated).toEqual(["payload.options[0:3000]", "payload.question"]);
    expect(left.bytes.length).toBeLessThanOrEqual(HOOK_LIMITS.envelopeBytes);
  });

  it("sends nothing when what may never be left out is over the bound", () => {
    const source = fixture("run.started");
    const run = { ...source.run!, workflowId: "w".repeat(70 * 1024) };
    const result = buildHookEnvelope(lifecycle(source), contextOf(source, { run: { run, secrets: runContext } }));
    expect(result).toEqual({ ok: false, problem: "too-large", bytes: expect.any(Number), bound: 64 * 1024 });
    expect(!result.ok && result.bytes).toBeGreaterThan(64 * 1024);
  });
});

describe("nothing outside the contract", () => {
  const FORBIDDEN = /config|sidecar|credential|token|secret|password|header/i;

  it("no envelope schema has a field for configuration text, sidecar digests, credential ids or tokens", () => {
    const keys = new Set<string>();
    const walk = (node: { def: Record<string, unknown> }) => {
      const def = node.def as {
        type: string;
        shape?: Record<string, { def: Record<string, unknown> }>;
        element?: { def: Record<string, unknown> };
        innerType?: { def: Record<string, unknown> };
        options?: { def: Record<string, unknown> }[];
      };
      if (def.shape)
        for (const [key, child] of Object.entries(def.shape)) {
          keys.add(key);
          walk(child);
        }
      if (def.element) walk(def.element);
      if (def.innerType) walk(def.innerType);
      // Each event's envelope is a union of its summary and full members.
      for (const option of def.options ?? []) walk(option);
    };
    for (const event of HOOK_EVENTS) walk(HOOK_ENVELOPE_SCHEMAS[event] as unknown as { def: Record<string, unknown> });
    expect(keys.size).toBeGreaterThan(40);
    expect([...keys].filter((key) => FORBIDDEN.test(key))).toEqual([]);
  });

  it.each([
    ["payload", { token: "t0k" }],
    ["payload", { credentialId: "cred_1" }],
    ["payload", { configText: "hooks: []" }],
    ["payload", { sidecarDigest: "abc" }],
  ])("refuses a lifecycle event that carries %s.%o, naming the field and never its value", (_, extra) => {
    const source = fixture("tool.pre");
    const event = lifecycle(source, { ...source.payload, ...extra });
    const [key, value] = Object.entries(extra)[0]!;
    let message = "";
    try {
      buildHookEnvelope(event, contextOf(source));
    } catch (error) {
      expect(error).toMatchObject({ code: "INTERNAL" });
      message = (error as Error).message;
    }
    expect(message).toContain(`payload.${key}`);
    expect(message).not.toContain(value);
  });

  it("refuses a daemon context with a field the contract does not list", () => {
    const source = fixture("daemon.started");
    const daemon = { ...source.daemon, credentialId: "cred_1" } as HookEnvelopeContext["daemon"];
    expect(() => buildHookEnvelope(lifecycle(source), contextOf(source, { daemon }))).toThrow(/daemon\.credentialId/);
  });

  it("refuses a context that does not match the run and step the event names", () => {
    const source = fixture("tool.pre");
    const context = contextOf(source);
    expect(() => buildHookEnvelope(lifecycle(source), { ...context, run: undefined })).toThrow(/exactly the run/);
    expect(() =>
      buildHookEnvelope(lifecycle(source), {
        ...context,
        run: { ...context.run!, run: { ...source.run!, id: "run_other" } },
      }),
    ).toThrow(/exactly the run/);
    expect(() =>
      buildHookEnvelope(lifecycle(source), { ...context, run: { run: source.run!, secrets: runContext } }),
    ).toThrow(/exactly the step/);
    const daemon = fixture("daemon.started");
    expect(() => buildHookEnvelope(lifecycle(daemon), { ...contextOf(daemon), run: context.run })).toThrow(
      /exactly the run/,
    );
  });
});
