/**
 * `files.stat` and `files.read` of a file in a run's workspace (#2539, protocol 2.195, incubating flag
 * `remote-files`), over real HTTP and with real files: on the daemon's own host, and on an SSH host
 * through its helper. How each host contains a read is
 * `packages/agents/test/workspace-read-2539.test.ts`'s. This is what a caller is told, who is told it,
 * and what is kept of it.
 */
import { execFileSync, spawn } from "node:child_process";
import { randomBytes } from "node:crypto";
import { realpathSync } from "node:fs";
import {
  link,
  mkdir,
  mkdtemp,
  open,
  readdir,
  readFile,
  rm,
  stat as statFile,
  symlink,
  utimes,
  writeFile,
} from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HostSpecSchema, OrreryError, sha256 } from "@orrery/core";
import {
  copyWorkspaceFile,
  localFileSystem,
  LocalHost,
  SshHost,
  type AgentHost,
  type WorkspaceCopyRequest,
  type WorkspaceReads,
} from "@orrery/agents";
import {
  FILE_PIECE_MAX_BYTES,
  FilesReadResultSchema,
  FilesStatResultSchema,
  type FileView,
  type WorkspaceFileRef,
} from "@orrery/protocol";
import { fileStores } from "@orrery/store";
import { Snapshots } from "@orrery/daemon";
import { PreparedBodies } from "../src/files/prepared-bodies.js";
import type { SnapshotOptions } from "../src/files/snapshots.js";
import { REFUSAL_STEP_MS, workspaceFiles } from "../src/files/workspace.js";
import { harness, type Harness, type Rpc } from "./security-harness.js";

const SECRET = "sëcret-hunter2-value";

let dir: string;
let h: Harness;
let copies: Snapshots;
const closing: (() => unknown)[] = [];

const p = (...parts: string[]) => join(dir, ...parts);

const python = (() => {
  try {
    execFileSync("python3", ["--version"]);
    return process.platform === "linux";
  } catch {
    return false;
  }
})();

function sshHost(helper = true): AgentHost {
  const host = new SshHost(
    HostSpecSchema.parse({ id: "local", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" }) as never,
    {
      ownedHelper: helper,
      openOwnedHelper: () => spawn("python3", ["-I", "-u", "-c", BOOTSTRAP], { stdio: ["pipe", "pipe", "pipe"] }),
    },
  );
  closing.push(() => host.close());
  return host;
}
/** As `OWNED_FS_HELPER_BOOTSTRAP`: the length of a program, then the program, from stdin. */
const BOOTSTRAP =
  'import sys;n=int(sys.stdin.buffer.readline());exec(compile(sys.stdin.buffer.read(n),"orrery-owned-fs","exec"))';

const localHost = (workspace: WorkspaceReads = localFileSystem.workspace!): AgentHost => {
  const host = new LocalHost({ id: "local", type: "local" });
  Object.assign(host.fs, { workspace });
  return host;
};

/** Orrery's own files in the workspace, as `orreryProtectedPaths` of the CLI names them. */
const refuse = () => ["orrery.config.yaml", "orrery.permissions.json", ".orrery", "auth"].map((name) => p("ws", name));

/** What the configuration names as holding a secret. */
let named: string[] = [];

async function start(
  host: AgentHost,
  more: Parameters<typeof harness>[3] = {},
  store = p("ws", ".orrery"),
): Promise<void> {
  copies = new Snapshots(p("copies"));
  h = await harness(
    {},
    fileStores(store),
    {},
    {
      cwd: p("ws"),
      hosts: [host],
      files: { refuse: refuse(), named: () => named, copies },
      ...more,
    },
  );
}

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  named = [];
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-workspace-files-")));
  await mkdir(p("ws", "src"), { recursive: true });
  await mkdir(p("ws", "auth"));
  await mkdir(p("ws", ".git"));
  await mkdir(p("outside"));
  await writeFile(p("ws", "src", "main.ts"), "export {};\n");
  await writeFile(p("ws", ".git", "config"), "[core]\n");
  await writeFile(p("ws", "auth", "credentials.json"), "SECRET");
  await writeFile(p("ws", "orrery.config.yaml"), "SECRET");
  await writeFile(p("ws", "orrery.permissions.json"), "SECRET");
  await writeFile(p("outside", "there.txt"), "SECRET");
});
afterEach(async () => {
  await h?.close();
  for (const close of closing.splice(0)) close();
  await rm(dir, { recursive: true, force: true });
  vi.restoreAllMocks();
  vi.unstubAllEnvs();
});

const ref = (path: string, more: Partial<WorkspaceFileRef> = {}): WorkspaceFileRef => ({
  kind: "workspace",
  runId: h.runs.alice,
  path,
  ...more,
});
const statOf = (path: string, token = h.tokens.alice, more: Partial<WorkspaceFileRef> = {}) =>
  h.rpc(token, "files.stat", { ref: ref(path, more) });
const described = async (path: string, token = h.tokens.alice, more: Partial<WorkspaceFileRef> = {}) => {
  const answer = await statOf(path, token, more);
  expect(answer.body.error).toBeUndefined();
  return FilesStatResultSchema.parse(answer.body.result);
};
const fileOf = async (...args: Parameters<typeof described>): Promise<FileView> => {
  const { file, omitted } = await described(...args);
  expect(omitted).toBeUndefined();
  return file!;
};
const piece = (
  file: Pick<FileView, "ref" | "contentHash">,
  offset: number,
  length = FILE_PIECE_MAX_BYTES,
  token = h.tokens.alice,
) => h.rpc(token, "files.read", { ref: file.ref, contentHash: file.contentHash, offset, length });
const bytesOf = (answer: Rpc): Buffer => {
  expect(answer.body.error).toBeUndefined();
  return Buffer.from(FilesReadResultSchema.parse(answer.body.result).data, "base64");
};
async function download(file: FileView, between: () => Promise<unknown> = () => Promise.resolve()): Promise<Buffer> {
  const pieces: Buffer[] = [];
  for (let offset = 0; offset < file.size;) {
    const next = bytesOf(await piece(file, offset));
    pieces.push(next);
    offset += next.length;
    await between();
  }
  return Buffer.concat(pieces);
}
const protect = async (...secrets: unknown[]) => {
  const { execution } = h.stores;
  if (await execution.getInputs(h.runs.alice))
    return execution.addSensitivity(h.runs.alice, { sensitiveNames: [], secrets });
  await execution.putInputs({
    runId: h.runs.alice,
    workflowId: "gated",
    workflowVersion: "1",
    vars: {},
    sensitiveNames: [],
    secrets,
  });
};
/** What the audit log has of workspace files. */
const reads = () => h.audit.records.filter((record) => record.operation?.startsWith("files."));

describe.each([
  ["this machine", process.platform === "linux", () => localHost()],
  ["an SSH host's helper", python, () => sshHost()],
] as const)("a file in a workspace on %s", (_, possible, host) => {
  beforeEach(async (context) => {
    if (!possible) return context.skip("not on this machine");
    await start(host());
  });

  it("arrives whole in pieces, named and typed by what it is", async () => {
    const png = Buffer.concat([Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]), randomBytes(2_500_000)]);
    await writeFile(p("ws", "shot é.png"), png);
    const file = await fileOf("shot é.png");
    expect(file).toEqual({
      ref: ref("shot é.png"),
      name: "shot é.png",
      mediaType: "image/png",
      size: png.length,
      contentHash: sha256(png),
    });
    expect((await download(file)).equals(png)).toBe(true);
    for (const [path, mediaType, content] of [
      ["src/main.ts", "text/plain", "export {};\n"],
      [p("ws", "src", "main.ts"), "text/plain", "export {};\n"],
      [".git/config", "text/plain", "[core]\n"],
    ]) {
      const text = await fileOf(path!);
      expect(text).toMatchObject({ mediaType, size: content!.length });
      expect((await download(text)).toString()).toBe(content);
    }
  });

  it("is refused in one way, whatever the reason and whether or not anything is there", async () => {
    execFileSync("mkfifo", [p("ws", "fifo")]);
    await symlink(p("outside", "there.txt"), p("ws", "link"));
    await symlink(p("outside", "nothing"), p("ws", "dangling"));
    await symlink(p("outside"), p("ws", "folder-link"));
    await symlink("/dev/zero", p("ws", "device"));
    await symlink("auth", p("ws", "auth-link"));
    await mkdir(p("ws", "kept"));
    const asked = {
      "nothing.txt": "missing",
      "src/../../outside/there.txt": "outside",
      "../outside/nothing": "outside",
      [p("outside", "there.txt")]: "outside",
      "/no/such/file": "outside",
      link: "outside",
      "folder-link/there.txt": "outside",
      dangling: /missing|outside/,
      device: "outside",
      fifo: "not-a-file",
      src: "not-a-file",
      "auth/credentials.json": "protected",
      "auth-link/credentials.json": "protected",
      "orrery.config.yaml": "protected",
      "orrery.permissions.json": "protected",
      [`.orrery/runs/${h.runs.alice}.jsonl`]: /protected|missing/,
      ".orrery/nothing": /protected|missing/,
    };
    const answers = new Set<string>();
    const hash = sha256("SECRET");
    for (const [path, reason] of Object.entries(asked)) {
      h.audit.records.length = 0;
      const began = performance.now();
      const answer = await statOf(path);
      // Not before the first step, so a look that ended at once does not show.
      expect(performance.now() - began, path).toBeGreaterThanOrEqual(249);
      expect(answer.body.error?.code, path).toBe("FILE_NOT_FOUND");
      answers.add(JSON.stringify({ status: answer.status, error: answer.body.error }));
      expect(reads(), path).toEqual([
        expect.objectContaining({
          event: "authz.denied",
          outcome: "denied",
          reason: reason instanceof RegExp ? expect.stringMatching(reason) : reason,
          target: { runId: h.runs.alice, path },
        }),
      ]);
    }
    // The same for a piece, of a hash that is the outside file's own.
    for (const path of ["nothing.txt", "../outside/there.txt", "link", "auth/credentials.json"]) {
      const answer = await piece({ ref: ref(path), contentHash: hash }, 0);
      answers.add(JSON.stringify({ status: answer.status, error: answer.body.error }));
    }
    // And for a run of another, a run that is not there, and a step that is not there.
    for (const more of [
      { runId: h.runs.bob },
      { runId: "run_nothing" },
      { runId: "../runs" },
      { stepRunId: "nothing" },
    ]) {
      const answer = await statOf("src/main.ts", h.tokens.alice, more);
      answers.add(JSON.stringify({ status: answer.status, error: answer.body.error }));
    }
    for (const runId of ["run_nothing", "../runs", `${h.runs.alice}\u200b`]) {
      const answer = await statOf("src/main.ts", h.tokens.owner, { runId });
      answers.add(JSON.stringify({ status: answer.status, error: answer.body.error }));
    }
    expect([...answers]).toEqual([
      JSON.stringify({
        status: 200,
        error: { code: "FILE_NOT_FOUND", message: "no such file in this run's workspace" },
      }),
    ]);
  }, 60_000);

  it("is refused like Orrery's own when the configuration names it as a secret, from then on", async () => {
    await writeFile(p("ws", "deploy.key"), "SECRET");
    await symlink("deploy.key", p("ws", "other-name"));
    await fileOf("deploy.key");
    named = [p("ws", "deploy.key")];
    for (const path of ["deploy.key", "other-name"]) {
      h.audit.records.length = 0;
      expect((await statOf(path)).body.error?.code).toBe("FILE_NOT_FOUND");
      expect(reads()).toEqual([expect.objectContaining({ outcome: "denied", reason: "protected" })]);
    }
  });

  it("is refused as the file a configured path opens, and not as what its text comes to", async () => {
    await mkdir(p("ws", "src", "inner"));
    await symlink("src/inner", p("ws", "at"));
    await writeFile(p("ws", "src", "key"), "SECRET");
    await writeFile(p("ws", "key"), "not it");
    named = [`${p("ws")}/at/../key`];
    expect(await readFile(named[0]!, "utf8")).toBe("SECRET");
    expect((await statOf("src/key")).body.error?.code).toBe("FILE_NOT_FOUND");
    await fileOf("key");
  });

  it("is gone for every path once the workspace is removed", async () => {
    // The store is not in this one, so that it outlives it.
    await h.close();
    await mkdir(p("tree"));
    await writeFile(p("tree", "main.ts"), "export {};\n");
    await start(host(), { cwd: p("tree") }, p("store"));
    const before = await fileOf("main.ts");
    await rm(p("tree"), { recursive: true });
    for (const path of ["main.ts", "nothing.txt", "../outside/there.txt", "../ws/auth/credentials.json"])
      expect(await described(path)).toEqual({
        omitted: { reason: "gone", detail: "the workspace of this run is not there any more" },
      });
    // The rest of a version that was already given still arrives, for the caller that may read the run.
    expect((await download(before)).toString()).toBe("export {};\n");
    expect((await piece(before, 0, 9, h.tokens.bob)).body.error?.code).toBe("FILE_NOT_FOUND");
    // Another's run does not say even that.
    expect((await statOf("main.ts", h.tokens.alice, { runId: h.runs.bob })).body.error?.code).toBe("FILE_NOT_FOUND");
  });

  it("keeps to one version while it is rewritten between the pieces, and shows the new one after", async () => {
    const first = Buffer.alloc(3 * FILE_PIECE_MAX_BYTES, "A");
    await writeFile(p("ws", "log.bin"), first);
    const file = await fileOf("log.bin");
    let round = 0;
    const got = await download(file, async () => {
      // In place, by another file put there, and gone.
      if (round === 0) await writeFile(p("ws", "log.bin"), Buffer.alloc(first.length, "B"));
      if (round === 1) await rm(p("ws", "log.bin"));
      round++;
    });
    expect(got.equals(first)).toBe(true);
    await writeFile(p("ws", "log.bin"), Buffer.alloc(first.length, "C"));
    const now = await fileOf("log.bin");
    expect(now.contentHash).toBe(sha256(Buffer.alloc(first.length, "C")));
    expect((await download(now)).equals(Buffer.alloc(first.length, "C"))).toBe(true);
    // A version this daemon never described is not one it can give.
    const other = await piece({ ref: file.ref, contentHash: "0".repeat(64) }, 0);
    expect(other.body.error).toMatchObject({ code: "FILE_CHANGED", details: { contentHash: now.contentHash } });
    expect(reads().at(-1)).toMatchObject({
      operation: "files.read",
      outcome: "failed",
      reason: "FILE_CHANGED",
      target: { path: "log.bin", contentHash: now.contentHash },
    });
  });

  it("is searched for what the run protects: text without it, and anything else not at all", async () => {
    await protect(SECRET);
    await writeFile(p("ws", "notes.md"), `token ${SECRET} end\n`);
    await writeFile(p("ws", "core.bin"), Buffer.concat([Buffer.from([0, 1, 2]), Buffer.from(SECRET)]));
    const text = await fileOf("notes.md");
    expect(text).toMatchObject({ mediaType: "text/markdown", redacted: true });
    expect((await download(text)).toString()).toBe("token [REDACTED] end\n");
    expect(await described("core.bin")).toMatchObject({ omitted: { reason: "protected" } });

    // Learned after the first piece: the next one is of another version, and is not sent.
    await writeFile(p("ws", "later.txt"), "password: opensesame\n");
    const before = await fileOf("later.txt");
    expect(bytesOf(await piece(before, 0, 9)).toString()).toBe("password:");
    await protect("opensesame");
    const refused = await piece(before, 9);
    expect(refused.body.error).toMatchObject({ code: "FILE_CHANGED" });
    expect((await download(await fileOf("later.txt"))).toString()).toBe("password: [REDACTED]\n");
  });

  it("is written to the audit log once for each caller and version, and never what is in it", async () => {
    await writeFile(p("ws", "busy.txt"), Buffer.alloc(2 * FILE_PIECE_MAX_BYTES + 1, "x"));
    await protect(SECRET);
    await writeFile(p("ws", `${SECRET}.txt`), "named");
    h.audit.records.length = 0;
    const file = await fileOf("./busy.txt");
    await download(file);
    await fileOf("busy.txt");
    await fileOf("busy.txt", h.tokens.owner);
    await fileOf(`${SECRET}.txt`);
    const entry = (principal: string, path: string, contentHash: string) => ({
      at: expect.any(String),
      event: "operation",
      transport: "http",
      actor: { principal, kind: "credential", credential: expect.any(String) },
      operation: "files.stat",
      target: { runId: h.runs.alice, contentHash, path },
      outcome: "succeeded",
      remote: expect.any(String),
    });
    expect(reads()).toEqual([
      entry("alice", "busy.txt", file.contentHash),
      entry("owner", "busy.txt", file.contentHash),
      entry("alice", "[REDACTED].txt", sha256("named")),
    ]);
    await writeFile(p("ws", "busy.txt"), "another version");
    await fileOf("busy.txt");
    expect(reads()).toHaveLength(4);
    expect(JSON.stringify(h.audit.records)).not.toMatch(/xxx|another version|hunter2/);
  });
});

describe("a workspace file on a host that cannot show what it opened to be in the workspace", () => {
  it.each([
    ["macOS", () => localHost({ copy: (request, write) => copyWorkspaceFile(request, write, { platform: "darwin" }) })],
    ["SSH without the helper", () => sshHost(false)],
  ])("%s: is not served, in the same words for every path, and nothing is kept", async (_, host) => {
    await start(host());
    const answers = [];
    for (const path of ["src/main.ts", "nothing", "../outside/there.txt", "auth/credentials.json"]) {
      answers.push((await statOf(path)).body.error);
      answers.push((await piece({ ref: ref(path), contentHash: sha256("SECRET") }, 0)).body.error);
    }
    expect(answers[0]).toMatchObject({ code: "NOT_SUPPORTED", details: { hostId: "local" } });
    expect(new Set(answers.map((answer) => JSON.stringify(answer))).size).toBe(1);
    expect(reads().every((record) => record.outcome === "failed" && record.reason === "NOT_SUPPORTED")).toBe(true);
    expect(await readdir(copies.dir)).toEqual([]);
  });
});

describe.runIf(process.platform === "linux")("a workspace file on the daemon's own host", () => {
  it("is not reached through a second name of one of Orrery's own files", async () => {
    await start(localHost());
    await link(p("ws", "auth", "credentials.json"), p("ws", "readme.txt"));
    await link(p("ws", "orrery.config.yaml"), p("ws", "notes.txt"));
    const [log] = await readdir(p("ws", ".orrery", "runs"));
    const events = await statFile(p("ws", ".orrery", "runs", log!));
    await (events.isDirectory()
      ? link(
          p("ws", ".orrery", "runs", log!, (await readdir(p("ws", ".orrery", "runs", log!)))[0]!),
          p("ws", "log.txt"),
        )
      : link(p("ws", ".orrery", "runs", log!), p("ws", "log.txt")));
    for (const path of ["readme.txt", "notes.txt", "log.txt"]) {
      h.audit.records.length = 0;
      expect((await statOf(path)).body.error?.code, path).toBe("FILE_NOT_FOUND");
      expect(reads()).toEqual([expect.objectContaining({ reason: "protected" })]);
    }
  });

  it("swapped for a link out while it is opened is refused like any other, and nothing of it is kept", async () => {
    let swap = async (): Promise<void> => {};
    const raced: WorkspaceReads = {
      copy: (request, write) => copyWorkspaceFile(request, write, { beforeLookup: () => swap() }),
    };
    await start(localHost(raced));
    await writeFile(p("ws", "report.txt"), "mine");
    swap = async () => {
      swap = async () => {};
      await rm(p("ws", "report.txt"));
      await symlink(p("outside", "there.txt"), p("ws", "report.txt"));
    };
    const swapped = await statOf("report.txt");
    const missing = await statOf("nothing.txt");
    expect(swapped.body).toEqual(missing.body);
    expect(swapped.body.error?.code).toBe("FILE_NOT_FOUND");
    expect(reads().map((record) => record.reason)).toEqual(["outside", "missing"]);
    expect(await readdir(copies.dir)).toEqual([]);
  });

  it("is not one of the daemon's own copies, when their folder is in the workspace", async () => {
    const inside = new Snapshots(p("ws", "cache"));
    await start(localHost(), { files: { refuse: refuse(), copies: inside } });
    const { contentHash } = await fileOf("src/main.ts");
    expect(await readdir(p("ws", "cache"))).toEqual([contentHash]);
    h.audit.records.length = 0;
    expect((await statOf(`cache/${contentHash}`)).body.error?.code).toBe("FILE_NOT_FOUND");
    expect(reads()).toEqual([expect.objectContaining({ reason: "protected" })]);
  });

  it("rewritten while it is copied is tried once more, and then said to be changing: never a mix", async () => {
    let rewrites = 0;
    let limit = 1;
    const busy: WorkspaceReads = {
      copy: (request, write) =>
        localFileSystem.workspace!.copy(request, async (part) => {
          if (rewrites < limit) {
            const next = Buffer.alloc(3 * FILE_PIECE_MAX_BYTES, String(++rewrites % 10));
            const file = await open(p("ws", "busy.bin"), "r+");
            await file.write(next, 0, next.length, 0);
            await file.close();
          }
          await write(part);
        }),
    };
    await start(localHost(busy));
    await writeFile(p("ws", "busy.bin"), Buffer.alloc(3 * FILE_PIECE_MAX_BYTES, "0"));
    const file = await fileOf("busy.bin");
    expect(rewrites).toBe(1);
    expect((await download(file)).equals(Buffer.alloc(3 * FILE_PIECE_MAX_BYTES, "1"))).toBe(true);

    limit = Infinity;
    await utimes(p("ws", "busy.bin"), new Date(), new Date());
    h.audit.records.length = 0;
    const answer = await statOf("busy.bin");
    expect(reads()).toEqual([expect.objectContaining({ outcome: "failed", reason: "FILE_CHANGED" })]);
    expect(answer.body.error).toMatchObject({
      code: "FILE_CHANGED",
      message: expect.stringContaining("being written"),
    });
    // Nothing is left of what was not a version.
    expect(await readdir(copies.dir)).toEqual([file.contentHash]);
  });

  it("is copied once while it does not change, and again when it does or its copy is lost", async () => {
    const asked: WorkspaceCopyRequest[] = [];
    let given = 0;
    await start(
      localHost({
        copy: (request, write) => {
          asked.push(request);
          return localFileSystem.workspace!.copy(request, (part) => {
            given++;
            return write(part);
          });
        },
      }),
    );
    const file = await fileOf("src/main.ts");
    await download(file);
    await fileOf("src/main.ts");
    expect([asked.length, given]).toEqual([2, 1]);
    await writeFile(p("ws", "src", "main.ts"), "export {}; \n");
    const second = await fileOf("src/main.ts");
    expect([second.contentHash === file.contentHash, given]).toEqual([false, 2]);
    // Changed on the disk: what is read back is checked, so it is copied again rather than sent.
    await writeFile(join(copies.dir, second.contentHash), "tampered");
    h.orchestrator.stores.execution = h.stores.execution;
    await protect("something else");
    expect((await download(await fileOf("src/main.ts"))).toString()).toBe("export {}; \n");
    expect(given).toBe(3);
  });

  /** `files.*` over a host that counts the copies it makes. */
  const counted = async (options?: SnapshotOptions) => {
    let made = 0;
    const kept = new Snapshots(p("copies"), options);
    await start(
      localHost({
        copy: async (request, write) => {
          const copy = await localFileSystem.workspace!.copy(request, write);
          if (copy.outcome === "copied") made++;
          return copy;
        },
      }),
      { files: { refuse: refuse(), copies: kept } },
    );
    return { kept, made: () => made };
  };

  it("is not sent from memory once its copy has expired, been let go or been removed", async () => {
    let later = 0;
    for (const [why, options, lose] of [
      // By the clock alone: the timer that removes it has not come yet.
      [
        "expired",
        { idleMs: 60_000 },
        async () => {
          const then = Date.now() + (later += 60_001);
          vi.spyOn(Date, "now").mockImplementation(() => then);
        },
      ],
      ["let go", { maxBytes: 20 }, () => fileOf("src/other.ts")],
      ["removed", {}, (hash: string) => rm(p("copies", hash))],
    ] as [string, SnapshotOptions, (hash: string) => Promise<unknown>][]) {
      const { made } = await counted(options);
      await writeFile(p("ws", "src", "main.ts"), "export {};\n");
      await writeFile(p("ws", "src", "other.ts"), "other text\n\n");
      const file = await fileOf("src/main.ts");
      // Ready in memory, and sent from there.
      expect(bytesOf(await piece(file, 0)).toString(), why).toBe("export {};\n");
      const before = made();
      await lose(file.contentHash);
      const between = made();
      // The file is still that version: it is copied again, and the piece is of the new copy.
      expect(bytesOf(await piece(file, 0)).toString(), why).toBe("export {};\n");
      expect([between - before <= 1, made() - between], why).toEqual([true, 1]);
      vi.restoreAllMocks();

      await lose(file.contentHash);
      await writeFile(p("ws", "src", "main.ts"), "rewritten\n");
      const answer = await piece(file, 0);
      expect(answer.body.error, why).toMatchObject({
        code: "FILE_CHANGED",
        details: { contentHash: sha256("rewritten\n") },
      });
      vi.restoreAllMocks();
      await h.close();
    }
  });

  it("is kept for as long as its pieces are asked for, though they come from memory", async () => {
    const { kept } = await counted({ idleMs: 60_000 });
    const file = await fileOf("src/main.ts");
    const began = Date.now();
    for (const later of [40_000, 80_000, 120_000]) {
      vi.spyOn(Date, "now").mockImplementation(() => began + later);
      expect(bytesOf(await piece(file, 0)).toString()).toBe("export {};\n");
      expect(kept.has(file.contentHash)).toBe(true);
    }
  });

  it("is not reached by its hash through another run, though that run has the same bytes elsewhere", async () => {
    let made = 0;
    await start(localHost(), {
      provider: {
        name: "each-its-own",
        provision: async () => {
          const cwd = p(`run-${++made}`);
          await mkdir(cwd);
          await writeFile(join(cwd, "a.txt"), `file of run ${made}`);
          await writeFile(join(cwd, "b.txt"), "the same bytes");
          return { hostId: "local", cwd, provider: "each-its-own" };
        },
      },
    });
    const [mine, theirs] = await Promise.all([
      fileOf("a.txt", h.tokens.owner, { runId: h.runs.alice }),
      fileOf("a.txt", h.tokens.owner, { runId: h.runs.bob }),
    ]);
    expect((await download(mine)).toString()).toBe("file of run 1");
    const crossed = await piece({ ref: mine.ref, contentHash: theirs.contentHash }, 0, 100, h.tokens.owner);
    expect(crossed.body.error).toMatchObject({ code: "FILE_CHANGED", details: { contentHash: mine.contentHash } });
    // alice's run has these bytes too, in b.txt: not under this path, and not in bob's run.
    const same = await fileOf("b.txt");
    for (const wrong of [ref("a.txt"), ref("b.txt", { runId: h.runs.bob })]) {
      const answer = await piece({ ref: wrong, contentHash: same.contentHash }, 0);
      expect(answer.body.error?.code).toMatch(/^FILE_(?:CHANGED|NOT_FOUND)$/);
      expect(answer.body.result).toBeUndefined();
    }
  });

  it("is taken from the folder of the step that is named, when it worked in one of its own", async () => {
    await start(localHost());
    await mkdir(p("fork"));
    await writeFile(p("fork", "main.ts"), "forked");
    const state = await h.orchestrator.getState(h.runs.legacy);
    const [first, second] = Object.keys(state.steps);
    const opened = (stepRunId: string, cwd: string) =>
      h.append({
        runId: h.runs.legacy,
        type: "agent.session.opened",
        payload: { stepRunId, sessionId: `s-${cwd}`, agentId: "claude", hostId: "local", cwd },
      } as never);
    await opened(first!, p("ws"));
    await opened(first!, p("fork"));
    const at = (path: string, stepRunId?: string) =>
      fileOf(path, h.tokens.owner, { runId: h.runs.legacy, ...(stepRunId ? { stepRunId } : {}) });
    expect(await at("main.ts", first)).toMatchObject({ contentHash: sha256("forked") });
    expect((await statOf("main.ts", h.tokens.owner, { runId: h.runs.legacy })).body.error?.code).toBe("FILE_NOT_FOUND");
    // A step that opened no session worked in the run's.
    expect(second).toBeDefined();
    expect(await at("src/main.ts", second)).toMatchObject({ contentHash: sha256("export {};\n") });
    // Its folder was Orrery's to make, so a link in its place is not it.
    await rm(p("fork"), { recursive: true });
    await symlink(p("outside"), p("fork"));
    expect(await described("there.txt", h.tokens.owner, { runId: h.runs.legacy, stepRunId: first! })).toMatchObject({
      omitted: { reason: "gone" },
    });
  });

  it("is withheld with the rest of a run whose history may not be read, also a version already given", async () => {
    await start(localHost());
    const file = await fileOf("src/main.ts");
    vi.spyOn(h.stores.events, "readRange").mockRejectedValue(new OrreryError("RUN_STATE", "history is withheld"));
    expect((await piece(file, 0)).body.error?.code).toBe("RUN_STATE");
    expect((await statOf("src/main.ts")).body.error?.code).toBe("RUN_STATE");
  });

  it("is not served to a call that cannot be written down", async () => {
    const nothing = () => {
      throw new Error("asked");
    };
    const resolver = workspaceFiles({
      stores: nothing,
      state: nothing,
      hosts: nothing,
      prepared: new PreparedBodies(),
      options: { refuse: [], copies: new Snapshots(p("copies")) },
    });
    const file: WorkspaceFileRef = { kind: "workspace", runId: "run_1", path: "a" };
    await expect(resolver(file, {})).rejects.toMatchObject({ code: "FILE_NOT_FOUND" });
  });

  it("is never refused before a whole step of time is over, though a timer may come early", async () => {
    const nothing = () => {
      throw new Error("asked");
    };
    const resolver = workspaceFiles({
      stores: nothing,
      state: nothing,
      hosts: nothing,
      prepared: new PreparedBodies(),
      options: { refuse: [], copies: new Snapshots(p("copies")) },
    });
    const file: WorkspaceFileRef = { kind: "workspace", runId: "no run", path: "a" };
    const took = async (_: unknown, n: number) => {
      await delay(7 * n);
      const began = performance.now();
      await expect(resolver(file, { recordWorkspaceRead: () => {} })).rejects.toMatchObject({ code: "FILE_NOT_FOUND" });
      return performance.now() - began;
    };
    expect(Math.min(...(await Promise.all(Array.from({ length: 60 }, took))))).toBeGreaterThanOrEqual(REFUSAL_STEP_MS);
  });

  it("is not served where the daemon was not told what to refuse, or has no contained read", async () => {
    await start(localHost(), { files: undefined });
    expect((await statOf("src/main.ts")).body.error?.code).toBe("FILE_NOT_FOUND");
    await h.close();
    await start(localHost(undefined));
    await h.close();
    const none = localHost();
    Object.assign(none.fs, { workspace: undefined });
    await start(none);
    const answers = await Promise.all(["src/main.ts", "nothing", "../outside/there.txt"].map((path) => statOf(path)));
    for (const answer of answers) expect(answer.body.error).toEqual(answers[0]!.body.error);
    expect(answers[0]!.body.error).toMatchObject({ code: "NOT_SUPPORTED", details: { hostId: "local" } });
  });

  it("fails without a path of the host when the host does", async () => {
    await start(
      localHost({ copy: () => Promise.reject(new Error(`EIO: i/o error, read '${p("ws", "src", "main.ts")}'`)) }),
    );
    const answer = await statOf("src/main.ts");
    expect(answer.body.error).toMatchObject({ code: "INTERNAL", message: "the workspace could not be read" });
    expect(reads()).toEqual([
      expect.objectContaining({
        event: "operation",
        outcome: "failed",
        reason: "INTERNAL",
        target: { runId: h.runs.alice, path: "src/main.ts" },
      }),
    ]);
    expect(await readdir(copies.dir)).toEqual([]);
  });

  it("is refused as invalid when its path has a control character, or is empty or too long", async () => {
    await start(localHost());
    for (const path of ["a\0b", "a\nb", "a\u007fb", "a\u0085b", "", "a".repeat(4097), "a\ud800b"])
      expect((await statOf(path)).body.error?.code, JSON.stringify(path)).toBe("PROTOCOL_MESSAGE");
    expect((await statOf("a", h.tokens.alice, { extra: 1 } as never)).body.error?.code).toBe("PROTOCOL_MESSAGE");
    expect(await readFile(p("ws", "auth", "credentials.json"), "utf8")).toBe("SECRET");
  });
});
