/**
 * `files.list` (#2544) and the `knownHash` of `files.stat` (#2545) for a run on an SSH host, over a
 * real sshd: each file is found and read, and git is asked, through `ssh` itself. The rules are the other tests' (`files-list-2544`, `files-current-2545`); this shows that
 * they hold over the transport. Skipped where there is no sshd, unless `ORRERY_REQUIRE_SSHD=1`.
 */
import { execFileSync } from "node:child_process";
import { realpathSync } from "node:fs";
import { mkdir, mkdtemp, rm, symlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { HostSpecSchema, sha256 } from "@orrery/core";
import { SshHost } from "@orrery/agents";
import {
  FILE_PIECE_MAX_BYTES,
  FilesListResultSchema,
  FilesReadResultSchema,
  FilesStatResultSchema,
  type FileRef,
} from "@orrery/protocol";
import { fileStores } from "@orrery/store";
import { Snapshots } from "@orrery/daemon";
import { loopbackSshd, type LoopbackSshd } from "@orrery/testing/two-daemons";
import { harness, type Harness } from "./security-harness.js";

let sshd: LoopbackSshd | undefined;
let host: SshHost;
let dir: string;
let h: Harness | undefined;
/** Pieces of files that came over the connection. */
let pieces = 0;

const p = (...parts: string[]) => join(dir, ...parts);
const git = (...args: string[]) =>
  execFileSync("git", ["-c", "user.name=Test", "-c", "user.email=test@example.com", ...args], {
    cwd: p("ws"),
    encoding: "utf8",
    stdio: "pipe",
  });

beforeAll(async () => {
  sshd = await loopbackSshd({ commands: true, sftp: true });
}, 60_000);
afterAll(async () => {
  await sshd?.close();
});

beforeEach(async (context) => {
  if (!sshd) return context.skip("no /usr/sbin/sshd; set ORRERY_REQUIRE_SSHD=1 to require it");
  vi.stubEnv("ORRERY_INCUBATING", "remote-files");
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-files-ssh-")));
  await mkdir(p("ws", "src"), { recursive: true });
  await writeFile(p("ws", "kept.txt"), "kept\n");
  await writeFile(p("ws", "edited.txt"), "as it was\n");
  await writeFile(p("outside.txt"), "SECRET");
  git("init", "-q", "-b", "main");
  git("add", "-A");
  git("commit", "-qm", "one");
  host = new SshHost(
    HostSpecSchema.parse({
      id: "local",
      type: "ssh",
      host: "127.0.0.1",
      user: sshd.user,
      sshArgs: sshd.sshArgs.slice(0, -1),
    }) as never,
  );
  const workspace = host.fs.workspace!;
  pieces = 0;
  Object.assign(host.fs, {
    workspace: {
      ...workspace,
      copy: (request, write) =>
        workspace.copy(request, (piece) => {
          pieces++;
          return write(piece);
        }),
    } satisfies typeof workspace,
  });
  h = await harness(
    {},
    fileStores(p("store")),
    {},
    {
      hosts: [host],
      cwd: p("ws"),
      files: { refuse: [p("store")], copies: new Snapshots(p("copies")) },
    },
  );
});
afterEach(async () => {
  await h?.close();
  h = undefined;
  host?.close();
  if (dir) await rm(dir, { recursive: true, force: true });
  vi.unstubAllEnvs();
});

it("lists a run's files, tells whether one changed without copying it, and sends the new one", async () => {
  const { runs, tokens } = h!;
  const rpc: Harness["rpc"] = (...call) => h!.rpc(...call);
  const ws = p("ws");
  const plot = Buffer.alloc(FILE_PIECE_MAX_BYTES + 5, "a");
  await mkdir(join(ws, "out"));
  await writeFile(join(ws, "out", "plot.bin"), plot);
  await symlink(p("outside.txt"), join(ws, "link-out"));
  const update = (body: object) =>
    h!.append({
      type: "agent.update",
      runId: runs.alice,
      payload: { stepRunId: "step", sessionId: "s", update: { toolCallId: "call", ...body } },
    } as never);
  const locations = [join(ws, "out", "plot.bin"), join(ws, "link-out"), join(ws, "nothing")];
  await update({ kind: "tool_call", toolKind: "edit", status: "pending", locations });
  await update({ kind: "tool_call_update", status: "completed" });

  const listed = await rpc(tokens.alice, "files.list", { runId: runs.alice });
  expect(listed.body.error).toBeUndefined();
  const { entries, incomplete } = FilesListResultSchema.parse(listed.body.result);
  expect(entries.map(({ source, dir: folder, name, size }) => [source, folder, name, size])).toEqual([
    ["written", "out", "plot.bin", plot.length],
  ]);
  // Only a run on the daemon's own host has a recorded start (`workspace.isolateRoots`); git is asked below.
  expect(incomplete).toMatch(/No commit was recorded/);
  expect(pieces).toBe(0);
  // Another's run is not listed.
  expect((await rpc(tokens.bob, "files.list", { runId: runs.alice })).body.result).toBeUndefined();

  const { ref } = entries[0]!;
  const stat = async (knownHash?: string) => {
    const answer = await rpc(tokens.alice, "files.stat", { ref, ...(knownHash === undefined ? {} : { knownHash }) });
    expect(answer.body.error).toBeUndefined();
    return FilesStatResultSchema.parse(answer.body.result);
  };
  const first = (await stat()).file!;
  expect(first).toMatchObject({ size: plot.length, contentHash: sha256(plot) });
  const copied = pieces;
  expect(copied).toBeGreaterThan(0);
  expect(await stat(first.contentHash)).toEqual({ unchanged: true, contentHash: first.contentHash });
  expect(pieces).toBe(copied);

  const next = Buffer.alloc(plot.length, "b");
  await writeFile(join(ws, "out", "plot.bin"), next);
  const second = (await stat(first.contentHash)).file!;
  expect(second.contentHash).toBe(sha256(next));
  expect(pieces).toBeGreaterThan(copied);
  const got: Buffer[] = [];
  for (let offset = 0; offset < second.size;) {
    const answer = await rpc(tokens.alice, "files.read", {
      ref,
      contentHash: second.contentHash,
      offset,
      length: FILE_PIECE_MAX_BYTES,
    });
    expect(answer.body.error).toBeUndefined();
    got.push(Buffer.from(FilesReadResultSchema.parse(answer.body.result).data, "base64"));
    offset += got.at(-1)!.length;
  }
  expect(Buffer.concat(got).equals(next)).toBe(true);

  const out: FileRef = { kind: "workspace", runId: runs.alice, path: "link-out" };
  expect((await rpc(tokens.alice, "files.stat", { ref: out })).body.error?.code).toBe("FILE_NOT_FOUND");
}, 60_000);

it("names what git calls changed since a commit, asked on the host", async () => {
  const base = git("rev-parse", "HEAD").trim();
  await writeFile(p("ws", "edited.txt"), "edited by a command\n");
  await writeFile(p("ws", "new é.txt"), "made by a command\n");
  const names: (string | undefined)[] = [];
  const answer = await host.fs.workspace!.changes!({ root: p("ws"), base, rootMayBeLink: true }, (name) =>
    names.push(name),
  );
  expect(answer).toEqual({ outcome: "listed", gaps: [] });
  expect(names.sort()).toEqual(["edited.txt", "new é.txt"]);
  const looked = await host.fs.workspace!.look!({
    root: p("ws"),
    rootMayBeLink: true,
    paths: ["edited.txt", "new é.txt", "../outside.txt"],
    refuse: [],
  });
  expect(looked).toMatchObject({
    outcome: "looked",
    files: [{ path: "edited.txt" }, { path: "new é.txt" }, undefined],
  });
}, 60_000);
