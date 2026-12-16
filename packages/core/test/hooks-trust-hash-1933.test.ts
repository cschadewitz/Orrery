/** #1933: canonical hook JSON and the trust hash over a definition and its program's digest. */
import { describe, expect, it } from "vitest";
import {
  HookDefinitionSchema,
  canonicalHookJson,
  hookDigest,
  hookTrustDocument,
  hookTrustHash,
  type HookDefinition,
  type HookTrustSubject,
} from "@orrery/core";

const definition = HookDefinitionSchema.parse({
  id: "no-prod-psql",
  event: "tool.pre",
  match: { kind: "execute", tool: "*psql*" },
  command: { program: "/opt/hooks/deny-prod.mjs", interpreter: "node", args: ["--strict"] },
  timeout: 5,
  env: { MODE: "enforce", TOKEN: { secret: "pager-token" } },
});
const program = hookDigest("#!/usr/bin/env node\nprocess.exit(2)\n");
const subject: HookTrustSubject = {
  origin: { scope: "daemon" },
  definition,
  programDigest: program,
  interpreterPath: "/usr/bin/node",
};

/** `value` with every object's keys in reverse order. */
function reversed(value: unknown): unknown {
  if (Array.isArray(value)) return value.map(reversed);
  if (value === null || typeof value !== "object") return value;
  return Object.fromEntries(
    Object.entries(value)
      .reverse()
      .map(([key, item]) => [key, reversed(item)]),
  );
}

describe("canonical hook JSON (#1933)", () => {
  it("sorts keys, keeps array order, drops undefined properties and has no whitespace", () => {
    expect(canonicalHookJson({ b: [3, { y: 1, x: "é" }], a: null, c: undefined, d: true })).toBe(
      '{"a":null,"b":[3,{"x":"é","y":1}],"d":true}',
    );
  });

  it.each([Number.NaN, Number.POSITIVE_INFINITY, 1n, () => 1, Symbol("s"), new Date(0), new Map(), [undefined]])(
    "refuses %s rather than coercing it",
    (value) => {
      expect(() => canonicalHookJson(value)).toThrow(TypeError);
    },
  );
});

describe("the trust hash (#1933)", () => {
  it("is the same for definitions that differ only in key order", () => {
    const shuffled = HookDefinitionSchema.parse(reversed(definition));
    expect(JSON.stringify(shuffled)).not.toBe(JSON.stringify(definition));
    expect(hookTrustHash({ ...subject, definition: shuffled })).toBe(hookTrustHash(subject));
    expect(hookTrustHash(subject)).toMatch(/^sha256:[0-9a-f]{64}$/);
  });

  const changes: [string, Partial<HookDefinition>][] = [
    ["the id", { id: "no-prod-psql-2" }],
    ["the event", { event: ["tool.pre"] }],
    ["the matcher", { match: { kind: "execute", tool: "*psql" } }],
    ["the program path", { command: { ...definition.command!, program: "/opt/hooks/other.mjs" } }],
    ["the arguments", { command: { ...definition.command!, args: ["--strict", "--x"] } }],
    ["the interpreter name", { command: { ...definition.command!, interpreter: "nodejs" } }],
    ["the timeout", { timeout: 6 }],
    ["the payload setting", { payload: "full" }],
    ["a literal env value", { env: { ...definition.env, MODE: "audit" } }],
    ["a secret id", { env: { ...definition.env, TOKEN: { secret: "other" } } }],
    ["enabled", { enabled: false }],
    ["coverage", { coverage: "required" }],
  ];
  it.each(changes)("changes with %s", (_, change) => {
    expect(hookTrustHash({ ...subject, definition: { ...definition, ...change } })).not.toBe(hookTrustHash(subject));
  });

  it("changes with the program's bytes, the interpreter's path and where the hook is declared", () => {
    const base = hookTrustHash(subject);
    expect(hookTrustHash({ ...subject, programDigest: hookDigest("#!/usr/bin/env node\nprocess.exit(0)\n") })).not.toBe(
      base,
    );
    expect(hookTrustHash({ ...subject, interpreterPath: "/usr/local/bin/node" })).not.toBe(base);
    expect(hookTrustHash({ ...subject, interpreterPath: undefined })).not.toBe(base);
    expect(hookTrustHash({ ...subject, origin: { scope: "workflow", workflowId: "ai-sdlc" } })).not.toBe(base);
    expect(hookTrustHash({ ...subject, origin: { scope: "node", workflowId: "ai-sdlc", nodeId: "build" } })).not.toBe(
      hookTrustHash({ ...subject, origin: { scope: "node", workflowId: "ai-sdlc", nodeId: "test" } }),
    );
  });

  it("is computed over a versioned document of the scope, source, definition, digest and interpreter", () => {
    expect(JSON.parse(hookTrustDocument(subject))).toEqual({
      version: 1,
      scope: "daemon",
      sourceId: "daemon",
      definition,
      programDigest: program,
      interpreterPath: "/usr/bin/node",
    });
    expect(hookTrustHash(subject)).toBe(hookDigest(hookTrustDocument(subject)));
  });

  it("needs a program digest for a command hook and refuses one otherwise", () => {
    expect(() => hookTrustHash({ ...subject, programDigest: undefined })).toThrow(/program digest/);
    expect(() => hookTrustHash({ ...subject, programDigest: "sha256:ABC" })).toThrow(/sha256/);
    const http = HookDefinitionSchema.parse({ id: "web", event: "run.finished", http: { url: "https://x.example/" } });
    expect(hookTrustHash({ origin: { scope: "daemon" }, definition: http })).toMatch(/^sha256:/);
    expect(() => hookTrustHash({ origin: { scope: "daemon" }, definition: http, programDigest: program })).toThrow();
  });
});
