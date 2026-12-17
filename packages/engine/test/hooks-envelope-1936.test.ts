// The hook envelope builder (#1936, experimental flag `hooks`; docs/hooks.md): golden envelopes for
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
  type OrreryEvent,
} from "@orrery/core";
import {
  RunContext,
  RunLifecycleFold,
  buildHookEnvelope,
  checkLifecycleEvent,
  hookEnvelopeBound,
  mapRunEvent,
  type HookEnvelopeContext,
  type HookEnvelopeResult,
  type RawLifecycleEvent,
} from "@orrery/engine";
import { memoryStores } from "@orrery/store";
import { RUN, SESSION, STEP, artifact, created, fullRunLog, runLog, scheduled } from "./lifecycle-fixtures.js";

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
/** A harmless synthetic canary, also known to the run's redaction, for the mapped records. */
const CANARY = "orrery-canary-0c4f2a91";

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
  runContext.addRuntimeSecrets([SESSION_SECRET, CANARY]);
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

/** The member of each event's payload that is content (`HookContentSchema`). */
const CONTENT: Partial<Record<HookEventName, string>> = {
  "prompt.pre": "prompt",
  "tool.post": "output",
  "memory.admitting": "text",
};
/** Harmless content text, as a producer that has the content hands it over. */
const CONTENT_TEXT = "Run the migration, then report the row counts.";
/** An artifact store's digest, as `artifact.recorded`'s lifecycle event carries it and no envelope does. */
const STORE_DIGEST = `sha256:${"5d".repeat(32)}`;

/**
 * A fixture's payload as its producer hands it over: absolute paths, content with its text, and
 * an artifact's store digest. The fixtures' own content lengths and digests are illustrative: the
 * builder computes them from the text, so the producer's are made up here to show they are not
 * what it sends. The store digest is never sent, so the fixture has none.
 */
function produced(source: Fixture): Record<string, unknown> {
  const payload = absolutePaths(source.payload);
  if (source.event === "artifact.recorded") return { ...payload, digest: STORE_DIGEST };
  const key = CONTENT[source.event];
  return key ? { ...payload, [key]: { length: 1, digest: sha("made up"), text: CONTENT_TEXT } } : payload;
}

/** The envelope expected from `produced(source)`: the fixture, its content digested from CONTENT_TEXT. */
function expected(source: Fixture): Fixture {
  const key = CONTENT[source.event];
  if (!key) return source;
  return {
    ...source,
    payload: { ...source.payload, [key]: { length: CONTENT_TEXT.length, digest: sha(CONTENT_TEXT) } },
  };
}

describe("golden envelopes", () => {
  it.each([...HOOK_EVENTS])("%s: builds exactly its fixture, as canonical JSON", (event) => {
    const source = fixture(event);
    const want = expected(source);
    const result = built(buildHookEnvelope(lifecycle(source, produced(source)), contextOf(source)));
    expect(result.parsed).toEqual(want);
    expect(result.text).toBe(canonical(want));
    expect(result.text).not.toContain(STORE_DIGEST);
    expect(result.envelope).toEqual(want);
    expect(HOOK_ENVELOPE_SCHEMAS[event].parse(result.parsed)).toEqual(want);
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
            lifecycle(source, produced(source)),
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

describe("content metadata the builder cannot verify", () => {
  const modes = ["summary", "full"] as const;
  const inMode = (source: Fixture, mode: (typeof modes)[number]) =>
    contextOf(source, { hook: { id: source.hookId, payload: mode } });

  it("leaves out optional content given as a length and digest alone, and says so", () => {
    // Harmless: nothing secret about it, and still not passed on, since nothing shows what text it is of.
    const source = fixture("tool.post");
    const digest = sha("hello");
    const event = lifecycle(source, { ...source.payload, output: { length: 5, digest } });
    for (const mode of modes) {
      const result = built(buildHookEnvelope(event, inMode(source, mode)));
      expect(result.parsed.payload).not.toHaveProperty("output");
      expect(result.text).not.toContain(digest);
      expect(result.parsed.limits).toEqual({ truncated: ["payload.output"], redacted: true });
      expect(checkDeliverableHookEnvelope(result.bytes).ok).toBe(true);
    }
  });

  it.each([
    ["prompt.pre", "prompt"],
    ["memory.admitting", "text"],
  ] as const)("refuses %s whose required content has no text, naming the field and never its digest", (event, key) => {
    const source = fixture(event);
    const digest = sha("hello");
    for (const mode of modes) {
      let message = "";
      try {
        buildHookEnvelope(lifecycle(source, { ...source.payload, [key]: { length: 5, digest } }), inMode(source, mode));
      } catch (error) {
        expect(error).toMatchObject({ code: "INTERNAL" });
        message = (error as Error).message;
      }
      expect(message).toContain(`payload.${key}`);
      expect(message).not.toContain(digest);
    }
  });

  it("replaces a producer's length and digest with those of the redacted text", () => {
    const source = fixture("prompt.pre");
    const raw = `use ${INPUT_SECRET}`;
    const event = lifecycle(source, { followUp: 0, prompt: { length: raw.length, digest: sha(raw), text: raw } });
    const result = built(buildHookEnvelope(event, contextOf(source)));
    expect(result.parsed.payload.prompt).toEqual({ length: "use [REDACTED]".length, digest: sha("use [REDACTED]") });
    expect(result.text).not.toContain(sha(raw));
  });

  it("never says an envelope is redacted when the run's redaction did not finish", () => {
    const source = fixture("tool.post");
    const context = contextOf(source);
    const secrets = {
      redactSecrets: (): never => {
        throw new Error("redaction unavailable");
      },
    };
    expect(() =>
      buildHookEnvelope(lifecycle(source, produced(source)), { ...context, run: { ...context.run!, secrets } }),
    ).toThrow(/redaction unavailable/);
  });
});

// The real path, with #1932 combined: records as a store hands them back, mapped by the lifecycle
// bus's own mappers (`mapRunEvent`), checked as the bus checks them (`checkLifecycleEvent`), then
// built. The mappers carry two values taken before this builder's redaction: `tool.post`'s output
// digest (of the log's body) and `artifact.recorded`'s store digest (`contentHash`). Neither may
// leave, nor a canary the run's redaction knows.
describe("the lifecycle bus's mappers, through the builder", () => {
  const modes = ["summary", "full"] as const;
  const hex = (text: string) => createHash("sha256").update(text, "utf8").digest("hex");
  /** A harmless synthetic value standing in for a secret; the run's redaction knows it (`beforeAll`). */
  const canary = CANARY;
  const toolBody = { text: `token=${canary}\n`, length: canary.length + 7 };
  const artifactBody = `# Review\nChecked with ${canary}.\n`;
  /** The store's address for the artifact's body: a known digest that must never be sent. */
  const contentHash = hex(artifactBody);

  /** Each record mapped and checked as the bus does, in order, from one fold. */
  const mapped = (records: readonly OrreryEvent[], runId = RUN): RawLifecycleEvent[] => {
    const fold = new RunLifecycleFold(runId);
    return records.flatMap((record) =>
      mapRunEvent(fold, record).map((event) => {
        const checked = checkLifecycleEvent(event);
        if (!checked) throw new Error(`the mapper made an invalid ${event.name}`);
        return checked;
      }),
    );
  };

  const golden = fixture("tool.post");
  const contextFor = (event: LifecycleEvent, payload: (typeof modes)[number]): HookEnvelopeContext => {
    const { stepRunId } = event as { stepRunId?: string };
    return {
      hook: { id: golden.hookId, payload },
      delivery: { id: golden.deliveryId, redelivery: false },
      daemon: golden.daemon,
      workspaceRoot: ROOT,
      run: {
        run: golden.run!,
        ...(stepRunId === undefined ? {} : { step: { ...golden.step!, id: stepRunId } }),
        secrets: runContext,
      },
    };
  };

  const log = runLog([
    created,
    { type: "run.started", payload: {} },
    scheduled("build"),
    { type: "step.started", payload: { stepRunId: STEP, inputArtifactIds: [] } },
    {
      type: "agent.update",
      payload: {
        stepRunId: STEP,
        sessionId: SESSION,
        update: { kind: "tool_call", toolCallId: "toolu_01", title: `cat ${canary}.txt`, toolKind: "read" },
      },
    },
    {
      type: "agent.update",
      payload: {
        stepRunId: STEP,
        sessionId: SESSION,
        update: { kind: "tool_call_update", toolCallId: "toolu_01", status: "completed", result: toolBody },
      },
    },
    {
      type: "artifact.recorded",
      payload: {
        stepRunId: STEP,
        artifact: {
          ...artifact,
          name: `review-${canary}`,
          contentHash,
          size: Buffer.byteLength(artifactBody, "utf8"),
        },
      },
    },
  ]);
  const events = mapped(log);
  const named = <E extends LifecycleEvent["name"]>(name: E) => {
    const found = events.find((event) => event.name === name);
    if (!found) throw new Error(`the mapper made no ${name}`);
    return found;
  };

  it("the mappers do carry both pre-delivery digests and the canary, inside Orrery", () => {
    const toolPost = named("tool.post");
    expect(toolPost.payload).toMatchObject({
      title: { text: `cat ${canary}.txt` },
      output: { length: toolBody.length, digest: `sha256:${hex(toolBody.text)}` },
    });
    const recorded = named("artifact.recorded");
    expect(recorded.payload).toMatchObject({ name: `review-${canary}`, digest: `sha256:${contentHash}` });
  });

  it.each(modes)("%s: neither the canary nor the store digest nor the output digest is in the bytes", (mode) => {
    for (const name of ["tool.post", "artifact.recorded"] as const) {
      const result = built(buildHookEnvelope(named(name), contextFor(named(name), mode)));
      for (const forbidden of [canary, contentHash, hex(toolBody.text), hex(artifactBody)])
        expect(result.text, `${name}: ${forbidden}`).not.toContain(forbidden);
      expect(result.text).toContain("[REDACTED]");
      expect(checkDeliverableHookEnvelope(result.bytes).ok).toBe(true);
      expect(result.parsed.limits.redacted).toBe(true);
    }
    const recorded = built(buildHookEnvelope(named("artifact.recorded"), contextFor(named("artifact.recorded"), mode)));
    expect(recorded.parsed.payload).toEqual({
      artifactId: artifact.id,
      kind: artifact.kind,
      name: "review-[REDACTED]",
      size: Buffer.byteLength(artifactBody, "utf8"),
    });
    // Never part of an envelope, so not something the envelope cut.
    expect(recorded.parsed.limits.truncated).toEqual([]);
    const toolPost = built(buildHookEnvelope(named("tool.post"), contextFor(named("tool.post"), mode)));
    expect(toolPost.parsed.payload).not.toHaveProperty("output");
    expect(toolPost.parsed.payload.title).toEqual({ text: "cat [REDACTED].txt", length: "cat [REDACTED].txt".length });
    expect(toolPost.parsed.limits).toEqual({ truncated: ["payload.output"], redacted: true });
  });

  it.each(modes)("%s: no envelope built from a whole mapped run log carries an artifact's store digest", (mode) => {
    const events = mapped(fullRunLog());
    expect(events.map((event) => event.name)).toContain("artifact.recorded");
    for (const event of events) {
      const result = built(buildHookEnvelope(event, contextFor(event, mode)));
      expect(result.text, event.name).not.toContain(artifact.contentHash);
      if (event.name === "artifact.recorded") expect(result.parsed.payload).not.toHaveProperty("digest");
    }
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
