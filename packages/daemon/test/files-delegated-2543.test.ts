/**
 * The files of a step that another daemon ran, asked for at the daemon that handed it over (#2543,
 * incubating flag `remote-files`): two daemons in this process, each with its own principals, guard and
 * audit log, over real HTTP. `packages/cli/test/delegation-files-2543.test.ts` has two processes, and
 * SSH between them.
 */
import {
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { createServer, type Server } from "node:http";
import { connect, type Socket } from "node:net";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { randomBytes } from "node:crypto";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { sha256, type RemoteDaemonSpec } from "@orrery/core";
import { LocalHost } from "@orrery/agents";
import {
  FILE_PIECE_MAX_BYTES,
  FilesListResultSchema,
  FilesReadResultSchema,
  FilesStatResultSchema,
  PROTOCOL_VERSION,
  type FileView,
  type WorkspaceFileRef,
} from "@orrery/protocol";
import { DelegationReceipts, delegatedWorkspaces, Snapshots } from "@orrery/daemon";
import type { ReachOptions } from "../src/delegation/remote-reach.js";
import { StepRuns } from "../src/delegation/step-runs.js";
import { harness, type Harness } from "./security-harness.js";

const THERE = "9f1d2a53-6a0e-4d43-9f0e-2f1f6f0c2543";
const SECRET = "tok-2543-value-of-the-parent";
const MIB = FILE_PIECE_MAX_BYTES;

let dir: string;
/** The daemon asked, and the one that ran the step. */
let parent: Harness;
let worker: Harness;
let remotes: Pick<RemoteDaemonSpec, "id" | "name">[];
/** Where the parent's connections go, how many were made, and what it is enrolled as. */
let port: number;
let dialled: Socket[];
let down: boolean;
let enrolledAs: { workspaceId: string; principalId: string };
let servers: Server[];
/** The parent run's one step, and the worker's run it became. */
let stepRunId: string;
let remoteRunId: string;

const p = (...parts: string[]) => join(dir, ...parts);
const receipts = (who: string) => p(who, "delegations");

/** What the parent signs in with there. */
let token: string;
const reach: ReachOptions = {
  remotes: () => remotes as RemoteDaemonSpec[],
  ready: () => {
    const open = () => {
      if (down) throw new Error("connect ECONNREFUSED 192.0.2.7:22");
      const socket = connect(port, "127.0.0.1");
      dialled.push(socket);
      return socket;
    };
    return {
      token,
      tunnel: { open: () => (down ? Promise.reject(new Error("ssh: 192.0.2.7")) : Promise.resolve()) } as never,
      transport: { connect: open, failed: () => undefined, close: () => Promise.resolve() },
      ...enrolledAs,
    };
  },
};

const daemonIn = (who: string, delegated: Parameters<typeof delegatedWorkspaces>[0]) =>
  harness(
    {},
    undefined,
    ({ stores }) => ({
      identity: { workspaceId: who === "worker" ? THERE : "5a5e7d0e-0f43-4f0a-8c4f-000000002543", instanceId: THERE },
      operatorSources: { events: stores.events },
    }),
    {
      cwd: p(who, "ws"),
      hosts: [new LocalHost({ id: "local", type: "local" })],
      files: {
        refuse: [p(who, "ws", "orrery.config.yaml")],
        copies: new Snapshots(p(who, "copies")),
        delegated: delegatedWorkspaces(delegated),
      },
    },
  );

const stepOf = async (h: Harness, runId: string) => {
  const state = await h.orchestrator.getState(runId);
  return state.stepOrder.find((id) => state.steps[id]!.nodeId === "gate")!;
};

const record = (over: Partial<Parameters<StepRuns["record"]>[0]> = {}) =>
  new StepRuns(receipts("parent")).record({
    parentRunId: parent.runs.alice,
    stepRunId,
    profile: "build-box",
    remoteRunId,
    ...enrolledAs,
    ...over,
  });

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-delegated-files-")));
  await mkdir(p("parent", "ws"), { recursive: true });
  await mkdir(p("worker", "ws", "src"), { recursive: true });
  worker = await daemonIn("worker", { ...reach, receiptsDir: receipts("worker") });
  parent = await daemonIn("parent", { ...reach, receiptsDir: receipts("parent"), stallMs: 1_500, callMs: 400 });
  remotes = [{ id: "build-box", name: "Build box" }];
  port = Number(new URL(worker.daemon.url).port);
  [dialled, down, servers] = [[], false, []];
  onCall = () => {};
  enrolledAs = { workspaceId: THERE, principalId: "alice" };
  stepRunId = await stepOf(parent, parent.runs.alice);
  remoteRunId = worker.runs.alice;
  token = worker.tokens.alice;
  record();
});
afterEach(async () => {
  await parent?.close();
  await worker?.close();
  for (const server of servers) server.close();
  await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

const refOf = (path: string, more: Partial<WorkspaceFileRef> = {}): WorkspaceFileRef => ({
  kind: "workspace",
  runId: parent.runs.alice,
  stepRunId,
  path,
  ...more,
});
const statOf = async (path: string, token = parent.tokens.alice, more: Partial<WorkspaceFileRef> = {}) =>
  (await parent.rpc(token, "files.stat", { ref: refOf(path, more) })).body;
const fileOf = async (path: string): Promise<FileView> => {
  const answer = await statOf(path);
  expect(answer.error).toBeUndefined();
  const { file, omitted } = FilesStatResultSchema.parse(answer.result);
  expect(omitted).toBeUndefined();
  return file!;
};
const download = async (file: FileView): Promise<Buffer> => {
  const pieces: Buffer[] = [];
  for (let offset = 0; offset < file.size; offset += MIB) {
    const { ref, contentHash } = file;
    const answer = await parent.rpc(parent.tokens.alice, "files.read", { ref, contentHash, offset, length: MIB });
    expect(answer.body.error).toBeUndefined();
    pieces.push(Buffer.from(FilesReadResultSchema.parse(answer.body.result).data, "base64"));
  }
  return Buffer.concat(pieces);
};
/** Makes `SECRET` a protected value of the run alice has there. */
const protect = async (h: Harness) => {
  const { execution } = h.stores;
  if (await execution.getInputs(h.runs.alice))
    return execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets: [SECRET] });
  await execution.putInputs({
    runId: h.runs.alice,
    workflowId: "gated",
    workflowVersion: "1",
    vars: {},
    sensitiveNames: [],
    secrets: [SECRET],
  });
};
const audited = (h: Harness) => h.audit.records.filter((r) => r.operation?.startsWith("files."));

/** Called with each request an impostor gets, before it is answered. */
let onCall: (method: string, params: { offset?: number }) => void = () => {};

/** A daemon that is not Orrery's own: what it answers each method with, or that it never does. */
async function impostor(
  answers: Record<string, unknown>,
): Promise<{ calls: { method: string; params: Record<string, unknown> }[] }> {
  const calls: { method: string; params: Record<string, unknown> }[] = [];
  const known = new Map<string, unknown>(
    Object.entries({
      hello: {
        protocol: PROTOCOL_VERSION,
        orreryVersion: "0.0.0",
        capabilities: [],
        methods: ["hello", "operator.discover", "files.stat", "files.read"],
      },
      "operator.discover": async () => (await worker.rpc(token, "operator.discover")).body.result,
      ...answers,
    }),
  );
  const server = createServer((req, res) => {
    let body = "";
    req.on("data", (chunk: Buffer) => (body += chunk.toString()));
    req.on("end", () => {
      const { id, method, params } = JSON.parse(body) as { id: unknown; method: string; params: never };
      calls.push({ method, params });
      onCall(method, params);
      const answer = known.get(method);
      if (answer === "never") return;
      void (async () => {
        const result: unknown = typeof answer === "function" ? await (answer as (p: never) => unknown)(params) : answer;
        const error = (result as { refuse?: unknown } | undefined)?.refuse;
        res.end(JSON.stringify({ kind: "response", id, ...(error ? { ok: false, error } : { ok: true, result }) }));
      })();
    });
  });
  await new Promise<void>((resolve) => server.listen(0, "127.0.0.1", resolve));
  servers.push(server);
  port = (server.address() as { port: number }).port;
  return { calls };
}

/** Passes the file calls on to the worker, and lists them. `read` runs before a piece is asked for there. */
async function between(read: (params: { offset: number }) => unknown = () => {}) {
  const there = async (method: string, params: unknown) =>
    (({ result, error }) => (error ? { refuse: error } : result))((await worker.rpc(token, method, params)).body);
  const { calls } = await impostor({
    "files.stat": (params: unknown) => there("files.stat", params),
    "files.read": async (params: { offset: number }) => {
      await read(params);
      return there("files.read", params);
    },
  });
  return calls;
}

describe("a file of a step another daemon ran", () => {
  it("arrives whole through the daemon that handed the step over, and both write it in their audit log", async () => {
    const png = Buffer.concat([Buffer.from("89504e470d0a1a0a", "hex"), randomBytes(2 * MIB + 5)]);
    await writeFile(p("worker", "ws", "shot.png"), png);
    const file = await fileOf("shot.png");
    expect(file).toEqual({
      ref: refOf("shot.png"),
      name: "shot.png",
      mediaType: "image/png",
      size: png.length,
      contentHash: sha256(png),
    });
    const connections = dialled.length;
    expect(sha256(await download(file))).toBe(sha256(png));
    // The pieces are read from the parent's own copy.
    expect(dialled.length).toBe(connections);

    // One entry for one version in each, as for any workspace file.
    expect(audited(parent)).toEqual([
      expect.objectContaining({
        operation: "files.stat",
        outcome: "succeeded",
        actor: expect.objectContaining({ principal: "alice" }),
        target: { runId: parent.runs.alice, stepRunId, path: "shot.png", contentHash: sha256(png) },
        reason: "read on remote Build box",
      }),
    ]);
    expect(audited(worker)).toEqual([
      expect.objectContaining({
        operation: "files.stat",
        outcome: "succeeded",
        actor: expect.objectContaining({ principal: "alice" }),
        target: { runId: remoteRunId, path: "shot.png", contentHash: sha256(png) },
      }),
    ]);
  });

  it("is seen as it is now, and copied again only when it changed", async () => {
    const calls = await between();
    const reads = () => calls.filter((c) => c.method === "files.read").length;
    await writeFile(p("worker", "ws", "src", "main.ts"), "one\n");
    expect((await fileOf("src/main.ts")).contentHash).toBe(sha256("one\n"));
    expect(reads()).toBe(1);
    expect((await fileOf("src/main.ts")).contentHash).toBe(sha256("one\n"));
    expect(reads()).toBe(1);
    await writeFile(p("worker", "ws", "src", "main.ts"), "two\n");
    const file = await fileOf("src/main.ts");
    expect((await download(file)).toString()).toBe("two\n");
  });

  it("is looked for in the run its own attempt followed, and a step that ran here in its own workspace", async () => {
    // The step was tried again, and the second attempt became another run there.
    const state = await parent.orchestrator.getState(parent.runs.alice);
    const second = { ...state.steps[stepRunId]!, id: "step_second", attempt: 2 };
    vi.spyOn(parent.orchestrator, "getState").mockResolvedValue({
      ...state,
      stepOrder: [...state.stepOrder, "step_second"],
      steps: { ...state.steps, step_second: second },
    });
    const other = (await worker.rpc(worker.tokens.alice, "runs.start", { workflowId: "gated" })).body.result;
    record({ stepRunId: "step_second", remoteRunId: (other as { runId: string }).runId });
    await writeFile(p("worker", "ws", "a.txt"), "there");
    await writeFile(p("parent", "ws", "a.txt"), "here");
    for (const id of [stepRunId, "step_second"])
      expect(await statOf("a.txt", undefined, { stepRunId: id })).toMatchObject({
        result: { file: { contentHash: sha256("there") } },
      });
    expect(audited(worker).flatMap((r) => (r.operation === "files.stat" ? [r.target?.runId] : []))).toEqual([
      remoteRunId,
      (other as { runId: string }).runId,
    ]);
    // The run's own workspace, and a step nobody handed over.
    const here = { result: { file: { contentHash: sha256("here") } } };
    expect(await statOf("a.txt", undefined, { stepRunId: undefined })).toMatchObject(here);
    const local = state.stepOrder.find((id) => id !== stepRunId)!;
    expect(await statOf("a.txt", undefined, { stepRunId: local })).toMatchObject(here);
  });

  it("is told to be the version a caller has, with the remote in the audit log as for one that is sent", async () => {
    await writeFile(p("worker", "ws", "a.txt"), "there");
    const { contentHash, ref } = await fileOf("a.txt");
    const again = await parent.rpc(parent.tokens.alice, "files.stat", { ref, knownHash: contentHash });
    expect(again.body.result).toEqual({ unchanged: true, contentHash });
    expect(audited(parent).at(-1)).toMatchObject({ outcome: "succeeded", reason: "read on remote Build box" });
  });

  it("is not on a list, which says so and takes no path of that daemon for one of this", async () => {
    const { stepOrder } = await parent.orchestrator.getState(parent.runs.alice);
    const local = stepOrder.find((id) => id !== stepRunId)!;
    // Both daemons work in a folder with the same files, and one of them names a folder this one has too.
    for (const name of ["by-there.txt", "by-here.txt"]) await writeFile(p("parent", "ws", name), name);
    const append = (type: string, payload: object) =>
      parent.append({ type, runId: parent.runs.alice, payload } as never);
    await mkdir(p("parent", "other"));
    await writeFile(p("parent", "other", "secret.txt"), "s");
    for (const [step, cwd, paths] of [
      [stepRunId, p("parent", "other"), ["by-there.txt", p("parent", "ws", "by-there.txt"), "secret.txt"]],
      [local, p("parent", "ws"), ["by-here.txt"]],
    ] as const) {
      const session = { stepRunId: step, sessionId: `s-${step}` };
      await append("agent.session.opened", { ...session, agentId: "a", hostId: "local", cwd });
      const update = { kind: "tool_call", toolCallId: "c", toolKind: "edit", status: "completed", locations: paths };
      await append("agent.update", { ...session, update });
    }
    const list = async (params: object) => {
      const { body } = await parent.rpc(parent.tokens.alice, "files.list", { runId: parent.runs.alice, ...params });
      return FilesListResultSchema.parse(body.result);
    };
    const why = expect.stringContaining("Files of a step that another daemon ran are not listed") as string;
    const all = await list({});
    expect(all.entries.map(({ name, stepRunId: by }) => [name, by])).toEqual([["by-here.txt", local]]);
    expect(all.incomplete).toEqual(why);
    expect(await list({ stepRunId })).toEqual({ entries: [], incomplete: why });
    const own = await list({ stepRunId: local });
    expect(own.entries).toHaveLength(1);
    expect(own.incomplete).not.toEqual(why);
    expect(dialled).toEqual([]);
  });

  it("tells a caller who may not see the run nothing, and asks the other daemon nothing", async () => {
    await writeFile(p("worker", "ws", "a.txt"), "there");
    const hidden = await statOf("a.txt", parent.tokens.bob);
    const missing = await statOf("a.txt", parent.tokens.bob, { runId: "run_00000000-0000-0000-0000-000000000000" });
    expect(hidden.ok).toBe(false);
    expect(hidden.error).toEqual(missing.error);
    expect(hidden.error).toEqual({ code: "FILE_NOT_FOUND", message: "no such file in this run's workspace" });
    const read = await parent.rpc(parent.tokens.bob, "files.read", {
      ref: refOf("a.txt"),
      contentHash: sha256("there"),
      offset: 0,
      length: 5,
    });
    expect(read.body.error).toEqual(hidden.error);
    expect(dialled).toEqual([]);
    expect(audited(worker)).toEqual([]);
  });

  it("gives one answer for every path the other daemon does not serve", async () => {
    await writeFile(p("worker", "ws", "orrery.config.yaml"), "SECRET");
    const answers = [];
    for (const path of ["none.txt", "../outside.txt", "/etc/hostname", "orrery.config.yaml", "src"])
      answers.push((await statOf(path)).error);
    expect(new Set(answers.map((a) => JSON.stringify(a)))).toEqual(
      new Set([JSON.stringify({ code: "FILE_NOT_FOUND", message: "no such file in this run's workspace" })]),
    );
    expect(audited(parent).map((r) => [r.outcome, r.reason])).toEqual(answers.map(() => ["denied", "remote"]));
    expect(audited(worker).map((r) => r.reason)).toEqual(["missing", "outside", "outside", "protected", "not-a-file"]);
  });

  it("is searched for what the parent's run protects, which the other daemon does not know", async () => {
    await protect(parent);
    await writeFile(p("worker", "ws", "notes.txt"), `before ${SECRET} after`);
    await writeFile(p("worker", "ws", "blob.bin"), Buffer.concat([randomBytes(64), Buffer.from(SECRET)]));
    const file = await fileOf("notes.txt");
    expect(file.redacted).toBe(true);
    expect((await download(file)).toString()).toBe("before [REDACTED] after");
    const blob = await statOf("blob.bin");
    expect(blob.result).toMatchObject({ omitted: { reason: "protected" } });
    expect(JSON.stringify([blob, parent.audit.records])).not.toContain(SECRET);
  });

  it("says that values were taken out when the other daemon took them out, and why it sends none", async () => {
    await protect(worker);
    await writeFile(p("worker", "ws", "notes.txt"), `before ${SECRET} after`);
    await writeFile(p("worker", "ws", "blob.bin"), Buffer.concat([randomBytes(64), Buffer.from(SECRET)]));
    const file = await fileOf("notes.txt");
    expect(file.redacted).toBe(true);
    expect((await download(file)).toString()).toBe("before [REDACTED] after");
    expect((await statOf("blob.bin")).result).toMatchObject({
      omitted: { reason: "protected", detail: expect.stringContaining("on the daemon that ran this step") },
    });
    await rm(p("worker", "ws"), { recursive: true });
    expect((await statOf("notes.txt")).result).toMatchObject({ omitted: { reason: "gone" } });
  });

  it("stops at the next piece when the caller's credential is revoked here", async () => {
    await writeFile(p("worker", "ws", "a.txt"), "there");
    const issued = await parent.credentials.issue({ principal: "alice", preset: "client" });
    const { contentHash } = await fileOf("a.txt");
    const piece = async () => {
      const params = { ref: refOf("a.txt"), contentHash, offset: 0, length: 2 };
      return (await parent.rpc(issued.token, "files.read", params)).body;
    };
    expect((await piece()).error).toBeUndefined();
    await parent.credentials.revoke(issued.credential.id);
    expect((await piece()).error?.code).toBe("AUTH_INVALID");
  });

  it("is not given in part when this daemon's own credential is revoked there while it is copied", async () => {
    await writeFile(p("worker", "ws", "big.bin"), randomBytes(3 * MIB));
    const issued = await worker.credentials.issue({ principal: "alice", preset: "client" });
    token = issued.token;
    const revoked = vi.fn(() => worker.credentials.revoke(issued.credential.id));
    const calls = await between(async ({ offset }) => {
      if (offset === MIB) await revoked();
    });
    const answer = await statOf("big.bin");
    expect(revoked).toHaveBeenCalledOnce();
    expect(calls.filter((c) => c.method === "files.read" && Number(c.params.offset) > MIB)).toEqual([]);
    expect(answer).toMatchObject({ ok: false, error: { code: "NOT_SUPPORTED" } });
    expect(answer.error?.message).toContain(
      "its enrollment, its credential or its SSH login there is not valid any more",
    );
  });

  it("goes on after a dropped connection where the copy stopped", async () => {
    const body = randomBytes(3 * MIB);
    await writeFile(p("worker", "ws", "big.bin"), body);
    let drop = true;
    const calls = await between(({ offset }) => {
      if (offset !== 2 * MIB || !drop) return;
      drop = false;
      for (const socket of dialled) socket.destroy();
    });
    expect((await fileOf("big.bin")).contentHash).toBe(sha256(body));
    const offsets = calls.filter((c) => c.method === "files.read").map((c) => c.params.offset);
    expect(offsets).toEqual([0, MIB, 2 * MIB, 2 * MIB, 2 * MIB + MIB / 2]);
    // The second connection was proven to be to the same daemon before it carried a piece.
    expect(calls.filter((c) => c.method !== "files.read").map((c) => c.method)).toEqual([
      ...["hello", "operator.discover", "files.stat"],
      ...["hello", "operator.discover"],
    ]);
  });

  it.each([
    ["the description", "files.stat", "workspace"],
    ["the description", "files.stat", "principal"],
    ["a piece", "files.read", "workspace"],
    ["a piece", "files.read", "principal"],
  ])("takes nothing of a daemon in its place, when %s is lost (%s) and the %s is another", async (_what, at, other) => {
    await writeFile(p("worker", "ws", "big.bin"), randomBytes(3 * MIB));
    const before = await between();
    const theirs = port;
    // The same route and a daemon that takes the same credential: only what it proves itself to be differs.
    const { calls: after } = await impostor({
      "operator.discover": async () => {
        const { result } = (await worker.rpc(token, "operator.discover")).body as {
          result: { target: object; principalId: string };
        };
        return other === "principal"
          ? { ...result, principalId: "someone-else" }
          : { ...result, target: { ...result.target, workspaceId: "11111111-1111-4111-8111-111111111111" } };
      },
    });
    const replacement = port;
    port = theirs;
    onCall = (method, params) => {
      if (method !== at || (at === "files.read" && params.offset !== MIB)) return;
      port = replacement;
      for (const socket of dialled) socket.destroy();
    };
    const { error, result } = await statOf("big.bin");
    expect([error?.code, result]).toEqual(["NOT_SUPPORTED", undefined]);
    expect(error!.message).toContain("another workspace or principal on Build box");
    expect(before.map((c) => c.method).filter((m) => m.startsWith("files."))).toEqual(
      at === "files.stat" ? ["files.stat"] : ["files.stat", "files.read", "files.read"],
    );
    expect(after.map((c) => c.method)).toEqual(["hello", "operator.discover"]);
    expect(readdirSync(p("parent", "copies"))).toEqual([]);
  });
});

describe("what the parent says when it cannot get the file", () => {
  /** Nothing of the other daemon but its name: no address, run or words of its own. */
  const told = async (code: string, ...parts: string[]) => {
    const { error } = await statOf("a.txt");
    expect(error?.code).toBe(code);
    for (const part of parts) expect(error!.message).toContain(part);
    expect(JSON.stringify(error)).not.toContain(remoteRunId);
    expect(JSON.stringify(error)).not.toContain("192.0.2.7");
    expect(error!.details).toBeUndefined();
    expect(existsSync(p("parent", "copies")) ? readdirSync(p("parent", "copies")) : []).toEqual([]);
    return error!;
  };
  const refuse = (code: string, details?: unknown) => ({
    refuse: { code, message: `${remoteRunId} on 192.0.2.7`, ...(details ? { details } : {}) },
  });

  it("names a daemon that has no files.* methods, and what to do", async () => {
    const hello = { protocol: PROTOCOL_VERSION, orreryVersion: "0.0.0", capabilities: [], methods: ["hello"] };
    const { calls } = await impostor({ hello });
    await told("NOT_SUPPORTED", "Build box does not send files", "Update it", "`remote-files`");
    expect(calls.map((c) => c.method)).toEqual(["hello"]);
  });

  it.each([
    ["a missing permission", "AUTH_FORBIDDEN", "may not read files there", "orrery remote enroll build-box --issue"],
    ["a kind of file it does not know", "PROTOCOL_MESSAGE", "Build box does not send files", "`remote-files`"],
    ["a credential it does not take any more", "AUTH_INVALID", "Build box", "orrery remote enroll build-box"],
    ["any other refusal", "NOT_SUPPORTED", "Build box cannot read the files this step worked on.", ""],
  ])("names it for %s, and none of its own words", async (_what, code, ...parts) => {
    await impostor({ "files.stat": refuse(code, { host: "192.0.2.7" }) });
    await told("NOT_SUPPORTED", ...parts);
  });

  it("names one that cannot be reached, and one that stops answering within the bound", async () => {
    down = true;
    await told("AGENT_TRANSPORT", "Build box did not answer");
    down = false;
    // One whose connection ends at once is not tried again and again.
    const { calls } = await impostor({ hello: "never" });
    onCall = () => dialled.at(-1)!.destroy();
    await told("AGENT_TRANSPORT", "Build box did not answer");
    expect(calls.map((c) => c.method)).toEqual(["hello"]);
    onCall = () => {};
    await impostor({ "files.stat": "never" });
    const began = Date.now();
    await told("AGENT_TRANSPORT", "Build box did not answer");
    expect(Date.now() - began).toBeLessThan(10_000);
  });

  it("shows nothing of a file that is not the one described", async () => {
    const view = { ref: { kind: "workspace", runId: remoteRunId, path: "a.txt" }, name: "a.txt" };
    await impostor({
      "files.stat": { file: { ...view, mediaType: "text/plain", size: 5, contentHash: sha256("right") } },
      "files.read": { contentHash: sha256("right"), offset: 0, size: 5, data: Buffer.from("wrong").toString("base64") },
    });
    await told("AGENT_PROTOCOL", "Build box sent something else than the file it described");
  });

  it("shows nothing when another file is described than the one asked for", async () => {
    const view = { ref: { kind: "workspace", runId: remoteRunId, path: "b.txt" }, name: "b.txt" };
    const { calls } = await impostor({
      "files.stat": { file: { ...view, mediaType: "text/plain", size: 5, contentHash: sha256("right") } },
    });
    await told("AGENT_PROTOCOL", "Build box sent something else than the file it described");
    expect(calls.map((c) => c.method)).toEqual(["hello", "operator.discover", "files.stat"]);
  });

  it("asks nothing of a daemon that is not the one that ran the step", async () => {
    const { calls } = await impostor({
      "operator.discover": async () => {
        const { result } = (await worker.rpc(worker.tokens.alice, "operator.discover")).body as { result: object };
        return { ...result, principalId: "someone-else" };
      },
    });
    await told("NOT_SUPPORTED", "another workspace or principal on Build box");
    expect(calls.map((c) => c.method)).toEqual(["hello", "operator.discover"]);
    enrolledAs = { ...enrolledAs, workspaceId: "11111111-1111-4111-8111-111111111111" };
    dialled = [];
    await told("NOT_SUPPORTED", "another workspace or principal on Build box");
    expect(dialled).toEqual([]);
    remotes = [];
    await told("NOT_SUPPORTED", "build-box, which ran this step, is not in this daemon's configuration any more");
  });

  it("says when the daemon it handed the step to handed work on itself", async () => {
    const origin = { workspaceId: THERE, runId: parent.runs.alice, stepRunId };
    // The worker's run came from the parent, and one of its steps became a run somewhere else.
    const state = await worker.orchestrator.getState(remoteRunId);
    vi.spyOn(worker.orchestrator, "getState").mockResolvedValue({ ...state, run: { ...state.run, origin } });
    await writeFile(p("worker", "ws", "here.txt"), "on the worker");
    expect((await statOf("a.txt")).error?.code).toBe("FILE_NOT_FOUND");
    new StepRuns(receipts("worker")).record({
      parentRunId: remoteRunId,
      stepRunId: await stepOf(worker, remoteRunId),
      profile: "third",
      remoteRunId: "run_third",
      ...enrolledAs,
    });
    await told("NOT_SUPPORTED", "Build box handed work of this step on to another daemon", "Open the run on Build box");
    // What is in its own workspace it still sends.
    expect((await fileOf("here.txt")).contentHash).toBe(sha256("on the worker"));
  });
});

describe("which run an attempt followed", () => {
  const binding = {
    workspaceId: THERE,
    principalId: "alice",
    credentialId: "c",
    workflowId: "w",
    configGeneration: "g",
    enrollment: "e",
    target: "t",
  };
  const receipt = (over: object = {}) =>
    new DelegationReceipts(receipts("old")).write({
      profile: "build-box",
      binding,
      parentRunId: "run_a",
      delegationId: "step_1",
      generation: 0,
      key: "k",
      state: "admitted",
      remoteRunId: "run_there",
      ...over,
    });

  it("is read from the receipt for an attempt from before there were records, when that names one run only", () => {
    const steps = new StepRuns(receipts("old"));
    expect(steps.find("run_a", "step_1", "step_1")).toBeUndefined();
    const first = receipt();
    expect(steps.find("run_a", "step_2", "step_1")).toEqual({
      parentRunId: "run_a",
      stepRunId: "step_2",
      profile: "build-box",
      remoteRunId: "run_there",
      workspaceId: THERE,
      principalId: "alice",
    });
    const { revision, instance } = first;
    receipt({ revision, instance, generation: 1, remoteRunId: "run_there_again" });
    expect(steps.find("run_a", "step_1", "step_1")).toBe("unknown");
    steps.record({
      parentRunId: "run_a",
      stepRunId: "step_1",
      profile: "build-box",
      remoteRunId: "run_there",
      ...enrolledAs,
    });
    expect(steps.find("run_a", "step_1", "step_1")).toMatchObject({ remoteRunId: "run_there" });
  });

  it("is written once: the same again changes nothing, and nothing else takes its place", () => {
    const folder = join(receipts("parent"), "steps");
    const [name] = readdirSync(folder);
    const was = readFileSync(join(folder, name!), "utf8");
    const { ino } = statSync(join(folder, name!));
    record();
    for (const other of [{ remoteRunId: "run_later" }, { profile: "another" }, { principalId: "bob" }])
      expect(() => record(other)).toThrow("on record with another remote run");
    expect(readFileSync(join(folder, name!), "utf8")).toBe(was);
    expect(statSync(join(folder, name!)).ino).toBe(ino);
    expect(readdirSync(folder)).toEqual([name]);
  });

  it("is kept beside the receipts, where nothing that counts them looks, whatever a crash left there", () => {
    const folder = join(receipts("parent"), "steps");
    const [name] = readdirSync(folder);
    const leftover = join(folder, `${name}.0.tmp`);
    writeFileSync(leftover, "half a rec");
    rmSync(join(folder, name!));
    record();
    expect(new StepRuns(receipts("parent")).find(parent.runs.alice, stepRunId, stepRunId)).toMatchObject({
      remoteRunId,
    });
    expect(readdirSync(folder).sort()).toEqual([name, `${name}.0.tmp`]);
    expect(readFileSync(leftover, "utf8")).toBe("half a rec");
    expect(new DelegationReceipts(receipts("parent")).open()).toEqual({ receipts: [], unreadable: 0 });
  });

  it("is an error of this daemon's when the record cannot be read, not a missing file", async () => {
    const folder = join(receipts("parent"), "steps");
    mkdirSync(folder, { recursive: true });
    writeFileSync(join(folder, readdirSync(folder)[0]!), "{");
    const { error } = await statOf("a.txt");
    expect(error).toEqual({ code: "INTERNAL", message: "the workspace could not be read" });
    expect(dialled).toEqual([]);
  });
});
