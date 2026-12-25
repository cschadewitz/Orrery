/**
 * Which paths of a run's workspace may be listed (#2544), the same set over every way there is: this
 * machine and an SSH host's `python3` helper. Real files, links, FIFOs and hard links; nothing is
 * opened for reading. A host that serves no file lists none.
 */
import { execFileSync, spawn } from "node:child_process";
import { realpathSync } from "node:fs";
import { chmod, link, mkdir, mkdtemp, rm, symlink, utimes, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { HostSpecSchema } from "@orrery/core";
import {
  localFileSystem,
  lookAtWorkspaceFiles,
  SshHost,
  type SshHostOptions,
  type WorkspaceLook,
  type WorkspaceLookRequest,
} from "@orrery/agents";
import { OWNED_FS_HELPER_BOOTSTRAP } from "../src/hosts/ssh-owned-helper-script.js";

const server = fileURLToPath(new URL("./fixtures/fake-sftp-server.ts", import.meta.url));
let dir: string;
const hosts: SshHost[] = [];

beforeEach(async () => {
  dir = realpathSync(await mkdtemp(join(tmpdir(), "orrery-workspace-look-")));
  await mkdir(p("ws", "src"), { recursive: true });
  await mkdir(p("outside"));
  await writeFile(p("ws", "a.txt"), "inside");
  await writeFile(p("ws", "src", "b.txt"), "deeper!");
  await writeFile(p("outside", "secret.txt"), "SECRET");
});
afterEach(async () => {
  for (const host of hosts.splice(0)) host.close();
  await rm(dir, { recursive: true, force: true });
});

const p = (...parts: string[]) => join(dir, ...parts);

function sshHost(options: SshHostOptions): SshHost {
  const spec = { id: "remote", type: "ssh", host: "invalid", sshBinary: "orrery-no-such-ssh" };
  const host = new SshHost(HostSpecSchema.parse(spec) as never, options);
  hosts.push(host);
  return host;
}

type Look = (request: WorkspaceLookRequest) => Promise<WorkspaceLook>;

const ways: { name: string; look: () => Look }[] = [
  ...(process.platform === "linux" ? [{ name: "this machine", look: () => localFileSystem.workspace!.look! }] : []),
  ...(process.platform === "linux"
    ? [
        {
          name: "an SSH host's helper",
          look: () =>
            sshHost({
              sftp: false,
              openOwnedHelper: () =>
                spawn("python3", ["-I", "-u", "-c", OWNED_FS_HELPER_BOOTSTRAP], { stdio: ["pipe", "pipe", "pipe"] }),
            }).fs.workspace!.look!,
        },
      ]
    : []),
];

const request = (paths: string[], more: Partial<WorkspaceLookRequest> = {}): WorkspaceLookRequest => ({
  root: p("ws"),
  rootMayBeLink: false,
  paths,
  refuse: [],
  ...more,
});

describe.each(ways)("a look at the files of a workspace: $name", ({ look }) => {
  it("answers each path in order with where it really is, its size and when it changed", async () => {
    await symlink("src", p("ws", "dir-link"));
    await utimes(p("ws", "a.txt"), 1_700_000_000, 1_700_000_000);
    const asked = ["src/b.txt", "nothing", "a.txt", p("ws", "a.txt"), "dir-link/b.txt", "./src/../a.txt"];
    const answer = await look()(request(asked));
    if (answer.outcome !== "looked") throw new Error(answer.outcome);
    const a = { path: "a.txt", size: 6, changedAt: 1_700_000_000_000 };
    const b = expect.objectContaining({ path: "src/b.txt", size: 7 });
    expect(answer.files).toEqual([b, undefined, a, a, b, a]);
    expect(await look()(request([]))).toEqual({ outcome: "looked", files: [] });
  });

  it("lists nothing outside, nothing that is not an ordinary file, and waits on none", async () => {
    execFileSync("mkfifo", [p("ws", "fifo")]);
    await symlink("fifo", p("ws", "to-fifo"));
    await symlink(p("outside", "secret.txt"), p("ws", "link"));
    await symlink(p("outside"), p("ws", "out"));
    await symlink("/dev/zero", p("ws", "device"));
    const paths = [
      "../outside/secret.txt",
      p("outside", "secret.txt"),
      "/etc/passwd",
      "link",
      "out/secret.txt",
      "device",
      "fifo",
      "to-fifo",
      "src",
      ".",
      "a.txt/below",
    ];
    expect(await look()(request(paths))).toEqual({ outcome: "looked", files: paths.map(() => undefined) });
  });

  it("leaves out the refused locations, by place and through links, and lists the file beside them", async () => {
    await mkdir(p("ws", ".orrery", "runs"), { recursive: true });
    await writeFile(p("ws", ".orrery", "runs", "log"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml.123.tmp"), "SECRET");
    await writeFile(p("ws", "orrery.config.yaml.md"), "a note");
    await symlink(".orrery", p("ws", "to-store"));
    const refuse = [p("ws", ".orrery"), p("ws", "orrery.config.yaml"), p("nowhere", "at-all")];
    const paths = [".orrery/runs/log", "to-store/runs/log", "orrery.config.yaml", "orrery.config.yaml.123.tmp"];
    expect(await look()(request([...paths, "orrery.config.yaml.md"], { refuse }))).toEqual({
      outcome: "looked",
      files: [...paths.map(() => undefined), expect.objectContaining({ path: "orrery.config.yaml.md" })],
    });
  });

  it("leaves out a hard link to a refused file, and not another hard link in the batch", async () => {
    await mkdir(p("store"));
    await writeFile(p("store", "record"), "SECRET");
    await link(p("store", "record"), p("ws", "harmless.txt"));
    await link(p("ws", "a.txt"), p("ws", "a-too.txt"));
    const answer = await look()(request(["harmless.txt", "a.txt", "a-too.txt", "src/b.txt"], { refuse: [p("store")] }));
    expect(answer).toEqual({
      outcome: "looked",
      files: [
        undefined,
        expect.objectContaining({ path: "a.txt" }),
        expect.objectContaining({ path: "a-too.txt" }),
        expect.objectContaining({ path: "src/b.txt" }),
      ],
    });
  });

  it("answers `gone` when the folder is not there, and for a link in place of one Orrery made", async () => {
    await symlink(p("ws"), p("ws-link"));
    expect(await look()(request(["a.txt"], { root: p("nowhere") }))).toEqual({ outcome: "gone" });
    expect(await look()(request(["a.txt"], { root: p("ws-link") }))).toEqual({ outcome: "gone" });
    expect(await look()(request(["a.txt"], { root: p("ws-link"), rootMayBeLink: true }))).toMatchObject({
      outcome: "looked",
      files: [{ path: "a.txt" }],
    });
  });

  it.skipIf(process.getuid?.() === 0)("leaves out a file this account may not read", async () => {
    await chmod(p("ws", "a.txt"), 0);
    expect(await look()(request(["a.txt"]))).toEqual({ outcome: "looked", files: [undefined] });
  });
});

describe("a host that serves no file of a workspace", () => {
  const sftpOnly = () =>
    sshHost({
      ownedHelper: false,
      openSftpChannel: () => spawn(process.execPath, ["--import", "tsx", server], { stdio: ["pipe", "pipe", "pipe"] }),
    }).fs.workspace!.look!;
  it.each<[string, () => Look]>([
    ["macOS", () => (what) => lookAtWorkspaceFiles(what, "darwin")],
    ["Windows", () => (what) => lookAtWorkspaceFiles(what, "win32")],
    ["SSH without the helper", sftpOnly],
  ])("lists none, whatever the paths: %s", async (_, look) => {
    const unsupported = { outcome: "unsupported", detail: expect.any(String) };
    expect(await look()(request(["a.txt", "nothing", "../outside/secret.txt"]))).toEqual(unsupported);
    expect(await look()(request(["a.txt"], { root: p("nowhere") }))).toEqual(unsupported);
  });
});
