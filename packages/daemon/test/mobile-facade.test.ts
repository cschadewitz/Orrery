/**
 * The mobile read facade (#472, protocol 2.121): `mobile.session`, `mobile.runs`, `mobile.run`,
 * `mobile.attention` and `mobile.artifact` over a real token daemon.
 *
 * What is held here: every reply is a packet the contract's strict decoder accepts unchanged and
 * has the shape of the shared fixtures; a device sees its scope and nothing else; an artifact of
 * another run is refused; planted secrets never appear in any reply; a failure is a fixed code;
 * authority is rechecked while a read is in progress; and a device holding `mobile.read` still
 * reaches nothing but the five reads, on every transport, with nothing changed.
 */
import { request } from "node:http";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import WebSocket from "ws";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { sha256, type Artifact } from "@orrery/core";
import {
  MOBILE_CAPABILITIES,
  MOBILE_ERROR_MESSAGES,
  MOBILE_ERROR_RETRYABLE,
  MOBILE_INVALIDATED,
  MOBILE_COMMAND_METHODS,
  MOBILE_FILE_METHODS,
  MOBILE_METHODS,
  MOBILE_SCHEMA_MINOR,
  MOBILE_PROTOCOL_MAJOR,
  MOBILE_PUSH_METHODS,
  MOBILE_READ_METHODS,
  MOBILE_TEXT_BYTES,
  PROTOCOL_VERSION,
  decodeMobilePacket,
  type InputsListResult,
  type MobileArtifactPacket,
  type MobileAttentionPacket,
  type MobileCapability,
  type MobilePacketKind,
  type MobileRunsPacket,
  type MobileSessionPacket,
} from "@orrery/protocol";
import {
  MOBILE_SEEN_INTERVAL_MS,
  MobileFacade,
  mobileDeviceAuthority,
  type MobileProjectionSource,
  type MobileReadAuthority,
} from "@orrery/daemon";
import {
  CredentialStore,
  DeviceRegistry,
  MOBILE_OPERATIONS,
  OPERATIONS,
  type Principal,
  type ResourceScope,
} from "../src/auth/index.js";
import { mobileArtifactBody } from "../src/auth/artifact-projection.js";
import type { DeviceRecord } from "../src/auth/devices.js";
import { harness, putArtifact, type Harness } from "./security-harness.js";
import { incubatingWithout } from "./incubating-flags.js";

const linux = process.platform === "linux";
/** A timestamp as the facade writes it: UTC, exactly three fraction digits. */
const INSTANT = /^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}\.\d{3}Z$/;
const WORKSPACE = "11111111-1111-4111-8111-111111111111";
const ALL: ResourceScope = { workflows: "*", runs: "all" };
const UNPARSEABLE = { __fence: ["not", "a", "valid", "param"], runId: 7 };

interface Reply {
  ok: boolean;
  result?: unknown;
  error?: { code: string; message: string; details?: unknown };
}
interface Device {
  token: string;
  enrollmentId: string;
  credentialId: string;
}

let dir: string;
let h: Harness;
let registry: DeviceRegistry;
let enrolled = 0;
const sockets: WebSocket[] = [];

/** A daemon without `remote-files`, or with it. Every other incubating flag is as this run has it. */
async function start(remoteFiles = false): Promise<void> {
  const others = incubatingWithout("remote-files");
  vi.stubEnv("ORRERY_INCUBATING", remoteFiles ? `${others},remote-files` : others);
  dir = await mkdtemp(join(tmpdir(), "orrery-mobile-facade-"));
  registry = new DeviceRegistry({ file: join(dir, "devices.json") });
  h = await harness({ revalidateMs: 25 }, undefined, ({ stores, reads }) => ({
    workspaceId: WORKSPACE,
    devicesSource: { registry, pushFile: join(dir, "device-push.json") },
    operatorSources: {
      events: stores.events,
      leases: stores.leases,
      artifactRun: async (id) => (await stores.artifacts.get(id))?.producedBy.runId,
      artifact: (_runId, artifactId, maxBytes) => reads.artifactsGet({ artifactId, maxBytes }),
    },
    ...(linux ? { tailnetIngress: { socketPath: join(dir, "ingress.sock") } } : {}),
  }));
}
async function stop(): Promise<void> {
  for (const ws of sockets.splice(0)) ws.close();
  await h.close();
  await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
}
// What `remote-files` adds is mobile-files.test.ts's to test; only "what never leaves" turns it on here.
beforeEach(() => start());
afterEach(stop);

/** A device as pairing leaves it: a `mobile.read` credential and the enrollment that names it. */
async function enroll(
  scope: ResourceScope = ALL,
  principal = "owner",
  credentials: CredentialStore = h.credentials,
  into: DeviceRegistry = registry,
  policy: DeviceRecord["policy"] = { mode: "read-only" },
): Promise<Device> {
  const enrollmentId = `enrollment-${String(++enrolled).padStart(4, "0")}`;
  const issued = await credentials.issue({
    principal,
    scope,
    device: { enrollmentId, audience: "mobile" },
    mobilePermissions: ["mobile.read"],
    ttlMs: 600_000,
  });
  const at = new Date();
  await into.transaction((draft) => {
    draft.devices.push({
      enrollmentId,
      principal,
      credentialId: issued.credential.id,
      deviceKey: "synthetic-key",
      label: "phone",
      platform: "ios",
      appVersion: "1.0.0",
      scope,
      policy,
      policyRevision: "policy-0001",
      createdAt: at.toISOString(),
      lastSeenAt: at.toISOString(),
      expiresAt: new Date(at.getTime() + 600_000).toISOString(),
    });
  });
  return { token: issued.token, enrollmentId, credentialId: issued.credential.id };
}

/** An enrollment whose owner granted it the text of allowlisted artifact types. */
const GRANTED: DeviceRecord["policy"] = { mode: "read-only", artifactBodies: "allowlisted" };
const granted = (scope: ResourceScope = ALL, principal = "owner") =>
  enroll(scope, principal, h.credentials, registry, GRANTED);

const call = async (device: Device, method: string, params: unknown = {}): Promise<Reply> =>
  (await h.rpc(device.token, method, params)).body;

/** A successful read, held to the contract: the strict decoder returns exactly what was sent. */
async function read<T>(device: Device, method: string, params: unknown, kind: MobilePacketKind): Promise<T> {
  const reply = await call(device, method, params);
  expect(reply, `${method} ${JSON.stringify(reply.error)}`).toMatchObject({ ok: true });
  const decoded = decodeMobilePacket(new TextEncoder().encode(JSON.stringify(reply.result)), kind);
  expect(decoded).toEqual({ ok: true, value: reply.result });
  expect(reply.result).toMatchObject({
    schema: { major: 1, minor: MOBILE_SCHEMA_MINOR },
    context: {
      workspaceId: WORKSPACE,
      enrollmentId: device.enrollmentId,
      policyRevision: registry.read().devices.find((d) => d.enrollmentId === device.enrollmentId)!.policyRevision,
    },
  });
  return reply.result as T;
}
const session = (d: Device) => read<MobileSessionPacket>(d, "mobile.session", {}, "session");
const runs = (d: Device, params: unknown = {}) => read<MobileRunsPacket>(d, "mobile.runs", params, "runs");
const run = (d: Device, runId: string) => read<MobileRunsPacket>(d, "mobile.run", { runId }, "runs");
const attention = (d: Device, params: unknown = {}) =>
  read<MobileAttentionPacket>(d, "mobile.attention", params, "attention");
const artifact = (d: Device, runId: string, artifactId: string) =>
  read<MobileArtifactPacket>(d, "mobile.artifact", { runId, artifactId }, "artifact");

/** A failed read, held to the contract: a listed code, its one message, and `{ retryable }`. */
function expectFixedError(reply: Reply, code: keyof typeof MOBILE_ERROR_RETRYABLE): void {
  expect(reply.ok).toBe(false);
  expect(reply.error).toEqual({
    code,
    message: MOBILE_ERROR_MESSAGES[code],
    ...(code.startsWith("AUTH_") ? {} : { details: { retryable: MOBILE_ERROR_RETRYABLE[code] } }),
  });
}

/** Every member path of a value, with array positions folded together. */
function shape(value: unknown, path = "", out = new Set<string>()): Set<string> {
  if (Array.isArray(value)) for (const item of value) shape(item, `${path}[]`, out);
  else if (value !== null && typeof value === "object")
    for (const [key, member] of Object.entries(value)) {
      out.add(`${path}.${key}`);
      shape(member, `${path}.${key}`, out);
    }
  return out;
}
const fixtures = JSON.parse(
  await readFile(new URL("../../protocol/fixtures/mobile-v1/packets.json", import.meta.url), "utf8"),
) as Record<MobilePacketKind, unknown>;
/** A produced packet names no member the canonical fixture of its kind does not. */
function expectFixtureShape(packet: { kind: MobilePacketKind }): void {
  const canonical = shape(fixtures[packet.kind]);
  for (const path of shape(packet)) expect(canonical, `${packet.kind}${path}`).toContain(path);
}

async function recordArtifact(
  id: string,
  runId: string,
  stepRunId: string,
  body: string,
  mediaType = "text/markdown",
  extra: Partial<Artifact> = {},
): Promise<void> {
  const a: Artifact = {
    id,
    kind: "spec",
    name: "spec",
    path: `/tmp/${id}.md`,
    mediaType,
    contentHash: sha256(body),
    size: Buffer.byteLength(body),
    version: 1,
    producedBy: { runId, stepRunId, agentId: "claude" },
    parents: [],
    data: {},
    createdAt: new Date(0).toISOString(),
    ...extra,
  };
  await h.stores.artifacts.put(a, body);
  await h.append({ type: "artifact.recorded", runId, payload: { stepRunId, artifact: a } });
}

describe("mobile.session", () => {
  it("says who the packet is for, what the device may see and what this daemon serves", async () => {
    const device = await enroll({ workflows: ["gated"], runs: "owned" }, "alice");
    const packet = await session(device);
    expectFixtureShape(packet);
    expect(packet.context.principalId).toBe("alice");
    expect(packet.context.instanceId).toMatch(/^[0-9a-f-]{36}$/);
    expect(packet.data).toMatchObject({
      protocol: PROTOCOL_VERSION,
      mode: "read-only",
      policy: { mode: "read-only" },
      visibility: { runs: "owned", workflows: ["gated"] },
      // No artifact body grant: artifact metadata comes with `mobile.run`, body reads are not offered.
      capabilities: ["runs", "attention", "watch"],
    });
    expect((await session(await granted())).data.capabilities).toEqual(["runs", "attention", "artifact", "watch"]);
    expect(packet.data.protocol).toEqual({ major: MOBILE_PROTOCOL_MAJOR, minor: PROTOCOL_VERSION.minor });
    // Only capabilities the contract names, each with every method it enables registered. `watch`
    // enables a notification, not a method: `mobile.watch` (mobile-watch.test.ts) starts it.
    for (const capability of packet.data.capabilities) {
      expect(Object.keys(MOBILE_CAPABILITIES)).toContain(capability);
      for (const method of MOBILE_CAPABILITIES[capability as MobileCapability])
        expect([...MOBILE_READ_METHODS, MOBILE_INVALIDATED] as readonly string[]).toContain(method);
    }
    expect(packet.data.credentialExpiresAt).toMatch(INSTANT);
    expect(packet.asOf).toMatch(INSTANT);
    expect(Date.parse(packet.data.credentialExpiresAt)).toBeGreaterThan(Date.now());
  });

  it("is listed for nobody in hello, and answered to nobody but a device", async () => {
    const hello = await h.rpc(h.tokens.owner, "hello", { client: "t", protocol: { major: 2, minor: 0 } });
    expect((hello.body.result as { methods: string[] }).methods.filter((m) => m.startsWith("mobile."))).toEqual([]);
    for (const token of [h.tokens.owner, h.tokens.viewer, h.tokens.alice])
      for (const method of MOBILE_METHODS)
        expect((await h.rpc(token, method, {})).body.error).toMatchObject({ code: "AUTH_FORBIDDEN" });
  });
});

describe("mobile.runs and mobile.run", () => {
  it("lists the runs in scope, newest first, with their detail omitted", async () => {
    const all = await runs(await enroll());
    expectFixtureShape(all);
    expect(all.data.items.map((r) => r.runId).sort()).toEqual(Object.values(h.runs).sort());
    expect(all.data).toMatchObject({ nextCursor: null, truncated: false, restartRequired: false });
    for (const item of all.data.items) {
      expect(item).toMatchObject({
        status: "waiting",
        steps: [],
        artifacts: [],
        detailCompleteness: { steps: "omitted", artifacts: "omitted" },
      });
      // The title is the workflow's id: nothing a person or an agent wrote.
      expect(item.title).toBe(item.workflowId);
    }
    const owned = await runs(await enroll({ workflows: "*", runs: "owned" }, "alice"));
    expect(owned.data.items.map((r) => r.runId)).toEqual([h.runs.alice]);
    const narrowed = await runs(await enroll({ workflows: ["other"], runs: "all" }));
    expect(narrowed.data.items.map((r) => r.runId)).toEqual([h.runs.legacy]);
    const nothing = await runs(await enroll({ workflows: ["secret"], runs: "all" }));
    expect(nothing.data.items).toEqual([]);
  });

  it("pages with a cursor bound to the device and the filter, and filters by status", async () => {
    const device = await enroll();
    const seen: string[] = [];
    let cursor: string | undefined;
    for (let page = 0; page < 5; page++) {
      const packet = await runs(device, { limit: 1, ...(cursor ? { cursor } : {}) });
      seen.push(...packet.data.items.map((r) => r.runId));
      expect(packet.data.truncated).toBe(packet.data.nextCursor !== null);
      if (packet.data.nextCursor === null) break;
      cursor = packet.data.nextCursor;
    }
    expect(seen).toHaveLength(3);
    expect([...seen].sort()).toEqual(Object.values(h.runs).sort());
    const first = await runs(device, { limit: 1 });
    // Another device's cursor, a cursor under another filter and a forged one continue nothing.
    const other = await enroll();
    for (const [who, params] of [
      [other, { cursor: first.data.nextCursor }],
      [device, { cursor: first.data.nextCursor, status: "waiting" }],
      [device, { cursor: "bm90LWEtY3Vyc29y.c2ln" }],
    ] as const)
      expect((await runs(who, params)).data).toEqual({
        items: [],
        nextCursor: null,
        truncated: false,
        restartRequired: true,
      });
    expect((await runs(device, { status: "waiting" })).data.items).toHaveLength(3);
    expect((await runs(device, { status: "failed" })).data.items).toEqual([]);
  });

  it("answers one run with its steps and artifact references, as statuses and ids only", async () => {
    const device = await enroll();
    const runId = h.runs.alice;
    await h.append({
      type: "step.scheduled",
      runId,
      payload: { stepRunId: "sr-build", nodeId: "build", nodeType: "agent", attempt: 1 },
    });
    await h.append({ type: "step.started", runId, payload: { stepRunId: "sr-build", inputArtifactIds: [] } });
    await recordArtifact("art-report", runId, "sr-build", "# Report\n");
    await h.append({
      type: "step.failed",
      runId,
      payload: { stepRunId: "sr-build", error: { code: "AGENT_TRANSPORT", message: "boom" }, willRetry: false },
    });
    const packet = await run(device, runId);
    expectFixtureShape(packet);
    const [item] = packet.data.items;
    expect(packet.data.items).toHaveLength(1);
    expect(item).toMatchObject({ runId, detailCompleteness: { steps: "complete", artifacts: "complete" } });
    expect(item!.steps).toContainEqual({
      stepRunId: "sr-build",
      nodeId: "build",
      status: "failed",
      updatedAt: expect.any(String),
    });
    expect(item!.steps.some((s) => s.nodeId === "gate" && s.status === "waiting")).toBe(true);
    expect(item!.artifacts).toEqual([
      { artifactId: "art-report", stepRunId: "sr-build", mediaType: "text/markdown", revision: expect.any(String) },
    ]);
    expect(item!.observedSeq).toBe((await h.stores.events.read(runId)).at(-1)!.seq);
    // The same revision the artifact read reports, and not the content hash.
    expect((await artifact(device, runId, "art-report")).data.revision).toBe(item!.artifacts[0]!.revision);
    expect(item!.artifacts[0]!.revision).not.toContain(sha256("# Report\n"));
  });

  it("answers a run outside the scope exactly as a run that does not exist", async () => {
    const alice = await enroll({ workflows: "*", runs: "owned" }, "alice");
    const hidden = await call(alice, "mobile.run", { runId: h.runs.bob });
    const absent = await call(alice, "mobile.run", { runId: "run-that-does-not-exist" });
    expectFixedError(hidden, "RUN_NOT_FOUND");
    expect(hidden).toEqual(absent);
    expectFixedError(await call(await enroll(), "mobile.run", { runId: "run-that-does-not-exist" }), "RUN_NOT_FOUND");
  });
});

describe("mobile.attention", () => {
  it("lists what waits in scope with the inputs.list count, and says nothing a gate asked", async () => {
    const device = await enroll();
    const packet = await attention(device);
    expectFixtureShape(packet);
    const desktop = (await h.rpc(h.tokens.owner, "inputs.list", {})).body.result as InputsListResult;
    expect(packet.data.waiting).toBe(desktop.waiting);
    expect(packet.data.waiting).toBe(3);
    expect(packet.data.items).toHaveLength(3);
    for (const item of packet.data.items)
      expect(item).toMatchObject({
        source: "gate",
        lifetime: "durable",
        state: "pending",
        owner: "available",
        summary: "A decision is waiting. Review it on desktop.",
        evidence: { completeness: "complete", artifactIds: [] },
      });
    expect(packet.data.items.map((i) => ("requestId" in i ? i.requestId : undefined)).sort()).toEqual(
      Object.values(h.gates).sort(),
    );
    expect(JSON.stringify(packet)).not.toContain("Ship it?");
    const owned = await attention(await enroll({ workflows: "*", runs: "owned" }, "alice"));
    expect(owned.data.waiting).toBe(1);
    expect(owned.data.items.map((i) => i.runId)).toEqual([h.runs.alice]);
  });

  it("lists a failed run without counting it, and sends an unknown source as a generic row", async () => {
    const device = await enroll();
    const gate = (await h.orchestrator.pendingInputs(h.runs.bob))[0]!;
    await h.append({
      type: "human.requested",
      runId: h.runs.bob,
      payload: {
        stepRunId: gate.stepRunId,
        requestId: "ask-1",
        kind: "question",
        question: "Which one?",
        options: [],
        context: {},
      },
    });
    await h.append({
      type: "run.failed",
      runId: h.runs.legacy,
      payload: { error: { code: "INTERNAL", message: "boom" } },
    });
    const packet = await attention(device);
    expect(packet.data.waiting).toBe(
      ((await h.rpc(h.tokens.owner, "inputs.list", {})).body.result as InputsListResult).waiting,
    );
    const question = packet.data.items.find((i) => i.source === "question");
    // A generic row says where it is and whether it still waits, and nothing else.
    expect(question).toEqual({
      source: "question",
      runId: h.runs.bob,
      lifetime: expect.stringMatching(/^(durable|live)$/),
      state: "pending",
      openedAt: expect.stringMatching(INSTANT),
    });
    const failure = packet.data.items.at(-1);
    expect(failure).toMatchObject({
      source: "failure",
      runId: h.runs.legacy,
      owner: "unknown",
      summary: "The run failed. Inspect it on desktop.",
      evidence: { completeness: "omitted", artifactIds: [] },
    });
    expect(failure).not.toHaveProperty("requestId");
    expect((await runs(device, { status: "failed" })).data.items.map((r) => r.runId)).toEqual([h.runs.legacy]);
  });

  it("pages, and refuses a cursor it did not issue to this device", async () => {
    const device = await enroll();
    const first = await attention(device, { limit: 2 });
    expect(first.data.items).toHaveLength(2);
    expect(first.data).toMatchObject({ truncated: true, waiting: 3 });
    const second = await attention(device, { limit: 2, cursor: first.data.nextCursor });
    expect(second.data.items).toHaveLength(1);
    expect(second.data).toMatchObject({ truncated: false, nextCursor: null, waiting: 3 });
    expectFixedError(
      await call(await enroll(), "mobile.attention", { cursor: first.data.nextCursor }),
      "PROTOCOL_MESSAGE",
    );
  });
});

describe("mobile.artifact", () => {
  it("serves allowlisted text as inert text, and a state without text for everything else", async () => {
    const device = await granted();
    const runId = h.runs.alice;
    const hostile = "# Review\n\n<script>x()</script>\n[link](file:///etc/passwd)\n";
    await recordArtifact("art-md", runId, "sr-1", hostile);
    await recordArtifact("art-json", runId, "sr-1", '{"k":"v"}', "application/json");
    await recordArtifact("art-png", runId, "sr-1", "\u0000PNG", "image/png");
    await recordArtifact("art-big", runId, "sr-1", "é".repeat(MOBILE_TEXT_BYTES), "text/plain");
    await recordArtifact("art-huge", runId, "sr-1", "x".repeat(1_000_001), "text/plain");

    const markdown = await artifact(device, runId, "art-md");
    expectFixtureShape(markdown);
    expect(markdown.data).toEqual({
      runId,
      stepRunId: "sr-1",
      artifactId: "art-md",
      revision: expect.any(String),
      mediaType: "text/markdown",
      state: "available",
      text: hostile,
      truncated: false,
    });
    expect((await artifact(device, runId, "art-json")).data).toMatchObject({ state: "redacted", truncated: false });
    expect((await artifact(device, runId, "art-png")).data).toMatchObject({ state: "binary", truncated: false });
    expect((await artifact(device, runId, "art-huge")).data).toMatchObject({ state: "tooLarge", truncated: false });
    for (const id of ["art-json", "art-png", "art-huge"])
      expect((await artifact(device, runId, id)).data).not.toHaveProperty("text");
    // Cut at a character boundary, within the byte cap, and said to be cut.
    const big = (await artifact(device, runId, "art-big")).data;
    expect(big).toMatchObject({ state: "available", truncated: true });
    expect(Buffer.byteLength(big.text!)).toBe(MOBILE_TEXT_BYTES);
    expect(big.text).toBe("é".repeat(MOBILE_TEXT_BYTES / 2));
  });

  it("withholds a body the reader redacted, whatever is left of it", () => {
    const view = {
      id: "a",
      kind: "spec",
      name: "spec",
      version: 1,
      mediaType: "text/markdown",
      size: 9,
      createdAt: "",
    };
    expect(
      mobileArtifactBody({ artifact: view, text: "key [REDACTED]", redacted: { size: 14, contentHash: "h" } }, 100),
    ).toEqual({ state: "redacted" });
    expect(mobileArtifactBody({ artifact: view, text: "plain" }, 100)).toEqual({
      state: "available",
      text: "plain",
      truncated: false,
    });
    expect(mobileArtifactBody({ artifact: { ...view, mediaType: "text/x-python" }, text: "plain" }, 100)).toEqual({
      state: "redacted",
    });
  });

  it("sends no body to a device without the owner's grant, even allowlisted Markdown with nothing redacted", async () => {
    // Ordinary notes carry user data no secret catalog knows: nothing here is a protected value.
    const note = "CANARY-NOTE-3d1e";
    const body = `# Notes\n\nCall the landlord about ${note} on Tuesday.\n`;
    const runId = h.runs.alice;
    await recordArtifact("art-note", runId, "sr-note", body);
    const ordinary = await enroll();
    // Metadata stays available: the reference in the run, and the artifact read without its text.
    const detail = (await run(ordinary, runId)).data.items[0]!;
    expect(detail.artifacts).toContainEqual({
      artifactId: "art-note",
      stepRunId: "sr-note",
      mediaType: "text/markdown",
      revision: expect.any(String),
    });
    expect((await session(ordinary)).data.capabilities).not.toContain("artifact");
    const withheld = await artifact(ordinary, runId, "art-note");
    expect(withheld.data).toEqual({
      runId,
      stepRunId: "sr-note",
      artifactId: "art-note",
      revision: detail.artifacts.find((a) => a.artifactId === "art-note")!.revision,
      mediaType: "text/markdown",
      state: "redacted",
      truncated: false,
    });
    // An explicit `none` is the same as no grant.
    const declined = await enroll(ALL, "owner", h.credentials, registry, { mode: "read-only", artifactBodies: "none" });
    const replies = [
      await call(ordinary, "mobile.artifact", { runId, artifactId: "art-note" }),
      await call(declined, "mobile.artifact", { runId, artifactId: "art-note" }),
      await call(ordinary, "mobile.run", { runId }),
      await call(ordinary, "mobile.session"),
    ];
    expect(JSON.stringify(replies)).not.toContain(note);
    expect(JSON.stringify(replies)).not.toContain("landlord");
    // The desktop reader still has the body: it is the phone that is not sent it.
    expect((await h.rpc(h.tokens.owner, "artifacts.get", { artifactId: "art-note" })).body).toMatchObject({
      ok: true,
      result: { text: body },
    });
  });

  it("sends allowlisted text once the owner grants it, and stops when the grant is withdrawn", async () => {
    const note = "CANARY-NOTE-3d1e";
    const body = `# Notes\n\n${note}\n`;
    const runId = h.runs.alice;
    await recordArtifact("art-note", runId, "sr-note", body);
    const device = await enroll();
    expect((await artifact(device, runId, "art-note")).data).toMatchObject({ state: "redacted" });
    // The owner's grant, as `devices.setPolicy` records it: a new policy revision with it.
    const setBodies = (artifactBodies: "none" | "allowlisted", policyRevision: string) =>
      registry.transaction((draft) => {
        const record = draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!;
        record.policy = { mode: "read-only", artifactBodies };
        record.policyRevision = policyRevision;
      });
    await setBodies("allowlisted", "policy-0002");
    expect((await session(device)).data.capabilities).toContain("artifact");
    const shown = await artifact(device, runId, "art-note");
    expect(shown.context.policyRevision).toBe("policy-0002");
    expect(shown.data).toMatchObject({ state: "available", text: body, truncated: false });
    // A non-allowlisted type stays a state without text, grant or not.
    await recordArtifact("art-log", runId, "sr-note", note, "application/json");
    expect((await artifact(device, runId, "art-log")).data).not.toHaveProperty("text");
    await setBodies("none", "policy-0003");
    expect((await session(device)).data.capabilities).not.toContain("artifact");
    const reply = await call(device, "mobile.artifact", { runId, artifactId: "art-note" });
    expect(reply).toMatchObject({ ok: true, result: { data: { state: "redacted" } } });
    expect(JSON.stringify(reply)).not.toContain(note);
  });

  it("refuses an artifact of another run, in or out of scope, as one that does not exist", async () => {
    await putArtifact(h.stores, "art-alice", h.runs.alice);
    await putArtifact(h.stores, "art-bob", h.runs.bob);
    const all = await granted();
    const alice = await granted({ workflows: "*", runs: "owned" }, "alice");
    expect((await artifact(all, h.runs.bob, "art-bob")).data.state).toBe("available");
    expect((await artifact(alice, h.runs.alice, "art-alice")).data.state).toBe("available");
    const absent = await call(alice, "mobile.artifact", { runId: h.runs.alice, artifactId: "art-none" });
    expectFixedError(absent, "ARTIFACT_MISSING");
    for (const [device, runId, artifactId] of [
      // Substitution: bob's artifact asked for under a run the device may see.
      [alice, h.runs.alice, "art-bob"],
      [all, h.runs.alice, "art-bob"],
      // The right run, outside the device's scope.
      [alice, h.runs.bob, "art-bob"],
      // A run that does not exist, naming a real artifact.
      [all, "run-that-does-not-exist", "art-bob"],
    ] as const)
      expect(await call(device, "mobile.artifact", { runId, artifactId }), `${runId} ${artifactId}`).toEqual(absent);
  });
});

describe("what never leaves", () => {
  const CANARY = {
    prompt: "CANARY-PROMPT-7f3a",
    variable: "CANARY-VAR-91bc",
    output: "CANARY-OUTPUT-22de",
    toolArgs: "CANARY-TOOLARGS-5a10",
    path: "/home/CANARY-PATH-c4d2/project",
    host: "CANARY-HOST-88e1.internal.invalid",
    body: "CANARY-BODY-03fa",
    error: "CANARY-ERROR-6b7c",
    option: "CANARY-OPTION-d9e0",
    answer: "CANARY-ANSWER-4c11",
    /** A name the run protects: no reply holds it, whatever it may say of a file. */
    protectedName: "CANARY-PROTECTED-2e6f",
    name: "CANARY-NAME-a7b3",
  };

  /**
   * A reply without the names of files, which `remote-files` tells a phone in two places: the files of
   * a packet's items, and the one file `mobile.fileStat` describes.
   */
  const withoutFileNames = (reply: unknown): unknown => {
    const copy = structuredClone(reply) as { result?: unknown };
    const answer = (copy.result ?? copy) as {
      data?: { items?: { files?: { items: { name?: string }[] } }[] };
      file?: { name?: string };
    };
    for (const item of answer.data?.items ?? []) for (const file of item.files?.items ?? []) delete file.name;
    delete answer.file?.name;
    return copy;
  };

  it.each([
    ["with remote-files off", false],
    ["with remote-files on, but for the names of files", true],
  ])("sends none of the secrets planted in a run, its steps, asks, artifacts or errors, %s", async (_, remoteFiles) => {
    if (remoteFiles) {
      await stop();
      await start(true);
    }
    // Granted artifact bodies, so the allowlisted text path is exercised too.
    const device = await granted();
    const started = await h.orchestrator.startAndRun({
      workflowId: "gated",
      vars: { apiKey: CANARY.variable, prompt: CANARY.prompt },
    });
    const runId = started.run.id;
    const stepRunId = "sr-canary";
    const events: Parameters<Harness["append"]>[0][] = [
      { type: "vars.set", runId, payload: { vars: { more: CANARY.variable } } },
      { type: "step.scheduled", runId, payload: { stepRunId, nodeId: "work", nodeType: "agent", attempt: 1 } },
      { type: "step.started", runId, payload: { stepRunId, inputArtifactIds: [] } },
      {
        type: "agent.session.opened",
        runId,
        payload: { stepRunId, sessionId: "sess-canary", agentId: "claude", hostId: CANARY.host, cwd: CANARY.path },
      },
      {
        type: "agent.update",
        runId,
        payload: {
          stepRunId,
          sessionId: "sess-canary",
          update: {
            kind: "text",
            text: CANARY.output,
            title: CANARY.path,
            args: { text: CANARY.toolArgs, length: CANARY.toolArgs.length },
          },
        },
      },
      { type: "step.waiting", runId, payload: { stepRunId, on: "agent-turn", detail: CANARY.output } },
      {
        type: "human.requested",
        runId,
        payload: {
          stepRunId,
          requestId: "ask-canary",
          kind: "decision",
          question: CANARY.prompt,
          options: [{ id: CANARY.option, label: CANARY.option }],
          context: { tool: CANARY.toolArgs, path: CANARY.path, host: CANARY.host },
        },
      },
      {
        type: "step.failed",
        runId,
        payload: {
          stepRunId,
          error: { code: "AGENT_TRANSPORT", message: CANARY.error, details: { path: CANARY.path, host: CANARY.host } },
          willRetry: false,
        },
      },
      {
        type: "step.scheduled",
        runId,
        payload: { stepRunId: "sr-skip", nodeId: "skip", nodeType: "agent", attempt: 1 },
      },
      { type: "step.skipped", runId, payload: { stepRunId: "sr-skip", reason: CANARY.output } },
    ];
    for (const event of events) await h.append(event);
    // Bodies that are not served: structured text, bytes, and prose in a run of its own.
    await recordArtifact(
      "art-canary-json",
      runId,
      stepRunId,
      JSON.stringify({ token: CANARY.body }),
      "application/json",
      {
        name: CANARY.name,
        path: `${CANARY.path}/out.json`,
        data: { secret: CANARY.variable },
      },
    );
    await recordArtifact("art-canary-bin", runId, stepRunId, CANARY.body, "application/octet-stream", {
      name: CANARY.name,
      path: `${CANARY.path}/out.bin`,
    });
    await recordArtifact("art-canary-code", runId, stepRunId, `key = "${CANARY.body}"`, "text/x-python");
    await h.append({ type: "run.failed", runId, payload: { error: { code: "INTERNAL", message: CANARY.error } } });
    // The same ask in a run that stays open, so it is in what waits when the phone reads.
    const aliceGate = (await h.orchestrator.pendingInputs(h.runs.alice))[0]!;
    await h.append({
      type: "human.requested",
      runId: h.runs.alice,
      payload: {
        stepRunId: aliceGate.stepRunId,
        requestId: "ask-canary-open",
        kind: "decision",
        question: CANARY.prompt,
        options: [{ id: CANARY.option, label: CANARY.option }],
        context: { tool: CANARY.toolArgs, path: CANARY.path, host: CANARY.host },
      },
    });
    // And a file there whose name that run protects.
    await recordArtifact(
      "art-canary-protected",
      h.runs.alice,
      aliceGate.stepRunId,
      CANARY.body,
      "application/octet-stream",
      { name: `${CANARY.protectedName} plan` },
    );
    await h.stores.execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets: [CANARY.protectedName] });
    // An answered gate elsewhere: the answer is not a phone's to read either.
    const bobGate = (await h.orchestrator.pendingInputs(h.runs.bob))[0]!;
    await h.append({
      type: "human.answered",
      runId: h.runs.bob,
      payload: { stepRunId: bobGate.stepRunId, requestId: h.gates.bob, answer: CANARY.answer, note: CANARY.output },
    });

    // Planted for real: the logs hold every one of them, and the desktop's attention list shows
    // the question and its option.
    const logs = JSON.stringify(
      await Promise.all([runId, h.runs.alice, h.runs.bob].map((id) => h.stores.events.read(id))),
    );
    for (const [what, secret] of Object.entries(CANARY)) if (what !== "body") expect(logs, what).toContain(secret);
    const desktop = JSON.stringify((await h.rpc(h.tokens.owner, "inputs.list", {})).body.result);
    expect(desktop).toContain(CANARY.prompt);
    expect(desktop).toContain(CANARY.option);

    const replies: unknown[] = [await call(device, "mobile.session"), await call(device, "mobile.attention")];
    for (const params of [{}, { status: "failed" }, { status: "waiting" }, { limit: 1 }])
      replies.push(await call(device, "mobile.runs", params));
    const listed = (await runs(device)).data.items;
    expect(listed.map((r) => r.runId)).toContain(runId);
    for (const item of listed) {
      const one = await run(device, item.runId);
      replies.push(one);
      for (const reference of one.data.items[0]!.artifacts)
        replies.push(await call(device, "mobile.artifact", { runId: item.runId, artifactId: reference.artifactId }));
    }
    // Each file's description, and its bytes asked for by the hash the desktop knows.
    const canaries = ["art-canary-json", "art-canary-bin", "art-canary-code", "art-canary-protected"];
    for (const artifactId of canaries) {
      const ref = { kind: "artifact", artifactId };
      const { contentHash } = (await h.stores.artifacts.get(artifactId))!;
      const described = await call(device, "mobile.fileStat", { ref });
      expect(described.ok, artifactId).toBe(remoteFiles);
      const piece = await call(device, "mobile.filePiece", { ref, contentHash, offset: 0, length: 1024 });
      expect(piece.ok, artifactId).toBe(false);
      replies.push(described, piece);
    }
    // Failures too: wrong ids, wrong shapes, and parameters that carry the secrets back in.
    replies.push(
      await call(device, "mobile.run", { runId: CANARY.path }),
      await call(device, "mobile.run", { runId: 7, note: CANARY.prompt }),
      await call(device, "mobile.artifact", { runId, artifactId: CANARY.name }),
      await call(device, "mobile.artifact", { runId: h.runs.alice, artifactId: "art-canary-json" }),
      await call(device, "mobile.attention", { cursor: CANARY.body }),
      await call(device, "mobile.runs", { cursor: CANARY.body, status: CANARY.prompt }),
      await call(device, "mobile.fileStat", { ref: { kind: "artifact", artifactId: CANARY.name } }),
      await call(device, "mobile.fileStat", { ref: { kind: "workspace", runId, path: CANARY.path } }),
      await call(device, "mobile.filePiece", {
        ref: { kind: "media", runId, mediaId: CANARY.body },
        note: CANARY.prompt,
      }),
    );
    expect(JSON.stringify(replies[1])).toContain("ask-canary-open");
    const detail = await run(device, runId);
    expect(detail.data.items[0]).toMatchObject({ status: "failed" });
    expect(detail.data.items[0]!.steps.map((s) => s.status)).toEqual(expect.arrayContaining(["failed", "cancelled"]));
    expect(detail.data.items[0]!.artifacts).toHaveLength(3);
    // An ordinary name is told with the flag on, in a file's own description and nowhere else.
    const namesIn = async (id: string) => (await run(device, id)).data.items[0]!.files?.items.map((file) => file.name);
    expect([await namesIn(runId), await namesIn(h.runs.alice)]).toEqual(
      remoteFiles
        ? [[`${CANARY.name}.json`, `${CANARY.name}.bin`, "spec.md"], ["[REDACTED] plan.md"]]
        : [undefined, undefined],
    );
    const wire = JSON.stringify(replies);
    for (const [what, secret] of Object.entries(CANARY))
      expect(wire.includes(secret), what).toBe(remoteFiles && what === "name");
    expect(JSON.stringify(replies.map(withoutFileNames))).not.toContain(CANARY.name);
    // Nor anything else of the host: the store directory and the deployment the harness names.
    for (const other of ["/srv/store", "/opt/orrery", "/etc/orrery", "Ship it?", "ship", "hold"])
      expect(wire.includes(other), other).toBe(false);
  });

  it("replaces whatever a source throws by the fixed unavailable error", async () => {
    const principal: Principal = {
      id: "owner",
      kind: "credential",
      credentialId: "cred-1",
      permissions: new Set(),
      scope: ALL,
    };
    const authority: MobileReadAuthority = {
      current: () => ({
        principal,
        enrollmentId: "enrollment-x",
        policyRevision: "p1",
        credentialExpiresAt: "2030-01-01T00:00:00.000Z",
      }),
    };
    const boom = async (): Promise<never> => {
      throw new Error(`ENOENT: ${CANARY.path} on ${CANARY.host}: ${CANARY.error}`);
    };
    const source: MobileProjectionSource = {
      runs: { list: boom, head: boom, detail: boom },
      attention: [{ read: boom }],
      artifact: { run: boom, read: boom },
    };
    const facade = new MobileFacade({
      identity: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
      protocol: PROTOCOL_VERSION,
      source,
      allowsRun: async () => true,
    });
    for (const attempt of [
      facade.runs({}, authority),
      facade.oneRun({ runId: "r" }, authority),
      facade.attention({}, authority),
      facade.artifact({ runId: "r", artifactId: "a" }, authority),
    ]) {
      const error = await attempt.then(
        () => undefined,
        (e: unknown) => e as { code: string; message: string; details: unknown; cause?: unknown },
      );
      expect(error).toMatchObject({
        code: "MOBILE_UNAVAILABLE",
        message: MOBILE_ERROR_MESSAGES.MOBILE_UNAVAILABLE,
        details: { retryable: true },
      });
      expect(error!.cause).toBeUndefined();
      expect(JSON.stringify(error)).not.toContain("CANARY");
    }
    // A source that reports members the contract does not name: they do not leave either.
    const leaky: MobileProjectionSource = {
      runs: {
        list: async () =>
          [
            {
              runId: "r",
              workflowId: "w",
              status: "running",
              createdAt: "2026-01-01T00:00:00Z",
              vars: CANARY.variable,
            },
          ] as never,
        head: async () => ({ observedSeq: 1, updatedAt: "2026-01-01T00:00:00Z", error: CANARY.error }) as never,
        detail: async () => undefined,
      },
      attention: [
        {
          read: async () => ({
            waiting: 1,
            items: [
              {
                source: "gate",
                runId: "r",
                lifetime: "durable",
                state: "pending",
                owner: "available",
                openedAt: "2026-01-01T00:00:00Z",
                question: CANARY.prompt,
                summary: CANARY.prompt,
              } as never,
              {
                source: "coordinator",
                runId: "r",
                lifetime: "live",
                state: "expired",
                openedAt: "2026-01-01T00:00:00Z",
                text: CANARY.output,
              } as never,
            ],
          }),
        },
      ],
    };
    const strict = new MobileFacade({
      identity: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
      protocol: PROTOCOL_VERSION,
      source: leaky,
      allowsRun: async () => true,
    });
    const sent = [await strict.runs({}, authority), await strict.attention({}, authority)];
    expect(sent[0]!.data.items).toHaveLength(1);
    // Limits count code points: a long title is cut between characters, never inside one.
    const long = new MobileFacade({
      identity: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
      protocol: PROTOCOL_VERSION,
      source: {
        ...leaky,
        runs: {
          ...leaky.runs,
          list: async () => [
            {
              runId: "r",
              workflowId: `a${"\u{1F6F0}".repeat(505)}`,
              status: "running",
              createdAt: "2026-01-01T00:00:00Z",
            },
          ],
        },
      },
      allowsRun: async () => true,
    });
    const title = (await long.runs({}, authority)).data.items[0]!.title;
    expect(Array.from(title)).toHaveLength(500);
    expect(encodeURIComponent(title)).toContain("%F0%9F%9B%B0");
    expect((sent[1] as MobileAttentionPacket).data.items.map((i) => i.source)).toEqual(["gate", "coordinator"]);
    expect(JSON.stringify(sent)).not.toContain("CANARY");
    expect((sent[1] as MobileAttentionPacket).kind).toBe("attention");
    expect((sent[1] as MobileAttentionPacket).data.items[1]).toEqual({
      source: "coordinator",
      runId: "r",
      lifetime: "live",
      state: "expired",
      openedAt: "2026-01-01T00:00:00.000Z",
    });
    expect((await strict.session({}, authority)).data.capabilities).toEqual(["runs", "attention"]);
    // A daemon on another protocol major does not claim the contract's.
    const other = new MobileFacade({
      identity: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
      protocol: { major: PROTOCOL_VERSION.major + 1, minor: 0 },
      source: leaky,
      allowsRun: async () => true,
    });
    await expect(other.session({}, authority)).rejects.toMatchObject({ code: "MOBILE_UNAVAILABLE" });
    await expect(strict.artifact({ runId: "r", artifactId: "a" }, authority)).rejects.toMatchObject({
      code: "ARTIFACT_MISSING",
    });
  });
});

describe("errors", () => {
  it("answers bad parameters with one fixed error, after it knows who is asking", async () => {
    const device = await enroll();
    for (const [method, params] of [
      ["mobile.session", { extra: true }],
      ["mobile.runs", { status: "exploded" }],
      ["mobile.runs", { limit: 101 }],
      ["mobile.run", {}],
      ["mobile.attention", { limit: 0 }],
      ["mobile.artifact", { runId: h.runs.alice }],
      ["mobile.artifact", UNPARSEABLE],
    ] as const)
      expectFixedError(await call(device, method, params), "PROTOCOL_MESSAGE");
    // A device credential that no enrollment names is refused before its parameters are read.
    const stray = await h.credentials.issue({
      principal: "owner",
      scope: ALL,
      device: { enrollmentId: "stray-enrollment", audience: "mobile" },
      mobilePermissions: ["mobile.read"],
      ttlMs: 60_000,
    });
    for (const method of MOBILE_READ_METHODS)
      for (const params of [{}, UNPARSEABLE])
        expectFixedError((await h.rpc(stray.token, method, params)).body, "AUTH_FORBIDDEN");
  });
});

describe("authority", () => {
  it("refuses a revoked device with the transport's own error, and a revoked enrollment as forbidden", async () => {
    const device = await enroll();
    await session(device);
    await registry.transaction((draft) => {
      draft.devices.find((d) => d.enrollmentId === device.enrollmentId)!.revokedAt = new Date().toISOString();
    });
    for (const method of MOBILE_READ_METHODS) expectFixedError(await call(device, method), "AUTH_FORBIDDEN");
    const other = await enroll();
    await h.credentials.revoke(other.credentialId);
    const refused = await h.rpc(other.token, "mobile.session", {});
    expect(refused.status).toBe(401);
    expectFixedError(refused.body, "AUTH_INVALID");
  });

  /** A facade over real authority files whose source does `during` in the middle of a read. */
  async function midRead(during: (device: Device, credentials: CredentialStore, devices: DeviceRegistry) => unknown) {
    const credentials = new CredentialStore();
    const devices = new DeviceRegistry();
    const device = await enroll({ workflows: ["gated"], runs: "all" }, "owner", credentials, devices, GRANTED);
    const checked = credentials.current(device.credentialId);
    if (!checked.ok) throw new Error("fixture credential");
    const authority = mobileDeviceAuthority({ credentials, registry: devices }).for(checked.principal);
    const interrupt = async () => void (await during(device, credentials, devices));
    const row = { runId: "r", workflowId: "gated", status: "running", createdAt: "2026-01-01T00:00:00Z" };
    const view = { id: "a", kind: "k", name: "n", version: 1, mediaType: "text/plain", size: 1, createdAt: "" };
    const facade = new MobileFacade({
      identity: { workspaceId: WORKSPACE, instanceId: "22222222-2222-4222-8222-222222222222" },
      protocol: PROTOCOL_VERSION,
      allowsRun: async () => true,
      source: {
        runs: {
          list: async () => (await interrupt(), [row]),
          head: async () => ({ observedSeq: 1, updatedAt: "2026-01-01T00:00:00Z" }),
          detail: async () => ({
            observedSeq: 1,
            updatedAt: "2026-01-01T00:00:00Z",
            steps: [],
            stepsTruncated: false,
            artifacts: [],
            artifactsTruncated: false,
          }),
        },
        attention: [{ read: async () => (await interrupt(), { items: [], waiting: 0 }) }],
        artifact: {
          run: async () => "r",
          read: async () => (
            await interrupt(),
            { artifact: { ...view, producedByStepRunId: "s" }, text: "x", asOf: "" }
          ),
        },
      },
    });
    return [
      () => facade.runs({}, authority),
      () => facade.oneRun({ runId: "r" }, authority),
      () => facade.attention({}, authority),
      () => facade.artifact({ runId: "r", artifactId: "a" }, authority),
    ];
  }

  it("rechecks after each await: a read in progress when authority moves is refused whole", async () => {
    const moves: [string, Parameters<typeof midRead>[0]][] = [
      ["AUTH_INVALID", (device, credentials) => credentials.revoke(device.credentialId)],
      [
        "AUTH_FORBIDDEN",
        (device, _credentials, devices) =>
          devices.transaction((draft) => {
            draft.devices[0]!.revokedAt = new Date().toISOString();
          }),
      ],
      [
        "AUTH_FORBIDDEN",
        (device, _credentials, devices) =>
          devices.transaction((draft) => {
            draft.devices[0]!.policyRevision = "policy-0002";
          }),
      ],
      [
        // The body grant withdrawn mid-read, even without a new revision, refuses the reply.
        "AUTH_FORBIDDEN",
        (device, _credentials, devices) =>
          devices.transaction((draft) => {
            draft.devices[0]!.policy = { mode: "read-only", artifactBodies: "none" };
          }),
      ],
    ];
    for (const [code, during] of moves)
      for (let index = 0; index < 4; index++) {
        // A fresh device per read: each move is made once, while that one read waits.
        const reads = await midRead(during);
        await expect(reads[index]!(), `${code} ${index}`).rejects.toMatchObject({ code });
      }
    // Unmoved, the same reads answer.
    for (const attempt of await midRead(() => undefined)) await expect(attempt()).resolves.toMatchObject({ data: {} });
  });

  it("records the device as seen, at most once an interval, and never for a revoked enrollment", async () => {
    const credentials = new CredentialStore();
    const devices = new DeviceRegistry();
    const device = await enroll(ALL, "owner", credentials, devices);
    const checked = credentials.current(device.credentialId);
    if (!checked.ok) throw new Error("fixture credential");
    let now = Date.now();
    const authority = mobileDeviceAuthority({ credentials, registry: devices, now: () => new Date(now) }).for(
      checked.principal,
    );
    const lastSeen = () => devices.read().devices[0]!.lastSeenAt;
    const enrolledAt = lastSeen();
    await authority.seen!(authority.current());
    expect(lastSeen()).toBe(enrolledAt);
    now += MOBILE_SEEN_INTERVAL_MS + 1;
    await authority.seen!(authority.current());
    const moved = lastSeen();
    expect(moved).toBe(new Date(now).toISOString());
    now += MOBILE_SEEN_INTERVAL_MS - 1;
    await authority.seen!(authority.current());
    expect(lastSeen()).toBe(moved);
    // A viewer captured before a revocation writes nothing after it.
    const before = authority.current();
    now += MOBILE_SEEN_INTERVAL_MS * 2;
    await devices.transaction((draft) => {
      draft.devices[0]!.revokedAt = new Date(now).toISOString();
    });
    await authority.seen!(before);
    expect(lastSeen()).toBe(moved);
    expect(() => authority.current()).toThrow(MOBILE_ERROR_MESSAGES.AUTH_FORBIDDEN);
  });
});

describe("a device holding mobile.read over every operation", () => {
  // The two push address methods write the device's own address and are walked in
  // mobile-push.test.ts; everything else is walked here.
  const inventory = Object.keys(OPERATIONS)
    .filter((method) => !(MOBILE_PUSH_METHODS as readonly string[]).includes(method))
    .sort();
  const reads = new Set<string>(MOBILE_READ_METHODS);
  const forbidden = { ok: false, error: { code: "AUTH_FORBIDDEN", message: "not permitted" } };

  function overIngress(token: string, method: string, params: unknown): Promise<Reply> {
    return new Promise((resolve, reject) => {
      const req = request(
        {
          socketPath: h.daemon.ingressSocket!,
          path: "/rpc",
          method: "POST",
          headers: { authorization: `Bearer ${token}`, "x-forwarded-proto": "https" },
        },
        (res) => {
          let text = "";
          res.setEncoding("utf8");
          res.on("data", (chunk: string) => (text += chunk));
          res.on("end", () => resolve(JSON.parse(text) as Reply));
        },
      );
      req.on("error", reject);
      req.end(JSON.stringify({ kind: "request", id: 1, method, params }));
    });
  }
  async function overSocket(token: string): Promise<(t: string, method: string, params: unknown) => Promise<Reply>> {
    const ws = new WebSocket(h.daemon.socketUrl!, ["orrery.v1"], { headers: { authorization: `Bearer ${token}` } });
    sockets.push(ws);
    const frames: { kind: string; id?: unknown }[] = [];
    const waiters: (() => void)[] = [];
    ws.on("message", (data: Buffer) => {
      frames.push(JSON.parse(data.toString("utf8")) as { kind: string; id?: unknown });
      for (const wake of waiters.splice(0)) wake();
    });
    await new Promise<void>((resolve, reject) => {
      ws.on("open", () => resolve());
      ws.on("error", reject);
    });
    let next = 1;
    return async (_token, method, params) => {
      const id = next++;
      ws.send(JSON.stringify({ kind: "request", id, method, params }));
      for (;;) {
        const found = frames.find((f) => f.kind === "response" && f.id === id);
        if (found) return found as unknown as Reply;
        await new Promise<void>((resolve) => waiters.push(resolve));
      }
    };
  }

  /** Everything a call could have moved. `lastSeenAt` is the one thing a read may write. */
  async function journals(): Promise<string> {
    const listed = await h.rpc(h.tokens.owner, "runs.list", {});
    const events = await Promise.all(Object.values(h.runs).map((runId) => h.stores.events.read(runId)));
    const devices = registry.read();
    return JSON.stringify({
      runs: (listed.body.result as { runs: unknown[] }).runs,
      events: events.map((log) => log.length),
      inputs: ((await h.rpc(h.tokens.owner, "inputs.list", {})).body.result as InputsListResult).inputs.map(
        (i) => i.id,
      ),
      credentials: h.credentials.list(),
      registry: { ...devices, devices: devices.devices.map(({ lastSeenAt: _lastSeenAt, ...rest }) => rest) },
      ownership: Object.values(h.runs).map((runId) => h.ownership.owner(runId)),
    });
  }

  it("has the five reads in the mobile table and the inventory, under mobile.read", () => {
    for (const method of MOBILE_READ_METHODS) {
      expect(MOBILE_OPERATIONS[method]).toBe("mobile.read");
      expect(OPERATIONS[method]).toEqual({ permission: null, resource: "none", mobile: "mobile.read" });
    }
    expect(inventory.filter((m) => m.startsWith("mobile.")).sort()).toEqual(
      [...MOBILE_METHODS, ...MOBILE_FILE_METHODS].sort(),
    );
    for (const method of [...MOBILE_METHODS, ...MOBILE_FILE_METHODS])
      expect(MOBILE_OPERATIONS[method]).toBe("mobile.read");
  });

  const transports: [string, (token: string) => Promise<(t: string, m: string, p: unknown) => Promise<Reply>>][] = [
    ["/rpc", async () => async (token, method, params) => (await h.rpc(token, method, params)).body],
    ["/socket", overSocket],
    ...(linux ? ([["the ingress listener", async () => overIngress]] as typeof transports) : []),
  ];
  for (const [name, open] of transports)
    it(`reaches the five reads and nothing else on ${name}, and changes nothing`, async () => {
      const device = await enroll();
      const send = await open(device.token);
      const before = await journals();
      for (const method of [...inventory, "no.such.method"]) {
        // The feed and renewal are the device's too, and are walked in mobile-watch.test.ts:
        // a renewal moves the registry, which is exactly what this sweep holds still.
        if (method === "mobile.watch" || method === "mobile.renew") continue;
        // The command methods need the shared keyed services this harness does not run, so they
        // are not registered here at all; mobile-commands.test.ts walks them where they are. The
        // file methods need the `remote-files` flag, which is off here: mobile-files.test.ts.
        if (([...MOBILE_COMMAND_METHODS, ...MOBILE_FILE_METHODS] as string[]).includes(method)) {
          expect(await send(device.token, method, {}), method).toMatchObject({
            ok: false,
            error: { code: "PROTOCOL_METHOD" },
          });
          continue;
        }
        const bad = await send(device.token, method, UNPARSEABLE);
        const plain = await send(device.token, method, {});
        if (!reads.has(method)) {
          expect(bad, method).toMatchObject(forbidden);
          expect(plain, method).toMatchObject(forbidden);
          continue;
        }
        // Past the fence, a read answers, or refuses its parameters with the fixed error.
        expectFixedError(bad, "PROTOCOL_MESSAGE");
        if (method === "mobile.run" || method === "mobile.artifact") expectFixedError(plain, "PROTOCOL_MESSAGE");
        else
          expect(plain, method).toMatchObject({ ok: true, result: { context: { enrollmentId: device.enrollmentId } } });
      }
      // Reads that succeed, with real parameters, move nothing either.
      expect(await send(device.token, "mobile.run", { runId: h.runs.alice })).toMatchObject({ ok: true });
      expect(await send(device.token, "mobile.runs", { status: "waiting", limit: 1 })).toMatchObject({ ok: true });
      expect(await send(device.token, "mobile.attention", { limit: 1 })).toMatchObject({ ok: true });
      expect(await journals()).toBe(before);
      // A read is not a mutation: the audit log holds this device's denials and nothing else.
      const mine = h.audit.records.filter((r) => r.actor?.credential === device.credentialId);
      expect(mine.length).toBeGreaterThan(
        inventory.length - 2 - MOBILE_COMMAND_METHODS.length - MOBILE_FILE_METHODS.length,
      );
      expect(mine.filter((r) => r.event !== "authz.denied")).toEqual([]);
    });
});
