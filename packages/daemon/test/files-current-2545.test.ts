/**
 * A workspace file that is asked about again and again while an agent writes it (#2545): the
 * `knownHash` of `files.stat` (protocol 2.199, incubating flag `remote-files`), and what is kept of
 * the versions. On the daemon's own host, and on an SSH host through its helper and over SFTP.
 */
import { execFileSync, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { mkdir, mkdtemp, readdir, rename, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { HostSpecSchema, sha256 } from "@orrery/core";
import { localFileSystem, LocalHost, SshHost, type AgentHost, type WorkspaceReads } from "@orrery/agents";
import {
  FILE_PIECE_MAX_BYTES,
  FilesReadResultSchema,
  FilesStatParamsSchema,
  FilesStatResultSchema,
  HelloResultSchema,
  PROTOCOL_VERSION,
  type FileView,
  type WorkspaceFileRef,
} from "@orrery/protocol";
import { fileStores } from "@orrery/store";
import { Snapshots } from "@orrery/daemon";
import { harness, type Harness, type Rpc } from "./security-harness.js";

const posix = process.platform !== "win32";
const SECRET = "sëcret-hunter2-value";
const sftpServer = fileURLToPath(new URL("../../agents/test/fixtures/fake-sftp-server.ts", import.meta.url));
/** As `OWNED_FS_HELPER_BOOTSTRAP`: the length of a program, then the program, from stdin. */
const BOOTSTRAP =
  'import sys;n=int(sys.stdin.buffer.readline());exec(compile(sys.stdin.buffer.read(n),"orrery-owned-fs","exec"))';
const python = (() => {
  try {
    execFileSync("python3", ["--version"]);
    return process.platform === "linux";
  } catch {
    return false;
  }
})();

let dir: string;
let h: Harness;
let copies: Snapshots;
const closing: (() => unknown)[] = [];
/** What the host was asked: copies being made of each path now, the most at once, and pieces given. */
const work = { now: 0, most: 0, looks: 0, pieces: 0 };
/** Runs while a file is copied, once a piece of it was given. */
let during: () => unknown = () => undefined;

const p = (...parts: string[]) => join(dir, ...parts);

const counted = (reads: WorkspaceReads): WorkspaceReads => ({
  copy: async (request, write) => {
    work.looks++;
    work.most = Math.max(work.most, ++work.now);
    try {
      return await reads.copy(request, async (piece) => {
        work.pieces++;
        await write(piece);
        await during();
      });
    } finally {
      work.now--;
    }
  },
});

function hostOf(kind: "local" | "helper" | "sftp"): AgentHost {
  if (kind === "local") {
    const host = new LocalHost({ id: "local", type: "local" });
    Object.assign(host.fs, { workspace: counted(localFileSystem.workspace!) });
    return host;
  }
  const pipes = { stdio: ["pipe", "pipe", "pipe"] as ["pipe", "pipe", "pipe"] };
  const host = new SshHost(
    HostSpecSchema.parse({ id: "local", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" }) as never,
    kind === "sftp"
      ? { ownedHelper: false, openSftpChannel: () => spawn(process.execPath, ["--import", "tsx", sftpServer], pipes) }
      : { sftp: false, openOwnedHelper: () => spawn("python3", ["-I", "-u", "-c", BOOTSTRAP], pipes) },
  );
  closing.push(() => host.close());
  Object.assign(host.fs, { workspace: counted(host.fs.workspace!) });
  return host;
}

async function start(host: AgentHost, kept = new Snapshots(p("copies"))): Promise<void> {
  copies = kept;
  h = await harness({}, fileStores(p("store")), {}, { cwd: p("ws"), hosts: [host], files: { refuse: [], copies } });
}

beforeEach(async () => {
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-current-files-")));
  await mkdir(p("ws"));
  Object.assign(work, { now: 0, most: 0, looks: 0, pieces: 0 });
  during = () => undefined;
});
afterEach(async () => {
  await h?.close();
  for (const close of closing.splice(0)) close();
  await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

/** Written beside it and put in its place, as a program that does not want to be read half way does. */
const replace = async (path: string, bytes: string | Buffer) => {
  await writeFile(p("next"), bytes);
  await rename(p("next"), p("ws", path));
};
const ref = (path: string): WorkspaceFileRef => ({ kind: "workspace", runId: h.runs.alice, path });
const ask = (path: string, knownHash?: string, token = h.tokens.alice) =>
  h.rpc(token, "files.stat", { ref: ref(path), ...(knownHash === undefined ? {} : { knownHash }) });
const answered = (answer: Rpc) => {
  expect(answer.body.error).toBeUndefined();
  return FilesStatResultSchema.parse(answer.body.result);
};
const fileOf = async (path: string, knownHash?: string): Promise<FileView> => {
  const { file } = answered(await ask(path, knownHash));
  expect(file).toBeDefined();
  return file!;
};
const piece = (file: FileView, offset = 0, length = FILE_PIECE_MAX_BYTES) =>
  h.rpc(h.tokens.alice, "files.read", { ref: file.ref, contentHash: file.contentHash, offset, length });
const bytesOf = (answer: Rpc): Buffer => {
  expect(answer.body.error).toBeUndefined();
  return Buffer.from(FilesReadResultSchema.parse(answer.body.result).data, "base64");
};
const protect = async (...secrets: string[]) => {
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
const reads = () => h.audit.records.filter((record) => record.operation?.startsWith("files."));

describe.each([
  ["this machine", "local", true],
  ["an SSH host's helper", "helper", python],
  ["an SSH host over SFTP", "sftp", true],
] as const)("a file that is asked about again on %s", (_, kind, possible) => {
  beforeEach(async (context) => {
    if (!possible || !posix) return context.skip("not on this machine");
    await start(hostOf(kind));
  });

  it("is said to be unchanged while it is what the caller has, and is described when it is not", async () => {
    await replace("plot.txt", "first");
    const first = await fileOf("plot.txt");
    const before = work.pieces;
    expect(answered(await ask("plot.txt", first.contentHash))).toEqual({
      unchanged: true,
      contentHash: first.contentHash,
    });
    // Without a copy where the host can tell. SFTP has nothing to tell a file by, so there it is copied.
    expect(work.pieces - before > 0).toBe(kind === "sftp");
    // A hash of something else gets what one gets without it.
    expect(await fileOf("plot.txt", sha256("other"))).toEqual(first);

    await replace("plot.txt", "second");
    const second = await fileOf("plot.txt", first.contentHash);
    expect(second.contentHash).toBe(sha256("second"));
    // Back to the bytes of the first, which is another file with them: the caller of the first has them.
    await replace("plot.txt", "first");
    expect(answered(await ask("plot.txt", first.contentHash))).toMatchObject({ unchanged: true });
    expect((await fileOf("plot.txt", second.contentHash)).contentHash).toBe(first.contentHash);
    // One line for each caller and version, also of what was only said to be unchanged.
    expect(reads().map((record) => record.target?.contentHash)).toEqual([first.contentHash, second.contentHash]);
  });

  it("is not unchanged once a value of it is protected, and then goes by the text without it", async () => {
    await protect("something else");
    await replace("notes.md", `token ${SECRET} end\n`);
    const open = await fileOf("notes.md");
    await protect(SECRET);
    const without = await fileOf("notes.md", open.contentHash);
    expect(without).toMatchObject({ redacted: true, contentHash: sha256("token [REDACTED] end\n") });
    expect(answered(await ask("notes.md", without.contentHash))).toMatchObject({ unchanged: true });
    // The bytes as they are on the host are no version a caller may have, and get no other answer.
    expect(await fileOf("notes.md", open.contentHash)).toEqual(without);

    await replace("core.bin", Buffer.concat([Buffer.from([0, 1, 2]), Buffer.from(SECRET)]));
    const omitted = answered(await ask("core.bin"));
    expect(omitted).toMatchObject({ omitted: { reason: "protected" } });
    const bytes = Buffer.concat([Buffer.from([0, 1, 2]), Buffer.from(SECRET)]);
    expect(answered(await ask("core.bin", sha256(bytes)))).toEqual(omitted);
  });

  it("with a value over the edge of a piece, sends no byte of it in any piece", async () => {
    await protect(SECRET);
    const value = Buffer.from(SECRET);
    // Half before the edge of the first piece and half after it, and the same at the second.
    const text = Buffer.alloc(3 * FILE_PIECE_MAX_BYTES, "x");
    for (const edge of [FILE_PIECE_MAX_BYTES, 2 * FILE_PIECE_MAX_BYTES]) value.copy(text, edge - 7);
    await replace("long.log", text);
    const file = await fileOf("long.log");
    let sent = "";
    for (let offset = 0; offset < file.size;) {
      const next = bytesOf(await piece(file, offset));
      sent += next.toString("latin1");
      offset += next.length;
    }
    expect(sent.replace(/x+/g, " ").trim()).toBe("[REDACTED] [REDACTED]");
    // What is not text is not sent at all: not described, and no piece under the hash it would have.
    const clip = Buffer.concat([Buffer.from([0, 1, 2, 3]), text]);
    await replace("clip.mp4", clip);
    const omitted = answered(await ask("clip.mp4"));
    expect(omitted).toMatchObject({ omitted: { reason: "protected" } });
    const wrong = await piece({ ...file, ref: ref("clip.mp4"), contentHash: sha256(clip) });
    expect(wrong.body.result).toBeUndefined();
    expect(wrong.body.error).toBeDefined();
  });

  it("is copied for one look at a time, and each caller hears of a look that began after it asked", async () => {
    let version = 0;
    await replace("busy.txt", "version 0");
    // Another version is put there while each copy is made.
    during = () => replace("busy.txt", `version ${++version}`);
    const callers = Array.from({ length: 12 }, async () => {
      const asked = version;
      const answer = await ask("busy.txt");
      return { asked, answer };
    });
    for (const { asked, answer } of await Promise.all(callers)) {
      if (answer.body.error) expect(answer.body.error.code).toBe("FILE_CHANGED");
      else {
        const text = bytesOf(await piece(answered(answer).file!)).toString();
        expect(Number(text.replace("version ", ""))).toBeGreaterThanOrEqual(asked);
      }
    }
    expect(work.most).toBe(1);
    // Those that came together shared a look: far fewer than one for each.
    expect(work.looks).toBeLessThanOrEqual(6);
  });
});

describe.skipIf(!posix)("the versions of a file that is written again and again", () => {
  it("do not pile up, and one that is being read is read to its end", async () => {
    await start(hostOf("local"));
    const long = (n: number) => Buffer.alloc(FILE_PIECE_MAX_BYTES + 10, String(n % 10));
    await replace("busy.bin", long(0));
    const first = await fileOf("busy.bin");
    bytesOf(await piece(first));
    let known = first.contentHash;
    for (let round = 1; round <= 9; round++) {
      await replace("busy.bin", long(round));
      known = (await fileOf("busy.bin", known)).contentHash;
      // Somebody is slow, and still in the middle of the first.
      expect(bytesOf(await piece(first, FILE_PIECE_MAX_BYTES)).toString()).toBe("0".repeat(10));
      // The newest, and four that were read last.
      expect((await readdir(copies.dir)).length).toBeLessThanOrEqual(5);
    }
    expect(await readdir(copies.dir)).toEqual(expect.arrayContaining([first.contentHash, known]));
    expect(copies.heldBytes).toBeLessThanOrEqual(5 * (FILE_PIECE_MAX_BYTES + 10));
  });

  it("go soon after nobody reads them, and the newest stays", async () => {
    await start(hostOf("local"), new Snapshots(p("copies"), { oldIdleMs: 150 }));
    await replace("plot.txt", "first");
    const first = await fileOf("plot.txt");
    await replace("plot.txt", "second");
    const second = await fileOf("plot.txt", first.contentHash);
    await vi.waitFor(async () => expect(await readdir(copies.dir)).toEqual([second.contentHash]));
    expect(answered(await ask("plot.txt", second.contentHash))).toMatchObject({ unchanged: true });
  });

  it("leave another file's copy of the same bytes alone", async () => {
    await start(hostOf("local"), new Snapshots(p("copies"), { oldIdleMs: 50 }));
    await replace("b.txt", "the same");
    const other = await fileOf("b.txt");
    await replace("a.txt", "the same");
    await fileOf("a.txt");
    for (const next of ["1", "2", "3", "4", "5", "6"]) {
      await replace("a.txt", next);
      await fileOf("a.txt");
    }
    await vi.waitFor(async () => expect(await readdir(copies.dir)).toHaveLength(2));
    const before = work.pieces;
    // Prepared again under other protected values, so its copy is read and not what is in memory.
    await protect("something else");
    expect(bytesOf(await piece(other)).toString()).toBe("the same");
    expect(work.pieces).toBe(before);
  });
});

describe.skipIf(!posix)("the hash a caller has", () => {
  it("is not answered once the credential is revoked, not even that nothing changed", async () => {
    await writeFile(p("ws", "log.txt"), "one\n");
    await start(hostOf("local"));
    const { contentHash } = await fileOf("log.txt");
    await h.credentials.revoke(h.ids.alice);
    const refused = await ask("log.txt", contentHash);
    expect(refused.body.error).toMatchObject({ code: "AUTH_INVALID" });
    expect(refused.body.result).toBeUndefined();
  });

  it("tells another nothing about a run that is not theirs, nor that a file is not there", async () => {
    await start(hostOf("local"));
    await replace("mine.txt", "mine");
    await fileOf("mine.txt");
    const answers = [
      await ask("mine.txt", sha256("mine"), h.tokens.bob),
      await ask("mine.txt", sha256("other"), h.tokens.bob),
      await ask("nothing.txt", sha256("mine")),
      await ask("../outside.txt", sha256("mine")),
    ].map(({ body }) => body.error);
    for (const error of answers) expect(error).toEqual(answers[0]);
    expect(answers[0]).toMatchObject({ code: "FILE_NOT_FOUND" });
  });

  it("is taken by a daemon that lists it in hello, and only there", async () => {
    await start(hostOf("local"));
    const hello = async () =>
      HelloResultSchema.parse(
        (await h.rpc(h.tokens.alice, "hello", { client: "t/1", protocol: PROTOCOL_VERSION })).body.result,
      );
    expect((await hello()).fileFields).toEqual(["knownHash"]);
    for (const knownHash of ["", "abc", "A".repeat(64), 1])
      expect((await ask("a.txt", knownHash as string)).body.error?.code).toBe("PROTOCOL_MESSAGE");
    expect(Object.keys(FilesStatParamsSchema.shape)).toEqual(["ref", "knownHash"]);
    vi.stubEnv("ORRERY_INCUBATING", "");
    expect((await hello()).fileFields).toBeUndefined();
  });

  it("is an answer of its own, and never beside a file", () => {
    const contentHash = sha256("x");
    const file = { ref: { kind: "workspace", runId: "r", path: "a" }, name: "a", mediaType: "text/plain", size: 1 };
    const parses = (result: unknown) => FilesStatResultSchema.safeParse(result).success;
    expect(parses({ unchanged: true, contentHash })).toBe(true);
    expect(parses({ file: { ...file, contentHash } })).toBe(true);
    for (const wrong of [
      {},
      { unchanged: true },
      { contentHash },
      { unchanged: false, contentHash },
      { file: { ...file, contentHash }, contentHash },
      { file: { ...file, contentHash }, unchanged: true, contentHash },
      { omitted: { reason: "gone", detail: "gone" }, unchanged: true, contentHash },
    ])
      expect(parses(wrong), JSON.stringify(wrong)).toBe(false);
  });
});
