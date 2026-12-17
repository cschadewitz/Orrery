/**
 * #1942: where an `http` hook may post. The allow-list (empty by default), https unless loopback, no
 * credentials in a URL, and each part of an entry matched on its own, so a `*` in the host cannot
 * reach the path and one in the path cannot change the host. Checked at validation: the daemon's
 * hooks by `OrreryConfigSchema`, a workflow's by `hookLoadIssues`.
 */
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  CONFIG_HOOKS_VERSION,
  expandHookWord,
  HookDefinitionSchema,
  hookHttpUrlRefusal,
  hookLoadIssues,
  isHookLoopbackAddress,
  OrreryConfigSchema,
  parseOrreryConfig,
  WorkflowDefinitionSchema,
} from "@orrery/core";

afterEach(() => {
  vi.unstubAllEnvs();
});

describe("hookHttpUrlRefusal (#1942)", () => {
  const allowed = ["https://hooks.example.com/*", "https://*.corp.example/orrery", "http://127.0.0.1:*/*"];

  const cases: [url: string, refusal: string | undefined, list?: readonly string[] | "absent"][] = [
    ["https://hooks.example.com/orrery", undefined],
    ["https://HOOKS.example.com:443/a/../orrery", undefined],
    ["https://hooks.example.com", undefined],
    ["https://a.b.corp.example/orrery", undefined],
    ["http://127.0.0.1:8080/x", undefined],
    // Nothing is allowed by default.
    ["https://hooks.example.com/orrery", "not-allowed", []],
    ["https://hooks.example.com/orrery", "not-allowed", "absent"],
    // Each part on its own: the host cannot be reached through the path, nor the path through the host.
    ["https://evil.example/hooks.example.com/x", "not-allowed"],
    ["https://hooks.example.com.evil.example/x", "not-allowed"],
    ["https://evil.example/.corp.example/orrery", "not-allowed"],
    ["https://a.corp.example/orrery/more", "not-allowed"],
    ["https://hooks.example.com:8443/orrery", "not-allowed"],
    ["http://hooks.example.com/orrery", "scheme"],
    ["http://10.0.0.1/x", "scheme", ["http://10.0.0.1/*"]],
    ["https://user:pass@hooks.example.com/orrery", "credentials"],
    ["https://hooks.example.com@evil.example/orrery", "credentials"],
    ["not a url", "invalid"],
  ];
  for (const [url, refusal, list = allowed] of cases)
    it(`${url} -> ${String(refusal)}${list === "absent" ? " (no list)" : ""}`, () => {
      expect(hookHttpUrlRefusal(url, list === "absent" ? undefined : list)).toBe(refusal);
    });

  it("counts only loopback hosts and peers as loopback", () => {
    expect(hookHttpUrlRefusal("http://localhost:9/x", ["http://localhost:*/*"])).toBeUndefined();
    expect(hookHttpUrlRefusal("http://[::1]:9/x", ["http://[::1]:*/*"])).toBeUndefined();
    expect(hookHttpUrlRefusal("http://127.1:9/x", ["http://127.0.0.1:*/*"])).toBeUndefined();
    expect(hookHttpUrlRefusal("http://localhost.evil.example/x", ["http://*/*"])).toBe("scheme");
    expect(isHookLoopbackAddress("127.0.0.1")).toBe(true);
    expect(isHookLoopbackAddress("::ffff:127.0.0.1")).toBe(true);
    expect(isHookLoopbackAddress("::1")).toBe(true);
    expect(isHookLoopbackAddress("10.0.0.1")).toBe(false);
    expect(isHookLoopbackAddress("localhost")).toBe(false);
    expect(isHookLoopbackAddress(undefined)).toBe(false);
  });

  it("does not backtrack without bound on a long pattern", () => {
    const pattern = `https://h.example/${"*a".repeat(500)}b`;
    const started = performance.now();
    expect(hookHttpUrlRefusal(`https://h.example/${"a".repeat(2000)}`, [pattern])).toBe("not-allowed");
    expect(performance.now() - started).toBeLessThan(2_000);
  });
});

describe("an http definition (#1942)", () => {
  const define = (http: Record<string, unknown>) =>
    HookDefinitionSchema.safeParse({ id: "h", event: "run.finished", http: { url: "https://h.example/x", ...http } });

  it("refuses credentials in the URL, framing and Orrery headers, and a literal with a line break", () => {
    expect(define({ url: "https://u:p@h.example/x" }).success).toBe(false);
    expect(define({ headers: { Host: "x" } }).success).toBe(false);
    expect(define({ headers: { "Content-Length": "1" } }).success).toBe(false);
    expect(define({ headers: { "Orrery-Delivery": "x" } }).success).toBe(false);
    expect(define({ headers: { "X-A": "a\r\nX-B: b" } }).success).toBe(false);
    expect(define({ headers: { "X-A": "1", "x-a": "2" } }).success).toBe(false);
    expect(define({ headers: { "X-Token": { secret: "tok" } }, signingKey: { secret: "sign" } }).success).toBe(true);
  });
});

describe("the allow-list is checked at validation (#1942)", () => {
  const secrets = { sign: { host: "local", provider: "env", name: "SIGN" } };
  const daemonConfig = (allowedUrls: string[] | undefined) => ({
    version: CONFIG_HOOKS_VERSION,
    secrets,
    hooks: {
      ...(allowedUrls ? { http: { allowedUrls } } : {}),
      list: [{ id: "notify", event: "run.finished", http: { url: "https://hooks.example.com/orrery" } }],
    },
  });

  it("refuses a daemon hook whose URL the list does not take, and takes one it does", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    for (const list of [undefined, [], ["https://other.example/*"]]) {
      const parsed = OrreryConfigSchema.safeParse(daemonConfig(list));
      expect(parsed.success).toBe(false);
      expect(parsed.error!.issues).toContainEqual(
        expect.objectContaining({
          path: ["hooks", "list", 0, "http", "url"],
          message: expect.stringContaining("allowedUrls"),
        }),
      );
    }
    expect(OrreryConfigSchema.safeParse(daemonConfig(["https://hooks.example.com/*"])).success).toBe(true);
  });

  it("refuses a workflow's or a node's http hook whose URL the daemon's list does not take", async () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "hooks");
    const config = parseOrreryConfig({
      version: CONFIG_HOOKS_VERSION,
      hooks: { http: { allowedUrls: ["https://hooks.example.com/*"] } },
    });
    const workflow = WorkflowDefinitionSchema.parse({
      id: "flow",
      name: "Flow",
      version: "1",
      start: "start",
      capabilities: { hooks: true },
      hooks: [
        { id: "ok", event: "run.finished", http: { url: "https://hooks.example.com/a" } },
        { id: "elsewhere", event: "run.finished", http: { url: "https://evil.example/a" } },
      ],
      nodes: {
        start: { type: "start" },
        work: {
          type: "agent",
          agent: { role: "r" },
          prompt: "p",
          hooks: [{ id: "plain", event: "step.finished", http: { url: "http://hooks.example.com/a" } }],
        },
        done: { type: "end" },
      },
      edges: [
        { from: "start", to: "work" },
        { from: "work", to: "done" },
      ],
    });
    const issues = await hookLoadIssues({ config, workflows: [workflow], configDir: "/tmp" });
    expect(issues).toEqual([
      { path: "workflows.flow.hooks[1].http.url", message: expect.stringContaining("allowedUrls") },
      { path: "workflows.flow.nodes.work.hooks[0].http.url", message: expect.stringContaining("https") },
    ]);
  });
});

describe("hook strings are scanned in linear time (CodeQL polynomial-regex findings)", () => {
  it("matches an allow-list entry with a fragment and a long run of quotes or hashes quickly", () => {
    const started = Date.now();
    const quotes = `http://${'"'.repeat(50_000)}`;
    const hashes = `https://example.test/x${"#".repeat(50_000)}`;
    expect(hookHttpUrlRefusal("https://example.test/x", [quotes, hashes])).toBeUndefined();
    expect(Date.now() - started).toBeLessThan(1_000);
  });

  it("an entry's fragment is ignored and an entry without a scheme matches nothing", () => {
    expect(hookHttpUrlRefusal("https://example.test/a", ["https://example.test/a#frag"])).toBeUndefined();
    expect(hookHttpUrlRefusal("https://example.test/a", ["example.test/a"])).toBe("not-allowed");
  });

  it("expands ${ORRERY_*} references, leaves an unclosed one, and stays fast on many unclosed ones", () => {
    const variables = { ORRERY_CONFIG_DIR: "/c", ORRERY_HOOKS_DIR: "/c/hooks" };
    expect(expandHookWord("${ORRERY_HOOKS_DIR}/a ${ORRERY_CONFIG_DIR}", variables)).toBe("/c/hooks/a /c");
    expect(expandHookWord("a ${ORRERY_HOOKS_DIR", variables)).toBe("a ${ORRERY_HOOKS_DIR");
    expect(() => expandHookWord("${HOME}", variables)).toThrow(/not a hook command variable/);
    const started = Date.now();
    expect(expandHookWord(`\${{${"${{|".repeat(50_000)}`, variables)).toContain("${{|");
    expect(Date.now() - started).toBeLessThan(1_000);
  });
});
