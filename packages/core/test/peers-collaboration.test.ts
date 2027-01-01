// The `collaboration` settings and their resolver (#373, pull request A3): schemas, the resolver's
// errors naming the field, and the workflow validator's refusals.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  NodeCollaborationSchema,
  PEER_LIMIT_DEFAULTS,
  parseOrreryConfig,
  parseWorkflow,
  PeerCollaborationConfigSchema,
  resolveNodeCollaboration,
  validateWorkflow,
  type CollaborationCheck,
} from "../src/index.js";

const config = PeerCollaborationConfigSchema.parse({
  groups: { "build-team": { maxParticipants: 4 }, reviewers: {} },
  limits: { ttlMs: 600_000, inboxTurns: 2 },
});

const workflow = (collaboration: string) =>
  parseWorkflow(
    [
      "id: team",
      "name: team",
      "version: '1'",
      "start: start",
      "nodes:",
      "  start: { type: start }",
      "  api:",
      "    type: agent",
      "    agent: coder",
      "    prompt: build the api",
      `    collaboration: ${collaboration}`,
      "  done: { type: end }",
      "edges:",
      "  - { from: start, to: api }",
      "  - { from: api, to: done }",
      "",
    ].join("\n"),
  );

describe("collaboration schemas", () => {
  it("parse the workspace ceiling with defaults, and refuse an unknown key or a bad group name", () => {
    expect(config.groups.reviewers!.maxParticipants).toBe(8);
    expect(PeerCollaborationConfigSchema.safeParse({ groups: { "Bad Name": {} } }).success).toBe(false);
    expect(PeerCollaborationConfigSchema.safeParse({ groups: {}, extra: 1 }).success).toBe(false);
    expect(PeerCollaborationConfigSchema.safeParse({ groups: { a: { maxParticipants: 65 } } }).success).toBe(false);
    expect(parseOrreryConfig({ collaboration: { groups: { a: {} } } }).collaboration?.groups.a).toEqual({
      maxParticipants: 8,
    });
  });

  it("parse a node's selection: one group or several, actions, inbox turns, steering, lower limits", () => {
    expect(NodeCollaborationSchema.parse({ group: "a", can: ["send"] })).toEqual({ group: "a", can: ["send"] });
    expect(NodeCollaborationSchema.safeParse({ group: ["a", "b"], can: ["receive"], inboxTurns: 3 }).success).toBe(
      true,
    );
    expect(NodeCollaborationSchema.safeParse({ group: "a", can: [] }).success).toBe(false);
    expect(NodeCollaborationSchema.safeParse({ group: "a", can: ["shout"] }).success).toBe(false);
    expect(NodeCollaborationSchema.safeParse({ group: "a", can: ["send"], inboxTurns: 4 }).success).toBe(false);
    expect(NodeCollaborationSchema.safeParse({ group: "a", can: ["send"], sender: "x" }).success).toBe(false);
  });
});

describe("resolveNodeCollaboration", () => {
  it("settles a node against the ceiling: groups, defaults, limits a node may only lower, group bounds", () => {
    const result = resolveNodeCollaboration(config, {
      group: ["build-team", "reviewers"],
      can: ["discover", "send", "receive"],
      limits: { ttlMs: 60_000, mailboxDepth: 500 },
    });
    expect(result.ok).toBe(true);
    if (!result.ok) return;
    expect(result.value).toMatchObject({
      groups: ["build-team", "reviewers"],
      inboxTurns: 1,
      steer: false,
      maxParticipants: { "build-team": 4, reviewers: 8 },
    });
    expect(result.value.limits.ttlMs).toBe(60_000);
    // A node cannot raise a limit past the workspace's (here the default).
    expect(result.value.limits.mailboxDepth).toBe(PEER_LIMIT_DEFAULTS.mailboxDepth);
  });

  it("names the field of every problem", () => {
    const result = resolveNodeCollaboration(config, {
      group: ["build-team", "ghosts", "build-team"],
      can: ["send", "send"],
      inboxTurns: 3,
      steer: true,
    });
    expect(result.ok).toBe(false);
    if (result.ok) return;
    expect(result.errors.map((e) => e.path)).toEqual([
      ".group.1",
      ".group.2",
      ".can.1",
      ".inboxTurns",
      ".inboxTurns",
      ".steer",
    ]);
    expect(result.errors[0]!.message).toMatch(/group 'ghosts' is not one the configuration names/);
    expect(result.errors[3]!.message).toMatch(/above the workspace's collaboration.limits.inboxTurns \(2\)/);
    expect(result.errors[4]!.message).toMatch(/inbox turns read messages/);
    expect(result.errors[5]!.message).toMatch(/must also be able to receive/);
  });

  it("knows no group when the configuration has no collaboration section", () => {
    const result = resolveNodeCollaboration(undefined, { group: "build-team", can: ["receive"] });
    expect(result).toMatchObject({ ok: false, errors: [{ path: ".group" }] });
    expect(!result.ok && result.errors[0]!.message).toMatch(/needs a collaboration.groups entry/);
  });

  it("refuses steering the workspace turned off, and gives a node that cannot receive no inbox turns", () => {
    const off = PeerCollaborationConfigSchema.parse({ groups: { a: {} }, limits: { steersPerStep: 0 } });
    expect(resolveNodeCollaboration(off, { group: "a", can: ["receive"], steer: true })).toMatchObject({
      ok: false,
      errors: [{ path: ".steer" }],
    });
    expect(resolveNodeCollaboration(off, { group: "a", can: ["send"] })).toMatchObject({
      ok: true,
      value: { inboxTurns: 0 },
    });
  });

  it("refuses inbox turns on a node that cannot receive, instead of dropping them", () => {
    const open = PeerCollaborationConfigSchema.parse({ groups: { a: {} } });
    const result = resolveNodeCollaboration(open, { group: "a", can: ["send"], inboxTurns: 1 });
    expect(result).toMatchObject({ ok: false, errors: [{ path: ".inboxTurns" }] });
    expect(!result.ok && result.errors[0]!.message).toMatch(/must also be able to receive/);
    expect(resolveNodeCollaboration(open, { group: "a", can: ["send"], inboxTurns: 0 }).ok).toBe(true);
  });

  it("names the node's own .limits when it is what lowered a limit", () => {
    const open = PeerCollaborationConfigSchema.parse({ groups: { a: {} } });
    const turns = resolveNodeCollaboration(open, {
      group: "a",
      can: ["receive"],
      inboxTurns: 1,
      limits: { inboxTurns: 0 },
    });
    expect(!turns.ok && turns.errors[0]!.message).toMatch(/the workspace's and this node's \.limits/);
    const steer = resolveNodeCollaboration(open, {
      group: "a",
      can: ["receive"],
      steer: true,
      limits: { steersPerStep: 0 },
    });
    expect(!steer.ok && steer.errors[0]!.message).toMatch(
      /this node's \.limits\) collaboration.limits.steersPerStep: 0/,
    );
  });
});

describe("validateWorkflow: collaboration", () => {
  beforeEach(() => vi.stubEnv("ORRERY_EXPERIMENTAL", "peer-collaboration"));
  afterEach(() => vi.unstubAllEnvs());

  const checker = (check: CollaborationCheck) => {
    const result = resolveNodeCollaboration(config, check.collaboration);
    return {
      errors: result.ok ? [] : result.errors.map((e) => ({ path: `${check.path}${e.path}`, message: e.message })),
      warnings: [],
    };
  };

  it("is refused, naming the field, while the flag is off", () => {
    vi.stubEnv("ORRERY_EXPERIMENTAL", "");
    const result = validateWorkflow(workflow("{ group: build-team, can: [send] }"));
    expect(result.errors).toEqual([
      {
        path: "workflow(team).nodes.api.collaboration",
        message: expect.stringMatching(/experimental: \{ peer-collaboration: true \}/),
      },
    ]);
  });

  it("passes the resolver's issues through with the node's path", () => {
    expect(
      validateWorkflow(workflow("{ group: build-team, can: [send] }"), { checkCollaboration: checker }).errors,
    ).toEqual([]);
    expect(
      validateWorkflow(workflow("{ group: nobody, can: [send] }"), { checkCollaboration: checker }).errors,
    ).toEqual([{ path: "workflow(team).nodes.api.collaboration.group", message: expect.stringMatching(/'nobody'/) }]);
    // Without a configuration at hand the cross-check is skipped.
    expect(validateWorkflow(workflow("{ group: nobody, can: [send] }")).errors).toEqual([]);
  });
});
