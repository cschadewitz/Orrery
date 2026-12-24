// The feature flag registry (packages/core/src/features.ts, docs/WORKSTREAMS.md).
import { afterEach, describe, expect, it } from "vitest";
import {
  FEATURES,
  experimentalOptIns,
  featureChoice,
  experimentalWarningsTurnedOn,
  featureEnabled,
  featureRegistry,
  featureTurnOn,
  featureWarning,
  featuresAt,
  setProcessOptIns,
  type FeatureFlag,
} from "../src/features.js";
import { parseOrreryConfig } from "../src/config.js";

const planner: FeatureFlag = { name: "planner-v2", stage: "incubating", issue: 1, summary: "the new planner" };
const flags: FeatureFlag[] = [
  planner,
  { name: "remote-judge", stage: "experimental", issue: 2, summary: "a remote judge" },
  { name: "live-counts", stage: "stable", issue: 3, summary: "live counts" },
];
const registry = featureRegistry(flags);

describe("the feature flag registry", () => {
  it("keeps an incubating flag off unless ORRERY_INCUBATING names it or says all", () => {
    expect(registry.enabled("planner-v2", { env: {} })).toBe(false);
    // Configuration cannot reach it: an opt-in is ignored.
    expect(registry.enabled("planner-v2", { env: {}, optIns: { "planner-v2": true } })).toBe(false);
    expect(registry.enabled("planner-v2", { env: { ORRERY_INCUBATING: "other, planner-v2" } })).toBe(true);
    expect(registry.enabled("planner-v2", { env: { ORRERY_INCUBATING: "all" } })).toBe(true);
    expect(registry.enabled("planner-v2", { env: { ORRERY_INCUBATING: "planner" } })).toBe(false);
  });

  it("turns an experimental flag on by the owner's opt-in or ORRERY_EXPERIMENTAL, never by ORRERY_INCUBATING", () => {
    expect(registry.enabled("remote-judge", { env: {} })).toBe(false);
    expect(registry.enabled("remote-judge", { env: {}, optIns: { "remote-judge": true } })).toBe(true);
    expect(registry.enabled("remote-judge", { env: { ORRERY_EXPERIMENTAL: "remote-judge" } })).toBe(true);
    expect(registry.enabled("remote-judge", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    // `all` belongs to the incubating test switch only: no blanket opt-in to every experiment.
    expect(registry.enabled("remote-judge", { env: { ORRERY_EXPERIMENTAL: "all" } })).toBe(false);
    expect(registry.enabled("remote-judge", { env: { ORRERY_EXPERIMENTAL: "all,other" } })).toBe(false);
    expect(registry.enabled("planner-v2", { env: { ORRERY_INCUBATING: "all" } })).toBe(true);
  });

  it("keeps a stable flag on", () => {
    expect(registry.enabled("live-counts", { env: {} })).toBe(true);
  });

  it("throws on an unknown name, so a typo fails loudly", () => {
    expect(() => registry.enabled("planer-v2", { env: {} })).toThrow(/unknown feature flag "planer-v2"/);
  });

  it("lists the flags at a stage", () => {
    expect(registry.atStage("incubating").map((f) => f.name)).toEqual(["planner-v2"]);
  });

  it.each([
    ["a name that is not kebab-case", [{ ...planner, name: "PlannerV2" }], /not kebab-case/],
    ["a name listed twice", [planner, planner], /listed twice/],
    ["no tracking issue", [{ ...planner, issue: 0 }], /no tracking issue/],
  ] satisfies [string, FeatureFlag[], RegExp][])("refuses %s", (_, list, message) => {
    expect(() => featureRegistry(list)).toThrow(message);
  });

  it("holds a well-formed product list, with no incubating flag on by default", () => {
    const product = featureRegistry(FEATURES);
    for (const flag of product.atStage("incubating")) expect(product.enabled(flag.name, { env: {} })).toBe(false);
  });

  it("registers the daemon dashboard as experimental (#2020): off by default, on only by an owner opt-in, with a warning", () => {
    const flag = FEATURES.find((entry) => entry.name === "daemon-dashboard");
    expect(flag).toMatchObject({ stage: "experimental", issue: 2002 });
    expect(featureEnabled("daemon-dashboard", { env: {} })).toBe(false);
    expect(featureEnabled("daemon-dashboard", { env: {}, optIns: { "daemon-dashboard": true } })).toBe(true);
    expect(featureEnabled("daemon-dashboard", { env: { ORRERY_EXPERIMENTAL: "daemon-dashboard" } })).toBe(true);
    // The incubating switch no longer reaches it, `all` included.
    expect(featureEnabled("daemon-dashboard", { env: { ORRERY_INCUBATING: "daemon-dashboard" } })).toBe(false);
    expect(featureEnabled("daemon-dashboard", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    expect(featuresAt("incubating").map((entry) => entry.name)).not.toContain("daemon-dashboard");
    expect(() => parseOrreryConfig({ experimental: { "daemon-dashboard": true } })).not.toThrow();
    expect(featureTurnOn("daemon-dashboard")).toBe(
      "the experimental 'daemon-dashboard' flag: set experimental: { daemon-dashboard: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=daemon-dashboard",
    );
    // What the owner accepts: read-only, where it is served, sign-in, and what the daemon cannot see.
    const warning = featureWarning("daemon-dashboard");
    expect(warning).toMatch(/^The daemon dashboard is experimental\./);
    expect(warning).toMatch(/read-only/);
    expect(warning).toMatch(/on loopback by default/);
    expect(warning).toMatch(/--dashboard-lan or --tailnet-ingress/);
    expect(warning).toMatch(/must sign in, with a credential or with your approval/);
    expect(warning).toMatch(/do not expose it to the public internet by themselves/);
    expect(warning).toMatch(/no port forward, no tunnel, no Tailscale Funnel/);
    expect(warning).toMatch(/cannot detect a plain TCP forward/);
  });

  it("keeps the Claude Agent SDK and Codex app-server routes experimental and off by default (#1132, #1168)", () => {
    for (const name of ["claude-agent-sdk", "codex-app-server"]) {
      expect(FEATURES.find((flag) => flag.name === name)?.stage).toBe("experimental");
      expect(featureEnabled(name, { env: {} })).toBe(false);
      expect(featureEnabled(name, { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
      expect(featureEnabled(name, { env: {}, optIns: { [name]: true } })).toBe(true);
    }
    expect(featureWarning("claude-agent-sdk")).toBe(
      "The Claude Agent SDK integration is not officially approved by Anthropic. Use it at your own risk.",
    );
    expect(featureWarning("codex-app-server")).toBe("");
  });
});

describe("peer collaboration (#1853)", () => {
  it("registers peer-collaboration as experimental: off by default, on only by an owner opt-in, with a warning", () => {
    const flag = FEATURES.find((entry) => entry.name === "peer-collaboration");
    expect(flag).toMatchObject({ stage: "experimental", issue: 1853 });
    expect(flag?.warning).toMatch(/^Peer collaboration is experimental\./);
    expect(flag?.warning).toMatch(/another agent's words/);
    expect(flag?.warning).toMatch(/peers\.use/);
    expect(featureEnabled("peer-collaboration", { env: {} })).toBe(false);
    expect(featureEnabled("peer-collaboration", { env: { ORRERY_EXPERIMENTAL: "peer-collaboration" } })).toBe(true);
    expect(featureEnabled("peer-collaboration", { env: {}, optIns: { "peer-collaboration": true } })).toBe(true);
    // The incubating switch no longer reaches it, not even `all`.
    expect(featureEnabled("peer-collaboration", { env: { ORRERY_INCUBATING: "peer-collaboration" } })).toBe(false);
    expect(featureEnabled("peer-collaboration", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    expect(() => parseOrreryConfig({ experimental: { "peer-collaboration": true } })).not.toThrow();
  });

  it("keeps the stdio shim experimental, and useful only beside peer-collaboration", () => {
    expect(FEATURES.find((entry) => entry.name === "peer-stdio-shim")).toMatchObject({ stage: "experimental" });
    expect(FEATURES.find((entry) => entry.name === "peer-stdio-shim")?.summary).toMatch(
      /only with `peer-collaboration` on/,
    );
    // Turning both on asks for both warnings, each its own.
    const both = { experimental: { "peer-collaboration": true, "peer-stdio-shim": true } };
    expect(experimentalWarningsTurnedOn({}, both).map((entry) => entry.name)).toEqual([
      "peer-collaboration",
      "peer-stdio-shim",
    ]);
  });
});

describe("agent-designed UI (#1963, #1964)", () => {
  it("registers agent-ui as experimental (#1978): off by default, on only by an owner opt-in, with a warning", () => {
    const flag = FEATURES.find((entry) => entry.name === "agent-ui");
    expect(flag).toMatchObject({ stage: "experimental", issue: 1963 });
    expect(flag?.warning).toMatch(/experimental/);
    expect(flag?.warning).toMatch(/only what you may read yourself/);
    expect(flag?.warning).toMatch(/coordinator/);
    expect(featureEnabled("agent-ui", { env: {} })).toBe(false);
    expect(featureEnabled("agent-ui", { env: { ORRERY_EXPERIMENTAL: "agent-ui" } })).toBe(true);
    expect(featureEnabled("agent-ui", { env: {}, optIns: { "agent-ui": true } })).toBe(true);
    // The incubating switch no longer reaches it, not even `all`.
    expect(featureEnabled("agent-ui", { env: { ORRERY_INCUBATING: "agent-ui" } })).toBe(false);
    expect(featureEnabled("agent-ui", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    expect(() => parseOrreryConfig({ experimental: { "agent-ui": true } })).not.toThrow();
  });

  it("keeps the product list in name order", () => {
    const names = FEATURES.map((entry) => entry.name);
    expect(names).toEqual([...names].sort((a, b) => a.localeCompare(b)));
  });
});

describe("the coordinator flag (ADR 0014)", () => {
  afterEach(() => setProcessOptIns({}));

  it("is experimental (#1908): off by default, on by the owner's opt-in or ORRERY_EXPERIMENTAL", () => {
    const flag = FEATURES.find((entry) => entry.name === "coordinator");
    expect(flag).toMatchObject({ stage: "experimental", issue: 1875 });
    expect(flag?.warning).toBeUndefined();
    expect(featureEnabled("coordinator", { env: {} })).toBe(false);
    // The incubating switch no longer reaches it, `all` included.
    expect(featureEnabled("coordinator", { env: { ORRERY_INCUBATING: "coordinator" } })).toBe(false);
    expect(featureEnabled("coordinator", { env: { ORRERY_INCUBATING: "all" } })).toBe(false);
    expect(featureEnabled("coordinator", { env: { ORRERY_EXPERIMENTAL: "all" } })).toBe(false);
    expect(featureEnabled("coordinator", { env: { ORRERY_EXPERIMENTAL: "coordinator" } })).toBe(true);
    expect(featureEnabled("coordinator", { env: {}, optIns: { coordinator: true } })).toBe(true);
    setProcessOptIns({ coordinator: true });
    expect(featureEnabled("coordinator", { env: {} })).toBe(true);
    expect(parseOrreryConfig({ experimental: { coordinator: true } }).experimental).toEqual({ coordinator: true });
    expect(featureTurnOn("coordinator")).toBe(
      "the experimental 'coordinator' flag: set experimental: { coordinator: true } in orrery.config.yaml, or ORRERY_EXPERIMENTAL=coordinator",
    );
  });

  it("keeps remote use incubating behind coordinator-remote until #1902 passes", () => {
    const flag = FEATURES.find((entry) => entry.name === "coordinator-remote");
    expect(flag).toMatchObject({ stage: "incubating", issue: 1902 });
    expect(featureEnabled("coordinator-remote", { env: {} })).toBe(false);
    expect(featureEnabled("coordinator-remote", { env: { ORRERY_INCUBATING: "coordinator-remote" } })).toBe(true);
    expect(featureEnabled("coordinator-remote", { env: { ORRERY_INCUBATING: "all" } })).toBe(true);
    // Neither the owner's opt-in nor the experimental switch reaches it.
    expect(featureEnabled("coordinator-remote", { env: { ORRERY_EXPERIMENTAL: "coordinator-remote" } })).toBe(false);
    expect(featureEnabled("coordinator-remote", { env: {}, optIns: { "coordinator-remote": true } })).toBe(false);
    setProcessOptIns({ "coordinator-remote": true });
    expect(featureEnabled("coordinator-remote", { env: {} })).toBe(false);
    expect(() => parseOrreryConfig({ experimental: { "coordinator-remote": true } })).toThrow(
      /incubating, not experimental/,
    );
    expect(featureTurnOn("coordinator-remote")).toBe(
      "the incubating 'coordinator-remote' flag: set ORRERY_INCUBATING=coordinator-remote",
    );
    expect(() => featureTurnOn("coordinator-remotes")).toThrow(/unknown feature flag/);
  });
});

describe("experimental opt-ins in the configuration", () => {
  it("reads only booleans under the experimental section, keeping an explicit off", () => {
    expect(experimentalOptIns({ experimental: { "claude-agent-sdk": true, "codex-app-server": false } })).toEqual({
      "claude-agent-sdk": true,
      "codex-app-server": false,
    });
    expect(experimentalOptIns({})).toEqual({});
    expect(experimentalOptIns(undefined)).toEqual({});
    expect(experimentalOptIns({ experimental: ["claude-agent-sdk"] })).toEqual({});
    expect(experimentalOptIns({ experimental: { "claude-agent-sdk": "yes" } })).toEqual({});
  });

  it("names the warned flags a change turns on, and nothing already on or without a warning", () => {
    const on = { experimental: { "claude-agent-sdk": true, "codex-app-server": true } };
    expect(experimentalWarningsTurnedOn({}, on).map((flag) => flag.name)).toEqual(["claude-agent-sdk"]);
    expect(experimentalWarningsTurnedOn(on, on)).toEqual([]);
    expect(experimentalWarningsTurnedOn(on, {})).toEqual([]);
    expect(experimentalWarningsTurnedOn(undefined, { experimental: { "codex-app-server": true } })).toEqual([]);
  });

  it("accepts experimental flags in orrery.config.yaml and refuses incubating or unknown names", () => {
    expect(parseOrreryConfig({ experimental: { "claude-agent-sdk": true } }).experimental).toEqual({
      "claude-agent-sdk": true,
    });
    expect(parseOrreryConfig({}).experimental).toBeUndefined();
    expect(() => parseOrreryConfig({ experimental: { "feedback-triggers": true } })).toThrow(
      /incubating, not experimental/,
    );
    expect(() => parseOrreryConfig({ experimental: { "claude-sdk": true } })).toThrow(/not an experimental feature/);
    expect(() => parseOrreryConfig({ experimental: { "claude-agent-sdk": "yes" } })).toThrow();
  });
});

describe("tailnet hosts (#1225) and the opt-ins a process starts with", () => {
  afterEach(() => setProcessOptIns({}));

  it("keeps tailnet-hosts experimental: off by default, on by an opt-in or ORRERY_EXPERIMENTAL", () => {
    expect(FEATURES.find((flag) => flag.name === "tailnet-hosts")?.stage).toBe("experimental");
    expect(featureEnabled("tailnet-hosts", { env: {} })).toBe(false);
    expect(featureEnabled("tailnet-hosts", { env: { ORRERY_INCUBATING: "tailnet-hosts" } })).toBe(false);
    expect(featureEnabled("tailnet-hosts", { env: { ORRERY_EXPERIMENTAL: "tailnet-hosts" } })).toBe(true);
    expect(parseOrreryConfig({ experimental: { "tailnet-hosts": true } }).experimental).toEqual({
      "tailnet-hosts": true,
    });
  });

  it("reads the process's opt-ins when the caller passes none, and never over the caller's own", () => {
    setProcessOptIns({ "tailnet-hosts": true, "codex-app-server": "yes" });
    expect(featureEnabled("tailnet-hosts", { env: {} })).toBe(true);
    expect(featureEnabled("codex-app-server", { env: {} })).toBe(false);
    expect(featureEnabled("tailnet-hosts", { env: {}, optIns: {} })).toBe(false);
    // What the owner said, which a stage never answers for them.
    expect(featureChoice("tailnet-hosts", { env: {} })).toBe(true);
    expect(featureChoice("codex-app-server", { env: {} })).toBeUndefined();
    expect(featureChoice("tailnet-hosts", { env: {}, optIns: { "tailnet-hosts": false } })).toBe(false);
    setProcessOptIns({ "tailnet-hosts": false });
    expect(featureEnabled("tailnet-hosts", { env: {} })).toBe(false);
    expect(featureChoice("tailnet-hosts", { env: {} })).toBe(false);
    expect(() => featureChoice("tailnet-host", { env: {} })).toThrow(/unknown feature flag/);
    setProcessOptIns({ "feedback-triggers": true });
    expect(featureEnabled("feedback-triggers", { env: {} })).toBe(false);
    expect(featureEnabled("tailnet-hosts", { env: {} })).toBe(false);
  });
});
