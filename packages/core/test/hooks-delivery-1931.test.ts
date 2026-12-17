// The hooks contract's delivery boundary (#1931, experimental flag `hooks`; docs/hooks.md): the
// payload mode every envelope names, what a summary envelope cannot hold, and the last check an
// envelope passes before it leaves Orrery (redacted, true to its mode, within its byte bound,
// measured on its exact canonical bytes). Pure schemas and serialization; nothing is sent.
import { readFileSync, readdirSync } from "node:fs";
import { describe, expect, it } from "vitest";
import {
  HOOK_DELIVERY_ENVELOPE_SCHEMAS,
  HOOK_ENVELOPE_SCHEMAS,
  HOOK_EVENTS,
  HOOK_LIMITS,
  HookDefinitionSchema,
  HookDeliveryEnvelopeSchema,
  HookEnvelopeSchema,
  HookEnvelopeUndeliverableError,
  HookPayloadModeSchema,
  assertDeliverableHookEnvelope,
  canonicalHookJson,
  checkDeliverableHookEnvelope,
  hookEnvelopeByteLimit,
  serializeHookEnvelope,
} from "../src/index.js";

type Json = Record<string, unknown>;
const GOLDEN = new URL("./fixtures/hooks/", import.meta.url);
const DELIVERY = new URL("./fixtures/hooks-delivery/", import.meta.url);
const golden = (event: string): Json => JSON.parse(readFileSync(new URL(`${event}.json`, GOLDEN), "utf8")) as Json;
const delivery = (name: string): Json => JSON.parse(readFileSync(new URL(name, DELIVERY), "utf8")) as Json;
const utf8 = (text: string) => new TextEncoder().encode(text);
const problems = (input: unknown): string => {
  const check = checkDeliverableHookEnvelope(input);
  return check.ok ? "" : check.problems.join("; ");
};
const payloadOf = (envelope: Json) => envelope.payload as Json;

describe("the payload mode", () => {
  it("is spelled as a definition's payload setting, and every envelope names it", () => {
    expect(HookPayloadModeSchema.options).toEqual(["summary", "full"]);
    const hook = { id: "a", event: "run.started", command: { program: "/opt/hooks/a.sh" } };
    for (const payload of HookPayloadModeSchema.options)
      expect(HookDefinitionSchema.safeParse({ ...hook, payload }).success).toBe(true);
    expect(HookDefinitionSchema.safeParse({ ...hook, payload: "metadata" }).success).toBe(false);

    for (const event of HOOK_EVENTS) expect(golden(event).payloadMode).toBe("summary");
    expect(HookEnvelopeSchema.safeParse(delivery("invalid.no-payload-mode.tool.pre.json")).success).toBe(false);
    expect(HookEnvelopeSchema.safeParse({ ...golden("tool.pre"), payloadMode: "metadata" }).success).toBe(false);
  });

  it("leaves a summary envelope nowhere to put content text", () => {
    const text = { text: "the content" };
    const cases: [string, (payload: Json) => Json][] = [
      ["prompt.pre", (payload) => ({ ...payload, prompt: { ...(payload.prompt as Json), ...text } })],
      ["tool.post", (payload) => ({ ...payload, output: { ...(payload.output as Json), ...text } })],
      ["memory.admitting", (payload) => ({ ...payload, text: { ...(payload.text as Json), ...text } })],
    ];
    for (const [event, withText] of cases) {
      const summary = golden(event);
      const carrying = { ...summary, payload: withText(payloadOf(summary)) };
      const result = HookEnvelopeSchema.safeParse(carrying);
      expect(result.success, event).toBe(false);
      expect(result.error?.issues.map((issue) => issue.message).join("; ")).toMatch(/Unrecognized key: "text"/);
      expect(HOOK_ENVELOPE_SCHEMAS[event as "prompt.pre"].safeParse(carrying).success).toBe(false);
      // The same payload is a full envelope's to carry.
      expect(HookEnvelopeSchema.safeParse({ ...carrying, payloadMode: "full" }).success, event).toBe(true);
    }
  });

  it("leaves a summary envelope's paths workspace-relative or <outside>", () => {
    const envelope = golden("permission.request");
    const withPaths = (paths: string[], payloadMode = "summary") => ({
      ...envelope,
      payloadMode,
      payload: { ...payloadOf(envelope), paths },
    });
    expect(HookEnvelopeSchema.safeParse(withPaths(["src/a.ts", "<outside>", ".", "a:b"])).success).toBe(true);
    for (const path of ["/etc/hosts", "\\\\server\\share\\x", "C:\\Users\\x", "c:/x"]) {
      const result = HookEnvelopeSchema.safeParse(withPaths(["src/a.ts", path]));
      expect(result.success, path).toBe(false);
      expect(result.error?.issues[0]?.message).toMatch(/absolute paths need payload: full/);
      expect(HookEnvelopeSchema.safeParse(withPaths([path], "full")).success, path).toBe(true);
    }
  });
});

describe("the delivery boundary", () => {
  it.each([...HOOK_EVENTS])("%s: the golden envelope is deliverable, as itself and as its canonical bytes", (event) => {
    const envelope = golden(event);
    const asObject = checkDeliverableHookEnvelope(envelope);
    expect(asObject.ok).toBe(true);
    if (!asObject.ok) return;
    expect(asObject.envelope).toEqual(envelope);
    expect(asObject.bytes).toEqual(serializeHookEnvelope(envelope));
    expect(new TextDecoder().decode(asObject.bytes)).toBe(canonicalHookJson(envelope));

    const asBytes = checkDeliverableHookEnvelope(asObject.bytes);
    expect(asBytes.ok && asBytes.bytes).toBe(asObject.bytes);
    expect(HOOK_DELIVERY_ENVELOPE_SCHEMAS[event].safeParse(envelope).success).toBe(true);
  });

  it("agrees with every fixture in fixtures/hooks-delivery", () => {
    const expected: Record<string, RegExp | null> = {
      "valid.full.prompt.pre.json": null,
      "valid.full.permission.request.json": null,
      "valid.full.artifact.recorded.json": null,
      "invalid.unredacted.tool.post.json": /limits\.redacted: an envelope leaves Orrery only once every string/,
      "invalid.unredacted.full.tool.post.json": /limits\.redacted: an envelope leaves Orrery only once every string/,
      "invalid.text-in-summary.prompt.pre.json": /payload\.prompt: Unrecognized key: "text"/,
      "invalid.text-in-summary.tool.post.json": /payload\.output: Unrecognized key: "text"/,
      "invalid.absolute-path-in-summary.permission.request.json":
        /payload\.paths\.1: .*absolute paths need payload: full/,
      "invalid.no-payload-mode.tool.pre.json": /payloadMode/,
    };
    const files = readdirSync(DELIVERY).filter((name) => name.endsWith(".json"));
    expect(files.sort()).toEqual(Object.keys(expected).sort());
    for (const [name, problem] of Object.entries(expected)) {
      const envelope = delivery(name);
      if (problem === null) {
        expect(problems(envelope), name).toBe("");
        expect(HookDeliveryEnvelopeSchema.parse(envelope)).toEqual(envelope);
      } else {
        expect(problems(envelope), name).toMatch(problem);
        expect(problems(serializeHookEnvelope(envelope)), name).toMatch(problem);
      }
    }
    // Unredacted is the shape of an envelope, but never one that may be sent.
    expect(HookEnvelopeSchema.safeParse(delivery("invalid.unredacted.tool.post.json")).success).toBe(true);
  });

  it.each(["valid.full.prompt.pre", "valid.full.artifact.recorded"])(
    "%s: serializes byte for byte as the canonical fixture, and takes those bytes as they are",
    (name) => {
      const bytes = new Uint8Array(readFileSync(new URL(`${name}.bytes`, DELIVERY)));
      const envelope = delivery(`${name}.json`);
      expect(serializeHookEnvelope(envelope)).toEqual(bytes);
      const check = checkDeliverableHookEnvelope(bytes);
      expect(check.ok && check.bytes).toBe(bytes);
      expect(check.ok && check.envelope).toEqual(envelope);
    },
  );

  it("delivers artifact.recorded without the store's digest, in either mode", () => {
    for (const envelope of [golden("artifact.recorded"), delivery("valid.full.artifact.recorded.json")]) {
      expect(payloadOf(envelope)).not.toHaveProperty("digest");
      expect(problems(envelope), String(envelope.payloadMode)).toBe("");
      expect(new TextDecoder().decode(serializeHookEnvelope(envelope))).not.toMatch(/digest|sha256:/);
    }
    // Optional, not forbidden: the shape still takes one, should a verified final-redaction path
    // ever produce it. None does in version 1, and the envelope builder never sends one.
    const withDigest = {
      ...golden("artifact.recorded"),
      payload: { ...payloadOf(golden("artifact.recorded")), digest: `sha256:${"0".repeat(64)}` },
    };
    expect(problems(withDigest)).toBe("");
  });

  it("refuses bytes that are not exactly the canonical JSON of what they hold", () => {
    const envelope = delivery("valid.full.prompt.pre.json");
    const canonical = canonicalHookJson(envelope);
    expect(problems(utf8(canonical))).toBe("");
    for (const bytes of [
      utf8(JSON.stringify(envelope)), // keys in file order
      utf8(JSON.stringify(envelope, null, 2)),
      utf8(`${canonical}\n`),
      utf8(`\uFEFF${canonical}`),
    ])
      expect(problems(bytes)).toMatch(/not its canonical JSON|not one JSON document/);
    expect(problems(utf8(`${canonical}${canonical}`))).toMatch(/not one JSON document in UTF-8/);
    expect(problems(new Uint8Array([0x7b, 0xff, 0x7d]))).toMatch(/not one JSON document in UTF-8/);
  });

  describe("byte bounds, on the canonical bytes", () => {
    // `filler` set to `n` single-byte characters gives an envelope exactly `size` bytes long.
    const sized = (base: Json, fill: (envelope: Json, filler: string) => Json, size: number) => {
      const empty = serializeHookEnvelope(fill(base, "")).length;
      return fill(base, "a".repeat(size - empty));
    };
    const fullText = (envelope: Json, text: string): Json => ({
      ...envelope,
      // A fixed length, so the filler alone moves the size.
      payload: { ...payloadOf(envelope), prompt: { ...(payloadOf(envelope).prompt as Json), length: 9_999_999, text } },
    });
    const onePath = (envelope: Json, path: string): Json => ({
      ...envelope,
      payload: { ...payloadOf(envelope), paths: [`p${path}`] },
    });

    it("hold a full envelope to 1 MiB, inclusive", () => {
      const bound = hookEnvelopeByteLimit("full");
      expect(bound).toBe(HOOK_LIMITS.envelopeFullBytes);
      const base = delivery("valid.full.prompt.pre.json");
      const atBound = sized(base, fullText, bound);
      expect(serializeHookEnvelope(atBound).length).toBe(bound);
      expect(problems(atBound)).toBe("");
      expect(problems(serializeHookEnvelope(atBound))).toBe("");
      const over = sized(base, fullText, bound + 1);
      expect(problems(over)).toMatch(
        new RegExp(`${bound + 1} bytes as canonical JSON; a full envelope is at most ${bound}`),
      );
      expect(problems(serializeHookEnvelope(over))).toMatch(/a full envelope is at most/);
      expect(() => assertDeliverableHookEnvelope(over)).toThrow(HookEnvelopeUndeliverableError);
    });

    it("count UTF-8 bytes, not characters", () => {
      const bound = hookEnvelopeByteLimit("full");
      const base = delivery("valid.full.prompt.pre.json");
      const empty = serializeHookEnvelope(fullText(base, "")).length;
      // Fewer characters than the bound has bytes, but two bytes each.
      const wide = fullText(base, "é".repeat(Math.ceil((bound - empty) / 2) + 1));
      expect(canonicalHookJson(wide).length).toBeLessThan(bound);
      expect(problems(wide)).toMatch(/a full envelope is at most/);
    });

    it("hold a summary envelope to 64 KiB, inclusive, even where a full one would fit", () => {
      const bound = hookEnvelopeByteLimit("summary");
      expect(bound).toBe(HOOK_LIMITS.envelopeBytes);
      const base = golden("tool.pre");
      const atBound = sized(base, onePath, bound);
      expect(serializeHookEnvelope(atBound).length).toBe(bound);
      expect(problems(atBound)).toBe("");
      const over = sized(base, onePath, bound + 1);
      expect(problems(over)).toMatch(/a summary envelope is at most 65536/);
      expect(problems({ ...over, payloadMode: "full" })).toBe("");
      // The structural schema says nothing about size; the delivery schema does.
      expect(HookEnvelopeSchema.safeParse(over).success).toBe(true);
      expect(HookDeliveryEnvelopeSchema.safeParse(over).success).toBe(false);
      expect(HOOK_DELIVERY_ENVELOPE_SCHEMAS["tool.pre"].safeParse(over).success).toBe(false);
    });
  });

  it("throws naming fields, never their values", () => {
    const envelope = delivery("invalid.text-in-summary.prompt.pre.json");
    const text = (payloadOf(envelope).prompt as { text: string }).text;
    let thrown: unknown;
    try {
      assertDeliverableHookEnvelope(envelope);
    } catch (error) {
      thrown = error;
    }
    expect(thrown).toBeInstanceOf(HookEnvelopeUndeliverableError);
    const error = thrown as HookEnvelopeUndeliverableError;
    expect(error.problems).toEqual(['payload.prompt: Unrecognized key: "text"']);
    expect(error.message).not.toContain(text);
    const ok = assertDeliverableHookEnvelope(golden("prompt.pre"));
    expect(ok.bytes).toEqual(serializeHookEnvelope(golden("prompt.pre")));
  });
});
